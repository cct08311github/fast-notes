//! Random operations, compared with the most obvious way to do the same.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::ops::Range;

use common::{id, round_count, Rng};
use fastnotes_core::fold::fold_unit;
use fastnotes_core::id::Id;
use fastnotes_core::search::{Entry, Hit, Index, Query, Results};

/// Few characters, so that hits, overlaps and hits across two units are frequent.
const ALPHABET: &[&str] = &[
    "a", "A", "ａ", "b", "\u{4E4E}", "\u{4E00}", "N", "\u{004E}", "\u{0101}", "\u{4100}", "A\u{0}",
    "台", "臺", " ", "\u{3000}", "\n", "😀", "😁",
];

struct Note {
    title: String,
    body: String,
    kind: u8,
    date: i64,
    tags: Vec<Id>,
    people: Vec<Id>,
    project: Option<Id>,
}

fn random_text(random: &mut Rng, longest: usize) -> String {
    let length = random.below(longest + 1);
    (0..length)
        .map(|_| ALPHABET[random.below(ALPHABET.len())])
        .collect()
}

fn some_ids(random: &mut Rng, most: usize) -> Vec<Id> {
    (0..random.below(most + 1))
        .map(|_| id(random.below(3)))
        .collect()
}

fn random_note(random: &mut Rng) -> Note {
    // Some titles are long, so that marking meets everything a long text holds.
    let title = if random.below(3) == 0 { 60 } else { 6 };
    Note {
        title: random_text(random, title),
        body: random_text(random, 60),
        kind: random.below(3) as u8,
        date: random.below(10) as i64,
        tags: some_ids(random, 3),
        people: some_ids(random, 2),
        project: some_ids(random, 1).first().copied(),
    }
}

fn random_query(random: &mut Rng) -> Query {
    let few = |random: &mut Rng| {
        if random.below(4) == 0 {
            some_ids(random, 2)
        } else {
            Vec::new()
        }
    };
    let text = match random.below(5) {
        0 => String::new(),
        _ => random_text(random, 5),
    };
    Query {
        text,
        tags: few(random),
        people: few(random),
        project: few(random).first().copied(),
        kinds: if random.below(4) == 0 {
            vec![random.below(3) as u8, random.below(3) as u8]
        } else {
            Vec::new()
        },
        from: (random.below(4) == 0).then(|| random.below(10) as i64),
        until: (random.below(4) == 0).then(|| random.below(10) as i64),
    }
}

fn folded(text: &str) -> Vec<u16> {
    text.encode_utf16().map(fold_unit).collect()
}

fn terms(query: &Query) -> Vec<Vec<u16>> {
    let mut terms: Vec<Vec<u16>> = folded(&query.text)
        .split(|&u| [0x20, 0x09, 0x0A].contains(&u))
        .filter(|t| !t.is_empty())
        .map(<[u16]>::to_vec)
        .collect();
    terms.sort();
    terms.dedup();
    terms
}

fn first(text: &[u16], term: &[u16]) -> Option<usize> {
    text.windows(term.len()).position(|w| w == term)
}

fn passes(note: &Note, query: &Query) -> bool {
    query.tags.iter().all(|t| note.tags.contains(t))
        && query.people.iter().all(|p| note.people.contains(p))
        && (query.project.is_none() || query.project == note.project)
        && (query.kinds.is_empty() || query.kinds.contains(&note.kind))
        && query.from.is_none_or(|from| note.date >= from)
        && query.until.is_none_or(|until| note.date < until)
}

fn expected(model: &BTreeMap<Id, Note>, query: &Query, limit: usize) -> Results {
    let terms = terms(query);
    let mut found = Vec::new();
    for (&id, note) in model {
        let (title, body) = (folded(&note.title), folded(&note.body));
        let everywhere = terms
            .iter()
            .all(|t| first(&title, t).is_some() || first(&body, t).is_some());
        if !passes(note, query) || !everywhere {
            continue;
        }
        let title_terms = terms.iter().filter(|t| first(&title, t).is_some()).count();
        let body_at = terms.iter().filter_map(|t| first(&body, t)).min();
        found.push((Reverse(title_terms), Reverse(note.date), id, body_at));
    }
    found.sort();
    let total = found.len();
    let hits = found
        .into_iter()
        .take(limit)
        .map(|(title_terms, _, id, body_at)| Hit {
            id,
            title_terms: title_terms.0,
            body_at,
        })
        .collect();
    Results { total, hits }
}

fn marks(text: &str, query: &Query, limit: usize) -> Vec<Range<usize>> {
    let text = folded(text);
    let mut covered = vec![false; text.len()];
    for term in terms(query) {
        for (at, window) in text.windows(term.len()).enumerate() {
            if window == term {
                covered[at..at + term.len()].fill(true);
            }
        }
    }
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for at in (0..text.len()).filter(|&at| covered[at]) {
        match ranges.last_mut() {
            Some(last) if last.end == at => last.end += 1,
            _ => ranges.push(at..at + 1),
        }
    }
    ranges.truncate(limit);
    ranges
}

#[test]
fn random_operations_agree_with_the_model() {
    for seed in 0..round_count(300) {
        let mut random = Rng::new(seed);
        let mut index = Index::new();
        let mut model = BTreeMap::new();
        for step in 0..120 {
            let n = random.below(12);
            let context = format!("seed {seed} step {step}");
            match random.below(8) {
                0..=2 => {
                    let note = random_note(&mut random);
                    index.put(Entry {
                        id: id(n),
                        title: &note.title,
                        body: &note.body,
                        kind: note.kind,
                        date: note.date,
                        tags: note.tags.clone(),
                        people: note.people.clone(),
                        project: note.project,
                    });
                    model.insert(id(n), note);
                }
                3 => {
                    index.remove(id(n));
                    model.remove(&id(n));
                }
                4 => {
                    let query = random_query(&mut random);
                    let limit = random.below(6);
                    let wanted = model
                        .get(&id(n))
                        .map(|note| marks(&note.title, &query, limit));
                    let got = index.title_marks(id(n), &query, limit);
                    assert_eq!(got, wanted, "{context} {query:?}");
                }
                _ => {
                    let query = random_query(&mut random);
                    let limit = random.below(15);
                    let got = index.search(&query, limit);
                    assert_eq!(got, expected(&model, &query, limit), "{context} {query:?}");
                }
            }
            assert_eq!(index.len(), model.len(), "{context}");
        }
    }
}
