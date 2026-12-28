//! The weekly report of `docs/work.md` section 6.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{BTreeMap, HashMap};

use common::*;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{escape, Anchor, Document, Due};
use fastnotes_work::report::{
    apply, weekly, Changes, Item, Key, Period, ReasonKind, Report, Section, Since, TopicEntry,
};
use fastnotes_work::{NoteKind, NoteWork, PersonalSnapshot, Signed, TeamSnapshot, Waiting};
use serde_json::Value as Json;

const FIXTURE: &str = include_str!("../../../docs/fixtures/week-report.json");

fn period() -> Period {
    Period {
        from: day("2026-12-21"),
        to: today(),
    }
}

fn number(value: usize) -> Id {
    let mut bytes = [0; 16];
    bytes[15] = value as u8;
    Id(bytes)
}

fn owner(name: &str) -> Id {
    let names = ["同事甲", "同事乙", "同事丙", "我"];
    number(100 + names.iter().position(|n| *n == name).unwrap())
}

fn text<'a>(item: &'a Json, key: &str) -> &'a str {
    item[key].as_str().unwrap_or("")
}

/// The lines of one item of the fixture, and who signed its logs.
fn lines(item: &Json, number: usize, signed: &mut HashMap<Anchor, Signed>) -> String {
    let who = owner(text(item, "owner"));
    let done = text(item, "state") == "done";
    let mut out = format!(
        "- [{}] {} @{}",
        if done { "x" } else { " " },
        escape("- [ ] ", text(item, "text")),
        person(who)
    );
    for key in ["due", "limit", "done"] {
        if let Some(value) = item[key].as_str() {
            out += &format!(" {key}:{value}");
        }
    }
    out += &format!(" by:{} ^t{number}\n", person(who));
    let mut logs: Vec<String> = Vec::new();
    for log in item["log"].as_array().unwrap() {
        let pct = log["pct"].as_u64().map(|p| format!(" pct:{p}"));
        logs.push(format!(
            "{} k:{} on:{} by:{}{}",
            escape("- [!log] ", text(log, "text")),
            text(log, "kind"),
            text(log, "on"),
            person(owner(text(log, "by"))),
            pct.unwrap_or_default()
        ));
    }
    if text(item, "state") == "wait" {
        logs.push(format!(
            "等 k:wait on:{} by:{} to:\"{}\"",
            text(item, "since"),
            person(who),
            text(item, "to")
        ));
    }
    for (index, log) in logs.iter().enumerate() {
        let name = format!("t{number}l{index}");
        out += &format!("  - [!log] {log} ^{name}\n");
        signed.insert(anchor(&name), who.into());
    }
    out
}

fn project(id: Id, title: &str, major: bool, body: &str) -> NoteWork {
    let document = Document::parse(body.to_string()).unwrap();
    NoteWork::read(id, NoteKind::Project { major }, title, &document)
}

/// One project note for each topic, in the order the topics first appear; the
/// private item goes to the vault.
fn fixture() -> (Json, TeamSnapshot, PersonalSnapshot) {
    let json: Json = serde_json::from_str(FIXTURE).unwrap();
    let mut topics: Vec<(&str, bool, String, HashMap<Anchor, Signed>)> = Vec::new();
    let mut vault = PersonalSnapshot::new(owner("我"));
    for (index, item) in json["items"].as_array().unwrap().iter().enumerate() {
        if item["private"].as_bool().unwrap() {
            let body = lines(item, index, &mut HashMap::new());
            vault.replace(read(&body));
            continue;
        }
        let title = text(item, "topic");
        let at = topics.iter().position(|t| t.0 == title).unwrap_or_else(|| {
            let major = item["major"].as_bool().unwrap();
            topics.push((title, major, String::new(), HashMap::new()));
            topics.len() - 1
        });
        let topic = &mut topics[at];
        let body = lines(item, index, &mut topic.3);
        topic.2 += &body;
    }
    let mut team = TeamSnapshot::new(owner("我"));
    for (index, (title, major, body, signed)) in topics.into_iter().enumerate() {
        team.replace(project(number(index + 1), title, major, &body), signed);
    }
    (json.clone(), team, vault)
}

fn title(entry: &TopicEntry) -> &str {
    entry.topic.as_ref().map_or("", |topic| &topic.title)
}

fn texts(entry: &TopicEntry) -> Vec<&str> {
    entry.items.iter().map(|item| item.text.as_str()).collect()
}

fn section(number: u64) -> Section {
    Section::ALL[number as usize]
}

fn shape(report: &Report) -> BTreeMap<Section, Vec<(&str, Vec<&str>)>> {
    let entries = |s| report.entries(s).iter().map(|e| (title(e), texts(e)));
    let all = Section::ALL.iter().map(|&s| (s, entries(s).collect()));
    all.filter(|(_, found): &(_, Vec<_>)| !found.is_empty())
        .collect()
}

#[test]
fn the_fixture_week_gives_the_expected_report() {
    let (json, team, vault) = fixture();
    let report = weekly(&team, period(), today());
    let mut expected: BTreeMap<Section, Vec<(&str, Vec<&str>)>> = BTreeMap::new();
    for entry in json["expected"].as_array().unwrap() {
        let items = entry["items"].as_array().unwrap();
        let items = items.iter().map(|i| i.as_str().unwrap()).collect();
        let found = expected.entry(section(entry["section"].as_u64().unwrap()));
        found.or_default().push((text(entry, "topic"), items));
    }
    expected.values_mut().for_each(|found| found.sort());
    assert_eq!(json["expected"].as_array().unwrap().len(), 21);
    let mut actual = shape(&report);
    actual.values_mut().for_each(|found| found.sort());
    assert_eq!(actual, expected);

    let placed = json["user_placement"].as_array().unwrap();
    let matching = placed.iter().filter(|p| {
        let entries = report.entries(section(p["section"].as_u64().unwrap()));
        entries.iter().any(|e| title(e) == text(p, "topic"))
    });
    assert_eq!((matching.count(), placed.len()), (17, 21));

    let mut percentages: Vec<(u8, u8)> = Section::ALL
        .iter()
        .flat_map(|&s| report.entries(s))
        .flat_map(|e| &e.items)
        .filter_map(|i| i.progress)
        .map(|p| (p.from.unwrap().get(), p.to.get()))
        .collect();
    percentages.sort_unstable();
    assert_eq!(percentages, [(25, 100), (60, 70)]);

    let secret = &vault.notes().next().unwrap().tasks[0].at.text;
    let mut all = Section::ALL.iter().flat_map(|&s| report.entries(s));
    assert!(all.all(|e| !texts(e).contains(&secret.as_str())));
}

const TOPIC: Id = Id([20; 16]);

/// One project with these lines; every log named `a…` is by Ann, `b…` by Bob
/// and `m…` by the manager.
fn one(major: bool, body: &str) -> TeamSnapshot {
    let note = project(TOPIC, "P", major, body);
    let logs = note.tasks.iter().flat_map(|task| &task.logs);
    let signed = logs.filter_map(|log| {
        let name = log.at.anchor?;
        let by = match name.as_str().chars().next()? {
            'a' => ANN,
            'b' => BOB,
            'm' => BOSS,
            _ => return None,
        };
        Some((name, by.into()))
    });
    let signed = signed.collect();
    let mut team = TeamSnapshot::new(BOSS);
    team.replace(note, signed);
    team
}

fn report(team: &TeamSnapshot) -> Report {
    weekly(team, period(), today())
}

fn found(team: &TeamSnapshot) -> Vec<(Section, Vec<String>)> {
    let report = report(team);
    let mut out = Vec::new();
    for section in Section::ALL {
        for entry in report.entries(*section) {
            let items = texts(entry).iter().map(|t| t.to_string()).collect();
            out.push((*section, items));
        }
    }
    out
}

fn items(list: &[&str]) -> Vec<String> {
    list.iter().map(|t| t.to_string()).collect()
}

#[test]
fn a_major_topic_is_all_in_major_progress() {
    let team = one(
        true,
        "- [ ] late due:2026-01-01\n- [x] done done:2026-12-22\n- [ ] plain",
    );
    let expected = [(Section::Major, items(&["late", "done", "plain"]))];
    assert_eq!(found(&team), expected);
}

#[test]
fn each_kind_of_trouble_needs_attention() {
    for body in [
        "- [ ] t due:2026-12-23",
        "- [ ] t due:tbd",
        "- [ ] t\n  - [!log] x k:help ^a",
        "- [ ] t\n  - [!log] x k:wait to:\"z\" ^a",
    ] {
        let team = one(false, body);
        assert_eq!(
            found(&team),
            [(Section::Attention, items(&["t"]))],
            "{body}"
        );
    }
    let team = one(false, "- [ ] t due:2026-12-24");
    assert_eq!(found(&team), [(Section::Progress, items(&["t"]))]);
}

#[test]
fn a_topic_can_be_in_attention_and_in_done() {
    let body = "- [ ] plain\n- [ ] open due:tbd\n- [x] done done:2026-12-22";
    let expected = [
        (Section::Attention, items(&["open"])),
        (Section::Done, items(&["plain", "done"])),
    ];
    assert_eq!(found(&one(false, body)), expected);
    // Without anything done the plain work stays with the trouble.
    let body = "- [ ] plain\n- [ ] open due:tbd";
    let expected = [(Section::Attention, items(&["plain", "open"]))];
    assert_eq!(found(&one(false, body)), expected);
}

#[test]
fn only_what_was_done_within_the_period_counts() {
    let body = "- [x] before done:2026-12-20\n- [x] first done:2026-12-21\n\
                - [x] last done:2026-12-24\n- [x] after done:2026-12-25\n- [x] undated";
    let expected = [(Section::Done, items(&["first", "last"]))];
    assert_eq!(found(&one(false, body)), expected);
}

#[test]
fn work_without_a_topic_stands_alone() {
    let text = "- [ ] a\n- [ ] b\n# agenda\n- [ ] c proj:[n:ffffffffffffffffffffffffff]";
    let mut team = team(text, &[]);
    let report = report(&team);
    let entries = report.entries(Section::Progress);
    assert_eq!(entries.len(), 3);
    assert!(entries
        .iter()
        .all(|e| e.topic.is_none() && e.items.len() == 1));
    // A heading of a meeting and `proj:` both give a topic.
    team.replace(project(TOPIC, "P", false, ""), HashMap::new());
    let linked = format!(
        "# x [[n:{TOPIC}]]\n- [ ] a\n# y\n- [ ] b proj:{}",
        person(TOPIC)
    );
    team.replace(read(&linked), HashMap::new());
    let report = weekly(&team, period(), today());
    let entries = report.entries(Section::Progress);
    assert_eq!(entries.len(), 1);
    assert_eq!(
        (title(&entries[0]), texts(&entries[0])),
        ("P", vec!["a", "b"])
    );
}

fn only(team: &TeamSnapshot) -> Item {
    let report = report(team);
    let mut all = Section::ALL.iter().flat_map(|&s| report.entries(s));
    all.next().unwrap().items[0].clone()
}

fn reasons_of(body: &str) -> Vec<(ReasonKind, String)> {
    let item = only(&one(false, &body.replace("{ann}", &person(ANN))));
    item.reasons.into_iter().map(|r| (r.kind, r.text)).collect()
}

#[test]
fn a_call_for_help_says_whether_the_manager_has_answered() {
    let help = "- [ ] t @{ann}\n  - [!log] h k:help ^a1".replace("{ann}", &person(ANN));
    assert!(!only(&one(false, &help)).manager_replied);
    let answered = format!("{help}\n  - [!log] r k:reply ^m1");
    assert!(only(&one(false, &answered)).manager_replied);
}

#[test]
fn reasons_are_what_the_task_still_waits_for_and_moves_of_this_period() {
    let body = "- [ ] t @{ann} due:2027-01\n  - [!log] w k:wait to:\"z\" ^a1\n  \
                - [!log] r k:reply ^a2\n  - [!log] h k:help ^a4\n  \
                - [!log] in k:due on:2026-12-22 from:tbd ^a5\n  \
                - [!log] old k:due on:2026-12-01 from:tbd ^a6\n  \
                - [!log] undated k:due from:tbd ^a7\n  - [!log] other k:help ^b1";
    // Bob's call for help decides the state, and Ann did not write it.
    assert_eq!(reasons_of(body), [(ReasonKind::Due, "in".to_string())]);
    let body = "- [ ] t @{ann}\n  - [!log] w k:wait to:\"z\" ^a1\n  - [!log] h k:help ^a2";
    assert_eq!(reasons_of(body), [(ReasonKind::Help, "h".to_string())]);
    let body = "- [ ] t @{ann}\n  - [!log] h k:help ^a1\n  - [!log] go k:resume ^a2";
    assert_eq!(reasons_of(body), []);
}

#[test]
fn an_entry_moved_onto_another_of_the_topic_follows_it() {
    let body =
        "- [ ] open due:tbd ^t1\n- [x] done done:2026-12-22 ^t2\n- [ ] late due:2026-01-01 ^t3";
    let mut saved = Changes::of(&report(&one(false, body)));
    assert_eq!(saved.0.len(), 2);
    saved.0[0].moved = Some(Section::Done);
    saved.0[0].text = Some("moved".to_string());
    saved.0[1].text = Some("there".to_string());
    let arranged = apply(&report(&one(false, body)), &saved);
    assert!(arranged.entries(Section::Attention).is_empty());
    let entries = arranged.entries(Section::Done);
    assert_eq!(entries.len(), 1);
    assert_eq!(texts(&entries[0].entry), ["done", "open", "late"]);
    assert_eq!(entries[0].text.as_deref(), Some("there；moved"));
    assert!(entries[0].uncovered.is_empty());
    assert_eq!(entries[0].computed, Section::Done);
    assert_eq!(entries[0].since, Since::Unchanged);
    assert_eq!(arranged.changes(), saved);

    saved.0[1].text = None;
    let arranged = apply(&report(&one(false, body)), &saved);
    let entry = &arranged.entries(Section::Done)[0];
    assert_eq!(entry.text.as_deref(), Some("moved"));
    let uncovered: Vec<_> = entry.uncovered.iter().map(|s| s.anchor).collect();
    assert_eq!(uncovered, [Some(anchor("t2"))]);
}

#[test]
fn a_topic_missing_for_a_period_is_remembered() {
    let body = "- [ ] a ^t1";
    let mut saved = Changes::of(&report(&one(false, body)));
    saved.0[0].text = Some("mine".to_string());
    let gap = apply(&report(&one(false, "")), &saved).changes();
    assert_eq!(gap, saved);
    let back = apply(&report(&one(false, body)), &gap);
    let entry = &back.entries(Section::Progress)[0];
    assert_eq!(entry.text.as_deref(), Some("mine"));
    assert_eq!(entry.since, Since::Unchanged);
}

/// One project for each title, numbered in the order given.
fn projects(list: &[(&str, &str)]) -> TeamSnapshot {
    let mut team = TeamSnapshot::new(BOSS);
    for (index, (name, body)) in list.iter().enumerate() {
        team.replace(
            project(number(index + 1), name, false, body),
            HashMap::new(),
        );
    }
    team
}

fn titles(entries: &[&fastnotes_work::report::Placed]) -> Vec<String> {
    let name = |p: &&fastnotes_work::report::Placed| {
        let own = texts(&p.entry)[0];
        p.entry.topic.as_ref().map_or(own, |t| &t.title).to_string()
    };
    entries.iter().map(name).collect()
}

#[test]
fn attention_is_ordered_by_deadline_and_the_rest_by_title() {
    let team = projects(&[
        ("d", "- [ ] x due:tbd"),
        ("c", "- [ ] x due:2026-11\n- [ ] y due:tbd"),
        ("b", "- [ ] x due:2026-12-01"),
        ("z", "- [ ] x"),
        ("a", "- [ ] x"),
    ]);
    let arranged = apply(&report(&team), &Changes::default());
    let found = titles(&arranged.entries(Section::Attention));
    assert_eq!(found, ["c", "b", "d"]);
    assert_eq!(titles(&arranged.entries(Section::Progress)), ["a", "z"]);
}

#[test]
fn the_order_seen_before_is_kept_and_new_topics_follow() {
    let before = projects(&[("m", "- [ ] x"), ("z", "- [ ] x")]);
    let saved = Changes::of(&report(&before));
    // Renaming does not reorder; a new topic comes last whatever its title.
    let after = projects(&[("y", "- [ ] x"), ("b", "- [ ] x"), ("a", "- [ ] x")]);
    let arranged = apply(&report(&after), &saved);
    let found = titles(&arranged.entries(Section::Progress));
    assert_eq!(found, ["y", "b", "a"]);
}

#[test]
fn persons_and_notes_are_written_by_name() {
    let (ann, other) = (person(ANN), person(number(77)));
    let body = format!("- [ ] ask @{ann} \u{fffc} [[n:{TOPIC}]] @{other} end");
    let mut team = one(false, &body);
    let document = Document::parse(String::new()).unwrap();
    let kind = NoteKind::Person {
        name: "安".to_string(),
        left: false,
    };
    team.replace(NoteWork::read(ANN, kind, "", &document), HashMap::new());
    assert_eq!(only(&team).text, "ask 安 \u{fffc} P （不明） end");
}

#[test]
fn unverified_logs_are_not_used() {
    let item = only(&one(
        false,
        "- [ ] t\n  - [!log] x k:help\n  - [!log] y k:note on:2026-12-22 pct:5",
    ));
    assert_eq!(item.waiting, Waiting::No);
    assert!(item.progress.is_none() && item.reasons.is_empty());
}

#[test]
fn progress_is_taken_at_both_ends_of_the_period() {
    let log = |on: &str, pct: u8, n: u8| format!("\n  - [!log] x k:note on:{on} pct:{pct} ^a{n}");
    let read = |logs: String| {
        let item = only(&one(false, &format!("- [ ] t{logs}")));
        item.progress.map(|p| (p.from.map(|f| f.get()), p.to.get()))
    };
    let edges = log("2026-12-20", 1, 1)
        + &log("2026-12-21", 2, 2)
        + &log("2026-12-24", 3, 3)
        + &log("2026-12-25", 4, 4);
    assert_eq!(read(edges), Some((Some(1), 3)));
    assert_eq!(read(log("2026-12-22", 7, 1)), Some((None, 7)));
    assert_eq!(read(log("2026-12-25", 7, 1)), None);
}

#[test]
fn the_users_changes_carry_over_and_changes_are_reported() {
    let body = "- [ ] a ^t1\n- [ ] b ^t2";
    let first = report(&one(false, body));
    let mut saved = Changes::of(&first);
    saved.0[0].moved = Some(Section::Attention);
    saved.0[0].text = Some("reworded".to_string());

    let same = apply(&report(&one(false, body)), &saved);
    let entry = &same.entries(Section::Attention)[0];
    assert_eq!(entry.text.as_deref(), Some("reworded"));
    assert_eq!(entry.since, Since::Unchanged);
    assert_eq!(same.changes(), saved);

    // A line added above moves the tasks but changes none of them.
    let body = "text\n- [ ] a ^t1\n- [ ] b due:2027-01 ^t2\n- [ ] c ^t3";
    let next = apply(&report(&one(false, body)), &saved);
    let entry = &next.entries(Section::Attention)[0];
    assert_eq!(entry.text.as_deref(), Some("reworded"));
    let Since::Changed { tasks, gone } = &entry.since else {
        panic!("{:?}", entry.since);
    };
    assert_eq!((tasks.len(), gone.len()), (2, 0));
    assert_eq!(tasks[0].anchor, Some(anchor("t2")));
    assert_eq!(tasks[1].anchor, Some(anchor("t3")));

    let fewer = apply(&report(&one(false, "- [ ] a ^t1")), &saved);
    let entry = &fewer.entries(Section::Attention)[0];
    assert!(matches!(&entry.since, Since::Changed { tasks, gone }
        if tasks.is_empty() && gone[0].anchor == Some(anchor("t2"))));
}

#[test]
fn order_is_kept_and_new_entries_follow() {
    let two = team("- [ ] a ^t1\n- [ ] b ^t2\n- [ ] c due:2027-01-01 ^t3", &[]);
    let mut saved = Changes::of(&report(&two));
    saved.0[2].order = Some(0);
    saved.0[0].order = Some(1);
    saved.0.remove(1);
    let arranged = apply(&report(&two), &saved);
    let entries = arranged.entries(Section::Progress);
    let order: Vec<&str> = entries.iter().map(|e| texts(&e.entry)[0]).collect();
    assert_eq!(order, ["c", "a", "b"]);
    assert_eq!(entries[2].since, Since::New);
    assert_eq!(entries[0].entry.items[0].due, Due::parse("2027-01-01"));
}

#[test]
fn words_about_unnamed_work_follow_it_when_lines_move() {
    // Work in no project stands alone, known by its line.
    let alone = |body: &str| {
        let mut team = TeamSnapshot::new(BOSS);
        let document = Document::parse(body.to_string()).unwrap();
        team.replace(
            NoteWork::read(TOPIC, NoteKind::Work, "w", &document),
            HashMap::new(),
        );
        report(&team)
    };
    let mine = |body: &str, saved: &Changes| {
        let arranged = apply(&alone(body), saved);
        let mut found: Vec<(String, Option<String>, Since)> = arranged
            .entries(Section::Progress)
            .iter()
            .map(|e| {
                let task = texts(&e.entry)[0].to_string();
                (task, e.text.clone(), e.since.clone())
            })
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        (found, arranged.changes())
    };
    let mut saved = Changes::of(&alone("- [ ] a\n- [ ] b"));
    for change in &mut saved.0 {
        let task = change.seen[0].text.clone();
        change.text = Some(format!("on {task}"));
    }
    let kept = |task: &str| {
        (
            task.to_string(),
            Some(format!("on {task}")),
            Since::Unchanged,
        )
    };
    let new = |task: &str| (task.to_string(), None, Since::New);

    let (found, next) = mine("x\n- [ ] a\n- [ ] b", &saved);
    assert_eq!(found, [kept("a"), kept("b")]);
    assert_eq!(next.0.len(), 2);
    assert_eq!(mine("x\n- [ ] a\n- [ ] b", &next).0, [kept("a"), kept("b")]);
    assert_eq!(mine("- [ ] b", &saved).0, [kept("b")]);
    assert_eq!(mine("- [ ] b\n- [ ] a", &saved).0, [kept("a"), kept("b")]);
    // Another task on the line drops what was said of the one before.
    let (found, next) = mine("- [ ] c", &saved);
    assert_eq!(found, [new("c")]);
    assert!(next.0.iter().all(|c| c.seen[0].text != "a"));

    let mut saved = Changes::of(&alone("- [ ] a\n- [ ] a"));
    saved.0[0].text = Some("first".to_string());
    saved.0[1].text = Some("second".to_string());
    // As many with the same words as before are paired in the order of their lines.
    let said = |body: &str, saved: &Changes| {
        let arranged = apply(&alone(body), saved);
        let mut found: Vec<(usize, Option<String>)> = arranged
            .entries(Section::Progress)
            .iter()
            .map(|e| (e.entry.items[0].source.line, e.text.clone()))
            .collect();
        found.sort();
        let words: Vec<_> = found.into_iter().map(|(_, text)| text).collect();
        (words, arranged.changes())
    };
    let both = [Some("first".to_string()), Some("second".to_string())];
    for body in [
        "- [ ] a\n- [ ] a",
        "x\n- [ ] a\n- [ ] a",
        "x\nx\n- [ ] a\n- [ ] a",
        "- [ ] a\nx\n- [ ] a",
    ] {
        assert_eq!(said(body, &saved).0, both, "{body}");
    }
    // Which one went, or came, cannot be told.
    for body in ["- [ ] a", "x\n- [ ] a", "- [ ] a\n- [ ] a\n- [ ] a"] {
        let (words, next) = said(body, &saved);
        assert!(words.iter().all(Option::is_none), "{body}: {words:?}");
        assert!(next.0.iter().all(|c| c.text.is_none()), "{body}");
        // What the user wrote is handed back, and stays.
        let handed_back = |saved: &Changes| {
            let arranged = apply(&alone(body), saved);
            let words = arranged.unmatched().iter();
            words.filter_map(|c| c.text.clone()).collect::<Vec<_>>()
        };
        assert_eq!(handed_back(&saved), ["first", "second"], "{body}");
        assert_eq!(handed_back(&next), ["first", "second"], "{body}");
    }
    // What is written on the one that stays is not lost to the records of before.
    let (_, mut next) = said("- [ ] a", &saved);
    next.0[0].text = Some("third".to_string());
    assert_eq!(said("x\n- [ ] a", &next).0, [Some("third".to_string())]);
}

#[test]
fn words_about_unnamed_work_stay_when_what_it_links_to_is_renamed() {
    let linked = number(9);
    let snapshot = |title: &str| {
        let mut team = TeamSnapshot::new(BOSS);
        let body = format!("- [ ] ask [[n:{linked}]]");
        for (id, title, body) in [(TOPIC, "w", body.as_str()), (linked, title, "")] {
            let document = Document::parse(body.to_string()).unwrap();
            let note = NoteWork::read(id, NoteKind::Work, title, &document);
            team.replace(note, HashMap::new());
        }
        report(&team)
    };
    let mut saved = Changes::of(&snapshot("before"));
    saved.0[0].text = Some("reworded".to_string());
    let arranged = apply(&snapshot("after"), &saved);
    let entry = &arranged.entries(Section::Progress)[0];
    assert_eq!(texts(&entry.entry), ["ask after"]);
    assert_eq!(entry.text.as_deref(), Some("reworded"));
    assert!(arranged.unmatched().is_empty());
}

#[test]
fn words_that_match_no_work_are_handed_back_and_kept() {
    let alone = |body: &str| report(&team(body, &[]));
    let words = |list: &[fastnotes_work::report::Change]| {
        let words = list.iter().filter_map(|c| c.text.clone());
        words.collect::<Vec<_>>()
    };
    let mut saved = Changes::of(&alone("- [ ] a\n- [ ] b"));
    saved.0[0].text = Some("about a".to_string());
    // Rewritten on its line, it is other work; `b` had nothing of the user.
    let arranged = apply(&alone("- [ ] c\n- [ ] d"), &saved);
    assert_eq!(words(arranged.unmatched()), ["about a"]);
    let next = arranged.changes();
    assert!(next.0.iter().all(|c| c.text.is_none()));
    assert_eq!(words(&next.1), ["about a"]);
    // They are not taken for work that says the same later.
    let later = apply(&alone("- [ ] a"), &next);
    assert!(later.entries(Section::Progress)[0].text.is_none());
    assert_eq!(words(later.unmatched()), ["about a"]);
    assert_eq!(words(&later.changes().1), ["about a"]);
}

/// The report of one note of work that is in no project.
fn loose(body: &str) -> Report {
    let mut team = TeamSnapshot::new(BOSS);
    let document = Document::parse(body.to_string()).unwrap();
    team.replace(
        NoteWork::read(TOPIC, NoteKind::Work, "w", &document),
        HashMap::new(),
    );
    report(&team)
}

/// The same note once it is a project, so that all its work has a topic.
fn filed(body: &str) -> Report {
    let mut team = TeamSnapshot::new(BOSS);
    let kind = NoteKind::Project { major: false };
    let document = Document::parse(body.to_string()).unwrap();
    team.replace(NoteWork::read(TOPIC, kind, "w", &document), HashMap::new());
    report(&team)
}

/// The words of the user by the line they are shown at, and what was found no work.
fn words_at(body: &str, saved: &Changes) -> (Vec<String>, Vec<String>, Changes) {
    let arranged = apply(&loose(body), saved);
    let mut found: Vec<(usize, String)> = Section::ALL
        .iter()
        .flat_map(|section| arranged.entries(*section))
        .filter_map(|e| Some((e.entry.items[0].source.line, e.text.clone()?)))
        .collect();
    found.sort();
    let unmatched = arranged.unmatched().iter();
    let unmatched = unmatched.filter_map(|change| change.text.clone()).collect();
    let found = found.into_iter().map(|(_, text)| text).collect();
    (found, unmatched, arranged.changes())
}

fn worded(body: &str, words: &[&str]) -> Changes {
    let mut saved = Changes::of(&loose(body));
    for (change, text) in saved.0.iter_mut().zip(words) {
        change.text = Some(text.to_string());
    }
    saved
}

#[test]
fn words_follow_work_that_is_named_afterwards() {
    let saved = worded("- [ ] a\n- [ ] b", &["one", "two"]);
    let (found, unmatched, next) = words_at("- [ ] a ^t1\n- [ ] b", &saved);
    assert_eq!(found, ["one", "two"]);
    assert!(unmatched.is_empty());
    let arranged = apply(&loose("- [ ] a ^t1\n- [ ] b"), &saved);
    let unchanged = arranged.entries(Section::Progress);
    assert!(unchanged.iter().all(|e| e.since == Since::Unchanged));
    // From then on it is known by its name, whatever it says.
    assert_eq!(
        words_at("x\n- [ ] b\n- [ ] new ^t9\n- [ ] a, reworded ^t1", &next).0,
        ["two", "one"]
    );

    // Among those that say the same, by the order of their lines.
    let saved = worded("- [ ] a\n- [ ] a", &["one", "two"]);
    for body in ["- [ ] a ^t1\n- [ ] a", "x\n- [ ] a\n- [ ] a ^t2"] {
        assert_eq!(words_at(body, &saved).0, ["one", "two"], "{body}");
    }
    // Which one it is cannot be told, so the words are handed back.
    let (found, unmatched, next) = words_at("- [ ] a ^t1", &saved);
    assert!(found.is_empty());
    assert_eq!(unmatched, ["one", "two"]);
    assert!(next.0.iter().all(|c| c.text.is_none()));
}

#[test]
fn words_are_handed_back_when_their_line_is_now_known_otherwise() {
    let mut saved = worded("- [ ] a", &["mine"]);
    saved.0[0].moved = Some(Section::Done);
    // Under a topic, and as named work that has a record of its own.
    let mut named = saved.clone();
    named.0.extend(Changes::of(&loose("- [ ] a ^t1")).0);
    for (now, before) in [(filed("- [ ] a"), &saved), (loose("- [ ] a ^t1"), &named)] {
        let arranged = apply(&now, before);
        let [change] = arranged.unmatched() else {
            panic!("{:?}", arranged.unmatched());
        };
        assert_eq!(change.text.as_deref(), Some("mine"));
        assert_eq!(change.moved, Some(Section::Done));
        let next = arranged.changes();
        assert!(next.0.iter().all(|c| c.text.is_none() && c.moved.is_none()));
    }
    // With no work on the line any more, they wait.
    let next = apply(&filed("x"), &saved).changes();
    assert!(next.1.is_empty());
    assert!(next.0.iter().any(|c| c.text.as_deref() == Some("mine")));
}

#[test]
fn words_are_handed_back_when_their_work_moved_down_and_under_a_topic() {
    let mut saved = worded("- [ ] a", &["mine"]);
    saved.0[0].moved = Some(Section::Done);
    // Its old line is empty or holds no work, and the same words are elsewhere.
    for body in ["x\n- [ ] a", "\n\n- [ ] a"] {
        let arranged = apply(&filed(body), &saved);
        let [change] = arranged.unmatched() else {
            panic!("{body} {:?}", arranged.unmatched());
        };
        assert_eq!(change.text.as_deref(), Some("mine"));
        assert_eq!(change.moved, Some(Section::Done));
    }
    // Rewritten as well, it cannot be told from deleted work, so they wait.
    let next = apply(&filed("x\n- [ ] a, reworded"), &saved).changes();
    assert!(next.1.is_empty());
}

#[test]
fn words_wait_for_unnamed_work_that_is_in_another_section() {
    let saved = worded("- [ ] a", &["mine"]);
    // Whether its old line is now empty or holds other work.
    for body in [
        "x\n- [x] a done:2026-12-22",
        "- [ ] c\n- [x] a done:2026-12-22",
    ] {
        let (found, unmatched, next) = words_at(body, &saved);
        assert!(found.is_empty() && unmatched.is_empty(), "{body}");
        assert_eq!(words_at(body, &next).1, Vec::<String>::new(), "{body}");
        assert_eq!(words_at("- [ ] a", &next).0, ["mine"], "{body}");
    }
}

#[test]
fn work_named_in_another_section_is_not_found_by_its_words() {
    let mut saved = Changes::of(&loose("- [ ] a\n- [x] a done:2026-12-22 ^t1"));
    for change in &mut saved.0 {
        let words = match change.key {
            Key::Line(..) => "unnamed",
            _ => "named",
        };
        change.text = Some(words.to_string());
    }
    let shown = |body: &str| {
        let arranged = apply(&loose(body), &saved);
        let mut found: Vec<(usize, Option<String>)> = arranged
            .entries(Section::Progress)
            .iter()
            .map(|e| (e.entry.items[0].source.line, e.text.clone()))
            .collect();
        found.sort();
        found
    };
    // The named one came to where work of the same words stands without a name.
    let unnamed = Some("unnamed".to_string());
    assert_eq!(shown("- [ ] a\n- [ ] a ^t1"), [(0, unnamed), (1, None)]);
    assert_eq!(shown("- [ ] a ^t1"), [(0, None)]);
}
