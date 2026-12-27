//! Lets the user begin on the device. The app there has a screen with a button, and this asks that screen, again
//! and again, whether the button was pressed. It does so through `adb`, so no port is open for it, and Android
//! keeps other apps from answering or asking.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::adb::Adb;
use crate::session::ScreenMode;

/// While the screen is there, so that a press is answered at once.
const SOON: Duration = Duration::from_millis(500);
/// Otherwise. The app takes the PC for gone after 9 s.
const SELDOM: Duration = Duration::from_secs(2);
/// While the screen is there but out of sight. Android has to wake the app for each answer, which can
/// take 5 s.
const RARELY: Duration = Duration::from_secs(6);
const TICK: Duration = Duration::from_millis(250);
/// The first word of each answer, and how both sides are to be read.
const ANSWER: &str = "cast-home 1 ";
const VERSION: &str = "1";

/// Whether this PC can add a display for a device now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adds {
    Yes,
    /// The driver is missing.
    NoDriver,
    /// Another device has the only one.
    Busy,
}

/// What the screen on a device is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub pc: String,
    pub adds: Adds,
    /// What was used last.
    pub mode: ScreenMode,
    /// The call that was taken last and has come to an end, or 0.
    pub taken: u64,
    /// What went wrong, or nothing.
    pub note: String,
}

impl Notice {
    /// In hexadecimal digits, because it goes through the shell of the device.
    pub fn digits(&self) -> String {
        let adds = match self.adds {
            Adds::Yes => "yes",
            Adds::NoDriver => "driver",
            Adds::Busy => "busy",
        };
        let (pc, mode) = (self.pc.replace('\n', " "), name(self.mode));
        let text = format!(
            "{VERSION}\n{pc}\n{adds}\n{mode}\n{}\n{}",
            self.taken, self.note
        );
        text.bytes().map(|byte| format!("{byte:02x}")).collect()
    }
}

/// What the screen on a device says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    /// The user can see it.
    pub visible: bool,
    /// The number of the press on the button that waits, and the chosen mode.
    pub call: Option<(u64, ScreenMode)>,
}

impl Answer {
    /// Finds it in what `dumpsys` printed. `None` if the screen is not open.
    pub fn parse(printed: &str) -> Option<Answer> {
        let line = printed
            .lines()
            .find_map(|line| line.trim().strip_prefix(ANSWER))?;
        let mut words = line.split_whitespace();
        let visible = words.next()? == "1";
        let id: u64 = words.next()?.parse().ok()?;
        let mode = mode(words.next()?)?;
        Some(Answer {
            visible,
            call: (id != 0).then_some((id, mode)),
        })
    }
}

fn name(mode: ScreenMode) -> &'static str {
    match mode {
        ScreenMode::Mirror => "mirror",
        ScreenMode::Extend => "extend",
        ScreenMode::Main => "main",
    }
}

fn mode(name_there: &str) -> Option<ScreenMode> {
    [ScreenMode::Mirror, ScreenMode::Extend, ScreenMode::Main]
        .into_iter()
        .find(|mode| name(*mode) == name_there)
}

/// The user has pressed the button on a device.
#[derive(Debug, PartialEq, Eq)]
pub struct Call {
    pub serial: String,
    pub mode: ScreenMode,
    pub id: u64,
}

/// When to ask each device next, and which calls are known.
#[derive(Default)]
struct Rounds {
    due: HashMap<String, Instant>,
    known: HashMap<String, u64>,
}

impl Rounds {
    fn is_due(&self, serial: &str, now: Instant) -> bool {
        self.due.get(serial).is_none_or(|at| now >= *at)
    }

    /// Returns the call that is new.
    fn answered(&mut self, serial: &str, answer: Option<Answer>, now: Instant) -> Option<Call> {
        let pause = match answer {
            Some(Answer { visible: true, .. }) => SOON,
            Some(_) => RARELY,
            None => SELDOM,
        };
        self.due.insert(serial.into(), now + pause);
        let (id, mode) = answer?.call?;
        if self.known.insert(serial.into(), id) == Some(id) {
            return None;
        }
        Some(Call {
            serial: serial.into(),
            mode,
            id,
        })
    }
}

/// Asks the devices on a thread of its own, which ends with this program.
pub struct Bell {
    /// The devices to ask, and what to tell them.
    notices: Arc<Mutex<Vec<(String, Notice)>>>,
    calls: Receiver<Call>,
}

impl Bell {
    /// `wake` is called whenever `calls` has something new.
    pub fn start(wake: impl Fn() + Send + 'static) -> Bell {
        let notices = Arc::<Mutex<Vec<(String, Notice)>>>::default();
        let (sender, calls) = mpsc::channel();
        let shared = notices.clone();
        // Not joined: it may be waiting for `adb`, and holds nothing that needs cleaning up.
        thread::spawn(move || {
            let mut rounds = Rounds::default();
            loop {
                let asked = shared
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                for (serial, notice) in asked {
                    if !rounds.is_due(&serial, Instant::now()) {
                        continue;
                    }
                    // The thread that lists the devices says it if `adb` is missing.
                    let Ok(adb) = Adb::locate() else { break };
                    let answer = adb.ask_home(&serial, &notice).ok().flatten();
                    if let Some(call) = rounds.answered(&serial, answer, Instant::now()) {
                        if sender.send(call).is_err() {
                            return;
                        }
                        wake();
                    }
                }
                thread::sleep(TICK);
            }
        });
        Bell { notices, calls }
    }

    /// From now on asks only these devices.
    pub fn ask(&self, devices: Vec<(String, Notice)>) {
        *self.notices.lock().unwrap_or_else(PoisonError::into_inner) = devices;
    }

    pub fn call(&self) -> Option<Call> {
        self.calls.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    fn seen(id: u64) -> Option<Answer> {
        Some(Answer {
            visible: true,
            call: (id != 0).then_some((id, ScreenMode::Extend)),
        })
    }

    #[test]
    fn finds_the_answer_in_what_android_prints() {
        let around = |line: &str| {
            format!(
                "TASK 10216:dev.castnoah.app id=7 userId=0\r\n  ACTIVITY dev.castnoah.app/.Home 6a pid=1\r\n{line}\r\n"
            )
        };
        let parse = |line: &str| Answer::parse(&around(line));
        assert_eq!(parse("cast-home 1 1 0 extend"), seen(0));
        assert_eq!(
            parse("cast-home 1 1 1798000000123 extend"),
            seen(1798000000123)
        );
        assert_eq!(
            parse("    cast-home 1 0 5 main"),
            Some(Answer {
                visible: false,
                call: Some((5, ScreenMode::Main)),
            })
        );
        for other in [
            "Bad activity command, or no activities match: dev.castnoah.app/.Home",
            "cast-home 2 1 0 extend",
            "cast-home 1 1 0 everything",
            "cast-home 1 1 x mirror",
            "cast-home 1 1",
        ] {
            assert_eq!(parse(other), None, "{other}");
        }
    }

    #[test]
    fn what_the_device_is_told_is_safe_in_its_shell() {
        let notice = Notice {
            pc: "PC\n1".into(),
            adds: Adds::NoDriver,
            mode: ScreenMode::Mirror,
            taken: 7,
            note: "ถอดสาย; rm \"$HOME\"\nแล้วเสียบใหม่".into(),
        };
        let digits = notice.digits();
        assert!(digits.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let bytes = digits.as_bytes().chunks(2);
        let bytes = bytes.map(|two| u8::from_str_radix(str::from_utf8(two).unwrap(), 16).unwrap());
        assert_eq!(
            String::from_utf8(bytes.collect()).unwrap(),
            "1\nPC 1\ndriver\nmirror\n7\nถอดสาย; rm \"$HOME\"\nแล้วเสียบใหม่"
        );
    }

    #[test]
    fn each_press_counts_once() {
        let (mut rounds, now) = (Rounds::default(), Instant::now());
        assert_eq!(rounds.answered("a", seen(0), now), None);
        let call = |serial: &str, id| {
            Some(Call {
                serial: serial.into(),
                mode: ScreenMode::Extend,
                id,
            })
        };
        assert_eq!(rounds.answered("a", seen(5), now), call("a", 5));
        assert_eq!(rounds.answered("a", seen(5), now), None);
        assert_eq!(rounds.answered("a", None, now), None);
        assert_eq!(rounds.answered("a", seen(5), now), None);
        // Another device, and another press.
        assert_eq!(rounds.answered("b", seen(5), now), call("b", 5));
        assert_eq!(rounds.answered("a", seen(6), now), call("a", 6));
    }

    #[test]
    fn asks_more_often_while_somebody_looks() {
        let (mut rounds, now) = (Rounds::default(), Instant::now());
        assert!(rounds.is_due("a", now));
        rounds.answered("a", seen(0), now);
        assert!(!rounds.is_due("a", now + SOON / 2));
        assert!(rounds.is_due("a", now + SOON));
        rounds.answered("a", None, now);
        assert!(!rounds.is_due("a", now + S));
        assert!(rounds.is_due("a", now + 2 * S));
        let hidden = Some(Answer {
            visible: false,
            call: None,
        });
        rounds.answered("a", hidden, now);
        assert!(!rounds.is_due("a", now + 5 * S));
        assert!(rounds.is_due("a", now + RARELY));
        assert!(rounds.is_due("b", now));
    }
}
