//! What the vault of a space keeps about the exchange (§7).

use fastnotes_core::id::Id;
use fastnotes_note::cbor::{In, Out};
use fastnotes_note::{Damaged, VersionId, MAX_PARENTS};
use zeroize::Zeroizing;

use crate::bytes::{exactly, Head};
use crate::change::{Attached, MAX_PARTS};
use crate::receive::{Kept, Made, Stop};
use crate::roster::{self, Seen, MAX_SEATS};
use crate::{derived, Hash};

const STATE: u64 = 19;
const CHANGE: u64 = 20;
const MEMBER: u64 = 21;
const FILE: u64 = 22;

/// Where the exchange stands, besides what was taken in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct State {
    /// The last file of this seat that is known to be in the folder.
    pub uploaded: u64,
    /// The seats that nothing more is taken from, by id.
    pub stops: Vec<(Id, Stop)>,
    /// There are two lists that the owner signed.
    pub halted: bool,
    /// This vault is a copy of one that went on.
    pub retired: bool,
    /// How far this seat is with the copy of another space that it makes.
    pub stage: Option<Stage>,
    /// Whether all that was in the vault before this one is here.
    pub moved: Option<Moved>,
    /// Another computer with the key of the list has written in it since.
    pub passed: bool,
    /// The highest count of a finished space that took the place of this one, as far as
    /// one was ever seen. 0 for none.
    pub replaced: u64,
    /// The id of the space that was seen with that count, if there was but one.
    pub replaced_by: Option<Id>,
}

/// What is still to be done before others may go on in the copy of another space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    /// The attachments come from the vault of the other space.
    Gather = 1,
    /// All of it goes to the folder and is looked at there.
    Check,
}

/// What became of what was in the vault whose place this one takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Moved {
    /// It is all here. What others may lack of its attachments goes to the folder.
    Here = 1,
    /// That is done, too.
    Shared,
}

/// Where in the vault the bytes of a file are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Original {
    /// The attachment.
    pub id: Id,
    /// How long it is.
    pub len: u64,
    /// When it was taken in, in UTC milliseconds.
    pub time_ms: u64,
}

/// An attachment of the space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Attachment {
    pub attached: Attached,
    /// Its file is in this vault.
    pub here: bool,
    /// None of the files with changes names it yet.
    pub new: bool,
}

/// A record about the exchange.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    State(State),
    Change(Kept, Original),
    /// An entry of the list of members, as it was signed.
    Member(u32, Vec<u8>),
    File(Attachment),
}

impl Entry {
    /// The id of its record.
    pub fn record(&self) -> Id {
        match self {
            Entry::State(_) => derived(b"fastnotes/v1/team-state", &[]),
            Entry::Change(kept, _) => derived(
                b"fastnotes/v1/team-change",
                &[&kept.seat.0, &kept.number.to_le_bytes()],
            ),
            Entry::Member(number, _) => {
                derived(b"fastnotes/v1/team-member", &[&number.to_le_bytes()])
            }
            Entry::File(file) => derived(b"fastnotes/v1/team-file", &[&file.attached.id().0]),
        }
    }

    pub fn write(&self) -> Zeroizing<Vec<u8>> {
        // All at once for an attachment, whose key is in it, so that growing leaves
        // nothing behind.
        let mut bytes = Zeroizing::new(Vec::with_capacity(160));
        let mut out = Out(&mut bytes);
        match self {
            Entry::State(state) => {
                let there = [
                    state.uploaded > 0,
                    !state.stops.is_empty(),
                    state.halted,
                    state.retired,
                    state.stage.is_some(),
                    state.moved.is_some(),
                    state.passed,
                    state.replaced > 0,
                    state.replaced_by.is_some(),
                ];
                out.map(1 + there.into_iter().filter(|there| *there).count());
                out.uint(0);
                out.uint(STATE);
                if state.uploaded > 0 {
                    out.uint(1);
                    out.uint(state.uploaded);
                }
                if !state.stops.is_empty() {
                    out.uint(2);
                    out.array(state.stops.len());
                    for (seat, stop) in &state.stops {
                        out.array(2);
                        out.bytes(&seat.0);
                        out.uint(*stop as u64);
                    }
                }
                for (key, there) in [(3, state.halted), (4, state.retired)] {
                    if there {
                        out.uint(key);
                        out.uint(1);
                    }
                }
                if let Some(stage) = state.stage {
                    out.uint(5);
                    out.uint(stage as u64);
                }
                if let Some(moved) = state.moved {
                    out.uint(6);
                    out.uint(moved as u64);
                }
                if state.passed {
                    out.uint(7);
                    out.uint(1);
                }
                if state.replaced > 0 {
                    out.uint(8);
                    out.uint(state.replaced);
                }
                if let Some(space) = &state.replaced_by {
                    out.uint(9);
                    out.bytes(&space.0);
                }
            }
            Entry::Change(kept, original) => {
                out.map(if kept.seen.is_empty() { 9 } else { 10 });
                out.uint(0);
                out.uint(CHANGE);
                out.uint(1);
                out.bytes(&kept.seat.0);
                out.uint(2);
                out.uint(kept.number);
                out.uint(3);
                out.bytes(&kept.hash);
                out.uint(4);
                out.uint(original.len);
                out.uint(5);
                out.bytes(&versions_bytes(&kept.versions));
                out.uint(6);
                out.uint(u64::from(kept.roster));
                if !kept.seen.is_empty() {
                    out.uint(7);
                    out.bytes(&seen_bytes(&kept.seen));
                }
                out.uint(8);
                out.bytes(&original.id.0);
                out.uint(9);
                out.uint(original.time_ms);
            }
            Entry::Member(number, file) => {
                out.map(3);
                out.uint(0);
                out.uint(MEMBER);
                out.uint(1);
                out.uint(u64::from(*number));
                out.uint(2);
                out.bytes(file);
            }
            Entry::File(file) => {
                out.map(5 + usize::from(file.here) + usize::from(file.new));
                out.uint(0);
                out.uint(FILE);
                out.uint(1);
                out.bytes(&file.attached.id().0);
                out.uint(2);
                out.uint(file.attached.len);
                out.uint(3);
                out.bytes(&*file.attached.key);
                out.uint(4);
                out.bytes(&file.attached.content);
                for (key, there) in [(5, file.here), (6, file.new)] {
                    if there {
                        out.uint(key);
                        out.uint(1);
                    }
                }
            }
        }
        bytes
    }

    /// Reads the record of this id. `None` for a kind that belongs to something else.
    pub fn read(record: Id, bytes: &[u8]) -> Result<Option<Self>, Damaged> {
        let mut input = In(bytes);
        let pairs = input.map(10)?;
        let entry = match input.key(0)?.uint()? {
            STATE => Entry::State(state(&mut input, pairs)?),
            CHANGE => change(&mut input, pairs)?,
            MEMBER => {
                let number = narrow(input.key(1)?.uint()?)?;
                let file = input.key(2)?.bytes()?;
                if file.len() > roster::MAX_FILE {
                    return Err(Damaged);
                }
                Entry::Member(number, file.to_vec())
            }
            FILE => {
                input.key(1)?.bytes()?;
                let len = input.key(2)?.uint()?;
                let key = Zeroizing::new(exactly(input.key(3)?.bytes()?)?);
                let content = exactly(input.key(4)?.bytes()?)?;
                let mut file = Attachment {
                    attached: Attached { len, key, content },
                    here: false,
                    new: false,
                };
                // The id, the order and the rest are checked when it is written again.
                for _ in 5..pairs {
                    match (input.uint()?, input.uint()?) {
                        (5, 1) => file.here = true,
                        (6, 1) => file.new = true,
                        _ => return Err(Damaged),
                    }
                }
                Entry::File(file)
            }
            _ => return Ok(None),
        };
        let same = entry.record() == record && *entry.write() == bytes;
        same.then_some(Some(entry)).ok_or(Damaged)
    }
}

fn narrow<T: TryFrom<u64>>(number: u64) -> Result<T, Damaged> {
    number.try_into().map_err(|_| Damaged)
}

/// Which keys there are, and their order, is checked when all is written again.
fn state(input: &mut In, pairs: usize) -> Result<State, Damaged> {
    let mut state = State::default();
    for _ in 1..pairs {
        match input.uint()? {
            1 => state.uploaded = input.uint()?,
            2 => {
                for _ in 0..input.array(MAX_SEATS)? {
                    if input.array(2)? != 2 {
                        return Err(Damaged);
                    }
                    let seat = Id(exactly(input.bytes()?)?);
                    let stop = Stop::from_number(input.uint()?).ok_or(Damaged)?;
                    state.stops.push((seat, stop));
                }
            }
            3 => state.halted = input.uint()? == 1,
            4 => state.retired = input.uint()? == 1,
            5 => {
                state.stage = match input.uint()? {
                    1 => Some(Stage::Gather),
                    2 => Some(Stage::Check),
                    _ => return Err(Damaged),
                }
            }
            6 => {
                state.moved = match input.uint()? {
                    1 => Some(Moved::Here),
                    2 => Some(Moved::Shared),
                    _ => return Err(Damaged),
                }
            }
            7 => state.passed = input.uint()? == 1,
            8 => state.replaced = input.uint()?,
            9 => state.replaced_by = Some(Id(exactly(input.bytes()?)?)),
            _ => return Err(Damaged),
        }
    }
    let ordered = state.stops.is_sorted_by(|a, b| a.0 < b.0);
    ordered.then_some(state).ok_or(Damaged)
}

fn change(input: &mut In, pairs: usize) -> Result<Entry, Damaged> {
    let seat = Id(exactly(input.key(1)?.bytes()?)?);
    let number = input.key(2)?.uint()?;
    let hash = exactly(input.key(3)?.bytes()?)?;
    let len = input.key(4)?.uint()?;
    let versions = versions(input.key(5)?.bytes()?)?;
    let roster = narrow(input.key(6)?.uint()?)?;
    let seen = match pairs {
        10 => seen(input.key(7)?.bytes()?)?,
        _ => Vec::new(),
    };
    let id = Id(exactly(input.key(8)?.bytes()?)?);
    let time_ms = input.key(9)?.uint()?;
    let kept = Kept {
        seat,
        number,
        hash,
        roster,
        seen,
        versions,
    };
    Ok(Entry::Change(kept, Original { id, len, time_ms }))
}

fn versions_bytes(versions: &[Made]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(versions.len() * 46);
    for made in versions {
        bytes.extend(made.object.0);
        bytes.push(u8::from(made.person));
        // There are at most 64.
        bytes.push(u8::try_from(made.parents.len()).unwrap_or(u8::MAX));
        for parent in &made.parents {
            bytes.extend(parent.bytes());
        }
    }
    bytes
}

fn versions(bytes: &[u8]) -> Result<Vec<Made>, Damaged> {
    let mut rest = Head(bytes);
    let mut versions = Vec::new();
    while !rest.0.is_empty() {
        let object = rest.id()?;
        let [person, parents] = rest.array()?;
        if usize::from(parents) > MAX_PARENTS || versions.len() == MAX_PARTS {
            return Err(Damaged);
        }
        let parents = (0..parents).map(|_| VersionId::read(&rest.array::<{ VersionId::LEN }>()?));
        versions.push(Made {
            object,
            parents: parents.collect::<Result<_, _>>()?,
            person: person == 1,
        });
    }
    Ok(versions)
}

fn seen_bytes(seen: &[Seen]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(seen.len() * 56);
    for seen in seen {
        bytes.extend(seen.seat.0);
        bytes.extend(seen.number.to_le_bytes());
        bytes.extend(seen.hash);
    }
    bytes
}

fn seen(bytes: &[u8]) -> Result<Vec<Seen>, Damaged> {
    let mut rest = Head(bytes);
    let mut seen = Vec::new();
    while !rest.0.is_empty() {
        let seat = rest.id()?;
        let number = rest.u64()?;
        let hash: Hash = rest.array()?;
        if seen.len() == MAX_SEATS {
            return Err(Damaged);
        }
        seen.push(Seen { seat, number, hash });
    }
    Ok(seen)
}
