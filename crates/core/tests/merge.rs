//! Two edited texts put together.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{rounds, Rng};
use fastnotes_core::merge::{compare, merge, overlay, Merged, Part};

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

fn line(text: &str) -> Part {
    Part::Line(text.into())
}

fn choice(first: Option<&str>, second: Option<&str>) -> Part {
    Part::Choice {
        first: first.map(String::from),
        second: second.map(String::from),
    }
}

/// Merges both ways round; the other way only the sides of each choice change places.
fn both_ways(base: &str, first: &str, second: &str, wanted: &[Part]) {
    let merged = merge(base, first, second).unwrap();
    assert_eq!(merged.0, wanted, "{base:?} {first:?} {second:?}");
    let swapped = wanted.iter().map(|part| match part.clone() {
        Part::Choice { first, second } => Part::Choice {
            first: second,
            second: first,
        },
        line => line,
    });
    let back = merge(base, second, first).unwrap();
    assert_eq!(
        back.0,
        swapped.collect::<Vec<_>>(),
        "{base:?} {second:?} {first:?}"
    );
}

/// The text with every choice taken from one side.
fn picked(merged: &Merged, first_side: bool) -> String {
    let lines = merged.0.iter().filter_map(|part| match part {
        Part::Line(line) => Some(line.as_str()),
        Part::Choice { first, second } => if first_side { first } else { second }.as_deref(),
    });
    lines.collect::<Vec<_>>().join("\n")
}

#[test]
fn replacements_that_overlap_but_start_apart_are_to_be_chosen() {
    both_ways("p\nq", "X", "p\nY", &[choice(Some("X"), Some("Y"))]);
    both_ways("p\nq\nr", "X", "p\nY\nr", &[choice(Some("X"), Some("Y"))]);
}

#[test]
fn the_same_written_over_overlapping_lines_is_there_once() {
    both_ways("p\nq", "X", "p\nX", &[line("X")]);
}

#[test]
fn a_range_of_which_the_first_line_was_moved_is_still_replaced() {
    both_ways(
        "標題 ^a\nq\nr\nz",
        "X\nz\n標題 ^a",
        "Y\nz",
        // Moved by one and deleted by the other is deleted.
        &[choice(Some("X"), Some("Y")), line("z")],
    );
    // The other one kept the moved line.
    both_ways(
        "標題 ^a\nq\nz",
        "X\nz\n標題 ^a",
        "標題 ^a\nY\nz",
        &[choice(Some("X"), Some("Y")), line("z"), line("標題 ^a")],
    );
}

#[test]
fn lines_put_into_a_replaced_range_are_no_conflict() {
    both_ways("p\nq", "X", "p\nZ\nq", &[line("X"), line("Z")]);
    // Nor is only deleting.
    both_ways("p\nq", "X", "p", &[line("X")]);
}

#[test]
fn all_of_one_side_gives_its_text() {
    let check = |base: &str, first: &str, second: &str, wanted: [&str; 2]| {
        for (a, b, wanted) in [
            (first, second, wanted),
            (second, first, [wanted[1], wanted[0]]),
        ] {
            let merged = merge(base, a, b).unwrap();
            let got = [picked(&merged, true), picked(&merged, false)];
            assert_eq!(got, wanted, "{merged:?}");
        }
    };
    let (base, first, second) = ("alpha beta\nq", "X", "alpha beta!\nY");
    check(base, first, second, [first, second]);
    check("p\nq", "X\nW", "Y\nZ", ["X\nW", "Y\nZ"]);
    // A line that one left alone and the other took out is gone whatever is chosen.
    check("p\nq", "X", "p\nY", ["X", "Y"]);
}

/// Lines that are never alike: every line of the base once, and each side writes its own.
/// So what each took out is plain to see, without the crate's own comparison.
#[test]
fn overlapping_replacements_always_leave_a_choice() {
    const BASE: [&str; 6] = ["a", "b", "c", "d", "e", "f"];
    fn side(rng: &mut Rng, base: &[&str], own: [&str; 2]) -> (String, Vec<bool>) {
        let mut lines = Vec::new();
        let mut replaced = vec![false; base.len()];
        // Since the last line that stayed.
        let (mut gone, mut wrote) = (Vec::new(), false);
        for at in 0..=base.len() {
            for _ in 0..rng.below(6).saturating_sub(3) {
                lines.push(own[rng.below(2)]);
                wrote = true;
            }
            if at < base.len() && rng.below(2) == 0 {
                gone.push(at);
                continue;
            }
            for old in gone.drain(..) {
                replaced[old] = wrote;
            }
            wrote = false;
            lines.extend(base.get(at));
        }
        (lines.join("\n"), replaced)
    }
    rounds(3_000, |rng| {
        let base = &BASE[..rng.below(BASE.len() + 1)];
        let (first, one) = side(rng, base, ["1", "2"]);
        let (second, other) = side(rng, base, ["3", "4"]);
        let base = base.join("\n");
        // A text without a line is one empty line, which counts as one of the base.
        if base.is_empty() || first.is_empty() || second.is_empty() {
            return;
        }
        let overlap = one.iter().zip(&other).any(|(a, b)| *a && *b);
        let merged = merge(&base, &first, &second).unwrap();
        let back = merge(&base, &second, &first).unwrap();
        let found = choices(&merged);
        let case = format!("{base:?} {first:?} {second:?}: {merged:?} {back:?}");
        assert_eq!(!found.is_empty(), overlap, "{case}");
        let swapped: Vec<_> = choices(&back).into_iter().map(|(a, b)| (b, a)).collect();
        assert_eq!(found, swapped, "{case}");
    });
}

#[test]
fn all_that_a_side_wrote_over_a_range_is_chosen_with_it() {
    // One replaced two ranges, and the other one replaced all of it with one line.
    both_ways(
        "p\nq\nr",
        "W\nq\nX",
        "X",
        &[choice(Some("W"), Some("X")), choice(Some("X"), None)],
    );
    both_ways(
        "p\nq\nr",
        "P\nq\nR",
        "X",
        &[choice(Some("P"), Some("X")), choice(Some("R"), None)],
    );
    for (first, second) in [("W\nq\nX", "X"), ("P\nq\nR", "X")] {
        let merged = merge("p\nq\nr", first, second).unwrap();
        assert_eq!(picked(&merged, false), second, "{merged:?}");
    }
    // What one wrote beyond the lines of the other goes with its side.
    both_ways(
        "p",
        "X\nW",
        "Y",
        &[choice(Some("X"), Some("Y")), choice(Some("W"), None)],
    );
}

#[test]
fn what_one_wrote_and_the_other_moved_is_there_twice() {
    let merged = merge("a ^k\nr", "r\na ^k", "a\nr\na").unwrap();
    let (one, other) = (picked(&merged, true), picked(&merged, false));
    for text in [&one, &other] {
        let count = text
            .split('\n')
            .filter(|line| line.starts_with('a'))
            .count();
        assert!(count >= 2, "{merged:?}");
    }
}

#[test]
fn the_same_text_written_by_both_in_a_replaced_place_is_no_choice() {
    let merged = merge("p\nq", "X\nY", "Z\nY").unwrap();
    assert_eq!(merged.0, [choice(Some("X"), Some("Z")), line("Y")]);
    let merged = merge("p\nq\nr", "X\nq\nY", "Z\nY").unwrap();
    assert!(!choices(&merged).iter().any(|(a, b)| a == b), "{merged:?}");
}

#[test]
fn what_replaced_a_line_that_the_other_one_changed_goes_with_its_side() {
    both_ways(
        "討論新版時程",
        "討論新版時程表",
        "取消",
        &[
            choice(None, Some("取消")),
            choice(Some("討論新版時程表"), None),
        ],
    );
    // Also if the changed line went elsewhere.
    let merged = merge(
        "甲甲甲甲 ^a\n乙乙乙乙",
        "乙乙乙乙\n甲甲甲甲改 ^a",
        "W\n乙乙乙乙",
    );
    let merged = merged.unwrap();
    assert!(!picked(&merged, true).contains('W'), "{merged:?}");
    // Laid over, it stays a plain line.
    let merged = overlay("討論新版時程", "討論新版時程表", "取消").unwrap();
    assert!(merged.0.contains(&line("取消")), "{merged:?}");
}

/// Long lines of which each side changes a few signs or writes others in their place, so
/// that what each did is known.
#[test]
fn all_of_one_side_has_nothing_that_the_other_wrote_over_a_line_both_touched() {
    const BASE: [&str; 5] = ["甲甲甲甲", "乙乙乙乙", "丙丙丙丙", "丁丁丁丁", "戊戊戊戊"];
    struct Did {
        text: String,
        changed: Vec<bool>,
        /// The lines of the base that each range took out, and what it wrote there.
        gaps: Vec<(Vec<usize>, Vec<String>)>,
    }
    fn side(rng: &mut Rng, base: &[&str], who: &str) -> Did {
        let mut lines = Vec::new();
        let mut changed = Vec::new();
        let mut gaps = Vec::new();
        let (mut gone, mut wrote, mut count) = (Vec::new(), Vec::new(), 0);
        for at in 0..=base.len() {
            for _ in 0..rng.below(5).saturating_sub(2) {
                count += 1;
                wrote.push(format!("{who}{count}"));
                lines.extend(wrote.last().cloned());
            }
            let kind = rng.below(3);
            if at < base.len() && kind == 0 {
                gone.push(at);
                changed.push(false);
                continue;
            }
            if !gone.is_empty() && !wrote.is_empty() {
                gaps.push((gone.clone(), wrote.clone()));
            }
            gone.clear();
            wrote.clear();
            if let Some(line) = base.get(at) {
                changed.push(kind == 1);
                let sign = if kind == 1 { who } else { "" };
                lines.push(format!("{line}{sign}"));
            }
        }
        Did {
            text: lines.join("\n"),
            changed,
            gaps,
        }
    }
    rounds(3_000, |rng| {
        let base = &BASE[..1 + rng.below(BASE.len())];
        let (first, second) = (side(rng, base, "1"), side(rng, base, "2"));
        let base = base.join("\n");
        // A text without a line is one empty line, which is a line that was written.
        if first.text.is_empty() || second.text.is_empty() {
            return;
        }
        let merged = merge(&base, &first.text, &second.text).unwrap();
        let case = format!("{base:?} {:?} {:?}: {merged:?}", first.text, second.text);
        for (side, own, other) in [(true, &first, &second), (false, &second, &first)] {
            let got = picked(&merged, side);
            for (gone, wrote) in &other.gaps {
                let touched = gone.iter().any(|old| {
                    own.changed[*old] || own.gaps.iter().any(|(mine, _)| mine.contains(old))
                });
                for line in wrote.iter().filter(|_| touched) {
                    assert!(!got.split('\n').any(|l| l == line), "{line} {case}");
                }
            }
        }
    });
}

#[test]
fn laying_one_over_the_other_drops_no_extra_line() {
    let merged = overlay("p\nq", "X", "Y\nZ").unwrap();
    assert_eq!(merged.0, [choice(Some("X"), Some("Y")), line("Z")]);
}

/// Every part with its sides in order; where lines were added at the same place their
/// order is that of the sides, so only what is there counts.
fn sorted(merged: &Merged, swapped: bool) -> Vec<(Option<String>, Option<String>, bool)> {
    let mut parts: Vec<_> = merged
        .0
        .iter()
        .map(|part| match part.clone() {
            Part::Line(line) => (Some(line), None, false),
            Part::Choice { first, second } if swapped => (second, first, true),
            Part::Choice { first, second } => (first, second, true),
        })
        .collect();
    parts.sort();
    parts
}

#[test]
fn all_of_one_side_has_all_that_it_added() {
    rounds(3_000, |rng| {
        let base = some_text(rng);
        let (first, second) = (edited(rng, &base), edited(rng, &base));
        let merged = merge(&base, &first, &second).unwrap();
        let back = merge(&base, &second, &first).unwrap();
        let case = format!("{base:?} {first:?} {second:?}: {merged:?} {back:?}");
        let count = |text: &str, line: &str| text.split('\n').filter(|l| *l == line).count();
        for (side, own) in [(true, &first), (false, &second)] {
            let got = picked(&merged, side);
            for line in own.split('\n') {
                let added = count(own, line).saturating_sub(count(&base, line));
                assert!(count(&got, line) >= added, "{line:?} {case}");
            }
        }
        // Lines that both moved are where the first one put them.
        assert_eq!(sorted(&merged, false), sorted(&back, true), "{case}");
        assert!(!choices(&merged).iter().any(|(a, b)| a == b), "{case}");
    });
}

#[test]
fn editing_a_long_line_opposite_a_deletion_checks_both_ends() {
    for (start, changed, end) in [(0, 201, 202), (0, 400, 400), (30, 401, 371), (401, 401, 0)] {
        let before = "頭".repeat(start);
        let after = "尾".repeat(end);
        let old = format!("{before}{}{after}", "甲".repeat(changed));
        let new = format!("{before}{}{after}", "乙".repeat(changed));
        both_ways(
            &format!("{old}\n保留"),
            &format!("{new}\n保留"),
            "保留",
            &[choice(Some(&new), None), line("保留")],
        );
    }
    // A common prefix can also be less than half, even when the first 400 agree.
    let old = format!("{}{}\n保留", "頭".repeat(400), "甲".repeat(401));
    let new = format!("{}{}\n保留", "頭".repeat(400), "乙".repeat(401));
    assert_eq!(text(&old, &new, "保留"), new);
    assert_eq!(text(&old, "保留", &new), new);
}

#[test]
fn naming_an_empty_line_counts_as_an_edit_opposite_a_deletion() {
    both_ways(
        "\n保留",
        "^a\n保留",
        "保留",
        &[choice(Some("^a"), None), line("保留")],
    );
}

#[test]
fn a_name_given_by_one_does_not_double_a_line() {
    let (named, more) = ("買牛奶 ^a", "買牛奶和蛋");
    both_ways("買牛奶", named, "買牛奶", &[line(named)]);
    let merged = merge("買牛奶", named, more).unwrap();
    assert_eq!(merged.0, [choice(Some(named), Some(more))]);
    let merged = merge("買牛奶", more, named).unwrap();
    assert_eq!(merged.0, [choice(Some(more), Some(named))]);
    both_ways(
        "頭\n買牛奶",
        "頭\n買牛奶 ^a",
        "頭",
        &[line("頭"), choice(Some(named), None)],
    );
    let other = "買牛奶 ^b";
    let merged = merge("買牛奶", named, other).unwrap();
    assert_eq!(merged.0, [choice(Some(named), Some(other))]);
    let merged = merge("買牛奶", other, named).unwrap();
    assert_eq!(merged.0, [choice(Some(other), Some(named))]);
    // A name that the other text has elsewhere is followed there.
    both_ways(
        "買牛奶\n其他 ^a",
        "買牛奶 ^a\n其他",
        "買牛奶\n其他 ^a",
        &[line("買牛奶 ^a"), line("其他")],
    );
    assert_eq!(compare("買牛奶", "買牛奶 ^a").unwrap(), (1, 1));
}
