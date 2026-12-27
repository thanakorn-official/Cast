//! Whether Windows opens this program, without its window, when the user signs in.

use std::path::Path;

use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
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
    read(NAME).is_some()
}

/// The command that Windows runs under this name.
fn read(name: PCWSTR) -> Option<String> {
    let kind: Option<*mut REG_VALUE_TYPE> = None;
    let mut text = [0u16; 1024];
    let mut size = size_of_val(&text) as u32;
    let to = Some(text.as_mut_ptr().cast());
    let how = RRF_RT_REG_SZ;
    let found = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            FOLDER,
            name,
            how,
            kind,
            to,
            Some(&mut size),
        )
    };
    // Whatever is longer is still there.
    if found != ERROR_SUCCESS && found != ERROR_MORE_DATA {
        return None;
    }
    let text = text.split(|unit| *unit == 0).next().unwrap_or_default();
    Some(String::from_utf16_lossy(text))
}

pub fn set(on: bool) -> Result<()> {
    if !on {
        return delete(NAME);
    }
    let program = std::env::current_exe()?;
    let command = HSTRING::from(format!("\"{}\" {QUIET}", program.display()));
    // With the zero at the end.
    let size = (command.len() as u32 + 1) * 2;
    let from = Some(command.as_ptr().cast());
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, FOLDER, NAME, REG_SZ.0, from, size) }.ok()
}

fn delete(name: PCWSTR) -> Result<()> {
    unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, FOLDER, name) }.ok()
}

/// Where Windows opens `program`, it opens this one instead. Another program with that name stays.
pub fn take_over(name: &str, program: &Path) -> Result<()> {
    let name = HSTRING::from(name);
    let name = PCWSTR(name.as_ptr());
    match read(name) {
        Some(command) if is_of(&command, program) => {
            set(true)?;
            delete(name)
        }
        _ => Ok(()),
    }
}

fn is_of(command: &str, program: &Path) -> bool {
    let program = program.to_string_lossy().to_lowercase();
    let command = command.to_lowercase();
    let command = command.trim_start_matches('"');
    command
        .strip_prefix(&*program)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['"', ' ']))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_program_makes_room() {
        let program = Path::new(r"C:\Users\a b\Multi-Desk\multi-desk.exe");
        let is = |command| is_of(command, program);
        assert!(is(r#""C:\Users\a b\multi-desk\Multi-Desk.exe" --quiet"#));
        assert!(is(r"C:\Users\a b\Multi-Desk\multi-desk.exe"));
        assert!(!is(r#""D:\trial\multi-desk.exe" --quiet"#));
        assert!(!is(r"C:\Users\a b\Multi-Desk\multi-desk.exe2") && !is(""));
    }
}
