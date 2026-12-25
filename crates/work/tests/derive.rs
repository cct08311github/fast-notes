//! One test for each row of the derivation table and each detail rule of
//! `docs/work.md` section 2.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use fastnotes_core::syntax::Due;
use fastnotes_work::{LogState, Waiting};

/// A task of Ann with the given logs below it.
fn task(logs: &[&str]) -> String {
    let mut text = format!("- [ ] do @{} ^t", person(ANN));
    for log in logs {
        text.push_str("\n  - [!log] ");
        text.push_str(log);
    }
    text
}

fn ann(names: &[&'static str]) -> Vec<(&'static str, fastnotes_core::id::Id)> {
    names.iter().map(|name| (*name, ANN)).collect()
}

fn waiting(logs: &[&str]) -> Waiting {
    state(&task(logs), &ann(&["a", "b", "c"])).waiting
}

#[test]
fn the_last_wait_help_resume_or_reopen_decides_waiting() {
    let wait = "x k:wait on:2026-12-20 to:\"audit\" ^a";
    let on = Waiting::On {
        to: "audit".into(),
        since: Some(day("2026-12-20")),
    };
    let help = "x k:help on:2026-12-21 ^b";
    let manager = Waiting::Manager {
        since: Some(day("2026-12-21")),
    };
    assert_eq!(waiting(&[]), Waiting::No);
    assert_eq!(waiting(&[wait]), on);
    assert_eq!(waiting(&[wait, help]), manager);
    assert_eq!(waiting(&[help, wait, "x k:note ^c"]), on);
    assert_eq!(waiting(&[wait, "x k:resume ^c"]), Waiting::No);
    assert_eq!(waiting(&[help, "x k:reopen ^c"]), Waiting::No);
    // Lines decide the order, not their dates.
    assert_eq!(waiting(&[help, wait]), on);
}

#[test]
fn a_finished_task_waits_for_nothing() {
    let text = task(&["x k:help ^a"]).replace("- [ ]", "- [x]");
    let state = state(&text, &ann(&["a"]));
    assert_eq!(state.waiting, Waiting::No);
    assert!(!state.manager_replied && !state.overdue);
}

#[test]
fn the_manager_has_replied_until_the_assignee_adds_a_note_or_asks_again() {
    let replied = |logs: &[&str], signed: &[(&str, fastnotes_core::id::Id)]| {
        state(&task(logs), signed).manager_replied
    };
    let signed = [("a", ANN), ("b", BOSS), ("c", ANN), ("d", BOB)];
    let (help, reply) = ("x k:help ^a", "x k:reply ^b");
    assert!(!replied(&[help], &signed));
    assert!(replied(&[help, reply], &signed));
    assert!(!replied(&[reply, help], &signed));
    assert!(!replied(&[reply], &signed));
    assert!(!replied(&[help, "x k:reply ^d"], &signed));
    assert!(!replied(&[help, reply, "x k:note ^c"], &signed));
    assert!(!replied(&[help, reply, "x k:help ^c"], &signed));
    assert!(replied(&[help, reply, "x k:note ^d"], &signed));
    assert!(replied(&[help, "x k:note ^c", reply], &signed));
}

#[test]
fn the_original_deadline_is_the_first_from_or_else_the_current_one() {
    let original = |due: &str, logs: &[&str]| {
        let text = task(logs).replace(" ^t", &format!(" {due} ^t"));
        state(&text, &ann(&["a", "b", "c"])).original_due
    };
    let due = |text| Due::parse(text);
    assert_eq!(original("due:2027-01-01", &[]), due("2027-01-01"));
    assert_eq!(original("", &[]), None);
    let moves = [
        "x k:due until:2026-12-01 ^a",
        "x k:due from:2026-12 until:tbd ^b",
        "x k:due from:tbd until:2027-01-01 ^c",
    ];
    assert_eq!(original("due:2027-01-01", &moves), due("2026-12"));
    // A cancelled deadline has only `from:`.
    assert_eq!(original("", &["x k:due from:tbd ^a"]), due("tbd"));
}

#[test]
fn overdue_is_open_and_due_before_today() {
    let overdue = |fields: &str| {
        let text = format!("- [ ] do {fields}");
        state(&text, &[]).overdue
    };
    assert!(overdue("due:2026-12-23"));
    assert!(!overdue("due:2026-12-24"));
    assert!(overdue("due:2026-11"));
    assert!(!overdue("due:2026-12"));
    assert!(!overdue("due:tbd"));
    assert!(!overdue(""));
    // The limit is shown but does not count, even when it is earlier.
    assert!(!overdue("due:2027-01-01 limit:2026-01-01"));
    assert!(!state("- [x] do due:2026-01-01", &[]).overdue);
    let on_new_year = team("- [ ] do due:2026-12", &[]).state(NOTE, 0, day("2027-01-01"));
    assert!(on_new_year.unwrap().overdue);
}

#[test]
fn progress_is_the_last_percentage_in_line_order() {
    let text = task(&[
        "x k:note on:2026-12-01 pct:20 ^a",
        "x k:note on:2026-12-10 pct:60 ^b",
        "x k:note on:2026-12-11 ^c",
        "x k:note pct:40 ^d",
    ]);
    let snapshot = team(&text, &ann(&["a", "b", "c", "d"]));
    let progress = snapshot.state(NOTE, 0, today()).unwrap().progress;
    assert_eq!(progress.map(|p| p.get()), Some(40));
    let before = |start| {
        snapshot
            .progress_before(NOTE, 0, day(start))
            .map(|p| p.get())
    };
    assert_eq!(before("2026-12-01"), None);
    assert_eq!(before("2026-12-10"), Some(20));
    // A log without a date belongs to no period.
    assert_eq!(before("2027-01-01"), Some(60));
}

#[test]
fn completion_assignee_and_deadline_come_from_the_task_line() {
    let logs = [
        "x k:done ^a".to_string(),
        format!("x k:assign from:{} until:{} ^b", person(ANN), person(BOB)),
        "x k:due until:2020-01-01 ^c".to_string(),
    ];
    let logs: Vec<&str> = logs.iter().map(String::as_str).collect();
    let text = task(&logs);
    let note = read(&text);
    assert!(!note.tasks[0].done);
    assert_eq!(note.tasks[0].assignee, Some(ANN));
    assert!(!state(&text, &ann(&["a", "b", "c"])).overdue);
}

#[test]
fn a_broken_log_is_marked_and_not_used() {
    let ann_person = person(ANN);
    let broken = [
        "x ^a".to_string(),
        "x k:soon ^a".to_string(),
        "x k:wait ^a".to_string(),
        "x k:help from:tbd ^a".to_string(),
        "x k:note until:tbd ^a".to_string(),
        format!("x k:due from:{ann_person} ^a"),
        format!("x k:due until:{ann_person} ^a"),
        "x k:assign from:tbd ^a".to_string(),
        "x k:assign until:2027-01-01 ^a".to_string(),
        "x k:help pct:5 ^a".to_string(),
    ];
    for log in &broken {
        let state = state(&task(&[log]), &ann(&["a"]));
        assert_eq!(state.logs, [LogState::Invalid], "{log}");
        assert_eq!(state.waiting, Waiting::No, "{log}");
    }
    // It stays where it is, and the log before it still counts.
    let text = task(&["x k:help ^a", "y k:wait ^b"]);
    let both = state(&text, &ann(&["a", "b"]));
    assert_eq!(both.logs, [LogState::Used, LogState::Invalid]);
    assert_eq!(both.waiting, Waiting::Manager { since: None });
    assert_eq!(read(&text).tasks[0].logs.len(), 2);
}

#[test]
fn a_log_needs_a_verified_author() {
    let unsigned = state(&task(&["x k:help ^a", "y k:help"]), &[]);
    assert_eq!(unsigned.logs, [LogState::Unverified; 2]);
    assert_eq!(unsigned.waiting, Waiting::No);
    // Two logs under one name cannot both be the signed one.
    let twice = state(&task(&["x k:help ^a", "y k:resume ^a"]), &ann(&["a"]));
    assert_eq!(twice.logs, [LogState::Unverified; 2]);
}

#[test]
fn a_by_that_differs_from_who_vouched_does_not_count() {
    let by = |id| format!("x k:help by:{} ^a", person(id));
    let wrong = state(&task(&[&by(BOB)]), &ann(&["a"]));
    assert_eq!(wrong.logs, [LogState::Unverified]);
    assert_eq!(wrong.waiting, Waiting::No);
    let right = state(&task(&[&by(ANN)]), &ann(&["a"]));
    assert_eq!(right.logs, [LogState::Used]);
}

#[test]
fn a_personal_snapshot_checks_no_author() {
    let text = task(&["x k:help", &format!("y k:wait by:{} to:\"z\"", person(BOB))]);
    let state = personal(&text).state(NOTE, 0, today()).unwrap();
    assert_eq!(state.logs, [LogState::Used; 2]);
    assert!(matches!(state.waiting, Waiting::On { .. }));
}

#[test]
fn notes_are_replaced_and_removed_one_at_a_time() {
    let mut snapshot = team(&task(&["x k:help ^a"]), &ann(&["a"]));
    snapshot.replace(read("- [ ] other"), signatures(&[]));
    assert_eq!(snapshot.note(NOTE).unwrap().tasks[0].at.text, "other");
    assert!(snapshot.state(NOTE, 1, today()).is_none());
    snapshot.remove(NOTE);
    assert!(snapshot.note(NOTE).is_none() && snapshot.notes().next().is_none());
    // The signatures of a removed note are gone with it.
    snapshot.replace(read(&task(&["x k:help ^a"])), signatures(&[]));
    let again = snapshot.state(NOTE, 0, today()).unwrap();
    assert_eq!(again.logs, [LogState::Unverified]);
}
