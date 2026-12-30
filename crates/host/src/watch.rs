//! A window with the screen of another PC, whose mouse and keyboard are used by using it.

use std::cell::RefCell;
use std::io::{BufReader, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Context;
use castnoah_proto::viewer::{Viewer, Window};
use castnoah_proto::{Message, VERSION, read_message, write_message};
use castnoah_share::wire::Closed;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, VK_F4, VK_F11, VK_RETURN, VK_SNAPSHOT,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::picture::{Canvas, Decoded, Decoder, device, place_in};
use crate::say;
use crate::sign::{INK, fill, rgb};
use crate::words::Words;

/// How long a lost connection is tried again.
const PATIENCE: Duration = Duration::from_secs(20);
/// The ground while there is no picture yet: that of the window in the dark.
const WAITS: COLORREF = rgb(0x141216);
const TRY_EVERY: u32 = 1000;
/// The other PC makes a new picture for each size, so only the last one of a drag counts.
const SETTLES: u32 = 400;
const DECODER_AGAIN: u32 = 300;
const LEAST: (i32, i32) = (320, 240);

/// Something has arrived from another thread.
const WAKE: u32 = WM_APP;
/// The window may have another size. Told later, as Windows tells of it in the middle of other work.
const LOOK: u32 = WM_APP + 1;
const TELL_SIZE: usize = 1;
const DIAL: usize = 2;

/// Gets a connection to the screen of the other PC, and may take a while.
pub type Dial = dyn Fn() -> Result<TcpStream, Closed> + Send + Sync;

/// The window, until it is dropped or the user closes it.
pub struct Watch {
    window: isize,
    is_open: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    /// `may_steer` says whether the other PC takes the mouse and the keyboard, which it decides itself.
    /// `on_close` is called on another thread.
    pub fn open(
        name: String,
        dial: Arc<Dial>,
        may_steer: Arc<AtomicBool>,
        on_close: impl FnOnce() + Send + 'static,
    ) -> anyhow::Result<Watch> {
        let is_open = Arc::new(AtomicBool::new(true));
        let (ready, opened) = channel();
        let thread = thread::spawn({
            let is_open = is_open.clone();
            move || {
                run(name, dial, may_steer, &ready);
                is_open.store(false, SeqCst);
                on_close();
            }
        });
        let window = opened.recv().context("the window did not open")??;
        Ok(Watch {
            window,
            is_open,
            thread: Some(thread),
        })
    }

    pub fn is_open(&self) -> bool {
        self.is_open.load(SeqCst)
    }

    /// In front of all others.
    pub fn show(&self) {
        let window = HWND(self.window as _);
        if self.is_open() {
            unsafe {
                if IsIconic(window).as_bool() {
                    _ = ShowWindow(window, SW_RESTORE);
                }
                _ = SetForegroundWindow(window);
            }
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if self.is_open() {
            post(self.window, WM_CLOSE);
        }
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }
}

/// Why there is nothing to see.
pub fn why(closed: Closed, name: &str) -> String {
    match closed {
        Closed::NotAllowed => say!(
            "{} ยังไม่ให้ดูจอ เปิด Cast ที่ {} แล้วเปิด “ดูจอเครื่องนี้” ให้คอมเครื่องที่คุณใช้อยู่",
            "{} does not let you see its screen. Open Cast on {} and turn on “See this screen” for the PC you are using",
            name,
            name
        ),
        Closed::NobodyHome => say!(
            "Cast ที่ {} ยังเปิดจอให้ดูไม่ได้ ลองใหม่อีกครั้ง",
            "Cast on {} cannot show the screen yet. Try again",
            name
        ),
        Closed::Away => say!(
            "ยังไม่ได้เชื่อมกับ {} เปิดเครื่องนั้นและเปิด Cast ไว้ก่อน",
            "Not connected to {}. Switch that PC on and open Cast there first",
            name
        ),
        Closed::Stopped => say!(
            "ผู้ใช้ที่ {} หยุดการดูจอแล้ว",
            "Somebody at {} has ended this",
            name
        ),
    }
}

fn post(window: isize, message: u32) {
    let window = Some(HWND(window as _));
    _ = unsafe { PostMessageW(window, message, WPARAM(0), LPARAM(0)) };
}

/// From the threads that wait for the other PC.
enum Event {
    Open(TcpStream),
    Said(Message),
    Lost,
    Refused(Closed),
}

struct Pane {
    window: HWND,
    name: String,
    dial: Arc<Dial>,
    may_steer: Arc<AtomicBool>,
    events: Receiver<(u32, Event)>,
    sender: Sender<(u32, Event)>,
    /// Counts the connections, so that what is left of an earlier one is not taken for news.
    line: u32,
    /// Encoded messages for the other PC. While it is there, so is the connection.
    out: Option<Sender<Vec<u8>>>,
    viewer: Viewer,
    card: Option<ID3D11Device>,
    /// In a window of its own, as nothing else can be drawn over what Direct3D has shown.
    canvas: Option<(Canvas, HWND)>,
    decoder: Option<Decoder>,
    shown: Option<Decoded>,
    /// Of the pictures that come.
    picture: (u32, u32),
    /// Of the inside of the window. Stays as it was while it is minimized.
    client: (u32, u32),
    /// Until when a lost connection is tried again.
    patience: Option<Instant>,
    /// In place of the picture.
    text: String,
    has_ended: bool,
    /// What releases all that is pressed.
    held: Vec<Message>,
    /// How the window was before it filled the screen.
    before: Option<WINDOWPLACEMENT>,
}

thread_local! {
    static PANE: RefCell<Option<Pane>> = const { RefCell::new(None) };
}

/// `None` in the middle of other work, which Windows interrupts with some messages.
fn with_pane<T>(work: impl FnOnce(&mut Pane) -> T) -> Option<T> {
    PANE.with(|pane| pane.try_borrow_mut().ok()?.as_mut().map(work))
}

fn run(
    name: String,
    dial: Arc<Dial>,
    may_steer: Arc<AtomicBool>,
    ready: &Sender<anyhow::Result<isize>>,
) {
    let window = match create(&name) {
        Ok(window) => window,
        Err(e) => {
            _ = ready.send(Err(e));
            return;
        }
    };
    let (sender, events) = channel();
    let mut pane = Pane {
        window,
        name,
        dial,
        may_steer,
        events,
        sender,
        line: 0,
        out: None,
        viewer: Viewer::default(),
        card: None,
        canvas: None,
        decoder: None,
        shown: None,
        picture: (0, 0),
        client: client_size(window).unwrap_or((1280, 720)),
        patience: None,
        text: String::new(),
        has_ended: false,
        held: Vec::new(),
        before: None,
    };
    pane.begin();
    PANE.set(Some(pane));
    _ = ready.send(Ok(window.0 as isize));
    unsafe {
        _ = ShowWindow(window, SW_SHOW);
        _ = SetForegroundWindow(window);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            DispatchMessageW(&message);
        }
    }
    PANE.set(None);
}

fn create(name: &str) -> anyhow::Result<HWND> {
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let module: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: module,
            lpszClassName: w!("CastWatch"),
            // The one that the build script gives the program. Tests have none.
            hIcon: LoadIconW(Some(module), PCWSTR(1 as _)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        // Both are there already from the second window on.
        RegisterClassW(&class);
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(on_picture),
            hInstance: module,
            lpszClassName: w!("CastPicture"),
            ..Default::default()
        });
        let mut area = RECT::default();
        let to = Some((&raw mut area).cast());
        SystemParametersInfoW(SPI_GETWORKAREA, 0, to, Default::default())?;
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        let size = (width * 4 / 5, height * 4 / 5);
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class.lpszClassName,
            &HSTRING::from(format!("{name} — Cast")),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            area.left + (width - size.0) / 2,
            area.top + (height - size.1) / 2,
            size.0,
            size.1,
            None,
            None,
            Some(module),
            None,
        )
        .context("the window did not open")?;
        let dark = windows::core::BOOL::from(true);
        let size = size_of_val(&dark) as u32;
        let value = (&raw const dark).cast();
        // Only a wish.
        _ = DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, value, size);
        Ok(window)
    }
}

/// `None` while it is minimized.
fn client_size(window: HWND) -> Option<(u32, u32)> {
    let mut rect = RECT::default();
    unsafe {
        if IsIconic(window).as_bool() || GetClientRect(window, &mut rect).is_err() {
            return None;
        }
    }
    Some((rect.right as u32, rect.bottom as u32)).filter(|size| size.0 > 0 && size.1 > 0)
}

/// Of the monitor that shows the window.
fn refresh_rate(window: HWND) -> u32 {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let is_known = unsafe {
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, (&raw mut info).cast()).as_bool()
            && EnumDisplaySettingsW(
                PCWSTR(info.szDevice.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut mode,
            )
            .as_bool()
    };
    // 0 and 1 stand for whatever the hardware does.
    if is_known && mode.dmDisplayFrequency > 1 {
        mode.dmDisplayFrequency
    } else {
        60
    }
}

/// Waits for one connection and then for what comes over it.
fn listen(line: u32, dial: &Dial, sender: &Sender<(u32, Event)>, window: isize) {
    let tell = |event| {
        let is_wanted = sender.send((line, event)).is_ok();
        post(window, WAKE);
        is_wanted
    };
    let stream = match dial() {
        Ok(stream) => stream,
        Err(closed) => {
            tell(Event::Refused(closed));
            return;
        }
    };
    let Ok(out) = stream.set_nodelay(true).and_then(|()| stream.try_clone()) else {
        tell(Event::Lost);
        return;
    };
    if tell(Event::Open(out)) {
        let mut reader = BufReader::with_capacity(1 << 16, stream);
        while let Ok(message) = read_message(&mut reader) {
            if !tell(Event::Said(message)) {
                return;
            }
        }
        tell(Event::Lost);
    }
}

/// Until nothing more can come, or be sent. The window does not wait for a slow connection this way.
fn write(mut stream: TcpStream, messages: Receiver<Vec<u8>>) {
    while let Ok(bytes) = messages.recv() {
        if stream.write_all(&bytes).is_err() {
            break;
        }
    }
    // Ends the other thread as well.
    _ = stream.shutdown(Shutdown::Both);
}

fn now_us() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

impl Pane {
    /// Connects for the first time, or once more because the user wants to.
    fn begin(&mut self) {
        self.has_ended = false;
        self.patience = None;
        self.say(say!("กำลังเชื่อมกับ {}…", "Connecting to {}…", self.name));
        self.connect();
    }

    fn connect(&mut self) {
        self.line += 1;
        let (line, dial, sender) = (self.line, self.dial.clone(), self.sender.clone());
        let window = self.window.0 as isize;
        thread::spawn(move || listen(line, &*dial, &sender, window));
    }

    /// Shows this in place of the picture.
    fn say(&mut self, text: String) {
        self.decoder = None;
        self.shown = None;
        self.drop_canvas();
        self.text = text;
        self.show_title();
        _ = unsafe { InvalidateRect(Some(self.window), None, true) };
    }

    fn show_title(&self) {
        let mut title = format!("{} — Cast", self.name);
        if self.shown.is_some() && !self.may_steer.load(SeqCst) {
            title = say!("{} (ดูอย่างเดียว)", "{} (view only)", title);
        } else if self.shown.is_none() {
            let line = self.text.lines().next().unwrap_or_default();
            title = format!("{title} · {line}");
        }
        _ = unsafe { SetWindowTextW(self.window, &HSTRING::from(title)) };
    }

    fn drop_canvas(&mut self) {
        if let Some((canvas, window)) = self.canvas.take() {
            drop(canvas);
            _ = unsafe { DestroyWindow(window) };
        }
    }

    fn hang_up(&mut self) {
        self.out = None;
        self.held.clear();
        // Whatever still comes over it is old.
        self.line += 1;
    }

    fn end(&mut self, why: &str) {
        self.hang_up();
        self.has_ended = true;
        let again = Words(
            "คลิกหรือกด Enter เพื่อลองใหม่",
            "Click or press Enter to try again",
        );
        self.say(format!("{why}\n\n{again}"));
    }

    fn lost(&mut self) {
        self.hang_up();
        let until = *self.patience.get_or_insert(Instant::now() + PATIENCE);
        if Instant::now() < until {
            self.say(say!(
                "ขาดการเชื่อมต่อกับ {} กำลังต่อใหม่…",
                "The connection to {} was lost. Trying again…",
                self.name
            ));
            unsafe { SetTimer(Some(self.window), DIAL, TRY_EVERY, None) };
        } else {
            self.end(&why(Closed::Away, &self.name));
        }
    }

    fn send(&mut self, message: &Message) {
        let mut bytes = Vec::new();
        if let Some(out) = &self.out
            && write_message(&mut bytes, message).is_ok()
        {
            // If the thread is gone, the other one says that the connection is.
            _ = out.send(bytes);
        }
    }

    fn send_all(&mut self) {
        for message in self.viewer.take_messages() {
            self.send(&message);
        }
    }

    /// Takes all that has come, and draws only the last picture of it.
    fn catch_up(&mut self) {
        let mut has_new = false;
        while let Ok((line, event)) = self.events.try_recv() {
            if line != self.line {
                continue;
            }
            match event {
                Event::Open(stream) => self.opened(stream),
                Event::Lost => self.lost(),
                Event::Refused(Closed::Away) if self.patience.is_some() => self.lost(),
                Event::Refused(closed) => self.end(&why(closed, &self.name)),
                Event::Said(message) => has_new |= self.said(message),
            }
        }
        if has_new {
            self.draw();
        }
        self.send_all();
    }

    fn opened(&mut self, stream: TcpStream) {
        let (out, messages) = channel();
        thread::spawn(move || write(stream, messages));
        self.out = Some(out);
        self.viewer = Viewer::default();
        self.viewer
            .window(Window::Shown(self.client), Instant::now());
        // The first message says the same.
        self.viewer.take_messages();
        self.send(&Message::Hello {
            version: VERSION,
            token: Default::default(),
            width: self.client.0,
            height: self.client.1,
            hz: refresh_rate(self.window),
        });
        self.tell_size();
    }

    /// Returns whether there is a new picture.
    fn said(&mut self, message: Message) -> bool {
        match message {
            Message::Start { width, height, fps } => {
                self.decoder = None;
                if self.viewer.start() {
                    self.picture = (width, height);
                    match self.new_decoder(fps) {
                        Ok(decoder) => self.decoder = Some(decoder),
                        Err(e) => self.decoder_failed(&e),
                    }
                }
            }
            Message::Frame { seq, data, .. } => {
                self.viewer.frame(seq, data);
                return self.decode();
            }
            Message::Ping { host_us } => self.send(&Message::Pong {
                host_us,
                device_us: now_us(),
            }),
            Message::Failed { text } => self.end(&text),
            // Nothing else is for this side.
            _ => {}
        }
        false
    }

    fn new_decoder(&mut self, fps: u32) -> anyhow::Result<Decoder> {
        let card = match &self.card {
            Some(card) => card,
            None => self.card.insert(device()?),
        };
        Decoder::new(card, self.picture, fps)
    }

    fn decode(&mut self) -> bool {
        let mut has_new = false;
        while let Some(decoder) = &mut self.decoder
            && let Some(frame) = self.viewer.frames.pop_front()
        {
            let decoded = decoder.decode(frame.seq, &frame.data);
            self.viewer.queued(frame.seq);
            match decoded {
                Ok(None) => {}
                Ok(Some(picture)) => {
                    self.shown = Some(picture);
                    has_new = true;
                }
                Err(e) => self.decoder_failed(&e),
            }
        }
        has_new
    }

    fn draw(&mut self) {
        let Some(picture) = &self.shown else { return };
        let is_first = self.canvas.is_none();
        let mut draw = || -> anyhow::Result<()> {
            let (canvas, _) = match &mut self.canvas {
                Some(canvas) => canvas,
                empty => {
                    let card = self.card.as_ref().context("no graphics card")?;
                    empty.insert(new_canvas(card, self.window, self.client)?)
                }
            };
            canvas.draw(picture)
        };
        match draw() {
            Ok(()) => {
                self.viewer.rendered(picture.seq, now_us());
                self.patience = None;
                if is_first {
                    self.show_title();
                }
            }
            Err(e) => self.decoder_failed(&e),
        }
    }

    /// Begins anew with everything on the graphics card, which may have been reset.
    fn decoder_failed(&mut self, e: &anyhow::Error) {
        eprintln!("the picture of another PC: {e:#}");
        self.decoder = None;
        self.shown = None;
        self.drop_canvas();
        self.card = None;
        if self.viewer.decoder_failed(Instant::now()) {
            unsafe { SetTimer(Some(self.window), TELL_SIZE, DECODER_AGAIN, None) };
        } else {
            let text = Words(
                "การ์ดจอของเครื่องนี้แสดงภาพที่ส่งมาไม่ได้",
                "The graphics card of this PC cannot show the picture",
            );
            self.end(text.get());
        }
    }

    /// Fits the picture into the window at once. The other PC hears of it a little later.
    fn look(&mut self) {
        match client_size(self.window) {
            Some(size) if size != self.client => {
                self.client = size;
                if let Some((canvas, window)) = &mut self.canvas {
                    let (width, height) = (size.0 as i32, size.1 as i32);
                    _ = unsafe { MoveWindow(*window, 0, 0, width, height, false) };
                    if let Err(e) = canvas.resize(size) {
                        self.decoder_failed(&e);
                    }
                }
                self.draw();
                self.send_all();
                _ = unsafe { InvalidateRect(Some(self.window), None, true) };
                unsafe { SetTimer(Some(self.window), TELL_SIZE, SETTLES, None) };
            }
            // Minimized, or back again.
            _ => self.tell_size(),
        }
    }

    fn tell_size(&mut self) {
        if self.out.is_some() {
            let window = client_size(self.window).map_or(Window::Gone, Window::Shown);
            self.viewer.window(window, Instant::now());
            if self.viewer.next_check().is_some() {
                unsafe { SetTimer(Some(self.window), TELL_SIZE, DECODER_AGAIN, None) };
            }
            self.send_all();
        }
    }

    fn steers(&self) -> bool {
        self.shown.is_some() && self.out.is_some() && self.may_steer.load(SeqCst)
    }

    fn point(&mut self, (x, y): (i32, i32)) {
        let (x, y) = part_of(self.client, self.picture, (x, y));
        self.send(&Message::Pointer { x, y });
    }

    fn button(&mut self, button: u8, down: bool) {
        let release = Message::Button {
            button,
            down: false,
        };
        self.held.retain(|held| *held != release);
        if down {
            self.held.push(release);
        }
        self.send(&Message::Button { button, down });
    }

    fn holds_button(&self) -> bool {
        self.held
            .iter()
            .any(|held| matches!(held, Message::Button { .. }))
    }

    fn key(&mut self, vk: u16, bits: u32, down: bool) {
        let key = |down| Message::Key {
            vk,
            scan: (bits >> 16 & 0xff) as u16,
            extended: bits >> 24 & 1 != 0,
            down,
        };
        let release = key(false);
        let was_held = self.held.contains(&release);
        if !down && !was_held {
            // Windows keeps the other half to itself.
            if vk != VK_SNAPSHOT.0 {
                return;
            }
            self.send(&key(true));
        }
        self.held.retain(|held| *held != release);
        self.send(&key(down));
        if down {
            self.held.push(release);
        }
    }

    fn release_all(&mut self) {
        for held in std::mem::take(&mut self.held) {
            self.send(&held);
        }
    }

    fn paint(&self, dc: HDC) {
        let mut area = RECT {
            left: 0,
            top: 0,
            right: self.client.0 as i32,
            bottom: self.client.1 as i32,
        };
        unsafe {
            if self.canvas.is_some() {
                // Around the picture, as on a screen that is off.
                fill(dc, &area, COLORREF(0));
                return;
            }
            fill(dc, &area, WAITS);
            let dpi = GetDpiForWindow(self.window).max(96) as i32;
            let font = LOGFONTW {
                lfHeight: -18 * dpi / 96,
                lfCharSet: DEFAULT_CHARSET,
                lfQuality: CLEARTYPE_QUALITY,
                lfFaceName: face("Leelawadee UI"),
                ..Default::default()
            };
            let font = CreateFontIndirectW(&font);
            let before = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, INK);
            let mut text: Vec<u16> = self.text.encode_utf16().collect();
            let how = DT_CENTER | DT_WORDBREAK | DT_NOPREFIX;
            let margin = 32 * dpi / 96;
            area.left += margin;
            area.right -= margin;
            let mut needs = area;
            let height = DrawTextW(dc, &mut text, &mut needs, how | DT_CALCRECT);
            area.top = ((area.bottom - height) / 2).max(0);
            DrawTextW(dc, &mut text, &mut area, how);
            SelectObject(dc, before);
            _ = DeleteObject(font.into());
        }
    }

    fn fill_screen(&mut self) {
        let window = self.window;
        unsafe {
            if let Some(before) = self.before.take() {
                let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | WS_VISIBLE;
                SetWindowLongPtrW(window, GWL_STYLE, style.0 as isize);
                _ = SetWindowPlacement(window, &before);
                let keep = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED;
                _ = SetWindowPos(window, None, 0, 0, 0, 0, keep);
                return;
            }
            let mut before = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
            if GetWindowPlacement(window, &mut before).is_ok()
                && GetMonitorInfoW(monitor, &mut info).as_bool()
            {
                self.before = Some(before);
                let style = WS_POPUP | WS_CLIPCHILDREN | WS_VISIBLE;
                SetWindowLongPtrW(window, GWL_STYLE, style.0 as isize);
                let all = info.rcMonitor;
                _ = SetWindowPos(
                    window,
                    Some(HWND_TOP),
                    all.left,
                    all.top,
                    all.right - all.left,
                    all.bottom - all.top,
                    SWP_FRAMECHANGED,
                );
            }
        }
    }
}

/// For Windows, which wants names of a certain length.
pub(crate) fn face(name: &str) -> [u16; 32] {
    let mut face = [0; 32];
    for (to, unit) in face.iter_mut().zip(name.encode_utf16().take(31)) {
        *to = unit;
    }
    face
}

fn new_canvas(
    card: &ID3D11Device,
    parent: HWND,
    size: (u32, u32),
) -> anyhow::Result<(Canvas, HWND)> {
    unsafe {
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("CastPicture"),
            None,
            WS_CHILD | WS_VISIBLE,
            0,
            0,
            size.0 as i32,
            size.1 as i32,
            Some(parent),
            None,
            None,
            None,
        )?;
        match Canvas::new(card, window, size) {
            Ok(canvas) => Ok((canvas, window)),
            Err(e) => {
                _ = DestroyWindow(window);
                Err(e)
            }
        }
    }
}

/// Where a pixel of the window is in the picture, in 65536ths. What is beside it counts as its edge.
fn part_of(window: (u32, u32), picture: (u32, u32), (x, y): (i32, i32)) -> (u16, u16) {
    let place = place_in(window, picture);
    let part = |at: i32, from: u32, length: u32| {
        let at = (i64::from(at) - i64::from(from)).clamp(0, i64::from(length.max(1)) - 1);
        // The middle of the pixel.
        ((at * 2 + 1) * 32768 / i64::from(length.max(1))) as u16
    };
    (part(x, place.x, place.w), part(y, place.y, place.h))
}

/// The picture lets everything through to the window that it is in.
extern "system" fn on_picture(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if handle(window, message, w, l) {
        // For the buttons at the side it means the same as 0 for the others.
        return LRESULT(matches!(message, WM_XBUTTONDOWN | WM_XBUTTONUP | WM_ERASEBKGND) as isize);
    }
    unsafe { DefWindowProcW(window, message, w, l) }
}

/// Returns whether Windows has nothing more to do.
fn handle(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> bool {
    let low = |value: isize| i32::from(value as i16);
    let at = (low(l.0), low(l.0 >> 16));
    let high = low((w.0 >> 16) as isize);
    let side = if high == 1 { 3 } else { 4 };
    let button = |button: u8, down: bool| {
        let done = with_pane(|pane| {
            if pane.has_ended {
                if button == 0 && !down {
                    pane.begin();
                }
                return true;
            }
            if !pane.steers() {
                return false;
            }
            pane.point(at);
            pane.button(button, down);
            unsafe {
                if pane.holds_button() {
                    SetCapture(window);
                } else {
                    _ = ReleaseCapture();
                }
            }
            true
        });
        done.unwrap_or(false)
    };
    match message {
        WAKE => _ = with_pane(Pane::catch_up),
        LOOK => _ = with_pane(Pane::look),
        WM_SIZE => {
            post(window.0 as isize, LOOK);
            return false;
        }
        WM_TIMER => {
            _ = unsafe { KillTimer(Some(window), w.0) };
            with_pane(|pane| match w.0 {
                TELL_SIZE => pane.tell_size(),
                _ => pane.connect(),
            });
        }
        WM_PAINT => {
            let painted = with_pane(|pane| unsafe {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut paint);
                pane.paint(dc);
                _ = EndPaint(window, &paint);
            });
            return painted.is_some();
        }
        // The painting covers everything.
        WM_ERASEBKGND => {}
        WM_GETMINMAXINFO => {
            // SAFETY: this is what comes with that message.
            let info = unsafe { &mut *(l.0 as *mut MINMAXINFO) };
            info.ptMinTrackSize = POINT {
                x: LEAST.0,
                y: LEAST.1,
            };
        }
        WM_DPICHANGED => {
            // SAFETY: likewise.
            let to = unsafe { *(l.0 as *const RECT) };
            let (width, height) = (to.right - to.left, to.bottom - to.top);
            let how = SWP_NOZORDER | SWP_NOACTIVATE;
            _ = unsafe { SetWindowPos(window, None, to.left, to.top, width, height, how) };
        }
        WM_MOUSEMOVE => {
            with_pane(|pane| {
                if pane.steers() {
                    pane.point(at);
                }
            });
        }
        WM_LBUTTONDOWN => return button(0, true),
        WM_LBUTTONUP => return button(0, false),
        WM_RBUTTONDOWN => return button(1, true),
        WM_RBUTTONUP => return button(1, false),
        WM_MBUTTONDOWN => return button(2, true),
        WM_MBUTTONUP => return button(2, false),
        WM_XBUTTONDOWN => return button(side, true),
        WM_XBUTTONUP => return button(side, false),
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            with_pane(|pane| {
                if pane.steers() {
                    pane.send(&Message::Wheel {
                        sideways: message == WM_MOUSEHWHEEL,
                        delta: high as i16,
                    });
                }
            });
        }
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
            let (vk, bits) = (w.0 as u16, l.0 as u32);
            let down = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
            let is_repeated = bits >> 30 & 1 != 0;
            // Alt and F4 close this window, not something that is behind it on the other PC.
            if vk == VK_F4.0 && matches!(message, WM_SYSKEYDOWN | WM_SYSKEYUP) {
                return false;
            }
            let done = with_pane(|pane| {
                if vk == VK_F11.0 {
                    if down && !is_repeated {
                        pane.fill_screen();
                    }
                    return true;
                }
                if pane.has_ended && vk == VK_RETURN.0 {
                    if down && !is_repeated {
                        pane.begin();
                    }
                    return true;
                }
                let steers = pane.steers();
                if steers {
                    pane.key(vk, bits, down);
                }
                steers
            });
            return done.unwrap_or(false);
        }
        WM_KILLFOCUS => _ = with_pane(Pane::release_all),
        WM_DESTROY => {
            with_pane(|pane| {
                pane.release_all();
                pane.hang_up();
            });
            unsafe { PostQuitMessage(0) };
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_is_where_the_picture_is() {
        let picture = (1000, 500);
        assert_eq!(part_of(picture, picture, (0, 0)), (32, 65));
        assert_eq!(part_of(picture, picture, (999, 499)), (65503, 65470));
        assert_eq!(part_of(picture, picture, (500, 250)), (32800, 32833));
        // Outside, as while a button is held.
        assert_eq!(part_of(picture, picture, (-9, 9999)), (32, 65470));
        // Black above and below.
        assert_eq!(part_of((1000, 1000), picture, (500, 250)), (32800, 65));
        assert_eq!(part_of((1000, 1000), picture, (500, 0)), (32800, 65));
        // Before there is a picture.
        part_of((0, 0), (0, 0), (5, 5));
    }
}
