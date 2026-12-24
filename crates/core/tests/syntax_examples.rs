//! One example or near miss for each construct of the note syntax.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::ID;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{escape, Document, InlineKind, Line, LineKind, Mark};

/// A line as `kind: inline inline +fields`, short enough to write expectations by hand.
fn show(source: &str, line: &Line) -> String {
    let kind = match &line.kind {
        LineKind::Blank => "Blank".to_string(),
        LineKind::Fence => "Fence".to_string(),
        LineKind::Code => "Code".to_string(),
        LineKind::Rule => "Rule".to_string(),
        LineKind::Heading(level) => format!("H{level}"),
        LineKind::Quote => "Quote".to_string(),
        LineKind::TableRow => "Row".to_string(),
        LineKind::ListItem(item) => {
            let state = item.state.map(|s| format!(" {s}")).unwrap_or_default();
            format!("L{} {}{state}", item.depth, item.marker)
        }
        LineKind::Paragraph => "P".to_string(),
    };
    let mut out = format!("{kind}:");
    for inline in &line.inlines {
        let text = &source[inline.range.start as usize..inline.range.end as usize];
        let piece = match &inline.kind {
            InlineKind::Text => format!("T<{text}>"),
            InlineKind::Escape => format!("E<{text}>"),
            InlineKind::Code => format!("C<{text}>"),
            InlineKind::Delimiter => format!("D<{text}>"),
            InlineKind::CellSeparator => "|".to_string(),
            InlineKind::Note { anchor: None, .. } => "Note".to_string(),
            InlineKind::Note {
                anchor: Some(anchor),
                ..
            } => format!("Note^{anchor}"),
            InlineKind::Tag(_) => "Tag".to_string(),
            InlineKind::Person(_) => "Person".to_string(),
            InlineKind::Attachment { image, label, .. } => {
                let label = &source[label.start as usize..label.end as usize];
                format!("{}<{label}>", if *image { "Image" } else { "File" })
            }
        };
        let style = inline.style;
        let flags: String = [(style.bold, 'b'), (style.italic, 'i'), (style.strike, 's')]
            .iter()
            .filter_map(|&(on, c)| on.then_some(c))
            .collect();
        out.push(' ');
        out.push_str(&piece);
        if !flags.is_empty() {
            out.push_str(&format!("/{flags}"));
        }
    }
    if !line.fields.is_empty() {
        out.push_str(&format!(" +{}", line.fields));
    }
    out
}

fn check(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        let source = source.replace("ID", ID);
        let expected = expected.replace("ID", ID);
        let doc = Document::parse(source.clone()).unwrap();
        common::assert_tiles(&doc);
        assert_eq!(doc.to_text(), source);
        let shown: Vec<String> = doc
            .lines()
            .iter()
            .map(|line| show(&source[line.range()], line))
            .collect();
        assert_eq!(shown.join("\n"), expected, "source {source:?}");
    }
}

#[test]
fn line_kinds() {
    check(&[
        ("", "Blank:"),
        (" \t ", "Blank: T< \t >"),
        ("\r", "P: T<\r>"),
        ("---", "Rule: D<--->"),
        ("-----", "Rule: D<----->"),
        ("--", "P: T<-->"),
        ("--- ", "P: T<--- >"),
        (" ---", "P: T< --->"),
        ("# a", "H1: T<a>"),
        ("###### a", "H6: T<a>"),
        ("####### a", "P: T<####### a>"),
        ("#a", "P: T<#a>"),
        (" # a", "P: T< # a>"),
        ("> a", "Quote: T<a>"),
        ("> > a", "Quote: T<> a>"),
        (">a", "P: T<>a>"),
        ("plain", "P: T<plain>"),
    ]);
}

#[test]
fn code_fences() {
    check(&[
        (
            "```\n**a** ^b\n```",
            "Fence: D<```>\nCode: C<**a** ^b>\nFence: D<```>",
        ),
        ("```rust\n# a", "Fence: D<```rust>\nCode: C<# a>"),
        (
            "````\n```\n````` \t",
            "Fence: D<````>\nCode: C<```>\nFence: D<````` \t>",
        ),
        (
            "```\n``` x\n\n",
            "Fence: D<```>\nCode: C<``` x>\nCode:\nCode:",
        ),
        ("``` a`b", "P: T<``` a`b>"),
        ("``\na", "P: T<``>\nP: T<a>"),
        (" ```", "P: T< ```>"),
    ]);
}

#[test]
fn lists_and_states() {
    check(&[
        ("- a", "L1 -: T<a>"),
        ("* a", "L1 *: T<a>"),
        ("+ a", "L1 +: T<a>"),
        ("- ", "L1 -:"),
        ("-a", "P: T<-a>"),
        ("007. a", "L1 007.: T<a>"),
        ("123456789) a", "L1 123456789): T<a>"),
        ("1234567890. a", "P: T<1234567890. a>"),
        (" - a", "L1 -: T<a>"),
        ("  - a", "L2 -: T<a>"),
        ("\t- a", "L3 -: T<a>"),
        ("- [ ] a", "L1 - [ ]: T<a>"),
        ("1. [x] a", "L1 1. [x]: T<a>"),
        ("- [!decision] a", "L1 - [!decision]: T<a>"),
        ("- [!risk] a", "L1 - [!risk]: T<a>"),
        ("- [ ]", "L1 -: T<[ ]>"),
        ("- [X] a", "L1 -: T<[X] a>"),
        ("- [!other] a", "L1 -: T<[!other] a>"),
        ("[ ] a", "P: T<[ ] a>"),
    ]);
}

#[test]
fn table_rows() {
    check(&[
        ("|a|b|", "Row: | T<a> | T<b> |"),
        ("||", "Row: | |"),
        ("|", "P: T<|>"),
        ("|a", "P: T<|a>"),
        ("a|", "P: T<a|>"),
        ("|a\\|b|", "Row: | T<a> E<\\|> T<b> |"),
        ("|`a|b`|", "Row: | C<`a|b`> |"),
        ("|a\\|", "Row: | T<a> E<\\|>"),
        ("|**a|b**|", "Row: | T<**a> | T<b**> |"),
        ("|**a** ^x|", "Row: | D<**> T<a>/b D<**> T< ^x> |"),
        ("|[a|b](a:ID)|", "Row: | T<[a> | T<b](a:ID)> |"),
    ]);
}

#[test]
fn trailing_fields() {
    check(&[
        (
            "- [ ] a due:2026-12-31 ^k3f9",
            "L1 - [ ]: T<a> +due:2026-12-31 ^k3f9",
        ),
        ("- [x] due:2024-02-29", "L1 - [x]: +due:2024-02-29"),
        ("- [ ]  due:0001-01-01", "L1 - [ ]: +due:0001-01-01"),
        (
            "- [!decision] a replaces:^a1b2 ^k3fa",
            "L1 - [!decision]: T<a> +replaces:^a1b2 ^k3fa",
        ),
        ("# a ^h", "H1: T<a> +^h"),
        ("> a ^q", "Quote: T<a> +^q"),
        ("- a ^0123456789abcdef", "L1 -: T<a> +^0123456789abcdef"),
        ("a  ^b", "P: T<a > +^b"),
        ("^b", "P: +^b"),
        ("a ^0123456789abcdefg", "P: T<a ^0123456789abcdefg>"),
        ("a ^B", "P: T<a ^B>"),
        ("a ^", "P: T<a ^>"),
        ("a^b", "P: T<a^b>"),
        ("a ^b ", "P: T<a ^b >"),
        ("a\t^b", "P: T<a\t^b>"),
        ("- [ ] a due:2026-02-30", "L1 - [ ]: T<a due:2026-02-30>"),
        ("- [ ] a due:2025-02-29", "L1 - [ ]: T<a due:2025-02-29>"),
        ("- [ ] a due:0000-01-01", "L1 - [ ]: T<a due:0000-01-01>"),
        ("- [ ] a due:2026-1-01", "L1 - [ ]: T<a due:2026-1-01>"),
        ("- [ ] a due:2026-12-31 ", "L1 - [ ]: T<a due:2026-12-31 >"),
        ("- a due:2026-12-31 ^k", "L1 -: T<a due:2026-12-31> +^k"),
        ("a due:2026-12-31", "P: T<a due:2026-12-31>"),
        ("- [!risk] replaces:^a", "L1 - [!risk]: T<replaces:^a>"),
        (
            "- [ ] a ^k due:2026-12-31",
            "L1 - [ ]: T<a ^k> +due:2026-12-31",
        ),
        ("a ^b ^c", "P: T<a ^b> +^c"),
        (
            "- [ ] due:2026-12-31  ^k",
            "L1 - [ ]: T<due:2026-12-31 > +^k",
        ),
        (
            "- [!decision] ^k replaces:^a",
            "L1 - [!decision]: T<^k> +replaces:^a",
        ),
    ]);
}

#[test]
fn escapes_and_code_spans() {
    check(&[
        ("\\*a\\*", "P: E<\\*> T<a> E<\\*>"),
        ("\\a \\中 \\", "P: T<\\a \\中 \\>"),
        ("\\\\*a*", "P: E<\\\\> D<*> T<a>/i D<*>"),
        ("`a\\`b", "P: C<`a\\`> T<b>"),
        ("``a`b``", "P: C<``a`b``>"),
        ("`a``", "P: T<`a``>"),
        ("\\``a`", "P: E<\\`> C<`a`>"),
        ("\\```a``", "P: E<\\`> C<``a``>"),
        ("`**a**`", "P: C<`**a**`>"),
        ("`[[n:ID]]`", "P: C<`[[n:ID]]`>"),
        ("*a`*`", "P: T<*a> C<`*`>"),
    ]);
}

#[test]
fn styles() {
    check(&[
        ("**a**", "P: D<**> T<a>/b D<**>"),
        ("*a*", "P: D<*> T<a>/i D<*>"),
        ("~~a~~", "P: D<~~> T<a>/s D<~~>"),
        ("***a***", "P: D<**> D<*>/b T<a>/bi D<**>/i D<*>"),
        (
            "**a~~b**c~~",
            "P: D<**> T<a>/b D<~~>/b T<b>/bs D<**>/s T<c>/s D<~~>",
        ),
        ("** a**", "P: T<** a**>"),
        ("**a **", "P: T<**a **>"),
        ("**a **b**", "P: T<**a > D<**> T<b>/b D<**>"),
        ("****", "P: T<****>"),
        ("**", "P: T<**>"),
        ("a * b * c", "P: T<a * b * c>"),
        ("*a**", "P: T<*a**>"),
        ("~a~", "P: T<~a~>"),
        ("# *a*", "H1: D<*> T<a>/i D<*>"),
        ("*a ^b*", "P: D<*> T<a ^b>/i D<*>"),
    ]);
}

#[test]
fn marks() {
    check(&[
        ("[[n:ID]]", "P: Note"),
        ("[[n:ID#^ab1]]", "P: Note^ab1"),
        ("#[t:ID]@[n:ID]", "P: Tag Person"),
        ("![說明](a:ID)", "P: Image<說明>"),
        ("[a\\]b](a:ID)", "P: File<a\\]b>"),
        ("![](a:ID)", "P: Image<>"),
        ("![]", "P: T<![]>"),
        ("[a](b)", "P: T<[a](b)>"),
        ("[a](http://x)", "P: T<[a](http://x)>"),
        ("[a[b](a:ID)", "P: T<[a> File<b>"),
        ("[a]b](a:ID)", "P: T<[a]b](a:ID)>"),
        ("\\![a](a:ID)", "P: E<\\!> File<a>"),
        ("[a`](a:ID)`", "P: T<[a> C<`](a:ID)`>"),
        ("[a`](a:ID)", "P: File<a`>"),
        ("**#[t:ID]**", "P: D<**> Tag/b D<**>"),
        ("[[n:ID#^]]", "P: T<[[n:ID#^]]>"),
        ("[[n:ID]", "P: T<[[n:ID]>"),
        ("#[t:abc]", "P: T<#[t:abc]>"),
        (
            "@[n:0123456789ABCDEF0123456789abcdef]",
            "P: T<@[n:0123456789ABCDEF0123456789abcdef]>",
        ),
        ("[[n:ID0]]", "P: T<[[n:ID0]]>"),
    ]);
}

#[test]
fn inserted_marks_parse_back() {
    let id = Id::parse(ID).unwrap();
    let marks = [
        Mark::Note { id, anchor: None },
        Mark::Note {
            id,
            anchor: fastnotes_core::syntax::Anchor::parse("a1"),
        },
        Mark::Tag(id),
        Mark::Person(id),
        Mark::Attachment {
            id,
            image: true,
            label: "a]|`*\nb".to_string(),
        },
    ];
    for mark in &marks {
        for (before, after) in [("", ""), ("- ", ""), ("|", "|")] {
            let text = format!("{before}{mark}{after}");
            let doc = Document::parse(text).unwrap();
            assert_eq!(doc.lines().len(), 1);
            let kinds: Vec<_> = doc.lines()[0]
                .inlines
                .iter()
                .filter(|i| !matches!(i.kind, InlineKind::CellSeparator))
                .collect();
            assert_eq!(kinds.len(), 1, "{mark}");
            assert!(!matches!(kinds[0].kind, InlineKind::Text), "{mark}");
        }
    }
}

#[test]
fn the_colon_after_any_field_name_is_escaped() {
    let names = [
        "due", "limit", "proj", "focus", "rep", "done", "by", "on", "k", "to", "pct", "from",
        "until", "replaces",
    ];
    for name in names {
        let expected = format!("x {name}\\:1");
        assert_eq!(escape("", &format!("x {name}:1")), expected);
        assert_eq!(escape(&format!("x {name}"), ":1"), "\\:1");
    }
}
