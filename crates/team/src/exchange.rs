//! The exchange between the vault of a space and the shared folder (§5, §7). By turns
//! [`Exchange::errand`] says what to do in the folder, [`Exchange::take`] puts what was
//! found there into the vault, and [`Exchange::send`] makes a file of what the user wrote.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;

use fastnotes_core::id::Id;
use fastnotes_note::library::{Library, SaveError};
use fastnotes_note::{
    Arrived, Damaged, File, Object, Pending, Stored, Team, VersionId, Write, MAX_PARENTS,
};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};
use zeroize::Zeroizing;

use crate::change::{Attached, Change, Placed, Version, MAX_FILE, MAX_PARTS};
use crate::folder::{fork_name, Errand, Found, Spot};
use crate::receive::{Kept, Received, Refusal, Stop, Wait};
use crate::record::{Attachment, Entry, Original, State};
use crate::repair::Repair;
use crate::roster::{Admission, Role, Roster};
use crate::seat::{SeatKeys, Signing, SpaceKey};
use crate::{Hash, Refused};

/// How much is put into the folder at a time, but for the last file.
const LOAD: u64 = 32 << 20;
/// How much content goes into one file. What is around it needs some room, too.
const CONTENT: usize = MAX_FILE / 4 * 3;
/// How many attachments are asked for at once.
const MOST_WANTED: usize = 500;
/// How many files are written into the vault at once.
const BATCH: usize = 200;
/// More than this from one seat at a time is only taken in if the user says so.
const MOST_FILES: u64 = 2_000;
const MOST_BYTES: u64 = 1 << 30;

/// Something about the exchange that the user has to know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The owner signed two lists. Nothing is exchanged any more.
    TwoLists,
    /// This vault is a copy of one that went on, so it has to join again to send.
    Copied,
    /// The next entry of the list is not what it should be.
    List,
    /// The list has something in it that only a later version of the program knows.
    NewerList,
    /// Nothing more is taken from this seat.
    Stopped(Id, Stop),
    /// The next file of this seat has to wait.
    Waits(Id, Wait),
    /// This seat sent so much at once that the user is asked.
    Much(Id),
    /// This object cannot be sent as it is.
    Unsent(Id),
    /// There are so many attachments, of this length, that the user is asked.
    MuchFiles(u64),
    /// So many attachments are damaged in the folder.
    Spoiled(usize),
    /// Something is missing in the folder that was there.
    Gone,
}

/// How far [`Exchange::take_over`] came.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Over {
    /// More is there to be taken over after the next errand.
    Again,
    /// Something has to be sent from here first.
    Later,
    /// All of it is here. These objects changed.
    Done(BTreeSet<Id>),
}

/// What is known of the exchange. It lives next to the open vault.
#[derive(Debug)]
pub struct Exchange {
    keys: SeatKeys,
    key: SpaceKey,
    received: Received,
    originals: HashMap<(Id, u64), Original>,
    state: State,
    /// Whether the last errand saw the files of this seat end where they should.
    clear: bool,
    list: Option<Refused>,
    waits: BTreeMap<Id, Wait>,
    /// Files that were brought here and may be taken in later.
    here: BTreeMap<(Id, u64), Vec<u8>>,
    /// What would shut this seat out if it were sent, as it was then.
    unsent: BTreeMap<Id, Pending>,
    /// Files of which there is another, to be put where all can see both.
    split: BTreeSet<(Id, u64)>,
    /// Those that were put there.
    shown: BTreeSet<(Id, u64)>,
    forks: HashMap<String, (Id, u64)>,
    /// How much came from a seat since it last had nothing more.
    pub(crate) load: BTreeMap<Id, (u64, u64)>,
    allowed: HashSet<Id>,
    files: BTreeMap<Id, Attachment>,
    /// Attachments of this seat that are in the folder before what names them is.
    carried: HashSet<Id>,
    /// The last one that was asked for, so that all have their turn.
    asked: Option<Id>,
    /// Those that are damaged there. They are not brought again and again.
    spoiled: HashSet<Id>,
    /// How much of attachments came since the last time that nothing was wanted, and
    /// whether the user agreed to more.
    pub(crate) brought: (u64, bool),
    /// Whether something was missing the last time.
    gone: bool,
    repair: Option<Repair>,
}

impl Exchange {
    /// Joins a space with a vault that has nothing of it yet, or founds one. These are the
    /// first entries of its list, up to one with these keys at least.
    pub fn begin<D: Disk>(
        library: &mut Library<D, Team>,
        keys: SeatKeys,
        space: Id,
        list: &[Vec<u8>],
        (clock, rng): (&impl Clock, &mut impl Rng),
    ) -> Result<Self, SaveError> {
        let mut entries = list.iter();
        let first = entries.next().ok_or(ErrorKind::Damaged);
        let mut roster = Roster::begin(space, first.map_err(Error::from)?).map_err(refused)?;
        for entry in entries {
            roster.add(entry).map_err(refused)?;
        }
        roster.key_for(&keys).map_err(damaged)?;
        let writes = (1..).zip(list);
        let writes = writes.map(|(number, file)| write(Entry::Member(number, file.clone())));
        library.receive(Vec::new(), writes.collect(), clock, rng)?;
        Ok(Exchange::open(library, keys, space)?)
    }

    /// Reads where a vault stands, and tells it who has which seat.
    pub fn open<D: Disk>(
        library: &mut Library<D, Team>,
        keys: SeatKeys,
        space: Id,
    ) -> Result<Self, Error> {
        let mut list = BTreeMap::new();
        let mut changes = BTreeMap::new();
        let mut state = State::default();
        let mut files = BTreeMap::new();
        for (record, bytes) in library.exchange() {
            match Entry::read(*record, bytes).map_err(damaged)? {
                Some(Entry::State(there)) => state = there,
                Some(Entry::Member(number, file)) => {
                    list.insert(number, file);
                }
                Some(Entry::Change(kept, original)) => {
                    changes.insert((kept.seat, kept.number), (kept, original));
                }
                Some(Entry::File(file)) => {
                    files.insert(file.attached.id(), file);
                }
                None => {}
            }
        }
        let mut list = (1..).zip(list).map(|(number, (at, file))| {
            let right = number == at;
            right.then_some(file).ok_or(Error::from(ErrorKind::Damaged))
        });
        let first = list.next().ok_or(ErrorKind::Damaged)??;
        let mut roster = Roster::begin(space, &first).map_err(refused)?;
        for file in list {
            roster.add(&file?).map_err(refused)?;
        }
        let key = roster.key_for(&keys).map_err(damaged)?;
        let mut received = Received::new(roster);
        let mut originals = HashMap::new();
        for (place, (kept, original)) in changes {
            received.add(kept).map_err(damaged)?;
            originals.insert(place, original);
        }
        for (seat, stop) in &state.stops {
            received.stop(*seat, *stop);
        }
        let exchange = Exchange {
            keys,
            key,
            received,
            originals,
            state,
            clear: false,
            list: None,
            waits: BTreeMap::new(),
            here: BTreeMap::new(),
            unsent: BTreeMap::new(),
            split: BTreeSet::new(),
            shown: BTreeSet::new(),
            forks: HashMap::new(),
            load: BTreeMap::new(),
            allowed: HashSet::new(),
            files,
            carried: HashSet::new(),
            asked: None,
            spoiled: HashSet::new(),
            brought: (0, false),
            gone: false,
            repair: None,
        };
        exchange.tell(library);
        exchange.merge(library)?;
        Ok(exchange)
    }

    fn tell<D: Disk>(&self, library: &mut Library<D, Team>) {
        let manager = self.received.roster().manager;
        library.seat(self.seat(), manager, self.received.members());
    }

    /// The seat of this computer.
    pub fn seat(&self) -> Id {
        self.keys.public().id()
    }

    /// The list of members, and what is known of their files.
    pub fn received(&self) -> &Received {
        &self.received
    }

    /// When something last came from a seat, in UTC milliseconds.
    pub fn heard(&self, seat: Id) -> Option<u64> {
        let last = self.received.last(seat)?;
        let original = self.originals.get(&(seat, last.number))?;
        Some(original.time_ms)
    }

    /// Whether this seat may write.
    pub fn may_write(&self) -> bool {
        let seat = self.received.roster().seat(self.seat());
        seat.is_some_and(|seat| seat.role != Role::Reader)
    }

    /// Whether this vault may still write for its seat.
    pub fn writes(&self) -> bool {
        self.may_write() && !self.state.retired
    }

    /// Whether everything that this seat sent is in the folder.
    pub fn is_uploaded(&self) -> bool {
        self.state.uploaded == self.last()
    }

    /// The last file of this seat.
    fn last(&self) -> u64 {
        self.received.next(self.seat()).saturating_sub(1)
    }

    /// All that is not as it should be.
    pub fn troubles(&self) -> Vec<Trouble> {
        let mut troubles = Vec::new();
        if self.state.halted {
            troubles.push(Trouble::TwoLists);
        }
        if self.state.retired {
            troubles.push(Trouble::Copied);
        }
        troubles.extend(self.list.map(|refused| match refused {
            Refused::Damaged => Trouble::List,
            Refused::Newer => Trouble::NewerList,
        }));
        let stops = self.received.stops();
        troubles.extend(stops.map(|(seat, stop)| Trouble::Stopped(seat, stop)));
        let waits = self.waits.iter();
        troubles.extend(waits.map(|(seat, wait)| Trouble::Waits(*seat, *wait)));
        troubles.extend(self.much().map(Trouble::Much));
        troubles.extend(self.unsent.keys().map(|id| Trouble::Unsent(*id)));
        if self.is_much_files() {
            let wanted = self.wanted().map(|file| file.len);
            let len = wanted.fold(0, u64::saturating_add);
            troubles.push(Trouble::MuchFiles(len));
        }
        if !self.spoiled.is_empty() {
            troubles.push(Trouble::Spoiled(self.spoiled.len()));
        }
        if self.gone {
            troubles.push(Trouble::Gone);
        }
        troubles
    }

    /// The seats that sent so much that the user has to say whether to go on.
    fn much(&self) -> impl Iterator<Item = Id> + '_ {
        self.load.keys().copied().filter(|seat| self.is_much(*seat))
    }

    fn is_much(&self, seat: Id) -> bool {
        let much = |(files, bytes): &(u64, u64)| *files >= MOST_FILES || *bytes >= MOST_BYTES;
        self.load.get(&seat).is_some_and(much) && !self.allowed.contains(&seat)
    }

    /// Takes in what a seat has sent, however much it is.
    pub fn allow(&mut self, seat: Id) {
        self.allowed.insert(seat);
    }

    /// Looks through the folder from now on, and puts back what is missing of what this
    /// vault has. Nothing that is there is touched.
    pub fn repair(&mut self) {
        let members = (1..=self.received.roster().len()).map(Spot::Member);
        let mut places: Vec<_> = self.originals.keys().copied().collect();
        places.sort_unstable();
        let sent = |(seat, number): &(Id, u64)| {
            let own = *seat == self.seat();
            !own || *number <= self.state.uploaded
        };
        let changes = places.into_iter().filter(sent);
        let changes = changes.map(|(seat, number)| Spot::Change(seat, number));
        let files = self.files.values().filter(|file| file.here && !file.new);
        let files = files.map(|file| Spot::File(file.attached.clone()));
        self.repair = Some(Repair::new(members.chain(changes).chain(files)));
        // Someone else may have done the same.
        self.spoiled.clear();
    }

    /// Puts the right files in the place of the wrong ones that the repair found. Those
    /// get another name.
    pub fn replace_wrong(&mut self) {
        self.repair.iter_mut().for_each(Repair::replace);
    }

    /// How far the last repair is, if there was one since the vault was opened.
    pub fn repaired(&self) -> Option<&Repair> {
        self.repair.as_ref()
    }

    /// An entry of the list.
    fn member<D: Disk>(&self, library: &Library<D, Team>, number: u32) -> Result<Vec<u8>, Error> {
        let record = Entry::Member(number, Vec::new()).record();
        let bytes = library.exchange().get(&record).ok_or(ErrorKind::Damaged)?;
        match Entry::read(record, bytes).map_err(damaged)? {
            Some(Entry::Member(_, file)) => Ok(file),
            _ => Err(ErrorKind::Damaged.into()),
        }
    }

    /// The hash of what belongs there.
    fn hash(&self, spot: &Spot) -> Result<Hash, Error> {
        let hash = match spot {
            Spot::Member(number) => self.received.roster().hash(*number).copied(),
            Spot::Change(seat, number) => {
                let kept = self.received.file(*seat, *number);
                kept.map(|kept| kept.hash)
            }
            Spot::File(attached) => Some(attached.content),
            Spot::Request(_) | Spot::Fork(..) => None,
        };
        hash.ok_or(ErrorKind::Damaged.into())
    }

    /// What the repair needs: what to put there and what to look at.
    #[allow(clippy::type_complexity)]
    fn to_repair<D: Disk>(
        &self,
        library: &mut Library<D, Team>,
    ) -> Result<(Vec<(Spot, Vec<u8>, Hash, bool)>, Vec<(Spot, Hash)>), Error> {
        let (mut fill, mut look) = (Vec::new(), Vec::new());
        let Some(repair) = &self.repair else {
            return Ok((fill, look));
        };
        let mut load = 0;
        for (spot, instead) in repair.to_fill() {
            if load >= LOAD {
                break;
            }
            let file = match spot {
                Spot::Member(number) => self.member(library, *number),
                Spot::Change(seat, number) => self.original(library, (*seat, *number)),
                Spot::File(attached) => library.sealed(attached.id(), attached.len),
                Spot::Request(_) | Spot::Fork(..) => Err(ErrorKind::NotFound.into()),
            };
            // One that is damaged here counts as lost, and does not hold up the rest.
            let file = file.unwrap_or_default();
            load += file.len() as u64;
            fill.push((spot.clone(), file, self.hash(spot)?, *instead));
        }
        for spot in repair.to_look() {
            look.push((spot.clone(), self.hash(spot)?));
        }
        Ok((fill, look))
    }

    /// The attachments that are not in this vault yet.
    fn wanted(&self) -> impl Iterator<Item = &Attached> {
        let missing = self.files.iter().filter(|(id, file)| {
            let there = file.here || self.spoiled.contains(id);
            !there
        });
        missing.map(|(_, file)| &file.attached)
    }

    /// Those to ask for now. Some may never come, and must not keep the others away.
    fn asked_next(&self) -> Vec<Attached> {
        let after = |file: &&Attached| self.asked.is_some_and(|asked| file.id() > asked);
        let later = self.wanted().filter(|file| after(file));
        let rest = self.wanted().filter(|file| !after(file));
        later.chain(rest).take(MOST_WANTED).cloned().collect()
    }

    fn is_much_files(&self) -> bool {
        let (len, allowed) = self.brought;
        let next = self.wanted().next().map(|file| file.len);
        next.is_some_and(|next| len.saturating_add(next) > MOST_BYTES) && !allowed
    }

    /// Brings all attachments, however much they are.
    pub fn allow_files(&mut self) {
        self.brought.1 = true;
    }

    /// Whether what is in an attachment is in this vault.
    pub fn has_file(&self, id: Id) -> bool {
        self.files.get(&id).is_some_and(|file| file.here)
    }

    /// Stores attachments for something that is saved with them afterwards, which then
    /// takes them to the others.
    pub fn add_files<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        files: &[(String, Zeroizing<Vec<u8>>)],
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<Vec<File>, SaveError> {
        let space = self.received.roster().space;
        let (mut added, mut writes, mut new) = (Vec::new(), Vec::new(), Vec::new());
        for (name, bytes) in files {
            let (attached, sealed) = Attached::new(space, bytes, rng)?;
            let id = attached.id();
            library.put_sealed(id, &sealed)?;
            added.push(File {
                id,
                len: attached.len,
                name: name.clone(),
            });
            let file = Attachment {
                attached,
                here: true,
                new: true,
            };
            writes.push(write_file(&file));
            new.push((id, file));
        }
        library.receive(Vec::new(), writes, clock, rng)?;
        self.files.extend(new);
        Ok(added)
    }

    /// What is in an attachment. If it is not as it was, it is brought again.
    pub fn read_file<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        id: Id,
    ) -> Result<Zeroizing<Vec<u8>>, Error> {
        let space = self.received.roster().space;
        let file = self.files.get_mut(&id).filter(|file| file.here);
        let file = file.ok_or(ErrorKind::NotFound)?;
        let sealed = library.sealed(id, file.attached.len);
        let bytes = sealed.and_then(|sealed| file.attached.open(space, &sealed));
        let gone = |e: &Error| matches!(e.kind, ErrorKind::Damaged | ErrorKind::NotFound);
        if bytes.as_ref().is_err_and(gone) {
            // The record says so only when another one is there.
            file.here = false;
        }
        bytes
    }

    /// What to do in the folder now. `None` if nothing is exchanged any more. The owner,
    /// who has the key of the list, also asks for the answers to these invitations.
    pub fn errand<D: Disk>(
        &self,
        library: &mut Library<D, Team>,
        owner: bool,
        invites: Vec<Id>,
    ) -> Result<Option<Errand>, Error> {
        if self.state.halted {
            return Ok(None);
        }
        let seat = self.seat();
        let mut put = Vec::new();
        for (seat, number) in &self.split {
            let kept = self.received.file(*seat, *number);
            let kept = kept.ok_or(ErrorKind::Damaged)?;
            let file = self.original(library, (*seat, *number))?;
            put.push((Spot::Fork(*seat, *number, kept.hash), file));
        }
        let writes = self.writes();
        let mut load = 0;
        let mut number = self.state.uploaded + 1;
        while writes && number <= self.last() && load < LOAD {
            let file = self.original(library, (seat, number))?;
            // Who reads it finds the attachments there already.
            for attached in self.read(seat, number, &file)?.files {
                let id = attached.id();
                if self.carried.contains(&id) || load >= LOAD {
                    continue;
                }
                // One that is damaged here must not hold up the rest.
                if let Ok(sealed) = library.sealed(id, attached.len) {
                    load += sealed.len() as u64;
                    put.push((Spot::File(attached), sealed));
                }
            }
            if load >= LOAD {
                break;
            }
            load += file.len() as u64;
            put.push((Spot::Change(seat, number), file));
            number += 1;
        }
        let mut entries = Vec::new();
        if owner {
            for number in 1..=self.received.roster().len() {
                entries.push(self.member(library, number)?);
            }
        }
        // What is here already is not brought again.
        let seats = self.received.roster().seats.iter().map(|seat| seat.id);
        let held = |seat: &Id| {
            let next = self.received.next(*seat);
            self.here.contains_key(&(*seat, next))
        };
        let mut skip: HashSet<Id> = seats
            .filter(|seat| self.received.stopped(*seat).is_some() || held(seat))
            .collect();
        skip.extend(self.much());
        skip.insert(seat);
        let next = self.received.roster().seats.iter();
        let (fill, look) = self.to_repair(library)?;
        Ok(Some(Errand {
            roster: self.received.roster().clone(),
            entries,
            own: writes.then(|| (seat, self.last())),
            put,
            next: next
                .map(|seat| (seat.id, self.received.next(seat.id)))
                .collect(),
            skip,
            forks: self.forks.keys().cloned().collect(),
            invites,
            get: match self.is_much_files() {
                true => Vec::new(),
                false => self.asked_next(),
            },
            fill,
            look,
        }))
    }

    /// Puts into the vault what was found. Everything the user has open must have been
    /// saved before. Gives the objects that changed, and whether to go again at once.
    pub fn take<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        found: Found,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(BTreeSet<Id>, bool), SaveError> {
        let taken = self.take_in(library, found, clock, rng);
        self.kept(library, taken)
    }

    /// After an error nobody knows how much of it there is, so it is read again.
    fn kept<D: Disk, T>(
        &mut self,
        library: &mut Library<D, Team>,
        result: Result<T, SaveError>,
    ) -> Result<T, SaveError> {
        if result.is_err() {
            let keys = SeatKeys {
                signing: Signing::from_stored(self.keys.signing.stored()),
                opening: crate::seat::Opening::from_stored(self.keys.opening.stored()),
            };
            let space = self.received.roster().space;
            let repair = self.repair.take();
            *self = Exchange::open(library, keys, space)?;
            self.repair = repair;
        }
        result
    }

    fn take_in<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        found: Found,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(BTreeSet<Id>, bool), SaveError> {
        let before = self.state.clone();
        let known = self.received.roster().len();
        self.state.halted |= found.split;
        self.state.retired |= found.copied;
        self.state.uploaded = self.state.uploaded.max(found.uploaded);
        self.clear = found.clear;
        if found.failed.is_none() {
            self.gone = found.gone;
        }
        if let Some(repair) = &mut self.repair {
            repair.filled(found.filled);
            repair.looked(found.looked);
        }
        let carried = !found.carried.is_empty();
        self.carried.extend(found.carried);
        if self.is_uploaded() {
            self.carried.clear();
        }
        let mut writes = Vec::new();
        self.list = None;
        for entry in found.entries {
            match self.received.enter(&entry) {
                Ok(()) => {
                    let number = self.received.roster().len();
                    writes.push(write(Entry::Member(number, entry)));
                }
                Err(refused) => {
                    self.list = Some(refused);
                    break;
                }
            }
        }
        if !writes.is_empty() {
            library.receive(Vec::new(), writes, clock, rng)?;
            self.tell(library);
        }
        if found.failed.is_none() {
            self.shown.append(&mut self.split);
        }
        let entered = self.received.roster().len();
        let files = self.originals.len();
        for (seat, number, file) in found.files {
            self.here.insert((seat, number), file);
        }
        self.look_at(found.forks);
        let brought = !found.attachments.is_empty();
        self.take_files(library, found.attachments, clock, rng)?;
        self.spoiled.extend(found.spoiled);
        self.asked = found.asked.or(self.asked);
        let changed = self.take_changes(library, clock, rng)?;
        if self.wanted().next().is_none() {
            self.brought = (0, false);
        }
        if found.failed.is_none() && !found.more {
            // Everybody was asked for all they have.
            let much: BTreeSet<Id> = self.much().collect();
            self.load.retain(|seat, _| much.contains(seat));
            self.allowed.clear();
        }
        self.state.stops = self.received.stops().collect();
        if self.state != before {
            let state = write(Entry::State(self.state.clone()));
            library.receive(Vec::new(), vec![state], clock, rng)?;
        }
        self.merge(library)?;
        let went_on = self.originals.len() > files || entered > known || brought || carried;
        let repairs = self.repair.as_ref().is_some_and(|repair| repair.left() > 0);
        let again = found.more && went_on || self.writes() && !self.is_uploaded() || repairs;
        let more = again && found.failed.is_none() && !self.state.halted;
        Ok((changed, more))
    }

    /// Puts attachments that were brought into the vault.
    fn take_files<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        brought: Vec<(Id, Vec<u8>)>,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        let mut writes = Vec::new();
        for (id, sealed) in brought {
            let Some(file) = self.files.get_mut(&id).filter(|file| !file.here) else {
                continue;
            };
            library.put_sealed(id, &sealed)?;
            file.here = true;
            self.brought.0 = self.brought.0.saturating_add(file.attached.len);
            writes.push(write_file(file));
        }
        if !writes.is_empty() {
            library.receive(Vec::new(), writes, clock, rng)?;
        }
        Ok(())
    }

    /// Two files with one number: of which one is here, or that are both there.
    fn look_at(&mut self, forks: Vec<(Id, u64, String, Vec<u8>)>) {
        for (seat, number, name, file) in forks {
            let is_other = self.received.is_split_by(seat, number, &file);
            let genuine = self.received.roster().genuine(seat, number, &file);
            let mut others = self.forks.values();
            let twice = genuine.is_some() && others.any(|there| *there == (seat, number));
            if is_other || twice {
                if seat == self.seat() {
                    self.state.retired = true;
                }
                self.received.stop(seat, Stop::Forked);
                if self.received.file(seat, number).is_some() {
                    self.show((seat, number));
                }
            }
            // Those that say nothing are not looked at again either.
            let place = genuine.map_or((seat, 0), |_| (seat, number));
            self.forks.insert(name, place);
        }
    }

    /// Has a file put where all can see that there is another.
    fn show(&mut self, place: (Id, u64)) {
        if !self.shown.contains(&place) {
            self.split.insert(place);
        }
    }

    /// Takes in all files that are here and may be, whatever the order they came in.
    fn take_changes<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<BTreeSet<Id>, SaveError> {
        let mut changed = BTreeSet::new();
        let mut batch = Batch::default();
        self.waits.clear();
        loop {
            let mut went_on = false;
            let seats: Vec<Id> = self.received.roster().seats.iter().map(|s| s.id).collect();
            for seat in seats {
                while !self.is_much(seat) {
                    let number = self.received.next(seat);
                    let Some(file) = self.here.remove(&(seat, number)) else {
                        break;
                    };
                    match self.received.check(&self.key, seat, &file) {
                        Ok((kept, change)) => {
                            self.keep(library, (kept, change), &file, &mut batch, clock, rng)?;
                            if batch.files.len() >= BATCH {
                                changed.extend(batch.store(library, clock, rng)?);
                            }
                            let load = self.load.entry(seat).or_default();
                            *load = (load.0 + 1, load.1 + file.len() as u64);
                            self.waits.remove(&seat);
                            went_on = true;
                        }
                        Err(Refusal::Stop(stop)) => {
                            self.received.stop(seat, stop);
                            self.waits.remove(&seat);
                        }
                        Err(Refusal::Wait(wait)) => {
                            self.waits.insert(seat, wait);
                            if let Wait::Differs(seen) = wait {
                                self.show((seen.seat, seen.number));
                            }
                            // One that is not its own is looked at again there.
                            if wait != Wait::File {
                                self.here.insert((seat, number), file);
                            }
                            break;
                        }
                    }
                }
            }
            if !went_on {
                break;
            }
        }
        changed.extend(batch.store(library, clock, rng)?);
        let received = &self.received;
        self.here.retain(|(seat, number), _| {
            received.stopped(*seat).is_none() && *number >= received.next(*seat)
        });
        Ok(changed)
    }

    /// Notes a file that was checked. Its bytes are in the vault first.
    fn keep<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        (kept, change): (Kept, Change),
        file: &[u8],
        batch: &mut Batch,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        let stored = library.keep_file("", &mut &*file, rng)?;
        let original = Original {
            id: stored.id,
            len: stored.len,
            time_ms: clock.now_ms(),
        };
        let place = (kept.seat, kept.number);
        // Another one with this number was there before this one came.
        let name = fork_name(kept.number, &kept.hash);
        let mut others = self.forks.iter();
        if others.any(|(other, at)| *at == place && *other != name) {
            self.received.stop(kept.seat, Stop::Forked);
            self.show(place);
        }
        self.received.add(kept.clone()).map_err(damaged)?;
        self.originals.insert(place, original);
        for attached in &change.files {
            let id = attached.id();
            let known = self.files.get(&id);
            if known.is_some_and(|known| !known.new) {
                continue;
            }
            let file = Attachment {
                attached: attached.clone(),
                here: known.is_some_and(|known| known.here),
                new: false,
            };
            batch.files.push(write_file(&file));
            self.files.insert(id, file);
        }
        batch.versions.extend(arrived(place, change));
        let entry = Entry::Change(kept, original);
        let bytes = Zeroizing::new(entry.write());
        let files = vec![original.id];
        let write = Write::exchange(entry.record(), bytes, files);
        batch.files.push(write);
        Ok(())
    }

    /// Makes a file of what the user wrote, if the last errand went well. Then
    /// [`Exchange::errand`] brings it to the folder. Gives whether there is one.
    pub fn send<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<bool, SaveError> {
        let may = self.writes() && !self.state.halted && self.received.is_whole();
        let stopped = self.received.stopped(self.seat()).is_some();
        if !std::mem::take(&mut self.clear) || !may || stopped || !self.is_uploaded() {
            return Ok(false);
        }
        let same = |id: &Id, pending: &Pending| self.unsent.get(id) == Some(pending);
        let pending = library.pending().filter(|(id, p)| !same(id, p));
        let pending: Vec<(Id, Pending)> = pending.map(|(id, p)| (id, p.clone())).collect();
        self.unsent
            .retain(|id, was| library.pending().any(|(other, p)| other == *id && p == was));
        let mut versions = Vec::new();
        let mut size = 0;
        for (object, pending) in pending {
            let content = pending.object.as_ref().map(Object::to_bytes).transpose();
            let content = content.map_err(|_| SaveError::TooLong)?;
            let len = content.map_or(0, |bytes| bytes.len());
            let len = len + 32 * pending.vouched.len() + 32 * pending.parents.len() + 64;
            let files = pending.object.as_ref().map_or(0, |o| o.attachments().len());
            let len = len + 128 * files;
            if versions.len() == MAX_PARTS || !versions.is_empty() && size + len > CONTENT {
                break;
            }
            size += len;
            versions.push(Version {
                object,
                parents: pending.parents,
                vouched: match pending.object {
                    Some(_) => pending.vouched,
                    None => Vec::new(),
                },
                content: pending.object,
                copied: None,
            });
        }
        if versions.is_empty() {
            return Ok(false);
        }
        let (file, checked) = match self.file(versions.clone(), rng)? {
            Some(file) => file,
            None => {
                // One of them is at fault, and it must not hold up the others.
                let mut good = Vec::new();
                for version in versions {
                    let object = version.object;
                    if self.file(vec![version.clone()], rng)?.is_some() {
                        good.push(version);
                        continue;
                    }
                    let mut all = library.pending();
                    if let Some((_, pending)) = all.find(|(id, _)| *id == object) {
                        self.unsent.insert(object, pending.clone());
                    }
                }
                match self.file(good, rng)? {
                    Some(file) => file,
                    None => return Ok(false),
                }
            }
        };
        let sent = self.store_own(library, checked, &file, clock, rng);
        self.kept(library, sent)?;
        Ok(true)
    }

    fn store_own<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        checked: (Kept, Change),
        file: &[u8],
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        let mut batch = Batch::default();
        self.keep(library, checked, file, &mut batch, clock, rng)?;
        batch.store(library, clock, rng)?;
        self.merge(library)?;
        Ok(())
    }

    /// The next file of this seat, checked just as the others will. `None` if they would
    /// not take it.
    #[allow(clippy::type_complexity)]
    fn file(
        &self,
        versions: Vec<Version>,
        rng: &mut impl Rng,
    ) -> Result<Option<(Vec<u8>, (Kept, Change))>, Error> {
        let seat = self.seat();
        let objects = versions.iter().filter_map(|v| v.content.as_ref());
        let named: BTreeSet<Id> = objects.flat_map(Object::attachments).collect();
        let files = named.iter().filter_map(|id| self.files.get(id));
        let files = files.filter(|file| file.new);
        let change = Change {
            files: files.map(|file| file.attached.clone()).collect(),
            versions,
        };
        let head = self.received.head(seat);
        let number = self.received.next(seat);
        let made = change.file(&self.key, (seat, &self.keys.signing), number, &head, rng);
        let file = match made {
            Ok((file, _)) => file,
            Err(e) if e.kind == ErrorKind::TooLarge => return Ok(None),
            Err(e) => return Err(e),
        };
        let checked = self.received.check(&self.key, seat, &file).ok();
        Ok(checked.map(|checked| (file, checked)))
    }

    /// Takes over what another vault of this space has: files that are gone from the
    /// folder, attachments, and what it did not send, as what this seat did not send. That
    /// vault wrote for another seat of the user. It can be done again and again.
    pub fn take_over<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        (from, there): (&Exchange, &mut Library<D, Team>),
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<Over, SaveError> {
        if self.bring_files(from, there)?
            || self.bring_attachments(library, from, there, clock, rng)?
        {
            return Ok(Over::Again);
        }
        let mut left = from.left(there, &self.received)?;
        // It may have stopped here before, with all of this done.
        left.retain(|(id, pending)| {
            let own = |(version, content): (Option<VersionId>, Option<&Object>)| {
                let here = version.is_none_or(|version| version.seat == self.seat());
                here && content == pending.object.as_ref()
            };
            !library.states(*id).into_iter().any(own)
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
            // Without it the note is of use all the same, but then it stays there, too.
            library.put_sealed(id, &there.sealed(id, file.attached.len)?)?;
            let file = Attachment {
                attached: file.attached.clone(),
                here: true,
                new: true,
            };
            writes.push(write_file(&file));
            new.push((id, file));
        }
        let changed = library.take_over(left, writes, clock, rng)?;
        self.files.extend(new);
        self.merge(library)?;
        Ok(Over::Done(changed))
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
                let file = from.original(there, (seat, number))?;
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
        let space = self.received.roster().space;
        let mut load = 0;
        let mut brought = Vec::new();
        for (id, file) in self.files.iter().filter(|(_, file)| !file.here) {
            if load >= LOAD {
                break;
            }
            if !from.has_file(*id) {
                continue;
            }
            let sealed = there.sealed(*id, file.attached.len);
            let good = |sealed: &Vec<u8>| file.attached.open(space, sealed).is_ok();
            if let Some(sealed) = sealed.ok().filter(good) {
                load += sealed.len() as u64;
                brought.push((*id, sealed));
            }
        }
        let some = !brought.is_empty();
        self.take_files(library, brought, clock, rng)?;
        Ok(some)
    }

    /// What this seat wrote and others do not have, by what they have.
    fn left<D: Disk>(
        &self,
        library: &mut Library<D, Team>,
        others: &Received,
    ) -> Result<Vec<(Id, Pending)>, Error> {
        let seat = self.seat();
        // Versions that nobody has, with what they were made from.
        let mut lost: HashMap<VersionId, Vec<VersionId>> = HashMap::new();
        let mut left: BTreeMap<Id, Pending> = BTreeMap::new();
        let known = |lost: &HashMap<VersionId, Vec<VersionId>>, parents: Vec<VersionId>| {
            let from = parents
                .into_iter()
                .flat_map(|parent| match lost.get(&parent) {
                    Some(before) => before.clone(),
                    None => vec![parent],
                });
            let known: BTreeSet<_> = from.filter(|id| others.version(*id).is_some()).collect();
            known.into_iter().take(MAX_PARENTS).collect::<Vec<_>>()
        };
        for number in 1..=self.last() {
            let ours = self.received.file(seat, number).map(|kept| kept.hash);
            if ours == others.file(seat, number).map(|kept| kept.hash) {
                continue;
            }
            for (index, version) in (0..).zip(self.change(library, (seat, number))?.versions) {
                let parents = known(&lost, version.parents);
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
            let parents = known(&lost, pending.parents.clone());
            let pending = Pending {
                parents,
                ..pending.clone()
            };
            left.insert(id, pending);
        }
        // Who deleted what nobody else has leaves nothing to say.
        left.retain(|_, pending| pending.object.is_some() || !pending.parents.is_empty());
        Ok(left.into_iter().collect())
    }

    /// Whether every seat was heard as far as its files go, and none has to wait.
    pub fn is_settled(&self) -> bool {
        self.waits.is_empty() && self.here.is_empty() && !self.state.halted
    }

    /// The list of members, from its first entry on.
    pub fn list<D: Disk>(&self, library: &Library<D, Team>) -> Result<Vec<Vec<u8>>, Error> {
        let numbers = 1..=self.received.roster().len();
        numbers.map(|number| self.member(library, number)).collect()
    }

    /// Puts together the versions of an object that were made from the same. To be called
    /// after the user has saved something, too.
    pub fn merge<D: Disk>(&self, library: &mut Library<D, Team>) -> Result<(), Error> {
        for (id, [these, those]) in library.pairs() {
            if let Some(base) = self.received.base(&these, &those) {
                let object = self.content(library, base)?;
                library.base(id, object);
            }
        }
        Ok(())
    }

    /// What was in a version, from the file it came in.
    pub fn content<D: Disk>(
        &self,
        library: &mut Library<D, Team>,
        id: VersionId,
    ) -> Result<Option<Object>, Error> {
        let change = self.change(library, (id.seat, id.number))?;
        let at = usize::try_from(id.index).ok();
        let version = at.and_then(|at| change.versions.into_iter().nth(at));
        Ok(version.ok_or(ErrorKind::Damaged)?.content)
    }

    /// What was in a file that was taken in.
    fn change<D: Disk>(
        &self,
        library: &mut Library<D, Team>,
        (seat, number): (Id, u64),
    ) -> Result<Change, Error> {
        let file = self.original(library, (seat, number))?;
        self.read(seat, number, &file)
    }

    fn read(&self, seat: Id, number: u64, file: &[u8]) -> Result<Change, Error> {
        let roster = self.received.roster();
        let member = roster.seat(seat).ok_or(ErrorKind::Damaged)?;
        let placed = Placed::at(roster.space, seat, number, file).map_err(damaged)?;
        let signed = placed.signed(&member.keys.signing).map_err(damaged)?;
        signed.open(&self.key).map_err(damaged)
    }

    /// The bytes of a file that was taken in.
    pub(crate) fn original<D: Disk>(
        &self,
        library: &mut Library<D, Team>,
        (seat, number): (Id, u64),
    ) -> Result<Vec<u8>, Error> {
        let original = self.originals.get(&(seat, number));
        let original = original.ok_or(ErrorKind::Damaged)?;
        let mut file = library.read_file(&File {
            id: original.id,
            len: original.len,
            name: String::new(),
        })?;
        let kept = self.received.file(seat, number).map(|kept| kept.hash);
        let hash = self.received.roster().genuine(seat, number, &file);
        if hash.is_none() || hash != kept {
            return Err(ErrorKind::Damaged.into());
        }
        // It was encrypted before it came here.
        Ok(std::mem::take(&mut *file))
    }

    /// Gives someone a seat. Only for the owner, and only after an errand that went well,
    /// as otherwise there may be an entry that is not known here.
    pub fn admit<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        owner: &Signing,
        who: &Admission,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        if self.state.halted {
            return Err(Error::new(ErrorKind::ReadOnly).into());
        }
        let roster = self.received.roster();
        let entry = roster.admit(owner, &self.key, who, rng)?;
        self.received.enter(&entry).map_err(refused)?;
        let number = self.received.roster().len();
        let entry = write(Entry::Member(number, entry));
        let done = library.receive(Vec::new(), vec![entry], clock, rng);
        self.kept(library, done)?;
        self.tell(library);
        Ok(())
    }

    /// What each member is called, as the owner wrote it when they came.
    pub fn name(&self, seat: Id) -> Option<Zeroizing<String>> {
        let roster = self.received.roster();
        roster.name(roster.seat(seat)?, &self.key).ok()
    }
}

/// Files that are written into the vault together.
#[derive(Default)]
struct Batch {
    versions: Vec<Arrived>,
    files: Vec<Write<Stored>>,
}

impl Batch {
    fn store<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<BTreeSet<Id>, SaveError> {
        let batch = std::mem::take(self);
        library.receive(batch.versions, batch.files, clock, rng)
    }
}

fn arrived((seat, number): (Id, u64), change: Change) -> impl Iterator<Item = Arrived> {
    let versions = (0..).zip(change.versions);
    versions.map(move |(index, version)| Arrived {
        id: VersionId {
            seat,
            number,
            index,
        },
        object: version.object,
        parents: version.parents,
        vouched: version.vouched,
        proven: version.copied.map_or(Vec::new(), |copied| copied.vouched),
        content: version.content,
    })
}

/// The record of an attachment, which needs its file only if that is there.
fn write_file(file: &Attachment) -> Write<Stored> {
    let files = file.here.then(|| file.attached.id()).into_iter().collect();
    let entry = Entry::File(file.clone());
    Write::exchange(entry.record(), Zeroizing::new(entry.write()), files)
}

fn write(entry: Entry) -> Write<Stored> {
    let bytes = Zeroizing::new(entry.write());
    Write::exchange(entry.record(), bytes, Vec::new())
}

fn damaged(_: Damaged) -> Error {
    ErrorKind::Damaged.into()
}

fn refused(refused: Refused) -> Error {
    match refused {
        Refused::Damaged => ErrorKind::Damaged.into(),
        Refused::Newer => ErrorKind::NewerVersion.into(),
    }
}

/// Whether the folder could not be reached, by what an errand came back with.
impl Found {
    /// What stopped the errand before its end.
    pub fn failed(&self) -> Option<io::ErrorKind> {
        self.failed
    }

    /// How many files were in the way of those of this seat and have another name now.
    pub fn aside(&self) -> usize {
        self.aside
    }

    /// The answers to invitations, by those.
    pub fn requests(&self) -> &[(Id, Vec<u8>)] {
        &self.requests
    }
}
