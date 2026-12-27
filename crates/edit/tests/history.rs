//! Undo, redo, joining of steps and the history limit.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use fastnotes_core::syntax::MAX_BYTES;
use fastnotes_edit::{Change, Direction, Editor, ImeEvent, Motion, Selection, HISTORY_LIMIT};

fn editor(text: &str) -> Editor {
    Editor::new(text.to_string()).unwrap()
}

fn type_in(editor: &mut Editor, text: &str) {
    for c in text.chars() {
        editor.insert(&c.to_string()).unwrap();
    }
}

/// The texts seen while undoing everything.
fn undo_all(editor: &mut Editor) -> Vec<String> {
    let mut seen = Vec::new();
    while editor.undo().unwrap() != Change::default() {
        seen.push(editor.text().to_string());
    }
    seen
}

#[test]
fn typing_joins_until_something_else_happens() {
    let mut note = editor("");
    type_in(&mut note, "ab中");
    note.move_caret(Motion::Left, false).unwrap();
    note.move_caret(Motion::Right, false).unwrap();
    type_in(&mut note, "cd\nef");
    note.paste("gh").unwrap();
    type_in(&mut note, "ij");
    assert_eq!(
        undo_all(&mut note),
        [
            "ab中cd\nefgh",
            "ab中cd\nef",
            "ab中cd\n",
            "ab中cd",
            "ab中",
            ""
        ]
    );
    assert_eq!(note.selection(), Selection::caret(0));
    for _ in 0..6 {
        note.redo().unwrap();
    }
    assert_eq!(note.text(), "ab中cd\nefghij");
    assert_eq!(note.selection(), Selection::caret(note.text().len()));
    assert_eq!(note.redo().unwrap(), Change::default());
}

#[test]
fn typing_over_a_selection_is_one_step_and_restores_it() {
    let mut note = editor("hello world");
    note.select(11, 6).unwrap();
    type_in(&mut note, "there");
    assert_eq!(note.text(), "hello there");
    note.undo().unwrap();
    assert_eq!(note.text(), "hello world");
    assert_eq!(
        note.selection(),
        Selection {
            anchor: 11,
            head: 6
        }
    );
    note.redo().unwrap();
    assert_eq!(note.selection(), Selection::caret(11));
}

#[test]
fn deletes_join_per_direction() {
    let mut note = editor("abcdefgh");
    note.select(4, 4).unwrap();
    for _ in 0..2 {
        note.delete(Direction::Backward).unwrap();
    }
    for _ in 0..2 {
        note.delete(Direction::Forward).unwrap();
    }
    note.delete(Direction::Backward).unwrap();
    assert_eq!(note.text(), "agh");
    assert_eq!(undo_all(&mut note), ["abgh", "abefgh", "abcdefgh"]);

    let mut note = editor("ab\ncd");
    note.move_caret(Motion::TextEnd, false).unwrap();
    for _ in 0..4 {
        note.delete(Direction::Backward).unwrap();
    }
    assert_eq!(undo_all(&mut note), ["ab", "ab\n", "ab\ncd"]);
}

#[test]
fn a_new_edit_drops_redo_and_nothing_does_not() {
    let mut note = editor("x");
    note.insert("a").unwrap();
    note.undo().unwrap();
    note.insert("").unwrap();
    note.delete(Direction::Backward).unwrap();
    note.redo().unwrap();
    assert_eq!(note.text(), "ax");
    note.undo().unwrap();
    note.insert("b").unwrap();
    assert_eq!(note.redo().unwrap(), Change::default());
}

#[test]
fn a_committed_composition_is_a_step_of_its_own() {
    let mut note = editor("");
    type_in(&mut note, "a");
    note.handle_ime(ImeEvent::Start).unwrap();
    note.handle_ime(ImeEvent::Commit("中".into())).unwrap();
    type_in(&mut note, "b");
    assert_eq!(undo_all(&mut note), ["a中", "a", ""]);
}

#[test]
fn the_oldest_steps_are_dropped_at_the_limit() {
    // Code is not parsed further, which keeps this quick in a debug build.
    let full = format!("```\n{}", "a".repeat(MAX_BYTES - 4));
    let other = format!("```\n{}", "b".repeat(MAX_BYTES - 4));
    let mut note = editor(&full);
    let steps = 12;
    for step in 0..steps {
        note.select_all().unwrap();
        note.insert(if step % 2 == 0 { &other } else { &full })
            .unwrap();
    }
    // Each step keeps the old and the new text.
    let kept = HISTORY_LIMIT / (2 * MAX_BYTES + 200);
    assert!(kept < steps);
    assert_eq!(undo_all(&mut note).len(), kept);
    for _ in 0..kept {
        note.redo().unwrap();
    }
    assert!(note.text() == full);
}

#[test]
fn writing_the_same_over_a_selection_keeps_redo() {
    let composed: fn(&mut Editor) = |editor| {
        editor.handle_ime(ImeEvent::Start).unwrap();
        editor.handle_ime(ImeEvent::Commit("甲".into())).unwrap();
    };
    let ways: [fn(&mut Editor); 3] = [
        |editor| {
            editor.insert("甲").unwrap();
        },
        |editor| {
            editor.paste("甲").unwrap();
        },
        composed,
    ];
    for way in ways {
        let mut editor = editor("甲 due:2026-12-31");
        editor.select("甲".len(), "甲".len()).unwrap();
        type_in(&mut editor, "乙");
        editor.undo().unwrap();
        editor.select(0, "甲".len()).unwrap();
        way(&mut editor);
        assert_eq!(editor.text(), "甲 due:2026-12-31");
        assert_eq!(editor.selection(), Selection::caret("甲".len()));
        editor.redo().unwrap();
        assert_eq!(editor.text(), "甲乙 due:2026-12-31");
    }
}

#[test]
fn an_edit_that_is_turned_down_keeps_redo() {
    let mut note = editor("甲");
    note.move_caret(Motion::TextEnd, false).unwrap();
    note.insert("乙").unwrap();
    note.undo().unwrap();
    let selection = note.selection();
    let turned_down = note.apply_if(0..0, "丙", |document| {
        assert_eq!(document.text(), "丙甲");
        false
    });
    assert_eq!(turned_down, Ok(None));
    assert_eq!(note.text(), "甲");
    assert_eq!(note.selection(), selection);
    note.redo().unwrap();
    assert_eq!(note.text(), "甲乙");
    // An accepted one is a step like any other.
    let change = note.apply_if(0..0, "丙", |_| true).unwrap();
    assert!(change.is_some());
    assert_eq!(note.text(), "丙甲乙");
    note.undo().unwrap();
    assert_eq!(note.text(), "甲乙");
}
