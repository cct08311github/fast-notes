//! Small rules of editing that need no window.

use std::ops::Range;

use fastnotes_edit::Change;
use unicode_segmentation::UnicodeSegmentation;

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

#[cfg(test)]
mod tests {
    use super::follows;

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
