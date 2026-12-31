//! Shows the screen on one device: opens the app there, sends it frames, and measures.

use std::collections::VecDeque;
use std::fmt;
use std::hint::black_box;
use std::io::{self, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::os::windows::io::AsRawSocket;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail, ensure};
use castnoah_proto::viewer::is_real_size;
use castnoah_proto::{Message, VERSION, read_message, write_message};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::System::IO::CancelIoEx;

use crate::adb::{Adb, AdbError, DeviceState};
use crate::alarm::Alarm;
use crate::asleep::Awake;
use crate::encoder::EncodedFrame;
use crate::gate::FrameGate;
use crate::hand;
use crate::layout::encode_size;
use crate::patience::Patience;
use crate::say;
use crate::screen::{ExtendedDisplay, Screen};
use crate::stats::{DeviceClock, Sample, Stats, StatsSnapshot};
use crate::touch::{self, Aim, Command, Target};
use crate::vdd::Unfitted;
use crate::words::Words;

/// How many pictures a second a device gets that shows this many or does not say.
pub const FPS: u32 = 60;
/// Fewer than the slowest screens show would not look like motion, and more than this nobody sees.
const FPS_RANGE: std::ops::RangeInclusive<u32> = 30..=144;
/// What a decoder has to manage at most: H.264 up to level 5.2, in blocks of 16x16 pixels.
const BLOCKS_PER_SECOND: u32 = 2_073_600;
/// The first launch after an install took 6.9 s on one phone.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a program that connects may take to say who it is.
const HELLO_TIMEOUT: Duration = Duration::from_secs(2);
/// For `adb` to notice that a device is gone, after its connection has closed.
const UNPLUG_TIMEOUT: Duration = Duration::from_secs(1);
/// Header, version, token, width, height and refresh rate.
const HELLO_LEN: usize = 5 + 2 + 16 + 4 + 4 + 4;
const TICK: Duration = Duration::from_secs(1);
/// A device that says nothing for this long, or takes nothing, is lost.
const SILENCE: Duration = Duration::from_secs(3);
/// A device that answers but has shown nothing of what it got for this long needs a new decoder.
const STUCK: Duration = Duration::from_secs(4);
/// How often it gets one in a row.
const REVIVALS: u32 = 3;
/// A still picture is sent this often. A decoder may hold on to the last ones, but not to all.
const UNSHOWN: usize = 5;

/// Far more frames than a device can hold. Only one that never shows any gets here.
const MAX_SENT: usize = 256;

const GO_AGAIN: Words = Words("แล้วกด \"เริ่ม\" อีกครั้ง", "then press \"Start\" again");
/// For errors that the user can do nothing else about.
const UNEXPECTED: Words = Words(
    "Cast ทำงานผิดพลาด ปิดแล้วเปิดโปรแกรมใหม่ แล้วกด \"เริ่ม\" อีกครั้ง",
    "Something went wrong in Cast. Close and reopen it, then press \"Start\" again",
);

/// What the device shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ScreenMode {
    /// The same as the primary display.
    #[default]
    Mirror,
    /// A display of its own, beside the others.
    Extend,
    /// The only display of the PC. The others are off meanwhile, such as one that is broken, or
    /// one that was unplugged and that Windows still draws on.
    Main,
}

impl ScreenMode {
    /// Whether it takes a display of our own.
    pub fn adds_display(self) -> bool {
        self != ScreenMode::Mirror
    }
}

/// How many pictures a second to send to a device that shows `hz`.
fn frame_rate(picture: (u32, u32), hz: u32) -> u32 {
    let blocks = picture.0.div_ceil(16) * picture.1.div_ceil(16);
    let hz = if hz == 0 { FPS } else { hz };
    let most = BLOCKS_PER_SECOND / blocks.max(1);
    hz.min(most).clamp(*FPS_RANGE.start(), *FPS_RANGE.end())
}

/// Where the frames come from. Errors are shown to the user, so they are in Thai.
/// `configure` and `check` may take several seconds.
pub trait FrameSource: Send {
    /// Sets the size of the encoded picture, and how many a second there will be at most. The
    /// next frame is a keyframe.
    fn configure(&mut self, out: (u32, u32), fps: u32) -> anyhow::Result<()>;
    /// `wake` is to be called, from any thread, whenever there is a new image. Called once,
    /// before anything else.
    fn on_new_frame(&mut self, wake: Box<dyn Fn() + Send + Sync>);
    /// When the newest image was captured, unless that one has been encoded already.
    fn new_frame(&mut self) -> Option<Instant>;
    /// Encodes the newest image, new or not. Returns at least one frame. `sharpen` asks for a
    /// keyframe, because the image has been still for a while.
    fn encode(&mut self, sharpen: bool) -> anyhow::Result<Vec<EncodedFrame>>;
    /// Fails if no new images can come any more. Called about once a second.
    fn check(&mut self) -> anyhow::Result<()>;
    /// The `HMONITOR` of the display in the picture, for touches. `None` if they are to do
    /// nothing.
    fn monitor(&self) -> Option<isize> {
        None
    }
    /// Whether the pointer is to be in the picture. Called now and then, whether it changes or not.
    fn show_pointer(&mut self, _on: bool) {}
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SessionState {
    #[default]
    Connecting,
    Streaming,
    /// The app is in the background.
    Paused,
    /// With a text for the user, in Thai, unless it was asked to stop.
    Ended(Option<String>),
}

/// How the connection to the device can end from its side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
    /// By the app, or because the device is gone.
    Closed,
    Silent,
    /// Something else than our app answers, or another version of it.
    Garbled,
}

impl fmt::Display for Lost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&match self {
            Lost::Closed => say!(
                "แอปบนอุปกรณ์ถูกปิดแล้ว กด \"เริ่ม\" เพื่อแสดงภาพอีกครั้ง",
                "The app on the device was closed. Press \"Start\" to show the screen again"
            ),
            Lost::Silent => say!(
                "อุปกรณ์ไม่ตอบเกิน 3 วินาที ตรวจสาย USB {GO_AGAIN}",
                "The device has not answered for 3 seconds. Check the USB cable, {GO_AGAIN}"
            ),
            Lost::Garbled => say!(
                "แอปบนอุปกรณ์ส่งข้อมูลที่อ่านไม่ได้ ถอนการติดตั้ง Cast บนอุปกรณ์ {GO_AGAIN}",
                "The app on the device sent something unreadable. Uninstall Cast on the device, {GO_AGAIN}"
            ),
        })
    }
}

impl std::error::Error for Lost {}

impl From<io::Error> for Lost {
    fn from(e: io::Error) -> Lost {
        match e.kind() {
            ErrorKind::InvalidData => Lost::Garbled,
            ErrorKind::TimedOut | ErrorKind::WouldBlock => Lost::Silent,
            _ => Lost::Closed,
        }
    }
}

/// What a running session shows to other threads.
#[derive(Default)]
pub struct Shared {
    state: Mutex<SessionState>,
    stats: Mutex<Stats>,
    /// The connection, while frames are sent over it.
    stream: Mutex<Option<TcpStream>>,
}

impl Shared {
    pub fn state(&self) -> SessionState {
        lock(&self.state).clone()
    }

    fn set_state(&self, state: SessionState) {
        *lock(&self.state) = state;
    }

    /// Covers the last few seconds.
    pub fn stats(&self) -> StatsSnapshot {
        lock(&self.stats).snapshot(Instant::now())
    }

    /// Keeps every sample from now on, for `history`.
    pub fn keep_history(&self) {
        lock(&self.stats).keep_history();
    }

    pub fn history(&self) -> Vec<Sample> {
        lock(&self.stats).history().to_vec()
    }

    /// Makes `run_stream` look at its `patience` at once, even if it is stuck in a write.
    pub fn interrupt(&self) {
        if let Some(stream) = &*lock(&self.stream) {
            // Both fail only if there is nothing left to end. Shutting down makes every later
            // read and write fail, but on Windows it does not end one that is waiting.
            _ = stream.shutdown(Shutdown::Both);
            _ = unsafe { CancelIoEx(HANDLE(stream.as_raw_socket() as _), None) };
        }
    }
}

/// Nothing here is left half changed by a panic.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- Connecting ----

/// An app that has connected.
#[derive(Debug)]
pub struct Caller {
    pub stream: TcpStream,
    /// The width and height of its window.
    pub size: (u32, u32),
    /// How often its screen can show another picture in a second.
    pub hz: u32,
}

/// Waits for the app that knows `token`, and returns its connection and what it has said.
/// Nobody else gets a single byte, and nobody can keep the app waiting.
pub fn accept_device(
    listener: &TcpListener,
    token: &[u8; 16],
    timeout: Duration,
) -> anyhow::Result<Caller> {
    accept_unless(&Patience::default(), listener, token, timeout)?.context("not stopped")
}

/// `accept_device`, but returns `None` soon after a stop.
fn accept_unless(
    patience: &Patience,
    listener: &TcpListener,
    token: &[u8; 16],
    timeout: Duration,
) -> anyhow::Result<Option<Caller>> {
    const POLL: Duration = Duration::from_millis(10);
    listener.set_nonblocking(true).context(UNEXPECTED)?;
    let deadline = Instant::now() + timeout;
    let mut callers: Vec<Stranger> = Vec::new();
    while !patience.is_stopped() {
        match listener.accept() {
            Ok((stream, _)) => {
                callers.extend(Stranger::new(stream));
                // There may be more of them.
                continue;
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            // Somebody hung up before it was their turn.
            Err(e) if e.kind() == ErrorKind::ConnectionReset => {}
            Err(e) => return Err(e).context(UNEXPECTED),
        }
        let mut waiting = Vec::new();
        for mut caller in callers {
            match caller.listen(token) {
                Greeting::Right { size, hz } => {
                    let stream = caller.stream;
                    stream.set_nonblocking(false).context(UNEXPECTED)?;
                    return Ok(Some(Caller { stream, size, hz }));
                }
                Greeting::Unfinished => waiting.push(caller),
                Greeting::Wrong => {}
            }
        }
        callers = waiting;
        ensure!(
            Instant::now() < deadline,
            say!(
                "แอปบนอุปกรณ์ไม่ได้ต่อกลับมาภายใน {} วินาที ปลดล็อกหน้าจออุปกรณ์ {GO_AGAIN}",
                "The app on the device did not answer within {} seconds. Unlock the device, {GO_AGAIN}",
                timeout.as_secs()
            )
        );
        thread::sleep(POLL);
    }
    Ok(None)
}

/// Somebody who connected and has not yet said who it is.
struct Stranger {
    stream: TcpStream,
    since: Instant,
    /// Never more than the greeting, because what follows is for the session.
    greeting: [u8; HELLO_LEN],
    received: usize,
}

enum Greeting {
    Unfinished,
    Wrong,
    /// The window's width and height, and the refresh rate.
    Right {
        size: (u32, u32),
        hz: u32,
    },
}

impl Stranger {
    fn new(stream: TcpStream) -> io::Result<Stranger> {
        stream.set_nonblocking(true)?;
        Ok(Stranger {
            stream,
            since: Instant::now(),
            greeting: [0; HELLO_LEN],
            received: 0,
        })
    }

    /// Takes what has arrived, without waiting for more.
    fn listen(&mut self, token: &[u8; 16]) -> Greeting {
        while self.received < HELLO_LEN {
            match self.stream.read(&mut self.greeting[self.received..]) {
                Ok(0) => return Greeting::Wrong,
                Ok(n) => self.received += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    return if self.since.elapsed() < HELLO_TIMEOUT {
                        Greeting::Unfinished
                    } else {
                        Greeting::Wrong
                    };
                }
                Err(_) => return Greeting::Wrong,
            }
        }
        match read_message(&mut &self.greeting[..]) {
            Ok(Message::Hello {
                version: VERSION,
                token: theirs,
                width,
                height,
                hz,
            }) if same(&theirs, token) => Greeting::Right {
                size: (width, height),
                hz,
            },
            _ => Greeting::Wrong,
        }
    }
}

/// Takes equally long wherever the difference is, so that it cannot be found by guessing.
fn same(a: &[u8; 16], b: &[u8; 16]) -> bool {
    let difference = a.iter().zip(b).fold(0, |all, (a, b)| all | (a ^ b));
    black_box(difference) == 0
}

fn random_token() -> anyhow::Result<[u8; 16]> {
    let mut token = [0; 16];
    unsafe { BCryptGenRandom(None, &mut token, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }
        .ok()
        .context(Words(
            "Windows สุ่มรหัสให้ไม่ได้ รีสตาร์ตคอม (เลือก Restart ไม่ใช่ปิดแล้วเปิด) แล้วลองอีกครั้ง",
            "Windows did not make a random code. Restart the PC (choose Restart, not off and on) and try again",
        ))?;
    Ok(token)
}

// ---- Streaming ----

/// Sends frames from what `open_source` returns to a device whose window has `size` and whose
/// screen shows `hz` pictures a second, until something fails or `patience` is told to stop. If `size` is no real size, it first waits for
/// one that is. After a stop, call `Shared::interrupt` so that it is seen at once.
///
/// `patience` also learns when the device is lost. It is for whatever the source waits for,
/// because the connection is not looked at while one of its functions runs.
pub fn run_stream(
    stream: TcpStream,
    size: (u32, u32),
    hz: u32,
    open_source: impl FnOnce(&Patience) -> anyhow::Result<Box<dyn FrameSource>>,
    patience: &Patience,
    shared: &Shared,
) -> anyhow::Result<()> {
    stream_to(stream, size, hz, open_source, None, patience, shared)
}

/// `may_steer` is there if another PC shows the picture, and says whether its mouse and keyboard count.
fn stream_to(
    stream: TcpStream,
    size: (u32, u32),
    hz: u32,
    open_source: impl FnOnce(&Patience) -> anyhow::Result<Box<dyn FrameSource>>,
    may_steer: Option<&AtomicBool>,
    patience: &Patience,
    shared: &Shared,
) -> anyhow::Result<()> {
    let handle = (|| {
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(SILENCE))?;
        stream.try_clone()
    })()
    .context(UNEXPECTED)?;
    let alarm = Arc::new(Alarm::new().context(UNEXPECTED)?);
    *lock(&shared.stream) = Some(handle);
    let (sender, incoming) = mpsc::channel();
    let (touches, commands) = mpsc::channel();
    let aim = Aim::default();
    let result = thread::scope(|scope| {
        // Ends the other threads, also after a panic in this one.
        let _hang_up = HangUp(shared);
        // By itself, so that a finger is not kept waiting by a picture or a display.
        scope.spawn(|| touch::run(commands, &aim));
        let hands = may_steer.map(|may_steer| {
            let (hands, does) = mpsc::channel();
            let aim = &aim;
            scope.spawn(move || hand::run(does, aim, may_steer));
            hands
        });
        scope.spawn(|| {
            receive(&stream, sender, touches, hands, &alarm);
            // Only now, so that the reason is there for whoever this interrupts.
            patience.lose_device();
        });
        let show = || {
            let mut source = open_source(patience).map_err(|e| lost_or(e, &incoming))?;
            source.on_new_frame(Box::new({
                let alarm = alarm.clone();
                move || alarm.ring()
            }));
            let now = Instant::now();
            Streamer {
                stream: &stream,
                source,
                shared,
                alarm: &alarm,
                aim: &aim,
                may_steer,
                hz,
                window: None,
                picture: None,
                gate: FrameGate::new(FPS),
                start: now,
                clock: DeviceClock::default(),
                first_ping: None,
                last_heard: now,
                new_size: Some(size).filter(|size| is_real_size(*size)),
                size_due: (!is_real_size(size)).then(|| now + CONNECT_TIMEOUT),
                paused: false,
                started: now,
                unshown_since: None,
                revivals: 0,
                sent: VecDeque::new(),
                buffer: Vec::new(),
            }
            .run(&incoming, patience)
            .map_err(|e| lost_or(e, &incoming))
        };
        let result = show();
        if let (Some(_), Err(e)) = (may_steer, &result)
            && !e.is::<Lost>()
            && !patience.is_stopped()
        {
            say_why(&stream, e, &incoming);
        }
        result
    });
    if patience.is_stopped() {
        // `interrupt` looks like a lost connection.
        return Ok(());
    }
    result
}

/// `e`, unless the end of the connection waits to be noticed, which matters more to the user
/// and may have caused `e`.
fn lost_or(e: anyhow::Error, incoming: &Receiver<Received>) -> anyhow::Error {
    if e.is::<Lost>() {
        return e;
    }
    let lost = incoming.try_iter().find_map(|(_, message)| message.err());
    lost.map_or(e, anyhow::Error::from)
}

/// Tells a PC why it gets no picture, and waits a moment for it to hang up: doing that here could take back
/// what is still on its way.
fn say_why(mut stream: &TcpStream, e: &anyhow::Error, incoming: &Receiver<Received>) {
    let mut bytes = Vec::new();
    let text = e.to_string();
    let written = write_message(&mut bytes, &Message::Failed { text });
    if written.and_then(|()| stream.write_all(&bytes)).is_ok() {
        let until = Instant::now() + HELLO_TIMEOUT;
        let left = || until.saturating_duration_since(Instant::now());
        while let Ok((_, Ok(_))) = incoming.recv_timeout(left()) {}
    }
}

struct HangUp<'a>(&'a Shared);

impl Drop for HangUp<'_> {
    fn drop(&mut self) {
        self.0.interrupt();
        *lock(&self.0.stream) = None;
    }
}

/// A message and when it arrived, or why no more will come.
type Received = (Instant, Result<Message, Lost>);

/// Reads until the connection ends. There is no time limit on a read: one that ran out in
/// the middle of a message would lose the place in the stream.
fn receive(
    stream: &TcpStream,
    sender: Sender<Received>,
    touches: Sender<Command>,
    hands: Option<Sender<Message>>,
    alarm: &Alarm,
) {
    let mut reader = BufReader::new(stream);
    loop {
        let message = read_message(&mut reader).map_err(Lost::from);
        // The other end stays until this one is dropped, unless it has panicked.
        match message {
            Ok(Message::Touch { cancelled, fingers }) => {
                _ = touches.send(Command::Touch { fingers, cancelled });
                continue;
            }
            Ok(
                message @ (Message::Pointer { .. }
                | Message::Button { .. }
                | Message::Wheel { .. }
                | Message::Key { .. }),
            ) if let Some(hands) = &hands => {
                _ = hands.send(message);
                continue;
            }
            Ok(Message::Resize { .. } | Message::Pause) => _ = touches.send(Command::Cancel),
            _ => {}
        }
        let last = message.is_err();
        if sender.send((Instant::now(), message)).is_err() {
            break;
        }
        alarm.ring();
        if last {
            break;
        }
    }
}

/// The sending side of a running stream. It alone writes to the connection.
struct Streamer<'a> {
    stream: &'a TcpStream,
    source: Box<dyn FrameSource>,
    shared: &'a Shared,
    alarm: &'a Alarm,
    aim: &'a Aim,
    may_steer: Option<&'a AtomicBool>,
    hz: u32,
    /// The size of the device's window, once it is known.
    window: Option<(u32, u32)>,
    /// The size in the last `Start`.
    picture: Option<(u32, u32)>,
    gate: FrameGate,
    /// What the microseconds in `Ping` count from.
    start: Instant,
    clock: DeviceClock,
    /// The first ping since the start or the last pause. The clock takes no answers to
    /// earlier ones.
    first_ping: Option<u64>,
    last_heard: Instant,
    /// The device waits for a `Start` of this size.
    new_size: Option<(u32, u32)>,
    /// When to give up on a device that has not said a real size. `None` once it has.
    size_due: Option<Instant>,
    paused: bool,
    /// When the last `Start` was sent.
    started: Instant,
    /// Since when there have been `UNSHOWN` frames that the device could have shown.
    unshown_since: Option<Instant>,
    /// How many decoders in a row it got because it showed nothing.
    revivals: u32,
    /// Frames since then that may still be shown, oldest first, and when their images were
    /// captured. `None` for repeats, and for an image that is older than the `Start`: how
    /// long that one took says nothing about the connection.
    sent: VecDeque<(u32, Option<Instant>)>,
    buffer: Vec<u8>,
}

impl Streamer<'_> {
    fn run(mut self, incoming: &Receiver<Received>, patience: &Patience) -> anyhow::Result<()> {
        let mut next_tick = Instant::now();
        loop {
            // All of them, so that of several new sizes only the last one is used.
            while let Ok((at, message)) = incoming.try_recv() {
                self.last_heard = self.last_heard.max(at);
                self.handle(at, message?)?;
            }
            if patience.is_stopped() {
                return Ok(());
            }
            let now = Instant::now();
            // Android may freeze an app in the background, so then silence means nothing.
            if !self.paused && now >= self.last_heard + SILENCE {
                return Err(Lost::Silent.into());
            }
            if !self.paused && self.size_due.is_some_and(|due| now >= due) {
                bail!(say!(
                    "แอปบนอุปกรณ์ยังไม่รู้ขนาดหน้าจอ ปลดล็อกหน้าจออุปกรณ์ {GO_AGAIN}",
                    "The app on the device does not know the size of its screen yet. Unlock the device, {GO_AGAIN}"
                ));
            }
            if now >= next_tick || self.new_size.is_some() {
                next_tick = now + TICK;
                self.ask_source(|source| source.check())?;
                self.show_pointer();
                // It may have had to replace the display.
                self.take_aim();
                if !self.paused {
                    // Before `Start`, which keeps the device busy for a while.
                    let host_us = self.micros(Instant::now()) as u64;
                    self.first_ping.get_or_insert(host_us);
                    self.send(&Message::Ping { host_us })?;
                }
                self.revive(now);
            }
            if let Some(size) = self.new_size.take() {
                self.restart(size)?;
            }
            let mut wake = next_tick;
            if !self.paused {
                wake = wake.min(self.last_heard + SILENCE);
            }
            if !self.paused && self.size_due.is_none() {
                self.send_frame()?;
                wake = self.gate.next_deadline().map_or(wake, |due| wake.min(due));
            }
            self.alarm.wait_until(wake).context(UNEXPECTED)?;
        }
    }

    /// Has the device start over if it has not shown anything for a while, although it got
    /// something and still answers. Otherwise it would stay black until the user pulls the cable.
    fn revive(&mut self, now: Instant) {
        let waits = [self.gate.waits_since(), self.unshown_since];
        let is_stuck = waits.into_iter().flatten().any(|at| now >= at + STUCK);
        if is_stuck && !self.paused && self.new_size.is_none() && self.revivals < REVIVALS {
            self.revivals += 1;
            eprintln!(
                "the device shows nothing: starting it over ({})",
                self.revivals
            );
            self.new_size = self.window;
        }
    }

    fn handle(&mut self, at: Instant, message: Message) -> Result<(), Lost> {
        match message {
            Message::Ack { seq } => self.gate.ack(seq),
            Message::Rendered { seq, device_us } => self.rendered(at, seq, device_us),
            Message::Pong { host_us, device_us } => {
                if self.first_ping.is_some_and(|first| host_us >= first) {
                    let received = self.micros(at);
                    self.clock
                        .answered(host_us as i64, device_us as i64, received);
                }
            }
            // The app is to send the real one as soon as it knows it.
            Message::Resize { width, height } if !is_real_size((width, height)) => {}
            Message::Resize { width, height } => {
                self.new_size = Some((width, height));
                // What the device is about to show is somewhere else in the picture.
                self.take_aim();
                self.size_due = None;
                self.paused = false;
            }
            Message::Pause => {
                self.new_size = None;
                self.paused = true;
                // The device's clock stops while it sleeps.
                self.clock = DeviceClock::default();
                self.first_ping = None;
                self.shared.set_state(SessionState::Paused);
            }
            _ => return Err(Lost::Garbled),
        }
        Ok(())
    }

    fn rendered(&mut self, at: Instant, seq: u32, device_us: u64) {
        // Not there: from before the last `Start`.
        let Some(index) = self.sent.iter().position(|(s, _)| *s == seq) else {
            return;
        };
        // Pictures are shown in order, so the ones before it were skipped.
        let captured = self.sent.drain(..=index).next_back().and_then(|(_, c)| c);
        self.revivals = 0;
        self.unshown_since = self.unshown_since.map(|_| at);
        self.count_unshown();
        let shown = self.clock.to_host(device_us as i64);
        let latency = captured.zip(shown).map(|(captured, shown)| {
            let micros = shown - self.micros(captured);
            Duration::from_micros(micros.max(0) as u64)
        });
        lock(&self.shared.stats).rendered(Sample { at, latency });
    }

    fn count_unshown(&mut self) {
        let many = self.sent.len() >= UNSHOWN;
        let since = self.unshown_since.unwrap_or_else(Instant::now);
        self.unshown_since = many.then_some(since);
    }

    /// Calls the source, which can take seconds when it has to change a display. The device
    /// gets no pings meanwhile, so its silence counts only from then on.
    fn ask_source<T>(&mut self, call: impl FnOnce(&mut dyn FrameSource) -> T) -> T {
        let start = Instant::now();
        let answer = call(&mut *self.source);
        if start.elapsed() >= TICK {
            self.last_heard = Instant::now();
        }
        answer
    }

    /// Whoever steers from another PC sees the pointer of that one, which is there at once.
    fn show_pointer(&mut self) {
        if let Some(may_steer) = self.may_steer {
            self.source.show_pointer(!may_steer.load(SeqCst));
        }
    }

    /// Leads touches to what the device shows, or nowhere while that is about to change.
    fn take_aim(&self) {
        let target = self.source.monitor().zip(self.picture);
        let target = target.filter(|_| self.new_size.is_none());
        self.aim
            .set(target.map(|(monitor, picture)| Target { monitor, picture }));
    }

    /// The device has a new decoder, or needs one.
    fn restart(&mut self, size: (u32, u32)) -> anyhow::Result<()> {
        let (width, height) = encode_size(size);
        let fps = frame_rate((width, height), self.hz);
        self.window = Some(size);
        // Also before the first `Start`.
        self.aim.set(None);
        self.ask_source(|source| source.configure((width, height), fps))?;
        self.show_pointer();
        self.gate.restart(fps);
        self.sent.clear();
        self.unshown_since = None;
        self.send(&Message::Start { width, height, fps })?;
        self.picture = Some((width, height));
        self.take_aim();
        self.started = Instant::now();
        self.shared.set_state(SessionState::Streaming);
        Ok(())
    }

    /// Encodes and sends the newest image, if it is time to.
    fn send_frame(&mut self) -> anyhow::Result<()> {
        let captured = self.source.new_frame();
        if captured.is_some() {
            self.gate.offer();
        }
        let Some(seq) = self.gate.poll(Instant::now()) else {
            return Ok(());
        };
        if self.sent.len() == MAX_SENT {
            self.sent.pop_front();
        }
        let captured = captured.filter(|at| *at >= self.started);
        self.sent.push_back((seq, captured));
        self.count_unshown();
        for EncodedFrame { keyframe, data } in self.source.encode(self.gate.wants_keyframe())? {
            self.send(&Message::Frame {
                seq,
                keyframe,
                data,
            })?;
        }
        Ok(())
    }

    /// In a single write, so that it is not split into small packets.
    fn send(&mut self, message: &Message) -> anyhow::Result<()> {
        self.buffer.clear();
        write_message(&mut self.buffer, message).context(Words(
            "ภาพใหญ่เกินไป ลดความละเอียดหน้าจอของอุปกรณ์",
            "The picture is too large. Lower the resolution of the device's screen",
        ))?;
        self.stream.write_all(&self.buffer).map_err(Lost::from)?;
        Ok(())
    }

    fn micros(&self, at: Instant) -> i64 {
        match at.checked_duration_since(self.start) {
            Some(after) => after.as_micros() as i64,
            None => -((self.start - at).as_micros() as i64),
        }
    }
}

// ---- Session ----

/// The folder with `castnoah.apk` and `castnoah.version`: that of this program, or `dist`
/// when it runs from the source code.
pub fn apk_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    match exe.parent() {
        Some(dir) if dir.join("castnoah.version").is_file() => dir.into(),
        _ => "dist".into(),
    }
}

/// Shows the primary display or an additional one on one device, in a thread of its own.
pub struct Session {
    patience: Patience,
    shared: Arc<Shared>,
    unfitted: Arc<Mutex<Option<Unfitted>>>,
    unplugged: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    /// `apk_dir` holds the app to install. Returns at once.
    pub fn start(adb: Adb, serial: String, apk_dir: PathBuf, mode: ScreenMode) -> Session {
        let unfitted = Arc::<Mutex<_>>::default();
        let on_fit = {
            let unfitted = unfitted.clone();
            move |found| *lock(&unfitted) = found
        };
        let mut session = Session::start_with(adb, serial, apk_dir, move |patience| {
            Ok(match mode {
                ScreenMode::Mirror => Box::new(Screen::primary(patience)?),
                ScreenMode::Extend | ScreenMode::Main => {
                    let sole = mode == ScreenMode::Main;
                    Box::new(ExtendedDisplay::new(sole, on_fit, patience)?)
                }
            })
        });
        session.unfitted = unfitted;
        session
    }

    /// Like `start`, but shows what `open_source` returns. That is called, on the session's
    /// thread, once the device has connected. The source is to give up what it waits for when
    /// the `Patience` is over.
    pub fn start_with(
        adb: Adb,
        serial: String,
        apk_dir: PathBuf,
        open_source: impl FnOnce(&Patience) -> anyhow::Result<Box<dyn FrameSource>> + Send + 'static,
    ) -> Session {
        let patience = Patience::default();
        let shared = Arc::new(Shared::default());
        let unplugged = Arc::new(AtomicBool::new(false));
        let closed = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let (patience, shared) = (patience.clone(), shared.clone());
            let (unplugged, closed) = (unplugged.clone(), closed.clone());
            move || {
                let serve = || serve(&adb, &serial, &apk_dir, open_source, &patience, &shared);
                // Cleaning up is part of `serve`, whatever way it ends.
                let result = catch_unwind(AssertUnwindSafe(serve));
                let note = match result {
                    Ok(Ok(())) => None,
                    Ok(Err(e)) => {
                        if e.chain().len() > 1 {
                            // What the text for the user leaves out.
                            eprintln!("{serial}: {e:#}");
                        }
                        let is_unplugged = !patience.is_stopped()
                            && (is_unplugged(&e, &adb, &serial) || reconnected(&e, &adb, &serial));
                        unplugged.store(is_unplugged, SeqCst);
                        let is_closed = e.downcast_ref() == Some(&Lost::Closed);
                        closed.store(is_closed && !is_unplugged, SeqCst);
                        Some(explain(&e, is_unplugged))
                    }
                    Err(_) => Some(UNEXPECTED.into()),
                };
                // Last, because the device can be used again from here on.
                shared.set_state(SessionState::Ended(note.filter(|_| !patience.is_stopped())));
            }
        });
        Session {
            patience,
            shared,
            unfitted: Arc::default(),
            unplugged,
            closed,
            thread: Some(thread),
        }
    }

    /// Shows a screen of this PC on another one, which has been let in over `stream`.
    pub fn for_pc(stream: TcpStream, mode: ScreenMode, may_steer: Arc<AtomicBool>) -> Session {
        Session::for_pc_with(stream, may_steer, move |patience| {
            Ok(match mode {
                ScreenMode::Mirror => Box::new(Screen::primary(patience)?),
                // Another size of the display is chosen as well as it can be, and the rest is black.
                _ => Box::new(ExtendedDisplay::new(true, |_| {}, patience)?),
            })
        })
    }

    /// Like `for_pc`, but shows what `open_source` returns.
    pub fn for_pc_with(
        stream: TcpStream,
        may_steer: Arc<AtomicBool>,
        open_source: impl FnOnce(&Patience) -> anyhow::Result<Box<dyn FrameSource>> + Send + 'static,
    ) -> Session {
        let patience = Patience::default();
        let shared = Arc::new(Shared::default());
        let thread = thread::spawn({
            let (patience, shared) = (patience.clone(), shared.clone());
            move || {
                let serve = || serve_pc(stream, open_source, &may_steer, &patience, &shared);
                let note = match catch_unwind(AssertUnwindSafe(serve)) {
                    // It was closed there, or is out of reach. Neither is news to anybody here.
                    Ok(Ok(())) => None,
                    Ok(Err(e)) if e.is::<Lost>() => None,
                    Ok(Err(e)) => {
                        eprintln!("another PC: {e:#}");
                        Some(e.to_string())
                    }
                    Err(_) => Some(UNEXPECTED.into()),
                };
                shared.set_state(SessionState::Ended(note.filter(|_| !patience.is_stopped())));
            }
        });
        Session {
            patience,
            shared,
            unfitted: Arc::default(),
            unplugged: Arc::default(),
            closed: Arc::default(),
            thread: Some(thread),
        }
    }

    pub fn state(&self) -> SessionState {
        self.shared.state()
    }

    /// Covers the last few seconds.
    pub fn stats(&self) -> StatsSnapshot {
        self.shared.stats()
    }

    /// Keeps every sample from now on, for `history`.
    pub fn keep_history(&self) {
        self.shared.keep_history();
    }

    pub fn history(&self) -> Vec<Sample> {
        self.shared.history()
    }

    /// What is wrong while the additional display has no mode that suits the device. `None` once
    /// the session has ended.
    pub fn unfitted(&self) -> Option<Unfitted> {
        let ended = matches!(self.state(), SessionState::Ended(_));
        lock(&self.unfitted).filter(|_| !ended)
    }

    /// Whether the session has ended because the device is gone or did not answer any more, and
    /// not because of its user or ours. It can go on when the device is back.
    pub fn unplugged(&self) -> bool {
        self.unplugged.load(SeqCst)
    }

    /// Whether the session has ended because the app on the device was closed, most likely by
    /// its user.
    pub fn closed_on_device(&self) -> bool {
        self.closed.load(SeqCst)
    }

    /// Returns when the thread has ended, the additional display is gone and the device is
    /// cleaned up. A call of `adb` that is already running can delay that, and so can adding or
    /// removing a display, by several seconds.
    pub fn stop(&mut self) {
        self.patience.stop();
        self.shared.interrupt();
        if let Some(thread) = self.thread.take() {
            // It catches its own panics.
            _ = thread.join();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The whole session with another PC, once it has been let in.
fn serve_pc(
    mut stream: TcpStream,
    open_source: impl FnOnce(&Patience) -> anyhow::Result<Box<dyn FrameSource>>,
    may_steer: &AtomicBool,
    patience: &Patience,
    shared: &Shared,
) -> anyhow::Result<()> {
    // There may be nobody here to keep the screens on.
    let _awake = Awake::begin();
    stream.set_read_timeout(Some(SILENCE)).context(UNEXPECTED)?;
    let hello = read_message(&mut stream).map_err(Lost::from)?;
    stream.set_read_timeout(None).context(UNEXPECTED)?;
    let Message::Hello {
        version,
        width,
        height,
        hz,
        ..
    } = hello
    else {
        return Err(Lost::Garbled.into());
    };
    if version != VERSION {
        let text = Words(
            "Cast ของสองเครื่องเป็นคนละรุ่น อัปเดตทั้งสองเครื่องก่อน",
            "The two PCs have different versions of Cast. Update both first",
        );
        let text = text.into();
        let mut bytes = Vec::new();
        write_message(&mut bytes, &Message::Failed { text }).context(UNEXPECTED)?;
        stream.write_all(&bytes).map_err(Lost::from)?;
        // Until it hangs up.
        stream
            .set_read_timeout(Some(HELLO_TIMEOUT))
            .context(UNEXPECTED)?;
        while read_message(&mut stream).is_ok() {}
        return Ok(());
    }
    let size = (width, height);
    let may_steer = Some(may_steer);
    stream_to(stream, size, hz, open_source, may_steer, patience, shared)
}

/// The whole session, from installing the app to cleaning up. Errors are in Thai.
fn serve(
    adb: &Adb,
    serial: &str,
    apk_dir: &Path,
    open_source: impl FnOnce(&Patience) -> anyhow::Result<Box<dyn FrameSource>>,
    patience: &Patience,
    shared: &Shared,
) -> anyhow::Result<()> {
    adb.require_usb(serial).map_err(adb_failed)?;
    install(adb, serial, apk_dir)?;
    if patience.is_stopped() {
        return Ok(());
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|listener| Ok((listener.local_addr()?.port(), listener)));
    let (port, listener) =
        listener.context(Words(
            "เปิดพอร์ตบนคอมไม่ได้ รีสตาร์ตคอม (เลือก Restart ไม่ใช่ปิดแล้วเปิด) แล้วลองอีกครั้ง",
            "A port on the PC could not be opened. Restart the PC (choose Restart, not off and on) and try again",
        ))?;
    // Before the entry is made: a call that seems to fail may still have made it. The port
    // stays taken until the entry is gone, so it never leads to another program.
    let _cleanup = Cleanup { adb, serial, port };
    adb.reverse(serial, port).map_err(adb_failed)?;
    if patience.is_stopped() {
        return Ok(());
    }
    // Behind a dark screen the app calls back but has nothing to draw on, and would be waited for without end.
    adb.wake(serial);
    if patience.is_stopped() {
        return Ok(());
    }
    let token = random_token()?;
    adb.launch(serial, port, &token).map_err(adb_failed)?;
    let Some(caller) = accept_unless(patience, &listener, &token, CONNECT_TIMEOUT)? else {
        return Ok(());
    };
    let Caller { stream, size, hz } = caller;
    run_stream(stream, size, hz, open_source, patience, shared)
}

/// Installs the app unless the device has this version of it.
fn install(adb: &Adb, serial: &str, apk_dir: &Path) -> anyhow::Result<()> {
    let version = std::fs::read_to_string(apk_dir.join("castnoah.version")).with_context(|| {
        say!(
            "ไม่พบ castnoah.version และ castnoah.apk ใน {} วางไฟล์ทั้งสองไว้ข้างโปรแกรม {GO_AGAIN}",
            "castnoah.version and castnoah.apk are missing in {}. Put both files beside the program, {GO_AGAIN}",
            apk_dir.display()
        )
    })?;
    let installed = adb.installed_version(serial).map_err(adb_failed)?;
    if installed.as_deref() != Some(version.trim()) {
        adb.install(serial, &apk_dir.join("castnoah.apk"))
            .map_err(adb_failed)?;
    }
    Ok(())
}

/// Adds what to do about it, where `adb` itself does not say.
fn adb_failed(e: AdbError) -> anyhow::Error {
    match e {
        AdbError::Failed(what) => {
            anyhow!(say!(
                "{what}\nตรวจสาย USB และดูว่าหน้าจออุปกรณ์มีคำถามให้อนุญาตหรือไม่ {GO_AGAIN}",
                "{what}\nCheck the USB cable, and whether the device asks for permission on its screen, {GO_AGAIN}"
            ))
        }
        e => e.into(),
    }
}

/// Whether the connection was lost along with the device.
fn is_unplugged(e: &anyhow::Error, adb: &Adb, serial: &str) -> bool {
    if e.downcast_ref() != Some(&Lost::Closed) {
        return false;
    }
    let is_it = |d: &crate::adb::Device| d.serial == serial && d.state == DeviceState::Ready;
    let deadline = Instant::now() + UNPLUG_TIMEOUT;
    while adb.devices().is_ok_and(|all| all.iter().any(is_it)) {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(100));
    }
    true
}

/// If the device did not answer any more, has `adb` connect to it anew, which does what pulling
/// the cable would do. Returns whether that is under way.
fn reconnected(e: &anyhow::Error, adb: &Adb, serial: &str) -> bool {
    if e.downcast_ref() != Some(&Lost::Silent) {
        return false;
    }
    match adb.reconnect(serial) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("{serial}: {e}");
            false
        }
    }
}

/// The text for the user.
fn explain(e: &anyhow::Error, is_unplugged: bool) -> String {
    if is_unplugged {
        return say!(
            "อุปกรณ์หลุดจากการเชื่อมต่อ ตรวจสาย USB {GO_AGAIN}",
            "The device was disconnected. Check the USB cable, {GO_AGAIN}"
        );
    }
    e.to_string()
}

/// Takes back what a session did to the device.
struct Cleanup<'a> {
    adb: &'a Adb,
    serial: &'a str,
    port: u16,
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        // Nothing can be done about a failure. Usually the device is gone.
        for result in [
            self.adb.remove_reverse(self.serial, self.port),
            self.adb.stop_app(self.serial),
        ] {
            if let Err(e) = result {
                eprintln!("{}: {e}", self.serial);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BARS: Unfitted = Unfitted {
        window: (1528, 720),
        hz: 60,
        bars: true,
    };

    #[test]
    fn a_device_gets_as_many_pictures_as_it_can_show() {
        let phone = (2400, 1080);
        assert_eq!(frame_rate(phone, 60), 60);
        assert_eq!(frame_rate(phone, 90), 90);
        assert_eq!(frame_rate(phone, 120), 120);
        // It does not know.
        assert_eq!(frame_rate(phone, 0), 60);
        assert_eq!(frame_rate((1280, 720), 240), 144);
        // More than any decoder has to manage.
        assert_eq!(frame_rate((2560, 1600), 144), 129);
        assert_eq!(frame_rate((8000, 8000), 60), 30);
    }

    #[test]
    fn nothing_is_unfitted_after_the_end() {
        let session = Session {
            patience: Patience::default(),
            shared: Arc::default(),
            unfitted: Arc::new(Mutex::new(Some(BARS))),
            unplugged: Arc::default(),
            closed: Arc::default(),
            thread: None,
        };
        session.shared.set_state(SessionState::Paused);
        assert_eq!(session.unfitted(), Some(BARS));
        session.shared.set_state(SessionState::Ended(None));
        assert_eq!(session.unfitted(), None);
    }
}
