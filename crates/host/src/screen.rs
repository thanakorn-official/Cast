//! The primary display or an additional one as a source of encoded frames.

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};

use crate::capture::Capture;
use crate::displays::Display;
use crate::encoder::{EncodedFrame, Encoder};
use crate::session::{FPS, FrameSource};
use crate::vdd::{self, VirtualDisplay};

const BITRATE: u32 = 8_000_000;
/// A new capture begins with an image, even if the screen is still.
const FIRST_IMAGE_TIMEOUT: Duration = Duration::from_secs(3);

/// Windows refuses to capture a new display at first: usually for 1 to 4 s, at times for 7 s.
/// After one has gone away, the same goes for the primary display.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(12);
/// Windows restarts a driver that crashed in about 0.4 s.
const RESTART_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_INTERVAL: Duration = Duration::from_millis(50);

const CAPTURE_FAILED: &str =
    "จับภาพหน้าจอคอมไม่ได้ (จอถูกถอดหรือปิด หรือการ์ดจอเริ่มทำงานใหม่) ตรวจว่าจอหลักเปิดอยู่ แล้วกด \"เริ่ม\" อีกครั้ง";
const ENCODING_FAILED: &str = "เข้ารหัสภาพไม่สำเร็จ กด \"เริ่ม\" อีกครั้ง ถ้ายังไม่ได้ให้อัปเดตไดรเวอร์การ์ดจอ";
const NOT_CAPTURED: &str = "จับภาพจอเสริมไม่ได้ กด \"เริ่ม\" อีกครั้ง ถ้ายังไม่ได้ให้ใช้แบบแสดงซ้ำจอหลักแทน";
const KEEPS_GOING_AWAY: &str = "จอเสริมหายไปหลายครั้งติดกัน ไดรเวอร์จอเสมือน Parsec อาจมีปัญหา รีสตาร์ตคอม (เลือก Restart ไม่ใช่ปิดแล้วเปิด) แล้วลองอีกครั้ง หรือใช้แบบแสดงซ้ำจอหลักแทน";

type Wake = Box<dyn Fn() + Send + Sync>;
type OnFit = Box<dyn Fn(Option<(u32, u32)>) + Send>;

/// One display, captured and encoded.
pub struct Screen {
    capture: Capture,
    wake: Arc<OnceLock<Wake>>,
    /// The capture time that `new_frame` last saw, and that of the image last encoded. An
    /// image that arrives between the two calls is then still new afterwards.
    seen: Option<Instant>,
    sent: Option<Instant>,
    encoder: Option<((u32, u32), Encoder)>,
    keyframe_wanted: bool,
}

impl Screen {
    pub fn primary() -> anyhow::Result<Screen> {
        let wake = Arc::default();
        // Without an additional display before it, this is tried only once.
        let deadline = vdd::last_removal().map(|at| at + CAPTURE_TIMEOUT);
        let capture = loop {
            match Capture::primary(waker(&wake)) {
                Err(_) if deadline.is_some_and(|at| Instant::now() < at) => {
                    thread::sleep(RETRY_INTERVAL);
                }
                capture => break capture.context(CAPTURE_FAILED)?,
            }
        };
        Screen::new(capture, wake)
    }

    /// The display with this `HMONITOR`. `wake` can be set later.
    fn monitor(monitor: isize, wake: Arc<OnceLock<Wake>>) -> anyhow::Result<Screen> {
        let capture = Capture::monitor(monitor, waker(&wake)).context(CAPTURE_FAILED)?;
        Screen::new(capture, wake)
    }

    fn new(capture: Capture, wake: Arc<OnceLock<Wake>>) -> anyhow::Result<Screen> {
        let deadline = Instant::now() + FIRST_IMAGE_TIMEOUT;
        while capture.captured_at().is_none() {
            ensure!(Instant::now() < deadline, CAPTURE_FAILED);
            thread::sleep(Duration::from_millis(5));
        }
        Ok(Screen {
            capture,
            wake,
            seen: None,
            sent: None,
            encoder: None,
            keyframe_wanted: false,
        })
    }

    fn try_encode(&mut self) -> anyhow::Result<Vec<EncodedFrame>> {
        let image = self.capture.latest().context("no image yet")?;
        let (size, encoder) = self.encoder.as_mut().context("no size yet")?;
        let wanted = std::mem::take(&mut self.keyframe_wanted);
        let result = encoder.encode(&image, wanted);
        let made_keyframe = |frames: &Vec<EncodedFrame>| frames.first().is_some_and(|f| f.keyframe);
        if !wanted || result.as_ref().is_ok_and(made_keyframe) {
            return result;
        }
        // This one does not make keyframes on request. A new one starts with a keyframe.
        *encoder = new_encoder(&self.capture, *size)?;
        encoder.encode(&image, false)
    }
}

impl FrameSource for Screen {
    fn configure(&mut self, out: (u32, u32)) -> anyhow::Result<()> {
        // Making an encoder takes long, and AMD's driver leaks a little every time.
        self.keyframe_wanted = self.encoder.as_ref().is_some_and(|(size, _)| *size == out);
        if !self.keyframe_wanted {
            self.encoder = None;
            let encoder = new_encoder(&self.capture, out).context(ENCODING_FAILED)?;
            self.encoder = Some((out, encoder));
        }
        Ok(())
    }

    fn on_new_frame(&mut self, wake: Wake) {
        // Only the first one counts: a source belongs to one session.
        _ = self.wake.set(wake);
    }

    fn new_frame(&mut self) -> Option<Instant> {
        self.seen = self.capture.captured_at();
        self.seen.filter(|_| self.seen != self.sent)
    }

    fn encode(&mut self, sharpen: bool) -> anyhow::Result<Vec<EncodedFrame>> {
        self.sent = self.seen;
        let encoder = self.encoder.as_ref();
        self.keyframe_wanted |= sharpen && encoder.is_some_and(|(_, e)| e.has_sharp_keyframes());
        self.try_encode().or_else(|e| {
            self.check()?;
            Err(e.context(ENCODING_FAILED))
        })
    }

    fn check(&mut self) -> anyhow::Result<()> {
        self.capture.check().context(CAPTURE_FAILED)
    }
}

/// Calls what is in `wake` by then.
fn waker(wake: &Arc<OnceLock<Wake>>) -> impl Fn() + Send + use<> {
    let wake = wake.clone();
    move || {
        if let Some(wake) = wake.get() {
            wake();
        }
    }
}

fn new_encoder(capture: &Capture, out: (u32, u32)) -> anyhow::Result<Encoder> {
    Encoder::new(capture.device(), capture.size(), out, FPS, BITRATE)
}

/// A display of our own beside the real ones, with the size of the picture that is asked for.
/// If it goes away, for example because the driver crashed, it is added again.
pub struct ExtendedDisplay {
    /// Before the display, so that it is dropped first. `None` until the first `configure`.
    shown: Option<Shown>,
    /// `None` only while it is replaced, or if that failed.
    display: Option<VirtualDisplay>,
    wake: Arc<OnceLock<Wake>>,
    on_fit: OnFit,
    recoveries: Recoveries,
}

/// What an `ExtendedDisplay` captures.
struct Shown {
    window: (u32, u32),
    /// As it was when the capture began.
    display: Display,
    screen: Screen,
}

impl ExtendedDisplay {
    /// Adds the display, which can take seconds. `on_fit` is told after every change whether
    /// the display fits the picture: the picture's size if it does not, otherwise `None`.
    pub fn new(
        on_fit: impl Fn(Option<(u32, u32)>) + Send + 'static,
    ) -> anyhow::Result<ExtendedDisplay> {
        Ok(ExtendedDisplay {
            shown: None,
            display: Some(VirtualDisplay::add()?),
            wake: Arc::default(),
            on_fit: Box::new(on_fit),
            recoveries: Recoveries::default(),
        })
    }

    fn virtual_display(&self) -> anyhow::Result<&VirtualDisplay> {
        self.display.as_ref().context(KEEPS_GOING_AWAY)
    }

    fn display(&self) -> anyhow::Result<Display> {
        self.virtual_display()?.display()
    }

    fn show(&mut self, window: (u32, u32)) -> anyhow::Result<()> {
        let fits = self.virtual_display()?.fit(window)?;
        (self.on_fit)((!fits).then_some(window));
        let display = self.display()?;
        // Whatever has changed, the old capture may never get another image.
        if self.shown.as_ref().is_none_or(|s| s.display != display) {
            self.shown = None;
            let (display, screen) = capture(self.virtual_display()?, &self.wake)?;
            self.shown = Some(Shown {
                window,
                display,
                screen,
            });
        }
        let shown = self.shown.as_mut().context(CAPTURE_FAILED)?;
        shown.window = window;
        shown.screen.configure(window)
    }

    /// Replaces the display, which went away with `error`.
    fn recover(&mut self, window: (u32, u32), mut error: anyhow::Error) -> anyhow::Result<()> {
        loop {
            if !self.recoveries.allow(Instant::now()) {
                return Err(error.context(KEEPS_GOING_AWAY));
            }
            eprintln!("adding the virtual display again: {error:#}");
            self.shown = None;
            self.display = None;
            self.display = Some(add_again()?);
            match self.show(window) {
                Err(e) if self.display().is_err() => error = e,
                result => return result,
            }
        }
    }
}

impl FrameSource for ExtendedDisplay {
    fn configure(&mut self, out: (u32, u32)) -> anyhow::Result<()> {
        match self.show(out) {
            Err(e) if self.display().is_err() => self.recover(out, e),
            result => result,
        }
    }

    fn on_new_frame(&mut self, wake: Wake) {
        _ = self.wake.set(wake);
    }

    fn new_frame(&mut self) -> Option<Instant> {
        self.shown.as_mut()?.screen.new_frame()
    }

    fn encode(&mut self, sharpen: bool) -> anyhow::Result<Vec<EncodedFrame>> {
        let shown = self.shown.as_mut().context(CAPTURE_FAILED)?;
        shown.screen.encode(sharpen)
    }

    fn check(&mut self) -> anyhow::Result<()> {
        let Some(shown) = &mut self.shown else {
            return Ok(());
        };
        let Err(e) = shown.screen.check() else {
            return Ok(());
        };
        let (window, monitor) = (shown.window, shown.display.monitor);
        match self.display() {
            // Still there. Windows changes the handle when any of the displays changes.
            Ok(now) if now.monitor != monitor => self.configure(window),
            _ => self.recover(window, e),
        }
    }
}

/// Captures `display` as it is now, as soon as Windows allows it and has the right size.
fn capture(
    display: &VirtualDisplay,
    wake: &Arc<OnceLock<Wake>>,
) -> anyhow::Result<(Display, Screen)> {
    let deadline = Instant::now() + CAPTURE_TIMEOUT;
    loop {
        let now = display.display()?;
        let screen = Screen::monitor(now.monitor, wake.clone());
        let is_late = Instant::now() >= deadline;
        match screen {
            Ok(screen) if screen.capture.size() == now.size || is_late => {
                return Ok((now, screen));
            }
            Err(e) if is_late => return Err(e.context(NOT_CAPTURED)),
            _ => thread::sleep(RETRY_INTERVAL),
        }
    }
}

/// Adds a display even if the driver has just crashed.
fn add_again() -> anyhow::Result<VirtualDisplay> {
    let deadline = Instant::now() + RESTART_TIMEOUT;
    loop {
        match VirtualDisplay::add() {
            Err(_) if Instant::now() < deadline => thread::sleep(RETRY_INTERVAL),
            result => return result,
        }
    }
}

/// When the display was added again. A driver that keeps failing must not go on for ever.
#[derive(Default)]
struct Recoveries(VecDeque<Instant>);

impl Recoveries {
    const MAX: usize = 2;
    const PERIOD: Duration = Duration::from_secs(60);

    /// Whether there may be one more now. If so, it counts.
    fn allow(&mut self, now: Instant) -> bool {
        self.0.retain(|at| now < *at + Self::PERIOD);
        let allowed = self.0.len() < Self::MAX;
        if allowed {
            self.0.push_back(now);
        }
        allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, mpsc};
    use std::thread::JoinHandle;

    use windows::Win32::Foundation::{COLORREF, RECT};
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::HiDpi::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;

    use crate::decoder::{Picture, decode};
    use crate::displays::attached;
    use crate::layout::Rect;

    #[test]
    #[ignore = "needs a desktop session"]
    fn every_configure_is_followed_by_a_keyframe() {
        let mut display = Screen::primary().unwrap();
        assert!(display.new_frame().is_some());
        // Twice the same size, so that the encoder is used again.
        for out in [(1280, 720), (1280, 720), (720, 1280)] {
            display.configure(out).unwrap();
            for (asked, expected) in [(false, true), (false, false), (true, true), (false, false)] {
                display.new_frame();
                let frames = display.encode(asked).unwrap();
                assert_eq!(frames.len(), 1);
                assert_eq!(frames[0].keyframe, expected, "{out:?}");
            }
        }
    }

    #[test]
    #[ignore = "needs a desktop session"]
    fn an_encoder_that_fails_to_make_a_keyframe_is_replaced() {
        let mut display = Screen::primary().unwrap();
        display.configure((1280, 720)).unwrap();
        display.encode(false).unwrap();
        let break_encoder = |display: &Screen| {
            let (_, encoder) = display.encoder.as_ref().unwrap();
            encoder.shut_down();
        };
        break_encoder(&display);
        assert!(display.encode(true).unwrap()[0].keyframe);
        assert!(!display.encode(false).unwrap()[0].keyframe);

        // The device needs the frames before this one, so a new encoder is no help.
        break_encoder(&display);
        assert!(display.encode(false).is_err());
    }

    #[test]
    fn a_display_that_keeps_going_away_is_given_up() {
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let mut recoveries = Recoveries::default();
        assert!(recoveries.allow(after(0)));
        assert!(recoveries.allow(after(30)));
        assert!(!recoveries.allow(after(59)));
        // The first one is long ago now, but the second is not.
        assert!(recoveries.allow(after(61)));
        assert!(!recoveries.allow(after(89)));
        assert!(recoveries.allow(after(91)));
    }

    // ---- The additional display ----

    const LANDSCAPE: (u32, u32) = (1280, 800);
    const PORTRAIT: (u32, u32) = (800, 1280);

    struct Color {
        /// 0xBBGGRR
        rgb: u32,
        /// The same in BT.709 limited range: Y, Cb, Cr.
        encoded: [u8; 3],
    }
    const RED: Color = Color {
        rgb: 0x00_00_FF,
        encoded: [63, 102, 240],
    };
    const GREEN: Color = Color {
        rgb: 0x00_FF_00,
        encoded: [173, 42, 26],
    };

    /// A window of one color. It takes no focus, and draws itself all the time. Dropping it
    /// closes it; that must come before the end of its display, or Windows would move it.
    struct Patch {
        stop: Option<mpsc::Sender<()>>,
        thread: Option<JoinHandle<()>>,
    }

    impl Patch {
        /// Covers `area` of `display`, in real pixels.
        fn new(display: &Display, area: Rect, color: &Color) -> Patch {
            let real = attached().unwrap().into_iter().find(|d| d.primary).unwrap();
            let left = display.origin.0;
            assert!(left >= real.size.0 as i32, "would cover the real display");
            let (x, y) = (left + area.x as i32, display.origin.1 + area.y as i32);
            let (stop, stopped) = mpsc::channel();
            let (ready, is_ready) = mpsc::channel();
            let rgb = COLORREF(color.rgb);
            let thread = thread::spawn(move || unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                let window = CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    w!("CastNoah test"),
                    WS_POPUP | WS_VISIBLE,
                    x,
                    y,
                    area.w as i32,
                    area.h as i32,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                let brush = CreateSolidBrush(rgb);
                loop {
                    let mut message = MSG::default();
                    while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&message);
                    }
                    let mut all = RECT::default();
                    GetClientRect(window, &mut all).unwrap();
                    let context = GetDC(Some(window));
                    FillRect(context, &all, brush);
                    ReleaseDC(Some(window), context);
                    _ = ready.send(());
                    let wait = stopped.recv_timeout(Duration::from_millis(15));
                    if wait != Err(mpsc::RecvTimeoutError::Timeout) {
                        break;
                    }
                }
                DestroyWindow(window).unwrap();
                _ = DeleteObject(brush.into());
            });
            is_ready.recv().unwrap();
            Patch {
                stop: Some(stop),
                thread: Some(thread),
            }
        }
    }

    impl Drop for Patch {
        fn drop(&mut self) {
            drop(self.stop.take());
            _ = self.thread.take().unwrap().join();
        }
    }

    fn area(x: u32, y: u32, w: u32, h: u32) -> Rect {
        Rect { x, y, w, h }
    }

    /// The first pixel in `area` that is not `color`.
    fn wrong_pixel(picture: &Picture, area: Rect, color: &Color) -> Option<(u32, u32, [u8; 3])> {
        let all =
            (area.y..area.y + area.h).flat_map(|y| (area.x..area.x + area.w).map(move |x| (x, y)));
        let mut pixels = all.map(|(x, y)| (x, y, picture.at(x, y)));
        pixels.find(|(_, _, got)| (0..3).any(|i| got[i].abs_diff(color.encoded[i]) > 8))
    }

    /// The displays without their handles, which change for all of them when one comes or goes.
    fn arrangement() -> Vec<Display> {
        let mut displays = attached().unwrap();
        displays.iter_mut().for_each(|display| display.monitor = 0);
        displays
    }

    /// The primary display can be shown at once, too.
    fn assert_back_to(before: Vec<Display>) {
        assert_eq!(arrangement(), before);
        let start = Instant::now();
        Screen::primary().unwrap();
        println!("primary display captured after {:?}", start.elapsed());
    }

    type Fits = Arc<Mutex<Vec<Option<(u32, u32)>>>>;

    /// An additional display, and what it says about its fit.
    fn extended() -> (ExtendedDisplay, Fits) {
        let fits = Fits::default();
        let on_fit = {
            let fits = fits.clone();
            move |window| fits.lock().unwrap().push(window)
        };
        (ExtendedDisplay::new(on_fit).unwrap(), fits)
    }

    /// Direct3D notices every change to the displays, even one to the same mode.
    fn changes_displays(action: impl FnOnce()) -> bool {
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
        action();
        !unsafe { factory.IsCurrent() }.as_bool()
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn extended_display_follows_rotation() {
        let before = arrangement();
        let start = Instant::now();
        let (mut source, fits) = extended();
        println!("added after {:?}", start.elapsed());
        // Enough for both directions.
        let cover = Patch::new(&source.display().unwrap(), area(0, 0, 1280, 1280), &GREEN);
        let mut changes = Vec::new();
        for (w, h) in [LANDSCAPE, PORTRAIT, PORTRAIT, LANDSCAPE] {
            let start = Instant::now();
            changes.push(changes_displays(|| source.configure((w, h)).unwrap()));
            assert!(source.new_frame().is_some());
            let frames = source.encode(false).unwrap();
            println!("{w}x{h}: first frame after {:?}", start.elapsed());
            assert!(frames[0].keyframe);
            let wrong = wrong_pixel(&decode(&frames, (w, h)), area(0, 0, w, h), &GREEN);
            assert_eq!(wrong, None, "{w}x{h}");
            assert_eq!(source.display().unwrap().size, (w, h));
            assert_eq!(arrangement().len(), before.len() + 1);
            // Direct3D notices them up to a second later.
            thread::sleep(Duration::from_secs(1));
        }
        assert_eq!(changes[1..], [true, false, true]);
        assert!(fits.lock().unwrap().iter().all(Option::is_none));
        drop(cover);
        drop(source);
        assert_back_to(before);
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn extended_display_shows_a_window_on_it() {
        let before = arrangement();
        let (mut source, _) = extended();
        source.configure(LANDSCAPE).unwrap();
        let display = source.display().unwrap();
        let everything = area(0, 0, LANDSCAPE.0, LANDSCAPE.1);
        let backdrop = Patch::new(&display, everything, &GREEN);
        let window = Patch::new(&display, area(200, 100, 400, 300), &RED);
        let mut frames = Vec::new();
        let start = Instant::now();
        // Everything else would be from the primary display, or from under the windows.
        let expected = [
            (area(0, 0, 1280, 96), &GREEN),
            (area(0, 404, 1280, 396), &GREEN),
            (area(0, 0, 196, 800), &GREEN),
            (area(604, 0, 676, 800), &GREEN),
            (area(204, 104, 392, 292), &RED),
        ];
        loop {
            source.new_frame();
            frames.extend(source.encode(false).unwrap());
            let picture = decode(&frames, LANDSCAPE);
            let wrong = expected
                .iter()
                .find_map(|(area, color)| wrong_pixel(&picture, *area, color));
            if wrong.is_none() {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(3), "{wrong:?}");
            thread::sleep(Duration::from_millis(50));
        }
        drop((window, backdrop));
        drop(source);
        assert_back_to(before);
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn a_display_that_goes_away_is_added_again() {
        let before = arrangement();
        let (mut source, _) = extended();
        source.configure(LANDSCAPE).unwrap();
        source.encode(false).unwrap();
        let wait_for_loss = |source: &ExtendedDisplay| {
            source.virtual_display().unwrap().take_away();
            let old = source.shown.as_ref().unwrap().display.name.clone();
            while attached().unwrap().iter().any(|d| d.name == old) {
                thread::sleep(Duration::from_millis(20));
            }
        };
        // Noticed by the check that comes every second.
        wait_for_loss(&source);
        let start = Instant::now();
        source.check().unwrap();
        println!("back after {:?}", start.elapsed());
        assert_eq!(source.display().unwrap().size, LANDSCAPE);
        assert!(source.new_frame().is_some());
        assert!(source.encode(false).unwrap()[0].keyframe);
        source.check().unwrap();

        // Noticed while the device is turned.
        wait_for_loss(&source);
        source.configure(PORTRAIT).unwrap();
        assert_eq!(source.display().unwrap().size, PORTRAIT);
        assert!(source.encode(false).unwrap()[0].keyframe);
        assert_eq!(arrangement().len(), before.len() + 1);

        wait_for_loss(&source);
        let error = source.check().unwrap_err();
        assert_eq!(error.to_string(), KEEPS_GOING_AWAY);
        drop(source);
        assert_back_to(before);
    }
}
