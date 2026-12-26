//! NOAH shows its programs behind one icon beside the clock. It holds an event of Windows for each of them, and
//! this program hides its own icon for as long as that is there; it goes with NOAH, however NOAH ends. The names
//! are those in `noah-kit/src/together.rs`.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{CreateEventW, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
use windows::core::{PCWSTR, w};

const HELD: PCWSTR = w!(r"Local\app.noah.hub.tray.cast");
const OPEN: PCWSTR = w!(r"Local\app.noah.hub.open.cast");

/// Tells NOAH, until this program ends, that it is open and leaves its icon to NOAH.
pub fn announce() -> Option<HANDLE> {
    unsafe { CreateEventW(None, true, false, OPEN) }.ok()
}

/// Whether NOAH shows this program now.
pub fn is_held() -> bool {
    let event = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, HELD) };
    event
        .map(|event| unsafe { CloseHandle(event) }.is_ok())
        .is_ok()
}

fn folder() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|folder| PathBuf::from(folder).join("app.noah.hub"))
}

/// What the icon says, for NOAH to show.
pub fn say(text: &str) {
    if let Some(folder) = folder() {
        write(&folder, text);
    }
}

fn write(folder: &Path, text: &str) {
    let notes = folder.join("tray");
    // Without NOAH there is nobody to read it.
    if folder.is_dir() && std::fs::create_dir_all(&notes).is_ok() {
        _ = std::fs::write(notes.join("cast.txt"), text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_nothing_behind_without_noah() {
        let folder = std::env::temp_dir().join(format!("cast-together-{}", std::process::id()));
        write(&folder, "Cast");
        assert!(!folder.exists());
        std::fs::create_dir(&folder).unwrap();
        write(&folder, "Cast");
        let said = std::fs::read_to_string(folder.join("tray/cast.txt"));
        _ = std::fs::remove_dir_all(&folder);
        assert_eq!(said.unwrap(), "Cast");
    }
}
