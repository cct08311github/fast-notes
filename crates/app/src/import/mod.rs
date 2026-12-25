//! Notes from files of other programs, and from what this one wrote with
//! [`crate::export`]: Markdown as Logseq and Obsidian keep it, plain text, and JSON.
//!
//! Everything goes into the personal vault, in one step that can be taken back. A file
//! is foreign text: only what is known here becomes a mark, all else shows as it is
//! written (`docs/exports.md` section 4).

mod gather;
mod json;
mod markdown;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use fastnotes_core::id::Id;
use fastnotes_core::syntax::{escape, Anchor, Document, MAX_BYTES};
use fastnotes_note::library::{folded, Change, SaveError};
use fastnotes_note::{Note, Object, Origin, MAX_ITEMS, MAX_NAME};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};

use crate::desk::Desk;
use crate::export::{unpack_any, Room};

use crate::vaults::Home;

pub use gather::gather;

use markdown::Page;

/// How many files are read at once.
const MANY: usize = 60_000;
/// And how large they are together.
const LARGEST: usize = 128 << 20;

/// A file as it was found.
pub struct Source {
    /// Its name, with the folders it is in below the chosen one, divided by `/`.
    pub name: String,
    /// When it was last changed, in UTC milliseconds.
    pub changed_ms: Option<u64>,
    /// What is in it, or why that is not known.
    pub bytes: Result<Vec<u8>, &'static str>,
}

/// What came of it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// How many notes there are now that were not there before.
    pub added: usize,
    /// How many were there already.
    pub known: usize,
    /// Files that were not taken, and why.
    pub failed: Vec<(String, &'static str)>,
    /// Pictures and other files that notes show and that stay where they are.
    pub left: usize,
    /// The note that tells of the last two, if there is something to tell.
    pub note: Option<Id>,
}

/// One note, before the names in it are looked up.
struct Found {
    /// The file it is from.
    file: String,
    /// What others call it: the name of the file.
    name: String,
    /// The id it had, if it is from here.
    id: Option<Id>,
    note: Note,
    /// Names of tags of the whole note.
    tags: Vec<String>,
    body: Body,
}

enum Body {
    /// Text to be turned into that of a note.
    Page(Page),
    /// The text of a note, already in `note`, with the names of the tags in it.
    Native(Rc<HashMap<Id, String>>),
    /// The same with no mark in it.
    Ready,
}

/// What the names in the files stand for.
struct Names {
    notes: HashMap<Vec<u16>, Id>,
    tags: HashMap<Vec<u16>, Id>,
    /// Lines that others refer to, by the id Logseq gave them.
    blocks: HashMap<String, (Id, Anchor)>,
    /// Tags that have to be made.
    new_tags: Vec<(Id, String)>,
    /// How many files are shown that are not brought in.
    left: usize,
}

impl Names {
    fn note(&self, name: &str) -> Option<Id> {
        let last = || name.rsplit_once('/').map(|(_, last)| last);
        let whole = self.notes.get(&folded(name));
        whole.or_else(|| self.notes.get(&folded(last()?))).copied()
    }

    /// The tag of this name, made if there is none.
    fn tag(&mut self, name: &str, id: &mut dyn FnMut() -> Result<Id, Error>) -> Result<Id, Error> {
        if let Some(tag) = self.tags.get(&folded(name)) {
            return Ok(*tag);
        }
        let tag = id()?;
        self.tags.insert(folded(name), tag);
        self.new_tags.push((tag, name.into()));
        Ok(tag)
    }
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// Takes in the notes of these files. `decode` reads text that is not Unicode.
    /// Nothing may wait to be stored; [`Desk::undo`] takes all of it back.
    pub fn import(
        &mut self,
        files: Vec<Source>,
        decode: &dyn Fn(&[u8]) -> Option<String>,
    ) -> Result<Report, SaveError> {
        if self.unsaved() {
            return Err(Error::new(ErrorKind::Cancelled).into());
        }
        let mut report = Report::default();
        let mut found = Vec::new();
        let now = self.now_ms();
        for file in opened(files, &mut report) {
            let bytes = match &file.bytes {
                Ok(bytes) => bytes,
                Err(why) => {
                    report.failed.push((file.name, why));
                    continue;
                }
            };
            let read = match ending(&file.name) {
                "json" => json::read(&file, bytes, now),
                end => match text(bytes, decode) {
                    Some(text) if text.len() > MAX_BYTES => Err("內容超過 4 MiB"),
                    Some(text) if end == "txt" => Ok(vec![plain(&file, &text, now)]),
                    Some(text) => Ok(vec![markdown::read(&file, &text, now)]),
                    None => Err("看不懂檔案的編碼，請另存為 UTF-8"),
                },
            };
            match read {
                Ok(notes) => found.extend(notes),
                Err(why) => report.failed.push((file.name, why)),
            }
        }

        // What is there already, by its id or because it was taken in before.
        let vaults = self.vaults();
        let here = vaults
            .objects()
            .filter(|(id, _)| vaults.home(*id) == Some(Home::Mine));
        let mut names = Names {
            notes: HashMap::new(),
            tags: HashMap::new(),
            blocks: HashMap::new(),
            new_tags: Vec::new(),
            left: 0,
        };
        // The time is part of it, as a file may be another by the same name, or changed.
        let mut before: HashSet<(&str, &str, u64)> = HashSet::new();
        for (id, object) in here {
            match object {
                Object::Note(note) => {
                    for name in std::iter::once(&note.title).chain(&note.aliases) {
                        names.notes.entry(folded(name)).or_insert(id);
                    }
                    if note.origin == Origin::Imported {
                        before.insert((&note.origin_note, &note.title, note.created_ms));
                    }
                }
                Object::Tag { name } => {
                    names.tags.entry(folded(name)).or_insert(id);
                }
                _ => {}
            }
        }
        let mut ids = HashSet::new();
        let mut new: Vec<(Option<Id>, Found)> = Vec::with_capacity(found.len());
        for one in found {
            let known = match one.id {
                Some(id) => vaults.home(id).is_some() || !ids.insert(id),
                None => {
                    let (file, note) = (one.file.as_str(), &one.note);
                    before.contains(&(file, note.title.as_str(), note.created_ms))
                }
            };
            match known {
                true => report.known += 1,
                false => new.push((one.id, one)),
            }
        }

        let mut notes = Vec::with_capacity(new.len());
        for (id, one) in new {
            let id = match id {
                Some(id) => id,
                None => self.note_id()?,
            };
            notes.push((id, one));
        }
        // Links name files, else titles, else other names, whichever file comes first.
        for (id, one) in notes.iter().rev() {
            for name in &one.note.aliases {
                names.notes.insert(folded(name), *id);
            }
        }
        for (id, one) in notes.iter().rev() {
            names.notes.insert(folded(&one.note.title), *id);
        }
        for (id, one) in notes.iter().rev() {
            names.notes.insert(folded(&one.name), *id);
            if let Body::Page(page) = &one.body {
                names
                    .blocks
                    .extend(page.blocks().map(|(block, name)| (block, (*id, name))));
            }
        }

        let mut changes = Vec::with_capacity(notes.len());
        for (id, one) in notes {
            let (file, mut note) = (one.file, one.note);
            let mut new_id = || self.note_id();
            match one.body {
                Body::Page(page) => note.text = page.write(&mut names, &mut new_id)?,
                Body::Native(tags) => {
                    note.text = json::own(&note.text, &tags, &mut names, &mut new_id)?;
                }
                Body::Ready => {}
            }
            for tag in one.tags {
                let tag = names.tag(&tag, &mut new_id)?;
                if !note.tags.contains(&tag) {
                    note.tags.push(tag);
                }
            }
            if Document::parse(note.text.clone()).is_err() {
                report.failed.push((file, "內容太長或清單太多層"));
                continue;
            }
            let object = Object::Note(Box::new(note));
            if object.to_bytes().is_err() {
                report.failed.push((file, "標題、標籤或內容太長"));
                continue;
            }
            report.added += 1;
            changes.push(Change::Put(id, object));
        }
        report.left += names.left;
        if report.added > 0 {
            let tags = names.new_tags.into_iter();
            changes.extend(tags.map(|(id, name)| Change::Put(id, Object::Tag { name })));
        }
        if !report.failed.is_empty() || (report.left > 0 && report.added > 0) {
            let id = self.note_id()?;
            let mut note = Note::new(now);
            note.title = match self.today() {
                Some(day) => format!("匯入報告 {day}"),
                None => "匯入報告".into(),
            };
            note.text = told(&report);
            report.note = Some(id);
            changes.push(Change::Put(id, Object::Note(Box::new(note))));
        }
        if !changes.is_empty() {
            self.steps(Home::Mine, changes)?;
        }
        Ok(report)
    }
}

/// What the user should know about it, as the text of a note.
fn told(report: &Report) -> String {
    /// How many files are named.
    const TOLD: usize = 5_000;
    let mut out = format!("匯入了 {} 則筆記。\n", report.added);
    if report.known > 0 {
        out.push_str(&format!("{} 則已經有，沒有再匯入。\n", report.known));
    }
    if report.left > 0 {
        let left = report.left;
        out.push_str(&format!(
            "{left} 個圖片或附件沒有匯入，請保留原來的資料夾。\n"
        ));
    }
    if !report.failed.is_empty() {
        out.push_str("\n## 沒有匯入的檔案\n");
        for (name, why) in report.failed.iter().take(TOLD) {
            let name = escape("- ", &name.replace(['\n', '\r'], " "));
            out.push_str(&format!("- {name}：{why}\n"));
        }
        if let Some(more @ 1..) = report.failed.len().checked_sub(TOLD) {
            out.push_str(&format!("- 還有 {more} 個\n"));
        }
    }
    out
}

/// The files that may be notes, also those that are packed into one.
fn opened(files: Vec<Source>, report: &mut Report) -> Vec<Source> {
    let mut room = LARGEST;
    let mut out: Vec<Source> = Vec::new();
    let mut take = |file: Source, report: &mut Report| {
        if skipped(&file.name) {
            return;
        }
        let size = match &file.bytes {
            Ok(bytes) => bytes.len(),
            Err(why) => return report.failed.push((file.name, why)),
        };
        match ending(&file.name) {
            "md" | "markdown" | "txt" | "json" => {}
            // What Logseq keeps about itself.
            "edn" | "css" | "js" | "org" if format!("/{}", file.name).contains("/logseq/") => {
                return
            }
            "org" | "html" | "htm" | "docx" | "pdf" | "xlsx" => {
                report.failed.push((file.name, "還不能匯入這種檔案"));
                return;
            }
            _ => {
                report.left += 1;
                return;
            }
        }
        match room.checked_sub(size) {
            Some(left) if out.len() < MANY => {
                room = left;
                out.push(file);
            }
            _ => report.failed.push((file.name, "一次匯入太多，請分幾次")),
        }
    };
    for file in files {
        let bytes = match &file.bytes {
            Ok(bytes) if ending(&file.name) == "zip" => bytes,
            _ => {
                take(file, report);
                continue;
            }
        };
        let limits = Room {
            files: MANY,
            bytes: LARGEST,
        };
        match unpack_any(bytes, &limits) {
            Some(packed) => {
                for (name, bytes) in packed {
                    if !name.ends_with('/') {
                        let changed_ms = file.changed_ms;
                        let bytes = Ok(bytes);
                        let packed = Source {
                            name,
                            changed_ms,
                            bytes,
                        };
                        take(packed, report);
                    }
                }
            }
            None => report
                .failed
                .push((file.name, "這個 ZIP 讀不出來，或內容太多")),
        }
    }
    out
}

/// Whether there may be notes in files with this [`ending`].
fn notes_in(ending: &str) -> bool {
    ["md", "markdown", "txt", "json", "zip"].contains(&ending)
}

/// Whether a file is in a folder that other programs keep for themselves.
fn skipped(name: &str) -> bool {
    let mut parts = name.split('/').rev();
    let file = parts.next().unwrap_or_default();
    file.starts_with('.')
        || parts.any(|part| part.starts_with('.') || part == "__MACOSX")
        || ["logseq/bak/", "logseq/.recycle/", "logseq/version-files/"]
            .iter()
            .any(|folder| name.contains(folder))
}

/// The end of a name after the last point, in small letters if it is known here.
fn ending(name: &str) -> &'static str {
    let end = name.rsplit_once('.').map_or("", |(_, end)| end);
    let known = [
        "md", "markdown", "txt", "json", "zip", "edn", "css", "js", "org", "html", "htm", "docx",
        "pdf", "xlsx",
    ];
    let same = known
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(end));
    same.unwrap_or("")
}

/// The name of a file without its folders and its end.
fn stem(name: &str) -> &str {
    let file = name.rsplit_once('/').map_or(name, |(_, file)| file);
    file.rsplit_once('.').map_or(file, |(stem, _)| stem)
}

/// The text of a file, whatever Unicode it is in, or as `decode` reads it.
fn text(bytes: &[u8], decode: &dyn Fn(&[u8]) -> Option<String>) -> Option<String> {
    let wide = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units = bytes.chunks(2).map(|two| two.try_into().map(unit));
        let units: Vec<u16> = units.collect::<Result<_, _>>().ok()?;
        String::from_utf16(&units).ok()
    };
    let text = match bytes {
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8(rest.to_vec()).ok()?,
        [0xff, 0xfe, rest @ ..] => wide(rest, u16::from_le_bytes)?,
        [0xfe, 0xff, rest @ ..] => wide(rest, u16::from_be_bytes)?,
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => text.into(),
            Err(_) => decode(bytes)?,
        },
    };
    // No text has this, so it is something else.
    (!text.contains('\0')).then(|| text.replace("\r\n", "\n").replace('\r', "\n"))
}

/// A note that does not say yet what it is.
fn blank(file: &Source, title: &str, now: u64) -> Note {
    let mut note = Note::new(file.changed_ms.unwrap_or(now));
    note.title = short(title);
    note.origin = Origin::Imported;
    note.origin_note = file.name.clone();
    note
}

/// A name on one line, as long as one may be.
fn short(name: &str) -> String {
    let name = name.replace(['\n', '\t'], " ");
    let name = name.trim();
    let mut end = name.len().min(MAX_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.get(..end).unwrap_or_default().into()
}

/// Names that are not empty, as many as a note may have.
fn several(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let names = names.into_iter().map(|name| short(&name));
    names
        .filter(|name| !name.is_empty())
        .take(MAX_ITEMS / 2)
        .collect()
}

fn plain(file: &Source, text: &str, now: u64) -> Found {
    let mut note = blank(file, stem(&file.name), now);
    note.text = escape("", text.trim_end());
    Found {
        file: file.name.clone(),
        name: note.title.clone(),
        id: None,
        note,
        tags: Vec::new(),
        body: Body::Ready,
    }
}
