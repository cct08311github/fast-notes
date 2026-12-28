//! The system's edit controls: making them, their text, and secrets typed in them.

use fast_ui::paint::Rect;
use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::UI::Controls::{
    EM_LIMITTEXT, EM_SETIMESTATUS, EM_SETPASSWORDCHAR, EM_SETREADONLY, EM_SETSEL,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;
use zeroize::Zeroizing;

/// Longest password or recovery key, in UTF-16 units.
const SECRET: usize = 512;
/// Longest title or search, so that it is within the 1,024 bytes a title may have: a
/// unit takes at most three.
const LINE: usize = 1024 / 3;
/// The same for a line that takes an invitation, which has a path and a code in it.
const LONG: usize = 4096;
/// Forgets what Ctrl+Z would bring back. The bindings leave it out.
const EM_EMPTYUNDOBUFFER: u32 = 0x00CD;

/// One edit control, a part of the main window.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Edit(pub HWND);

impl Edit {
    /// Makes a hidden control. One for secrets shows dots and keeps input methods out.
    pub fn new(parent: HWND, instance: HINSTANCE, secret: bool) -> Result<Edit> {
        let hides = if secret { ES_PASSWORD } else { 0 };
        let style = WS_CHILD | WINDOW_STYLE((ES_AUTOHSCROLL | hides) as u32);
        // SAFETY: the class name is static and the parent a window of this thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("EDIT"),
                None,
                style,
                0,
                0,
                0,
                0,
                Some(parent),
                None,
                Some(instance),
                None,
            )?
        };
        let edit = Edit(hwnd);
        edit.send(EM_LIMITTEXT, if secret { SECRET } else { LINE }, 0);
        if !secret {
            // What is composed is finished when the keyboard leaves, and goes into the
            // text at once: by default it comes as WM_CHAR, handled later, so that it
            // is not there yet when the text is read right after.
            let flags = EIMES_GETCOMPSTRATONCE | EIMES_COMPLETECOMPSTRKILLFOCUS;
            let what = EMSIS_COMPOSITIONSTRING as usize;
            edit.send(EM_SETIMESTATUS, what, flags as isize);
        }
        Ok(edit)
    }

    /// The same for a line that takes an invitation, too.
    pub fn long(self) -> Edit {
        self.send(EM_LIMITTEXT, LONG, 0);
        self
    }

    fn send(&self, message: u32, w: usize, l: isize) {
        // SAFETY: a window of this thread, and none of the messages takes a pointer.
        unsafe { SendMessageW(self.0, message, Some(WPARAM(w)), Some(LPARAM(l))) };
    }

    /// Shows or hides the control at a place given in DIPs.
    pub fn place(&self, at: Option<Rect>, scale: f32) {
        let px = |v: f32| (v * scale).round() as i32;
        // SAFETY: a window of this thread.
        unsafe {
            match at {
                Some(r) => {
                    let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW;
                    let (w, h) = (px(r.w).max(1), px(r.h).max(1));
                    let _ = SetWindowPos(self.0, None, px(r.x), px(r.y), w, h, flags);
                }
                None => {
                    let _ = ShowWindow(self.0, SW_HIDE);
                }
            }
        }
    }

    /// Whether typing goes here.
    pub fn focused(&self) -> bool {
        // SAFETY: no pointers.
        unsafe { GetFocus() == self.0 }
    }

    /// Lets typing go here, with everything selected.
    pub fn focus(&self) {
        // SAFETY: a window of this thread.
        let _ = unsafe { SetFocus(Some(self.0)) };
        self.send(EM_SETSEL, 0, -1);
    }

    /// The text, overwritten in memory once dropped.
    pub fn text(&self) -> Zeroizing<String> {
        // SAFETY: a window of this thread, and the length goes with the buffer.
        let units = unsafe {
            let length = usize::try_from(GetWindowTextLengthW(self.0)).unwrap_or(0);
            let mut units = Zeroizing::new(vec![0u16; length + 1]);
            let got = usize::try_from(GetWindowTextW(self.0, &mut units)).unwrap_or(0);
            units.truncate(got);
            units
        };
        // Of its full size at once, as growing would leave copies behind.
        let mut text = Zeroizing::new(String::with_capacity(units.len() * 3));
        for unit in char::decode_utf16(units.iter().copied()) {
            text.push(unit.unwrap_or(char::REPLACEMENT_CHARACTER));
        }
        text
    }

    /// Sets the text, with nothing to undo.
    pub fn set(&self, text: &str) {
        let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
        // SAFETY: the text ends with a zero and is copied during the call.
        let _ = unsafe { SetWindowTextW(self.0, PCWSTR(units.as_ptr())) };
        self.send(EM_EMPTYUNDOBUFFER, 0, 0);
    }

    /// Types one UTF-16 unit.
    pub fn type_unit(&self, unit: u16) {
        self.send(WM_CHAR, usize::from(unit), 0);
    }

    /// Shows a secret as dots or as it is.
    pub fn hide_text(&self, hide: bool) {
        self.send(EM_SETPASSWORDCHAR, if hide { 0x25CF } else { 0 }, 0);
    }

    /// Keeps the text from being changed.
    pub fn lock(&self, locked: bool) {
        self.send(EM_SETREADONLY, usize::from(locked), 0);
    }
}
