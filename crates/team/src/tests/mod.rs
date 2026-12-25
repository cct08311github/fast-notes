//! The files are put together here by hand as well, as `docs/team-format.md` has them, so
//! that what a member with a right key could send is tried, too.

mod change;
mod exchange;
mod folder;
mod invite;
mod receive;
mod roster;

use fastnotes_core::id::Id;
use fastnotes_note::cbor::Out;
use fastnotes_vault::env::{CountingRng, SystemRng};
use zeroize::Zeroizing;

use crate::roster::{Admission, Role, Roster};
use crate::seat::{SeatKeys, Signing, SpaceKey};

const OWNER: Id = Id([7; 16]);
const OTHER: Id = Id([8; 16]);

/// A space with its owner and one who may write.
struct Space {
    owner: Signing,
    seats: Vec<SeatKeys>,
    key: SpaceKey,
    roster: Roster,
    files: Vec<Vec<u8>>,
}

fn space() -> Space {
    let mut rng = CountingRng::default();
    let owner = Signing::random(&mut rng).unwrap();
    let seats: Vec<_> = (0..2)
        .map(|_| SeatKeys::random(&mut rng).unwrap())
        .collect();
    let first = admission(&seats[0], Role::Owner, OWNER, "Ann");
    let key = Zeroizing::new([5; 32]);
    let (mut roster, key, files) = Roster::found(&owner, &first, key, None, &mut rng).unwrap();
    let mut files = files.to_vec();
    let second = Admission {
        invite: Some(Id([9; 16])),
        ..admission(&seats[1], Role::Editor, OTHER, "陳")
    };
    files.push(roster.admit(&owner, &key, &second, &mut rng).unwrap());
    roster.add(&files[2]).unwrap();
    Space {
        owner,
        seats,
        key,
        roster,
        files,
    }
}

fn admission<'a>(keys: &SeatKeys, role: Role, person: Id, name: &'a str) -> Admission<'a> {
    Admission {
        keys: keys.public(),
        role,
        person,
        name,
        invite: None,
    }
}

fn keys() -> SeatKeys {
    SeatKeys::random(&mut SystemRng).unwrap()
}

/// What `write` writes.
fn cbor(write: impl FnOnce(&mut Out)) -> Vec<u8> {
    let mut bytes = Vec::new();
    write(&mut Out(&mut bytes));
    bytes
}

/// Every bit of the file changed once, and every length but its own.
fn spoiled(file: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    let bits = (0..file.len()).map(|at| {
        let mut bad = file.to_vec();
        bad[at] ^= 1 << (at % 8);
        bad
    });
    let short = (0..file.len()).map(|len| file[..len].to_vec());
    let long = std::iter::once([file, &[0]].concat());
    bits.chain(short).chain(long)
}

/// The start of the hash of a file that must never look different.
fn mark(file: &[u8]) -> String {
    blake3::hash(file).to_hex()[..16].to_string()
}
