//! A desk with a team space.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{team_desk, write, write_in, BOSS};
use fastnotes_app::day::Deed;
use fastnotes_app::team::{person_line, Board};
use fastnotes_app::vaults::Home;
use fastnotes_work::{NoteKind, Source};

fn titles(desk: &common::TeamDesk, board: Board) -> Vec<(String, Vec<String>)> {
    let parts = desk.board(board).into_iter();
    let part = parts.map(|part| {
        let items = part.items.into_iter().map(|item| item.title);
        (part.title, items.collect())
    });
    part.collect()
}

#[test]
fn people_are_added_and_given_work() {
    let mut desk = team_desk();
    desk.add_person("王主任").unwrap();
    desk.add_person("李美玲").unwrap();
    assert!(desk.add_person("李美玲").is_err());
    let members = desk.vaults().members();
    let boss = members.iter().find(|m| m.manager).unwrap();
    assert_eq!((boss.id, &*boss.name), (BOSS, "王主任"));

    let line = "寄報告 @李美玲 明天";
    assert_eq!(
        desk.preview(Home::Team, line).unwrap(),
        "Enter 新增，負責人 李美玲，期限 1/2 週五"
    );
    let hers = desk.add_task(Home::Team, line).unwrap();
    let mine = desk.add_task(Home::Team, "看合約 今天").unwrap();
    assert_eq!(hers.note, mine.note);
    assert_eq!(desk.vaults().home(mine.note), Some(Home::Team));
    let note = desk.vaults().note(mine.note).unwrap();
    assert!(note.title.starts_with("王主任"));

    // The page of the day has my own of both vaults, not those of others.
    desk.add_task(Home::Mine, "自己的事 今天").unwrap();
    let page = desk.page();
    let mut shown: Vec<_> = page.items.iter().map(|item| &*item.title).collect();
    shown.sort_unstable();
    assert_eq!(shown, ["看合約", "自己的事"]);
    assert_eq!(page.later, 0);

    // A name of the team means nobody among the private notes.
    assert!(desk.preview(Home::Mine, line).is_err());
}

#[test]
fn a_task_of_the_team_is_reported_and_finished() {
    let mut desk = team_desk();
    desk.add_person("王主任").unwrap();
    desk.add_person("李美玲").unwrap();
    let hers = desk.add_task(Home::Team, "寄報告 @李美玲 明天").unwrap();
    desk.act(hers, Deed::Report("寫了 40%")).unwrap();
    let page = desk.board(Board::Overview);
    let all = page.iter().flat_map(|part| &part.items);
    let row = all.clone().find(|item| item.title == "寄報告").unwrap();
    assert!(row.detail.contains("40%"), "{}", row.detail);
    let at = row.at;
    desk.act(at, Deed::Finish).unwrap();
    let team = desk.vaults().team.as_ref().unwrap();
    let note = team.work().note(at.note).unwrap();
    assert!(note.tasks[0].done);
    assert!(titles(&desk, Board::Week)
        .iter()
        .any(|(_, items)| { items.iter().any(|title| title.contains("寄報告")) }));

    // A line written by hand gets its name first.
    let id = write_in(&mut desk, Home::Team, "部門週會", "- [ ] 訂會議室\n");
    let team = desk.vaults().team.as_ref().unwrap();
    let at = Source {
        note: id,
        line: team.work().note(id).unwrap().tasks[0].at.line,
        anchor: None,
    };
    desk.act(at, Deed::Finish).unwrap();
    assert!(desk.vaults().note(id).unwrap().text.contains("[x]"));
}

#[test]
fn a_note_stays_in_its_vault() {
    let mut desk = team_desk();
    desk.add_person("王主任").unwrap();
    let private = write(&mut desk, "預算 草稿", "");
    let shared = write_in(&mut desk, Home::Team, "預算 會議", "金額");
    desk.set_kind("專案").unwrap();
    assert_eq!(desk.home(), Some(Home::Team));
    let kind = &desk.vaults().note(shared).unwrap().kind;
    assert_eq!(*kind, NoteKind::Project { major: false });
    assert!(desk.library().note(shared).is_none());
    let page = titles(&desk, Board::Projects);
    assert!(page.iter().any(|(_, items)| items == &["預算 會議"]));

    // One search finds both, and tells which is which.
    desk.look_for("預算");
    assert_eq!(desk.listed(), 2);
    let rows: Vec<_> = (0..2).filter_map(|n| desk.row(n)).collect();
    let marked = rows.iter().filter(|row| row.detail.starts_with("團隊"));
    assert_eq!(marked.count(), 1);

    desk.delete(shared).unwrap();
    assert!(desk.vaults().note(shared).is_none());
    assert_eq!(desk.undo().unwrap(), Some(shared));
    assert_eq!(desk.vaults().home(shared), Some(Home::Team));
    assert_eq!(desk.vaults().home(private), Some(Home::Mine));
}

#[test]
fn a_goal_is_found_in_the_same_vault_only() {
    let mut desk = team_desk();
    write(&mut desk, "降低人工作業", "");
    desk.set_kind("目標 2026").unwrap();
    write_in(&mut desk, Home::Team, "自動對帳", "");
    assert!(desk.set_kind("重點 1月 降低人工作業").is_err());
}

#[test]
fn a_line_that_adds_a_person() {
    assert_eq!(person_line("人員 李美玲"), Some("李美玲"));
    assert_eq!(person_line(" 同事：陳小明 "), Some("陳小明"));
    assert_eq!(person_line("人員"), None);
    assert_eq!(person_line("人員名單整理"), None);
}

#[test]
fn a_person_stays_who_it_is() {
    let mut desk = team_desk();
    assert!(!desk.in_team());
    desk.add_person("王主任").unwrap();
    assert!(desk.in_team());
    // Without this note the next person would become the manager.
    assert!(desk.keeps(BOSS) && desk.delete(BOSS).is_err());
    desk.add_person("張三").unwrap();
    let members = desk.vaults().members();
    let new = members.iter().find(|m| m.name == "張三").unwrap();
    assert!(new.id != BOSS && !new.manager);
}

#[test]
fn a_private_task_with_my_own_name_stays_mine_in_a_team() {
    let mut desk = team_desk();
    desk.add_person("王主任").unwrap();
    let me = desk.vaults().me(Home::Mine);
    write(&mut desk, "甲", &format!("- [ ] 看合約 @[n:{me}]\n"));
    let page = desk.page();
    assert_eq!((page.items.len(), page.later), (1, 0));
}
