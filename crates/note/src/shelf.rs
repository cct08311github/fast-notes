//! How the personal vault and that of a team space differ: how an object is kept, and
//! what is known of who wrote the logs in it (`docs/format.md` 15.9, 15.10).

use std::collections::{HashMap, HashSet};

use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Anchor, Document};
use fastnotes_work::{NoteKind, NoteWork, PersonalSnapshot, TeamSnapshot};
use zeroize::Zeroizing;

use crate::cbor::{In, Out};
use crate::{derived, id, key, Damaged, Object, TooLong, MAX_OBJECT};

/// Stands for one log, exactly as it is written, below one task, by one person.
pub type Print = [u8; 16];

/// The most logs one person can vouch for in one object.
const MAX_PRINTS: usize = 65_536;
/// A version that has not been sent to the others.
const PENDING: u64 = 17;

/// What a vault holds and is read for. Only the two kinds of vault have it.
pub trait Shelf: sealed::Sealed {
    /// The record an object is kept in.
    fn record(&self, object: Id) -> Id;

    /// What to store of an object, and what is vouched for with it.
    fn write(
        &self,
        id: Id,
        object: &Object,
        document: Option<&Document>,
    ) -> Result<(Zeroizing<Vec<u8>>, Vec<Print>), TooLong>;

    /// Reads what [`Shelf::write`] gave for this record.
    fn read(&self, record: Id, bytes: &[u8]) -> Result<(Id, Object, Vec<Print>), Damaged>;

    /// Puts in a note in place of what was read from it before.
    fn show(&mut self, note: NoteWork, document: &Document, vouched: &[Print]);

    /// Takes out a note.
    fn remove(&mut self, id: Id);

    /// All notes, by id.
    fn notes(&self) -> impl Iterator<Item = &NoteWork>;
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::Personal {}
    impl Sealed for super::Team {}
}

/// The personal vault: an object is a record, and everything is its owner's.
#[derive(Debug)]
pub struct Personal(pub(crate) PersonalSnapshot);

impl Personal {
    /// The vault of this person.
    pub fn new(me: Id) -> Self {
        Personal(PersonalSnapshot::new(me))
    }
}

impl Shelf for Personal {
    fn record(&self, object: Id) -> Id {
        object
    }

    fn write(
        &self,
        id: Id,
        object: &Object,
        _: Option<&Document>,
    ) -> Result<(Zeroizing<Vec<u8>>, Vec<Print>), TooLong> {
        debug_assert!(!matches!(object, Object::Space(space) if space.id() != id));
        Ok((object.to_bytes()?, Vec::new()))
    }

    fn read(&self, record: Id, bytes: &[u8]) -> Result<(Id, Object, Vec<Print>), Damaged> {
        match Object::from_bytes(bytes)? {
            Object::Space(space) if space.id() != record => Err(Damaged),
            object => Ok((record, object, Vec::new())),
        }
    }

    fn show(&mut self, note: NoteWork, _: &Document, _: &[Print]) {
        self.0.replace(note);
    }

    fn remove(&mut self, id: Id) {
        self.0.remove(id);
    }

    fn notes(&self) -> impl Iterator<Item = &NoteWork> {
        self.0.notes()
    }
}

/// The vault of a team space. So far it holds only versions that were not sent yet: the
/// exchange with the others is not there, and what it will add stays unread.
#[derive(Debug)]
pub struct Team {
    pub(crate) work: TeamSnapshot,
    pub(crate) me: Id,
}

impl Team {
    /// The space with this manager, as `me` sees it.
    pub fn new(manager: Id, me: Id) -> Self {
        Team {
            work: TeamSnapshot::new(manager),
            me,
        }
    }

    /// Only the people and this note, in which I vouch for what is mine.
    pub(crate) fn with(&self, note: NoteWork, document: &Document) -> TeamSnapshot {
        let mut alone = Team::new(self.work.manager(), self.me);
        let people = self.work.notes();
        let people = people.filter(|note| matches!(note.kind, NoteKind::Person { .. }));
        for person in people {
            alone.work.replace(person.clone(), HashMap::new());
        }
        let mine = self.mine(note.id, document);
        alone.show(note, document, &mine);
        alone.work
    }

    /// What I vouch for. No version of another person is there yet that one of these
    /// logs could be from.
    fn mine(&self, id: Id, document: &Document) -> Vec<Print> {
        let logs = prints(id, document).into_iter();
        let mine = logs.filter(|log| log.by == self.me);
        let mut mine: Vec<Print> = mine.map(|log| log.print).collect();
        mine.sort_unstable();
        mine.dedup();
        mine
    }
}

impl Shelf for Team {
    fn record(&self, object: Id) -> Id {
        derived(b"fastnotes/v1/team-pending", &[&object.0])
    }

    fn write(
        &self,
        id: Id,
        object: &Object,
        document: Option<&Document>,
    ) -> Result<(Zeroizing<Vec<u8>>, Vec<Print>), TooLong> {
        if matches!(object, Object::Space(_)) {
            return Err(TooLong);
        }
        let mine = document.map(|document| self.mine(id, document));
        let mine = mine.unwrap_or_default();
        if mine.len() > MAX_PRINTS {
            return Err(TooLong);
        }
        let inner = object.to_bytes()?;
        Ok((pending(id, &mine, &inner), mine))
    }

    fn read(&self, record: Id, bytes: &[u8]) -> Result<(Id, Object, Vec<Print>), Damaged> {
        if bytes.len() > MAX_OBJECT + MAX_PRINTS * 16 + 64 {
            return Err(Damaged);
        }
        let mut input = In(bytes);
        let pairs = input.map(4)?;
        if key(&mut input, 0)?.uint()? != PENDING {
            return Err(Damaged);
        }
        let object = id(key(&mut input, 1)?)?;
        let mut vouched = Vec::new();
        if pairs == 4 {
            let bytes = key(&mut input, 4)?.bytes()?;
            let all = bytes.chunks(16).map(Print::try_from);
            vouched = all.collect::<Result<_, _>>().map_err(|_| Damaged)?;
        }
        let inner = key(&mut input, 5)?.bytes()?;
        let ordered = vouched.windows(2).all(|two| matches!(two, [a, b] if a < b));
        let same = **pending(object, &vouched, inner) == *bytes;
        if !ordered || vouched.len() > MAX_PRINTS || !same || self.record(object) != record {
            return Err(Damaged);
        }
        match Object::from_bytes(inner)? {
            Object::Space(_) => Err(Damaged),
            read => Ok((object, read, vouched)),
        }
    }

    fn show(&mut self, note: NoteWork, document: &Document, vouched: &[Print]) {
        let vouched: HashSet<&Print> = vouched.iter().collect();
        let known = prints(note.id, document).into_iter();
        let known = known.filter(|log| vouched.contains(&log.print));
        let authors: HashMap<Anchor, Id> = known.map(|log| (log.anchor, log.by)).collect();
        self.work.replace(note, authors);
    }

    fn remove(&mut self, id: Id) {
        self.work.remove(id);
    }

    fn notes(&self) -> impl Iterator<Item = &NoteWork> {
        self.work.notes()
    }
}

fn pending(id: Id, vouched: &[Print], object: &[u8]) -> Zeroizing<Vec<u8>> {
    let size = object.len() + 16 * vouched.len() + 64;
    let mut bytes = Zeroizing::new(Vec::with_capacity(size));
    let mut out = Out(&mut bytes);
    out.map(if vouched.is_empty() { 3 } else { 4 });
    out.uint(0);
    out.uint(PENDING);
    out.uint(1);
    out.bytes(&id.0);
    if !vouched.is_empty() {
        out.uint(4);
        out.bytes(vouched.as_flattened());
    }
    out.uint(5);
    out.bytes(object);
    bytes
}

/// A log that can be vouched for.
struct Vouch {
    anchor: Anchor,
    by: Id,
    print: Print,
}

/// The logs of a note that say who wrote them and that nothing else in it can be taken
/// for: they and the task above them have a name that no other line has.
fn prints(id: Id, document: &Document) -> Vec<Vouch> {
    let mut names: HashMap<Anchor, usize> = HashMap::new();
    for anchor in document.lines().iter().filter_map(|l| l.fields().anchor) {
        *names.entry(anchor).or_default() += 1;
    }
    let alone = |anchor: &Anchor| names.get(anchor) == Some(&1);
    // The kind and the title do not change what the logs are.
    let read = NoteWork::read(id, NoteKind::Plain, "", document);
    let below = read.tasks.iter().filter_map(|task| {
        let name = task.at.anchor.filter(alone)?;
        Some(task.logs.iter().map(move |log| (Some(name), log)))
    });
    let loose = read.loose_logs.iter().map(|log| (None, log));
    below
        .flatten()
        .chain(loose)
        .filter_map(|(task, log)| {
            let (anchor, by) = (log.at.anchor.filter(alone)?, log.by?);
            let range = document.lines().get(log.at.line)?.range();
            let line = document.text().get(range)?;
            let line = line.trim_start_matches([' ', '\t']);
            let line = line.strip_suffix('\n').unwrap_or(line);
            let line = line.strip_suffix('\r').unwrap_or(line);
            let task = task.as_ref().map_or("", Anchor::as_str).as_bytes();
            let length = [u8::try_from(task.len()).ok()?];
            let parts: [&[u8]; 5] = [&id.0, &by.0, &length, task, line.as_bytes()];
            let print = derived(b"fastnotes/v1/team-log", &parts).0;
            Some(Vouch { anchor, by, print })
        })
        .collect()
}
