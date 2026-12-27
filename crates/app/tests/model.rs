//! What a line shows and where lines are, with random notes.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fastnotes_app::flow::Flow;
use fastnotes_app::paragraph::{clean, paragraph, ChipKind, Kind, Names};
use fastnotes_app::text::{moved, word_at};
use fastnotes_core::id::Id;
use fastnotes_core::syntax::Document;
use fastnotes_edit::Change;

const PERSON: &str = "0123456789abcdef0123456789abcdef";

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) as usize % n
    }
}

fn names() -> Names {
    Names::from([(Id::parse(PERSON).unwrap(), "王小明".to_string())])
}

fn shown(source: &str, caret: bool) -> fastnotes_app::paragraph::Paragraph {
    let document = Document::parse(source.to_string()).unwrap();
    paragraph(&document, 0, caret, &names())
}

#[test]
fn marks_show_only_in_the_caret_line() {
    assert_eq!(
        shown("## **粗** *斜* ~~刪~~ `碼`", false).text,
        "粗 斜 刪 碼"
    );
    assert_eq!(shown("## **粗**", true).text, "## **粗**");
    assert_eq!(shown("## **粗**", false).kind, Kind::Heading(2));
}

#[test]
fn people_and_fields_are_chips() {
    let source = format!("- [ ] @[n:{PERSON}] 寄出 due:2026-12-31 proj:[n:{PERSON}] ^x1");
    for caret in [false, true] {
        let p = shown(&source, caret);
        assert!(!p.text.contains("due:") && !p.text.contains("[n:") && !p.text.contains('^'));
        let kinds: Vec<_> = p.chips.iter().map(|c| c.kind).collect();
        assert!(kinds.starts_with(&[ChipKind::Assignee]), "{kinds:?}");
    }
    let p = shown("- [ ] 寄出 due:2026-12-31", false);
    assert_eq!(p.text, "寄出 到期 2026-12-31");
    assert_eq!(p.chips[0].kind, ChipKind::Due);
}

#[test]
fn kinds_of_logs_and_repeats_are_words() {
    let log = shown("- [!log] 等資料 k:wait on:2026-12-24 to:\"內控\"", false);
    assert!(log.text.contains("等資料 等回覆 日期 2026-12-24 → 內控"));
    let words = [
        ("weekly", "每週"),
        ("monthly", "每月"),
        ("quarterly", "每季"),
        ("halfyearly", "每半年"),
        ("yearly", "每年"),
    ];
    for (written, word) in words {
        let text = shown(&format!("- [ ] 盤點 rep:{written}"), false).text;
        assert_eq!(text, format!("盤點 {word}"));
    }
}

#[test]
fn a_table_has_cells_and_outside_marks_are_visible() {
    let p = shown("| 甲 | 乙 |", false);
    let cells: Vec<_> = p.cells.iter().map(|c| &p.text[c.clone()]).collect();
    assert_eq!(cells, [" 甲 ", " 乙 "]);
    let p = shown("a\u{202e}b\u{200b}c\r", false);
    assert_eq!(p.text, "a‹202E›b‹200B›c‹000D›");
}

#[test]
fn random_notes_map_both_ways() {
    let pieces = [
        "# ",
        "- ",
        "  ",
        "[ ] ",
        "1. ",
        "> ",
        "|",
        "**",
        "*",
        "~~",
        "`",
        "```",
        "---",
        "\\",
        " ",
        "中",
        "简",
        "a",
        "👩‍👩‍👧",
        "\u{202e}",
        "\t",
        "\n",
        " due:2026-12-31",
        " ^a1",
        " to:\"x y\"",
        "![",
        "](a:",
        ")",
        "[[n:",
        "]]",
        "#[t:",
        "@[n:",
        PERSON,
        "]",
    ];
    let mut random = Random(1);
    for _ in 0..3000 {
        let note: String = (0..random.below(40))
            .map(|_| pieces[random.below(pieces.len())])
            .collect();
        let document = Document::parse(note).unwrap();
        for (number, line) in document.lines().iter().enumerate() {
            let source = &document.text()[line.range()];
            for caret in [false, true] {
                let p = paragraph(&document, number, caret, &names());
                // Every source byte belongs to a piece, in order.
                let mut end = (0, 0);
                for s in &p.map.segments {
                    assert_eq!((s.shown.start, s.source.start), end, "{source:?}");
                    end = (s.shown.end, s.source.end);
                }
                assert_eq!(end, (p.text.len(), source.len()), "{source:?}");
                for run in &p.runs {
                    assert!(p.text.get(run.range.clone()).is_some());
                }
                for at in (0..=p.text.len()).filter(|&at| p.text.is_char_boundary(at)) {
                    let there = p.map.to_source(at);
                    assert!(source.is_char_boundary(there), "{source:?}");
                    let back = p.map.to_shown(there);
                    let atom = |s: &&fastnotes_app::paragraph::Segment| {
                        !s.copy && s.shown.start < at && at < s.shown.end
                    };
                    match p.map.segments.iter().find(atom) {
                        Some(s) => assert_eq!(back, s.shown.start, "{source:?}"),
                        None => assert_eq!(back, at, "{source:?}"),
                    }
                }
                for at in (0..=source.len()).filter(|&at| source.is_char_boundary(at)) {
                    assert!(p.text.is_char_boundary(p.map.to_shown(at)));
                }
            }
        }
    }
}

#[test]
fn flow_finds_lines_and_keeps_the_view() {
    let mut random = Random(2);
    let mut heights: Vec<f32> = (0..10_000)
        .map(|_| 10.0 + random.below(50) as f32)
        .collect();
    let mut flow = Flow::new(heights.clone());
    for _ in 0..2000 {
        let line = random.below(heights.len());
        let anchor = flow.anchor(flow.top(5000) + 3.0);
        let h = 10.0 + random.below(90) as f32;
        heights[line] = h;
        flow.set(line, h);
        let top: f64 = heights[..line].iter().map(|&h| f64::from(h)).sum();
        assert!((flow.top(line) - top).abs() < 0.01);
        assert_eq!(flow.line_at(top + 1.0), line);
        // What was at the top of the view is still there.
        let after = flow.anchor(flow.scroll_of(anchor));
        assert_eq!(after.line, anchor.line);
    }
    assert_eq!(flow.line_at(-5.0), 0);
    assert_eq!(flow.line_at(1e12), 9999);
    assert_eq!(Flow::new(Vec::new()).line_at(1.0), 0);
}

#[test]
fn a_splice_leaves_the_sums_of_a_fresh_flow() {
    let mut flow = Flow::new(vec![10.0, 20.0, 30.0, 40.0, 50.0]);
    flow.splice(1, 2, vec![1.0, 2.0, 3.0]);
    let fresh = Flow::new(vec![10.0, 1.0, 2.0, 3.0, 40.0, 50.0]);
    assert_eq!(flow.len(), fresh.len());
    for line in 0..=fresh.len() {
        assert_eq!(flow.top(line), fresh.top(line));
    }
    flow.splice(6, 5, vec![7.0]);
    assert_eq!(flow.total(), fresh.total() + 7.0);
}

#[test]
fn words_and_moved_lines() {
    let line = "say hello 中文 😀";
    assert_eq!(&line[word_at(line, 5)], "hello");
    assert_eq!(&line[word_at(line, line.len())], "😀");
    assert_eq!(word_at("", 0), 0..0);
    let change = Change {
        first: 2,
        removed: 1,
        added: 3,
    };
    assert_eq!(moved(1, change), Some(1));
    assert_eq!(moved(2, change), None);
    assert_eq!(moved(3, change), Some(5));
}

#[test]
fn ids_are_never_shown() {
    let id = PERSON;
    let inline = format!("@[n:{id}] [[n:{id}]] #[t:{id}] [a.pdf](a:{id}) ![b](a:{id})");
    let fields = format!("- [ ] @[n:{id}] x proj:[n:{id}]");
    let decision = format!("- [!decision] x by:@[n:{id}]");
    for source in [inline, fields, decision] {
        for caret in [false, true] {
            let p = shown(&source, caret);
            assert!(!p.text.contains(id), "{}", p.text);
        }
    }
}

#[test]
fn quotes_in_who_it_goes_to_are_kept() {
    let text = shown(r#"- [!log] 轉交 to:"甲 \"乙\"" ^abcd"#, false).text;
    assert!(text.trim_end().ends_with(r#"→ 甲 "乙""#), "{text}");
}

#[test]
fn what_is_composed_in_the_name_of_a_file_is_part_of_it() {
    let source = format!("[名](a:{})", "0".repeat(32));
    for at in ["[", "[名"] {
        let mut p = shown(&source, true);
        p.compose(at.len(), "字", 3, &[]);
        let [chip] = &p.chips[..] else {
            panic!("{:?}", p.chips)
        };
        let label = &p.text[chip.range.clone()];
        assert!(label.contains('字') && label.contains('名'), "{label}");
    }
}

#[test]
fn characters_that_are_not_seen_are_marked_and_those_of_words_are_not() {
    for hidden in [
        '\u{34f}', '\u{115f}', '\u{17b4}', '\u{2066}', '\u{3164}', '\u{ffa0}',
    ] {
        let marked = format!("‹{:04X}›", u32::from(hidden));
        assert_eq!(clean(&hidden.to_string()), marked);
    }
    assert_eq!(clean("\u{e0041}\u{1d173}"), "‹E0041›‹1D173›");
    // Joiners and selectors are part of emoji, of scripts and of names.
    let kept = "👨\u{200d}👩 ❤\u{fe0f} 葛\u{e0100} a\u{200c}b";
    assert_eq!(clean(kept), kept);
}

#[test]
fn composing_beside_a_file_stays_outside_its_name() {
    let id = "0".repeat(32);
    let source = format!("甲[名稱](a:{id})乙");
    let document = Document::parse(source.clone()).unwrap();
    let plain = paragraph(&document, 0, true, &Names::new());
    let name = plain.chips[0].range.clone();
    let start = source.find('[').unwrap();
    let end = source.find(')').unwrap() + 1;
    for (at, want) in [
        (start, name.start + 3..name.end + 3),
        (end, name.clone()),
        (start + "[名".len(), name.start..name.end + 3),
    ] {
        let mut line = paragraph(&document, 0, true, &Names::new());
        line.compose(at, "中", 0, &[]);
        assert_eq!(line.chips[0].range, want, "{at}");
    }
}
