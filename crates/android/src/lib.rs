//! Android side of CastNoah: shows what the PC sends, on the whole screen.
//!
//! Everything happens on the thread of `android_main`. The network reader and the
//! decoder's callbacks only pass on what they get and wake it. So nothing is locked, and
//! the decoder can be released at any moment, as it must be when Android takes the
//! window away.

mod decoder;
mod net;

use std::collections::VecDeque;
use std::sync::LazyLock;
use std::time::Instant;

use android_activity::input::{InputEvent, KeyAction, Keycode};
use android_activity::{AndroidApp, InputStatus, MainEvent, PollEvent, WindowManagerFlags};
use anyhow::{Context, bail};
use castnoah_proto::{Message, VERSION, parse_token};
use jni::objects::{JObject, JString, JValue};
use jni::{JavaVM, jni_sig, jni_str};
use ndk::native_window::NativeWindow;

use decoder::{Decoder, Frame};
use net::Connection;

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    app.set_window_flags(
        WindowManagerFlags::KEEP_SCREEN_ON,
        WindowManagerFlags::empty(),
    );
    // Returning closes the app. By then, `run` has released the window and disconnected.
    match Target::from_intent(&app).and_then(|target| Receiver::new(&app, target).run()) {
        Ok(()) => println!("closed by the user or the system"),
        Err(e) => eprintln!("closing: {e:#}"),
    }
}

/// Where to connect, as the PC says when it opens the app.
struct Target {
    port: u16,
    token: [u8; 16],
}

impl Target {
    fn from_intent(app: &AndroidApp) -> anyhow::Result<Target> {
        let activity = app.activity_as_ptr().cast();
        let (port, token) =
            JavaVM::singleton()?.attach_current_thread(|env| -> jni::errors::Result<_> {
                // SAFETY: `app` keeps its global reference to the activity alive.
                let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
                let intent = env
                    .call_method(
                        &activity,
                        jni_str!("getIntent"),
                        jni_sig!(() -> android.content.Intent),
                        &[],
                    )?
                    .l()?;
                let name = env.new_string("port")?;
                let port = env
                    .call_method(
                        &intent,
                        jni_str!("getIntExtra"),
                        jni_sig!((name: JString, default: jint) -> jint),
                        &[JValue::Object(&name), JValue::Int(0)],
                    )?
                    .i()?;
                let name = env.new_string("token")?;
                let token = env
                    .call_method(
                        &intent,
                        jni_str!("getStringExtra"),
                        jni_sig!((name: JString) -> JString),
                        &[JValue::Object(&name)],
                    )?
                    .l()?;
                if token.is_null() {
                    return Ok((port, String::new()));
                }
                let token = env.cast_local::<JString>(token)?;
                Ok((port, token.try_to_string(env)?))
            })?;
        let port = u16::try_from(port).ok().filter(|&port| port != 0);
        port.zip(parse_token(&token))
            .map(|(port, token)| Target { port, token })
            .context("not opened by the PC: no valid port and token")
    }
}

struct Receiver<'a> {
    app: &'a AndroidApp,
    target: Target,
    window: Option<NativeWindow>,
    /// Exists only while there is a window, from `Start` on.
    decoder: Option<Decoder>,
    /// Frames that have arrived and are not acknowledged yet.
    frames: VecDeque<Frame>,
    /// Opened when the first window appears.
    connection: Option<Connection>,
    /// The window size as last sent to the PC; `None` while there is no window.
    sent_size: Option<(u32, u32)>,
}

impl<'a> Receiver<'a> {
    fn new(app: &'a AndroidApp, target: Target) -> Self {
        Receiver {
            app,
            target,
            window: None,
            decoder: None,
            frames: VecDeque::new(),
            connection: None,
            sent_size: None,
        }
    }

    /// Returns when the user or the system closes the app, and fails when the
    /// connection is lost.
    fn run(mut self) -> anyhow::Result<()> {
        loop {
            let mut close = false;
            self.app.poll_events(None, |event| {
                if let PollEvent::Main(event) = event {
                    close = self.handle_event(event);
                }
            });
            if close {
                return Ok(());
            }
            // A wake-up can be hidden behind another event, so look every time.
            self.report_window()?;
            self.handle_messages()?;
            self.advance_decoder()?;
        }
    }

    /// Android waits for this to return, so it must be quick. Returns whether to close.
    fn handle_event(&mut self, event: MainEvent) -> bool {
        match event {
            MainEvent::InitWindow { .. } => self.window = self.app.native_window(),
            MainEvent::TerminateWindow { .. } => {
                // In this order: the decoder draws into the window.
                self.decoder = None;
                self.window = None;
            }
            MainEvent::InputAvailable => return self.back_pressed(),
            MainEvent::Destroy => return true,
            _ => {}
        }
        false
    }

    /// Reads all waiting input.
    fn back_pressed(&self) -> bool {
        let mut pressed = false;
        let Ok(mut events) = self.app.input_events_iter() else {
            return false;
        };
        while events.next(|event| match event {
            InputEvent::KeyEvent(key) if key.key_code() == Keycode::Back => {
                pressed |= key.action() == KeyAction::Up;
                InputStatus::Handled
            }
            _ => InputStatus::Unhandled,
        }) {}
        pressed
    }

    /// Tells the PC when the window has appeared, changed its size or gone.
    fn report_window(&mut self) -> anyhow::Result<()> {
        let size = match &self.window {
            None => None,
            Some(window) => match (window.width().try_into(), window.height().try_into()) {
                (Ok(width @ 1..), Ok(height @ 1..)) => Some((width, height)),
                _ => bail!("the window has no size"),
            },
        };
        if size == self.sent_size {
            return Ok(());
        }
        match (&mut self.connection, size) {
            (Some(connection), Some((width, height))) => {
                connection.send(&Message::Resize { width, height })?;
            }
            (Some(connection), None) => connection.send(&Message::Pause)?,
            (None, Some((width, height))) => {
                let mut connection = Connection::open(self.target.port, self.app.create_waker())
                    .context("cannot connect to the PC")?;
                connection.send(&Message::Hello {
                    version: VERSION,
                    token: self.target.token,
                    width,
                    height,
                })?;
                self.connection = Some(connection);
            }
            (None, None) => {}
        }
        self.sent_size = size;
        Ok(())
    }

    fn handle_messages(&mut self) -> anyhow::Result<()> {
        let Some(connection) = &mut self.connection else {
            return Ok(());
        };
        while let Some(message) = connection.receive().context("connection lost")? {
            match message {
                Message::Start { width, height, fps } => {
                    // What is left belongs to the old size.
                    discard(&mut self.frames, connection)?;
                    // The window takes only one decoder at a time.
                    self.decoder = None;
                    if let Some(window) = &self.window {
                        let waker = self.app.create_waker();
                        self.decoder = Some(Decoder::new(window, (width, height), fps, waker)?);
                    }
                }
                Message::Frame { seq, data, .. } => self.frames.push_back(Frame { seq, data }),
                Message::Ping { host_us } => connection.send(&Message::Pong {
                    host_us,
                    device_us: now_us(),
                })?,
                other => bail!("unexpected message: {other:?}"),
            }
        }
        Ok(())
    }

    fn advance_decoder(&mut self) -> anyhow::Result<()> {
        let Some(connection) = &mut self.connection else {
            return Ok(());
        };
        let Some(decoder) = &mut self.decoder else {
            // Sent before the PC knew that the window was gone.
            return discard(&mut self.frames, connection);
        };
        let progress = decoder.advance(&mut self.frames)?;
        // Some decoders hold on to a frame until the next one comes. So the PC must not
        // wait for a frame to be shown, only for it to be queued.
        for seq in progress.queued {
            connection.send(&Message::Ack { seq })?;
        }
        if let Some(seq) = progress.rendered {
            connection.send(&Message::Rendered {
                seq,
                device_us: now_us(),
            })?;
        }
        Ok(())
    }
}

/// Drops frames. The PC still counts them until they are acknowledged.
fn discard(frames: &mut VecDeque<Frame>, connection: &mut Connection) -> anyhow::Result<()> {
    for frame in frames.drain(..) {
        connection.send(&Message::Ack { seq: frame.seq })?;
    }
    Ok(())
}

/// Microseconds on this device's monotonic clock, since the app first asked.
fn now_us() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64
}
