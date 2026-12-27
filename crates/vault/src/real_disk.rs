//! The computer's own disk, with the standard library only.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use crate::disk::Disk;
use crate::error::disk_failed;
use crate::{Error, ErrorKind, Result};

/// The operating system's files.
#[derive(Debug, Default)]
pub struct RealDisk;

#[track_caller]
fn failed(error: io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::NotFound => ErrorKind::NotFound.into(),
        io::ErrorKind::AlreadyExists => ErrorKind::Exists.into(),
        io::ErrorKind::WouldBlock => ErrorKind::Locked.into(),
        _ => disk_failed(&error),
    }
}

#[cfg(windows)]
fn seek_read(file: &File, out: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, out, offset)
}
#[cfg(windows)]
fn seek_write(file: &File, data: &[u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_write(file, data, offset)
}
#[cfg(unix)]
fn seek_read(file: &File, out: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, out, offset)
}
#[cfg(unix)]
fn seek_write(file: &File, data: &[u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::write_at(file, data, offset)
}

/// Opens a directory so that it can be flushed.
#[cfg(windows)]
fn open_dir(dir: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    // Flushing needs write access, and opening a directory this flag.
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir)
}
#[cfg(unix)]
fn open_dir(dir: &Path) -> io::Result<File> {
    File::open(dir)
}

/// Holds a vault's lock file; dropping it lets the next program in.
#[derive(Debug)]
pub struct Lock(#[allow(dead_code)] File);

impl Disk for RealDisk {
    type File = File;
    type Lock = Lock;

    /// The system lets go of it when the program ends in any way.
    fn lock(&mut self, path: &Path) -> Result<Lock> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|e| failed(e))?;
        match file.try_lock() {
            Ok(()) => Ok(Lock(file)),
            Err(fs::TryLockError::WouldBlock) => Err(ErrorKind::Locked.into()),
            Err(fs::TryLockError::Error(e)) => Err(failed(e)),
        }
    }

    fn create_new(&mut self, path: &Path) -> Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| failed(e))
    }

    fn open(&mut self, path: &Path) -> Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| failed(e))
    }

    fn open_to_read(&mut self, path: &Path) -> Result<File> {
        File::open(path).map_err(|e| failed(e))
    }

    fn read_at(&mut self, file: &File, offset: u64, out: &mut [u8]) -> Result<usize> {
        let mut done = 0usize;
        while let Some(rest) = out.get_mut(done..).filter(|r| !r.is_empty()) {
            match seek_read(file, rest, offset.saturating_add(done as u64)) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(failed(e)),
            }
        }
        Ok(done)
    }

    fn write_at(&mut self, file: &File, offset: u64, data: &[u8]) -> Result<()> {
        let mut done = 0usize;
        while let Some(rest) = data.get(done..).filter(|r| !r.is_empty()) {
            match seek_write(file, rest, offset.saturating_add(done as u64)) {
                Ok(0) => return Err(disk_failed("WriteZero")),
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(failed(e)),
            }
        }
        Ok(())
    }

    fn len(&mut self, file: &File) -> Result<u64> {
        file.metadata().map(|m| m.len()).map_err(|e| failed(e))
    }

    fn sync_file(&mut self, file: &File) -> Result<()> {
        file.sync_all().map_err(|e| failed(e))
    }

    fn sync_dir(&mut self, dir: &Path) -> Result<()> {
        open_dir(dir)
            .and_then(|d| d.sync_all())
            .map_err(|e| failed(e))
    }

    fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
        fs::rename(from, to).map_err(|e| failed(e))
    }

    fn remove(&mut self, path: &Path) -> Result<()> {
        fs::remove_file(path).map_err(|e| failed(e))
    }

    fn create_dir(&mut self, dir: &Path) -> Result<()> {
        fs::create_dir_all(dir).map_err(|e| failed(e))
    }

    fn list(&mut self, dir: &Path) -> Result<Vec<PathBuf>> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(failed(e)),
        };
        let mut out = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| failed(e))?;
            // Links are not followed: a vault never contains any.
            if entry.file_type().map_err(|e| failed(e))?.is_file() {
                out.push(entry.path());
            }
        }
        out.sort();
        Ok(out)
    }
}
