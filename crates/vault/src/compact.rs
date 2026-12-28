//! Compaction: the current versions into new base segments, older ones thinned
//! into history segments, then a Checkpoint that takes over (§4, §15.6).
//!
//! The caller stops committing while it runs.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use crate::attachment;
use crate::checkpoint::{Checkpoint, Listed};
use crate::disk::Disk;
use crate::env::Rng;
use crate::header::Unlocked;
use crate::open::{read, Layout, Objects, Opened};
use crate::segment::{
    chain_start, file_name, read_segment, Record, Segment, SegmentHeader, SegmentKind, Tail,
};
use crate::writer::{Position, SEGMENT_LIMIT};
use crate::{Error, ErrorKind, Id, Result};

/// Records are written in transactions of about this many bytes.
const BATCH: u64 = 4 << 20;
/// Below this many bytes `live/` is never worth compacting.
const SMALL: u64 = 4 << 20;
/// With so many files of older versions they are made into one again.
const PIECES: usize = 8;

const MINUTE: u64 = 60 * 1000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

/// What a compaction is to do besides tidying.
#[derive(Clone, Copy, Debug, Default)]
pub struct Task<'a> {
    /// Objects to remove for good, with their history.
    pub purge: &'a [Id],
    /// Also read and thin the history written by earlier compactions. Always
    /// done when something is purged.
    pub all_history: bool,
}

/// What a compaction did.
#[derive(Debug)]
pub struct Compacted {
    /// The vault as opened again from what was written.
    pub opened: Opened,
    /// Every attachment still referred to, when all history was read. What is
    /// not in it, and not waiting to be referred to, is waste.
    pub referenced: Option<BTreeSet<Id>>,
    /// Files that a purge should have removed but could not.
    pub left_behind: Vec<PathBuf>,
}

/// What compacting is to do, if it is worth it: more than half of `live/` is out of
/// date, where the present versions take `current` bytes. The generation before, which a
/// compaction leaves until the vault is opened again, does not count.
///
/// The history of before is written anew only while it is no more than what was replaced
/// since, or is in many files. So a long history is not written again every time.
pub fn due<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    opened: &Opened,
    current: u64,
) -> Result<Option<Task<'static>>> {
    let mut live = 0u64;
    let mut files = disk.list(&layout.live)?;
    files.retain(|path| !opened.tidy.older.contains(path));
    for path in files {
        let file = disk.open_to_read(&path)?;
        live = live.saturating_add(disk.len(&file)?);
    }
    let history = &opened.checkpoint.history;
    let kept: u64 = history.iter().map(|listed| listed.len).sum();
    let task = Task {
        purge: &[],
        all_history: history.len() >= PIECES || kept <= live.saturating_sub(current),
    };
    Ok((live > SMALL && live > current.saturating_mul(2)).then_some(task))
}

/// Which of one object's versions are kept, given their times: the last of
/// every 5 minutes for a day, hour for a week, day for 90 days, then week.
pub fn thin(times: &[u64], now_ms: u64) -> Vec<bool> {
    let bucket = |time: u64| {
        let age = now_ms.saturating_sub(time);
        let width = match age {
            a if a < DAY => 5 * MINUTE,
            a if a < 7 * DAY => HOUR,
            a if a < 90 * DAY => DAY,
            _ => 7 * DAY,
        };
        (width, time / width)
    };
    let mut last: BTreeMap<(u64, u64), usize> = BTreeMap::new();
    for (index, time) in times.iter().enumerate() {
        let best = last.entry(bucket(*time)).or_insert(index);
        if times.get(*best).is_some_and(|b| b <= time) {
            *best = index;
        }
    }
    let kept: BTreeSet<usize> = last.into_values().collect();
    (0..times.len()).map(|i| kept.contains(&i)).collect()
}

/// Every older version in `hist/`, oldest file first. Any damage is an error.
pub fn read_history<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    unlocked: &Unlocked,
    checkpoint: &Checkpoint,
) -> Result<Vec<Record>> {
    let mut out = Vec::new();
    for listed in &checkpoint.history {
        out.append(&mut read_listed(disk, layout, unlocked, listed)?);
    }
    Ok(out)
}

fn read_listed<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    unlocked: &Unlocked,
    listed: &Listed,
) -> Result<Vec<Record>> {
    let path = layout.hist.join(file_name(&listed.segment));
    read_listed_at(disk, &path, unlocked, listed)
}

/// The records of a history segment in the file at `path`, all of which has to be what
/// the Checkpoint lists.
pub(crate) fn read_listed_at<D: Disk>(
    disk: &mut D,
    path: &Path,
    unlocked: &Unlocked,
    listed: &Listed,
) -> Result<Vec<Record>> {
    let content = read_segment(
        disk,
        path,
        &unlocked.key,
        &unlocked.header.vault(),
        0,
        Some(listed.len),
    )?;
    if content.tail != Tail::Clean
        || content.chain != listed.chain
        || content.header.segment != listed.segment
        || content.header.kind != SegmentKind::History
    {
        return Err(ErrorKind::Damaged.into());
    }
    let transactions = content.transactions.into_iter();
    Ok(transactions.flat_map(|t| t.records).collect())
}

/// Every state that is not the present one, the oldest first within each object, and
/// whether that is all: a damaged or missing file in `hist/` leaves out what is in it.
/// Other errors may pass, so they are returned.
pub fn read_older<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    unlocked: &Unlocked,
) -> Result<(Vec<Record>, bool)> {
    let mut replaced = Vec::new();
    let opened = read(disk, layout, unlocked, Some(&mut replaced))?;
    let mut all = Vec::new();
    let mut whole = true;
    for listed in &opened.checkpoint.history {
        match read_listed(disk, layout, unlocked, listed) {
            Ok(mut records) => all.append(&mut records),
            // A damaged file can also look like one of a newer version.
            Err(e)
                if matches!(
                    e.kind,
                    ErrorKind::Damaged | ErrorKind::NotFound | ErrorKind::NewerVersion
                ) =>
            {
                whole = false
            }
            Err(e) => return Err(e),
        }
    }
    all.append(&mut replaced);
    Ok((all, whole))
}

struct Job<'a, D: Disk, R: Rng> {
    disk: &'a mut D,
    layout: &'a Layout,
    unlocked: &'a Unlocked,
    generation: u64,
    now_ms: u64,
    rng: &'a mut R,
    cancel: &'a dyn Fn() -> bool,
    made: Vec<PathBuf>,
}

impl<D: Disk, R: Rng> Job<'_, D, R> {
    fn header(&mut self, kind: SegmentKind) -> Result<SegmentHeader> {
        let mut segment = Id::default();
        self.rng.fill(&mut segment)?;
        let vault = self.unlocked.header.vault();
        Ok(SegmentHeader {
            kind,
            vault,
            segment,
            generation: self.generation,
            attempt: 0,
            previous: Id::default(),
            previous_len: 0,
            previous_chain: chain_start(&vault),
        })
    }

    /// Creates a segment of the new generation, remembering it for removal.
    fn create(
        &mut self,
        dir: &Path,
        header: SegmentHeader,
        last_transaction: u64,
    ) -> Result<Segment<D::File>> {
        let made = Segment::create(self.disk, dir, &self.unlocked.key, header, last_transaction);
        // A file that was there already is not this compaction's to remove.
        if !matches!(&made, Err(e) if e.kind == ErrorKind::Exists) {
            self.made.push(dir.join(file_name(&header.segment)));
        }
        made
    }

    /// Writes records into as many segments as they need and reads each back.
    fn write(&mut self, kind: SegmentKind, dir: &Path, records: &[Record]) -> Result<Vec<Listed>> {
        let mut out = Vec::new();
        let mut rest = records;
        while !rest.is_empty() {
            let header = self.header(kind)?;
            let mut segment = self.create(dir, header, 0)?;
            while !rest.is_empty() && segment.committed_len() <= SEGMENT_LIMIT {
                if (self.cancel)() {
                    return Err(ErrorKind::Cancelled.into());
                }
                let mut bytes = 0u64;
                let count = rest
                    .iter()
                    .take_while(|r| {
                        let fits = bytes < BATCH;
                        bytes = bytes.saturating_add(r.stored_len());
                        fits
                    })
                    .count();
                let (batch, later) = rest.split_at(count);
                segment.append(self.disk, batch, self.now_ms, self.rng)?;
                rest = later;
            }
            let listed = Listed {
                segment: header.segment,
                len: segment.committed_len(),
                chain: segment.chain(),
            };
            let path = segment.path().to_path_buf();
            drop(segment);
            let back = read_segment(
                self.disk,
                &path,
                &self.unlocked.key,
                &header.vault,
                0,
                Some(listed.len),
            )?;
            if back.tail != Tail::Clean || back.chain != listed.chain {
                return Err(ErrorKind::Damaged.into());
            }
            out.push(listed);
        }
        Ok(out)
    }

    /// Everything up to and including the empty Checkpoint segment.
    fn prepare(
        &mut self,
        current: &[Record],
        older: &[Record],
        kept: &[Listed],
        at: &Position,
    ) -> Result<(Segment<D::File>, Record)> {
        let layout = self.layout;
        let base = self.write(SegmentKind::Base, &layout.live, current)?;
        let mut history = kept.to_vec();
        history.extend(self.write(SegmentKind::History, &layout.hist, older)?);
        let record = Checkpoint { base, history }.to_record(self.now_ms)?;
        let mut header = self.header(SegmentKind::Live)?;
        header.previous_chain = at.chain;
        let segment = self.create(&layout.live, header, at.transaction)?;
        Ok((segment, record))
    }
}

/// Drops versions by age, and every version of a purged object.
fn thinned(versions: Vec<Record>, purge: &[Id], now_ms: Option<u64>) -> Vec<Record> {
    let mut by_object: BTreeMap<Id, Vec<Record>> = BTreeMap::new();
    for record in versions {
        if !purge.contains(&record.object) {
            by_object.entry(record.object).or_default().push(record);
        }
    }
    by_object
        .into_values()
        .flat_map(|versions| {
            let times: Vec<u64> = versions.iter().map(|r| r.time_ms).collect();
            let keep = match now_ms {
                Some(now) => thin(&times, now),
                None => vec![true; times.len()],
            };
            versions
                .into_iter()
                .zip(keep)
                .filter_map(|(record, keep)| keep.then_some(record))
        })
        .collect()
}

fn same(a: &Objects, b: &Objects) -> bool {
    let equal = |x: &Record, y: &Record| {
        x.kind == y.kind
            && x.object == y.object
            && x.object_generation == y.object_generation
            && x.time_ms == y.time_ms
            && x.version == y.version
            && x.attachments == y.attachments
            && *x.content == *y.content
    };
    a.len() == b.len() && a.values().zip(b.values()).all(|(x, y)| equal(x, y))
}

/// Compacts the vault, which must stand at `at` with no writer in use.
///
/// `Cancelled`, and any failure before the Checkpoint, leave the vault as it
/// was, and writing may go on. [`ErrorKind::Unusable`] means the outcome is
/// not known: write nothing more and open the vault again (§4).
#[allow(clippy::too_many_arguments)]
pub fn compact<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    unlocked: &Unlocked,
    at: &Position,
    task: Task<'_>,
    now_ms: u64,
    rng: &mut impl Rng,
    cancel: &dyn Fn() -> bool,
) -> Result<Compacted> {
    let mut replaced = Vec::new();
    let before = read(disk, layout, unlocked, Some(&mut replaced))?;
    if !before.findings.read_only.is_empty() || before.position != *at {
        return Err(ErrorKind::ReadOnly.into());
    }
    if before.findings.history_incomplete {
        return Err(ErrorKind::Damaged.into());
    }
    let clock = before.clock_agrees(now_ms).then_some(now_ms);
    let mut kept = before.checkpoint.history.clone();
    if task.all_history || !task.purge.is_empty() {
        let mut all = read_history(disk, layout, unlocked, &before.checkpoint)?;
        all.append(&mut replaced);
        replaced = all;
        kept.clear();
    }
    let purged: BTreeSet<Id> = replaced
        .iter()
        .chain(before.objects.values())
        .filter(|r| task.purge.contains(&r.object))
        .flat_map(|r| r.attachments.iter().copied())
        .collect();
    let older = thinned(replaced, task.purge, clock);
    let generation = before
        .newest
        .checked_add(1)
        .ok_or(Error::new(ErrorKind::Overflow))?;
    let mut current = before.objects;
    current.retain(|id, _| !task.purge.contains(id));
    let records: Vec<Record> = current.into_values().collect();

    let referenced = kept.is_empty().then(|| {
        records
            .iter()
            .chain(&older)
            .flat_map(|r| r.attachments.iter().copied())
            .collect::<BTreeSet<Id>>()
    });

    disk.create_dir(&layout.hist)?;
    let mut job = Job {
        disk,
        layout,
        unlocked,
        generation,
        now_ms,
        rng,
        cancel,
        made: Vec::new(),
    };
    let prepared = job.prepare(&records, &older, &kept, at);
    let made = std::mem::take(&mut job.made);
    let (mut segment, record) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            // The Checkpoint segment is the last one made and holds no record
            // yet, so whatever cannot be removed is put aside at next opening.
            for path in made.iter().rev() {
                let _ = disk.remove(path);
            }
            return Err(error);
        }
    };
    let unknown = |_| Error::new(ErrorKind::Unusable);
    segment
        .append(disk, &[record], now_ms, rng)
        .map_err(unknown)?;
    drop(segment);
    // From here on the Checkpoint may be what counts, so no error may let the caller
    // write on where it was.

    // Opened again by the code that opens any vault.
    let mut opened = read(disk, layout, unlocked, None).map_err(unknown)?;
    let current: Objects = records.into_iter().map(|r| (r.object, r)).collect();
    if opened.generation != generation
        || !opened.findings.read_only.is_empty()
        || opened.findings.history_incomplete
        || Some(opened.position.transaction) != at.transaction.checked_add(1)
        || !same(&opened.objects, &current)
    {
        return Err(ErrorKind::Unusable.into());
    }
    let mut left_behind = Vec::new();
    if task.purge.is_empty() {
        opened.keep_older = true;
    } else {
        let mut gone = std::mem::take(&mut opened.tidy.older);
        gone.append(&mut opened.tidy.stray);
        let listed: Vec<PathBuf> = opened
            .checkpoint
            .history
            .iter()
            .map(|l| layout.hist.join(file_name(&l.segment)))
            .collect();
        gone.extend(
            disk.list(&layout.hist)
                .map_err(unknown)?
                .into_iter()
                .filter(|p| !listed.contains(p)),
        );
        gone.extend(disk.list(&layout.recovered).map_err(unknown)?);
        for id in purged {
            if !referenced.as_ref().is_some_and(|r| r.contains(&id)) {
                gone.extend(attachment::copies(disk, layout, &id).map_err(unknown)?);
            }
        }
        let mut removed: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
        for path in gone {
            match (disk.remove(&path), path.parent()) {
                (Ok(()), Some(dir)) => removed.entry(dir.to_path_buf()).or_default().push(path),
                (Ok(()), None) => {}
                (Err(_), _) => left_behind.push(path),
            }
        }
        // Until the folder is synced a removed file can come back.
        for (dir, paths) in removed {
            if disk.sync_dir(&dir).is_err() {
                left_behind.extend(paths);
            }
        }
    }
    Ok(Compacted {
        opened,
        referenced,
        left_behind,
    })
}

/// A copy of a record, for writing an old version anew.
impl Clone for Record {
    fn clone(&self) -> Self {
        Record {
            kind: self.kind,
            object: self.object,
            object_generation: self.object_generation,
            time_ms: self.time_ms,
            version: self.version,
            attachments: self.attachments.clone(),
            content: Zeroizing::new(self.content.to_vec()),
        }
    }
}
