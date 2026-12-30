//! Without arguments, opens the control window.
//! `castnoah --probe <serial> --seconds <n> [--extend]` streams to one device and measures.
//! `castnoah --fit-display <width>x<height>@<hz>` is what the window runs as administrator.
//! `castnoah --admin-task on` or `off` changes whether Windows opens it as administrator.
//! `castnoah --get-adb` is what the installer runs: it downloads `adb` if this PC has none.

// No console window appears when the program is opened from Explorer.
#![windows_subsystem = "windows"]

mod admin;
mod alone;
mod devices_page;
mod guests;
mod instance;
mod kept;
mod lines;
mod parts;
mod pcs;
mod pcs_page;
#[cfg(test)]
mod pictures;
mod probe;
mod settings_page;
mod shell;
mod startup;
mod theme;
mod together;
mod tray;
mod ui;

use std::process::ExitCode;
use std::time::Duration;

use castnoah_host::fit;
use castnoah_host::platform_tools;
use castnoah_host::session::ScreenMode;
use instance::Instance;
use tray::Order;
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

const USAGE: &str = "Cast © 2026 Thanakorn Ruenayu (github.com/thanakorn-official)\n\nวิธีใช้: castnoah\n\
    castnoah --probe <หมายเลขอุปกรณ์จาก adb devices> --seconds <จำนวนวินาที> [--extend]";

/// `Local`: every user who is signed in can have one.
const INSTANCE: &str = r"Local\dev.castnoah.instance";
const ALREADY_RUNNING: &str =
    "Cast เปิดอยู่แล้ว หรือกำลังวัดผลด้วย --probe อยู่ ใช้ได้ทีละหนึ่ง ปิดตัวเดิมหรือรอให้จบก่อน แล้วลองอีกครั้ง";

#[derive(Debug, PartialEq)]
enum Command<'a> {
    Window,
    /// Only the icon beside the clock, until the user opens the window.
    Quiet,
    /// From NOAH, for the copy that is open.
    Tell(Order),
    Probe {
        serial: &'a str,
        duration: Duration,
        mode: ScreenMode,
    },
    /// Adds this size to the virtual display.
    FitDisplay(fit::Size),
    GetAdb,
    /// As administrator, from the task that `admin` makes.
    FromTask,
    /// Once another copy has ended.
    After(u32),
    AdminTask(bool),
    /// The arguments are wrong.
    Usage,
}

fn parse_args<'a>(args: &[&'a str]) -> Command<'a> {
    let command = match *args {
        [] => Some(Command::Window),
        [startup::QUIET] => Some(Command::Quiet),
        ["--card", x, y] => {
            (x.parse().ok().zip(y.parse().ok())).map(|(x, y)| Command::Tell(Order::Card(x, y)))
        }
        [admin::FROM_TASK] => Some(Command::FromTask),
        [admin::AFTER, process] => process.parse().ok().map(Command::After),
        [admin::TASK, "on"] => Some(Command::AdminTask(true)),
        [admin::TASK, "off"] => Some(Command::AdminTask(false)),
        ["--quit"] => Some(Command::Tell(Order::Quit)),
        ["--probe", serial, "--seconds", seconds] => {
            parse_probe(serial, seconds, ScreenMode::Mirror)
        }
        ["--probe", serial, "--seconds", seconds, "--extend"] => {
            parse_probe(serial, seconds, ScreenMode::Extend)
        }
        ["--get-adb"] => Some(Command::GetAdb),
        ["--fit-display", size] => fit::parse_size(size).map(Command::FitDisplay),
        _ => None,
    };
    command.unwrap_or(Command::Usage)
}

fn parse_probe<'a>(serial: &'a str, seconds: &str, mode: ScreenMode) -> Option<Command<'a>> {
    let seconds = seconds.parse().ok().filter(|seconds| *seconds > 0)?;
    Some(Command::Probe {
        serial,
        duration: Duration::from_secs(seconds),
        mode,
    })
}

fn main() -> ExitCode {
    stay_fast_when_hidden();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let command = parse_args(&args);
    match command {
        Command::Window => return window(Some(Order::Window), true),
        Command::Quiet => return window(None, true),
        Command::Tell(order) => return window(Some(order), true),
        // Whatever rights it got: asking for the task again would never end.
        Command::FromTask => return window(None, false),
        Command::After(process) => {
            admin::wait_for(process);
            return window(Some(Order::Window), true);
        }
        _ => {}
    }
    // To print where the command was typed. Fails when there is no such console, and then
    // there is nothing to print to unless the output is redirected, which works without it.
    _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    match command {
        Command::Probe {
            serial,
            duration,
            mode,
        } => probe(serial, duration, mode),
        // Does not claim the instance, which is the window that waits for this.
        Command::FitDisplay(size) => match fit::add_size(size) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                // An `ExitCode` has no room for the reason.
                std::process::exit(e.exit_code() as i32)
            }
        },
        Command::GetAdb => match platform_tools::fetch(&|_| {}) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        },
        Command::AdminTask(on) => {
            let done = if on {
                admin::set(true, None)
            } else {
                admin::forget()
            };
            if done.is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Command::Window
        | Command::Quiet
        | Command::Tell(_)
        | Command::FromTask
        | Command::After(_)
        | Command::Usage => {
            eprintln!("{USAGE}");
            ExitCode::FAILURE
        }
    }
}

fn probe(serial: &str, duration: Duration, mode: ScreenMode) -> ExitCode {
    let Some(_instance) = Instance::claim(INSTANCE) else {
        eprintln!("{ALREADY_RUNNING}");
        return ExitCode::FAILURE;
    };
    match probe::run(serial, duration, mode) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ไม่สำเร็จ: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Without an order it starts quietly, with only its icon. `may_hand_over`: to a copy that is administrator, if
/// the user has chosen that.
fn window(order: Option<Order>, may_hand_over: bool) -> ExitCode {
    let mut instance = Instance::claim(INSTANCE);
    if instance.is_some() && may_hand_over && order != Some(Order::Quit) {
        // The other copy wants it.
        drop(instance.take());
        if !admin::hand_over() {
            instance = Instance::claim(INSTANCE);
        }
    }
    let Some(_instance) = instance else {
        let Some(order) = order else {
            return ExitCode::SUCCESS;
        };
        if ui::show_existing(order) {
            return ExitCode::SUCCESS;
        }
        show_message(ALREADY_RUNNING, MB_ICONINFORMATION);
        return ExitCode::FAILURE;
    };
    if order == Some(Order::Quit) {
        return ExitCode::SUCCESS;
    }
    let Err(e) = ui::run(order.is_none()) else {
        return ExitCode::SUCCESS;
    };
    show_message(&format!("เปิดหน้าต่างไม่ได้: {e}"), MB_ICONERROR);
    ExitCode::FAILURE
}

/// For when there is no console to print to.
fn show_message(text: &str, icon: MESSAGEBOX_STYLE) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Cast"), icon) };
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
        assert_eq!(parse_args(&["--quiet"]), Command::Quiet);
        assert_eq!(parse_args(&["--get-adb"]), Command::GetAdb);
        assert_eq!(parse_args(&["--get-adb", "more"]), Command::Usage);
        assert_eq!(parse_args(&["--from-task"]), Command::FromTask);
        assert_eq!(parse_args(&["--after", "42"]), Command::After(42));
        assert_eq!(
            parse_args(&["--admin-task", "off"]),
            Command::AdminTask(false)
        );
        assert_eq!(parse_args(&["--admin-task"]), Command::Usage);
    }

    #[test]
    fn reads_the_orders_of_noah() {
        let card = Command::Tell(Order::Card(-1200, 1060));
        assert_eq!(parse_args(&["--card", "-1200", "1060"]), card);
        assert_eq!(parse_args(&["--quit"]), Command::Tell(Order::Quit));
        assert_eq!(parse_args(&["--card", "12"]), Command::Usage);
    }

    #[test]
    fn reads_the_arguments_of_a_probe() {
        let probe = |mode| Command::Probe {
            serial: "abc",
            duration: Duration::from_secs(30),
            mode,
        };
        let mirror = parse_args(&["--probe", "abc", "--seconds", "30"]);
        assert_eq!(mirror, probe(ScreenMode::Mirror));
        let extend = parse_args(&["--probe", "abc", "--seconds", "30", "--extend"]);
        assert_eq!(extend, probe(ScreenMode::Extend));
        for wrong in [
            &["--probe", "abc"][..],
            &["--probe", "abc", "--seconds"],
            &["--probe", "abc", "--seconds", "0"],
            &["--probe", "abc", "--seconds", "-1"],
            &["--probe", "abc", "--seconds", "30", "more"],
            &["--probe", "abc", "--seconds", "0", "--extend"],
            &["--probe", "abc", "--seconds", "30", "--extend", "more"],
            &["--probe", "abc", "--extend"],
            &["--extend"],
        ] {
            assert_eq!(parse_args(wrong), Command::Usage, "{wrong:?}");
        }
    }

    #[test]
    fn fits_a_display_only_to_an_allowed_size() {
        let fit = parse_args(&["--fit-display", "1528x720"]);
        assert_eq!(fit, Command::FitDisplay((1528, 720, 60)));
        let fit = parse_args(&["--fit-display", "2400x1080@90"]);
        assert_eq!(fit, Command::FitDisplay((2400, 1080, 90)));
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
