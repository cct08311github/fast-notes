//! What has been taken in so far, and whether the next file of a seat may be, too (§5).
//! The answer about what a member did wrong depends on nothing but the file, the list
//! and the files it names, so that every computer comes to the same one.

use std::collections::HashMap;

use fastnotes_core::id::Id;
use fastnotes_note::{Damaged, Object};
use fastnotes_work::NoteKind;

use crate::change::{Change, Head, Placed, Version, VersionId};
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
    /// The object of each version in it.
    pub objects: Vec<Id>,
}

/// The list of members and the files of each.
#[derive(Clone, Debug)]
pub struct Received {
    roster: Roster,
    seats: HashMap<Id, Vec<Kept>>,
    stopped: HashMap<Id, Stop>,
}

impl Received {
    /// Before the first file.
    pub fn new(roster: Roster) -> Self {
        Received {
            roster,
            seats: HashMap::new(),
            stopped: HashMap::new(),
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

    /// The object of a version that was taken in.
    pub fn object(&self, version: VersionId) -> Option<Id> {
        let file = self.file(version.seat, version.number)?;
        file.objects
            .get(usize::try_from(version.index).ok()?)
            .copied()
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
        let there = self.roster.hash(head.roster);
        if *there.ok_or(Wait::Roster(head.roster))? != head.roster_hash {
            return Err(Stop::Roster.into());
        }
        self.check_seen(last, &head)?;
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
            objects: change.versions.iter().map(|v| v.object).collect(),
        };
        for (index, version) in change.versions.iter().enumerate() {
            self.check_version(&kept, index, version, member.role)?;
        }
        Ok((kept, change))
    }

    fn check_seen(&self, last: Option<&Kept>, head: &Head) -> Result<(), Refusal> {
        let known = |seen: &Seen| {
            let seat = self.roster.seat(seen.seat);
            seat.is_some_and(|seat| seat.number <= head.roster)
        };
        let more = |before: &Seen| {
            let now = head.seen.iter().find(|seen| seen.seat == before.seat);
            now.is_some_and(|now| now.number >= before.number)
        };
        let before = last.map_or(&[][..], |last| &last.seen);
        if !head.seen.iter().all(known) || !before.iter().all(more) {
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
        version: &Version,
        role: Role,
    ) -> Result<(), Stop> {
        let object = version.object;
        let of_object = |parent: &VersionId| {
            let there = if parent.seat != file.seat {
                let seen = file.seen.iter().find(|seen| seen.seat == parent.seat);
                let seen = seen.is_some_and(|seen| parent.number <= seen.number);
                seen.then(|| self.object(*parent)).flatten()
            } else if parent.number == file.number {
                let at = usize::try_from(parent.index).ok();
                at.and_then(|at| file.objects.get(..index)?.get(at).copied())
            } else {
                self.object(*parent)
            };
            there == Some(object)
        };
        if !version.parents.iter().all(of_object) {
            return Err(Stop::Parents);
        }
        let person = matches!(
            &version.content,
            Some(Object::Note(note)) if matches!(note.kind, NoteKind::Person { .. })
        );
        if role != Role::Owner && (person || self.is_person(object, file.roster)) {
            return Err(Stop::Person);
        }
        if version.copied.is_some() && !self.is_copy(file.seat, file.number) {
            return Err(Stop::Copied);
        }
        Ok(())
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

    /// Whether a version counts: what someone wrote under the id of a person before that
    /// one came never does, unless the owner did.
    pub fn counts(&self, version: VersionId, object: Id) -> bool {
        let seat = self.roster.seat(version.seat);
        seat.is_some_and(|seat| seat.role == Role::Owner)
            || !self.is_person(object, self.roster.len())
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
        let other = self.genuine(seat, number, file);
        let ours = self.file(seat, number).map(|ours| ours.hash);
        ours.zip(other).is_some_and(|(ours, other)| ours != other)
    }

    /// The hash of a file, if it is that of this seat with this number.
    pub fn genuine(&self, seat: Id, number: u64, file: &[u8]) -> Option<Hash> {
        let member = self.roster.seat(seat)?;
        let file = Placed::at(self.roster.space, seat, number, file).ok()?;
        Some(file.signed(&member.keys.signing).ok()?.hash())
    }
}
