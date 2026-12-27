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
