//! Monthly and year-end reports of `docs/work.md` section 6.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::HashMap;

use common::*;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::Document;
use fastnotes_work::report::{monthly, yearly, GoalPart, Report, Section};
use fastnotes_work::{Light, NoteKind, NoteWork, TeamSnapshot};

fn put(team: &mut TeamSnapshot, id: u8, kind: NoteKind, title: &str, text: &str) {
    let document = Document::parse(text.to_string()).unwrap();
    let note = NoteWork::read(Id([id; 16]), kind, title, &document);
    team.replace(note, HashMap::new());
}

fn goal(from: u16, to: Option<u16>, reason: &str) -> NoteKind {
    NoteKind::Goal {
        from,
        to,
        light: Some(Light::Yellow),
        reason: reason.to_string(),
        updated: Some(day("2026-11-01")),
    }
}

fn snapshot() -> TeamSnapshot {
    let mut team = TeamSnapshot::new(BOSS);
    put(&mut team, 20, goal(2025, None, "慢"), "甲目标", "");
    put(&mut team, 21, goal(2024, Some(2025), ""), "旧目标", "");
    put(&mut team, 22, goal(2026, Some(2026), ""), "乙目标", "");
    let focus = NoteKind::Focus {
        from: month("2026-01"),
        to: None,
        goal: Some(Id([20; 16])),
    };
    put(&mut team, 30, focus, "重点", "");
    let p = |id: u8| format!("[n:{}]", Id([id; 16]));
    let text = format!(
        "- [ ] 经重点 focus:{}\n  - [!log] 秘密进度 k:note ^s1\n  - [!log] 秘密回复 k:reply ^s2\n\
         - [x] 直接 focus:{} done:2026-03-05\n- [x] 去年 done:2025-12-31\n- [ ] 无目标\n",
        p(30),
        p(20)
    );
    put(&mut team, 1, NoteKind::Work, "w", &text);
    team
}

fn texts(report: &Report) -> Vec<String> {
    let entries = Section::ALL.iter().flat_map(|&s| report.entries(s));
    let mut found: Vec<String> = entries
        .flat_map(|e| e.items.iter().map(|i| i.text.clone()))
        .collect();
    found.sort();
    found
}

#[test]
fn a_month_holds_what_was_finished_in_it_and_what_is_open() {
    let team = snapshot();
    let march = monthly(&team, month("2026-03"), today());
    assert_eq!(texts(&march), ["无目标", "直接", "经重点"]);
    let april = monthly(&team, month("2026-04"), today());
    assert_eq!(texts(&april), ["无目标", "经重点"]);
}

#[test]
fn the_year_is_grouped_by_goal_with_light_and_reason() {
    let parts = yearly(&snapshot(), 2026, today());
    let titles: Vec<Option<&str>> = parts
        .iter()
        .map(|p| p.goal.as_ref().map(|g| g.title.as_str()))
        .collect();
    assert_eq!(titles, [Some("甲目标"), Some("乙目标"), None]);
    let head = parts[0].goal.as_ref().unwrap();
    assert_eq!(
        (head.light, head.reason.as_str()),
        (Some(Light::Yellow), "慢")
    );
    assert_eq!(head.since, 2025);
    assert_eq!(texts(&parts[0].report), ["直接", "经重点"]);
    assert!(texts(&parts[1].report).is_empty());
    assert_eq!(texts(&parts[2].report), ["无目标"]);
    let all = format!("{parts:?}");
    assert!(!all.contains("秘密"), "{all}");
    let _: &[GoalPart] = &parts;
}
