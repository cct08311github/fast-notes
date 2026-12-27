//! Two edited texts put together.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{rounds, Rng};
use fastnotes_core::merge::{compare, merge, Merged, Part};

fn text(base: &str, first: &str, second: &str) -> String {
    let merged = merge(base, first, second).unwrap();
    merged.text().unwrap_or_else(|| panic!("{merged:?}"))
}

fn choices(merged: &Merged) -> Vec<(Option<&str>, Option<&str>)> {
    let parts = merged.0.iter().filter_map(|part| match part {
        Part::Choice { first, second } => Some((first.as_deref(), second.as_deref())),
        Part::Line(_) => None,
    });
    parts.collect()
}

#[test]
fn what_only_one_changed_is_taken() {
    let base = "# 週會\n第一點\n第二點\n第三點";
    assert_eq!(
        text(
            base,
            "# 週會\n第一點改\n第二點\n第三點",
            "# 週會\n第一點\n第二點\n第三點改"
        ),
        "# 週會\n第一點改\n第二點\n第三點改"
    );
    // One changed a line next to which the other one added some.
    assert_eq!(
        text(
            base,
            "# 週會\n第一點改\n第二點\n第三點",
            "# 週會\n第一點\n新的\n第二點\n第三點"
        ),
        "# 週會\n第一點改\n新的\n第二點\n第三點"
    );
    assert_eq!(
        text(
            base,
            "# 週會\n第二點\n第三點",
            "# 週會\n第一點\n第二點\n第三點\n第四點"
        ),
        "# 週會\n第二點\n第三點\n第四點"
    );
}

#[test]
fn lines_added_at_the_same_place_are_all_kept() {
    assert_eq!(text("頭\n尾", "頭\n甲\n尾", "頭\n乙\n尾"), "頭\n甲\n乙\n尾");
    // What both added is there once.
    assert_eq!(
        text("頭\n尾", "頭\n甲\n尾", "頭\n甲\n乙\n尾"),
        "頭\n甲\n乙\n尾"
    );
    assert_eq!(text("", "甲", "甲"), "甲");
}

#[test]
fn differences_are_counted_by_line() {
    let count = |a, b| compare(a, b).unwrap();
    assert_eq!(count("a\nb\nc", "a\nb\nc"), (0, 0));
    assert_eq!(count("a\nb\nc", "a\nx\ny\nc"), (2, 1));
    assert_eq!(count("", "a"), (1, 1));
    assert_eq!(count("討論新版時程", "不見了，討論新版時程"), (1, 1));
    // A named line that went elsewhere is still there.
    assert_eq!(count("- [ ] a ^k\nb\nc", "b\nc\n- [ ] a ^k"), (0, 0));
}

#[test]
fn a_line_that_both_changed_is_to_be_chosen() {
    let base = "- [ ] 寄報告 due:2026-01-05 ^a1\n完";
    let first = "- [x] 寄報告 due:2026-01-05 done:2026-01-04 ^a1\n完";
    let second = "- [ ] 寄報告 due:2026-01-09 ^a1\n完";
    let merged = merge(base, first, second).unwrap();
    assert_eq!(merged.text(), None);
    let lines = |text: &'static str| text.lines().next();
    assert_eq!(choices(&merged), [(lines(first), lines(second))]);
    // Deleted by one and changed by the other: nothing is lost without asking.
    let merged = merge(base, "完", second).unwrap();
    assert_eq!(choices(&merged), [(None, lines(second))]);
    assert_eq!(text(base, "完", base), "完");
}

#[test]
fn a_named_line_is_followed_to_its_new_place() {
    let base = "- 甲 ^a1\n- 乙 ^b1\n- 丙 ^c1";
    let moved = "- 乙 ^b1\n- 丙 ^c1\n- 甲 ^a1";
    let changed = "- 全部改寫 ^a1\n- 乙 ^b1\n- 丙 ^c1";
    let both = "- 乙 ^b1\n- 丙 ^c1\n- 全部改寫 ^a1";
    assert_eq!(text(base, moved, changed), both);
    assert_eq!(text(base, changed, moved), both);
    assert_eq!(text(base, moved, moved), moved);
    // Both moved it: once, where the first one put it.
    let other = "- 乙 ^b1\n- 甲 ^a1\n- 丙 ^c1";
    assert_eq!(text(base, moved, other).matches("甲").count(), 1);
    // The same name on two lines is no name.
    let twice = "- 甲 ^a1\n- 甲 ^a1\n- 乙 ^b1";
    assert_eq!(
        text(twice, twice, "- 甲 ^a1\n- 乙 ^b1"),
        "- 甲 ^a1\n- 乙 ^b1"
    );
}

/// A text of few different lines, so that they repeat.
fn some_text(rng: &mut Rng) -> String {
    let lines = (0..rng.below(12)).map(|_| some_line(rng));
    lines.collect::<Vec<_>>().join("\n")
}

fn some_line(rng: &mut Rng) -> String {
    let words = ["", "甲", "甲乙丙丁", "甲乙丙", "```", "- 項目", "- [ ] 事"];
    let word = words[rng.below(words.len())];
    match rng.below(3) {
        0 if !word.is_empty() => format!("{word} ^{}", ["a", "b", "c", "d"][rng.below(4)]),
        _ => word.into(),
    }
}

fn edited(rng: &mut Rng, text: &str) -> String {
    let mut lines: Vec<String> = text.split('\n').map(String::from).collect();
    for _ in 0..rng.below(4) {
        let at = rng.below(lines.len() + 1);
        match rng.below(4) {
            0 => lines.insert(at, some_line(rng)),
            1 if at < lines.len() => drop(lines.remove(at)),
            2 if at < lines.len() => lines[at].insert(0, '改'),
            _ if at < lines.len() => {
                let line = lines.remove(at);
                lines.insert(rng.below(lines.len() + 1), line);
            }
            _ => {}
        }
    }
    lines.join("\n")
}

#[test]
fn what_must_hold_for_any_texts() {
    rounds(3_000, |rng| {
        let base = some_text(rng);
        let (first, second) = (edited(rng, &base), edited(rng, &base));
        // Without a change on the other side it is the changed text, byte for byte.
        assert_eq!(text(&base, &base, &second), second, "{base:?}");
        assert_eq!(text(&base, &first, &base), first, "{base:?}");
        assert_eq!(text(&base, &first, &first), first, "{base:?}");
        // Every line that one of them wrote is somewhere.
        let merged = merge(&base, &first, &second).unwrap();
        let there = |line: &str| {
            merged.0.iter().any(|part| match part {
                Part::Line(text) => text == line,
                Part::Choice { first, second } => [first, second]
                    .into_iter()
                    .flatten()
                    .any(|text| text == line),
            })
        };
        for line in first.split('\n').chain(second.split('\n')) {
            let old = base.split('\n').any(|other| other == line);
            assert!(
                old || there(line),
                "{line:?} of {base:?} {first:?} {second:?}: {merged:?}"
            );
        }
        // The other way round there is as much to choose.
        let back = merge(&base, &second, &first).unwrap();
        assert_eq!(
            choices(&merged).len(),
            choices(&back).len(),
            "{base:?} {first:?} {second:?}: {merged:?} {back:?}"
        );
    });
}

#[test]
fn what_both_wrote_in_place_of_a_line_is_to_be_chosen() {
    let merged = merge(
        "頭\n預算維持原案\n尾",
        "頭\n甲：全部刪減\n尾",
        "頭\n乙：加倍編列\n尾",
    );
    let merged = merged.unwrap();
    assert_eq!(merged.text(), None);
    let both = (Some("甲：全部刪減"), Some("乙：加倍編列"));
    assert_eq!(choices(&merged), [both]);
}

/// Each line that is sure is so only once the one before it is.
#[test]
fn texts_in_which_parts_are_within_parts_are_done_in_little_room() {
    let base: Vec<String> = (0..9_900)
        .flat_map(|n| [format!("u{}", n + 1), format!("u{n}")])
        .collect();
    let first: Vec<String> = (0..9_900)
        .flat_map(|n| [format!("p{n}"), format!("u{n}")])
        .collect();
    let (base, first) = (base.join("\n"), first.join("\n"));
    let small = std::thread::Builder::new().stack_size(256 << 10);
    let work = move || {
        let start = std::time::Instant::now();
        assert_eq!(text(&base, &first, &base), first);
        compare(&base, &first).unwrap();
        assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
    };
    small.spawn(work).unwrap().join().unwrap();
}

#[test]
fn the_longest_texts_take_no_time() {
    let line = |n: usize| {
        if n.is_multiple_of(3) {
            "同一行".into()
        } else {
            format!("第 {n} 行")
        }
    };
    let base: Vec<String> = (0..19_000).map(line).collect();
    let mut first = base.clone();
    first.rotate_left(500);
    let second: Vec<String> = base.iter().rev().cloned().collect();
    let start = std::time::Instant::now();
    merge(&base.join("\n"), &first.join("\n"), &second.join("\n")).unwrap();
    let same = "同\n".repeat(19_000);
    merge(&same, &same.replacen("同\n", "", 700), &format!("{same}同")).unwrap();
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
}
