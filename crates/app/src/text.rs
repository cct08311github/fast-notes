//! Small rules of editing that need no window.

use std::ops::Range;

use fastnotes_edit::Change;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// The word, run of spaces or sign at a byte offset of a line. At the end of the
/// line it is the last one.
pub fn word_at(line: &str, at: usize) -> Range<usize> {
    let mut last = 0..0;
    for (start, word) in line.split_word_bound_indices() {
        last = start..start + word.len();
        if at < last.end {
            break;
        }
    }
    last
}

/// Where a place of a text is after someone else changed the text: as far from the start
/// or the end as before, if it is not in what they changed.
pub fn follows(old: &str, new: &str, at: usize) -> usize {
    let (old, new) = (old.as_bytes(), new.as_bytes());
    let same = |(a, b): &(&u8, &u8)| a == b;
    let start = old.iter().zip(new).take_while(same).count();
    if at <= start {
        return at;
    }
    let most = old.len().min(new.len()) - start;
    let ends = old.iter().rev().zip(new.iter().rev()).take(most);
    let end = ends.take_while(same).count();
    match old.len().checked_sub(at) {
        Some(left) if left <= end => new.len() - left,
        _ => start,
    }
}

/// The new number of a line after a change, none if the line was replaced.
pub fn moved(line: usize, change: Change) -> Option<usize> {
    if line < change.first {
        Some(line)
    } else if line >= change.first + change.removed {
        Some(line - change.removed + change.added)
    } else {
        None
    }
}

/// The UTF-16 positions of a text, found once, as DirectWrite counts in those and the
/// text in bytes.
#[derive(Debug, Default)]
pub struct Units(Vec<u32>);

impl Units {
    /// Of this text.
    pub fn new(text: &str) -> Units {
        let mut before = Vec::with_capacity(text.len() + 1);
        let mut units = 0;
        for c in text.chars() {
            before.resize(before.len() + c.len_utf8(), units);
            units += c.len_utf16() as u32;
        }
        before.push(units);
        Units(before)
    }

    /// The position in units of a byte position; past the end means the end.
    pub fn at(&self, byte: usize) -> u32 {
        let found = self.0.get(byte).or(self.0.last());
        found.copied().unwrap_or(0)
    }

    /// The byte position of a position in units; inside a character means its start.
    pub fn byte(&self, unit: u32) -> usize {
        let after = self.0.partition_point(|&u| u <= unit);
        let start = after.checked_sub(1).map_or(0, |last| self.at(last));
        self.0.partition_point(|&u| u < start)
    }
}

/// Cuts a range of a text into pieces of at most about `most` bytes, to be laid out one
/// below the other: the work of laying out grows much faster than the length. A cut is
/// made after a space if there is one near, never inside a character, and never inside
/// one of the `whole` ranges, which are in order; such a range may make a piece longer.
/// There is at least one piece.
pub fn pieces(
    text: &str,
    range: Range<usize>,
    whole: &[Range<usize>],
    most: usize,
) -> Vec<Range<usize>> {
    let mut pieces = Vec::new();
    let mut start = range.start;
    while range.end - start > most {
        let mut cut = start + most;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        let near = text.as_bytes().get(cut - most / 8..cut).unwrap_or_default();
        if let Some(space) = near.iter().rposition(|&b| b == b' ') {
            cut = cut - near.len() + space + 1;
        } else {
            // Not between a character and what belongs to it.
            let mut at = cut;
            while at > cut - most / 8 && !(text.is_char_boundary(at) && boundary(text, at)) {
                at -= 1;
            }
            if text.is_char_boundary(at) {
                cut = at;
            }
        }
        let after = whole.partition_point(|r| r.end <= cut);
        if let Some(inside) = whole.get(after).filter(|r| r.start < cut) {
            cut = match inside.start > start {
                true => inside.start,
                false => inside.end,
            };
        }
        if cut <= start || cut >= range.end {
            break;
        }
        pieces.push(start..cut);
        start = cut;
    }
    pieces.push(start..range.end);
    pieces
}

/// Whether a grapheme ends at a byte position of a text.
fn boundary(text: &str, at: usize) -> bool {
    let mut cursor = GraphemeCursor::new(at, text.len(), true);
    cursor.is_boundary(text, 0).unwrap_or(true)
}

/// The piece of a line that a point is in, by the places of the pieces: columns are side
/// by side, the pieces of one column one below the other, listed in that order.
pub fn piece_at(places: &[(f32, f32)], x: f32, y: f32) -> usize {
    // A little to the left of a column still counts as in it.
    let column = places.iter().rev().find(|place| x >= place.0 - 6.0);
    let column = column.or(places.first()).map_or(0.0, |place| place.0);
    let mut inside = places.iter().enumerate().filter(|(_, p)| p.0 == column);
    let first = inside.next().map_or(0, |(at, _)| at);
    let last = inside.take_while(|(_, place)| y >= place.1).last();
    last.map_or(first, |(at, _)| at)
}

#[cfg(test)]
mod tests {
    use super::{follows, piece_at, pieces, Units};

    #[test]
    fn units_and_bytes_agree() {
        let text = "a記𠀀b";
        let units = Units::new(text);
        let at: Vec<u32> = (0..=text.len()).map(|byte| units.at(byte)).collect();
        assert_eq!(at, [0, 1, 1, 1, 2, 2, 2, 2, 4, 5]);
        let bytes: Vec<usize> = (0..7).map(|unit| units.byte(unit)).collect();
        assert_eq!(bytes, [0, 1, 4, 4, 8, 9, 9]);
        assert_eq!((Units::new("").at(3), Units::new("").byte(3)), (0, 0));
    }

    #[test]
    fn a_long_text_is_cut_without_loss() {
        let check = |text: &str, whole: &[std::ops::Range<usize>], most| {
            let all = pieces(text, 0..text.len(), whole, most);
            let joined: String = all.iter().map(|r| &text[r.clone()]).collect();
            assert_eq!(joined, text);
            all
        };
        assert_eq!(check("", &[], 16), vec![0..0]);
        assert_eq!(check("short", &[], 16).len(), 1);
        let all = check(&"記".repeat(100), &[], 16);
        assert!(all.len() > 1 && all.iter().all(|r| r.len() <= 16));
        let all = check(&"word ".repeat(20), &[], 32);
        assert!(all.iter().all(|r| r.start % 5 == 0), "{all:?}");
        // A letter keeps its accent.
        let all = check(&"e\u{301}".repeat(40), &[], 16);
        assert!(all.iter().all(|r| r.start % 3 == 0), "{all:?}");
        let all = check(&"x".repeat(60), &[10..20, 30..55], 16);
        assert!(all.iter().all(|r| ![10..20, 30..55]
            .iter()
            .any(|w| w.start < r.start && r.start < w.end)));
    }

    #[test]
    fn a_point_is_found_in_its_column_and_then_its_piece() {
        let places = [(0.0, 0.0), (0.0, 40.0), (100.0, 0.0), (100.0, 80.0)];
        assert_eq!(piece_at(&places, -1.0e5, 50.0), 1);
        assert_eq!(piece_at(&places, 50.0, -3.0), 0);
        assert_eq!(piece_at(&places, 95.0, 90.0), 3);
        assert_eq!(piece_at(&places, 1.0e5, 10.0), 2);
    }

    #[test]
    fn a_place_stays_with_the_text_around_it() {
        assert_eq!(follows("ab cd", "ab cd", 3), 3);
        assert_eq!(follows("ab cd", "x ab cd", 3), 5);
        assert_eq!(follows("ab cd", "ab cd x", 3), 3);
        assert_eq!(follows("ab cd ef", "ab ef", 4), 3);
        assert_eq!(follows("aaa", "aaaa", 3), 3);
        assert_eq!(follows("aaa", "a", 3), 1);
        assert_eq!(follows("ab", "", 2), 0);
    }
}
