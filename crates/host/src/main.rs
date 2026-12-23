//! Without arguments, opens the control window.
//! `castnoah --probe <serial> --seconds <n>` streams to one device and measures.

// No console window appears when the program is opened from Explorer.
#![windows_subsystem = "windows"]

mod probe;
mod ui;

use std::process::ExitCode;
use std::time::Duration;

use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
use windows::core::{HSTRING, w};

const USAGE: &str = "วิธีใช้: castnoah\n\
    castnoah --probe <หมายเลขอุปกรณ์จาก adb devices> --seconds <จำนวนวินาที>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if args.is_empty() {
        return window();
    }
    // To print where the command was typed. Fails when there is no such console, and then
    // there is nothing to print to unless the output is redirected, which works without it.
    _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    let probe = match args[..] {
        ["--probe", serial, "--seconds", seconds] => seconds
            .parse()
            .ok()
            .filter(|seconds| *seconds > 0)
            .map(|seconds| (serial, Duration::from_secs(seconds))),
        _ => None,
    };
    let Some((serial, duration)) = probe else {
        eprintln!("{USAGE}");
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
    let Err(e) = ui::run() else {
        return ExitCode::SUCCESS;
    };
    // There is no console to print to.
    let text = HSTRING::from(format!("เปิดหน้าต่างไม่ได้: {e}"));
    unsafe { MessageBoxW(None, &text, w!("CastNoah"), MB_ICONERROR) };
    ExitCode::FAILURE
}
