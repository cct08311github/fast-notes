//! The window.

use std::cell::{Cell, RefCell};
use std::time::Instant;

use fast_ui::d2d::{wheel_step, Renderer};
use fast_ui::ime::{self, Ime};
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
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE,
    VK_DOWN, VK_END, VK_HOME, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::clipboard::{self, Fault};
use super::current_theme;
use super::times;
use super::view::{Held, View};
use crate::decide::{drops_char, typed_text, Redraws};
use crate::paragraph::Names;
#[cfg(feature = "trial")]
use crate::sample;
use fastnotes_core::id::Id;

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
    redraws: Redraws,
    /// A theme asked for on the command line stays.
    fixed: Option<Theme>,
    scale: f32,
    /// The first half of a character outside the basic plane.
    high: Option<u16>,
    /// Frames drawn.
    frames: u64,
    /// The window this is a part of, if any, and the version of the text it was
    /// last told of.
    parent: Option<HWND>,
    told: u64,
}

/// Sent to the parent after the text was changed or a link was clicked.
pub const NEWS: u32 = WM_APP + 1;

// Set for measuring, so that presenting does not wait for the screen.
thread_local!(static AT_ONCE: Cell<bool> = const { Cell::new(false) });
thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });
// Outside the state, as finishing a composition sends messages back.
thread_local!(static IME: Ime = const { Ime::new() });
// What a test has the input method answer when asked to finish.
#[cfg(feature = "test-hooks")]
thread_local!(static ANSWER: RefCell<Option<String>> = const { RefCell::new(None) });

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

    /// The caret in client pixels, if its line is laid out.
    fn caret_rect(&mut self) -> Option<RECT> {
        let a = self.view.caret_area()?;
        let px = |v: f32| (v * self.scale).round() as i32;
        Some(RECT {
            left: px(a.x),
            top: px(a.y),
            right: px(a.x) + px(self.view.caret_width).max(1),
            bottom: px(a.y + a.h),
        })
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

    /// Tells the parent what happened since it was last told.
    fn news(&mut self) {
        let version = self.view.version;
        if let Some(parent) = self.parent {
            if version != self.told || self.view.asked.is_some() {
                self.told = version;
                // SAFETY: a window of this thread.
                let _ = unsafe { PostMessageW(Some(parent), NEWS, WPARAM(0), LPARAM(0)) };
            }
        }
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
                    presentOptions: if AT_ONCE.get() {
                        D2D1_PRESENT_OPTIONS_IMMEDIATELY
                    } else {
                        D2D1_PRESENT_OPTIONS_NONE
                    },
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
            let (laid, started) = (times::so_far(times::LAYOUT), Instant::now());
            let drawn = self.view.draw(&target, self.scale);
            let laid = times::so_far(times::LAYOUT).saturating_sub(laid);
            times::add(times::DRAW, started.elapsed().saturating_sub(laid));
            let span = times::Span::new(times::PRESENT);
            let ended = target.EndDraw(None, None);
            drop(span);
            ended.and(drawn)
        };
        if ended
            .as_ref()
            .is_err_and(|e| e.code() == D2DERR_RECREATE_TARGET)
        {
            self.target = None;
            if self.redraws.failed() {
                self.repaint();
            }
            return Ok(());
        }
        match &ended {
            Ok(()) => {
                self.redraws.worked();
                self.frames += 1;
            }
            Err(error) => fast_log::error("Draw", error.code().0),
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
        if drops_char(unit, held().ctrl) {
            return;
        }
        let Some(text) = typed_text(&mut self.high, unit) else {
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
                // Validated first: what asks for another frame while this one is drawn
                // must not be undone.
                // SAFETY: a window of this thread.
                let _ = unsafe { ValidateRect(Some(self.hwnd), None) };
                let _ = self.paint();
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
                // The system caret is never shown; it tells tools where typing is.
                let height = (20.0 * self.scale) as i32;
                // SAFETY: a window of this thread.
                unsafe {
                    if self.view.focused {
                        let _ = CreateCaret(self.hwnd, None, 1, height);
                    } else {
                        let _ = DestroyCaret();
                    }
                }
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

/// Makes windows made after this present without waiting for the screen.
pub fn present_at_once() {
    AT_ONCE.set(true);
}

/// Frames drawn by this thread's window so far.
pub fn frames() -> u64 {
    with(|app| app.frames).unwrap_or_default()
}

/// The caret rectangle handed to the input method; for tests.
pub fn caret_rect() -> Option<RECT> {
    with(|app| app.caret_rect()).flatten()
}

/// Runs `f` on the state, unless it is busy or gone.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|app| Some(f(app.try_borrow_mut().ok()?.as_mut()?)))
}

/// Looks at or changes the view of this thread's window; for tests.
pub fn with_view<R>(f: impl FnOnce(&mut View) -> R) -> Option<R> {
    with(|app| f(&mut app.view))
}

/// Follows what the input method reports. The state is not borrowed when it is
/// called, and not while a refused composition is cancelled.
pub fn ime_events(hwnd: HWND, events: Vec<ime::Event>) {
    for event in events {
        // What was held for a composition ends with it.
        if matches!(event, ime::Event::Committed(_) | ime::Event::Cancelled) {
            take_answer();
        }
        let refused = with(|app| {
            let refused = !app.view.compose(event);
            app.typed();
            refused
        });
        if refused == Some(true) {
            let _ = IME.with(|i| i.cancel(hwnd));
        }
    }
}

/// Has the input method commit what it composes, before something else is done.
pub fn finish(hwnd: HWND) {
    if with(|app| app.view.composing()) != Some(true) {
        return;
    }
    if let Some(text) = take_answer() {
        ime_events(hwnd, vec![ime::Event::Committed(text)]);
    }
    let _ = IME.with(|i| i.commit(hwnd));
    if !IME.with(Ime::composing) {
        // Given up without a result: what is shown is dropped.
        with(|app| {
            app.view.drop_composed();
            app.typed();
        });
    }
}

#[cfg(feature = "test-hooks")]
fn take_answer() -> Option<String> {
    ANSWER.with(|a| a.borrow_mut().take())
}

#[cfg(not(feature = "test-hooks"))]
fn take_answer() -> Option<String> {
    None
}

/// Makes the input method answer the next request to finish with this text; for
/// tests, as build machines have no input method.
#[cfg(feature = "test-hooks")]
pub fn answer_commit(text: &str) {
    ANSWER.with(|a| *a.borrow_mut() = Some(text.to_string()));
}

/// Whether a key does something here that the composed text has to be in for.
fn ends_composing(key: usize, ctrl: bool) -> bool {
    let key = VIRTUAL_KEY(key as u16);
    let moves = [
        VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN, VK_HOME, VK_END, VK_PRIOR, VK_NEXT, VK_BACK, VK_DELETE,
        VK_RETURN,
    ];
    moves.contains(&key) || (ctrl && [0x41, 0x43, 0x56, 0x58, 0x59, 0x5a].contains(&key.0))
}

/// Tells the input method where the caret is.
fn place(hwnd: HWND) {
    if let Some(Some(caret)) = with(|app| app.caret_rect()) {
        IME.with(|i| i.place(hwnd, caret));
    }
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
    if let Some(reply) = IME.with(|i| i.message(hwnd, msg, wparam, lparam)) {
        ime_events(hwnd, reply.events);
        return LRESULT(reply.result);
    }
    let ends = match msg {
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_KILLFOCUS | WM_CLOSE => true,
        WM_KEYDOWN => ends_composing(wparam.0, held().ctrl),
        WM_CHAR => char::from_u32(wparam.0 as u32).is_none_or(|c| !c.is_control()),
        _ => false,
    };
    if ends {
        finish(hwnd);
    }
    let parent = with(|app| app.parent).flatten();
    if parent.is_some() && matches!(msg, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK) {
        // SAFETY: a window of this thread, and no borrow is held.
        let _ = unsafe { SetFocus(Some(hwnd)) };
    }
    if msg == WM_DESTROY && parent.is_some() {
        APP.with(|app| app.borrow_mut().take());
        return LRESULT(0);
    }
    if msg == WM_DESTROY {
        // SAFETY: no pointers.
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    if msg == WM_DPICHANGED && lparam.0 != 0 && wparam.0 & 0xffff != 0 {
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
    let result = handled.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) });
    // After drawing, which follows every change, scroll, size and DPI.
    if msg == WM_PAINT {
        place(hwnd);
    }
    with(App::news);
    result
}

/// Shows another text, or none at all; the version it has then counts as told.
/// Finish composing first.
pub fn replace(text: String, names: Names, locked: bool) -> bool {
    with(|app| {
        let shown = app.view.replace(text, names).is_ok();
        app.view.locked = locked;
        app.told = app.view.version;
        app.high = None;
        app.repaint();
        shown
    })
    .unwrap_or(false)
}

/// Shows the text after someone else changed it; see [`View::refresh`].
pub fn refresh(text: String, names: Names, locked: bool) -> bool {
    with(|app| {
        if app.view.locked == locked && app.view.editor.text() == text {
            // A new name needs a new layout, not a new editor or undo history.
            app.view.rename(names);
            app.repaint();
            return true;
        }
        let shown = app.view.refresh(text, names).is_ok();
        app.view.locked = locked;
        app.told = app.view.version;
        app.high = None;
        app.repaint();
        shown
    })
    .unwrap_or(false)
}

/// Puts a link to a note at the caret; see [`View::link`].
pub fn link(id: Id, name: String) -> bool {
    with(|app| {
        let done = app.view.link(id, name);
        app.repaint();
        done
    })
    .unwrap_or(false)
}

/// Puts the marks of so many files at the caret; see [`View::files`].
pub fn files(marks: &str, count: usize) -> bool {
    with(|app| {
        let done = app.view.files(marks, count);
        app.repaint();
        done
    })
    .unwrap_or(false)
}

/// Goes to a line of the text, as far as there is one.
pub fn go_to(line: usize) {
    with(|app| {
        app.view.set_caret(line);
        app.view.reveal();
        app.repaint();
    });
}

/// Follows a new size of a pixel; for a part of another window.
pub fn rescale(scale: f32) {
    with(|app| {
        app.scale = scale;
        app.resize();
    });
}

/// Makes the window, not yet shown, with a text in it.
pub fn create(text: String, names: Names, fixed: Option<Theme>) -> Result<HWND> {
    create_in(None, text, names, fixed)
}

/// The same, as a part of another window if `parent` is given.
pub fn create_in(
    parent: Option<HWND>,
    text: String,
    names: Names,
    fixed: Option<Theme>,
) -> Result<HWND> {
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
            parent.map_or(WS_OVERLAPPEDWINDOW, |_| WS_CHILD),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            parent,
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
                redraws: Redraws::default(),
                fixed,
                scale,
                high: None,
                frames: 0,
                parent,
                told: 0,
            });
        });
        if parent.is_some() {
            return Ok(hwnd);
        }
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
#[cfg(feature = "trial")]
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
