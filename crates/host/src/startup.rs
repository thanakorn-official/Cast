//! Whether Windows opens this program, without its window, when the user signs in.

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};
use windows::core::{HSTRING, PCWSTR, Result, w};

const FOLDER: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
/// Also in the installer, which takes it away with the program.
const NAME: PCWSTR = w!("CastNoah");
/// What `main` understands.
pub const QUIET: &str = "--quiet";

pub fn is_on() -> bool {
    let kind: Option<*mut REG_VALUE_TYPE> = None;
    let found = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            FOLDER,
            NAME,
            RRF_RT_REG_SZ,
            kind,
            None,
            None,
        )
    };
    found == ERROR_SUCCESS
}

pub fn set(on: bool) -> Result<()> {
    if !on {
        return unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, FOLDER, NAME) }.ok();
    }
    let program = std::env::current_exe()?;
    let command = HSTRING::from(format!("\"{}\" {QUIET}", program.display()));
    // With the zero at the end.
    let size = (command.len() as u32 + 1) * 2;
    let from = Some(command.as_ptr().cast());
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, FOLDER, NAME, REG_SZ.0, from, size) }.ok()
}
