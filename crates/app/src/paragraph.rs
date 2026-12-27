//! What one line shows: its text, the formats on it, its chips and the way between
//! the shown text and the source.

use std::collections::HashMap;
use std::ops::Range;

use fastnotes_core::id::Id;
use fastnotes_core::syntax::{
    Document, Inline, InlineKind, Line, LineKind, LogKind, Marker, Repeat, State, Style,
};
use fastnotes_edit::SegmentStyle;

/// Names of the people, notes and tags a text refers to.
pub type Names = HashMap<Id, String>;

/// What stands in front of a list item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sign {
    /// A dot.
    Bullet,
    /// A number as written, such as `2.`.
    Number(String),
    /// A check box, checked or not.
    Task(bool),
    /// A word for a decision, risk, log or milestone.
    Word(&'static str),
}

/// What a line is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An ordinary or empty line.
    Text,
    /// A heading, level 1 to 6.
    Heading(u8),
    /// A list item.
    Item {
        /// Level, from 1.
        depth: u8,
        /// What stands in front.
        sign: Sign,
    },
    /// A quoted line.
    Quote,
    /// A line of a code block.
    Code,
    /// The line that opens or closes a code block.
    Fence,
    /// A row of a table.
    Table,
    /// A horizontal rule.
    Rule,
}

/// What a chip stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipKind {
    /// A mentioned person.
    Person,
    /// Who does the task.
    Assignee,
    /// A link to a note.
    Note,
    /// An attachment.
    Attachment,
    /// A tag.
    Tag,
    /// The day a task is due.
    Due,
    /// Another field from the end of a line.
    Field,
}

/// A piece of shown text drawn as one object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
    /// Bytes of the shown text.
    pub range: Range<usize>,
    /// What it stands for.
    pub kind: ChipKind,
}

/// A format over a piece of shown text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    /// Bytes of the shown text.
    pub range: Range<usize>,
    /// Bold, italic, struck out.
    pub style: Style,
    /// In a monospaced font.
    pub code: bool,
    /// A mark of the syntax, shown dimmed.
    pub dim: bool,
}

/// A piece of the source and what is shown for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// Bytes of the shown text, none if the source is hidden.
    pub shown: Range<usize>,
    /// Bytes of the source line.
    pub source: Range<usize>,
    /// The shown bytes are the source bytes; otherwise the piece is one object.
    pub copy: bool,
}

/// The way between shown and source positions. The segments cover both, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Map {
    /// The pieces.
    pub segments: Vec<Segment>,
}

impl Map {
    /// The position in the source line for a position in the shown text.
    pub fn to_source(&self, shown: usize) -> usize {
        let after = self.segments.partition_point(|s| s.shown.end <= shown);
        match self.segments.get(after) {
            Some(s) if s.copy => s.source.start + shown.saturating_sub(s.shown.start),
            Some(s) => s.source.start,
            // The end of what is shown, before anything hidden behind it.
            None => self
                .segments
                .iter()
                .rev()
                .find(|s| !s.shown.is_empty())
                .map_or(0, |s| s.source.end),
        }
    }

    /// The position in the shown text for a position in the source line.
    pub fn to_shown(&self, source: usize) -> usize {
        let after = self.segments.partition_point(|s| s.source.end <= source);
        match self.segments.get(after) {
            Some(s) if s.copy => s.shown.start + source.saturating_sub(s.source.start),
            Some(s) => s.shown.start,
            None => self.segments.last().map_or(0, |s| s.shown.end),
        }
    }
}

/// Text an input method has not committed yet, as a line shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Composed {
    /// Bytes of the shown text.
    pub range: Range<usize>,
    /// The caret of the input method, in the shown text.
    pub cursor: usize,
    /// Its parts, in the shown text.
    pub segments: Vec<(Range<usize>, SegmentStyle)>,
}

/// One line as the screen shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paragraph {
    /// What the line is.
    pub kind: Kind,
    /// The shown text.
    pub text: String,
    /// Formats, in order.
    pub runs: Vec<Run>,
    /// Chips, in order.
    pub chips: Vec<Chip>,
    /// The cells of a table row shown as a table, as ranges of `text`.
    pub cells: Vec<Range<usize>>,
    /// Shown and source positions.
    pub map: Map,
    /// The composition, if it is in this line.
    pub composed: Option<Composed>,
}

impl Paragraph {
    /// Puts composed text in at a position of the source line, in the format of
    /// that place. `cursor` and `segments` are bytes of `text`. The source
    /// positions of the rest stay as they are.
    pub fn compose(
        &mut self,
        source: usize,
        text: &str,
        cursor: usize,
        segments: &[(Range<usize>, SegmentStyle)],
    ) {
        if text.is_empty() {
            return;
        }
        let at = self.map.to_shown(source);
        // The same length, so that the positions of the input method still hold.
        let text: String = text
            .chars()
            .map(|c| match hostile(c) {
                true => "?".repeat(c.len_utf8()),
                false => c.to_string(),
            })
            .collect();
        let added = text.len();
        // The text before, unless it is a mark; then the text behind, likewise.
        let near = |run: Option<&Run>| run.filter(|r| !r.dim).map(|r| (r.style, r.code));
        let before = self
            .runs
            .iter()
            .find(|r| r.range.start < at && at <= r.range.end);
        let after = self
            .runs
            .iter()
            .find(|r| r.range.start <= at && at < r.range.end);
        let (style, code) = near(before).or_else(|| near(after)).unwrap_or_default();
        self.text.insert_str(at, &text);
        let mut runs = Vec::with_capacity(self.runs.len() + 2);
        for run in self.runs.drain(..) {
            if run.range.start < at && run.range.end > at {
                let mut head = run.clone();
                head.range.end = at;
                runs.push(head);
                let mut tail = run;
                tail.range = at + added..tail.range.end + added;
                runs.push(tail);
            } else {
                let mut run = run;
                if run.range.start >= at {
                    run.range = run.range.start + added..run.range.end + added;
                }
                runs.push(run);
            }
        }
        let place = runs.partition_point(|r| r.range.start < at);
        runs.insert(
            place,
            Run {
                range: at..at + added,
                style,
                code,
                dim: false,
            },
        );
        self.runs = runs;
        for chip in &mut self.chips {
            // The name of a file is shown as written, so text can be composed in it.
            let file = chip.kind == ChipKind::Attachment;
            if file && chip.range.start <= at && at <= chip.range.end {
                chip.range.end += added;
            } else if chip.range.start >= at {
                chip.range = chip.range.start + added..chip.range.end + added;
            }
        }
        for cell in &mut self.cells {
            if cell.start > at {
                cell.start += added;
            }
            if cell.end >= at {
                cell.end += added;
            }
        }
        let mut pieces = Vec::with_capacity(self.map.segments.len() + 2);
        let mut placed = false;
        let preedit = Segment {
            shown: at..at + added,
            source: source..source,
            copy: false,
        };
        for piece in self.map.segments.drain(..) {
            if !placed && piece.copy && piece.shown.start < at && at < piece.shown.end {
                let head = at - piece.shown.start;
                pieces.push(Segment {
                    shown: piece.shown.start..at,
                    source: piece.source.start..piece.source.start + head,
                    copy: true,
                });
                pieces.push(preedit.clone());
                pieces.push(Segment {
                    shown: at + added..piece.shown.end + added,
                    source: piece.source.start + head..piece.source.end,
                    copy: true,
                });
                placed = true;
            } else if piece.source.start >= source {
                if !placed {
                    pieces.push(preedit.clone());
                    placed = true;
                }
                let shown = piece.shown.start + added..piece.shown.end + added;
                pieces.push(Segment { shown, ..piece });
            } else {
                pieces.push(piece);
            }
        }
        if !placed {
            pieces.push(preedit);
        }
        self.map.segments = pieces;
        let cursor = (0..=cursor.min(added))
            .rev()
            .find(|&c| text.is_char_boundary(c))
            .unwrap_or(0);
        self.composed = Some(Composed {
            range: at..at + added,
            cursor: at + cursor,
            segments: segments
                .iter()
                .map(|(r, style)| (at + r.start.min(added)..at + r.end.min(added), *style))
                .collect(),
        });
    }
}

/// Characters that are not seen, or that reorder their neighbours: those Unicode lists
/// as `Default_Ignorable_Code_Point` (DerivedCoreProperties.txt, which has all of
/// `Bidi_Control` of PropList.txt), and the separators and annotation marks. Left out are
/// the joiners and variation selectors, which emoji, some scripts and names need.
pub(crate) fn hostile(c: char) -> bool {
    (c.is_control() && c != '\t')
        || matches!(
            c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}'
        )
        || matches!(c, '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}' | '\u{3164}')
        || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        || matches!(c, '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}')
        || matches!(c, '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e00ff}')
        || matches!(c, '\u{e01f0}'..='\u{e0fff}')
}

fn visible_mark(c: char) -> String {
    format!("‹{:04X}›", u32::from(c))
}

/// The text with visible marks in place of characters that hide or reorder others.
pub fn clean(text: &str) -> String {
    text.chars()
        .map(|c| {
            if hostile(c) {
                visible_mark(c)
            } else {
                c.to_string()
            }
        })
        .collect()
}

#[derive(Clone, Copy, Default)]
struct Format {
    style: Style,
    code: bool,
    dim: bool,
}

struct Builder<'a> {
    source: &'a str,
    names: &'a Names,
    caret: bool,
    out: Paragraph,
}

impl Builder<'_> {
    fn push(&mut self, shown: &str, source: Range<usize>, copy: bool, format: Format) {
        let start = self.out.text.len();
        self.out.text.push_str(shown);
        let shown = start..self.out.text.len();
        if !shown.is_empty() {
            self.out.runs.push(Run {
                range: shown.clone(),
                style: format.style,
                code: format.code,
                dim: format.dim,
            });
        }
        self.out.map.segments.push(Segment {
            shown,
            source,
            copy,
        });
    }

    /// Source text shown as it is, except for hostile characters.
    fn copy(&mut self, range: Range<usize>, format: Format) {
        let text = self.source.get(range.clone()).unwrap_or_default();
        let mut from = range.start;
        for (at, c) in text.char_indices().filter(|&(_, c)| hostile(c)) {
            let at = range.start + at;
            self.plain(from..at, format);
            from = at + c.len_utf8();
            let dim = Format {
                dim: true,
                ..format
            };
            self.push(&visible_mark(c), at..from, false, dim);
        }
        self.plain(from..range.end, format);
    }

    fn plain(&mut self, range: Range<usize>, format: Format) {
        if range.is_empty() {
            return;
        }
        let text = self.source.get(range.clone()).unwrap_or_default();
        self.push(text, range, true, format);
    }

    /// A mark of the syntax: dimmed in the line with the caret, hidden elsewhere.
    fn mark(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        if self.caret {
            let dim = Format {
                dim: true,
                ..Format::default()
            };
            self.copy(range, dim);
        } else {
            self.push("", range, false, Format::default());
        }
    }

    fn chip(&mut self, shown: &str, source: Range<usize>, kind: ChipKind, format: Format) {
        let start = self.out.text.len();
        self.push(&clean(shown), source, false, format);
        self.out.chips.push(Chip {
            range: start..self.out.text.len(),
            kind,
        });
    }

    fn name(&self, id: &Id) -> &str {
        self.names.get(id).map_or("?", String::as_str)
    }

    /// The name behind `[n:…]` in a field.
    fn referred(&self, value: &str) -> String {
        let id = value
            .trim_start_matches(['@', '#', '['])
            .split_once(':')
            .and_then(|(_, rest)| Id::parse(rest.trim_end_matches(']')));
        id.map_or_else(|| value.to_string(), |id| self.name(&id).to_string())
    }

    fn inline(&mut self, line: &Line, inline: &Inline) {
        let range = inline.range.start as usize..inline.range.end as usize;
        let format = Format {
            style: inline.style,
            ..Format::default()
        };
        let part = self.source.get(range.clone()).unwrap_or_default();
        match &inline.kind {
            InlineKind::Text => self.copy(range, format),
            InlineKind::Escape => {
                let slash = range.start + 1;
                self.mark(range.start..slash.min(range.end));
                self.copy(slash.min(range.end)..range.end, format);
            }
            InlineKind::Code => {
                let code = Format {
                    code: true,
                    ..format
                };
                if line.kind == LineKind::Code {
                    return self.copy(range, code);
                }
                let ticks = part.len() - part.trim_start_matches('`').len();
                let inner = range.start + ticks..(range.end - ticks).max(range.start + ticks);
                self.mark(range.start..inner.start);
                self.copy(inner.clone(), code);
                self.mark(inner.end..range.end);
            }
            InlineKind::Delimiter | InlineKind::CellSeparator => self.mark(range),
            InlineKind::Note { id, .. } => {
                let name = self.name(id).to_string();
                self.chip(&name, range, ChipKind::Note, format);
            }
            InlineKind::Tag(id) => {
                let name = format!("#{}", self.name(id));
                self.chip(&name, range, ChipKind::Tag, format);
            }
            InlineKind::Person(id) => {
                let task = matches!(line.kind, LineKind::ListItem(item)
                    if matches!(item.state, Some(State::Todo | State::Done)));
                let kind = match task && range.start == line.content.start as usize {
                    true => ChipKind::Assignee,
                    false => ChipKind::Person,
                };
                let name = format!("@{}", self.name(id));
                self.chip(&name, range, kind, format);
            }
            InlineKind::Attachment { label, .. } => {
                let label = label.start as usize..label.end as usize;
                self.mark(range.start..label.start);
                let start = self.out.text.len();
                self.copy(label.clone(), format);
                self.out.chips.push(Chip {
                    range: start..self.out.text.len(),
                    kind: ChipKind::Attachment,
                });
                // The bracket is a mark; the target behind it holds an id, which is
                // never shown.
                let bracket = (label.end + 1).min(range.end);
                self.mark(label.end..bracket);
                self.push("", bracket..range.end, false, Format::default());
            }
        }
    }

    /// The fields at the end of a line, each as a chip; the name of the line is
    /// not shown. They are never shown as written.
    fn fields(&mut self, from: usize) {
        let mut at = from;
        while at < self.source.len() {
            let rest = self.source.get(at..).unwrap_or_default();
            if rest.starts_with(' ') {
                self.plain(at..at + 1, Format::default());
                at += 1;
                continue;
            }
            let end = at + word(rest);
            let written = self.source.get(at..end).unwrap_or_default();
            if written.starts_with('^') {
                self.push("", at..end, false, Format::default());
            } else {
                let (text, kind) = self.field(written);
                self.chip(&text, at..end, kind, Format::default());
            }
            at = end;
        }
    }

    fn field(&self, written: &str) -> (String, ChipKind) {
        if let Some(person) = written.strip_prefix('@') {
            return (format!("@{}", self.referred(person)), ChipKind::Assignee);
        }
        let (key, value) = written.split_once(':').unwrap_or(("", written));
        let value = match key {
            "due" | "limit" if value == "tbd" => "未定".to_string(),
            "to" => unquote(value),
            _ => self.referred(value),
        };
        let text = match key {
            "due" => return (format!("到期 {value}"), ChipKind::Due),
            "limit" => format!("期限 {value}"),
            "proj" => format!("專案 {value}"),
            "focus" => format!("重點 {value}"),
            "rep" => Repeat::parse(&value).map_or(value, |every| repeat_word(every).into()),
            "k" => LogKind::parse(&value).map_or(value, |kind| log_word(kind).into()),
            "done" => format!("完成 {value}"),
            "by" => format!("記錄 {value}"),
            "on" => format!("日期 {value}"),
            "to" => format!("→ {value}"),
            "pct" => format!("進度 {value}"),
            "from" => format!("自 {value}"),
            "until" => format!("至 {value}"),
            "replaces" => "取代先前決議".to_string(),
            _ => value,
        };
        (text, ChipKind::Field)
    }
}

/// A quoted value without the quotes around it and the backslashes that keep quotes and
/// backslashes inside it.
fn unquote(value: &str) -> String {
    let inner = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
    let mut chars = inner.unwrap_or(value).chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            c => out.push(c),
        }
    }
    out
}

fn repeat_word(every: Repeat) -> &'static str {
    match every {
        Repeat::Weekly => "每週",
        Repeat::Monthly => "每月",
        Repeat::Quarterly => "每季",
        Repeat::Halfyearly => "每半年",
        Repeat::Yearly => "每年",
    }
}

fn log_word(kind: LogKind) -> &'static str {
    match kind {
        LogKind::Note => "說明",
        LogKind::Reply => "回覆",
        LogKind::Wait => "等回覆",
        LogKind::Help => "需要主管",
        LogKind::Resume => "繼續",
        LogKind::Due => "改期",
        LogKind::Assign => "改派",
        LogKind::Done => "完成",
        LogKind::Reopen => "重新開啟",
    }
}

/// Length of the field word at the start: up to a space outside quotes.
fn word(text: &str) -> usize {
    let (mut quoted, mut escaped) = (false, false);
    for (at, c) in text.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ' ' if !quoted => return at,
            _ => {}
        }
    }
    text.len()
}

fn kind_of(kind: LineKind) -> Kind {
    match kind {
        LineKind::Blank | LineKind::Paragraph => Kind::Text,
        LineKind::Fence => Kind::Fence,
        LineKind::Code => Kind::Code,
        LineKind::Rule => Kind::Rule,
        LineKind::Heading(level) => Kind::Heading(level),
        LineKind::Quote => Kind::Quote,
        LineKind::TableRow => Kind::Table,
        LineKind::ListItem(item) => {
            let sign = match (item.state, item.marker) {
                (Some(State::Todo), _) => Sign::Task(false),
                (Some(State::Done), _) => Sign::Task(true),
                (Some(State::Decision), _) => Sign::Word("決議"),
                (Some(State::Risk), _) => Sign::Word("風險"),
                (Some(State::Log), _) => Sign::Word("紀錄"),
                (Some(State::Milestone), _) => Sign::Word("里程碑"),
                (None, Marker::Bullet(_)) => Sign::Bullet,
                (None, number) => Sign::Number(number.to_string()),
            };
            Kind::Item {
                depth: item.depth,
                sign,
            }
        }
    }
}

/// What line `number` shows; `caret` says that the caret is in it. A number past
/// the end gives an empty line.
pub fn paragraph(document: &Document, number: usize, caret: bool, names: &Names) -> Paragraph {
    let line = document.lines().get(number);
    let source = line
        .and_then(|line| document.text().get(line.range()))
        .unwrap_or_default();
    let mut builder = Builder {
        source,
        names,
        caret,
        out: Paragraph {
            kind: line.map_or(Kind::Text, |line| kind_of(line.kind)),
            text: String::new(),
            runs: Vec::new(),
            chips: Vec::new(),
            cells: Vec::new(),
            map: Map::default(),
            composed: None,
        },
    };
    let Some(line) = line else {
        return builder.out;
    };
    if matches!(line.kind, LineKind::Fence | LineKind::Rule) {
        builder.mark(0..source.len());
        return builder.out;
    }
    let content = line.content.start as usize..line.content.end as usize;
    builder.mark(0..content.start);
    let table = line.kind == LineKind::TableRow && !caret;
    let mut cell = None;
    for inline in &line.inlines {
        if table && inline.kind == InlineKind::CellSeparator {
            if let Some(start) = cell {
                builder.out.cells.push(start..builder.out.text.len());
            }
            builder.inline(line, inline);
            cell = Some(builder.out.text.len());
        } else {
            builder.inline(line, inline);
        }
    }
    builder.fields(content.end);
    builder.out
}
