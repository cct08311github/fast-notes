//! Notes as files of other programs. What is written is what the screen shows: names
//! in place of ids, and characters that would hide or reorder others as visible marks.

mod html;
mod markdown;
mod plain;
mod word;
mod zip;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use fastnotes_core::id::Id;
use fastnotes_core::syntax::Document;
use fastnotes_note::Note;

use crate::paragraph::{paragraph, Kind, Names, Paragraph, Run};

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

/// A note ready to be written.
struct Page {
    title: String,
    lines: Vec<Paragraph>,
}

/// The note as the content of a file.
pub fn export(note: &Note, names: &Names, manner: Manner) -> Option<Vec<u8>> {
    let document = Document::parse(note.text.clone()).ok()?;
    let title = match note.title.trim() {
        "" => "未命名的筆記",
        title => title,
    };
    // The same way through which the words of the text go.
    let title = Document::parse(fastnotes_core::syntax::escape("", title)).ok()?;
    let title = paragraph(&title, 0, false, names).text;
    let lines = (0..document.lines().len()).map(|n| paragraph(&document, n, false, names));
    let page = Page {
        title,
        lines: lines.collect(),
    };
    Some(match manner.format {
        Format::Word => word::write(&page, manner),
        Format::Html => html::write(&page, manner).into_bytes(),
        Format::Markdown => markdown::write(&page, manner).into_bytes(),
        // With a mark, without which some programs take it for an old encoding.
        Format::Plain => format!("\u{feff}{}", plain::write(&page, manner)).into_bytes(),
    })
}

/// The pieces of a stretch of the shown text with their looks.
fn pieces(line: &Paragraph, from: usize, to: usize) -> impl Iterator<Item = (&str, &Run)> {
    line.runs.iter().filter_map(move |run| {
        let range = run.range.start.max(from)..run.range.end.min(to);
        let text = line.text.get(range).filter(|text| !text.is_empty())?;
        Some((text, run))
    })
}

/// Whether a row only draws the line under the head of a table.
fn rules(line: &Paragraph) -> bool {
    let dashes = |cell: &str| {
        let cell = cell.trim();
        cell.contains('-') && cell.chars().all(|c| matches!(c, '-' | ':'))
    };
    let mut cells = line.cells.iter();
    line.kind == Kind::Table
        && !line.cells.is_empty()
        && cells.all(|cell| line.text.get(cell.clone()).is_some_and(dashes))
}

/// A name for the file that Windows accepts.
pub fn file_name(title: &str) -> String {
    let clean = |c: char| match c {
        '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
        c if c.is_control() => ' ',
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
    let reserved = ["CON", "PRN", "AUX", "NUL", "COM", "LPT"];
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
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&beside)?;
    let written = file.write_all(content).and_then(|()| file.sync_all());
    drop(file);
    let done = written.and_then(|()| fs::rename(&beside, path));
    if done.is_err() {
        // It was made just now under a name that nobody else has.
        let _ = fs::remove_file(&beside);
    }
    done
}
