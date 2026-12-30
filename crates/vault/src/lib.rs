//! The encrypted store of FastNotes. The formats are fixed in `docs/format.md`;
//! section numbers in this crate refer to it.
//!
//! Every file is reached through [`disk::Disk`], and randomness, time and the
//! size of physical memory are handed in by the caller, so that tests can
//! replay and break anything.
//!
//! Keys and plaintext are cleared when dropped. That is best effort: the
//! hashing and normalising libraries keep copies of their own on the stack and
//! heap which this crate cannot reach.

#![forbid(unsafe_code)]

#[cfg(all(feature = "test-hooks", not(debug_assertions)))]
compile_error!("test-hooks hands out keys and must not be in a release build");

pub mod attachment;
pub mod backup;
pub mod checkpoint;
pub mod compact;
pub mod disk;
pub mod env;
mod error;
pub mod header;
pub mod inbox;
pub mod keys;
pub mod mark;
pub mod open;
pub mod quick;
pub mod real_disk;
pub mod recovery;
pub mod seal;
pub mod segment;
pub mod writer;

pub use error::{Error, ErrorKind, Result};

/// The sixteen bytes that name a vault, a segment or an object.
pub type Id = [u8; 16];

/// The base format (§10). New rescue headers and their backup lists use v2.
pub const FORMAT_VERSION: u16 = 1;
