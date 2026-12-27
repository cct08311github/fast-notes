//! The one replacement behind typing, deleting, pasting and input methods.
//!
//! The fields at the end of a line are protected: whatever replaces a selection,
//! they are written again behind what stays of their line. The result is one
//! contiguous replacement, so that it stays one step of the history.

use std::ops::Range;

use fastnotes_core::syntax::{Document, Line, LineKind};

use crate::stops::{content_end, line_of};
use crate::EditorError;

/// What to do to the text.
pub(crate) struct Splice {
    pub range: Range<usize>,
    pub text: String,
    /// Where the replaced selection now ends.
    pub caret: usize,
    /// The fields that were written again.
    pub fields: Vec<String>,
    /// Bytes at the end of `range` that were behind the selection.
    pub untouched: usize,
}

/// Plans replacing `range`, whose ends are stops, with `new`.
pub(crate) fn plan(
    document: &Document,
    range: Range<usize>,
    new: &str,
) -> Result<Splice, EditorError> {
    let lines = document.lines();
    let (first, last) = (line_of(document, range.start), line_of(document, range.end));
    let (Some(upper), Some(lower)) = (lines.get(first), lines.get(last)) else {
        return Err(EditorError::BadRange);
    };
    if range.is_empty() && moves_down(upper, range.start, new) {
        return Ok(Splice {
            range: upper.start..upper.start,
            text: new.to_string(),
            caret: range.start + new.len(),
            fields: upper.fields().written(),
            untouched: 0,
        });
    }
    let text = document.text();
    let head = text.get(upper.start..range.start);
    let suffix = text.get(range.end..content_end(lower).max(range.end));
    let (Some(head), Some(suffix)) = (head, suffix) else {
        return Err(EditorError::BadRange);
    };
    let broken = new.contains('\n');
    let full = format!("{head}{new}{suffix}");
    let (mut above, mut below) = match first == last {
        true => kept_in_line(upper, &range, &full, broken),
        false => kept_across(upper, lower, &range, broken),
    };
    // Fields brought to another line have to fit it.
    let merged = first != last;
    let in_code = first
        .checked_sub(1)
        .and_then(|n| lines.get(n))
        .is_some_and(|line| line.open_fence() > 0);
    if merged && in_code {
        above.clear();
        if !broken {
            below.clear();
        }
    }
    let (mut out, rest) = match full.split_once('\n') {
        Some((line, rest)) => {
            let fields = attach(line, &mut above, merged);
            (format!("{line}{fields}\n"), rest)
        }
        None => (String::new(), full.as_str()),
    };
    let (middle, end) = rest.split_at(rest.rfind('\n').map_or(0, |at| at + 1));
    let tail = attach(end, &mut below, merged);
    out.push_str(middle);
    out.push_str(end);
    out.push_str(&tail);
    let replacement = out.get(head.len()..).ok_or(EditorError::BadRange)?;
    let line_end = lower.range().end;
    above.append(&mut below);
    Ok(Splice {
        range: range.start..line_end,
        caret: range.start + replacement.len() - suffix.len() - tail.len(),
        text: replacement.to_string(),
        fields: above,
        untouched: line_end - range.end,
    })
}

/// A break at or before the content of a line with fields moves all of it down.
fn moves_down(line: &Line, at: usize, new: &str) -> bool {
    let breaks = !new.is_empty() && new.bytes().all(|b| b == b'\n');
    breaks && !line.fields().is_empty() && at <= line.start + line.content.start as usize
}

/// The fields of a line that start at or behind `at`; all of them unless the
/// caret is behind a field that was just typed.
fn behind(line: &Line, at: usize) -> Vec<String> {
    let mut fields = line.fields().written();
    if at > content_end(line) {
        let mut end = line.range().end;
        let mut count = 0;
        for field in fields.iter().rev() {
            let start = end.saturating_sub(field.len());
            if start < at {
                break;
            }
            count += 1;
            end = start.saturating_sub(1);
        }
        fields.drain(..fields.len() - count);
    }
    fields
}

/// Within one line the fields stay: on the upper half of a break. Lines put in
/// at the start of the content push the text down, and the fields go with it,
/// unless only the upper half can have them all.
fn kept_in_line(
    line: &Line,
    range: &Range<usize>,
    full: &str,
    broken: bool,
) -> (Vec<String>, Vec<String>) {
    let fields = behind(line, range.end);
    let at_start = range.start <= line.start + line.content.start as usize;
    let takes = |half: Option<&str>| {
        let half = half.unwrap_or_default();
        fields.iter().all(|field| fits(half, field))
    };
    let down = at_start && (takes(full.rsplit('\n').next()) || !takes(full.split('\n').next()));
    match broken && !down {
        true => (fields, Vec::new()),
        false => (Vec::new(), fields),
    }
}

/// Across lines: a line selected from its start, or to its content end, is gone
/// with its fields; a last line only if some of it is selected. Lines that become one take the upper fields, or else the
/// lower. Removing only a line break deletes neither line.
fn kept_across(
    upper: &Line,
    lower: &Line,
    range: &Range<usize>,
    broken: bool,
) -> (Vec<String>, Vec<String>) {
    let only_break = range.start == content_end(upper)
        && range.end == lower.start
        && upper.range().end + 1 == lower.start;
    let fields_if = |keep: bool, line: &Line| match keep || only_break {
        true => line.fields().written(),
        false => Vec::new(),
    };
    let above = fields_if(range.start != upper.start, upper);
    let whole = range.end == content_end(lower) && range.end > lower.start;
    let below = fields_if(!whole, lower);
    match (broken, above.is_empty()) {
        (true, _) => (above, below),
        (false, false) => (Vec::new(), above),
        (false, true) => (Vec::new(), below),
    }
}

/// What to write behind `line` for `fields`; those that do not fit a merged
/// line are dropped from the list.
fn attach(line: &str, fields: &mut Vec<String>, merged: bool) -> String {
    if fields.is_empty() {
        return String::new();
    }
    if merged {
        fields.retain(|field| fits(line, field));
        if fields.is_empty() {
            return String::new();
        }
    }
    let alone = Document::parse(line.to_string()).ok();
    let first = alone.as_ref().and_then(|document| document.lines().first());
    // No space is needed when nothing follows the line start marker.
    let marker = first.map_or(0, |line| line.content.start as usize);
    let space = if line.len() > marker { " " } else { "" };
    format!("{space}{}", fields.join(" "))
}

/// Whether a line that starts like `line` can have this field.
fn fits(line: &str, field: &str) -> bool {
    let alone = Document::parse(line.to_string()).ok();
    let takes_none = alone.is_some_and(|document| {
        let kind = document.lines().first().map(|l| l.kind);
        matches!(
            kind,
            Some(LineKind::TableRow | LineKind::Fence | LineKind::Rule)
        )
    });
    if takes_none {
        return false;
    }
    let both = Document::parse(format!("{line} {field}")).ok();
    both.is_some_and(|d| d.lines().first().is_some_and(|l| !l.fields().is_empty()))
}
