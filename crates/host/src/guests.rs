//! The PCs that look at a screen of this one, and the sign that says so.

use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::bail;
use castnoah_host::say;
use castnoah_host::session::{ScreenMode, Session, SessionState};
use castnoah_host::sign::{Says, Sign};
use castnoah_share::wire::{Id, Rights};
use eframe::egui;

/// How long something else has to be there to see before it counts, because of loose cables.
const STAYS: Duration = Duration::from_secs(3);
const LOOK_EVERY: Duration = Duration::from_millis(500);

/// What this PC has to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Screens {
    /// Whether there is a monitor, or `None` while nobody can tell.
    pub monitor: Option<bool>,
    /// The driver for virtual displays.
    pub has_driver: bool,
    /// A device has a virtual display now.
    pub adds_display: bool,
}

/// Without anything to see, the visitor gets a display of its own, which all windows move to.
fn way(screens: Screens) -> ScreenMode {
    if screens.monitor == Some(false) && !screens.adds_display {
        ScreenMode::Main
    } else {
        ScreenMode::Mirror
    }
}

struct Guest {
    id: Id,
    name: String,
    mode: ScreenMode,
    session: Session,
    may_steer: Arc<AtomicBool>,
    /// Since when it would be shown something else if it came now.
    outdated: Option<Instant>,
}

pub struct Guests {
    here: Vec<Guest>,
    /// Being dropped on other threads: a display that was added has to go.
    ending: Vec<JoinHandle<()>>,
    /// With whom it names.
    sign: Option<(Vec<String>, Sign)>,
    stop: Sender<()>,
    stopped: Receiver<()>,
}

impl Default for Guests {
    fn default() -> Guests {
        let (stop, stopped) = channel();
        Guests {
            here: Vec::new(),
            ending: Vec::new(),
            sign: None,
            stop,
            stopped,
        }
    }
}

impl Guests {
    pub fn welcome(
        &mut self,
        id: Id,
        name: String,
        stream: TcpStream,
        screens: Screens,
        pc: &str,
        ctx: &egui::Context,
    ) {
        // It has lost the old connection, whatever this PC knows of it.
        self.end(id, ctx);
        let adds_display = screens.adds_display || self.adds_display();
        let screens = Screens {
            adds_display,
            ..screens
        };
        let (mode, may_steer) = (way(screens), Arc::new(AtomicBool::new(false)));
        let session = if mode == ScreenMode::Main && !screens.has_driver {
            let why = say!(
                "{} ไม่มีจอ และยังไม่มีไดรเวอร์จอเสมือนของ Parsec เปิด Cast ที่เครื่องนั้น กด “ติดตั้งไดรเวอร์” แล้วรีสตาร์ต",
                "{} has no screen, and no Parsec display driver either. Open Cast there, press “Install the driver”, then restart it",
                pc
            );
            Session::for_pc_with(stream, may_steer.clone(), move |_| bail!(why))
        } else {
            Session::for_pc(stream, mode, may_steer.clone())
        };
        self.here.push(Guest {
            id,
            name,
            mode,
            session,
            may_steer,
            outdated: None,
        });
    }

    /// Notices who has gone, who may not stay, and what each may do. Returns those whom the user sends away.
    pub fn watch(
        &mut self,
        screens: Screens,
        allowed: impl Fn(Id) -> Rights,
        ctx: &egui::Context,
    ) -> Vec<Id> {
        self.ending.retain(|thread| !thread.is_finished());
        let sent_away = if self.stopped.try_iter().count() > 0 {
            self.here.iter().map(|guest| guest.id).collect()
        } else {
            Vec::new()
        };
        let now = Instant::now();
        let mut gone = sent_away.clone();
        let with_display = self.here.iter().find(|guest| guest.mode.adds_display());
        let with_display = with_display.map(|guest| guest.id);
        for guest in &mut self.here {
            let rights = allowed(guest.id);
            guest.may_steer.store(rights.steer, SeqCst);
            // Its own display does not count.
            let adds_display =
                screens.adds_display || with_display.is_some_and(|with| with != guest.id);
            let now_it_gets = way(Screens {
                adds_display,
                ..screens
            });
            let is_other = screens.monitor.is_some() && now_it_gets != guest.mode;
            let since = is_other.then(|| guest.outdated.unwrap_or(now));
            guest.outdated = since;
            let has_ended = matches!(guest.session.state(), SessionState::Ended(_));
            // It comes back by itself, and then sees what there is.
            let is_old = since.is_some_and(|since| now >= since + STAYS);
            if has_ended || !rights.see || is_old {
                gone.push(guest.id);
            }
        }
        for id in gone {
            self.end(id, ctx);
        }
        self.show_sign(ctx);
        if !self.here.is_empty() || !self.ending.is_empty() {
            ctx.request_repaint_after(LOOK_EVERY);
        }
        sent_away
    }

    fn show_sign(&mut self, ctx: &egui::Context) {
        let names = self.names();
        if self.sign.as_ref().map_or(&[][..], |(on_it, _)| on_it) == names {
            return;
        }
        self.sign = None;
        if names.is_empty() {
            return;
        }
        let (stop, ctx) = (self.stop.clone(), ctx.clone());
        let sign = Sign::put_up(Says::who_looks(&names), move |_| {
            _ = stop.send(());
            ctx.request_repaint();
        });
        match sign {
            Ok(sign) => self.sign = Some((names, sign)),
            // Cast's own window says it as well.
            Err(e) => eprintln!("no sign: {e:#}"),
        }
    }

    pub fn names(&self) -> Vec<String> {
        self.here.iter().map(|guest| guest.name.clone()).collect()
    }

    /// The first of those that may use the mouse here.
    pub fn who_steers(&self) -> Option<&str> {
        let mut here = self.here.iter();
        let guest = here.find(|guest| guest.may_steer.load(SeqCst));
        guest.map(|guest| guest.name.as_str())
    }

    /// Whether one of them has a virtual display.
    pub fn adds_display(&self) -> bool {
        self.here.iter().any(|guest| guest.mode.adds_display())
    }

    fn end(&mut self, id: Id, ctx: &egui::Context) {
        while let Some(i) = self.here.iter().position(|guest| guest.id == id) {
            let guest = self.here.swap_remove(i);
            let ctx = ctx.clone();
            self.ending.push(thread::spawn(move || {
                drop(guest);
                ctx.request_repaint();
            }));
        }
    }

    /// As the button on the sign does.
    pub fn stop_all(&self) {
        _ = self.stop.send(());
    }

    pub fn end_all(&mut self, ctx: &egui::Context) {
        for guest in self.here.iter().map(|guest| guest.id).collect::<Vec<_>>() {
            self.end(guest, ctx);
        }
        self.sign = None;
    }

    pub fn is_over(&mut self) -> bool {
        self.ending.retain(|thread| !thread.is_finished());
        self.here.is_empty() && self.ending.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_without_anything_to_see_a_display_is_added() {
        let shows = |monitor, adds_display| {
            way(Screens {
                monitor,
                has_driver: true,
                adds_display,
            })
        };
        assert_eq!(shows(Some(true), false), ScreenMode::Mirror);
        assert_eq!(shows(None, false), ScreenMode::Mirror);
        assert_eq!(shows(Some(false), false), ScreenMode::Main);
        // Several virtual ones at once have stopped Windows from drawing.
        assert_eq!(shows(Some(false), true), ScreenMode::Mirror);
    }
}
