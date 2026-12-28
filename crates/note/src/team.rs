//! The vault of a team space. An object can have several versions at once: the heads,
//! which came from the seats of the team and which no other version was made from, and
//! the one that the user has not sent yet (`docs/format.md` 15.10).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Anchor, Document};
use fastnotes_work::{NoteKind, NoteWork, Signed, TeamSnapshot};
use zeroize::Zeroizing;

use crate::cbor::{In, Out};
use crate::library::SaveError;
use crate::merge::{join, redone, Joined, Open, Pick};
use crate::shelf::{sealed, Made, Shelf, Shown, Taken, Write};
use crate::vouch::{read_vouched, vouched_bytes, written, Cause, Mine, Vouch, Written};
use crate::{derived, id, Damaged, Object, TooLong, MAX_OBJECT, MAX_VOUCHED};

/// The most versions that one follows.
pub const MAX_PARENTS: usize = 64;

const HEAD: u64 = 16;
const PENDING: u64 = 17;
const SIGNED: u64 = 18;
/// Records from here to there are for the exchange with the others (`docs/team-format.md`
/// §7).
const OTHERS: std::ops::RangeInclusive<u64> = 19..=22;

/// The seat under which is kept what counts for all: what was vouched for in the space
/// that this one was copied from. No seat has this id.
const EVERYONE: Id = Id([0; 16]);

/// Names a version of an object: the file it was sent in and its place there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VersionId {
    /// Whose file.
    pub seat: Id,
    /// Which one.
    pub number: u64,
    /// Which version in it, from 0.
    pub index: u32,
}

impl VersionId {
    /// How long it is as bytes.
    pub const LEN: usize = 28;

    /// As it is stored and sent.
    pub fn bytes(&self) -> [u8; Self::LEN] {
        let mut bytes = [0; Self::LEN];
        let number = self.number.to_le_bytes();
        let parts = [&self.seat.0[..], &number, &self.index.to_le_bytes()];
        for (to, from) in bytes.iter_mut().zip(parts.concat()) {
            *to = from;
        }
        bytes
    }

    /// Reads what [`VersionId::bytes`] gave.
    pub fn read(bytes: &[u8]) -> Result<Self, Damaged> {
        let (seat, rest) = bytes.split_first_chunk().ok_or(Damaged)?;
        let (number, index) = rest.split_first_chunk().ok_or(Damaged)?;
        Ok(VersionId {
            seat: Id(*seat),
            number: u64::from_le_bytes(*number),
            index: u32::from_le_bytes(index.try_into().map_err(|_| Damaged)?),
        })
    }
}

/// Someone's computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Member {
    /// Whose it is.
    pub person: Id,
    /// Whether that is the owner of the space.
    pub owner: bool,
}

/// What the user made of an object and has not sent.
#[derive(Clone, PartialEq, Eq)]
pub struct Pending {
    /// The versions whose content is all in this one.
    pub parents: Vec<VersionId>,
    /// All that the user vouches for in the object.
    pub vouched: Vec<Vouch>,
    /// What it became; `None` if it is deleted.
    pub object: Option<Object>,
}

/// Without what is in it.
impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Pending({:?})", self.parents)
    }
}

/// What is in a record of a team space.
#[derive(Clone, PartialEq, Eq)]
pub enum Stored {
    /// A version that was not sent.
    Pending(Id, Pending),
    /// A version of an object that came from a seat; `None` if it is deleted there.
    Head(Id, VersionId, Option<Object>),
    /// What a seat vouches for in an object.
    Signed(Id, Id, Vec<Vouch>),
    /// The version of this object that was not sent has gone, or this other one.
    Gone(Id, Option<VersionId>),
    /// Something about the exchange with the others.
    Other(Id, Zeroizing<Vec<u8>>),
}

/// Without what is in it.
impl std::fmt::Debug for Stored {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = match self {
            Stored::Pending(..) => "Pending",
            Stored::Head(..) => "Head",
            Stored::Signed(..) => "Signed",
            Stored::Gone(..) => "Gone",
            Stored::Other(..) => "Other",
        };
        write!(f, "{what}({})", self.record())
    }
}

/// A version of an object that was sent, by this seat or another, and checked.
#[derive(Clone)]
pub struct Arrived {
    /// Its name.
    pub id: VersionId,
    /// The object.
    pub object: Id,
    /// What it was made from.
    pub parents: Vec<VersionId>,
    /// All that its seat vouches for in the object.
    pub vouched: Vec<Vouch>,
    /// What counts for all, in the copy of another space.
    pub proven: Vec<Vouch>,
    /// What it holds; `None` if it is deleted.
    pub content: Option<Object>,
}

/// Without what is in it.
impl std::fmt::Debug for Arrived {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Arrived({}, {:?})", self.object, self.id)
    }
}

#[derive(Default)]
struct Versions {
    pending: Option<(Pending, u64)>,
    heads: BTreeMap<VersionId, (Option<Object>, u64)>,
    /// What the two states there are were both made from.
    base: Option<Object>,
    /// The heads whose content is all in what is shown.
    included: Vec<VersionId>,
}

/// The vault of a team space.
pub struct Team {
    pub(crate) work: TeamSnapshot,
    pub(crate) me: Id,
    /// The seat of this computer; none before anything is shared.
    seat: Option<Id>,
    members: HashMap<Id, Member>,
    versions: BTreeMap<Id, Versions>,
    /// By object and then by seat.
    signed: HashMap<Id, BTreeMap<Id, Vec<Vouch>>>,
    mine: HashMap<Id, Mine>,
    /// The objects of which someone has to choose between versions.
    open: BTreeSet<Id>,
    others: BTreeMap<Id, Zeroizing<Vec<u8>>>,
}

/// Without what is in it.
impl std::fmt::Debug for Team {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Team")
    }
}

impl Team {
    /// The space with this manager, as `me` sees it.
    pub fn new(manager: Id, me: Id) -> Self {
        Team {
            work: TeamSnapshot::new(manager),
            me,
            seat: None,
            members: HashMap::new(),
            versions: BTreeMap::new(),
            signed: HashMap::new(),
            mine: HashMap::new(),
            open: BTreeSet::new(),
            others: BTreeMap::new(),
        }
    }

    /// Says which seat is this one, who the manager is and who has the other seats.
    pub(crate) fn seat(&mut self, seat: Id, manager: Id, members: HashMap<Id, Member>) {
        if self.work.manager() != manager {
            // Every note is put in again after this.
            self.work = TeamSnapshot::new(manager);
        }
        if self.seat != Some(seat) {
            // What was shown so far was shown without knowing what this seat has sent.
            self.mine.clear();
        }
        (self.seat, self.members) = (Some(seat), members);
    }

    /// The records about the exchange with the others.
    pub(crate) fn others(&self) -> &BTreeMap<Id, Zeroizing<Vec<u8>>> {
        &self.others
    }

    /// The objects of which someone has to choose between versions.
    pub(crate) fn open(&self) -> &BTreeSet<Id> {
        &self.open
    }

    /// The versions that were not sent.
    pub(crate) fn pending(&self) -> impl Iterator<Item = (Id, &Pending)> {
        let all = self.versions.iter();
        all.filter_map(|(id, versions)| Some((*id, &versions.pending.as_ref()?.0)))
    }

    /// Only the people and this note, with who vouches for what in it.
    pub(crate) fn with(&self, note: NoteWork, document: &Document) -> TeamSnapshot {
        let mut alone = TeamSnapshot::new(self.work.manager());
        let people = self.work.notes();
        let people = people.filter(|note| matches!(note.kind, NoteKind::Person { .. }));
        for person in people {
            alone.replace(person.clone(), HashMap::new());
        }
        let logs = written(note.id, &note.title, document);
        let authors = self.authors(note.id, &logs, &self.vouched(note.id));
        alone.replace(note, authors);
        alone
    }

    /// All that the user vouches for in an object.
    fn vouched(&self, id: Id) -> Vec<Vouch> {
        if let Some(mine) = self.mine.get(&id) {
            return mine.vouched.clone();
        }
        self.recorded(id)
    }

    /// What the records say the user vouches for in an object.
    fn recorded(&self, id: Id) -> Vec<Vouch> {
        let versions = self.versions.get(&id);
        let pending = versions.and_then(|versions| versions.pending.as_ref());
        let sent = || self.signed.get(&id)?.get(&self.seat?);
        let list = pending.map(|(pending, _)| &pending.vouched).or_else(sent);
        list.cloned().unwrap_or_default()
    }

    /// Who wrote each log, for those that they vouch for from one of their seats. `mine`
    /// is what this one does.
    fn authors(&self, id: Id, logs: &[Written], mine: &[Vouch]) -> HashMap<Anchor, Signed> {
        let seats = self.signed.get(&id).into_iter().flatten();
        let others = seats.filter(|(seat, _)| Some(**seat) != self.seat);
        let others = others.filter_map(|(seat, list)| {
            let person = self.members.get(seat).map(|member| member.person);
            (person.is_some() || *seat == EVERYONE).then_some((person, &list[..]))
        });
        let lists: Vec<_> = others.chain([(Some(self.me), mine)]).collect();
        let signed = logs.iter().filter(|log| log.alone).filter_map(|log| {
            let of = lists
                .iter()
                .filter(|(person, _)| person.is_none_or(|p| p == log.by));
            let found: Vec<_> = of.filter_map(|(_, list)| find(list, &log.vouch)).collect();
            let reworded = !found.contains(&&log.vouch);
            let by = log.by;
            (!found.is_empty()).then_some((log.anchor, Signed { by, reworded }))
        });
        signed.collect()
    }

    /// See [`crate::library::Library::sent`].
    #[allow(clippy::type_complexity)]
    pub(crate) fn sent(&self) -> Vec<(Id, VersionId, Option<&Object>, Vec<Vouch>)> {
        let mut sent = Vec::new();
        for (id, versions) in &self.versions {
            let heads = versions.heads.iter();
            let heads = heads.filter(|(head, _)| self.counts(*id, head));
            let heads = heads.map(|(head, (object, _))| (*head, object.as_ref()));
            let heads: Vec<_> = heads.collect();
            // What is deleted for all is not in it.
            if heads.iter().any(|(_, object)| object.is_some()) {
                let one = |(head, object)| (*id, head, object, self.proven(*id, object));
                sent.extend(heads.into_iter().map(one));
            }
        }
        sent
    }

    /// What is vouched for in this version by who wrote it, as far as it was sent.
    fn proven(&self, id: Id, object: Option<&Object>) -> Vec<Vouch> {
        let Some(Object::Note(note)) = object else {
            return Vec::new();
        };
        let Ok(document) = Document::parse(note.text.clone()) else {
            return Vec::new();
        };
        let lists: Vec<_> = self.signed.get(&id).into_iter().flatten().collect();
        let by = |seat: &Id| self.members.get(seat).map(|member| member.person);
        let logs = written(id, &note.title, &document);
        let mut proven: Vec<Vouch> = logs
            .iter()
            .filter_map(|log| {
                let of = lists
                    .iter()
                    .filter(|(seat, _)| **seat == EVERYONE || by(seat) == Some(log.by));
                let found: Vec<_> = of.filter_map(|(_, list)| find(list, &log.vouch)).collect();
                // Other words than now only if there is nothing better.
                let same = found.iter().find(|vouch| **vouch == &log.vouch);
                same.or(found.first()).map(|vouch| **vouch)
            })
            .collect();
        proven.sort_unstable();
        proven.dedup_by_key(|vouch| vouch.log);
        proven
    }

    /// Whether a version counts: what someone wrote under the id of a person does not,
    /// unless the owner did.
    fn counts(&self, object: Id, version: &VersionId) -> bool {
        let owner = self.members.get(&version.seat).is_some_and(|m| m.owner);
        owner || !self.members.values().any(|member| member.person == object)
    }

    /// The versions of an object that stand next to each other, the one that was not sent
    /// last.
    pub(crate) fn states(&self, id: Id) -> Vec<(Option<VersionId>, Option<&Object>)> {
        let Some(versions) = self.versions.get(&id) else {
            return Vec::new();
        };
        let pending = versions.pending.as_ref().map(|(pending, _)| pending);
        let followed = |head: &VersionId| pending.is_some_and(|p| p.parents.contains(head));
        let heads = versions.heads.iter();
        let heads = heads.filter(|(head, _)| !followed(head) && self.counts(id, head));
        let heads = heads.map(|(head, (object, _))| (Some(*head), object.as_ref()));
        let pending = pending.map(|pending| (None, pending.object.as_ref()));
        heads.chain(pending).collect()
    }

    /// The states put together.
    pub(crate) fn joined(&self, id: Id) -> Joined {
        let all = self.states(id);
        let states: Vec<_> = all.iter().map(|(_, state)| *state).collect();
        let base = self.versions.get(&id).and_then(|v| v.base.as_ref());
        let mut joined = join(base, &states);
        // Only this computer has what was not sent, so only here it goes first.
        if let Some((None, Some(own @ Object::Note(_)))) = all.last() {
            if joined.open == [Open::Whole] {
                joined.object = Some((*own).clone());
            }
        }
        joined
    }

    /// The place among the states of the one that the user's work goes on from: what was
    /// not sent, else what this seat sent, else what is shown.
    fn own(
        &self,
        states: &[(Option<VersionId>, Option<&Object>)],
        joined: &Joined,
    ) -> Option<usize> {
        let pending = states.iter().position(|(head, _)| head.is_none());
        let whole = |open: &Open| matches!(open, Open::Deleted | Open::Whole);
        let lines = !joined.open.iter().any(whole);
        let sent = || {
            let by_me = |(head, _): &(Option<VersionId>, _)| {
                head.is_some_and(|head| Some(head.seat) == self.seat)
            };
            states.iter().rposition(by_me).filter(|_| lines)
        };
        let shown = || {
            let same = |(_, state): &(_, Option<&Object>)| *state == joined.object.as_ref();
            states.iter().position(same)
        };
        let first = || (!states.is_empty()).then_some(0);
        pending.or_else(sent).or_else(shown).or_else(first)
    }

    /// While something is to be chosen, what is shown may hold what others wrote. So what
    /// the user did to it is done to their own state. `None` if it is stored as it is.
    fn on_own(&self, made: &Made) -> Result<Option<Object>, SaveError> {
        let (Some(Object::Note(new)), Some(Object::Note(before))) = (made.object, made.before)
        else {
            return Ok(None);
        };
        let joined = self.joined(made.id);
        // The screen stays apart from what was not sent as long as this counts as open,
        // even if the lines no longer pair so that there is something to choose.
        let apart = !joined.open.is_empty() || self.open.contains(&made.id);
        if !apart || matches!(made.cause, Cause::Chosen) {
            return Ok(None);
        }
        let states = self.states(made.id);
        let at = self.own(&states, &joined);
        let states: Vec<_> = states.into_iter().map(|(_, state)| state).collect();
        let pick = if at == Some(0) {
            Pick::First
        } else {
            Pick::Second
        };
        let settled = joined.settle(&states, pick);
        let own = at.and_then(|at| states.get(at).copied().flatten());
        let Some(Object::Note(own)) = settled.as_ref().or(own) else {
            return Ok(None);
        };
        let Some(note) = redone(before, new, own) else {
            // What is shown would fit, unless it is too long by itself.
            made.object.map(Object::to_bytes).transpose()?;
            return Err(SaveError::TwoVersions);
        };
        Ok(Some(Object::Note(Box::new(note))))
    }

    /// The two states of each object that has just as many, by the versions they are or
    /// were made from, unless it is known what both came from.
    pub(crate) fn pairs(&self) -> Vec<(Id, [Vec<VersionId>; 2])> {
        let several = self.versions.iter().filter(|(_, versions)| {
            let count = versions.heads.len() + usize::from(versions.pending.is_some());
            count > 1 && versions.base.is_none()
        });
        let pair = |(id, versions): (&Id, &Versions)| {
            let states = self.states(*id);
            let [first, second] = &states[..] else {
                return None;
            };
            let from = |state: &Option<VersionId>| match state {
                Some(head) => vec![*head],
                None => {
                    let pending = versions.pending.as_ref();
                    pending.map_or(Vec::new(), |(pending, _)| pending.parents.clone())
                }
            };
            Some((*id, [from(&first.0), from(&second.0)]))
        };
        several.filter_map(pair).collect()
    }

    /// Says what the two states of an object were made from.
    pub(crate) fn base(&mut self, id: Id, base: Option<Object>) {
        if let Some(versions) = self.versions.get_mut(&id) {
            versions.base = base;
        }
    }

    /// The records that change when these versions come. Those of this seat take the
    /// place of what was not sent.
    pub(crate) fn arrive(&self, versions: Vec<Arrived>) -> Result<Vec<Write<Stored>>, TooLong> {
        let mut heads: BTreeMap<(Id, VersionId), Option<Object>> = BTreeMap::new();
        let mut gone: BTreeSet<(Id, Option<VersionId>)> = BTreeSet::new();
        let mut lists: BTreeMap<(Id, Id), Vec<Vouch>> = BTreeMap::new();
        for version in versions {
            let object = version.object;
            let there = self.versions.get(&object).map(|versions| &versions.heads);
            for parent in version.parents {
                let new = heads.remove(&(object, parent)).is_some();
                if !new && there.is_some_and(|heads| heads.contains_key(&parent)) {
                    gone.insert((object, Some(parent)));
                }
            }
            if Some(version.id.seat) == self.seat {
                gone.insert((object, None));
            }
            if version.content.is_some() {
                lists.insert((object, version.id.seat), version.vouched);
            }
            if !version.proven.is_empty() {
                let all = lists.entry((object, EVERYONE)).or_insert_with(|| {
                    let known = self.signed.get(&object).and_then(|l| l.get(&EVERYONE));
                    known.cloned().unwrap_or_default()
                });
                all.extend(version.proven);
                all.sort_unstable();
                all.dedup_by_key(|vouch| vouch.log);
            }
            heads.insert((object, version.id), version.content);
        }
        let gone = gone
            .into_iter()
            .map(|(object, version)| Stored::Gone(object, version));
        let heads = heads.into_iter();
        let heads = heads.map(|((object, id), content)| Stored::Head(object, id, content));
        let lists = lists.into_iter();
        let lists = lists.map(|((object, seat), list)| Stored::Signed(object, seat, list));
        gone.chain(heads).chain(lists).map(Stored::write).collect()
    }
}

fn find<'a>(list: &'a [Vouch], vouch: &Vouch) -> Option<&'a Vouch> {
    let at = list.binary_search_by_key(&vouch.log, |vouch| vouch.log);
    at.ok().and_then(|at| list.get(at))
}

impl sealed::Sealed for Team {}

impl Shelf for Team {
    type Stored = Stored;
    const PARTS: bool = true;

    fn read(&self, record: Id, bytes: &[u8]) -> Result<Stored, Damaged> {
        let stored = Stored::read(record, bytes)?;
        (stored.record() == record).then_some(stored).ok_or(Damaged)
    }

    fn follows(stored: &Stored) -> Vec<Id> {
        let Stored::Pending(id, pending) = stored else {
            return Vec::new();
        };
        let head = |version: &VersionId| Stored::Head(*id, *version, None).record();
        pending.parents.iter().map(head).collect()
    }

    fn past(stored: Stored) -> Option<(Id, Option<Object>, Vec<Vouch>)> {
        match stored {
            Stored::Pending(id, pending) => Some((id, pending.object, pending.vouched)),
            Stored::Head(id, _, object) => Some((id, object, Vec::new())),
            _ => None,
        }
    }

    fn take(&mut self, stored: Stored, time_ms: u64) -> Taken {
        let id = match stored {
            Stored::Pending(id, pending) => {
                self.versions.entry(id).or_default().pending = Some((pending, time_ms));
                id
            }
            Stored::Head(id, version, object) => {
                let versions = self.versions.entry(id).or_default();
                versions.heads.insert(version, (object, time_ms));
                versions.base = None;
                id
            }
            Stored::Gone(id, version) => {
                let versions = self.versions.entry(id).or_default();
                match version {
                    Some(version) => drop(versions.heads.remove(&version)),
                    None => versions.pending = None,
                }
                versions.base = None;
                if versions.pending.is_none() && versions.heads.is_empty() {
                    self.versions.remove(&id);
                }
                id
            }
            Stored::Signed(id, seat, vouched) => {
                self.signed.entry(id).or_default().insert(seat, vouched);
                id
            }
            Stored::Other(record, bytes) => {
                self.others.insert(record, bytes);
                return Taken::Aside;
            }
        };
        Taken::Part(id)
    }

    fn state(&mut self, id: Id) -> Option<(Option<Object>, u64)> {
        let joined = self.joined(id);
        let states = self.states(id);
        let whole = joined.open.is_empty();
        // Of versions that nobody chose from yet, only the one that the user's work goes
        // on from is said to be in what they write. What was not sent has its own list.
        let one = self.own(&states, &joined).and_then(|at| states.get(at));
        let one = one.and_then(|(head, _)| *head);
        let heads = states.iter().map(|(head, _)| *head);
        let included = heads.filter(|head| whole || *head == one);
        let included = included.flatten().collect();
        self.open.remove(&id);
        let versions = self.versions.get_mut(&id)?;
        versions.included = included;
        let times = versions.heads.values().map(|(_, time)| *time);
        let time = times
            .chain(versions.pending.iter().map(|(_, time)| *time))
            .max();
        if !whole {
            self.open.insert(id);
        }
        Some((joined.object, time?))
    }

    fn write(&self, made: &Made) -> Result<Vec<Write<Stored>>, SaveError> {
        let id = made.id;
        if made.object.is_some_and(Object::is_inner) {
            return Err(SaveError::TooLong);
        }
        let vouched = match made.object {
            Some(object) => {
                let logs = match (object, made.document) {
                    (Object::Note(note), Some(document)) => written(id, &note.title, document),
                    _ => Vec::new(),
                };
                let new;
                let mine = match self.mine.get(&id) {
                    Some(mine) => mine,
                    None => {
                        new = Mine::new(self.vouched(id));
                        &new
                    }
                };
                mine.next(&logs, self.me, made.cause)
            }
            // Deleting takes back nothing that was said.
            None => self.vouched(id),
        };
        let none = Versions::default();
        let versions = self.versions.get(&id).unwrap_or(&none);
        let pending = versions.pending.as_ref();
        let mut parents = pending.map_or(Vec::new(), |(pending, _)| pending.parents.clone());
        // Who chooses, or deletes, has seen that there are several.
        let all = made.object.is_none() || matches!(made.cause, Cause::Chosen);
        let more: Vec<VersionId> = match all {
            true => versions.heads.keys().copied().collect(),
            false => versions.included.clone(),
        };
        for head in more {
            if parents.len() < MAX_PARENTS && !parents.contains(&head) {
                parents.push(head);
            }
        }
        parents.sort_unstable();
        if made.object.is_none() && parents.is_empty() {
            return Ok(vec![Stored::Gone(id, None).write()?]);
        }
        let object = match self.on_own(made)? {
            Some(object) => Some(object),
            None => made.object.cloned(),
        };
        let pending = Pending {
            parents,
            vouched,
            object,
        };
        Ok(vec![Stored::Pending(id, pending).write()?])
    }

    /// A team has no sensitive notes.
    fn show(&mut self, note: NoteWork, document: &Document, shown: Shown, _: bool) {
        let id = note.id;
        let logs = written(id, &note.title, document);
        if matches!(shown, Shown::Made | Shown::Chosen) {
            // What was just written is what is vouched for now.
            let versions = self.versions.get(&id);
            let pending = versions.and_then(|versions| versions.pending.as_ref());
            let vouched = pending.map(|(pending, _)| pending.vouched.clone());
            let vouched = vouched.unwrap_or_default();
            let mine = self.mine.entry(id).or_default();
            // What was chosen is as others made it.
            let own = shown == Shown::Made;
            mine.show(&logs, document.text(), self.me, &vouched, own);
            if !own {
                mine.forget_brought();
            }
            self.settled(id);
        } else {
            // What the user made stays theirs if it comes back just as it was.
            let same = |mine: &Mine| mine.vouched == self.recorded(id);
            let own = shown == Shown::Again && self.mine.get(&id).is_some_and(same);
            let vouched = self.vouched(id);
            let mine = self.mine.entry(id).or_default();
            mine.show(&logs, document.text(), self.me, &vouched, own);
            if !own {
                mine.forget_brought();
            }
        }
        let authors = self.authors(id, &logs, &self.vouched(id));
        self.work.replace(note, authors);
    }

    /// What was vouched for in it stays, as deleting takes back nothing that was said.
    fn remove(&mut self, id: Id) {
        self.work.remove(id);
        self.settled(id);
    }

    fn notes(&self) -> impl Iterator<Item = &NoteWork> {
        self.work.notes()
    }
}

impl Team {
    /// After the user wrote: whether nothing is left to choose, and what is shown is what
    /// everything comes to.
    fn settled(&mut self, id: Id) {
        if !self.open.contains(&id) {
            return;
        }
        let joined = self.joined(id);
        let states = self.states(id);
        let shown = states.last().and_then(|(_, own)| *own);
        let same = shown == joined.object.as_ref();
        if joined.open.is_empty() && same {
            let heads = states.iter().filter_map(|(head, _)| *head).collect();
            self.open.remove(&id);
            if let Some(versions) = self.versions.get_mut(&id) {
                versions.included = heads;
            }
        }
    }
}

impl Write<Stored> {
    /// A record about the exchange with the others, which needs these files.
    pub fn exchange(record: Id, bytes: Zeroizing<Vec<u8>>, files: Vec<Id>) -> Self {
        Write {
            record,
            content: Some(bytes.clone()),
            files,
            stored: Stored::Other(record, bytes),
        }
    }
}

impl Stored {
    /// The id of the record it belongs into.
    pub fn record(&self) -> Id {
        let pending = |id: &Id| derived(b"fastnotes/v1/team-pending", &[&id.0]);
        let head = |id: &Id, version: &VersionId| {
            derived(b"fastnotes/v1/team-head", &[&id.0, &version.bytes()])
        };
        match self {
            Stored::Pending(id, _) | Stored::Gone(id, None) => pending(id),
            Stored::Head(id, version, _) | Stored::Gone(id, Some(version)) => head(id, version),
            Stored::Signed(id, seat, _) => derived(b"fastnotes/v1/team-signed", &[&id.0, &seat.0]),
            Stored::Other(record, _) => *record,
        }
    }

    pub(crate) fn write(self) -> Result<Write<Stored>, TooLong> {
        Ok(Write {
            record: self.record(),
            content: self.content()?,
            files: Vec::new(),
            stored: self,
        })
    }

    fn content(&self) -> Result<Option<Zeroizing<Vec<u8>>>, TooLong> {
        let list = |vouched: &[Vouch]| match vouched.len() {
            0 => None,
            1..=MAX_VOUCHED => Some(vouched_bytes(vouched)),
            _ => Some(Vec::new()),
        };
        // What counts for all is only as long as the notes are.
        let (kind, id, name, parents, vouched, object) = match self {
            Stored::Pending(id, p) => {
                let vouched = list(&p.vouched);
                (
                    PENDING,
                    id,
                    None,
                    &p.parents[..],
                    vouched,
                    p.object.as_ref(),
                )
            }
            Stored::Head(id, version, object) => {
                let name = version.bytes().to_vec();
                (HEAD, id, Some(name), &[][..], None, object.as_ref())
            }
            Stored::Signed(id, seat, vouched) => {
                let vouched = match (*seat, vouched.is_empty()) {
                    (EVERYONE, false) => Some(vouched_bytes(vouched)),
                    _ => list(vouched),
                };
                (SIGNED, id, Some(seat.0.to_vec()), &[][..], vouched, None)
            }
            Stored::Gone(..) => return Ok(None),
            Stored::Other(_, bytes) => return Ok(Some(bytes.clone())),
        };
        if vouched.as_ref().is_some_and(Vec::is_empty) || parents.len() > MAX_PARENTS {
            return Err(TooLong);
        }
        let object = object.map(Object::to_bytes).transpose()?;
        let there = [
            name.is_some(),
            !parents.is_empty(),
            vouched.is_some(),
            object.is_some(),
        ];
        let size = object.as_ref().map_or(0, |object| object.len())
            + vouched.as_ref().map_or(0, Vec::len)
            + 32 * parents.len()
            + 128;
        let mut bytes = Zeroizing::new(Vec::with_capacity(size));
        let mut out = Out(&mut bytes);
        out.map(2 + there.iter().filter(|there| **there).count());
        out.uint(0);
        out.uint(kind);
        out.uint(1);
        out.bytes(&id.0);
        if let Some(name) = name {
            out.uint(2);
            out.bytes(&name);
        }
        if !parents.is_empty() {
            out.uint(3);
            out.array(parents.len());
            for parent in parents {
                out.bytes(&parent.bytes());
            }
        }
        if let Some(vouched) = vouched {
            out.uint(4);
            out.bytes(&vouched);
        }
        if let Some(object) = object {
            out.uint(5);
            out.bytes(&object);
        }
        Ok(Some(bytes))
    }

    fn read(record: Id, bytes: &[u8]) -> Result<Self, Damaged> {
        let mut input = In(bytes);
        let pairs = input.map(16)?;
        let kind = input.key(0)?.uint()?;
        if OTHERS.contains(&kind) {
            return Ok(Stored::Other(record, Zeroizing::new(bytes.to_vec())));
        }
        let object = id(input.key(1)?)?;
        let mut name = None;
        let mut pending = Pending {
            parents: Vec::new(),
            vouched: Vec::new(),
            object: None,
        };
        for _ in 2..pairs {
            // Their order is checked when it is written again.
            match input.uint()? {
                2 => name = Some(input.bytes()?),
                3 => {
                    for _ in 0..input.array(MAX_PARENTS)? {
                        pending.parents.push(VersionId::read(input.bytes()?)?);
                    }
                }
                4 => pending.vouched = read_vouched(input.bytes()?)?,
                5 => {
                    let bytes = input.bytes()?;
                    if bytes.len() > MAX_OBJECT {
                        return Err(Damaged);
                    }
                    let object = Object::from_bytes(bytes)?;
                    if let Object::Note(note) = &object {
                        Document::parse(note.text.clone()).map_err(|_| Damaged)?;
                    }
                    pending.object = Some(object);
                }
                _ => return Err(Damaged),
            }
        }
        let ordered = pending.parents.is_sorted_by(|a, b| a < b);
        if !ordered || pending.object.as_ref().is_some_and(Object::is_inner) {
            return Err(Damaged);
        }
        let stored = match (kind, name) {
            (PENDING, None) => Stored::Pending(object, pending),
            (HEAD, Some(name)) => Stored::Head(object, VersionId::read(name)?, pending.object),
            (SIGNED, Some(seat)) => {
                let seat = Id(seat.try_into().map_err(|_| Damaged)?);
                Stored::Signed(object, seat, pending.vouched)
            }
            _ => return Err(Damaged),
        };
        // There is one way to write it.
        let again = stored.content().map_err(|_| Damaged)?;
        let same = again.is_some_and(|again| **again == *bytes);
        same.then_some(stored).ok_or(Damaged)
    }
}
