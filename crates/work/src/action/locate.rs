//! Finding the task, and who may touch it.

use fastnotes_core::id::Id;

use super::{ActionError, Request, Space};
use crate::derive::LogState;
use crate::note::{Log, NoteKind, NoteWork, Task};
use crate::permit::{permit, Deed, Standing, Thing};

pub(super) struct Found {
    /// The note as read from the document.
    pub note: NoteWork,
    pub task: Task,
}

pub(super) fn find(request: &Request) -> Result<Found, ActionError> {
    if request.document.text().contains('\r') {
        return Err(ActionError::CarriageReturn);
    }
    let held = match request.space {
        Space::Team(team) => team.note(request.note),
        Space::Personal(vault) => vault.note(request.note),
    };
    let held = held.ok_or(ActionError::NoSuchNote)?;
    let kind = held.kind.clone();
    let note = NoteWork::read(request.note, kind, &held.title, request.document);
    // The signatures of the snapshot belong to one exact content.
    if note != *held {
        return Err(ActionError::Stale);
    }
    let target = request.target;
    let meant = |task: &&Task| {
        task.at.line == target.line && target.anchor.is_some() && task.at.anchor == target.anchor
    };
    let task = note.tasks.iter().find(meant).cloned();
    let task = task.ok_or(ActionError::NoSuchTask)?;
    Ok(Found { note, task })
}

pub(super) fn standing(space: Space, person: Id) -> Standing {
    match space {
        Space::Personal(vault) if vault.owner() == person => Standing::Owner,
        Space::Personal(_) => Standing::Unknown,
        Space::Team(team) => match team.note(person).map(|note| &note.kind) {
            Some(NoteKind::Person { left: true, .. }) => Standing::Left,
            Some(NoteKind::Person { .. }) if person == team.manager() => Standing::Manager,
            Some(NoteKind::Person { .. }) => Standing::Member,
            _ => Standing::Unknown,
        },
    }
}

/// Every action is a change of the task.
pub(super) fn allow(request: &Request, task: &Task) -> Result<(), ActionError> {
    let thing = Thing::Task {
        assignee: task.assignee,
        creator: task.by,
    };
    let standing = standing(request.space, request.person);
    permit(Deed::Change, thing, request.person, standing).map_err(ActionError::Denied)
}

/// Who wrote a log of the note.
pub(super) fn author(request: &Request, log: &Log) -> Result<Id, LogState> {
    match request.space {
        Space::Team(team) => team.author(request.note, log),
        Space::Personal(vault) => Ok(vault.owner()),
    }
}
