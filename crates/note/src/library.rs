//! A vault as the windows use it: every note in memory, found by words and links, and
//! read for work management. What is saved is written to
//! the store first and shown only once it is durable.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use fastnotes_core::fold::fold_unit;
use fastnotes_core::id::Id;
use fastnotes_core::search::{Entry, Highlights, Index, Query, Results};
use fastnotes_core::syntax::{Anchor, Document, InlineKind, SyntaxError};
use fastnotes_vault::attachment::{self, Attachment, Stored};
use fastnotes_vault::compact::read_older;
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::header::{Copies, Header, Unlocked};
use fastnotes_vault::open::{open, save_mark, Findings, Layout, Opened};
use fastnotes_vault::segment::{Record, RecordKind};
use fastnotes_vault::writer::Writer;
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::{NoteKind, NoteWork, PersonalSnapshot, TeamSnapshot};
use zeroize::Zeroizing;

use crate::vouch::{Cause, Vouch};
use crate::{File, Note, Object, Personal, Shelf, Space, Team};

/// Why nothing was saved. What is shown stays as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveError {
    /// The store refused or failed; trying again is safe.
    Store(Error),
    /// A title, list or other field is longer than allowed.
    TooLong,
    /// The text is beyond a limit of the syntax.
    Syntax(SyntaxError),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SaveError::Store(error) => error.fmt(f),
            SaveError::TooLong => crate::TooLong.fmt(f),
            SaveError::Syntax(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SaveError {}

impl From<Error> for SaveError {
    fn from(error: Error) -> Self {
        SaveError::Store(error)
    }
}

/// One thing to save.
#[derive(Clone, Debug)]
pub enum Change {
    /// A new object or a new state of one.
    Put(Id, Object),
    /// The same, made by an action of the user that wrote the log of this name.
    Say(Id, Object, Anchor),
    /// The object becomes again what it was once.
    Back(Older),
    /// The object goes; its older versions stay in the history.
    Delete(Id),
}

impl Change {
    /// The object it is about.
    pub fn id(&self) -> Id {
        match self {
            Change::Put(id, _) | Change::Say(id, ..) | Change::Delete(id) => *id,
            Change::Back(older) => older.id,
        }
    }

    /// What the object becomes, unless it goes.
    pub fn object(&self) -> Option<&Object> {
        match self {
            Change::Put(_, object) | Change::Say(_, object, _) => Some(object),
            Change::Back(older) => Some(&older.object),
            Change::Delete(_) => None,
        }
    }
}

/// An object as it was.
#[derive(Clone, Debug)]
pub struct Older {
    /// The object.
    pub id: Id,
    /// When it was stored like this, or for a deleted one when that was, in UTC
    /// milliseconds.
    pub time_ms: u64,
    /// What it was.
    pub object: Object,
    /// What the user vouched for in it.
    pub vouched: Vec<Vouch>,
}

/// What is remembered of a record.
struct Held {
    /// The object in it.
    id: Id,
    /// How often it has been written.
    generation: u64,
    /// When last.
    time_ms: u64,
    /// None if it was deleted or cannot be read.
    object: Option<Object>,
}

/// An opened vault: the personal one, or that of a team space.
pub struct Library<D: Disk, S = Personal> {
    /// Keeps other programs out as long as this one can write.
    _lock: D::Lock,
    disk: D,
    layout: Layout,
    unlocked: Unlocked,
    opened: Opened,
    writer: Option<Writer<D::File>>,
    /// By record, which only in the personal vault is named like the object in it.
    held: BTreeMap<Id, Held>,
    unreadable: Vec<Id>,
    index: Index,
    shelf: S,
}

impl<D: Disk, S> std::fmt::Debug for Library<D, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Library")
    }
}

impl<D: Disk> Library<D> {
    /// The notes for the queries and reports of work management.
    pub fn work(&self) -> &PersonalSnapshot {
        &self.shelf.0
    }

    /// The team spaces whose keys are kept here.
    pub fn spaces(&self) -> impl Iterator<Item = &Space> {
        let objects = self.held.values().filter_map(|held| held.object.as_ref());
        objects.filter_map(|object| match object {
            Object::Space(space) => Some(space),
            _ => None,
        })
    }

    /// Stores a file, for a note that is saved with it afterwards.
    pub fn keep_file(
        &mut self,
        name: &str,
        bytes: &mut dyn Read,
        rng: &mut impl Rng,
    ) -> Result<File, Error> {
        if self.writer.is_none() {
            return Err(ErrorKind::ReadOnly.into());
        }
        let Stored { id, len } =
            attachment::add(&mut self.disk, &self.layout, &self.unlocked, bytes, rng)?;
        Ok(File {
            id: Id(id),
            len,
            name: name.into(),
        })
    }

    /// What is in a file.
    pub fn read_file(&mut self, file: &File) -> Result<Zeroizing<Vec<u8>>, Error> {
        let (id, len) = (file.id.0, file.len);
        let stored = Stored { id, len };
        let from = Attachment::open(&mut self.disk, &self.layout, &self.unlocked, &stored)?;
        // The file is known by now to be as long as this.
        let len = usize::try_from(len).map_err(|_| ErrorKind::TooLarge)?;
        let mut bytes = Zeroizing::new(Vec::with_capacity(len));
        for at in 0..from.chunks() {
            bytes.extend_from_slice(&from.chunk(&mut self.disk, at)?);
        }
        Ok(bytes)
    }

    /// Keeps the key of a team space whose vault has just been made. A key that is
    /// there already is never replaced.
    pub fn keep_space(
        &mut self,
        space: Space,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        if self.held.contains_key(&space.id()) {
            return Err(Error::new(ErrorKind::Exists).into());
        }
        self.commit(
            vec![Change::Put(space.id(), Object::Space(space))],
            clock,
            rng,
        )
    }
}

impl<D: Disk> Library<D, Team> {
    /// The notes for the queries and reports of work management.
    pub fn work(&self) -> &TeamSnapshot {
        &self.shelf.work
    }

    /// What an action on one note needs: it as it was read just now, which is not
    /// stored yet, and who is in the team.
    pub fn work_with(&self, note: NoteWork, document: &Document) -> TeamSnapshot {
        self.shelf.with(note, document)
    }

    /// Who the user is in the team.
    pub fn me(&self) -> Id {
        self.shelf.me
    }
}

impl<D: Disk, S: Shelf> Library<D, S> {
    /// Reads the whole vault. `shelf` says whose it is, and `lock` is that of
    /// [`Layout::lock`]: two programs in one vault would lose each other's notes.
    /// Nothing is written until [`Library::start_writing`].
    pub fn open(
        mut disk: D,
        lock: D::Lock,
        layout: Layout,
        unlocked: Unlocked,
        shelf: S,
    ) -> Result<Self, Error> {
        let mut opened = open(&mut disk, &layout, &unlocked)?;
        let records = std::mem::take(&mut opened.objects);
        let mut library = Library {
            _lock: lock,
            disk,
            layout,
            unlocked,
            opened,
            writer: None,
            held: BTreeMap::new(),
            unreadable: Vec::new(),
            index: Index::new(),
            shelf,
        };
        for (id, record) in records {
            library.load(Id(id), &record);
        }
        Ok(library)
    }

    fn load(&mut self, at: Id, record: &Record) {
        let mut held = Held {
            id: at,
            generation: record.object_generation,
            time_ms: record.time_ms,
            object: None,
        };
        let mut document = None;
        let mut vouched = Vec::new();
        if record.kind == RecordKind::Put {
            let read = self.shelf.read(at, &record.content).ok();
            let read = read.and_then(|(id, object, vouched)| {
                let document = parsed(&object).ok()?;
                Some((id, object, vouched, document))
            });
            match read {
                Some((id, object, prints, parsed)) => {
                    (held.id, held.object) = (id, Some(object));
                    (document, vouched) = (parsed, prints);
                }
                None => self.unreadable.push(at),
            }
        }
        self.show(at, held, document.as_ref(), &vouched, false);
    }

    /// Puts a state into everything that is searched; `own` if the user has just made it.
    fn show(
        &mut self,
        at: Id,
        held: Held,
        document: Option<&Document>,
        vouched: &[Vouch],
        own: bool,
    ) {
        let id = held.id;
        match (&held.object, document) {
            (Some(Object::Note(note)), Some(document)) => {
                let text = document.visible_text().text;
                self.index
                    .put(entry(id, note, document, &text, held.time_ms));
                let note = NoteWork::read(id, note.kind.clone(), &note.title, document);
                self.shelf.show(note, document, vouched, own);
            }
            _ => {
                self.index.remove(id);
                self.shelf.remove(id);
            }
        }
        self.held.insert(at, held);
    }

    /// What the user must hear about the vault.
    pub fn findings(&self) -> &Findings {
        &self.opened.findings
    }

    /// The header the vault was opened with.
    pub fn header(&self) -> &Header {
        &self.unlocked.header
    }

    /// What the copies of the header looked like.
    pub fn copies(&self) -> &Copies {
        &self.unlocked.copies
    }

    /// Records whose content cannot be read. They are kept as they are.
    pub fn unreadable(&self) -> &[Id] {
        &self.unreadable
    }

    /// Whether the user has to accept an older or replaced vault before
    /// writing.
    pub fn needs_confirmation(&self) -> bool {
        self.opened.needs_confirmation(&self.unlocked)
    }

    /// Whether [`Library::start_writing`] succeeded.
    pub fn writes(&self) -> bool {
        self.writer.is_some()
    }

    /// Prepares the vault for saving. After an error it has to be opened again,
    /// unless the error is `ReadOnly` or `Unconfirmed`.
    pub fn start_writing(&mut self, confirmed: bool, clock: &impl Clock) -> Result<(), Error> {
        if self.writer.is_none() {
            self.writer = Some(self.opened.start_writing(
                &mut self.disk,
                &self.layout,
                &self.unlocked,
                confirmed,
                clock.now_ms(),
            )?);
        }
        Ok(())
    }

    /// Saves all of the changes or none. An object that cannot be read is not
    /// replaced: a newer version may have written it. Nor is the key of a space, for
    /// which there is [`Library::keep_space`].
    pub fn save(
        &mut self,
        changes: Vec<Change>,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        for change in &changes {
            let held = self.held.get(&self.shelf.record(change.id()));
            let is_space = |object: &Object| matches!(object, Object::Space(_));
            let put = change.object().is_some_and(is_space);
            if put || held.and_then(|h| h.object.as_ref()).is_some_and(is_space) {
                return Err(Error::new(ErrorKind::ReadOnly).into());
            }
        }
        self.commit(changes, clock, rng)
    }

    fn commit(
        &mut self,
        changes: Vec<Change>,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        if changes.is_empty() {
            return Ok(());
        }
        let writer = self
            .writer
            .as_mut()
            .ok_or(Error::new(ErrorKind::ReadOnly))?;
        let time_ms = clock.now_ms();
        let mut records = Vec::with_capacity(changes.len());
        let mut shown: BTreeMap<Id, (Held, Option<Document>, Vec<Vouch>)> = BTreeMap::new();
        for change in changes {
            let id = change.id();
            let vouched;
            let (object, cause) = match change {
                Change::Put(_, object) => (Some(object), Cause::Written),
                Change::Say(_, object, name) => (Some(object), Cause::Said(name)),
                Change::Back(older) => {
                    vouched = older.vouched;
                    (Some(older.object), Cause::Older(&vouched))
                }
                Change::Delete(_) => (None, Cause::Written),
            };
            let at = self.shelf.record(id);
            if self.unreadable.contains(&at) {
                return Err(Error::new(ErrorKind::ReadOnly).into());
            }
            let last = shown.get(&at).map(|(held, ..)| held);
            let generation = last
                .or(self.held.get(&at))
                .map_or(0, |held| held.generation)
                .checked_add(1)
                .ok_or(Error::new(ErrorKind::Overflow))?;
            let document = match &object {
                Some(object) => parsed(object).map_err(SaveError::Syntax)?,
                None => None,
            };
            let (content, vouched) = match &object {
                Some(object) => {
                    let written = self.shelf.write(id, object, document.as_ref(), cause);
                    written.map_err(|_| SaveError::TooLong)?
                }
                None => (Zeroizing::default(), Vec::new()),
            };
            records.push(Record {
                kind: if object.is_some() {
                    RecordKind::Put
                } else {
                    RecordKind::Delete
                },
                object: at.0,
                object_generation: generation,
                time_ms,
                version: None,
                attachments: attachments(object.as_ref(), document.as_ref()),
                content,
            });
            let held = Held {
                id,
                generation,
                time_ms,
                object,
            };
            shown.insert(at, (held, document, vouched));
        }
        writer.commit(&mut self.disk, &self.unlocked.key, &records, clock, rng)?;
        for (at, (held, document, vouched)) in shown {
            self.show(at, held, document.as_ref(), &vouched, true);
        }
        Ok(())
    }

    /// Records how far the vault has got; called every minute and before
    /// locking or closing.
    pub fn save_mark(&mut self) -> Result<(), Error> {
        let Some(writer) = &self.writer else {
            return Ok(());
        };
        let position = writer.position();
        save_mark(&mut self.disk, &self.layout, &self.unlocked, &position)
    }

    /// An object, unless it was deleted, cannot be read or is the key of a space.
    pub fn object(&self, id: Id) -> Option<&Object> {
        let held = self.held.get(&self.shelf.record(id))?;
        held.object.as_ref().filter(shown)
    }

    /// A note.
    pub fn note(&self, id: Id) -> Option<&Note> {
        match self.object(id)? {
            Object::Note(note) => Some(note),
            _ => None,
        }
    }

    /// When an object was last saved, in UTC milliseconds.
    pub fn changed_ms(&self, id: Id) -> Option<u64> {
        self.held
            .get(&self.shelf.record(id))
            .map(|held| held.time_ms)
    }

    /// Every object but the keys of spaces, with the time it was last saved.
    pub fn objects(&self) -> impl Iterator<Item = (Id, &Object, u64)> {
        self.held.values().filter_map(|held| {
            let object = held.object.as_ref().filter(shown)?;
            Some((held.id, object, held.time_ms))
        })
    }

    /// What an object was before, the newest first, and whether that is all: false if a
    /// part of the history is damaged. Reads the whole vault.
    pub fn older(&mut self, id: Id) -> Result<(Vec<Older>, bool), Error> {
        let at = self.shelf.record(id);
        self.read_older(|record| (record == at).then_some(None))
    }

    /// The last state of every object that was deleted, with the time of that; see
    /// [`Library::older`].
    pub fn deleted(&mut self) -> Result<(Vec<Older>, bool), Error> {
        let gone = self.held.iter().filter(|(at, held)| {
            // What cannot be read is not known to be gone.
            held.object.is_none() && !self.unreadable.contains(at)
        });
        let gone: BTreeMap<Id, u64> = gone.map(|(at, held)| (*at, held.time_ms)).collect();
        let (mut older, whole) = self.read_older(|at| gone.get(&at).map(|time| Some(*time)))?;
        let mut seen = BTreeSet::new();
        older.retain(|older| seen.insert(older.id));
        Ok((older, whole))
    }

    /// States of the wanted records, the newest of each first; a time given for one takes
    /// the place of its own.
    fn read_older(
        &mut self,
        wanted: impl Fn(Id) -> Option<Option<u64>>,
    ) -> Result<(Vec<Older>, bool), Error> {
        let (mut records, whole) = read_older(&mut self.disk, &self.layout, &self.unlocked)?;
        records.retain(|r| r.kind == RecordKind::Put);
        records.sort_by_key(|r| std::cmp::Reverse((r.object, r.object_generation)));
        let read = records.iter().filter_map(|record| {
            let at = Id(record.object);
            let time = wanted(at)?;
            let (id, object, vouched) = self.shelf.read(at, &record.content).ok()?;
            shown(&&object).then_some(Older {
                id,
                time_ms: time.unwrap_or(record.time_ms),
                object,
                vouched,
            })
        });
        Ok((read.collect(), whole))
    }

    /// The notes that match, best first.
    pub fn search(&self, query: &Query, limit: usize) -> Results {
        self.index.search(query, limit)
    }

    /// Where the words of a query are in one note.
    pub fn highlights(&self, id: Id, query: &Query, limit: usize) -> Option<Highlights> {
        self.index.highlights(id, query, limit)
    }

    /// The notes that link to this one, by id.
    pub fn linked_from(&self, id: Id) -> Vec<Id> {
        let mut found: Vec<Id> = self
            .shelf
            .notes()
            .filter(|note| note.id != id && note.links.binary_search(&id).is_ok())
            .map(|note| note.id)
            .collect();
        found.sort_unstable();
        found
    }

    /// The notes that this one links to, by id, whether there are such notes or not.
    pub fn links_of(&self, id: Id) -> Vec<Id> {
        let note = self.shelf.notes().find(|note| note.id == id);
        note.map(|note| note.links.clone()).unwrap_or_default()
    }

    /// The notes with this title or alias, whatever the case, width or
    /// traditional and simplified form.
    pub fn titled(&self, title: &str) -> Vec<Id> {
        let wanted = folded(title);
        self.objects()
            .filter_map(|(id, object, _)| match object {
                Object::Note(note) => std::iter::once(&note.title)
                    .chain(&note.aliases)
                    .any(|name| folded(name) == wanted)
                    .then_some(id),
                _ => None,
            })
            .collect()
    }

    /// The tag of this name, compared as [`Library::titled`] does.
    pub fn tag(&self, name: &str) -> Option<Id> {
        let wanted = folded(name);
        self.objects().find_map(|(id, object, _)| match object {
            Object::Tag { name } if folded(name) == wanted => Some(id),
            _ => None,
        })
    }
}

/// Whether an object is for the user to see.
fn shown(object: &&Object) -> bool {
    !matches!(object, Object::Space(_))
}

/// An id for a new object.
pub fn new_id(rng: &mut impl Rng) -> Result<Id, Error> {
    let mut id = Id([0; 16]);
    rng.fill(&mut id.0)?;
    Ok(id)
}

/// A name as it is compared with others.
pub fn folded(name: &str) -> Vec<u16> {
    name.trim().encode_utf16().map(fold_unit).collect()
}

fn parsed(object: &Object) -> Result<Option<Document>, SyntaxError> {
    match object {
        Object::Note(note) => Document::parse(note.text.clone()).map(Some),
        _ => Ok(None),
    }
}

/// The files of the note and any its text names, so that a file in use is
/// never taken for waste.
fn attachments(object: Option<&Object>, document: Option<&Document>) -> Vec<[u8; 16]> {
    let named = inlines(document).filter_map(|kind| match kind {
        InlineKind::Attachment { id, .. } => Some(id.0),
        _ => None,
    });
    let own = object.map(Object::attachments).unwrap_or_default();
    let mut ids: Vec<[u8; 16]> = own.into_iter().map(|id| id.0).chain(named).collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn inlines(document: Option<&Document>) -> impl Iterator<Item = &InlineKind> {
    document
        .into_iter()
        .flat_map(|d| d.lines())
        .flat_map(|line| line.inlines.iter().map(|inline| &inline.kind))
}

/// The number of a kind in [`Query::kinds`]; the same as in the stored form.
pub fn kind_number(kind: &NoteKind) -> u8 {
    match kind {
        NoteKind::Plain => 0,
        NoteKind::Meeting { .. } => 1,
        NoteKind::Project { .. } => 2,
        NoteKind::Goal { .. } => 3,
        NoteKind::Focus { .. } => 4,
        NoteKind::Person { .. } => 5,
        NoteKind::Work => 6,
    }
}

fn entry<'a>(
    id: Id,
    note: &'a Note,
    document: &Document,
    body: &'a str,
    time_ms: u64,
) -> Entry<'a> {
    let mut tags = note.tags.clone();
    let mut people = Vec::new();
    for kind in inlines(Some(document)) {
        match kind {
            InlineKind::Tag(id) => tags.push(*id),
            InlineKind::Person(id) => people.push(*id),
            _ => {}
        }
    }
    // The person given a task is a field at the end of its line.
    people.extend(document.lines().iter().filter_map(|l| l.fields().assignee));
    for ids in [&mut tags, &mut people] {
        ids.sort_unstable();
        ids.dedup();
    }
    Entry {
        id,
        title: &note.title,
        body,
        kind: kind_number(&note.kind),
        date: i64::try_from(time_ms).unwrap_or(i64::MAX),
        tags,
        people,
        // A project's notes are those that link to it.
        project: None,
    }
}
