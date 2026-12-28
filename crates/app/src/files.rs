//! Files that belong to a note: taken into the vault, named in its text, and given out
//! again. Those of the team go to the others with the notes, once the space is shared.

use std::fs::File as Disked;
use std::io::Read;
use std::path::{Path, PathBuf};

use fastnotes_core::id::Id;
use fastnotes_core::syntax::Mark;
use fastnotes_note::library::SaveError;
use fastnotes_note::{File, Note, Object, MAX_ITEMS};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};
use zeroize::Zeroizing;

use crate::desk::Desk;
use crate::export::file_name;
use crate::paragraph::clean;
use crate::vaults::Home;

/// The most bytes of the files that are taken in at once. They are in memory meanwhile.
pub const LARGEST: usize = 200 << 20;
/// The most files taken in at once.
const MANY: usize = 100;

/// A file that the user chose, as it was read.
pub struct Picked {
    /// Its name, without where it is.
    pub name: String,
    /// What is in it, or why it could not be read.
    pub bytes: Result<Zeroizing<Vec<u8>>, &'static str>,
}

/// Without what is in it.
impl std::fmt::Debug for Picked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Picked")
    }
}

/// Reads files, which takes a while, so it is not for the thread of a window.
pub fn read(chosen: &[PathBuf]) -> Vec<Picked> {
    let mut room = LARGEST;
    let files = chosen.iter().take(MANY + 1).enumerate();
    let files = files.map(|(at, path)| Picked {
        name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into(),
        bytes: match at < MANY {
            true => read_one(path, &mut room),
            false => Err("一次最多加入 100 個檔案"),
        },
    });
    files.collect()
}

#[track_caller]
fn failed(error: std::io::Error) -> &'static str {
    fast_log::error("Attach", &error);
    "無法讀取檔案"
}

fn read_one(path: &Path, room: &mut usize) -> Result<Zeroizing<Vec<u8>>, &'static str> {
    const TOO_LONG: &str = "一次最多加入 200 MB";
    let found = std::fs::metadata(path).map_err(|e| failed(e))?;
    if !found.is_file() {
        return Err("資料夾不能當附件");
    }
    let len = usize::try_from(found.len()).unwrap_or(usize::MAX);
    if len > *room {
        return Err(TOO_LONG);
    }
    // With room for one more, so that nothing is left behind by growing.
    let mut bytes = Zeroizing::new(Vec::with_capacity(len + 1));
    let file = Disked::open(path).map_err(|e| failed(e))?;
    let read = file.take(len as u64 + 1).read_to_end(&mut bytes);
    if read.map_err(|e| failed(e))? != len {
        return Err("檔案正在被修改，請稍後再試");
    }
    *room -= len;
    Ok(bytes)
}

/// How much that is, in words.
pub(crate) fn size(len: u64) -> String {
    let tenths = |unit: u64| {
        let all = len.saturating_mul(10).div_ceil(unit);
        format!("{}.{}", all / 10, all % 10)
    };
    match len {
        0..1024 => format!("{len} 位元組"),
        1024..1_048_576 => format!("{} KB", tenths(1 << 10)),
        _ => format!("{} MB", tenths(1 << 20)),
    }
}

/// A name for it on a disk, which ends as it did.
pub fn disk_name(file: &File) -> String {
    let end = file.name.rsplit_once('.');
    let plain = |end: &str| end.len() <= 12 && end.bytes().all(|b| b.is_ascii_alphanumeric());
    match end.filter(|(_, end)| !end.is_empty() && plain(end)) {
        Some((stem, end)) => format!("{}.{end}", file_name(stem)),
        None => file_name(&file.name),
    }
}

/// Whether a file of this name is a picture.
pub(crate) fn is_picture(name: &str) -> bool {
    let end = name.rsplit_once('.').map(|(_, end)| end.to_lowercase());
    let ends = ["png", "jpg", "jpeg", "gif", "bmp", "webp", "tif", "tiff"];
    end.is_some_and(|end| ends.contains(&end.as_str()))
}

/// What stands for a file in a text.
pub fn mark(file: &File) -> String {
    let mark = Mark::Attachment {
        id: file.id,
        image: is_picture(&file.name),
        label: file.name.clone(),
    };
    mark.to_string()
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// Whether the open note can be given files.
    pub fn takes_files(&self) -> bool {
        match self.home() {
            Some(Home::Team) => self.vaults().sharing.exchange.is_some() && self.may_edit(),
            home => home == Some(Home::Mine),
        }
    }

    /// Takes files into the open note, all or none. Save it first. Its text does not name
    /// them yet; see [`mark`].
    pub fn attach(
        &mut self,
        files: &[(String, Zeroizing<Vec<u8>>)],
    ) -> Result<Vec<File>, SaveError> {
        let open = self
            .open_note()
            .filter(|_| self.takes_files() && !self.unsaved());
        let open = open.zip(self.home());
        let (id, home) = open.ok_or(Error::new(ErrorKind::Cancelled))?;
        if files.is_empty() {
            return Ok(Vec::new());
        }
        let stored = self.vaults().note(id).cloned();
        let mut note = stored.unwrap_or_else(|| Note::new(self.now_ms()));
        if note.files.len() + files.len() > MAX_ITEMS {
            return Err(SaveError::TooLong);
        }
        // One that is stored although a later one fails is waste, which the store finds
        // when it is tidied up.
        let (vaults, clock, rng) = self.parts();
        let new = vaults.keep_files(home, files, clock, rng)?;
        note.files.extend(new.iter().cloned());
        self.step(home, id, Object::Note(Box::new(note)))?;
        Ok(new)
    }

    /// A file of the open note.
    pub fn file(&self, id: Id) -> Option<&File> {
        let note = self.vaults().note(self.open_note()?)?;
        note.files.iter().find(|file| file.id == id)
    }

    /// Whether the stored text of the open note names a file.
    pub fn names_file(&self, id: Id) -> bool {
        let note = self.open_note().and_then(|open| self.vaults().note(open));
        note.is_some_and(|note| note.text.contains(&format!("](a:{id})")))
    }

    /// What is in a file of the open note.
    pub fn read_file(&mut self, id: Id) -> Result<Zeroizing<Vec<u8>>, Error> {
        let file = self.file(id).cloned().ok_or(ErrorKind::NotFound)?;
        let home = self.home().ok_or(ErrorKind::NotFound)?;
        self.vaults_mut().read_file(home, &file)
    }

    /// Whether a file of the open note has yet to come from the shared folder.
    pub fn awaits_file(&self, id: Id) -> bool {
        let home = self.home();
        home.is_some_and(|home| self.vaults().awaits_file(home, id))
    }

    /// How a file reads in a list.
    pub(crate) fn tell_file(&self, id: Id) -> (String, &'static str) {
        let words = self.file(id);
        let words = words.map(|file| format!("{}　{}", clean(&file.name), size(file.len)));
        let does = match self.names_file(id) {
            _ if self.awaits_file(id) => "附件，還在等共用資料夾送來",
            true => "附件，Enter 另存成檔案",
            false => "附件，內文沒有用到，Enter 拿掉",
        };
        (words.unwrap_or_default(), does)
    }
}
