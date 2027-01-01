//! Taking over what is in another vault: that of a seat that this computer had before, or
//! that of the space whose place this one takes (`docs/team-format.md` §7, §8).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use fastnotes_core::id::Id;
use fastnotes_note::library::{Library, SaveError};
use fastnotes_note::{Object, Pending, Team, VersionId, MAX_PARENTS};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::Error;

use super::next::is_split;
use super::{readable, write, write_file, Exchange, LOAD};
use crate::receive::Stop;
use crate::record::{Attachment, Entry, Moved, Stage};
use crate::Hash;

/// How far [`Exchange::take_over`] came.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Over {
    /// More is there to be taken over after the next errand.
    Again,
    /// Something has to be sent from here first, or has to come.
    Later,
    /// All of it is here. These objects changed.
    Done(BTreeSet<Id>),
}

/// What the others have of what the seat before this one wrote.
struct Known {
    /// Its files with their hashes, or only the number of the last if the space is another.
    files: Result<HashMap<u64, Hash>, u64>,
    /// What the versions that it may have written from are called here.
    versions: HashMap<VersionId, VersionId>,
}

impl Known {
    fn has(&self, number: u64, hash: Option<Hash>) -> bool {
        match &self.files {
            Ok(files) => hash.is_some() && files.get(&number).copied() == hash,
            Err(last) => number <= *last,
        }
    }

    /// These versions as they are called here, or what those that nobody has were made from.
    fn from(
        &self,
        lost: &HashMap<VersionId, Vec<VersionId>>,
        parents: &[VersionId],
    ) -> Vec<VersionId> {
        let mut found = BTreeSet::new();
        for parent in parents {
            match lost.get(parent) {
                Some(before) => found.extend(before),
                None => found.extend(self.versions.get(parent)),
            }
        }
        found.into_iter().take(MAX_PARENTS).collect()
    }
}

impl Exchange {
    /// Takes over what another vault has: files that are gone from the folder, attachments,
    /// and what it did not send, as what this seat did not send. That vault wrote for
    /// another seat of the user, or is that of the space whose place this one takes. It can
    /// be done again and again.
    pub fn take_over<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        from: (&Exchange, &mut Library<D, Team>),
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<Over, SaveError> {
        let taken = self.take_from(library, from, clock, rng);
        self.kept(library, taken)
    }

    fn take_from<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        (from, there): (&Exchange, &mut Library<D, Team>),
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<Over, SaveError> {
        let same = from.key.space == self.key.space;
        if same && self.bring_files(from, there)?
            || self.bring_attachments(library, from, there, clock, rng)?
        {
            return Ok(Over::Again);
        }
        if self.state.stage == Some(Stage::Gather) && self.received.is_whole() {
            let mut state = self.state.clone();
            state.stage = Some(Stage::Check);
            let record = write(Entry::State(state.clone()));
            library.receive(Vec::new(), vec![record], clock, rng)?;
            self.state = state;
            return Ok(Over::Again);
        }
        if self.is_building() || !self.received.is_whole() {
            return Ok(Over::Later);
        }
        let known = self.known_of(library, from)?;
        let (mut left, unread) = from.left(there, &known)?;
        // Counted anew each time, so that it is told again if the program stopped
        // before the old vault was put away.
        self.left_behind = unread;
        if self.state.moved.is_some() {
            // What was written here since must not give way to what is there.
            return Ok(Over::Done(BTreeSet::new()));
        }
        // What is here already does not have to be said again.
        left.retain(|(id, pending)| {
            let states = library.states(*id);
            // A copy may have a newer version instead of the one that was deleted.
            // Leave the deletion beside it, but not a deletion of an unshared draft.
            if pending.object.is_none() && pending.parents.is_empty() && states.is_empty() {
                return false;
            }
            let own = |(version, content): (Option<VersionId>, Option<&Object>)| {
                let here = version.is_none_or(|version| version.seat == self.seat());
                (here || !same) && content == pending.object.as_ref()
            };
            !states.into_iter().any(own)
        });
        if library
            .pending()
            .any(|(id, _)| left.iter().any(|(other, _)| *other == id))
        {
            return Ok(Over::Later);
        }
        let objects = left
            .iter()
            .filter_map(|(_, pending)| pending.object.as_ref());
        let named: BTreeSet<Id> = objects.flat_map(Object::attachments).collect();
        let (mut writes, mut new) = (Vec::new(), Vec::new());
        for id in named {
            let file = from
                .files
                .get(&id)
                .filter(|_| !self.files.contains_key(&id));
            let Some(file) = file else {
                continue;
            };
            // Without one that is damaged there, too, the note is still of use.
            let Some(sealed) = readable(self.carry(from, there, file, rng))? else {
                continue;
            };
            library.put_sealed(id, &sealed)?;
            let file = Attachment {
                attached: file.attached.clone(),
                here: true,
                new: true,
            };
            writes.push(write_file(&file));
            new.push((id, file));
        }
        let builder = self.received.roster().builder().map(|seat| seat.id);
        let made = !same && builder == Some(self.seat());
        let mut state = self.state.clone();
        state.moved = Some(match made || !self.may_write() {
            true => Moved::Shared,
            false => Moved::Here,
        });
        writes.push(write(Entry::State(state.clone())));
        // Who may only read now keeps what they had not sent, but it stays here.
        let changed = library.take_over(left, writes, clock, rng)?;
        self.state = state;
        self.files.extend(new);
        self.put_back();
        self.merge(library)?;
        Ok(Over::Done(changed))
    }

    /// The file of an attachment for this space, from that vault.
    fn carry<D: Disk>(
        &self,
        from: &Exchange,
        there: &mut Library<D, Team>,
        file: &Attachment,
        rng: &mut impl Rng,
    ) -> Result<Vec<u8>, Error> {
        let sealed = there.sealed(file.attached.id(), file.attached.len)?;
        let bytes = file.attached.open(&from.key, &sealed)?;
        match from.key.space == self.key.space {
            true => Ok(sealed),
            false => file.attached.seal(&self.key, &bytes, rng),
        }
    }

    /// Has files taken in from there that did not come from the folder. Gives whether
    /// there are any.
    fn bring_files<D: Disk>(
        &mut self,
        from: &Exchange,
        there: &mut Library<D, Team>,
    ) -> Result<bool, Error> {
        let mut load = 0;
        for seat in from.received.roster().seats.iter().map(|seat| seat.id) {
            let last = match seat == from.seat() {
                // The others never had the rest.
                true => from.state.uploaded,
                false => from.received.next(seat).saturating_sub(1),
            };
            if self.received.stopped(seat).is_some() {
                continue;
            }
            for number in self.received.next(seat)..=last {
                if load >= LOAD {
                    return Ok(true);
                }
                // It may still come from the folder.
                let Some(file) = readable(from.original(there, (seat, number)))? else {
                    break;
                };
                load += file.len() as u64;
                self.here.insert((seat, number), file);
            }
        }
        Ok(load > 0)
    }

    /// Takes attachments from there that did not come from the folder yet. Gives whether
    /// there were any.
    fn bring_attachments<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        from: &Exchange,
        there: &mut Library<D, Team>,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<bool, SaveError> {
        let mut load = 0;
        let mut brought = Vec::new();
        for (id, file) in self.files.iter().filter(|(_, file)| !file.here) {
            if load >= LOAD {
                break;
            }
            if !from.has_file(*id) {
                continue;
            }
            // One that is damaged there may still come from the folder.
            if let Some(sealed) = readable(self.carry(from, there, file, rng))? {
                load += sealed.len() as u64;
                brought.push((*id, sealed));
            }
        }
        let some = !brought.is_empty();
        self.take_files(library, brought, clock, rng)?;
        Ok(some)
    }

    /// What is here of what the seat of that vault wrote.
    fn known_of<D: Disk>(
        &self,
        library: &mut Library<D, Team>,
        from: &Exchange,
    ) -> Result<Known, Error> {
        let seat = from.seat();
        let roster = self.received.roster();
        if from.key.space == self.key.space {
            let files = (1..=from.last()).filter_map(|number| {
                let kept = self.received.file(seat, number)?;
                Some((number, kept.hash))
            });
            let known = |id: &VersionId| self.received.version(*id).is_some();
            let versions = from.versions().filter(known);
            return Ok(Known {
                files: Ok(files.collect()),
                versions: versions.map(|id| (id, id)).collect(),
            });
        }
        let done = roster.done.as_ref();
        let direct = roster
            .origin
            .is_some_and(|origin| origin.space == from.key.space);
        let Some((done, builder)) = done.zip(roster.builder()).filter(|_| direct) else {
            // There was another space between them, and nobody can say what that one was
            // made from. Nor does it help that someone has changed a note since, as they may
            // come without it. So the user chooses rather than that something is lost.
            return Ok(Known {
                files: Err(0),
                versions: HashMap::new(),
            });
        };
        let taken = done.taken.iter();
        let split = taken.filter(|seen| is_split(&from.received, seen));
        let mut split: BTreeSet<Id> = split.map(|seen| seen.seat).collect();
        let stops = from.received.stops();
        let forked = stops.filter(|(_, stop)| *stop == Stop::Forked);
        split.extend(forked.map(|(seat, _)| seat));
        let mut versions = HashMap::new();
        for number in 1..=done.last {
            let change = self.change(library, (builder.id, number))?;
            for (index, version) in (0..).zip(change.versions) {
                let here = VersionId {
                    seat: builder.id,
                    number,
                    index,
                };
                // With two files of one name nobody knows from which one this is.
                let copied = version.copied.filter(|c| !split.contains(&c.from.seat));
                versions.extend(copied.map(|copied| (copied.from, here)));
            }
        }
        let taken = done.taken.iter().find(|seen| seen.seat == seat);
        let taken = taken.map_or(0, |seen| seen.number);
        // Another vault may have written those after it for this seat.
        let last = match from.state.retired {
            _ if split.contains(&seat) => 0,
            true => taken.min(from.state.uploaded),
            false => taken,
        };
        Ok(Known {
            files: Err(last),
            versions,
        })
    }

    /// Every version that was taken in.
    fn versions(&self) -> impl Iterator<Item = VersionId> + '_ {
        self.originals.keys().flat_map(|(seat, number)| {
            let kept = self.received.file(*seat, *number);
            let count = kept.map_or(0, |kept| kept.versions.len());
            (0..).take(count).map(|index| VersionId {
                seat: *seat,
                number: *number,
                index,
            })
        })
    }

    /// What this seat wrote and others do not have, by what they have, and how many of
    /// its files cannot be read.
    fn left<D: Disk>(
        &self,
        library: &mut Library<D, Team>,
        others: &Known,
    ) -> Result<(Vec<(Id, Pending)>, usize), Error> {
        let seat = self.seat();
        // Versions that nobody has, with what they were made from.
        let mut lost: HashMap<VersionId, Vec<VersionId>> = HashMap::new();
        let mut left: BTreeMap<Id, Pending> = BTreeMap::new();
        let mut unread = 0;
        for number in 1..=self.last() {
            let kept = self.received.file(seat, number);
            if others.has(number, kept.map(|kept| kept.hash)) {
                continue;
            }
            let Some(change) = readable(self.change(library, (seat, number)))? else {
                unread += 1;
                // What was made from what is still needed for what comes after.
                let made = kept.map_or(&[][..], |kept| &kept.versions);
                for (index, version) in (0..).zip(made) {
                    let parents = others.from(&lost, &version.parents);
                    let id = VersionId {
                        seat,
                        number,
                        index,
                    };
                    lost.insert(id, parents);
                }
                continue;
            };
            for (index, version) in (0..).zip(change.versions) {
                let parents = others.from(&lost, &version.parents);
                let id = VersionId {
                    seat,
                    number,
                    index,
                };
                lost.insert(id, parents.clone());
                let pending = Pending {
                    parents,
                    vouched: version.vouched,
                    object: version.content,
                };
                left.insert(version.object, pending);
            }
        }
        for (id, pending) in library.pending() {
            let pending = Pending {
                parents: others.from(&lost, &pending.parents),
                ..pending.clone()
            };
            left.insert(id, pending);
        }
        Ok((left.into_iter().collect(), unread))
    }
}
