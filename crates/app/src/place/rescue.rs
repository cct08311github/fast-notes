//! Read a damaged personal vault without starting a normal writing session.
//! Only a directory reserved by this operation can receive a new vault.

use std::cell::Cell;
use std::fs::{self, File, Metadata};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fastnotes_core::id::Id;
use fastnotes_note::library::rescue::{separate_roots, Report, Rescue};
use fastnotes_note::library::Library;
use fastnotes_note::Personal;
use fastnotes_vault::disk::{Disk, Until};
use fastnotes_vault::env::{SystemClock, SystemRng};
use fastnotes_vault::header::Unlocked;
use fastnotes_vault::keys::Password;
use fastnotes_vault::open::{Layout, MarkCheck};
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::segment::rescue_file;
use fastnotes_vault::{Error, ErrorKind, Result};
use zeroize::Zeroizing;

use super::{aside, failed, move_notice, present, Place, Secret, RECORD, RESTORES, WHOLE};

const NAME: &str = "FastNotes-救援-未驗證";
const COMPLETE: &str = "rescue.ok";
const PENDING: &str = "rescue.pending";
pub(super) const MAX_ENTRIES: usize = 10_000;
const TIME_LIMIT: Duration = Duration::from_secs(300);

/// The separate vault and its new recovery key, to be shown only once.
pub struct Rescued {
    /// The only place to open after rescue.
    pub place: Place,
    /// Not the recovery key of the original.
    pub key: Zeroizing<String>,
    /// How much could be saved, not how much was lost.
    pub report: Report,
}

impl Rescued {
    /// Suitable for display, never for the log.
    pub fn words(&self) -> String {
        format!(
            "已另存到所選資料夾下的「{NAME}」。{}",
            self.report.summary()
        )
    }

    /// On a small screen leave room for the key. The full report is in the vault.
    pub fn brief(&self) -> String {
        format!(
            "「{NAME}」救出 {} 筆物件版本、{} 個附件。可能有缺損或舊版。不含未併入的速記與團隊資料。請保留原庫，詳見「救援說明」。",
            self.report.versions, self.report.files
        )
    }
}

pub(super) fn ordinary(path: &Path) -> Result<Metadata> {
    let meta = fs::symlink_metadata(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ErrorKind::NotFound.into(),
        _ => failed(e),
    })?;
    check_kind(meta)
}

pub(super) fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn check_kind(meta: Metadata) -> Result<Metadata> {
    if is_link(&meta) || (!meta.is_dir() && !meta.is_file()) {
        return Err(ErrorKind::Damaged.into());
    }
    Ok(meta)
}

fn local(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(ErrorKind::Damaged.into());
    }
    #[cfg(windows)]
    let check = |path: &Path| {
        if !crate::win::folder::local_vault(path) {
            return Err(ErrorKind::Damaged);
        }
        Ok(())
    };
    #[cfg(windows)]
    check(path)?;
    if !ordinary(path)?.is_dir() {
        return Err(ErrorKind::Damaged.into());
    }
    let folder = path.canonicalize().map_err(|e| failed(e))?;
    #[cfg(windows)]
    check(&folder)?;
    Ok(folder)
}

/// On Windows keep directory handles without delete sharing. A checked
/// folder cannot be renamed out from under a listing, open or write.
#[derive(Default)]
pub(super) struct Folders {
    #[cfg(windows)]
    held: Vec<File>,
}

impl Folders {
    pub(super) fn hold(&mut self, path: &Path) -> Result<()> {
        if !ordinary(path)?.is_dir() {
            return Err(ErrorKind::Damaged.into());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
                FILE_SHARE_WRITE,
            };
            let dir = fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
                .open(path)
                .map_err(|e| failed(e))?;
            if !check_kind(dir.metadata().map_err(|e| failed(e))?)?.is_dir() {
                return Err(ErrorKind::Damaged.into());
            }
            self.held.push(dir);
        }
        Ok(())
    }

    fn reserve(path: &Path) -> Result<()> {
        fs::create_dir(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => ErrorKind::Exists.into(),
            _ => failed(e),
        })
    }

    fn create(&mut self, path: &Path) -> Result<()> {
        Self::reserve(path)?;
        self.hold(path)
    }
}

/// No writable handle, including for vault.lock. Only known paths below
/// the source root are read, and links in any component are refused.
#[derive(Clone, Copy)]
struct Source<'a> {
    root: &'a Path,
    stop: &'a AtomicBool,
    deadline: &'a Cell<Option<Instant>>,
}

fn check_stop(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Err(ErrorKind::Cancelled.into());
    }
    Ok(())
}

impl Source<'_> {
    fn check(&self) -> Result<()> {
        check_stop(self.stop)?;
        if self.deadline.get().is_some_and(|end| Instant::now() >= end) {
            return Err(ErrorKind::TimedOut.into());
        }
        Ok(())
    }

    fn folders(&self, path: &Path) -> Result<Folders> {
        self.check()?;
        let rest = path
            .strip_prefix(self.root)
            .map_err(|_| ErrorKind::Damaged)?;
        let mut here = self.root.to_path_buf();
        let mut folders = Folders::default();
        folders.hold(&here)?;
        for part in rest.components() {
            let Component::Normal(name) = part else {
                return Err(ErrorKind::Damaged.into());
            };
            here.push(name);
            folders.hold(&here)?;
        }
        Ok(folders)
    }

    fn recheck_lock(&mut self, path: &Path, held: &Option<File>) -> Result<()> {
        self.check()?;
        if held.is_none() && self.hold(path)?.is_some() {
            return Err(ErrorKind::Locked.into());
        }
        Ok(())
    }

    fn hold(&mut self, path: &Path) -> Result<Option<File>> {
        let file = match self.open_to_read(path) {
            Ok(file) => file,
            Err(e) if e.kind == ErrorKind::NotFound => return Ok(None),
            // Never ignore or replace a lock whose state cannot be checked.
            Err(e) if e.kind == ErrorKind::Damaged => return Err(ErrorKind::Locked.into()),
            Err(e) => return Err(e),
        };
        match file.try_lock_shared() {
            Ok(()) => Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) => Err(ErrorKind::Locked.into()),
            Err(fs::TryLockError::Error(e)) => Err(failed(e)),
        }
    }
}

impl Disk for Source<'_> {
    type File = File;
    type Lock = ();

    fn open(&mut self, path: &Path) -> Result<File> {
        let _held = self.folders(path.parent().ok_or(ErrorKind::Damaged)?)?;
        if !ordinary(path)?.is_file() {
            return Err(ErrorKind::Damaged.into());
        }
        // Refuse a final component swapped for a link since inspection.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows::Win32::Storage::FileSystem::{
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            let file = fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
                .open(path)
                .map_err(|e| failed(e))?;
            if !check_kind(file.metadata().map_err(|e| failed(e))?)?.is_file() {
                return Err(ErrorKind::Damaged.into());
            }
            Ok(file)
        }
        #[cfg(not(windows))]
        RealDisk.open_to_read(path)
    }

    fn read_at(&mut self, file: &File, at: u64, out: &mut [u8]) -> Result<usize> {
        self.check()?;
        RealDisk.read_at(file, at, out)
    }

    fn len(&mut self, file: &File) -> Result<u64> {
        self.check()?;
        RealDisk.len(file)
    }

    fn list(&mut self, folder: &Path) -> Result<Vec<PathBuf>> {
        let _held = match self.folders(folder) {
            Ok(held) => held,
            Err(e) if e.kind == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut paths = Vec::new();
        for (i, entry) in fs::read_dir(folder).map_err(|e| failed(e))?.enumerate() {
            self.check()?;
            if i >= MAX_ENTRIES {
                return Err(ErrorKind::TooLarge.into());
            }
            let entry = entry.map_err(|e| failed(e))?;
            let path = entry.path();
            // Keep candidate names even for a directory or a junction.
            // open() rejects those entries, so the scan can count them.
            let candidate = rescue_file(&path, true);
            if candidate || entry.file_type().map_err(|e| failed(e))?.is_file() {
                paths.push(path);
            }
        }
        paths.sort();
        Ok(paths)
    }

    fn lock(&mut self, _: &Path) -> Result<()> {
        Err(ErrorKind::ReadOnly.into())
    }
    fn create_new(&mut self, _: &Path) -> Result<File> {
        Err(ErrorKind::ReadOnly.into())
    }
    fn write_at(&mut self, _: &File, _: u64, _: &[u8]) -> Result<()> {
        Err(ErrorKind::ReadOnly.into())
    }
    fn sync_file(&mut self, _: &File) -> Result<()> {
        Err(ErrorKind::ReadOnly.into())
    }
    fn sync_dir(&mut self, _: &Path) -> Result<()> {
        Err(ErrorKind::ReadOnly.into())
    }
    fn rename(&mut self, _: &Path, _: &Path) -> Result<()> {
        Err(ErrorKind::ReadOnly.into())
    }
    fn remove(&mut self, _: &Path) -> Result<()> {
        Err(ErrorKind::ReadOnly.into())
    }
    fn create_dir(&mut self, _: &Path) -> Result<()> {
        Err(ErrorKind::ReadOnly.into())
    }
}

impl Place {
    /// Whether this is a rescue opened explicitly, not the ordinary vault.
    pub fn is_rescue(&self) -> bool {
        self.rescued_id.is_some()
    }

    fn separate(&self, folder: &Path, reopening: bool) -> Result<PathBuf> {
        let folder = local(folder)?;
        if self.is_rescue() {
            return Err(ErrorKind::Exists.into());
        }
        let target = if reopening {
            folder.clone()
        } else {
            folder.join(NAME)
        };
        match local(&self.root) {
            Ok(root) if !separate_roots(&root, &target) => return Err(ErrorKind::Exists.into()),
            Ok(_) => {}
            Err(e) if reopening && e.kind == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(folder)
    }

    /// Read only the selected completed rescue. The marker is not a credential;
    /// the usual header checks still have to succeed for this exact vault id.
    pub fn rescued(&self, folder: &Path) -> Result<Place> {
        self.select_rescue(folder, &AtomicBool::new(false))
    }

    /// Like rescued, but a window can cancel while the disk is busy.
    pub fn select_rescue(&self, folder: &Path, stop: &AtomicBool) -> Result<Place> {
        check_stop(stop)?;
        let root = self.separate(folder, true)?;
        let mut place = Place::of(&root, self.memory);
        let mut disk = Source {
            root: &root,
            stop,
            deadline: &Cell::new(Some(Instant::now() + TIME_LIMIT)),
        };
        let file = disk.open_to_read(&root.join(COMPLETE))?;
        // On a disk where publishing takes two steps both names may
        // coexist. A pending attempt is never an openable rescue.
        if present(&root.join(PENDING)).map_err(|e| failed(e))? {
            return Err(ErrorKind::Damaged.into());
        }
        let mut id = [0; 16];
        if disk.len(&file)? != 16 || disk.read_at(&file, 0, &mut id)? != 16 {
            return Err(ErrorKind::Damaged.into());
        }
        let found = Layout::claims_id(&mut disk, &place.vault, &id);
        disk.check()?;
        if !found? {
            return Err(ErrorKind::Damaged.into());
        }
        place.rescued_id = Some(id);
        Ok(place)
    }

    /// A failed move of an older layout can leave its only vault in `restoring`
    /// and its outside header still at the root. Never finish the move, search
    /// through backups or choose between two possible sources.
    fn rescue_source(&self, disk: &mut Source<'_>, held: &mut Folders) -> Result<Place> {
        let exists = |path: &Path| present(path).map_err(|e| failed(e));
        if self.data == self.root || exists(&self.data)? {
            return Ok(self.clone());
        }
        let mut moving = self.next();
        held.hold(&moving.root)?;
        let (file, recorded) = match disk.open_to_read(&moving.root.join(RECORD)) {
            Ok(file) => (file, true),
            Err(e) if e.kind == ErrorKind::NotFound => {
                (disk.open_to_read(&moving.root.join(WHOLE))?, false)
            }
            Err(e) => return Err(e),
        };
        // Only an exact layout marker fits. A restore record or a folder
        // already set aside means this may be somebody else's backup.
        let mut bytes = [0; 64];
        let len = disk.len(&file)?;
        if len > bytes.len() as u64 || disk.read_at(&file, 0, &mut bytes)? as u64 != len {
            return Err(ErrorKind::Damaged.into());
        }
        let mark = &bytes[..len as usize];
        let name = if recorded {
            mark.strip_suffix(b"\nmoved\n").and_then(aside)
        } else {
            aside(mark)
        };
        let name = name.ok_or(ErrorKind::Damaged)?;
        let word = self.root.join("vault");
        // The older "whole" mark alone was also used for actual restores.
        // Only this program leaves a notice when moving the old layout.
        let moved = if exists(&word)? {
            move_notice(disk.open_to_read(&word)?)
        } else {
            recorded
        };
        if !moved || exists(&self.root.join(name))? {
            return Err(ErrorKind::Damaged.into());
        }
        held.hold(&moving.vault)?;
        let outside = self.root.join("anchors");
        if exists(&outside)? {
            if exists(&moving.anchors)? {
                return Err(ErrorKind::Damaged.into());
            }
            moving.anchors = outside;
        }
        Ok(moving)
    }

    /// Rescue into a new child of the chosen folder. No open-for-writing,
    /// creation, rename, cleanup or lock-file creation in the source.
    pub fn rescue(
        &self,
        parent: &Path,
        secret: &Secret,
        password: &str,
        stop: Arc<AtomicBool>,
    ) -> Result<Rescued> {
        self.rescue_with(parent, secret, password, stop, || {})
    }

    /// Notify the caller as soon as this attempt owns the destination name.
    pub(crate) fn rescue_with(
        &self,
        parent: &Path,
        secret: &Secret,
        password: &str,
        stop: Arc<AtomicBool>,
        created: impl FnOnce(),
    ) -> Result<Rescued> {
        let deadline = Cell::new(Some(Instant::now() + TIME_LIMIT));
        let mut source = Source {
            root: &self.root,
            stop: &stop,
            deadline: &deadline,
        };
        source.check()?;
        if matches!(secret, Secret::Quick(..)) {
            return Err(ErrorKind::WrongSecretOrDamaged.into());
        }
        // Check the same normalized length as create_on, before reserving a name.
        Password::new_master(password)?;
        let parent = self.separate(parent, false)?;
        let mut folders = Folders::default();
        folders.hold(&self.root)?;
        folders.hold(&parent)?;
        // Recheck with both locations held, before scanning or creating anything.
        let parent = self.separate(&parent, false)?;
        let root = parent.join(NAME);
        // Check before asking the disk to scan. Exclusive creation below
        // is still necessary if another process wins the race.
        match fs::symlink_metadata(&root) {
            Ok(_) => return Err(ErrorKind::Exists.into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(failed(e)),
        }
        let mut locks = source;
        let restore_path = self.root.join(RESTORES);
        let restoring = locks.hold(&restore_path)?;
        let original = self.rescue_source(&mut source, &mut folders)?;
        let vault_path = original.vault.join("vault.lock");
        let held = locks.hold(&vault_path)?;
        let mut recheck = || {
            locks.recheck_lock(&restore_path, &restoring)?;
            locks.recheck_lock(&vault_path, &held)
        };
        let header = original.header(&mut source, secret, true);
        source.check()?;
        let (layout, unlocked) = header?;
        let rescue = Rescue::read(&mut source, &layout, &unlocked)?;
        recheck()?;
        // T23 bounds marker scanning. A long copy or verification after
        // that must not invalidate fully written data. Stop remains active.
        deadline.set(None);
        let mut place = Place::of(&root, self.memory);
        check_stop(&stop)?;
        // Reserve each folder exclusively before the ordinary vault writer
        // can use it, and retain the handles through the completion marker.
        Folders::reserve(&root)?;
        created();
        folders.hold(&root)?;
        folders.create(&place.vault)?;
        folders.create(&place.anchors)?;
        for sub in ["live", "hist", "recovered", "att"] {
            folders.create(&place.vault.join(sub))?;
        }
        let mut disk = Until {
            disk: RealDisk,
            stop: stop.clone(),
        };
        disk.sync_dir(&parent)?;
        let (target, key) = place.create_on(disk, password, true)?;
        for folder in rescue.attachment_folders(&target) {
            check_stop(&stop)?;
            folders.create(&folder)?;
        }
        let id = target.header().vault();
        let report = rescue.write(target, &SystemClock, &mut SystemRng)?;
        recheck()?;

        place.rescued_id = Some(id);
        // Use the same cancellable, read-only disk for the new vault.
        // Nothing in the original's team spaces or settings is opened.
        let mut check = Source {
            root: &root,
            stop: &stop,
            deadline: &deadline,
        };
        let _new_lock = check
            .hold(&place.vault.join("vault.lock"))
            .map_err(verification_error)?
            .ok_or(ErrorKind::Damaged)?;
        let opened = place.header(&mut check, &Secret::Recovery(key.clone()), false);
        check.check()?;
        let (layout, unlocked) = opened.map_err(verification_error)?;
        verify_and_complete(check, layout, unlocked)?;
        Ok(Rescued { place, key, report })
    }
}

fn verify_and_complete(disk: Source<'_>, layout: Layout, unlocked: Unlocked) -> Result<()> {
    let (root, stop) = (disk.root, disk.stop);
    let id = unlocked.header.vault();
    let opened = Library::open(disk, (), layout, unlocked, Personal::new(Id(id)));
    check_stop(stop)?;
    let check = opened.map_err(verification_error)?;
    let findings = check.findings();
    if !findings.read_only.is_empty()
        || findings.torn
        || findings.history_incomplete
        || findings.mark != MarkCheck::Same
        || !check.unreadable().is_empty()
        || !check.header().rescue_format()
        || !check.settings().rescued
    {
        return Err(ErrorKind::Damaged.into());
    }
    // Commit the marker as a single, non-cancellable step. From here on
    // a late lock may suppress the key but cannot interrupt the flush.
    complete(&mut RealDisk, root, &id)
}

// The key used here came from the new vault. Asking again for the original
// password cannot fix a failed verification and would reuse an occupied name.
fn verification_error(error: Error) -> Error {
    use ErrorKind::{Cancelled, Io, OutOfMemory, TooLarge};

    match error.kind {
        Io | OutOfMemory | Cancelled | TooLarge => error,
        _ => ErrorKind::Damaged.into(),
    }
}

/// Disk::rename replaces its destination. A completion must never do so.
trait Completion: Disk {
    fn completed(&self, root: &Path) -> Result<bool>;
    fn publish(&mut self, root: &Path) -> Result<()>;
}

impl Completion for RealDisk {
    fn completed(&self, root: &Path) -> Result<bool> {
        present(&root.join(COMPLETE)).map_err(|e| failed(e))
    }

    fn publish(&mut self, root: &Path) -> Result<()> {
        let (from, to) = (root.join(PENDING), root.join(COMPLETE));
        #[cfg(windows)]
        {
            // A single write-through move, with no fallible cleanup after it.
            crate::win::folder::move_new(&from, &to).map_err(|e| failed(e))
        }
        #[cfg(not(windows))]
        {
            // The test host has no MoveFileExW. Keep the pending name until
            // the completed file and its directory entry are both durable.
            fs::hard_link(&from, &to).map_err(|e| failed(e))?;
            self.sync_dir(root)?;
            self.remove(&from)?;
            // The complete file is already durable and can be opened now.
            // If flushing the unlink fails on this test host, a power cut
            // may bring the pending name back, in which case we refuse it.
            if self.sync_dir(root).is_err() {
                fast_log::error("Rescue", "PendingUnlinkUnsynced");
            }
            Ok(())
        }
    }
}

fn complete(disk: &mut impl Completion, root: &Path, id: &[u8; 16]) -> Result<()> {
    // Do not put a pending name beside an existing result. The publish
    // itself also has to refuse a name taken after this check.
    if disk.completed(root)? {
        return Err(ErrorKind::Exists.into());
    }
    let marker = disk.create_new(&root.join(PENDING))?;
    disk.write_at(&marker, 0, id)?;
    disk.sync_file(&marker)?;
    drop(marker);
    disk.sync_dir(root)?;
    disk.publish(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastnotes_vault::disk::{Fault, MemDisk};

    impl Completion for MemDisk {
        fn completed(&self, root: &Path) -> Result<bool> {
            Ok(self.bytes(&root.join(COMPLETE)).is_some())
        }

        fn publish(&mut self, root: &Path) -> Result<()> {
            let marker = root.join(COMPLETE);
            if self.bytes(&marker).is_some() {
                return Err(ErrorKind::Exists.into());
            }
            self.rename(&root.join(PENDING), &marker)
        }
    }

    #[test]
    fn checking_the_new_key_cannot_ask_again_for_the_original_password() {
        for kind in [
            ErrorKind::WrongSecretOrDamaged,
            ErrorKind::BadRecoveryKey,
            ErrorKind::Unusable,
        ] {
            assert_eq!(verification_error(kind.into()).kind, ErrorKind::Damaged);
        }
        for kind in [ErrorKind::Io, ErrorKind::OutOfMemory, ErrorKind::Cancelled] {
            assert_eq!(verification_error(kind.into()).kind, kind);
        }
    }

    #[test]
    fn rescue_deadline_only_bounds_scanning_but_stop_still_interrupts_output() {
        let deadline = Cell::new(Some(Instant::now()));
        let stop = AtomicBool::new(false);
        let source = Source {
            root: Path::new("source"),
            stop: &stop,
            deadline: &deadline,
        };
        assert!(matches!(source.check(), Err(e) if e.kind == ErrorKind::TimedOut));
        deadline.set(None);
        assert!(source.check().is_ok());
        stop.store(true, Ordering::Relaxed);
        assert!(matches!(source.check(), Err(e) if e.kind == ErrorKind::Cancelled));
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_missing_lock_that_appears_during_a_scan_stops_it() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/rescue-race");
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(&root).unwrap();
        let mut source = Source {
            root: &root,
            stop: &AtomicBool::new(false),
            deadline: &Cell::new(None),
        };
        for name in ["restore.lock", "vault.lock"] {
            let path = root.join(name);
            let held = source.hold(&path).unwrap();
            assert!(held.is_none());
            assert!(source.recheck_lock(&path, &held).is_ok());
            let file = File::create_new(&path).unwrap();
            file.try_lock().unwrap();
            for released in [false, true] {
                if released {
                    file.unlock().unwrap();
                }
                let result = source.recheck_lock(&path, &held);
                assert!(matches!(result, Err(e) if e.kind == ErrorKind::Locked));
            }
        }
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn stopping_between_header_and_replay_leaves_no_completion_marker() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/rescue-verify");
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        let place = Place::new(&root, 256 << 20);
        let (notes, key) = place.create("verification fixture").unwrap();
        drop(notes);
        let stop = AtomicBool::new(false);
        let mut disk = Source {
            root: &root,
            stop: &stop,
            deadline: &Cell::new(None),
        };
        let (layout, unlocked) = place
            .header(&mut disk, &Secret::Recovery(key), false)
            .unwrap();
        stop.store(true, Ordering::Relaxed);
        let result = verify_and_complete(disk, layout, unlocked);
        assert!(matches!(result, Err(e) if e.kind == ErrorKind::Cancelled));
        assert!(!root.join(COMPLETE).exists());
    }

    #[cfg(windows)]
    #[test]
    #[allow(clippy::unwrap_used)]
    fn rescue_holds_folders_in_place_until_finished() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/rescue-hold");
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(&root).unwrap();
        let mut folders = Folders::default();
        folders.hold(&root).unwrap();
        let child = root.join("child");
        let other = root.join("other");
        folders.create(&child).unwrap();
        assert!(fs::rename(&child, &other).is_err());
        assert!(child.is_dir() && !other.exists());
        drop(folders);
        fs::rename(&child, &other).unwrap();
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn publication_on_disk_never_replaces_either_name() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/rescue-publish");
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(&root).unwrap();
        let pending = root.join(PENDING);
        let marker = root.join(COMPLETE);
        fs::write(&pending, [2; 16]).unwrap();
        assert!(complete(&mut RealDisk, &root, &[1; 16]).is_err());
        assert_eq!(fs::read(&pending).unwrap(), [2; 16]);
        assert!(!marker.exists());
        fs::write(&marker, [3; 16]).unwrap();
        assert!(RealDisk.publish(&root).is_err());
        assert_eq!(fs::read(&marker).unwrap(), [3; 16]);
        assert_eq!(fs::read(&pending).unwrap(), [2; 16]);
    }

    #[test]
    fn persistent_marker_failures_never_publish_a_completion() {
        let root = Path::new("output");
        let marker = root.join(COMPLETE);
        for n in 0.. {
            let mut disk = MemDisk::default();
            disk.fail_at(n, Fault::Stop);
            let result = complete(&mut disk, root, &[1; 16]);
            if disk.operations() <= n {
                assert!(result.is_ok());
                assert_eq!(disk.bytes(&marker), Some(&[1; 16][..]));
                break;
            }
            assert!(result.is_err());
            assert!(disk.bytes(&marker).is_none(), "step {n}");
        }
    }

    #[test]
    fn rescue_marker_errors_are_reported_without_replacing_a_marker() {
        let root = Path::new("output");
        let marker = root.join(COMPLETE);
        let mut disk = MemDisk::default();
        disk.put(&marker, vec![2; 16]);
        let result = complete(&mut disk, root, &[1; 16]);
        assert!(matches!(result, Err(e) if e.kind == ErrorKind::Exists));
        assert_eq!(disk.bytes(&marker), Some(&[2; 16][..]));
        assert!(disk.bytes(&root.join(PENDING)).is_none());
        disk.put(&root.join(PENDING), vec![3; 16]);
        assert!(matches!(disk.publish(root), Err(e) if e.kind == ErrorKind::Exists));
        assert_eq!(disk.bytes(&marker), Some(&[2; 16][..]));
        assert_eq!(disk.bytes(&root.join(PENDING)), Some(&[3; 16][..]));
        for n in 0.. {
            let mut disk = MemDisk::default();
            disk.fail_at(n, Fault::Once);
            let result = complete(&mut disk, root, &[1; 16]);
            if disk.operations() <= n {
                assert!(result.is_ok());
                assert_eq!(disk.bytes(&marker), Some(&[1; 16][..]));
                break;
            }
            assert!(result.is_err());
            assert!(disk.bytes(&marker).is_none());
        }
    }
}
