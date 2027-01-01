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
use shown::{Beside, Shown};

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

/// Why a note is not taken whose links would take too much room as titles.
const TOO_WIDE: &str = "連結換成標題後內容太多，請分幾次匯入";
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
    /// For a file that was chosen by itself.
    pub chosen: Option<Chosen>,
}

/// Which of the files chosen by themselves were in one folder, and what each was called
/// there. Only to find what was beside a note: never shown or stored.
pub struct Chosen {
    /// A number for the folder.
    pub folder: usize,
    /// What the file was called.
    pub name: Arc<str>,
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
    /// Tags and other names of notes that had more of them than a note may.
    pub cut: usize,
    /// Notes that were taken in before from a file that now says something else.
    pub changed: usize,
    /// Notes that were taken in before from a file that only has another time now.
    pub retimed: usize,
    /// Notes of files that were taken in before, when not enough was kept to tell
    /// whether they say the same.
    pub unchecked: usize,
    /// The note that tells of what is above, if there is something to tell.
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
    /// How many tags and other names did not fit.
    cut: usize,
    /// The file was taken in before and said something else then.
    changed: bool,
    /// The file was taken in before and only had another time then.
    retimed: bool,
    /// The file was taken in before, and what it said then is not known.
    unchecked: bool,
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
    /// Notes that are brought in, by where their file is, without its end.
    paths: HashMap<Vec<u16>, Id>,
    /// Names that files in more than one folder have.
    twice: HashSet<Vec<u16>>,
    /// Titles of notes that are not taken, by the id they had in a file of this program.
    gone: HashMap<Id, String>,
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
    /// For notes of files chosen by themselves: the folder and name of each file.
    chosen: HashMap<Arc<str>, (usize, Arc<str>)>,
    /// Those notes by where they were, and the name that each had there.
    beside: Beside<Vec<u16>, Id>,
    had: HashMap<Id, Vec<u16>>,
    /// How many files are shown that are not brought in.
    left: usize,
    /// How much all that names add to the texts may still be.
    room: json::Room,
    /// What the text that is being written has used of it, and whether that was not
    /// enough.
    used: usize,
    over: bool,
}

/// The text of a page, the files it shows, what it used of the room for names, and why
/// its note is not taken for that.
type Text = (String, Vec<File>, usize, Option<&'static str>);

/// What the notes that were there before are called.
struct Before {
    notes: HashMap<Vec<u16>, Id>,
    ids: HashMap<Id, Id>,
}

/// Why a note with this text cannot be stored.
fn unfit(note: &Note) -> Option<&'static str> {
    if Document::parse(note.text.clone()).is_err() {
        return Some("內容太長或清單太多層");
    }
    let object = Object::Note(Box::new(note.clone()));
    object.to_bytes().is_err().then_some("標題、標籤或內容太長")
}

/// The ids in the marks of a text that begin like `n:` or `t:`.
fn marked<'a>(text: &'a str, start: &'a str) -> impl Iterator<Item = Id> + 'a {
    let ids = text.match_indices(start);
    ids.filter_map(|(at, _)| Id::parse(text.get(at + 2..at + 34)?))
}

/// A sum of what is in a file that stays the same from one version to the next (FNV-1a).
fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |sum, byte| {
        (sum ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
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
    /// The note that the file `page` names like this: by id, by where the file is, seen
    /// from the page or from the top, by name, or by the last part of it alone if only
    /// one file has that.
    fn note(&self, page: &str, name: &str) -> Option<Id> {
        if let Some(id) = Id::parse(name).and_then(|id| self.ids.get(&id)) {
            return Some(*id);
        }
        let folder = page.rsplit_once('/').map_or("", |(folder, _)| folder);
        let path = name.strip_suffix(".md").unwrap_or(name);
        let beside = shown::joined(folder, path).and_then(|path| self.paths.get(&folded(&path)));
        let whole = beside.or_else(|| self.paths.get(&folded(path.trim_start_matches('/'))));
        let last = || {
            let (_, last) = name.rsplit_once('/')?;
            let key = folded(last);
            self.notes.get(&key).filter(|_| !self.twice.contains(&key))
        };
        let any = || {
            let found = whole.or_else(|| self.notes.get(&folded(name)));
            found.or_else(last).copied()
        };
        let Some((folder, _)) = self.chosen.get(page) else {
            return any();
        };
        // A page chosen by itself means what was beside it, unless it names a folder that
        // is there. What several folders have by one name is not guessed at.
        let keys = [
            folded(path),
            folded(path.rsplit('/').next().unwrap_or(path)),
        ];
        let in_folder = whole.filter(|id| path.contains('/') && !self.had.contains_key(id));
        let near = || keys.iter().find_map(|key| self.beside.get(*folder, key));
        let sure = |id: &Id| {
            let had = self.had.get(id);
            !had.is_some_and(|had| keys.contains(had) && self.beside.apart(had))
        };
        let found = in_folder.or_else(near).copied();
        found.or_else(|| any().filter(sure))
    }

    /// The title of the note of this id in a file of this program, if it is not taken.
    fn lost(&self, name: &str) -> Option<String> {
        self.gone.get(&Id::parse(name)?).cloned()
    }

    /// Learns what the new notes are called, but for those that are not taken. Links name
    /// files, else titles, else other names, whichever file comes first.
    fn register(&mut self, before: &Before, notes: &[(Id, Found)], rejected: &HashSet<Id>) {
        self.notes.clone_from(&before.notes);
        self.ids.clone_from(&before.ids);
        self.paths.clear();
        self.twice.clear();
        self.blocks.clear();
        self.gone.clear();
        self.beside = Beside::default();
        self.had.clear();
        let taken = || notes.iter().rev().filter(|(id, _)| !rejected.contains(id));
        for (id, one) in notes {
            if let Some(old) = one.id {
                if rejected.contains(id) {
                    self.gone.insert(old, one.note.title.clone());
                } else {
                    self.ids.insert(old, *id);
                }
            }
        }
        for (id, one) in taken() {
            for name in &one.note.aliases {
                self.notes.insert(folded(name), *id);
            }
        }
        for (id, one) in taken() {
            self.notes.insert(folded(&one.note.title), *id);
        }
        let mut stems = HashSet::new();
        for (id, one) in taken() {
            self.notes.insert(folded(&one.name), *id);
            if !stems.insert(folded(&one.name)) {
                self.twice.insert(folded(&one.name));
            }
            // One file of JSON has many notes, which are not called after it.
            if let Some((folder, file)) = self.chosen.get(&one.file) {
                if ending(&one.file) != "json" {
                    let had = folded(&markdown::called(file).0);
                    self.beside.add(*folder, had.clone(), *id);
                    self.had.insert(*id, had);
                }
            }
            if let Body::Page(page) = &one.body {
                self.blocks
                    .extend(page.blocks().map(|(block, name)| (block, (*id, name))));
            }
        }
        // Also without the folders that were chosen or packed; a whole path goes first.
        for gone in (0..3).rev() {
            // One file of JSON has many notes, which are not called after it.
            for (id, one) in taken().filter(|(_, one)| ending(&one.file) != "json") {
                let path = one
                    .file
                    .rsplit_once('.')
                    .map_or(&*one.file, |(path, _)| path);
                let path = path.splitn(gone + 1, '/').nth(gone);
                if let Some(path) = path {
                    self.paths.insert(folded(path), *id);
                }
            }
        }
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

    /// Writes the text of a page. Gives also what that used of the room for names, or
    /// why the note is not taken, with the room as it was before.
    fn write(&mut self, page: &Page, file: &str, make: &mut dyn Maker) -> Result<Text, Error> {
        (self.used, self.over) = (0, false);
        let (text, files) = page.write(file, self, make)?;
        let why = self.over.then_some(TOO_WIDE);
        Ok((text, files, self.used, why))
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
        self.import_in(files, decode, json::Room::default())
    }

    /// [`Desk::import`] with less room for the names that are written out.
    #[cfg(feature = "test-hooks")]
    pub fn import_within(
        &mut self,
        files: Vec<Source>,
        decode: &dyn Fn(&[u8]) -> Option<String>,
        room: usize,
    ) -> Result<Report, SaveError> {
        self.import_in(files, decode, json::Room::of(room))
    }

    /// Makes a note say that it is from this, as earlier versions wrote it.
    #[cfg(feature = "test-hooks")]
    pub fn set_origin_note(&mut self, id: Id, origin: &str) {
        let Some(mut note) = self.vaults().note(id).cloned() else {
            return;
        };
        note.origin_note = origin.into();
        let _ = self.store(Home::Mine, id, Object::Note(Box::new(note)));
    }

    fn import_in(
        &mut self,
        files: Vec<Source>,
        decode: &dyn Fn(&[u8]) -> Option<String>,
        mut room: json::Room,
    ) -> Result<Report, SaveError> {
        if self.unsaved() {
            return Err(Error::new(ErrorKind::Cancelled).into());
        }
        let mut report = Report::default();
        let mut found = Vec::new();
        let now = self.now_ms();
        let (files, shown) = opened(files, &mut report);
        let of = |file: &Source| {
            let chosen = file.chosen.as_ref()?;
            Some((file.name.clone(), (chosen.folder, chosen.name.clone())))
        };
        let chosen = files.iter().filter_map(of).collect();
        let mut read_before = HashSet::new();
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
                Ok(mut notes) => {
                    // Those without an id are known again by their file and what it says.
                    for one in notes.iter_mut().filter(|one| one.id.is_none()) {
                        let sum = digest(bytes);
                        one.note.origin_note = format!("{}\n{sum:016x}", one.file);
                    }
                    found.extend(notes);
                }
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
            paths: HashMap::new(),
            twice: HashSet::new(),
            gone: HashMap::new(),
            ids: HashMap::new(),
            tags: HashMap::new(),
            blocks: HashMap::new(),
            new_tags: Vec::new(),
            refused: Vec::new(),
            refused_names: HashSet::new(),
            shown,
            chosen,
            beside: Beside::default(),
            had: HashMap::new(),
            left: 0,
            room,
            used: 0,
            over: false,
        };
        let mut was = Before {
            notes: HashMap::new(),
            ids: HashMap::new(),
        };
        // The time is part of it, as a file may be another by the same name, or changed.
        let mut before: HashSet<(&str, &str, u64)> = HashSet::new();
        // With the sum of what it said, but not the time.
        let mut summed: HashSet<(&str, &str)> = HashSet::new();
        // By file and title alone, as the time changes with what a file says.
        let mut named: HashSet<(&str, &str)> = HashSet::new();
        // Those of which not even a sum of what they said was kept.
        let mut unsummed: HashSet<(&str, &str)> = HashSet::new();
        for (id, object) in here {
            match object {
                Object::Note(note) => {
                    for name in std::iter::once(&note.title).chain(&note.aliases) {
                        was.notes.entry(folded(name)).or_insert(id);
                    }
                    was.ids.insert(id, id);
                    if let Some(old) = Id::parse(&note.origin_note) {
                        was.ids.entry(old).or_insert(id);
                    } else if note.origin == Origin::Imported {
                        let origin: &str = &note.origin_note;
                        before.insert((origin, &note.title, note.created_ms));
                        match origin.rsplit_once('\n') {
                            Some((file, _)) => {
                                summed.insert((origin, &note.title));
                                named.insert((file, &note.title))
                            }
                            None => unsummed.insert((origin, &note.title)),
                        };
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
        for mut one in found {
            let known = match one.id {
                Some(id) => was.ids.contains_key(&id) || !ids.insert(id),
                None => {
                    let (title, made) = (one.note.title.as_str(), one.note.created_ms);
                    let known = before.contains(&(&*one.note.origin_note, title, made));
                    let name = (&*one.file, title);
                    one.retimed = !known && summed.contains(&(&*one.note.origin_note, title));
                    let other = !known && !one.retimed;
                    one.changed = other && named.contains(&name);
                    one.unchecked = other && !one.changed && unsummed.contains(&name);
                    known
                }
            };
            match known {
                true => report.known += 1,
                false => new.push(one),
            }
        }

        let mut notes = Vec::with_capacity(new.len());
        for one in new {
            notes.push((self.note_id()?, one));
        }
        let mut rejected = HashSet::new();
        names.register(&was, &notes, &rejected);

        // Each note as it is to be stored, with the other new notes that it leads to.
        // With that, the files it shows that are not there and the room it used.
        type Written = Option<(Note, Vec<Id>, usize, usize)>;
        let mut written: Vec<Written> = Vec::with_capacity(notes.len());
        let new_ids: HashSet<Id> = notes.iter().map(|(id, _)| *id).collect();
        let leads = |text: &str| -> Vec<Id> {
            let ids = marked(text, "n:").filter(|id| new_ids.contains(id));
            ids.collect()
        };
        for (id, one) in &notes {
            let mut note = one.note.clone();
            let (made, refused) = (names.new_tags.len(), names.refused.len());
            let left = names.left;
            let (mut used, mut wide) = (0, None);
            if let Body::Page(page) = &one.body {
                (note.text, note.files, used, wide) = names.write(page, &one.file, self)?;
            }
            if let Some(old) = one.id {
                note.origin_note = old.to_string();
            }
            if let NoteKind::Focus { goal, .. } = &mut note.kind {
                *goal = goal.and_then(|old| names.ids.get(&old).copied());
            }
            for tag in &one.tags {
                let Some(tag) = names.tag(tag, self)? else {
                    continue;
                };
                if !note.tags.contains(&tag) {
                    note.tags.push(tag);
                }
            }
            if let Some(why) = wide.or_else(|| unfit(&note)) {
                report.failed.push((one.file.clone(), why));
                names.room.put_back(used);
                names.forget(made, refused);
                rejected.insert(*id);
                written.push(None);
                continue;
            }
            let to = leads(&note.text);
            written.push(Some((note, to, names.left - left, used)));
        }
        // A link to a note that is not taken has to be the words it was again. That makes
        // a text longer, so another may no longer fit.
        let mut lost = rejected.clone();
        while !lost.is_empty() {
            names.register(&was, &notes, &rejected);
            let gone = std::mem::take(&mut lost);
            for ((id, one), place) in notes.iter().zip(&mut written) {
                let Some((note, to, left, used)) = place else {
                    continue;
                };
                if !to.iter().any(|to| gone.contains(to)) {
                    continue;
                }
                let mut wide = None;
                if let Body::Page(page) = &one.body {
                    names.left -= *left;
                    let before = names.left;
                    names.room.put_back(*used);
                    (note.text, note.files, *used, wide) = names.write(page, &one.file, self)?;
                    *left = names.left - before;
                }
                *to = leads(&note.text);
                if let Some(why) = wide.or_else(|| unfit(note)) {
                    report.failed.push((one.file.clone(), why));
                    names.room.put_back(*used);
                    rejected.insert(*id);
                    lost.insert(*id);
                    *place = None;
                }
            }
        }

        let mut changes = Vec::with_capacity(notes.len());
        let (mut tags, mut files) = (HashSet::new(), HashSet::new());
        for ((id, one), place) in notes.iter().zip(written) {
            let Some((mut note, ..)) = place else {
                continue;
            };
            if let NoteKind::Focus { goal, .. } = &mut note.kind {
                *goal = goal.filter(|goal| !rejected.contains(goal));
            }
            tags.extend(marked(&note.text, "t:"));
            tags.extend(note.tags.iter().copied());
            files.extend(note.files.iter().map(|file| file.id));
            report.added += 1;
            report.cut += one.cut;
            report.changed += usize::from(one.changed);
            report.retimed += usize::from(one.retimed);
            report.unchecked += usize::from(one.unchecked);
            changes.push(Change::Put(*id, Object::Note(Box::new(note))));
        }
        report.left += names.left;
        // One may have found room after a note that was not taken.
        let without = |name: &&Vec<u16>| !names.tags.contains_key(*name);
        report.untagged = names.refused.iter().filter(without).count();
        names.shown.tell(&files, &mut report);
        // Only those that a note which is taken has.
        let made = names.new_tags.into_iter();
        let made = made.filter(|(id, _)| tags.contains(id));
        changes.extend(made.map(|(id, name)| Change::Put(id, Object::Tag { name })));
        let doubted = report.changed + report.retimed + report.unchecked;
        let lacking = report.left > 0 || report.untagged > 0 || report.cut > 0 || doubted > 0;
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
    if report.changed > 0 {
        let changed = report.changed;
        out.push_str(&format!(
            "{changed} 則和以前匯入的檔案同名但內容不同，另外匯入了一則，舊的沒有改動。\n"
        ));
    }
    if report.retimed > 0 {
        let retimed = report.retimed;
        out.push_str(&format!(
            "{retimed} 則內容和以前匯入的相同，只有檔案時間不同，另外匯入了一則，舊的沒有改動。\n"
        ));
    }
    if report.unchecked > 0 {
        let unchecked = report.unchecked;
        out.push_str(&format!(
            "{unchecked} 則以前的版本匯入過，無法比對內容，另外匯入了一則，舊的沒有改動。\n"
        ));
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
    if report.cut > 0 {
        let cut = report.cut;
        out.push_str(&format!(
            "有 {cut} 個標籤或別名超過一則筆記的上限，沒有帶入，請到原來的檔案查看。\n"
        ));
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
    let mut shown = Shown::for_import(&files);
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
            "md" | "markdown" | "txt" | "json" if !shown.attachment(&file.name) => {}
            // What Logseq keeps about itself.
            "edn" | "css" | "js" | "org" if format!("/{}", file.name).contains("/logseq/") => {
                continue
            }
            _ => {
                shown.add(file);
                continue;
            }
        }
        if let Some(chosen) = &file.chosen {
            shown.page(&file.name, chosen.folder);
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

/// Whether a file is in a folder that other programs keep for themselves. What the user
/// chose by name, the first part, is taken however it is called.
fn skipped(name: &str) -> bool {
    name.split('/')
        .skip(1)
        .any(|part| part.starts_with('.') || part == "__MACOSX")
        || ["logseq/bak/", "logseq/.recycle/", "logseq/version-files/"]
            .iter()
            .any(|folder| name.contains(folder))
}

/// The name of a copy kept aside, if the user chose that file itself, is that of what
/// it is a copy of.
fn unbacked(name: &str) -> &str {
    let copy = name
        .len()
        .checked_sub(4)
        .and_then(|at| name.split_at_checked(at));
    match copy {
        Some((rest, end)) if end.eq_ignore_ascii_case(".bak") && !name.contains('/') => rest,
        _ => name,
    }
}

/// The end of a name after the last point, in small letters if it is known here.
fn ending(name: &str) -> &'static str {
    let name = unbacked(name);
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
    let name = unbacked(name);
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
    let name = name.replace(['\n', '\r', '\t'], " ");
    let name = name.trim();
    let mut end = name.len().min(MAX_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.get(..end).unwrap_or_default().into()
}

/// Names that are not empty, as many as a note may have, and how many more there were.
fn limited(names: impl IntoIterator<Item = String>) -> (Vec<String>, usize) {
    let names = names.into_iter().map(|name| short(&name));
    let mut names = names.filter(|name| !name.is_empty());
    let taken = names.by_ref().take(MAX_ITEMS / 2).collect();
    (taken, names.count())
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
        cut: 0,
        changed: false,
        retimed: false,
        unchecked: false,
        body: Body::Ready,
    }
}
