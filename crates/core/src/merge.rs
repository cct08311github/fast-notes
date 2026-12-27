//! Two texts that were made from the same one, put together line by line
//! (`docs/team.md` §6). Only what both changed in different ways is left for a person to
//! choose from. The outcome depends on nothing but the three texts and their order.

use std::collections::HashMap;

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
/// with the lower version, so that every computer comes to the same text.
pub fn merge(base: &str, first: &str, second: &str) -> Result<Merged, SyntaxError> {
    let base = Lines::of(base)?;
    let sides = [
        Side::of(&base, Lines::of(first)?),
        Side::of(&base, Lines::of(second)?),
    ];
    let mut parts = Vec::new();
    for at in 0..=base.text.len() {
        let [first, second] = [0, 1].map(|which| added(&base, &sides, which, at));
        // What both added in the same way, such as a line pasted by both, is there once.
        let same = |(a, b): &(&New, &New)| a.part == b.part;
        let start = first.iter().zip(&second).take_while(same).count();
        let ends = first.iter().rev().zip(second.iter().rev());
        let most = first.len().min(second.len()) - start;
        let end = ends.take_while(same).count().min(most);
        let (here, tail) = first.split_at(first.len() - end);
        let (same, here) = here.split_at(start);
        parts.extend(same.iter().map(|new| new.part.clone()));
        let own = second.get(start..second.len() - end).unwrap_or_default();
        // Where both took out the line that was here, the n-th new line of each stands
        // in place of the same one.
        let gone = |side: &Side| at < base.text.len() && side.made(at).is_none();
        let instead = sides.iter().all(gone);
        let fresh = |news: &[New]| news.iter().filter(|new| new.fresh).count();
        let both = if instead {
            fresh(here).min(fresh(own))
        } else {
            0
        };
        let mut others = own.iter().filter(|new| new.fresh).take(both).peekable();
        for new in here {
            let other = others.next_if(|_| new.fresh);
            parts.push(match (&new.part, other.map(|other| &other.part)) {
                (Part::Line(first), Some(Part::Line(second))) => Part::Choice {
                    first: Some(first.clone()),
                    second: Some(second.clone()),
                },
                (part, _) => part.clone(),
            });
        }
        let mut paired = both;
        parts.extend(own.iter().filter_map(|new| {
            if new.fresh && paired > 0 {
                paired -= 1;
                return None;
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
}

impl Lines {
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
}

impl Side {
    fn of(base: &Lines, lines: Lines) -> Side {
        let mut became = vec![None; base.text.len()];
        let mut added = vec![Vec::new(); base.text.len() + 1];
        let mut from = (0, 0);
        let end = (base.text.len(), lines.text.len());
        let pairs = align::align((&base.text, &base.names), (&lines.text, &lines.names));
        for (old, new) in pairs.into_iter().chain([end]) {
            if let Some(room) = added.get_mut(from.0) {
                room.extend(from.1..new);
            }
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
        Side {
            origin: origin.collect(),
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
    /// Whether it was not moved here but written.
    fresh: bool,
    /// Whether both moved it, and the first one said where to.
    twice: bool,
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
            fresh: true,
            twice: false,
        }),
        Some(old) => Some(New {
            part: combined(base, sides, *old)?,
            fresh: false,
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
