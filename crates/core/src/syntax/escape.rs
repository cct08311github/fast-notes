//! Making foreign text safe to insert into a note.

use super::fields::NAMES;

/// What precedes a position on its line, as far as line start markers care.
#[derive(Clone, Copy)]
enum Head {
    /// Nothing but blanks and marker characters.
    Markers,
    /// The same followed by digits, where `.` or `)` would make a number.
    Digits,
    /// Ordinary text.
    Body,
}

impl Head {
    fn after(self, c: char) -> Head {
        match (self, c) {
            (_, '\n') => Head::Markers,
            (Head::Markers, ' ' | '\t' | '#' | '-' | '+' | '>') => Head::Markers,
            (Head::Markers | Head::Digits, '0'..='9') => Head::Digits,
            _ => Head::Body,
        }
    }
}

/// True when a colon here could start a value: a field name is only one at the
/// start of the line or after a blank, which every line start marker ends with.
fn ends_in_field_name(line: &str) -> bool {
    NAMES.iter().any(|name| {
        let head = line.strip_suffix(name);
        head.is_some_and(|head| head.is_empty() || head.ends_with([' ', '\t', '\n']))
    })
}

/// Returns `text` in the form that shows as itself, with no mark, format or
/// trailing field, when inserted after `before` on the same line. `\r\n` and
/// `\r` become `\n`.
///
/// Inside a code block or code span nothing should be escaped; the caller
/// decides that.
pub fn escape(before: &str, text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    // The result grows after `before`, so that `due:` can be seen across the join.
    let mut line = before.to_string();
    let backslashes = before.len() - before.trim_end_matches('\\').len();
    if backslashes % 2 == 1 && !text.is_empty() {
        // A lone backslash would swallow the first escape.
        line.push('\\');
    }
    let mut head = before.chars().fold(Head::Markers, Head::after);
    for c in text.chars() {
        let special = match c {
            '\\' | '`' | '*' | '~' | '[' | ']' | '^' | '|' => true,
            ':' => ends_in_field_name(&line),
            // `](` would let a bracket left of the insertion start an attachment target.
            '(' => line.ends_with(']'),
            '#' | '-' | '+' | '>' => matches!(head, Head::Markers),
            '.' | ')' => matches!(head, Head::Digits),
            _ => false,
        };
        if special {
            line.push('\\');
        }
        line.push(c);
        head = head.after(c);
    }
    line.split_off(before.len())
}
