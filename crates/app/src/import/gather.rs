//! Finds and reads the files that the user chose.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::shown::{self, Mentioned};
use super::{ending, notes_in, skipped, Chosen, Source, LARGEST, MANY, TOO_MANY};
use crate::export::{unpack_any, Room};

/// How deep folders may be.
const DEEP: usize = 32;

/// Reads the notes among files and in folders, and then the files that they name. This
/// takes a while, so it is not for the thread of a window. What cannot be read says so in
/// its place.
pub fn gather(chosen: &[PathBuf]) -> Vec<Source> {
    let mut all = Gathered {
        files: Vec::new(),
        others: Vec::new(),
        room: LARGEST,
    };
    // Files and folders of one name would be taken for each other.
    let mut taken = HashSet::new();
    let mut folders: Vec<&Path> = Vec::new();
    for path in chosen {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let mut own = name.to_string();
        let end = name.rfind('.').filter(|at| *at > 0 && !path.is_dir());
        // `a.md.bak` is a copy of `a.md`, so both ends stay.
        let end = match end {
            Some(at) if name[at..].eq_ignore_ascii_case(".bak") => {
                name[..at].rfind('.').filter(|at| *at > 0).or(end)
            }
            end => end,
        };
        let (stem, end) = name.split_at(end.unwrap_or(name.len()));
        let mut number = 1;
        while !taken.insert(own.to_lowercase()) {
            number += 1;
            own = format!("{stem} ({number}){end}");
        }
        let before = all.files.len();
        all.add(path, &own, 0);
        if path.is_dir() {
            continue;
        }
        let Some(file) = all.files.get_mut(before) else {
            continue;
        };
        let parent = path.parent().unwrap_or(Path::new(""));
        let folder = folders.iter().position(|folder| *folder == parent);
        let folder = folder.unwrap_or_else(|| {
            folders.push(parent);
            folders.len() - 1
        });
        file.chosen = Some(Chosen {
            folder,
            name: name.into(),
        });
    }
    let mut files = unpacked(all.files);
    let mut mentioned = Mentioned::default();
    for file in files.iter().filter(|file| notes_in(ending(&file.name))) {
        mentioned.read(file.bytes.as_deref().unwrap_or_default());
    }
    let mut room = shown::LARGEST;
    let mut others = all.others.into_iter();
    let mut other = others.next();
    for file in &mut files {
        if let Some((_, path)) = other.take_if(|(name, _)| **name == *file.name) {
            let had = file.chosen.as_ref().map(|chosen| &chosen.name);
            if mentioned.has(had.unwrap_or(&file.name)) {
                file.bytes = read(&path, &mut room);
            }
            other = others.next();
        }
    }
    files
}

/// The same files with those in packed ones in their place.
pub fn unpacked(files: Vec<Source>) -> Vec<Source> {
    let room = Room {
        files: MANY,
        bytes: LARGEST + shown::LARGEST,
    };
    unpacked_within(files, room)
}

/// [`unpacked`] with the room that all packed files have together.
fn unpacked_within(files: Vec<Source>, mut room: Room) -> Vec<Source> {
    let mut out = Vec::with_capacity(files.len());
    for file in files {
        let bytes = match &file.bytes {
            Ok(bytes) if ending(&file.name) == "zip" => bytes,
            _ => {
                out.push(file);
                continue;
            }
        };
        let Some(packed) = unpack_any(bytes, &mut room) else {
            out.push(Source {
                bytes: Err("這個 ZIP 讀不出來，或內容太多"),
                ..file
            });
            continue;
        };
        let packed = packed.into_iter().filter(|(name, _)| !name.ends_with('/'));
        out.extend(packed.map(|(name, bytes)| Source {
            name: format!("{}/{name}", file.name).into(),
            changed_ms: file.changed_ms,
            bytes: Ok(bytes),
            chosen: None,
        }));
    }
    out
}

struct Gathered {
    files: Vec<Source>,
    /// Those that hold no notes, by name, in the same order.
    others: Vec<(String, PathBuf)>,
    /// How many bytes more may be read.
    room: usize,
}

impl Gathered {
    fn add(&mut self, path: &Path, name: &str, depth: usize) {
        if self.files.len() > MANY || (depth > 0 && skipped(name)) {
            return;
        }
        if self.files.len() == MANY {
            return self.failed(name, TOO_MANY);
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
            Err(error) => {
                fast_log::error("Import", &error);
                return self.failed(name, "無法讀取檔案");
            }
        };
        let changed = found.modified().ok();
        let changed = changed.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        let changed_ms = changed.and_then(|time| u64::try_from(time.as_millis()).ok());
        let bytes = match notes_in(ending(name)) {
            true => read(path, &mut self.room),
            false => {
                self.others.push((name.into(), path.into()));
                Ok(Vec::new())
            }
        };
        self.files.push(Source {
            name: name.into(),
            changed_ms,
            bytes,
            chosen: None,
        });
    }

    fn folder(&mut self, path: &Path, name: &str, depth: usize) {
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(error) => {
                fast_log::error("Import", &error);
                return self.failed(name, "無法讀取資料夾");
            }
        };
        let mut found = Vec::new();
        let mut failed = false;
        for entry in entries {
            match entry {
                Ok(entry) => found.push(entry.path()),
                Err(error) => {
                    fast_log::error("Import", &error);
                    failed = true;
                }
            }
        }
        // The order of the disk is any.
        found.sort();
        for path in found {
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            self.add(&path, &format!("{name}/{file}"), depth + 1);
        }
        if failed {
            self.failed(name, "無法讀取資料夾裡的部分項目");
        }
    }

    fn failed(&mut self, name: &str, why: &'static str) {
        self.files.push(Source {
            name: name.into(),
            changed_ms: None,
            bytes: Err(why),
            chosen: None,
        });
    }
}

/// Reads a file if there is room for it.
fn read(path: &Path, room: &mut usize) -> Result<Vec<u8>, &'static str> {
    let mut bytes = Vec::new();
    // One more shows that it is too long, whatever its size was said to be.
    let most = *room as u64 + 1;
    let file = File::open(path).and_then(|file| file.take(most).read_to_end(&mut bytes));
    file.map_err(|error| {
        fast_log::error("Import", &error);
        "無法讀取檔案"
    })?;
    *room = room.checked_sub(bytes.len()).ok_or(TOO_MANY)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::export::pack;

    #[test]
    fn packed_files_share_their_room() {
        let packed = |name: &str| Source {
            chosen: None,
            name: format!("{name}.zip").into(),
            changed_ms: None,
            bytes: Ok(pack(&[("a.md", b"123"), ("b.md", b"456")])),
        };
        // Each fits, and both do not, for their number or for their size.
        for (files, bytes) in [(3, 100), (100, 11)] {
            for one in ["一", "二"] {
                let read = unpacked_within(vec![packed(one)], Room { files, bytes });
                assert!(read.len() == 2 && read.iter().all(|file| file.bytes.is_ok()));
            }
            let both = vec![packed("一"), packed("二")];
            let read = unpacked_within(both, Room { files, bytes });
            let read: Vec<_> = read.iter().map(|f| (&*f.name, f.bytes.is_ok())).collect();
            let expected = [
                ("一.zip/a.md", true),
                ("一.zip/b.md", true),
                ("二.zip", false),
            ];
            assert_eq!(read, expected);
        }
    }

    #[test]
    fn what_a_broken_packed_file_took_is_not_to_be_had_again() {
        let good = pack(&[("a.md", b"123"), ("b.md", b"456")]);
        let mut broken = good.clone();
        // The sum of the last one, in the list at the end.
        let last = broken.windows(4).rposition(|bytes| bytes == b"PK\x01\x02");
        broken[last.unwrap() + 16] ^= 1;
        let packed = |name: &str, bytes: &[u8]| Source {
            chosen: None,
            name: format!("{name}.zip").into(),
            changed_ms: None,
            bytes: Ok(bytes.to_vec()),
        };
        for (files, bytes) in [(3, 100), (100, 11)] {
            let both = vec![packed("一", &broken), packed("二", &good)];
            let read = unpacked_within(both, Room { files, bytes });
            let read: Vec<_> = read.iter().map(|f| (&*f.name, f.bytes.is_ok())).collect();
            assert_eq!(read, [("一.zip", false), ("二.zip", false)]);
        }
    }
}
