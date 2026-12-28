//! Finding notes held in memory by a plain scan of their folded text.
//!
//! There is no index structure: every search reads the notes that pass the
//! filters, on several threads when there is enough text.
//!
//! Text is kept only in folded form, as little endian UTF-16, so that all
//! positions given out are UTF-16 positions in the original text.
//! [`byte_ranges`] turns them into byte positions.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};

use memchr::memmem::Finder;

use crate::fold::fold_unit;
use crate::id::Id;

/// Less folded text than this is scanned faster than threads can be started.
const PARALLEL_FROM: usize = 1 << 20;

/// Notes a thread takes at a time: few, so one huge note does not hold up many.
const BLOCK: usize = 16;

/// A note as the caller has it. The text is plain visible text, as
/// [`crate::syntax::Document::visible_text`] gives it.
pub struct Entry<'a> {
    /// Which note this is.
    pub id: Id,
    /// The title.
    pub title: &'a str,
    /// The body.
    pub body: &'a str,
    /// What sort of note it is; the caller chooses the numbers.
    pub kind: u8,
    /// UTC milliseconds.
    pub date: i64,
    /// Tags of the note.
    pub tags: Vec<Id>,
    /// People of the note.
    pub people: Vec<Id>,
    /// The project of the note, if any.
    pub project: Option<Id>,
}

/// What to look for. The default matches every note.
#[derive(Default, Clone, Debug)]
pub struct Query {
    /// Words split at white space; each must be in the title or the body.
    pub text: String,
    /// The note must have all of these tags.
    pub tags: Vec<Id>,
    /// The note must have all of these people.
    pub people: Vec<Id>,
    /// The note must be in this project.
    pub project: Option<Id>,
    /// The note must be of one of these kinds; empty means any.
    pub kinds: Vec<u8>,
    /// The date must be this or later.
    pub from: Option<i64>,
    /// The date must be before this.
    pub until: Option<i64>,
}

/// One note that was found.
#[derive(Debug, PartialEq, Eq)]
pub struct Hit {
    /// Which note.
    pub id: Id,
    /// How many of the words are in its title.
    pub title_terms: usize,
    /// The first place in the body with one of the words, for a snippet.
    pub body_at: Option<usize>,
}

/// What a search found.
#[derive(Debug, PartialEq, Eq, Default)]
pub struct Results {
    /// How many notes match, also those beyond the limit.
    pub total: usize,
    /// The best ones: most words in the title, then newest, then by id.
    pub hits: Vec<Hit>,
}

/// The notes to search, in memory.
#[derive(Default)]
pub struct Index {
    notes: Vec<Note>,
    /// Where each note is in `notes`, to replace and remove it.
    places: HashMap<Id, usize>,
    /// Bytes of folded text, to decide whether threads are worth it.
    text_bytes: usize,
}

struct Note {
    id: Id,
    title: Box<[u8]>,
    body: Box<[u8]>,
    kind: u8,
    date: i64,
    tags: Vec<Id>,
    people: Vec<Id>,
    project: Option<Id>,
}

/// The order of hits; the body position comes along and never decides, as ids differ.
type Found = (Reverse<usize>, Reverse<i64>, Id, Option<usize>);

impl Index {
    /// An index with no notes.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the note, or replaces the one with the same id.
    pub fn put(&mut self, entry: Entry) {
        let note = Note {
            id: entry.id,
            title: folded(entry.title),
            body: folded(entry.body),
            kind: entry.kind,
            date: entry.date,
            tags: entry.tags,
            people: entry.people,
            project: entry.project,
        };
        self.text_bytes += note.text_bytes();
        let at = self.places.get(&note.id);
        if let Some(old) = at.and_then(|&at| self.notes.get_mut(at)) {
            self.text_bytes -= old.text_bytes();
            *old = note;
        } else {
            self.places.insert(note.id, self.notes.len());
            self.notes.push(note);
        }
    }

    /// Takes the note out; nothing happens if it is not there.
    pub fn remove(&mut self, id: Id) {
        let Some(at) = self.places.remove(&id) else {
            return;
        };
        self.text_bytes -= self.notes.swap_remove(at).text_bytes();
        // The last note has moved into the gap.
        if let Some(moved) = self.notes.get(at) {
            self.places.insert(moved.id, at);
        }
    }

    /// How many notes there are.
    pub fn len(&self) -> usize {
        self.notes.len()
    }

    /// Whether there are no notes.
    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }

    /// The notes that match, best first, at most `limit` of them.
    pub fn search(&self, query: &Query, limit: usize) -> Results {
        let threads = if self.text_bytes < PARALLEL_FROM {
            1
        } else {
            std::thread::available_parallelism().map_or(1, NonZeroUsize::get)
        };
        self.search_on(threads, query, limit)
    }

    /// Where the words of the query are in the title of one note: at most `limit`
    /// ascending ranges that do not touch. The filters of the query are not applied.
    pub fn title_marks(&self, id: Id, query: &Query, limit: usize) -> Option<Vec<Range<usize>>> {
        let note = self.notes.get(*self.places.get(&id)?)?;
        Some(marked(&note.title, &terms(&query.text), limit))
    }

    fn search_on(&self, threads: usize, query: &Query, limit: usize) -> Results {
        let terms = terms(&query.text);
        let next = AtomicUsize::new(0);
        let work = || self.scan(&next, query, &terms, limit);
        let parts = std::thread::scope(|scope| {
            // This thread works too, so it can do all of it if the system gives no more.
            let workers: Vec<_> = (1..threads)
                .map_while(|_| std::thread::Builder::new().spawn_scoped(scope, work).ok())
                .collect();
            let mut parts = vec![work()];
            parts.extend(
                workers
                    .into_iter()
                    // A worker's panic is passed on as it is.
                    .map(|w| w.join().unwrap_or_else(|e| std::panic::resume_unwind(e))),
            );
            parts
        });

        let (mut total, mut best) = (0, Vec::new());
        for (count, part) in parts {
            total += count;
            best.extend(part);
        }
        keep_best(&mut best, limit);
        best.sort_unstable();
        let hits = best
            .into_iter()
            .map(|(Reverse(title_terms), _, id, body_at)| Hit {
                id,
                title_terms,
                body_at,
            })
            .collect();
        Results { total, hits }
    }

    /// One worker: takes blocks of notes until none are left.
    fn scan(
        &self,
        next: &AtomicUsize,
        query: &Query,
        terms: &[Finder],
        limit: usize,
    ) -> (usize, Vec<Found>) {
        let (mut total, mut best) = (0, Vec::new());
        while let Some(block) = self
            .notes
            .chunks(BLOCK)
            .nth(next.fetch_add(1, Ordering::Relaxed))
        {
            for note in block.iter().filter(|note| note.passes(query)) {
                let Some(found) = note.find(terms) else {
                    continue;
                };
                total += 1;
                best.push(found);
                // Cut back now and then, so memory follows the limit.
                if best.len() >= limit.saturating_mul(2).max(BLOCK) {
                    keep_best(&mut best, limit);
                }
            }
        }
        (total, best)
    }
}

impl Note {
    fn text_bytes(&self) -> usize {
        self.title.len() + self.body.len()
    }

    fn passes(&self, query: &Query) -> bool {
        query.tags.iter().all(|tag| self.tags.contains(tag))
            && query.people.iter().all(|one| self.people.contains(one))
            && query.project.is_none_or(|p| self.project == Some(p))
            && (query.kinds.is_empty() || query.kinds.contains(&self.kind))
            && query.from.is_none_or(|from| self.date >= from)
            && query.until.is_none_or(|until| self.date < until)
    }

    /// How the note ranks, if it has every term.
    fn find(&self, terms: &[Finder]) -> Option<Found> {
        let mut title_terms = 0;
        let mut body_at: Option<usize> = None;
        for term in terms {
            let in_title = first(&self.title, term).is_some();
            let in_body = first(&self.body, term);
            if !in_title && in_body.is_none() {
                return None;
            }
            title_terms += usize::from(in_title);
            body_at = body_at.into_iter().chain(in_body).min();
        }
        Some((Reverse(title_terms), Reverse(self.date), self.id, body_at))
    }
}

fn keep_best(found: &mut Vec<Found>, limit: usize) {
    if found.len() > limit {
        found.select_nth_unstable(limit);
        found.truncate(limit);
    }
}

fn folded(text: &str) -> Box<[u8]> {
    let bytes: Vec<u8> = text
        .encode_utf16()
        .flat_map(|unit| fold_unit(unit).to_le_bytes())
        .collect();
    bytes.into_boxed_slice()
}

/// The distinct words of the query, folded and ready to be searched for.
fn terms(text: &str) -> Vec<Finder<'static>> {
    let units: Vec<u16> = text.encode_utf16().map(fold_unit).collect();
    let is_space = |&unit: &u16| char::from_u32(u32::from(unit)).is_some_and(char::is_whitespace);
    let mut words: Vec<Vec<u8>> = units
        .split(is_space)
        .filter(|word| !word.is_empty())
        .map(|word| word.iter().flat_map(|u| u.to_le_bytes()).collect())
        .collect();
    words.sort_unstable();
    words.dedup();
    words
        .iter()
        .map(|word| Finder::new(word).into_owned())
        .collect()
}

/// The first position, in units, of the term in the text.
fn first(text: &[u8], term: &Finder) -> Option<usize> {
    let mut from = 0;
    let mut wasted = 0;
    while let Some(at) = term.find(text.get(from..)?).map(|at| from + at) {
        if at % 2 == 0 {
            return Some(at / 2);
        }
        // A hit between two units is not a hit.
        from = at + 1;
        // Each such hit cost up to the length of the term. When that adds up to
        // more than the text passed, go on unit by unit, which stays linear.
        wasted += term.needle().len();
        if wasted > from + 4096 {
            let rest = occurrences(text.get(from..)?, term.needle()).next();
            return rest.map(|unit| from / 2 + unit);
        }
    }
    None
}

/// Every position, in units, where the term is, overlapping ones too
/// (Knuth, Morris and Pratt: linear whatever the text).
fn occurrences<'a>(text: &'a [u8], term: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    let text = text.as_chunks::<2>().0;
    let term = term.as_chunks::<2>().0;
    // back[i]: how much of the term still matches when the unit after i + 1 matched ones differs.
    let mut back = Vec::with_capacity(term.len());
    back.push(0);
    let mut matched = 0;
    for &unit in term.iter().skip(1) {
        matched = step(term, &back, matched, unit);
        back.push(matched);
    }
    let mut matched = 0;
    text.iter().enumerate().filter_map(move |(at, &unit)| {
        matched = step(term, &back, matched, unit);
        (matched == term.len()).then(|| at + 1 - term.len())
    })
}

/// How many units of the term match after `unit`, when `matched` did before it.
fn step(term: &[[u8; 2]], back: &[usize], mut matched: usize, unit: [u8; 2]) -> usize {
    while matched > 0 && term.get(matched) != Some(&unit) {
        matched = back.get(matched - 1).copied().unwrap_or(0);
    }
    matched + usize::from(term.get(matched) == Some(&unit))
}

/// The first `limit` runs of units covered by any of the terms.
fn marked(text: &[u8], terms: &[Finder], limit: usize) -> Vec<Range<usize>> {
    let mut covered = vec![false; text.len() / 2];
    for term in terms {
        let length = term.needle().len() / 2;
        // Overlapping hits would otherwise mark the same units again and again.
        let mut done = 0;
        for at in occurrences(text, term.needle()) {
            if let Some(part) = covered.get_mut(at.max(done)..at + length) {
                part.fill(true);
            }
            done = at + length;
        }
    }
    let mut ranges = Vec::new();
    let mut start = 0;
    for run in covered.chunk_by(|a, b| a == b) {
        if run.first() == Some(&true) && ranges.len() < limit {
            ranges.push(start..start + run.len());
        }
        start += run.len();
    }
    ranges
}

/// Turns ascending UTF-16 ranges of `text` into byte ranges, in one pass.
///
/// A range that starts or ends inside a surrogate pair takes the whole
/// character. Positions past the end mean the end.
pub fn byte_ranges(text: &str, ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut chars = text.chars().peekable();
    // Where the next character begins, in units and in bytes.
    let (mut unit, mut byte) = (0, 0);
    // The borders of the character at `target`, or `target` itself between two.
    let mut seek = |target: usize| {
        while let Some(c) = chars.next_if(|c| unit + c.len_utf16() <= target) {
            unit += c.len_utf16();
            byte += c.len_utf8();
        }
        let inside = chars.peek().filter(|_| unit < target);
        (byte, byte + inside.map_or(0, |c| c.len_utf8()))
    };
    ranges
        .iter()
        .map(|range| {
            let start = seek(range.start).0;
            let end = seek(range.end).1;
            start..end.max(start)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Entry, Id, Index, Query, BLOCK};

    #[test]
    fn any_number_of_threads_gives_the_same_results() {
        let mut index = Index::new();
        for n in 0..BLOCK * 20 + 3 {
            let body = "甲乙丙".repeat(n % 7) + if n % 3 == 0 { "丁" } else { "" };
            index.put(Entry {
                id: Id([
                    (n % 251) as u8,
                    (n / 251) as u8,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ]),
                title: if n % 5 == 0 { "丁" } else { "" },
                body: &body,
                kind: 0,
                date: (n % 11) as i64,
                tags: Vec::new(),
                people: Vec::new(),
                project: None,
            });
        }
        for text in ["", "丁", "甲 丁", "無"] {
            for limit in [0, 1, 10, usize::MAX] {
                let query = Query {
                    text: text.to_owned(),
                    ..Query::default()
                };
                let alone = index.search_on(1, &query, limit);
                for threads in [2, 8, 64] {
                    assert_eq!(index.search_on(threads, &query, limit), alone);
                }
            }
        }
    }

    /// No thread can be started with a stack larger than the address space. The size is
    /// read once in a process, so this runs itself again with it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_search_goes_on_when_no_thread_can_be_started() {
        const CHILD: &str = "FASTNOTES_NO_THREADS";
        if std::env::var_os(CHILD).is_none() {
            let output = std::env::current_exe().and_then(|test| {
                let name = "search::tests::a_search_goes_on_when_no_thread_can_be_started";
                std::process::Command::new(test)
                    .args([name, "--exact", "--test-threads=1"])
                    .env(CHILD, "1")
                    .env("RUST_MIN_STACK", (1u64 << 50).to_string())
                    .output()
            });
            // With a name that matches nothing it succeeds as well.
            assert!(output.is_ok_and(|output| {
                let told = String::from_utf8_lossy(&output.stdout);
                output.status.success() && told.contains("1 passed")
            }));
            return;
        }
        assert!(std::thread::Builder::new().spawn(|| {}).is_err());
        let mut index = Index::new();
        for n in 0..=u8::MAX {
            index.put(Entry {
                id: Id([n; 16]),
                title: "丁",
                body: "",
                kind: 0,
                date: 0,
                tags: Vec::new(),
                people: Vec::new(),
                project: None,
            });
        }
        let found = index.search_on(8, &Query::default(), usize::MAX);
        assert_eq!(found.total, 256);
        assert_eq!(found, index.search_on(1, &Query::default(), usize::MAX));
    }
}
