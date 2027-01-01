//! Segment files: the file header in two copies, encrypted records, the commit
//! chain (§4). The byte layout is in §13.

use std::path::{Path, PathBuf};

use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{Tag, XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use zeroize::{Zeroize, Zeroizing};

use crate::disk::Disk;
use crate::env::Rng;
use crate::keys::{sub_key, MasterKey, Purpose, Secret};
use crate::{Error, ErrorKind, Id, Result, FORMAT_VERSION};

const FILE_MAGIC: &[u8; 4] = b"FNSG";
const RECORD_MAGIC: &[u8; 4] = b"FNR1";
/// One copy of the file header, its HMAC included.
pub const FILE_HEADER_LEN: usize = 139;
/// Where the second copy starts.
pub const SECOND_COPY: u64 = 4096;
/// Where records start.
pub const RECORDS_START: u64 = 8192;
/// Marker, length, sequence number, nonce.
const PREFIX: usize = 40;
const TAG: usize = 16;
/// The largest ciphertext and tag of one record.
pub const MAX_SEALED: usize = 16 << 20;
/// The most bytes one transaction may take, its Commit included.
pub const MAX_TRANSACTION: u64 = 256 << 20;
/// Kind, transaction, object, generation, time, version flag, attachment count.
const PLAIN_FIXED: usize = 1 + 8 + 16 + 8 + 8 + 1 + 4;

/// A value of the commit chain.
pub type Chain = [u8; 32];

/// The chain before the first transaction of a vault.
pub fn chain_start(vault: &Id) -> Chain {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"fastnotes/v1/chain");
    hasher.update(vault);
    hasher.finalize().into()
}

/// Whether a segment is in use or kept as history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentKind {
    /// In `live/`, part of the chain.
    Live,
    /// In `hist/`.
    History,
    /// In `live/`, written by a compaction and listed in its Checkpoint.
    Base,
}

/// The authenticated file header of a segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentHeader {
    /// Live or history.
    pub kind: SegmentKind,
    /// The vault.
    pub vault: Id,
    /// This segment.
    pub segment: Id,
    /// Compaction generation.
    pub generation: u64,
    /// Which try at continuing after the previous segment this is.
    pub attempt: u32,
    /// The segment this one continues; zero for none.
    pub previous: Id,
    /// How much of the previous segment is committed.
    pub previous_len: u64,
    /// The chain value there.
    pub previous_chain: Chain,
}

impl SegmentHeader {
    fn body(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(FILE_HEADER_LEN);
        out.extend_from_slice(FILE_MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        out.push(match self.kind {
            SegmentKind::Live => 1,
            SegmentKind::History => 2,
            SegmentKind::Base => 3,
        });
        out.extend_from_slice(&self.vault);
        out.extend_from_slice(&self.segment);
        out.extend_from_slice(&self.generation.to_le_bytes());
        out.extend_from_slice(&self.attempt.to_le_bytes());
        out.extend_from_slice(&self.previous);
        out.extend_from_slice(&self.previous_len.to_le_bytes());
        out.extend_from_slice(&self.previous_chain);
        out
    }

    fn mac(&self, mk: &MasterKey) -> Result<Hmac<Sha256>> {
        let key = sub_key(mk, &self.vault, Purpose::SegmentHeader, &self.segment)?;
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&*key)
            .map_err(|_| Error::new(ErrorKind::Damaged))?;
        mac.update(&self.body());
        Ok(mac)
    }

    /// One copy as stored.
    pub fn to_bytes(&self, mk: &MasterKey) -> Result<[u8; FILE_HEADER_LEN]> {
        let mut out = [0; FILE_HEADER_LEN];
        let mut bytes = self.body();
        bytes.extend_from_slice(&self.mac(mk)?.finalize().into_bytes());
        out.copy_from_slice(&bytes);
        Ok(out)
    }

    fn parse(bytes: &[u8; FILE_HEADER_LEN], mk: &MasterKey, vault: &Id) -> Result<Self> {
        let damaged = || Error::new(ErrorKind::Damaged);
        let mut r = Reader(bytes);
        if r.take::<4>()? != *FILE_MAGIC {
            return Err(damaged());
        }
        match u16::from_le_bytes(r.take()?) {
            FORMAT_VERSION => {}
            v if v > FORMAT_VERSION => return Err(ErrorKind::NewerVersion.into()),
            _ => return Err(damaged()),
        }
        let kind = match r.take::<1>()? {
            [1] => SegmentKind::Live,
            [2] => SegmentKind::History,
            [3] => SegmentKind::Base,
            _ => return Err(damaged()),
        };
        let header = SegmentHeader {
            kind,
            vault: r.take()?,
            segment: r.take()?,
            generation: u64::from_le_bytes(r.take()?),
            attempt: u32::from_le_bytes(r.take()?),
            previous: r.take()?,
            previous_len: u64::from_le_bytes(r.take()?),
            previous_chain: r.take()?,
        };
        let stored: [u8; 32] = r.take()?;
        if header.vault != *vault {
            return Err(damaged());
        }
        header
            .mac(mk)?
            .verify_slice(&stored)
            .map_err(|_| damaged())?;
        Ok(header)
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (head, rest) = self
            .0
            .split_first_chunk::<N>()
            .ok_or(Error::new(ErrorKind::Damaged))?;
        self.0 = rest;
        Ok(*head)
    }
}

/// What a record does. Commits are made and checked inside this module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordKind {
    /// A new state of an object.
    Put,
    /// An object is removed or redirected.
    Delete,
    /// The list a compaction wrote; its content is not read here.
    Checkpoint,
}

const COMMIT: u8 = 3;

/// The version id of a team object (§6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VersionId {
    /// The seat that made it.
    pub seat: Id,
    /// That seat's sequence number.
    pub sequence: u64,
    /// Position within the change file.
    pub index: u32,
}

/// One record in the clear. The content clears itself.
pub struct Record {
    /// What it does.
    pub kind: RecordKind,
    /// The object.
    pub object: Id,
    /// The object's generation.
    pub object_generation: u64,
    /// UTC milliseconds when written here.
    pub time_ms: u64,
    /// Team vaults only.
    pub version: Option<VersionId>,
    /// Attachments the object refers to.
    pub attachments: Vec<Id>,
    /// The object's bytes.
    pub content: Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for Record {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Record")
    }
}

/// A committed transaction.
#[derive(Debug)]
pub struct Transaction {
    /// Its number.
    pub number: u64,
    /// Its records, without the Commit.
    pub records: Vec<Record>,
    /// When it was committed, in UTC milliseconds.
    pub time_ms: u64,
    /// The offset after its Commit.
    pub end: u64,
    /// The chain value there.
    pub chain: Chain,
}

/// What follows the last committed transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tail {
    /// Nothing.
    Clean,
    /// At most one unfinished or damaged transaction, from this offset.
    Torn(u64),
    /// Damage at this offset with something later after it, or a hole in what
    /// a successor says is committed.
    Middle(u64),
}

/// A segment as far as it can be believed.
#[derive(Debug)]
pub struct SegmentContent {
    /// The file header.
    pub header: SegmentHeader,
    /// Committed transactions, in order.
    pub transactions: Vec<Transaction>,
    /// The offset after the last Commit.
    pub committed_len: u64,
    /// The chain value there.
    pub chain: Chain,
    /// The number of the last transaction, or the one passed in.
    pub last_transaction: u64,
    /// What comes after.
    pub tail: Tail,
}

impl Record {
    /// The bytes it takes in a file.
    pub fn stored_len(&self) -> u64 {
        let version = if self.version.is_some() { 28 } else { 0 };
        let plain = PLAIN_FIXED + version + 16 * self.attachments.len() + self.content.len();
        (PREFIX + plain + TAG) as u64
    }
}

// ---- writing ----

/// The plaintext of a record, in one allocation that clears itself.
#[allow(clippy::too_many_arguments)]
fn plaintext(
    kind: u8,
    number: u64,
    object: &Id,
    generation: u64,
    time_ms: u64,
    version: Option<VersionId>,
    attachments: &[Id],
    content: &[u8],
) -> Result<Zeroizing<Vec<u8>>> {
    let len = attachments
        .len()
        .checked_mul(16)
        .and_then(|n| n.checked_add(content.len()))
        .and_then(|n| n.checked_add(PLAIN_FIXED + if version.is_some() { 28 } else { 0 }))
        .filter(|n| *n <= MAX_SEALED - TAG)
        .ok_or(Error::new(ErrorKind::TooLarge))?;
    let count = u32::try_from(attachments.len()).map_err(|_| Error::new(ErrorKind::TooLarge))?;
    let mut out = Zeroizing::new(Vec::with_capacity(len));
    out.push(kind);
    out.extend_from_slice(&number.to_le_bytes());
    out.extend_from_slice(object);
    out.extend_from_slice(&generation.to_le_bytes());
    out.extend_from_slice(&time_ms.to_le_bytes());
    match version {
        None => out.push(0),
        Some(v) => {
            out.push(1);
            out.extend_from_slice(&v.seat);
            out.extend_from_slice(&v.sequence.to_le_bytes());
            out.extend_from_slice(&v.index.to_le_bytes());
        }
    }
    out.extend_from_slice(&count.to_le_bytes());
    for id in attachments {
        out.extend_from_slice(id);
    }
    out.extend_from_slice(content);
    Ok(out)
}

fn aad(header: &[u8; FILE_HEADER_LEN], len: u32, sequence: u64, offset: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(FILE_HEADER_LEN + 24);
    out.extend_from_slice(header);
    out.extend_from_slice(RECORD_MAGIC);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&sequence.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
    out
}

/// A segment being appended to. After any failure it refuses further writes:
/// what is on disk past the last Commit is then unknown.
pub struct Segment<F> {
    header: SegmentHeader,
    header_bytes: [u8; FILE_HEADER_LEN],
    key: Secret,
    path: PathBuf,
    file: F,
    committed_len: u64,
    chain: Chain,
    last_transaction: u64,
    sequence: u64,
    broken: bool,
}

impl<F> std::fmt::Debug for Segment<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Segment")
    }
}

/// The name of a segment's file.
pub fn file_name(segment: &Id) -> String {
    let hex: String = segment.iter().map(|b| format!("{b:02x}")).collect();
    format!("{hex}.fns")
}

impl<F> Segment<F> {
    /// Creates the file with both header copies and makes file and name
    /// durable. `last_transaction` is the number the chain stands at.
    pub fn create<D: Disk<File = F>>(
        disk: &mut D,
        dir: &Path,
        mk: &MasterKey,
        header: SegmentHeader,
        last_transaction: u64,
    ) -> Result<Self> {
        let header_bytes = header.to_bytes(mk)?;
        let key = sub_key(mk, &header.vault, Purpose::Segment, &header.segment)?;
        let mut start = vec![0u8; RECORDS_START as usize];
        for at in [0, SECOND_COPY as usize] {
            if let Some(copy) = start.get_mut(at..at + FILE_HEADER_LEN) {
                copy.copy_from_slice(&header_bytes);
            }
        }
        let path = dir.join(file_name(&header.segment));
        let file = disk.create_new(&path)?;
        disk.write_at(&file, 0, &start)?;
        disk.sync_file(&file)?;
        disk.sync_dir(dir)?;
        Ok(Segment {
            header,
            header_bytes,
            key,
            path,
            file,
            committed_len: RECORDS_START,
            chain: header.previous_chain,
            last_transaction,
            sequence: 0,
            broken: false,
        })
    }

    /// Whether a write or sync failed, so that nothing more may be written here.
    pub fn is_broken(&self) -> bool {
        self.broken
    }
    /// The file header.
    pub fn header(&self) -> &SegmentHeader {
        &self.header
    }
    /// Where the file is.
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// The offset after the last Commit known to be on disk.
    pub fn committed_len(&self) -> u64 {
        self.committed_len
    }
    /// The chain value there.
    pub fn chain(&self) -> Chain {
        self.chain
    }
    /// The number of the last transaction known to be on disk.
    pub fn last_transaction(&self) -> u64 {
        self.last_transaction
    }

    /// Writes one transaction and its Commit in one go and syncs. Returns its
    /// number only when it is durable.
    pub fn append<D: Disk<File = F>>(
        &mut self,
        disk: &mut D,
        records: &[Record],
        commit_time_ms: u64,
        rng: &mut impl Rng,
    ) -> Result<u64> {
        if self.broken {
            // What broke it was noted then.
            return Err(ErrorKind::Io.into());
        }
        let number = self
            .last_transaction
            .checked_add(1)
            .ok_or(Error::new(ErrorKind::Overflow))?;
        let (bytes, chain, sequence) = self.seal(number, records, commit_time_ms, rng)?;
        let end = self
            .committed_len
            .checked_add(bytes.len() as u64)
            .ok_or(Error::new(ErrorKind::Overflow))?;
        self.broken = true;
        disk.write_at(&self.file, self.committed_len, &bytes)?;
        disk.sync_file(&self.file)?;
        self.broken = false;
        self.committed_len = end;
        self.chain = chain;
        self.sequence = sequence;
        self.last_transaction = number;
        Ok(number)
    }

    /// The bytes of a transaction; nothing is changed or written.
    fn seal(
        &self,
        number: u64,
        records: &[Record],
        commit_time_ms: u64,
        rng: &mut impl Rng,
    ) -> Result<(Vec<u8>, Chain, u64)> {
        if records.is_empty() {
            return Err(ErrorKind::Damaged.into());
        }
        let count = u32::try_from(records.len()).map_err(|_| Error::new(ErrorKind::TooLarge))?;
        let mut out = Vec::new();
        let mut sequence = self.sequence;
        let mut hasher = blake3::Hasher::new();
        hasher.update(&self.chain);
        hasher.update(&number.to_le_bytes());
        for record in records {
            let kind = match record.kind {
                RecordKind::Put => 1,
                RecordKind::Delete => 2,
                RecordKind::Checkpoint => 4,
            };
            let plain = plaintext(
                kind,
                number,
                &record.object,
                record.object_generation,
                record.time_ms,
                record.version,
                &record.attachments,
                &record.content,
            )?;
            let tag = self.push(&mut out, plain, &mut sequence, rng)?;
            hasher.update(&tag);
        }
        let chain: Chain = hasher.finalize().into();
        let mut content = [0u8; 36];
        let (head, tail) = content.split_at_mut(32);
        head.copy_from_slice(&chain);
        tail.copy_from_slice(&count.to_le_bytes());
        let plain = plaintext(
            COMMIT,
            number,
            &Id::default(),
            0,
            commit_time_ms,
            None,
            &[],
            &content,
        )?;
        self.push(&mut out, plain, &mut sequence, rng)?;
        Ok((out, chain, sequence))
    }

    /// Encrypts one record onto the end of `out` and returns its tag.
    fn push(
        &self,
        out: &mut Vec<u8>,
        mut plain: Zeroizing<Vec<u8>>,
        sequence: &mut u64,
        rng: &mut impl Rng,
    ) -> Result<[u8; TAG]> {
        let too_large = || Error::new(ErrorKind::TooLarge);
        let sealed = plain.len().checked_add(TAG).ok_or_else(too_large)?;
        let total = (out.len() as u64).saturating_add((PREFIX + sealed) as u64);
        if sealed > MAX_SEALED || total > MAX_TRANSACTION {
            return Err(too_large());
        }
        let len = u32::try_from(sealed).map_err(|_| too_large())?;
        let offset = self
            .committed_len
            .checked_add(out.len() as u64)
            .ok_or_else(too_large)?;
        let mut nonce = [0u8; 24];
        rng.fill(&mut nonce)?;
        let tag: [u8; TAG] = XChaCha20Poly1305::new((&*self.key).into())
            .encrypt_in_place_detached(
                XNonce::from_slice(&nonce),
                &aad(&self.header_bytes, len, *sequence, offset),
                &mut plain,
            )
            .map_err(|_| too_large())?
            .into();
        out.extend_from_slice(RECORD_MAGIC);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&sequence.to_le_bytes());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&plain);
        out.extend_from_slice(&tag);
        *sequence = sequence
            .checked_add(1)
            .ok_or(Error::new(ErrorKind::Overflow))?;
        Ok(tag)
    }
}

// ---- reading ----

struct Parsed {
    kind: u8,
    number: u64,
    record: Record,
}

fn parse_plaintext(plain: &[u8]) -> Result<Parsed> {
    let damaged = || Error::new(ErrorKind::Damaged);
    let mut r = Reader(plain);
    let [kind] = r.take::<1>()?;
    let number = u64::from_le_bytes(r.take()?);
    let object = r.take()?;
    let object_generation = u64::from_le_bytes(r.take()?);
    let time_ms = u64::from_le_bytes(r.take()?);
    let version = match r.take::<1>()? {
        [0] => None,
        [1] => Some(VersionId {
            seat: r.take()?,
            sequence: u64::from_le_bytes(r.take()?),
            index: u32::from_le_bytes(r.take()?),
        }),
        _ => return Err(damaged()),
    };
    let count = u32::from_le_bytes(r.take()?) as usize;
    // The count is checked against what is there before anything is reserved.
    if count > r.0.len() / 16 {
        return Err(damaged());
    }
    let mut attachments = Vec::with_capacity(count);
    for _ in 0..count {
        attachments.push(r.take()?);
    }
    let record_kind = match kind {
        1 | COMMIT => RecordKind::Put,
        2 => RecordKind::Delete,
        4 => RecordKind::Checkpoint,
        _ => return Err(damaged()),
    };
    Ok(Parsed {
        kind,
        number,
        record: Record {
            kind: record_kind,
            object,
            object_generation,
            time_ms,
            version,
            attachments,
            content: Zeroizing::new(r.0.to_vec()),
        },
    })
}

struct Source<'a, D: Disk> {
    disk: &'a mut D,
    file: D::File,
    /// When rescuing, distinguish new read gaps from damage already on disk.
    rescue: bool,
    /// Nothing at or after this offset is looked at.
    end: u64,
    header: [u8; FILE_HEADER_LEN],
    key: Secret,
}

struct Opened {
    parsed: Parsed,
    sequence: u64,
    tag: [u8; TAG],
    next: u64,
}

impl<D: Disk> Source<'_, D> {
    fn exact(&mut self, offset: u64, out: &mut [u8]) -> Result<()> {
        if self.disk.read_at(&self.file, offset, out)? != out.len() {
            // The length was checked before re-reading a candidate. EOF
            // now means we could not finish checking these bytes.
            let kind = if self.rescue {
                ErrorKind::Io
            } else {
                ErrorKind::Damaged
            };
            return Err(Error::at(kind, offset));
        }
        Ok(())
    }

    /// The length field of a record at `offset`, if it can be one.
    fn length_at(&mut self, offset: u64) -> Result<([u8; PREFIX], u32)> {
        let damaged = || Error::at(ErrorKind::Damaged, offset);
        let mut prefix = [0u8; PREFIX];
        if self.end.saturating_sub(offset) < PREFIX as u64 {
            return Err(damaged());
        }
        self.exact(offset, &mut prefix)?;
        let mut r = Reader(&prefix);
        if r.take::<4>()? != *RECORD_MAGIC {
            return Err(damaged());
        }
        let len = u32::from_le_bytes(r.take()?);
        let sealed = len as usize;
        if !(TAG..=MAX_SEALED).contains(&sealed)
            || self.end.saturating_sub(offset) < (PREFIX + sealed) as u64
        {
            return Err(damaged());
        }
        Ok((prefix, len))
    }

    /// Reads and authenticates the record at `offset`.
    fn record(&mut self, offset: u64) -> Result<Opened> {
        let (prefix, len) = self.length_at(offset)?;
        self.open_body(offset, offset, prefix, len)
    }

    /// Use exactly the prefix that was checked and charged to the scan.
    fn open_body(
        &mut self,
        offset: u64,
        original: u64,
        prefix: [u8; PREFIX],
        len: u32,
    ) -> Result<Opened> {
        let damaged = || Error::at(ErrorKind::Damaged, offset);
        let mut r = Reader(&prefix);
        r.take::<8>()?;
        let sequence = u64::from_le_bytes(r.take()?);
        let nonce: [u8; 24] = r.take()?;
        let mut body = Zeroizing::new(vec![0u8; len as usize]);
        self.exact(offset + PREFIX as u64, &mut body)?;
        let split = body.len() - TAG;
        let (text, tag_bytes) = body.split_at_mut(split);
        let mut tag = [0u8; TAG];
        tag.copy_from_slice(tag_bytes);
        XChaCha20Poly1305::new((&*self.key).into())
            .decrypt_in_place_detached(
                XNonce::from_slice(&nonce),
                &aad(&self.header, len, sequence, original),
                text,
                Tag::from_slice(&tag),
            )
            .map_err(|_| damaged())?;
        let parsed = parse_plaintext(text).map_err(|_| damaged())?;
        Ok(Opened {
            parsed,
            sequence,
            tag,
            next: offset + PREFIX as u64 + u64::from(len),
        })
    }

    /// Whether, from `from` on, a record of a transaction later than `current`
    /// still authenticates. The bytes tried are at most four times the file; no
    /// file this program wrote needs that many, so running out counts as yes.
    fn later_record(&mut self, from: u64, current: u64) -> Result<bool> {
        let scan = self.scan(from, 0, |parsed| Ok(parsed.number > current))?;
        Ok(scan.stopped || scan.limited)
    }

    /// Visits only records that authenticate at their actual file offset. The
    /// visitor may stop early. A bad length must never hide the following marker.
    fn scan(
        &mut self,
        from: u64,
        shift: u64,
        mut visit: impl FnMut(Parsed) -> Result<bool>,
    ) -> Result<Scan> {
        let rescue = self.rescue;
        // A saved tail starts at a different offset in its original segment.
        self.end.checked_add(shift).ok_or(ErrorKind::Damaged)?;
        let mut scan = Scan::default();
        let budget = self.end.saturating_mul(4);
        const BLOCK: u64 = 64 * 1024;
        const PAGE: u64 = 4096;
        // Carry at most three bytes across adjacent reads. Never join
        // fragments on opposite sides of an unreadable page.
        let mut chunk = vec![0u8; BLOCK as usize + 3];
        let mut carry = 0;
        let mut small_until = from;
        let mut at = from;
        let mut next = from;
        while at < self.end {
            let page = PAGE - at % PAGE;
            let size = if at < small_until { page } else { BLOCK };
            let want = (self.end - at).min(size);
            let requested = carry + want as usize;
            let read = match self
                .disk
                .read_at(&self.file, at, &mut chunk[carry..requested])
            {
                Ok(n) if n == want as usize => n,
                Ok(n) if rescue && n < want as usize => {
                    // EOF moved since the length query. Search the remaining
                    // bytes, but never accept a record extending past them.
                    self.end = at + n as u64;
                    scan.read_failed = true;
                    scan.damaged = true;
                    n
                }
                // Ordinary replay needs a stable file, even in a torn tail.
                Ok(_) => return Err(Error::at(ErrorKind::Damaged, at)),
                Err(e) if rescue && e.kind == ErrorKind::Io && want > page => {
                    // Retry this block once in smaller aligned pieces.
                    small_until = at + want;
                    continue;
                }
                Err(e) if rescue && e.kind == ErrorKind::Io => {
                    scan.read_failed = true;
                    scan.damaged = true;
                    carry = 0;
                    at += want;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let used = carry + read;
            let start = at - carry as u64;
            let found = chunk[..used]
                .windows(4)
                .enumerate()
                .filter(|(_, w)| w == RECORD_MAGIC)
                .map(|(i, _)| start + i as u64);
            for offset in found {
                if offset < next {
                    continue;
                }
                // Trying a candidate costs its prefix even when the length is wrong.
                if !scan.charge(PREFIX as u64, budget) {
                    return Ok(scan);
                }
                let (prefix, len) = match self.length_at(offset) {
                    Ok(pair) => pair,
                    Err(e) if rescue && e.kind == ErrorKind::Io => {
                        scan.read_failed = true;
                        scan.damaged = true;
                        continue;
                    }
                    Err(e) if e.kind == ErrorKind::Damaged => continue,
                    Err(e) => return Err(e),
                };
                if !scan.charge(u64::from(len), budget) {
                    return Ok(scan);
                }
                match self.open_body(offset, offset + shift, prefix, len) {
                    Ok(o) => {
                        scan.damaged |= offset != next;
                        next = o.next;
                        if visit(o.parsed)? {
                            scan.stopped = true;
                            return Ok(scan);
                        }
                    }
                    Err(e) if rescue && e.kind == ErrorKind::Io => {
                        scan.read_failed = true;
                        scan.damaged = true;
                    }
                    Err(e) if e.kind == ErrorKind::Damaged => {}
                    Err(e) => return Err(e),
                }
            }
            at += read as u64;
            carry = if at <= next { 0 } else { used.min(3) };
            chunk.copy_within(used - carry..used, 0);
            at = at.max(next);
        }
        scan.damaged |= next != self.end;
        Ok(scan)
    }
}

/// What could be scanned, not a statement that any transaction was committed.
#[derive(Debug, Default)]
pub struct Scan {
    /// Bytes charged for candidate prefixes and bodies.
    pub tried: u64,
    /// A gap or an unread tail.
    pub damaged: bool,
    /// The work budget ran out before the end of this file.
    pub limited: bool,
    /// A page or candidate could not be read, even though scanning continued.
    pub read_failed: bool,
    stopped: bool,
}

impl Scan {
    fn charge(&mut self, bytes: u64, budget: u64) -> bool {
        if bytes > budget - self.tried {
            self.damaged = true;
            self.limited = true;
            return false;
        }
        self.tried += bytes;
        true
    }
}

pub(crate) fn saved_tail(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tail"))
}

/// Which files to examine. Only the recovered directory holds saved tails.
/// The extension decides what to try, never what to trust.
pub fn rescue_file(path: &Path, recovered: bool) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("fns"))
        || (recovered && saved_tail(path))
}

/// Reads a segment or a saved tail (§15). The latter contains one header
/// and the original offset, which is authenticated with each recovered record.
/// Reads individual Put and Delete records for a separate, unverified vault.
/// This never applies them to the source or regards them as committed.
pub fn rescue_segment<D: Disk>(
    disk: &mut D,
    path: &Path,
    mk: &MasterKey,
    vault: &Id,
    mut keep: impl FnMut(Record) -> Result<()>,
) -> Result<Scan> {
    let file = disk.open_to_read(path)?;
    let (header, bytes, from, shift) = if saved_tail(path) {
        let mut saved = [0u8; FILE_HEADER_LEN + 8];
        // Disk::read_at fills the buffer unless it reaches EOF.
        if disk.read_at(&file, 0, &mut saved)? != saved.len() {
            return Err(ErrorKind::Damaged.into());
        }
        let mut reader = Reader(&saved);
        let bytes = reader.take()?;
        let header = SegmentHeader::parse(&bytes, mk, vault)?;
        let original = u64::from_le_bytes(reader.take()?);
        if original < RECORDS_START {
            return Err(ErrorKind::Damaged.into());
        }
        let start = saved.len() as u64;
        (header, bytes, start, original - start)
    } else {
        let (header, bytes) = read_header(disk, &file, mk, vault)?;
        (header, bytes, RECORDS_START, 0)
    };
    let mut source = Source {
        end: disk.len(&file)?,
        key: sub_key(mk, vault, Purpose::Segment, &header.segment)?,
        header: bytes,
        rescue: true,
        disk,
        file,
    };
    source.scan(from, shift, |parsed| {
        if parsed.kind != COMMIT
            && matches!(parsed.record.kind, RecordKind::Put | RecordKind::Delete)
        {
            keep(parsed.record)?;
        }
        Ok(false)
    })
}

/// Both copies are checked. They must agree if both authenticate. A copy
/// that claims a newer version only counts when neither authenticates.
pub(crate) fn read_header<D: Disk>(
    disk: &mut D,
    file: &D::File,
    mk: &MasterKey,
    vault: &Id,
) -> Result<(SegmentHeader, [u8; FILE_HEADER_LEN])> {
    let mut found = None;
    let mut newer = false;
    let mut failed = None;
    for at in [0, SECOND_COPY] {
        let mut bytes = [0u8; FILE_HEADER_LEN];
        match disk.read_at(file, at, &mut bytes) {
            Ok(read) if read == bytes.len() => {}
            Ok(_) => continue,
            Err(e) if e.kind == ErrorKind::Cancelled => return Err(e),
            // The other copy may still hold.
            Err(e) => {
                failed.get_or_insert(e);
                continue;
            }
        }
        match SegmentHeader::parse(&bytes, mk, vault) {
            Ok(header) => match found {
                None => found = Some((header, bytes)),
                // Written once and equal; two that differ cannot be trusted.
                Some((first, _)) if first != header => {
                    return Err(ErrorKind::Damaged.into());
                }
                Some(_) => {}
            },
            Err(e) => newer |= e.kind == ErrorKind::NewerVersion,
        }
    }
    // What could not be read may be fine the next time, so it is told before the rest.
    found.ok_or(failed.unwrap_or(Error::new(if newer {
        ErrorKind::NewerVersion
    } else {
        ErrorKind::Damaged
    })))
}

/// The file header of a segment, and the length of the file.
pub fn read_segment_header<D: Disk>(
    disk: &mut D,
    path: &Path,
    mk: &MasterKey,
    vault: &Id,
) -> Result<(SegmentHeader, u64)> {
    let file = disk.open_to_read(path)?;
    let (header, _) = read_header(disk, &file, mk, vault)?;
    Ok((header, disk.len(&file)?))
}

/// The number of the transaction a segment begins with, or `None` when its
/// first record does not authenticate. For segments with no predecessor to
/// tell it (§15.2).
pub fn first_transaction<D: Disk>(
    disk: &mut D,
    path: &Path,
    mk: &MasterKey,
    vault: &Id,
) -> Result<Option<u64>> {
    let file = disk.open_to_read(path)?;
    let (header, header_bytes) = read_header(disk, &file, mk, vault)?;
    let mut source = Source {
        end: disk.len(&file)?,
        key: sub_key(mk, vault, Purpose::Segment, &header.segment)?,
        header: header_bytes,
        rescue: false,
        disk,
        file,
    };
    match source.record(RECORDS_START) {
        Ok(opened) => Ok(Some(opened.parsed.number)),
        Err(e) if e.kind == ErrorKind::Damaged => Ok(None),
        Err(e) => Err(e),
    }
}

/// Reads a segment, applying only committed transactions.
///
/// `previous_transaction` is the number the chain stands at before this
/// segment. `committed` is the length a successor records; if given, nothing
/// past it is read, and anything short of it is damage.
pub fn read_segment<D: Disk>(
    disk: &mut D,
    path: &Path,
    mk: &MasterKey,
    vault: &Id,
    previous_transaction: u64,
    committed: Option<u64>,
) -> Result<SegmentContent> {
    let file = disk.open_to_read(path)?;
    let (header, header_bytes) = read_header(disk, &file, mk, vault)?;
    let len = disk.len(&file)?;
    let mut source = Source {
        end: committed.map_or(len, |c| c.min(len)),
        key: sub_key(mk, vault, Purpose::Segment, &header.segment)?,
        header: header_bytes,
        rescue: false,
        disk,
        file,
    };
    let mut content = SegmentContent {
        header,
        transactions: Vec::new(),
        committed_len: RECORDS_START,
        chain: header.previous_chain,
        last_transaction: previous_transaction,
        tail: Tail::Clean,
    };
    let mut offset = RECORDS_START;
    let mut sequence = 0u64;
    let mut pending: Vec<Record> = Vec::new();
    let mut pending_bytes = 0u64;
    let mut hasher = blake3::Hasher::new();
    let damage = loop {
        if offset >= source.end {
            break None;
        }
        let Some(number) = content.last_transaction.checked_add(1) else {
            return Err(ErrorKind::Overflow.into());
        };
        let opened = match source.record(offset) {
            Ok(o) => o,
            Err(e) if e.kind == ErrorKind::Damaged => break Some(offset),
            Err(e) => return Err(e),
        };
        pending_bytes = pending_bytes.saturating_add(opened.next - offset);
        if opened.sequence != sequence
            || opened.parsed.number != number
            || pending_bytes > MAX_TRANSACTION
        {
            break Some(offset);
        }
        if pending.is_empty() {
            hasher.reset();
            hasher.update(&content.chain);
            hasher.update(&number.to_le_bytes());
        }
        if opened.parsed.kind == COMMIT {
            let chain: Chain = hasher.finalize().into();
            let mut r = Reader(&opened.parsed.record.content);
            let stored: Chain = r.take().unwrap_or_default();
            let count = r.take().map(u32::from_le_bytes).unwrap_or_default();
            if blake3::Hash::from(stored) != blake3::Hash::from(chain)
                || !r.0.is_empty()
                || pending.is_empty()
                || count as usize != pending.len()
            {
                break Some(offset);
            }
            content.transactions.push(Transaction {
                number,
                records: std::mem::take(&mut pending),
                time_ms: opened.parsed.record.time_ms,
                end: opened.next,
                chain,
            });
            content.chain = chain;
            content.last_transaction = number;
            content.committed_len = opened.next;
            pending_bytes = 0;
        } else {
            hasher.update(&opened.tag);
            pending.push(opened.parsed.record);
        }
        offset = opened.next;
        sequence = sequence.saturating_add(1);
    };
    hasher.zeroize();
    content.tail = match (committed, damage) {
        (Some(c), _) if content.committed_len != c => Tail::Middle(content.committed_len),
        (Some(_), _) => Tail::Clean,
        (None, Some(at)) => {
            // The unfinished transaction is the next one; anything later than
            // it means the damage is in the middle.
            let current = content.last_transaction.saturating_add(1);
            if source.later_record(at, current)? {
                Tail::Middle(at)
            } else {
                Tail::Torn(content.committed_len)
            }
        }
        (None, None) if content.committed_len == len => Tail::Clean,
        // Records without a Commit, or a file cut before its records.
        (None, None) => Tail::Torn(content.committed_len.min(len)),
    };
    Ok(content)
}
