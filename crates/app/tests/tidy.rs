//! Tidying on the disk, as it is done while nobody is there.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use common::{Hands, HOUR};

use fastnotes_app::desk::Desk;
use fastnotes_app::page::Of;
use fastnotes_app::place::{Place, Secret};
use fastnotes_app::vaults::Home;
use fastnotes_vault::env::{Clock, SystemClock, SystemRng};
use zeroize::Zeroizing;

const PASSWORD: &str = "夠長的主密碼 一二三四五六";

fn size(folder: &Path) -> u64 {
    let entries = std::fs::read_dir(folder).unwrap().map(Result::unwrap);
    let len = |path: PathBuf| match path.is_dir() {
        true => size(&path),
        false => path.metadata().unwrap().len(),
    };
    entries.map(|entry| len(entry.path())).sum()
}

#[test]
fn what_is_out_of_date_goes_and_the_notes_stay() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("tidy");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let place = Place::new(&root, 256 << 20);
    let (made, _) = place.create(PASSWORD).unwrap();
    let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    let id = desk.begin(Home::Mine).unwrap();
    let mut text = String::new();
    for turn in 0..8 {
        text = format!("{turn}{}", "x".repeat(600 << 10));
        let now = Instant::now();
        desk.touched(now);
        desk.save("長", &text, now).unwrap();
    }
    let before = size(&root);
    desk.tidy_up(&|| true).unwrap();
    assert_eq!(size(&root), before);
    // Not while something is not saved.
    desk.touched(Instant::now());
    desk.tidy_up(&|| false).unwrap();
    assert_eq!(size(&root), before);
    desk.save("長", &text, Instant::now()).unwrap();
    desk.tidy_up(&|| false).unwrap();
    drop(desk);

    let secret = Secret::Password(Zeroizing::new(PASSWORD.into()));
    let opened = place.unlock(&secret).unwrap();
    assert_eq!(opened.trouble, None);
    let mut desk = Desk::new(opened, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    assert!(size(&root) < before / 2);
    assert_eq!(desk.vaults().note(id).unwrap().text, text);

    // Removed for good, it is not brought back by taking back the deletion either.
    desk.delete(id).unwrap();
    let gone = desk.deleted().unwrap();
    assert_eq!(gone.rows.len(), 1);
    assert_eq!(desk.wipe(&gone.rows[0]).unwrap(), 0);
    assert_eq!(desk.undo().unwrap(), None);
    assert!(desk.deleted().unwrap().rows.is_empty());
    assert!(size(&root) < 100 << 10);
}

const DAY: u64 = 24 * HOUR;

/// Which of the files put aside so many days ago stay after tidying up, with a folder for
/// backups in which the last one was made `backed` days ago, if there is one.
fn stay(name: &str, backed: Option<u64>, ages: &[u64]) -> Vec<u64> {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("backups")).unwrap();
    let place = Place::new(&root.join("notes"), 256 << 20);
    let (made, _) = place.create(PASSWORD).unwrap();
    let now = SystemClock.now_ms();
    let hands = Hands(Rc::new(Cell::new(now)));
    let mut desk = Desk::new(made, hands.clone(), SystemRng, 0);
    desk.start_writing(false).unwrap();
    desk.back_up_to(&place, &root.join("backups")).unwrap();
    if let Some(days) = backed {
        hands.0.set(now - days * DAY);
        let report = desk.back_up(true).unwrap().run();
        assert!(desk.backed_up(report).is_none());
        // It was in fact made.
        let page = desk.backup_page(&place);
        assert!(!page.said.iter().any(|(_, bad)| *bad), "{:?}", page.said);
        assert!(page.rows.iter().any(|row| matches!(row.of, Of::Day(_))));
        hands.0.set(now);
    }
    let trash = root.join("notes/vault/att/trash");
    std::fs::create_dir_all(&trash).unwrap();
    let file = |days: u64| trash.join(format!("{:016x}-{days}.fna", now - days * DAY));
    for days in ages {
        std::fs::write(file(*days), b"x").unwrap();
    }
    desk.tidy_up(&|| false).unwrap();
    let left = ages.iter().copied().filter(|days| file(*days).exists());
    left.collect()
}

#[test]
fn files_put_aside_go_in_time_even_without_a_new_backup() {
    assert_eq!(stay("tidy-never", None, &[29, 31]), [29]);
    assert_eq!(stay("tidy-old", Some(60), &[29, 31]), [29]);
    // With a new one, a week is enough.
    assert_eq!(stay("tidy-new", Some(0), &[6, 8, 31]), [6]);
}
