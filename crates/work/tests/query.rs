//! The queries of `docs/work.md` sections 3, 4 and 6.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use common::*;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::Document;
use fastnotes_work::query::{
    meeting, overview, plan, plan_month, project, today as page, EventKind, NoticeKind, Origin,
    TaskView,
};
use fastnotes_work::{Light, NoteKind, NoteWork, PersonalSnapshot, Signed, TeamSnapshot};

fn id(n: u8) -> Id {
    Id([n; 16])
}

fn note(n: u8, kind: NoteKind, title: &str, body: &str) -> NoteWork {
    let document = Document::parse(body.to_string()).unwrap();
    NoteWork::read(id(n), kind, title, &document)
}

/// Every log named `a…` is signed by Ann and `m…` by the manager.
fn add(team: &mut TeamSnapshot, note: NoteWork) {
    let logs = note.tasks.iter().flat_map(|task| &task.logs);
    let signed: HashMap<_, _> = logs
        .filter_map(|log| {
            let name = log.at.anchor?;
            let by = match name.as_str().chars().next()? {
                'a' => ANN,
                'm' => BOSS,
                _ => return None,
            };
            Some((name, by.into()))
        })
        .collect();
    team.replace(note, signed);
}

fn team_of(notes: Vec<NoteWork>) -> TeamSnapshot {
    let mut team = TeamSnapshot::new(BOSS);
    for note in notes {
        add(&mut team, note);
    }
    team
}

fn member(who: Id, name: &str, left: bool) -> NoteWork {
    let kind = NoteKind::Person {
        name: name.to_string(),
        left,
    };
    NoteWork::read(who, kind, name, &Document::parse(String::new()).unwrap())
}

fn texts<'a>(tasks: impl IntoIterator<Item = &'a TaskView>) -> Vec<&'a str> {
    tasks.into_iter().map(|t| t.text.as_str()).collect()
}

fn meet(n: u8, date: &str, series: &str, body: &str) -> NoteWork {
    let kind = NoteKind::Meeting {
        date: day(date),
        series: Some(series.to_string()),
        time: Some("14:00".to_string()),
    };
    note(n, kind, "weekly", body)
}

#[test]
fn my_day_splits_by_deadline_across_both_vaults() {
    let ann = format!("@{}", person(ANN));
    let team = team_of(vec![note(
        1,
        NoteKind::Work,
        "w",
        &format!(
            "- [ ] late {ann} due:2026-11\n- [ ] now {ann} due:2026-12-24\n\
             - [ ] soon {ann} due:2026-12-31\n- [ ] far {ann} due:2027-01-01\n\
             - [ ] open {ann} due:tbd\n- [ ] free {ann}\n- [x] done {ann} due:2026-01-01\n\
             - [ ] theirs @{} due:2026-01-01",
            person(BOB)
        ),
    )]);
    let mut vault = PersonalSnapshot::new(ANN);
    vault.replace(read("- [ ] private due:2026-12-24"));
    let found = page(Some(&team), &vault, ANN, today(), &HashSet::new());
    let list = |mine: &[fastnotes_work::query::Mine]| {
        let each = mine.iter().map(|m| (m.task.text.clone(), m.origin));
        each.collect::<Vec<_>>()
    };
    let (t, p) = (Origin::Team, Origin::Personal);
    let own = |s: &str, o| (s.to_string(), o);
    assert_eq!(
        list(&found.due),
        [own("late", t), own("now", t), own("private", p)]
    );
    assert_eq!(list(&found.next), [own("soon", t)]);
    assert_eq!(list(&found.undated), [own("open", t), own("free", t)]);
    assert!(found.needs_me.is_empty() && found.moved.is_empty());
    // Without a team only the vault is left.
    let alone = page(None, &vault, ANN, today(), &HashSet::new());
    assert_eq!((alone.due.len(), alone.notices.len()), (1, 0));
}

#[test]
fn what_was_said_of_other_words_is_told_whatever_comes_after() {
    let ann = person(ANN);
    let boss = person(BOSS);
    let text = format!(
        "- [ ] order nothing ^t\n  - [!log] half k:note by:{ann} pct:40 ^a1\n  \
         - [!log] ask k:help by:{ann} ^a2\n  - [!log] yes k:reply by:{boss} ^m1\n  \
         - [!log] seen k:note by:{boss} ^m2\n"
    );
    let read = note(1, NoteKind::Work, "w", &text);
    let told = |reworded: &[&str]| {
        let logs = read.tasks[0].logs.iter().map(|log| {
            let name = log.at.anchor.unwrap();
            let by = log.by.unwrap();
            let reworded = reworded.contains(&name.as_str());
            (name, Signed { by, reworded })
        });
        let mut team = TeamSnapshot::new(BOSS);
        team.replace(read.clone(), logs.collect());
        let state = team.state(read.id, 0, today()).unwrap();
        assert!(state.manager_replied && state.progress.is_some());
        state.reworded
    };
    assert!(!told(&[]));
    for name in ["a1", "a2", "m1", "m2"] {
        assert!(told(&[name]), "{name}");
    }
}

#[test]
fn notices_tell_what_others_did_until_read() {
    let (ann, boss) = (person(ANN), person(BOSS));
    let body = format!(
        "- [ ] t @{ann} by:{boss} ^t1\n  - [!log] ok k:reply ^m1\n  \
         - [!log] mine k:note ^a1\n  - [!log] unsigned k:done\n\
         - [ ] given @{ann} by:{boss} ^t2\n  - [!log] to you k:assign until:{ann} ^m2\n\
         - [ ] made @{ann} by:{boss} ^t3\n- [ ] own @{ann} by:{ann} ^t4\n\
         - [ ] theirs @{boss} by:{ann} ^t5\n  - [!log] x k:reply ^m3"
    );
    let team = team_of(vec![note(1, NoteKind::Work, "w", &body)]);
    let vault = PersonalSnapshot::new(ANN);
    let kinds = |read: &HashSet<_>| {
        let found = page(Some(&team), &vault, ANN, today(), read).notices;
        found
            .iter()
            .map(|n| (n.kind, n.title.to_string()))
            .collect::<Vec<_>>()
    };
    let all = [
        (NoticeKind::Reply, "t".to_string()),
        (NoticeKind::New, "t".to_string()),
        (NoticeKind::Assigned, "given".to_string()),
        (NoticeKind::New, "made".to_string()),
    ];
    let found = kinds(&HashSet::new());
    assert_eq!(found.len(), all.len());
    assert!(all.iter().all(|n| found.contains(n)), "{found:?}");
    let read = HashSet::from([(id(1), anchor("m1")), (id(1), anchor("t3"))]);
    assert_eq!(kinds(&read).len(), 2);
}

#[test]
fn the_manager_sees_who_needs_them_and_what_moved_this_week() {
    let ann = person(ANN);
    let log = |name: &str, fields: &str| format!("\n  - [!log] {name} {fields} ^{name}");
    let body = format!("- [ ] answered @{ann}")
        + &log("a1", "k:help on:2026-12-01")
        + &log("m1", "k:reply")
        + &format!("\n- [ ] asks @{ann}")
        + &log("a2", "k:help on:2026-12-20")
        + &format!("\n- [ ] moved @{ann}")
        + &log("a3", "k:due on:2026-12-21 from:2026-12-01 until:2027-01-01")
        + &log("a4", "k:due on:2026-12-27 from:2027-01-01")
        + &log("a5", "k:due on:2026-12-20 from:tbd")
        + &log("a6", "k:due on:2026-12-22 until:tbd");
    let team = team_of(vec![note(1, NoteKind::Work, "w", &body)]);
    let vault = PersonalSnapshot::new(BOSS);
    let found = page(Some(&team), &vault, BOSS, today(), &HashSet::new());
    let asks: Vec<_> = found
        .needs_me
        .iter()
        .map(|a| (a.task.text.as_str(), a.text.as_str(), a.answered))
        .collect();
    assert_eq!(asks, [("asks", "a2", false), ("answered", "a1", true)]);
    let moved: Vec<_> = found.moved.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(moved, ["a3", "a4"]);
}

#[test]
fn meetings_of_the_day_and_what_the_last_one_left_open() {
    let team = team_of(vec![
        meet(1, "2026-12-10", "s", "- [ ] oldest"),
        meet(2, "2026-12-17", "s", "- [ ] left\n- [x] closed"),
        meet(3, "2026-12-24", "s", "- [ ] new"),
        meet(4, "2026-12-23", "other", "- [ ] elsewhere"),
    ]);
    let vault = PersonalSnapshot::new(ANN);
    let found = page(Some(&team), &vault, ANN, today(), &HashSet::new());
    assert_eq!(found.meetings.len(), 1);
    assert_eq!(found.meetings[0].id, id(3));
    let view = meeting(&team, id(3), today()).unwrap();
    assert_eq!(texts(&view.carried), ["left"]);
    assert_eq!(view.agenda.len(), 1);
    assert!(meeting(&team, id(1), today()).unwrap().carried.is_empty());
}

#[test]
fn meetings_at_the_same_time_do_not_carry_work_from_each_other() {
    let team = team_of(vec![
        meet(1, "2026-12-17", "s", "- [ ] earlier"),
        meet(2, "2026-12-24", "s", "- [ ] one"),
        meet(3, "2026-12-24", "s", "- [ ] two"),
    ]);
    for n in [2, 3] {
        let view = meeting(&team, id(n), today()).unwrap();
        assert_eq!(texts(&view.carried), ["earlier"]);
    }
}

#[test]
fn a_meeting_and_a_project_gather_what_is_under_their_headings() {
    let kind = NoteKind::Project { major: true };
    let link = format!("[[n:{}]]", id(7));
    let body = format!(
        "- [!risk] before\n# item {link}\n- [ ] act\n- [!decision] agreed\n# other\n- [!risk] no"
    );
    let team = team_of(vec![
        meet(1, "2026-12-17", "s", &body),
        note(
            7,
            kind,
            "P",
            "- [!milestone] go on:2027-01-10\n- [ ] inside",
        ),
        note(8, NoteKind::Plain, "doc", &format!("see {link}")),
        note(9, NoteKind::Plain, "unrelated", "text"),
    ]);
    let view = meeting(&team, id(1), today()).unwrap();
    let shape: Vec<_> = view
        .agenda
        .iter()
        .map(|a| (a.level, a.tasks.len(), a.decisions.len(), a.risks.len()))
        .collect();
    assert_eq!(shape, [(0, 0, 0, 1), (1, 1, 1, 0), (1, 0, 0, 1)]);
    let view = project(&team, id(7), today()).unwrap();
    assert_eq!(texts(&view.tasks.open), ["act", "inside"]);
    let timeline: Vec<_> = view
        .timeline
        .iter()
        .map(|e| (e.kind, e.text.as_str(), e.date))
        .collect();
    let expected = [
        (EventKind::Decision, "agreed", Some(day("2026-12-17"))),
        (EventKind::Milestone, "go", Some(day("2027-01-10"))),
    ];
    assert_eq!(timeline, expected);
    let documents: Vec<_> = view.documents.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(documents, ["doc"]);
}

#[test]
fn the_overview_counts_what_it_lists() {
    let (ann, bob) = (person(ANN), person(BOB));
    let body = format!(
        "- [ ] a @{ann} due:2026-01-01\n- [ ] b @{ann}\n  - [!log] x k:wait on:2026-12-20 to:\"z\" ^a1\n\
         - [ ] c @{ann} due:tbd\n  - [!log] y k:help ^a2\n- [ ] nobody\n- [ ] gone @{bob}\n\
         - [ ] stranger @{}\n- [x] done @{ann}",
        person(id(60))
    );
    let team = team_of(vec![
        member(ANN, "Ann", false),
        member(BOB, "Bob", true),
        member(BOSS, "Boss", false),
        note(1, NoteKind::Work, "w", &body),
    ]);
    let found = overview(&team, today());
    let people: Vec<_> = found
        .people
        .iter()
        .map(|p| {
            let counts = (p.overdue(), p.waiting(), p.needs_manager());
            (p.name.as_str(), texts(&p.tasks), counts)
        })
        .collect();
    let expected = [
        ("Ann", vec!["a", "b", "c"], (1, 1, 1)),
        ("Boss", vec![], (0, 0, 0)),
    ];
    assert_eq!(people, expected);
    assert_eq!(found.waiting.len(), 1);
    assert_eq!(found.waiting[0].tasks[0].days, Some(4));
    assert_eq!(texts(&found.undecided), ["c"]);
    assert_eq!(texts(&found.unassigned), ["nobody"]);
    assert_eq!(texts(&found.reassign), ["gone", "stranger"]);
}

#[test]
fn goals_and_focuses_hold_until_they_end() {
    let goal = |n, from, to, updated: Option<&str>| {
        let kind = NoteKind::Goal {
            from,
            to,
            light: Some(Light::Green),
            reason: String::new(),
            updated: updated.map(day),
        };
        note(n, kind, "g", "")
    };
    let focus = |n, from: &str, to: Option<&str>| {
        let kind = NoteKind::Focus {
            from: month(from),
            to: to.map(month),
            goal: Some(id(1)),
        };
        note(n, kind, "f", "")
    };
    let under = |n| format!("focus:{}", person(id(n)));
    let body = format!("- [ ] one {}\n- [x] two {}", under(3), under(4));
    let team = team_of(vec![
        goal(1, 2025, None, Some("2026-11-24")),
        goal(2, 2027, Some(2027), Some("2026-11-23")),
        focus(3, "2026-11", Some("2027-01")),
        focus(4, "2027-01", None),
        note(9, NoteKind::Work, "w", &body),
    ]);
    let ids = |year| {
        let found = plan(&team, year, today());
        let goals: Vec<_> = found
            .goals
            .iter()
            .map(|g| (g.id, g.since, g.stale))
            .collect();
        let focuses: Vec<_> = found.focuses.iter().map(|f| (f.id, f.since)).collect();
        (goals, focuses)
    };
    assert_eq!(
        ids(2026),
        (vec![(id(1), Some(2025), false)], vec![(id(3), None)])
    );
    let next = plan(&team, 2027, today());
    assert_eq!(next.goals.len(), 2);
    assert!(next.goals[1].stale);
    assert_eq!(
        ids(2027).1,
        [(id(3), Some(month("2026-11"))), (id(4), None)]
    );
    let goal = &next.goals[0];
    assert_eq!((goal.open, goal.done), (1, 1));
    let listed = next
        .focuses
        .iter()
        .map(|f| (f.tasks.open.len(), f.tasks.done.len()));
    assert_eq!(listed.collect::<Vec<_>>(), [(1, 0), (0, 1)]);
    let december = plan_month(&team, month("2026-12"), today());
    assert_eq!(december.focuses.len(), 1);
    assert_eq!(december.focuses[0].since, Some(month("2026-11")));
    assert!(plan(&team, 2024, today()).goals.is_empty());
}

#[test]
fn empty_snapshots_and_unknown_ids_give_empty_pages() {
    let team = TeamSnapshot::new(BOSS);
    let vault = PersonalSnapshot::new(ANN);
    let found = page(Some(&team), &vault, BOSS, today(), &HashSet::new());
    assert_eq!(found, Default::default());
    assert_eq!(overview(&team, today()), Default::default());
    assert_eq!(plan(&team, 2026, today()), Default::default());
    assert_eq!(plan(&team, 0, today()), plan(&team, u16::MAX, today()));
    assert!(project(&team, id(1), today()).is_none());
    assert!(meeting(&team, id(1), today()).is_none());
}

#[test]
fn random_notes_never_panic() {
    let pieces = [
        "- [ ] ",
        "- [x] ",
        "  - [!log] ",
        "# ",
        "- [!risk] ",
        "x ",
        "\u{fffc}",
        "`",
        "@[n:02020202020202020202020202020202] ",
        "[[n:07070707070707070707070707070707]] ",
        "due:2026-12 ",
        "due:tbd ",
        "k:help ",
        "k:due ",
        "on:2026-12-22 ",
        "from:tbd ",
        "^a1",
        "\n",
    ];
    let mut seed = 7u64;
    let mut next = |limit: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % limit
    };
    let vault = PersonalSnapshot::new(ANN);
    for round in 0..300 {
        let body: String = (0..next(60)).map(|_| pieces[next(pieces.len())]).collect();
        let kind = NoteKind::Project { major: false };
        let team = team_of(vec![
            note(7, kind, "p", &body),
            meet(1, "2026-12-24", "s", &body),
        ]);
        let me = [ANN, BOSS][round % 2];
        page(Some(&team), &vault, me, today(), &HashSet::new());
        overview(&team, today());
        plan(&team, 2026, today());
        project(&team, id(7), today()).unwrap();
        meeting(&team, id(1), today()).unwrap();
    }
}

#[test]
fn a_long_name_is_cut_where_it_is_written_into_a_line() {
    let long = "長".repeat(101);
    let just = "短".repeat(100);
    let team = team_of(vec![
        member(id(2), &long, false),
        member(id(3), &just, false),
        note(
            7,
            NoteKind::Plain,
            "n",
            &format!("- [ ] x @[n:{}] [[n:{}]] y ^t1", id(2), id(3)),
        ),
    ]);
    let block = &team.note(id(7)).unwrap().tasks[0].at;
    assert_eq!(
        team.named(block),
        format!("x {}… {just} y", "長".repeat(100))
    );
}

#[test]
fn the_logs_of_a_task_share_its_title() {
    let title = "長".repeat(40 * 1024 / 3);
    let mut text = format!(
        "- [ ] {title} @{} due:2027-01-05 by:{} ^t1",
        person(ANN),
        person(BOSS)
    );
    let names: Vec<String> = (0..1000).map(|n| format!("d{n}")).collect();
    for name in &names {
        text +=
            &format!("\n  - [!log] k:due on:2026-12-24 from:2026-12-31 until:2027-01-05 ^{name}");
    }
    let signed: Vec<(&str, Id)> = names.iter().map(|name| (name.as_str(), BOSS)).collect();
    let mut team = team(&text, &signed);
    add(&mut team, member(BOSS, "boss", false));
    add(&mut team, member(ANN, "ann", false));
    let vault = PersonalSnapshot::new(ANN);
    let mine = page(Some(&team), &vault, ANN, today(), &HashSet::new());
    let theirs = page(
        Some(&team),
        &PersonalSnapshot::new(BOSS),
        BOSS,
        today(),
        &HashSet::new(),
    );
    // One notice for each log and one that the task is new.
    assert_eq!((mine.notices.len(), theirs.moved.len()), (1001, 1000));
    let first = &mine.notices[0].title;
    assert!(mine.notices.iter().all(|n| Arc::ptr_eq(&n.title, first)));
    let first = &theirs.moved[0].title;
    assert!(theirs.moved.iter().all(|m| Arc::ptr_eq(&m.title, first)));
}

#[test]
fn a_meeting_without_a_time_is_the_last_of_its_day() {
    let at = |n, date: &str, time: Option<&str>, body: &str| {
        let kind = NoteKind::Meeting {
            date: day(date),
            series: Some("s".to_string()),
            time: time.map(str::to_string),
        };
        note(n, kind, "weekly", body)
    };
    let team = team_of(vec![
        at(1, "2026-12-24", Some("09:00"), "- [ ] morning"),
        at(2, "2026-12-24", None, "- [ ] untimed"),
        at(3, "2026-12-24", Some("14:00"), "- [ ] noon"),
        at(4, "2026-12-24", None, "- [ ] also untimed"),
    ]);
    let carried = |n| meeting(&team, id(n), today()).unwrap().carried;
    assert_eq!(texts(&carried(2)), ["noon"]);
    assert_eq!(texts(&carried(3)), ["morning"]);
    assert_eq!(texts(&carried(4)), ["noon"]);
}

#[test]
fn a_call_for_help_without_a_day_comes_last() {
    let ann = person(ANN);
    let body = format!(
        "- [ ] undated @{ann}\n  - [!log] x k:help ^a1\n- [ ] dated @{ann}\n  - [!log] y k:help on:2026-12-20 ^a2"
    );
    let team = team_of(vec![note(1, NoteKind::Work, "w", &body)]);
    let vault = PersonalSnapshot::new(BOSS);
    let found = page(Some(&team), &vault, BOSS, today(), &HashSet::new());
    let asks: Vec<_> = found
        .needs_me
        .iter()
        .map(|a| a.task.text.as_str())
        .collect();
    assert_eq!(asks, ["dated", "undated"]);
}

#[test]
fn headings_below_a_link_belong_to_it() {
    let project_kind = || NoteKind::Project { major: false };
    let link = |n| format!("[[n:{}]]", id(n));
    let body = format!(
        "# {p}\n## one\n- [!decision] under\n- [ ] act\n## {q}\n- [!decision] own\n### deeper\n- [!decision] deeper\n## two\n- [!decision] back\n# next\n- [!decision] after",
        p = link(7),
        q = link(8),
    );
    let team = team_of(vec![
        meet(1, "2026-12-17", "s", &body),
        note(7, project_kind(), "P", ""),
        note(8, project_kind(), "Q", ""),
    ]);
    let decisions = |n| {
        let view = project(&team, id(n), today()).unwrap();
        let found: Vec<String> = view.timeline.iter().map(|e| e.text.clone()).collect();
        found
    };
    assert_eq!(decisions(7), ["under", "back"]);
    assert_eq!(decisions(8), ["own", "deeper"]);
    let view = project(&team, id(7), today()).unwrap();
    assert_eq!(texts(&view.tasks.open), ["act"]);
    // The agenda still shows what each heading links to itself.
    let agenda = meeting(&team, id(1), today()).unwrap().agenda;
    assert_eq!(agenda[1].link, None);
}

#[test]
fn a_heading_belongs_to_the_first_project_it_links_to() {
    let link = |n| format!("[[n:{}]]", id(n));
    let body = format!(
        "## {other} {p} {q}\n- [!decision] under\n- [ ] act",
        other = link(9),
        p = link(7),
        q = link(8),
    );
    let project_kind = || NoteKind::Project { major: false };
    let team = team_of(vec![
        meet(1, "2026-12-17", "s", &body),
        note(7, project_kind(), "P", ""),
        note(8, project_kind(), "Q", ""),
        note(9, NoteKind::Work, "w", ""),
    ]);
    let view = project(&team, id(7), today()).unwrap();
    assert_eq!(view.timeline.len(), 1);
    assert_eq!(texts(&view.tasks.open), ["act"]);
    assert!(project(&team, id(8), today()).unwrap().timeline.is_empty());
    // The agenda still shows the first link.
    let agenda = meeting(&team, id(1), today()).unwrap().agenda;
    assert_eq!(agenda[0].link, Some(id(9)));
}

#[test]
fn a_heading_that_links_to_no_project_leaves_the_one_above() {
    let link = |n| format!("[[n:{}]]", id(n));
    let body = format!(
        "# {p}\n## with {other}\n- [!decision] under\n- [ ] act",
        p = link(7),
        other = link(9),
    );
    let team = team_of(vec![
        meet(1, "2026-12-17", "s", &body),
        note(7, NoteKind::Project { major: false }, "P", ""),
        note(9, NoteKind::Work, "w", ""),
    ]);
    let view = project(&team, id(7), today()).unwrap();
    assert_eq!(view.timeline.len(), 1);
    assert_eq!(texts(&view.tasks.open), ["act"]);
}
