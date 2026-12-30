//! Single files that fail, and what is kept or written again then.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use fastnotes_vault::attachment;
use fastnotes_vault::backup::{back_up, folder, lists, Attachments, Backup, Done, Source};
use fastnotes_vault::compact::{compact, read_older, Task};
use fastnotes_vault::disk::{Disk, Fault, MemDisk};
use fastnotes_vault::env::{Clock, SystemRng};
use fastnotes_vault::header::{
    catch_up, change_password, new_personal, new_team, open_with_password, Unlocked,
};
use fastnotes_vault::keys::Argon2Params;
use fastnotes_vault::open::{create, open, save_mark, unlock_for_rescue, Layout, Opened};
use fastnotes_vault::segment::{read_segment_header, Record, RecordKind, SECOND_COPY};
use fastnotes_vault::writer::Writer;
use fastnotes_vault::{ErrorKind, Id, Result};
use zeroize::Zeroizing;

const NOW: u64 = 1_767_225_600_000;
const DAY: u64 = 24 * 3600 * 1000;
const PLACE: &str = "backups";
const PASSWORD: &str = "a long enough password";
const OTHER: &str = "another long password";
const RAM: u64 = 8 << 30;

struct At(u64);
impl Clock for At {
    fn now_ms(&self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Open,
    OpenToRead,
    Read(u64),
    Write,
    SyncDir,
    Remove,
    Rename,
    List,
    Create,
}

/// What an operation on a path is to fail with, if at all.
type Rule = Box<dyn FnMut(&mut MemDisk, Op, &Path) -> Option<ErrorKind>>;

struct Faulty {
    disk: MemDisk,
    rule: Rule,
    synced: Vec<PathBuf>,
    // A file can shrink between the length query and the first read.
    extra_length: u64,
    // Short reads at this offset after the given number of successful reads there.
    short_read: Option<(u64, usize)>,
}

impl Faulty {
    fn new(disk: MemDisk) -> Self {
        Faulty {
            disk,
            rule: Box::new(|_, _, _| None),
            synced: Vec::new(),
            extra_length: 0,
            short_read: None,
        }
    }

    fn rule(&mut self, rule: impl FnMut(&mut MemDisk, Op, &Path) -> Option<ErrorKind> + 'static) {
        self.rule = Box::new(rule);
    }

    fn check(&mut self, op: Op, path: &Path) -> Result<()> {
        match (self.rule)(&mut self.disk, op, path) {
            Some(kind) => Err(kind.into()),
            None => Ok(()),
        }
    }
}

impl Disk for Faulty {
    type File = (usize, PathBuf);
    type Lock = ();

    fn lock(&mut self, _: &Path) -> Result<()> {
        Ok(())
    }
    fn create_new(&mut self, path: &Path) -> Result<Self::File> {
        self.check(Op::Create, path)?;
        Ok((self.disk.create_new(path)?, path.to_path_buf()))
    }
    fn open(&mut self, path: &Path) -> Result<Self::File> {
        self.check(Op::Open, path)?;
        Ok((self.disk.open(path)?, path.to_path_buf()))
    }
    fn open_to_read(&mut self, path: &Path) -> Result<Self::File> {
        self.check(Op::OpenToRead, path)?;
        Ok((self.disk.open(path)?, path.to_path_buf()))
    }
    fn read_at(&mut self, file: &Self::File, at: u64, out: &mut [u8]) -> Result<usize> {
        self.check(Op::Read(at), &file.1)?;
        if let Some((offset, skip)) = &mut self.short_read {
            if *offset == at {
                if *skip == 0 {
                    let half = out.len() / 2;
                    return self.disk.read_at(&file.0, at, &mut out[..half]);
                }
                *skip -= 1;
            }
        }
        self.disk.read_at(&file.0, at, out)
    }
    fn write_at(&mut self, file: &Self::File, at: u64, data: &[u8]) -> Result<()> {
        self.check(Op::Write, &file.1)?;
        self.disk.write_at(&file.0, at, data)
    }
    fn len(&mut self, file: &Self::File) -> Result<u64> {
        Ok(self.disk.len(&file.0)? + self.extra_length)
    }
    fn sync_file(&mut self, file: &Self::File) -> Result<()> {
        self.disk.sync_file(&file.0)
    }
    fn sync_dir(&mut self, dir: &Path) -> Result<()> {
        self.check(Op::SyncDir, dir)?;
        self.synced.push(dir.to_path_buf());
        self.disk.sync_dir(dir)
    }
    fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
        self.check(Op::Rename, from)?;
        self.disk.rename(from, to)
    }
    fn remove(&mut self, path: &Path) -> Result<()> {
        self.check(Op::Remove, path)?;
        self.disk.remove(path)
    }
    fn create_dir(&mut self, dir: &Path) -> Result<()> {
        self.disk.create_dir(dir)
    }
    fn list(&mut self, dir: &Path) -> Result<Vec<PathBuf>> {
        self.check(Op::List, dir)?;
        self.disk.list(dir)
    }
}

struct Vault {
    u: Unlocked,
    l: Layout,
}

impl Vault {
    fn at(disk: &mut MemDisk, root: &str, u: Unlocked) -> Vault {
        let l = Layout::new(Path::new(root), Path::new("anchors"), &u.header.vault());
        create(disk, &l, &u, NOW, &mut SystemRng).unwrap();
        Vault { u, l }
    }

    fn new(disk: &mut MemDisk, root: &str) -> Vault {
        Vault::at(disk, root, new_team(&mut SystemRng).unwrap())
    }

    fn personal(disk: &mut MemDisk, root: &str) -> Vault {
        let params = Argon2Params::MINIMUM;
        let (u, _) = new_personal(PASSWORD, params, RAM, &mut SystemRng).unwrap();
        Vault::at(disk, root, u)
    }

    fn writer(&self, disk: &mut MemDisk) -> (Opened, Writer<usize>) {
        let mut opened = open(disk, &self.l, &self.u).unwrap();
        let writer = opened
            .start_writing(disk, &self.l, &self.u, false, NOW)
            .unwrap();
        (opened, writer)
    }

    fn put(&self, disk: &mut MemDisk, object: u8, content: &[u8], attachments: Vec<Id>) {
        let (_, mut w) = self.writer(disk);
        let record = record(object, content, attachments);
        w.commit(disk, &self.u.key, &[record], &At(NOW), &mut SystemRng)
            .unwrap();
        save_mark(disk, &self.l, &self.u, &w.position()).unwrap();
    }

    fn compact<D: Disk>(&self, disk: &mut D, purge: &[Id]) -> fastnotes_vault::compact::Compacted {
        let at = open(disk, &self.l, &self.u).unwrap().position;
        let task = Task {
            purge,
            all_history: true,
        };
        compact(
            disk,
            &self.l,
            &self.u,
            &at,
            task,
            NOW,
            &mut SystemRng,
            &|| false,
        )
        .unwrap()
    }

    fn source(&self) -> Source<'_> {
        Source {
            layout: &self.l,
            unlocked: &self.u,
            attachments: Attachments::NONE,
        }
    }

    fn back_up<D: Disk>(&self, disk: &mut D, teams: &[Source<'_>], day: u32) -> Result<Done> {
        let place = Path::new(PLACE);
        back_up(disk, place, &self.source(), teams, day, NOW, false)
    }

    fn folder(&self) -> PathBuf {
        folder(Path::new(PLACE), &self.u.header.vault())
    }

    fn last(&self, disk: &mut MemDisk) -> Backup {
        let list = lists(disk, &self.folder()).unwrap().pop().unwrap();
        let backup = Backup::read(disk, &list).unwrap();
        backup.verify(&self.u).unwrap();
        backup
    }

    /// The latest backup restored elsewhere, and opened.
    fn restored(&self, disk: &mut MemDisk) -> (MemDisk, Layout, Opened) {
        let backup = self.last(disk);
        let mut to = MemDisk::default();
        let l = Layout::new(
            Path::new("new"),
            Path::new("anchors"),
            &self.u.header.vault(),
        );
        backup
            .restore(disk, &self.folder(), 0, &self.u, &mut to, &l, true)
            .unwrap();
        let opened = open(&mut to, &l, &self.u).unwrap();
        (to, l, opened)
    }
}

fn record(object: u8, content: &[u8], attachments: Vec<Id>) -> Record {
    Record {
        kind: RecordKind::Put,
        object: [object; 16],
        object_generation: 1,
        time_ms: NOW,
        version: None,
        attachments,
        content: Zeroizing::new(content.to_vec()),
    }
}

fn contents(opened: &Opened) -> Vec<Vec<u8>> {
    let objects = opened.objects.values();
    objects.map(|r| r.content.to_vec()).collect()
}

fn files(disk: &mut MemDisk, dir: &Path) -> Vec<PathBuf> {
    disk.list(dir).unwrap()
}

/// Where the writer is writing.
fn segment_path(l: &Layout, w: &Writer<usize>) -> PathBuf {
    let name = w.position().segment.map(|b| format!("{b:02x}")).concat();
    l.live.join(format!("{name}.fns"))
}

/// A vault with two older versions in `hist/` and one attachment.
fn with_history(disk: &mut MemDisk, v: &Vault) -> Id {
    let file = attachment::add(disk, &v.l, &v.u, &mut &b"a file"[..], &mut SystemRng).unwrap();
    v.put(disk, 1, b"one", vec![file.id]);
    v.put(disk, 1, b"two", vec![file.id]);
    v.compact(disk, &[]);
    assert!(!files(disk, &v.l.hist).is_empty());
    file.id
}

#[test]
fn a_file_header_copy_that_cannot_be_read_leaves_the_other() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let segment = files(&mut disk, &v.l.live).remove(0);
    let mut disk = Faulty::new(disk);
    let vault = v.u.header.vault();
    let header = |disk: &mut Faulty| read_segment_header(disk, &segment, &v.u.key, &vault);
    disk.rule(|_, op, _| (op == Op::Read(0)).then_some(ErrorKind::Io));
    header(&mut disk).unwrap();
    disk.rule(|_, op, _| matches!(op, Op::Read(_)).then_some(ErrorKind::Io));
    assert_eq!(header(&mut disk).unwrap_err().kind, ErrorKind::Io);
    disk.rule(|_, op, _| (op == Op::Read(0)).then_some(ErrorKind::Cancelled));
    assert_eq!(header(&mut disk).unwrap_err().kind, ErrorKind::Cancelled);
    // One that could be read and does not hold, next to one that could not be read.
    let mut bytes = disk.disk.bytes(&segment).unwrap().to_vec();
    bytes[4096 + 20] ^= 1;
    disk.disk.put(&segment, bytes);
    disk.rule(|_, op, _| (op == Op::Read(0)).then_some(ErrorKind::Io));
    assert_eq!(header(&mut disk).unwrap_err().kind, ErrorKind::Io);
}

#[test]
fn rescue_skips_bad_reads_but_ordinary_replay_reports_them() {
    use fastnotes_vault::segment::{file_name, read_segment, rescue_segment, RECORDS_START};

    let mut disk = MemDisk::default();
    let v = Vault::personal(&mut disk, "source");
    let (_, mut writer) = v.writer(&mut disk);
    let put = [
        record(1, &[7; 12 * 1024], Vec::new()),
        record(2, b"survivor", Vec::new()),
    ];
    writer
        .commit(&mut disk, &v.u.key, &put, &At(NOW), &mut SystemRng)
        .unwrap();
    let path = v.l.live.join(file_name(&writer.position().segment));
    let original = disk.bytes(&path).unwrap().to_vec();
    let id = v.u.header.vault();
    // Fail the large read and its first smaller block, just the prefix,
    // or just the first body. All must allow a later authenticated record.
    for (offset, skip) in [
        (RECORDS_START, 0),
        (RECORDS_START, 1),
        (RECORDS_START + 40, 0),
    ] {
        let mut source = Faulty::new(disk.clone());
        let mut calls = 0;
        source.rule(move |_, op, _| {
            if op == Op::Read(offset) {
                calls += 1;
                return (calls > skip).then_some(ErrorKind::Io);
            }
            None
        });
        let mut ids = Vec::new();
        let scan = rescue_segment(&mut source, &path, &v.u.key, &id, |r| {
            ids.push(r.object);
            Ok(())
        })
        .unwrap();
        assert_eq!(ids, [[2; 16]]);
        assert!(scan.damaged && scan.read_failed && scan.tried <= 4 * original.len() as u64);
        assert_eq!(source.disk.bytes(&path), Some(original.as_slice()));
    }
    let mut bad = original;
    bad[RECORDS_START as usize] ^= 1;
    disk.put(&path, bad);
    let mut source = Faulty::new(disk);
    let mut calls = 0;
    source.rule(move |_, op, _| {
        if op == Op::Read(RECORDS_START) {
            calls += 1;
            return (calls == 2).then_some(ErrorKind::Io);
        }
        None
    });
    let result = read_segment(&mut source, &path, &v.u.key, &id, 0, None);
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::Io));
}

#[test]
fn rescue_keeps_verified_records_before_an_unexpected_end_of_file() {
    use fastnotes_vault::segment::{read_segment, rescue_segment};

    let mut disk = MemDisk::default();
    let v = Vault::personal(&mut disk, "short-read");
    let (_, mut writer) = v.writer(&mut disk);
    let rows = [record(1, b"whole", vec![]), record(2, b"cut", vec![])];
    writer
        .commit(&mut disk, &v.u.key, &rows, &At(NOW), &mut SystemRng)
        .unwrap();
    let path = segment_path(&v.l, &writer);
    let id = v.u.header.vault();
    let bytes = disk.bytes(&path).unwrap().to_vec();
    let start = fastnotes_vault::segment::RECORDS_START as usize;
    for end in [
        start,
        start + rows[0].stored_len() as usize + 2,
        bytes.len(),
    ] {
        let mut source = Faulty::new(disk.clone());
        source.disk.put(&path, bytes[..end].to_vec());
        source.extra_length = (bytes.len() - end) as u64 + 1;
        let mut ids = Vec::new();
        let scan = rescue_segment(&mut source, &path, &v.u.key, &id, |r| {
            ids.push(r.object);
            Ok(())
        })
        .unwrap();
        let count = usize::from(end > start) + usize::from(end == bytes.len());
        assert_eq!(ids, [[1; 16], [2; 16]][..count]);
        assert!(scan.damaged && scan.read_failed && !scan.limited);
        let replay = read_segment(&mut source, &path, &v.u.key, &id, 0, None);
        assert!(matches!(replay, Err(e) if e.kind == ErrorKind::Damaged));
        assert_eq!(source.disk.bytes(&path), Some(&bytes[..end]));
    }
}

#[test]
fn an_early_eof_while_rereading_a_candidate_counts_as_a_read_failure() {
    use fastnotes_vault::segment::{first_transaction, rescue_segment, RECORDS_START};

    let mut disk = MemDisk::default();
    let v = Vault::personal(&mut disk, "candidate-short");
    let (_, mut writer) = v.writer(&mut disk);
    writer
        .commit(
            &mut disk,
            &v.u.key,
            &[record(1, b"candidate", vec![])],
            &At(NOW),
            &mut SystemRng,
        )
        .unwrap();
    let path = segment_path(&v.l, &writer);
    let id = v.u.header.vault();
    for (at, skip) in [(RECORDS_START, 1), (RECORDS_START + 40, 0)] {
        let mut source = Faulty::new(disk.clone());
        source.short_read = Some((at, skip));
        let mut count = 0;
        let scan = rescue_segment(&mut source, &path, &v.u.key, &id, |_| {
            count += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(count, 0);
        assert!(scan.damaged && scan.read_failed && !scan.limited, "{at}");
        assert_eq!(source.disk.bytes(&path), disk.bytes(&path));
        // Ordinary replay still treats a short prefix/body as damaged.
        source.short_read = Some((at, 0));
        assert_eq!(
            first_transaction(&mut source, &path, &v.u.key, &id).unwrap(),
            None
        );
    }
}

#[test]
fn rescue_carries_markers_only_between_adjacent_readable_pages() {
    use fastnotes_vault::segment::{rescue_segment, FILE_HEADER_LEN, RECORDS_START};

    for tail in [false, true] {
        let mut disk = MemDisk::default();
        let v = Vault::personal(&mut disk, "page-read");
        let (_, mut writer) = v.writer(&mut disk);
        let start = if tail {
            FILE_HEADER_LEN + 8
        } else {
            RECORDS_START as usize
        };
        let mut large = record(1, &[], vec![]);
        let len = (start / 4096 + 2) * 4096 - 2 - start - large.stored_len() as usize;
        large.content.resize(len, 7);
        let rows = [large, record(2, b"across two pages", vec![])];
        writer
            .commit(&mut disk, &v.u.key, &rows, &At(NOW), &mut SystemRng)
            .unwrap();
        let live = segment_path(&v.l, &writer);
        let bytes = disk.bytes(&live).unwrap();
        let (path, mut data) = if tail {
            let mut saved = bytes[..FILE_HEADER_LEN].to_vec();
            saved.extend(RECORDS_START.to_le_bytes());
            saved.extend(&bytes[RECORDS_START as usize..]);
            (v.l.recovered.join("saved.tail"), saved)
        } else {
            (live, bytes.to_vec())
        };
        let page = (start / 4096 + 1) * 4096;
        assert_eq!(&data[page + 4094..page + 4098], b"FNR1");
        for gap in [false, true] {
            if gap {
                data.truncate(start);
                data.resize(page + 8192, 0);
                data[page - 2..page].copy_from_slice(b"FN");
                data[page + 4096..page + 4098].copy_from_slice(b"R1");
            }
            let mut source = Faulty::new(disk.clone());
            source.disk.put(&path, data.clone());
            let mut bulk = true;
            source.rule(move |_, op, _| {
                if op == Op::Read(start as u64) && (bulk || !gap) {
                    bulk = false;
                    return Some(ErrorKind::Io);
                }
                (gap && op == Op::Read(page as u64)).then_some(ErrorKind::Io)
            });
            let mut ids = Vec::new();
            let scan = rescue_segment(&mut source, &path, &v.u.key, &v.u.header.vault(), |r| {
                ids.push(r.object);
                Ok(())
            })
            .unwrap();
            assert!(scan.read_failed && scan.damaged);
            if gap {
                assert!(ids.is_empty());
                assert_eq!(scan.tried, 0);
            } else {
                assert_eq!(ids, [[2; 16]]);
            }
            assert_eq!(source.disk.bytes(&path), Some(data.as_slice()));
        }
    }
}

#[test]
fn many_candidates_after_damage_use_up_the_search() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let segment = files(&mut disk, &v.l.live).remove(0);
    let mut bytes = disk.bytes(&segment).unwrap().to_vec();
    bytes.extend(b"FNR1".repeat(4096));
    disk.put(&segment, bytes);
    let opened = open(&mut disk, &v.l, &v.u).unwrap();
    // What could not be looked through counts as later records.
    assert!(!opened.findings.read_only.is_empty());
}

#[test]
fn purged_files_whose_folder_cannot_be_synced_are_reported() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let file = with_history(&mut disk, &v);
    let mut disk = Faulty::new(disk);
    let place = attachment::path(&v.l, &file);
    let dir = place.parent().unwrap().to_path_buf();
    let mut removed = false;
    let (at, of) = (place.clone(), dir.clone());
    disk.rule(move |_, op, path| {
        removed |= op == Op::Remove && path == at;
        (removed && op == Op::SyncDir && path == of).then_some(ErrorKind::Io)
    });
    let done = v.compact(&mut disk, &[[1; 16]]);
    assert_eq!(done.left_behind, [place]);
}

#[test]
fn a_kept_file_that_cannot_be_purged_is_reported() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let file = with_history(&mut disk, &v);
    let aside = attachment::path(&v.l, &file).with_extension("bad");
    disk.put(&aside, vec![1]);
    let mut disk = Faulty::new(disk);
    let at = aside.clone();
    disk.rule(move |_, op, path| (op == Op::Remove && path == at).then_some(ErrorKind::Io));
    let done = v.compact(&mut disk, &[[1; 16]]);
    assert_eq!(done.left_behind, [aside]);
}

#[test]
fn only_damage_makes_the_history_incomplete() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    with_history(&mut disk, &v);
    let hist = files(&mut disk, &v.l.hist).remove(0);
    let mut disk = Faulty::new(disk);
    let at = hist.clone();
    for kind in [ErrorKind::Io, ErrorKind::Cancelled, ErrorKind::OutOfMemory] {
        let at = at.clone();
        disk.rule(move |_, op, path| (matches!(op, Op::Read(_)) && path == at).then_some(kind));
        let read = read_older(&mut disk, &v.l, &v.u);
        assert_eq!(read.unwrap_err().kind, kind);
    }
    disk.rule(|_, _, _| None);
    disk.disk.remove(&hist).unwrap();
    assert!(!read_older(&mut disk, &v.l, &v.u).unwrap().1);
}

#[test]
fn an_old_generation_damaged_in_the_middle_is_put_aside() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let (_, mut w) = v.writer(&mut disk);
    for content in [b"one", b"two", b"six"] {
        let records = [record(1, content, Vec::new())];
        w.commit(&mut disk, &v.u.key, &records, &At(NOW), &mut SystemRng)
            .unwrap();
    }
    save_mark(&mut disk, &v.l, &v.u, &w.position()).unwrap();
    let old = segment_path(&v.l, &w);
    v.compact(&mut disk, &[]);
    // A byte of the second transaction: the third one still holds.
    let mut bytes = disk.bytes(&old).unwrap().to_vec();
    let starts: Vec<usize> = (8192..bytes.len() - 4)
        .filter(|i| &bytes[*i..*i + 4] == b"FNR1")
        .collect();
    bytes[starts[2] + 45] ^= 1;
    disk.put(&old, bytes.clone());
    v.put(&mut disk, 2, b"after", Vec::new());
    assert!(disk.bytes(&old).is_none());
    let kept = files(&mut disk, &v.l.recovered);
    assert!(kept.iter().any(|p| disk.bytes(p) == Some(&bytes[..])));
}

#[test]
fn half_a_saved_tail_does_not_count() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let (_, mut w) = v.writer(&mut disk);
    let records = [record(1, b"one", Vec::new())];
    w.commit(&mut disk, &v.u.key, &records, &At(NOW), &mut SystemRng)
        .unwrap();
    let newest = segment_path(&v.l, &w);
    let mut bytes = disk.bytes(&newest).unwrap().to_vec();
    let tail = vec![9u8; 3 << 20];
    bytes.extend(&tail);
    disk.put(&newest, bytes);
    for n in 0.. {
        let mut disk = disk.clone();
        let mut opened = open(&mut disk, &v.l, &v.u).unwrap();
        disk.fail_at(n, Fault::Stop);
        let done = opened.start_writing(&mut disk, &v.l, &v.u, false, NOW);
        disk.heal();
        if done.is_ok() {
            assert!(n > 10);
            break;
        }
        let mut again = open(&mut disk, &v.l, &v.u).unwrap();
        again
            .start_writing(&mut disk, &v.l, &v.u, false, NOW + 1)
            .unwrap();
        let kept = files(&mut disk, &v.l.recovered);
        assert!(
            kept.iter().any(
                |p| p.extension().unwrap() == "tail" && disk.bytes(p).unwrap().ends_with(&tail)
            ),
            "failing at {n}"
        );
        assert!(kept.iter().all(|p| p.extension().unwrap() == "tail"));
    }
}

#[test]
fn a_new_folder_for_what_is_put_aside_is_synced_into_the_vault() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let newest = files(&mut disk, &v.l.live).remove(0);
    let mut bytes = disk.bytes(&newest).unwrap().to_vec();
    bytes.extend([9u8; 100]);
    disk.put(&newest, bytes);
    let mut disk = Faulty::new(disk);
    let mut opened = open(&mut disk, &v.l, &v.u).unwrap();
    opened
        .start_writing(&mut disk, &v.l, &v.u, false, NOW)
        .unwrap();
    assert!(disk.synced.contains(&v.l.root));
}

fn password_opens(disk: &mut MemDisk, v: &Vault, password: &str) -> Result<Unlocked> {
    open_with_password(disk, &v.l.header, password, RAM)
}

#[test]
fn folder_headers_put_back_to_an_earlier_state_are_asked_about_and_rewritten() {
    let mut disk = MemDisk::default();
    let mut v = Vault::personal(&mut disk, "v");
    let inside = [v.l.header.first.clone(), v.l.header.second.clone()];
    let old = disk.bytes(&inside[0]).unwrap().to_vec();
    let params = Argon2Params::MINIMUM;
    change_password(
        &mut disk,
        &v.l.header,
        &mut v.u,
        OTHER,
        params,
        RAM,
        &mut SystemRng,
    )
    .unwrap();
    for path in &inside {
        disk.put(path, old.clone());
    }
    let unlocked = password_opens(&mut disk, &v, OTHER).unwrap();
    assert!(unlocked.copies.folder_behind && unlocked.copies.behind);
    let mut opened = open(&mut disk, &v.l, &unlocked).unwrap();
    assert!(opened.needs_confirmation(&unlocked));
    let refused = opened.start_writing(&mut disk, &v.l, &unlocked, false, NOW);
    assert_eq!(
        refused.map(|_| ()).unwrap_err().kind,
        ErrorKind::Unconfirmed
    );
    let mut unlocked = unlocked;
    catch_up(&mut disk, &v.l.header, &mut unlocked).unwrap();
    assert!(!unlocked.copies.folder_behind);
    let wrong = password_opens(&mut disk, &v, PASSWORD);
    assert_eq!(wrong.unwrap_err().kind, ErrorKind::WrongSecretOrDamaged);
    password_opens(&mut disk, &v, OTHER).unwrap();
}

#[test]
fn missing_and_damaged_header_copies_are_written_again() {
    let mut disk = MemDisk::default();
    let v = Vault::personal(&mut disk, "v");
    let paths = v.l.header.clone();
    let all = [&paths.first, &paths.second, &paths.outside];
    let whole = disk.bytes(&paths.first).unwrap().to_vec();
    for spoiled in all {
        for bytes in [None, Some(vec![7; 10])] {
            match bytes {
                Some(bytes) => disk.put(spoiled, bytes),
                None => disk.remove(spoiled).unwrap(),
            }
            let mut unlocked = password_opens(&mut disk, &v, PASSWORD).unwrap();
            assert!(unlocked.copies.lacking);
            catch_up(&mut disk, &paths, &mut unlocked).unwrap();
            for path in all {
                assert_eq!(disk.bytes(path), Some(&whole[..]));
            }
        }
    }
    // One of a newer version is left as it is.
    let mut newer = whole.clone();
    newer[4..6].copy_from_slice(&[0xff, 0x7f]);
    disk.put(&paths.second, newer.clone());
    disk.remove(&paths.outside).unwrap();
    let mut unlocked = password_opens(&mut disk, &v, PASSWORD).unwrap();
    catch_up(&mut disk, &paths, &mut unlocked).unwrap();
    assert_eq!(disk.bytes(&paths.second), Some(&newer[..]));
    assert!(disk.bytes(&paths.outside).is_none());
}

/// A personal vault with history and a team vault, each backed up fine once.
fn two_vaults() -> (MemDisk, Vault, Vault, Id) {
    let mut disk = MemDisk::default();
    let personal = Vault::personal(&mut disk, "p");
    let team = Vault::new(&mut disk, "t");
    let file = with_history(&mut disk, &personal);
    team.put(&mut disk, 2, b"ours", Vec::new());
    let done = personal
        .back_up(&mut disk, &[team.source()], 20260101)
        .unwrap();
    assert!(done.cleared);
    (disk, personal, team, file)
}

/// A backup while `rule` is in force.
fn faulted(
    disk: &MemDisk,
    personal: &Vault,
    team: &Vault,
    rule: impl FnMut(&mut MemDisk, Op, &Path) -> Option<ErrorKind> + 'static,
) -> (MemDisk, Result<Done>) {
    let mut faulty = Faulty::new(disk.clone());
    faulty.rule(rule);
    let done = personal.back_up(&mut faulty, &[team.source()], 20260102);
    (faulty.disk, done)
}

fn failing(
    path: PathBuf,
    kind: ErrorKind,
) -> impl FnMut(&mut MemDisk, Op, &Path) -> Option<ErrorKind> {
    move |_, op, at| (matches!(op, Op::Read(_)) && at == path).then_some(kind)
}

#[test]
fn an_attachment_that_cannot_be_read_is_left_out() {
    let (disk, p, t, file) = two_vaults();
    let place = attachment::path(&p.l, &file);
    let rule = failing(place.clone(), ErrorKind::Io);
    let (mut disk, done) = faulted(&disk, &p, &t, rule);
    let done = done.unwrap();
    assert!(done.damaged == 1 && !done.incomplete && !done.cleared);
    let (mut to, l, opened) = p.restored(&mut disk);
    assert_eq!(contents(&opened), [b"two".to_vec()]);
    assert!(to
        .list(attachment::path(&l, &file).parent().unwrap())
        .unwrap()
        .is_empty());
}

#[test]
fn a_history_file_that_cannot_be_read_is_left_out() {
    let (disk, p, t, _) = two_vaults();
    let hist = files(&mut disk.clone(), &p.l.hist).remove(0);
    for open_fails in [false, true] {
        let at = hist.clone();
        let rule = move |_: &mut MemDisk, op, path: &Path| {
            let hit = match op {
                Op::OpenToRead => open_fails,
                Op::Read(_) => true,
                _ => false,
            };
            (hit && path == at).then_some(ErrorKind::Io)
        };
        let (mut disk, done) = faulted(&disk, &p, &t, rule);
        let done = done.unwrap();
        assert!(done.damaged == 1 && !done.incomplete && !done.cleared);
        let (.., opened) = p.restored(&mut disk);
        assert!(opened.findings.history_incomplete && opened.findings.read_only.is_empty());
        assert_eq!(contents(&opened), [b"two".to_vec()]);
    }
}

#[test]
fn a_team_vault_that_cannot_be_read_is_left_out_and_nothing_else_is() {
    let (disk, p, t, _) = two_vaults();
    let live = files(&mut disk.clone(), &t.l.live).pop().unwrap();
    let (mut disk, done) = faulted(&disk, &p, &t, failing(live.clone(), ErrorKind::Io));
    let done = done.unwrap();
    assert!(done.incomplete && !done.cleared);
    assert_eq!(p.last(&mut disk).vaults().unwrap().len(), 1);
    let (.., done) = faulted(&disk, &p, &t, failing(live, ErrorKind::Cancelled));
    assert_eq!(done.unwrap_err().kind, ErrorKind::Cancelled);
}

#[test]
fn what_ends_a_backup() {
    let (disk, p, t, file) = two_vaults();
    let live = files(&mut disk.clone(), &p.l.live).pop().unwrap();
    let (.., done) = faulted(&disk, &p, &t, failing(live, ErrorKind::Io));
    assert_eq!(done.unwrap_err().kind, ErrorKind::Io);
    let place = attachment::path(&p.l, &file);
    let (.., done) = faulted(&disk, &p, &t, failing(place, ErrorKind::Cancelled));
    assert_eq!(done.unwrap_err().kind, ErrorKind::Cancelled);
    // The backup folder cannot be written to.
    let mut changed = disk.clone();
    p.put(&mut changed, 3, b"new", Vec::new());
    let writing = |_: &mut MemDisk, op, path: &Path| {
        (op == Op::Write && path.starts_with(PLACE)).then_some(ErrorKind::Io)
    };
    for team_only in [false, true] {
        let mut changed = changed.clone();
        if team_only {
            t.put(&mut changed, 4, b"more", Vec::new());
        }
        let (.., done) = faulted(&changed, &p, &t, writing);
        assert_eq!(done.unwrap_err().kind, ErrorKind::Io);
    }
}

#[test]
fn saving_during_a_backup_of_a_vault_without_all_its_history() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    with_history(&mut disk, &v);
    v.put(&mut disk, 1, b"three", Vec::new());
    v.compact(&mut disk, &[]);
    // Preparing to write removes what is no longer listed.
    let (_, mut writer) = v.writer(&mut disk);
    let hist = files(&mut disk, &v.l.hist).remove(0);
    disk.remove(&hist).unwrap();
    let mut faulty = Faulty::new(disk);
    let (l, key) = (v.l.clone(), v.u.again());
    let mut lists_of_live = 0;
    let saved = Rc::new(Cell::new(false));
    let flag = saved.clone();
    // Saved after the vault was looked at and before its files are copied.
    faulty.rule(move |disk, op, path| {
        lists_of_live += usize::from(op == Op::List && path == l.live);
        let now = op == Op::List && (path == l.hist || lists_of_live == 2);
        if now && !flag.get() {
            flag.set(true);
            let records = [record(5, b"later", Vec::new())];
            writer
                .commit(disk, &key.key, &records, &At(NOW + DAY), &mut SystemRng)
                .unwrap();
        }
        None
    });
    let done = v.back_up(&mut faulty, &[], 20260101).unwrap();
    assert!(done.raw && !done.cleared);
    assert!(saved.get());
    let source = open(&mut faulty.disk, &v.l, &v.u).unwrap();
    assert!(contents(&source).contains(&b"later".to_vec()));
    let (.., opened) = v.restored(&mut faulty.disk);
    assert_eq!(contents(&opened), [b"three".to_vec()]);
}

#[test]
fn an_attachment_in_place_that_is_not_the_backed_up_one_is_replaced() {
    let (mut disk, p, _, file) = two_vaults();
    let backup = p.last(&mut disk);
    let place = attachment::path(&p.l, &file);
    let whole = disk.bytes(&place).unwrap().to_vec();
    let fetch = |disk: &mut MemDisk| {
        let mut from = disk.clone();
        backup.restore_attachment(&mut from, &p.folder(), 0, &file, disk, &p.l, &p.u)
    };
    for bad in [vec![1; 3], vec![2; 4]] {
        disk.put(&place, bad);
        fetch(&mut disk).unwrap();
        assert_eq!(disk.bytes(&place), Some(&whole[..]));
    }
    // Both that were there are kept.
    let kept = files(&mut disk, place.parent().unwrap());
    for bad in [vec![1u8; 3], vec![2; 4]] {
        assert!(kept.iter().any(|k| disk.bytes(k) == Some(&bad[..])));
    }
    // It stays where it was if the backup cannot give a better one.
    disk.put(&place, vec![3; 5]);
    let pool: Vec<PathBuf> = (0..=255u8)
        .flat_map(|n| files(&mut disk, &p.folder().join("pool").join(format!("{n:02x}"))))
        .collect();
    for path in pool {
        disk.remove(&path).unwrap();
    }
    assert_eq!(fetch(&mut disk).unwrap_err().kind, ErrorKind::NotFound);
    assert_eq!(disk.bytes(&place), Some(&[3u8; 5][..]));
}

#[test]
fn the_backup_just_made_is_kept_whatever_the_clock_said() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    for day in 20260101..=20260131 {
        v.back_up(&mut disk, &[], day).unwrap();
    }
    v.back_up(&mut disk, &[], 20250101).unwrap();
    let kept = lists(&mut disk, &v.folder()).unwrap();
    assert!(kept
        .iter()
        .any(|p| p.to_string_lossy().contains("20250101")));
}

#[test]
fn new_folders_of_backups_and_restores_are_synced_into_their_parents() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let file = with_history(&mut disk, &v);
    let mut faulty = Faulty::new(disk);
    v.back_up(&mut faulty, &[], 20260101).unwrap();
    for dir in [PathBuf::from(PLACE), v.folder(), v.folder().join("pool")] {
        assert!(faulty.synced.contains(&dir), "{dir:?}");
    }
    let backup = v.last(&mut faulty.disk);
    let mut to = Faulty::new(MemDisk::default());
    let l = Layout::new(
        Path::new("n/v"),
        Path::new("n/anchors"),
        &v.u.header.vault(),
    );
    let mut from = faulty.disk.clone();
    backup
        .restore(&mut from, &v.folder(), 0, &v.u, &mut to, &l, true)
        .unwrap();
    let attachments = l.attachments.clone();
    let dir = attachment::path(&l, &file).parent().unwrap().to_path_buf();
    assert!(dir.starts_with(&attachments));
    for dir in [PathBuf::from("n"), l.root.clone(), attachments] {
        assert!(to.synced.contains(&dir), "{dir:?}");
    }
}

#[test]
fn looking_at_a_vault_needs_no_right_to_write() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    with_history(&mut disk, &v);
    let mut disk = Faulty::new(disk);
    disk.rule(|_, op, path| {
        (op == Op::Open && path.extension().is_some()).then_some(ErrorKind::Io)
    });
    let opened = open(&mut disk, &v.l, &v.u).unwrap();
    assert!(!opened.findings.history_incomplete);
    assert!(read_older(&mut disk, &v.l, &v.u).unwrap().1);
}

#[test]
fn a_candidate_that_cannot_be_read_is_not_passed_over() {
    let mut disk = MemDisk::default();
    let v = Vault::new(&mut disk, "v");
    let segment = files(&mut disk, &v.l.live).remove(0);
    let mut bytes = disk.bytes(&segment).unwrap().to_vec();
    // Only the search for later records looks at the second of these.
    let second = bytes.len() as u64 + 4;
    bytes.extend(b"FNR1".repeat(20));
    disk.put(&segment, bytes);
    let mut disk = Faulty::new(disk);
    for kind in [ErrorKind::Io, ErrorKind::Cancelled] {
        disk.rule(move |_, op, _| (op == Op::Read(second)).then_some(kind));
        let opened = open(&mut disk, &v.l, &v.u);
        assert_eq!(opened.map(|_| ()).unwrap_err().kind, kind);
    }
}

#[test]
fn headers_and_attachments_are_read_without_the_right_to_write() {
    let mut disk = MemDisk::default();
    let v = Vault::personal(&mut disk, "v");
    let file = attachment::add(&mut disk, &v.l, &v.u, &mut &b"a file"[..], &mut SystemRng).unwrap();
    let mut disk = Faulty::new(disk);
    disk.rule(|_, op, _| (op == Op::Open).then_some(ErrorKind::Io));
    open_with_password(&mut disk, &v.l.header, PASSWORD, RAM).unwrap();
    let held = attachment::Attachment::open(&mut disk, &v.l, &v.u, &file).unwrap();
    assert_eq!(*held.chunk(&mut disk, 0).unwrap(), b"a file");
    attachment::get(&mut disk, &v.l, &file).unwrap();
}

#[test]
fn a_folder_that_cannot_be_listed_is_counted_and_nothing_is_cleared() {
    let (disk, p, t, file) = two_vaults();
    let folder = attachment::path(&p.l, &file)
        .parent()
        .unwrap()
        .to_path_buf();
    // The attachment that the records need is in there, and is not counted twice.
    let needed = Attachments {
        needed: [file].into(),
        ..Attachments::default()
    };
    let mut faulty = Faulty::new(disk.clone());
    let listed = folder.clone();
    faulty.rule(move |_, op, at| (op == Op::List && at == listed).then_some(ErrorKind::Io));
    let source = Source {
        attachments: &needed,
        ..p.source()
    };
    let place = Path::new(PLACE);
    let done = back_up(
        &mut faulty,
        place,
        &source,
        &[t.source()],
        20260102,
        NOW,
        false,
    );
    let done = done.unwrap();
    assert!(done.damaged == 1 && !done.incomplete && !done.cleared);
    let (.., done) = faulted(&disk, &p, &t, move |_, op, at| {
        (op == Op::List && at == folder).then_some(ErrorKind::Cancelled)
    });
    assert_eq!(done.unwrap_err().kind, ErrorKind::Cancelled);
}

#[test]
fn a_file_put_aside_comes_back_if_that_cannot_be_put_on_the_disk() {
    let (mut disk, p, _, file) = two_vaults();
    let backup = p.last(&mut disk);
    let place = attachment::path(&p.l, &file);
    disk.put(&place, vec![3; 5]);
    let dir = place.parent().unwrap().to_path_buf();
    let mut faulty = Faulty::new(disk.clone());
    let mut failed = false;
    faulty.rule(move |_, op, at| {
        let now = op == Op::SyncDir && at == dir && !failed;
        failed |= now;
        now.then_some(ErrorKind::Io)
    });
    let done = backup.restore_attachment(&mut disk, &p.folder(), 0, &file, &mut faulty, &p.l, &p.u);
    assert_eq!(done.unwrap_err().kind, ErrorKind::Io);
    assert_eq!(faulty.disk.bytes(&place), Some(&[3u8; 5][..]));
}

#[test]
fn a_first_header_that_cannot_be_read_leaves_the_second() {
    let mut disk = MemDisk::default();
    let v = Vault::personal(&mut disk, "v");
    let first = v.l.header.first.clone();
    let mut faulty = Faulty::new(disk);
    faulty
        .rule(move |_, op, at| (matches!(op, Op::Read(_)) && at == first).then_some(ErrorKind::Io));
    let unlocked = open_with_password(&mut faulty, &v.l.header, PASSWORD, RAM).unwrap();
    assert!(unlocked.header == v.u.header);
}

/// A personal vault and its header as it was with each password, the oldest first.
fn three_generations() -> (MemDisk, Vault, [Vec<u8>; 3]) {
    let mut disk = MemDisk::default();
    let mut v = Vault::personal(&mut disk, "v");
    let first = v.l.header.first.clone();
    let mut kept = vec![disk.bytes(&first).unwrap().to_vec()];
    for password in [OTHER, "a third password, long enough"] {
        let params = Argon2Params::MINIMUM;
        change_password(
            &mut disk,
            &v.l.header,
            &mut v.u,
            password,
            params,
            RAM,
            &mut SystemRng,
        )
        .unwrap();
        kept.push(disk.bytes(&first).unwrap().to_vec());
    }
    (disk, v, kept.try_into().unwrap())
}

#[test]
fn no_header_copy_is_written_while_one_cannot_be_read() {
    let (mut disk, v, [one, two, three]) = three_generations();
    let paths = v.l.header.clone();
    let copies = [
        (&paths.first, one),
        (&paths.second, two),
        (&paths.outside, three),
    ];
    for (path, bytes) in &copies {
        disk.put(path, bytes.clone());
    }
    let outside = paths.outside.clone();
    let mut faulty = Faulty::new(disk);
    faulty.rule(move |_, op, at| {
        (matches!(op, Op::Read(_)) && at == outside).then_some(ErrorKind::Io)
    });
    let mut unlocked = open_with_password(&mut faulty, &paths, OTHER, RAM).unwrap();
    catch_up(&mut faulty, &paths, &mut unlocked).unwrap();
    for (path, bytes) in &copies {
        assert_eq!(faulty.disk.bytes(path), Some(&bytes[..]), "{path:?}");
    }
}

#[test]
fn one_older_folder_header_is_asked_about_when_the_other_is_gone_or_damaged() {
    for other in [None, Some(vec![7u8; 10])] {
        let (mut disk, v, [one, _, three]) = three_generations();
        let paths = v.l.header.clone();
        disk.put(&paths.first, one);
        match &other {
            Some(bytes) => disk.put(&paths.second, bytes.clone()),
            None => disk.remove(&paths.second).unwrap(),
        }
        disk.put(&paths.outside, three.clone());
        let password = "a third password, long enough";
        let mut unlocked = password_opens(&mut disk, &v, password).unwrap();
        assert!(unlocked.copies.folder_behind, "{other:?}");
        let opened = open(&mut disk, &v.l, &unlocked).unwrap();
        assert!(opened.needs_confirmation(&unlocked));
        catch_up(&mut disk, &paths, &mut unlocked).unwrap();
        for path in [&paths.first, &paths.second, &paths.outside] {
            assert_eq!(disk.bytes(path), Some(&three[..]));
        }
    }
}

/// Each folder that leads to the attachment has to be on the disk.
fn holding(place: &Path) -> Vec<PathBuf> {
    let above = place.ancestors().skip(1).take(3);
    above.map(Path::to_path_buf).collect()
}

#[test]
fn an_attachment_found_in_place_is_synced_again() {
    let (mut disk, p, _, file) = two_vaults();
    let backup = p.last(&mut disk);
    let place = attachment::path(&p.l, &file);
    let above = holding(&place)[2].clone();
    let mut faulty = Faulty::new(disk.clone());
    faulty.disk.remove(&place).unwrap();
    let mut failed = false;
    let at_above = above.clone();
    faulty.rule(move |_, op, at| {
        let now = op == Op::SyncDir && at == at_above && !failed;
        failed |= now;
        now.then_some(ErrorKind::Io)
    });
    let mut fetch = |faulty: &mut Faulty| {
        backup.restore_attachment(&mut disk, &p.folder(), 0, &file, faulty, &p.l, &p.u)
    };
    assert_eq!(fetch(&mut faulty).unwrap_err().kind, ErrorKind::Io);
    // It is there and opens, but its name may not last yet.
    assert!(faulty.disk.bytes(&place).is_some());
    faulty.synced.clear();
    fetch(&mut faulty).unwrap();
    for dir in holding(&place) {
        assert!(faulty.synced.contains(&dir), "{dir:?} {:?}", faulty.synced);
    }
}

#[test]
fn a_file_found_in_the_pool_is_synced_before_a_list_names_it() {
    let mut disk = MemDisk::default();
    let p = Vault::personal(&mut disk, "v");
    p.put(&mut disk, 1, b"one", Vec::new());
    let mut faulty = Faulty::new(disk.clone());
    let pool = folder(Path::new(PLACE), &p.u.header.vault()).join("pool");
    let mut failed = None;
    let failing = Rc::new(std::cell::RefCell::new(None::<PathBuf>));
    let seen = failing.clone();
    let under = pool.clone();
    faulty.rule(move |_, op, at| {
        let now = op == Op::SyncDir && at.parent() == Some(under.as_path()) && failed.is_none();
        if now {
            failed = Some(());
            *seen.borrow_mut() = Some(at.to_path_buf());
        }
        now.then_some(ErrorKind::Io)
    });
    let run = |faulty: &mut Faulty| p.back_up(faulty, &[], 20260101);
    assert_eq!(run(&mut faulty).unwrap_err().kind, ErrorKind::Io);
    let dir = failing.borrow().clone().unwrap();
    faulty.synced.clear();
    run(&mut faulty).unwrap();
    for dir in [dir.as_path(), pool.as_path(), pool.parent().unwrap()] {
        assert!(faulty.synced.iter().any(|d| d == dir), "{dir:?}");
    }
}

/// Opens a vault and makes it ready to be written.
fn start<D: Disk>(v: &Vault, disk: &mut D) -> u64 {
    let mut opened = open(disk, &v.l, &v.u).unwrap();
    let len = opened.position.len;
    opened.start_writing(disk, &v.l, &v.u, false, NOW).unwrap();
    len
}

#[test]
fn a_tail_that_was_saved_is_synced_and_a_left_over_does_not_stop_writing() {
    for saved in [true, false] {
        let mut disk = MemDisk::default();
        let v = Vault::personal(&mut disk, "v");
        let (_, mut w) = v.writer(&mut disk);
        let records = [record(1, b"one", Vec::new())];
        w.commit(&mut disk, &v.u.key, &records, &At(NOW), &mut SystemRng)
            .unwrap();
        let segment = segment_path(&v.l, &w);
        let mut bytes = disk.bytes(&segment).unwrap().to_vec();
        bytes.extend([9u8; 100]);
        disk.put(&segment, bytes);
        let mut once = disk.clone();
        let len = start(&v, &mut once);
        if saved {
            // Saved, with the segment as it was.
            for tail in files(&mut once, &v.l.recovered) {
                let kept = once.bytes(&tail).unwrap().to_vec();
                disk.put(&tail, kept);
            }
        }
        // Left over from a time that was cut short.
        let name = segment.file_stem().unwrap().to_string_lossy().into_owned();
        let left =
            v.l.recovered
                .join(format!("{:016x}-{name}-{len:x}.tail.new", 1u64));
        disk.put(&left, vec![1; 3]);
        let mut faulty = Faulty::new(disk);
        let shut = left.clone();
        faulty.rule(move |_, op, at| (op == Op::Remove && at == shut).then_some(ErrorKind::Io));
        start(&v, &mut faulty);
        assert!(faulty.synced.contains(&v.l.recovered), "{saved}");
        let kept = files(&mut faulty.disk, &v.l.recovered);
        let tails = kept.iter().filter(|p| p.extension().unwrap() == "tail");
        assert_eq!(tails.count(), 1, "{saved} {kept:?}");
    }
}

#[test]
fn rescue_preserves_cancellation_limits_and_io_errors_at_the_outside_header() {
    let root = Path::new("vault");
    let anchors = Path::new("anchors");
    let layout = Layout::new(root, anchors, &[8; 16]);
    for kind in [ErrorKind::Cancelled, ErrorKind::TooLarge, ErrorKind::Io] {
        let mut disk = Faulty::new(MemDisk::default());
        let mut hint = b"FNSG\x01\x00\x01".to_vec();
        hint.extend_from_slice(&[8; 16]);
        disk.disk.put(&layout.recovered.join("last.tail"), hint);
        let outside = layout.header.outside.clone();
        disk.rule(move |_, op, path| (op == Op::OpenToRead && path == outside).then_some(kind));
        let result = unlock_for_rescue(&mut disk, root, anchors, |_, _| panic!());
        assert!(matches!(result, Err(e) if e.kind == kind));
    }
}

fn hint(n: u8) -> Vec<u8> {
    let mut bytes = b"FNSG\x01\x00\x01".to_vec();
    bytes.extend_from_slice(&[n; 16]);
    bytes.resize(SECOND_COPY as usize, 0);
    bytes.extend_from_within(..23);
    bytes
}

#[test]
fn a_damaged_hint_does_not_mask_a_more_specific_header_failure() {
    use ErrorKind::{Damaged, Io, NewerVersion, OutOfMemory, WrongSecretOrDamaged};

    let root = Path::new("vault");
    let anchors = Path::new("anchors");
    let layout = Layout::new(root, anchors, &[8; 16]);
    let mut disk = MemDisk::default();
    let mut broken = b"FNVH\x01\x00\x00\x00".to_vec();
    broken.extend_from_slice(&[9; 16]);
    disk.put(&layout.header.first, broken);
    disk.put(&layout.live.join("a.fns"), hint(8));
    disk.put(&layout.header.outside, vec![0]);
    for kind in [WrongSecretOrDamaged, NewerVersion, OutOfMemory] {
        let result = unlock_for_rescue(&mut disk, root, anchors, |_, paths| {
            if paths.outside == layout.header.outside {
                Err(kind.into())
            } else {
                Err(Damaged.into())
            }
        });
        assert!(matches!(result, Err(e) if e.kind == kind));
    }
    for (op, path) in [
        (Op::List, layout.live.clone()),
        (Op::Read(0), layout.live.join("a.fns")),
        (Op::OpenToRead, layout.header.outside.clone()),
    ] {
        let mut faulty = Faulty::new(disk.clone());
        faulty.rule(move |_, at, name| (at == op && name == path).then_some(Io));
        for (local, expected) in [
            (Damaged, Io),
            (WrongSecretOrDamaged, WrongSecretOrDamaged),
            (NewerVersion, NewerVersion),
            (OutOfMemory, OutOfMemory),
        ] {
            let result = unlock_for_rescue(&mut faulty, root, anchors, |_, _| Err(local.into()));
            assert_eq!(result.err().unwrap().kind, expected, "{op:?}");
        }
    }
}

#[test]
fn rescue_tries_each_id_once_even_when_its_outside_header_is_missing() {
    let root = Path::new("vault");
    let anchors = Path::new("anchors");
    let layout = Layout::new(root, anchors, &[8; 16]);
    let missing = Layout::new(root, anchors, &[9; 16]).header.outside;
    let mut disk = Faulty::new(MemDisk::default());
    disk.disk.put(&layout.header.outside, vec![0]);
    for dir in [&layout.live, &layout.hist, &layout.recovered] {
        disk.disk.put(&dir.join("a.fns"), hint(8));
        disk.disk.put(&dir.join("b.fns"), hint(9));
    }
    let probes = Rc::new(Cell::new(0));
    let count = probes.clone();
    disk.rule(move |_, op, path| {
        if op == Op::OpenToRead && path == missing {
            count.set(count.get() + 1);
        }
        None
    });
    let mut calls = 0;
    let result = unlock_for_rescue(&mut disk, root, anchors, |_, paths| {
        assert_eq!(paths.outside, layout.header.outside);
        calls += 1;
        Err(ErrorKind::WrongSecretOrDamaged.into())
    });
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::WrongSecretOrDamaged));
    assert_eq!((calls, probes.get()), (1, 1));
}

#[test]
fn rescue_bounds_the_total_number_of_candidates_across_directories() {
    let root = Path::new("vault");
    let anchors = Path::new("anchors");
    let mut disk = MemDisk::default();
    for n in 1..=5 {
        let layout = Layout::new(root, anchors, &[n; 16]);
        disk.put(&layout.header.outside, vec![0]);
        let dir = if n < 4 { layout.live } else { layout.hist };
        disk.put(&dir.join(format!("{n}.fns")), hint(n));
    }
    for kind in [ErrorKind::Damaged, ErrorKind::WrongSecretOrDamaged] {
        let mut calls = 0;
        let result = unlock_for_rescue(&mut disk, root, anchors, |_, _| {
            calls += 1;
            Err(kind.into())
        });
        assert!(matches!(result, Err(e) if e.kind == ErrorKind::TooLarge));
        assert_eq!(calls, 4);
    }
}

#[test]
fn a_read_error_in_one_hint_does_not_hide_the_next_or_change_the_source() {
    let mut original = MemDisk::default();
    let v = Vault::personal(&mut original, "vault");
    let part = files(&mut original, &v.l.live).pop().unwrap();
    let bytes = original.bytes(&part).unwrap().to_vec();
    original.remove(&part).unwrap();
    original.remove(&v.l.header.first).unwrap();
    original.remove(&v.l.header.second).unwrap();
    let outside = original.bytes(&v.l.header.outside).unwrap().to_vec();
    for offset in [0, SECOND_COPY] {
        let mut source = Faulty::new(original.clone());
        let path = v.l.live.join("a.fns");
        let mut first = bytes.clone();
        if offset == SECOND_COPY {
            // Force a second-copy read, then succeed with the next file.
            first[..SECOND_COPY as usize].fill(0);
            source.disk.put(&v.l.live.join("b.fns"), bytes.clone());
        }
        source.disk.put(&path, first.clone());
        let failed = Rc::new(Cell::new(false));
        let hit = failed.clone();
        let at = path.clone();
        source.rule(move |_, op, file| {
            assert!(
                matches!(op, Op::OpenToRead | Op::Read(_) | Op::List),
                "{op:?}"
            );
            if file == at && op == Op::Read(offset) {
                hit.set(true);
                return Some(ErrorKind::Io);
            }
            None
        });
        let (_, unlocked) =
            unlock_for_rescue(&mut source, &v.l.root, Path::new("anchors"), |d, h| {
                open_with_password(d, h, PASSWORD, RAM)
            })
            .unwrap();
        assert!(failed.get() && unlocked.copies.only_outside);
        assert_eq!(unlocked.header.vault(), v.u.header.vault());
        assert_eq!(source.disk.bytes(&path), Some(first.as_slice()));
        assert_eq!(
            source.disk.bytes(&v.l.header.outside),
            Some(outside.as_slice())
        );
        assert!(source.disk.bytes(&v.l.header.first).is_none());
        assert!(source.disk.bytes(&v.l.header.second).is_none());
    }
}

#[test]
fn rescue_uses_the_outside_header_from_each_remaining_kind_of_hint() {
    let mut disk = MemDisk::default();
    let v = Vault::personal(&mut disk, "vault");
    let original = files(&mut disk, &v.l.live).pop().unwrap();
    let bytes = disk.bytes(&original).unwrap().to_vec();
    disk.remove(&original).unwrap();
    // The first header still names a vault, but not this one.
    let mut wrong = disk.bytes(&v.l.header.first).unwrap().to_vec();
    wrong[8] ^= 1;
    disk.put(&v.l.header.first, wrong);
    disk.remove(&v.l.header.second).unwrap();
    for path in [
        v.l.live.join("only.fns"),
        v.l.hist.join("only.fns"),
        v.l.recovered.join("last.tail"),
    ] {
        let mut part = bytes.clone();
        if path.starts_with(&v.l.live) {
            part[..SECOND_COPY as usize].fill(0);
        } else {
            part.truncate(SECOND_COPY as usize);
        }
        disk.put(&path, part);
        let (_, u) = unlock_for_rescue(&mut disk, &v.l.root, Path::new("anchors"), |disk, h| {
            open_with_password(disk, h, PASSWORD, RAM)
        })
        .unwrap();
        assert!(u.copies.only_outside);
        assert_eq!(u.header.vault(), v.u.header.vault());
        disk.remove(&path).unwrap();
    }
}

#[test]
fn rescue_propagates_limits_and_io_errors_while_finding_header_hints() {
    let root = Path::new("vault");
    let anchors = Path::new("anchors");
    for at in [Op::List, Op::Read(0), Op::Read(SECOND_COPY)] {
        for kind in [ErrorKind::Cancelled, ErrorKind::TooLarge, ErrorKind::Io] {
            let mut disk = Faulty::new(MemDisk::default());
            disk.disk.put(&root.join("live/only.fns"), hint(1));
            disk.rule(move |_, op, _| (op == at).then_some(kind));
            let result = unlock_for_rescue(&mut disk, root, anchors, |_, _| panic!());
            assert!(matches!(result, Err(e) if e.kind == kind), "{at:?}");
        }
    }
}

#[test]
fn rescue_does_not_use_misplaced_tails_or_unrelated_files_as_hints() {
    let root = Path::new("vault");
    let anchors = Path::new("anchors");
    let l = Layout::new(root, anchors, &[1; 16]);
    let mut disk = MemDisk::default();
    disk.put(&l.header.outside, vec![0]);
    for dir in [l.live, l.hist] {
        disk.put(&dir.join("only.tail"), hint(1));
        disk.put(&dir.join("only.fns.new"), hint(1));
    }
    let result = unlock_for_rescue(&mut disk, root, anchors, |_, _| panic!());
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::NotFound));
}

#[test]
fn rescue_propagates_source_attachment_stops_and_discards_incomplete_copies() {
    let mut source = Faulty::new(MemDisk::default());
    let v = Vault::new(&mut source.disk, "source");
    // There is one chunk of read-ahead. On the third read a whole chunk is on disk.
    let data = vec![7; 2 * attachment::CHUNK + 1];
    let file = attachment::add(
        &mut source,
        &v.l,
        &v.u,
        &mut data.as_slice(),
        &mut SystemRng,
    )
    .unwrap();
    let open = attachment::Attachment::for_rescue(&mut source, &v.l, &v.u, file.id).unwrap();
    for kind in [
        ErrorKind::Cancelled,
        ErrorKind::TooLarge,
        ErrorKind::Io,
        ErrorKind::NotFound,
    ] {
        let mut disk = MemDisk::default();
        let to = Vault::new(&mut disk, "dest");
        let mut reads = 0;
        source.rule(move |_, op, _| {
            if matches!(op, Op::Read(_)) {
                reads += 1;
            }
            (reads == 3).then_some(kind)
        });
        let copy = open.rescue_into(&mut source, &mut disk, &to.l, &to.u, &mut SystemRng);
        if matches!(kind, ErrorKind::Io | ErrorKind::NotFound) {
            assert_eq!(copy.unwrap(), attachment::RescueCopy::Skipped(kind));
        } else {
            assert!(matches!(copy, Err(e) if e.kind == kind));
        }
        assert!(disk.bytes(&attachment::path(&to.l, &file.id)).is_none());
    }
}

#[test]
fn rescue_cleanup_does_not_hide_an_interrupted_write() {
    let mut source = MemDisk::default();
    let original = Vault::new(&mut source, "source");
    let file = attachment::add(
        &mut source,
        &original.l,
        &original.u,
        &mut &b"test"[..],
        &mut SystemRng,
    )
    .unwrap();
    let open =
        attachment::Attachment::for_rescue(&mut source, &original.l, &original.u, file.id).unwrap();
    let mut disk = Faulty::new(MemDisk::default());
    let v = Vault::new(&mut disk.disk, "target");
    let removals = Rc::new(Cell::new(0));
    let count = removals.clone();
    disk.rule(move |_, op, _| match op {
        Op::Write => Some(ErrorKind::Cancelled),
        Op::Remove => {
            count.set(count.get() + 1);
            Some(ErrorKind::Io)
        }
        _ => None,
    });
    let result = attachment::add(&mut disk, &v.l, &v.u, &mut &b"test"[..], &mut SystemRng);
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::Cancelled));
    assert_eq!(removals.get(), 1);
    let result = open.rescue_into(&mut source, &mut disk, &v.l, &v.u, &mut SystemRng);
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::Cancelled));
    assert_eq!(removals.get(), 2);
}
