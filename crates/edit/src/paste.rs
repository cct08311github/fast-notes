//! Bringing in text from elsewhere without letting it act as syntax.
//!
//! Outside code the text is escaped. Inside a code block or code span nothing
//! may be escaped, so it goes in as it is. Escaping cannot cover everything: a
//! fence or backtick ends the code, and text around the insertion can complete
//! what was pasted.
//! The result is therefore checked, and taken back if it is not harmless. Lines
//! before the pasted region cannot change, and neither can those behind it as
//! long as the code fence state there stays the same, so only the touched lines
//! are compared.

use std::collections::HashSet;
use std::ops::Range;

use fastnotes_core::syntax::{escape, Document, InlineKind, Line, LineKind};

use crate::stops::{is_atom, line_of};
use crate::{check_length, normalise, replace, splice, Change, Editor, EditorError};

/// Where pasted text goes.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// Ordinary text, where it is escaped.
    Text,
    /// A code block, or a fence line past its start, which is not parsed either.
    Block,
    /// Between the backtick runs of a code span.
    Span,
}

/// What the touched lines have to look like after the paste, taken before it.
/// Positions are those of the new text.
struct Kept {
    place: Place,
    /// Fence state behind the last touched line, if any text follows the selection.
    state: Option<u32>,
    /// Whether a fence line is cut behind its start, so that its left part stays.
    first_fence: bool,
    /// Whether the last touched line was a fence.
    last_fence: bool,
    /// Kind of the last touched line, if part of it is left behind the selection
    /// and has to stay what it was.
    behind: Option<LineKind>,
    /// All code spans there may be.
    spans: Vec<Range<usize>>,
    /// The marks there may be.
    marks: HashSet<Range<usize>>,
    /// The signs that format text or draw a rule there may be.
    formats: HashSet<Range<usize>>,
    /// The fields there may be, as written.
    fields: Vec<String>,
}

impl Editor {
    /// Inserts text from elsewhere over the selection. It shows as itself and
    /// forms no mark, format or field; into code it goes unchanged.
    /// Refused where that cannot be kept: when it would complete a mark or field
    /// together with its surroundings, or end, split or start code. An empty
    /// text does nothing.
    pub fn paste(&mut self, text: &str) -> Result<Change, EditorError> {
        self.idle()?;
        if text.is_empty() {
            return Ok(Change::default());
        }
        check_length(text)?;
        self.leave_field();
        self.history.close();
        let range = self.selection.range();
        let place = place(&self.document, &range)?;
        let new = match place {
            Place::Text => {
                let line = self
                    .document
                    .lines()
                    .get(line_of(&self.document, range.start));
                let start = line.map_or(0, |line| line.start);
                escape(
                    self.text().get(start..range.start).unwrap_or_default(),
                    text,
                )
            }
            Place::Block | Place::Span => normalise(text),
        };
        let splice = splice::plan(&self.document, range.clone(), &new)?;
        let added = splice.caret - range.start;
        let mut kept = Kept::take(&self.document, &range, added, place)?;
        kept.fields.clone_from(&splice.fields);
        let inserted = range.start..splice.caret;

        let (change, written) = self.write(splice)?;
        if let Err(error) = kept.check(&self.document, &inserted) {
            let new = written.at..written.at + written.inserted.len();
            replace(&mut self.document, new, &written.removed)?;
            return Err(error);
        }
        self.finish(written, None, false);
        Ok(change)
    }
}

/// Decides how text goes in over `range`, or that it must not: a selection may
/// cut into a code span only between its backtick runs, with both its ends.
fn place(document: &Document, range: &Range<usize>) -> Result<Place, EditorError> {
    let lines = document.lines();
    let first = line_of(document, range.start);
    let line = lines.get(first).ok_or(EditorError::BadRange)?;
    let before = first.checked_sub(1).and_then(|n| lines.get(n));
    let in_block = before.is_some_and(|line| line.open_fence() > 0);
    if in_block || (line.kind == LineKind::Fence && range.start > line.start) {
        return Ok(Place::Block);
    }
    let mut place = Place::Text;
    for position in [range.start, range.end] {
        let line = lines.get(line_of(document, position));
        for span in line.into_iter().flat_map(code_spans) {
            if span.start < position && position < span.end {
                let written = document.text().get(span.clone()).unwrap_or_default();
                let run = written.len() - written.trim_start_matches('`').len();
                if range.start < span.start + run || span.end - run < range.end {
                    return Err(EditorError::WouldBreakCode);
                }
                place = Place::Span;
            }
        }
    }
    Ok(place)
}

impl Kept {
    /// Takes what has to stay when `range` is replaced by `added` bytes.
    fn take(
        document: &Document,
        range: &Range<usize>,
        added: usize,
        place: Place,
    ) -> Result<Kept, EditorError> {
        let lines = document.lines();
        let first = line_of(document, range.start);
        let last = line_of(document, range.end);
        let touched = lines.get(first..=last).ok_or(EditorError::BadRange)?;
        let (Some(line), Some(end_line)) = (touched.first(), touched.last()) else {
            return Err(EditorError::BadRange);
        };
        // Where a position behind the selection ends up.
        let moved = |at: usize| at - range.end + range.start + added;
        // Where bytes that the paste leaves alone end up.
        let shifted = |old: Range<usize>| {
            if old.end <= range.start {
                Some(old)
            } else {
                (old.start >= range.end).then(|| moved(old.start)..moved(old.end))
            }
        };
        let first_fence = line.kind == LineKind::Fence && range.start > line.start;
        // Behind a cut in a language name the rest of it may move into the block.
        let cut_language = first_fence && first == last;
        let text_behind = range.end < end_line.range().end;
        let spans = touched.iter().flat_map(code_spans).filter_map(|span| {
            let around = span.start < range.start && range.end < span.end;
            match place == Place::Span && around {
                true => Some(span.start..moved(span.end)),
                false => shifted(span),
            }
        });
        Ok(Kept {
            place,
            state: (range.end < document.text().len()).then(|| end_line.open_fence()),
            first_fence,
            last_fence: end_line.kind == LineKind::Fence,
            behind: (text_behind && !cut_language).then_some(end_line.kind),
            spans: spans.collect(),
            marks: touched.iter().flat_map(marks).filter_map(shifted).collect(),
            formats: touched
                .iter()
                .flat_map(formats)
                .filter_map(shifted)
                .collect(),
            fields: Vec::new(),
        })
    }

    /// Tells whether the document with the text at `inserted` is harmless.
    fn check(&self, document: &Document, inserted: &Range<usize>) -> Result<(), EditorError> {
        let first = line_of(document, inserted.start);
        let end = line_of(document, inserted.end);
        let touched = document.lines().get(first..=end);
        let touched = touched.ok_or(EditorError::BadRange)?;
        let state_kept = self
            .state
            .is_none_or(|state| touched.last().is_some_and(|l| l.open_fence() == state));
        let fences_kept = touched.iter().enumerate().all(|(number, line)| {
            let left_part = number == 0 && self.first_fence;
            let right_part = number + 1 == touched.len() && self.last_fence;
            match (self.place, line.kind) {
                // Only an old fence that the paste went in front of may remain.
                (Place::Text, LineKind::Fence) => right_part && line.start == inserted.end,
                (Place::Text, kind) => kind != LineKind::Code,
                (Place::Block, LineKind::Fence) => left_part || right_part,
                (Place::Block, kind) => kind == LineKind::Code && !left_part,
                // The spans tell.
                (Place::Span, _) => true,
            }
        });
        // What is left of a code or fence line must not change its part.
        let behind_kept = match self.behind {
            Some(kind @ (LineKind::Code | LineKind::Fence)) => {
                touched.last().is_some_and(|line| line.kind == kind)
            }
            _ => true,
        };
        let spans_kept = touched
            .iter()
            .flat_map(code_spans)
            .eq(self.spans.iter().cloned());
        if !(state_kept && behind_kept && fences_kept && spans_kept) {
            return Err(EditorError::WouldBreakCode);
        }
        let mut fields = self.fields.clone();
        let mut known = |field: String| {
            let found = fields.iter().position(|old| *old == field);
            found.map(|at| fields.swap_remove(at)).is_some()
        };
        let marks_known = touched
            .iter()
            .flat_map(marks)
            .all(|m| self.marks.contains(&m))
            && touched
                .iter()
                .flat_map(formats)
                .all(|f| self.formats.contains(&f));
        let fields_known = touched
            .iter()
            .flat_map(|line| line.fields().written())
            .all(&mut known);
        match marks_known && fields_known {
            true => Ok(()),
            false => Err(EditorError::WouldCreateMark),
        }
    }
}

/// The code spans of a line, as positions in the text. A line of a code block
/// has none.
fn code_spans(line: &Line) -> impl Iterator<Item = Range<usize>> + '_ {
    let spans = line
        .inlines
        .iter()
        .filter(|inline| line.kind != LineKind::Code && inline.kind == InlineKind::Code);
    spans.map(|inline| {
        line.start + inline.range.start as usize..line.start + inline.range.end as usize
    })
}

/// Where the marks of a line are.
fn marks(line: &Line) -> impl Iterator<Item = Range<usize>> + '_ {
    let marks = line
        .inlines
        .iter()
        .filter(|inline| is_atom(&inline.kind) && inline.kind != InlineKind::Escape);
    marks.map(|inline| {
        line.start + inline.range.start as usize..line.start + inline.range.end as usize
    })
}

/// Where the format signs and rules of a line are. A fence line changes with its
/// language name; the fence checks tell about it.
fn formats(line: &Line) -> impl Iterator<Item = Range<usize>> + '_ {
    let signs = line
        .inlines
        .iter()
        .filter(|inline| line.kind != LineKind::Fence && inline.kind == InlineKind::Delimiter);
    signs.map(|inline| {
        line.start + inline.range.start as usize..line.start + inline.range.end as usize
    })
}
