//! The exchange between the vault of a space and the shared folder (§5, §7). By turns
//! [`Exchange::errand`] says what to do in the folder, [`Exchange::take`] puts what was
//! found there into the vault, and [`Exchange::send`] makes a file of what the user wrote.

mod next;
mod over;

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;

use fastnotes_core::id::Id;
use fastnotes_note::library::{Library, SaveError};
use fastnotes_note::{Arrived, Damaged, File, Object, Pending, Stored, Team, VersionId, Write};

use fastnotes_vault::attachment::OtherKey;
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};
use zeroize::Zeroizing;

pub use self::next::{Built, Next};
pub use self::over::Over;
use crate::change::{Attached, Change, Placed, Version, MAX_FILE, MAX_PARTS};
use crate::folder::{fork_name, Errand, Found, Spot};
use crate::receive::{Kept, Received, Refusal, Stop, Wait};
use crate::record::{Attachment, Entry, Moved, Original, Stage, State};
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
    /// There is a space that takes the place of this one, without a seat for this computer.
    Out,
    /// There are two of them, and only the owner can say which is right.
    TwoNext,
    /// That one was made from something else than what this space has.
    OtherNext,
    /// The one there is now is not the one of that count that was seen.
    ChangedNext,
    /// This space takes the place of another, but part of it cannot be read here, so that
    /// nobody else can go on in it.
    Unbuilt,
    /// So many attachments are not in the folder, so that they cannot come from there.
    Absent(usize),
    /// A file of this seat that was not sent yet is damaged here.
    Broken,
    /// Another computer with the key of the list has let someone in.
    Passed,
    /// This seat has seen more of the list than is in the folder.
    ShortList(Id),
    /// A space that took the place of this one was seen, and is not there now.
    Replaced,
}

/// What of the others has not all come here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Gap {
    /// Something of this seat waits, or is more than is taken in without asking.
    Seat(Id),
    /// The folder had more than the last trip brought.
    More,
    /// This space takes the place of another, and not all of that is here.
    Copy,
}

/// What is known of the exchange. It lives next to the open vault.
#[derive(Debug)]
pub struct Exchange {
    keys: SeatKeys,
    key: SpaceKey,
    received: Received,
    pub(crate) originals: HashMap<(Id, u64), Original>,
    state: State,
    /// Whether the vault may have less than `state`, after something could not be stored.
    unstored: bool,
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
    forks: HashMap<(Id, String), (Id, u64)>,
    /// How much came from a seat since it last had nothing more.
    pub(crate) load: BTreeMap<Id, (u64, u64)>,
    allowed: HashSet<Id>,
    pub(crate) files: BTreeMap<Id, Attachment>,
    /// Attachments of this seat that are in the folder before what names them is.
    carried: HashSet<Id>,
    /// The last one that was asked for, so that all have their turn.
    asked: Option<Id>,
    /// Those that are damaged there. They are not brought again and again.
    spoiled: HashSet<Id>,
    /// Those that are not there. They may still come.
    absent: HashSet<Id>,
    /// Whether a file that should go there cannot be read.
    broken: bool,
    /// How much of attachments came since the last time that nothing was wanted, and
    /// up to how much the user agreed.
    pub(crate) brought: (u64, u64),
    /// Whether something was missing the last time.
    gone: bool,
    /// Whether the folder had more than the last trip brought.
    more: bool,
    /// How much of the vault before this one could not be read, so that it stayed there.
    left_behind: usize,
    repair: Option<Repair>,
    /// The spaces that take the place of this one.
    next: Vec<Next>,
    /// The highest count of those that were begun.
    started: u64,
    /// Whether the spaces in the folder have been listed, since this was opened or the
    /// folder was changed.
    looked: bool,
}

impl Exchange {
    /// Joins a space with a vault that has nothing of it yet, or founds one. These are the
    /// first entries of its list, up to one with these keys at least.
    pub fn begin<D: Disk>(
        library: &mut Library<D, Team>,
        keys: SeatKeys,
        space: Id,
        list: &[Vec<u8>],
        env: (&impl Clock, &mut impl Rng),
    ) -> Result<Self, SaveError> {
        Exchange::join(library, keys, space, list, false, env)
    }

    /// The same for a seat that another computer may be using by now, as it comes from a
    /// vault that was put back from a copy. It sends nothing, from the start on.
    pub fn begin_retired<D: Disk>(
        library: &mut Library<D, Team>,
        keys: SeatKeys,
        space: Id,
        list: &[Vec<u8>],
        env: (&impl Clock, &mut impl Rng),
    ) -> Result<Self, SaveError> {
        Exchange::join(library, keys, space, list, true, env)
    }

    fn join<D: Disk>(
        library: &mut Library<D, Team>,
        keys: SeatKeys,
        space: Id,
        list: &[Vec<u8>],
        retired: bool,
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
        let mut writes: Vec<_> = writes.collect();
        if retired {
            let state = State {
                retired,
                ..State::default()
            };
            // In one go with the list, so that there is no time when it may send.
            writes.push(write(Entry::State(state)));
        }
        library.receive(Vec::new(), writes, clock, rng)?;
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
        let mut exchange = Exchange {
            keys,
            key,
            received,
            originals,
            state,
            unstored: false,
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
            absent: HashSet::new(),
            broken: false,
            brought: (0, 0),
            gone: false,
            more: false,
            left_behind: 0,
            repair: None,
            next: Vec::new(),
            started: 0,
            looked: false,
        };
        exchange.started = exchange.state.replaced;
        exchange.put_back();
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
        // Who is in the space that took its place may not read what goes here, and who
        // was left out of it still may.
        self.may_write() && !self.state.retired && self.state.replaced == 0
    }

    /// Whether a finished space that took the place of this one was ever seen.
    pub fn is_replaced(&self) -> bool {
        self.state.replaced > 0
    }

    /// Takes over what another vault of the same space has seen of those that took its
    /// place, so that a new seat of this computer does not forget it.
    pub fn saw_replaced<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        before: &Exchange,
        (clock, rng): (&impl Clock, &mut impl Rng),
    ) -> Result<(), SaveError> {
        let same = self.received.roster().space == before.received.roster().space;
        if !same || before.state.replaced <= self.state.replaced {
            return Ok(());
        }
        let mut state = self.state.clone();
        state.replaced = before.state.replaced;
        state.replaced_by = before.state.replaced_by;
        let record = write(Entry::State(state.clone()));
        library.receive(Vec::new(), vec![record], clock, rng)?;
        (self.state, self.started) = (state, self.started.max(before.state.replaced));
        Ok(())
    }

    /// Whether this vault is a copy of one that went on.
    pub fn is_retired(&self) -> bool {
        self.state.retired
    }

    /// Whether a file of this seat that should go to the folder cannot be read.
    pub fn is_broken(&self) -> bool {
        self.broken
    }

    /// Whether there are two lists, so that nothing is exchanged any more.
    pub fn is_halted(&self) -> bool {
        self.state.halted
    }

    /// Whose files, or what else, has not all come here. Those from whom nothing more is
    /// taken are not among them.
    pub fn gaps(&self) -> BTreeSet<Gap> {
        let seats = self.waits.keys().copied().chain(self.much());
        let seats = seats.filter(|seat| self.received.stopped(*seat).is_none());
        let mut gaps: BTreeSet<Gap> = seats.map(Gap::Seat).collect();
        gaps.extend(self.more.then_some(Gap::More));
        gaps.extend((!self.received.is_whole()).then_some(Gap::Copy));
        gaps
    }

    /// How many things of the vault that [`Exchange::take_over`] took from could not be
    /// read, so that they are not here.
    pub fn left_behind(&self) -> usize {
        self.left_behind
    }

    /// Forgets what was seen in the folder, as another one takes its place.
    pub fn forget_folder(&mut self) {
        (self.clear, self.gone, self.broken, self.more) = (false, false, false, false);
        (self.list, self.repair, self.asked) = (None, None, None);
        self.waits.clear();
        self.here.clear();
        self.forks.clear();
        self.split.clear();
        self.shown.clear();
        self.carried.clear();
        self.spoiled.clear();
        self.absent.clear();
        self.next.clear();
        self.looked = false;
        self.put_back();
    }

    /// Whether another computer with the key of the list has written in it, so that this one
    /// may not before the user says so.
    pub fn is_passed(&self) -> bool {
        self.state.passed
    }

    /// Whether someone has seen more of the list than is here. If it went on from here, there
    /// would be two.
    pub fn is_short(&self) -> bool {
        self.short().is_some()
    }

    /// How many entries of the list someone has seen that are not here, as far as is
    /// known.
    pub fn behind(&self) -> u32 {
        let seen = self.waits.values().filter_map(|wait| match wait {
            Wait::Roster(number) => Some(*number),
            _ => None,
        });
        let most = seen.max().unwrap_or(0);
        most.saturating_sub(self.received.roster().len())
    }

    /// One who has seen more of the list, or says so.
    fn short(&self) -> Option<Id> {
        let mut waits = self.waits.iter();
        let wait = waits.find(|(_, wait)| matches!(wait, Wait::Roster(_)));
        wait.map(|(seat, _)| *seat)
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
        if !self.absent.is_empty() {
            troubles.push(Trouble::Absent(self.absent.len()));
        }
        if self.gone {
            troubles.push(Trouble::Gone);
        }
        if self.broken {
            troubles.push(Trouble::Broken);
        }
        if self.state.passed {
            troubles.push(Trouble::Passed);
        }
        troubles.extend(self.short().map(Trouble::ShortList));
        troubles.extend(self.next_trouble());
        if self.is_building() && self.repair.as_ref().is_some_and(|r| r.last && r.lost() > 0) {
            troubles.push(Trouble::Unbuilt);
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
        // One that is under way goes on. A quiet one only fills, and gives way to this.
        if self.repaired().is_some_and(|repair| repair.left() > 0) {
            return;
        }
        let members = (1..=self.listed()).map(Spot::Member);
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

    /// How far the last repair is, if the user wanted one since the vault was opened.
    pub fn repaired(&self) -> Option<&Repair> {
        self.repair.as_ref().filter(|repair| !repair.quiet)
    }

    /// After all was taken over from another vault, puts the attachments in the folder that
    /// are missing there: whoever made this space may not have had them.
    fn put_back(&mut self) {
        // One that looks at everything does this as well.
        let busy = self.repair.as_ref().is_some_and(|repair| repair.left() > 0);
        if self.state.moved == Some(Moved::Here) && !busy && !self.state.retired {
            let files = self.files.values().filter(|file| file.here && !file.new);
            let files = files.map(|file| Spot::File(file.attached.clone()));
            self.repair = Some(Repair::fill(files));
        }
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

    /// What the repair needs: what to put there and what to look at, and whether something
    /// to put there cannot be read just now.
    #[allow(clippy::type_complexity)]
    fn to_repair<D: Disk>(
        &self,
        library: &mut Library<D, Team>,
    ) -> Result<(Vec<(Spot, Vec<u8>, Hash, bool)>, Vec<(Spot, Hash)>, bool), Error> {
        let (mut fill, mut look, mut stalled) = (Vec::new(), Vec::new(), false);
        let Some(repair) = &self.repair else {
            return Ok((fill, look, stalled));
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
            // One that is damaged here counts as lost, and does not hold up the rest. Any
            // other may be read the next time, and they are seen to in their order.
            let Ok(file) = readable(file) else {
                stalled = true;
                break;
            };
            let file = file.unwrap_or_default();
            load += file.len() as u64;
            fill.push((spot.clone(), file, self.hash(spot)?, *instead));
        }
        for spot in repair.to_look() {
            look.push((spot.clone(), self.hash(spot)?));
        }
        Ok((fill, look, stalled))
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
        let (len, agreed) = self.brought;
        let most = MOST_BYTES.max(agreed);
        let next = self.wanted().next().map(|file| file.len);
        next.is_some_and(|next| len.saturating_add(next) > most)
    }

    /// Brings all attachments that are wanted now, however much they are.
    pub fn allow_files(&mut self) {
        let wanted = self.wanted().map(|file| file.len);
        let coming = wanted.fold(0, u64::saturating_add);
        self.brought.1 = self.brought.0.saturating_add(coming);
    }

    /// How many attachments are not in this vault.
    pub fn lacking(&self) -> usize {
        self.files.values().filter(|file| !file.here).count()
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
        let (mut added, mut writes, mut new) = (Vec::new(), Vec::new(), Vec::new());
        for (name, bytes) in files {
            let (attached, sealed) = Attached::new(&self.key, bytes, rng)?;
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

    /// What the files of the attachments are encrypted with, by their ids.
    pub fn file_keys(&self) -> impl Iterator<Item = (Id, OtherKey)> + '_ {
        self.files.iter().filter_map(|(id, file)| {
            let key = file.attached.file_key(&self.key).ok()?;
            let space = self.key.space.0;
            Some((*id, OtherKey { space, key }))
        })
    }

    /// What is in an attachment. If it is not as it was, it is brought again.
    pub fn read_file<D: Disk>(
        &mut self,
        library: &mut Library<D, Team>,
        id: Id,
    ) -> Result<Zeroizing<Vec<u8>>, Error> {
        let file = self.files.get_mut(&id).filter(|file| file.here);
        let file = file.ok_or(ErrorKind::NotFound)?;
        let sealed = library.sealed(id, file.attached.len);
        let bytes = sealed.and_then(|sealed| file.attached.open(&self.key, &sealed));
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
        let roster = self.received.roster();
        let key = SpaceKey::new(self.key.space, self.key.stored());
        if self.state.halted {
            // All that can still come is another space.
            return Ok(Some(Errand::only_next(roster.clone(), key)));
        }
        let seat = self.seat();
        let mut put = Vec::new();
        for (seat, number) in &self.split {
            let kept = self.received.file(*seat, *number);
            let kept = kept.ok_or(ErrorKind::Damaged)?;
            // Someone else may have it, too.
            if let Some(file) = readable(self.original(library, (*seat, *number)))? {
                put.push((Spot::Fork(*seat, *number, kept.hash), file));
            }
        }
        // Nothing goes there before all that belongs to it is in this vault.
        let writes = self.writes() && self.state.stage != Some(Stage::Gather);
        let mut load = 0;
        let mut number = self.state.uploaded + 1;
        let mut broken = false;
        let mut damaged = Vec::new();
        'files: while writes && number <= self.last() && load < LOAD {
            let Some(file) = readable(self.original(library, (seat, number)))? else {
                // The others can still be read.
                broken = true;
                break;
            };
            // Who reads it finds the attachments there already.
            for attached in self.read(seat, number, &file)?.files {
                let id = attached.id();
                if self.carried.contains(&id) || load >= LOAD {
                    continue;
                }
                // One that is damaged here must not hold up the rest.
                match library.sealed(id, attached.len) {
                    Ok(sealed) => {
                        load += sealed.len() as u64;
                        put.push((Spot::File(attached), sealed));
                    }
                    Err(e) if matches!(e.kind, ErrorKind::Damaged | ErrorKind::NotFound) => {
                        damaged.push(id);
                    }
                    // It may be read the next time. Until then, neither this file nor
                    // one after it goes there.
                    Err(_) => {
                        broken = true;
                        break 'files;
                    }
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
            for number in 1..=self.listed() {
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
        // Its own files are in this vault, but for one that was retired from the start,
        // which never sends: what another computer writes for the seat comes to it as
        // from anyone, the copy of the space first.
        // In a copy of a space its files cannot be told from written ones: left as it was.
        let made_some = self.received.roster().origin.is_none() && self.last() > 0;
        let sent_none = self.state.retired && self.state.uploaded == 0 && !made_some;
        if !self.state.retired || self.received.is_whole() && !sent_none {
            skip.insert(seat);
        }
        let next = self.received.roster().seats.iter();
        let (mut fill, look, stalled) = self.to_repair(library)?;
        let replaced = self.is_replaced();
        if replaced {
            fill.clear();
        }
        Ok(Some(Errand {
            roster: roster.clone(),
            key,
            entries,
            own: writes.then(|| (seat, self.last())),
            uploaded: self.state.uploaded,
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
            broken,
            damaged,
            stalled,
            only_next: false,
            replaced,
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
            self.unstored = true;
            let keys = SeatKeys {
                signing: Signing::from_stored(self.keys.signing.stored()),
                opening: crate::seat::Opening::from_stored(self.keys.opening.stored()),
            };
            let space = self.received.roster().space;
            // If it cannot be read just now, this one stays as it is.
            let new = Exchange::open(library, keys, space)?;
            let old = std::mem::replace(self, new);
            self.keep_seen(old);
        }
        result
    }

    /// Takes over what is only known in memory of the folder and of what the user said,
    /// from before the vault was read again. What the vault has comes from there, and
    /// `forks` are looked at again, as what followed from them may not be stored.
    fn keep_seen(&mut self, old: Exchange) {
        // What stops or narrows the exchange stays, even where it was not stored. How far
        // something got comes from the vault, so that it is done again if in doubt.
        self.state.halted |= old.state.halted;
        self.state.retired |= old.state.retired;
        self.state.passed |= old.state.passed;
        for (seat, why) in old.received.stops() {
            self.received.stop(seat, why);
        }
        match old.state.replaced.cmp(&self.state.replaced) {
            Ordering::Greater => {
                self.state.replaced = old.state.replaced;
                self.state.replaced_by = old.state.replaced_by;
            }
            // Two of one count: which of them it is cannot be said.
            Ordering::Equal if old.state.replaced_by != self.state.replaced_by => {
                self.state.replaced_by = None;
            }
            Ordering::Equal | Ordering::Less => {}
        }
        self.unstored = true;
        self.clear = old.clear;
        self.list = old.list;
        self.waits = old.waits;
        self.here = old.here;
        self.unsent = old.unsent;
        self.split = old.split;
        // One that did not come into the vault cannot be shown.
        let received = &self.received;
        self.split
            .retain(|(seat, number)| received.file(*seat, *number).is_some());
        self.shown = old.shown;
        self.load = old.load;
        self.allowed = old.allowed;
        self.carried = old.carried;
        self.asked = old.asked;
        self.spoiled = old.spoiled;
        self.absent = old.absent;
        self.broken = old.broken;
        self.brought = old.brought;
        self.gone = old.gone;
        self.more = old.more;
        self.left_behind = old.left_behind;
        self.repair = old.repair.or(self.repair.take());
        self.next = old.next;
        self.looked = old.looked;
        self.started = self.started.max(old.started);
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
        self.broken = found.broken;
        self.more = found.more;
        // What an errand that stopped did not see may still be missing.
        self.gone = found.gone || found.failed.is_some() && self.gone;
        if let Some(next) = found.next {
            self.note_next(next);
        }
        if let Some(repair) = &mut self.repair {
            repair.filled(found.filled);
            repair.looked(found.looked);
        }
        let left = self.repair.as_ref().map_or(0, Repair::left);
        if self.state.moved == Some(Moved::Here) && left == 0 && !self.state.retired {
            self.state.moved = Some(Moved::Shared);
        }
        let carried = !found.carried.is_empty();
        self.carried.extend(found.carried);
        // As with one that cannot be read: it is brought again. It is not tried again
        // before that, and the record says so only when another one is there.
        for id in found.damaged {
            self.carried.insert(id);
            if let Some(file) = self.files.get_mut(&id) {
                file.here = false;
            }
        }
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
                    // Whoever writes in it has what they wrote before it goes there.
                    self.state.passed |= found.owner;
                }
                Err(refused) => {
                    self.list = Some(refused);
                    break;
                }
            }
        }
        if !writes.is_empty() {
            // With it, as the entries are not new the next time.
            writes.push(write(Entry::State(self.state.clone())));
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
        self.absent.extend(found.absent);
        let still = |id: &Id| {
            let here = self.files.get(id).is_none_or(|file| file.here);
            !here && !self.spoiled.contains(id)
        };
        self.absent.retain(still);
        self.asked = found.asked.or(self.asked);
        let changed = self.take_changes(library, clock, rng)?;
        if self.wanted().next().is_none() {
            self.brought = (0, 0);
        }
        if !found.unread && !found.more {
            // Everybody was asked for all they have.
            let much: BTreeSet<Id> = self.much().collect();
            self.load.retain(|seat, _| much.contains(seat));
            self.allowed.clear();
        }
        self.state.stops = self.received.stops().collect();
        // It has to be called even then, as it is what moves the check on. With something
        // that cannot be read just now, going again at once would not get further.
        let built = self.see_to_copy() && !found.stalled;
        if self.state != before || self.unstored {
            let state = write(Entry::State(self.state.clone()));
            library.receive(Vec::new(), vec![state], clock, rng)?;
            self.unstored = false;
        }
        self.merge(library)?;
        // Nothing is put back into a space that another has taken the place of.
        if self.is_replaced() {
            self.repair.iter_mut().for_each(Repair::drop_fill);
        }
        let went_on = self.originals.len() > files || entered > known || brought || carried;
        let repairs = self.repair.as_ref().is_some_and(|repair| repair.left() > 0);
        let repairs = repairs && !found.stalled;
        // What cannot be read is tried again after the usual pause.
        let sends = self.writes() && !self.is_uploaded() && !self.broken;
        let sends = sends && self.state.stage != Some(Stage::Gather);
        let again = found.more && went_on || sends || repairs || built;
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
            self.forks.insert((seat, name), place);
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
        if others.any(|((_, other), at)| *at == place && *other != name) {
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
        let bytes = entry.write();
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
        // From now on it goes to the space that takes the place of this one.
        let may = may && self.next.is_empty() && !self.is_building();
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
        let mut named = BTreeSet::new();
        for (object, pending) in pending {
            let version = Version {
                object,
                parents: pending.parents,
                vouched: match pending.object {
                    Some(_) => pending.vouched,
                    None => Vec::new(),
                },
                content: pending.object,
                copied: None,
            };
            let len = room(&version)?;
            let ids = version.content.as_ref().map(Object::attachments);
            let ids = ids.unwrap_or_default().into_iter();
            let new = ids.filter(|id| self.files.get(id).is_some_and(|file| file.new));
            let new: BTreeSet<Id> = new.filter(|id| !named.contains(id)).collect();
            let much = size + len > CONTENT || named.len() + new.len() > MAX_PARTS;
            if versions.len() == MAX_PARTS || !versions.is_empty() && much {
                break;
            }
            size += len;
            named.extend(new);
            versions.push(version);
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
                // Together they can still be too much, so that fewer go this time.
                loop {
                    if good.is_empty() {
                        return Ok(false);
                    }
                    if let Some(file) = self.file(good.clone(), rng)? {
                        break file;
                    }
                    good.truncate(good.len() / 2);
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
            let Some(base) = self.received.base(&these, &those) else {
                continue;
            };
            // Without it they stand next to each other as if they came from nothing.
            if let Some(object) = readable(self.content(library, base))? {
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
        // Nobody may keep the owner's own computer from coming, not by what they say either.
        // Who was left out of the space that took its place still has the key of this one.
        let unfit = who.role != Role::Owner && (self.is_short() || self.is_replaced());
        if self.state.halted || self.is_building() || unfit {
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

/// About how much of a file a version takes.
fn room(version: &Version) -> Result<usize, SaveError> {
    let content = version.content.as_ref();
    let bytes = content.map(Object::to_bytes).transpose();
    let bytes = bytes.map_err(|_| SaveError::TooLong)?;
    let files = content.map_or(0, |object| object.attachments().len());
    let copied = version.copied.as_ref().map_or(0, |c| c.vouched.len());
    let vouched = version.vouched.len() + copied + version.parents.len();
    Ok(bytes.map_or(0, |bytes| bytes.len()) + 32 * vouched + 128 * files + 128)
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
    Write::exchange(entry.record(), entry.write(), files)
}

fn write(entry: Entry) -> Write<Stored> {
    let bytes = entry.write();
    Write::exchange(entry.record(), bytes, Vec::new())
}

/// `None` for what is damaged or gone in this vault.
fn readable<T>(result: Result<T, Error>) -> Result<Option<T>, Error> {
    match result {
        Ok(there) => Ok(Some(there)),
        Err(e) if matches!(e.kind, ErrorKind::Damaged | ErrorKind::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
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

    /// How many attachments of this seat are damaged or gone here.
    pub fn damaged(&self) -> usize {
        self.damaged.len()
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
