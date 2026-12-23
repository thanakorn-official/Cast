//! A virtual display from the Parsec Virtual Display Driver, which the user has to install.

use std::fmt;
use std::fs::OpenOptions;
use std::mem;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, OnceLock};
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
use crate::displays::{self, Display, Target, attached, best_mode};

const INTERFACE: GUID = GUID::from_u128(0x00b41627_04c4_429e_a26e_0265cf50c8fa);
const HARDWARE_ID: &str = r"Root\Parsec\VDA";
const MONITOR_ID: &str = "PSCCDD0";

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
/// How long dropping waits. A removal right after adding can take a little longer.
const REMOVE_TIMEOUT: Duration = Duration::from_secs(3);
/// For Windows to follow, or for the driver to notice that the pings have stopped.
const GONE_TIMEOUT: Duration = Duration::from_secs(5);
const FIT_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the driver can take to remove a display that gets no pings.
const UNUSED_TIMEOUT: Duration = Duration::from_millis(3500);
/// For Direct3D to learn of a change to the displays, such as the end of the last one.
const GPU_TIMEOUT: Duration = Duration::from_secs(1);
/// Between attempts to extend the desktop, which can fail while Windows is still busy.
const EXTEND_INTERVAL: Duration = Duration::from_secs(1);
const CHECK_INTERVAL: Duration = Duration::from_millis(20);

const GONE: &str = "จอเสริมหายไป (ถูกปิดใน Windows หรือไดรเวอร์เอาออก) กด \"เริ่ม\" อีกครั้ง";
const NOT_EXTENDED: &str =
    "Windows ไม่ยอมขยายหน้าจอไปที่จอเสริม ถ้าล็อกหน้าจออยู่ให้ปลดล็อก แล้วกด \"เริ่ม\" อีกครั้ง";
const NOT_FITTED: &str = "ตั้งขนาดจอเสริมไม่ได้ กด \"เริ่ม\" อีกครั้ง";
const IS_PRIMARY: &str = "จอเสริมถูกตั้งเป็นจอหลักอยู่ เปิดการตั้งค่าจอของ Windows แล้วตั้งจอจริงเป็นจอหลักก่อน";

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum VddError {
    NotInstalled,
    NotWorking(String),
}

impl fmt::Display for VddError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            VddError::NotInstalled => f.write_str(
                "ยังไม่ได้ติดตั้งไดรเวอร์จอเสมือน Parsec Virtual Display Driver \
                ติดตั้งก่อนแล้วลองอีกครั้ง หรือใช้แบบแสดงซ้ำจอหลักแทน",
            ),
            VddError::NotWorking(reason) => write!(
                f,
                "ไดรเวอร์จอเสมือน Parsec ไม่ทำงาน ({reason}) เปิดคอมใหม่แล้วลองอีกครั้ง \
                ถ้ายังไม่ได้ให้ติดตั้งไดรเวอร์ใหม่ หรือใช้แบบแสดงซ้ำจอหลักแทน"
            ),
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
    /// The driver's displays from before, which belong to other programs.
    others: Vec<Target>,
    /// `None` until Windows has noticed it.
    target: Option<Target>,
    ping: Ping,
}

impl VirtualDisplay {
    /// Adds a display and waits until it is part of the desktop.
    pub fn add() -> anyhow::Result<VirtualDisplay> {
        let deadline = Instant::now() + ADD_TIMEOUT;
        // From here on, dropping `display` cleans up after a failure.
        let mut display = Self::connect(deadline)?;
        display.join_desktop(deadline)?;
        Ok(display)
    }

    /// Has the driver add a display, which Windows may not have noticed yet.
    fn connect(deadline: Instant) -> anyhow::Result<VirtualDisplay> {
        let driver = Arc::new(Driver::open(&INTERFACE, HARDWARE_ID)?);
        let others = displays_of_others()?;
        // Capturing and encoding work with any choice, only slower.
        if let Err(e) = choose_primary_gpu(&driver) {
            eprintln!("the virtual display may be on another GPU: {e:#}");
        }
        let ping = Ping::start({
            let driver = driver.clone();
            move || driver.request(PING, &[], PING_TIMEOUT).map(|_| ())
        });
        let index = driver.change(ADD, &[], deadline).map_err(not_working)?;
        Ok(VirtualDisplay {
            driver,
            index,
            others,
            target: None,
            ping,
        })
    }

    /// Windows leaves a new display unused until it is told to extend the desktop.
    fn join_desktop(&mut self, deadline: Instant) -> anyhow::Result<()> {
        let mut next_extend = Instant::now();
        let mut refusal = None;
        loop {
            self.ping.check()?;
            if self.target.is_none() {
                self.target = new_display(&self.others)?;
            }
            if let Some(target) = self.target {
                if is_ready(target) {
                    return Ok(());
                }
                if Instant::now() >= next_extend {
                    refusal = displays::extend().err();
                    next_extend = Instant::now() + EXTEND_INTERVAL;
                    continue;
                }
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(CHECK_INTERVAL);
        }
        match (self.target, refusal) {
            (None, _) => Err(not_working("สั่งเพิ่มจอแล้ว แต่จอไม่ขึ้น").into()),
            (_, Some(e)) => Err(e).context(NOT_EXTENDED),
            _ => bail!(NOT_EXTENDED),
        }
    }

    /// Gives it the mode that fills `window` best. Returns whether that is an exact fit.
    pub fn fit(&self, window: (u32, u32)) -> anyhow::Result<bool> {
        let display = self.display()?;
        ensure!(!display.primary, IS_PRIMARY);
        let modes = displays::modes(&display.name);
        let (mode, turn) = best_mode(&modes, window).context(NOT_FITTED)?;
        let size = mode.turned(turn);
        if display.size != size {
            displays::set_mode(&display.name, mode, turn).context(NOT_FITTED)?;
            let deadline = Instant::now() + FIT_TIMEOUT;
            while self.display()?.size != size {
                ensure!(Instant::now() < deadline, NOT_FITTED);
                thread::sleep(CHECK_INTERVAL);
            }
        }
        Ok(size == window)
    }

    /// The display as it is now. Fails if it is not there any more, or will not stay.
    pub fn display(&self) -> anyhow::Result<Display> {
        self.ping.check()?;
        let name = self.target.context(GONE)?.name()?.context(GONE)?;
        let display = attached()?.into_iter().find(|d| d.name == name);
        display.context(GONE)
    }
}

impl Drop for VirtualDisplay {
    fn drop(&mut self) {
        let removal = Removal {
            driver: self.driver.clone(),
            index: self.index,
            others: mem::take(&mut self.others),
            target: self.target,
            stop_pings: self.ping.stop.take(),
        };
        let deadline = Instant::now() + REMOVE_TIMEOUT;
        let thread = thread::spawn(move || removal.run());
        while !thread.is_finished() && Instant::now() < deadline {
            thread::sleep(CHECK_INTERVAL);
        }
    }
}

/// Has a thread of its own, because giving up on the driver's answer can cancel the removal.
struct Removal {
    driver: Arc<Driver>,
    index: u32,
    others: Vec<Target>,
    target: Option<Target>,
    stop_pings: Option<Sender<()>>,
}

impl Removal {
    /// Returns when the display is gone.
    fn run(self) {
        let name = self.target.and_then(|target| target.name().ok()?);
        // Big-endian, unlike the answer to `ADD`.
        let index = (self.index as u16).to_be_bytes();
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        if let Err(e) = self.driver.change(REMOVE, &index, deadline) {
            eprintln!("the driver did not remove the virtual display: {e}");
        }
        // Without pings the driver removes it in any case.
        drop(self.stop_pings);
        let is_connected = || match self.target {
            Some(target) => displays::connected(MONITOR_ID).is_ok_and(|all| all.contains(&target)),
            None => new_display(&self.others).is_ok_and(|new| new.is_some()),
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

/// The driver's displays that other programs use. Our pings would also keep alive a display
/// that nobody uses any more, such as that of a program that was killed, so this waits for
/// those to go.
fn displays_of_others() -> anyhow::Result<Vec<Target>> {
    let deadline = Instant::now() + UNUSED_TIMEOUT;
    loop {
        let displays = displays::connected(MONITOR_ID)?;
        if displays.is_empty() || Instant::now() >= deadline {
            return Ok(displays);
        }
        thread::sleep(CHECK_INTERVAL);
    }
}

/// The display that is not one of `others`, if there is one.
fn new_display(others: &[Target]) -> anyhow::Result<Option<Target>> {
    let mut new = displays::connected(MONITOR_ID)?;
    new.retain(|target| !others.contains(target));
    ensure!(
        new.len() <= 1,
        "มีโปรแกรมอื่นเพิ่มจอเสมือนพร้อมกัน กด \"เริ่ม\" อีกครั้ง"
    );
    Ok(new.pop())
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
                Some(problem) => not_working(format!("Windows แจ้งรหัส {problem}")),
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

/// The problem that Windows has with the installed driver, or `None` if it is not installed.
fn installed_problem(hardware_id: &str) -> Option<u32> {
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
    let ours = devices.find(|device| {
        let ids = hardware_ids(*device);
        ids.iter().any(|id| id.eq_ignore_ascii_case(hardware_id))
    })?;
    let (mut status, mut problem) = Default::default();
    unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, ours, 0) };
    Some(problem.0)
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
    use std::sync::Mutex;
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

    #[test]
    fn tells_when_the_driver_is_not_installed() {
        let result = Driver::open(&NO_INTERFACE, r"Root\CastNoah\Missing");
        assert_eq!(result.err(), Some(VddError::NotInstalled));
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
        let display = VirtualDisplay::add().unwrap();
        let gpu = gpu_of(|| display.display().unwrap());
        assert_eq!(gpu.AdapterLuid, gpu_of(primary).AdapterLuid);
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn a_display_without_pings_is_an_error() {
        let mut display = VirtualDisplay::add().unwrap();
        display.display().unwrap();
        display.ping = failing_ping();
        assert!(display.display().is_err());
        assert!(display.fit((1280, 800)).is_err());
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn leaves_no_display_when_adding_fails_halfway() {
        let before = displays::connected(MONITOR_ID).unwrap();
        let mut display = VirtualDisplay::connect(Instant::now() + ADD_TIMEOUT).unwrap();
        // It gives up at once, before Windows shows the display.
        assert!(display.join_desktop(Instant::now()).is_err());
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
