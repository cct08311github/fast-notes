//! What a note is, set by a line.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{desk, write, NOW};
use fastnotes_app::kind::explain_kind;
use fastnotes_app::vaults::Home;
use fastnotes_work::NoteKind;

#[test]
fn a_note_becomes_a_meeting_and_shows_on_the_page_of_the_day() {
    let (mut desk, _) = desk();
    let id = write(&mut desk, "部門週會", "- [ ] 寄報告\n");
    assert_eq!(desk.kind_line(), "一般筆記");
    assert_eq!(
        desk.preview_kind("會議 今天 9:30 週會").unwrap(),
        "會議 1/1 09:30 週會"
    );
    desk.set_kind("會議 今天 9:30 週會").unwrap();
    assert_eq!(desk.kind_line(), "會議 1/1 09:30 週會");
    let note = desk.library().note(id).unwrap();
    assert_eq!((&*note.title, &*note.text), ("部門週會", "- [ ] 寄報告\n"));
    let page = desk.page();
    assert!(page.items.iter().any(|i| !i.task && i.when == "09:30"));

    assert_eq!(desk.undo(), Ok(Some(id)));
    assert_eq!(desk.kind_line(), "一般筆記");
}

#[test]
fn a_focus_belongs_to_a_goal_by_its_title() {
    let (mut desk, _) = desk();
    write(&mut desk, "降低人工作業", "");
    let error = desk.preview_kind("重點 降低人工作業").unwrap_err();
    assert!(explain_kind(&error).contains("請先建立或改名"));
    desk.set_kind("目標 2026").unwrap();
    write(&mut desk, "自動對帳", "");
    desk.set_kind("重點 1月 降低人工作業").unwrap();
    assert_eq!(desk.kind_line(), "重點 2026/1 降低人工作業");
}

#[test]
fn a_new_note_can_be_given_a_kind_before_it_is_written() {
    let (mut desk, _) = desk();
    let id = desk.begin(Home::Mine).unwrap();
    desk.set_kind("重大專案").unwrap();
    let note = desk.library().note(id).unwrap();
    assert_eq!(note.kind, NoteKind::Project { major: true });
    assert_eq!(note.created_ms, NOW);
    // What is typed later leaves it as it is.
    let now = std::time::Instant::now();
    desk.touched(now);
    assert!(desk.set_kind("一般").is_err());
    desk.save("系統更換", "", now).unwrap();
    assert_eq!(desk.kind_line(), "重大專案");
}

#[test]
fn a_focus_stays_with_its_goal_among_others_of_the_same_title() {
    let (mut desk, _) = desk();
    let goal = write(&mut desk, "降低成本", "");
    desk.set_kind("目標 2026").unwrap();
    let focus = write(&mut desk, "自動對帳", "");
    desk.set_kind("重點 1月 降低成本").unwrap();
    for _ in 0..7 {
        write(&mut desk, "降低成本", "");
        desk.set_kind("目標 2027").unwrap();
    }
    desk.open(focus).unwrap();
    desk.set_kind("重點 2月 降低成本").unwrap();
    let kind = &desk.library().note(focus).unwrap().kind;
    assert!(matches!(kind, NoteKind::Focus { goal: Some(id), .. } if *id == goal));
    write(&mut desk, "另一個重點", "");
    assert!(desk.set_kind("重點 1月 降低成本").is_err());
}

#[test]
fn a_change_of_a_goal_leaves_a_line_that_says_why() {
    for (text, first) in [("說明", false), ("```\n開著", true)] {
        let (mut desk, _) = desk();
        let id = write(&mut desk, "降低成本", text);
        desk.set_kind("目標 2026").unwrap();
        assert_eq!(desk.library().note(id).unwrap().text, text);
        desk.set_kind("目標 2026 紅燈 廠商延後").unwrap();
        let text = &desk.library().note(id).unwrap().text;
        let line = text
            .lines()
            .position(|line| line.starts_with("- [!log] 目標 2026 紅燈 廠商延後 k:note on:"));
        assert_eq!(line, Some(if first { 0 } else { 1 }), "{text}");
        desk.set_kind("目標 2026 黃燈 已改善").unwrap();
        let text = &desk.library().note(id).unwrap().text;
        let next = text.lines().position(|line| line.contains("黃燈"));
        assert_eq!(next, line.map(|line| line + 1), "{text}");
    }
}
