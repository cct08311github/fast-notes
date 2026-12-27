//! Sequences as input methods send them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{check_state, Screen, ID};
use fastnotes_core::syntax::{SyntaxError, MAX_BYTES};
use fastnotes_edit::{
    Change, Direction, Editor, EditorError, ImeEvent, Motion, RunKind, Segment, SegmentStyle,
    Selection,
};

use SegmentStyle::{Converted, Input, Target};

fn editor(text: &str) -> Editor {
    Editor::new(text.to_string()).unwrap()
}

fn update(text: &str, parts: &[(usize, usize, SegmentStyle)], cursor: usize) -> ImeEvent {
    ImeEvent::Update {
        text: text.into(),
        segments: parts
            .iter()
            .map(|&(start, end, style)| Segment {
                range: start..end,
                style,
            })
            .collect(),
        cursor,
    }
}

fn commit(text: &str) -> ImeEvent {
    ImeEvent::Commit(text.into())
}

/// The shown caret paragraph with `|` at the caret and the preedit in braces.
fn view(editor: &Editor) -> String {
    let (index, caret) = editor.caret();
    let paragraph = editor.paragraph(index).unwrap();
    let preedit: Vec<_> = paragraph
        .runs
        .iter()
        .filter_map(|run| match run.kind {
            RunKind::Preedit(Input) => Some((run.range.clone(), "{")),
            RunKind::Preedit(Converted) => Some((run.range.clone(), "{c:")),
            RunKind::Preedit(Target) => Some((run.range.clone(), "{t:")),
            _ => None,
        })
        .collect();
    let mut out = String::new();
    for at in 0..=paragraph.text.len() {
        if !paragraph.text.is_char_boundary(at) {
            continue;
        }
        let ends = preedit.iter().any(|p| p.0.end == at);
        let starts = preedit.iter().find(|p| p.0.start == at);
        // At the end of the preedit text the caret shows inside its brace.
        let inside = ends && starts.is_none();
        if caret == at && inside {
            out.push('|');
        }
        if ends {
            out.push('}');
        }
        if let Some((_, open)) = starts {
            out.push_str(open);
        }
        if caret == at && !inside {
            out.push('|');
        }
        out.extend(paragraph.text[at..].chars().next());
    }
    out
}

/// Sends each event and compares what is shown; a screen follows the changes.
fn script(editor: &mut Editor, events: &[(ImeEvent, &str)]) {
    let mut screen = Screen::new(editor);
    for (event, expected) in events {
        let change = editor.handle_ime(event.clone()).unwrap();
        screen.apply(change, editor);
        assert_eq!(view(editor), *expected, "after {event:?}");
        assert_eq!(screen.0, common::layout(editor), "after {event:?}");
        check_state(editor, true);
    }
}

#[test]
fn zhuyin() {
    let mut note = editor("前後");
    note.select(3, 3).unwrap();
    script(
        &mut note,
        &[
            (ImeEvent::Start, "前|後"),
            (update("ㄓ", &[(0, 3, Input)], 3), "前{ㄓ|}後"),
            (update("ㄓㄨ", &[(0, 6, Input)], 6), "前{ㄓㄨ|}後"),
            (update("中", &[(0, 3, Converted)], 3), "前{c:中|}後"),
            (
                update("中ㄨㄣˊ", &[(0, 3, Converted), (3, 11, Input)], 11),
                "前{c:中}{ㄨㄣˊ|}後",
            ),
            (
                update("中文", &[(0, 3, Target), (3, 6, Converted)], 0),
                "前{t:|中}{c:文}後",
            ),
            (commit("中文"), "前中文|後"),
        ],
    );
    assert_eq!(note.text(), "前中文後");
    note.undo().unwrap();
    assert_eq!(note.text(), "前後");
}

#[test]
fn pinyin_commits_a_phrase_and_goes_on_without_a_start() {
    let mut note = editor("");
    script(
        &mut note,
        &[
            (ImeEvent::Start, "|"),
            (update("zhong'wen", &[(0, 9, Input)], 9), "{zhong'wen|}"),
            (commit("中"), "中|"),
            (update("wen", &[(0, 3, Input)], 3), "中{wen|}"),
            (commit("文"), "中文|"),
            (update("ni", &[], 2), "中文{ni|}"),
            (commit("你"), "中文你|"),
        ],
    );
    assert_eq!(note.text(), "中文你");
}

#[test]
fn commit_without_a_start_types() {
    let mut note = editor("ab");
    note.select(0, 1).unwrap();
    script(&mut note, &[(commit("中"), "中|b")]);
    note.undo().unwrap();
    assert_eq!(note.text(), "ab");
    note.select(0, 1).unwrap();
    // Nothing to commit and nothing composed: the selection stays.
    assert_eq!(note.handle_ime(commit("")).unwrap(), Change::default());
    assert_eq!(
        note.handle_ime(ImeEvent::Cancel).unwrap(),
        Change::default()
    );
    assert_eq!(note.selected_text(), "a");
}

#[test]
fn cancel_and_empty_commit_bring_the_selection_back() {
    for end in [ImeEvent::Cancel, commit("")] {
        let mut note = editor("one\ntwo\nthree");
        note.insert("0").unwrap();
        note.undo().unwrap();
        note.select(10, 2).unwrap();
        let before = note.selection();
        script(
            &mut note,
            &[
                (ImeEvent::Start, "on|ree"),
                (update("x", &[], 1), "on{x|}ree"),
                (update("", &[], 0), "on|ree"),
            ],
        );
        assert_eq!(note.text(), "onree");
        let mut screen = Screen::new(&note);
        screen.apply(note.handle_ime(end).unwrap(), &note);
        assert_eq!(screen.0, common::layout(&note));
        assert_eq!(note.text(), "one\ntwo\nthree");
        assert_eq!(note.selection(), before);
        // Redo is still there and undo has not grown.
        assert_eq!(note.undo().unwrap(), Change::default());
        note.redo().unwrap();
        assert_eq!(note.text(), "0one\ntwo\nthree");
    }
}

#[test]
fn undo_after_commit_gives_the_former_selection() {
    let mut note = editor("abc\ndef");
    note.select(1, 6).unwrap();
    script(
        &mut note,
        &[
            (ImeEvent::Start, "a|f"),
            (update("zz", &[], 2), "a{zz|}f"),
            // A second start keeps the composition.
            (ImeEvent::Start, "a{zz|}f"),
            (commit("Z"), "aZ|f"),
        ],
    );
    note.undo().unwrap();
    assert_eq!(note.text(), "abc\ndef");
    assert_eq!(note.selection(), Selection { anchor: 1, head: 6 });
    note.redo().unwrap();
    assert_eq!(note.text(), "aZf");
}

#[test]
fn bad_offsets_and_line_breaks_in_the_preedit() {
    let mut note = editor("x\ny");
    note.move_caret(Motion::TextEnd, false).unwrap();
    script(
        &mut note,
        &[
            (update("中\n文", &[(1, 2, Target)], 2), "y{|中 文}"),
            (
                update("中文", &[(5, 99, Target), (4, 1, Input)], 99),
                "y{中}{t:文|}",
            ),
            (
                update("abcd", &[(2, 4, Target), (0, 3, Converted)], 1),
                "y{c:a|bc}{t:d}",
            ),
        ],
    );
    assert_eq!(note.paragraph_count(), 2);
}

#[test]
fn preedit_splits_a_run_and_keeps_its_style() {
    let mut note = editor("**abcd**");
    note.select(4, 4).unwrap();
    script(&mut note, &[(update("中", &[], 3), "**ab{中|}cd**")]);
    let paragraph = note.paragraph(0).unwrap();
    let bold: Vec<bool> = paragraph.runs.iter().map(|r| r.style.bold).collect();
    // The delimiters themselves are not bold; the preedit takes the style around it.
    assert_eq!(bold, [false, true, true, true, false]);
    assert_eq!(note.position_at(0, 2), 2);
    assert_eq!(note.position_at(0, 5), 4);
    assert_eq!(note.position_at(0, 8), 5);
}

#[test]
fn an_attachment_label_after_the_preedit_still_points_at_its_text() {
    let mut note = editor(&format!("x [pic](a:{ID})"));
    note.select(1, 1).unwrap();
    note.handle_ime(update("中文", &[], 0)).unwrap();
    let paragraph = note.paragraph(0).unwrap();
    let label = paragraph.runs.iter().find_map(|run| match &run.kind {
        RunKind::Inline(fastnotes_core::syntax::InlineKind::Attachment { label, .. }) => {
            Some(label.start as usize..label.end as usize)
        }
        _ => None,
    });
    assert_eq!(&paragraph.text[label.unwrap()], "pic");
}

#[test]
fn everything_else_waits_for_the_composition() {
    let mut note = editor("abc");
    note.insert("x").unwrap();
    note.handle_ime(ImeEvent::Start).unwrap();
    let text = note.text().to_string();
    let composing = Err(EditorError::Composing);
    assert_eq!(note.insert("a"), composing);
    assert_eq!(note.paste("a"), composing);
    assert_eq!(note.delete(Direction::Backward), composing);
    assert_eq!(note.undo(), composing);
    assert_eq!(note.redo(), composing);
    assert_eq!(
        note.move_caret(Motion::Left, false),
        Err(EditorError::Composing)
    );
    assert_eq!(note.select(0, 0), Err(EditorError::Composing));
    assert_eq!(note.select_all(), Err(EditorError::Composing));
    assert_eq!(note.text(), text);
    note.handle_ime(ImeEvent::Cancel).unwrap();
    note.undo().unwrap();
    assert_eq!(note.text(), "abc");
}

#[test]
fn a_commit_over_the_limit_ends_the_composition_and_restores() {
    let mut note = editor(&"a".repeat(MAX_BYTES));
    note.select(0, 1).unwrap();
    let mut screen = Screen::new(&note);
    screen.apply(note.handle_ime(ImeEvent::Start).unwrap(), &note);
    let Err(EditorError::CommitRefused { cause, change }) = note.handle_ime(commit("中")) else {
        panic!("not refused");
    };
    screen.apply(change, &note);
    assert_eq!(cause, SyntaxError::TooLong);
    assert_eq!(screen.0, common::layout(&note));
    assert_eq!(note.text().len(), MAX_BYTES);
    assert_eq!(note.selection(), Selection { anchor: 0, head: 1 });
    assert_eq!(note.undo().unwrap(), Change::default());
    note.insert("b").unwrap();
}

#[test]
fn a_long_preedit_is_cut_at_a_character() {
    let mut note = Editor::new(String::new()).unwrap();
    let text = "中".repeat(2000);
    note.handle_ime(ImeEvent::Update {
        segments: vec![Segment {
            range: 0..text.len(),
            style: SegmentStyle::Target,
        }],
        cursor: text.len(),
        text,
    })
    .unwrap();
    let shown = note.paragraph(0).unwrap();
    // 4096 bytes hold 1365 of these characters.
    assert_eq!(shown.text.len(), 4095);
    assert_eq!(shown.runs.last().unwrap().range.end, 4095);
    assert_eq!(note.caret(), (0, 4095));
}

#[test]
fn carriage_returns_in_the_preedit_show_as_spaces() {
    let mut note = editor("y");
    note.move_caret(Motion::TextEnd, false).unwrap();
    script(&mut note, &[(update("中\r文", &[], 7), "y{中 文|}")]);
}
