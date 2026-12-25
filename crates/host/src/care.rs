//! What a device can need besides a session, so that nobody has to pull its cable. This only
//! decides; the thread that lists the devices does what it says.

use std::time::{Duration, Instant};

use crate::adb::{Device, DeviceState};

/// NOAH Deck has a page on the device call this port of the PC, through `adb`. When Deck has
/// ended without taking that link away, every call keeps `adb` waiting for Windows to refuse
/// it, for 2 s at a time, and nothing else gets through, unless there is a `ports::Door`. Deck
/// makes the link again by itself.
pub const DECK_PORT: u16 = 8765;

/// A device that has just been plugged in is offline for a moment.
const OFFLINE: Duration = Duration::from_secs(6);
/// The question on the device goes away when `adb` connects anew, so this leaves the user time
/// to answer it. Without an answer it may never have been shown.
const UNANSWERED: Duration = Duration::from_secs(45);
/// Between two attempts.
const AGAIN: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq, Eq)]
pub enum Chore {
    /// Take the link of `DECK_PORT` away from the device with this serial number.
    Unlink(String),
    /// Have `adb` connect anew to the devices that do not answer.
    Reconnect,
}

/// A device as it was listed last.
struct Patient {
    serial: String,
    state: DeviceState,
    since: Instant,
    /// When `adb` connected to it anew.
    tried: Option<Instant>,
    /// It has no link that leads nowhere.
    clean: bool,
}

#[derive(Default)]
pub struct Care(Vec<Patient>);

impl Care {
    /// To be asked each time the devices were listed. `deck_listens` is whether a program on
    /// this PC waits for calls on `DECK_PORT`, or `None` if nobody can tell.
    pub fn next(
        &mut self,
        listed: &[Device],
        deck_listens: Option<bool>,
        now: Instant,
    ) -> Vec<Chore> {
        self.0
            .retain(|p| listed.iter().any(|d| d.serial == p.serial));
        let mut chores = Vec::new();
        for device in listed {
            let known = self.0.iter().position(|p| p.serial == device.serial);
            let i = known.unwrap_or_else(|| {
                self.0.push(Patient {
                    serial: device.serial.clone(),
                    state: device.state.clone(),
                    since: now,
                    tried: None,
                    clean: false,
                });
                self.0.len() - 1
            });
            let patient = &mut self.0[i];
            if patient.state != device.state {
                patient.state = device.state.clone();
                patient.since = now;
                patient.clean = false;
            }
            let patience = match device.state {
                DeviceState::Ready => {
                    patient.tried = None;
                    match deck_listens {
                        Some(false) if !patient.clean => {
                            patient.clean = true;
                            chores.push(Chore::Unlink(device.serial.clone()));
                        }
                        // Once it ends, there is a link again that leads nowhere.
                        Some(true) => patient.clean = false,
                        _ => {}
                    }
                    continue;
                }
                DeviceState::Offline => OFFLINE,
                DeviceState::Unauthorized => UNANSWERED,
            };
            let due = patient
                .tried
                .map_or(patient.since + patience, |at| at + AGAIN.max(patience));
            if now >= due {
                patient.tried = Some(now);
                if !chores.contains(&Chore::Reconnect) {
                    chores.push(Chore::Reconnect);
                }
            }
        }
        chores
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DeviceState::{Offline, Ready, Unauthorized};

    const S: Duration = Duration::from_secs(1);

    fn device(serial: &str, state: DeviceState) -> Device {
        Device {
            serial: serial.into(),
            model: serial.into(),
            state,
        }
    }

    fn unlink(serial: &str) -> Chore {
        Chore::Unlink(serial.into())
    }

    #[test]
    fn a_link_that_leads_nowhere_is_taken_away_once() {
        let (mut care, now) = (Care::default(), Instant::now());
        let both = [device("a", Ready), device("b", Ready)];
        assert_eq!(
            care.next(&both, Some(false), now),
            [unlink("a"), unlink("b")]
        );
        assert_eq!(care.next(&both, Some(false), now + 2 * S), []);
        // Deck has begun and ended.
        assert_eq!(care.next(&both, Some(true), now + 4 * S), []);
        assert_eq!(care.next(&both, None, now + 6 * S), []);
        let after = care.next(&both, Some(false), now + 8 * S);
        assert_eq!(after, [unlink("a"), unlink("b")]);
        // The cable of one was pulled.
        assert_eq!(care.next(&both[..1], Some(false), now + 10 * S), []);
        assert_eq!(care.next(&both, Some(false), now + 12 * S), [unlink("b")]);
    }

    #[test]
    fn the_link_of_a_running_deck_stays() {
        let (mut care, now) = (Care::default(), Instant::now());
        for listens in [Some(true), None] {
            assert_eq!(care.next(&[device("a", Ready)], listens, now), []);
        }
    }

    #[test]
    fn a_device_that_does_not_answer_is_connected_anew() {
        let (mut care, now) = (Care::default(), Instant::now());
        let offline = [device("a", Offline), device("b", Offline)];
        assert_eq!(care.next(&offline, None, now), []);
        assert_eq!(care.next(&offline, None, now + 5 * S), []);
        assert_eq!(care.next(&offline, None, now + 6 * S), [Chore::Reconnect]);
        assert_eq!(care.next(&offline, None, now + 35 * S), []);
        assert_eq!(care.next(&offline, None, now + 36 * S), [Chore::Reconnect]);
        // It works for a while, and then not.
        assert_eq!(care.next(&[device("a", Ready)], None, now + 38 * S), []);
        assert_eq!(care.next(&offline[..1], None, now + 40 * S), []);
        let again = care.next(&offline[..1], None, now + 46 * S);
        assert_eq!(again, [Chore::Reconnect]);
    }

    #[test]
    fn the_question_on_the_device_stays_long_enough_to_be_answered() {
        let (mut care, now) = (Care::default(), Instant::now());
        let asked = [device("a", Unauthorized)];
        assert_eq!(care.next(&asked, None, now), []);
        assert_eq!(care.next(&asked, None, now + 44 * S), []);
        assert_eq!(care.next(&asked, None, now + 45 * S), [Chore::Reconnect]);
        assert_eq!(care.next(&asked, None, now + 89 * S), []);
        assert_eq!(care.next(&asked, None, now + 90 * S), [Chore::Reconnect]);
    }
}
