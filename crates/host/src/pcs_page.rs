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
use eframe::egui::{self, vec2};
use windows::Win32::Foundation::HWND;

use crate::admin;
use crate::devices_page::{START, STOP};
use crate::guests::{Guests, Screens};
use crate::kept::Kept;
use crate::parts::{self, Button, Rows, Sign, Tone};
use crate::pcs::{self, Answer, Event, Pc, Pcs, Problem, Shown};
use crate::settings_page::STARTUP;
use crate::theme::{self, CONTROL, FIELD, Text};
use crate::ui::{DISMISS, find_window};

const SEE: Words = Words("ดูจอ", "See the screen");
const SEEING: Words = Words("ดูอยู่", "Seeing it");
const SHARE: Words = Words("เชื่อมกับคอมเครื่องอื่น", "Connect to other PCs");
const SHARE_MEANS: Words = Words(
    "ดูจอกัน ใช้เมาส์และคีย์บอร์ดร่วมกัน ให้ AI Workspace ใช้โปรเจกต์ข้ามเครื่อง และสั่งอีกเครื่องจากแผง Deck ได้",
    "See each other's screens, share the mouse and keyboard, let AI Workspace use projects across them, and use them from a Deck panel",
);
const TOGETHER: Words = Words("ใช้คอมหลายเครื่องด้วยกัน", "Use several PCs together");
const WHAT: Words = Words(
    "ติดตั้ง Cast ในคอมทุกเครื่องแล้วใส่ Key เดียวกัน เครื่องที่ Key ตรงกันจะเชื่อมกันเอง แล้วดูจอหรือใช้เมาส์และคีย์บอร์ดข้ามเครื่องได้",
    "Install Cast on every PC and enter the same Key. Those with that Key connect by themselves. Then you can see their screens and use one mouse and keyboard for all",
);
const FIRST: Words = Words("นี่เป็นเครื่องแรก", "This is the first PC");
const FIRST_HINT: Words = Words(
    "สร้าง Key แล้วนำไปใส่ในเครื่องอื่น",
    "Make a Key, then enter it on the others",
);
const AGAIN: Words = Words("เปลี่ยนเป็น Key ใหม่", "Change to a new Key");
const AGAIN_HINT: Words = Words(
    "สร้างที่นี่ แล้วนำไปใส่ในเครื่องอื่น",
    "Make it here, then enter it on the others",
);
const MAKE: Words = Words("สร้าง Key ใหม่", "Make a new Key");
const NEXT: Words = Words("มี Key จากเครื่องอื่นแล้ว", "Another PC has a Key");
const NEXT_HINT: Words = Words(
    "กดคัดลอกที่เครื่องนั้น แล้ววางที่นี่",
    "Press Copy there, then paste it here",
);
const TYPED: Words = Words("Key จากอีกเครื่อง", "Paste its Key");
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
const PLACES: Words = Words("ตำแหน่งจอ", "Where the screens stand");
const DRAG: Words = Words(
    "ลากให้ตรงกับที่จอตั้งอยู่จริง แล้วเลื่อนเมาส์ให้ทะลุขอบจอไปทางเครื่องนั้นได้ กลับมาเครื่องนี้ได้ทุกเมื่อด้วย Ctrl + Alt + Esc",
    "Drag them to where the screens really stand. Then push the pointer through the edge of the screen towards that PC. Ctrl + Alt + Esc brings it back at any time",
);
const NOBODY: Words = Words("ยังไม่เจอเครื่องอื่น", "No other PC found yet");
const NOBODY_HINT: Words = Words(
    "เปิด Cast ในอีกเครื่องแล้วใส่ Key เดียวกัน ถ้า Windows ถามเรื่องไฟร์วอลล์ให้กดอนุญาต ถ้ายังไม่เจอกัน เพิ่มชื่อหรือ IP ของเครื่องนั้นด้านล่าง",
    "Open Cast on the other PC and enter the same Key. If Windows asks about the firewall, allow it. If they still do not find each other, add its name or IP below",
);
const ADDRESSES: Words = Words("เครื่องที่ไม่เจอเอง", "PCs that are not found by themselves");
const ADDRESSES_HINT: Words = Words(
    "เช่น เครื่องที่ต่อผ่าน Tailscale, VPN หรือ Wi-Fi ที่กันไม่ให้เครื่องเห็นกัน",
    "Such as over Tailscale, a VPN, or Wi-Fi that keeps PCs from seeing each other",
);
const ADDRESS: Words = Words("ชื่อเครื่องหรือ IP", "Name or IP of the PC");
const ADD: Words = Words("เพิ่ม", "Add");
const WORK: Words = Words("การทำงาน", "How it runs");
const STARTUP_MEANS: Words = Words(
    "คอมเครื่องอื่นจึงเชื่อมมาได้เสมอเมื่อเครื่องนี้เปิดอยู่",
    "So that other PCs can connect whenever this one is on",
);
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

const RIGHTS: [Right; 5] = [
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
    Right {
        name: Words("ใช้เครื่องนี้ผ่านแผง Deck", "Use this PC from a Deck panel"),
        short: Words("แผง Deck", "Deck panel"),
        means: Some(Words(
            "กดปุ่มและดูข้อมูลที่แผงของเครื่องนี้มี ถ้าจะให้ดูวิดีโอ เปิด “ดูจอเครื่องนี้” ด้วย",
            "Press and see what this PC has on its panel. For video, also turn on “See this screen”",
        )),
        get: |rights| &mut rights.deck,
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

    /// Takes what Windows has answered. Returns what went wrong.
    fn watch(&mut self) -> Option<Words> {
        let answer = self.asking.as_ref()?.try_recv().ok()?;
        *self = Admin::look();
        match answer {
            Ok(()) if self.on && !self.now => _ = admin::open_again(),
            Ok(()) => {}
            Err(admin::Problem::Declined) => return Some(ADMIN_DECLINED),
            Err(admin::Problem::Failed) => return Some(ADMIN_FAILED),
        }
        None
    }

    fn set(&mut self, on: bool, ctx: &egui::Context) {
        let (sender, asking) = channel();
        let ctx = ctx.clone();
        let owner = find_window().map(|window| window.0 as isize);
        std::thread::spawn(move || {
            _ = sender.send(admin::set(on, owner.map(|window| HWND(window as *mut _))));
            ctx.request_repaint();
        });
        self.asking = Some(asking);
    }

    /// What is still to come of it.
    fn hint(&self) -> Option<Words> {
        match (self.on, self.now) {
            _ if self.asking.is_some() => Some(ADMIN_ASKS),
            (true, false) => Some(ADMIN_NEEDS),
            (false, true) => Some(ADMIN_LATER),
            _ => None,
        }
    }

    /// Returns what the user has switched it to.
    fn show(&self, ui: &mut egui::Ui) -> Option<bool> {
        if !self.can {
            theme::text(ui, Text::Hint, ADMIN_NOT.get());
            return None;
        }
        let mut on = self.on;
        let is_free = self.asking.is_none();
        let changed = ui.add_enabled_ui(is_free, |ui| {
            parts::switch(ui, &mut on, ADMIN.get(), Some(ADMIN_MEANS.get()))
        });
        if let Some(hint) = self.hint() {
            let tone = if is_free { Tone::Warns } else { Tone::Busy };
            parts::status(ui, tone, hint.get(), &[], "");
        }
        changed.inner.then_some(on)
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
    page: Page,
}

/// What the page itself remembers.
#[derive(Default)]
struct Page {
    trouble: Option<Words>,
    typed_key: String,
    typed_address: String,
    shown_key: Option<String>,
    copied: Option<Instant>,
    changing: bool,
    /// Once the page was shown.
    admin: Option<Admin>,
}

/// What the user can press on the page.
enum Press {
    Pc(Id, Action),
    Put(Id, (i8, i8)),
    SetOn(bool),
    Retry,
    CloseMultiDesk,
    MakeKey,
    UseKey,
    ShowKey,
    CopyKey,
    AddAddress,
    RemoveAddress(String),
    Admin(bool),
    Startup(bool),
}

/// What the user can press on a PC.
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
            page: Page::default(),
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
                self.page.trouble = None;
                Some(value)
            }
            Err(problem) => {
                self.page.trouble = Some(problem.words());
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
                self.page.trouble = Some(NO_WINDOW);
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
        if show_lookers(ui, &text) {
            self.guests.stop_all();
            ui.ctx().request_repaint();
        }
        ui.add_space(14.0);
    }

    fn seen(&self) -> Vec<Id> {
        self.watches.keys().copied().collect()
    }

    /// In the card beside the clock: only those that are connected, and what is done most.
    pub fn show_card(&mut self, ui: &mut egui::Ui) {
        let shown = self.pcs.shown();
        if let Some(pc) = show_linked(ui, &shown.pcs, &self.seen()) {
            self.see(pc, ui.ctx());
        }
    }

    /// The whole page. Returns whether Windows is to open Cast, if that was changed.
    pub fn show(&mut self, ui: &mut egui::Ui, starts_itself: bool) -> Option<bool> {
        let shown = self.pcs.shown();
        let may_be = shown.problem == Some(Problem::Port) && pcs::has_multi_desk(&self.local);
        let pressed = (self.page).show(ui, &shown, &self.seen(), may_be, starts_itself)?;
        let ctx = ui.ctx();
        match pressed {
            Press::Pc(id, action) => {
                if let Some(pc) = shown.pcs.iter().find(|pc| pc.id == id) {
                    self.act(pc, action, ctx);
                }
            }
            Press::Put(id, place) => self.pcs.put(id, place),
            Press::SetOn(on) => {
                let answer = self.pcs.set_on(on);
                self.take(answer);
            }
            Press::Retry => self.pcs.retry(),
            Press::CloseMultiDesk => pcs::close_multi_desk(&self.local),
            Press::MakeKey => {
                let answer = self.pcs.make_key();
                self.has_changed(answer);
            }
            Press::UseKey => {
                let answer = self.pcs.use_key(&self.page.typed_key);
                self.has_changed(answer);
            }
            Press::ShowKey => {
                let answer = self.pcs.key();
                self.page.shown_key = self.take(answer);
            }
            Press::CopyKey => {
                let answer = self.pcs.key();
                if let Some(key) = self.take(answer) {
                    ctx.copy_text(key);
                    self.page.copied = Some(Instant::now());
                    ctx.request_repaint_after(SAYS_COPIED);
                }
            }
            Press::AddAddress => {
                let answer = self.pcs.add_address(&self.page.typed_address);
                if self.take(answer).is_some() {
                    self.page.typed_address.clear();
                }
            }
            Press::RemoveAddress(address) => {
                let answer = self.pcs.remove_address(&address);
                self.take(answer);
            }
            Press::Admin(on) => {
                let admin = self.page.admin.get_or_insert_with(Admin::look);
                admin.set(on, ctx);
            }
            Press::Startup(on) => return Some(on),
        }
        None
    }

    fn has_changed(&mut self, answer: Answer) {
        if self.take(answer).is_some() {
            self.page.typed_key.clear();
            self.page.shown_key = None;
            self.page.changing = false;
        }
    }
}

// ---- The page ----

/// Returns whether whoever looks at this PC is to stop.
fn show_lookers(ui: &mut egui::Ui, text: &str) -> bool {
    let button = Button::new(STOP.get()).wide(BUTTON_WIDTH);
    let button = parts::offer(ui, Tone::Live, text, None, button);
    parts::belongs_to(ui, &button, text);
    button.clicked()
}

fn my_name(pcs: &[Pc]) -> &str {
    let me = pcs.iter().find(|pc| pc.me);
    me.map_or("", |me| &me.name)
}

/// Those that are connected, each in a line. Returns the one whose screen is to be seen.
fn show_linked<'a>(ui: &mut egui::Ui, pcs: &'a [Pc], seen: &[Id]) -> Option<&'a Pc> {
    let near: Vec<&Pc> = pcs.iter().filter(|pc| pc.linked && !pc.me).collect();
    if near.is_empty() {
        return None;
    }
    ui.add_space(parts::BETWEEN);
    let mut pressed = None;
    parts::group(ui, |rows| {
        for pc in near {
            let look = Look {
                is_seen: seen.contains(&pc.id),
                is_only: false,
                my_name: my_name(pcs),
            };
            let line = rows.add(|ui| ui.push_id(pc.id.0, |ui| show_line(ui, pc, look)));
            if line.inner {
                pressed = Some(pc);
            }
        }
    });
    pressed
}

/// How things are, in one line, and more about it.
fn headline(shown: &Shown) -> (String, Option<Words>) {
    let mut linked = shown.pcs.iter().filter(|pc| pc.linked && !pc.me);
    if !shown.has_key {
        return (TOGETHER.into(), Some(WHAT));
    }
    if !shown.on {
        let text = Words("ยังไม่ได้เชื่อมกับคอมเครื่องอื่น", "Not connected to other PCs");
        return (text.into(), None);
    }
    if shown.problem.is_some() {
        return (Words("ยังเชื่อมไม่ได้", "Cannot connect yet").into(), None);
    }
    let text = match (linked.next(), linked.count()) {
        (Some(pc), 0) => say!("เชื่อมกับ {} อยู่", "Connected to {}", pc.name),
        (Some(_), others) => say!("เชื่อมอยู่ {} เครื่อง", "Connected to {} PCs", others + 1),
        (None, _) if shown.starting => Words("กำลังเริ่ม…", "Starting…").into(),
        (None, _) => NOBODY.into(),
    };
    (text, None)
}

impl Page {
    /// `seen` are the PCs whose screens are open. `may_be` is whether Multi-Desk could be what is in the way.
    fn show(
        &mut self,
        ui: &mut egui::Ui,
        shown: &Shown,
        seen: &[Id],
        may_be: bool,
        starts_itself: bool,
    ) -> Option<Press> {
        let mut pressed = None;
        let (title, below) = headline(shown);
        parts::head(ui, &title, below.map(Words::get), None);
        if let Some(trouble) = self.trouble {
            let says = |ui: &mut egui::Ui| _ = theme::text(ui, Text::Body, trouble.get());
            if parts::note(ui, Tone::Danger, Some(DISMISS.get()), says) {
                self.trouble = None;
            }
            ui.add_space(6.0);
        }
        if let Some(problem) = shown.problem {
            pressed = show_problem(ui, problem, may_be, shown.has_key).or(pressed);
            ui.add_space(6.0);
        }
        if !shown.has_key {
            return self.show_new_key(ui, true).or(pressed);
        }
        parts::group(ui, |rows| {
            rows.add(|ui| {
                let mut on = shown.on;
                if parts::switch(ui, &mut on, SHARE.get(), Some(SHARE_MEANS.get())) {
                    pressed = Some(Press::SetOn(on));
                }
            });
        });
        if !shown.on {
            return pressed;
        }
        ui.add_space(parts::BETWEEN);
        pressed = show_pcs(ui, shown, seen).or(pressed);
        parts::section(ui, Words("Key", "Key"), Some(KEY_HINT));
        parts::group(ui, |rows| {
            pressed = self.show_key(rows).or(pressed.take());
            pressed = self
                .show_addresses(rows, &shown.addresses)
                .or(pressed.take());
        });
        parts::section(ui, WORK, None);
        parts::group(ui, |rows| {
            let admin = self.admin.get_or_insert_with(Admin::look);
            self.trouble = admin.watch().or(self.trouble);
            if let Some(on) = rows.add(|ui| admin.show(ui)) {
                pressed = Some(Press::Admin(on));
            }
            rows.add(|ui| {
                let mut on = starts_itself;
                if parts::switch(ui, &mut on, STARTUP.get(), Some(STARTUP_MEANS.get())) {
                    pressed = Some(Press::Startup(on));
                }
            });
        });
        ui.add_space(4.0);
        theme::text(ui, Text::Hint, LIMITS.get());
        pressed
    }

    /// The two ways to a Key. `first` if there is none yet.
    fn show_new_key(&mut self, ui: &mut egui::Ui, first: bool) -> Option<Press> {
        let (title, hint, make) = if first {
            (FIRST, FIRST_HINT, Button::primary(MAKE.get()))
        } else {
            (AGAIN, AGAIN_HINT, Button::new(MAKE.get()))
        };
        let make = |ui: &mut egui::Ui| {
            theme::text(ui, Text::Name, title.get());
            theme::text(ui, Text::Hint, hint.get());
            ui.add_space(4.0);
            ui.add(make.tall(FIELD)).clicked().then_some(Press::MakeKey)
        };
        let typed = &mut self.typed_key;
        let take = |ui: &mut egui::Ui| {
            theme::text(ui, Text::Name, NEXT.get());
            theme::text(ui, Text::Hint, NEXT_HINT.get());
            ui.add_space(4.0);
            show_field(ui, typed, TYPED, USE, 40).then_some(Press::UseKey)
        };
        let (made, used) = parts::pair(ui, (520.0, first), make, take);
        made.or(used)
    }

    fn show_key(&mut self, rows: &mut Rows) -> Option<Press> {
        let mut pressed = None;
        let is_copied = (self.copied).is_some_and(|at| at.elapsed() < SAYS_COPIED);
        rows.add(|ui| {
            let copy = if is_copied { COPIED } else { COPY };
            let show = if self.shown_key.is_some() { HIDE } else { SHOW };
            let buttons = [show, copy, CHANGE];
            let widths = buttons.map(|name| theme::width_of(ui, Text::Label, name.get()) + 26.0);
            let width = widths.iter().sum::<f32>() + 16.0;
            let key = self.shown_key.clone().unwrap_or_else(|| HIDDEN.into());
            let says = |ui: &mut egui::Ui| {
                ui.add_space(parts::above_line(ui, Text::Name));
                theme::text(ui, Text::Name, &key);
            };
            parts::beside(ui, (width, 250.0), says, |ui| {
                // The first one is on the left, also where the row begins at the right.
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let is_pressed = ui.add(Button::new(show.get())).clicked();
                    if is_pressed && self.shown_key.take().is_none() {
                        pressed = Some(Press::ShowKey);
                    }
                    if ui.add(Button::new(copy.get())).clicked() {
                        pressed = Some(Press::CopyKey);
                    }
                    let change = Button::new(CHANGE.get()).chosen(self.changing);
                    if ui.add(change).clicked() {
                        self.changing = !self.changing;
                    }
                });
            });
        });
        if self.changing {
            rows.add(|ui| {
                ui.add_space(4.0);
                let says = |ui: &mut egui::Ui| {
                    theme::text(ui, Text::Body, CHANGE_MEANS.get());
                };
                if parts::note(ui, Tone::Warns, Some(DISMISS.get()), says) {
                    self.changing = false;
                }
                ui.add_space(4.0);
                pressed = self.show_new_key(ui, false).or(pressed.take());
                ui.add_space(4.0);
            });
        }
        pressed
    }

    /// PCs on other networks, which have to be called by their name.
    fn show_addresses(&mut self, rows: &mut Rows, addresses: &[String]) -> Option<Press> {
        let mut pressed = None;
        rows.add(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add_space(2.0);
            theme::text(ui, Text::Label, ADDRESSES.get());
            theme::text(ui, Text::Hint, ADDRESSES_HINT.get());
            ui.add_space(4.0);
            for address in addresses {
                let name = say!("ลบ {}", "Remove {}", address);
                let is_removed = parts::beside(
                    ui,
                    (theme::BUTTON, 60.0),
                    |ui| {
                        ui.add_space(parts::above_line(ui, Text::Body));
                        theme::text(ui, Text::Body, address);
                    },
                    |ui| ui.add(Button::sign(Sign::Close, &name)).clicked(),
                );
                if is_removed {
                    pressed = Some(Press::RemoveAddress(address.clone()));
                }
            }
            if show_field(ui, &mut self.typed_address, ADDRESS, ADD, 253) {
                pressed = Some(Press::AddAddress);
            }
            ui.add_space(4.0);
        });
        pressed
    }
}

/// Something to type in, with the button that takes it. Returns whether it is to be taken.
fn show_field(
    ui: &mut egui::Ui,
    typed: &mut String,
    hint: Words,
    button: Words,
    most: usize,
) -> bool {
    let width = theme::width_of(ui, Text::Label, button.get()) + 26.0;
    let mut is_entered = false;
    let is_there = !typed.trim().is_empty();
    let most_wide = ui.available_width().min(460.0);
    let is_clicked = parts::column(ui, most_wide, |ui| {
        let field = |ui: &mut egui::Ui| {
            let field = parts::field(ui, typed, hint.get(), most);
            field
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, hint.get()));
            is_entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        };
        parts::beside(ui, (width, 130.0), field, |ui| {
            let button = Button::new(button.get()).tall(FIELD);
            ui.add_enabled(is_there, button).clicked()
        })
    });
    is_there && (is_clicked || is_entered)
}

/// Why nothing connects, and what can be done about that.
fn show_problem(ui: &mut egui::Ui, problem: Problem, may_be: bool, has_key: bool) -> Option<Press> {
    let mut pressed = None;
    parts::note(ui, Tone::Danger, None, |ui| {
        theme::text(ui, Text::Body, problem.words().get());
        if !has_key {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.add(Button::new(TRY_AGAIN.get())).clicked() {
                pressed = Some(Press::Retry);
            }
            if may_be && ui.add(Button::new(CLOSE_MULTI_DESK.get())).clicked() {
                pressed = Some(Press::CloseMultiDesk);
            }
        });
    });
    pressed
}

fn show_pcs(ui: &mut egui::Ui, shown: &Shown, seen: &[Id]) -> Option<Press> {
    let mut pressed = None;
    let is_only = shown.pcs.iter().filter(|pc| pc.linked && !pc.me).count() == 1;
    for pc in shown.pcs.iter().filter(|pc| !pc.me) {
        let look = Look {
            is_seen: seen.contains(&pc.id),
            is_only,
            my_name: my_name(&shown.pcs),
        };
        let action = ui.push_id(pc.id.0, |ui| show_pc(ui, pc, look));
        if let Some(action) = action.inner {
            pressed = Some(Press::Pc(pc.id, action));
        }
        ui.add_space(parts::BETWEEN);
    }
    if shown.pcs.len() == 1 && shown.problem.is_none() {
        parts::card(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                parts::tile(ui, Sign::Screen, false);
                parts::column(ui, ui.available_width(), |ui| {
                    theme::text(ui, Text::Body, NOBODY_HINT.get());
                });
            });
        });
    } else if shown.pcs.len() > 1 {
        parts::section(ui, PLACES, Some(DRAG));
        if let Some((id, place)) = show_picture(ui, &shown.pcs) {
            pressed = Some(Press::Put(id, place));
        }
        if let Some(pc) = shown.pcs.iter().find(|pc| pc.apart) {
            let text = say!(
                "{} อยู่เฉียงกับเครื่องอื่น เมาส์ข้ามไปไม่ได้ ลากให้ตรงแถวหรือตรงคอลัมน์",
                "{} stands askew, so the pointer cannot get there. Drag it into the same row or column as another PC",
                pc.name
            );
            parts::status(ui, Tone::Warns, &text, &[], "");
        }
    }
    pressed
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
fn why_not(pc: &Pc, my_name: &str) -> Option<String> {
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
            my_name,
            pc.name
        )),
        Some(_) => None,
    }
}

/// How a PC is shown.
#[derive(Clone, Copy)]
struct Look<'a> {
    /// Its screen is open.
    is_seen: bool,
    /// There is no other, so to see its screen is what the user will do next.
    is_only: bool,
    my_name: &'a str,
}

/// The name, how it stands, and the button to see its screen. Returns whether that was pressed.
fn show_line(ui: &mut egui::Ui, pc: &Pc, look: Look) -> bool {
    let is_seen = look.is_seen;
    if !pc.linked && !is_seen {
        show_state(ui, pc);
        return false;
    }
    let may = pc.lets.is_some_and(|lets| lets.see);
    let name = if is_seen { SEEING } else { SEE }.get();
    let width = (theme::width_of(ui, Text::Label, name) + 26.0).max(BUTTON_WIDTH);
    let button = match (may && !is_seen, look.is_only) {
        (true, true) => Button::primary(name),
        (true, false) => Button::soft(name),
        _ => Button::new(name),
    };
    let says = |ui: &mut egui::Ui| show_state(ui, pc);
    let is_pressed = parts::beside(ui, (width, 170.0), says, |ui| {
        let button = ui.add_enabled(may || is_seen, button.wide(width));
        parts::belongs_to(ui, &button, &pc.name);
        button.clicked()
    });
    if let Some(why) = why_not(pc, look.my_name) {
        ui.add_space(2.0);
        parts::status(ui, Tone::Warns, &why, &[], "");
    }
    is_pressed
}

fn show_state(ui: &mut egui::Ui, pc: &Pc) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        parts::tile(ui, Sign::Screen, pc.linked);
        parts::column(ui, ui.available_width(), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            theme::text(ui, Text::Name, &pc.name);
            let is_live = pc.there || pc.guest;
            let tone = if is_live { Tone::Live } else { Tone::Quiet };
            parts::status(ui, tone, state(pc).get(), &[], "");
        });
    });
}

fn show_pc(ui: &mut egui::Ui, pc: &Pc, look: Look) -> Option<Action> {
    let mut action = None;
    parts::group(ui, |rows| {
        if !pc.linked {
            let name = Words("ลบออกจากรายการ", "Remove from the list").get();
            let is_removed = rows.add(|ui| {
                let width = theme::width_of(ui, Text::Label, name) + 26.0;
                let says = |ui: &mut egui::Ui| show_state(ui, pc);
                parts::beside(ui, (width, 170.0), says, |ui| {
                    let button = ui.add(Button::new(name));
                    parts::belongs_to(ui, &button, &pc.name);
                    button.clicked()
                })
            });
            if is_removed {
                action = Some(Action::Forget);
            }
            return;
        }
        if rows.add(|ui| show_line(ui, pc, look)) {
            action = Some(Action::See);
        }
        for phone in &pc.phones {
            let shown = rows.add(|ui| ui.push_id(&phone.serial, |ui| show_phone(ui, phone)));
            if let Some(start) = shown.inner {
                action = Some(Action::Tap(phone.serial.clone(), start));
            }
        }
        if let Some(rights) = rows.add(|ui| show_rights(ui, pc)) {
            action = Some(Action::Allow(rights));
        }
    });
    action
}

/// What that PC may do here. Returns that, if it was changed.
fn show_rights(ui: &mut egui::Ui, pc: &Pc) -> Option<Rights> {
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
    let given = say!("ให้ทำได้: {}", "Allowed: {}", given);
    let mut is_changed = false;
    parts::fold(ui, title.get(), &pc.name, Some(&given), |ui| {
        for right in &RIGHTS {
            let below = right.means.map(Words::get);
            is_changed |= parts::switch(ui, (right.get)(&mut rights), right.name.get(), below);
        }
        theme::text(ui, Text::Hint, RIGHTS_HINT.get());
    });
    is_changed.then_some(rights)
}

const BUTTON_WIDTH: f32 = 96.0;

/// A device that is plugged into that PC. Returns whether to start or to stop there.
fn show_phone(ui: &mut egui::Ui, phone: &Phone) -> Option<bool> {
    let says = |ui: &mut egui::Ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            parts::tile(ui, Sign::Phone, phone.runs);
            parts::column(ui, ui.available_width(), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                theme::text(ui, Text::Label, &phone.name);
                theme::text(ui, Text::Hint, &phone.status);
            });
        });
    };
    parts::beside(ui, (BUTTON_WIDTH, 170.0), says, |ui| {
        let text = if phone.runs { STOP } else { START };
        let button = Button::new(text.get()).wide(BUTTON_WIDTH);
        let button = ui.add_enabled(phone.ready || phone.runs, button);
        parts::belongs_to(ui, &button, &phone.name);
        button.clicked().then_some(!phone.runs)
    })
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

/// The desk, where each PC has a place in a row and a column.
struct Desk {
    room: Room,
    ground: egui::Rect,
    cell: egui::Vec2,
    /// How much is seen of the free places all around, which are only there to be dragged to.
    around: egui::Vec2,
}

impl Desk {
    /// Around the places.
    const EDGE: f32 = 8.0;

    fn new(ui: &mut egui::Ui, room: Room) -> (Desk, egui::Rect) {
        const WIDEST: f32 = 150.0;
        let width = ui.available_width();
        let within = width - 2.0 * Desk::EDGE;
        let columns = |around: f32| room.wide as f32 - 2.0 + 2.0 * around;
        // In a narrow window the PCs need the room more than what is around them.
        let beside = if within / columns(1.0) < 100.0 {
            0.35
        } else {
            1.0
        };
        let around = vec2(beside, 0.5);
        let cell = vec2((within / columns(beside)).min(WIDEST), 62.0);
        let rows = room.high as f32 - 2.0 + 2.0 * around.y;
        let size = vec2(width, cell.y * rows + 2.0 * Desk::EDGE);
        let (all, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let size = vec2(cell.x * columns(beside), cell.y * rows);
        let ground = egui::Rect::from_center_size(all.center(), size);
        let desk = Desk {
            room,
            ground,
            cell,
            around,
        };
        (desk, all)
    }

    fn place(&self, (x, y): (i8, i8)) -> egui::Rect {
        const GAP: f32 = 6.0;
        let (x, y) = (i32::from(x) - self.room.left, i32::from(y) - self.room.top);
        let hidden = egui::Vec2::splat(1.0) - self.around;
        let at = (vec2(x as f32, y as f32) - hidden) * self.cell;
        egui::Rect::from_min_size(self.ground.min + at, self.cell).shrink(GAP / 2.0)
    }

    /// Where a PC ends that was moved so far.
    fn landing(&self, pc: &Pc, by: egui::Vec2) -> (i8, i8) {
        let by = by / self.cell;
        landing(pc.place, (by.x, by.y), self.room)
    }
}

/// The PCs as they stand on the desk. Each is dragged to another place, or moved with the arrow keys.
fn show_picture(ui: &mut egui::Ui, pcs: &[Pc]) -> Option<(Id, (i8, i8))> {
    let (desk, all) = Desk::new(ui, room(pcs));
    let colours = theme::colours(ui);
    let mut moved = None;
    let mut held = None;
    let mut boxes = Vec::new();
    for pc in pcs {
        let id = ui.scope_id().with(("pc", pc.id.0));
        let response = ui.interact(desk.place(pc.place), id, egui::Sense::click_and_drag());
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
            let to = desk.landing(pc, sum);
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
                    let to = landing(pc.place, by, desk.room);
                    if to != pc.place {
                        moved = Some((pc.id, to));
                    }
                }
            }
        }
        boxes.push(response.on_hover_cursor(egui::CursorIcon::Grab));
    }
    let is_near = |response: &egui::Response| response.hovered() || response.has_focus();
    let is_moving = held.is_some() || boxes.iter().any(is_near);
    let shown = parts::turn(ui, ui.scope_id().with("places"), is_moving, theme::CALM);
    let inside = egui::StrokeKind::Inside;
    let edge = parts::edge_of(colours);
    (ui.painter()).rect(all, theme::CARD, colours.sunken, edge, inside);
    let painter = ui.painter_at(all.shrink(1.0));
    show_places(&painter, &desk, colours, shown);
    // The mouse is here, unless it is with one of the others.
    let is_away = pcs.iter().any(|pc| pc.there);
    // The one that is held comes last, over the others.
    let mut order: Vec<_> = pcs.iter().zip(&boxes).collect();
    order.sort_by_key(|(pc, _)| held.is_some_and(|(id, _)| id == pc.id));
    for (pc, response) in order {
        let by = held.filter(|(id, _)| *id == pc.id).map(|(_, by)| by);
        if let Some(by) = by {
            // Whoever stands there changes places with it.
            let target = desk.place(desk.landing(pc, by));
            let line = egui::Stroke::new(2.0, colours.accent);
            painter.rect(target, CONTROL, colours.press, line, inside);
        }
        let by = by.unwrap_or_default();
        let has_mouse = if is_away { pc.there } else { pc.me };
        let place = desk.place(pc.place).translate(by);
        if !draw_pc(&painter, place, pc, has_mouse, colours) && response.hovered() {
            response.clone().on_hover_text(&pc.name);
        }
    }
    moved
}

/// Where the PCs can be dragged to.
fn show_places(painter: &egui::Painter, desk: &Desk, colours: &theme::Colours, shown: f32) {
    if shown == 0.0 {
        return;
    }
    let line = egui::Stroke::new(1.0, colours.line_2.gamma_multiply(shown));
    let room = desk.room;
    for x in room.left..room.left + room.wide {
        for y in room.top..room.top + room.high {
            let place = desk.place((x as i8, y as i8));
            painter.rect_stroke(place, CONTROL, line, egui::StrokeKind::Inside);
        }
    }
}

/// A PC on the desk: its name, and how it stands where there is room for that. Returns whether all of the name is to
/// be seen.
fn draw_pc(
    painter: &egui::Painter,
    place: egui::Rect,
    pc: &Pc,
    has_mouse: bool,
    colours: &theme::Colours,
) -> bool {
    const SIGN: f32 = 13.0;
    let (fill, edge, ink) = if has_mouse {
        (colours.accent, colours.accent, colours.accent_ink)
    } else if pc.linked {
        let edge = [colours.raised, colours.edge][usize::from(colours.is_contrast)];
        (colours.raised, edge, colours.ink)
    } else {
        (colours.sunken, colours.line_2, colours.ink_2)
    };
    let line = egui::Stroke::new(1.0, edge);
    painter.rect(place, CONTROL, fill, line, egui::StrokeKind::Inside);
    let room = place.width() - 10.0;
    let laid = |text: &str, kind: Text, room: f32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.into(), kind.font(), ink);
        job.wrap = egui::text::TextWrapping::truncate_at_width(room);
        painter.layout_job(job)
    };
    let name = laid(&pc.name, Text::Name, room);
    let is_whole = !name.elided;
    let sign = if has_mouse { SIGN + 4.0 } else { 0.0 };
    let below = laid(state(pc).get(), Text::Small, f32::INFINITY);
    let below = (below.size().x + sign <= room).then_some(below);
    let width = below.as_ref().map_or(0.0, |below| below.size().x) + sign;
    // Without a line below, the name is in the middle.
    let lower = if width > 0.0 { 9.0 } else { 0.0 };
    let middle = place.center();
    let at = middle - vec2(name.size().x / 2.0, name.size().y / 2.0 + lower);
    painter.galley(at, name, ink);
    let mut at = middle + vec2(-width / 2.0, lower + 2.0);
    if has_mouse {
        let gap = if below.is_some() { 0.0 } else { 2.0 };
        let sign =
            egui::Rect::from_center_size(at + vec2(SIGN / 2.0 + gap, 0.0), egui::Vec2::splat(SIGN));
        parts::draw(painter, Sign::Pointer, sign, ink);
        at.x += SIGN + 4.0;
    }
    if let Some(below) = below {
        painter.galley(at - vec2(0.0, below.size().y / 2.0), below, ink);
    }
    is_whole
}

#[cfg(test)]
pub mod tests {
    use super::*;

    // ---- For the pictures ----

    pub fn draw_lookers(ui: &mut egui::Ui, text: &str) {
        show_lookers(ui, text);
    }

    pub fn draw_linked(ui: &mut egui::Ui, shown: &Shown) {
        show_linked(ui, &shown.pcs, &[]);
    }

    pub fn draw(ui: &mut egui::Ui, shown: &Shown) {
        let mut page = Page {
            changing: !shown.addresses.is_empty(),
            admin: Some(Admin {
                can: true,
                on: false,
                now: false,
                asking: None,
            }),
            ..Page::default()
        };
        page.show(ui, shown, &[], true, true);
    }

    /// The page in each of its states, with made-up PCs.
    pub fn samples() -> Vec<(&'static str, Shown)> {
        let named = |n, place, name: &str| {
            let name = name.into();
            Pc {
                name,
                ..pc(n, place)
            }
        };
        let mut me = named(1, (0, 0), "Studio-PC");
        let mut other = named(2, (1, 0), "Living-Room");
        other.lets = Some(Rights {
            see: true,
            steer: true,
            ..Rights::NONE
        });
        other.phones.push(Phone {
            serial: "S".into(),
            name: "Galaxy A54".into(),
            status: "พร้อม".into(),
            runs: false,
            ready: true,
        });
        let away = Pc {
            linked: false,
            lets: None,
            ..named(3, (1, -1), "Old-Laptop")
        };
        let mut told = named(4, (-1, 0), "Office-PC");
        let shown = |pcs: Vec<Pc>| Shown {
            on: true,
            has_key: true,
            starting: false,
            problem: None,
            pcs,
            addresses: Vec::new(),
        };
        let one = shown(vec![me.clone(), other.clone()]);
        other.there = true;
        me.guest = false;
        told.apart = true;
        let mut many = shown(vec![me.clone(), other, away, told]);
        many.addresses.push("office-pc.tail1234.ts.net".into());
        let nobody = shown(vec![me.clone()]);
        let off = Shown {
            on: false,
            ..shown(vec![me.clone()])
        };
        let failed = Shown {
            problem: Some(Problem::Port),
            ..shown(vec![me])
        };
        let new = Shown {
            has_key: false,
            on: false,
            ..shown(Vec::new())
        };
        vec![
            ("pcs", one),
            ("pcs-many", many),
            ("pcs-nobody", nobody),
            ("pcs-off", off),
            ("pcs-failed", failed),
            ("pcs-new", new),
        ]
    }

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
        let why = why_not(&other, "PC-1").unwrap();
        assert!(why.contains("ดูจอเครื่องนี้") && why.contains("PC-1") && why.contains("PC-2"));
        other.lets = None;
        assert!(why_not(&other, "PC-1").unwrap().contains("รุ่นเก่า"));
        let see = Rights {
            see: true,
            ..Rights::NONE
        };
        other.lets = Some(see);
        assert_eq!(why_not(&other, "PC-1"), None);
        other.linked = false;
        other.lets = None;
        assert_eq!(why_not(&other, "PC-1"), None);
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
            let look = Look {
                is_seen: false,
                is_only: true,
                my_name: my_name(&pcs),
            };
            show_pc(ui, &pcs[1], look);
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
