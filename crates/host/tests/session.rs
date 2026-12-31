//! Runs sessions over real TCP on this PC, against a made-up device, screen and `adb`.

use std::collections::VecDeque;
use std::fs;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Context;
use castnoah_host::adb::Adb;
use castnoah_host::displays::{Display, attached};
use castnoah_host::encoder::EncodedFrame;
use castnoah_host::patience::Patience;
use castnoah_host::session::{
    Caller, FrameSource, Lost, ScreenMode, Session, SessionState, Shared, accept_device, run_stream,
};
use castnoah_proto::{Finger, Message, VERSION, parse_token, read_message, write_message};

const TOKEN: [u8; 16] = *b"0123456789abcdef";
const SIZE: (u32, u32) = (1280, 800);
const SECOND: Duration = Duration::from_secs(1);

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

// ---- A made-up screen ----

/// Controls a `FakeSource` and sees what is asked of it.
#[derive(Clone, Default)]
struct Screen(Arc<ScreenState>);

#[derive(Default)]
struct ScreenState {
    wake: OnceLock<Box<dyn Fn() + Send + Sync>>,
    unsent: Mutex<Option<Instant>>,
    configured: Mutex<Vec<(u32, u32)>>,
    encoded: AtomicUsize,
    /// Extra bytes in every frame.
    frame_size: AtomicUsize,
    broken: AtomicBool,
    panics: AtomicBool,
    /// How long the next `configure`, the next `check` and dropping take, in ms.
    slow_configure: AtomicU64,
    slow_check: AtomicU64,
    slow_drop: AtomicU64,
    /// The next `configure` or `check` waits for as long as it may.
    endless_configure: AtomicBool,
    endless_check: AtomicBool,
    /// One of them does so now.
    waiting: AtomicBool,
    dropped: AtomicBool,
    hides_pointer: AtomicBool,
}

/// Takes the time in `duration`, once.
fn be_slow(duration: &AtomicU64) {
    thread::sleep(ms(duration.swap(0, SeqCst)));
}

impl Screen {
    fn draw(&self) {
        *self.0.unsent.lock().unwrap() = Some(Instant::now());
        if let Some(wake) = self.0.wake.get() {
            wake();
        }
    }

    /// Draws 200 times a second for as long as the test runs.
    fn animate(&self) {
        let screen = Arc::downgrade(&self.0);
        thread::spawn(move || {
            while let Some(state) = screen.upgrade() {
                Screen(state).draw();
                thread::sleep(ms(5));
            }
        });
    }

    fn encoded(&self) -> usize {
        self.0.encoded.load(SeqCst)
    }

    fn source(&self, patience: &Patience) -> Box<dyn FrameSource> {
        Box::new(FakeSource {
            screen: self.clone(),
            keyframe: false,
            patience: patience.clone(),
        })
    }

    /// Waits like a source that Windows does not allow to capture, if `endless` is set.
    fn wait_if(&self, endless: &AtomicBool, patience: &Patience) -> anyhow::Result<()> {
        if endless.swap(false, SeqCst) {
            self.0.waiting.store(true, SeqCst);
            patience.sleep(60 * SECOND).context("จับภาพไม่ได้")?;
        }
        Ok(())
    }

    fn expect_waiting(&self) {
        let start = Instant::now();
        while !self.0.waiting.load(SeqCst) {
            assert!(start.elapsed() < 3 * SECOND, "does not wait");
            thread::sleep(ms(5));
        }
    }
}

struct FakeSource {
    screen: Screen,
    keyframe: bool,
    patience: Patience,
}

impl FrameSource for FakeSource {
    fn configure(&mut self, out: (u32, u32), _: u32) -> anyhow::Result<()> {
        assert!(!self.screen.0.panics.load(SeqCst), "told to panic");
        be_slow(&self.screen.0.slow_configure);
        let endless = &self.screen.0.endless_configure;
        self.screen.wait_if(endless, &self.patience)?;
        self.screen.0.configured.lock().unwrap().push(out);
        self.keyframe = true;
        Ok(())
    }

    fn on_new_frame(&mut self, wake: Box<dyn Fn() + Send + Sync>) {
        assert!(self.screen.0.wake.set(wake).is_ok());
    }

    fn new_frame(&mut self) -> Option<Instant> {
        *self.screen.0.unsent.lock().unwrap()
    }

    fn encode(&mut self, keyframe: bool) -> anyhow::Result<Vec<EncodedFrame>> {
        *self.screen.0.unsent.lock().unwrap() = None;
        self.screen.0.encoded.fetch_add(1, SeqCst);
        Ok(vec![EncodedFrame {
            keyframe: std::mem::take(&mut self.keyframe) || keyframe,
            data: vec![7; self.screen.0.frame_size.load(SeqCst)],
        }])
    }

    fn check(&mut self) -> anyhow::Result<()> {
        be_slow(&self.screen.0.slow_check);
        let endless = &self.screen.0.endless_check;
        self.screen.wait_if(endless, &self.patience)?;
        anyhow::ensure!(!self.screen.0.broken.load(SeqCst), "จอหาย");
        Ok(())
    }

    fn show_pointer(&mut self, on: bool) {
        self.screen.0.hides_pointer.store(!on, SeqCst);
    }
}

impl Drop for FakeSource {
    fn drop(&mut self) {
        be_slow(&self.screen.0.slow_drop);
        self.screen.0.dropped.store(true, SeqCst);
    }
}

// ---- A made-up device ----

struct Device {
    stream: TcpStream,
    /// Everything but pings.
    messages: Receiver<Message>,
    answers_pings: Arc<AtomicBool>,
    /// The time in the last ping.
    last_ping: Arc<AtomicU64>,
    clock: DeviceClock,
}

/// Counts from another moment than the PC does.
#[derive(Clone, Copy)]
struct DeviceClock(Instant);

impl DeviceClock {
    fn now_us(self) -> u64 {
        777_000_000 + self.0.elapsed().as_micros() as u64
    }
}

impl Device {
    fn new(stream: TcpStream) -> Device {
        let mut reader = stream.try_clone().unwrap();
        let mut writer = stream.try_clone().unwrap();
        let (sender, messages) = mpsc::channel();
        let answers_pings = Arc::new(AtomicBool::new(true));
        let clock = DeviceClock(Instant::now());
        let answers = answers_pings.clone();
        let last_ping = Arc::new(AtomicU64::new(0));
        let ping = last_ping.clone();
        thread::spawn(move || {
            while let Ok(message) = read_message(&mut reader) {
                if let Message::Ping { host_us } = message {
                    ping.store(host_us, SeqCst);
                    if answers.load(SeqCst) {
                        let device_us = clock.now_us();
                        _ = write_message(&mut writer, &Message::Pong { host_us, device_us });
                    }
                } else if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Device {
            stream,
            messages,
            answers_pings,
            last_ping,
            clock,
        }
    }

    fn send(&mut self, message: Message) {
        let mut bytes = Vec::new();
        write_message(&mut bytes, &message).unwrap();
        self.stream.write_all(&bytes).unwrap();
    }

    fn resize(&mut self, (width, height): (u32, u32)) {
        self.send(Message::Resize { width, height });
    }

    fn ack(&mut self, seq: u32) {
        self.send(Message::Ack { seq });
    }

    fn rendered(&mut self, seq: u32) {
        let device_us = self.clock.now_us();
        self.send(Message::Rendered { seq, device_us });
    }

    fn next(&self) -> Message {
        self.messages.recv_timeout(SECOND).expect("no message")
    }

    /// Sequence number and whether it is a keyframe.
    fn next_frame(&self) -> (u32, bool) {
        match self.next() {
            Message::Frame { seq, keyframe, .. } => (seq, keyframe),
            other => panic!("not a frame: {other:?}"),
        }
    }

    fn expect_start(&self, size: (u32, u32)) {
        let (width, height) = size;
        let fps = 60;
        assert_eq!(self.next(), Message::Start { width, height, fps });
    }

    fn wait_long_for_start(&self) -> (u32, u32) {
        let start = Instant::now();
        while start.elapsed() < 10 * SECOND {
            if let Ok(Message::Start { width, height, .. }) = self.messages.recv_timeout(ms(100)) {
                return (width, height);
            }
        }
        panic!("no start")
    }

    /// Skips frames until `Start`, acknowledging nothing.
    fn wait_for_start(&self) -> (u32, u32) {
        loop {
            if let Message::Start { width, height, .. } = self.next() {
                return (width, height);
            }
        }
    }

    fn expect_silence(&self, duration: Duration) {
        if let Ok(message) = self.messages.recv_timeout(duration) {
            panic!("unexpected: {message:?}");
        }
    }
}

/// Both ends of a connection: the PC's, then the device's.
fn connection() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let device = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    device.set_nodelay(true).unwrap();
    (listener.accept().unwrap().0, device)
}

/// A running `run_stream`.
struct Stream {
    screen: Screen,
    patience: Patience,
    shared: Arc<Shared>,
    thread: JoinHandle<anyhow::Result<()>>,
}

impl Stream {
    fn new(pc: TcpStream, screen: Screen) -> Stream {
        Stream::with_size(pc, screen, SIZE)
    }

    fn with_size(pc: TcpStream, screen: Screen, size: (u32, u32)) -> Stream {
        let patience = Patience::default();
        let shared = Arc::new(Shared::default());
        shared.keep_history();
        let thread = thread::spawn({
            let (patience, shared, screen) = (patience.clone(), shared.clone(), screen.clone());
            move || {
                let open = |patience: &Patience| Ok(screen.source(patience));
                run_stream(pc, size, 60, open, &patience, &shared)
            }
        });
        Stream {
            screen,
            patience,
            shared,
            thread,
        }
    }

    fn stop(&self) {
        self.patience.stop();
        self.shared.interrupt();
    }

    /// Waits for the end, and returns how long that took.
    fn end(self, limit: Duration) -> (anyhow::Result<()>, Duration) {
        let start = Instant::now();
        while !self.thread.is_finished() {
            assert!(start.elapsed() < limit, "still running after {limit:?}");
            thread::sleep(ms(5));
        }
        let took = start.elapsed();
        (self.thread.join().unwrap(), took)
    }
}

/// The source has no `monitor`, so Windows gets none of these.
#[test]
fn touches_do_not_disturb_the_stream() {
    let (stream, mut device) = streaming();
    let mut seq = device.next_frame().0;
    for x in 0..5 {
        let (id, y) = (0, 0);
        let fingers = vec![Finger { id, x, y }];
        let cancelled = false;
        device.send(Message::Touch { cancelled, fingers });
        device.ack(seq);
        stream.screen.draw();
        seq = device.next_frame().0;
    }
    // With the finger still there.
    stream.stop();
    let (result, took) = stream.end(SECOND);
    result.unwrap();
    assert!(took < ms(500), "took {took:?}");
}

/// A stream whose device has been told the first size. Nothing has been drawn yet, but the
/// first frame comes anyway: it shows what is already on the screen.
fn streaming() -> (Stream, Device) {
    let (pc, device) = connection();
    let stream = Stream::new(pc, Screen::default());
    let device = Device::new(device);
    device.expect_start(SIZE);
    (stream, device)
}

// ---- Another PC ----

/// A session that another PC looks at, once that one has said hello.
fn visited(screen: &Screen, version: u16) -> (Session, Device, Arc<AtomicBool>) {
    let (pc, mut other) = connection();
    let (may_steer, shows) = (Arc::new(AtomicBool::new(false)), screen.clone());
    let session = Session::for_pc_with(pc, may_steer.clone(), move |patience| {
        anyhow::ensure!(!shows.0.broken.load(SeqCst), "ไม่มีจอ");
        Ok(shows.source(patience))
    });
    let hello = Message::Hello {
        version,
        token: [0; 16],
        width: SIZE.0,
        height: SIZE.1,
        hz: 60,
    };
    write_message(&mut other, &hello).unwrap();
    (session, Device::new(other), may_steer)
}

#[test]
fn another_pc_gets_the_picture_until_it_hangs_up() {
    let screen = Screen::default();
    let (session, mut other, may_steer) = visited(&screen, VERSION);
    other.expect_start(SIZE);
    other.ack(other.next_frame().0);
    assert!(!screen.0.hides_pointer.load(SeqCst));
    // Not allowed, so Windows gets none of it.
    other.send(Message::Pointer { x: 9, y: 9 });
    other.send(Message::Wheel {
        sideways: false,
        delta: 120,
    });
    screen.draw();
    other.ack(other.next_frame().0);
    // Whoever steers has a pointer already.
    may_steer.store(true, SeqCst);
    let start = Instant::now();
    while !screen.0.hides_pointer.load(SeqCst) {
        assert!(start.elapsed() < 3 * SECOND, "the pointer stays");
        thread::sleep(ms(5));
    }
    drop(other.stream.shutdown(std::net::Shutdown::Both));
    assert_eq!(wait_for_end(&session), None);
    assert!(screen.0.dropped.load(SeqCst));
}

#[test]
fn another_pc_is_told_why_there_is_no_picture() {
    let screen = Screen::default();
    screen.0.broken.store(true, SeqCst);
    let (session, other, _) = visited(&screen, VERSION);
    let text = "ไม่มีจอ".to_string();
    assert_eq!(other.next(), Message::Failed { text: text.clone() });
    drop(other.stream.shutdown(std::net::Shutdown::Both));
    assert_eq!(wait_for_end(&session), Some(text));
}

#[test]
fn an_older_cast_on_another_pc_is_told_so() {
    let (session, other, _) = visited(&Screen::default(), VERSION - 1);
    let Message::Failed { text } = other.next() else {
        panic!("not told");
    };
    assert!(text.contains("อัปเดต"), "{text}");
    drop(other.stream.shutdown(std::net::Shutdown::Both));
    assert_eq!(wait_for_end(&session), None);
}

#[test]
fn ending_it_here_ends_it_there() {
    let (session, other, _) = visited(&Screen::default(), VERSION);
    other.expect_start(SIZE);
    drop(session);
    other.next_frame();
    let end = other.messages.recv_timeout(SECOND);
    assert_eq!(end, Err(mpsc::RecvTimeoutError::Disconnected));
}

// ---- accept_device ----

fn hello(token: [u8; 16]) -> Vec<u8> {
    hello_at(token, 60)
}

/// From a device that shows `hz` pictures a second.
fn hello_at(token: [u8; 16], hz: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let message = Message::Hello {
        version: VERSION,
        token,
        width: SIZE.0,
        height: SIZE.1,
        hz,
    };
    write_message(&mut bytes, &message).unwrap();
    bytes
}

struct Accepting {
    port: u16,
    thread: JoinHandle<anyhow::Result<Caller>>,
}

impl Accepting {
    fn new(timeout: Duration) -> Accepting {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let thread = thread::spawn(move || accept_device(&listener, &TOKEN, timeout));
        Accepting { port, thread }
    }

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).unwrap();
        stream.set_read_timeout(Some(5 * SECOND)).unwrap();
        stream
    }
}

/// How many bytes arrive before the other side closes, and when it does.
fn read_to_close(mut stream: TcpStream) -> (usize, Duration) {
    let start = Instant::now();
    let mut received = Vec::new();
    let result = stream.read_to_end(&mut received);
    if let Err(e) = result {
        assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset, "{e}");
    }
    (received.len(), start.elapsed())
}

#[test]
fn wrong_token_gets_nothing_and_real_device_still_connects() {
    let accepting = Accepting::new(5 * SECOND);
    let mut wrong = accepting.connect();
    wrong.write_all(&hello([9; 16])).unwrap();
    let (received, took) = read_to_close(wrong);
    assert_eq!(received, 0);
    assert!(took < SECOND, "{took:?}");
    // Not our protocol at all.
    let mut other = accepting.connect();
    other
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    assert_eq!(read_to_close(other).0, 0);

    let mut real = accepting.connect();
    real.write_all(&hello_at(TOKEN, 90)).unwrap();
    // What follows the greeting must still be there for the session.
    let mut bytes = Vec::new();
    write_message(&mut bytes, &Message::Pause).unwrap();
    real.write_all(&bytes).unwrap();
    let caller = accepting.thread.join().unwrap().unwrap();
    assert_eq!((caller.size, caller.hz), (SIZE, 90));
    let mut stream = caller.stream;
    assert_eq!(read_message(&mut stream).unwrap(), Message::Pause);
}

#[test]
fn silent_client_does_not_block_accept() {
    let accepting = Accepting::new(10 * SECOND);
    let silent = accepting.connect();
    let mut half = accepting.connect();
    half.write_all(&hello(TOKEN)[..20]).unwrap();
    let more: Vec<_> = (0..5).map(|_| accepting.connect()).collect();
    let (received, took) = read_to_close(silent);
    assert_eq!(received, 0);
    assert!((ms(1800)..ms(2500)).contains(&took), "{took:?}");
    assert_eq!(read_to_close(half).0, 0);
    drop(more);

    // Several more of them do not delay the real one.
    let _silent: Vec<_> = (0..5).map(|_| accepting.connect()).collect();
    let mut real = accepting.connect();
    let start = Instant::now();
    real.write_all(&hello(TOKEN)).unwrap();
    accepting.thread.join().unwrap().unwrap();
    assert!(start.elapsed() < SECOND, "{:?}", start.elapsed());
}

#[test]
fn accept_gives_up_when_no_device_connects() {
    let start = Instant::now();
    let accepting = Accepting::new(ms(300));
    let error = accepting.thread.join().unwrap().unwrap_err();
    assert!((ms(300)..SECOND).contains(&start.elapsed()));
    assert!(error.to_string().contains("ปลดล็อก"), "{error}");
}

// ---- run_stream ----

#[test]
fn resize_sends_start_then_keyframe() {
    let (stream, mut device) = streaming();
    let (first, keyframe) = device.next_frame();
    assert!(keyframe);
    stream.screen.animate();
    device.ack(first);
    let (second, keyframe) = device.next_frame();
    assert!(!keyframe);
    device.ack(second);
    // Odd sizes are rounded down.
    device.resize((801, 1281));
    assert_eq!(device.wait_for_start(), (800, 1280));
    let (seq, keyframe) = device.next_frame();
    assert!(keyframe);
    assert!(seq > second, "the numbering started over at {seq}");
    device.ack(seq);
    assert!(!device.next_frame().1);
    let configured = stream.screen.0.configured.lock().unwrap().clone();
    assert_eq!(configured, [SIZE, (800, 1280)]);
}

#[test]
fn a_first_size_too_small_to_be_real_is_waited_out() {
    let (pc, device) = connection();
    let stream = Stream::with_size(pc, Screen::default(), (1, 1));
    let mut device = Device::new(device);
    stream.screen.animate();
    device.expect_silence(ms(300));
    device.resize((1280, 1));
    device.expect_silence(ms(300));
    assert_eq!(stream.shared.state(), SessionState::Connecting);
    device.resize(SIZE);
    device.expect_start(SIZE);
    assert!(device.next_frame().1);
    assert_eq!(stream.shared.state(), SessionState::Streaming);
    assert_eq!(*stream.screen.0.configured.lock().unwrap(), [SIZE]);
}

#[test]
fn a_later_size_too_small_to_be_real_changes_nothing() {
    let (stream, mut device) = streaming();
    let (first, _) = device.next_frame();
    device.ack(first);
    device.resize((1, 1));
    stream.screen.animate();
    for _ in 0..20 {
        let (seq, keyframe) = device.next_frame();
        assert!(!keyframe);
        device.ack(seq);
    }
    // It does not end a pause either.
    device.send(Message::Pause);
    device.resize((1, 1));
    while device.messages.recv_timeout(ms(150)).is_ok() {}
    assert_eq!(stream.shared.state(), SessionState::Paused);
    device.resize(SIZE);
    device.expect_start(SIZE);
    assert!(device.next_frame().1);
}

/// Answering pings is not enough for ever.
#[test]
fn a_device_that_never_has_a_size_ends_the_stream() {
    let (pc, device) = connection();
    let stream = Stream::with_size(pc, Screen::default(), (1, 1));
    let _device = Device::new(device);
    let (result, took) = stream.end(22 * SECOND);
    let error = result.unwrap_err().to_string();
    assert!(error.contains("ขนาดหน้าจอ"), "{error}");
    assert!(took > 19 * SECOND, "{took:?}");
}

#[test]
fn silence_before_the_first_size_counts() {
    let (pc, device) = connection();
    let stream = Stream::with_size(pc, Screen::default(), (1, 1));
    let device = Device::new(device);
    device.answers_pings.store(false, SeqCst);
    let (result, _) = stream.end(4 * SECOND);
    let error = result.unwrap_err();
    assert_eq!(error.downcast_ref(), Some(&Lost::Silent), "{error:#}");
}

/// It is connected and answers, but its screen is black.
#[test]
fn a_device_that_shows_nothing_starts_over_a_few_times() {
    let (stream, device) = streaming();
    let start = Instant::now();
    // It takes no frames at all, so there is room for no more than a few.
    for revival in 1..=3 {
        assert_eq!(device.wait_long_for_start(), SIZE);
        // Cast started counting a moment before `start`.
        let due = 4 * SECOND * revival - ms(100);
        let took = start.elapsed();
        assert!(
            (due..due + 2 * SECOND * revival).contains(&took),
            "{took:?}"
        );
        assert!(device.next_frame().1);
    }
    // A device that never shows anything is not started over for ever.
    let end = Instant::now() + 6 * SECOND;
    while Instant::now() < end {
        let message = device.messages.recv_timeout(ms(100));
        assert!(!matches!(message, Ok(Message::Start { .. })));
    }
    stream.stop();
    stream.end(SECOND).0.unwrap();
}

#[test]
fn a_device_that_shows_a_still_picture_does_not_start_over() {
    let (stream, mut device) = streaming();
    let end = Instant::now() + 7 * SECOND;
    while Instant::now() < end {
        match device.messages.recv_timeout(ms(100)) {
            Ok(Message::Frame { seq, .. }) => {
                device.ack(seq);
                // The decoder keeps the last two.
                if seq >= 2 {
                    device.rendered(seq - 2);
                }
            }
            Ok(other) => panic!("{other:?}"),
            Err(_) => {}
        }
    }
    stream.stop();
    stream.end(SECOND).0.unwrap();
}

/// The app asks for this when its decoder failed.
#[test]
fn resize_to_the_same_size_sends_start_then_keyframe() {
    let (_stream, mut device) = streaming();
    let (first, _) = device.next_frame();
    device.ack(first);
    device.resize(SIZE);
    assert_eq!(device.wait_for_start(), SIZE);
    assert!(device.next_frame().1);
}

#[test]
fn a_burst_of_resizes_ends_with_the_last_size() {
    let (stream, mut device) = streaming();
    stream.screen.animate();
    let mut bytes = Vec::new();
    for width in [100, 200, 300, 400] {
        write_message(&mut bytes, &Message::Resize { width, height: 500 }).unwrap();
    }
    device.stream.write_all(&bytes).unwrap();
    while device.wait_for_start() != (400, 500) {}
    assert!(device.next_frame().1);
}

#[test]
fn pause_stops_frames_until_resize() {
    let (stream, mut device) = streaming();
    stream.screen.animate();
    for _ in 0..5 {
        let (seq, _) = device.next_frame();
        device.ack(seq);
    }
    device.send(Message::Pause);
    // What was on its way.
    while let Ok(message) = device.messages.recv_timeout(ms(150)) {
        assert!(matches!(message, Message::Frame { .. }));
    }
    assert_eq!(stream.shared.state(), SessionState::Paused);
    let encoded = stream.screen.encoded();
    device.expect_silence(ms(400));
    assert_eq!(stream.screen.encoded(), encoded);

    device.resize(SIZE);
    device.expect_start(SIZE);
    assert!(device.next_frame().1);
    assert_eq!(stream.shared.state(), SessionState::Streaming);
}

#[test]
fn slow_device_never_has_more_than_three_unacked() {
    let (stream, mut device) = streaming();
    stream.screen.animate();
    let mut unacked = VecDeque::new();
    for _ in 0..3 {
        unacked.push_back(device.next_frame().0);
    }
    device.expect_silence(ms(300));
    let start = Instant::now();
    let mut received = 0;
    while start.elapsed() < SECOND {
        thread::sleep(ms(20));
        device.ack(unacked.pop_front().unwrap());
        unacked.push_back(device.next_frame().0);
        received += 1;
        assert!(device.messages.try_recv().is_err(), "more than three");
    }
    assert!(received > 20, "only {received} frames");
}

#[test]
fn a_late_ack_does_not_count_for_frames_after_start() {
    let (stream, mut device) = streaming();
    stream.screen.animate();
    let old: Vec<u32> = (0..3).map(|_| device.next_frame().0).collect();
    device.resize((800, 1280));
    device.expect_start((800, 1280));
    let new: Vec<u32> = (0..3).map(|_| device.next_frame().0).collect();
    assert!(new[0] > old[2]);
    for &seq in &old {
        device.ack(seq);
        device.rendered(seq);
    }
    device.expect_silence(ms(300));
    assert!(stream.shared.history().is_empty());
    // The real ones still count.
    device.ack(new[0]);
    device.rendered(new[0]);
    device.next_frame();
    thread::sleep(ms(50));
    assert_eq!(stream.shared.history().len(), 1);
}

#[test]
fn the_last_image_is_sent_when_the_screen_stops() {
    let (stream, mut device) = streaming();
    let (first, _) = device.next_frame();
    device.ack(first);
    let before = stream.screen.encoded();
    stream.screen.draw();
    let mut frames = Vec::new();
    while let Ok(Message::Frame { seq, keyframe, .. }) = device.messages.recv_timeout(ms(400)) {
        device.ack(seq);
        frames.push(keyframe);
    }
    // Once, and then three times to push it out of the decoder. Then the same in full
    // quality. The first image may have been repeated before.
    let expected = [false, false, false, false, true, false, false, false];
    assert!(frames.ends_with(&expected), "{frames:?}");
    assert!(stream.screen.encoded() >= before + expected.len());
    // Once is enough.
    device.expect_silence(ms(1000));
}

#[test]
fn latency_is_measured_on_new_images_only() {
    let (stream, mut device) = streaming();
    let mut seq = 0;
    // Everything that follows the first image.
    while let Ok(Message::Frame { seq: s, .. }) = device.messages.recv_timeout(ms(400)) {
        device.ack(s);
        device.rendered(s);
        seq = s;
    }
    thread::sleep(ms(50));
    let earlier = stream.shared.history();
    assert!(earlier.iter().all(|s| s.latency.is_none()), "{earlier:?}");

    stream.screen.draw();
    let (fresh, _) = device.next_frame();
    assert_eq!(fresh, seq + 1);
    device.ack(fresh);
    thread::sleep(ms(40));
    device.rendered(fresh);
    for _ in 0..3 {
        let (seq, _) = device.next_frame();
        device.ack(seq);
        device.rendered(seq);
    }
    thread::sleep(ms(50));
    let samples = &stream.shared.history()[earlier.len()..];
    assert_eq!(samples.len(), 4);
    let latency: Vec<Duration> = samples.iter().filter_map(|s| s.latency).collect();
    assert_eq!(latency.len(), 1);
    // The 40 ms above, as well as the two clocks could be matched on a busy PC.
    assert!((ms(25)..ms(150)).contains(&latency[0]), "{latency:?}");
    let stats = stream.shared.stats();
    assert_eq!(stats.latency_ms_p50, latency[0].as_secs_f32() * 1000.0);
    assert!(stats.fps > 0.0);
}

/// It waited for the device, not for us.
#[test]
fn an_image_from_before_start_has_no_latency() {
    let (stream, mut device) = streaming();
    device.send(Message::Pause);
    thread::sleep(ms(100));
    stream.screen.draw();
    thread::sleep(ms(100));
    device.resize(SIZE);
    device.wait_for_start();
    let (seq, _) = device.next_frame();
    device.ack(seq);
    // Time for the answer to the ping, without which there is no latency at all.
    thread::sleep(ms(50));
    device.rendered(seq);
    thread::sleep(ms(50));
    let samples = stream.shared.history();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].latency, None);
}

/// The device's clock may have stopped in the pause, so answers from before are wrong.
#[test]
fn pings_from_before_a_pause_do_not_count() {
    let (stream, mut device) = streaming();
    device.answers_pings.store(false, SeqCst);
    let first = device.last_ping.load(SeqCst);
    let start = Instant::now();
    while device.last_ping.load(SeqCst) == first {
        assert!(start.elapsed() < 2 * SECOND, "no ping");
        thread::sleep(ms(5));
    }
    let host_us = device.last_ping.load(SeqCst);
    // As if the device's clock were 5 seconds behind.
    let device_us = device.clock.now_us() - 5_000_000;
    let late = Message::Pong { host_us, device_us };
    device.send(Message::Pause);
    device.send(late.clone());
    thread::sleep(ms(50));
    assert_eq!(stream.shared.state(), SessionState::Paused);
    device.resize(SIZE);
    device.wait_for_start();
    // This one comes when the stream goes on, but answers the same ping.
    device.send(late);
    thread::sleep(ms(50));

    let show = |device: &mut Device| {
        let shown = stream.shared.history().len();
        // Everything that follows the image before.
        while let Ok(Message::Frame { seq, .. }) = device.messages.recv_timeout(ms(400)) {
            device.ack(seq);
        }
        stream.screen.draw();
        let (seq, _) = device.next_frame();
        device.ack(seq);
        device.rendered(seq);
        thread::sleep(ms(50));
        stream.shared.history()[shown].latency
    };
    assert_eq!(show(&mut device), None);

    // The next ping is answered, and then there is a latency again.
    device.answers_pings.store(true, SeqCst);
    thread::sleep(ms(1100));
    let latency = show(&mut device).expect("no latency");
    assert!(latency < ms(50), "{latency:?}");
}

#[test]
fn disconnect_ends_within_three_seconds() {
    let (stream, device) = streaming();
    stream.screen.animate();
    device.next_frame();
    device.stream.shutdown(std::net::Shutdown::Both).unwrap();
    let (result, _) = stream.end(3 * SECOND);
    let error = result.unwrap_err();
    assert_eq!(error.downcast_ref(), Some(&Lost::Closed), "{error:#}");
}

#[test]
fn silent_device_ends_after_three_seconds() {
    let (stream, device) = streaming();
    device.answers_pings.store(false, SeqCst);
    let (result, took) = stream.end(4 * SECOND);
    let error = result.unwrap_err();
    assert_eq!(error.downcast_ref(), Some(&Lost::Silent), "{error:#}");
    assert!((ms(2500)..ms(3300)).contains(&took), "{took:?}");
}

/// Switching a virtual display takes seconds, in which the device gets no pings.
#[test]
fn a_slow_source_is_not_a_silent_device() {
    let (stream, mut device) = streaming();
    let slow = 3500;
    let (first, _) = device.next_frame();
    device.ack(first);
    stream.screen.0.slow_configure.store(slow, SeqCst);
    device.resize((800, 1280));
    thread::sleep(ms(slow + 100));
    assert_eq!(device.wait_for_start(), (800, 1280));
    assert!(device.next_frame().1);
    stream.screen.0.slow_check.store(slow, SeqCst);
    thread::sleep(ms(slow + 1200));
    assert_eq!(stream.screen.0.slow_check.load(SeqCst), 0);
    assert!(!stream.thread.is_finished());

    // A cable that is pulled meanwhile is still noticed, 3 s after the source is done.
    device.answers_pings.store(false, SeqCst);
    stream.screen.0.slow_configure.store(slow, SeqCst);
    device.resize(SIZE);
    let (result, took) = stream.end(ms(slow) + 4 * SECOND);
    let error = result.unwrap_err();
    assert_eq!(error.downcast_ref(), Some(&Lost::Silent), "{error:#}");
    assert!(took > ms(slow + 2500), "{took:?}");
}

#[test]
fn answering_only_pings_is_enough() {
    let (stream, device) = streaming();
    thread::sleep(ms(3500));
    assert_eq!(stream.shared.state(), SessionState::Streaming);
    drop(device);
}

#[test]
fn silence_while_paused_does_not_end_the_session() {
    let (stream, mut device) = streaming();
    device.answers_pings.store(false, SeqCst);
    device.send(Message::Pause);
    thread::sleep(ms(3700));
    assert_eq!(stream.shared.state(), SessionState::Paused);
    assert!(!stream.thread.is_finished());
    device.resize(SIZE);
    device.wait_for_start();
    assert!(device.next_frame().1);
    // From now on it counts again.
    let (result, took) = stream.end(4 * SECOND);
    assert!(result.unwrap_err().is::<Lost>());
    assert!(took > ms(2500), "{took:?}");
}

#[test]
fn stop_wakes_a_sleeping_stream() {
    for paused in [false, true] {
        let (stream, mut device) = streaming();
        if paused {
            device.send(Message::Pause);
        }
        thread::sleep(ms(150));
        stream.stop();
        let (result, took) = stream.end(SECOND);
        result.unwrap();
        assert!(took < ms(100), "{took:?}");
    }
}

#[test]
fn stop_interrupts_a_write_that_is_stuck() {
    let (pc, _device_that_never_reads) = connection();
    let screen = Screen::default();
    screen.0.frame_size.store(7 << 20, SeqCst);
    let stream = Stream::new(pc, screen);
    stream.screen.animate();
    thread::sleep(ms(500));
    stream.stop();
    let (result, took) = stream.end(SECOND);
    result.unwrap();
    assert!(took < ms(200), "{took:?}");
}

#[test]
fn a_write_that_stays_stuck_ends_the_stream() {
    let (pc, _device_that_never_reads) = connection();
    let screen = Screen::default();
    screen.0.frame_size.store(7 << 20, SeqCst);
    let stream = Stream::new(pc, screen);
    stream.screen.animate();
    let (result, _) = stream.end(ms(3700));
    let error = result.unwrap_err();
    assert_eq!(error.downcast_ref(), Some(&Lost::Silent), "{error:#}");
}

#[test]
fn a_broken_source_ends_the_stream() {
    let (stream, _device) = streaming();
    stream.screen.0.broken.store(true, SeqCst);
    let (result, _) = stream.end(ms(1500));
    assert_eq!(result.unwrap_err().to_string(), "จอหาย");
}

#[test]
fn nonsense_from_the_device_ends_the_stream() {
    let (stream, mut device) = streaming();
    device.stream.write_all(&[99, 0, 0, 0, 0]).unwrap();
    let (result, _) = stream.end(SECOND);
    let error = result.unwrap_err();
    assert_eq!(error.downcast_ref(), Some(&Lost::Garbled), "{error:#}");
}

// ---- Session ----

/// A batch file in the place of `adb`, which writes down what it is asked.
struct FakeAdb {
    dir: PathBuf,
}

impl FakeAdb {
    /// `on_launch` is what it does when told to open the app.
    fn new(test: &str, on_launch: &str) -> FakeAdb {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(test);
        _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let script = format!(
            "@echo off\r\n\
             >>\"%~dp0log.txt\" echo %*\r\n\
             set \"args=%*\"\r\n\
             if not \"%args:dumpsys=%\"==\"%args%\" echo versionName=1.0\r\n\
             if not \"%args:devices=%\"==\"%args%\" type \"%~dp0devices.txt\"\r\n\
             if not \"%args:am start=%\"==\"%args%\" {on_launch}\r\n\
             exit /b 0\r\n"
        );
        fs::write(dir.join("adb.bat"), script).unwrap();
        fs::write(dir.join("castnoah.version"), "1.0").unwrap();
        fs::write(dir.join("log.txt"), "").unwrap();
        let fake = FakeAdb { dir };
        fake.attached(true);
        fake
    }

    fn attached(&self, attached: bool) {
        let device = if attached { "SERIAL device\r\n" } else { "" };
        let list = format!("List of devices attached\r\n{device}");
        fs::write(self.dir.join("devices.txt"), list).unwrap();
    }

    fn start(&self, screen: &Screen) -> Session {
        self.start_on("SERIAL", screen)
    }

    fn start_on(&self, serial: &str, screen: &Screen) -> Session {
        let screen = screen.clone();
        self.start_with(serial, move |patience| Ok(screen.source(patience)))
    }

    fn start_with(
        &self,
        serial: &str,
        open: impl FnOnce(&Patience) -> anyhow::Result<Box<dyn FrameSource>> + Send + 'static,
    ) -> Session {
        let adb = Adb::at(self.dir.join("adb.bat"));
        Session::start_with(adb, serial.into(), self.dir.clone(), open)
    }

    fn log(&self) -> Vec<String> {
        let log = fs::read_to_string(self.dir.join("log.txt")).unwrap();
        log.lines().map(str::to_owned).collect()
    }

    /// The port and token in the command that opens the app, once it has been given.
    fn launch(&self) -> (u16, [u8; 16]) {
        let start = Instant::now();
        loop {
            if let Some(line) = self.log().iter().find(|line| line.contains("am start")) {
                let after = |name: &str| {
                    let rest = line.split_once(name).unwrap().1;
                    rest.split_whitespace().next().unwrap().to_owned()
                };
                let token = parse_token(&after("--es token")).unwrap();
                return (after("--ei port").parse().unwrap(), token);
            }
            assert!(start.elapsed() < 10 * SECOND, "the app was not opened");
            thread::sleep(ms(10));
        }
    }

    /// Plays the app that has been opened.
    fn device(&self) -> Device {
        self.device_at(60)
    }

    fn device_at(&self, hz: u32) -> Device {
        let (port, token) = self.launch();
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.set_nodelay(true).unwrap();
        stream.write_all(&hello_at(token, hz)).unwrap();
        Device::new(stream)
    }

    /// The reverse entry that was made is gone, no other was touched, the app is stopped.
    fn assert_cleaned_up(&self) {
        let (port, _) = self.launch();
        let log = self.log();
        let count = |line: &str| log.iter().filter(|l| *l == line).count();
        let made = format!("-s SERIAL reverse tcp:{port} tcp:{port}");
        let removed = format!("-s SERIAL reverse --remove tcp:{port}");
        assert_eq!((count(&made), count(&removed)), (1, 1), "{log:#?}");
        let stop = "-s SERIAL shell am force-stop dev.castnoah.app";
        assert_eq!(count(stop), 1, "{log:#?}");
        let reverses = log.iter().filter(|l| l.contains("reverse")).count();
        assert_eq!(reverses, 2, "{log:#?}");
    }
}

fn wait_for_end(session: &Session) -> Option<String> {
    let start = Instant::now();
    loop {
        if let SessionState::Ended(note) = session.state() {
            return note;
        }
        assert!(start.elapsed() < 5 * SECOND, "{:?}", session.state());
        thread::sleep(ms(5));
    }
}

#[test]
fn session_streams_and_stops() {
    let adb = FakeAdb::new("session_streams_and_stops", "rem");
    let screen = Screen::default();
    let mut session = adb.start(&screen);
    assert_eq!(session.state(), SessionState::Connecting);
    let device = adb.device();
    device.expect_start(SIZE);
    assert!(device.next_frame().1);
    assert_eq!(session.state(), SessionState::Streaming);
    session.stop();
    assert_eq!(session.state(), SessionState::Ended(None));
    adb.assert_cleaned_up();
    // The installed version is right, so there was nothing to install.
    assert!(!adb.log().iter().any(|line| line.contains("install")));
    session.stop();
}

/// Behind a dark screen the app has nothing to draw on: it calls back, and then no picture is ever shown.
#[test]
fn session_wakes_the_device_first() {
    let adb = FakeAdb::new("session_wakes_the_device_first", "rem");
    let mut session = adb.start(&Screen::default());
    adb.launch();
    session.stop();
    let log = adb.log();
    let at = |what: &str| log.iter().position(|line| line.contains(what));
    let woken = at("-s SERIAL shell input keyevent KEYCODE_WAKEUP");
    let unlocked = at("-s SERIAL shell wm dismiss-keyguard");
    assert!(woken.is_some() && woken < unlocked, "{log:#?}");
    assert!(unlocked < at("am start"), "{log:#?}");
}

/// Whether a session counts as unplugged after the device closed the connection. `later` says
/// whether `adb` still lists the device then: at first, and half a second later.
fn unplugged_after_closing(test: &str, first: bool, later: bool) -> bool {
    let adb = FakeAdb::new(test, "rem");
    let session = adb.start(&Screen::default());
    let device = adb.device();
    device.expect_start(SIZE);
    assert!(!session.unplugged());
    adb.attached(first);
    device.stream.shutdown(std::net::Shutdown::Both).unwrap();
    thread::sleep(ms(500));
    adb.attached(later);
    let note = wait_for_end(&session).unwrap();
    assert_eq!(note.contains("หลุด"), session.unplugged(), "{note}");
    session.unplugged()
}

#[test]
fn a_pulled_cable_is_told_apart_from_a_closed_app() {
    let unplugged = unplugged_after_closing;
    assert!(unplugged("pulled", false, false));
    // `adb` can take a moment to notice.
    assert!(unplugged("pulled_and_noticed_late", true, false));
    assert!(!unplugged("app_closed", true, true));
}

/// The user had to pull the cable to get the picture back.
#[test]
fn a_device_that_does_not_answer_any_more_is_connected_anew() {
    let adb = FakeAdb::new("silent_is_reconnected", "rem");
    let session = adb.start(&Screen::default());
    let device = adb.device();
    device.expect_start(SIZE);
    device.answers_pings.store(false, SeqCst);
    wait_for_end(&session).unwrap();
    assert!(session.unplugged());
    assert!(!session.closed_on_device());
    let log = adb.log();
    assert_eq!(log.last().unwrap(), "-s SERIAL reconnect", "{log:#?}");
}

/// A phone with 90 Hz was held at 60.
#[test]
fn a_device_gets_as_many_pictures_as_its_screen_shows() {
    let adb = FakeAdb::new("as_many_pictures", "rem");
    let screen = Screen::default();
    let mut session = adb.start(&screen);
    let mut device = adb.device_at(90);
    let (width, height) = SIZE;
    let fps = 90;
    assert_eq!(device.next(), Message::Start { width, height, fps });
    screen.animate();
    let (start, mut frames) = (Instant::now(), 0);
    while start.elapsed() < 2 * SECOND {
        let (seq, _) = device.next_frame();
        device.ack(seq);
        device.rendered(seq);
        frames += 1;
    }
    assert!((165..=185).contains(&frames), "{frames} in 2 s");
    session.stop();
}

#[test]
fn a_session_that_was_stopped_is_not_unplugged() {
    let adb = FakeAdb::new("stopped_not_unplugged", "rem");
    let mut session = adb.start(&Screen::default());
    adb.device().expect_start(SIZE);
    adb.attached(false);
    session.stop();
    assert!(!session.unplugged());
}

#[test]
fn the_source_is_opened_only_after_the_device_connects() {
    let adb = FakeAdb::new("the_source_is_opened_only_after_the_device", "rem");
    let opened = Arc::new(AtomicUsize::new(0));
    let start = || {
        let opened = opened.clone();
        adb.start_with("SERIAL", move |patience| {
            opened.fetch_add(1, SeqCst);
            Ok(Screen::default().source(patience))
        })
    };
    let mut session = start();
    adb.launch();
    thread::sleep(ms(300));
    assert_eq!(opened.load(SeqCst), 0);
    session.stop();
    assert_eq!(opened.load(SeqCst), 0);

    fs::write(adb.dir.join("log.txt"), "").unwrap();
    let _session = start();
    adb.device().expect_start(SIZE);
    assert_eq!(opened.load(SeqCst), 1);
}

#[test]
fn the_source_is_gone_before_the_session_ends() {
    // It ends by itself, with a panic, and because it is told to.
    for how in ["broken", "panics", "stopped"] {
        let adb = FakeAdb::new(&format!("the_source_is_gone_{how}"), "rem");
        let screen = Screen::default();
        // Long enough to see an `Ended` that comes too early.
        screen.0.slow_drop.store(200, SeqCst);
        screen.0.panics.store(how == "panics", SeqCst);
        let mut session = adb.start(&screen);
        let device = adb.device();
        if how != "panics" {
            device.expect_start(SIZE);
        }
        assert!(!screen.0.dropped.load(SeqCst));
        screen.0.broken.store(how == "broken", SeqCst);
        if how == "stopped" {
            session.stop();
        }
        wait_for_end(&session);
        assert!(screen.0.dropped.load(SeqCst), "{how}");
    }
}

/// A session whose source waits in this function, or while it is opened.
fn waiting_in(function: &str, adb: &FakeAdb, screen: &Screen) -> (Session, Device) {
    let state = &screen.0;
    let open_waits = AtomicBool::new(function == "open");
    state
        .endless_configure
        .store(function == "configure", SeqCst);
    let opening = screen.clone();
    let session = adb.start_with("SERIAL", move |patience| {
        // Dropped if the wait fails, like a display that was just added.
        let source = opening.source(patience);
        opening.wait_if(&open_waits, patience)?;
        Ok(source)
    });
    let device = adb.device();
    if function == "check" {
        device.expect_start(SIZE);
        state.endless_check.store(true, SeqCst);
    }
    screen.expect_waiting();
    (session, device)
}

fn expect_dropped(screen: &Screen, limit: Duration) {
    let start = Instant::now();
    while !screen.0.dropped.load(SeqCst) {
        assert!(start.elapsed() < limit, "the source still waits");
        thread::sleep(ms(5));
    }
}

#[test]
fn a_stop_ends_a_source_that_waits() {
    for function in ["open", "configure", "check"] {
        let adb = FakeAdb::new(&format!("a_stop_ends_{function}"), "rem");
        let screen = Screen::default();
        let (mut session, _device) = waiting_in(function, &adb, &screen);
        thread::scope(|scope| {
            scope.spawn(|| session.stop());
            expect_dropped(&screen, ms(500));
        });
        assert_eq!(session.state(), SessionState::Ended(None), "{function}");
        adb.assert_cleaned_up();
    }
}

#[test]
fn a_lost_device_ends_a_source_that_waits() {
    for function in ["open", "configure", "check"] {
        for (attached, expected) in [(true, "ถูกปิด"), (false, "สาย")] {
            let adb = FakeAdb::new(&format!("a_loss_ends_{function}_{attached}"), "rem");
            let screen = Screen::default();
            let (session, device) = waiting_in(function, &adb, &screen);
            adb.attached(attached);
            device.stream.shutdown(std::net::Shutdown::Both).unwrap();
            expect_dropped(&screen, SECOND);
            let note = wait_for_end(&session).unwrap();
            assert!(note.contains(expected), "{function}: {note}");
            adb.assert_cleaned_up();
        }
    }
}

#[test]
fn closing_the_app_and_pulling_the_cable_are_told_apart() {
    for (attached, expected) in [(true, "ถูกปิด"), (false, "สาย")] {
        let adb = FakeAdb::new(&format!("closing_{attached}"), "rem");
        let session = adb.start(&Screen::default());
        let device = adb.device();
        device.expect_start(SIZE);
        adb.attached(attached);
        device.stream.shutdown(std::net::Shutdown::Both).unwrap();
        let note = wait_for_end(&session).unwrap();
        assert!(note.contains(expected), "{note}");
        adb.assert_cleaned_up();
    }
}

#[test]
fn cleans_up_when_the_app_does_not_open() {
    let adb = FakeAdb::new("cleans_up_when_the_app_does_not_open", "exit /b 1");
    let session = adb.start(&Screen::default());
    let note = wait_for_end(&session).unwrap();
    assert!(note.contains("เปิดแอปบนอุปกรณ์ไม่สำเร็จ"), "{note}");
    adb.assert_cleaned_up();
}

#[test]
fn cleans_up_after_a_panic() {
    let adb = FakeAdb::new("cleans_up_after_a_panic", "rem");
    let screen = Screen::default();
    screen.0.panics.store(true, SeqCst);
    let session = adb.start(&screen);
    let _device = adb.device();
    let note = wait_for_end(&session).unwrap();
    assert!(note.contains("ทำงานผิดพลาด"), "{note}");
    adb.assert_cleaned_up();
}

#[test]
fn stop_does_not_wait_for_the_device() {
    let adb = FakeAdb::new("stop_does_not_wait_for_the_device", "rem");
    let mut session = adb.start(&Screen::default());
    adb.launch();
    thread::sleep(ms(100));
    let start = Instant::now();
    session.stop();
    // Two calls of adb remain.
    assert!(start.elapsed() < SECOND, "{:?}", start.elapsed());
    assert_eq!(session.state(), SessionState::Ended(None));
    adb.assert_cleaned_up();
}

/// `adb -s` would take every one of these.
#[test]
fn refuses_devices_that_are_not_on_usb() {
    let adb = FakeAdb::new("refuses_devices_that_are_not_on_usb", "rem");
    let paired = "adb-SERIAL-x1Yz2A._adb-tls-connect._tcp";
    let list = format!(
        "List of devices attached\r\n\
         SERIAL device model:Phone\r\n\
         192.168.1.20:5555 device model:Wifi\r\n\
         {paired} device model:Paired\r\n\
         emulator-5554 device model:Emulator\r\n"
    );
    fs::write(adb.dir.join("devices.txt"), list).unwrap();
    for serial in [
        "192.168.1.20:5555",
        "192.168.1.20",
        paired,
        "emulator-5554",
        "model:Wifi",
    ] {
        let session = adb.start_on(serial, &Screen::default());
        let note = wait_for_end(&session).unwrap();
        assert!(note.contains(serial), "{note}");
        assert!(note.contains("สาย USB เท่านั้น"), "{note}");
    }
    // Nothing was asked of any device.
    let log = adb.log();
    assert!(log.iter().all(|line| line == "devices -l"), "{log:#?}");
}

#[test]
fn says_when_the_app_file_is_missing() {
    let adb = FakeAdb::new("says_when_the_app_file_is_missing", "rem");
    fs::remove_file(adb.dir.join("castnoah.version")).unwrap();
    let session = adb.start(&Screen::default());
    let note = wait_for_end(&session).unwrap();
    assert!(note.contains("castnoah.version"), "{note}");
}

// ---- With a real display ----

/// The displays without their handles, which change for all of them when one comes or goes.
fn arrangement() -> Vec<Display> {
    let mut displays = attached().unwrap();
    displays.iter_mut().for_each(|display| display.monitor = 0);
    displays
}

/// Plays the app until the picture has `size`, and returns when a picture of it has come.
fn show_until(device: &mut Device, size: (u32, u32)) {
    let start = Instant::now();
    let mut started = None;
    // Windows may not allow capturing the display for up to 45 s.
    while start.elapsed() < 60 * SECOND {
        match device
            .messages
            .recv_timeout(60 * SECOND)
            .expect("no message")
        {
            Message::Start { width, height, .. } => started = Some((width, height)),
            Message::Frame { seq, keyframe, .. } => {
                device.ack(seq);
                if started == Some(size) {
                    assert!(keyframe);
                    return;
                }
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
    panic!("no picture of {size:?}");
}

#[test]
#[ignore = "needs the Parsec driver"]
fn an_extended_display_lives_as_long_as_the_session() {
    let before = arrangement();
    let added = || {
        let mut displays = arrangement();
        displays.retain(|display| !before.contains(display));
        let sizes: Vec<_> = displays.iter().map(|display| display.size).collect();
        sizes
    };
    let adb = FakeAdb::new("an_extended_display", "rem");
    let real = Adb::at(adb.dir.join("adb.bat"));
    let mut session = Session::start(real, "SERIAL".into(), adb.dir.clone(), ScreenMode::Extend);
    adb.launch();
    thread::sleep(ms(500));
    assert_eq!(arrangement(), before, "too early");

    let start = Instant::now();
    let mut device = adb.device();
    show_until(&mut device, SIZE);
    println!("first frame {:?} after connecting", start.elapsed());
    assert_eq!(added(), [SIZE]);
    assert_eq!(session.unfitted(), None);

    // The device is turned several times, faster than the display can follow.
    for size in [(800, 1280), SIZE, (800, 1280), SIZE, (800, 1280)] {
        device.resize(size);
        thread::sleep(ms(150));
    }
    let start = Instant::now();
    show_until(&mut device, (800, 1280));
    // An earlier `Start` may have had the same size.
    while let Ok(Message::Start { .. } | Message::Frame { .. }) =
        device.messages.recv_timeout(2 * SECOND)
    {}
    println!("turned for the last time {:?} ago", start.elapsed());
    assert_eq!(session.state(), SessionState::Streaming);
    assert_eq!(added(), [(800, 1280)]);

    // No display has this size.
    device.resize((1234, 566));
    show_until(&mut device, (1234, 566));
    let unfitted = session.unfitted().unwrap();
    assert_eq!((unfitted.window, unfitted.bars), ((1234, 566), true));
    let fitted = added();
    assert_eq!(fitted.len(), 1);

    device.send(Message::Pause);
    thread::sleep(ms(1500));
    assert_eq!(session.state(), SessionState::Paused);
    assert_eq!(added(), fitted);

    session.stop();
    assert_eq!(session.state(), SessionState::Ended(None));
    assert_eq!(arrangement(), before);
}

/// While the display is added, while Windows does not allow capturing it, and later.
#[test]
#[ignore = "needs the Parsec driver"]
fn an_extended_session_can_be_stopped_at_any_time() {
    let before = arrangement();
    for delay in [500, 2000, 5000] {
        let adb = FakeAdb::new(&format!("stopped_after_{delay}"), "rem");
        let real = Adb::at(adb.dir.join("adb.bat"));
        let mut session =
            Session::start(real, "SERIAL".into(), adb.dir.clone(), ScreenMode::Extend);
        let mut device = adb.device();
        // Turned while the display is not there yet.
        thread::sleep(ms(300));
        device.resize((800, 1280));
        thread::sleep(ms(delay - 300));
        let state = session.state();
        let start = Instant::now();
        session.stop();
        println!("{state:?}: stopped in {:?}", start.elapsed());
        assert!(start.elapsed() < 11 * SECOND);
        assert_eq!(session.state(), SessionState::Ended(None));
        // The driver may remove it just after we stop waiting.
        while arrangement() != before {
            assert!(start.elapsed() < 13 * SECOND, "still there");
            thread::sleep(ms(20));
        }
        adb.assert_cleaned_up();
    }
}

#[test]
#[ignore = "needs the Parsec driver"]
fn a_device_that_turns_while_the_display_opens_gets_its_last_direction() {
    let before = arrangement();
    let adb = FakeAdb::new("turned_while_opening", "rem");
    let real = Adb::at(adb.dir.join("adb.bat"));
    let mut session = Session::start(real, "SERIAL".into(), adb.dir.clone(), ScreenMode::Extend);
    let mut device = adb.device();
    for size in [(800, 1280), SIZE, (800, 1280)] {
        thread::sleep(ms(700));
        device.resize(size);
    }
    let start = Instant::now();
    show_until(&mut device, (800, 1280));
    println!("shown {:?} after the last turn", start.elapsed());
    let mut now = arrangement();
    now.retain(|display| !before.contains(display));
    let sizes: Vec<_> = now.iter().map(|display| display.size).collect();
    assert_eq!(sizes, [(800, 1280)]);
    session.stop();
    assert_eq!(arrangement(), before);
}
