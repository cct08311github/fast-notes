//! Older versions of notes, and notes that were deleted.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Instant;

use common::{desk, team_desk, write, write_in, TeamDesk, HOUR, NOW};
use fastnotes_app::vaults::Home;
use fastnotes_core::id::Id;

fn change(desk: &mut TeamDesk, id: Id, title: &str, text: &str) {
    desk.open(id);
    desk.touched(Instant::now());
    desk.save(title, text, Instant::now()).unwrap();
}

#[test]
fn a_note_goes_back_to_what_it_was_and_forth() {
    let (mut desk, hands) = desk();
    let id = write(&mut desk, "計畫", "甲\n乙");
    // Of what came shortly after each other only the last is offered.
    change(&mut desk, id, "計畫", "甲\n乙\n丙");
    hands.0.set(NOW + HOUR);
    change(&mut desk, id, "新計畫", "甲\n丁");
    write(&mut desk, "別的", "x");
    desk.open(id);

    let pasts = desk.versions().unwrap();
    assert!(pasts.whole && pasts.of == Some(id));
    let [old] = &pasts.rows[..] else {
        panic!("{}", pasts.rows.len());
    };
    let told = desk.tell_past(old, false);
    assert_eq!(told, ("今天 08:00".into(), "計畫，3 個字".into()));
    let words = "和現在比：標題不同、多 2 行、少 1 行";
    assert_eq!(desk.tell_change(old), words);

    desk.touched(Instant::now());
    assert!(desk.bring_back(old).is_err());
    desk.save("新計畫", "甲\n丁", Instant::now()).unwrap();
    desk.bring_back(old).unwrap();
    assert_eq!(desk.vaults().note(id), Some(&old.note));
    // What it was before that is kept as well.
    let texts = desk.versions().unwrap().rows;
    assert_eq!(texts[0].note.text, "甲\n丁");
    desk.undo().unwrap();
    assert_eq!(desk.vaults().note(id).unwrap().title, "新計畫");
}

#[test]
fn deleted_notes_come_back_to_where_they_were() {
    let mut desk = team_desk();
    let mine = write_in(&mut desk, Home::Mine, "我的", "舊");
    change(&mut desk, mine, "我的", "內容");
    let team = write_in(&mut desk, Home::Team, "大家的", "內容");
    write_in(&mut desk, Home::Mine, "留著", "");
    assert!(desk.deleted().unwrap().rows.is_empty());
    desk.delete(mine).unwrap();
    desk.delete(team).unwrap();

    let gone = desk.deleted().unwrap();
    assert!(gone.whole && gone.of.is_none() && gone.rows.len() == 2);
    for past in &gone.rows {
        assert_eq!(past.note.text, "內容");
        desk.bring_back(past).unwrap();
    }
    assert_eq!(desk.vaults().home(mine), Some(Home::Mine));
    assert_eq!(desk.vaults().home(team), Some(Home::Team));
    let told = desk.tell_past(gone.rows.iter().find(|p| p.id == team).unwrap(), true);
    assert_eq!(told, ("大家的".into(), "團隊　今天 08:00 刪除".into()));
    assert!(desk.deleted().unwrap().rows.is_empty());
}
