//! The way from other programs of this user on this PC, such as AI Workspace, to the PCs that Cast is connected
//! to. Cast holds the key and the rights; the others only learn who is there, and are led to their like on
//! another PC.
//!
//! Cast listens within this PC. Where, and the secret that it takes, is in a file that Windows opens for this
//! user only. Both are new each time Cast begins.

use std::fs;
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::key::Key;
use crate::link::{self, Reader, Writer};
use crate::secret;
use crate::visit::{Visitor, Within};
use crate::wire::{Around, Closed, Id, Message, Place, Ticket};

const FILE: &str = "door.txt";
const ALIVE_EVERY: Duration = Duration::from_secs(1);
const TICK: Duration = Duration::from_millis(50);
/// Finding out whether another PC lets somebody in takes several steps.
const ANSWER: Duration = Duration::from_secs(20);
/// How soon a program notices that Cast has begun.
const AGAIN: Duration = Duration::from_secs(1);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Cast's folder, in which the file is.
pub fn folder() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("CastNoah"))
}

// ---- Cast ----

/// What Cast knows and does for the others.
pub trait House: Send + Sync + 'static {
    fn around(&self) -> Around;
    fn enter(&self, id: Id, to: Place) -> Result<Within, Closed>;
}

/// A program that wants to know who is there, and where it takes visits.
struct Watcher {
    port: u16,
    /// Which ones.
    to: Place,
    /// To say that there is something new.
    news: Sender<()>,
}

struct Shared {
    key: Key,
    house: Box<dyn House>,
    watchers: Mutex<Vec<Watcher>>,
    over: AtomicBool,
}

pub struct Door {
    shared: Arc<Shared>,
    file: PathBuf,
    thread: Option<JoinHandle<()>>,
}

impl Door {
    pub fn open(folder: &Path, house: impl House) -> io::Result<Door> {
        let nothing = || io::Error::other("Windows gave no secret");
        let key = Key::random().ok_or_else(nothing)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let file = folder.join(FILE);
        fs::create_dir_all(folder)?;
        let sealed = secret::seal(&key).ok_or_else(nothing)?;
        fs::write(&file, format!("{port} {sealed}\n"))?;
        let shared = Arc::new(Shared {
            key,
            house: Box::new(house),
            watchers: Mutex::default(),
            over: AtomicBool::new(false),
        });
        let answering = shared.clone();
        let thread = thread::spawn(move || answer_all(&answering, &listener));
        Ok(Door {
            shared,
            file,
            thread: Some(thread),
        })
    }

    /// `House::around` gives something new.
    pub fn changed(&self) {
        let mut watchers = lock(&self.shared.watchers);
        watchers.retain(|watcher| watcher.news.send(()).is_ok());
    }

    /// Leads somebody from another PC to the program that is there for them. Takes a moment.
    pub fn receive(&self, visitor: Visitor, name: &str) {
        let ports: Vec<_> = lock(&self.shared.watchers)
            .iter()
            .filter(|watcher| watcher.to == visitor.to)
            .map(|watcher| watcher.port)
            .collect();
        // The one that came last, if one of them was not closed properly.
        let found = (ports.iter().rev())
            .find_map(|port| announce(*port, &self.shared.key, visitor.id, name).ok());
        match found {
            Some(program) => _ = visitor.lead_to(program),
            None => visitor.refuse(Closed::NobodyHome),
        }
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.shared.over.store(true, SeqCst);
        lock(&self.shared.watchers).clear();
        _ = fs::remove_file(&self.file);
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }
}

fn answer_all(shared: &Arc<Shared>, listener: &TcpListener) {
    while !shared.over.load(SeqCst) {
        let Ok((stream, _)) = listener.accept() else {
            thread::sleep(TICK);
            continue;
        };
        let shared = shared.clone();
        thread::spawn(move || answer(&shared, stream));
    }
}

fn answer(shared: &Shared, stream: TcpStream) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    let (mut reader, mut writer) = link::open(stream.try_clone()?, &shared.key, false)?;
    match reader.read()? {
        Message::Listens { port } => watch(shared, port, Place::Projects, &mut writer),
        Message::ListensFor { port, to } => watch(shared, port, to, &mut writer),
        Message::Visit { id, to, .. } => match shared.house.enter(id, to) {
            Ok(within) => {
                writer.write(&[Message::Welcome])?;
                within.lead_to(stream)
            }
            Err(why) => writer.write(&[Message::Refused(why)]),
        },
        _ => Err(ErrorKind::InvalidData.into()),
    }
}

/// Until the program is gone, or Cast ends.
fn watch(shared: &Shared, port: u16, to: Place, writer: &mut Writer) -> io::Result<()> {
    let (news, heard) = channel();
    _ = news.send(());
    lock(&shared.watchers).push(Watcher { port, to, news });
    loop {
        match heard.recv_timeout(ALIVE_EVERY) {
            Ok(()) => {
                while heard.try_recv().is_ok() {}
                writer.write(&[Message::Around(shared.house.around())])?;
            }
            Err(RecvTimeoutError::Timeout) => writer.write(&[Message::Alive])?,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

/// Tells the program at `port` who comes, and returns the connection for that.
fn announce(port: u16, key: &Key, id: Id, name: &str) -> io::Result<TcpStream> {
    let to = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into();
    let stream = TcpStream::connect_timeout(&to, ALIVE_EVERY)?;
    let (mut reader, mut writer) = link::open(stream.try_clone()?, key, true)?;
    let name = name.into();
    writer.write(&[Message::Hello { id, run: 0, name }])?;
    match reader.read()? {
        Message::Welcome => Ok(stream),
        _ => Err(ErrorKind::ConnectionRefused.into()),
    }
}

// ---- The other programs ----

/// Where Cast is, if it is open.
fn found(folder: &Path) -> io::Result<(TcpStream, Key)> {
    let text = fs::read_to_string(folder.join(FILE))?;
    let place = text.trim().split_once(' ').and_then(|(port, sealed)| {
        let port: u16 = port.parse().ok()?;
        Some((port, secret::unseal(sealed)?))
    });
    let (port, key) = place.ok_or(ErrorKind::InvalidData)?;
    let to = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into();
    Ok((TcpStream::connect_timeout(&to, ALIVE_EVERY)?, key))
}

fn enter(folder: &Path) -> io::Result<(TcpStream, Reader, Writer)> {
    let (stream, key) = found(folder)?;
    let (reader, writer) = link::open(stream.try_clone()?, &key, true)?;
    Ok((stream, reader, writer))
}

/// A connection to the like of this program on another PC.
pub fn visit(folder: &Path, id: Id, to: Place) -> Result<TcpStream, Closed> {
    let ask = || {
        let (stream, mut reader, mut writer) = enter(folder)?;
        let ticket = Ticket::default();
        writer.write(&[Message::Visit { id, to, ticket }])?;
        stream.set_read_timeout(Some(ANSWER))?;
        let answer = reader.read()?;
        stream.set_read_timeout(None)?;
        stream.set_write_timeout(None)?;
        io::Result::Ok((stream, answer))
    };
    match ask() {
        Ok((stream, Message::Welcome)) => Ok(stream),
        Ok((_, Message::Refused(why))) => Err(why),
        _ => Err(Closed::Away),
    }
}

/// Somebody from another PC, who may ask what this program is there for.
pub struct Caller {
    pub id: Id,
    pub name: String,
    pub stream: TcpStream,
}

/// Stays in touch with Cast, whenever that is open, until it is dropped.
pub struct Visits {
    over: Arc<AtomicBool>,
    /// What waits for Cast to say something.
    stream: Arc<Mutex<Option<TcpStream>>>,
    threads: Vec<JoinHandle<()>>,
}

impl Visits {
    /// Takes the visits to `to`. `on_change` gets `None` when Cast is not open, first of all if that is so, or too old to
    /// know that place. Both are called on other
    /// threads, `on_call` on a new one each time.
    pub fn start(
        folder: PathBuf,
        to: Place,
        on_change: impl Fn(Option<Around>) + Send + 'static,
        on_call: impl Fn(Caller) + Send + Sync + 'static,
    ) -> io::Result<Visits> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let over = Arc::new(AtomicBool::new(false));
        let stream = Arc::new(Mutex::new(None));
        let listen = {
            let (over, folder, on_call) = (over.clone(), folder.clone(), Arc::new(on_call));
            move || {
                while !over.load(SeqCst) {
                    let Ok((stream, _)) = listener.accept() else {
                        thread::sleep(TICK);
                        continue;
                    };
                    let (folder, on_call) = (folder.clone(), on_call.clone());
                    thread::spawn(move || {
                        if let Ok(caller) = called(&folder, stream) {
                            on_call(caller);
                        }
                    });
                }
            }
        };
        let follow = {
            let (over, stream) = (over.clone(), stream.clone());
            move || {
                let mut was_there = true;
                while !over.load(SeqCst) {
                    let mut hears = false;
                    _ = follow(&folder, (port, to), &stream, |around| {
                        hears = true;
                        on_change(Some(around));
                    });
                    if (was_there || hears) && !over.load(SeqCst) {
                        on_change(None);
                    }
                    was_there = false;
                    thread::park_timeout(AGAIN);
                }
            }
        };
        Ok(Visits {
            over,
            stream,
            threads: vec![thread::spawn(listen), thread::spawn(follow)],
        })
    }
}

impl Drop for Visits {
    fn drop(&mut self) {
        self.over.store(true, SeqCst);
        if let Some(stream) = lock(&self.stream).take() {
            _ = stream.shutdown(Shutdown::Both);
        }
        for thread in self.threads.drain(..) {
            thread.thread().unpark();
            _ = thread.join();
        }
    }
}

fn follow(
    folder: &Path,
    (port, to): (u16, Place),
    held: &Mutex<Option<TcpStream>>,
    mut on_change: impl FnMut(Around),
) -> io::Result<()> {
    let (stream, mut reader, mut writer) = enter(folder)?;
    *lock(held) = Some(stream);
    writer.write(&[match to {
        // Cast from before there was another place knows this one.
        Place::Projects => Message::Listens { port },
        to => Message::ListensFor { port, to },
    }])?;
    loop {
        if let Message::Around(around) = reader.read()? {
            on_change(around);
        }
    }
}

fn called(folder: &Path, stream: TcpStream) -> io::Result<Caller> {
    stream.set_nonblocking(false)?;
    let (_, key) = found(folder)?;
    let (mut reader, mut writer) = link::open(stream.try_clone()?, &key, false)?;
    let Message::Hello { id, name, .. } = reader.read()? else {
        return Err(ErrorKind::InvalidData.into());
    };
    writer.write(&[Message::Welcome])?;
    stream.set_read_timeout(None)?;
    stream.set_write_timeout(None)?;
    Ok(Caller { id, name, stream })
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;
    use crate::node::tests::{fake_with, setup, wait_until};
    use crate::node::{News, Node};
    use crate::wire::{Near, Rights};

    struct Cast {
        node: Node,
        door: Arc<Mutex<Option<Door>>>,
        folder: PathBuf,
    }

    struct OfNode(Arc<crate::mesh::Mesh>);

    impl House for OfNode {
        fn around(&self) -> Around {
            let near = self.0.linked().into_iter().map(|pc| Near {
                id: pc.id,
                name: pc.name,
                address: pc.address.to_string(),
                lets: None,
                allowed: Rights::default(),
            });
            Around {
                on: true,
                has_key: true,
                stuck: false,
                near: near.collect(),
            }
        }
        fn enter(&self, id: Id, to: Place) -> Result<Within, Closed> {
            self.0.enter(id, to)
        }
    }

    fn cast(id: u8, key: &Key, call: Option<u16>) -> Cast {
        let folder = std::env::temp_dir().join(format!("cast-door-{}-{id}", std::process::id()));
        let door = Arc::new(Mutex::new(None::<Door>));
        let behind = door.clone();
        let (node, _) = fake_with(setup(id, key, call), None, move |news| match news {
            News::Visited(visitor) => {
                let door = lock(&behind);
                door.as_ref().unwrap().receive(visitor, "the other one");
            }
            News::Changed => {
                if let Some(door) = &*lock(&behind) {
                    door.changed();
                }
            }
            _ => {}
        });
        let opened = Door::open(&folder, OfNode(node.mesh().clone())).unwrap();
        *lock(&door) = Some(opened);
        Cast { node, door, folder }
    }

    #[test]
    fn programs_meet_through_cast() {
        let key = Key::random().unwrap();
        let a = cast(1, &key, None);
        let b = cast(2, &key, Some(a.node.port()));
        let (them, seen) = channel();
        let _at_a = Visits::start(
            a.folder.clone(),
            Place::Projects,
            move |around| _ = them.send(around),
            |_| {},
        );
        wait_until("a hears of b", || {
            let around = seen.recv_timeout(Duration::from_secs(5)).unwrap();
            around.is_some_and(|around| around.near.iter().any(|pc| pc.name == "pc 2"))
        });
        let id = b.node.view().me;
        wait_until("b takes visits", || {
            visit(&a.folder, id, Place::Projects).err() == Some(Closed::NobodyHome)
        });
        let answers = |caller: Caller| {
            assert_eq!(caller.name, "the other one");
            let mut stream = caller.stream;
            let mut asked = [0; 5];
            stream.read_exact(&mut asked).unwrap();
            assert_eq!(&asked, b"hello");
            stream.write_all(b"and hello to you").unwrap();
        };
        let at_b = Visits::start(b.folder.clone(), Place::Projects, |_| {}, answers).unwrap();
        // Another program there, which is not for those who come for the projects.
        let deck = |caller: Caller| {
            let mut stream = caller.stream;
            stream.write_all(b"this is deck").unwrap();
        };
        let _deck_at_b = Visits::start(b.folder.clone(), Place::Deck, |_| {}, deck).unwrap();
        let mut stream = None;
        wait_until("the program at b is found", || {
            lock(&b.door)
                .as_ref()
                .is_some_and(|door| lock(&door.shared.watchers).len() == 2)
        });
        let mut heard = String::new();
        let mut deck = visit(&a.folder, id, Place::Deck).unwrap();
        deck.read_to_string(&mut heard).unwrap();
        assert_eq!(heard, "this is deck");
        stream.replace(visit(&a.folder, id, Place::Projects).unwrap());
        let mut stream = stream.unwrap();
        stream.write_all(b"hello").unwrap();
        let mut heard = String::new();
        stream.read_to_string(&mut heard).unwrap();
        assert_eq!(heard, "and hello to you");

        b.node
            .handle()
            .with(|steer| steer.allow(Id([1; 16]), Rights::of(7)));
        let refused = visit(&a.folder, id, Place::Projects).err();
        assert_eq!(refused, Some(Closed::NotAllowed));
        let refused = visit(&a.folder, id, Place::Deck).err();
        assert_eq!(refused, Some(Closed::NotAllowed));
        drop(at_b);
        // Cast ends, and the programs hear of it.
        drop(lock(&a.door).take());
        wait_until("a hears that Cast is gone", || {
            seen.recv_timeout(Duration::from_secs(8)).unwrap().is_none()
        });
        assert!(visit(&a.folder, id, Place::Projects).is_err());
        drop(lock(&b.door).take());
        for folder in [&a.folder, &b.folder] {
            // Only that the file is gone: another folder of that name would be somebody else's.
            assert!(fs::remove_dir(folder).is_ok());
        }
    }

    #[test]
    fn nobody_gets_in_without_the_secret() {
        let key = Key::random().unwrap();
        let cast = cast(3, &key, None);
        let text = fs::read_to_string(cast.folder.join(FILE)).unwrap();
        let port: u16 = text.split(' ').next().unwrap().parse().unwrap();
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        // Not even with the key of the PCs.
        assert!(link::open(stream, &key, true).is_err());
        drop(lock(&cast.door).take());
        fs::remove_dir(&cast.folder).unwrap();
    }
}
