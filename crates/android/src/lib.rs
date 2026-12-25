//! Android side of Cast: shows what the PC sends, on the whole screen.
//!
//! Everything happens on the thread of `android_main`. The network reader and the
//! decoder's callbacks only pass on what they get and wake it. So nothing is locked, and
//! the decoder can be released at any moment, as it must be when Android takes the
//! window away.

mod decoder;
mod net;

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use android_activity::input::{InputEvent, KeyAction, Keycode, MotionAction, MotionEvent};
use android_activity::{AndroidApp, InputStatus, MainEvent, PollEvent, WindowManagerFlags};
use anyhow::{Context, bail};
use castnoah_proto::viewer::{Viewer, Window};
use castnoah_proto::{Message, VERSION, parse_token};
use jni::objects::{JObject, JObjectArray, JString, JValue};
use jni::sys::jint;
use jni::{Env, JavaVM, jni_sig, jni_str};
use ndk::native_window::{FrameRateCompatibility, NativeWindow};

use decoder::Decoder;
use net::Connection;

/// A PC that says nothing for this long will not come back. It can be busy with its displays
/// for 45 s. Without an end, the device would show a black or frozen picture for ever.
const SILENCE: Duration = Duration::from_secs(60);
/// For a device that does not say how often it can show another picture.
const USUAL_HZ: u32 = 60;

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
    /// Opened when the first window appears.
    connection: Option<Connection>,
    viewer: Viewer,
    hz: u32,
    /// When the PC said something last.
    heard: Instant,
}

impl<'a> Receiver<'a> {
    fn new(app: &'a AndroidApp, target: Target) -> Self {
        Receiver {
            app,
            target,
            window: None,
            decoder: None,
            connection: None,
            viewer: Viewer::default(),
            hz: fastest(app),
            heard: Instant::now(),
        }
    }

    /// Returns when the user or the system closes the app. Fails when the connection is
    /// lost, or the decoder keeps failing.
    fn run(mut self) -> anyhow::Result<()> {
        loop {
            // Rounded up: Android counts in whole milliseconds.
            let timeout = self
                .viewer
                .next_check()
                .into_iter()
                .chain(self.gives_up())
                .min()
                .map(|at| at.saturating_duration_since(Instant::now()) + Duration::from_millis(1));
            let mut close = false;
            self.app.poll_events(timeout, |event| {
                if let PollEvent::Main(event) = event {
                    close = self.handle_event(event);
                }
            });
            if close {
                return Ok(());
            }
            // A wake-up can be hidden behind another event, so look every time.
            self.viewer.window(self.window_state(), Instant::now());
            self.handle_messages()?;
            if self.gives_up().is_some_and(|at| Instant::now() >= at) {
                bail!("the PC has been silent for too long");
            }
            self.advance_decoder()?;
            self.send_messages()?;
        }
    }

    /// When to close because the PC says nothing. It is not to say anything while there is no
    /// window.
    fn gives_up(&self) -> Option<Instant> {
        (self.connection.is_some() && self.window.is_some()).then(|| self.heard + SILENCE)
    }

    /// Android waits for this to return, so it must be quick. Returns whether to close.
    fn handle_event(&mut self, event: MainEvent) -> bool {
        match event {
            MainEvent::InitWindow { .. } => {
                self.window = self.app.native_window();
                self.heard = Instant::now();
                hide_system_bars(self.app);
            }
            // The bars can have come back while something else had the focus.
            MainEvent::GainedFocus => hide_system_bars(self.app),
            MainEvent::TerminateWindow { .. } => {
                // In this order: the decoder draws into the window.
                self.decoder = None;
                self.window = None;
            }
            MainEvent::InputAvailable => return self.read_input(),
            MainEvent::Destroy => return true,
            _ => {}
        }
        false
    }

    /// Reads all waiting input, and passes touches on. Returns whether to go back.
    fn read_input(&mut self) -> bool {
        let mut pressed = false;
        let Ok(mut events) = self.app.input_events_iter() else {
            return false;
        };
        while events.next(|event| match event {
            InputEvent::KeyEvent(key) if key.key_code() == Keycode::Back => {
                pressed |= key.action() == KeyAction::Up;
                InputStatus::Handled
            }
            InputEvent::MotionEvent(motion) => touched(&mut self.viewer, motion),
            _ => InputStatus::Unhandled,
        }) {}
        pressed
    }

    fn window_state(&self) -> Window {
        let Some(window) = &self.window else {
            return Window::Gone;
        };
        // Android can take the window apart before it says so. The size is then an error.
        match (window.width().try_into(), window.height().try_into()) {
            (Ok(width @ 1..), Ok(height @ 1..)) => Window::Shown((width, height)),
            _ => Window::Unknown,
        }
    }

    fn handle_messages(&mut self) -> anyhow::Result<()> {
        while let Some(connection) = &mut self.connection
            && let Some(message) = connection.receive().context("connection lost")?
        {
            self.heard = Instant::now();
            match message {
                Message::Start { width, height, fps } => {
                    // The window takes only one decoder at a time.
                    self.decoder = None;
                    if self.viewer.start()
                        && let Some(window) = &self.window
                    {
                        // Some devices show video more slowly than they can unless asked. It is
                        // only a wish.
                        _ = window.set_frame_rate(fps as f32, FrameRateCompatibility::Default);
                        let waker = self.app.create_waker();
                        match Decoder::new(window, (width, height), fps, waker) {
                            Ok(decoder) => self.decoder = Some(decoder),
                            Err(e) => self.decoder_failed(e)?,
                        }
                    }
                }
                Message::Frame { seq, data, .. } => self.viewer.frame(seq, data),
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
        match &mut self.decoder {
            Some(decoder) => match decoder.advance(&mut self.viewer) {
                Ok(()) => Ok(()),
                Err(e) => self.decoder_failed(e),
            },
            None => Ok(()),
        }
    }

    /// Lets go of the decoder. Fails if it is not worth trying again.
    fn decoder_failed(&mut self, error: anyhow::Error) -> anyhow::Result<()> {
        self.decoder = None;
        if !self.viewer.decoder_failed(Instant::now()) {
            return Err(error.context("the decoder keeps failing"));
        }
        eprintln!("decoder dropped: {error:#}");
        Ok(())
    }

    fn send_messages(&mut self) -> anyhow::Result<()> {
        for message in self.viewer.take_messages() {
            match (&mut self.connection, message) {
                (Some(connection), message) => connection.send(&message)?,
                (None, Message::Resize { width, height }) => {
                    let mut connection =
                        Connection::open(self.target.port, self.app.create_waker())
                            .context("cannot connect to the PC")?;
                    connection.send(&Message::Hello {
                        version: VERSION,
                        token: self.target.token,
                        width,
                        height,
                        hz: self.hz,
                    })?;
                    self.connection = Some(connection);
                }
                // Without a connection, only a first window can have caused a message.
                (None, _) => {}
            }
        }
        Ok(())
    }
}

/// Passes a touch on. A pen, or a mouse with a button pressed, counts as a finger.
fn touched(viewer: &mut Viewer, motion: &MotionEvent) -> InputStatus {
    let action = motion.action();
    let lifted = match action {
        MotionAction::Down | MotionAction::PointerDown | MotionAction::Move => None,
        // Still among the pointers.
        MotionAction::PointerUp => Some(motion.pointer_index()),
        MotionAction::Up | MotionAction::Cancel => {
            viewer.touched([], action == MotionAction::Cancel);
            return InputStatus::Handled;
        }
        _ => return InputStatus::Unhandled,
    };
    let fingers = motion
        .pointers()
        .filter(|pointer| Some(pointer.pointer_index()) != lifted)
        .map(|pointer| (pointer.pointer_id(), pointer.x(), pointer.y()));
    viewer.touched(fingers, false);
    InputStatus::Handled
}

/// How often the display can show another picture in a second, at the size it has now. Asks
/// Android to use that while this app is in front.
fn fastest(app: &AndroidApp) -> u32 {
    match fastest_mode(app) {
        Ok((id, hz)) => {
            let on_main_thread = app.clone();
            app.run_on_java_main_thread(Box::new(move || {
                if let Err(e) = try_prefer_mode(&on_main_thread, id) {
                    eprintln!("the refresh rate stays: {e}");
                }
            }));
            println!("the display can show {hz} pictures a second");
            hz.round() as u32
        }
        Err(e) => {
            eprintln!("the refresh rate is unknown: {e}");
            USUAL_HZ
        }
    }
}

/// The id and the refresh rate of the fastest mode with the size of the current one.
fn fastest_mode(app: &AndroidApp) -> jni::errors::Result<(jint, f32)> {
    let activity = app.activity_as_ptr().cast();
    JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: `app` keeps its global reference to the activity alive.
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        let display = env
            .call_method(
                &activity,
                jni_str!("getDisplay"),
                jni_sig!(() -> android.view.Display),
                &[],
            )?
            .l()?;
        let current = env
            .call_method(
                &display,
                jni_str!("getMode"),
                jni_sig!(() -> android.view.Display::Mode),
                &[],
            )?
            .l()?;
        let modes = env
            .call_method(
                &display,
                jni_str!("getSupportedModes"),
                jni_sig!(() -> [android.view.Display::Mode]),
                &[],
            )?
            .l()?;
        let modes = env.cast_local::<JObjectArray>(modes)?;
        let (mut id, mut hz, size) = read_mode(env, &current)?;
        for i in 0..modes.len(env)? {
            let mode = modes.get_element(env, i)?;
            let (its_id, its_hz, its_size) = read_mode(env, &mode)?;
            if its_size == size && its_hz > hz {
                (id, hz) = (its_id, its_hz);
            }
        }
        Ok((id, hz))
    })
}

/// The id, the refresh rate, and the width and height of a mode.
fn read_mode(env: &mut Env, mode: &JObject) -> jni::errors::Result<(jint, f32, (jint, jint))> {
    let mut number = |name| env.call_method(mode, name, jni_sig!(() -> jint), &[])?.i();
    let id = number(jni_str!("getModeId"))?;
    let size = (
        number(jni_str!("getPhysicalWidth"))?,
        number(jni_str!("getPhysicalHeight"))?,
    );
    let hz = env
        .call_method(
            mode,
            jni_str!("getRefreshRate"),
            jni_sig!(() -> jfloat),
            &[],
        )?
        .f()?;
    Ok((id, hz, size))
}

/// Only for the Java main thread, like `try_hide_system_bars`.
fn try_prefer_mode(app: &AndroidApp, id: jint) -> jni::errors::Result<()> {
    let activity = app.activity_as_ptr().cast();
    JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: `app` keeps its global reference to the activity alive.
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        let window = env
            .call_method(
                &activity,
                jni_str!("getWindow"),
                jni_sig!(() -> android.view.Window),
                &[],
            )?
            .l()?;
        let wishes = env
            .call_method(
                &window,
                jni_str!("getAttributes"),
                jni_sig!(() -> android.view.WindowManager::LayoutParams),
                &[],
            )?
            .l()?;
        env.set_field(
            &wishes,
            jni_str!("preferredDisplayModeId"),
            jni_sig!(jint),
            JValue::Int(id),
        )?;
        env.call_method(
            &window,
            jni_str!("setAttributes"),
            jni_sig!((wishes: android.view.WindowManager::LayoutParams)),
            &[JValue::Object(&wishes)],
        )?;
        Ok(())
    })
}

/// Hides the status bar and the navigation bar, soon after this returns. A swipe from the
/// edge shows them for a moment. The space around the camera stays free.
fn hide_system_bars(app: &AndroidApp) {
    let on_main_thread = app.clone();
    app.run_on_java_main_thread(Box::new(move || {
        if let Err(e) = try_hide_system_bars(&on_main_thread) {
            eprintln!("the system bars stay: {e}");
        }
    }));
}

/// Only for the Java main thread. A Java exception is cleared and becomes the error.
fn try_hide_system_bars(app: &AndroidApp) -> jni::errors::Result<()> {
    /// `WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE`
    const SHOW_TRANSIENT_BARS_BY_SWIPE: jint = 2;

    let activity = app.activity_as_ptr().cast();
    JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: `app` keeps its global reference to the activity alive.
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        let window = env
            .call_method(
                &activity,
                jni_str!("getWindow"),
                jni_sig!(() -> android.view.Window),
                &[],
            )?
            .l()?;
        env.call_method(
            &window,
            jni_str!("setDecorFitsSystemWindows"),
            jni_sig!((fits: jboolean)),
            &[JValue::Bool(false)],
        )?;
        let controller = env
            .call_method(
                &window,
                jni_str!("getInsetsController"),
                jni_sig!(() -> android.view.WindowInsetsController),
                &[],
            )?
            .l()?;
        env.call_method(
            &controller,
            jni_str!("setSystemBarsBehavior"),
            jni_sig!((behavior: jint)),
            &[JValue::Int(SHOW_TRANSIENT_BARS_BY_SWIPE)],
        )?;
        let system_bars = env
            .call_static_method(
                jni_str!("android/view/WindowInsets$Type"),
                jni_str!("systemBars"),
                jni_sig!(() -> jint),
                &[],
            )?
            .i()?;
        env.call_method(
            &controller,
            jni_str!("hide"),
            jni_sig!((types: jint)),
            &[JValue::Int(system_bars)],
        )?;
        Ok(())
    })
}

/// Microseconds on this device's monotonic clock, since the app first asked.
fn now_us() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64
}
