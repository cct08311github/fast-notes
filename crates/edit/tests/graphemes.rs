//! The caret moves over whole graphemes and whole marks.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{check_state, ID};
use fastnotes_edit::{Direction, Editor, Motion};

fn editor(text: &str) -> Editor {
    Editor::new(text.to_string()).unwrap()
}

/// The pieces the caret steps over going right; going left must give the same.
fn steps(text: &str) -> Vec<String> {
    let mut editor = editor(text);
    let mut at = vec![0];
    loop {
        editor.move_caret(Motion::Right, false).unwrap();
        let head = editor.selection().head;
        if head == *at.last().unwrap() {
            break;
        }
        at.push(head);
    }
    assert_eq!(at.last(), common::stops(text).last(), "{text:?}");
    let pieces = at
        .windows(2)
        .map(|w| text[w[0]..w[1]].to_string())
        .collect();
    for &expected in at.iter().rev().skip(1) {
        editor.move_caret(Motion::Left, false).unwrap();
        assert_eq!(editor.selection().head, expected, "{text:?}");
    }
    pieces
}

/// Each case is the list of pieces; their concatenation is the text.
fn cases() -> Vec<Vec<String>> {
    let fixed: &[&[&str]] = &[
        &["中", "a", "文", "b"],
        &["👨\u{200d}👩\u{200d}👧\u{200d}👦", "x"],
        &["🇹🇼", "🇯🇵", "\u{1f1fa}"],
        &["\u{1f1fa}\u{1f1f8}", "🇹🇼"],
        &["👍🏽", "👍"],
        &["e\u{301}\u{302}", "a"],
        &["\u{1100}\u{1161}\u{11a8}", "\u{ac00}"],
        &["क\u{94d}ष\u{93f}", "क"],
        &["✌\u{fe0f}", "b"],
        &["1\u{fe0f}\u{20e3}", "#\u{fe0f}\u{20e3}"],
        &["a", "\r", "b"],
        &["a", "\n", "\n", "b"],
    ];
    let owned = |list: &[&str]| list.iter().map(|s| s.to_string()).collect();
    let mut all: Vec<Vec<String>> = fixed.iter().map(|case| owned(case)).collect();
    for mark in [
        format!("[[n:{ID}]]"),
        format!("#[t:{ID}]"),
        format!("@[n:{ID}]"),
        format!("![é](a:{ID})"),
        "\\*".to_string(),
    ] {
        // A combining mark right after an atom is a piece of its own.
        all.push(vec!["x".into(), mark.clone(), "\u{301}".into(), "y".into()]);
        all.push(vec![mark.clone(), mark]);
    }
    all
}

#[test]
fn left_and_right_step_over_whole_pieces() {
    for case in cases() {
        assert_eq!(steps(&case.concat()), case);
    }
}

#[test]
fn delete_removes_whole_pieces() {
    for case in cases() {
        let text = case.concat();
        let mut back = editor(&text);
        back.move_caret(Motion::TextEnd, false).unwrap();
        for count in (0..case.len()).rev() {
            back.delete(Direction::Backward).unwrap();
            // Removing a piece may join its neighbours, so only the text is fixed.
            assert_eq!(back.text(), case[..count].concat(), "{text:?}");
            check_state(&back, false);
        }
        let mut forward = editor(&text);
        for count in 1..=case.len() {
            forward.delete(Direction::Forward).unwrap();
            assert_eq!(forward.text(), case[count..].concat(), "{text:?}");
            check_state(&forward, false);
        }
    }
}

#[test]
fn flags_pair_from_the_left_at_any_length() {
    for length in 0..40 {
        let text = "\u{1f1f9}".repeat(length);
        let pieces = steps(&text);
        assert_eq!(pieces.len(), length.div_ceil(2));
        assert!(pieces.iter().rev().skip(1).all(|p| p.len() == 8));
    }
}

#[test]
fn random_texts_stop_where_whole_line_segmentation_says() {
    common::rounds(1500, |rng| {
        let text = common::fragments(rng, 30);
        let Ok(mut editor) = Editor::new(text.clone()) else {
            return;
        };
        let stops = common::stops(&text);
        let mut walked = vec![0];
        for piece in steps(&text) {
            walked.push(walked.last().unwrap() + piece.len());
        }
        assert!(walked.iter().eq(stops.iter()), "{text:?}: {walked:?}");
        for _ in 0..10 {
            let (a, b) = (rng.below(text.len() + 3), rng.below(text.len() + 3));
            editor.select(a, b).unwrap();
            let selection = editor.selection();
            for (asked, got) in [(a, selection.anchor), (b, selection.head)] {
                assert!(stops.contains(&got), "{text:?} {asked} gives {got}");
                let asked = asked.min(text.len());
                let between = asked.min(got) + 1..asked.max(got);
                assert!(
                    between.is_empty() || stops.range(between).next().is_none(),
                    "{text:?} {asked} gives {got}"
                );
            }
        }
    });
}

#[test]
fn motions_and_selection() {
    let mut editor = editor("ab\ncd\nef");
    editor.select(4, 4).unwrap();
    for (motion, expected) in [
        (Motion::ParagraphStart, 3),
        (Motion::ParagraphEnd, 5),
        (Motion::TextStart, 0),
        (Motion::TextEnd, 8),
    ] {
        editor.move_caret(motion, false).unwrap();
        assert_eq!(editor.selection().range(), expected..expected);
    }
    editor.select(1, 4).unwrap();
    assert_eq!(editor.selected_text(), "b\nc");
    editor.move_caret(Motion::Left, false).unwrap();
    assert_eq!(editor.selection().range(), 1..1);
    editor.select(4, 1).unwrap();
    editor.move_caret(Motion::Right, false).unwrap();
    assert_eq!(editor.selection().range(), 4..4);
    editor.move_caret(Motion::Right, true).unwrap();
    assert_eq!(editor.selected_text(), "d");
    editor.select_all().unwrap();
    assert_eq!(editor.selected_text(), "ab\ncd\nef");
    editor.select(usize::MAX, usize::MAX).unwrap();
    assert_eq!(editor.selection().head, 8);
}
