//! Editing the text of a note: caret, selection, undo and input method text.
//! It draws nothing and uses no window system; the screen asks for paragraphs.
//!
//! The edited text is the source text itself and every position is a byte
//! offset in it. A paragraph is one source line.

#![forbid(unsafe_code)]

mod history;
mod ime;
mod paste;
mod splice;
mod stops;
mod view;

use std::error::Error;
use std::fmt;
use std::ops::Range;

use fastnotes_core::syntax::{Document, EditError, SyntaxError, MAX_BYTES};
use unicode_segmentation::UnicodeSegmentation;

use history::{Group, History, Step};
use ime::Composition;
use splice::Splice;

pub use history::HISTORY_LIMIT;
pub use ime::{ImeEvent, Segment, SegmentStyle, PREEDIT_LIMIT};
pub use view::{Paragraph, Run, RunKind};

/// The selected part of the text. Both ends are stops; a caret has both equal.
/// While typing goes on, the caret may also be behind a field just typed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    /// Where the selection was started.
    pub anchor: usize,
    /// Where the caret is.
    pub head: usize,
}

impl Selection {
    /// A selection of nothing at `position`.
    pub fn caret(position: usize) -> Selection {
        Selection {
            anchor: position,
            head: position,
        }
    }

    /// The selected bytes in order.
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
}

/// Where [`Editor::move_caret`] goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    /// To the previous stop.
    Left,
    /// To the next stop.
    Right,
    /// To the start of the caret's paragraph.
    ParagraphStart,
    /// To the content end of the caret's paragraph, before its fields.
    ParagraphEnd,
    /// To the start of the text.
    TextStart,
    /// To the content end of the last paragraph.
    TextEnd,
}

/// Which side of the caret [`Editor::delete`] removes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Backspace.
    Backward,
    /// The delete key.
    Forward,
}

/// Which paragraphs a change touched: `first..first + removed` of before are
/// replaced by `first..first + added` of after. All other paragraphs keep their
/// content and only their start offset may differ.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Change {
    /// The first paragraph that differs.
    pub first: usize,
    /// How many paragraphs of before are gone.
    pub removed: usize,
    /// How many paragraphs of after took their place.
    pub added: usize,
}

impl Change {
    /// This change followed by `next`, as one.
    fn then(self, next: Change) -> Change {
        let first = self.first.min(next.first);
        // The end of both changed stretches, counted in the text between them.
        let end = (self.first + self.added).max(next.first + next.removed);
        Change {
            first,
            removed: end - self.added + self.removed - first,
            added: end - next.removed + next.added - first,
        }
    }
}

/// Why something was refused. The text and the steps to undo are then unchanged,
/// except after [`EditorError::CommitRefused`]. The selection stays too, but a caret
/// that was behind a field just typed is back at the end of the content, and the run
/// of typing has ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorError {
    /// The result would break a limit of a note.
    Syntax(SyntaxError),
    /// The input method is composing; it has to end first.
    Composing,
    /// The committed text would break a limit. The composition has ended and
    /// the selection it replaced is back.
    CommitRefused {
        /// The limit.
        cause: SyntaxError,
        /// What the screen has to lay out again.
        change: Change,
    },
    /// Pasting here would turn text into a mark or a field.
    WouldCreateMark,
    /// Pasting here would end or split a code block or code span.
    WouldBreakCode,
    /// A range did not fit the text. This would be a fault in this crate.
    BadRange,
}

impl fmt::Display for EditorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditorError::Syntax(error) | EditorError::CommitRefused { cause: error, .. } => {
                error.fmt(f)
            }
            EditorError::Composing => f.write_str("the input method is still composing"),
            EditorError::WouldCreateMark => f.write_str("pasting here would create a mark"),
            EditorError::WouldBreakCode => f.write_str("pasting here would break code"),
            EditorError::BadRange => f.write_str("edit range does not fit the text"),
        }
    }
}

impl Error for EditorError {}

impl From<EditError> for EditorError {
    fn from(error: EditError) -> EditorError {
        match error {
            EditError::BadRange => EditorError::BadRange,
            EditError::Syntax(error) => EditorError::Syntax(error),
        }
    }
}

/// A note being edited.
#[derive(Clone, Debug)]
pub struct Editor {
    document: Document,
    selection: Selection,
    composition: Option<Composition>,
    history: History,
}

impl Editor {
    /// Opens a text with the caret at its start and no history.
    pub fn new(text: String) -> Result<Editor, SyntaxError> {
        Ok(Editor {
            document: Document::parse(text)?,
            selection: Selection::default(),
            composition: None,
            history: History::default(),
        })
    }

    /// The source text, without any preedit text. While composing it also lacks
    /// the selection the composition replaces, so end the composition before
    /// saving or closing, or that text is lost.
    pub fn text(&self) -> &str {
        self.document.text()
    }

    /// The parsed text.
    pub fn document(&self) -> &Document {
        &self.document
    }

    /// The selection. While composing it is a caret near the preedit text.
    pub fn selection(&self) -> Selection {
        self.selection
    }

    /// The selected source text.
    pub fn selected_text(&self) -> &str {
        self.text().get(self.selection.range()).unwrap_or_default()
    }

    /// Moves the caret, or with `extend` only the head of the selection.
    /// Left and right without `extend` first collapse a selection to its edge.
    pub fn move_caret(&mut self, motion: Motion, extend: bool) -> Result<(), EditorError> {
        self.idle()?;
        self.leave_field();
        let Selection { anchor, head } = self.selection;
        let range = self.selection.range();
        let collapse = !extend && !range.is_empty();
        let document = &self.document;
        let line = || document.lines().get(stops::line_of(document, head));
        let head = match motion {
            Motion::Left if collapse => range.start,
            Motion::Right if collapse => range.end,
            Motion::Left => stops::previous(document, head),
            Motion::Right => stops::next(document, head),
            Motion::ParagraphStart => line().map_or(0, |line| line.start),
            Motion::ParagraphEnd => line().map_or(0, stops::content_end),
            Motion::TextStart => 0,
            Motion::TextEnd => stops::text_end(document),
        };
        self.set_selection(Selection {
            anchor: if extend { anchor } else { head },
            head,
        });
        Ok(())
    }

    /// Selects between two positions, for the mouse and for up and down. Each
    /// is brought into the text and to the nearest stop.
    pub fn select(&mut self, anchor: usize, head: usize) -> Result<(), EditorError> {
        self.idle()?;
        self.set_selection(Selection {
            anchor: stops::nearest(&self.document, anchor),
            head: stops::nearest(&self.document, head),
        });
        Ok(())
    }

    /// Selects the whole text.
    pub fn select_all(&mut self) -> Result<(), EditorError> {
        self.idle()?;
        self.set_selection(Selection {
            anchor: 0,
            head: stops::text_end(&self.document),
        });
        Ok(())
    }

    /// Types `text` over the selection, as it is. `\r\n` and `\r` become `\n`.
    /// An empty text does nothing. The fields of a line stay behind it; a field
    /// typed at its content end keeps the caret behind it while typing goes on.
    pub fn insert(&mut self, text: &str) -> Result<Change, EditorError> {
        self.idle()?;
        if text.is_empty() {
            return Ok(Change::default());
        }
        let text = incoming(text)?;
        let typing = !text.contains('\n');
        if !(typing && self.history.is_typing()) {
            self.leave_field();
        }
        let group = typing.then_some(Group::Typing);
        let splice = splice::plan(&self.document, self.selection.range(), &text)?;
        self.put(splice, group, typing)
    }

    /// Removes the selection, or else one stop beside the caret. Fields are
    /// kept as the note syntax says.
    pub fn delete(&mut self, direction: Direction) -> Result<Change, EditorError> {
        self.idle()?;
        if let Some(range) = self.correction(direction) {
            let splice = splice::plan(&self.document, range, "")?;
            return self.put(splice, Some(Group::Typing), true);
        }
        self.leave_field();
        let mut range = self.selection.range();
        let mut group = None;
        if range.is_empty() {
            let caret = range.start;
            match direction {
                Direction::Backward => range.start = stops::previous(&self.document, caret),
                Direction::Forward => range.end = stops::next(&self.document, caret),
            }
            // Removing a line break is a step of its own.
            let line = |at| stops::line_of(&self.document, at);
            if line(range.start) == line(range.end) {
                group = Some(match direction {
                    Direction::Backward => Group::Backspace,
                    Direction::Forward => Group::ForwardDelete,
                });
            }
        }
        if range.is_empty() {
            // Nothing to remove still ends a run of typing.
            self.history.close();
            return Ok(Change::default());
        }
        let splice = splice::plan(&self.document, range, "")?;
        self.put(splice, group, false)
    }

    /// What a Backspace takes from the text of the current run of typing. It
    /// stays in the run, so that a typo in a field does not send the caret away.
    fn correction(&self, direction: Direction) -> Option<Range<usize>> {
        let selected = self.selection.range();
        if direction != Direction::Backward || !selected.is_empty() || !self.history.is_typing() {
            return None;
        }
        let caret = selected.start;
        let index = stops::line_of(&self.document, caret);
        let line = self.document.lines().get(index)?;
        // Behind a typed field there are no stops.
        let start = match caret > stops::content_end(line) {
            true => {
                let typed = self.text().get(line.start..caret)?;
                line.start + typed.grapheme_indices(true).next_back()?.0
            }
            false => stops::previous(&self.document, caret),
        };
        let step = self.history.last_done()?;
        let written = step.at..=step.at + step.inserted.len();
        (start < caret && written.contains(&start) && written.contains(&caret))
            .then_some(start..caret)
    }

    /// Replaces a range of bytes as they are, as one step, for actions that
    /// change fields, such as setting a due date. The range must lie on
    /// character boundaries. The caret stays at its place in the text, or goes
    /// to the nearest stop.
    pub fn apply(&mut self, range: Range<usize>, text: &str) -> Result<Change, EditorError> {
        self.idle()?;
        let text = incoming(text)?;
        let removed = self.text().get(range.clone());
        let removed = removed.ok_or(EditorError::BadRange)?.to_string();
        if removed == text {
            return Ok(Change::default());
        }
        self.leave_field();
        let before = self.selection;
        let change = replace(&mut self.document, range.clone(), &text)?;
        let moved = |at: usize| match at {
            at if at <= range.start => at,
            at if at >= range.end => at - range.len() + text.len(),
            at => at.min(range.start + text.len()),
        };
        self.selection = Selection {
            anchor: stops::nearest(&self.document, moved(before.anchor)),
            head: stops::nearest(&self.document, moved(before.head)),
        };
        self.record(range.start, removed, text, before, None);
        Ok(change)
    }

    /// Like [`Editor::apply`], but only if `keep` accepts the text it would give.
    /// Turned down, `None`, nothing changes: what was undone can still be redone.
    pub fn apply_if(
        &mut self,
        range: Range<usize>,
        text: &str,
        keep: impl FnOnce(&Document) -> bool,
    ) -> Result<Option<Change>, EditorError> {
        self.idle()?;
        let text = incoming(text)?;
        let mut trial = self.document.clone();
        replace(&mut trial, range.clone(), &text)?;
        if !keep(&trial) {
            return Ok(None);
        }
        self.apply(range, &text).map(Some)
    }

    /// Takes back the last step. With no step left the change is empty.
    pub fn undo(&mut self) -> Result<Change, EditorError> {
        self.idle()?;
        // Even with nothing to do, it ends a run of typing.
        self.history.close();
        let Some(step) = self.history.last_done() else {
            return Ok(Change::default());
        };
        let range = step.at..step.at + step.inserted.len();
        let change = replace(&mut self.document, range, &step.removed)?;
        self.selection = step.before;
        self.history.undone();
        Ok(change)
    }

    /// Does the last step taken back again.
    pub fn redo(&mut self) -> Result<Change, EditorError> {
        self.idle()?;
        // Even with nothing to do, it ends a run of typing.
        self.history.close();
        let Some(step) = self.history.last_undone() else {
            return Ok(Change::default());
        };
        let range = step.at..step.at + step.removed.len();
        let change = replace(&mut self.document, range, &step.inserted)?;
        self.selection = step.after;
        self.history.redone();
        Ok(change)
    }

    fn idle(&self) -> Result<(), EditorError> {
        match self.composition {
            Some(_) => Err(EditorError::Composing),
            None => Ok(()),
        }
    }

    /// A move by the user, which also ends the joining of steps.
    fn set_selection(&mut self, selection: Selection) {
        self.selection = selection;
        self.history.close();
    }

    /// Takes a caret that stayed behind a typed field back to the content end,
    /// which every action but more typing does first.
    fn leave_field(&mut self) {
        let index = stops::line_of(&self.document, self.selection.head);
        let line = self.document.lines().get(index);
        let end = line.map_or(0, stops::content_end);
        if self.selection.range().is_empty() && self.selection.head > end {
            self.set_selection(Selection::caret(end));
        }
    }

    /// Carries out a planned replacement and records the step.
    fn put(
        &mut self,
        splice: Splice,
        group: Option<Group>,
        typing: bool,
    ) -> Result<Change, EditorError> {
        let (change, written) = self.write(splice)?;
        self.finish(written, group, typing);
        Ok(change)
    }

    /// Changes the document as planned, without selection or history yet.
    fn write(&mut self, splice: Splice) -> Result<(Change, Written), EditorError> {
        let removed = self.text().get(splice.range.clone()).unwrap_or_default();
        let mut removed = removed.to_string();
        let change = replace(&mut self.document, splice.range.clone(), &splice.text)?;
        let mut inserted = splice.text;
        // Fields written again as they were are not part of the step.
        let pairs = removed.bytes().rev().zip(inserted.bytes().rev());
        let mut same = pairs
            .take(splice.untouched)
            .take_while(|(a, b)| a == b)
            .count();
        while !removed.is_char_boundary(removed.len() - same) {
            same -= 1;
        }
        removed.truncate(removed.len() - same);
        inserted.truncate(inserted.len() - same);
        // Both held the rest of the line, which the history must not keep.
        removed.shrink_to_fit();
        inserted.shrink_to_fit();
        let written = Written {
            at: splice.range.start,
            removed,
            inserted,
            caret: splice.caret,
        };
        Ok((change, written))
    }

    /// Places the caret behind what was written and records the step.
    fn finish(&mut self, written: Written, group: Option<Group>, typing: bool) {
        let before = self.selection;
        self.selection = Selection::caret(self.resting(written.caret, typing));
        self.record(written.at, written.removed, written.inserted, before, group);
    }

    /// Where the caret goes after a change that ends at `position`: to a stop,
    /// except that typing leaves it at the end of a field it has just formed.
    fn resting(&self, position: usize, typing: bool) -> usize {
        let index = stops::line_of(&self.document, position);
        let Some(line) = self.document.lines().get(index) else {
            return 0;
        };
        let content = stops::content_end(line);
        if position <= content {
            // New text may have joined its neighbours into one grapheme or mark.
            return stops::forward(&self.document, position);
        }
        let mut end = line.range().end;
        for field in line.fields().written().iter().rev() {
            if typing && end == position {
                return position;
            }
            end = end.saturating_sub(field.len() + 1);
        }
        content
    }

    /// Records a change already made; the selection is what it led to.
    fn record(
        &mut self,
        at: usize,
        removed: String,
        inserted: String,
        before: Selection,
        group: Option<Group>,
    ) {
        let step = Step {
            at,
            removed,
            inserted,
            before,
            after: self.selection,
        };
        self.history.record(step, group);
    }
}

/// A replacement made in the document: at `at`, `removed` became `inserted`.
struct Written {
    at: usize,
    removed: String,
    inserted: String,
    /// Where the replaced selection now ends.
    caret: usize,
}

/// Changes the document and tells which paragraphs that touched.
fn replace(
    document: &mut Document,
    range: Range<usize>,
    text: &str,
) -> Result<Change, EditorError> {
    let before = document.lines().len();
    let parsed = document.edit(range, text)?;
    // The lines behind the reparsed ones are the old ones, moved.
    let kept = document.lines().len() - parsed.end;
    Ok(Change {
        first: parsed.start,
        removed: before - kept - parsed.start,
        added: parsed.len(),
    })
}

/// Refuses, before any copy is made, text that cannot fit into a note: turning
/// `\r\n` into `\n` halves it at most.
fn check_length(text: &str) -> Result<(), EditorError> {
    match text.len() > 2 * MAX_BYTES {
        true => Err(EditorError::Syntax(SyntaxError::TooLong)),
        false => Ok(()),
    }
}

/// Text from outside, with `\n` as the only line break.
fn incoming(text: &str) -> Result<String, EditorError> {
    check_length(text)?;
    Ok(normalise(text))
}

fn normalise(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}
