//! Two texts that were made from the same one, put together line by line
//! (`docs/team.md` §6). Only what both changed in different ways is left for a person to
//! choose from. The outcome depends on nothing but the three texts and their order.

use std::collections::{HashMap, HashSet};

use crate::syntax::{Anchor, Document, SyntaxError};

mod align;

/// A piece of the merged text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// A line that needs no choice.
    Line(String),
    /// A line that both changed; `None` where one of them deleted it.
    Choice {
        /// As the first text has it.
        first: Option<String>,
        /// As the second text has it.
        second: Option<String>,
    },
}

/// The lines of the merged text, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merged(pub Vec<Part>);

impl Merged {
    /// The text, if there is nothing to choose.
    pub fn text(&self) -> Option<String> {
        let lines = self.0.iter().map(|part| match part {
            Part::Line(line) => Some(line.as_str()),
            Part::Choice { .. } => None,
        });
        Some(lines.collect::<Option<Vec<_>>>()?.join("\n"))
    }
}

/// Puts two texts together that were both made from `base`. Lines that both added at the
/// same place are all kept, those of `first` before those of `second`; let it be the one
/// with the lower version, so that every computer comes to the same text. Where both
/// replaced some of the same lines, what each wrote is to be chosen, so that all of one
/// side's choices give what that side wrote there.
pub fn merge(base: &str, first: &str, second: &str) -> Result<Merged, SyntaxError> {
    put_together(base, first, second, true)
}

/// As [`merge`], but what one side wrote beyond the other in a replaced place is kept as
/// a plain line. For laying an edit over a text, where nothing may go without being seen.
pub fn overlay(base: &str, first: &str, second: &str) -> Result<Merged, SyntaxError> {
    put_together(base, first, second, false)
}

fn put_together(base: &str, first: &str, second: &str, ask: bool) -> Result<Merged, SyntaxError> {
    let base = Lines::of(base)?;
    let mut sides = [
        Side::of(&base, Lines::of(first)?),
        Side::of(&base, Lines::of(second)?),
    ];
    let (replaced, contested) = replaced(&base.text, &mut sides);
    let mut parts = Vec::new();
    for at in 0..=base.text.len() {
        let [first, second] = [0, 1].map(|which| added(&base, &sides, which, at));
        // What both added in the same way, such as a line pasted by both, is there once.
        let same = |(a, b): &(&New, &New)| a.origin == b.origin && a.part == b.part;
        let start = first.iter().zip(&second).take_while(same).count();
        let ends = first.iter().rev().zip(second.iter().rev());
        let most = first.len().min(second.len()) - start;
        let end = ends.take_while(same).count().min(most);
        let (here, tail) = first.split_at(first.len() - end);
        let (same, here) = here.split_at(start);
        parts.extend(same.iter().map(|new| new.part.clone()));
        let own = second.get(start..second.len() - end).unwrap_or_default();
        // Where both replaced some of the same lines, the n-th new line of each stands
        // in place of the same one.
        let instead = replaced.get(at) == Some(&true);
        let fresh = |news: &[New]| news.iter().filter(|new| new.fresh()).count();
        let both = if instead {
            fresh(here).min(fresh(own))
        } else {
            0
        };
        let [ours, theirs] = contested
            .each_ref()
            .map(|places| ask && places.get(at) == Some(&true));
        let mut others = own.iter().filter(|new| new.fresh()).take(both).peekable();
        for new in here {
            let other = others.next_if(|_| new.fresh());
            parts.push(match (&new.part, other.map(|other| &other.part)) {
                (Part::Line(first), Some(Part::Line(second))) if first != second => Part::Choice {
                    first: Some(first.clone()),
                    second: Some(second.clone()),
                },
                (Part::Line(line), None) if new.fresh() && ours => Part::Choice {
                    first: Some(line.clone()),
                    second: None,
                },
                (part, _) => part.clone(),
            });
        }
        let mut paired = both;
        parts.extend(own.iter().filter_map(|new| {
            if new.fresh() && paired > 0 {
                paired -= 1;
                return None;
            }
            if let (true, true, Part::Line(line)) = (new.fresh(), theirs, &new.part) {
                return Some(Part::Choice {
                    first: None,
                    second: Some(line.clone()),
                });
            }
            (!new.twice).then(|| new.part.clone())
        }));
        parts.extend(tail.iter().map(|new| new.part.clone()));
        let stays = |side: &Side| side.moved.get(at).is_some_and(Option::is_none);
        if at < base.text.len() && sides.iter().all(stays) {
            parts.extend(combined(&base, &sides, at));
        }
    }
    Ok(Merged(parts))
}

/// Where both wrote something in place of some of the same lines, puts what they wrote at
/// one place, and says which places those are, and for each side the places where it has
/// lines that replaced some that the other replaced or changed.
fn replaced(base: &[String], sides: &mut [Side; 2]) -> (Vec<bool>, [Vec<bool>; 2]) {
    let [first, second] = sides;
    let lines = base.len();
    let mut instead = vec![false; lines + 1];
    // For each line the gap of the first one that took it out.
    let mut taken = vec![None; lines];
    for (number, gap) in first.gaps.iter().enumerate() {
        for old in &gap.gone {
            if let Some(place) = taken.get_mut(*old) {
                *place = Some(number);
            }
        }
    }
    // Where the new lines of each gap are.
    let starts = |side: &Side| side.gaps.iter().map(|gap| gap.start).collect::<Vec<_>>();
    let mut places = [starts(first), starts(second)];
    let mut shared = places.each_ref().map(|places| vec![false; places.len()]);
    let [ours, theirs] = &mut shared;
    for (gap, theirs) in second.gaps.iter().zip(theirs) {
        for number in gap.gone.iter().filter_map(|old| *taken.get(*old)?) {
            if let Some(ours) = ours.get_mut(number) {
                (*ours, *theirs) = (true, true);
            }
        }
    }
    // A line that the other one kept, but changed, was also written over by both.
    for (which, (side, other)) in [(&*first, &*second), (&*second, &*first)]
        .into_iter()
        .enumerate()
    {
        let changed = |old: &usize| {
            let made = other.made(*old);
            made.is_some() && made != base.get(*old)
        };
        let gaps = shared.get_mut(which).into_iter().flatten();
        for (gap, shared) in side.gaps.iter().zip(gaps) {
            *shared |= gap.gone.iter().any(changed);
        }
    }
    // Each gap has one partner at most, the earliest it can have. Neither the gaps of the
    // first nor those of the second cross, so it does not matter which side is asked.
    let mut free = vec![true; first.gaps.len()];
    for (own, gap) in second.gaps.iter().enumerate() {
        let mut numbers = gap.gone.iter().filter_map(|old| *taken.get(*old)?);
        let Some(number) = numbers.find(|number| free.get(*number) == Some(&true)) else {
            continue;
        };
        let Some(other) = first.gaps.get(number) else {
            continue;
        };
        if let Some(free) = free.get_mut(number) {
            *free = false;
        }
        // The later start is inside the gap that starts earlier, as both took out a line
        // from there on, so the side that starts earlier has nothing there yet.
        let (early, late) = (other.start.min(gap.start), other.start.max(gap.start));
        let (added, which, moving) = if other.start < gap.start {
            (&mut first.added, 0, number)
        } else {
            (&mut second.added, 1, own)
        };
        if early < late {
            let place = places.get_mut(which).and_then(|p| p.get_mut(moving));
            if let Some(place) = place {
                *place = late;
            }
            let news = added.get_mut(early).map(std::mem::take);
            if let (Some(news), Some(place)) = (news, added.get_mut(late)) {
                place.extend(news);
            }
        }
        if let Some(place) = instead.get_mut(late) {
            *place = true;
        }
    }
    let contested = [0, 1].map(|which| {
        let mut contested = vec![false; lines + 1];
        let gaps = places.get(which).into_iter().zip(shared.get(which));
        for (place, shared) in gaps.flat_map(|(places, shared)| places.iter().zip(shared)) {
            if let (true, Some(contested)) = (*shared, contested.get_mut(*place)) {
                *contested = true;
            }
        }
        contested
    });
    (instead, contested)
}

/// How many lines `other` has that `text` does not, and the other way round. A line that
/// was changed counts for both.
pub fn compare(text: &str, other: &str) -> Result<(usize, usize), SyntaxError> {
    let base = Lines::of(text)?;
    let side = Side::of(&base, Lines::of(other)?);
    let new = side.added.iter().map(Vec::len).sum::<usize>() - side.origin.len();
    let made = base.text.iter().enumerate();
    let made = made.map(|(at, line)| side.made(at).map(|made| made == line));
    let (gone, changed) = made.fold((0, 0), |(gone, changed), made| match made {
        None => (gone + 1, changed),
        Some(same) => (gone, changed + usize::from(!same)),
    });
    Ok((new + changed, gone + changed))
}

/// A text by its lines and the names that only one line has.
struct Lines {
    text: Vec<String>,
    names: Vec<Option<Anchor>>,
    /// Every name, also those on more than one line.
    named: HashSet<Anchor>,
}

impl Lines {
    fn parts(&self) -> (&[String], &[Option<Anchor>], &HashSet<Anchor>) {
        (&self.text, &self.names, &self.named)
    }

    fn of(text: &str) -> Result<Lines, SyntaxError> {
        let document = Document::parse(text.to_string())?;
        let lines = document.lines().iter();
        let mut names: Vec<_> = lines.map(|line| line.fields().anchor).collect();
        let mut count: HashMap<Anchor, usize> = HashMap::new();
        for name in names.iter().flatten() {
            *count.entry(*name).or_default() += 1;
        }
        for name in &mut names {
            *name = name.filter(|name| count.get(name) == Some(&1));
        }
        Ok(Lines {
            text: text.split('\n').map(String::from).collect(),
            names,
            named: count.into_keys().collect(),
        })
    }
}

/// What one text did to the lines of the base.
struct Side {
    lines: Lines,
    /// For each line of the base the one that it became, if it is still there.
    became: Vec<Option<usize>>,
    /// The same if it went to another place.
    moved: Vec<Option<usize>>,
    /// The new lines before each line of the base, and after the last one.
    added: Vec<Vec<usize>>,
    /// For each line the one of the base that moved there.
    origin: HashMap<usize, usize>,
    /// Where it wrote something in place of lines of the base, in order.
    gaps: Vec<Gap>,
}

/// Lines of the base between two that stayed, of which some are nowhere any more, with
/// new lines written there.
struct Gap {
    /// The line of the base before which the new lines are.
    start: usize,
    /// Those that are nowhere any more: one moved elsewhere was not replaced.
    gone: Vec<usize>,
}

impl Side {
    fn of(base: &Lines, lines: Lines) -> Side {
        let mut became = vec![None; base.text.len()];
        let mut added = vec![Vec::new(); base.text.len() + 1];
        let mut from = (0, 0);
        let end = (base.text.len(), lines.text.len());
        let pairs = align::align(base.parts(), lines.parts());
        let mut between = Vec::new();
        for (old, new) in pairs.into_iter().chain([end]) {
            if let Some(room) = added.get_mut(from.0) {
                room.extend(from.1..new);
            }
            between.push((from.0..old, from.1..new));
            if let Some(place) = became.get_mut(old) {
                *place = Some(new);
            }
            from = (old + 1, new + 1);
        }
        let news = lines.names.iter().enumerate();
        let news: HashMap<Anchor, usize> = news.filter_map(|(n, a)| Some(((*a)?, n))).collect();
        let moved = base.names.iter().zip(&became).map(|(name, became)| {
            let gone = name.filter(|_| became.is_none())?;
            news.get(&gone).copied()
        });
        let moved: Vec<Option<usize>> = moved.collect();
        let origin = moved.iter().enumerate();
        let origin = origin.filter_map(|(old, new)| Some(((*new)?, old)));
        let origin: HashMap<usize, usize> = origin.collect();
        let gaps = between.into_iter().filter_map(|(old, mut new)| {
            new.any(|new| !origin.contains_key(&new)).then_some(())?;
            let start = old.start;
            let gone = old.filter(|old| moved.get(*old) == Some(&None));
            let gone: Vec<usize> = gone.collect();
            (!gone.is_empty()).then_some(Gap { start, gone })
        });
        Side {
            gaps: gaps.collect(),
            origin,
            lines,
            became,
            moved,
            added,
        }
    }

    /// What it made of a line of the base.
    fn made(&self, old: usize) -> Option<&String> {
        let here = self.became.get(old).copied().flatten();
        let new = here.or(self.moved.get(old).copied().flatten())?;
        self.lines.text.get(new)
    }
}

/// A piece that one side has where the base has none.
struct New {
    part: Part,
    /// The line of the base that moved here; `None` if it was written.
    origin: Option<usize>,
    /// Whether both moved it, and the first one said where to.
    twice: bool,
}

impl New {
    fn fresh(&self) -> bool {
        self.origin.is_none()
    }
}

/// What one side has before a line of the base that is not from there: its new lines,
/// and those that it moved there.
fn added(base: &Lines, sides: &[Side; 2], which: usize, at: usize) -> Vec<New> {
    let [first, second] = sides;
    let side = if which == 0 { first } else { second };
    let news = side.added.get(at).into_iter().flatten();
    let news = news.filter_map(|new| match side.origin.get(new) {
        None => Some(New {
            part: Part::Line(side.lines.text.get(*new)?.clone()),
            origin: None,
            twice: false,
        }),
        Some(old) => Some(New {
            part: combined(base, sides, *old)?,
            origin: Some(*old),
            twice: which == 1 && first.moved.get(*old).is_some_and(Option::is_some),
        }),
    });
    news.collect()
}

/// What becomes of one line of the base.
fn combined(base: &Lines, [first, second]: &[Side; 2], at: usize) -> Option<Part> {
    let old = base.text.get(at);
    let (first, second) = (first.made(at), second.made(at));
    let one = if first == old || first == second {
        second
    } else if second == old {
        first
    } else {
        return Some(Part::Choice {
            first: first.cloned(),
            second: second.cloned(),
        });
    };
    one.cloned().map(Part::Line)
}
