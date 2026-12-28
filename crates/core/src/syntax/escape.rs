//! Making foreign text safe to insert into a note.

use super::fields::NAMES;

/// Characters in the written form of an identifier.
const ID_LENGTH: usize = 32;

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

/// True when a `)` here could close an attachment target. No more than one
/// identifier is looked back over, so long text stays linear.
fn ends_in_attachment_target(line: &str) -> bool {
    let tail = line.bytes().rev().take(ID_LENGTH + 1);
    let digits = tail.take_while(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let head = line.get(..line.len() - digits.count());
    head.is_some_and(|head| head.ends_with("](a:"))
}

/// Returns `text` in the form that shows as itself, with no mark, format or
/// trailing field, when inserted after `before` on the same line. `\r\n` and
/// `\r` become `\n`.
///
/// Only what is left of the insertion is looked at. Where `before` leaves the
/// mark of an attachment, link, tag or person half written (`[name](a:`,
/// `[[n:`, `#[t:`, `@[n:`), its end already stands right of the insertion and
/// `text` is an identifier, the mark is completed: the caller has to refuse
/// that.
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
            // The same for a target that is only half written there.
            ')' if ends_in_attachment_target(&line) => true,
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
