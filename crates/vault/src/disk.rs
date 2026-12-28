//! The one way this crate reaches files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::{Error, ErrorKind, Result};

/// The file operations the store needs. A handle stays valid until dropped.
pub trait Disk {
    /// An open file.
    type File;
    /// Keeps other programs out of a vault until it is dropped.
    type Lock;
    /// Takes the lock file of a vault, or fails with [`ErrorKind::Locked`].
    fn lock(&mut self, path: &Path) -> Result<Self::Lock>;
    /// Creates an empty file; fails if it exists.
    fn create_new(&mut self, path: &Path) -> Result<Self::File>;
    /// Opens an existing file.
    fn open(&mut self, path: &Path) -> Result<Self::File>;
    /// Opens an existing file that is only to be read, which may be all that is allowed.
    fn open_to_read(&mut self, path: &Path) -> Result<Self::File> {
        self.open(path)
    }
    /// Reads from an offset; returns fewer bytes only at the end of the file.
    fn read_at(&mut self, file: &Self::File, offset: u64, out: &mut [u8]) -> Result<usize>;
    /// Writes all of `data` at an offset, extending the file if needed.
    fn write_at(&mut self, file: &Self::File, offset: u64, data: &[u8]) -> Result<()>;
    /// The length of the file.
    fn len(&mut self, file: &Self::File) -> Result<u64>;
    /// Makes the file's data durable.
    fn sync_file(&mut self, file: &Self::File) -> Result<()>;
    /// Makes the names in a directory durable.
    fn sync_dir(&mut self, dir: &Path) -> Result<()>;
    /// Renames, replacing the target.
    fn rename(&mut self, from: &Path, to: &Path) -> Result<()>;
    /// Removes a file.
    fn remove(&mut self, path: &Path) -> Result<()>;
    /// Creates a directory and its parents where missing.
    fn create_dir(&mut self, dir: &Path) -> Result<()>;
    /// The files directly in a directory, sorted; none if it is missing.
    fn list(&mut self, dir: &Path) -> Result<Vec<PathBuf>>;
}

/// A disk for something that can be told to stop: from then on, all fails.
#[derive(Debug)]
pub struct Until<D> {
    /// What it is about.
    pub disk: D,
    /// Whether to stop.
    pub stop: Arc<AtomicBool>,
}

impl<D> Until<D> {
    fn go(&mut self) -> Result<&mut D> {
        match self.stop.load(Ordering::Relaxed) {
            true => Err(ErrorKind::Cancelled.into()),
            false => Ok(&mut self.disk),
        }
    }
}

impl<D: Disk> Disk for Until<D> {
    type File = D::File;
    type Lock = D::Lock;

    fn lock(&mut self, path: &Path) -> Result<D::Lock> {
        self.go()?.lock(path)
    }

    fn create_new(&mut self, path: &Path) -> Result<D::File> {
        self.go()?.create_new(path)
    }

    fn open(&mut self, path: &Path) -> Result<D::File> {
        self.go()?.open(path)
    }

    fn open_to_read(&mut self, path: &Path) -> Result<D::File> {
        self.go()?.open_to_read(path)
    }

    fn read_at(&mut self, file: &D::File, offset: u64, out: &mut [u8]) -> Result<usize> {
        self.go()?.read_at(file, offset, out)
    }

    fn write_at(&mut self, file: &D::File, offset: u64, data: &[u8]) -> Result<()> {
        self.go()?.write_at(file, offset, data)
    }

    fn len(&mut self, file: &D::File) -> Result<u64> {
        self.go()?.len(file)
    }

    fn sync_file(&mut self, file: &D::File) -> Result<()> {
        self.go()?.sync_file(file)
    }

    fn sync_dir(&mut self, dir: &Path) -> Result<()> {
        self.go()?.sync_dir(dir)
    }

    fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
        self.go()?.rename(from, to)
    }

    fn remove(&mut self, path: &Path) -> Result<()> {
        self.go()?.remove(path)
    }

    fn create_dir(&mut self, dir: &Path) -> Result<()> {
        self.go()?.create_dir(dir)
    }

    fn list(&mut self, dir: &Path) -> Result<Vec<PathBuf>> {
        self.go()?.list(dir)
    }
}

/// How an injected fault behaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Only that operation fails.
    Once,
    /// That operation and all later ones fail, as when the program is stopped.
    Stop,
}

/// A disk in memory that can fail at the n-th operation. A failing write
/// leaves the first half of its bytes behind. It does not yet model data lost
/// for want of a sync; that is the fault disk of `storage-tests.md` section 2.
#[derive(Clone, Default)]
pub struct MemDisk {
    files: BTreeMap<PathBuf, usize>,
    data: Vec<Vec<u8>>,
    operations: u64,
    fault: Option<(u64, Fault)>,
}

impl MemDisk {
    /// Fails at the operation with this number, counting from now, starting at 0.
    pub fn fail_at(&mut self, n: u64, fault: Fault) {
        self.operations = 0;
        self.fault = Some((n, fault));
    }

    /// Removes any planned fault.
    pub fn heal(&mut self) {
        self.fault = None;
    }

    /// Operations since the start or the last [`MemDisk::fail_at`].
    pub fn operations(&self) -> u64 {
        self.operations
    }

    /// The bytes of a file, for inspecting and tampering.
    pub fn bytes(&self, path: &Path) -> Option<&[u8]> {
        self.files
            .get(path)
            .and_then(|i| self.data.get(*i))
            .map(Vec::as_slice)
    }

    /// Creates or replaces a file, outside the fault count.
    pub fn put(&mut self, path: &Path, bytes: Vec<u8>) {
        self.files.insert(path.to_path_buf(), self.data.len());
        self.data.push(bytes);
    }

    fn step(&mut self) -> Result<()> {
        let n = self.operations;
        self.operations = self.operations.saturating_add(1);
        match self.fault {
            Some((at, Fault::Once)) if n == at => Err(ErrorKind::Io.into()),
            Some((at, Fault::Stop)) if n >= at => Err(ErrorKind::Io.into()),
            _ => Ok(()),
        }
    }

    fn file(&mut self, index: usize) -> Result<&mut Vec<u8>> {
        self.data
            .get_mut(index)
            .ok_or_else(|| Error::new(ErrorKind::NotFound))
    }

    fn splice(&mut self, index: usize, offset: u64, data: &[u8]) -> Result<()> {
        let start = usize::try_from(offset).map_err(|_| Error::new(ErrorKind::TooLarge))?;
        let end = start
            .checked_add(data.len())
            .ok_or(Error::new(ErrorKind::TooLarge))?;
        let file = self.file(index)?;
        if file.len() < end {
            file.resize(end, 0);
        }
        if let Some(target) = file.get_mut(start..end) {
            target.copy_from_slice(data);
        }
        Ok(())
    }
}

impl Disk for MemDisk {
    type File = usize;
    /// Nobody else can have this disk.
    type Lock = ();

    fn lock(&mut self, _: &Path) -> Result<()> {
        Ok(())
    }

    fn create_new(&mut self, path: &Path) -> Result<usize> {
        self.step()?;
        if self.files.contains_key(path) {
            return Err(ErrorKind::Exists.into());
        }
        self.put(path, Vec::new());
        self.open_index(path)
    }

    fn open(&mut self, path: &Path) -> Result<usize> {
        self.step()?;
        self.open_index(path)
    }

    fn read_at(&mut self, file: &usize, offset: u64, out: &mut [u8]) -> Result<usize> {
        self.step()?;
        let data = self.file(*file)?;
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(data.len());
        let rest = data.get(start..).unwrap_or_default();
        let n = rest.len().min(out.len());
        if let (Some(to), Some(from)) = (out.get_mut(..n), rest.get(..n)) {
            to.copy_from_slice(from);
        }
        Ok(n)
    }

    fn write_at(&mut self, file: &usize, offset: u64, data: &[u8]) -> Result<()> {
        if let Err(error) = self.step() {
            let half = data.get(..data.len() / 2).unwrap_or_default();
            self.splice(*file, offset, half)?;
            return Err(error);
        }
        self.splice(*file, offset, data)
    }

    fn len(&mut self, file: &usize) -> Result<u64> {
        self.step()?;
        Ok(self.file(*file)?.len() as u64)
    }

    fn sync_file(&mut self, _file: &usize) -> Result<()> {
        self.step()
    }

    fn sync_dir(&mut self, _dir: &Path) -> Result<()> {
        self.step()
    }

    fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
        self.step()?;
        let index = self
            .files
            .remove(from)
            .ok_or(Error::new(ErrorKind::NotFound))?;
        self.files.insert(to.to_path_buf(), index);
        Ok(())
    }

    fn remove(&mut self, path: &Path) -> Result<()> {
        self.step()?;
        self.files
            .remove(path)
            .map(|_| ())
            .ok_or(Error::new(ErrorKind::NotFound))
    }

    fn create_dir(&mut self, _dir: &Path) -> Result<()> {
        self.step()
    }

    fn list(&mut self, dir: &Path) -> Result<Vec<PathBuf>> {
        self.step()?;
        Ok(self
            .files
            .keys()
            .filter(|p| p.parent() == Some(dir))
            .cloned()
            .collect())
    }
}

impl MemDisk {
    fn open_index(&self, path: &Path) -> Result<usize> {
        self.files
            .get(path)
            .copied()
            .ok_or(Error::new(ErrorKind::NotFound))
    }
}
