//! Adds a size to those of the virtual display, so that it fills a device without black bars.
//!
//! The driver reads its additional sizes from the registry when it starts. Changing them
//! takes administrator rights, so the window has another copy of this program do it.

use std::fmt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, HANDLE, HWND, WAIT_OBJECT_0,
};
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{SHOW_WINDOW_CMD, SW_HIDE, SW_SHOWNORMAL};
use windows::core::{HSTRING, Owned, PCWSTR, w};

use crate::say;
use crate::vdd::{self, RestartError, Unfitted, VddError};
use crate::words::Words;

/// Its keys `0` to `4` hold one size each. Another program may have added some.
const SIZES_KEY: &str = r"SOFTWARE\Parsec\vdd";
const NAMES: [PCWSTR; 3] = [w!("width"), w!("height"), w!("hz")];
/// For a size without a refresh rate.
const HZ: u32 = 60;
const RATES: std::ops::RangeInclusive<u32> = 30..=240;
const SIDE: std::ops::RangeInclusive<u32> = 640..=4096;
/// More than the other copy can take, unless Windows never answers it.
const ADMIN_TIMEOUT: Duration = Duration::from_secs(60);
/// For the window to end its session after the user has allowed the other copy.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(20);

/// Shutting down and switching on can bring back the driver as it was.
pub(crate) const RESTART: Words = Words(
    "รีสตาร์ตคอม (เลือก Restart ไม่ใช่ปิดแล้วเปิด)",
    "restart the PC (choose Restart, not off and on)",
);

// Where something can fail, as in `Fault::step`.
/// The window starts the other copy.
const START: u16 = 1;
const LOOK_FOR_USERS: u16 = 3;
const READ: u16 = 4;
const WRITE: u16 = 5;
const DISABLE: u16 = 6;
const ENABLE: u16 = 7;
const RUN: u16 = 8;
/// The window waits for the other copy.
const WAIT: u16 = 9;

/// Width, height and refresh rate.
pub type Size = (u32, u32, u32);

/// The additional ones.
type Slots = [Option<Size>; 5];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FitError {
    /// The user did not give administrator rights.
    Declined,
    NotInstalled,
    /// Another program has a display of the driver, which would go away.
    InUse,
    Full,
    /// For a reason that the user can do nothing about. The size was not added.
    Failed(Fault),
    /// The size was added, but the driver runs on without it.
    KeepsOldSizes(Fault),
    /// The size was added, but the driver is disabled now.
    LeftDisabled(Fault),
    /// The size was added, but the driver does not work now.
    NotRestarted(Fault),
}

/// Where fitting the display failed. The other copy has no console, so this is all that can
/// be known about it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Fault {
    step: u16,
    /// From Windows: a `CONFIGRET` or the problem of the device for the driver's steps,
    /// otherwise the low half of an `HRESULT`, which is a Win32 code. 0 if there is none.
    code: u16,
}

impl Fault {
    fn new(step: u16, code: u32) -> Fault {
        Fault {
            step,
            code: code as u16,
        }
    }

    fn packed(self) -> u32 {
        u32::from(self.step) << 16 | u32::from(self.code)
    }

    fn windows(step: u16, e: &windows::core::Error) -> Fault {
        Fault::new(step, e.code().0 as u32)
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&say!("(รหัส {}-{})", "(code {}-{})", self.step, self.code))
    }
}

impl fmt::Display for FitError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let text = match self {
            FitError::Declined => say!(
                "ไม่ได้ปรับขนาด ใช้ต่อได้ตามปกติแต่จะมีแถบดำ",
                "The size was not changed. Everything works, with black bars"
            ),
            FitError::NotInstalled => return VddError::NotInstalled.fmt(f),
            FitError::InUse => say!(
                "ยังไม่ได้ปรับขนาด เพราะโปรแกรมอื่นใช้จอเสมือน Parsec อยู่ \
                ปิดโปรแกรมนั้นก่อน แล้วกด \"ปรับให้พอดีจอ\" อีกครั้ง",
                "The size was not changed, because another program uses the Parsec display. \
                Close that program and press \"Fit to the screen\" again"
            ),
            FitError::Full => say!(
                "มีแถบดำ เพราะไดรเวอร์จอเสมือนมีขนาดที่เพิ่มไว้ครบ 5 ขนาดแล้ว จึงเพิ่มขนาดที่พอดีไม่ได้",
                "There are black bars: the display driver already has its 5 extra sizes, so no fitting one can be added"
            ),
            FitError::Failed(fault) => say!(
                "ปรับขนาดไม่สำเร็จ {fault} ใช้ต่อได้ตามปกติแต่จะมีแถบดำ",
                "Changing the size failed {fault}. Everything works, with black bars"
            ),
            FitError::KeepsOldSizes(fault) => say!(
                "เพิ่มขนาดจอแล้ว แต่ไดรเวอร์ยังใช้ขนาดชุดเดิม {fault} \
                ใช้ต่อได้ตามปกติแต่จะมีแถบดำ ถ้าต้องการให้พอดีจอ ให้{RESTART}",
                "The size was added, but the driver still uses the old ones {fault}. \
                Everything works, with black bars. To make it fit, {RESTART}"
            ),
            FitError::LeftDisabled(fault) => say!(
                "เพิ่มขนาดจอแล้ว แต่ไดรเวอร์จอเสมือนเริ่มใหม่ไม่สำเร็จ และตอนนี้ถูกปิดอยู่ {fault} \
                {RESTART} แล้วกด \"เริ่ม\" อีกครั้ง ระหว่างนี้ใช้แบบแสดงซ้ำได้",
                "The size was added, but the display driver did not start again and is off now {fault}. \
                To use it, {RESTART}, then press \"Start\". Until then you can duplicate the screen"
            ),
            FitError::NotRestarted(fault) => say!(
                "เพิ่มขนาดจอแล้ว แต่ไดรเวอร์จอเสมือนเริ่มใหม่ไม่สำเร็จ {fault} \
                {RESTART} แล้วกด \"เริ่ม\" อีกครั้ง ระหว่างนี้ใช้แบบแสดงซ้ำได้",
                "The size was added, but the display driver did not start again {fault}. \
                To use it, {RESTART}, then press \"Start\". Until then you can duplicate the screen"
            ),
        };
        f.write_str(&text)
    }
}

impl std::error::Error for FitError {}

impl FitError {
    /// The thread that waits for the other copy panicked.
    pub const PANICKED: FitError = FitError::Failed(Fault {
        step: START,
        code: 101,
    });

    /// How the other copy of this program tells the window: the step in the high half and the
    /// code in the low one. Without a step, 1 is for wrong arguments and 101 for a panic.
    pub fn exit_code(self) -> u32 {
        match self {
            FitError::NotInstalled => 10,
            FitError::InUse => 11,
            FitError::Full => 12,
            FitError::Failed(fault)
            | FitError::KeepsOldSizes(fault)
            | FitError::LeftDisabled(fault)
            | FitError::NotRestarted(fault) => fault.packed(),
            // Only the window can know this.
            FitError::Declined => 1,
        }
    }

    pub fn from_exit_code(exit_code: u32) -> FitError {
        let fault = Fault::new((exit_code >> 16) as u16, exit_code);
        match (exit_code, fault.step) {
            (10, _) => FitError::NotInstalled,
            (11, _) => FitError::InUse,
            (12, _) => FitError::Full,
            (_, DISABLE) => FitError::KeepsOldSizes(fault),
            (_, ENABLE) => FitError::LeftDisabled(fault),
            (_, RUN) => FitError::NotRestarted(fault),
            _ => FitError::Failed(fault),
        }
    }
}

/// What can be done about black bars, or about a display that is slower than the device.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Remedy {
    /// Adding this size.
    Add(Size),
    /// All places for additional sizes are taken.
    Full,
    /// Restarting the PC, perhaps: the driver was given this size before.
    Registered,
    /// Nothing: the size is not allowed, or nobody can tell which ones there are.
    Nothing,
}

pub fn remedy(unfitted: Unfitted) -> Remedy {
    remedy_in(&read_slots(HKEY_LOCAL_MACHINE, SIZES_KEY), unfitted)
}

fn remedy_in(slots: &windows::core::Result<Slots>, unfitted: Unfitted) -> Remedy {
    let Unfitted { window, hz, .. } = unfitted;
    let (Ok(slots), Some((width, height))) = (slots, display_size(window)) else {
        return Remedy::Nothing;
    };
    let size = (width, height, hz.clamp(*RATES.start(), *RATES.end()));
    match choose_slots(slots, size) {
        None => Remedy::Full,
        Some(same) if same == *slots => Remedy::Registered,
        Some(_) => Remedy::Add(size),
    }
}

/// The size of a display that fills `window` in either direction, if it is allowed. The
/// driver's displays are at least as wide as they are high, and then turned.
fn display_size(window: (u32, u32)) -> Option<(u32, u32)> {
    let (width, height) = (window.0.max(window.1), window.0.min(window.1));
    let allowed = |side: u32| SIDE.contains(&side) && side.is_multiple_of(2);
    (allowed(width) && allowed(height)).then_some((width, height))
}

/// Reads `<width>x<height>` or `<width>x<height>@<refresh rate>`, and accepts only what the
/// driver may be given.
pub fn parse_size(text: &str) -> Option<Size> {
    let number = |text: &str| {
        // `parse` would also accept a plus sign.
        let plain = text.bytes().all(|b| b.is_ascii_digit());
        plain.then(|| text.parse().ok())?
    };
    let (text, hz) = match text.split_once('@') {
        Some((text, hz)) => (text, number(hz)?),
        None => (text, HZ),
    };
    let (width, height) = text.split_once('x')?;
    let size = (number(width)?, number(height)?);
    let is_allowed = display_size(size) == Some(size) && RATES.contains(&hz);
    is_allowed.then_some((size.0, size.1, hz))
}

/// `current` with `wanted` in the first free place, or unchanged if it is there already, at
/// least as fast. A slower one of the same size is made faster, because the display would only
/// ever use the faster one. `None` if all places are taken.
pub fn choose_slots(current: &Slots, wanted: Size) -> Option<Slots> {
    let mut slots = *current;
    let has_size = |slot: &Size| (slot.0, slot.1) == (wanted.0, wanted.1);
    if slots
        .iter()
        .flatten()
        .any(|s| has_size(s) && s.2 >= wanted.2)
    {
        return Some(slots);
    }
    let slower = slots.iter().position(|s| s.as_ref().is_some_and(has_size));
    let place = slower.or_else(|| slots.iter().position(Option::is_none))?;
    slots[place] = Some(wanted);
    Some(slots)
}

fn read_slots(root: HKEY, path: &str) -> windows::core::Result<Slots> {
    let mut slots = Slots::default();
    for (index, slot) in slots.iter_mut().enumerate() {
        let path = HSTRING::from(format!(r"{path}\{index}"));
        let mut key = HKEY::default();
        let result = unsafe { RegOpenKeyExW(root, &path, None, KEY_QUERY_VALUE, &mut key) };
        if result == ERROR_FILE_NOT_FOUND {
            continue;
        }
        result.ok()?;
        // SAFETY: the key is new, and nobody else closes it.
        let key = unsafe { Owned::new(key) };
        let mut values = 0;
        let count = Some(&raw mut values);
        unsafe {
            RegQueryInfoKeyW(
                *key, None, None, None, None, None, None, count, None, None, None, None,
            )
        }
        .ok()?;
        // Whatever is in there is not ours to replace, even if it is no size.
        if values > 0 {
            let [width, height, hz] = NAMES.map(|name| read_number(*key, name).unwrap_or(0));
            *slot = Some((width, height, hz));
        }
    }
    Ok(slots)
}

fn read_number(key: HKEY, name: PCWSTR) -> windows::core::Result<u32> {
    let mut number = 0u32;
    let mut size = size_of_val(&number) as u32;
    let data = Some((&raw mut number).cast());
    unsafe {
        RegGetValueW(
            key,
            None,
            name,
            RRF_RT_REG_DWORD,
            None,
            data,
            Some(&mut size),
        )
    }
    .ok()?;
    Ok(number)
}

fn write_slot(root: HKEY, path: &str, index: usize, size: Size) -> windows::core::Result<()> {
    let path = HSTRING::from(format!(r"{path}\{index}"));
    let mut key = HKEY::default();
    unsafe {
        RegCreateKeyExW(
            root,
            &path,
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
    }
    .ok()?;
    // SAFETY: the key is new, and nobody else closes it.
    let key = unsafe { Owned::new(key) };
    for (name, number) in NAMES.into_iter().zip([size.0, size.1, size.2]) {
        let data = number.to_le_bytes();
        let result = unsafe { RegSetValueExW(*key, name, None, REG_DWORD, Some(&data)) };
        if let Err(e) = result.ok() {
            // Half a size would only take up the place.
            for name in NAMES {
                _ = unsafe { RegDeleteValueW(*key, name) };
            }
            return Err(e);
        }
    }
    Ok(())
}

/// Adds `size` and restarts the driver, which takes administrator rights. Can take several
/// seconds.
pub fn add_size(size: Size) -> Result<(), FitError> {
    add_size_in(
        HKEY_LOCAL_MACHINE,
        SIZES_KEY,
        size,
        wait_for_driver,
        vdd::restart,
    )
}

/// The window ends its session only after the user has allowed this copy, because the question
/// may be on the display of that session.
fn wait_for_driver() -> Result<(), FitError> {
    let deadline = Instant::now() + RELEASE_TIMEOUT;
    loop {
        match check_driver() {
            Err(FitError::InUse) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

/// Whether the driver can be restarted without closing the display of another program.
fn check_driver() -> Result<(), FitError> {
    if !vdd::is_installed() {
        return Err(FitError::NotInstalled);
    }
    match vdd::is_in_use() {
        Ok(false) => Ok(()),
        Ok(true) => Err(FitError::InUse),
        Err(e) => {
            eprintln!("cannot tell whether the driver is in use: {e:#}");
            let code = e.downcast_ref::<windows::core::Error>();
            Err(FitError::Failed(
                code.map_or(Fault::new(LOOK_FOR_USERS, 0), |e| {
                    Fault::windows(LOOK_FOR_USERS, e)
                }),
            ))
        }
    }
}

/// `add_size`, with the registry key and the driver to use.
fn add_size_in(
    root: HKEY,
    path: &str,
    size: Size,
    check_driver: impl FnOnce() -> Result<(), FitError>,
    restart: impl FnOnce() -> Result<(), RestartError>,
) -> Result<(), FitError> {
    let failed = |step| {
        move |e| {
            eprintln!("cannot change the driver's sizes: {e}");
            FitError::Failed(Fault::windows(step, &e))
        }
    };
    check_driver()?;
    let current = read_slots(root, path).map_err(failed(READ))?;
    let slots = choose_slots(&current, size).ok_or(FitError::Full)?;
    for (index, slot) in slots.into_iter().enumerate() {
        if let Some(size) = slot.filter(|_| slot != current[index]) {
            write_slot(root, path, index, size).map_err(failed(WRITE))?;
        }
    }
    restart().map_err(|e| match e {
        RestartError::StillRunning(code) => FitError::KeepsOldSizes(Fault::new(DISABLE, code)),
        RestartError::Disabled(code) => FitError::LeftDisabled(Fault::new(ENABLE, code)),
        RestartError::NotStarted(code) => FitError::NotRestarted(Fault::new(RUN, code)),
    })
}

/// Another copy of this program that does `add_size`.
pub struct Helper(Owned<HANDLE>);

// SAFETY: any thread may use the handle of a process.
unsafe impl Send for Helper {}

impl Helper {
    /// Returns when that copy has ended. It waits until the driver's displays are gone.
    pub fn wait(self) -> Result<(), FitError> {
        match exit_code(&self.0, ADMIN_TIMEOUT)? {
            0 => Ok(()),
            code => Err(FitError::from_exit_code(code)),
        }
    }
}

/// Windows asks the user first, in front of the window `owner`. Returns when they have
/// answered.
pub fn ask_admin(size: Size, owner: Option<HWND>) -> Result<Helper, FitError> {
    let program = std::env::current_exe().map_err(|e| {
        let code = e.raw_os_error().unwrap_or_default();
        FitError::Failed(Fault::new(START, code as u32))
    })?;
    let arguments = format!("--fit-display {}x{}@{}", size.0, size.1, size.2);
    launch(w!("runas"), &program, &arguments, SW_HIDE, owner).map(Helper)
}

/// Runs a copy of this program as administrator, and returns how it ended. Windows asks the user first, in
/// front of the window `owner`.
pub fn as_admin(arguments: &str, owner: Option<HWND>) -> Result<u32, FitError> {
    let program = std::env::current_exe().map_err(|e| {
        let code = e.raw_os_error().unwrap_or_default();
        FitError::Failed(Fault::new(START, code as u32))
    })?;
    let process = launch(w!("runas"), &program, arguments, SW_HIDE, owner)?;
    exit_code(&process, ADMIN_TIMEOUT)
}

/// Opens an installer, which asks for administrator rights by itself, and waits until it has closed.
pub(crate) fn run_setup(setup: &Path, owner: Option<HWND>) -> Result<(), FitError> {
    let process = launch(w!("open"), setup, "", SW_SHOWNORMAL, owner)?;
    unsafe { WaitForSingleObject(*process, INFINITE) };
    Ok(())
}

fn cannot_run(e: windows::core::Error) -> FitError {
    if e.code() == ERROR_CANCELLED.to_hresult() {
        return FitError::Declined;
    }
    eprintln!("cannot run another program: {e}");
    FitError::Failed(Fault::windows(START, &e))
}

fn launch(
    verb: PCWSTR,
    program: &Path,
    arguments: &str,
    show: SHOW_WINDOW_CMD,
    owner: Option<HWND>,
) -> Result<Owned<HANDLE>, FitError> {
    let (file, parameters) = (HSTRING::from(program), HSTRING::from(arguments));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // Without messages of its own, and finished when it returns: this thread may end.
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd: owner.unwrap_or_default(),
        lpVerb: verb,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: show.0,
        ..Default::default()
    };
    let started = unsafe {
        // The shell may need it.
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let started = ShellExecuteExW(&mut info);
        if com.is_ok() {
            CoUninitialize();
        }
        started
    };
    started.map_err(cannot_run)?;
    if info.hProcess.is_invalid() {
        return Err(FitError::Failed(Fault::new(START, 0)));
    }
    // SAFETY: the handle is new, and nobody else closes it.
    Ok(unsafe { Owned::new(info.hProcess) })
}

/// When the time is up, only the restart of the driver can be what takes so long.
fn exit_code(process: &Owned<HANDLE>, timeout: Duration) -> Result<u32, FitError> {
    let waited = unsafe { WaitForSingleObject(**process, timeout.as_millis() as u32) };
    if waited != WAIT_OBJECT_0 {
        return Err(FitError::NotRestarted(Fault::new(WAIT, waited.0)));
    }
    let mut code = 0;
    unsafe { GetExitCodeProcess(**process, &mut code) }.map_err(cannot_run)?;
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    use windows::Win32::Foundation::ERROR_ACCESS_DENIED;

    const SIZE: Size = (1528, 720, 60);
    const OTHER: Option<(u32, u32, u32)> = Some((1234, 566, 75));

    #[test]
    fn takes_the_first_free_place() {
        let added = Some((1528, 720, 60));
        assert_eq!(
            choose_slots(&[None; 5], SIZE),
            Some([added, None, None, None, None])
        );
        assert_eq!(
            choose_slots(&[OTHER, None, OTHER, None, None], SIZE),
            Some([OTHER, added, OTHER, None, None])
        );
    }

    #[test]
    fn a_size_that_is_there_already_changes_nothing() {
        // Or a faster one, which the display can use as well.
        for hz in [60, 144] {
            let there = [None, OTHER, Some((1528, 720, hz)), None, None];
            assert_eq!(choose_slots(&there, SIZE), Some(there));
        }
        let full = [OTHER, OTHER, OTHER, OTHER, Some((1528, 720, 60))];
        assert_eq!(choose_slots(&full, SIZE), Some(full));
    }

    /// Otherwise a phone with 90 Hz would stay at the 60 that an older version has written.
    #[test]
    fn a_size_that_is_too_slow_is_made_faster_in_its_place() {
        let slow = Some((1528, 720, 60));
        let fast = Some((1528, 720, 90));
        for others in [None, OTHER] {
            let there = [others, slow, others, others, others];
            let better = [others, fast, others, others, others];
            assert_eq!(choose_slots(&there, (1528, 720, 90)), Some(better));
        }
    }

    #[test]
    fn never_takes_a_place_that_is_in_use() {
        assert_eq!(choose_slots(&[OTHER; 5], SIZE), None);
        // One with values that make no sense is in use as well.
        assert_eq!(choose_slots(&[Some((0, 0, 0)); 5], SIZE), None);
    }

    #[test]
    fn accepts_only_two_plain_numbers_in_range() {
        assert_eq!(parse_size("1528x720"), Some((1528, 720, 60)));
        assert_eq!(parse_size("4096x640"), Some((4096, 640, 60)));
        assert_eq!(parse_size("2400x1080@90"), Some((2400, 1080, 90)));
        for wrong in [
            "0x0",
            "99999x10",
            "abc",
            "",
            "x",
            "1528",
            "1528x",
            "x720",
            "1528x720x60",
            "+1528x720",
            "-1528x720",
            " 1528x720",
            "1528x720 ",
            "1528X720",
            "1528x638",
            "4098x720",
            "1528.0x720",
            "4294968824x720",
            "1527x720",
            "1528x719",
            "720x1528",
            "1528x720@",
            "1528x720@0",
            "1528x720@9000",
            "1528x720@+90",
            "@90",
            "๑๕๒๘x๗๒๐",
        ] {
            assert_eq!(parse_size(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn offers_a_size_only_if_that_can_help() {
        let free = Ok([OTHER, None, None, None, None]);
        let remedy = |slots: &_, window| {
            let (hz, bars) = (60, true);
            remedy_in(slots, Unfitted { window, hz, bars })
        };
        let window = (1528, 720);
        assert_eq!(remedy(&free, window), Remedy::Add(SIZE));
        // The driver's sizes are all wider than high.
        assert_eq!(remedy(&free, (720, 1528)), Remedy::Add(SIZE));
        assert_eq!(remedy(&free, (480, 800)), Remedy::Nothing);

        let there = Ok([OTHER, Some((1528, 720, 60)), None, None, None]);
        assert_eq!(remedy(&there, (720, 1528)), Remedy::Registered);
        assert_eq!(remedy(&Ok([OTHER; 5]), window), Remedy::Full);
        let unreadable = Err(ERROR_CANCELLED.into());
        assert_eq!(remedy(&unreadable, window), Remedy::Nothing);

        // It is there, but slower than the device.
        let faster = Unfitted {
            window,
            hz: 90,
            bars: false,
        };
        assert_eq!(remedy_in(&there, faster), Remedy::Add((1528, 720, 90)));
    }

    #[test]
    fn exit_codes_say_what_went_wrong() {
        let fault = Fault::new;
        for error in [
            FitError::NotInstalled,
            FitError::InUse,
            FitError::Full,
            FitError::Failed(fault(LOOK_FOR_USERS, 0)),
            FitError::Failed(fault(READ, 5)),
            FitError::Failed(fault(WRITE, 5)),
            FitError::KeepsOldSizes(fault(DISABLE, 23)),
            FitError::LeftDisabled(fault(ENABLE, 34)),
            FitError::NotRestarted(fault(RUN, 0)),
        ] {
            assert_eq!(FitError::from_exit_code(error.exit_code()), error);
        }
        let refused = FitError::KeepsOldSizes(fault(DISABLE, 23));
        assert_eq!(refused.exit_code(), 6 << 16 | 23);
        // Wrong arguments, a panic and a crash. Success is never taken for one of them.
        for (code, text) in [(1, "0-1"), (101, "0-101"), (0xc000_0005, "49152-5")] {
            let error = FitError::from_exit_code(code);
            assert!(matches!(error, FitError::Failed(_)), "{error:?}");
            assert!(error.to_string().contains(&format!("(รหัส {text})")));
        }
    }

    #[test]
    fn a_fault_has_the_code_of_the_error() {
        let denied = windows::core::Error::from(ERROR_ACCESS_DENIED);
        assert_eq!(Fault::windows(WRITE, &denied).to_string(), "(รหัส 5-5)");
    }

    #[test]
    fn says_what_happened_and_what_to_do() {
        for (error, text) in [
            (FitError::Declined, "ไม่ได้ปรับขนาด ใช้ต่อได้ตามปกติแต่จะมีแถบดำ"),
            (
                FitError::NotInstalled,
                "จอเสริมต้องใช้ไดรเวอร์ Parsec Virtual Display Driver กด \"ติดตั้งไดรเวอร์\" ในหน้าต่าง Cast",
            ),
            (
                FitError::InUse,
                "ยังไม่ได้ปรับขนาด เพราะโปรแกรมอื่นใช้จอเสมือน Parsec อยู่ ปิดโปรแกรมนั้นก่อน แล้วกด \"ปรับให้พอดีจอ\" อีกครั้ง",
            ),
            (
                FitError::Full,
                "มีแถบดำ เพราะไดรเวอร์จอเสมือนมีขนาดที่เพิ่มไว้ครบ 5 ขนาดแล้ว จึงเพิ่มขนาดที่พอดีไม่ได้",
            ),
            (
                FitError::Failed(Fault::new(WRITE, 5)),
                "ปรับขนาดไม่สำเร็จ (รหัส 5-5) ใช้ต่อได้ตามปกติแต่จะมีแถบดำ",
            ),
            (
                FitError::KeepsOldSizes(Fault::new(DISABLE, 23)),
                "เพิ่มขนาดจอแล้ว แต่ไดรเวอร์ยังใช้ขนาดชุดเดิม (รหัส 6-23) ใช้ต่อได้ตามปกติแต่จะมีแถบดำ ถ้าต้องการให้พอดีจอ ให้รีสตาร์ตคอม (เลือก Restart ไม่ใช่ปิดแล้วเปิด)",
            ),
            (
                FitError::LeftDisabled(Fault::new(ENABLE, 34)),
                "เพิ่มขนาดจอแล้ว แต่ไดรเวอร์จอเสมือนเริ่มใหม่ไม่สำเร็จ และตอนนี้ถูกปิดอยู่ (รหัส 7-34) รีสตาร์ตคอม (เลือก Restart ไม่ใช่ปิดแล้วเปิด) แล้วกด \"เริ่ม\" อีกครั้ง ระหว่างนี้ใช้แบบแสดงซ้ำได้",
            ),
            (
                FitError::NotRestarted(Fault::new(RUN, 10)),
                "เพิ่มขนาดจอแล้ว แต่ไดรเวอร์จอเสมือนเริ่มใหม่ไม่สำเร็จ (รหัส 8-10) รีสตาร์ตคอม (เลือก Restart ไม่ใช่ปิดแล้วเปิด) แล้วกด \"เริ่ม\" อีกครั้ง ระหว่างนี้ใช้แบบแสดงซ้ำได้",
            ),
        ] {
            assert_eq!(error.to_string(), text);
        }
    }

    /// A key of the current user, which stands in for that of the driver.
    struct TestKey(String);

    impl TestKey {
        fn new(test: &str) -> TestKey {
            let key = TestKey(format!(
                r"Software\CastNoah test {test} {}",
                std::process::id()
            ));
            key.remove();
            key
        }

        fn remove(&self) {
            let path = HSTRING::from(&self.0);
            _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &path) };
        }

        fn slots(&self) -> Slots {
            read_slots(HKEY_CURRENT_USER, &self.0).unwrap()
        }

        fn write(&self, index: usize, size: (u32, u32, u32)) {
            write_slot(HKEY_CURRENT_USER, &self.0, index, size).unwrap();
        }

        fn delete_value(&self, index: usize, name: PCWSTR) {
            let path = HSTRING::from(format!(r"{}\{index}", self.0));
            let mut key = HKEY::default();
            unsafe {
                RegOpenKeyExW(HKEY_CURRENT_USER, &path, None, KEY_SET_VALUE, &mut key)
                    .ok()
                    .unwrap();
                let key = Owned::new(key);
                RegDeleteValueW(*key, name).ok().unwrap();
            }
        }

        fn add(
            &self,
            check_driver: impl FnOnce() -> Result<(), FitError>,
            restart: impl FnOnce() -> Result<(), RestartError>,
        ) -> Result<(), FitError> {
            add_size_in(HKEY_CURRENT_USER, &self.0, SIZE, check_driver, restart)
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            self.remove();
        }
    }

    #[test]
    fn reads_back_what_it_writes() {
        let key = TestKey::new("read");
        assert_eq!(key.slots(), [None; 5], "the key does not exist");
        key.write(1, (1528, 720, 60));
        key.write(4, (2000, 1200, 75));
        let expected = [
            None,
            Some((1528, 720, 60)),
            None,
            None,
            Some((2000, 1200, 75)),
        ];
        assert_eq!(key.slots(), expected);
    }

    #[test]
    fn a_place_with_any_value_is_in_use() {
        let key = TestKey::new("partial");
        key.write(0, (1528, 720, 60));
        key.delete_value(0, w!("width"));
        assert_eq!(key.slots()[0], Some((0, 720, 60)));
        key.delete_value(0, w!("height"));
        key.delete_value(0, w!("hz"));
        assert_eq!(key.slots()[0], None);
    }

    #[test]
    fn adds_the_size_before_the_driver_restarts() {
        let key = TestKey::new("add");
        key.write(0, (1234, 566, 75));
        let expected = [OTHER, Some((1528, 720, 60)), None, None, None];
        // The second time it is there already.
        for _ in 0..2 {
            let restarted = Cell::new(false);
            let restart = || {
                assert_eq!(key.slots(), expected);
                restarted.set(true);
                Ok(())
            };
            assert_eq!(key.add(|| Ok(()), restart), Ok(()));
            assert!(restarted.get());
            assert_eq!(key.slots(), expected);
        }
    }

    #[test]
    fn changes_nothing_if_the_driver_cannot_restart_now() {
        let key = TestKey::new("refuse");
        for error in [FitError::InUse, FitError::NotInstalled] {
            let result = key.add(|| Err(error), || panic!("restarted"));
            assert_eq!(result, Err(error));
            assert_eq!(key.slots(), [None; 5]);
        }
    }

    #[test]
    fn changes_nothing_if_all_places_are_taken() {
        let key = TestKey::new("full");
        for index in 0..5 {
            key.write(index, (1234, 566, 75));
        }
        let result = key.add(|| Ok(()), || panic!("restarted"));
        assert_eq!(result, Err(FitError::Full));
        assert_eq!(key.slots(), [OTHER; 5]);
    }

    #[test]
    fn says_so_if_the_driver_does_not_restart() {
        let key = TestKey::new("restart");
        for (left, expected) in [
            (
                RestartError::StillRunning(23),
                FitError::KeepsOldSizes(Fault::new(DISABLE, 23)),
            ),
            (
                RestartError::Disabled(34),
                FitError::LeftDisabled(Fault::new(ENABLE, 34)),
            ),
            (
                RestartError::NotStarted(10),
                FitError::NotRestarted(Fault::new(RUN, 10)),
            ),
        ] {
            assert_eq!(key.add(|| Ok(()), || Err(left)), Err(expected));
            assert_eq!(key.slots()[0], Some((1528, 720, 60)));
        }
    }

    /// Without asking for more rights, which only the user can give.
    #[test]
    fn returns_the_exit_code_of_a_program() {
        let windows = std::env::var_os("WINDIR").unwrap();
        let cmd = Path::new(&windows).join(r"System32\cmd.exe");
        let exit = |arguments, timeout| {
            exit_code(
                &launch(w!("open"), &cmd, arguments, SW_HIDE, None)?,
                timeout,
            )
        };
        let long = Duration::from_secs(20);
        assert_eq!(exit("/c exit 12", long), Ok(12));
        assert_eq!(exit("/c exit 0", long), Ok(0));
        // More than the 8 bits of other systems.
        let refused = FitError::KeepsOldSizes(Fault::new(DISABLE, 23));
        let arguments = format!("/c exit {}", refused.exit_code());
        assert_eq!(exit(&arguments, long), Ok(refused.exit_code()));
        // Ends by itself soon after.
        let slow = exit("/c ping -n 2 127.0.0.1", Duration::from_millis(50));
        let timeout = Fault::new(WAIT, 258);
        assert_eq!(slow, Err(FitError::NotRestarted(timeout)));

        let missing = launch(w!("open"), Path::new(r"C:\no such.exe"), "", SW_HIDE, None);
        let not_found = Fault::new(START, 2);
        assert_eq!(missing.err(), Some(FitError::Failed(not_found)));
    }
}
