//! The screen of a note: what a line shows ([`paragraph`]) and where it is ([`flow`]).
//! Neither knows about Windows; the `win` module draws them.

pub mod flow;
pub mod paragraph;
pub mod sample;
pub mod text;
#[cfg(windows)]
pub mod win;
