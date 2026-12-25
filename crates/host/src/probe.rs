//! Measures a real session, with something on the screen that changes 60 times a second.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use castnoah_host::adb::Adb;
use castnoah_host::displays::{Display, attached};
use castnoah_host::session::{FPS, ScreenMode, Session, SessionState, apk_dir};
use castnoah_host::stats::{Sample, summarize};
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

/// How much of the start and the end is compared, to see whether the delay grows.
const SPAN: Duration = Duration::from_secs(10);
/// New pictures per second that a device is to show.
const ENOUGH: f32 = 55.0;
/// With fewer than this, the animation cannot have been in the picture: something else on
/// the screen changed now and then.
const STILL: f32 = 5.0;

/// Streams for `duration` from the first picture on, and prints what the device showed.
pub fn run(serial: &str, duration: Duration, mode: ScreenMode) -> anyhow::Result<()> {
    let adb = Adb::locate()?;
    let place = Place::before_start(mode)?;
    let mut session = Session::start(adb, serial.into(), apk_dir(), mode);
    // After the session, so that it is dropped first: Windows would move the window of a
    // display that goes away to the primary one.
    let animation = Animation::start(place);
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
    let placed = animation.placed();
    drop(animation);
    session.stop();

    let between = |from: Instant, to: Instant| {
        let inside = move |s: &&Sample| (from..to).contains(&s.at);
        summarize(samples.iter().filter(inside), to - from)
    };
    let all = between(start, end);
    let is_fresh = |s: &&Sample| s.latency.is_some() && (start..end).contains(&s.at);
    let fresh = summarize(samples.iter().filter(is_fresh), duration).fps;
    if let Some(Display { name, size, .. }) = &placed {
        println!("ภาพเคลื่อนไหวอยู่บนจอ {name} ขนาด {}x{}", size.0, size.1);
    }
    println!("ภาพใหม่ {fresh:.1} fps");
    println!("เฉลี่ย {:.1} fps (รวมภาพซ้ำ)", all.fps);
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
    match judge(placed.is_some(), fresh) {
        Verdict::NotPlaced => {
            bail!("ผลนี้ใช้ไม่ได้ เพราะหน้าต่างภาพเคลื่อนไหวไม่ได้อยู่บนจอที่วัด ลองวัดอีกครั้ง")
        }
        Verdict::Still => bail!("ผลนี้ใช้ไม่ได้ เพราะภาพแทบไม่เคลื่อนไหว ลองวัดอีกครั้ง"),
        Verdict::TooFew => println!("ไม่ถึงเกณฑ์: ภาพใหม่ต้องไม่ต่ำกว่า {ENOUGH} fps"),
        Verdict::Enough => {}
    }
    Ok(())
}

/// What a measurement says.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Verdict {
    /// Nothing: the animation was never on the measured display.
    NotPlaced,
    /// Nothing: the picture hardly moved.
    Still,
    TooFew,
    Enough,
}

/// `fresh` is the number of new pictures per second, without repeats of the same one.
fn judge(was_placed: bool, fresh: f32) -> Verdict {
    if !was_placed {
        Verdict::NotPlaced
    } else if fresh < STILL {
        Verdict::Still
    } else if fresh < ENOUGH {
        Verdict::TooFew
    } else {
        Verdict::Enough
    }
}

fn still_running(session: &Session) -> anyhow::Result<()> {
    match session.state() {
        SessionState::Ended(note) => bail!(note.context("การส่งภาพจบก่อนเวลา")?),
        _ => Ok(()),
    }
}

/// The display that the session shows.
struct Place {
    mode: ScreenMode,
    /// The names of the displays from before the session, except those that went away since.
    others: Vec<String>,
}

impl Place {
    fn before_start(mode: ScreenMode) -> anyhow::Result<Place> {
        let others = attached()?.into_iter().map(|display| display.name);
        Ok(Place {
            mode,
            others: others.collect(),
        })
    }

    /// `None` while there is no such display.
    fn find(&mut self) -> Option<Display> {
        let displays = attached().ok()?;
        self.others
            .retain(|name| displays.iter().any(|display| display.name == *name));
        displays.into_iter().find(|display| match self.mode {
            ScreenMode::Mirror => display.primary,
            ScreenMode::Extend | ScreenMode::Main => !self.others.contains(&display.name),
        })
    }
}

/// A small window with a moving bar, on a thread of its own. Closes when dropped.
struct Animation {
    stop: Arc<AtomicBool>,
    placed: Arc<Mutex<Option<Display>>>,
    thread: Option<JoinHandle<()>>,
}

impl Animation {
    fn start(place: Place) -> Animation {
        let stop = Arc::new(AtomicBool::new(false));
        let placed = Arc::<Mutex<_>>::default();
        let thread = thread::spawn({
            let (stop, placed) = (stop.clone(), placed.clone());
            move || {
                if let Err(e) = animate(place, &stop, &placed) {
                    eprintln!("แสดงภาพเคลื่อนไหวไม่ได้ ตัวเลขที่วัดได้จะต่ำกว่าจริง: {e}");
                }
            }
        });
        Animation {
            stop,
            placed,
            thread: Some(thread),
        }
    }

    /// The display that the window was last seen on, as it was then.
    fn placed(&self) -> Option<Display> {
        self.placed.lock().unwrap().clone()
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

/// Shows the window as soon as its display is there, and keeps it on that display.
fn animate(
    mut place: Place,
    stop: &AtomicBool,
    placed: &Mutex<Option<Display>>,
) -> windows::core::Result<()> {
    const WIDTH: i32 = 400;
    const HEIGHT: i32 = 200;
    const BAR: i32 = 40;
    const STEP: i32 = 4;
    /// From the corner of the display.
    const OFFSET: i32 = 100;
    /// A display can move or change its size at any time.
    const FRAMES_PER_LOOK: u32 = FPS / 5;
    unsafe {
        // `Display` is in real pixels.
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // It does not take the focus, and is not in the taskbar.
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("Cast"),
            WS_POPUP,
            0,
            0,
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
            if frame % FRAMES_PER_LOOK == 0
                && let Some(display) = place.find()
            {
                let (x, y) = (display.origin.0 + OFFSET, display.origin.1 + OFFSET);
                let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW;
                let moved = SetWindowPos(window, None, x, y, WIDTH, HEIGHT, flags);
                let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONULL).0 as isize;
                // Tried again soon if it failed.
                if moved.is_ok() && monitor == display.monitor {
                    *placed.lock().unwrap() = Some(display);
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_pictures_of_the_animation_count() {
        assert_eq!(judge(true, 60.0), Verdict::Enough);
        assert_eq!(judge(true, 55.0), Verdict::Enough);
        assert_eq!(judge(true, 54.9), Verdict::TooFew);
        assert_eq!(judge(true, 5.0), Verdict::TooFew);
        assert_eq!(judge(true, 4.9), Verdict::Still);
        assert_eq!(judge(true, 0.0), Verdict::Still);
        // Something else moved.
        assert_eq!(judge(false, 60.0), Verdict::NotPlaced);
        assert_eq!(judge(false, 0.0), Verdict::NotPlaced);
    }
}
