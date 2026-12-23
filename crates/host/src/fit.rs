//! Adds a size to those of the virtual display, so that it fills a device without black bars.
//!
//! The driver reads its additional sizes from the registry when it starts. Changing them
//! takes administrator rights, so the window has another copy of this program do it.

use std::fmt;
use std::path::Path;
use std::time::Duration;

use windows::Win32::Foundation::{
    ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, HANDLE, HWND, WAIT_OBJECT_0,
};
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HSTRING, Owned, PCWSTR, w};

use crate::vdd::{self, VddError};

/// Its keys `0` to `4` hold one size each. Another program may have added some.
const SIZES_KEY: &str = r"SOFTWARE\Parsec\vdd";
const NAMES: [PCWSTR; 3] = [w!("width"), w!("height"), w!("hz")];
const HZ: u32 = 60;
const SIDE: std::ops::RangeInclusive<u32> = 640..=4096;
/// More than the other copy can take, unless Windows never answers it.
const ADMIN_TIMEOUT: Duration = Duration::from_secs(60);

/// Width, height and refresh rate of each additional size.
type Slots = [Option<(u32, u32, u32)>; 5];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FitError {
    /// The user did not give administrator rights.
    Declined,
    NotInstalled,
    /// Another program has a display of the driver, which would go away.
    InUse,
    Full,
    /// For a reason that the user can do nothing about.
    Failed,
    /// The size was added, but the driver does not know it yet.
    NotRestarted,
}

impl fmt::Display for FitError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            FitError::Declined => "ไม่ได้ปรับขนาด ใช้ต่อได้ตามปกติแต่จะมีแถบดำ",
            FitError::NotInstalled => return VddError::NotInstalled.fmt(f),
            FitError::InUse => {
                "ยังไม่ได้ปรับขนาด เพราะโปรแกรมอื่นใช้จอเสมือน Parsec อยู่ \
                ปิดโปรแกรมนั้นก่อน แล้วกด \"ปรับให้พอดีจอ\" อีกครั้ง"
            }
            FitError::Full => {
                "มีแถบดำ เพราะไดรเวอร์จอเสมือนมีขนาดที่เพิ่มไว้ครบ 5 ขนาดแล้ว จึงเพิ่มขนาดที่พอดีไม่ได้"
            }
            FitError::Failed => "ปรับขนาดไม่สำเร็จ ใช้ต่อได้ตามปกติแต่จะมีแถบดำ",
            FitError::NotRestarted => {
                "เพิ่มขนาดจอแล้ว แต่ไดรเวอร์จอเสมือนเริ่มใหม่ไม่สำเร็จ \
                รีสตาร์ตคอม แล้วกด \"เริ่ม\" อีกครั้ง"
            }
        })
    }
}

impl std::error::Error for FitError {}

impl FitError {
    /// How the other copy of this program tells the window. 1 is for wrong arguments, and
    /// 101 for a panic.
    const EXIT_CODES: [(u8, FitError); 5] = [
        (10, FitError::NotInstalled),
        (11, FitError::InUse),
        (12, FitError::Full),
        (13, FitError::Failed),
        (14, FitError::NotRestarted),
    ];

    pub fn exit_code(self) -> u8 {
        let code = Self::EXIT_CODES.iter().find(|(_, error)| *error == self);
        code.map_or(1, |(code, _)| *code)
    }

    fn from_exit_code(code: u32) -> FitError {
        let mut codes = Self::EXIT_CODES.iter();
        let error = codes.find(|(known, _)| u32::from(*known) == code);
        error.map_or(FitError::Failed, |(_, error)| *error)
    }
}

/// What can be done about black bars.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Remedy {
    /// Adding this size.
    Add((u32, u32)),
    /// All places for additional sizes are taken.
    Full,
    /// Nothing. The driver was given the size before, or the size is not allowed.
    Nothing,
}

/// For a device whose window has the size `window`.
pub fn remedy(window: (u32, u32)) -> Remedy {
    remedy_in(&read_slots(HKEY_LOCAL_MACHINE, SIZES_KEY), window)
}

fn remedy_in(slots: &windows::core::Result<Slots>, window: (u32, u32)) -> Remedy {
    let (Ok(slots), Some(size)) = (slots, display_size(window)) else {
        return Remedy::Nothing;
    };
    match choose_slots(slots, size) {
        None => Remedy::Full,
        Some(same) if same == *slots => Remedy::Nothing,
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

/// Reads `<width>x<height>`, and accepts only what the driver may be given.
pub fn parse_size(text: &str) -> Option<(u32, u32)> {
    let number = |text: &str| {
        // `parse` would also accept a plus sign.
        let plain = text.bytes().all(|b| b.is_ascii_digit());
        plain.then(|| text.parse().ok())?
    };
    let (width, height) = text.split_once('x')?;
    let size = (number(width)?, number(height)?);
    display_size(size).filter(|allowed| *allowed == size)
}

/// `current` with `wanted` in the first free place, or unchanged if it is there already.
/// `None` if all places are taken.
pub fn choose_slots(current: &Slots, wanted: (u32, u32)) -> Option<Slots> {
    let mut slots = *current;
    let is_wanted = |slot: &(u32, u32, u32)| (slot.0, slot.1) == wanted;
    if !slots.iter().flatten().any(is_wanted) {
        let free = slots.iter_mut().find(|slot| slot.is_none())?;
        *free = Some((wanted.0, wanted.1, HZ));
    }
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

/// Fills a place that has no values.
fn write_slot(
    root: HKEY,
    path: &str,
    index: usize,
    size: (u32, u32, u32),
) -> windows::core::Result<()> {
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
pub fn add_size(size: (u32, u32)) -> Result<(), FitError> {
    add_size_in(
        HKEY_LOCAL_MACHINE,
        SIZES_KEY,
        size,
        check_driver,
        vdd::restart,
    )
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
            Err(FitError::Failed)
        }
    }
}

/// `add_size`, with the registry key and the driver to use.
fn add_size_in(
    root: HKEY,
    path: &str,
    size: (u32, u32),
    check_driver: impl FnOnce() -> Result<(), FitError>,
    restart: impl FnOnce() -> anyhow::Result<()>,
) -> Result<(), FitError> {
    let failed = |e| {
        eprintln!("cannot change the driver's sizes: {e}");
        FitError::Failed
    };
    check_driver()?;
    let current = read_slots(root, path).map_err(failed)?;
    let slots = choose_slots(&current, size).ok_or(FitError::Full)?;
    for (index, slot) in slots.into_iter().enumerate() {
        if let Some(size) = slot.filter(|_| slot != current[index]) {
            write_slot(root, path, index, size).map_err(failed)?;
        }
    }
    restart().map_err(|e| {
        eprintln!("cannot restart the driver: {e:#}");
        FitError::NotRestarted
    })
}

/// Has another copy of this program do `add_size`. Windows asks the user first, in front of
/// the window `owner`. Returns when that copy has ended.
pub fn add_size_as_admin(size: (u32, u32), owner: Option<HWND>) -> Result<(), FitError> {
    let program = std::env::current_exe().map_err(|_| FitError::Failed)?;
    let arguments = format!("--fit-display {}x{}", size.0, size.1);
    match run(w!("runas"), &program, &arguments, owner, ADMIN_TIMEOUT)? {
        0 => Ok(()),
        code => Err(FitError::from_exit_code(code)),
    }
}

/// Runs `program` and waits for its exit code. When the time is up, only the restart of the
/// driver can be what takes so long.
fn run(
    verb: PCWSTR,
    program: &Path,
    arguments: &str,
    owner: Option<HWND>,
    timeout: Duration,
) -> Result<u32, FitError> {
    let failed = |e: windows::core::Error| {
        if e.code() == ERROR_CANCELLED.to_hresult() {
            return FitError::Declined;
        }
        eprintln!("cannot run {}: {e}", program.display());
        FitError::Failed
    };
    let (file, parameters) = (HSTRING::from(program), HSTRING::from(arguments));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // Without messages of its own, and finished when it returns: this thread may end.
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        hwnd: owner.unwrap_or_default(),
        lpVerb: verb,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: SW_HIDE.0,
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
    started.map_err(failed)?;
    if info.hProcess.is_invalid() {
        return Err(FitError::Failed);
    }
    // SAFETY: the handle is new, and nobody else closes it.
    let process: Owned<HANDLE> = unsafe { Owned::new(info.hProcess) };
    if unsafe { WaitForSingleObject(*process, timeout.as_millis() as u32) } != WAIT_OBJECT_0 {
        return Err(FitError::NotRestarted);
    }
    let mut code = 0;
    unsafe { GetExitCodeProcess(*process, &mut code) }.map_err(failed)?;
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const SIZE: (u32, u32) = (1528, 720);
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
        // With any refresh rate, because the display takes the one closest to 60.
        for hz in [60, 144] {
            let there = [None, OTHER, Some((1528, 720, hz)), None, None];
            assert_eq!(choose_slots(&there, SIZE), Some(there));
        }
        let full = [OTHER, OTHER, OTHER, OTHER, Some((1528, 720, 60))];
        assert_eq!(choose_slots(&full, SIZE), Some(full));
    }

    #[test]
    fn never_takes_a_place_that_is_in_use() {
        assert_eq!(choose_slots(&[OTHER; 5], SIZE), None);
        // One with values that make no sense is in use as well.
        assert_eq!(choose_slots(&[Some((0, 0, 0)); 5], SIZE), None);
    }

    #[test]
    fn accepts_only_two_plain_numbers_in_range() {
        assert_eq!(parse_size("1528x720"), Some((1528, 720)));
        assert_eq!(parse_size("4096x640"), Some((4096, 640)));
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
            "๑๕๒๘x๗๒๐",
        ] {
            assert_eq!(parse_size(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn offers_a_size_only_if_that_can_help() {
        let free = Ok([OTHER, None, None, None, None]);
        assert_eq!(remedy_in(&free, (1528, 720)), Remedy::Add(SIZE));
        // The driver's sizes are all wider than high.
        assert_eq!(remedy_in(&free, (720, 1528)), Remedy::Add(SIZE));
        assert_eq!(remedy_in(&free, (480, 800)), Remedy::Nothing);

        let there = Ok([OTHER, Some((1528, 720, 60)), None, None, None]);
        assert_eq!(remedy_in(&there, (720, 1528)), Remedy::Nothing);
        assert_eq!(remedy_in(&Ok([OTHER; 5]), SIZE), Remedy::Full);
        let unreadable = Err(ERROR_CANCELLED.into());
        assert_eq!(remedy_in(&unreadable, SIZE), Remedy::Nothing);
    }

    #[test]
    fn exit_codes_say_what_went_wrong() {
        for (_, error) in FitError::EXIT_CODES {
            assert_eq!(FitError::from_exit_code(error.exit_code().into()), error);
        }
        for unknown in [1, 101, 0xc000_0005] {
            assert_eq!(FitError::from_exit_code(unknown), FitError::Failed);
        }
    }

    #[test]
    fn says_what_happened_and_what_to_do() {
        for (error, text) in [
            (FitError::Declined, "ไม่ได้ปรับขนาด ใช้ต่อได้ตามปกติแต่จะมีแถบดำ"),
            (
                FitError::NotInstalled,
                "จอเสริมต้องใช้ไดรเวอร์ Parsec Virtual Display Driver ดูวิธีติดตั้งใน README",
            ),
            (
                FitError::InUse,
                "ยังไม่ได้ปรับขนาด เพราะโปรแกรมอื่นใช้จอเสมือน Parsec อยู่ ปิดโปรแกรมนั้นก่อน แล้วกด \"ปรับให้พอดีจอ\" อีกครั้ง",
            ),
            (
                FitError::Full,
                "มีแถบดำ เพราะไดรเวอร์จอเสมือนมีขนาดที่เพิ่มไว้ครบ 5 ขนาดแล้ว จึงเพิ่มขนาดที่พอดีไม่ได้",
            ),
            (FitError::Failed, "ปรับขนาดไม่สำเร็จ ใช้ต่อได้ตามปกติแต่จะมีแถบดำ"),
            (
                FitError::NotRestarted,
                "เพิ่มขนาดจอแล้ว แต่ไดรเวอร์จอเสมือนเริ่มใหม่ไม่สำเร็จ รีสตาร์ตคอม แล้วกด \"เริ่ม\" อีกครั้ง",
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
            restart: impl FnOnce() -> anyhow::Result<()>,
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
        let result = key.add(|| Ok(()), || anyhow::bail!("a test"));
        assert_eq!(result, Err(FitError::NotRestarted));
        assert_eq!(key.slots()[0], Some((1528, 720, 60)));
    }

    /// Without asking for more rights, which only the user can give.
    #[test]
    fn returns_the_exit_code_of_a_program() {
        let windows = std::env::var_os("WINDIR").unwrap();
        let cmd = Path::new(&windows).join(r"System32\cmd.exe");
        let exit = |arguments, timeout| run(w!("open"), &cmd, arguments, None, timeout);
        let long = Duration::from_secs(20);
        assert_eq!(exit("/c exit 12", long), Ok(12));
        assert_eq!(exit("/c exit 0", long), Ok(0));
        // Ends by itself soon after.
        let slow = exit("/c ping -n 2 127.0.0.1", Duration::from_millis(50));
        assert_eq!(slow, Err(FitError::NotRestarted));

        let missing = run(w!("open"), Path::new(r"C:\no such.exe"), "", None, long);
        assert_eq!(missing, Err(FitError::Failed));
    }
}
