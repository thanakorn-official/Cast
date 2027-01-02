//! Keeps this PC connected to the others that have the same key. Starting and ending take a moment and must
//! not overlap, so one thread does both and everything else asks it.
//!
//! This was the program Multi-Desk, and what was set up there goes on here.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use castnoah_host::words::Words;
use castnoah_share::desk::Share;
use castnoah_share::door::{Door, House};
use castnoah_share::key::Key;
use castnoah_share::layout::Layout;
use castnoah_share::mesh::{Mesh, Options, PORT};
use castnoah_share::node::{News, Setup, View};
use castnoah_share::secret::{self, hex, unhex};
use castnoah_share::steer::Allowed;
use castnoah_share::visit::{Visitor, Within};
use castnoah_share::wire::{Around, Closed, Id, Message, Near, Phone, Place, Rights};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::startup;

/// Another program may give the port back, such as Multi-Desk when it is closed.
const AGAIN: Duration = Duration::from_secs(5);
/// More are hardly ever beside each other, and the picture has to fit.
const FARTHEST: i8 = 20;
/// Whoever was sent away does not come back by itself, as it does when the network was gone for a moment.
const SENT_AWAY: Duration = Duration::from_secs(20);

const FILE: &str = "pcs.txt";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn my_name() -> String {
    // Two copies of a trial have the same PC.
    #[cfg(debug_assertions)]
    if let Ok(name) = std::env::var("CASTNOAH_NAME") {
        return name;
    }
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into())
}

// ---- What is kept ----

/// One line for each: a word, and mostly something after it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Saved {
    on: bool,
    id: Option<Id>,
    /// Sealed by Windows, so that nobody else can read it.
    key: Option<String>,
    /// Those that are not found by themselves.
    addresses: Vec<String>,
    layout: Layout,
    /// Where the PCs of the layout were the last time.
    seen: BTreeMap<Id, String>,
    allowed: Allowed,
}

fn read_id(text: &str) -> Option<Id> {
    Some(Id(unhex(text)?.try_into().ok()?))
}

fn read_layout(text: &str) -> Layout {
    match unhex(text).and_then(|bytes| Message::decode(&bytes)) {
        Some(Message::Layout { rev, by, cells }) => Layout { rev, by, cells },
        _ => Layout::default(),
    }
}

impl Saved {
    /// Leaves out whatever cannot be read.
    fn parse(text: &str) -> Saved {
        let mut saved = Saved::default();
        let mut knows_deck = false;
        for line in text.lines() {
            let (name, value) = line.split_once(' ').unwrap_or((line, ""));
            match name {
                "on" => saved.on = true,
                "knows-deck" => knows_deck = true,
                "id" => saved.id = read_id(value),
                "key" => saved.key = Some(value.into()),
                "address" => saved.addresses.push(value.into()),
                "layout" => saved.layout = read_layout(value),
                "seen" => {
                    if let Some((id, address)) = value.split_once(' ')
                        && let (Some(id), Some(address)) = (read_id(id), usable_address(address))
                    {
                        saved.seen.insert(id, address);
                    }
                }
                "usual" => {
                    if let Ok(bits) = value.parse() {
                        saved.allowed.usual = Rights::of(bits);
                    }
                }
                "rights" => {
                    if let Some((id, bits)) = value.split_once(' ')
                        && let (Some(id), Ok(bits)) = (read_id(id), bits.parse())
                    {
                        saved.allowed.each.insert(id, Rights::of(bits));
                    }
                }
                _ => {}
            }
        }
        // Until 0.15 nobody could choose it. Who may use the keyboard here can press a button as well.
        if !knows_deck {
            let all = (saved.allowed.each.values_mut()).chain([&mut saved.allowed.usual]);
            all.for_each(|rights| rights.deck = rights.steer);
        }
        saved
    }

    /// The others are wherever they were, and answer to their names.
    fn friends(&self) -> Vec<(Id, String)> {
        let others = (self.layout.cells.iter()).filter(|cell| Some(cell.id) != self.id);
        let others = others.flat_map(|cell| {
            // With a colon it would be a name and a port.
            let name = usable_address(&cell.name).filter(|name| !name.contains(':'));
            let seen = self.seen.get(&cell.id).cloned();
            (name.into_iter().chain(seen)).map(|address| (cell.id, address))
        });
        others.collect()
    }

    /// What the PCs look like now.
    fn note(&mut self, view: &View) {
        self.layout = view.layout.clone();
        for pc in &view.linked {
            self.seen.insert(pc.id, pc.address.to_string());
        }
        let is_kept = |id: &Id| self.layout.cells.iter().any(|cell| cell.id == *id);
        self.seen.retain(|id, _| is_kept(id));
    }

    fn text(&self) -> String {
        let mut text = String::new();
        if self.on {
            text += "on\n";
        }
        if let Some(id) = self.id {
            text += &format!("id {}\n", hex(&id.0));
        }
        if let Some(key) = &self.key {
            text += &format!("key {key}\n");
        }
        for address in &self.addresses {
            text += &format!("address {address}\n");
        }
        text += &format!("layout {}\n", hex(&self.layout.message().encode()));
        for (id, address) in &self.seen {
            text += &format!("seen {} {address}\n", hex(&id.0));
        }
        text += "knows-deck\n";
        text += &format!("usual {}\n", self.allowed.usual.bits());
        let mut each: Vec<_> = self.allowed.each.iter().collect();
        each.sort_by_key(|(id, _)| id.0);
        for (id, rights) in each {
            text += &format!("rights {} {}\n", hex(&id.0), rights.bits());
        }
        text
    }

    /// From the settings of Multi-Desk. `None` if it was never set up there.
    fn from_multi_desk(json: &str) -> Option<Saved> {
        let json: serde_json::Value = serde_json::from_str(json).ok()?;
        let text = |name: &str| json[name].as_str().map(String::from);
        let mut saved = Saved {
            on: json["on"].as_bool().unwrap_or(false),
            id: text("id").and_then(|id| read_id(&id)),
            key: Some(text("key")?),
            addresses: (json["addresses"].as_array().into_iter().flatten())
                .filter_map(|address| usable_address(address.as_str()?))
                .collect(),
            layout: text("layout").map_or_else(Layout::default, |hex| read_layout(&hex)),
            seen: BTreeMap::new(),
            allowed: Allowed::default(),
        };
        saved.allowed.usual.copy &= json["sharesText"].as_bool().unwrap_or(true);
        Some(saved)
    }

    /// From the settings of Cast 0.6, which did this before Multi-Desk. `None` if it was never set up there.
    fn from_old_cast(text: &str) -> Option<Saved> {
        let mut saved = Saved::default();
        for (name, value) in text.lines().filter_map(|line| line.split_once(' ')) {
            match name {
                "pcs" => saved.on = value == "on",
                "pcs-text" => saved.allowed.usual.copy &= value != "off",
                "pcs-id" => saved.id = read_id(value),
                "pcs-key" => saved.key = Some(value.into()),
                "pcs-address" => saved.addresses.extend(usable_address(value)),
                "pcs-layout" => saved.layout = read_layout(value),
                _ => {}
            }
        }
        saved.key.is_some().then_some(saved)
    }

    /// `true` comes with what was Multi-Desk's until now, which has to make room.
    fn load(folder: &Path, multi_desk: &Path) -> (Saved, bool) {
        if let Ok(text) = fs::read_to_string(folder.join(FILE)) {
            return (Saved::parse(&text), false);
        }
        let read = |file: PathBuf| fs::read_to_string(file).unwrap_or_default();
        if let Some(saved) = Saved::from_multi_desk(&read(multi_desk.join("pcs.json"))) {
            return (saved, true);
        }
        let old = Saved::from_old_cast(&read(folder.join("settings.txt")));
        (old.unwrap_or_default(), false)
    }

    fn save(&self, folder: &Path) -> io::Result<()> {
        fs::create_dir_all(folder)?;
        // Never half of it: the key would be lost.
        let new = folder.join("pcs.new");
        fs::write(&new, self.text())?;
        fs::rename(new, folder.join(FILE))
    }
}

/// Nothing that cannot be an address.
fn usable_address(typed: &str) -> Option<String> {
    let address = typed.trim();
    let is_usable = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ':');
    (!address.is_empty() && address.len() <= 253 && address.chars().all(is_usable))
        .then(|| address.into())
}

// ---- What the window sees ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    Disk,
    /// What was typed is no key.
    WrongKey,
    /// The key cannot be read: it was sealed on another PC or by another user.
    LostKey,
    /// Windows gave no random numbers, or did not seal the key.
    NoKey,
    WrongAddress,
    /// Another program listens where this one wants to.
    Port,
    Start,
}

impl Problem {
    pub fn words(self) -> Words {
        match self {
            Problem::Disk => Words(
                "บันทึกไม่ได้ เช็กพื้นที่ว่างในเครื่อง",
                "Could not save. Check your free disk space",
            ),
            Problem::WrongKey => Words(
                "Key ไม่ถูกต้อง ตรวจดูว่าพิมพ์ครบทั้ง 20 ตัว",
                "This is not a Key. Check that all 20 characters are there",
            ),
            Problem::LostKey => Words(
                "อ่าน Key ที่เก็บไว้ไม่ได้ อาจย้ายมาจากเครื่องหรือผู้ใช้อื่น ใส่ Key ใหม่อีกครั้ง",
                "The saved Key cannot be read. It may come from another PC or user. Enter a Key again",
            ),
            Problem::NoKey => Words(
                "Windows เก็บ Key ให้ไม่ได้ ลองอีกครั้ง",
                "Windows could not keep the Key. Try again",
            ),
            Problem::WrongAddress => Words(
                "ใส่ได้เฉพาะชื่อเครื่องหรือ IP เช่น laptop หรือ 100.64.0.9",
                "Enter a name or an IP, such as laptop or 100.64.0.9",
            ),
            Problem::Port => Words(
                "ยังเชื่อมไม่ได้ เพราะโปรแกรมอื่นใช้พอร์ต 45991 อยู่ เมื่อโปรแกรมนั้นปิด Cast จะเริ่มเอง",
                "Not connected: another program uses port 45991. Cast begins by itself when that program closes",
            ),
            Problem::Start => Words(
                "เริ่มไม่สำเร็จ ลองอีกครั้ง หรือปิดแล้วเปิด Cast ใหม่",
                "It did not start. Try again, or close and reopen Cast",
            ),
        }
    }
}

pub type Answer<T = ()> = Result<T, Problem>;

/// A PC in the picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pc {
    pub id: Id,
    pub name: String,
    pub place: (i8, i8),
    pub me: bool,
    pub linked: bool,
    /// The pointer cannot get there, because it stands askew.
    pub apart: bool,
    /// The mouse and keyboard of this PC act on it. Without one, they act on this PC.
    pub there: bool,
    /// Its mouse and keyboard act on this PC.
    pub guest: bool,
    /// What this PC lets it do.
    pub allowed: Rights,
    /// What it lets this PC do. `None` if its program is too old to say, or it is not connected.
    pub lets: Option<Rights>,
    /// What is plugged into it, if it lets this PC start something there.
    pub phones: Vec<Phone>,
}

#[derive(Debug, Clone, Default)]
pub struct Shown {
    pub on: bool,
    pub has_key: bool,
    pub starting: bool,
    pub problem: Option<Problem>,
    pub pcs: Vec<Pc>,
    pub addresses: Vec<String>,
}

fn pcs(view: &View, phones: &HashMap<Id, Vec<Phone>>) -> Vec<Pc> {
    let apart = view.layout.out_of_reach(view.me);
    let cells = view.layout.cells.iter().map(|cell| {
        let me = cell.id == view.me;
        let linked = me || view.linked.iter().any(|pc| pc.id == cell.id);
        let (allowed, lets) = view.rights.get(&cell.id).copied().unwrap_or_default();
        Pc {
            id: cell.id,
            name: cell.name.clone(),
            place: cell.place,
            me,
            linked,
            apart: apart.iter().any(|other| other.id == cell.id),
            there: view.there == Some(cell.id),
            guest: view.guest == Some(cell.id),
            allowed,
            lets,
            phones: phones
                .get(&cell.id)
                .filter(|_| linked && !me)
                .cloned()
                .unwrap_or_default(),
        }
    });
    cells.collect()
}

// ---- What happens ----

/// Something that the rest of the program has to do.
pub enum Event {
    /// Another PC looks at a screen of this one, over this connection.
    Looks {
        id: Id,
        name: String,
        stream: TcpStream,
    },
    /// It presses the button of a device here.
    Tap { serial: String, start: bool },
    /// Windows keeps its mouse and keyboard from the program in front here, or ours from the one there.
    Kept { name: String, there: bool },
}

enum Order {
    /// The settings changed.
    Restart,
    /// The PCs have something new to say.
    Look,
    Put(Id, (i8, i8)),
    Forget(Id),
    Allow(Id, Rights),
    Visited(Visitor),
    /// Ends when nothing holds on to the mouse and keyboard any more.
    End,
}

#[derive(Default)]
struct State {
    starting: bool,
    problem: Option<Problem>,
    view: Option<View>,
    /// While it is connected.
    mesh: Option<Arc<Mesh>>,
    /// What is plugged into the others.
    phones: HashMap<Id, Vec<Phone>>,
    /// What is plugged into this PC.
    mine: Vec<Phone>,
    /// Whom the user has just sent away.
    sent_away: HashMap<Id, Instant>,
}

struct Shared {
    folder: PathBuf,
    saved: Mutex<Saved>,
    state: Mutex<State>,
    orders: Mutex<Sender<Order>>,
    events: Mutex<Sender<Event>>,
    /// The window has something new to show.
    changed: Box<dyn Fn() + Send + Sync>,
}

/// The connection to the other PCs, until it is dropped.
pub struct Pcs {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

/// Lets the other programs of this user in.
struct Host(Arc<Shared>);

impl House for Host {
    fn around(&self) -> Around {
        self.0.around()
    }

    fn enter(&self, id: Id, to: Place) -> Result<Within, Closed> {
        self.0.mesh().ok_or(Closed::Away)?.enter(id, to)
    }
}

impl Pcs {
    /// `local` is the folder where programs keep things for this user. `changed` is called on other threads.
    pub fn start(
        local: &Path,
        events: Sender<Event>,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Pcs {
        let folder = local.join("CastNoah");
        let (saved, was_multi_desk) = Saved::load(&folder, &local.join("app.noah.multidesk"));
        let (orders, to_do) = channel();
        let shared = Arc::new(Shared {
            folder,
            saved: Mutex::new(saved),
            state: Mutex::default(),
            orders: Mutex::new(orders),
            events: Mutex::new(events),
            changed: Box::new(changed),
        });
        let program = multi_desk(local);
        let thread = thread::spawn({
            let shared = shared.clone();
            move || {
                let is_saved = || lock(&shared.saved).save(&shared.folder).is_ok();
                if was_multi_desk && is_saved() {
                    take_over(&program);
                }
                work(&shared, &to_do);
            }
        });
        shared.order(Order::Restart);
        Pcs {
            shared,
            thread: Some(thread),
        }
    }

    pub fn shown(&self) -> Shown {
        let saved = lock(&self.shared.saved);
        let state = lock(&self.shared.state);
        let view = state.view.as_ref();
        Shown {
            on: saved.on,
            has_key: saved.key.is_some(),
            starting: state.starting,
            problem: state.problem,
            pcs: view.map_or_else(Vec::new, |view| pcs(view, &state.phones)),
            addresses: saved.addresses.clone(),
        }
    }

    pub fn set_on(&self, on: bool) -> Answer {
        self.shared.change_and_restart(|saved| saved.on = on)
    }

    pub fn retry(&self) {
        self.shared.order(Order::Restart);
    }

    pub fn make_key(&self) -> Answer {
        self.take_key(&Key::random().ok_or(Problem::NoKey)?)
    }

    pub fn use_key(&self, typed: &str) -> Answer {
        self.take_key(&Key::parse(typed).ok_or(Problem::WrongKey)?)
    }

    fn take_key(&self, key: &Key) -> Answer {
        let sealed = secret::seal(key).ok_or(Problem::NoKey)?;
        self.shared.change_and_restart(|saved| {
            saved.on = true;
            saved.key = Some(sealed);
            // The PCs with another key stand elsewhere.
            saved.layout = Layout::default();
            saved.seen.clear();
        })
    }

    pub fn key(&self) -> Answer<String> {
        let sealed = lock(&self.shared.saved).key.clone();
        let key = sealed.and_then(|sealed| secret::unseal(&sealed));
        Ok(key.ok_or(Problem::LostKey)?.text())
    }

    pub fn add_address(&self, typed: &str) -> Answer {
        let address = usable_address(typed).ok_or(Problem::WrongAddress)?;
        self.shared.change_and_restart(|saved| {
            if !saved.addresses.contains(&address) {
                saved.addresses.push(address);
            }
        })
    }

    pub fn remove_address(&self, address: &str) -> Answer {
        (self.shared).change_and_restart(|saved| saved.addresses.retain(|known| known != address))
    }

    pub fn put(&self, id: Id, (x, y): (i8, i8)) {
        let within = |at: i8| at.clamp(-FARTHEST, FARTHEST);
        self.shared.order(Order::Put(id, (within(x), within(y))));
    }

    pub fn forget(&self, id: Id) {
        self.shared.order(Order::Forget(id));
    }

    pub fn allow(&self, id: Id, rights: Rights) -> Answer {
        self.shared.change(|saved| {
            saved.allowed.each.insert(id, rights);
        })?;
        self.shared.order(Order::Allow(id, rights));
        Ok(())
    }

    /// What this PC lets that one do now.
    pub fn allowed(&self, id: Id) -> Rights {
        lock(&self.shared.saved).allowed.to(id)
    }

    /// What connects to the screen of another PC. It takes a while, and can be called again.
    pub fn way_to(&self, id: Id) -> impl Fn() -> Result<TcpStream, Closed> + Send + Sync + 'static {
        let shared = self.shared.clone();
        move || shared.mesh().ok_or(Closed::Away)?.visit(id, Place::Screen)
    }

    /// The user does not want it to look, and it is not to come back at once.
    pub fn send_away(&self, id: Id) {
        lock(&self.shared.state)
            .sent_away
            .insert(id, Instant::now());
    }

    /// What is plugged into this PC, for those that may start something here.
    pub fn show_phones(&self, phones: Vec<Phone>) {
        let is_new = {
            let mut state = lock(&self.shared.state);
            let is_new = state.mine != phones;
            state.mine = phones;
            is_new
        };
        if is_new {
            self.shared.order(Order::Look);
        }
    }

    /// Presses the button of a device that is plugged into another PC.
    pub fn tap(&self, id: Id, serial: &str, start: bool) {
        if let Some(mesh) = self.shared.mesh() {
            let serial = serial.into();
            mesh.send(id, Message::Tap { serial, start });
        }
    }
}

impl Drop for Pcs {
    fn drop(&mut self) {
        self.end();
    }
}

impl Pcs {
    /// Waits until the pointer is free, but not for ever.
    pub fn end(&mut self) {
        self.shared.order(Order::End);
        let Some(thread) = self.thread.take() else {
            return;
        };
        let start = Instant::now();
        while !thread.is_finished() && start.elapsed() < Duration::from_secs(3) {
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Shared {
    fn order(&self, order: Order) {
        // The thread ends only with the program.
        _ = lock(&self.orders).send(order);
    }

    fn mesh(&self) -> Option<Arc<Mesh>> {
        lock(&self.state).mesh.clone()
    }

    /// Nothing changes unless it could be saved.
    fn change(&self, change: impl FnOnce(&mut Saved)) -> Answer {
        let mut saved = lock(&self.saved);
        let mut new = saved.clone();
        change(&mut new);
        if new != *saved {
            new.save(&self.folder).map_err(|_| Problem::Disk)?;
            *saved = new;
        }
        Ok(())
    }

    fn change_and_restart(&self, change: impl FnOnce(&mut Saved)) -> Answer {
        self.change(change)?;
        self.order(Order::Restart);
        Ok(())
    }

    fn around(&self) -> Around {
        let saved = lock(&self.saved);
        let state = lock(&self.state);
        let near = |view: &View| {
            let near = view.linked.iter().map(|pc| {
                let (allowed, lets) = view.rights.get(&pc.id).copied().unwrap_or_default();
                Near {
                    id: pc.id,
                    name: pc.name.clone(),
                    address: pc.address.to_string(),
                    lets,
                    allowed,
                }
            });
            near.collect()
        };
        Around {
            on: saved.on,
            has_key: saved.key.is_some(),
            stuck: state.problem.is_some(),
            near: state.view.as_ref().map(near).unwrap_or_default(),
        }
    }

    fn name_of(&self, id: Id) -> String {
        let state = lock(&self.state);
        let linked = state.view.iter().flat_map(|view| &view.linked);
        let found = linked.into_iter().find(|pc| pc.id == id);
        found.map_or_else(
            || Words("คอมไม่มีชื่อ", "Unnamed PC").into(),
            |pc| pc.name.clone(),
        )
    }

    /// `None` if it is switched off or there is no key yet.
    fn connect(self: &Arc<Self>) -> Answer<Option<Share>> {
        let saved = lock(&self.saved).clone();
        let Some(sealed) = saved.key.as_ref().filter(|_| saved.on) else {
            return Ok(None);
        };
        let Some(key) = secret::unseal(sealed) else {
            // If the settings came from another PC, that one has this id.
            self.change(|saved| (saved.id, saved.key) = (None, None))?;
            return Err(Problem::LostKey);
        };
        let me = match saved.id {
            Some(id) => id,
            None => {
                let id = Id::random().ok_or(Problem::Start)?;
                self.change(|saved| saved.id = Some(id))?;
                id
            }
        };
        let trial = trial_address();
        let friends = saved.friends();
        let setup = Setup {
            me,
            name: my_name(),
            key,
            layout: saved.layout,
            allowed: saved.allowed,
            options: Options {
                at: trial.map_or(Ipv4Addr::UNSPECIFIED, |at| *at.ip()),
                port: trial.map_or(PORT, |at| at.port()),
                calls: trial.is_none(),
                addresses: saved.addresses,
                friends,
            },
        };
        let heard = self.clone();
        let started = Share::start(setup, move |news| heard.hear(news));
        started.map(Some).map_err(|error| match error.kind() {
            ErrorKind::AddrInUse | ErrorKind::PermissionDenied => Problem::Port,
            _ => Problem::Start,
        })
    }

    fn hear(&self, news: News) {
        match news {
            News::Changed => self.order(Order::Look),
            News::Visited(visitor) => self.order(Order::Visited(visitor)),
            News::Phones(id, phones) => {
                lock(&self.state).phones.insert(id, phones);
                (self.changed)();
            }
            News::Tap { serial, start } => self.tell(Event::Tap { serial, start }),
            News::Kept { there, id } => {
                let name = self.name_of(id);
                self.tell(Event::Kept { name, there });
            }
        }
    }

    fn tell(&self, event: Event) {
        _ = lock(&self.events).send(event);
        (self.changed)();
    }

    /// Lets in whoever may come in, on a thread of its own: it takes a moment.
    fn receive(self: &Arc<Self>, visitor: Visitor, door: Option<&Arc<Door>>) {
        let (id, name) = (visitor.id, self.name_of(visitor.id));
        match visitor.to {
            Place::Projects | Place::Deck => {
                if let Some(door) = door.cloned() {
                    thread::spawn(move || door.receive(visitor, &name));
                } else {
                    thread::spawn(move || visitor.refuse(Closed::NobodyHome));
                }
            }
            Place::Screen => {
                let mut state = lock(&self.state);
                state.sent_away.retain(|_, at| at.elapsed() < SENT_AWAY);
                if state.sent_away.contains_key(&id) {
                    thread::spawn(move || visitor.refuse(Closed::Stopped));
                    return;
                }
                drop(state);
                let shared = self.clone();
                thread::spawn(move || {
                    if let Ok(stream) = visitor.welcome() {
                        shared.tell(Event::Looks { id, name, stream });
                    }
                });
            }
        }
    }
}

/// `CASTNOAH_PCS_AT` is where a copy listens that is only tried out, away from the real one.
fn trial_address() -> Option<SocketAddrV4> {
    #[cfg(debug_assertions)]
    if let Ok(at) = std::env::var("CASTNOAH_PCS_AT") {
        return at.parse().ok();
    }
    None
}

/// Runs until `End`.
fn work(shared: &Arc<Shared>, to_do: &Receiver<Order>) {
    let door = Door::open(&shared.folder, Host(shared.clone()));
    if let Err(e) = &door {
        eprintln!("other programs cannot ask for the PCs: {e}");
    }
    let door = door.ok().map(Arc::new);
    let mut share: Option<Share> = None;
    let mut again = false;
    loop {
        let order = if again {
            match to_do.recv_timeout(AGAIN) {
                Err(RecvTimeoutError::Timeout) => Order::Restart,
                Ok(order) => order,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            let Ok(order) = to_do.recv() else { return };
            order
        };
        let steer = share.as_ref().map(|share| share.node().handle());
        match order {
            Order::Restart => {
                let was_port = {
                    let mut state = lock(&shared.state);
                    state.mesh = None;
                    state.view = None;
                    state.phones.clear();
                    state.starting = true;
                    // It stays while this is tried again and again.
                    let was_port = state.problem == Some(Problem::Port);
                    if !was_port {
                        state.problem = None;
                    }
                    was_port
                };
                // Two at once would want the same port.
                drop(share.take());
                if !was_port {
                    (shared.changed)();
                }
                let started = shared.connect();
                let problem = started.as_ref().err().copied();
                share = started.ok().flatten();
                again = problem == Some(Problem::Port);
                let mut state = lock(&shared.state);
                state.starting = false;
                state.problem = problem;
                state.mesh = share.as_ref().map(|share| share.node().mesh().clone());
            }
            Order::Look => {}
            Order::Put(id, place) => {
                if let Some(steer) = steer {
                    steer.with(|steer| steer.put(id, place));
                }
            }
            Order::Forget(id) => {
                if let Some(steer) = steer {
                    steer.with(|steer| steer.forget(id));
                }
                if let Some(mesh) = shared.mesh() {
                    mesh.forget(id);
                }
            }
            Order::Allow(id, rights) => {
                if let Some(steer) = steer {
                    steer.with(|steer| steer.allow(id, rights));
                }
            }
            Order::Visited(visitor) => {
                shared.receive(visitor, door.as_ref());
                continue;
            }
            Order::End => {
                lock(&shared.state).mesh = None;
                return;
            }
        }
        if let Some(share) = &share {
            let view = share.node().view();
            // If the disk is full, it counts until the program ends.
            _ = shared.change(|saved| saved.note(&view));
            let mine = {
                let mut state = lock(&shared.state);
                state
                    .phones
                    .retain(|id, _| view.linked.iter().any(|pc| pc.id == *id));
                state.view = Some(view.clone());
                state.mine.clone()
            };
            for pc in &view.linked {
                let may = view
                    .rights
                    .get(&pc.id)
                    .is_some_and(|(rights, _)| rights.steer);
                let phones = if may { mine.clone() } else { Vec::new() };
                share.node().mesh().send(pc.id, Message::Phones(phones));
            }
        }
        if let Some(door) = &door {
            door.changed();
        }
        (shared.changed)();
    }
}

// ---- Multi-Desk ----

/// Where its installer puts it.
fn multi_desk(local: &Path) -> PathBuf {
    local.join("Multi-Desk").join("multi-desk.exe")
}

/// Whether it may be what uses the port.
pub fn has_multi_desk(local: &Path) -> bool {
    multi_desk(local).exists()
}

/// Both would want the mouse and the port.
pub fn close_multi_desk(local: &Path) {
    let program = multi_desk(local);
    thread::spawn(move || quit(&program));
}

fn quit(program: &Path) {
    if program.exists() {
        let done = Command::new(program)
            .arg("--quit")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .status();
        if let Err(e) = done {
            eprintln!("Multi-Desk stays open: {e}");
        }
    }
}

/// Closes it for good: Windows opens Cast from now on where it opened Multi-Desk.
fn take_over(program: &Path) {
    quit(program);
    if let Err(e) = startup::take_over("Multi-Desk", program) {
        eprintln!("Windows still opens Multi-Desk: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use castnoah_share::mesh::Linked;

    /// A folder of its own, removed afterwards.
    struct Folder(PathBuf);

    impl Folder {
        fn new(test: &str) -> Self {
            let name = format!("castnoah-pcs-{test}-{}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            _ = fs::remove_dir_all(&folder);
            fs::create_dir_all(folder.join("CastNoah")).unwrap();
            fs::create_dir_all(folder.join("app.noah.multidesk")).unwrap();
            Self(folder)
        }

        fn load(&self) -> (Saved, bool) {
            let multi_desk = self.0.join("app.noah.multidesk");
            Saved::load(&self.0.join("CastNoah"), &multi_desk)
        }

        fn start(&self) -> Pcs {
            Pcs::start(&self.0, channel().0, || {})
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            _ = fs::remove_dir_all(&self.0);
        }
    }

    const ID: Id = Id([0xab; 16]);

    fn layout() -> Layout {
        let mut layout = Layout::default();
        layout.include(ID, &[(ID, "โต๊ะทำงาน".into())]);
        layout
    }

    #[test]
    fn everything_is_there_again_the_next_time() {
        let folder = Folder::new("again");
        let mut saved = Saved {
            on: true,
            id: Some(ID),
            key: Some("00ff".into()),
            addresses: vec!["10.0.0.2:4000".into(), "laptop".into()],
            layout: layout(),
            seen: BTreeMap::from([(ID, "192.168.1.9".into())]),
            allowed: Allowed::default(),
        };
        let see = Rights {
            see: true,
            ..Rights::default()
        };
        saved.allowed.usual = Rights::NONE;
        saved.allowed.each.insert(ID, see);
        saved.save(&folder.0.join("CastNoah")).unwrap();
        assert_eq!(folder.load(), (saved, false));
        // Nonsense counts as nothing.
        let odd = Saved::parse("id xy\nlayout zz\nrights 1\nrights ab 300\nusual x\nwhat\n");
        assert_eq!(odd, Saved::default());
        assert!(!odd.allowed.usual.see && odd.allowed.usual.steer);
        // From before Deck could be used from another PC.
        let old = Saved::parse(&format!("usual 0\nrights {} 2\n", hex(&ID.0)));
        assert!(!old.allowed.usual.deck && old.allowed.to(ID).deck);
        let new = Saved::parse("knows-deck\nusual 2\n");
        assert!(!new.allowed.usual.deck);
    }

    #[test]
    fn the_others_are_looked_for_by_name_and_where_they_were() {
        let (me, laptop, odd) = (Id([1; 16]), Id([2; 16]), Id([3; 16]));
        let named = [
            (me, "me".into()),
            (laptop, "LAPTOP".into()),
            (odd, "a b".into()),
        ];
        let mut layout = Layout::default();
        layout.include(me, &named);
        let linked = |id| Linked {
            id,
            name: "x".into(),
            address: Ipv4Addr::new(192, 168, 1, 9).into(),
        };
        let mut view = View {
            me,
            layout,
            linked: vec![linked(odd)],
            there: None,
            guest: None,
            rights: HashMap::new(),
        };
        let mut saved = Saved {
            id: Some(me),
            ..Saved::default()
        };
        saved.note(&view);
        let mut friends = saved.friends();
        friends.sort();
        let at = "192.168.1.9".to_string();
        assert_eq!(friends, [(laptop, "LAPTOP".into()), (odd, at)]);
        // One that has no place any more is not looked for.
        view.linked.clear();
        view.layout.remove(me, odd);
        saved.note(&view);
        assert_eq!(saved.friends(), [(laptop, "LAPTOP".into())]);
        assert!(saved.seen.is_empty());
    }

    #[test]
    fn what_was_set_up_in_multi_desk_goes_on_here() {
        let folder = Folder::new("taken");
        assert_eq!(folder.load(), (Saved::default(), false));
        let old = format!(
            "pcs on\r\npcs-text off\npcs-id {}\npcs-key 00ff\npcs-address 10.0.0.2\nABC extend\n",
            hex(&ID.0)
        );
        fs::write(folder.0.join("CastNoah/settings.txt"), old).unwrap();
        let (cast, was_multi_desk) = folder.load();
        assert!(cast.on && !cast.allowed.usual.copy && !was_multi_desk);
        assert_eq!((cast.id, cast.key.as_deref()), (Some(ID), Some("00ff")));

        let json = serde_json::json!({
            "on": true, "sharesText": true, "id": hex(&ID.0), "key": "aa11",
            "addresses": ["laptop", "a b"], "layout": hex(&layout().message().encode()),
        });
        let file = folder.0.join("app.noah.multidesk/pcs.json");
        fs::write(&file, json.to_string()).unwrap();
        let (saved, was_multi_desk) = folder.load();
        assert!(was_multi_desk && saved.on && saved.allowed.usual == Rights::default());
        assert_eq!((saved.id, saved.key.as_deref()), (Some(ID), Some("aa11")));
        assert_eq!(saved.addresses, ["laptop"]);
        assert_eq!(saved.layout, layout());
        // Only once.
        saved.save(&folder.0.join("CastNoah")).unwrap();
        fs::write(&file, "{}").unwrap();
        assert_eq!(folder.load(), (saved, false));
        assert_eq!(Saved::from_multi_desk("{\"on\":true}"), None);
        assert_eq!(Saved::from_old_cast("ABC mirror\npcs on\n"), None);
    }

    /// It is switched off, so the mouse is left alone.
    #[test]
    fn a_key_is_kept_sealed() {
        let folder = Folder::new("key");
        let pcs = folder.start();
        assert!(!pcs.shown().has_key);
        assert_eq!(pcs.key(), Err(Problem::LostKey));
        assert_eq!(pcs.use_key("ABC"), Err(Problem::WrongKey));
        let key = Key::random().unwrap();
        let sealed = secret::seal(&key).unwrap();
        pcs.shared.change(|saved| saved.key = Some(sealed)).unwrap();
        assert_eq!(pcs.key(), Ok(key.text()));
        assert!(pcs.shown().has_key && !pcs.shown().on);
        let file = fs::read_to_string(folder.0.join("CastNoah/pcs.txt")).unwrap();
        assert!(!file.contains(&key.text()[..5]));
        drop(pcs);
        assert_eq!(folder.start().key(), Ok(key.text()));
    }

    #[test]
    fn a_key_of_another_pc_is_forgotten_with_its_id() {
        let folder = Folder::new("lost");
        let pcs = folder.start();
        let wrong = |saved: &mut Saved| {
            (saved.on, saved.key, saved.id) = (true, Some("00ff".into()), Some(ID));
        };
        pcs.shared.change(wrong).unwrap();
        assert!(matches!(pcs.shared.connect(), Err(Problem::LostKey)));
        assert!(!pcs.shown().has_key);
        assert_eq!(lock(&pcs.shared.saved).id, None);
    }

    #[test]
    fn only_addresses_are_taken() {
        let folder = Folder::new("address");
        let pcs = folder.start();
        for wrong in ["", "  ", "a b", "a\nb", "http://x"] {
            assert_eq!(pcs.add_address(wrong), Err(Problem::WrongAddress));
        }
        for address in [" laptop.local ", "100.64.0.9:4000", "laptop.local"] {
            pcs.add_address(address).unwrap();
        }
        assert_eq!(pcs.shown().addresses, ["laptop.local", "100.64.0.9:4000"]);
        pcs.remove_address("laptop.local").unwrap();
        assert_eq!(pcs.shown().addresses, ["100.64.0.9:4000"]);
    }

    #[test]
    fn says_who_is_connected_and_what_each_may_do() {
        let (me, other, off) = (Id([1; 16]), Id([2; 16]), Id([3; 16]));
        let mut layout = Layout::default();
        let named = [(me, "a".into()), (other, "b".into()), (off, "c".into())];
        layout.include(me, &named);
        layout.put(me, off, (1, 1));
        layout.put(me, other, (0, -1));
        let view = View {
            me,
            layout,
            linked: vec![Linked {
                id: other,
                name: "b".into(),
                address: Ipv4Addr::LOCALHOST.into(),
            }],
            there: Some(other),
            guest: None,
            rights: HashMap::from([(other, (Rights::NONE, Some(Rights::default())))]),
        };
        let phone = Phone {
            serial: "S".into(),
            name: "phone".into(),
            status: String::new(),
            runs: false,
            ready: true,
        };
        let phones = HashMap::from([(other, vec![phone.clone()]), (off, vec![phone.clone()])]);
        let pcs = pcs(&view, &phones);
        let of = |name: &str| pcs.iter().find(|pc| pc.name == name).unwrap();
        assert!(of("a").me && of("a").linked && !of("a").there);
        assert!(of("b").there && of("b").linked && !of("b").apart);
        assert!(!of("c").linked && of("c").apart && of("c").phones.is_empty());
        assert_eq!(of("b").phones, [phone]);
        assert_eq!(of("b").allowed, Rights::NONE);
        assert_eq!(of("b").lets, Some(Rights::default()));
    }

    /// The other programs of this user see it, and nobody is there while it is switched off.
    #[test]
    fn other_programs_are_told_how_things_are() {
        let folder = Folder::new("door");
        let pcs = folder.start();
        let (sender, heard) = channel();
        let on_change = move |around: Option<Around>| _ = sender.send(around);
        let castnoah = folder.0.join("CastNoah");
        let _visits = castnoah_share::door::Visits::start(
            castnoah.clone(),
            Place::Projects,
            on_change,
            |_| {},
        );
        let start = Instant::now();
        loop {
            let next = heard.recv_timeout(Duration::from_secs(5)).unwrap();
            if next == Some(Around::default()) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
        }
        let nobody = castnoah_share::door::visit(&castnoah, ID, Place::Projects);
        assert_eq!(nobody.err(), Some(Closed::Away));
        drop(pcs);
        assert!(!castnoah.join("door.txt").exists());
    }
}
