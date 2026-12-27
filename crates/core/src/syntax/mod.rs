//! The text of a note: a small line based dialect of Markdown, described in
//! `docs/note-syntax.md`.
//!
//! Lines are independent except for code fences, which is why an edit can
//! reparse only what it touched.

mod escape;
mod fields;
mod inline;
mod line;
mod tail;
mod values;
mod visible;

use std::error::Error;
use std::fmt;
use std::ops::Range;

pub use crate::date::{Date, Month};
pub use escape::escape;
pub use fields::Fields;
pub use inline::{Inline, InlineKind, Mark, Style};
pub use line::{Line, LineKind, ListItem, Marker, State};
pub use values::{Anchor, Due, Limit, LogKind, LogText, Percent, Repeat, Value};
pub use visible::VisibleText;

/// Largest text of a note, in bytes.
pub const MAX_BYTES: usize = 4 * 1024 * 1024;
/// Largest number of lines, counted as the number of `\n` plus one.
pub const MAX_LINES: usize = 20_000;
/// Deepest level of a list item.
pub const MAX_LIST_DEPTH: usize = 32;

/// Why a text cannot be a note. Malformed syntax is never an error, only size is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyntaxError {
    /// More than [`MAX_BYTES`] bytes.
    TooLong,
    /// More than [`MAX_LINES`] lines.
    TooManyLines,
    /// A list item deeper than [`MAX_LIST_DEPTH`].
    ListTooDeep {
        /// Number of the line, counted from 0.
        line: usize,
    },
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SyntaxError::TooLong => write!(f, "text is longer than {MAX_BYTES} bytes"),
            SyntaxError::TooManyLines => write!(f, "text has more than {MAX_LINES} lines"),
            SyntaxError::ListTooDeep { line } => write!(
                f,
                "list on line {} is deeper than {MAX_LIST_DEPTH} levels",
                line + 1
            ),
        }
    }
}

impl Error for SyntaxError {}

/// Why an edit was refused. The document is then unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditError {
    /// The range is reversed, outside the text or inside a character.
    BadRange,
    /// The result would break a limit.
    Syntax(SyntaxError),
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditError::BadRange => f.write_str("edit range does not fit the text"),
            EditError::Syntax(error) => error.fmt(f),
        }
    }
}

impl Error for EditError {}

/// The text of a note together with its parsed lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    text: String,
    lines: Vec<Line>,
}

impl Document {
    /// Parses a whole text.
    pub fn parse(text: String) -> Result<Document, SyntaxError> {
        if text.len() > MAX_BYTES {
            return Err(SyntaxError::TooLong);
        }
        let count = newlines(&text) + 1;
        if count > MAX_LINES {
            return Err(SyntaxError::TooManyLines);
        }
        let mut lines = Vec::with_capacity(count);
        let mut fence = 0;
        let mut start = 0;
        for source in text.split('\n') {
            let number = lines.len();
            let line = Line::parse(source, start, fence)
                .ok_or(SyntaxError::ListTooDeep { line: number })?;
            fence = line.fence;
            start += source.len() + 1;
            lines.push(line);
        }
        Ok(Document { text, lines })
    }

    /// The source text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The parsed lines, at least one.
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// Writes the text from the parsed values. It equals [`Document::text`] byte
    /// for byte, which shows that nothing was lost in parsing.
    pub fn to_text(&self) -> String {
        let mut out = String::with_capacity(self.text.len());
        for (number, line) in self.lines.iter().enumerate() {
            if number > 0 {
                out.push('\n');
            }
            line.write(self.source(line), &mut out);
        }
        out
    }

    /// The text as a reader sees it, for search and previews.
    pub fn visible_text(&self) -> VisibleText {
        visible::build(self)
    }

    /// Replaces a byte range of the text and returns the numbers of the lines
    /// that were parsed again.
    pub fn edit(
        &mut self,
        range: Range<usize>,
        replacement: &str,
    ) -> Result<Range<usize>, EditError> {
        let removed = self.text.get(range.clone()).ok_or(EditError::BadRange)?;
        // Both limits are checked from the changed bytes alone, before any change.
        let length = (self.text.len() - removed.len()).saturating_add(replacement.len());
        if length > MAX_BYTES {
            return Err(EditError::Syntax(SyntaxError::TooLong));
        }
        if self.lines.len() - newlines(removed) + newlines(replacement) > MAX_LINES {
            return Err(EditError::Syntax(SyntaxError::TooManyLines));
        }
        let removed = removed.to_string();
        let first = self.line_at(range.start);
        let last = self.line_at(range.end);
        let inserted = range.start..range.start + replacement.len();
        self.text.replace_range(range, replacement);
        match self.reparse(first, last, inserted.end) {
            Ok((new_lines, old_end)) => {
                for line in self.lines.iter_mut().skip(old_end) {
                    line.start = line.start - removed.len() + replacement.len();
                }
                let reparsed = first..first + new_lines.len();
                self.lines.splice(first..old_end, new_lines);
                Ok(reparsed)
            }
            Err(error) => {
                self.text.replace_range(inserted, &removed);
                Err(EditError::Syntax(error))
            }
        }
    }

    fn source(&self, line: &Line) -> &str {
        self.text.get(line.range()).unwrap_or_default()
    }

    /// Number of the line holding a byte position; a `\n` belongs to the line it ends.
    fn line_at(&self, position: usize) -> usize {
        let after = self.lines.partition_point(|line| line.start <= position);
        after.saturating_sub(1)
    }

    /// Parses the changed text from line `first` on. It stops at the first old
    /// line after `last` that starts in the same code fence state as before,
    /// since that line and all after it cannot have changed.
    /// Returns the new lines and the number of the first old line to keep.
    fn reparse(
        &self,
        first: usize,
        last: usize,
        edit_end: usize,
    ) -> Result<(Vec<Line>, usize), SyntaxError> {
        let fence_after = |number: usize| self.lines.get(number).map_or(0, |line| line.fence);
        let mut fence = first.checked_sub(1).map_or(0, fence_after);
        let mut start = self.lines.get(first).map_or(0, |line| line.start);
        let mut old_next = last + 1;
        let mut new_lines = Vec::new();
        loop {
            let rest = self.text.get(start..).unwrap_or_default();
            let source = rest.split('\n').next().unwrap_or_default();
            let number = first + new_lines.len();
            let line = Line::parse(source, start, fence)
                .ok_or(SyntaxError::ListTooDeep { line: number })?;
            fence = line.fence;
            new_lines.push(line);
            let end = start + source.len();
            if end == self.text.len() {
                return Ok((new_lines, self.lines.len()));
            }
            start = end + 1;
            if end >= edit_end {
                if fence_after(old_next - 1) == fence {
                    return Ok((new_lines, old_next));
                }
                old_next += 1;
            }
        }
    }
}

fn newlines(text: &str) -> usize {
    text.bytes().filter(|&byte| byte == b'\n').count()
}
