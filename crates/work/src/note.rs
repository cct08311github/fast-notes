//! What the queries need from one note, read once when it changes, so that no
//! query ever parses text.

use std::collections::{HashMap, HashSet};

use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{
    Anchor, Document, Due, Fields, InlineKind, Limit, Line, LineKind, ListItem, LogKind, LogText,
    Percent, Repeat, State, Value, VisibleText,
};

/// What a note is. The caller knows this from the object, not from the text.
#[allow(missing_docs)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoteKind {
    Meeting {
        date: Date,
        series: Option<String>,
        /// As written, such as `14:00`.
        time: Option<String>,
    },
    Project {
        major: bool,
    },
    Goal {
        from: u16,
        to: Option<u16>,
        light: Option<Light>,
        reason: String,
        updated: Option<Date>,
    },
    Focus {
        from: Month,
        to: Option<Month>,
        goal: Option<Id>,
    },
    /// The id of the note is the id of the person.
    Person {
        name: String,
        left: bool,
    },
    Work,
    Plain,
}

/// The light of a goal.
#[allow(missing_docs)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Light {
    Green,
    Yellow,
    Red,
}

/// Where something is written and what it says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// Line of the note, counted from 0.
    pub line: usize,
    /// The name of the line.
    pub anchor: Option<Anchor>,
    /// The text as shown, without markers and fields. Each person, note link
    /// and tag is one U+FFFC; a snapshot writes it out by name.
    pub text: String,
    /// What those characters stand for, in order.
    pub marks: Vec<Mark>,
}

/// Something shown by a name that is kept elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    /// Byte position of its character in the shown text.
    pub at: usize,
    /// What it stands for.
    pub target: Target,
}

/// What a mark stands for.
#[allow(missing_docs)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Person(Id),
    Note(Id),
    Tag(Id),
}

/// Where something is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    /// The note.
    pub note: Id,
    /// Line of the note, counted from 0.
    pub line: usize,
    /// The name of the line.
    pub anchor: Option<Anchor>,
}

impl Block {
    /// Where it is written, in the note `note`.
    pub(crate) fn source(&self, note: Id) -> Source {
        Source {
            note,
            line: self.line,
            anchor: self.anchor,
        }
    }
}

/// A heading, which in a meeting is an agenda item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heading {
    /// Where it is.
    pub at: Block,
    /// 1 to 6.
    pub level: u8,
    /// The notes it links to, such as the project of an agenda item, as written.
    pub links: Vec<Id>,
    /// Index of the heading it is under: the nearest one of a lower level.
    pub parent: Option<usize>,
}

/// A task with its logs.
#[allow(missing_docs)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub at: Block,
    /// Index of the heading above it.
    pub heading: Option<usize>,
    pub done: bool,
    pub assignee: Option<Id>,
    pub due: Option<Due>,
    pub limit: Option<Limit>,
    pub project: Option<Id>,
    pub focus: Option<Id>,
    pub repeat: Option<Repeat>,
    pub done_on: Option<Date>,
    /// Who made it.
    pub by: Option<Id>,
    /// In line order.
    pub logs: Vec<Log>,
}

/// A log as written; whether it counts is decided by a snapshot.
#[allow(missing_docs)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Log {
    pub at: Block,
    pub kind: Option<LogKind>,
    pub on: Option<Date>,
    pub by: Option<Id>,
    pub to: Option<LogText>,
    pub progress: Option<Percent>,
    pub from: Option<Value>,
    pub until: Option<Value>,
    /// Another line of the note has the same name.
    pub(crate) shared_anchor: bool,
}

/// A decision or a risk.
#[allow(missing_docs)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub at: Block,
    pub heading: Option<usize>,
    pub replaces: Option<Anchor>,
    pub by: Option<Id>,
}

/// A day to reach.
#[allow(missing_docs)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Milestone {
    pub at: Block,
    pub heading: Option<usize>,
    pub on: Option<Date>,
    pub by: Option<Id>,
}

/// Everything the queries need from one note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteWork {
    /// The note.
    pub id: Id,
    /// What it is.
    pub kind: NoteKind,
    /// Its title.
    pub title: String,
    /// Open and finished tasks, in line order.
    pub tasks: Vec<Task>,
    /// Decisions.
    pub decisions: Vec<Entry>,
    /// Risks.
    pub risks: Vec<Entry>,
    /// Milestones.
    pub milestones: Vec<Milestone>,
    /// Headings.
    pub headings: Vec<Heading>,
    /// Logs that belong to no task, such as why a goal was changed.
    pub loose_logs: Vec<Log>,
    /// The notes it links to anywhere, sorted and without repeats.
    pub links: Vec<Id>,
}

impl Task {
    fn new(at: Block, heading: Option<usize>, done: bool, fields: &Fields) -> Task {
        Task {
            at,
            heading,
            done,
            assignee: fields.assignee,
            due: fields.due,
            limit: fields.limit,
            project: fields.project,
            focus: fields.focus,
            repeat: fields.repeat,
            done_on: fields.done,
            by: fields.by,
            logs: Vec::new(),
        }
    }
}

impl Log {
    fn new(at: Block, fields: &Fields) -> Log {
        Log {
            at,
            kind: fields.kind,
            on: fields.on,
            by: fields.by,
            to: fields.to.clone(),
            progress: fields.progress,
            from: fields.from,
            until: fields.until,
            shared_anchor: false,
        }
    }
}

impl NoteWork {
    /// Reads a note.
    pub fn read(id: Id, kind: NoteKind, title: &str, document: &Document) -> NoteWork {
        let mut note = NoteWork {
            id,
            kind,
            title: title.to_string(),
            tasks: Vec::new(),
            decisions: Vec::new(),
            risks: Vec::new(),
            milestones: Vec::new(),
            headings: Vec::new(),
            loose_logs: Vec::new(),
            links: Vec::new(),
        };
        let visible = document.visible_text();
        // The open list items above, outermost first, with their task if any.
        let mut open: Vec<(u8, Option<usize>)> = Vec::new();
        // Level and index of the headings the line is under, outermost first.
        let mut above: Vec<(u8, usize)> = Vec::new();
        let lines = document.lines().iter().zip(visible.text.split('\n'));
        let mut offset = 0;
        for (number, (line, shown)) in lines.enumerate() {
            let links = line.inlines.iter().filter_map(|i| match i.kind {
                InlineKind::Note { id, .. } => Some(id),
                _ => None,
            });
            note.links.extend(links);
            let at = Block {
                marks: marks(line, &visible, offset, shown),
                line: number,
                anchor: line.fields().anchor,
                text: shown.to_string(),
            };
            offset += shown.len() + 1;
            match line.kind {
                LineKind::ListItem(item) => note.item(&mut open, item, line, at),
                LineKind::Heading(level) => {
                    open.clear();
                    let links = note_links(line).collect();
                    while above.last().is_some_and(|(other, _)| *other >= level) {
                        above.pop();
                    }
                    let parent = above.last().map(|(_, index)| *index);
                    above.push((level, note.headings.len()));
                    note.headings.push(Heading {
                        at,
                        level,
                        links,
                        parent,
                    });
                }
                _ => open.clear(),
            }
        }
        note.links.sort_unstable();
        note.links.dedup();
        note.mark_shared_anchors(document);
        note
    }

    fn item(
        &mut self,
        open: &mut Vec<(u8, Option<usize>)>,
        item: ListItem,
        line: &Line,
        at: Block,
    ) {
        while open.last().is_some_and(|(depth, _)| *depth >= item.depth) {
            open.pop();
        }
        let fields = line.fields();
        let heading = self.headings.len().checked_sub(1);
        let by = fields.by;
        let mut task = None;
        match item.state {
            Some(State::Todo | State::Done) => {
                task = Some(self.tasks.len());
                let done = item.state == Some(State::Done);
                self.tasks.push(Task::new(at, heading, done, line.fields()));
            }
            Some(State::Log) => self.attach(open, item.depth, Log::new(at, line.fields())),
            Some(State::Decision | State::Risk) => {
                let entry = Entry {
                    at,
                    heading,
                    replaces: fields.replaces,
                    by,
                };
                match item.state {
                    Some(State::Risk) => self.risks.push(entry),
                    _ => self.decisions.push(entry),
                }
            }
            Some(State::Milestone) => self.milestones.push(Milestone {
                at,
                heading,
                on: fields.on,
                by,
            }),
            None => {}
        }
        open.push((item.depth, task));
    }

    /// A log belongs to the task exactly one level above it.
    fn attach(&mut self, open: &[(u8, Option<usize>)], depth: u8, log: Log) {
        let parent = open.last().filter(|(above, _)| above + 1 == depth);
        let task = parent.and_then(|(_, task)| self.tasks.get_mut((*task)?));
        match task {
            Some(task) => task.logs.push(log),
            None => self.loose_logs.push(log),
        }
    }

    /// A signature names one line, so a name used twice vouches for neither.
    fn mark_shared_anchors(&mut self, document: &Document) {
        let (mut seen, mut twice) = (HashSet::new(), HashSet::new());
        for anchor in document.lines().iter().filter_map(|l| l.fields().anchor) {
            if !seen.insert(anchor) {
                twice.insert(anchor);
            }
        }
        let logs = self.tasks.iter_mut().flat_map(|task| &mut task.logs);
        for log in logs.chain(&mut self.loose_logs) {
            log.shared_anchor = log.at.anchor.is_some_and(|a| twice.contains(&a));
        }
    }
}

/// The marks of a line whose shown text starts at `offset`. A character typed
/// by the user looks the same, but does not come from a mark in the source.
fn marks(line: &Line, visible: &VisibleText, offset: usize, shown: &str) -> Vec<Mark> {
    let targets: HashMap<usize, Target> = line
        .inlines
        .iter()
        .filter_map(|inline| {
            let target = match inline.kind {
                InlineKind::Person(id) => Target::Person(id),
                InlineKind::Note { id, .. } => Target::Note(id),
                InlineKind::Tag(id) => Target::Tag(id),
                _ => return None,
            };
            Some((line.start + inline.range.start as usize, target))
        })
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let found = shown.match_indices('\u{fffc}').filter_map(|(at, object)| {
        let range = offset + at..offset + at + object.len();
        let target = *targets.get(&visible.source_range(range)?.start)?;
        Some(Mark { at, target })
    });
    found.collect()
}

fn note_links(line: &Line) -> impl Iterator<Item = Id> + '_ {
    line.inlines.iter().filter_map(|inline| match inline.kind {
        InlineKind::Note { id, .. } => Some(id),
        _ => None,
    })
}
