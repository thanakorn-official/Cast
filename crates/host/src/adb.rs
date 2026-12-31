//! Controls Android devices through `adb`.
//!
//! Every call blocks until `adb` answers or times out, so call these from a
//! background thread.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::bell::{Answer, Notice};
use crate::say;
use crate::words::Words;

const PACKAGE: &str = "dev.castnoah.app";
const TIMEOUT: Duration = Duration::from_secs(10);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(60);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceState {
    Ready,
    Unauthorized,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub serial: String,
    pub model: String,
    pub state: DeviceState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdbError {
    NotFound,
    InstallBlocked,
    /// No device with this serial number is on USB.
    NotOnUsb(String),
    Failed(String),
}

impl fmt::Display for AdbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AdbError::NotFound => Words(
                "ไม่พบโปรแกรม adb: เปิด Cast ตอนที่ต่อเน็ต แล้วโปรแกรมจะโหลดให้เอง",
                "The adb program is missing: open Cast while online, and it downloads it by itself",
            )
            .fmt(f),
            AdbError::InstallBlocked => Words(
                "อุปกรณ์ไม่ยอมให้ติดตั้งแอป: กดอนุญาตบนหน้าจออุปกรณ์ แล้วลองอีกครั้ง \
                 (บางรุ่นต้องเปิด \"ติดตั้งผ่าน USB\" ในตัวเลือกสำหรับนักพัฒนาก่อน)",
                "The device refused the app: allow it on its screen and try again \
                 (some models first need \"Install via USB\" turned on in Developer options)",
            )
            .fmt(f),
            AdbError::NotOnUsb(serial) => f.write_str(&say!(
                "ไม่พบอุปกรณ์ {serial} ที่สาย USB: Cast ส่งภาพผ่านสาย USB เท่านั้น \
                 ใช้กับอุปกรณ์ที่ต่อ adb ผ่านเครือข่ายหรืออีมูเลเตอร์ไม่ได้ เสียบสาย USB แล้วลองอีกครั้ง",
                "Device {serial} is not on a USB cable: Cast only sends the picture over USB, \
                 not to devices linked over the network or to emulators. Plug in the cable and try again"
            )),
            AdbError::Failed(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for AdbError {}

#[derive(Debug, Clone)]
pub struct Adb {
    path: PathBuf,
}

impl Adb {
    /// Uses this program as `adb`.
    pub fn at(path: PathBuf) -> Adb {
        Adb { path }
    }

    /// Looks at `CASTNOAH_ADB`, next to this program, on `PATH`, then in the Android SDK: where the
    /// user says it is, and in its default folder.
    pub fn locate() -> Result<Adb, AdbError> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        candidates(
            std::env::var_os("CASTNOAH_ADB"),
            exe_dir,
            std::env::var_os("PATH"),
            ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
                .into_iter()
                .filter_map(std::env::var_os)
                .map(PathBuf::from)
                .chain(sdk_folder()),
        )
        .into_iter()
        .find(|path| path.is_file())
        .map(|path| Adb { path })
        .ok_or(AdbError::NotFound)
    }

    /// The devices on USB. Others are left out, because the screen must not leave the cable.
    pub fn devices(&self) -> Result<Vec<Device>, AdbError> {
        let out = checked(run(&self.path, &["devices", "-l"], TIMEOUT)?)?;
        Ok(parse_devices(&out.stdout))
    }

    /// Fails unless `devices` lists `serial`. To be called before anything else is done with
    /// it: `adb -s` also takes other names for a device, such as an address without a port.
    pub fn require_usb(&self, serial: &str) -> Result<(), AdbError> {
        if self.devices()?.iter().any(|d| d.serial == serial) {
            Ok(())
        } else {
            Err(AdbError::NotOnUsb(serial.into()))
        }
    }

    /// `None` when the app is not installed.
    pub fn installed_version(&self, serial: &str) -> Result<Option<String>, AdbError> {
        let out = checked(self.on(serial, &["shell", "dumpsys", "package", PACKAGE])?)?;
        Ok(parse_version_name(&out.stdout))
    }

    pub fn install(&self, serial: &str, apk: &Path) -> Result<(), AdbError> {
        let args: [&OsStr; 5] = [
            "-s".as_ref(),
            serial.as_ref(),
            "install".as_ref(),
            "-r".as_ref(),
            apk.as_ref(),
        ];
        check_install(&run(&self.path, &args, INSTALL_TIMEOUT)?)
    }

    /// Makes `port` on the device connect to `port` on this PC.
    pub fn reverse(&self, serial: &str, port: u16) -> Result<(), AdbError> {
        let tcp = format!("tcp:{port}");
        checked(self.on(serial, &["reverse", &tcp, &tcp])?)?;
        Ok(())
    }

    pub fn remove_reverse(&self, serial: &str, port: u16) -> Result<(), AdbError> {
        let tcp = format!("tcp:{port}");
        checked(self.on(serial, &["reverse", "--remove", &tcp])?)?;
        Ok(())
    }

    /// Has `adb` connect to the device anew, as if its cable had been pulled.
    pub fn reconnect(&self, serial: &str) -> Result<(), AdbError> {
        checked(self.on(serial, &["reconnect"])?)?;
        Ok(())
    }

    /// The same for all devices that do not answer or have not been allowed yet.
    pub fn reconnect_offline(&self) -> Result<(), AdbError> {
        checked(run(&self.path, &["reconnect", "offline"], TIMEOUT)?)?;
        Ok(())
    }

    /// Switches the screen on, never off, and takes away a lock that asks for nothing. One with a PIN shows its
    /// question. A device that cannot do it may still open the app, so nothing is said about it.
    pub fn wake(&self, serial: &str) {
        _ = self.on(serial, &["shell", "input", "keyevent", "KEYCODE_WAKEUP"]);
        _ = self.on(serial, &["shell", "wm", "dismiss-keyguard"]);
    }

    /// Restarts the app and tells it where to connect.
    pub fn launch(&self, serial: &str, port: u16, token: &[u8; 16]) -> Result<(), AdbError> {
        let args = launch_args(port, token);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        check_launch(&self.on(serial, &args)?)
    }

    /// Tells the screen that the user opens in the app about this PC, and returns what it says.
    /// `None` if it is not open.
    pub fn ask_home(&self, serial: &str, notice: &Notice) -> Result<Option<Answer>, AdbError> {
        let home = format!("{PACKAGE}/.Home");
        let digits = notice.digits();
        // It can fail only because nothing is open, or the app is not installed.
        let args = ["shell", "dumpsys", "activity", &home, "cast", &digits];
        Ok(Answer::parse(&self.on(serial, &args)?.stdout))
    }

    /// Opens that screen.
    pub fn open_home(&self, serial: &str) -> Result<(), AdbError> {
        let home = format!("{PACKAGE}/.Home");
        check_launch(&self.on(serial, &["shell", "am", "start", "-n", &home])?)
    }

    pub fn stop_app(&self, serial: &str) -> Result<(), AdbError> {
        checked(self.on(serial, &["shell", "am", "force-stop", PACKAGE])?)?;
        Ok(())
    }

    /// Runs an adb command against one device.
    fn on(&self, serial: &str, args: &[&str]) -> Result<Output, AdbError> {
        let mut all = vec!["-s", serial];
        all.extend_from_slice(args);
        run(&self.path, &all, TIMEOUT)
    }
}

/// Parses the output of `adb devices -l`, leaving out devices that are not on USB.
pub fn parse_devices(out: &str) -> Vec<Device> {
    out.lines()
        .filter(|line| !line.starts_with('*') && !line.starts_with("List of devices"))
        // Found on the network by name. Such a name can contain spaces.
        .filter(|line| !line.contains("._adb"))
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let serial = words.next()?;
            // An address on the network, or an emulator.
            if serial.contains(':') || serial.starts_with("emulator-") {
                return None;
            }
            let state = match words.next()? {
                "device" => DeviceState::Ready,
                "unauthorized" => DeviceState::Unauthorized,
                _ => DeviceState::Offline,
            };
            let model = words
                .find_map(|word| word.strip_prefix("model:"))
                .unwrap_or(serial);
            Some(Device {
                serial: serial.into(),
                model: model.into(),
                state,
            })
        })
        .collect()
}

/// Finds `versionName` in the output of `dumpsys package`.
pub fn parse_version_name(dumpsys: &str) -> Option<String> {
    dumpsys
        .lines()
        .find_map(|line| line.trim().strip_prefix("versionName="))
        .map(str::to_owned)
}

/// Where the Android SDK is unless the user has chosen another folder.
pub fn sdk_folder() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Android/Sdk"))
}

/// Where `adb.exe` may be, most preferred first.
fn candidates(
    env_adb: Option<OsString>,
    exe_dir: Option<PathBuf>,
    path: Option<OsString>,
    sdks: impl Iterator<Item = PathBuf>,
) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = env_adb.map(PathBuf::from).into_iter().collect();
    found.extend(exe_dir.map(|dir| dir.join("adb.exe")));
    if let Some(path) = path {
        found.extend(std::env::split_paths(&path).map(|dir| dir.join("adb.exe")));
    }
    found.extend(sdks.map(|sdk| sdk.join("platform-tools/adb.exe")));
    found
}

fn launch_args(port: u16, token: &[u8; 16]) -> Vec<String> {
    let token: String = token.iter().map(|byte| format!("{byte:02x}")).collect();
    let component = format!("{PACKAGE}/android.app.NativeActivity");
    let port = port.to_string();
    [
        "shell", "am", "start", "-S", "-n", &component, "--ei", "port", &port, "--es", "token",
        &token,
    ]
    .map(String::from)
    .to_vec()
}

/// What a finished command printed.
struct Output {
    success: bool,
    stdout: String,
    stderr: String,
}

impl Output {
    /// An error carrying `what` and the end of what the command printed.
    fn failure(&self, what: Words) -> AdbError {
        let all = format!("{}\n{}", self.stdout.trim(), self.stderr.trim());
        let all = all.trim();
        let start = all.char_indices().rev().nth(299).map_or(0, |(i, _)| i);
        AdbError::Failed(format!("{what}: {}", &all[start..]))
    }
}

fn checked(out: Output) -> Result<Output, AdbError> {
    if out.success {
        Ok(out)
    } else {
        Err(out.failure(Words("สั่ง adb ไม่สำเร็จ", "adb failed")))
    }
}

fn check_install(out: &Output) -> Result<(), AdbError> {
    let printed = |text: &str| out.stdout.contains(text) || out.stderr.contains(text);
    if printed("INSTALL_FAILED_USER_RESTRICTED") {
        Err(AdbError::InstallBlocked)
    } else if out.success && printed("Success") {
        Ok(())
    } else {
        Err(out.failure(Words("ติดตั้งแอปไม่สำเร็จ", "Installing the app failed")))
    }
}

/// `am start` can exit 0 even when it only printed an error.
fn check_launch(out: &Output) -> Result<(), AdbError> {
    let mut lines = out.stdout.lines().chain(out.stderr.lines());
    if out.success && !lines.any(|line| line.starts_with("Error")) {
        Ok(())
    } else {
        Err(out.failure(Words(
            "เปิดแอปบนอุปกรณ์ไม่สำเร็จ",
            "Opening the app on the device failed",
        )))
    }
}

/// Runs a program without a console window and collects what it prints.
///
/// The pipes are drained while waiting. Reading does not rely on reaching the
/// end of a pipe: the adb server, when this call starts it, keeps both open
/// long after `adb` itself has exited.
fn run<S: AsRef<OsStr>>(program: &Path, args: &[S], timeout: Duration) -> Result<Output, AdbError> {
    /// Silence after exit that means nothing more is coming.
    const QUIET: Duration = Duration::from_millis(200);
    const POLL: Duration = Duration::from_millis(10);

    let cannot_run = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound => AdbError::NotFound,
        _ => AdbError::Failed(say!(
            "เรียกใช้ adb ไม่ได้: {error}",
            "adb cannot be run: {error}"
        )),
    };
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(cannot_run)?;
    let deadline = Instant::now() + timeout;

    let (sender, chunks) = mpsc::channel();
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [
        child.stdout.take().map(|pipe| Box::new(pipe) as _),
        child.stderr.take().map(|pipe| Box::new(pipe) as _),
    ];
    for (index, pipe) in pipes.into_iter().enumerate() {
        let Some(mut pipe) = pipe else { continue };
        let sender = sender.clone();
        // Not joined: a read may stay blocked for as long as the server lives.
        thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(length @ 1..) = pipe.read(&mut buffer) {
                if sender.send((index, buffer[..length].to_vec())).is_err() {
                    break;
                }
            }
        });
    }
    drop(sender);

    let mut printed = [Vec::new(), Vec::new()];
    let status = loop {
        if let Some(status) = child.try_wait().map_err(cannot_run)? {
            break status;
        }
        if Instant::now() >= deadline {
            // Both fail only if the process has just exited by itself.
            let _ = child.kill();
            let _ = child.wait();
            return Err(AdbError::Failed(say!(
                "adb ไม่ตอบภายใน {} วินาที",
                "adb did not answer within {} seconds",
                timeout.as_secs()
            )));
        }
        match chunks.recv_timeout(POLL) {
            Ok((index, chunk)) => printed[index].extend(chunk),
            Err(RecvTimeoutError::Timeout) => {}
            // Both pipes are closed; only the exit is left to wait for.
            Err(RecvTimeoutError::Disconnected) => thread::sleep(POLL),
        }
    };
    while let Ok((index, chunk)) = chunks.recv_timeout(QUIET) {
        printed[index].extend(chunk);
        if Instant::now() >= deadline {
            break;
        }
    }

    let [stdout, stderr] = printed.map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    Ok(Output {
        success: status.success(),
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL: &str = "List of devices attached\r
1a2b3c4d               device product:CPH2127T2 model:CPH2127 device:OP4EFDL1 transport_id:15\r
TABLET01               device product:Hyper_Max_Power model:Hyper_Max_Power device:Hyper_Max_Power transport_id:12\r
\r
";

    fn device(serial: &str, model: &str, state: DeviceState) -> Device {
        Device {
            serial: serial.into(),
            model: model.into(),
            state,
        }
    }

    fn output(success: bool, stdout: &str, stderr: &str) -> Output {
        Output {
            success,
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    #[test]
    fn parses_real_devices() {
        assert_eq!(
            parse_devices(REAL),
            [
                device("1a2b3c4d", "CPH2127", DeviceState::Ready),
                device("TABLET01", "Hyper_Max_Power", DeviceState::Ready),
            ]
        );
    }

    #[test]
    fn parses_other_states_and_skips_noise() {
        let out = "* daemon not running; starting now at tcp:5037
* daemon started successfully
List of devices attached
AAA     unauthorized transport_id:1
BBB     offline transport_id:2
CCC     recovery
DDD     no permissions (missing udev rules); see [url]
";
        assert_eq!(
            parse_devices(out),
            [
                device("AAA", "AAA", DeviceState::Unauthorized),
                device("BBB", "BBB", DeviceState::Offline),
                device("CCC", "CCC", DeviceState::Offline),
                device("DDD", "DDD", DeviceState::Offline),
            ]
        );
    }

    /// The picture of the screen must not leave the cable.
    #[test]
    fn lists_only_devices_on_usb() {
        let out = "List of devices attached
192.168.1.20:5555      device product:a model:Wifi device:a transport_id:1
[fe80::1%wlan0]:5555   device product:a model:Wifi6 device:a transport_id:2
localhost:5555         offline transport_id:3
adb-TABLET01-x1Yz2A._adb-tls-connect._tcp device product:a model:Paired device:a transport_id:4
adb-TABLET01-x1Yz2A (2)._adb-tls-connect._tcp. device product:a model:Again device:a transport_id:5
adb-OLD._adb._tcp      unauthorized transport_id:6
emulator-5554          device product:sdk model:sdk_gphone64 device:emu transport_id:7
TABLET01               device product:a model:Cable device:a transport_id:8
";
        assert_eq!(
            parse_devices(out),
            [device("TABLET01", "Cable", DeviceState::Ready)]
        );
    }

    #[test]
    fn parses_version_name() {
        let dumpsys = "Packages:\r\n  Package [dev.castnoah.app]\r\n    versionCode=1\r\n    versionName=0.1.0+abc\r\n";
        assert_eq!(parse_version_name(dumpsys), Some("0.1.0+abc".into()));
        assert_eq!(parse_version_name("Unable to find package: x\n"), None);
    }

    #[test]
    fn classifies_install_output() {
        assert_eq!(
            check_install(&output(true, "Performing Streamed Install\nSuccess\n", "")),
            Ok(())
        );

        let blocked = check_install(&output(
            false,
            "",
            "adb: failed to install x.apk: Failure [INSTALL_FAILED_USER_RESTRICTED: Install canceled by user]",
        ))
        .unwrap_err();
        assert_eq!(blocked, AdbError::InstallBlocked);
        assert!(blocked.to_string().contains("กดอนุญาตบนหน้าจออุปกรณ์"));

        // Old adb versions exit 0 even when the install fails.
        let failed = check_install(&output(true, "Failure [INSTALL_FAILED_OLDER_SDK]\n", ""));
        assert!(failed.unwrap_err().to_string().contains("OLDER_SDK"));
    }

    #[test]
    fn classifies_launch_output() {
        let started = "Stopping: dev.castnoah.app\nStarting: Intent { cmp=... }\n";
        assert_eq!(check_launch(&output(true, started, "")), Ok(()));

        let error = "Error: Activity class {a/b} does not exist.\n";
        for bad in [
            output(true, error, ""),
            output(true, started, error),
            output(false, "", "device offline"),
        ] {
            assert!(matches!(check_launch(&bad), Err(AdbError::Failed(_))));
        }
    }

    #[test]
    fn builds_launch_arguments() {
        let token = [
            0x00, 0x01, 0x0a, 0x0f, 0x10, 0x7f, 0x80, 0xff, 1, 2, 3, 4, 5, 6, 7, 8,
        ];
        assert_eq!(
            launch_args(27183, &token).join(" "),
            "shell am start -S -n dev.castnoah.app/android.app.NativeActivity \
             --ei port 27183 --es token 00010a0f107f80ff0102030405060708"
        );
    }

    #[test]
    fn searches_for_adb_in_order() {
        let found = candidates(
            Some("C:/env/my-adb.exe".into()),
            Some("C:/app".into()),
            Some("C:/one;C:/two".into()),
            ["C:/sdk", "C:/local/Android/Sdk"]
                .map(PathBuf::from)
                .into_iter(),
        );
        let expected = [
            "C:/env/my-adb.exe",
            "C:/app/adb.exe",
            "C:/one/adb.exe",
            "C:/two/adb.exe",
            "C:/sdk/platform-tools/adb.exe",
            "C:/local/Android/Sdk/platform-tools/adb.exe",
        ];
        assert_eq!(found, expected.map(PathBuf::from));
    }

    // The process tests use Windows tools as stand-ins for adb.

    #[test]
    fn drains_output_larger_than_a_pipe() {
        let args = [
            "/c",
            "for",
            "/L",
            "%i",
            "in",
            "(1,1,8000)",
            "do",
            "@echo",
            "0123456789",
        ];
        let out = run(Path::new("cmd"), &args, Duration::from_secs(20)).unwrap();
        assert!(out.success);
        assert_eq!(out.stdout.lines().count(), 8000);
    }

    #[test]
    fn times_out() {
        let start = Instant::now();
        let result = run(
            Path::new("ping"),
            &["-n", "20", "127.0.0.1"],
            Duration::from_millis(300),
        );
        assert!(matches!(result, Err(AdbError::Failed(_))));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    /// Like the adb server, a background process keeps the pipes open after
    /// the process we started has exited.
    #[test]
    fn returns_while_a_background_process_holds_the_pipes() {
        let args = [
            "/c",
            "echo",
            "hi&",
            "start",
            "/b",
            "ping",
            "-n",
            "8",
            "127.0.0.1",
        ];
        let start = Instant::now();
        let out = run(Path::new("cmd"), &args, Duration::from_secs(20)).unwrap();
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(out.success);
        assert!(out.stdout.contains("hi"));
    }

    #[test]
    #[ignore = "needs real devices"]
    fn lists_real_devices() {
        let adb = Adb::locate().unwrap();
        let devices = adb.devices().unwrap();
        assert!(!devices.is_empty());
        for d in devices {
            let version = adb.installed_version(&d.serial);
            println!("{d:?} installed={version:?}");
            assert!(version.is_ok());
        }
    }
}
