//! Gets the driver for virtual displays from Parsec, and opens its installer, when the user asks for it.
//!
//! It is not installed with this program: it belongs to Parsec, and only the extended and the main
//! display need it.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

use windows::Win32::Foundation::HWND;
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

use crate::fit::{self, FitError};
use crate::platform_tools::{download, sha256};
use crate::say;
use crate::vdd;
use crate::words::Words;

/// The version that this program was tried with. Its signature is that of Parsec Cloud, Inc.
const URL: &str = "https://builds.parsec.app/vdd/parsec-vdd-0.45.0.0.exe";
const SIZE: u64 = 517_256;
const SHA256: &str = "e23332448fdaf5aa017cb308db5ef6855fac526a7ded05d80c039404126d5362";
const SETUP: &str = "parsec-vdd-0.45.0.0.exe";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// This many percent have arrived.
    Downloading(u8),
    /// Parsec's installer is open.
    Installing,
}

/// Returns when Parsec's installer has closed. Windows asks for administrator rights first, in front of
/// the window `owner`.
pub fn install(owner: Option<HWND>, progress: &dyn Fn(Step)) -> Result<(), String> {
    let work = std::env::temp_dir().join(format!("cast-driver-{}", std::process::id()));
    let result = install_from(&work, owner, progress);
    _ = fs::remove_dir_all(&work);
    result
}

fn install_from(work: &Path, owner: Option<HWND>, progress: &dyn Fn(Step)) -> Result<(), String> {
    fs::create_dir_all(work)
        .map_err(|e| say!("เขียนไฟล์ไม่ได้: {e}", "Writing the file failed: {e}"))?;
    download(URL, SETUP, SIZE, work, &|percent| {
        progress(Step::Downloading(percent));
    })?;
    let setup = work.join(SETUP);
    let _held = checked(&setup, SHA256)
        .map_err(|e| say!("เปิดไฟล์ไม่ได้: {e}", "Opening the file failed: {e}"))?
        .ok_or(Words(
            "ไฟล์ที่ได้มาไม่ตรงกับของ Parsec จึงไม่เปิด",
            "The file that arrived is not the one from Parsec, so it was not opened",
        ))?;
    progress(Step::Installing);
    match fit::run_setup(&setup, owner) {
        Ok(()) if vdd::is_installed() => Ok(()),
        Ok(()) | Err(FitError::Declined) => Err(Words(
            "ยังไม่ได้ติดตั้งไดรเวอร์ กดติดตั้งอีกครั้งได้",
            "The driver is not installed yet. You can start the installation again",
        )
        .into()),
        Err(e) => Err(say!(
            "เปิดตัวติดตั้งไม่ได้: {e}",
            "The installer did not open: {e}"
        )),
    }
}

/// The file, if it is the expected one. As long as it is held, nobody can put another in its place.
fn checked(path: &Path, expected: &str) -> io::Result<Option<File>> {
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .open(path)?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    file.rewind()?;
    Ok((sha256(&data) == expected).then_some(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_expected_file_is_opened_and_it_stays_as_it_is() {
        let path = std::env::temp_dir().join(format!("cast-checked-{}", std::process::id()));
        fs::write(&path, "abc").unwrap();
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(checked(&path, SHA256).unwrap().is_none());
        let held = checked(&path, abc).unwrap();
        assert!(held.is_some());
        assert!(fs::write(&path, "other").is_err());
        assert!(fs::remove_file(&path).is_err());
        drop(held);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    #[ignore = "downloads from Parsec"]
    fn parsec_still_has_the_file() {
        let work = std::env::temp_dir().join(format!("cast-parsec-{}", std::process::id()));
        fs::create_dir_all(&work).unwrap();
        download(URL, SETUP, SIZE, &work, &|_| {}).unwrap();
        assert!(checked(&work.join(SETUP), SHA256).unwrap().is_some());
        fs::remove_dir_all(work).unwrap();
    }
}
