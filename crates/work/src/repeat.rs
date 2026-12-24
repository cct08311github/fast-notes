//! The next occurrence of a repeating task, `docs/work.md` section 4.
//!
//! Nothing here depends on who finishes it or on which day, so that two people
//! who finish the same task at once write the same line.

use fastnotes_core::syntax::{Anchor, Due, Fields, Line, Repeat};

/// Keeps these names apart from any other use of the hash.
const DOMAIN: &str = "fastnotes/v1/repeat";
/// The digits of RFC 4648 in lower case, which a line name may hold.
const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
/// 50 bits of the hash.
const NAME_LENGTH: u32 = 10;

/// What names a repeating task and where its dates count from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    /// The name of its line.
    pub anchor: Anchor,
    /// Its deadline before any change.
    pub original_due: Option<Due>,
}

/// The occurrence after a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Next {
    /// The name of its line.
    pub anchor: Anchor,
    /// Its deadline.
    pub due: Due,
}

/// The deadline one period after `due`. `origin_day` is the day of the month
/// the series started on.
pub fn next_due(due: Due, repeat: Repeat, origin_day: u8) -> Option<Due> {
    let months = match repeat {
        Repeat::Weekly => 0,
        Repeat::Monthly => 1,
        Repeat::Quarterly => 3,
        Repeat::Halfyearly => 6,
        Repeat::Yearly => 12,
    };
    match due {
        Due::Day(day) if months == 0 => day.add_days(7).map(Due::Day),
        Due::Day(day) => day.add_months(months, origin_day).map(Due::Day),
        Due::Month(month) if months > 0 => month.add_months(months).map(Due::Month),
        Due::Month(_) | Due::Undecided => None,
    }
}

/// The name of the line that follows a series `origin` with the deadline `due`.
pub fn next_anchor(origin: Anchor, due: Due) -> Option<Anchor> {
    if due == Due::Undecided {
        return None;
    }
    let input = format!("{DOMAIN}{origin}{due}");
    let hash = blake3::hash(input.as_bytes());
    let first = hash.as_bytes().first_chunk::<8>()?;
    let bits = u64::from_be_bytes(*first);
    let digit = |number: u32| {
        let index = (bits >> (59 - 5 * number)) & 31;
        BASE32.get(index as usize).copied().map(char::from)
    };
    let name: String = (0..NAME_LENGTH).filter_map(digit).collect();
    Anchor::parse(&name)
}

/// What follows `task`. `others` are the tasks of the same note, among which
/// the one the series started with is looked for.
pub fn next(task: &Rule, repeat: Repeat, others: &[Rule]) -> Option<Next> {
    let due = task.original_due?;
    let started = |other: &&Rule| {
        other.anchor != task.anchor && next_anchor(other.anchor, due) == Some(task.anchor)
    };
    let origin = others.iter().find(started).unwrap_or(task);
    let day = match (origin.original_due, due) {
        (Some(Due::Day(day)), _) | (_, Due::Day(day)) => day.day(),
        _ => 1,
    };
    let due = next_due(due, repeat, day)?;
    let anchor = next_anchor(origin.anchor, due)?;
    Some(Next { anchor, due })
}

/// The line of the next occurrence: the marker and words of `line`, which is a
/// task of `text`, with its lasting fields. The creator stays, so that the
/// line does not depend on who finished.
pub fn next_line(text: &str, line: &Line, next: &Next) -> String {
    let source = text.get(line.range()).unwrap_or_default();
    let fields = next_fields(line.fields(), next);
    let words = source.get(..line.content.end as usize).unwrap_or_default();
    let mut words = words.to_string();
    let state = words.get(..line.content.start as usize);
    if let Some(at) = state.and_then(|prefix| prefix.rfind("[x]")) {
        words.replace_range(at..at + 3, "[ ]");
    }
    with_fields(words, &fields)
}

/// The lasting fields of a task, as its next occurrence has them.
pub(crate) fn next_fields(fields: &Fields, next: &Next) -> Fields {
    Fields {
        due: Some(next.due),
        limit: None,
        done: None,
        anchor: Some(next.anchor),
        ..fields.clone()
    }
}

/// `words` with the fields behind them, one space apart.
pub(crate) fn with_fields(mut words: String, fields: &Fields) -> String {
    let written = fields.written().join(" ");
    if !written.is_empty() {
        if !words.is_empty() && !words.ends_with(' ') {
            words.push(' ');
        }
        words.push_str(&written);
    }
    words
}
