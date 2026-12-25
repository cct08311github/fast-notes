//! What the open note is: a meeting, a project, a goal and so on, set by one line.

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_note::library::SaveError;
use fastnotes_note::{Note, Object};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::input::{kind, kind_words, KindError};
use fastnotes_work::NoteKind;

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
        let note = self.open_note().and_then(|id| self.library().note(id));
        note.map_or(NoteKind::Plain, |note| note.kind.clone())
    }

    fn goal(&self, title: &str) -> Option<Id> {
        let notes = self.library().work().notes();
        let mut goals = notes.filter(|note| matches!(note.kind, NoteKind::Goal { .. }));
        goals
            .find(|note| note.title.trim() == title)
            .map(|note| note.id)
    }

    fn words(&self, kind: &NoteKind, today: Date) -> String {
        let title = |id| self.library().note(id).map(title_of);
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
        let read = kind(line, day, &now, |title| self.goal(title));
        Ok((read.map_err(SetError::Line)?, day))
    }

    /// What a typed line would make of the open note, in full.
    pub fn preview_kind(&self, line: &str) -> Result<String, SetError> {
        let (kind, day) = self.read_kind(line)?;
        Ok(self.words(&kind, day))
    }

    /// Makes the open note what the line says. Save it first.
    pub fn set_kind(&mut self, line: &str) -> Result<(), SetError> {
        let Some(id) = self.open_note().filter(|_| !self.unsaved()) else {
            return Err(Error::new(ErrorKind::Cancelled).into());
        };
        let (kind, _) = self.read_kind(line)?;
        let mut note = match self.library().note(id) {
            Some(note) if note.kind == kind => return Ok(()),
            Some(note) => note.clone(),
            None => Note::new(self.now_ms()),
        };
        note.kind = kind;
        self.step(id, Object::Note(Box::new(note)))?;
        Ok(())
    }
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
                return format!("沒有標題是「{written}」的目標，請先建立")
            }
            KindError::Backwards => "結束不能早於開始",
            KindError::NoReason => "燈號後面請寫原因，例如：目標 2027 黃燈 廠商延後",
            KindError::Person => "人員筆記不能改成別種",
        },
    };
    words.into()
}
