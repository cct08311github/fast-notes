//! Quick notes taken while the vault is locked.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use fastnotes_vault::disk::{Disk, Fault, MemDisk};
use fastnotes_vault::env::{CountingRng, SystemRng};
use fastnotes_vault::header::{new_personal, new_team, write_new, Unlocked};
use fastnotes_vault::inbox::{read, remove, Inbox, MAX_TEXT, MOST};
use fastnotes_vault::keys::Argon2Params;
use fastnotes_vault::open::Layout;
use fastnotes_vault::seal::seal;
use fastnotes_vault::ErrorKind;

const ROOT: &str = "vault";
const ANCHORS: &str = "anchors";

fn vault(seed: u8) -> (MemDisk, Layout, Unlocked) {
    let params = Argon2Params::MINIMUM;
    let made = new_personal(
        "invented password 01",
        params,
        8 << 30,
        &mut CountingRng(seed),
    );
    let unlocked = made.unwrap().0;
    let vault = unlocked.header.vault();
    let layout = Layout::new(Path::new(ROOT), Path::new(ANCHORS), &vault);
    let mut disk = MemDisk::default();
    write_new(&mut disk, &layout.header, &unlocked).unwrap();
    (disk, layout, unlocked)
}

fn claimed(disk: &mut MemDisk) -> Option<Inbox> {
    Inbox::claimed(disk, Path::new(ROOT), Path::new(ANCHORS))
}

fn files(disk: &mut MemDisk, folder: &str) -> Vec<PathBuf> {
    disk.list(&Path::new(ROOT).join(folder)).unwrap()
}

#[test]
fn what_is_jotted_down_is_read_by_the_unlocked_vault_alone() {
    let (mut disk, layout, unlocked) = vault(1);
    let cold = claimed(&mut disk).unwrap();
    let warm = Inbox::of(&layout.root, &unlocked.header).unwrap();
    let first = cold.put(&mut disk, "打給甲", 5, &mut SystemRng).unwrap();
    let second = warm.put(&mut disk, "乙\n丙", 3, &mut SystemRng).unwrap();

    for path in files(&mut disk, "inbox") {
        let bytes = disk.bytes(&path).unwrap();
        let word = "甲".as_bytes();
        assert!(!bytes.windows(word.len()).any(|part| part == word));
    }
    let jots = read(&mut disk, &layout, &unlocked).unwrap();
    let told: Vec<_> = jots
        .iter()
        .map(|jot| (jot.id, jot.time_ms, jot.text.as_str()))
        .collect();
    assert_eq!(told, [(second, 3, "乙\n丙"), (first, 5, "打給甲")]);

    remove(&mut disk, &layout, &first).unwrap();
    remove(&mut disk, &layout, &first).unwrap();
    let left = read(&mut disk, &layout, &unlocked).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, second);
}

#[test]
fn what_cannot_be_opened_is_put_aside() {
    let (mut disk, layout, unlocked) = vault(1);
    let inbox = claimed(&mut disk).unwrap();
    let (_, _, other) = vault(2);
    let other = Inbox::of(&layout.root, &other.header).unwrap();
    inbox.put(&mut disk, "好的", 1, &mut SystemRng).unwrap();
    other.put(&mut disk, "別人的", 1, &mut SystemRng).unwrap();
    // One with another name, one that was cut, one that is too long and one without text.
    let good = files(&mut disk, "inbox");
    let bytes = disk.bytes(&good[0]).unwrap().to_vec();
    let place = |name: &str| Path::new(ROOT).join("inbox").join(name);
    disk.put(&place("00.fni"), bytes.clone());
    disk.put(&place("01.fni"), bytes[..20].to_vec());
    disk.put(&place("02.fni"), vec![0; MAX_TEXT + 100]);
    let key = unlocked.header.inbox_key().unwrap();
    let empty = seal(&key, b"", &mut SystemRng).unwrap();
    disk.put(&place("03.fni"), empty);
    // Not one of them.
    disk.put(&place("desktop.ini"), vec![1]);

    let jots = read(&mut disk, &layout, &unlocked).unwrap();
    assert_eq!(jots.len(), 1);
    assert_eq!(jots[0].text.as_str(), "好的");
    assert_eq!(files(&mut disk, "inbox/bad").len(), 5);
    assert_eq!(files(&mut disk, "inbox").len(), 2);
}

#[test]
fn there_is_a_limit_to_how_many_and_how_long() {
    let (mut disk, layout, unlocked) = vault(1);
    let inbox = claimed(&mut disk).unwrap();
    let long = "x".repeat(MAX_TEXT + 1);
    let mut put = |text: &str| {
        let put = inbox.put(&mut disk, text, 1, &mut SystemRng);
        put.map_err(|error| error.kind)
    };
    assert_eq!(put(&long), Err(ErrorKind::TooLarge));
    put(&long[1..]).unwrap();
    for _ in 1..MOST {
        put("a").unwrap();
    }
    assert_eq!(put("a"), Err(ErrorKind::TooLarge));
    assert_eq!(read(&mut disk, &layout, &unlocked).unwrap().len(), MOST);
}

#[test]
fn copies_that_do_not_agree_give_no_key() {
    let (mut disk, layout, unlocked) = vault(1);
    let (_, _, other) = vault(2);
    let bytes = other.header.to_bytes();
    disk.put(&layout.header.second, bytes);
    assert!(claimed(&mut disk).is_none());
    disk.remove(&layout.header.second).unwrap();
    assert!(claimed(&mut disk).is_some());

    let team = new_team(&mut CountingRng(3)).unwrap();
    assert!(Inbox::of(&layout.root, &team.header).is_none());
    assert!(Inbox::of(&layout.root, &unlocked.header).is_some());
}

#[test]
fn nothing_is_left_of_one_that_could_not_be_written() {
    for step in 0..8 {
        let (mut disk, layout, unlocked) = vault(1);
        let inbox = Inbox::of(&layout.root, &unlocked.header).unwrap();
        disk.fail_at(step, Fault::Once);
        let put = inbox.put(&mut disk, "甲", 1, &mut SystemRng);
        disk.heal();
        let jots = read(&mut disk, &layout, &unlocked).unwrap();
        assert_eq!(jots.len(), usize::from(put.is_ok()), "{step}");
    }
}
