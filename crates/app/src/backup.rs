//! Backups: one a day by itself, notes taken back from one, and all of it brought back on a
//! computer that has nothing (`docs/format.md` §9). A [`Task`] is run by a thread, as the
//! folder may be slow, and what it brought is given to [`Desk::backed_up`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_note::library::{Library, SaveError};
use fastnotes_note::{Note, Object, Personal, Settings, Shelf, Team};
use fastnotes_vault::backup::{back_up, folder, lists, Backup, Done, Source, DAYS};
use fastnotes_vault::disk::{Disk, MemDisk, Until};
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::header::Unlocked;
use fastnotes_vault::keys::MasterKey;
use fastnotes_vault::open::Layout;
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::{Error, ErrorKind};

use crate::desk::{explain_store, full_time, note, Desk};
use crate::page::{Of, Page, Row};
use crate::past::{How, Past, Pasts};
use crate::place::Place;
use crate::vaults::Home;

/// Unlocking comes first, then a backup.
const FIRST: Duration = Duration::from_secs(10);
/// When to try again after it failed.
const AGAIN: Duration = Duration::from_secs(10 * 60);

/// How the backups are doing.
#[derive(Debug, Default)]
pub(crate) struct Backing {
    /// Those that are there, the newest first.
    days: Vec<Day>,
    /// The day on which one was made or found last.
    good: Option<Date>,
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
}

/// Something to be done away from the window.
#[derive(Debug)]
pub struct Task {
    disk: Until<RealDisk>,
    /// Where the backups of all vaults are.
    place: PathBuf,
    /// The vaults, the personal one first.
    vaults: Vec<(Layout, Unlocked)>,
    what: What,
}

#[derive(Debug)]
enum What {
    /// Make a backup, even if there is one of the day already.
    Make { day: u32, now_ms: u64, again: bool },
    /// Read what the notes were.
    Read(PathBuf),
}

/// What a [`Task`] did.
#[derive(Debug)]
pub struct Report(Did);

#[derive(Debug)]
enum Did {
    Made(Result<(Option<Done>, Vec<Day>), Error>),
    Read(Result<Then, Error>),
}

/// The notes as they were in a backup.
#[derive(Debug)]
struct Then {
    time_ms: u64,
    notes: Vec<(Id, Home, u64, Note)>,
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
        Report(match self.what {
            What::Make { day, now_ms, again } => Did::Made(self.make(day, now_ms, again)),
            What::Read(ref list) => {
                let list = list.clone();
                Did::Read(self.read(&list).inspect_err(|error| lost(error)))
            }
        })
    }

    fn make(
        &mut self,
        day: u32,
        now_ms: u64,
        again: bool,
    ) -> Result<(Option<Done>, Vec<Day>), Error> {
        let mut sources = self
            .vaults
            .iter()
            .map(|(layout, unlocked)| Source { layout, unlocked });
        let personal = sources.next().ok_or(Error::new(ErrorKind::NotFound))?;
        let teams: Vec<Source> = sources.collect();
        let folder = folder(&self.place, &personal.unlocked.header.vault());
        let days = days(&mut self.disk, &folder, personal.unlocked)?;
        if !again && days.iter().any(|made| made.day == day) {
            return Ok((None, days));
        }
        let done = back_up(&mut self.disk, &self.place, &personal, &teams, day, now_ms)?;
        let days = self::days(&mut self.disk, &folder, personal.unlocked)?;
        Ok((Some(done), days))
    }

    fn read(&mut self, list: &Path) -> Result<Then, Error> {
        let missing = || Error::new(ErrorKind::NotFound);
        let (_, personal) = self.vaults.first().ok_or_else(missing)?;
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
    disk: &mut impl Disk,
    (backup, index): (&Backup, usize),
    folder: &Path,
    own: Unlocked,
    shelf: S,
) -> Result<Library<MemDisk, S>, Error> {
    let mut memory = MemDisk::default();
    let vault = own.header.vault();
    let layout = Layout::new(Path::new("vault"), Path::new("anchors"), &vault);
    backup.restore(disk, folder, index, &own, &mut memory, &layout, false)?;
    Library::open(memory, (), layout, own, shelf)
}

fn notes<S: Shelf>(from: &Library<MemDisk, S>, home: Home) -> Vec<(Id, Home, u64, Note)> {
    let notes = from
        .objects()
        .filter_map(|(id, object, time_ms)| match object {
            Object::Note(note) => Some((id, home, time_ms, (**note).clone())),
            _ => None,
        });
    notes.collect()
}

/// The backups in a folder that this vault made, the newest first.
fn days(disk: &mut impl Disk, folder: &Path, personal: &Unlocked) -> Result<Vec<Day>, Error> {
    let mut days = Vec::new();
    for list in lists(disk, folder)? {
        let read = Backup::read(disk, &list);
        let backup = match read.and_then(|backup| backup.verify(personal).map(|()| backup)) {
            Ok(backup) => backup,
            Err(error) if error.kind == ErrorKind::Cancelled => return Err(error),
            // One that is damaged is kept, but nothing can be done with it.
            Err(error) => {
                note("Backup", error.kind);
                continue;
            }
        };
        let objects = backup
            .vaults()?
            .iter()
            .fold(0, |sum: u32, (_, _, objects)| sum.saturating_add(*objects));
        days.push(Day {
            list,
            time_ms: backup.time_ms,
            day: backup.day,
            objects,
        });
    }
    days.sort_by_key(|day| std::cmp::Reverse(day.time_ms));
    Ok(days)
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
        let settings = Settings { backups };
        let (vaults, clock, rng) = self.parts();
        let set = vaults.mine.set(settings, clock, rng);
        set.map_err(FolderError::Store)?;
        // Whoever is at it still writes to the folder of before.
        *self.backing_mut() = Backing::default();
        Ok(())
    }

    /// When the next backup is to be made, if there is a folder for it.
    pub fn backup_at(&self, now: Instant) -> Option<Instant> {
        let backing = self.backing();
        if backing.busy || self.backup_folder().is_empty() || backing.good == self.today() {
            return None;
        }
        Some(backing.after.unwrap_or(now))
    }

    /// Begins to make one. `again` says that the user wants it now.
    pub fn back_up(&mut self, again: bool) -> Option<Task> {
        let day = self.today()?;
        let day =
            10_000 * u32::from(day.year()) + 100 * u32::from(day.month()) + u32::from(day.day());
        let now_ms = self.now_ms();
        self.task(What::Make { day, now_ms, again })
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
        let mut sources = vec![vaults.mine.source()];
        sources.extend(vaults.team.as_ref().map(Library::source));
        self.backing_mut().busy = true;
        Some(Task {
            disk: Until {
                disk: RealDisk,
                stop: self.backing().stop.0.clone(),
            },
            place,
            vaults: sources,
            what,
        })
    }

    /// Takes in what a task did. Gives the notes that were read, of those that are not
    /// what they were then, and when that was.
    pub fn backed_up(&mut self, report: Report) -> Option<Result<(String, Pasts), Error>> {
        let today = self.today();
        let backing = self.backing_mut();
        backing.busy = false;
        match report.0 {
            Did::Made(Ok((done, days))) => {
                (backing.good, backing.days) = (today, days);
                if let Some(done) = done {
                    backing.last = Some(Ok(done));
                } else if backing.last.as_ref().is_some_and(Result::is_err) {
                    backing.last = None;
                }
                None
            }
            Did::Made(Err(error)) => {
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
        let other = |(id, home, _, note): &(Id, Home, u64, Note)| {
            let here = *home == Home::Mine || self.has_team();
            here && vaults.note(*id) != Some(note)
        };
        let rows = then.notes.into_iter().filter(other);
        let rows = rows.map(|(id, home, time_ms, note)| Past {
            id,
            home,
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
        if let Some(Ok(done)) = &backing.last {
            if done.raw {
                say(
                    "筆記庫的檔案有問題，已原樣備份，較早的備份都保留著。".into(),
                    true,
                );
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
        let failed = matches!(self.backing().last, Some(Err(_)));
        match self.backup_folder().is_empty() {
            true => Some("還沒有備份"),
            false => failed.then_some("備份沒有成功"),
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

/// Why nothing came back from a backup.
#[track_caller]
pub fn explain_restore(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::WrongSecretOrDamaged => "密碼不對。要用備份當時的主密碼，改過密碼的請試舊的。",
        // No backups there, or none earlier, which is no error. [`lost`] notes a file
        // that is gone from the one that was chosen.
        ErrorKind::NotFound => "找不到可用或更早的備份，沒有更動任何檔案。",
        ErrorKind::Damaged | ErrorKind::Unusable | ErrorKind::Exists => {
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
    pub(crate) fn files<D: Disk>(&self, note: &Note, mine: &mut Library<D>) -> Result<(), Error> {
        for file in &note.files {
            let from = (&mut RealDisk, &*self.folder);
            match mine.take_file((&self.backup, 0), from, file.id) {
                // It was missing then, too.
                Err(error) if error.kind == ErrorKind::NotFound => {}
                other => other?,
            }
        }
        Ok(())
    }
}

/// The backups in a folder that the user picked, the newest first.
#[derive(Debug)]
pub struct Found {
    lists: Vec<PathBuf>,
    at: usize,
    chosen: Backup,
}

impl Found {
    /// Looks in a folder that was set for backups, or in that of one vault below it.
    pub fn look(place: &Path) -> Result<Found, Error> {
        let below = std::fs::read_dir(place).map_err(|e| crate::place::failed(e))?;
        let below = below.flatten().map(|entry| entry.path());
        let below = below.filter(|path| path.is_dir());
        let mut found: Vec<(String, PathBuf)> = Vec::new();
        for folder in std::iter::once(place.to_path_buf()).chain(below) {
            for list in lists(&mut RealDisk, &folder)? {
                // Named by the day and then by the time.
                let name = list.file_stem().unwrap_or_default().to_string_lossy();
                let time = name.split_once('-').map(|(_, time)| time.to_string());
                found.extend(time.map(|time| (time, list.clone())));
            }
        }
        found.sort_by(|a, b| b.cmp(a));
        let lists: Vec<PathBuf> = found.into_iter().map(|(_, list)| list).collect();
        Found::from(lists, 0)
    }

    /// The first from this one on that can be read.
    fn from(lists: Vec<PathBuf>, at: usize) -> Result<Found, Error> {
        for (at, list) in lists.iter().enumerate().skip(at) {
            match Backup::read(&mut RealDisk, list) {
                Ok(chosen) => return Ok(Found { at, chosen, lists }),
                Err(error) => note("Restore", error.kind),
            }
        }
        Err(ErrorKind::NotFound.into())
    }

    /// The one before this one.
    pub fn earlier(&self) -> Result<Found, Error> {
        Found::from(self.lists.clone(), self.at + 1)
    }

    /// Which one it is, in words. `zone_ms` is local time less UTC.
    pub fn tell(&self, zone_ms: i64) -> String {
        let vaults = self.chosen.vaults().unwrap_or_default();
        let objects = vaults.iter().map(|(_, _, objects)| *objects);
        let objects = objects.fold(0, u32::saturating_add);
        let time = full_time(self.chosen.time_ms, zone_ms);
        format!("這份備份是 {time} 存的，有 {objects} 筆內容")
    }

    pub(crate) fn backup(&self) -> (&Backup, &Path) {
        let list = self.lists.get(self.at).and_then(|list| list.parent());
        (&self.chosen, list.unwrap_or(Path::new("")))
    }
}
