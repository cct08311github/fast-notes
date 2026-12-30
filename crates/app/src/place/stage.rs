//! Exclusive writes while preparing one whole restore. A previous attempt
//! (even an unmarked one) can never become part of this in-memory list.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use fastnotes_vault::disk::Disk;
use fastnotes_vault::real_disk::{Lock, RealDisk};
use fastnotes_vault::{ErrorKind, Result};

use super::{failed, is_empty_dir, present, rescue::ordinary, RECORD, RETIRED, WHOLE};

#[derive(PartialEq)]
struct Identity {
    directory: bool,
    volume: u64,
    index: u64,
    created: Option<SystemTime>,
}

impl Identity {
    fn of(file: &File) -> Result<Self> {
        let meta = file.metadata().map_err(failed)?;
        #[cfg(unix)]
        let (volume, index) = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        #[cfg(windows)]
        let (volume, index) = crate::win::folder::identity(file).map_err(failed)?;
        if index == 0 {
            return Err(ErrorKind::Io.into());
        }
        Ok(Self {
            directory: meta.is_dir(),
            volume,
            index,
            created: meta.created().ok(),
        })
    }

    fn at(path: &Path) -> Result<Self> {
        let directory = ordinary(path)?.is_dir();
        let mut options = File::options();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            };
            options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0);
        }
        let file = options.read(true).open(path).map_err(failed)?;
        let id = Self::of(&file)?;
        if directory != id.directory {
            return Err(ErrorKind::Exists.into());
        }
        Ok(id)
    }
}

pub(super) struct Stage<'a> {
    root: &'a Path,
    known: BTreeMap<PathBuf, Identity>,
    made: Vec<PathBuf>,
}

impl<'a> Stage<'a> {
    /// Called under the restore lock, after preserving any nonempty tree.
    pub(super) fn begin(root: &'a Path) -> Result<Self> {
        let mut made = Vec::new();
        match fs::create_dir(root) {
            Ok(()) => made.push(root.to_owned()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(failed(e)),
        }
        let id = Identity::at(root)?;
        if !id.directory || !is_empty_dir(root) {
            return Err(ErrorKind::Exists.into());
        }
        // An existing empty root is checked but never removed.
        Ok(Self {
            root,
            known: BTreeMap::from([(root.to_owned(), id)]),
            made,
        })
    }

    fn record(&mut self, path: &Path, id: Identity) {
        self.known.insert(path.to_owned(), id);
        self.made.push(path.to_owned());
    }

    /// Check parents before looking through them. Never follow a replacement
    /// directory, link or junction into another tree.
    fn check(&self, path: &Path) -> Result<()> {
        if path != self.root {
            self.parent(path)?;
        }
        let Some(id) = self.known.get(path) else {
            return Err(if present(path).map_err(failed)? {
                ErrorKind::Exists
            } else {
                ErrorKind::NotFound
            }
            .into());
        };
        if *id != Identity::at(path)? {
            return Err(ErrorKind::Exists.into());
        }
        Ok(())
    }

    fn parent(&self, path: &Path) -> Result<()> {
        if !path.starts_with(self.root) || path.file_name().is_none() {
            return Err(ErrorKind::Damaged.into());
        }
        self.check(path.parent().ok_or(ErrorKind::Damaged)?)
    }

    pub(super) fn checkpoint(&self) -> usize {
        self.made.len()
    }

    pub(super) fn unmarked(&self) -> Result<()> {
        self.check(self.root)?;
        for name in [RECORD, WHOLE, RETIRED] {
            if present(&self.root.join(name)).map_err(failed)? {
                return Err(ErrorKind::Exists.into());
            }
        }
        Ok(())
    }

    fn erase(&self, path: &Path) -> Result<()> {
        self.unmarked()?;
        self.check(path)?;
        let id = self.known.get(path).ok_or(ErrorKind::NotFound)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows::Win32::Storage::FileSystem::{
                DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
                FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
            };
            // Keep all parents in place while rechecking their identities.
            let mut held = super::rescue::Folders::default();
            let parents: Vec<_> = path
                .ancestors()
                .skip(1)
                .take_while(|p| p.starts_with(self.root))
                .collect();
            for parent in parents.into_iter().rev() {
                held.hold(parent)?;
            }
            self.check(path)?;
            let file = File::options()
                .access_mode(DELETE.0 | FILE_READ_ATTRIBUTES.0)
                .share_mode(FILE_SHARE_READ.0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
                .open(path)
                .map_err(failed)?;
            if *id != Identity::of(&file)? {
                return Err(ErrorKind::Exists.into());
            }
            crate::win::folder::discard_staged(&file).map_err(failed)
        }
        #[cfg(not(windows))]
        if id.directory {
            fs::remove_dir(path).map_err(failed)
        } else {
            fs::remove_file(path).map_err(failed)
        }
    }

    /// Only before publishing the restore record. Delete by checked identity,
    /// children first. An unaccounted item, including a mark, stays intact.
    pub(super) fn discard(&mut self, start: usize) -> Result<()> {
        self.unmarked()?;
        let mut result = Ok(());
        while self.made.len() > start {
            let Some(path) = self.made.pop() else { break };
            if !self.known.contains_key(&path) {
                continue;
            }
            if let Err(e) = self.erase(&path) {
                result = Err(e);
            } else {
                self.known.remove(&path);
            }
        }
        result
    }
}

impl Disk for Stage<'_> {
    type File = File;
    type Lock = Lock;

    fn lock(&mut self, path: &Path) -> Result<Lock> {
        drop(self.create_new(path)?);
        RealDisk.lock(path)
    }

    fn create_new(&mut self, path: &Path) -> Result<File> {
        self.parent(path)?;
        let file = RealDisk.create_new(path)?;
        self.record(path, Identity::of(&file)?);
        Ok(file)
    }

    fn open(&mut self, path: &Path) -> Result<File> {
        self.check(path)?;
        RealDisk.open(path)
    }

    fn read_at(&mut self, file: &File, offset: u64, out: &mut [u8]) -> Result<usize> {
        RealDisk.read_at(file, offset, out)
    }

    fn write_at(&mut self, file: &File, offset: u64, data: &[u8]) -> Result<()> {
        RealDisk.write_at(file, offset, data)
    }

    fn len(&mut self, file: &File) -> Result<u64> {
        RealDisk.len(file)
    }

    fn sync_file(&mut self, file: &File) -> Result<()> {
        RealDisk.sync_file(file)
    }

    fn sync_dir(&mut self, dir: &Path) -> Result<()> {
        self.check(dir)?;
        RealDisk.sync_dir(dir)
    }

    fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
        self.check(from)?;
        self.parent(to)?;
        if present(to).map_err(failed)? {
            return Err(ErrorKind::Exists.into());
        }
        #[cfg(windows)]
        crate::win::folder::move_new(from, to).map_err(failed)?;
        #[cfg(not(windows))]
        RealDisk.rename(from, to)?;
        let id = self.known.remove(from).ok_or(ErrorKind::Damaged)?;
        self.record(to, id);
        Ok(())
    }

    fn remove(&mut self, path: &Path) -> Result<()> {
        // Disk::remove is only for files. In particular, even a known
        // directory such as a borrowed empty root need not be ours.
        if self.known.get(path).is_some_and(|id| id.directory) {
            return Err(ErrorKind::Exists.into());
        }
        self.erase(path)?;
        self.known.remove(path);
        Ok(())
    }

    fn create_dir(&mut self, dir: &Path) -> Result<()> {
        if self.known.contains_key(dir) {
            return self.check(dir);
        }
        if !dir.starts_with(self.root) || dir.file_name().is_none() {
            return Err(ErrorKind::Damaged.into());
        }
        self.create_dir(dir.parent().ok_or(ErrorKind::Damaged)?)?;
        fs::create_dir(dir).map_err(failed)?;
        self.record(dir, Identity::at(dir)?);
        Ok(())
    }

    fn list(&mut self, dir: &Path) -> Result<Vec<PathBuf>> {
        match self.check(dir) {
            Ok(()) => RealDisk.list(dir),
            Err(e) if e.kind == ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }
}
