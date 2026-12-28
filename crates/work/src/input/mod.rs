//! The one line a person types to add something, described in `docs/work.md`
//! section 5, and the line of a note that it becomes.

mod date;
mod kind;
mod name;
mod old;

pub use kind::{kind, kind_words, KindError};
pub use old::{split_report, OldReport, OldTopic};

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{escape, Anchor, Due, Fields, LogKind, Percent};

/// Where the line is typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The input at the top, which only makes tasks.
    Top,
    /// Inside a meeting.
    Meeting,
}

/// A person who is in the team now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// The person.
    pub id: Id,
    /// Family name first.
    pub name: String,
    /// Whether `主管` means this person.
    pub manager: bool,
}

/// A task as typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewTask {
    /// What to do, as typed.
    pub title: String,
    /// Who does it.
    pub assignee: Id,
    /// By when.
    pub due: Option<Due>,
}

/// What a typed line stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parsed {
    /// A task.
    Task(NewTask),
    /// A decision of a meeting.
    Decision(String),
    /// A risk raised in a meeting.
    Risk(String),
    /// Any other line of a meeting.
    Note(String),
}

/// A first word that makes a line something else than a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prefix {
    /// 決議.
    Decision,
    /// 風險.
    Risk,
}

/// Why a line is refused. The screen turns this into words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputError {
    /// Nobody has this name.
    Unknown {
        /// As written after `@`.
        name: String,
        /// The only member whose name the written word starts with.
        suggestion: Option<Id>,
    },
    /// The name means more than one person.
    Ambiguous {
        /// As written after `@`.
        name: String,
        /// Everyone it could mean.
        matches: Vec<Id>,
    },
    /// More than one `@`.
    SeveralPeople,
    /// The day does not exist.
    NoSuchDate {
        /// As written.
        written: String,
    },
    /// A day of this week that is over.
    DayPassed {
        /// The day meant.
        date: Date,
    },
    /// A month and day that passed not long ago: the year has to be written.
    YearNeeded {
        /// As written.
        written: String,
    },
    /// A decision or a risk typed outside a meeting.
    NotAtTop {
        /// Which.
        kind: Prefix,
    },
    /// Nothing is left to be the title.
    EmptyTitle,
}

const PREFIXES: [(&str, Prefix); 4] = [
    ("決議", Prefix::Decision),
    ("决议", Prefix::Decision),
    ("風險", Prefix::Risk),
    ("风险", Prefix::Risk),
];

/// Reads a typed line. `members` holds the current members only.
pub fn parse(
    text: &str,
    place: Place,
    today: Date,
    me: Id,
    members: &[Member],
) -> Result<Parsed, InputError> {
    let line = text.replace(['\r', '\n'], " ");
    let line = line.trim();
    let prefixed = PREFIXES
        .iter()
        .find_map(|&(word, kind)| Some((after_word(line, word)?, kind)));
    if let Some((rest, kind)) = prefixed {
        if place == Place::Top {
            return Err(InputError::NotAtTop { kind });
        }
        let title = filled(after_prefix(rest))?;
        return Ok(match kind {
            Prefix::Decision => Parsed::Decision(title),
            Prefix::Risk => Parsed::Risk(title),
        });
    }
    if place == Place::Top {
        return task(line, today, me, members).map(Parsed::Task);
    }
    let todo = ["待辦", "待办"]
        .iter()
        .find_map(|word| after_word(line, word));
    if todo.is_none() && name::mentions(line).next().is_none() {
        return filled(line).map(Parsed::Note);
    }
    let rest = todo.map_or(line, after_prefix);
    task(rest, today, me, members).map(Parsed::Task)
}

/// What follows `word`, if it stands alone and is not the start of a longer
/// word, as in an ordinary title.
fn after_word<'a>(line: &'a str, word: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(word)?;
    let ends = |c: char| c.is_whitespace() || c == ':' || c == '：';
    rest.chars().next().is_none_or(ends).then_some(rest)
}

fn after_prefix(rest: &str) -> &str {
    let rest = rest.trim_start();
    rest.strip_prefix([':', '：']).unwrap_or(rest).trim_start()
}

fn filled(title: &str) -> Result<String, InputError> {
    match title.trim() {
        "" => Err(InputError::EmptyTitle),
        title => Ok(title.to_string()),
    }
}

fn task(line: &str, today: Date, me: Id, members: &[Member]) -> Result<NewTask, InputError> {
    let (rest, mention) = name::take(line)?;
    let assignee = match mention {
        Some(word) => name::resolve(word, me, members)?,
        None => me,
    };
    let (title, due) = date::split(rest.trim_end(), today)?;
    Ok(NewTask {
        title: filled(title)?,
        assignee,
        due,
    })
}

/// Reads a deadline typed alone, in the forms a task may end with.
pub fn deadline(text: &str, today: Date) -> Result<Due, InputError> {
    let written = text.trim();
    match date::split(&format!("x {written}"), today)? {
        (title, Some(due)) if title.trim() == "x" => Ok(due),
        _ => Err(InputError::NoSuchDate {
            written: written.to_string(),
        }),
    }
}

/// The percentage a progress text reports: the only one in it, a whole number
/// up to 100. Anything less clear reports none.
pub fn progress(text: &str) -> Option<Percent> {
    let mut found = None;
    for (at, _) in text.match_indices(['%', '％']) {
        let before = text.get(..at)?;
        let head = before.trim_end_matches(|c: char| c.is_ascii_digit());
        let digits = before.get(head.len()..)?;
        if digits.is_empty() {
            continue;
        }
        // A sign, a decimal point or a thousands mark: not a whole number.
        let signed = head.ends_with(['.', ',', '-', '−', '﹣']) || full_width_sign(head);
        if found.is_some() || signed || ends_a_range(head) {
            return None;
        }
        found = Some(digits.parse().ok().and_then(Percent::new)?);
    }
    found
}

/// A full-width minus on the digits is a sign, unless it follows a word or a
/// number directly.
fn full_width_sign(head: &str) -> bool {
    let before = head.strip_suffix('－');
    before.is_some_and(|text| !text.ends_with(char::is_alphanumeric))
}

/// What stands between the two ends of a range.
const JOINS: [char; 10] = ['-', '−', '－', '﹣', '–', '—', '～', '~', '至', '到'];

/// A number and one or more of [`JOINS`]: the digits behind are the end of a range.
/// Not where the number is part of a name in Latin letters, as in `Q3 - 50%` or
/// `GPT-4 - 50%`.
/// Or a number and a wide point: the digits are its decimals.
fn ends_a_range(head: &str) -> bool {
    let number = |text: &str| text.ends_with(|c: char| c.is_numeric() || "%％".contains(c));
    let trimmed = head.trim_end();
    let left = trimmed.trim_end_matches(|c: char| c.is_whitespace() || JOINS.contains(&c));
    if left.len() < trimmed.len() && number(left) {
        let latin = |c: char| c.is_ascii_alphabetic() || matches!(c, 'Ａ'..='Ｚ' | 'ａ'..='ｚ');
        // A comma is only part of a number between digits, and a hyphen only of a name
        // between a letter and a digit. Else they set words apart.
        let in_word = |&(at, c): &(usize, char)| {
            let before = || left.get(..at).and_then(|text| text.chars().next_back());
            let after = || {
                left.get(at + c.len_utf8()..)
                    .and_then(|text| text.chars().next())
            };
            let digit = |c: Option<char>| c.is_some_and(char::is_numeric);
            let letter = |c: Option<char>| c.is_some_and(latin);
            match c {
                ',' => digit(before()) && digit(after()),
                '-' => letter(before()) && digit(after()) || digit(before()) && letter(after()),
                _ => latin(c) || c.is_numeric() || ".．%％".contains(c),
            }
        };
        let mut word = left.char_indices().rev().take_while(in_word);
        return !word.any(|(_, c)| latin(c));
    }
    head.strip_suffix('．').is_some_and(number)
}

/// The line of a task in the personal vault, where everything is its owner's, so that
/// nobody is named.
pub fn write_own(title: &str, due: Option<Due>, anchor: Anchor) -> String {
    let fields = Fields {
        due,
        anchor: Some(anchor),
        ..Fields::default()
    };
    let marker = "- [ ] ";
    format!("{marker}{} {fields}", escape(marker, title))
}

/// The line that says why a goal was changed, at the outermost level of its note.
pub fn write_reason(text: &str, on: Date, by: Id, anchor: Anchor) -> String {
    let fields = Fields {
        kind: Some(LogKind::Note),
        on: Some(on),
        by: Some(by),
        anchor: Some(anchor),
        ..Fields::default()
    };
    let marker = "- [!log] ";
    format!("{marker}{} {fields}", escape(marker, text))
}

/// The line of a note that `parse` reads back as `entry`, named `anchor` and
/// made by `by`, who is not recorded on a plain line.
pub fn write(entry: &Parsed, anchor: Anchor, by: Id) -> String {
    let mut fields = Fields {
        by: Some(by),
        anchor: Some(anchor),
        ..Fields::default()
    };
    let (marker, title) = match entry {
        Parsed::Task(task) => {
            fields.assignee = Some(task.assignee);
            fields.due = task.due;
            ("- [ ] ", &task.title)
        }
        Parsed::Decision(title) => ("- [!decision] ", title),
        Parsed::Risk(title) => ("- [!risk] ", title),
        Parsed::Note(title) => {
            fields.by = None;
            ("- ", title)
        }
    };
    format!("{marker}{} {fields}", escape(marker, title))
}
