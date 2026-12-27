//! Splitting the content of a line into flat pieces.
//!
//! One pass from left to right, without recursion. Every search for a partner
//! is either bounded or prepared in advance, so a line takes linear time.

use std::collections::HashMap;
use std::fmt::{self, Write};
use std::ops::Range;

use super::escape::escape;
use super::values::Anchor;
use crate::id::Id;

/// A piece of the content of a line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inline {
    /// Bytes relative to the start of the line.
    pub range: Range<u32>,
    /// The formats that apply to the piece.
    pub style: Style,
    /// What the piece is.
    pub kind: InlineKind,
}

/// Format flags. The three kinds pair on their own and may overlap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    /// `**`
    pub bold: bool,
    /// `*`
    pub italic: bool,
    /// `~~`
    pub strike: bool,
}

/// The kinds of piece.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineKind {
    /// Plain text.
    Text,
    /// A backslash and the punctuation character it stands for.
    Escape,
    /// A code span with its backticks, or a whole line of a code block.
    Code,
    /// Format symbols that found a partner, a fence or a rule.
    Delimiter,
    /// `|` between cells of a table row.
    CellSeparator,
    /// A link to a note or to a block in it.
    Note {
        /// The note.
        id: Id,
        /// The block, if the link names one.
        anchor: Option<Anchor>,
    },
    /// A tag.
    Tag(Id),
    /// A person.
    Person(Id),
    /// A picture or file kept in the vault.
    Attachment {
        /// The attachment.
        id: Id,
        /// True for a picture, written with a leading `!`.
        image: bool,
        /// The description or file name as written, escapes included.
        label: Range<u32>,
    },
}

/// A mark to be inserted into a note. Displayed, it is the text to insert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    /// A link to a note or to a block in it.
    Note {
        /// The note.
        id: Id,
        /// The block, if any.
        anchor: Option<Anchor>,
    },
    /// A tag.
    Tag(Id),
    /// A person.
    Person(Id),
    /// A picture or file.
    Attachment {
        /// The attachment.
        id: Id,
        /// True for a picture.
        image: bool,
        /// Plain description or file name; it is escaped on display.
        label: String,
    },
}

impl fmt::Display for Mark {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Mark::Note { id, anchor } => write_note(f, *id, *anchor),
            Mark::Tag(id) => write!(f, "#[t:{id}]"),
            Mark::Person(id) => write!(f, "@[n:{id}]"),
            Mark::Attachment { id, image, label } => {
                // The label follows `[`, and a mark cannot span lines.
                let label = escape("[", label).replace('\n', " ");
                write_attachment(f, *image, &label, *id)
            }
        }
    }
}

fn write_note(out: &mut impl Write, id: Id, anchor: Option<Anchor>) -> fmt::Result {
    write!(out, "[[n:{id}")?;
    if let Some(anchor) = anchor {
        write!(out, "#^{anchor}")?;
    }
    out.write_str("]]")
}

fn write_attachment(out: &mut impl Write, image: bool, label: &str, id: Id) -> fmt::Result {
    let bang = if image { "!" } else { "" };
    write!(out, "{bang}[{label}](a:{id})")
}

impl Inline {
    pub(super) fn new(range: Range<u32>, kind: InlineKind) -> Inline {
        Inline {
            range,
            style: Style::default(),
            kind,
        }
    }

    /// The range as positions in the line.
    pub(super) fn span(&self) -> Range<usize> {
        self.range.start as usize..self.range.end as usize
    }

    /// Writes the piece; marks come from their values, the rest is content.
    pub(super) fn write(&self, line: &str, out: &mut String) {
        let part = |range: Range<usize>| line.get(range).unwrap_or_default();
        // Writing to a String cannot fail, so the results are dropped.
        let _ = match &self.kind {
            InlineKind::Text | InlineKind::Escape | InlineKind::Code | InlineKind::Delimiter => {
                out.write_str(part(self.span()))
            }
            InlineKind::CellSeparator => out.write_char('|'),
            InlineKind::Note { id, anchor } => write_note(out, *id, *anchor),
            InlineKind::Tag(id) => write!(out, "#[t:{id}]"),
            InlineKind::Person(id) => write!(out, "@[n:{id}]"),
            InlineKind::Attachment { id, image, label } => {
                let label = part(label.start as usize..label.end as usize);
                write_attachment(out, *image, label, *id)
            }
        };
    }
}

#[derive(Clone, Copy)]
enum Emphasis {
    Bold,
    Italic,
    Strike,
}

impl Style {
    fn only(emphasis: Emphasis) -> Style {
        Style {
            bold: matches!(emphasis, Emphasis::Bold),
            italic: matches!(emphasis, Emphasis::Italic),
            strike: matches!(emphasis, Emphasis::Strike),
        }
    }

    fn toggle(&mut self, other: Style) {
        self.bold ^= other.bold;
        self.italic ^= other.italic;
        self.strike ^= other.strike;
    }

    fn contains(self, other: Style) -> bool {
        (self.bold && other.bold) || (self.italic && other.italic) || (self.strike && other.strike)
    }
}

/// What starts at a position.
enum Token {
    Piece(InlineKind),
    Delimiter(Emphasis),
}

/// Splits `text` from `from` to its end. `row` turns `|` into a cell separator.
pub(super) fn parse(text: &str, from: usize, row: bool) -> Vec<Inline> {
    let mut lexer = Lexer {
        text,
        row,
        runs: backtick_runs(text, from),
        pieces: Vec::new(),
        openers: [None; 3],
    };
    let mut at = from;
    let mut plain = from;
    while at < text.len() {
        let Some((end, token)) = lexer.token(at) else {
            at += 1;
            continue;
        };
        lexer.push(plain..at, InlineKind::Text);
        match token {
            Token::Piece(kind) => {
                if kind == InlineKind::CellSeparator {
                    // Formats do not reach from one cell into another.
                    lexer.openers = [None; 3];
                }
                lexer.push(at..end, kind);
            }
            Token::Delimiter(emphasis) => lexer.delimiter(at..end, emphasis),
        }
        at = end;
        plain = end;
    }
    lexer.push(plain..at, InlineKind::Text);
    finish(lexer.pieces)
}

/// Sets the style of every piece and joins neighbouring text.
fn finish(mut pieces: Vec<Inline>) -> Vec<Inline> {
    let mut open = Style::default();
    for piece in &mut pieces {
        if piece.kind == InlineKind::Delimiter {
            // A paired delimiter carries its own flag until here.
            let own = piece.style;
            if open.contains(own) {
                open.toggle(own);
                piece.style = open;
            } else {
                piece.style = open;
                open.toggle(own);
            }
        } else {
            piece.style = open;
        }
    }
    pieces.dedup_by(|next, previous| {
        let join = next.kind == InlineKind::Text
            && previous.kind == InlineKind::Text
            && next.style == previous.style;
        if join {
            previous.range.end = next.range.end;
        }
        join
    });
    // Lines are kept as long as the document, so spare room is given back.
    pieces.shrink_to_fit();
    pieces
}

/// A maximal row of backticks and where a code span opened by it would end.
struct Run {
    start: usize,
    end: usize,
    /// Start of the next run of the same length.
    close: Option<usize>,
    /// The same for one backtick less, needed when the first one is escaped.
    close_escaped: Option<usize>,
}

/// Finds all runs and their partners, the partners in one backward pass.
fn backtick_runs(text: &str, from: usize) -> Vec<Run> {
    let bytes = text.as_bytes();
    let mut runs: Vec<Run> = Vec::new();
    for (at, _) in bytes.iter().enumerate().skip(from).filter(|b| *b.1 == b'`') {
        match runs.last_mut() {
            Some(run) if run.end == at => run.end += 1,
            _ => runs.push(Run {
                start: at,
                end: at + 1,
                close: None,
                close_escaped: None,
            }),
        }
    }
    let mut seen = HashMap::new();
    for run in runs.iter_mut().rev() {
        let length = run.end - run.start;
        run.close = seen.get(&length).copied();
        run.close_escaped = seen.get(&(length - 1)).copied();
        seen.insert(length, run.start);
    }
    runs
}

struct Lexer<'a> {
    text: &'a str,
    row: bool,
    runs: Vec<Run>,
    pieces: Vec<Inline>,
    /// Per format, the piece that may still open a pair.
    openers: [Option<usize>; 3],
}

impl Lexer<'_> {
    fn push(&mut self, range: Range<usize>, kind: InlineKind) {
        if !range.is_empty() {
            let range = range.start as u32..range.end as u32;
            self.pieces.push(Inline::new(range, kind));
        }
    }

    fn byte(&self, at: usize) -> Option<u8> {
        self.text.as_bytes().get(at).copied()
    }

    /// Recognises what starts at `at` and returns where it ends.
    fn token(&self, at: usize) -> Option<(usize, Token)> {
        let next = self.byte(at + 1);
        let piece = |(end, kind)| (end, Token::Piece(kind));
        match self.byte(at)? {
            b'\\' if next?.is_ascii_punctuation() => Some(piece((at + 2, InlineKind::Escape))),
            b'`' => self.code(at).map(piece),
            b'*' if next == Some(b'*') => Some((at + 2, Token::Delimiter(Emphasis::Bold))),
            b'*' => Some((at + 1, Token::Delimiter(Emphasis::Italic))),
            b'~' if next == Some(b'~') => Some((at + 2, Token::Delimiter(Emphasis::Strike))),
            b'|' if self.row => Some(piece((at + 1, InlineKind::CellSeparator))),
            b'#' => self.reference(at, "#[t:", InlineKind::Tag).map(piece),
            b'@' => self.reference(at, "@[n:", InlineKind::Person).map(piece),
            b'[' => self
                .note(at)
                .or_else(|| self.attachment(at, false))
                .map(piece),
            b'!' if next == Some(b'[') => self.attachment(at, true).map(piece),
            _ => None,
        }
    }

    /// Delimiters are kept as text until a partner is found.
    fn delimiter(&mut self, range: Range<usize>, emphasis: Emphasis) {
        let blank = |byte| matches!(byte, b' ' | b'\t');
        let before = range.start.checked_sub(1).and_then(|at| self.byte(at));
        let can_close = before.is_some_and(|b| !blank(b));
        let can_open = self.byte(range.end).is_some_and(|b| !blank(b));
        let index = self.pieces.len();
        self.push(range.clone(), InlineKind::Text);
        let slot = emphasis as usize;
        let opener = self.openers.get(slot).copied().flatten().filter(|&open| {
            // The content between the two must not be empty.
            let end = self.pieces.get(open).map(|piece| piece.span().end);
            can_close && end.is_some_and(|end| end < range.start)
        });
        if let Some(open) = opener {
            for paired in [open, index] {
                if let Some(piece) = self.pieces.get_mut(paired) {
                    piece.kind = InlineKind::Delimiter;
                    piece.style = Style::only(emphasis);
                }
            }
        }
        if let Some(pending) = self.openers.get_mut(slot) {
            if opener.is_some() {
                *pending = None;
            } else if can_open {
                *pending = Some(index);
            }
        }
    }

    /// The run holding the backtick at `at`, if `at` is its first or second one.
    fn run(&self, at: usize) -> Option<(&Run, Option<usize>)> {
        let after = self.runs.partition_point(|run| run.start <= at);
        let run = self.runs.get(after.checked_sub(1)?)?;
        let close = if at == run.start {
            run.close
        } else {
            run.close_escaped
        };
        Some((run, close))
    }

    /// A code span, or else the whole run as text.
    fn code(&self, at: usize) -> Option<(usize, InlineKind)> {
        let (run, close) = self.run(at)?;
        Some(match close {
            Some(close) => (close + (run.end - at), InlineKind::Code),
            None => (run.end, InlineKind::Text),
        })
    }

    /// A tag or a person: a fixed opening, an identifier and `]`.
    fn reference(
        &self,
        at: usize,
        opening: &str,
        kind: fn(Id) -> InlineKind,
    ) -> Option<(usize, InlineKind)> {
        let rest = self.text.get(at..)?.strip_prefix(opening)?;
        let id = Id::parse(rest.get(..32)?)?;
        rest.get(32..)?.starts_with(']').then(|| {
            let end = at + opening.len() + 33;
            (end, kind(id))
        })
    }

    fn note(&self, at: usize) -> Option<(usize, InlineKind)> {
        let rest = self.text.get(at..)?.strip_prefix("[[n:")?;
        let id = Id::parse(rest.get(..32)?)?;
        let mut tail = rest.get(32..)?;
        let mut anchor = None;
        if let Some(named) = tail.strip_prefix("#^") {
            // Looking at 17 bytes at most is enough to refuse a longer name.
            let length = named
                .bytes()
                .take_while(u8::is_ascii_alphanumeric)
                .take(17)
                .count();
            anchor = Some(Anchor::parse(named.get(..length)?)?);
            tail = named.get(length..)?;
        }
        let tail = tail.strip_prefix("]]")?;
        Some((
            self.text.len() - tail.len(),
            InlineKind::Note { id, anchor },
        ))
    }

    fn attachment(&self, at: usize, image: bool) -> Option<(usize, InlineKind)> {
        let label_start = at + if image { 2 } else { 1 };
        let label_end = self.label_end(label_start)?;
        let rest = self.text.get(label_end..)?.strip_prefix("](a:")?;
        let id = Id::parse(rest.get(..32)?)?;
        let tail = rest.get(32..)?.strip_prefix(')')?;
        let kind = InlineKind::Attachment {
            id,
            image,
            label: label_start as u32..label_end as u32,
        };
        Some((self.text.len() - tail.len(), kind))
    }

    /// Finds the `]` that ends a label. Stopping at the next `[` keeps the
    /// searches of one line from overlapping.
    fn label_end(&self, mut at: usize) -> Option<usize> {
        loop {
            match self.byte(at)? {
                b']' => return Some(at),
                b'[' => return None,
                b'|' if self.row => return None,
                b'\\' if self.byte(at + 1)?.is_ascii_punctuation() => at += 2,
                // A code span has priority over the mark around it.
                b'`' => match self.run(at)? {
                    (_, Some(_)) => return None,
                    (run, None) => at = run.end,
                },
                _ => at += 1,
            }
        }
    }
}
