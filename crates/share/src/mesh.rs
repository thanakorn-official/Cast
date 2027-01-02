//! Finds the other PCs with the same key and stays connected to all of them.
//!
//! Each PC calls out into its networks every few seconds. What it says looks random to those without the
//! key, and holds neither its name nor the key. PCs that a call does not reach, such as those behind a VPN,
//! are called by the address that the user typed.

use std::collections::{HashMap, HashSet};
use std::io;
use std::net::{
    IpAddr, Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream, ToSocketAddrs,
    UdpSocket,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::NetworkManagement::IpHelper::{GetIpAddrTable, MIB_IPADDRROW_XP};

use crate::key::Key;
use crate::link::{self, Reader, Writer};
use crate::visit::{self, Visitor, Within};
use crate::wire::{Closed, Id, Message, Place, Ticket};

/// Where the PCs listen, for calls and for connections.
pub const PORT: u16 = 45_991;
const CALL_EVERY: Duration = Duration::from_secs(3);
const DIAL: Duration = Duration::from_secs(2);
/// A PC from before is tried at every so many calls.
const FRIENDS_EVERY: u32 = 3;
/// So many addresses are kept for each.
const MOST_ADDRESSES: usize = 4;
const ALIVE_EVERY: Duration = Duration::from_secs(1);
/// How soon the threads notice that they are to end.
const TICK: Duration = Duration::from_millis(100);
/// From when this was a part of Cast.
const MARK: &[u8; 8] = b"CASTSHR1";
/// The mark, who calls, the port, and something random.
const CALL: usize = 8 + 16 + 2 + 8;
const TAG: usize = 16;
/// How long the other PC may take to connect to this one when it is asked to.
const CALLED_BACK: Duration = Duration::from_secs(5);
/// Those that have not shown yet that they have the key.
const MOST_STRANGERS: u64 = 16;

pub enum Event {
    Joined(Id, String),
    Said(Id, Message),
    Left(Id),
    /// One of those that are connected wants something that takes a connection of its own.
    Visited(Visitor),
}

pub struct Options {
    /// Where to listen: `UNSPECIFIED` for all networks. Then Windows asks the user once whether it may.
    pub at: Ipv4Addr,
    pub port: u16,
    /// Whether to call into the networks, and to listen for such calls.
    pub calls: bool,
    /// Names or addresses, with a port or without.
    pub addresses: Vec<String>,
    /// The PCs from before, by name or address. Many a network does not pass the calls on, and between PCs that know
    /// each other none is needed.
    pub friends: Vec<(Id, String)>,
}

struct Peer {
    number: u64,
    name: String,
    address: IpAddr,
    /// Where it takes visits, once it has said so.
    port: Option<u16>,
    run: u64,
    stream: TcpStream,
    out: Sender<Message>,
}

type Ends = (Reader, Writer);

struct Shared {
    me: Id,
    name: String,
    run: u64,
    key: Key,
    port: u16,
    on: Box<dyn Fn(Event) + Send + Sync>,
    peers: Mutex<HashMap<Id, Peer>>,
    /// Whom this PC is calling now.
    dialled: Mutex<HashSet<String>>,
    /// Who answered at an address that the user typed.
    known: Mutex<HashMap<String, Id>>,
    /// Where each PC from before may be, the newest first.
    friends: Mutex<HashMap<Id, Vec<String>>>,
    /// The connections that others were asked to make.
    awaited: Mutex<HashMap<Ticket, Sender<Ends>>>,
    numbers: AtomicU64,
    strangers: AtomicU64,
    over: AtomicBool,
}

pub struct Mesh {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

/// A PC that is connected.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Linked {
    pub id: Id,
    pub name: String,
    pub address: IpAddr,
}

type Work = Box<dyn FnOnce(&Arc<Shared>) + Send>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Mesh {
    /// `on` is called on other threads, and may use the mesh.
    pub fn start(
        me: Id,
        name: String,
        key: Key,
        options: Options,
        on: impl Fn(Event) + Send + Sync + 'static,
    ) -> io::Result<Mesh> {
        let listener = TcpListener::bind((options.at, options.port))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let mut run = [0; 8];
        getrandom::fill(&mut run).map_err(|e| io::Error::other(e.to_string()))?;
        let shared = Arc::new(Shared {
            me,
            name,
            run: u64::from_be_bytes(run),
            key,
            port,
            on: Box::new(on),
            peers: Mutex::default(),
            dialled: Mutex::default(),
            known: Mutex::default(),
            friends: Mutex::default(),
            awaited: Mutex::default(),
            numbers: AtomicU64::new(1),
            strangers: AtomicU64::new(0),
            over: AtomicBool::new(false),
        });
        for (id, address) in options.friends {
            shared.befriend(id, address);
        }
        let mut threads = Vec::new();
        let mut spawn = |work: Work| {
            let shared = shared.clone();
            threads.push(thread::spawn(move || work(&shared)));
        };
        spawn(Box::new(move |shared| accept(shared, &listener)));
        // Without it, the addresses that the user typed and those from before still work.
        let socket = if options.calls {
            hearing_socket(options.at, options.port).ok()
        } else {
            None
        };
        if let Some(socket) = socket.as_ref().and_then(|socket| socket.try_clone().ok()) {
            spawn(Box::new(move |shared| hear(shared, &socket)));
        }
        // Whoever cannot hear can still call, and is then connected to.
        let socket = socket.or_else(|| {
            let any = options.calls.then(|| hearing_socket(options.at, 0));
            any.and_then(Result::ok)
        });
        let (addresses, to) = (options.addresses, options.port);
        spawn(Box::new(move |shared| {
            call(shared, socket.as_ref(), &addresses, to)
        }));
        Ok(Mesh { shared, threads })
    }

    pub fn port(&self) -> u16 {
        self.shared.port
    }

    /// False if it is not connected.
    pub fn send(&self, to: Id, message: Message) -> bool {
        let peers = lock(&self.shared.peers);
        peers
            .get(&to)
            .is_some_and(|peer| peer.out.send(message).is_ok())
    }

    /// A connection to a program on another PC. Takes a few seconds at most.
    pub fn visit(&self, id: Id, to: Place) -> Result<TcpStream, Closed> {
        let (inside, outside) = visit::pair().map_err(|_| Closed::Away)?;
        let within = self.enter(id, to)?;
        within.lead_to(outside).map_err(|_| Closed::Away)?;
        Ok(inside)
    }

    /// Like `visit`, for a program that has a connection already.
    pub fn enter(&self, id: Id, to: Place) -> Result<Within, Closed> {
        self.shared.reach(id, to)
    }

    /// It is not looked for any more where it was.
    pub fn forget(&self, id: Id) {
        lock(&self.shared.friends).remove(&id);
    }

    pub fn has(&self, id: Id) -> bool {
        lock(&self.shared.peers).contains_key(&id)
    }

    pub fn linked(&self) -> Vec<Linked> {
        let peers = lock(&self.shared.peers);
        let mut linked: Vec<_> = peers
            .iter()
            .map(|(id, peer)| Linked {
                id: *id,
                name: peer.name.clone(),
                address: peer.address,
            })
            .collect();
        linked.sort_by_key(|peer| peer.id);
        linked
    }
}

impl Drop for Mesh {
    fn drop(&mut self) {
        self.shared.over.store(true, SeqCst);
        for (_, peer) in lock(&self.shared.peers).drain() {
            _ = peer.stream.shutdown(Shutdown::Both);
        }
        for thread in self.threads.drain(..) {
            _ = thread.join();
        }
    }
}

impl Shared {
    fn is_over(&self) -> bool {
        self.over.load(SeqCst)
    }

    fn befriend(&self, id: Id, address: String) {
        if id == self.me {
            return;
        }
        let mut friends = lock(&self.friends);
        let addresses = friends.entry(id).or_default();
        addresses.retain(|known| *known != address);
        addresses.insert(0, address);
        addresses.truncate(MOST_ADDRESSES);
    }

    /// Where a PC takes visits.
    fn door_of(&self, id: Id) -> Option<SocketAddr> {
        let peers = lock(&self.peers);
        let peer = peers.get(&id)?;
        Some(SocketAddr::new(peer.address, peer.port?))
    }

    fn reach(&self, id: Id, to: Place) -> Result<Within, Closed> {
        let door = self.door_of(id).ok_or(Closed::Away)?;
        let ends = TcpStream::connect_timeout(&door, DIAL)
            .and_then(|stream| link::open(stream, &self.key, true));
        // A firewall may let connections through in one direction only, and one of them is there.
        let ends = match ends {
            Ok(ends) => ends,
            Err(_) => self.be_called(id).ok_or(Closed::Away)?,
        };
        visit::knock(ends, self.me, to)
    }

    fn be_called(&self, id: Id) -> Option<Ends> {
        let mut ticket = Ticket::default();
        getrandom::fill(&mut ticket).ok()?;
        let (sender, called) = mpsc::channel();
        lock(&self.awaited).insert(ticket, sender);
        let peers = lock(&self.peers);
        let asked = peers.get(&id)?.out.send(Message::CallBack { ticket });
        drop(peers);
        let ends = asked.ok().and(called.recv_timeout(CALLED_BACK).ok());
        lock(&self.awaited).remove(&ticket);
        ends
    }

    /// Connects to a PC that cannot connect to this one, and waits for what it wants.
    fn call_back(&self, id: Id, ticket: Ticket) -> io::Result<()> {
        let door = self.door_of(id).ok_or(io::ErrorKind::NotFound)?;
        let stream = TcpStream::connect_timeout(&door, DIAL)?;
        let (mut reader, mut writer) = link::open(stream, &self.key, true)?;
        let (me, to) = (self.me, Place::Screen);
        writer.write(&[Message::Visit { id: me, to, ticket }])?;
        loop {
            if let Message::Visit { id: from, to, .. } = reader.read()? {
                if from == id {
                    self.visited(id, to, (reader, writer));
                }
                return Ok(());
            }
        }
    }

    fn visited(&self, id: Id, to: Place, (reader, writer): Ends) {
        let visitor = Visitor {
            id,
            to,
            reader,
            writer,
        };
        if lock(&self.peers).contains_key(&id) {
            (self.on)(Event::Visited(visitor));
        } else {
            visitor.refuse(Closed::Away);
        }
    }
}

fn accept(shared: &Arc<Shared>, listener: &TcpListener) {
    while !shared.is_over() {
        let Ok((stream, _)) = listener.accept() else {
            thread::sleep(TICK);
            continue;
        };
        if shared.strangers.fetch_add(1, SeqCst) >= MOST_STRANGERS {
            shared.strangers.fetch_sub(1, SeqCst);
            continue;
        }
        let shared = shared.clone();
        thread::spawn(move || {
            let came = stream
                .set_nonblocking(false)
                .and_then(|()| meet(&shared, stream, false));
            shared.strangers.fetch_sub(1, SeqCst);
            match came {
                Ok(Came::ToStay(met)) => stay(&shared, met),
                Ok(Came::ToVisit(id, to, ends)) => shared.visited(id, to, ends),
                Ok(Came::WhenCalled(ticket, ends)) => {
                    if let Some(caller) = lock(&shared.awaited).remove(&ticket) {
                        _ = caller.send(ends);
                    }
                }
                Err(_) => {}
            }
        });
    }
}

struct Met {
    id: Id,
    run: u64,
    name: String,
    stream: TcpStream,
    reader: Reader,
    writer: Writer,
}

/// Why somebody connects.
enum Came {
    ToStay(Met),
    ToVisit(Id, Place, Ends),
    /// This PC has asked for it.
    WhenCalled(Ticket, Ends),
}

fn meet(shared: &Shared, stream: TcpStream, calls: bool) -> io::Result<Came> {
    let (mut reader, mut writer) = link::open(stream.try_clone()?, &shared.key, calls)?;
    writer.write(&[Message::Hello {
        id: shared.me,
        run: shared.run,
        name: shared.name.clone(),
    }])?;
    let (id, run, name) = match reader.read()? {
        Message::Hello { id, run, name } => (id, run, name),
        Message::Visit { id, to, ticket } if !calls => {
            let ends = (reader, writer);
            return Ok(if ticket == Ticket::default() {
                Came::ToVisit(id, to, ends)
            } else {
                Came::WhenCalled(ticket, ends)
            });
        }
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    Ok(Came::ToStay(Met {
        id,
        run,
        name,
        stream,
        reader,
        writer,
    }))
}

/// Reads what the other PC says until the connection ends.
fn stay(shared: &Arc<Shared>, mut met: Met) {
    let id = met.id;
    // This PC, at an address of its own.
    if id == shared.me {
        return;
    }
    let Ok(address) = met.stream.peer_addr() else {
        return;
    };
    // Both may call each other at once, or by several addresses. The one with the smaller id picks the
    // connection that stays, and says something on it; the other one waits for that.
    let decides = shared.me < id;
    if !decides && met.reader.read().is_err() {
        return;
    }
    let number = shared.numbers.fetch_add(1, SeqCst);
    let (out, messages) = mpsc::channel();
    let mut peers = lock(&shared.peers);
    // With another `run` it began anew, and this PC has not noticed yet that the old connection is dead.
    let is_there = |peer: &Peer| peer.run == met.run;
    if shared.is_over() || (decides && peers.get(&id).is_some_and(is_there)) {
        return;
    }
    _ = out.send(Message::Listens { port: shared.port });
    let peer = Peer {
        number,
        name: met.name.clone(),
        address: address.ip(),
        port: None,
        run: met.run,
        stream: met.stream,
        out,
    };
    let old = peers.insert(id, peer);
    drop(peers);
    if let Some(old) = old {
        _ = old.stream.shutdown(Shutdown::Both);
        (shared.on)(Event::Left(id));
    }
    if decides {
        // If it fails, reading fails as well.
        _ = met.writer.write(&[Message::Alive]);
    }
    let mut writer = met.writer;
    thread::spawn(move || write(&mut writer, &messages));
    (shared.on)(Event::Joined(id, met.name));
    let mut reader = met.reader;
    while let Ok(message) = reader.read() {
        match message {
            Message::Alive => {}
            Message::Listens { port } => {
                let mut peers = lock(&shared.peers);
                if let Some(peer) = peers.get_mut(&id).filter(|peer| peer.number == number) {
                    peer.port = Some(port);
                    let address = SocketAddr::new(peer.address, port).to_string();
                    drop(peers);
                    shared.befriend(id, address);
                }
            }
            Message::CallBack { ticket } => {
                let shared = shared.clone();
                thread::spawn(move || shared.call_back(id, ticket));
            }
            message => (shared.on)(Event::Said(id, message)),
        }
    }
    let mut peers = lock(&shared.peers);
    let is_mine = peers.get(&id).is_some_and(|peer| peer.number == number);
    if is_mine && let Some(peer) = peers.remove(&id) {
        drop(peers);
        _ = peer.stream.shutdown(Shutdown::Both);
        (shared.on)(Event::Left(id));
    }
}

/// Ends with the connection, or when nobody can send to it any more.
fn write(writer: &mut Writer, messages: &Receiver<Message>) {
    loop {
        let first = match messages.recv_timeout(ALIVE_EVERY) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => Message::Alive,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let batch = merged(std::iter::once(first).chain(messages.try_iter()));
        if writer.write(&batch).is_err() {
            return;
        }
    }
}

/// Mice report up to 8000 times a second. Movements that wait together become one.
fn merged(messages: impl Iterator<Item = Message>) -> Vec<Message> {
    let mut batch: Vec<Message> = Vec::new();
    for message in messages {
        if let (Some(Message::Move { dx, dy }), Message::Move { dx: x, dy: y }) =
            (batch.last_mut(), &message)
            && let (Some(both_x), Some(both_y)) = (dx.checked_add(*x), dy.checked_add(*y))
        {
            (*dx, *dy) = (both_x, both_y);
            continue;
        }
        batch.push(message);
    }
    batch
}

fn dial(shared: &Arc<Shared>, who: String, to: impl FnOnce() -> Vec<SocketAddr> + Send + 'static) {
    if !lock(&shared.dialled).insert(who.clone()) {
        return;
    }
    let shared = shared.clone();
    thread::spawn(move || {
        let stream = (to().iter()).find_map(|to| TcpStream::connect_timeout(to, DIAL).ok());
        let came = stream.and_then(|stream| meet(&shared, stream, true).ok());
        let met = came.and_then(|came| match came {
            Came::ToStay(met) => Some(met),
            _ => None,
        });
        if let Some(met) = &met {
            lock(&shared.known).insert(who.clone(), met.id);
        }
        lock(&shared.dialled).remove(&who);
        if let Some(met) = met {
            stay(&shared, met);
        }
    });
}

// ---- Calling into the networks ----

fn hearing_socket(at: Ipv4Addr, port: u16) -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind((at, port))?;
    socket.set_broadcast(true)?;
    socket.set_read_timeout(Some(TICK * 3))?;
    Ok(socket)
}

fn a_call(shared: &Shared) -> Option<Vec<u8>> {
    let mut call = MARK.to_vec();
    call.extend(shared.me.0);
    call.extend(shared.port.to_be_bytes());
    let mut random = [0; 8];
    getrandom::fill(&mut random).ok()?;
    call.extend(random);
    let tag = shared.key.sign(&call);
    call.extend(&tag[..TAG]);
    Some(call)
}

/// Who calls, and the port to connect to. `None` if the caller has another key.
fn understood(key: &Key, call: &[u8]) -> Option<(Id, u16)> {
    let (call, tag) = call.split_at_checked(CALL)?;
    let is_ours = call.starts_with(MARK) && tag.len() == TAG && key.is_signed(call, tag);
    let id = Id(call[8..24].try_into().ok().filter(|_| is_ours)?);
    Some((id, u16::from_be_bytes([call[24], call[25]])))
}

fn hear(shared: &Arc<Shared>, socket: &UdpSocket) {
    let mut buffer = [0; 128];
    while !shared.is_over() {
        let Ok((length, from)) = socket.recv_from(&mut buffer) else {
            // Windows also reports here that nobody listened to a call of this PC.
            continue;
        };
        let Some((id, port)) = understood(&shared.key, &buffer[..length]) else {
            continue;
        };
        if id != shared.me && !lock(&shared.peers).contains_key(&id) {
            let to = SocketAddr::new(from.ip(), port);
            dial(shared, to.to_string(), move || vec![to]);
        }
    }
}

fn call(shared: &Arc<Shared>, socket: Option<&UdpSocket>, addresses: &[String], port: u16) {
    let mut next = Instant::now();
    let mut calls = 0u32;
    while !shared.is_over() {
        if Instant::now() < next {
            thread::sleep(TICK);
            continue;
        }
        next = Instant::now() + CALL_EVERY;
        if calls.is_multiple_of(FRIENDS_EVERY) {
            look_for_friends(shared);
        }
        calls = calls.wrapping_add(1);
        if let (Some(socket), Some(call)) = (socket, a_call(shared)) {
            for network in networks() {
                _ = socket.send_to(&call, SocketAddrV4::new(network, port));
            }
        }
        for address in addresses {
            let known = lock(&shared.known).get(address).copied();
            let is_done = |id| id == shared.me || lock(&shared.peers).contains_key(&id);
            if known.is_some_and(is_done) {
                continue;
            }
            let address = address.clone();
            dial(shared, address.clone(), move || resolve(&address));
        }
    }
}

fn look_for_friends(shared: &Arc<Shared>) {
    let friends = lock(&shared.friends).clone();
    for (id, addresses) in friends {
        if lock(&shared.peers).contains_key(&id) {
            continue;
        }
        for address in addresses {
            dial(shared, address.clone(), move || resolve(&address));
        }
    }
}

/// Without a port, it is `PORT`. A name may stand for several: a PC is in a network of each program for virtual ones.
fn resolve(address: &str) -> Vec<SocketAddr> {
    let found = |list: io::Result<std::vec::IntoIter<SocketAddr>>| {
        // This PC listens on the old kind of address only.
        let list: Vec<_> = list.ok()?.filter(SocketAddr::is_ipv4).collect();
        (!list.is_empty()).then_some(list)
    };
    found(address.to_socket_addrs())
        .or_else(|| found((address, PORT).to_socket_addrs()))
        .unwrap_or_default()
}

/// The address that reaches everyone, for each network this PC is in. A cable between two PCs is one, too.
fn networks() -> Vec<Ipv4Addr> {
    let mut size = 0;
    unsafe { GetIpAddrTable(None, &mut size, false) };
    // One more row than Windows says, in case a network comes up meanwhile.
    let row = size_of::<MIB_IPADDRROW_XP>();
    let mut table = vec![0u32; (size as usize + row).div_ceil(4)];
    size = (table.len() * 4) as u32;
    let result = unsafe { GetIpAddrTable(Some(table.as_mut_ptr().cast()), &mut size, false) };
    if result != 0 {
        return vec![Ipv4Addr::BROADCAST];
    }
    let (count, rows) = (table[0] as usize, &table[1..]);
    let rows = rows.chunks_exact(row / 4).take(count);
    // Address, interface and mask come first in each row, the numbers as they go over the network.
    let networks = rows.map(|row| (row[0].to_ne_bytes(), row[2].to_ne_bytes()));
    let mut reached: Vec<_> = networks
        .filter_map(|(address, mask)| everyone(address.into(), mask.into()))
        .collect();
    reached.sort();
    reached.dedup();
    reached
}

fn everyone(address: Ipv4Addr, mask: Ipv4Addr) -> Option<Ipv4Addr> {
    let is_network = !address.is_loopback() && !address.is_unspecified();
    // There is nobody else in a network of one.
    let has_others = u32::from(mask) < u32::MAX - 1;
    (is_network && has_others).then(|| Ipv4Addr::from(u32::from(address) | !u32::from(mask)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    const A: Id = Id([1; 16]);
    const B: Id = Id([2; 16]);

    #[derive(Debug, PartialEq)]
    enum Saw {
        Joined(Id, String),
        Said(Id, Message),
        Left(Id),
    }

    fn start(me: Id, key: &Key, port: u16, addresses: &[u16]) -> (Mesh, Receiver<Saw>) {
        start_with(me, key, port, addresses, &[])
    }

    fn start_with(
        me: Id,
        key: &Key,
        port: u16,
        addresses: &[u16],
        friends: &[(Id, String)],
    ) -> (Mesh, Receiver<Saw>) {
        let (sender, events) = mpsc::channel();
        let sender = Mutex::new(sender);
        let options = Options {
            at: Ipv4Addr::LOCALHOST,
            port,
            calls: false,
            addresses: addresses
                .iter()
                .map(|port| format!("127.0.0.1:{port}"))
                .collect(),
            friends: friends.to_vec(),
        };
        let mesh = Mesh::start(
            me,
            format!("pc {}", me.0[0]),
            key.clone(),
            options,
            move |event| {
                let saw = match event {
                    Event::Joined(id, name) => Saw::Joined(id, name),
                    Event::Said(id, message) => Saw::Said(id, message),
                    Event::Left(id) => Saw::Left(id),
                    Event::Visited(visitor) => {
                        match visitor.to {
                            Place::Screen => echo(visitor.welcome().unwrap()),
                            Place::Projects | Place::Deck => visitor.refuse(Closed::NotAllowed),
                        }
                        return;
                    }
                };
                _ = lock(&sender).send(saw);
            },
        );
        (mesh.unwrap(), events)
    }

    /// Says everything once more, until the visitor has said all.
    fn echo(mut stream: TcpStream) {
        thread::spawn(move || {
            io::copy(&mut stream.try_clone().unwrap(), &mut stream).unwrap();
            stream.shutdown(Shutdown::Write).unwrap();
        });
    }

    fn hears_an_echo(mut stream: TcpStream) {
        // More than fits in one part, and than the network holds.
        let said: Vec<u8> = (0..3_000_000u32).map(|n| (n % 251) as u8).collect();
        let mut heard = Vec::new();
        thread::scope(|scope| {
            let mut out = stream.try_clone().unwrap();
            let said = &said;
            scope.spawn(move || {
                out.write_all(said).unwrap();
                out.shutdown(Shutdown::Write).unwrap();
            });
            stream.read_to_end(&mut heard).unwrap();
        });
        assert!(heard == said);
    }

    fn until_visits(mesh: &Mesh, id: Id) {
        while mesh.shared.door_of(id).is_none() {
            thread::sleep(TICK);
        }
    }

    #[test]
    fn a_visit_is_a_connection_of_its_own() {
        let key = Key::random().unwrap();
        let (a, seen_by_a) = start(A, &key, 0, &[]);
        let (b, seen_by_b) = start(B, &key, 0, &[a.port()]);
        next(&seen_by_a);
        next(&seen_by_b);
        until_visits(&a, B);
        until_visits(&b, A);
        hears_an_echo(a.visit(B, Place::Screen).unwrap());
        hears_an_echo(b.visit(A, Place::Screen).unwrap());
        let refused = |visit: Result<TcpStream, Closed>| visit.unwrap_err();
        assert_eq!(refused(a.visit(B, Place::Projects)), Closed::NotAllowed);
        assert_eq!(refused(a.visit(A, Place::Screen)), Closed::Away);
        // Nobody says anything for longer than a dead connection would last.
        let mut quiet = a.visit(B, Place::Screen).unwrap();
        thread::sleep(link::SILENCE + Duration::from_secs(1));
        quiet.write_all(b"still there").unwrap();
        let mut heard = [0; 11];
        quiet.read_exact(&mut heard).unwrap();
        assert_eq!(&heard, b"still there");
        drop(b);
        assert_eq!(next(&seen_by_a), Saw::Left(B));
        assert_eq!(refused(a.visit(B, Place::Screen)), Closed::Away);
    }

    #[test]
    fn a_pc_behind_a_firewall_is_asked_to_connect_itself() {
        let key = Key::random().unwrap();
        let (a, seen_by_a) = start(A, &key, 0, &[]);
        let (b, seen_by_b) = start(B, &key, 0, &[a.port()]);
        next(&seen_by_a);
        next(&seen_by_b);
        until_visits(&a, B);
        until_visits(&b, A);
        // Nobody listens there, as if something kept the connection away.
        let nowhere = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = nowhere.local_addr().unwrap().port();
        drop(nowhere);
        lock(&a.shared.peers).get_mut(&B).unwrap().port = Some(port);
        hears_an_echo(a.visit(B, Place::Screen).unwrap());
        assert!(lock(&a.shared.awaited).is_empty());
    }

    #[test]
    fn only_those_that_are_connected_may_visit() {
        let key = Key::random().unwrap();
        let (a, _events) = start(A, &key, 0, &[]);
        let knock = |key: &Key| {
            let stream = TcpStream::connect(("127.0.0.1", a.port())).unwrap();
            let ends = link::open(stream, key, true).ok()?;
            Some(visit::knock(ends, B, Place::Screen).err().unwrap())
        };
        assert_eq!(knock(&key), Some(Closed::Away));
        assert_eq!(knock(&Key::random().unwrap()), None);
    }

    fn next(events: &Receiver<Saw>) -> Saw {
        events
            .recv_timeout(Duration::from_secs(15))
            .expect("something happens")
    }

    #[test]
    fn two_pcs_find_each_other_talk_and_come_back() {
        let key = Key::random().unwrap();
        let (a, seen_by_a) = start(A, &key, 0, &[]);
        let (b, seen_by_b) = start(B, &key, 0, &[a.port()]);
        assert_eq!(next(&seen_by_a), Saw::Joined(B, "pc 2".into()));
        assert_eq!(next(&seen_by_b), Saw::Joined(A, "pc 1".into()));
        assert!(b.send(A, Message::Leave) && !b.send(B, Message::Leave));
        assert_eq!(next(&seen_by_a), Saw::Said(B, Message::Leave));
        assert_eq!(a.linked()[0].name, "pc 2");
        // It is there for longer than a silent connection would be.
        thread::sleep(link::SILENCE + Duration::from_secs(1));
        assert!(a.has(B) && b.has(A));

        drop(b);
        assert_eq!(next(&seen_by_a), Saw::Left(B));
        let (_b, seen_by_b) = start(B, &key, 0, &[a.port()]);
        assert_eq!(next(&seen_by_a), Saw::Joined(B, "pc 2".into()));
        assert_eq!(next(&seen_by_b), Saw::Joined(A, "pc 1".into()));
    }

    /// A port that is free now.
    fn free() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    /// No call gets through here, as in many a network.
    #[test]
    fn a_pc_from_before_is_found_where_it_was() {
        let key = Key::random().unwrap();
        let at_a = free();
        let (a, _events) = start(A, &key, at_a, &[]);
        // One address is out of date, and one is that of this PC.
        let friends = [
            (A, format!("127.0.0.1:{at_a}")),
            (A, format!("127.0.0.1:{}", free())),
            (B, "127.0.0.1:1".into()),
        ];
        let (b, seen_by_b) = start_with(B, &key, 0, &[], &friends);
        assert_eq!(next(&seen_by_b), Saw::Joined(A, "pc 1".into()));
        drop(a);
        assert_eq!(next(&seen_by_b), Saw::Left(A));
        let (a, seen_by_a) = start(A, &key, at_a, &[]);
        assert_eq!(next(&seen_by_b), Saw::Joined(A, "pc 1".into()));
        next(&seen_by_a);
        // It has come by itself, and is looked for from here as well, until it is forgotten.
        let at_b = format!("127.0.0.1:{}", b.port());
        let is_known = || lock(&a.shared.friends).get(&B) == Some(&vec![at_b.clone()]);
        assert!((0..100).any(|_| {
            thread::sleep(Duration::from_millis(20));
            is_known()
        }));
        b.forget(A);
        assert!(lock(&b.shared.friends).is_empty());
    }

    #[test]
    fn two_that_call_each_other_keep_one_connection() {
        let key = Key::random().unwrap();
        let (at_a, at_b) = (free(), free());
        let (a, seen_by_a) = start(A, &key, at_a, &[at_b]);
        let (b, seen_by_b) = start(B, &key, at_b, &[at_a]);
        next(&seen_by_a);
        next(&seen_by_b);
        thread::sleep(CALL_EVERY + Duration::from_secs(1));
        // Settled: both can still talk.
        while seen_by_a.try_recv().is_ok() {}
        while seen_by_b.try_recv().is_ok() {}
        assert!(a.send(B, Message::Leave) && b.send(A, Message::Leave));
        assert_eq!(next(&seen_by_a), Saw::Said(B, Message::Leave));
        assert_eq!(next(&seen_by_b), Saw::Said(A, Message::Leave));
        assert!(seen_by_a.try_recv().is_err() && seen_by_b.try_recv().is_err());
    }

    #[test]
    fn without_the_key_nobody_gets_in() {
        let (a, seen_by_a) = start(A, &Key::random().unwrap(), 0, &[]);
        let (_b, seen_by_b) = start(B, &Key::random().unwrap(), 0, &[a.port()]);
        assert!(seen_by_a.recv_timeout(Duration::from_secs(4)).is_err());
        assert!(seen_by_b.try_recv().is_err());
    }

    #[test]
    fn a_pc_that_calls_is_found_without_an_address() {
        let key = Key::random().unwrap();
        let (a, seen_by_a) = start(A, &key, 0, &[]);
        let (b, _events) = start(B, &key, 0, &[]);
        let socket = hearing_socket(Ipv4Addr::LOCALHOST, 0).unwrap();
        let to = socket.local_addr().unwrap();
        let shared = a.shared.clone();
        let hears = thread::spawn(move || hear(&shared, &socket));
        let from = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        // Its own call, which comes back to it, and nonsense.
        from.send_to(&a_call(&a.shared).unwrap(), to).unwrap();
        from.send_to(b"CASTSHR1 but nothing else", to).unwrap();
        assert!(seen_by_a.recv_timeout(Duration::from_millis(500)).is_err());
        from.send_to(&a_call(&b.shared).unwrap(), to).unwrap();
        assert_eq!(next(&seen_by_a), Saw::Joined(B, "pc 2".into()));
        drop(a);
        hears.join().unwrap();
    }

    #[test]
    fn a_call_tells_nothing_to_strangers() {
        let key = Key::random().unwrap();
        let (a, _events) = start(A, &key, 0, &[]);
        let call = a_call(&a.shared).unwrap();
        assert_eq!(understood(&key, &call), Some((A, a.port())));
        assert_eq!(understood(&Key::random().unwrap(), &call), None);
        assert_ne!(a_call(&a.shared), Some(call.clone()));
        let mut changed = call.clone();
        changed[24] ^= 1;
        assert_eq!(understood(&key, &changed), None);
        for length in 0..call.len() {
            assert_eq!(understood(&key, &call[..length]), None);
        }
    }

    #[test]
    fn movements_that_wait_become_one() {
        let step = |dx, dy| Message::Move { dx, dy };
        let click = Message::Button {
            button: 0,
            down: true,
        };
        let batch = merged([step(1, 2), step(3, -5), click.clone(), step(1, 1)].into_iter());
        assert_eq!(batch, [step(4, -3), click, step(1, 1)]);
        let far = merged([step(i16::MAX, 0), step(1, 0)].into_iter());
        assert_eq!(far.len(), 2);
    }

    #[test]
    fn a_call_goes_to_everyone_in_the_network() {
        let ip = |text: &str| text.parse::<Ipv4Addr>().unwrap();
        assert_eq!(
            everyone(ip("192.168.1.7"), ip("255.255.255.0")),
            Some(ip("192.168.1.255"))
        );
        assert_eq!(
            everyone(ip("169.254.3.4"), ip("255.255.0.0")),
            Some(ip("169.254.255.255"))
        );
        assert_eq!(everyone(ip("127.0.0.1"), ip("255.0.0.0")), None);
        // Tailscale gives each PC a network of its own.
        assert_eq!(everyone(ip("100.64.0.9"), ip("255.255.255.255")), None);
        assert!(networks().iter().all(|network| !network.is_loopback()));
        assert_eq!(resolve("127.0.0.1"), [([127, 0, 0, 1], PORT).into()]);
        assert_eq!(resolve("127.0.0.1:9"), [([127, 0, 0, 1], 9).into()]);
        assert_eq!(resolve("no such name.invalid"), []);
    }
}
