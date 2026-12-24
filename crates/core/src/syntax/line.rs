//! What kind a line is, decided by its start and the code fence state.

use std::fmt::{self, Write};
use std::ops::Range;

use super::fields::Fields;
use super::inline::{self, Inline, InlineKind};
use super::tail;
use super::MAX_LIST_DEPTH;

/// One source line. All ranges inside it are relative to its start, so that a
/// line that an edit does not touch changes nowhere but in `start`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// Position of the line in the text, in bytes.
    pub start: usize,
    /// Length in bytes, without the `\n`.
    pub len: usize,
    /// What the line is.
    pub kind: LineKind,
    /// The part between the line start marker and the trailing fields.
    pub content: Range<u32>,
    // Boxed, since few lines have fields and all of them would pay for the room.
    fields: Option<Box<Fields>>,
    /// Pieces that cover `content` completely, in order.
    pub inlines: Vec<Inline>,
    fields_start: u32,
    /// Backtick count of the code fence still open after this line, or 0.
    pub(super) fence: u32,
}

/// The kinds of line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    /// Only spaces and tabs.
    Blank,
    /// Opens or closes a code block.
    Fence,
    /// Inside a code block, not parsed.
    Code,
    /// A horizontal rule.
    Rule,
    /// A heading of level 1 to 6.
    Heading(u8),
    /// A quoted line.
    Quote,
    /// A row of a table.
    TableRow,
    /// A list item.
    ListItem(ListItem),
    /// Any other line.
    Paragraph,
}

/// Level, marker and state of a list item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListItem {
    /// 1 to [`MAX_LIST_DEPTH`].
    pub depth: u8,
    /// The bullet or number.
    pub marker: Marker,
    /// The `[..]` after the marker.
    pub state: Option<State>,
}

/// What starts a list item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marker {
    /// `-`, `*` or `+`.
    Bullet(char),
    /// A number followed by `.` or `)`.
    Number {
        /// The number.
        value: u32,
        /// How many digits were written, to keep leading zeros.
        width: u8,
        /// `.` or `)`.
        delimiter: char,
    },
}

impl fmt::Display for Marker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Marker::Bullet(bullet) => f.write_char(bullet),
            Marker::Number {
                value,
                width,
                delimiter,
            } => write!(f, "{value:0w$}{delimiter}", w = usize::from(width)),
        }
    }
}

/// State of a list item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// An open task.
    Todo,
    /// A finished task.
    Done,
    /// A decision.
    Decision,
    /// A risk.
    Risk,
    /// A record of what happened to a task.
    Log,
    /// A day to reach.
    Milestone,
}

impl State {
    const ALL: [State; 6] = [
        State::Todo,
        State::Done,
        State::Decision,
        State::Risk,
        State::Log,
        State::Milestone,
    ];

    fn written(self) -> &'static str {
        match self {
            State::Todo => "[ ]",
            State::Done => "[x]",
            State::Decision => "[!decision]",
            State::Risk => "[!risk]",
            State::Log => "[!log]",
            State::Milestone => "[!milestone]",
        }
    }
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.written())
    }
}

impl Line {
    /// The bytes of the line in the text, without the `\n`.
    pub fn range(&self) -> Range<usize> {
        self.start..self.start + self.len
    }

    /// The values at the end of the line.
    pub fn fields(&self) -> &Fields {
        static NONE: Fields = Fields::NONE;
        self.fields.as_deref().unwrap_or(&NONE)
    }

    /// Number of backticks of the code block that is still open after this
    /// line, or 0. Together with the text it decides how all later lines parse.
    pub fn open_fence(&self) -> u32 {
        self.fence
    }

    /// Parses one line that follows the fence state `fence`.
    /// Returns `None` for a list item that is too deep.
    pub(super) fn parse(source: &str, start: usize, fence: u32) -> Option<Line> {
        let (kind, prefix, fence) = classify(source, fence)?;
        let (fields, content_end, fields_start) = split_fields(source, prefix, kind);
        // Lengths fit in u32 because a text is at most MAX_BYTES long.
        let content = prefix as u32..content_end as u32;
        let inlines = inlines(source, kind, &content);
        Some(Line {
            start,
            len: source.len(),
            kind,
            content,
            fields,
            inlines,
            fields_start: fields_start as u32,
            fence,
        })
    }

    /// Writes the line from its values; `source` supplies the plain content.
    pub(super) fn write(&self, source: &str, out: &mut String) {
        // Writing to a String cannot fail, so the results are dropped.
        match self.kind {
            LineKind::Heading(level) => {
                out.extend(std::iter::repeat_n('#', usize::from(level)));
                out.push(' ');
            }
            LineKind::Quote => out.push_str("> "),
            LineKind::ListItem(item) => {
                out.push_str(indent(source));
                let _ = write!(out, "{} ", item.marker);
                if let Some(state) = item.state {
                    let _ = write!(out, "{state} ");
                }
            }
            _ => {}
        }
        for inline in &self.inlines {
            inline.write(source, out);
        }
        if self.fields.is_some() {
            if self.fields_start > self.content.end {
                out.push(' ');
            }
            let _ = write!(out, "{}", self.fields());
        }
    }
}

/// Splits off the fields that a line of this kind can have.
fn split_fields(source: &str, prefix: usize, kind: LineKind) -> tail::Split {
    let state = match kind {
        LineKind::Heading(_) | LineKind::Quote | LineKind::Paragraph => None,
        LineKind::ListItem(item) => item.state,
        _ => return (None, source.len(), source.len()),
    };
    let text = source.get(prefix..).unwrap_or_default();
    let (fields, end, start) = tail::split(text, state);
    (fields, prefix + end, prefix + start)
}

fn inlines(source: &str, kind: LineKind, content: &Range<u32>) -> Vec<Inline> {
    match kind {
        LineKind::Blank => whole(InlineKind::Text, content),
        LineKind::Fence | LineKind::Rule => whole(InlineKind::Delimiter, content),
        LineKind::Code => whole(InlineKind::Code, content),
        _ => {
            let text = source.get(..content.end as usize).unwrap_or_default();
            inline::parse(text, content.start as usize, kind == LineKind::TableRow)
        }
    }
}

/// One inline over the whole content, for lines that are not parsed further.
fn whole(kind: InlineKind, content: &Range<u32>) -> Vec<Inline> {
    if content.is_empty() {
        return Vec::new();
    }
    vec![Inline::new(content.clone(), kind)]
}

fn indent(source: &str) -> &str {
    let rest = source.trim_start_matches([' ', '\t']);
    source.get(..source.len() - rest.len()).unwrap_or_default()
}

fn backticks(text: &str) -> usize {
    text.len() - text.trim_start_matches('`').len()
}

/// Returns the kind, the length of the start marker and the new fence state.
/// The order of the tests is the order of the table in the specification.
fn classify(source: &str, fence: u32) -> Option<(LineKind, usize, u32)> {
    let ticks = backticks(source);
    let after_ticks = source.get(ticks..).unwrap_or_default();
    let blank = |text: &str| text.bytes().all(|b| b == b' ' || b == b'\t');
    if fence > 0 {
        let closes = ticks >= fence as usize && blank(after_ticks);
        return Some(match closes {
            true => (LineKind::Fence, 0, 0),
            false => (LineKind::Code, 0, fence),
        });
    }
    if ticks >= 3 && !after_ticks.contains('`') {
        return Some((LineKind::Fence, 0, ticks as u32));
    }
    let (kind, prefix) = if blank(source) {
        (LineKind::Blank, 0)
    } else if source.len() >= 3 && source.bytes().all(|b| b == b'-') {
        (LineKind::Rule, 0)
    } else if let Some(level) = heading(source) {
        (LineKind::Heading(level), usize::from(level) + 1)
    } else if source.starts_with("> ") {
        (LineKind::Quote, 2)
    } else if source.len() >= 2 && source.starts_with('|') && source.ends_with('|') {
        (LineKind::TableRow, 0)
    } else if let Some((item, prefix)) = list_item(source)? {
        (LineKind::ListItem(item), prefix)
    } else {
        (LineKind::Paragraph, 0)
    };
    Some((kind, prefix, 0))
}

fn heading(source: &str) -> Option<u8> {
    let level = source.len() - source.trim_start_matches('#').len();
    let spaced = source.as_bytes().get(level) == Some(&b' ');
    ((1..=6).contains(&level) && spaced).then_some(level as u8)
}

/// The outer `None` means too deep, the inner one that this is no list item.
fn list_item(source: &str) -> Option<Option<(ListItem, usize)>> {
    let indent = indent(source);
    let rest = source.get(indent.len()..).unwrap_or_default();
    let Some((marker, marker_len)) = marker(rest) else {
        return Some(None);
    };
    let columns: usize = indent.bytes().map(|b| if b == b'\t' { 4 } else { 1 }).sum();
    let depth = columns / 2 + 1;
    if depth > MAX_LIST_DEPTH {
        return None;
    }
    let mut prefix = indent.len() + marker_len;
    let after = source.get(prefix..).unwrap_or_default();
    let state = State::ALL.into_iter().find(|state| {
        let tail = after.strip_prefix(state.written());
        tail.is_some_and(|tail| tail.starts_with(' '))
    });
    prefix += state.map_or(0, |state| state.written().len() + 1);
    let item = ListItem {
        depth: depth as u8,
        marker,
        state,
    };
    Some(Some((item, prefix)))
}

/// Reads a bullet or number and the space after it.
fn marker(text: &str) -> Option<(Marker, usize)> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).take(10).count();
    let symbol = char::from(*text.as_bytes().get(digits)?);
    let marker = match (digits, symbol) {
        (0, '-' | '*' | '+') => Marker::Bullet(symbol),
        (1..=9, '.' | ')') => Marker::Number {
            value: text.get(..digits)?.parse().ok()?,
            width: digits as u8,
            delimiter: symbol,
        },
        _ => return None,
    };
    let spaced = text.as_bytes().get(digits + 1) == Some(&b' ');
    spaced.then_some((marker, digits + 2))
}
