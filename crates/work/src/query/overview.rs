//! 總覽: the open work of the team, for the manager.

use std::collections::{BTreeMap, HashMap};

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::Due;

use super::{all_tasks, TaskView};
use crate::derive::Waiting;
use crate::note::NoteKind;
use crate::snapshot::TeamSnapshot;

/// The open work of one person who has not left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersonLoad {
    /// The person.
    pub person: Id,
    /// Their name.
    pub name: String,
    /// Open tasks in note and line order.
    pub tasks: Vec<TaskView>,
}

impl PersonLoad {
    fn count(&self, counts: impl Fn(&TaskView) -> bool) -> usize {
        self.tasks.iter().filter(|t| counts(t)).count()
    }

    /// Past their deadline.
    pub fn overdue(&self) -> usize {
        self.count(|t| t.overdue)
    }

    /// Waiting for an answer from outside.
    pub fn waiting(&self) -> usize {
        self.count(|t| matches!(t.waiting, Waiting::On { .. }))
    }

    /// Needing the manager.
    pub fn needs_manager(&self) -> usize {
        self.count(|t| matches!(t.waiting, Waiting::Manager { .. }))
    }
}

/// A task that waits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waited {
    /// The task.
    pub task: TaskView,
    /// Since when.
    pub since: Option<Date>,
    /// Days until today.
    pub days: Option<i32>,
}

/// Everything waiting for one counterpart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitGroup {
    /// As written.
    pub to: String,
    /// Longest first; those without a day last.
    pub tasks: Vec<Waited>,
}

/// The open work of the team.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overview {
    /// In the order of their ids.
    pub people: Vec<PersonLoad>,
    /// In the order of the counterpart.
    pub waiting: Vec<WaitGroup>,
    /// Deadline still to be decided.
    pub undecided: Vec<TaskView>,
    /// 沒有負責人.
    pub unassigned: Vec<TaskView>,
    /// 待改派: the assignee has left or is not in the list of people.
    pub reassign: Vec<TaskView>,
}

/// The overview as of `today`.
pub fn overview(team: &TeamSnapshot, today: Date) -> Overview {
    let mut page = Overview::default();
    let mut people: BTreeMap<Id, PersonLoad> = team
        .notes()
        .filter_map(|note| match &note.kind {
            NoteKind::Person { name, left: false } => {
                let load = PersonLoad {
                    person: note.id,
                    name: name.clone(),
                    tasks: Vec::new(),
                };
                Some((note.id, load))
            }
            _ => None,
        })
        .collect();
    let mut groups: HashMap<String, Vec<Waited>> = HashMap::new();
    for (note, task) in all_tasks(team).filter(|(_, task)| !task.done) {
        let view = team.view(note, task, today);
        if let Waiting::On { to, since } = &view.waiting {
            groups.entry(to.clone()).or_default().push(Waited {
                task: view.clone(),
                since: *since,
                days: since.map(|day| day.days_until(today)),
            });
        }
        if view.due == Some(Due::Undecided) {
            page.undecided.push(view.clone());
        }
        match view.assignee {
            None => page.unassigned.push(view),
            Some(who) => match people.get_mut(&who) {
                Some(load) => load.tasks.push(view),
                None => page.reassign.push(view),
            },
        }
    }
    page.people = people.into_values().collect();
    page.waiting = groups
        .into_iter()
        .map(|(to, mut tasks)| {
            tasks.sort_by_key(|w| {
                let source = w.task.source;
                (w.since.is_none(), w.since, source.note, source.line)
            });
            WaitGroup { to, tasks }
        })
        .collect();
    page.waiting.sort_by(|a, b| a.to.cmp(&b.to));
    page
}
