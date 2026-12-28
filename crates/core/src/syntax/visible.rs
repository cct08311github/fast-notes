//! The text without its markup, with the way back to source positions.

use std::ops::Range;

use super::inline::{Inline, InlineKind};
use super::line::{Line, LineKind};
use super::Document;

/// The character that stands for a note, tag or person, whose name is kept
/// elsewhere so that renaming does not touch any text.
const OBJECT: &str = "\u{fffc}";

/// The text as shown, one line for each source line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisibleText {
    /// The shown text.
    pub text: String,
    segments: Vec<Segment>,
}

/// A stretch of shown text and where it came from. With equal lengths the bytes
/// correspond one to one, otherwise the stretch maps only as a whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Segment {
    shown: usize,
    shown_len: usize,
    source: usize,
    source_len: usize,
}

impl Segment {
    fn is_copy(&self) -> bool {
        self.shown_len == self.source_len
    }
}

impl VisibleText {
    /// The source bytes behind a range of `text`, or `None` if the range is not
    /// a valid slice of it. An escape, and a mark shown as one character, is
    /// taken whole. An attachment label and a code span give only what is
    /// selected, without the mark around it, so the range must not be used as it
    /// is to delete or replace.
    pub fn source_range(&self, range: Range<usize>) -> Option<Range<usize>> {
        self.text.get(range.clone())?;
        let start = self.source_start(range.start);
        if range.is_empty() {
            return Some(start..start);
        }
        let last = self.segment(range.end - 1)?;
        let end = match last.is_copy() {
            true => last.source + (range.end - last.shown),
            false => last.source + last.source_len,
        };
        Some(start..end)
    }

    fn segment(&self, at: usize) -> Option<&Segment> {
        let after = self.segments.partition_point(|s| s.shown <= at);
        self.segments.get(after.checked_sub(1)?)
    }

    fn source_start(&self, at: usize) -> usize {
        match self.segment(at) {
            None => 0,
            Some(s) if at >= s.shown + s.shown_len => s.source + s.source_len,
            Some(s) if s.is_copy() => s.source + (at - s.shown),
            Some(s) => s.source,
        }
    }

    /// Appends `shown`, which stands for the source bytes `source`.
    fn add(&mut self, shown: &str, source: Range<usize>) {
        if shown.is_empty() {
            return;
        }
        let new = Segment {
            shown: self.text.len(),
            shown_len: shown.len(),
            source: source.start,
            source_len: source.len(),
        };
        self.text.push_str(shown);
        match self.segments.last_mut() {
            // Joining neighbouring copies keeps the table small.
            Some(last)
                if last.is_copy()
                    && new.is_copy()
                    && last.source + last.source_len == new.source =>
            {
                last.shown_len += new.shown_len;
                last.source_len += new.source_len;
            }
            _ => self.segments.push(new),
        }
    }

    fn add_line(&mut self, line: &Line, source: &str) {
        if matches!(line.kind, LineKind::Fence | LineKind::Rule) {
            return;
        }
        for inline in &line.inlines {
            self.add_inline(line, inline, source);
        }
    }

    fn add_inline(&mut self, line: &Line, inline: &Inline, source: &str) {
        let span = inline.span();
        let whole = line.start + span.start..line.start + span.end;
        let part = source.get(span.clone()).unwrap_or_default();
        match &inline.kind {
            InlineKind::Text => self.add(part, whole),
            InlineKind::Escape => self.add(part.get(1..).unwrap_or_default(), whole),
            InlineKind::Code if line.kind == LineKind::Code => self.add(part, whole),
            InlineKind::Code => {
                // The opening and closing backticks have the same number.
                let ticks = part.len() - part.trim_start_matches('`').len();
                let inner = part.get(ticks..part.len() - ticks).unwrap_or_default();
                let start = whole.start + ticks;
                self.add(inner, start..start + inner.len());
            }
            InlineKind::Delimiter => {}
            // A tab, so that a search does not run from one cell into the next.
            InlineKind::CellSeparator => self.add("\t", whole),
            InlineKind::Note { .. } | InlineKind::Tag(_) | InlineKind::Person(_) => {
                self.add(OBJECT, whole);
            }
            InlineKind::Attachment { label, .. } => {
                let start = label.start as usize;
                let label = source.get(start..label.end as usize).unwrap_or_default();
                self.add_label(label, line.start + start);
            }
        }
    }

    /// Adds a label with its escapes resolved.
    fn add_label(&mut self, label: &str, start: usize) {
        let bytes = label.as_bytes();
        let mut plain = 0;
        let mut at = 0;
        while at < bytes.len() {
            let escaped = bytes.get(at + 1).filter(|b| b.is_ascii_punctuation());
            if let (Some(&b'\\'), Some(_)) = (bytes.get(at), escaped) {
                let text = label.get(plain..at).unwrap_or_default();
                self.add(text, start + plain..start + at);
                let character = label.get(at + 1..at + 2).unwrap_or_default();
                self.add(character, start + at..start + at + 2);
                at += 2;
                plain = at;
            } else {
                at += 1;
            }
        }
        let text = label.get(plain..).unwrap_or_default();
        self.add(text, start + plain..start + label.len());
    }
}

pub(super) fn build(document: &Document) -> VisibleText {
    let mut visible = VisibleText {
        text: String::with_capacity(document.text().len()),
        segments: Vec::new(),
    };
    for (number, line) in document.lines().iter().enumerate() {
        if number > 0 {
            // The `\n` just before this line.
            visible.add("\n", line.start - 1..line.start);
        }
        visible.add_line(line, document.source(line));
    }
    visible
}
