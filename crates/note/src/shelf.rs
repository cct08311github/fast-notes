//! How the personal vault and that of a team space differ: how an object is kept, and
//! what is known of who wrote the logs in it (`docs/format.md` 15.9, 15.10).

use std::collections::HashMap;

use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Anchor, Document};
use fastnotes_work::{NoteKind, NoteWork, PersonalSnapshot, Signed, TeamSnapshot};
use zeroize::Zeroizing;

use crate::cbor::{In, Out};
use crate::vouch::{written, Cause, Mine, Vouch, Written};
use crate::{derived, id, key, Damaged, Object, TooLong, MAX_OBJECT};

/// The most logs one person can vouch for in one object.
const MAX_VOUCHED: usize = 65_536;
/// A version that has not been sent to the others.
const PENDING: u64 = 17;

/// What a vault holds and is read for. Only the two kinds of vault have it.
pub trait Shelf: sealed::Sealed {
    /// The record an object is kept in.
    fn record(&self, object: Id) -> Id;

    /// What to store of an object in place of the one that is shown, and what is vouched
    /// for with it.
    fn write(
        &self,
        id: Id,
        object: &Object,
        document: Option<&Document>,
        cause: Cause,
    ) -> Result<(Zeroizing<Vec<u8>>, Vec<Vouch>), TooLong>;

    /// Reads what [`Shelf::write`] gave for this record.
    fn read(&self, record: Id, bytes: &[u8]) -> Result<(Id, Object, Vec<Vouch>), Damaged>;

    /// Puts in a note in place of what was read from it before; `own` if the user has
    /// just made it so.
    fn show(&mut self, note: NoteWork, document: &Document, vouched: &[Vouch], own: bool);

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
        _: Cause,
    ) -> Result<(Zeroizing<Vec<u8>>, Vec<Vouch>), TooLong> {
        debug_assert!(!matches!(object, Object::Space(space) if space.id() != id));
        Ok((object.to_bytes()?, Vec::new()))
    }

    fn read(&self, record: Id, bytes: &[u8]) -> Result<(Id, Object, Vec<Vouch>), Damaged> {
        match Object::from_bytes(bytes)? {
            Object::Space(space) if space.id() != record => Err(Damaged),
            object => Ok((record, object, Vec::new())),
        }
    }

    fn show(&mut self, note: NoteWork, _: &Document, _: &[Vouch], _: bool) {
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
    mine: HashMap<Id, Mine>,
}

impl Team {
    /// The space with this manager, as `me` sees it.
    pub fn new(manager: Id, me: Id) -> Self {
        Team {
            work: TeamSnapshot::new(manager),
            me,
            mine: HashMap::new(),
        }
    }

    /// Only the people and this note, with what I vouch for in it so far.
    pub(crate) fn with(&self, note: NoteWork, document: &Document) -> TeamSnapshot {
        let mut alone = Team::new(self.work.manager(), self.me);
        let people = self.work.notes();
        let people = people.filter(|note| matches!(note.kind, NoteKind::Person { .. }));
        for person in people {
            alone.work.replace(person.clone(), HashMap::new());
        }
        let mine = self.mine.get(&note.id);
        let vouched = mine.map_or(&[][..], |mine| &mine.vouched);
        alone.show(note, document, vouched, true);
        alone.work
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
        cause: Cause,
    ) -> Result<(Zeroizing<Vec<u8>>, Vec<Vouch>), TooLong> {
        if matches!(object, Object::Space(_)) {
            return Err(TooLong);
        }
        let logs = match (object, document) {
            (Object::Note(note), Some(document)) => written(id, &note.title, document),
            _ => Vec::new(),
        };
        let new = Mine::default();
        let mine = self.mine.get(&id).unwrap_or(&new);
        let mine = mine.next(&logs, self.me, cause);
        if mine.len() > MAX_VOUCHED {
            return Err(TooLong);
        }
        let inner = object.to_bytes()?;
        Ok((pending(id, &mine, &inner), mine))
    }

    fn read(&self, record: Id, bytes: &[u8]) -> Result<(Id, Object, Vec<Vouch>), Damaged> {
        if bytes.len() > MAX_OBJECT + MAX_VOUCHED * 32 + 64 {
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
            let vouch = |bytes: &[u8]| {
                let (log, words) = bytes.split_at_checked(16)?;
                Some(Vouch {
                    log: log.try_into().ok()?,
                    words: words.try_into().ok()?,
                })
            };
            let all = bytes.chunks(32).map(vouch);
            vouched = all.collect::<Option<_>>().ok_or(Damaged)?;
        }
        let inner = key(&mut input, 5)?.bytes()?;
        let ordered = vouched
            .windows(2)
            .all(|two| matches!(two, [a, b] if a.log < b.log));
        let same = **pending(object, &vouched, inner) == *bytes;
        if !ordered || vouched.len() > MAX_VOUCHED || !same || self.record(object) != record {
            return Err(Damaged);
        }
        match Object::from_bytes(inner)? {
            Object::Space(_) => Err(Damaged),
            read => Ok((object, read, vouched)),
        }
    }

    fn show(&mut self, note: NoteWork, document: &Document, vouched: &[Vouch], own: bool) {
        let logs = written(note.id, &note.title, document);
        self.mine
            .entry(note.id)
            .or_default()
            .show(&logs, document.text(), self.me, vouched, own);
        self.work.replace(note, signed(&logs, vouched));
    }

    /// What was vouched for in it stays, as deleting takes back nothing that was said.
    fn remove(&mut self, id: Id) {
        self.work.remove(id);
    }

    fn notes(&self) -> impl Iterator<Item = &NoteWork> {
        self.work.notes()
    }
}

/// Who wrote each log, for those that are vouched for.
fn signed(logs: &[Written], vouched: &[Vouch]) -> HashMap<Anchor, Signed> {
    let vouched: HashMap<_, _> = vouched.iter().map(|v| (v.log, v.words)).collect();
    let logs = logs.iter().filter(|log| log.alone);
    let signed = logs.filter_map(|log| {
        let words = vouched.get(&log.vouch.log)?;
        let signed = Signed {
            by: log.by,
            reworded: *words != log.vouch.words,
        };
        Some((log.anchor, signed))
    });
    signed.collect()
}

fn pending(id: Id, vouched: &[Vouch], object: &[u8]) -> Zeroizing<Vec<u8>> {
    let size = object.len() + 32 * vouched.len() + 64;
    let mut bytes = Zeroizing::new(Vec::with_capacity(size));
    let mut out = Out(&mut bytes);
    out.map(if vouched.is_empty() { 3 } else { 4 });
    out.uint(0);
    out.uint(PENDING);
    out.uint(1);
    out.bytes(&id.0);
    if !vouched.is_empty() {
        out.uint(4);
        let parts = vouched.iter().flat_map(|vouch| [vouch.log, vouch.words]);
        out.bytes(parts.collect::<Vec<_>>().as_flattened());
    }
    out.uint(5);
    out.bytes(object);
    bytes
}
