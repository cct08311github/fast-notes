//! Shared helpers: ids, dates and one task note seen by a team or its owner.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;

use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Anchor, Document};
use fastnotes_work::{NoteKind, NoteWork, PersonalSnapshot, Signed, TaskState, TeamSnapshot};

pub const NOTE: Id = Id([1; 16]);
pub const BOSS: Id = Id([9; 16]);
pub const ANN: Id = Id([2; 16]);
pub const BOB: Id = Id([3; 16]);

pub fn person(id: Id) -> String {
    format!("[n:{id}]")
}

pub fn day(text: &str) -> Date {
    Date::parse(text).unwrap()
}

pub fn month(text: &str) -> Month {
    Month::parse(text).unwrap()
}

pub fn today() -> Date {
    day("2026-12-24")
}

pub fn anchor(name: &str) -> Anchor {
    Anchor::parse(name).unwrap()
}

pub fn read(text: &str) -> NoteWork {
    let document = Document::parse(text.to_string()).unwrap();
    NoteWork::read(NOTE, NoteKind::Work, "work", &document)
}

pub fn signatures(signed: &[(&str, Id)]) -> HashMap<Anchor, Signed> {
    let pairs = signed.iter().map(|(name, by)| (anchor(name), (*by).into()));
    pairs.collect()
}

/// A team snapshot in which each log with an anchor was signed by its person.
pub fn team(text: &str, signed: &[(&str, Id)]) -> TeamSnapshot {
    let mut snapshot = TeamSnapshot::new(BOSS);
    snapshot.replace(read(text), signatures(signed));
    snapshot
}

pub fn personal(text: &str) -> PersonalSnapshot {
    let mut snapshot = PersonalSnapshot::new(ANN);
    snapshot.replace(read(text));
    snapshot
}

/// The state of the first task.
pub fn state(text: &str, signed: &[(&str, Id)]) -> TaskState {
    team(text, signed).state(NOTE, 0, today()).unwrap()
}
