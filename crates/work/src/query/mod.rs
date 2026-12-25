//! The queries of `docs/work.md` sections 3, 4 and 6 behind the screens. They
//! return data in a fixed order; the screen chooses the words.
//!
//! Only `today` sees the personal vault. The others cannot be given it:
//!
//! ```compile_fail,E0308
//! use fastnotes_core::date::Date;
//! use fastnotes_core::id::Id;
//! use fastnotes_work::query::overview;
//! use fastnotes_work::PersonalSnapshot;
//!
//! let day = Date::parse("2026-12-24").unwrap();
//! overview(&PersonalSnapshot::new(Id([0; 16])), day);
//! ```

mod overview;
mod plan;
mod project;
mod today;

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Due, Limit, Percent};

use crate::derive::{last_day, TaskState, Waiting};
use crate::note::{NoteWork, Source, Task};
use crate::snapshot::TeamSnapshot;

pub use overview::{overview, Overview, PersonLoad, WaitGroup, Waited};
pub use plan::{plan, plan_month, FocusView, GoalView, Plan};
pub use project::{
    meeting, project, Agenda, Event, EventKind, Line, MeetingView, NoteRef, ProjectView,
};
pub use today::{today, Ask, MeetingToday, Mine, Move, Notice, NoticeKind, Origin, Today};

/// A task with what follows from its logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskView {
    /// Where it is written.
    pub source: Source,
    /// Its text, with names.
    pub text: String,
    /// Who does it.
    pub assignee: Option<Id>,
    /// Its deadline.
    pub due: Option<Due>,
    /// The latest time allowed.
    pub limit: Option<Limit>,
    /// The project it belongs to.
    pub project: Option<Id>,
    /// Finished.
    pub done: bool,
    /// The day it says it was finished.
    pub done_on: Option<Date>,
    /// What it waits for.
    pub waiting: Waiting,
    /// The manager answered the last call for help.
    pub manager_replied: bool,
    /// The deadline before any change.
    pub original_due: Option<Due>,
    /// Open and past its deadline.
    pub overdue: bool,
    /// The last percentage reported.
    pub progress: Option<Percent>,
    /// Someone else changed the words of the task after the last log that counts.
    pub reworded: bool,
}

impl TaskView {
    pub(crate) fn new(
        note: Id,
        task: &Task,
        text: String,
        project: Option<Id>,
        state: TaskState,
    ) -> TaskView {
        TaskView {
            source: task.at.source(note),
            text,
            assignee: task.assignee,
            due: task.due,
            limit: task.limit,
            project,
            done: task.done,
            done_on: task.done_on,
            waiting: state.waiting,
            manager_replied: state.manager_replied,
            original_due: state.original_due,
            overdue: state.overdue,
            progress: state.progress,
            reworded: state.reworded,
        }
    }
}

/// Tasks split by whether they are finished, each in note and line order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tasks {
    /// Open ones.
    pub open: Vec<TaskView>,
    /// Finished ones.
    pub done: Vec<TaskView>,
}

impl Tasks {
    fn push(&mut self, team: &TeamSnapshot, note: &NoteWork, task: &Task, today: Date) {
        let list = match task.done {
            true => &mut self.done,
            false => &mut self.open,
        };
        list.push(team.view(note, task, today));
    }
}

/// Every task of the team with its note, in note and line order.
fn all_tasks(team: &TeamSnapshot) -> impl Iterator<Item = (&NoteWork, &Task)> {
    let notes = team.notes();
    notes.flat_map(|note| note.tasks.iter().map(move |task| (note, task)))
}

/// Dated deadlines first, earliest first.
pub fn by_deadline(due: Option<Due>) -> (bool, Option<Date>) {
    let day = due.and_then(last_day);
    (day.is_none(), day)
}
