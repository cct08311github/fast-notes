//! The screen of a note: what a line shows ([`paragraph`]) and where it is ([`flow`]).
//! The notes behind it are found and saved by [`desk`], with the page of the day in [`day`], in the vault of [`place`].
//! None of these knows about Windows; the `win` module draws them.

pub mod day;
pub mod desk;
pub mod flow;
pub mod kind;
pub mod paragraph;
pub mod place;
pub mod sample;
pub mod text;
#[cfg(windows)]
pub mod win;
