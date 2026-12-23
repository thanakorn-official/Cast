//! The primary display as a source of encoded frames.

use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};

use crate::capture::Capture;
use crate::encoder::{EncodedFrame, Encoder};
use crate::session::{FPS, FrameSource};

const BITRATE: u32 = 8_000_000;
/// A new capture begins with an image, even if the screen is still.
const FIRST_IMAGE_TIMEOUT: Duration = Duration::from_secs(3);

const CAPTURE_FAILED: &str =
    "จับภาพหน้าจอคอมไม่ได้ (จอถูกถอดหรือปิด หรือการ์ดจอเริ่มทำงานใหม่) ตรวจว่าจอหลักเปิดอยู่ แล้วกด \"เริ่ม\" อีกครั้ง";
const ENCODING_FAILED: &str = "เข้ารหัสภาพไม่สำเร็จ กด \"เริ่ม\" อีกครั้ง ถ้ายังไม่ได้ให้อัปเดตไดรเวอร์การ์ดจอ";

type Wake = Box<dyn Fn() + Send + Sync>;

pub struct PrimaryDisplay {
    capture: Capture,
    wake: Arc<OnceLock<Wake>>,
    /// The capture time that `new_frame` last saw, and that of the image last encoded. An
    /// image that arrives between the two calls is then still new afterwards.
    seen: Option<Instant>,
    sent: Option<Instant>,
    encoder: Option<((u32, u32), Encoder)>,
    keyframe_wanted: bool,
}

impl PrimaryDisplay {
    pub fn new() -> anyhow::Result<PrimaryDisplay> {
        let wake = Arc::new(OnceLock::<Wake>::new());
        let capture = Capture::primary({
            let wake = wake.clone();
            move || {
                if let Some(wake) = wake.get() {
                    wake();
                }
            }
        })
        .context(CAPTURE_FAILED)?;
        let deadline = Instant::now() + FIRST_IMAGE_TIMEOUT;
        while capture.captured_at().is_none() {
            ensure!(Instant::now() < deadline, CAPTURE_FAILED);
            thread::sleep(Duration::from_millis(5));
        }
        Ok(PrimaryDisplay {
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

impl FrameSource for PrimaryDisplay {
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

fn new_encoder(capture: &Capture, out: (u32, u32)) -> anyhow::Result<Encoder> {
    Encoder::new(capture.device(), capture.size(), out, FPS, BITRATE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs a desktop session"]
    fn every_configure_is_followed_by_a_keyframe() {
        let mut display = PrimaryDisplay::new().unwrap();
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
        let mut display = PrimaryDisplay::new().unwrap();
        display.configure((1280, 720)).unwrap();
        display.encode(false).unwrap();
        let break_encoder = |display: &PrimaryDisplay| {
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
}
