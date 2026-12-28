//! The shared folder (§2). An [`Errand`] says what to bring there and what to look for,
//! and [`Errand::run`] gives back what was [`Found`]. It needs nothing of the vault, so
//! that a slow server holds up nobody who writes.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use fastnotes_core::id::Id;
use fastnotes_vault::attachment::file_len;
use fastnotes_vault::env::Rng;

use crate::change::{self, Attached, MAX_NUMBER};
use crate::exchange::Next;
use crate::invite::{self, Invite};
use crate::repair::Filled;
use crate::roster::{self, Roster};
use crate::seat::{SeatKeys, SpaceKey};
use crate::Hash;

/// How many bytes and files one errand brings back, but for the last file.
const LOAD: usize = 32 << 20;
const FILES: usize = 2_000;
/// How many files of `fork/` one errand brings back.
const FORKS: usize = 16;
/// Files in one folder below `new/`.
const BUCKET: u64 = 1000;
/// The most names in one folder. With more it is not listed at all.
const MOST_NAMES: usize = 100_000;
/// How many files that were given another name are looked at for one place.
const MOST_ASIDE: usize = 64;

/// What a shared folder can do. Paths start at its root and have only the names that
/// this module gives.
pub trait Share {
    /// The names in a folder; none if it is not there.
    fn names(&mut self, folder: &Path) -> io::Result<Vec<String>>;
    /// What is in a file, but no more than one byte beyond `most`; `None` if it is not
    /// there. What is no file counts as one with nothing in it.
    fn read(&mut self, file: &Path, most: usize) -> io::Result<Option<Vec<u8>>>;
    /// Writes a new file so that it stays, and the folders it is in where they are missing.
    fn write(&mut self, file: &Path, bytes: &[u8]) -> io::Result<()>;
    /// What is no folder, but is where one that this file is in should be.
    fn in_the_way(&mut self, file: &Path) -> io::Result<Option<PathBuf>>;
    /// Gives a file another name, or fails with [`io::ErrorKind::AlreadyExists`] if there
    /// is one of that name.
    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()>;
    /// Removes a file.
    fn remove(&mut self, file: &Path) -> io::Result<()>;
}

/// Where a file belongs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Spot {
    /// An entry of the list of members.
    Member(u32),
    /// The answer to an invitation.
    Request(Id),
    /// What a seat changed.
    Change(Id, u64),
    /// One of two files that a seat signed with the same number.
    Fork(Id, u64, Hash),
    /// An attachment.
    File(Attached),
}

impl Spot {
    pub(crate) fn path(&self, space: Id) -> PathBuf {
        let path = root(space);
        match self {
            Spot::Member(number) => path.join("members").join(format!("{number:010}")),
            Spot::Request(invite) => path.join("join").join(invite.to_string()),
            Spot::Change(seat, number) => {
                let seat = path.join("new").join(seat.to_string());
                let bucket = seat.join(format!("{:010}", number / BUCKET));
                bucket.join(format!("{number:020}"))
            }
            Spot::Fork(seat, number, hash) => {
                let seat = path.join("fork").join(seat.to_string());
                seat.join(fork_name(*number, hash))
            }
            Spot::File(attached) => {
                let name = attached.id().to_string();
                let folder = name.get(..2).unwrap_or_default();
                path.join("att").join(folder).join(&name)
            }
        }
    }

    /// The hash of a file that nobody but its writer can have put there, unless it is not
    /// one.
    fn genuine(&self, roster: &Roster, key: &SpaceKey, file: &[u8]) -> Option<Hash> {
        match self {
            Spot::Member(number) => roster.signed_as(*number, file),
            // Whether it is one, only the owner can tell.
            Spot::Request(_) => Some(*blake3::hash(file).as_bytes()),
            Spot::Change(seat, number) => roster.genuine(*seat, *number, file),
            // Another one of that seat does not belong there.
            Spot::Fork(seat, number, hash) => {
                let there = roster.genuine(*seat, *number, file);
                there.filter(|there| there == hash)
            }
            Spot::File(attached) => {
                let open = attached.open(key, file);
                open.is_ok().then_some(attached.content)
            }
        }
    }

    fn most(&self) -> usize {
        match self {
            Spot::Member(_) => roster::MAX_FILE,
            Spot::Request(_) => invite::MAX_FILE,
            Spot::Change(..) | Spot::Fork(..) => change::MAX_FILE,
            Spot::File(attached) => usize::try_from(file_len(attached.len)).unwrap_or(0),
        }
    }
}

/// The folder with all spaces.
const SPACES: &str = "spaces";

fn root(space: Id) -> PathBuf {
    Path::new(SPACES).join(space.to_string())
}

pub(crate) fn fork_name(number: u64, hash: &Hash) -> String {
    let start = hash.first_chunk().copied().unwrap_or_default();
    format!("{number:020}-{}", Id(start))
}

/// The number that a name stands for, if it is written with as many digits as it must.
fn number(name: &str, digits: usize) -> Option<u64> {
    let right = name.len() == digits && name.bytes().all(|b| b.is_ascii_digit());
    let number = right.then(|| name.parse().ok())??;
    (number <= MAX_NUMBER).then_some(number)
}

/// Whether the name is that of a file below `fork/`, and the number in it.
fn fork_number(name: &str) -> Option<u64> {
    let (start, hash) = name.split_once('-')?;
    number(start, 20).filter(|_| is_hex(hash, 32))
}

/// Whether it is so many small hexadecimal digits, as the program writes them.
fn is_hex(text: &str, digits: usize) -> bool {
    text.len() == digits && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether this is a file that the program writes into before it gets its name, which is
/// one for which `of` holds.
fn is_left(name: &str, of: impl FnOnce(&str) -> bool) -> bool {
    stem(name, ".tmp").is_some_and(of)
}

/// The name of which [`beside`] has made this one, with this end.
fn stem<'a>(name: &'a str, end: &str) -> Option<&'a str> {
    let (whole, random) = name.strip_suffix(end)?.rsplit_once('.')?;
    is_hex(random, 16).then_some(whole)
}

/// Whether the error is about what was asked for, and not about reaching the folder.
fn only_there(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::InvalidInput
            | io::ErrorKind::InvalidData
            | io::ErrorKind::PermissionDenied
            | io::ErrorKind::IsADirectory
    )
}

/// What to do in the folder.
#[derive(Debug)]
pub struct Errand {
    pub(crate) roster: Roster,
    pub(crate) key: SpaceKey,
    /// The whole list, if this is its owner, who has to see to it that it is there.
    pub(crate) entries: Vec<Vec<u8>>,
    /// The seat of this computer, and its last file. Only if it may write.
    pub(crate) own: Option<(Id, u64)>,
    /// The last file of this seat that was known to be there.
    pub(crate) uploaded: u64,
    /// What has to be there, in this order.
    pub(crate) put: Vec<(Spot, Vec<u8>)>,
    /// The next file of every seat.
    pub(crate) next: HashMap<Id, u64>,
    /// The seats from which nothing is wanted.
    pub(crate) skip: HashSet<Id>,
    /// The files below `fork/` that were looked at, by their seat and name.
    pub(crate) forks: HashSet<(Id, String)>,
    /// The invitations that may have been answered.
    pub(crate) invites: Vec<Id>,
    /// The attachments that are wanted.
    pub(crate) get: Vec<Attached>,
    /// What to put there again if it is missing, or if the last says so in the place of
    /// something else. Before that comes the hash it must have.
    pub(crate) fill: Vec<(Spot, Vec<u8>, Hash, bool)>,
    /// What should be there, with its hash.
    pub(crate) look: Vec<(Spot, Hash)>,
    /// Whether a file of this seat that should go there cannot be read here.
    pub(crate) broken: bool,
    /// The attachments that should go there and are damaged or gone here.
    pub(crate) damaged: Vec<Id>,
    /// Whether something of `fill` could not be read just now, and was left out.
    pub(crate) stalled: bool,
    /// Whether to look for nothing but a space that takes the place of this one.
    pub(crate) only_next: bool,
    /// Whether such a space was ever seen, so that nothing is written into this one.
    pub(crate) replaced: bool,
}

/// What an errand brought back. Nothing in it is to be trusted.
#[derive(Debug, Default)]
pub struct Found {
    /// The spaces that say they take the place of this one and are whole, with their lists,
    /// if it was looked for them.
    pub(crate) next: Option<Vec<(Id, Vec<Vec<u8>>)>>,
    /// Whether it was for who has the key of the list.
    pub(crate) owner: bool,
    /// The next entries of the list, in order.
    pub(crate) entries: Vec<Vec<u8>>,
    /// Another entry than that which is known, signed by the owner.
    pub(crate) split: bool,
    /// A file of this seat that this vault did not make.
    pub(crate) copied: bool,
    /// Whether the files of this seat were looked at, and end where they should.
    pub(crate) clear: bool,
    /// The last file of this seat that is known to be there now.
    pub(crate) uploaded: u64,
    /// The next files of the others.
    pub(crate) files: Vec<(Id, u64, Vec<u8>)>,
    /// What is below `fork/`, with its name there.
    pub(crate) forks: Vec<(Id, u64, String, Vec<u8>)>,
    /// The answers to invitations.
    pub(crate) requests: Vec<(Id, Vec<u8>)>,
    /// The attachments of this seat that are known to be there now.
    pub(crate) carried: Vec<Id>,
    /// Attachments, each with its file, which is the right one.
    pub(crate) attachments: Vec<(Id, Vec<u8>)>,
    /// The last attachment that was looked for.
    pub(crate) asked: Option<Id>,
    /// Attachments in whose place is something else.
    pub(crate) spoiled: Vec<Id>,
    /// Attachments that are not there.
    pub(crate) absent: Vec<Id>,
    /// That of [`Errand::broken`].
    pub(crate) broken: bool,
    /// Those of [`Errand::damaged`], and what else of its attachments is not right.
    pub(crate) damaged: Vec<Id>,
    /// Whether something is missing that was there.
    pub(crate) gone: bool,
    /// What there is of [`Errand::look`], as far as it came.
    pub(crate) looked: Vec<Is>,
    /// What became of the files of [`Errand::fill`], as far as it came.
    pub(crate) filled: Vec<Filled>,
    /// That of [`Errand::stalled`].
    pub(crate) stalled: bool,
    /// How many files were in the way and have another name now.
    pub(crate) aside: usize,
    /// Whether there may be more.
    pub(crate) more: bool,
    /// What stopped it before the end.
    pub(crate) failed: Option<io::ErrorKind>,
    /// Whether all that everybody was asked for has come, so that nothing is left over.
    pub(crate) whole: bool,
}

/// What is where a file should be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Is {
    /// The file.
    There,
    /// Nothing.
    Gone,
    /// Something else.
    Wrong,
}

/// What is where a file has to be now.
#[derive(PartialEq, Eq)]
enum There {
    /// The file.
    It,
    /// Another one that the same writer signed for this place.
    Other,
}

impl Errand {
    /// Only looks for a space that takes the place of this one.
    pub(crate) fn only_next(roster: Roster, key: SpaceKey) -> Self {
        Errand {
            roster,
            key,
            entries: Vec::new(),
            own: None,
            uploaded: 0,
            put: Vec::new(),
            next: HashMap::new(),
            skip: HashSet::new(),
            forks: HashSet::new(),
            invites: Vec::new(),
            get: Vec::new(),
            fill: Vec::new(),
            look: Vec::new(),
            broken: false,
            damaged: Vec::new(),
            stalled: false,
            only_next: true,
            replaced: false,
        }
    }

    /// The hash of a file, if it is one for this place.
    fn genuine(&self, spot: &Spot, file: &[u8]) -> Option<Hash> {
        spot.genuine(&self.roster, &self.key, file)
    }

    /// Goes there and back.
    pub fn run(mut self, share: &mut impl Share, rng: &mut impl Rng) -> Found {
        let mut found = Found {
            broken: self.broken,
            damaged: std::mem::take(&mut self.damaged),
            owner: !self.entries.is_empty(),
            stalled: self.stalled,
            ..Found::default()
        };
        // After something could not be written nothing more is, but all that the others
        // wrote still comes.
        let mut unwritten = None;
        let read = self.go(share, rng, &mut found, &mut unwritten);
        found.failed = unwritten.or(read.err().map(|e| e.kind()));
        found
    }

    fn go(
        &mut self,
        share: &mut impl Share,
        rng: &mut impl Rng,
        found: &mut Found,
        unwritten: &mut Option<io::ErrorKind>,
    ) -> io::Result<()> {
        let next = self.spaces(share)?;
        // Seen on this very trip counts as well: from then on nothing is written here.
        let takes_over =
            |(space, list): &(Id, Vec<_>)| Next::read(*space, list.clone(), &self.roster).is_some();
        self.replaced |= next.iter().any(takes_over);
        found.next = Some(next);
        if self.only_next {
            return Ok(());
        }
        if self.replaced {
            self.put.clear();
            self.fill.clear();
        }
        self.members(share, rng, found, unwritten)?;
        if found.split {
            return Ok(());
        }
        if let Some((seat, last)) = self.own {
            found.copied = self.went_on(share, seat, last)?;
            // Also while something waits to go there.
            let uploaded = self.uploaded;
            found.gone |= uploaded > 0 && self.is_gone(share, seat, uploaded)?;
        }
        for (spot, bytes) in std::mem::take(&mut self.put) {
            if unwritten.is_some() {
                break;
            }
            // Nothing more is written for this seat, but the others are still read.
            if found.copied {
                break;
            }
            if let Spot::File(attached) = &spot {
                // What is damaged here must not become that of all. It counts as
                // carried nevertheless: else one that fills a whole trip would hold up
                // what comes after it for good.
                if self.genuine(&spot, &bytes).is_none() {
                    found.carried.push(attached.id());
                    found.damaged.push(attached.id());
                    continue;
                }
            }
            let done = match &spot {
                Spot::File(_) => self.tidy(share, &spot),
                _ => Ok(()),
            };
            let done = done.and_then(|()| self.put(share, rng, &spot, &bytes, found));
            let there = match done {
                Ok(there) => there,
                Err(error) => {
                    *unwritten = Some(error.kind());
                    break;
                }
            };
            match (spot, there) {
                (Spot::Change(_, number), There::It) => found.uploaded = number,
                (Spot::Change(..), There::Other) => found.copied = true,
                (Spot::File(attached), _) => found.carried.push(attached.id()),
                _ => {}
            }
        }
        found.clear = self.own.is_some() && !found.copied && !self.replaced;
        self.changes(share, found)?;
        self.forks(share, found)?;
        if let Err(error) = match unwritten {
            None if !found.copied => self.fill(share, rng, found),
            _ => Ok(()),
        } {
            *unwritten = Some(error.kind());
        }
        self.look(share, found)?;
        for invite in &self.invites {
            let spot = Spot::Request(*invite);
            if let Some(file) = share.read(&spot.path(self.roster.space), spot.most())? {
                found.requests.push((*invite, file));
            }
        }
        self.attachments(share, found)?;
        found.whole = !found.more;
        Ok(())
    }

    /// The spaces next to this one that go on from it.
    fn spaces(&self, share: &mut impl Share) -> io::Result<Vec<(Id, Vec<Vec<u8>>)>> {
        let mut found = Vec::new();
        for name in share.names(Path::new(SPACES))? {
            let space = Id::parse(&name).filter(|id| id.to_string() == name);
            let Some(space) = space.filter(|space| *space != self.roster.space) else {
                continue;
            };
            match self.beside(share, space) {
                Ok(list) => found.extend(list.map(|list| (space, list))),
                // Only that one is at fault, and it must not keep this one away.
                Err(error) if only_there(error.kind()) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(found)
    }

    /// The list of another space, if it goes on from this one.
    fn beside(&self, share: &mut impl Share, space: Id) -> io::Result<Option<Vec<Vec<u8>>>> {
        let spot = Spot::Member(1);
        let first = share.read(&spot.path(space), spot.most())?;
        let first = first.and_then(|file| Roster::begin(space, &file).ok());
        match first.is_some_and(|first| first.goes_on_from(&self.roster)) {
            true => list(share, space).map(Some),
            false => Ok(None),
        }
    }

    /// The list: that it is what is known here, and what came after that.
    fn members(
        &mut self,
        share: &mut impl Share,
        rng: &mut impl Rng,
        found: &mut Found,
        unwritten: &mut Option<io::ErrorKind>,
    ) -> io::Result<()> {
        let last = Spot::Member(self.roster.len());
        let there = share.read(&last.path(self.roster.space), last.most())?;
        let hash = there.and_then(|file| self.genuine(&last, &file));
        found.split = hash.is_some_and(|hash| hash != *self.roster.last());
        if hash.is_none() {
            found.gone |= self.entries.is_empty();
            if self.replaced {
                self.entries.clear();
            }
            for (number, entry) in (1..).zip(std::mem::take(&mut self.entries)) {
                let spot = Spot::Member(number);
                match self.put(share, rng, &spot, &entry, found) {
                    Ok(There::It) => {}
                    // Two lists: nothing after this place may go there.
                    Ok(There::Other) => {
                        found.split = true;
                        break;
                    }
                    Err(error) => {
                        *unwritten = Some(error.kind());
                        break;
                    }
                }
            }
        }
        while !found.split {
            let next = Spot::Member(self.roster.len().saturating_add(1));
            let Some(file) = share.read(&next.path(self.roster.space), next.most())? else {
                break;
            };
            let good = self.roster.add(&file).is_ok();
            found.entries.push(file);
            if !good {
                break;
            }
        }
        Ok(())
    }

    /// Whether another vault has gone on writing for this seat. Clears away what this one
    /// did not finish.
    fn went_on(&self, share: &mut impl Share, seat: Id, last: u64) -> io::Result<bool> {
        let folder = root(self.roster.space).join("new").join(seat.to_string());
        for bucket in share.names(&folder)? {
            if number(&bucket, 10).is_none_or(|bucket| bucket < last / BUCKET) {
                continue;
            }
            let bucket = folder.join(bucket);
            let mut aside = HashMap::new();
            for name in share.names(&bucket)? {
                if !self.replaced && is_left(&name, |of| number(of, 20).is_some()) {
                    // This is not writing now. Whoever puts back what is missing here
                    // tries again.
                    let _ = share.remove(&bucket.join(&name));
                }
                let moved = stem(&name, ".bad");
                let found = number(moved.unwrap_or(&name), 20).filter(|number| *number > last);
                let Some(found) = found else {
                    continue;
                };
                if moved.is_some() {
                    let seen = aside.entry(found).or_insert(0);
                    *seen += 1;
                    if *seen > MOST_ASIDE {
                        continue;
                    }
                }
                let spot = Spot::Change(seat, found);
                let path = spot.path(self.roster.space);
                let there = match moved {
                    Some(_) => bucket.join(&name),
                    None => path.clone(),
                };
                let file = share.read(&there, spot.most())?;
                if file.is_some_and(|file| self.genuine(&spot, &file).is_some()) {
                    if moved.is_some() && !self.replaced {
                        // That it is there counts, also where it cannot get its name.
                        let _ = share.rename(&there, &path);
                    }
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Clears away what this seat did not finish. Nobody else has the file by now.
    fn tidy(&self, share: &mut impl Share, spot: &Spot) -> io::Result<()> {
        let path = spot.path(self.roster.space);
        let whole = path.file_name().unwrap_or_default().to_string_lossy();
        let folder = path.parent().unwrap_or(&path);
        for name in share.names(folder)? {
            if is_left(&name, |of| of == whole) {
                let _ = share.remove(&folder.join(&name));
            }
        }
        Ok(())
    }

    /// A file for this place that still has the name it was given to be out of the way,
    /// as the program ended before it got its own back. One other than `bytes` counts
    /// first.
    fn left_aside(
        &self,
        share: &mut impl Share,
        spot: &Spot,
        bytes: &[u8],
    ) -> io::Result<Option<(PathBuf, There)>> {
        if !matches!(spot, Spot::Member(_) | Spot::Change(..)) {
            return Ok(None);
        }
        let path = spot.path(self.roster.space);
        let whole = path.file_name().unwrap_or_default().to_string_lossy();
        let folder = path.parent().unwrap_or(&path);
        let names = share.names(folder)?.into_iter();
        let ours = self.genuine(spot, bytes);
        let mut same = None;
        let moved = names.filter(|name| stem(name, ".bad") == Some(&whole));
        for name in moved.take(MOST_ASIDE) {
            let aside = folder.join(name);
            let Some(file) = share.read(&aside, spot.most())? else {
                continue;
            };
            let hash = self.genuine(spot, &file);
            if file == bytes || hash.is_some() && hash == ours {
                same = Some((aside, There::It));
            } else if hash.is_some() {
                return Ok(Some((aside, There::Other)));
            }
        }
        Ok(same)
    }

    /// Sees to it that a file is where it belongs. What is in the way and is not from who
    /// writes there gets another name.
    fn put(
        &self,
        share: &mut impl Share,
        rng: &mut impl Rng,
        spot: &Spot,
        bytes: &[u8],
        found: &mut Found,
    ) -> io::Result<There> {
        let path = spot.path(self.roster.space);
        // Whoever puts something there again and again only keeps this from being done.
        for _ in 0..3 {
            if let Some(there) = share.read(&path, spot.most())? {
                let hash = self.genuine(spot, &there);
                if there == bytes || hash.is_some() && hash == self.genuine(spot, bytes) {
                    return Ok(There::It);
                }
                if hash.is_some() {
                    return Ok(There::Other);
                }
                let aside = beside(&path, "bad", rng)?;
                share.rename(&path, &aside)?;
                // It may have been put there whole since it was read.
                let moved = share.read(&aside, spot.most())?;
                if moved.is_some_and(|moved| self.genuine(spot, &moved).is_some()) {
                    // If something else has the name by now, this goes there anew.
                    match share.rename(&aside, &path) {
                        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                        _ => continue,
                    }
                }
                found.aside += 1;
            }
            if let Some((aside, there)) = self.left_aside(share, spot, bytes)? {
                match share.rename(&aside, &path) {
                    Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                    // Something else has the name by now, so this is looked at anew.
                    Err(_) if there == There::It => continue,
                    _ => return Ok(there),
                }
            }
            match place(share, &path, bytes, rng)? {
                Placed::Done => return Ok(There::It),
                Placed::Moved => found.aside += 1,
                Placed::Taken => {}
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    /// Whether a file that was there is no more. That of a seat with the highest number is
    /// missing if someone put back an older state of the folder.
    fn is_gone(&self, share: &mut impl Share, seat: Id, number: u64) -> io::Result<bool> {
        let path = Spot::Change(seat, number).path(self.roster.space);
        Ok(share.read(&path, 0)?.is_none())
    }

    /// Puts back what is missing.
    fn fill(
        &mut self,
        share: &mut impl Share,
        rng: &mut impl Rng,
        found: &mut Found,
    ) -> io::Result<()> {
        for (spot, bytes, hash, instead) in std::mem::take(&mut self.fill) {
            // What is damaged here must not become that of all.
            let good = self.genuine(&spot, &bytes) == Some(hash);
            let path = spot.path(self.roster.space);
            let member = matches!(spot, Spot::Member(_));
            // Anyone may see to it that an attachment is the right one.
            let instead = instead || matches!(spot, Spot::File(_));
            let filled = match good {
                false => Filled::Lost,
                true => match share.read(&path, spot.most())? {
                    Some(there) if self.genuine(&spot, &there) == Some(hash) => Filled::There,
                    // As in `members`: two lists, and nothing more goes there.
                    Some(there) if member && self.genuine(&spot, &there).is_some() => {
                        found.split = true;
                        break;
                    }
                    Some(_) if !instead => Filled::Other,
                    _ => match self.put(share, rng, &spot, &bytes, found)? {
                        There::It => Filled::Back,
                        There::Other if member => {
                            found.split = true;
                            break;
                        }
                        // Another one that its writer signed cannot be replaced.
                        There::Other => Filled::Other,
                    },
                },
            };
            found.filled.push(filled);
        }
        Ok(())
    }

    /// Looks whether what should be there is.
    fn look(&mut self, share: &mut impl Share, found: &mut Found) -> io::Result<()> {
        let mut load = 0;
        for (spot, hash) in std::mem::take(&mut self.look) {
            if load >= LOAD {
                break;
            }
            let file = share.read(&spot.path(self.roster.space), spot.most())?;
            let Some(file) = file else {
                found.looked.push(Is::Gone);
                continue;
            };
            load += file.len();
            let there = self.genuine(&spot, &file);
            found.looked.push(match there {
                Some(there) if there == hash => Is::There,
                _ => Is::Wrong,
            });
            match (spot, there.filter(|there| *there != hash)) {
                (Spot::Member(_), Some(_)) => found.split = true,
                // As if it were shown there already.
                (Spot::Change(seat, number), Some(there)) => {
                    let name = fork_name(number, &there);
                    found.forks.push((seat, number, name, file));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The next files of the others. By turns, as they refer to each other.
    fn changes(&self, share: &mut impl Share, found: &mut Found) -> io::Result<()> {
        let own = self.own.map(|(seat, _)| seat);
        let seats = self.roster.seats.iter().map(|seat| seat.id);
        let seats = seats.filter(|seat| Some(*seat) != own && !self.skip.contains(seat));
        let next = |seat: Id| (seat, self.next.get(&seat).copied().unwrap_or(1));
        let mut seats: Vec<_> = seats.map(next).collect();
        let mut load = 0;
        while !seats.is_empty() {
            let mut there = Vec::with_capacity(seats.len());
            for (seat, number) in seats {
                if load >= LOAD || found.files.len() >= FILES {
                    found.more = true;
                    return Ok(());
                }
                let spot = Spot::Change(seat, number);
                let Some(file) = share.read(&spot.path(self.roster.space), spot.most())? else {
                    let last = number.saturating_sub(1);
                    let known = self.next.get(&seat) == Some(&number) && last > 0;
                    found.gone |= known && self.is_gone(share, seat, last)?;
                    continue;
                };
                // What is no file of that seat must not take the room of those that are;
                // that there is something in its place is all that counts.
                let file = match self.genuine(&spot, &file) {
                    Some(_) => {
                        load += file.len();
                        there.push((seat, number.saturating_add(1)));
                        file
                    }
                    None => Vec::new(),
                };
                found.files.push((seat, number, file));
            }
            seats = there;
        }
        Ok(())
    }

    /// The attachments that are there, last of all as they are the longest. Who waits for
    /// one that is not there yet reads the notes meanwhile.
    fn attachments(&mut self, share: &mut impl Share, found: &mut Found) -> io::Result<()> {
        let mut load = 0;
        for attached in std::mem::take(&mut self.get) {
            if load >= LOAD {
                found.more = true;
                break;
            }
            let (id, spot) = (attached.id(), Spot::File(attached));
            found.asked = Some(id);
            let Some(file) = share.read(&spot.path(self.roster.space), spot.most())? else {
                found.absent.push(id);
                continue;
            };
            load += file.len();
            match self.genuine(&spot, &file) {
                Some(_) => found.attachments.push((id, file)),
                None => found.spoiled.push(id),
            }
        }
        Ok(())
    }

    fn forks(&self, share: &mut impl Share, found: &mut Found) -> io::Result<()> {
        let folder = root(self.roster.space).join("fork");
        for name in share.names(&folder)? {
            let mut seats = self.roster.seats.iter().map(|seat| seat.id);
            let Some(seat) = seats.find(|seat| seat.to_string() == name) else {
                continue;
            };
            for name in share.names(&folder.join(&name))? {
                let new = |_: &u64| !self.forks.contains(&(seat, name.clone()));
                let Some(number) = fork_number(&name).filter(new) else {
                    continue;
                };
                if found.forks.len() == FORKS {
                    found.more = true;
                    return Ok(());
                }
                let path = folder.join(seat.to_string()).join(&name);
                let Some(file) = share.read(&path, change::MAX_FILE)? else {
                    continue;
                };
                // The name has to be right, so that one file is there but once.
                let hash = self.roster.genuine(seat, number, &file);
                let right = hash.is_some_and(|hash| fork_name(number, &hash) == name);
                let file = if right { file } else { Vec::new() };
                found.forks.push((seat, number, name, file));
            }
        }
        Ok(())
    }
}

/// What became of placing a file.
enum Placed {
    /// It is there.
    Done,
    /// Something was where a folder should be. That has another name now.
    Moved,
    /// Someone else was faster.
    Taken,
}

/// Writes a file under another name and then gives it the right one.
fn place(
    share: &mut impl Share,
    path: &Path,
    bytes: &[u8],
    rng: &mut impl Rng,
) -> io::Result<Placed> {
    let new = beside(path, "tmp", rng)?;
    let done = share.write(&new, bytes);
    let Err(error) = done.and_then(|()| share.rename(&new, path)) else {
        return Ok(Placed::Done);
    };
    let _ = share.remove(&new);
    if let Some(wrong) = share.in_the_way(path)? {
        share.rename(&wrong, &beside(&wrong, "bad", rng)?)?;
        return Ok(Placed::Moved);
    }
    match error.kind() {
        io::ErrorKind::AlreadyExists => Ok(Placed::Taken),
        _ => Err(error),
    }
}

/// The same name with something after it that no other has.
fn beside(path: &Path, end: &str, rng: &mut impl Rng) -> io::Result<PathBuf> {
    let mut random = [0; 8];
    rng.fill(&mut random)
        .map_err(|_| io::Error::from(io::ErrorKind::Other))?;
    let random = u64::from_le_bytes(random);
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{random:016x}.{end}"));
    Ok(name.into())
}

/// Reads the list of a space from its first entry on, for who was invited: as far as it
/// is in order.
pub fn list(share: &mut impl Share, space: Id) -> io::Result<Vec<Vec<u8>>> {
    let mut entries: Vec<Vec<u8>> = Vec::new();
    let mut list: Option<Roster> = None;
    for number in 1.. {
        let spot = Spot::Member(number);
        let Some(file) = share.read(&spot.path(space), spot.most())? else {
            break;
        };
        let good = match &mut list {
            Some(list) => list.add(&file).is_ok(),
            None => match Roster::begin(space, &file) {
                Ok(first) => {
                    list = Some(first);
                    true
                }
                Err(_) => false,
            },
        };
        if !good {
            break;
        }
        entries.push(file);
    }
    Ok(entries)
}

/// What became of asking to be let in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// There is no such space in this folder.
    NoSpace,
    /// The owner has to let this computer in. Both sides compare these letters.
    Waits(String),
    /// Someone else has used the code.
    Taken,
    /// This computer has a seat. This is the list.
    In(Vec<Vec<u8>>),
}

/// Asks to be let in, or looks what became of it. It may be done again and again.
pub fn enter(
    share: &mut impl Share,
    invite: &Invite,
    keys: &SeatKeys,
    name: &str,
    rng: &mut impl Rng,
) -> io::Result<Answer> {
    let other = |_| io::Error::from(io::ErrorKind::Other);
    let list = list(share, invite.space)?;
    let mut entries = list.iter();
    let first = entries
        .next()
        .and_then(|first| Roster::begin(invite.space, first).ok());
    let Some(mut roster) = first else {
        return Ok(Answer::NoSpace);
    };
    for entry in entries {
        roster
            .add(entry)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    }
    let public = keys.public();
    if roster.seat(public.id()).is_some() {
        return Ok(Answer::In(list));
    }
    let used = |seat: &roster::Seat| seat.invite == Some(invite.id);
    if roster.seats.iter().any(used) {
        return Ok(Answer::Taken);
    }
    let path = Spot::Request(invite.id).path(invite.space);
    // Whoever takes the place again and again only keeps this from being done.
    for _ in 0..3 {
        if let Some(there) = share.read(&path, invite::MAX_FILE)? {
            match invite.read(&roster.owner, &there) {
                Ok(request) if request.keys == public => {
                    return Ok(Answer::Waits(invite.words(&roster.owner, &public)));
                }
                Ok(_) => return Ok(Answer::Taken),
                // Not from anyone who has the code.
                Err(_) => {
                    let aside = beside(&path, "bad", rng)?;
                    share.rename(&path, &aside)?;
                    // It may have been put there whole since it was read.
                    let moved = share.read(&aside, invite::MAX_FILE)?;
                    if moved.is_some_and(|moved| invite.read(&roster.owner, &moved).is_ok()) {
                        match share.rename(&aside, &path) {
                            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                            _ => continue,
                        }
                    }
                }
            }
        }
        let file = invite
            .request(&roster.owner, keys, name, rng)
            .map_err(other)?;
        // Once it is there, it is read as the others will.
        place(share, &path, &file, rng)?;
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// A folder of the system.
#[derive(Debug)]
pub struct RealShare {
    root: PathBuf,
    /// Gives a file another name, but fails if there is one of that name. The standard
    /// library has no such thing for every system.
    move_new: fn(&Path, &Path) -> io::Result<()>,
}

impl RealShare {
    /// The one with this path. `move_new` has to be as [`Share::rename`] says.
    pub fn new(root: PathBuf, move_new: fn(&Path, &Path) -> io::Result<()>) -> Self {
        RealShare { root, move_new }
    }

    /// The whole path, unless a link on the way leads somewhere else: whoever may write
    /// there could have files read and written outside.
    fn at(&self, path: &Path) -> io::Result<PathBuf> {
        let mut whole = self.root.clone();
        for part in path {
            whole.push(part);
            match std::fs::symlink_metadata(&whole) {
                Ok(there) if there.is_symlink() => {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                Ok(_) => {}
                Err(e) if is_absent(&e) => {
                    // Nothing is behind it either. The rest are plain names.
                    return Ok(self.root.join(path));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(whole)
    }
}

/// `None` for what is not there, also as a file is where its folder should be.
fn there<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(there) => Ok(Some(there)),
        Err(e) if is_absent(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

fn is_absent(error: &io::Error) -> bool {
    let kind = error.kind();
    matches!(kind, io::ErrorKind::NotFound | io::ErrorKind::NotADirectory)
}

impl RealShare {
    /// The names in a folder, if there are not more than `most`.
    pub(crate) fn names_up_to(&mut self, folder: &Path, most: usize) -> io::Result<Vec<String>> {
        // A folder that is not there and one that cannot be reached must not look alike.
        std::fs::symlink_metadata(&self.root)?;
        let folder = self.at(folder)?;
        // Whoever puts a file there must not keep all others from going on.
        let is_folder = there(std::fs::symlink_metadata(&folder))?.is_some_and(|it| it.is_dir());
        let Some(entries) = is_folder.then(|| std::fs::read_dir(&folder)) else {
            return Ok(Vec::new());
        };
        let Some(entries) = there(entries)? else {
            return Ok(Vec::new());
        };
        let mut names = Vec::new();
        for (at, entry) in entries.enumerate() {
            // Some of them alone would pass for all.
            if at >= most {
                return Err(io::ErrorKind::ArgumentListTooLong.into());
            }
            // Every name that means something can be read as text.
            names.extend(entry?.file_name().into_string());
        }
        names.sort_unstable();
        Ok(names)
    }
}

impl Share for RealShare {
    fn names(&mut self, folder: &Path) -> io::Result<Vec<String>> {
        self.names_up_to(folder, MOST_NAMES)
    }

    fn read(&mut self, file: &Path, most: usize) -> io::Result<Option<Vec<u8>>> {
        let file = self.at(file)?;
        let meta = there(std::fs::symlink_metadata(&file))?;
        if meta.is_some_and(|it| !it.is_file()) {
            // It cannot be read, but it is in the way as any wrong file is.
            return Ok(Some(Vec::new()));
        }
        let Some(file) = there(File::open(file))? else {
            std::fs::symlink_metadata(&self.root)?;
            return Ok(None);
        };
        let mut bytes = Vec::new();
        let most = u64::try_from(most).unwrap_or(u64::MAX).saturating_add(1);
        file.take(most).read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }

    fn write(&mut self, file: &Path, bytes: &[u8]) -> io::Result<()> {
        std::fs::symlink_metadata(&self.root)?;
        let path = self.at(file)?;
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let mut file = File::create_new(path)?;
        file.write_all(bytes)?;
        file.sync_all()
    }

    fn in_the_way(&mut self, file: &Path) -> io::Result<Option<PathBuf>> {
        let mut folder = PathBuf::new();
        for part in file.parent().into_iter().flatten() {
            folder.push(part);
            let there = there(std::fs::symlink_metadata(self.at(&folder)?))?;
            if there.is_some_and(|it| !it.is_dir()) {
                return Ok(Some(folder));
            }
        }
        Ok(None)
    }

    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        (self.move_new)(&self.at(from)?, &self.at(to)?)
    }

    fn remove(&mut self, file: &Path) -> io::Result<()> {
        std::fs::remove_file(self.at(file)?)
    }
}
