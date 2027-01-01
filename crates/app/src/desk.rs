//! What the user works on: the list of notes that match, the note that is open,
//! and saving it by itself a moment after typing stops.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::time::{Duration, Instant};

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::search::{byte_ranges, Hit, Query};
use fastnotes_core::syntax::{Anchor, Document, Inline, InlineKind, VisibleText};
use fastnotes_note::library::{new_id, Change, Library, SaveError};
use fastnotes_note::{File, Note, Object, Space, Team};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::header::Copies;
use fastnotes_vault::open::{Findings, MarkCheck, Reason};
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::NoteKind;

use crate::backup::Backing;
use crate::paragraph::Names;
use crate::share::Sharing;
use crate::tidy::Tidying;
use crate::vaults::{Home, Origin, Vaults};

/// Most notes listed; the search still counts the rest.
const LISTED: usize = 500;
/// Saved so long after the last change.
const QUIET: Duration = Duration::from_millis(1_000);
/// And at the latest so long after the first one that is not saved.
const LONGEST: Duration = Duration::from_secs(10);
/// Tried again so long after a failure.
const AGAIN: Duration = Duration::from_secs(5);
/// How often the store's mark is brought up to date.
const MARK: Duration = Duration::from_secs(60);
/// Bytes at the start of a note that the list shows a line from.
const HEAD: usize = 600;
/// Bytes around a found word that the list shows.
const AROUND: usize = 30;
/// Name of a note without title or text.
const UNNAMED: &str = "未命名的筆記";

/// The note that is open.
struct Page {
    id: Id,
    origin: Origin,
    /// Changes that are not stored: when the first and the last were made.
    dirty: Option<(Instant, Instant)>,
    /// Not before this, after a failure.
    after: Option<Instant>,
}

/// What a note in the list looks like.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Title, or the start of the text.
    pub title: String,
    /// Where the words are in the title, in bytes.
    pub marked: Vec<Range<usize>>,
    /// Some of the text.
    pub detail: String,
    /// When it was last changed: a time today, otherwise a date.
    pub when: String,
}

/// Objects before and after something was done to them at once. The first one is what the
/// user did it to.
struct Step {
    origin: Origin,
    parts: Vec<Part>,
}

/// One object of a [`Step`].
struct Part {
    id: Id,
    before: Option<Object>,
    after: Option<Object>,
}

/// The notes as one window uses them.
pub struct Desk<D: Disk, C, R> {
    vaults: Vaults<D>,
    clock: C,
    rng: R,
    /// Local time less UTC, in milliseconds.
    zone_ms: i64,
    query: Query,
    hits: Vec<Hit>,
    total: usize,
    page: Option<Page>,
    /// The last step that can be taken back.
    last: Option<Step>,
    names: Names,
    marked: Option<Instant>,
    /// Older header copies were replaced when writing began.
    renewed: bool,
    backing: Backing,
    tidying: Tidying,
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// The desk of an opened vault, with every note listed.
    pub fn new(vaults: Vaults<D>, clock: C, rng: R, zone_ms: i64) -> Self {
        let mut desk = Desk {
            vaults,
            clock,
            rng,
            zone_ms,
            query: Query::default(),
            hits: Vec::new(),
            total: 0,
            page: None,
            last: None,
            names: Names::default(),
            marked: None,
            renewed: false,
            backing: Backing::begin(),
            tidying: Tidying::default(),
        };
        desk.relist();
        desk
    }

    /// The personal vault underneath.
    pub fn library(&self) -> &Library<D> {
        &self.vaults.mine
    }

    /// The personal vault, to keep the key of a space in.
    pub(crate) fn personal(&mut self) -> &mut Library<D> {
        &mut self.vaults.mine
    }

    /// Both vaults.
    pub fn vaults(&self) -> &Vaults<D> {
        &self.vaults
    }

    pub(crate) fn vaults_mut(&mut self) -> &mut Vaults<D> {
        &mut self.vaults
    }

    pub(crate) fn backing(&self) -> &Backing {
        &self.backing
    }

    pub(crate) fn backing_mut(&mut self) -> &mut Backing {
        &mut self.backing
    }

    pub(crate) fn tidying(&self) -> Tidying {
        self.tidying
    }

    pub(crate) fn set_tidying(&mut self, tidying: Tidying) {
        self.tidying = tidying;
    }

    /// The vaults and what it takes to write to them.
    pub(crate) fn parts(&mut self) -> (&mut Vaults<D>, &C, &mut R) {
        (&mut self.vaults, &self.clock, &mut self.rng)
    }

    /// Stores what is kept about the team space.
    pub(crate) fn keep_space(&mut self, space: Space) -> Result<(), SaveError> {
        let mine = &mut self.vaults.mine;
        mine.change_space(space, &self.clock, &mut self.rng)
    }

    /// What the user should hear about the vaults, before anything is written to them.
    pub fn warning(&self) -> Option<String> {
        let mine = &self.vaults.mine;
        let mut said: Vec<String> = Vec::new();
        if self.vaults.selected_rescue || mine.header().rescue_format() || mine.settings().rescued {
            said.push("救援庫未驗證，內容可能不完整或不是最新版".into());
        }
        if !self.vaults.selected_rescue
            && !mine.findings().read_only.is_empty()
            && !mine.findings().read_only.contains(&Reason::NewerHeader)
        {
            said.push("若無合適備份，請鎖定後到主密碼頁選「救援到新庫」".into());
        }
        let told = trouble(mine.findings(), mine.copies(), self.renewed);
        said.extend(told.map(String::from));
        if let Some(team) = &self.vaults.team {
            let team = trouble(team.findings(), team.copies(), false);
            said.extend(team.map(|words| format!("團隊空間：{words}")));
        }
        said.extend(self.vaults.trouble.clone());
        (!said.is_empty()).then(|| said.join("；") + "。")
    }

    /// Which vaults look older than when they were last open, or like others, so that the
    /// user has to accept them before anything is written.
    pub fn doubted(&self) -> Option<&'static str> {
        let team = self.vaults.team.as_ref();
        let team = team.is_some_and(Library::needs_confirmation);
        match (self.vaults.mine.needs_confirmation(), team) {
            (true, true) => Some("個人筆記與團隊空間都"),
            (true, false) => Some("個人筆記庫"),
            (false, true) => Some("團隊空間"),
            (false, false) => None,
        }
    }

    /// Whether something in the files of the notes is damaged or could not be read.
    pub fn damaged(&self) -> bool {
        let damaged = |findings: &Findings, copies: &Copies| {
            let read_only = findings.read_only.iter();
            read_only.into_iter().any(|why| *why != Reason::NewerHeader)
                || findings.torn
                || findings.history_incomplete
                || copies.damaged
                || copies.only_outside
        };
        let mine = &self.vaults.mine;
        let team = self.vaults.team.as_ref();
        self.vaults.unreadable() > 0
            || damaged(mine.findings(), mine.copies())
            || team.is_some_and(|team| damaged(team.findings(), team.copies()))
    }

    /// Prepares for saving; see [`Library::start_writing`]. A team space that cannot be
    /// written to is no reason to lock the personal notes.
    pub fn start_writing(&mut self, confirmed: bool) -> Result<(), Error> {
        let put_back = self.vaults.mine.copies().folder_behind;
        self.vaults.mine.start_writing(confirmed, &self.clock)?;
        // Writing the copies anew clears the flag; the user is still to hear of it.
        self.renewed |= put_back && !self.vaults.mine.copies().folder_behind;
        self.marked = Some(Instant::now());
        if let Some(team) = &mut self.vaults.team {
            let started = team.start_writing(confirmed, &self.clock);
            if let Err(error) = started {
                note("Team", error.kind);
                self.vaults.trouble = Some("團隊空間目前只能閱讀".into());
            }
        }
        Ok(())
    }

    /// Closes the vault of the team space.
    pub(crate) fn leave_team(&mut self) {
        if self.home() == Some(Home::Team) {
            self.page = None;
        }
        if self
            .last
            .as_ref()
            .is_some_and(|step| step.origin.home == Home::Team)
        {
            self.last = None;
        }
        (self.vaults.team, self.vaults.sharing) = (None, Sharing::default());
    }

    /// The names that marks in a text stand for.
    pub fn names(&self) -> &Names {
        &self.names
    }

    /// Lists the notes with these words.
    pub fn look_for(&mut self, words: &str) {
        self.query.text = words.to_string();
        self.list();
    }

    fn list(&mut self) {
        let results = self.vaults.search(&self.query, LISTED);
        self.hits = results.hits;
        self.total = results.total;
    }

    /// How many notes are listed.
    pub fn listed(&self) -> usize {
        self.hits.len()
    }

    /// How many match, listed or not.
    pub fn total(&self) -> usize {
        self.total
    }

    /// All that match, listed or not.
    pub(crate) fn matching(&self) -> Vec<Id> {
        let results = self.vaults.search(&self.query, usize::MAX);
        results.hits.iter().map(|hit| hit.id).collect()
    }

    /// Whether only some notes are listed because of what is looked for.
    pub fn looking(&self) -> bool {
        !self.query.text.trim().is_empty()
    }

    /// The note at a place of the list.
    pub fn at(&self, index: usize) -> Option<Id> {
        self.hits.get(index).map(|hit| hit.id)
    }

    /// Where a note is in the list.
    pub fn position(&self, id: Id) -> Option<usize> {
        self.hits.iter().position(|hit| hit.id == id)
    }

    /// How the note at a place of the list looks.
    pub fn row(&self, index: usize) -> Option<Row> {
        let hit = self.hits.get(index)?;
        let note = self.vaults.note(hit.id)?;
        let title = title_of(note);
        // The places are only right for a title the note really has.
        let marked = if note.title.trim().is_empty() || self.query.text.trim().is_empty() {
            Vec::new()
        } else {
            let found = self.vaults.title_marks(hit.id, &self.query, 20);
            byte_ranges(&title, &found.unwrap_or_default())
        };
        let detail = match hit.body_at.filter(|_| hit.title_terms == 0) {
            Some(at) => around(&note.text, at, &self.names),
            None => lines(&note.text, &self.names).find(|line| *line != title),
        };
        let changed = self.vaults.changed_ms(hit.id).unwrap_or_default();
        let detail = detail.unwrap_or_default();
        let shared = self.vaults.home(hit.id) == Some(Home::Team);
        Some(Row {
            title,
            marked,
            detail: match shared {
                true => format!("團隊　{detail}"),
                false => detail,
            },
            when: self.when(changed),
        })
    }

    fn when(&self, ms: u64) -> String {
        let (day, minute) = local(ms, self.zone_ms);
        let (today, _) = local(self.clock.now_ms(), self.zone_ms);
        match (date_of(day), date_of(today)) {
            _ if day == today => format!("{:02}:{:02}", minute / 60, minute % 60),
            (Some(day), Some(today)) if day.year() == today.year() => {
                format!("{}/{}", day.month(), day.day())
            }
            (Some(day), _) => format!("{}/{}/{}", day.year(), day.month(), day.day()),
            _ => String::new(),
        }
    }

    /// The day and the minute of a time.
    pub(crate) fn time(&self, ms: u64) -> String {
        let (day, minute) = local(ms, self.zone_ms);
        let (today, _) = local(self.clock.now_ms(), self.zone_ms);
        let time = format!("{:02}:{:02}", minute / 60, minute % 60);
        match (date_of(day), date_of(today)) {
            _ if day == today => format!("今天 {time}"),
            (Some(day), Some(today)) if day.year() == today.year() => {
                format!("{}/{} {time}", day.month(), day.day())
            }
            _ => full_time(ms, self.zone_ms),
        }
    }

    /// The day with its year and the minute of a time.
    pub(crate) fn full_time(&self, ms: u64) -> String {
        full_time(ms, self.zone_ms)
    }

    /// The note that is open.
    pub fn open_note(&self) -> Option<Id> {
        self.page.as_ref().map(|page| page.id)
    }

    /// Opens a note, unless what is open has to be saved first, as
    /// [`Desk::unsaved`] tells.
    pub fn open(&mut self, id: Id) -> Option<&Note> {
        if self.unsaved() {
            return None;
        }
        // What is not a note must not be opened, or typing would write over it.
        let home = self.vaults.home(id)?;
        self.vaults.note_in(home, id)?;
        self.page = Some(Page {
            id,
            origin: self.vaults.origin(home)?,
            dirty: None,
            after: None,
        });
        self.vaults.note_in(home, id)
    }

    /// Opens a new note, which is stored in this vault once something is written in it.
    /// Whatever is open has to be saved first.
    pub fn begin(&mut self, home: Home) -> Result<Id, Error> {
        if self.unsaved() {
            return Err(ErrorKind::Cancelled.into());
        }
        let id = new_id(&mut self.rng)?;
        self.page = Some(Page {
            id,
            origin: self
                .vaults
                .origin(home)
                .ok_or(Error::new(ErrorKind::NotFound))?,
            dirty: None,
            after: None,
        });
        Ok(id)
    }

    /// Which vault the open note is in, or will be.
    pub fn home(&self) -> Option<Home> {
        self.page.as_ref().map(|page| page.origin.home)
    }

    /// The vault of the page, if it is still here.
    pub(crate) fn page_origin(&self) -> Option<Origin> {
        let origin = self.page.as_ref()?.origin;
        (self.vaults.origin(origin.home) == Some(origin)).then_some(origin)
    }

    /// Something in the open note was changed.
    pub fn touched(&mut self, now: Instant) {
        if let Some(page) = &mut self.page {
            let first = page.dirty.map_or(now, |(first, _)| first);
            page.dirty = Some((first, now));
        }
    }

    /// Whether the open note has changes that are not stored.
    pub fn unsaved(&self) -> bool {
        self.page.as_ref().is_some_and(|page| page.dirty.is_some())
    }

    /// When [`Desk::save`] is next due.
    pub fn due(&self) -> Option<Instant> {
        let page = self.page.as_ref()?;
        let (first, last) = page.dirty?;
        let due = (last + QUIET).min(first + LONGEST);
        Some(page.after.map_or(due, |after| due.max(after)))
    }

    /// Leaves saving for a moment, as when a word is only half composed.
    pub fn put_off(&mut self, now: Instant) {
        if let Some(page) = &mut self.page {
            page.after = Some(now + QUIET);
        }
    }

    /// Stores the open note as it is on the screen, if it was changed.
    pub fn save(&mut self, title: &str, text: &str, now: Instant) -> Result<(), SaveError> {
        let Some(page) = self.page.as_mut().filter(|page| page.dirty.is_some()) else {
            return Ok(());
        };
        let (id, home) = (page.id, page.origin.home);
        if self.vaults.origin(home) != Some(page.origin) {
            page.after = Some(now + AGAIN);
            return Err(Error::new(ErrorKind::NotFound).into());
        }
        let mut note = match self.vaults.note_in(home, id) {
            Some(note) if note.title == title && note.text == text => {
                page.dirty = None;
                return Ok(());
            }
            Some(note) => note.clone(),
            None if title.trim().is_empty() && text.trim().is_empty() => {
                page.dirty = None;
                return Ok(());
            }
            // Something else has this id now, as when it was taken into another note.
            None if self.vaults.object_in(home, id).is_some() => {
                page.after = Some(now + AGAIN);
                return Err(SaveError::Taken);
            }
            None => Note::new(self.clock.now_ms()),
        };
        note.title = title.to_string();
        note.text = text.to_string();
        if let NoteKind::Person { name, .. } = &mut note.kind {
            // The title is where a name is changed.
            if !title.trim().is_empty() {
                *name = title.trim().to_string();
            }
        }
        page.after = Some(now + AGAIN);
        self.store(home, id, Object::Note(Box::new(note)))?;
        if let Some(page) = &mut self.page {
            (page.dirty, page.after) = (None, None);
        }
        Ok(())
    }

    /// Leaves the open note without storing its last changes, which the user
    /// has to have agreed to.
    pub fn abandon(&mut self) {
        self.page = None;
    }

    pub(crate) fn store(&mut self, home: Home, id: Id, object: Object) -> Result<(), SaveError> {
        self.change(home, vec![Change::Put(id, object)])
    }

    /// What a mark with this id shows: for a note that was taken into another one, the
    /// name of that.
    fn name(&self, id: Id) -> Option<String> {
        name_of(self.vaults.object(self.vaults.follow(id))?)
    }

    fn name_all(&mut self) {
        let ids = self.vaults.objects().map(|(id, _)| id);
        let names = ids.filter_map(|id| Some((id, self.name(id)?)));
        let names: Vec<(Id, String)> = names.collect();
        self.names.extend(names);
    }

    /// The vaults may have changed without a complete list of what changed.
    pub(crate) fn relist(&mut self) {
        self.names.clear();
        self.name_all();
        self.names
            .insert(self.vaults.mine.work().owner(), "我".into());
        self.list();
    }

    /// Stores all of these or none.
    pub(crate) fn change(&mut self, home: Home, changes: Vec<Change>) -> Result<(), SaveError> {
        let changed: Vec<Id> = changes.iter().map(Change::id).collect();
        self.vaults
            .save(home, changes, &self.clock, &mut self.rng)?;
        self.renamed(changed);
        Ok(())
    }

    /// These objects were changed or have gone.
    pub(crate) fn renamed(&mut self, changed: impl IntoIterator<Item = Id>) {
        let mut changed: BTreeSet<Id> = changed.into_iter().collect();
        // What was taken into one of these goes by its name.
        let taken = self.vaults.objects().filter_map(|(id, object)| {
            let merged = matches!(object, Object::Merged { .. });
            (merged && changed.contains(&self.vaults.follow(id))).then_some(id)
        });
        let taken: Vec<Id> = taken.collect();
        changed.extend(taken);
        for id in changed {
            match self.name(id) {
                Some(name) => self.names.insert(id, name),
                None => self.names.remove(&id),
            };
        }
        self.list();
    }

    /// The current page keeps its own vault when undo brings another note back.
    fn deletion_home(&self, id: Id) -> Result<Option<Home>, Error> {
        if self.open_note() != Some(id) {
            return Ok(self.vaults.home(id));
        }
        let home = self
            .page_origin()
            .ok_or(Error::new(ErrorKind::NotFound))?
            .home;
        Ok(self.vaults.object_in(home, id).map(|_| home))
    }

    /// Deletes a note, whether stored or only begun.
    pub fn delete(&mut self, id: Id) -> Result<(), SaveError> {
        if self.keeps(id) {
            return Err(Error::new(ErrorKind::ReadOnly).into());
        }
        if let Some(home) = self.deletion_home(id)? {
            self.steps(home, vec![Change::Delete(id)])?;
        }
        if self.open_note() == Some(id) {
            self.page = None;
        }
        Ok(())
    }

    /// Whether a note cannot be deleted: tasks and logs say with the id of a person whose
    /// they are.
    pub fn keeps(&self, id: Id) -> bool {
        let note = self
            .deletion_home(id)
            .ok()
            .flatten()
            .and_then(|home| self.vaults.note_in(home, id));
        note.is_some_and(|note| matches!(note.kind, NoteKind::Person { .. }))
    }

    /// Takes in the team space that was made or opened just now.
    pub fn join(&mut self, team: Library<D, Team>) {
        self.vaults.team = Some(team);
        self.name_all();
        self.list();
    }

    /// Stores an object in a way that [`Desk::undo`] can take back.
    pub(crate) fn step(&mut self, home: Home, id: Id, object: Object) -> Result<(), SaveError> {
        self.steps(home, vec![Change::Put(id, object)])
    }

    /// The same for several objects at once.
    pub(crate) fn steps(&mut self, home: Home, changes: Vec<Change>) -> Result<(), SaveError> {
        let origin = self
            .vaults
            .origin(home)
            .ok_or(Error::new(ErrorKind::ReadOnly))?;
        let parts = changes.iter().map(|change| {
            let (id, after) = (change.id(), change.object().cloned());
            let before = self.vaults.object_in(home, id).cloned();
            Part { id, before, after }
        });
        let parts = parts.collect();
        self.change(home, changes)?;
        self.last = Some(Step { origin, parts });
        Ok(())
    }

    /// The last step cannot be taken back any more.
    pub(crate) fn forget_step(&mut self) {
        self.last = None;
    }

    /// Takes back the last deletion or action on a task, unless the note was changed
    /// since. The note it was, if anything was done.
    pub fn undo(&mut self) -> Result<Option<Id>, SaveError> {
        let Some(step) = self.last.take() else {
            return Ok(None);
        };
        let home = step.origin.home;
        let same = |part: &Part| self.vaults.object_in(home, part.id) == part.after.as_ref();
        if self.vaults.origin(home) != Some(step.origin) || !step.parts.iter().all(same) {
            return Ok(None);
        }
        let back = step.parts.iter().map(|part| match part.before.clone() {
            Some(object) => Change::Put(part.id, object),
            None => Change::Delete(part.id),
        });
        if let Err(error) = self.change(home, back.collect()) {
            self.last = Some(step);
            return Err(error);
        }
        let gone = |part: &&Part| part.before.is_none() && self.open_note() == Some(part.id);
        if self.home() == Some(home) && step.parts.iter().any(|part| gone(&part)) {
            self.page = None;
        }
        Ok(step.parts.first().map(|part| part.id))
    }

    /// The time in UTC milliseconds.
    pub(crate) fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    /// The local day of a time.
    pub(crate) fn day_of(&self, ms: u64) -> Option<Date> {
        date_of(local(ms, self.zone_ms).0)
    }

    /// A name for a line, which no other line has in all likelihood.
    pub(crate) fn line_name(&mut self) -> Result<Anchor, Error> {
        let mut bytes = [0; 10];
        self.rng.fill(&mut bytes)?;
        let digits = b"abcdefghijklmnopqrstuvwxyz234567";
        let name: String = bytes
            .iter()
            .filter_map(|b| digits.get(usize::from(b % 32)))
            .map(|&b| char::from(b))
            .collect();
        Anchor::parse(&name).ok_or(ErrorKind::Overflow.into())
    }

    /// Stores a file in the user's own vault.
    pub(crate) fn keep_file(&mut self, name: &str, mut bytes: &[u8]) -> Result<File, Error> {
        let mine = &mut self.vaults.mine;
        mine.keep_file(name, &mut bytes, &mut self.rng)
    }

    /// An id for a new note.
    pub(crate) fn note_id(&mut self) -> Result<Id, Error> {
        new_id(&mut self.rng)
    }

    /// When [`Desk::mark`] is next due; only once something was written.
    pub fn mark_due(&self) -> Option<Instant> {
        self.marked.map(|at| at + MARK)
    }

    /// Brings the store's mark up to date: every minute, and before locking.
    pub fn mark(&mut self, now: Instant) -> Result<(), Error> {
        self.marked = Some(now);
        let team = self.vaults.team.as_mut().map(Library::save_mark);
        self.vaults.mine.save_mark()?;
        team.unwrap_or(Ok(()))
    }
}

/// Days since 1970 and minutes of that day, both local.
fn local(ms: u64, zone_ms: i64) -> (i64, i64) {
    let ms = i64::try_from(ms)
        .unwrap_or(i64::MAX)
        .saturating_add(zone_ms);
    let day = 86_400_000;
    (ms.div_euclid(day), ms.rem_euclid(day) / 60_000)
}

/// A time with its year, wherever it is from.
pub(crate) fn full_time(ms: u64, zone_ms: i64) -> String {
    let (day, minute) = local(ms, zone_ms);
    let time = format!("{:02}:{:02}", minute / 60, minute % 60);
    match date_of(day) {
        Some(day) => format!("{}/{}/{} {time}", day.year(), day.month(), day.day()),
        None => time,
    }
}

fn date_of(day: i64) -> Option<Date> {
    Date::new(1970, 1, 1)?.add_days(i32::try_from(day).ok()?)
}

/// Lines as a reader sees them, from the start of a text and without empty ones.
fn lines(text: &str, names: &Names) -> impl Iterator<Item = String> {
    let mut end = text.len().min(HEAD);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let head = text.get(..end).unwrap_or_default().to_string();
    let shown = Document::parse(head).map(|document| {
        let shown = document.visible_text();
        named(&document, &shown, 0..shown.text.len(), names)
    });
    let lines: Vec<String> = shown
        .unwrap_or_default()
        .lines()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect();
    lines.into_iter()
}

/// A part of the shown text with links by the name of what they lead to.
fn named(document: &Document, all: &VisibleText, part: Range<usize>, names: &Names) -> String {
    let links = document.lines().iter().flat_map(|line| {
        let id = |kind: &InlineKind| match kind {
            InlineKind::Note { id, .. } | InlineKind::Tag(id) | InlineKind::Person(id) => Some(*id),
            _ => None,
        };
        let at = |inline: &Inline| line.start + inline.range.start as usize;
        let all = line.inlines.iter();
        all.filter_map(move |inline| Some((at(inline), id(&inline.kind)?)))
    });
    let links: BTreeMap<usize, Id> = links.collect();
    let (from, words) = (part.start, all.text.get(part).unwrap_or_default());
    let mut out = String::new();
    let mut done = 0;
    for (at, object) in words.match_indices('\u{fffc}') {
        let source = all.source_range(from + at..from + at + object.len());
        if let Some(id) = source.and_then(|source| links.get(&source.start)) {
            out.push_str(words.get(done..at).unwrap_or_default());
            out.push_str(names.get(id).map_or("", String::as_str));
            done = at + object.len();
        }
    }
    out.push_str(words.get(done..).unwrap_or_default());
    out
}

/// The words around a place in the shown text, given in UTF-16 units.
fn around(text: &str, at: usize, names: &Names) -> Option<String> {
    let document = Document::parse(text.to_string()).ok()?;
    let all = document.visible_text();
    let shown = &all.text;
    let at = byte_ranges(shown, std::slice::from_ref(&(at..at + 1)))
        .first()?
        .start;
    let start = shown.get(..at)?.rfind('\n').map_or(0, |n| n + 1);
    let end = shown.get(at..)?.find('\n').map_or(shown.len(), |n| at + n);
    let mut from = start.max(at.saturating_sub(AROUND));
    while !shown.is_char_boundary(from) {
        from += 1;
    }
    let cut = if from > start { "…" } else { "" };
    // The list itself shortens what is too long at the end.
    let rest = named(&document, &all, from..end, names);
    let rest: String = rest.chars().take(200).collect();
    Some(format!("{cut}{}", rest.trim()))
}

/// The title of a note, or what stands for it.
pub fn title_of(note: &Note) -> String {
    let title = note.title.trim();
    if title.is_empty() {
        lines(&note.text, &Names::new())
            .next()
            .unwrap_or_else(|| UNNAMED.to_string())
    } else {
        title.to_string()
    }
}

fn name_of(object: &Object) -> Option<String> {
    match object {
        Object::Note(note) => Some(match &note.kind {
            NoteKind::Person { name, .. } => name.clone(),
            _ => title_of(note),
        }),
        Object::Tag { name } => Some(name.clone()),
        _ => None,
    }
}

/// What went wrong and what to do, for the user. Whoever explains an error of the store
/// notes it in the log as well.
#[track_caller]
pub fn explain(error: &SaveError) -> &'static str {
    match error {
        SaveError::TooLong => "標題或內容太長，這則筆記還沒存檔。請縮短標題或拆成兩則。",
        SaveError::Syntax(_) => "內容超過一則筆記的上限，還沒存檔。請拆成兩則。",
        SaveError::Taken => {
            "這則筆記已被併入別的筆記，剛打的字沒有存檔。請先複製下來，再貼到併入後的筆記。"
        }
        SaveError::TwoVersions => {
            "這則有兩個版本還沒選，這樣改會超過上限，還沒存檔。請先選好版本再改。"
        }
        SaveError::Store(error) => explain_store(error.kind),
    }
}

/// The same for the store.
#[track_caller]
pub fn explain_store(kind: ErrorKind) -> &'static str {
    note("Store", kind);
    store_words(kind)
}

/// Why the notes did not open after something was changed. The words of [`explain_store`]
/// cannot all be used, as some say that nothing was.
#[track_caller]
pub fn explain_unopened(kind: ErrorKind) -> &'static str {
    note("Store", kind);
    match kind {
        ErrorKind::Exists => "筆記庫的資料夾裡有不該有的檔案。",
        ErrorKind::NotFound => "找不到筆記庫的檔案，可能沒有建立完成，或檔案被移走。",
        ErrorKind::WrongSecretOrDamaged
        | ErrorKind::BadRecoveryKey
        | ErrorKind::PasswordTooShort
        | ErrorKind::Locked
        | ErrorKind::ReadOnly
        | ErrorKind::NewerVersion
        | ErrorKind::LinkedData
        | ErrorKind::OutOfMemory
        | ErrorKind::Unusable
        | ErrorKind::Damaged
        | ErrorKind::Io => store_words(kind),
        _ => "發生問題。",
    }
}

/// What to say when the master password was changed and the notes then did not open.
#[track_caller]
pub fn changed_but_shut(kind: ErrorKind) -> String {
    let why = explain_unopened(kind);
    format!("主密碼已更改，但筆記沒有打開：{why}")
}

/// What to say when changing the master password failed part way.
#[track_caller]
pub fn maybe_changed(kind: ErrorKind) -> String {
    let why = explain_unopened(kind);
    // An unsupported header stops the change before the first copy is written.
    if kind == ErrorKind::NewerVersion {
        return format!("主密碼未更改。{why}");
    }
    format!("主密碼可能沒有改成：{why}請用新的試試，不行再用原來的，然後重新更改。")
}

/// What to say when a backup was restored and the notes then did not open.
#[track_caller]
pub fn restored_but_shut(kind: ErrorKind) -> String {
    let damaged = matches!(kind, ErrorKind::Damaged | ErrorKind::Unusable);
    let why = if damaged {
        // Without the advice of [`explain_store`], which the one below takes the place of.
        note("Store", kind);
        "筆記庫損壞，無法開啟。檔案都保留著。"
    } else {
        explain_unopened(kind)
    };
    let earlier = damaged || matches!(kind, ErrorKind::NotFound | ErrorKind::Exists);
    let advice = if earlier {
        "請改用更早的備份。"
    } else {
        ""
    };
    format!("筆記沒有打開：{why}{advice}")
}

fn store_words(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::WrongSecretOrDamaged => "密碼不對，或筆記庫的開頭已損壞。",
        ErrorKind::BadRecoveryKey => "復原金鑰不完整或打錯字。",
        ErrorKind::PasswordTooShort => "主密碼至少要 12 個字。",
        ErrorKind::Locked => "筆記庫已在另一個視窗開啟。",
        ErrorKind::ReadOnly => "筆記庫目前只能看，不能修改。",
        ErrorKind::NewerVersion => "筆記庫標示較新版本，標頭也可能損壞。請先更新程式。",
        ErrorKind::LinkedData => {
            "筆記資料夾是連結或重新分析點。請關閉程式，保留原始資料。若原庫的 data 或 vault 是連結，只將連結本身改名，再把完整的實體資料夾複製到原位。另開的庫請確認所選資料夾和其中的 vault 都是實體資料夾。"
        }
        ErrorKind::OutOfMemory => "記憶體不足，請先關閉其他程式。",
        ErrorKind::Unusable | ErrorKind::Damaged => "筆記庫損壞，無法開啟。檔案都保留著。",
        ErrorKind::Exists => "這裡已經有筆記庫的檔案，沒有更動。",
        ErrorKind::NotFound => {
            "找不到筆記庫的檔案，可能沒有建立完成，或檔案被移走。留下的檔案都沒有更動。"
        }
        ErrorKind::Io => "讀寫磁碟失敗，請確認磁碟空間與權限。",
        _ => "發生問題，沒有更動任何筆記。",
    }
}

/// Notes in the log, under this stage, an error that is more than the user's own doing.
#[track_caller]
pub(crate) fn note(stage: &'static str, kind: ErrorKind) {
    if let Some(name) = unexpected(kind) {
        fast_log::error(stage, name);
    }
}

/// The name of an error that is more than a mistyped password or a second window. Whatever
/// says [`ErrorKind::Io`] has noted it already, with the number of the system.
fn unexpected(kind: ErrorKind) -> Option<&'static str> {
    Some(match kind {
        ErrorKind::WrongSecretOrDamaged
        | ErrorKind::BadRecoveryKey
        | ErrorKind::PasswordTooShort
        | ErrorKind::Locked
        | ErrorKind::Cancelled
        | ErrorKind::Io => return None,
        ErrorKind::Exists => "Exists",
        ErrorKind::NotFound => "NotFound",
        ErrorKind::Random => "Random",
        ErrorKind::ParamsOutOfRange => "ParamsOutOfRange",
        ErrorKind::OutOfMemory => "OutOfMemory",
        ErrorKind::NewerVersion => "NewerVersion",
        ErrorKind::LinkedData => "LinkedData",
        ErrorKind::Damaged => "Damaged",
        ErrorKind::TooLarge => "TooLarge",
        ErrorKind::TimedOut => "TimedOut",
        ErrorKind::Unusable => "Unusable",
        ErrorKind::ReadOnly => "ReadOnly",
        ErrorKind::Unconfirmed => "Unconfirmed",
        ErrorKind::Overflow => "Overflow",
        _ => "Other",
    })
}

/// What was found out about one vault, in words.
/// `renewed` says that older copies of the header in the vault folder were replaced.
fn trouble(
    findings: &Findings,
    copies: &Copies,
    renewed: bool,
) -> impl Iterator<Item = &'static str> {
    // Those are neither damaged nor left by a change of the password that was cut short.
    let put_back = copies.folder_behind || renewed;
    let newer = findings.read_only.contains(&Reason::NewerHeader);
    let parts = [
        (newer, "筆記庫標示較新版本，標頭也可能損壞，請先更新程式"),
        (
            !newer && !findings.read_only.is_empty(),
            "筆記庫的檔案不完整或被動過，請從備份還原",
        ),
        (
            findings.mark == MarkCheck::Missing,
            "這台電腦沒有筆記庫上次的紀錄，無法確認它是不是最新的",
        ),
        (
            findings.mark == MarkCheck::Unusable,
            "筆記庫上次的紀錄無法使用，目前無法確認筆記庫是不是最新的",
        ),
        (
            findings.history_incomplete,
            "部分較早的版本遺失，目前的筆記不受影響",
        ),
        (
            copies.damaged || (copies.only_outside && !put_back),
            "筆記庫開頭的檔案有損壞，已改用備用的那一份，請儘快備份",
        ),
        (
            (copies.behind && !put_back) || copies.old_password,
            "上次更改主密碼沒有完成，更改前的主密碼還打得開，請鎖定後重新更改一次",
        ),
        (
            copies.folder_behind,
            "筆記庫裡的密碼資料比這台電腦記得的舊，可能被換回以前的狀態。還沒換成較新的，原來的舊密碼目前仍打得開",
        ),
        (
            renewed,
            "筆記庫裡的密碼資料比這台電腦記得的舊，可能被換回以前的狀態。已換成較新的，原來的舊密碼不能再用",
        ),
        (findings.torn, "最後一次修改沒有寫完，殘留的部分已另外保存"),
    ];
    parts.into_iter().filter(|part| part.0).map(|part| part.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_and_an_unusable_mark_have_different_warnings() {
        let words = |mark| {
            let findings = Findings {
                read_only: Vec::new(),
                torn: false,
                history_incomplete: false,
                mark,
            };
            trouble(&findings, &Copies::default(), false).collect::<Vec<_>>()
        };
        let missing = words(MarkCheck::Missing);
        let unusable = words(MarkCheck::Unusable);
        assert_eq!((missing.len(), unusable.len()), (1, 1));
        assert!(missing[0].contains("沒有筆記庫上次的紀錄"));
        assert!(unusable[0].contains("紀錄無法使用"));
        assert!(missing[0].contains("無法確認") && unusable[0].contains("無法確認"));
        for mark in [MarkCheck::Same, MarkCheck::Older, MarkCheck::Replaced] {
            assert!(words(mark).is_empty());
        }
    }

    #[test]
    fn a_changed_password_is_not_told_with_nothing_changed() {
        for kind in [
            ErrorKind::WrongSecretOrDamaged,
            ErrorKind::BadRecoveryKey,
            ErrorKind::PasswordTooShort,
            ErrorKind::Locked,
            ErrorKind::ReadOnly,
            ErrorKind::NewerVersion,
            ErrorKind::OutOfMemory,
            ErrorKind::Unusable,
            ErrorKind::Damaged,
            ErrorKind::Exists,
            ErrorKind::NotFound,
            ErrorKind::Io,
            ErrorKind::Random,
            ErrorKind::Cancelled,
            ErrorKind::TooLarge,
        ] {
            let words = changed_but_shut(kind);
            assert!(
                words.starts_with("主密碼已更改，但筆記沒有打開："),
                "{words}"
            );
            assert!(!words.contains("沒有更動"), "{kind:?}: {words}");
        }
    }

    #[test]
    fn a_newer_header_stops_a_password_change_before_writing() {
        let words = maybe_changed(ErrorKind::NewerVersion);
        assert!(
            words.contains("主密碼未更改") && words.contains("更新程式"),
            "{words}"
        );
        assert!(
            !words.contains("試試") && !words.contains("可能沒有改成"),
            "{words}"
        );
    }

    #[test]
    fn a_password_that_may_not_be_changed_is_not_told_with_nothing_changed() {
        for kind in [
            ErrorKind::WrongSecretOrDamaged,
            ErrorKind::BadRecoveryKey,
            ErrorKind::PasswordTooShort,
            ErrorKind::Locked,
            ErrorKind::ReadOnly,
            ErrorKind::OutOfMemory,
            ErrorKind::Unusable,
            ErrorKind::Damaged,
            ErrorKind::Exists,
            ErrorKind::NotFound,
            ErrorKind::Io,
            ErrorKind::Random,
            ErrorKind::Cancelled,
            ErrorKind::TooLarge,
        ] {
            let words = maybe_changed(kind);
            assert!(words.starts_with("主密碼可能沒有改成："), "{words}");
            assert!(!words.contains("沒有更動"), "{kind:?}: {words}");
        }
    }

    #[test]
    fn a_restore_is_not_told_with_nothing_changed() {
        for kind in [
            ErrorKind::WrongSecretOrDamaged,
            ErrorKind::BadRecoveryKey,
            ErrorKind::PasswordTooShort,
            ErrorKind::Locked,
            ErrorKind::ReadOnly,
            ErrorKind::NewerVersion,
            ErrorKind::OutOfMemory,
            ErrorKind::Unusable,
            ErrorKind::Damaged,
            ErrorKind::Exists,
            ErrorKind::NotFound,
            ErrorKind::Io,
            ErrorKind::Random,
            ErrorKind::Cancelled,
            ErrorKind::TooLarge,
        ] {
            let words = restored_but_shut(kind);
            assert!(words.starts_with("筆記沒有打開："), "{words}");
            assert!(!words.contains("沒有更動"), "{kind:?}: {words}");
            let earlier = matches!(
                kind,
                ErrorKind::Damaged | ErrorKind::Unusable | ErrorKind::NotFound | ErrorKind::Exists
            );
            assert_eq!(words.ends_with("請改用更早的備份。"), earlier, "{words}");
            assert!(!words.contains("請從備份還原"), "{words}");
        }
    }

    #[test]
    fn what_the_user_did_or_was_noted_before_is_not_noted() {
        for kind in [
            ErrorKind::WrongSecretOrDamaged,
            ErrorKind::BadRecoveryKey,
            ErrorKind::PasswordTooShort,
            ErrorKind::Locked,
            ErrorKind::Cancelled,
            // Noted where it happened.
            ErrorKind::Io,
        ] {
            assert_eq!(unexpected(kind), None, "{kind:?}");
        }
        assert_eq!(unexpected(ErrorKind::Damaged), Some("Damaged"));
    }
}
