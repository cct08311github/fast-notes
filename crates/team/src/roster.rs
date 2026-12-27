//! The list of members: a chain of entries, each signed by the owner (§3).

use std::collections::HashSet;

use fastnotes_core::id::Id;
use fastnotes_note::cbor::{In, Out};
use fastnotes_note::{Damaged, MAX_NAME};
use fastnotes_vault::env::Rng;
use fastnotes_vault::{Error, ErrorKind};
use zeroize::Zeroizing;

use crate::bytes::{exactly, Head};
use crate::change::Placed;
use crate::seat::{
    decrypt, encrypt, hash, signed, split, SeatKeys, SeatPublic, Signing, SpaceKey, NONCE, SEAL,
};
use crate::{Hash, Refused, Use, VERSION};

const MAGIC: [u8; 4] = *b"FNTM";
/// The longest file of one entry.
pub const MAX_FILE: usize = 64 * 1024;
/// The most seats of a space.
pub const MAX_SEATS: usize = 64;

/// What the holder of a seat may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Decides who is a member.
    Owner = 1,
    /// Changes notes.
    Editor,
    /// Only reads.
    Reader,
}

/// Where the content of a space is from, if it is from another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Origin {
    /// The other space.
    pub space: Id,
    /// It goes on under the same owner, and this is the count of that; else it is a new
    /// one, as the owner or their key is gone.
    pub rebuilt: Option<u64>,
}

/// The place of the last file of a seat that was seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    /// The seat.
    pub seat: Id,
    /// The number of the file.
    pub number: u64,
    /// Its hash.
    pub hash: Hash,
}

/// Up to where a space that was built from another has what is in that one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Done {
    /// The last files of the other space that are in it, by seat.
    pub taken: Vec<Seen>,
    /// The number of the last file it was copied into, by the seat of the owner.
    pub last: u64,
    /// The hash of that file.
    pub hash: Hash,
}

/// A computer that takes part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seat {
    /// Its id, which follows from its keys.
    pub id: Id,
    /// Its public keys.
    pub keys: SeatPublic,
    /// What it may do.
    pub role: Role,
    /// Whose it is.
    pub person: Id,
    /// The invitation it came by; that of the owner and those of a rebuilt space have none.
    pub invite: Option<Id>,
    /// The number of the entry.
    pub number: u32,
    name: Vec<u8>,
    sealed: Vec<u8>,
}

enum Entry {
    Found {
        owner: [u8; 32],
        random: [u8; 32],
        manager: Id,
        check: [u8; 32],
        origin: Option<Origin>,
    },
    Seat(Seat),
    Done(Done),
}

/// Someone to be let in.
#[derive(Clone)]
pub struct Admission<'a> {
    /// The keys of the computer.
    pub keys: SeatPublic,
    /// What it may do.
    pub role: Role,
    /// Whose it is.
    pub person: Id,
    /// The name of that person.
    pub name: &'a str,
    /// The invitation, if there was one.
    pub invite: Option<Id>,
}

/// Without what is in it.
impl std::fmt::Debug for Admission<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Admission({})", self.person)
    }
}

/// The members of a space, as far as the entries were checked.
#[derive(Clone, Debug)]
pub struct Roster {
    /// The id of the space.
    pub space: Id,
    /// The key that signs the entries.
    pub owner: [u8; 32],
    /// The person who owns the space.
    pub manager: Id,
    /// Where its content is from.
    pub origin: Option<Origin>,
    /// The seats, in the order they came.
    pub seats: Vec<Seat>,
    /// What tells that a copy of another space is whole.
    pub done: Option<Done>,
    check: [u8; 32],
    hashes: Vec<Hash>,
}

impl Roster {
    /// Begins a space with the seat of its owner. Gives the first two files, too.
    pub fn found(
        owner: &Signing,
        first: &Admission,
        key: Zeroizing<[u8; 32]>,
        origin: Option<Origin>,
        rng: &mut impl Rng,
    ) -> Result<(Self, SpaceKey, [Vec<u8>; 2]), Error> {
        let mut random = [0; 32];
        rng.fill(&mut random)?;
        let entry = Entry::Found {
            owner: owner.public(),
            random,
            manager: first.person,
            check: *SpaceKey::check(&key).map_err(wrong)?,
            origin,
        };
        let file = entry.file(Id([0; 16]), 1, &[0; 32], owner);
        let space = id_of(&hash(&file).map_err(wrong)?);
        let mut roster = Roster::begin(space, &file).map_err(refused)?;
        let key = SpaceKey::new(space, key);
        let second = roster.admit(owner, &key, first, rng)?;
        roster.add(&second).map_err(refused)?;
        Ok((roster, key, [file, second]))
    }

    /// Reads the first entry, which has to be that of this space.
    pub fn begin(space: Id, file: &[u8]) -> Result<Self, Refused> {
        // Without the entry nobody knows the key, so it brings its own. That it is the
        // right one follows from the id of the space.
        if file.len() > MAX_FILE || id_of(&hash(file)?) != space {
            return Err(Refused::Damaged);
        }
        let (bytes, signature) = split(file)?;
        let body = placed(bytes, Id([0; 16]), 1, &[0; 32])?;
        let Entry::Found {
            owner,
            manager,
            check,
            origin,
            ..
        } = Entry::read(body, space, 1)?
        else {
            return Err(Refused::Damaged);
        };
        if !signed(&owner, Use::Member, bytes, signature) {
            return Err(Refused::Damaged);
        }
        Ok(Roster {
            space,
            owner,
            manager,
            origin,
            seats: Vec::new(),
            done: None,
            check,
            hashes: vec![hash(file)?],
        })
    }

    /// Reads the next entry. If it is refused, nothing has changed.
    pub fn add(&mut self, file: &[u8]) -> Result<(), Refused> {
        if file.len() > MAX_FILE {
            return Err(Refused::Damaged);
        }
        let number = self.next()?;
        let (bytes, signature) = split(file)?;
        if !signed(&self.owner, Use::Member, bytes, signature) {
            return Err(Refused::Damaged);
        }
        let body = placed(bytes, self.space, number, self.last())?;
        match Entry::read(body, self.space, number)? {
            Entry::Seat(seat) if self.fits(&seat) => self.seats.push(seat),
            Entry::Done(done) if self.may_be_done(&done) => self.done = Some(done),
            _ => return Err(Refused::Damaged),
        }
        self.hashes.push(hash(file)?);
        Ok(())
    }

    fn fits(&self, seat: &Seat) -> bool {
        let others = &self.seats;
        let is_manager = seat.person == self.manager;
        // The first is the one of the owner, who came by no invitation.
        let first = others.is_empty();
        others.len() < MAX_SEATS
            && (!first || (is_manager && seat.invite.is_none()))
            && is_manager == (seat.role == Role::Owner)
            && others.iter().all(|other| {
                let same = seat.invite.is_some() && other.invite == seat.invite;
                let person = other.person == seat.person;
                other.id != seat.id && !same && (!person || other.role == seat.role)
            })
    }

    /// Whether this space takes the place of that one, by the same owner.
    pub fn goes_on_from(&self, other: &Roster) -> bool {
        let count = |roster: &Roster| roster.origin.and_then(|origin| origin.rebuilt);
        self.origin
            .is_some_and(|origin| origin.space == other.space)
            && self.owner == other.owner
            && count(self) > count(other)
    }

    fn may_be_done(&self, done: &Done) -> bool {
        self.origin.is_some() && self.done.is_none() && !self.seats.is_empty() && done.last > 0
    }

    /// The hash of the last entry.
    pub fn last(&self) -> &Hash {
        self.hashes.last().unwrap_or(&[0; 32])
    }

    /// How many entries there are.
    pub fn len(&self) -> u32 {
        u32::try_from(self.hashes.len()).unwrap_or(u32::MAX)
    }

    /// Never, as there is always the first.
    pub fn is_empty(&self) -> bool {
        self.hashes.is_empty()
    }

    fn next(&self) -> Result<u32, Damaged> {
        self.len().checked_add(1).ok_or(Damaged)
    }

    /// The hash of the entry with this number.
    pub fn hash(&self, number: u32) -> Option<&Hash> {
        self.hashes
            .get(usize::try_from(number).ok()?.checked_sub(1)?)
    }

    /// Whether this file proves that the owner signed two different entries with this
    /// number, one of which is here. Then nobody can tell which is right.
    pub fn is_split_by(&self, number: u32, file: &[u8]) -> bool {
        let both = self.hash(number).zip(self.signed_as(number, file));
        both.is_some_and(|(ours, theirs)| *ours != theirs)
    }

    /// The hash of a file, if the owner signed it as the entry with this number. There
    /// is but one first, as the space is named after it.
    pub fn signed_as(&self, number: u32, file: &[u8]) -> Option<Hash> {
        if file.len() > MAX_FILE {
            return None;
        }
        let (bytes, signature) = split(file).ok()?;
        let mut head = Head(bytes);
        let space = if number == 1 { Id([0; 16]) } else { self.space };
        let place = head.array().ok()? == MAGIC
            && head.u16().ok()? > 0
            && head.id().ok()? == space
            && head.u32().ok()? == number;
        let good = place && signed(&self.owner, Use::Member, bytes, signature);
        let hash = good.then(|| hash(file).ok())??;
        (number > 1 || id_of(&hash) == self.space).then_some(hash)
    }

    /// The seat of this id.
    pub fn seat(&self, id: Id) -> Option<&Seat> {
        self.seats.iter().find(|seat| seat.id == id)
    }

    /// The hash of a file, if it is that of this seat with this number.
    pub fn genuine(&self, seat: Id, number: u64, file: &[u8]) -> Option<Hash> {
        let member = self.seat(seat)?;
        let file = Placed::at(self.space, seat, number, file).ok()?;
        Some(file.signed(&member.keys.signing).ok()?.hash())
    }

    /// The seat that was there first, which alone makes the copy of another space.
    pub fn builder(&self) -> Option<&Seat> {
        self.seats.first()
    }

    /// The key of the space, if there is a seat with these keys and it was given the
    /// right one.
    pub fn key_for(&self, keys: &SeatKeys) -> Result<SpaceKey, Damaged> {
        let seat = self.seat(keys.public().id()).ok_or(Damaged)?;
        let key = SpaceKey::unseal(&seat.sealed, &keys.opening)?;
        let same = key.space == self.space && *SpaceKey::check(&key.stored())? == self.check;
        same.then_some(key).ok_or(Damaged)
    }

    /// The name that the owner gave to who has this seat.
    pub fn name(&self, seat: &Seat, key: &SpaceKey) -> Result<Zeroizing<String>, Damaged> {
        let (nonce, sealed) = seat.name.split_first_chunk().ok_or(Damaged)?;
        let sub = key.sub_key(NAME_KEY, &[&seat.id.0])?;
        let name = decrypt(&sub, nonce, &name_place(self.space, seat.number), sealed)?;
        let name = std::str::from_utf8(&name).map_err(|_| Damaged)?;
        let good = (1..=MAX_NAME).contains(&name.len());
        good.then(|| Zeroizing::new(name.into())).ok_or(Damaged)
    }

    /// The file that lets someone in. It is [`Roster::add`]ed once it is in the folder.
    pub fn admit(
        &self,
        owner: &Signing,
        key: &SpaceKey,
        who: &Admission,
        rng: &mut impl Rng,
    ) -> Result<Vec<u8>, Error> {
        let number = self.next().map_err(wrong)?;
        let id = who.keys.id();
        let good = who.keys.sound() && (1..=MAX_NAME).contains(&who.name.len());
        if !good || key.space != self.space {
            return Err(ErrorKind::Damaged.into());
        }
        let mut nonce = [0; NONCE];
        rng.fill(&mut nonce)?;
        let mut name = who.name.as_bytes().to_vec();
        let sub = key.sub_key(NAME_KEY, &[&id.0]).map_err(wrong)?;
        encrypt(&sub, &nonce, &name_place(self.space, number), &mut name).map_err(wrong)?;
        let entry = Entry::Seat(Seat {
            id,
            keys: who.keys,
            role: who.role,
            person: who.person,
            invite: who.invite,
            number,
            name: [&nonce[..], &name].concat(),
            sealed: key.seal(&who.keys, rng)?,
        });
        self.signed(entry, owner)
    }

    /// The file that says that the copy of another space is whole.
    pub fn finish(&self, owner: &Signing, done: Done) -> Result<Vec<u8>, Error> {
        self.signed(Entry::Done(done), owner)
    }

    /// The next file, if everyone will take it.
    fn signed(&self, entry: Entry, owner: &Signing) -> Result<Vec<u8>, Error> {
        let number = self.next().map_err(wrong)?;
        let file = entry.file(self.space, number, self.last(), owner);
        self.clone().add(&file).map_err(refused)?;
        Ok(file)
    }
}

const NAME_KEY: &[u8] = b"fastnotes/v1/member-name/";

fn name_place(space: Id, number: u32) -> Vec<u8> {
    [&space.0[..], &number.to_le_bytes()].concat()
}

fn id_of(hash: &Hash) -> Id {
    Id(*hash.first_chunk().unwrap_or(&[0; 16]))
}

fn wrong(_: Damaged) -> Error {
    ErrorKind::Damaged.into()
}

fn refused(_: Refused) -> Error {
    ErrorKind::Damaged.into()
}

/// The content of an entry with this place in the chain.
fn placed<'a>(bytes: &'a [u8], space: Id, number: u32, before: &Hash) -> Result<&'a [u8], Refused> {
    let mut head = Head(bytes);
    if head.array()? != MAGIC {
        return Err(Refused::Damaged);
    }
    let version = head.u16()?;
    let place = (head.id()?, head.u32()?, head.array::<32>()?);
    if place != (space, number, *before) {
        return Err(Refused::Damaged);
    }
    match version {
        VERSION => {}
        // Whether it is signed is known already, but for the first.
        2.. => return Err(Refused::Newer),
        0 => return Err(Refused::Damaged),
    }
    let len = head.u32()?;
    let whole = usize::try_from(len).is_ok_and(|len| len == head.0.len());
    whole.then_some(head.0).ok_or(Refused::Damaged)
}

fn seen(input: &mut In) -> Result<Seen, Damaged> {
    if input.array(3)? != 3 {
        return Err(Damaged);
    }
    Ok(Seen {
        seat: Id(exactly(input.bytes()?)?),
        number: input.uint()?,
        hash: exactly(input.bytes()?)?,
    })
}

impl Entry {
    fn read(body: &[u8], space: Id, number: u32) -> Result<Self, Refused> {
        let mut input = In(body);
        let pairs = input.map(8)?;
        let entry = match input.key(0)?.uint()? {
            1 => Entry::Found {
                owner: exactly(input.key(1)?.bytes()?)?,
                random: exactly(input.key(2)?.bytes()?)?,
                manager: Id(exactly(input.key(3)?.bytes()?)?),
                check: exactly(input.key(4)?.bytes()?)?,
                origin: match pairs {
                    6 => Some(origin(input.key(5)?)?),
                    _ => None,
                },
            },
            2 => {
                let keys = SeatPublic {
                    signing: exactly(input.key(1)?.bytes()?)?,
                    sealing: exactly(input.key(2)?.bytes()?)?,
                };
                Entry::Seat(Seat {
                    id: keys.id(),
                    keys,
                    role: match input.key(3)?.uint()? {
                        1 => Role::Owner,
                        2 => Role::Editor,
                        3 => Role::Reader,
                        _ => return Err(Refused::Damaged),
                    },
                    person: Id(exactly(input.key(4)?.bytes()?)?),
                    name: input.key(5)?.bytes()?.to_vec(),
                    sealed: input.key(6)?.bytes()?.to_vec(),
                    invite: match pairs {
                        8 => Some(Id(exactly(input.key(7)?.bytes()?)?)),
                        _ => None,
                    },
                    number,
                })
            }
            3 => {
                let input = input.key(1)?;
                let count = input.array(MAX_SEATS)?;
                let taken = (0..count).map(|_| seen(input));
                Entry::Done(Done {
                    taken: taken.collect::<Result<_, _>>()?,
                    last: input.key(2)?.uint()?,
                    hash: exactly(input.key(3)?.bytes()?)?,
                })
            }
            // The owner signed it, so it is something that is not known yet.
            _ => return Err(Refused::Newer),
        };
        // There is one way to write it, with nothing after it.
        let same = entry.body() == body;
        (same && entry.good(space))
            .then_some(entry)
            .ok_or(Refused::Damaged)
    }

    fn good(&self, space: Id) -> bool {
        match self {
            Entry::Found { origin, .. } => origin.is_none_or(|from| from.space != space),
            Entry::Seat(seat) => {
                let name = NONCE + 16;
                (name + 1..=name + MAX_NAME).contains(&seat.name.len())
                    && seat.sealed.len() == SEAL + 48
                    && seat.id.0 != [0; 16]
            }
            Entry::Done(done) => {
                let apart: HashSet<Id> = done.taken.iter().map(|seen| seen.seat).collect();
                let ordered = done.taken.is_sorted_by_key(|seen| seen.seat.0);
                ordered
                    && apart.len() == done.taken.len()
                    && done.taken.iter().all(|s| s.number > 0)
            }
        }
    }

    fn body(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut out = Out(&mut bytes);
        match self {
            Entry::Found {
                owner,
                random,
                manager,
                check,
                origin,
            } => {
                out.map(5 + usize::from(origin.is_some()));
                out.uint(0);
                out.uint(1);
                for (key, bytes) in (1..).zip([&owner[..], random, &manager.0, check]) {
                    out.uint(key);
                    out.bytes(bytes);
                }
                if let Some(origin) = origin {
                    out.uint(5);
                    out.array(3);
                    out.uint(if origin.rebuilt.is_some() { 1 } else { 2 });
                    out.bytes(&origin.space.0);
                    out.uint(origin.rebuilt.unwrap_or(0));
                }
            }
            Entry::Seat(seat) => {
                out.map(7 + usize::from(seat.invite.is_some()));
                out.uint(0);
                out.uint(2);
                out.uint(1);
                out.bytes(&seat.keys.signing);
                out.uint(2);
                out.bytes(&seat.keys.sealing);
                out.uint(3);
                out.uint(seat.role as u64);
                out.uint(4);
                out.bytes(&seat.person.0);
                out.uint(5);
                out.bytes(&seat.name);
                out.uint(6);
                out.bytes(&seat.sealed);
                if let Some(invite) = seat.invite {
                    out.uint(7);
                    out.bytes(&invite.0);
                }
            }
            Entry::Done(done) => {
                out.map(4);
                out.uint(0);
                out.uint(3);
                out.uint(1);
                out.array(done.taken.len());
                for seen in &done.taken {
                    out.array(3);
                    out.bytes(&seen.seat.0);
                    out.uint(seen.number);
                    out.bytes(&seen.hash);
                }
                out.uint(2);
                out.uint(done.last);
                out.uint(3);
                out.bytes(&done.hash);
            }
        }
        bytes
    }

    fn file(&self, space: Id, number: u32, before: &Hash, owner: &Signing) -> Vec<u8> {
        let body = self.body();
        let mut file = MAGIC.to_vec();
        file.extend(VERSION.to_le_bytes());
        file.extend(space.0);
        file.extend(number.to_le_bytes());
        file.extend(before);
        // A body is far shorter than that.
        file.extend((body.len() as u32).to_le_bytes());
        file.extend(body);
        let signature = owner.sign(Use::Member, &file);
        file.extend(signature);
        file
    }
}

fn origin(input: &mut In) -> Result<Origin, Damaged> {
    if input.array(3)? != 3 {
        return Err(Damaged);
    }
    let kind = input.uint()?;
    let space = Id(exactly(input.bytes()?)?);
    let rebuilt = match (kind, input.uint()?) {
        (1, count @ 1..) => Some(count),
        (2, 0) => None,
        _ => return Err(Damaged),
    };
    Ok(Origin { space, rebuilt })
}
