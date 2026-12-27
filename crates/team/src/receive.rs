//! What has been taken in so far, and whether the next file of a seat may be, too (§5).
//! The answer about what a member did wrong depends on nothing but the file, the list
//! and the files it names, so that every computer comes to the same one.

use std::collections::{BTreeMap, HashMap, HashSet};

use fastnotes_core::id::Id;
use fastnotes_note::{Damaged, Member, Object, VersionId};
use fastnotes_work::NoteKind;

use crate::change::{Change, Head, Placed, Version};
use crate::roster::{Role, Roster, Seen};
use crate::seat::SpaceKey;
use crate::{Hash, Refused};

/// Why a file is not taken in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not now. It is tried again, and nobody but this seat is held up by it.
    Wait(Wait),
    /// Never, nor anything else of this seat.
    Stop(Stop),
}

/// What a file is waiting for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    /// The file that belongs there: this one is damaged, or by someone else.
    File,
    /// The seat is not in the list yet.
    Seat,
    /// A later version of the program.
    Program,
    /// The list up to this entry.
    Roster(u32),
    /// The end of the copy of another space.
    Copy,
    /// This file of another seat, which its writer has seen.
    Other(Id, u64),
    /// Its writer has seen another file of that seat than this computer. Which of them is
    /// at fault is known once both files are there.
    Differs(Seen),
}

/// What a member did that the program never does. The numbers are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// It may only read.
    Reader = 1,
    /// The file is not put together as it has to be.
    Form,
    /// It does not follow the file before it, or there are two with one number.
    Forked,
    /// It names another entry of the list than there is.
    Roster,
    /// It has seen less than the file before it, or a seat that was not there.
    Seen,
    /// It cannot be read with the key, or what it says cannot be.
    Content,
    /// It says that it was made from what it cannot have been.
    Parents,
    /// Only the owner says who someone is.
    Person,
    /// It says that it was copied from another space.
    Copied,
}

impl Stop {
    const ALL: [Stop; 9] = [
        Stop::Reader,
        Stop::Form,
        Stop::Forked,
        Stop::Roster,
        Stop::Seen,
        Stop::Content,
        Stop::Parents,
        Stop::Person,
        Stop::Copied,
    ];

    /// The one that was stored as this number.
    pub fn from_number(number: u64) -> Option<Self> {
        Self::ALL.into_iter().find(|stop| *stop as u64 == number)
    }
}

impl From<Wait> for Refusal {
    fn from(wait: Wait) -> Self {
        Refusal::Wait(wait)
    }
}

impl From<Stop> for Refusal {
    fn from(stop: Stop) -> Self {
        Refusal::Stop(stop)
    }
}

/// What is kept of a file that was taken in, besides its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    /// Whose it is.
    pub seat: Id,
    /// Its number.
    pub number: u64,
    /// Its hash.
    pub hash: Hash,
    /// The last entry of the list that its writer knew.
    pub roster: u32,
    /// What its writer had seen of the others.
    pub seen: Vec<Seen>,
    /// The versions in it.
    pub versions: Vec<Made>,
}

/// What is kept of a version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Made {
    /// Of which object.
    pub object: Id,
    /// From which others.
    pub parents: Vec<VersionId>,
    /// Whether it says who someone is.
    pub person: bool,
}

impl Made {
    fn of(version: &Version) -> Self {
        let person = |object: &Object| match object {
            Object::Note(note) => matches!(note.kind, NoteKind::Person { .. }),
            _ => false,
        };
        Made {
            object: version.object,
            parents: version.parents.clone(),
            person: version.content.as_ref().is_some_and(person),
        }
    }
}

/// The list of members and the files of each.
#[derive(Clone, Debug)]
pub struct Received {
    roster: Roster,
    seats: HashMap<Id, Vec<Kept>>,
    stopped: BTreeMap<Id, Stop>,
}

impl Received {
    /// Before the first file.
    pub fn new(roster: Roster) -> Self {
        Received {
            roster,
            seats: HashMap::new(),
            stopped: BTreeMap::new(),
        }
    }

    /// The list of members.
    pub fn roster(&self) -> &Roster {
        &self.roster
    }

    /// The next entry of the list. If it is refused, nothing has changed.
    pub fn enter(&mut self, file: &[u8]) -> Result<(), Refused> {
        self.roster.add(file)
    }

    /// The last file of a seat.
    pub fn last(&self, seat: Id) -> Option<&Kept> {
        self.seats.get(&seat)?.last()
    }

    /// The number of the next file of a seat.
    pub fn next(&self, seat: Id) -> u64 {
        self.last(seat).map_or(1, |last| last.number + 1)
    }

    /// A file that was taken in.
    pub fn file(&self, seat: Id, number: u64) -> Option<&Kept> {
        let at = usize::try_from(number.checked_sub(1)?).ok()?;
        self.seats.get(&seat)?.get(at)
    }

    /// A version that was taken in.
    pub fn version(&self, id: VersionId) -> Option<&Made> {
        let file = self.file(id.seat, id.number)?;
        file.versions.get(usize::try_from(id.index).ok()?)
    }

    /// The version that all of these and all of those were made from, or are, and from
    /// which nothing else is that both have; `None` if there is not one such.
    pub fn base(&self, these: &[VersionId], those: &[VersionId]) -> Option<VersionId> {
        let [these, those] = [these, those].map(|from| self.behind(from.to_vec()));
        let both: Vec<VersionId> = these.intersection(&those).copied().collect();
        let parents = both.iter().filter_map(|id| self.version(*id));
        let older = self.behind(parents.flat_map(|made| made.parents.clone()).collect());
        let mut last = both.into_iter().filter(|id| !older.contains(id));
        last.next().filter(|_| last.next().is_none())
    }

    /// These versions and all that they were made from.
    fn behind(&self, mut from: Vec<VersionId>) -> HashSet<VersionId> {
        let mut found = HashSet::new();
        while let Some(id) = from.pop() {
            if found.insert(id) {
                let made = self.version(id);
                from.extend(made.iter().flat_map(|made| &made.parents));
            }
        }
        found
    }

    /// What the next file of a seat has to say about where it belongs.
    pub fn head(&self, seat: Id) -> Head {
        Head {
            before: self.last(seat).map_or([0; 32], |last| last.hash),
            roster: self.roster.len(),
            roster_hash: *self.roster.last(),
            seen: self.seen(seat),
        }
    }

    /// The last file of every seat but this, as its own next one has to name them.
    pub fn seen(&self, by: Id) -> Vec<Seen> {
        let files = self.seats.values().filter_map(|files| files.last());
        let mut seen: Vec<_> = files
            .filter(|file| file.seat != by)
            .map(|file| Seen {
                seat: file.seat,
                number: file.number,
                hash: file.hash,
            })
            .collect();
        seen.sort_unstable_by_key(|seen| seen.seat.0);
        seen
    }

    /// Why nothing more is taken from a seat.
    pub fn stopped(&self, seat: Id) -> Option<Stop> {
        self.stopped.get(&seat).copied()
    }

    /// The seats that nothing more is taken from, by id.
    pub fn stops(&self) -> impl Iterator<Item = (Id, Stop)> + '_ {
        self.stopped.iter().map(|(seat, stop)| (*seat, *stop))
    }

    /// Takes nothing more from a seat. The first reason stays.
    pub fn stop(&mut self, seat: Id, why: Stop) {
        self.stopped.entry(seat).or_insert(why);
    }

    /// Whether all is there that this space has from another, if it has.
    pub fn is_whole(&self) -> bool {
        let Some(done) = &self.roster.done else {
            return self.roster.origin.is_none();
        };
        let builder = self.roster.builder();
        let last = builder.and_then(|seat| self.file(seat.id, done.last));
        last.is_some_and(|last| last.hash == done.hash)
    }

    /// Whether this file may follow those of the seat that are there. It is not in yet:
    /// that is for [`Received::add`], once it is stored.
    pub fn check(&self, key: &SpaceKey, seat: Id, file: &[u8]) -> Result<(Kept, Change), Refusal> {
        if let Some(stop) = self.stopped(seat) {
            return Err(stop.into());
        }
        let number = self.next(seat);
        let file = Placed::at(self.roster.space, seat, number, file).map_err(|_| Wait::File)?;
        let member = self.roster.seat(seat).ok_or(Wait::Seat)?;
        let file = file.signed(&member.keys.signing).map_err(|_| Wait::File)?;
        if member.role == Role::Reader {
            return Err(Stop::Reader.into());
        }
        let head = file.head().map_err(|refused| match refused {
            Refused::Newer => Refusal::from(Wait::Program),
            Refused::Damaged => Stop::Form.into(),
        })?;
        let last = self.last(seat);
        if head.before != last.map_or([0; 32], |last| last.hash) {
            return Err(Stop::Forked.into());
        }
        // What is wrong for all comes first, then what this computer lacks.
        if head.roster < last.map_or(member.number, |last| last.roster) {
            return Err(Stop::Roster.into());
        }
        // It has seen less than it had, however long the list turns out to be.
        if !has_seen_as_much(last, &head) {
            return Err(Stop::Seen.into());
        }
        let there = self.roster.hash(head.roster);
        if *there.ok_or(Wait::Roster(head.roster))? != head.roster_hash {
            return Err(Stop::Roster.into());
        }
        self.check_seen(&head)?;
        if self.roster.origin.is_some() && self.roster.done.is_none() {
            return Err(Wait::Copy.into());
        }

        let change = file.open(key).map_err(|Damaged| Stop::Content)?;
        let kept = Kept {
            seat,
            number,
            hash: file.hash(),
            roster: head.roster,
            seen: head.seen,
            versions: change.versions.iter().map(Made::of).collect(),
        };
        for (index, version) in kept.versions.iter().enumerate() {
            self.check_version(&kept, index, version, member.role)?;
        }
        let copied = change.versions.iter().any(|v| v.copied.is_some());
        if copied && !self.is_copy(seat, number) {
            return Err(Stop::Copied.into());
        }
        Ok((kept, change))
    }

    fn check_seen(&self, head: &Head) -> Result<(), Refusal> {
        let known = |seen: &Seen| {
            let seat = self.roster.seat(seen.seat);
            seat.is_some_and(|seat| seat.number <= head.roster)
        };
        if !head.seen.iter().all(known) {
            return Err(Stop::Seen.into());
        }
        for seen in &head.seen {
            let file = self.file(seen.seat, seen.number);
            let file = file.ok_or(Wait::Other(seen.seat, seen.number))?;
            if file.hash != seen.hash {
                return Err(Wait::Differs(*seen).into());
            }
        }
        Ok(())
    }

    fn check_version(
        &self,
        file: &Kept,
        index: usize,
        version: &Made,
        role: Role,
    ) -> Result<(), Stop> {
        let find = |parent: &VersionId| {
            if parent.seat != file.seat {
                let seen = file.seen.iter().find(|seen| seen.seat == parent.seat)?;
                let there = parent.number <= seen.number;
                there.then(|| self.version(*parent)).flatten()
            } else if parent.number == file.number {
                let at = usize::try_from(parent.index).ok()?;
                file.versions.get(..index)?.get(at)
            } else {
                self.version(*parent)
            }
        };
        let mut person = version.person || self.is_person(version.object, file.roster);
        for parent in &version.parents {
            let made = find(parent).filter(|made| made.object == version.object);
            // Nor does anyone else put something in place of what says who someone is.
            person |= made.ok_or(Stop::Parents)?.person;
        }
        if role != Role::Owner && person {
            return Err(Stop::Person);
        }
        Ok(())
    }

    /// Whose the seats are.
    pub fn members(&self) -> HashMap<Id, Member> {
        let seats = self.roster.seats.iter().map(|seat| {
            let member = Member {
                person: seat.person,
                owner: seat.role == Role::Owner,
            };
            (seat.id, member)
        });
        seats.collect()
    }

    /// Whether this is the id of someone who is in the list up to this entry.
    fn is_person(&self, object: Id, roster: u32) -> bool {
        let mut seats = self.roster.seats.iter();
        seats.any(|seat| seat.person == object && seat.number <= roster)
    }

    /// Whether this file is one of those with what is from another space.
    fn is_copy(&self, seat: Id, number: u64) -> bool {
        let builder = self.roster.builder().map(|seat| seat.id);
        let done = self.roster.done.as_ref();
        builder == Some(seat) && done.is_some_and(|done| number <= done.last)
    }

    /// Adds a file that was checked, or was there before the program started. Only the
    /// next of a seat in the list fits.
    pub fn add(&mut self, file: Kept) -> Result<(), Damaged> {
        if self.roster.seat(file.seat).is_none() || file.number != self.next(file.seat) {
            return Err(Damaged);
        }
        self.seats.entry(file.seat).or_default().push(file);
        Ok(())
    }

    /// Whether this file proves that the seat signed two with this number, one of which was
    /// taken in here.
    pub fn is_split_by(&self, seat: Id, number: u64, file: &[u8]) -> bool {
        let other = self.roster.genuine(seat, number, file);
        let ours = self.file(seat, number).map(|ours| ours.hash);
        ours.zip(other).is_some_and(|(ours, other)| ours != other)
    }
}

/// Whether this names every seat that the file before it named, with no smaller number.
fn has_seen_as_much(last: Option<&Kept>, head: &Head) -> bool {
    let more = |before: &Seen| {
        let now = head.seen.iter().find(|seen| seen.seat == before.seat);
        now.is_some_and(|now| now.number >= before.number)
    };
    last.map_or(&[][..], |last| &last.seen).iter().all(more)
}
