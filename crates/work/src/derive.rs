//! The derivation table of `docs/work.md` section 2.

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Due, LogKind, Percent, Value};

use crate::note::{Log, Task};

/// Whether a log counts, and if not, why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogState {
    /// It counts.
    Used,
    /// 無效紀錄: its fields do not fit its kind.
    Invalid,
    /// 作者未驗證: nothing shows that whom it names wrote it.
    Unverified,
}

/// What an open task waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Waiting {
    /// Nothing.
    No,
    /// An answer from outside.
    On {
        /// From whom.
        to: String,
        /// Since when, if the log says.
        since: Option<Date>,
    },
    /// The manager.
    Manager {
        /// Since when, if the log says.
        since: Option<Date>,
    },
}

/// What follows from a task and its logs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskState {
    /// For each log of the task, in the same order.
    pub logs: Vec<LogState>,
    /// What it waits for.
    pub waiting: Waiting,
    /// Which log decides `waiting`, if it waits for something.
    pub waiting_log: Option<usize>,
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

/// Who wrote a log, or why that is not known.
pub(crate) type Author<'a> = dyn Fn(&Log) -> Result<Id, LogState> + 'a;

/// The last day of a deadline, by which a month is also sorted.
pub fn last_day(due: Due) -> Option<Date> {
    match due {
        Due::Day(day) => Some(day),
        Due::Month(month) => Some(month.last_day()),
        Due::Undecided => None,
    }
}

pub(crate) fn is_valid(log: &Log) -> bool {
    let Some(kind) = log.kind else {
        return false;
    };
    let fits = |value: &Value| {
        matches!(
            (kind, value),
            (LogKind::Due, Value::Due(_)) | (LogKind::Assign, Value::Person(_))
        )
    };
    let values = log.from.iter().chain(&log.until).all(fits);
    let target = kind != LogKind::Wait || log.to.is_some();
    values && target && (log.progress.is_none() || kind == LogKind::Note)
}

pub(crate) fn judge(log: &Log, author: &Author) -> Result<Id, LogState> {
    if !is_valid(log) {
        return Err(LogState::Invalid);
    }
    author(log)
}

/// The logs that count, in line order, each with its author.
fn used<'a>(task: &'a Task, author: &'a Author) -> impl DoubleEndedIterator<Item = (&'a Log, Id)> {
    let logs = task.logs.iter();
    logs.filter_map(move |log| judge(log, author).ok().map(|by| (log, by)))
}

pub(crate) fn state(task: &Task, today: Date, manager: Option<Id>, author: &Author) -> TaskState {
    let states = task.logs.iter().map(|log| match judge(log, author) {
        Ok(_) => LogState::Used,
        Err(state) => state,
    });
    let open = !task.done;
    let (waiting, waiting_log) = match open {
        true => waiting(task, author),
        false => (Waiting::No, None),
    };
    TaskState {
        logs: states.collect(),
        waiting,
        waiting_log,
        manager_replied: open && replied(task, manager, author),
        original_due: original_due(task, author),
        overdue: open && task.due.and_then(last_day).is_some_and(|day| day < today),
        progress: progress(task, |_| true, author),
        reworded: false,
    }
}

/// The state and the number of the log that decides it.
fn waiting(task: &Task, author: &Author) -> (Waiting, Option<usize>) {
    for (number, log) in task.logs.iter().enumerate().rev() {
        if judge(log, author).is_err() {
            continue;
        }
        match log.kind {
            Some(LogKind::Wait) => {
                let to = log.to.as_ref().map_or("", |to| to.as_str()).to_string();
                return (Waiting::On { to, since: log.on }, Some(number));
            }
            Some(LogKind::Help) => return (Waiting::Manager { since: log.on }, Some(number)),
            Some(LogKind::Resume | LogKind::Reopen) => break,
            _ => {}
        }
    }
    (Waiting::No, None)
}

/// A reply of the manager after the last `help`, with no note from the
/// assignee after it.
fn replied(task: &Task, manager: Option<Id>, author: &Author) -> bool {
    let mut answered = false;
    for (log, by) in used(task, author).rev() {
        match log.kind {
            Some(LogKind::Help) => return answered,
            Some(LogKind::Reply) if Some(by) == manager => answered = true,
            // Seen before any reply, so it came after all of them.
            Some(LogKind::Note) if Some(by) == task.assignee && !answered => return false,
            _ => {}
        }
    }
    false
}

fn original_due(task: &Task, author: &Author) -> Option<Due> {
    let mut moves = used(task, author).filter(|(log, _)| log.kind == Some(LogKind::Due));
    let first = moves.find_map(|(log, _)| match log.from {
        Some(Value::Due(due)) => Some(due),
        _ => None,
    });
    first.or(task.due)
}

/// The last percentage of the logs whose day `counts`.
pub(crate) fn progress(
    task: &Task,
    counts: impl Fn(Option<Date>) -> bool,
    author: &Author,
) -> Option<Percent> {
    let mut logs = used(task, author).rev();
    logs.find_map(|(log, _)| log.progress.filter(|_| counts(log.on)))
}
