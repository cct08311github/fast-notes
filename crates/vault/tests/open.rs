//! Creating, opening and going on writing: every operation failed, every byte
//! changed, files missing, copied and cut, and generations out of step.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use fastnotes_vault::checkpoint::{Checkpoint, Listed};
use fastnotes_vault::compact::{self, due, read_history, read_older, thin, Task};
use fastnotes_vault::disk::{Disk, Fault, MemDisk};
use fastnotes_vault::env::{Clock, CountingRng, Rng, SystemRng};
use fastnotes_vault::header::{
    new_personal, new_team, open_team, open_with_password, open_with_password_again,
    open_with_quick_again, open_with_recovery, Derived, Unlocked,
};
use fastnotes_vault::keys::Argon2Params;
use fastnotes_vault::open::*;
use fastnotes_vault::quick::Quick;
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::segment::*;
use fastnotes_vault::writer::Position;
use fastnotes_vault::{ErrorKind, Id};
use zeroize::Zeroizing;

const NOW: u64 = 1_767_225_600_000;

struct Fixed;
impl Clock for Fixed {
    fn now_ms(&self) -> u64 {
        NOW
    }
}

/// Random enough that no id repeats, and the same in every run.
struct Seeded(u64);
impl Rng for Seeded {
    fn fill(&mut self, out: &mut [u8]) -> fastnotes_vault::Result<()> {
        for byte in out {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            *byte = (self.0 >> 33) as u8;
        }
        Ok(())
    }
}

type Model = BTreeMap<u8, Vec<u8>>;

fn put(object: u8, content: &[u8]) -> Record {
    Record {
        kind: RecordKind::Put,
        object: [object; 16],
        object_generation: 1,
        time_ms: NOW,
        version: None,
        attachments: Vec::new(),
        content: Zeroizing::new(content.to_vec()),
    }
}

fn contents(opened: &Opened) -> Model {
    opened
        .objects
        .values()
        .map(|r| (r.object[0], r.content.to_vec()))
        .collect()
}

fn layout(unlocked: &Unlocked) -> Layout {
    Layout::new(
        Path::new("vault"),
        Path::new("anchors"),
        &unlocked.header.vault(),
    )
}

fn new(disk: &mut MemDisk) -> (Unlocked, Layout) {
    let unlocked = new_team(&mut CountingRng(0)).unwrap();
    let l = layout(&unlocked);
    create(disk, &l, &unlocked, NOW, &mut Seeded(1)).unwrap();
    (unlocked, l)
}

/// Opens, writes each value to its object, and saves the mark.
fn session(
    disk: &mut MemDisk,
    l: &Layout,
    u: &Unlocked,
    seed: u64,
    values: &[(u8, &[u8])],
) -> Position {
    let mut opened = open(disk, l, u).unwrap();
    let mut w = opened.start_writing(disk, l, u, false, NOW).unwrap();
    let mut rng = Seeded(seed);
    for (object, content) in values {
        w.commit(disk, &u.key, &[put(*object, content)], &Fixed, &mut rng)
            .unwrap();
    }
    save_mark(disk, l, u, &w.position()).unwrap();
    w.position()
}

fn live(disk: &mut MemDisk, l: &Layout) -> Vec<PathBuf> {
    disk.list(&l.live).unwrap()
}

/// A vault written in two sessions: three segments, 1=one 2=two 1=three.
fn sample() -> (MemDisk, Unlocked, Layout, Model) {
    let mut disk = MemDisk::default();
    let (u, l) = new(&mut disk);
    session(&mut disk, &l, &u, 10, &[(1, b"one"), (2, b"two")]);
    session(&mut disk, &l, &u, 20, &[(1, b"three")]);
    let model = contents(&open(&mut disk, &l, &u).unwrap());
    assert_eq!(
        model,
        Model::from([(1, b"three".to_vec()), (2, b"two".to_vec())])
    );
    (disk, u, l, model)
}

#[test]
fn what_was_written_is_there_again() {
    let (mut disk, u, l, _) = sample();
    let opened = open(&mut disk, &l, &u).unwrap();
    assert_eq!(opened.findings.read_only, []);
    assert_eq!(opened.findings.mark, MarkCheck::Same);
    assert!(!opened.findings.torn && !opened.findings.history_incomplete);
    assert_eq!(live(&mut disk, &l).len(), 3);
    assert_eq!(opened.position.transaction, 4);
    // The place is found from the header or, without one, from a segment.
    assert_eq!(
        Layout::find(&mut disk, Path::new("vault"), Path::new("anchors"))
            .unwrap()
            .mark,
        l.mark
    );
    disk.remove(&l.header.first).unwrap();
    disk.remove(&l.header.second).unwrap();
    assert_eq!(
        Layout::find(&mut disk, Path::new("vault"), Path::new("anchors"))
            .unwrap()
            .mark,
        l.mark
    );
    assert_eq!(
        create(&mut disk, &l, &u, NOW, &mut Seeded(5))
            .unwrap_err()
            .kind,
        ErrorKind::Exists
    );
}

/// One session that may fail anywhere. Returns what was reported saved, and
/// the one thing that was in flight, if any, each time something failed.
fn faulty(
    disk: &mut MemDisk,
    l: &Layout,
    u: &Unlocked,
    seed: u64,
    model: &mut Model,
    maybe: &mut Vec<Model>,
) {
    let Ok(mut opened) = open(disk, l, u) else {
        return;
    };
    let Ok(mut w) = opened.start_writing(disk, l, u, false, NOW + seed) else {
        return;
    };
    let mut rng = Seeded(seed);
    for step in 0..4u8 {
        let content = [seed as u8, step];
        let mut with = model.clone();
        with.insert(step % 3, content.to_vec());
        match w.commit(disk, &u.key, &[put(step % 3, &content)], &Fixed, &mut rng) {
            Ok(_) => {
                *model = with;
                maybe.clear();
            }
            Err(_) => maybe.push(with),
        }
    }
    let _ = save_mark(disk, l, u, &w.position());
}

fn check(disk: &mut MemDisk, l: &Layout, u: &Unlocked, model: &mut Model, maybe: &mut Vec<Model>) {
    let opened = open(disk, l, u).unwrap();
    assert_eq!(opened.findings.read_only, []);
    assert!(!opened.needs_confirmation(u), "{:?}", opened.findings);
    let got = contents(&opened);
    assert!(got == *model || maybe.contains(&got), "{got:?} {model:?}");
    *model = got;
    maybe.clear();
}

/// Two sessions, each failing or stopping at any operation: the vault always
/// opens for writing and holds what was reported saved, perhaps with the
/// transaction that was in flight. Every operation of the first session is
/// tried, with a seventh of those of the second, a different seventh each
/// time; `FASTNOTES_ROUNDS` set to anything tries all.
#[test]
fn failures_at_any_operation_of_two_sessions() {
    let step = if std::env::var_os("FASTNOTES_ROUNDS").is_some() {
        1
    } else {
        7
    };
    for (a, b) in [
        (Fault::Once, Fault::Once),
        (Fault::Once, Fault::Stop),
        (Fault::Stop, Fault::Once),
        (Fault::Stop, Fault::Stop),
    ] {
        for n in 0.. {
            let (mut disk, u, l, mut model) = sample();
            let mut maybe = Vec::new();
            disk.fail_at(n, a);
            faulty(&mut disk, &l, &u, 30, &mut model, &mut maybe);
            let done = disk.operations() <= n;
            disk.heal();
            check(&mut disk, &l, &u, &mut model, &mut maybe);
            for m in (n % step..).step_by(step as usize) {
                let mut disk = disk.clone();
                let (mut model, mut maybe) = (model.clone(), Vec::new());
                disk.fail_at(m, b);
                faulty(&mut disk, &l, &u, 40, &mut model, &mut maybe);
                let done = disk.operations() <= m;
                disk.heal();
                check(&mut disk, &l, &u, &mut model, &mut maybe);
                session(&mut disk, &l, &u, 50, &[(9, b"after")]);
                model.insert(9, b"after".to_vec());
                check(&mut disk, &l, &u, &mut model, &mut maybe);
                if done {
                    break;
                }
            }
            if done {
                break;
            }
        }
    }
}

#[test]
fn creation_stopped_anywhere_never_looks_finished() {
    for n in 0.. {
        let mut disk = MemDisk::default();
        let u = new_team(&mut CountingRng(0)).unwrap();
        let l = layout(&u);
        disk.fail_at(n, Fault::Stop);
        let made = create(&mut disk, &l, &u, NOW, &mut Seeded(1));
        disk.heal();
        if disk.bytes(&l.header.first).is_some_and(|b| b.len() > 300) {
            // With a header there is always a vault behind it.
            assert_eq!(contents(&open(&mut disk, &l, &u).unwrap()), Model::new());
        } else {
            assert!(made.is_err());
        }
        if made.is_ok() {
            assert!(n > 10);
            break;
        }
    }
}

/// Either refused, or something is said, or the content is right.
fn never_silent(disk: &mut MemDisk, l: &Layout, u: &Unlocked, model: &Model, what: &str) {
    match open(disk, l, u) {
        Err(e) => assert!(
            matches!(e.kind, ErrorKind::Unusable | ErrorKind::NewerVersion),
            "{what}: {e}"
        ),
        Ok(opened) => {
            let told = !opened.findings.read_only.is_empty() || opened.needs_confirmation(u);
            assert!(told || contents(&opened) == *model, "{what}");
        }
    }
}

#[test]
fn every_byte_of_every_segment_changed() {
    let (mut disk, u, l, model) = sample();
    for path in live(&mut disk, &l) {
        let good = disk.bytes(&path).unwrap().to_vec();
        for at in (0..FILE_HEADER_LEN)
            .chain(4096..4096 + FILE_HEADER_LEN)
            .chain(RECORDS_START as usize..good.len())
        {
            for flip in [1u8, 0x80] {
                let mut bad = good.clone();
                bad[at] ^= flip;
                let mut disk = disk.clone();
                disk.put(&path, bad);
                never_silent(&mut disk, &l, &u, &model, &format!("{path:?} {at}"));
            }
        }
    }
}

#[test]
fn segments_missing_cut_copied_renamed_and_grown() {
    let (mut disk, u, l, model) = sample();
    let paths = live(&mut disk, &l);
    for path in &paths {
        let good = disk.bytes(path).unwrap().to_vec();
        let mut gone = disk.clone();
        gone.remove(path).unwrap();
        never_silent(&mut gone, &l, &u, &model, "missing");
        for len in (0..good.len()).step_by(7) {
            let mut cut = disk.clone();
            cut.put(path, good[..len].to_vec());
            never_silent(&mut cut, &l, &u, &model, "cut");
        }
        let mut grown = disk.clone();
        grown.put(path, [good.clone(), vec![b'F'; 5000]].concat());
        assert_eq!(contents(&open(&mut grown, &l, &u).unwrap()), model);

        let other = l.live.join(file_name(&[0xEE; 16]));
        let mut copied = disk.clone();
        copied.put(&other, good.clone());
        let opened = open(&mut copied, &l, &u).unwrap();
        assert_eq!(opened.findings.read_only, [Reason::Misplaced]);
        assert_eq!(contents(&opened), model);
        for target in &paths {
            let mut swapped = disk.clone();
            swapped.put(target, good.clone());
            never_silent(&mut swapped, &l, &u, &model, "swapped");
        }
    }
}

#[test]
fn an_older_copy_of_the_vault_is_noticed() {
    let mut disk = MemDisk::default();
    let (u, l) = new(&mut disk);
    session(&mut disk, &l, &u, 10, &[(1, b"one")]);
    let mut old = disk.clone();
    let mut other = disk.clone();
    session(&mut disk, &l, &u, 20, &[(1, b"two")]);
    let mark = disk.bytes(&l.mark).unwrap().to_vec();
    old.put(&l.mark, mark.clone());
    session(&mut other, &l, &u, 30, &[(1, b"six"), (1, b"ten")]);
    other.put(&l.mark, mark);
    for (disk, expected) in [
        (&mut old, MarkCheck::Older),
        (&mut other, MarkCheck::Replaced),
    ] {
        let mut opened = open(disk, &l, &u).unwrap();
        assert_eq!(opened.findings.mark, expected);
        let refused = opened.start_writing(disk, &l, &u, false, NOW).unwrap_err();
        assert_eq!(refused.kind, ErrorKind::Unconfirmed);
        opened.start_writing(disk, &l, &u, true, NOW).unwrap();
    }
    old.put(&l.mark, vec![0; 102]);
    assert_eq!(
        open(&mut old, &l, &u).unwrap().findings.mark,
        MarkCheck::Unusable
    );
    old.remove(&l.mark).unwrap();
    assert_eq!(
        open(&mut old, &l, &u).unwrap().findings.mark,
        MarkCheck::Missing
    );
}

#[test]
fn a_lost_file_header_is_not_taken_for_an_unfinished_file() {
    let (disk, u, l, model) = sample();
    let position = open(&mut disk.clone(), &l, &u).unwrap().position;
    let path = l.live.join(file_name(&position.segment));
    let good = disk.bytes(&path).unwrap().to_vec();
    let mut bad = good.clone();
    bad[4] = 9;
    // One copy claims a newer version, the other holds.
    let mut one = disk.clone();
    one.put(&path, bad.clone());
    let opened = open(&mut one, &l, &u).unwrap();
    assert!(opened.findings.read_only.is_empty() && contents(&opened) == model);
    bad[4096 + 4] = 9;
    let mut both = disk.clone();
    both.put(&path, bad.clone());
    assert_eq!(
        open(&mut both, &l, &u).unwrap_err().kind,
        ErrorKind::NewerVersion
    );
    bad[0] = 0;
    bad[4096] = 0;
    both.put(&path, bad);
    let mut opened = open(&mut both, &l, &u).unwrap();
    assert_eq!(opened.findings.read_only, [Reason::LostHeader]);
    assert_eq!(
        opened
            .start_writing(&mut both, &l, &u, true, NOW)
            .unwrap_err()
            .kind,
        ErrorKind::ReadOnly
    );
}

/// The bytes after the last Commit are kept, once.
#[test]
fn an_unfinished_end_is_put_aside() {
    let (mut disk, u, l, model) = sample();
    let position = open(&mut disk, &l, &u).unwrap().position;
    let path = l.live.join(file_name(&position.segment));
    let mut bytes = disk.bytes(&path).unwrap().to_vec();
    bytes.extend_from_slice(b"FNR1 half a record");
    disk.put(&path, bytes.clone());
    for time in [NOW, NOW + 1] {
        let mut opened = open(&mut disk, &l, &u).unwrap();
        assert!(opened.findings.torn && opened.findings.read_only.is_empty());
        opened
            .start_writing(&mut disk, &l, &u, false, time)
            .unwrap();
        let kept = disk.list(&l.recovered).unwrap();
        assert_eq!(kept.len(), 1);
        let kept = disk.bytes(&kept[0]).unwrap();
        assert_eq!(&kept[..FILE_HEADER_LEN], &bytes[..FILE_HEADER_LEN]);
        assert_eq!(&kept[FILE_HEADER_LEN + 8..], b"FNR1 half a record");
        assert_eq!(disk.bytes(&path).unwrap(), bytes);
    }
    session(&mut disk, &l, &u, 60, &[(3, b"new")]);
    let opened = open(&mut disk, &l, &u).unwrap();
    assert!(!opened.findings.torn);
    assert_eq!(contents(&opened).len(), model.len() + 1);
}

#[test]
fn an_unfinished_end_uses_the_header_copy_that_opened() {
    let (mut disk, u, l, _) = sample();
    let position = open(&mut disk, &l, &u).unwrap().position;
    let path = l.live.join(file_name(&position.segment));
    let mut bytes = disk.bytes(&path).unwrap().to_vec();
    let good = bytes[..FILE_HEADER_LEN].to_vec();
    bytes[0] ^= 1;
    bytes.extend_from_slice(b"FNR1 half a record");
    disk.put(&path, bytes.clone());
    let mut opened = open(&mut disk, &l, &u).unwrap();
    assert!(opened.findings.torn);
    opened.start_writing(&mut disk, &l, &u, false, NOW).unwrap();
    let kept = disk.list(&l.recovered).unwrap();
    assert_eq!(kept.len(), 1);
    let tail = disk.bytes(&kept[0]).unwrap();
    assert_eq!(tail[..FILE_HEADER_LEN], good);
    assert_eq!(
        tail[FILE_HEADER_LEN..FILE_HEADER_LEN + 8],
        position.len.to_le_bytes()
    );
    assert_eq!(&tail[FILE_HEADER_LEN + 8..], b"FNR1 half a record");
    assert_eq!(disk.bytes(&path).unwrap(), bytes);
}

/// Writes generation 2 as a compaction will: a base, a history segment and
/// the Checkpoint that lists them.
fn compact(disk: &mut MemDisk, l: &Layout, u: &Unlocked) -> (PathBuf, PathBuf, PathBuf) {
    let opened = open(disk, l, u).unwrap();
    let vault = u.header.vault();
    let mut rng = Seeded(70);
    let mut write = |disk: &mut MemDisk,
                     dir: &Path,
                     kind,
                     id: Id,
                     chain: Chain,
                     last: u64,
                     records: &[Record]| {
        let header = SegmentHeader {
            kind,
            vault,
            segment: id,
            generation: 2,
            attempt: 0,
            previous: Id::default(),
            previous_len: 0,
            previous_chain: chain,
        };
        let mut s = Segment::create(disk, dir, &u.key, header, last).unwrap();
        s.append(disk, records, NOW, &mut rng).unwrap();
        let listed = Listed {
            segment: id,
            len: s.committed_len(),
            chain: s.chain(),
        };
        (s.path().to_path_buf(), listed)
    };
    let current: Vec<Record> = opened.objects.into_values().collect();
    let start = chain_start(&vault);
    let (base, in_base) = write(
        disk,
        &l.live,
        SegmentKind::Base,
        [0xB0; 16],
        start,
        0,
        &current,
    );
    let (hist, in_hist) = write(
        disk,
        &l.hist,
        SegmentKind::History,
        [0xB1; 16],
        start,
        0,
        &[put(1, b"one")],
    );
    let list = Checkpoint {
        base: vec![in_base],
        history: vec![in_hist],
    };
    let (checkpoint, _) = write(
        disk,
        &l.live,
        SegmentKind::Live,
        [0xB2; 16],
        opened.position.chain,
        opened.position.transaction,
        &[list.to_record(NOW).unwrap()],
    );
    (base, hist, checkpoint)
}

#[test]
fn a_new_generation_takes_over_and_the_old_one_goes() {
    let (mut disk, u, l, mut model) = sample();
    let (base, hist, checkpoint) = compact(&mut disk, &l, &u);
    let stale = l.hist.join(file_name(&[1; 16]));
    disk.put(&stale, vec![1; 10]);
    let opened = open(&mut disk, &l, &u).unwrap();
    assert_eq!(contents(&opened), model);
    assert_eq!(opened.position.transaction, 5);
    // The mark was made at the transaction before the Checkpoint.
    assert_eq!(opened.findings.mark, MarkCheck::Same);
    let mut without = disk.clone();
    without.remove(&hist).unwrap();
    session(&mut disk, &l, &u, 80, &[(4, b"four")]);
    model.insert(4, b"four".to_vec());
    let left = live(&mut disk, &l);
    assert_eq!(left.len(), 3);
    assert!(left.contains(&base) && left.contains(&checkpoint));
    assert_eq!(disk.list(&l.hist).unwrap(), [hist]);
    let opened = open(&mut disk, &l, &u).unwrap();
    assert_eq!(contents(&opened), model);
    assert_eq!(opened.position.transaction, 6);

    // With history missing nothing old is thrown away.
    let before = live(&mut without, &l).len();
    assert!(
        open(&mut without, &l, &u)
            .unwrap()
            .findings
            .history_incomplete
    );
    session(&mut without, &l, &u, 80, &[(4, b"four")]);
    assert_eq!(live(&mut without, &l).len(), before + 1);
    assert_eq!(without.list(&l.hist).unwrap(), [stale]);
}

#[test]
fn a_generation_that_does_not_verify_is_put_aside() {
    let (mut disk, u, l, model) = sample();
    let (base, _, checkpoint) = compact(&mut disk, &l, &u);
    let mut bytes = disk.bytes(&base).unwrap().to_vec();
    let end = bytes.len();
    bytes[end - 1] ^= 1;
    disk.put(&base, bytes);
    let opened = open(&mut disk, &l, &u).unwrap();
    assert_eq!(opened.findings.read_only, []);
    assert_eq!(contents(&opened), model);

    // Unless something was written after it.
    let mut later = disk.clone();
    let (mut good, u2, l2, _) = sample();
    compact(&mut good, &l2, &u2);
    session(&mut good, &l2, &u2, 90, &[(5, b"five")]);
    let added = live(&mut good, &l2)
        .into_iter()
        .find(|p| disk.bytes(p).is_none())
        .unwrap();
    later.put(&added, good.bytes(&added).unwrap().to_vec());
    let opened = open(&mut later, &l, &u).unwrap();
    assert_eq!(opened.findings.read_only, [Reason::NewerGeneration]);

    session(&mut disk, &l, &u, 100, &[(5, b"five")]);
    let left = live(&mut disk, &l);
    assert!(!left.contains(&base) && !left.contains(&checkpoint));
    assert_eq!(contents(&open(&mut disk, &l, &u).unwrap()).len(), 3);
}

#[test]
fn an_old_generation_that_went_on_is_not_deleted() {
    let (mut disk, u, l, _) = sample();
    let mut other = disk.clone();
    compact(&mut disk, &l, &u);
    session(&mut other, &l, &u, 110, &[(6, b"six")]);
    let added = live(&mut other, &l)
        .into_iter()
        .find(|p| disk.bytes(p).is_none())
        .unwrap();
    disk.put(&added, other.bytes(&added).unwrap().to_vec());
    let opened = open(&mut disk, &l, &u).unwrap();
    assert_eq!(opened.findings.read_only, [Reason::OlderGeneration]);
}

#[test]
fn without_any_generation_nothing_is_invented() {
    let mut disk = MemDisk::default();
    let (u, l) = new(&mut disk);
    let root = live(&mut disk, &l).remove(0);
    session(&mut disk, &l, &u, 10, &[(1, b"one")]);
    disk.remove(&root).unwrap();
    assert_eq!(
        open(&mut disk, &l, &u).unwrap_err().kind,
        ErrorKind::Unusable
    );
    for path in live(&mut disk, &l) {
        disk.remove(&path).unwrap();
    }
    assert_eq!(
        open(&mut disk, &l, &u).unwrap_err().kind,
        ErrorKind::Unusable
    );
}

#[test]
fn checkpoint_lists_are_read_strictly() {
    let item = |id: u8| Listed {
        segment: [id; 16],
        len: 9000,
        chain: [id; 32],
    };
    let list = Checkpoint {
        base: vec![item(1), item(2)],
        history: vec![item(3)],
    };
    let good = list.to_record(NOW).unwrap();
    assert_eq!(good.content.len(), 4 + 2 * 56 + 4 + 56);
    assert_eq!(Checkpoint::from_record(&good).unwrap(), list);
    for len in 0..good.content.len() {
        let mut bad = list.to_record(NOW).unwrap();
        bad.content.truncate(len);
        assert!(Checkpoint::from_record(&bad).is_err());
    }
    let mut long = list.to_record(NOW).unwrap();
    long.content.push(0);
    assert!(Checkpoint::from_record(&long).is_err());
    let mut huge = list.to_record(NOW).unwrap();
    huge.content[..4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(Checkpoint::from_record(&huge).is_err());
    let twice = Checkpoint {
        base: vec![item(1)],
        history: vec![item(1)],
    };
    assert!(Checkpoint::from_record(&twice.to_record(NOW).unwrap()).is_err());
}

fn tidy(
    disk: &mut MemDisk,
    l: &Layout,
    u: &Unlocked,
    task: Task,
    cancel: &dyn Fn() -> bool,
) -> fastnotes_vault::Result<compact::Compacted> {
    let at = open(disk, l, u)?.position;
    let mut rng = Seeded(1000 + at.transaction);
    compact::compact(disk, l, u, &at, task, NOW, &mut rng, cancel)
}

fn never() -> bool {
    false
}

#[test]
fn one_damaged_file_of_the_history_leaves_the_others() {
    let (mut disk, u, l, _) = sample();
    tidy(&mut disk, &l, &u, Task::default(), &never).unwrap();
    session(&mut disk, &l, &u, 130, &[(1, b"five"), (1, b"six")]);
    tidy(&mut disk, &l, &u, Task::default(), &never).unwrap();
    let files = disk.list(&l.hist).unwrap();
    let (all, whole) = read_older(&mut disk, &l, &u).unwrap();
    assert!(whole && files.len() > 1, "{}", files.len());
    for file in files {
        let bytes = disk.bytes(&file).unwrap().to_vec();
        let mut bad = bytes.clone();
        *bad.last_mut().unwrap() ^= 1;
        disk.put(&file, bad);
        let (some, whole) = read_older(&mut disk, &l, &u).unwrap();
        assert!(!whole && !some.is_empty() && some.len() < all.len());
        disk.put(&file, bytes);
    }
}

#[test]
fn compacting_keeps_the_content_and_the_history() {
    let (mut disk, u, l, mut model) = sample();
    session(&mut disk, &l, &u, 120, &[(7, &[7; 100_000]), (1, b"four")]);
    model = {
        model.insert(7, vec![7; 100_000]);
        model.insert(1, b"four".to_vec());
        model
    };
    let done = tidy(&mut disk, &l, &u, Task::default(), &never).unwrap();
    assert_eq!(contents(&done.opened), model);
    // All versions are of the same moment, so the last older one stays.
    let old = read_history(&mut disk, &l, &u, &done.opened.checkpoint).unwrap();
    assert_eq!(old.len(), 1);
    assert_eq!(*old[0].content, b"three");
    let (all, whole) = read_older(&mut disk, &l, &u).unwrap();
    assert!(whole && all.len() == 1);
    let hist = disk.list(&l.hist).unwrap().remove(0);
    let bytes = disk.bytes(&hist).unwrap().to_vec();
    let mut bad = bytes.clone();
    *bad.last_mut().unwrap() ^= 1;
    disk.put(&hist, bad);
    let (all, whole) = read_older(&mut disk, &l, &u).unwrap();
    assert!(!whole && all.is_empty());
    disk.put(&hist, bytes);
    // The generation before stays until the vault is opened anew.
    let mut opened = done.opened;
    let count = live(&mut disk, &l).len();
    let mut w = opened.start_writing(&mut disk, &l, &u, false, NOW).unwrap();
    w.commit(
        &mut disk,
        &u.key,
        &[put(1, b"five")],
        &Fixed,
        &mut Seeded(210),
    )
    .unwrap();
    model.insert(1, b"five".to_vec());
    assert_eq!(live(&mut disk, &l).len(), count + 1);
    session(&mut disk, &l, &u, 220, &[(2, b"six")]);
    model.insert(2, b"six".to_vec());
    assert_eq!(live(&mut disk, &l).len(), 4);

    // Again, on top of the first: older history is carried along.
    let done = tidy(&mut disk, &l, &u, Task::default(), &never).unwrap();
    assert_eq!(done.opened.checkpoint.history.len(), 2);
    let all = Task {
        all_history: true,
        ..Task::default()
    };
    let done = tidy(&mut disk, &l, &u, all, &never).unwrap();
    assert_eq!(done.opened.checkpoint.history.len(), 1);
    assert_eq!(contents(&done.opened), model);
}

#[test]
fn a_purged_object_is_nowhere() {
    let (mut disk, u, l, _) = sample();
    tidy(&mut disk, &l, &u, Task::default(), &never).unwrap();
    session(&mut disk, &l, &u, 130, &[(1, b"more"), (2, b"two again")]);
    disk.put(&l.recovered.join("old"), vec![1; 9]);
    let task = Task {
        purge: &[[1; 16]],
        all_history: false,
    };
    let done = tidy(&mut disk, &l, &u, task, &never).unwrap();
    assert!(done.left_behind.is_empty());
    assert_eq!(
        contents(&done.opened),
        Model::from([(2, b"two again".to_vec())])
    );
    let old = read_history(&mut disk, &l, &u, &done.opened.checkpoint).unwrap();
    assert!(!old.is_empty() && old.iter().all(|r| r.object != [1; 16]));
    // Only what the new Checkpoint names is left.
    assert_eq!(live(&mut disk, &l).len(), 2);
    assert_eq!(disk.list(&l.hist).unwrap().len(), 1);
    assert!(disk.list(&l.recovered).unwrap().is_empty());
}

#[test]
fn compacting_stopped_failing_or_cancelled_anywhere() {
    for task in [
        Task::default(),
        Task {
            purge: &[[9; 16]],
            all_history: true,
        },
    ] {
        for fault in [Fault::Once, Fault::Stop] {
            for n in 0.. {
                let (mut disk, u, l, mut model) = sample();
                let at = open(&mut disk, &l, &u).unwrap().position;
                disk.fail_at(n, fault);
                let done =
                    compact::compact(&mut disk, &l, &u, &at, task, NOW, &mut Seeded(200), &never);
                let finished = disk.operations() <= n;
                disk.heal();
                check(&mut disk, &l, &u, &mut model, &mut Vec::new());
                if done.is_ok() {
                    assert_eq!(open(&mut disk, &l, &u).unwrap().position.transaction, 5);
                }
                // Whichever generation it is, it can be written to and tidied.
                session(&mut disk, &l, &u, 140, &[(3, b"on")]);
                model.insert(3, b"on".to_vec());
                check(&mut disk, &l, &u, &mut model, &mut Vec::new());
                let again = tidy(&mut disk, &l, &u, Task::default(), &never).unwrap();
                assert_eq!(contents(&again.opened), model);
                if finished {
                    break;
                }
            }
        }
    }
    let (mut disk, u, l, model) = sample();
    let before = live(&mut disk, &l);
    let e = tidy(&mut disk, &l, &u, Task::default(), &|| true).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Cancelled);
    assert_eq!(live(&mut disk, &l), before);
    assert_eq!(contents(&open(&mut disk, &l, &u).unwrap()), model);
}

#[test]
fn versions_thin_out_with_age() {
    const HOUR: u64 = 3_600_000;
    let now = 1000 * 24 * HOUR;
    let kept = |ages: &[u64]| {
        let times: Vec<u64> = ages.iter().map(|a| now - a).collect();
        thin(&times, now)
    };
    // Within one 5 minutes, one hour, one day, one week: the later stays.
    assert_eq!(kept(&[60_001, 60_000]), [false, true]);
    assert_eq!(kept(&[600_000, 60_000]), [true, true]);
    assert_eq!(kept(&[48 * HOUR - 1, 48 * HOUR - 2]), [false, true]);
    assert_eq!(kept(&[50 * HOUR, 48 * HOUR]), [true, true]);
    assert_eq!(kept(&[241 * HOUR, 240 * HOUR + 1]), [false, true]);
    assert_eq!(kept(&[(7 * 100 + 9) * 24 * HOUR; 3]), [false, false, true]);
    assert!(kept(&[]).is_empty());
}

/// The same on the computer's own disk, and the lock.
#[test]
fn on_a_real_disk() {
    let mut id = [0u8; 8];
    SystemRng.fill(&mut id).unwrap();
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{:x}", u64::from_le_bytes(id)));
    let u = new_team(&mut SystemRng).unwrap();
    let l = Layout::new(&root.join("筆記"), &root.join("anchors"), &u.header.vault());
    let mut disk = RealDisk;
    create(&mut disk, &l, &u, NOW, &mut SystemRng).unwrap();
    let lock = disk.lock(&l.lock).unwrap();
    assert_eq!(disk.lock(&l.lock).unwrap_err().kind, ErrorKind::Locked);
    for round in 0..3u8 {
        let mut opened = open(&mut disk, &l, &u).unwrap();
        assert_eq!(opened.findings.mark, MarkCheck::Same);
        assert_eq!(opened.findings.read_only, []);
        assert_eq!(opened.objects.len(), usize::from(round));
        let mut w = opened.start_writing(&mut disk, &l, &u, false, NOW).unwrap();
        let big = vec![round; 300_000];
        w.commit(
            &mut disk,
            &u.key,
            &[put(round, &big)],
            &Fixed,
            &mut SystemRng,
        )
        .unwrap();
        save_mark(&mut disk, &l, &u, &w.position()).unwrap();
    }
    drop(lock);
    disk.lock(&l.lock).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
}

fn header(disk: &mut MemDisk, u: &Unlocked, path: &Path) -> SegmentHeader {
    read_segment_header(disk, path, &u.key, &u.header.vault())
        .unwrap()
        .0
}

/// The segment written last.
fn newest(disk: &mut MemDisk, l: &Layout, u: &Unlocked) -> PathBuf {
    let files = live(disk, l);
    files
        .into_iter()
        .max_by_key(|path| header(disk, u, path).attempt)
        .unwrap()
}

#[test]
fn two_writers_who_did_not_know_of_each_other_are_noticed() {
    let mut disk = MemDisk::default();
    let (u, l) = new(&mut disk);
    session(&mut disk, &l, &u, 10, &[(1, b"one")]);
    // The lock keeps this from happening; this is what is left if it did not.
    let mut one = open(&mut disk, &l, &u).unwrap();
    let mut a = one.start_writing(&mut disk, &l, &u, false, NOW).unwrap();
    let rng = &mut Seeded(20);
    a.commit(&mut disk, &u.key, &[put(2, b"a")], &Fixed, rng)
        .unwrap();
    let mut two = open(&mut disk, &l, &u).unwrap();
    let mut b = two.start_writing(&mut disk, &l, &u, false, NOW).unwrap();
    b.commit(&mut disk, &u.key, &[put(3, b"b")], &Fixed, rng)
        .unwrap();
    for content in [b"later", b"again"] {
        a.commit(&mut disk, &u.key, &[put(4, content)], &Fixed, rng)
            .unwrap();
    }
    let mut opened = open(&mut disk, &l, &u).unwrap();
    assert_eq!(opened.findings.read_only, [Reason::Unreachable]);
    let refused = opened.start_writing(&mut disk, &l, &u, true, NOW);
    assert_eq!(refused.unwrap_err().kind, ErrorKind::ReadOnly);
}

#[test]
fn a_header_naming_another_vault_does_not_hide_the_mark() {
    let mut disk = MemDisk::default();
    let (u, l) = new(&mut disk);
    session(&mut disk, &l, &u, 10, &[(1, b"one")]);
    let mut old = disk.clone();
    session(&mut disk, &l, &u, 20, &[(1, b"two")]);
    // The old vault is put back, and its first header names another vault.
    for path in [&l.mark, &l.header.outside] {
        old.put(path, disk.bytes(path).unwrap().to_vec());
    }
    let mut first = old.bytes(&l.header.first).unwrap().to_vec();
    first[8] ^= 1;
    old.put(&l.header.first, first);
    let (root, anchors) = (Path::new("vault"), Path::new("anchors"));
    let claimed = Layout::find(&mut old, root, anchors).unwrap();
    assert_ne!(claimed.mark, l.mark);
    assert_eq!(
        open(&mut old, &claimed, &u).unwrap_err().kind,
        ErrorKind::Damaged
    );
    let (found, unlocked) = unlock(&mut old, root, anchors, |disk, paths| {
        // The same bytes make the same key.
        open_team(disk, paths, new_team(&mut CountingRng(0)).unwrap().key)
    })
    .unwrap();
    assert_eq!(found.mark, l.mark);
    let opened = open(&mut old, &found, &unlocked).unwrap();
    assert_eq!(opened.findings.mark, MarkCheck::Older);
}

#[test]
fn a_first_transaction_that_is_cut_or_damaged_is_told() {
    let mut disk = MemDisk::default();
    let (u, l) = new(&mut disk);
    session(&mut disk, &l, &u, 10, &[(1, b"one")]);
    let mark = disk.bytes(&l.mark).unwrap().to_vec();
    let before = newest(&mut disk, &l, &u);
    let mut cut = 0;
    for at in 0.. {
        let mut disk = disk.clone();
        let mut opened = open(&mut disk, &l, &u).unwrap();
        let mut w = opened.start_writing(&mut disk, &l, &u, false, NOW).unwrap();
        disk.fail_at(at, Fault::Stop);
        let record = put(1, &[9; 5000]);
        let saved = w.commit(&mut disk, &u.key, &[record], &Fixed, &mut Seeded(20));
        disk.heal();
        if saved.is_ok() {
            break;
        }
        let last = newest(&mut disk, &l, &u);
        let begun = disk.bytes(&last).unwrap().len() as u64 > RECORDS_START;
        let found = open(&mut disk, &l, &u).unwrap();
        if last != before && begun && found.objects[&[1; 16]].content.len() == 3 {
            assert!(found.findings.torn, "stopped at {at}");
            cut += 1;
        }
    }
    assert!(cut > 0);

    // The same for one that was saved, with the mark a minute behind.
    session(&mut disk, &l, &u, 20, &[(1, b"two")]);
    disk.put(&l.mark, mark);
    let last = newest(&mut disk, &l, &u);
    let mut bytes = disk.bytes(&last).unwrap().to_vec();
    bytes[RECORDS_START as usize + 50] ^= 1;
    disk.put(&last, bytes);
    let mut opened = open(&mut disk, &l, &u).unwrap();
    assert!(opened.findings.torn);
    // It is put aside, and not told again.
    opened.start_writing(&mut disk, &l, &u, false, NOW).unwrap();
    assert_eq!(disk.list(&l.recovered).unwrap().len(), 1);
    assert!(!open(&mut disk, &l, &u).unwrap().findings.torn);
}

#[test]
fn after_compacting_it_is_not_worth_it_again() {
    let mut disk = MemDisk::default();
    let (u, l) = new(&mut disk);
    let big = vec![5u8; 1 << 20];
    let values: Vec<(u8, &[u8])> = (0..6).map(|_| (1, &big[..])).collect();
    let at = session(&mut disk, &l, &u, 10, &values);
    let opened = open(&mut disk, &l, &u).unwrap();
    let current: u64 = opened.objects.values().map(Record::stored_len).sum();
    let task = due(&mut disk, &l, &opened, current).unwrap().unwrap();
    assert!(task.all_history);
    let rng = &mut Seeded(30);
    let done = compact::compact(&mut disk, &l, &u, &at, Task::default(), NOW, rng, &|| false);
    let mut opened = done.unwrap().opened;
    opened.start_writing(&mut disk, &l, &u, false, NOW).unwrap();
    // The generation before is still there, but is not counted.
    let size: usize = live(&mut disk, &l)
        .iter()
        .map(|path| disk.bytes(path).unwrap().len())
        .sum();
    assert!(size > 7 << 20);
    assert!(due(&mut disk, &l, &opened, current).unwrap().is_none());
}

#[test]
fn writing_is_prepared_only_once() {
    let mut disk = MemDisk::default();
    let (u, l) = new(&mut disk);
    session(&mut disk, &l, &u, 10, &[(1, b"one")]);
    let last = newest(&mut disk, &l, &u);
    let mut bytes = disk.bytes(&last).unwrap().to_vec();
    bytes.extend_from_slice(b"half a record");
    disk.put(&last, bytes);
    let mut failures = 0;
    for at in 0.. {
        let mut disk = disk.clone();
        let mut opened = open(&mut disk, &l, &u).unwrap();
        assert!(opened.findings.torn);
        disk.fail_at(at, Fault::Once);
        let first = opened.start_writing(&mut disk, &l, &u, false, NOW);
        let reached = disk.operations() > at;
        disk.heal();
        let again = opened.start_writing(&mut disk, &l, &u, false, NOW);
        assert_eq!(again.unwrap_err().kind, ErrorKind::ReadOnly);
        failures += usize::from(first.is_err());
        // Opened again nothing is missing: the tail is kept.
        let mut opened = open(&mut disk, &l, &u).unwrap();
        opened.start_writing(&mut disk, &l, &u, false, NOW).unwrap();
        assert!(!disk.list(&l.recovered).unwrap().is_empty());
        if !reached {
            break;
        }
    }
    assert!(failures > 3);
}

const PASSWORD: &str = "invented password 01";

/// A personal vault of which an old copy is put back, keeping the newer mark and header
/// outside, and with these vault ids written into the two header copies.
fn renamed_and_old(ids: [u8; 2]) -> (MemDisk, Layout, fastnotes_vault::recovery::RecoveryKey) {
    let mut disk = MemDisk::default();
    let (u, recovery) = new_personal(
        PASSWORD,
        Argon2Params::MINIMUM,
        8 << 30,
        &mut CountingRng(3),
    )
    .unwrap();
    let l = layout(&u);
    create(&mut disk, &l, &u, NOW, &mut Seeded(1)).unwrap();
    session(&mut disk, &l, &u, 10, &[(1, b"one")]);
    let mut old = disk.clone();
    session(&mut disk, &l, &u, 20, &[(1, b"two")]);
    for path in [&l.mark, &l.header.outside] {
        old.put(path, disk.bytes(path).unwrap().to_vec());
    }
    for (path, id) in [&l.header.first, &l.header.second].into_iter().zip(ids) {
        let mut bytes = old.bytes(path).unwrap().to_vec();
        bytes[8..24].fill(id);
        old.put(path, bytes);
    }
    (old, l, recovery)
}

#[test]
fn both_header_copies_naming_another_vault_do_not_keep_it_shut() {
    let (root, anchors) = (Path::new("vault"), Path::new("anchors"));
    for ids in [[0xaa, 0xaa], [0xaa, 0xbb]] {
        let (mut disk, l, recovery) = renamed_and_old(ids);
        let by_password = unlock(&mut disk, root, anchors, |disk, paths| {
            open_with_password(disk, paths, PASSWORD, 8 << 30)
        });
        let by_recovery = unlock(&mut disk, root, anchors, |disk, paths| {
            open_with_recovery(disk, paths, &recovery)
        });
        for (found, unlocked) in [by_password.unwrap(), by_recovery.unwrap()] {
            assert_eq!(found.mark, l.mark);
            assert!(unlocked.copies.only_outside);
            let opened = open(&mut disk, &found, &unlocked).unwrap();
            assert_eq!(opened.findings.mark, MarkCheck::Older);
        }
        let wrong = unlock(&mut disk, root, anchors, |disk, paths| {
            open_with_password(disk, paths, "some other password", 8 << 30)
        });
        assert_eq!(wrong.unwrap_err().kind, ErrorKind::WrongSecretOrDamaged);
    }
}

#[test]
fn one_derivation_serves_every_claimed_vault() {
    let (root, anchors) = (Path::new("vault"), Path::new("anchors"));
    for password in [PASSWORD, "some other password"] {
        let (mut disk, ..) = renamed_and_old([0xaa, 0xbb]);
        let mut derived = Derived::default();
        let mut tried = 0;
        let done = unlock(&mut disk, root, anchors, |disk, paths| {
            tried += 1;
            open_with_password_again(disk, paths, password, 8 << 30, &mut derived)
        });
        assert_eq!(done.is_ok(), password == PASSWORD);
        assert!(tried > 1);
        assert_eq!(derived.made(), 1);
    }
}

#[test]
fn one_derivation_of_a_short_password_serves_every_claimed_vault() {
    let (root, anchors) = (Path::new("vault"), Path::new("anchors"));
    let (mut disk, l, recovery) = renamed_and_old([0xaa, 0xbb]);
    let unlocked = open_with_recovery(&mut disk, &l.header, &recovery).unwrap();
    let quick = Quick::new(&unlocked, "123456", 8 << 30, &mut Seeded(5)).unwrap();
    let mut derived = Derived::default();
    let mut tried = 0;
    unlock(&mut disk, root, anchors, |disk, paths| {
        tried += 1;
        open_with_quick_again(disk, paths, &quick, "123456", 8 << 30, &mut derived)
    })
    .unwrap();
    assert!(tried > 1);
    assert_eq!(derived.made(), 1);
}

#[test]
fn what_was_derived_from_one_password_opens_nothing_for_another() {
    let (mut disk, l, recovery) = renamed_and_old([0xaa, 0xbb]);
    let mut derived = Derived::default();
    open_with_password_again(&mut disk, &l.header, PASSWORD, 8 << 30, &mut derived).unwrap();
    let wrong = "some other password";
    let wrong = open_with_password_again(&mut disk, &l.header, wrong, 8 << 30, &mut derived);
    assert_eq!(wrong.unwrap_err().kind, ErrorKind::WrongSecretOrDamaged);

    let unlocked = open_with_recovery(&mut disk, &l.header, &recovery).unwrap();
    let quick = Quick::new(&unlocked, "123456", 8 << 30, &mut Seeded(5)).unwrap();
    let mut derived = Derived::default();
    let mut short = |typed: &str, derived: &mut Derived| {
        open_with_quick_again(&mut disk, &l.header, &quick, typed, 8 << 30, derived)
            .map(|_| ())
            .map_err(|error| error.kind)
    };
    short("123456", &mut derived).unwrap();
    assert_eq!(
        short("654321", &mut derived),
        Err(ErrorKind::WrongSecretOrDamaged)
    );
}

#[test]
fn keys_of_a_password_and_of_a_short_one_are_not_kept_together() {
    let (mut disk, l, recovery) = renamed_and_old([0xaa, 0xbb]);
    let unlocked = open_with_recovery(&mut disk, &l.header, &recovery).unwrap();
    let quick = Quick::new(&unlocked, PASSWORD, 8 << 30, &mut Seeded(5)).unwrap();
    let mut derived = Derived::default();
    let paths = &l.header;
    open_with_password_again(&mut disk, paths, PASSWORD, 8 << 30, &mut derived).unwrap();
    open_with_quick_again(&mut disk, paths, &quick, PASSWORD, 8 << 30, &mut derived).unwrap();
    open_with_password_again(&mut disk, paths, PASSWORD, 8 << 30, &mut derived).unwrap();
    assert_eq!(derived.made(), 3);
}

#[test]
fn a_wrong_secret_is_tried_once_when_all_files_name_one_vault() {
    let (mut disk, ..) = sample();
    let mut tried = 0;
    let wrong = unlock(
        &mut disk,
        Path::new("vault"),
        Path::new("anchors"),
        |_, _| {
            tried += 1;
            Err(ErrorKind::WrongSecretOrDamaged.into())
        },
    );
    assert_eq!(wrong.unwrap_err().kind, ErrorKind::WrongSecretOrDamaged);
    assert_eq!(tried, 1);
}

#[test]
fn only_a_few_claimed_vaults_are_tried_and_other_failures_end_it() {
    let (mut disk, ..) = sample();
    let (root, anchors) = (Path::new("vault"), Path::new("anchors"));
    for number in 0..8u8 {
        let mut bytes = b"FNSG\x01\x00\x01".to_vec();
        bytes.extend_from_slice(&[number; 16]);
        disk.put(&root.join("live").join(format!("{number}.fns")), bytes);
        // Only ids with a header outside the vault are tried.
        let outside = Layout::new(root, anchors, &[number; 16]).header.outside;
        disk.put(&outside, Vec::new());
    }
    for (kind, times) in [
        (ErrorKind::Damaged, 4),
        (ErrorKind::NotFound, 4),
        (ErrorKind::ParamsOutOfRange, 4),
        (ErrorKind::NewerVersion, 4),
        (ErrorKind::Io, 1),
        (ErrorKind::Cancelled, 1),
    ] {
        let mut tried = 0;
        let failed = unlock(&mut disk, root, anchors, |_, _| {
            tried += 1;
            Err(kind.into())
        });
        assert_eq!((failed.unwrap_err().kind, tried), (kind, times));
    }
}

/// Puts `count` segments ahead of the real ones, each claiming its own vault.
fn claiming_segments(disk: &mut MemDisk, count: u8) {
    for number in 0..count {
        let mut bytes = b"FNSG\x01\x00\x01".to_vec();
        bytes.extend_from_slice(&[number + 1; 16]);
        disk.put(
            &Path::new("vault/live").join(format!("!{number}.fns")),
            bytes,
        );
    }
}

#[test]
fn a_false_id_with_a_newer_version_opens_to_read_from_outside() {
    let (mut disk, l, _) = renamed_and_old([0xaa, 0xaa]);
    for path in [&l.header.first, &l.header.second] {
        let mut bytes = disk.bytes(path).unwrap().to_vec();
        bytes[4..6].copy_from_slice(&[0xff, 0x7f]);
        disk.put(path, bytes);
    }
    let (root, anchors) = (Path::new("vault"), Path::new("anchors"));
    let (found, unlocked) = unlock(&mut disk, root, anchors, |disk, paths| {
        open_with_password(disk, paths, PASSWORD, 8 << 30)
    })
    .unwrap();
    assert_eq!(found.mark, l.mark);
    assert!(unlocked.copies.only_outside && unlocked.copies.newer_version);
    let opened = open(&mut disk, &found, &unlocked).unwrap();
    assert!(opened.findings.read_only.contains(&Reason::NewerHeader));
    let wrong = unlock(&mut disk, root, anchors, |disk, paths| {
        open_with_password(disk, paths, "some other password", 8 << 30)
    });
    assert_eq!(wrong.unwrap_err().kind, ErrorKind::NewerVersion);
}

#[test]
fn claims_without_a_header_outside_take_no_place_of_others() {
    let (mut disk, l, _) = renamed_and_old([0xaa, 0xbb]);
    claiming_segments(&mut disk, 10);
    let (root, anchors) = (Path::new("vault"), Path::new("anchors"));
    let (found, _) = unlock(&mut disk, root, anchors, |disk, paths| {
        open_with_password(disk, paths, PASSWORD, 8 << 30)
    })
    .unwrap();
    assert_eq!(found.mark, l.mark);
}

#[test]
fn a_wrong_secret_is_tried_once_without_another_header_outside() {
    let (mut disk, ..) = sample();
    claiming_segments(&mut disk, 10);
    let mut tried = 0;
    let (root, anchors) = (Path::new("vault"), Path::new("anchors"));
    let wrong = unlock(&mut disk, root, anchors, |_, _| {
        tried += 1;
        Err(ErrorKind::WrongSecretOrDamaged.into())
    });
    assert_eq!(wrong.unwrap_err().kind, ErrorKind::WrongSecretOrDamaged);
    assert_eq!(tried, 1);
}

#[test]
fn a_history_file_that_looks_newer_leaves_the_others() {
    let (mut disk, u, l, _) = sample();
    tidy(&mut disk, &l, &u, Task::default(), &never).unwrap();
    session(&mut disk, &l, &u, 130, &[(1, b"five"), (1, b"six")]);
    tidy(&mut disk, &l, &u, Task::default(), &never).unwrap();
    let file = disk.list(&l.hist).unwrap().remove(0);
    let (all, _) = read_older(&mut disk, &l, &u).unwrap();
    let mut bytes = disk.bytes(&file).unwrap().to_vec();
    // The version, in both copies of the file header.
    for at in [4, 4096 + 4] {
        bytes[at..at + 2].copy_from_slice(&[0xff, 0x7f]);
    }
    disk.put(&file, bytes);
    let (some, whole) = read_older(&mut disk, &l, &u).unwrap();
    assert!(!whole && !some.is_empty() && some.len() < all.len());
}

#[test]
fn a_claim_that_asks_for_too_much_memory_does_not_hide_the_vault() {
    let (root, anchors) = (Path::new("vault"), Path::new("anchors"));
    let (mut disk, l, recovery) = renamed_and_old([0xaa, 0xaa]);
    let claimed = Layout::find(&mut disk, root, anchors).unwrap();
    assert_ne!(claimed.mark, l.mark);
    let found = unlock(&mut disk, root, anchors, |disk, paths| {
        if paths.outside == claimed.header.outside {
            return Err(ErrorKind::OutOfMemory.into());
        }
        open_with_recovery(disk, paths, &recovery)
    });
    assert_eq!(found.unwrap().0.mark, l.mark);
    // When nothing opens, more memory might have, whichever place asked for it.
    for short in [true, false] {
        let failed = unlock(&mut disk, root, anchors, |_, paths| {
            Err(match (paths.outside == claimed.header.outside) == short {
                true => ErrorKind::OutOfMemory,
                false => ErrorKind::Damaged,
            }
            .into())
        });
        assert_eq!(failed.unwrap_err().kind, ErrorKind::OutOfMemory, "{short}");
    }
}
