//! 今天: the only query that also looks at the personal vault.

use std::collections::HashSet;
use std::sync::Arc;

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Anchor, Due, LogKind, Value};

use super::{all_tasks, by_deadline, TaskView};
use crate::derive::{judge, last_day, Waiting};
use crate::note::{Log, NoteKind, NoteWork, Source, Task};
use crate::snapshot::{PersonalSnapshot, TeamSnapshot};

/// Which vault something is from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    /// The team space.
    Team,
    /// The personal vault.
    Personal,
}

/// One of my open tasks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mine {
    /// Where it is from.
    pub origin: Origin,
    /// The task.
    pub task: TaskView,
}

/// A meeting of the day.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeetingToday {
    /// Where it is from.
    pub origin: Origin,
    /// Its note.
    pub id: Id,
    /// Its title.
    pub title: String,
    /// As written.
    pub time: Option<String>,
    /// The series it belongs to.
    pub series: Option<String>,
}

/// What happened.
#[allow(missing_docs)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    /// A task someone else made for me.
    New,
    Assigned,
    Done,
    Due,
    Reply,
}

/// Something others did to a task of mine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    /// What happened.
    pub kind: NoticeKind,
    /// The task.
    pub task: Source,
    /// Its text, shared by all that tell of the same task.
    pub title: Arc<str>,
    /// The line that tells it, by which it is marked as read.
    pub at: Source,
    /// The text of that line.
    pub text: String,
    /// Its day.
    pub on: Option<Date>,
}

/// A task that needs the manager.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    /// The task.
    pub task: TaskView,
    /// Since when.
    pub since: Option<Date>,
    /// What was asked.
    pub text: String,
    /// Already answered.
    pub answered: bool,
}

/// A deadline that was moved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Move {
    /// The task.
    pub task: Source,
    /// Its text, shared by all moves of the same task.
    pub title: Arc<str>,
    /// The log.
    pub at: Source,
    /// The day of the change.
    pub on: Date,
    /// The deadline before.
    pub from: Option<Due>,
    /// The deadline after; none if it was taken away.
    pub until: Option<Due>,
    /// Why.
    pub text: String,
}

/// What the page of the day holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Today {
    /// Due today or overdue, earliest first.
    pub due: Vec<Mine>,
    /// Due in the seven days after today, earliest first.
    pub next: Vec<Mine>,
    /// Without a date, or with one still to be decided.
    pub undated: Vec<Mine>,
    /// By time; those without one last.
    pub meetings: Vec<MeetingToday>,
    /// Newest first; those without a day last.
    pub notices: Vec<Notice>,
    /// For the manager: unanswered first, then the longest waiting.
    pub needs_me: Vec<Ask>,
    /// For the manager: from Monday to Sunday of this week, earliest first.
    pub moved: Vec<Move>,
}

impl Today {
    fn file(&mut self, origin: Origin, task: &Task, today: Date, view: impl FnOnce() -> TaskView) {
        let list = match task.due.and_then(last_day) {
            None => &mut self.undated,
            Some(day) if day <= today => &mut self.due,
            Some(day) if today.days_until(day) <= 7 => &mut self.next,
            Some(_) => return,
        };
        let task = view();
        list.push(Mine { origin, task });
    }

    fn meetings_of<'a>(
        &mut self,
        origin: Origin,
        notes: impl Iterator<Item = &'a NoteWork>,
        today: Date,
    ) {
        let found = notes.filter_map(|note| match &note.kind {
            NoteKind::Meeting { date, series, time } if *date == today => Some(MeetingToday {
                origin,
                id: note.id,
                title: note.title.clone(),
                time: time.clone(),
                series: series.clone(),
            }),
            _ => None,
        });
        self.meetings.extend(found);
    }
}

/// The page of the day for `me`, as the team calls the user. `read` holds the notices already seen, by note
/// and line name.
pub fn today(
    team: Option<&TeamSnapshot>,
    personal: &PersonalSnapshot,
    me: Id,
    today: Date,
    read: &HashSet<(Id, Anchor)>,
) -> Today {
    let mut page = Today::default();
    if let Some(team) = team {
        for (note, task) in all_tasks(team) {
            if task.assignee != Some(me) {
                continue;
            }
            if !task.done {
                page.file(Origin::Team, task, today, || team.view(note, task, today));
            }
            notices(team, note, task, me, read, &mut page.notices);
        }
        page.meetings_of(Origin::Team, team.notes(), today);
        if team.manager() == me {
            page.needs_me = needs_me(team, today);
            page.moved = moved(team, today);
        }
    }
    for note in personal.notes() {
        // What is in the vault is mine unless it names someone else.
        let me = personal.owner();
        let mine = |t: &&Task| !t.done && t.assignee.is_none_or(|who| who == me);
        for task in note.tasks.iter().filter(mine) {
            let view = || personal.view(note, task, today);
            page.file(Origin::Personal, task, today, view);
        }
    }
    page.meetings_of(Origin::Personal, personal.notes(), today);
    for list in [&mut page.due, &mut page.next, &mut page.undated] {
        list.sort_by_key(|m| {
            let source = m.task.source;
            (by_deadline(m.task.due), m.origin, source.note, source.line)
        });
    }
    page.meetings
        .sort_by_cached_key(|m| (m.time.is_none(), m.time.clone(), m.origin, m.id));
    page.notices.sort_by_key(|n| {
        let newest = std::cmp::Reverse(n.on);
        (newest, n.at.note, n.at.line)
    });
    page
}

fn notices(
    team: &TeamSnapshot,
    note: &NoteWork,
    task: &Task,
    me: Id,
    read: &HashSet<(Id, Anchor)>,
    found: &mut Vec<Notice>,
) {
    let unread = |at: &Source| !at.anchor.is_some_and(|a| read.contains(&(at.note, a)));
    // A copy for each log would cost logs times the length of the text.
    let mut title: Option<Arc<str>> = None;
    let mut push = |kind, at: Source, text: String, on| {
        if unread(&at) {
            let title = title.get_or_insert_with(|| team.named(&task.at).into());
            found.push(Notice {
                kind,
                task: task.at.source(note.id),
                title: Arc::clone(title),
                at,
                text,
                on,
            });
        }
    };
    let author = |log: &Log| team.author(note.id, log);
    let mut handed_over = false;
    for log in &task.logs {
        let Ok(by) = judge(log, &author) else {
            continue;
        };
        let to_me = log.kind == Some(LogKind::Assign) && log.until == Some(Value::Person(me));
        handed_over |= to_me;
        if by == me {
            continue;
        }
        let kind = match log.kind {
            Some(LogKind::Assign) if to_me || by == team.manager() => NoticeKind::Assigned,
            Some(LogKind::Done) if by == team.manager() => NoticeKind::Done,
            Some(LogKind::Due) if by == team.manager() => NoticeKind::Due,
            Some(LogKind::Reply) if by == team.manager() => NoticeKind::Reply,
            _ => continue,
        };
        push(kind, log.at.source(note.id), team.named(&log.at), log.on);
    }
    // A log that hands it over already tells that it is new to me.
    if !task.done && !handed_over && task.by.is_some_and(|by| by != me) {
        let at = task.at.source(note.id);
        push(NoticeKind::New, at, team.named(&task.at), None);
    }
}

fn needs_me(team: &TeamSnapshot, today: Date) -> Vec<Ask> {
    // Only a task with logs can be waiting.
    let open = all_tasks(team).filter(|(_, t)| !t.done && !t.logs.is_empty());
    let mut found: Vec<Ask> = open
        .filter_map(|(note, task)| {
            let view = team.view(note, task, today);
            let Waiting::Manager { since } = view.waiting else {
                return None;
            };
            let author = |log: &Log| team.author(note.id, log);
            let mut logs = task.logs.iter().rev();
            let help = logs.find(|l| l.kind == Some(LogKind::Help) && judge(l, &author).is_ok())?;
            Some(Ask {
                since,
                text: team.named(&help.at),
                answered: view.manager_replied,
                task: view,
            })
        })
        .collect();
    found.sort_by_key(|a| {
        let source = a.task.source;
        (
            a.answered,
            a.since.is_none(),
            a.since,
            source.note,
            source.line,
        )
    });
    found
}

fn moved(team: &TeamSnapshot, today: Date) -> Vec<Move> {
    let monday = -(today.weekday() as i32);
    let week = |on: Date| (monday..monday + 7).contains(&today.days_until(on));
    let due = |value: Option<Value>| match value {
        Some(Value::Due(due)) => Some(due),
        _ => None,
    };
    let mut found = Vec::new();
    for (note, task) in all_tasks(team) {
        let author = |log: &Log| team.author(note.id, log);
        let mut title: Option<Arc<str>> = None;
        for log in &task.logs {
            // Setting a first deadline has no `from:` and moves nothing.
            let (Some(LogKind::Due), Some(on), Some(from)) = (log.kind, log.on, due(log.from))
            else {
                continue;
            };
            if !week(on) || judge(log, &author).is_err() {
                continue;
            }
            let title = title.get_or_insert_with(|| team.named(&task.at).into());
            found.push(Move {
                task: task.at.source(note.id),
                title: Arc::clone(title),
                at: log.at.source(note.id),
                on,
                from: Some(from),
                until: due(log.until),
                text: team.named(&log.at),
            });
        }
    }
    found.sort_by_key(|m| (m.on, m.at.note, m.at.line));
    found
}
