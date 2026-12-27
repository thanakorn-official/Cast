//! The control window: the devices on USB, and a button to show the screen on one.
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
use castnoah_host::fit::{self, FitError, Remedy};
use castnoah_host::platform_tools;
use castnoah_host::ports::{Door, is_listened_on};
use castnoah_host::say;
use castnoah_host::session::{ScreenMode, Session, SessionState, apk_dir};
use castnoah_host::settings::Settings;
use castnoah_host::stats::StatsSnapshot;
use castnoah_host::vdd;
use castnoah_host::words::{Language, Words, language, use_language};
use castnoah_share::wire::Phone;
use eframe::egui::{self, Align, Button, Label, Layout, TextStyle, ViewportCommand, vec2};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{ITaskbarList, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

use crate::alone::{Alone, Step};
use crate::guests::Screens;
use crate::pcs_page::{Others, PCS};
use crate::startup;
use crate::theme::{self, Stone};
use crate::tray::{self, Mood, OPEN_WINDOW, Order, Tray};

const TITLE: &str = "Cast";
/// Between the edge of the window and what is in it.
const MARGIN: i8 = 20;
pub const START: Words = Words("เริ่ม", "Start");
pub const STOP: Words = Words("หยุด", "Stop");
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
const INSTALL_DRIVER: Words = Words("ติดตั้งไดรเวอร์", "Install the driver");
const DEVICES: Words = Words("อุปกรณ์", "Devices");
const SETTINGS: Words = Words("ตั้งค่า", "Settings");
const CLOSE_SETTINGS: Words = Words("ปิดตั้งค่า", "Close settings");
const DISMISS: Words = Words("ปิดข้อความนี้", "Close this message");
const LOOKING: Words = Words("กำลังค้นหาอุปกรณ์…", "Looking for devices…");
const NO_DEVICE: Words = Words("ยังไม่มีอุปกรณ์", "No device yet");
/// What to do, in this order, until a device is listed.
const HOW_TO: [Words; 4] = [
    Words(
        "เสียบมือถือหรือแท็บเล็ต Android เข้าคอมด้วยสาย USB ที่ส่งข้อมูลได้ ไม่ใช่สายชาร์จอย่างเดียว",
        "Plug an Android phone or tablet into the PC with a USB cable that carries data, not only power",
    ),
    Words(
        "ครั้งแรก: บนเครื่องนั้นไปที่ ตั้งค่า > เกี่ยวกับโทรศัพท์ แล้วแตะ หมายเลขบิลด์ 7 ครั้ง",
        "The first time: on that device, open Settings > About phone and tap Build number 7 times",
    ),
    Words(
        "กลับไปที่ ตั้งค่า > ตัวเลือกสำหรับนักพัฒนา แล้วเปิด USB debugging",
        "Go back to Settings > Developer options and turn on USB debugging",
    ),
    Words(
        "กดอนุญาตบนหน้าจอเครื่องนั้น แล้วชื่อเครื่องจะขึ้นตรงนี้เอง",
        "Allow it on the device's screen, and the device shows up here by itself",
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
const ONE_EXTENDS: Words = Words(
    "จอเสริมและจอหลักใช้ได้ทีละเครื่อง เลือก \"แสดงซ้ำ\" หรือหยุดอีกเครื่องก่อน",
    "Only one device at a time can be an extra or the main screen. Choose \"Duplicate\", or stop the other one first",
);
const READY: Words = Words("พร้อม", "Ready");
const SHOWING: Words = Words("กำลังแสดง", "Showing");
const CONNECTING: Words = Words("กำลังเชื่อมต่อ…", "Connecting…");
const STOPPING: Words = Words("กำลังหยุด…", "Stopping…");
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
const WHEN_ALONE: Words = Words(
    "แสดงบนอุปกรณ์เองเมื่อคอมไม่มีจอ",
    "Show on a device by itself when the PC has no screen",
);
const ALONE_MEANS: Words = Words(
    "เช่น จอเสียหรือถอดสายจอ และเมื่อเสียบเครื่องที่เลือก \"จอหลัก\" ไว้ ต้องเปิด Cast ไว้ และเครื่องนั้นเคยกดอนุญาตแล้ว",
    "For example when it is broken or unplugged, and whenever a device set to \"Main screen\" is plugged in. Cast has to be open, and the device must have allowed this PC before",
);
const ALONE_NEEDS: Words = Words(
    "ยังใช้ไม่ได้ ต้องติดตั้งไดรเวอร์จอเสมือนของ Parsec ก่อน",
    "Not possible yet: the Parsec display driver has to be installed first",
);
const KEEP_RUNNING: Words = Words(
    "ปิดหน้าต่างแล้วยังทำงานต่อ",
    "Keep running when the window is closed",
);
const KEEP_MEANS: Words = Words(
    "อยู่ที่ไอคอนข้างนาฬิกา คลิกขวาที่ไอคอนเพื่อออก",
    "At the icon beside the clock. Right-click it to quit",
);
const STARTUP: Words = Words("เปิด Cast เองเมื่อเข้า Windows", "Start with Windows");
const STARTUP_MEANS: Words = Words(
    "คอมเครื่องอื่นจึงเชื่อมมาได้เสมอเมื่อเครื่องนี้เปิดอยู่",
    "So that other PCs can connect whenever this one is on",
);
const NO_SCREEN: Words = Words(
    "คอมไม่มีจอ จึงไม่มีภาพให้แสดงซ้ำ ติดตั้งไดรเวอร์จอเสมือนของ Parsec ใน Cast ที่คอมก่อน แล้วรีสตาร์ต",
    "The PC has no screen, so there is nothing to duplicate. Install the Parsec display driver from Cast on the PC first, then restart it",
);
const LANGUAGE: Words = Words("ภาษา", "Language");
const ZOOM: Words = Words(
    "ขยายหรือย่อทั้งหน้าต่างได้ด้วย Ctrl และ + หรือ - กลับเท่าเดิมด้วย Ctrl และ 0",
    "Ctrl and + or - make everything larger or smaller, Ctrl and 0 puts it back",
);
const NOT_SAVED: Words = Words("บันทึกการตั้งค่าไม่ได้", "The setting could not be saved");
/// What the installer also puts beside the program.
const LICENCES: &str = include_str!("../../../installer/THIRD-PARTY-LICENSES.txt");
const WINDOW: egui::Vec2 = vec2(720.0, 420.0);
/// The width of the card beside the clock, and its height at most.
const CARD: egui::Vec2 = vec2(660.0, 460.0);
/// The click on the icon that takes the focus from the card also arrives as a click.
const SAME_CLICK: Duration = Duration::from_millis(350);
const FIT: Words = Words("ปรับให้พอดีจอ", "Fit to the screen");
const FITTING: Words = Words(
    "กำลังปรับขนาดจอ ถ้า Windows ถามว่าจะอนุญาตหรือไม่ ให้กด \"ใช่\" ภาพจะหายไปครู่เดียวแล้วกลับมาเอง",
    "Changing the screen size. If Windows asks for permission, press \"Yes\". The picture goes away for a moment and comes back",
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
const BY_ITSELF: Words = Words(
    "ครั้งต่อไปที่เสียบเครื่องนี้ จะเริ่มเอง ปิดได้ในตั้งค่า",
    "The next time you plug it in, this starts by itself. You can turn that off in Settings",
);

fn mode_words(mode: ScreenMode) -> (Words, Words) {
    let [(_, name, means), others @ ..] = MODES;
    let found = others.into_iter().find(|(other, ..)| *other == mode);
    found.map_or((name, means), |(_, name, means)| (name, means))
}

/// Opens the window, and returns when it has closed.
/// `quiet`: only the icon beside the clock, if there can be one.
pub fn run(quiet: bool) -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_icon(theme::icon().unwrap_or_default())
        .with_inner_size(WINDOW)
        .with_min_inner_size([360.0, 240.0]);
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

/// What the line beside a device says.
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

/// `status_text` for a session that is streaming, with what has been measured.
fn streaming_text(stats: StatsSnapshot) -> String {
    let mut text = String::from(SHOWING);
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
    /// The device shows the screen right now.
    live: bool,
    /// About black bars, below the status.
    bars: Option<String>,
    /// The size that the button below that adds. Without one, there is no button.
    fit: Option<fit::Size>,
    mode: ScreenMode,
    can_choose: bool,
    /// What the main button says, and whether it can be pressed.
    button: Words,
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
            Some(note.map_or_else(|| text.into(), String::from))
        }
        None => note
            .filter(|_| *state == SessionState::Connecting)
            .map(String::from),
    };
    View {
        status,
        live: *state == SessionState::Streaming,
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
        live: false,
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

/// `adb` writes the spaces of a name as underscores. It gives a device whose name it does not know yet its
/// serial number.
fn readable(device: &Device) -> String {
    if device.model == device.serial {
        let serial = &device.serial;
        return say!("อุปกรณ์ใหม่ ({serial})", "New device ({serial})");
    }
    device.model.replace('_', " ")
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Devices,
    /// The other PCs.
    Pcs,
    Settings,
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
                // The figures change all the time.
                status: if view.live {
                    SHOWING.into()
                } else {
                    view.status
                },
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
            self.page = Page::Devices;
        } else if escape && matches!(self.shape, Shape::Card { .. }) {
            self.hide(ctx);
        }
        let zoom = ctx.zoom_factor();
        let is_known = zoom == self.settings.zoom();
        if !is_known && self.zoomed {
            let saved = self.settings.set_zoom(zoom);
            self.saved(saved);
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
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(vec2(360.0, 120.0)));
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

    /// What the page is, and the way to the other one.
    fn show_top(&mut self, ui: &mut egui::Ui) {
        let is_card = self.shape != Shape::Window;
        ui.horizontal(|ui| {
            if is_card {
                theme::title(ui, TITLE);
            } else {
                for (page, name) in [(Page::Devices, DEVICES), (Page::Pcs, PCS)] {
                    let button = Button::new(name.get()).selected(self.page == page);
                    if ui.add(button.min_size(vec2(0.0, theme::BUTTON))).clicked() {
                        self.page = page;
                    }
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if is_card && ui.button(OPEN_WINDOW.get()).clicked() {
                    self.open_window(ui.ctx());
                } else if !is_card && ui.button(SETTINGS.get()).clicked() {
                    self.page = Page::Settings;
                }
            });
        });
        ui.add_space(10.0);
        self.others.show_lookers(ui);
    }

    /// The other PCs.
    fn show_pcs(&mut self, ui: &mut egui::Ui) {
        self.show_top(ui);
        self.show_trouble(ui);
        self.others.show(ui);
        if self.others.is_on() && !self.starts_itself {
            ui.add_space(8.0);
            self.show_startup(ui, Some(STARTUP_MEANS));
        }
    }

    fn show_startup(&mut self, ui: &mut egui::Ui, below: Option<Words>) {
        let mut on = self.starts_itself;
        if theme::switch(ui, &mut on, STARTUP.get(), below.map(Words::get)) {
            let set = startup::set(on);
            self.saved(set.map_err(std::io::Error::from));
            self.starts_itself = startup::is_on();
        }
    }

    fn show_settings(&mut self, ui: &mut egui::Ui, rows: &[Row]) {
        ui.horizontal(|ui| {
            theme::title(ui, SETTINGS.get());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (place, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(theme::BUTTON), egui::Sense::hover());
                if theme::close(ui, place, CLOSE_SETTINGS.get()).clicked() {
                    self.page = Page::Devices;
                }
            });
        });
        ui.add_space(6.0);
        self.show_trouble(ui);
        ui.horizontal_wrapped(|ui| {
            ui.label(LANGUAGE.get());
            ui.add_space(8.0);
            for (which, name) in [(Language::Thai, "ไทย"), (Language::English, "English")] {
                let is_chosen = which == language();
                let button = Button::new(name).selected(is_chosen);
                if ui.add(button.min_size(vec2(78.0, theme::BUTTON))).clicked() && !is_chosen {
                    use_language(which);
                    let saved = self.settings.set_language(which);
                    self.saved(saved);
                }
            }
        });
        ui.add_space(6.0);
        ui.separator();
        let mut on = self.settings.when_alone();
        let below = alone_text(on, self.pc).get();
        if theme::switch(ui, &mut on, WHEN_ALONE.get(), Some(below)) {
            let saved = self.settings.set_when_alone(on);
            self.saved(saved);
        }
        self.show_driver(ui, rows);
        if self.tray.is_some() {
            let mut on = self.settings.keep_running();
            if theme::switch(ui, &mut on, KEEP_RUNNING.get(), Some(KEEP_MEANS.get())) {
                let saved = self.settings.set_keep_running(on);
                self.saved(saved);
            }
        }
        self.show_startup(ui, None);
        ui.separator();
        theme::hint(ui, ZOOM.get());
        self.show_about(ui);
    }

    fn show_trouble(&mut self, ui: &mut egui::Ui) {
        let Some(text) = &self.trouble else { return };
        if show_message(ui, |ui| theme::problem(ui, text)) {
            self.trouble = None;
        }
        ui.add_space(8.0);
    }

    /// Offers the driver to those who have chosen something that needs it.
    fn show_driver(&mut self, ui: &mut egui::Ui, rows: &[Row]) {
        let is_virtual = |row: &Row| self.settings.mode(&row.device.serial) != ScreenMode::Mirror;
        let for_alone = self.page == Page::Settings && self.settings.when_alone();
        let wanted = for_alone || rows.iter().any(is_virtual);
        let Some(text) = self.setup.text(self.pc.has_driver, wanted) else {
            return;
        };
        let offers = self.setup.offers(self.pc.has_driver);
        ui.add(Label::new(text).wrap());
        ui.add_space(4.0);
        if offers && ui.add(theme::primary(ui, INSTALL_DRIVER.get())).clicked() {
            self.setup = Setup::start(ui.ctx());
        }
        ui.add_space(8.0);
    }

    /// Who made it, and whose work is in it.
    fn show_about(&self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        let name = Words("เกี่ยวกับ Cast", "About Cast");
        ui.collapsing(name.get(), |ui| {
            ui.label(theme::strong(concat!("Cast ", env!("CARGO_PKG_VERSION"))));
            let made = Words(
                "© 2026 Thanakorn Ruenayu เป็นผู้ออกแบบและพัฒนา",
                "© 2026 Thanakorn Ruenayu, who designed and built it",
            );
            ui.label(made.get());
            ui.label("github.com/thanakorn-official");
            let parts = Words(
                "ซอฟต์แวร์ของผู้อื่นที่ใช้ในโปรแกรมนี้",
                "Other people's software in this program",
            );
            ui.collapsing(parts.get(), |ui| {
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
            });
        });
    }

    /// What to say while no device is listed.
    fn show_none(&self, ui: &mut egui::Ui) {
        let text = match self.fetching {
            Some(percent) => say!(
                "กำลังโหลด adb จาก Google ครั้งเดียว ({percent}%) ใช้คุยกับอุปกรณ์ผ่านสาย USB",
                "Getting adb from Google, this once ({percent}%). It talks to devices over USB"
            ),
            None if self.scanned => NO_DEVICE.into(),
            None => LOOKING.into(),
        };
        ui.horizontal_top(|ui| {
            theme::stone(ui, Stone::Outline);
            ui.add_space(2.0);
            ui.vertical(|ui| {
                let top = (theme::BUTTON - ui.text_style_height(&TextStyle::Body)) / 2.0;
                ui.add_space(top);
                ui.add(Label::new(theme::strong(&text)).wrap());
                for (i, step) in HOW_TO.iter().enumerate() {
                    ui.add_space(2.0);
                    ui.horizontal_top(|ui| {
                        ui.label(format!("{}.", i + 1));
                        ui.add(Label::new(step.get()).wrap());
                    });
                }
            });
        });
        ui.add_space(8.0);
    }

    /// Returns what was pressed, and in the row of which device.
    fn show_devices(&mut self, ui: &mut egui::Ui, rows: &[Row]) -> Option<(Device, Action)> {
        self.show_top(ui);
        self.show_trouble(ui);
        if let Some(error) = &self.adb_error {
            theme::problem(ui, error);
            ui.add_space(8.0);
        } else if rows.is_empty() {
            self.show_none(ui);
        }
        let clicked = show_rows(ui, rows, |row| self.view(row));
        if self.active.iter().any(|a| a.how.alone) {
            let why = Words(
                "ไม่พบจอคอม จึงแสดงบนอุปกรณ์ให้เอง ต่อจอกลับมาแล้วจะหยุดเอง",
                "The PC has no screen, so this began by itself. It stops when a screen is back",
            );
            theme::hint(ui, why.get());
        }
        self.show_driver(ui, rows);
        if self.shape != Shape::Window {
            self.others.show_card(ui);
        }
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
            Some(Phase::Fitting { .. }) => (FITTING.into(), Words("กำลังปรับ…", "Fitting…")),
            Some(_) => {
                let text = row.note.clone();
                (text.unwrap_or_else(|| STOPPING.into()), STOPPING)
            }
            None if row.note.is_none() && is_ready && why_not.is_some() => {
                (ONE_EXTENDS.into(), START)
            }
            None => {
                let ended = row.note.clone().map(|n| SessionState::Ended(Some(n)));
                (status_text(&row.device, ended.as_ref()), START)
            }
        };
        let explains = phase.is_none() && is_ready;
        let mut means = String::from(mode_words(mode).1);
        if mode == ScreenMode::Main && self.settings.when_alone() && self.pc.has_driver {
            means += &format!("\n{BY_ITSELF}");
        }
        View {
            status,
            live: false,
            bars: explains.then_some(means),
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
        theme::follow_contrast(ui.ctx());
        let rows = self.rows();
        let mut clicked = None;
        let frame = egui::Frame::central_panel(ui.style()).inner_margin(egui::Margin::same(MARGIN));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let shown = egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| {
                    // The usual text wraps at the edge, and the bar for scrolling lies above it.
                    match self.page {
                        Page::Devices => clicked = self.show_devices(ui, &rows),
                        Page::Pcs => self.show_pcs(ui),
                        Page::Settings => self.show_settings(ui, &rows),
                    }
                    if self.by_keyboard {
                        theme::show_focus(ui);
                    }
                });
            self.height = shown.content_size.y + 2.0 * f32::from(MARGIN);
        });
        if let Shape::Card { icon, .. } = self.shape {
            let there = ui.ctx().content_rect().height();
            if (there - self.card_size(ui.ctx(), icon).y).abs() > 1.0 {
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
            show_row(ui, &readable(&row.device), &view)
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

/// A message with an X. Returns whether that was pressed.
pub fn show_message(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) -> bool {
    const SIDE: f32 = 32.0;
    let shown = ui.horizontal_top(|ui| {
        show_column(ui, ui.available_width() - SIDE - 12.0, add);
    });
    let corner = egui::pos2(
        ui.max_rect().right() - SIDE,
        shown.response.rect.top() + 2.0,
    );
    let place = egui::Rect::from_min_size(corner, egui::Vec2::splat(SIDE));
    theme::close(ui, place, DISMISS.get()).clicked()
}

fn text_width(ui: &egui::Ui, text: &str) -> f32 {
    let font = TextStyle::Body.resolve(ui.style());
    let color = egui::Color32::PLACEHOLDER;
    let laid = ui.painter().layout_no_wrap(text.into(), font, color);
    laid.size().x
}

/// Name with status below, modes and button. In a narrow window the modes get a line of their own. A status
/// that is too long for the space also goes below, over the whole width: Thai has no spaces between words,
/// and a narrow column would break them anywhere.
fn show_row(ui: &mut egui::Ui, name: &str, view: &View) -> Option<Action> {
    const BUTTON: egui::Vec2 = vec2(96.0, theme::BUTTON);
    /// What a name needs beside the buttons.
    const NAME: f32 = 170.0;
    let mut action = None;
    let mut below = false;
    let mut indent = 0.0;
    let gap = ui.spacing().item_spacing.x;
    let padding = 2.0 * ui.spacing().button_padding.x;
    let modes = MODES.map(|(_, name, _)| text_width(ui, name.get()) + padding + gap);
    let modes = modes.iter().sum::<f32>();
    let all = ui.available_width() - theme::BUTTON - gap - BUTTON.x - gap;
    let wide = modes + NAME <= all;
    // From left to right, which is also the way of the keyboard: the name, the modes, the button.
    ui.horizontal_top(|ui| {
        // This layout would put a button's own text at its top.
        let top = (BUTTON.y - ui.text_style_height(&TextStyle::Button)).max(0.0) / 2.0;
        ui.spacing_mut().button_padding.y = top;
        let left = ui.cursor().left();
        theme::stone(ui, view.stone());
        indent = ui.cursor().left() - left;
        // The last one takes up what rounding leaves.
        let width = if wide && view.can_choose {
            all - modes - 1.0
        } else {
            all - 1.0
        };
        let dot = if view.live { 17.0 } else { 0.0 };
        below = text_width(ui, &view.status) + dot > width;
        show_column(ui, width, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.horizontal_wrapped(|ui| {
                ui.add(Label::new(theme::strong(name)).wrap());
                if !view.can_choose {
                    let mode = mode_words(view.mode).0;
                    let mode = egui::RichText::new(mode.get());
                    ui.label(mode.color(theme::colours(ui).ink_2));
                }
            });
            if !below {
                show_status(ui, view);
            }
        });
        if wide
            && view.can_choose
            && let Some(mode) = show_modes(ui, name, view)
        {
            action = Some(Action::Choose(mode));
        }
        let text = view.button.get();
        let button = if view.button == START && view.enabled {
            theme::primary(ui, text)
        } else {
            Button::new(text)
        };
        let button = ui.add_enabled(view.enabled, button.min_size(BUTTON));
        belongs_to(ui, &button, name);
        if button.clicked() {
            action = Some(Action::StartOrStop);
        }
    });
    if !wide && view.can_choose {
        ui.add_space(4.0);
        let modes = ui.horizontal_wrapped(|ui| show_modes(ui, name, view));
        if let Some(mode) = modes.inner {
            action = Some(Action::Choose(mode));
        }
    }
    if below || view.bars.is_some() || view.fit.is_some() {
        ui.horizontal_top(|ui| {
            ui.add_space(if wide { indent } else { 0.0 });
            show_column(ui, ui.available_width(), |ui| {
                if below {
                    show_status(ui, view);
                }
                if let Some(bars) = &view.bars {
                    theme::hint(ui, bars);
                }
                if let Some(size) = view.fit
                    && ui.button(FIT.get()).clicked()
                {
                    action = Some(Action::Fit(size));
                }
            });
        });
    }
    action
}

fn show_status(ui: &mut egui::Ui, view: &View) {
    if !view.live {
        ui.add(Label::new(&view.status).wrap());
        return;
    }
    ui.horizontal(|ui| {
        // Not as high as a line with a button.
        ui.set_height(ui.text_style_height(&TextStyle::Body));
        theme::live_dot(ui);
        ui.label(&view.status).on_hover_text(FIGURES.get());
    });
}

/// For those who hear the window: every row has the same buttons.
pub fn belongs_to(ui: &egui::Ui, button: &egui::Response, name: &str) {
    ui.ctx()
        .accesskit_node_builder(button.id, |node| node.set_description(name));
}

/// The choice of the mode. Returns a new one.
fn show_modes(ui: &mut egui::Ui, name: &str, view: &View) -> Option<ScreenMode> {
    let mut chosen = None;
    for (mode, text, means) in MODES {
        let button = Button::new(text.get()).selected(mode == view.mode);
        let button = ui.add(button.min_size(vec2(0.0, theme::BUTTON)));
        belongs_to(ui, &button, name);
        if button.on_hover_text(means.get()).clicked() && mode != view.mode {
            chosen = Some(mode);
        }
    }
    chosen
}

pub fn show_column(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui)) {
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
    fn waiting_for_the_cable_can_be_stopped() {
        let view = waiting_view(&row("a", false, None), Extend);
        assert_eq!((view.button, view.enabled), (STOP, true));
        assert_eq!((view.mode, view.can_choose), (Extend, false));
        assert_eq!(view.status, UNPLUGGED);
        // Then the user has to do something else.
        let asks = Row {
            device: device("a", DeviceState::Unauthorized),
            ..row("a", true, None)
        };
        let view = waiting_view(&asks, Extend);
        assert_eq!(view.status, UNAUTHORIZED);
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
            live: false,
            bars: None,
            fit: None,
            mode: ScreenMode::Mirror,
            can_choose: true,
            button: START,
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
            button: STOP,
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
    fn a_device_without_a_name_is_called_new() {
        let mut new = device("R5CT", DeviceState::Unauthorized);
        new.model = "R5CT".into();
        assert_eq!(readable(&new), "อุปกรณ์ใหม่ (R5CT)");
        new.model = "Galaxy_Tab_S9".into();
        assert_eq!(readable(&new), "Galaxy Tab S9");
    }

    /// At 200 % the first window is half as wide in points.
    #[test]
    fn a_narrow_window_keeps_every_button() {
        for width in [320.0, 440.0] {
            let found = buttons(idle, width);
            assert_eq!(found.len(), 4, "{width}");
            for (i, (place, name, action)) in found.iter().enumerate() {
                assert!(place.left() >= 0.0 && place.right() <= width, "{name}");
                assert!(place.height() >= 32.0, "{name} is {}", place.height());
                assert!(action.is_some() || *name == "แสดงซ้ำ", "{name}");
                for (other, ..) in &found[i + 1..] {
                    assert!(!place.shrink(0.5).intersects(*other), "{name}");
                }
            }
        }
    }

    #[test]
    fn the_keyboard_goes_from_the_modes_to_the_button() {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let rows = [row("a", true, None)];
        show(&ctx, 680.0, vec![], &rows, |_| idle());
        let mut places = Vec::new();
        for _ in 0..4 {
            let tab = |pressed| egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            show(&ctx, 680.0, vec![tab(true), tab(false)], &rows, |_| idle());
            let focused = ctx.memory(|memory| memory.focused()).unwrap();
            places.push(ctx.read_response(focused).unwrap().rect.left());
        }
        assert!(places.is_sorted_by(|a, b| a < b), "{places:?}");
    }

    #[test]
    fn an_end_without_a_message_leaves_nothing_behind() {
        let mut roster = Roster::default();
        roster.update(vec![]);
        roster.ended(ready("a"), None);
        assert_eq!(roster.rows(&[]), []);
    }
}
