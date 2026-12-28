//! What the user changed in a report, and carrying it to the next one.
//!
//! The value is stored with the report. It keeps every entry, changed or not,
//! so that the next report can say what is the same as before.

use std::collections::{HashMap, HashSet};

use fastnotes_core::id::Id;
use fastnotes_core::syntax::Anchor;

use super::{Item, Report, Section, Source, TopicEntry, Written};

/// What an entry is about, the same from one period to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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
    /// Its position within its section as last shown, or as the user set it.
    pub order: Option<usize>,
    /// The words of the user.
    pub text: Option<String>,
    /// The tasks it stood for.
    pub seen: Vec<Item>,
}

/// The stored value of one report: what is remembered of its entries, and
/// apart from that the words and moves of the user that no work was found for.
/// Those are never matched again, and stay until the caller takes them out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes(pub Vec<Change>, pub Vec<Change>);

impl Changes {
    /// A report as it stands before the user changes anything.
    pub fn of(report: &Report) -> Changes {
        apply(report, &Changes::default()).changes()
    }

    /// The records by what they are about, the first of each.
    fn by_place(&self) -> HashMap<(Key, Section), usize> {
        let mut found = HashMap::new();
        for (number, change) in self.0.iter().enumerate() {
            found.entry((change.key, change.section)).or_insert(number);
        }
        found
    }
}

/// The work of one note in one section that says the same.
type Said<'a> = (Id, Section, &'a Written);

/// A line number may name another task in the next period, so work known only
/// by its line is told by what is written, and among those that say the same by the
/// order of their lines.
#[derive(Default)]
struct Lines<'a> {
    /// The line and number of each record with this text, in line order.
    records: HashMap<Said<'a>, Vec<(usize, usize)>>,
    /// The lines of the entries of this period with this text, in order: those
    /// known by their line, and those named since, whose name no record of any
    /// section has.
    entries: HashMap<Said<'a>, Vec<usize>>,
    /// The lines that hold work now.
    held: HashSet<(Id, usize)>,
    /// What the work of each note says now, however it is known.
    written: HashSet<(Id, &'a Written)>,
}

fn said(change: &Change) -> Option<&Written> {
    change.seen.first().map(|item| &item.written)
}

impl<'a> Lines<'a> {
    fn of(report: &'a Report, changes: &'a Changes) -> Lines<'a> {
        let mut lines = Lines::default();
        let recorded = changes.by_place();
        for (number, change) in changes.0.iter().enumerate() {
            let (Key::Line(note, line), Some(text)) = (change.key, said(change)) else {
                continue;
            };
            let key = (note, change.section, text);
            lines.records.entry(key).or_default().push((line, number));
        }
        for &section in Section::ALL {
            for entry in report.entries(section) {
                for item in &entry.items {
                    let at = (item.source.note, item.source.line);
                    lines.held.insert(at);
                    lines.written.insert((item.source.note, &item.written));
                }
                let (Some(key), Some(item)) = (key(entry), entry.items.first()) else {
                    continue;
                };
                let by_line = match key {
                    Key::Line(..) => true,
                    // Named work that moved here is still known by its name.
                    Key::Named(..) => Section::ALL
                        .iter()
                        .all(|&any| !recorded.contains_key(&(key, any))),
                    Key::Topic(_) => false,
                };
                if by_line {
                    let said = (item.source.note, section, &item.written);
                    let found = lines.entries.entry(said).or_default();
                    found.push(item.source.line);
                }
            }
        }
        lines
            .records
            .values_mut()
            .for_each(|found| found.sort_unstable());
        lines
            .entries
            .values_mut()
            .for_each(|found| found.sort_unstable());
        lines
    }

    /// The record of an entry known by its line. Only if there are as many
    /// records as entries with its text is it known which belongs to which.
    fn record(&self, note: Id, line: usize, section: Section, text: &Written) -> Option<usize> {
        let key = (note, section, text);
        let (records, entries) = (self.records.get(&key)?, self.entries.get(&key)?);
        let at = entries.iter().position(|&entry| entry == line)?;
        let known = records.len() == entries.len();
        records.get(at).filter(|_| known).map(|&(_, number)| number)
    }

    /// Whether there is work of its text that a record was not found to be,
    /// which it would be taken for later. Or its own is not in another section,
    /// and its line still holds work, other or known in another way by now, or
    /// its note has work of its text that is known in another way.
    fn stale(&self, change: &Change) -> bool {
        let Key::Line(note, line) = change.key else {
            return false;
        };
        let there = |section| {
            said(change).is_some_and(|text| self.entries.contains_key(&(note, section, text)))
        };
        if there(change.section) {
            return true;
        }
        // Gone to another section, it waits as named work does.
        let elsewhere = Section::ALL.iter().any(|&section| there(section));
        let same = || said(change).is_some_and(|text| self.written.contains(&(note, text)));
        !elsewhere && (self.held.contains(&(note, line)) || same())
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

/// What names a task from one period to the next: its name, which it keeps when
/// lines are added above it, or else its line.
type TaskKey = (Id, Option<Anchor>, Option<usize>);

fn task_key(item: &Item) -> TaskKey {
    let source = item.source;
    let line = source.anchor.is_none().then_some(source.line);
    (source.note, source.anchor, line)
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

fn since<'a>(seen: impl Iterator<Item = &'a Item> + Clone, now: &[Item]) -> Since {
    let mut before = HashMap::new();
    for old in seen.clone() {
        before.entry(task_key(old)).or_insert(old);
    }
    let changed = |item: &&Item| {
        let old = before.get(&task_key(item));
        old.is_none_or(|old| comparable(old) != comparable(item))
    };
    let there: HashSet<TaskKey> = now.iter().map(task_key).collect();
    let gone = |old: &&Item| !there.contains(&task_key(old));
    let tasks: Vec<Source> = now.iter().filter(changed).map(|item| item.source).collect();
    let gone: Vec<Source> = seen.filter(gone).map(|item| item.source).collect();
    match tasks.is_empty() && gone.is_empty() {
        true => Since::Unchanged,
        false => Since::Changed { tasks, gone },
    }
}

/// An entry with what the user decided about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    /// The section the rules give it; of merged entries, the one that was
    /// already where they are shown.
    pub computed: Section,
    /// The entry of this period. Of merged entries, the tasks of the one that
    /// was there come first.
    pub entry: TopicEntry,
    /// The words of the user, kept even when the tasks changed; those of merged
    /// entries joined with `；`.
    pub text: Option<String>,
    /// Tasks of a merged entry that the words of the user do not speak of,
    /// because the part they came with had none.
    pub uncovered: Vec<Source>,
    /// What differs from the period before.
    pub since: Since,
    shown: Section,
    order: Option<usize>,
    /// Its place in the report.
    at: usize,
    /// The record of each entry it was made of.
    parts: Vec<Change>,
}

/// A report as arranged by the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arranged {
    /// In the order of the report.
    placed: Vec<Placed>,
    /// What is remembered about entries that did not occur this time.
    dormant: Vec<Change>,
    unmatched: Vec<Change>,
}

impl Arranged {
    /// What the user wrote or moved that no work was found for, of this period
    /// and of those before. The user decides what becomes of it.
    pub fn unmatched(&self) -> &[Change] {
        &self.unmatched
    }

    /// The entries shown in a section: those seen or placed before in that
    /// order, then the new ones in the order of the report.
    pub fn entries(&self, section: Section) -> Vec<&Placed> {
        let here = |p: &&Placed| p.shown == section;
        let mut found: Vec<&Placed> = self.placed.iter().filter(here).collect();
        found.sort_by_key(|p| p.order.unwrap_or(usize::MAX));
        found
    }

    /// The value to store with this report, with every position as shown.
    pub fn changes(&self) -> Changes {
        let sections = Section::ALL.iter();
        let shown = sections.flat_map(|&s| self.entries(s).into_iter().enumerate());
        let mut records: Vec<(usize, Change)> = shown
            .flat_map(|(position, placed)| {
                placed.parts.iter().map(move |part| {
                    let order = Some(position);
                    let part = part.clone();
                    (placed.at, Change { order, ..part })
                })
            })
            .collect();
        records.sort_by_key(|(at, _)| *at);
        let records = records.into_iter().map(|(_, change)| change);
        let records = records.chain(self.dormant.iter().cloned()).collect();
        Changes(records, self.unmatched.clone())
    }
}

/// The entries of one topic that are shown in one section.
struct Group<'a> {
    shown: Section,
    /// Position in the report of the entry that gives the merged one its place.
    at: usize,
    /// Which of the entries was in this section already.
    host: usize,
    entries: Vec<&'a TopicEntry>,
    parts: Vec<Change>,
    /// The tasks each of them stood for before, where they were found again.
    before: Vec<Vec<Item>>,
}

fn place(group: Group) -> Option<Placed> {
    let host = group.parts.get(group.host)?;
    let mut entry = (*group.entries.get(group.host)?).clone();
    let others = group.entries.iter().enumerate();
    let others = others.filter(|(number, _)| *number != group.host);
    entry
        .items
        .extend(others.flat_map(|(_, e)| e.items.iter().cloned()));
    let first = std::iter::once(host);
    let rest = group.parts.iter().enumerate();
    let rest = rest.filter(|(number, _)| *number != group.host);
    let texts: Vec<&str> = first
        .chain(rest.map(|(_, part)| part))
        .filter_map(|part| part.text.as_deref())
        .collect();
    let silent = group.parts.iter().filter(|part| part.text.is_none());
    let uncovered = silent
        .filter(|_| !texts.is_empty())
        .flat_map(|part| part.seen.iter().map(|item| item.source));
    let seen = group.before.iter().flatten();
    Some(Placed {
        computed: host.section,
        text: (!texts.is_empty()).then(|| texts.join("；")),
        uncovered: uncovered.collect(),
        since: match group.before.is_empty() {
            true => Since::New,
            false => since(seen, &entry.items),
        },
        shown: group.shown,
        order: host.order,
        at: group.at,
        entry,
        parts: group.parts,
    })
}

/// Arranges a report as the user saw and arranged the one `changes` is from. A
/// topic moved into a section where it already is becomes one entry there.
pub fn apply(report: &Report, changes: &Changes) -> Arranged {
    let entries = Section::ALL.iter().flat_map(|&section| {
        let entries = report.entries(section).iter();
        entries.map(move |entry| (section, entry))
    });
    let records = changes.by_place();
    let lines = Lines::of(report, changes);
    let mut used = HashSet::new();
    let mut occurred = HashSet::new();
    let mut groups: Vec<Group> = Vec::new();
    let mut index: HashMap<(Key, Section), usize> = HashMap::new();
    for (at, (computed, entry)) in entries.enumerate() {
        let Some(key) = key(entry) else {
            continue;
        };
        occurred.insert((key, computed));
        let own = match key {
            Key::Line(..) => None,
            _ => records.get(&(key, computed)).copied(),
        };
        let found = own.or_else(|| match (key, entry.items.first()) {
            (Key::Topic(_), _) | (_, None) => None,
            (_, Some(item)) => {
                let at = item.source;
                lines.record(at.note, at.line, computed, &item.written)
            }
        });
        used.extend(found);
        let before = found.and_then(|n| changes.0.get(n));
        let moved = before.and_then(|c| c.moved);
        let shown = moved.unwrap_or(computed);
        let number = *index.entry((key, shown)).or_insert(groups.len());
        if number == groups.len() {
            groups.push(Group {
                shown,
                at,
                host: 0,
                entries: Vec::new(),
                parts: Vec::new(),
                before: Vec::new(),
            });
        }
        let Some(group) = groups.get_mut(number) else {
            continue;
        };
        if shown == computed {
            (group.host, group.at) = (group.parts.len(), at);
        }
        group.entries.push(entry);
        group.before.extend(before.map(|record| {
            let mut seen = record.seen.clone();
            // Found by its line, it is compared as if it had been here and so named.
            if let (Key::Line(..), Some(item), Some(old)) =
                (record.key, entry.items.first(), seen.first_mut())
            {
                old.source = item.source;
            }
            seen
        }));
        group.parts.push(Change {
            key,
            section: computed,
            moved,
            order: before.and_then(|c| c.order),
            text: before.and_then(|c| c.text.clone()),
            seen: entry.items.clone(),
        });
    }
    groups.sort_by_key(|group| group.at);
    let mut unmatched = changes.1.clone();
    let mut dormant = Vec::new();
    for (number, change) in changes.0.iter().enumerate() {
        if used.contains(&number) {
            continue;
        }
        let waits = match change.key {
            Key::Line(..) => !lines.stale(change),
            key => !occurred.contains(&(key, change.section)),
        };
        if waits {
            dormant.push(change.clone());
        } else if change.text.is_some() || change.moved.is_some() {
            unmatched.push(change.clone());
        }
    }
    Arranged {
        placed: groups.into_iter().filter_map(place).collect(),
        dormant,
        unmatched,
    }
}
