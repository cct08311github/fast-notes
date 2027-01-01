//! Backups: one a day by itself, notes taken back from one, and all of it brought back on a
//! computer that has nothing (`docs/format.md` §9). A [`Task`] is run by a thread, as the
//! folder may be slow, and what it brought is given to [`Desk::backed_up`].

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_note::library::{Library, SaveError};
use fastnotes_note::{Note, Object, Personal, Settings, Shelf, Space, Team};
use fastnotes_team::exchange::Exchange;
use fastnotes_vault::backup::{
    back_up, folder, lists, Attachments, Backup, Done, Opener, Source, Tries, DAYS,
};
use fastnotes_vault::disk::{Disk, MemDisk, Until};
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::header::Unlocked;
use fastnotes_vault::keys::MasterKey;
use fastnotes_vault::open::Layout;
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::recovery::RecoveryKey;
use fastnotes_vault::{Error, ErrorKind};

use crate::desk::{explain_store, full_time, note, Desk};
use crate::page::{Of, Page, Row};
use crate::past::{How, Past, Pasts};
use crate::place::{wanted, Place, Secret};
use crate::vaults::{Home, Origin};

/// Unlocking comes first, then a backup.
const FIRST: Duration = Duration::from_secs(10);
/// When to try again after it failed.
const AGAIN: Duration = Duration::from_secs(10 * 60);
/// How far a secret is tried on other backups than the one shown: folders, lists looked
/// at in each, and derivations in each and in all.
const MOST_FOLDERS: usize = 20;
const MOST_LISTS: usize = 40;
const DERIVED_HERE: usize = 3;
const MOST_DERIVED: usize = 20;
/// How much is looked through below a picked folder, which may be a whole drive: entries,
/// and folders that are not named as a vault's. Those of one program and place are few.
const MOST_ENTRIES: usize = 10_000;
const MOST_OTHERS: usize = 200;
/// What is said when one of those limits kept something from being looked at.
const NOT_ALL: &str = "這個資料夾裡的東西太多，沒有全部找完。請直接選你自己的備份資料夾。";
/// What is said when there is a backup that the secret could not be tried on.
const UNTRIED: &str = "有備份讀不出來或是較新版本做的，沒辦法用這個密碼試，所以不能確定密碼不對。請更新程式，或選別的備份資料夾再試。";
/// What [`lists_of`] gives as its failure then.
const CUT: ErrorKind = ErrorKind::TooLarge;

/// How the backups are doing.
#[derive(Debug, Default)]
pub(crate) struct Backing {
    /// Those that are there, the newest first.
    days: Vec<Day>,
    /// How many lists cannot be read, so that nothing is cleared.
    unread: usize,
    /// The day on which one was made or found last.
    good: Option<Date>,
    /// A manual request still needs a fresh backup, even on a day that has one.
    requested: bool,
    /// The team vaults that a backup was made with or found to have, so that one that
    /// cannot be read is not tried over and over.
    tried: BTreeSet<[u8; 16]>,
    /// What came of the last try.
    last: Option<Result<Done, ErrorKind>>,
    /// Not before this.
    after: Option<Instant>,
    /// Whether a thread is at it.
    busy: bool,
    /// Tells it to stop.
    stop: Stop,
}

/// Set when the notes are locked, as their key must not be in use long after that.
#[derive(Debug, Default)]
struct Stop(Arc<AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// A backup that is there.
#[derive(Clone, Debug)]
struct Day {
    list: PathBuf,
    time_ms: u64,
    /// The local day, as 20261225.
    day: u32,
    objects: u32,
    vaults: Vec<[u8; 16]>,
}

/// Something to be done away from the window.
#[derive(Debug)]
pub struct Task {
    disk: Until<RealDisk>,
    /// Where the backups of all vaults are.
    place: PathBuf,
    /// The vaults, the personal one first.
    vaults: Vec<(Layout, Unlocked, Attachments)>,
    /// Whether a vault that belongs to a backup is not open, and so not among them.
    incomplete: bool,
    what: What,
}

#[derive(Debug)]
enum What {
    /// Make a backup, even if there is one of the day already. `date` is the day it
    /// began, which is the one it counts for.
    Make {
        date: Date,
        now_ms: u64,
        again: bool,
    },
    /// Read what the notes were.
    Read(PathBuf),
}

/// What a [`Task`] did.
#[derive(Debug)]
pub struct Report {
    /// The one that could have told the task to stop.
    stop: Arc<AtomicBool>,
    /// The team vaults that were open.
    held: Vec<[u8; 16]>,
    did: Did,
}

#[derive(Debug)]
enum Did {
    Made(Date, Result<(Option<Done>, Days), Error>),
    Read(Result<Then, Error>),
}

/// What is in the backup folder of this vault.
#[derive(Debug)]
struct Days {
    /// Those that are there, the newest first.
    days: Vec<Day>,
    /// How many lists cannot be read or do not verify.
    unread: usize,
}

/// The notes as they were in a backup.
#[derive(Debug)]
struct Then {
    time_ms: u64,
    notes: Vec<(Id, Origin, u64, Note)>,
    copy: Arc<Copy>,
    /// Whether all of the vaults in it could be read.
    whole: bool,
}

/// The backup a note is from, for its files.
#[derive(Debug)]
pub(crate) struct Copy {
    backup: Backup,
    folder: PathBuf,
}

impl Task {
    /// Does it.
    pub fn run(mut self) -> Report {
        let stop = self.disk.stop.clone();
        let held = self.teams();
        let did = match self.what {
            What::Make {
                date,
                now_ms,
                again,
            } => Did::Made(date, self.make(day_number(date), now_ms, again)),
            What::Read(ref list) => {
                let list = list.clone();
                Did::Read(self.read(&list).inspect_err(|error| lost(error)))
            }
        };
        Report { stop, held, did }
    }

    /// The open team vaults.
    fn teams(&self) -> Vec<[u8; 16]> {
        let teams = self.vaults.iter().skip(1);
        teams
            .map(|(_, unlocked, _)| unlocked.header.vault())
            .collect()
    }

    fn make(&mut self, day: u32, now_ms: u64, again: bool) -> Result<(Option<Done>, Days), Error> {
        let held = self.teams();
        let mut sources = self
            .vaults
            .iter()
            .map(|(layout, unlocked, attachments)| Source {
                layout,
                unlocked,
                attachments,
            });
        let personal = sources.next().ok_or(Error::new(ErrorKind::NotFound))?;
        let teams: Vec<Source> = sources.collect();
        let folder = folder(&self.place, &personal.unlocked.header.vault());
        let days = days(&mut self.disk, &folder, personal.unlocked)?;
        // One that lacks a space which is open now is made up for.
        let newest = days.days.iter().find(|made| made.day == day);
        if !again && newest.is_some_and(|made| held.iter().all(|v| made.vaults.contains(v))) {
            return Ok((None, days));
        }
        let (disk, place) = (&mut self.disk, &self.place);
        let incomplete = self.incomplete;
        let done = back_up(disk, place, &personal, &teams, day, now_ms, incomplete)?;
        let days = self::days(&mut self.disk, &folder, personal.unlocked)?;
        Ok((Some(done), days))
    }

    fn read(&mut self, list: &Path) -> Result<Then, Error> {
        let missing = || Error::new(ErrorKind::NotFound);
        let (_, personal, _) = self.vaults.first().ok_or_else(missing)?;
        let folder = list.parent().ok_or_else(missing)?.to_path_buf();
        let backup = Backup::read(&mut self.disk, list)?;
        let vault = personal.header.vault();
        let own = backup.unlock_as(personal)?;
        let mine = opened(
            &mut self.disk,
            (&backup, 0),
            &folder,
            own,
            Personal::new(Id(vault)),
        )?;
        let mut notes = notes(&mine, Home::Mine);
        let mut whole = true;
        for (index, (vault, ..)) in backup.vaults()?.into_iter().enumerate().skip(1) {
            let Some(space) = mine.spaces().find(|space| space.vault == vault) else {
                continue;
            };
            let key = MasterKey::from_stored(space.key.clone());
            let team = backup.unlock_team(index, key).and_then(|own| {
                let shelf = Team::new(Id([0; 16]), space.me);
                opened(&mut self.disk, (&backup, index), &folder, own, shelf)
            });
            match team {
                Ok(team) => notes.extend(self::notes(&team, Home::Team)),
                Err(error) if error.kind == ErrorKind::Cancelled => return Err(error),
                Err(_) => whole = false,
            }
        }
        Ok(Then {
            time_ms: backup.time_ms,
            notes,
            copy: Arc::new(Copy { backup, folder }),
            whole,
        })
    }
}

/// Opens a vault as it was, in memory alone.
fn opened<S: Shelf>(
    disk: &mut Until<impl Disk>,
    (backup, index): (&Backup, usize),
    folder: &Path,
    own: Unlocked,
    shelf: S,
) -> Result<Library<MemDisk, S>, Error> {
    let mut memory = MemDisk::default();
    let vault = own.header.vault();
    let layout = Layout::new(Path::new("vault"), Path::new("anchors"), &vault);
    backup.restore(disk, folder, index, &own, &mut memory, &layout, false)?;
    // Opening reads only the copy in memory, and the key must not be in use once the
    // notes are locked.
    if disk.stop.load(Ordering::Relaxed) {
        return Err(ErrorKind::Cancelled.into());
    }
    Library::open(memory, (), layout, own, shelf)
}

fn notes<S: Shelf>(from: &Library<MemDisk, S>, home: Home) -> Vec<(Id, Origin, u64, Note)> {
    let origin = Origin {
        home,
        vault: from.header().vault(),
    };
    let notes = from
        .objects()
        .filter_map(|(id, object, time_ms)| match object {
            Object::Note(note) => Some((id, origin, time_ms, (**note).clone())),
            _ => None,
        });
    notes.collect()
}

/// The backups in a folder that this vault made, the newest first.
fn days(disk: &mut impl Disk, folder: &Path, personal: &Unlocked) -> Result<Days, Error> {
    let mut days = Vec::new();
    let mut unread = 0;
    for list in lists(disk, folder)? {
        let read = Backup::read(disk, &list);
        let backup = match read.and_then(|backup| backup.verify(personal).map(|()| backup)) {
            Ok(backup) => backup,
            Err(error) if error.kind == ErrorKind::Cancelled => return Err(error),
            // One that is damaged is kept, but nothing can be done with it.
            Err(error) => {
                unread += 1;
                note("Backup", error.kind);
                continue;
            }
        };
        let vaults = backup.vaults()?;
        let objects = vaults
            .iter()
            .fold(0, |sum: u32, (_, _, objects)| sum.saturating_add(*objects));
        days.push(Day {
            list,
            time_ms: backup.time_ms,
            day: backup.day,
            objects,
            vaults: vaults.into_iter().map(|(vault, ..)| vault).collect(),
        });
    }
    days.sort_by_key(|day| std::cmp::Reverse(day.time_ms));
    Ok(Days { days, unread })
}

/// A day as 20261225.
fn day_number(date: Date) -> u32 {
    10_000 * u32::from(date.year()) + 100 * u32::from(date.month()) + u32::from(date.day())
}

/// Why backups cannot be put into a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderError {
    /// It is not there, or cannot be written to.
    Unreachable,
    /// The notes themselves are there.
    Inside,
    /// It could not be kept.
    Store(SaveError),
}

impl<C: Clock, R: Rng> Desk<RealDisk, C, R> {
    /// Sets the folder for the backups. The first one is made at once.
    pub fn back_up_to(&mut self, place: &Place, folder: &Path) -> Result<(), FolderError> {
        let whole = folder.canonicalize().ok().filter(|path| path.is_dir());
        let whole = whole.ok_or(FolderError::Unreachable)?;
        if place.holds(&whole) {
            return Err(FolderError::Inside);
        }
        let backups = folder.to_str().ok_or(FolderError::Unreachable)?.to_string();
        let (vaults, clock, rng) = self.parts();
        let settings = Settings {
            backups,
            // Library::set also preserves the flag of a restored backup.
            rescued: vaults.selected_rescue,
        };
        let set = vaults.mine.set(settings, clock, rng);
        set.map_err(FolderError::Store)?;
        // Whoever is at it still writes to the folder of before.
        *self.backing_mut() = Backing::default();
        Ok(())
    }

    /// When the next backup is to be made, if there is a folder for it.
    pub fn backup_at(&self, now: Instant) -> Option<Instant> {
        let backing = self.backing();
        let done = !backing.requested && backing.good == self.today() && !self.to_make_up();
        if backing.busy || self.backup_folder().is_empty() || done {
            return None;
        }
        Some(backing.after.unwrap_or(now))
    }

    /// Begins to make one. `again` says that the user wants it now.
    pub fn back_up(&mut self, again: bool) -> Option<Task> {
        let date = self.today()?;
        let now_ms = self.now_ms();
        let again = again || self.backing().requested;
        let task = self.task(What::Make {
            date,
            now_ms,
            again,
        })?;
        self.backing_mut().requested = again;
        Some(task)
    }

    /// Begins to read what the notes were at that time.
    pub fn look_into(&mut self, time_ms: u64) -> Option<Task> {
        let mut days = self.backing().days.iter();
        let day = days.find(|day| day.time_ms == time_ms)?;
        let list = day.list.clone();
        self.task(What::Read(list))
    }

    fn task(&mut self, what: What) -> Option<Task> {
        let place = PathBuf::from(self.backup_folder());
        if self.backing().busy || place.as_os_str().is_empty() {
            return None;
        }
        let vaults = self.vaults();
        // Those that have a note have to be there. A space may have some on their way.
        let needed = vaults.mine.objects();
        let needed = needed.flat_map(|(_, object, _)| object.attachments());
        let mine = Attachments {
            needed: needed.map(|id| id.0).collect(),
            ..Attachments::default()
        };
        let (layout, unlocked) = vaults.mine.source();
        let mut sources = vec![(layout, unlocked, mine)];
        sources.extend(vaults.team.as_ref().map(|team| {
            let exchange = vaults.sharing.exchange.iter();
            let keys = exchange.flat_map(Exchange::file_keys);
            let theirs = Attachments {
                keys: keys.map(|(id, key)| (id.0, key)).collect(),
                ..Attachments::default()
            };
            let (layout, unlocked) = team.source();
            (layout, unlocked, theirs)
        }));
        let open = vaults.team.as_ref().map(|team| team.header().vault());
        let known: Vec<Space> = vaults.mine.spaces().cloned().collect();
        let incomplete = wanted(&known).any(|space| Some(space.vault) != open);
        self.backing_mut().busy = true;
        Some(Task {
            disk: Until {
                disk: RealDisk,
                stop: self.backing().stop.0.clone(),
            },
            place,
            vaults: sources,
            incomplete,
            what,
        })
    }

    /// Takes in what a task did. Gives the notes that were read, of those that are not
    /// what they were then, and when that was.
    pub fn backed_up(&mut self, report: Report) -> Option<Result<(String, Pasts), Error>> {
        // One that was told to stop, or is of another folder, says nothing about now.
        let current = &self.backing().stop.0;
        if !Arc::ptr_eq(current, &report.stop) || report.stop.load(Ordering::Relaxed) {
            return None;
        }
        let backing = self.backing_mut();
        backing.busy = false;
        match report.did {
            Did::Made(date, Ok((done, found))) => {
                backing.tried.extend(report.held);
                backing.good = Some(date);
                backing.requested = false;
                backing.after = None;
                (backing.days, backing.unread) = (found.days, found.unread);
                if let Some(done) = done {
                    if done.repaired > 0 || done.damaged > 0 {
                        note("Backup", ErrorKind::Damaged);
                    }
                    if done.raw {
                        note("Backup", ErrorKind::Unusable);
                    }
                    backing.last = Some(Ok(done));
                } else if backing.last.as_ref().is_some_and(Result::is_err) {
                    backing.last = None;
                }
                None
            }
            Did::Made(_, Err(error)) => {
                note("Backup", error.kind);
                backing.last = Some(Err(error.kind));
                backing.after = Some(Instant::now() + AGAIN);
                None
            }
            Did::Read(then) => {
                Some(then.map(|then| (self.time(then.time_ms), self.changed_since(then))))
            }
        }
    }

    fn changed_since(&self, then: Then) -> Pasts {
        let vaults = self.vaults();
        let other = |(id, origin, _, note): &(Id, Origin, u64, Note)| {
            vaults.origin(origin.home) == Some(*origin)
                && vaults.note_in(origin.home, *id) != Some(note)
        };
        let rows = then.notes.into_iter().filter(other);
        let rows = rows.map(|(id, origin, time_ms, note)| Past {
            id,
            home: origin.home,
            origin,
            time_ms,
            note,
            how: How::Kept(then.copy.clone()),
        });
        let mut rows: Vec<Past> = rows.collect();
        rows.sort_by_key(|past| std::cmp::Reverse(past.time_ms));
        Pasts {
            of: None,
            rows,
            whole: then.whole,
        }
    }
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// Stops what is going on about the backups, and begins anew in a while.
    pub fn begin_backups(&mut self) {
        *self.backing_mut() = Backing::begin();
    }

    /// What tells the backup that is going on to stop, for tests.
    #[cfg(feature = "test-hooks")]
    pub fn backup_stop(&self) -> Arc<AtomicBool> {
        self.backing().stop.0.clone()
    }

    /// Whether a thread is reading the vaults, which must stay as they are meanwhile.
    pub(crate) fn is_backing_up(&self) -> bool {
        self.backing().busy
    }

    /// When the last backup was made, if there is a folder for them; none in it if none is
    /// known.
    pub(crate) fn last_backup(&self) -> Option<Option<u64>> {
        let last = self.backing().days.first();
        (!self.backup_folder().is_empty()).then(|| last.map(|day| day.time_ms))
    }

    /// Whether the newest backup is without a team space that belongs to it.
    fn lacks_a_space(&self) -> bool {
        let Some(newest) = self.backing().days.first() else {
            return false;
        };
        let known: Vec<Space> = self.vaults().mine.spaces().cloned().collect();
        let mut spaces = wanted(&known);
        spaces.any(|space| !newest.vaults.contains(&space.vault))
    }

    /// Whether the backup of the day lacks a space that is open and was not tried yet.
    fn to_make_up(&self) -> bool {
        let Some(team) = &self.vaults().team else {
            return false;
        };
        let vault = team.header().vault();
        let today = self.today().map(day_number);
        let newest = self.backing().days.iter().find(|d| Some(d.day) == today);
        !self.backing().tried.contains(&vault)
            && newest.is_some_and(|day| !day.vaults.contains(&vault))
    }

    fn backup_folder(&self) -> String {
        self.vaults().mine.settings().backups
    }

    /// What the page about backups shows.
    pub fn backup_page(&self, place: &Place) -> Page {
        let folder = self.backup_folder();
        let mut page = Page {
            title: "備份",
            ..Page::default()
        };
        let mut say = |words: String, bad: bool| page.said.push((words, bad));
        if folder.is_empty() {
            say(
                "還沒有設定備份。請選一個資料夾，最好在另一顆硬碟或公司的檔案伺服器。".into(),
                false,
            );
            say(
                "備份整份加密，要用當時的主密碼或復原金鑰才能打開。拿到檔案的人可以慢慢猜密碼，所以不要放在大家都能讀的地方。".into(),
                false,
            );
            page.folder = Some("選擇資料夾");
            return page;
        }
        let backing = self.backing();
        say(format!("備份到：{folder}"), false);
        match (backing.busy, &backing.last, backing.days.first()) {
            (true, ..) => say("正在讀寫備份資料夾，可以繼續做別的事…".into(), false),
            (_, Some(Err(kind)), _) => {
                let words = explain(*kind);
                say(format!("上次沒有備份成功：{words}十分鐘後會再試。"), true);
            }
            (_, _, Some(day)) => say(format!("最近一次：{}", self.time(day.time_ms)), false),
            _ => say("馬上就會開始第一次備份。".into(), false),
        }
        if backing.unread > 0 {
            let unread = backing.unread;
            let words = format!("有 {unread} 份備份清單讀不出來，所以舊備份都先留著，沒有清理。");
            say(words, true);
        }
        // Told from the list, so that it is told after the program was closed too.
        if self.lacks_a_space() {
            let words = "這次備份沒有包含團隊空間，舊備份都保留著。";
            say(words.into(), true);
        }
        if let Some(Ok(done)) = &backing.last {
            if done.raw {
                say(
                    "筆記庫的檔案有問題，已原樣備份，較早的備份都保留著。".into(),
                    true,
                );
            }
            if done.damaged > 0 {
                let damaged = done.damaged;
                let words = format!("有 {damaged} 個檔案讀不到或已損壞，舊備份都保留著。");
                say(words, true);
            }
            if done.unchecked > 0 {
                let unchecked = done.unchecked;
                let words = format!(
                    "有 {unchecked} 個附件沒有金鑰可以核對，照原樣備份了，不能確定它們是完好的。"
                );
                say(words, false);
            }
            if done.no_lock {
                let words = "這個位置不能鎖定檔案，所以舊備份沒有清理。";
                say(words.into(), false);
            }
            if done.repaired > 0 {
                let words = "有備份檔損壞，已重新備份。備份用的磁碟可能有問題，請檢查。";
                say(words.into(), true);
            }
        }
        if place.shares_disk(Path::new(&folder)) {
            say(
                "備份和筆記在同一顆磁碟，磁碟故障時會一起遺失。".into(),
                false,
            );
        }
        page.folder = Some("換資料夾");
        let free = !backing.busy;
        page.rows.push(Row {
            of: Of::Backup,
            title: "現在備份一次".into(),
            detail: format!("每天會自動備份，保留最近 {DAYS} 天"),
            agree: free.then_some("立即備份"),
            take_back: None,
        });
        page.rows.extend(backing.days.iter().map(|day| Row {
            of: Of::Day(day.time_ms),
            title: self.time(day.time_ms),
            detail: format!("{} 筆內容", day.objects),
            agree: free.then_some("看這時的筆記"),
            take_back: None,
        }));
        page
    }

    /// How the backups are doing, in a few words, if the user should know.
    pub fn tell_backup(&self) -> Option<&'static str> {
        if self.backup_folder().is_empty() {
            return Some("還沒有備份");
        }
        let backing = self.backing();
        let lacks = self.lacks_a_space();
        match &backing.last {
            Some(Err(_)) => Some("備份沒有成功"),
            Some(Ok(done)) if done.raw => Some("筆記庫的檔案有問題"),
            Some(Ok(done)) if done.repaired > 0 => Some("備份的磁碟可能有問題"),
            Some(Ok(done)) if lacks && done.damaged > 0 => Some("備份缺團隊空間和檔案"),
            _ if lacks => Some("備份缺團隊空間"),
            Some(Ok(done)) if done.damaged > 0 => Some("有檔案讀不到或損壞"),
            _ => (backing.unread > 0).then_some("有備份讀不出來"),
        }
    }
}

/// Why a folder was not taken.
pub fn explain_folder(error: &FolderError) -> &'static str {
    match error {
        FolderError::Unreachable => "這個資料夾連不到或無法使用，沒有更動設定",
        FolderError::Inside => "不能放在筆記庫自己的資料夾裡，請選別的地方",
        FolderError::Store(error) => crate::desk::explain(error),
    }
}

/// Notes that something is not there while a backup that was chosen is read or restored:
/// a file of it, or of what was copied from it. Other errors are noted by whoever explains
/// them.
#[track_caller]
pub(crate) fn lost(error: &Error) {
    if error.kind == ErrorKind::NotFound {
        note("Restore", error.kind);
    }
}

/// [`explain_restore`] for a backup that was not restored. `unlisted` is
/// [`Found::unlisted`].
#[track_caller]
pub fn explain_refused(kind: ErrorKind, unlisted: bool) -> String {
    if kind == CUT {
        note("Restore", kind);
        return NOT_ALL.into();
    }
    let why = explain_restore(kind);
    // Folders of others that may not be read are usual where several keep backups, so
    // this is no failure of the disk.
    match unlisted && kind == ErrorKind::WrongSecretOrDamaged {
        true => format!("{why}另有資料夾讀不到，裡面可能有打得開的備份。"),
        false => why.to_string(),
    }
}

/// Why nothing came back from a backup.
#[track_caller]
pub fn explain_restore(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::WrongSecretOrDamaged => {
            "這份備份不是用這個密碼建立的。要用備份當時的主密碼，改過密碼的請試舊的。"
        }
        // No backups there, or none earlier, which is no error. [`lost`] notes a file
        // that is gone from the one that was chosen.
        ErrorKind::NotFound => "找不到可用或更早的備份，沒有更動任何檔案。",
        ErrorKind::Exists => {
            note("Restore", kind);
            "還原位置已有同名項目，請保留原件。若是外來的 restore.kept 檔案或資料夾，將它移開後再試。"
        }
        ErrorKind::Damaged | ErrorKind::Unusable => {
            note("Restore", kind);
            "這份備份有缺損，沒有更動任何檔案。可以試更早的一份。"
        }
        _ => explain_store(kind),
    }
}

fn explain(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Io | ErrorKind::NotFound => "連不到資料夾、空間不足或沒有寫入權限。",
        ErrorKind::Damaged => "讀到的內容不正確。",
        ErrorKind::Locked => "另一台電腦正在備份到這裡。",
        _ => "發生問題，筆記沒有受影響。",
    }
}

impl Backing {
    /// For notes that were just unlocked.
    pub(crate) fn begin() -> Backing {
        Backing {
            after: Some(Instant::now() + FIRST),
            ..Backing::default()
        }
    }
}

impl Copy {
    /// Copies the files of a note back into the vault, unless they are there.
    /// Gives how many of those that the backup lists cannot be got out of it.
    pub(crate) fn files<D: Disk>(
        &self,
        note: &Note,
        mine: &mut Library<D>,
    ) -> Result<usize, Error> {
        let mut lost = 0;
        for file in &note.files {
            let from = (&mut RealDisk, &*self.folder);
            let Err(error) = mine.take_file((&self.backup, 0), from, file.id) else {
                continue;
            };
            let (from, folder) = (&mut RealDisk, &*self.folder);
            match self.backup.attachment_held(from, folder, 0, &file.id.0)? {
                // It was missing then, too.
                None if error.kind == ErrorKind::NotFound => {}
                // What it has may have been damaged when it was made.
                Some(held) if !held || error.kind == ErrorKind::Damaged => {
                    crate::desk::note("Restore", error.kind);
                    lost += 1;
                }
                _ => return Err(error),
            }
        }
        Ok(lost)
    }
}

/// The lists in a folder and in those below it, the newest first, and the last error of
/// going through the folder or listing that of a vault; what could be listed is kept.
/// [`CUT`] comes before those errors: not all was looked at.
fn lists_of(
    place: &Path,
    below: impl Iterator<Item = std::io::Result<PathBuf>>,
    mut list: impl FnMut(&Path) -> Result<Vec<PathBuf>, Error>,
) -> Result<(Vec<PathBuf>, Option<Error>), Error> {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    let mut failure = None;
    let mut add = |lists: Vec<PathBuf>| {
        for list in lists {
            // Named by the day and then by the time.
            let name = list.file_stem().unwrap_or_default().to_string_lossy();
            let time = name.split_once('-').map(|(_, time)| time.to_string());
            found.extend(time.map(|time| (time, list.clone())));
        }
    };
    add(list(place)?);
    let mut others = 0;
    let mut cut = false;
    for (number, entry) in below.enumerate() {
        if number >= MOST_ENTRIES {
            cut = true;
            break;
        }
        // One of a vault that cannot even be looked at may have backups.
        let looked = entry.map(|path| (std::fs::metadata(&path), path));
        match looked {
            Ok((Err(error), folder))
                if of_a_vault(&folder) && error.kind() != std::io::ErrorKind::NotFound =>
            {
                failure = Some(crate::place::failed(error));
            }
            Ok((Ok(found), folder)) if found.is_dir() => {
                others += usize::from(!of_a_vault(&folder));
                if others > MOST_OTHERS && !of_a_vault(&folder) {
                    cut = true;
                    continue;
                }
                // One that cannot be listed, such as one of the system's own on a drive,
                // does not make a folder without backups one that cannot be read. That of
                // a vault does.
                match list(&folder) {
                    Ok(lists) => add(lists),
                    Err(error) if of_a_vault(&folder) => failure = Some(error),
                    Err(_) => {}
                }
            }
            Ok(_) => {}
            Err(error) => failure = Some(crate::place::failed(error)),
        }
    }
    found.sort_by(|a, b| b.cmp(a));
    if cut {
        failure = Some(CUT.into());
    }
    Ok((found.into_iter().map(|(_, list)| list).collect(), failure))
}

/// Whether the folder is named as that of the backups of one vault: its id in hex.
fn of_a_vault(folder: &Path) -> bool {
    let name = folder.file_name().and_then(|name| name.to_str());
    name.is_some_and(|name| {
        name.len() == 32 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// The backups in a folder that the user picked, the newest first.
#[derive(Debug)]
pub struct Found {
    lists: Vec<PathBuf>,
    at: usize,
    chosen: Backup,
    /// What could not be listed while looking.
    failure: Option<Error>,
    /// Whether one that is newer by its name could not be read, so this one stands in.
    passed_over: bool,
    /// Whether one could not be read on the way to this one, in this look or before it.
    unread: bool,
    /// Whether the last search for another one left some untried.
    skipped: AtomicBool,
    /// Whether it met one that cannot be read or tried.
    untried: AtomicBool,
}

impl Found {
    /// Looks in a folder that was set for backups, or in that of one vault below it.
    pub fn look(place: &Path) -> Result<Found, Error> {
        let below = std::fs::read_dir(place).map_err(|e| crate::place::failed(e))?;
        let below = below.map(|entry| entry.map(|entry| entry.path()));
        let list = |folder: &Path| lists(&mut RealDisk, folder);
        let (lists, failure) = lists_of(place, below, list)?;
        Found::newest(lists, failure)
    }

    /// The newest that can be read. If none can and there was an error on the way to
    /// them, that is told rather than that there are none.
    fn newest(lists: Vec<PathBuf>, failure: Option<Error>) -> Result<Found, Error> {
        match Found::from(lists, 0) {
            Ok(found) => Ok(Found {
                failure,
                passed_over: found.at > 0,
                ..found
            }),
            Err(error) => Err(match failure {
                Some(failure) if error.kind == ErrorKind::NotFound => failure,
                _ => error,
            }),
        }
    }

    /// The first from this one on that can be read.
    fn from(lists: Vec<PathBuf>, at: usize) -> Result<Found, Error> {
        for (at, list) in lists.iter().enumerate().skip(at) {
            match Backup::read(&mut RealDisk, list) {
                Ok(chosen) => {
                    return Ok(Found {
                        at,
                        chosen,
                        lists,
                        failure: None,
                        passed_over: false,
                        unread: false,
                        skipped: AtomicBool::new(false),
                        untried: AtomicBool::new(false),
                    })
                }
                Err(error) => note("Restore", error.kind),
            }
        }
        Err(ErrorKind::NotFound.into())
    }

    /// Another backup that this secret opens: an earlier one of the same vault, else one
    /// of another, for a folder that holds those of several people. Only those of that
    /// vault are in what is given.
    pub fn opened_by(&self, secret: &Secret, memory: u64) -> Result<Found, Error> {
        with_tries(secret, memory, |tries| self.search(tries))
    }

    /// See [`Place::another`].
    pub(crate) fn another(&self, secret: &Secret, memory: u64) -> Result<Found, Error> {
        with_tries(secret, memory, |tries| self.another_with(tries))
    }

    /// The one shown is tried first, with the same tries as the others, so that its header
    /// is derived once and counts in the limits.
    fn another_with(&self, tries: &mut Tries) -> Result<Found, Error> {
        if tries.unlock(&self.chosen, DERIVED_HERE).is_ok() {
            return Err(ErrorKind::Damaged.into());
        }
        self.search(tries)
    }

    /// What [`Found::opened_by`] does.
    fn search(&self, tries: &mut Tries) -> Result<Found, Error> {
        let here = self.backup().1;
        let mut folders: Vec<&Path> = vec![here];
        for folder in self.lists.iter().filter_map(|list| list.parent()) {
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
        let shown = self.lists.get(self.at);
        let mut skipped = folders.len() > MOST_FOLDERS;
        self.skipped.store(false, Ordering::Relaxed);
        self.untried.store(false, Ordering::Relaxed);
        let untried = || self.untried.store(true, Ordering::Relaxed);
        for (number, folder) in folders.into_iter().take(MOST_FOLDERS).enumerate() {
            let lists = self.lists.iter();
            let lists = lists.filter(|list| list.parent() == Some(folder));
            let lists: Vec<PathBuf> = lists.cloned().collect();
            // Where the one shown is, only what is earlier than it.
            let from = lists.iter().position(|list| Some(list) == shown);
            let from = from.map_or(0, |at| at + 1);
            // In the first folder, what was derived before is of the one shown.
            let before = if number == 0 { 0 } else { tries.derived() };
            let most = (before + DERIVED_HERE).min(MOST_DERIVED);
            // The displayed list already used one slot in its own folder.
            let limit = MOST_LISTS - usize::from(folder == here);
            skipped |= lists.len().saturating_sub(from) > limit;
            // Whether a list that is newer than the chosen one was not tried.
            let newer = std::cell::Cell::new(false);
            let untried = || {
                newer.set(true);
                untried();
            };
            for (at, list) in lists.iter().enumerate().skip(from).take(limit) {
                let Ok(chosen) = Backup::read(&mut RealDisk, list) else {
                    untried();
                    continue;
                };
                let left = tries.left();
                match tries.unlock(&chosen, most) {
                    Ok(_) => {
                        let failure = self.failure;
                        return Ok(Found {
                            at,
                            chosen,
                            lists,
                            failure,
                            // In the folder of the one shown, the switch already says
                            // that this is an earlier one.
                            passed_over: newer.get() && folder != here,
                            unread: self.unread_so_far(),
                            skipped: AtomicBool::new(false),
                            untried: AtomicBool::new(false),
                        });
                    }
                    Err(error) => match error.kind {
                        ErrorKind::WrongSecretOrDamaged => {
                            newer.set(newer.get() || tries.left() > left);
                        }
                        ErrorKind::ParamsOutOfRange
                        | ErrorKind::Damaged
                        | ErrorKind::NotFound
                        | ErrorKind::NewerVersion => untried(),
                        _ => return Err(error),
                    },
                }
            }
        }
        self.skipped
            .store(skipped || tries.limited(), Ordering::Relaxed);
        Err(ErrorKind::WrongSecretOrDamaged.into())
    }

    /// Whether a folder could not be read while looking: there may be more than these.
    pub fn unlisted(&self) -> bool {
        self.failure.is_some_and(|failure| failure.kind != CUT)
    }

    /// [`explain_refused`] for this one. A secret is not said to be wrong while there are
    /// backups that it was not tried on.
    #[track_caller]
    pub fn why(&self, kind: ErrorKind) -> String {
        let cut = self.failure.is_some_and(|failure| failure.kind == CUT);
        let part = cut || self.skipped.load(Ordering::Relaxed);
        let untried = self.unread_so_far();
        match kind {
            ErrorKind::WrongSecretOrDamaged if part => explain_refused(CUT, false),
            ErrorKind::WrongSecretOrDamaged if untried => UNTRIED.into(),
            _ => explain_refused(kind, self.unlisted()),
        }
    }

    /// Whether there is one that the secret could not be tried on. A newer one that was
    /// passed over could not be either.
    fn unread_so_far(&self) -> bool {
        self.passed_over || self.unread || self.untried.load(Ordering::Relaxed)
    }

    /// What to say when `other` takes the place of this one.
    pub fn tell_switched(&self, other: &Found) -> &'static str {
        match self.backup().1 == other.backup().1 {
            true => "最新的一份不能用，已換成這個密碼打得開的較早一份。確認時間後請再還原一次。",
            false => {
                "這裡有不只一個人的備份，已換成這個密碼打得開的那一份。確認時間後請再還原一次。"
            }
        }
    }

    /// Opens the personal vault that is in it.
    pub(crate) fn unlock(&self, secret: &Secret, memory: u64) -> Result<Unlocked, Error> {
        match secret {
            Secret::Password(password) => self.chosen.unlock(password, memory),
            Secret::Recovery(key) => self.chosen.unlock_with_recovery(&RecoveryKey::parse(key)?),
            // That is for the vault it was made with, while the program runs.
            Secret::Quick(..) => Err(ErrorKind::WrongSecretOrDamaged.into()),
        }
    }

    /// The one before this one.
    pub fn earlier(&self) -> Result<Found, Error> {
        let found = Found::from(self.lists.clone(), self.at + 1)?;
        let passed = found.at > self.at + 1;
        Ok(Found {
            failure: self.failure,
            unread: passed || self.unread_so_far(),
            ..found
        })
    }

    /// Which one it is, in words. `zone_ms` is local time less UTC.
    pub fn tell(&self, zone_ms: i64) -> String {
        let vaults = self.chosen.vaults().unwrap_or_default();
        let objects = vaults.iter().map(|(_, _, objects)| *objects);
        let objects = objects.fold(0, u32::saturating_add);
        let time = full_time(self.chosen.time_ms, zone_ms);
        let mut told = format!("這份備份是 {time} 存的，有 {objects} 筆內容");
        if let Some(failure) = self.failure {
            told.push_str(match failure.kind {
                CUT => "。沒有全部找完，可能有更新的備份",
                _ => "。有資料夾讀不到，可能有更新的備份",
            });
        }
        match self.passed_over {
            true => format!("較新的備份讀不出來，改用較早的一份。{told}"),
            false => told,
        }
    }

    pub(crate) fn backup(&self) -> (&Backup, &Path) {
        let list = self.lists.get(self.at).and_then(|list| list.parent());
        (&self.chosen, list.unwrap_or(Path::new("")))
    }
}

/// Gives `then` the tries of this secret on lists.
fn with_tries<T>(
    secret: &Secret,
    memory: u64,
    then: impl FnOnce(&mut Tries) -> Result<T, Error>,
) -> Result<T, Error> {
    let key;
    let with = match secret {
        Secret::Password(password) => Opener::Password(password, memory),
        Secret::Recovery(typed) => {
            key = RecoveryKey::parse(typed)?;
            Opener::Recovery(&key)
        }
        // That is for the vault it was made with, while the program runs.
        Secret::Quick(..) => return Err(ErrorKind::WrongSecretOrDamaged.into()),
    };
    then(&mut Tries::new(with))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use fastnotes_vault::env::{SystemClock, SystemRng};

    const PASSWORD: &str = "夠長的主密碼 一二三四五六";

    /// Says to stop once a number of reads have been made.
    struct Trip {
        reads: usize,
        after: usize,
        stop: Arc<AtomicBool>,
    }

    impl Disk for Trip {
        type File = <RealDisk as Disk>::File;
        type Lock = <RealDisk as Disk>::Lock;

        fn lock(&mut self, path: &Path) -> Result<Self::Lock, Error> {
            RealDisk.lock(path)
        }
        fn create_new(&mut self, path: &Path) -> Result<Self::File, Error> {
            RealDisk.create_new(path)
        }
        fn open(&mut self, path: &Path) -> Result<Self::File, Error> {
            RealDisk.open(path)
        }
        fn open_to_read(&mut self, path: &Path) -> Result<Self::File, Error> {
            RealDisk.open_to_read(path)
        }
        fn read_at(&mut self, file: &Self::File, at: u64, out: &mut [u8]) -> Result<usize, Error> {
            let read = RealDisk.read_at(file, at, out);
            self.reads += 1;
            if self.reads == self.after {
                self.stop.store(true, Ordering::Relaxed);
            }
            read
        }
        fn write_at(&mut self, file: &Self::File, at: u64, data: &[u8]) -> Result<(), Error> {
            RealDisk.write_at(file, at, data)
        }
        fn len(&mut self, file: &Self::File) -> Result<u64, Error> {
            RealDisk.len(file)
        }
        fn sync_file(&mut self, file: &Self::File) -> Result<(), Error> {
            RealDisk.sync_file(file)
        }
        fn sync_dir(&mut self, dir: &Path) -> Result<(), Error> {
            RealDisk.sync_dir(dir)
        }
        fn rename(&mut self, from: &Path, to: &Path) -> Result<(), Error> {
            RealDisk.rename(from, to)
        }
        fn remove(&mut self, path: &Path) -> Result<(), Error> {
            RealDisk.remove(path)
        }
        fn create_dir(&mut self, dir: &Path) -> Result<(), Error> {
            RealDisk.create_dir(dir)
        }
        fn list(&mut self, dir: &Path) -> Result<Vec<PathBuf>, Error> {
            RealDisk.list(dir)
        }
    }

    #[test]
    fn a_stop_after_the_last_file_was_copied_keeps_the_vault_shut() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/backup-trip");
        let _ = std::fs::remove_dir_all(&root);
        let backups = root.join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        let place = Place::new(&root.join("notes"), 256 << 20);
        let (made, _) = place.create(PASSWORD).unwrap();
        let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
        desk.start_writing(false).unwrap();
        desk.back_up_to(&place, &backups).unwrap();
        let report = desk.back_up(true).unwrap().run();
        desk.backed_up(report);
        let found = Found::look(&backups).unwrap();
        let (backup, folder) = found.backup();
        let open = |after: usize| {
            let own = backup.unlock(PASSWORD, 256 << 20).unwrap();
            let vault = own.header.vault();
            let stop = Arc::new(AtomicBool::new(false));
            let trip = Trip {
                reads: 0,
                after,
                stop: stop.clone(),
            };
            let mut disk = Until { disk: trip, stop };
            let shelf = Personal::new(Id(vault));
            let opened = opened(&mut disk, (backup, 0), folder, own, shelf);
            (
                opened.map(|_| ()).map_err(|error| error.kind),
                disk.disk.reads,
            )
        };
        let (whole, reads) = open(usize::MAX);
        assert_eq!(whole, Ok(()));
        assert_eq!(open(reads), (Err(ErrorKind::Cancelled), reads));
    }
}

#[cfg(test)]
mod trying {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use fastnotes_vault::env::{SystemClock, SystemRng};

    const MEMORY: u64 = 256 << 20;

    /// The one list of a backup of new notes with this password.
    fn list_of(root: &Path, password: &str) -> PathBuf {
        let backups = root.join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        let place = Place::new(&root.join("notes"), MEMORY);
        let (made, _) = place.create(password).unwrap();
        let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
        desk.start_writing(false).unwrap();
        desk.back_up_to(&place, &backups).unwrap();
        let report = desk.back_up(true).unwrap().run();
        desk.backed_up(report);
        Found::look(&backups).unwrap().lists.remove(0)
    }

    #[test]
    fn the_one_shown_is_derived_once_with_all_of_the_same_header() {
        const OWN: &str = "自己的主密碼 一二三四五六";
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/another-once");
        let _ = std::fs::remove_dir_all(&root);
        let theirs = list_of(&root.join("theirs"), "別人的主密碼 一二三四五六");
        let own = list_of(&root.join("own"), OWN);
        // Five of theirs with one header, all newer by name than the own one.
        let mixed = root.join("mixed");
        std::fs::create_dir_all(mixed.join("theirs")).unwrap();
        std::fs::create_dir_all(mixed.join("own")).unwrap();
        for number in 1..=5 {
            let name = format!("29991231-0fffffffffffff0{number}.fnl");
            std::fs::copy(&theirs, mixed.join("theirs").join(name)).unwrap();
        }
        std::fs::copy(&own, mixed.join("own").join(own.file_name().unwrap())).unwrap();
        let found = Found::look(&mixed).unwrap();
        let mut tries = Tries::new(Opener::Password(OWN, MEMORY));
        let ours = found.another_with(&mut tries).unwrap();
        assert_eq!(ours.backup().1, mixed.join("own"));
        assert_eq!(tries.derived(), 2);
    }

    #[test]
    fn what_could_not_be_listed_is_said_along_with_a_wrong_secret() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/another-unlisted");
        let _ = std::fs::remove_dir_all(&root);
        let theirs = list_of(&root.join("theirs"), "別人的主密碼 一二三四五六");
        let secret = Secret::Password(zeroize::Zeroizing::new("自己的主密碼 一二三四五六".into()));
        let place = Place::new(&root.join("new"), MEMORY);
        for failure in [Some(ErrorKind::Io.into()), None] {
            let found = Found::newest(vec![theirs.clone()], failure).unwrap();
            let refused = [
                place.another(&found, &secret).unwrap_err(),
                found.opened_by(&secret, MEMORY).unwrap_err(),
            ];
            for error in refused {
                assert_eq!(error.kind, ErrorKind::WrongSecretOrDamaged);
                let words = explain_refused(error.kind, found.unlisted());
                assert!(words.starts_with("這份備份不是用這個密碼建立的。"));
                let more = words.ends_with("另有資料夾讀不到，裡面可能有打得開的備份。");
                assert_eq!(more, failure.is_some(), "{words}");
            }
        }
    }

    #[test]
    fn a_backup_found_says_that_there_may_be_newer_ones() {
        const OWN: &str = "自己的主密碼 一二三四五六";
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/another-may-be");
        let _ = std::fs::remove_dir_all(&root);
        let theirs = list_of(&root.join("theirs"), "別人的主密碼 一二三四五六");
        let own = list_of(&root.join("own"), OWN);
        let secret = Secret::Password(zeroize::Zeroizing::new(OWN.into()));
        for (failure, more) in [
            (Some(CUT.into()), Some("沒有全部找完，可能有更新的備份")),
            (
                Some(ErrorKind::Io.into()),
                Some("有資料夾讀不到，可能有更新的備份"),
            ),
            (None, None),
        ] {
            let lists = vec![theirs.clone(), own.clone(), theirs.clone()];
            let found = Found::newest(lists, failure).unwrap();
            let earlier = found.earlier().unwrap();
            let other = found.opened_by(&secret, MEMORY).unwrap();
            for one in [found, earlier, other] {
                let told = one.tell(0);
                match more {
                    Some(more) => assert!(told.ends_with(more), "{told}"),
                    None => assert!(!told.contains("可能有更新的備份"), "{told}"),
                }
            }
        }
    }

    #[test]
    fn the_one_shown_counts_in_the_derivations_of_its_folder() {
        const OWN: &str = "自己的主密碼 一二三四五六";
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/another-limit");
        let _ = std::fs::remove_dir_all(&root);
        let mixed = root.join("mixed");
        std::fs::create_dir_all(&mixed).unwrap();
        // The one shown, two more of others, and then one's own.
        let passwords = [
            "第一個人的主密碼 一二三四",
            "第二個人的主密碼 一二三四",
            "第三個人的主密碼 一二三四",
            OWN,
        ];
        for (number, password) in passwords.into_iter().enumerate() {
            let list = list_of(&root.join(number.to_string()), password);
            let name = format!("29991231-0fffffffffffff0{}.fnl", 9 - number);
            std::fs::copy(list, mixed.join(name)).unwrap();
        }
        let found = Found::look(&mixed).unwrap();
        let secret = Secret::Password(zeroize::Zeroizing::new(OWN.into()));
        let place = Place::new(&root.join("new"), MEMORY);
        let refused = place.another(&found, &secret).unwrap_err();
        assert_eq!(refused.kind, ErrorKind::WrongSecretOrDamaged);
        // One's own was never tried, so the secret may well be right.
        assert_eq!(found.why(refused.kind), NOT_ALL);
    }

    #[test]
    fn a_secret_is_not_said_to_be_wrong_beside_a_backup_that_cannot_be_read() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/another-unread");
        let _ = std::fs::remove_dir_all(&root);
        let good = list_of(&root, "第一個人的主密碼 一二三四");
        let bad = good.with_file_name("20000101-0000000000000001.fnl");
        std::fs::write(&bad, "x").unwrap();
        let secret = Secret::Password(zeroize::Zeroizing::new("自己的主密碼 一二三四五六".into()));
        // One that is tried after the one shown, and a newer one that was passed over.
        for lists in [
            vec![good.clone(), bad.clone()],
            vec![bad.clone(), good.clone()],
        ] {
            let found = Found::newest(lists, None).unwrap();
            let refused = found.opened_by(&secret, MEMORY).unwrap_err();
            assert_eq!(found.why(refused.kind), UNTRIED);
        }
        // Not all found goes first.
        let mut lists = vec![good.clone(); MOST_LISTS + 2];
        lists.insert(1, bad);
        let found = Found::newest(lists, None).unwrap();
        let refused = found.opened_by(&secret, MEMORY).unwrap_err();
        assert_eq!(found.why(refused.kind), NOT_ALL);
    }

    #[test]
    fn going_to_an_earlier_backup_keeps_that_one_could_not_be_read() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/another-earlier");
        let _ = std::fs::remove_dir_all(&root);
        let good = list_of(&root, "第一個人的主密碼 一二三四");
        let bad = good.with_file_name("20000101-0000000000000001.fnl");
        std::fs::write(&bad, "x").unwrap();
        let secret = Secret::Password(zeroize::Zeroizing::new("自己的主密碼 一二三四五六".into()));
        // Passed over while going back, and passed over before that.
        for lists in [
            vec![good.clone(), bad.clone(), good.clone()],
            vec![bad.clone(), good.clone(), good.clone()],
        ] {
            let found = Found::newest(lists, None).unwrap().earlier().unwrap();
            let refused = found.opened_by(&secret, MEMORY).unwrap_err();
            assert_eq!(found.why(refused.kind), UNTRIED);
        }
    }

    #[test]
    fn going_to_another_folder_says_that_a_newer_one_there_cannot_be_read() {
        const OWN: &str = "自己的主密碼 一二三四五六";
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/another-newer");
        let _ = std::fs::remove_dir_all(&root);
        let theirs = list_of(&root.join("theirs"), "別人的主密碼 一二三四五六");
        let own = list_of(&root.join("own"), OWN);
        let bad = own.with_file_name("29991231-0fffffffffffffff.fnl");
        std::fs::write(&bad, "x").unwrap();
        let secret = Secret::Password(zeroize::Zeroizing::new(OWN.into()));
        let found = Found::newest(vec![theirs.clone(), bad.clone(), own.clone()], None).unwrap();
        let other = found.opened_by(&secret, MEMORY).unwrap();
        assert!(other.tell(0).starts_with("較新的備份讀不出來"));
        // Within one folder the words of the switch say that it is an earlier one.
        let newer = own.with_file_name("29991230-0fffffffffffffff.fnl");
        std::fs::write(&newer, "x").unwrap();
        let beside = own.with_file_name("29991231-1fffffffffffffff.fnl");
        std::fs::copy(&theirs, &beside).unwrap();
        let shown = Found::newest(vec![beside, newer, own], None).unwrap();
        let shown = shown.opened_by(&secret, MEMORY).unwrap();
        assert!(shown.tell(0).starts_with("這份備份是"));
    }

    #[test]
    fn a_secret_is_wrong_only_once_every_backup_was_tried() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/another-all");
        let _ = std::fs::remove_dir_all(&root);
        let list = list_of(&root, "第一個人的主密碼 一二三四");
        let secret = Secret::Password(zeroize::Zeroizing::new("自己的主密碼 一二三四五六".into()));
        let found = Found::newest(vec![list.clone()], None).unwrap();
        let refused = found.opened_by(&secret, MEMORY).unwrap_err();
        assert!(found
            .why(refused.kind)
            .starts_with("這份備份不是用這個密碼建立的。"));
        // The limit includes the list on the screen. No more is left at exactly 40.
        let found = Found::newest(vec![list.clone(); MOST_LISTS], None).unwrap();
        let refused = found.opened_by(&secret, MEMORY).unwrap_err();
        assert!(found
            .why(refused.kind)
            .starts_with("這份備份不是用這個密碼建立的。"));
        let found = Found::newest(vec![list; MOST_LISTS + 1], None).unwrap();
        let refused = found.opened_by(&secret, MEMORY).unwrap_err();
        assert_eq!(found.why(refused.kind), NOT_ALL);
    }
}

#[cfg(test)]
mod listing {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const VAULT: &str = "0123456789abcdef0123456789abcdef";

    /// Fails for `src` and for the name of a vault, and has one list in what else is below `place`.
    fn list(place: &Path, folder: &Path) -> Result<Vec<PathBuf>, Error> {
        if folder.ends_with("src") || folder.ends_with(VAULT) {
            return Err(ErrorKind::Io.into());
        }
        let day = folder.join("20261227-0000000000000001.fnl");
        Ok(if folder == place {
            Vec::new()
        } else {
            vec![day]
        })
    }

    #[test]
    fn a_vault_folder_that_cannot_be_looked_at_is_not_taken_to_be_missing() {
        let place = Path::new(env!("CARGO_MANIFEST_DIR"));
        // No system can look at a name with a NUL in it.
        let below = [Ok(PathBuf::from("\0").join(VAULT))];
        let (lists, failure) =
            lists_of(place, below.into_iter(), |folder| list(place, folder)).unwrap();
        assert!(lists.is_empty());
        assert_eq!(failure.map(|error| error.kind), Some(ErrorKind::Io));
    }

    #[test]
    fn an_error_while_listing_keeps_the_rest_and_is_not_no_backups() {
        let place = Path::new(env!("CARGO_MANIFEST_DIR"));
        let below = [
            Err(std::io::ErrorKind::PermissionDenied.into()),
            Ok(place.join("tests")),
        ];
        let (lists, failure) =
            lists_of(place, below.into_iter(), |folder| list(place, folder)).unwrap();
        assert_eq!(lists.len(), 1);
        assert_eq!(failure.map(|error| error.kind), Some(ErrorKind::Io));

        let told = |failure| Found::newest(Vec::new(), failure).unwrap_err().kind;
        assert_eq!(told(Some(ErrorKind::Io.into())), ErrorKind::Io);
        assert_eq!(told(None), ErrorKind::NotFound);
    }

    #[test]
    fn a_folder_below_that_cannot_be_listed_is_passed_over() {
        let place = Path::new(env!("CARGO_MANIFEST_DIR"));
        let below = [Ok(place.join("src")), Ok(place.join("tests"))];
        let (lists, failure) =
            lists_of(place, below.into_iter(), |folder| list(place, folder)).unwrap();
        assert_eq!(lists.len(), 1);
        assert!(failure.is_none());
    }

    #[test]
    fn only_so_many_folders_that_are_no_vaults_are_listed() {
        let place = Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = place.join("../../target/tmp/listing-many");
        std::fs::create_dir_all(root.join(VAULT)).unwrap();
        let other = place.join("tests");
        let below = std::iter::repeat_n(other, MOST_OTHERS + 5);
        let below = below.chain([root.join(VAULT)]).map(Ok);
        let mut listed = Vec::new();
        lists_of(place, below, |folder| {
            listed.push(folder.to_path_buf());
            Ok(Vec::new())
        })
        .unwrap();
        // With the picked one itself and the vault's.
        assert_eq!(listed.len(), MOST_OTHERS + 2);
        assert_eq!(listed.last(), Some(&root.join(VAULT)));
    }

    #[test]
    fn a_folder_that_was_not_looked_through_to_the_end_is_said_to_be_so() {
        let place = Path::new(env!("CARGO_MANIFEST_DIR"));
        let other = place.join("tests");
        for many in [MOST_OTHERS + 1, MOST_ENTRIES + 1] {
            let below = std::iter::repeat_n(&other, many).cloned().map(Ok);
            let (_, failure) = lists_of(place, below, |_| Ok(Vec::new())).unwrap();
            let none = Found::newest(Vec::new(), failure).unwrap_err();
            assert_eq!(explain_refused(none.kind, false), NOT_ALL, "{many}");
        }
        let below = std::iter::repeat_n(&other, MOST_OTHERS).cloned().map(Ok);
        let (_, failure) = lists_of(place, below, |_| Ok(Vec::new())).unwrap();
        assert!(failure.is_none());
    }

    #[test]
    fn a_folder_of_a_vault_that_cannot_be_listed_is_told_of() {
        let place = Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = place.join("../../target/tmp/listing-vault");
        std::fs::create_dir_all(root.join(VAULT)).unwrap();
        let below = [Ok(root.join(VAULT)), Ok(place.join("tests"))];
        let (lists, failure) =
            lists_of(place, below.into_iter(), |folder| list(place, folder)).unwrap();
        assert_eq!(lists.len(), 1);
        assert_eq!(failure.map(|error| error.kind), Some(ErrorKind::Io));
    }
}
