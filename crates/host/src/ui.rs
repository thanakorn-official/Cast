//! The window: what the program knows about the devices on USB, and what follows when something is pressed.
//! How that looks is in `shell.rs` and in the file of each page.
//!
//! Nothing here waits: `adb` runs on its own thread, and so does the end of a session, with
//! what may follow it.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use castnoah_host::adb::{Adb, AdbError, Device, DeviceState};
use castnoah_host::asleep::are_asleep;
use castnoah_host::bell::{Adds, Bell, Call, Notice};
use castnoah_host::care::{Care, Chore, DECK_PORT};
use castnoah_host::displays::has_monitor;
use castnoah_host::driver;
use castnoah_host::fit::{self, FitError};
use castnoah_host::platform_tools;
use castnoah_host::ports::{Door, is_listened_on};
use castnoah_host::say;
use castnoah_host::session::{ScreenMode, Session, SessionState, apk_dir};
use castnoah_host::settings::Settings;
use castnoah_host::vdd;
use castnoah_host::words::{Words, use_language};
use castnoah_share::wire::Phone;
use eframe::egui::{self, ViewportCommand, vec2};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{ITaskbarList, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

use crate::alone::{Alone, Step};
use crate::devices_page::{
    Action, Devices, Driver, FITTING, FITTING_NOW, Finds, ONE_EXTENDS, Press, START, STOP,
    STOPPING, View, mode_words, readable, running_view, status_text, waiting_view,
};
use crate::guests::Screens;
use crate::parts::{self, Tone};
use crate::pcs_page::Others;
use crate::settings_page;
use crate::shell::{self, Page, TITLE};
use crate::startup;
use crate::theme::{self, Dress, Text};
use crate::tray::{self, Mood, Order, Tray};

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
pub const DISMISS: Words = Words("ปิดข้อความนี้", "Close this message");
pub const ALONE_MEANS: Words = Words(
    "เช่น จอเสียหรือถอดสายจอ และเมื่อเสียบเครื่องที่เลือก \"จอหลัก\" ไว้ ต้องเปิด Cast ไว้ และเครื่องนั้นเคยกดอนุญาตแล้ว",
    "For example when it is broken or unplugged, and whenever a device set to \"Main screen\" is plugged in. Cast has to be open, and the device must have allowed this PC before",
);
const ALONE_NEEDS: Words = Words(
    "ยังใช้ไม่ได้ ต้องติดตั้งไดรเวอร์จอเสมือนของ Parsec ก่อน",
    "Not possible yet: the Parsec display driver has to be installed first",
);
const NO_SCREEN: Words = Words(
    "คอมไม่มีจอ จึงไม่มีภาพให้แสดงซ้ำ ติดตั้งไดรเวอร์จอเสมือนของ Parsec ใน Cast ที่คอมก่อน แล้วรีสตาร์ต",
    "The PC has no screen, so there is nothing to duplicate. Install the Parsec display driver from Cast on the PC first, then restart it",
);
const NOT_SAVED: Words = Words("บันทึกการตั้งค่าไม่ได้", "The setting could not be saved");
const WINDOW: egui::Vec2 = vec2(780.0, 560.0);
const LEAST: egui::Vec2 = vec2(360.0, 240.0);
/// The width of the card beside the clock, and its height at most.
const CARD: egui::Vec2 = vec2(420.0, 620.0);
/// The click on the icon that takes the focus from the card also arrives as a click.
const SAME_CLICK: Duration = Duration::from_millis(350);
const BY_ITSELF: Words = Words(
    "ครั้งต่อไปที่เสียบเครื่องนี้ จะเริ่มเอง ปิดได้ในตั้งค่า",
    "The next time you plug it in, this starts by itself. You can turn that off in Settings",
);

/// Opens the window, and returns when it has closed.
/// `quiet`: only the icon beside the clock, if there can be one.
pub fn run(quiet: bool) -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_icon(theme::icon().unwrap_or_default())
        .with_inner_size(WINDOW)
        .with_min_inner_size(LEAST);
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
pub fn find_window() -> Option<HWND> {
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

/// What is said below the switch for a PC without a monitor.
fn alone_text(on: bool, pc: Pc) -> Words {
    if on && !pc.has_driver {
        ALONE_NEEDS
    } else {
        ALONE_MEANS
    }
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
            } => say!(
                "กำลังโหลดไดรเวอร์จากเว็บของ Parsec ({percent}%)",
                "Downloading the driver from Parsec ({percent}%)"
            ),
            Setup::Running { .. } => {
                Words(
                    "ตัวติดตั้งของ Parsec เปิดอยู่ กด \"ใช่\" เมื่อ Windows ถาม แล้วทำตามขั้นตอนในหน้าต่างนั้น",
                    "Parsec's installer is open. Press \"Yes\" when Windows asks, then follow the steps in that window",
                )
                .into()
            }
            Setup::Installed if has_driver => {
                Words(
                    "ติดตั้งไดรเวอร์แล้ว รีสตาร์ตคอมก่อนใช้ครั้งแรก (เลือก Restart ไม่ใช่ปิดแล้วเปิด)",
                    "The driver is installed. Restart the PC before you use it the first time (choose Restart, not off and on)",
                )
                .into()
            }
            _ if has_driver => return None,
            Setup::Failed(e) => e.clone(),
            _ if wanted => {
                Words(
                    "จอเสริมและจอหลักต้องใช้ไดรเวอร์จอเสมือนของ Parsec (0.5 MB) โหลดจากเว็บของ Parsec ให้ได้เลย",
                    "An extra or a main screen needs Parsec's display driver (0.5 MB). Cast can get it from Parsec's site",
                )
                .into()
            }
            _ => return None,
        })
    }

    fn offers(&self, has_driver: bool) -> bool {
        !has_driver && !matches!(self, Setup::Running { .. })
    }

    /// What a page shows of it.
    fn shown(&self, has_driver: bool, wanted: bool) -> Option<Driver> {
        let text = self.text(has_driver, wanted)?;
        let (tone, percent) = match self {
            Setup::Running {
                step: driver::Step::Downloading(percent),
                ..
            } => (Tone::Busy, Some(*percent)),
            Setup::Running { .. } => (Tone::Busy, None),
            Setup::Failed(_) => (Tone::Danger, None),
            // It has to be restarted once.
            Setup::Installed if has_driver => (Tone::Warns, None),
            Setup::Installed | Setup::Idle => (Tone::Quiet, None),
        };
        Some(Driver {
            tone,
            text,
            percent,
            offers: self.offers(has_driver),
        })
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

    /// For a device that the user begins on. `adds_display` is whether there is a virtual display already,
    /// which can be mirrored.
    fn chosen(mode: ScreenMode, pc: Pc, adds_display: bool) -> How {
        if mode == ScreenMode::Mirror && pc.shows_nothing(adds_display) && pc.has_driver {
            return How::ALONE;
        }
        How { mode, alone: false }
    }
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

/// What a device is told on the screen where its user can begin. `others` are the other devices that
/// have a session.
fn notice(
    mode: ScreenMode,
    has_driver: bool,
    others: &[(&str, ScreenMode)],
    taken: u64,
    note: Option<&str>,
) -> Notice {
    Notice {
        pc: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into()),
        adds: if !has_driver {
            Adds::NoDriver
        } else if others.iter().any(|(_, mode)| mode.adds_display()) {
            Adds::Busy
        } else {
            Adds::Yes
        },
        mode,
        taken,
        note: note.unwrap_or_default().into(),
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
                    Scan::Failed(say!(
                        "คอมนี้ยังไม่มี adb ซึ่งใช้คุยกับอุปกรณ์ และโหลดจาก Google ไม่ได้ จะลองใหม่เอง ({e})",
                        "This PC has no adb, which talks to the devices, and it could not be downloaded from Google. Cast will try again by itself ({e})"
                    ))
                }
                Err(e) => Scan::Failed(say!(
                    "คุยกับอุปกรณ์ไม่ได้ จะลองใหม่เอง ถ้ายังขึ้นอยู่ ให้ถอดสายแล้วเสียบใหม่ หรือปิดแล้วเปิด Cast ({e})",
                    "Cast cannot talk to the devices and will try again by itself. If this stays, plug the cable in again, or close and reopen Cast ({e})"
                )),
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

    fn shows_nothing(self, adds_display: bool) -> bool {
        self.monitor == Some(false) && !adds_display
    }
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

/// The largest window that leaves some of `work` free around it, in points.
fn room(work: RECT, scale: f32) -> egui::Vec2 {
    let size = vec2(
        (work.right - work.left) as f32,
        (work.bottom - work.top) as f32,
    );
    // The title bar comes on top of that.
    size / scale - vec2(24.0, 56.0)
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
    page: Page,
    /// Where the settings were opened from.
    back: Page,
    /// What the frame of the window looks like now.
    dress: Option<Dress>,
    /// The user goes from one thing to the next with the keyboard, not with the mouse.
    by_keyboard: bool,
    /// Whether the zoom from the settings has been taken over.
    zoomed: bool,
    /// What could not be done in the window itself.
    trouble: Option<String>,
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
    others: Others,
    pc: Pc,
    setup: Setup,
    alone: Alone,
    /// Asks the devices whether their user wants to begin.
    bell: Bell,
    /// The last call that each device made, and whether what it began still runs.
    calls: HashMap<String, (u64, bool)>,
    /// Calls that wait until the last session on their device has ended.
    pending: Vec<Call>,
    /// The devices whose user has closed the app. They know why it ended.
    closed: Vec<String>,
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
        use_language(settings.language());
        ctx.set_zoom_factor(settings.zoom());
        App {
            tray,
            clicks,
            said: Default::default(),
            shape: if is_hidden {
                Shape::Hidden
            } else {
                Shape::Window
            },
            page: Page::Devices,
            back: Page::Devices,
            dress: None,
            by_keyboard: false,
            zoomed: false,
            trouble: None,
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
            others: Others::start(local_folder(), ctx),
            pc: Pc::UNKNOWN,
            setup: Setup::default(),
            alone: Alone::default(),
            bell: Bell::start({
                let ctx = ctx.clone();
                move || ctx.request_repaint()
            }),
            calls: HashMap::new(),
            pending: Vec::new(),
            closed: Vec::new(),
            last: None,
            closing: false,
        }
    }

    /// `mode` is the one to start with.
    fn why_not(&self, serial: &str, mode: ScreenMode) -> Option<WhyNot> {
        why_not(serial, mode, &self.running(""))
    }

    /// Who has a session, but for `serial`. A PC that looks at this one counts as well if it has a display.
    fn running(&self, serial: &str) -> Vec<(&str, ScreenMode)> {
        let devices = self.active.iter().filter(|a| a.device.serial != serial);
        let devices = devices.map(|a| (&*a.device.serial, a.how.mode));
        let guest = self.others.adds_display().then_some(("", ScreenMode::Main));
        devices.chain(guest).collect()
    }

    fn adds_display(&self) -> bool {
        self.running("").iter().any(|(_, mode)| mode.adds_display())
    }

    /// As the user has chosen.
    fn chosen(&self, serial: &str) -> How {
        How::chosen(self.settings.mode(serial), self.pc, self.adds_display())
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
        if how.mode == ScreenMode::Mirror && self.pc.shows_nothing(self.adds_display()) {
            self.roster.ended(device, Some(NO_SCREEN.into()));
            return;
        }
        match Adb::locate() {
            Ok(adb) => {
                self.roster.started(&device.serial);
                self.closed.retain(|serial| *serial != device.serial);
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
                let saved = self.settings.set_mode(serial, mode);
                self.saved(saved);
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
                        self.report_back(serial, note.is_some() && !was_closed);
                        self.roster.ended(device, note);
                    }
                    if was_closed {
                        self.closed.push(serial.into());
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

    /// Begins on the devices whose user has pressed the button there, and tells the others how
    /// things are.
    fn answer_calls(&mut self, ctx: &egui::Context) {
        while let Some(call) = self.bell.call() {
            self.pending.retain(|other| other.serial != call.serial);
            self.pending.push(call);
        }
        for call in std::mem::take(&mut self.pending) {
            // Its user has left the picture without ending it, and begins anew.
            if self.active(&call.serial).is_some() {
                self.stop(&call.serial, ctx);
                self.pending.push(call);
                continue;
            }
            let listed = self.roster.listed.iter();
            let device = listed.into_iter().find(|d| d.serial == call.serial);
            let Some(device) = device.cloned() else {
                continue;
            };
            // It may show that the last attempt failed, and wait to be plugged in again.
            self.waiting.retain(|r| r.device.serial != call.serial);
            let saved = self.settings.set_mode(&call.serial, call.mode);
            self.saved(saved);
            let how = self.chosen(&call.serial);
            self.start(device, how, None);
            let began = self.active(&call.serial).is_some();
            self.calls.insert(call.serial, (call.id, began));
        }
        let mut asked = Vec::new();
        for device in &self.roster.listed {
            let serial = &device.serial;
            let is_waiting = self.waiting.iter().any(|r| r.device.serial == *serial);
            let is_called = self.pending.iter().any(|call| call.serial == *serial);
            // While something else covers the picture, that can be the screen with the button.
            let is_covered = |active: &Active| match &active.phase {
                Phase::Running { session, .. } => session.state() == SessionState::Paused,
                _ => false,
            };
            let active = self.active(serial);
            if self.closing
                || device.state != DeviceState::Ready
                || is_waiting
                || is_called
                || active.is_some_and(|active| !is_covered(active))
            {
                continue;
            }
            let note = self
                .roster
                .notes
                .iter()
                .find(|n| n.device.serial == *serial);
            let taken = self.calls.get(serial).map_or(0, |(id, _)| *id);
            let others = self.running(serial);
            let mode = self.settings.mode(serial);
            let note = note.filter(|_| !self.closed.contains(serial));
            let note = note.map(|n| &*n.text);
            asked.push((
                serial.clone(),
                notice(mode, self.pc.has_driver, &others, taken, note),
            ));
        }
        self.bell.ask(asked);
    }

    /// If what the user began on the device has failed, says so there: the app was closed.
    fn report_back(&mut self, serial: &str, failed: bool) {
        let Some((_, runs)) = self.calls.get_mut(serial) else {
            return;
        };
        if std::mem::take(runs) && failed {
            let serial = serial.to_owned();
            thread::spawn(move || {
                let opened = Adb::locate().and_then(|adb| adb.open_home(&serial));
                if let Err(e) = opened {
                    eprintln!("{serial}: {e}");
                }
            });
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
        let is_showing = !self.active.is_empty() || self.others.adds_display();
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

    /// Does for the other PCs what they may ask for, and tells them which devices there are here.
    fn watch_others(&mut self, ctx: &egui::Context) {
        let devices = self.active.iter().any(|a| a.how.mode.adds_display());
        let screens = Screens {
            monitor: self.pc.monitor,
            has_driver: self.pc.has_driver,
            adds_display: devices,
        };
        for (serial, start) in self.others.watch(screens, ctx) {
            let runs = self.active(&serial).is_some()
                || self.waiting.iter().any(|r| r.device.serial == serial);
            let device = self.rows().into_iter().map(|row| row.device);
            let device = device.into_iter().find(|d| d.serial == serial);
            if let Some(device) = device.filter(|_| runs != start) {
                self.act(device, Action::StartOrStop, ctx);
            }
        }
        let phones = self.rows().into_iter().map(|row| {
            let view = self.view(&row);
            let runs = view.button == STOP;
            Phone {
                serial: row.device.serial.clone(),
                name: readable(&row.device),
                status: view.status,
                runs,
                ready: view.enabled,
            }
        });
        self.others.show_phones(phones.collect());
    }

    fn rows(&self) -> Vec<Row> {
        let active = self.active.iter().map(|a| &a.device);
        let waiting = self.waiting.iter().map(|resume| &resume.device);
        self.roster.rows(&active.chain(waiting).collect::<Vec<_>>())
    }

    /// Escape leaves the settings, or the card. Also keeps the zoom, which egui changes by itself.
    fn watch_keys(&mut self, ctx: &egui::Context) {
        let (tab, pointer, escape) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Tab),
                i.pointer.any_pressed(),
                i.key_pressed(egui::Key::Escape),
            )
        });
        self.by_keyboard = tab || self.by_keyboard && !pointer;
        if escape && self.page == Page::Settings {
            self.page = self.back;
        } else if escape && matches!(self.shape, Shape::Card { .. }) {
            self.hide(ctx);
        }
        let zoom = ctx.zoom_factor();
        let is_known = zoom == self.settings.zoom();
        if !is_known && self.zoomed {
            let saved = self.settings.set_zoom(zoom);
            self.saved(saved);
            if self.shape == Shape::Window {
                ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(LEAST));
            }
        }
        self.zoomed |= is_known;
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
            let place = work_area(RECT::default());
            let scale = ctx.pixels_per_point();
            // With everything enlarged, a small screen has no room for the usual size.
            let window = WINDOW.min(room(place, scale));
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(LEAST.min(window)));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(window));
            let middle = |from: i32, to: i32, length: f32| {
                (((from + to) as f32 / scale - length) / 2.0).max(from as f32 / scale)
            };
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(
                middle(place.left, place.right, window.x),
                middle(place.top, place.bottom, window.y),
            )));
        }
        self.shape = Shape::Window;
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn card_size(&self, ctx: &egui::Context, icon: RECT) -> egui::Vec2 {
        let most = CARD.min(room(work_area(icon), ctx.pixels_per_point()));
        vec2(most.x, self.height.clamp(120.0, most.y.max(120.0)))
    }

    /// Puts the card above the icon, as high as what is in it.
    fn place_card(&self, ctx: &egui::Context, icon: RECT) {
        let scale = ctx.pixels_per_point();
        let size = self.card_size(ctx, icon);
        let pixels = ((size.x * scale) as i32, (size.y * scale) as i32);
        let (x, y) = card_place(icon, work_area(icon), pixels, (12.0 * scale) as i32);
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(vec2(LEAST.x, 120.0)));
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
        let place = egui::pos2(x as f32 / scale, y as f32 / scale);
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(place));
    }

    fn open_card(&mut self, ctx: &egui::Context, icon: RECT) {
        self.page = Page::Devices;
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
            .map(|a| readable(&a.device))
            .collect();
        if let Some(lookers) = self.others.lookers() {
            (Mood::Showing, lookers)
        } else if !names.is_empty() {
            (
                Mood::Showing,
                say!("กำลังแสดงบน {}", "Showing on {}", names.join(", ")),
            )
        } else if self.adb_error.is_some() {
            (
                Mood::Problem,
                Words(
                    "Cast: มีปัญหา คลิกเพื่อดู",
                    "Cast: something is wrong, click to see",
                )
                .into(),
            )
        } else {
            (Mood::Quiet, TITLE.into())
        }
    }

    /// Tells the user if a setting will be forgotten.
    fn saved(&mut self, result: std::io::Result<()>) {
        if let Err(e) = result {
            self.trouble = Some(format!("{NOT_SAVED}: {e}"));
        }
    }

    /// What the user has to know before anything else, on every page.
    fn show_first(&mut self, ui: &mut egui::Ui) {
        self.others.show_lookers(ui);
        let Some(text) = &self.trouble else { return };
        let says = |ui: &mut egui::Ui| _ = theme::text(ui, Text::Body, text);
        if parts::note(ui, Tone::Danger, Some(DISMISS.get()), says) {
            self.trouble = None;
        }
        ui.add_space(10.0);
    }

    /// The devices, as the page shows them.
    fn devices<'a>(&'a self, rows: &'a [(Device, View)]) -> Devices<'a> {
        let is_virtual = |(_, view): &(Device, View)| view.mode.adds_display();
        let wanted = rows.iter().any(is_virtual);
        Devices {
            rows,
            finds: match (&self.adb_error, self.fetching) {
                (Some(error), _) => Finds::Failed(error),
                (None, Some(percent)) => Finds::Fetching(percent),
                (None, None) if self.scanned => Finds::Listed,
                (None, None) => Finds::Looking,
            },
            alone: self.active.iter().any(|a| a.how.alone),
            driver: self.setup.shown(self.pc.has_driver, wanted),
        }
    }

    fn settings(&self) -> settings_page::Settings {
        let when_alone = self.settings.when_alone();
        settings_page::Settings {
            when_alone,
            alone_means: alone_text(when_alone, self.pc),
            driver: self.setup.shown(self.pc.has_driver, when_alone),
            keep_running: (self.tray.is_some()).then(|| self.settings.keep_running()),
            starts_itself: self.starts_itself,
        }
    }

    fn set_startup(&mut self, on: bool) {
        let set = startup::set(on);
        self.saved(set.map_err(std::io::Error::from));
        self.starts_itself = startup::is_on();
    }

    fn press(&mut self, press: Press, ctx: &egui::Context) {
        match press {
            Press::Row(device, action) => self.act(device, action, ctx),
            Press::InstallDriver => self.setup = Setup::start(ctx),
        }
    }

    fn press_setting(&mut self, press: settings_page::Press, ctx: &egui::Context) {
        use settings_page::Press;
        let saved = match press {
            Press::Close => {
                self.page = self.back;
                return;
            }
            Press::InstallDriver => {
                self.setup = Setup::start(ctx);
                return;
            }
            Press::Startup(on) => return self.set_startup(on),
            Press::WhenAlone(on) => self.settings.set_when_alone(on),
            Press::KeepRunning(on) => self.settings.set_keep_running(on),
            Press::Language(language) => {
                use_language(language);
                self.settings.set_language(language)
            }
        };
        self.saved(saved);
    }

    fn show_page(&mut self, ui: &mut egui::Ui, rows: &[(Device, View)]) {
        self.show_first(ui);
        match self.page {
            Page::Devices => {
                if let Some(press) = self.devices(rows).show(ui) {
                    self.press(press, ui.ctx());
                }
            }
            Page::Pcs => {
                if let Some(on) = self.others.show(ui, self.starts_itself) {
                    self.set_startup(on);
                }
            }
            Page::Settings => {
                if let Some(press) = self.settings().show(ui) {
                    self.press_setting(press, ui.ctx());
                }
            }
        }
    }

    fn show_window(&mut self, ui: &mut egui::Ui, rows: &[(Device, View)]) {
        let (page, by_keyboard) = (self.page, self.by_keyboard);
        let wanted = shell::show_window(ui, page, by_keyboard, |ui| self.show_page(ui, rows));
        if let Some(wanted) = wanted {
            if wanted == Page::Settings {
                self.back = page;
            }
            self.page = wanted;
            ui.ctx().request_repaint();
        }
    }

    /// Beside the clock: the devices and the PCs that are connected, and what is done most.
    fn show_card(&mut self, ui: &mut egui::Ui, rows: &[(Device, View)], icon: RECT) {
        let (says, _) = self.devices(rows).headline();
        let (is_wanted, height) = shell::show_card(ui, &says, self.by_keyboard, |ui| {
            self.show_first(ui);
            if let Some(press) = self.devices(rows).show_list(ui) {
                self.press(press, ui.ctx());
            }
            self.others.show_card(ui);
        });
        self.height = height;
        let there = ui.ctx().content_rect().height();
        if (there - self.card_size(ui.ctx(), icon).y).abs() > 1.0 {
            self.place_card(ui.ctx(), icon);
        }
        if is_wanted {
            self.open_window(ui.ctx());
        }
    }

    /// The title bar has the colours of the window, also after Windows went from light to dark.
    fn dress(&mut self, ui: &egui::Ui) {
        let dress = Dress::of(ui);
        if self.dress != Some(dress)
            && let Some(window) = find_window()
        {
            dress.put_on(window);
            self.dress = Some(dress);
        }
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
            return waiting_view(&row.device, row.attached, resume.how.mode);
        }
        let why_not = self.why_not(serial, mode);
        let is_ready = row.attached && row.device.state == DeviceState::Ready;
        let (tone, status, button) = match phase {
            Some(Phase::Fitting { .. }) => (Tone::Busy, FITTING.into(), FITTING_NOW),
            Some(_) => match &row.note {
                Some(note) => (Tone::Warns, note.clone(), STOPPING),
                None => (Tone::Busy, STOPPING.into(), STOPPING),
            },
            None if row.note.is_none() && is_ready && why_not.is_some() => {
                (Tone::Warns, ONE_EXTENDS.into(), START)
            }
            None => {
                let ended = row.note.clone().map(|n| SessionState::Ended(Some(n)));
                let is_well = ended.is_none() && is_ready;
                let tone = if is_well { Tone::Quiet } else { Tone::Warns };
                (tone, status_text(&row.device, ended.as_ref()), START)
            }
        };
        let explains = phase.is_none() && is_ready;
        let mut means = String::from(mode_words(mode).1);
        if mode == ScreenMode::Main && self.settings.when_alone() && self.pc.has_driver {
            means += &format!("\n{BY_ITSELF}");
        }
        View {
            tone,
            status,
            figures: Vec::new(),
            means: explains.then_some(means),
            bars: None,
            fit: None,
            mode,
            can_choose: phase.is_none(),
            needs_driver: mode.adds_display() && !self.pc.has_driver,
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
        self.watch_keys(ctx);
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
            self.others.end(ctx);
            if !self.active.is_empty() || !self.others.is_over() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
            self.waiting.clear();
            for active in std::mem::take(&mut self.active) {
                self.active.push(active.end(ctx));
            }
        }
        self.answer_calls(ctx);
        self.resume();
        self.watch_monitor(ctx);
        self.watch_others(ctx);
        if self.closing && self.active.is_empty() && self.others.is_over() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.others.close();
        if let Some(tray) = self.tray {
            tray.remove();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        theme::follow_windows(ui.ctx());
        self.dress(ui);
        let rows: Vec<_> = (self.rows().into_iter())
            .map(|row| {
                let view = self.view(&row);
                (row.device, view)
            })
            .collect();
        match self.shape {
            Shape::Card { icon, .. } => self.show_card(ui, &rows, icon),
            Shape::Window | Shape::Hidden => self.show_window(ui, &rows),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices_page::tests::{device, ready};
    use ScreenMode::{Extend, Mirror};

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

    #[test]
    fn tells_a_device_what_can_begin_there() {
        use ScreenMode::*;
        let adds = |has_driver, running: &[(&str, ScreenMode)]| {
            notice(Extend, has_driver, running, 0, None).adds
        };
        assert_eq!(adds(true, &[]), Adds::Yes);
        assert_eq!(adds(true, &[("a", Mirror)]), Adds::Yes);
        assert_eq!(adds(true, &[("a", Mirror), ("b", Main)]), Adds::Busy);
        assert_eq!(adds(false, &[("b", Extend)]), Adds::NoDriver);
        let told = notice(Main, true, &[], 7, Some("สายหลุด"));
        assert_eq!((told.mode, told.taken, &*told.note), (Main, 7, "สายหลุด"));
    }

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
        assert_eq!(alone_text(false, pc(false)), ALONE_MEANS);
        assert_eq!(alone_text(true, pc(true)), ALONE_MEANS);
        assert_eq!(alone_text(true, pc(false)), ALONE_NEEDS);
    }

    /// Nothing is there to be mirrored then, and the device would stay dark.
    #[test]
    fn mirroring_without_a_monitor_becomes_the_main_display() {
        let pc = |monitor, has_driver| Pc {
            monitor,
            has_driver,
        };
        let how = |mode, pc, adds| How::chosen(mode, pc, adds);
        assert_eq!(how(Mirror, pc(Some(false), true), false), How::ALONE);
        for (monitor, has_driver, adds) in [
            (Some(true), true, false),
            (None, true, false),
            // Told that it needs the driver.
            (Some(false), false, false),
            // Another device or PC has a display that can be seen.
            (Some(false), true, true),
        ] {
            assert_eq!(how(Mirror, pc(monitor, has_driver), adds), HOW);
        }
        let extra = how(Extend, pc(Some(false), true), false);
        assert_eq!((extra.mode, extra.alone), (Extend, false));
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

    #[test]
    fn an_end_without_a_message_leaves_nothing_behind() {
        let mut roster = Roster::default();
        roster.update(vec![]);
        roster.ended(ready("a"), None);
        assert_eq!(roster.rows(&[]), []);
    }
}
