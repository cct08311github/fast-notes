//! Actions on tasks, `docs/work.md` sections 2 and 4.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::HashMap;

use common::*;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{escape, Document, Due, LogKind, Percent, Value};
use fastnotes_edit::Editor;
use fastnotes_work::action::{act, Action, ActionError, Outcome, Repeated, Request, Space, Target};
use fastnotes_work::permit::Denied;
use fastnotes_work::{NoteKind, NoteWork, PersonalSnapshot, Task, TeamSnapshot};

const GONE: Id = Id([4; 16]);

fn people(team: &mut TeamSnapshot) {
    for (id, left) in [(BOSS, false), (ANN, false), (BOB, false), (GONE, true)] {
        let kind = NoteKind::Person {
            name: "p".to_string(),
            left,
        };
        let document = Document::parse(String::new()).unwrap();
        team.replace(NoteWork::read(id, kind, "p", &document), HashMap::new());
    }
}

fn snapshot(text: &str, signed: &[(&str, Id)]) -> TeamSnapshot {
    let mut found = team(text, signed);
    people(&mut found);
    found
}

struct Case<'a> {
    text: &'a str,
    signed: &'a [(&'a str, Id)],
    who: Id,
    line: usize,
    at: Option<&'a str>,
    name: &'a str,
}

fn case(text: &str) -> Case<'_> {
    Case {
        text,
        signed: &[],
        who: ANN,
        line: 0,
        at: Some("t1"),
        name: "n1",
    }
}

fn ask(case: &Case, space: Space, action: &Action) -> Result<Outcome, ActionError> {
    let document = Document::parse(case.text.to_string()).unwrap();
    let request = Request {
        space,
        note: NOTE,
        document: &document,
        target: Target {
            line: case.line,
            anchor: case.at.map(anchor),
        },
        person: case.who,
        today: today(),
        name: anchor(case.name),
    };
    act(&request, action)
}

fn run(case: &Case, action: Action) -> Result<Outcome, ActionError> {
    let team = snapshot(case.text, case.signed);
    let found = ask(case, Space::Team(&team), &action);
    if let Ok(outcome) = &found {
        let mut text = outcome.before.clone();
        for edit in outcome.edits.iter().rev() {
            text.replace_range(edit.range.clone(), &edit.text);
        }
        assert_eq!(text, outcome.after);
        assert_eq!(outcome.before, case.text);
        assert_eq!(outcome.undo(&outcome.after), Some(case.text));
        assert_eq!(outcome.undo(&format!("{} ", outcome.after)), None);
    }
    found
}

fn tasks(text: &str) -> Vec<Task> {
    read(text).tasks
}

fn base() -> String {
    format!(
        "- [ ] 报告 @{a} due:2026-12-31 by:{b} ^t1",
        a = person(ANN),
        b = person(BOSS)
    )
}

#[test]
fn finish_marks_the_line_and_logs_after_the_other_logs() {
    let text = format!(
        "# h\n{}\n  - [!log] a k:note ^l1\n    - deeper\n- other\n",
        base()
    );
    let mut case = case(&text);
    case.line = 1;
    let done = run(&case, Action::Finish).unwrap();
    let p = person(ANN);
    let b = person(BOSS);
    assert_eq!(
        done.after,
        format!(
            "# h\n- [x] 报告 @{p} due:2026-12-31 done:2026-12-24 by:{b} ^t1\n  - [!log] a k:note ^l1\n    - deeper\n  - [!log] k:done on:2026-12-24 by:{p} ^n1\n- other\n"
        )
    );
    assert_eq!(done.repeat, Repeated::No);
}

#[test]
fn a_repeating_task_brings_the_next_one_once() {
    let text = base().replace(" by:", " rep:weekly by:");
    let done = run(&case(&text), Action::Finish).unwrap();
    assert_eq!(done.repeat, Repeated::Added);
    let after = tasks(&done.after);
    assert_eq!(after.len(), 2);
    assert_eq!(after[1].due, Due::parse("2027-01-07"));
    assert!(!after[1].done && after[1].logs.is_empty());

    // Another person, another day of signing: the same line.
    let mut other = case(&text);
    (other.who, other.name) = (BOSS, "n2");
    let theirs = run(&other, Action::Finish).unwrap();
    let last = |text: &str| text.lines().last().unwrap().to_string();
    assert_eq!(last(&theirs.after), last(&done.after));

    // Finishing again is refused, and after a reopen nothing is added twice.
    let mut again = case(&done.after);
    again.name = "n3";
    assert_eq!(run(&again, Action::Finish), Err(ActionError::AlreadyDone));
    let merged = format!("{text}\n{}", last(&done.after));
    let found = run(&case(&merged), Action::Finish).unwrap();
    assert_eq!(found.repeat, Repeated::AlreadyThere);
    assert_eq!(tasks(&found.after).len(), 2);
}

#[test]
fn reopening_takes_an_untouched_next_one_away() {
    let text = base().replace(" by:", " rep:weekly by:");
    let done = run(&case(&text), Action::Finish).unwrap();
    let signed = [("n1", ANN)];
    let mut back = case(&done.after);
    (back.signed, back.name) = (&signed, "n2");
    let open = run(
        &back,
        Action::Reopen {
            reason: String::new(),
        },
    )
    .unwrap();
    assert_eq!(open.repeat, Repeated::Removed);
    assert_eq!(
        open.after,
        format!(
            "{text}\n  - [!log] k:done on:2026-12-24 by:{p} ^n1\n  - [!log] k:reopen on:2026-12-24 by:{p} ^n2",
            p = person(ANN)
        )
    );
    // A next one that was touched stays.
    let touched = done.after.replace("due:2027-01-07", "due:2027-01-08");
    back.text = &touched;
    let open = run(
        &back,
        Action::Reopen {
            reason: String::new(),
        },
    )
    .unwrap();
    assert_eq!(open.repeat, Repeated::AlreadyThere);
    assert_eq!(tasks(&open.after).len(), 2);
    let below = format!("{}\n  - x", done.after);
    back.text = &below;
    let open = run(
        &back,
        Action::Reopen {
            reason: String::new(),
        },
    )
    .unwrap();
    assert_eq!(open.repeat, Repeated::AlreadyThere);
    assert_eq!(tasks(&open.after).len(), 2);
}

#[test]
fn reopening_keeps_a_next_occurrence_moved_under_another_heading() {
    let text = base().replace(" by:", " rep:weekly by:");
    let done = run(&case(&text), Action::Finish).unwrap();
    let (first, next) = done.after.rsplit_once('\n').unwrap();
    let moved = format!("# [[n:{NOTE}]]\n{first}\n# [[n:{GONE}]]\n{next}");
    let mut back = case(&moved);
    (back.line, back.signed, back.name) = (1, &[("n1", ANN)], "n2");
    let open = run(&back, reopen_without_reason()).unwrap();
    assert_eq!(open.repeat, Repeated::AlreadyThere);
    assert!(open.after.ends_with(&format!("# [[n:{GONE}]]\n{next}")));
    assert_eq!(tasks(&open.after).len(), 2);
}

#[test]
fn reopening_the_work_of_another_needs_a_reason() {
    let text = format!(
        "- [x] a @{a} done:2026-12-20 by:{b} ^t1\n  - [!log] k:done on:2026-12-20 ^d1",
        a = person(ANN),
        b = person(BOSS)
    );
    let signed = [("d1", BOSS)];
    let mut case = case(&text);
    case.signed = &signed;
    let empty = Action::Reopen {
        reason: " \n".to_string(),
    };
    assert_eq!(run(&case, empty.clone()), Err(ActionError::ReasonNeeded));
    case.signed = &[];
    assert_eq!(run(&case, empty), Err(ActionError::ReasonNeeded));
    let open = run(
        &case,
        Action::Reopen {
            reason: "r".to_string(),
        },
    )
    .unwrap();
    assert!(!tasks(&open.after)[0].done);
}

#[test]
fn moving_a_deadline() {
    let text = base();
    let due = |date: &str, reason: &str| Action::Postpone {
        due: Due::parse(date),
        reason: reason.to_string(),
    };
    assert_eq!(
        run(&case(&text), due("2027-01-05", "")),
        Err(ActionError::ReasonNeeded)
    );
    assert_eq!(
        run(&case(&text), due("2026-12-31", "r")),
        Err(ActionError::NoChange)
    );
    let moved = run(&case(&text), due("2027-01", "r")).unwrap();
    let task = tasks(&moved.after).remove(0);
    assert_eq!(task.due, Due::parse("2027-01"));
    let log = &task.logs[0];
    assert_eq!(log.from, Due::parse("2026-12-31").map(Value::Due));
    assert_eq!(log.until, Due::parse("2027-01").map(Value::Due));
    let cancelled = run(&case(&text), due("", "r")).unwrap();
    assert_eq!(tasks(&cancelled.after)[0].due, None);
    assert_eq!(tasks(&cancelled.after)[0].logs[0].until, None);
    // The first deadline needs no reason.
    let none = text.replace(" due:2026-12-31", "");
    let set = run(&case(&none), due("2027-01-05", "")).unwrap();
    assert_eq!(tasks(&set.after)[0].logs[0].from, None);
    // Words that would turn into a field once the field is gone.
    let odd = format!(
        "- [ ] a due:2027-01-01 due:2026-12-31 by:{} ^t1",
        person(BOSS)
    );
    let mut boss = case(&odd);
    boss.who = BOSS;
    assert_eq!(run(&boss, due("", "r")), Err(ActionError::WouldReread));
}

#[test]
fn assigning() {
    let text = base();
    let to = |id| Action::Assign { to: id };
    assert_eq!(run(&case(&text), to(ANN)), Err(ActionError::NoChange));
    for id in [GONE, Id([7; 16])] {
        assert_eq!(run(&case(&text), to(id)), Err(ActionError::BadAssignee));
    }
    let moved = run(&case(&text), to(BOB)).unwrap();
    let task = tasks(&moved.after).remove(0);
    assert_eq!(task.assignee, Some(BOB));
    assert_eq!(task.logs[0].from, Some(Value::Person(ANN)));
    assert_eq!(task.logs[0].until, Some(Value::Person(BOB)));
}

#[test]
fn logs_of_each_kind() {
    let text = base();
    let s = |t: &str| t.to_string();
    let cases = [
        (
            Action::Wait {
                to: s("內控\n\"單位\""),
                text: s("t"),
            },
            LogKind::Wait,
        ),
        (Action::Resume { text: s("t") }, LogKind::Resume),
        (Action::Help { text: s("t") }, LogKind::Help),
        (Action::Reply { text: s("t") }, LogKind::Reply),
        (
            Action::Note {
                text: s("t"),
                progress: Percent::new(45),
            },
            LogKind::Note,
        ),
    ];
    for (action, kind) in cases {
        let done = run(&case(&text), action).unwrap();
        assert!(done.after.starts_with(&format!("{text}\n  - [!log] t ")));
        let log = tasks(&done.after).remove(0).logs.remove(0);
        assert_eq!(
            (log.kind, log.by, log.on),
            (Some(kind), Some(ANN), Some(today()))
        );
        if kind == LogKind::Wait {
            assert_eq!(log.to.unwrap().as_str(), "內控 \"單位\"");
        }
    }
    let long = Action::Wait {
        to: "x".repeat(65),
        text: s(""),
    };
    assert_eq!(run(&case(&text), long), Err(ActionError::BadTo));
    let empty = Action::Reply { text: s(" ") };
    assert_eq!(run(&case(&text), empty), Err(ActionError::EmptyText));
}

#[test]
fn refusals() {
    let text = base();
    let finish = |change: fn(&mut Case)| {
        let mut found = case(&text);
        change(&mut found);
        run(&found, Action::Finish)
    };
    assert_eq!(finish(|c| c.line = 1), Err(ActionError::NoSuchTask));
    assert_eq!(finish(|c| c.at = Some("t2")), Err(ActionError::NoSuchTask));
    assert_eq!(finish(|c| c.at = None), Err(ActionError::NoSuchTask));
    assert_eq!(finish(|c| c.name = "t1"), Err(ActionError::NameTaken));
    let denied = |d| Err(ActionError::Denied(d));
    assert_eq!(finish(|c| c.who = BOB), denied(Denied::NotAssignee));
    assert_eq!(finish(|c| c.who = GONE), denied(Denied::Left));
    assert_eq!(finish(|c| c.who = Id([7; 16])), denied(Denied::Unknown));

    // Text that is not what the snapshot was made from.
    let team = snapshot(&text, &[]);
    let changed = text.replace("报告", "other");
    let stale = ask(&case(&changed), Space::Team(&team), &Action::Finish);
    assert_eq!(stale, Err(ActionError::Stale));
    let crlf = format!("{text}\r\n");
    assert_eq!(
        run(&case(&crlf), Action::Finish),
        Err(ActionError::CarriageReturn)
    );
}

#[test]
fn in_the_vault_only_the_owner_acts_and_needs_no_reason() {
    let text = "- [ ] a due:2026-12-31 ^t1";
    let mut vault = PersonalSnapshot::new(ANN);
    vault.replace(read(text));
    let action = Action::Postpone {
        due: Due::parse("2027-01-05"),
        reason: String::new(),
    };
    assert!(ask(&case(text), Space::Personal(&vault), &action).is_ok());
    let mut other = case(text);
    other.who = BOSS;
    let found = ask(&other, Space::Personal(&vault), &action);
    assert_eq!(found, Err(ActionError::Denied(Denied::Unknown)));
    let assign = Action::Assign { to: BOB };
    let found = ask(&case(text), Space::Personal(&vault), &assign);
    assert_eq!(found, Err(ActionError::BadAssignee));
}

const PIECES: [&str; 40] = [
    "a",
    " ",
    "中",
    "*",
    "**",
    "_",
    "`",
    "```",
    "~~",
    "==",
    "[",
    "]",
    "](",
    "^x1",
    "\\",
    "|",
    "#",
    "#tag",
    "- [ ] ",
    "1.",
    ">",
    "<",
    "!",
    "\"",
    "\u{fffc}",
    "\n",
    "\r\n",
    "due:2027-01-01",
    " by:",
    " k:done",
    " to:\"",
    " on:2026-01-01",
    " @",
    "[n:",
    "http://a.cn/b:c",
    "%",
    "$",
    "{",
    "&amp;",
    ":",
];

fn garbage(seed: &mut u64) -> String {
    let mut next = || {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed as usize
    };
    let count = next() % 12 + 1;
    (0..count).map(|_| PIECES[next() % PIECES.len()]).collect()
}

fn flat(text: &str) -> String {
    text.replace("\r\n", " ")
        .replace(['\n', '\r'], " ")
        .trim()
        .to_string()
}

#[test]
fn any_title_and_text_stay_what_they_are() {
    let mut seed = 0x2026_1224;
    for round in 0..3000 {
        let (title, said) = (flat(&garbage(&mut seed)), garbage(&mut seed));
        let text = format!(
            "x\n- [ ] {} @{a} due:2026-12-31 rep:monthly by:{a} ^t1\ny",
            escape("- [ ] ", &title),
            a = person(ANN)
        );
        let mut case = case(&text);
        case.line = 1;
        let action = Action::Help { text: said.clone() };
        let done = run(&case, action).unwrap_or_else(|e| panic!("{round}: {e:?} {said:?}"));
        let log = tasks(&done.after).remove(0).logs.remove(0);
        assert_eq!(log.at.text, flat(&said), "{round}: {said:?}");
        assert!(log.at.marks.is_empty());
        let added = done.after.lines().nth(2).unwrap();
        assert_eq!(done.after, text.replace("\ny", &format!("\n{added}\ny")));

        let done =
            run(&case, Action::Finish).unwrap_or_else(|e| panic!("{round}: {e:?} {title:?}"));
        let found = tasks(&done.after);
        assert_eq!(found.len(), 2, "{round}: {title:?}");
        assert_eq!(found[0].at.text, tasks(&text)[0].at.text);
        assert_eq!(found[1].at.text, found[0].at.text);
        assert!(done.after.starts_with("x\n- [x] ") && done.after.ends_with("\ny"));
    }
}

// Two machines may have verified different logs of the same text.
#[test]
fn the_next_occurrence_depends_on_the_text_alone() {
    let text = base()
        .replace("due:2026-12-31", "due:2027-01-05")
        .replace(" by:", " rep:weekly by:")
        + "\n  - [!log] k:due on:2026-12-20 from:2026-12-31 ^d1";
    let finished = |signed: &[(&str, Id)]| {
        let mut case = case(&text);
        case.signed = signed;
        run(&case, Action::Finish).unwrap()
    };
    let known = finished(&[("d1", ANN)]);
    assert_eq!(tasks(&known.after)[1].due, Due::parse("2027-01-07"));
    assert_eq!(finished(&[]), known);
    assert_eq!(finished(&[("d1", BOB)]), known);

    let mut vault = PersonalSnapshot::new(ANN);
    vault.replace(read(&text));
    let own = ask(&case(&text), Space::Personal(&vault), &Action::Finish).unwrap();
    assert_eq!(own.after, known.after);

    // A log that is not a valid `due` log still counts for nothing.
    let invalid = text.replace("k:due", "k:due p:50");
    let found = run(&case(&invalid), Action::Finish).unwrap();
    assert_eq!(tasks(&found.after)[1].due, Due::parse("2027-01-12"));
}

#[test]
fn an_editor_applies_the_edits_and_takes_them_back() {
    let text = base().replace(" by:", " rep:weekly by:");
    let done = run(&case(&text), Action::Finish).unwrap();
    let mut back = case(&done.after);
    (back.signed, back.name) = (&[("n1", ANN)], "n2");
    let reason = String::new();
    let open = run(&back, Action::Reopen { reason }).unwrap();
    for outcome in [done, open] {
        let mut editor = Editor::new(outcome.before.clone()).unwrap();
        for edit in outcome.edits.iter().rev() {
            editor.apply(edit.range.clone(), &edit.text).unwrap();
        }
        assert_eq!(editor.text(), outcome.after);
        for _ in &outcome.edits {
            editor.undo().unwrap();
        }
        assert_eq!(editor.text(), outcome.before);
    }
}

#[test]
fn an_implausible_earlier_deadline_is_not_counted_from() {
    let next_due = |from: &str| {
        let text = base()
            .replace("due:2026-12-31", "due:2027-01-05")
            .replace(" by:", " rep:weekly by:")
            + &format!("\n  - [!log] k:due on:2026-12-20 from:{from} ^d1");
        let done = run(&case(&text), Action::Finish).unwrap();
        tasks(&done.after)[1].due
    };
    for from in ["2099-01-01", "1990-01-01", "2026-12"] {
        assert_eq!(next_due(from), Due::parse("2027-01-12"), "{from}");
    }
    assert_eq!(next_due("2026-12-31"), Due::parse("2027-01-07"));
}

fn reopen_without_reason() -> Action {
    Action::Reopen {
        reason: String::new(),
    }
}

#[test]
fn only_the_last_done_log_says_who_finished() {
    let text = format!(
        "- [x] a @{a} done:2026-12-20 by:{b} ^t1",
        a = person(ANN),
        b = person(BOSS)
    );
    let mut none = case(&text);
    none.who = ANN;
    assert_eq!(
        run(&none, reopen_without_reason()),
        Err(ActionError::ReasonNeeded)
    );
    let later = format!(
        "{text}\n  - [!log] k:done on:2026-12-10 ^d1\n  - [!log] k:done on:2026-12-20 by:{b} ^d2",
        b = person(BOB)
    );
    let mut found = case(&later);
    found.signed = &[("d1", ANN)];
    assert_eq!(
        run(&found, reopen_without_reason()),
        Err(ActionError::ReasonNeeded)
    );
}

#[test]
fn words_nobody_can_see_are_no_words() {
    let unseen =
        " \u{200b}\u{200d}\u{202e}\u{2066}\u{ad}\u{feff}\u{fe0f}\u{e0100}\u{3164}\u{115f}\n";
    let text = base();
    let reply = Action::Reply {
        text: unseen.to_string(),
    };
    assert_eq!(run(&case(&text), reply), Err(ActionError::EmptyText));
    let note = Action::Note {
        text: unseen.to_string(),
        progress: None,
    };
    assert_eq!(run(&case(&text), note), Err(ActionError::EmptyText));
    let moved = Action::Postpone {
        due: Due::parse("2027-01-05"),
        reason: unseen.to_string(),
    };
    assert_eq!(run(&case(&text), moved), Err(ActionError::ReasonNeeded));
}

#[test]
fn one_edit_does_the_whole_action_and_one_undo_takes_it_back() {
    let text = format!(
        "# h\n{}\n  - [!log] 說明 k:note ^l1\n- other",
        base().replace(" by:", " rep:weekly by:")
    );
    let mut first = case(&text);
    first.line = 1;
    let done = run(&first, Action::Finish).unwrap();
    let mut back = case(&done.after);
    (back.line, back.signed, back.name) = (1, &[("n1", ANN)], "n2");
    let open = run(&back, reopen_without_reason()).unwrap();
    assert!(open.edits.len() > 1);
    for outcome in [done, open] {
        let edit = outcome.combined();
        let mut editor = Editor::new(outcome.before.clone()).unwrap();
        editor.apply(edit.range, &edit.text).unwrap();
        assert_eq!(editor.text(), outcome.after);
        editor.undo().unwrap();
        assert_eq!(editor.text(), outcome.before);
    }
}

#[test]
fn work_reopened_and_ticked_by_hand_was_finished_by_no_one_known() {
    let done = |on: &str, logs: &str| {
        format!(
            "- [x] a @{a} done:{on} by:{b} ^t1\n  - [!log] k:done on:2026-12-20 ^d1{logs}",
            a = person(ANN),
            b = person(BOSS)
        )
    };
    let ask = |text: &str, signed: &[(&str, Id)]| {
        let mut found = case(text);
        found.signed = signed;
        run(&found, reopen_without_reason()).map(|_| ())
    };
    let signed = [("d1", ANN), ("r1", BOB)];
    assert_eq!(ask(&done("2026-12-20", ""), &signed), Ok(()));
    let reopened = "\n  - [!log] k:reopen on:2026-12-21 ^r1";
    let needed = Err(ActionError::ReasonNeeded);
    assert_eq!(ask(&done("2026-12-20", reopened), &signed), needed);
    assert_eq!(ask(&done("2026-12-22", ""), &signed), needed);
}

#[test]
fn finished_work_is_not_moved() {
    let text = base().replace("- [ ]", "- [x]");
    let moved = Action::Postpone {
        due: Due::parse("2027-01-05"),
        reason: "r".to_string(),
    };
    assert_eq!(run(&case(&text), moved), Err(ActionError::AlreadyDone));
}

#[test]
fn a_finish_without_a_day_says_nothing_about_who_finished() {
    let text = format!(
        "- [x] a @{a} by:{b} ^t1\n  - [!log] k:done ^d1",
        a = person(ANN),
        b = person(BOSS)
    );
    let mut found = case(&text);
    found.signed = &[("d1", ANN)];
    assert_eq!(
        run(&found, reopen_without_reason()),
        Err(ActionError::ReasonNeeded)
    );
}
