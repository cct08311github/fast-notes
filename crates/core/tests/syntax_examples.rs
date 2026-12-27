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
    if !line.fields().is_empty() {
        out.push_str(&format!(" +{}", line.fields()));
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

/// Every field a line of that kind takes, in order.
const ROWS: [(&str, &str); 9] = [
    (
        "- [ ] a ",
        "@[n:ID] due:2026-12-31 limit:2027-01 proj:[n:ID] focus:[n:ID] rep:weekly by:[n:ID] ^a",
    ),
    (
        "- [x] a ",
        "@[n:ID] due:tbd limit:2027-01-31 proj:[n:ID] focus:[n:ID] rep:yearly done:2026-12-31 by:[n:ID] ^a",
    ),
    ("- [!decision] a ", "replaces:^b by:[n:ID] ^a"),
    ("- [!risk] a ", "by:[n:ID] ^a"),
    ("- [!milestone] a ", "on:2026-12-31 by:[n:ID] ^a"),
    (
        "- [!log] a ",
        "k:note on:2026-12-31 by:[n:ID] to:\"b c\" pct:50 from:2027-01 until:[n:ID] ^a",
    ),
    ("# a ", "^a"),
    ("> a ", "^a"),
    ("- a ", "^a"),
];

fn fields_of(source: &str) -> (String, String) {
    let doc = Document::parse(source.to_string()).unwrap();
    common::assert_tiles(&doc);
    assert_eq!(doc.to_text(), source);
    let line = &doc.lines()[0];
    let content = &source[line.content.start as usize..line.content.end as usize];
    (content.to_string(), line.fields().to_string())
}

/// The line has the content and the fields given, `ID` standing for an identifier.
fn split(source: &str, content: &str, fields: &str) {
    let full = |text: &str| text.replace("ID", ID);
    assert_eq!(
        fields_of(&full(source)),
        (full(content), full(fields)),
        "{source:?}"
    );
}

#[test]
fn each_row_of_the_field_table() {
    for (start, fields) in ROWS {
        split(&format!("{start}{fields}"), "a", fields);
        // Each field alone is read too.
        for field in fields.split(' ').filter(|f| *f != "c\"") {
            let field = field.replace("to:\"b", "to:\"b\"");
            split(&format!("{start}{field}"), "a", &field);
        }
    }
}

#[test]
fn fields_of_other_rows_are_content() {
    for (start, fields) in [
        ("- [ ] ", "done:2026-12-31"),
        ("- [ ] ", "on:2026-12-31"),
        ("- [ ] ", "replaces:^a"),
        ("- [!decision] ", "due:2026-12-31"),
        ("- [!risk] ", "replaces:^a"),
        ("- [!risk] ", "on:2026-12-31"),
        ("- [!milestone] ", "k:note"),
        ("- [!log] ", "@[n:ID]"),
        ("- [!log] ", "due:tbd"),
        ("- ", "by:[n:ID]"),
        ("# ", "by:[n:ID]"),
        ("", "to:\"x\""),
    ] {
        let doc = Document::parse(format!("{start}{fields}").replace("ID", ID)).unwrap();
        assert!(doc.lines()[0].fields().is_empty(), "{start}{fields}");
    }
}

#[test]
fn reading_stops_at_the_first_word_that_does_not_fit() {
    split("- [ ] a due:tbd @[n:ID]", "a due:tbd", "@[n:ID]");
    split(
        "- [ ] @[n:ID] x @[n:ID] due:tbd",
        "@[n:ID] x",
        "@[n:ID] due:tbd",
    );
    split("- [ ] @[n:ID] @[n:ID]", "@[n:ID]", "@[n:ID]");
    split("- [ ] a due:tbd due:tbd", "a due:tbd", "due:tbd");
    split(
        "- [!log] a on:2026-01-01 k:note",
        "a on:2026-01-01",
        "k:note",
    );
    split(
        "- [!log] a by:[n:ID] on:2026-01-01",
        "a by:[n:ID]",
        "on:2026-01-01",
    );
    split("- [!log] a to:\"x\" to:\"y\"", "a to:\"x\"", "to:\"y\"");
    split("- [!log] a pct:1  ^a", "a pct:1 ", "^a");
    split("- [!log] a pct:1 ", "a pct:1 ", "");
    split("- [!log] a\tpct:1", "a\tpct:1", "");
}

#[test]
fn near_miss_values() {
    let person = "@[n:0123456789ABCDEF0123456789abcdef]";
    for (state, field) in [
        ("[ ]", "due:2026-13"),
        ("[ ]", "due:2026-00"),
        ("[ ]", "due:0000-01"),
        ("[ ]", "due:2026-02-30"),
        ("[ ]", "due:TBD"),
        ("[ ]", "due:"),
        ("[ ]", "limit:tbd"),
        ("[ ]", "limit:2027"),
        ("[ ]", "rep:daily"),
        ("[ ]", "proj:[n:ab]"),
        ("[ ]", "focus:n:ID"),
        ("[ ]", "by:@[n:ID]"),
        ("[ ]", "@[n:]"),
        ("[ ]", person),
        ("[x]", "done:2027-01"),
        ("[x]", "done:tbd"),
        ("[!milestone]", "on:tbd"),
        ("[!log]", "k:other"),
        ("[!log]", "pct:05"),
        ("[!log]", "pct:101"),
        ("[!log]", "pct:+5"),
        ("[!log]", "pct:00"),
        ("[!log]", "pct:"),
        ("[!log]", "from:[t:ID]"),
        ("[!log]", "until:soon"),
        ("[!log]", "to:\"\""),
        ("[!log]", "to:x"),
        ("[!log]", "to:\""),
        ("[!log]", "to:\"a\\b\""),
        ("[!log]", "to:\"a\"b\""),
        ("[!log]", "to:\"a\\\""),
        ("[!log]", "xto:\"a\""),
        ("[!log]", "to:\"a\rb\""),
    ] {
        let source = format!("- {state} z {field}").replace("ID", ID);
        let (content, fields) = fields_of(&source);
        assert_eq!(fields, "", "{source:?}");
        assert!(content.starts_with('z'));
    }
    for good in ["pct:0", "pct:5", "pct:100"] {
        split(&format!("- [!log] {good}"), "", good);
    }
}

#[test]
fn quoted_text_of_a_log() {
    let read = |field: &str| {
        let doc = Document::parse(format!("- [!log] {field}")).unwrap();
        let line = doc.lines()[0].clone();
        assert_eq!(doc.to_text(), format!("- [!log] {field}"));
        line.fields().to.as_ref().map(|to| to.as_str().to_string())
    };
    assert_eq!(
        read(r#"to:"say \"hi\" \\ ^a pct:5""#).as_deref(),
        Some(r#"say "hi" \ ^a pct:5"#)
    );
    assert_eq!(read(r#"to:" ""#).as_deref(), Some(" "));
    assert_eq!(read(r#"to:"to:""#).as_deref(), Some("to:"));
    assert_eq!(read(r#"to:"to:"x""#), None);
    let longest = "中".repeat(64);
    assert_eq!(read(&format!("to:\"{longest}\"")), Some(longest.clone()));
    assert_eq!(read(&format!("to:\"{longest}中\"")), None);
    let escaped = r#"\""#.repeat(64);
    assert_eq!(read(&format!("to:\"{escaped}\"")), Some("\"".repeat(64)));
}

#[test]
fn hostile_quoted_lines_keep_their_text() {
    for piece in ["\"", "\\", "\\\"", "to:\"", " to:\"", "\\\\\""] {
        for end in ["", "\""] {
            let source = format!("- [!log] to:\"{}{end}", piece.repeat(100_000));
            let doc = Document::parse(source.clone()).unwrap();
            assert_eq!(doc.to_text(), source);
        }
    }
}

#[test]
fn taken_person_is_not_an_inline() {
    check(&[
        ("- [ ] @[n:ID]", "L1 - [ ]: +@[n:ID]"),
        ("- [ ] @[n:ID] a", "L1 - [ ]: Person T< a>"),
        ("- [!risk] @[n:ID]", "L1 - [!risk]: Person"),
        ("- [!log] a", "L1 - [!log]: T<a>"),
        ("- [!milestone] a", "L1 - [!milestone]: T<a>"),
    ]);
}

#[test]
fn a_word_that_only_ends_in_a_field_name_is_not_escaped() {
    for text in ["ok: 好", "Book: x", "version:1", "x.by:2", "- ok: 好"] {
        assert!(!escape("", text).contains("\\:"), "{text}");
    }
    assert_eq!(escape("- [ ] ", "ok: 好"), "ok: 好");
    assert_eq!(escape("Bo", "ok: x"), "ok: x");
    for before in ["", "- ", "> ", "# ", "- [ ] ", "a\t", "a\n"] {
        assert_eq!(escape(before, "by:1"), "by\\:1", "{before:?}");
    }
}

#[test]
fn inserted_text_cannot_finish_an_attachment_target() {
    let (half, rest) = ID.split_at(16);
    let cases = [
        ("[x](".to_string(), format!("a:{ID})")),
        ("![x](a".to_string(), format!(":{ID})")),
        ("[x](a:".to_string(), format!("{ID})")),
        (format!("![x](a:{half}"), format!("{rest})")),
        (format!("[x](a:{ID}"), ")".to_string()),
    ];
    let shown = |text: String| Document::parse(text).unwrap().visible_text().text;
    for (before, text) in cases {
        let whole = format!("{before}{}", escape(&before, &text));
        let doc = Document::parse(whole.clone()).unwrap();
        let attached = doc.lines()[0]
            .inlines
            .iter()
            .any(|i| matches!(i.kind, InlineKind::Attachment { .. }));
        assert!(!attached, "{whole}");
        assert_eq!(shown(whole), shown(before) + &text);
    }
}

/// Current behaviour that escaping cannot prevent, see "做不到的情況".
#[test]
fn an_unpaired_backtick_on_the_left_can_pair_with_an_inserted_one() {
    for (before, text) in [("`a", "b`"), ("`a", "b``"), ("\\``a", "b`")] {
        let whole = format!("{before}{}", escape(before, text));
        let doc = Document::parse(whole.clone()).unwrap();
        let code = doc.lines()[0]
            .inlines
            .iter()
            .any(|i| i.kind == InlineKind::Code);
        assert!(code, "{whole}");
    }
    // Every inserted backtick stands alone, so a longer run stays unpaired.
    let whole = format!("``a{}", escape("``a", "b``"));
    let doc = Document::parse(whole).unwrap();
    assert_eq!(doc.visible_text().text, "``ab``");
}

/// Current behaviour that escaping cannot prevent, see "做不到的情況".
#[test]
fn a_bar_on_the_left_and_an_inserted_last_bar_make_a_table_row() {
    let whole = format!("|a{}", escape("|a", "b|"));
    assert_eq!(whole, "|ab\\|");
    let doc = Document::parse(whole).unwrap();
    assert_eq!(doc.lines()[0].kind, LineKind::TableRow);
}
