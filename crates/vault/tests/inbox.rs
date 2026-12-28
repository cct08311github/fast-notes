//! Quick notes taken while the vault is locked.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use fastnotes_vault::disk::{Disk, Fault, MemDisk};
use fastnotes_vault::env::{CountingRng, SystemRng};
use fastnotes_vault::header::{new_personal, new_team, write_new, Unlocked};
use fastnotes_vault::inbox::{read, remove, Inbox, MAX_LINES, MAX_TEXT, MOST, MOST_TRIED};
use fastnotes_vault::keys::Argon2Params;
use fastnotes_vault::open::Layout;
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::seal::seal;
use fastnotes_vault::{ErrorKind, Id, Result};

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
    let jots = read(&mut disk, &layout, &unlocked, |_| false).unwrap().jots;
    let told: Vec<_> = jots
        .iter()
        .map(|jot| (jot.id, jot.time_ms, jot.text.as_str()))
        .collect();
    assert_eq!(told, [(second, 3, "乙\n丙"), (first, 5, "打給甲")]);

    remove(&mut disk, &layout, &first).unwrap();
    remove(&mut disk, &layout, &first).unwrap();
    let left = read(&mut disk, &layout, &unlocked, |_| false).unwrap().jots;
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

    let found = read(&mut disk, &layout, &unlocked, |_| false).unwrap();
    assert_eq!((found.aside, found.stuck), (5, 0));
    let jots = found.jots;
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
    assert_eq!(
        read(&mut disk, &layout, &unlocked, |_| false)
            .unwrap()
            .jots
            .len(),
        MOST
    );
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
    for step in 0.. {
        let (mut disk, layout, unlocked) = vault(1);
        let inbox = Inbox::of(&layout.root, &unlocked.header).unwrap();
        disk.fail_at(step, Fault::Once);
        let put = inbox.put(&mut disk, "甲", 1, &mut SystemRng);
        let reached = disk.operations() > step;
        disk.heal();
        assert_eq!(put.is_ok(), !reached, "{step}");
        let left = files(&mut disk, "inbox");
        assert_eq!(left.len(), usize::from(put.is_ok()), "{step}");
        assert!(left.iter().all(|path| path.extension().unwrap() == "fni"));
        let jots = read(&mut disk, &layout, &unlocked, |_| false).unwrap().jots;
        assert_eq!(jots.len(), usize::from(put.is_ok()), "{step}");
        if !reached {
            assert!(step > 6);
            break;
        }
    }
}

/// A disk on which some files cannot be opened, and where a file is in the way of a folder
/// of the same name.
struct Stubborn {
    disk: MemDisk,
    shut: BTreeSet<PathBuf>,
    /// These cannot be removed.
    kept: BTreeSet<PathBuf>,
}

impl Disk for Stubborn {
    type File = usize;
    type Lock = ();

    fn lock(&mut self, path: &Path) -> Result<()> {
        self.disk.lock(path)
    }

    fn create_new(&mut self, path: &Path) -> Result<usize> {
        self.disk.create_new(path)
    }

    fn open(&mut self, path: &Path) -> Result<usize> {
        self.disk.open(path)
    }

    fn open_to_read(&mut self, path: &Path) -> Result<usize> {
        match self.shut.contains(path) {
            true => Err(ErrorKind::Io.into()),
            false => self.disk.open_to_read(path),
        }
    }

    fn read_at(&mut self, file: &usize, offset: u64, out: &mut [u8]) -> Result<usize> {
        self.disk.read_at(file, offset, out)
    }

    fn write_at(&mut self, file: &usize, offset: u64, data: &[u8]) -> Result<()> {
        self.disk.write_at(file, offset, data)
    }

    fn len(&mut self, file: &usize) -> Result<u64> {
        self.disk.len(file)
    }

    fn sync_file(&mut self, file: &usize) -> Result<()> {
        self.disk.sync_file(file)
    }

    fn sync_dir(&mut self, dir: &Path) -> Result<()> {
        self.disk.sync_dir(dir)
    }

    fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
        self.disk.rename(from, to)
    }

    fn remove(&mut self, path: &Path) -> Result<()> {
        match self.kept.contains(path) {
            true => Err(ErrorKind::Io.into()),
            false => self.disk.remove(path),
        }
    }

    fn create_dir(&mut self, dir: &Path) -> Result<()> {
        match self.disk.bytes(dir) {
            Some(_) => Err(ErrorKind::Exists.into()),
            None => self.disk.create_dir(dir),
        }
    }

    fn list(&mut self, dir: &Path) -> Result<Vec<PathBuf>> {
        self.disk.list(dir)
    }
}

#[test]
fn files_that_cannot_be_opened_hide_no_other() {
    let (mut disk, layout, unlocked) = vault(1);
    let inbox = claimed(&mut disk).unwrap();
    inbox.put(&mut disk, "真的", 1, &mut SystemRng).unwrap();
    // Before it by name.
    let folder = Path::new(ROOT).join("inbox");
    let shut: BTreeSet<_> = (0..MOST)
        .map(|at| folder.join(format!("{at:032x}.fni")))
        .collect();
    for path in &shut {
        disk.put(path, vec![1]);
    }
    let mut disk = Stubborn {
        disk,
        shut,
        kept: BTreeSet::new(),
    };
    let found = read(&mut disk, &layout, &unlocked, |_| false).unwrap();
    assert_eq!((found.jots.len(), found.aside, found.stuck), (1, 0, MOST));
    assert_eq!(found.jots[0].text.as_str(), "真的");
    assert_eq!(files(&mut disk.disk, "inbox").len(), MOST + 1);
}

#[test]
fn what_cannot_be_put_aside_hides_no_other() {
    let (mut disk, layout, unlocked) = vault(1);
    let inbox = claimed(&mut disk).unwrap();
    inbox.put(&mut disk, "真的", 1, &mut SystemRng).unwrap();
    let folder = Path::new(ROOT).join("inbox");
    disk.put(&folder.join("00.fni"), vec![1]);
    disk.put(&folder.join("bad"), vec![1]);
    let mut disk = Stubborn {
        disk,
        shut: BTreeSet::new(),
        kept: BTreeSet::new(),
    };
    let found = read(&mut disk, &layout, &unlocked, |_| false).unwrap();
    assert_eq!((found.jots.len(), found.aside, found.stuck), (1, 0, 1));
    assert!(disk.disk.bytes(&folder.join("00.fni")).is_some());
}

/// The file of a text, written past [`Inbox::put`].
fn forge(disk: &mut MemDisk, unlocked: &Unlocked, text: &str) {
    let mut plain = vec![1];
    plain.extend_from_slice(&1u64.to_le_bytes());
    plain.extend_from_slice(text.as_bytes());
    let key = unlocked.header.inbox_key().unwrap();
    let sealed = seal(&key, &plain, &mut SystemRng).unwrap();
    let hex: String = blake3::hash(&sealed).as_bytes()[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let folder = Path::new(ROOT).join("inbox");
    disk.put(&folder.join(format!("{hex}.fni")), sealed);
}

#[test]
fn there_is_a_limit_to_how_many_lines() {
    let (mut disk, layout, unlocked) = vault(1);
    let inbox = claimed(&mut disk).unwrap();
    let most = "\r\n".repeat(MAX_LINES / 2);
    let more = format!("{most}\n");
    let refused = inbox.put(&mut disk, &more, 1, &mut SystemRng).unwrap_err();
    assert_eq!(refused.kind, ErrorKind::TooLarge);
    inbox.put(&mut disk, &most, 1, &mut SystemRng).unwrap();
    forge(&mut disk, &unlocked, &more);
    let found = read(&mut disk, &layout, &unlocked, |_| false).unwrap();
    assert_eq!((found.jots.len(), found.aside, found.stuck), (1, 1, 0));
    assert_eq!(files(&mut disk, "inbox/bad").len(), 1);
}

#[test]
fn what_was_never_finished_is_cleared_away() {
    let (mut disk, layout, unlocked) = vault(1);
    let inbox = claimed(&mut disk).unwrap();
    let unfinished = Path::new(ROOT).join("inbox").join("00.tmp");
    disk.put(&unfinished, vec![1]);
    for _ in 0..MOST {
        inbox.put(&mut disk, "a", 1, &mut SystemRng).unwrap();
    }
    let found = read(&mut disk, &layout, &unlocked, |_| false).unwrap();
    assert_eq!((found.jots.len(), found.aside, found.stuck), (MOST, 0, 0));
    assert!(disk.bytes(&unfinished).is_none());
}

#[test]
fn only_so_many_files_are_tried_and_the_rest_are_told_of() {
    let (mut disk, layout, unlocked) = vault(1);
    let inbox = claimed(&mut disk).unwrap();
    let real = inbox.put(&mut disk, "真的", 1, &mut SystemRng).unwrap();
    // Before it by name.
    let folder = Path::new(ROOT).join("inbox");
    let shut: BTreeSet<_> = (0..MOST_TRIED)
        .map(|at| folder.join(format!("{at:032x}.fni")))
        .collect();
    for path in &shut {
        disk.put(path, vec![1]);
    }
    let all = files(&mut disk, "inbox");
    assert!(is_of(all.last().unwrap(), &real));
    let mut disk = Stubborn {
        disk,
        shut,
        kept: BTreeSet::new(),
    };
    let found = read(&mut disk, &layout, &unlocked, |_| false).unwrap();
    let told = (found.jots.len(), found.aside, found.stuck);
    assert_eq!(told, (0, 0, MOST_TRIED + 1));
    assert_eq!(files(&mut disk.disk, "inbox"), all);
}

#[test]
fn what_is_more_than_can_be_taken_at_once_is_told_of() {
    let (mut disk, layout, unlocked) = vault(1);
    for _ in 0..=MOST {
        forge(&mut disk, &unlocked, "a");
    }
    let found = read(&mut disk, &layout, &unlocked, |_| false).unwrap();
    assert_eq!((found.jots.len(), found.aside, found.stuck), (MOST, 0, 1));
    for jot in &found.jots {
        remove(&mut disk, &layout, &jot.id).unwrap();
    }
    let found = read(&mut disk, &layout, &unlocked, |_| false).unwrap();
    assert_eq!((found.jots.len(), found.aside, found.stuck), (1, 0, 0));
}

#[test]
fn what_was_never_finished_counts_among_the_files_tried() {
    let (mut disk, layout, unlocked) = vault(1);
    let folder = Path::new(ROOT).join("inbox");
    for at in 0..=MOST_TRIED {
        disk.put(&folder.join(format!("{at:032x}.tmp")), vec![1]);
    }
    let found = read(&mut disk, &layout, &unlocked, |_| false).unwrap();
    assert_eq!((found.jots.len(), found.aside, found.stuck), (0, 0, 0));
    assert_eq!(files(&mut disk, "inbox").len(), 1);
    read(&mut disk, &layout, &unlocked, |_| false).unwrap();
    assert!(files(&mut disk, "inbox").is_empty());
}

/// Whether this file is the one of that id.
fn is_of(path: &Path, id: &Id) -> bool {
    let hex: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
    path.file_stem().unwrap() == hex.as_str()
}

#[test]
fn what_is_in_the_vault_already_takes_no_place() {
    let (mut disk, layout, unlocked) = vault(1);
    for _ in 0..=MOST {
        forge(&mut disk, &unlocked, "a");
    }
    // The new one is the last by name, after all that cannot be removed.
    let mut all = files(&mut disk, "inbox");
    let new = all.pop().unwrap();
    let mut disk = Stubborn {
        disk,
        shut: BTreeSet::new(),
        kept: all.into_iter().collect(),
    };
    let known = |id: &Id| !is_of(&new, id);
    let found = read(&mut disk, &layout, &unlocked, known).unwrap();
    assert_eq!((found.jots.len(), found.aside, found.stuck), (1, 0, 0));
    assert!(is_of(&new, &found.jots[0].id));
    assert_eq!(files(&mut disk.disk, "inbox").len(), MOST + 1);

    // Those that can be removed are.
    disk.kept.clear();
    let found = read(&mut disk, &layout, &unlocked, known).unwrap();
    assert_eq!(found.jots.len(), 1);
    assert_eq!(files(&mut disk.disk, "inbox"), std::slice::from_ref(&new));
}

#[test]
fn what_has_its_name_taken_in_bad_is_put_aside_under_another() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("inbox-taken");
    let _ = std::fs::remove_dir_all(&root);
    let (_, _, unlocked) = vault(1);
    let layout = Layout::new(&root, &root.join(ANCHORS), &unlocked.header.vault());
    let folder = root.join("inbox");
    std::fs::create_dir_all(folder.join("bad/00.fni")).unwrap();
    std::fs::write(folder.join("00.fni"), [1]).unwrap();
    let mut disk = RealDisk;
    let found = read(&mut disk, &layout, &unlocked, |_| false).unwrap();
    assert_eq!((found.aside, found.stuck), (1, 0));
    assert_eq!(std::fs::read(folder.join("bad/00.fni.1")).unwrap(), [1]);
    let again = read(&mut disk, &layout, &unlocked, |_| false).unwrap();
    assert_eq!((again.aside, again.stuck), (0, 0));

    // With `bad` a file, nothing can be moved.
    std::fs::remove_dir_all(folder.join("bad")).unwrap();
    std::fs::write(folder.join("bad"), [2]).unwrap();
    std::fs::write(folder.join("00.fni"), [1]).unwrap();
    let found = read(&mut disk, &layout, &unlocked, |_| false).unwrap();
    assert_eq!((found.aside, found.stuck), (0, 1));
    assert_eq!(std::fs::read(folder.join("00.fni")).unwrap(), [1]);
}

#[test]
fn what_was_put_aside_before_under_the_same_name_stays() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("inbox-again");
    let _ = std::fs::remove_dir_all(&root);
    let (_, _, unlocked) = vault(1);
    let layout = Layout::new(&root, &root.join(ANCHORS), &unlocked.header.vault());
    let folder = root.join("inbox");
    std::fs::create_dir_all(&folder).unwrap();
    let mut disk = RealDisk;
    let mut put = |content: u8| {
        std::fs::write(folder.join("00.fni"), [content]).unwrap();
        let found = read(&mut disk, &layout, &unlocked, |_| false).unwrap();
        assert_eq!((found.aside, found.stuck), (1, 0));
    };
    let bad = |name: &str| std::fs::read(folder.join("bad").join(name)).unwrap();
    for content in 0..10 {
        put(content);
    }
    assert_eq!((bad("00.fni"), bad("00.fni.1")), (vec![0], vec![1]));
    assert_eq!(bad("00.fni.9"), [9]);
    // With every name taken, the plain one is replaced.
    put(10);
    assert_eq!((bad("00.fni"), bad("00.fni.1")), (vec![10], vec![1]));
}

/// Another program reading the folder takes away what is not finished, once or always.
struct Sweeps {
    disk: MemDisk,
    left: usize,
}

impl Disk for Sweeps {
    type File = usize;
    type Lock = ();
    fn lock(&mut self, path: &Path) -> Result<()> {
        self.disk.lock(path)
    }
    fn create_new(&mut self, path: &Path) -> Result<usize> {
        self.disk.create_new(path)
    }
    fn open(&mut self, path: &Path) -> Result<usize> {
        self.disk.open(path)
    }
    fn read_at(&mut self, file: &usize, at: u64, out: &mut [u8]) -> Result<usize> {
        self.disk.read_at(file, at, out)
    }
    fn write_at(&mut self, file: &usize, at: u64, data: &[u8]) -> Result<()> {
        self.disk.write_at(file, at, data)
    }
    fn len(&mut self, file: &usize) -> Result<u64> {
        self.disk.len(file)
    }
    fn sync_file(&mut self, file: &usize) -> Result<()> {
        self.disk.sync_file(file)
    }
    fn sync_dir(&mut self, dir: &Path) -> Result<()> {
        self.disk.sync_dir(dir)
    }
    fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
        if self.left > 0 {
            self.left -= 1;
            self.disk.remove(from)?;
        }
        self.disk.rename(from, to)
    }
    fn remove(&mut self, path: &Path) -> Result<()> {
        self.disk.remove(path)
    }
    fn create_dir(&mut self, dir: &Path) -> Result<()> {
        self.disk.create_dir(dir)
    }
    fn list(&mut self, dir: &Path) -> Result<Vec<PathBuf>> {
        self.disk.list(dir)
    }
}

#[test]
fn an_unfinished_file_that_was_taken_away_is_written_again_once() {
    let (disk, layout, unlocked) = vault(1);
    let inbox = Inbox::of(&layout.root, &unlocked.header).unwrap();
    let mut disk = Sweeps { disk, left: 1 };
    let id = inbox.put(&mut disk, "甲", 1, &mut SystemRng).unwrap();
    let jots = read(&mut disk, &layout, &unlocked, |_| false).unwrap().jots;
    assert_eq!(jots.iter().map(|jot| jot.id).collect::<Vec<_>>(), [id]);

    disk.left = 2;
    let failed = inbox.put(&mut disk, "乙", 1, &mut SystemRng);
    assert_eq!(failed.unwrap_err().kind, ErrorKind::NotFound);
    assert_eq!(files(&mut disk.disk, "inbox").len(), 1);
}
