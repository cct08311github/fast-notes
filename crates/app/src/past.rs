//! What notes were before: older versions of the open one, and notes that were deleted.
//! Bringing one back stores it as a new version, so that nothing is lost by it.

use std::sync::Arc;

use fastnotes_core::id::Id;
use fastnotes_core::merge::compare;
use fastnotes_core::syntax::Document;
use fastnotes_note::library::{Change, Older, SaveError};
use fastnotes_note::{Note, Object, Vouch};
use fastnotes_vault::compact::thin;
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};

use crate::backup::Copy;
use crate::choice::Seen;
use crate::desk::{note, title_of, Desk};
use crate::vaults::{Home, Origin};

/// What to say when a note could not be removed for good.
pub fn explain_wipe(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Cancelled => "正在備份，請稍後再刪除",
        ErrorKind::Damaged => "有存放舊版本的檔案損壞，為了不丟掉其他筆記的舊版本，沒有刪除",
        ErrorKind::Unusable => "刪除時中斷了，請重新解鎖後再看一次",
        _ => "沒有刪除成功，請確認磁碟還有空間",
    }
}

/// A note as it was.
pub struct Past {
    /// Which note.
    pub id: Id,
    /// Which vault it is in.
    pub home: Home,
    // The same slot can point to a different vault by the time the user confirms.
    pub(crate) origin: Origin,
    /// When it was stored like this, or deleted, in UTC milliseconds.
    pub time_ms: u64,
    /// What it was.
    pub note: Note,
    pub(crate) how: How,
}

/// Why it is not what the note is now.
pub(crate) enum How {
    /// It was changed since. What the user vouched for in it.
    Older(Vec<Vouch>),
    /// It was deleted.
    Deleted(Vec<Vouch>),
    /// It was like this in a backup.
    Kept(Arc<Copy>),
    /// It is one of several versions that stand next to each other.
    Version {
        /// What it becomes; `None` if it goes.
        object: Option<Object>,
        /// All the versions that were there to choose from.
        of: Seen,
        /// Whose it is and what is in it, in words.
        told: (String, String),
    },
}

impl Past {
    /// Whether it can be removed for good: a personal note that was deleted. What the team
    /// has stays until the space is made anew.
    pub fn may_go(&self) -> bool {
        matches!(self.how, How::Deleted(_)) && self.home == Home::Mine
    }

    /// Whether it is one of several versions to choose from.
    pub fn is_choice(&self) -> bool {
        matches!(self.how, How::Version { .. })
    }
}

/// Older states of notes, the newest first.
pub struct Pasts {
    /// The note whose they are; without it they are the notes that were deleted.
    pub of: Option<Id>,
    /// The states.
    pub rows: Vec<Past>,
    /// False if a part of the history cannot be read.
    pub whole: bool,
}

fn notes(older: Vec<Older>, origin: Origin, how: fn(Vec<Vouch>) -> How) -> Vec<Past> {
    let notes = older.into_iter().filter_map(|older| match older.object {
        Object::Note(note) => Some(Past {
            id: older.id,
            home: origin.home,
            origin,
            time_ms: older.time_ms,
            note: *note,
            how: how(older.vouched),
        }),
        _ => None,
    });
    notes.collect()
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// What the open note was before. Of versions from about the same time there is only
    /// the last one.
    pub fn versions(&mut self) -> Result<Pasts, Error> {
        let open = self.open_note().zip(self.page_origin());
        let (id, origin) = open.ok_or(Error::new(ErrorKind::NotFound))?;
        let home = origin.home;
        let (older, whole) = self.vaults_mut().older(home, id)?;
        let mut rows = notes(older, origin, How::Older);
        // From the oldest on, so that the last one of the same time is kept.
        rows.reverse();
        let times: Vec<u64> = rows.iter().map(|past| past.time_ms).collect();
        let mut kept = thin(&times, self.now_ms()).into_iter();
        let now = self.vaults().note_in(home, id);
        rows.retain(|past| kept.next() == Some(true) && Some(&past.note) != now);
        rows.reverse();
        Ok(Pasts {
            of: Some(id),
            rows,
            whole,
        })
    }

    /// The notes that were deleted, as they were then.
    pub fn deleted(&mut self) -> Result<Pasts, Error> {
        let (mut rows, mut whole) = (Vec::new(), true);
        for home in [Home::Mine, Home::Team] {
            if let Some(origin) = self.vaults().origin(home) {
                let (older, all) = match self.vaults_mut().deleted(home) {
                    Ok(found) => found,
                    // The user's own are not held back by what is wrong with the team's.
                    Err(error) if home == Home::Team => {
                        note("Past", error.kind);
                        (Vec::new(), false)
                    }
                    Err(error) => return Err(error),
                };
                rows.append(&mut notes(older, origin, How::Deleted));
                whole &= all;
            }
        }
        rows.sort_by_key(|past| std::cmp::Reverse(past.time_ms));
        Ok(Pasts {
            of: None,
            rows,
            whole,
        })
    }

    /// A team may have been replaced since the list was opened.
    fn still_here(&self, past: &Past) -> bool {
        self.vaults().origin(past.home) == Some(past.origin)
    }

    /// The two lines that stand for it in a list.
    pub fn tell_past(&self, past: &Past) -> (String, String) {
        let (title, time) = (title_of(&past.note), self.time(past.time_ms));
        if !self.still_here(past) {
            return (title, "原來的筆記庫尚未開啟".into());
        }
        match &past.how {
            How::Version { told, .. } => told.clone(),
            How::Deleted(_) => {
                let team = match past.home {
                    Home::Team => "團隊　",
                    Home::Mine => "",
                };
                (title, format!("{team}{time} 刪除"))
            }
            How::Kept(_) => {
                let now = match self.vaults().note_in(past.home, past.id) {
                    Some(_) => "後來改過",
                    None => "現在沒有這則",
                };
                (title, format!("{now}，這份是 {time} 存的"))
            }
            How::Older(_) => {
                let shown = Document::parse(past.note.text.clone());
                let shown = shown.map(|document| document.visible_text().text);
                let shown = shown.unwrap_or_default();
                let count = shown.chars().filter(|c| !c.is_whitespace());
                (time, format!("{title}，{} 個字", count.count()))
            }
        }
    }

    /// How a version differs from the note as it is now.
    pub fn tell_change(&self, past: &Past) -> String {
        if !self.still_here(past) {
            return "原來的筆記庫尚未開啟，無法取回這則筆記。".into();
        }
        if let How::Version { object, .. } = &past.how {
            if !matches!(object, Some(Object::Note(_))) {
                return "選了之後，這則筆記不會再出現在清單。".into();
            }
        }
        let Some(now) = self.vaults().note_in(past.home, past.id) else {
            return String::new();
        };
        let mut words = Vec::new();
        if now.title != past.note.title {
            words.push("標題不同".to_string());
        }
        // Only a text over the limit cannot be compared, and none of these is.
        let (more, less) = compare(&now.text, &past.note.text).unwrap_or_default();
        if more > 0 {
            words.push(format!("多 {more} 行"));
        }
        if less > 0 {
            words.push(format!("少 {less} 行"));
        }
        if words.is_empty() {
            words.push(match past.is_choice() {
                true => "目前先顯示的就是這個".to_string(),
                false => "內容相同，種類或標籤不同".to_string(),
            });
        }
        format!("和現在比：{}", words.join("、"))
    }

    /// Removes a deleted note for good, with all its versions. Gives how many files could
    /// not be deleted yet. After [`ErrorKind::Unusable`] the notes have to be opened again.
    pub fn wipe(&mut self, past: &Past) -> Result<usize, Error> {
        if !past.may_go() {
            return Err(ErrorKind::ReadOnly.into());
        }
        if !self.still_here(past) {
            return Err(ErrorKind::NotFound.into());
        }
        if self.is_backing_up() || self.unsaved() {
            return Err(ErrorKind::Cancelled.into());
        }
        // It would come back with that.
        self.forget_step();
        let (vaults, clock, rng) = self.parts();
        vaults.mine.purge(&[past.id], clock, rng)
    }

    /// Makes a note what it was, or what was chosen. That fails with
    /// [`ErrorKind::NotFound`] if the original vault is no longer open or if there are
    /// other versions by now which the user has not seen. Nothing may wait to be stored, and
    /// [`Desk::undo`] takes it back. Gives how many of its files could not be got out of
    /// the backup it is from; the note is brought back all the same.
    pub fn bring_back(&mut self, past: &Past) -> Result<usize, SaveError> {
        if self.unsaved() {
            return Err(Error::new(ErrorKind::Cancelled).into());
        }
        if !self.still_here(past) {
            return Err(Error::new(ErrorKind::NotFound).into());
        }
        let lost = match (&past.how, past.home) {
            (How::Kept(copy), Home::Mine) => copy.files(&past.note, &mut self.vaults_mut().mine)?,
            _ => 0,
        };
        let vouched = match &past.how {
            How::Older(vouched) | How::Deleted(vouched) => vouched.clone(),
            _ => Vec::new(),
        };
        let change = match &past.how {
            How::Older(_) | How::Deleted(_) | How::Kept(_) => Change::Back(Older {
                id: past.id,
                time_ms: past.time_ms,
                object: Object::Note(Box::new(past.note.clone())),
                vouched,
            }),
            How::Version { of, .. } if !self.still(past.id, of) => {
                return Err(Error::new(ErrorKind::NotFound).into());
            }
            How::Version { object, .. } => match object.clone() {
                Some(object) => Change::Choose(past.id, object),
                None => Change::Delete(past.id),
            },
        };
        self.steps(past.home, vec![change])?;
        Ok(lost)
    }
}
