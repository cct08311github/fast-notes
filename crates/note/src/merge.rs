//! What several states of an object come to, that people made at the same time
//! (`docs/team.md` §6). It depends on nothing but the states and their order, so that
//! every computer shows the same.

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::merge::{merge, overlay, Merged, Part};
use fastnotes_core::syntax::Document;
use fastnotes_work::query::by_deadline;
use fastnotes_work::{NoteKind, NoteWork};

use crate::{Note, Object};

/// What a person has to choose. Until then something is shown for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Open {
    /// There are lines that both changed; see [`Joined::parts`].
    Lines,
    /// Both gave it another title.
    Title,
    /// Both made it another kind of note, or changed what belongs to that.
    Kind,
    /// Someone deleted it, and someone else changed it. The change is shown.
    Deleted,
    /// Nothing but one of the states as a whole can be chosen.
    Whole,
}

/// What is shown of an object that has several states.
#[derive(Clone, PartialEq, Eq)]
pub struct Joined {
    /// `None` if it is deleted.
    pub object: Option<Object>,
    /// What is to be chosen; nothing if all that is in the states is in this one.
    pub open: Vec<Open>,
    /// The lines of the text, if two notes were merged.
    pub parts: Vec<Part>,
}

/// Without what is in it.
impl std::fmt::Debug for Joined {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Joined({:?}, {} parts)", self.open, self.parts.len())
    }
}

/// From which of two states that is taken what someone has to choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// The first one.
    First,
    /// The second one.
    Second,
    /// The lines of both, one after the other, and the rest from the first one.
    Both,
}

impl Joined {
    /// The note with all that both changed taken from there, and with everything that only
    /// one of them changed. Nothing if it can only be one of the states as a whole, or if
    /// there are no lines to take from both.
    pub fn settle(&self, states: &[Option<&Object>], pick: Pick) -> Option<Object> {
        let [Some(Object::Note(_)), Some(Object::Note(second))] = states else {
            return None;
        };
        let whole = |open: &Open| matches!(open, Open::Deleted | Open::Whole);
        if self.open.is_empty()
            || self.open.iter().any(whole)
            || pick == Pick::Both && !self.open.contains(&Open::Lines)
        {
            return None;
        }
        let Some(Object::Note(note)) = &self.object else {
            return None;
        };
        let mut note = note.clone();
        let lines = self.parts.iter().flat_map(|part| match (part, pick) {
            (Part::Line(line), _) => [Some(line), None],
            (Part::Choice { first, .. }, Pick::First) => [first.as_ref(), None],
            (Part::Choice { second, .. }, Pick::Second) => [second.as_ref(), None],
            (Part::Choice { first, second }, Pick::Both) => [first.as_ref(), second.as_ref()],
        });
        note.text = lines
            .flatten()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        // What is shown has those of the first.
        if pick == Pick::Second && self.open.contains(&Open::Title) {
            note.title.clone_from(&second.title);
        }
        if pick == Pick::Second && self.open.contains(&Open::Kind) {
            note.kind.clone_from(&second.kind);
        }
        let fits = note.fits() && Document::parse(note.text.clone()).is_ok();
        fits.then_some(Object::Note(note))
    }
}

/// Puts states together. `base` is what two of them were made from, if that is known.
pub fn join(base: Option<&Object>, states: &[Option<&Object>]) -> Joined {
    let whole = |object: Option<&Object>, open: &[Open]| Joined {
        object: object.cloned(),
        open: open.to_vec(),
        parts: Vec::new(),
    };
    let Some((first, rest)) = states.split_first() else {
        return whole(None, &[]);
    };
    if rest.iter().all(|other| other == first) {
        return whole(*first, &[]);
    }
    if let (Some(base), [second]) = (base, rest) {
        // Who changed nothing has nothing to say.
        if *second == Some(base) {
            return whole(*first, &[]);
        }
        if *first == Some(base) {
            return whole(*second, &[]);
        }
        match (first, second, base) {
            (Some(changed), None, _) | (None, Some(changed), _) => {
                return whole(Some(changed), &[Open::Deleted]);
            }
            (Some(Object::Note(a)), Some(Object::Note(b)), Object::Note(base)) => {
                if let Some(joined) = join_notes(base, a, b) {
                    return joined;
                }
            }
            _ => {}
        }
    }
    // Something to read is worth more than that it went elsewhere or is gone.
    let rank = |object: &Object| match object {
        Object::Merged { .. } => 1,
        _ => 0,
    };
    let there = states.iter().flatten().copied();
    whole(there.min_by_key(|object| rank(object)), &[Open::Whole])
}

/// `None` if what comes out is longer than a note may be.
fn join_notes(base: &Note, a: &Note, b: &Note) -> Option<Joined> {
    put_together(
        merge(&base.text, &a.text, &b.text).ok()?,
        base,
        a,
        b,
        preferred,
    )
}

/// What the user did to make `new` of `shown`, done to their own state of the note.
/// Where both differ from `shown`, `new` is taken. `None` if that cannot be a note.
pub(crate) fn redone(shown: &Note, new: &Note, own: &Note) -> Option<Note> {
    if own == shown {
        return Some(new.clone());
    }
    if new == shown {
        return Some(own.clone());
    }
    let merged = overlay(&shown.text, &new.text, &own.text).ok()?;
    match put_together(merged, shown, new, own, |new, _| new)?.object {
        Some(Object::Note(note)) => Some(*note),
        _ => None,
    }
}

/// Which of two lines that both changed is in the result; `None` if it is not there.
type Taken = for<'a> fn(Option<&'a str>, Option<&'a str>) -> Option<&'a str>;

/// The rest of the notes, with the text that their texts came to.
fn put_together(merged: Merged, base: &Note, a: &Note, b: &Note, taken: Taken) -> Option<Joined> {
    let lines = merged.0.iter().filter_map(|part| match part {
        Part::Line(line) => Some(line.as_str()),
        Part::Choice { first, second } => taken(first.as_deref(), second.as_deref()),
    });
    let mut open = Vec::new();
    if merged.text().is_none() {
        open.push(Open::Lines);
    }
    let mut note = Note {
        text: lines.collect::<Vec<_>>().join("\n"),
        tags: together(&base.tags, &a.tags, &b.tags, |tag| *tag),
        files: together(&base.files, &a.files, &b.files, |file| file.id),
        aliases: together(&base.aliases, &a.aliases, &b.aliases, String::clone),
        // Nobody can have changed these in two ways, or it does not matter.
        sensitive: either(&base.sensitive, &a.sensitive, &b.sensitive).0,
        origin: either(&base.origin, &a.origin, &b.origin).0,
        origin_note: either(&base.origin_note, &a.origin_note, &b.origin_note).0,
        created_ms: either(&base.created_ms, &a.created_ms, &b.created_ms).0,
        ..Note::new(0)
    };
    let (title, both) = either(&base.title, &a.title, &b.title);
    note.title = title;
    if both {
        open.push(Open::Title);
    }
    let (kind, both) = either(&base.kind, &a.kind, &b.kind);
    note.kind = kind;
    if both {
        open.push(Open::Kind);
    }
    let fits = note.fits() && Document::parse(note.text.clone()).is_ok();
    fits.then(|| Joined {
        object: Some(Object::Note(Box::new(note))),
        open,
        parts: merged.0,
    })
}

/// The one that changed, and whether both did, in which case it is the first.
fn either<T: Clone + PartialEq>(base: &T, a: &T, b: &T) -> (T, bool) {
    if a == base {
        (b.clone(), false)
    } else {
        (a.clone(), b != base && a != b)
    }
}

/// What is in a list after both changes: only what someone took out is not there. Things
/// with the same key are the same.
fn together<T: Clone + PartialEq, K: PartialEq>(
    base: &[T],
    a: &[T],
    b: &[T],
    key: impl Fn(&T) -> K,
) -> Vec<T> {
    let find = |list: &[T], thing: &T| {
        let at = list.iter().position(|other| key(other) == key(thing));
        at.and_then(|at| list.get(at).cloned())
    };
    let ours = a
        .iter()
        .filter_map(|thing| match (find(base, thing), find(b, thing)) {
            (Some(_), None) => None,
            (Some(base), Some(other)) => Some(either(&base, thing, &other).0),
            (None, _) => Some(thing.clone()),
        });
    let new = |thing: &&T| find(base, thing).is_none() && find(a, thing).is_none();
    ours.chain(b.iter().filter(new).cloned()).collect()
}

/// Which of two lines is shown until someone chooses: the one that leaves more to do.
pub fn preferred<'a>(first: Option<&'a str>, second: Option<&'a str>) -> Option<&'a str> {
    let (Some(a), Some(b)) = (first, second) else {
        return first.or(second);
    };
    match (urgency(a), urgency(b)) {
        (Some(a), Some(b)) if b < a => second,
        (None, Some(_)) => second,
        _ => first,
    }
}

/// Less for what has to be done earlier; `None` if the line is no task.
fn urgency(line: &str) -> Option<(bool, (bool, Option<Date>))> {
    let document = Document::parse(line.trim_start().into()).ok()?;
    let work = NoteWork::read(Id([0; 16]), NoteKind::Plain, "", &document);
    let task = work.tasks.first()?;
    Some((task.done, by_deadline(task.due)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::File;

    fn note(text: &str) -> Note {
        Note {
            title: "a".into(),
            text: text.into(),
            ..Note::new(1)
        }
    }

    fn object(note: &Note) -> Object {
        Object::Note(Box::new(note.clone()))
    }

    fn joined(base: &Note, a: &Note, b: &Note) -> (Note, Vec<Open>) {
        let [base, a, b] = [base, a, b].map(object);
        let joined = join(Some(&base), &[Some(&a), Some(&b)]);
        match joined.object {
            Some(Object::Note(note)) => (*note, joined.open),
            _ => unreachable!(),
        }
    }

    #[test]
    fn what_each_changed_is_there() {
        let mut base = note("- [ ] 甲 ^a\n- [ ] 乙 ^b\n");
        let file = |id: u8, name: &str| File {
            id: Id([id; 16]),
            len: 1,
            name: name.into(),
        };
        base.tags = vec![Id([1; 16]), Id([2; 16])];
        base.files = vec![file(1, "x"), file(2, "y")];
        let mut a = base.clone();
        a.text = base.text.replace("甲", "甲一");
        a.tags = vec![Id([2; 16]), Id([3; 16])];
        a.files = vec![file(1, "z"), file(2, "y")];
        a.sensitive = true;
        let mut b = base.clone();
        b.text = base.text.replace("[ ] 乙", "[x] 乙");
        b.title = "b".into();
        b.tags.push(Id([4; 16]));
        b.files = vec![file(1, "x"), file(3, "w")];
        let (both, open) = joined(&base, &a, &b);
        assert!(open.is_empty());
        assert_eq!(both.text, "- [ ] 甲一 ^a\n- [x] 乙 ^b\n");
        assert_eq!((both.title.as_str(), both.sensitive), ("b", true));
        assert_eq!(both.tags, [2, 3, 4].map(|id| Id([id; 16])));
        assert_eq!(both.files, [file(1, "z"), file(3, "w")]);
    }

    #[test]
    fn what_both_changed_is_left_to_choose() {
        let base = note("- [ ] 甲 due:2026-12-30 ^a\n");
        let mut a = base.clone();
        a.text = base.text.replace("[ ]", "[x]");
        a.title = "b".into();
        let mut b = base.clone();
        b.text = base.text.replace("12-30", "12-31");
        b.title = "c".into();
        for (first, second) in [(&a, &b), (&b, &a)] {
            let (both, open) = joined(&base, first, second);
            assert_eq!(open, [Open::Lines, Open::Title]);
            // The task counts as not done yet, whoever is first.
            assert_eq!((&both.text, &both.title), (&b.text, &first.title));
        }
        // The earlier day of two.
        let early = note("- [ ] 甲 due:2026-12-01 ^a\n");
        assert_eq!(joined(&base, &b, &early).0.text, early.text);
        // The same change is none.
        assert_eq!(joined(&base, &a, &a), (a.clone(), vec![]));
        assert_eq!(joined(&base, &a, &base), (a.clone(), vec![]));
        assert_eq!(joined(&base, &base, &a), (a, vec![]));
    }

    #[test]
    fn a_change_is_worth_more_than_deleting() {
        let [base, changed] = [note("a"), note("b")].map(|note| object(&note));
        let into = Object::Merged { into: Id([1; 16]) };
        let both = |a, b| {
            let joined = join(Some(&base), &[a, b]);
            (joined.object, joined.open)
        };
        let kept = (Some(changed.clone()), vec![Open::Deleted]);
        assert_eq!(both(None, Some(&changed)), kept);
        assert_eq!(both(Some(&changed), None), kept);
        assert_eq!(both(None, Some(&base)), (None, vec![]));
        assert_eq!(both(None, None), (None, vec![]));
        let whole = (Some(changed.clone()), vec![Open::Whole]);
        assert_eq!(both(Some(&into), Some(&changed)), whole);
        // Without a common state, or with more than two.
        let states = [None, Some(&into), Some(&changed), Some(&base)];
        let joined = join(None, &states);
        assert_eq!((joined.object, joined.open), whole);
        assert_eq!(join(None, &[None, None]).open, []);
    }

    #[test]
    fn a_note_that_would_be_too_long_is_not_made() {
        let base = note("");
        let half = |c: &str| note(&format!("{c}\n").repeat(15_000));
        let [base, a, b] = [&base, &half("x"), &half("y")].map(object);
        let joined = join(Some(&base), &[Some(&a), Some(&b)]);
        assert_eq!((joined.object, joined.open), (Some(a), vec![Open::Whole]));
    }
}
