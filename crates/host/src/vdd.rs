//! A virtual display from the Parsec Virtual Display Driver, which the user has to install.

use std::fmt;
use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Foundation::{
    ERROR_GEN_FAILURE, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, HANDLE, LUID, WAIT_TIMEOUT,
    WIN32_ERROR,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED;
use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResultEx, OVERLAPPED};
use windows::Win32::System::Threading::*;
use windows::core::{GUID, HSTRING};

use crate::capture;
use crate::displays::{self, Arrangement, Display, Mode, Target, Turn, attached, best_mode};
use crate::patience::Patience;
use crate::say;
use crate::words::Words;

const INTERFACE: GUID = GUID::from_u128(0x00b41627_04c4_429e_a26e_0265cf50c8fa);
const HARDWARE_ID: &str = r"Root\Parsec\VDA";
pub(crate) const MONITOR_ID: &str = "PSCCDD0";

/// The `Target::id` of the driver's display number 0. The others follow in order.
const FIRST_TARGET: u32 = 256;

const ADD: u32 = 0x0022_e004;
const REMOVE: u32 = 0x0022_a008;
const PING: u32 = 0x0022_a00c;
const CHOOSE_GPU: u32 = 0x0022_a014;

/// The driver wants a ping every 100 ms, and removes its displays when none come. A wait
/// can take 16 ms longer than asked for, and a ping up to 70 ms.
const PING_INTERVAL: Duration = Duration::from_millis(50);
const PING_TIMEOUT: Duration = Duration::from_secs(2);
/// The driver adds or removes one display every 3 s, and a request may wait for its turn.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(6);
const ADD_TIMEOUT: Duration = Duration::from_secs(8);
/// How long dropping waits. Right after adding, a removal takes a little over 3 s.
const REMOVE_TIMEOUT: Duration = Duration::from_secs(4);
/// For Windows to follow, or for the driver to notice that the pings have stopped.
const GONE_TIMEOUT: Duration = Duration::from_secs(5);
/// For Windows to stop using a display. That took up to 1 s.
const OFF_TIMEOUT: Duration = Duration::from_secs(2);
const FIT_TIMEOUT: Duration = Duration::from_secs(3);
/// For Windows to show the desktop on nothing else.
const SOLE_TIMEOUT: Duration = Duration::from_secs(4);
const SOLE_INTERVAL: Duration = Duration::from_millis(300);
/// How long Windows' lists may disagree about a display that is still connected. While the
/// mode of ours changed, that was up to 0.76 s. Longer means that it was switched off.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the driver can take to remove a display that gets no pings.
const UNUSED_TIMEOUT: Duration = Duration::from_millis(3500);
/// For Direct3D to learn of a change to the displays, such as the end of the last one.
const GPU_TIMEOUT: Duration = Duration::from_secs(1);
/// Between attempts to extend the desktop, which can fail while Windows is still busy.
const EXTEND_INTERVAL: Duration = Duration::from_secs(1);
const CHECK_INTERVAL: Duration = Duration::from_millis(20);
/// For each step of restarting the driver. Programs may still have to close it, such as this
/// one after its last display.
const RESTART_TIMEOUT: Duration = Duration::from_secs(8);
/// Between attempts at such a step. Each one asks the whole system.
const RESTART_INTERVAL: Duration = Duration::from_millis(400);

pub(crate) const GONE: Words = Words(
    "จอเสริมหายไป (ถูกปิดใน Windows หรือไดรเวอร์เอาออก) กด \"เริ่ม\" อีกครั้ง",
    "The extra screen is gone (switched off in Windows, or removed by the driver). Press \"Start\" again",
);
const NOT_EXTENDED: Words = Words(
    "Windows ไม่ยอมขยายหน้าจอไปที่จอเสริม ถ้าล็อกหน้าจออยู่ให้ปลดล็อก แล้วกด \"เริ่ม\" อีกครั้ง",
    "Windows did not extend the desktop to the extra screen. If the PC is locked, unlock it, then press \"Start\" again",
);
const NOT_ALL_ON: Words = Words(
    "จอจริงบางจอปิดอยู่หรือแสดงภาพซ้ำกัน กด Win+P แล้วเลือก \"ขยาย\" จากนั้นกด \"เริ่ม\" อีกครั้ง",
    "Some of the PC's screens are off or show the same picture. Press Win+P, choose \"Extend\", then press \"Start\" again",
);
const NOT_SOLE: Words = Words(
    "Windows ไม่ยอมให้อุปกรณ์เป็นจอเดียวของคอม กด \"เริ่ม\" อีกครั้ง หรือใช้แบบจอเสริมแทน",
    "Windows did not let the device be the PC's only screen. Press \"Start\" again, or use it as an extra screen instead",
);
const NOT_FITTED: Words = Words(
    "ตั้งขนาดจอเสริมไม่ได้ กด \"เริ่ม\" อีกครั้ง",
    "The size of the extra screen could not be set. Press \"Start\" again",
);

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum VddError {
    NotInstalled,
    NotWorking(String),
}

impl fmt::Display for VddError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            VddError::NotInstalled => Words(
                "จอเสริมต้องใช้ไดรเวอร์ Parsec Virtual Display Driver กด \"ติดตั้งไดรเวอร์\" ในหน้าต่าง Cast",
                "An extra screen needs the Parsec Virtual Display Driver. Press \"Install the driver\" in Cast's window",
            )
            .fmt(f),
            VddError::NotWorking(reason) => f.write_str(&say!(
                "ไดรเวอร์จอเสมือน Parsec ไม่ทำงาน ({reason}) \
                รีสตาร์ตคอม (เลือก Restart ไม่ใช่ปิดแล้วเปิด) แล้วลองอีกครั้ง \
                ถ้ายังไม่ได้ให้ติดตั้งไดรเวอร์ใหม่ หรือใช้แบบแสดงซ้ำจอหลักแทน",
                "The Parsec display driver does not work ({reason}). \
                Restart the PC (choose Restart, not off and on) and try again. \
                If that does not help, install the driver again, or duplicate the main screen instead"
            )),
        }
    }
}

impl std::error::Error for VddError {}

fn not_working(reason: impl fmt::Display) -> VddError {
    VddError::NotWorking(reason.to_string())
}

/// A display of our own beside the real ones, until this is dropped or the program ends.
pub struct VirtualDisplay {
    driver: Arc<Driver>,
    /// The driver's number for it.
    index: u32,
    /// The driver's displays from before, except those that went away since.
    others: Vec<Target>,
    /// `None` until Windows has noticed it.
    target: Option<Target>,
    /// The displays from before, if this is to be the only one. They come back at the end.
    before: Option<Arrangement>,
    ping: Ping,
    /// For every wait except those for the driver's answers, which are needed to remove the
    /// display.
    patience: Patience,
}

/// Whether a display is still there.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Presence {
    /// As a part of the desktop, like this.
    Shown(Display),
    /// Connected, but not a part of the desktop of its own: the user has switched it off.
    Off,
    /// Not connected any more, or not for long.
    Gone,
}

/// How well a display suits a window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Unfitted {
    pub window: (u32, u32),
    /// How often the device can show another picture in a second.
    pub hz: u32,
    /// There are black bars. Otherwise the display is only slower than the device.
    pub bars: bool,
}

impl VirtualDisplay {
    /// Adds a display and waits until it is part of the desktop.
    pub fn add(patience: &Patience) -> anyhow::Result<VirtualDisplay> {
        Self::add_as(false, patience)
    }

    /// Like `add`. If it is to be the `sole` one, the others are off until this is dropped, or
    /// until Windows notices that this program is gone.
    pub fn add_as(sole: bool, patience: &Patience) -> anyhow::Result<VirtualDisplay> {
        patience.check()?;
        let deadline = Instant::now() + ADD_TIMEOUT;
        let before = sole.then(Arrangement::now).transpose()?;
        // From here on, dropping `display` cleans up after a failure.
        let mut display = Self::connect(deadline, sole, patience)?;
        display.before = before;
        display.join_desktop(deadline)?;
        if sole {
            display.become_sole()?;
        }
        Ok(display)
    }

    fn become_sole(&self) -> anyhow::Result<()> {
        let deadline = Instant::now() + SOLE_TIMEOUT;
        let target = self.target.context(GONE)?;
        loop {
            match displays::make_sole(target) {
                Ok(false) => return Ok(()),
                Err(e) if Instant::now() >= deadline => return Err(e.context(NOT_SOLE)),
                // Looks again, whether or not Windows did it.
                _ => {}
            }
            ensure!(Instant::now() < deadline, NOT_SOLE);
            self.patience.sleep(SOLE_INTERVAL)?;
        }
    }

    /// Windows can bring back a screen that is switched off, for example when its cable makes
    /// it look new. If this is to be the only display, it is after this.
    pub(crate) fn stay_sole(&self) {
        if self.before.is_none() {
            return;
        }
        if let Some(Err(e)) = self.target.map(displays::make_sole) {
            eprintln!("another display stays on: {e:#}");
        }
    }

    /// Has the driver add a display, which Windows may not have noticed yet.
    fn connect(
        deadline: Instant,
        sole: bool,
        patience: &Patience,
    ) -> anyhow::Result<VirtualDisplay> {
        let driver = Arc::new(Driver::open(&INTERFACE, HARDWARE_ID)?);
        // The only display does not depend on how the others are arranged.
        ensure!(
            sole || displays::all_extended_except(MONITOR_ID)?,
            NOT_ALL_ON
        );
        wait_for_unused_displays(patience)?;
        // Capturing and encoding work with any choice, only slower.
        if let Err(e) = choose_primary_gpu(&driver) {
            eprintln!("the virtual display may be on another GPU: {e:#}");
        }
        let others = displays::connected(MONITOR_ID)?;
        patience.check()?;
        Self::connect_beside(others, driver, deadline, patience.clone())
    }

    fn connect_beside(
        mut others: Vec<Target>,
        driver: Arc<Driver>,
        deadline: Instant,
        patience: Patience,
    ) -> anyhow::Result<VirtualDisplay> {
        let ping = Ping::start({
            let driver = driver.clone();
            move || driver.request(PING, &[], PING_TIMEOUT).map(|_| ())
        });
        let index = thread::scope(|scope| {
            let request = scope.spawn(|| driver.change(ADD, &[], deadline));
            // Ours can get the number of one that goes away meanwhile. The driver leaves 3 s
            // between the two, so this sees it go.
            while !request.is_finished() {
                if let Ok(connected) = displays::connected(MONITOR_ID) {
                    others.retain(|target| connected.contains(target));
                }
                thread::sleep(CHECK_INTERVAL);
            }
            request.join().expect("the request does not panic")
        });
        Ok(VirtualDisplay {
            index: index.map_err(not_working)?,
            driver,
            others,
            target: None,
            before: None,
            ping,
            patience,
        })
    }

    /// Windows leaves a new display unused until it is told to extend the desktop.
    fn join_desktop(&mut self, deadline: Instant) -> anyhow::Result<()> {
        let mut next_extend = Instant::now();
        let mut refusal = None;
        loop {
            self.patience.check()?;
            self.ping.check()?;
            if self.target.is_none() {
                let connected = displays::connected(MONITOR_ID)?;
                self.target = own_display(&connected, &self.others, self.index)?;
            }
            if let Some(target) = self.target {
                if is_ready(target) {
                    return Ok(());
                }
                if Instant::now() >= next_extend {
                    refusal = extend(self.before.is_some()).err();
                    next_extend = Instant::now() + EXTEND_INTERVAL;
                    continue;
                }
            }
            if Instant::now() >= deadline {
                break;
            }
            self.patience.sleep(CHECK_INTERVAL)?;
        }
        match (self.target, refusal) {
            (None, _) => Err(not_working(Words(
                "สั่งเพิ่มจอแล้ว แต่จอไม่ขึ้น",
                "it was told to add a screen, but none appeared",
            ))
            .into()),
            (_, Some(e)) => Err(e),
            _ => bail!(NOT_EXTENDED),
        }
    }

    /// Gives it the mode that fills `window` best, unless it is the primary display beside a
    /// monitor, and a refresh rate for `hz` pictures a second.
    /// Returns what is still wrong if the driver has no mode that suits both.
    pub fn fit(&self, window: (u32, u32), hz: u32) -> anyhow::Result<Option<Unfitted>> {
        let display = self.display()?;
        let modes = displays::modes(&display.name);
        let is_only = self.before.is_some() || displays::has_monitor() == Some(false);
        let rate = |mode| displays::rate(&display.name, mode, hz);
        let fit = plan_fit(&display, &modes, rate, window, is_only).context(NOT_FITTED)?;
        if let Some((mode, turn, rate)) = fit.change {
            displays::set_mode(&display.name, mode, turn, rate, is_only).context(NOT_FITTED)?;
            let deadline = Instant::now() + FIT_TIMEOUT;
            loop {
                let now = self.display()?;
                let is_right = now.size == mode.turned(turn);
                if is_right && now.hz.abs_diff(rate) <= 1 {
                    break;
                }
                // The picture is right even if its rate is not.
                ensure!(is_right || Instant::now() < deadline, NOT_FITTED);
                if Instant::now() >= deadline {
                    break;
                }
                self.patience.sleep(CHECK_INTERVAL)?;
            }
        }
        let is_slow = fit.hz + 1 < hz;
        Ok((!fit.is_exact || is_slow).then_some(Unfitted {
            window,
            hz,
            bars: !fit.is_exact,
        }))
    }

    /// The display as it is now. Fails if it is not there any more, or will not stay.
    pub fn display(&self) -> anyhow::Result<Display> {
        self.ping.check()?;
        let target = self.target.context(GONE)?;
        let read = || {
            let Some(name) = target.name()? else {
                return Ok(None);
            };
            Ok(attached()?.into_iter().find(|d| d.name == name))
        };
        settled(
            read,
            || is_connected(target),
            SETTLE_TIMEOUT,
            &self.patience,
        )
    }

    /// Takes a moment if it cannot be read, because that is also so while its mode changes.
    pub(crate) fn presence(&self) -> Presence {
        if let Ok(display) = self.display() {
            return Presence::Shown(display);
        }
        // Without pings the driver removes it.
        let stays = self.ping.check().is_ok() && self.target.is_some_and(is_connected);
        if stays { Presence::Off } else { Presence::Gone }
    }

    /// Has the driver remove it without our knowledge, as if it had crashed. Unlike then,
    /// Windows stops using it first, because a test must not stop Windows from drawing.
    #[cfg(test)]
    pub(crate) fn take_away(&self) {
        let target = self.target.unwrap();
        stop_using(target);
        let index = (self.index as u16).to_be_bytes();
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        self.driver.change(REMOVE, &index, deadline).unwrap();
        while is_connected(target) {
            assert!(Instant::now() < deadline, "still connected");
            thread::sleep(CHECK_INTERVAL);
        }
    }

    /// Switches it off, as the user can do in the settings of Windows.
    #[cfg(test)]
    pub(crate) fn switch_off(&self) {
        displays::switch_off(self.target.unwrap()).unwrap();
    }
}

impl Drop for VirtualDisplay {
    fn drop(&mut self) {
        let removal = Removal {
            driver: self.driver.clone(),
            index: self.index,
            target: self.target,
            stop_pings: self.ping.stop.take(),
            before: self.before.take(),
        };
        let deadline = Instant::now() + REMOVE_TIMEOUT;
        let thread = thread::spawn(move || removal.run());
        while !thread.is_finished() && Instant::now() < deadline {
            thread::sleep(CHECK_INTERVAL);
        }
        *LAST_REMOVAL.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
}

static LAST_REMOVAL: Mutex<Option<Instant>> = Mutex::new(None);

/// When this program last removed a display, if it ever did.
pub(crate) fn last_removal() -> Option<Instant> {
    *LAST_REMOVAL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Not being able to tell is no reason to give up.
fn is_connected(target: Target) -> bool {
    displays::connected(MONITOR_ID).map_or(true, |all| all.contains(&target))
}

/// What to do so that a display fills a window.
#[derive(PartialEq, Eq, Debug)]
struct Fit {
    /// The mode and the refresh rate to set, if it has others.
    change: Option<(Mode, Turn, u32)>,
    /// Whether one of its modes leaves no black bars.
    is_exact: bool,
    /// The refresh rate that it has then.
    hz: u32,
}

/// `None` if there is nothing to choose from. The primary display stays as it is: the user
/// must be able to work on it, and to make another one the primary again. Without a monitor
/// there is no other one, and the device is where the user works.
/// `rate` says which refresh rate suits the device in a mode.
fn plan_fit(
    display: &Display,
    modes: &[Mode],
    rate: impl Fn(Mode) -> Option<u32>,
    window: (u32, u32),
    is_only: bool,
) -> Option<Fit> {
    let best = best_mode(modes, window);
    if display.primary && !is_only {
        return Some(Fit {
            change: None,
            is_exact: best.is_none_or(|(mode, turn)| mode.turned(turn) == window),
            hz: display.hz,
        });
    }
    let (mode, turn) = best?;
    let size = mode.turned(turn);
    let hz = rate(mode).unwrap_or(display.hz);
    let is_right = display.size == size && display.hz.abs_diff(hz) <= 1;
    Some(Fit {
        change: (!is_right).then_some((mode, turn, hz)),
        is_exact: size == window,
        hz,
    })
}

/// What `read` finds, which can be nothing for a moment while the displays change. There is
/// no point in waiting for a display that is not connected any more.
fn settled<T>(
    read: impl Fn() -> anyhow::Result<Option<T>>,
    is_connected: impl Fn() -> bool,
    timeout: Duration,
    patience: &Patience,
) -> anyhow::Result<T> {
    let deadline = Instant::now() + timeout;
    loop {
        match read() {
            Ok(Some(found)) => return Ok(found),
            _ if is_connected() && Instant::now() < deadline => patience.sleep(CHECK_INTERVAL)?,
            Ok(None) => bail!(GONE),
            Err(e) => return Err(e.context(GONE)),
        }
    }
}

/// Has a thread of its own, because giving up on the driver's answer can cancel the removal.
struct Removal {
    driver: Arc<Driver>,
    index: u32,
    target: Option<Target>,
    stop_pings: Option<Sender<()>>,
    before: Option<Arrangement>,
}

impl Removal {
    /// Returns when the display is gone.
    fn run(self) {
        let name = self.target.and_then(|target| target.name().ok()?);
        // Big-endian, unlike the answer to `ADD`.
        let index = (self.index as u16).to_be_bytes();
        // First of all, because Windows takes no display off the desktop if it is the last one.
        if let Some(Err(e)) = self.before.map(Arrangement::restore) {
            eprintln!("Windows has to bring back the displays by itself: {e:#}");
        }
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        // If it went away by itself, another program's display can have its number by now.
        let is_gone = self.target.is_some_and(|target| {
            displays::connected(MONITOR_ID).is_ok_and(|all| !all.contains(&target))
        });
        if !is_gone {
            if let Some(target) = self.target {
                stop_using(target);
            }
            if let Err(e) = self.driver.change(REMOVE, &index, deadline) {
                eprintln!("the driver did not remove the virtual display: {e}");
            }
        }
        // Without pings the driver removes it in any case.
        drop(self.stop_pings);
        let is_connected = || {
            displays::connected(MONITOR_ID)
                .is_ok_and(|all| all.iter().any(|target| has_number(target, self.index)))
        };
        let is_attached = || {
            attached().is_ok_and(|all| {
                all.iter()
                    .any(|display| Some(&display.name) == name.as_ref())
            })
        };
        let deadline = Instant::now() + GONE_TIMEOUT;
        while (is_connected() || is_attached()) && Instant::now() < deadline {
            thread::sleep(CHECK_INTERVAL);
        }
    }
}

/// Takes a display off the desktop before it is removed. When the driver removed one that
/// Windows was drawing on, Windows sometimes stopped drawing on all displays, until its
/// graphics were reset: 2 times in 57, and never in 103 after switching it off.
fn stop_using(target: Target) {
    if let Err(e) = displays::switch_off(target) {
        eprintln!("the virtual display is removed while Windows uses it: {e:#}");
        return;
    }
    let deadline = Instant::now() + OFF_TIMEOUT;
    while displays::is_on(target) && Instant::now() < deadline {
        thread::sleep(CHECK_INTERVAL);
    }
}

/// Our pings would also keep alive a display that nobody uses any more, such as that of a
/// program that was killed. Those that stay belong to other programs.
fn wait_for_unused_displays(patience: &Patience) -> anyhow::Result<()> {
    let deadline = Instant::now() + UNUSED_TIMEOUT;
    while !displays::connected(MONITOR_ID)?.is_empty() && Instant::now() < deadline {
        patience.sleep(CHECK_INTERVAL)?;
    }
    Ok(())
}

/// The display with the driver's number `index`, or `None` if Windows does not list it yet.
/// Fails if it was there before ours was added, because then the numbers mean something else.
fn own_display(
    connected: &[Target],
    others: &[Target],
    index: u32,
) -> Result<Option<Target>, VddError> {
    let own = connected.iter().find(|target| has_number(target, index));
    match own {
        Some(target) if others.contains(target) => Err(not_working(Words(
            "เลขจอจากไดรเวอร์ไม่ตรงกับจอใน Windows",
            "its number for the screen is not the one in Windows",
        ))),
        own => Ok(own.copied()),
    }
}

fn has_number(target: &Target, index: u32) -> bool {
    target.id.checked_sub(FIRST_TARGET) == Some(index)
}

/// Never changes a real display, unless the additional one is to be the `sole` one.
fn extend(sole: bool) -> anyhow::Result<()> {
    ensure!(
        sole || displays::all_extended_except(MONITOR_ID)?,
        NOT_ALL_ON
    );
    displays::extend().context(NOT_EXTENDED)
}

fn is_ready(target: Target) -> bool {
    let Ok(Some(name)) = target.name() else {
        return false;
    };
    attached().is_ok_and(|displays| displays.iter().any(|display| display.name == name))
}

/// The driver then draws on the GPU that captures and encodes. This lasts until the driver
/// restarts, and is for all of its displays.
fn choose_primary_gpu(driver: &Driver) -> anyhow::Result<()> {
    let deadline = Instant::now() + GPU_TIMEOUT;
    let gpu = loop {
        match primary_gpu() {
            Err(_) if Instant::now() < deadline => thread::sleep(CHECK_INTERVAL),
            gpu => break gpu?,
        }
    };
    driver.choose_gpu(gpu)?;
    Ok(())
}

fn primary_gpu() -> anyhow::Result<LUID> {
    let primary = attached()?.into_iter().find(|display| display.primary);
    let monitor = HMONITOR(primary.context("no primary display")?.monitor as _);
    Ok(unsafe { capture::adapter_of(monitor)?.GetDesc1()? }.AdapterLuid)
}

/// Keeps the driver's displays alive from a thread of its own, until this is dropped.
struct Ping {
    /// Dropping it ends the thread, which may still wait for the driver then.
    stop: Option<Sender<()>>,
    failure: Arc<OnceLock<String>>,
}

impl Ping {
    fn start(ping: impl Fn() -> windows::core::Result<()> + Send + 'static) -> Ping {
        let (stop, stopped) = mpsc::channel();
        let failure = Arc::new(OnceLock::new());
        thread::spawn({
            let failure = failure.clone();
            move || {
                // Goes before other work when the PC is busy. It is only a help.
                _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
                loop {
                    let next = Instant::now() + PING_INTERVAL;
                    if let Err(e) = ping() {
                        _ = failure.set(e.to_string());
                        break;
                    }
                    let wait = next.saturating_duration_since(Instant::now());
                    if stopped.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
                        break;
                    }
                }
            }
        });
        Ping {
            stop: Some(stop),
            failure,
        }
    }

    /// Fails once a ping has failed. There are none after that, so the displays go away.
    fn check(&self) -> Result<(), VddError> {
        self.failure.get().map_or(Ok(()), |e| Err(not_working(e)))
    }
}

struct Driver(OwnedHandle);

/// What the system uses while the driver works on a request.
struct Request {
    input: [u8; 32],
    output: u32,
    overlapped: OVERLAPPED,
    _done: OwnedHandle,
}

impl Driver {
    fn open(interface: &GUID, hardware_id: &str) -> Result<Driver, VddError> {
        let Some(path) = interface_path(interface) else {
            return Err(match installed_problem(hardware_id) {
                Some(problem) => not_working(say!(
                    "Windows แจ้งรหัส {problem}",
                    "Windows reports code {problem}"
                )),
                None => VddError::NotInstalled,
            });
        };
        let device = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED.0)
            .open(path)
            .map_err(not_working)?;
        Ok(Driver(device.into()))
    }

    fn choose_gpu(&self, gpu: LUID) -> windows::core::Result<()> {
        // The first byte stays zero.
        let mut input = [0; 9];
        input[1..5].copy_from_slice(&gpu.LowPart.to_le_bytes());
        input[5..].copy_from_slice(&gpu.HighPart.to_le_bytes());
        self.request(CHOOSE_GPU, &input, REQUEST_TIMEOUT)
            .map(|_| ())
    }

    /// Adds or removes a display. Within 3 s of the last change, the driver lets a request
    /// wait or refuses it, so this asks again.
    fn change(&self, code: u32, data: &[u8], deadline: Instant) -> windows::core::Result<u32> {
        loop {
            let time_left = deadline.saturating_duration_since(Instant::now());
            match self.request(code, data, time_left) {
                Err(e) if e.code() == ERROR_GEN_FAILURE.to_hresult() && !time_left.is_zero() => {
                    thread::sleep(CHECK_INTERVAL);
                }
                answer => return answer,
            }
        }
    }

    /// Sends one request and returns the driver's answer.
    fn request(&self, code: u32, data: &[u8], timeout: Duration) -> windows::core::Result<u32> {
        let device = HANDLE(self.0.as_raw_handle());
        let done = unsafe { CreateEventW(None, true, false, None)? };
        let mut request = Box::new(Request {
            input: [0; 32],
            output: 0,
            overlapped: OVERLAPPED {
                hEvent: done,
                ..Default::default()
            },
            // SAFETY: the handle is new, and nobody else closes it.
            _done: unsafe { OwnedHandle::from_raw_handle(done.0) },
        });
        request.input[..data.len()].copy_from_slice(data);
        let request = Box::into_raw(request);
        // SAFETY: `request` stays where it is until the system is done with it.
        unsafe {
            let overlapped = &raw mut (*request).overlapped;
            let started = DeviceIoControl(
                device,
                code,
                Some((&raw const (*request).input).cast()),
                32,
                Some((&raw mut (*request).output).cast()),
                4,
                None,
                Some(overlapped),
            );
            let result = match started {
                Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                    let timeout = timeout.as_millis() as u32;
                    GetOverlappedResultEx(device, overlapped, &mut 0, timeout, false)
                }
                started => started,
            };
            // The second one is for a timeout of zero.
            let unanswered = [WIN32_ERROR(WAIT_TIMEOUT.0), ERROR_IO_INCOMPLETE];
            if let Err(e) = &result
                && unanswered.iter().any(|code| e.code() == code.to_hresult())
            {
                // The driver may still write to `request`, so it is never freed.
                _ = CancelIoEx(device, Some(overlapped));
                return Err(e.clone());
            }
            let request = Box::from_raw(request);
            result.map(|()| request.output)
        }
    }
}

/// Where to open the driver, or `None` if it is not running.
fn interface_path(interface: &GUID) -> Option<String> {
    let mut list = vec![0; 4096];
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    let result = unsafe { CM_Get_Device_Interface_ListW(interface, None, &mut list, flags) };
    (result == CR_SUCCESS).then(|| strings(&list))?.pop()
}

pub fn is_installed() -> bool {
    installed_device(HARDWARE_ID).is_some()
}

/// Whether a display of the driver is still connected after the time in which it removes
/// those that nobody uses.
pub(crate) fn is_in_use() -> anyhow::Result<bool> {
    wait_for_unused_displays(&Patience::default())?;
    Ok(!displays::connected(MONITOR_ID)?.is_empty())
}

/// How the driver was left when it could not be restarted, with the last code from Windows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RestartError {
    /// It was not disabled, and runs with its old sizes.
    StillRunning(u32),
    /// It was not enabled again.
    Disabled(u32),
    /// It was enabled, but does not work. The code is the problem that Windows has with it.
    NotStarted(u32),
}

/// Restarts the driver, and nothing else, so that it reads its sizes again. This takes
/// administrator rights and closes all of its displays. Returns when it can be used again.
pub(crate) fn restart() -> Result<(), RestartError> {
    let device = installed_device(HARDWARE_ID);
    let device = device.ok_or(RestartError::NotStarted(CR_NO_SUCH_DEVNODE.0))?;
    restart_device(&Adapter(device), RESTART_TIMEOUT, RESTART_INTERVAL)
}

/// What restarting the driver takes.
trait Restartable {
    fn disable(&self) -> CONFIGRET;
    fn enable(&self) -> CONFIGRET;
    fn runs(&self) -> bool;
    /// Why it does not run.
    fn problem(&self) -> u32;
}

/// The driver's adapter.
struct Adapter(u32);

impl Restartable for Adapter {
    /// Not for good, because `CM_DISABLE_PERSIST` is not there. Windows refuses while a
    /// program still has the driver open.
    fn disable(&self) -> CONFIGRET {
        unsafe { CM_Disable_DevNode(self.0, CM_DISABLE_UI_NOT_OK) }
    }

    fn enable(&self) -> CONFIGRET {
        unsafe { CM_Enable_DevNode(self.0, 0) }
    }

    fn runs(&self) -> bool {
        interface_path(&INTERFACE).is_some()
    }

    fn problem(&self) -> u32 {
        problem_of(self.0)
    }
}

/// Each of the three steps takes no longer than `timeout`, unless Windows does not answer.
fn restart_device(
    device: &impl Restartable,
    timeout: Duration,
    interval: Duration,
) -> Result<(), RestartError> {
    let disabled = until_done(timeout, interval, || device.disable());
    // Whatever the answer was: Windows may have disabled it all the same, or do so later.
    let enabled = until_done(timeout, interval, || device.enable());
    let deadline = Instant::now() + timeout;
    while enabled.is_ok() && !device.runs() && Instant::now() < deadline {
        thread::sleep(interval);
    }
    match (device.runs(), disabled, enabled) {
        // After it was disabled, it runs only if it has started again.
        (true, Ok(()), _) => Ok(()),
        (true, Err(refusal), _) => Err(RestartError::StillRunning(refusal.0)),
        (false, _, Err(refusal)) => Err(RestartError::Disabled(refusal.0)),
        (false, _, Ok(())) => Err(RestartError::NotStarted(device.problem())),
    }
}

/// Calls `change` until it succeeds, but not for longer than `timeout`. Fails with the last
/// answer.
fn until_done(
    timeout: Duration,
    interval: Duration,
    change: impl Fn() -> CONFIGRET,
) -> Result<(), CONFIGRET> {
    let deadline = Instant::now() + timeout;
    loop {
        match change() {
            CR_SUCCESS => return Ok(()),
            // Asking again does not help against these two.
            refusal @ (CR_ACCESS_DENIED | CR_NEED_RESTART) => return Err(refusal),
            refusal if Instant::now() >= deadline => return Err(refusal),
            _ => thread::sleep(interval),
        }
    }
}

/// The problem that Windows has with the installed driver, or `None` if it is not installed.
fn installed_problem(hardware_id: &str) -> Option<u32> {
    installed_device(hardware_id).map(problem_of)
}

fn problem_of(device: u32) -> u32 {
    let (mut status, mut problem) = Default::default();
    unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, device, 0) };
    problem.0
}

/// The driver's adapter, whether it works or not.
fn installed_device(hardware_id: &str) -> Option<u32> {
    let mut list = vec![0; 16 * 1024];
    let class = HSTRING::from(format!("{{{GUID_DEVCLASS_DISPLAY:?}}}"));
    let filter = CM_GETIDLIST_FILTER_CLASS | CM_GETIDLIST_FILTER_PRESENT;
    let result = unsafe { CM_Get_Device_ID_ListW(&class, &mut list, filter) };
    if result != CR_SUCCESS {
        return None;
    }
    let mut devices = strings(&list).into_iter().filter_map(|id| {
        let mut device = 0;
        let id = HSTRING::from(id);
        let result = unsafe { CM_Locate_DevNodeW(&mut device, &id, CM_LOCATE_DEVNODE_NORMAL) };
        (result == CR_SUCCESS).then_some(device)
    });
    devices.find(|device| {
        let ids = hardware_ids(*device);
        ids.iter().any(|id| id.eq_ignore_ascii_case(hardware_id))
    })
}

fn hardware_ids(device: u32) -> Vec<String> {
    let mut list = [0u16; 1024];
    let mut size = size_of_val(&list) as u32;
    let buffer = Some(list.as_mut_ptr().cast());
    let result = unsafe {
        CM_Get_DevNode_Registry_PropertyW(device, CM_DRP_HARDWAREID, None, buffer, &mut size, 0)
    };
    if result == CR_SUCCESS {
        strings(&list)
    } else {
        Vec::new()
    }
}

/// Splits a list in which a zero follows each string, and one more the last.
fn strings(list: &[u16]) -> Vec<String> {
    list.split(|unit| *unit == 0)
        .take_while(|string| !string.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patience::Interrupted;
    use std::cell::{Cell, RefCell};
    use windows::Win32::Foundation::E_FAIL;
    use windows::Win32::Graphics::Dxgi::*;

    const NO_INTERFACE: GUID = GUID::from_u128(0x8c5d1c4e_5a0b_4d53_9f0e_1d2c3b4a5968);

    fn sleep(ms: u64) {
        thread::sleep(Duration::from_millis(ms));
    }

    fn failing_ping() -> Ping {
        let ping = Ping::start(|| Err(E_FAIL.into()));
        while ping.check().is_ok() {
            sleep(1);
        }
        ping
    }

    #[test]
    fn pings_in_time_until_it_is_dropped() {
        let times = Arc::new(Mutex::new(Vec::new()));
        let ping = Ping::start({
            let times = times.clone();
            move || {
                times.lock().unwrap().push(Instant::now());
                // As long as the driver was seen to take.
                sleep(60);
                Ok(())
            }
        });
        sleep(600);
        ping.check().unwrap();
        drop(ping);
        sleep(100);
        let count = times.lock().unwrap().len();
        sleep(150);
        let times = times.lock().unwrap();
        assert_eq!(times.len(), count, "still pings");
        assert!(count >= 6, "{count} pings");
        for pair in times.windows(2) {
            let interval = pair[1] - pair[0];
            assert!(interval < Duration::from_millis(100), "{interval:?}");
        }
    }

    #[test]
    fn a_failed_ping_is_reported() {
        let error = failing_ping().check().unwrap_err();
        assert!(matches!(error, VddError::NotWorking(_)), "{error:?}");
    }

    /// The driver's display with this number.
    fn numbered(index: u32) -> Target {
        Target {
            adapter: LUID::default(),
            id: FIRST_TARGET + index,
        }
    }

    #[test]
    fn a_display_that_another_program_adds_is_not_taken() {
        let [other, own] = [numbered(0), numbered(1)];
        // Both came after the others were listed. Windows shows ours last.
        assert_eq!(own_display(&[], &[], 1), Ok(None));
        assert_eq!(own_display(&[other], &[], 1), Ok(None));
        assert_eq!(own_display(&[other, own], &[], 1), Ok(Some(own)));
    }

    #[test]
    fn a_number_that_is_already_in_use_is_an_error() {
        let result = own_display(&[numbered(0)], &[numbered(0)], 0);
        assert!(matches!(result, Err(VddError::NotWorking(_))), "{result:?}");
    }

    /// Reads that find nothing twice, then fail, then find something.
    fn unsettled() -> impl Fn() -> anyhow::Result<Option<u32>> {
        let reads = Cell::new(0);
        move || {
            reads.set(reads.get() + 1);
            match reads.get() {
                1 | 2 => Ok(None),
                3 => bail!("inconsistent"),
                reads => Ok(Some(reads)),
            }
        }
    }

    #[test]
    fn a_connected_display_is_read_again() {
        let found = settled(unsettled(), || true, SETTLE_TIMEOUT, &Patience::default());
        assert_eq!(found.unwrap(), 4);
    }

    #[test]
    fn a_display_that_cannot_be_read_is_gone() {
        let start = Instant::now();
        let patience = &Patience::default();
        let gone = settled(unsettled(), || false, SETTLE_TIMEOUT, patience);
        assert_eq!(gone.unwrap_err().to_string(), GONE);
        assert!(start.elapsed() < SETTLE_TIMEOUT / 2, "waited for nothing");

        // Such as one that the user has switched off.
        let off = settled(
            || Ok(None::<u32>),
            || true,
            Duration::from_millis(100),
            patience,
        );
        assert_eq!(off.unwrap_err().to_string(), GONE);
        let failing = || -> anyhow::Result<Option<u32>> { bail!("not in Thai") };
        let error = settled(failing, || true, Duration::from_millis(100), patience);
        assert_eq!(error.unwrap_err().to_string(), GONE);
    }

    #[test]
    fn looking_for_a_display_can_be_interrupted() {
        let patience = Patience::default();
        patience.stop();
        let start = Instant::now();
        let result = settled(|| Ok(None::<u32>), || true, SETTLE_TIMEOUT, &patience);
        assert!(result.unwrap_err().is::<Interrupted>());
        assert!(start.elapsed() < SETTLE_TIMEOUT / 2);
    }

    const MODES: [Mode; 2] = [
        Mode {
            width: 1280,
            height: 800,
        },
        Mode {
            width: 1920,
            height: 1080,
        },
    ];

    fn of_size(size: (u32, u32), primary: bool) -> Display {
        Display {
            name: r"\\.\DISPLAY55".into(),
            monitor: 1,
            size,
            origin: (0, 0),
            primary,
            hz: 60,
        }
    }

    #[test]
    fn a_display_gets_the_best_mode_unless_it_has_it() {
        let plan = |size, window| {
            plan_fit(&of_size(size, false), &MODES, |_| Some(60), window, false).unwrap()
        };
        let hz = 60;
        let fit = |change, is_exact| Fit {
            change,
            is_exact,
            hz,
        };
        let turned = Some((MODES[0], Turn::Portrait, hz));
        assert_eq!(plan((1920, 1080), (800, 1280)), fit(turned, true));
        assert_eq!(plan((800, 1280), (800, 1280)), fit(None, true));
        let close = Some((MODES[1], Turn::Landscape, hz));
        assert_eq!(plan((1280, 800), (1528, 720)), fit(close, false));
        assert_eq!(plan((1920, 1080), (1528, 720)), fit(None, false));
        assert_eq!(
            plan_fit(&of_size((1280, 800), false), &[], |_| None, (1, 1), false),
            None
        );
    }

    #[test]
    fn the_primary_display_is_not_changed_beside_a_monitor() {
        let plan = |modes, window| {
            plan_fit(
                &of_size((1920, 1080), true),
                modes,
                |_| Some(144),
                window,
                false,
            )
            .unwrap()
        };
        let fit = |is_exact| Fit {
            change: None,
            is_exact,
            hz: 60,
        };
        // It has black bars now, but adding this size would change nothing.
        assert_eq!(plan(&MODES, (1280, 800)), fit(true));
        assert_eq!(plan(&MODES, (800, 1280)), fit(true));
        assert_eq!(plan(&MODES, (1528, 720)), fit(false));
        // Then nobody can tell, which is no reason to end.
        assert_eq!(plan(&[], (1528, 720)), fit(true));
    }

    #[test]
    fn the_only_display_fits_the_device_although_it_is_the_primary() {
        let plan = |window| {
            plan_fit(
                &of_size((1920, 1080), true),
                &MODES,
                |_| Some(60),
                window,
                true,
            )
        };
        let fit = |change, is_exact| {
            Some(Fit {
                change,
                is_exact,
                hz: 60,
            })
        };
        let turned = Some((MODES[0], Turn::Portrait, 60));
        assert_eq!(plan((800, 1280)), fit(turned, true));
        assert_eq!(plan((1920, 1080)), fit(None, true));
    }

    /// A phone with 90 Hz was held at 60, whatever the driver offers.
    #[test]
    fn a_display_with_the_right_size_still_gets_the_rate_of_the_device() {
        let plan = |rate| {
            let display = of_size((1920, 1080), false);
            plan_fit(&display, &MODES, |_| rate, (1920, 1080), false).unwrap()
        };
        let faster = plan(Some(90));
        assert_eq!(faster.change, Some((plan_mode(), Turn::Landscape, 90)));
        assert_eq!(faster.hz, 90);
        // Windows lists 59.94 as either.
        assert_eq!(plan(Some(59)).change, None);
        assert_eq!((plan(None).change, plan(None).hz), (None, 60));
    }

    fn plan_mode() -> Mode {
        best_mode(&MODES, (1920, 1080)).unwrap().0
    }

    #[test]
    fn tells_when_the_driver_is_not_installed() {
        let result = Driver::open(&NO_INTERFACE, r"Root\CastNoah\Missing");
        assert_eq!(result.err(), Some(VddError::NotInstalled));
    }

    #[test]
    fn asks_again_until_a_change_is_done() {
        let calls = Cell::new(0);
        let change = |answers: &'static [CONFIGRET]| {
            calls.set(0);
            until_done(
                Duration::from_millis(100),
                Duration::from_millis(10),
                || {
                    calls.set(calls.get() + 1);
                    answers[answers.len().min(calls.get()) - 1]
                },
            )
        };
        let start = Instant::now();
        assert_eq!(
            change(&[CR_REMOVE_VETOED, CR_REMOVE_VETOED, CR_SUCCESS]),
            Ok(())
        );
        assert_eq!(calls.get(), 3);
        assert!(
            start.elapsed() >= Duration::from_millis(20),
            "asks too fast"
        );
        assert_eq!(change(&[CR_REMOVE_VETOED]), Err(CR_REMOVE_VETOED));
        assert!((2..=11).contains(&calls.get()), "{}", calls.get());
        // Asking for these again would change nothing.
        for answer in [CR_ACCESS_DENIED, CR_NEED_RESTART] {
            calls.set(0);
            let result = until_done(SETTLE_TIMEOUT, Duration::from_millis(10), || {
                calls.set(calls.get() + 1);
                answer
            });
            assert_eq!((result, calls.get()), (Err(answer), 1));
        }
    }

    /// Windows' answers, and whether the driver runs in the end.
    struct FakeAdapter {
        disable: CONFIGRET,
        enable: CONFIGRET,
        runs: bool,
        /// Every step that was asked for.
        steps: RefCell<Vec<&'static str>>,
    }

    impl Restartable for FakeAdapter {
        fn disable(&self) -> CONFIGRET {
            self.steps.borrow_mut().push("disable");
            self.disable
        }

        fn enable(&self) -> CONFIGRET {
            self.steps.borrow_mut().push("enable");
            self.enable
        }

        fn runs(&self) -> bool {
            self.runs
        }

        fn problem(&self) -> u32 {
            10
        }
    }

    #[test]
    fn a_driver_is_enabled_whatever_disabling_said() {
        use RestartError::*;
        const NO: CONFIGRET = CR_REMOVE_VETOED;
        const HALF: CONFIGRET = CR_NEED_RESTART;
        const YES: CONFIGRET = CR_SUCCESS;
        for (disable, enable, runs, expected) in [
            (YES, YES, true, Ok(())),
            // It cannot run after it was disabled without having started again.
            (YES, HALF, true, Ok(())),
            (NO, YES, true, Err(StillRunning(NO.0))),
            (NO, NO, true, Err(StillRunning(NO.0))),
            (HALF, YES, true, Err(StillRunning(HALF.0))),
            (YES, NO, false, Err(Disabled(NO.0))),
            (HALF, HALF, false, Err(Disabled(HALF.0))),
            (NO, NO, false, Err(Disabled(NO.0))),
            (YES, YES, false, Err(NotStarted(10))),
            (NO, YES, false, Err(NotStarted(10))),
        ] {
            let adapter = FakeAdapter {
                disable,
                enable,
                runs,
                steps: RefCell::default(),
            };
            let (timeout, interval) = (Duration::from_millis(50), Duration::from_millis(10));
            let start = Instant::now();
            let result = restart_device(&adapter, timeout, interval);
            assert_eq!(result, expected, "{disable:?} {enable:?} {runs}");
            assert!(start.elapsed() < 6 * timeout, "{:?}", start.elapsed());
            let steps = adapter.steps.into_inner();
            assert_eq!(steps.first(), Some(&"disable"));
            assert_eq!(steps.last(), Some(&"enable"), "{disable:?}");
        }
    }

    #[test]
    fn says_how_to_restart_the_pc() {
        let text = not_working("x").to_string();
        assert!(
            text.contains("(x) รีสตาร์ตคอม (เลือก Restart ไม่ใช่ปิดแล้วเปิด) แล้วลองอีกครั้ง"),
            "{text}"
        );
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn finds_the_installed_driver_that_nobody_uses() {
        assert!(is_installed());
        assert!(!is_in_use().unwrap());
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn tells_when_the_driver_is_installed_but_not_running() {
        let result = Driver::open(&NO_INTERFACE, HARDWARE_ID);
        assert!(matches!(result.err(), Some(VddError::NotWorking(_))));
    }

    /// The GPU of the display that `find` returns. Direct3D learns of changes a moment later.
    fn gpu_of(find: impl Fn() -> Display) -> DXGI_ADAPTER_DESC1 {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match capture::adapter_of(HMONITOR(find().monitor as _)) {
                Ok(gpu) => return unsafe { gpu.GetDesc1() }.unwrap(),
                Err(e) => assert!(Instant::now() < deadline, "{e}"),
            }
            sleep(20);
        }
    }

    fn primary() -> Display {
        let displays = attached().unwrap();
        displays
            .into_iter()
            .find(|display| display.primary)
            .unwrap()
    }

    /// Removing one that Windows still draws on can stop Windows from drawing anything at all.
    #[test]
    #[ignore = "needs the Parsec driver"]
    fn windows_stops_using_it_before_the_driver_removes_it() {
        let before = attached().unwrap().len();
        let display = VirtualDisplay::add(&Patience::default()).unwrap();
        let target = display.target.unwrap();
        let connected = || displays::connected(MONITOR_ID).unwrap().contains(&target);
        // The driver does not remove it in the first 3 s.
        let start = Instant::now();
        let dropping = thread::spawn(move || drop(display));
        while attached().unwrap().len() != before {
            assert!(start.elapsed() < Duration::from_secs(8), "still there");
            sleep(20);
        }
        println!("off after {:?}", start.elapsed());
        assert!(connected(), "removed while it was in use");
        dropping.join().unwrap();
        println!("dropped after {:?}", start.elapsed());
        while connected() {
            assert!(start.elapsed() < Duration::from_secs(8), "still connected");
            sleep(20);
        }
        assert_eq!(attached().unwrap().len(), before);
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn one_that_is_the_primary_display_is_switched_off_too() {
        let real = primary();
        let display = VirtualDisplay::add(&Patience::default()).unwrap();
        let target = display.target.unwrap();
        displays::make_primary(target);
        assert!(display.display().unwrap().primary);
        displays::switch_off(target).unwrap();
        while displays::is_on(target) {
            sleep(20);
        }
        let now = primary();
        assert_eq!((now.name, now.size), (real.name.clone(), real.size));
        assert_eq!(now.origin, (0, 0));
        drop(display);
        assert_eq!(primary().name, real.name);
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn is_on_the_gpu_of_the_primary_display() {
        // Only a PC with a second GPU shows that the choice is made.
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
        let other = (0..)
            .map_while(|i| unsafe { factory.EnumAdapters1(i) }.ok())
            .map(|gpu| unsafe { gpu.GetDesc1() }.unwrap())
            .filter(|gpu| gpu.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
            .find(|gpu| gpu.VendorId != gpu_of(primary).VendorId);
        if let Some(other) = other {
            let driver = Driver::open(&INTERFACE, HARDWARE_ID).unwrap();
            driver.choose_gpu(other.AdapterLuid).unwrap();
        }
        let display = VirtualDisplay::add(&Patience::default()).unwrap();
        let gpu = gpu_of(|| display.display().unwrap());
        assert_eq!(gpu.AdapterLuid, gpu_of(primary).AdapterLuid);
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn is_told_apart_from_the_display_of_another_program() {
        let soon = || Instant::now() + ADD_TIMEOUT;
        let driver = Arc::new(Driver::open(&INTERFACE, HARDWARE_ID).unwrap());
        let _ping = Ping::start({
            let driver = driver.clone();
            move || driver.request(PING, &[], PING_TIMEOUT).map(|_| ())
        });
        // Another program adds one after the displays of others were listed.
        let other = driver.change(ADD, &[], soon()).unwrap();
        let connect_beside = |others| {
            VirtualDisplay::connect_beside(others, driver.clone(), soon(), Patience::default())
        };
        let mut own = connect_beside(vec![]).unwrap();
        own.join_desktop(soon()).unwrap();
        assert_ne!(own.index, other);
        assert!(has_number(&own.target.unwrap(), own.index));
        drop(own);
        // Dropping can stop waiting just before it is gone.
        sleep(1000);
        let left = displays::connected(MONITOR_ID).unwrap();
        assert_eq!(left.len(), 1);
        assert!(has_number(&left[0], other));

        // The other one goes away while ours waits for its turn, and ours gets its number.
        let index = (other as u16).to_be_bytes();
        driver.change(REMOVE, &index, soon()).unwrap();
        let mut own = connect_beside(left).unwrap();
        assert_eq!(own.index, other);
        own.join_desktop(soon()).unwrap();
        own.display().unwrap();
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn a_display_without_pings_is_an_error() {
        let mut display = VirtualDisplay::add(&Patience::default()).unwrap();
        display.display().unwrap();
        display.ping = failing_ping();
        assert!(display.display().is_err());
        assert!(display.fit((1280, 800), 60).is_err());
        // It is still connected, but not for long.
        assert_eq!(display.presence(), Presence::Gone);
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn leaves_no_display_when_adding_fails_halfway() {
        let before = displays::connected(MONITOR_ID).unwrap();
        let deadline = Instant::now() + ADD_TIMEOUT;
        let mut display = VirtualDisplay::connect(deadline, false, &Patience::default()).unwrap();
        // Its number now seems to belong to a display from before, which is an error.
        while display.others == before {
            display.others = displays::connected(MONITOR_ID).unwrap();
        }
        let error = display.join_desktop(Instant::now() + ADD_TIMEOUT);
        assert!(error.unwrap_err().is::<VddError>());
        // The driver removes it 3 s after adding it, which is just when dropping stops waiting.
        drop(display);
        let dropped = Instant::now();
        while displays::connected(MONITOR_ID).unwrap() != before {
            assert!(dropped.elapsed() < Duration::from_secs(1), "still there");
            sleep(20);
        }
        for _ in 0..20 {
            assert_eq!(displays::connected(MONITOR_ID).unwrap(), before);
            sleep(100);
        }
    }
}
