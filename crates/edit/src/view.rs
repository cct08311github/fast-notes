//! Paragraphs as the screen lays them out. They are made on request.

use std::borrow::Cow;
use std::ops::Range;

use fastnotes_core::syntax::{InlineKind, Line, LineKind, Style};

use crate::ime::Composition;
use crate::stops::{self, is_atom};
use crate::{Editor, SegmentStyle};

/// One source line as the screen shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paragraph<'a> {
    /// What the line is.
    pub kind: LineKind,
    /// Where the line starts in the source text.
    pub start: usize,
    /// The source text of the line, with the preedit text if it is here.
    pub text: Cow<'a, str>,
    /// Pieces that cover `text` completely, in order.
    pub runs: Vec<Run>,
}

/// A piece of a paragraph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    /// Bytes of the paragraph text.
    pub range: Range<usize>,
    /// The formats that apply.
    pub style: Style,
    /// What the piece is.
    pub kind: RunKind,
}

/// The kinds of piece.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunKind {
    /// The start of a line: heading signs, quote sign or list marker.
    Marker,
    /// A piece of the content. The label of an attachment is given in bytes of
    /// the paragraph text.
    Inline(InlineKind),
    /// The fields at the end of the line.
    Fields,
    /// Text the input method has not committed yet.
    Preedit(SegmentStyle),
}

impl Editor {
    /// The number of paragraphs, at least one.
    pub fn paragraph_count(&self) -> usize {
        self.document().lines().len()
    }

    /// The paragraph with that number.
    pub fn paragraph(&self, index: usize) -> Option<Paragraph<'_>> {
        let line = self.document().lines().get(index)?;
        let source = self.text().get(line.range())?;
        let mut paragraph = Paragraph {
            kind: line.kind,
            start: line.start,
            text: Cow::Borrowed(source),
            runs: runs(line),
        };
        if let Some((at, composition)) = self.composing_in(index) {
            merge(&mut paragraph, at, composition);
        }
        Some(paragraph)
    }

    /// The paragraph holding the caret and its offset in the shown text.
    pub fn caret(&self) -> (usize, usize) {
        let composition = self.composition.as_ref();
        let position = composition.map_or(self.selection().head, |c| c.at);
        let index = stops::line_of(self.document(), position);
        let line = self.document().lines().get(index);
        let offset = position - line.map_or(0, |line| line.start);
        (index, offset + composition.map_or(0, |c| c.cursor))
    }

    /// The stop nearest to an offset in the shown text of a paragraph, for the
    /// mouse. Numbers past the end mean the end.
    pub fn position_at(&self, paragraph: usize, offset: usize) -> usize {
        let index = paragraph.min(self.paragraph_count() - 1);
        let Some(line) = self.document().lines().get(index) else {
            return 0;
        };
        let offset = match self.composing_in(index) {
            Some((at, composition)) if offset > at => {
                offset.saturating_sub(composition.preedit.len()).max(at)
            }
            _ => offset,
        };
        stops::nearest(self.document(), line.start + offset.min(line.len))
    }

    /// The composition and where it is in the line, if it is in that paragraph.
    fn composing_in(&self, index: usize) -> Option<(usize, &Composition)> {
        let composition = self.composition.as_ref()?;
        let line = self.document().lines().get(index)?;
        (stops::line_of(self.document(), composition.at) == index)
            .then(|| (composition.at - line.start, composition))
    }
}

/// Marker, content and fields of a line.
fn runs(line: &Line) -> Vec<Run> {
    let plain = |range: Range<usize>, kind| Run {
        range,
        style: Style::default(),
        kind,
    };
    let content = line.content.start as usize..line.content.end as usize;
    let mut runs = Vec::with_capacity(line.inlines.len() + 2);
    if content.start > 0 {
        runs.push(plain(0..content.start, RunKind::Marker));
    }
    runs.extend(line.inlines.iter().map(|inline| Run {
        range: inline.range.start as usize..inline.range.end as usize,
        style: inline.style,
        kind: RunKind::Inline(inline.kind.clone()),
    }));
    if content.end < line.len {
        runs.push(plain(content.end..line.len, RunKind::Fields));
    }
    runs
}

/// Puts the preedit text into a paragraph at `at`, splitting a run if needed.
fn merge(paragraph: &mut Paragraph<'_>, at: usize, composition: &Composition) {
    let added = composition.preedit.len();
    if added == 0 {
        return;
    }
    paragraph.text.to_mut().insert_str(at, &composition.preedit);
    let runs = &mut paragraph.runs;
    let mut index = runs.partition_point(|run| run.range.end <= at);
    let mut style = Style::default();
    if let Some(run) = runs.get_mut(index).filter(|run| run.range.start < at) {
        style = run.style;
        // Half a mark is not a mark.
        if matches!(&run.kind, RunKind::Inline(kind) if is_atom(kind)) {
            run.kind = RunKind::Inline(InlineKind::Text);
        }
        let mut second = run.clone();
        second.range.start = at;
        run.range.end = at;
        index += 1;
        runs.insert(index, second);
    }
    for run in runs.iter_mut().skip(index) {
        run.range = run.range.start + added..run.range.end + added;
        if let RunKind::Inline(InlineKind::Attachment { label, .. }) = &mut run.kind {
            *label = label.start + added as u32..label.end + added as u32;
        }
    }
    let preedit = composition.segments.iter().map(|segment| Run {
        range: at + segment.range.start..at + segment.range.end,
        style,
        kind: RunKind::Preedit(segment.style),
    });
    runs.splice(index..index, preedit);
}
