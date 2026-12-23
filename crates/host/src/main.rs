//! `castnoah --probe <serial> --seconds <n>` streams to one device and measures.

mod probe;

use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str = "วิธีใช้: castnoah --probe <หมายเลขอุปกรณ์จาก adb devices> --seconds <จำนวนวินาที>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let probe = match args[..] {
        [] => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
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
