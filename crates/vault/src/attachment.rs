//! Attachments: one encrypted file each, in chunks that can be read singly,
//! written once and never changed (§7, §15.7).

use std::collections::BTreeSet;
use std::io::Read;
use std::path::PathBuf;

use chacha20poly1305::aead::stream::{NewStream, Nonce, StreamBE32, StreamPrimitive};
use chacha20poly1305::aead::{KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use zeroize::Zeroizing;

use crate::disk::Disk;
use crate::env::Rng;
use crate::header::Unlocked;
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

type Stream = StreamBE32<XChaCha20Poly1305>;

/// A stored attachment, as a record refers to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stored {
    /// Its id.
    pub id: Id,
    /// Its clear length.
    pub len: u64,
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
    let cipher = XChaCha20Poly1305::new((&*key).into());
    Ok(Stream::from_aead(
        cipher,
        Nonce::<_, Stream>::from_slice(prefix),
    ))
}

fn header(vault: &Id, id: &Id, prefix: &[u8; PREFIX]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.push(1);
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
            Err(_) => return Err(ErrorKind::Io.into()),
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
    let path = path(layout, &id);
    let folder = path.parent().unwrap_or(&layout.attachments).to_path_buf();
    disk.create_dir(&folder)?;
    let file = disk.create_new(&path)?;
    let written = write(disk, &file, unlocked, &id, source, rng).and_then(|len| {
        disk.sync_file(&file)?;
        disk.sync_dir(&folder)?;
        disk.sync_dir(&layout.attachments)?;
        Ok(Stored { id, len })
    });
    if written.is_err() {
        drop(file);
        let _ = disk.remove(&path);
    }
    written
}

fn write<D: Disk>(
    disk: &mut D,
    file: &D::File,
    unlocked: &Unlocked,
    id: &Id,
    source: &mut dyn Read,
    rng: &mut impl Rng,
) -> Result<u64> {
    let mut prefix = [0u8; PREFIX];
    rng.fill(&mut prefix)?;
    let aad = header(&unlocked.header.vault(), id, &prefix);
    let stream = stream(unlocked, id, &prefix)?;
    disk.write_at(file, 0, &aad)?;
    let mut now = Zeroizing::new(vec![0u8; CHUNK]);
    let mut next = Zeroizing::new(vec![0u8; CHUNK]);
    let (mut at, mut len) = (HEADER as u64, 0u64);
    let mut have = fill(source, &mut now)?;
    // The last chunk is marked, so one is read ahead.
    for position in 0u32.. {
        let following = if have == CHUNK {
            fill(source, &mut next)?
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
    Ok(len)
}

/// An attachment open for reading, chunk by chunk.
pub struct Attachment<F> {
    file: F,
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
        let damaged = || Error::new(ErrorKind::Damaged);
        let file = disk.open(&path(layout, &stored.id))?;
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
            aad,
            len: stored.len,
        })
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

/// `att/trash/`. Its files are named by when they came there.
fn trash(layout: &Layout) -> PathBuf {
    layout.attachments.join("trash")
}

/// The files holding an attachment, in its place and in the trash.
pub(crate) fn copies<D: Disk>(disk: &mut D, layout: &Layout, id: &Id) -> Result<Vec<PathBuf>> {
    let place = path(layout, id);
    let name = place.file_name().unwrap_or_default().to_string_lossy();
    let mut out: Vec<PathBuf> = disk
        .list(place.parent().unwrap_or(&layout.attachments))?
        .into_iter()
        .filter(|p| *p == place)
        .collect();
    out.extend(disk.list(&trash(layout))?.into_iter().filter(|p| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with(&*name))
    }));
    Ok(out)
}

/// Moves every attachment that is not in `keep` to the trash and returns how
/// many. `keep` must hold what a compaction of all history found and whatever
/// was added since and is not referred to yet.
pub fn discard<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    keep: &BTreeSet<Id>,
    now_ms: u64,
) -> Result<usize> {
    let keep: BTreeSet<PathBuf> = keep.iter().map(|id| path(layout, id)).collect();
    let mut moved = 0;
    for folder in 0..=u8::MAX {
        for from in disk.list(&layout.attachments.join(format!("{folder:02x}")))? {
            if keep.contains(&from) || from.extension().is_none_or(|e| e != "fna") {
                continue;
            }
            let trash = trash(layout);
            disk.create_dir(&trash)?;
            let name = from.file_name().unwrap_or_default().to_string_lossy();
            disk.rename(&from, &trash.join(format!("{now_ms:016x}-{name}")))?;
            moved += 1;
        }
    }
    Ok(moved)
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
