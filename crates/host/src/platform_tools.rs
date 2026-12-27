//! Gets `adb` for a PC that has none: Google's Platform-Tools, from Google, into the folder where
//! Android Studio would put them, so that other programs find them too.
//!
//! Downloading and unpacking are left to the `curl` and `tar` that come with Windows.

use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};

use crate::adb::{Adb, sdk_folder};
use crate::say;
use crate::words::Words;

/// A fixed version, so that what arrives can be checked. The SHA-1 that Google publishes for it in
/// https://dl.google.com/android/repository/repository2-3.xml is
/// 7fea85bc18d0480bc81d3603952d666f49496e5a.
const URL: &str = "https://dl.google.com/android/repository/platform-tools_r37.0.3-win.zip";
const SIZE: u64 = 8_188_601;
const SHA256: &str = "89d108360a3bf2924d3bea837239edaccc22fd6ff5befd3787c4348a9fe4f09d";

const ZIP: &str = "platform-tools.zip";
/// The folder inside the archive.
const FOLDER: &str = "platform-tools";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const LONGEST: Duration = Duration::from_secs(15 * 60);

/// Downloads `adb` unless this PC has it. `progress` is told how many percent have arrived.
pub fn fetch(progress: &dyn Fn(u8)) -> Result<(), String> {
    if Adb::locate().is_ok() {
        return Ok(());
    }
    let sdk = sdk_folder().ok_or(Words(
        "ไม่พบโฟลเดอร์ข้อมูลของผู้ใช้",
        "Your data folder was not found",
    ))?;
    // Beside its final place, so that the files only have to be renamed.
    let work = sdk.join(format!(".castnoah-{}", std::process::id()));
    let result = fetch_into(&sdk, &work, progress);
    _ = fs::remove_dir_all(&work);
    result
}

fn fetch_into(sdk: &Path, work: &Path, progress: &dyn Fn(u8)) -> Result<(), String> {
    let on_disk = |e: io::Error| say!("เขียนไฟล์ไม่ได้: {e}", "Writing the file failed: {e}");
    fs::create_dir_all(work).map_err(on_disk)?;
    let zip = work.join(ZIP);
    download(URL, ZIP, SIZE, work, progress)?;
    if sha256(&fs::read(&zip).map_err(on_disk)?) != SHA256 {
        return Err(Words(
            "ไฟล์ที่ได้มาไม่ตรงกับของ Google จึงไม่ใช้",
            "The file that arrived is not the one from Google, so it is not used",
        )
        .into());
    }
    run("tar.exe", &["-xf", ZIP], work, &|| {})
        .map_err(|e| say!("แตกไฟล์ไม่สำเร็จ: {e}", "Unpacking failed: {e}"))?;
    place(&work.join(FOLDER), &sdk.join(FOLDER)).map_err(on_disk)
}

/// Gets a file of `size` bytes into `folder`. `progress` is told how many percent have arrived.
pub(crate) fn download(
    url: &str,
    name: &str,
    size: u64,
    folder: &Path,
    progress: &dyn Fn(u8),
) -> Result<(), String> {
    progress(0);
    let args = [
        // Not what the user has set for their own use of `curl`.
        "--disable",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--connect-timeout",
        "20",
        // Gives up when hardly anything has arrived for half a minute.
        "--speed-limit",
        "1000",
        "--speed-time",
        "30",
        "--output",
        name,
        url,
    ];
    let file = folder.join(name);
    run("curl.exe", &args, folder, &|| {
        let arrived = fs::metadata(&file).map_or(0, |file| file.len());
        progress((arrived.min(size) * 100 / size) as u8);
    })
    .map_err(|e| say!("ดาวน์โหลดไม่สำเร็จ: {e}", "The download failed: {e}"))
}

/// Moves the files to where they belong. `adb.exe` goes last: it is what others look for, and it does
/// not run without the rest.
fn place(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    let mut files: Vec<PathBuf> = fs::read_dir(from)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<_>>()?;
    files.sort_by_key(|file| file.ends_with("adb.exe"));
    for file in files {
        if let Some(name) = file.file_name() {
            fs::rename(&file, to.join(name))?;
        }
    }
    Ok(())
}

/// Runs a program of Windows in `folder`, and calls `meanwhile` until it has ended.
fn run(program: &str, args: &[&str], folder: &Path, meanwhile: &dyn Fn()) -> Result<(), String> {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    // Not looked for on `PATH`, where another program may have the same name.
    let program = Path::new(&windows).join("System32").join(program);
    let mut child = Command::new(program)
        .args(args)
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| e.to_string())?;
    let start = Instant::now();
    while child.try_wait().map_err(|e| e.to_string())?.is_none() {
        if start.elapsed() > LONGEST {
            _ = child.kill();
            _ = child.wait();
            return Err(Words("ใช้เวลานานเกินไป", "it took too long").into());
        }
        meanwhile();
        thread::sleep(Duration::from_millis(200));
    }
    // It prints a line at most, which waits in the pipe.
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let said = said.lines().next().unwrap_or_default().trim();
    Err(if said.is_empty() {
        out.status.to_string()
    } else {
        said.into()
    })
}

pub(crate) fn sha256(data: &[u8]) -> String {
    let mut hash = [0; 32];
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut hash) };
    if status.is_err() {
        return String::new();
    }
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("castnoah-{name}-{}", std::process::id()));
        _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn hashes_like_everyone_else() {
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn adds_the_files_to_a_folder_that_is_already_there() {
        let folder = folder("place");
        let (from, to) = (folder.join("from"), folder.join("sdk/platform-tools"));
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(&to).unwrap();
        fs::write(to.join("kept.txt"), "1").unwrap();
        for name in ["adb.exe", "AdbWinApi.dll"] {
            fs::write(from.join(name), name).unwrap();
        }
        place(&from, &to).unwrap();
        for name in ["adb.exe", "AdbWinApi.dll", "kept.txt"] {
            assert!(to.join(name).is_file(), "{name}");
        }
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn says_why_a_program_failed() {
        let folder = folder("run");
        assert!(run("tar.exe", &["-xf", "none.zip"], &folder, &|| {}).is_err());
        assert!(run("no-such-program.exe", &[], &folder, &|| {}).is_err());
        // Refused before anything is sent.
        let plain = ["--disable", "--silent", "--show-error", "--proto", "=https"];
        let plain = [&plain[..], &["http://localhost/"]].concat();
        let said = run("curl.exe", &plain, &folder, &|| {}).unwrap_err();
        assert!(said.contains("http"), "{said}");
        fs::remove_dir_all(folder).unwrap();
    }
}
