//! Housekeeping while nobody is at the computer: the vaults are written anew without what
//! is out of date, and files that nothing names go (`docs/format.md` §4, §7).

use fastnotes_note::library::Library;
use fastnotes_note::{Personal, Shelf, Team};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};

use crate::desk::Desk;

const DAY: u64 = 24 * 60 * 60 * 1000;
/// Files that were put aside go so long after that, if there is a backup made since.
const BACKED_UP: u64 = 7 * DAY;
/// And so long after that in any case.
const ALONE: u64 = 30 * DAY;

/// How far it is since the notes were unlocked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tidying {
    #[default]
    Begins,
    /// The files were looked at, which is done once.
    Files,
    /// It did not work, and would not the next time.
    Failed,
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// Does what there is to do, until `cancel` says that the user is back. False if
    /// something was in the way that will be over. Something is said if it cannot be done; after [`ErrorKind::Unusable`] the notes have to be opened
    /// again.
    pub fn tidy_up(&mut self, cancel: &dyn Fn() -> bool) -> Result<bool, Error> {
        if self.tidying() == Tidying::Failed {
            return Ok(true);
        }
        if self.is_backing_up() || self.unsaved() {
            return Ok(false);
        }
        let done = self.tidy_all(cancel);
        match done {
            Err(error) if error.kind == ErrorKind::Cancelled => Ok(true),
            Err(error) => {
                self.set_tidying(Tidying::Failed);
                Err(error)
            }
            Ok(()) => Ok(true),
        }
    }

    fn tidy_all(&mut self, cancel: &dyn Fn() -> bool) -> Result<(), Error> {
        let (vaults, clock, rng) = self.parts();
        vaults.mine.compact(clock, rng, cancel)?;
        if let Some(team) = &mut vaults.team {
            team.compact(clock, rng, cancel)?;
        }
        if self.tidying() == Tidying::Files {
            return Ok(());
        }
        let until = self.files_until();
        let (vaults, clock, _) = self.parts();
        files::<_, Personal>(&mut vaults.mine, until, clock, cancel)?;
        if let Some(team) = &mut vaults.team {
            files::<_, Team>(team, until, clock, cancel)?;
        }
        self.set_tidying(Tidying::Files);
        Ok(())
    }

    /// Files that were put aside before this time may go.
    fn files_until(&self) -> u64 {
        let ago = |time| self.now_ms().saturating_sub(time);
        match self.last_backup() {
            // Sooner if it was made after they were put aside. Without a new one they go
            // all the same: no note or older version names them any more.
            Some(made) => made.unwrap_or(0).min(ago(BACKED_UP)).max(ago(ALONE)),
            None => ago(ALONE),
        }
    }
}

fn files<D: Disk, S: Shelf>(
    library: &mut Library<D, S>,
    until_ms: u64,
    clock: &impl Clock,
    cancel: &dyn Fn() -> bool,
) -> Result<(), Error> {
    if cancel() {
        return Err(ErrorKind::Cancelled.into());
    }
    library.put_files_aside(clock)?;
    library.drop_files(until_ms, clock)
}

/// What to say when it did not work.
pub fn explain_tidy(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Damaged => {
            "有存放舊版本的檔案損壞，所以沒有整理筆記庫，也沒有丟掉任何舊版本。目前的筆記不受影響。"
        }
        _ => "整理筆記庫沒有成功，所有筆記都還在。下次解鎖後會再試一次；請確認磁碟還有空間。",
    }
}
