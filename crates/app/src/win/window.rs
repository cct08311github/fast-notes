//! The window.

use std::cell::RefCell;
use std::time::Instant;

use fast_ui::d2d::{wheel_step, Renderer};
use fast_ui::input::{Event, WheelStep};
use fast_ui::theme::Theme;
use windows::core::{w, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ScreenToClient, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::clipboard::{self, Fault};
use super::current_theme;
use super::view::{Held, View};
use crate::paragraph::Names;
use crate::sample;

const TIMER: usize = 1;
const BLINK: usize = 2;
const DRAG: usize = 3;

/// What a key asks of the clipboard.
#[derive(Clone, Copy)]
enum Clip {
    Copy,
    Cut,
    Paste,
}

fn down(key: u16) -> bool {
    // SAFETY: no pointers.
    unsafe { GetKeyState(i32::from(key)) < 0 }
}

fn held() -> Held {
    Held {
        ctrl: down(VK_CONTROL.0) && !down(VK_MENU.0),
        shift: down(VK_SHIFT.0),
    }
}

struct App {
    hwnd: HWND,
    view: View,
    d2d: ID2D1Factory,
    /// Made when needed, and dropped when the device is lost.
    target: Option<ID2D1HwndRenderTarget>,
    /// A theme asked for on the command line stays.
    fixed: Option<Theme>,
    scale: f32,
    /// The first half of a character outside the basic plane.
    high: Option<u16>,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

impl App {
    fn pixels(&self) -> D2D_SIZE_U {
        let mut r = RECT::default();
        // SAFETY: `r` outlives the call.
        let _ = unsafe { GetClientRect(self.hwnd, &mut r) };
        D2D_SIZE_U {
            width: r.right.max(1) as u32,
            height: r.bottom.max(1) as u32,
        }
    }

    fn resize(&mut self) {
        let size = self.pixels();
        if let Some(target) = &self.target {
            // SAFETY: a valid target and size.
            if unsafe { target.Resize(&size) }.is_err() {
                self.target = None;
            }
        }
        self.view.resize(
            size.width as f32 / self.scale,
            size.height as f32 / self.scale,
        );
        self.repaint();
    }

    fn repaint(&self) {
        // SAFETY: a window of this thread.
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    fn paint(&mut self) -> Result<()> {
        let target = match &self.target {
            Some(target) => target.clone(),
            None => {
                let props = D2D1_RENDER_TARGET_PROPERTIES::default();
                let window = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd: self.hwnd,
                    pixelSize: self.pixels(),
                    ..Default::default()
                };
                // SAFETY: both structures outlive the call.
                let target = unsafe { self.d2d.CreateHwndRenderTarget(&props, &window)? };
                self.target = Some(target.clone());
                target
            }
        };
        let dpi = 96.0 * self.scale;
        // SAFETY: a valid target; every BeginDraw has its EndDraw.
        let ended = unsafe {
            target.SetDpi(dpi, dpi);
            target.BeginDraw();
            let drawn = self.view.draw(&target, self.scale);
            let ended = target.EndDraw(None, None);
            ended.and(drawn)
        };
        if ended
            .as_ref()
            .is_err_and(|e| e.code() == D2DERR_RECREATE_TARGET)
        {
            self.target = None;
            self.repaint();
            return Ok(());
        }
        ended
    }

    fn mouse(&mut self, event: Event) {
        if self.view.mouse(&event, down(VK_SHIFT.0)) {
            self.repaint();
        }
        // SAFETY: a window of this thread.
        unsafe {
            if self.view.dragging() {
                SetTimer(Some(self.hwnd), DRAG, 50, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), DRAG);
            }
        }
        if matches!(event, Event::Down(..) | Event::DoubleClick(..)) {
            self.blink();
        }
        self.wake();
    }

    /// Lights the caret and starts its blinking anew, as the system has it.
    fn blink(&mut self) {
        self.view.lit = true;
        // SAFETY: a window of this thread.
        unsafe {
            let ms = GetCaretBlinkTime();
            if self.view.focused && ms > 0 && ms < u32::MAX {
                SetTimer(Some(self.hwnd), BLINK, ms, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), BLINK);
            }
        }
    }

    /// After a key: paint, blink and messages.
    fn typed(&mut self) {
        self.blink();
        self.repaint();
        self.wake();
    }

    /// One UTF-16 unit of typed text.
    fn character(&mut self, unit: u16) {
        if (0xd800..0xdc00).contains(&unit) {
            self.high = Some(unit);
            return;
        }
        let units: Vec<u16> = self.high.take().into_iter().chain([unit]).collect();
        let Ok(text) = String::from_utf16(&units) else {
            return;
        };
        // The other control characters come with keys that are handled as keys.
        if text.chars().all(|c| !c.is_control() || c == '\t') {
            self.view.insert(&text);
            self.typed();
        }
    }

    /// Sets the timer for the next change of the message.
    fn wake(&self) {
        let now = Instant::now();
        // SAFETY: a window of this thread.
        unsafe {
            match self.view.toast.wake(now) {
                Some(at) => {
                    let ms = at.saturating_duration_since(now).as_millis().min(60_000);
                    SetTimer(Some(self.hwnd), TIMER, ms as u32 + 1, None);
                }
                None => {
                    let _ = KillTimer(Some(self.hwnd), TIMER);
                }
            }
        }
    }

    fn message(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        let x = (lparam.0 & 0xffff) as u16 as i16 as f32;
        let y = ((lparam.0 >> 16) & 0xffff) as u16 as i16 as f32;
        let (x, y) = (x / self.scale, y / self.scale);
        match msg {
            WM_PAINT => {
                let _ = self.paint();
                // SAFETY: a window of this thread.
                let _ = unsafe { ValidateRect(Some(self.hwnd), None) };
            }
            WM_SIZE => self.resize(),
            WM_KEYDOWN => {
                if !self.view.key(wparam.0 as u16, held()) {
                    return None;
                }
                self.typed();
            }
            WM_CHAR => self.character(wparam.0 as u16),
            WM_SETFOCUS | WM_KILLFOCUS => {
                self.view.focused = msg == WM_SETFOCUS;
                self.blink();
                self.repaint();
            }
            WM_CAPTURECHANGED => {
                self.view.release();
                self.repaint();
            }
            WM_SETCURSOR if (lparam.0 & 0xffff) as u32 == HTCLIENT => {
                let mut at = POINT::default();
                // SAFETY: `at` outlives the calls.
                unsafe {
                    let _ = GetCursorPos(&mut at);
                    let _ = ScreenToClient(self.hwnd, &mut at);
                    let (x, y) = (at.x as f32 / self.scale, at.y as f32 / self.scale);
                    let shape = if self.view.bar.rect.contains(x, y) {
                        IDC_ARROW
                    } else {
                        IDC_IBEAM
                    };
                    SetCursor(LoadCursorW(None, shape).ok());
                }
                return Some(LRESULT(1));
            }
            WM_LBUTTONDBLCLK => {
                // SAFETY: a window of this thread.
                unsafe { SetCapture(self.hwnd) };
                self.mouse(Event::DoubleClick(x, y));
            }
            WM_LBUTTONDOWN => {
                // SAFETY: a window of this thread.
                unsafe { SetCapture(self.hwnd) };
                self.mouse(Event::Down(x, y));
            }
            WM_LBUTTONUP => {
                self.mouse(Event::Up(x, y));
                // SAFETY: no pointers.
                let _ = unsafe { ReleaseCapture() };
            }
            WM_MOUSEMOVE => self.mouse(Event::Move(x, y)),
            WM_MOUSEWHEEL => {
                let notches = f32::from((wparam.0 >> 16) as u16 as i16) / 120.0;
                let step = match wheel_step() {
                    WheelStep::Rows(rows) => rows as f32 * 24.0,
                    _ => self.pixels().height as f32 / self.scale * 0.9,
                };
                self.view.scroll_by(-notches * step);
                self.repaint();
            }
            WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_THEMECHANGED => {
                self.view.theme = self.fixed.unwrap_or_else(current_theme);
                if let Ok(renderer) = Renderer::new() {
                    self.view.renderer = renderer;
                }
                self.repaint();
            }
            WM_TIMER => match wparam.0 {
                BLINK => {
                    self.view.lit = !self.view.lit;
                    self.repaint();
                }
                DRAG => {
                    if self.view.drag_tick() {
                        self.repaint();
                    }
                }
                _ => {
                    self.view.toast.tick(Instant::now());
                    self.repaint();
                    self.wake();
                }
            },
            WM_ERASEBKGND => return Some(LRESULT(1)),
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

/// Runs `f` on the state, unless it is busy or gone.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|app| Some(f(app.try_borrow_mut().ok()?.as_mut()?)))
}

/// Looks at or changes the view of this thread's window; for tests.
pub fn with_view<R>(f: impl FnOnce(&mut View) -> R) -> Option<R> {
    with(|app| f(&mut app.view))
}

/// The clipboard keys. The state is not borrowed while the clipboard is open.
fn clip(hwnd: HWND, asked: Clip) {
    let said = |fault| match fault {
        Fault::Busy => "剪貼簿被其他程式占用",
        Fault::TooLong => "剪貼簿的文字超過一篇筆記的上限",
    };
    let message = match asked {
        Clip::Copy | Clip::Cut => {
            let text = with(|app| app.view.editor.selected_text().to_string());
            let Some(text) = text.filter(|t| !t.is_empty()) else {
                return;
            };
            match clipboard::write(hwnd, &text) {
                Ok(()) => {
                    if matches!(asked, Clip::Cut) {
                        with(|app| app.view.remove_selection());
                    }
                    None
                }
                Err(fault) => Some(said(fault)),
            }
        }
        Clip::Paste => match clipboard::read(hwnd, View::paste_limit()) {
            Ok(Some(text)) => {
                with(|app| app.view.paste(&text));
                None
            }
            Ok(None) => None,
            Err(fault) => Some(said(fault)),
        },
    };
    with(|app| {
        if let Some(message) = message {
            app.view.tell(message);
        }
        app.typed();
    });
}

/// The window procedure. A message sent while another is handled finds the state
/// busy and goes to the default procedure.
extern "system" fn procedure(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        // SAFETY: no pointers.
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    if msg == WM_DPICHANGED {
        let scale = (wparam.0 & 0xffff) as f32 / 96.0;
        APP.with(|app| {
            if let Ok(mut app) = app.try_borrow_mut() {
                if let Some(app) = app.as_mut() {
                    app.scale = scale;
                }
            }
        });
        // SAFETY: with this message the parameter points to the suggested
        // rectangle. No borrow is held, as moving the window sends WM_SIZE.
        unsafe {
            let r = &*(lparam.0 as *const RECT);
            let flags = SWP_NOZORDER | SWP_NOACTIVATE;
            let _ = SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                flags,
            );
        }
        return LRESULT(0);
    }
    if msg == WM_KEYDOWN && held().ctrl {
        let asked = match wparam.0 {
            0x43 => Some(Clip::Copy),
            0x58 => Some(Clip::Cut),
            0x56 => Some(Clip::Paste),
            _ => None,
        };
        if let Some(asked) = asked {
            clip(hwnd, asked);
            return LRESULT(0);
        }
    }
    let handled = with(|app| app.message(msg, wparam, lparam)).flatten();
    // SAFETY: the parameters are those this procedure was given.
    handled.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) })
}

/// Makes the window, not yet shown, with a text in it.
pub fn create(text: String, names: Names, fixed: Option<Theme>) -> Result<HWND> {
    let view = View::new(text, names, fixed.unwrap_or_else(current_theme))
        .map_err(|e| windows::core::Error::new(E_FAIL, e))?;
    // SAFETY: plain calls; the class and title are static strings, and the window
    // procedure has the right signature.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: w!("FastNotesTrial"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class.lpszClassName,
            w!("筆記畫面試作"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            Some(instance),
            None,
        )?;
        let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
        let d2d = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let mut width = 1u32;
        let _ = SystemParametersInfoW(
            SPI_GETCARETWIDTH,
            0,
            Some((&mut width as *mut u32).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        APP.with(|app| {
            let mut view = view;
            view.caret_width = width as f32;
            // Until the window has the focus there is no caret to show.
            view.focused = false;
            *app.borrow_mut() = Some(App {
                hwnd,
                view,
                d2d,
                target: None,
                fixed,
                scale,
                high: None,
            });
        });
        let size = |v: f32| (v * scale) as i32;
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            size(760.0),
            size(640.0),
            SWP_NOMOVE | SWP_NOZORDER,
        )?;
        with(|app| app.resize());
        Ok(hwnd)
    }
}

/// Opens the window with the sample and runs until it is closed.
pub fn open(fixed: Option<Theme>, caret: Option<usize>) -> Result<()> {
    let hwnd = create(sample::text(), sample::names(), fixed)?;
    with_view(|view| {
        if let Some(line) = caret {
            view.set_caret(line);
        }
    });
    // SAFETY: a window of this thread, and `msg` outlives the calls.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWDEFAULT);
        let _ = SetFocus(Some(hwnd));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    APP.with(|app| app.borrow_mut().take());
    Ok(())
}
