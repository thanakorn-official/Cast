//! Tries the Android app on a real device: installs and opens it, sends it the primary
//! display, and prints every message it sends back.
//!
//! `cargo xtask apk`, then `cargo run --release --example hello -- <serial> [seconds]`

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{BufReader, BufWriter, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, bail, ensure};
use castnoah_host::adb::Adb;
use castnoah_host::capture::Capture;
use castnoah_host::encoder::Encoder;
use castnoah_host::gate::FrameGate;
use castnoah_host::layout::encode_size;
use castnoah_proto::{Message, VERSION, read_message, write_message};

const FPS: u32 = 60;
const BITRATE: u32 = 8_000_000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const SECOND: Duration = Duration::from_secs(1);

enum Event {
    Captured,
    Received(Message),
    Lost(std::io::Error),
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let serial = args.next().context("usage: hello <serial> [seconds]")?;
    let seconds = args.next().map_or(Ok(10), |s| s.parse())?;

    let adb = Adb::locate()?;
    install(&adb, &serial)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = listener.local_addr()?.port();
    adb.reverse(&serial, port)?;
    let result = show(&adb, &serial, &listener, Duration::from_secs(seconds));
    adb.remove_reverse(&serial, port)?;
    result
}

fn install(adb: &Adb, serial: &str) -> anyhow::Result<()> {
    let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dist");
    let version = std::fs::read_to_string(dist.join("castnoah.version"))
        .context("run `cargo xtask apk` first")?;
    let installed = adb.installed_version(serial)?;
    println!("installed: {installed:?}, built: {version}");
    if installed.as_ref() != Some(&version) {
        adb.install(serial, &dist.join("castnoah.apk"))?;
        let installed = adb.installed_version(serial)?;
        ensure!(installed.as_ref() == Some(&version), "got {installed:?}");
        println!("installed {version}");
    }
    Ok(())
}

fn show(adb: &Adb, serial: &str, listener: &TcpListener, duration: Duration) -> anyhow::Result<()> {
    let token = random_token();
    adb.launch(serial, listener.local_addr()?.port(), &token)?;
    let opened = Instant::now();
    let stream = accept(listener)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut size = match read_message(&mut reader)? {
        Message::Hello {
            version: VERSION,
            token: got,
            width,
            height,
        } if got == token => (width, height),
        other => bail!("not the expected Hello: {other:?}"),
    };
    println!("Hello, right token, {size:?}, after {:?}", opened.elapsed());

    let (sender, events) = mpsc::channel();
    let capture = Capture::primary({
        let sender = sender.clone();
        move || _ = sender.send(Event::Captured)
    })?;
    thread::spawn(move || receive(&mut reader, &sender));

    let mut writer = BufWriter::new(stream);
    let mut send = |message: &Message| {
        write_message(&mut writer, message)?;
        writer.flush()
    };
    let mut gate = FrameGate::new(FPS);
    // `None` while the device shows nothing.
    let mut encoder = None;
    let mut restart = true;
    let mut sent_at = HashMap::new();
    let mut second = Second::default();
    let start = Instant::now();
    let mut next_second = start + SECOND;
    while start.elapsed() < duration {
        if restart {
            restart = false;
            let (width, height) = encode_size(size);
            encoder = Some(Encoder::new(
                capture.device(),
                capture.size(),
                (width, height),
                FPS,
                BITRATE,
            )?);
            send(&Message::Start {
                width,
                height,
                fps: FPS,
            })?;
            println!("sent Start {width}x{height}");
            gate = FrameGate::new(FPS);
            gate.offer();
        }
        let now = Instant::now();
        if now >= next_second {
            next_second += SECOND;
            println!("{}", std::mem::take(&mut second));
            let host_us = start.elapsed().as_micros() as u64;
            send(&Message::Ping { host_us })?;
        }
        if let Some(encoder) = &mut encoder
            && let Some(image) = capture.latest()
            && let Some(seq) = gate.poll(now)
        {
            for frame in encoder.encode(&image, false)? {
                sent_at.insert(seq, Instant::now());
                second.sent += 1;
                second.largest = second.largest.max(frame.data.len());
                send(&Message::Frame {
                    seq,
                    keyframe: frame.keyframe,
                    data: frame.data,
                })?;
            }
        }
        let due = gate.next_deadline().filter(|_| encoder.is_some());
        let wake = due.map_or(next_second, |due| due.min(next_second));
        match events.recv_timeout(wake.saturating_duration_since(Instant::now())) {
            Ok(Event::Captured) => gate.offer(),
            Ok(Event::Received(message)) => {
                println!("  {:>9.3?} {message:?}", start.elapsed());
                match message {
                    Message::Ack { seq } => gate.ack(seq),
                    Message::Rendered { seq, .. } => {
                        second.rendered += 1;
                        second.delay +=
                            sent_at.remove(&seq).map_or(Duration::ZERO, |t| t.elapsed());
                    }
                    Message::Pause => encoder = None,
                    Message::Resize { width, height } => {
                        size = (width, height);
                        restart = true;
                    }
                    Message::Pong { host_us, .. } => {
                        let sent = Duration::from_micros(host_us);
                        println!("  round trip {:?}", start.elapsed() - sent);
                    }
                    other => bail!("unexpected: {other:?}"),
                }
            }
            Ok(Event::Lost(e)) => {
                println!("the app disconnected after {:?}: {e}", start.elapsed());
                return Ok(());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => bail!("no more events"),
        }
    }
    println!("done; disconnecting, which closes the app");
    Ok(())
}

fn receive(reader: &mut BufReader<TcpStream>, sender: &Sender<Event>) {
    loop {
        let event = read_message(reader).map_or_else(Event::Lost, Event::Received);
        let last = matches!(event, Event::Lost(_));
        if sender.send(event).is_err() || last {
            break;
        }
    }
}

/// Waits for the app, but not forever.
fn accept(listener: &TcpListener) -> anyhow::Result<TcpStream> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false)?;
                stream.set_nodelay(true)?;
                return Ok(stream);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
        ensure!(Instant::now() < deadline, "the app did not connect");
        thread::sleep(Duration::from_millis(10));
    }
}

/// `RandomState` is seeded by the system's random numbers. Enough for a test tool.
fn random_token() -> [u8; 16] {
    let half = || RandomState::new().build_hasher().finish().to_le_bytes();
    let mut token = [0; 16];
    token[..8].copy_from_slice(&half());
    token[8..].copy_from_slice(&half());
    token
}

/// Counts for one second.
#[derive(Default)]
struct Second {
    sent: u32,
    rendered: u32,
    /// Sum of the times from sending a frame to hearing that it was shown.
    delay: Duration,
    largest: usize,
}

impl std::fmt::Display for Second {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "sent {} fps, rendered {} fps, {:.1?} from send to Rendered, largest {} bytes",
            self.sent,
            self.rendered,
            self.delay / self.rendered.max(1),
            self.largest,
        )
    }
}
