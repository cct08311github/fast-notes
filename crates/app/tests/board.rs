//! The pages of the team, read from notes of an invented one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;

use fastnotes_app::board::*;
use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Anchor, Document};
use fastnotes_work::report::{weekly, Period};
use fastnotes_work::{Light, NoteKind, NoteWork, Signed, TeamSnapshot};

const BOSS: Id = Id([9; 16]);
const ANN: Id = Id([2; 16]);
const PROJECT: Id = Id([4; 16]);
const GOAL: Id = Id([5; 16]);
const FOCUS: Id = Id([6; 16]);

fn day(text: &str) -> Date {
    Date::parse(text).unwrap()
}

fn put(
    team: &mut TeamSnapshot,
    id: Id,
    kind: NoteKind,
    title: &str,
    text: &str,
    by: &[(&str, Id)],
) {
    let document = Document::parse(text.into()).unwrap();
    let by = by
        .iter()
        .map(|(name, who)| (Anchor::parse(name).unwrap(), (*who).into()));
    let by: HashMap<Anchor, Signed> = by.collect();
    team.replace(NoteWork::read(id, kind, title, &document), by);
}

fn team() -> TeamSnapshot {
    let mut team = TeamSnapshot::new(BOSS);
    for (id, name) in [(BOSS, "陳志豪"), (ANN, "李美玲")] {
        let kind = NoteKind::Person {
            name: name.into(),
            left: false,
        };
        put(&mut team, id, kind, name, "", &[]);
    }
    put(
        &mut team,
        PROJECT,
        NoteKind::Project { major: true },
        "系統更換",
        "- [!milestone] 上線 on:2027-01-10 ^mile\n",
        &[],
    );
    let goal = NoteKind::Goal {
        from: 2026,
        to: None,
        light: Some(Light::Yellow),
        reason: "廠商延後".into(),
        updated: Some(day("2026-12-20")),
    };
    put(&mut team, GOAL, goal, "降低人工作業", "", &[]);
    let focus = NoteKind::Focus {
        from: Month::parse("2026-12").unwrap(),
        to: None,
        goal: Some(GOAL),
    };
    put(&mut team, FOCUS, focus, "自動對帳", "", &[]);
    let text = format!(
        "- [ ] 確認規格 @[n:{ANN}] due:2026-12-20 proj:[n:{PROJECT}] ^spec\n\
         - [ ] 測試報告 @[n:{ANN}] due:2026-12-30 focus:[n:{FOCUS}] ^test\n  \
           - [!log] 等對方提供資料 k:wait on:2026-12-21 by:[n:{ANN}] to:\"內控單位\" ^logw\n\
         - [ ] 選廠商 @[n:{ANN}] due:tbd ^pick\n  \
           - [!log] 請主管決定 k:help on:2026-12-23 by:[n:{ANN}] ^logh\n\
         - [ ] 整理舊檔 due:2026-12-23 ^old\n"
    );
    let by = [("logw", ANN), ("logh", ANN)];
    put(&mut team, Id([1; 16]), NoteKind::Work, "工作", &text, &by);
    team
}

fn outline(parts: &[Part]) -> Vec<(&str, &str, Vec<&str>)> {
    parts
        .iter()
        .map(|part| {
            let items = part.items.iter().map(|item| item.title.as_str());
            (part.title.as_str(), part.note.as_str(), items.collect())
        })
        .collect()
}

#[test]
fn the_overview_puts_what_is_stuck_or_late_first() {
    let parts = overview_page(&team(), day("2026-12-24"));
    let expected = [
        ("需要您處理", "1 件", vec!["選廠商"]),
        ("逾期", "2 件", vec!["確認規格", "整理舊檔"]),
        ("等 內控單位 回覆", "1 件", vec!["測試報告"]),
        ("日期待定", "1 件", vec!["選廠商"]),
        ("沒有負責人", "1 件", vec!["整理舊檔"]),
        (
            "李美玲",
            "未結 3・逾期 1・等回覆 1・需要主管 1",
            vec!["確認規格", "測試報告", "選廠商"],
        ),
        ("陳志豪", "未結 0", vec![]),
    ];
    assert_eq!(outline(&parts), expected);
    let waiting = &parts[2].items[0];
    assert_eq!(waiting.detail, "李美玲・等 內控單位 回覆，3 天");
    assert_eq!(parts[1].items[0].when, "逾期 4 天");
    // The same task in two parts is two rows.
    let mut keys: Vec<u64> = parts.iter().flat_map(|p| &p.items).map(|i| i.key).collect();
    let all = keys.len();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), all);
}

#[test]
fn the_plan_shows_goals_with_their_light_and_what_counts_this_month() {
    let parts = plan_page(&team(), day("2026-12-24"));
    let expected = [
        ("2026 目標", "黃燈・完成 0/1", vec!["降低人工作業"]),
        ("12 月重點", "完成 0/1", vec!["自動對帳", "測試報告"]),
    ];
    assert_eq!(outline(&parts), expected);
    assert_eq!(parts[0].items[0].detail, "廠商延後");
    assert_eq!(parts[1].items[0].detail, "目標：降低人工作業");
}

#[test]
fn projects_and_one_project() {
    let (team, today) = (team(), day("2026-12-24"));
    let parts = projects_page(&team, today);
    assert_eq!(outline(&parts), [("重大專案", "1 件", vec!["系統更換"])]);
    let row = &parts[0].items[0];
    assert_eq!(row.detail, "逾期 1・未結 1・完成 0");
    assert_eq!((row.when.as_str(), row.late), ("2027/1/10 週日", true));

    let parts = project_page(&team, PROJECT, today).unwrap();
    let expected = [
        ("未結工作", "1 件", vec!["確認規格"]),
        ("時間軸", "1 件", vec!["上線"]),
    ];
    assert_eq!(outline(&parts), expected);
    assert!(project_page(&team, GOAL, today).is_none());
}

#[test]
fn a_weekly_report_has_a_row_for_each_subject() {
    let today = day("2026-12-24");
    let period = Period {
        from: day("2026-12-21"),
        to: day("2026-12-27"),
    };
    let parts = report_page(&weekly(&team(), period, today), today);
    let expected = [
        ("需關注事項", "3 件", vec!["整理舊檔", "測試報告", "選廠商"]),
        ("重大項目進度", "1 件", vec!["系統更換"]),
    ];
    assert_eq!(outline(&parts), expected);
    let major = &parts[1].items[0];
    assert_eq!((major.detail.as_str(), major.late), ("確認規格", true));
}
