//! What is read from a note: its lines of work, their logs and their headings.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::{Duration, Instant};

use common::*;
use fastnotes_core::syntax::{Document, Due, Repeat};
use fastnotes_work::{Light, LogState, NoteKind, NoteWork, TeamSnapshot};

#[test]
fn every_kind_of_line_is_read_with_its_fields() {
    let text = format!(
        "## Topic [[n:{BOB}]] ^h\n\
         - [ ] **a** @{ann} due:2027-01 limit:2027-02-01 proj:{bob} focus:{boss} rep:monthly by:{ann} ^t\n\
         - [x] b done:2026-12-24\n\
         - [!decision] c replaces:^old by:{ann} ^d\n\
         - [!risk] d\n\
         - [!milestone] e on:2027-01-10 ^m\n\
         - [!log] loose k:note",
        ann = person(ANN),
        bob = person(BOB),
        boss = person(BOSS),
    );
    let note = read(&text);
    let [a, b] = &note.tasks[..] else {
        panic!("{:?}", note.tasks)
    };
    assert_eq!((a.at.line, a.at.anchor), (1, Some(anchor("t"))));
    assert_eq!(a.at.text, "a");
    assert_eq!((a.assignee, a.by), (Some(ANN), Some(ANN)));
    assert_eq!(a.due, Due::parse("2027-01"));
    assert!(a.limit.is_some());
    assert_eq!((a.project, a.focus), (Some(BOB), Some(BOSS)));
    assert_eq!((a.repeat, a.done), (Some(Repeat::Monthly), false));
    assert_eq!(a.heading, Some(0));
    assert_eq!((b.done, b.done_on), (true, Some(today())));
    assert_eq!(note.decisions[0].replaces, Some(anchor("old")));
    assert_eq!(note.decisions[0].by, Some(ANN));
    assert_eq!(note.risks[0].at.text, "d");
    assert_eq!(note.milestones[0].on, Some(day("2027-01-10")));
    let heading = &note.headings[0];
    assert_eq!((heading.level, &heading.links[..]), (2, &[BOB][..]));
    assert_eq!(heading.at.text, "Topic \u{fffc}");
    assert_eq!(note.loose_logs.len(), 1);
}

#[test]
fn the_caller_says_what_kind_of_note_it_is() {
    let kind = NoteKind::Goal {
        from: 2026,
        to: None,
        light: Some(Light::Red),
        reason: "late".into(),
        updated: Some(today()),
    };
    let document = Document::parse(String::new()).unwrap();
    let note = NoteWork::read(NOTE, kind.clone(), "goal", &document);
    assert_eq!(
        (note.id, note.kind, note.title.as_str()),
        (NOTE, kind, "goal")
    );
}

/// The texts of the logs of each task.
fn logs(text: &str) -> Vec<Vec<String>> {
    read(text)
        .tasks
        .iter()
        .map(|task| task.logs.iter().map(|log| log.at.text.clone()).collect())
        .collect()
}

#[test]
fn logs_are_the_items_one_level_below_their_task() {
    assert_eq!(
        logs("- [ ] a\n  - [!log] 1\n  - [ ] sub\n    - [!log] 2\n  - [!log] 3\n  - note\n    - [!log] no\n  - [!log] 4"),
        [vec!["1", "3", "4"], vec!["2"]]
    );
    // An item at the level of the task, or above, ends it.
    assert_eq!(logs("- [ ] a\n- b\n  - [!log] no"), [Vec::<String>::new()]);
    assert_eq!(
        logs("  - [ ] a\n- b\n    - [!log] no"),
        [Vec::<String>::new()]
    );
    for end in ["", "text", "# h", "> q", "```\n```"] {
        let text = format!("- [ ] a\n  - [!log] 1\n{end}\n  - [!log] no");
        assert_eq!(logs(&text), [vec!["1"]], "{end:?}");
    }
    // Two levels below is not a log of the task.
    assert_eq!(logs("- [ ] a\n    - [!log] no"), [Vec::<String>::new()]);
}

#[test]
fn logs_nest_down_to_the_deepest_level() {
    let mut text = String::new();
    for depth in 0..31 {
        text.push_str(&format!("{}- [ ] t{depth}\n", "  ".repeat(depth)));
    }
    text.push_str(&format!("{}- [!log] deep", "  ".repeat(31)));
    let found = logs(&text);
    assert_eq!(found.len(), 31);
    assert_eq!(found[30], ["deep"]);
    assert!(found[..30].iter().all(Vec::is_empty));
}

#[test]
fn twenty_thousand_logs_under_one_task_are_quick() {
    let mut text = String::from("- [ ] a");
    for number in 0..19_999 {
        text.push_str(&format!("\n  - [!log] x k:help ^l{number}"));
    }
    let started = Instant::now();
    let names: Vec<String> = (0..19_999).map(|number| format!("l{number}")).collect();
    let signed: Vec<_> = names.iter().map(|name| (name.as_str(), ANN)).collect();
    let snapshot = team(&text, &signed);
    let state = snapshot.state(NOTE, 0, today()).unwrap();
    assert_eq!(state.logs.len(), 19_999);
    // Generous, for a debug build on a busy machine; quadratic work takes far longer.
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn random_notes_never_panic_and_read_the_same_twice() {
    let pieces = [
        "- [ ] ",
        "- [x] ",
        "  ",
        "- [!log] ",
        "- [!decision] ",
        "# ",
        "- ",
        "a",
        " ",
        "\n",
        " k:wait",
        " k:due",
        " to:\"x\"",
        " pct:5",
        " from:tbd",
        " until:2027-01",
        " ^a",
        " on:2026-01-01",
        " due:2026-12",
        "```",
        "[[n:",
        "|",
        "中",
        "*",
    ];
    let mut seed = 1_u64;
    let mut below = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for _ in 0..500 {
        let text: String = (0..below(60))
            .map(|_| pieces[below(pieces.len())])
            .collect();
        let Ok(document) = Document::parse(text) else {
            continue;
        };
        let once = NoteWork::read(NOTE, NoteKind::Plain, "", &document);
        let twice = NoteWork::read(NOTE, NoteKind::Plain, "", &document);
        assert_eq!(once, twice);
        let mut snapshot = team("", &[]);
        snapshot.replace(once, signatures(&[("a", ANN)]));
        for task in 0..twice.tasks.len() {
            assert!(snapshot.state(NOTE, task, today()).is_some());
            snapshot.progress_before(NOTE, task, today());
        }
    }
}

#[test]
fn a_changed_note_keeps_no_old_signature() {
    let text = "- [ ] a\n  - [!log] x k:help ^h";
    let mut snapshot = team(text, &[("h", ANN)]);
    let states = |snapshot: &TeamSnapshot| snapshot.state(NOTE, 0, today()).unwrap().logs;
    assert_eq!(states(&snapshot), [LogState::Used]);
    snapshot.replace(
        read("- [ ] a\n  - [!log] changed k:help ^h"),
        signatures(&[]),
    );
    assert_eq!(states(&snapshot), [LogState::Unverified]);
}

#[test]
fn a_name_that_any_other_line_has_vouches_for_no_log() {
    for other in ["- [ ] b ^h", "# title ^h", "text ^h", "- [!decision] d ^h"] {
        let text = format!("- [ ] a\n  - [!log] x k:help ^h\n{other}");
        let found = state(&text, &[("h", ANN)]);
        assert_eq!(found.logs, [LogState::Unverified], "{other}");
    }
}
