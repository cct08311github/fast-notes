//! An edit must give exactly what parsing the new text from scratch gives.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::Rng;
use fastnotes_core::syntax::{
    Document, EditError, SyntaxError, MAX_BYTES, MAX_LINES, MAX_LIST_DEPTH,
};

fn boundary(rng: &mut Rng, text: &str) -> usize {
    let mut at = match rng.below(6) {
        0 => 0,
        1 => text.len(),
        _ => rng.below(text.len() + 1),
    };
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn replacement(rng: &mut Rng) -> String {
    match rng.below(6) {
        0 => String::new(),
        1 => "\n```\n".to_string(),
        2 => "````".to_string(),
        3 => rng.pick(&["a", "\n", "`", " ", "\t"]).to_string(),
        _ => common::fragments(rng, 8),
    }
}

/// Applies one edit both ways and compares, including the failing case.
fn check_edit(doc: &mut Document, start: usize, end: usize, new: &str) {
    let mut text = doc.text().to_string();
    text.replace_range(start..end, new);
    let before = doc.clone();
    let context = format!("{:?} edit {start}..{end} {new:?}", before.text());
    match Document::parse(text) {
        Ok(full) => {
            let lines = doc.edit(start..end, new).expect(&context);
            assert!(*doc == full, "{context}");
            assert!(lines.start < lines.end && lines.end <= doc.lines().len());
        }
        Err(error) => {
            assert_eq!(
                doc.edit(start..end, new),
                Err(EditError::Syntax(error)),
                "{context}"
            );
            assert!(*doc == before, "{context}");
        }
    }
}

#[test]
fn random_edits_equal_full_parse() {
    common::rounds(600, |rng| {
        let initial = common::mixed(rng);
        let Ok(mut doc) = Document::parse(initial) else {
            return;
        };
        for _ in 0..25 {
            let a = boundary(rng, doc.text());
            let b = if rng.below(2) == 0 {
                a
            } else {
                boundary(rng, doc.text())
            };
            let new = replacement(rng);
            check_edit(&mut doc, a.min(b), a.max(b), &new);
        }
    });
}

#[test]
fn fence_changes_reach_the_following_lines() {
    let mut doc = Document::parse("a\n**b**\n```\nc\n```\nd".to_string()).unwrap();
    assert_eq!(doc.edit(0..0, "```\n").unwrap(), 0..7);
    check_edit(&mut doc, 0, 4, "");
    let length = doc.text().len();
    check_edit(&mut doc, 0, length, "");
    check_edit(&mut doc, 0, 0, "x\ny\n```");
}

#[test]
fn lines_tell_which_code_block_stays_open() {
    let doc = Document::parse("a\n````\n```\n````\nb".to_string()).unwrap();
    let open: Vec<u32> = doc.lines().iter().map(|line| line.open_fence()).collect();
    assert_eq!(open, [0, 4, 4, 0, 0]);
}

#[test]
fn an_ordinary_edit_reparses_one_line() {
    let text = "- [ ] item **x** ^a\n".repeat(5000) + "```\ncode\n```\nlast";
    let mut doc = Document::parse(text).unwrap();
    let at = 20 * 2500 + 8;
    assert_eq!(doc.edit(at..at, "z").unwrap(), 2500..2501);
    let code = doc.text().find("code").unwrap();
    assert_eq!(doc.edit(code..code, "z").unwrap(), 5001..5002);
}

#[test]
fn bad_ranges_change_nothing() {
    let mut doc = Document::parse("a中b".to_string()).unwrap();
    let before = doc.clone();
    for (start, end) in [
        (2, 3),
        (1, 2),
        (0, 6),
        (6, 6),
        (4, 1),
        (usize::MAX, usize::MAX),
    ] {
        assert_eq!(doc.edit(start..end, "x"), Err(EditError::BadRange));
        assert!(doc == before);
    }
}

#[test]
fn byte_limit() {
    let full = "a".repeat(MAX_BYTES);
    let mut doc = Document::parse(full.clone()).unwrap();
    assert_eq!(Document::parse(full + "a"), Err(SyntaxError::TooLong));
    assert_eq!(
        doc.edit(0..0, "b"),
        Err(EditError::Syntax(SyntaxError::TooLong))
    );
    assert_eq!(doc.text().len(), MAX_BYTES);
    doc.edit(0..1, "b").unwrap();
}

#[test]
fn line_limit() {
    let full = "\n".repeat(MAX_LINES - 1);
    let mut doc = Document::parse(full.clone()).unwrap();
    assert_eq!(doc.lines().len(), MAX_LINES);
    assert_eq!(Document::parse(full + "\n"), Err(SyntaxError::TooManyLines));
    let before = doc.clone();
    assert_eq!(
        doc.edit(0..0, "\n"),
        Err(EditError::Syntax(SyntaxError::TooManyLines))
    );
    assert!(doc == before);
    doc.edit(0..1, "\n").unwrap();
}

#[test]
fn depth_limit() {
    let deepest = " ".repeat((MAX_LIST_DEPTH - 1) * 2 + 1) + "- a";
    assert!(Document::parse(deepest.clone()).is_ok());
    assert!(Document::parse("\t".repeat(15) + "  - a").is_ok());
    let error = SyntaxError::ListTooDeep { line: 1 };
    assert_eq!(
        Document::parse(format!("x\n {deepest}")),
        Err(error.clone())
    );
    assert_eq!(
        Document::parse(format!("x\n{}- a", "\t".repeat(16))),
        Err(error)
    );
    // Deep indentation is only a problem for list items outside code.
    assert!(Document::parse(" ".repeat(200) + "a").is_ok());
    let hidden = format!("```\n {deepest}\n```");
    let mut doc = Document::parse(hidden).unwrap();
    let before = doc.clone();
    assert_eq!(
        doc.edit(0..3, ""),
        Err(EditError::Syntax(SyntaxError::ListTooDeep { line: 1 }))
    );
    assert!(doc == before);
}
