//! The weekly report of `docs/work.md` section 6.
//!
//! It is made from the team snapshot alone, and what it can hold has no place
//! for a reply, a note or private work:
//!
//! ```compile_fail,E0308
//! use fastnotes_core::date::Date;
//! use fastnotes_core::id::Id;
//! use fastnotes_work::report::{weekly, Period};
//! use fastnotes_work::PersonalSnapshot;
//!
//! let day = Date::parse("2026-12-24").unwrap();
//! let period = Period { from: day, to: day };
//! weekly(&PersonalSnapshot::new(Id([0; 16])), period, day);
//! ```

mod changes;
mod period;

use std::collections::BTreeMap;

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Due, LogKind, Percent};

use crate::derive::{last_day, LogState, TaskState, Waiting};
use crate::note::{NoteKind, Target, Task};
use crate::snapshot::TeamSnapshot;

pub use crate::note::Source;
pub use changes::{apply, Arranged, Change, Changes, Key, Placed, Since};
pub use period::{monthly, yearly, GoalHead, GoalPart};

/// The days a report covers, both included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Period {
    /// First day.
    pub from: Date,
    /// Last day.
    pub to: Date,
}

/// The four sections, in the order they are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    /// 需關注事項.
    Attention,
    /// 本期完成.
    Done,
    /// 其他推進.
    Progress,
    /// 重大項目進度.
    Major,
}

impl Section {
    /// Every section in order.
    pub const ALL: &'static [Section] = &[
        Section::Attention,
        Section::Done,
        Section::Progress,
        Section::Major,
    ];
}

/// A project or daily subject.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topic {
    /// Its note.
    pub id: Id,
    /// Its title.
    pub title: String,
}

/// The logs whose text a report may quote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReasonKind {
    /// Why it waits.
    Wait,
    /// Why the manager is needed.
    Help,
    /// Why the deadline moved.
    Due,
}

/// What the assignee wrote about a delay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reason {
    /// Which kind of log.
    pub kind: ReasonKind,
    /// Its day.
    pub on: Option<Date>,
    /// Its text.
    pub text: String,
}

/// The percentages at both ends of the period.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// The last one before the period, if any.
    pub from: Option<Percent>,
    /// The last one up to the end of the period.
    pub to: Percent,
}

/// A line as it is written: its words, and what its links stand for. Renaming
/// what a link names changes neither.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Written {
    /// Each link is one U+FFFC.
    pub words: String,
    /// What they stand for, in order.
    pub links: Vec<Target>,
}

/// One task in a report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Where it is written.
    pub source: Source,
    /// Its text as shown.
    pub text: String,
    /// Its line, to know it by.
    pub written: Written,
    /// Finished.
    pub done: bool,
    /// Its deadline.
    pub due: Option<Due>,
    /// What it waits for; [`Waiting::Manager`] means the manager is needed.
    pub waiting: Waiting,
    /// The manager has replied to that call, and nothing was noted since.
    pub manager_replied: bool,
    /// Past its deadline.
    pub overdue: bool,
    /// Reported progress.
    pub progress: Option<Progress>,
    /// In line order.
    pub reasons: Vec<Reason>,
}

impl Item {
    /// Open work that the reader should look at.
    fn troubled(&self) -> bool {
        let waits = self.waiting != Waiting::No;
        !self.done && (self.overdue || waits || self.due == Some(Due::Undecided))
    }
}

/// The one line of a topic in a section. Work without a topic has its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopicEntry {
    /// The topic, if the work has one.
    pub topic: Option<Topic>,
    /// Ordered by note id, then line.
    pub items: Vec<Item>,
}

impl TopicEntry {
    /// The earliest day by which open work of it is due.
    fn deadline(&self) -> Option<Date> {
        let open = self.items.iter().filter(|item| !item.done);
        open.filter_map(|item| item.due.and_then(last_day)).min()
    }
}

/// A report. Where attention is needed the earliest open deadline comes first,
/// elsewhere the titles are in order; work without a topic has its text for a
/// title. Ids only break ties, so that the order is fixed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    sections: BTreeMap<Section, Vec<TopicEntry>>,
}

impl Report {
    /// The entries of a section.
    pub fn entries(&self, section: Section) -> &[TopicEntry] {
        self.sections.get(&section).map_or(&[], Vec::as_slice)
    }

    fn add(&mut self, section: Section, topic: &Option<Topic>, items: Vec<Item>) {
        if !items.is_empty() {
            let topic = topic.clone();
            let entries = self.sections.entry(section).or_default();
            entries.push(TopicEntry { topic, items });
        }
    }

    /// Puts every section in the order a reader would look for a topic in.
    fn sort(&mut self) {
        for (&section, entries) in &mut self.sections {
            let urgent = section == Section::Attention;
            entries.sort_by_cached_key(|entry| {
                let deadline = urgent.then(|| entry.deadline()).flatten();
                let first = entry.items.first();
                let (title, id) = match &entry.topic {
                    Some(topic) => (topic.title.clone(), Some(topic.id)),
                    None => (
                        first.map_or_else(String::new, |i| i.text.clone()),
                        first.map(|i| i.source.note),
                    ),
                };
                let line = first.map(|i| i.source.line);
                (deadline.is_none(), deadline, title, id, line)
            });
        }
    }

    /// Puts the work of one topic into its sections.
    fn file(&mut self, major: bool, entry: TopicEntry) {
        let TopicEntry { topic, items } = entry;
        if major {
            return self.add(Section::Major, &topic, items);
        }
        let finished = items.iter().any(|item| item.done);
        let troubled = items.iter().any(Item::troubled);
        if finished {
            let (trouble, fine) = items.into_iter().partition(Item::troubled);
            self.add(Section::Attention, &topic, trouble);
            self.add(Section::Done, &topic, fine);
        } else if troubled {
            self.add(Section::Attention, &topic, items);
        } else {
            self.add(Section::Progress, &topic, items);
        }
    }
}

fn reasons(
    team: &TeamSnapshot,
    note: Id,
    task: &Task,
    state: &TaskState,
    period: Period,
) -> Vec<Reason> {
    let logs = task.logs.iter().zip(&state.logs).enumerate();
    let found = logs.filter_map(|(number, (log, used))| {
        let kind = match log.kind? {
            LogKind::Wait => ReasonKind::Wait,
            LogKind::Help => ReasonKind::Help,
            LogKind::Due => ReasonKind::Due,
            _ => return None,
        };
        let by_assignee = *used == LogState::Used && team.author(note, log).ok() == task.assignee;
        // A wait or a call for help that is over is no longer a reason.
        let in_time = match kind {
            ReasonKind::Due => log
                .on
                .is_some_and(|on| on >= period.from && on <= period.to),
            _ => state.waiting_log == Some(number) && log.on.is_none_or(|on| on <= period.to),
        };
        (by_assignee && in_time).then(|| Reason {
            kind,
            on: log.on,
            text: team.named(&log.at),
        })
    });
    found.collect()
}

fn item(
    team: &TeamSnapshot,
    note: Id,
    number: usize,
    task: &Task,
    period: Period,
    today: Date,
) -> Option<Item> {
    let state = team.state(note, number, today)?;
    let progress = team
        .progress_by(note, number, period.to)
        .map(|to| Progress {
            from: team.progress_before(note, number, period.from),
            to,
        });
    Some(Item {
        source: task.at.source(note),
        text: team.named(&task.at),
        written: Written {
            words: task.at.text.clone(),
            links: task.at.marks.iter().map(|mark| mark.target).collect(),
        },
        done: task.done,
        due: task.due,
        overdue: state.overdue,
        manager_replied: state.manager_replied,
        progress,
        reasons: reasons(team, note, task, &state, period),
        waiting: state.waiting,
    })
}

/// The weekly report of the team. A finished task is in it only if it was
/// finished within the period; one that does not say when is left out.
pub fn weekly(team: &TeamSnapshot, period: Period, today: Date) -> Report {
    gather(team, period, today, |_| true)
}

/// The report of the tasks that `wanted` picks.
fn gather(
    team: &TeamSnapshot,
    period: Period,
    today: Date,
    wanted: impl Fn(&Task) -> bool,
) -> Report {
    let within = |day| day >= period.from && day <= period.to;
    let mut topics: BTreeMap<Id, (bool, TopicEntry)> = BTreeMap::new();
    let mut alone = Vec::new();
    for note in team.notes() {
        for (number, task) in note.tasks.iter().enumerate() {
            if !wanted(task) || task.done && !task.done_on.is_some_and(within) {
                continue;
            }
            let Some(item) = item(team, note.id, number, task, period, today) else {
                continue;
            };
            let Some(found) = team.topic_of(note, task) else {
                let items = vec![item];
                alone.push((false, TopicEntry { topic: None, items }));
                continue;
            };
            let (_, entry) = topics.entry(found.id).or_insert_with(|| {
                let major = found.kind == NoteKind::Project { major: true };
                let topic = Some(Topic {
                    id: found.id,
                    title: found.title.clone(),
                });
                let items = Vec::new();
                (major, TopicEntry { topic, items })
            });
            entry.items.push(item);
        }
    }
    let mut report = Report::default();
    for (major, entry) in topics.into_values().chain(alone) {
        report.file(major, entry);
    }
    report.sort();
    report
}
