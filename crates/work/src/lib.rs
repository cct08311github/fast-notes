//! Work management over notes, described in `docs/work.md`: a task is a line of
//! a note, and everything else about it is derived from that line and its logs.
//!
//! Every query is a pure function; the day called today is passed in.
//!
//! A team snapshot and a personal one are different types, so that nothing
//! private can reach a function made for the team:
//!
//! ```
//! use fastnotes_core::id::Id;
//! use fastnotes_work::TeamSnapshot;
//!
//! fn team_report(_: &TeamSnapshot) {}
//! team_report(&TeamSnapshot::new(Id([0; 16])));
//! ```
//!
//! ```compile_fail,E0308
//! use fastnotes_core::id::Id;
//! use fastnotes_work::{PersonalSnapshot, TeamSnapshot};
//!
//! fn team_report(_: &TeamSnapshot) {}
//! team_report(&PersonalSnapshot::new(Id([0; 16])));
//! ```

#![forbid(unsafe_code)]

pub mod action;
mod derive;
pub mod input;
mod note;
pub mod permit;
pub mod query;
pub mod repeat;
pub mod report;
mod snapshot;

pub use derive::{last_day, LogState, TaskState, Waiting};
pub use note::{
    Block, Entry, Heading, Light, Log, Mark, Milestone, NoteKind, NoteWork, Source, Target, Task,
};
pub use snapshot::{PersonalSnapshot, Signed, TeamSnapshot};
