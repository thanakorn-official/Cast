//! When the PC has no monitor, one of the devices is to show the desktop without being asked:
//! nobody could see the button. This only decides; the window does what it says.

use std::time::{Duration, Instant};

/// How long there has to be nothing to look at. A monitor that wakes up can take several
/// seconds until Windows sees it.
const GRACE: Duration = Duration::from_secs(8);
/// How long a monitor has to be there before it counts, because of loose cables.
const BACK: Duration = Duration::from_secs(3);
/// Between two attempts on the same device, which may only have to be unlocked.
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// How often a device is tried. After that it has to be plugged in again.
const ATTEMPTS: u32 = 5;
/// A device that has shown the desktop for this long works, so its attempts are forgotten.
const WORKS: Duration = Duration::from_secs(60);

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Show the desktop on the device with this serial number.
    Show(String),
    /// There is a monitor again: end what was begun because there was none.
    Stop,
}

struct Attempts {
    serial: String,
    count: u32,
    last: Instant,
}

#[derive(Default)]
pub struct Alone {
    /// Since when there has been neither a monitor nor a device that shows anything.
    dark: Option<Instant>,
    /// Since when there has been a monitor.
    back: Option<Instant>,
    /// Since when a device has shown something while there was no monitor.
    shown: Option<Instant>,
    attempts: Vec<Attempts>,
    /// The user does not want it, until there has been a monitor.
    declined: bool,
}

impl Alone {
    /// To be asked again and again. `monitor` is whether one is connected, or `None` if that
    /// says nothing now. `is_showing` is whether any device has a session. `ready` are the
    /// devices that can be used, the best one first.
    pub fn next(
        &mut self,
        monitor: Option<bool>,
        is_showing: bool,
        ready: &[&str],
        now: Instant,
    ) -> Option<Step> {
        if monitor != Some(true) {
            self.back = None;
        }
        if monitor != Some(false) || is_showing {
            self.dark = None;
        }
        if monitor != Some(false) || !is_showing {
            self.shown = None;
        }
        match monitor {
            None => None,
            Some(true) => {
                let back = *self.back.get_or_insert(now);
                if now < back + BACK {
                    return None;
                }
                self.attempts.clear();
                self.declined = false;
                Some(Step::Stop)
            }
            Some(false) if is_showing => {
                if now >= *self.shown.get_or_insert(now) + WORKS {
                    self.attempts.clear();
                }
                None
            }
            Some(false) => {
                // One that is plugged in again gets another chance.
                self.attempts.retain(|a| ready.contains(&&*a.serial));
                let dark = *self.dark.get_or_insert(now);
                if self.declined || now < dark + GRACE {
                    return None;
                }
                self.choose(ready, now).map(Step::Show)
            }
        }
    }

    /// The device that was tried least often, and of those the first.
    fn choose(&mut self, ready: &[&str], now: Instant) -> Option<String> {
        let count = |serial: &str| {
            let tried = self.attempts.iter().find(|a| a.serial == serial);
            match tried {
                None => Some(0),
                Some(a) if a.count < ATTEMPTS && now >= a.last + RETRY_AFTER => Some(a.count),
                Some(_) => None,
            }
        };
        let tried = ready.iter().filter_map(|s| Some((count(s)?, *s)));
        let (count, serial) = tried.min_by_key(|(count, _)| *count)?;
        self.attempts.retain(|a| a.serial != serial);
        self.attempts.push(Attempts {
            serial: serial.into(),
            count: count + 1,
            last: now,
        });
        Some(serial.into())
    }

    /// The user has stopped it, here or on the device.
    pub fn decline(&mut self) {
        self.declined = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);
    const NONE: Option<bool> = Some(false);
    const THERE: Option<bool> = Some(true);

    fn show(serial: &str) -> Option<Step> {
        Some(Step::Show(serial.into()))
    }

    /// Without a monitor for so long that it acts at once, at the time that is returned.
    fn dark() -> (Alone, Instant) {
        let (mut alone, start) = (Alone::default(), Instant::now());
        assert_eq!(alone.next(NONE, false, &[], start), None);
        (alone, start + GRACE)
    }

    #[test]
    fn shows_on_the_best_device_after_a_while_without_a_monitor() {
        let (mut alone, start) = (Alone::default(), Instant::now());
        for i in 0..8 {
            assert_eq!(alone.next(NONE, false, &["a", "b"], start + i * S), None);
        }
        assert_eq!(
            alone.next(NONE, false, &["a", "b"], start + 8 * S),
            show("a")
        );
    }

    #[test]
    fn does_nothing_while_there_is_a_monitor() {
        let (mut alone, start) = (Alone::default(), Instant::now());
        for i in 0..100 {
            let step = alone.next(THERE, false, &["a"], start + i * S);
            assert!(!matches!(step, Some(Step::Show(_))));
        }
    }

    /// Such as while the monitors are asleep, which disconnects some of them.
    #[test]
    fn begins_to_count_again_when_the_monitor_was_there_or_nobody_could_tell() {
        for between in [THERE, None] {
            let (mut alone, now) = dark();
            assert_eq!(alone.next(between, false, &["a"], now), None);
            assert_eq!(alone.next(NONE, false, &["a"], now + S), None);
            assert_eq!(alone.next(NONE, false, &["a"], now + 8 * S), None);
            assert_eq!(alone.next(NONE, false, &["a"], now + 9 * S), show("a"));
        }
    }

    #[test]
    fn takes_a_device_that_is_plugged_in_later() {
        let (mut alone, now) = dark();
        assert_eq!(alone.next(NONE, false, &[], now + 100 * S), None);
        assert_eq!(alone.next(NONE, false, &["a"], now + 101 * S), show("a"));
    }

    #[test]
    fn one_device_is_enough() {
        let (mut alone, now) = dark();
        assert_eq!(alone.next(NONE, false, &["a", "b"], now), show("a"));
        for i in 1..100 {
            assert_eq!(alone.next(NONE, true, &["a", "b"], now + i * S), None);
        }
        // Then it goes away, and the other one takes over.
        assert_eq!(alone.next(NONE, false, &["b"], now + 100 * S), None);
        assert_eq!(alone.next(NONE, false, &["b"], now + 108 * S), show("b"));
    }

    #[test]
    fn ends_when_a_monitor_is_back_to_stay() {
        let (mut alone, now) = dark();
        assert_eq!(alone.next(NONE, false, &["a"], now), show("a"));
        assert_eq!(alone.next(THERE, true, &["a"], now + 10 * S), None);
        // A loose cable.
        assert_eq!(alone.next(NONE, true, &["a"], now + 12 * S), None);
        assert_eq!(alone.next(THERE, true, &["a"], now + 13 * S), None);
        assert_eq!(alone.next(THERE, true, &["a"], now + 15 * S), None);
        assert_eq!(
            alone.next(THERE, true, &["a"], now + 16 * S),
            Some(Step::Stop)
        );
    }

    /// Asleep is not back.
    #[test]
    fn goes_on_while_nobody_can_tell() {
        let (mut alone, now) = dark();
        assert_eq!(alone.next(NONE, false, &["a"], now), show("a"));
        for i in 1..100 {
            assert_eq!(alone.next(None, true, &["a"], now + i * S), None);
        }
    }

    #[test]
    fn does_not_start_again_after_the_user_has_stopped_it() {
        let (mut alone, now) = dark();
        assert_eq!(alone.next(NONE, false, &["a", "b"], now), show("a"));
        alone.decline();
        for i in 1..200 {
            assert_eq!(alone.next(NONE, false, &["a", "b"], now + i * S), None);
        }
        // The next time is another matter.
        alone.next(THERE, false, &["a"], now + 200 * S);
        alone.next(THERE, false, &["a"], now + 203 * S);
        assert_eq!(alone.next(NONE, false, &["a"], now + 210 * S), None);
        assert_eq!(alone.next(NONE, false, &["a"], now + 218 * S), show("a"));
    }

    #[test]
    fn tries_the_others_and_then_again_but_not_for_ever() {
        let (mut alone, now) = dark();
        let mut shown = Vec::new();
        // Each attempt fails before the next look.
        for i in 0..1000 {
            if let Some(Step::Show(serial)) = alone.next(NONE, false, &["a", "b"], now + i * S) {
                shown.push((i, serial));
            }
        }
        let first: Vec<_> = shown.iter().take(4).map(|(i, s)| (*i, &**s)).collect();
        assert_eq!(first, [(0, "a"), (1, "b"), (30, "a"), (31, "b")]);
        assert_eq!(shown.len(), 2 * ATTEMPTS as usize);

        // Plugging it in again helps.
        let later = now + 1000 * S;
        assert_eq!(alone.next(NONE, false, &["b"], later), None);
        assert_eq!(alone.next(NONE, false, &["a", "b"], later + S), show("a"));
    }

    #[test]
    fn a_device_that_has_worked_has_all_its_attempts_again() {
        let (mut alone, mut now) = dark();
        for _ in 0..3 * ATTEMPTS {
            assert_eq!(alone.next(NONE, false, &["a"], now), show("a"));
            alone.next(NONE, true, &["a"], now + S);
            alone.next(NONE, true, &["a"], now + 61 * S);
            alone.next(NONE, false, &["a"], now + 62 * S);
            now += 70 * S;
        }
    }
}
