//! Says on the screen why the mouse and keyboard of one PC do nothing on another: the program in front there was
//! opened as administrator, and Windows keeps them from it until Cast is administrator as well.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use castnoah_host::say;
use castnoah_host::sign::{Pressed, Says, Sign};
use castnoah_host::words::Words;
use castnoah_share::desk::is_front_out_of_reach;
use eframe::egui;

use crate::admin;

const FAILED: Words = Words(
    "ให้สิทธิ์ Cast ไม่สำเร็จ ลองเปิดสวิตช์ผู้ดูแลระบบในแท็บ “คอมเครื่องอื่น” ของ Cast",
    "Cast did not get the rights. Try the switch for administrator in the tab “Other PCs” of Cast",
);
const ALLOW: Words = Words("ให้สิทธิ์ Cast", "Allow Cast");
/// How long the sign stays after the last time.
const STAYS: Duration = Duration::from_secs(20);
const LOOK_EVERY: Duration = Duration::from_millis(500);

enum Heard {
    Pressed(Pressed),
    /// What came of asking Windows for the rights.
    Asked(Result<(), admin::Problem>),
}

struct Up {
    says: String,
    last: Instant,
    /// `None` once the user has closed it. It is not to come back while the pointer still pushes.
    sign: Option<Sign>,
}

pub struct Kept {
    up: Option<Up>,
    heard: Receiver<Heard>,
    tell: Sender<Heard>,
    /// The program in front was out of reach the last time, for somebody who looks at this screen.
    was_out: bool,
}

impl Default for Kept {
    fn default() -> Kept {
        let (tell, heard) = channel();
        Kept {
            up: None,
            heard,
            tell,
            was_out: false,
        }
    }
}

/// `there`: the mouse of this PC, on the one with that name. Otherwise it is the other way round.
fn text(name: &str, there: bool) -> String {
    if there {
        say!(
            "ใช้ {} ตอนนี้ไม่ได้ โปรแกรมหน้าสุดของเครื่องนั้นเปิดแบบผู้ดูแลระบบ กด “ให้สิทธิ์ Cast” ที่จอของเครื่องนั้น",
            "{} cannot be used now: the program in front there was opened as administrator. Press “Allow Cast” on its screen",
            name
        )
    } else {
        say!(
            "เมาส์และคีย์บอร์ดจาก {} ใช้กับโปรแกรมนี้ไม่ได้ เพราะเปิดแบบผู้ดูแลระบบ",
            "The mouse and keyboard of {} do not work in this program: it was opened as administrator",
            name
        )
    }
}

impl Kept {
    pub fn say(&mut self, name: &str, there: bool, ctx: &egui::Context) {
        let may_allow = !there && admin::can_be();
        self.put_up(text(name, there), may_allow, ctx);
    }

    fn put_up(&mut self, text: String, may_allow: bool, ctx: &egui::Context) {
        let now = Instant::now();
        if let Some(up) = self.up.as_mut().filter(|up| up.says == text) {
            up.last = now;
            return;
        }
        let says = Says {
            text: text.clone(),
            button: may_allow.then(|| ALLOW.get()),
            warns: true,
        };
        // The old one goes first: both have the same place.
        self.up = None;
        let (tell, ctx) = (self.tell.clone(), ctx.clone());
        let sign = Sign::put_up(says, move |pressed| {
            _ = tell.send(Heard::Pressed(pressed));
            ctx.request_repaint();
        });
        let sign = sign.inspect_err(|e| eprintln!("no sign: {e:#}")).ok();
        self.up = Some(Up {
            says: text,
            last: now,
            sign,
        });
    }

    /// `looker` uses the mouse in its window with this screen, where nothing else says why it does not work.
    pub fn watch(&mut self, looker: Option<&str>, ctx: &egui::Context) {
        while let Ok(heard) = self.heard.try_recv() {
            match heard {
                Heard::Pressed(Pressed::Close) => {
                    if let Some(up) = &mut self.up {
                        up.sign = None;
                    }
                }
                Heard::Pressed(Pressed::Main) => {
                    if let Some(up) = &mut self.up {
                        up.sign = None;
                    }
                    let (tell, ctx) = (self.tell.clone(), ctx.clone());
                    thread::spawn(move || {
                        _ = tell.send(Heard::Asked(admin::set(true, None)));
                        ctx.request_repaint();
                    });
                }
                Heard::Asked(Ok(())) => _ = admin::open_again(),
                Heard::Asked(Err(admin::Problem::Declined)) => {}
                Heard::Asked(Err(admin::Problem::Failed)) => {
                    self.put_up(FAILED.into(), false, ctx);
                }
            }
        }
        let is_out = looker.is_some() && is_front_out_of_reach();
        if let Some(name) = looker.filter(|_| is_out && !self.was_out) {
            self.say(name, false, ctx);
        }
        self.was_out = is_out;
        if (self.up.as_ref()).is_some_and(|up| up.last.elapsed() >= STAYS) {
            self.up = None;
        }
        if self.up.is_some() {
            ctx.request_repaint_after(LOOK_EVERY);
        }
    }
}
