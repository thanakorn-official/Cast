//! Says on the screen who looks at it from another PC, with a button that ends it.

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

const GROUND: COLORREF = rgb(0x252327);
const INK: COLORREF = rgb(0xf0eef0);
/// The dot, for something that is on right now.
const LIVE: COLORREF = rgb(0xff9c93);
const BUTTON: COLORREF = rgb(0x4a2b2b);
const PRESSED: COLORREF = rgb(0x6b3a38);

/// Lengths at 96 dots per inch.
const HEIGHT: i32 = 44;
const MARGIN: i32 = 12;
const DOT: i32 = 10;
const FROM_THE_TOP: i32 = 12;

const STOP: u16 = 1;

const fn rgb(value: u32) -> COLORREF {
    let [_, r, g, b] = value.to_be_bytes();
    COLORREF(u32::from_le_bytes([r, g, b, 0]))
}

/// The sign, until it is dropped.
pub struct Sign {
    window: isize,
    thread: Option<JoinHandle<()>>,
}

impl Sign {
    /// `stop` is called on another thread, each time that the button is pressed.
    pub fn put_up(names: &[String], stop: impl Fn() + Send + 'static) -> anyhow::Result<Sign> {
        let text = text(names);
        let (ready, is_up) = channel();
        let thread = thread::spawn(move || run(text, Box::new(stop), &ready));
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

fn text(names: &[String]) -> String {
    let names = names.join(", ");
    say!("{} กำลังดูจอนี้", "{} is looking at this screen", names)
}

struct Board {
    window: HWND,
    button: HWND,
    text: Vec<u16>,
    font: HFONT,
    stop: Box<dyn Fn()>,
}

thread_local! {
    static BOARD: RefCell<Option<Board>> = const { RefCell::new(None) };
}

fn with_board<T>(work: impl FnOnce(&mut Board) -> T) -> Option<T> {
    BOARD.with(|board| board.try_borrow_mut().ok()?.as_mut().map(work))
}

fn run(text: String, stop: Box<dyn Fn()>, ready: &Sender<anyhow::Result<isize>>) {
    match create(&text) {
        Ok((window, button)) => {
            let mut board = Board {
                window,
                button,
                text: text.encode_utf16().collect(),
                font: HFONT::default(),
                stop,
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

fn create(text: &str) -> anyhow::Result<(HWND, HWND)> {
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
            &HSTRING::from(text),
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
        let button = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            &HSTRING::from(Words("หยุด", "Stop").get()),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(BS_OWNERDRAW as u32),
            0,
            0,
            0,
            0,
            Some(window),
            Some(HMENU(STOP as _)),
            Some(module),
            None,
        )?;
        Ok((window, button))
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
            let label = Words("หยุด", "Stop").get().encode_utf16().collect();
            let button = self.width_of(label) + px(MARGIN * 2);
            let beside = px(MARGIN * 4 + DOT) + button;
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
            let inset = px(6);
            let left = width - inset - button;
            _ = MoveWindow(self.button, left, inset, button, height - inset * 2, true);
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
            let brush = CreateSolidBrush(LIVE);
            let before = SelectObject(dc, brush.into());
            let pen = SelectObject(dc, GetStockObject(NULL_PEN));
            _ = Ellipse(dc, left, middle - dot / 2, left + dot, middle + dot / 2);
            SelectObject(dc, pen);
            SelectObject(dc, before);
            _ = DeleteObject(brush.into());
            let mut button = RECT::default();
            _ = GetWindowRect(self.button, &mut button);
            area.left = left + dot + px(MARGIN);
            area.right -= button.right - button.left + px(MARGIN);
            write(dc, self.font, &mut self.text, area, DT_LEFT);
        }
    }

    fn paint_button(&self, item: &DRAWITEMSTRUCT) {
        let is_pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
        let ground = if is_pressed { PRESSED } else { BUTTON };
        fill(item.hDC, &item.rcItem, ground);
        let mut label: Vec<u16> = Words("หยุด", "Stop").get().encode_utf16().collect();
        write(item.hDC, self.font, &mut label, item.rcItem, DT_CENTER);
    }
}

fn fill(dc: HDC, area: &RECT, colour: COLORREF) {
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
        WM_COMMAND if w.0 as u16 == STOP => {
            with_board(|board| (board.stop)());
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
