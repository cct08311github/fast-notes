//! The append writer, failed at each operation.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use fastnotes_vault::disk::{Disk, Fault, MemDisk};
use fastnotes_vault::env::{Clock, CountingRng};
use fastnotes_vault::keys::MasterKey;
use fastnotes_vault::segment::{read_segment, Record, RecordKind, Tail};
use fastnotes_vault::writer::{Position, Writer, SEGMENT_LIMIT};
use fastnotes_vault::Id;
use zeroize::Zeroizing;

const VAULT: Id = [0xA5; 16];

struct Fixed;
impl Clock for Fixed {
    fn now_ms(&self) -> u64 {
        1_767_225_600_000
    }
}

fn mk() -> MasterKey {
    MasterKey::from_bytes_for_test([7; 32])
}

fn put(content: u8) -> [Record; 1] {
    [Record {
        kind: RecordKind::Put,
        object: [content; 16],
        object_generation: 1,
        time_ms: 0,
        version: None,
        attachments: Vec::new(),
        content: Zeroizing::new(vec![content]),
    }]
}

fn writer(limit: u64) -> Writer<usize> {
    let mut writer = Writer::new("live".into(), VAULT, 1, 0, Position::start(&VAULT));
    writer.set_limit_for_test(limit);
    writer
}

/// Follows the chain as opening a vault would (§4): among the successors with
/// a Commit, the higher attempt; each segment only as far as its successor says.
fn saved(disk: &mut MemDisk) -> Vec<u8> {
    let paths = disk.list(Path::new("live")).unwrap();
    let read = |disk: &mut MemDisk, path: &PathBuf, before, bound| {
        read_segment(disk, path, &mk(), &VAULT, before, bound)
    };
    let mut out = Vec::new();
    // The segment reached, and the transaction number before it.
    let mut at: Option<(PathBuf, Id, u64)> = None;
    loop {
        let id = at.as_ref().map_or([0; 16], |a| a.1);
        // Attempt, path, number before it, committed length of this one.
        let mut next: Option<(u32, PathBuf, Id, u64, u64)> = None;
        for path in &paths {
            // A segment whose header never got written is no successor.
            let Ok(header) = read(disk, path, 0, None).map(|c| c.header) else {
                continue;
            };
            if header.previous != id {
                continue;
            }
            let number = match &at {
                None => 0,
                Some((p, _, before)) => {
                    read(disk, p, *before, Some(header.previous_len))
                        .unwrap()
                        .last_transaction
                }
            };
            let c = read(disk, path, number, None).unwrap();
            if !c.transactions.is_empty() && next.as_ref().is_none_or(|n| header.attempt > n.0) {
                next = Some((
                    header.attempt,
                    path.clone(),
                    header.segment,
                    number,
                    header.previous_len,
                ));
            }
        }
        if let Some((path, _, before)) = &at {
            let c = read(disk, path, *before, next.as_ref().map(|n| n.4)).unwrap();
            assert!(!matches!(c.tail, Tail::Middle(_)));
            for t in &c.transactions {
                out.extend(t.records.iter().map(|r| r.content[0]));
            }
        }
        match next {
            Some((_, path, id, number, _)) => at = Some((path, id, number)),
            None => return out,
        }
    }
}

/// Saves 1, 2, 3; a failed save is followed by saving something else (+100).
/// Returns what was reported saved, what failed, and whether the fault hit.
fn run(limit: u64, n: u64, fault: Fault) -> (MemDisk, Vec<u8>, Vec<u8>, bool) {
    let mut disk = MemDisk::default();
    let mut w = writer(limit);
    let mut rng = CountingRng(0);
    let (mut ok, mut failed) = (Vec::new(), Vec::new());
    disk.fail_at(n, fault);
    for value in [1u8, 2, 3] {
        let mut content = value;
        for _ in 0..2 {
            match w.commit(&mut disk, &mk(), &put(content), &Fixed, &mut rng) {
                Ok(_) => {
                    ok.push(content);
                    break;
                }
                Err(_) => {
                    failed.push(content);
                    content += 100;
                }
            }
        }
    }
    let hit = disk.operations() > n;
    disk.heal();
    (disk, ok, failed, hit)
}

#[test]
fn one_failure_at_each_operation() {
    // Every transaction in one segment, and each in its own.
    for limit in [SEGMENT_LIMIT, 8192] {
        for n in 0.. {
            let (mut disk, ok, failed, hit) = run(limit, n, Fault::Once);
            assert_eq!(ok.len(), 3, "{limit} {n}");
            assert_eq!(saved(&mut disk), ok, "{limit} {n}: failed {failed:?}");
            if !hit {
                assert!(failed.is_empty() && n > 5);
                break;
            }
            assert_eq!(failed.len(), 1);
        }
    }
}

#[test]
fn stopped_at_each_operation() {
    for limit in [SEGMENT_LIMIT, 8192] {
        for n in 0.. {
            let (mut disk, ok, failed, hit) = run(limit, n, Fault::Stop);
            let got = saved(&mut disk);
            // What was reported saved, perhaps with the whole transaction
            // that was in flight.
            assert!(got.starts_with(&ok), "{limit} {n}: {got:?}");
            assert!(got.len() <= ok.len() + 1);
            if let Some(extra) = got.get(ok.len()) {
                assert!(failed.contains(extra));
            }
            if !hit {
                break;
            }
        }
    }
}

#[test]
fn second_and_third_segment_after_repeated_failures() {
    let mut disk = MemDisk::default();
    let mut w = writer(SEGMENT_LIMIT);
    let mut rng = CountingRng(0);
    w.commit(&mut disk, &mk(), &put(1), &Fixed, &mut rng)
        .unwrap();
    let good = w.position();
    // The append, then the whole of the next new segment's sync.
    disk.fail_at(1, Fault::Once);
    assert!(w
        .commit(&mut disk, &mk(), &put(2), &Fixed, &mut rng)
        .is_err());
    disk.fail_at(2, Fault::Once);
    assert!(w
        .commit(&mut disk, &mk(), &put(3), &Fixed, &mut rng)
        .is_err());
    assert_eq!(w.position(), good);
    disk.heal();
    w.commit(&mut disk, &mk(), &put(4), &Fixed, &mut rng)
        .unwrap();
    assert_eq!(saved(&mut disk), [1, 4]);
    let last = disk
        .list(Path::new("live"))
        .unwrap()
        .iter()
        .filter_map(|p| read_segment(&mut disk, p, &mk(), &VAULT, 1, None).ok())
        .map(|c| (c.header.attempt, c.header.previous))
        .max();
    assert_eq!(last, Some((2, good.segment)));
}

#[test]
fn a_refused_transaction_keeps_the_segment() {
    let mut disk = MemDisk::default();
    let mut w = writer(SEGMENT_LIMIT);
    let mut rng = CountingRng(0);
    w.commit(&mut disk, &mk(), &put(1), &Fixed, &mut rng)
        .unwrap();
    assert!(w.commit(&mut disk, &mk(), &[], &Fixed, &mut rng).is_err());
    w.commit(&mut disk, &mk(), &put(2), &Fixed, &mut rng)
        .unwrap();
    assert_eq!(disk.list(Path::new("live")).unwrap().len(), 1);
    assert_eq!(saved(&mut disk), [1, 2]);
}
