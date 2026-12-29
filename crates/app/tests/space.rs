//! A team space that was not finished being made, on the disk.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use fastnotes_app::desk::Desk;
use fastnotes_app::place::{Place, Secret};
use fastnotes_vault::env::{SystemClock, SystemRng};
use zeroize::Zeroizing;

const PASSWORD: &str = "夠長的主密碼 一二三四五六";

type Notes = Desk<fastnotes_vault::real_disk::RealDisk, SystemClock, SystemRng>;

fn begun(name: &str) -> (PathBuf, Place, Notes) {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let place = Place::new(&root, 256 << 20);
    let (made, _) = place.create(PASSWORD).unwrap();
    let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    (root, place, desk)
}

fn trouble(place: &Place) -> Option<String> {
    let secret = Secret::Password(Zeroizing::new(PASSWORD.into()));
    place.unlock(&secret).unwrap().trouble
}

fn spaces(root: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(root.join("data/spaces")).unwrap();
    entries.map(|entry| entry.unwrap().path()).collect()
}

#[test]
fn an_unknown_space_is_told_of_unless_it_was_never_finished() {
    let (root, place, desk) = begun("space-unknown");
    drop(desk);
    let unknown = root.join("data/spaces/0123");
    std::fs::create_dir_all(&unknown).unwrap();
    std::fs::write(unknown.join("vault.hdr"), b"").unwrap();
    assert!(trouble(&place).unwrap().contains("找不到金鑰"));
    std::fs::write(unknown.join("making"), b"").unwrap();
    assert_eq!(trouble(&place), None);
    // Nothing is deleted on its own.
    assert!(unknown.join("vault.hdr").exists());
}

#[test]
fn an_unknown_space_with_only_the_second_header_is_told_of() {
    let (root, place, desk) = begun("space-unknown-second");
    drop(desk);
    let unknown = root.join("data/spaces/0123");
    std::fs::create_dir_all(&unknown).unwrap();
    std::fs::write(unknown.join("vault.hdr2"), b"").unwrap();
    assert!(trouble(&place).unwrap().contains("找不到金鑰"));
}

#[test]
fn the_mark_of_a_space_being_made_goes_once_its_key_is_kept() {
    let (root, place, mut desk) = begun("space-made");
    desk.found(&place).unwrap();
    drop(desk);
    let [space] = &spaces(&root)[..] else {
        panic!("one space")
    };
    assert!(!space.join("making").exists());
    // As after a stop right after the key was kept.
    std::fs::write(space.join("making"), b"").unwrap();
    assert_eq!(trouble(&place), None);
    assert!(!space.join("making").exists());
}

/// Nothing can be made in `/proc`, so the header outside cannot be written there.
#[cfg(target_os = "linux")]
#[test]
fn a_space_that_stops_half_way_is_not_told_of() {
    let (root, place, mut desk) = begun("space-half");
    let (anchors, kept) = (root.join("data/anchors"), root.join("anchors.kept"));
    std::fs::rename(&anchors, &kept).unwrap();
    std::os::unix::fs::symlink("/proc/self", &anchors).unwrap();
    assert!(desk.found(&place).is_err());
    std::fs::remove_file(&anchors).unwrap();
    std::fs::rename(&kept, &anchors).unwrap();
    drop(desk);
    let [space] = &spaces(&root)[..] else {
        panic!("one space")
    };
    assert!(space.join("vault.hdr").exists() && space.join("making").exists());
    assert_eq!(trouble(&place), None);
}
