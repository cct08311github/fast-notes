//! What the encrypted store holds as the content of an object: notes, tags,
//! templates and where a merged object went (`docs/format.md` §6, §15.9), and
//! [`library::Library`], the personal vault as the windows use it.
//!
//! There is exactly one way to write a value. Reading writes it again and
//! compares, so keys out of order, given twice, unknown, or holding what is
//! left out by default are all refused.

#![forbid(unsafe_code)]

pub mod cbor;
pub mod library;
pub mod merge;
mod shelf;
mod space;
mod team;
mod vouch;

pub use shelf::{Made, Personal, Shelf, Shown, Taken, Write};
pub use space::{Asked, Asking, Invited, Shared, Space, MAX_FOLDER, MAX_INVITES};
pub use team::{Arrived, Member, Pending, Stored, Team, VersionId, MAX_PARENTS};
pub use vouch::{read_vouched, vouched_bytes, Cause, Vouch};

use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{MAX_BYTES, MAX_LINES};
use fastnotes_work::{Light, NoteKind};
use zeroize::Zeroizing;

use cbor::{In, Out};

/// The longest title, name, alias or file name, in bytes.
pub const MAX_NAME: usize = 1024;
/// The longest reason or place of origin, in bytes.
pub const MAX_TEXT: usize = 16 * 1024;
/// The most tags, attachments or aliases of one note.
pub const MAX_ITEMS: usize = 10_000;

/// The most logs one person can vouch for in one object.
pub const MAX_VOUCHED: usize = 65_536;

/// The most bytes of one object, so that it always fits in one record. Only names and
/// files by the thousand come near it.
pub const MAX_OBJECT: usize = 8 * 1024 * 1024;

/// Bytes that are not an object this version writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Damaged;

impl std::fmt::Display for Damaged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("not an object")
    }
}

impl std::error::Error for Damaged {}

/// A field longer than allowed; the object cannot be stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLong;

impl std::fmt::Display for TooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("longer than a note may be")
    }
}

impl std::error::Error for TooLong {}

/// A file that belongs to a note.
#[derive(Clone, PartialEq, Eq)]
pub struct File {
    /// Its id in the store.
    pub id: Id,
    /// Its length in the clear.
    pub len: u64,
    /// The name it came with. Never used as a path.
    pub name: String,
}

/// Without what is in it.
impl std::fmt::Debug for File {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "File({}, {} bytes)", self.id, self.len)
    }
}

/// How a note came to be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Origin {
    /// Written here.
    #[default]
    Written,
    /// Read from a file of another program.
    Imported,
    /// Read from a picture.
    Recognised,
    /// Made by the local model and accepted by the user.
    Generated,
    /// A quick note taken while the vault was locked; not to be trusted.
    Locked,
}

impl Origin {
    const ALL: [Origin; 5] = [
        Origin::Written,
        Origin::Imported,
        Origin::Recognised,
        Origin::Generated,
        Origin::Locked,
    ];
}

/// A note.
#[derive(Clone, PartialEq, Eq)]
pub struct Note {
    /// The title.
    pub title: String,
    /// The text, in the syntax of `docs/note-syntax.md`.
    pub text: String,
    /// What it is.
    pub kind: NoteKind,
    /// Tags of the whole note.
    pub tags: Vec<Id>,
    /// Its files.
    pub files: Vec<File>,
    /// Other titles it is found by.
    pub aliases: Vec<String>,
    /// Kept out of exports, reports and previews unless asked for.
    pub sensitive: bool,
    /// How it came to be.
    pub origin: Origin,
    /// From where, such as a file name; shown only.
    pub origin_note: String,
    /// When it was made, UTC milliseconds.
    pub created_ms: u64,
}

impl std::fmt::Debug for Note {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Note")
    }
}

/// An object of the store.
#[derive(Clone, PartialEq, Eq)]
pub enum Object {
    /// A note.
    Note(Box<Note>),
    /// A tag by its name.
    Tag {
        /// The name.
        name: String,
    },
    /// Text to begin a note with.
    Template {
        /// Its name.
        name: String,
        /// The text.
        text: String,
    },
    /// What takes the place of an object that was merged into another, so that
    /// links to it can go on to that one.
    Merged {
        /// The object it is part of now.
        into: Id,
    },
    /// The key to the vault of a team space; only in the personal vault.
    Space(Box<Space>),
    /// What the user has set up; only in the personal vault.
    Settings(Settings),
}

/// Without what is in it.
impl std::fmt::Debug for Object {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Object::Note(_) => "Note",
            Object::Tag { .. } => "Tag",
            Object::Template { .. } => "Template",
            Object::Merged { .. } => "Merged",
            Object::Space(_) => "Space",
            Object::Settings(_) => "Settings",
        })
    }
}

/// What the user has set up on this computer.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Settings {
    /// The folder for the daily backups.
    pub backups: String,
    /// This vault came from a rescue. A backup cannot vouch for the original contents.
    pub rescued: bool,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Settings")
    }
}

impl Settings {
    /// The only object id they are kept under.
    pub fn id() -> Id {
        derived(b"fastnotes/v1/settings", &[])
    }
}

/// An id that follows from other ids, whose lengths are fixed.
fn derived(domain: &[u8], parts: &[&[u8]]) -> Id {
    let mut hash = blake3::Hasher::new();
    hash.update(domain);
    for part in parts {
        hash.update(part);
    }
    let mut id = Id([0; 16]);
    hash.finalize_xof().fill(&mut id.0);
    id
}

const NOTE: u64 = 1;
const TAG: u64 = 2;
const TEMPLATE: u64 = 3;
const MERGED: u64 = 4;
const SPACE: u64 = 5;
const SETTINGS: u64 = 6;

impl Object {
    /// The files it refers to, for the store to keep.
    pub fn attachments(&self) -> Vec<Id> {
        match self {
            Object::Note(note) => note.files.iter().map(|f| f.id).collect(),
            _ => Vec::new(),
        }
    }

    /// Whether it is for the program itself: only in the personal vault, never listed, and
    /// not to be changed like what the user writes.
    pub fn is_inner(&self) -> bool {
        self.fixed_id().is_some()
    }

    /// The only id it may have, if it is not free.
    pub(crate) fn fixed_id(&self) -> Option<Id> {
        match self {
            Object::Space(space) => Some(space.id()),
            Object::Settings(_) => Some(Settings::id()),
            _ => None,
        }
    }

    /// The bytes to store.
    pub fn to_bytes(&self) -> Result<Zeroizing<Vec<u8>>, TooLong> {
        self.check()?;
        let bytes = self.write();
        (bytes.len() <= MAX_OBJECT).then_some(bytes).ok_or(TooLong)
    }

    fn check(&self) -> Result<(), TooLong> {
        let fits = match self {
            Object::Note(note) => note.fits(),
            Object::Tag { name } => name.len() <= MAX_NAME,
            Object::Template { name, text } => name.len() <= MAX_NAME && text_fits(text),
            Object::Merged { .. } => true,
            Object::Space(space) => space.fits(),
            Object::Settings(settings) => settings.backups.len() <= MAX_FOLDER,
        };
        fits.then_some(()).ok_or(TooLong)
    }

    fn write(&self) -> Zeroizing<Vec<u8>> {
        // Enough for all but the kind, so that growing leaves few copies.
        let size = match self {
            Object::Note(n) => {
                let files: usize = n.files.iter().map(|f| f.name.len() + 40).sum();
                let aliases: usize = n.aliases.iter().map(|a| a.len() + 5).sum();
                let origin = n.origin_note.len();
                n.title.len() + n.text.len() + 17 * n.tags.len() + files + aliases + origin
            }
            Object::Template { name, text } => name.len() + text.len(),
            Object::Space(space) => space.size(),
            Object::Settings(settings) => settings.backups.len(),
            _ => 0,
        };
        let mut bytes = Zeroizing::new(Vec::with_capacity(size + MAX_NAME));
        let mut out = Out(&mut bytes);
        match self {
            Object::Note(note) => note.write(&mut out),
            Object::Tag { name } => {
                out.map(2);
                out.uint(0);
                out.uint(TAG);
                out.uint(1);
                out.text(name);
            }
            Object::Template { name, text } => {
                out.map(3);
                out.uint(0);
                out.uint(TEMPLATE);
                out.uint(1);
                out.text(name);
                out.uint(2);
                out.text(text);
            }
            Object::Merged { into } => {
                out.map(2);
                out.uint(0);
                out.uint(MERGED);
                out.uint(1);
                out.bytes(&into.0);
            }
            Object::Space(space) => space.write(SPACE, &mut out),
            Object::Settings(settings) => {
                out.map(2 + usize::from(settings.rescued));
                out.uint(0);
                out.uint(SETTINGS);
                out.uint(1);
                out.text(&settings.backups);
                if settings.rescued {
                    out.uint(2);
                    out.bool(true);
                }
            }
        }
        bytes
    }

    /// Reads what [`Object::to_bytes`] wrote and nothing else.
    pub fn from_bytes(bytes: &[u8]) -> Result<Object, Damaged> {
        if bytes.len() > MAX_OBJECT {
            return Err(Damaged);
        }
        let mut input = In(bytes);
        let pairs = input.map(16)?;
        if input.uint()? != 0 {
            return Err(Damaged);
        }
        let object = match input.uint()? {
            NOTE => Object::Note(Box::new(Note::read(&mut input, pairs)?)),
            TAG => Object::Tag {
                name: input.key(1)?.text(MAX_NAME)?.to_string(),
            },
            TEMPLATE => Object::Template {
                name: input.key(1)?.text(MAX_NAME)?.to_string(),
                text: input.key(2)?.text(MAX_BYTES)?.to_string(),
            },
            MERGED => Object::Merged {
                into: id(input.key(1)?)?,
            },
            SPACE => Object::Space(Box::new(Space::read(&mut input, pairs)?)),
            SETTINGS => Object::Settings(Settings {
                backups: input.key(1)?.text(MAX_FOLDER)?.into(),
                rescued: pairs == 3 && input.key(2)?.bool()?,
            }),
            _ => return Err(Damaged),
        };
        if object.check().is_err() || **object.write() != *bytes {
            return Err(Damaged);
        }
        Ok(object)
    }
}

fn text_fits(text: &str) -> bool {
    text.len() <= MAX_BYTES && text.bytes().filter(|b| *b == b'\n').count() < MAX_LINES
}

fn id(input: &mut In<'_>) -> Result<Id, Damaged> {
    input.bytes()?.try_into().map(Id).map_err(|_| Damaged)
}

fn list<T>(
    input: &mut In<'_>,
    mut read: impl FnMut(&mut In<'_>) -> Result<T, Damaged>,
) -> Result<Vec<T>, Damaged> {
    // Nothing is reserved for what a damaged length promises.
    let mut out = Vec::new();
    for _ in 0..input.array(MAX_ITEMS)? {
        out.push(read(input)?);
    }
    Ok(out)
}

impl Note {
    /// An empty note of no kind.
    pub fn new(created_ms: u64) -> Self {
        Note {
            title: String::new(),
            text: String::new(),
            kind: NoteKind::Plain,
            tags: Vec::new(),
            files: Vec::new(),
            aliases: Vec::new(),
            sensitive: false,
            origin: Origin::Written,
            origin_note: String::new(),
            created_ms,
        }
    }

    fn fits(&self) -> bool {
        let short = |s: &String| s.len() <= MAX_NAME;
        let kind = match &self.kind {
            NoteKind::Meeting { series, time, .. } => {
                series.as_ref().is_none_or(short) && time.as_ref().is_none_or(short)
            }
            NoteKind::Goal { reason, .. } => reason.len() <= MAX_TEXT,
            NoteKind::Person { name, .. } => short(name),
            _ => true,
        };
        kind && short(&self.title)
            && text_fits(&self.text)
            && self.tags.len() <= MAX_ITEMS
            && self.files.len() <= MAX_ITEMS
            && self.aliases.len() <= MAX_ITEMS
            && self.files.iter().all(|f| short(&f.name))
            && self.aliases.iter().all(short)
            && self.origin_note.len() <= MAX_TEXT
    }

    fn write(&self, out: &mut Out<'_>) {
        // What is as usual is left out.
        let present = [
            self.kind != NoteKind::Plain,
            !self.tags.is_empty(),
            !self.files.is_empty(),
            !self.aliases.is_empty(),
            self.sensitive,
            self.origin != Origin::Written,
            !self.origin_note.is_empty(),
        ];
        out.map(4 + present.iter().filter(|p| **p).count());
        out.uint(0);
        out.uint(NOTE);
        out.uint(1);
        out.text(&self.title);
        out.uint(2);
        out.text(&self.text);
        out.uint(3);
        out.uint(self.created_ms);
        for (number, _) in present.iter().enumerate().filter(|(_, p)| **p) {
            out.uint(4 + number as u64);
            match number {
                0 => write_kind(&self.kind, out),
                1 => {
                    out.array(self.tags.len());
                    self.tags.iter().for_each(|tag| out.bytes(&tag.0));
                }
                2 => {
                    out.array(self.files.len());
                    for file in &self.files {
                        out.array(3);
                        out.bytes(&file.id.0);
                        out.uint(file.len);
                        out.text(&file.name);
                    }
                }
                3 => {
                    out.array(self.aliases.len());
                    self.aliases.iter().for_each(|alias| out.text(alias));
                }
                4 => out.bool(self.sensitive),
                5 => {
                    let number = Origin::ALL.iter().position(|o| *o == self.origin);
                    out.uint(number.unwrap_or_default() as u64);
                }
                _ => out.text(&self.origin_note),
            }
        }
    }

    fn read(input: &mut In<'_>, pairs: usize) -> Result<Note, Damaged> {
        let mut note = Note::new(0);
        note.title = input.key(1)?.text(MAX_NAME)?.to_string();
        note.text = input.key(2)?.text(MAX_BYTES)?.to_string();
        note.created_ms = input.key(3)?.uint()?;
        for _ in 4..pairs {
            match input.uint()? {
                4 => note.kind = read_kind(input)?,
                5 => note.tags = list(input, id)?,
                6 => {
                    note.files = list(input, |input| {
                        input.array(3)?;
                        Ok(File {
                            id: id(input)?,
                            len: input.uint()?,
                            name: input.text(MAX_NAME)?.to_string(),
                        })
                    })?;
                }
                7 => note.aliases = list(input, |i| i.text(MAX_NAME).map(str::to_string))?,
                8 => note.sensitive = input.bool()?,
                9 => {
                    note.origin = usize::try_from(input.uint()?)
                        .ok()
                        .and_then(|n| Origin::ALL.get(n).copied())
                        .ok_or(Damaged)?;
                }
                10 => note.origin_note = input.text(MAX_TEXT)?.to_string(),
                _ => return Err(Damaged),
            }
        }
        Ok(note)
    }
}

fn write_kind(kind: &NoteKind, out: &mut Out<'_>) {
    let mut start = |len, number| {
        out.array(len);
        out.uint(number);
    };
    match kind {
        NoteKind::Plain => start(1, 0),
        NoteKind::Meeting { date, series, time } => {
            start(4, 1);
            out.text(&date.to_string());
            out.option(series.as_deref(), Out::text);
            out.option(time.as_deref(), Out::text);
        }
        NoteKind::Project { major } => {
            start(2, 2);
            out.bool(*major);
        }
        NoteKind::Goal {
            from,
            to,
            light,
            reason,
            updated,
        } => {
            start(6, 3);
            out.uint(u64::from(*from));
            out.option(to.map(u64::from), Out::uint);
            out.option(light.as_ref(), |out, light| {
                out.uint(match light {
                    Light::Green => 0,
                    Light::Yellow => 1,
                    Light::Red => 2,
                });
            });
            out.text(reason);
            out.option(*updated, |out, date| out.text(&date.to_string()));
        }
        NoteKind::Focus { from, to, goal } => {
            start(4, 4);
            out.text(&from.to_string());
            out.option(*to, |out, month| out.text(&month.to_string()));
            out.option(*goal, |out, goal| out.bytes(&goal.0));
        }
        NoteKind::Person { name, left } => {
            start(3, 5);
            out.text(name);
            out.bool(*left);
        }
        NoteKind::Work => start(1, 6),
    }
}

fn read_kind(input: &mut In<'_>) -> Result<NoteKind, Damaged> {
    let date = |input: &mut In<'_>| Date::parse(input.text(16)?).ok_or(Damaged);
    let month = |input: &mut In<'_>| Month::parse(input.text(16)?).ok_or(Damaged);
    let year = |input: &mut In<'_>| u16::try_from(input.uint()?).map_err(|_| Damaged);
    let name = |input: &mut In<'_>| input.text(MAX_NAME).map(str::to_string);
    // A wrong length shows when the note is written again.
    input.array(6)?;
    Ok(match input.uint()? {
        1 => NoteKind::Meeting {
            date: date(input)?,
            series: input.option(name)?,
            time: input.option(name)?,
        },
        2 => NoteKind::Project {
            major: input.bool()?,
        },
        3 => NoteKind::Goal {
            from: year(input)?,
            to: input.option(year)?,
            light: input.option(|input| match input.uint()? {
                0 => Ok(Light::Green),
                1 => Ok(Light::Yellow),
                2 => Ok(Light::Red),
                _ => Err(Damaged),
            })?,
            reason: input.text(MAX_TEXT)?.to_string(),
            updated: input.option(date)?,
        },
        4 => NoteKind::Focus {
            from: month(input)?,
            to: input.option(month)?,
            goal: input.option(id)?,
        },
        5 => NoteKind::Person {
            name: name(input)?,
            left: input.bool()?,
        },
        6 => NoteKind::Work,
        _ => return Err(Damaged),
    })
}
