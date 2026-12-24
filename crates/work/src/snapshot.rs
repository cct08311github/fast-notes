//! The notes a query looks at: those of the team space, or those of the
//! personal vault. The two types cannot be turned into each other.

use std::collections::{BTreeMap, HashMap};

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Anchor, Percent};

use crate::derive::{self, LogState, TaskState};
use crate::note::{Log, NoteWork, Task};

#[derive(Clone, Debug, Default)]
struct Notes(BTreeMap<Id, NoteWork>);

impl Notes {
    fn task(&self, note: Id, task: usize) -> Option<&Task> {
        self.0.get(&note)?.tasks.get(task)
    }
}

/// What both kinds of snapshot do.
macro_rules! notes {
    () => {
        /// A note.
        pub fn note(&self, id: Id) -> Option<&NoteWork> {
            self.notes.0.get(&id)
        }

        /// All notes, in the order of their ids.
        pub fn notes(&self) -> impl Iterator<Item = &NoteWork> {
            self.notes.0.values()
        }
    };
}

/// The notes of the team space, with who signed each log.
#[derive(Clone, Debug)]
pub struct TeamSnapshot {
    notes: Notes,
    authors: HashMap<Id, HashMap<Anchor, Id>>,
    manager: Id,
}

impl TeamSnapshot {
    notes!();

    /// An empty snapshot of a space with this manager.
    pub fn new(manager: Id) -> TeamSnapshot {
        TeamSnapshot {
            notes: Notes::default(),
            authors: HashMap::new(),
            manager,
        }
    }

    /// Puts in a note in place of what was read from it before, together with
    /// whose signature each named log of this content carries, which the caller
    /// has verified. Both are replaced at once, because a signature covers one
    /// exact content and must not survive a change of it.
    pub fn replace(&mut self, note: NoteWork, authors: HashMap<Anchor, Id>) {
        self.authors.insert(note.id, authors);
        self.notes.0.insert(note.id, note);
    }

    /// Takes out a note and its signatures.
    pub fn remove(&mut self, id: Id) {
        self.notes.0.remove(&id);
        self.authors.remove(&id);
    }

    /// The state of task number `task` of a note.
    pub fn state(&self, note: Id, task: usize, today: Date) -> Option<TaskState> {
        let found = self.notes.task(note, task)?;
        let author = |log: &Log| self.author(note, log);
        Some(derive::state(found, today, Some(self.manager), &author))
    }

    /// The progress a task had when the day `start` began.
    pub fn progress_before(&self, note: Id, task: usize, start: Date) -> Option<Percent> {
        let found = self.notes.task(note, task)?;
        let author = |log: &Log| self.author(note, log);
        derive::progress(found, |on| on.is_some_and(|on| on < start), &author)
    }

    /// The last progress dated no later than the day `end`.
    pub(crate) fn progress_by(&self, note: Id, task: usize, end: Date) -> Option<Percent> {
        let found = self.notes.task(note, task)?;
        let author = |log: &Log| self.author(note, log);
        derive::progress(found, |on| on.is_some_and(|on| on <= end), &author)
    }

    pub(crate) fn author(&self, note: Id, log: &Log) -> Result<Id, LogState> {
        let anchor = log.at.anchor.filter(|_| !log.shared_anchor);
        let signed = anchor.and_then(|anchor| self.authors.get(&note)?.get(&anchor));
        let &person = signed.ok_or(LogState::Unverified)?;
        match log.by {
            Some(by) if by != person => Err(LogState::Mismatch),
            _ => Ok(person),
        }
    }
}

/// The notes of the personal vault, which only its owner writes.
#[derive(Clone, Debug)]
pub struct PersonalSnapshot {
    notes: Notes,
    owner: Id,
}

impl PersonalSnapshot {
    notes!();

    /// An empty snapshot of the vault of this person.
    pub fn new(owner: Id) -> PersonalSnapshot {
        PersonalSnapshot {
            notes: Notes::default(),
            owner,
        }
    }

    /// Puts in a note, in place of what was read from it before.
    pub fn replace(&mut self, note: NoteWork) {
        self.notes.0.insert(note.id, note);
    }

    /// Takes out a note.
    pub fn remove(&mut self, id: Id) {
        self.notes.0.remove(&id);
    }

    /// The state of task number `task` of a note.
    pub fn state(&self, note: Id, task: usize, today: Date) -> Option<TaskState> {
        let found = self.notes.task(note, task)?;
        Some(derive::state(found, today, None, &|_| Ok(self.owner)))
    }

    /// The progress a task had when the day `start` began.
    pub fn progress_before(&self, note: Id, task: usize, start: Date) -> Option<Percent> {
        let found = self.notes.task(note, task)?;
        let before = |on: Option<Date>| on.is_some_and(|on| on < start);
        derive::progress(found, before, &|_| Ok(self.owner))
    }
}
