//! The page for the other PCs: see their screens, say what they may do here, and how they stand.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use castnoah_host::say;
use castnoah_host::watch::Watch;
use castnoah_host::words::Words;
use castnoah_share::wire::{Id, Phone, Rights};
use eframe::egui::{self, Button, Label, TextStyle, vec2};
use windows::Win32::Foundation::HWND;

use crate::admin;
use crate::guests::{Guests, Screens};
use crate::kept::Kept;
use crate::pcs::{self, Answer, Event, Pc, Pcs, Problem, Shown};
use crate::theme::{self, Stone};
use crate::ui::{START, STOP, belongs_to, find_window, show_column, show_message};

pub const PCS: Words = Words("คอมเครื่องอื่น", "Other PCs");
const SEE: Words = Words("ดูจอ", "See the screen");
const SEEING: Words = Words("ดูอยู่", "Seeing it");
const SHARE: Words = Words("เชื่อมกับคอมเครื่องอื่น", "Connect to other PCs");
const SHARE_MEANS: Words = Words(
    "ดูจอกัน ใช้เมาส์และคีย์บอร์ดร่วมกัน และให้ AI Workspace ใช้โปรเจกต์ข้ามเครื่องได้",
    "See each other's screens, share the mouse and keyboard, and let AI Workspace use projects across them",
);
const WHAT: Words = Words(
    "ติดตั้ง Cast ในคอมทุกเครื่องแล้วใส่ Key เดียวกัน เครื่องที่ Key ตรงกันจะเชื่อมกันเอง แล้วดูจอหรือใช้เมาส์และคีย์บอร์ดข้ามเครื่องได้",
    "Install Cast on every PC and enter the same Key. Those with that Key connect by themselves. Then you can see their screens and use one mouse and keyboard for all",
);
const FIRST: Words = Words("เครื่องแรก", "The first PC");
const FIRST_HINT: Words = Words(
    "สร้าง Key แล้วนำไปใส่ในเครื่องอื่น",
    "Make a Key, then enter it on the others",
);
const MAKE: Words = Words("สร้าง Key ใหม่", "Make a new Key");
const NEXT: Words = Words("เครื่องต่อไป", "The next PC");
const TYPED: Words = Words("Key จากอีกเครื่อง", "Key from the other PC");
const USE: Words = Words("ใช้ Key นี้", "Use this Key");
const KEY_HINT: Words = Words(
    "ใครมี Key นี้ก็เข้าเครื่องได้ จึงควรเก็บไว้เหมือนรหัสผ่าน",
    "Whoever has this Key can get into the PC, so keep it like a password",
);
const SHOW: Words = Words("แสดง", "Show");
const HIDE: Words = Words("ซ่อน", "Hide");
const COPY: Words = Words("คัดลอก", "Copy");
const COPIED: Words = Words("คัดลอกแล้ว", "Copied");
const CHANGE: Words = Words("เปลี่ยน Key", "Change the Key");
const CHANGE_MEANS: Words = Words(
    "เครื่องที่ยังใช้ Key เดิมจะหลุดจากเครื่องนี้",
    "PCs that still use the old Key lose this one",
);
const DRAG: Words = Words(
    "ลากให้ตรงกับที่จอตั้งอยู่จริง",
    "Drag them to where the screens really stand",
);
const HOW: Words = Words(
    "เลื่อนเมาส์ให้ทะลุขอบจอไปทางเครื่องนั้น กลับมาเครื่องนี้ได้ทุกเมื่อด้วย Ctrl + Alt + Esc",
    "Push the pointer through the edge of the screen towards that PC. Ctrl + Alt + Esc brings it back at any time",
);
const NOBODY: Words = Words("ยังไม่เจอเครื่องอื่น", "No other PC found yet");
const NOBODY_HINT: Words = Words(
    "เปิด Cast ในอีกเครื่องแล้วใส่ Key เดียวกัน ถ้า Windows ถามเรื่องไฟร์วอลล์ให้กดอนุญาต ถ้าอยู่คนละเครือข่าย เช่น ต่อผ่าน Tailscale หรือ VPN ให้เพิ่มชื่อหรือ IP ของเครื่องนั้นด้านล่าง",
    "Open Cast on the other PC and enter the same Key. If Windows asks about the firewall, allow it. If it is on another network, such as over Tailscale or a VPN, add its name or IP below",
);
const ADDRESSES: Words = Words("เครื่องที่ไม่เจอเอง", "PCs that are not found by themselves");
const ADDRESS: Words = Words("ชื่อเครื่องหรือ IP", "Name or IP of the PC");
const ADD: Words = Words("เพิ่ม", "Add");
const LIMITS: Words = Words(
    "หน้าล็อกและหน้าต่างขออนุญาตของ Windows ดูหรือควบคุมจากเครื่องอื่นไม่ได้ ในหน้าต่างดูจอ กด F11 เพื่อเต็มจอ",
    "The lock screen and Windows' permission prompts cannot be seen or used from another PC. F11 makes the window with a screen fill yours",
);
const ADMIN: Words = Words(
    "ใช้กับโปรแกรมที่เปิดแบบผู้ดูแลระบบได้ด้วย",
    "Work with programs opened as administrator too",
);
const ADMIN_MEANS: Words = Words(
    "เช่น Driver Booster และบางเกม ถ้าปิดไว้ พิมพ์หรือคลิกในโปรแกรมพวกนี้ข้ามเครื่องไม่ได้ เปิดแล้ว Cast จะเปิดใหม่ด้วยสิทธิ์ผู้ดูแลระบบ และเครื่องที่มี Key เดียวกันจะใช้โปรแกรมพวกนี้ได้ ควรเปิดทุกเครื่อง",
    "Such as Driver Booster and some games. While this is off, you cannot type or click in them from another PC. Once it is on, Cast opens again as administrator, and PCs with the same Key can use such programs. Switch it on on every PC",
);
const ADMIN_LATER: Words = Words(
    "Cast จะกลับไปใช้สิทธิ์ปกติเมื่อปิดแล้วเปิดใหม่",
    "Cast goes back to ordinary rights once you quit and open it again",
);
const ADMIN_NEEDS: Words = Words(
    "เปิดไว้แล้ว ปิด Cast แล้วเปิดใหม่เพื่อเริ่มใช้",
    "This is on. Quit Cast and open it again to begin",
);
const ADMIN_NOT: Words = Words(
    "บัญชี Windows นี้ไม่ใช่ผู้ดูแลระบบ จึงใช้กับโปรแกรมที่เปิดแบบผู้ดูแลระบบไม่ได้",
    "This Windows account is no administrator, so programs opened as administrator cannot be used",
);
const ADMIN_ASKS: Words = Words("รอ Windows ถามสิทธิ์…", "Waiting for Windows to ask…");
const ADMIN_DECLINED: Words = Words(
    "ไม่ได้รับสิทธิ์จาก Windows จึงยังเหมือนเดิม",
    "Windows was not given permission, so nothing has changed",
);
const ADMIN_FAILED: Words = Words(
    "เปลี่ยนสิทธิ์ของ Cast ไม่ได้ ลองอีกครั้ง",
    "The rights of Cast could not be changed. Try again",
);
const RIGHTS_HINT: Words = Words(
    "สิทธิ์นี้กันการใช้ผิดเครื่อง ทุกเครื่องใช้ Key เดียวกัน ถ้าเครื่องไหนไม่ควรเข้าได้อีก ให้เปลี่ยน Key",
    "This keeps PCs from being used by mistake. All of them have the same Key: if one should not get in any more, change the Key",
);
const TRY_AGAIN: Words = Words("ลองอีกครั้ง", "Try again");
const CLOSE_MULTI_DESK: Words = Words("ปิด Multi-Desk", "Close Multi-Desk");
const NO_WINDOW: Words = Words(
    "เปิดหน้าต่างดูจอไม่ได้ ลองอีกครั้ง",
    "The window did not open. Try again",
);

const HIDDEN: &str = "•••••-•••••-•••••-•••••";
/// How long the button says that something was copied.
const SAYS_COPIED: Duration = Duration::from_millis(1800);

/// One of the things that another PC may do here, with what it is called and what it means.
struct Right {
    name: Words,
    short: Words,
    means: Option<Words>,
    get: fn(&mut Rights) -> &mut bool,
}

const RIGHTS: [Right; 4] = [
    Right {
        name: Words("ดูจอเครื่องนี้", "See this screen"),
        short: Words("ดูจอ", "screen"),
        means: Some(Words(
            "มีป้ายขึ้นบนจอนี้ทุกครั้งที่กำลังดู และกดหยุดได้ที่ป้าย",
            "A sign on this screen says so whenever it does, with a button to stop it",
        )),
        get: |rights| &mut rights.see,
    },
    Right {
        name: Words("ใช้เมาส์และคีย์บอร์ดกับเครื่องนี้", "Use its mouse and keyboard here"),
        short: Words("เมาส์และคีย์บอร์ด", "mouse and keyboard"),
        means: Some(Words(
            "รวมถึงเริ่มและหยุดการแสดงบนมือถือที่เสียบเครื่องนี้",
            "And start or stop showing on phones that are plugged into this PC",
        )),
        get: |rights| &mut rights.steer,
    },
    Right {
        name: Words("คัดลอกข้อความข้ามเครื่อง", "Copy text between the two"),
        short: Words("คัดลอกข้อความ", "copied text"),
        means: None,
        get: |rights| &mut rights.copy,
    },
    Right {
        name: Words(
            "ใช้โปรเจกต์ที่แชร์ใน AI Workspace",
            "Use the projects shared in AI Workspace",
        ),
        short: Words("โปรเจกต์", "projects"),
        means: Some(Words(
            "โปรเจกต์ไหนที่แชร์ เลือกใน AI Workspace",
            "You choose which ones are shared in AI Workspace",
        )),
        get: |rights| &mut rights.projects,
    },
];

/// Whether Cast is administrator, as the page shows it. Windows is not asked for every frame.
struct Admin {
    can: bool,
    on: bool,
    now: bool,
    asking: Option<Receiver<Result<(), admin::Problem>>>,
}

impl Admin {
    fn look() -> Admin {
        Admin {
            can: admin::can_be(),
            on: admin::is_on(),
            now: admin::is_admin(),
            asking: None,
        }
    }

    /// Returns what went wrong.
    fn show(&mut self, ui: &mut egui::Ui) -> Option<Words> {
        if !self.can {
            theme::hint(ui, ADMIN_NOT.get());
            return None;
        }
        let answer = (self.asking.as_ref()).and_then(|asking| asking.try_recv().ok());
        let mut trouble = None;
        if let Some(answer) = answer {
            *self = Admin::look();
            match answer {
                Ok(()) if self.on && !self.now => _ = admin::open_again(),
                Ok(()) => {}
                Err(admin::Problem::Declined) => trouble = Some(ADMIN_DECLINED),
                Err(admin::Problem::Failed) => trouble = Some(ADMIN_FAILED),
            }
        }
        let mut on = self.on;
        let is_free = self.asking.is_none();
        let changed = ui
            .add_enabled_ui(is_free, |ui| {
                theme::switch(ui, &mut on, ADMIN.get(), Some(ADMIN_MEANS.get()))
            })
            .inner;
        if changed {
            let (sender, asking) = channel();
            let ctx = ui.ctx().clone();
            let owner = find_window().map(|window| window.0 as isize);
            std::thread::spawn(move || {
                _ = sender.send(admin::set(on, owner.map(|window| HWND(window as *mut _))));
                ctx.request_repaint();
            });
            self.asking = Some(asking);
        }
        match (self.on, self.now) {
            _ if self.asking.is_some() => theme::hint(ui, ADMIN_ASKS.get()),
            (true, false) => theme::hint(ui, ADMIN_NEEDS.get()),
            (false, true) => theme::hint(ui, ADMIN_LATER.get()),
            _ => {}
        }
        trouble
    }
}

/// The other PCs, as far as the window has to do with them.
pub struct Others {
    local: PathBuf,
    pcs: Pcs,
    events: Receiver<Event>,
    guests: Guests,
    kept: Kept,
    /// The windows with their screens, and whether each lets this PC use its mouse there.
    watches: HashMap<Id, (Watch, Arc<AtomicBool>)>,
    trouble: Option<Words>,
    typed_key: String,
    typed_address: String,
    shown_key: Option<String>,
    copied: Option<Instant>,
    changing: bool,
    /// Once the page was shown.
    admin: Option<Admin>,
}

/// What the user can press in the row of a PC.
enum Action {
    See,
    Allow(Rights),
    Tap(String, bool),
    Forget,
}

impl Others {
    /// `local` is the folder where programs keep things for this user.
    pub fn start(local: PathBuf, ctx: &egui::Context) -> Others {
        let (sender, events) = channel();
        let ctx = ctx.clone();
        Others {
            pcs: Pcs::start(&local, sender, move || ctx.request_repaint()),
            local,
            events,
            guests: Guests::default(),
            kept: Kept::default(),
            watches: HashMap::new(),
            trouble: None,
            typed_key: String::new(),
            typed_address: String::new(),
            shown_key: None,
            copied: None,
            changing: false,
            admin: None,
        }
    }

    /// Lets the visitors in, and lets go of whom has left. Returns the buttons that other PCs have pressed: the
    /// serial number of a device, and whether to start there.
    pub fn watch(&mut self, screens: Screens, ctx: &egui::Context) -> Vec<(String, bool)> {
        let mut taps = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Looks { id, name, stream } => {
                    let pc = pcs::my_name();
                    (self.guests).welcome(id, name, stream, screens, &pc, ctx);
                }
                Event::Tap { serial, start } => taps.push((serial, start)),
                Event::Kept { name, there } => self.kept.say(&name, there, ctx),
            }
        }
        self.kept.watch(self.guests.who_steers(), ctx);
        let pcs = &self.pcs;
        for id in self.guests.watch(screens, |id| pcs.allowed(id), ctx) {
            pcs.send_away(id);
        }
        self.watches.retain(|_, (watch, _)| watch.is_open());
        if !self.watches.is_empty() {
            for pc in self.pcs.shown().pcs {
                if let (Some((_, may_steer)), Some(lets)) = (self.watches.get(&pc.id), pc.lets) {
                    may_steer.store(lets.steer, SeqCst);
                }
            }
        }
        taps
    }

    pub fn show_phones(&self, phones: Vec<Phone>) {
        self.pcs.show_phones(phones);
    }

    /// Whether somebody who looks has a virtual display.
    pub fn adds_display(&self) -> bool {
        self.guests.adds_display()
    }

    /// Who looks at this PC now.
    pub fn lookers(&self) -> Option<String> {
        let names = self.guests.names().join(", ");
        (!names.is_empty()).then(|| say!("{} กำลังดูจอนี้", "{} is looking at this screen", names))
    }

    /// Whether the other PCs can come and go, for which Cast has to be open.
    pub fn is_on(&self) -> bool {
        let shown = self.pcs.shown();
        shown.on && shown.has_key
    }

    pub fn end(&mut self, ctx: &egui::Context) {
        self.guests.end_all(ctx);
        self.kept = Kept::default();
        self.watches.clear();
    }

    pub fn is_over(&mut self) -> bool {
        self.guests.is_over()
    }

    /// Lets go of the mouse and the keyboard, which takes a moment.
    pub fn close(&mut self) {
        self.pcs.end();
    }

    fn take<T>(&mut self, answer: Answer<T>) -> Option<T> {
        match answer {
            Ok(value) => {
                self.trouble = None;
                Some(value)
            }
            Err(problem) => {
                self.trouble = Some(problem.words());
                None
            }
        }
    }

    fn see(&mut self, pc: &Pc, ctx: &egui::Context) {
        if let Some((watch, _)) = self.watches.get(&pc.id)
            && watch.is_open()
        {
            return watch.show();
        }
        let may_steer = Arc::new(AtomicBool::new(pc.lets.is_some_and(|lets| lets.steer)));
        let ctx = ctx.clone();
        let opened = Watch::open(
            pc.name.clone(),
            Arc::new(self.pcs.way_to(pc.id)),
            may_steer.clone(),
            move || ctx.request_repaint(),
        );
        match opened {
            Ok(watch) => _ = self.watches.insert(pc.id, (watch, may_steer)),
            Err(e) => {
                eprintln!("no window: {e:#}");
                self.trouble = Some(NO_WINDOW);
            }
        }
    }

    fn act(&mut self, pc: &Pc, action: Action, ctx: &egui::Context) {
        match action {
            Action::See => self.see(pc, ctx),
            Action::Allow(rights) => {
                let answer = self.pcs.allow(pc.id, rights);
                self.take(answer);
            }
            Action::Tap(serial, start) => self.pcs.tap(pc.id, &serial, start),
            Action::Forget => self.pcs.forget(pc.id),
        }
        ctx.request_repaint();
    }

    /// On every page: somebody looks at this PC.
    pub fn show_lookers(&mut self, ui: &mut egui::Ui) {
        let Some(text) = self.lookers() else { return };
        ui.horizontal(|ui| {
            theme::live_dot(ui);
            ui.add(Label::new(theme::strong(&text)));
            let button = ui.button(STOP.get());
            belongs_to(ui, &button, &text);
            if button.clicked() {
                self.guests.stop_all();
                ui.ctx().request_repaint();
            }
        });
        ui.add_space(8.0);
    }

    /// In the card beside the clock: only those that are connected, and what is done most.
    pub fn show_card(&mut self, ui: &mut egui::Ui) {
        let shown = self.pcs.shown();
        let near = |pc: &&Pc| pc.linked && !pc.me;
        let mut pressed = None;
        for pc in shown.pcs.iter().filter(near) {
            let is_seen = self.watches.contains_key(&pc.id);
            ui.push_id(pc.id.0, |ui| {
                if show_line(ui, pc, is_seen) {
                    pressed = Some(pc);
                }
            });
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);
        }
        if let Some(pc) = pressed {
            self.see(pc, ui.ctx());
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        let shown = self.pcs.shown();
        if let Some(trouble) = self.trouble {
            if show_message(ui, |ui| theme::problem(ui, trouble.get())) {
                self.trouble = None;
            }
            ui.add_space(8.0);
        }
        if !shown.has_key {
            if let Some(problem) = shown.problem {
                theme::problem(ui, problem.words().get());
                ui.add_space(8.0);
            }
            ui.add(Label::new(WHAT.get()).wrap());
            ui.add_space(8.0);
            self.show_new_key(ui, true);
            return;
        }
        let mut on = shown.on;
        if theme::switch(ui, &mut on, SHARE.get(), Some(SHARE_MEANS.get())) {
            let answer = self.pcs.set_on(on);
            self.take(answer);
        }
        ui.add_space(6.0);
        if let Some(problem) = shown.problem {
            self.show_problem(ui, problem);
        }
        if !shown.on {
            return;
        }
        if shown.starting && shown.problem.is_none() {
            theme::hint(ui, Words("กำลังเริ่ม…", "Starting…").get());
        }
        self.show_pcs(ui, &shown);
        let trouble = self.admin.get_or_insert_with(Admin::look).show(ui);
        self.trouble = trouble.or(self.trouble);
        ui.add_space(8.0);
        self.show_key(ui);
        self.show_addresses(ui, &shown.addresses);
        ui.add_space(8.0);
        theme::hint(ui, LIMITS.get());
    }

    fn show_problem(&mut self, ui: &mut egui::Ui, problem: Problem) {
        theme::problem(ui, problem.words().get());
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button(TRY_AGAIN.get()).clicked() {
                self.pcs.retry();
            }
            let may_be = problem == Problem::Port && pcs::has_multi_desk(&self.local);
            if may_be && ui.button(CLOSE_MULTI_DESK.get()).clicked() {
                pcs::close_multi_desk(&self.local);
            }
        });
        ui.add_space(8.0);
    }

    fn show_pcs(&mut self, ui: &mut egui::Ui, shown: &Shown) {
        let mut pressed = None;
        for pc in shown.pcs.iter().filter(|pc| !pc.me) {
            let is_seen = self.watches.contains_key(&pc.id);
            let action = ui.push_id(pc.id.0, |ui| show_pc(ui, pc, is_seen)).inner;
            if let Some(action) = action {
                pressed = Some((pc, action));
            }
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);
        }
        if let Some((pc, action)) = pressed {
            self.act(pc, action, ui.ctx());
        }
        if shown.pcs.len() == 1 {
            ui.label(theme::strong(NOBODY.get()));
            theme::hint(ui, NOBODY_HINT.get());
            ui.add_space(8.0);
        } else if shown.pcs.len() > 1 {
            ui.label(theme::strong(DRAG.get()));
            ui.add_space(4.0);
            if let Some((id, place)) = show_picture(ui, &shown.pcs) {
                self.pcs.put(id, place);
            }
            if let Some(pc) = shown.pcs.iter().find(|pc| pc.apart) {
                let text = say!(
                    "{} อยู่เฉียงกับเครื่องอื่น เมาส์ข้ามไปไม่ได้ ลากให้ตรงแถวหรือตรงคอลัมน์",
                    "{} stands askew, so the pointer cannot get there. Drag it into the same row or column as another PC",
                    pc.name
                );
                theme::hint(ui, &text);
            }
            theme::hint(ui, HOW.get());
            ui.add_space(8.0);
        }
    }

    /// `first` if there is none yet.
    fn show_new_key(&mut self, ui: &mut egui::Ui, first: bool) {
        ui.label(theme::strong(FIRST.get()));
        theme::hint(ui, FIRST_HINT.get());
        let make = if first {
            theme::primary(ui, MAKE.get())
        } else {
            Button::new(MAKE.get())
        };
        if ui.add(make).clicked() {
            let answer = self.pcs.make_key();
            self.has_changed(answer);
        }
        ui.add_space(10.0);
        let label = ui.label(theme::strong(NEXT.get()));
        ui.horizontal_wrapped(|ui| {
            let field = egui::TextEdit::singleline(&mut self.typed_key)
                .hint_text(TYPED.get())
                .char_limit(40)
                .align(egui::Align2::LEFT_CENTER)
                .desired_width(270.0);
            let field = ui.add(field).labelled_by(label.id);
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let is_there = !self.typed_key.trim().is_empty();
            let clicked = ui.add_enabled(is_there, Button::new(USE.get())).clicked();
            if clicked || enter && is_there {
                let answer = self.pcs.use_key(&self.typed_key);
                self.has_changed(answer);
            }
        });
        ui.add_space(8.0);
    }

    fn has_changed(&mut self, answer: Answer) {
        if self.take(answer).is_some() {
            self.typed_key.clear();
            self.shown_key = None;
            self.changing = false;
        }
    }

    fn show_key(&mut self, ui: &mut egui::Ui) {
        ui.label(theme::strong("Key"));
        let is_copied = (self.copied).is_some_and(|at| at.elapsed() < SAYS_COPIED);
        ui.horizontal_wrapped(|ui| {
            ui.label(self.shown_key.as_deref().unwrap_or(HIDDEN));
            ui.add_space(8.0);
            let text = if self.shown_key.is_some() { HIDE } else { SHOW };
            if ui.button(text.get()).clicked() {
                self.shown_key = if self.shown_key.is_some() {
                    None
                } else {
                    let answer = self.pcs.key();
                    self.take(answer)
                };
            }
            let text = if is_copied { COPIED } else { COPY };
            if ui.button(text.get()).clicked() {
                let answer = self.pcs.key();
                if let Some(key) = self.take(answer) {
                    ui.ctx().copy_text(key);
                    self.copied = Some(Instant::now());
                    ui.ctx().request_repaint_after(SAYS_COPIED);
                }
            }
            if ui
                .add(Button::new(CHANGE.get()).selected(self.changing))
                .clicked()
            {
                self.changing = !self.changing;
            }
        });
        theme::hint(ui, KEY_HINT.get());
        if self.changing {
            ui.add_space(6.0);
            if show_message(ui, |ui| theme::problem(ui, CHANGE_MEANS.get())) {
                self.changing = false;
            }
            ui.add_space(6.0);
            self.show_new_key(ui, false);
        }
        ui.add_space(8.0);
    }

    /// PCs on other networks, which have to be called by their name.
    fn show_addresses(&mut self, ui: &mut egui::Ui, addresses: &[String]) {
        let label = ui.label(theme::strong(ADDRESSES.get()));
        let mut removed = None;
        for address in addresses {
            ui.horizontal(|ui| {
                ui.label(address);
                let (place, _) = ui.allocate_exact_size(vec2(32.0, 32.0), egui::Sense::hover());
                let name = say!("ลบ {}", "Remove {}", address);
                if theme::close(ui, place, &name).clicked() {
                    removed = Some(address);
                }
            });
        }
        if let Some(address) = removed {
            let answer = self.pcs.remove_address(address);
            self.take(answer);
        }
        ui.horizontal_wrapped(|ui| {
            let field = egui::TextEdit::singleline(&mut self.typed_address)
                .hint_text(ADDRESS.get())
                .char_limit(253)
                .align(egui::Align2::LEFT_CENTER)
                .desired_width(270.0);
            let field = ui.add(field).labelled_by(label.id);
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let is_there = !self.typed_address.trim().is_empty();
            let clicked = ui.add_enabled(is_there, Button::new(ADD.get())).clicked();
            if clicked || enter && is_there {
                let answer = self.pcs.add_address(&self.typed_address);
                if self.take(answer).is_some() {
                    self.typed_address.clear();
                }
            }
        });
    }
}

// ---- A row ----

/// What there is to say about a PC, the most telling first.
fn state(pc: &Pc) -> Words {
    if pc.there {
        Words("เมาส์อยู่ที่นี่", "The mouse is here")
    } else if pc.guest {
        Words("กำลังควบคุมเครื่องนี้", "Controls this PC")
    } else if pc.me {
        Words("เครื่องนี้", "This PC")
    } else if pc.linked {
        Words("เชื่อมแล้ว", "Connected")
    } else {
        Words("ไม่ได้เชื่อมอยู่", "Not connected")
    }
}

/// Why its screen cannot be seen, and what to do about it.
fn why_not(pc: &Pc) -> Option<String> {
    if !pc.linked {
        return None;
    }
    match pc.lets {
        None => Some(say!(
            "โปรแกรมที่ {} เป็นรุ่นเก่า ติดตั้งหรืออัปเดต Cast ที่นั่นก่อน จึงดูจอได้",
            "The program on {} is older. Install or update Cast there to see its screen",
            pc.name
        )),
        Some(lets) if !lets.see => Some(say!(
            "ยังดูจอไม่ได้ เปิด “ดูจอเครื่องนี้” ให้ {} ใน Cast ที่ {} ก่อน",
            "You cannot see its screen yet. Turn on “See this screen” for {} in Cast on {} first",
            pcs::my_name(),
            pc.name
        )),
        Some(_) => None,
    }
}

/// The name, how it stands, and the button. Returns whether that was pressed.
fn show_line(ui: &mut egui::Ui, pc: &Pc, is_seen: bool) -> bool {
    const BUTTON: egui::Vec2 = vec2(132.0, theme::BUTTON);
    let mut clicked = false;
    ui.horizontal_top(|ui| {
        let top = (BUTTON.y - ui.text_style_height(&TextStyle::Button)).max(0.0) / 2.0;
        ui.spacing_mut().button_padding.y = top;
        theme::stone(
            ui,
            match (is_seen, pc.linked) {
                (true, _) => Stone::Whole,
                (_, true) => Stone::Outline,
                _ => Stone::Half,
            },
        );
        let width = ui.available_width() - BUTTON.x - ui.spacing().item_spacing.x - 1.0;
        show_column(ui, width, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add(Label::new(theme::strong(&pc.name)).truncate());
            let is_live = pc.there || pc.guest;
            // Not as high as a line with a button.
            ui.spacing_mut().interact_size.y = 0.0;
            ui.horizontal(|ui| {
                if is_live {
                    theme::live_dot(ui);
                }
                ui.label(state(pc).get());
            });
        });
        let may = pc.linked && pc.lets.is_some_and(|lets| lets.see);
        let text = if is_seen { SEEING } else { SEE }.get();
        let button = if may && !is_seen {
            theme::primary(ui, text)
        } else {
            Button::new(text)
        };
        let button = ui.add_enabled(may || is_seen, button.min_size(BUTTON));
        belongs_to(ui, &button, &pc.name);
        clicked = button.clicked();
    });
    clicked
}

fn show_pc(ui: &mut egui::Ui, pc: &Pc, is_seen: bool) -> Option<Action> {
    let mut action = show_line(ui, pc, is_seen).then_some(Action::See);
    if let Some(why) = why_not(pc) {
        theme::hint(ui, &why);
    }
    for phone in &pc.phones {
        ui.push_id(&phone.serial, |ui| {
            if let Some(start) = show_phone(ui, phone) {
                action = Some(Action::Tap(phone.serial.clone(), start));
            }
        });
    }
    if !pc.linked {
        let name = say!("ลบ {} ออกจากรายการ", "Remove {} from the list", pc.name);
        if ui.button(name).clicked() {
            action = Some(Action::Forget);
        }
        return action;
    }
    let mut rights = pc.allowed;
    let given: Vec<_> = (RIGHTS.iter())
        .filter(|right| *(right.get)(&mut rights))
        .map(|right| right.short.get())
        .collect();
    let given = if given.is_empty() {
        Words("ไม่มี", "nothing").into()
    } else {
        given.join(", ")
    };
    let title = Words("สิทธิ์บนเครื่องนี้", "What it may do here");
    let header = egui::CollapsingHeader::new(title.get()).id_salt("rights");
    let shown = header.show(ui, |ui| {
        let mut is_changed = false;
        for right in &RIGHTS {
            let below = right.means.map(Words::get);
            is_changed |= theme::switch(ui, (right.get)(&mut rights), right.name.get(), below);
        }
        theme::hint(ui, RIGHTS_HINT.get());
        if is_changed {
            action = Some(Action::Allow(rights));
        }
    });
    belongs_to(ui, &shown.header_response, &pc.name);
    if shown.fully_closed() {
        theme::hint(ui, &say!("ให้ทำได้: {}", "Allowed: {}", given));
    }
    action
}

/// A device that is plugged into that PC. Returns whether to start or to stop there.
fn show_phone(ui: &mut egui::Ui, phone: &Phone) -> Option<bool> {
    const BUTTON: egui::Vec2 = vec2(96.0, theme::BUTTON);
    let mut pressed = None;
    ui.horizontal_top(|ui| {
        let top = (BUTTON.y - ui.text_style_height(&TextStyle::Button)).max(0.0) / 2.0;
        ui.spacing_mut().button_padding.y = top;
        ui.add_space(36.0 + ui.spacing().item_spacing.x);
        let width = ui.available_width() - BUTTON.x - ui.spacing().item_spacing.x - 1.0;
        show_column(ui, width, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add(Label::new(&phone.name).truncate());
            theme::hint(ui, &phone.status);
        });
        let text = if phone.runs { STOP } else { START };
        let button = Button::new(text.get()).min_size(BUTTON);
        let button = ui.add_enabled(phone.ready || phone.runs, button);
        belongs_to(ui, &button, &phone.name);
        if button.clicked() {
            pressed = Some(!phone.runs);
        }
    });
    pressed
}

// ---- How they stand ----

/// The places to show: all that are taken, and room for one more on each side.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Room {
    left: i32,
    top: i32,
    wide: i32,
    high: i32,
}

fn room(pcs: &[Pc]) -> Room {
    let xs = || pcs.iter().map(|pc| i32::from(pc.place.0));
    let ys = || pcs.iter().map(|pc| i32::from(pc.place.1));
    let (left, top) = (xs().min().unwrap_or(0) - 1, ys().min().unwrap_or(0) - 1);
    Room {
        left,
        top,
        wide: xs().max().unwrap_or(0) - left + 2,
        high: ys().max().unwrap_or(0) - top + 2,
    }
}

/// Where something ends that is moved so many places from where it stands, without leaving the picture.
fn landing(from: (i8, i8), by: (f32, f32), room: Room) -> (i8, i8) {
    let within = |from: i8, by: f32, least: i32, count: i32| {
        (i32::from(from) + by.round() as i32).clamp(least, least + count - 1) as i8
    };
    (
        within(from.0, by.0, room.left, room.wide),
        within(from.1, by.1, room.top, room.high),
    )
}

/// The PCs as they stand on the desk. Each is dragged to another place, or moved with the arrow keys.
fn show_picture(ui: &mut egui::Ui, pcs: &[Pc]) -> Option<(Id, (i8, i8))> {
    const GAP: f32 = 6.0;
    let room = room(pcs);
    let width = (ui.available_width() / room.wide as f32).min(150.0);
    let cell = vec2(width, 62.0);
    let size = vec2(cell.x * room.wide as f32, cell.y * room.high as f32);
    let (ground, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let place = |(x, y): (i8, i8)| {
        let (x, y) = (i32::from(x) - room.left, i32::from(y) - room.top);
        let at = ground.min + vec2(cell.x * x as f32, cell.y * y as f32);
        egui::Rect::from_min_size(at, cell).shrink(GAP / 2.0)
    };
    let colours = theme::colours(ui);
    let mut moved = None;
    let mut held = None;
    let mut boxes = Vec::new();
    for pc in pcs {
        let id = ui.scope_id().with(("pc", pc.id.0));
        let response = ui.interact(place(pc.place), id, egui::Sense::click_and_drag());
        let says = say!(
            "{} {} ย้ายด้วยปุ่มลูกศร",
            "{} {}, move it with the arrow keys",
            pc.name,
            state(pc)
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &says));
        let by = id.with("by");
        if response.dragged() {
            let sum = ui
                .data(|data| data.get_temp::<egui::Vec2>(by))
                .unwrap_or_default();
            let sum = sum + response.drag_delta();
            ui.data_mut(|data| data.insert_temp(by, sum));
            held = Some((pc.id, sum));
        } else if response.drag_stopped() {
            let sum = ui
                .data(|data| data.get_temp::<egui::Vec2>(by))
                .unwrap_or_default();
            ui.data_mut(|data| data.remove_temp::<egui::Vec2>(by));
            let to = landing(pc.place, (sum.x / cell.x, sum.y / cell.y), room);
            if to != pc.place {
                moved = Some((pc.id, to));
            }
        }
        if response.has_focus() {
            let filter = egui::EventFilter {
                horizontal_arrows: true,
                vertical_arrows: true,
                ..Default::default()
            };
            ui.memory_mut(|memory| memory.set_focus_lock_filter(id, filter));
            for (key, by) in [
                (egui::Key::ArrowLeft, (-1.0, 0.0)),
                (egui::Key::ArrowRight, (1.0, 0.0)),
                (egui::Key::ArrowUp, (0.0, -1.0)),
                (egui::Key::ArrowDown, (0.0, 1.0)),
            ] {
                if ui.input(|i| i.key_pressed(key)) {
                    let to = landing(pc.place, by, room);
                    if to != pc.place {
                        moved = Some((pc.id, to));
                    }
                }
            }
        }
        boxes.push(response.on_hover_cursor(egui::CursorIcon::Grab));
    }
    let painter = ui.painter();
    let line = egui::Stroke::new(1.0, colours.line);
    let round = egui::CornerRadius::same(9);
    let target = held.and_then(|(id, by)| {
        let pc = pcs.iter().find(|pc| pc.id == id)?;
        Some(landing(pc.place, (by.x / cell.x, by.y / cell.y), room))
    });
    for x in room.left..room.left + room.wide {
        for y in room.top..room.top + room.high {
            let spot = (x as i8, y as i8);
            let is_target = target == Some(spot);
            let line = if is_target {
                egui::Stroke::new(2.0, colours.accent)
            } else {
                line
            };
            painter.rect_stroke(place(spot), round, line, egui::StrokeKind::Inside);
        }
    }
    let has_mouse = |pc: &Pc| {
        if pcs.iter().any(|other| other.there) {
            pc.there
        } else {
            pc.me
        }
    };
    // The one that is held comes last, over the others.
    let mut order: Vec<_> = pcs.iter().zip(&boxes).collect();
    order.sort_by_key(|(pc, _)| held.is_some_and(|(id, _)| id == pc.id));
    for (pc, response) in order {
        let by = held
            .filter(|(id, _)| *id == pc.id)
            .map_or(egui::Vec2::ZERO, |(_, by)| by);
        let rect = place(pc.place).translate(by);
        let (fill, ink) = if has_mouse(pc) {
            (colours.accent, colours.accent_ink)
        } else if pc.linked {
            (colours.field, colours.ink)
        } else {
            (colours.sky, colours.ink_2)
        };
        painter.rect_filled(rect, round, fill);
        painter.rect_stroke(rect, round, line, egui::StrokeKind::Inside);
        let text = |text: &str, family, size, at: f32| {
            let font = egui::FontId::new(size, family);
            let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, ink);
            job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 12.0);
            let laid = painter.layout_job(job);
            let middle = rect.center() + vec2(-laid.size().x / 2.0, at - laid.size().y / 2.0);
            painter.galley(middle, laid, ink);
        };
        text(&pc.name, theme::strong_family(), 14.0, -9.0);
        text(state(pc).get(), egui::FontFamily::Proportional, 12.0, 10.0);
        if response.hovered() && pc.name.chars().count() > 14 {
            response.clone().on_hover_text(&pc.name);
        }
    }
    ui.add_space(4.0);
    moved
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pc(n: u8, place: (i8, i8)) -> Pc {
        Pc {
            id: Id([n; 16]),
            name: format!("PC-{n}"),
            place,
            me: n == 1,
            linked: true,
            apart: false,
            there: false,
            guest: false,
            allowed: Rights::default(),
            lets: Some(Rights::default()),
            phones: Vec::new(),
        }
    }

    #[test]
    fn there_is_room_for_one_more_on_each_side() {
        let pcs = [pc(1, (0, 0)), pc(2, (1, -1))];
        let room = room(&pcs);
        let all = Room {
            left: -1,
            top: -2,
            wide: 4,
            high: 4,
        };
        assert_eq!(room, all);
        assert_eq!(landing((0, 0), (0.6, -0.4), room), (1, 0));
        // It stays in the picture.
        assert_eq!(landing((1, -1), (9.0, -9.0), room), (2, -2));
        assert_eq!(landing((0, 0), (f32::NAN, 0.0), room), (0, 0));
    }

    #[test]
    fn says_what_keeps_its_screen_from_being_seen() {
        let mut other = pc(2, (1, 0));
        assert!(why_not(&other).unwrap().contains("ดูจอเครื่องนี้"));
        other.lets = None;
        assert!(why_not(&other).unwrap().contains("รุ่นเก่า"));
        let see = Rights {
            see: true,
            ..Rights::NONE
        };
        other.lets = Some(see);
        assert_eq!(why_not(&other), None);
        other.linked = false;
        other.lets = None;
        assert_eq!(why_not(&other), None);
    }

    /// Runs `add` in a window of that width, once for each list of events.
    fn frames(width: f32, events: Vec<Vec<egui::Event>>, mut add: impl FnMut(&mut egui::Ui)) {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        for events in events {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(width, 600.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                add(ui);
                assert!(ui.min_rect().right() <= width + 0.5, "{:?}", ui.min_rect());
            });
            // egui wants to be told that nothing is drawn.
            output.textures_delta.clear();
        }
    }

    #[test]
    fn everything_fits_a_narrow_window() {
        let mut other = pc(2, (1, 0));
        other.name = "คอมห้องนั่งเล่นที่ชื่อยาวมากจนไม่น่าจะพอดีบรรทัดเดียวได้เลย".into();
        other.phones.push(Phone {
            serial: "S".into(),
            name: "OPPO ที่ชื่อยาวมากจนไม่น่าจะพอดีบรรทัดเดียว".into(),
            status: "พร้อม".into(),
            runs: false,
            ready: true,
        });
        let pcs = [pc(1, (0, 0)), other];
        frames(330.0, vec![vec![]; 3], |ui| {
            show_pc(ui, &pcs[1], false);
            show_picture(ui, &pcs);
        });
    }

    #[test]
    fn a_pc_is_moved_with_the_arrow_keys() {
        let pcs = [pc(1, (0, 0)), pc(2, (1, 0))];
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        let mut moved = Vec::new();
        let events = vec![
            vec![],
            vec![key(egui::Key::Tab)],
            vec![],
            vec![key(egui::Key::Tab)],
            vec![],
            vec![key(egui::Key::ArrowDown)],
            vec![],
        ];
        frames(600.0, events, |ui| moved.extend(show_picture(ui, &pcs)));
        assert_eq!(moved, [(Id([2; 16]), (1, 1))]);
    }

    #[test]
    fn a_pc_is_dragged_to_another_place() {
        let pcs = [pc(1, (0, 0)), pc(2, (1, 0))];
        let at = |x: f32, y: f32| egui::pos2(x, y);
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        // The cells are 150 wide and 62 high, and the second PC is in the third one.
        let (from, to) = (at(380.0, 95.0), at(80.0, 95.0));
        let mut moved = Vec::new();
        let events = vec![
            vec![],
            vec![egui::Event::PointerMoved(from)],
            vec![press(from, true)],
            vec![egui::Event::PointerMoved(at(200.0, 95.0))],
            vec![egui::Event::PointerMoved(to)],
            vec![press(to, false)],
            vec![],
        ];
        frames(700.0, events, |ui| moved.extend(show_picture(ui, &pcs)));
        assert_eq!(moved, [(Id([2; 16]), (-1, 0))]);
    }
}
