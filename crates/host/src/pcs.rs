//! The page for using one mouse and keyboard on several PCs.
//!
//! Starting and ending take a moment, so they happen on a thread of their own.

use std::net::Ipv4Addr;
use std::thread::{self, JoinHandle};

use castnoah_host::settings::{Pcs, Settings};
use castnoah_share::desk::Share;
use castnoah_share::key::Key;
use castnoah_share::layout::Layout;
use castnoah_share::mesh::{Options, PORT};
use castnoah_share::node::{Setup, View};
use castnoah_share::secret;
use castnoah_share::wire::{Cell, Id};
use eframe::egui::{self, Align, Button, Label, RichText, Sense, Stroke, StrokeKind, vec2};

use crate::startup;
use crate::theme;
use crate::tray::Mood;

const SWITCH: &str = "ใช้เมาส์และคีย์บอร์ดของเครื่องนี้ร่วมกับคอมเครื่องอื่น";
const WHAT: &str = "ติดตั้ง Cast ในคอมทุกเครื่อง แล้วใส่ Key เดียวกัน เฉพาะเครื่องที่ Key ตรงกันเท่านั้นที่เชื่อมกัน \
    ใครมี Key นี้ก็ควบคุมเครื่องได้ จึงควรเก็บไว้เหมือนรหัสผ่าน";
const HOW: &str = "เลื่อนเมาส์ให้ทะลุขอบจอไปทางเครื่องนั้น กด Ctrl + Alt + Esc เพื่อกลับมาเครื่องนี้ได้ทุกเมื่อ";
const NOBODY: &str = "ยังไม่เจอเครื่องอื่น เปิดหน้านี้ในอีกเครื่องแล้วใส่ Key เดียวกัน ถ้า Windows ถามเรื่องไฟร์วอลล์ให้กดอนุญาต \
    ถ้าไม่ได้อยู่เครือข่ายเดียวกัน เช่น ต่อผ่าน Tailscale หรือ VPN ให้ใส่ชื่อหรือ IP ของเครื่องนั้นด้านล่าง";
const LIMITS: &str =
    "หน้าต่างที่เปิดแบบผู้ดูแลระบบ หน้าล็อก และหน้าต่างขออนุญาตของ Windows ต้องใช้เมาส์ของเครื่องนั้นเอง";
const WRONG_KEY: &str = "Key ไม่ถูกต้อง ตรวจดูว่าพิมพ์ครบทั้ง 20 ตัว";
const LOST_KEY: &str = "อ่าน Key ที่เก็บไว้ไม่ได้ อาจย้ายมาจากเครื่องหรือผู้ใช้อื่น ใส่ Key ใหม่อีกครั้ง";
const HIDDEN: &str = "•••••-•••••-•••••-•••••";
const SHARES_TEXT: &str = "คัดลอกข้อความจากเครื่องหนึ่งไปวางอีกเครื่องได้";
const STARTUP: &str = "เปิด Cast เองเมื่อเข้า Windows เพื่อให้เครื่องอื่นเชื่อมมาได้";
/// More are hardly ever beside each other, and the picture has to fit.
const FARTHEST: i8 = 20;

type Work = JoinHandle<Result<Option<Share>, String>>;

/// What the user does with the PCs in the picture.
#[derive(Debug, PartialEq, Clone, Copy)]
enum Move {
    Put(Id, (i8, i8)),
    Forget(Id),
}

pub struct Page {
    share: Option<Share>,
    /// Ends the old one and starts another.
    work: Option<Work>,
    /// The settings changed since that began.
    is_outdated: bool,
    error: Option<String>,
    view: Option<View>,
    shows_key: bool,
    /// What the user types instead of the present key.
    typed_key: Option<String>,
    is_wrong: bool,
    typed_address: String,
    starts_with_windows: bool,
}

impl Page {
    pub fn new(settings: &mut Settings, ctx: &egui::Context) -> Page {
        let mut page = Page {
            share: None,
            work: None,
            is_outdated: false,
            error: None,
            view: None,
            shows_key: false,
            typed_key: None,
            is_wrong: false,
            typed_address: String::new(),
            starts_with_windows: startup::is_on(),
        };
        if settings.pcs().on {
            page.restart(settings, ctx);
        }
        page
    }

    /// Does what the settings say now.
    fn restart(&mut self, settings: &mut Settings, ctx: &egui::Context) {
        if self.work.is_some() {
            self.is_outdated = true;
            return;
        }
        self.is_outdated = false;
        self.error = None;
        self.view = None;
        let setup = self.setup(settings);
        let old = self.share.take();
        let ctx = ctx.clone();
        self.work = Some(thread::spawn(move || {
            // Two at once would want the same port.
            drop(old);
            let changed = ctx.clone();
            let share = setup.map(|setup| {
                let share = Share::start(setup, move || changed.request_repaint());
                share.map_err(|e| start_error(&e))
            });
            ctx.request_repaint();
            share.transpose()
        }));
    }

    fn setup(&mut self, settings: &mut Settings) -> Option<Setup> {
        let mut pcs = settings.pcs().clone();
        let key = pcs.key.as_ref().filter(|_| pcs.on)?;
        let Some(key) = secret::unseal(key) else {
            self.error = Some(LOST_KEY.into());
            self.typed_key = Some(String::new());
            // If the settings came from another PC, that one has this id.
            pcs.id = None;
            save(settings, pcs);
            return None;
        };
        let me = match pcs.id {
            Some(id) => id,
            None => {
                let id = Id::random()?;
                pcs.id = Some(id);
                save(settings, pcs.clone());
                id
            }
        };
        Some(Setup {
            me,
            name: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into()),
            key,
            layout: pcs.layout,
            shares_text: pcs.shares_text,
            options: Options {
                at: Ipv4Addr::UNSPECIFIED,
                port: PORT,
                calls: true,
                addresses: pcs.addresses,
            },
        })
    }

    /// Also runs while the window is hidden.
    pub fn logic(&mut self, settings: &mut Settings, ctx: &egui::Context) {
        if let Some(work) = self.work.take_if(|work| work.is_finished()) {
            match work.join() {
                Ok(Ok(share)) => self.share = share,
                Ok(Err(e)) => self.error = Some(e),
                Err(_) => self.error = Some("เริ่มไม่สำเร็จ ปิดแล้วเปิดสวิตช์อีกครั้ง".into()),
            }
            if self.is_outdated {
                self.restart(settings, ctx);
            }
        }
        if let Some(share) = &self.share {
            let view = share.node().view();
            if view.layout != settings.pcs().layout {
                let layout = view.layout.clone();
                let pcs = settings.pcs().clone();
                save(settings, Pcs { layout, ..pcs });
            }
            self.view = Some(view);
        }
    }

    /// For the icon beside the clock. `None` if there is nothing to say.
    pub fn says(&self) -> Option<(Mood, String)> {
        if self.error.is_some() {
            return Some((Mood::Problem, "Cast: มีปัญหา คลิกเพื่อดู".into()));
        }
        let view = self.view.as_ref()?;
        if let Some(there) = view.there {
            let name = name_of(view, there);
            return Some((Mood::Showing, format!("เมาส์และคีย์บอร์ดอยู่ที่ {name}")));
        }
        if let Some(guest) = view.guest {
            let name = name_of(view, guest);
            return Some((Mood::Showing, format!("{name} กำลังควบคุมเครื่องนี้")));
        }
        let names: Vec<_> = view.linked.iter().map(|pc| &*pc.name).collect();
        (!names.is_empty()).then(|| (Mood::Quiet, format!("Cast: เชื่อมกับ {}", names.join(", "))))
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        let mut pcs = settings.pcs().clone();
        if pcs.key.is_none() {
            // There is nothing to switch on yet.
            ui.label(theme::strong(SWITCH));
        } else if theme::check(ui, &mut pcs.on, SWITCH) {
            self.typed_key = None;
        }
        if let Some(error) = &self.error {
            ui.add_space(4.0);
            theme::problem(ui, error);
        }
        if pcs.on || pcs.key.is_none() {
            ui.add_space(6.0);
            if pcs.key.is_none() || self.typed_key.is_some() {
                self.show_key_form(ui, &mut pcs);
            } else {
                self.show_key(ui, &pcs);
                ui.add_space(12.0);
                self.show_pcs(ui);
                ui.add_space(12.0);
                self.show_addresses(ui, &mut pcs);
                ui.add_space(8.0);
                theme::check(ui, &mut pcs.shares_text, SHARES_TEXT);
                if theme::check(ui, &mut self.starts_with_windows, STARTUP)
                    && let Err(e) = startup::set(self.starts_with_windows)
                {
                    self.starts_with_windows = startup::is_on();
                    self.error = Some(format!("ตั้งให้เปิดเองไม่สำเร็จ: {e}"));
                }
                ui.add_space(4.0);
                hint(ui, LIMITS);
            }
        }
        if pcs.shares_text != settings.pcs().shares_text {
            let shares_text = pcs.shares_text;
            if let Some(share) = &self.share {
                let handle = share.node().handle();
                handle.with(|steer| steer.shares_text = shares_text);
            }
            // One that is starting has the old choice.
            self.is_outdated |= self.work.is_some();
            save(settings, pcs);
        } else if pcs != *settings.pcs() {
            save(settings, pcs);
            self.restart(settings, ui.ctx());
        } else if self.work.is_none() && std::mem::take(&mut self.is_outdated) {
            self.restart(settings, ui.ctx());
        }
    }

    /// Makes a key, or takes the one of another PC.
    fn show_key_form(&mut self, ui: &mut egui::Ui, pcs: &mut Pcs) {
        hint(ui, WHAT);
        ui.add_space(6.0);
        let mut key = None;
        ui.horizontal(|ui| {
            let text = self.typed_key.get_or_insert_default();
            let field = egui::TextEdit::singleline(text)
                .hint_text("Key จากอีกเครื่อง")
                .desired_width(270.0);
            let field = theme::field(ui, field);
            if field.changed() {
                self.is_wrong = false;
            }
            let enters = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let is_empty = text.trim().is_empty();
            // The next thing to do is the one or the other.
            let button = |ui: &egui::Ui, is_next: bool, text| {
                if is_next {
                    theme::primary(ui, text)
                } else {
                    Button::new(text)
                }
            };
            let use_it = button(ui, !is_empty, "ใช้ Key นี้");
            let use_it = ui.add_enabled(!is_empty, use_it);
            if use_it.clicked() || enters && !is_empty {
                key = Key::parse(text);
                self.is_wrong = key.is_none();
            }
            let is_first = is_empty && pcs.key.is_none();
            if ui.add(button(ui, is_first, "สร้าง Key ใหม่")).clicked() {
                key = Key::random();
                // It has to be typed on the other PC next.
                self.shows_key = true;
            }
            if pcs.key.is_some() && self.error.is_none() && ui.button("ใช้ Key เดิม").clicked()
            {
                self.typed_key = None;
            }
        });
        if self.is_wrong {
            ui.add_space(4.0);
            theme::problem(ui, WRONG_KEY);
        }
        let Some(key) = key else { return };
        let Some(sealed) = secret::seal(&key) else {
            self.error = Some("Windows เก็บ Key ให้ไม่ได้ ลองอีกครั้ง".into());
            return;
        };
        pcs.on = true;
        pcs.key = Some(sealed);
        // The PCs with another key stand elsewhere.
        pcs.layout = Layout::default();
        self.typed_key = None;
        self.is_wrong = false;
    }

    fn show_key(&mut self, ui: &mut egui::Ui, pcs: &Pcs) {
        ui.horizontal(|ui| {
            ui.label(theme::strong("Key"));
            let key = || pcs.key.as_ref().and_then(|key| secret::unseal(key));
            let text = if self.shows_key {
                key().map_or_else(String::new, |key| key.text())
            } else {
                HIDDEN.into()
            };
            ui.add(Label::new(RichText::new(text).size(17.0)).selectable(self.shows_key));
            let show = if self.shows_key {
                "ซ่อน"
            } else {
                "แสดง"
            };
            if ui.button(show).clicked() {
                self.shows_key = !self.shows_key;
            }
            if ui.button("คัดลอก").clicked()
                && let Some(key) = key()
            {
                ui.ctx().copy_text(key.text());
            }
            if ui.button("เปลี่ยน Key").clicked() {
                self.typed_key = Some(String::new());
                self.shows_key = false;
            }
        });
    }

    fn show_pcs(&mut self, ui: &mut egui::Ui) {
        let Some(view) = &self.view else {
            if self.work.is_some() {
                hint(ui, "กำลังเริ่ม…");
            } else if self.error.is_some() && ui.button("ลองอีกครั้ง").clicked()
            {
                self.is_outdated = true;
            }
            return;
        };
        if view.layout.cells.len() > 1 {
            hint(ui, HOW);
            ui.add_space(6.0);
            let moved = show_picture(ui, view);
            for cell in view.layout.out_of_reach(view.me) {
                let name = shown(&cell.name);
                hint(
                    ui,
                    &format!("{name} อยู่เฉียงกับเครื่องอื่น เมาส์ข้ามไปไม่ได้ ลากให้ตรงแถวหรือตรงคอลัมน์"),
                );
            }
            if let (Some(moved), Some(share)) = (moved, &self.share) {
                share.node().handle().with(|steer| match moved {
                    Move::Put(id, place) => steer.put(id, place),
                    Move::Forget(id) => steer.forget(id),
                });
                ui.ctx().request_repaint();
            }
        }
        if view.linked.is_empty() {
            hint(ui, NOBODY);
        }
    }

    fn show_addresses(&mut self, ui: &mut egui::Ui, pcs: &mut Pcs) {
        ui.label(theme::strong("เครื่องที่ไม่เจอเอง"));
        let mut removed = None;
        for (i, address) in pcs.addresses.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(address);
                if ui
                    .button("ลบ")
                    .on_hover_text(format!("ลบ {address}"))
                    .clicked()
                {
                    removed = Some(i);
                }
            });
        }
        if let Some(i) = removed {
            pcs.addresses.remove(i);
        }
        ui.horizontal(|ui| {
            let field = egui::TextEdit::singleline(&mut self.typed_address)
                .hint_text("ชื่อเครื่องหรือ IP")
                .desired_width(270.0);
            let field = theme::field(ui, field);
            let enters = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let address = usable_address(&self.typed_address);
            let is_new = address
                .as_ref()
                .is_some_and(|new| !pcs.addresses.contains(new));
            let add = ui.add_enabled(is_new, Button::new("เพิ่ม"));
            if (add.clicked() || enters && is_new)
                && let Some(address) = address
            {
                pcs.addresses.push(address);
                self.typed_address.clear();
            }
        });
    }
}

fn save(settings: &mut Settings, pcs: Pcs) {
    if let Err(e) = settings.set_pcs(pcs) {
        eprintln!("cannot save the settings: {e}");
    }
}

fn start_error(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied => {
            format!("เริ่มไม่ได้ เพราะโปรแกรมอื่นใช้พอร์ต {PORT} อยู่ ปิดโปรแกรมนั้นแล้วลองอีกครั้ง")
        }
        _ => format!("เริ่มไม่สำเร็จ: {e}"),
    }
}

/// Without what would break the line in the settings, and nothing that cannot be an address.
fn usable_address(typed: &str) -> Option<String> {
    let address = typed.trim();
    let is_usable = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ':');
    (!address.is_empty() && address.len() <= 253 && address.chars().all(is_usable))
        .then(|| address.into())
}

fn hint(ui: &mut egui::Ui, text: &str) {
    let text = RichText::new(text).color(theme::colours(ui).ink_2);
    ui.add(Label::new(text).wrap());
}

fn shown(name: &str) -> &str {
    if name.is_empty() {
        "คอมไม่มีชื่อ"
    } else {
        name
    }
}

fn name_of(view: &View, id: Id) -> &str {
    let cell = view.layout.cells.iter().find(|cell| cell.id == id);
    shown(cell.map_or("", |cell| &cell.name))
}

/// What the picture says below the name of a PC.
fn status(view: &View, cell: &Cell) -> &'static str {
    if view.there == Some(cell.id) {
        "เมาส์อยู่ที่นี่"
    } else if view.guest == Some(cell.id) {
        "กำลังควบคุมเครื่องนี้"
    } else if cell.id == view.me {
        "เครื่องนี้"
    } else if view.linked.iter().any(|pc| pc.id == cell.id) {
        "เชื่อมแล้ว"
    } else {
        "ไม่ได้เชื่อมอยู่"
    }
}

/// The PCs as they stand. They are dragged to another place, or moved with the arrow keys.
fn show_picture(ui: &mut egui::Ui, view: &View) -> Option<Move> {
    const GAP: f32 = 6.0;
    let cells = &view.layout.cells;
    let (columns, rows) = (span(cells, |place| place.0), span(cells, |place| place.1));
    // Room for one more on each side.
    let (left, top) = (columns.0 - 1, rows.0 - 1);
    let (wide, high) = (columns.1 - left + 2, rows.1 - top + 2);
    let width = (ui.available_width() / f32::from(wide)).min(170.0);
    let slot = vec2(width, (width * 0.5).clamp(56.0, 74.0));
    let size = vec2(slot.x * f32::from(wide), slot.y * f32::from(high));
    let (area, _) = ui.allocate_exact_size(size, Sense::hover());
    let at = |place: (i16, i16)| {
        let corner = vec2(f32::from(place.0 - left), f32::from(place.1 - top)) * slot;
        egui::Rect::from_min_size(area.min + corner, slot).shrink(GAP / 2.0)
    };
    let colours = theme::colours(ui);
    for x in left..left + wide {
        for y in top..top + high {
            let line = Stroke::new(1.0, colours.line);
            ui.painter()
                .rect_stroke(at((x, y)), 9.0, line, StrokeKind::Inside);
        }
    }
    let mut moved = None;
    let mut dragged = None;
    for cell in cells {
        let place = (i16::from(cell.place.0), i16::from(cell.place.1));
        let id = ui.scope_id().with(cell.id);
        let response = ui.interact(at(place), id, Sense::click_and_drag());
        let is_linked = cell.id == view.me || view.linked.iter().any(|pc| pc.id == cell.id);
        let name = shown(&cell.name);
        response.widget_info(|| {
            let text = format!("{name} {} ย้ายด้วยปุ่มลูกศร", status(view, cell));
            egui::WidgetInfo::labeled(egui::Role::Button, true, text)
        });
        if response.has_focus() {
            let filter = egui::EventFilter {
                horizontal_arrows: true,
                vertical_arrows: true,
                ..Default::default()
            };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(id, filter));
            for (key, step) in [
                (egui::Key::ArrowLeft, (-1, 0)),
                (egui::Key::ArrowRight, (1, 0)),
                (egui::Key::ArrowUp, (0, -1)),
                (egui::Key::ArrowDown, (0, 1)),
            ] {
                if ui.input(|i| i.key_pressed(key)) {
                    let to = nearest(place.0 + step.0, place.1 + step.1);
                    moved = Some(Move::Put(cell.id, to));
                }
            }
        }
        let mut shape = at(place);
        if response.dragged() || response.drag_stopped() {
            // egui has forgotten the way already when the button is released.
            let way = response
                .total_drag_delta()
                .or_else(|| ui.data(|data| data.get_temp(id)));
            let way = way.unwrap_or_default();
            ui.data_mut(|data| data.insert_temp(id, way));
            shape = shape.translate(way);
            let middle = (shape.center() - area.min) / slot;
            let to = (
                left + middle.x.floor() as i16,
                top + middle.y.floor() as i16,
            );
            let to = (
                to.0.clamp(left, left + wide - 1),
                to.1.clamp(top, top + high - 1),
            );
            if response.drag_stopped() && to != place {
                moved = Some(Move::Put(cell.id, nearest(to.0, to.1)));
            } else if response.dragged() {
                let line = Stroke::new(2.0, colours.accent);
                ui.painter()
                    .rect_stroke(at(to), 9.0, line, StrokeKind::Inside);
                dragged = Some((shape, cell));
                continue;
            }
        } else if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        draw(ui, view, cell, shape, response.has_focus());
        if !is_linked {
            let corner = egui::Rect::from_min_size(
                shape.right_top() + vec2(-30.0, 2.0),
                egui::Vec2::splat(28.0),
            );
            let forget = theme::close(ui, corner, &format!("ลบ {name} ออกจากผัง"));
            if forget.clicked() {
                moved = Some(Move::Forget(cell.id));
            }
        }
    }
    // Above all others.
    if let Some((shape, cell)) = dragged {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        draw(ui, view, cell, shape, false);
    }
    moved
}

fn draw(ui: &egui::Ui, view: &View, cell: &Cell, shape: egui::Rect, is_focused: bool) {
    let colours = theme::colours(ui);
    let is_here = match view.there {
        Some(there) => there == cell.id,
        None => cell.id == view.me,
    };
    let is_linked = cell.id == view.me || view.linked.iter().any(|pc| pc.id == cell.id);
    let (fill, ink) = if is_here {
        (colours.ink, colours.sky)
    } else if is_linked {
        (colours.field, colours.ink)
    } else {
        (colours.sky, colours.ink_2)
    };
    let painter = ui.painter();
    let line = if is_focused {
        Stroke::new(2.0, colours.accent)
    } else {
        Stroke::new(1.0, colours.stone_dark)
    };
    painter.rect(shape, 9.0, fill, line, StrokeKind::Inside);
    let room = shape.width() - 16.0;
    let text = |text: &str, size: f32, strong: bool| {
        let family = if strong {
            theme::strong_family()
        } else {
            egui::FontFamily::Proportional
        };
        let font = egui::FontId::new(size, family);
        let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, ink);
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        job.halign = Align::Center;
        painter.layout_job(job)
    };
    let name = text(shown(&cell.name), 15.0, true);
    let status = text(status(view, cell), 13.0, false);
    let top = shape.center().y - (name.size().y + status.size().y) / 2.0;
    let below = top + name.size().y;
    painter.galley(egui::pos2(shape.center().x, top), name, ink);
    painter.galley(egui::pos2(shape.center().x, below), status, ink);
}

fn span(cells: &[Cell], of: impl Fn((i8, i8)) -> i8) -> (i16, i16) {
    let all = cells.iter().map(|cell| i16::from(of(cell.place)));
    let (least, most) = (all.clone().min(), all.max());
    (least.unwrap_or(0), most.unwrap_or(0))
}

fn nearest(x: i16, y: i16) -> (i8, i8) {
    let within = |at: i16| at.clamp(-i16::from(FARTHEST), i16::from(FARTHEST)) as i8;
    (within(x), within(y))
}

#[cfg(test)]
mod tests {
    use castnoah_share::mesh::Linked;

    use super::*;

    const ME: Id = Id([1; 16]);
    const B: Id = Id([2; 16]);
    const C: Id = Id([3; 16]);

    /// B is connected and C is off.
    fn view() -> View {
        let mut layout = Layout::default();
        let names = [
            (ME, "DESK".into()),
            (B, "LAPTOP".into()),
            (C, String::new()),
        ];
        layout.include(ME, &names);
        View {
            me: ME,
            layout,
            linked: vec![Linked {
                id: B,
                name: "LAPTOP".into(),
                address: [10, 0, 0, 2].into(),
            }],
            there: None,
            guest: None,
        }
    }

    fn page(view: Option<View>) -> Page {
        Page {
            share: None,
            work: None,
            is_outdated: false,
            error: None,
            view,
            shows_key: false,
            typed_key: None,
            is_wrong: false,
            typed_address: String::new(),
            starts_with_windows: false,
        }
    }

    #[test]
    fn says_where_the_mouse_is() {
        let mut page = page(Some(view()));
        assert_eq!(page.says().unwrap().1, "Cast: เชื่อมกับ LAPTOP");
        page.view.as_mut().unwrap().there = Some(B);
        assert_eq!(page.says().unwrap().1, "เมาส์และคีย์บอร์ดอยู่ที่ LAPTOP");
        let mut guest = view();
        guest.guest = Some(B);
        page.view = Some(guest);
        assert_eq!(page.says().unwrap().0, Mood::Showing);
        page.error = Some("x".into());
        assert_eq!(page.says().unwrap().0, Mood::Problem);
        page.error = None;
        page.view = None;
        assert_eq!(page.says(), None);
    }

    #[test]
    fn only_addresses_are_taken() {
        assert_eq!(
            usable_address(" laptop.local "),
            Some("laptop.local".into())
        );
        assert_eq!(
            usable_address("100.64.0.9:4000"),
            Some("100.64.0.9:4000".into())
        );
        for wrong in ["", "  ", "a b", "a\nb", "http://x"] {
            assert_eq!(usable_address(wrong), None);
        }
    }

    fn frame(ctx: &egui::Context, events: Vec<egui::Event>, view: &View) -> Option<Move> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(600.0, 600.0),
            )),
            events,
            ..Default::default()
        };
        let mut moved = None;
        let mut output = ctx.run_ui(input, |ui| moved = show_picture(ui, view));
        output.textures_delta.clear();
        moved
    }

    /// With three beside each other, the picture is five wide and three high.
    fn slot(column: u8, row: u8) -> egui::Pos2 {
        let width = 600.0 / 5.0;
        let high = (width * 0.5_f32).clamp(56.0, 74.0);
        egui::pos2(
            width * (f32::from(column) + 0.5),
            high * (f32::from(row) + 0.5),
        )
    }

    fn press(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn a_pc_is_dragged_to_another_place() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let view = view();
        frame(&ctx, vec![], &view);
        let (from, to) = (slot(2, 1), slot(1, 0));
        frame(&ctx, vec![egui::Event::PointerMoved(from)], &view);
        assert_eq!(frame(&ctx, vec![press(from, true)], &view), None);
        assert_eq!(
            frame(&ctx, vec![egui::Event::PointerMoved(to)], &view),
            None
        );
        let moved = frame(&ctx, vec![press(to, false)], &view);
        assert_eq!(moved, Some(Move::Put(B, (0, -1))));
        assert_eq!(frame(&ctx, vec![], &view), None);
    }

    #[test]
    fn only_a_pc_that_is_off_can_be_removed() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let view = view();
        let corner = |column| {
            let middle = slot(column, 1);
            middle + vec2(60.0 - 3.0 - 16.0, -30.0 + 3.0 + 16.0)
        };
        for (column, expected) in [(2, None), (3, Some(Move::Forget(C)))] {
            let pos = corner(column);
            frame(&ctx, vec![], &view);
            frame(&ctx, vec![egui::Event::PointerMoved(pos)], &view);
            frame(&ctx, vec![press(pos, true)], &view);
            assert_eq!(frame(&ctx, vec![press(pos, false)], &view), expected);
        }
    }
}
