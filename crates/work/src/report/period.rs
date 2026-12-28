//! The monthly and year-end reports, made the way the weekly one is.
//!
//! Like it, they take the team snapshot alone:
//!
//! ```compile_fail,E0308
//! use fastnotes_core::date::Date;
//! use fastnotes_core::id::Id;
//! use fastnotes_work::report::yearly;
//! use fastnotes_work::PersonalSnapshot;
//!
//! let day = Date::parse("2026-12-24").unwrap();
//! yearly(&PersonalSnapshot::new(Id([0; 16])), 2026, day);
//! ```

use std::collections::HashSet;

use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;

use super::{gather, weekly, Period, Report};
use crate::note::{Light, NoteKind, NoteWork, Task};
use crate::snapshot::TeamSnapshot;

/// A goal as it heads its part of the year-end report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalHead {
    /// Its note.
    pub id: Id,
    /// Its title.
    pub title: String,
    /// The year it started.
    pub since: u16,
    /// Its light.
    pub light: Option<Light>,
    /// Why the light is so.
    pub reason: String,
    /// When that was said.
    pub updated: Option<Date>,
}

/// The work of one goal in a year.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalPart {
    /// The goal; `None` for work that serves none.
    pub goal: Option<GoalHead>,
    /// Its work in the four sections.
    pub report: Report,
}

/// The report of one month.
pub fn monthly(team: &TeamSnapshot, month: Month, today: Date) -> Report {
    let from = Date::new(month.year(), month.number(), 1);
    let period = from.map(|from| Period {
        from,
        to: month.last_day(),
    });
    period.map_or_else(Report::default, |period| weekly(team, period, today))
}

/// The report of a year: every goal that holds in it, in the order they began,
/// then the work that serves none of them.
pub fn yearly(team: &TeamSnapshot, year: u16, today: Date) -> Vec<GoalPart> {
    let (Some(from), Some(to)) = (Date::new(year, 1, 1), Date::new(year, 12, 31)) else {
        return Vec::new();
    };
    let period = Period { from, to };
    let notes = team.notes();
    let mut goals: Vec<GoalHead> = notes.filter_map(|note| head(note, year)).collect();
    goals.sort_by_key(|goal| (goal.since, goal.id));
    let ids: HashSet<Id> = goals.iter().map(|goal| goal.id).collect();
    let served = |task: &Task| served(team, task).filter(|goal| ids.contains(goal));
    let mut parts: Vec<GoalPart> = goals
        .into_iter()
        .map(|goal| {
            let id = Some(goal.id);
            let report = gather(team, period, today, |task| served(task) == id);
            let goal = Some(goal);
            GoalPart { goal, report }
        })
        .collect();
    let report = gather(team, period, today, |task| served(task).is_none());
    if report != Report::default() {
        parts.push(GoalPart { goal: None, report });
    }
    parts
}

/// The head of a goal that holds in `year`.
fn head(note: &NoteWork, year: u16) -> Option<GoalHead> {
    let NoteKind::Goal {
        from,
        to,
        light,
        ref reason,
        updated,
    } = note.kind
    else {
        return None;
    };
    let holds = from <= year && to.is_none_or(|to| to >= year);
    holds.then(|| GoalHead {
        id: note.id,
        title: note.title.clone(),
        since: from,
        light,
        reason: reason.clone(),
        updated,
    })
}

/// The goal a task serves: the one it names, or that of the focus it names.
fn served(team: &TeamSnapshot, task: &Task) -> Option<Id> {
    let named = team.note(task.focus?)?;
    match named.kind {
        NoteKind::Focus { goal, .. } => goal,
        NoteKind::Goal { .. } => Some(named.id),
        _ => None,
    }
}
