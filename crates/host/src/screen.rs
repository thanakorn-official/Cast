//! The primary display or an additional one as a source of encoded frames.

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};

use crate::capture::Capture;
use crate::displays::Display;
use crate::encoder::{EncodedFrame, Encoder};
use crate::patience::{Interrupted, Patience};
use crate::session::FrameSource;
use crate::vdd::{self, GONE, Presence, Unfitted, VirtualDisplay};
use crate::words::Words;

/// For up to `USUAL_FPS`, and in proportion for more, so that each picture stays as sharp.
const BITRATE: u32 = 8_000_000;
const USUAL_FPS: u32 = 60;
/// A new capture begins with an image, even if the screen is still.
const FIRST_IMAGE_TIMEOUT: Duration = Duration::from_secs(3);

/// Windows refuses to capture a new display at first: usually for 1 to 4 s, once in a while for
/// 35 s. After one has gone away, the same goes for the primary display. This covers everything
/// that one `configure` or `check` tries.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(45);
/// Windows restarts a driver that crashed in about 0.4 s.
const RESTART_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_INTERVAL: Duration = Duration::from_millis(50);

const CAPTURE_FAILED: Words = Words(
    "จับภาพหน้าจอคอมไม่ได้ (จอถูกถอดหรือปิด หรือการ์ดจอเริ่มทำงานใหม่) ตรวจว่าจอหลักเปิดอยู่ แล้วกด \"เริ่ม\" อีกครั้ง",
    "The PC's screen cannot be captured (it was unplugged or switched off, or the graphics card restarted). Check that the main screen is on, then press \"Start\" again",
);
const ENCODING_FAILED: Words = Words(
    "เข้ารหัสภาพไม่สำเร็จ กด \"เริ่ม\" อีกครั้ง ถ้ายังไม่ได้ให้อัปเดตไดรเวอร์การ์ดจอ",
    "Encoding the picture failed. Press \"Start\" again, and if that does not help, update the graphics driver",
);
const NOT_CAPTURED: Words = Words(
    "จับภาพจอเสริมไม่ได้ กด \"เริ่ม\" อีกครั้ง ถ้ายังไม่ได้ให้ใช้แบบแสดงซ้ำจอหลักแทน",
    "The extra screen cannot be captured. Press \"Start\" again, and if that does not help, duplicate the main screen instead",
);
const KEEPS_GOING_AWAY: Words = Words(
    "จอเสริมหายไปหลายครั้งติดกัน ไดรเวอร์จอเสมือน Parsec อาจมีปัญหา รีสตาร์ตคอม (เลือก Restart ไม่ใช่ปิดแล้วเปิด) แล้วลองอีกครั้ง หรือใช้แบบแสดงซ้ำจอหลักแทน",
    "The extra screen went away several times in a row. The Parsec display driver may have a problem: restart the PC (choose Restart, not off and on) and try again, or duplicate the main screen instead",
);

type Wake = Box<dyn Fn() + Send + Sync>;
type OnFit = Box<dyn Fn(Option<Unfitted>) + Send>;

/// The size of the encoded picture, and how many there are in a second at most.
type Picture = ((u32, u32), u32);

/// One display, captured and encoded.
pub struct Screen {
    capture: Capture,
    wake: Arc<OnceLock<Wake>>,
    /// The capture time that `new_frame` last saw, and that of the image last encoded. An
    /// image that arrives between the two calls is then still new afterwards.
    seen: Option<Instant>,
    sent: Option<Instant>,
    /// With the size and the rate that it was made for.
    encoder: Option<(Picture, Encoder)>,
    keyframe_wanted: bool,
    /// What the user reads when it cannot be captured.
    capture_failed: Words,
}

impl Screen {
    /// The primary display. Right after an additional one was removed, this can take long.
    pub fn primary(patience: &Patience) -> anyhow::Result<Screen> {
        let wake = Arc::default();
        let capture = retried(
            || Ok(Capture::primary(waker(&wake))),
            |_| true,
            primary_deadline(vdd::last_removal(), Instant::now()),
            patience,
        )
        .context(CAPTURE_FAILED)?;
        Screen::new(capture, wake, CAPTURE_FAILED, patience)
    }

    /// An additional display, which has this `HMONITOR`. `wake` can be set later.
    fn additional(
        monitor: isize,
        wake: Arc<OnceLock<Wake>>,
        patience: &Patience,
    ) -> anyhow::Result<Screen> {
        let capture = Capture::monitor(monitor, waker(&wake)).context(NOT_CAPTURED)?;
        Screen::new(capture, wake, NOT_CAPTURED, patience)
    }

    fn new(
        capture: Capture,
        wake: Arc<OnceLock<Wake>>,
        capture_failed: Words,
        patience: &Patience,
    ) -> anyhow::Result<Screen> {
        let deadline = Instant::now() + FIRST_IMAGE_TIMEOUT;
        while capture.captured_at().is_none() {
            ensure!(Instant::now() < deadline, capture_failed);
            patience.sleep(Duration::from_millis(5))?;
        }
        Ok(Screen {
            capture_failed,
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
        let (picture, encoder) = self.encoder.as_mut().context("no size yet")?;
        let wanted = std::mem::take(&mut self.keyframe_wanted);
        let result = encoder.encode(&image, wanted);
        let made_keyframe = |frames: &Vec<EncodedFrame>| frames.first().is_some_and(|f| f.keyframe);
        if !wanted || result.as_ref().is_ok_and(made_keyframe) {
            return result;
        }
        // This one does not make keyframes on request. A new one starts with a keyframe.
        *encoder = new_encoder(&self.capture, *picture)?;
        encoder.encode(&image, false)
    }
}

impl FrameSource for Screen {
    fn configure(&mut self, out: (u32, u32), fps: u32) -> anyhow::Result<()> {
        let picture = (out, fps);
        // Making an encoder takes long, and AMD's driver leaks a little every time.
        self.keyframe_wanted = self
            .encoder
            .as_ref()
            .is_some_and(|(made_for, _)| *made_for == picture);
        if !self.keyframe_wanted {
            self.encoder = None;
            let encoder = new_encoder(&self.capture, picture).context(ENCODING_FAILED)?;
            self.encoder = Some((picture, encoder));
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
        self.capture.check().context(self.capture_failed)
    }

    fn monitor(&self) -> Option<isize> {
        Some(self.capture.monitor_handle())
    }

    fn show_pointer(&mut self, on: bool) {
        self.capture.show_pointer(on);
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

fn new_encoder(capture: &Capture, (out, fps): Picture) -> anyhow::Result<Encoder> {
    let new = |fps: u32| {
        let bitrate = BITRATE / USUAL_FPS * fps.max(USUAL_FPS);
        Encoder::new(capture.device(), capture.size(), out, fps, bitrate)
    };
    new(fps).or_else(|e| {
        if fps <= USUAL_FPS {
            return Err(e);
        }
        // It only uses the number to spread the bits, and still takes as many pictures.
        eprintln!("no encoder for {fps} pictures a second: {e:#}");
        new(USUAL_FPS)
    })
}

/// Until when to try to capture the primary display. If no display was removed before, that is
/// `now`, so it is tried only once.
fn primary_deadline(last_removal: Option<Instant>, now: Instant) -> Instant {
    last_removal.map_or(now, |at| at + CAPTURE_TIMEOUT)
}

/// What `attempt` returns, once that is right. After `deadline` anything else will do, but
/// before it a failure only means another attempt, unless it is an outer one.
fn retried<T>(
    mut attempt: impl FnMut() -> anyhow::Result<anyhow::Result<T>>,
    is_right: impl Fn(&T) -> bool,
    deadline: Instant,
    patience: &Patience,
) -> anyhow::Result<T> {
    loop {
        let result = attempt()?;
        patience.check()?;
        let is_late = Instant::now() >= deadline;
        match result {
            Ok(found) if is_late || is_right(&found) => return Ok(found),
            Err(e) if is_late => return Err(e),
            // Not kept until the next one is there.
            unusable => drop(unusable),
        }
        patience.sleep(RETRY_INTERVAL)?;
    }
}

/// A display of our own beside the real ones, with the size of the picture that is asked for.
/// If it goes away, for example because the driver crashed, it is added again.
pub struct ExtendedDisplay {
    stage: Stage,
    recoveries: Recoveries,
}

/// The display, and what captures it.
struct Stage {
    /// Before the display, so that it is dropped first. `None` until the first `configure`.
    shown: Option<Shown>,
    /// `None` only while it is replaced, or if that failed.
    display: Option<VirtualDisplay>,
    /// It is to be the only display.
    sole: bool,
    wake: Arc<OnceLock<Wake>>,
    on_fit: OnFit,
    patience: Patience,
}

/// What a `Stage` captures.
struct Shown {
    window: Picture,
    /// As it was when the capture began.
    display: Display,
    screen: Screen,
}

impl ExtendedDisplay {
    /// Adds the display, which can take seconds. `on_fit` is told after every change whether
    /// the display suits the device. If it is to be the `sole` one, the others are off meanwhile.
    pub fn new(
        sole: bool,
        on_fit: impl Fn(Option<Unfitted>) + Send + 'static,
        patience: &Patience,
    ) -> anyhow::Result<ExtendedDisplay> {
        Ok(ExtendedDisplay {
            stage: Stage {
                shown: None,
                display: Some(VirtualDisplay::add_as(sole, patience)?),
                sole,
                wake: Arc::default(),
                on_fit: Box::new(on_fit),
                patience: patience.clone(),
            },
            recoveries: Recoveries::default(),
        })
    }
}

impl Stage {
    fn virtual_display(&self) -> anyhow::Result<&VirtualDisplay> {
        self.display.as_ref().context(KEEPS_GOING_AWAY)
    }

    /// Captures the display as it is now, as soon as Windows allows it and has the right size.
    fn capture(&self, deadline: Instant) -> anyhow::Result<(Display, Screen)> {
        let display = self.virtual_display()?;
        let attempt = || {
            let now = display.display()?;
            let screen = Screen::additional(now.monitor, self.wake.clone(), &self.patience);
            Ok(screen.map(|screen| (now, screen)))
        };
        let has_its_size = |(now, screen): &(Display, Screen)| screen.capture.size() == now.size;
        retried(attempt, has_its_size, deadline, &self.patience)
    }
}

/// What can be done with an additional display. In the tests there is none.
trait Showing {
    /// Fits the display to `window` and captures it, which may take until `deadline`.
    fn show(&mut self, window: Picture, deadline: Instant) -> anyhow::Result<()>;
    fn presence(&self) -> Presence;
    /// Makes the next `show` begin a new capture.
    fn end_capture(&mut self);
    /// Removes what is left of the display and adds another one.
    fn replace(&mut self, deadline: Instant) -> anyhow::Result<()>;
}

impl Showing for Stage {
    fn show(&mut self, window: Picture, deadline: Instant) -> anyhow::Result<()> {
        let display = self.virtual_display()?;
        display.stay_sole();
        let unfitted = display.fit(window.0, window.1)?;
        let display = display.display()?;
        (self.on_fit)(unfitted);
        // Whatever has changed, the old capture may never get another image.
        if self.shown.as_ref().is_none_or(|s| s.display != display) {
            self.shown = None;
            let (display, screen) = self.capture(deadline)?;
            self.shown = Some(Shown {
                window,
                display,
                screen,
            });
        }
        let shown = self.shown.as_mut().context(NOT_CAPTURED)?;
        shown.window = window;
        shown.screen.configure(window.0, window.1)
    }

    fn presence(&self) -> Presence {
        let display = self.display.as_ref();
        display.map_or(Presence::Gone, VirtualDisplay::presence)
    }

    fn end_capture(&mut self) {
        self.shown = None;
    }

    fn replace(&mut self, deadline: Instant) -> anyhow::Result<()> {
        self.patience.check()?;
        self.shown = None;
        self.display = None;
        self.display = Some(add_again(self.sole, deadline, &self.patience)?);
        Ok(())
    }
}

/// What follows when an additional display cannot be shown, or not any more.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Next {
    /// Only the capture has ended, because the displays have changed.
    Show,
    /// The display is well, so another capture may work.
    CaptureAgain,
    Replace,
    /// The user has switched the display off, and it stays so.
    End,
    /// With the error as it is.
    Fail,
}

/// `captured` is the `HMONITOR` whose capture has ended, or `None` if showing the display
/// failed, which has already tried long enough.
fn next_step(
    error: &anyhow::Error,
    captured: Option<isize>,
    presence: impl FnOnce() -> Presence,
) -> Next {
    if error.is::<Interrupted>() {
        return Next::Fail;
    }
    match (presence(), captured) {
        (Presence::Gone, _) => Next::Replace,
        (Presence::Off, _) => Next::End,
        (Presence::Shown(_), None) => Next::Fail,
        (Presence::Shown(now), Some(monitor)) if now.monitor != monitor => Next::Show,
        (Presence::Shown(_), Some(_)) => Next::CaptureAgain,
    }
}

impl FrameSource for ExtendedDisplay {
    fn configure(&mut self, out: (u32, u32), fps: u32) -> anyhow::Result<()> {
        let deadline = Instant::now() + CAPTURE_TIMEOUT;
        self.recoveries.show(&mut self.stage, (out, fps), deadline)
    }

    fn on_new_frame(&mut self, wake: Wake) {
        _ = self.stage.wake.set(wake);
    }

    fn new_frame(&mut self) -> Option<Instant> {
        self.stage.shown.as_mut()?.screen.new_frame()
    }

    fn encode(&mut self, sharpen: bool) -> anyhow::Result<Vec<EncodedFrame>> {
        let shown = self.stage.shown.as_mut().context(NOT_CAPTURED)?;
        shown.screen.encode(sharpen)
    }

    fn check(&mut self) -> anyhow::Result<()> {
        if let Some(display) = &self.stage.display {
            display.stay_sole();
        }
        let Some(shown) = &mut self.stage.shown else {
            return Ok(());
        };
        let Err(e) = shown.screen.check() else {
            return Ok(());
        };
        let (window, monitor) = (shown.window, shown.display.monitor);
        let deadline = Instant::now() + CAPTURE_TIMEOUT;
        self.recoveries
            .show_again(&mut self.stage, window, monitor, e, deadline)
    }

    fn monitor(&self) -> Option<isize> {
        self.stage.shown.as_ref()?.screen.monitor()
    }

    fn show_pointer(&mut self, on: bool) {
        if let Some(shown) = &mut self.stage.shown {
            shown.screen.show_pointer(on);
        }
    }
}

/// Adds a display even if the driver has just crashed.
fn add_again(sole: bool, deadline: Instant, patience: &Patience) -> anyhow::Result<VirtualDisplay> {
    let deadline = deadline.min(Instant::now() + RESTART_TIMEOUT);
    loop {
        match VirtualDisplay::add_as(sole, patience) {
            Err(_) if Instant::now() < deadline => patience.sleep(RETRY_INTERVAL)?,
            result => return result,
        }
    }
}

/// When the display was added or captured again. What keeps failing must not go on for ever.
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

    /// Shows the display, and replaces it if it goes away meanwhile. `deadline` holds for all
    /// of that together.
    fn show(
        &mut self,
        stage: &mut impl Showing,
        window: Picture,
        deadline: Instant,
    ) -> anyhow::Result<()> {
        while let Err(e) = stage.show(window, deadline) {
            let next = next_step(&e, None, || stage.presence());
            self.prepare(stage, next, e, deadline)?;
        }
        Ok(())
    }

    /// Shows the display again after the capture of `monitor` has ended with `error`.
    fn show_again(
        &mut self,
        stage: &mut impl Showing,
        window: Picture,
        monitor: isize,
        error: anyhow::Error,
        deadline: Instant,
    ) -> anyhow::Result<()> {
        let next = next_step(&error, Some(monitor), || stage.presence());
        self.prepare(stage, next, error, deadline)?;
        self.show(stage, window, deadline)
    }

    /// Does what has to come before the display is shown again after `error`, or fails if it
    /// is not to be shown again.
    fn prepare(
        &mut self,
        stage: &mut impl Showing,
        next: Next,
        error: anyhow::Error,
        deadline: Instant,
    ) -> anyhow::Result<()> {
        let now = Instant::now();
        match next {
            Next::Show => Ok(()),
            Next::CaptureAgain if self.allow(now) => {
                eprintln!("capturing the virtual display again: {error:#}");
                stage.end_capture();
                Ok(())
            }
            Next::CaptureAgain | Next::Fail => Err(error),
            Next::End => Err(error.context(GONE)),
            // Another one could not be captured in time.
            Next::Replace if now >= deadline => Err(error),
            Next::Replace if self.allow(now) => {
                eprintln!("adding the virtual display again: {error:#}");
                stage.replace(deadline)
            }
            Next::Replace => Err(error.context(KEEPS_GOING_AWAY)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::sync::{Mutex, mpsc};
    use std::thread::{self, JoinHandle};

    use anyhow::anyhow;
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
        let mut display = Screen::primary(&Patience::default()).unwrap();
        assert!(display.new_frame().is_some());
        // Twice the same size, so that the encoder is used again.
        for out in [(1280, 720), (1280, 720), (720, 1280)] {
            display.configure(out, 60).unwrap();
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
        let mut display = Screen::primary(&Patience::default()).unwrap();
        display.configure((1280, 720), 60).unwrap();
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

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_refused_attempt_is_repeated_until_it_works() {
        let (calls, patience) = (Cell::new(0), Patience::default());
        let attempt = || {
            calls.set(calls.get() + 1);
            ensure!(calls.get() < 99, "outer");
            Ok(match calls.get() {
                1 | 2 => Err(anyhow!("refused")),
                calls => Ok(calls),
            })
        };
        let far = Instant::now() + 10 * CAPTURE_TIMEOUT;
        assert_eq!(retried(attempt, |_| true, far, &patience).unwrap(), 3);
        // The third has the wrong size.
        calls.set(0);
        assert_eq!(retried(attempt, |n| *n == 5, far, &patience).unwrap(), 5);
        // The display is gone, so there is no point in going on.
        calls.set(98);
        let error = retried(attempt, |_| true, far, &patience).unwrap_err();
        assert_eq!((error.to_string().as_str(), calls.get()), ("outer", 99));
    }

    #[test]
    fn at_the_deadline_the_last_attempt_counts() {
        let patience = Patience::default();
        let start = Instant::now();
        let refused = || Ok(Err::<u32, _>(anyhow!("refused")));
        let error = retried(refused, |_| true, start + 120 * MS, &patience).unwrap_err();
        assert_eq!(error.to_string(), "refused");
        assert!((120..400).contains(&start.elapsed().as_millis()));
        // A wrong size is better than nothing, but only then.
        let start = Instant::now();
        let wrong = retried(|| Ok(Ok(7)), |_| false, start + 120 * MS, &patience);
        assert_eq!(wrong.unwrap(), 7);
        assert!(start.elapsed() >= 120 * MS);
    }

    #[test]
    fn a_stop_ends_the_attempts() {
        let patience = Patience::default();
        let start = Instant::now();
        let result = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(100 * MS);
                patience.stop();
            });
            let refused = || Ok(Err::<u32, _>(anyhow!("refused")));
            retried(refused, |_| true, start + CAPTURE_TIMEOUT, &patience)
        });
        assert!(result.unwrap_err().is::<Interrupted>());
        assert!(start.elapsed() < 400 * MS);
        // Even what works is not wanted any more.
        let result = retried(|| Ok(Ok(7)), |_| true, start, &patience);
        assert!(result.unwrap_err().is::<Interrupted>());
    }

    #[test]
    fn the_primary_display_is_tried_once_unless_another_was_removed() {
        let now = Instant::now();
        assert_eq!(primary_deadline(None, now), now);
        let removed = now - 5 * MS;
        assert_eq!(
            primary_deadline(Some(removed), now),
            removed + CAPTURE_TIMEOUT
        );

        let calls = Cell::new(0);
        let refused = || {
            calls.set(calls.get() + 1);
            Ok(Err::<u32, _>(anyhow!("refused")))
        };
        let deadline = primary_deadline(None, Instant::now());
        assert!(retried(refused, |_| true, deadline, &Patience::default()).is_err());
        assert_eq!(calls.get(), 1);
    }

    fn at(monitor: isize) -> Presence {
        Presence::Shown(Display {
            name: "a".into(),
            monitor,
            size: LANDSCAPE,
            origin: (0, 0),
            primary: false,
            hz: 60,
        })
    }

    #[test]
    fn what_follows_a_failure_depends_on_the_display() {
        let failed = anyhow!("a test").context(NOT_CAPTURED);
        let next = |captured, presence| next_step(&failed, captured, || presence);
        assert_eq!(next(Some(1), at(1)), Next::CaptureAgain);
        // Windows changes the handle when any of the displays changes.
        assert_eq!(next(Some(1), at(2)), Next::Show);
        assert_eq!(next(None, at(1)), Next::Fail);
        for captured in [None, Some(1)] {
            assert_eq!(next(captured, Presence::Gone), Next::Replace);
            assert_eq!(next(captured, Presence::Off), Next::End);
            // Nobody waits for the answer.
            let interrupted = anyhow::Error::from(Interrupted).context(NOT_CAPTURED);
            let unseen = || panic!("looked at the display");
            assert_eq!(next_step(&interrupted, captured, unseen), Next::Fail);
        }
    }

    /// Plays an additional display: the results of `show`, and where the display is after it.
    #[derive(Default)]
    struct FakeStage {
        results: VecDeque<(anyhow::Result<()>, Option<Presence>)>,
        presence: RefCell<Option<Presence>>,
        /// How long `show` takes.
        takes: Duration,
        steps: Vec<&'static str>,
        deadlines: Vec<Instant>,
    }

    impl FakeStage {
        fn new(results: Vec<(anyhow::Result<()>, Option<Presence>)>) -> FakeStage {
            FakeStage {
                results: results.into(),
                ..Default::default()
            }
        }
    }

    impl Showing for FakeStage {
        fn show(&mut self, _: super::Picture, deadline: Instant) -> anyhow::Result<()> {
            self.steps.push("show");
            self.deadlines.push(deadline);
            thread::sleep(self.takes);
            let (result, presence) = self.results.pop_front().expect("shown too often");
            self.presence = RefCell::new(presence);
            result
        }

        fn presence(&self) -> Presence {
            self.presence.take().expect("not asked for")
        }

        fn end_capture(&mut self) {
            self.steps.push("end capture");
        }

        fn replace(&mut self, deadline: Instant) -> anyhow::Result<()> {
            self.steps.push("replace");
            self.deadlines.push(deadline);
            Ok(())
        }
    }

    fn failure() -> anyhow::Result<()> {
        Err(anyhow!("a test").context(NOT_CAPTURED))
    }

    fn soon() -> Instant {
        Instant::now() + CAPTURE_TIMEOUT
    }

    #[test]
    fn one_deadline_covers_every_display_that_is_added() {
        let gone = || (failure(), Some(Presence::Gone));
        let mut stage = FakeStage::new(vec![gone(), gone(), (Ok(()), None)]);
        let deadline = soon();
        let mut recoveries = Recoveries::default();
        recoveries
            .show(&mut stage, (LANDSCAPE, 60), deadline)
            .unwrap();
        assert_eq!(stage.steps, ["show", "replace", "show", "replace", "show"]);
        assert_eq!(stage.deadlines, [deadline; 5]);

        // That was twice already.
        stage.results = [gone()].into();
        let error = recoveries
            .show(&mut stage, (LANDSCAPE, 60), soon())
            .unwrap_err();
        assert_eq!(error.to_string(), KEEPS_GOING_AWAY);

        // No other display is added when the time is up.
        let mut stage = FakeStage::new(vec![gone()]);
        stage.takes = 60 * MS;
        let deadline = Instant::now() + 30 * MS;
        let result = Recoveries::default().show(&mut stage, (LANDSCAPE, 60), deadline);
        assert_eq!(result.unwrap_err().to_string(), NOT_CAPTURED);
        assert_eq!(stage.steps, ["show"]);
    }

    #[test]
    fn an_interruption_never_adds_another_display() {
        let interrupted = || anyhow::Error::from(Interrupted);
        let mut recoveries = Recoveries::default();
        let mut stage = FakeStage::new(vec![(Err(interrupted()), None)]);
        let result = recoveries.show(&mut stage, (LANDSCAPE, 60), soon());
        assert!(result.unwrap_err().is::<Interrupted>());
        assert_eq!(stage.steps, ["show"]);

        // The same while it is shown again.
        let mut stage = FakeStage::new(vec![(Err(interrupted()), None)]);
        stage.presence = RefCell::new(Some(at(2)));
        let ended = failure().unwrap_err();
        let result = recoveries.show_again(&mut stage, (LANDSCAPE, 60), 1, ended, soon());
        assert!(result.unwrap_err().is::<Interrupted>());
        assert_eq!(stage.steps, ["show"]);
    }

    /// The steps after the capture of the monitor 1 has ended, and the message if it stays so.
    fn after_the_capture(
        recoveries: &mut Recoveries,
        presence: Presence,
    ) -> (Vec<&'static str>, Option<String>) {
        let mut stage = FakeStage::new(vec![(Ok(()), None)]);
        stage.presence = RefCell::new(Some(presence));
        let ended = failure().unwrap_err();
        let result = recoveries.show_again(&mut stage, (LANDSCAPE, 60), 1, ended, soon());
        (stage.steps, result.err().map(|e| e.to_string()))
    }

    #[test]
    fn a_healthy_display_is_only_captured_again() {
        let mut recoveries = Recoveries::default();
        for _ in 0..Recoveries::MAX {
            let (steps, message) = after_the_capture(&mut recoveries, at(1));
            assert_eq!((steps, message), (vec!["end capture", "show"], None));
        }
        let (steps, message) = after_the_capture(&mut recoveries, at(1));
        assert_eq!((steps, message), (vec![], Some(NOT_CAPTURED.into())));
        // Changes to the displays are no failures, however many there are.
        for _ in 0..5 {
            let (steps, message) = after_the_capture(&mut recoveries, at(2));
            assert_eq!((steps, message), (vec!["show"], None));
        }
    }

    #[test]
    fn a_display_is_added_again_only_if_it_is_gone() {
        let mut recoveries = Recoveries::default();
        let (steps, message) = after_the_capture(&mut recoveries, Presence::Gone);
        assert_eq!((steps, message), (vec!["replace", "show"], None));
        // The user has switched it off.
        let (steps, message) = after_the_capture(&mut recoveries, Presence::Off);
        assert_eq!((steps, message), (vec![], Some(GONE.into())));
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
        Screen::primary(&Patience::default()).unwrap();
        println!("primary display captured after {:?}", start.elapsed());
    }

    type Fits = Arc<Mutex<Vec<Option<Unfitted>>>>;

    /// An additional display, and what it says about its fit.
    fn extended() -> (ExtendedDisplay, Fits) {
        let fits = Fits::default();
        let on_fit = {
            let fits = fits.clone();
            move |window| fits.lock().unwrap().push(window)
        };
        let patience = Patience::default();
        (
            ExtendedDisplay::new(false, on_fit, &patience).unwrap(),
            fits,
        )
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
        let cover = Patch::new(
            &source.stage.virtual_display().unwrap().display().unwrap(),
            area(0, 0, 1280, 1280),
            &GREEN,
        );
        let mut changes = Vec::new();
        for (w, h) in [LANDSCAPE, PORTRAIT, PORTRAIT, LANDSCAPE] {
            let start = Instant::now();
            changes.push(changes_displays(|| source.configure((w, h), 60).unwrap()));
            assert!(source.new_frame().is_some());
            let frames = source.encode(false).unwrap();
            println!("{w}x{h}: first frame after {:?}", start.elapsed());
            assert!(frames[0].keyframe);
            let wrong = wrong_pixel(&decode(&frames, (w, h)), area(0, 0, w, h), &GREEN);
            assert_eq!(wrong, None, "{w}x{h}");
            assert_eq!(
                source
                    .stage
                    .virtual_display()
                    .unwrap()
                    .display()
                    .unwrap()
                    .size,
                (w, h)
            );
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
        source.configure(LANDSCAPE, 60).unwrap();
        let display = source.stage.virtual_display().unwrap().display().unwrap();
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
    fn a_healthy_display_is_kept_when_its_capture_fails() {
        let before = arrangement();
        let (mut source, _) = extended();
        source.configure(LANDSCAPE, 60).unwrap();
        let with_it = arrangement();
        let break_capture = |source: &mut ExtendedDisplay| {
            let screen = &mut source.stage.shown.as_mut().unwrap().screen;
            screen.capture.fail();
            assert_eq!(screen.check().unwrap_err().to_string(), NOT_CAPTURED);
        };
        for _ in 0..Recoveries::MAX {
            break_capture(&mut source);
            let start = Instant::now();
            // Something new on the display in this moment would make up for the failure.
            source.check().unwrap();
            println!("captured again after {:?}", start.elapsed());
            assert_eq!(arrangement(), with_it);
            assert!(source.encode(false).unwrap()[0].keyframe);
        }
        break_capture(&mut source);
        let error = source.check().unwrap_err();
        assert_eq!(error.to_string(), NOT_CAPTURED);
        drop(source);
        assert_back_to(before);
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn a_display_that_the_user_switches_off_stays_off() {
        let before = arrangement();
        // Noticed by the check that comes every second, or while the device is turned.
        for turned in [false, true] {
            let (mut source, _) = extended();
            source.configure(LANDSCAPE, 60).unwrap();
            source.stage.virtual_display().unwrap().switch_off();
            assert_eq!(arrangement(), before);
            let start = Instant::now();
            let result = if turned {
                source.configure(PORTRAIT, 60)
            } else {
                source.check()
            };
            println!("given up after {:?}", start.elapsed());
            assert_eq!(result.unwrap_err().to_string(), GONE);
            assert_eq!(arrangement(), before);
            drop(source);
        }
        assert_back_to(before);
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn a_stop_ends_a_recovery() {
        let before = arrangement();
        // While a display is added again, and while Windows does not allow capturing it.
        for delay in [500, 3500] {
            let patience = Patience::default();
            let mut source = ExtendedDisplay::new(false, |_| {}, &patience).unwrap();
            source.configure(LANDSCAPE, 60).unwrap();
            source.stage.virtual_display().unwrap().take_away();
            let result = thread::scope(|scope| {
                let checking = scope.spawn(|| {
                    // Windows may need a moment to notice the loss.
                    loop {
                        source.check()?;
                        ensure!(!patience.is_over(), "not interrupted");
                        thread::sleep(20 * MS);
                    }
                });
                thread::sleep(delay * MS);
                patience.stop();
                let stopped = Instant::now();
                let result: anyhow::Result<()> = checking.join().unwrap();
                println!("ended {:?} after the stop", stopped.elapsed());
                assert!(stopped.elapsed() < Duration::from_secs(11));
                result
            });
            let error = result.unwrap_err();
            assert!(error.is::<Interrupted>(), "{error:#}");
            let start = Instant::now();
            drop(source);
            println!("dropped in {:?}", start.elapsed());
            while arrangement() != before {
                assert!(start.elapsed() < Duration::from_secs(8), "still there");
                thread::sleep(20 * MS);
            }
        }
        assert_back_to(before);
    }

    #[test]
    #[ignore = "needs the Parsec driver"]
    fn a_display_that_goes_away_is_added_again() {
        let before = arrangement();
        let (mut source, _) = extended();
        source.configure(LANDSCAPE, 60).unwrap();
        source.encode(false).unwrap();
        let wait_for_loss = |source: &ExtendedDisplay| {
            source.stage.virtual_display().unwrap().take_away();
            let old = source.stage.shown.as_ref().unwrap().display.name.clone();
            while attached().unwrap().iter().any(|d| d.name == old) {
                thread::sleep(Duration::from_millis(20));
            }
        };
        // Noticed by the check that comes every second.
        wait_for_loss(&source);
        let start = Instant::now();
        source.check().unwrap();
        println!("back after {:?}", start.elapsed());
        assert_eq!(
            source
                .stage
                .virtual_display()
                .unwrap()
                .display()
                .unwrap()
                .size,
            LANDSCAPE
        );
        assert!(source.new_frame().is_some());
        assert!(source.encode(false).unwrap()[0].keyframe);
        source.check().unwrap();

        // Noticed while the device is turned.
        wait_for_loss(&source);
        source.configure(PORTRAIT, 60).unwrap();
        assert_eq!(
            source
                .stage
                .virtual_display()
                .unwrap()
                .display()
                .unwrap()
                .size,
            PORTRAIT
        );
        assert!(source.encode(false).unwrap()[0].keyframe);
        assert_eq!(arrangement().len(), before.len() + 1);

        wait_for_loss(&source);
        let error = source.check().unwrap_err();
        assert_eq!(error.to_string(), KEEPS_GOING_AWAY);
        drop(source);
        assert_back_to(before);
    }
}
