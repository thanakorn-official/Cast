//! Draws the pages as they are, with made-up devices and without opening a window: to look at them, and for the
//! README. `CAST_PICTURES=<folder> cargo test --release -p castnoah-host pictures -- --ignored` writes them there, or
//! only those with `CAST_ONLY` in their name.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread;

use castnoah_host::adb::{Device, DeviceState};
use castnoah_host::fit::Remedy;
use castnoah_host::session::{ScreenMode, SessionState};
use castnoah_host::stats::StatsSnapshot;
use castnoah_host::words::{Language, use_language};
use eframe::egui::epaint::{ClippedPrimitive, ImageData, Primitive, Vertex};
use eframe::egui::{self, Color32, Rect, TextureId, Theme, Vec2, vec2};
use eframe::icon_data::IconDataExt;

use crate::devices_page::tests::idle;
use crate::devices_page::{Devices, Driver, Finds, View, running_view, waiting_view};
use crate::parts::{self, Tone};
use crate::pcs_page::tests as pcs;
use crate::settings_page::Settings;
use crate::shell::{self, Page};
use crate::theme::{self, Text};

// ---- From triangles to a picture ----

/// A picture on the graphics card, if there were one.
struct Texture {
    size: [usize; 2],
    pixels: Vec<Color32>,
}

impl Texture {
    fn at(&self, x: f32, y: f32) -> [f32; 4] {
        let [wide, high] = self.size;
        let (x, y) = (
            x.clamp(0.0, wide as f32 - 1.0),
            y.clamp(0.0, high as f32 - 1.0),
        );
        let (left, top) = (x as usize, y as usize);
        let (right, below) = ((left + 1).min(wide - 1), (top + 1).min(high - 1));
        let (by_x, by_y) = (x.fract(), y.fract());
        let mut sum = [0.0; 4];
        for (x, y, part) in [
            (left, top, (1.0 - by_x) * (1.0 - by_y)),
            (right, top, by_x * (1.0 - by_y)),
            (left, below, (1.0 - by_x) * by_y),
            (right, below, by_x * by_y),
        ] {
            let pixel = self.pixels[y * wide + x].to_array();
            for (sum, value) in sum.iter_mut().zip(pixel) {
                *sum += f32::from(value) * part;
            }
        }
        sum
    }

    /// The colour at this place, where one pixel of the window covers `step` of the texture.
    fn sample(&self, uv: egui::Pos2, step: f32) -> [f32; 4] {
        let [wide, high] = self.size;
        let (x, y) = (uv.x * wide as f32 - 0.5, uv.y * high as f32 - 0.5);
        let count = step.ceil().clamp(1.0, 8.0) as usize;
        let mut sum = [0.0; 4];
        for i in 0..count * count {
            let off = |i: usize| ((i as f32 + 0.5) / count as f32 - 0.5) * step;
            let pixel = self.at(x + off(i % count), y + off(i / count));
            for (sum, value) in sum.iter_mut().zip(pixel) {
                *sum += value / (count * count) as f32;
            }
        }
        sum
    }
}

struct Canvas {
    size: [usize; 2],
    pixels: Vec<[f32; 4]>,
}

impl Canvas {
    fn paint(
        &mut self,
        shape: &ClippedPrimitive,
        scale: f32,
        textures: &HashMap<TextureId, Texture>,
    ) {
        let Primitive::Mesh(mesh) = &shape.primitive else {
            return;
        };
        let texture = &textures[&mesh.texture_id];
        let clip = shape.clip_rect;
        for corners in mesh.indices.as_chunks::<3>().0 {
            let corners = [0, 1, 2].map(|i| mesh.vertices[corners[i] as usize]);
            self.triangle(corners, clip, scale, texture);
        }
    }

    fn triangle(&mut self, corners: [Vertex; 3], clip: Rect, scale: f32, texture: &Texture) {
        let [a, b, c] = corners.map(|corner| corner.pos * scale);
        let across = |a: egui::Pos2, b: egui::Pos2, c: egui::Pos2| {
            (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
        };
        let area = across(a, b, c);
        if area == 0.0 || !area.is_finite() {
            return;
        }
        let bounds = |of: fn(egui::Pos2) -> f32, from: f32, to: f32, most: usize| {
            let (least, last) = (of(a).min(of(b)).min(of(c)), of(a).max(of(b)).max(of(c)));
            let least = least.max(from * scale).max(0.0).floor() as usize;
            let last = last.min(to * scale).min(most as f32).max(0.0).ceil() as usize;
            (least, last.min(most))
        };
        let (left, right) = bounds(|at| at.x, clip.left(), clip.right(), self.size[0]);
        let (top, bottom) = bounds(|at| at.y, clip.top(), clip.bottom(), self.size[1]);
        // A pixel on the edge between two triangles belongs to one of them.
        let is_edge = |a: egui::Pos2, b: egui::Pos2| {
            let (x, y) = ((b.x - a.x) * area.signum(), (b.y - a.y) * area.signum());
            y < 0.0 || y == 0.0 && x > 0.0
        };
        let edges = [(b, c), (c, a), (a, b)];
        let owns = edges.map(|(a, b)| is_edge(a, b));
        let texels = texture.size.map(|side| side as f32);
        let along = |a: usize, b: usize| {
            let uv = (corners[a].uv - corners[b].uv) * vec2(texels[0], texels[1]);
            let there = (corners[a].pos - corners[b].pos) * scale;
            uv.length() / there.length().max(0.001)
        };
        let step = along(0, 1).max(along(1, 2));
        let is_plain = corners.iter().all(|corner| corner.uv == corners[0].uv);
        let plain = texture.sample(corners[0].uv, 0.0);
        for y in top..bottom {
            for x in left..right {
                let at = egui::pos2(x as f32 + 0.5, y as f32 + 0.5);
                if !clip.contains(egui::pos2(at.x / scale, at.y / scale)) {
                    continue;
                }
                let parts = edges.map(|(a, b)| across(a, b, at) / area);
                let is_in = (parts.iter().zip(owns))
                    .all(|(part, owns)| *part > 0.0 || *part == 0.0 && owns);
                if !is_in {
                    continue;
                }
                let mix = |of: &dyn Fn(&Vertex) -> f32| -> f32 {
                    corners
                        .iter()
                        .zip(parts)
                        .map(|(corner, part)| of(corner) * part)
                        .sum()
                };
                let sample = if is_plain {
                    plain
                } else {
                    let uv = egui::pos2(mix(&|corner| corner.uv.x), mix(&|corner| corner.uv.y));
                    texture.sample(uv, step)
                };
                let pixel = &mut self.pixels[y * self.size[0] + x];
                let over: [f32; 4] = std::array::from_fn(|i| {
                    sample[i] / 255.0 * mix(&|corner| f32::from(corner.color.to_array()[i]))
                });
                let rest = 1.0 - over[3] / 255.0;
                for (pixel, over) in pixel.iter_mut().zip(over) {
                    *pixel = over + *pixel * rest;
                }
            }
        }
    }

    fn write(self, file: &Path) {
        let rgba = self.pixels.into_iter().flatten();
        let icon = egui::IconData {
            rgba: rgba
                .map(|value| value.round().clamp(0.0, 255.0) as u8)
                .collect(),
            width: self.size[0] as u32,
            height: self.size[1] as u32,
        };
        std::fs::write(file, icon.to_png_bytes().unwrap()).unwrap();
    }
}

/// How a picture is taken.
#[derive(Clone, Copy)]
struct Shot {
    name: &'static str,
    /// Of the window. The height of a card is that of what is in it.
    size: Vec2,
    is_dark: bool,
    scale: f32,
    /// How far the user has scrolled.
    down: f32,
    /// Where the mouse is.
    mouse: Option<egui::Pos2>,
    /// Where it has something in its hand, and how far that was carried.
    held: Option<(egui::Pos2, Vec2)>,
}

impl Shot {
    const fn new(name: &'static str, wide: f32, high: f32) -> Shot {
        Shot {
            name,
            size: vec2(wide, high),
            is_dark: false,
            scale: 2.0,
            down: 0.0,
            mouse: None,
            held: None,
        }
    }

    const fn dark(self) -> Shot {
        Shot {
            is_dark: true,
            ..self
        }
    }

    const fn down(self, down: f32) -> Shot {
        Shot { down, ..self }
    }

    const fn mouse(self, x: f32, y: f32) -> Shot {
        let mouse = Some(egui::pos2(x, y));
        Shot { mouse, ..self }
    }

    const fn held(self, x: f32, y: f32, by: Vec2) -> Shot {
        let held = Some((egui::pos2(x, y), by));
        Shot { held, ..self }
    }

    /// Shows several frames, as long as anything moves, and keeps the last one. `add` returns how high the window is
    /// to be, if it has an opinion.
    fn take(self, folder: &Path, add: impl Fn(&mut egui::Ui) -> Option<f32>) {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        ctx.set_theme(if self.is_dark {
            Theme::Dark
        } else {
            Theme::Light
        });
        let mut textures = HashMap::new();
        let mut size = self.size;
        let mut shown = None;
        for frame in 0..12 {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                time: Some(f64::from(frame) * 0.1),
                focused: true,
                ..Default::default()
            };
            let root = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            root.native_pixels_per_point = Some(self.scale);
            if frame == 2 && self.down > 0.0 {
                input
                    .events
                    .push(egui::Event::PointerMoved((size / 2.0).to_pos2()));
                input.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    source: egui::MouseWheelSource::Unknown,
                    delta: vec2(0.0, -self.down),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            if let Some((from, by)) = self.held {
                let far = (frame as f32 - 3.0).clamp(0.0, 5.0) / 5.0;
                let moved = egui::Event::PointerMoved(from + by * far);
                input.events.push(moved);
                if frame == 3 {
                    input.events.push(egui::Event::PointerButton {
                        pos: from,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            } else if let Some(mouse) = self.mouse {
                input.events.push(egui::Event::PointerMoved(mouse));
            } else if frame == 9 {
                input.events.push(egui::Event::PointerGone);
            }
            let mut wanted = None;
            let mut output = ctx.run_ui(input, |ui| wanted = add(ui));
            for (id, changes) in output.textures_delta.set.drain() {
                for change in changes {
                    let ImageData::Color(image) = &change.image;
                    let size @ [wide, high] = image.resolution();
                    let Some([left, top]) = change.pos else {
                        let pixels = image.pixels().to_vec();
                        textures.insert(id, Texture { size, pixels });
                        continue;
                    };
                    let texture: &mut Texture = textures.get_mut(&id).unwrap();
                    for y in 0..high {
                        let to = (top + y) * texture.size[0] + left;
                        let row = &image.pixels()[y * wide..(y + 1) * wide];
                        texture.pixels[to..to + wide].copy_from_slice(row);
                    }
                }
            }
            output.textures_delta.clear();
            size.y = wanted.map_or(size.y, |wanted| wanted.min(self.size.y));
            shown = Some(output);
        }
        let output = shown.unwrap();
        let shapes = ctx.tessellate(output.shapes, self.scale);
        let pixels = [size.x, size.y].map(|side| (side * self.scale).round() as usize);
        let mut canvas = Canvas {
            size: pixels,
            pixels: vec![[255.0; 4]; pixels[0] * pixels[1]],
        };
        for shape in &shapes {
            canvas.paint(shape, self.scale, &textures);
        }
        canvas.write(&folder.join(format!("{}.png", self.name)));
    }
}

// ---- What is on them ----

fn device(name: &str, state: DeviceState) -> Device {
    Device {
        serial: name.into(),
        model: name.replace(' ', "_"),
        state,
    }
}

const TABLET: &str = "Galaxy Tab S9";
const PHONE: &str = "Pixel 9";

fn live(name: &str, mode: ScreenMode, remedy: Option<(Remedy, bool)>) -> (Device, View) {
    let device = device(name, DeviceState::Ready);
    let stats = StatsSnapshot {
        fps: 60.0,
        latency_ms_p50: 24.0,
        latency_ms_p95: 31.0,
    };
    let state = SessionState::Streaming;
    let view = running_view(&device, mode, None, &state, stats, remedy);
    (device, view)
}

fn connecting(name: &str, mode: ScreenMode) -> (Device, View) {
    let device = device(name, DeviceState::Ready);
    let stats = StatsSnapshot {
        fps: 0.0,
        latency_ms_p50: 0.0,
        latency_ms_p95: 0.0,
    };
    let view = running_view(&device, mode, None, &SessionState::Connecting, stats, None);
    (device, view)
}

fn at_rest(name: &str, mode: ScreenMode) -> (Device, View) {
    let means = crate::devices_page::mode_words(mode).1;
    let ready = crate::devices_page::status_text(&device(name, DeviceState::Ready), None);
    let view = View {
        mode,
        means: Some(means.into()),
        status: ready,
        ..idle()
    };
    (device(name, DeviceState::Ready), view)
}

fn locked(name: &str) -> (Device, View) {
    let device = device(name, DeviceState::Unauthorized);
    let view = View {
        tone: Tone::Warns,
        status: crate::devices_page::status_text(&device, None),
        means: None,
        enabled: false,
        ..idle()
    };
    (device, view)
}

fn page<'a>(rows: &'a [(Device, View)], finds: Finds<'a>) -> Devices<'a> {
    Devices {
        rows,
        finds,
        alone: false,
        driver: None,
    }
}

fn window(ui: &mut egui::Ui, which: Page, add: impl FnOnce(&mut egui::Ui)) -> Option<f32> {
    shell::show_window(ui, which, false, add);
    None
}

fn driver(tone: Tone, percent: Option<u8>, offers: bool) -> Driver {
    let text = "จอเสริมและจอหลักต้องใช้ไดรเวอร์จอเสมือนของ Parsec (0.5 MB) โหลดจากเว็บของ Parsec ให้ได้เลย";
    Driver {
        tone,
        text: text.into(),
        percent,
        offers,
    }
}

fn settings() -> Settings {
    Settings {
        when_alone: true,
        alone_means: crate::ui::ALONE_MEANS,
        driver: None,
        keep_running: Some(true),
        starts_itself: true,
    }
}

type Page_<'a> = Box<dyn Fn(&mut egui::Ui) -> Option<f32> + Send + 'a>;

/// Takes them all at once: each has a window of its own.
fn take_all(folder: &Path, shots: Vec<(Shot, Page_)>) {
    std::fs::create_dir_all(folder).unwrap();
    let shots = std::sync::Mutex::new(shots);
    let next = || shots.lock().unwrap().pop();
    thread::scope(|all| {
        for _ in 0..6 {
            all.spawn(|| {
                while let Some((shot, page)) = next() {
                    shot.take(folder, page);
                }
            });
        }
    });
}

fn all_pages(prefix: &str) -> Vec<(Shot, Page_<'static>)> {
    let name = |name: &str| -> &'static str { Box::leak(format!("{prefix}{name}").into()) };
    let new = |what: &str, wide, high| Shot::new(name(what), wide, high);
    let mut shots: Vec<(Shot, Page_)> = Vec::new();
    let mut add = |shot: Shot, page: Page_<'static>| shots.push((shot, page));
    let devices = |rows: fn() -> Vec<(Device, View)>| -> Page_<'static> {
        Box::new(move |ui| {
            let rows = rows();
            let page = page(&rows, Finds::Listed);
            window(ui, Page::Devices, |ui| _ = page.show(ui))
        })
    };
    let two = || {
        vec![
            live(TABLET, ScreenMode::Extend, None),
            at_rest(PHONE, ScreenMode::Mirror),
        ]
    };
    let one = || vec![at_rest(TABLET, ScreenMode::Extend)];
    let many = || {
        vec![
            live(
                TABLET,
                ScreenMode::Extend,
                Some((Remedy::Add((1528, 720, 60)), true)),
            ),
            connecting("Galaxy A54", ScreenMode::Extend),
            locked(PHONE),
            {
                let device = device("Xiaomi Pad 6", DeviceState::Ready);
                let view = waiting_view(&device, false, ScreenMode::Extend);
                (device, view)
            },
            at_rest("Redmi Note 13", ScreenMode::Main),
            at_rest("Lenovo Tab M10", ScreenMode::Mirror),
        ]
    };
    add(new("devices-two", 780.0, 460.0), devices(two));
    add(new("devices-two-dark", 780.0, 460.0).dark(), devices(two));
    add(
        new("devices-one", 780.0, 460.0).mouse(400.0, 178.0),
        devices(one),
    );
    add(new("devices-many", 780.0, 1080.0), devices(many));
    add(
        new("devices-many-dark", 780.0, 1080.0).dark(),
        devices(many),
    );
    add(new("devices-many-narrow", 380.0, 1500.0), devices(many));
    add(new("devices-two-narrow", 360.0, 560.0), devices(two));
    add(new("devices-wide", 1500.0, 700.0), devices(two));
    for (what, wide, is_dark) in [
        ("devices-none", 780.0, false),
        ("devices-none-dark", 780.0, true),
        ("devices-none-narrow", 380.0, false),
    ] {
        let shot = new(what, wide, 560.0);
        add(
            if is_dark { shot.dark() } else { shot },
            Box::new(|ui| {
                window(ui, Page::Devices, |ui| {
                    _ = page(&[], Finds::Listed).show(ui)
                })
            }),
        );
    }
    add(
        new("devices-looking", 780.0, 420.0),
        Box::new(|ui| {
            window(ui, Page::Devices, |ui| {
                _ = page(&[], Finds::Looking).show(ui)
            })
        }),
    );
    add(
        new("devices-fetching", 780.0, 520.0),
        Box::new(|ui| {
            window(ui, Page::Devices, |ui| {
                _ = page(&[], Finds::Fetching(42)).show(ui)
            })
        }),
    );
    add(
        new("devices-failed", 780.0, 420.0),
        Box::new(|ui| {
            let error = "คุยกับอุปกรณ์ไม่ได้ จะลองใหม่เอง ถ้ายังขึ้นอยู่ ให้ถอดสายแล้วเสียบใหม่ หรือปิดแล้วเปิด Cast (cannot connect to daemon at tcp:5037)";
            window(ui, Page::Devices, |ui| {
                _ = page(&[], Finds::Failed(error)).show(ui)
            })
        }),
    );
    for (what, tone, percent, offers) in [
        ("devices-driver", Tone::Quiet, None, true),
        ("devices-driver-loading", Tone::Busy, Some(60), false),
        ("devices-driver-failed", Tone::Danger, None, true),
    ] {
        add(
            new(what, 780.0, 420.0),
            Box::new(move |ui| {
                let mut rows = vec![at_rest(TABLET, ScreenMode::Extend)];
                rows[0].1.needs_driver = true;
                let mut page = page(&rows, Finds::Listed);
                page.driver = Some(driver(tone, percent, offers));
                window(ui, Page::Devices, |ui| _ = page.show(ui))
            }),
        );
    }
    add(
        new("devices-notes", 780.0, 620.0),
        Box::new(move |ui| {
            let rows = vec![live(TABLET, ScreenMode::Main, None)];
            let mut page = page(&rows, Finds::Listed);
            page.alone = true;
            window(ui, Page::Devices, |ui| {
                pcs::draw_lookers(ui, "Studio-PC กำลังดูจอนี้");
                ui.add_space(10.0);
                parts::note(
                    ui,
                    Tone::Danger,
                    Some("ปิดข้อความนี้"),
                    |ui| {
                        theme::text(
                            ui,
                            Text::Body,
                            "บันทึกการตั้งค่าไม่ได้: Access is denied. (os error 5)",
                        );
                    },
                );
                ui.add_space(10.0);
                page.show(ui);
            })
        }),
    );
    for (what, wide, high, down, is_dark) in [
        ("settings", 780.0, 640.0, 0.0, false),
        ("settings-below", 780.0, 640.0, 900.0, false),
        ("settings-dark", 780.0, 900.0, 0.0, true),
        ("settings-narrow", 360.0, 1100.0, 0.0, false),
    ] {
        let shot = new(what, wide, high).down(down);
        add(
            if is_dark { shot.dark() } else { shot },
            Box::new(|ui| window(ui, Page::Settings, |ui| _ = settings().show(ui))),
        );
    }
    for (what, shown) in pcs::samples() {
        for (more, wide, high, is_dark) in [
            ("", 780.0, 1180.0, false),
            ("-dark", 780.0, 1180.0, true),
            ("-narrow", 360.0, 1500.0, false),
        ] {
            let what = format!("{what}{more}");
            let shot = new(&what, wide, high);
            let shown = shown.clone();
            add(
                if is_dark { shot.dark() } else { shot },
                Box::new(move |ui| window(ui, Page::Pcs, |ui| pcs::draw(ui, &shown))),
            );
        }
    }
    for (what, wide, by) in [
        ("pcs-many-held", 780.0, vec2(-120.0, 60.0)),
        ("pcs-many-narrow-held", 360.0, vec2(60.0, 50.0)),
    ] {
        let (_, shown) = pcs::samples().remove(1);
        let (x, y) = if wide > 500.0 {
            (528.0, 790.0)
        } else {
            (180.0, 948.0)
        };
        add(
            new(what, wide, 1250.0).held(x, y, by),
            Box::new(move |ui| window(ui, Page::Pcs, |ui| pcs::draw(ui, &shown))),
        );
    }
    for (what, is_dark) in [("card", false), ("card-dark", true)] {
        let shot = new(what, 420.0, 700.0);
        let linked = pcs::samples().remove(0).1;
        add(
            if is_dark { shot.dark() } else { shot },
            Box::new(move |ui| {
                let rows = two();
                let page = page(&rows, Finds::Listed);
                let (says, _) = page.headline();
                let (_, height) = shell::show_card(ui, &says, false, |ui| {
                    page.show_list(ui);
                    pcs::draw_linked(ui, &linked);
                });
                Some(height)
            }),
        );
    }
    add(
        new("card-none", 420.0, 700.0),
        Box::new(move |ui| {
            let page = page(&[], Finds::Listed);
            let (says, _) = page.headline();
            let (_, height) = shell::show_card(ui, &says, false, |ui| _ = page.show_list(ui));
            Some(height)
        }),
    );
    shots
}

fn folder() -> PathBuf {
    std::env::var_os("CAST_PICTURES")
        .expect("CAST_PICTURES is the folder")
        .into()
}

#[test]
#[ignore = "writes files, for those who want to look at them"]
fn take_pictures() {
    let folder = folder();
    let only = std::env::var("CAST_ONLY").unwrap_or_default();
    let chosen = |prefix| {
        let mut shots = all_pages(prefix);
        shots.retain(|(shot, _)| shot.name.contains(&only));
        shots
    };
    use_language(Language::Thai);
    take_all(&folder, chosen("th-"));
    use_language(Language::English);
    take_all(&folder, chosen("en-"));
    theme::tests::use_contrast();
    take_all(&folder, chosen("hc-"));
}
