//! Touches a window of its own on a real virtual display, so this needs a desktop session and
//! the Parsec driver: `cargo test -p castnoah-host --test touch -- --ignored`

use std::io::Write;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use castnoah_host::displays::Display;
use castnoah_host::encoder::EncodedFrame;
use castnoah_host::patience::Patience;
use castnoah_host::session::{FrameSource, Shared, run_stream};
use castnoah_host::vdd::VirtualDisplay;
use castnoah_proto::{Finger, Message, read_message, write_message};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

/// Not the display's, so that there are bars: the image covers x from 188 to 1339.
const PICTURE: (u32, u32) = (1528, 720);
const DISPLAY: (u32, u32) = (1280, 800);

/// Shows nothing, but says which display it would show.
struct Source(isize);

impl FrameSource for Source {
    fn configure(&mut self, _: (u32, u32), _: u32) -> anyhow::Result<()> {
        Ok(())
    }
    fn on_new_frame(&mut self, _: Box<dyn Fn() + Send + Sync>) {}
    fn new_frame(&mut self) -> Option<Instant> {
        None
    }
    fn encode(&mut self, keyframe: bool) -> anyhow::Result<Vec<EncodedFrame>> {
        let data = vec![];
        Ok(vec![EncodedFrame { keyframe, data }])
    }
    fn check(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
    fn monitor(&self) -> Option<isize> {
        Some(self.0)
    }
}

/// What the window was told: the message and, for mouse messages, where in the window.
static SEEN: Mutex<Vec<(u32, (i32, i32))>> = Mutex::new(Vec::new());

unsafe extern "system" fn window_proc(h: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let at = (i32::from(l.0 as i16), i32::from((l.0 >> 16) as i16));
    match message {
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONUP | WM_POINTERDOWN | WM_POINTERUP => {
            SEEN.lock().unwrap().push((message, at));
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_CONTEXTMENU => return LRESULT(0),
        _ => {}
    }
    unsafe { DefWindowProcW(h, message, w, l) }
}

/// Covers the display until dropped. Never becomes the active window.
struct Cover(isize, Option<thread::JoinHandle<()>>);

impl Cover {
    fn new(display: &Display) -> Cover {
        let ((x, y), (w, h)) = (display.origin, display.size);
        let (sender, receiver) = mpsc::channel();
        let thread = thread::spawn(move || unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                lpszClassName: w!("CastNoah touch test"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let window = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                class.lpszClassName,
                w!("CastNoah touch test"),
                WS_POPUP | WS_VISIBLE,
                x,
                y,
                w as i32,
                h as i32,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            sender.send(window.0 as isize).unwrap();
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                DispatchMessageW(&message);
            }
            _ = DestroyWindow(window);
        });
        Cover(receiver.recv().unwrap(), Some(thread))
    }

    fn assert_is_at(&self, (x, y): (i32, i32)) {
        let there = unsafe { WindowFromPoint(POINT { x, y }) };
        assert_eq!(there.0 as isize, self.0, "another window is at {x},{y}");
    }
}

impl Drop for Cover {
    fn drop(&mut self) {
        let window = HWND(self.0 as _);
        _ = unsafe { PostMessageW(Some(window), WM_QUIT, WPARAM(0), LPARAM(0)) };
        _ = self.1.take().unwrap().join();
    }
}

/// Puts the mouse pointer back where the user had it.
struct Pointer(POINT);

impl Pointer {
    fn keep() -> Pointer {
        let mut at = POINT::default();
        unsafe { GetCursorPos(&mut at).unwrap() };
        Pointer(at)
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        _ = unsafe { SetCursorPos(self.0.x, self.0.y) };
    }
}

fn send(device: &mut TcpStream, message: &Message) {
    let mut bytes = Vec::new();
    write_message(&mut bytes, message).unwrap();
    device.write_all(&bytes).unwrap();
}

/// Fingers on these pixels of the picture.
fn touch(device: &mut TcpStream, at: &[(u32, u32)]) {
    let part = |at: u32, of: u32| ((f64::from(at) + 0.5) / f64::from(of) * 65536.0) as u16;
    let fingers = at.iter().zip(0..).map(|(&(x, y), id)| Finger {
        id,
        x: part(x, PICTURE.0),
        y: part(y, PICTURE.1),
    });
    let fingers = fingers.collect();
    let cancelled = false;
    send(device, &Message::Touch { cancelled, fingers });
}

/// The same, but first waits for `message`. Windows was seen to pass touches on 0.7 s late.
fn seen_with(message: u32) -> Vec<(u32, (i32, i32))> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let has_come = || SEEN.lock().unwrap().iter().any(|(m, _)| *m == message);
    while !has_come() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    seen()
}

/// What the window has been told since the last call, once nothing more comes.
fn seen() -> Vec<(u32, (i32, i32))> {
    thread::sleep(Duration::from_millis(400));
    std::mem::take(&mut SEEN.lock().unwrap())
}

fn mouse(seen: &[(u32, (i32, i32))]) -> Vec<(u32, (i32, i32))> {
    let is_mouse = |m: u32| ![WM_POINTERDOWN, WM_POINTERUP].contains(&m);
    seen.iter().copied().filter(|(m, _)| is_mouse(*m)).collect()
}

#[test]
#[ignore = "needs the Parsec driver, and touches it"]
fn touches_reach_a_window_on_the_extended_display() {
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let _pointer = Pointer::keep();
    let virtual_display = VirtualDisplay::add(&Patience::default()).unwrap();
    assert_eq!(virtual_display.fit(DISPLAY, 60).unwrap(), None);
    thread::sleep(Duration::from_millis(500));
    let display = virtual_display.display().unwrap();
    let cover = Cover::new(&display);
    let (x, y) = display.origin;
    let corners = [(0, 0), (640, 400), (1279, 799)];
    for (dx, dy) in corners {
        cover.assert_is_at((x + dx, y + dy));
    }

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut device = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    device.set_nodelay(true).unwrap();
    let pc = listener.accept().unwrap().0;
    let patience = Patience::default();
    let shared = Arc::new(Shared::default());
    let stream = thread::spawn({
        let (patience, shared) = (patience.clone(), shared.clone());
        let open =
            move |_: &Patience| Ok(Box::new(Source(display.monitor)) as Box<dyn FrameSource>);
        move || run_stream(pc, PICTURE, 60, open, &patience, &shared)
    });
    // Answers nothing, so the stream lasts 3 s from the last message.
    loop {
        if let Message::Start { .. } = read_message(&mut device).unwrap() {
            break;
        }
    }
    thread::spawn({
        let mut device = device.try_clone().unwrap();
        move || {
            while let Ok(message) = read_message(&mut device) {
                if let Message::Ping { host_us } = message {
                    let device_us = 0;
                    send(&mut device, &Message::Pong { host_us, device_us });
                }
            }
        }
    });
    // Windows is still busy with the new display, and a finger that it does not hear of for
    // 0.5 s is lifted.
    thread::sleep(Duration::from_secs(2));
    seen();

    // Taps, at the corners and in the middle of the image.
    for (finger, wanted) in [
        ((188, 0), (0, 0)),
        ((764, 360), (640, 400)),
        ((1339, 719), (1279, 799)),
    ] {
        touch(&mut device, &[finger]);
        touch(&mut device, &[]);
        let seen = mouse(&seen_with(WM_LBUTTONUP));
        let messages: Vec<_> = seen.iter().map(|(m, _)| *m).collect();
        assert_eq!(messages, [WM_LBUTTONDOWN, WM_LBUTTONUP], "{finger:?}");
        for (_, at) in seen {
            let off = (at.0 - wanted.0).abs().max((at.1 - wanted.1).abs());
            assert!(off <= 1, "{at:?} instead of {wanted:?}");
        }
    }
    // In a bar.
    touch(&mut device, &[(100, 360)]);
    touch(&mut device, &[]);
    assert_eq!(seen(), []);
    // Held: a right click, and only when lifted.
    touch(&mut device, &[(764, 360)]);
    thread::sleep(Duration::from_millis(1200));
    assert_eq!(mouse(&seen()), []);
    touch(&mut device, &[]);
    let held = mouse(&seen_with(WM_RBUTTONUP));
    assert_eq!(
        held.iter().map(|(m, _)| *m).collect::<Vec<_>>(),
        [WM_RBUTTONUP]
    );
    // Android takes a touch away, and then the device goes away with a finger on it.
    touch(&mut device, &[(764, 360)]);
    let fingers = vec![];
    let cancelled = true;
    send(&mut device, &Message::Touch { cancelled, fingers });
    assert_eq!(mouse(&seen()), []);
    touch(&mut device, &[(764, 360)]);
    thread::sleep(Duration::from_millis(50));
    device.shutdown(std::net::Shutdown::Both).unwrap();
    let ended = seen_with(WM_POINTERUP);
    assert_eq!(mouse(&ended), []);
    let last = ended.last().map(|(m, _)| *m);
    assert_eq!(
        last,
        Some(WM_POINTERUP),
        "the finger is still there: {ended:?}"
    );
    assert!(stream.join().unwrap().is_err());
}
