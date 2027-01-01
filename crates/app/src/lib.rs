//! The screen of a note: what a line shows ([`paragraph`]) and where it is ([`flow`]).
//! The notes behind it are found and saved by [`desk`], in the vault of [`place`]. The page
//! of the day is in [`day`], the pages of the team in [`board`], what a note is in [`kind`] and
//! what it belongs together with in [`relate`].
//! Notes are private or of the team; [`vaults`] holds both, [`team`] makes the latter, and
//! [`share`] exchanges it with the others. [`backup`] copies both every day, and takes notes
//! back from there.
//! None of these knows about Windows; the `win` module draws them.

pub mod backup;
pub mod board;
pub mod choice;
pub mod day;
pub mod decide;
pub mod desk;
pub mod draft;
pub mod export;
pub mod files;
pub mod flow;
pub mod import;
pub mod jot;
pub mod kind;
pub mod page;
pub mod paragraph;
pub mod past;
pub mod place;
pub mod relate;
#[cfg(any(feature = "trial", feature = "test-hooks"))]
pub mod sample;
pub mod share;
pub mod summary;
pub mod team;
pub mod text;
pub mod tidy;
pub mod vaults;
#[cfg(windows)]
pub mod win;
