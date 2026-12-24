//! At a limit of a note nothing changes.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use fastnotes_core::syntax::{SyntaxError, MAX_BYTES, MAX_LINES};
use fastnotes_edit::{Change, Direction, Editor, EditorError, ImeEvent, Motion};

fn refuse(editor: &mut Editor, error: SyntaxError, work: impl Fn(&mut Editor) -> EditorError) {
    let text = editor.text().to_string();
    let selection = editor.selection();
    assert_eq!(work(editor), EditorError::Syntax(error));
    assert!(editor.text() == text);
    assert_eq!(editor.selection(), selection);
    assert_eq!(editor.undo().unwrap(), Change::default());
}

#[test]
fn bytes() {
    let mut note = Editor::new("a".repeat(MAX_BYTES)).unwrap();
    refuse(&mut note, SyntaxError::TooLong, |e| {
        e.insert("b").unwrap_err()
    });
    refuse(&mut note, SyntaxError::TooLong, |e| {
        e.paste("b").unwrap_err()
    });
    assert!(Editor::new("a".repeat(MAX_BYTES + 1)).is_err());
}

#[test]
fn lines() {
    let mut note = Editor::new("\n".repeat(MAX_LINES - 1)).unwrap();
    refuse(&mut note, SyntaxError::TooManyLines, |e| {
        e.insert("\n").unwrap_err()
    });
    refuse(&mut note, SyntaxError::TooManyLines, |e| {
        e.paste("x\r\ny").unwrap_err()
    });
    note.insert("x").unwrap();
    assert_eq!(note.paragraph_count(), MAX_LINES);
}

#[test]
fn list_depth_also_when_deleting_reveals_it() {
    let deep = " ".repeat(80) + "- a";
    let mut note = Editor::new("x".to_string()).unwrap();
    let error = SyntaxError::ListTooDeep { line: 0 };
    refuse(&mut note, error, |e| e.insert(&deep).unwrap_err());

    let hidden = format!("```\n{deep}\n```");
    let mut note = Editor::new(hidden).unwrap();
    note.move_caret(Motion::ParagraphEnd, false).unwrap();
    let error = SyntaxError::ListTooDeep { line: 1 };
    refuse(&mut note, error.clone(), |e| {
        e.delete(Direction::Backward).unwrap_err()
    });
    // Starting a composition over the fence would reveal it too.
    note.select(0, 3).unwrap();
    refuse(&mut note, error, |e| {
        e.handle_ime(ImeEvent::Start).unwrap_err()
    });
    note.move_caret(Motion::Left, false).unwrap();
    note.handle_ime(ImeEvent::Start).unwrap();
}

#[test]
fn text_too_long_to_fit_is_refused_as_before() {
    let huge = "a".repeat(2 * MAX_BYTES + 1);
    let mut note = Editor::new("x".to_string()).unwrap();
    refuse(&mut note, SyntaxError::TooLong, |e| {
        e.insert(&huge).unwrap_err()
    });
    refuse(&mut note, SyntaxError::TooLong, |e| {
        e.paste(&huge).unwrap_err()
    });
    note.handle_ime(ImeEvent::Start).unwrap();
    let error = note.handle_ime(ImeEvent::Commit(huge)).unwrap_err();
    assert!(matches!(
        error,
        EditorError::CommitRefused {
            cause: SyntaxError::TooLong,
            ..
        }
    ));
    assert_eq!(note.text(), "x");
}
