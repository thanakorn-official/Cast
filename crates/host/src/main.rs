//! Without arguments, opens the control window.
//! `castnoah --probe <serial> --seconds <n>` streams to one device and measures.

// No console window appears when the program is opened from Explorer.
#![windows_subsystem = "windows"]

mod instance;
mod probe;
mod ui;

use std::process::ExitCode;
use std::time::Duration;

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

fn main() -> ExitCode {
    stay_fast_when_hidden();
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
