//! A restore that finds only a file of the team space gone leaves one line in the log. A
//! program of its own: the log counts what comes from one place, so that the same line in
//! logged.rs would hide this one.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use fastnotes_app::backup::{self, explain_restore};
use fastnotes_app::desk::Desk;
use fastnotes_app::place::{Place, Secret};
use fastnotes_vault::env::{SystemClock, SystemRng};
use fastnotes_vault::ErrorKind;
use zeroize::Zeroizing;

const PASSWORD: &str = "夠長的主密碼 一二三四五六";

/// The copied files of the backups in a folder.
fn pool(folder: &Path) -> BTreeSet<PathBuf> {
    let mut files = BTreeSet::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(pool(&path));
        } else if path.extension().is_some_and(|e| e == "fnb") {
            files.insert(path);
        }
    }
    files
}

#[test]
fn a_file_of_the_team_space_that_is_gone_is_noted() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("logged-team");
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    assert!(fast_log::start(&root.join("FastNotes"), "1.2.3"));
    let log = root.join("FastNotes").join("Logs").join("errors.log");

    let kept = root.join("kept");
    std::fs::create_dir_all(&kept).unwrap();
    let place = Place::new(&root.join("with-team"), 256 << 20);
    let (made, _) = place.create(PASSWORD).unwrap();
    let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    desk.found(&place).unwrap();
    desk.back_up_to(&place, &kept).unwrap();
    let report = desk.back_up(true).unwrap().run();
    assert!(desk.backed_up(report).is_none());
    common::assert_made(&desk, &place);

    // The files that are new after nothing but the team space was changed are its own.
    let before = pool(&kept);
    desk.add_person("王主任").unwrap();
    let report = desk.back_up(true).unwrap().run();
    assert!(desk.backed_up(report).is_none());
    common::assert_made(&desk, &place);
    let new: Vec<PathBuf> = pool(&kept).difference(&before).cloned().collect();
    assert!(!new.is_empty());
    let found = backup::Found::look(&kept).unwrap();
    drop(desk);
    for file in new {
        std::fs::remove_file(file).unwrap();
    }
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "");

    let right = Secret::Password(Zeroizing::new(PASSWORD.into()));
    let restored = Place::new(&root.join("restored"), 256 << 20);
    let error = restored.restore(&found, &right).unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    explain_restore(error.kind);
    let text = std::fs::read_to_string(&log).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(
        text.contains("stage=Restore") && text.contains("at=app/place.rs"),
        "{text}"
    );
    assert!(!text.contains("王主任"), "{text}");
}
