//! What the user changed in a report, and carrying it to the next one.
//!
//! The value is stored with the report. It keeps every entry, changed or not,
//! so that the next report can say what is the same as before.

use fastnotes_core::id::Id;
use fastnotes_core::syntax::Anchor;

use super::{Item, Report, Section, Source, TopicEntry};

/// What an entry is about, the same from one period to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// A topic.
    Topic(Id),
    /// A named task without a topic.
    Named(Id, Anchor),
    /// A task without topic or name, known only by its line.
    Line(Id, usize),
}

fn key(entry: &TopicEntry) -> Option<Key> {
    if let Some(topic) = &entry.topic {
        return Some(Key::Topic(topic.id));
    }
    let source = entry.items.first()?.source;
    Some(match source.anchor {
        Some(anchor) => Key::Named(source.note, anchor),
        None => Key::Line(source.note, source.line),
    })
}

/// One entry as the user left it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// What it is about.
    pub key: Key,
    /// The section the rules gave it.
    pub section: Section,
    /// The section the user put it in.
    pub moved: Option<Section>,
    /// Its position within its section.
    pub order: Option<usize>,
    /// The words of the user.
    pub text: Option<String>,
    /// The tasks it stood for.
    pub seen: Vec<Item>,
}

/// The stored value of one report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes(pub Vec<Change>);

impl Changes {
    /// A report as it stands before the user changes anything.
    pub fn of(report: &Report) -> Changes {
        apply(report, &Changes::default()).changes()
    }

    fn find(&self, key: Key, section: Section) -> Option<&Change> {
        let mut all = self.0.iter();
        all.find(|change| change.key == key && change.section == section)
    }
}

/// How an entry differs from the period before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Since {
    /// It was not there.
    New,
    /// 與上期相同.
    Unchanged,
    /// Some of its tasks differ.
    Changed {
        /// New tasks and those that changed.
        tasks: Vec<Source>,
        /// Tasks that are no longer in it, where they were.
        gone: Vec<Source>,
    },
}

/// Whether two items are about the same task, which keeps its name when lines
/// are added above it.
fn same_task(a: &Item, b: &Item) -> bool {
    let (a, b) = (a.source, b.source);
    a.note == b.note
        && match (a.anchor, b.anchor) {
            (None, None) => a.line == b.line,
            (first, second) => first == second,
        }
}

/// Everything but the line and the percentage before the period, which differ
/// from one period to the next without anything having happened.
fn comparable(item: &Item) -> Item {
    let mut item = item.clone();
    item.source.line = 0;
    if let Some(progress) = &mut item.progress {
        progress.from = None;
    }
    item
}

fn since(seen: &[Item], now: &[Item]) -> Since {
    let changed = |item: &&Item| {
        let before = seen.iter().find(|old| same_task(old, item));
        before.is_none_or(|old| comparable(old) != comparable(item))
    };
    let gone = |old: &&Item| !now.iter().any(|item| same_task(old, item));
    let tasks: Vec<Source> = now.iter().filter(changed).map(|item| item.source).collect();
    let gone: Vec<Source> = seen.iter().filter(gone).map(|item| item.source).collect();
    match tasks.is_empty() && gone.is_empty() {
        true => Since::Unchanged,
        false => Since::Changed { tasks, gone },
    }
}

/// An entry with what the user decided about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    /// The section the rules give it.
    pub computed: Section,
    /// The entry of this period.
    pub entry: TopicEntry,
    /// The words of the user, kept even when the tasks changed.
    pub text: Option<String>,
    /// What differs from the period before.
    pub since: Since,
    moved: Option<Section>,
    order: Option<usize>,
    key: Key,
}

/// A report as arranged by the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arranged {
    /// In the order of the report.
    placed: Vec<Placed>,
}

impl Arranged {
    /// The entries shown in a section: those with a position first, the others
    /// in the order of the report.
    pub fn entries(&self, section: Section) -> Vec<&Placed> {
        let here = |p: &&Placed| p.moved.unwrap_or(p.computed) == section;
        let mut found: Vec<&Placed> = self.placed.iter().filter(here).collect();
        found.sort_by_key(|p| p.order.unwrap_or(usize::MAX));
        found
    }

    /// The value to store with this report.
    pub fn changes(&self) -> Changes {
        let changes = self.placed.iter().map(|p| Change {
            key: p.key,
            section: p.computed,
            moved: p.moved,
            order: p.order,
            text: p.text.clone(),
            seen: p.entry.items.clone(),
        });
        Changes(changes.collect())
    }
}

/// Arranges a report as the user arranged the one `changes` is from.
pub fn apply(report: &Report, changes: &Changes) -> Arranged {
    let entries = Section::ALL.iter().flat_map(|&section| {
        let entries = report.entries(section).iter();
        entries.map(move |entry| (section, entry))
    });
    let placed = entries.filter_map(|(computed, entry)| {
        let key = key(entry)?;
        let before = changes.find(key, computed);
        Some(Placed {
            computed,
            entry: entry.clone(),
            text: before.and_then(|c| c.text.clone()),
            since: before.map_or(Since::New, |c| since(&c.seen, &entry.items)),
            moved: before.and_then(|c| c.moved),
            order: before.and_then(|c| c.order),
            key,
        })
    });
    Arranged {
        placed: placed.collect(),
    }
}
