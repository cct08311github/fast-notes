//! The notes a query looks at: those of the team space, or those of the
//! personal vault. The two types cannot be turned into each other.

use std::collections::{BTreeMap, HashMap};

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Anchor, Percent};

use crate::derive::{self, LogState, TaskState};
use crate::note::{Block, Log, NoteKind, NoteWork, Target, Task};
use crate::query::TaskView;

/// Written for a person, note or tag that the snapshot does not hold.
const UNKNOWN: &str = "（不明）";
/// The most characters of a name or title written into a line, so that a line
/// of many links stays about as long as it was.
const LONGEST_NAME: usize = 100;

#[derive(Clone, Debug, Default)]
struct Notes(BTreeMap<Id, NoteWork>);

impl Notes {
    fn task(&self, note: Id, task: usize) -> Option<&Task> {
        self.0.get(&note)?.tasks.get(task)
    }

    /// The project that the headings put a line under: the first one linked by the
    /// nearest heading that links to any. A link to anything else changes nothing.
    fn heading_project<'a>(
        &'a self,
        note: &NoteWork,
        heading: Option<usize>,
    ) -> Option<&'a NoteWork> {
        let above = |index: usize| note.headings.get(index);
        let mut next = heading.and_then(above);
        while let Some(heading) = next {
            let mut linked = heading.links.iter().filter_map(|id| self.0.get(id));
            if let Some(found) = linked.find(|n| matches!(n.kind, NoteKind::Project { .. })) {
                return Some(found);
            }
            next = heading.parent.and_then(above);
        }
        None
    }

    /// The project a task belongs to: the one it names, the note it is in, or
    /// the one the headings above it link to.
    fn topic_of<'a>(&'a self, note: &'a NoteWork, task: &Task) -> Option<&'a NoteWork> {
        let project = |found: &&NoteWork| matches!(found.kind, NoteKind::Project { .. });
        let named = task.project.and_then(|id| self.0.get(&id)).filter(project);
        named
            .or_else(|| Some(note).filter(project))
            .or_else(|| self.heading_project(note, task.heading))
    }

    fn name_of(&self, target: Target) -> &str {
        let found = match target {
            Target::Person(id) => self.0.get(&id).and_then(|note| match &note.kind {
                NoteKind::Person { name, .. } => Some(name),
                _ => None,
            }),
            Target::Note(id) => self.0.get(&id).map(|note| match &note.kind {
                NoteKind::Person { name, .. } => name,
                _ => &note.title,
            }),
            Target::Tag(_) => None,
        };
        found.map_or(UNKNOWN, String::as_str)
    }

    fn named(&self, block: &Block) -> String {
        let mut out = String::with_capacity(block.text.len());
        let mut done = 0;
        for mark in &block.marks {
            out.push_str(block.text.get(done..mark.at).unwrap_or_default());
            let name = self.name_of(mark.target);
            match name.char_indices().nth(LONGEST_NAME) {
                Some((cut, _)) => {
                    out.push_str(name.get(..cut).unwrap_or_default());
                    out.push('…');
                }
                None => out.push_str(name),
            }
            done = mark.at + '\u{fffc}'.len_utf8();
        }
        out.push_str(block.text.get(done..).unwrap_or_default());
        out
    }
}

/// What both kinds of snapshot do.
macro_rules! notes {
    () => {
        /// A note.
        pub fn note(&self, id: Id) -> Option<&NoteWork> {
            self.notes.0.get(&id)
        }

        /// All notes, in the order of their ids.
        pub fn notes(&self) -> impl Iterator<Item = &NoteWork> {
            self.notes.0.values()
        }

        /// The text of a block of one of these notes, with persons and notes
        /// written by name or title.
        pub fn named(&self, block: &Block) -> String {
            self.notes.named(block)
        }

        /// Every task as the queries show it, in note and line order.
        pub fn tasks(&self, today: Date) -> impl Iterator<Item = TaskView> + '_ {
            let tasks = move |note: &NoteWork| {
                let views = note.tasks.iter().map(|task| self.view(note, task, today));
                views.collect::<Vec<_>>()
            };
            self.notes().flat_map(tasks)
        }

        /// The project a task of `note` belongs to.
        pub(crate) fn topic_of<'a>(
            &'a self,
            note: &'a NoteWork,
            task: &Task,
        ) -> Option<&'a NoteWork> {
            self.notes.topic_of(note, task)
        }
    };
}

/// What is known of a log that someone vouched for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signed {
    /// Who wrote it.
    pub by: Id,
    /// The task above it says something else than it did then.
    pub reworded: bool,
}

impl From<Id> for Signed {
    /// Written by this person, about the task as it is.
    fn from(by: Id) -> Signed {
        Signed {
            by,
            reworded: false,
        }
    }
}

/// The notes of the team space, with who signed each log.
#[derive(Clone, Debug)]
pub struct TeamSnapshot {
    notes: Notes,
    authors: HashMap<Id, HashMap<Anchor, Signed>>,
    manager: Id,
}

impl TeamSnapshot {
    notes!();

    /// An empty snapshot of a space with this manager.
    pub fn new(manager: Id) -> TeamSnapshot {
        TeamSnapshot {
            notes: Notes::default(),
            authors: HashMap::new(),
            manager,
        }
    }

    /// Puts in a note in place of what was read from it before, together with
    /// who has vouched for each named log of this content (`docs/format.md` 15.10),
    /// which the caller has verified. Both are replaced at once, because what was
    /// vouched for is one exact line and must not survive a change of it.
    pub fn replace(&mut self, note: NoteWork, authors: HashMap<Anchor, Signed>) {
        self.authors.insert(note.id, authors);
        self.notes.0.insert(note.id, note);
    }

    /// Takes out a note and its signatures.
    pub fn remove(&mut self, id: Id) {
        self.notes.0.remove(&id);
        self.authors.remove(&id);
    }

    /// The state of task number `task` of a note.
    pub fn state(&self, note: Id, task: usize, today: Date) -> Option<TaskState> {
        Some(self.derive(note, self.notes.task(note, task)?, today))
    }

    fn derive(&self, note: Id, task: &Task, today: Date) -> TaskState {
        let author = |log: &Log| self.author(note, log);
        let mut state = derive::state(task, today, Some(self.manager), &author);
        let signed = |log: &Log| self.authors.get(&note)?.get(&log.at.anchor?);
        let reworded = |log: &Log| signed(log).is_some_and(|signed| signed.reworded);
        let mut deciding = derive::deciding(task, &state, Some(self.manager), &author);
        state.reworded = deciding.any(reworded);
        state
    }

    /// The project that the headings put a line of `note` under.
    pub(crate) fn heading_project<'a>(
        &'a self,
        note: &NoteWork,
        heading: Option<usize>,
    ) -> Option<&'a NoteWork> {
        self.notes.heading_project(note, heading)
    }

    /// Who the manager is.
    pub fn manager(&self) -> Id {
        self.manager
    }

    /// A task as the queries show it.
    pub(crate) fn view(&self, note: &NoteWork, task: &Task, today: Date) -> TaskView {
        let state = self.derive(note.id, task, today);
        let topic = self.topic_of(note, task).map(|found| found.id);
        TaskView::new(note.id, task, self.named(&task.at), topic, state)
    }

    /// The progress a task had when the day `start` began.
    pub fn progress_before(&self, note: Id, task: usize, start: Date) -> Option<Percent> {
        let found = self.notes.task(note, task)?;
        let author = |log: &Log| self.author(note, log);
        derive::progress(found, |on| on.is_some_and(|on| on < start), &author)
    }

    /// The last progress dated no later than the day `end`.
    pub(crate) fn progress_by(&self, note: Id, task: usize, end: Date) -> Option<Percent> {
        let found = self.notes.task(note, task)?;
        let author = |log: &Log| self.author(note, log);
        derive::progress(found, |on| on.is_some_and(|on| on <= end), &author)
    }

    pub(crate) fn author(&self, note: Id, log: &Log) -> Result<Id, LogState> {
        let anchor = log.at.anchor.filter(|_| !log.shared_anchor);
        let signed = anchor.and_then(|anchor| self.authors.get(&note)?.get(&anchor));
        let person = signed.ok_or(LogState::Unverified)?.by;
        match log.by {
            Some(by) if by != person => Err(LogState::Unverified),
            _ => Ok(person),
        }
    }
}

/// The notes of the personal vault, which only its owner writes.
#[derive(Clone, Debug)]
pub struct PersonalSnapshot {
    notes: Notes,
    owner: Id,
}

impl PersonalSnapshot {
    notes!();

    /// An empty snapshot of the vault of this person.
    pub fn new(owner: Id) -> PersonalSnapshot {
        PersonalSnapshot {
            notes: Notes::default(),
            owner,
        }
    }

    /// Puts in a note, in place of what was read from it before.
    pub fn replace(&mut self, note: NoteWork) {
        self.notes.0.insert(note.id, note);
    }

    /// Whose vault it is.
    pub fn owner(&self) -> Id {
        self.owner
    }

    /// Takes out a note.
    pub fn remove(&mut self, id: Id) {
        self.notes.0.remove(&id);
    }

    /// The state of task number `task` of a note.
    pub fn state(&self, note: Id, task: usize, today: Date) -> Option<TaskState> {
        let found = self.notes.task(note, task)?;
        Some(derive::state(found, today, None, &|_| Ok(self.owner)))
    }

    /// A task as the queries show it.
    pub(crate) fn view(&self, note: &NoteWork, task: &Task, today: Date) -> TaskView {
        let state = derive::state(task, today, None, &|_| Ok(self.owner));
        let topic = self.topic_of(note, task).map(|found| found.id);
        TaskView::new(note.id, task, self.named(&task.at), topic, state)
    }

    /// The progress a task had when the day `start` began.
    pub fn progress_before(&self, note: Id, task: usize, start: Date) -> Option<Percent> {
        let found = self.notes.task(note, task)?;
        let before = |on: Option<Date>| on.is_some_and(|on| on < start);
        derive::progress(found, before, &|_| Ok(self.owner))
    }
}
