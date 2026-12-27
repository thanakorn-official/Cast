//! The icon beside the clock. It lives on a thread of its own, with a hidden window that also hears from
//! other copies of this program and from the installer.

use std::cell::RefCell;
use std::sync::mpsc::Sender;
use std::thread;

use eframe::egui;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use castnoah_host::words::Words;

use crate::together;

/// The installer looks for this name, and closes the program by closing the window.
const CLASS: PCWSTR = w!("CastNoahTray");
const ON_ICON: u32 = WM_APP + 1;
const OPEN: u32 = WM_APP + 2;
const CHANGED: u32 = WM_APP + 3;
const CARD: u32 = WM_APP + 4;
/// How often it looks whether NOAH shows this program, in milliseconds.
const LOOK_EVERY: u32 = 1000;
const ID: u32 = 1;
const MENU_OPEN: usize = 1;
const MENU_QUIT: usize = 2;
pub const OPEN_WINDOW: Words = Words("เปิดหน้าต่าง", "Open the window");
const CREDIT: &str = concat!(
    "Cast ",
    env!("CARGO_PKG_VERSION"),
    " © 2026 Thanakorn Ruenayu"
);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    /// A click on the icon, which is here on the screen.
    Click(RECT),
    Open,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mood {
    #[default]
    Quiet,
    /// A device shows the screen.
    Showing,
    Problem,
}

struct State {
    events: Sender<Event>,
    ctx: egui::Context,
    picture: Option<egui::IconData>,
    /// What Windows says when its taskbar has started anew, without any icons.
    restarted: u32,
    mood: Mood,
    text: String,
    icon: Option<HICON>,
    /// NOAH's icon stands for this one.
    hidden: bool,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// To change the icon with. It goes when the program does.
#[derive(Clone, Copy)]
pub struct Tray(isize);

impl Tray {
    /// `None` if Windows does not allow it, and then the program has only its window.
    pub fn start(events: Sender<Event>, ctx: egui::Context) -> Option<Tray> {
        let (made, window) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let restarted = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
            let state = State {
                events,
                ctx,
                picture: crate::theme::icon(),
                restarted,
                mood: Mood::Quiet,
                text: "Cast".into(),
                icon: None,
                hidden: together::is_held(),
            };
            STATE.set(Some(state));
            let window = make_window();
            if let Some(window) = window {
                hear_others(window, restarted);
                show_icon(window, NIM_ADD);
                unsafe { SetTimer(Some(window), 1, LOOK_EVERY, None) };
                together::say("");
                together::announce();
            }
            _ = made.send(window.map(|window| Tray(window.0 as isize)));
            let mut message = MSG::default();
            while window.is_some() && unsafe { GetMessageW(&mut message, None, 0, 0) }.as_bool() {
                unsafe { DispatchMessageW(&message) };
            }
        });
        window.recv().ok().flatten()
    }

    fn window(self) -> HWND {
        HWND(self.0 as *mut _)
    }

    pub fn set(self, mood: Mood, text: String) {
        let change = Box::into_raw(Box::new((mood, text)));
        let sent = unsafe {
            PostMessageW(
                Some(self.window()),
                CHANGED,
                WPARAM(change as usize),
                LPARAM(0),
            )
        };
        if sent.is_err() {
            // Nobody else will take it.
            drop(unsafe { Box::from_raw(change) });
        }
    }

    /// Without this, the icon stays until the mouse passes over it.
    pub fn remove(self) {
        let data = data(self.window());
        _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
    }
}

/// What another copy of this program is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Window,
    /// The small window, beside an icon at this place.
    Card(i32, i32),
    Quit,
}

/// Whether a copy of this program has its icon, and takes orders.
pub fn is_there() -> bool {
    unsafe { FindWindowW(CLASS, None) }.is_ok()
}

/// Hands an order to another copy of this program, if there is one.
pub fn tell_existing(order: Order) -> bool {
    let Ok(window) = (unsafe { FindWindowW(CLASS, None) }) else {
        return false;
    };
    unsafe {
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        // Windows lets a program that the user has just started pass this on.
        _ = AllowSetForegroundWindow(process);
        let (message, x, y) = match order {
            Order::Window => (OPEN, 0, 0),
            Order::Card(x, y) => (CARD, x, y),
            Order::Quit => (WM_CLOSE, 0, 0),
        };
        PostMessageW(
            Some(window),
            message,
            WPARAM(x as usize),
            LPARAM(y as isize),
        )
        .is_ok()
    }
}

/// Windows keeps messages from a program that is administrator, unless it asks for them. These are from NOAH, the
/// installer and the taskbar. `CHANGED` must not be among them: it holds an address.
fn hear_others(window: HWND, restarted: u32) {
    for message in [WM_CLOSE, OPEN, CARD, restarted] {
        let allowed = unsafe { ChangeWindowMessageFilterEx(window, message, MSGFLT_ALLOW, None) };
        if let Err(e) = allowed {
            eprintln!("other programs may not reach the icon: {e}");
        }
    }
}

fn make_window() -> Option<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None).ok()?.into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);
        // Not a window for messages only, which nobody finds and which hears no broadcasts.
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS,
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )
        .ok()
    }
}

fn data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: ID,
        ..Default::default()
    }
}

fn show_icon(window: HWND, how: NOTIFY_ICON_MESSAGE) {
    STATE.with_borrow_mut(|state| {
        let Some(state) = state else { return };
        if state.hidden {
            return;
        }
        let side = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) };
        let side = side.clamp(16, 64) as usize;
        let icon = (state.picture.as_ref()).and_then(|picture| {
            let pixels = draw(picture, side, state.mood);
            let mask = vec![0; side * side.div_ceil(16) * 2];
            let side = side as i32;
            unsafe { CreateIcon(None, side, side, 1, 32, mask.as_ptr(), pixels.as_ptr()) }.ok()
        });
        let mut data = data(window);
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = ON_ICON;
        data.hIcon = icon.unwrap_or_default();
        // The last place stays 0, which ends the text.
        for (to, from) in data.szTip[..127].iter_mut().zip(state.text.encode_utf16()) {
            *to = from;
        }
        unsafe {
            if !Shell_NotifyIconW(how, &data).as_bool() && how == NIM_MODIFY {
                _ = Shell_NotifyIconW(NIM_ADD, &data);
            }
            if let Some(old) = std::mem::replace(&mut state.icon, icon) {
                _ = DestroyIcon(old);
            }
        }
    });
}

/// The picture at the size of the tray, with a dot that says how things stand. As Windows wants it: blue,
/// green, red and alpha.
fn draw(picture: &egui::IconData, side: usize, mood: Mood) -> Vec<u8> {
    let (width, height) = (picture.width as usize, picture.height as usize);
    let mut out = vec![0; side * side * 4];
    for y in 0..side {
        for x in 0..side {
            let mut sum = [0_u32; 4];
            let mut count = 0;
            for row in y * height / side..((y + 1) * height).div_ceil(side).min(height) {
                for column in x * width / side..((x + 1) * width).div_ceil(side).min(width) {
                    let pixel = &picture.rgba[(row * width + column) * 4..][..4];
                    let alpha = u32::from(pixel[3]);
                    for channel in 0..3 {
                        sum[channel] += u32::from(pixel[channel]) * alpha;
                    }
                    sum[3] += alpha;
                    count += 1;
                }
            }
            let [r, g, b, alpha] = sum;
            let colour = |sum: u32| sum.checked_div(alpha).unwrap_or(0) as u8;
            let pixel = [
                colour(b),
                colour(g),
                colour(r),
                (alpha / count.max(1)) as u8,
            ];
            out[(y * side + x) * 4..][..4].copy_from_slice(&pixel);
        }
    }
    let [r, g, b] = match mood {
        Mood::Quiet => return out,
        Mood::Showing => [0x2f, 0xb8, 0x6a],
        Mood::Problem => [0xe2, 0x4a, 0x3b],
    };
    let radius = side as f32 * 0.24;
    let centre = side as f32 - radius;
    for y in 0..side {
        for x in 0..side {
            let far = (x as f32 + 0.5 - centre).hypot(y as f32 + 0.5 - centre);
            let pixel = &mut out[(y * side + x) * 4..][..4];
            if far <= radius {
                pixel.copy_from_slice(&[b, g, r, 255]);
            } else if far <= radius + side as f32 / 16.0 {
                // Keeps the dot apart from the picture.
                pixel.fill(0);
            }
        }
    }
    out
}

fn tell(event: Event) {
    STATE.with_borrow(|state| {
        if let Some(state) = state
            && state.events.send(event).is_ok()
        {
            state.ctx.request_repaint();
        }
    });
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wide: WPARAM,
    long: LPARAM,
) -> LRESULT {
    match message {
        ON_ICON => match long.0 as u32 {
            WM_LBUTTONUP => {
                let icon = NOTIFYICONIDENTIFIER {
                    cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
                    hWnd: window,
                    uID: ID,
                    ..Default::default()
                };
                let place = unsafe { Shell_NotifyIconGetRect(&icon) }.unwrap_or_default();
                tell(Event::Click(place));
            }
            WM_RBUTTONUP => show_menu(window),
            _ => {}
        },
        OPEN => tell(Event::Open),
        CARD => {
            let (x, y) = (wide.0 as i32, long.0 as i32);
            tell(Event::Click(RECT {
                left: x,
                top: y,
                right: x,
                bottom: y,
            }));
        }
        WM_TIMER => {
            let now = together::is_held();
            let changed = STATE.with_borrow_mut(|state| {
                (state.as_mut())
                    .is_some_and(|state| std::mem::replace(&mut state.hidden, now) != now)
            });
            if changed && now {
                _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data(window)) };
            } else if changed {
                show_icon(window, NIM_ADD);
            }
        }
        CHANGED => {
            // Made by `set`, and arrives once.
            let (mood, text) = *unsafe { Box::from_raw(wide.0 as *mut (Mood, String)) };
            together::say(&text);
            STATE.with_borrow_mut(|state| {
                if let Some(state) = state {
                    (state.mood, state.text) = (mood, text);
                }
            });
            show_icon(window, NIM_MODIFY);
        }
        // The window stays until the program has cleaned up.
        WM_CLOSE => tell(Event::Quit),
        _ if STATE.with_borrow(|s| s.as_ref().is_some_and(|s| s.restarted == message)) => {
            show_icon(window, NIM_ADD);
        }
        _ => return unsafe { DefWindowProcW(window, message, wide, long) },
    }
    LRESULT(0)
}

fn show_menu(window: HWND) {
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_OPEN,
            &HSTRING::from(OPEN_WINDOW.get()),
        );
        _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_QUIT,
            &HSTRING::from(Words("ออก", "Quit").get()),
        );
        _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &HSTRING::from(CREDIT));
        let mut mouse = POINT::default();
        _ = GetCursorPos(&mut mouse);
        // Otherwise a click elsewhere does not close the menu.
        _ = SetForegroundWindow(window);
        let how = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        let chosen = TrackPopupMenu(menu, how, mouse.x, mouse.y, None, window, None);
        _ = DestroyMenu(menu);
        chosen.0 as usize
    };
    match chosen {
        MENU_OPEN => tell(Event::Open),
        MENU_QUIT => tell(Event::Quit),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_keeps_its_colours_and_gets_a_dot() {
        let red = egui::IconData {
            rgba: [200, 10, 20, 255].repeat(32 * 32),
            width: 32,
            height: 32,
        };
        for side in [16, 20, 24, 40] {
            let quiet = draw(&red, side, Mood::Quiet);
            assert_eq!(quiet, [20, 10, 200, 255].repeat(side * side), "{side}");
            let showing = draw(&red, side, Mood::Showing);
            let middle = (side as f32 * 0.76) as usize;
            assert_eq!(
                showing[(middle * side + middle) * 4..][..3],
                [0x6a, 0xb8, 0x2f]
            );
            assert_eq!(showing[..4], quiet[..4]);
        }
    }
}
