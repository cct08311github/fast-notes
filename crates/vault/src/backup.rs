//! Daily backups: a pool of files named by their hash and one authenticated
//! list for each backup; and getting a vault back from one (§9, §15.8).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::attachment::{self, Check, Found, OtherKey};
use crate::checkpoint::Listed;
use crate::compact::read_listed_at;
use crate::disk::{Disk, MemDisk};
use crate::error::disk_failed;
use crate::header::{self, Header, HeaderPaths, Kind, Unlocked, HEADER_LEN};
use crate::keys::{sub_key, MasterKey, Purpose};
use crate::mark::MARK_LEN;
use crate::open::{open, open_for_backup, save_mark, Layout};
use crate::recovery::RecoveryKey;
use crate::segment::{file_name, Chain};
use crate::{Error, ErrorKind, Id, Result, FORMAT_VERSION};

const MAGIC: &[u8; 4] = b"FNBK";
const FILE: usize = 57;
const MAC: usize = 32;
/// The largest list that can be written or read, including the tag.
const MAX_LIST: u64 = 256 << 20;
/// Backups are kept for this many days that have one.
pub const DAYS: usize = 30;

type Hash = [u8; 32];

/// What a file of a vault is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileKind {
    Live,
    History,
    Attachment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    kind: FileKind,
    id: Id,
    len: u64,
    hash: Hash,
}

impl Entry {
    fn place(&self, layout: &Layout) -> PathBuf {
        match self.kind {
            FileKind::Live => layout.live.join(file_name(&self.id)),
            FileKind::History => layout.hist.join(file_name(&self.id)),
            FileKind::Attachment => attachment::path(layout, &self.id),
        }
    }
}

struct VaultPart {
    header: [u8; HEADER_LEN],
    transaction: u64,
    chain: Chain,
    objects: u32,
    files: Vec<Entry>,
}

/// One backup, as its list says. Nothing in it is to be believed until
/// [`Backup::verify`] has passed.
pub struct Backup {
    /// When it was made, UTC milliseconds.
    pub time_ms: u64,
    /// The local day, as 20261225.
    pub day: u32,
    vault: Id,
    parts: Vec<VaultPart>,
    body: Vec<u8>,
    mac: [u8; MAC],
}

impl std::fmt::Debug for Backup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Backup({})", self.day)
    }
}

/// A vault to be backed up.
#[derive(Debug)]
pub struct Source<'a> {
    /// Where it is.
    pub layout: &'a Layout,
    /// Its header and key.
    pub unlocked: &'a Unlocked,
    /// What its records and others say of its attachments.
    pub attachments: &'a Attachments,
}

/// What is known of the attachments of a vault besides what their files say.
#[derive(Debug, Default)]
pub struct Attachments {
    /// Those that current records refer to and that therefore have to be there.
    pub needed: BTreeSet<Id>,
    /// The keys of those that are not encrypted with the key of the vault.
    pub keys: BTreeMap<Id, OtherKey>,
}

impl Attachments {
    /// Nothing is known.
    pub const NONE: &'static Attachments = &Attachments {
        needed: BTreeSet::new(),
        keys: BTreeMap::new(),
    };
}

/// What a backup did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Done {
    /// Files copied; the others were there already.
    pub copied: usize,
    /// Files in the pool found damaged and written anew. The day does not
    /// count as backed up without a word to the user.
    pub repaired: usize,
    /// Files that are damaged or cannot be read: attachments that were copied as they
    /// are though damaged, or are needed and not found, and attachments and files of
    /// older versions that could not be read and are left out. Nothing is cleared then.
    pub damaged: usize,
    /// Attachments that were copied without being checked, as their key is not known
    /// here.
    pub unchecked: usize,
    /// Not all that should be in it was given, so nothing was cleared.
    pub incomplete: bool,
    /// A vault has a problem and was copied as it is.
    pub raw: bool,
    /// Old backups were cleared as due. If not, all were left.
    pub cleared: bool,
    /// The place cannot lock files, so nothing was cleared.
    pub no_lock: bool,
}

/// What [`Tries`] opens lists with.
#[derive(Clone, Copy)]
pub enum Opener<'a> {
    /// A master password, and the bytes of memory of this computer.
    Password(&'a str, u64),
    /// A recovery key.
    Recovery(&'a RecoveryKey),
}

/// Tries one secret on many lists. Lists with the same header of the personal vault
/// need only one derivation.
pub struct Tries<'a> {
    with: Opener<'a>,
    /// Each header that was tried, with what it opened to.
    seen: Vec<([u8; HEADER_LEN], Option<Unlocked>)>,
    derived: usize,
    left: usize,
}

impl<'a> Tries<'a> {
    /// Nothing tried yet.
    pub fn new(with: Opener<'a>) -> Self {
        Tries {
            with,
            seen: Vec::new(),
            derived: 0,
            left: 0,
        }
    }

    /// How many headers the secret was derived for.
    pub fn derived(&self) -> usize {
        self.derived
    }

    /// Whether a header was left untried as there had been enough derivations.
    pub fn limited(&self) -> bool {
        self.left > 0
    }

    /// How often that was so.
    pub fn left(&self) -> usize {
        self.left
    }

    /// As [`Backup::unlock`]. No derivation is made once there have been `most`.
    pub fn unlock(&mut self, backup: &Backup, most: usize) -> Result<Unlocked> {
        let header = backup
            .parts
            .first()
            .ok_or(Error::new(ErrorKind::NotFound))?
            .header;
        if let Some((_, known)) = self.seen.iter().find(|(tried, _)| *tried == header) {
            let known = known.as_ref().ok_or(ErrorKind::WrongSecretOrDamaged)?;
            return backup.unlock_as(known);
        }
        if self.derived >= most {
            self.left += 1;
            return Err(ErrorKind::WrongSecretOrDamaged.into());
        }
        self.derived += 1;
        let (mut disk, paths) = backup.header(0)?;
        let opened = match self.with {
            Opener::Password(password, memory) => {
                header::open_with_password(&mut disk, &paths, password, memory)
            }
            Opener::Recovery(key) => header::open_with_recovery(&mut disk, &paths, key),
        };
        match opened {
            Ok(unlocked) => {
                let checked = backup.verify(&unlocked).map(|()| unlocked.again());
                self.seen.push((header, Some(unlocked)));
                checked
            }
            Err(error) => {
                // Others, such as a lack of memory, may pass.
                if matches!(
                    error.kind,
                    ErrorKind::WrongSecretOrDamaged
                        | ErrorKind::ParamsOutOfRange
                        | ErrorKind::Damaged
                        | ErrorKind::NewerVersion
                ) {
                    self.seen.push((header, None));
                }
                Err(error)
            }
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn mac(unlocked: &Unlocked, body: &[u8]) -> Result<Hmac<Sha256>> {
    let vault = unlocked.header.vault();
    let key = sub_key(&unlocked.key, &vault, Purpose::Backup, &vault)?;
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(&*key).map_err(|_| Error::new(ErrorKind::Damaged))?;
    mac.update(body);
    Ok(mac)
}

/// The folder of one personal vault's backups.
pub fn folder(place: &Path, vault: &Id) -> PathBuf {
    place.join(hex(vault))
}

fn pool_folder(folder: &Path, hash: &Hash) -> PathBuf {
    folder.join("pool").join(hex(&hash[..1]))
}

fn pool_file(folder: &Path, hash: &Hash) -> PathBuf {
    pool_folder(folder, hash).join(format!("{}.fnb", hex(hash)))
}

/// Reads `len` bytes of a file, handing on each piece, and returns the hash.
fn pass<D: Disk>(
    disk: &mut D,
    file: &D::File,
    len: u64,
    mut each: impl FnMut(&mut D, u64, &[u8]) -> Result<()>,
) -> Result<Hash> {
    let mut hasher = blake3::Hasher::new();
    let mut chunk = vec![0u8; 1 << 20];
    let mut at = 0u64;
    while at < len {
        let want = (len - at).min(chunk.len() as u64) as usize;
        let piece = chunk.get_mut(..want).unwrap_or_default();
        if disk.read_at(file, at, piece)? != want {
            return Err(Error::at(ErrorKind::Damaged, at));
        }
        hasher.update(piece);
        each(disk, at, piece)?;
        at += want as u64;
    }
    Ok(hasher.finalize().into())
}

/// Whether a pool file is what its name says.
fn holds<D: Disk>(disk: &mut D, path: &Path, len: u64, hash: &Hash) -> Result<Option<bool>> {
    let file = match disk.open_to_read(path) {
        Ok(file) => file,
        Err(e) if e.kind == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if disk.len(&file)? != len {
        return Ok(Some(false));
    }
    Ok(Some(pass(disk, &file, len, |_, _, _| Ok(()))? == *hash))
}

/// Never remove another writer's temporary file, even if it looks abandoned.
fn reserve_file<D: Disk>(
    disk: &mut D,
    name: impl Fn(u32) -> PathBuf,
) -> Result<(PathBuf, D::File)> {
    let mut number = 0u32;
    loop {
        let path = name(number);
        match disk.create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind == ErrorKind::Exists => {}
            Err(e) => return Err(e),
        }
        number = number.checked_add(1).ok_or(ErrorKind::Overflow)?;
    }
}

/// Without a lock another writer can repair the pool at any time. Moving
/// the old name away could then take a good file out of a completed backup.
fn preserve_unlocked<D: Disk>(disk: &mut D, path: &Path) -> Result<()> {
    let old = disk.open_to_read(path)?;
    let len = disk.len(&old)?;
    let (aside, out) = reserve_file(disk, |n| attachment::aside(path, n))?;
    let hash = pass(disk, &old, len, |disk, at, piece| {
        disk.write_at(&out, at, piece)
    })?;
    disk.sync_file(&out)?;
    drop(out);
    if holds(disk, &aside, len, &hash)? != Some(true) {
        return Err(disk_failed("ReadBack"));
    }
    sync_parent(disk, &aside)
}

/// Writes the reserved `.new` file, checks it, and renames it.
fn place_new<D: Disk>(
    disk: &mut D,
    path: &Path,
    (new, file): (PathBuf, D::File),
    len: u64,
    hash: &Hash,
    write: impl FnOnce(&mut D, &D::File) -> Result<()>,
) -> Result<()> {
    write(disk, &file)?;
    disk.sync_file(&file)?;
    drop(file);
    if holds(disk, &new, len, hash)? != Some(true) {
        return Err(disk_failed("ReadBack"));
    }
    disk.rename(&new, path)?;
    disk.sync_dir(path.parent().unwrap_or(Path::new(".")))
}

/// Why a vault or a file of it was not copied.
enum Fail {
    /// It could not be read where it is.
    Source(Error),
    /// Anything else, such as the backup folder not being writable.
    Other(Error),
}

impl Fail {
    fn error(self) -> Error {
        match self {
            Fail::Source(e) | Fail::Other(e) => e,
        }
    }

    /// Whether only the thing being read is lost, and the rest can go on.
    fn unreadable(&self) -> bool {
        matches!(self, Fail::Source(e) if e.kind != ErrorKind::Cancelled)
    }
}

/// Brings one file into the pool, or checks the one that is there.
fn store<D: Disk>(
    disk: &mut D,
    folder: &Path,
    from: &Path,
    len: u64,
    mut check: Option<&mut Check<'_>>,
    done: &mut Done,
) -> std::result::Result<Hash, Fail> {
    let file = disk.open_to_read(from).map_err(Fail::Source)?;
    let hash = pass(disk, &file, len, |_, _, piece| {
        if let Some(check) = &mut check {
            check.feed(piece);
        }
        Ok(())
    })
    .map_err(Fail::Source)?;
    let to = pool_file(folder, &hash);
    match holds(disk, &to, len, &hash).map_err(Fail::Other)? {
        Some(true) => return Ok(hash),
        Some(false) => {
            if done.no_lock {
                preserve_unlocked(disk, &to).map_err(Fail::Other)?;
            } else {
                let aside = unused(disk, &to).map_err(Fail::Other)?;
                disk.rename(&to, &aside).map_err(Fail::Other)?;
                sync_parent(disk, &to).map_err(Fail::Other)?;
            }
            done.repaired += 1;
        }
        None => {}
    }
    let dir = pool_folder(folder, &hash);
    disk.create_dir(&dir).map_err(Fail::Other)?;
    sync_parent(disk, &dir).map_err(Fail::Other)?;
    sync_parent(disk, &folder.join("pool")).map_err(Fail::Other)?;
    let out = reserve_file(disk, |n| match n {
        0 => to.with_extension("new"),
        n => to.with_extension(format!("{n}.new")),
    })
    .map_err(Fail::Other)?;
    // Which side failed, the reading or the writing.
    let mut source = false;
    place_new(disk, &to, out, len, &hash, |disk, out| {
        let mut writing = false;
        let copied = pass(disk, &file, len, |disk, at, piece| {
            disk.write_at(out, at, piece)
                .inspect_err(|_| writing = true)
        });
        source = copied.is_err() && !writing;
        copied.map(|_| ())
    })
    .map_err(|e| match source {
        true => Fail::Source(e),
        false => Fail::Other(e),
    })?;
    done.copied += 1;
    Ok(hash)
}

/// Makes the name of `path` durable in the folder that holds it.
fn sync_parent<D: Disk>(disk: &mut D, path: &Path) -> Result<()> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    disk.sync_dir(parent.unwrap_or(Path::new(".")))
}

/// The id in a name like `<32 hex digits>.<extension>`.
fn named(path: &Path, extension: &str) -> Option<Id> {
    let name = path.file_name()?.to_str()?;
    let digits = name.strip_suffix(extension)?.strip_suffix('.')?;
    let mut id = Id::default();
    if digits.len() != 32 || !digits.is_ascii() {
        return None;
    }
    for (i, byte) in id.iter_mut().enumerate() {
        *byte = u8::from_str_radix(digits.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    // Only the spelling this program uses.
    (hex(&id) == digits).then_some(id)
}

/// Copies one vault and says whether all was well with it.
fn part<D: Disk>(
    disk: &mut D,
    folder: &Path,
    source: &Source<'_>,
    now_ms: u64,
    done: &mut Done,
) -> std::result::Result<(VaultPart, bool), Fail> {
    let layout = source.layout;
    let opened = match open_for_backup(disk, layout, source.unlocked) {
        Ok(opened) => Some(opened),
        Err(e) if matches!(e.kind, ErrorKind::Unusable | ErrorKind::NewerVersion) => None,
        Err(e) => return Err(Fail::Source(e)),
    };
    let mut files: Vec<(FileKind, Id, PathBuf, u64)> = Vec::new();
    // What is committed can be told apart from what is being written.
    let writable = opened.as_ref().filter(|o| o.findings.read_only.is_empty());
    let sound = writable.filter(|o| !o.findings.history_incomplete);
    let calm =
        sound.is_some_and(|o| o.clock_agrees(now_ms) && !o.needs_confirmation(source.unlocked));
    done.raw |= sound.is_none();
    let mut as_they_are = Vec::new();
    if let Some(o) = writable {
        for (path, len) in &o.tidy.adopted {
            let damaged = || Fail::Source(ErrorKind::Damaged.into());
            let id = named(path, "fns").ok_or_else(damaged)?;
            files.push((FileKind::Live, id, path.clone(), *len));
        }
    } else {
        as_they_are.push((FileKind::Live, layout.live.clone()));
    }
    if let Some(o) = sound {
        for listed in &o.checkpoint.history {
            let path = layout.hist.join(file_name(&listed.segment));
            files.push((FileKind::History, listed.segment, path, listed.len));
        }
    } else {
        as_they_are.push((FileKind::History, layout.hist.clone()));
    }
    for prefix in 0..=u8::MAX {
        let dir = layout.attachments.join(format!("{prefix:02x}"));
        as_they_are.push((FileKind::Attachment, dir));
    }
    let mut accounted = BTreeSet::new();
    for (kind, dir) in as_they_are {
        let extension = match kind {
            FileKind::Attachment => "fna",
            _ => "fns",
        };
        let listed = match disk.list(&dir) {
            Ok(listed) => listed,
            Err(e) => {
                skip(kind, Fail::Source(e), done)?;
                // What is needed from there is counted with it.
                if kind == FileKind::Attachment {
                    let needed = source.attachments.needed.iter();
                    let there = needed.filter(|id| attachment::path(layout, id).starts_with(&dir));
                    accounted.extend(there.copied());
                }
                continue;
            }
        };
        for path in listed {
            let Some(id) = named(&path, extension) else {
                continue;
            };
            if kind == FileKind::Attachment && path != attachment::path(layout, &id) {
                // Restore uses the id to choose one destination. A second
                // copy filed elsewhere must not make the list unrestorable.
                done.damaged += 1;
                accounted.insert(id);
                continue;
            }
            match disk.open_to_read(&path).and_then(|file| disk.len(&file)) {
                Ok(len) => files.push((kind, id, path, len)),
                Err(e) => {
                    skip(kind, Fail::Source(e), done)?;
                    if kind == FileKind::Attachment {
                        accounted.insert(id);
                    }
                }
            }
        }
    }
    let mut entries = Vec::with_capacity(files.len());
    let known = source.attachments;
    // The caller knows which attachments are needed even when history is missing.
    // Do not count an unreadable attachment or folder twice.
    let there = files.iter().filter(|file| file.0 == FileKind::Attachment);
    accounted.extend(there.map(|file| file.1));
    done.damaged += known.needed.difference(&accounted).count();
    // What the Checkpoint says of the files of older versions.
    let history: BTreeMap<Id, &Listed> = sound
        .iter()
        .flat_map(|o| &o.checkpoint.history)
        .map(|listed| (listed.segment, listed))
        .collect();
    for (kind, id, path, len) in files {
        // Attachments can still be checked independently of missing history.
        let mut check = (kind == FileKind::Attachment)
            .then(|| Check::new(source.unlocked, known.keys.get(&id), id, len));
        let hash = match store(disk, folder, &path, len, check.as_mut(), done) {
            Ok(hash) => hash,
            Err(fail) => {
                skip(kind, fail, done)?;
                continue;
            }
        };
        match check.map(|check| check.found()) {
            Some(Found::Damaged) => done.damaged += 1,
            Some(Found::Unknown) => done.unchecked += 1,
            Some(Found::Well) | None => {}
        }
        // Opening the vault does not read them. What is checked is the copy in the pool,
        // which may have been there before.
        if let Some(listed) = history.get(&id).filter(|_| kind == FileKind::History) {
            let copy = pool_file(folder, &hash);
            match read_listed_at(disk, &copy, source.unlocked, listed) {
                Ok(_) => {}
                Err(e) if matches!(e.kind, ErrorKind::Damaged | ErrorKind::NewerVersion) => {
                    done.damaged += 1;
                }
                Err(e) => return Err(Fail::Other(e)),
            }
        }
        entries.push(Entry {
            kind,
            id,
            len,
            hash,
        });
    }
    let header = source
        .unlocked
        .header
        .to_bytes()
        .try_into()
        .map_err(|_| Fail::Other(ErrorKind::Damaged.into()))?;
    let part = VaultPart {
        header,
        transaction: opened.as_ref().map_or(0, |o| o.position.transaction),
        chain: opened.as_ref().map_or([0; 32], |o| o.position.chain),
        objects: opened
            .as_ref()
            .map_or(0, |o| u32::try_from(o.objects.len()).unwrap_or(u32::MAX)),
        files: entries,
    };
    Ok((part, calm))
}

/// Leaves out a file that cannot be read, if the vault can come back without it.
fn skip(kind: FileKind, fail: Fail, done: &mut Done) -> std::result::Result<(), Fail> {
    if kind == FileKind::Live || !fail.unreadable() {
        return Err(fail);
    }
    done.damaged += 1;
    Ok(())
}

/// Size on disk (§15.8), checked before allocating or reserving a list.
fn list_len(file_counts: impl Iterator<Item = usize>) -> Result<usize> {
    let mut len = MAGIC.len() + 2 + 16 + 8 + 4 + 4 + MAC;
    for files in file_counts {
        len = len
            .saturating_add(HEADER_LEN + 8 + 32 + 4 + 4)
            .saturating_add(files.saturating_mul(FILE));
        if len > MAX_LIST as usize {
            return Err(ErrorKind::TooLarge.into());
        }
    }
    Ok(len)
}

/// Reserve the staging name before checking the final name, even on a share
/// without locks. The time also identifies the list when choosing a restore.
/// Never move it outside the same second (in particular, into another day).
fn reserve_list<D: Disk>(
    disk: &mut D,
    folder: &Path,
    day: u32,
    now_ms: u64,
) -> Result<(PathBuf, D::File, u64)> {
    let mut time = now_ms;
    while time / 1000 == now_ms / 1000 {
        let list = folder.join(format!("{day:08}-{time:016x}.fnl"));
        let new = list.with_extension("new");
        match disk.create_new(&new) {
            Ok(file) => match disk.open_to_read(&list) {
                Err(e) if e.kind == ErrorKind::NotFound => return Ok((list, file, time)),
                other => {
                    drop(file);
                    disk.remove(&new)?;
                    other?;
                }
            },
            Err(e) if e.kind == ErrorKind::Exists => {}
            Err(e) => return Err(e),
        }
        time = time.checked_add(1).ok_or(ErrorKind::Overflow)?;
    }
    Err(ErrorKind::Exists.into())
}

/// Makes a backup of the personal vault and the team vaults that belong to it.
/// Committing may go on meanwhile; compacting and changing the password not.
/// A team vault that cannot be read is left out, as with `incomplete`.
/// `day` is the local day as 20261225. `incomplete` says that a vault which belongs to
/// the backup is not among them; what is given is backed up, and nothing is cleared.
#[allow(clippy::too_many_arguments)]
pub fn back_up<D: Disk>(
    disk: &mut D,
    place: &Path,
    personal: &Source<'_>,
    teams: &[Source<'_>],
    day: u32,
    now_ms: u64,
    incomplete: bool,
) -> Result<Done> {
    let vault = personal.unlocked.header.vault();
    let folder = folder(place, &vault);
    disk.create_dir(&folder)?;
    // Only a folder without backups can be new.
    if lists(disk, &folder)?.is_empty() {
        sync_parent(disk, &folder)?;
    }
    // Another computer at it at the same time would have its files taken for leftovers.
    let lock = match disk.lock(&folder.join("backup.lock")) {
        Ok(lock) => Some(lock),
        Err(e) if matches!(e.kind, ErrorKind::Locked | ErrorKind::Cancelled) => return Err(e),
        // Some file servers cannot lock; then nothing is cleared.
        Err(_) => None,
    };
    let mut done = Done {
        no_lock: lock.is_none(),
        incomplete,
        ..Done::default()
    };
    let mut calm = true;
    // The personal vault holds the keys of the others, so it is read last and
    // written first.
    let mut parts = Vec::new();
    for source in teams {
        match part(disk, &folder, source, now_ms, &mut done) {
            Ok((part, well)) => {
                calm &= well;
                parts.push(part);
            }
            Err(fail) if fail.unreadable() => done.incomplete = true,
            Err(fail) => return Err(fail.error()),
        }
    }
    let (part, well) = part(disk, &folder, personal, now_ms, &mut done).map_err(Fail::error)?;
    calm &= well;
    parts.insert(0, part);
    let len = list_len(parts.iter().map(|part| part.files.len()))?;
    let (list, reserved, time) = reserve_list(disk, &folder, day, now_ms)?;
    let mut body = Vec::with_capacity(len);
    body.extend_from_slice(MAGIC);
    // An older application must reject the list before starting a restore.
    body.extend_from_slice(&personal.unlocked.header.version().to_le_bytes());
    body.extend_from_slice(&vault);
    body.extend_from_slice(&time.to_le_bytes());
    body.extend_from_slice(&day.to_le_bytes());
    let count = |n: usize| {
        u32::try_from(n)
            .map(u32::to_le_bytes)
            .map_err(|_| Error::new(ErrorKind::TooLarge))
    };
    body.extend_from_slice(&count(parts.len())?);
    for part in &parts {
        body.extend_from_slice(&part.header);
        body.extend_from_slice(&part.transaction.to_le_bytes());
        body.extend_from_slice(&part.chain);
        body.extend_from_slice(&part.objects.to_le_bytes());
        body.extend_from_slice(&count(part.files.len())?);
        for file in &part.files {
            body.push(match file.kind {
                FileKind::Live => 1,
                FileKind::History => 2,
                FileKind::Attachment => 3,
            });
            body.extend_from_slice(&file.id);
            body.extend_from_slice(&file.len.to_le_bytes());
            body.extend_from_slice(&file.hash);
        }
    }
    // A file that was in the pool may be of a try that stopped before its name was known
    // to last, so that is seen to before a list names it.
    let pool = folder.join("pool");
    let files = parts.iter().flat_map(|part| &part.files);
    let dirs: BTreeSet<PathBuf> = files.map(|f| pool_folder(&folder, &f.hash)).collect();
    for dir in &dirs {
        disk.sync_dir(dir)?;
    }
    if !dirs.is_empty() {
        disk.sync_dir(&pool)?;
        disk.sync_dir(&folder)?;
    }
    let tag = mac(personal.unlocked, &body)?.finalize().into_bytes();
    body.extend_from_slice(&tag);
    if body.len() != len {
        return Err(ErrorKind::Damaged.into());
    }
    let hash: Hash = blake3::hash(&body).into();
    place_new(
        disk,
        &list,
        (list.with_extension("new"), reserved),
        len as u64,
        &hash,
        |disk, out| disk.write_at(out, 0, &body),
    )?;
    let whole = done.repaired == 0 && done.damaged == 0 && !done.incomplete;
    if lock.is_some() && calm && whole {
        done.cleared = clear(disk, &folder, personal.unlocked, &list)?;
    }
    Ok(done)
}

/// Deletes lists that are past their time and pool files no list names; false,
/// with nothing deleted, if any list cannot be read and verified. `made`, the one just
/// written, stays whatever the clock said.
fn clear<D: Disk>(disk: &mut D, folder: &Path, unlocked: &Unlocked, made: &Path) -> Result<bool> {
    let mut last_of_day: BTreeMap<u32, (u64, PathBuf)> = BTreeMap::new();
    let mut all = Vec::new();
    for path in lists(disk, folder)? {
        let Ok(backup) = Backup::read(disk, &path) else {
            return Ok(false);
        };
        if backup.verify(unlocked).is_err() {
            return Ok(false);
        }
        let entry = last_of_day
            .entry(backup.day)
            .or_insert((backup.time_ms, path.clone()));
        if backup.time_ms >= entry.0 {
            *entry = (backup.time_ms, path.clone());
        }
        all.push((path, backup));
    }
    let made = made.to_path_buf();
    let mut kept: BTreeSet<&PathBuf> = last_of_day
        .values()
        .rev()
        .take(DAYS)
        .map(|(_, path)| path)
        .collect();
    kept.insert(&made);
    let mut named = BTreeSet::new();
    for (path, backup) in &all {
        if kept.contains(path) {
            named.extend(backup.parts.iter().flat_map(|p| &p.files).map(|f| f.hash));
        }
    }
    for (path, _) in &all {
        if !kept.contains(path) {
            disk.remove(path)?;
        }
    }
    // Lists that were never finished.
    for path in disk.list(folder)? {
        if path.extension().is_some_and(|e| e == "new") {
            disk.remove(&path)?;
        }
    }
    disk.sync_dir(folder)?;
    let named: BTreeSet<PathBuf> = named.iter().map(|h| pool_file(folder, h)).collect();
    for prefix in 0..=u8::MAX {
        for path in disk.list(&pool_folder(folder, &[prefix; 32]))? {
            // Damaged ones, renamed to `.bad`, stay for the user to decide.
            let ours = path.extension().is_some_and(|e| e == "fnb" || e == "new");
            if ours && !named.contains(&path) {
                disk.remove(&path)?;
            }
        }
    }
    Ok(true)
}

/// The lists in a backup folder, oldest day first.
pub fn lists<D: Disk>(disk: &mut D, folder: &Path) -> Result<Vec<PathBuf>> {
    let mut out = disk.list(folder)?;
    out.retain(|p| p.extension().is_some_and(|e| e == "fnl"));
    Ok(out)
}

fn take<const N: usize>(from: &mut &[u8]) -> Result<[u8; N]> {
    let (head, rest) = from
        .split_first_chunk::<N>()
        .ok_or(Error::new(ErrorKind::Damaged))?;
    *from = rest;
    Ok(*head)
}

/// A count of things of at least `size` bytes each, all still to be read.
fn count(from: &mut &[u8], size: usize) -> Result<usize> {
    let n = u32::from_le_bytes(take(from)?) as usize;
    if n > from.len() / size {
        return Err(ErrorKind::Damaged.into());
    }
    Ok(n)
}

impl Backup {
    /// Reads a list. Nothing is authenticated yet.
    pub fn read<D: Disk>(disk: &mut D, path: &Path) -> Result<Backup> {
        let damaged = || Error::new(ErrorKind::Damaged);
        let file = disk.open_to_read(path)?;
        let len = disk.len(&file)?;
        if len > MAX_LIST {
            return Err(ErrorKind::TooLarge.into());
        }
        let mut body = vec![0u8; len as usize];
        if disk.read_at(&file, 0, &mut body)? != body.len() {
            return Err(damaged());
        }
        let mac = *body.last_chunk::<MAC>().ok_or_else(damaged)?;
        body.truncate(body.len() - MAC);
        let mut rest = body.as_slice();
        if take::<4>(&mut rest)? != *MAGIC {
            return Err(damaged());
        }
        let version = u16::from_le_bytes(take(&mut rest)?);
        match version {
            FORMAT_VERSION | header::RESCUE_VERSION => {}
            v if v > FORMAT_VERSION => return Err(ErrorKind::NewerVersion.into()),
            _ => return Err(damaged()),
        }
        let vault = take(&mut rest)?;
        let time_ms = u64::from_le_bytes(take(&mut rest)?);
        let day = u32::from_le_bytes(take(&mut rest)?);
        let mut parts = Vec::new();
        for _ in 0..count(&mut rest, HEADER_LEN)? {
            let mut part = VaultPart {
                header: take(&mut rest)?,
                transaction: u64::from_le_bytes(take(&mut rest)?),
                chain: take(&mut rest)?,
                objects: u32::from_le_bytes(take(&mut rest)?),
                files: Vec::new(),
            };
            for _ in 0..count(&mut rest, FILE)? {
                part.files.push(Entry {
                    kind: match take::<1>(&mut rest)? {
                        [1] => FileKind::Live,
                        [2] => FileKind::History,
                        [3] => FileKind::Attachment,
                        _ => return Err(damaged()),
                    },
                    id: take(&mut rest)?,
                    len: u64::from_le_bytes(take(&mut rest)?),
                    hash: take(&mut rest)?,
                });
            }
            parts.push(part);
        }
        if !rest.is_empty() || parts.is_empty() {
            return Err(damaged());
        }
        if Header::parse(&parts[0].header)?.version() != version {
            return Err(damaged());
        }
        Ok(Backup {
            time_ms,
            day,
            vault,
            parts,
            body,
            mac,
        })
    }

    /// Whether the list was made with this personal vault's key.
    pub fn verify(&self, personal: &Unlocked) -> Result<()> {
        if personal.header.vault() != self.vault {
            return Err(ErrorKind::Damaged.into());
        }
        mac(personal, &self.body)?
            .verify_slice(&self.mac)
            .map_err(|_| ErrorKind::Damaged.into())
    }

    /// The vaults in it, the personal one first, each with its last
    /// transaction and number of objects.
    pub fn vaults(&self) -> Result<Vec<(Id, u64, u32)>> {
        self.parts
            .iter()
            .map(|p| {
                Header::parse(&p.header).map(|header| (header.vault(), p.transaction, p.objects))
            })
            .collect()
    }

    /// The header kept in the list, on a small disk of its own so that it is
    /// opened like any other.
    fn header(&self, index: usize) -> Result<(MemDisk, HeaderPaths)> {
        let part = self
            .parts
            .get(index)
            .ok_or(Error::new(ErrorKind::NotFound))?;
        let paths = HeaderPaths {
            first: "1".into(),
            second: "2".into(),
            outside: "3".into(),
        };
        let mut disk = MemDisk::default();
        disk.put(&paths.first, part.header.to_vec());
        Ok((disk, paths))
    }

    /// Opens the personal vault's header with the password it had then, and
    /// verifies the list.
    pub fn unlock(&self, password: &str, physical_memory: u64) -> Result<Unlocked> {
        let (mut disk, paths) = self.header(0)?;
        let unlocked = header::open_with_password(&mut disk, &paths, password, physical_memory)?;
        self.verify(&unlocked).map(|()| unlocked)
    }

    /// As [`Backup::unlock`], with the recovery key.
    pub fn unlock_with_recovery(&self, key: &RecoveryKey) -> Result<Unlocked> {
        let (mut disk, paths) = self.header(0)?;
        let unlocked = header::open_with_recovery(&mut disk, &paths, key)?;
        self.verify(&unlocked).map(|()| unlocked)
    }

    /// As [`Backup::unlock`], for the vault that is open now: the password it had then does
    /// not matter.
    pub fn unlock_as(&self, personal: &Unlocked) -> Result<Unlocked> {
        self.verify(personal)?;
        let (mut disk, paths) = self.header(0)?;
        header::open_known(&mut disk, &paths, Kind::Personal, &personal.key)
    }

    /// Opens a team vault's header with its key from the personal vault.
    pub fn unlock_team(&self, index: usize, key: MasterKey) -> Result<Unlocked> {
        let (mut disk, paths) = self.header(index)?;
        header::open_team(&mut disk, &paths, key)
    }

    /// Copies one of its vaults to an empty place, which may be on another
    /// disk or in memory, and checks that it opens as it was. Only then are the
    /// header and the mark written. The list must have been verified. After an
    /// error the place is empty again, as far as that is possible.
    ///
    /// A vault that could not be opened when it was backed up comes back as it
    /// was, every file checked, and still cannot be opened.
    #[allow(clippy::too_many_arguments)]
    pub fn restore<S: Disk, T: Disk>(
        &self,
        from: &mut S,
        folder: &Path,
        index: usize,
        unlocked: &Unlocked,
        to: &mut T,
        layout: &Layout,
        attachments: bool,
    ) -> Result<()> {
        let part = self
            .parts
            .get(index)
            .ok_or(Error::new(ErrorKind::NotFound))?;
        if Header::parse(&part.header)? != unlocked.header {
            return Err(ErrorKind::Damaged.into());
        }
        if !to.list(&layout.live)?.is_empty() || !to.list(&layout.root)?.is_empty() {
            return Err(ErrorKind::Exists.into());
        }
        // What is outside the vault may be there already, and is put back on failure.
        let (header, mark) = (&layout.header.outside, &layout.mark);
        // One that is longer could not be put back whole, so nothing is begun.
        let whole = |was: Option<Vec<u8>>, most| match was {
            Some(was) if was.len() > most => Err(Error::new(ErrorKind::Damaged)),
            was => Ok(was),
        };
        let before = [
            (
                header,
                whole(content(to, header, HEADER_LEN + 1)?, HEADER_LEN)?,
            ),
            (mark, whole(content(to, mark, MARK_LEN + 1)?, MARK_LEN)?),
        ];
        let outside = layout.mark.parent().unwrap_or(Path::new("."));
        for dir in [&*layout.root, &*layout.live, &*layout.hist, outside] {
            to.create_dir(dir)?;
        }
        let mut made = Vec::new();
        let restored = (|| {
            for file in &part.files {
                if file.kind == FileKind::Attachment && !attachments {
                    continue;
                }
                let path = file.place(layout);
                copy(from, folder, file, to, &path)?;
                made.push(path);
            }
            // The new names must last, the folders' own included.
            let own = [&*layout.root, &*layout.live, &*layout.hist, outside];
            let dirs = own
                .into_iter()
                .chain(made.iter().filter_map(|p| p.parent()));
            let parents: BTreeSet<&Path> = dirs.filter_map(Path::parent).collect();
            for parent in parents {
                if !parent.as_os_str().is_empty() {
                    to.sync_dir(parent)?;
                }
            }
            // Every vault that opens has at least its first transaction.
            let position = if part.transaction == 0 {
                None
            } else {
                let opened = open(to, layout, unlocked)?;
                let at = opened.position;
                if (at.transaction, at.chain) != (part.transaction, part.chain) {
                    return Err(ErrorKind::Damaged.into());
                }
                Some(at)
            };
            header::write_new(to, &layout.header, unlocked)?;
            match position {
                Some(position) => save_mark(to, layout, unlocked, &position),
                None => Ok(()),
            }
        })();
        if restored.is_err() {
            let header = &layout.header;
            made.extend([header.first.clone(), header.second.clone()]);
            for path in made {
                let _ = to.remove(&path);
            }
            for (path, was) in before {
                // The first failure is the one to tell of.
                let _ = put_back(to, path, was.as_deref());
            }
        }
        restored
    }

    /// Whether the list has this attachment, and if so whether the pool still holds it
    /// whole. One that cannot be read counts as not whole.
    pub fn attachment_held<S: Disk>(
        &self,
        from: &mut S,
        folder: &Path,
        index: usize,
        id: &Id,
    ) -> Result<Option<bool>> {
        let Some(file) = self.attachment(index, id) else {
            return Ok(None);
        };
        match holds(from, &pool_file(folder, &file.hash), file.len, &file.hash) {
            Err(e) if e.kind == ErrorKind::Cancelled => Err(e),
            held => Ok(Some(matches!(held, Ok(Some(true))))),
        }
    }

    fn attachment(&self, index: usize, id: &Id) -> Option<&Entry> {
        let files = &self.parts.get(index)?.files;
        files
            .iter()
            .find(|f| f.kind == FileKind::Attachment && f.id == *id)
    }

    /// Copies one attachment to where the vault in use expects it, for a note
    /// taken back from this backup. `unlocked` is that vault, which must be the personal
    /// one, and checks the files: a list also has what was damaged when it was made. A
    /// file there that opens is left as it is, and one that does not is kept under
    /// another name. It is [`ErrorKind::Damaged`] if the backed up one does not open.
    #[allow(clippy::too_many_arguments)]
    pub fn restore_attachment<S: Disk, T: Disk>(
        &self,
        from: &mut S,
        folder: &Path,
        index: usize,
        id: &Id,
        to: &mut T,
        layout: &Layout,
        unlocked: &Unlocked,
    ) -> Result<()> {
        let file = self
            .attachment(index, id)
            .ok_or(Error::new(ErrorKind::NotFound))?;
        let path = file.place(layout);
        // Being the listed one is not enough: that may be damaged.
        let there = match opens(to, &path, unlocked, file.id) {
            // It may be of a try that stopped before its name was known to last.
            Ok(Some(_)) => {
                sync_parent(to, &path)?;
                return sync_above(to, &path);
            }
            Ok(None) => true,
            Err(e) if e.kind == ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        // The same bytes are checked again as they are copied.
        if opens(from, &pool_file(folder, &file.hash), unlocked, file.id)? != Some(file.hash) {
            return Err(ErrorKind::Damaged.into());
        }
        if !there {
            return bring_back(from, folder, file, to, &path);
        }
        let aside = unused(to, &path)?;
        to.rename(&path, &aside)?;
        let brought =
            sync_parent(to, &path).and_then(|()| bring_back(from, folder, file, to, &path));
        if brought.is_err() {
            // The first failure is the one to tell of.
            let _ = to.rename(&aside, &path);
            let _ = sync_parent(to, &path);
        }
        brought
    }
}

/// The hash of an attachment file, if all of it opens with the key of the vault.
fn opens<D: Disk>(disk: &mut D, path: &Path, unlocked: &Unlocked, id: Id) -> Result<Option<Hash>> {
    let file = disk.open_to_read(path)?;
    let len = disk.len(&file)?;
    let mut check = Check::new(unlocked, None, id, len);
    let hash = pass(disk, &file, len, |_, _, piece| {
        check.feed(piece);
        Ok(())
    })?;
    Ok((check.found() == Found::Well).then_some(hash))
}

/// [`copy`] into a vault in use, whose folders for attachments may be new.
fn bring_back<S: Disk, T: Disk>(
    from: &mut S,
    folder: &Path,
    entry: &Entry,
    to: &mut T,
    path: &Path,
) -> Result<()> {
    copy(from, folder, entry, to, path)?;
    sync_above(to, path)
}

/// Makes the folder of an attachment last, and that of all attachments in the vault.
fn sync_above<D: Disk>(disk: &mut D, path: &Path) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    sync_parent(disk, dir)?;
    match dir.parent() {
        Some(above) => sync_parent(disk, above),
        None => Ok(()),
    }
}

/// A name next to `path` that no file has, to keep what is at `path`.
fn unused<D: Disk>(disk: &mut D, path: &Path) -> Result<PathBuf> {
    let mut number = 0u32;
    loop {
        let aside = attachment::aside(path, number);
        match disk.open_to_read(&aside) {
            Ok(_) => {}
            Err(e) if e.kind == ErrorKind::NotFound => return Ok(aside),
            Err(e) => return Err(e),
        }
        number = number.checked_add(1).ok_or(ErrorKind::Overflow)?;
    }
}

/// What is in a small file, up to `most` bytes, or none if it is not there.
fn content<D: Disk>(disk: &mut D, path: &Path, most: usize) -> Result<Option<Vec<u8>>> {
    let file = match disk.open_to_read(path) {
        Ok(file) => file,
        Err(e) if e.kind == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut bytes = vec![0; most];
    let read = disk.read_at(&file, 0, &mut bytes)?;
    bytes.truncate(read);
    Ok(Some(bytes))
}

/// Makes a file hold what it held before, or be gone again. A new file is renamed over
/// it, so that a failure on the way leaves it whole.
fn put_back<D: Disk>(disk: &mut D, path: &Path, was: Option<&[u8]>) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let gone = |done: Result<()>| match done {
        Err(e) if e.kind != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    let Some(bytes) = was else {
        gone(disk.remove(path))?;
        return disk.sync_dir(dir);
    };
    let new = path.with_extension("new");
    gone(disk.remove(&new))?;
    let file = disk.create_new(&new)?;
    disk.write_at(&file, 0, bytes)?;
    disk.sync_file(&file)?;
    drop(file);
    disk.rename(&new, path)?;
    disk.sync_dir(dir)
}

/// Copies a pool file to a new place, checking it on the way and once there.
fn copy<S: Disk, T: Disk>(
    from: &mut S,
    folder: &Path,
    entry: &Entry,
    to: &mut T,
    path: &Path,
) -> Result<()> {
    let source = from.open_to_read(&pool_file(folder, &entry.hash))?;
    let dir = path.parent().unwrap_or(Path::new("."));
    to.create_dir(dir)?;
    let file = to.create_new(path)?;
    let copied = (|| {
        let hash = pass(from, &source, entry.len, |_, at, piece| {
            to.write_at(&file, at, piece)
        })?;
        to.sync_file(&file)?;
        to.sync_dir(dir)?;
        if hash != entry.hash || holds(to, path, entry.len, &entry.hash)? != Some(true) {
            return Err(ErrorKind::Damaged.into());
        }
        Ok(())
    })();
    if copied.is_err() {
        drop(file);
        let _ = to.remove(path);
    }
    copied
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_must_fit_with_all_its_parts_and_tag() {
        // 38 bytes of common fields, a single vault, then the tag (§15.8).
        let fixed = 38 + HEADER_LEN + 48 + MAC;
        let files = (MAX_LIST as usize - fixed) / FILE;
        let size = |counts: &[usize]| list_len(counts.iter().copied());
        assert_eq!(size(&[files]), Ok(fixed + files * FILE));
        let too_large = Err(Error::new(ErrorKind::TooLarge));
        assert_eq!(size(&[files + 1]), too_large);
        assert_eq!(size(&[files, 0]), too_large);
        assert_eq!(size(&[usize::MAX]), too_large);
    }
}
