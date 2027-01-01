//! Backups on the disk: one a day, notes taken back from one, and all of it on a computer
//! that has nothing.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use common::{Hands, HOUR};

use fastnotes_app::backup::{explain_restore, FolderError, Found, Task};
use fastnotes_app::desk::Desk;
use fastnotes_app::page::Of;
use fastnotes_app::past::Pasts;
use fastnotes_app::place::{Place, Secret};
use fastnotes_app::share::Standing;
use fastnotes_app::vaults::Home;
use fastnotes_core::id::Id;
use fastnotes_note::library::{Change, SaveError};
use fastnotes_note::Object;
use fastnotes_vault::attachment::{self, Shared as Sealed};
use fastnotes_vault::env::{Clock, SystemClock, SystemRng};
use fastnotes_vault::inbox::MAX_FILE;
use fastnotes_vault::open::Layout;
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

/// Notes in a folder that has them directly, as an older version and a copy that a
/// restore makes have.
fn begun_in(root: &Path) -> (Place, Notes) {
    let place = Place::of(root, 256 << 20);
    let (made, _) = place.create(PASSWORD).unwrap();
    let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    (place, desk)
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

    for inside in [
        root.join("notes/data/vault"),
        root.join("notes"),
        root.clone(),
    ] {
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
    assert_eq!(desk.tell_backup(), None);
}

#[test]
fn a_failed_manual_backup_is_retried_even_after_todays_success() {
    let root = folder("backup-again-today");
    let (place, mut desk, _) = begun(&root.join("notes"));
    let backups = root.join("backups");
    let away = root.join("away");
    let id = write(&mut desk, Home::Mine, "記錄", "第一次");
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    assert_eq!(desk.backup_at(Instant::now()), None);
    desk.open(id).unwrap();
    type_in(&mut desk, "記錄", "第二次");

    std::fs::rename(&backups, &away).unwrap();
    std::fs::write(&backups, "").unwrap();
    let before = Instant::now();
    make(&mut desk);
    let after = Instant::now();
    let delay = Duration::from_secs(10 * 60);
    let due = desk.backup_at(after).unwrap();
    assert!((before + delay..=after + delay).contains(&due));
    assert_eq!(desk.tell_backup(), Some("備份沒有成功"));
    std::fs::remove_file(&backups).unwrap();
    std::fs::rename(&away, &backups).unwrap();

    // Reading the previous backup must neither cancel nor satisfy the request.
    let old = days(&desk, &place)[0];
    assert_eq!(look(&mut desk, old).rows[0].note.text, "第一次");
    assert_eq!(desk.backup_at(after), Some(due));
    let report = desk.back_up(false).unwrap().run();
    assert!(desk.backed_up(report).is_none());
    assert_eq!(desk.tell_backup(), None);
    assert_eq!(desk.backup_at(Instant::now()), None);
    let latest = days(&desk, &place)[0];
    assert!(look(&mut desk, latest).rows.is_empty());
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
    let kept = files(&root.join("notes/data/vault/att"));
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

    let none = Found::look(&root.join("old/data/vault"));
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
    let aside = Place::of(&old, 256 << 20);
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
    let folder = root.join("notes/data/vault/inbox");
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
fn jottings_that_cannot_be_looked_through_are_not_counted_as_one() {
    let root = folder("backup-jots-unread");
    let backups = root.join("backups");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    drop(desk);
    std::fs::write(root.join("notes/data/vault/inbox"), "not a folder").unwrap();
    let found = Found::look(&backups).unwrap();
    let restored = place.restore(&found, &secret()).unwrap();
    assert_eq!((restored.jots_left, restored.jots_unread), (0, true));
    let old = restored.old.as_ref().unwrap().file_name().unwrap();
    let words = restored.words().1.unwrap();
    let told = format!("原檔在 {} 的 vault\\inbox", old.to_str().unwrap());
    assert!(
        words.contains("鎖定時記下的內容讀不到") && words.contains(&told),
        "{words}"
    );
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
fn retrying_a_failed_team_restore_does_not_accumulate_personal_copies() {
    use std::fs;

    let root = folder("backup-team-retry");
    let backups = root.join("backups");
    let source = root.join("source");
    let (place, mut desk, _) = begun(&source);
    let own = write(&mut desk, Home::Mine, "個人", "一");
    desk.attach(&[("sample.dat".into(), Zeroizing::new(vec![8; 1 << 20]))])
        .unwrap();
    desk.found(&place).unwrap();
    let team = write(&mut desk, Home::Team, "團隊", "二");
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    drop(desk);
    let found = Found::look(&backups).unwrap();
    let segments: Vec<_> = files(&source.join("data/spaces"))
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "fns"))
        .map(|p| fs::read(p).unwrap())
        .collect();
    let part = files(&backups)
        .into_iter()
        .find(|p| segments.contains(&fs::read(p).unwrap()))
        .unwrap();
    let away = root.join("temporarily-unavailable");
    fs::rename(&part, &away).unwrap();
    let here = root.join("target");
    let (_, mut current, _) = begun(&here);
    let active = write(&mut current, Home::Mine, "現有", "三");
    drop(current);
    let next = here.join("restoring");
    for attempt in 0..3 {
        if attempt == 1 {
            fs::create_dir(&next).unwrap();
        }
        let mut target = Place::new(&here, 256 << 20);
        assert!(!target.settle().unwrap());
        assert_eq!(
            target.restore(&found, &secret()).unwrap_err().kind,
            ErrorKind::NotFound
        );
        assert_eq!(next.exists(), attempt != 0);
        if next.exists() {
            assert!(fs::read_dir(&next).unwrap().next().is_none());
        }
        assert!(moved(&here).is_empty());
        assert!(target.told().is_none() && !target.unfinished());
        assert_eq!(text(&unlock(&target), active), Some("三"));
    }
    fs::rename(away, part).unwrap();
    let target = Place::new(&here, 256 << 20);
    let restored = target.restore(&found, &secret()).unwrap();
    let old = restored.old.unwrap();
    assert_eq!(moved(&here), std::slice::from_ref(&old));
    assert_eq!(
        text(&unlock(&Place::of(&old, 256 << 20)), active),
        Some("三")
    );
    let read = unlock(&target);
    assert_eq!(
        (text(&read, own), text(&read, team)),
        (Some("一"), Some("二"))
    );
}

#[test]
fn moving_into_place_goes_on_where_it_stopped() {
    let root = folder("backup-stopped");
    // The order an older version moved things in; after each of them the computer may go
    // off.
    let moves = [
        ("vault", "before-restore-1/vault"),
        ("spaces", "before-restore-1/spaces"),
        ("anchors", "before-restore-1/anchors"),
        ("restoring/anchors", "anchors"),
        ("restoring/spaces", "spaces"),
        ("restoring/vault", "vault"),
    ];
    for stopped in 0..=moves.len() {
        let here = root.join(format!("notes{stopped}"));
        let (_, mut desk) = begun_in(&here);
        let old = write(&mut desk, Home::Mine, "原來的", "一\n");
        drop(desk);
        let (_, mut desk) = begun_in(&here.join("restoring"));
        let new = write(&mut desk, Home::Mine, "還原的", "二\n");
        drop(desk);
        for folder in ["spaces", "restoring/spaces", "before-restore-1"] {
            std::fs::create_dir_all(here.join(folder)).unwrap();
        }
        std::fs::write(here.join("restoring/whole"), "before-restore-1").unwrap();
        for (from, to) in &moves[..stopped] {
            std::fs::rename(here.join(from), here.join(to)).unwrap();
        }
        let mut place = Place::new(&here, 256 << 20);
        assert!(place.settle().unwrap());
        assert!(!place.settle().unwrap());
        assert_eq!(text(&unlock(&place), new), Some("二\n"), "{stopped}");
        let aside = Place::of(&here.join("before-restore-1"), 256 << 20);
        assert_eq!(text(&unlock(&aside), old), Some("一\n"), "{stopped}");
        assert!(!here.join("restoring").exists());
        let told = place.told().unwrap();
        assert!(told.contains("請保留整個 before-restore-1"), "{told}");
    }
    // Without the last word the copy was not whole, and what is here stays.
    let here = root.join("unfinished");
    let (_, mut desk) = begun_in(&here);
    let old = write(&mut desk, Home::Mine, "原來的", "一\n");
    drop(desk);
    drop(begun_in(&here.join("restoring")));
    let mut place = Place::new(&here, 256 << 20);
    assert!(!place.settle().unwrap());
    assert_eq!(text(&unlock(&place), old), Some("一\n"));
    assert_eq!(place.told(), None);
}

#[test]
fn the_two_moves_into_place_go_on_where_they_stopped() {
    let root = folder("backup-stopped-two");
    let moves = [("data", "before-restore-1"), ("restoring", "data")];
    for stopped in 0..=moves.len() {
        let here = root.join(format!("notes{stopped}"));
        let (mut place, mut desk, _) = begun(&here);
        let old = write(&mut desk, Home::Mine, "原來的", "一\n");
        drop(desk);
        let (_, mut desk) = begun_in(&here.join("restoring"));
        let new = write(&mut desk, Home::Mine, "還原的", "二\n");
        drop(desk);
        // Without the last word it was not whole, and nothing happens.
        assert!(!place.settle().unwrap());
        assert_eq!(text(&unlock(&place), old), Some("一\n"));
        std::fs::write(here.join("restoring/restored"), "before-restore-1\n").unwrap();
        for (from, to) in &moves[..stopped] {
            std::fs::rename(here.join(from), here.join(to)).unwrap();
        }
        assert_eq!(place.settle().unwrap(), stopped < moves.len(), "{stopped}");
        assert!(!place.settle().unwrap());
        assert_eq!(text(&unlock(&place), new), Some("二\n"), "{stopped}");
        let aside = Place::of(&here.join("before-restore-1"), 256 << 20);
        assert_eq!(text(&unlock(&aside), old), Some("一\n"), "{stopped}");
        assert!(!here.join("restoring").exists());
    }
}

#[test]
fn a_mark_that_is_not_of_this_program_moves_nothing() {
    let root = folder("backup-mark");
    let (mut place, mut desk, _) = begun(&root.join("notes"));
    let id = write(&mut desk, Home::Mine, "原來的", "一\n");
    drop(desk);
    drop(begun_in(&root.join("notes/restoring")));
    let mark = root.join("notes/restoring/restored");
    let absolute = root.join("elsewhere").display().to_string();
    let names = [
        "",
        "../x",
        &absolute,
        "before-restore-",
        "before-restore-1x",
        "before-restore-123456789012345678901",
        "before-restore-1/../..",
    ];
    for name in names {
        std::fs::write(&mark, name).unwrap();
        assert!(!place.settle().unwrap(), "{name}");
        assert!(!mark.exists(), "{name}");
        assert!(root.join("notes/restoring/vault").exists(), "{name}");
        assert_eq!(text(&unlock(&place), id), Some("一\n"), "{name}");
    }
    assert!(!root.join("elsewhere").exists() && !root.join("x").exists());
}

#[test]
fn what_an_old_run_brought_changes_nothing() {
    let root = folder("backup-old-run");
    let (first, second) = (root.join("backups"), root.join("second"));
    std::fs::create_dir_all(&second).unwrap();
    let (place, mut desk, _) = begun(&root.join("notes"));
    for succeeds in [false, true] {
        desk.back_up_to(&place, &first).unwrap();
        let task = desk.back_up(true).unwrap();
        // Run before the folder is changed, it succeeds; after that it was stopped.
        let (ran, waiting) = match succeeds {
            true => (Some(task.run()), None),
            false => (None, Some(task)),
        };
        desk.back_up_to(&place, &second).unwrap();
        let report = ran.or_else(|| waiting.map(Task::run)).unwrap();
        let new = desk.back_up(true).unwrap();
        assert!(desk.backed_up(report).is_none());
        // The new one is still going on, and nothing is known yet.
        assert!(desk.back_up(true).is_none(), "{succeeds}");
        assert_eq!(desk.tell_backup(), None);
        assert!(desk.backup_page(&place).rows.len() == 1, "{succeeds}");
        let report = new.run();
        desk.backed_up(report);
    }
}

/// The folder of the backups of the one vault that is not in `known`.
fn other_folder(backups: &Path, known: &[PathBuf]) -> PathBuf {
    let entries = std::fs::read_dir(backups).unwrap();
    let mut new = entries.map(|entry| entry.unwrap().path());
    new.find(|path| !known.contains(path)).unwrap()
}

fn contents_of(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut all = files(folder);
    all.sort();
    let read = all.into_iter().map(|path| {
        let bytes = std::fs::read(&path).unwrap();
        (path, bytes)
    });
    read.collect()
}

#[test]
fn ones_own_backup_is_found_among_those_of_others() {
    const OTHER: &str = "另一個人的主密碼 一二三四";
    const DAY: u64 = 24 * HOUR;
    let root = folder("backup-shared");
    let backups = root.join("backups");
    let now = SystemClock.now_ms();
    let hands = Hands(Rc::new(Cell::new(now)));
    // A desk whose backups are made at chosen times.
    let person = |name: &str, password: &str| {
        let place = Place::new(&root.join(name), 256 << 20);
        let (made, _) = place.create(password).unwrap();
        let mut desk = Desk::new(made, hands.clone(), SystemRng, 0);
        desk.start_writing(false).unwrap();
        desk.back_up_to(&place, &backups).unwrap();
        desk
    };
    let mut mine = person("mine", PASSWORD);
    let mut theirs = person("theirs", OTHER);
    let make_at = |desk: &mut Desk<RealDisk, Hands, SystemRng>, ago: u64, title: &str| {
        hands.0.set(now - ago);
        let id = desk.begin(Home::Mine).unwrap();
        let at = Instant::now();
        desk.touched(at);
        desk.save(title, "內容", at).unwrap();
        assert!(desk.open(id).is_some());
        let report = desk.back_up(true).unwrap().run();
        desk.backed_up(report);
    };
    make_at(&mut mine, 2 * DAY, "一");
    let own = other_folder(&backups, &[]);
    make_at(&mut theirs, DAY + DAY / 2, "甲");
    make_at(&mut mine, DAY, "二");
    make_at(&mut theirs, 0, "乙");
    let their_folder = other_folder(&backups, std::slice::from_ref(&own));
    let before = [contents_of(&own), contents_of(&their_folder)];
    let found = Found::look(&backups).unwrap();
    let memory = 256 << 20;
    let new = Place::new(&root.join("new"), memory);
    let refused = new.restore(&found, &secret()).unwrap_err();
    assert_eq!(refused.kind, ErrorKind::WrongSecretOrDamaged);
    let ours = found.opened_by(&secret(), memory).unwrap();
    // The notes and the setting that names the backup folder.
    assert!(ours.tell(0).contains("3 筆內容"), "{}", ours.tell(0));
    assert_eq!([contents_of(&own), contents_of(&their_folder)], before);
    // Earlier ones are looked for among one's own alone.
    let earlier = ours.earlier().unwrap();
    assert!(earlier.tell(0).contains("2 筆內容"), "{}", earlier.tell(0));
    assert_eq!(earlier.earlier().unwrap_err().kind, ErrorKind::NotFound);

    let nobody = Secret::Password(Zeroizing::new("誰都不是這個密碼 一二三四".into()));
    let none = found.opened_by(&nobody, memory).unwrap_err();
    assert_eq!(none.kind, ErrorKind::WrongSecretOrDamaged);
    assert!(explain_restore(none.kind).starts_with("這份備份不是用這個密碼建立的。"));
    new.restore(&ours, &secret()).unwrap();
}

#[test]
fn lists_that_cannot_be_read_and_damage_are_told_of() {
    let root = folder("backup-unread");
    let backups = root.join("backups");
    let (place, mut desk, _) = begun(&root.join("notes"));
    write(&mut desk, Home::Mine, "我的", "一\n");
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    assert_eq!(desk.tell_backup(), None);
    let vault = other_folder(&backups, &[]);
    let junk = vault.join("20000101-0000000000000001.fnl");
    std::fs::write(&junk, "x").unwrap();
    make(&mut desk);
    assert_eq!(desk.tell_backup(), Some("有備份讀不出來"));
    let said = desk.backup_page(&place).said;
    let words = "有 1 份備份清單讀不出來，所以舊備份都先留著，沒有清理。";
    assert!(said.contains(&(words.into(), true)), "{said:?}");

    // Damage in the pool is worse than that.
    let pool = files(&vault.join("pool"));
    let mut bytes = std::fs::read(&pool[0]).unwrap();
    bytes[0] ^= 1;
    std::fs::write(&pool[0], bytes).unwrap();
    make(&mut desk);
    assert_eq!(desk.tell_backup(), Some("備份的磁碟可能有問題"));

    // And a problem of the notes themselves worse still.
    let lost = root.join("notes/data/vault/live/00000000000000000000000000000000.fns");
    std::fs::write(&lost, vec![7; 10_000]).unwrap();
    make(&mut desk);
    assert_eq!(desk.tell_backup(), Some("筆記庫的檔案有問題"));
}

#[test]
fn a_note_of_each_side_with_one_id_is_compared_with_its_own() {
    let root = folder("backup-same-id");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.found(&place).unwrap();
    let id = write(&mut desk, Home::Mine, "兩邊都有", "舊的\n");
    desk.back_up_to(&place, &root.join("backups")).unwrap();
    make(&mut desk);
    desk.open(id).unwrap();
    type_in(&mut desk, "兩邊都有", "新的\n");
    let then = days(&desk, &place)[0];
    let mut pasts = look(&mut desk, then);
    let mut past = pasts.rows.pop().unwrap();
    // A backup row cannot be redirected by changing the home it displays.
    past.home = Home::Team;
    desk.abandon();
    let refused = Err(SaveError::Store(ErrorKind::NotFound.into()));
    assert_eq!(desk.bring_back(&past), refused);
    drop(desk);

    // Set up the collision directly in the test vault.
    let mut opened = place.unlock(&secret()).unwrap();
    let team = opened.team.as_mut().unwrap();
    team.start_writing(false, &SystemClock).unwrap();
    let old = Change::Put(id, Object::Note(Box::new(past.note)));
    team.save(vec![old], &SystemClock, &mut SystemRng).unwrap();
    drop(opened);
    let mut desk = unlock(&place);
    make(&mut desk);
    let now = days(&desk, &place)[0];
    let differ = look(&mut desk, now).rows;
    assert!(differ.is_empty(), "{}", differ.len());
    drop(desk);

    // Only the personal note remains. It is not the team note's current version.
    let mut opened = place.unlock(&secret()).unwrap();
    let team = opened.team.as_mut().unwrap();
    team.start_writing(false, &SystemClock).unwrap();
    team.save(vec![Change::Delete(id)], &SystemClock, &mut SystemRng)
        .unwrap();
    drop(opened);
    let mut desk = started(&place);
    let rows = look(&mut desk, now).rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].home, Home::Team);
    assert!(desk.tell_past(&rows[0]).1.starts_with("現在沒有這則"));
    assert!(desk.tell_change(&rows[0]).is_empty());
}

/// The one list in a folder of backups.
fn only_list(folder: &Path) -> PathBuf {
    let is_list = |path: &PathBuf| path.extension().is_some_and(|ext| ext == "fnl");
    let mut lists = files(folder).into_iter().filter(is_list);
    let list = lists.next().unwrap();
    assert!(lists.next().is_none());
    list
}

/// Puts a copy of a list that does not verify under the newest of names.
fn spoil_newest(list: &Path) {
    let mut bytes = std::fs::read(list).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    let newest = list.with_file_name("29991231-00ffffffffffffff.fnl");
    std::fs::write(newest, bytes).unwrap();
}

#[test]
fn an_earlier_list_of_ones_own_is_found_behind_a_bad_one_and_anothers() {
    const OTHER: &str = "另一個人的主密碼 一二三四";
    let root = folder("backup-planted");
    let backups = root.join("backups");
    let (place, mut mine, _) = begun(&root.join("mine"));
    write(&mut mine, Home::Mine, "我的", "一\n");
    mine.back_up_to(&place, &backups).unwrap();
    make(&mut mine);
    let own = other_folder(&backups, &[]);
    let good = only_list(&own);
    spoil_newest(&good);
    let theirs = Place::new(&root.join("theirs"), 256 << 20);
    let (made, _) = theirs.create(OTHER).unwrap();
    let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    desk.back_up_to(&theirs, &backups).unwrap();
    make(&mut desk);
    let newest = only_list(&other_folder(&backups, std::slice::from_ref(&own)));
    let renamed = newest.with_file_name("29991231-0fffffffffffffff.fnl");
    std::fs::rename(&newest, renamed).unwrap();

    let found = Found::look(&backups).unwrap();
    let new = Place::new(&root.join("new"), 256 << 20);
    let refused = new.restore(&found, &secret()).unwrap_err();
    assert_eq!(refused.kind, ErrorKind::WrongSecretOrDamaged);
    let ours = new.another(&found, &secret()).unwrap();
    assert!(found.tell_switched(&ours).starts_with("這裡有不只一個人"));
    new.restore(&ours, &secret()).unwrap();
    // It holds the folder of that vault only.
    assert_eq!(ours.earlier().unwrap_err().kind, ErrorKind::NotFound);
}

#[test]
fn an_earlier_list_is_found_when_the_only_persons_newest_is_bad() {
    let root = folder("backup-own-bad");
    let backups = root.join("backups");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    spoil_newest(&only_list(&backups));
    let found = Found::look(&backups).unwrap();
    let ours = found.opened_by(&secret(), 256 << 20).unwrap();
    assert!(found.tell_switched(&ours).starts_with("最新的一份不能用"));
    drop(desk);
    place.restore(&ours, &secret()).unwrap();
}

#[test]
fn a_backup_that_the_secret_opens_is_damaged_and_no_other_is_looked_for() {
    let root = folder("backup-opens");
    let backups = root.join("backups");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    std::thread::sleep(Duration::from_millis(5));
    // The list of an earlier day, which would be found otherwise.
    let list = only_list(&backups);
    std::fs::copy(&list, list.with_file_name("20000101-0000000000000001.fnl")).unwrap();
    let found = Found::look(&backups).unwrap();
    let refused = place.another(&found, &secret()).unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Damaged);
}

#[test]
fn a_folder_in_the_place_of_the_mark_is_no_mark() {
    let root = folder("backup-mark-folder");
    let backups = root.join("backups");
    let (mut place, mut desk, _) = begun(&root.join("notes"));
    let id = write(&mut desk, Home::Mine, "我的", "一\n");
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    drop(desk);
    let marks = ["whole", "restored"].map(|name| root.join("notes/restoring").join(name));
    for mark in &marks {
        std::fs::create_dir_all(mark).unwrap();
    }
    assert!(!place.settle().unwrap() && !place.unfinished());
    assert!(marks.iter().all(|mark| mark.is_dir()));
    place
        .restore(&Found::look(&backups).unwrap(), &secret())
        .unwrap();
    assert_eq!(text(&unlock(&place), id), Some("一\n"));
}

#[test]
fn a_restore_first_ends_the_one_that_stopped_half_way() {
    let root = folder("backup-twice");
    let backups = root.join("backups");
    let here = root.join("notes");
    let (_, mut desk) = begun_in(&here);
    write(&mut desk, Home::Mine, "原來的", "一\n");
    drop(desk);
    let (_, mut desk) = begun_in(&here.join("restoring"));
    let first = write(&mut desk, Home::Mine, "第一次還原的", "二\n");
    drop(desk);
    let (other, mut desk, _) = begun(&root.join("other"));
    let second = write(&mut desk, Home::Mine, "第二次還原的", "三\n");
    desk.back_up_to(&other, &backups).unwrap();
    make(&mut desk);
    drop(desk);
    // Stopped after what was here had been moved aside, by an older version.
    std::fs::write(here.join("restoring/whole"), "before-restore-1").unwrap();
    std::fs::create_dir_all(here.join("before-restore-1")).unwrap();
    for part in ["vault", "anchors"] {
        std::fs::rename(here.join(part), here.join("before-restore-1").join(part)).unwrap();
    }
    let place = Place::new(&here, 256 << 20);
    assert!(place.unfinished());

    let found = Found::look(&backups).unwrap();
    let restored = place.restore(&found, &secret()).unwrap();
    assert!(!place.unfinished());
    let aside = Place::of(&restored.old.unwrap(), 256 << 20);
    assert_eq!(text(&unlock(&aside), first), Some("二\n"));
    assert_eq!(text(&unlock(&place), second), Some("三\n"));
    // Both are still to be told of.
    let told = place.told().unwrap();
    assert!(told.contains("請保留整個 before-restore-1"), "{told}");
}

#[test]
fn a_place_that_cannot_lock_is_told_of() {
    let root = folder("backup-no-lock");
    let backups = root.join("backups");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    let told = |desk: &Notes| {
        let said = desk.backup_page(&place).said;
        said.contains(&("這個位置不能鎖定檔案，所以舊備份沒有清理。".into(), false))
    };
    assert!(!told(&desk));
    // A folder in the place of the lock file cannot be locked.
    let lock = other_folder(&backups, &[]).join("backup.lock");
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();
    make(&mut desk);
    assert!(told(&desk));
    assert_eq!(desk.tell_backup(), None);
}

#[test]
fn the_folder_of_the_one_shown_is_looked_in_first() {
    let root = folder("backup-here-first");
    let backups = root.join("backups");
    // Two vaults with one password.
    let (place, mut desk, _) = begun(&root.join("one"));
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    let one = other_folder(&backups, &[]);
    let good = only_list(&one);
    spoil_newest(&good);
    let (place, mut desk, _) = begun(&root.join("two"));
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    let two = only_list(&other_folder(&backups, std::slice::from_ref(&one)));
    let newest = two.with_file_name("29991231-0fffffffffffffff.fnl");
    std::fs::rename(&two, newest).unwrap();

    // The user went back to the bad one of the first vault.
    let shown = Found::look(&backups).unwrap().earlier().unwrap();
    let ours = shown.opened_by(&secret(), 256 << 20).unwrap();
    assert!(shown.tell_switched(&ours).starts_with("最新的一份不能用"));
}

#[test]
fn a_backup_without_the_team_space_keeps_old_ones() {
    let root = folder("backup-shut-space");
    let backups = root.join("backups");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.found(&place).unwrap();
    let mine = write(&mut desk, Home::Mine, "自己的", "一\n");
    let team = write(&mut desk, Home::Team, "團隊的", "一\n");
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    assert_eq!((desk.tell_backup(), days(&desk, &place).len()), (None, 1));
    let first = days(&desk, &place)[0];
    desk.open(team).unwrap();
    type_in(&mut desk, "團隊的", "二\n");
    let stale = look(&mut desk, first).rows.pop().unwrap();
    assert_eq!(stale.id, team);
    desk.open(mine).unwrap();
    type_in(&mut desk, "自己的", "二\n");
    drop(desk);

    std::fs::rename(root.join("notes/data/spaces"), root.join("notes/away")).unwrap();
    let opened = place.unlock(&secret()).unwrap();
    assert!(opened.trouble.is_some());
    let mut desk = Desk::new(opened, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    make(&mut desk);
    assert_eq!(desk.tell_backup(), Some("備份缺團隊空間"));
    let said = desk.backup_page(&place).said;
    let words = "這次備份沒有包含團隊空間，舊備份都保留著。";
    assert!(said.contains(&(words.into(), true)), "{said:?}");
    // The day has its backup, and the earlier one is still there.
    assert_eq!(desk.backup_at(Instant::now()), None);
    assert_eq!(days(&desk, &place).len(), 2);
    drop(desk);

    // Restore the incomplete backup elsewhere and replace the missing team.
    let target = Place::new(&root.join("new"), 256 << 20);
    let last = Found::look(&backups).unwrap();
    assert_eq!(target.restore(&last, &secret()).unwrap().missing.len(), 1);
    let mut desk = started(&target);
    desk.found(&target).unwrap();
    let other = write(&mut desk, Home::Team, "新團隊", "三\n");
    desk.abandon();

    // The old team is neither offered nor writable, even via an old selection.
    let then = look(&mut desk, first);
    assert!(then.whole);
    assert_eq!(then.rows.len(), 1);
    assert_eq!(then.rows[0].id, mine);
    let refused = Err(SaveError::Store(ErrorKind::NotFound.into()));
    assert_eq!(desk.bring_back(&stale), refused);
    assert_eq!(text(&desk, team), None);
    assert_eq!(text(&desk, other), Some("三\n"));
    desk.bring_back(&then.rows[0]).unwrap();
    assert_eq!(text(&desk, mine), Some("一\n"));
}

/// Unlocked anew, and the backup of the day is asked for as the window does.
fn started(place: &Place) -> Notes {
    let mut desk = Desk::new(place.unlock(&secret()).unwrap(), SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    let report = desk.back_up(false).unwrap().run();
    assert!(desk.backed_up(report).is_none());
    desk
}

fn lacks_the_space(desk: &Notes, place: &Place) -> bool {
    let words = "這次備份沒有包含團隊空間，舊備份都保留著。";
    let said = desk.backup_page(place).said;
    let told = said.contains(&(words.into(), true));
    assert_eq!(told, desk.tell_backup() == Some("備份缺團隊空間"));
    told
}

#[test]
fn a_backup_of_the_day_without_the_space_is_made_up_once_it_opens() {
    let root = folder("backup-made-up");
    let backups = root.join("backups");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.found(&place).unwrap();
    desk.back_up_to(&place, &backups).unwrap();
    drop(desk);
    let (spaces, away) = (root.join("notes/data/spaces"), root.join("notes/away"));
    std::fs::rename(&spaces, &away).unwrap();
    let desk = started(&place);
    assert!(lacks_the_space(&desk, &place));
    assert_eq!(days(&desk, &place).len(), 1);
    assert_eq!(desk.backup_at(Instant::now()), None);
    drop(desk);

    // Still shut: it is not made again, and is told of as before.
    let mut desk = started(&place);
    assert!(lacks_the_space(&desk, &place));
    assert_eq!(days(&desk, &place).len(), 1);
    assert_eq!(desk.backup_at(Instant::now()), None);
    // The user may want one nevertheless.
    make(&mut desk);
    assert_eq!(days(&desk, &place).len(), 2);
    assert_eq!(desk.backup_at(Instant::now()), None);
    let before = days(&desk, &place)[0];
    drop(desk);

    std::fs::rename(&away, &spaces).unwrap();
    let desk = started(&place);
    // The new one is whole, so those of the day before it are cleared.
    assert!(days(&desk, &place)[0] > before);
    assert_eq!(days(&desk, &place).len(), 1);
    assert!(!lacks_the_space(&desk, &place));
    assert_eq!(desk.tell_backup(), None);
    assert_eq!(desk.backup_at(Instant::now()), None);
}

#[test]
fn a_space_that_opens_after_the_backup_of_the_day_is_taken_into_one() {
    let root = folder("backup-space-later");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.back_up_to(&place, &root.join("backups")).unwrap();
    make(&mut desk);
    assert_eq!(desk.backup_at(Instant::now()), None);
    let before = days(&desk, &place)[0];
    std::thread::sleep(Duration::from_millis(5));
    desk.found(&place).unwrap();
    assert!(desk.backup_at(Instant::now()).is_some());
    let report = desk.back_up(false).unwrap().run();
    assert!(desk.backed_up(report).is_none());
    assert!(days(&desk, &place)[0] > before);
    assert_eq!(desk.tell_backup(), None);
    assert_eq!(desk.backup_at(Instant::now()), None);
}

/// In hand, and yet its files cannot be read.
#[test]
fn a_space_that_a_backup_cannot_read_is_not_tried_over_and_over() {
    let root = folder("backup-space-unread");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.found(&place).unwrap();
    desk.back_up_to(&place, &root.join("backups")).unwrap();
    let spaces = std::fs::read_dir(root.join("notes/data/spaces")).unwrap();
    let space = spaces.map(|entry| entry.unwrap().path()).next().unwrap();
    // A file where the folder of its records was.
    let live = space.join("live");
    std::fs::remove_dir_all(&live).unwrap();
    std::fs::write(&live, "x").unwrap();
    let report = desk.back_up(false).unwrap().run();
    assert!(desk.backed_up(report).is_none());
    assert!(lacks_the_space(&desk, &place));
    assert_eq!(desk.backup_at(Instant::now()), None);
}

/// Trips to the shared folder until there is nothing more to do at once.
fn sync(desk: &mut Notes, place: &Place) {
    let move_new = |from: &Path, to: &Path| {
        std::fs::hard_link(from, to)?;
        std::fs::remove_file(from)
    };
    while let Some(task) = desk.trip().unwrap() {
        if !desk.arrive(place, task.run(move_new)).unwrap().again {
            break;
        }
    }
}

#[test]
fn a_space_of_before_that_is_not_here_is_not_said_to_be() {
    let root = folder("backup-old-gone");
    let share = root.join("share");
    std::fs::create_dir_all(&share).unwrap();
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.found(&place).unwrap();
    desk.add_person("王主任").unwrap();
    desk.share(share.to_str().unwrap()).unwrap();
    sync(&mut desk, &place);
    let spaces = root.join("notes/data/spaces");
    let old = std::fs::read_dir(&spaces).unwrap().next();
    let old = old.unwrap().unwrap().path();
    desk.plan(false).unwrap();
    desk.rebuild(&place).unwrap();
    // As after a restore that did not bring it.
    std::fs::remove_dir_all(&old).unwrap();
    for _ in 0..3 {
        sync(&mut desk, &place);
    }
    let troubles = desk.troubles();
    let told = |words: &str| troubles.iter().any(|t| t.contains(words));
    assert!(told("before-restore-"), "{troubles:?}");
    assert!(!told("仍留在這台電腦"), "{troubles:?}");
    assert!(desk.keeps_aside());
    // Until the user has seen it, also after unlocking again.
    drop(desk);
    let mut desk = unlock(&place);
    let troubles = desk.troubles();
    let told = |words: &str| troubles.iter().any(|t| t.contains(words));
    assert!(told("不在這台電腦的筆記資料夾裡"), "{troubles:?}");
    assert!(!told("仍留在這台電腦"), "{troubles:?}");
    let row = desk
        .share_page()
        .rows
        .into_iter()
        .find(|row| row.of == Of::Aside);
    assert!(row.unwrap().detail.contains("before-restore-"));
    desk.put_away().unwrap();
    drop(desk);
    let desk = unlock(&place);
    assert!(!desk.keeps_aside());
    let troubles = desk.troubles();
    assert!(
        !troubles.iter().any(|t| t.contains("before-restore-")),
        "{troubles:?}"
    );
}

#[test]
fn a_backup_tells_of_a_file_that_is_gone_or_damaged() {
    let root = folder("backup-damaged-file");
    let backups = root.join("backups");
    let (place, mut desk, _) = begun(&root.join("notes"));
    write(&mut desk, Home::Mine, "有附件", "一\n");
    let bytes = Zeroizing::new("附件".as_bytes().to_vec());
    desk.attach(&[("a.txt".into(), bytes)]).unwrap();
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    assert_eq!((desk.tell_backup(), days(&desk, &place).len()), (None, 1));

    let mut held = files(&root.join("notes/data/vault/att"));
    let file = held.pop().unwrap();
    let whole = std::fs::read(&file).unwrap();
    let mut damaged = whole.clone();
    *damaged.last_mut().unwrap() ^= 1;
    for bytes in [Some(damaged), None] {
        match bytes {
            Some(bytes) => std::fs::write(&file, bytes).unwrap(),
            None => std::fs::remove_file(&file).unwrap(),
        }
        let before = days(&desk, &place).len();
        make(&mut desk);
        assert_eq!(desk.tell_backup(), Some("有檔案讀不到或損壞"));
        assert_eq!(days(&desk, &place).len(), before + 1);
        let said = desk.backup_page(&place).said;
        let words = "有 1 個檔案讀不到或已損壞，舊備份都保留著。";
        assert!(said.contains(&(words.into(), true)), "{said:?}");
    }

    std::fs::write(&file, whole).unwrap();
    make(&mut desk);
    assert_eq!((desk.tell_backup(), days(&desk, &place).len()), (None, 1));
}

#[test]
fn an_attachment_that_the_backup_lists_and_cannot_give_is_counted() {
    let root = folder("backup-lost-file");
    let backups = root.join("backups");
    let (place, mut desk, _) = begun(&root.join("notes"));
    let id = write(&mut desk, Home::Mine, "有附件", "原來的內容\n");
    let bytes = Zeroizing::new("附件".as_bytes().to_vec());
    desk.attach(&[("a.txt".into(), bytes)]).unwrap();
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    let then = days(&desk, &place)[0];
    desk.open(id).unwrap();
    type_in(&mut desk, "有附件", "弄壞了\n");

    let held = files(&root.join("notes/data/vault/att")).pop().unwrap();
    let whole = std::fs::read(&held).unwrap();
    let pool = files(&backups).into_iter();
    let kept: Vec<PathBuf> = pool
        .filter(|path| std::fs::read(path).unwrap() == whole)
        .collect();
    assert_eq!(kept.len(), 1);
    std::fs::remove_file(&held).unwrap();
    std::fs::remove_file(&kept[0]).unwrap();

    let past = look(&mut desk, then).rows.pop().unwrap();
    assert_eq!(desk.bring_back(&past).unwrap(), 1);
    assert!(text(&desk, id).unwrap().starts_with("原來的內容"));
}

/// A clock that is set by hand.
struct At(Rc<Cell<u64>>);

impl Clock for At {
    fn now_ms(&self) -> u64 {
        self.0.get()
    }
}

#[test]
fn a_backup_that_ends_after_midnight_counts_for_the_day_it_began() {
    let root = folder("backup-midnight");
    let place = Place::new(&root.join("notes"), 256 << 20);
    let (made, _) = place.create(PASSWORD).unwrap();
    // A minute before the end of a day, in the zone of the desk.
    let day = 24 * 60 * 60 * 1000;
    let now = SystemClock.now_ms() / day * day + day - 60_000;
    let time = Rc::new(Cell::new(now));
    let mut desk = Desk::new(made, At(time.clone()), SystemRng, 0);
    desk.start_writing(false).unwrap();
    desk.back_up_to(&place, &root.join("backups")).unwrap();
    let report = desk.back_up(false).unwrap().run();
    time.set(now + 120_000);
    desk.backed_up(report);
    assert_eq!(desk.tell_backup(), None);
    common::assert_made(&desk, &place);
    assert!(desk.backup_at(Instant::now()).is_some());
}

#[test]
fn a_backup_that_stands_in_for_a_newer_one_is_told_as_such() {
    let root = folder("backup-stand-in");
    let backups = root.join("backups");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    let found = Found::look(&backups).unwrap();
    assert!(found.tell(0).starts_with("這份備份是"));
    let list = only_list(&backups);
    let newest = list.with_file_name("29991231-00ffffffffffffff.fnl");
    std::fs::write(newest, "x").unwrap();
    let found = Found::look(&backups).unwrap();
    let words = "較新的備份讀不出來，改用較早的一份。這份備份是";
    assert!(found.tell(0).starts_with(words), "{}", found.tell(0));
}

#[test]
fn spaces_left_without_a_vault_are_told_of_when_moved_aside() {
    let root = folder("backup-left-spaces");
    let backups = root.join("backups");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    drop(desk);
    let left = root.join("new/data/spaces/left");
    std::fs::create_dir_all(&left).unwrap();
    std::fs::write(left.join("file"), "x").unwrap();
    let new = Place::new(&root.join("new"), 256 << 20);
    let found = Found::look(&backups).unwrap();
    let restored = new.restore(&found, &secret()).unwrap();
    let old = restored.old.unwrap();
    assert!(old.join("spaces/left/file").is_file());
}

/// A computer whose team space has a note, and whose only backup is without the space.
/// The space is back where it was. Gives the invitation of a colleague too.
fn backed_up_without_its_space(root: &Path) -> (Place, Id, String) {
    let share = root.join("share");
    std::fs::create_dir_all(&share).unwrap();
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.found(&place).unwrap();
    desk.add_person("王主任").unwrap();
    desk.share(share.to_str().unwrap()).unwrap();
    let handed = desk.invite("李美玲", false).unwrap().to_string();
    let note = write(&mut desk, Home::Team, "團隊的", "備份前\n");
    drop(desk);

    let (spaces, away) = (root.join("notes/data/spaces"), root.join("notes/away"));
    std::fs::rename(&spaces, &away).unwrap();
    let mut desk = Desk::new(place.unlock(&secret()).unwrap(), SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    desk.back_up_to(&place, &root.join("backups")).unwrap();
    make(&mut desk);
    assert_eq!(desk.tell_backup(), Some("備份缺團隊空間"));
    drop(desk);
    std::fs::rename(&away, &spaces).unwrap();

    let mut desk = unlock(&place);
    desk.open(note).unwrap();
    type_in(&mut desk, "團隊的", "備份後\n");
    (place, note, handed)
}

#[test]
fn a_space_that_the_backup_lacks_is_taken_from_what_was_here() {
    let root = folder("backup-carried");
    let (place, note, _) = backed_up_without_its_space(&root);
    let found = Found::look(&root.join("backups")).unwrap();
    let restored = place.restore(&found, &secret()).unwrap();
    assert_eq!(restored.missing, []);
    assert!(restored.words().1.is_none());
    let desk = unlock(&place);
    assert_eq!(desk.warning(), None);
    assert_eq!(text(&desk, note), Some("備份後\n"));
    drop(desk);
    // What was moved aside is whole still.
    let aside = Place::of(&restored.old.unwrap(), 256 << 20);
    assert_eq!(text(&unlock(&aside), note), Some("備份後\n"));
}

#[test]
fn a_space_that_cannot_be_brought_back_is_told_of_and_can_be_left() {
    let root = folder("backup-gone-space");
    let (_, _, handed) = backed_up_without_its_space(&root);
    let found = Found::look(&root.join("backups")).unwrap();
    for way in ["ask", "found"] {
        let place = Place::new(&root.join(way), 256 << 20);
        let restored = place.restore(&found, &secret()).unwrap();
        assert_eq!(restored.missing.len(), 1);
        assert_eq!(restored.missing[0], None);
        let words = restored.words().1.unwrap();
        assert!(words.contains("備份裡沒有一個團隊空間"), "{words}");
        // The shared folder is not in what is kept unencrypted, only on the screen.
        let share = root.join("share");
        let share = share.to_str().unwrap();
        assert!(!words.contains(share), "{words}");
        assert_eq!(place.told(), Some(words));
        let kept = std::fs::read(root.join(way).join("data/restored")).unwrap();
        let kept = String::from_utf8(kept).unwrap();
        assert!(kept.contains("missing"), "{kept}");
        for private in [share, "share", "王主任", "團隊的", PASSWORD] {
            assert!(!kept.contains(private), "{private}: {kept}");
        }

        let opened = place.unlock(&secret()).unwrap();
        let trouble = opened.trouble.clone().unwrap();
        assert!(trouble.contains("重新加入"), "{trouble}");
        let which = format!("（共用資料夾：{share}）");
        assert!(trouble.contains(&which), "{trouble}");
        let mut desk = Desk::new(opened, SystemClock, SystemRng, 0);
        desk.start_writing(false).unwrap();
        assert_eq!(desk.standing(), Standing::None);
        assert!(!desk.vaults().shut());
        match way {
            "ask" => {
                desk.ask_in(&place, &handed).unwrap();
                assert_eq!(desk.standing(), Standing::Waits(None));
            }
            _ => {
                desk.found(&place).unwrap();
                assert_eq!(desk.standing(), Standing::Alone);
            }
        }
        drop(desk);
        // The old one is not asked for again.
        let opened = place.unlock(&secret()).unwrap();
        assert_eq!(opened.trouble, None);
    }
}

#[cfg(unix)]
#[test]
fn a_space_that_cannot_be_copied_does_not_stop_the_restore() {
    let root = folder("backup-uncopied");
    let (place, _, _) = backed_up_without_its_space(&root);
    let spaces = std::fs::read_dir(root.join("notes/data/spaces")).unwrap();
    let space = spaces.map(|entry| entry.unwrap().path()).next().unwrap();
    // Neither a file nor a folder.
    std::os::unix::fs::symlink(root.join("none"), space.join("link")).unwrap();
    let found = Found::look(&root.join("backups")).unwrap();
    let restored = place.restore(&found, &secret()).unwrap();
    let name = space.file_name().unwrap();
    let old = restored.old.as_ref().unwrap();
    assert!(old.join("spaces").join(name).join("vault.hdr").exists());
    assert_eq!(restored.missing[0].as_deref(), name.to_str());
    let words = restored.words().1.unwrap();
    assert!(words.contains(&format!("spaces\\{}", name.to_str().unwrap())));
    let left = std::fs::read_dir(root.join("notes/data/spaces").join(name)).unwrap();
    assert_eq!(left.count(), 1);
}

#[test]
fn a_backup_tells_of_attachments_that_cannot_be_checked() {
    let root = folder("backup-unchecked");
    let (place, mut desk, _) = begun(&root.join("notes"));
    desk.found(&place).unwrap();
    desk.back_up_to(&place, &root.join("backups")).unwrap();
    // One with a key of its own, of which nothing is known.
    let spaces = std::fs::read_dir(root.join("notes/data/spaces")).unwrap();
    let space = spaces.map(|entry| entry.unwrap().path()).next().unwrap();
    let (id, key) = ([4; 16], [5; 32]);
    let shared = Sealed {
        space: &[3; 16],
        id: &id,
        key: &key,
    };
    let file = shared.seal(b"theirs", &mut SystemRng).unwrap();
    let layout = Layout::new(&space, &root.join("notes/data/anchors"), &[0; 16]);
    attachment::put(&mut RealDisk, &layout, &id, &file).unwrap();
    make(&mut desk);
    // Such a file may stay for good, so it is no warning.
    assert_eq!(desk.tell_backup(), None);
    let said = desk.backup_page(&place).said;
    let told = |(words, bad): &(String, bool)| !*bad && words.starts_with("有 1 個附件沒有金鑰");
    assert!(said.iter().any(told), "{said:?}");
}

#[test]
fn an_attachment_that_was_damaged_when_backed_up_is_counted() {
    let root = folder("backup-damaged-attachment");
    let backups = root.join("backups");
    let (place, mut desk, _) = begun(&root.join("notes"));
    let id = write(&mut desk, Home::Mine, "有附件", "原來的內容\n");
    let bytes = Zeroizing::new("附件".as_bytes().to_vec());
    desk.attach(&[("a.txt".into(), bytes)]).unwrap();
    let held = files(&root.join("notes/data/vault/att")).pop().unwrap();
    let mut spoiled = std::fs::read(&held).unwrap();
    *spoiled.last_mut().unwrap() ^= 1;
    std::fs::write(&held, spoiled).unwrap();
    desk.back_up_to(&place, &backups).unwrap();
    make(&mut desk);
    let then = days(&desk, &place)[0];
    desk.open(id).unwrap();
    type_in(&mut desk, "有附件", "弄壞了\n");
    std::fs::remove_file(&held).unwrap();

    let past = look(&mut desk, then).rows.pop().unwrap();
    assert_eq!(desk.bring_back(&past).unwrap(), 1);
    assert!(text(&desk, id).unwrap().starts_with("原來的內容"));
    assert!(!held.exists());
}
