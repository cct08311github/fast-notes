//! Pasted text never becomes a mark, a field or an attachment.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{check_state, fragments, ID};
use fastnotes_core::syntax::{Document, InlineKind, LineKind};
use fastnotes_edit::{Editor, EditorError, Selection};

fn editor(text: &str, at: usize) -> Editor {
    let mut editor = Editor::new(text.to_string()).unwrap();
    editor.select(at, at).unwrap();
    editor
}

/// Marks and fields outside `skip`, counted over the whole text.
fn marks(document: &Document, skip: std::ops::Range<usize>) -> usize {
    let mut count = 0;
    for line in document.lines() {
        for inline in &line.inlines {
            let start = line.start + inline.range.start as usize;
            let end = line.start + inline.range.end as usize;
            let mark = matches!(
                inline.kind,
                InlineKind::Note { .. }
                    | InlineKind::Tag(_)
                    | InlineKind::Person(_)
                    | InlineKind::Attachment { .. }
            );
            count += usize::from(mark && !(start < skip.end && skip.start < end));
        }
        let fields = line.fields;
        count += usize::from(fields.due.is_some())
            + usize::from(fields.replaces.is_some())
            + usize::from(fields.anchor.is_some());
    }
    count
}

fn base(rng: &mut common::Rng) -> String {
    let lines = [
        "| a | b |",
        "- [ ] send it",
        "- [ ] pay due:2026-12-31",
        "- [!decision] keep ^a1",
        "```",
        "````js",
        "code",
        "# head",
        "> quote",
        "plain **bold** `c`",
        "#[t:I] and [a](a:I)",
        "[t:I]",
        "[n:I]",
        ":2026-12-31",
        "x due",
        "",
    ];
    let mut out: Vec<String> = Vec::new();
    for _ in 0..rng.below(8) + 1 {
        out.push(rng.pick(&lines).replace('I', ID));
    }
    out.join("\n") + &fragments(rng, 3)
}

#[test]
fn random_pastes_add_no_mark_and_undo_restores() {
    let (mut done, mut refused) = (0, 0);
    common::rounds(6000, |rng| {
        let Ok(mut note) = Editor::new(base(rng)) else {
            return;
        };
        let length = note.text().len() + 1;
        let a = rng.below(length);
        let b = if rng.below(3) == 0 {
            rng.below(length)
        } else {
            a
        };
        note.select(a, b).unwrap();
        let before = note.clone();
        let text = note.text().to_string();
        let new = fragments(rng, 6);
        if new.is_empty() {
            return;
        }
        match note.paste(&new) {
            Ok(_) => {
                done += 1;
                check_state(&note, false);
                let had = marks(before.document(), before.selection().range());
                let has = marks(note.document(), 0..0);
                assert!(has <= had, "{text:?} became {:?}", note.text());
                note.undo().unwrap();
            }
            Err(error) => {
                refused += 1;
                assert!(
                    !matches!(error, EditorError::Composing | EditorError::BadRange),
                    "{error}"
                );
                assert_eq!(note.undo().unwrap(), Default::default());
            }
        }
        assert_eq!(note.text(), text);
        assert_eq!(note.selection(), before.selection());
    });
    println!("{done} done, {refused} refused");
    assert!(done > refused, "{done} done, {refused} refused");
}

/// Pastes at `at` and returns the text, or the refusal.
fn pasted(text: &str, at: usize, new: &str) -> Result<String, EditorError> {
    let mut note = editor(text, at);
    note.paste(new)?;
    check_state(&note, false);
    Ok(note.text().to_string())
}

#[test]
fn foreign_text_is_escaped_outside_code() {
    assert_eq!(pasted("a ", 2, "**x**").unwrap(), "a \\*\\*x\\*\\*");
    assert_eq!(pasted("x due", 5, ":1").unwrap(), "x due\\:1");
    assert_eq!(pasted("", 0, "a\r\n- b").unwrap(), "a\n\\- b");
}

#[test]
fn text_after_the_insertion_cannot_be_completed_into_a_mark() {
    let refused = Err(EditorError::WouldCreateMark);
    let tag = format!("[t:{ID}]");
    assert_eq!(pasted(&format!("a {tag}"), 2, "#"), refused);
    assert_eq!(
        pasted(":2026-12-31", 0, "- [ ] x due"),
        Ok("\\- \\[ \\] x due:2026-12-31".into())
    );
    assert_eq!(pasted("- [ ] x :2026-12-31", 8, "due"), refused);
}

#[test]
fn code_is_pasted_as_it_is_and_stays_code() {
    let block = "```\nab\n```\n**after**";
    assert_eq!(
        pasted(block, 5, "**[x]**\n# y").unwrap(),
        "```\na**[x]**\n# yb\n```\n**after**"
    );
    // A shorter fence inside a longer one is only code.
    assert_eq!(pasted("````\n\n````", 5, "```").unwrap(), "````\n```\n````");
    let broken = Err(EditorError::WouldBreakCode);
    let mark = format!("```\n[[n:{ID}]]");
    // A fence in the pasted text would end the block.
    assert_eq!(pasted(block, 4, "```\n"), broken);
    assert_eq!(pasted(block, 4, &mark), broken);
    assert_eq!(pasted("```\n", 4, &mark), broken);
    assert_eq!(pasted("```\n", 4, "```"), broken);
}

#[test]
fn on_and_beside_fences() {
    let block = "```\nab\n```\n**after**";
    let broken = Err(EditorError::WouldBreakCode);
    // The language of an opening fence, and code right after it.
    assert_eq!(
        pasted(block, 3, "rust").unwrap(),
        "```rust\nab\n```\n**after**"
    );
    assert_eq!(
        pasted(block, 3, "\n*x*").unwrap(),
        "```\n*x*\nab\n```\n**after**"
    );
    assert_eq!(
        pasted(block, 4, "*x*\n").unwrap(),
        "```\n*x*\nab\n```\n**after**"
    );
    // Before an opening fence: ordinary text, on lines of its own.
    assert_eq!(
        pasted(block, 0, "*x*\n").unwrap(),
        "\\*x\\*\n```\nab\n```\n**after**"
    );
    assert_eq!(pasted(block, 0, "x"), broken);
    // Before a closing fence is still inside the block.
    assert_eq!(
        pasted(block, 7, "*x*\n").unwrap(),
        "```\nab\n*x*\n```\n**after**"
    );
    assert_eq!(pasted(block, 7, "x"), broken);
    // After a closing fence.
    assert_eq!(pasted(block, 10, "x"), broken);
    assert_eq!(pasted(block, 10, "\nx"), broken);
    assert_eq!(
        pasted(block, 11, "*x*\n").unwrap(),
        "```\nab\n```\n\\*x\\*\n**after**"
    );
}

#[test]
fn replacing_a_fence_alone_is_refused_but_a_whole_block_is_not() {
    let mut note = editor("a\n```\nb\n```\n**c**", 0);
    note.select(8, 11).unwrap();
    assert_eq!(note.paste("x"), Err(EditorError::WouldBreakCode));
    note.select(2, 11).unwrap();
    note.paste("x").unwrap();
    assert_eq!(note.text(), "a\nx\n**c**");
    note.select_all().unwrap();
    note.paste("*y*").unwrap();
    assert_eq!(note.text(), "\\*y\\*");
    assert_eq!(note.selection(), Selection::caret(5));
    assert_eq!(note.document().lines()[0].kind, LineKind::Paragraph);
}

#[test]
fn a_code_span_takes_text_as_it_is_and_stays_whole() {
    let broken = Err(EditorError::WouldBreakCode);
    assert_eq!(pasted("`ab` c", 2, "C:\\x*y").unwrap(), "`aC:\\x*yb` c");
    // A shorter run is only text inside a longer span.
    assert_eq!(pasted("``a b``", 3, "`").unwrap(), "``a` b``");
    // A backtick or a line break would end the span.
    assert_eq!(pasted("`ab` c", 2, "`"), broken);
    assert_eq!(pasted("`ab` c", 2, "x\ny"), broken);
    // A lone backtick on the left must not be closed by pasted text.
    assert_eq!(pasted("`a", 2, "`b"), broken);
    // Outside the span the text is escaped as usual.
    assert_eq!(pasted("`ab`", 4, "*").unwrap(), "`ab`\\*");
}
