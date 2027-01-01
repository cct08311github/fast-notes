//! Which lines of two texts are the same paragraph.

use std::collections::{HashMap, HashSet};

use crate::syntax::Anchor;

/// Lines, the names that only one of them has, and every name written in them.
type Lines<'a> = (&'a [String], &'a [Option<Anchor>], &'a HashSet<Anchor>);

/// Largest table of lines by lines that is filled in to compare them; beyond that they
/// count as different, which only makes more to choose from.
const TABLE: usize = 1_000_000;
/// The same for lines that are alike but not the same, which takes longer.
const ALIKE: usize = 10_000;
/// Most lines looked at to find those that are the same. Ordinary texts take a few times
/// their length; what is left over after that counts as different.
const LOOKS: usize = 4_000_000;

/// Pairs of an old and a new line that are the same paragraph, rising in both. A name
/// settles it; without one the words do.
pub fn align(old: Lines, new: Lines) -> Vec<(usize, usize)> {
    let mut known: HashMap<Key, usize> = HashMap::new();
    let mut numbers = |own: Lines, other: Lines| -> Vec<usize> {
        let others: Vec<&Anchor> = other.1.iter().flatten().collect();
        let others: HashSet<_> = others.into_iter().collect();
        let lines = own.0.iter().zip(own.1);
        let keys = lines.map(|(text, name)| match name {
            Some(name) if others.contains(name) => Key::Name(*name),
            _ => Key::Text(text.clone()),
        });
        let number = |key| {
            let next = known.len();
            *known.entry(key).or_insert(next)
        };
        keys.map(number).collect()
    };
    let (a, b) = (numbers(old, new), numbers(new, old));
    let mut same = Vec::new();
    exact(&a, &b, &mut same);
    // Between those the lines that were changed.
    let mut pairs = Vec::with_capacity(same.len());
    let mut from = (0, 0);
    for (i, j) in same.into_iter().chain([(a.len(), b.len())]) {
        changed(old, new, from, (i, j), &mut pairs);
        if i < a.len() {
            pairs.push((i, j));
        }
        from = (i + 1, j + 1);
    }
    pairs
}

#[derive(PartialEq, Eq, Hash)]
enum Key {
    Name(Anchor),
    Text(String),
}

/// Finds equal numbers that keep their order, as many as is feasible. Texts can be made
/// so that a part is within a part thousands of times over, so none of this may call
/// itself.
fn exact(a: &[usize], b: &[usize], out: &mut Vec<(usize, usize)>) {
    let mut looks = LOOKS;
    let mut parts = vec![(0..a.len(), 0..b.len())];
    while let Some((rows, columns)) = parts.pop() {
        let (x, y) = (a.get(rows.clone()), b.get(columns.clone()));
        let (Some(x), Some(y)) = (x, y) else { continue };
        if x.is_empty() || y.is_empty() {
            continue;
        }
        let Some(rest) = looks.checked_sub(x.len() + y.len()) else {
            break;
        };
        looks = rest;
        let start = x.iter().zip(y).take_while(|(x, y)| x == y).count();
        let most = x.len().min(y.len()) - start;
        let ends = x.iter().rev().zip(y.iter().rev());
        let end = ends.take_while(|(x, y)| x == y).count().min(most);
        out.extend((0..start).map(|n| (rows.start + n, columns.start + n)));
        out.extend((1..=end).map(|n| (rows.end - n, columns.end - n)));
        let (rows, columns) = (
            rows.start + start..rows.end - end,
            columns.start + start..columns.end - end,
        );
        let inner = (a.get(rows.clone()), b.get(columns.clone()));
        let (Some(x), Some(y)) = inner else { continue };
        let once = once(x, y);
        if once.is_empty() {
            if x.len().saturating_mul(y.len()) <= TABLE {
                let equal = |i: usize, j: usize| u32::from(x.get(i) == y.get(j));
                let pairs = best(x.len(), y.len(), equal).into_iter();
                out.extend(pairs.map(|(i, j)| (rows.start + i, columns.start + j)));
            }
            continue;
        }
        // Lines that each text has only once are sure; the rest is between them.
        let mut from = (rows.start, columns.start);
        for (i, j) in once {
            let (i, j) = (rows.start + i, columns.start + j);
            out.push((i, j));
            parts.push((from.0..i, from.1..j));
            from = (i + 1, j + 1);
        }
        parts.push((from.0..rows.end, from.1..columns.end));
    }
    out.sort_unstable();
}

/// The longest run in the same order of numbers that both have exactly once.
fn once(a: &[usize], b: &[usize]) -> Vec<(usize, usize)> {
    let places = |all: &[usize]| {
        let mut places: HashMap<usize, Option<usize>> = HashMap::new();
        for (at, number) in all.iter().enumerate() {
            let place = places.entry(*number);
            place.and_modify(|place| *place = None).or_insert(Some(at));
        }
        places
    };
    let (own, other) = (places(a), places(b));
    let both = a.iter().enumerate().filter_map(|(i, number)| {
        own.get(number).copied().flatten()?;
        Some((i, other.get(number).copied().flatten()?))
    });
    // The lowest end of a run of each length, and what comes before each pair.
    let mut ends: Vec<usize> = Vec::new();
    let mut pairs: Vec<((usize, usize), Option<usize>)> = Vec::new();
    for pair in both {
        let lower = |end: &usize| pairs.get(*end).is_some_and(|(p, _)| p.1 < pair.1);
        let length = ends.partition_point(lower);
        let before = length.checked_sub(1).and_then(|n| ends.get(n).copied());
        match ends.get_mut(length) {
            Some(end) => *end = pairs.len(),
            None => ends.push(pairs.len()),
        }
        pairs.push((pair, before));
    }
    let mut run = Vec::new();
    let mut at = ends.last().copied();
    while let Some((pair, before)) = at.and_then(|at| pairs.get(at)) {
        run.push(*pair);
        at = *before;
    }
    run.reverse();
    run
}

/// The pairs in the same order with the highest sum of what `worth` says.
fn best(rows: usize, columns: usize, worth: impl Fn(usize, usize) -> u32) -> Vec<(usize, usize)> {
    let wide = columns + 1;
    let mut sums = vec![0u32; (rows + 1) * wide];
    let sum = |sums: &[u32], i: usize, j: usize| sums.get(i * wide + j).copied().unwrap_or(0);
    let together = |sums: &[u32], i, j| match worth(i, j) {
        0 => 0,
        worth => worth + sum(sums, i + 1, j + 1),
    };
    for i in (0..rows).rev() {
        for j in (0..columns).rev() {
            let apart = sum(&sums, i + 1, j).max(sum(&sums, i, j + 1));
            let most = apart.max(together(&sums, i, j));
            if let Some(place) = sums.get_mut(i * wide + j) {
                *place = most;
            }
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut pairs = Vec::new();
    while i < rows && j < columns {
        let now = sum(&sums, i, j);
        if now > 0 && now == together(&sums, i, j) {
            pairs.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if now == sum(&sums, i + 1, j) {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

/// Pairs lines that are mostly alike. At most one of the two may have a name, and only
/// one that the other text has nowhere, as a name given to a line does not make it another.
fn changed(
    old: Lines,
    new: Lines,
    from: (usize, usize),
    to: (usize, usize),
    out: &mut Vec<(usize, usize)>,
) {
    let (rows, columns) = (to.0 - from.0, to.1 - from.1);
    if rows == 0 || columns == 0 || rows.saturating_mul(columns) > ALIKE {
        return;
    }
    fn line<'a>(
        (texts, names, _): Lines<'a>,
        other: Lines<'_>,
        at: usize,
    ) -> Option<(bool, (&'a str, usize))> {
        let mut text = texts.get(at)?.as_str();
        let name = *names.get(at)?;
        if let Some(name) = name {
            // A name that the other text has elsewhere was moved there.
            if other.2.contains(&name) {
                return None;
            }
            // It is the last thing on its line.
            let bare = text.strip_suffix(name.as_str());
            text = bare.and_then(|bare| bare.strip_suffix('^'))?;
        }
        // Keep the whole line by reference. A short sample can miss the common
        // ending or mistake a common beginning for most of a much longer line.
        let words = text.trim();
        Some((name.is_some(), (words, words.chars().count())))
    }
    let olds: Vec<_> = (from.0..to.0).map(|at| line(old, new, at)).collect();
    let news: Vec<_> = (from.1..to.1).map(|at| line(new, old, at)).collect();
    let worth = |i: usize, j: usize| match (olds.get(i), news.get(j)) {
        (Some(Some((one, a))), Some(Some((other, b)))) if !(*one && *other) => {
            if one != other && a.1 == 0 && b.1 == 0 {
                // Only a name was added to or removed from a blank line.
                1
            } else {
                alike(*a, *b)
            }
        }
        _ => 0,
    };
    // Counted once, as the table asks for each of them again.
    let table: Vec<u32> = (0..rows * columns)
        .map(|n| worth(n / columns, n % columns))
        .collect();
    let pairs = best(rows, columns, |i, j| {
        table.get(i * columns + j).copied().unwrap_or(0)
    });
    out.extend(pairs.into_iter().map(|(i, j)| (from.0 + i, from.1 + j)));
}

/// How much of two lines is the same at the start and at the end, if it is at least half
/// of the longer one.
fn alike((a, x): (&str, usize), (b, y): (&str, usize)) -> u32 {
    let (long, short) = (x.max(y), x.min(y));
    if short == 0 || short * 2 < long {
        return 0;
    }
    let start = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    let ends = a.chars().rev().zip(b.chars().rev());
    let end = ends.take(short - start).take_while(|(x, y)| x == y).count();
    let same = start + end;
    if same > 0 && same * 2 >= long {
        same as u32
    } else {
        0
    }
}
