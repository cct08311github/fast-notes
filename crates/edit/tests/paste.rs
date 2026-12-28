//! Pasted text never becomes a mark, a field or an attachment.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::ops::Range;

use common::{check_state, fragments, ID};
use fastnotes_core::syntax::{Document, InlineKind, Line, LineKind};
use fastnotes_edit::{Editor, EditorError, Selection};

fn editor(text: &str, at: usize) -> Editor {
    let mut editor = Editor::new(text.to_string()).unwrap();
    editor.select(at, at).unwrap();
    editor
}

/// Marks and fields outside `skip`, counted over the whole text.
fn marks(document: &Document, skip: Range<usize>) -> usize {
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
        count += line.fields().written().len();
    }
    count
}

/// Signs that format text or draw a rule; fence lines are told apart elsewhere.
fn delimiters(document: &Document) -> usize {
    let lines = document.lines().iter();
    lines
        .filter(|line| line.kind != LineKind::Fence)
        .flat_map(|line| &line.inlines)
        .filter(|inline| inline.kind == InlineKind::Delimiter)
        .count()
}

/// For every byte of the text: is it on a fence line, is it code.
fn code_bytes(document: &Document) -> Vec<(bool, bool)> {
    let mut bytes = vec![(false, false); document.text().len()];
    for line in document.lines() {
        bytes[line.range()].fill((line.kind == LineKind::Fence, false));
        for inline in line.inlines.iter().filter(|i| i.kind == InlineKind::Code) {
            let range = inline.range.start as usize..inline.range.end as usize;
            for byte in &mut bytes[line.start..][range] {
                byte.1 = true;
            }
        }
    }
    bytes
}

/// The code spans of the lines that are not inside a code block.
fn spans(document: &Document) -> Vec<Range<usize>> {
    let lines = document.lines().iter();
    lines
        .filter(|line| line.kind != LineKind::Code)
        .flat_map(|line| {
            let code = line.inlines.iter().filter(|i| i.kind == InlineKind::Code);
            code.map(|i| line.start + i.range.start as usize..line.start + i.range.end as usize)
        })
        .collect()
}

/// What `inserted` shows: its bytes without the backslashes of escapes.
fn shown_text(document: &Document, inserted: Range<usize>) -> String {
    let mut hidden = Vec::new();
    for line in document.lines() {
        for inline in line.inlines.iter().filter(|i| i.kind == InlineKind::Escape) {
            let start = line.start + inline.range.start as usize;
            // An escape begun left of the insertion shows what was there.
            hidden.push(start);
            if start < inserted.start {
                hidden.push(start + 1);
            }
        }
    }
    let bytes = document.text().bytes().enumerate();
    let shown = bytes
        .filter(|(at, _)| inserted.contains(at) && !hidden.contains(at))
        .map(|(_, byte)| byte)
        .collect();
    String::from_utf8(shown).unwrap()
}

/// What an accepted paste of `new` over `range` has to keep, told without
/// looking at how the editor decides.
fn check_paste(before: &Document, after: &Document, range: Range<usize>, new: &str) {
    let (old, text) = (before.text(), after.text());
    let inserted = range.start..text.len() - (old.len() - range.end);
    let new = new.replace("\r\n", "\n").replace('\r', "\n");
    let shift = |at: usize| at - range.end + inserted.end;
    let context = format!("{old:?} {range:?} {new:?} became {text:?}");

    // Code stays code and nothing else becomes code.
    let (mut was, is) = (code_bytes(before), code_bytes(after));
    let number = before.lines().iter().rposition(|l| l.start <= range.start);
    let number = number.unwrap();
    let line = &before.lines()[number];
    let on_fence = line.kind == LineKind::Fence && range.start > line.start;
    // Lines pasted into a language name leave the rest of it in the block.
    if on_fence && new.contains('\n') {
        for at in range.end..line.range().end {
            if is[shift(at)] == (false, true) {
                was[at] = (false, true);
            }
        }
    }
    assert_eq!(was[..range.start], is[..range.start], "{context}");
    assert_eq!(was[range.end..], is[inserted.end..], "{context}");
    for line in before.lines().iter().filter(|line| line.start > range.end) {
        let moved = after.lines().iter().find(|l| l.start == shift(line.start));
        assert_eq!(moved.map(|l| l.kind), Some(line.kind), "{context}");
    }

    let expected: Vec<Range<usize>> = spans(before)
        .into_iter()
        .filter_map(|span| {
            if span.end <= range.start {
                Some(span)
            } else if span.start >= range.end {
                Some(shift(span.start)..shift(span.end))
            } else if span.start < range.start && range.end < span.end {
                Some(span.start..shift(span.end))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(spans(after), expected, "{context}");

    let into_code = number > 0 && before.lines()[number - 1].open_fence() > 0
        || on_fence
        || spans(before)
            .iter()
            .any(|s| s.start < range.start && range.start < s.end);
    for at in inserted.clone().filter(|&at| text.as_bytes()[at] != b'\n') {
        assert_eq!(is[at].0 || is[at].1, into_code, "byte {at}: {context}");
    }
    assert_eq!(shown_text(after, inserted), new, "{context}");
}

fn touches_fields(document: &Document, range: &Range<usize>) -> bool {
    let touched = |line: &&Line| line.start <= range.end && range.start <= line.range().end;
    let mut lines = document.lines().iter().filter(touched);
    lines.any(|line| !line.fields().is_empty())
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
        "- [ ] t @[n:I] rep:weekly by:[n:I]",
        "- [!log] x to:\"a b\" pct:5",
        "- [!milestone] m on:2026-12-31",
        ":2026-12-31",
        "x due",
        "```a`b",
        "```[x] `",
        "ab```",
        "``**a**``",
        "`a ``",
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
        let range = note.selection().range();
        let text = note.text().to_string();
        let new = fragments(rng, 6);
        if new.is_empty() {
            return;
        }
        match note.paste(&new) {
            Ok(_) => {
                done += 1;
                check_state(&note, false);
                // Fields are written again behind their line, which moves
                // positions; the field tests in random.rs cover those lines.
                if !touches_fields(before.document(), &range) {
                    check_paste(before.document(), note.document(), range.clone(), &new);
                }
                let had = marks(before.document(), before.selection().range());
                let has = marks(note.document(), 0..0);
                assert!(has <= had, "{text:?} became {:?}", note.text());
                let (had, has) = (delimiters(before.document()), delimiters(note.document()));
                assert!(has <= had, "{text:?} became {:?}", note.text());
                // Writing what was there already is no step: nothing to undo,
                // and the selection stays collapsed.
                if note.text() == text {
                    assert_eq!(note.selection(), Selection::caret(range.end));
                    assert_eq!(note.undo().unwrap(), Default::default());
                    return;
                }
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
fn pasting_what_is_selected_is_no_step() {
    let mut note = editor("abc def", 0);
    note.select(7, 4).unwrap();
    note.paste("def").unwrap();
    assert_eq!(note.text(), "abc def");
    assert_eq!(note.selection(), Selection::caret(7));
    assert_eq!(note.undo().unwrap(), Default::default());
    assert_eq!(note.selection(), Selection::caret(7));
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

/// Pastes over `from..to` and returns the text; a refusal changes nothing.
fn pasted_over(text: &str, from: usize, to: usize, new: &str) -> Result<String, EditorError> {
    let mut note = editor(text, 0);
    note.select(from, to).unwrap();
    let before = note.selection();
    let result = note.paste(new);
    check_state(&note, false);
    if result.is_err() {
        assert_eq!(note.text(), text);
        assert_eq!(note.selection(), before);
        assert_eq!(note.undo().unwrap(), Default::default());
    }
    result.map(|_| note.text().to_string())
}

#[test]
fn no_fence_is_started_when_no_line_follows() {
    let broken = Err(EditorError::WouldBreakCode);
    assert_eq!(pasted("```a`b", 4, "*p*\n*q*"), broken);
    assert_eq!(pasted("```[x] `", 6, "\n**y**"), broken);
    assert_eq!(pasted_over("ab```", 0, 2, "x\n"), broken);
    // The end of the text goes, so nothing is left behind the paste.
    assert_eq!(pasted_over("```a`b", 4, 6, "x"), broken);
    assert_eq!(pasted_over("```a`b", 4, 6, "\n"), broken);
    // Code is not turned into text either.
    assert_eq!(pasted_over("x\n```\nab", 0, 7, "y"), broken);
    assert_eq!(pasted("```\nab\n```", 10, "x"), broken);
    // Nor does it become part of a language name.
    assert_eq!(pasted_over("```\nabc", 3, 5, "x"), broken);
    assert_eq!(pasted_over("```\nabc", 3, 7, "x").unwrap(), "```x");
    // A closing fence does not become text.
    assert_eq!(pasted_over("a\n```\n```\nb", 0, 6, "x"), broken);
    // Nor does an opening fence become code of the block before it.
    assert_eq!(pasted_over("```\nab\n```\nc\n```\nd", 5, 13, "x"), broken);
}

#[test]
fn an_unclosed_block_takes_a_paste() {
    assert_eq!(pasted_over("```\nab", 0, 6, "*x*").unwrap(), "\\*x\\*");
    assert_eq!(pasted("```\nab", 0, "*x*\n").unwrap(), "\\*x\\*\n```\nab");
    assert_eq!(pasted("```\nab", 5, "*x*\ny").unwrap(), "```\na*x*\nyb");
    assert_eq!(pasted("```\nab", 6, "*x*").unwrap(), "```\nab*x*");
}

#[test]
fn a_cut_inside_a_backtick_run_is_refused() {
    let broken = Err(EditorError::WouldBreakCode);
    assert_eq!(pasted("``**a**``", 1, "x"), broken);
    assert_eq!(pasted("``**a**``", 8, "x"), broken);
    assert_eq!(pasted("``**a**``", 2, "x").unwrap(), "``x**a**``");
    assert_eq!(pasted("``**a**``", 7, "x").unwrap(), "``**a**x``");
    assert_eq!(pasted_over("``abc`` d", 3, 5, "x").unwrap(), "``ax`` d");
    // From the content into the closing run, or behind it.
    assert_eq!(pasted_over("``abc`` d", 3, 6, "x"), broken);
    assert_eq!(pasted_over("``abc`` d", 3, 7, "x"), broken);
    assert_eq!(pasted_over("``abc`` d", 3, 9, "x``"), broken);
    // From outside into a span.
    assert_eq!(pasted_over("a `bc` d", 0, 4, "x"), broken);
    // A whole span may go.
    assert_eq!(pasted_over("a `bc` d", 2, 6, "x").unwrap(), "a x d");
}

#[test]
fn escaped_text_never_lands_in_a_new_code_span() {
    let broken = Err(EditorError::WouldBreakCode);
    assert_eq!(pasted(" a ``", 4, "*b*"), broken);
    assert_eq!(pasted_over("`a ``", 3, 4, "*b*"), broken);
    // Nor does a new span form over the text beside it.
    assert_eq!(pasted_over("` x `` y", 5, 6, "z"), broken);
}

#[test]
fn a_field_is_not_made_from_one_that_was_replaced() {
    let text = "- [ ] a due:2026-12-31\n- [ ] b :2026-12-31";
    // The upper fields stay, so what was pasted forms none before them.
    assert_eq!(
        pasted_over(text, 8, 31, "x due").unwrap(),
        "- [ ] ax due:2026-12-31 due:2026-12-31"
    );
    assert_eq!(
        pasted_over("- [ ] a\n- [ ] b :2026-12-31", 7, 16, "x due"),
        Err(EditorError::WouldCreateMark)
    );
    // Both ends in the fields are the content end.
    assert_eq!(
        pasted_over("- [ ] a due:2026-12-31 ^a1", 8, 22, "x").unwrap(),
        "- [ ] ax due:2026-12-31 ^a1"
    );
}

#[test]
fn no_field_name_takes_its_colon() {
    let names = [
        "due", "limit", "proj", "focus", "rep", "done", "by", "on", "k", "to", "pct", "from",
        "until", "replaces",
    ];
    for name in names {
        let text = pasted("- [ ] x ", 8, &format!("{name}:1")).unwrap();
        assert_eq!(text, format!("- [ ] x {name}\\:1"));
        let across = pasted(&format!("x {name}"), 2 + name.len(), ":1").unwrap();
        assert_eq!(across, format!("x {name}\\:1"));
    }
}

#[test]
fn pasted_text_does_not_turn_the_signs_around_it_into_a_format() {
    let refused = Err(EditorError::WouldCreateMark);
    for (text, at) in [("**", 1), ("****", 2), ("~~~~", 2)] {
        let mut note = editor(text, 0);
        note.insert("q").unwrap();
        note.select(at + 1, at + 1).unwrap();
        let before = note.selection();
        assert_eq!(
            note.paste("甲"),
            Err(EditorError::WouldCreateMark),
            "{text}"
        );
        assert_eq!(note.selection(), before);
        check_state(&note, false);
        note.undo().unwrap();
        assert_eq!(note.text(), text);
    }
    assert_eq!(pasted("**", 1, "甲"), refused);
    assert_eq!(pasted("a*b*c", 3, "x").unwrap(), "a*bx*c");
    assert_eq!(pasted("a*b*c", 1, "x").unwrap(), "ax*b*c");
    assert_eq!(pasted_over("*甲乙*", 4, 4, "丙").unwrap(), "*甲丙乙*");
    // A format that goes is no harm.
    assert_eq!(pasted("*b*", 2, " ").unwrap(), "*b *");
}

/// Escaping looks only left of where the text goes, so the check of the paste has to
/// refuse what would be completed together with what stands on the right.
#[test]
fn an_identifier_does_not_complete_a_mark_written_around_it() {
    // What stands on each side of the cursor. A `0` is the first digit of the identifier.
    for (left, right) in [
        ("[p](a:", ")"),
        ("![p](a:", ")"),
        ("[p](a:0", ")"),
        ("[[n:", "]]"),
        ("#[t:", "]"),
        ("@[n:", "]"),
        ("[[n:0", "]]"),
        ("#[t:0", "]"),
        ("@[n:0", "]"),
    ] {
        let text = format!("{left}{right}");
        let mut note = editor(&text, left.len());
        let pasted = &ID[usize::from(left.ends_with('0'))..];
        assert_eq!(
            note.paste(pasted),
            Err(EditorError::WouldCreateMark),
            "{text}"
        );
        assert_eq!(note.text(), text);
    }
}
