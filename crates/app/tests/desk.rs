//! Listing, opening and saving notes, and making and unlocking a vault.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use fastnotes_app::desk::{Desk, Row};
use fastnotes_app::place::{Place, Secret};
use fastnotes_core::id::Id;
use fastnotes_note::library::{Library, SaveError};
use fastnotes_vault::disk::MemDisk;
use fastnotes_vault::env::{Clock, CountingRng, SystemRng};
use fastnotes_vault::header::new_team;
use fastnotes_vault::open::{create, Layout};
use fastnotes_vault::ErrorKind;
use zeroize::Zeroizing;

/// 2026-01-01 00:00 UTC.
const NOW: u64 = 1_767_225_600_000;
const HOUR: u64 = 3_600_000;
const TAIPEI: i64 = 8 * HOUR as i64;

#[derive(Clone)]
struct Hands(Rc<Cell<u64>>);
impl Clock for Hands {
    fn now_ms(&self) -> u64 {
        self.0.get()
    }
}

fn desk() -> (Desk<MemDisk, Hands, SystemRng>, Hands) {
    let mut disk = MemDisk::default();
    let unlocked = new_team(&mut CountingRng(0)).unwrap();
    let vault = unlocked.header.vault();
    let layout = Layout::new(Path::new("v"), Path::new("a"), &vault);
    create(&mut disk, &layout, &unlocked, NOW, &mut SystemRng).unwrap();
    let library = Library::open(disk, layout, unlocked, Id([9; 16])).unwrap();
    let hands = Hands(Rc::new(Cell::new(NOW)));
    let mut desk = Desk::new(library, hands.clone(), SystemRng, TAIPEI);
    desk.start_writing(false).unwrap();
    (desk, hands)
}

fn write(desk: &mut Desk<MemDisk, Hands, SystemRng>, title: &str, text: &str) -> Id {
    let id = desk.begin().unwrap();
    let now = Instant::now();
    desk.touched(now);
    desk.save(title, text, now).unwrap();
    id
}

#[test]
fn a_note_is_saved_a_moment_after_typing_stops() {
    let (mut desk, _) = desk();
    let id = desk.begin().unwrap();
    assert_eq!(desk.due(), None);
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    desk.touched(at(0));
    desk.touched(at(500));
    assert_eq!(desk.due(), Some(at(1_500)));
    // Someone who never stops is saved all the same.
    for tenth in 6..200 {
        desk.touched(at(tenth * 100));
    }
    assert_eq!(desk.due(), Some(at(10_000)));
    desk.save("標題", "內容", at(10_000)).unwrap();
    assert!(!desk.unsaved() && desk.due().is_none());
    assert_eq!(desk.library().note(id).unwrap().text, "內容");
    assert_eq!(desk.position(id), Some(0));
    assert_eq!(desk.names()[&id], "標題");
}

#[test]
fn an_untouched_or_empty_note_is_not_stored() {
    let (mut desk, _) = desk();
    desk.begin().unwrap();
    desk.save("", "", Instant::now()).unwrap();
    desk.touched(Instant::now());
    desk.save(" ", "\n", Instant::now()).unwrap();
    assert!(!desk.unsaved());
    assert_eq!(desk.listed(), 0);
}

#[test]
fn what_cannot_be_saved_stays_unsaved_and_is_tried_again() {
    let (mut desk, _) = desk();
    let id = desk.begin().unwrap();
    let now = Instant::now();
    desk.touched(now);
    let long = "長".repeat(2_000);
    assert_eq!(desk.save(&long, "", now), Err(SaveError::TooLong));
    assert!(desk.unsaved());
    assert_eq!(desk.due(), Some(now + Duration::from_secs(5)));
    desk.touched(now);
    desk.save("短", "", now).unwrap();
    assert!(!desk.unsaved());
    assert_eq!(desk.library().note(id).unwrap().title, "短");
}

#[test]
fn the_list_shows_title_words_and_time() {
    let (mut desk, hands) = desk();
    hands.0.set(NOW - 400 * 24 * HOUR);
    write(
        &mut desk,
        "",
        "\n# 會議 **紀錄**\n- [ ] 寄報告 due:2026-01-05\n",
    );
    hands.0.set(NOW + HOUR);
    let new = write(&mut desk, "採購案", "第一段\n廠商已經回覆報價單的內容\n");
    hands.0.set(NOW + 2 * HOUR);
    let row = |title: &str, detail: &str, when: &str| Row {
        title: title.into(),
        marked: Vec::new(),
        detail: detail.into(),
        when: when.into(),
    };
    assert_eq!(desk.at(0), Some(new));
    // Nine in the morning in Taipei.
    assert_eq!(desk.row(0), Some(row("採購案", "第一段", "09:00")));
    assert_eq!(desk.row(1), Some(row("會議 紀錄", "寄報告", "2024/11/27")));
    assert_eq!(desk.row(2), None);

    desk.look_for("报价");
    assert_eq!((desk.listed(), desk.total()), (1, 1));
    assert_eq!(desk.row(0).unwrap().detail, "廠商已經回覆報價單的內容");
    desk.look_for("采购");
    let marked = desk.row(0).unwrap().marked;
    assert_eq!((marked.len(), marked[0].clone()), (1, 0..6));
    desk.look_for("沒有這個");
    assert_eq!(desk.listed(), 0);
}

#[test]
fn a_deleted_note_comes_back() {
    let (mut desk, _) = desk();
    let id = write(&mut desk, "甲", "內容");
    desk.delete(id).unwrap();
    assert_eq!((desk.open_note(), desk.listed()), (None, 0));
    assert!(!desk.names().contains_key(&id));
    assert_eq!(desk.undelete().unwrap(), Some(id));
    assert_eq!(desk.library().note(id).unwrap().text, "內容");
    assert_eq!(desk.undelete().unwrap(), None);
}

fn folder(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&path);
    path
}

#[test]
fn a_vault_on_disk_is_made_locked_and_unlocked() {
    let root = folder("place");
    // Little memory, so that the test is quick.
    let place = Place::new(&root, 256 << 20);
    assert!(place.is_empty().unwrap());
    let short = place.create("短密碼").err().unwrap();
    assert_eq!(short.kind, ErrorKind::PasswordTooShort);
    assert!(place.is_empty().unwrap());

    let password = "夠長的主密碼 一二三四五六";
    let (made, recovery) = place.create(password).unwrap();
    let mut desk = Desk::new(
        made.library,
        fastnotes_vault::env::SystemClock,
        SystemRng,
        0,
    );
    desk.start_writing(false).unwrap();
    let id = desk.begin().unwrap();
    desk.touched(Instant::now());
    desk.save("甲", "內容", Instant::now()).unwrap();
    desk.mark(Instant::now()).unwrap();
    assert!(!place.is_empty().unwrap());
    assert_eq!(
        place.create(password).err().unwrap().kind,
        ErrorKind::Locked
    );
    let typed = |text: &str| Secret::Password(Zeroizing::new(text.into()));
    let second = place.unlock(&typed(password)).err().unwrap();
    assert_eq!(second.kind, ErrorKind::Locked);
    drop(desk);
    drop(made.lock);

    assert_eq!(
        place.create(password).err().unwrap().kind,
        ErrorKind::Exists
    );
    let wrong = place.unlock(&typed("不對的主密碼 一二三四五六"));
    assert_eq!(wrong.err().unwrap().kind, ErrorKind::WrongSecretOrDamaged);
    for secret in [typed(password), Secret::Recovery(recovery)] {
        let opened = place.unlock(&secret).unwrap();
        assert_eq!(opened.library.note(id).unwrap().text, "內容");
    }
}
