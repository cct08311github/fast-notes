//! Backups on the disk: one a day, notes taken back from one, and all of it on a computer
//! that has nothing.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fastnotes_app::backup::{FolderError, Found, Task};
use fastnotes_app::desk::Desk;
use fastnotes_app::page::Of;
use fastnotes_app::past::Pasts;
use fastnotes_app::place::{Place, Secret};
use fastnotes_app::vaults::Home;
use fastnotes_core::id::Id;
use fastnotes_vault::env::{SystemClock, SystemRng};
use fastnotes_vault::inbox::MAX_FILE;
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::ErrorKind;
use zeroize::Zeroizing;

const PASSWORD: &str = "夠長的主密碼 一二三四五六";

type Notes = Desk<RealDisk, SystemClock, SystemRng>;

fn folder(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(path.join("backups")).unwrap();
    path
}

fn secret() -> Secret {
    Secret::Password(Zeroizing::new(PASSWORD.into()))
}

fn begun(root: &Path) -> (Place, Notes, String) {
    let place = Place::new(root, 256 << 20);
    let (made, key) = place.create(PASSWORD).unwrap();
    let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    (place, desk, key.to_string())
}

fn unlock(place: &Place) -> Notes {
    let opened = place.unlock(&secret()).unwrap();
    assert_eq!(opened.trouble, None);
    let mut desk = Desk::new(opened, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    desk
}

fn type_in(desk: &mut Notes, title: &str, text: &str) {
    let now = Instant::now();
    desk.touched(now);
    desk.save(title, text, now).unwrap();
}

fn write(desk: &mut Notes, home: Home, title: &str, text: &str) -> Id {
    let id = desk.begin(home).unwrap();
    type_in(desk, title, text);
    id
}

fn text(desk: &Notes, id: Id) -> Option<&str> {
    Some(&desk.vaults().note(id)?.text)
}

/// The backups that the page lists, the newest first.
fn days(desk: &Notes, place: &Place) -> Vec<u64> {
    let rows = desk.backup_page(place).rows.into_iter();
    let days = rows.filter_map(|row| match row.of {
        Of::Day(time_ms) => Some(time_ms),
        _ => None,
    });
    days.collect()
}

fn make(desk: &mut Notes) {
    let report = desk.back_up(true).unwrap().run();
    assert!(desk.backed_up(report).is_none());
}

fn look(desk: &mut Notes, time_ms: u64) -> Pasts {
    let report = desk.look_into(time_ms).unwrap().run();
    desk.backed_up(report).unwrap().unwrap().1
}

fn files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => found.extend(files(&path)),
            false => found.push(path),
        }
    }
    found
}

/// The folders that what was here before was moved to.
fn moved(root: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(root).unwrap();
    let paths = entries.map(|entry| entry.unwrap().path());
    let old = paths.filter(|path| format!("{path:?}").contains("before-restore-"));
    old.collect()
}

#[test]
fn a_backup_is_made_once_a_day() {
    let root = folder("backup-daily");
    let (place, mut desk, _) = begun(&root.join("notes"));
    let now = Instant::now();
    assert_eq!(desk.backup_at(now), None);
    assert_eq!(desk.tell_backup(), Some("還沒有備份"));
    assert!(desk.back_up(true).is_none());
    assert!(desk.backup_page(&place).rows.is_empty());

    for inside in [root.join("notes/vault"), root.join("notes"), root.clone()] {
        let refused = desk.back_up_to(&place, &inside);
        assert_eq!(refused, Err(FolderError::Inside));
    }
    let gone = desk.back_up_to(&place, &root.join("none"));
    assert_eq!(gone, Err(FolderError::Unreachable));

    desk.back_up_to(&place, &root.join("backups")).unwrap();
    assert!(desk.backup_at(now).is_some() && desk.tell_backup().is_none());
    let task: Task = desk.back_up(false).unwrap();
    // One at a time.
    assert!(desk.back_up(true).is_none() && desk.backup_at(now).is_none());
    assert!(desk.backup_page(&place).rows[0].agree.is_none());
    let report = task.run();
    assert!(desk.backed_up(report).is_none());
    assert_eq!((desk.backup_at(now), days(&desk, &place).len()), (None, 1));

    // Unlocked again on the same day it finds the one there is, a while later.
    drop(desk);
    let mut desk = unlock(&place);
    let due = desk.backup_at(now).unwrap();
    assert!(due > Instant::now() + Duration::from_secs(5));
    let before = files(&root.join("backups")).len();
    let report = desk.back_up(false).unwrap().run();
    desk.backed_up(report);
    assert_eq!(files(&root.join("backups")).len(), before);
    assert_eq!(days(&desk, &place).len(), 1);

    // Nobody can read in it what was written.
    write(&mut desk, Home::Mine, "極機密的標題", "很特別的內容");
    make(&mut desk);
    for file in files(&root.join("backups")) {
        let bytes = std::fs::read(file).unwrap();
        for words in ["極機密的標題", "很特別的內容"] {
            assert!(!bytes.windows(words.len()).any(|w| w == words.as_bytes()));
        }
    }
}

#[test]
fn a_backup_that_fails_is_told_and_tried_again() {
    let root = folder("backup-away");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.back_up_to(&place, &root.join("backups")).unwrap();
    std::fs::remove_dir_all(root.join("backups")).unwrap();
    std::fs::write(root.join("backups"), "").unwrap();
    make(&mut desk);
    assert_eq!(desk.tell_backup(), Some("備份沒有成功"));
    assert!(desk.backup_page(&place).said.iter().any(|(_, bad)| *bad));
    assert!(desk.backup_at(Instant::now()).unwrap() > Instant::now());
    std::fs::remove_file(root.join("backups")).unwrap();
    std::fs::create_dir(root.join("backups")).unwrap();
    make(&mut desk);
    assert_eq!(desk.tell_backup(), None);

    // Locking stops the one that is going on.
    let task = desk.back_up(true).unwrap();
    let before = files(&root.join("backups"));
    drop(desk);
    let report = task.run();
    assert_eq!(files(&root.join("backups")), before);
    let mut desk = unlock(&place);
    desk.backed_up(report);
    assert_eq!(desk.tell_backup(), Some("備份沒有成功"));
}

#[test]
fn notes_are_taken_back_from_a_day() {
    let root = folder("backup-notes");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.found(&place).unwrap();
    desk.add_person("王主任").unwrap();
    let same = write(&mut desk, Home::Mine, "沒改過", "一樣\n");
    let changed = write(&mut desk, Home::Mine, "會改的", "原來的內容\n");
    let bytes = Zeroizing::new("附件".as_bytes().to_vec());
    let file = desk.attach(&[("a.txt".into(), bytes)]).unwrap()[0].id;
    let team = write(&mut desk, Home::Team, "團隊的", "大家的內容\n");
    desk.back_up_to(&place, &root.join("backups")).unwrap();
    make(&mut desk);
    let then = days(&desk, &place)[0];
    assert!(look(&mut desk, then).rows.is_empty());

    desk.open(changed).unwrap();
    type_in(&mut desk, "會改的", "弄壞了\n");
    desk.open(team).unwrap();
    type_in(&mut desk, "團隊的", "也弄壞了\n");
    let new = write(&mut desk, Home::Mine, "後來的", "後來的內容\n");
    // The file is gone from the vault, as if it had been cleaned up.
    let kept = files(&root.join("notes/vault/att"));
    assert_eq!(kept.len(), 1);
    std::fs::remove_file(&kept[0]).unwrap();

    let pasts = look(&mut desk, then);
    assert!(pasts.whole && pasts.of.is_none());
    let mut found: Vec<Id> = pasts.rows.iter().map(|past| past.id).collect();
    let mut wanted = vec![changed, team];
    found.sort();
    wanted.sort();
    assert_eq!(found, wanted);
    for past in &pasts.rows {
        assert!(desk.tell_past(past).1.starts_with("後來改過"));
        desk.bring_back(past).unwrap();
    }
    assert_eq!(text(&desk, team), Some("大家的內容\n"));
    assert!(text(&desk, changed).unwrap().starts_with("原來的內容"));
    assert_eq!(text(&desk, same), Some("一樣\n"));
    assert_eq!(text(&desk, new), Some("後來的內容\n"));
    desk.open(changed).unwrap();
    assert_eq!(*desk.read_file(file).unwrap(), "附件".as_bytes());
    // What it was in between is still among its older versions.
    let older = desk.versions().unwrap();
    assert!(older.rows.iter().any(|past| past.note.text == "弄壞了\n"));
    drop(desk);
    let desk = unlock(&place);
    assert!(text(&desk, changed).unwrap().starts_with("原來的內容"));
}

#[test]
fn all_of_it_comes_back_on_another_computer() {
    let root = folder("backup-whole");
    let backups = root.join("backups");
    let (place, mut desk, key) = begun(&root.join("old"));
    desk.found(&place).unwrap();
    desk.add_person("王主任").unwrap();
    let mine = write(&mut desk, Home::Mine, "我的", "一\n");
    let team = write(&mut desk, Home::Team, "團隊的", "二\n");
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    // Each has its own time.
    std::thread::sleep(Duration::from_millis(5));
    desk.open(mine).unwrap();
    type_in(&mut desk, "我的", "三\n");
    make(&mut desk);
    drop(desk);

    let none = Found::look(&root.join("old/vault"));
    assert_eq!(none.unwrap_err().kind, ErrorKind::NotFound);
    let found = Found::look(&backups).unwrap();
    assert!(found.tell(0).contains("內容"));
    let new = Place::new(&root.join("new"), 256 << 20);
    let wrong = Secret::Password(Zeroizing::new("不是這個主密碼 一二三四".into()));
    let refused = new.restore(&found, &wrong).unwrap_err();
    assert_eq!(refused.kind, ErrorKind::WrongSecretOrDamaged);
    assert!(new.is_empty().unwrap());

    let restored = new.restore(&found, &secret()).unwrap();
    assert_eq!((restored.old, restored.jots_left), (None, 0));
    let mut desk = unlock(&new);
    assert_eq!(
        (text(&desk, mine), text(&desk, team)),
        (Some("三\n"), Some("二\n"))
    );
    assert!(!root.join("new/restoring").exists());

    // What was written since is moved aside, not lost.
    let since = write(&mut desk, Home::Mine, "還原前寫的", "四\n");
    let held = new.restore(&found, &secret()).unwrap_err();
    assert_eq!(held.kind, ErrorKind::Locked);
    drop(desk);
    // Nor what was jotted down and was never read.
    let inbox = new.inbox(None).unwrap();
    inbox.put(&mut RealDisk, "五", 0, &mut SystemRng).unwrap();
    let key = Secret::Recovery(Zeroizing::new(key));
    let restored = new.restore(&found, &key).unwrap();
    assert_eq!(restored.jots_left, 0);
    let old = restored.old.unwrap();
    assert_eq!(unlock(&new).collect_jots().unwrap().taken, 1);
    assert_eq!(text(&unlock(&new), since), None);
    let aside = Place::new(&old, 256 << 20);
    assert_eq!(text(&unlock(&aside), since), Some("四\n"));

    // The folder of the vault itself does as well.
    let entries = std::fs::read_dir(&backups).unwrap();
    let inner = entries.map(|entry| entry.unwrap().path()).next().unwrap();
    Found::look(&inner).unwrap();
    // On the same day only the last one stays.
    assert_eq!(found.earlier().unwrap_err().kind, ErrorKind::NotFound);
}

#[test]
fn a_jotting_that_is_too_long_stays_behind_and_is_told_of() {
    let root = folder("backup-jots");
    let backups = root.join("backups");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    let header = desk.library().header().clone();
    drop(desk);
    let inbox = place.inbox(Some(&header)).unwrap();
    inbox.put(&mut RealDisk, "好的", 0, &mut SystemRng).unwrap();
    let folder = root.join("notes/vault/inbox");
    std::fs::write(folder.join("00.fni"), vec![0; MAX_FILE + 1]).unwrap();
    // Neither of them is a jotting.
    std::fs::write(folder.join("desktop.ini"), "x").unwrap();
    std::fs::write(folder.join("01.tmp"), "x").unwrap();

    let found = Found::look(&backups).unwrap();
    let restored = place.restore(&found, &secret()).unwrap();
    assert_eq!(restored.jots_left, 1);
    assert_eq!(files(&folder).len(), 1);
    let old = restored.old.unwrap().join("vault/inbox");
    assert!(old.join("00.fni").exists());
    assert_eq!(unlock(&place).collect_jots().unwrap().taken, 1);
}

#[test]
fn a_damaged_backup_changes_nothing() {
    let root = folder("backup-damaged");
    let backups = root.join("backups");
    let (place, mut desk, _) = begun(&root.join("notes"));
    let id = write(&mut desk, Home::Mine, "我的", "一\n");
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    drop(desk);
    let all = files(&backups);
    let is_list = |path: &&PathBuf| path.extension().is_some_and(|ext| ext == "fnl");
    let biggest = all.iter().filter(|path| !is_list(path));
    let biggest = biggest.max_by_key(|path| path.metadata().unwrap().len());
    let mut bytes = std::fs::read(biggest.unwrap()).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(biggest.unwrap(), bytes).unwrap();
    let found = Found::look(&backups).unwrap();
    place.restore(&found, &secret()).unwrap_err();
    assert_eq!(text(&unlock(&place), id), Some("一\n"));
    assert!(moved(&root.join("notes")).is_empty());

    let list = all.iter().find(is_list).unwrap();
    std::fs::write(list, "x").unwrap();
    let none = Found::look(&backups).unwrap_err();
    assert_eq!(none.kind, ErrorKind::NotFound);
}

#[test]
fn moving_into_place_goes_on_where_it_stopped() {
    let root = folder("backup-stopped");
    // The order things are moved in; after each of them the computer may go off.
    let moves = [
        ("vault", "before/vault"),
        ("spaces", "before/spaces"),
        ("anchors", "before/anchors"),
        ("restoring/anchors", "anchors"),
        ("restoring/spaces", "spaces"),
        ("restoring/vault", "vault"),
    ];
    for stopped in 0..=moves.len() {
        let here = root.join(format!("notes{stopped}"));
        let (place, mut desk, _) = begun(&here);
        let old = write(&mut desk, Home::Mine, "原來的", "一\n");
        drop(desk);
        let (_, mut desk, _) = begun(&here.join("restoring"));
        let new = write(&mut desk, Home::Mine, "還原的", "二\n");
        drop(desk);
        for folder in ["spaces", "restoring/spaces", "before"] {
            std::fs::create_dir_all(here.join(folder)).unwrap();
        }
        // Without the last word it was not whole, and nothing happens.
        place.settle().unwrap();
        assert_eq!(text(&unlock(&place), old), Some("一\n"));
        std::fs::write(here.join("restoring/whole"), "before").unwrap();
        for (from, to) in &moves[..stopped] {
            std::fs::rename(here.join(from), here.join(to)).unwrap();
        }
        place.settle().unwrap();
        place.settle().unwrap();
        assert_eq!(text(&unlock(&place), new), Some("二\n"), "{stopped}");
        let aside = Place::new(&here.join("before"), 256 << 20);
        assert_eq!(text(&unlock(&aside), old), Some("一\n"), "{stopped}");
        assert!(!here.join("restoring").exists());
    }
}
