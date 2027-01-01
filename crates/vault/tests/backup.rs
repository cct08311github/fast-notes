//! Backups: what comes back, what is kept, and what a failure leaves.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use fastnotes_vault::attachment;
use fastnotes_vault::backup::*;
use fastnotes_vault::compact::{compact, Task};
use fastnotes_vault::disk::{Disk, Fault, MemDisk};
use fastnotes_vault::env::{Clock, SystemRng};
use fastnotes_vault::header::{new_personal, new_team, Unlocked};
use fastnotes_vault::keys::{Argon2Params, MasterKey};
use fastnotes_vault::open::*;
use fastnotes_vault::recovery::RecoveryKey;
use fastnotes_vault::segment::{Record, RecordKind};
use fastnotes_vault::{ErrorKind, Id, Result};
use zeroize::Zeroizing;

const NOW: u64 = 1_767_225_600_000;
const DAY: u64 = 24 * 3600 * 1000;
const PLACE: &str = "backups";

struct At(u64);
impl Clock for At {
    fn now_ms(&self) -> u64 {
        self.0
    }
}

struct Vault {
    u: Unlocked,
    l: Layout,
}

impl Vault {
    fn new(disk: &mut MemDisk, root: &str) -> Vault {
        let u = new_team(&mut SystemRng).unwrap();
        let l = Layout::new(Path::new(root), Path::new("anchors"), &u.header.vault());
        create(disk, &l, &u, NOW, &mut SystemRng).unwrap();
        Vault { u, l }
    }

    fn source(&self) -> Source<'_> {
        Source {
            layout: &self.l,
            unlocked: &self.u,
            attachments: fastnotes_vault::backup::Attachments::NONE,
        }
    }

    fn folder(&self) -> std::path::PathBuf {
        folder(Path::new(PLACE), &self.u.header.vault())
    }

    fn put(&self, disk: &mut MemDisk, object: u8, content: &[u8], attachments: Vec<Id>, now: u64) {
        let record = Record {
            kind: RecordKind::Put,
            object: [object; 16],
            object_generation: 1,
            time_ms: now,
            version: None,
            attachments,
            content: Zeroizing::new(content.to_vec()),
        };
        let mut opened = open(disk, &self.l, &self.u).unwrap();
        let mut w = opened
            .start_writing(disk, &self.l, &self.u, false, now)
            .unwrap();
        w.commit(disk, &self.u.key, &[record], &At(now), &mut SystemRng)
            .unwrap();
        save_mark(disk, &self.l, &self.u, &w.position()).unwrap();
    }

    fn back_up(&self, disk: &mut MemDisk, day: u32, now: u64) -> Done {
        fastnotes_vault::backup::back_up(
            disk,
            Path::new(PLACE),
            &self.source(),
            &[],
            day,
            now,
            false,
        )
        .unwrap()
    }
}

fn contents(disk: &mut MemDisk, l: &Layout, u: &Unlocked) -> Vec<(u8, Vec<u8>)> {
    let opened = open(disk, l, u).unwrap();
    assert_eq!(opened.findings.read_only, []);
    opened
        .objects
        .values()
        .map(|r| (r.object[0], r.content.to_vec()))
        .collect()
}

fn pool(disk: &mut MemDisk, folder: &Path) -> Vec<std::path::PathBuf> {
    (0..=255u8)
        .flat_map(|p| {
            disk.list(&folder.join("pool").join(format!("{p:02x}")))
                .unwrap()
        })
        .collect()
}

#[test]
fn a_day_comes_back_with_its_attachments() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let file = attachment::add(&mut disk, &v.l, &v.u, &mut &b"a file"[..], &mut SystemRng).unwrap();
    v.put(&mut disk, 1, b"monday", vec![file.id], NOW);
    let first = v.back_up(&mut disk, 20260101, NOW);
    assert!(first.cleared && first.copied > 0 && first.repaired == 0 && !first.raw);
    v.put(&mut disk, 1, b"tuesday", vec![], NOW + DAY);
    // Only what is new is copied.
    let second = v.back_up(&mut disk, 20260102, NOW + DAY);
    assert_eq!(second.copied, 1);
    assert!(second.cleared);

    let found = lists(&mut disk, &v.folder()).unwrap();
    assert_eq!(found.len(), 2);
    for (path, day, content) in [
        (&found[0], 20260101, b"monday".to_vec()),
        (&found[1], 20260102, b"tuesday".to_vec()),
    ] {
        assert_eq!(&disk.bytes(path).unwrap()[4..6], &[1, 0]);
        let backup = Backup::read(&mut disk, path).unwrap();
        backup.verify(&v.u).unwrap();
        assert_eq!(backup.day, day);
        assert_eq!(backup.vaults().unwrap()[0].0, v.u.header.vault());
        assert_eq!(backup.vaults().unwrap()[0].2, 1);
        let mut other = MemDisk::default();
        let l = Layout::new(Path::new("new"), Path::new("anchors"), &v.u.header.vault());
        backup
            .restore(&mut disk, &v.folder(), 0, &v.u, &mut other, &l, true)
            .unwrap();
        assert_eq!(contents(&mut other, &l, &v.u), [(1, content)]);
        assert!(attachment::Attachment::open(&mut other, &l, &v.u, &file).is_ok());
        // Not over a vault that is there.
        assert_eq!(
            backup
                .restore(&mut disk, &v.folder(), 0, &v.u, &mut other, &l, true)
                .unwrap_err()
                .kind,
            ErrorKind::Exists
        );
    }
    // One attachment, fetched back into the vault in use.
    let place = attachment::path(&v.l, &file.id);
    disk.remove(&place).unwrap();
    let backup = Backup::read(&mut disk, &found[0]).unwrap();
    let mut from = disk.clone();
    backup
        .restore_attachment(&mut from, &v.folder(), 0, &file.id, &mut disk, &v.l, &v.u)
        .unwrap();
    let a = attachment::Attachment::open(&mut disk, &v.l, &v.u, &file).unwrap();
    assert_eq!(*a.chunk(&mut disk, 0).unwrap(), b"a file");
}

#[test]
fn opened_by_the_password_of_that_day_and_with_its_team() {
    const RAM: u64 = 8 << 30;
    let mut disk = MemDisk::default();
    let (u, recovery) = new_personal(
        "a long enough password",
        Argon2Params::MINIMUM,
        RAM,
        &mut SystemRng,
    )
    .unwrap();
    let l = Layout::new(Path::new("p"), Path::new("anchors"), &u.header.vault());
    create(&mut disk, &l, &u, NOW, &mut SystemRng).unwrap();
    let personal = Vault { u, l };
    let team = Vault::new(&mut disk, "t");
    personal.put(&mut disk, 1, b"mine", vec![], NOW);
    team.put(&mut disk, 2, b"ours", vec![], NOW);
    let done = back_up(
        &mut disk,
        Path::new(PLACE),
        &personal.source(),
        &[team.source()],
        20260101,
        NOW,
        false,
    )
    .unwrap();
    assert!(done.cleared);
    let folder = personal.folder();
    let list = lists(&mut disk, &folder).unwrap().remove(0);
    let backup = Backup::read(&mut disk, &list).unwrap();
    assert_eq!(
        backup.unlock("some other password", RAM).unwrap_err().kind,
        ErrorKind::WrongSecretOrDamaged
    );
    backup.unlock_with_recovery(&recovery).unwrap();
    let u = backup.unlock("a long enough password", RAM).unwrap();
    let key = MasterKey::from_bytes_for_test(team.u.key.bytes_for_test());
    let t = backup.unlock_team(1, key).unwrap();
    let mut memory = MemDisk::default();
    for (index, unlocked, expected) in [
        (0, &u, (1, b"mine".to_vec())),
        (1, &t, (2, b"ours".to_vec())),
    ] {
        let root = format!("{index}");
        let l = Layout::new(Path::new(&root), Path::new("x"), &unlocked.header.vault());
        backup
            .restore(&mut disk, &folder, index, unlocked, &mut memory, &l, false)
            .unwrap();
        assert_eq!(contents(&mut memory, &l, unlocked), [expected]);
    }
}

#[test]
fn a_rescue_list_cannot_contain_an_ordinary_personal_header() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    v.back_up(&mut disk, 20260101, NOW);
    let path = lists(&mut disk, &v.folder()).unwrap().remove(0);
    let mut bytes = disk.bytes(&path).unwrap().to_vec();
    assert_eq!(&bytes[4..6], &[1, 0]);
    bytes[4..6].copy_from_slice(&2u16.to_le_bytes());
    disk.put(&path, bytes);
    assert!(matches!(Backup::read(&mut disk, &path), Err(e) if e.kind == ErrorKind::Damaged));
}

#[test]
fn every_byte_of_a_list_changed_or_missing() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    v.back_up(&mut disk, 20260101, NOW);
    let path = lists(&mut disk, &v.folder()).unwrap().remove(0);
    let good = disk.bytes(&path).unwrap().to_vec();
    let refused = |disk: &mut MemDisk| {
        Backup::read(disk, &path)
            .and_then(|b| b.verify(&v.u))
            .is_err()
    };
    for at in 0..good.len() {
        for flip in [1u8, 0xFF] {
            let mut bad = good.clone();
            bad[at] ^= flip;
            disk.put(&path, bad);
            assert!(refused(&mut disk), "{at}");
        }
        disk.put(&path, good[..at].to_vec());
        assert!(refused(&mut disk), "cut at {at}");
    }
}

#[test]
fn thirty_days_are_kept_and_the_last_of_each() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    for i in 0..33u64 {
        let now = NOW + i * DAY;
        v.put(&mut disk, 1, format!("day {i}").as_bytes(), vec![], now);
        v.back_up(&mut disk, 20260101 + i as u32, now);
        assert!(v.back_up(&mut disk, 20260101 + i as u32, now + 5).cleared);
    }
    let left = lists(&mut disk, &v.folder()).unwrap();
    assert_eq!(left.len(), DAYS);
    let oldest = Backup::read(&mut disk, &left[0]).unwrap();
    assert_eq!((oldest.day, oldest.time_ms), (20260104, NOW + 3 * DAY + 5));

    // A list that cannot be verified, or a clock gone wrong: nothing goes.
    let files = pool(&mut disk, &v.folder()).len();
    let wrong = v.back_up(&mut disk, 20270101, NOW + 365 * DAY);
    assert!(!wrong.cleared);
    disk.put(&left[5], vec![1; 400]);
    let broken = v.back_up(&mut disk, 20260203, NOW + 33 * DAY);
    assert!(!broken.cleared);
    assert_eq!(lists(&mut disk, &v.folder()).unwrap().len(), DAYS + 2);
    assert!(pool(&mut disk, &v.folder()).len() >= files);
}

#[test]
fn a_damaged_pool_file_is_replaced_and_told() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    v.put(&mut disk, 1, b"one", vec![], NOW);
    v.back_up(&mut disk, 20260101, NOW);
    let file = pool(&mut disk, &v.folder()).remove(0);
    let mut bytes = disk.bytes(&file).unwrap().to_vec();
    bytes[8200] ^= 1;
    disk.put(&file, bytes);
    let list = lists(&mut disk, &v.folder()).unwrap().remove(0);
    let backup = Backup::read(&mut disk, &list).unwrap();
    let l = Layout::new(Path::new("n"), Path::new("x"), &v.u.header.vault());
    assert!(backup
        .restore(
            &mut disk,
            &v.folder(),
            0,
            &v.u,
            &mut MemDisk::default(),
            &l,
            true
        )
        .is_err());
    let done = v.back_up(&mut disk, 20260102, NOW + DAY);
    assert_eq!((done.repaired, done.cleared), (1, false));
    let first = file.with_extension("bad");
    let saved = disk.bytes(&first).unwrap().to_vec();
    disk.put(&file, b"damaged again".to_vec());
    let again = v.back_up(&mut disk, 20260103, NOW + 2 * DAY);
    assert_eq!((again.repaired, again.cleared), (1, false));
    assert_eq!(disk.bytes(&first).unwrap(), saved);
    assert_eq!(
        disk.bytes(&file.with_extension("bad1")).unwrap(),
        b"damaged again"
    );
    backup
        .restore(
            &mut disk,
            &v.folder(),
            0,
            &v.u,
            &mut MemDisk::default(),
            &l,
            true,
        )
        .unwrap();
}

#[test]
fn unconfirmed_header_copies_keep_the_previous_list() {
    for (behind, ahead) in [(true, false), (false, true), (false, false)] {
        let mut disk = MemDisk::default();
        let mut v = Vault::new(&mut disk, "v");
        v.put(&mut disk, 1, b"one", vec![], NOW);
        assert!(v.back_up(&mut disk, 20260101, NOW).cleared);
        let first = lists(&mut disk, &v.folder()).unwrap().remove(0);
        v.u.copies.folder_behind = behind;
        v.u.copies.outside_ahead = ahead;
        let done = v.back_up(&mut disk, 20260101, NOW + 1);
        assert_eq!(done.cleared, !behind && !ahead);
        assert_eq!(disk.bytes(&first).is_some(), behind || ahead);
    }
}

/// A vault with a problem is still copied, and the good backups stay.
#[test]
fn a_damaged_vault_is_copied_as_it_is() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    v.put(&mut disk, 1, b"one", vec![], NOW);
    v.back_up(&mut disk, 20260101, NOW);
    for path in disk.list(&v.l.live).unwrap() {
        let mut bytes = disk.bytes(&path).unwrap().to_vec();
        bytes[8200] ^= 1;
        disk.put(&path, bytes);
    }
    let done = v.back_up(&mut disk, 20260102, NOW + DAY);
    assert!(done.raw && !done.cleared && done.copied == 2);
    assert_eq!(lists(&mut disk, &v.folder()).unwrap().len(), 2);
}

/// Failing or stopping anywhere: every list there is can be restored, and the
/// vault itself is as before.
#[test]
fn a_backup_interrupted_anywhere() {
    let mut start = MemDisk::default();
    let v = Vault::new(&mut start, "v");
    v.put(&mut start, 1, b"one", vec![], NOW);
    v.back_up(&mut start, 20260101, NOW);
    v.put(&mut start, 1, b"two", vec![], NOW + 1);
    let l = Layout::new(Path::new("n"), Path::new("x"), &v.u.header.vault());
    for fault in [Fault::Once, Fault::Stop] {
        for n in 0.. {
            let mut disk = start.clone();
            disk.fail_at(n, fault);
            // The same day, so that the first list goes when all is well.
            let done = back_up(
                &mut disk,
                Path::new(PLACE),
                &v.source(),
                &[],
                20260101,
                NOW + 2,
                false,
            );
            let finished = disk.operations() <= n;
            disk.heal();
            assert_eq!(contents(&mut disk, &v.l, &v.u), [(1, b"two".to_vec())]);
            let found = lists(&mut disk, &v.folder()).unwrap();
            assert!(!found.is_empty());
            for path in &found {
                let backup = Backup::read(&mut disk, path).unwrap();
                backup.verify(&v.u).unwrap();
                backup
                    .restore(
                        &mut disk,
                        &v.folder(),
                        0,
                        &v.u,
                        &mut MemDisk::default(),
                        &l,
                        true,
                    )
                    .unwrap();
            }
            if finished {
                assert!(done.unwrap().cleared);
                assert_eq!(found.len(), 1);
                break;
            }
        }
    }
}

#[test]
fn a_vault_that_cannot_be_opened_comes_back_as_it_was() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    v.put(&mut disk, 1, b"one", vec![], NOW);
    // The first segment, with the Checkpoint, is damaged.
    let files = disk.list(&v.l.live).unwrap();
    for path in &files {
        let mut bytes = disk.bytes(path).unwrap().to_vec();
        bytes[8192 + 50] ^= 1;
        disk.put(path, bytes);
    }
    let kind = open(&mut disk, &v.l, &v.u).unwrap_err().kind;
    assert_eq!(kind, ErrorKind::Unusable);
    assert!(v.back_up(&mut disk, 20260101, NOW).raw);
    let list = lists(&mut disk, &v.folder()).unwrap().pop().unwrap();
    let backup = Backup::read(&mut disk, &list).unwrap();
    backup.verify(&v.u).unwrap();
    let mut other = MemDisk::default();
    let l = Layout::new(Path::new("new"), Path::new("anchors"), &v.u.header.vault());
    let folder = v.folder();
    backup
        .restore(&mut disk, &folder, 0, &v.u, &mut other, &l, true)
        .unwrap();
    for path in &files {
        let copy = l.live.join(path.file_name().unwrap());
        assert_eq!(other.bytes(&copy), disk.bytes(path));
    }
    assert!(other.bytes(&l.header.first).is_some());
}

#[test]
fn a_restore_that_fails_leaves_the_place_empty() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    v.put(&mut disk, 1, b"one", vec![], NOW);
    v.back_up(&mut disk, 20260101, NOW);
    let list = lists(&mut disk, &v.folder()).unwrap().pop().unwrap();
    let backup = Backup::read(&mut disk, &list).unwrap();
    let l = Layout::new(Path::new("new"), Path::new("anchors"), &v.u.header.vault());
    let folder = v.folder();
    for at in 0.. {
        let mut other = MemDisk::default();
        other.fail_at(at, Fault::Once);
        let first = backup.restore(&mut disk, &folder, 0, &v.u, &mut other, &l, true);
        other.heal();
        if first.is_ok() {
            break;
        }
        backup
            .restore(&mut disk, &folder, 0, &v.u, &mut other, &l, true)
            .unwrap_or_else(|e| panic!("again after failing at {at}: {e:?}"));
    }
}

#[test]
fn a_restore_that_fails_leaves_what_is_outside_as_it_was() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    v.put(&mut disk, 1, b"one", vec![], NOW);
    v.back_up(&mut disk, 20260101, NOW);
    let list = lists(&mut disk, &v.folder()).unwrap().pop().unwrap();
    let backup = Backup::read(&mut disk, &list).unwrap();
    let l = Layout::new(Path::new("new"), Path::new("anchors"), &v.u.header.vault());
    let folder = v.folder();
    let outside = [&l.header.outside, &l.mark];
    for there in [false, true] {
        // One failure only, so that putting back works. A disk that stays broken after
        // the failure cannot be helped, and is left out.
        for at in 0.. {
            let mut other = MemDisk::default();
            if there {
                for path in outside {
                    other.put(path, b"what was there before".to_vec());
                }
            }
            let before = outside.map(|path| other.bytes(path).map(<[u8]>::to_vec));
            other.fail_at(at, Fault::Once);
            let done = backup.restore(&mut disk, &folder, 0, &v.u, &mut other, &l, true);
            if done.is_ok() {
                break;
            }
            let after = outside.map(|path| other.bytes(path).map(<[u8]>::to_vec));
            assert_eq!(after, before, "failing at {at}, there before: {there}");
        }
    }
}

/// A disk on which files may not be opened for writing, or which answers a lock in
/// this way.
#[derive(Default)]
struct Guarded {
    disk: MemDisk,
    read_only: bool,
    lock: Option<ErrorKind>,
    // Another writer finishes the repair just before ours would move its result.
    competing_repair: Option<Vec<u8>>,
}

impl Disk for Guarded {
    type File = usize;
    type Lock = ();

    fn lock(&mut self, _: &Path) -> Result<()> {
        self.lock.map_or(Ok(()), |kind| Err(kind.into()))
    }
    fn create_new(&mut self, path: &Path) -> Result<usize> {
        self.disk.create_new(path)
    }
    fn open(&mut self, path: &Path) -> Result<usize> {
        match self.read_only {
            true => Err(ErrorKind::Io.into()),
            false => self.disk.open(path),
        }
    }
    fn open_to_read(&mut self, path: &Path) -> Result<usize> {
        self.disk.open_to_read(path)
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
        if from.extension().is_some_and(|ext| ext == "fnb") {
            if let Some(contents) = self.competing_repair.take() {
                self.disk.put(from, contents);
                self.disk.rename(from, to)?;
                return Err(ErrorKind::Io.into());
            }
        }
        self.disk.rename(from, to)
    }
    fn remove(&mut self, path: &Path) -> Result<()> {
        self.disk.remove(path)
    }
    fn create_dir(&mut self, dir: &Path) -> Result<()> {
        self.disk.create_dir(dir)
    }
    fn list(&mut self, dir: &Path) -> Result<Vec<std::path::PathBuf>> {
        self.disk.list(dir)
    }
}

#[test]
fn a_backup_that_may_only_be_read_comes_back() {
    let mut from = Guarded::default();
    let v = Vault::new(&mut from.disk, "v");
    v.put(&mut from.disk, 1, b"one", vec![], NOW);
    v.back_up(&mut from.disk, 20260101, NOW);
    from.read_only = true;
    let folder = v.folder();
    let list = lists(&mut from, &folder).unwrap().pop().unwrap();
    let backup = Backup::read(&mut from, &list).unwrap();
    let l = Layout::new(Path::new("new"), Path::new("anchors"), &v.u.header.vault());
    let mut to = MemDisk::default();
    backup
        .restore(&mut from, &folder, 0, &v.u, &mut to, &l, true)
        .unwrap();
    assert_eq!(contents(&mut to, &l, &v.u), [(1, b"one".to_vec())]);
}

#[test]
fn only_the_one_with_the_lock_writes_and_clears() {
    let mut disk = Guarded::default();
    let v = Vault::new(&mut disk.disk, "v");
    let folder = v.folder();
    let back_up = |disk: &mut Guarded, now: u64| {
        let place = Path::new(PLACE);
        fastnotes_vault::backup::back_up(disk, place, &v.source(), &[], 20260101, now, false)
    };
    disk.lock = Some(ErrorKind::Locked);
    assert_eq!(back_up(&mut disk, NOW).unwrap_err().kind, ErrorKind::Locked);
    assert!(disk.list(&folder).unwrap().is_empty());
    assert!(pool(&mut disk.disk, &folder).is_empty());

    // Where nothing can be locked, backups are made and nothing is cleared.
    disk.lock = Some(ErrorKind::Io);
    let unfinished = folder.join(format!("20260101-{NOW:016x}.new"));
    disk.disk.put(&unfinished, b"half".to_vec());
    for _ in 0..2 {
        let done = back_up(&mut disk, NOW).unwrap();
        assert!(!done.cleared && done.no_lock);
    }
    assert_eq!(lists(&mut disk, &folder).unwrap().len(), 2);
    assert_eq!(disk.disk.bytes(&unfinished).unwrap(), b"half");

    disk.lock = None;
    let done = back_up(&mut disk, NOW + 2).unwrap();
    assert!(done.cleared && !done.no_lock);
    assert_eq!(lists(&mut disk, &folder).unwrap().len(), 1);
    assert!(disk.disk.bytes(&unfinished).is_none());
}

#[test]
fn a_share_without_locks_keeps_another_writers_pool_file() {
    let mut disk = Guarded::default();
    let v = Vault::new(&mut disk.disk, "v");
    v.put(&mut disk.disk, 1, b"one", vec![], NOW);
    v.back_up(&mut disk.disk, 20260101, NOW);
    let path = pool(&mut disk.disk, &v.folder()).remove(0);
    let good = disk.disk.bytes(&path).unwrap().to_vec();
    disk.disk.remove(&path).unwrap();
    let other = path.with_extension("new");
    disk.disk.put(&other, b"not finished".to_vec());
    disk.lock = Some(ErrorKind::Io);
    let made = back_up(
        &mut disk,
        Path::new(PLACE),
        &v.source(),
        &[],
        20260101,
        NOW + 1,
        false,
    )
    .unwrap();
    assert!(made.no_lock && !made.cleared);
    assert_eq!(disk.disk.bytes(&other).unwrap(), b"not finished");
    assert_eq!(disk.disk.bytes(&path).unwrap(), good);
}

#[test]
fn a_share_without_locks_never_moves_a_repaired_pool_file_away() {
    let mut disk = Guarded::default();
    let v = Vault::new(&mut disk.disk, "v");
    v.put(&mut disk.disk, 1, b"one", vec![], NOW);
    v.back_up(&mut disk.disk, 20260101, NOW);
    let path = pool(&mut disk.disk, &v.folder()).remove(0);
    let good = disk.disk.bytes(&path).unwrap().to_vec();
    disk.disk.put(&path, b"broken".to_vec());
    disk.disk
        .put(&path.with_extension("bad"), b"older".to_vec());
    disk.lock = Some(ErrorKind::Io);
    disk.competing_repair = Some(good.clone());
    let made = back_up(
        &mut disk,
        Path::new(PLACE),
        &v.source(),
        &[],
        20260101,
        NOW + 1,
        false,
    );
    assert_eq!(disk.disk.bytes(&path), Some(good.as_slice()));
    let made = made.unwrap();
    assert!(made.no_lock && !made.cleared && made.repaired == 1);
    assert_eq!(
        disk.disk.bytes(&path.with_extension("bad")).unwrap(),
        b"older"
    );
    assert_eq!(
        disk.disk.bytes(&path.with_extension("bad1")).unwrap(),
        b"broken"
    );
}

const PASSWORD: &str = "a long enough password";

/// Thirty lists of one personal vault, all with the same header.
fn thirty() -> (MemDisk, Vec<Backup>, RecoveryKey) {
    let mut disk = MemDisk::default();
    let (u, recovery) =
        new_personal(PASSWORD, Argon2Params::MINIMUM, 8 << 30, &mut SystemRng).unwrap();
    let l = Layout::new(Path::new("v"), Path::new("anchors"), &u.header.vault());
    create(&mut disk, &l, &u, NOW, &mut SystemRng).unwrap();
    let v = Vault { u, l };
    for day in 0..30 {
        v.back_up(&mut disk, 20260101 + day, NOW + u64::from(day) * DAY);
    }
    let lists = lists(&mut disk, &v.folder()).unwrap();
    let read = lists.iter().map(|list| Backup::read(&mut disk, list));
    let read: Vec<Backup> = read.map(Result::unwrap).collect();
    assert_eq!(read.len(), 30);
    (disk, read, recovery)
}

#[test]
fn a_secret_is_derived_once_for_lists_with_the_same_header() {
    let (_, lists, recovery) = thirty();
    let mut wrong = Tries::new(Opener::Password("some other password", 8 << 30));
    for backup in &lists {
        let refused = wrong.unlock(backup, 20).unwrap_err();
        assert_eq!(refused.kind, ErrorKind::WrongSecretOrDamaged);
    }
    assert_eq!(wrong.derived(), 1);
    for with in [
        Opener::Password(PASSWORD, 8 << 30),
        Opener::Recovery(&recovery),
    ] {
        let mut right = Tries::new(with);
        for backup in &lists {
            backup.verify(&right.unlock(backup, 20).unwrap()).unwrap();
        }
        assert_eq!(right.derived(), 1);
    }
    let mut none = Tries::new(Opener::Password(PASSWORD, 8 << 30));
    assert!(none.unlock(&lists[0], 0).is_err());
    assert_eq!(none.derived(), 0);
}

#[test]
fn a_list_that_does_not_verify_is_not_opened_and_the_next_one_needs_no_derivation() {
    let (mut disk, lists_read, _) = thirty();
    let vault = lists_read[0].vaults().unwrap()[0].0;
    let folder = folder(Path::new(PLACE), &vault);
    let path = lists(&mut disk, &folder).unwrap().pop().unwrap();
    let mut bytes = disk.bytes(&path).unwrap().to_vec();
    *bytes.last_mut().unwrap() ^= 1;
    disk.put(&path, bytes);
    let bad = Backup::read(&mut disk, &path).unwrap();
    let mut tries = Tries::new(Opener::Password(PASSWORD, 8 << 30));
    // Both the first time and from what is remembered.
    for _ in 0..2 {
        assert_eq!(tries.unlock(&bad, 20).unwrap_err().kind, ErrorKind::Damaged);
    }
    tries.unlock(&lists_read[0], 20).unwrap();
    assert_eq!(tries.derived(), 1);
}

/// Backs up one vault whose records need these attachments.
fn needing(disk: &mut MemDisk, v: &Vault, needed: &[Id], day: u32, now: u64) -> Done {
    let known = Attachments {
        needed: needed.iter().copied().collect(),
        ..Attachments::default()
    };
    let source = Source {
        attachments: &known,
        ..v.source()
    };
    let place = Path::new(PLACE);
    fastnotes_vault::backup::back_up(disk, place, &source, &[], day, now, false).unwrap()
}

fn flip(disk: &mut MemDisk, path: &Path, at: usize) {
    let mut bytes = disk.bytes(path).unwrap().to_vec();
    bytes[at] ^= 1;
    disk.put(path, bytes);
}

#[test]
fn a_second_backup_in_the_same_millisecond_cannot_replace_a_good_copy() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let file = attachment::add(&mut disk, &v.l, &v.u, &mut &b"good"[..], &mut SystemRng).unwrap();
    v.put(&mut disk, 1, b"note", vec![file.id], NOW);
    let needed = [file.id];
    assert!(needing(&mut disk, &v, &needed, 20260101, NOW).cleared);
    let first = lists(&mut disk, &v.folder()).unwrap().remove(0);
    let bytes = disk.bytes(&first).unwrap().to_vec();
    disk.remove(&attachment::path(&v.l, &file.id)).unwrap();
    let done = needing(&mut disk, &v, &needed, 20260101, NOW);
    assert_eq!((done.damaged, done.cleared), (1, false));
    let made = lists(&mut disk, &v.folder()).unwrap();
    assert_eq!(made.len(), 2);
    assert_eq!(disk.bytes(&first).unwrap(), bytes);
    let second = Backup::read(&mut disk, &made[1]).unwrap();
    second.verify(&v.u).unwrap();
    assert_eq!((second.day, second.time_ms), (20260101, NOW + 1));
    let backup = Backup::read(&mut disk, &first).unwrap();
    backup.verify(&v.u).unwrap();
    let mut from = disk.clone();
    backup
        .restore_attachment(&mut from, &v.folder(), 0, &file.id, &mut disk, &v.l, &v.u)
        .unwrap();
    let back = attachment::Attachment::open(&mut disk, &v.l, &v.u, &file).unwrap();
    assert_eq!(*back.chunk(&mut disk, 0).unwrap(), b"good");
}

#[test]
fn a_list_collision_cannot_cross_a_second_or_wrap_the_clock() {
    for (time, kind) in [
        (NOW + 999, ErrorKind::Exists),
        (u64::MAX, ErrorKind::Overflow),
    ] {
        let mut disk = MemDisk::default();
        let v = Vault::new(&mut disk, "v");
        v.back_up(&mut disk, 20260101, time);
        let first = lists(&mut disk, &v.folder()).unwrap().remove(0);
        let bytes = disk.bytes(&first).unwrap().to_vec();
        let place = Path::new(PLACE);
        let done = back_up(&mut disk, place, &v.source(), &[], 20260101, time, false);
        assert_eq!(done.unwrap_err().kind, kind);
        assert_eq!(disk.bytes(&first).unwrap(), bytes);
        assert_eq!(disk.list(&v.folder()).unwrap(), [first]);
    }
}

#[test]
fn a_damaged_or_missing_attachment_keeps_old_backups() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    // Several chunks, so that a piece read does not end where one does.
    let clear = vec![7u8; 2 * attachment::CHUNK + 100];
    let file = attachment::add(&mut disk, &v.l, &v.u, &mut &clear[..], &mut SystemRng).unwrap();
    let empty = attachment::add(&mut disk, &v.l, &v.u, &mut &b""[..], &mut SystemRng).unwrap();
    v.put(&mut disk, 1, b"note", vec![file.id, empty.id], NOW);
    let needed = [file.id, empty.id];
    let good = needing(&mut disk, &v, &needed, 20260101, NOW);
    assert!(good.cleared && good.damaged == 0);

    let path = attachment::path(&v.l, &file.id);
    let whole = disk.bytes(&path).unwrap().to_vec();
    let chunk = attachment::CHUNK + 16;
    // The header, each chunk, and a file cut where a chunk ends or grown.
    for at in [0, 6, 10, 30, 50, 70, 70 + chunk, whole.len() - 1] {
        flip(&mut disk, &path, at);
        let done = needing(&mut disk, &v, &needed, 20260101, NOW + 1);
        assert_eq!((done.damaged, done.cleared), (1, false), "{at}");
        disk.put(&path, whole.clone());
    }
    let header = whole.len() - clear.len() - 3 * 16;
    for len in [0, header, header + chunk, header + 2 * chunk] {
        disk.put(&path, whole[..len].to_vec());
        let done = needing(&mut disk, &v, &needed, 20260101, NOW + 2);
        assert_eq!((done.damaged, done.cleared), (1, false), "{len}");
    }
    disk.remove(&path).unwrap();
    let done = needing(&mut disk, &v, &needed, 20260101, NOW + 3);
    assert_eq!((done.damaged, done.cleared), (1, false));
    // One that nothing needs is not missed.
    assert!(needing(&mut disk, &v, &needed[1..], 20260101, NOW + 4).cleared);
    disk.put(&path, whole);
    let mended = needing(&mut disk, &v, &needed, 20260101, NOW + 5);
    assert!(mended.cleared && mended.damaged == 0);
}

#[test]
fn the_good_attachment_stays_in_the_old_backups() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let file = attachment::add(&mut disk, &v.l, &v.u, &mut &b"good"[..], &mut SystemRng).unwrap();
    v.put(&mut disk, 1, b"note", vec![file.id], NOW);
    needing(&mut disk, &v, &[file.id], 20260101, NOW);
    let path = attachment::path(&v.l, &file.id);
    let last = disk.bytes(&path).unwrap().len() - 1;
    flip(&mut disk, &path, last);
    for i in 1..=DAYS as u32 + 3 {
        let now = NOW + u64::from(i) * DAY;
        assert!(!needing(&mut disk, &v, &[file.id], 20260101 + i, now).cleared);
    }
    let first = lists(&mut disk, &v.folder()).unwrap().remove(0);
    let backup = Backup::read(&mut disk, &first).unwrap();
    disk.remove(&path).unwrap();
    let mut from = disk.clone();
    backup
        .restore_attachment(&mut from, &v.folder(), 0, &file.id, &mut disk, &v.l, &v.u)
        .unwrap();
    let back = attachment::Attachment::open(&mut disk, &v.l, &v.u, &file).unwrap();
    assert_eq!(*back.chunk(&mut disk, 0).unwrap(), b"good");
}

#[test]
fn attachments_with_their_own_keys_are_checked_where_the_key_is_known() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "t");
    let (space, id, key) = ([3; 16], [4; 16], [5; 32]);
    let shared = attachment::Shared {
        space: &space,
        id: &id,
        key: &key,
    };
    let file = shared.seal(b"theirs", &mut SystemRng).unwrap();
    attachment::put(&mut disk, &v.l, &id, &file).unwrap();
    let key = attachment::OtherKey {
        space,
        key: Zeroizing::new(key),
    };
    let known = Attachments {
        keys: [(id, key)].into(),
        ..Attachments::default()
    };
    let back_up = |disk: &mut MemDisk, known: &Attachments, now| {
        let source = Source {
            attachments: known,
            ..v.source()
        };
        let place = Path::new(PLACE);
        fastnotes_vault::backup::back_up(disk, place, &source, &[], 20260101, now, false).unwrap()
    };
    assert!(back_up(&mut disk, &known, NOW).cleared);
    let path = attachment::path(&v.l, &id);
    flip(&mut disk, &path, file.len() - 1);
    let done = back_up(&mut disk, &known, NOW + 1);
    assert_eq!((done.damaged, done.cleared), (1, false));
    // Without the key nothing can be said about it.
    let done = back_up(&mut disk, Attachments::NONE, NOW + 2);
    assert!(done.cleared);
    assert_eq!((done.damaged, done.unchecked), (0, 1));
    flip(&mut disk, &path, file.len() - 1);
    let done = back_up(&mut disk, &known, NOW + 3);
    assert_eq!((done.damaged, done.unchecked), (0, 0));
}

#[test]
fn a_backup_that_lacks_a_vault_clears_nothing() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let place = Path::new(PLACE);
    for i in 0..=DAYS as u32 {
        let now = NOW + u64::from(i) * DAY;
        let day = 20260101 + i;
        let done =
            fastnotes_vault::backup::back_up(&mut disk, place, &v.source(), &[], day, now, true)
                .unwrap();
        assert!(done.incomplete && !done.cleared);
    }
    assert_eq!(lists(&mut disk, &v.folder()).unwrap().len(), DAYS + 1);
}

#[test]
fn nothing_is_restored_over_a_file_outside_that_is_too_long_to_put_back() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    v.put(&mut disk, 1, b"one", vec![], NOW);
    v.back_up(&mut disk, 20260101, NOW);
    let list = lists(&mut disk, &v.folder()).unwrap().pop().unwrap();
    let backup = Backup::read(&mut disk, &list).unwrap();
    let l = Layout::new(Path::new("new"), Path::new("anchors"), &v.u.header.vault());
    for path in [&l.header.outside, &l.mark] {
        let mut other = MemDisk::default();
        other.put(path, vec![7; 4096]);
        let folder = v.folder();
        let done = backup.restore(&mut disk, &folder, 0, &v.u, &mut other, &l, true);
        assert_eq!(done.unwrap_err().kind, ErrorKind::Damaged);
        assert_eq!(other.bytes(path), Some(&[7u8; 4096][..]));
        assert!(other.list(&l.live).unwrap().is_empty());
        assert!(other.bytes(&l.header.first).is_none());
    }
}

#[test]
fn only_a_file_that_opens_takes_the_place_of_an_attachment() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let file = attachment::add(&mut disk, &v.l, &v.u, &mut &b"a file"[..], &mut SystemRng).unwrap();
    v.put(&mut disk, 1, b"note", vec![file.id], NOW);
    let path = attachment::path(&v.l, &file.id);
    let whole = disk.bytes(&path).unwrap().to_vec();
    let mut spoiled = whole.clone();
    *spoiled.last_mut().unwrap() ^= 1;
    let mut other = whole.clone();
    other.truncate(whole.len() - 1);
    // One backup of the good file, and one made while it was damaged.
    v.back_up(&mut disk, 20260101, NOW);
    disk.put(&path, spoiled.clone());
    v.back_up(&mut disk, 20260102, NOW + DAY);
    let found = lists(&mut disk, &v.folder()).unwrap();
    let good = Backup::read(&mut disk, &found[0]).unwrap();
    let bad = Backup::read(&mut disk, &found[1]).unwrap();
    let fetch = |disk: &mut MemDisk, backup: &Backup| {
        let mut from = disk.clone();
        backup.restore_attachment(&mut from, &v.folder(), 0, &file.id, disk, &v.l, &v.u)
    };
    let beside = |disk: &mut MemDisk| disk.list(path.parent().unwrap()).unwrap().len();

    disk.put(&path, whole.clone());
    fetch(&mut disk, &bad).unwrap();
    assert_eq!(
        (beside(&mut disk), disk.bytes(&path)),
        (1, Some(&whole[..]))
    );

    disk.put(&path, other.clone());
    assert_eq!(fetch(&mut disk, &bad).unwrap_err().kind, ErrorKind::Damaged);
    assert_eq!(
        (beside(&mut disk), disk.bytes(&path)),
        (1, Some(&other[..]))
    );

    disk.remove(&path).unwrap();
    assert_eq!(fetch(&mut disk, &bad).unwrap_err().kind, ErrorKind::Damaged);
    assert_eq!((beside(&mut disk), disk.bytes(&path)), (0, None));

    disk.put(&path, other);
    fetch(&mut disk, &good).unwrap();
    assert_eq!(
        (beside(&mut disk), disk.bytes(&path)),
        (2, Some(&whole[..]))
    );
}

fn compacted(disk: &mut MemDisk, v: &Vault) {
    let at = open(disk, &v.l, &v.u).unwrap().position;
    let task = Task {
        purge: &[],
        all_history: true,
    };
    compact(disk, &v.l, &v.u, &at, task, NOW, &mut SystemRng, &|| false).unwrap();
}

#[test]
fn a_duplicate_attachment_in_another_folder_does_not_prevent_restore() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let file = attachment::add(&mut disk, &v.l, &v.u, &mut &b"keep"[..], &mut SystemRng).unwrap();
    v.put(&mut disk, 1, b"note", vec![file.id], NOW);
    assert!(needing(&mut disk, &v, &[file.id], 20260101, NOW).cleared);
    let path = attachment::path(&v.l, &file.id);
    let wrong =
        v.l.attachments
            .join(format!("{:02x}", file.id[0] ^ 1))
            .join(path.file_name().unwrap());
    disk.put(&wrong, disk.bytes(&path).unwrap().to_vec());
    let made = needing(&mut disk, &v, &[file.id], 20260101, NOW + 1);
    let all = lists(&mut disk, &v.folder()).unwrap();
    let backup = Backup::read(&mut disk, all.last().unwrap()).unwrap();
    let mut other = MemDisk::default();
    let l = Layout::new(Path::new("new"), Path::new("anchors"), &v.u.header.vault());
    backup
        .restore(&mut disk, &v.folder(), 0, &v.u, &mut other, &l, true)
        .unwrap();
    let restored = attachment::Attachment::open(&mut other, &l, &v.u, &file).unwrap();
    assert_eq!(*restored.chunk(&mut other, 0).unwrap(), b"keep");
    assert_eq!((made.damaged, made.cleared, all.len()), (1, false, 2));
}

#[test]
fn missing_history_does_not_hide_a_missing_attachment() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let file = attachment::add(&mut disk, &v.l, &v.u, &mut &b"a file"[..], &mut SystemRng).unwrap();
    v.put(&mut disk, 1, b"one", vec![], NOW);
    v.put(&mut disk, 1, b"two", vec![file.id], NOW);
    compacted(&mut disk, &v);
    let history = disk.list(&v.l.hist).unwrap().remove(0);
    disk.remove(&history).unwrap();
    flip(&mut disk, &attachment::path(&v.l, &file.id), 0);
    let damaged = needing(&mut disk, &v, &[file.id], 20260101, NOW);
    assert!(damaged.raw && !damaged.cleared);
    assert_eq!(damaged.damaged, 1);
    disk.remove(&attachment::path(&v.l, &file.id)).unwrap();
    let done = needing(&mut disk, &v, &[file.id], 20260101, NOW + 1);
    assert!(done.raw && !done.cleared);
    assert_eq!(done.damaged, 1);
}

#[test]
fn a_damaged_file_of_older_versions_is_copied_told_and_clears_nothing() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    v.put(&mut disk, 1, b"one", vec![], NOW);
    v.put(&mut disk, 1, b"two", vec![], NOW);
    compacted(&mut disk, &v);
    let good = v.back_up(&mut disk, 20260101, NOW);
    assert_eq!((good.damaged, good.cleared), (0, true));
    let first = lists(&mut disk, &v.folder()).unwrap().remove(0);

    let hist = disk.list(&v.l.hist).unwrap().remove(0);
    let len = disk.bytes(&hist).unwrap().len();
    // A record of the history, and the Commit after it.
    for at in [8192 + 50, len - 1] {
        let whole = disk.bytes(&hist).unwrap().to_vec();
        flip(&mut disk, &hist, at);
        // Also the next time, when the pool has it already.
        for now in [NOW + 1, NOW + 2] {
            let done = v.back_up(&mut disk, 20260101, now);
            assert_eq!((done.damaged, done.cleared), (1, false), "{at}");
        }
        assert!(lists(&mut disk, &v.folder()).unwrap().contains(&first));
        disk.put(&hist, whole);
    }
    // What follows the listed length is not part of it.
    let mut longer = disk.bytes(&hist).unwrap().to_vec();
    longer.extend([0; 10]);
    disk.put(&hist, longer);
    assert_eq!(v.back_up(&mut disk, 20260102, NOW + DAY).damaged, 0);
}

#[test]
fn an_attachment_that_is_damaged_here_and_in_the_backup_is_not_taken_as_whole() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let file = attachment::add(&mut disk, &v.l, &v.u, &mut &b"a file"[..], &mut SystemRng).unwrap();
    v.put(&mut disk, 1, b"note", vec![file.id], NOW);
    let path = attachment::path(&v.l, &file.id);
    let mut spoiled = disk.bytes(&path).unwrap().to_vec();
    *spoiled.last_mut().unwrap() ^= 1;
    disk.put(&path, spoiled.clone());
    v.back_up(&mut disk, 20260101, NOW);
    let list = lists(&mut disk, &v.folder()).unwrap().pop().unwrap();
    let backup = Backup::read(&mut disk, &list).unwrap();
    let mut from = disk.clone();
    let done =
        backup.restore_attachment(&mut from, &v.folder(), 0, &file.id, &mut disk, &v.l, &v.u);
    assert_eq!(done.unwrap_err().kind, ErrorKind::Damaged);
    let beside = disk.list(path.parent().unwrap()).unwrap();
    assert_eq!(beside, std::slice::from_ref(&path));
    assert_eq!(disk.bytes(&path), Some(&spoiled[..]));
}
