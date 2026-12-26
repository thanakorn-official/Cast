//! The control window: the devices on USB, and a button to show the screen on one.
//!
//! Nothing here waits: `adb` runs on its own thread, and so does the end of a session, with
//! what may follow it.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use castnoah_host::adb::{Adb, AdbError, Device, DeviceState};
use castnoah_host::asleep::are_asleep;
use castnoah_host::care::{Care, Chore, DECK_PORT};
use castnoah_host::displays::has_monitor;
use castnoah_host::driver;
use castnoah_host::fit::{self, FitError, Remedy};
use castnoah_host::platform_tools;
use castnoah_host::ports::{Door, is_listened_on};
use castnoah_host::session::{ScreenMode, Session, SessionState, apk_dir};
use castnoah_host::settings::Settings;
use castnoah_host::stats::StatsSnapshot;
use castnoah_host::vdd;
use eframe::egui::{self, Align, Button, Label, Layout, TextStyle, ViewportCommand, vec2};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::Shell::{ITaskbarList, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::alone::{Alone, Step};
use crate::startup;
use crate::theme::{self, Stone};
use crate::tray::{self, Mood, Order, Tray};

const TITLE: &str = "Cast";
/// Between the edge of the window and what is in it.
const MARGIN: i8 = 20;
const START: &str = "เริ่ม";
const STOP: &str = "หยุด";
/// After this, `adb` is downloaded again if that did not work.
const FETCH_AGAIN: Duration = Duration::from_secs(60);
const SCAN_EVERY: Duration = Duration::from_secs(2);
/// How often the monitors are looked at.
const WATCH_EVERY: Duration = Duration::from_secs(1);
/// How often a session is looked at, which also updates its figures.
const LOOK_EVERY: Duration = Duration::from_millis(500);
/// After this, a device that ends its session and is still listed has been plugged in again
/// between two scans.
const UNNOTICED: Duration = Duration::from_secs(5);
const INSTALL_DRIVER: &str = "ติดตั้งไดรเวอร์";
const NO_DEVICE: &str = "เสียบสาย USB และเปิด USB debugging บนอุปกรณ์";
/// Installing the app and adding the display take 3 to 9 s, unless Windows takes long to allow
/// capturing it.
const OPENING_EXTENDED: &str = "กำลังเชื่อมต่อและเปิดจอเสริม ปกติไม่เกิน 10 วินาที บางครั้งอาจถึง 1 นาที…";
const BLACK_BARS: &str = "มีแถบดำ เพราะยังไม่มีขนาดจอที่พอดี";
const TOO_SLOW: &str = "จอเสมือนยังช้ากว่าจออุปกรณ์ ปรับแล้วภาพจะลื่นเท่าที่อุปกรณ์แสดงได้";
/// The driver was given the size before.
const REGISTERED: &str = "เพิ่มขนาดไว้แล้ว แต่ไดรเวอร์ยังไม่ใช้ รีสตาร์ตคอมหนึ่งครั้ง \
    (เลือก Restart ไม่ใช่ปิดแล้วเปิด) ถ้ายังมีแถบดำ แปลว่าไดรเวอร์ไม่รับขนาดนี้ ใช้ต่อได้ตามปกติ";
const NO_REMEDY: &str = "มีแถบดำ เพราะไดรเวอร์ไม่มีขนาดที่พอดี ใช้ต่อได้ตามปกติ";
const ONE_EXTENDS: &str = "จอเสริมและจอหลักใช้ได้ทีละเครื่อง เลือก \"แสดงซ้ำ\" หรือหยุดอีกเครื่องก่อน";
const OFFLINE: &str = "อุปกรณ์ไม่ตอบสนอง กำลังเชื่อมใหม่ให้เอง ถ้านานเกินครึ่งนาทีให้ถอดสายแล้วเสียบใหม่";
const UNPLUGGED: &str = "สายหลุด เสียบกลับแล้วจะแสดงต่อเอง";
const WHEN_ALONE: &str = "เมื่อคอมไม่มีจอ หรือเสียบเครื่องที่เลือก \"จอหลัก\" ไว้ ให้แสดงบนอุปกรณ์เอง";
/// Below the row of a device that is to be the only display.
const MAIN_MEANS: &str = "ย้ายทุกหน้าต่างมาที่อุปกรณ์นี้ และปิดจออื่นไว้จนกว่าจะหยุดหรือถอดสาย";
const KEEP_RUNNING: &str = "ปิดหน้าต่างแล้วยังทำงานต่อที่ไอคอนข้างนาฬิกา";
const STARTUP: &str = "เปิด Cast เองเมื่อเข้า Windows";
const MOVED: &str = "การใช้เมาส์และคีย์บอร์ดกับคอมเครื่องอื่นย้ายไปอยู่ในโปรแกรม Multi-Desk แล้ว ติดตั้งแล้วเปิดครั้งแรก \
    Key และผังเดิมจะตามไปเอง";
const GET_MULTI_DESK: &str = "ไปหน้าดาวน์โหลด Multi-Desk";
const MULTI_DESK: PCWSTR = w!("https://github.com/thanakorn-official/Multi-Desk/releases/latest");
/// What the installer also puts beside the program.
const LICENCES: &str = include_str!("../../../installer/THIRD-PARTY-LICENSES.txt");
const WINDOW: egui::Vec2 = vec2(720.0, 380.0);
/// The width of the card beside the clock, and its height at most.
const CARD: egui::Vec2 = vec2(660.0, 460.0);
/// The click on the icon that takes the focus from the card also arrives as a click.
const SAME_CLICK: Duration = Duration::from_millis(350);
const FIT: &str = "ปรับให้พอดีจอ";
const FITTING: &str =
    "กำลังปรับขนาดจอ ถ้า Windows ถามว่าจะอนุญาตหรือไม่ ให้กด \"ใช่\" ภาพจะหายไปครู่เดียวแล้วกลับมาเอง";
const MODES: [(ScreenMode, &str); 3] = [
    (ScreenMode::Mirror, "แสดงซ้ำ"),
    (ScreenMode::Extend, "จอเสริม"),
    (ScreenMode::Main, "จอหลัก"),
];

/// Opens the window, and returns when it has closed.
/// `quiet`: only the icon beside the clock, if there can be one.
pub fn run(quiet: bool) -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_icon(theme::icon().unwrap_or_default())
        .with_inner_size(WINDOW)
        .with_min_inner_size([640.0, 160.0]);
    if quiet {
        // eframe shows every window once it is drawn. This one is hidden again at once, and until then
        // it is where nobody sees it. Opening it gives it a place.
        viewport = viewport.with_position([-30_000.0, -30_000.0]);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        TITLE,
        options,
        Box::new(|creation| Ok(Box::new(App::new(&creation.egui_ctx, quiet)))),
    )
}

/// The window of this program, of whichever copy.
fn find_window() -> Option<HWND> {
    // The class name is that of every window made by winit, which eframe uses.
    unsafe { FindWindowW(w!("Window Class"), &HSTRING::from(TITLE)) }.ok()
}

/// Takes away the button that Windows gives every window that is shown: the card beside the clock should
/// have none. It is back when the window is shown again.
fn leave_taskbar() {
    let Some(window) = find_window() else { return };
    unsafe {
        let taskbar: windows::core::Result<ITaskbarList> =
            CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER);
        if let Ok(taskbar) = taskbar {
            _ = taskbar.HrInit();
            _ = taskbar.DeleteTab(window);
        }
    }
}

/// Hands the order to another copy of this program, or at least brings its window to the front.
pub fn show_existing(order: Order) -> bool {
    if tray::tell_existing(order) {
        return true;
    }
    if order == Order::Quit {
        return false;
    }
    let Some(window) = find_window() else {
        return false;
    };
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
        Some(SessionState::Paused) => "พักอยู่ เปิด Cast จากหน้าแอปล่าสุดบนอุปกรณ์เพื่อแสดงต่อ",
        Some(SessionState::Ended(Some(message))) => message,
        Some(SessionState::Ended(None)) | None => match d.state {
            DeviceState::Ready => "พร้อม",
            DeviceState::Unauthorized => "กดอนุญาต USB debugging บนหน้าจออุปกรณ์",
            DeviceState::Offline => OFFLINE,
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

/// What a row shows beside the name.
#[derive(Debug, PartialEq)]
struct View {
    status: String,
    /// About black bars, below the status.
    bars: Option<String>,
    /// The size that the button below that adds. Without one, there is no button.
    fit: Option<fit::Size>,
    mode: ScreenMode,
    can_choose: bool,
    /// What the main button says, and whether it can be pressed.
    button: &'static str,
    enabled: bool,
}

impl View {
    fn stone(&self) -> Stone {
        match self.button {
            STOP => Stone::Whole,
            START if self.enabled => Stone::Outline,
            _ => Stone::Half,
        }
    }
}

/// What the user can press in a row.
#[derive(Debug, PartialEq)]
enum Action {
    /// The main button.
    StartOrStop,
    Choose(ScreenMode),
    Fit(fit::Size),
}

/// The row of a session. `note` says why the display was not fitted before, and `remedy` is
/// there while the display does not suit the device: there are black bars, or it is too slow.
fn running_view(
    device: &Device,
    mode: ScreenMode,
    note: Option<&str>,
    state: &SessionState,
    stats: StatsSnapshot,
    remedy: Option<(Remedy, bool)>,
) -> View {
    let status = match state {
        SessionState::Streaming => streaming_text(stats),
        SessionState::Connecting if mode.adds_display() => OPENING_EXTENDED.into(),
        state => status_text(device, Some(state)),
    };
    let remedy = remedy.filter(|_| *state == SessionState::Streaming);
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
            Some(note.unwrap_or(text).into())
        }
        None => note
            .filter(|_| *state == SessionState::Connecting)
            .map(String::from),
    };
    View {
        status,
        bars,
        fit: match remedy {
            Some((Remedy::Add(size), _)) => Some(size),
            _ => None,
        },
        mode,
        can_choose: false,
        button: STOP,
        enabled: true,
    }
}

/// The row of a device that is to go on when it is plugged in again.
fn waiting_view(row: &Row, mode: ScreenMode) -> View {
    let status = if row.attached && row.device.state != DeviceState::Ready {
        status_text(&row.device, None)
    } else {
        UNPLUGGED.into()
    };
    View {
        status,
        bars: None,
        fit: None,
        mode,
        can_choose: false,
        button: STOP,
        enabled: true,
    }
}

/// What follows an attempt to fit the display.
#[derive(Debug, PartialEq)]
enum AfterFit {
    /// Another session, with a note.
    Start(Option<String>),
    /// Only the reason, in a window that stays open.
    Say(String),
    Close,
}

/// `closing` says whether the user has closed the window meanwhile.
fn after_fit(result: Result<(), FitError>, closing: bool) -> AfterFit {
    match result {
        // These are worth knowing even then.
        Err(
            e
            @ (FitError::KeepsOldSizes(_) | FitError::LeftDisabled(_) | FitError::NotRestarted(_)),
        ) if closing => AfterFit::Say(e.to_string()),
        _ if closing => AfterFit::Close,
        // Another session could not work.
        Err(
            e @ (FitError::NotInstalled | FitError::LeftDisabled(_) | FitError::NotRestarted(_)),
        ) => AfterFit::Say(e.to_string()),
        Err(e) => AfterFit::Start(Some(e.to_string())),
        Ok(()) => AfterFit::Start(None),
    }
}

/// What is said below the switch for a PC without a monitor. `showing` is the name of the device
/// that shows the desktop for this reason.
fn alone_text(on: bool, pc: Pc, showing: Option<&str>) -> Option<String> {
    if let Some(name) = showing {
        let name = readable(name);
        return Some(format!(
            "ไม่พบจอคอม จึงแสดงบน {name} ให้เอง ต่อจอกลับมาแล้วจะหยุดเอง"
        ));
    }
    if !on {
        return None;
    }
    let text = if pc.has_driver {
        "เช่น จอเสียหรือถอดสายจอ ต้องเปิดโปรแกรมนี้ไว้ และเสียบสายอุปกรณ์ที่เคยกดอนุญาตแล้ว"
    } else {
        "ยังใช้ไม่ได้ ต้องติดตั้งไดรเวอร์ Parsec Virtual Display Driver ก่อน"
    };
    Some(text.into())
}

/// The driver for virtual displays, as far as the user has asked for it.
#[derive(Default)]
enum Setup {
    #[default]
    Idle,
    Running {
        steps: Receiver<driver::Step>,
        step: driver::Step,
        thread: JoinHandle<Result<(), String>>,
    },
    Failed(String),
    Installed,
}

impl Setup {
    fn start(ctx: &egui::Context) -> Setup {
        let (sender, steps) = mpsc::channel();
        let ctx = ctx.clone();
        let thread = thread::spawn(move || {
            let result = driver::install(find_window(), &|step| {
                _ = sender.send(step);
                ctx.request_repaint();
            });
            ctx.request_repaint();
            result
        });
        Setup::Running {
            steps,
            step: driver::Step::Downloading(0),
            thread,
        }
    }

    fn watch(&mut self) {
        let Setup::Running {
            steps,
            step,
            thread,
        } = self
        else {
            return;
        };
        if let Some(latest) = steps.try_iter().last() {
            *step = latest;
        }
        if thread.is_finished()
            && let Setup::Running { thread, .. } = std::mem::take(self)
        {
            *self = match thread.join() {
                Ok(Ok(())) => Setup::Installed,
                Ok(Err(e)) => Setup::Failed(e),
                Err(_) => Setup::Idle,
            };
        }
    }

    /// `wanted` is whether something that needs the driver is chosen.
    fn text(&self, has_driver: bool, wanted: bool) -> Option<String> {
        Some(match self {
            Setup::Running {
                step: driver::Step::Downloading(percent),
                ..
            } => format!("กำลังโหลดไดรเวอร์จากเว็บของ Parsec ({percent}%)"),
            Setup::Running { .. } => {
                "ตัวติดตั้งของ Parsec เปิดอยู่ กด \"ใช่\" เมื่อ Windows ถาม แล้วทำตามขั้นตอนในหน้าต่างนั้น".into()
            }
            Setup::Installed if has_driver => {
                "ติดตั้งไดรเวอร์แล้ว รีสตาร์ตคอมก่อนใช้ครั้งแรก (เลือก Restart ไม่ใช่ปิดแล้วเปิด)".into()
            }
            _ if has_driver => return None,
            Setup::Failed(e) => e.clone(),
            _ if wanted => {
                "จอเสริมและจอหลักต้องใช้ไดรเวอร์จอเสมือนของ Parsec (0.5 MB) โหลดจากเว็บของ Parsec ให้ได้เลย"
                    .into()
            }
            _ => return None,
        })
    }

    fn offers(&self, has_driver: bool) -> bool {
        !has_driver && !matches!(self, Setup::Running { .. })
    }
}

/// The devices to show the desktop on by itself, the best one first: `last` showed it last, and
/// for the others the user may have chosen something before.
///
/// Beside a monitor, these are only the devices that the user has made the main display.
fn candidates<'a>(
    listed: &'a [Device],
    settings: &Settings,
    last: Option<&str>,
    has_monitor: bool,
) -> Vec<&'a str> {
    let ready = listed.iter().filter(|d| d.state == DeviceState::Ready);
    let ready = ready.filter(|d| !has_monitor || settings.mode(&d.serial) == ScreenMode::Main);
    let mut ready: Vec<_> = ready.collect();
    ready.sort_by_key(|d| {
        let is_last = last == Some(&*d.serial);
        (!is_last, !settings.knows(&d.serial), &d.model, &d.serial)
    });
    ready.into_iter().map(|d| &*d.serial).collect()
}

/// A device that the user has made the main display takes the place of whatever is connected:
/// that may be broken, or a screen that Windows only believes to be there.
fn counted(monitor: Option<bool>, has_main: bool) -> Option<bool> {
    monitor.map(|there| there && !has_main)
}

/// `adb` writes the spaces of a name as underscores.
fn readable(model: &str) -> String {
    model.replace('_', " ")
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

    /// The devices in `busy` stay even if `adb` no longer lists them.
    fn rows(&self, busy: &[&Device]) -> Vec<Row> {
        let busy = busy.iter().copied();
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

// ---- Several devices ----

/// Why a session cannot start now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WhyNot {
    /// The device has one.
    Runs,
    /// Another device has the additional display. With several of them, Windows was seen to
    /// stop drawing on all displays.
    OneExtends,
}

/// `running` are the devices that have a session, including one that is ending.
fn why_not(serial: &str, mode: ScreenMode, running: &[(&str, ScreenMode)]) -> Option<WhyNot> {
    let extends = ScreenMode::adds_display;
    if running.iter().any(|(other, _)| *other == serial) {
        Some(WhyNot::Runs)
    } else if extends(mode) && running.iter().any(|(_, other)| extends(*other)) {
        Some(WhyNot::OneExtends)
    } else {
        None
    }
}

/// How a session shows the desktop.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct How {
    mode: ScreenMode,
    /// It was begun because the PC has no monitor, and ends when there is one.
    alone: bool,
}

impl How {
    /// There is nothing to mirror then, and what Windows still draws on nobody can see.
    const ALONE: How = How {
        mode: ScreenMode::Main,
        alone: true,
    };
}

/// A device that was unplugged while it showed the screen.
struct Resume {
    device: Device,
    how: How,
    since: Instant,
    seen_gone: bool,
}

impl Resume {
    fn new(device: Device, how: How, now: Instant) -> Resume {
        Resume {
            device,
            how,
            since: now,
            seen_gone: false,
        }
    }

    /// Whether the device is there again, going by what `adb` listed last.
    fn is_due(&mut self, listed: &[Device], now: Instant) -> bool {
        let found = listed.iter().find(|d| d.serial == self.device.serial);
        self.seen_gone |= found.is_none();
        let is_back = self.seen_gone || now >= self.since + UNNOTICED;
        is_back && found.is_some_and(|d| d.state == DeviceState::Ready)
    }
}

/// When sessions went on by themselves.
#[derive(Default)]
struct Resumed(VecDeque<(String, Instant)>);

impl Resumed {
    const MAX: usize = 3;
    const PERIOD: Duration = Duration::from_secs(60);

    fn allows(&self, serial: &str, now: Instant) -> bool {
        let recent = |(s, at): &&(String, Instant)| s == serial && now < *at + Self::PERIOD;
        self.0.iter().filter(recent).count() < Self::MAX
    }

    fn add(&mut self, serial: &str, now: Instant) {
        self.0.retain(|(_, at)| now < *at + Self::PERIOD);
        self.0.push_back((serial.into(), now));
    }
}

// ---- The window ----

#[derive(Debug, Clone, PartialEq)]
enum Scan {
    Devices(Vec<Device>),
    /// This PC had no `adb`, and this many percent of it have arrived.
    Fetching(u8),
    Failed(String),
}

/// Lists the devices every now and then, and reports each change.
fn scan(ctx: egui::Context) -> Receiver<Scan> {
    let (sender, scans) = mpsc::channel();
    // Not joined: it may be waiting for `adb`, and holds nothing that needs cleaning up.
    thread::spawn(move || {
        let mut last = None;
        let mut fetched = None;
        let mut care = Care::default();
        // Whether `adb` has answered since Deck was seen to listen, or since the beginning.
        let mut settled = false;
        loop {
            let listens = is_listened_on(DECK_PORT);
            let is_dead = listens == Some(false);
            let open_door = || is_dead.then(|| Door::open(DECK_PORT)).flatten();
            // Not all the time, because Deck needs the port when it begins.
            let mut door = if settled { None } else { open_door() };
            // Looked for each time, so that installing it later is enough.
            let listed = Adb::locate().and_then(|adb| Ok((adb.devices()?, adb)));
            let found = match listed {
                Ok((devices, adb)) => {
                    let chores = care.next(&devices, listens, Instant::now());
                    if !chores.is_empty() && door.is_none() {
                        door = open_door();
                    }
                    for chore in chores {
                        // Usually there is no such link, which is an error to `adb`.
                        _ = match chore {
                            Chore::Unlink(serial) => adb.remove_reverse(&serial, DECK_PORT),
                            Chore::Reconnect => adb.reconnect_offline(),
                        };
                    }
                    Scan::Devices(devices)
                }
                Err(AdbError::NotFound) => {
                    if fetched.is_some_and(|at: Instant| at.elapsed() < FETCH_AGAIN) {
                        thread::sleep(SCAN_EVERY);
                        continue;
                    }
                    let result = platform_tools::fetch(&|percent| {
                        // If nobody listens any more, the program is about to end.
                        _ = sender.send(Scan::Fetching(percent));
                        ctx.request_repaint();
                    });
                    fetched = Some(Instant::now());
                    let Err(e) = result else { continue };
                    Scan::Failed(format!(
                        "คอมนี้ยังไม่มี adb ซึ่งใช้คุยกับอุปกรณ์ และโหลดจาก Google ไม่ได้ จะลองใหม่เอง ({e})"
                    ))
                }
                Err(e) => Scan::Failed(e.to_string()),
            };
            settled = is_dead && matches!(found, Scan::Devices(_));
            drop(door);
            if last.as_ref() != Some(&found) || fetched.is_some() {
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

/// What the PC has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Pc {
    /// `None` while nobody can tell.
    monitor: Option<bool>,
    /// The one for virtual displays.
    has_driver: bool,
}

impl Pc {
    const UNKNOWN: Pc = Pc {
        monitor: None,
        has_driver: true,
    };
}

/// Reports each change of what the PC has.
fn watch(ctx: egui::Context) -> Receiver<Pc> {
    let (sender, changes) = mpsc::channel();
    // Not joined, like the scan.
    thread::spawn(move || {
        let mut last = None;
        loop {
            let pc = Pc {
                monitor: has_monitor().filter(|_| !are_asleep()),
                has_driver: vdd::is_installed(),
            };
            if last != Some(pc) {
                if sender.send(pc).is_err() {
                    break;
                }
                ctx.request_repaint();
                last = Some(pc);
            }
            thread::sleep(WATCH_EVERY);
        }
    });
    changes
}

/// The session of a device. Each device has one at most.
struct Active {
    device: Device,
    how: How,
    phase: Phase,
}

enum Phase {
    Running {
        session: Session,
        /// Why the display was not fitted just before.
        note: Option<String>,
    },
    /// Being dropped on another thread, which can take as long as a call of `adb`.
    Ending(JoinHandle<()>),
    /// Windows asks whether the display may be fitted, and then the same, unless `cancel` is set
    /// by then.
    Fitting {
        thread: JoinHandle<Fitted>,
        cancel: Arc<AtomicBool>,
    },
}

/// What came of fitting, and the session if it goes on.
type Fitted = (Option<Session>, Result<(), FitError>);

impl Active {
    fn end(self, ctx: &egui::Context) -> Active {
        let phase = match self.phase {
            Phase::Running { session, .. } => {
                let ctx = ctx.clone();
                Phase::Ending(thread::spawn(move || {
                    drop(session);
                    ctx.request_repaint();
                }))
            }
            Phase::Fitting { thread, cancel } => {
                cancel.store(true, SeqCst);
                Phase::Fitting { thread, cancel }
            }
            ending => ending,
        };
        Active { phase, ..self }
    }

    /// Has the driver learn `size`. The session ends only once the user has allowed that: the
    /// question may be on its display, and there may be no other one.
    fn fit(self, size: fit::Size, ctx: &egui::Context) -> Active {
        let Phase::Running { session, .. } = self.phase else {
            return self;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let (ctx, cancel) = (ctx.clone(), cancel.clone());
            move || {
                let fitted = if cancel.load(SeqCst) {
                    (None, Err(FitError::Declined))
                } else {
                    match fit::ask_admin(size, find_window()) {
                        Ok(helper) => {
                            // The driver closes the display when it restarts.
                            drop(session);
                            (None, helper.wait())
                        }
                        Err(e) if cancel.load(SeqCst) => {
                            drop(session);
                            (None, Err(e))
                        }
                        Err(e) => (Some(session), Err(e)),
                    }
                };
                ctx.request_repaint();
                fitted
            }
        });
        Active {
            phase: Phase::Fitting { thread, cancel },
            ..self
        }
    }
}

/// The one window of this program takes three shapes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shape {
    Window,
    /// Beside the clock, above the icon that is here on the screen, until the user looks elsewhere.
    Card {
        icon: RECT,
        focused: bool,
    },
    /// Only the icon is there.
    Hidden,
}

/// Where a card of `size` goes: above the middle of `icon`, inside `work`, the part of the screen that
/// the taskbar leaves free. All in pixels.
fn card_place(icon: RECT, work: RECT, size: (i32, i32), gap: i32) -> (i32, i32) {
    let fit = |wanted: i32, from: i32, to: i32, length: i32| {
        wanted.min(to - length - gap).max(from + gap)
    };
    let above = icon.top - size.1 - gap;
    (
        fit(
            (icon.left + icon.right - size.0) / 2,
            work.left,
            work.right,
            size.0,
        ),
        fit(above, work.top, work.bottom, size.1),
    )
}

fn work_area(icon: RECT) -> RECT {
    let point = POINT {
        x: icon.left,
        y: icon.top,
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    _ = unsafe { GetMonitorInfoW(MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST), &mut info) };
    info.rcWork
}

struct App {
    tray: Option<Tray>,
    clicks: Receiver<tray::Event>,
    /// What the icon says now.
    said: (Mood, String),
    shape: Shape,
    /// For how many more frames eframe may show a window that is to begin hidden.
    unseen: u8,
    /// Whether Windows opens Cast.
    starts_itself: bool,
    hidden_at: Option<Instant>,
    /// How high everything in the window is.
    height: f32,
    /// How much of `adb` has arrived, while it is downloaded.
    fetching: Option<u8>,
    /// The program is to end, not only its window.
    quitting: bool,
    scans: Receiver<Scan>,
    /// Why there is no list of devices, or why it is out of date.
    adb_error: Option<String>,
    scanned: bool,
    roster: Roster,
    active: Vec<Active>,
    waiting: Vec<Resume>,
    resumed: Resumed,
    settings: Settings,
    changes: Receiver<Pc>,
    pc: Pc,
    setup: Setup,
    alone: Alone,
    /// The serial number of the device that showed something last.
    last: Option<String>,
    /// The window is to close as soon as all sessions have ended.
    closing: bool,
}

impl App {
    fn new(ctx: &egui::Context, quiet: bool) -> App {
        theme::apply(ctx);
        let (events, clicks) = mpsc::channel();
        let tray = Tray::start(events, ctx.clone());
        let is_hidden = quiet && tray.is_some();
        let settings = Settings::load(&settings_path());
        App {
            tray,
            clicks,
            said: Default::default(),
            shape: if is_hidden {
                Shape::Hidden
            } else {
                Shape::Window
            },
            unseen: if quiet { 3 } else { 0 },
            starts_itself: startup::is_on(),
            hidden_at: None,
            height: WINDOW.y,
            fetching: None,
            quitting: false,
            scans: scan(ctx.clone()),
            adb_error: None,
            scanned: false,
            roster: Roster::default(),
            active: Vec::new(),
            waiting: Vec::new(),
            resumed: Resumed::default(),
            settings,
            changes: watch(ctx.clone()),
            pc: Pc::UNKNOWN,
            setup: Setup::default(),
            alone: Alone::default(),
            last: None,
            closing: false,
        }
    }

    /// `mode` is the one to start with.
    fn why_not(&self, serial: &str, mode: ScreenMode) -> Option<WhyNot> {
        let running = self.active.iter().map(|a| (&*a.device.serial, a.how.mode));
        why_not(serial, mode, &running.collect::<Vec<_>>())
    }

    /// As the user has chosen.
    fn chosen(&self, serial: &str) -> How {
        How {
            mode: self.settings.mode(serial),
            alone: false,
        }
    }

    fn active(&self, serial: &str) -> Option<&Active> {
        self.active.iter().find(|a| a.device.serial == serial)
    }

    fn take_active(&mut self, serial: &str) -> Option<Active> {
        let i = self.active.iter().position(|a| a.device.serial == serial)?;
        Some(self.active.swap_remove(i))
    }

    /// `note` stays below the status.
    fn start(&mut self, device: Device, how: How, note: Option<String>) {
        if self.closing || self.why_not(&device.serial, how.mode).is_some() {
            return;
        }
        match Adb::locate() {
            Ok(adb) => {
                self.roster.started(&device.serial);
                self.last = Some(device.serial.clone());
                let session = Session::start(adb, device.serial.clone(), apk_dir(), how.mode);
                self.active.push(Active {
                    device,
                    how,
                    phase: Phase::Running { session, note },
                });
            }
            Err(e) => self.adb_error = Some(e.to_string()),
        }
    }

    fn stop(&mut self, serial: &str, ctx: &egui::Context) {
        if let Some(active) = self.take_active(serial) {
            self.active.push(active.end(ctx));
        }
    }

    fn act(&mut self, device: Device, action: Action, ctx: &egui::Context) {
        let serial = &device.serial;
        let is_waiting = |resume: &Resume| resume.device.serial == *serial;
        match action {
            Action::StartOrStop if self.active(serial).is_some() => {
                self.alone.decline();
                self.stop(serial, ctx);
            }
            Action::StartOrStop if self.waiting.iter().any(is_waiting) => {
                self.alone.decline();
                self.waiting.retain(|resume| !is_waiting(resume));
            }
            Action::StartOrStop => {
                let how = self.chosen(serial);
                self.start(device, how, None);
            }
            Action::Choose(mode) => {
                if let Err(e) = self.settings.set_mode(serial, mode) {
                    eprintln!("cannot save the settings: {e}");
                }
                // The user presses the button when they are ready. By itself this begins only
                // when the device is plugged in the next time.
                if self.pc.monitor != Some(false) {
                    self.alone.decline();
                }
            }
            Action::Fit(size) => {
                // Without one, the session has just ended.
                if let Some(active) = self.take_active(serial) {
                    self.active.push(active.fit(size, ctx));
                }
            }
        }
    }

    /// Notices sessions that have ended by themselves, and those that have finished ending.
    fn watch_sessions(&mut self, ctx: &egui::Context) {
        let serials: Vec<_> = self
            .active
            .iter()
            .map(|a| a.device.serial.clone())
            .collect();
        for serial in serials {
            self.watch_session(&serial, ctx);
        }
        if !self.active.is_empty() || !self.waiting.is_empty() {
            // Their states do not announce changes, and the figures change all the time.
            ctx.request_repaint_after(LOOK_EVERY);
        }
    }

    fn watch_session(&mut self, serial: &str, ctx: &egui::Context) {
        let Some(active) = self.active(serial) else {
            return;
        };
        match &active.phase {
            Phase::Running { session, .. } => {
                if let SessionState::Ended(note) = session.state() {
                    let (device, now) = (active.device.clone(), Instant::now());
                    let how = active.how;
                    let was_closed = session.closed_on_device();
                    if session.unplugged() && !self.closing && self.resumed.allows(serial, now) {
                        self.roster.ended(device.clone(), None);
                        self.waiting.push(Resume::new(device, how, now));
                    } else {
                        self.roster.ended(device, note);
                    }
                    if was_closed {
                        self.alone.decline();
                    }
                    self.stop(serial, ctx);
                }
            }
            Phase::Ending(thread) => {
                if thread.is_finished() {
                    self.take_active(serial);
                    ctx.request_repaint();
                }
            }
            Phase::Fitting { thread, .. } => {
                if thread.is_finished() {
                    self.finish_fit(serial);
                    ctx.request_repaint();
                }
            }
        }
    }

    /// Goes on with the devices that have been plugged in again.
    fn resume(&mut self) {
        let now = Instant::now();
        for mut resume in std::mem::take(&mut self.waiting) {
            let serial = resume.device.serial.clone();
            let is_due = resume.is_due(&self.roster.listed, now);
            // The old session may still be cleaning up.
            if is_due && self.why_not(&serial, resume.how.mode).is_none() {
                self.resumed.add(&serial, now);
                self.start(resume.device, resume.how, None);
            } else {
                self.waiting.push(resume);
            }
        }
    }

    /// Shows the desktop on a device if the PC has no monitor, and ends that when it has one.
    fn watch_monitor(&mut self, ctx: &egui::Context) {
        while let Ok(pc) = self.changes.try_recv() {
            self.pc = pc;
        }
        let is_wanted = self.settings.when_alone() && self.pc.has_driver && !self.closing;
        let listed = if is_wanted { &*self.roster.listed } else { &[] };
        let has_monitor = self.pc.monitor != Some(false);
        let ready = candidates(listed, &self.settings, self.last.as_deref(), has_monitor);
        let is_showing = !self.active.is_empty();
        let monitor = counted(self.pc.monitor, has_monitor && !ready.is_empty());
        let step = self.alone.next(monitor, is_showing, &ready, Instant::now());
        match step {
            Some(Step::Show(serial)) => {
                // Another device takes the place of one that was unplugged.
                self.waiting.retain(|resume| !resume.how.alone);
                let device = self.roster.listed.iter().find(|d| d.serial == serial);
                if let Some(device) = device.cloned() {
                    let how = if has_monitor {
                        self.chosen(&serial)
                    } else {
                        How::ALONE
                    };
                    self.start(device, how, None);
                }
            }
            Some(Step::Stop) => {
                self.waiting.retain(|resume| !resume.how.alone);
                let begun = self.active.iter().filter(|a| a.how.alone);
                let begun: Vec<_> = begun.map(|a| a.device.serial.clone()).collect();
                for serial in begun {
                    self.stop(&serial, ctx);
                }
            }
            None => {}
        }
        if monitor == Some(false) {
            // Time alone can be a reason to start.
            ctx.request_repaint_after(LOOK_EVERY);
        }
    }

    fn hide(&mut self, ctx: &egui::Context) {
        self.shape = Shape::Hidden;
        self.hidden_at = Some(Instant::now());
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    fn open_window(&mut self, ctx: &egui::Context) {
        if matches!(self.shape, Shape::Card { .. }) || self.shape == Shape::Hidden {
            ctx.send_viewport_cmd(ViewportCommand::Decorations(true));
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(WINDOW));
            let place = work_area(RECT::default());
            let scale = ctx.pixels_per_point();
            let middle = |from: i32, to: i32, length: f32| {
                (((from + to) as f32 / scale - length) / 2.0).max(from as f32 / scale)
            };
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(
                middle(place.left, place.right, WINDOW.x),
                middle(place.top, place.bottom, WINDOW.y),
            )));
        }
        self.shape = Shape::Window;
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        ctx.request_repaint();
    }

    /// Puts the card above the icon, as high as what is in it.
    fn place_card(&self, ctx: &egui::Context, icon: RECT) {
        let scale = ctx.pixels_per_point();
        let size = vec2(CARD.x, self.height.clamp(120.0, CARD.y));
        let pixels = ((size.x * scale) as i32, (size.y * scale) as i32);
        let (x, y) = card_place(icon, work_area(icon), pixels, (12.0 * scale) as i32);
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(vec2(640.0, 120.0)));
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
        let place = egui::pos2(x as f32 / scale, y as f32 / scale);
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(place));
    }

    fn open_card(&mut self, ctx: &egui::Context, icon: RECT) {
        self.shape = Shape::Card {
            icon,
            focused: false,
        };
        ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
        self.place_card(ctx, icon);
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn watch_tray(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.clicks.try_recv() {
            match (event, self.shape) {
                (tray::Event::Quit, _) => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                (tray::Event::Click(_), Shape::Card { .. }) => self.hide(ctx),
                (tray::Event::Click(icon), Shape::Hidden) => {
                    let same = (self.hidden_at).is_some_and(|at| at.elapsed() < SAME_CLICK);
                    if !same {
                        self.open_card(ctx, icon);
                    }
                }
                (tray::Event::Open | tray::Event::Click(_), _) => self.open_window(ctx),
            }
        }
        if let Shape::Card { icon, focused } = self.shape {
            match ctx.input(|i| i.viewport().focused) {
                Some(true) if !focused => {
                    leave_taskbar();
                    self.shape = Shape::Card {
                        icon,
                        focused: true,
                    };
                }
                Some(false) if focused => self.hide(ctx),
                _ => {}
            }
        }
        let says = self.says();
        if let Some(tray) = self.tray
            && self.said != says
        {
            tray.set(says.0, says.1.clone());
            self.said = says;
        }
    }

    /// What the icon says: on which devices the screen is, or what is wrong.
    fn says(&self) -> (Mood, String) {
        let names: Vec<_> = (self.active.iter())
            .filter(|a| matches!(a.phase, Phase::Running { .. }))
            .map(|a| readable(&a.device.model))
            .collect();
        if !names.is_empty() {
            (Mood::Showing, format!("กำลังแสดงบน {}", names.join(", ")))
        } else if self.adb_error.is_some() {
            (Mood::Problem, "Cast: มีปัญหา คลิกเพื่อดู".into())
        } else {
            (Mood::Quiet, TITLE.into())
        }
    }

    /// The switch for a PC without a monitor, and what it means now.
    fn show_alone(&mut self, ui: &mut egui::Ui) {
        let mut on = self.settings.when_alone();
        if theme::check(ui, &mut on, WHEN_ALONE)
            && let Err(e) = self.settings.set_when_alone(on)
        {
            eprintln!("cannot save the settings: {e}");
        }
        let showing = self.active.iter().find(|a| a.how.alone);
        let showing = showing.map(|a| &*a.device.model);
        if let Some(text) = alone_text(on, self.pc, showing) {
            let hint = egui::RichText::new(text).color(theme::colours(ui).ink_2);
            ui.add(Label::new(hint).wrap());
        }
    }

    /// Offers the driver to those who have chosen something that needs it.
    fn show_driver(&mut self, ui: &mut egui::Ui, rows: &[Row]) {
        let is_virtual = |row: &Row| self.settings.mode(&row.device.serial) != ScreenMode::Mirror;
        let wanted = self.settings.when_alone() || rows.iter().any(is_virtual);
        let Some(text) = self.setup.text(self.pc.has_driver, wanted) else {
            return;
        };
        let offers = self.setup.offers(self.pc.has_driver);
        ui.add(Label::new(text).wrap());
        ui.add_space(4.0);
        if offers && ui.add(theme::primary(ui, INSTALL_DRIVER)).clicked() {
            self.setup = Setup::start(ui.ctx());
        }
        ui.add_space(8.0);
    }

    fn show_keep_running(&mut self, ui: &mut egui::Ui) {
        let mut on = self.settings.keep_running();
        if self.tray.is_some()
            && self.shape == Shape::Window
            && theme::check(ui, &mut on, KEEP_RUNNING)
            && let Err(e) = self.settings.set_keep_running(on)
        {
            eprintln!("cannot save the settings: {e}");
        }
    }

    fn show_startup(&mut self, ui: &mut egui::Ui) {
        let mut on = self.starts_itself;
        if self.shape == Shape::Window && theme::check(ui, &mut on, STARTUP) {
            if let Err(e) = startup::set(on) {
                eprintln!("cannot change what Windows opens: {e}");
            }
            self.starts_itself = startup::is_on();
        }
    }

    /// Who made it, and whose work is in it.
    fn show_about(&self, ui: &mut egui::Ui) {
        if self.shape != Shape::Window {
            return;
        }
        ui.add_space(8.0);
        ui.collapsing("เกี่ยวกับ Cast", |ui| {
            ui.label(theme::strong(concat!("Cast ", env!("CARGO_PKG_VERSION"))));
            ui.label("© 2026 Thanakorn Ruenayu เป็นผู้ออกแบบและพัฒนา");
            ui.label("github.com/thanakorn-official");
            ui.collapsing(
                "ซอฟต์แวร์ของผู้อื่นที่ใช้ในโปรแกรมนี้",
                |ui| {
                    let lines: Vec<&str> = LICENCES.lines().collect();
                    let height = ui.text_style_height(&egui::TextStyle::Small);
                    // Only the lines in view are laid out: there are thousands.
                    egui::ScrollArea::both()
                        .max_height(260.0)
                        .auto_shrink(false)
                        .show_rows(ui, height, lines.len(), |ui, shown| {
                            for line in &lines[shown] {
                                ui.add(Label::new(egui::RichText::new(*line).small()).extend());
                            }
                        });
                },
            );
        });
    }

    /// Until Multi-Desk was opened once, or the user puts it away.
    fn show_moved(&mut self, ui: &mut egui::Ui) {
        if self.shape != Shape::Window || !self.settings.shared_pcs() || multi_desk_is_set_up() {
            return;
        }
        let shown = ui.horizontal_top(|ui| {
            ui.set_max_width(ui.available_width() - 40.0);
            ui.add(Label::new(MOVED).wrap());
        });
        let corner = egui::pos2(ui.max_rect().right() - 28.0, shown.response.rect.top());
        let place = egui::Rect::from_min_size(corner, egui::Vec2::splat(28.0));
        if theme::close(ui, place, "ปิดข้อความนี้").clicked()
            && let Err(e) = self.settings.forget_shared_pcs()
        {
            eprintln!("cannot save the settings: {e}");
        }
        ui.add_space(4.0);
        if ui.button(GET_MULTI_DESK).clicked() {
            unsafe { ShellExecuteW(None, w!("open"), MULTI_DESK, None, None, SW_SHOWNORMAL) };
        }
        ui.add_space(10.0);
    }

    /// Returns what was pressed, and in the row of which device.
    fn show_devices(&mut self, ui: &mut egui::Ui, rows: &[Row]) -> Option<(Device, Action)> {
        self.show_moved(ui);
        if let Some(error) = &self.adb_error {
            theme::problem(ui, error);
            ui.add_space(8.0);
        } else if rows.is_empty() {
            let text = match self.fetching {
                Some(percent) => {
                    &*format!("กำลังโหลด adb จาก Google ครั้งเดียว ({percent}%) ใช้คุยกับอุปกรณ์ผ่านสาย USB")
                }
                None if self.scanned => NO_DEVICE,
                None => "กำลังค้นหาอุปกรณ์…",
            };
            ui.horizontal_top(|ui| {
                theme::stone(ui, Stone::Outline);
                ui.add_space(6.0);
                ui.add(Label::new(text).wrap());
            });
        }
        let clicked = show_rows(ui, rows, |row| self.view(row));
        ui.add_space(8.0);
        self.show_driver(ui, rows);
        self.show_alone(ui);
        self.show_keep_running(ui);
        self.show_startup(ui);
        self.show_about(ui);
        clicked
    }

    /// Shows the screen again after the display was fitted, or was not.
    fn finish_fit(&mut self, serial: &str) {
        let Some(Active {
            device,
            how,
            phase: Phase::Fitting { thread, .. },
            ..
        }) = self.take_active(serial)
        else {
            return;
        };
        let (session, result) = thread.join().unwrap_or((None, Err(FitError::PANICKED)));
        if let (Some(session), false) = (session, self.closing) {
            // Nothing has happened, so the picture was never gone.
            let note = result.err().map(|e| e.to_string());
            self.active.push(Active {
                device,
                how,
                phase: Phase::Running { session, note },
            });
            return;
        }
        match after_fit(result, self.closing) {
            AfterFit::Start(note) => self.start(device, how, note),
            AfterFit::Say(text) => {
                self.closing = false;
                self.roster.ended(device, Some(text));
            }
            AfterFit::Close => {}
        }
    }

    fn view(&self, row: &Row) -> View {
        let serial = &row.device.serial;
        let active = self.active(serial);
        let phase = active.map(|a| &a.phase);
        let mode = active.map_or_else(|| self.settings.mode(serial), |a| a.how.mode);
        if let Some(Phase::Running { session, note }) = phase {
            return running_view(
                &row.device,
                mode,
                note.as_deref(),
                &session.state(),
                session.stats(),
                session.unfitted().map(|u| (fit::remedy(u), u.bars)),
            );
        }
        let waiting = self.waiting.iter().find(|r| r.device.serial == *serial);
        if let (None, Some(resume)) = (phase, waiting) {
            return waiting_view(row, resume.how.mode);
        }
        let why_not = self.why_not(serial, mode);
        let is_ready = row.attached && row.device.state == DeviceState::Ready;
        let (status, button) = match phase {
            Some(Phase::Fitting { .. }) => (FITTING.into(), "กำลังปรับ…"),
            Some(_) => {
                let text = row.note.clone();
                (text.unwrap_or_else(|| "กำลังหยุด…".into()), "กำลังหยุด…")
            }
            None if row.note.is_none() && is_ready && why_not.is_some() => {
                (ONE_EXTENDS.into(), START)
            }
            None => {
                let ended = row.note.clone().map(|n| SessionState::Ended(Some(n)));
                (status_text(&row.device, ended.as_ref()), START)
            }
        };
        let explains = mode == ScreenMode::Main && phase.is_none() && is_ready;
        View {
            status,
            bars: explains.then(|| MAIN_MEANS.into()),
            fit: None,
            mode,
            can_choose: phase.is_none(),
            button,
            enabled: why_not.is_none() && !self.closing && is_ready,
        }
    }
}

fn local_folder() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from)
}

fn settings_path() -> PathBuf {
    local_folder().join("CastNoah").join("settings.txt")
}

/// It takes over what is in Cast's settings when it is opened the first time.
fn multi_desk_is_set_up() -> bool {
    let folder = local_folder().join("app.noah.multidesk");
    folder.join("pcs.json").exists()
}

impl eframe::App for App {
    /// Also runs while the window is minimized.
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        while let Ok(found) = self.scans.try_recv() {
            self.scanned = true;
            match found {
                Scan::Fetching(percent) => {
                    self.adb_error = None;
                    self.fetching = Some(percent);
                    continue;
                }
                Scan::Devices(devices) => {
                    self.adb_error = None;
                    self.roster.update(devices);
                }
                Scan::Failed(e) => self.adb_error = Some(e),
            }
            self.fetching = None;
        }
        if self.unseen > 0 {
            self.unseen -= 1;
            if self.shape == Shape::Hidden {
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                ctx.request_repaint();
            } else if self.unseen == 0 {
                // There is no icon beside the clock, so nothing else would show that it is there.
                self.shape = Shape::Hidden;
                self.open_window(ctx);
            }
        }
        self.setup.watch();
        self.watch_sessions(ctx);
        self.watch_tray(ctx);
        let is_closed = ctx.input(|i| i.viewport().close_requested());
        let goes_on = self.tray.is_some() && self.settings.keep_running() && !self.quitting;
        if is_closed && goes_on {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.hide(ctx);
        } else if is_closed || self.quitting && !self.closing {
            self.quitting = true;
            self.closing = true;
            // The window stays, and says that it is stopping, until every device is cleaned up.
            if !self.active.is_empty() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
            self.waiting.clear();
            for active in std::mem::take(&mut self.active) {
                self.active.push(active.end(ctx));
            }
        }
        self.resume();
        self.watch_monitor(ctx);
        if self.closing && self.active.is_empty() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if let Some(tray) = self.tray {
            tray.remove();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let active = self.active.iter().map(|a| &a.device);
        let waiting = self.waiting.iter().map(|resume| &resume.device);
        let rows = self.roster.rows(&active.chain(waiting).collect::<Vec<_>>());
        let mut clicked = None;
        let frame = egui::Frame::central_panel(ui.style()).inner_margin(egui::Margin::same(MARGIN));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let shown = egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| {
                    clicked = self.show_devices(ui, &rows);
                });
            self.height = shown.content_size.y + 2.0 * f32::from(MARGIN);
        });
        if let Shape::Card { icon, .. } = self.shape {
            let there = ui.ctx().content_rect().height();
            if (there - self.height.clamp(120.0, CARD.y)).abs() > 1.0 {
                self.place_card(ui.ctx(), icon);
            }
        }
        if let Some((device, action)) = clicked {
            self.act(device, action, ui.ctx());
            ui.ctx().request_repaint();
        }
    }
}

/// Returns what was pressed, and in the row of which device.
fn show_rows(
    ui: &mut egui::Ui,
    rows: &[Row],
    view: impl Fn(&Row) -> View,
) -> Option<(Device, Action)> {
    let mut clicked = None;
    for row in rows {
        let view = view(row);
        // Without an id of its own, a button would take over the press on the one that was in
        // its place before.
        let pressed = ui.push_id(&row.device.serial, |ui| {
            show_row(ui, &readable(&row.device.model), &view)
        });
        if let Some(action) = pressed.inner {
            clicked = Some((row.device.clone(), action));
        }
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);
    }
    clicked
}

/// Name, status, mode and button. Texts that are too long for the space between go below, over the whole
/// width: Thai has no spaces between words, and a narrow column would break them anywhere.
fn show_row(ui: &mut egui::Ui, name: &str, view: &View) -> Option<Action> {
    const BUTTON: egui::Vec2 = vec2(104.0, theme::BUTTON);
    let mut action = None;
    let mut below = false;
    let mut indent = 0.0;
    ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
        // Puts the first line of text level with the middle of the button.
        let top = (BUTTON.y - ui.text_style_height(&TextStyle::Body)).max(0.0) / 2.0;
        // This layout would put a button's own text at its top.
        ui.spacing_mut().button_padding.y = top;
        let button = if view.button == START && view.enabled {
            theme::primary(ui, view.button)
        } else {
            Button::new(view.button)
        };
        if ui
            .add_enabled(view.enabled, button.min_size(BUTTON))
            .clicked()
        {
            action = Some(Action::StartOrStop);
        }
        if let Some(mode) = show_mode(ui, view, vec2(78.0, BUTTON.y), top) {
            action = Some(Action::Choose(mode));
        }
        ui.with_layout(Layout::left_to_right(Align::TOP), |ui| {
            let left = ui.cursor().left();
            theme::stone(ui, view.stone());
            ui.add_space(2.0);
            indent = ui.cursor().left() - left;
            // Narrower in a narrow window, which leaves room for the status.
            let name_width = (ui.available_width() * 0.35).min(140.0);
            show_column(ui, name_width, |ui| {
                ui.add_space(top);
                ui.add(Label::new(theme::strong(name)).wrap());
            });
            let width = ui.available_width();
            let font = TextStyle::Body.resolve(ui.style());
            let status =
                ui.painter()
                    .layout_no_wrap(view.status.clone(), font, egui::Color32::PLACEHOLDER);
            below = status.size().x > width;
            if !below {
                show_column(ui, width, |ui| {
                    ui.add_space(top);
                    ui.add(Label::new(&view.status).wrap());
                });
            }
        });
    });
    if below || view.bars.is_some() || view.fit.is_some() {
        ui.horizontal_top(|ui| {
            ui.add_space(indent);
            show_column(ui, ui.available_width(), |ui| {
                if below {
                    ui.add(Label::new(&view.status).wrap());
                }
                if let Some(bars) = &view.bars {
                    let hint = egui::RichText::new(bars).color(theme::colours(ui).ink_2);
                    ui.add(Label::new(hint).wrap());
                }
                if let Some(size) = view.fit
                    && ui.button(FIT).clicked()
                {
                    action = Some(Action::Fit(size));
                }
            });
        });
    }
    action
}

/// The choice of the mode, or only its name while that cannot change. Returns a new choice.
/// To be called in a layout from right to left.
fn show_mode(ui: &mut egui::Ui, view: &View, size: egui::Vec2, top: f32) -> Option<ScreenMode> {
    let mut chosen = None;
    if view.can_choose {
        for (mode, name) in MODES.into_iter().rev() {
            let button = Button::new(name).selected(mode == view.mode).min_size(size);
            if ui.add(button).clicked() && mode != view.mode {
                chosen = Some(mode);
            }
        }
    } else {
        show_column(ui, size.x, |ui| {
            ui.add_space(top);
            for (_, name) in MODES.iter().filter(|(mode, _)| *mode == view.mode) {
                ui.vertical_centered(|ui| ui.label(*name));
            }
        });
    }
    chosen
}

fn show_column(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::LEFT), |ui| {
        ui.set_width(width);
        add(ui);
    });
}

#[cfg(test)]
mod tests {
    use castnoah_host::adb::DeviceState;

    use super::*;
    use ScreenMode::{Extend, Mirror};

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
    fn the_card_stays_on_the_screen_above_its_icon() {
        let rect = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        let work = rect(0, 0, 1920, 1032);
        let below = rect(1500, 1040, 1524, 1072);
        assert_eq!(card_place(below, work, (580, 200), 12), (1222, 820));
        let corner = rect(1890, 1040, 1914, 1072);
        assert_eq!(card_place(corner, work, (580, 200), 12), (1328, 820));
        // A taskbar at the top, and a screen to the left of the main one.
        let above = rect(-300, 4, -276, 28);
        let left = rect(-1280, 32, 0, 720);
        assert_eq!(card_place(above, left, (580, 200), 12), (-592, 44));
    }

    #[test]
    fn says_what_is_wrong_with_a_device() {
        let text = |state| status_text(&device("a", state), None);
        assert_eq!(
            text(DeviceState::Unauthorized),
            "กดอนุญาต USB debugging บนหน้าจออุปกรณ์"
        );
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
            roster.rows(&[]),
            [row("a", true, None), row("b", true, None)]
        );
    }

    #[test]
    fn keeps_the_device_of_a_session_that_adb_no_longer_lists() {
        let mut roster = Roster::default();
        roster.update(vec![]);
        let rows = roster.rows(&[&ready("b"), &ready("a")]);
        assert_eq!(rows, [row("a", false, None), row("b", false, None)]);
    }

    #[test]
    fn two_devices_can_run_at_once_but_each_only_once() {
        for (first, second) in [(Mirror, Mirror), (Mirror, Extend), (Extend, Mirror)] {
            assert_eq!(why_not("b", second, &[("a", first)]), None);
            assert_eq!(why_not("a", second, &[("a", first)]), Some(WhyNot::Runs));
        }
    }

    /// Windows stopped drawing on every display while there were several virtual ones.
    #[test]
    fn only_one_device_can_extend_the_desktop() {
        let running = [("a", Mirror), ("b", Extend)];
        assert_eq!(why_not("c", Extend, &running), Some(WhyNot::OneExtends));
        assert_eq!(why_not("c", Mirror, &running), None);
    }

    const S: Duration = Duration::from_secs(1);
    const HOW: How = How {
        mode: Mirror,
        alone: false,
    };

    /// Without a monitor nobody can choose, so it takes the one that is most likely right.
    #[test]
    fn prefers_the_device_that_was_used_before() {
        let file = std::env::temp_dir().join(format!("castnoah-ui-{}.txt", std::process::id()));
        std::fs::write(&file, "c mirror\nd extend\n").unwrap();
        let settings = Settings::load(&file);
        std::fs::remove_file(&file).unwrap();
        let locked = device("d", DeviceState::Unauthorized);
        let listed = [ready("b"), ready("a"), locked, ready("c")];
        let found = |last| candidates(&listed, &settings, last, false);
        assert_eq!(found(None), ["c", "a", "b"]);
        assert_eq!(found(Some("b")), ["b", "c", "a"]);
        assert_eq!(found(Some("d")), ["c", "a", "b"]);
    }

    /// Windows can go on using a TV that was unplugged, or a panel that is broken.
    #[test]
    fn beside_a_monitor_only_a_main_display_begins_by_itself() {
        let file = std::env::temp_dir().join(format!("castnoah-main-{}.txt", std::process::id()));
        std::fs::write(&file, "a extend\nb main\nc main\n").unwrap();
        let settings = Settings::load(&file);
        std::fs::remove_file(&file).unwrap();
        let listed = [ready("a"), ready("b"), device("c", DeviceState::Offline)];
        assert_eq!(candidates(&listed, &settings, Some("a"), true), ["b"]);
        assert_eq!(counted(Some(true), true), Some(false));
        assert_eq!(counted(Some(true), false), Some(true));
        assert_eq!(counted(Some(false), false), Some(false));
        // Nobody looks at anything while the monitors sleep.
        assert_eq!(counted(None, true), None);
    }

    #[test]
    fn says_what_happens_without_a_monitor() {
        let pc = |has_driver| Pc {
            monitor: Some(true),
            has_driver,
        };
        assert_eq!(alone_text(false, pc(false), None), None);
        let text = |has_driver| alone_text(true, pc(has_driver), None).unwrap();
        assert!(text(true).contains("เคยกดอนุญาต"));
        assert!(text(false).contains("Parsec"));
        let showing = alone_text(true, pc(true), Some("Tab_7")).unwrap();
        assert!(showing.contains("แสดงบน Tab 7 ให้เอง"));
    }

    #[test]
    fn offers_the_driver_only_to_those_who_need_it() {
        assert_eq!(Setup::Idle.text(true, true), None);
        assert_eq!(Setup::Idle.text(false, false), None);
        assert!(Setup::Idle.text(false, true).unwrap().contains("Parsec"));
        assert!(Setup::Idle.offers(false) && !Setup::Idle.offers(true));
        let failed = Setup::Failed("ไม่มีเน็ต".into());
        assert_eq!(failed.text(false, false).unwrap(), "ไม่มีเน็ต");
        assert!(failed.offers(false));
        // Installed by hand since.
        assert_eq!(failed.text(true, true), None);
        assert!(
            Setup::Installed
                .text(true, false)
                .unwrap()
                .contains("Restart")
        );
        // The driver has been removed again.
        assert!(
            Setup::Installed
                .text(false, true)
                .unwrap()
                .contains("Parsec")
        );
    }

    #[test]
    fn resumes_when_the_device_is_back_and_may_be_used() {
        let start = Instant::now();
        let mut resume = Resume::new(ready("a"), HOW, start);
        assert!(!resume.is_due(&[ready("b")], start));
        for state in [DeviceState::Offline, DeviceState::Unauthorized] {
            assert!(!resume.is_due(&[device("a", state)], start + 60 * S));
        }
        assert!(resume.is_due(&[ready("b"), ready("a")], start + 61 * S));
    }

    #[test]
    fn resumes_after_a_gap_that_no_scan_saw() {
        let start = Instant::now();
        let mut resume = Resume::new(ready("a"), HOW, start);
        // This can still be the list from before.
        assert!(!resume.is_due(&[ready("a")], start + 2 * S));
        assert!(resume.is_due(&[ready("a")], start + UNNOTICED));
    }

    #[test]
    fn a_loose_cable_does_not_go_on_for_ever() {
        let start = Instant::now();
        let mut resumed = Resumed::default();
        for i in 0..3 {
            assert!(resumed.allows("a", start + i * S));
            resumed.add("a", start + i * S);
        }
        assert!(!resumed.allows("a", start + 4 * S));
        assert!(resumed.allows("b", start + 4 * S));
        assert!(resumed.allows("a", start + 60 * S));
    }

    #[test]
    fn waiting_for_the_cable_can_be_stopped() {
        let view = waiting_view(&row("a", false, None), Extend);
        assert_eq!((view.button, view.enabled), ("หยุด", true));
        assert_eq!((view.mode, view.can_choose), (Extend, false));
        assert_eq!(view.status, UNPLUGGED);
        // Then the user has to do something else.
        let asks = Row {
            device: device("a", DeviceState::Unauthorized),
            ..row("a", true, None)
        };
        let view = waiting_view(&asks, Extend);
        assert_eq!(view.status, "กดอนุญาต USB debugging บนหน้าจออุปกรณ์");
        assert!(view.enabled);
    }

    #[test]
    fn keeps_a_message_until_the_device_is_plugged_in_again() {
        let mut roster = Roster::default();
        roster.update(vec![ready("a")]);
        roster.ended(ready("a"), Some("m".into()));
        roster.update(vec![ready("a"), ready("b")]);
        assert_eq!(roster.rows(&[])[0], row("a", true, Some("m")));

        roster.update(vec![ready("b")]);
        assert_eq!(roster.rows(&[])[0], row("a", false, Some("m")));

        roster.update(vec![ready("a"), ready("b")]);
        assert_eq!(roster.rows(&[])[0], row("a", true, None));
    }

    /// The cable was pulled before the session had cleaned up.
    #[test]
    fn keeps_a_message_that_arrives_after_the_device_has_gone() {
        let mut roster = Roster::default();
        roster.update(vec![]);
        roster.ended(ready("a"), Some("m".into()));
        assert_eq!(roster.rows(&[]), [row("a", false, Some("m"))]);
        roster.update(vec![ready("a")]);
        assert_eq!(roster.rows(&[]), [row("a", true, None)]);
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
            roster.rows(&[]),
            [row("a", true, None), row("b", true, Some("m"))]
        );
    }

    const FIGURES: StatsSnapshot = StatsSnapshot {
        fps: 60.0,
        latency_ms_p50: 0.0,
        latency_ms_p95: 0.0,
    };

    /// What a row says while there are black bars, and the size that its button adds.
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
        assert_eq!((view.button, view.enabled), ("หยุด", true));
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

    /// The three ways in which restarting the driver can fail.
    fn keeps_old_sizes() -> FitError {
        FitError::from_exit_code(6 << 16 | 23)
    }

    fn left_disabled() -> FitError {
        FitError::from_exit_code(7 << 16 | 34)
    }

    fn not_restarted() -> FitError {
        FitError::from_exit_code(8 << 16 | 10)
    }

    #[test]
    fn shows_again_after_fitting_unless_that_cannot_work() {
        assert_eq!(after_fit(Ok(()), false), AfterFit::Start(None));
        for error in [
            FitError::Declined,
            FitError::InUse,
            FitError::Full,
            FitError::from_exit_code(5 << 16 | 5),
            // The driver still works.
            keeps_old_sizes(),
        ] {
            let note = Some(error.to_string());
            assert_eq!(after_fit(Err(error), false), AfterFit::Start(note));
        }
        for error in [FitError::NotInstalled, left_disabled(), not_restarted()] {
            let text = error.to_string();
            assert_eq!(after_fit(Err(error), false), AfterFit::Say(text));
        }
    }

    #[test]
    fn a_window_that_was_closed_stays_to_say_that_the_pc_must_restart() {
        for error in [keeps_old_sizes(), left_disabled(), not_restarted()] {
            let text = error.to_string();
            assert!(text.contains("เลือก Restart"), "{text}");
            assert_eq!(after_fit(Err(error), true), AfterFit::Say(text));
        }
        for result in [
            Ok(()),
            Err(FitError::Declined),
            Err(FitError::NotInstalled),
            Err(FitError::InUse),
            Err(FitError::Full),
            Err(FitError::from_exit_code(5 << 16 | 5)),
        ] {
            assert_eq!(after_fit(result, true), AfterFit::Close, "{result:?}");
        }
    }

    fn idle() -> View {
        View {
            status: "พร้อม".into(),
            bars: None,
            fit: None,
            mode: ScreenMode::Mirror,
            can_choose: true,
            button: "เริ่ม",
            enabled: true,
        }
    }

    /// One frame of a window of this width with `rows`, and what was pressed.
    fn show(
        ctx: &egui::Context,
        width: f32,
        events: Vec<egui::Event>,
        rows: &[Row],
        view: impl Fn(&Row) -> View,
    ) -> (egui::FullOutput, Option<(Device, Action)>) {
        // High enough for every row: the real window scrolls.
        let size = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 800.0));
        let input = egui::RawInput {
            screen_rect: Some(size),
            events,
            ..Default::default()
        };
        let mut clicked = None;
        let mut output = ctx.run_ui(input, |ui| clicked = show_rows(ui, rows, &view));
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

    /// The buttons of `view` in a window of this width: place, text and what a press does.
    fn buttons(view: fn() -> View, width: f32) -> Vec<(egui::Rect, String, Option<Action>)> {
        let rows = [row("a", true, None)];
        let context = || {
            let ctx = egui::Context::default();
            theme::apply(&ctx);
            ctx.enable_accesskit();
            ctx
        };
        let (output, _) = show(&context(), width, vec![], &rows, |_| view());
        let nodes = output.platform_output.accesskit_update.unwrap().nodes;
        let mut buttons = Vec::new();
        for (_, node) in nodes {
            let (Some(place), Some(name)) = (node.bounds(), node.label()) else {
                continue;
            };
            if node.role() != egui::accesskit::Role::Button {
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
                let (_, clicked) = show(&ctx, width, vec![event], &rows, |_| view());
                action = action.or(clicked.map(|(_, action)| action));
            }
            buttons.push((place, name.to_string(), action));
        }
        buttons.sort_by(|a, b| a.0.left().total_cmp(&b.0.left()));
        buttons
    }

    const LONG: &str = "เพิ่มขนาดจอแล้ว แต่ไดรเวอร์จอเสมือนเริ่มใหม่ไม่สำเร็จ และตอนนี้ถูกปิดอยู่ \
        (รหัส 7-34) รีสตาร์ตคอม (เลือก Restart ไม่ใช่ปิดแล้วเปิด) แล้วกด \"เริ่ม\" อีกครั้ง \
        ระหว่างนี้ใช้แบบแสดงซ้ำได้";

    #[test]
    fn long_texts_leave_every_button_in_the_window() {
        let idle = || View {
            status: LONG.into(),
            ..idle()
        };
        let unfitted = || View {
            status: LONG.into(),
            bars: Some(LONG.into()),
            fit: Some((1528, 720, 60)),
            can_choose: false,
            button: "หยุด",
            ..self::idle()
        };
        // The narrowest window and the first one, without their margins.
        for width in [640.0, 720.0].map(|w| w - 2.0 * f32::from(MARGIN)) {
            for (view, expected) in [
                (
                    idle as fn() -> View,
                    vec![
                        // It is chosen already.
                        ("แสดงซ้ำ", None),
                        ("จอเสริม", Some(Action::Choose(ScreenMode::Extend))),
                        ("จอหลัก", Some(Action::Choose(ScreenMode::Main))),
                        ("เริ่ม", Some(Action::StartOrStop)),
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
                let buttons = buttons(view, width);
                for (i, (place, name, _)) in buttons.iter().enumerate() {
                    let inside = place.left() >= 0.0 && place.right() <= width;
                    assert!(inside, "{name} at {place:?}");
                    let next = buttons.get(i + 1);
                    assert!(next.is_none_or(|n| place.right() <= n.0.left()), "{name}");
                }
                let found: Vec<_> = buttons
                    .into_iter()
                    .map(|(_, name, action)| (name, action))
                    .collect();
                let expected: Vec<_> = expected
                    .into_iter()
                    .map(|(name, action)| (name.to_string(), action))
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

    /// Presses the mouse button on the first row while `pressed` are listed, and lets go
    /// while `released` are. Returns the device that this starts.
    fn click(pressed: &[Row], released: &[Row]) -> Option<Device> {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        // Where the first button is in a window of this size.
        let pos = egui::pos2(550.0, 16.0);
        let mut clicked = None;
        for (rows, event) in [
            (pressed, egui::Event::PointerMoved(pos)),
            (pressed, press(pos, true)),
            (released, press(pos, false)),
        ] {
            (_, clicked) = show(&ctx, 600.0, vec![event], rows, |_| idle());
        }
        let (device, action) = clicked?;
        assert_eq!(action, Action::StartOrStop);
        Some(device)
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
        assert_eq!(roster.rows(&[]), []);
    }
}
