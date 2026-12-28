//! What a person does to a task, as edits of the text of its note.
//!
//! Nothing outside the edited places changes. The result is read back and
//! refused if it would not say exactly what was meant.

mod locate;
mod plan;
mod write;

use std::ops::Range;

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Anchor, Document, Due, Percent};

use crate::permit::Denied;
use crate::snapshot::{PersonalSnapshot, TeamSnapshot};

/// Where the note is.
#[derive(Clone, Copy, Debug)]
pub enum Space<'a> {
    /// In the team space.
    Team(&'a TeamSnapshot),
    /// In the vault of its owner.
    Personal(&'a PersonalSnapshot),
}

/// The task the caller means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    /// Its line, from 0.
    pub line: usize,
    /// The name of its line.
    pub anchor: Option<Anchor>,
}

/// Who does something to which task, and when.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    /// Where the note is, holding the same content as `document`.
    pub space: Space<'a>,
    /// The note.
    pub note: Id,
    /// Its text.
    pub document: &'a Document,
    /// The task.
    pub target: Target,
    /// Who acts.
    pub person: Id,
    /// The day it is.
    pub today: Date,
    /// An unused name for the line of the log.
    pub name: Anchor,
}

/// What is done.
#[allow(missing_docs)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Finish,
    Reopen {
        reason: String,
    },
    Assign {
        to: Id,
    },
    Postpone {
        due: Option<Due>,
        reason: String,
    },
    Wait {
        to: String,
        text: String,
    },
    Resume {
        text: String,
    },
    Help {
        text: String,
    },
    Reply {
        text: String,
    },
    Note {
        text: String,
        progress: Option<Percent>,
    },
}

/// A replacement in the text before the action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    /// The bytes replaced.
    pub range: Range<usize>,
    /// What replaces them.
    pub text: String,
}

/// What happened to the next occurrence of a repeating task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeated {
    /// The action has nothing to do with it.
    No,
    /// It was written.
    Added,
    /// The note has it already, and it stays.
    AlreadyThere,
    /// It was untouched and is gone again.
    Removed,
    /// There is none: the task has no name or no dated deadline.
    NotMade,
}

/// The result of an action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// Apart from each other and in order; apply the last one first. An editor
    /// should be given [`Outcome::combined`] instead.
    pub edits: Vec<Edit>,
    /// The text before.
    pub before: String,
    /// The text after.
    pub after: String,
    /// The next occurrence.
    pub repeat: Repeated,
}

impl Outcome {
    /// One edit from the first changed place to the last, with the same
    /// result, so that an action is one step to undo.
    pub fn combined(&self) -> Edit {
        let start = self.edits.first().map_or(0, |edit| edit.range.start);
        let end = self.edits.last().map_or(0, |edit| edit.range.end);
        let kept = self.before.len().saturating_sub(end);
        let new = self.after.get(start..self.after.len().saturating_sub(kept));
        Edit {
            range: start..end,
            text: new.unwrap_or_default().to_string(),
        }
    }

    /// The text to go back to, only while nothing else has changed.
    pub fn undo(&self, current: &str) -> Option<&str> {
        (current == self.after).then_some(self.before.as_str())
    }
}

/// Why nothing was done.
#[allow(missing_docs)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionError {
    /// The snapshot has no such note.
    NoSuchNote,
    /// What the snapshot read of the note differs from the document.
    Stale,
    /// No task with that name is on that line.
    NoSuchTask,
    Denied(Denied),
    NameTaken,
    AlreadyDone,
    NotDone,
    ReasonNeeded,
    EmptyText,
    NoChange,
    BadAssignee,
    /// Empty or longer than the syntax allows.
    BadTo,
    CarriageReturn,
    /// The written lines would not read as meant.
    WouldReread,
    TooLarge,
}

/// Does `action`, if the person may.
pub fn act(request: &Request, action: &Action) -> Result<Outcome, ActionError> {
    let found = locate::find(request)?;
    locate::allow(request, &found.task)?;
    let change = plan::plan(request, &found, action)?;
    write::write(request, &found, change)
}
