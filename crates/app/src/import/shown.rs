//! Pictures and other files that the notes being brought in show or name.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::Arc;

use fastnotes_core::id::Id;
use fastnotes_note::File;
use fastnotes_vault::Error;

use super::{ending, markdown, short, Maker, Report, Source};
use crate::export::FILES;

/// How large they are together.
pub const LARGEST: usize = crate::files::LARGEST;

/// What a page may use of the files that were found with it.
#[derive(Default)]
pub struct Shown {
    files: Vec<One>,
    /// Packed folders with only FastNotes Markdown pages at the top.
    exports: HashSet<String>,
    /// How large they are together.
    size: usize,
    /// By the whole name, and by the last part of it, both in small letters.
    paths: HashMap<String, usize>,
    names: HashMap<String, usize>,
    /// The folders of pages that were chosen by themselves.
    pages: HashMap<Arc<str>, usize>,
    /// Files chosen by themselves, by where they were and what they were called.
    beside: Beside<String, usize>,
}

/// What was chosen file by file, by its folder and its name there.
pub struct Beside<K, V> {
    here: HashMap<(usize, K), V>,
    /// The folder that has a name, or none if several do.
    folders: HashMap<K, Option<usize>>,
}

impl<K, V> Default for Beside<K, V> {
    fn default() -> Self {
        Beside {
            here: HashMap::new(),
            folders: HashMap::new(),
        }
    }
}

impl<K: Clone + Eq + Hash, V> Beside<K, V> {
    pub fn add(&mut self, folder: usize, name: K, value: V) {
        let had = self.folders.entry(name.clone()).or_insert(Some(folder));
        if *had != Some(folder) {
            *had = None;
        }
        self.here.entry((folder, name)).or_insert(value);
    }

    pub fn get(&self, folder: usize, name: &K) -> Option<&V> {
        self.here.get(&(folder, name.clone()))
    }

    /// Whether files of this name were in several folders.
    pub fn apart(&self, name: &K) -> bool {
        self.folders.get(name) == Some(&None)
    }
}

struct One {
    name: Arc<str>,
    /// What it was called, if it was chosen by itself, in small letters.
    had: Option<String>,
    bytes: Option<Vec<u8>>,
    /// What it is in the vault, once a note uses it.
    kept: Option<File>,
}

impl Shown {
    /// Look at the pages first, as the attachments may come before them in the ZIP.
    pub fn for_import(files: &[Source]) -> Self {
        let mut packed = HashMap::new();
        for file in files {
            let Some((folder, name)) = file.name.rsplit_once('/') else {
                continue;
            };
            if ending(folder) == "zip" {
                let ours =
                    name.ends_with(".md") && file.bytes.as_deref().is_ok_and(markdown::exported);
                *packed.entry(folder).or_insert(true) &= ours;
            }
        }
        let exports = packed
            .into_iter()
            .filter(|(_, ours)| *ours)
            .map(|(folder, _)| folder.to_string())
            .collect();
        Self {
            exports,
            ..Self::default()
        }
    }

    /// Whether a page is at the top of such a ZIP.
    pub fn exported(&self, page: &str) -> bool {
        page.rsplit_once('/')
            .is_some_and(|(folder, _)| self.exports.contains(folder))
    }

    /// Files in this folder are attachments even if their extension is that of a note.
    pub fn attachment(&self, path: &str) -> bool {
        let folder = path
            .rsplit_once('/')
            .and_then(|(dir, _)| dir.rsplit_once('/'));
        folder.is_some_and(|(root, name)| name == FILES && self.exports.contains(root))
    }

    /// Has this file ready for the notes. One that was not read, so that it is empty, or
    /// for which there is no room is only told of.
    pub fn add(&mut self, file: Source) {
        let at = self.files.len();
        let path = file.name.to_lowercase();
        self.names.entry(last(&path).into()).or_insert(at);
        self.paths.entry(path).or_insert(at);
        let had = file.chosen.map(|chosen| {
            let had = chosen.name.to_lowercase();
            self.beside.add(chosen.folder, had.clone(), at);
            had
        });
        let bytes = file.bytes.unwrap_or_default();
        let fits = !bytes.is_empty() && self.size + bytes.len() <= LARGEST;
        self.size += if fits { bytes.len() } else { 0 };
        self.files.push(One {
            name: file.name,
            had,
            bytes: fits.then_some(bytes),
            kept: None,
        });
    }

    /// Notes where a page was that was chosen by itself.
    pub fn page(&mut self, name: &Arc<str>, folder: usize) {
        self.pages.insert(name.clone(), folder);
    }

    /// The place of the file that a page names like this: beside itself, by the whole
    /// name, or as Obsidian does by the last part alone. A page chosen by itself means
    /// what was in its folder, and what several folders have by one name is not guessed at.
    fn find(&self, page: &str, target: &str) -> Option<usize> {
        if target.contains("://") {
            return None;
        }
        let folder = page.rsplit_once('/').map_or("", |(folder, _)| folder);
        if self.exports.contains(folder) {
            // The exporter writes a literal path, including any spaces and percent signs.
            let path = format!("{folder}/{target}").to_lowercase();
            let at = *self.paths.get(&path)?;
            self.files.get(at)?.bytes.as_ref()?;
            return Some(at);
        }
        let target = decoded(target).replace('\\', "/").to_lowercase();
        let beside = joined(&folder.to_lowercase(), &target);
        let beside = beside.and_then(|path| self.paths.get(&path));
        let whole = || self.paths.get(target.trim_start_matches('/'));
        let whole = beside.or_else(whole).copied();
        let name = last(&target).to_string();
        let any = || whole.or_else(|| self.names.get(&name).copied());
        let at = match self.pages.get(page) {
            None => any(),
            Some(&folder) => {
                let had = |at: &usize| self.files.get(*at)?.had.as_ref();
                let near = || self.beside.get(folder, &name).copied();
                let sure = |at: &usize| !had(at).is_some_and(|had| self.beside.apart(had));
                // A file of a folder that was chosen as a whole, by its path.
                let in_folder = whole.filter(|at| had(at).is_none());
                in_folder.or_else(near).or_else(|| any().filter(sure))
            }
        }?;
        self.files.get(at)?.bytes.as_ref()?;
        Some(at)
    }

    /// Whether there is such a file.
    pub fn has(&self, page: &str, target: &str) -> bool {
        self.find(page, target).is_some()
    }

    /// Stores the file that a page names like this, if there is one. Notes that name the
    /// same file have it together.
    pub fn take(
        &mut self,
        page: &str,
        target: &str,
        make: &mut dyn Maker,
    ) -> Result<Option<File>, Error> {
        let at = self.find(page, target);
        let Some(one) = at.and_then(|at| self.files.get_mut(at)) else {
            return Ok(None);
        };
        if one.kept.is_none() {
            let bytes = one.bytes.as_deref().unwrap_or_default();
            one.kept = Some(make.keep(&short(last(&one.name)), bytes)?);
        }
        Ok(one.kept.clone())
    }

    /// Tells of those that no note has; `used` are the files of the notes that are taken.
    pub fn tell(self, used: &HashSet<Id>, report: &mut Report) {
        let unused = |one: &One| one.kept.as_ref().is_none_or(|f| !used.contains(&f.id));
        for one in self.files.into_iter().filter(unused) {
            let end = one.name.rsplit_once('.').map(|(_, end)| end.to_lowercase());
            match end.as_deref() {
                Some("org" | "html" | "htm" | "docx" | "pdf" | "xlsx") => {
                    report.failed.push((one.name, "還不能匯入這種檔案"));
                }
                _ => report.left += 1,
            }
        }
    }
}

fn last(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, last)| last)
}

/// A name in a folder, without `.` and `..`; `None` if it leads out of all that was
/// chosen.
pub fn joined(folder: &str, target: &str) -> Option<String> {
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()?),
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// An address with what is written like `%20` as it is meant.
pub fn decoded(target: &str) -> String {
    let digit = |b: Option<&u8>| char::from(*b?).to_digit(16);
    let bytes = target.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(byte) = bytes.get(at) {
        let code = digit(bytes.get(at + 1)).zip(digit(bytes.get(at + 2)));
        match code.filter(|_| *byte == b'%') {
            Some((high, low)) => {
                out.push((high * 16 + low) as u8);
                at += 3;
            }
            None => {
                out.push(*byte);
                at += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| target.into())
}

/// The words of notes that could be the names of files, to read only those from a disk.
#[derive(Default)]
pub struct Mentioned {
    names: HashSet<String>,
    /// There is a note that could not be read here, so it may name any.
    any: bool,
}

/// What can be before or after a name, or in it.
const AROUND: &[char] = &[
    '(', ')', '[', ']', '<', '>', '|', '"', '/', '\\', '\n', '\r', '#',
];

impl Mentioned {
    /// Takes note of what is in the text of a note.
    pub fn read(&mut self, note: &[u8]) {
        let Ok(text) = std::str::from_utf8(note) else {
            self.any = true;
            return;
        };
        // A title may be after an address.
        let words = text.split(AROUND);
        let words =
            words.flat_map(|word| [word.trim(), word.split([' ', '\t']).next().unwrap_or("")]);
        for word in words.filter(|word| word.contains('.') && word.len() < 1024) {
            self.names.insert(end_of(&decoded(word)));
        }
    }

    /// Whether a file of this name may be meant. The end of it is enough, as it may be
    /// in pieces above.
    pub fn has(&self, name: &str) -> bool {
        self.any || self.names.contains(&end_of(last(name)))
    }
}

fn end_of(name: &str) -> String {
    let end = name.rsplit(AROUND).next().unwrap_or_default();
    end.trim().to_lowercase()
}
