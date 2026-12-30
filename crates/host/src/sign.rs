//! Says something on the screen, above all windows: who looks at it from another PC, or why the mouse of one does
//! not work here. With a button that does something about it.

use std::cell::RefCell;
use std::sync::mpsc::{Sender, channel};
use std::thread::{self, JoinHandle};

use anyhow::Context;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_SELECTED};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};

use crate::say;
use crate::watch::face;
use crate::words::Words;

/// The dark colours of the window: whatever is behind, it is seen.
const GROUND: COLORREF = rgb(0x262329);
pub const INK: COLORREF = rgb(0xf3f0f4);
/// The dot, for something that is on right now.
const LIVE: COLORREF = rgb(0xff9d92);
const STOPS: [COLORREF; 2] = [rgb(0x42201d), rgb(0x6b3a38)];
/// For something that does not work.
const WARNS: COLORREF = rgb(0xf0b661);
const HELPS: [COLORREF; 2] = [rgb(0x1d2a45), rgb(0x2b3d63)];
/// The X stands on the ground itself until it is pressed.
const CLOSES: [COLORREF; 2] = [GROUND, rgb(0x3a363d)];

/// Lengths at 96 dots per inch.
const HEIGHT: i32 = 44;
const MARGIN: i32 = 12;
const DOT: i32 = 10;
const FROM_THE_TOP: i32 = 12;
/// How round a button is.
const ROUND: i32 = 9;

const MAIN: u16 = 1;
const CLOSE: u16 = 2;

pub const fn rgb(value: u32) -> COLORREF {
    let [_, r, g, b] = value.to_be_bytes();
    COLORREF(u32::from_le_bytes([r, g, b, 0]))
}

/// What is on it.
pub struct Says {
    pub text: String,
    /// What the button is called, if there is one.
    pub button: Option<&'static str>,
    /// A warning, which can be closed. The others last as long as what they are about.
    pub warns: bool,
}

impl Says {
    pub fn who_looks(names: &[String]) -> Says {
        let names = names.join(", ");
        Says {
            text: say!("{} กำลังดูจอนี้", "{} is looking at this screen", names),
            button: Some(Words("หยุด", "Stop").get()),
            warns: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressed {
    Main,
    Close,
}

/// The sign, until it is dropped.
pub struct Sign {
    window: isize,
    thread: Option<JoinHandle<()>>,
}

impl Sign {
    /// `pressed` is called on another thread, each time that a button is pressed.
    pub fn put_up(says: Says, pressed: impl Fn(Pressed) + Send + 'static) -> anyhow::Result<Sign> {
        let (ready, is_up) = channel();
        let thread = thread::spawn(move || run(says, Box::new(pressed), &ready));
        let window = is_up.recv().context("the sign did not open")??;
        Ok(Sign {
            window,
            thread: Some(thread),
        })
    }
}

impl Drop for Sign {
    fn drop(&mut self) {
        let window = Some(HWND(self.window as _));
        _ = unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }
}

struct Button {
    window: HWND,
    id: u16,
    label: Vec<u16>,
    colours: [COLORREF; 2],
}

struct Board {
    window: HWND,
    /// From left to right.
    buttons: Vec<Button>,
    text: Vec<u16>,
    dot: COLORREF,
    font: HFONT,
    pressed: Box<dyn Fn(Pressed)>,
}

thread_local! {
    static BOARD: RefCell<Option<Board>> = const { RefCell::new(None) };
}

fn with_board<T>(work: impl FnOnce(&mut Board) -> T) -> Option<T> {
    BOARD.with(|board| board.try_borrow_mut().ok()?.as_mut().map(work))
}

fn run(says: Says, pressed: Box<dyn Fn(Pressed)>, ready: &Sender<anyhow::Result<isize>>) {
    match create(&says) {
        Ok((window, buttons)) => {
            let mut board = Board {
                window,
                buttons,
                text: says.text.encode_utf16().collect(),
                dot: if says.warns { WARNS } else { LIVE },
                font: HFONT::default(),
                pressed,
            };
            board.fit(true);
            BOARD.set(Some(board));
            _ = unsafe { ShowWindow(window, SW_SHOWNOACTIVATE) };
            _ = ready.send(Ok(window.0 as isize));
        }
        Err(e) => {
            _ = ready.send(Err(e));
            return;
        }
    }
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        unsafe {
            _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    if let Some(board) = BOARD.take() {
        _ = unsafe { DeleteObject(board.font.into()) };
    }
}

fn create(says: &Says) -> anyhow::Result<(HWND, Vec<Button>)> {
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let module: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: module,
            lpszClassName: w!("CastSign"),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        // It is there already from the second one on.
        RegisterClassW(&class);
        let window = CreateWindowExW(
            // It takes no keys away from what the user is doing. Cast's own window can end it too.
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.lpszClassName,
            &HSTRING::from(&says.text),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module),
            None,
        )?;
        let corners = DWMWCP_ROUND;
        let value = (&raw const corners).cast();
        // Only a wish: Windows 10 has none.
        _ = DwmSetWindowAttribute(
            window,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            value,
            size_of_val(&corners) as u32,
        );
        let colours = if says.warns { HELPS } else { STOPS };
        let main = says.button.map(|label| (MAIN, label, label, colours));
        let name = Words("ปิดข้อความนี้", "Close this message").get();
        let close = says.warns.then_some((CLOSE, name, "✕", CLOSES));
        let mut buttons = Vec::new();
        for (id, name, label, colours) in main.into_iter().chain(close) {
            let button = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("BUTTON"),
                &HSTRING::from(name),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_OWNERDRAW as u32),
                0,
                0,
                0,
                0,
                Some(window),
                Some(HMENU(id as _)),
                Some(module),
                None,
            )?;
            buttons.push(Button {
                window: button,
                id,
                label: label.encode_utf16().collect(),
                colours,
            });
        }
        Ok((window, buttons))
    }
}

impl Board {
    /// Makes it as large as the text needs. `moves` puts it at the top of the primary screen.
    fn fit(&mut self, moves: bool) {
        unsafe {
            let dpi = GetDpiForWindow(self.window).max(96) as i32;
            let px = |length: i32| length * dpi / 96;
            let font = LOGFONTW {
                lfHeight: -px(15),
                lfCharSet: DEFAULT_CHARSET,
                lfQuality: CLEARTYPE_QUALITY,
                lfFaceName: face("Leelawadee UI"),
                ..Default::default()
            };
            let old = std::mem::replace(&mut self.font, CreateFontIndirectW(&font));
            _ = DeleteObject(old.into());
            let screen = GetSystemMetrics(SM_CXSCREEN);
            let gap = px(6);
            let widths = self.buttons.iter();
            let widths = widths.map(|button| self.width_of(button.label.clone()) + px(MARGIN * 2));
            let widths: Vec<i32> = widths.collect();
            let all: i32 = widths.iter().map(|width| width + gap).sum();
            let beside = px(MARGIN * 3 + DOT) + all;
            let most = (screen - px(MARGIN * 2) - beside).max(0);
            let width = self.width_of(self.text.clone()).min(most) + beside;
            let height = px(HEIGHT);
            let mut how = SWP_NOACTIVATE;
            if !moves {
                how |= SWP_NOMOVE;
            }
            let at = ((screen - width) / 2, px(FROM_THE_TOP));
            let top = Some(HWND_TOPMOST);
            _ = SetWindowPos(self.window, top, at.0, at.1, width, height, how);
            let mut left = width - all;
            for (button, width) in self.buttons.iter().zip(widths) {
                _ = MoveWindow(button.window, left, gap, width, height - gap * 2, true);
                left += width + gap;
            }
            _ = InvalidateRect(Some(self.window), None, true);
        }
    }

    fn width_of(&self, mut text: Vec<u16>) -> i32 {
        let mut area = RECT::default();
        unsafe {
            let dc = GetDC(Some(self.window));
            let before = SelectObject(dc, self.font.into());
            let how = DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX;
            DrawTextW(dc, &mut text, &mut area, how);
            SelectObject(dc, before);
            ReleaseDC(Some(self.window), dc);
        }
        area.right
    }

    fn paint(&mut self, dc: HDC) {
        unsafe {
            let dpi = GetDpiForWindow(self.window).max(96) as i32;
            let px = |length: i32| length * dpi / 96;
            let mut area = RECT::default();
            _ = GetClientRect(self.window, &mut area);
            fill(dc, &area, GROUND);
            let middle = area.bottom / 2;
            let (left, dot) = (px(MARGIN), px(DOT));
            let brush = CreateSolidBrush(self.dot);
            let before = SelectObject(dc, brush.into());
            let pen = SelectObject(dc, GetStockObject(NULL_PEN));
            _ = Ellipse(dc, left, middle - dot / 2, left + dot, middle + dot / 2);
            SelectObject(dc, pen);
            SelectObject(dc, before);
            _ = DeleteObject(brush.into());
            area.left = left + dot + px(MARGIN);
            for button in &self.buttons {
                let mut place = RECT::default();
                _ = GetWindowRect(button.window, &mut place);
                area.right -= place.right - place.left + px(6);
            }
            area.right -= px(MARGIN) / 2;
            write(dc, self.font, &mut self.text, area, DT_LEFT);
        }
    }

    fn paint_button(&self, item: &DRAWITEMSTRUCT) {
        let found = self.buttons.iter().find(|b| u32::from(b.id) == item.CtlID);
        let Some(button) = found else { return };
        let is_pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
        let ground = button.colours[usize::from(is_pressed)];
        fill(item.hDC, &item.rcItem, GROUND);
        let dpi = unsafe { GetDpiForWindow(self.window) }.max(96) as i32;
        fill_round(item.hDC, &item.rcItem, ground, ROUND * 2 * dpi / 96);
        let mut label = button.label.clone();
        write(item.hDC, self.font, &mut label, item.rcItem, DT_CENTER);
    }
}

/// A button, with round corners.
fn fill_round(dc: HDC, area: &RECT, colour: COLORREF, round: i32) {
    unsafe {
        let brush = CreateSolidBrush(colour);
        let before = SelectObject(dc, brush.into());
        let pen = SelectObject(dc, GetStockObject(NULL_PEN));
        // Without a pen it ends one pixel earlier.
        let (right, bottom) = (area.right + 1, area.bottom + 1);
        _ = RoundRect(dc, area.left, area.top, right, bottom, round, round);
        SelectObject(dc, pen);
        SelectObject(dc, before);
        _ = DeleteObject(brush.into());
    }
}

pub fn fill(dc: HDC, area: &RECT, colour: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(colour);
        FillRect(dc, area, brush);
        _ = DeleteObject(brush.into());
    }
}

fn write(dc: HDC, font: HFONT, text: &mut [u16], mut area: RECT, side: DRAW_TEXT_FORMAT) {
    unsafe {
        let before = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, INK);
        let how = side | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
        DrawTextW(dc, text, &mut area, how);
        SelectObject(dc, before);
    }
}

extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        // It can be dragged away from what is under it.
        WM_NCHITTEST => return LRESULT(HTCAPTION as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let painted = with_board(|board| unsafe {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut paint);
                board.paint(dc);
                _ = EndPaint(window, &paint);
            });
            if painted.is_some() {
                return LRESULT(0);
            }
        }
        WM_DRAWITEM => {
            // SAFETY: this is what comes with that message.
            let item = unsafe { &*(l.0 as *const DRAWITEMSTRUCT) };
            with_board(|board| board.paint_button(item));
            return LRESULT(1);
        }
        WM_COMMAND if [MAIN, CLOSE].contains(&(w.0 as u16)) => {
            let pressed = if w.0 as u16 == MAIN {
                Pressed::Main
            } else {
                Pressed::Close
            };
            with_board(|board| (board.pressed)(pressed));
            return LRESULT(0);
        }
        // Another screen may be the primary one now, or the old place be gone.
        WM_DISPLAYCHANGE => _ = with_board(|board| board.fit(true)),
        WM_DPICHANGED => _ = with_board(|board| board.fit(false)),
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(window, message, w, l) }
}
