//! The control window: the devices on USB, and a button to show the screen on one.
//!
//! Nothing here waits: `adb` runs on its own thread, and so does the end of a session.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use castnoah_host::adb::{Adb, AdbError, Device, DeviceState};
use castnoah_host::session::{ScreenMode, Session, SessionState, apk_dir};
use castnoah_host::stats::StatsSnapshot;
use eframe::egui::{self, Align, Button, FontData, FontDefinitions, FontFamily, Label, Layout};
use eframe::egui::{RichText, TextStyle, ViewportCommand, vec2};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

const TITLE: &str = "CastNoah";
/// egui's own font has no Thai. The first of these that exists is used.
const FONTS: [&str; 2] = ["LeelawUI.ttf", "tahoma.ttf"];
const SCAN_EVERY: Duration = Duration::from_secs(2);
/// How often a session is looked at, which also updates its figures.
const LOOK_EVERY: Duration = Duration::from_millis(500);
const NO_DEVICE: &str = "เสียบสาย USB และเปิด USB debugging บนอุปกรณ์";

/// Opens the window, and returns when it has closed.
pub fn run() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
            // Empty, so that Windows' own icon is used and not egui's logo.
            .with_icon(egui::IconData::default())
            .with_inner_size([520.0, 300.0])
            .with_min_inner_size([360.0, 160.0]),
        ..Default::default()
    };
    eframe::run_native(
        TITLE,
        options,
        Box::new(|creation| Ok(Box::new(App::new(&creation.egui_ctx)?))),
    )
}

/// Brings the window of another copy of this program to the front, if it has one.
pub fn show_existing() -> bool {
    // The class name is that of every window made by winit, which eframe uses.
    let window = unsafe { FindWindowW(w!("Window Class"), &HSTRING::from(TITLE)) };
    let Ok(window) = window else { return false };
    unsafe {
        if IsIconic(window).as_bool() {
            _ = ShowWindowAsync(window, SW_RESTORE);
        }
        // Windows allows this to a program that the user has just started.
        _ = SetForegroundWindow(window);
    }
    true
}

/// What the line beside a device says.
pub fn status_text(d: &Device, s: Option<&SessionState>) -> String {
    let text = match s {
        Some(SessionState::Connecting) => "กำลังเชื่อมต่อ…",
        Some(SessionState::Streaming) => "กำลังแสดง",
        Some(SessionState::Paused) => "พักอยู่ เปิด CastNoah จากหน้าแอปล่าสุดบนอุปกรณ์เพื่อแสดงต่อ",
        Some(SessionState::Ended(Some(message))) => message,
        Some(SessionState::Ended(None)) | None => match d.state {
            DeviceState::Ready => "พร้อม",
            DeviceState::Unauthorized => "กดอนุญาต USB debugging บนหน้าจออุปกรณ์",
            DeviceState::Offline => "อุปกรณ์ไม่ตอบสนอง ลองถอดสายแล้วเสียบใหม่",
        },
    };
    text.into()
}

/// `status_text` for a session that is streaming, with what has been measured.
fn streaming_text(stats: StatsSnapshot) -> String {
    let mut text = String::from("กำลังแสดง");
    // Zero means that there was nothing to measure.
    if stats.fps > 0.0 {
        text += &format!(" · {:.0} fps", stats.fps);
    }
    if stats.latency_ms_p50 > 0.0 {
        text += &format!(" · {:.0} ms", stats.latency_ms_p50.round());
    }
    text
}

// ---- What is listed ----

/// The devices to show: those that `adb` lists, and those with something left to say.
#[derive(Default)]
struct Roster {
    listed: Vec<Device>,
    notes: Vec<Note>,
}

/// Why the last session on a device ended.
struct Note {
    device: Device,
    text: String,
    /// The device has been gone since. When it is back, the message is old news.
    unplugged: bool,
}

/// One line of the window.
#[derive(Debug, PartialEq)]
struct Row {
    device: Device,
    /// Whether `adb` lists it.
    attached: bool,
    note: Option<String>,
}

impl Roster {
    /// Takes what `adb` lists now.
    fn update(&mut self, listed: Vec<Device>) {
        self.listed = listed;
        let listed = &self.listed;
        self.notes.retain_mut(|note| {
            let attached = listed.iter().any(|d| d.serial == note.device.serial);
            let back = attached && note.unplugged;
            note.unplugged |= !attached;
            !back
        });
    }

    /// A session is about to start on `serial`.
    fn started(&mut self, serial: &str) {
        let listed = &self.listed;
        self.notes.retain(|note| {
            let other = note.device.serial != serial;
            other && listed.iter().any(|d| d.serial == note.device.serial)
        });
    }

    fn ended(&mut self, device: Device, note: Option<String>) {
        self.notes.retain(|n| n.device.serial != device.serial);
        if let Some(text) = note {
            let unplugged = !self.listed.iter().any(|d| d.serial == device.serial);
            self.notes.push(Note {
                device,
                text,
                unplugged,
            });
        }
    }

    /// `busy` is the device of the session, which stays even if `adb` no longer lists it.
    fn rows(&self, busy: Option<&Device>) -> Vec<Row> {
        let others = self.notes.iter().map(|note| &note.device).chain(busy);
        let mut rows: Vec<Row> = Vec::new();
        for (device, attached) in self
            .listed
            .iter()
            .map(|d| (d, true))
            .chain(others.map(|d| (d, false)))
        {
            if rows.iter().any(|row| row.device.serial == device.serial) {
                continue;
            }
            let note = self.notes.iter().find(|n| n.device.serial == device.serial);
            rows.push(Row {
                device: device.clone(),
                attached,
                note: note.map(|n| n.text.clone()),
            });
        }
        // `adb` may list them in another order each time.
        rows.sort_by(|a, b| {
            (&a.device.model, &a.device.serial).cmp(&(&b.device.model, &b.device.serial))
        });
        rows
    }
}

// ---- The window ----

type Scan = Result<Vec<Device>, AdbError>;

/// Lists the devices every now and then, and reports each change.
fn scan(ctx: egui::Context) -> Receiver<Scan> {
    let (sender, scans) = mpsc::channel();
    // Not joined: it may be waiting for `adb`, and holds nothing that needs cleaning up.
    thread::spawn(move || {
        let mut last = None;
        loop {
            // Looked for each time, so that installing it later is enough.
            let found = Adb::locate().and_then(|adb| adb.devices());
            if last.as_ref() != Some(&found) {
                if sender.send(found.clone()).is_err() {
                    break;
                }
                ctx.request_repaint();
                last = Some(found);
            }
            thread::sleep(SCAN_EVERY);
        }
    });
    scans
}

/// The one session that there can be at a time.
struct Active {
    device: Device,
    phase: Phase,
}

enum Phase {
    Running(Session),
    /// Being dropped on another thread, which can take as long as a call of `adb`.
    Ending(JoinHandle<()>),
}

impl Active {
    fn end(self, ctx: &egui::Context) -> Active {
        let phase = match self.phase {
            Phase::Running(session) => {
                let ctx = ctx.clone();
                Phase::Ending(thread::spawn(move || {
                    drop(session);
                    ctx.request_repaint();
                }))
            }
            ending => ending,
        };
        Active { phase, ..self }
    }
}

struct App {
    scans: Receiver<Scan>,
    /// Why there is no list of devices, or why it is out of date.
    adb_error: Option<String>,
    scanned: bool,
    roster: Roster,
    active: Option<Active>,
    /// The window is to close as soon as the session has ended.
    closing: bool,
}

impl App {
    fn new(ctx: &egui::Context) -> Result<App, String> {
        set_style(ctx)?;
        Ok(App {
            scans: scan(ctx.clone()),
            adb_error: None,
            scanned: false,
            roster: Roster::default(),
            active: None,
            closing: false,
        })
    }

    fn start(&mut self, device: Device) {
        if self.active.is_some() || self.closing {
            return;
        }
        match Adb::locate() {
            Ok(adb) => {
                self.roster.started(&device.serial);
                let session =
                    Session::start(adb, device.serial.clone(), apk_dir(), ScreenMode::Mirror);
                self.active = Some(Active {
                    device,
                    phase: Phase::Running(session),
                });
            }
            Err(e) => self.adb_error = Some(e.to_string()),
        }
    }

    fn stop(&mut self, ctx: &egui::Context) {
        self.active = self.active.take().map(|active| active.end(ctx));
    }

    /// Notices a session that has ended by itself, and one that has finished ending.
    fn watch_session(&mut self, ctx: &egui::Context) {
        let Some(active) = &self.active else { return };
        match &active.phase {
            Phase::Running(session) => {
                if let SessionState::Ended(note) = session.state() {
                    self.roster.ended(active.device.clone(), note);
                    self.stop(ctx);
                }
                // Its state does not announce changes, and the figures change all the time.
                ctx.request_repaint_after(LOOK_EVERY);
            }
            Phase::Ending(thread) => {
                if thread.is_finished() {
                    self.active = None;
                    ctx.request_repaint();
                } else {
                    // In case its own request came just before it was finished.
                    ctx.request_repaint_after(LOOK_EVERY);
                }
            }
        }
    }

    /// The status of `row`, and what its button says and does.
    fn view(&self, row: &Row) -> (String, &'static str, bool) {
        let active = self.active.as_ref();
        match active.filter(|a| a.device.serial == row.device.serial) {
            Some(Active {
                phase: Phase::Running(session),
                ..
            }) => {
                let text = match session.state() {
                    SessionState::Streaming => streaming_text(session.stats()),
                    state => status_text(&row.device, Some(&state)),
                };
                (text, "หยุด", true)
            }
            Some(_) => {
                let text = row.note.clone();
                (text.unwrap_or_else(|| "กำลังหยุด…".into()), "กำลังหยุด…", false)
            }
            None => {
                let ended = row.note.clone().map(|n| SessionState::Ended(Some(n)));
                let can_start = active.is_none()
                    && !self.closing
                    && row.attached
                    && row.device.state == DeviceState::Ready;
                (status_text(&row.device, ended.as_ref()), "เริ่ม", can_start)
            }
        }
    }
}

impl eframe::App for App {
    /// Also runs while the window is minimized.
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        while let Ok(found) = self.scans.try_recv() {
            self.scanned = true;
            match found {
                Ok(devices) => {
                    self.adb_error = None;
                    self.roster.update(devices);
                }
                Err(e) => self.adb_error = Some(e.to_string()),
            }
        }
        self.watch_session(ctx);
        // The window stays, and says that it is stopping, until the device is cleaned up.
        if ctx.input(|i| i.viewport().close_requested()) && self.active.is_some() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.closing = true;
            self.stop(ctx);
        }
        if self.closing && self.active.is_none() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let rows = self.roster.rows(self.active.as_ref().map(|a| &a.device));
        let mut clicked = None;
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| {
                    if let Some(error) = &self.adb_error {
                        let color = ui.visuals().warn_fg_color;
                        ui.add(Label::new(RichText::new(error).color(color)).wrap());
                        ui.separator();
                    } else if rows.is_empty() {
                        let text = if self.scanned {
                            NO_DEVICE
                        } else {
                            "กำลังค้นหาอุปกรณ์…"
                        };
                        ui.add(Label::new(text).wrap());
                    }
                    clicked = show_rows(ui, &rows, |row| self.view(row));
                });
        });
        if let Some(device) = clicked {
            // Only the busy device and idle ones have a button that can be pressed.
            if self
                .active
                .as_ref()
                .is_some_and(|a| a.device.serial == device.serial)
            {
                self.stop(ui.ctx());
            } else {
                self.start(device);
            }
            ui.ctx().request_repaint();
        }
    }
}

/// Returns the device whose button was pressed. `view` gives the status of a row, and what
/// its button says and does.
fn show_rows(
    ui: &mut egui::Ui,
    rows: &[Row],
    view: impl Fn(&Row) -> (String, &'static str, bool),
) -> Option<Device> {
    let mut clicked = None;
    for row in rows {
        let (status, button, enabled) = view(row);
        // Without an id of its own, a button would take over the press on the one that was in
        // its place before.
        let pressed = ui.push_id(&row.device.serial, |ui| {
            show_row(ui, &row.device.model, &status, button, enabled)
        });
        if pressed.inner {
            clicked = Some(row.device.clone());
        }
        ui.separator();
    }
    clicked
}

/// Name, status and button. The button keeps its place however long the texts are.
fn show_row(ui: &mut egui::Ui, name: &str, status: &str, button: &str, enabled: bool) -> bool {
    const BUTTON: egui::Vec2 = vec2(104.0, 32.0);
    let mut clicked = false;
    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
        clicked = ui
            .add_enabled(enabled, Button::new(button).min_size(BUTTON))
            .clicked();
        ui.with_layout(Layout::left_to_right(Align::TOP), |ui| {
            // Puts the first line of text level with the middle of the button.
            let top = (BUTTON.y - ui.text_style_height(&TextStyle::Body)).max(0.0) / 2.0;
            // Narrower in a narrow window, which leaves room for the status.
            let name_width = (ui.available_width() * 0.35).min(140.0);
            for (text, width) in [
                (RichText::new(name).strong(), Some(name_width)),
                (RichText::new(status), None),
            ] {
                let width = width.unwrap_or_else(|| ui.available_width());
                ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::LEFT), |ui| {
                    ui.set_width(width);
                    ui.add_space(top);
                    ui.add(Label::new(text).wrap());
                });
            }
        });
    });
    clicked
}

fn set_style(ctx: &egui::Context) -> Result<(), String> {
    let windows = std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into());
    let folder = std::path::Path::new(&windows).join("Fonts");
    let (name, data) = FONTS
        .iter()
        .find_map(|name| Some((*name, std::fs::read(folder.join(name)).ok()?)))
        .ok_or_else(|| format!("ไม่พบฟอนต์ภาษาไทยใน {}", folder.display()))?;
    let mut fonts = FontDefinitions::empty();
    fonts
        .font_data
        .insert(name.into(), Arc::new(FontData::from_owned(data)));
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts.families.insert(family, vec![name.into()]);
    }
    ctx.set_fonts(fonts);
    // Thai is hard to read at egui's usual size.
    ctx.all_styles_mut(|style| {
        for (kind, font) in &mut style.text_styles {
            if matches!(kind, TextStyle::Body | TextStyle::Button) {
                font.size = 16.0;
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use castnoah_host::adb::DeviceState;

    use super::*;

    fn device(serial: &str, state: DeviceState) -> Device {
        Device {
            serial: serial.into(),
            model: format!("model-{serial}"),
            state,
        }
    }

    fn ready(serial: &str) -> Device {
        device(serial, DeviceState::Ready)
    }

    fn row(serial: &str, attached: bool, note: Option<&str>) -> Row {
        Row {
            device: ready(serial),
            attached,
            note: note.map(String::from),
        }
    }

    #[test]
    fn says_what_is_wrong_with_a_device() {
        let text = |state| status_text(&device("a", state), None);
        assert_eq!(
            text(DeviceState::Unauthorized),
            "กดอนุญาต USB debugging บนหน้าจออุปกรณ์"
        );
        assert_eq!(
            text(DeviceState::Offline),
            "อุปกรณ์ไม่ตอบสนอง ลองถอดสายแล้วเสียบใหม่"
        );
        assert_eq!(text(DeviceState::Ready), "พร้อม");
    }

    #[test]
    fn says_what_a_session_is_doing() {
        let text = |s| status_text(&ready("a"), Some(&s));
        assert_eq!(text(SessionState::Connecting), "กำลังเชื่อมต่อ…");
        assert_eq!(text(SessionState::Streaming), "กำลังแสดง");
        assert_eq!(
            text(SessionState::Paused),
            "พักอยู่ เปิด CastNoah จากหน้าแอปล่าสุดบนอุปกรณ์เพื่อแสดงต่อ"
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
        assert_eq!(text, "อุปกรณ์ไม่ตอบสนอง ลองถอดสายแล้วเสียบใหม่");
    }

    #[test]
    fn shows_rounded_figures_while_streaming() {
        let text = |fps, latency_ms_p50| {
            streaming_text(StatsSnapshot {
                fps,
                latency_ms_p50,
                latency_ms_p95: 99.0,
            })
        };
        assert_eq!(text(59.6, 41.5), "กำลังแสดง · 60 fps · 42 ms");
        // A still screen: only repeats, which have no latency.
        assert_eq!(text(60.0, 0.0), "กำลังแสดง · 60 fps");
        assert_eq!(text(0.0, 0.0), "กำลังแสดง");
    }

    #[test]
    fn lists_devices_in_a_steady_order() {
        let mut roster = Roster::default();
        roster.update(vec![ready("b"), ready("a")]);
        assert_eq!(
            roster.rows(None),
            [row("a", true, None), row("b", true, None)]
        );
    }

    #[test]
    fn keeps_the_device_of_a_session_that_adb_no_longer_lists() {
        let mut roster = Roster::default();
        roster.update(vec![]);
        assert_eq!(roster.rows(Some(&ready("a"))), [row("a", false, None)]);
    }

    #[test]
    fn keeps_a_message_until_the_device_is_plugged_in_again() {
        let mut roster = Roster::default();
        roster.update(vec![ready("a")]);
        roster.ended(ready("a"), Some("m".into()));
        roster.update(vec![ready("a"), ready("b")]);
        assert_eq!(roster.rows(None)[0], row("a", true, Some("m")));

        roster.update(vec![ready("b")]);
        assert_eq!(roster.rows(None)[0], row("a", false, Some("m")));

        roster.update(vec![ready("a"), ready("b")]);
        assert_eq!(roster.rows(None)[0], row("a", true, None));
    }

    /// The cable was pulled before the session had cleaned up.
    #[test]
    fn keeps_a_message_that_arrives_after_the_device_has_gone() {
        let mut roster = Roster::default();
        roster.update(vec![]);
        roster.ended(ready("a"), Some("m".into()));
        assert_eq!(roster.rows(None), [row("a", false, Some("m"))]);
        roster.update(vec![ready("a")]);
        assert_eq!(roster.rows(None), [row("a", true, None)]);
    }

    #[test]
    fn a_new_start_clears_its_message_and_those_of_absent_devices() {
        let mut roster = Roster::default();
        roster.update(vec![ready("a"), ready("b")]);
        for serial in ["a", "b", "gone"] {
            roster.ended(ready(serial), Some("m".into()));
        }
        roster.started("a");
        assert_eq!(
            roster.rows(None),
            [row("a", true, None), row("b", true, Some("m"))]
        );
    }

    /// Presses the mouse button on the first row while `pressed` are listed, and lets go
    /// while `released` are. Returns the device that this starts.
    fn click(pressed: &[Row], released: &[Row]) -> Option<Device> {
        let ctx = egui::Context::default();
        set_style(&ctx).unwrap();
        // Where the first button is in a window of this size.
        let pos = egui::pos2(350.0, 16.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut clicked = None;
        for (rows, event) in [
            (pressed, egui::Event::PointerMoved(pos)),
            (pressed, button(true)),
            (released, button(false)),
        ] {
            let size = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(400.0, 300.0));
            let input = egui::RawInput {
                screen_rect: Some(size),
                events: vec![event],
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                clicked = show_rows(ui, rows, |_| ("พร้อม".into(), "เริ่ม", true));
            });
            // egui wants to be told that nothing is drawn.
            output.textures_delta.clear();
        }
        clicked
    }

    #[test]
    fn a_press_does_not_move_to_another_device() {
        let only_b = [row("b", true, None)];
        assert_eq!(click(&only_b, &only_b), Some(ready("b")));
        // `a` is plugged in at that moment, and takes the place of `b`.
        let both = [row("a", true, None), row("b", true, None)];
        assert_eq!(click(&only_b, &both), None);
    }

    #[test]
    fn an_end_without_a_message_leaves_nothing_behind() {
        let mut roster = Roster::default();
        roster.update(vec![]);
        roster.ended(ready("a"), None);
        assert_eq!(roster.rows(None), []);
    }
}
