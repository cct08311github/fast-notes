//! Notes from files of other programs, and from what this one wrote with
//! [`crate::export`]: Markdown as Logseq and Obsidian keep it, plain text, and JSON.
//!
//! Everything goes into the personal vault, in one step that can be taken back. A file
//! is foreign text: only what is known here becomes a mark, all else shows as it is
//! written (`docs/exports.md` section 4).

mod gather;
mod json;
mod markdown;
mod shown;

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use fastnotes_core::id::Id;
use fastnotes_core::syntax::{escape, Anchor, Document, MAX_BYTES, MAX_LINES};
use fastnotes_note::library::{folded, Change, SaveError};
use fastnotes_note::{File, Note, Object, Origin, MAX_ITEMS, MAX_NAME};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::NoteKind;

use crate::desk::Desk;
use crate::vaults::Home;

pub use gather::{gather, unpacked};

use markdown::Page;
use shown::Shown;

/// How many files are read at once.
const MANY: usize = 60_000;
/// And how large those with notes are together.
const LARGEST: usize = 128 << 20;

/// How many tags one import may make.
const MOST_TAGS: usize = 5_000;
/// How many characters of the name of a file the report tells.
const NAMED: usize = 200;
/// How long the list of files in the report may be.
const LISTED: usize = 1 << 20;

/// Why a file is not read.
const TOO_MANY: &str = "一次匯入太多，請分幾次";

/// A file as it was found.
pub struct Source {
    /// Its name, with the folders it is in below the chosen one, divided by `/`.
    pub name: Arc<str>,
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
    pub failed: Vec<(Arc<str>, &'static str)>,
    /// Pictures and other files that notes show and that stay where they are.
    pub left: usize,
    /// Tags that were not made, as there were too many.
    pub untagged: usize,
    /// The note that tells of the last two, if there is something to tell.
    pub note: Option<Id>,
}

/// One note, before the names in it are looked up.
struct Found {
    /// The file it is from.
    file: Arc<str>,
    /// What others call it: the name of the file.
    name: String,
    /// The id it had where this program wrote it. Here it gets one of its own, as a file
    /// may say anything.
    id: Option<Id>,
    note: Note,
    /// Names of tags of the whole note.
    tags: Vec<String>,
    body: Body,
}

enum Body {
    /// Text to be turned into that of a note.
    Page(Page),
    /// Text without a mark, already in `note`.
    Ready,
}

/// What the names in the files stand for.
struct Names {
    notes: HashMap<Vec<u16>, Id>,
    /// Notes by the id they had in a file of this program.
    ids: HashMap<Id, Id>,
    tags: HashMap<Vec<u16>, Id>,
    /// Lines that others refer to, by the id Logseq gave them.
    blocks: HashMap<String, (Id, Anchor)>,
    /// Tags that have to be made.
    new_tags: Vec<(Id, String)>,
    /// Names of tags there was no room for, in the order they came.
    refused: Vec<Vec<u16>>,
    /// The same, to find them by.
    refused_names: HashSet<Vec<u16>>,
    /// Files that notes may show.
    shown: Shown,
    /// How many files are shown that are not brought in.
    left: usize,
}

/// Makes what notes need besides their text.
trait Maker {
    /// An id for something new.
    fn id(&mut self) -> Result<Id, Error>;
    /// Stores a file for a note.
    fn keep(&mut self, name: &str, bytes: &[u8]) -> Result<File, Error>;
}

impl<D: Disk, C: Clock, R: Rng> Maker for Desk<D, C, R> {
    fn id(&mut self) -> Result<Id, Error> {
        self.note_id()
    }

    fn keep(&mut self, name: &str, bytes: &[u8]) -> Result<File, Error> {
        self.keep_file(name, bytes)
    }
}

impl Names {
    fn note(&self, name: &str) -> Option<Id> {
        if let Some(id) = Id::parse(name).and_then(|id| self.ids.get(&id)) {
            return Some(*id);
        }
        let last = || name.rsplit_once('/').map(|(_, last)| last);
        let whole = self.notes.get(&folded(name));
        whole.or_else(|| self.notes.get(&folded(last()?))).copied()
    }

    /// The tag of this name, made if there is none and there is room for one more.
    fn tag(&mut self, name: &str, make: &mut dyn Maker) -> Result<Option<Id>, Error> {
        let key = folded(name);
        if let Some(tag) = self.tags.get(&key) {
            return Ok(Some(*tag));
        }
        if self.new_tags.len() >= MOST_TAGS {
            if self.refused_names.insert(key.clone()) {
                self.refused.push(key);
            }
            return Ok(None);
        }
        let tag = make.id()?;
        self.tags.insert(key, tag);
        self.new_tags.push((tag, name.into()));
        Ok(Some(tag))
    }

    /// Takes back the tags of a note that is not taken, which are those after these.
    fn forget(&mut self, made: usize, refused: usize) {
        for (_, name) in self.new_tags.drain(made..) {
            self.tags.remove(&folded(&name));
        }
        for name in self.refused.drain(refused..) {
            self.refused_names.remove(&name);
        }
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
        let (files, shown) = opened(files, &mut report);
        let mut read_before = HashSet::new();
        let mut room = json::Room::default();
        for file in files {
            let bytes = match &file.bytes {
                Ok(bytes) => bytes,
                Err(why) => {
                    report.failed.push((file.name, why));
                    continue;
                }
            };
            // One that was chosen twice.
            let mut sum = DefaultHasher::new();
            bytes.hash(&mut sum);
            if !read_before.insert((file.name.clone(), sum.finish())) {
                report.known += 1;
                continue;
            }
            let read = match ending(&file.name) {
                "json" => json::read(&file, bytes, now, &mut room),
                end => match text(bytes, decode) {
                    Some(text) if text.len() > MAX_BYTES => Err("內容超過 4 MiB"),
                    Some(text) if too_many_lines(&text) => Err("行數太多"),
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
            ids: HashMap::new(),
            tags: HashMap::new(),
            blocks: HashMap::new(),
            new_tags: Vec::new(),
            refused: Vec::new(),
            refused_names: HashSet::new(),
            shown,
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
                    names.ids.insert(id, id);
                    if let Some(old) = Id::parse(&note.origin_note) {
                        names.ids.entry(old).or_insert(id);
                    } else if note.origin == Origin::Imported {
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
        let mut new: Vec<Found> = Vec::with_capacity(found.len());
        for one in found {
            let known = match one.id {
                Some(id) => names.ids.contains_key(&id) || !ids.insert(id),
                None => {
                    let (file, note) = (&*one.file, &one.note);
                    before.contains(&(file, note.title.as_str(), note.created_ms))
                }
            };
            match known {
                true => report.known += 1,
                false => new.push(one),
            }
        }

        let mut notes = Vec::with_capacity(new.len());
        for one in new {
            let id = self.note_id()?;
            if let Some(old) = one.id {
                names.ids.insert(old, id);
            }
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
            let (made, refused) = (names.new_tags.len(), names.refused.len());
            match one.body {
                Body::Page(page) => {
                    (note.text, note.files) = page.write(&file, &mut names, self)?;
                }
                Body::Ready => {}
            }
            if let Some(old) = one.id {
                note.origin_note = old.to_string();
            }
            if let NoteKind::Focus { goal, .. } = &mut note.kind {
                *goal = goal.and_then(|old| names.ids.get(&old).copied());
            }
            for tag in one.tags {
                let Some(tag) = names.tag(&tag, self)? else {
                    continue;
                };
                if !note.tags.contains(&tag) {
                    note.tags.push(tag);
                }
            }
            if Document::parse(note.text.clone()).is_err() {
                report.failed.push((file, "內容太長或清單太多層"));
                names.forget(made, refused);
                continue;
            }
            let object = Object::Note(Box::new(note));
            if object.to_bytes().is_err() {
                report.failed.push((file, "標題、標籤或內容太長"));
                names.forget(made, refused);
                continue;
            }
            report.added += 1;
            changes.push(Change::Put(id, object));
        }
        report.left += names.left;
        // One may have found room after a note that was not taken.
        let without = |name: &&Vec<u16>| !names.tags.contains_key(*name);
        report.untagged = names.refused.iter().filter(without).count();
        names.shown.tell(&mut report);
        if report.added > 0 {
            let tags = names.new_tags.into_iter();
            changes.extend(tags.map(|(id, name)| Change::Put(id, Object::Tag { name })));
        }
        let lacking = report.left > 0 || report.untagged > 0;
        if !report.failed.is_empty() || (lacking && report.added > 0) {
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
            "{left} 個圖片或附件沒有匯入（找不到、太大，或沒有筆記用到），請保留原來的資料夾。\n"
        ));
    }
    if report.untagged > 0 {
        let untagged = report.untagged;
        out.push_str(&format!("標籤太多，有 {untagged} 個沒有建立。\n"));
    }
    if !report.failed.is_empty() {
        out.push_str("\n## 沒有匯入的檔案\n");
        let most = out.len() + LISTED;
        let mut named = 0;
        for (name, why) in report.failed.iter().take(TOLD) {
            let mut short: String = name.chars().take(NAMED).collect();
            if short.len() < name.len() {
                short.push('…');
            }
            let name = escape("- ", &short.replace(['\n', '\r'], " "));
            let line = format!("- {name}：{why}\n");
            if out.len() + line.len() > most {
                break;
            }
            out.push_str(&line);
            named += 1;
        }
        if let Some(more @ 1..) = report.failed.len().checked_sub(named) {
            out.push_str(&format!("- 還有 {more} 個\n"));
        }
    }
    out
}

/// Whether a text has far more lines than a note may, so that it is not worth reading.
fn too_many_lines(text: &str) -> bool {
    let ends = text.bytes().filter(|b| matches!(b, b'\n' | b'\r')).count();
    ends - text.matches("\r\n").count() > 2 * MAX_LINES
}

/// The files that may be notes, and the others.
fn opened(files: Vec<Source>, report: &mut Report) -> (Vec<Source>, Shown) {
    let mut room = LARGEST;
    let mut out: Vec<Source> = Vec::new();
    let mut shown = Shown::default();
    for file in files {
        if skipped(&file.name) {
            continue;
        }
        let size = match &file.bytes {
            Ok(bytes) => bytes.len(),
            Err(why) => {
                report.failed.push((file.name, why));
                continue;
            }
        };
        match ending(&file.name) {
            "md" | "markdown" | "txt" | "json" => {}
            // What Logseq keeps about itself.
            "edn" | "css" | "js" | "org" if format!("/{}", file.name).contains("/logseq/") => {
                continue
            }
            _ => {
                shown.add(file);
                continue;
            }
        }
        match room.checked_sub(size) {
            Some(left) if out.len() < MANY => {
                room = left;
                out.push(file);
            }
            _ => report.failed.push((file.name, TOO_MANY)),
        }
    }
    (out, shown)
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
        "md", "markdown", "txt", "json", "zip", "edn", "css", "js", "org",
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
    note.origin_note = file.name.to_string();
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
