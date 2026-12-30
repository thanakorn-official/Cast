//! The page for the devices on USB: how each stands, what it is to be for the PC, and the button that begins.
//! It knows only what it shows. `ui.rs` knows the devices and does what is pressed.

use castnoah_host::adb::{Device, DeviceState};
use castnoah_host::fit::{self, FitError, Remedy};
use castnoah_host::say;
use castnoah_host::session::{ScreenMode, SessionState};
use castnoah_host::stats::StatsSnapshot;
use castnoah_host::words::Words;
use eframe::egui::{self, CornerRadius, Sense, Shape, Stroke, StrokeKind, Vec2, vec2};

use crate::parts::{self, Button, PAD, Stone, Tone};
use crate::theme::{self, CARD, Text};

pub const START: Words = Words("เริ่ม", "Start");
pub const STOP: Words = Words("หยุด", "Stop");
pub const FITTING_NOW: Words = Words("กำลังปรับ…", "Fitting…");
pub const STOPPING: Words = Words("กำลังหยุด…", "Stopping…");
const INSTALL_DRIVER: Words = Words("ติดตั้งไดรเวอร์", "Install the driver");
/// What to do, in this order, until a device is listed.
const HOW_TO: [(Words, Words); 3] = [
    (
        Words("เสียบสาย USB เข้าคอม", "Plug it into the PC over USB"),
        Words(
            "มือถือหรือแท็บเล็ต Android ก็ได้ สายต้องส่งข้อมูลได้ สายที่ชาร์จอย่างเดียวใช้ไม่ได้",
            "An Android phone or tablet. The cable has to carry data: one that only charges does not work",
        ),
    ),
    (
        Words("เปิด USB debugging บนเครื่องนั้น", "Turn on USB debugging on it"),
        Words(
            "อยู่ในตั้งค่า > ตัวเลือกสำหรับนักพัฒนา ถ้ายังไม่มีเมนูนี้ ให้ไปที่ตั้งค่า > เกี่ยวกับโทรศัพท์ แล้วแตะหมายเลขบิลด์ 7 ครั้ง",
            "It is in Settings > Developer options. If that is not there yet, go to Settings > About phone and tap Build number 7 times",
        ),
    ),
    (
        Words("กดอนุญาตบนหน้าจอเครื่องนั้น", "Allow it on the device's screen"),
        Words(
            "แล้วชื่อเครื่องจะขึ้นตรงนี้เอง",
            "Then the device shows up here by itself",
        ),
    ),
];
/// Installing the app and adding the display take 3 to 9 s, unless Windows takes long to allow
/// capturing it.
const OPENING_EXTENDED: Words = Words(
    "กำลังเชื่อมต่อและเปิดจอเสริม ปกติไม่เกิน 10 วินาที บางครั้งอาจถึง 1 นาที…",
    "Connecting and adding the screen. This takes up to 10 seconds, once in a while a minute…",
);
const BLACK_BARS: Words = Words(
    "มีแถบดำ เพราะยังไม่มีขนาดจอที่พอดี",
    "There are black bars, because no screen size fits yet",
);
const TOO_SLOW: Words = Words(
    "จอเสมือนยังช้ากว่าจออุปกรณ์ ปรับแล้วภาพจะลื่นเท่าที่อุปกรณ์แสดงได้",
    "The PC's side is slower than the device's screen. Fitting it makes the picture as smooth as the device can show",
);
/// The driver was given the size before.
const REGISTERED: Words = Words(
    "เพิ่มขนาดไว้แล้ว แต่ไดรเวอร์ยังไม่ใช้ รีสตาร์ตคอมหนึ่งครั้ง \
    (เลือก Restart ไม่ใช่ปิดแล้วเปิด) ถ้ายังมีแถบดำ แปลว่าไดรเวอร์ไม่รับขนาดนี้ ใช้ต่อได้ตามปกติ",
    "The size was added, but the driver does not use it yet. Restart the PC once \
    (choose Restart, not off and on). If the black bars stay, the driver refuses this size, and everything still works",
);
const NO_REMEDY: Words = Words(
    "มีแถบดำ เพราะไดรเวอร์ไม่มีขนาดที่พอดี ใช้ต่อได้ตามปกติ",
    "There are black bars, because the driver has no size that fits. Everything still works",
);
pub const ONE_EXTENDS: Words = Words(
    "จอเสริมและจอหลักใช้ได้ทีละเครื่อง เลือก \"แสดงซ้ำ\" หรือหยุดอีกเครื่องก่อน",
    "Only one device at a time can be an extra or the main screen. Choose \"Duplicate\", or stop the other one first",
);
const READY: Words = Words("พร้อม", "Ready");
const SHOWING: Words = Words("กำลังแสดง", "Showing");
const CONNECTING: Words = Words("กำลังเชื่อมต่อ…", "Connecting…");
const PAUSED: Words = Words(
    "พักอยู่ เปิด Cast จากหน้าแอปล่าสุดบนอุปกรณ์เพื่อแสดงต่อ",
    "Paused. Open Cast from the device's recent apps to go on",
);
const UNAUTHORIZED: Words = Words(
    "ปลดล็อกเครื่องนั้น แล้วกดอนุญาต USB debugging ถ้าไม่มีคำถามขึ้นมา ให้ถอดสายแล้วเสียบใหม่",
    "Unlock the device and allow USB debugging on it. If it does not ask, unplug the cable and plug it in again",
);
const OFFLINE: Words = Words(
    "อุปกรณ์ไม่ตอบสนอง กำลังเชื่อมใหม่ให้เอง ถ้านานเกินครึ่งนาทีให้ถอดสายแล้วเสียบใหม่",
    "The device does not answer. Cast is connecting again. If that takes over half a minute, unplug the cable and plug it in again",
);
const UNPLUGGED: Words = Words(
    "สายหลุด เสียบกลับแล้วจะแสดงต่อเอง",
    "The cable came out. Plug it in again, and it goes on by itself",
);
const FIGURES: Words = Words(
    "จำนวนภาพต่อวินาที และเวลาตั้งแต่จับภาพบนคอมจนขึ้นจออุปกรณ์ ยิ่งน้อยยิ่งไว",
    "Pictures per second, and the time from the PC to the device's screen: the less, the quicker",
);
const FIT: Words = Words("ปรับให้พอดีจอ", "Fit to the screen");
pub const FITTING: Words = Words(
    "กำลังปรับขนาดจอ ถ้า Windows ถามว่าจะอนุญาตหรือไม่ ให้กด \"ใช่\" ภาพจะหายไปครู่เดียวแล้วกลับมาเอง",
    "Changing the screen size. If Windows asks for permission, press \"Yes\". The picture goes away for a moment and comes back",
);
const ALONE: Words = Words(
    "ไม่พบจอคอม จึงแสดงบนอุปกรณ์ให้เอง ต่อจอกลับมาแล้วจะหยุดเอง",
    "The PC has no screen, so this began by itself. It stops when a screen is back",
);
/// The ways to use a device: name, and what it means.
const MODES: [(ScreenMode, Words, Words); 3] = [
    (
        ScreenMode::Mirror,
        Words("แสดงซ้ำ", "Duplicate"),
        Words(
            "อุปกรณ์แสดงภาพเดียวกับจอคอม",
            "The device shows the same picture as the PC's screen",
        ),
    ),
    (
        ScreenMode::Extend,
        Words("จอเสริม", "Extra screen"),
        Words(
            "อุปกรณ์เป็นอีกจอข้างจอคอม ลากหน้าต่างไปวางได้",
            "The device is one more screen beside the PC's. Drag windows onto it",
        ),
    ),
    (
        ScreenMode::Main,
        Words("จอหลัก", "Main screen"),
        Words(
            "ย้ายทุกหน้าต่างมาที่อุปกรณ์นี้ และปิดจออื่นไว้จนกว่าจะหยุดหรือถอดสาย",
            "Every window moves to this device, and the other screens stay off until you stop or unplug it",
        ),
    ),
];

/// What a mode is called, and what it means.
pub fn mode_words(mode: ScreenMode) -> (Words, Words) {
    let [(_, name, means), others @ ..] = MODES;
    let found = others.into_iter().find(|(other, ..)| *other == mode);
    found.map_or((name, means), |(_, name, means)| (name, means))
}

// ---- What there is to say about a device ----

/// What the line below a device says.
pub fn status_text(d: &Device, s: Option<&SessionState>) -> String {
    let text = match s {
        Some(SessionState::Connecting) => CONNECTING,
        Some(SessionState::Streaming) => SHOWING,
        Some(SessionState::Paused) => PAUSED,
        Some(SessionState::Ended(Some(message))) => return message.clone(),
        Some(SessionState::Ended(None)) | None => match d.state {
            DeviceState::Ready => READY,
            DeviceState::Unauthorized => UNAUTHORIZED,
            DeviceState::Offline => OFFLINE,
        },
    };
    text.into()
}

/// What has been measured while a device shows the screen. Zero means that there was nothing to measure.
fn figures(stats: StatsSnapshot) -> Vec<String> {
    let mut figures = Vec::new();
    if stats.fps > 0.0 {
        figures.push(format!("{:.0} fps", stats.fps));
    }
    if stats.latency_ms_p50 > 0.0 {
        let time = stats.latency_ms_p50.round();
        figures.push(say!("หน่วง {:.0} ms", "{:.0} ms delay", time));
    }
    figures
}

/// `adb` writes the spaces of a name as underscores. It gives a device whose name it does not know yet its
/// serial number.
pub fn readable(device: &Device) -> String {
    if device.model == device.serial {
        let serial = &device.serial;
        return say!("อุปกรณ์ใหม่ ({serial})", "New device ({serial})");
    }
    device.model.replace('_', " ")
}

/// What is shown of a device beside its name.
#[derive(Debug, PartialEq)]
pub struct View {
    pub tone: Tone,
    pub status: String,
    pub figures: Vec<String>,
    /// What the chosen mode means, while another can be chosen.
    pub means: Option<String>,
    /// About black bars.
    pub bars: Option<String>,
    /// The size that the button below that adds. Without one, there is no button.
    pub fit: Option<fit::Size>,
    pub mode: ScreenMode,
    pub can_choose: bool,
    /// The chosen mode does not work before the driver is installed, which comes first.
    pub needs_driver: bool,
    /// What the main button says, and whether it can be pressed.
    pub button: Words,
    pub enabled: bool,
}

impl View {
    fn stone(&self) -> Stone {
        match self.tone {
            Tone::Live => Stone::Whole,
            _ if self.is_ready() => Stone::Outline,
            _ => Stone::Half,
        }
    }

    fn is_ready(&self) -> bool {
        self.button == START && self.enabled
    }

    /// To press the button is what the user will do next.
    fn is_next(&self) -> bool {
        self.is_ready() && !self.needs_driver
    }
}

/// What the user can press on a device.
#[derive(Debug, PartialEq)]
pub enum Action {
    /// The main button.
    StartOrStop,
    Choose(ScreenMode),
    Fit(fit::Size),
}

/// A device with a session. `note` says why the display was not fitted before, and `remedy` is
/// there while the display does not suit the device: there are black bars, or it is too slow.
pub fn running_view(
    device: &Device,
    mode: ScreenMode,
    note: Option<&str>,
    state: &SessionState,
    stats: StatsSnapshot,
    remedy: Option<(Remedy, bool)>,
) -> View {
    let status = match state {
        SessionState::Connecting if mode.adds_display() => OPENING_EXTENDED.into(),
        state => status_text(device, Some(state)),
    };
    let tone = match state {
        SessionState::Connecting => Tone::Busy,
        SessionState::Streaming => Tone::Live,
        SessionState::Paused | SessionState::Ended(Some(_)) => Tone::Warns,
        SessionState::Ended(None) => Tone::Quiet,
    };
    let is_live = *state == SessionState::Streaming;
    let remedy = remedy.filter(|_| is_live);
    let bars = match remedy {
        // Nothing can be done about it, and it hardly shows.
        Some((Remedy::Full | Remedy::Registered | Remedy::Nothing, false)) => None,
        Some((Remedy::Full, _)) => Some(FitError::Full.to_string()),
        Some((remedy, bars)) => {
            let text = match remedy {
                Remedy::Registered => REGISTERED,
                Remedy::Nothing => NO_REMEDY,
                _ if bars => BLACK_BARS,
                _ => TOO_SLOW,
            };
            Some(note.map_or_else(|| text.into(), String::from))
        }
        None => note
            .filter(|_| *state == SessionState::Connecting)
            .map(String::from),
    };
    View {
        tone,
        status,
        figures: if is_live { figures(stats) } else { Vec::new() },
        means: None,
        bars,
        fit: match remedy {
            Some((Remedy::Add(size), _)) => Some(size),
            _ => None,
        },
        mode,
        can_choose: false,
        needs_driver: false,
        button: STOP,
        enabled: true,
    }
}

/// A device that is to go on when it is plugged in again, or when its user has allowed that.
pub fn waiting_view(device: &Device, attached: bool, mode: ScreenMode) -> View {
    let status = if attached && device.state != DeviceState::Ready {
        status_text(device, None)
    } else {
        UNPLUGGED.into()
    };
    View {
        tone: Tone::Warns,
        status,
        figures: Vec::new(),
        means: None,
        bars: None,
        fit: None,
        mode,
        can_choose: false,
        needs_driver: false,
        button: STOP,
        enabled: true,
    }
}

// ---- The page ----

/// What came of looking for devices.
pub enum Finds<'a> {
    Looking,
    /// This PC had no `adb`, and this many percent of it have arrived.
    Fetching(u8),
    Listed,
    Failed(&'a str),
}

/// What there is to say about the driver for virtual displays.
pub struct Driver {
    pub tone: Tone,
    pub text: String,
    /// How much of it has arrived.
    pub percent: Option<u8>,
    /// It can be installed from here.
    pub offers: bool,
}

pub struct Devices<'a> {
    pub rows: &'a [(Device, View)],
    pub finds: Finds<'a>,
    /// It began by itself, because the PC has no screen.
    pub alone: bool,
    pub driver: Option<Driver>,
}

#[derive(Debug, PartialEq)]
pub enum Press {
    Row(Device, Action),
    InstallDriver,
}

impl Devices<'_> {
    /// How things are, in one line, and what to do next.
    pub fn headline(&self) -> (String, Option<Words>) {
        let names = |is: fn(&View) -> bool| -> Vec<String> {
            let found = self.rows.iter().filter(|(_, view)| is(view));
            found.map(|(device, _)| readable(device)).collect()
        };
        let live = names(|view| view.tone == Tone::Live);
        let begun = names(|view| view.button == STOP);
        let ready = names(View::is_ready);
        let title = match (&live[..], &begun[..], &ready[..]) {
            ([name], ..) => say!("กำลังแสดงบน {name}", "Showing on {name}"),
            ([_, _, ..], ..) => {
                let count = live.len();
                say!("กำลังแสดงบน {count} อุปกรณ์", "Showing on {count} devices")
            }
            (_, [name, ..], _) => say!("กำลังเริ่มบน {name}", "Starting on {name}"),
            (_, _, [name]) => say!("{name} พร้อมแล้ว", "{name} is ready"),
            (_, _, [_, _, ..]) => {
                let count = ready.len();
                say!("{count} อุปกรณ์พร้อมแล้ว", "{count} devices are ready")
            }
            _ => match (&self.finds, self.rows) {
                (Finds::Failed(_), _) => {
                    Words("ยังคุยกับอุปกรณ์ไม่ได้", "Cannot talk to devices yet").into()
                }
                (_, [(device, _), ..]) => {
                    let name = readable(device);
                    say!("{name} ยังไม่พร้อม", "{name} is not ready yet")
                }
                (Finds::Looking, _) => Words("กำลังค้นหาอุปกรณ์…", "Looking for devices…").into(),
                (Finds::Fetching(_), _) => {
                    Words("กำลังเตรียมใช้ครั้งแรก…", "Getting ready for the first time…").into()
                }
                _ => Words("ยังไม่มีอุปกรณ์", "No device yet").into(),
            },
        };
        let below = if !begun.is_empty() {
            None
        } else if !ready.is_empty() {
            Some(Words(
                "เลือกว่าจะใช้เป็นจอแบบไหน แล้วกดเริ่ม",
                "Choose what kind of screen it is to be, then press Start",
            ))
        } else if self.rows.is_empty() && !matches!(self.finds, Finds::Failed(_)) {
            Some(Words(
                "ใช้มือถือหรือแท็บเล็ต Android เป็นจอของคอมผ่านสาย USB",
                "Use an Android phone or tablet as a screen of this PC over USB",
            ))
        } else {
            None
        };
        (title, below)
    }

    /// The whole page.
    pub fn show(&self, ui: &mut egui::Ui) -> Option<Press> {
        let (title, below) = self.headline();
        parts::head(ui, &title, below.map(Words::get), None);
        self.show_list(ui)
    }

    /// The devices, or how to get one there.
    pub fn show_list(&self, ui: &mut egui::Ui) -> Option<Press> {
        match self.finds {
            Finds::Failed(error) => {
                parts::note(ui, Tone::Danger, None, |ui| {
                    theme::text(ui, Text::Body, error);
                });
                ui.add_space(6.0);
            }
            Finds::Fetching(percent) => {
                parts::note(ui, Tone::Busy, None, |ui| {
                    let text = say!(
                        "กำลังโหลด adb จาก Google ครั้งเดียว ({percent}%) ใช้คุยกับอุปกรณ์ผ่านสาย USB",
                        "Getting adb from Google, this once ({percent}%). It talks to devices over USB"
                    );
                    theme::text(ui, Text::Body, &text);
                    parts::progress(ui, percent);
                });
                ui.add_space(6.0);
            }
            Finds::Looking | Finds::Listed => {}
        }
        if self.rows.is_empty() && !matches!(self.finds, Finds::Failed(_)) {
            on_stage(ui, Stone::Outline, |ui| parts::steps(ui, &HOW_TO));
        }
        let mut pressed =
            show_rows(ui, self.rows).map(|(device, action)| Press::Row(device, action));
        if self.alone {
            ui.add_space(4.0);
            theme::text(ui, Text::Hint, ALONE.get());
        }
        if let Some(driver) = &self.driver {
            ui.add_space(6.0);
            if show_driver(ui, driver) {
                pressed = Some(Press::InstallDriver);
            }
        }
        pressed
    }
}

/// Returns whether the user wants to install it.
pub fn show_driver(ui: &mut egui::Ui, driver: &Driver) -> bool {
    if driver.offers {
        let button = Button::primary(INSTALL_DRIVER.get());
        return parts::offer(ui, driver.tone, &driver.text, driver.percent, button).clicked();
    }
    parts::note(ui, driver.tone, None, |ui| {
        theme::text(ui, Text::Body, &driver.text);
        if let Some(percent) = driver.percent {
            parts::progress(ui, percent);
        }
    });
    false
}

/// Returns what was pressed, and on which device.
fn show_rows(ui: &mut egui::Ui, rows: &[(Device, View)]) -> Option<(Device, Action)> {
    let mut clicked = None;
    let is_only = rows.iter().filter(|(_, view)| view.is_next()).count() == 1;
    for (i, (device, view)) in rows.iter().enumerate() {
        if i > 0 {
            ui.add_space(parts::BETWEEN);
        }
        // Without an id of its own, a button would take over the press on the one that was in
        // its place before.
        let pressed = ui.push_id(&device.serial, |ui| {
            show_row(ui, &readable(device), view, is_only)
        });
        if let Some(action) = pressed.inner {
            clicked = Some((device.clone(), action));
        }
    }
    clicked
}

/// From this width on there is room for a statue beside everything else.
const WIDE: f32 = 540.0;
const BUTTON_WIDTH: f32 = 96.0;

/// A box with a moai on its left, as high as the box.
fn on_stage<R>(ui: &mut egui::Ui, stone: Stone, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    const STAGE: f32 = 120.0;
    const LEAST: f32 = 128.0;
    if ui.available_width() < WIDE {
        return parts::card(ui, add);
    }
    let colours = theme::colours(ui);
    // Below everything else, once it is known how high that is.
    let below = ui.painter().add(Shape::Noop);
    let shown = egui::Frame::new().inner_margin(PAD).show(ui, |ui| {
        ui.set_min_height(LEAST - 2.0 * PAD);
        let row = ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(STAGE);
            parts::column(ui, ui.available_width(), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                add(ui)
            })
        });
        row.inner
    });
    let place = shown.response.rect;
    let line = Stroke::new(1.0, colours.line);
    let ground =
        egui::epaint::RectShape::new(place, CARD, colours.raised, line, StrokeKind::Inside);
    // Within the line around the box. In a contrast theme it has a line itself, in the same place.
    let line = if colours.is_contrast { 0 } else { 1 };
    let round = CornerRadius {
        nw: CARD.nw - line,
        sw: CARD.sw - line,
        ne: 0,
        se: 0,
    };
    let left = (place.shrink(f32::from(line))).with_max_x(place.left() + STAGE);
    let stage = parts::stand(ui, left, round, stone);
    ui.painter()
        .set(below, Shape::Vec(vec![ground.into(), stage]));
    shown.inner
}

/// A device: its name with how it stands below, what it is to be, and the button. In a narrow window each gets a line
/// of its own. `is_only`: no other device can start.
fn show_row(ui: &mut egui::Ui, name: &str, view: &View, is_only: bool) -> Option<Action> {
    if ui.available_width() < WIDE {
        return parts::card(ui, |ui| show_narrow(ui, name, view, is_only));
    }
    on_stage(ui, view.stone(), |ui| {
        let mut action = None;
        let mut is_pressed = false;
        parts::beside(
            ui,
            (BUTTON_WIDTH, 0.0),
            |ui| {
                show_name(ui, name, view);
                show_status(ui, view);
                action = show_more(ui, name, view, false);
            },
            |ui| is_pressed = show_button(ui, name, view, is_only, BUTTON_WIDTH),
        );
        is_pressed.then_some(Action::StartOrStop).or(action)
    })
}

fn show_narrow(ui: &mut egui::Ui, name: &str, view: &View, is_only: bool) -> Option<Action> {
    const TILE: f32 = 56.0;
    /// What a name needs beside the button.
    const NAME: f32 = 130.0;
    let mut is_pressed = false;
    let gap = 12.0;
    let room = ui.available_width() - TILE - gap;
    let is_beside = room - BUTTON_WIDTH - gap >= NAME;
    let left = if is_beside {
        room - BUTTON_WIDTH - gap
    } else {
        room
    };
    let figures: f32 = (view.figures.iter())
        .map(|figure| theme::width_of(ui, Text::Hint, figure) + 10.0)
        .sum();
    let status = theme::width_of(ui, Text::Hint, &view.status) + figures + 24.0;
    // What does not fit beside the button gets the whole width.
    let is_long = status > left;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        let (place, _) = ui.allocate_exact_size(Vec2::splat(TILE), Sense::hover());
        let stand = parts::stand(ui, place, CornerRadius::same(11), view.stone());
        ui.painter().add(stand);
        parts::column(ui, left, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
            show_name(ui, name, view);
            if !is_long {
                show_status(ui, view);
            }
        });
        if is_beside {
            is_pressed = show_button(ui, name, view, is_only, BUTTON_WIDTH);
        }
    });
    if is_long {
        ui.add_space(2.0);
        show_status(ui, view);
    }
    let action = show_more(ui, name, view, true);
    if !is_beside {
        ui.add_space(4.0);
        is_pressed = show_button(ui, name, view, is_only, ui.available_width());
    }
    is_pressed.then_some(Action::StartOrStop).or(action)
}

/// The name in line with the button, and what the device is, beside it or below.
fn show_name(ui: &mut egui::Ui, name: &str, view: &View) {
    let mode = mode_words(view.mode).0.get();
    let mode = (!view.can_choose).then_some(mode);
    let both = theme::width_of(ui, Text::Heading, name) + 40.0;
    let both = both + mode.map_or(0.0, |mode| theme::width_of(ui, Text::Small, mode));
    let is_line = both <= ui.available_width();
    ui.horizontal(|ui| {
        ui.set_min_height(theme::BUTTON);
        theme::text(ui, Text::Heading, name);
        if let Some(mode) = mode.filter(|_| is_line) {
            parts::badge(ui, mode);
        }
    });
    if let Some(mode) = mode.filter(|_| !is_line) {
        parts::badge(ui, mode);
    }
}

fn show_status(ui: &mut egui::Ui, view: &View) {
    parts::status(ui, view.tone, &view.status, &view.figures, FIGURES.get());
}

fn show_button(ui: &mut egui::Ui, name: &str, view: &View, is_only: bool, width: f32) -> bool {
    let text = view.button.get();
    let button = match (view.is_next(), is_only) {
        (true, true) => Button::primary(text),
        (true, false) => Button::soft(text),
        _ => Button::new(text),
    };
    let button = ui.add_enabled(view.enabled, button.wide(width));
    parts::belongs_to(ui, &button, name);
    button.clicked()
}

/// What the device is to be, or what can be done about its picture.
fn show_more(ui: &mut egui::Ui, name: &str, view: &View, fills: bool) -> Option<Action> {
    let mut action = None;
    if view.can_choose {
        ui.add_space(6.0);
        let modes = MODES.map(|(mode, name, means)| (mode, name.get(), means.get()));
        action = parts::choice(ui, name, &modes, view.mode, fills).map(Action::Choose);
    }
    if let Some(means) = &view.means {
        theme::text(ui, Text::Hint, means);
    }
    if let Some(bars) = &view.bars {
        ui.add_space(4.0);
        theme::text(ui, Text::Hint, bars);
    }
    if let Some(size) = view.fit {
        let button = ui.add(Button::new(FIT.get()));
        parts::belongs_to(ui, &button, name);
        if button.clicked() {
            action = Some(Action::Fit(size));
        }
    }
    action
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn device(serial: &str, state: DeviceState) -> Device {
        Device {
            serial: serial.into(),
            model: format!("model-{serial}"),
            state,
        }
    }

    pub fn ready(serial: &str) -> Device {
        device(serial, DeviceState::Ready)
    }

    #[test]
    fn says_what_is_wrong_with_a_device() {
        let text = |state| status_text(&device("a", state), None);
        assert_eq!(text(DeviceState::Unauthorized), UNAUTHORIZED);
        assert_eq!(text(DeviceState::Offline), OFFLINE);
        assert_eq!(text(DeviceState::Ready), "พร้อม");
    }

    #[test]
    fn says_what_a_session_is_doing() {
        let text = |s| status_text(&ready("a"), Some(&s));
        assert_eq!(text(SessionState::Connecting), "กำลังเชื่อมต่อ…");
        assert_eq!(text(SessionState::Streaming), "กำลังแสดง");
        assert_eq!(
            text(SessionState::Paused),
            "พักอยู่ เปิด Cast จากหน้าแอปล่าสุดบนอุปกรณ์เพื่อแสดงต่อ"
        );
        assert_eq!(text(SessionState::Ended(Some("สายหลุด".into()))), "สายหลุด");
        assert_eq!(text(SessionState::Ended(None)), "พร้อม");
    }

    #[test]
    fn a_session_that_ended_quietly_leaves_the_device_state() {
        let text = status_text(
            &device("a", DeviceState::Offline),
            Some(&SessionState::Ended(None)),
        );
        assert_eq!(text, OFFLINE);
    }

    #[test]
    fn shows_rounded_figures_while_streaming() {
        let text = |fps, latency_ms_p50| {
            figures(StatsSnapshot {
                fps,
                latency_ms_p50,
                latency_ms_p95: 99.0,
            })
        };
        assert_eq!(text(59.6, 41.5), ["60 fps", "หน่วง 42 ms"]);
        // A still screen: only repeats, which have no latency.
        assert_eq!(text(60.0, 0.0), ["60 fps"]);
        assert_eq!(text(0.0, 0.0), [""; 0]);
    }

    #[test]
    fn waiting_for_the_cable_can_be_stopped() {
        let view = waiting_view(&ready("a"), false, ScreenMode::Extend);
        assert_eq!((view.button, view.enabled), (STOP, true));
        assert_eq!((view.mode, view.can_choose), (ScreenMode::Extend, false));
        assert_eq!(view.status, UNPLUGGED);
        // Then the user has to do something else.
        let asks = device("a", DeviceState::Unauthorized);
        let view = waiting_view(&asks, true, ScreenMode::Extend);
        assert_eq!(view.status, UNAUTHORIZED);
        assert!(view.enabled);
    }

    const FIGURES: StatsSnapshot = StatsSnapshot {
        fps: 60.0,
        latency_ms_p50: 0.0,
        latency_ms_p95: 0.0,
    };

    /// What is said while there are black bars, and the size that the button adds.
    fn bars(
        state: SessionState,
        note: Option<&str>,
        remedy: Option<Remedy>,
    ) -> (Option<String>, Option<fit::Size>) {
        let view = running_view(
            &ready("a"),
            ScreenMode::Extend,
            note,
            &state,
            FIGURES,
            remedy.map(|remedy| (remedy, true)),
        );
        assert_eq!((view.button, view.enabled), (STOP, true));
        assert_eq!((view.mode, view.can_choose), (ScreenMode::Extend, false));
        (view.bars, view.fit)
    }

    #[test]
    fn says_that_opening_the_extended_display_takes_a_while() {
        let status = |mode| {
            let state = SessionState::Connecting;
            running_view(&ready("a"), mode, None, &state, FIGURES, None).status
        };
        assert_eq!(status(ScreenMode::Mirror), "กำลังเชื่อมต่อ…");
        assert_eq!(
            status(ScreenMode::Extend),
            "กำลังเชื่อมต่อและเปิดจอเสริม ปกติไม่เกิน 10 วินาที บางครั้งอาจถึง 1 นาที…"
        );
    }

    #[test]
    fn offers_to_fit_the_display_while_there_are_black_bars() {
        let streaming = || SessionState::Streaming;
        let add = Remedy::Add((1528, 720, 60));
        assert_eq!(bars(streaming(), None, None), (None, None));
        let text = "มีแถบดำ เพราะยังไม่มีขนาดจอที่พอดี";
        assert_eq!(
            bars(streaming(), None, Some(add)),
            (Some(text.into()), Some((1528, 720, 60)))
        );
        // Asking for administrator rights again would change nothing.
        let registered = "เพิ่มขนาดไว้แล้ว แต่ไดรเวอร์ยังไม่ใช้ รีสตาร์ตคอมหนึ่งครั้ง (เลือก Restart ไม่ใช่ปิดแล้วเปิด) ถ้ายังมีแถบดำ แปลว่าไดรเวอร์ไม่รับขนาดนี้ ใช้ต่อได้ตามปกติ";
        assert_eq!(
            bars(streaming(), None, Some(Remedy::Registered)),
            (Some(registered.into()), None)
        );
        let nothing = "มีแถบดำ เพราะไดรเวอร์ไม่มีขนาดที่พอดี ใช้ต่อได้ตามปกติ";
        assert_eq!(
            bars(streaming(), None, Some(Remedy::Nothing)),
            (Some(nothing.into()), None)
        );
        assert_eq!(
            bars(streaming(), None, Some(Remedy::Full)),
            (Some(FitError::Full.to_string()), None)
        );
        for state in [
            SessionState::Connecting,
            SessionState::Paused,
            SessionState::Ended(None),
        ] {
            assert_eq!(bars(state, None, Some(add)), (None, None));
        }
    }

    #[test]
    fn offers_to_speed_up_a_display_that_fits() {
        let view = |remedy| {
            let (mode, state) = (ScreenMode::Main, SessionState::Streaming);
            let remedy = Some((remedy, false));
            let view = running_view(&ready("a"), mode, None, &state, FIGURES, remedy);
            (view.bars, view.fit)
        };
        let size = (2400, 1080, 90);
        assert_eq!(view(Remedy::Add(size)), (Some(TOO_SLOW.into()), Some(size)));
        assert_eq!(view(Remedy::Registered), (None, None));
    }

    #[test]
    fn says_why_the_display_was_not_fitted() {
        let note = FitError::Declined.to_string();
        let said = Some(note.clone());
        let add = Remedy::Add((1528, 720, 60));
        assert_eq!(
            bars(SessionState::Connecting, Some(&note), None),
            (said.clone(), None)
        );
        assert_eq!(
            bars(SessionState::Streaming, Some(&note), Some(add)),
            (said, Some((1528, 720, 60)))
        );
        // The device was turned, and now there are no black bars.
        assert_eq!(
            bars(SessionState::Streaming, Some(&note), None),
            (None, None)
        );
    }

    #[test]
    fn a_device_without_a_name_is_called_new() {
        let mut new = device("R5CT", DeviceState::Unauthorized);
        new.model = "R5CT".into();
        assert_eq!(readable(&new), "อุปกรณ์ใหม่ (R5CT)");
        new.model = "Galaxy_Tab_S9".into();
        assert_eq!(readable(&new), "Galaxy Tab S9");
    }

    pub fn idle() -> View {
        View {
            tone: Tone::Quiet,
            status: "พร้อม".into(),
            figures: Vec::new(),
            means: Some(MODES[0].2.into()),
            bars: None,
            fit: None,
            mode: ScreenMode::Mirror,
            can_choose: true,
            needs_driver: false,
            button: START,
            enabled: true,
        }
    }

    pub fn showing(mode: ScreenMode) -> View {
        let state = SessionState::Streaming;
        let stats = StatsSnapshot {
            latency_ms_p50: 42.0,
            ..FIGURES
        };
        running_view(&ready("a"), mode, None, &state, stats, None)
    }

    #[test]
    fn the_page_says_first_how_things_are() {
        let says = |rows: &[(Device, View)], finds| {
            let page = Devices {
                rows,
                finds,
                alone: false,
                driver: None,
            };
            let (title, below) = page.headline();
            (title, below.is_some())
        };
        let live = || (ready("b"), showing(ScreenMode::Extend));
        let idle = |serial| (ready(serial), idle());
        let locked = || {
            let view = View {
                enabled: false,
                ..self::idle()
            };
            (device("c", DeviceState::Unauthorized), view)
        };
        let title = |rows: &[_]| says(rows, Finds::Listed);
        // Whatever is on comes before whatever could be.
        assert_eq!(
            title(&[idle("a"), live()]),
            ("กำลังแสดงบน model-b".into(), false)
        );
        assert_eq!(title(&[live(), live()]).0, "กำลังแสดงบน 2 อุปกรณ์");
        assert_eq!(title(&[idle("a")]), ("model-a พร้อมแล้ว".into(), true));
        assert_eq!(title(&[idle("a"), idle("b")]).0, "2 อุปกรณ์พร้อมแล้ว");
        assert_eq!(title(&[locked()]), ("model-c ยังไม่พร้อม".into(), false));
        assert_eq!(title(&[]), ("ยังไม่มีอุปกรณ์".into(), true));
        assert_eq!(says(&[], Finds::Looking).0, "กำลังค้นหาอุปกรณ์…");
        let failed = says(&[], Finds::Failed("adb"));
        assert_eq!(failed, ("ยังคุยกับอุปกรณ์ไม่ได้".into(), false));
    }

    // ---- What can be pressed ----

    /// One frame of a window of this width with `rows`, and what was pressed.
    fn show(
        ctx: &egui::Context,
        width: f32,
        events: Vec<egui::Event>,
        rows: &[(Device, View)],
    ) -> (egui::FullOutput, Option<(Device, Action)>) {
        // High enough for every row: the real window scrolls.
        let size = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 1200.0));
        let input = egui::RawInput {
            screen_rect: Some(size),
            events,
            ..Default::default()
        };
        let mut clicked = None;
        let mut output = ctx.run_ui(input, |ui| clicked = show_rows(ui, rows));
        // egui wants to be told that nothing is drawn.
        output.textures_delta.clear();
        (output, clicked)
    }

    fn press(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn context() -> egui::Context {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        ctx.enable_accesskit();
        ctx
    }

    /// What can be pressed on a device in a window of this width: place, text and what a press does.
    fn buttons(view: fn() -> View, width: f32) -> Vec<(egui::Rect, String, Option<Action>)> {
        use egui::accesskit::Role;
        let rows = [(ready("a"), view())];
        let (output, _) = show(&context(), width, vec![], &rows);
        let nodes = output.platform_output.accesskit_update.unwrap().nodes;
        let mut buttons = Vec::new();
        for (_, node) in nodes {
            let (Some(place), Some(name)) = (node.bounds(), node.label()) else {
                continue;
            };
            if !matches!(node.role(), Role::Button | Role::RadioButton) {
                continue;
            }
            let place = egui::Rect::from_min_max(
                egui::pos2(place.x0 as f32, place.y0 as f32),
                egui::pos2(place.x1 as f32, place.y1 as f32),
            );
            let (ctx, pos) = (context(), place.center());
            let mut action = None;
            for event in [
                egui::Event::PointerMoved(pos),
                press(pos, true),
                press(pos, false),
            ] {
                let (_, clicked) = show(&ctx, width, vec![event], &rows);
                action = action.or(clicked.map(|(_, action)| action));
            }
            buttons.push((place, name.to_string(), action));
        }
        buttons
    }

    const LONG: &str = "เพิ่มขนาดจอแล้ว แต่ไดรเวอร์จอเสมือนเริ่มใหม่ไม่สำเร็จ และตอนนี้ถูกปิดอยู่ \
        (รหัส 7-34) รีสตาร์ตคอม (เลือก Restart ไม่ใช่ปิดแล้วเปิด) แล้วกด \"เริ่ม\" อีกครั้ง \
        ระหว่างนี้ใช้แบบแสดงซ้ำได้";

    /// From a small window at 200 % to a large one: each is in the window, can be hit, and lies on no other.
    #[test]
    fn every_button_stays_in_the_window_whatever_its_width() {
        use ScreenMode::{Extend, Main};
        let idle = || View {
            status: LONG.into(),
            ..idle()
        };
        let unfitted = || View {
            status: LONG.into(),
            bars: Some(LONG.into()),
            fit: Some((1528, 720, 60)),
            means: None,
            can_choose: false,
            button: STOP,
            ..self::idle()
        };
        for width in [300.0, 328.0, 380.0, 440.0, 539.0, 540.0, 700.0, 900.0] {
            for (view, expected) in [
                (
                    idle as fn() -> View,
                    vec![
                        ("จอหลัก", Some(Action::Choose(Main))),
                        ("จอเสริม", Some(Action::Choose(Extend))),
                        ("เริ่ม", Some(Action::StartOrStop)),
                        // It is chosen already.
                        ("แสดงซ้ำ", None),
                    ],
                ),
                (
                    unfitted,
                    vec![
                        ("ปรับให้พอดีจอ", Some(Action::Fit((1528, 720, 60)))),
                        ("หยุด", Some(Action::StartOrStop)),
                    ],
                ),
            ] {
                let mut found = buttons(view, width);
                for (i, (place, name, _)) in found.iter().enumerate() {
                    let inside = place.left() >= 0.0 && place.right() <= width;
                    assert!(inside, "{name} at {place:?} in {width}");
                    assert!(place.height() >= 32.0, "{name} is {}", place.height());
                    for (other, ..) in &found[i + 1..] {
                        assert!(!place.shrink(0.5).intersects(*other), "{name} in {width}");
                    }
                }
                found.sort_by(|a, b| a.1.cmp(&b.1));
                let found: Vec<_> = (found.iter())
                    .map(|(_, name, action)| (name.as_str(), action.as_ref()))
                    .collect();
                let expected: Vec<_> = (expected.iter())
                    .map(|(name, action)| (*name, action.as_ref()))
                    .collect();
                assert_eq!(found, expected, "{width}");
            }
        }
    }

    #[test]
    fn a_device_that_is_busy_cannot_be_started_or_changed() {
        let busy = || View {
            can_choose: false,
            enabled: false,
            ..idle()
        };
        let buttons = buttons(busy, 640.0);
        assert_eq!(buttons.len(), 1);
        assert_eq!(buttons[0].2, None);
    }

    /// Presses the mouse button on the first device while `pressed` are listed, and lets go
    /// while `released` are. Returns the device that this starts.
    fn click(pressed: &[&str], released: &[&str]) -> Option<Device> {
        let ctx = context();
        let rows = |serials: &[&str]| -> Vec<_> {
            let row = |serial: &&str| (ready(serial), idle());
            serials.iter().map(row).collect()
        };
        // Where the first button is in a window of this size.
        let pos = egui::pos2(536.0, 34.0);
        let mut clicked = None;
        for (serials, event) in [
            (pressed, egui::Event::PointerMoved(pos)),
            (pressed, press(pos, true)),
            (released, press(pos, false)),
        ] {
            (_, clicked) = show(&ctx, 600.0, vec![event], &rows(serials));
        }
        let (device, action) = clicked?;
        assert_eq!(action, Action::StartOrStop);
        Some(device)
    }

    #[test]
    fn a_press_does_not_move_to_another_device() {
        assert_eq!(click(&["b"], &["b"]), Some(ready("b")));
        // `a` is plugged in at that moment, and takes the place of `b`.
        assert_eq!(click(&["b"], &["a", "b"]), None);
    }

    #[test]
    fn the_keyboard_goes_from_the_modes_to_the_button() {
        let ctx = context();
        let rows = [(ready("a"), idle())];
        show(&ctx, 680.0, vec![], &rows);
        let mut places = Vec::new();
        for _ in 0..4 {
            let tab = |pressed| egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            show(&ctx, 680.0, vec![tab(true), tab(false)], &rows);
            let focused = ctx.memory(|memory| memory.focused()).unwrap();
            places.push(ctx.read_response(focused).unwrap().rect.left());
        }
        assert!(places.is_sorted_by(|a, b| a < b), "{places:?}");
    }
}
