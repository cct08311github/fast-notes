//! Randomised checks of exact output, escaping and visible text.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::Rng;
use fastnotes_core::syntax::{escape, Document, InlineKind, LineKind, SyntaxError};

fn parse(text: &str) -> Option<Document> {
    match Document::parse(text.to_string()) {
        Ok(doc) => Some(doc),
        Err(SyntaxError::ListTooDeep { .. }) => None,
        Err(error) => panic!("{error} for {text:?}"),
    }
}

#[test]
fn output_equals_source_and_inlines_tile() {
    common::rounds(3000, |rng| {
        let text = common::mixed(rng);
        if let Some(doc) = parse(&text) {
            assert_eq!(doc.to_text(), text);
            assert_eq!(doc.text(), text);
            common::assert_tiles(&doc);
        }
    });
}

const BEFORE: &[&str] = &[
    "",
    "- [ ] ",
    "- [!decision] ",
    "| a ",
    "> ",
    "# ",
    "a\\",
    "x\\\\",
    "`",
    "**",
    "[",
    "- [ ] x due",
    "- ",
    "1",
    "--",
    "![",
    "- [!decision] x replaces",
    "[a]",
    "![a]",
    "- [x] ",
    "- [!log] ",
    "- [!milestone] ",
    "- [!log] x to",
    "- [ ] x by",
    "ok",
    "x @",
];

fn normalised(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn check_escape(before: &str, text: &str) {
    let whole = format!("{before}{}", escape(before, text));
    let context = format!("before {before:?} text {text:?} gives {whole:?}");
    let doc = Document::parse(whole.clone()).expect(&context);
    for line in doc.lines() {
        assert!(line.fields().is_empty(), "{context}");
        for inline in &line.inlines {
            assert!(
                !matches!(
                    inline.kind,
                    InlineKind::Note { .. }
                        | InlineKind::Tag(_)
                        | InlineKind::Person(_)
                        | InlineKind::Attachment { .. }
                ),
                "{context}"
            );
            if before.is_empty() {
                assert_eq!(inline.style, Default::default(), "{context}");
                assert!(!matches!(inline.kind, InlineKind::Code), "{context}");
            }
        }
        if before.is_empty() {
            assert!(
                matches!(line.kind, LineKind::Paragraph | LineKind::Blank),
                "{context}"
            );
        }
    }
    let visible = doc.visible_text().text;
    if before.is_empty() {
        assert_eq!(visible, normalised(text), "{context}");
    } else if before != "`" {
        assert!(
            visible.ends_with(&normalised(text)),
            "{context}: {visible:?}"
        );
    }
}

#[test]
fn escaped_text_stays_plain_text() {
    common::rounds(1500, |rng: &mut Rng| {
        let random = common::unicode(rng, 30);
        let syntax = common::fragments(rng, 30);
        for before in BEFORE {
            check_escape(before, &random);
            check_escape(before, &syntax);
        }
    });
}

#[test]
fn a_bracket_before_the_insertion_cannot_complete_an_attachment() {
    let tail = format!("(a:{})", common::ID);
    for before in ["[a]", "![a]", "x [a]"] {
        check_escape(before, &tail);
    }
    // The bracket may also come from the inserted text itself.
    check_escape("[a", &format!("]{tail}"));
}

#[test]
fn visible_positions_map_back_to_source() {
    common::rounds(2000, |rng| {
        let text = common::mixed(rng);
        let Some(doc) = parse(&text) else { return };
        let visible = doc.visible_text();
        assert_eq!(visible.text.split('\n').count(), doc.lines().len());
        let mut previous_end = 0;
        for (at, c) in visible.text.char_indices() {
            let range = visible.source_range(at..at + c.len_utf8()).unwrap();
            assert!(range.start >= previous_end, "{text:?}");
            previous_end = range.end;
            let source = &text[range];
            let same = source == c.to_string();
            let escaped = source == format!("\\{c}");
            let mark = c == '\u{fffc}' && source.ends_with(']');
            let cell = c == '\t' && source == "|";
            assert!(
                same || escaped || mark || cell,
                "{c:?} from {source:?} in {text:?}"
            );
        }
        let all = visible.source_range(0..visible.text.len()).unwrap();
        assert!(all.start <= all.end && all.end <= text.len());
    });
}

#[test]
fn visible_text_drops_markup() {
    let id = common::ID;
    let source = format!(
        "# **T** ^a\n- [ ] \\*x\\* `c*` due:2026-01-01\n|a|b|\n```js\n**k**\n```\n---\n[[n:{id}]] ![p\\]q](a:{id})\n  "
    );
    let doc = Document::parse(source.clone()).unwrap();
    let visible = doc.visible_text();
    assert_eq!(
        visible.text,
        "T\n*x* c*\n\ta\tb\t\n\n**k**\n\n\n\u{fffc} p]q\n  "
    );
    let mark = visible.text.find('\u{fffc}').unwrap();
    let range = visible.source_range(mark..mark + 3).unwrap();
    assert_eq!(source[range], format!("[[n:{id}]]"));
    let star = visible.source_range(2..5).unwrap();
    assert_eq!(&source[star], "\\*x\\*");
    assert_eq!(visible.source_range(0..visible.text.len() + 1), None);
    assert_eq!(visible.source_range(mark + 1..mark + 3), None);
    let empty = visible.source_range(0..0).unwrap();
    assert_eq!(empty, 4..4);
}
