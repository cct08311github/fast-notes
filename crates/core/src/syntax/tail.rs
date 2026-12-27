//! Reading the fields off the end of a line, from right to left.
//!
//! Each field is tried once, in the reverse of the written order. A word that
//! no remaining field takes therefore ends the reading.

use super::fields::Fields;
use super::line::State;
use super::values::{person, Anchor, Due, Limit, LogKind, LogText, Percent, Repeat, Value};
use crate::date::Date;

/// The fields if there is any, where the content ends and where they start.
pub(super) type Split = (Option<Box<Fields>>, usize, usize);

/// The part of a line that is not yet read as fields.
struct Tail<'a> {
    rest: &'a str,
    /// Position of the leftmost field so far.
    start: usize,
}

impl Tail<'_> {
    /// Makes the field that starts at `at` the leftmost one.
    fn cut(&mut self, at: usize) {
        self.start = at;
        // The space before the field goes with it.
        self.rest = self.rest.get(..at.saturating_sub(1)).unwrap_or_default();
    }

    /// Removes the last word if it is `prefix` followed by a value.
    fn word<T>(&mut self, prefix: &str, read: impl Fn(&str) -> Option<T>) -> Option<T> {
        let at = self.rest.rfind(' ').map_or(0, |space| space + 1);
        let value = read(self.rest.get(at..)?.strip_prefix(prefix)?)?;
        self.cut(at);
        Some(value)
    }

    /// Removes `to:"…"`, which may hold spaces.
    fn quoted(&mut self) -> Option<LogText> {
        let inner = self.rest.strip_suffix('"')?;
        let open = opening_quote(inner)?;
        let head = inner.get(..open)?.strip_suffix("to:")?;
        if !(head.is_empty() || head.ends_with(' ')) {
            return None;
        }
        let text = LogText::new(&unescape(inner.get(open + 1..)?)?)?;
        self.cut(head.len());
        Some(text)
    }
}

/// The last quote that no backslash escapes. Every byte is looked at once.
fn opening_quote(text: &str) -> Option<usize> {
    let mut end = text.len();
    loop {
        let at = text.get(..end)?.rfind('"')?;
        let before = text.get(..at)?;
        let slashes = before.len() - before.trim_end_matches('\\').len();
        if slashes % 2 == 0 {
            return Some(at);
        }
        end = at - slashes;
    }
}

/// Refuses all but `\"` and `\\`, so that each text has one written form.
fn unescape(body: &str) -> Option<String> {
    let mut text = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        text.push(match c {
            '\\' => chars.next().filter(|next| matches!(next, '"' | '\\'))?,
            '"' => return None,
            _ => c,
        });
    }
    Some(text)
}

/// Takes the fields that a line with `state` can have off the end of `text`.
/// Returns them with the length of the remaining content and the position of
/// the first field; a separating space lies between the two, if any.
pub(super) fn split(text: &str, state: Option<State>) -> Split {
    let mut tail = Tail {
        rest: text,
        start: text.len(),
    };
    let mut fields = Fields {
        anchor: tail.word("^", Anchor::parse),
        ..Fields::default()
    };
    if state == Some(State::Log) {
        fields.until = tail.word("until:", Value::parse);
        fields.from = tail.word("from:", Value::parse);
        fields.progress = tail.word("pct:", Percent::parse);
        fields.to = tail.quoted();
    }
    if state.is_some() {
        fields.by = tail.word("by:", person);
    }
    if matches!(state, Some(State::Log | State::Milestone)) {
        fields.on = tail.word("on:", Date::parse);
    }
    match state {
        Some(State::Log) => fields.kind = tail.word("k:", LogKind::parse),
        Some(State::Decision) => fields.replaces = tail.word("replaces:^", Anchor::parse),
        Some(State::Done) => {
            fields.done = tail.word("done:", Date::parse);
            task(&mut tail, &mut fields);
        }
        Some(State::Todo) => task(&mut tail, &mut fields),
        _ => {}
    }
    let found = (tail.start < text.len()).then(|| Box::new(fields));
    (found, tail.rest.len(), tail.start)
}

/// The fields that open and finished tasks share.
fn task(tail: &mut Tail, fields: &mut Fields) {
    fields.repeat = tail.word("rep:", Repeat::parse);
    fields.focus = tail.word("focus:", person);
    fields.project = tail.word("proj:", person);
    fields.limit = tail.word("limit:", Limit::parse);
    fields.due = tail.word("due:", Due::parse);
    fields.assignee = tail.word("@", person);
}
