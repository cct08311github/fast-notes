//! Text being composed by an input method. It is never part of the document or
//! of the history; only the paragraph view shows it.

use std::ops::Range;

use crate::history::Group;
use crate::{incoming, replace, splice, stops, Change, Editor, EditorError, Selection};

/// Longest preedit text that is kept, in bytes. What an input method composes
/// is far shorter; the rest is cut at a character boundary.
pub const PREEDIT_LIMIT: usize = 4 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct Composition {
    /// Where the preedit text shows.
    pub at: usize,
    /// Where the text was changed when composing began, and what was there.
    removed: (usize, String),
    /// What is there now.
    inserted: usize,
    /// The selection from before that.
    selection: Selection,
    pub preedit: String,
    /// Styled parts that cover `preedit` in order.
    pub segments: Vec<Segment>,
    /// Caret in `preedit`.
    pub cursor: usize,
}

/// How a part of the preedit text is to be marked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentStyle {
    /// Typed and not yet converted.
    Input,
    /// Converted by the input method.
    Converted,
    /// The clause the user is choosing a conversion for.
    Target,
}

/// A styled part of the preedit text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// Bytes of the preedit text.
    pub range: Range<usize>,
    /// How to mark them.
    pub style: SegmentStyle,
}

/// What an input method reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImeEvent {
    /// A composition begins.
    Start,
    /// The preedit text changed.
    Update {
        /// The whole preedit text.
        text: String,
        /// Its styled parts.
        segments: Vec<Segment>,
        /// The caret, in bytes of `text`.
        cursor: usize,
    },
    /// The text is final.
    Commit(String),
    /// The composition is given up.
    Cancel,
}

impl Editor {
    /// Follows an input method. The screen has to pass on every event.
    ///
    /// `Start` takes the selection out of the text; `Update` does the same when
    /// no composition is active, and a second `Start` changes nothing. `Commit`
    /// puts its text where composing began, and both together are one undo step;
    /// without a composition it types the text. `Cancel`, and a `Commit` of
    /// nothing, put the selection back and leave undo and redo as they were.
    /// Offsets outside the preedit text are brought inside, and line breaks in
    /// it show as spaces. It is cut at [`PREEDIT_LIMIT`].
    pub fn handle_ime(&mut self, event: ImeEvent) -> Result<Change, EditorError> {
        match event {
            ImeEvent::Start => Ok(self.begin()?.unwrap_or_default()),
            ImeEvent::Update {
                text,
                segments,
                cursor,
            } => {
                let removal = self.begin()?;
                let shown = self.preedit_paragraph();
                let kept = text.get(..inside(&text, PREEDIT_LIMIT)).unwrap_or_default();
                let text = kept.replace(['\n', '\r'], " ");
                if let Some(composition) = &mut self.composition {
                    composition.cursor = inside(&text, cursor);
                    composition.segments = tiled(&text, segments);
                    composition.preedit = text;
                }
                Ok(removal.map_or(shown, |change| change.then(shown)))
            }
            ImeEvent::Commit(text) => self.commit(&text),
            ImeEvent::Cancel => self.cancel(),
        }
    }

    /// Starts composing unless it already is, and tells what that removed.
    fn begin(&mut self) -> Result<Option<Change>, EditorError> {
        if self.composition.is_some() {
            return Ok(None);
        }
        self.leave_field();
        // Any other action ends the run of typing, even one that changes nothing.
        self.history.close();
        let selection = self.selection;
        let range = selection.range();
        let mut at = range.start;
        let mut removed = (at, String::new());
        let mut inserted = 0;
        let mut change = None;
        if !range.is_empty() {
            let splice = splice::plan(&self.document, range, "")?;
            let old = self.text().get(splice.range.clone()).unwrap_or_default();
            removed = (splice.range.start, old.to_string());
            inserted = splice.text.len();
            change = Some(replace(&mut self.document, splice.range, &splice.text)?);
            at = self.resting(splice.caret, false);
        }
        self.selection = Selection::caret(at);
        self.composition = Some(Composition {
            at,
            removed,
            inserted,
            selection,
            preedit: String::new(),
            segments: Vec::new(),
            cursor: 0,
        });
        Ok(change)
    }

    /// The change that stands for new preedit text: its paragraph.
    fn preedit_paragraph(&self) -> Change {
        let at = self.composition.as_ref().map_or(0, |c| c.at);
        Change {
            first: stops::line_of(&self.document, at),
            removed: 1,
            added: 1,
        }
    }

    fn commit(&mut self, text: &str) -> Result<Change, EditorError> {
        if text.is_empty() {
            return self.cancel();
        }
        if self.composition.is_none() {
            return self.commit_alone(text);
        }
        let shown = self.preedit_paragraph();
        let Some(composition) = self.composition.take() else {
            return Ok(Change::default());
        };
        // The commit is one replacement of the selection as it was.
        let restored = self.restore(composition, shown)?;
        let committed = incoming(text).and_then(|text| {
            let splice = splice::plan(&self.document, self.selection.range(), &text)?;
            self.put(splice, None, false)
        });
        match committed {
            Ok(change) => Ok(restored.then(change)),
            Err(EditorError::Syntax(cause)) => Err(EditorError::CommitRefused {
                cause,
                change: restored,
            }),
            Err(other) => Err(other),
        }
    }

    /// A commit without a composition types its text.
    fn commit_alone(&mut self, text: &str) -> Result<Change, EditorError> {
        let text = incoming(text)?;
        self.leave_field();
        let group = (!text.contains('\n')).then_some(Group::Typing);
        let splice = splice::plan(&self.document, self.selection.range(), &text)?;
        self.put(splice, group, false)
    }

    fn cancel(&mut self) -> Result<Change, EditorError> {
        let shown = self.preedit_paragraph();
        match self.composition.take() {
            Some(composition) => self.restore(composition, shown),
            None => Ok(Change::default()),
        }
    }

    /// Puts the removed selection back and ends what the composition did.
    fn restore(&mut self, composition: Composition, shown: Change) -> Result<Change, EditorError> {
        self.selection = composition.selection;
        let (at, removed) = composition.removed;
        if removed.is_empty() && composition.inserted == 0 {
            return Ok(shown);
        }
        let change = replace(&mut self.document, at..at + composition.inserted, &removed)?;
        Ok(shown.then(change))
    }
}

/// The closest character boundary at or before `offset`.
fn inside(text: &str, offset: usize) -> usize {
    let mut at = offset.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The segments made to cover `text` in order; what none names is plain input.
fn tiled(text: &str, mut segments: Vec<Segment>) -> Vec<Segment> {
    let part = |range: Range<usize>, style| Segment { range, style };
    segments.sort_by_key(|segment| segment.range.start);
    let mut tiles = Vec::new();
    let mut covered = 0;
    for segment in segments {
        let start = inside(text, segment.range.start).max(covered);
        let end = inside(text, segment.range.end);
        if end <= start {
            continue;
        }
        if start > covered {
            tiles.push(part(covered..start, SegmentStyle::Input));
        }
        tiles.push(part(start..end, segment.style));
        covered = end;
    }
    if covered < text.len() {
        tiles.push(part(covered..text.len(), SegmentStyle::Input));
    }
    tiles
}
