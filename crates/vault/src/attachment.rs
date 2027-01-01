//! Attachments: one encrypted file each, in chunks that can be read singly,
//! written once and never changed (§7, §15.7).

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use chacha20poly1305::aead::stream::{NewStream, Nonce, StreamBE32, StreamPrimitive};
use chacha20poly1305::aead::{KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use zeroize::Zeroizing;

use crate::disk::Disk;
use crate::env::Rng;
use crate::error::disk_failed;
use crate::header::{Kind, Unlocked};
use crate::keys::{sub_key, Purpose};
use crate::open::Layout;
use crate::{Error, ErrorKind, Id, Result, FORMAT_VERSION};

const MAGIC: &[u8; 4] = b"FNAT";
const PREFIX: usize = 19;
const HEADER: usize = 4 + 2 + 1 + 16 + 16 + PREFIX;
const TAG: usize = 16;
/// The clear bytes in every chunk but the last.
pub const CHUNK: usize = 1 << 20;
/// The largest attachment.
pub const MAX_LEN: u64 = 2 << 30;

/// In a header: its key comes from that of the vault.
const OWN: u8 = 1;
/// In a header: it has a key of its own, and the id of a space in place of the vault's.
const SHARED: u8 = 2;

type Stream = StreamBE32<XChaCha20Poly1305>;

/// A stored attachment, as a record refers to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stored {
    /// Its id.
    pub id: Id,
    /// Its clear length.
    pub len: u64,
}

/// A verified copy, or the reason a source attachment had to be skipped.
/// Failures writing, checking or cleaning the destination are errors instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RescueCopy {
    /// The destination file could be read back in full.
    Saved(Stored),
    /// No incomplete file remains in the destination.
    Skipped(ErrorKind),
}

fn hex(id: &Id) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

/// Where an attachment is.
pub fn path(layout: &Layout, id: &Id) -> PathBuf {
    let name = hex(id);
    let folder = name.get(..2).unwrap_or_default();
    layout.attachments.join(folder).join(format!("{name}.fna"))
}

fn stream(unlocked: &Unlocked, id: &Id, prefix: &[u8; PREFIX]) -> Result<Stream> {
    let key = sub_key(
        &unlocked.key,
        &unlocked.header.vault(),
        Purpose::Attachment,
        id,
    )?;
    Ok(stream_with(&key, prefix))
}

fn stream_with(key: &[u8; 32], prefix: &[u8; PREFIX]) -> Stream {
    let cipher = XChaCha20Poly1305::new(key.into());
    Stream::from_aead(cipher, Nonce::<_, Stream>::from_slice(prefix))
}

fn header(vault: &Id, id: &Id, prefix: &[u8; PREFIX]) -> Vec<u8> {
    header_of(OWN, vault, id, prefix)
}

fn header_of(kind: u8, vault: &Id, id: &Id, prefix: &[u8; PREFIX]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.push(kind);
    out.extend_from_slice(vault);
    out.extend_from_slice(id);
    out.extend_from_slice(prefix);
    out
}

/// Reads until the buffer is full or the source ends.
fn fill(source: &mut dyn Read, out: &mut [u8]) -> Result<usize> {
    let mut done = 0usize;
    while let Some(rest) = out.get_mut(done..).filter(|r| !r.is_empty()) {
        match source.read(rest) {
            Ok(0) => break,
            Ok(n) => done = done.saturating_add(n),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(disk_failed(&e)),
        }
    }
    Ok(done.min(out.len()))
}

/// Encrypts a source into a new file and makes it durable. Only then may a
/// record refer to it.
pub fn add<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    unlocked: &Unlocked,
    source: &mut dyn Read,
    rng: &mut impl Rng,
) -> Result<Stored> {
    let mut id = Id::default();
    rng.fill(&mut id)?;
    let read = |out: &mut [u8]| fill(source, out).map(Some);
    add_as(disk, layout, unlocked, id, read, rng)?.ok_or(ErrorKind::Io.into())
}

/// The first file may also have created both its bucket and `att/`.
fn sync_folders<D: Disk>(disk: &mut D, layout: &Layout, folder: &Path) -> Result<()> {
    disk.sync_dir(folder)?;
    disk.sync_dir(&layout.attachments)?;
    disk.sync_dir(&layout.root)
}

/// A new file, even when rescue must keep the id that the text refers to.
fn add_as<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    unlocked: &Unlocked,
    id: Id,
    read: impl FnMut(&mut [u8]) -> Result<Option<usize>>,
    rng: &mut impl Rng,
) -> Result<Option<Stored>> {
    let path = path(layout, &id);
    let folder = path.parent().unwrap_or(&layout.attachments).to_path_buf();
    disk.create_dir(&folder)?;
    let file = disk.create_new(&path)?;
    let written = write(disk, &file, unlocked, &id, read, rng).and_then(|len| {
        let Some(len) = len else {
            return Ok(None);
        };
        disk.sync_file(&file)?;
        sync_folders(disk, layout, &folder)?;
        Ok(Some(Stored { id, len }))
    });
    if !matches!(written, Ok(Some(_))) {
        // Clean up only the file created above. Preserve the first write
        // error. On source loss alone the destination must still be clean.
        drop(file);
        let cleaned = disk.remove(&path).and_then(|()| disk.sync_dir(&folder));
        if written.is_ok() {
            cleaned?;
        }
    }
    written
}

fn write<D: Disk>(
    disk: &mut D,
    file: &D::File,
    unlocked: &Unlocked,
    id: &Id,
    mut read: impl FnMut(&mut [u8]) -> Result<Option<usize>>,
    rng: &mut impl Rng,
) -> Result<Option<u64>> {
    let mut prefix = [0u8; PREFIX];
    rng.fill(&mut prefix)?;
    let aad = header(&unlocked.header.vault(), id, &prefix);
    let stream = stream(unlocked, id, &prefix)?;
    disk.write_at(file, 0, &aad)?;
    let mut now = Zeroizing::new(vec![0u8; CHUNK]);
    let mut next = Zeroizing::new(vec![0u8; CHUNK]);
    let (mut at, mut len) = (HEADER as u64, 0u64);
    // None is a damaged source, Some(0) is an authenticated end of file.
    let Some(mut have) = read(&mut now)? else {
        return Ok(None);
    };
    // The last chunk is marked, so one is read ahead.
    for position in 0u32.. {
        let following = if have == CHUNK {
            let Some(n) = read(&mut next)? else {
                return Ok(None);
            };
            n
        } else {
            0
        };
        len = len.saturating_add(have as u64);
        if len > MAX_LEN {
            return Err(ErrorKind::TooLarge.into());
        }
        let payload = Payload {
            msg: now.get(..have).unwrap_or_default(),
            aad: &aad,
        };
        let sealed = stream
            .encrypt(position, following == 0, payload)
            .map_err(|_| Error::new(ErrorKind::TooLarge))?;
        disk.write_at(file, at, &sealed)?;
        at = at.saturating_add(sealed.len() as u64);
        if following == 0 {
            break;
        }
        std::mem::swap(&mut now, &mut next);
        have = following;
    }
    Ok(Some(len))
}

/// An attachment open for reading, chunk by chunk.
pub struct Attachment<F> {
    file: F,
    id: Id,
    aad: Vec<u8>,
    stream: Stream,
    len: u64,
}

impl<F> std::fmt::Debug for Attachment<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Attachment")
    }
}

impl<F> Attachment<F> {
    /// Opens it if its file has the length the record says.
    pub fn open<D: Disk<File = F>>(
        disk: &mut D,
        layout: &Layout,
        unlocked: &Unlocked,
        stored: &Stored,
    ) -> Result<Self> {
        let file = disk.open_to_read(&path(layout, &stored.id))?;
        Self::from_file(disk, file, unlocked, stored)
    }

    /// For rescue, where the only surviving reference may be an inline id.
    /// A length inferred from the file is only a hint: every chunk, including
    /// the final one, must still authenticate.
    pub fn for_rescue<D: Disk<File = F>>(
        disk: &mut D,
        layout: &Layout,
        unlocked: &Unlocked,
        id: Id,
    ) -> Result<Self> {
        let file = disk.open_to_read(&path(layout, &id))?;
        let body = disk
            .len(&file)?
            .checked_sub(HEADER as u64)
            .ok_or(ErrorKind::Damaged)?;
        let chunks = body.div_ceil((CHUNK + TAG) as u64).max(1);
        let len = body
            .checked_sub(chunks * TAG as u64)
            .ok_or(ErrorKind::Damaged)?;
        Self::from_file(disk, file, unlocked, &Stored { id, len })
    }

    fn from_file<D: Disk<File = F>>(
        disk: &mut D,
        file: F,
        unlocked: &Unlocked,
        stored: &Stored,
    ) -> Result<Self> {
        let damaged = || Error::new(ErrorKind::Damaged);
        let mut bytes = [0u8; HEADER];
        if disk.read_at(&file, 0, &mut bytes)? != HEADER {
            return Err(damaged());
        }
        let version = bytes.get(4..6).and_then(|v| v.try_into().ok());
        if bytes.starts_with(MAGIC) && version.map(u16::from_le_bytes) > Some(FORMAT_VERSION) {
            return Err(ErrorKind::NewerVersion.into());
        }
        let prefix = bytes.last_chunk::<PREFIX>().ok_or_else(damaged)?;
        let aad = header(&unlocked.header.vault(), &stored.id, prefix);
        let chunks = Self::count(stored.len);
        let expected = (chunks * TAG as u64)
            .checked_add(stored.len)
            .and_then(|n| n.checked_add(HEADER as u64));
        if stored.len > MAX_LEN || aad != bytes || expected != Some(disk.len(&file)?) {
            return Err(damaged());
        }
        Ok(Attachment {
            stream: stream(unlocked, &stored.id, prefix)?,
            file,
            id: stored.id,
            aad,
            len: stored.len,
        })
    }

    /// Re-encrypts a file into a fresh vault, without a plaintext file or a
    /// whole-file allocation. Keep source read failures distinct from damage.
    /// Destination errors must not be mistaken for missing source data.
    pub fn rescue_into<S: Disk<File = F>, D: Disk>(
        &self,
        source: &mut S,
        disk: &mut D,
        layout: &Layout,
        unlocked: &Unlocked,
        rng: &mut impl Rng,
    ) -> Result<RescueCopy> {
        let mut index = 0;
        let mut skipped = None;
        let read = |out: &mut [u8]| {
            if index == self.chunks() {
                return Ok(Some(0));
            }
            let clear = match self.chunk(source, index) {
                Ok(clear) => clear,
                Err(e)
                    if matches!(
                        e.kind,
                        ErrorKind::Damaged
                            | ErrorKind::Io
                            | ErrorKind::NotFound
                            | ErrorKind::NewerVersion
                    ) =>
                {
                    skipped = Some(e.kind);
                    return Ok(None);
                }
                Err(e) => return Err(e),
            };
            index += 1;
            out[..clear.len()].copy_from_slice(&clear);
            Ok(Some(clear.len()))
        };
        let Some(stored) = add_as(disk, layout, unlocked, self.id, read, rng)? else {
            return Ok(RescueCopy::Skipped(skipped.ok_or(ErrorKind::Damaged)?));
        };
        let check = Self::check_copy(disk, layout, unlocked, &stored)?;
        if check != self.len {
            return Err(ErrorKind::Damaged.into());
        }
        Ok(RescueCopy::Saved(stored))
    }

    fn check_copy<D: Disk>(
        disk: &mut D,
        layout: &Layout,
        unlocked: &Unlocked,
        stored: &Stored,
    ) -> Result<u64> {
        let check = Attachment::open(disk, layout, unlocked, stored)?;
        let mut read = 0;
        for i in 0..check.chunks() {
            read += check.chunk(disk, i)?.len() as u64;
        }
        Ok(read)
    }

    fn count(len: u64) -> u64 {
        len.div_ceil(CHUNK as u64).max(1)
    }

    /// How many chunks there are; at least one.
    pub fn chunks(&self) -> u64 {
        Self::count(self.len)
    }

    /// The clear bytes of one chunk.
    pub fn chunk<D: Disk<File = F>>(&self, disk: &mut D, index: u64) -> Result<Zeroizing<Vec<u8>>> {
        let damaged = || Error::new(ErrorKind::Damaged);
        let last = index.checked_add(1) == Some(self.chunks());
        let position = u32::try_from(index).map_err(|_| damaged())?;
        if index >= self.chunks() {
            return Err(damaged());
        }
        let clear = if last {
            self.len - index * CHUNK as u64
        } else {
            CHUNK as u64
        } as usize;
        let at = HEADER as u64 + index * (CHUNK + TAG) as u64;
        let mut sealed = vec![0u8; clear + TAG];
        if disk.read_at(&self.file, at, &mut sealed)? != sealed.len() {
            return Err(damaged());
        }
        let payload = Payload {
            msg: &sealed,
            aad: &self.aad,
        };
        self.stream
            .decrypt(position, last, payload)
            .map(Zeroizing::new)
            .map_err(|_| damaged())
    }
}

/// An attachment that several vaults have, as the same bytes in each: with a key of its
/// own (`docs/team-format.md` §6). They are small enough to be in memory.
#[derive(Clone, Copy)]
pub struct Shared<'a> {
    /// The space it belongs to.
    pub space: &'a Id,
    /// Its id.
    pub id: &'a Id,
    /// Its key, with which nothing else may ever be encrypted.
    pub key: &'a [u8; 32],
}

/// Without the key.
impl std::fmt::Debug for Shared<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Shared")
    }
}

/// How long the file of an attachment of this clear length is.
pub fn file_len(len: u64) -> u64 {
    let chunks = len.div_ceil(CHUNK as u64).max(1);
    len.saturating_add(chunks.saturating_mul(TAG as u64))
        .saturating_add(HEADER as u64)
}

impl Shared<'_> {
    /// The whole file that holds these bytes.
    pub fn seal(&self, clear: &[u8], rng: &mut impl Rng) -> Result<Vec<u8>> {
        let mut prefix = [0u8; PREFIX];
        rng.fill(&mut prefix)?;
        let aad = header_of(SHARED, self.space, self.id, &prefix);
        let stream = stream_with(self.key, &prefix);
        let whole = usize::try_from(file_len(clear.len() as u64));
        let mut file = Vec::with_capacity(whole.map_err(|_| ErrorKind::TooLarge)?);
        file.extend_from_slice(&aad);
        // Nothing at all is one chunk, too.
        let mut chunks = clear.chunks(CHUNK).peekable();
        let mut msg = chunks.next().unwrap_or_default();
        for position in 0u32.. {
            let next = chunks.next();
            let payload = Payload { msg, aad: &aad };
            let sealed = stream.encrypt(position, next.is_none(), payload);
            file.extend(sealed.map_err(|_| Error::new(ErrorKind::TooLarge))?);
            match next {
                Some(next) => msg = next,
                None => break,
            }
        }
        Ok(file)
    }

    /// What is in a file that must hold this many bytes.
    pub fn open(&self, file: &[u8], len: u64) -> Result<Zeroizing<Vec<u8>>> {
        let damaged = || Error::new(ErrorKind::Damaged);
        if file.len() as u64 != file_len(len) {
            return Err(damaged());
        }
        let (aad, sealed) = file.split_at_checked(HEADER).ok_or_else(damaged)?;
        let prefix = aad.last_chunk::<PREFIX>().ok_or_else(damaged)?;
        if aad != header_of(SHARED, self.space, self.id, prefix) {
            return Err(damaged());
        }
        let stream = stream_with(self.key, prefix);
        let len = usize::try_from(len).map_err(|_| damaged())?;
        let mut clear = Zeroizing::new(Vec::with_capacity(len));
        let mut chunks = (0u32..).zip(sealed.chunks(CHUNK + TAG)).peekable();
        while let Some((position, msg)) = chunks.next() {
            let last = chunks.peek().is_none();
            let part = stream.decrypt(position, last, Payload { msg, aad });
            clear.extend_from_slice(&Zeroizing::new(part.map_err(|_| damaged())?));
        }
        Ok(clear)
    }
}

/// The key of an attachment that is not encrypted with what follows from the key of the
/// vault it is in (see [`Shared`]).
pub struct OtherKey {
    /// The space it belongs to.
    pub space: Id,
    /// Its key.
    pub key: Zeroizing<[u8; 32]>,
}

/// Without the key.
impl std::fmt::Debug for OtherKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OtherKey")
    }
}

/// Authenticates a whole file as it is read for something else, piece by piece in its
/// order.
pub(crate) struct Check<'a> {
    unlocked: &'a Unlocked,
    other: Option<&'a OtherKey>,
    id: Id,
    /// How many bytes of the file are still to come.
    left: u64,
    /// The header, and then one chunk at a time.
    part: Vec<u8>,
    open: Option<(Stream, Vec<u8>)>,
    position: u32,
    found: Found,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Found {
    /// Nothing wrong so far.
    Well,
    Damaged,
    /// Its key is not known here, so nothing can be said.
    Unknown,
}

impl<'a> Check<'a> {
    /// For the file of this attachment, which is this long.
    pub(crate) fn new(
        unlocked: &'a Unlocked,
        other: Option<&'a OtherKey>,
        id: Id,
        len: u64,
    ) -> Self {
        Check {
            unlocked,
            other,
            id,
            left: len,
            part: Vec::new(),
            open: None,
            position: 0,
            found: Found::Well,
        }
    }

    /// Takes the next piece of the file.
    pub(crate) fn feed(&mut self, mut piece: &[u8]) {
        while !piece.is_empty() && self.found == Found::Well {
            let want = match self.open {
                None => HEADER,
                Some(_) => CHUNK + TAG,
            };
            let take = (want - self.part.len()).min(piece.len());
            let (now, rest) = piece.split_at(take);
            piece = rest;
            self.part.extend_from_slice(now);
            self.left = self.left.saturating_sub(take as u64);
            if self.part.len() == want || self.left == 0 {
                self.step();
                self.part.clear();
            }
        }
    }

    /// Looks at the header or the chunk that is complete now.
    fn step(&mut self) {
        let Some((stream, aad)) = &self.open else {
            return self.begin();
        };
        let payload = Payload {
            msg: &self.part,
            aad,
        };
        match stream.decrypt(self.position, self.left == 0, payload) {
            Ok(clear) => drop(Zeroizing::new(clear)),
            Err(_) => self.found = Found::Damaged,
        }
        self.position = self.position.saturating_add(1);
    }

    fn begin(&mut self) {
        self.found = Found::Damaged;
        let Some(prefix) = self.part.last_chunk::<PREFIX>() else {
            return;
        };
        let vault = self.unlocked.header.vault();
        let stream = match self.part.get(6) {
            Some(&OWN) if self.part == header(&vault, &self.id, prefix) => {
                stream(self.unlocked, &self.id, prefix).ok()
            }
            // Only a team vault has files with keys of their own.
            Some(&SHARED) if self.unlocked.header.kind() == Kind::Team => {
                let Some(other) = self.other else {
                    self.found = Found::Unknown;
                    return;
                };
                (self.part == header_of(SHARED, &other.space, &self.id, prefix))
                    .then(|| stream_with(&other.key, prefix))
            }
            _ => None,
        };
        // A file has at least one chunk after its header.
        if let Some(stream) = stream.filter(|_| self.part.len() == HEADER && self.left > 0) {
            self.open = Some((stream, self.part.clone()));
            self.found = Found::Well;
        }
    }

    /// What can be said of what was fed.
    pub(crate) fn found(&self) -> Found {
        match self.found {
            Found::Well if self.open.is_none() || self.left > 0 || self.position == 0 => {
                Found::Damaged
            }
            found => found,
        }
    }
}

/// Puts the file of a shared attachment in its place and makes it durable. Only then may
/// a record refer to it. One that is there is replaced: it can only hold the same.
pub fn put<D: Disk>(disk: &mut D, layout: &Layout, id: &Id, file: &[u8]) -> Result<()> {
    let path = path(layout, id);
    let folder = path.parent().unwrap_or(&layout.attachments).to_path_buf();
    disk.create_dir(&folder)?;
    // What was left by one that was not finished is in the way.
    let new = path.with_extension("tmp");
    if disk.list(&folder)?.contains(&new) {
        disk.remove(&new)?;
    }
    let to = disk.create_new(&new)?;
    let written = disk
        .write_at(&to, 0, file)
        .and_then(|()| disk.sync_file(&to));
    drop(to);
    if let Err(error) = written.and_then(|()| disk.rename(&new, &path)) {
        let _ = disk.remove(&new);
        return Err(error);
    }
    sync_folders(disk, layout, &folder)
}

/// The whole file of an attachment of this clear length, as it is on the disk.
pub fn get<D: Disk>(disk: &mut D, layout: &Layout, stored: &Stored) -> Result<Vec<u8>> {
    let file = disk.open_to_read(&path(layout, &stored.id))?;
    let len = file_len(stored.len);
    if stored.len > MAX_LEN || disk.len(&file)? != len {
        return Err(ErrorKind::Damaged.into());
    }
    let len = usize::try_from(len).map_err(|_| ErrorKind::TooLarge)?;
    let mut bytes = vec![0; len];
    let read = disk.read_at(&file, 0, &mut bytes)?;
    (read == len)
        .then_some(bytes)
        .ok_or(ErrorKind::Damaged.into())
}

/// `att/trash/`. Its files are named by when they came there.
fn trash(layout: &Layout) -> PathBuf {
    layout.attachments.join("trash")
}

/// The name under which what was at `path` is kept, the first being number 0.
pub(crate) fn aside(path: &Path, number: u32) -> PathBuf {
    match number {
        0 => path.with_extension("bad"),
        n => path.with_extension(format!("bad{n}")),
    }
}

/// Whether `file` is a name that [`aside`] gives for `path`.
fn is_aside(file: &Path, path: &Path) -> bool {
    let number = file
        .extension()
        .and_then(|e| e.to_str()?.strip_prefix("bad"));
    let number = number.and_then(|n| match n {
        "" => Some(0),
        n => n.parse().ok(),
    });
    number.is_some_and(|number| aside(path, number) == file)
}

/// The files holding an attachment: in its place, kept next to it under another name, and
/// in the trash.
pub(crate) fn copies<D: Disk>(disk: &mut D, layout: &Layout, id: &Id) -> Result<Vec<PathBuf>> {
    let place = path(layout, id);
    let name = place.file_name().unwrap_or_default().to_string_lossy();
    let mut out: Vec<PathBuf> = disk
        .list(place.parent().unwrap_or(&layout.attachments))?
        .into_iter()
        .filter(|p| *p == place || is_aside(p, &place))
        .collect();
    out.extend(disk.list(&trash(layout))?.into_iter().filter(|p| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with(&*name))
    }));
    Ok(out)
}

/// Moves every attachment that is not in `keep` to the trash and returns how
/// many. `keep` must hold what any version refers to, also in the history, and whatever
/// was added and is not referred to yet.
pub fn discard<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    keep: &BTreeSet<Id>,
    now_ms: u64,
) -> Result<usize> {
    let others = others(disk, layout, keep)?;
    let trash = trash(layout);
    if !others.is_empty() {
        disk.create_dir(&trash)?;
    }
    for from in &others {
        let name = from.file_name().unwrap_or_default().to_string_lossy();
        disk.rename(from, &trash.join(format!("{now_ms:016x}-{name}")))?;
    }
    Ok(others.len())
}

/// The files of the attachments that are not in `keep`.
pub fn others<D: Disk>(disk: &mut D, layout: &Layout, keep: &BTreeSet<Id>) -> Result<Vec<PathBuf>> {
    let keep: BTreeSet<PathBuf> = keep.iter().map(|id| path(layout, id)).collect();
    let mut others = Vec::new();
    for folder in 0..=u8::MAX {
        let mut files = disk.list(&layout.attachments.join(format!("{folder:02x}")))?;
        files.retain(|file| !keep.contains(file) && file.extension().is_some_and(|e| e == "fna"));
        others.append(&mut files);
    }
    Ok(others)
}

/// Deletes what has been in the trash since before `until_ms`.
pub fn empty_trash<D: Disk>(disk: &mut D, layout: &Layout, until_ms: u64) -> Result<()> {
    for path in disk.list(&trash(layout))? {
        let since = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.get(..16))
            .and_then(|t| u64::from_str_radix(t, 16).ok());
        if since.is_some_and(|t| t < until_ms) {
            disk.remove(&path)?;
        }
    }
    Ok(())
}
