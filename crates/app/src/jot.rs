//! What was jotted down while the notes were locked becomes notes (`docs/format.md` §8).

use fastnotes_core::syntax::escape;
use fastnotes_note::library::{Change, SaveError};
use fastnotes_note::{Note, Object, Origin};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::Error;

use crate::desk::{note, Desk};
use crate::vaults::Home;

/// What came of the jottings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Collected {
    /// How many became notes.
    pub taken: usize,
    /// How many could not be stored; they are tried again the next time.
    pub left: usize,
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// Makes a note of each. It has the id of the file, so that a file that could not be
    /// deleted, or was put there again, is not taken twice.
    pub fn collect_jots(&mut self) -> Result<Collected, Error> {
        let mut collected = Collected::default();
        if !self.library().writes() {
            return Ok(collected);
        }
        for jot in self.personal().jots()? {
            let id = jot.id;
            if !self.library().knows(id) {
                let (_, clock, _) = self.parts();
                // Whoever wrote the file could give it any time.
                let time_ms = jot.time_ms.min(clock.now_ms());
                let mut new = Note::new(time_ms);
                new.title = format!("鎖定時收到　{}", self.full_time(time_ms));
                new.text = escape("", &jot.text);
                new.origin = Origin::Locked;
                let change = Change::Put(id, Object::Note(Box::new(new)));
                if let Err(error) = self.change(Home::Mine, vec![change]) {
                    if let SaveError::Store(error) = error {
                        note("Jot", error.kind);
                    }
                    collected.left += 1;
                    continue;
                }
                collected.taken += 1;
            }
            // It is known by now, so it may stay if it has to.
            let _ = self.personal().drop_jot(id);
        }
        Ok(collected)
    }
}
