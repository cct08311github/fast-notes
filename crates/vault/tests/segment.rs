//! Segment files: vectors, tampering, truncation, reordering.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};

use common::{array, hex, load};
use fastnotes_vault::disk::{Fault, MemDisk};
use fastnotes_vault::env::CountingRng;
use fastnotes_vault::keys::MasterKey;
use fastnotes_vault::segment::*;
use fastnotes_vault::{ErrorKind, Id, Result};
use zeroize::Zeroizing;

const VECTORS: &str = include_str!("vectors/format_v1.txt");
const VAULT: Id = [0xA5; 16];
const CLOCK: u64 = 1_767_225_600_000;
const START: usize = RECORDS_START as usize;

fn mk() -> MasterKey {
    MasterKey::from_bytes_for_test(std::array::from_fn(|i| i as u8))
}

fn record(kind: RecordKind, object: Id, generation: u64, time_ms: u64, content: &[u8]) -> Record {
    Record {
        kind,
        object,
        object_generation: generation,
        time_ms,
        version: None,
        attachments: Vec::new(),
        content: Zeroizing::new(content.to_vec()),
    }
}

fn header(segment: Id, previous: Id, previous_len: u64, previous_chain: Chain) -> SegmentHeader {
    SegmentHeader {
        kind: SegmentKind::Live,
        vault: VAULT,
        segment,
        generation: 1,
        attempt: 0,
        previous,
        previous_len,
        previous_chain,
    }
}

fn read(disk: &mut MemDisk, path: &Path) -> Result<SegmentContent> {
    read_segment(disk, path, &mk(), &VAULT, 0, None)
}

/// Number, then object, generation and content of each record.
type Applied = Vec<(u64, Vec<(Id, u64, Vec<u8>)>)>;

/// Comparable form of what was applied.
fn applied(c: &SegmentContent) -> Applied {
    c.transactions
        .iter()
        .map(|t| {
            let records = t
                .records
                .iter()
                .map(|r| (r.object, r.object_generation, r.content.to_vec()))
                .collect();
            (t.number, records)
        })
        .collect()
}

/// Three transactions of one, two and one records. Returns the disk, the path,
/// and the offset after each Commit, starting with that of an empty segment.
fn sample() -> (MemDisk, PathBuf, Vec<usize>) {
    let mut disk = MemDisk::default();
    let mut rng = CountingRng(0);
    let mut segment = Segment::create(
        &mut disk,
        Path::new("live"),
        &mk(),
        header([0x5B; 16], [0; 16], 0, chain_start(&VAULT)),
        0,
    )
    .unwrap();
    let mut ends = vec![START];
    for records in [
        vec![record(RecordKind::Put, [1; 16], 1, CLOCK, b"alpha")],
        vec![
            record(RecordKind::Put, [2; 16], 1, CLOCK, b"bravo"),
            record(RecordKind::Delete, [1; 16], 2, CLOCK, b""),
        ],
        vec![record(RecordKind::Put, [3; 16], 1, CLOCK, b"delta")],
    ] {
        segment
            .append(&mut disk, &records, CLOCK, &mut rng)
            .unwrap();
        ends.push(segment.committed_len() as usize);
    }
    let path = segment.path().to_path_buf();
    (disk, path, ends)
}

/// Offsets and lengths of the records in a good file.
fn records(bytes: &[u8]) -> Vec<(usize, usize)> {
    let mut at = START;
    let mut out = Vec::new();
    while at < bytes.len() {
        let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize + 40;
        out.push((at, len));
        at += len;
    }
    out
}

#[test]
fn format_vectors() {
    let v = load(VECTORS);
    let mut disk = MemDisk::default();
    let mut rng = CountingRng(0);
    let mut time = CLOCK;
    let mut tick = || {
        time += 1000;
        time - 1000
    };
    assert_eq!(
        chain_start(&VAULT),
        array::<32>(v["chain.0"]),
        "start of the chain"
    );

    let mut first = Segment::create(
        &mut disk,
        Path::new("live"),
        &mk(),
        header([0x5B; 16], [0; 16], 0, chain_start(&VAULT)),
        0,
    )
    .unwrap();
    let checkpoint = record(RecordKind::Checkpoint, [0; 16], 0, tick(), b"checkpoint");
    let commit = tick();
    first
        .append(&mut disk, &[checkpoint], commit, &mut rng)
        .unwrap();
    assert_eq!(first.chain(), array::<32>(v["chain.1"]));
    let mut note = record(
        RecordKind::Put,
        [0x11; 16],
        1,
        tick(),
        "first note 第一則".as_bytes(),
    );
    note.attachments.push([0x77; 16]);
    let commit = tick();
    first.append(&mut disk, &[note], commit, &mut rng).unwrap();
    assert_eq!(first.chain(), array::<32>(v["chain.2"]));
    assert_eq!(v["first.len"], first.committed_len().to_string());

    let mut second = Segment::create(
        &mut disk,
        Path::new("live"),
        &mk(),
        header([0x5C; 16], [0x5B; 16], first.committed_len(), first.chain()),
        first.last_transaction(),
    )
    .unwrap();
    let changes = [
        record(RecordKind::Put, [0x22; 16], 1, tick(), b"second note"),
        record(RecordKind::Delete, [0x11; 16], 2, tick(), b""),
    ];
    let commit = tick();
    second
        .append(&mut disk, &changes, commit, &mut rng)
        .unwrap();
    assert_eq!(second.chain(), array::<32>(v["chain.3"]));

    assert_eq!(disk.bytes(first.path()).unwrap(), hex(v["first.file"]));
    assert_eq!(disk.bytes(second.path()).unwrap(), hex(v["second.file"]));

    // And the other way, as a chain.
    let mut disk = MemDisk::default();
    disk.put(Path::new("a"), hex(v["first.file"]));
    disk.put(Path::new("b"), hex(v["second.file"]));
    let b = read_segment(&mut disk, Path::new("b"), &mk(), &VAULT, 2, None).unwrap();
    let a = read_segment(
        &mut disk,
        Path::new("a"),
        &mk(),
        &VAULT,
        0,
        Some(b.header.previous_len),
    )
    .unwrap();
    assert_eq!(a.tail, Tail::Clean);
    assert_eq!(b.tail, Tail::Clean);
    assert_eq!(a.chain, b.header.previous_chain);
    assert_eq!(a.transactions[1].records[0].attachments, [[0x77; 16]]);
    assert_eq!(b.transactions[0].records.len(), 2);
    assert_eq!(b.last_transaction, 3);
}

#[test]
fn a_successor_bounds_what_is_read() {
    let (mut disk, path, ends) = sample();
    let good = disk.bytes(&path).unwrap().to_vec();
    let bounded = |disk: &mut MemDisk, len| {
        read_segment(disk, &path, &mk(), &VAULT, 0, Some(len as u64)).unwrap()
    };
    // Bytes past the recorded length are neither read nor damage.
    let mut bad = good.clone();
    bad[ends[2]] ^= 1;
    disk.put(&path, bad);
    let c = bounded(&mut disk, ends[2]);
    assert_eq!((c.tail, c.transactions.len()), (Tail::Clean, 2));
    // Short of it is a hole in the middle.
    disk.put(&path, good[..ends[2] - 1].to_vec());
    assert_eq!(
        bounded(&mut disk, ends[2]).tail,
        Tail::Middle(ends[1] as u64)
    );
}

/// The fixed list of places where a change may leave the content as it was:
/// everything before the records (two header copies and unused bytes).
#[test]
fn every_byte_changed() {
    let (mut disk, path, ends) = sample();
    let good = disk.bytes(&path).unwrap().to_vec();
    let all = applied(&read(&mut disk, &path).unwrap());
    assert_eq!(all.len(), 3);
    for at in 0..good.len() {
        for value in [
            good[at] ^ 1,
            good[at] ^ 0x80,
            if good[at] == 0 { 0xFF } else { 0 },
        ] {
            let mut bad = good.clone();
            bad[at] = value;
            disk.put(&path, bad);
            let result = read(&mut disk, &path);
            if at < START {
                match result {
                    Ok(c) => {
                        assert_eq!(applied(&c), all, "byte {at}");
                        assert_eq!(c.tail, Tail::Clean);
                    }
                    // A version number raised in either copy.
                    Err(e) => {
                        assert_eq!(e.kind, ErrorKind::NewerVersion, "byte {at}");
                        assert!([4, 5, 4100, 4101].contains(&at));
                    }
                }
                continue;
            }
            let c = result.unwrap();
            let hit = ends.iter().filter(|e| **e <= at).count() - 1;
            assert_eq!(applied(&c), all[..hit], "byte {at} set to {value}");
            let tail = if hit == 2 {
                Tail::Torn(ends[hit] as u64)
            } else {
                // The offset of the damaged record is inside transaction `hit`.
                assert!(
                    matches!(c.tail, Tail::Middle(o) if o as usize <= at),
                    "byte {at}"
                );
                c.tail
            };
            assert_eq!(c.tail, tail, "byte {at}");
        }
    }
}

#[test]
fn truncated_at_every_length() {
    let (mut disk, path, ends) = sample();
    let good = disk.bytes(&path).unwrap().to_vec();
    let all = applied(&read(&mut disk, &path).unwrap());
    for len in 0..good.len() {
        disk.put(&path, good[..len].to_vec());
        match read(&mut disk, &path) {
            Err(e) => {
                assert!(len < FILE_HEADER_LEN, "length {len}");
                assert_eq!(e.kind, ErrorKind::Damaged);
            }
            Ok(c) => {
                let whole = ends.iter().filter(|e| **e <= len).count().saturating_sub(1);
                assert_eq!(applied(&c), all[..whole], "length {len}");
                assert_eq!(c.tail == Tail::Clean, ends.contains(&len), "length {len}");
                assert!(!matches!(c.tail, Tail::Middle(_)), "length {len}");
            }
        }
    }
}

#[test]
fn a_transaction_without_commit_is_not_applied() {
    let (mut disk, path, ends) = sample();
    let good = disk.bytes(&path).unwrap().to_vec();
    let all = records(&good);
    // The last record is the last Commit.
    let (commit, _) = all[all.len() - 1];
    disk.put(&path, good[..commit].to_vec());
    let c = read(&mut disk, &path).unwrap();
    assert_eq!(c.transactions.len(), 2);
    assert_eq!(c.tail, Tail::Torn(ends[2] as u64));
}

#[test]
fn records_swapped_repeated_and_moved() {
    let (mut disk, path, _) = sample();
    let good = disk.bytes(&path).unwrap().to_vec();
    let all = applied(&read(&mut disk, &path).unwrap());
    let r = records(&good);
    let piece = |i: usize| good[r[i].0..r[i].0 + r[i].1].to_vec();
    let check = |disk: &mut MemDisk, bytes: Vec<u8>, what: &str| {
        // All three survive only if the good file is still there in front.
        let whole = bytes.starts_with(&good);
        disk.put(&path, bytes);
        let c = read(disk, &path).unwrap();
        let n = c.transactions.len();
        assert!(n < 3 || whole, "{what}");
        assert_eq!(applied(&c), all[..n], "{what}");
        assert_ne!(c.tail, Tail::Clean, "{what}");
    };
    // Every pair of records of equal length trades places.
    for i in 0..r.len() {
        for j in i + 1..r.len() {
            if r[i].1 == r[j].1 {
                let mut bad = good.clone();
                bad[r[i].0..r[i].0 + r[i].1].copy_from_slice(&piece(j));
                bad[r[j].0..r[j].0 + r[j].1].copy_from_slice(&piece(i));
                check(&mut disk, bad, "swapped");
            }
        }
    }
    for i in 0..r.len() {
        let mut bad = good.clone();
        bad.extend(piece(i));
        check(&mut disk, bad, "repeated at the end");
        let mut bad = good[..r[i].0].to_vec();
        bad.extend(piece(i));
        bad.extend(&good[r[i].0..]);
        check(&mut disk, bad, "repeated in place");
        let mut bad = good[..r[i].0].to_vec();
        bad.extend(&good[r[i].0 + r[i].1..]);
        check(&mut disk, bad, "removed");
    }
}

#[test]
fn records_and_headers_of_another_segment() {
    let (mut disk, path, _) = sample();
    let good = disk.bytes(&path).unwrap().to_vec();
    // The same records, nonces and times in a segment of another id.
    let mut other = Segment::create(
        &mut disk,
        Path::new("live"),
        &mk(),
        header([0x5C; 16], [0; 16], 0, chain_start(&VAULT)),
        0,
    )
    .unwrap();
    let alpha = record(RecordKind::Put, [1; 16], 1, CLOCK, b"alpha");
    other
        .append(&mut disk, &[alpha], CLOCK, &mut CountingRng(0))
        .unwrap();
    let foreign = disk.bytes(other.path()).unwrap().to_vec();
    let mut bad = good[..START].to_vec();
    bad.extend(&foreign[START..]);
    disk.put(&path, bad);
    assert!(read(&mut disk, &path).unwrap().transactions.is_empty());
    // Two copies that authenticate and differ.
    let mut bad = good.clone();
    bad[4096..START].copy_from_slice(&foreign[4096..START]);
    disk.put(&path, bad);
    assert_eq!(read(&mut disk, &path).unwrap_err().kind, ErrorKind::Damaged);
    let failed = rescue_segment(&mut disk, &path, &mk(), &VAULT, |_| panic!());
    assert_eq!(failed.unwrap_err().kind, ErrorKind::Damaged);
    // Another key, another vault.
    disk.put(&path, good);
    let wrong = MasterKey::from_bytes_for_test([9; 32]);
    assert!(read_segment(&mut disk, &path, &wrong, &VAULT, 0, None).is_err());
    assert!(read_segment(&mut disk, &path, &mk(), &[0; 16], 0, None).is_err());
}

#[test]
fn absurd_lengths_are_refused_before_allocation() {
    let (mut disk, path, _) = sample();
    let good = disk.bytes(&path).unwrap().to_vec();
    for (at, _) in records(&good) {
        for len in [0, 15, MAX_SEALED as u32, MAX_SEALED as u32 + 1, u32::MAX] {
            let mut bad = good.clone();
            bad[at + 4..at + 8].copy_from_slice(&len.to_le_bytes());
            disk.put(&path, bad);
            let c = read(&mut disk, &path).unwrap();
            assert_ne!(c.tail, Tail::Clean);
            assert!(c.transactions.len() < 3);
        }
    }
    // A file full of markers is searched with bounded work.
    let mut bad = good[..START].to_vec();
    for _ in 0..20_000 {
        bad.extend(b"FNR1\x00\x00\x01\x00");
    }
    disk.put(&path, bad);
    assert!(read(&mut disk, &path).unwrap().transactions.is_empty());
}

#[test]
fn team_version_survives_and_large_records_are_refused() {
    let (mut disk, _, _) = sample();
    let mut segment = Segment::create(
        &mut disk,
        Path::new("team"),
        &mk(),
        header([0x5D; 16], [0; 16], 0, chain_start(&VAULT)),
        0,
    )
    .unwrap();
    let version = VersionId {
        seat: [4; 16],
        sequence: 5,
        index: 6,
    };
    let mut put = record(RecordKind::Put, [1; 16], 1, CLOCK, b"x");
    put.version = Some(version);
    segment
        .append(&mut disk, &[put], CLOCK, &mut CountingRng(0))
        .unwrap();
    let huge = record(RecordKind::Put, [1; 16], 1, CLOCK, &vec![0; MAX_SEALED]);
    let e = segment
        .append(&mut disk, &[huge], CLOCK, &mut CountingRng(0))
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::TooLarge);
    let c = read(&mut disk, segment.path()).unwrap();
    assert_eq!(c.transactions[0].records[0].version, Some(version));
    assert_eq!(c.tail, Tail::Clean);
    assert_eq!(format!("{:?}", c.transactions[0].records[0]), "Record");
    assert_eq!(format!("{segment:?}"), "Segment");
}

#[test]
fn a_segment_is_dropped_after_a_failure() {
    let mut disk = MemDisk::default();
    let mut segment = Segment::create(
        &mut disk,
        Path::new("live"),
        &mk(),
        header([0x5B; 16], [0; 16], 0, chain_start(&VAULT)),
        0,
    )
    .unwrap();
    let put = [record(RecordKind::Put, [1; 16], 1, CLOCK, b"alpha")];
    disk.fail_at(0, Fault::Once);
    assert!(segment
        .append(&mut disk, &put, CLOCK, &mut CountingRng(0))
        .is_err());
    let writes = disk.operations();
    assert!(segment
        .append(&mut disk, &put, CLOCK, &mut CountingRng(0))
        .is_err());
    assert_eq!(disk.operations(), writes, "nothing more was touched");
}

#[test]
fn rescue_limits_tails_to_recovered_and_reports_a_truncated_header_area() {
    let tail = Path::new("only.TAIL");
    assert!(!rescue_file(tail, false));
    assert!(rescue_file(tail, true));
    let (mut disk, path, _) = sample();
    let bytes = disk.bytes(&path).unwrap()[..FILE_HEADER_LEN].to_vec();
    disk.put(&path, bytes);
    let scan = rescue_segment(&mut disk, &path, &mk(), &VAULT, |_| panic!()).unwrap();
    assert!(scan.damaged && !scan.limited);
}

#[test]
fn rescue_crosses_a_hole_without_trusting_the_commit_or_taking_a_bad_record() {
    let (mut disk, path, _) = sample();
    let mut bytes = disk.bytes(&path).unwrap().to_vec();
    let positions = records(&bytes);
    bytes[positions[1].0 + 40] ^= 1; // The first Commit.
    bytes[positions[2].0 + 4..positions[2].0 + 8].fill(0xff); // The next Put.
    disk.put(&path, bytes.clone());
    let mut kept = Vec::new();
    let scan = rescue_segment(&mut disk, &path, &mk(), &VAULT, |r| {
        kept.push((r.object, r.kind, r.content.to_vec()));
        Ok(())
    })
    .unwrap();
    assert!(scan.damaged && !scan.limited);
    assert_eq!(
        kept,
        [
            ([1; 16], RecordKind::Put, b"alpha".to_vec()),
            ([1; 16], RecordKind::Delete, Vec::new()),
            ([3; 16], RecordKind::Put, b"delta".to_vec()),
        ]
    );
    assert_eq!(disk.bytes(&path).unwrap(), bytes);
    assert!(read(&mut disk, &path).unwrap().transactions.is_empty());
}

#[test]
fn rescue_budgets_each_marker_even_when_its_length_is_invalid() {
    let (mut disk, path, _) = sample();
    let mut bytes = disk.bytes(&path).unwrap()[..START].to_vec();
    bytes.extend(b"FNR1".repeat(32_768));
    let budget = bytes.len() as u64 * 4;
    disk.put(&path, bytes);
    let scan = rescue_segment(&mut disk, &path, &mk(), &VAULT, |_| panic!()).unwrap();
    assert!(scan.limited && scan.damaged);
    assert!((budget - 39..=budget).contains(&scan.tried));
    assert!(disk.operations() < 16_000);
}

#[test]
fn rescue_reads_a_marker_straddling_two_blocks_once_and_checks_the_vault() {
    let mut disk = MemDisk::default();
    let mut segment = Segment::create(
        &mut disk,
        Path::new("live"),
        &mk(),
        header([81; 16], [0; 16], 0, chain_start(&VAULT)),
        0,
    )
    .unwrap();
    let mut large = record(RecordKind::Put, [1; 16], 1, CLOCK, b"");
    let len = 65_534 - large.stored_len() as usize;
    large.content.resize(len, 1);
    let next = record(RecordKind::Put, [2; 16], 1, CLOCK, b"kept");
    segment
        .append(&mut disk, &[large, next], CLOCK, &mut CountingRng(1))
        .unwrap();
    let path = segment.path();
    let mut bytes = disk.bytes(path).unwrap().to_vec();
    bytes[0] ^= 1; // The second header still holds.
    bytes[START] ^= 1;
    disk.put(path, bytes);
    let mut kept = Vec::new();
    rescue_segment(&mut disk, path, &mk(), &VAULT, |r| {
        kept.push(r.content.to_vec());
        Ok(())
    })
    .unwrap();
    assert_eq!(kept, [b"kept"]);
    assert!(rescue_segment(&mut disk, path, &mk(), &[7; 16], |_| panic!()).is_err());
}

#[test]
fn rescue_stops_immediately_at_cancellation_or_the_capacity_limit() {
    let (mut disk, path, _) = sample();
    for kind in [ErrorKind::Cancelled, ErrorKind::TooLarge] {
        let mut calls = 0;
        let stopped = rescue_segment(&mut disk, &path, &mk(), &VAULT, |_| {
            calls += 1;
            Err(kind.into())
        });
        assert_eq!(stopped.unwrap_err().kind, kind);
        assert_eq!(calls, 1);
    }
}

#[test]
fn rescue_reads_a_saved_tail_only_at_its_original_offset() {
    let (mut disk, path, ends) = sample();
    let file = disk.bytes(&path).unwrap().to_vec();
    let tail = Path::new("recovered/saved.tail");
    let start = ends[1];
    let mut bytes = file[..FILE_HEADER_LEN].to_vec();
    bytes.extend((start as u64).to_le_bytes());
    bytes.extend(&file[start..]);
    disk.put(tail, bytes.clone());
    let mut kept = Vec::new();
    let scan = rescue_segment(&mut disk, tail, &mk(), &VAULT, |r| {
        kept.push(r.object);
        Ok(())
    })
    .unwrap();
    assert_eq!(kept, [[2; 16], [1; 16], [3; 16]]);
    assert!(!scan.damaged);
    assert_eq!(disk.bytes(tail).unwrap(), bytes);

    for n in [0, FILE_HEADER_LEN - 1, FILE_HEADER_LEN + 7] {
        disk.put(tail, bytes[..n].to_vec());
        let failed = rescue_segment(&mut disk, tail, &mk(), &VAULT, |_| panic!());
        assert_eq!(failed.unwrap_err().kind, ErrorKind::Damaged);
    }
    let upper = tail.with_extension("TAIL");
    disk.put(&upper, bytes.clone());
    let mut count = 0;
    rescue_segment(&mut disk, &upper, &mk(), &VAULT, |_| {
        count += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(count, 3);

    for at in [0, start as u64 + 1, u64::MAX] {
        bytes[FILE_HEADER_LEN..FILE_HEADER_LEN + 8].copy_from_slice(&at.to_le_bytes());
        disk.put(tail, bytes.clone());
        let failed = rescue_segment(&mut disk, tail, &mk(), &VAULT, |_| panic!());
        assert!(failed.is_err() || failed.unwrap().damaged);
    }
}

#[test]
fn rescue_never_treats_a_checkpoint_as_user_content() {
    let mut disk = MemDisk::default();
    let mut segment = Segment::create(
        &mut disk,
        Path::new("live"),
        &mk(),
        header([52; 16], [0; 16], 0, chain_start(&VAULT)),
        0,
    )
    .unwrap();
    let item = record(RecordKind::Checkpoint, [0; 16], 1, CLOCK, b"checkpoint");
    segment
        .append(&mut disk, &[item], CLOCK, &mut CountingRng(1))
        .unwrap();
    let scan = rescue_segment(&mut disk, segment.path(), &mk(), &VAULT, |_| panic!()).unwrap();
    assert!(!scan.damaged);
}
