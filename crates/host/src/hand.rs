//! Passes on what somebody on another PC, who looks at a screen of this one, does with their mouse and keyboard.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use castnoah_proto::{Finger, Message};
use castnoah_share::desk::Hand;
use castnoah_share::wire::Key;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};

use crate::touch::Aim;

/// How soon keys that are held are released when the user takes the right away.
const LOOK: Duration = Duration::from_millis(200);

/// What a mouse and a keyboard do.
trait Does {
    fn point(&mut self, to: (i32, i32));
    fn button(&mut self, button: u8, down: bool);
    fn wheel(&mut self, sideways: bool, delta: i16);
    fn press(&mut self, key: Key, down: bool);
    fn let_go(&mut self);
}

impl Does for Hand {
    fn point(&mut self, to: (i32, i32)) {
        Hand::point(self, to);
    }
    fn button(&mut self, button: u8, down: bool) {
        Hand::button(self, button, down);
    }
    fn wheel(&mut self, sideways: bool, delta: i16) {
        Hand::wheel(self, sideways, delta);
    }
    fn press(&mut self, key: Key, down: bool) {
        Hand::press(self, key, down);
    }
    fn let_go(&mut self) {
        Hand::let_go(self);
    }
}

/// Until the sender is gone. Releases everything then, and whenever it is not allowed any more.
pub(crate) fn run(messages: Receiver<Message>, aim: &Aim, is_allowed: &AtomicBool) {
    // Without this, Windows would scale the positions.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let under = |x, y| Some(aim.place()?.under(Finger { id: 0, x, y }).0);
    follow(messages, under, is_allowed, Hand::of_windows());
}

fn follow(
    messages: Receiver<Message>,
    under: impl Fn(u16, u16) -> Option<(i32, i32)>,
    is_allowed: &AtomicBool,
    mut hand: impl Does,
) {
    loop {
        let message = match messages.recv_timeout(LOOK) {
            Ok(message) => Some(message),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return hand.let_go(),
        };
        if !is_allowed.load(SeqCst) {
            hand.let_go();
            continue;
        }
        match message {
            Some(Message::Pointer { x, y }) => {
                if let Some(to) = under(x, y) {
                    hand.point(to);
                }
            }
            Some(Message::Button { button, down }) => hand.button(button, down),
            Some(Message::Wheel { sideways, delta }) => hand.wheel(sideways, delta),
            Some(Message::Key {
                vk,
                scan,
                extended,
                down,
            }) => hand.press(Key { vk, scan, extended }, down),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Sender, channel};
    use std::thread;

    struct Told(Sender<String>);

    impl Does for Told {
        fn point(&mut self, to: (i32, i32)) {
            _ = self.0.send(format!("to {to:?}"));
        }
        fn button(&mut self, button: u8, down: bool) {
            _ = self.0.send(format!("button {button} {down}"));
        }
        fn wheel(&mut self, _: bool, delta: i16) {
            _ = self.0.send(format!("wheel {delta}"));
        }
        fn press(&mut self, key: Key, down: bool) {
            _ = self.0.send(format!("key {} {down}", key.scan));
        }
        fn let_go(&mut self) {
            _ = self.0.send("let go".into());
        }
    }

    #[test]
    fn does_as_it_is_told_while_it_is_allowed() {
        let (messages, told) = channel();
        let (does, done) = channel();
        let is_allowed = AtomicBool::new(true);
        let next = || done.recv_timeout(Duration::from_secs(2)).unwrap();
        thread::scope(|scope| {
            // The left half of the picture shows nothing.
            let under = |x: u16, y| (x > 0x8000).then_some((i32::from(x), i32::from(y)));
            let is_allowed = &is_allowed;
            scope.spawn(move || follow(told, under, is_allowed, Told(does)));
            let point = |x| Message::Pointer { x, y: 7 };
            messages.send(point(1)).unwrap();
            messages.send(point(0x9000)).unwrap();
            let key = |down| Message::Key {
                vk: 65,
                scan: 30,
                extended: false,
                down,
            };
            messages.send(key(true)).unwrap();
            assert_eq!(
                (next(), next()),
                ("to (36864, 7)".into(), "key 30 true".into())
            );
            is_allowed.store(false, SeqCst);
            assert_eq!(next(), "let go");
            messages.send(key(true)).unwrap();
            assert_eq!(next(), "let go");
            is_allowed.store(true, SeqCst);
            while done.try_recv().is_ok() {}
            messages
                .send(Message::Wheel {
                    sideways: false,
                    delta: 120,
                })
                .unwrap();
            assert_eq!(next(), "wheel 120");
            drop(messages);
            assert_eq!(next(), "let go");
        });
    }
}
