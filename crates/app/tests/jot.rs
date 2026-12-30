//! What is jotted down while the notes are locked.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use fastnotes_app::desk::Desk;
use fastnotes_app::jot::{Carried, Collected};
use fastnotes_app::place::{Notes, Place, Secret};
use fastnotes_note::Origin;
use fastnotes_vault::env::{SystemClock, SystemRng};
use fastnotes_vault::real_disk::RealDisk;
use zeroize::Zeroizing;

const PASSWORD: &str = "夠長的主密碼 一二三四五六";
const TAIPEI: i64 = 8 * 60 * 60 * 1000;
/// 2026-01-01 00:00 UTC.
const NEW_YEAR: u64 = 1_767_225_600_000;

fn desk(notes: Notes) -> Desk<RealDisk, SystemClock, SystemRng> {
    let mut desk = Desk::new(notes, SystemClock, SystemRng, TAIPEI);
    desk.start_writing(false).unwrap();
    desk
}

fn taken(taken: usize) -> Collected {
    Collected {
        taken,
        ..Collected::default()
    }
}

#[test]
fn it_becomes_a_note_once() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("jot");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let place = Place::new(&root, 256 << 20);
    assert!(place.inbox(None).is_none());
    let (made, _) = place.create(PASSWORD).unwrap();
    let mut open = desk(made);
    assert_eq!(open.collect_jots().unwrap(), taken(0));
    let warm = place.inbox(Some(open.library().header())).unwrap();
    drop(open);

    let cold = place.inbox(None).unwrap();
    let text = "- [ ] 打給 [[甲]] due:2026-02-30\n#標籤";
    let put = |inbox: &fastnotes_vault::inbox::Inbox, text, time| {
        inbox.put(&mut RealDisk, text, time, &mut SystemRng)
    };
    put(&cold, text, NEW_YEAR).unwrap();
    put(&warm, "未來", u64::MAX).unwrap();
    let folder = root.join("data").join("vault").join("inbox");
    let files = || -> Vec<_> {
        let files = std::fs::read_dir(&folder).unwrap().flatten();
        files.map(|file| file.path()).collect()
    };
    let copies: Vec<_> = files()
        .into_iter()
        .map(|path| (path.clone(), std::fs::read(path).unwrap()))
        .collect();
    assert_eq!(copies.len(), 2);
    let again = || {
        for (path, bytes) in &copies {
            std::fs::write(path, bytes).unwrap();
        }
    };

    let unlock = || {
        let secret = Secret::Password(Zeroizing::new(PASSWORD.into()));
        desk(place.unlock(&secret).unwrap())
    };
    let mut open = unlock();
    assert_eq!(open.collect_jots().unwrap(), taken(2));
    assert!(files().is_empty());
    let notes: Vec<_> = (0..2).map(|at| open.at(at).unwrap()).collect();
    let find = |title: &str| {
        let mut notes = notes
            .iter()
            .map(|id| (*id, open.vaults().note(*id).unwrap()));
        notes
            .find(|(_, note)| note.title.starts_with(title))
            .unwrap()
    };
    let (id, note) = find("鎖定時收到　2026/1/1 08:00");
    assert_eq!(note.origin, Origin::Locked);
    assert_eq!(note.created_ms, NEW_YEAR);
    // It is the text and no task, link or tag.
    let read = fastnotes_core::syntax::Document::parse(note.text.clone()).unwrap();
    assert_eq!(read.visible_text().text, text);
    assert!(open
        .library()
        .work()
        .notes()
        .all(|note| note.tasks.is_empty()));

    // The same files once more, also after the note was deleted.
    again();
    assert_eq!(open.collect_jots().unwrap(), taken(0));
    assert!(files().is_empty());
    open.delete(id).unwrap();
    again();
    drop(open);
    let mut open = unlock();
    assert_eq!(open.collect_jots().unwrap(), taken(0));

    // Removed for good, its file goes first.
    again();
    let gone = open.deleted().unwrap();
    open.wipe(&gone.rows[0]).unwrap();
    assert_eq!(files().len(), 1);
    assert_eq!(open.collect_jots().unwrap(), taken(0));
}

#[test]
fn what_could_not_be_taken_is_counted() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("jot-counted");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let place = Place::new(&root, 256 << 20);
    let (made, _) = place.create(PASSWORD).unwrap();
    let mut open = desk(made);
    let folder = root.join("data").join("vault").join("inbox");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("00.fni"), "no jotting").unwrap();
    // A file where the folder for such would be.
    std::fs::write(folder.join("bad"), "in the way").unwrap();
    let counted = |left, aside| Collected {
        taken: 0,
        left,
        aside,
    };
    assert_eq!(open.collect_jots().unwrap(), counted(1, 0));
    // What was not taken is where it was.
    assert_eq!(std::fs::read(folder.join("00.fni")).unwrap(), b"no jotting");
    std::fs::remove_file(folder.join("bad")).unwrap();
    assert_eq!(open.collect_jots().unwrap(), counted(0, 1));
    let aside = folder.join("bad").join("00.fni");
    assert_eq!(std::fs::read(aside).unwrap(), b"no jotting");
    assert!(!folder.join("00.fni").exists());
    assert_eq!(open.collect_jots().unwrap(), taken(0));
}

#[test]
fn it_is_told_what_came_of_it() {
    let told = |taken, left, aside| {
        let collected = Collected { taken, left, aside };
        (collected.words(), collected.trouble())
    };
    let taken = Some("鎖定時記下的 1 則已放進筆記".to_string());
    let left = "有 2 則還收不進來，檔案留著，下次解鎖會再試";
    let aside = "有 3 則解不開，移到筆記庫資料夾的 inbox\\bad";
    let trouble = |words: &str| Some(format!("鎖定時記下的{words}"));
    assert_eq!(told(0, 0, 0), (None, None));
    assert_eq!(told(1, 0, 0), (taken.clone(), None));
    assert_eq!(told(0, 2, 0), (None, trouble(left)));
    assert_eq!(told(0, 0, 3), (None, trouble(aside)));
    assert_eq!(told(1, 2, 3), (taken, trouble(&format!("{left}；{aside}"))));
}

/// The window keeps this while the notes are locked and unlocked.
#[test]
fn what_was_put_aside_is_counted_on() {
    let mut carried = Carried::default();
    let jots = |aside| Collected {
        aside,
        ..Collected::default()
    };
    for (now, all) in [(1, 1), (0, 1), (2, 3)] {
        let mut collected = jots(now);
        carried.count(&mut collected);
        assert_eq!(collected, jots(all));
    }
}
