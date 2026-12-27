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
/// How many line breaks it may have, which a note has room for.
pub const MAX_LINES: usize = 10_000;
/// How many there may be before the vault has to be unlocked.
pub const MOST: usize = 500;
/// How many files one reading opens or clears away at most, whatever is in the folder.
pub const MOST_TRIED: usize = 10 * MOST;
/// The length of the longest file that one is kept in.
pub const MAX_FILE: usize = SEAL + HEAD + MAX_TEXT;
/// The version and the time before the text.
const HEAD: usize = 9;
const VERSION: u8 = 1;
const ENDING: &str = "fni";
/// Of one that is being written.
const UNFINISHED: &str = "tmp";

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

/// What [`read`] found.
#[derive(Default)]
pub struct Read {
    /// What can be taken into the vault.
    pub jots: Vec<Jot>,
    /// How many could not be opened and were put aside.
    pub aside: usize,
    /// How many stay as they are: they could neither be read nor put aside, or there was
    /// no room or time left to look at them.
    pub stuck: usize,
}

fn folder(root: &Path) -> PathBuf {
    root.join("inbox")
}

fn place(folder: &Path, id: &Id) -> PathBuf {
    folder.join(file_name(id)).with_extension(ENDING)
}

fn is_one(path: &Path) -> bool {
    path.extension().is_some_and(|end| end == ENDING)
}

fn too_many_lines(text: &str) -> bool {
    let breaks = text.bytes().filter(|byte| matches!(byte, b'\n' | b'\r'));
    breaks.count() > MAX_LINES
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
        let kept = disk.list(&self.folder)?;
        let kept = kept.iter().filter(|path| is_one(path)).count();
        if text.len() > MAX_TEXT || too_many_lines(text) || kept >= MOST {
            return Err(ErrorKind::TooLarge.into());
        }
        let mut plain = Zeroizing::new(Vec::with_capacity(HEAD + text.len()));
        plain.push(VERSION);
        plain.extend_from_slice(&now_ms.to_le_bytes());
        plain.extend_from_slice(text.as_bytes());
        disk.create_dir(&self.folder)?;
        let mut again = true;
        loop {
            // Sealed anew each time, so the second try has other names.
            let sealed = seal(&self.key, &plain, rng)?;
            let id = id_of(&sealed);
            let path = place(&self.folder, &id);
            let unfinished = path.with_extension(UNFINISHED);
            let Err(error) = self.write(disk, &unfinished, &path, &sealed) else {
                return Ok(id);
            };
            // The user is told that it was not kept, so it must not turn up later.
            let _ = disk.remove(&unfinished);
            let _ = disk.remove(&path);
            // Another program that reads the folder clears away what is not finished.
            if error.kind != ErrorKind::NotFound || !std::mem::take(&mut again) {
                return Err(error);
            }
        }
    }

    /// Writes under another name first, so that there is never half a file to be read.
    fn write<D: Disk>(
        &self,
        disk: &mut D,
        unfinished: &Path,
        path: &Path,
        sealed: &[u8],
    ) -> Result<()> {
        let file = disk.create_new(unfinished)?;
        let written = disk
            .write_at(&file, 0, sealed)
            .and_then(|()| disk.sync_file(&file));
        drop(file);
        written?;
        disk.rename(unfinished, path)?;
        disk.sync_dir(&self.folder)?;
        disk.sync_dir(self.folder.parent().unwrap_or(&self.folder))
    }
}

/// What was jotted down, at most [`MOST`] that can be read. What cannot be opened is put
/// aside, and no file keeps the others from being read, up to [`MOST_TRIED`] of them. The
/// file of one that `known` says is in the vault already is removed, and takes no place if
/// that does not work.
pub fn read<D: Disk>(
    disk: &mut D,
    layout: &Layout,
    unlocked: &Unlocked,
    known: impl Fn(&Id) -> bool,
) -> Result<Read> {
    let folder = folder(&layout.root);
    let secret = unlocked.header.inbox_secret(&unlocked.key)?;
    let mut read = Read::default();
    let mut tried = 0;
    for path in disk.list(&folder)? {
        let unfinished = path.extension().is_some_and(|end| end == UNFINISHED);
        if !unfinished && !is_one(&path) {
            continue;
        }
        if tried >= MOST_TRIED || (!unfinished && read.jots.len() >= MOST) {
            // What was never finished is nothing to tell of.
            read.stuck += usize::from(!unfinished);
            continue;
        }
        tried += 1;
        if unfinished {
            // Nobody was told that it was kept.
            let _ = disk.remove(&path);
            continue;
        }
        // One that another program has open is there the next time.
        let Ok(sealed) = bytes(disk, &path) else {
            read.stuck += 1;
            continue;
        };
        match sealed.and_then(|sealed| opened(&secret, &sealed, &path)) {
            Some(jot) if known(&jot.id) => {
                let _ = disk.remove(&path);
            }
            Some(jot) => read.jots.push(jot),
            None => match put_aside(disk, &folder, &path) {
                Ok(()) => read.aside += 1,
                Err(_) => read.stuck += 1,
            },
        }
    }
    read.jots.sort_by_key(|jot| (jot.time_ms, jot.id));
    Ok(read)
}

/// All of a file, or none if it is longer than any that was written here.
fn bytes<D: Disk>(disk: &mut D, path: &Path) -> Result<Option<Vec<u8>>> {
    let file = disk.open_to_read(path)?;
    let len = usize::try_from(disk.len(&file)?).unwrap_or(usize::MAX);
    if len > MAX_FILE {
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
    let text = std::str::from_utf8(text).ok()?;
    if too_many_lines(text) {
        return None;
    }
    Some(Jot {
        id,
        time_ms: u64::from_le_bytes(*time),
        text: Zeroizing::new(text.into()),
    })
}

fn put_aside<D: Disk>(disk: &mut D, folder: &Path, path: &Path) -> Result<()> {
    let bad = folder.join("bad");
    disk.create_dir(&bad)?;
    let name = path.file_name().unwrap_or_default();
    let mut first = None;
    // What was put aside before stays as long as there is another name.
    for number in 0..=9 {
        let mut other = name.to_os_string();
        if number > 0 {
            other.push(format!(".{number}"));
        }
        let to = bad.join(other);
        if !matches!(disk.open_to_read(&to), Err(error) if error.kind == ErrorKind::NotFound) {
            continue;
        }
        match disk.rename(path, &to) {
            Ok(()) => return Ok(()),
            Err(error) => {
                first.get_or_insert(error);
            }
        }
    }
    match first {
        Some(error) => Err(error),
        // Every name is taken.
        None => disk.rename(path, &bad.join(name)),
    }
}

/// Removes what was taken into the vault, if it is there.
pub fn remove<D: Disk>(disk: &mut D, layout: &Layout, id: &Id) -> Result<()> {
    match disk.remove(&place(&folder(&layout.root), id)) {
        Err(error) if error.kind != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
