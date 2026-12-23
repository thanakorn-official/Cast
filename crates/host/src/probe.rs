//! Measures a real session, with something on the screen that changes 60 times a second.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use castnoah_host::adb::Adb;
use castnoah_host::session::{FPS, ScreenMode, Session, SessionState, apk_dir};
use castnoah_host::stats::{Sample, summarize};
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

/// How much of the start and the end is compared, to see whether the delay grows.
const SPAN: Duration = Duration::from_secs(10);

/// Streams for `duration` from the first picture on, and prints what the device showed.
pub fn run(serial: &str, duration: Duration) -> anyhow::Result<()> {
    let adb = Adb::locate()?;
    let _animation = Animation::start();
    let mut session = Session::start(adb, serial.into(), apk_dir(), ScreenMode::Mirror);
    session.keep_history();
    println!("กำลังเปิดแอปบน {serial}");
    let start = loop {
        still_running(&session)?;
        if let Some(first) = session.history().first() {
            break first.at;
        }
        thread::sleep(Duration::from_millis(20));
    };
    println!("กำลังวัด {} วินาที", duration.as_secs());
    let end = start + duration;
    while Instant::now() < end {
        still_running(&session)?;
        thread::sleep(Duration::from_millis(20));
    }
    let samples = session.history();
    session.stop();

    let between = |from: Instant, to: Instant| {
        let inside = move |s: &&Sample| (from..to).contains(&s.at);
        summarize(samples.iter().filter(inside), to - from)
    };
    let all = between(start, end);
    println!("เฉลี่ย {:.1} fps", all.fps);
    println!("หน่วง p50 {:.1} ms", all.latency_ms_p50);
    println!("หน่วง p95 {:.1} ms", all.latency_ms_p95);
    let span = SPAN.min(duration / 2);
    let first = between(start, start + span).latency_ms_p50;
    let last = between(end - span, end).latency_ms_p50;
    println!(
        "หน่วง p50 ช่วง {} วินาทีแรก {first:.1} ms, ช่วงท้าย {last:.1} ms (ต่างกัน {:+.1} ms)",
        span.as_secs_f32(),
        last - first
    );
    Ok(())
}

fn still_running(session: &Session) -> anyhow::Result<()> {
    match session.state() {
        SessionState::Ended(note) => bail!(note.context("การส่งภาพจบก่อนเวลา")?),
        _ => Ok(()),
    }
}

/// A small window with a moving bar, on a thread of its own. Closes when dropped.
struct Animation {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Animation {
    fn start() -> Animation {
        let stop = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let stop = stop.clone();
            move || {
                if let Err(e) = animate(&stop) {
                    eprintln!("แสดงภาพเคลื่อนไหวไม่ได้ ตัวเลขที่วัดได้จะต่ำกว่าจริง: {e}");
                }
            }
        });
        Animation {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Animation {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }
}

fn animate(stop: &AtomicBool) -> windows::core::Result<()> {
    const WIDTH: i32 = 400;
    const HEIGHT: i32 = 200;
    const BAR: i32 = 40;
    const STEP: i32 = 4;
    unsafe {
        // It does not take the focus, and is not in the taskbar.
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("CastNoah"),
            WS_POPUP | WS_VISIBLE,
            100,
            100,
            WIDTH,
            HEIGHT,
            None,
            None,
            None,
            None,
        )?;
        let start = Instant::now();
        for frame in 0.. {
            if stop.load(Relaxed) {
                break;
            }
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            let left = (frame as i32 * STEP) % (WIDTH - BAR);
            let bar = RECT {
                left,
                top: 0,
                right: left + BAR,
                bottom: HEIGHT,
            };
            // Beside the bar, so that the picture never shows a gap.
            let before = RECT {
                left: 0,
                right: left,
                ..bar
            };
            let after = RECT {
                left: bar.right,
                right: WIDTH,
                ..bar
            };
            fill(
                window,
                &[(before, 0x30_20_10), (bar, 0x40_C0_FF), (after, 0x30_20_10)],
            );
            let next = start + Duration::from_secs(1) * (frame + 1) / FPS;
            thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        DestroyWindow(window)
    }
}

/// Fills parts of a window with colors, given as 0xBBGGRR.
fn fill(window: HWND, parts: &[(RECT, u32)]) {
    unsafe {
        let context = GetDC(Some(window));
        for (rect, color) in parts {
            let brush = CreateSolidBrush(COLORREF(*color));
            FillRect(context, rect, brush);
            _ = DeleteObject(brush.into());
        }
        ReleaseDC(Some(window), context);
    }
}
