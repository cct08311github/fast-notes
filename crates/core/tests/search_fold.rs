//! The folding table, the shared cases and positions.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{found, id, index_of, text};
use fastnotes_core::fold::fold_unit;
use fastnotes_core::search::byte_ranges;

const TABLE: &str = include_str!("../../../shared/folding.txt");
const CASES: &str = include_str!("../../../shared/folding-cases.json");

fn folded(text: &str) -> Vec<u16> {
    text.encode_utf16().map(fold_unit).collect()
}

fn header_number(name: &str) -> usize {
    let prefix = format!("# {name}: ");
    let line = TABLE.lines().find_map(|l| l.strip_prefix(&prefix));
    line.unwrap().trim().parse().unwrap()
}

#[test]
fn the_shipped_table_is_what_its_header_says() {
    let classes: Vec<Vec<u16>> = TABLE
        .lines()
        .map(|l| l.split('#').next().unwrap())
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            l.split_whitespace()
                .map(|hex| u16::from_str_radix(hex, 16).unwrap())
                .collect()
        })
        .collect();
    assert_eq!(classes.len(), header_number("classes"));
    let pairs: usize = classes.iter().map(|c| c.len() - 1).sum();
    assert_eq!(pairs, header_number("pairs"));

    let mut seen = std::collections::HashSet::new();
    for class in &classes {
        for &unit in class {
            assert!(seen.insert(unit), "{unit:04X} is in two classes");
            assert!(!(0xD800..=0xDFFF).contains(&unit));
            assert_eq!(fold_unit(unit), class[0], "{unit:04X}");
        }
    }
    for unit in 0..=u16::MAX {
        assert_eq!(fold_unit(fold_unit(unit)), fold_unit(unit), "{unit:04X}");
        if !seen.contains(&unit) {
            assert_eq!(fold_unit(unit), unit);
        }
    }
}

#[test]
fn the_shared_cases_hold() {
    let cases: serde_json::Value = serde_json::from_str(CASES).unwrap();
    assert_eq!(cases["version"], 1);
    for (list, equal) in [("equal", true), ("unequal", false)] {
        for pair in cases[list].as_array().unwrap() {
            let (a, b) = (pair[0].as_str().unwrap(), pair[1].as_str().unwrap());
            assert_eq!(folded(a) == folded(b), equal, "{a} {b}");
        }
    }
}

#[test]
fn script_width_and_case_do_not_matter_when_searching() {
    let index = index_of(&[("會議紀錄", "Ａｌｐｈａ　報告"), ("会议", "alpha 报告")]);
    for query in ["会议", "會議", "ALPHA", "ａｌｐｈａ", "报告", "報告"] {
        assert_eq!(found(&index, query), [id(1), id(0)], "{query}");
    }
}

#[test]
fn positions_are_those_of_the_original_after_surrogate_pairs() {
    let body = "😀😀 台灣 end";
    let index = index_of(&[("t😀", body)]);
    let hit = &index.search(&text("台湾"), 1).hits[0];
    assert_eq!(hit.body_at, Some(5));
    let marks = index.highlights(id(0), &text("台湾 END"), 10).unwrap();
    assert_eq!(marks.body, [5..7, 8..11]);
    let bytes = byte_ranges(body, &marks.body);
    assert_eq!(&body[bytes[0].clone()], "台灣");
    assert_eq!(&body[bytes[1].clone()], "end");
}

#[test]
#[allow(clippy::reversed_empty_ranges, clippy::single_range_in_vec_init)]
fn byte_ranges_at_the_borders() {
    let text = "a😀中";
    assert_eq!(
        byte_ranges(text, &[0..0, 0..1, 1..3, 3..4]),
        [0..0, 0..1, 1..5, 5..8]
    );
    // Half of a surrogate pair takes the whole character, also twice in a row.
    assert_eq!(byte_ranges(text, &[1..2, 2..3]), [1..5, 1..5]);
    // Past the end, backwards and out of order never panic.
    assert_eq!(byte_ranges(text, &[4..9, 100..usize::MAX]), [8..8, 8..8]);
    assert_eq!(byte_ranges(text, &[3..1]), [5..5]);
    assert_eq!(byte_ranges(text, &[3..4, 0..1]).len(), 2);
    assert_eq!(byte_ranges("", &[0..5]), [0..0]);
}
