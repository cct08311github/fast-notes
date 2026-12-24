//! Where a caret may rest.
//!
//! A stop is the start or end of a paragraph, an edge of a mark or escape, or a
//! boundary of an extended grapheme cluster outside all marks and escapes. Only
//! the neighbourhood of a position is looked at, never a whole line, except
//! where a long grapheme or row of flags leaves no other way.

use fastnotes_core::syntax::{Document, Inline, InlineKind, Line};
use unicode_segmentation::GraphemeCursor;

/// Marks and escapes are stepped over and removed as a whole.
pub(crate) fn is_atom(kind: &InlineKind) -> bool {
    matches!(
        kind,
        InlineKind::Escape
            | InlineKind::Note { .. }
            | InlineKind::Tag(_)
            | InlineKind::Person(_)
            | InlineKind::Attachment { .. }
    )
}

/// The number of the line holding a position; a `\n` belongs to the line it ends.
pub(crate) fn line_of(document: &Document, position: usize) -> usize {
    let after = document
        .lines()
        .partition_point(|line| line.start <= position);
    after.saturating_sub(1)
}

/// The line of a position, its source text and the position within it.
fn locate(document: &Document, position: usize) -> Option<(&Line, &str, usize)> {
    let line = document.lines().get(line_of(document, position))?;
    let source = document.text().get(line.range())?;
    Some((line, source, position - line.start))
}

fn span(inline: &Inline) -> (usize, usize) {
    (inline.range.start as usize, inline.range.end as usize)
}

/// Number of inlines of the line that start before `at`.
fn starting_before(line: &Line, at: usize) -> usize {
    line.inlines
        .partition_point(|inline| (inline.range.start as usize) < at)
}

fn is_stop_in(line: &Line, source: &str, at: usize) -> bool {
    if at == 0 || at == source.len() {
        return true;
    }
    let before = line.inlines.get(..starting_before(line, at + 1));
    if let Some(inline) = before.and_then(<[Inline]>::last) {
        let (start, end) = span(inline);
        if is_atom(&inline.kind) && at < end {
            return at == start;
        }
        // The end of the atom before is where this inline starts.
        let previous = line.inlines.get(..starting_before(line, at));
        let previous = previous.and_then(<[Inline]>::last);
        if previous.is_some_and(|p| is_atom(&p.kind) && span(p).1 == at) {
            return true;
        }
    }
    let mut cursor = GraphemeCursor::new(at, source.len(), true);
    // With the whole line at hand no further context is ever asked for.
    cursor.is_boundary(source, 0).unwrap_or(false)
}

/// The first stop after `at`, which is before the end of the line.
fn next_in(line: &Line, source: &str, at: usize) -> usize {
    let first = starting_before(line, at + 1).saturating_sub(1);
    let around = line.inlines.get(first..).unwrap_or_default();
    let inside = around.first().map(|inline| (inline, span(inline)));
    if let Some((inline, (start, end))) = inside {
        if is_atom(&inline.kind) && start <= at && at < end {
            return end;
        }
    }
    let mut cursor = GraphemeCursor::new(at, source.len(), true);
    let boundary = match cursor.next_boundary(source, 0) {
        Ok(Some(boundary)) => boundary,
        _ => source.len(),
    };
    // A mark that starts before the grapheme ends cuts it short.
    let cut = around
        .iter()
        .take_while(|inline| span(inline).0 < boundary)
        .find(|inline| is_atom(&inline.kind) && span(inline).0 > at);
    cut.map_or(boundary, |inline| span(inline).0)
}

/// The last stop before `at`, which is after the start of the line.
fn previous_in(line: &Line, source: &str, at: usize) -> usize {
    let before = line.inlines.get(..starting_before(line, at));
    let before = before.unwrap_or_default();
    if let Some(inline) = before.last() {
        let (start, end) = span(inline);
        if is_atom(&inline.kind) && at <= end {
            return start;
        }
    }
    let mut cursor = GraphemeCursor::new(at, source.len(), true);
    let boundary = match cursor.prev_boundary(source, 0) {
        Ok(Some(boundary)) => boundary,
        _ => 0,
    };
    let cut = before
        .iter()
        .rev()
        .take_while(|inline| span(inline).1 > boundary)
        .find(|inline| is_atom(&inline.kind) && span(inline).1 < at);
    cut.map_or(boundary, |inline| span(inline).1)
}

/// True for a stop of the text.
fn is_stop(document: &Document, position: usize) -> bool {
    document.text().is_char_boundary(position)
        && locate(document, position).is_some_and(|(line, source, at)| is_stop_in(line, source, at))
}

/// The stop after a position, or the end of the text.
pub(crate) fn next(document: &Document, position: usize) -> usize {
    match locate(document, position) {
        Some((line, source, at)) if at < source.len() => line.start + next_in(line, source, at),
        // Over the line break.
        _ => (position + 1).min(document.text().len()),
    }
}

/// The stop before a position, or the start of the text.
pub(crate) fn previous(document: &Document, position: usize) -> usize {
    match locate(document, position) {
        Some((line, source, at)) if at > 0 => line.start + previous_in(line, source, at),
        _ => position.saturating_sub(1),
    }
}

/// The position itself if it is a stop, else the next one.
pub(crate) fn forward(document: &Document, position: usize) -> usize {
    match is_stop(document, position) {
        true => position,
        false => next(document, position),
    }
}

/// The stop closest to any number, the earlier one of two equally close.
pub(crate) fn nearest(document: &Document, position: usize) -> usize {
    let mut at = position.min(document.text().len());
    while !document.text().is_char_boundary(at) {
        at -= 1;
    }
    if is_stop(document, at) {
        return at;
    }
    let (before, after) = (previous(document, at), next(document, at));
    match at - before <= after - at {
        true => before,
        false => after,
    }
}
