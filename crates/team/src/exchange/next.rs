//! A space that takes the place of another (`docs/team-format.md` §8). The owner makes it
//! from what is in their vault, without who has left, and with another key. The others go
//! there once the owner has said that all of it is in the folder.

use std::collections::{BTreeMap, BTreeSet};

use fastnotes_core::id::Id;
use fastnotes_note::library::{Library, SaveError};
use fastnotes_note::{Object, Team};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};
use zeroize::Zeroizing;

use super::{damaged, refused, room, write, Batch, Exchange, Trouble, BATCH, CONTENT};
use crate::change::{Change, Copied, Head, Version, MAX_PARTS};
use crate::receive::Received;
use crate::record::{Entry, Stage};
use crate::roster::{Admission, Done, Origin, Role, Roster, Seen};
use crate::seat::{SeatKeys, Signing};

/// A space that takes the place of another, as it is in the folder.
#[derive(Clone, Debug)]
pub struct Next {
    /// Its list, up to where the owner has said that it is whole.
    list: Vec<Vec<u8>>,
    roster: Roster,
}

impl Next {
    /// The space with this list, if it is finished and was made from the one with `before`.
    pub(crate) fn read(space: Id, list: Vec<Vec<u8>>, before: &Roster) -> Option<Self> {
        let mut entries = list.iter();
        let mut roster = Roster::begin(space, entries.next()?).ok()?;
        for entry in entries {
            roster.add(entry).ok()?;
        }
        let good = roster.done.is_some() && roster.goes_on_from(before);
        good.then_some(Next { list, roster })
    }

    /// Its id.
    pub fn space(&self) -> Id {
        self.roster.space
    }

    /// The entries of its list.
    pub fn list(&self) -> &[Vec<u8>] {
        &self.list
    }

    /// How often this was done before, with this time.
    pub fn count(&self) -> u64 {
        count(&self.roster)
    }

    /// The seats of which another file is in it than what came here.
    pub(super) fn split_from(&self, received: &Received) -> BTreeSet<Id> {
        let taken = self.roster.done.iter().flat_map(|done| &done.taken);
        let split = taken.filter(|seen| is_split(received, seen));
        split.map(|seen| seen.seat).collect()
    }
}

/// How often a space was made anew, up to this one.
fn count(roster: &Roster) -> u64 {
    let origin = roster.origin.and_then(|origin| origin.rebuilt);
    origin.unwrap_or(0)
}

/// Whether another file of the seat came here than this one.
pub(super) fn is_split(received: &Received, seen: &Seen) -> bool {
    let ours = received.file(seen.seat, seen.number);
    ours.is_some_and(|ours| ours.hash != seen.hash)
}

/// A space that was made from another and is not in any vault or folder yet.
#[derive(Debug)]
pub struct Built {
    /// Its id.
    pub space: Id,
    /// The entries of its list.
    pub list: Vec<Vec<u8>>,
    /// The files with all that is in it.
    files: Vec<Vec<u8>>,
}

impl Exchange {
    /// Whether this vault makes the copy of another space and is not done yet.
    pub fn is_building(&self) -> bool {
        self.state.stage.is_some()
    }

    /// How many entries of the list the others may see. The last one says that the copy is
    /// whole, so it waits until that is so.
    pub fn listed(&self) -> u32 {
        let len = self.received.roster().len();
        len.saturating_sub(u32::from(self.is_building()))
    }

    /// The space that takes the place of this one, if it is certain which does and that it
    /// was made from this one.
    pub fn next(&self) -> Option<&Next> {
        let (next, only) = self.newest()?;
        // A seat with two files is why it was made, and only one of them can be in it.
        let known =
            |seat: &Id| next.roster.seat(*seat).is_none() || self.received.stopped(*seat).is_some();
        let split = next.split_from(&self.received);
        (only && !self.is_another(next) && split.iter().all(known)).then_some(next)
    }

    /// The seats of which something else is in it than here.
    pub fn split_in(&self, next: &Next) -> BTreeSet<Id> {
        next.split_from(&self.received)
    }

    /// That with the highest count, and whether there is but one such.
    fn newest(&self) -> Option<(&Next, bool)> {
        // One from before the newest that was ever seen is not gone to.
        let count = self.next.iter().map(Next::count).max();
        let count = count.filter(|count| *count >= self.state.replaced)?;
        let mut all = self.next.iter().filter(|next| next.count() == count);
        Some((all.next()?, all.next().is_none()))
    }

    /// Whether it has the count of those that were seen and is not the only one of them
    /// that ever was. Only the owner can say which of them is right.
    fn is_another(&self, next: &Next) -> bool {
        let seen = self.state.replaced_by;
        next.count() == self.state.replaced && seen != Some(next.space())
    }

    /// Whether this computer has a seat in it.
    pub fn is_in(&self, next: &Next) -> bool {
        next.roster.seat(self.seat()).is_some()
    }

    /// Whether something is in it that never came here.
    pub fn is_behind(&self, next: &Next) -> bool {
        let mut taken = next.roster.done.iter().flat_map(|done| &done.taken);
        taken.any(|seen| self.received.file(seen.seat, seen.number).is_none())
    }

    /// Whose seats are in it, if this computer has one.
    pub fn people(&self, next: &Next) -> BTreeMap<Id, Zeroizing<String>> {
        let Ok(key) = next.roster.key_for(&self.keys) else {
            return BTreeMap::new();
        };
        let seats = next.roster.seats.iter();
        let names =
            seats.filter_map(|seat| Some((seat.person, next.roster.name(seat, &key).ok()?)));
        names.collect()
    }

    pub(super) fn note_next(&mut self, found: Vec<(Id, Vec<Vec<u8>>)>) {
        let before = self.received.roster();
        // Those that never were finished count as well.
        let started = found.iter().filter_map(|(space, list)| {
            let first = Roster::begin(*space, list.first()?).ok()?;
            first.goes_on_from(before).then(|| count(&first))
        });
        self.started = started.fold(self.started, u64::max);
        let next = found
            .into_iter()
            .filter_map(|(space, list)| Next::read(space, list, before));
        self.next = next.collect();
        self.looked = true;
        // Once seen, it has taken the place of this one, whether it stays or not.
        let newest = self
            .newest()
            .map(|(next, only)| (next.count(), next.space(), only));
        if let Some((count, space, only)) = newest {
            // Which one it is, only as long as no two of one count were seen.
            if count > self.state.replaced {
                self.state.replaced = count;
                self.state.replaced_by = only.then_some(space);
            } else if !only {
                self.state.replaced_by = None;
            }
        }
    }

    pub(super) fn next_trouble(&self) -> Option<Trouble> {
        let Some((newest, only)) = self.newest() else {
            // Before the folder was listed, nothing is known of whether it is there.
            return (self.looked && self.state.replaced > 0).then_some(Trouble::Replaced);
        };
        let two_seen = newest.count() == self.state.replaced && self.state.replaced_by.is_none();
        match self.next() {
            _ if !only || two_seen => Some(Trouble::TwoNext),
            _ if self.is_another(newest) => Some(Trouble::ChangedNext),
            None => Some(Trouble::OtherNext),
            Some(next) => (!self.is_in(next)).then_some(Trouble::Out),
        }
    }

    /// Makes a space from this one, with these seats of it besides that of this computer,
    /// which has these keys there. If `owner` has the key of this list, it takes the place
    /// of this space; else it is another one, of whom this computer belongs to.
    pub fn build<D: Disk>(
        &self,
        library: &mut Library<D, Team>,
        (owner, keys): (&Signing, &SeatKeys),
        keep: &[(Id, Role)],
        rng: &mut impl Rng,
    ) -> Result<Built, Error> {
        if library.sent().is_empty() {
            return Err(ErrorKind::NotFound.into());
        }
        let roster = self.received.roster();
        let own = roster.seat(self.seat()).ok_or(ErrorKind::Damaged)?;
        let count = count(roster).max(self.started).saturating_add(1);
        let name = roster.name(own, &self.key).map_err(damaged)?;
        let first = Admission {
            keys: keys.public(),
            role: Role::Owner,
            person: own.person,
            name: &name,
            invite: None,
        };
        let origin = Origin {
            space: roster.space,
            rebuilt: (owner.public() == roster.owner).then_some(count),
        };
        let mut key = Zeroizing::new([0; 32]);
        rng.fill(&mut *key)?;
        let (mut next, key, list) = Roster::found(owner, &first, key, Some(origin), rng)?;
        let mut list = Vec::from(list);
        for (seat, role) in keep {
            let seat = roster.seat(*seat).ok_or(ErrorKind::NotFound)?;
            let name = roster.name(seat, &self.key).map_err(damaged)?;
            let who = Admission {
                keys: seat.keys,
                role: *role,
                person: seat.person,
                name: &name,
                invite: None,
            };
            let entry = next.admit(owner, &key, &who, rng)?;
            next.add(&entry).map_err(refused)?;
            list.push(entry);
        }

        let mut files = Vec::new();
        let mut last = [0; 32];
        for change in self.contents(library)? {
            let head = Head {
                before: last,
                roster: next.len(),
                roster_hash: *next.last(),
                seen: Vec::new(),
            };
            let by = (keys.public().id(), &keys.signing);
            let number = files.len() as u64 + 1;
            let (file, hash) = change.file(&key, by, number, &head, rng)?;
            files.push(file);
            last = hash;
        }
        let mut taken: Vec<Seen> = roster
            .seats
            .iter()
            .filter_map(|seat| self.received.last(seat.id))
            .map(|kept| Seen {
                seat: kept.seat,
                number: kept.number,
                hash: kept.hash,
            })
            .collect();
        taken.sort_unstable_by_key(|seen| seen.seat.0);
        let done = Done {
            taken,
            last: files.len() as u64,
            hash: last,
        };
        list.push(next.finish(owner, done)?);
        Ok(Built {
            space: next.space,
            list,
            files,
        })
    }

    /// All that was sent, as it goes into a copy of the space.
    fn contents<D: Disk>(&self, library: &Library<D, Team>) -> Result<Vec<Change>, Error> {
        let mut changes = vec![Change::default()];
        let mut size = 0;
        let mut named: BTreeSet<Id> = BTreeSet::new();
        for (object, from, content, vouched) in library.sent() {
            let version = Version {
                object,
                parents: Vec::new(),
                vouched: Vec::new(),
                content: content.cloned(),
                copied: Some(Copied { from, vouched }),
            };
            let len = room(&version).map_err(|_| ErrorKind::TooLarge)?;
            // Those that are not in any file of the copy yet.
            let ids = content.map(Object::attachments).unwrap_or_default();
            let ids = ids.into_iter();
            let new = ids.filter(|id| self.files.contains_key(id) && !named.contains(id));
            let new: BTreeSet<Id> = new.collect();
            let full = |change: &Change| {
                let count = change.versions.len();
                let much = size + len > CONTENT || change.files.len() + new.len() > MAX_PARTS;
                count == MAX_PARTS || count > 0 && much
            };
            if changes.last().is_some_and(full) {
                changes.push(Change::default());
                size = 0;
            }
            size += len;
            let Some(change) = changes.last_mut() else {
                continue;
            };
            for id in new {
                if let Some(file) = self.files.get(&id) {
                    named.insert(id);
                    change.files.push(file.attached.clone());
                }
            }
            change.versions.push(version);
        }
        for change in &mut changes {
            change.files.sort_by_cached_key(|file| file.id().0);
        }
        Ok(changes)
    }

    /// Takes in what was made with [`Exchange::build`], as everyone will. Then it goes to
    /// the folder, after [`Exchange::take_over`] has brought the attachments.
    pub fn adopt<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        built: Built,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        self.state.stage = Some(Stage::Gather);
        let seat = self.seat();
        let mut batch = Batch::default();
        batch.files.push(write(Entry::State(self.state.clone())));
        for file in built.files {
            let checked = self.received.check(&self.key, seat, &file);
            let checked = checked.map_err(|_| Error::new(ErrorKind::Damaged))?;
            self.keep(library, checked, &file, &mut batch, clock, rng)?;
            if batch.files.len() >= BATCH {
                batch.store(library, clock, rng)?;
            }
        }
        batch.store(library, clock, rng)?;
        if !self.received.is_whole() {
            return Err(Error::new(ErrorKind::Damaged).into());
        }
        Ok(())
    }

    /// Has the copy looked at once it is in the folder, and lets the others go there when
    /// all of it is right. Gives whether there is more to do.
    pub(super) fn see_to_copy(&mut self) -> bool {
        let ready = self.received.is_whole() && self.is_uploaded();
        if self.state.stage != Some(Stage::Check) || !ready {
            return false;
        }
        match &mut self.repair {
            None => self.check_copy(),
            Some(repair) if repair.left() > 0 => {}
            // One that began before all was there does not say that all of it is.
            Some(repair) if !repair.last => self.check_copy(),
            // Nobody else has anything to do there yet.
            Some(repair) if repair.wrong() > 0 => repair.replace(),
            Some(repair) if repair.lost() > 0 => return false,
            Some(_) => (self.state.stage, self.repair) = (None, None),
        }
        true
    }

    /// Begins the check after which the others may go on in the copy.
    fn check_copy(&mut self) {
        self.repair = None;
        self.repair();
        self.repair.iter_mut().for_each(|repair| repair.last = true);
    }
}
