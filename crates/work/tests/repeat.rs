//! Repeating work of `docs/work.md` section 4.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use fastnotes_core::syntax::{Document, Due, Repeat};
use fastnotes_work::repeat::{next, next_anchor, next_due, next_line, Rule};

fn due(text: &str) -> Due {
    Due::parse(text).unwrap()
}

#[test]
fn the_next_date() {
    use Repeat::*;
    let cases = [
        ("2026-12-31", Weekly, 31, Some("2027-01-07")),
        ("2028-02-23", Weekly, 23, Some("2028-03-01")),
        ("2026-12-15", Monthly, 15, Some("2027-01-15")),
        ("2027-01-31", Monthly, 31, Some("2027-02-28")),
        ("2027-02-28", Monthly, 31, Some("2027-03-31")),
        ("2028-01-31", Monthly, 31, Some("2028-02-29")),
        ("2026-11-30", Quarterly, 30, Some("2027-02-28")),
        ("2027-08-31", Halfyearly, 31, Some("2028-02-29")),
        ("2028-02-29", Yearly, 29, Some("2029-02-28")),
        ("2031-02-28", Yearly, 29, Some("2032-02-29")),
        ("2027-12", Monthly, 1, Some("2028-01")),
        ("2027-11", Quarterly, 1, Some("2028-02")),
        ("2027-07", Halfyearly, 1, Some("2028-01")),
        ("2027-07", Yearly, 1, Some("2028-07")),
        ("2027-07", Weekly, 1, None),
        ("tbd", Monthly, 1, None),
        ("9999-12-31", Weekly, 31, None),
        ("9999-12", Monthly, 1, None),
    ];
    for (from, repeat, day_of_origin, expected) in cases {
        let found = next_due(due(from), repeat, day_of_origin);
        assert_eq!(found, expected.map(due), "{from} {repeat}");
    }
}

// The expected names come from a separate BLAKE3 written for this purpose.
#[test]
fn the_name_of_the_next_line() {
    let cases = [
        ("a1", "2026-12-31", "excct53e2l"),
        ("a1", "2027-01-07", "sxprmcturx"),
        ("a1", "2027-02", "i5ezyhue6s"),
        ("abcdefghij", "2028-02-29", "hkz2sap2mt"),
    ];
    for (origin, date, expected) in cases {
        let found = next_anchor(anchor(origin), due(date));
        assert_eq!(found, Some(anchor(expected)), "{origin} {date}");
    }
    assert_eq!(next_anchor(anchor("a1"), Due::Undecided), None);
}

fn rule(name: &str, date: &str) -> Rule {
    Rule {
        anchor: anchor(name),
        original_due: Some(due(date)),
    }
}

#[test]
fn a_short_month_does_not_move_later_ones() {
    let root = rule("t1", "2027-01-31");
    let second = next(&root, Repeat::Monthly, &[]).unwrap();
    assert_eq!(second.due, due("2027-02-28"));
    assert_eq!(second.anchor, anchor("e5e7jnmuqu"));
    let second = rule(second.anchor.as_str(), "2027-02-28");
    let third = next(&second, Repeat::Monthly, &[second, root]).unwrap();
    assert_eq!(third.due, due("2027-03-31"));
    assert_eq!(third.anchor, anchor("ubgwp4mu3o"));
}

#[test]
fn without_its_origin_a_task_is_its_own() {
    let second = rule("e5e7jnmuqu", "2027-02-28");
    let third = next(&second, Repeat::Monthly, &[second]).unwrap();
    assert_eq!(third.due, due("2027-03-28"));
}

#[test]
fn no_dated_deadline_gives_nothing() {
    let mut task = rule("t1", "tbd");
    assert_eq!(next(&task, Repeat::Monthly, &[]), None);
    task.original_due = None;
    assert_eq!(next(&task, Repeat::Monthly, &[]), None);
}

#[test]
fn the_next_line_keeps_the_words_and_starts_fresh() {
    let p = person(ANN);
    let old = format!(
        "  * [x]  报告 **A** @{p} due:2027-01-31 limit:2027-03 rep:monthly done:2027-04-01 by:{p} ^t1"
    );
    let document = Document::parse(old).unwrap();
    let found = next(&rule("t1", "2027-01-31"), Repeat::Monthly, &[]).unwrap();
    let line = next_line(document.text(), &document.lines()[0], &found);
    assert_eq!(
        line,
        format!("  * [ ]  报告 **A** @{p} due:2027-02-28 rep:monthly by:{p} ^e5e7jnmuqu")
    );
}
