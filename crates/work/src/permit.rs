//! Who may do what, `docs/work.md` section 4.
//!
//! This is the rule for the screen and for the actions here. It does not protect
//! anything: what enforces authorship is the signatures, and the sync layer
//! accepts a change signed by any member who can edit.

use fastnotes_core::id::Id;

/// What is to be done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deed {
    /// Any change, such as finishing, moving or replying.
    Change,
    /// Taking it away.
    Delete,
}

/// What it is done to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thing {
    /// A task and its logs.
    Task {
        /// Who does it.
        assignee: Option<Id>,
        /// Who made it.
        creator: Option<Id>,
    },
    /// A decision, risk or note of a meeting.
    Minute {
        /// Who wrote it down.
        recorder: Option<Id>,
    },
}

/// What a person is where the thing lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// The owner of the personal vault it is in.
    Owner,
    /// The manager of the team.
    Manager,
    /// Someone in the team.
    Member,
    /// Someone who has left.
    Left,
    /// Nobody the team or vault knows.
    Unknown,
}

/// Why not.
#[allow(missing_docs)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denied {
    Unknown,
    Left,
    NotAssignee,
    NotCreator,
    NotRecorder,
    NoAssignee,
    NoCreator,
    NoRecorder,
}

/// Whether `person`, being `standing`, may do `deed` to `thing`.
pub fn permit(deed: Deed, thing: Thing, person: Id, standing: Standing) -> Result<(), Denied> {
    match standing {
        Standing::Owner | Standing::Manager => Ok(()),
        Standing::Member => member(deed, thing, person),
        Standing::Left => Err(Denied::Left),
        Standing::Unknown => Err(Denied::Unknown),
    }
}

/// A task that does not say who does it or who made it is left to the manager.
fn member(deed: Deed, thing: Thing, person: Id) -> Result<(), Denied> {
    let (holder, missing, other) = match thing {
        Thing::Task { assignee, creator } => {
            let assignee = assignee.ok_or(Denied::NoAssignee)?;
            let creator = creator.ok_or(Denied::NoCreator)?;
            match deed {
                Deed::Change => (Some(assignee), Denied::NoAssignee, Denied::NotAssignee),
                Deed::Delete => (Some(creator), Denied::NoCreator, Denied::NotCreator),
            }
        }
        Thing::Minute { recorder } => (recorder, Denied::NoRecorder, Denied::NotRecorder),
    };
    match holder.ok_or(missing)? == person {
        true => Ok(()),
        false => Err(other),
    }
}
