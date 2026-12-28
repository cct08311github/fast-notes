//! The text an input method composes, in a [`View`].

use fast_ui::ime::{Composition, Event, SegmentKind};
use fastnotes_edit::{EditorError, ImeEvent, RunKind, Segment, SegmentStyle};
use windows::Win32::Graphics::Direct2D::{ID2D1RenderTarget, ID2D1SolidColorBrush};
use windows_numerics::Vector2;

use super::super::layout::{LineLayout, MARGIN};
use super::edit::say;
use super::View;
use crate::paragraph::Paragraph;

/// The positions of the input method are UTF-16 units; the editor's are bytes.
fn update(c: &Composition) -> ImeEvent {
    let byte = |unit: usize| {
        let before = c.text.get(..unit).unwrap_or(&c.text);
        String::from_utf16_lossy(before).len()
    };
    let style = |kind| match kind {
        SegmentKind::Target => SegmentStyle::Target,
        SegmentKind::Converted => SegmentStyle::Converted,
        _ => SegmentStyle::Input,
    };
    ImeEvent::Update {
        text: String::from_utf16_lossy(&c.text),
        cursor: byte(c.cursor),
        segments: c
            .segments
            .iter()
            .map(|s| Segment {
                range: byte(s.range.start)..byte(s.range.end),
                style: style(s.kind),
            })
            .collect(),
    }
}

impl View {
    /// Whether a composition is in the editor.
    pub fn composing(&self) -> bool {
        self.composing
    }

    /// Follows an event of the input method; false if the editor refused, and the
    /// composition is over.
    pub fn compose(&mut self, event: Event) -> bool {
        if self.locked {
            return false;
        }
        let event = match event {
            Event::Started => ImeEvent::Start,
            Event::Updated(composition) => update(&composition),
            Event::Committed(text) => ImeEvent::Commit(text),
            Event::Cancelled => ImeEvent::Cancel,
            _ => return true,
        };
        // A composition starts where the caret is, on the upper row of a wrap
        // too; a selection is replaced from its start.
        let replaces = !self.composing && !self.editor.selection().range().is_empty();
        if replaces || matches!(event, ImeEvent::Commit(_)) {
            self.upstream = false;
        }
        self.wanted = None;
        self.drag = None;
        self.composing = matches!(event, ImeEvent::Start | ImeEvent::Update { .. });
        match self.editor.handle_ime(event) {
            Ok(change) => {
                self.done(Ok(change));
                true
            }
            Err(error) => {
                let message = say(&error);
                // A refused commit still tells what it put back.
                if let EditorError::CommitRefused { change, .. } = error {
                    self.done(Ok(change));
                }
                self.drop_composed();
                self.tell(message);
                false
            }
        }
    }

    /// Gives up what is composed and leaves the text as it was.
    pub fn drop_composed(&mut self) {
        self.composing = false;
        let result = self.editor.handle_ime(ImeEvent::Cancel);
        self.done(result);
    }

    /// Adds the composed text to a line, if it is in that line.
    pub(super) fn add_composed(&self, number: usize, shown: &mut Paragraph) {
        let (line, caret) = self.editor.caret();
        if line != number {
            return;
        }
        let Some(paragraph) = self.editor.paragraph(number) else {
            return;
        };
        let parts: Vec<_> = paragraph
            .runs
            .iter()
            .filter_map(|run| match run.kind {
                RunKind::Preedit(style) => Some((run.range.clone(), style)),
                _ => None,
            })
            .collect();
        let (Some(first), Some(last)) = (parts.first(), parts.last()) else {
            return;
        };
        let (start, end) = (first.0.start, last.0.end);
        let text = paragraph.text.get(start..end).unwrap_or_default();
        let segments: Vec<_> = parts
            .iter()
            .map(|(range, style)| (range.start - start..range.end - start, *style))
            .collect();
        shown.compose(start, text, caret.saturating_sub(start), &segments);
    }

    /// Underlines the composed text by its segments; the clause being converted
    /// thicker.
    pub(super) fn underline(
        &self,
        target: &ID2D1RenderTarget,
        ink: &ID2D1SolidColorBrush,
        line: &LineLayout,
        top: f32,
        scale: f32,
    ) {
        let Some(composed) = &line.paragraph.composed else {
            return;
        };
        for (range, style) in &composed.segments {
            let width = if *style == SegmentStyle::Target {
                2.5
            } else {
                1.0
            };
            for a in line.areas(range.clone()) {
                let y = ((top + a.y + a.h - 3.0) * scale).floor() / scale + width / 2.0;
                // A gap between neighbours keeps the segments apart.
                let at = |x: f32| Vector2 {
                    X: MARGIN + x,
                    Y: y,
                };
                // SAFETY: the target and brush are valid.
                unsafe { target.DrawLine(at(a.x + 1.0), at(a.x + a.w - 1.0), ink, width, None) };
            }
        }
    }

    /// A composition of three segments in a line, for pictures.
    pub fn compose_sample(&mut self, line: usize) {
        let at = self.editor.position_at(line, 9);
        if self.editor.select(at, at).is_err() {
            return;
        }
        self.show_marks(line);
        let text: Vec<u16> = "今天的會議ㄐㄧˋ".encode_utf16().collect();
        let part = |range, kind| fast_ui::ime::Segment { range, kind };
        let segments = vec![
            part(0..3, SegmentKind::Converted),
            part(3..5, SegmentKind::Target),
            part(5..text.len(), SegmentKind::Input),
        ];
        self.compose(Event::Updated(Composition {
            text,
            cursor: 5,
            segments,
        }));
    }
}
