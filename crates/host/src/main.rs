//! Without arguments, opens the control window.
//! `castnoah --probe <serial> --seconds <n>` streams to one device and measures.
//! `castnoah --fit-display <width>x<height>` is what the window runs as administrator.

// No console window appears when the program is opened from Explorer.
#![windows_subsystem = "windows"]

mod instance;
mod probe;
mod ui;

use std::process::ExitCode;
use std::time::Duration;

use castnoah_host::fit;
use instance::Instance;
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

const USAGE: &str = "วิธีใช้: castnoah\n\
    castnoah --probe <หมายเลขอุปกรณ์จาก adb devices> --seconds <จำนวนวินาที>";

/// `Local`: every user who is signed in can have one.
const INSTANCE: &str = r"Local\dev.castnoah.instance";
const ALREADY_RUNNING: &str =
    "CastNoah เปิดอยู่แล้ว หรือกำลังวัดผลด้วย --probe อยู่ ใช้ได้ทีละหนึ่ง ปิดตัวเดิมหรือรอให้จบก่อน แล้วลองอีกครั้ง";

#[derive(Debug, PartialEq)]
enum Command<'a> {
    Window,
    Probe {
        serial: &'a str,
        duration: Duration,
    },
    /// Adds this size to the virtual display.
    FitDisplay((u32, u32)),
    /// The arguments are wrong.
    Usage,
}

fn parse_args<'a>(args: &[&'a str]) -> Command<'a> {
    let command = match *args {
        [] => Some(Command::Window),
        ["--probe", serial, "--seconds", seconds] => seconds
            .parse()
            .ok()
            .filter(|seconds| *seconds > 0)
            .map(|seconds| Command::Probe {
                serial,
                duration: Duration::from_secs(seconds),
            }),
        ["--fit-display", size] => fit::parse_size(size).map(Command::FitDisplay),
        _ => None,
    };
    command.unwrap_or(Command::Usage)
}

fn main() -> ExitCode {
    stay_fast_when_hidden();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let command = parse_args(&args);
    if command == Command::Window {
        return window();
    }
    // To print where the command was typed. Fails when there is no such console, and then
    // there is nothing to print to unless the output is redirected, which works without it.
    _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    match command {
        Command::Probe { serial, duration } => probe(serial, duration),
        // Does not claim the instance, which is the window that waits for this.
        Command::FitDisplay(size) => match fit::add_size(size) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                e.exit_code().into()
            }
        },
        Command::Window | Command::Usage => {
            eprintln!("{USAGE}");
            ExitCode::FAILURE
        }
    }
}

fn probe(serial: &str, duration: Duration) -> ExitCode {
    let Some(_instance) = Instance::claim(INSTANCE) else {
        eprintln!("{ALREADY_RUNNING}");
        return ExitCode::FAILURE;
    };
    match probe::run(serial, duration) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ไม่สำเร็จ: {e}");
            ExitCode::FAILURE
        }
    }
}

fn window() -> ExitCode {
    let Some(_instance) = Instance::claim(INSTANCE) else {
        if ui::show_existing() {
            return ExitCode::SUCCESS;
        }
        show_message(ALREADY_RUNNING, MB_ICONINFORMATION);
        return ExitCode::FAILURE;
    };
    let Err(e) = ui::run() else {
        return ExitCode::SUCCESS;
    };
    show_message(&format!("เปิดหน้าต่างไม่ได้: {e}"), MB_ICONERROR);
    ExitCode::FAILURE
}

/// For when there is no console to print to.
fn show_message(text: &str, icon: MESSAGEBOX_STYLE) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("CastNoah"), icon) };
}

/// Windows slows down a program whose windows are all hidden or minimized, and gives it only
/// coarse timers. The hardware encoder then takes longer than a frame lasts.
fn stay_fast_when_hidden() {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED
            | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
        // Neither of them, whatever Windows would choose.
        StateMask: 0,
    };
    let result = unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of_val(&state) as u32,
        )
    };
    if let Err(e) = result {
        eprintln!("may be slow while hidden: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_the_window_without_arguments() {
        assert_eq!(parse_args(&[]), Command::Window);
    }

    #[test]
    fn reads_the_arguments_of_a_probe() {
        let probe = Command::Probe {
            serial: "abc",
            duration: Duration::from_secs(30),
        };
        assert_eq!(parse_args(&["--probe", "abc", "--seconds", "30"]), probe);
        for wrong in [
            &["--probe", "abc"][..],
            &["--probe", "abc", "--seconds"],
            &["--probe", "abc", "--seconds", "0"],
            &["--probe", "abc", "--seconds", "-1"],
            &["--probe", "abc", "--seconds", "30", "more"],
        ] {
            assert_eq!(parse_args(wrong), Command::Usage, "{wrong:?}");
        }
    }

    #[test]
    fn fits_a_display_only_to_an_allowed_size() {
        let fit = parse_args(&["--fit-display", "1528x720"]);
        assert_eq!(fit, Command::FitDisplay((1528, 720)));
        for wrong in [
            &["--fit-display"][..],
            &["--fit-display", "0x0"],
            &["--fit-display", "99999x10"],
            &["--fit-display", "abc"],
            &["--fit-display", "1528", "720"],
            &["--fit-display", "1528x720", "more"],
            &["1528x720"],
        ] {
            assert_eq!(parse_args(wrong), Command::Usage, "{wrong:?}");
        }
    }
}
