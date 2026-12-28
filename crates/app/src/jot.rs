//! What was jotted down while the notes were locked becomes notes (`docs/format.md` §8).

use fastnotes_core::syntax::escape;
use fastnotes_note::library::{Change, SaveError};
use fastnotes_note::{Note, Object, Origin};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};

use crate::desk::{note, Desk};
use crate::vaults::Home;

/// What came of the jottings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Collected {
    /// How many became notes.
    pub taken: usize,
    /// How many could not be read or stored; they are tried again the next time.
    pub left: usize,
    /// How many could not be opened and were put aside.
    pub aside: usize,
}

/// What a restore and the jottings left to be told of. It outlives locking, and goes
/// when the program is closed.
#[derive(Debug, Default)]
pub struct Carried {
    /// What a restore left behind.
    pub left_behind: Option<String>,
    /// How many jottings were put aside.
    aside: usize,
}

impl Carried {
    /// Adds those that were put aside before to what has just been collected.
    pub fn count(&mut self, jots: &mut Collected) {
        self.aside += jots.aside;
        jots.aside = self.aside;
    }
}

impl Collected {
    /// What to tell for a moment, if anything became a note.
    pub fn words(&self) -> Option<String> {
        let taken = self.taken;
        (taken > 0).then(|| format!("鎖定時記下的 {taken} 則已放進筆記"))
    }

    /// What has to stay in sight, if something did not.
    pub fn trouble(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.left > 0 {
            let left = self.left;
            parts.push(format!("有 {left} 則還收不進來，檔案留著，下次解鎖會再試"));
        }
        if self.aside > 0 {
            let aside = self.aside;
            parts.push(format!(
                "有 {aside} 則解不開，移到筆記庫資料夾的 inbox\\bad"
            ));
        }
        (!parts.is_empty()).then(|| format!("鎖定時記下的{}", parts.join("；")))
    }
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// Makes a note of each. It has the id of the file, so that a file that could not be
    /// deleted, or was put there again, is not taken twice.
    pub fn collect_jots(&mut self) -> Result<Collected, Error> {
        let mut collected = Collected::default();
        if !self.library().writes() {
            return Ok(collected);
        }
        let (jots, aside, stuck) = self.personal().jots()?;
        collected.aside = aside;
        collected.left = stuck;
        if aside > 0 {
            note("Jot", ErrorKind::Damaged);
        }
        if stuck > 0 {
            note("Jot", ErrorKind::Unusable);
        }
        for jot in jots {
            let id = jot.id;
            let (_, clock, _) = self.parts();
            // Whoever wrote the file could give it any time.
            let time_ms = jot.time_ms.min(clock.now_ms());
            let mut new = Note::new(time_ms);
            new.title = format!("鎖定時收到　{}", self.full_time(time_ms));
            new.text = escape("", &jot.text);
            new.origin = Origin::Locked;
            let change = Change::Put(id, Object::Note(Box::new(new)));
            if let Err(error) = self.change(Home::Mine, vec![change]) {
                match error {
                    SaveError::Store(error) => note("Jot", error.kind),
                    _ => note("Jot", ErrorKind::TooLarge),
                }
                collected.left += 1;
                continue;
            }
            collected.taken += 1;
            // It is known by now, so it may stay if it has to.
            let _ = self.personal().drop_jot(id);
        }
        Ok(collected)
    }
}
