//! Notes as files of other programs. What is written is what the screen shows: names
//! in place of ids, and characters that would hide or reorder others as visible marks.

mod archive;
mod fields;
mod html;
mod inert;
mod markdown;
mod plain;
mod table;
mod template;
mod word;
mod xml;
mod zip;

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::Document;
use fastnotes_note::Note;
use fastnotes_work::{Block, NoteKind, NoteWork, Target};

use crate::day::day_words;
use crate::paragraph::{hostile, paragraph, Kind, Names, Paragraph, Run};

/// A kind of file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Word.
    Word,
    /// A page for a browser, in one file.
    Html,
    /// Markdown.
    Markdown,
    /// Text alone.
    Plain,
}

impl Format {
    /// The end of the file name.
    pub fn extension(self) -> &'static str {
        match self {
            Format::Word => "docx",
            Format::Html => "html",
            Format::Markdown => "md",
            Format::Plain => "txt",
        }
    }
}

/// How a file is written.
#[derive(Clone, Copy)]
pub struct Manner<'a> {
    /// Which kind of file.
    pub format: Format,
    /// Changes the words, such as to simplified characters.
    pub words: &'a dyn Fn(&str) -> String,
    /// Whether they are simplified characters afterwards, which have their own fonts.
    pub simplified: bool,
}

#[cfg(feature = "test-hooks")]
pub use zip::{pack, unpack};

pub use zip::{unpack_any, Room};

pub(crate) use archive::{plain, source, FILES};
pub use archive::{write as write_archive, ArchiveFormat, Attached, Kept};
pub(crate) use inert::{inert, inert_line, live};
pub use table::{risky, write as write_table, Cell, Table, TableFormat};
pub use template::{explain as explain_template, TemplateError};

/// A note ready to be written.
struct Page {
    title: String,
    lines: Vec<Paragraph>,
}

/// The note as it is shown.
fn page(note: &Note, document: &Document, names: &Names) -> Option<Page> {
    let title = match note.title.trim() {
        "" => "未命名的筆記",
        title => title,
    };
    let lines = (0..document.lines().len()).map(|n| paragraph(document, n, false, names));
    Some(Page {
        title: visible(title, names),
        lines: lines.collect(),
    })
}

/// The note as the content of a file.
pub fn export(note: &Note, names: &Names, manner: Manner) -> Option<Vec<u8>> {
    let document = Document::parse(note.text.clone()).ok()?;
    let page = page(note, &document, names)?;
    Some(match manner.format {
        Format::Word => word::write(&page, manner),
        Format::Html => html::write(&page, manner).into_bytes(),
        Format::Markdown => markdown::write(&page, manner).into_bytes(),
        // With a mark, without which some programs take it for an old encoding.
        Format::Plain => format!("\u{feff}{}", plain::write(&page, manner)).into_bytes(),
    })
}

/// The note filled into a Word file of the user. The day is that of the note if it is a
/// meeting, otherwise today.
pub fn fill(
    note: &Note,
    names: &Names,
    manner: Manner,
    template: &[u8],
    today: Date,
) -> Result<Vec<u8>, TemplateError> {
    let document = Document::parse(note.text.clone()).ok();
    let document = document.ok_or(TemplateError::TooLarge)?;
    let page = page(note, &document, names).ok_or(TemplateError::TooLarge)?;
    let day = match &note.kind {
        NoteKind::Meeting { date, .. } => *date,
        _ => today,
    };
    let work = NoteWork::read(Id([0; 16]), note.kind.clone(), &note.title, &document);
    let tasks = work.tasks.iter().map(|task| {
        let words = page.lines.get(task.at.line);
        let words = words.map(|line| line.text.trim()).unwrap_or_default();
        // As shown, but for the fields, which have columns of their own.
        let title = shown(&task.at, names);
        let who = task.assignee.and_then(|who| names.get(&who));
        vec![
            ("內容", words.to_string()),
            ("項目", title.clone()),
            ("主題", title),
            ("現況", if task.done { "完成" } else { "未完成" }.into()),
            ("負責人", who.cloned().unwrap_or_default()),
            (
                "期限",
                task.due.map_or_else(String::new, |due| day_words(due, day)),
            ),
        ]
    });
    let data = template::Data {
        words: vec![
            ("標題", page.title.clone()),
            (
                "日期",
                format!("{}/{}/{}", day.year(), day.month(), day.day()),
            ),
        ],
        tasks: tasks.collect(),
    };
    template::fill(template, &page, &data, manner)
}

/// Words that are no text of a note, the way through which that goes: characters that
/// hide or reorder others become marks.
fn visible(words: &str, names: &Names) -> String {
    let line = Document::parse(fastnotes_core::syntax::escape("", words)).ok();
    line.map_or_else(String::new, |line| paragraph(&line, 0, false, names).text)
}

/// The template that was chosen with the day it is filled in with. Without the day nothing
/// is written, as a file without the template would not be what was asked for.
pub fn template_day(
    template: Option<&Path>,
    today: Option<Date>,
) -> Result<Option<(&Path, Date)>, &'static str> {
    match (template, today) {
        (Some(template), Some(day)) => Ok(Some((template, day))),
        (Some(_), None) => Err("電腦的日期不正確，沒有匯出"),
        (None, _) => Ok(None),
    }
}

#[track_caller]
fn unreadable(error: std::io::Error) -> TemplateError {
    fast_log::error("Template", &error);
    TemplateError::Unreadable
}

/// Reads the file of a template.
pub fn read_template(path: &Path) -> Result<Vec<u8>, TemplateError> {
    let mut content = Vec::new();
    let file = fs::File::open(path).map_err(|e| unreadable(e))?;
    // One byte more than is taken tells that it is too large.
    let read = file
        .take(template::LARGEST as u64 + 1)
        .read_to_end(&mut content);
    read.map_err(|e| unreadable(e))?;
    Ok(content)
}

/// The words of a line with names in place of ids.
fn shown(block: &Block, names: &Names) -> String {
    let mut out = String::new();
    let mut from = 0;
    for mark in &block.marks {
        out.push_str(block.text.get(from..mark.at).unwrap_or_default());
        from = mark.at + '\u{fffc}'.len_utf8();
        let (Target::Person(id) | Target::Note(id) | Target::Tag(id)) = mark.target;
        out.push_str(names.get(&id).map_or("", String::as_str));
    }
    out.push_str(block.text.get(from..).unwrap_or_default());
    visible(out.trim(), names)
}

/// The pieces of a stretch of the shown text with their looks.
fn pieces(line: &Paragraph, from: usize, to: usize) -> impl Iterator<Item = (&str, &Run)> {
    line.runs.iter().filter_map(move |run| {
        let range = run.range.start.max(from)..run.range.end.min(to);
        let text = line.text.get(range).filter(|text| !text.is_empty())?;
        Some((text, run))
    })
}

/// Whether a row only draws the line under the head of a table: the second row of one,
/// with nothing but dashes. Dashes anywhere else are words.
fn rules(lines: &[Paragraph], at: usize) -> bool {
    let dashes = |cell: &str| {
        let cell = cell.trim();
        cell.contains('-') && cell.chars().all(|c| matches!(c, '-' | ':'))
    };
    let table = |back: usize| {
        let line = at.checked_sub(back).and_then(|at| lines.get(at));
        line.is_some_and(|line| line.kind == Kind::Table)
    };
    let Some(line) = lines.get(at) else {
        return false;
    };
    let mut cells = line.cells.iter();
    line.kind == Kind::Table
        && table(1)
        && !table(2)
        && !line.cells.is_empty()
        && cells.all(|cell| line.text.get(cell.clone()).is_some_and(dashes))
}

/// A name for the file that Windows accepts.
pub fn file_name(title: &str) -> String {
    let clean = |c: char| match c {
        '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
        c if c.is_control() => ' ',
        // It could make a name read as another kind of file.
        c if hostile(c) => '-',
        c => c,
    };
    let name: String = title.trim().chars().map(clean).take(80).collect();
    let name = name.trim_matches([' ', '.']);
    let stem = name.split('.').next().unwrap_or_default().trim();
    let device = |word: &str| {
        let upper = stem.to_ascii_uppercase();
        let rest = upper.strip_prefix(word);
        let port = matches!(word, "COM" | "LPT");
        rest.is_some_and(|rest| match port {
            true => rest.chars().count() == 1,
            false => rest.is_empty(),
        })
    };
    let reserved = [
        "CON", "PRN", "AUX", "NUL", "COM", "LPT", "CONIN$", "CONOUT$", "CLOCK$",
    ];
    match name {
        "" => "筆記".into(),
        name if reserved.iter().any(|word| device(word)) => format!("_{name}"),
        name => name.into(),
    }
}

/// Writes a file beside its place and then puts it there, so that a file of that name
/// is either the old one or complete. The id makes the name of the first one.
pub fn store(path: &Path, content: &[u8], id: Id) -> std::io::Result<()> {
    let beside = path.with_file_name(format!("{id}.tmp"));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&beside);
    let mut file = file.inspect_err(|error| fast_log::error("Export", error))?;
    let written = file.write_all(content).and_then(|()| file.sync_all());
    drop(file);
    let done = written.and_then(|()| fs::rename(&beside, path));
    if let Err(error) = &done {
        fast_log::error("Export", error);
        // It was made just now under a name that nobody else has.
        let _ = fs::remove_file(&beside);
    }
    done
}
