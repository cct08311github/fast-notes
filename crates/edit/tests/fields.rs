//! The fields at the end of a line, and the space before them, are protected.
//! One example for each rule of the editing section of the note syntax.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::check_state;
use fastnotes_edit::{Change, Direction, Editor, ImeEvent, Motion, Selection};

fn editor(text: &str) -> Editor {
    Editor::new(text.to_string()).unwrap()
}

/// The text with `§` at the caret, or at both ends of a selection.
fn marked(text: &str) -> Editor {
    let first = text.find('§').unwrap();
    let plain = text.replace('§', "");
    let last = text.rfind('§').unwrap();
    let last = if last > first {
        last - '§'.len_utf8()
    } else {
        first
    };
    let mut note = editor(&plain);
    note.select(first, last).unwrap();
    assert_eq!(note.selection().range(), first..last, "{text:?}");
    note
}

/// Runs `act`, checks the text and that undo and redo give back bytes and selection.
fn case(start: &str, act: impl FnOnce(&mut Editor), expected: &str) {
    let mut note = marked(start);
    let before = (note.text().to_string(), note.selection());
    act(&mut note);
    check_state(&note, false);
    assert_eq!(note.text(), expected, "from {start:?}");
    let after = (note.text().to_string(), note.selection());
    if after.0 == before.0 {
        return;
    }
    note.undo().unwrap();
    assert_eq!(
        (note.text().to_string(), note.selection()),
        before,
        "{start:?}"
    );
    note.redo().unwrap();
    assert_eq!(
        (note.text().to_string(), note.selection()),
        after,
        "{start:?}"
    );
}

fn typed(text: &'static str) -> impl FnOnce(&mut Editor) {
    move |note| {
        note.insert(text).unwrap();
    }
}

fn backspace(note: &mut Editor) {
    note.delete(Direction::Backward).unwrap();
}

fn forward(note: &mut Editor) {
    note.delete(Direction::Forward).unwrap();
}

fn keys(note: &mut Editor, text: &str) {
    for c in text.chars() {
        note.insert(&c.to_string()).unwrap();
    }
}

#[test]
fn the_fields_are_no_place_for_a_caret() {
    let mut note = editor("ab ^x\ncd ^y");
    note.select(5, 4).unwrap();
    assert_eq!(note.selection(), Selection { anchor: 2, head: 2 });
    note.move_caret(Motion::Right, false).unwrap();
    assert_eq!(note.selection(), Selection::caret(6));
    note.move_caret(Motion::Left, false).unwrap();
    assert_eq!(note.selection(), Selection::caret(2));
    note.move_caret(Motion::ParagraphStart, false).unwrap();
    note.move_caret(Motion::ParagraphEnd, false).unwrap();
    assert_eq!(note.selection(), Selection::caret(2));
    note.move_caret(Motion::TextEnd, false).unwrap();
    assert_eq!(note.selection(), Selection::caret(8));
    note.move_caret(Motion::Right, false).unwrap();
    assert_eq!(note.selection(), Selection::caret(8));
    note.select_all().unwrap();
    assert_eq!(note.selection().range(), 0..8);
    assert_eq!(note.position_at(0, 4), 2);
    assert_eq!(note.position_at(0, 99), 2);
    assert_eq!(note.position_at(1, 99), 8);
}

#[test]
fn text_at_the_content_end_goes_before_the_fields() {
    case("ab§ ^x", typed("c"), "abc ^x");
    case("§^a", typed("x"), "x ^a");
    case("- [ ] §^a", typed("x"), "- [ ] x ^a");
    case("a § due:tbd", typed("b"), "a b due:tbd");
    case("- [ ] a§ ^a", backspace, "- [ ] ^a");
    case("a§ ^a", backspace, "^a");
    case("a § ^a", backspace, "a ^a");
    case("§a ^a", forward, "^a");
    case("ab§ ^x", forward, "ab ^x");
    case("§^a", backspace, "^a");
    // A run of typing into an empty content is one step.
    let mut note = editor("^a");
    keys(&mut note, "xyz");
    assert_eq!(note.text(), "xyz ^a");
    note.undo().unwrap();
    assert_eq!(note.text(), "^a");
}

#[test]
fn a_break_leaves_the_fields_above_or_moves_the_whole_line() {
    case("a§b ^x", typed("\n"), "a ^x\nb");
    case("- [ ] a§ due:tbd", typed("\n"), "- [ ] a due:tbd\n");
    case("§ab ^x", typed("\n"), "\nab ^x");
    case("- [§ ] ab ^x", typed("\n"), "\n- [ ] ab ^x");
    case("- [ ] §ab ^x", typed("\n"), "\n- [ ] ab ^x");
    case("§^a", typed("\n"), "\n^a");
    let mut note = marked("- [ ] §ab ^x");
    note.insert("\n").unwrap();
    assert_eq!(note.selection(), Selection::caret(7));
    // Without fields a line splits as before.
    case("- [ ] §ab", typed("\n"), "- [ ] \nab");
}

#[test]
fn joined_lines_take_the_upper_fields_or_else_the_lower() {
    case("a ^u\n§b ^l", backspace, "ab ^u");
    case("a§ ^u\nb ^l", forward, "ab ^u");
    case("a\n§b ^l", backspace, "ab ^l");
    case("^u\n§b ^l", backspace, "b ^u");
    case("a§\n^l", forward, "a ^l");
    case("§\n^l", forward, "^l");
    case("# h\n§- [ ] t due:tbd ^l", backspace, "# h- [ ] t ^l");
    case(
        "- [ ] h\n§- [ ] t due:tbd ^l",
        backspace,
        "- [ ] h- [ ] t due:tbd ^l",
    );
    case("p\n§- [x] t done:2026-01-01", backspace, "p- [x] t");
    case("|a|\n§b ^l", backspace, "|a|b ^l");
    case("```\nc\n```\n§b ^l", backspace, "```\nc\n```b");
    case("```\nc\n§```\nb ^l", backspace, "```\nc```\nb ^l");
    case("a§b ^u\nc§d ^l", typed("x"), "axd ^u");
    case("a§b\nc§d ^l", typed("x"), "axd ^l");
    case("a§b ^u\nc§d ^l", typed("x\ny"), "ax ^u\nyd ^l");
}

#[test]
fn a_selection_from_a_line_start_or_to_a_content_end_deletes_those_lines() {
    case("§a ^u\nb§c ^l", backspace, "c ^l");
    case("a§b ^u\ncd§ ^l", backspace, "a ^u");
    case("a§b\ncd§ ^l", backspace, "a");
    case("§a ^u\nb§ ^l", backspace, "");
    case("§a ^u\nm ^m\nb§ ^l", typed("z"), "z");
    case("§a ^u\n§b ^l", backspace, "b ^l");
}

#[test]
fn a_selection_within_a_line_keeps_the_fields() {
    case("§abc§ ^x", backspace, "^x");
    case("§- [ ] abc§ due:tbd ^x", backspace, "due:tbd ^x");
    case("- [ ] §abc§ due:tbd ^x", typed("z"), "- [ ] z due:tbd ^x");
}

#[test]
fn only_apply_changes_fields_and_it_can_be_undone() {
    let mut note = editor("- [ ] a ^x");
    note.select(7, 7).unwrap();
    note.apply(8..8, "due:2027-01-05 ").unwrap();
    assert_eq!(note.text(), "- [ ] a due:2027-01-05 ^x");
    assert_eq!(note.selection(), Selection::caret(7));
    note.undo().unwrap();
    assert_eq!(note.text(), "- [ ] a ^x");
    note.redo().unwrap();
    assert!(note.apply(1..99, "").is_err());
    let mut note = editor("中");
    assert!(note.apply(1..1, "x").is_err());
    note.apply(3..3, " ^a").unwrap();
    assert_eq!(note.text(), "中 ^a");
}

#[test]
fn a_typed_field_keeps_the_caret_while_typing_goes_on() {
    let mut note = marked("- [ ] x§ ^a");
    keys(&mut note, " due:2027-01");
    assert_eq!(note.selection(), Selection::caret(19));
    keys(&mut note, "-05");
    assert_eq!(note.text(), "- [ ] x due:2027-01-05 ^a");
    assert_eq!(note.selection(), Selection::caret(22));
    check_state_in_field(&note);
    note.move_caret(Motion::Left, false).unwrap();
    assert_eq!(note.selection(), Selection::caret(6));
    note.undo().unwrap();
    assert_eq!(note.text(), "- [ ] x ^a");

    let mut note = editor("");
    keys(&mut note, "t ^k3");
    assert_eq!(note.text(), "t ^k3");
    assert_eq!(note.selection(), Selection::caret(5));
    // Any other action brings the caret back first.
    note.paste("z").unwrap();
    assert_eq!(note.text(), "tz ^k3");
    let mut note = editor("");
    keys(&mut note, "ab ^k");
    forward(&mut note);
    assert!(note.text().ends_with(" ^k"), "{:?}", note.text());
    // An input method or a paste never leaves the caret in a field.
    let mut note = editor("t ");
    note.select(2, 2).unwrap();
    note.handle_ime(ImeEvent::Start).unwrap();
    note.handle_ime(ImeEvent::Commit("^k".into())).unwrap();
    assert_eq!((note.text(), note.selection().head), ("t ^k", 1));
    let mut note = editor("t ");
    note.select(2, 2).unwrap();
    note.handle_ime(ImeEvent::Commit("^k".into())).unwrap();
    assert_eq!((note.text(), note.selection().head), ("t ^k", 1));
    // After undo and redo the sequence is over.
    let mut note = editor("");
    keys(&mut note, "t ^k");
    note.undo().unwrap();
    note.redo().unwrap();
    assert_eq!(note.selection(), Selection::caret(4));
    note.insert("3").unwrap();
    assert_eq!(note.text(), "t3 ^k");
}

/// The caret may be behind a field while typing; everything else must hold.
fn check_state_in_field(note: &Editor) {
    let mut copy = note.clone();
    copy.move_caret(Motion::ParagraphEnd, false).unwrap();
    check_state(&copy, false);
}

#[test]
fn a_code_fence_changes_no_byte() {
    case("§\na ^x", typed("```"), "```\na ^x");
    case("§x ^a", typed("```"), "```x ^a");
}

#[test]
fn an_input_method_over_lines_keeps_and_restores_the_fields() {
    let mut note = marked("a§b ^u\nc§d ^l");
    let before = (note.text().to_string(), note.selection());
    note.handle_ime(ImeEvent::Start).unwrap();
    assert_eq!(note.text(), "ad ^u");
    note.handle_ime(ImeEvent::Cancel).unwrap();
    assert_eq!((note.text().to_string(), note.selection()), before);
    assert_eq!(note.undo().unwrap(), Change::default());
    note.handle_ime(ImeEvent::Start).unwrap();
    note.handle_ime(ImeEvent::Commit("中".into())).unwrap();
    assert_eq!(note.text(), "a中d ^u");
    note.undo().unwrap();
    assert_eq!((note.text().to_string(), note.selection()), before);
}

#[test]
fn a_paste_beside_fields_is_taken() {
    let paste = |text: &'static str| {
        move |note: &mut Editor| {
            note.paste(text).unwrap();
        }
    };
    case("a§ ^x", paste("**b**"), "a\\*\\*b\\*\\* ^x");
    case("§^x", paste("b"), "b ^x");
    case(
        "- [ ] a§ due:tbd ^x",
        paste(" due:tbd"),
        "- [ ] a due\\:tbd due:tbd ^x",
    );
    case("a§b ^x", paste("1\n2"), "a1 ^x\n2b");
    case("§ab ^x", paste("1\n2"), "1\n2ab ^x");
    case("§ab ^x", paste("\n"), "\nab ^x");
    case("a§b ^u\nc§d ^l", paste("1\n2"), "a1 ^u\n2d ^l");
}

#[test]
fn backspace_behind_a_typed_field_corrects_it_and_the_run_goes_on() {
    let mut note = marked("- [ ] a§ ^b");
    keys(&mut note, " due:2027-01-05");
    backspace(&mut note);
    assert_eq!(note.text(), "- [ ] a due:2027-01-0 ^b");
    keys(&mut note, "6");
    assert_eq!(note.text(), "- [ ] a due:2027-01-06 ^b");
    assert_eq!(note.selection().head, "- [ ] a due:2027-01-06".len());
    // Deleting on through the typed text never leaves the run.
    (0..3).for_each(|_| backspace(&mut note));
    assert_eq!(note.selection().head, "- [ ] a due:2027-01".len());
    keys(&mut note, "-07");
    assert_eq!(note.text(), "- [ ] a due:2027-01-07 ^b");
    check_state_in_field(&note);
    note.undo().unwrap();
    assert_eq!(note.text(), "- [ ] a ^b");
    note.redo().unwrap();
    assert_eq!(note.text(), "- [ ] a due:2027-01-07 ^b");
}

#[test]
fn backspace_never_reaches_into_fields_from_before_the_run() {
    let mut note = marked("- [ ] a§ due:2027-01-05 ^b");
    keys(&mut note, "x");
    backspace(&mut note);
    backspace(&mut note);
    assert_eq!(note.text(), "- [ ] due:2027-01-05 ^b");
}

#[test]
fn a_run_that_is_taken_back_entirely_leaves_no_step() {
    let mut note = marked("a§ ^b");
    keys(&mut note, "xy");
    backspace(&mut note);
    backspace(&mut note);
    assert_eq!(note.text(), "a ^b");
    assert!(note.undo().unwrap() == Change::default());
}

#[test]
fn a_selection_ending_before_any_of_an_empty_last_line_keeps_its_fields() {
    case("§one\n§^b", backspace, "^b");
    case("x§one\n§^b", backspace, "x ^b");
}
