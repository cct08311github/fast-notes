//! What was jotted down while the vault was locked (§8): files that anyone can write with
//! the public key in the header, and only the unlocked vault can read.

use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use crate::disk::Disk;
use crate::env::Rng;
use crate::header::{self, Header, Unlocked};
use crate::open::Layout;
use crate::seal::{seal, unseal, SEAL};
use crate::segment::file_name;
use crate::{ErrorKind, Id, Result};

/// How many bytes of text one may have.
pub const MAX_TEXT: usize = 256 * 1024;
/// How many there may be before the vault has to be unlocked.
pub const MOST: usize = 500;
/// The version and the time before the text.
const HEAD: usize = 9;
const VERSION: u8 = 1;
const ENDING: &str = "fni";

/// Takes jottings of a locked vault. It has nothing secret.
#[derive(Clone, Debug)]
pub struct Inbox {
    folder: PathBuf,
    key: [u8; 32],
}

/// One of them, as read by the unlocked vault. It can come from anyone who can write to
/// the folder.
pub struct Jot {
    /// From the sealed bytes, so that the same file is never taken twice.
    pub id: Id,
    /// When it was written, as far as it tells, in UTC milliseconds.
    pub time_ms: u64,
    /// What was written.
    pub text: Zeroizing<String>,
}

fn folder(root: &Path) -> PathBuf {
    root.join("inbox")
}

fn place(folder: &Path, id: &Id) -> PathBuf {
    folder.join(file_name(id)).with_extension(ENDING)
}

fn id_of(sealed: &[u8]) -> Id {
    let mut id = Id::default();
    blake3::Hasher::new()
        .update(sealed)
        .finalize_xof()
        .fill(&mut id);
    id
}

impl Inbox {
    /// For the vault in this folder, whose header was opened; none if that has no key.
    pub fn of(root: &Path, header: &Header) -> Option<Inbox> {
        Some(Inbox {
            folder: folder(root),
            key: header.inbox_key()?,
        })
    }

    /// As [`Inbox::of`] before the vault was ever opened. Nothing vouches for the key then
    /// but that all copies of the header have the same.
    pub fn claimed<D: Disk>(disk: &mut D, root: &Path, anchors: &Path) -> Option<Inbox> {
        let layout = Layout::find(disk, root, anchors).ok()?;
        Some(Inbox {
            folder: folder(root),
            key: header::claimed_inbox_key(disk, &layout.header)?,
        })
    }

    /// Keeps a text until the vault is unlocked. It is on the disk when this returns.
    pub fn put<D: Disk>(
        &self,
        disk: &mut D,
        text: &str,
        now_ms: u64,
        rng: &mut impl Rng,
    ) -> Result<Id> {
        if text.len() > MAX_TEXT || disk.list(&self.folder)?.len() >= MOST {
            return Err(ErrorKind::TooLarge.into());
        }
        let mut plain = Zeroizing::new(Vec::with_capacity(HEAD + text.len()));
        plain.push(VERSION);
        plain.extend_from_slice(&now_ms.to_le_bytes());
        plain.extend_from_slice(text.as_bytes());
        let sealed = seal(&self.key, &plain, rng)?;
        let id = id_of(&sealed);
        disk.create_dir(&self.folder)?;
        let path = place(&self.folder, &id);
        let file = disk.create_new(&path)?;
        let written = disk
            .write_at(&file, 0, &sealed)
            .and_then(|()| disk.sync_file(&file))
            .and_then(|()| disk.sync_dir(&self.folder))
            .and_then(|()| disk.sync_dir(self.folder.parent().unwrap_or(&self.folder)));
        drop(file);
        if written.is_err() {
            // The user is told that it was not kept, so it must not turn up later.
            let _ = disk.remove(&path);
        }
        written.map(|()| id)
    }
}

/// What was jotted down, at most [`MOST`]. What cannot be opened is put aside.
pub fn read<D: Disk>(disk: &mut D, layout: &Layout, unlocked: &Unlocked) -> Result<Vec<Jot>> {
    let folder = folder(&layout.root);
    let secret = unlocked.header.inbox_secret(&unlocked.key)?;
    let mut jots = Vec::new();
    let files = disk.list(&folder)?.into_iter();
    let files = files.filter(|path| path.extension().is_some_and(|end| end == ENDING));
    for path in files.take(MOST) {
        // One that another program has open is there the next time.
        let Ok(sealed) = bytes(disk, &path) else {
            continue;
        };
        match sealed.and_then(|sealed| opened(&secret, &sealed, &path)) {
            Some(jot) => jots.push(jot),
            None => put_aside(disk, &folder, &path)?,
        }
    }
    jots.sort_by_key(|jot| (jot.time_ms, jot.id));
    Ok(jots)
}

/// All of a file, or none if it is longer than any that was written here.
fn bytes<D: Disk>(disk: &mut D, path: &Path) -> Result<Option<Vec<u8>>> {
    let file = disk.open(path)?;
    let len = usize::try_from(disk.len(&file)?).unwrap_or(usize::MAX);
    if len > SEAL + HEAD + MAX_TEXT {
        return Ok(None);
    }
    let mut bytes = vec![0; len];
    let read = disk.read_at(&file, 0, &mut bytes)?;
    Ok((read == len).then_some(bytes))
}

fn opened(secret: &[u8; 32], sealed: &[u8], path: &Path) -> Option<Jot> {
    let id = id_of(sealed);
    if path.file_name() != place(Path::new(""), &id).file_name() {
        return None;
    }
    let plain = unseal(secret, sealed).ok()?;
    let ([VERSION, time @ ..], text) = plain.split_first_chunk::<HEAD>()? else {
        return None;
    };
    Some(Jot {
        id,
        time_ms: u64::from_le_bytes(*time),
        text: Zeroizing::new(std::str::from_utf8(text).ok()?.into()),
    })
}

fn put_aside<D: Disk>(disk: &mut D, folder: &Path, path: &Path) -> Result<()> {
    let bad = folder.join("bad");
    disk.create_dir(&bad)?;
    disk.rename(path, &bad.join(path.file_name().unwrap_or_default()))
}

/// Removes what was taken into the vault, if it is there.
pub fn remove<D: Disk>(disk: &mut D, layout: &Layout, id: &Id) -> Result<()> {
    match disk.remove(&place(&folder(&layout.root), id)) {
        Err(error) if error.kind != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
