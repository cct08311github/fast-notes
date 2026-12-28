//! The files that the computers of a team exchange through a shared folder
//! (`docs/team-format.md`; section numbers in this crate refer to it).
//!
//! Most of it takes bytes and says what they prove. Only [`folder`] knows where a file
//! belongs, and reaches it through [`folder::Share`]; [`exchange`] keeps in the vault what
//! was taken in. Whoever may write to the folder can put any bytes there, and whoever has a seat
//! can sign any, so every length is looked at before it is used.

#![forbid(unsafe_code)]

mod bytes;
pub mod change;
pub mod exchange;
pub mod folder;
pub mod invite;
pub mod receive;
mod record;
pub mod repair;
pub mod roster;
pub mod seat;

use fastnotes_core::id::Id;
use fastnotes_note::Damaged;

/// The version of the files (§1).
pub const VERSION: u16 = 1;

/// The hash of a file, without its signature.
pub type Hash = [u8; 32];

/// Why something is not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// It is not what it should be.
    Damaged,
    /// It is signed as it should be, but by a later version of the program.
    Newer,
}

impl From<Damaged> for Refused {
    fn from(_: Damaged) -> Self {
        Refused::Damaged
    }
}

/// What a signature is for, so that none can stand for another (§1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Use {
    Member,
    Join,
    Change,
}

impl Use {
    fn label(self) -> &'static [u8] {
        match self {
            Use::Member => b"fastnotes/v1/member\0",
            Use::Join => b"fastnotes/v1/join\0",
            Use::Change => b"fastnotes/v1/change\0",
        }
    }
}

/// The first 16 bytes of the hash of these parts, whose lengths are fixed.
pub(crate) fn derived(domain: &[u8], parts: &[&[u8]]) -> Id {
    let mut id = Id([0; 16]);
    hashed(domain, parts).fill(&mut id.0);
    id
}

pub(crate) fn hashed(domain: &[u8], parts: &[&[u8]]) -> blake3::OutputReader {
    let mut hash = blake3::Hasher::new();
    hash.update(domain);
    for part in parts {
        hash.update(part);
    }
    hash.finalize_xof()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests;
