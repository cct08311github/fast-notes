//! Finds and reads the files that the user chose.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::{ending, notes_in, skipped, Source, LARGEST, MANY};

/// How deep folders may be.
const DEEP: usize = 32;

/// Reads files, and all that is in folders. This takes a while, so it is not for the
/// thread of a window. What cannot be read says so in its place.
pub fn gather(chosen: &[PathBuf]) -> Vec<Source> {
    let mut all = Gathered {
        files: Vec::new(),
        room: LARGEST,
    };
    for path in chosen {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        all.add(path, &name, 0);
    }
    all.files
}

struct Gathered {
    files: Vec<Source>,
    /// How many bytes more may be read.
    room: usize,
}

impl Gathered {
    fn add(&mut self, path: &Path, name: &str, depth: usize) {
        if self.files.len() > MANY || (depth > 0 && skipped(name)) {
            return;
        }
        // In a folder nothing is followed to another place, as that could be anywhere, or
        // lead round and round.
        let found = match depth {
            0 => fs::metadata(path),
            _ => fs::symlink_metadata(path),
        };
        let found = match found {
            Ok(found) if found.is_dir() && depth < DEEP => return self.folder(path, name, depth),
            Ok(found) if found.is_file() => found,
            Ok(_) => return self.failed(name, "不是一般的檔案"),
            Err(_) => return self.failed(name, "無法讀取檔案"),
        };
        let changed = found.modified().ok();
        let changed = changed.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        let changed_ms = changed.and_then(|time| u64::try_from(time.as_millis()).ok());
        let bytes = match notes_in(ending(name)) {
            true => self.read(path),
            // Only its name is looked at.
            false => Ok(Vec::new()),
        };
        self.files.push(Source {
            name: name.into(),
            changed_ms,
            bytes,
        });
    }

    fn folder(&mut self, path: &Path, name: &str, depth: usize) {
        let Ok(entries) = fs::read_dir(path) else {
            return self.failed(name, "無法讀取資料夾");
        };
        let mut entries: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        // The order of the disk is any.
        entries.sort();
        for path in entries {
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            self.add(&path, &format!("{name}/{file}"), depth + 1);
        }
    }

    fn read(&mut self, path: &Path) -> Result<Vec<u8>, &'static str> {
        let mut bytes = Vec::new();
        // One more shows that it is too long, whatever its size was said to be.
        let most = self.room as u64 + 1;
        let file = File::open(path).and_then(|file| file.take(most).read_to_end(&mut bytes));
        file.map_err(|_| "無法讀取檔案")?;
        self.room = self
            .room
            .checked_sub(bytes.len())
            .ok_or("一次匯入太多，請分幾次")?;
        Ok(bytes)
    }

    fn failed(&mut self, name: &str, why: &'static str) {
        self.files.push(Source {
            name: name.into(),
            changed_ms: None,
            bytes: Err(why),
        });
    }
}
