//! Borders, hostile input and replacing notes.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// One highlighted range is a list with one range in it.
#![allow(clippy::single_range_in_vec_init)]

mod common;

use std::time::{Duration, Instant};

use common::{entry, found, id, index_of, text};
use fastnotes_core::search::{Index, Results};

#[test]
fn empty_index_limit_zero_and_large_limit() {
    let empty = Index::new();
    assert_eq!(empty.search(&text("a"), 10), Results::default());
    assert_eq!(empty.title_marks(id(0), &text("a"), 10), None);

    let index = index_of(&[("", ""), ("a", "a")]);
    let none = index.search(&text(""), 0);
    assert_eq!((none.total, none.hits.len()), (2, 0));
    let all = index.search(&text(""), usize::MAX);
    assert_eq!((all.total, all.hits.len()), (2, 2));
    assert_eq!(found(&index, "a"), [id(1)]);
}

#[test]
fn a_note_of_four_mebibytes() {
    let body = format!("{}needle", "甲".repeat(4 * 1024 * 1024 / 3));
    let index = index_of(&[("big", &body), ("", "")]);
    let hit = &index.search(&text("NEEDLE"), 5).hits[0];
    assert_eq!(hit.body_at, Some(4 * 1024 * 1024 / 3));
}

/// Generous enough for a debug build on a busy machine, far below what a quadratic loop needs.
fn quickly(what: &str, run: impl FnOnce()) {
    let start = Instant::now();
    run();
    let took = start.elapsed();
    assert!(took < Duration::from_secs(20), "{what} took {took:?}");
}

#[test]
fn repeated_bytes_stay_fast() {
    // U+4E4E is the bytes 4E 4E, so a hit can start at every byte.
    let body = "\u{4E4E}".repeat(2_000_000);
    // In the title too, which is what gets marked.
    let index = index_of(&[(&body, &body)]);
    let long = "\u{4E4E}".repeat(1000);
    quickly("4E4E", || {
        assert!(found(&index, &format!("{long}甲")).is_empty());
        assert!(found(&index, &format!("甲{long}")).is_empty());
        assert_eq!(found(&index, &long), [id(0)]);
        let marks = index.title_marks(id(0), &text(&long), 5).unwrap();
        assert_eq!(marks, [0..2_000_000]);
    });
}

#[test]
fn hits_at_odd_bytes_only_stay_fast() {
    // In bytes, "\u{4100}" repeated is 00 41 00 41: "A" (41 00) is there, but only between units.
    let mut body = "\u{4100}".repeat(2_000_000);
    let needle = "A".repeat(1000);
    let mut index = Index::new();
    index.put(entry(0, "", &body));
    quickly("odd", || assert!(found(&index, &needle).is_empty()));

    body.push_str(&needle);
    index.put(entry(0, "", &body));
    quickly("odd then real", || {
        let results = index.search(&text(&needle), 1);
        assert_eq!(results.hits[0].body_at, Some(2_000_000));
    });
}

#[test]
fn many_terms() {
    let index = index_of(&[("", &"ab ".repeat(1000))]);
    let query: String = (0..2000).map(|n| format!("{n} ")).collect();
    assert!(found(&index, &query).is_empty());
}

#[test]
fn replacing_one_note_changes_only_that_note() {
    let mut index = index_of(&[("one", "red"), ("two", "red"), ("three", "red")]);
    index.put(entry(1, "two", "blue"));
    assert_eq!(index.len(), 3);
    assert_eq!(found(&index, "red"), [id(2), id(0)]);
    assert_eq!(found(&index, "blue"), [id(1)]);

    index.remove(id(0));
    index.remove(id(0));
    assert_eq!(index.len(), 2);
    assert_eq!(found(&index, "red"), [id(2)]);
    assert_eq!(found(&index, "blue"), [id(1)]);

    index.put(entry(0, "one", "red"));
    assert_eq!(found(&index, "red"), [id(2), id(0)]);
}
