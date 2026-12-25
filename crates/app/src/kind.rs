//! What the open note is: a meeting, a project, a goal and so on, set by one line.

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::Document;
use fastnotes_note::library::{Change, SaveError};
use fastnotes_note::{Note, Object};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::input::{self, kind, kind_words, KindError};
use fastnotes_work::{NoteKind, NoteWork};

use crate::desk::{explain, title_of, Desk};

/// Why a note stays what it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetError {
    /// The line.
    Line(KindError),
    /// The store.
    Save(SaveError),
}

impl From<SaveError> for SetError {
    fn from(error: SaveError) -> Self {
        SetError::Save(error)
    }
}

impl From<Error> for SetError {
    fn from(error: Error) -> Self {
        SetError::Save(error.into())
    }
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    fn open_kind(&self) -> NoteKind {
        let note = self.open_note().and_then(|id| self.vaults().note(id));
        note.map_or(NoteKind::Plain, |note| note.kind.clone())
    }

    /// The goal of this title: the one the note belongs to already, or the only one.
    fn goal(&self, title: &str, now: &NoteKind) -> Option<Id> {
        let objects = self.vaults().objects();
        let named = objects.filter(|(id, object)| match object {
            Object::Note(note) => {
                let goal = matches!(note.kind, NoteKind::Goal { .. });
                goal && note.title.trim() == title && self.vaults().home(*id) == self.home()
            }
            _ => false,
        });
        let named: Vec<Id> = named.map(|(id, _)| id).collect();
        let kept = match now {
            NoteKind::Focus { goal, .. } => goal.filter(|id| named.contains(id)),
            _ => None,
        };
        kept.or(match named[..] {
            [only] => Some(only),
            _ => None,
        })
    }

    pub(crate) fn words(&self, kind: &NoteKind, today: Date) -> String {
        let title = |id| self.vaults().note(id).map(title_of);
        kind_words(kind, today, title)
    }

    /// The line that says what the open note is.
    pub fn kind_line(&self) -> String {
        let today = self.today();
        today.map_or_else(String::new, |day| self.words(&self.open_kind(), day))
    }

    fn read_kind(&self, line: &str) -> Result<(NoteKind, Date), SetError> {
        let day = self.today().ok_or(Error::new(ErrorKind::Overflow))?;
        let now = self.open_kind();
        let read = kind(line, day, &now, |title| self.goal(title, &now));
        Ok((read.map_err(SetError::Line)?, day))
    }

    /// What a typed line would make of the open note, in full.
    pub fn preview_kind(&self, line: &str) -> Result<String, SetError> {
        let (kind, day) = self.read_kind(line)?;
        Ok(self.words(&kind, day))
    }

    /// Makes the open note what the line says. Save it first.
    pub fn set_kind(&mut self, line: &str) -> Result<(), SetError> {
        let open = self.open_note().zip(self.home());
        let Some((id, home)) = open.filter(|_| !self.unsaved()) else {
            return Err(Error::new(ErrorKind::Cancelled).into());
        };
        let (kind, day) = self.read_kind(line)?;
        let mut note = match self.vaults().note(id) {
            Some(note) if note.kind == kind => return Ok(()),
            Some(note) => note.clone(),
            None => Note::new(self.now_ms()),
        };
        let goals = [&note.kind, &kind].map(|kind| matches!(kind, NoteKind::Goal { .. }));
        let mut said = None;
        if goals == [true, true] {
            // What a goal was before has to be found again later.
            let me = self.vaults().me(home);
            let name = self.line_name()?;
            let log = input::write_reason(&self.words(&kind, day), day, me, name);
            note.text = with_log(&note, id, &log);
            said = Some(name);
        }
        note.kind = kind;
        let note = Object::Note(Box::new(note));
        let change = match said {
            Some(name) => Change::Say(id, note, name),
            None => Change::Put(id, note),
        };
        self.steps(home, vec![change])?;
        Ok(())
    }
}

/// The text with the line at its end. Where the end is an open block of code, in which
/// it would be plain words, it follows the last line like it, or comes first.
fn with_log(note: &Note, id: Id, log: &str) -> String {
    let read = |text: &str| -> Option<Vec<usize>> {
        let document = Document::parse(text.into()).ok()?;
        let read = NoteWork::read(id, note.kind.clone(), &note.title, &document);
        Some(read.loose_logs.iter().map(|log| log.at.line + 1).collect())
    };
    let gap = match note.text.is_empty() || note.text.ends_with('\n') {
        true => "",
        false => "\n",
    };
    let ended = format!("{}{gap}{log}\n", note.text);
    let before = read(&note.text).unwrap_or_default();
    if read(&ended).is_some_and(|after| after.len() > before.len()) {
        return ended;
    }
    let above = before.last().copied().unwrap_or(0);
    let lines = note.text.split_inclusive('\n').take(above);
    let (above, below) = note.text.split_at(lines.map(str::len).sum());
    format!("{above}{log}\n{below}")
}

/// What went wrong and what to do, for the user.
pub fn explain_kind(error: &SetError) -> String {
    let words = match error {
        SetError::Save(error) => explain(error),
        SetError::Line(error) => match error {
            KindError::NoSuchKind { written } => {
                return format!(
                    "沒有「{written}」這種筆記，請用會議、專案、重大專案、目標、重點或一般"
                )
            }
            KindError::NoSuchTime { written } => {
                return format!("看不懂「{written}」，請寫成 1/5、14:00、2027 或 2027/1")
            }
            KindError::Extra { written } => return format!("這種筆記後面不能寫「{written}」"),
            KindError::NoSuchGoal { written } => {
                return format!("找不到「{written}」這個目標，或有好幾個同名；請先建立或改名")
            }
            KindError::Backwards => "結束不能早於開始",
            KindError::NoReason => "燈號後面請寫原因，例如：目標 2027 黃燈 廠商延後",
            KindError::Person => "人員筆記不能改成別種",
        },
    };
    words.into()
}
