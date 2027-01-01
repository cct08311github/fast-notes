//! Creating a vault, and opening one: which generation holds, the chain of
//! live segments from its Checkpoint, and what must be tidied before writing
//! (§4, §14, §15). Opening changes no file.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use crate::checkpoint::{Checkpoint, Listed};
use crate::disk::Disk;
use crate::env::Rng;
use crate::header::{self, HeaderPaths, Unlocked};
use crate::keys::MasterKey;
use crate::mark::{Mark, Stored};
use crate::segment::{
    chain_start, file_name, first_transaction, read_segment, read_segment_header, rescue_file,
    saved_tail, Chain, Record, RecordKind, Segment, SegmentContent, SegmentHeader, SegmentKind,
    Tail, Transaction, FILE_HEADER_LEN, RECORDS_START, SECOND_COPY,
};
use crate::writer::{Position, Writer};
use crate::{Error, ErrorKind, Id, Result};

/// Every object's latest record, by object id.
pub type Objects = BTreeMap<Id, Record>;

/// The most files kept in `recovered/`.
const RECOVERED: usize = 10;
/// How many Commit times are compared with the clock.
const RECENT: usize = 100;
/// How many claimed vault ids [`unlock`] tries.
const CLAIMS: usize = 4;
/// How far the clock may be from them, in milliseconds: 30 days.
const CLOCK_SLACK: u64 = 30 * 24 * 3600 * 1000;

/// Where the parts of one vault are (§2).
#[derive(Clone, Debug)]
pub struct Layout {
    /// The vault folder.
    pub root: PathBuf,
    /// `live/`.
    pub live: PathBuf,
    /// `hist/`.
    pub hist: PathBuf,
    /// `att/`.
    pub attachments: PathBuf,
    /// `recovered/`.
    pub recovered: PathBuf,
    /// `vault.lock`.
    pub lock: PathBuf,
    /// The three header copies.
    pub header: HeaderPaths,
    /// The anti-rollback mark, outside the vault.
    pub mark: PathBuf,
}

impl Layout {
    /// The places for a vault in `root` whose outside files go to `anchors`.
    pub fn new(root: &Path, anchors: &Path, vault: &Id) -> Self {
        let name = file_name(vault);
        let outside = anchors.join(name);
        Layout {
            root: root.to_path_buf(),
            live: root.join("live"),
            hist: root.join("hist"),
            attachments: root.join("att"),
            recovered: root.join("recovered"),
            lock: root.join("vault.lock"),
            header: HeaderPaths {
                first: root.join("vault.hdr"),
                second: root.join("vault.hdr2"),
                outside: outside.with_extension("hdr"),
            },
            mark: outside.with_extension("mark"),
        }
    }

    /// Finds which vault `root` holds: from its header copies, else from a
    /// segment. Only a claim until the header is opened.
    pub fn find<D: Disk>(disk: &mut D, root: &Path, anchors: &Path) -> Result<Self> {
        let id = find_claim(disk, root, |_| true)?.ok_or(ErrorKind::NotFound)?;
        Ok(Layout::new(root, anchors, &id))
    }

    /// A completion marker can match a later copy even if the first id is
    /// damaged. This is only a hint. Check the id again after unlocking.
    pub fn claims_id<D: Disk>(disk: &mut D, root: &Path, id: &Id) -> Result<bool> {
        Ok(find_claim(disk, root, |found| found == id)?.is_some())
    }
}

fn find_claim<D: Disk>(
    disk: &mut D,
    root: &Path,
    accept: impl Fn(&Id) -> bool,
) -> Result<Option<Id>> {
    for name in ["vault.hdr", "vault.hdr2"] {
        if let Some(id) = claimed(disk, &root.join(name), b"FNVH", 8)
            .ok()
            .filter(&accept)
        {
            return Ok(Some(id));
        }
    }
    for path in disk.list(&root.join("live"))? {
        if let Some(id) = claimed(disk, &path, b"FNSG", 7).ok().filter(&accept) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// Finds the vault in `root` and opens its header with `with`.
///
/// Which vault it is decides where the mark is looked for, and before the header is
/// opened that is only a claim. So if another vault comes out than was claimed, it is
/// opened again with the right places; else a changed claim would hide the mark.
pub fn unlock<D: Disk>(
    disk: &mut D,
    root: &Path,
    anchors: &Path,
    mut with: impl FnMut(&mut D, &HeaderPaths) -> Result<Unlocked>,
) -> Result<(Layout, Unlocked)> {
    let claimed = Layout::find(disk, root, anchors)?;
    let first = match unlock_at(disk, root, anchors, &claimed, &mut with) {
        Err(error) if may_be_misled(error.kind) => error,
        done => return done,
    };
    let is_short = |error: &Error| error.kind == ErrorKind::OutOfMemory;
    let mut short = Some(first).filter(is_short);
    // Changed header copies can name a vault that is not there; other files may still
    // name the right one.
    for id in claims(disk, root, anchors) {
        let other = Layout::new(root, anchors, &id);
        if other.mark == claimed.mark {
            continue;
        }
        match unlock_at(disk, root, anchors, &other, &mut with) {
            Err(error) if may_be_misled(error.kind) => {
                short = short.or(Some(error).filter(is_short));
            }
            done => return done,
        }
    }
    // With more memory one of them might have opened.
    Err(short.unwrap_or(first))
}

/// In a damaged vault only a history segment, or the second copy of a file
/// header, may still name the outside header. These are hints, never proof.
/// Use one budget for all directories. Only an authenticated header can
/// select a vault, with the same identity check as a normal unlock.
pub fn unlock_for_rescue<D: Disk>(
    disk: &mut D,
    root: &Path,
    anchors: &Path,
    mut with: impl FnMut(&mut D, &HeaderPaths) -> Result<Unlocked>,
) -> Result<(Layout, Unlocked)> {
    // Three directories of up to 10,000 files with two claims each, plus
    // the two local headers. Bound the set even for other Disk implementations.
    const MAX_HINTS: usize = 65_536;
    let mut failure = None;
    // A damaged first hint may tell us nothing about the actual outside
    // header. Keep the first actionable failure unless memory ran short.
    let priority = |e: Error| match e.kind {
        ErrorKind::OutOfMemory => 4,
        ErrorKind::NotFound => 0,
        ErrorKind::Damaged => 1,
        ErrorKind::Io => 2,
        _ => 3,
    };
    // Keep searching after an unreadable hint. If no header can be tried,
    // distinguish a read failure from a vault with no hints at all.
    let mut missing = Error::new(ErrorKind::NotFound);
    let mut skip = |e: Error| -> Result<()> {
        match e.kind {
            ErrorKind::Io => missing = e,
            ErrorKind::NotFound | ErrorKind::Damaged => {}
            _ => return Err(e),
        }
        Ok(())
    };
    let mut seen = BTreeSet::new();
    let mut tries = 0;
    for dir in [None, Some("live"), Some("hist"), Some("recovered")] {
        let paths = if let Some(dir) = dir {
            match disk.list(&root.join(dir)) {
                Ok(paths) => paths,
                Err(e) if matches!(e.kind, ErrorKind::NotFound | ErrorKind::Io) => {
                    skip(e)?;
                    continue;
                }
                Err(e) => return Err(e),
            }
        } else {
            vec![root.join("vault.hdr"), root.join("vault.hdr2")]
        };
        for path in paths {
            let (magic, at, offsets): (_, _, &[u64]) = match dir {
                None => (b"FNVH", 8, &[0]),
                Some(dir) if !rescue_file(&path, dir == "recovered") => continue,
                Some(_) if saved_tail(&path) => (b"FNSG", 7, &[0]),
                Some(_) => (b"FNSG", 7, &[0, SECOND_COPY]),
            };
            for &offset in offsets {
                let id = match claimed_at(disk, &path, magic, at, offset) {
                    Ok(id) => id,
                    Err(e) => {
                        skip(e)?;
                        continue;
                    }
                };
                if !seen.insert(id) {
                    continue;
                }
                if seen.len() > MAX_HINTS {
                    return Err(ErrorKind::TooLarge.into());
                }
                let layout = Layout::new(root, anchors, &id);
                // A local header can open on its own. A segment alone cannot.
                if dir.is_some() {
                    if let Err(e) = disk.open_to_read(&layout.header.outside) {
                        skip(e)?;
                        continue;
                    }
                }
                if tries == CLAIMS {
                    return Err(ErrorKind::TooLarge.into());
                }
                tries += 1;
                match unlock_at(disk, root, anchors, &layout, &mut with) {
                    Err(e) if e.kind == ErrorKind::Io => skip(e)?,
                    Err(e) if may_be_misled(e.kind) => {
                        if priority(e) > failure.map_or(0, priority) {
                            failure = Some(e);
                        }
                    }
                    done => return done,
                }
            }
        }
    }
    // A broken local header must not mask a failure reading a later hint.
    Err(failure
        .filter(|&e| priority(e) > priority(missing))
        .unwrap_or(missing))
}

/// Whether looking in the places of another vault id could end this failure. A changed
/// copy can claim a newer version too, or ask for more memory than there is.
fn may_be_misled(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::NewerVersion
            | ErrorKind::WrongSecretOrDamaged
            | ErrorKind::Damaged
            | ErrorKind::NotFound
            | ErrorKind::ParamsOutOfRange
            | ErrorKind::OutOfMemory
    )
}

/// The different vault ids that the files claim and that have a header outside the
/// vault, at most [`CLAIMS`], in the order in which [`Layout::find`] looks. What cannot
/// be read claims nothing.
fn claims<D: Disk>(disk: &mut D, root: &Path, anchors: &Path) -> Vec<Id> {
    let mut found = Vec::new();
    let copies = ["vault.hdr", "vault.hdr2"].map(|name| (root.join(name), b"FNVH", 8));
    let live = disk.list(&root.join("live")).unwrap_or_default();
    let segments = live.into_iter().map(|path| (path, b"FNSG", 7));
    for (path, magic, at) in copies.into_iter().chain(segments) {
        if found.len() == CLAIMS {
            break;
        }
        if let Ok(id) = claimed(disk, &path, magic, at) {
            // Without that header there is nothing to find under the id, and made-up
            // ones must not take the places of real ones.
            let outside = Layout::new(root, anchors, &id).header.outside;
            if !found.contains(&id) && disk.open_to_read(&outside).is_ok() {
                found.push(id);
            }
        }
    }
    found
}

/// [`unlock`] in the places that one claim leads to.
fn unlock_at<D: Disk>(
    disk: &mut D,
    root: &Path,
    anchors: &Path,
    claimed: &Layout,
    with: &mut impl FnMut(&mut D, &HeaderPaths) -> Result<Unlocked>,
) -> Result<(Layout, Unlocked)> {
    let unlocked = with(disk, &claimed.header)?;
    let layout = Layout::new(root, anchors, &unlocked.header.vault());
    if layout.mark == claimed.mark {
        return Ok((layout, unlocked));
    }
    let unlocked = with(disk, &layout.header)?;
    if Layout::new(root, anchors, &unlocked.header.vault()).mark != layout.mark {
        return Err(ErrorKind::Damaged.into());
    }
    Ok((layout, unlocked))
}

/// The vault id a file claims at this offset.
fn claimed<D: Disk>(disk: &mut D, path: &Path, magic: &[u8; 4], at: usize) -> Result<Id> {
    claimed_at(disk, path, magic, at, 0)
}

fn claimed_at<D: Disk>(
    disk: &mut D,
    path: &Path,
    magic: &[u8; 4],
    at: usize,
    offset: u64,
) -> Result<Id> {
    let file = disk.open_to_read(path)?;
    let mut bytes = [0u8; 32];
    let n = disk.read_at(&file, offset, &mut bytes)?;
    let read = bytes.get(..n).unwrap_or_default();
    read.get(at..)
        .and_then(|b| b.first_chunk())
        .filter(|_| read.starts_with(magic))
        .copied()
        .ok_or(ErrorKind::Damaged.into())
}

/// Why a vault may only be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// A header copy comes from a newer version.
    NewerHeader,
    /// A segment lost both copies of its file header.
    LostHeader,
    /// A file is not what its name or folder says.
    Misplaced,
    /// Two segments claim the same place in the chain, or two Checkpoints the
    /// same generation.
    Fork,
    /// Committed transactions that cannot be reached from the Checkpoint.
    Unreachable,
    /// Damage with later transactions after it.
    MiddleDamage,
    /// A generation that cannot be opened holds later transactions.
    NewerGeneration,
    /// The previous generation went on after this one began.
    OlderGeneration,
}

/// How the vault compares with the mark outside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkCheck {
    /// As this computer last saw it, or further.
    Same,
    /// There is no mark, so nothing can be said.
    Missing,
    /// The mark is damaged, so nothing can be said.
    Unusable,
    /// The vault is older than when last seen.
    Older,
    /// The vault holds other content than when last seen.
    Replaced,
}

/// What the user must hear after opening.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Findings {
    /// Why writing is refused; empty if it is not.
    pub read_only: Vec<Reason>,
    /// An unfinished transaction at the end was left out.
    pub torn: bool,
    /// A file with older versions is missing or too short.
    pub history_incomplete: bool,
    /// The comparison with the mark.
    pub mark: MarkCheck,
}

/// An opened vault, not yet written to.
pub struct Opened {
    /// Every object's latest record; deleted ones have a Delete.
    pub objects: Objects,
    /// What was noticed.
    pub findings: Findings,
    /// The last transaction and where it is.
    pub position: Position,
    /// The current list of base and history segments.
    pub checkpoint: Checkpoint,
    pub(crate) generation: u64,
    /// The highest generation of any file in `live/`.
    pub(crate) newest: u64,
    attempt: u32,
    /// When the last transactions were committed.
    times: Vec<u64>,
    pub(crate) tidy: Tidy,
    /// Leave the previous generation until the vault is next opened.
    pub(crate) keep_older: bool,
    /// Writing was prepared, whether that succeeded or not.
    started: bool,
}

impl std::fmt::Debug for Opened {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Opened")
            .field("findings", &self.findings)
            .finish_non_exhaustive()
    }
}

/// What has to happen before the first write.
#[derive(Default)]
pub(crate) struct Tidy {
    /// With how far each is committed.
    pub(crate) adopted: Vec<(PathBuf, u64)>,
    /// The last segment, when bytes follow its last Commit.
    torn: Option<PathBuf>,
    /// Without any record.
    empty: Vec<PathBuf>,
    /// Goes to `recovered/`.
    pub(crate) stray: Vec<PathBuf>,
    /// Of older generations.
    pub(crate) older: Vec<PathBuf>,
}

/// A live file whose header holds.
struct File {
    path: PathBuf,
    header: SegmentHeader,
    len: u64,
}

impl File {
    fn is_root(&self) -> bool {
        self.header.kind == SegmentKind::Live
            && self.header.previous == Id::default()
            && self.header.previous_len == 0
    }
}

/// A segment read without knowing the transaction before it.
enum Loose {
    /// No Commit and nothing later either.
    Empty,
    /// Records that cannot be placed.
    Damaged,
    Commits(SegmentContent),
}

struct Opening<'a, D: Disk> {
    disk: &'a mut D,
    mk: &'a MasterKey,
    vault: Id,
    files: Vec<File>,
    reasons: Vec<Reason>,
    tidy: Tidy,
}

struct Start {
    file: usize,
    content: SegmentContent,
    list: Checkpoint,
}

/// Applies a transaction to the objects, keeping what it replaces if asked.
fn apply(objects: &mut Objects, transaction: Transaction, replaced: Option<&mut Vec<Record>>) {
    let mut old = Vec::new();
    for record in transaction.records {
        if record.kind != RecordKind::Checkpoint {
            old.extend(objects.insert(record.object, record));
        }
    }
    if let Some(replaced) = replaced {
        replaced.append(&mut old);
    }
}

impl<D: Disk> Opening<'_, D> {
    fn reason(&mut self, reason: Reason) {
        if !self.reasons.contains(&reason) {
            self.reasons.push(reason);
        }
    }

    /// Reads every file header in `live/`.
    fn scan(&mut self, live: &Path) -> Result<()> {
        for path in self.disk.list(live)? {
            if path.extension().is_none_or(|e| e != "fns") {
                continue;
            }
            match read_segment_header(self.disk, &path, self.mk, &self.vault) {
                Ok((header, len)) => {
                    let named = path
                        .file_name()
                        .is_some_and(|n| *n == *file_name(&header.segment));
                    if named && header.kind != SegmentKind::History {
                        self.files.push(File { path, header, len });
                    } else {
                        self.reason(Reason::Misplaced);
                    }
                }
                Err(e) if matches!(e.kind, ErrorKind::Damaged | ErrorKind::NewerVersion) => {
                    let file = self.disk.open_to_read(&path)?;
                    // The header is on disk before any record is written, so
                    // only a file without records can lack one innocently.
                    if self.disk.len(&file)? <= RECORDS_START {
                        self.tidy.empty.push(path);
                    } else if e.kind == ErrorKind::NewerVersion {
                        return Err(e);
                    } else {
                        self.reason(Reason::LostHeader);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn read(&mut self, file: usize, before: u64, committed: Option<u64>) -> Result<SegmentContent> {
        let file = self.file(file)?;
        read_segment(
            self.disk,
            &file.path.clone(),
            self.mk,
            &self.vault,
            before,
            committed,
        )
    }

    fn file(&self, index: usize) -> Result<&File> {
        self.files.get(index).ok_or(Error::new(ErrorKind::NotFound))
    }

    fn loose(&mut self, index: usize) -> Result<Loose> {
        let path = self.file(index)?.path.clone();
        let first = first_transaction(self.disk, &path, self.mk, &self.vault)?;
        let before = first.and_then(|n| n.checked_sub(1)).unwrap_or(0);
        let content = self.read(index, before, None)?;
        Ok(if !content.transactions.is_empty() {
            Loose::Commits(content)
        } else if matches!(content.tail, Tail::Middle(_)) {
            Loose::Damaged
        } else {
            Loose::Empty
        })
    }

    /// The Checkpoint a segment begins a generation with, if it holds one.
    fn start(&mut self, index: usize) -> Result<Option<Start>> {
        if !self.file(index)?.is_root() {
            return Ok(None);
        }
        let Loose::Commits(content) = self.loose(index)? else {
            return Ok(None);
        };
        let [transaction] = content.transactions.as_slice() else {
            return Ok(None);
        };
        let [record] = transaction.records.as_slice() else {
            return Ok(None);
        };
        Ok(Checkpoint::from_record(record).ok().map(|list| Start {
            file: index,
            content,
            list,
        }))
    }

    fn in_generation(&self, generation: u64) -> Vec<usize> {
        (0..self.files.len())
            .filter(|i| {
                self.files
                    .get(*i)
                    .is_some_and(|f| f.header.generation == generation)
            })
            .collect()
    }

    /// The objects in the base segments, or `None` if any is not as listed.
    fn base(&mut self, generation: u64, list: &[Listed]) -> Result<Option<(Objects, Vec<usize>)>> {
        let mut objects = BTreeMap::new();
        let mut used = Vec::new();
        for listed in list {
            let Some(index) = self.files.iter().position(|f| {
                f.header.segment == listed.segment
                    && f.header.kind == SegmentKind::Base
                    && f.header.generation == generation
            }) else {
                return Ok(None);
            };
            let content = self.read(index, 0, Some(listed.len))?;
            if content.tail != Tail::Clean || content.chain != listed.chain {
                return Ok(None);
            }
            for transaction in content.transactions {
                apply(&mut objects, transaction, None);
            }
            used.push(index);
        }
        Ok(Some((objects, used)))
    }

    /// Files of a generation newer than the adopted one.
    fn newer(&mut self, index: usize, last: &Position) -> Result<()> {
        let file = self.file(index)?;
        let (path, base, root, chain) = (
            file.path.clone(),
            file.header.kind == SegmentKind::Base,
            file.is_root(),
            file.header.previous_chain,
        );
        if !base {
            match self.loose(index)? {
                // A compaction that did not verify: all of it is here too.
                Loose::Commits(c)
                    if root
                        && c.transactions.len() == 1
                        && Some(c.last_transaction) == last.transaction.checked_add(1)
                        && chain == last.chain => {}
                Loose::Commits(c) if c.last_transaction <= last.transaction => {}
                Loose::Empty => {}
                Loose::Commits(_) | Loose::Damaged => self.reason(Reason::NewerGeneration),
            }
        }
        self.tidy.stray.push(path);
        Ok(())
    }

    /// Files of a generation older than the adopted one.
    fn older(&mut self, index: usize, checkpoint: u64) -> Result<()> {
        let file = self.file(index)?;
        let path = file.path.clone();
        if file.header.kind != SegmentKind::Base {
            match self.loose(index)? {
                Loose::Commits(c) => {
                    if c.last_transaction >= checkpoint {
                        self.reason(Reason::OlderGeneration);
                    }
                    // What follows the damage may be nowhere else.
                    if matches!(c.tail, Tail::Middle(_)) {
                        self.tidy.stray.push(path);
                        return Ok(());
                    }
                }
                Loose::Damaged => {
                    self.tidy.stray.push(path);
                    return Ok(());
                }
                Loose::Empty => {}
            }
        }
        self.tidy.older.push(path);
        Ok(())
    }
}

/// Opens a vault whose header has been opened. Reads only.
pub fn open<D: Disk>(disk: &mut D, layout: &Layout, unlocked: &Unlocked) -> Result<Opened> {
    read(disk, layout, unlocked, None)
}

/// As [`open`], also collecting the versions that later ones of this
/// generation replaced, oldest first.
pub(crate) fn read<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    unlocked: &Unlocked,
    replaced: Option<&mut Vec<Record>>,
) -> Result<Opened> {
    read_as(disk, layout, unlocked, replaced, false)
}

/// As [`open`], for a backup: a file of older versions that cannot be read only makes the
/// history incomplete, so that the rest can still be copied.
pub(crate) fn open_for_backup<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    unlocked: &Unlocked,
) -> Result<Opened> {
    read_as(disk, layout, unlocked, None, true)
}

fn read_as<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    unlocked: &Unlocked,
    mut replaced: Option<&mut Vec<Record>>,
    tolerant: bool,
) -> Result<Opened> {
    let vault = unlocked.header.vault();
    let anchors = layout.mark.parent().unwrap_or(Path::new("."));
    if Layout::new(&layout.root, anchors, &vault).mark != layout.mark {
        // The mark of another vault would say nothing; see `unlock`.
        return Err(ErrorKind::Damaged.into());
    }
    let mut o = Opening {
        disk,
        mk: &unlocked.key,
        vault,
        files: Vec::new(),
        reasons: Vec::new(),
        tidy: Tidy::default(),
    };
    if unlocked.copies.newer_version {
        o.reason(Reason::NewerHeader);
    }
    o.scan(&layout.live)?;

    // The newest generation whose Checkpoint and base segments all hold.
    let generations: BTreeSet<u64> = o.files.iter().map(|f| f.header.generation).collect();
    let mut adopted = None;
    for generation in generations.iter().rev().copied() {
        let mut starts = Vec::new();
        for index in o.in_generation(generation) {
            starts.extend(o.start(index)?);
        }
        if starts.len() > 1 {
            o.reason(Reason::Fork);
        }
        if let Some(start) = starts.into_iter().next() {
            if let Some((objects, used)) = o.base(generation, &start.list.base)? {
                adopted = Some((generation, start, objects, used));
                break;
            }
        }
    }
    let Some((generation, start, mut objects, mut used)) = adopted else {
        return Err(ErrorKind::Unusable.into());
    };
    let first = start.content.last_transaction;
    let before = start.content.header.previous_chain;
    let mut chains: BTreeMap<u64, Chain> = BTreeMap::new();
    let mut times = VecDeque::new();
    if let Some(number) = first.checked_sub(1) {
        chains.insert(number, before);
    }

    // Along the chain. `rest` are the files not yet placed.
    used.push(start.file);
    let mut rest: Vec<usize> = o
        .in_generation(generation)
        .into_iter()
        .filter(|i| !used.contains(i))
        .collect();
    let mut attempt = 0u32;
    for index in &rest {
        attempt = attempt.max(o.file(*index)?.header.attempt);
    }
    let mut at = start.file;
    let mut current = start.content;
    // A segment after the last one that was begun and holds no whole transaction.
    let mut cut;
    let position = loop {
        cut = false;
        let id = current.header.segment;
        let mut followers: Vec<(usize, SegmentContent)> = Vec::new();
        let mut unplaced = Vec::new();
        for index in std::mem::take(&mut rest) {
            let header = o.file(index)?.header;
            if header.previous != id || header.kind != SegmentKind::Live {
                unplaced.push(index);
                continue;
            }
            let Some(from) = current
                .transactions
                .iter()
                .find(|t| t.end == header.previous_len && t.chain == header.previous_chain)
                .map(|t| t.number)
            else {
                unplaced.push(index);
                continue;
            };
            let content = o.read(index, from, None)?;
            if !content.transactions.is_empty() {
                followers.push((index, content));
                continue;
            }
            if matches!(content.tail, Tail::Middle(_)) {
                o.reason(Reason::MiddleDamage);
            }
            let file = o.file(index)?;
            cut |= file.len > RECORDS_START;
            let path = file.path.clone();
            o.tidy.stray.push(path);
        }
        rest = unplaced;

        followers.sort_by_key(|(_, c)| c.header.attempt);
        let next = followers.pop();
        if let (Some((_, a)), Some((_, b))) = (&next, followers.last()) {
            if a.header.attempt == b.header.attempt {
                o.reason(Reason::Fork);
            }
        }
        for (index, content) in followers {
            // A rival is a write that failed and landed all the same: one
            // transaction, never more.
            if content.transactions.len() > 1 {
                o.reason(Reason::Unreachable);
            }
            let path = o.file(index)?.path.clone();
            o.tidy.stray.push(path);
        }

        let end = next
            .as_ref()
            .map_or(current.committed_len, |(_, c)| c.header.previous_len);
        let mut last = Position {
            segment: id,
            len: end,
            chain: current.header.previous_chain,
            transaction: 0,
        };
        // A write that failed can have landed all the same before the next segment was
        // begun. More than that was written by a program that did not know of it.
        let beyond = current.transactions.iter().filter(|t| t.end > end);
        if beyond.count() > 1 {
            o.reason(Reason::Unreachable);
        }
        for transaction in std::mem::take(&mut current.transactions) {
            if transaction.end > end {
                break;
            }
            last.transaction = transaction.number;
            last.chain = transaction.chain;
            chains.insert(transaction.number, transaction.chain);
            times.push_back(transaction.time_ms);
            if times.len() > RECENT {
                times.pop_front();
            }
            apply(&mut objects, transaction, replaced.as_deref_mut());
        }
        let path = o.file(at)?.path.clone();
        o.tidy.adopted.push((path.clone(), end));
        match next {
            Some((index, content)) => {
                at = index;
                current = content;
            }
            None => {
                match current.tail {
                    Tail::Clean => {}
                    Tail::Torn(_) => o.tidy.torn = Some(path),
                    Tail::Middle(_) => o.reason(Reason::MiddleDamage),
                }
                break last;
            }
        }
    };
    for listed in &start.list.base {
        let path = layout.live.join(file_name(&listed.segment));
        o.tidy.adopted.push((path, listed.len));
    }

    // Everything that was not adopted.
    for index in rest {
        let file = o.file(index)?;
        let (path, base) = (file.path.clone(), file.header.kind == SegmentKind::Base);
        if !base && !matches!(o.loose(index)?, Loose::Empty) {
            o.reason(Reason::Unreachable);
        }
        o.tidy.stray.push(path);
    }
    for index in 0..o.files.len() {
        let g = o.file(index)?.header.generation;
        if g > generation {
            o.newer(index, &position)?;
        } else if g < generation {
            o.older(index, first)?;
        }
    }
    // Nothing can be lost with a file that has no records.
    let short: BTreeSet<&Path> = o
        .files
        .iter()
        .filter(|f| f.len <= RECORDS_START)
        .map(|f| f.path.as_path())
        .collect();
    let (empty, stray): (Vec<_>, Vec<_>) = std::mem::take(&mut o.tidy.stray)
        .into_iter()
        .partition(|p| short.contains(p.as_path()));
    o.tidy.empty.extend(empty);
    o.tidy.stray = stray;

    let mut history_incomplete = false;
    for listed in &start.list.history {
        let path = layout.hist.join(file_name(&listed.segment));
        let len = o.disk.open_to_read(&path).and_then(|f| o.disk.len(&f));
        match len {
            Ok(len) => history_incomplete |= len < listed.len,
            Err(e) if e.kind == ErrorKind::NotFound => history_incomplete = true,
            Err(e) if tolerant && e.kind == ErrorKind::Io => history_incomplete = true,
            Err(e) => return Err(e),
        }
    }
    let mark = match Mark::read(o.disk, &layout.mark, o.mk, &vault)? {
        Stored::Missing => MarkCheck::Missing,
        Stored::Unusable => MarkCheck::Unusable,
        Stored::Known(m)
            if m.header_generation > unlocked.header.generation()
                || m.transaction > position.transaction =>
        {
            MarkCheck::Older
        }
        Stored::Known(m) if chains.get(&m.transaction).is_some_and(|c| *c != m.chain) => {
            MarkCheck::Replaced
        }
        Stored::Known(_) => MarkCheck::Same,
    };
    Ok(Opened {
        objects,
        findings: Findings {
            read_only: o.reasons,
            torn: cut || o.tidy.torn.is_some(),
            history_incomplete,
            mark,
        },
        position,
        checkpoint: start.list,
        generation,
        newest: generations.last().copied().unwrap_or(generation),
        attempt,
        times: times.into(),
        tidy: o.tidy,
        keep_older: false,
        started: false,
    })
}

impl Opened {
    /// Whether the clock agrees with the last hundred Commits to within thirty
    /// days. When it does not, nothing may be thrown away for its age (§4).
    pub fn clock_agrees(&self, now_ms: u64) -> bool {
        let mut times = self.times.clone();
        times.sort_unstable();
        times
            .get(times.len() / 2)
            .is_none_or(|middle| middle.abs_diff(now_ms) <= CLOCK_SLACK)
    }

    /// Whether the user has to accept an older or replaced vault first (§5).
    pub fn needs_confirmation(&self, unlocked: &Unlocked) -> bool {
        matches!(self.findings.mark, MarkCheck::Older | MarkCheck::Replaced)
            || unlocked.copies.outside_ahead
            || unlocked.copies.folder_behind
    }

    /// Makes what was adopted durable, puts aside what was not, and returns the
    /// writer. `confirmed` says the user accepted the warnings of
    /// [`Opened::needs_confirmation`]. This is done once: after an error nothing may
    /// be written until the vault is opened again, and asking again is refused.
    pub fn start_writing<D: Disk>(
        &mut self,
        disk: &mut D,
        layout: &Layout,
        unlocked: &Unlocked,
        confirmed: bool,
        now_ms: u64,
    ) -> Result<Writer<D::File>> {
        if !self.findings.read_only.is_empty() || self.started {
            return Err(ErrorKind::ReadOnly.into());
        }
        if self.needs_confirmation(unlocked) && !confirmed {
            return Err(ErrorKind::Unconfirmed.into());
        }
        self.started = true;
        for (path, _) in &self.tidy.adopted {
            let file = disk.open(path)?;
            disk.sync_file(&file)?;
        }
        disk.sync_dir(&layout.live)?;

        if self.tidy.torn.is_some() || !self.tidy.stray.is_empty() {
            disk.create_dir(&layout.recovered)?;
            disk.sync_dir(&layout.root)?;
        }
        if let Some(path) = self.tidy.torn.take() {
            save_tail(disk, layout, unlocked, &path, &self.position, now_ms)?;
        }
        for path in self.tidy.stray.drain(..) {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let to = layout.recovered.join(format!("{now_ms:016x}-{name}"));
            disk.rename(&path, &to)?;
            disk.sync_dir(&layout.recovered)?;
        }
        for path in self.tidy.empty.drain(..) {
            disk.remove(&path)?;
        }
        disk.sync_dir(&layout.live)?;

        // From here on nothing depends on success: what stays is found again.
        if !self.findings.history_incomplete && !self.keep_older {
            for path in self.tidy.older.drain(..) {
                let _ = disk.remove(&path);
            }
            let listed: Vec<PathBuf> = self
                .checkpoint
                .history
                .iter()
                .map(|l| layout.hist.join(file_name(&l.segment)))
                .collect();
            for path in disk.list(&layout.hist).unwrap_or_default() {
                if path.extension().is_some_and(|e| e == "fns") && !listed.contains(&path) {
                    let _ = disk.remove(&path);
                }
            }
        }
        if let Ok(kept) = disk.list(&layout.recovered) {
            let extra = kept.len().saturating_sub(RECOVERED);
            // What was put aside just now stays, however many files it is.
            let new = format!("{now_ms:016x}-");
            let old = kept.iter().filter(|path| {
                let name = path.file_name().unwrap_or_default();
                !name.to_string_lossy().starts_with(&new)
            });
            for path in old.take(extra) {
                let _ = disk.remove(path);
            }
        }
        let attempt = self
            .attempt
            .checked_add(1)
            .ok_or(Error::new(ErrorKind::Overflow))?;
        Ok(Writer::new(
            layout.live.clone(),
            unlocked.header.vault(),
            self.generation,
            attempt,
            self.position,
        ))
    }
}

/// Keeps the bytes after the last Commit: file header, offset, bytes.
fn save_tail<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    unlocked: &Unlocked,
    path: &Path,
    position: &Position,
    now_ms: u64,
) -> Result<()> {
    let name = file_name(&position.segment);
    let same = format!("-{}-{:x}.tail", name.trim_end_matches(".fns"), position.len);
    // Written under another name first, so that half a copy does not count as saved.
    let unfinished = format!("{same}.new");
    let mut saved = false;
    for p in disk.list(&layout.recovered)? {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        if name.ends_with(&unfinished) {
            // One that is held by another does not stop anything: each try has its own.
            let _ = disk.remove(&p);
        }
        saved |= name.ends_with(&same);
    }
    if saved {
        // The try that saved it may have stopped before its name was known to last.
        return disk.sync_dir(&layout.recovered);
    }
    let file = disk.open_to_read(path)?;
    let len = disk.len(&file)?;
    // The first of the two copies need not be the one that opened.
    let (segment, bytes) =
        crate::segment::read_header(disk, &file, &unlocked.key, &unlocked.header.vault())?;
    if segment.segment != position.segment || len < position.len {
        return Err(ErrorKind::Damaged.into());
    }
    let mut head = [0u8; FILE_HEADER_LEN + 8];
    let (header, offset) = head.split_at_mut(FILE_HEADER_LEN);
    header.copy_from_slice(&bytes);
    offset.copy_from_slice(&position.len.to_le_bytes());
    let to = layout.recovered.join(format!("{now_ms:016x}{same}"));
    let new = layout.recovered.join(format!("{now_ms:016x}{unfinished}"));
    let out = disk.create_new(&new)?;
    let copied = (|| {
        disk.write_at(&out, 0, &head)?;
        let mut chunk = vec![0u8; 1 << 20];
        let (mut from, mut at) = (position.len, head.len() as u64);
        while from < len {
            let n = disk.read_at(&file, from, &mut chunk)?;
            if n == 0 {
                return Err(ErrorKind::Damaged.into());
            }
            disk.write_at(&out, at, chunk.get(..n).unwrap_or_default())?;
            from += n as u64;
            at += n as u64;
        }
        disk.sync_file(&out)?;
        disk.rename(&new, &to)?;
        disk.sync_dir(&layout.recovered)
    })();
    if copied.is_err() {
        drop(out);
        let _ = disk.remove(&new);
        let _ = disk.remove(&to);
    }
    copied
}

/// Records how far the vault has got (§5); called every minute, on locking and
/// on closing.
pub fn save_mark<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    unlocked: &Unlocked,
    position: &Position,
) -> Result<()> {
    Mark {
        header_generation: unlocked.header.generation(),
        transaction: position.transaction,
        chain: position.chain,
    }
    .write(disk, &layout.mark, &unlocked.key, &unlocked.header.vault())
}

/// Writes a new vault: folders, the first Checkpoint, then the header, then
/// the mark. Refuses a folder that already holds segments or a header.
pub fn create<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    unlocked: &Unlocked,
    now_ms: u64,
    rng: &mut impl Rng,
) -> Result<()> {
    let vault = unlocked.header.vault();
    if !disk.list(&layout.live)?.is_empty() {
        return Err(ErrorKind::Exists.into());
    }
    for path in [&layout.header.first, &layout.header.second] {
        match disk.open(path) {
            Ok(_) => return Err(ErrorKind::Exists.into()),
            Err(e) if e.kind == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    let outside = layout.mark.parent().unwrap_or(Path::new("."));
    for dir in [&*layout.root, &*layout.live, &*layout.hist, outside] {
        disk.create_dir(dir)?;
    }
    let mut segment = Id::default();
    rng.fill(&mut segment)?;
    let header = SegmentHeader {
        kind: SegmentKind::Live,
        vault,
        segment,
        generation: 1,
        attempt: 0,
        previous: Id::default(),
        previous_len: 0,
        previous_chain: chain_start(&vault),
    };
    let mut first = Segment::create(disk, &layout.live, &unlocked.key, header, 0)?;
    let record = Checkpoint::default().to_record(now_ms)?;
    first.append(disk, &[record], now_ms, rng)?;
    disk.sync_dir(&layout.root)?;
    header::write_new(disk, &layout.header, unlocked)?;
    let position = Position {
        segment,
        len: first.committed_len(),
        chain: first.chain(),
        transaction: first.last_transaction(),
    };
    save_mark(disk, layout, unlocked, &position)
}
