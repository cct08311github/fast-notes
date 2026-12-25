//! Composition through the real window procedure. Build machines have no input
//! method: start and end are real messages, while the composed text and the result
//! are handed to the function the procedure hands them to.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fast_ui::ime::{Composition, Event, Segment, SegmentKind};
use fastnotes_app::sample;
use fastnotes_app::win::view::View;
use fastnotes_app::win::window::{answer_commit, caret_rect, create, ime_events, with_view};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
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

    fn ctrl(&self, key: u16) {
        let mut keys = [0u8; 256];
        keys[usize::from(VK_CONTROL.0)] = 0x80;
        // SAFETY: the arrays outlive the calls.
        unsafe { SetKeyboardState(&keys).unwrap() };
        self.send(WM_KEYDOWN, usize::from(key), 0);
        unsafe { SetKeyboardState(&[0; 256]).unwrap() };
    }

    fn view<R>(&self, f: impl FnOnce(&mut View) -> R) -> R {
        with_view(f).unwrap()
    }

    fn text(&self) -> String {
        self.view(|v| v.editor.text().to_string())
    }

    fn select(&self, anchor: usize, head: usize) {
        self.view(|v| {
            v.editor.select(head, head).unwrap();
            // As a command does: the line shows its marks.
            v.set_caret(line_of(v, head));
            v.editor.select(anchor, head).unwrap();
        });
    }

    fn event(&self, event: Event) {
        ime_events(self.0, vec![event]);
        self.view(|v| v.check()).unwrap();
    }

    fn start(&self) {
        self.send(WM_IME_STARTCOMPOSITION, 0, 0);
    }

    fn compose(&self, text: &str) {
        self.event(update(text, text.encode_utf16().count()));
    }

    fn commit(&self, text: &str) {
        self.event(Event::Committed(text.to_string()));
        self.send(WM_IME_ENDCOMPOSITION, 0, 0);
    }

    /// The composed text the line of the caret shows.
    fn shown(&self) -> String {
        self.view(|v| {
            let line = v.line(v.editor.caret().0).unwrap();
            let composed = line.paragraph.composed.clone();
            composed.map_or_else(String::new, |c| line.paragraph.text[c.range].to_string())
        })
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: a window of this thread.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn line_of(v: &View, position: usize) -> usize {
    let lines = v.editor.document().lines();
    lines.partition_point(|l| l.start <= position) - 1
}

/// Up to three segments, as a method converting a clause has them.
fn update(text: &str, cursor: usize) -> Event {
    let text: Vec<u16> = text.encode_utf16().collect();
    let n = text.len();
    let cuts = [0, n / 3, 2 * n / 3, n];
    let kinds = [
        SegmentKind::Converted,
        SegmentKind::Target,
        SegmentKind::Input,
    ];
    let segments = (0..3)
        .filter(|&i| cuts[i] < cuts[i + 1])
        .map(|i| Segment {
            range: cuts[i]..cuts[i + 1],
            kind: kinds[i],
        })
        .collect();
    Event::Updated(Composition {
        text,
        cursor,
        segments,
    })
}

#[test]
fn a_composition_is_shown_and_becomes_one_step() {
    let w = Window::new("前後");
    w.select(3, 3);
    w.start();
    w.compose("ㄓ");
    w.compose("中文輸入");
    assert_eq!(w.shown(), "中文輸入");
    assert_eq!(w.text(), "前後");
    w.commit("中文輸入");
    assert_eq!(w.text(), "前中文輸入後");
    assert_eq!(w.shown(), "");
    w.ctrl(0x5a);
    assert_eq!(w.text(), "前後");

    // Cancelled by the real messages.
    w.start();
    w.compose("abc");
    w.send(WM_IME_COMPOSITION, 0, 0);
    assert_eq!((w.text().as_str(), w.shown().as_str()), ("前後", ""));
    w.start();
    w.compose("abc");
    w.send(WM_IME_ENDCOMPOSITION, 0, 0);
    assert_eq!((w.text().as_str(), w.shown().as_str()), ("前後", ""));

    // A result that comes late is typed.
    w.event(Event::Committed("晚".to_string()));
    assert!(w.text().contains('晚'));
}

#[test]
fn composing_in_every_kind_of_place() {
    let long = "很長的一段文字 with words ".repeat(12);
    let cases: [(String, usize); 6] = [
        ("# 標題".to_string(), "# 標".len()),
        ("前**粗體**後".to_string(), "前**粗".len()),
        ("- [ ] 寄出 due:2026-12-31".to_string(), "- [ ] 寄出".len()),
        ("| 甲 | 乙 |".to_string(), "| 甲".len()),
        ("上\n\n下".to_string(), "上\n".len()),
        (long.clone(), long.len()),
    ];
    for (source, at) in cases {
        let w = Window::new(&source);
        w.select(at, at);
        w.start();
        w.compose("輸入中");
        assert_eq!(w.shown(), "輸入中", "{source}");
        assert_eq!(w.text(), source);
        let caret = caret_rect().unwrap();
        assert!(caret.bottom > caret.top, "{source}");
        w.commit("好了");
        let mut expected = source.clone();
        expected.insert_str(at, "好了");
        assert_eq!(w.text(), expected);
        w.ctrl(0x5a);
        assert_eq!(w.text(), source);
    }
    // Bold text stays bold while composing.
    let w = Window::new("前**粗體**後");
    w.select("前**粗".len(), "前**粗".len());
    w.compose("新");
    w.view(|v| {
        let line = v.line(0).unwrap();
        let composed = line.paragraph.composed.clone().unwrap();
        let run = line
            .paragraph
            .runs
            .iter()
            .find(|r| r.range == composed.range);
        assert!(run.unwrap().style.bold);
    });
}

#[test]
fn a_selection_is_replaced_at_the_start_and_comes_back_on_cancel() {
    let w = Window::new("甲乙丙\n丁");
    w.select(3, "甲乙丙\n".len());
    w.start();
    w.compose("新");
    assert_eq!(w.text(), "甲丁");
    w.event(Event::Cancelled);
    assert_eq!(w.text(), "甲乙丙\n丁");
    w.compose("新");
    w.commit("新");
    assert_eq!(w.text(), "甲新丁");
    w.ctrl(0x5a);
    assert_eq!(w.text(), "甲乙丙\n丁");
}

#[test]
fn what_else_is_done_commits_first() {
    let w = Window::new("第一行\n第二行");
    let composing = || {
        w.select(3, 3);
        w.start();
        w.compose("中");
        answer_commit("中");
    };
    // A click: committed, then the caret goes where it was clicked.
    composing();
    w.send(WM_LBUTTONDOWN, 0, ((300 << 16) | 700) as isize);
    w.send(WM_LBUTTONUP, 0, ((300 << 16) | 700) as isize);
    assert_eq!(w.text(), "第中一行\n第二行");
    assert!(w.view(|v| !v.composing() && v.editor.selection().head > 6));
    w.ctrl(0x5a);

    composing();
    w.send(WM_KILLFOCUS, 0, 0);
    assert_eq!(w.text(), "第中一行\n第二行");
    w.ctrl(0x5a);

    // Undo takes back what was just committed.
    composing();
    w.ctrl(0x5a);
    assert_eq!(w.text(), "第一行\n第二行");

    composing();
    w.send(WM_KEYDOWN, usize::from(VK_RIGHT.0), 0);
    assert_eq!(w.text(), "第中一行\n第二行");
    w.ctrl(0x5a);

    // The key the method takes does nothing here.
    // (No answer is left waiting for the next case.)
    w.select(3, 3);
    w.start();
    w.compose("中");
    w.send(WM_KEYDOWN, usize::from(VK_PROCESSKEY.0), 0);
    assert!(w.view(|v| v.composing()));
    w.event(Event::Cancelled);

    // Without an answer the composed text is dropped.
    w.select(3, 3);
    w.start();
    w.compose("中");
    w.send(WM_KILLFOCUS, 0, 0);
    assert_eq!(w.text(), "第一行\n第二行");
    assert!(w.view(|v| !v.composing()));
}

#[test]
fn the_caret_rectangle_follows_the_text_size_and_scrolling() {
    let w = Window::new(&sample::text().repeat(3));
    w.select(0, 0);
    // SAFETY: a window of this thread.
    let _ = unsafe { SetFocus(Some(w.0)) };
    w.start();
    w.compose("一");
    let first = caret_rect().unwrap();
    w.compose("一二三四");
    let longer = caret_rect().unwrap();
    assert!(longer.left > first.left, "{first:?} {longer:?}");
    w.send(WM_PAINT, 0, 0);
    let mut at = POINT::default();
    // SAFETY: `at` outlives the call.
    unsafe { GetCaretPos(&mut at).unwrap() };
    assert_eq!((at.x, at.y), (longer.left, longer.top));
    w.send(WM_MOUSEWHEEL, usize::from((-120i16) as u16) << 16, 0);
    assert!(caret_rect().unwrap().top < longer.top);
    let r = RECT {
        left: 0,
        top: 0,
        right: 600,
        bottom: 500,
    };
    w.send(WM_DPICHANGED, 144 | (144 << 16), &r as *const RECT as isize);
    w.view(|v| v.check()).unwrap();
    assert_eq!(w.shown(), "一二三四");
    // SAFETY: a window of this thread.
    unsafe { SetWindowPos(w.0, None, 0, 0, 400, 300, SWP_NOMOVE | SWP_NOZORDER).unwrap() };
    w.view(|v| v.check()).unwrap();
    assert_eq!(w.shown(), "一二三四");
}

#[test]
fn every_kind_of_character() {
    for text in ["繁體漢字", "简体汉字", "𠮷野家", "👩‍👩‍👧🎉"] {
        let w = Window::new("ab");
        w.select(1, 1);
        w.start();
        // The cursor inside a surrogate pair or past the end is brought back.
        for cursor in 0..=text.encode_utf16().count() + 1 {
            w.event(update(text, cursor));
            assert_eq!(w.shown(), text);
        }
        w.commit(text);
        assert_eq!(w.text(), format!("a{text}b"));
    }
}

#[test]
fn random_composing_and_editing_stay_in_step() {
    let w = Window::new(&sample::text());
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let pieces = [
        "a", "中", "😀", "*", "`", "#", "- ", "|", "[", "]", "\n", "@",
    ];
    let keys = [
        VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN, VK_HOME, VK_END, VK_BACK, VK_DELETE, VK_RETURN, VK_NEXT,
    ];
    for step in 0..1500 {
        match below(10) {
            0 => w.start(),
            1 | 2 => {
                let text: String = (0..below(5)).map(|_| pieces[below(pieces.len())]).collect();
                if !text.is_empty() {
                    ime_events(w.0, vec![update(&text, below(8))]);
                }
            }
            3 => ime_events(
                w.0,
                vec![Event::Committed(pieces[below(pieces.len())].to_string())],
            ),
            4 => ime_events(w.0, vec![Event::Cancelled]),
            5 => w.send(WM_KEYDOWN, usize::from(keys[below(keys.len())].0), 0),
            6 => {
                if below(2) == 0 {
                    answer_commit("答");
                }
                let at = (below(600) << 16 | below(700)) as isize;
                w.send(WM_LBUTTONDOWN, 0, at);
                w.send(WM_LBUTTONUP, 0, at);
            }
            7 => w.ctrl([0x41, 0x59, 0x5a][below(3)]),
            8 => w.send(WM_CHAR, usize::from(b'x'), 0),
            _ => w.send(WM_MOUSEWHEEL, usize::from((-120i16) as u16) << 16, 0),
        }
        w.view(|v| v.check())
            .unwrap_or_else(|e| panic!("step {step}: {e}"));
    }
}

#[test]
fn nothing_of_a_cancelled_composition_comes_back() {
    let w = Window::new("前後");
    w.select(3, 3);
    w.start();
    w.compose("舊");
    answer_commit("舊");
    w.event(Event::Cancelled);
    // Composed anew, and finished without a result.
    w.start();
    w.compose("新");
    w.send(WM_KILLFOCUS, 0, 0);
    assert_eq!(w.text(), "前後");
    assert!(w.view(|v| !v.composing()));
}

#[test]
fn composing_at_the_end_of_a_wrapped_row_stays_there() {
    // A long word leaves room behind the first one, and a long Chinese line none.
    for text in [format!("短 {}", "w".repeat(200)), "長".repeat(200)] {
        let w = Window::new(&text);
        w.select(0, 0);
        w.send(WM_KEYDOWN, usize::from(VK_END.0), 0);
        let area = || w.view(|v| v.caret_area()).unwrap();
        let end = area();
        let room = text.starts_with('短');
        w.start();
        assert_eq!(area().y, end.y, "started: {room}");
        w.compose("中");
        let typed = area();
        if room {
            // The caret is as high as the font, which is another one for 中.
            assert!((typed.y - end.y).abs() < 4.0, "{end:?} {typed:?}");
            assert!(typed.x > end.x, "{end:?} {typed:?}");
        } else {
            // No room: the text is on the next row, and the caret behind it.
            assert!(typed.y > end.y + 4.0, "{end:?} {typed:?}");
        }
        w.event(Event::Cancelled);
        assert_eq!((area().x, area().y), (end.x, end.y), "cancelled: {room}");
    }
}
