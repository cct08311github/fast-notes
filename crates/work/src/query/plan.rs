//! 計畫: the goals and focuses that hold in a year or a month. They are not
//! copied to the next one; they hold until they end.

use std::collections::HashMap;

use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;

use super::{all_tasks, Tasks};
use crate::note::{Light, NoteKind, NoteWork, Task};
use crate::snapshot::TeamSnapshot;

/// A light older than this asks to be confirmed.
const FRESH_DAYS: i32 = 30;

/// A goal of one or more years.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalView {
    /// Its note.
    pub id: Id,
    /// Its title.
    pub title: String,
    /// 延續自: the year it began, if before the one asked for.
    pub since: Option<u16>,
    /// Its light.
    pub light: Option<Light>,
    /// Why.
    pub reason: String,
    /// When the light was last set.
    pub updated: Option<Date>,
    /// Not set within the last 30 days.
    pub stale: bool,
    /// The tasks that name the goal itself; those of its focuses are listed
    /// there, once.
    pub tasks: Tasks,
    /// Open tasks of the goal and of all its focuses.
    pub open: usize,
    /// Finished ones.
    pub done: usize,
}

/// A focus of one or more months.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusView {
    /// Its note.
    pub id: Id,
    /// Its title.
    pub title: String,
    /// The goal it serves.
    pub goal: Option<Id>,
    /// 延續自: the month it began, if before the period asked for.
    pub since: Option<Month>,
    /// Its tasks.
    pub tasks: Tasks,
}

/// What holds in a period.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// By first year, then id.
    pub goals: Vec<GoalView>,
    /// By first month, then id.
    pub focuses: Vec<FocusView>,
}

/// The plan of a year.
pub fn plan(team: &TeamSnapshot, year: u16, today: Date) -> Plan {
    let months = Month::new(year, 1).zip(Month::new(year, 12));
    months.map_or_else(Plan::default, |(first, last)| {
        within(team, first, last, today)
    })
}

/// The plan of a month.
pub fn plan_month(team: &TeamSnapshot, month: Month, today: Date) -> Plan {
    within(team, month, month, today)
}

fn within(team: &TeamSnapshot, first: Month, last: Month, today: Date) -> Plan {
    let mut by_focus: HashMap<Id, Vec<(&NoteWork, &Task)>> = HashMap::new();
    for (note, task) in all_tasks(team) {
        if let Some(focus) = task.focus {
            by_focus.entry(focus).or_default().push((note, task));
        }
    }
    let mut serving: HashMap<Id, Vec<Id>> = HashMap::new();
    for note in team.notes() {
        if let NoteKind::Focus {
            goal: Some(goal), ..
        } = note.kind
        {
            serving.entry(goal).or_default().push(note.id);
        }
    }
    let found = |id: Id| by_focus.get(&id).map_or(&[][..], Vec::as_slice);
    let tasks = |id: Id| {
        let mut tasks = Tasks::default();
        for (note, task) in found(id) {
            tasks.push(team, note, task, today);
        }
        tasks
    };
    let mut plan = Plan::default();
    for note in team.notes() {
        match &note.kind {
            NoteKind::Goal {
                from,
                to,
                light,
                reason,
                updated,
            } if *from <= last.year() && to.is_none_or(|to| to >= first.year()) => {
                let focuses = serving.get(&note.id).into_iter().flatten();
                let all = std::iter::once(&note.id).chain(focuses);
                let (done, open): (Vec<(&NoteWork, &Task)>, Vec<_>) = all
                    .flat_map(|id| found(*id).iter().copied())
                    .partition(|(_, task)| task.done);
                plan.goals.push(GoalView {
                    id: note.id,
                    title: note.title.clone(),
                    since: Some(*from).filter(|from| *from < first.year()),
                    light: *light,
                    reason: reason.clone(),
                    updated: *updated,
                    stale: updated.is_none_or(|day| day.days_until(today) > FRESH_DAYS),
                    tasks: tasks(note.id),
                    open: open.len(),
                    done: done.len(),
                });
            }
            NoteKind::Focus { from, to, goal }
                if *from <= last && to.is_none_or(|to| to >= first) =>
            {
                plan.focuses.push(FocusView {
                    id: note.id,
                    title: note.title.clone(),
                    goal: *goal,
                    since: Some(*from).filter(|from| *from < first),
                    tasks: tasks(note.id),
                });
            }
            _ => {}
        }
    }
    let began = |id: Id| match team.note(id).map(|note| &note.kind) {
        Some(NoteKind::Goal { from, .. }) => Month::new(*from, 1),
        Some(NoteKind::Focus { from, .. }) => Some(*from),
        _ => None,
    };
    plan.goals.sort_by_key(|g| (began(g.id), g.id));
    plan.focuses.sort_by_key(|f| (began(f.id), f.id));
    plan
}
