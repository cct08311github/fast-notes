//! The real window procedure, driven with sent messages in a hidden window.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fastnotes_app::sample;
use fastnotes_app::win::view::View;
use fastnotes_app::win::window::{create, with_view};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

struct Window(HWND);

impl Window {
    fn new(text: &str) -> Window {
        Window(create(text.to_string(), sample::names(), None).unwrap())
    }

    fn send(&self, msg: u32, w: usize, l: isize) {
        // SAFETY: a window of this thread; a pointer in `l` outlives the call.
        unsafe { SendMessageW(self.0, msg, Some(WPARAM(w)), Some(LPARAM(l))) };
    }

    fn key(&self, key: VIRTUAL_KEY, ctrl: bool, shift: bool) {
        let mut keys = [0u8; 256];
        keys[usize::from(VK_CONTROL.0)] = if ctrl { 0x80 } else { 0 };
        keys[usize::from(VK_SHIFT.0)] = if shift { 0x80 } else { 0 };
        // SAFETY: the array outlives the calls.
        unsafe { SetKeyboardState(&keys).unwrap() };
        self.send(WM_KEYDOWN, usize::from(key.0), 0);
        unsafe { SetKeyboardState(&[0; 256]).unwrap() };
    }

    fn write(&self, text: &str) {
        for unit in text.encode_utf16() {
            match unit {
                10 => self.key(VK_RETURN, false, false),
                _ => self.send(WM_CHAR, usize::from(unit), 0),
            }
        }
    }

    /// A mouse message at a point in DIPs.
    fn mouse(&self, msg: u32, x: f32, y: f32) {
        // SAFETY: a window of this thread.
        let scale = unsafe { GetDpiForWindow(self.0) } as f32 / 96.0;
        let part = |v: f32| (v * scale).round() as i32 as u16 as usize;
        self.send(msg, 0, (part(x) | (part(y) << 16)) as isize);
    }

    fn click(&self, x: f32, y: f32) {
        self.mouse(WM_LBUTTONDOWN, x, y);
        self.mouse(WM_LBUTTONUP, x, y);
    }

    fn view<R>(&self, f: impl FnOnce(&mut View) -> R) -> R {
        with_view(f).unwrap()
    }

    fn text(&self) -> String {
        self.view(|v| v.editor.text().to_string())
    }

    fn head(&self) -> usize {
        self.view(|v| v.editor.selection().head)
    }

    fn checked(&self, what: &str) {
        self.view(|v| v.check())
            .unwrap_or_else(|e| panic!("{what}: {e}"));
    }

    fn caret_in_sight(&self, what: &str) {
        let (area, height) = self.view(|v| (v.caret_area(), v.size().1));
        let a = area.unwrap_or_else(|| panic!("{what}: no caret"));
        assert!(
            a.y >= -1.0 && a.y + a.h <= height + 1.0,
            "{what}: {a:?} {height}"
        );
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: a window of this thread.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

#[test]
fn keys_and_characters_change_the_text() {
    let w = Window::new("");
    w.write("中文😀 ab\n第二行");
    assert_eq!(w.text(), "中文😀 ab\n第二行");
    w.key(VK_BACK, false, false);
    assert_eq!(w.text(), "中文😀 ab\n第二");
    w.key(VK_HOME, true, false);
    w.key(VK_RIGHT, false, false);
    w.key(VK_RIGHT, false, true);
    w.key(VK_RIGHT, false, true);
    assert_eq!(w.view(|v| v.editor.selected_text().to_string()), "文😀");
    w.key(VK_DELETE, false, false);
    assert_eq!(w.text(), "中 ab\n第二");
    w.key(VIRTUAL_KEY(0x5a), true, false);
    assert_eq!(w.text(), "中文😀 ab\n第二");
    w.key(VIRTUAL_KEY(0x5a), true, true);
    assert_eq!(w.text(), "中 ab\n第二");
    w.key(VIRTUAL_KEY(0x41), true, false);
    w.write("x");
    assert_eq!(w.text(), "x");
    w.checked("typing");
}

#[test]
fn up_and_down_go_through_every_kind_of_line() {
    let long = "很長的一段文字 with words ".repeat(20);
    let text = format!("# 標題 **bold**\n{long}\n\n| 甲 | 乙 |\n| 丙 | 丁 |\n- [ ] 事項\n短\n結尾");
    let w = Window::new(&text);
    w.key(VK_END, false, false);
    let column = w.view(|v| v.caret_area()).unwrap().x;
    let mut seen = vec![w.head()];
    for _ in 0..60 {
        w.key(VK_DOWN, false, false);
        w.caret_in_sight("down");
        w.checked("down");
        if w.head() == *seen.last().unwrap() {
            break;
        }
        assert!(w.head() > *seen.last().unwrap(), "{seen:?} {}", w.head());
        seen.push(w.head());
    }
    assert!(seen.len() > 8, "wrapped rows are stops: {seen:?}");
    assert_eq!(w.head(), text.len());
    for _ in 0..60 {
        w.key(VK_UP, false, false);
        w.checked("up");
    }
    assert_eq!(w.head(), 0);
    // The wanted x is kept through short and empty lines.
    w.key(VK_END, false, false);
    w.key(VK_DOWN, false, false);
    let after = w.view(|v| v.caret_area()).unwrap().x;
    assert!((after - column).abs() < 30.0, "{column} {after}");
}

#[test]
fn a_click_puts_the_caret_where_it_stays_under_the_mouse() {
    let w = Window::new(&sample::text());
    let (width, height) = w.view(|v| v.size());
    let mut y = 30.0;
    while y < height - 30.0 {
        let mut x = 40.0;
        while x < width - 40.0 {
            w.click(x, y);
            w.checked("click");
            if let Some(a) = w.view(|v| v.caret_area()) {
                // Clicking where the caret now is finds the same place again.
                let at = w.head();
                let selected = w.view(|v| !v.editor.selection().range().is_empty());
                w.click(a.x + 0.4, a.y + a.h / 2.0);
                if !selected && at == w.head() {
                    w.click(a.x + 0.4, a.y + a.h / 2.0);
                    assert_eq!(w.head(), at, "at {x} {y}");
                }
            }
            x += 61.0;
        }
        y += 23.0;
    }
}

#[test]
fn double_triple_shift_and_drag_select() {
    let w = Window::new("alpha beta gamma\nsecond line");
    let selected = || w.view(|v| v.editor.selected_text().to_string());
    w.click(40.0, 30.0);
    let a = w.view(|v| v.caret_area()).unwrap();
    let y = a.y + a.h / 2.0;
    w.mouse(WM_LBUTTONDBLCLK, a.x + 2.0, y);
    w.mouse(WM_LBUTTONUP, a.x + 2.0, y);
    assert_eq!(selected(), "alpha");
    w.click(a.x + 2.0, y);
    assert_eq!(selected(), "alpha beta gamma");
    w.click(32.5, y);
    w.key(VK_HOME, true, false);
    w.mouse(WM_LBUTTONDOWN, 32.5, y);
    w.mouse(WM_MOUSEMOVE, 700.0, y + 200.0);
    w.mouse(WM_LBUTTONUP, 700.0, y + 200.0);
    assert_eq!(selected(), "alpha beta gamma\nsecond line");
    w.checked("drag");
}

#[test]
fn the_clipboard_carries_chinese_and_emoji() {
    let w = Window::new("");
    w.write("中文 😀\n下一行");
    w.key(VIRTUAL_KEY(0x41), true, false);
    w.key(VIRTUAL_KEY(0x43), true, false);
    w.key(VK_END, true, false);
    w.key(VK_RETURN, false, false);
    w.key(VIRTUAL_KEY(0x56), true, false);
    assert_eq!(w.text(), "中文 😀\n下一行\n中文 😀\n下一行");
    w.key(VIRTUAL_KEY(0x41), true, false);
    w.key(VIRTUAL_KEY(0x58), true, false);
    assert_eq!(w.text(), "");
    w.key(VIRTUAL_KEY(0x56), true, false);
    assert_eq!(w.text(), "中文 😀\n下一行\n中文 😀\n下一行");
    w.checked("clipboard");
}

#[test]
fn random_actions_leave_view_and_editor_in_step() {
    let w = Window::new(&sample::text());
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let pieces = [
        "a",
        " ",
        "中",
        "😀",
        "*",
        "`",
        "#",
        "- ",
        "|",
        "\n",
        "[",
        "]",
        "@",
        "due:2027-01-05",
        "```",
    ];
    let keys = [
        VK_LEFT,
        VK_RIGHT,
        VK_UP,
        VK_DOWN,
        VK_HOME,
        VK_END,
        VK_PRIOR,
        VK_NEXT,
        VK_BACK,
        VK_DELETE,
        VK_RETURN,
        VIRTUAL_KEY(0x41),
        VIRTUAL_KEY(0x59),
        VIRTUAL_KEY(0x5a),
    ];
    for step in 0..2000 {
        let what = match below(10) {
            0..=3 => {
                let key = keys[below(keys.len())];
                w.key(key, below(4) == 0, below(4) == 0);
                w.caret_in_sight(&format!("step {step} key {}", key.0));
                "key"
            }
            4 | 5 => {
                w.write(pieces[below(pieces.len())]);
                w.caret_in_sight(&format!("step {step} typing"));
                "typing"
            }
            6 => {
                let (x, y) = (below(800) as f32, below(700) as f32);
                w.mouse(WM_LBUTTONDOWN, x, y);
                if below(2) == 0 {
                    w.mouse(WM_MOUSEMOVE, below(800) as f32, below(700) as f32);
                }
                w.mouse(WM_LBUTTONUP, x, y);
                "mouse"
            }
            7 => {
                w.mouse(WM_LBUTTONDBLCLK, below(700) as f32, below(600) as f32);
                w.send(WM_LBUTTONUP, 0, 0);
                "double"
            }
            8 => {
                let notches: i16 = if below(2) == 0 { 120 } else { -120 };
                w.send(WM_MOUSEWHEEL, usize::from(notches as u16) << 16, 0);
                "wheel"
            }
            _ => {
                let (width, height) = (300 + below(600) as i32, 250 + below(400) as i32);
                match below(3) {
                    0 => {
                        let r = RECT {
                            left: 0,
                            top: 0,
                            right: width,
                            bottom: height,
                        };
                        let dpi = [96usize, 144, 192][below(3)];
                        w.send(WM_DPICHANGED, dpi | (dpi << 16), &r as *const RECT as isize);
                    }
                    1 => w.send(WM_THEMECHANGED, 0, 0),
                    // SAFETY: a window of this thread.
                    _ => unsafe {
                        SetWindowPos(w.0, None, 0, 0, width, height, SWP_NOMOVE | SWP_NOZORDER)
                            .unwrap();
                    },
                }
                "window"
            }
        };
        w.checked(&format!("step {step} {what}"));
    }
}
