//! Passes touches on the device on to Windows, as those of a touch screen.

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use castnoah_proto::{Finger, MAX_FINGERS};
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
use windows::Win32::UI::Controls::{
    CreateSyntheticPointerDevice, HSYNTHETICPOINTERDEVICE, POINTER_FEEDBACK_DEFAULT,
    POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::Pointer::{
    InjectSyntheticPointerInput, POINTER_FLAG_DOWN, POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE,
    POINTER_FLAG_UP, POINTER_FLAG_UPDATE, POINTER_INFO, POINTER_TOUCH_INFO,
};
use windows::Win32::UI::WindowsAndMessaging::PT_TOUCH;
use windows::core::Owned;

use crate::layout::letterbox;

/// How often Windows is told that a finger is still there. After about 0.5 s without that, it
/// takes the finger for lifted, which is a click.
const REPEAT: Duration = Duration::from_millis(100);

/// What the device shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Target {
    /// The `HMONITOR` of the display.
    pub monitor: isize,
    /// The size of the picture that the display is fitted into.
    pub picture: (u32, u32),
}

/// The current `Target`. While there is none, touches do nothing.
#[derive(Default)]
pub(crate) struct Aim(Mutex<Option<Target>>);

impl Aim {
    pub fn set(&self, target: Option<Target>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = target;
    }

    /// Asks Windows every time, because the user can move the display.
    pub(crate) fn place(&self) -> Option<Place> {
        let target = *self.0.lock().unwrap_or_else(|e| e.into_inner());
        let Target { monitor, picture } = target?;
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let found = unsafe { GetMonitorInfoW(HMONITOR(monitor as _), &mut info) };
        let area = info.rcMonitor;
        let size = (area.right - area.left, area.bottom - area.top);
        found.as_bool().then_some(Place {
            picture,
            origin: (area.left, area.top),
            size: (size.0.try_into().ok()?, size.1.try_into().ok()?),
        })
    }
}

/// Where on the desktop the picture comes from.
#[derive(Clone, Copy)]
pub(crate) struct Place {
    picture: (u32, u32),
    origin: (i32, i32),
    size: (u32, u32),
}

impl Place {
    /// The pixel of the desktop under a finger. In a black bar, that is the closest one, and
    /// `false`.
    pub(crate) fn under(&self, finger: Finger) -> ((i32, i32), bool) {
        let image = letterbox(self.size, self.picture);
        let along = |at: u16, picture: u32, start: u32, length: u32, size: u32| {
            let in_picture = (f64::from(at) + 0.5) / 65536.0 * f64::from(picture);
            let part = (in_picture - f64::from(start)) / f64::from(length.max(1));
            let last = f64::from(size.saturating_sub(1));
            let pixel = (part * f64::from(size)).floor().clamp(0.0, last);
            (pixel as i32, (0.0..1.0).contains(&part))
        };
        let (x, in_x) = along(finger.x, self.picture.0, image.x, image.w, self.size.0);
        let (y, in_y) = along(finger.y, self.picture.1, image.y, image.h, self.size.1);
        ((self.origin.0 + x, self.origin.1 + y), in_x && in_y)
    }
}

pub(crate) enum Command {
    /// All fingers that are there now, and whether the others are gone without being lifted.
    Touch {
        fingers: Vec<Finger>,
        cancelled: bool,
    },
    /// Ends the touch without a click. What is still there counts only once it was lifted.
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Down,
    /// Also for a finger that stays where it is.
    Move,
    Up,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Contact {
    id: u8,
    at: (i32, i32),
    phase: Phase,
}

/// What to do with the touch screen that Windows sees.
#[derive(PartialEq, Eq, Debug)]
enum Step {
    /// Nothing, if there are no contacts.
    Touch(Vec<Contact>),
    /// End all contacts without a click.
    LetGo,
}

/// The fingers on the device.
#[derive(Default)]
struct Fingers {
    /// Those that Windows knows, and where they are on the desktop.
    down: Vec<(u8, (i32, i32))>,
    /// Those that have no effect until they are lifted.
    ignored: Vec<u8>,
}

impl Fingers {
    /// What to tell Windows after a change. Without a `place` the touch is cancelled.
    fn follow(&mut self, fingers: &[Finger], cancelled: bool, place: Option<Place>) -> Step {
        let is_there = |id: u8| fingers.iter().any(|finger| finger.id == id);
        self.ignored.retain(|id| is_there(*id));
        let Some(place) = place.filter(|_| !cancelled) else {
            let step = self.cancel();
            self.ignored = fingers.iter().map(|finger| finger.id).collect();
            return step;
        };
        let lifted = self.down.extract_if(.., |(id, _)| !is_there(*id));
        let phase = Phase::Up;
        let mut contacts: Vec<_> = lifted.map(|(id, at)| Contact { id, at, phase }).collect();
        for finger in fingers {
            let id = finger.id;
            if self.ignored.contains(&id) {
                continue;
            }
            let (at, on_image) = place.under(*finger);
            let phase = if let Some(known) = self.down.iter_mut().find(|(known, _)| *known == id) {
                known.1 = at;
                Phase::Move
            } else if on_image {
                self.down.push((id, at));
                Phase::Down
            } else {
                self.ignored.push(id);
                continue;
            };
            contacts.push(Contact { id, at, phase });
        }
        Step::Touch(contacts)
    }

    /// Ends all, and ignores them from now on.
    fn cancel(&mut self) -> Step {
        if self.down.is_empty() {
            return Step::Touch(vec![]);
        }
        self.ignored.extend(self.down.drain(..).map(|(id, _)| id));
        Step::LetGo
    }

    /// All of them where they are.
    fn stay(&self) -> Step {
        let phase = Phase::Move;
        let contact = |&(id, at)| Contact { id, at, phase };
        Step::Touch(self.down.iter().map(contact).collect())
    }
}

/// Carries out `commands` until their sender is gone, and then ends the touch.
pub(crate) fn run(commands: Receiver<Command>, aim: &Aim) {
    // Without this, Windows would scale the positions.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let mut screen = TouchScreen::default();
    follow(commands, || aim.place(), |step| screen.take(step));
}

fn follow(
    commands: Receiver<Command>,
    place: impl Fn() -> Option<Place>,
    mut take: impl FnMut(Step) -> windows::core::Result<()>,
) {
    let mut fingers = Fingers::default();
    let mut refused = false;
    loop {
        let command = if fingers.down.is_empty() {
            commands.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            commands.recv_timeout(REPEAT)
        };
        let ended = matches!(command, Err(RecvTimeoutError::Disconnected));
        let step = match command {
            Ok(Command::Touch {
                fingers: now,
                cancelled,
            }) => fingers.follow(&now, cancelled, place()),
            Err(RecvTimeoutError::Timeout) if place().is_some() => fingers.stay(),
            Ok(Command::Cancel) | Err(_) => fingers.cancel(),
        };
        if step != Step::Touch(vec![]) {
            let result = take(step);
            if let Err(e) = &result {
                // Usually the lock screen or a question for administrator rights.
                fingers.cancel();
                if !refused {
                    eprintln!("Windows does not take touches now: {e}");
                }
            }
            refused = result.is_err();
        }
        if ended {
            return;
        }
    }
}

/// A touch screen that only Windows sees. To remove it is the only way to end a contact without
/// a click: Windows 11 takes no notice of `POINTER_FLAG_CANCELED` here.
#[derive(Default)]
struct TouchScreen(Option<Owned<HSYNTHETICPOINTERDEVICE>>);

impl TouchScreen {
    /// After a failure, there are no contacts.
    fn take(&mut self, step: Step) -> windows::core::Result<()> {
        let result = match step {
            Step::Touch(contacts) => self.touch(&contacts),
            Step::LetGo => {
                self.0 = None;
                Ok(())
            }
        };
        if result.is_err() {
            self.0 = None;
        }
        result
    }

    fn touch(&mut self, contacts: &[Contact]) -> windows::core::Result<()> {
        let device = match &mut self.0 {
            Some(device) => device,
            none => none.insert(unsafe {
                Owned::new(CreateSyntheticPointerDevice(
                    PT_TOUCH,
                    MAX_FINGERS as u32,
                    POINTER_FEEDBACK_DEFAULT,
                )?)
            }),
        };
        let contacts: Vec<_> = contacts.iter().map(pointer).collect();
        unsafe { InjectSyntheticPointerInput(**device, &contacts) }
    }
}

fn pointer(contact: &Contact) -> POINTER_TYPE_INFO {
    let touching = POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
    let (x, y) = contact.at;
    POINTER_TYPE_INFO {
        r#type: PT_TOUCH,
        Anonymous: POINTER_TYPE_INFO_0 {
            touchInfo: POINTER_TOUCH_INFO {
                pointerInfo: POINTER_INFO {
                    pointerType: PT_TOUCH,
                    pointerId: contact.id.into(),
                    pointerFlags: match contact.phase {
                        Phase::Down => POINTER_FLAG_DOWN | touching,
                        Phase::Move => POINTER_FLAG_UPDATE | touching,
                        Phase::Up => POINTER_FLAG_UP,
                    },
                    ptPixelLocation: POINT { x, y },
                    ..Default::default()
                },
                ..Default::default()
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{self, Sender};
    use std::thread;
    use windows::Win32::Foundation::E_ACCESSDENIED;

    /// An extended display, left of the primary one, that fits the picture exactly.
    const EXACT: Place = Place {
        picture: (1280, 800),
        origin: (-1280, 100),
        size: (1280, 800),
    };
    /// 1080p with bars at the left and right: the image covers x from 124 to 1403.
    const WITH_BARS: Place = Place {
        picture: (1528, 720),
        origin: (0, 0),
        size: (1920, 1080),
    };

    /// A finger on this pixel of the picture.
    fn finger(id: u8, (x, y): (u32, u32), place: Place) -> Finger {
        let part = |at: u32, of: u32| ((f64::from(at) + 0.5) / f64::from(of) * 65536.0) as u16;
        Finger {
            id,
            x: part(x, place.picture.0),
            y: part(y, place.picture.1),
        }
    }

    fn contact(id: u8, at: (i32, i32), phase: Phase) -> Contact {
        Contact { id, at, phase }
    }

    fn touch(contacts: &[Contact]) -> Step {
        Step::Touch(contacts.to_vec())
    }

    #[test]
    fn every_pixel_of_an_exact_picture_leads_to_the_same_one() {
        for x in 0..1280 {
            let (at, on_image) = EXACT.under(finger(0, (x, x % 800), EXACT));
            assert_eq!(at, (x as i32 - 1280, (x % 800) as i32 + 100));
            assert!(on_image);
        }
        let last = Finger {
            id: 0,
            x: u16::MAX,
            y: u16::MAX,
        };
        assert_eq!(EXACT.under(last), ((-1, 899), true));
    }

    #[test]
    fn black_bars_lead_to_the_closest_pixel_and_say_so() {
        let under = |x, y| WITH_BARS.under(finger(0, (x, y), WITH_BARS));
        assert_eq!(under(0, 360), ((0, 540), false));
        assert_eq!(under(123, 360), ((0, 540), false));
        assert_eq!(under(124, 0), ((0, 0), true));
        assert_eq!(under(764, 360), ((960, 540), true));
        assert_eq!(under(1403, 719), ((1919, 1079), true));
        assert_eq!(under(1404, 719), ((1919, 1079), false));
    }

    #[test]
    fn fingers_come_move_and_go() {
        let mut fingers = Fingers::default();
        let mut follow = |now: &[(u8, (u32, u32))]| {
            let now: Vec<_> = now.iter().map(|&(id, at)| finger(id, at, EXACT)).collect();
            fingers.follow(&now, false, Some(EXACT))
        };
        let first = contact(3, (-1270, 120), Phase::Down);
        assert_eq!(follow(&[(3, (10, 20))]), touch(&[first]));
        assert_eq!(
            follow(&[(3, (11, 20)), (5, (100, 0))]),
            touch(&[
                contact(3, (-1269, 120), Phase::Move),
                contact(5, (-1180, 100), Phase::Down)
            ])
        );
        assert_eq!(
            follow(&[(5, (100, 0))]),
            touch(&[
                contact(3, (-1269, 120), Phase::Up),
                contact(5, (-1180, 100), Phase::Move)
            ])
        );
        assert_eq!(follow(&[]), touch(&[contact(5, (-1180, 100), Phase::Up)]));
        assert_eq!(follow(&[]), touch(&[]));
        assert_eq!(follow(&[(3, (10, 20))]), touch(&[first]));
    }

    #[test]
    fn a_touch_that_android_takes_away_is_no_click() {
        let mut fingers = Fingers::default();
        fingers.follow(&[finger(0, (0, 0), EXACT)], false, Some(EXACT));
        let gone = fingers.follow(&[], true, Some(EXACT));
        assert_eq!(gone, Step::LetGo);
    }

    #[test]
    fn a_finger_that_comes_down_in_a_bar_does_nothing_until_lifted() {
        let mut fingers = Fingers::default();
        let mut follow = |x: Option<u32>| {
            let now: Vec<_> = x
                .map(|x| finger(0, (x, 360), WITH_BARS))
                .into_iter()
                .collect();
            fingers.follow(&now, false, Some(WITH_BARS))
        };
        assert_eq!(follow(Some(50)), touch(&[]));
        assert_eq!(follow(Some(764)), touch(&[]));
        assert_eq!(follow(None), touch(&[]));
        let down = follow(Some(764));
        assert_eq!(down, touch(&[contact(0, (960, 540), Phase::Down)]));
        // But one that slides into a bar stays at the edge.
        let slid = follow(Some(50));
        assert_eq!(slid, touch(&[contact(0, (0, 540), Phase::Move)]));
    }

    #[test]
    fn without_a_place_the_touch_is_over_until_lifted() {
        let mut fingers = Fingers::default();
        let held = [finger(0, (0, 0), EXACT)];
        fingers.follow(&held, false, Some(EXACT));
        let ended = fingers.follow(&held, false, None);
        assert_eq!(ended, Step::LetGo);
        assert_eq!(fingers.follow(&held, false, Some(EXACT)), touch(&[]));
        assert_eq!(fingers.follow(&[], false, Some(EXACT)), touch(&[]));
        let again = contact(0, (-1280, 100), Phase::Down);
        assert_eq!(fingers.follow(&held, false, Some(EXACT)), touch(&[again]));
    }

    /// `follow` in a thread, with a made-up Windows.
    struct Running {
        commands: Option<Sender<Command>>,
        phases: Receiver<Vec<Phase>>,
        refuses: std::sync::Arc<Mutex<bool>>,
    }

    impl Running {
        fn new() -> Running {
            let (commands, received) = mpsc::channel();
            let (sender, phases) = mpsc::channel();
            let refuses = std::sync::Arc::new(Mutex::new(false));
            let refused = refuses.clone();
            thread::spawn(move || {
                let take = |step| {
                    _ = sender.send(match step {
                        Step::Touch(contacts) => contacts.iter().map(|c| c.phase).collect(),
                        Step::LetGo => vec![],
                    });
                    match *refused.lock().unwrap() {
                        true => Err(E_ACCESSDENIED.into()),
                        false => Ok(()),
                    }
                };
                follow(received, || Some(EXACT), take);
            });
            Running {
                commands: Some(commands),
                phases,
                refuses,
            }
        }

        fn touch(&self, ids: &[u8]) {
            let fingers = ids.iter().map(|&id| finger(id, (9, 9), EXACT)).collect();
            let cancelled = false;
            self.send(Command::Touch { fingers, cancelled });
        }

        fn send(&self, command: Command) {
            self.commands.as_ref().unwrap().send(command).unwrap();
        }

        /// The phases of all contacts, or nothing for `LetGo`.
        fn next(&self) -> Vec<Phase> {
            self.phases.recv_timeout(Duration::from_secs(3)).unwrap()
        }

        fn expect_nothing(&self) {
            let more = self.phases.recv_timeout(3 * REPEAT);
            assert!(more.is_err(), "{more:?}");
        }
    }

    #[test]
    fn a_finger_that_stays_is_repeated_until_it_is_lifted() {
        let running = Running::new();
        running.touch(&[0]);
        assert_eq!(running.next(), [Phase::Down]);
        for _ in 0..4 {
            assert_eq!(running.next(), [Phase::Move]);
        }
        running.touch(&[]);
        // One more may have been on its way.
        let last = running
            .phases
            .iter()
            .find(|phases| *phases != [Phase::Move]);
        assert_eq!(last.unwrap(), [Phase::Up]);
        running.expect_nothing();
    }

    #[test]
    fn a_touch_ends_without_a_click_when_cancelled_or_disconnected() {
        let mut running = Running::new();
        running.touch(&[0]);
        running.send(Command::Cancel);
        assert_eq!(running.next(), [Phase::Down]);
        assert_eq!(running.next(), []);
        running.touch(&[0]);
        running.expect_nothing();
        running.touch(&[]);
        running.touch(&[0]);
        running.commands = None;
        assert_eq!(running.next(), [Phase::Down]);
        assert_eq!(running.next(), []);
    }

    #[test]
    fn works_again_after_windows_refused_a_touch() {
        let running = Running::new();
        *running.refuses.lock().unwrap() = true;
        running.touch(&[0]);
        assert_eq!(running.next(), [Phase::Down]);
        running.touch(&[0]);
        running.expect_nothing();
        *running.refuses.lock().unwrap() = false;
        running.touch(&[]);
        running.touch(&[0]);
        assert_eq!(running.next(), [Phase::Down]);
    }
}
