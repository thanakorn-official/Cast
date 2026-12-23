//! What the app tells the PC, and when. Apart from the Android calls, so that it can be
//! tested anywhere.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::Message;

/// Restarts of the decoder in a row, with no picture shown, before giving up.
const MAX_RESTARTS: u32 = 5;
/// How long to wait before a restart, or before asking for the window's size again. Android
/// takes a window apart before it says so; this leaves it time to say so.
const RETRY_DELAY: Duration = Duration::from_millis(250);

/// The least width and height of a real window, in pixels. Android lets an app shrink to
/// 220 dp by default, which is 165 pixels on the coarsest screens. Placeholders are far
/// smaller: 1x1 has been seen, on a phone that had just installed the app.
const MIN_SIDE: u32 = 64;

/// Whether a window can really have this width and height. If not, its size is not known yet.
pub fn is_real_size((width, height): (u32, u32)) -> bool {
    width >= MIN_SIDE && height >= MIN_SIDE
}

/// What the app knows about its window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Gone,
    /// There is one, but it does not say how large it is.
    Unknown,
    /// Width and height. The same as `Unknown` if that is no real size.
    Shown((u32, u32)),
}

/// One encoded picture.
pub struct Frame {
    pub seq: u32,
    pub data: Vec<u8>,
}

/// Follows the window and the decoder, and collects the messages that result.
#[derive(Default)]
pub struct Viewer {
    /// Frames for the decoder. Empty while there is none.
    pub frames: VecDeque<Frame>,
    messages: Vec<Message>,
    /// The window size as the PC knows it; `None` while it thinks that there is no window.
    reported: Option<(u32, u32)>,
    /// From a successful `start` until the decoder fails or the window goes away.
    decoding: bool,
    /// The PC has to be asked for a new `Start`, at `check_at`.
    restart: bool,
    /// When to look at the window again even if nothing happens.
    check_at: Option<Instant>,
    /// Decoder failures since the last picture.
    failures: u32,
}

impl Viewer {
    /// Call with the state of the window after every event, and at `next_check`.
    pub fn window(&mut self, window: Window, now: Instant) {
        let due = self.check_at.is_none_or(|at| now >= at);
        let window = match window {
            Window::Shown(size) if !is_real_size(size) => Window::Unknown,
            window => window,
        };
        match window {
            Window::Gone => {
                self.stop_decoding();
                self.restart = false;
                self.check_at = None;
                if self.reported.take().is_some() {
                    self.messages.push(Message::Pause);
                }
            }
            Window::Unknown => {
                if due {
                    self.check_at = Some(now + RETRY_DELAY);
                }
            }
            Window::Shown(size) => {
                if self.reported != Some(size) || self.restart && due {
                    let (width, height) = size;
                    self.messages.push(Message::Resize { width, height });
                    self.reported = Some(size);
                    self.restart = false;
                }
                if !self.restart {
                    self.check_at = None;
                }
            }
        }
    }

    /// When to call `window` at the latest.
    pub fn next_check(&self) -> Option<Instant> {
        self.check_at
    }

    /// `Start` has arrived. Returns whether to make a new decoder in place of the old one.
    pub fn start(&mut self) -> bool {
        // What is left belongs to the old size.
        self.stop_decoding();
        self.decoding = self.reported.is_some();
        self.restart = false;
        self.decoding
    }

    /// A frame has arrived. It goes to `frames` if there is a decoder for it.
    pub fn frame(&mut self, seq: u32, data: Vec<u8>) {
        if self.decoding {
            self.frames.push_back(Frame { seq, data });
        } else {
            // Sent before the PC knew that the decoder was gone. It still counts the frame.
            self.messages.push(Message::Ack { seq });
        }
    }

    /// The decoder has taken a frame. Some hold on to it until the next one comes, so the
    /// PC must not wait for it to be shown.
    pub fn queued(&mut self, seq: u32) {
        self.messages.push(Message::Ack { seq });
    }

    pub fn rendered(&mut self, seq: u32, device_us: u64) {
        self.failures = 0;
        self.messages.push(Message::Rendered { seq, device_us });
    }

    /// The decoder failed, or could not be made, and is gone. Returns false when it is
    /// time to give up; otherwise a restart follows if the window stays.
    pub fn decoder_failed(&mut self, now: Instant) -> bool {
        self.stop_decoding();
        self.failures += 1;
        self.restart = true;
        self.check_at = Some(now + RETRY_DELAY);
        self.failures <= MAX_RESTARTS
    }

    /// What to send to the PC, in order.
    pub fn take_messages(&mut self) -> Vec<Message> {
        std::mem::take(&mut self.messages)
    }

    /// Drops the waiting frames. The PC counts them until they are acknowledged.
    fn stop_decoding(&mut self) {
        self.decoding = false;
        for Frame { seq, .. } in self.frames.drain(..) {
            self.messages.push(Message::Ack { seq });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (u32, u32) = (1280, 800);
    const SHOWN: Window = Window::Shown(SIZE);
    const RESIZE: Message = Message::Resize {
        width: SIZE.0,
        height: SIZE.1,
    };

    fn ack(seq: u32) -> Message {
        Message::Ack { seq }
    }

    /// A viewer with a window and a decoder, and nothing left to send.
    fn decoding(now: Instant) -> Viewer {
        let mut viewer = Viewer::default();
        viewer.window(SHOWN, now);
        assert_eq!(viewer.take_messages(), [RESIZE]);
        assert!(viewer.start());
        viewer
    }

    #[test]
    fn reports_the_window_only_when_it_changes() {
        let now = Instant::now();
        let mut viewer = Viewer::default();
        viewer.window(Window::Gone, now);
        assert_eq!(viewer.take_messages(), []);
        viewer.window(SHOWN, now);
        viewer.window(SHOWN, now);
        assert_eq!(viewer.take_messages(), [RESIZE]);
        viewer.window(Window::Shown((800, 1280)), now);
        let (width, height) = (800, 1280);
        assert_eq!(viewer.take_messages(), [Message::Resize { width, height }]);
        viewer.window(Window::Gone, now);
        viewer.window(Window::Gone, now);
        assert_eq!(viewer.take_messages(), [Message::Pause]);
        viewer.window(SHOWN, now);
        assert_eq!(viewer.take_messages(), [RESIZE]);
        assert_eq!(viewer.next_check(), None);
    }

    #[test]
    fn an_unknown_size_is_no_news_but_is_looked_at_again() {
        let now = Instant::now();
        let mut viewer = decoding(now);
        viewer.window(Window::Unknown, now);
        assert_eq!(viewer.next_check(), Some(now + RETRY_DELAY));
        // Never in the past, or the app would spin.
        let later = now + RETRY_DELAY;
        viewer.window(Window::Unknown, later);
        assert_eq!(viewer.next_check(), Some(later + RETRY_DELAY));
        viewer.window(SHOWN, later);
        assert_eq!(viewer.take_messages(), []);
        assert_eq!(viewer.next_check(), None);
    }

    /// Android can give a new window a size of 1x1 at first.
    #[test]
    fn a_window_too_small_to_be_real_has_no_size_yet() {
        let mut now = Instant::now();
        let mut viewer = Viewer::default();
        for size in [(1, 1), (2, 2), (1280, 1), (16, 16), (63, 800)] {
            assert!(!is_real_size(size), "{size:?}");
            viewer.window(Window::Shown(size), now);
            assert_eq!(viewer.take_messages(), [], "{size:?}");
            assert_eq!(viewer.next_check(), Some(now + RETRY_DELAY));
            now += RETRY_DELAY;
        }
        viewer.window(SHOWN, now);
        viewer.window(SHOWN, now);
        assert_eq!(viewer.take_messages(), [RESIZE]);
        assert_eq!(viewer.next_check(), None);
        // Later on it is no news either.
        assert!(viewer.start());
        viewer.window(Window::Shown((1, 1)), now);
        viewer.window(SHOWN, now);
        assert_eq!(viewer.take_messages(), []);
        assert!(is_real_size((165, 165)));
    }

    #[test]
    fn acknowledges_frames_it_drops() {
        let now = Instant::now();
        let mut viewer = Viewer::default();
        viewer.window(SHOWN, now);
        viewer.take_messages();
        // Before `Start`.
        viewer.frame(1, vec![]);
        assert_eq!(viewer.take_messages(), [ack(1)]);
        // Left over from before a new `Start`.
        assert!(viewer.start());
        viewer.frame(2, vec![]);
        assert_eq!(viewer.take_messages(), []);
        assert!(viewer.start());
        assert_eq!(viewer.take_messages(), [ack(2)]);
        // The window goes away with a frame waiting, and another on its way.
        viewer.frame(3, vec![]);
        viewer.window(Window::Gone, now);
        viewer.frame(4, vec![]);
        assert_eq!(viewer.take_messages(), [ack(3), Message::Pause, ack(4)]);
        // `Start` crossed with `Pause`: there is nothing to decode for.
        assert!(!viewer.start());
        viewer.frame(5, vec![]);
        assert_eq!(viewer.take_messages(), [ack(5)]);
        assert!(viewer.frames.is_empty());
    }

    #[test]
    fn a_failed_decoder_is_restarted_after_a_delay() {
        let now = Instant::now();
        let mut viewer = decoding(now);
        viewer.frame(1, vec![]);
        assert!(viewer.decoder_failed(now));
        viewer.frame(2, vec![]);
        viewer.window(SHOWN, now);
        assert_eq!(viewer.take_messages(), [ack(1), ack(2)]);
        let due = viewer.next_check().unwrap();
        assert_eq!(due, now + RETRY_DELAY);
        viewer.window(SHOWN, due);
        viewer.window(SHOWN, due);
        assert_eq!(viewer.take_messages(), [RESIZE]);
        assert_eq!(viewer.next_check(), None);
        assert!(viewer.start());
        viewer.frame(3, vec![]);
        assert_eq!(viewer.frames.len(), 1);
    }

    #[test]
    fn a_decoder_that_fails_while_the_window_goes_away_is_not_restarted() {
        let now = Instant::now();
        let mut viewer = decoding(now);
        // The size is lost and the decoder fails before Android says why.
        viewer.window(Window::Unknown, now);
        assert!(viewer.decoder_failed(now));
        let later = now + RETRY_DELAY;
        viewer.window(Window::Unknown, later);
        assert_eq!(viewer.take_messages(), []);
        viewer.window(Window::Gone, later);
        assert_eq!(viewer.take_messages(), [Message::Pause]);
        assert_eq!(viewer.next_check(), None);
        viewer.window(Window::Gone, later + RETRY_DELAY);
        assert_eq!(viewer.take_messages(), []);
        // Coming back asks once.
        viewer.window(SHOWN, later + RETRY_DELAY);
        assert_eq!(viewer.take_messages(), [RESIZE]);
        assert_eq!(viewer.next_check(), None);
    }

    #[test]
    fn a_start_that_was_already_coming_replaces_the_restart() {
        let now = Instant::now();
        let mut viewer = decoding(now);
        assert!(viewer.decoder_failed(now));
        assert!(viewer.start());
        viewer.window(SHOWN, now + RETRY_DELAY);
        assert_eq!(viewer.take_messages(), []);
    }

    #[test]
    fn gives_up_after_five_restarts_without_a_picture() {
        fn fail_and_restart(viewer: &mut Viewer, now: &mut Instant) {
            assert!(viewer.decoder_failed(*now));
            *now += RETRY_DELAY;
            viewer.window(SHOWN, *now);
            assert_eq!(viewer.take_messages(), [RESIZE]);
            assert!(viewer.start());
        }
        let mut now = Instant::now();
        let mut viewer = decoding(now);
        for _ in 0..5 {
            fail_and_restart(&mut viewer, &mut now);
        }
        // A picture makes the earlier failures irrelevant.
        let (seq, device_us) = (7, 123);
        viewer.rendered(seq, device_us);
        assert_eq!(
            viewer.take_messages(),
            [Message::Rendered { seq, device_us }]
        );
        for _ in 0..5 {
            fail_and_restart(&mut viewer, &mut now);
        }
        assert!(!viewer.decoder_failed(now));
    }
}
