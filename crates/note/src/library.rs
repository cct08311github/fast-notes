//! A vault as the windows use it: every note in memory, found by words and links, and
//! read for work management. What is saved is written to
//! the store first and shown only once it is durable.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap};
use std::io::Read;
use std::ops::Range;
use std::path::PathBuf;

use fastnotes_core::fold::fold_unit;
use fastnotes_core::id::Id;
use fastnotes_core::search::{Entry, Index, Query, Results};
use fastnotes_core::syntax::{Anchor, Document, InlineKind, SyntaxError};
use fastnotes_vault::attachment::{self, Attachment, Stored};
use fastnotes_vault::backup::Backup;
use fastnotes_vault::compact::{compact, due, read_older, Task};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::header::{catch_up, Copies, Header, Unlocked};
use fastnotes_vault::inbox;
use fastnotes_vault::open::{open, save_mark, Findings, Layout, Opened};
use fastnotes_vault::segment::{Record, RecordKind};
use fastnotes_vault::writer::Writer;
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::{NoteKind, NoteWork, PersonalSnapshot, TeamSnapshot};
use zeroize::Zeroizing;

use crate::merge::Joined;
use crate::shelf::Shown;
use crate::vouch::{Cause, Vouch};
use crate::{
    Arrived, File, Made, Member, Note, Object, Pending, Personal, Settings, Shelf, Space,
    Stored as Part, Taken, Team, VersionId, Write,
};

pub mod rescue;

/// Why nothing was saved. What is shown stays as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveError {
    /// The store refused or failed; trying again is safe.
    Store(Error),
    /// A title, list or other field is longer than allowed.
    TooLong,
    /// The text is beyond a limit of the syntax.
    Syntax(SyntaxError),
    /// The note was taken into another one, and writing it would undo that.
    Taken,
    /// There are two versions of the note to choose between, and what was done to what is
    /// shown does not fit into that of the user.
    TwoVersions,
}

impl From<crate::TooLong> for SaveError {
    fn from(_: crate::TooLong) -> Self {
        SaveError::TooLong
    }
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SaveError::Store(error) => error.fmt(f),
            SaveError::TooLong => crate::TooLong.fmt(f),
            SaveError::Syntax(error) => error.fmt(f),
            SaveError::Taken => f.write_str("the note was taken into another one"),
            SaveError::TwoVersions => f.write_str("there are two versions to choose between"),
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
#[derive(Clone)]
pub enum Change {
    /// A new object or a new state of one.
    Put(Id, Object),
    /// The same, made by an action of the user that wrote the log of this name.
    Say(Id, Object, Anchor),
    /// The object becomes again what it was once.
    Back(Older),
    /// What the user chose of several versions; see [`Library::joined`].
    Choose(Id, Object),
    /// The object goes; its older versions stay in the history.
    Delete(Id),
}

/// Without what is in it.
impl std::fmt::Debug for Change {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = match self {
            Change::Put(..) => "Put",
            Change::Say(..) => "Say",
            Change::Back(_) => "Back",
            Change::Choose(..) => "Choose",
            Change::Delete(_) => "Delete",
        };
        write!(f, "{what}({})", self.id())
    }
}

impl Change {
    /// The object it is about.
    pub fn id(&self) -> Id {
        match self {
            Change::Put(id, _)
            | Change::Say(id, ..)
            | Change::Choose(id, _)
            | Change::Delete(id) => *id,
            Change::Back(older) => older.id,
        }
    }

    /// What the object becomes, unless it goes.
    pub fn object(&self) -> Option<&Object> {
        match self {
            Change::Put(_, object) | Change::Say(_, object, _) | Change::Choose(_, object) => {
                Some(object)
            }
            Change::Back(older) => Some(&older.object),
            Change::Delete(_) => None,
        }
    }
}

/// Something that was jotted down while the vault was locked.
pub struct Jot {
    /// The id for the note that is made of it.
    pub id: Id,
    /// When that was, as far as it tells, in UTC milliseconds.
    pub time_ms: u64,
    /// What was written, which is plain text.
    pub text: Zeroizing<String>,
}

/// An object as it was.
#[derive(Clone)]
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

/// Without what is in it.
impl std::fmt::Debug for Older {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Older({})", self.id)
    }
}

/// A state of an object in a record that is not the present one.
struct State {
    /// The id of the record.
    at: Id,
    /// The records that hold what it was made from.
    after: Vec<Id>,
    /// When it was stored.
    time_ms: u64,
    /// Nothing for a deletion, which is not listed but links what was before and after it.
    older: Option<Older>,
}

/// The states of objects that are in parts, the newest first: those of one record by
/// their generation, those of different records by their time, but none after what it
/// was made from, as the clock may have been set back. `states` has those of a record
/// next to each other, the newest first.
fn newest_first(states: Vec<State>) -> Vec<State> {
    let mut newest = HashMap::new();
    for (number, state) in states.iter().enumerate() {
        newest.entry(state.at).or_insert(number);
    }
    // For each state those that have to come after it, and how many have to come before.
    let mut later = vec![Vec::new(); states.len()];
    let mut before = vec![0usize; states.len()];
    for (number, state) in states.iter().enumerate() {
        let same = states.get(number + 1).filter(|next| next.at == state.at);
        let same = same.map(|_| number + 1);
        let from = state.after.iter().filter_map(|at| newest.get(at).copied());
        for next in same.into_iter().chain(from) {
            if let (Some(later), Some(before)) = (later.get_mut(number), before.get_mut(next)) {
                later.push(next);
                *before += 1;
            }
        }
    }
    let ready = |number: usize| {
        let time = states.get(number).map_or(0, |state| state.time_ms);
        (time, Reverse(number))
    };
    let free = before.iter().enumerate().filter(|(_, count)| **count == 0);
    let mut free: BinaryHeap<_> = free.map(|(number, _)| ready(number)).collect();
    let mut order = Vec::with_capacity(states.len());
    while let Some((_, Reverse(number))) = free.pop() {
        order.push(number);
        for &next in later.get(number).into_iter().flatten() {
            if let Some(count) = before.get_mut(next) {
                *count -= 1;
                if *count == 0 {
                    free.push(ready(next));
                }
            }
        }
    }
    let mut states: Vec<_> = states.into_iter().map(Some).collect();
    let taken = order
        .into_iter()
        .filter_map(|number| states.get_mut(number)?.take());
    taken.collect()
}

/// What is remembered of a record.
#[derive(Clone, Copy)]
struct Place {
    /// How often it has been written.
    generation: u64,
    /// When it was deleted, if it is.
    gone_ms: Option<u64>,
    /// The bytes it takes on the disk.
    len: u64,
}

/// An object as it is shown.
struct Held {
    /// When it was last stored.
    time_ms: u64,
    /// None if it was deleted.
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
    places: BTreeMap<Id, Place>,
    /// By object.
    held: BTreeMap<Id, Held>,
    unreadable: Vec<Id>,
    index: Index,
    /// The files that something has named, or that were stored, since it was opened. The
    /// user may still take back what no longer names them.
    named: BTreeSet<Id>,
    /// What should be deleted for good and could not be yet.
    left: Vec<PathBuf>,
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
            Object::Space(space) => Some(&**space),
            _ => None,
        })
    }

    /// Keeps the key of a team space whose vault has just been made. A key that is
    /// there already is never replaced.
    pub fn keep_space(
        &mut self,
        space: Space,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        if self.places.contains_key(&space.id()) {
            return Err(Error::new(ErrorKind::Exists).into());
        }
        self.commit(
            vec![Change::Put(space.id(), Object::Space(Box::new(space)))],
            clock,
            rng,
        )
    }

    /// Keeps something else about a space whose key is here, which stays the same.
    pub fn change_space(
        &mut self,
        space: Space,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        if !self.spaces().any(|old| space.follows(old)) {
            return Err(Error::new(ErrorKind::ReadOnly).into());
        }
        let change = Change::Put(space.id(), Object::Space(Box::new(space)));
        self.commit(vec![change], clock, rng)
    }

    /// What the user has set up.
    pub fn settings(&self) -> Settings {
        let held = self.held.get(&Settings::id());
        match held.and_then(|held| held.object.as_ref()) {
            Some(Object::Settings(settings)) => settings.clone(),
            _ => Settings::default(),
        }
    }

    /// Keeps what the user has set up.
    pub fn set(
        &mut self,
        mut settings: Settings,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        // Changing the backup folder can never verify rescued contents.
        settings.rescued |= self.settings().rescued;
        let change = Change::Put(Settings::id(), Object::Settings(settings));
        self.commit(vec![change], clock, rng)
    }

    /// What was jotted down while the vault was locked. Anyone who can write to its folder
    /// may have written it. Then how many files could not be opened and were put aside, and
    /// how many could not even be that and stay as they are. What has the id of an object
    /// that is here, or was one that is deleted, is left out and its file removed.
    pub fn jots(&mut self) -> Result<(Vec<Jot>, usize, usize), Error> {
        let places = &self.places;
        let known = |id: &_| places.contains_key(&Id(*id));
        let read = inbox::read(&mut self.disk, &self.layout, &self.unlocked, known)?;
        let jots = read.jots.into_iter().map(|jot| Jot {
            id: Id(jot.id),
            time_ms: jot.time_ms,
            text: jot.text,
        });
        Ok((jots.collect(), read.aside, read.stuck))
    }

    /// Removes one of [`Library::jots`] that was stored as a note.
    pub fn drop_jot(&mut self, id: Id) -> Result<(), Error> {
        inbox::remove(&mut self.disk, &self.layout, &id.0)
    }

    /// Removes objects that were deleted for good, with all that they were before. What
    /// could not be deleted, as another program has it open, is tried again by
    /// [`Library::compact`]; gives how many files that are. Backups still have it. For what
    /// errors mean see [`Library::compact`].
    pub fn purge(
        &mut self,
        ids: &[Id],
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<usize, Error> {
        let gone = |id: &Id| self.places.get(id).is_some_and(|p| p.gone_ms.is_some());
        if !ids.iter().all(gone) {
            return Err(ErrorKind::NotFound.into());
        }
        // One that was jotted down would come back with its file.
        for id in ids {
            self.drop_jot(*id)?;
        }
        let purge: Vec<[u8; 16]> = ids.iter().map(|id| id.0).collect();
        let task = Task {
            purge: &purge,
            all_history: true,
        };
        self.write_anew(task, clock, rng, &|| false)?;
        self.places.retain(|id, _| !ids.contains(id));
        self.held.retain(|id, _| !ids.contains(id));
        Ok(self.left.len())
    }

    /// Lets go of a space with nothing in it that anyone could miss. Its key stays in the
    /// history.
    pub fn drop_space(
        &mut self,
        space: Id,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        if !self.spaces().any(|there| there.id() == space) {
            return Err(Error::new(ErrorKind::NotFound).into());
        }
        self.commit(vec![Change::Delete(space)], clock, rng)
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

    /// Says which seat this computer has, who the manager is and who has the other seats.
    /// Shows again what depends on that.
    pub fn seat(&mut self, seat: Id, manager: Id, members: HashMap<Id, Member>) {
        self.shelf.seat(seat, manager, members);
        let ids: Vec<Id> = self.held.keys().copied().collect();
        ids.into_iter().for_each(|id| self.refresh(id));
    }

    /// The records about the exchange with the others, by id.
    pub fn exchange(&self) -> &BTreeMap<Id, Zeroizing<Vec<u8>>> {
        self.shelf.others()
    }

    /// The versions that were not sent.
    pub fn pending(&self) -> impl Iterator<Item = (Id, &Pending)> {
        self.shelf.pending()
    }

    /// What a copy of the space needs: the versions of each object that were sent and that
    /// no other took the place of, with what is vouched for in each by those who wrote it.
    #[allow(clippy::type_complexity)]
    pub fn sent(&self) -> Vec<(Id, VersionId, Option<&Object>, Vec<Vouch>)> {
        self.shelf.sent()
    }

    /// The objects of which someone has to choose between versions.
    pub fn open_choices(&self) -> &BTreeSet<Id> {
        self.shelf.open()
    }

    /// The versions of an object that stand next to each other; `None` for the name of the
    /// one that was not sent, which is the last.
    pub fn states(&self, id: Id) -> Vec<(Option<VersionId>, Option<&Object>)> {
        self.shelf.states(id)
    }

    /// What they come to, with what is left to choose.
    pub fn joined(&self, id: Id) -> Joined {
        self.shelf.joined(id)
    }

    /// The objects with two versions, and what each of the two is or was made from.
    /// [`Library::base`] wants to know what both came from.
    pub fn pairs(&self) -> Vec<(Id, [Vec<VersionId>; 2])> {
        self.shelf.pairs()
    }

    /// Says what the two versions of an object were both made from, if there is one such
    /// state, and shows what they come to.
    pub fn base(&mut self, id: Id, base: Option<Object>) {
        self.shelf.base(id, base);
        self.refresh(id);
    }

    /// Takes in versions that were sent and checked, together with these records about
    /// the exchange, in one transaction. The files are those that a record needs.
    /// Everything the user has open must have been saved before, as it changes.
    pub fn receive(
        &mut self,
        versions: Vec<Arrived>,
        others: Vec<Write<Part>>,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<BTreeSet<Id>, SaveError> {
        let versions = self.shelf.arrive(versions);
        let mut writes = versions.map_err(|_| SaveError::TooLong)?;
        writes.extend(others);
        let changed = self.store(writes, clock.now_ms(), clock, rng)?;
        changed.iter().for_each(|id| self.refresh(*id));
        Ok(changed)
    }

    /// Takes over what was not sent from another vault, together with these records about
    /// the exchange. There must be nothing here yet that was not sent of these objects.
    pub fn take_over(
        &mut self,
        pending: Vec<(Id, Pending)>,
        others: Vec<Write<Part>>,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<BTreeSet<Id>, SaveError> {
        let pending = pending.into_iter();
        let writes = pending.map(|(id, pending)| Part::Pending(id, pending).write());
        let mut writes: Vec<_> = writes
            .collect::<Result<_, _>>()
            .map_err(|_| SaveError::TooLong)?;
        writes.extend(others);
        let changed = self.store(writes, clock.now_ms(), clock, rng)?;
        changed.iter().for_each(|id| self.refresh(*id));
        Ok(changed)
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
            places: BTreeMap::new(),
            held: BTreeMap::new(),
            unreadable: Vec::new(),
            index: Index::new(),
            named: BTreeSet::new(),
            left: Vec::new(),
            shelf,
        };
        let mut parts = BTreeSet::new();
        for (id, record) in records {
            parts.extend(library.load(Id(id), &record));
        }
        for id in parts {
            library.refresh(id);
        }
        Ok(library)
    }

    /// Takes in a record. Gives the object that has to be put together from its parts
    /// once all of them are there.
    fn load(&mut self, at: Id, record: &Record) -> Option<Id> {
        let gone = record.kind != RecordKind::Put;
        let place = Place {
            generation: record.object_generation,
            gone_ms: gone.then_some(record.time_ms),
            len: record.stored_len(),
        };
        self.places.insert(at, place);
        self.named
            .extend(record.attachments.iter().copied().map(Id));
        if gone {
            return None;
        }
        let Ok(stored) = self.shelf.read(at, &record.content) else {
            self.unreadable.push(at);
            return None;
        };
        match self.shelf.take(stored, record.time_ms) {
            Taken::Object(id, object) => {
                match object.as_ref().map(parsed).transpose() {
                    Ok(document) => self.show(
                        id,
                        record.time_ms,
                        object,
                        document.flatten(),
                        Shown::Others,
                    ),
                    Err(_) => self.unreadable.push(at),
                }
                None
            }
            Taken::Part(id) => Some(id),
            Taken::Aside => None,
        }
    }

    /// Shows what the parts of an object come to now.
    fn refresh(&mut self, id: Id) {
        match self.shelf.state(id) {
            Some((object, time_ms)) => {
                // Each part was read before, and what is put together is made to fit.
                let document = object.as_ref().and_then(|object| parsed(object).ok());
                let held = self.held.get(&id).and_then(|held| held.object.as_ref());
                let shown = match (held, &object) {
                    (Some(Object::Note(a)), Some(Object::Note(b)))
                        if (&a.title, &a.text) == (&b.title, &b.text) =>
                    {
                        Shown::Again
                    }
                    _ => Shown::Others,
                };
                self.show(id, time_ms, object, document.flatten(), shown);
            }
            None => {
                self.show(id, 0, None, None, Shown::Others);
                self.held.remove(&id);
            }
        }
    }

    /// Puts a state into everything that is searched.
    fn show(
        &mut self,
        id: Id,
        time_ms: u64,
        object: Option<Object>,
        document: Option<Document>,
        shown: Shown,
    ) {
        match (&object, document) {
            (Some(Object::Note(note)), Some(document)) => {
                let sensitive = note.sensitive;
                let text = document.visible_text().text;
                self.index.put(entry(id, note, &document, &text, time_ms));
                let note = NoteWork::read(id, note.kind.clone(), &note.title, &document);
                self.shelf.show(note, &document, shown, sensitive);
            }
            _ => {
                self.index.remove(id);
                self.shelf.remove(id);
            }
        }
        self.held.insert(id, Held { time_ms, object });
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
            // If that fails, the copies say so, and it is tried the next time.
            let _ = catch_up(&mut self.disk, &self.layout.header, &mut self.unlocked);
        }
        Ok(())
    }

    /// Saves all of the changes or none. An object that cannot be read is not
    /// replaced: a newer version may have written it. Nor is what the program keeps for
    /// itself, for which there are [`Library::keep_space`] and [`Library::set`].
    pub fn save(
        &mut self,
        changes: Vec<Change>,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        for change in &changes {
            let held = self.held.get(&change.id());
            let put = change.object().is_some_and(Object::is_inner);
            if put
                || held
                    .and_then(|h| h.object.as_ref())
                    .is_some_and(Object::is_inner)
            {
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
        let mut writes = Vec::with_capacity(changes.len());
        let mut shown = BTreeMap::new();
        for change in changes {
            let chosen = matches!(change, Change::Choose(..));
            let id = change.id();
            let vouched;
            let (object, cause) = match change {
                Change::Put(_, object) => (Some(object), Cause::Written),
                Change::Say(_, object, name) => (Some(object), Cause::Said(name)),
                Change::Choose(_, object) => (Some(object), Cause::Chosen),
                Change::Back(older) => {
                    vouched = older.vouched;
                    (Some(older.object), Cause::Older(&vouched))
                }
                Change::Delete(_) => (None, Cause::Written),
            };
            let document = match &object {
                Some(object) => parsed(object).map_err(SaveError::Syntax)?,
                None => None,
            };
            let made = Made {
                id,
                object: object.as_ref(),
                document: document.as_ref(),
                cause,
                before: self.held.get(&id).and_then(|held| held.object.as_ref()),
            };
            let written = self.shelf.write(&made)?;
            writes.extend(written);
            let how = if chosen { Shown::Chosen } else { Shown::Made };
            shown.insert(id, (object, document, how));
        }
        let time_ms = clock.now_ms();
        self.store(writes, time_ms, clock, rng)?;
        for (id, (object, document, how)) in shown {
            self.show(id, time_ms, object, document, how);
        }
        Ok(())
    }

    /// Writes records in one transaction and takes them in.
    /// Gives the objects they are part of.
    fn store(
        &mut self,
        writes: Vec<Write<S::Stored>>,
        time_ms: u64,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<BTreeSet<Id>, SaveError> {
        if writes.is_empty() {
            return Ok(BTreeSet::new());
        }
        let read_only = || Error::new(ErrorKind::ReadOnly);
        let writer = self.writer.as_mut().ok_or_else(read_only)?;
        let mut places: BTreeMap<Id, Place> = BTreeMap::new();
        let mut records = Vec::with_capacity(writes.len());
        let mut stored = Vec::with_capacity(writes.len());
        for write in writes {
            let at = write.record;
            if self.unreadable.contains(&at) {
                return Err(read_only().into());
            }
            let last = places.get(&at).or(self.places.get(&at));
            let generation = last.map_or(0, |place| place.generation).checked_add(1);
            let generation = generation.ok_or(Error::new(ErrorKind::Overflow))?;
            let gone = write.content.is_none();
            let record = Record {
                kind: match gone {
                    false => RecordKind::Put,
                    true => RecordKind::Delete,
                },
                object: at.0,
                object_generation: generation,
                time_ms,
                version: None,
                attachments: write.files.iter().map(|id| id.0).collect(),
                content: write.content.unwrap_or_default(),
            };
            let place = Place {
                generation,
                gone_ms: gone.then_some(time_ms),
                len: record.stored_len(),
            };
            places.insert(at, place);
            records.push(record);
            stored.push(write.stored);
        }
        writer.commit(&mut self.disk, &self.unlocked.key, &records, clock, rng)?;
        self.places.append(&mut places);
        for file in records.iter().flat_map(|record| &record.attachments) {
            self.keep_named(Id(*file));
        }
        let taken = stored
            .into_iter()
            .map(|part| self.shelf.take(part, time_ms));
        let parts = taken.filter_map(|taken| match taken {
            Taken::Part(id) => Some(id),
            _ => None,
        });
        Ok(parts.collect())
    }

    /// A purge may still be waiting to remove the old file at this path.
    /// A new reference or a file just brought back cancels that retry,
    /// even if the id was already known before the purge.
    fn keep_named(&mut self, id: Id) {
        self.named.insert(id);
        if !self.left.is_empty() {
            let active = attachment::path(&self.layout, &id.0);
            self.left.retain(|path| path != &active);
        }
    }

    /// Stores a file, for something that is saved with it afterwards.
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
        self.keep_named(Id(id));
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

    /// Stores a file that is encrypted already, as it is, for something that is saved with
    /// it afterwards.
    pub fn put_sealed(&mut self, id: Id, sealed: &[u8]) -> Result<(), Error> {
        if self.writer.is_none() {
            return Err(ErrorKind::ReadOnly.into());
        }
        attachment::put(&mut self.disk, &self.layout, &id.0, sealed)?;
        self.keep_named(id);
        Ok(())
    }

    /// The same file again, which holds this many bytes.
    pub fn sealed(&mut self, id: Id, len: u64) -> Result<Vec<u8>, Error> {
        let stored = Stored { id: id.0, len };
        attachment::get(&mut self.disk, &self.layout, &stored)
    }

    /// Where it is and what opens it, for a backup to read it meanwhile.
    pub fn source(&self) -> (Layout, Unlocked) {
        (self.layout.clone(), self.unlocked.again())
    }

    /// Copies a file from a backup of this vault, unless it is there.
    pub fn take_file<B: Disk>(
        &mut self,
        (backup, part): (&Backup, usize),
        (from, folder): (&mut B, &std::path::Path),
        id: Id,
    ) -> Result<(), Error> {
        if self.writer.is_none() {
            return Err(ErrorKind::ReadOnly.into());
        }
        let (disk, layout) = (&mut self.disk, &self.layout);
        let unlocked = &self.unlocked;
        backup.restore_attachment(from, folder, part, &id.0, disk, layout, unlocked)?;
        self.keep_named(id);
        Ok(())
    }

    /// Writes the vault anew without what is out of date, if that is worth it. Gives
    /// whether it did. After [`ErrorKind::Unusable`] nothing is saved until it is opened
    /// again; after any other error it is as before.
    pub fn compact(
        &mut self,
        clock: &impl Clock,
        rng: &mut impl Rng,
        cancel: &dyn Fn() -> bool,
    ) -> Result<bool, Error> {
        if self.writer.is_none() {
            return Ok(false);
        }
        let disk = &mut self.disk;
        self.left.retain(|path| {
            let gone = match disk.remove(path) {
                Ok(()) => true,
                // Removed before, but that was never made durable.
                Err(error) => error.kind == ErrorKind::NotFound,
            };
            !(gone && path.parent().is_some_and(|dir| disk.sync_dir(dir).is_ok()))
        });
        let current = self.places.values().map(|place| place.len).sum();
        let Some(task) = due(&mut self.disk, &self.layout, &self.opened, current)? else {
            return Ok(false);
        };
        self.write_anew(task, clock, rng, cancel)?;
        Ok(true)
    }

    fn write_anew(
        &mut self,
        task: Task,
        clock: &impl Clock,
        rng: &mut impl Rng,
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Error> {
        let writer = self.writer.as_ref().ok_or(ErrorKind::ReadOnly)?;
        let (at, now_ms) = (writer.position(), clock.now_ms());
        let (disk, layout, unlocked) = (&mut self.disk, &self.layout, &self.unlocked);
        let done = compact(disk, layout, unlocked, &at, task, now_ms, rng, cancel);
        let mut opened = match done {
            Ok(done) => {
                self.left.extend(done.left_behind);
                done.opened
            }
            Err(error) => {
                if error.kind == ErrorKind::Unusable {
                    self.writer = None;
                }
                return Err(error);
            }
        };
        self.writer = None;
        // All of it is held here. The user has heard, too, what there was to say.
        opened.objects.clear();
        std::mem::swap(&mut opened.findings, &mut self.opened.findings);
        self.opened = opened;
        self.start_writing(true, clock)
            .map_err(|_| ErrorKind::Unusable)?;
        Ok(())
    }

    /// Puts files aside that nothing names any more, and no older version either. Gives how
    /// many. Reads the whole vault if there may be any.
    pub fn put_files_aside(&mut self, clock: &impl Clock) -> Result<usize, Error> {
        // They are kept for some days from the time that is noted with them.
        let now = clock.now_ms();
        if !self.opened.clock_agrees(now) {
            return Ok(0);
        }
        let mut keep: BTreeSet<[u8; 16]> = self.named.iter().map(|id| id.0).collect();
        let (disk, layout) = (&mut self.disk, &self.layout);
        if self.writer.is_none() || attachment::others(disk, layout, &keep)?.is_empty() {
            return Ok(0);
        }
        let (older, whole) = read_older(disk, layout, &self.unlocked)?;
        if !whole {
            return Err(ErrorKind::Damaged.into());
        }
        keep.extend(older.iter().flat_map(|record| &record.attachments));
        attachment::discard(disk, layout, &keep, now)
    }

    /// Deletes the files that were put aside before that time. Nothing goes while the clock
    /// does not agree with when the notes were written.
    pub fn drop_files(&mut self, until_ms: u64, clock: &impl Clock) -> Result<(), Error> {
        if self.writer.is_none() || !self.opened.clock_agrees(clock.now_ms()) {
            return Ok(());
        }
        attachment::empty_trash(&mut self.disk, &self.layout, until_ms)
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

    /// An object, unless it was deleted, cannot be read or is for the program itself.
    pub fn object(&self, id: Id) -> Option<&Object> {
        self.held.get(&id)?.object.as_ref().filter(shown)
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
        self.held.get(&id).map(|held| held.time_ms)
    }

    /// Every object that is for the user, with the time it was last saved.
    pub fn objects(&self) -> impl Iterator<Item = (Id, &Object, u64)> {
        self.held.iter().filter_map(|(id, held)| {
            let object = held.object.as_ref().filter(shown)?;
            Some((*id, object, held.time_ms))
        })
    }

    /// What an object was before, the newest first, and whether that is all: false if a
    /// part of the history is damaged or cannot be read. Reads the whole vault.
    pub fn older(&mut self, id: Id) -> Result<(Vec<Older>, bool), Error> {
        let (mut older, whole) = self.read_older(|at, _| S::PARTS || at == id)?;
        older.retain(|(_, older)| older.id == id);
        // Which object a part that cannot be read belongs to is not known.
        let unread = match S::PARTS {
            true => !self.unreadable.is_empty(),
            false => self.unreadable.contains(&id),
        };
        let older = older.into_iter().map(|(_, older)| older).collect();
        Ok((older, whole && !unread))
    }

    /// The last state of every object that was deleted, with the time of that; see
    /// [`Library::older`].
    pub fn deleted(&mut self) -> Result<(Vec<Older>, bool), Error> {
        // What cannot be read is not known to be gone.
        let gone = |place: &Place| S::PARTS || place.gone_ms.is_some();
        let places = std::mem::take(&mut self.places);
        let read = self.read_older(|at, unreadable| {
            places.get(&at).is_some_and(gone) && !unreadable.contains(&at)
        });
        self.places = places;
        let (mut older, whole) = read?;
        let whole = whole && self.unreadable.is_empty();
        // A part that cannot be read may be all that says an object is there. So then
        // only what is known to be deleted counts.
        let unsure = S::PARTS && !self.unreadable.is_empty();
        let mut seen = BTreeSet::new();
        older.retain(|(_, older)| {
            let known = !unsure || self.held.contains_key(&older.id);
            known && self.object(older.id).is_none() && seen.insert(older.id)
        });
        let older = older.into_iter().map(|(at, mut older)| {
            // Either there is a version that says so, or the only record has gone.
            let held = self.held.get(&older.id).map(|held| held.time_ms);
            let place = || self.places.get(&at)?.gone_ms;
            older.time_ms = held.or_else(place).unwrap_or(older.time_ms);
            older
        });
        Ok((older.collect(), whole))
    }

    /// States from the wanted records with the ids of those, the newest of each object
    /// first.
    fn read_older(
        &mut self,
        wanted: impl Fn(Id, &[Id]) -> bool,
    ) -> Result<(Vec<(Id, Older)>, bool), Error> {
        let (mut records, mut whole) = read_older(&mut self.disk, &self.layout, &self.unlocked)?;
        records.retain(|r| r.kind == RecordKind::Put && wanted(Id(r.object), &self.unreadable));
        records.sort_by_key(|r| std::cmp::Reverse((r.object, r.object_generation)));
        let read = records.iter().filter_map(|record| {
            let at = Id(record.object);
            let Ok(stored) = self.shelf.read(at, &record.content) else {
                whole = false;
                return None;
            };
            let after = S::follows(&stored);
            let (id, object, vouched) = S::past(stored)?;
            let time_ms = record.time_ms;
            if object.as_ref().is_some_and(|object| !shown(&object)) {
                return None;
            }
            let older = object.map(|object| Older {
                id,
                time_ms,
                object,
                vouched,
            });
            Some(State {
                at,
                after,
                time_ms,
                older,
            })
        });
        let states: Vec<State> = read.collect();
        let states = match S::PARTS {
            true => newest_first(states),
            false => states,
        };
        let listed = states.into_iter().filter_map(|s| Some((s.at, s.older?)));
        let mut read: Vec<(Id, Older)> = listed.collect();
        if S::PARTS {
            // The parts of an object change by turns.
            read.sort_by_key(|(_, older)| older.id);
            // A version is there twice, before it was sent and after it.
            read.dedup_by(|(_, older), (_, newer)| {
                let same = older.id == newer.id && older.object == newer.object;
                if same && newer.vouched.is_empty() {
                    std::mem::swap(older, newer);
                }
                same
            });
        }
        Ok((read, whole))
    }

    /// The notes that match, best first.
    pub fn search(&self, query: &Query, limit: usize) -> Results {
        self.index.search(query, limit)
    }

    /// Where the words of a query are in the title of one note.
    pub fn title_marks(&self, id: Id, query: &Query, limit: usize) -> Option<Vec<Range<usize>>> {
        self.index.title_marks(id, query, limit)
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
    !object.is_inner()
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
pub(crate) fn attachments(object: Option<&Object>, document: Option<&Document>) -> Vec<Id> {
    let named = inlines(document).filter_map(|kind| match kind {
        InlineKind::Attachment { id, .. } => Some(*id),
        _ => None,
    });
    let own = object.map(Object::attachments).unwrap_or_default();
    let mut ids: Vec<Id> = own.into_iter().chain(named).collect();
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
