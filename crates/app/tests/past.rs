//! Older versions of notes, and notes that were deleted.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use common::{desk, team_desk, write, write_in, Hands, TeamDesk, BOSS, HOUR, NOW, TAIPEI};
use fastnotes_app::desk::Desk;
use fastnotes_app::vaults::{Home, Vaults};
use fastnotes_core::id::Id;
use fastnotes_note::library::{Change, Library};
use fastnotes_note::{Note, Object, Personal, Shelf, Team};
use fastnotes_vault::disk::{MemDisk, Until};
use fastnotes_vault::env::{CountingRng, SystemRng};
use fastnotes_vault::header::new_team;
use fastnotes_vault::open::{create, Layout};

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
    let told = desk.tell_past(old);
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
    let told = desk.tell_past(gone.rows.iter().find(|p| p.id == team).unwrap());
    assert_eq!(told, ("大家的".into(), "團隊　今天 08:00 刪除".into()));
    assert!(desk.deleted().unwrap().rows.is_empty());
}

fn same_id(seed: u8) -> (Desk<Until<MemDisk>, Hands, SystemRng>, Id) {
    let mut vaults = Vaults::alone(stoppable(seed, Personal::new(Id([9; 16])), Arc::default()));
    let mut team = stoppable(1, Team::new(BOSS, BOSS), Arc::default());
    let clock = Hands(Default::default());
    clock.0.set(NOW);
    vaults.mine.start_writing(false, &clock).unwrap();
    team.start_writing(false, &clock).unwrap();
    vaults.team = Some(team);
    let id = Id([8; 16]);
    for (home, title) in [(Home::Mine, "自己"), (Home::Team, "團隊")] {
        let mut note = Note::new(NOW);
        note.title = title.into();
        let put = Change::Put(id, Object::Note(Box::new(note)));
        vaults
            .save(home, vec![put], &clock, &mut SystemRng)
            .unwrap();
    }
    (Desk::new(vaults, clock, SystemRng, TAIPEI), id)
}

#[test]
fn undo_stays_in_one_vault_even_when_both_have_the_same_id() {
    let (mut desk, id) = same_id(0);
    desk.delete(id).unwrap();
    assert_eq!(desk.vaults().home(id), Some(Home::Team));
    assert_eq!(desk.undo().unwrap(), Some(id));
    assert_eq!(desk.library().note(id).unwrap().title, "自己");

    // Restore each deleted note, then undo only the team restore.
    desk.delete(id).unwrap();
    desk.delete(id).unwrap();
    let gone = desk.deleted().unwrap();
    let from = |home| gone.rows.iter().find(|past| past.home == home).unwrap();
    desk.bring_back(from(Home::Mine)).unwrap();
    desk.open(id).unwrap();
    desk.bring_back(from(Home::Team)).unwrap();
    assert_eq!(desk.undo().unwrap(), Some(id));
    assert!(desk.vaults().team.as_ref().unwrap().note(id).is_none());
    assert_eq!(desk.library().note(id).unwrap().title, "自己");
    assert_eq!(desk.home(), Some(Home::Mine));
}

#[test]
fn wiping_a_row_from_another_vault_leaves_history_and_undo_alone() {
    let (mut old, id) = same_id(0);
    old.delete(id).unwrap();
    old.delete(id).unwrap();
    let gone = old.deleted().unwrap();
    assert_eq!(gone.rows.len(), 2);
    for mut stale in gone.rows {
        let (mut desk, _) = same_id(2);
        desk.delete(id).unwrap();
        stale.home = Home::Mine;
        assert_eq!(
            desk.wipe(&stale).unwrap_err().kind,
            fastnotes_vault::ErrorKind::NotFound
        );
        assert_eq!(desk.deleted().unwrap().rows.len(), 1);
        assert_eq!(desk.undo().unwrap(), Some(id));
        assert_eq!(desk.library().note(id).unwrap().title, "自己");
    }
}

#[test]
fn the_open_team_note_keeps_its_vault_when_a_personal_note_comes_back() {
    let (mut desk, id) = same_id(0);
    desk.delete(id).unwrap();
    assert_eq!(desk.open(id).unwrap().title, "團隊");
    assert_eq!(desk.undo().unwrap(), Some(id));
    assert_eq!(desk.home(), Some(Home::Team));
    let now = Instant::now();
    desk.touched(now);
    desk.save("自己", "", now).unwrap();
    let team = desk.vaults().team.as_ref().unwrap();
    assert_eq!(team.note(id).unwrap().title, "自己");
    desk.touched(now);
    desk.save("共用", "更新", now).unwrap();
    assert_eq!(desk.library().note(id).unwrap().title, "自己");
    desk.delete(id).unwrap();
    assert_eq!(desk.vaults().home(id), Some(Home::Mine));
    assert!(desk.vaults().team.as_ref().unwrap().note(id).is_none());
    assert_eq!(desk.undo().unwrap(), Some(id));
    assert_eq!(
        desk.vaults().team.as_ref().unwrap().note(id).unwrap().text,
        "更新"
    );
}

#[test]
fn a_team_replacement_does_not_receive_the_open_pages_edits() {
    let (mut desk, id) = same_id(0);
    desk.delete(id).unwrap();
    desk.open(id).unwrap();
    let now = Instant::now();
    desk.touched(now);
    let mut other = stoppable(2, Team::new(BOSS, BOSS), Arc::default());
    other
        .start_writing(false, &Hands(Default::default()))
        .unwrap();
    desk.join(other);
    assert!(desk.save("原團隊", "更新", now).is_err());
    assert!(desk.unsaved());
    assert!(desk.delete(id).is_err());
    assert!(desk.vaults().team.as_ref().unwrap().note(id).is_none());
}

#[test]
fn neither_undo_nor_a_selected_deletion_can_restore_into_a_replacement_team() {
    let mut vaults = Vaults::alone(stoppable(0, Personal::new(Id([9; 16])), Arc::default()));
    vaults.team = Some(stoppable(1, Team::new(BOSS, BOSS), Arc::default()));
    let clock = Hands(Default::default());
    clock.0.set(NOW);
    let mut desk = Desk::new(vaults, clock.clone(), SystemRng, TAIPEI);
    desk.start_writing(false).unwrap();
    let id = desk.begin(Home::Team).unwrap();
    let now = Instant::now();
    desk.touched(now);
    desk.save("舊團隊", "內容", now).unwrap();
    desk.delete(id).unwrap();
    let gone = desk.deleted().unwrap().rows.pop().unwrap();
    assert_eq!((gone.home, gone.id), (Home::Team, id));
    let mut other = stoppable(2, Team::new(BOSS, BOSS), Arc::default());
    other.start_writing(false, &clock).unwrap();
    desk.join(other);
    assert_eq!(desk.undo().unwrap(), None);
    assert!(desk.vaults().note(id).is_none());
    assert_eq!(desk.tell_past(&gone).1, "原來的筆記庫尚未開啟");
    assert!(desk.tell_change(&gone).contains("無法取回"));
    assert_eq!(
        desk.bring_back(&gone),
        Err(fastnotes_note::library::SaveError::Store(
            fastnotes_vault::ErrorKind::NotFound.into()
        ))
    );
    assert!(desk.vaults().note(id).is_none());
}

#[test]
fn what_is_wrong_with_the_team_does_not_hide_what_the_user_deleted() {
    let stop = Arc::new(AtomicBool::new(false));
    let mut vaults = Vaults::alone(stoppable(0, Personal::new(Id([9; 16])), Arc::default()));
    vaults.team = Some(stoppable(1, Team::new(BOSS, BOSS), stop.clone()));
    let mut desk = Desk::new(vaults, Hands(Default::default()), SystemRng, TAIPEI);
    desk.start_writing(false).unwrap();
    let id = desk.begin(Home::Mine).unwrap();
    let now = Instant::now();
    desk.touched(now);
    desk.save("我的", "內容", now).unwrap();
    desk.delete(id).unwrap();
    stop.store(true, Ordering::Relaxed);
    let gone = desk.deleted().unwrap();
    assert!(!gone.whole);
    assert_eq!(gone.rows.len(), 1);
}

fn stoppable<S: Shelf>(seed: u8, shelf: S, stop: Arc<AtomicBool>) -> Library<Until<MemDisk>, S> {
    let disk = MemDisk::default();
    let mut disk = Until { disk, stop };
    let unlocked = new_team(&mut CountingRng(seed)).unwrap();
    let vault = unlocked.header.vault();
    let layout = Layout::new(Path::new("v"), Path::new("a"), &vault);
    create(&mut disk, &layout, &unlocked, NOW, &mut SystemRng).unwrap();
    Library::open(disk, (), layout, unlocked, shelf).unwrap()
}
