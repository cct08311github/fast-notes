//! Attachments: lengths, tampering, failures and waste.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::Path;

use fastnotes_vault::attachment::*;
use fastnotes_vault::compact::{compact, Task};
use fastnotes_vault::disk::{Disk, Fault, MemDisk};
use fastnotes_vault::env::{CountingRng, SystemClock, SystemRng};
use fastnotes_vault::header::{new_team, Unlocked};
use fastnotes_vault::open::{create, open, Layout};
use fastnotes_vault::segment::{Record, RecordKind};
use fastnotes_vault::{ErrorKind, Id, Result};
use zeroize::Zeroizing;

fn vault() -> (Unlocked, Layout) {
    let u = new_team(&mut CountingRng(0)).unwrap();
    let l = Layout::new(Path::new("v"), Path::new("a"), &u.header.vault());
    (u, l)
}

fn bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

fn read(disk: &mut MemDisk, l: &Layout, u: &Unlocked, stored: &Stored) -> Result<Vec<u8>> {
    let a = Attachment::open(disk, l, u, stored)?;
    let mut out = Vec::new();
    for i in 0..a.chunks() {
        out.extend_from_slice(&a.chunk(disk, i)?);
    }
    assert!(a.chunk(disk, a.chunks()).is_err());
    Ok(out)
}

#[test]
fn any_length_comes_back() {
    let (u, l) = vault();
    let mut disk = MemDisk::default();
    for len in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK, 2 * CHUNK + 9] {
        let clear = bytes(len);
        let stored = add(&mut disk, &l, &u, &mut &clear[..], &mut SystemRng).unwrap();
        assert_eq!(stored.len, len as u64);
        assert_eq!(read(&mut disk, &l, &u, &stored).unwrap(), clear);
        let file = disk.bytes(&path(&l, &stored.id)).unwrap();
        assert!(len < 32 || !file.windows(32).any(|w| w == &clear[..32]));
    }
}

#[test]
fn changed_cut_moved_and_swapped() {
    let (u, l) = vault();
    let mut disk = MemDisk::default();
    let clear = bytes(2 * CHUNK + 50);
    let stored = add(&mut disk, &l, &u, &mut &clear[..], &mut SystemRng).unwrap();
    let other = add(&mut disk, &l, &u, &mut &clear[..], &mut SystemRng).unwrap();
    let place = path(&l, &stored.id);
    let good = disk.bytes(&place).unwrap().to_vec();
    let mut try_with = |bad: Vec<u8>, len: u64| {
        disk.put(&place, bad);
        read(&mut disk, &l, &u, &Stored { id: stored.id, len })
    };
    for at in (0..58).chain([58, 5000, 58 + CHUNK, good.len() - 1]) {
        let mut bad = good.clone();
        bad[at] ^= 1;
        assert!(try_with(bad, stored.len).is_err(), "{at}");
    }
    let sealed = CHUNK + 16;
    // Cut at a chunk, with a record that says so; two chunks exchanged.
    assert!(try_with(good[..58 + sealed].to_vec(), CHUNK as u64).is_err());
    let mut swapped = good.clone();
    swapped[58..58 + 2 * sealed].rotate_left(sealed);
    assert!(try_with(swapped, stored.len).is_err());
    assert!(try_with([&good[..], &[0]].concat(), stored.len).is_err());
    assert!(try_with(good.clone(), stored.len - 1).is_err());
    assert!(try_with(good.clone(), u64::MAX).is_err());
    let mut newer = good.clone();
    newer[4] = 2;
    assert_eq!(
        try_with(newer, stored.len).unwrap_err().kind,
        ErrorKind::NewerVersion
    );
    assert!(try_with(good, stored.len).is_ok());
    let foreign = disk.bytes(&path(&l, &other.id)).unwrap().to_vec();
    disk.put(&place, foreign);
    assert!(read(&mut disk, &l, &u, &stored).is_err());
}

#[test]
fn a_failure_leaves_no_file() {
    let (u, l) = vault();
    for n in 0.. {
        let mut disk = MemDisk::default();
        disk.fail_at(n, Fault::Once);
        let made = add(&mut disk, &l, &u, &mut &bytes(100)[..], &mut CountingRng(3));
        disk.heal();
        if let Ok(stored) = made {
            assert_eq!(read(&mut disk, &l, &u, &stored).unwrap(), bytes(100));
            break;
        }
        let place = path(&l, &std::array::from_fn(|i| 3 + i as u8));
        assert!(disk.bytes(&place).is_none(), "{n}");
    }
}

/// Unreferred files go to the trash and, later, away; purging takes at once
/// what only the purged object referred to.
#[test]
fn waste_is_put_in_the_trash_and_purged() {
    let (u, l) = vault();
    let mut disk = MemDisk::default();
    create(&mut disk, &l, &u, 1000, &mut SystemRng).unwrap();
    let mut store = || {
        add(&mut disk, &l, &u, &mut &bytes(10)[..], &mut SystemRng)
            .unwrap()
            .id
    };
    let (shared, old, current, waste): (Id, Id, Id, Id) = (store(), store(), store(), store());
    let mut opened = open(&mut disk, &l, &u).unwrap();
    let mut w = opened.start_writing(&mut disk, &l, &u, false, 1).unwrap();
    for (object, attachments) in [
        (1, vec![shared, old]),
        (1, vec![current]),
        (2, vec![shared]),
    ] {
        let record = Record {
            kind: RecordKind::Put,
            object: [object; 16],
            object_generation: 1,
            time_ms: 1000,
            version: None,
            attachments,
            content: Zeroizing::new(vec![1]),
        };
        w.commit(&mut disk, &u.key, &[record], &SystemClock, &mut SystemRng)
            .unwrap();
    }
    let at = w.position();
    drop(w);
    let run = |disk: &mut MemDisk, at, purge: &[Id]| {
        let task = Task {
            purge,
            all_history: true,
        };
        compact(disk, &l, &u, at, task, 2000, &mut SystemRng, &|| false).unwrap()
    };
    let done = run(&mut disk, &at, &[]);
    let referenced = done.referenced.unwrap();
    assert_eq!(referenced, BTreeSet::from([shared, old, current]));
    assert_eq!(discard(&mut disk, &l, &referenced, 5000).unwrap(), 1);
    assert!(disk.bytes(&path(&l, &waste)).is_none());
    let trash = l.attachments.join("trash");
    empty_trash(&mut disk, &l, 5000).unwrap();
    assert_eq!(disk.list(&trash).unwrap().len(), 1);
    empty_trash(&mut disk, &l, 5001).unwrap();
    assert!(disk.list(&trash).unwrap().is_empty());

    // One of the purged object's files is already in the trash.
    let without: BTreeSet<Id> = [shared, current].into();
    discard(&mut disk, &l, &without, 6000).unwrap();
    let done = run(&mut disk, &done.opened.position, &[[1; 16]]);
    assert!(done.left_behind.is_empty());
    assert!(disk.bytes(&path(&l, &shared)).is_some());
    assert!(disk.bytes(&path(&l, &current)).is_none());
    assert!(disk.list(&trash).unwrap().is_empty());
}

/// What was kept under another name is part of what is purged.
#[test]
fn purging_takes_what_was_kept_under_another_name() {
    let (u, l) = vault();
    let mut disk = MemDisk::default();
    create(&mut disk, &l, &u, 1000, &mut SystemRng).unwrap();
    let mut store = || {
        add(&mut disk, &l, &u, &mut &bytes(10)[..], &mut SystemRng)
            .unwrap()
            .id
    };
    let (gone, kept): (Id, Id) = (store(), store());
    let mut opened = open(&mut disk, &l, &u).unwrap();
    let mut w = opened.start_writing(&mut disk, &l, &u, false, 1).unwrap();
    for (object, attachments) in [(1, vec![gone]), (2, vec![kept])] {
        let record = Record {
            kind: RecordKind::Put,
            object: [object; 16],
            object_generation: 1,
            time_ms: 1000,
            version: None,
            attachments,
            content: Zeroizing::new(vec![1]),
        };
        w.commit(&mut disk, &u.key, &[record], &SystemClock, &mut SystemRng)
            .unwrap();
    }
    let at = w.position();
    drop(w);
    let named = |id, extension: &str| path(&l, &id).with_extension(extension);
    let taken = ["bad", "bad1", "bad12"].map(|e| named(gone, e));
    // Not names that this program gives, and those of another attachment.
    let mut left = ["bad0", "bad01", "bad+1", "badx", "bak"]
        .map(|e| named(gone, e))
        .to_vec();
    left.extend([named(kept, "bad"), named(kept, "bad1")]);
    for file in taken.iter().chain(&left) {
        disk.put(file, vec![1]);
    }
    let task = Task {
        purge: &[[1; 16]],
        all_history: true,
    };
    let done = compact(&mut disk, &l, &u, &at, task, 2000, &mut SystemRng, &|| {
        false
    })
    .unwrap();
    assert!(done.left_behind.is_empty());
    for file in taken {
        assert!(disk.bytes(&file).is_none(), "{file:?}");
    }
    for file in left {
        assert!(disk.bytes(&file).is_some(), "{file:?}");
    }
}

#[test]
fn a_shared_one_is_read_with_its_own_key_only() {
    use fastnotes_vault::attachment::{file_len, Shared};
    let (space, id, key) = ([1; 16], [2; 16], [3; 32]);
    let own = Shared {
        space: &space,
        id: &id,
        key: &key,
    };
    for len in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK] {
        let clear: Vec<u8> = (0..len).map(|n| n as u8).collect();
        let file = own.seal(&clear, &mut SystemRng).unwrap();
        assert_eq!(file.len() as u64, file_len(len as u64));
        assert_eq!(*own.open(&file, len as u64).unwrap(), clear);
        assert!(own.open(&file, len as u64 + 1).is_err());
        for (space, id, key) in [
            (&id, &id, &key),
            (&space, &space, &key),
            (&space, &id, &[4; 32]),
        ] {
            let other = Shared { space, id, key };
            assert!(other.open(&file, len as u64).is_err());
        }
        // The kind, the nonce, the first byte and the last tag.
        for at in [6, 40, 58, file.len() - 1] {
            let mut file = file.clone();
            file[at] ^= 1;
            assert!(own.open(&file, len as u64).is_err(), "{len} {at}");
        }
        // Without its last chunk it is not a shorter one.
        if len > CHUNK {
            let cut = &file[..58 + CHUNK + 16];
            assert!(own.open(cut, CHUNK as u64).is_err());
        }
    }
}

#[test]
fn rescue_does_not_report_destination_failures_as_source_loss() {
    let (from, original) = vault();
    let to = new_team(&mut CountingRng(87)).unwrap();
    let target = Layout::new(Path::new("new"), Path::new("a"), &to.header.vault());
    let mut disk = MemDisk::default();
    let data = bytes(81);
    let file = add(&mut disk, &original, &from, &mut &data[..], &mut SystemRng).unwrap();
    let old = path(&original, &file.id);
    let new = path(&target, &file.id);
    for corrupt in [false, true] {
        if corrupt {
            let mut bad = disk.bytes(&old).unwrap().to_vec();
            *bad.last_mut().unwrap() ^= 1;
            disk.put(&old, bad);
        }
        let before = disk.bytes(&old).unwrap().to_vec();
        let open = Attachment::for_rescue(&mut disk, &original, &from, file.id).unwrap();
        for n in 0.. {
            let mut dest = MemDisk::default();
            dest.fail_at(n, Fault::Once);
            let result = open.rescue_into(&mut disk, &mut dest, &target, &to, &mut SystemRng);
            assert_eq!(disk.bytes(&old).unwrap(), before);
            if dest.operations() > n {
                assert!(result.is_err(), "destination failure at step {n}");
                dest.heal();
                if dest.bytes(&new).is_some() {
                    // A failed read-back may leave a complete file. A failed
                    // removal can leave an incomplete one, never readable.
                    let check = read(&mut dest, &target, &to, &file);
                    if corrupt {
                        assert!(check.is_err());
                    } else {
                        assert!(check.unwrap() == data);
                    }
                }
                continue;
            }
            let expected = if corrupt {
                RescueCopy::Skipped(ErrorKind::Damaged)
            } else {
                RescueCopy::Saved(file)
            };
            assert_eq!(result.unwrap(), expected);
            assert_eq!(dest.bytes(&new).is_none(), corrupt);
            break;
        }
    }
}

#[test]
fn rescue_infers_inline_lengths_including_exact_chunk_boundaries() {
    let (from, original) = vault();
    let to = new_team(&mut CountingRng(87)).unwrap();
    let target = Layout::new(Path::new("new"), Path::new("a"), &to.header.vault());
    let mut disk = MemDisk::default();
    let mut dest = MemDisk::default();
    for len in [0, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK] {
        let data = bytes(len);
        let file = add(&mut disk, &original, &from, &mut &data[..], &mut SystemRng).unwrap();
        let open = Attachment::for_rescue(&mut disk, &original, &from, file.id).unwrap();
        let mut write =
            |dest: &mut MemDisk| open.rescue_into(&mut disk, dest, &target, &to, &mut SystemRng);
        assert_eq!(write(&mut dest).unwrap(), RescueCopy::Saved(file));
        assert_eq!(write(&mut dest).unwrap_err().kind, ErrorKind::Exists);
        assert!(read(&mut dest, &target, &to, &file).unwrap() == data);
        if len == CHUNK || len == 2 * CHUNK {
            let old = path(&original, &file.id);
            let good = disk.bytes(&old).unwrap().to_vec();
            for extra in [1, 16] {
                let mut bad = good.clone();
                bad.resize(bad.len() + extra, 0);
                disk.put(&old, bad);
                let result = Attachment::for_rescue(&mut disk, &original, &from, file.id);
                assert!(matches!(result, Err(e) if e.kind == ErrorKind::Damaged));
            }
            let mut short = good.clone();
            short.truncate(file_len(0) as usize - 1);
            disk.put(&old, short);
            let result = Attachment::for_rescue(&mut disk, &original, &from, file.id);
            assert!(matches!(result, Err(e) if e.kind == ErrorKind::Damaged));
            // An extra byte and tag look like a real chunk by length alone.
            let mut bad = good;
            bad.resize(bad.len() + 17, 0);
            disk.put(&old, bad);
            let checked = Attachment::for_rescue(&mut disk, &original, &from, file.id).unwrap();
            let mut empty = MemDisk::default();
            let copy = checked.rescue_into(&mut disk, &mut empty, &target, &to, &mut SystemRng);
            assert_eq!(copy.unwrap(), RescueCopy::Skipped(ErrorKind::Damaged));
            assert!(empty.bytes(&path(&target, &file.id)).is_none());
        }
    }
}
