//! Bringing in text from elsewhere without letting it act as syntax.
//!
//! Outside code the text is escaped. Inside a code block or code span nothing
//! may be escaped, so it goes in as it is. Escaping cannot cover everything: a
//! fence or backtick ends the code, and text around the insertion can complete
//! what was pasted.
//! The result is therefore checked, and taken back if it is not harmless.

use std::collections::HashMap;
use std::ops::Range;

use fastnotes_core::syntax::{escape, Document, Fields, InlineKind, Line, LineKind};

use crate::stops::{is_atom, line_of};
use crate::{normalise, replace, Change, Editor, EditorError};

impl Editor {
    /// Inserts text from elsewhere over the selection. It shows as itself and
    /// forms no mark, format or field; into code it goes unchanged.
    /// Refused where that cannot be kept: when it would complete a mark or field
    /// together with its surroundings, or end or split code. An empty
    /// text does nothing.
    pub fn paste(&mut self, text: &str) -> Result<Change, EditorError> {
        self.idle()?;
        if text.is_empty() {
            return Ok(Change::default());
        }
        let range = self.selection.range();
        let lines = self.document.lines();
        let first = line_of(&self.document, range.start);
        let last = line_of(&self.document, range.end);
        let (Some(line), Some(end_line)) = (lines.get(first), lines.get(last)) else {
            return Err(EditorError::BadRange);
        };
        let before = first.checked_sub(1).and_then(|n| lines.get(n));
        let in_block = before.is_some_and(|line| line.open_fence() > 0);
        // A fence line past its start takes text unchanged too: it is not parsed.
        let block = in_block || (line.kind == LineKind::Fence && range.start > line.start);
        // Strictly inside a code span of an ordinary line.
        let span = !block && code_spans(line).any(|s| s.start < range.start && range.start < s.end);
        let raw = block || span;
        let new = match raw {
            true => normalise(text),
            false => {
                let left = self.text().get(line.start..range.start);
                escape(left.unwrap_or_default(), text)
            }
        };
        // Lines behind the pasted region parse as before if this stays the same.
        let state = (last + 1 < lines.len()).then(|| end_line.open_fence());
        let fences = (
            line.kind == LineKind::Fence,
            end_line.kind == LineKind::Fence,
        );
        let mut known = links(&self.document, range.clone());
        let removed = self.text().get(range.clone()).unwrap_or_default();
        let removed = removed.to_string();

        let change = replace(&mut self.document, range.clone(), &new)?;

        let inserted = range.start..range.start + new.len();
        let lines = self.document.lines();
        let end = line_of(&self.document, inserted.end);
        let kept_state = state.is_none_or(|state| {
            let line = lines.get(end);
            line.is_some_and(|line| line.open_fence() == state)
        });
        // Raw text must stay code; only the fences that were there may remain.
        // Into a span, all of it has to stay in one span; escaped text must not
        // end up in one.
        let kept_span = match (span, lines.get(first)) {
            (true, Some(line)) => {
                code_spans(line).any(|s| s.start < inserted.start && inserted.end < s.end)
            }
            (false, _) if !raw && new.contains('`') => (first..=end)
                .filter_map(|number| lines.get(number))
                .filter(|line| line.kind != LineKind::Code)
                .flat_map(code_spans)
                .all(|s| s.end <= inserted.start || inserted.end <= s.start),
            _ => true,
        };
        let kept_code = !block
            || (first..=end).all(|number| {
                lines.get(number).is_some_and(|line| match line.kind {
                    LineKind::Code => true,
                    LineKind::Fence => (number == first && fences.0) || (number == end && fences.1),
                    _ => false,
                })
            });
        let harmless = links(&self.document, 0..0)
            .into_iter()
            .all(|(link, count)| known.remove(&link).unwrap_or(0) >= count);
        let error = match (kept_state && kept_code && kept_span, harmless) {
            (false, _) => EditorError::WouldBreakCode,
            (_, false) => EditorError::WouldCreateMark,
            _ => {
                self.record(range.start, removed, new, self.selection, None);
                return Ok(change);
            }
        };
        replace(&mut self.document, inserted, &removed)?;
        Err(error)
    }
}

/// The code spans of a line, as positions in the text.
fn code_spans(line: &Line) -> impl Iterator<Item = Range<usize>> + '_ {
    let spans = line
        .inlines
        .iter()
        .filter(|inline| inline.kind == InlineKind::Code);
    spans.map(|inline| {
        line.start + inline.range.start as usize..line.start + inline.range.end as usize
    })
}

/// The marks and fields as written, with how often each occurs. Marks touching
/// `replaced` do not count.
fn links(document: &Document, replaced: Range<usize>) -> HashMap<String, usize> {
    let mut found = HashMap::new();
    for line in document.lines() {
        for inline in &line.inlines {
            let start = line.start + inline.range.start as usize;
            let end = line.start + inline.range.end as usize;
            let touched = start < replaced.end && replaced.start < end;
            let mark = is_atom(&inline.kind) && inline.kind != InlineKind::Escape;
            if mark && !touched {
                let written = document.text().get(start..end).unwrap_or_default();
                *found.entry(written.to_string()).or_insert(0) += 1;
            }
        }
        // Named one by one, so that a new field cannot be forgotten here.
        let Fields {
            due,
            replaces,
            anchor,
        } = line.fields;
        let written = [
            due.map(|due| format!("due:{due}")),
            replaces.map(|block| format!("replaces:^{block}")),
            anchor.map(|block| format!("^{block}")),
        ];
        for field in written.into_iter().flatten() {
            *found.entry(field).or_insert(0) += 1;
        }
    }
    found
}
