//! What the open note belongs together with: its tags, the notes it links to and those
//! that link to it, other notes to link to, and a note to be taken into it.

use fastnotes_core::id::Id;
use fastnotes_core::search::Query;
use fastnotes_core::syntax::Document;
use fastnotes_note::library::{Change, SaveError};
use fastnotes_note::{Note, Object};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::{NoteKind, NoteWork};

use crate::desk::{explain, title_of, Desk};
use crate::vaults::Home;

/// Most rows of one sort.
const MOST: usize = 50;

/// Something the open note belongs together with, or could.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Related {
    /// A tag it has.
    Tag(Id),
    /// A tag there is, for it to have.
    OtherTag(Id),
    /// A tag to be made.
    NewTag(String),
    /// A note that links to it.
    From(Id),
    /// A note it links to.
    To(Id),
    /// A note that could be linked to or taken in.
    Other(Id),
    /// A file it has.
    File(Id),
    /// Files to be taken in.
    AddFile,
    /// Whether it is left out of exports of many notes.
    Sensitive(bool),
}

/// Why a note was not taken into another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeError {
    /// It is of a kind that others are listed under, or the open one itself.
    Kind,
    /// One of them is the user's own and one the team's.
    Apart,
    /// The end of the open note would change what the other one means.
    Open,
    /// Both have a line of the same name.
    SameLines,
    /// It has logs of the team, whose writers are only known where they were written.
    Logs,
    /// The store.
    Save(SaveError),
}

impl From<SaveError> for MergeError {
    fn from(error: SaveError) -> Self {
        MergeError::Save(error)
    }
}

/// The name of a tag in what was typed or looked for.
pub fn tag_in(word: &str) -> Option<&str> {
    let name = word.strip_prefix(['#', '＃'])?.trim();
    (!name.is_empty() && !name.contains(['#', '＃'])).then_some(name)
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// The open note, if it is stored.
    fn here(&self) -> Option<(Id, Home, &Note)> {
        let id = self.open_note()?;
        Some((id, self.home()?, self.vaults().note(id)?))
    }

    /// What the open note belongs together with now.
    pub fn related(&self) -> Vec<Related> {
        let add = self.takes_files().then_some(Related::AddFile);
        let Some((id, home, note)) = self.here() else {
            return add.into_iter().collect();
        };
        let named = |id: &&Id| self.names().contains_key(*id);
        let tags = note.tags.iter().filter(named).map(|id| Related::Tag(*id));
        let from = self.vaults().linked_from(id);
        let from = from.into_iter().take(MOST).map(Related::From);
        let to = self.vaults().links_of(home, id);
        let to = to.into_iter().map(|to| self.vaults().follow(to));
        let to = to.filter(|to| self.vaults().note(*to).is_some());
        let to = to.take(MOST).map(Related::To);
        let files = note.files.iter().map(|file| Related::File(file.id));
        // The team has no sensitive notes; one that carries the mark can lose it.
        let marked = (home == Home::Mine || note.sensitive).then_some(note.sensitive);
        let last = add.into_iter().chain(marked.map(Related::Sensitive));
        let notes = from.chain(to);
        tags.chain(files).chain(notes).chain(last).collect()
    }

    /// What was typed could mean: a tag after `#`, otherwise notes with these words. The
    /// team does not get links to the user's own notes.
    pub fn suggest(&self, line: &str) -> Vec<Related> {
        let Some((id, home)) = self.open_note().zip(self.home()) else {
            return Vec::new();
        };
        let line = line.trim();
        if line.starts_with(['#', '＃']) {
            return tag_in(line).map_or_else(Vec::new, |name| self.tags_like(home, name));
        }
        let query = Query {
            text: line.into(),
            ..Query::default()
        };
        // All of them, so that what is left out does not crowd out the rest.
        let found = self.vaults().search(&query, usize::MAX).hits.into_iter();
        let ids = found.map(|hit| hit.id).filter(|other| *other != id);
        let ids = ids.filter(|id| home == Home::Mine || self.vaults().home(*id) == Some(home));
        ids.take(MOST).map(Related::Other).collect()
    }

    fn tags_like(&self, home: Home, name: &str) -> Vec<Related> {
        let has = |id: &Id| {
            self.here()
                .is_some_and(|(_, _, note)| note.tags.contains(id))
        };
        let exact = self.vaults().tag(home, name);
        let folded = |text: &str| text.trim().to_lowercase();
        let wanted = folded(name);
        let all = self.vaults().objects().filter_map(|(id, object)| {
            let Object::Tag { name } = object else {
                return None;
            };
            let like = folded(name).contains(&wanted) || Some(id) == exact;
            (like && self.vaults().home(id) == Some(home)).then_some((name.clone(), id))
        });
        let mut all: Vec<(String, Id)> = all.collect();
        all.sort_by_key(|(name, id)| (Some(*id) != exact, name.clone()));
        let row = |id| match has(&id) {
            true => Related::Tag(id),
            false => Related::OtherTag(id),
        };
        let known = all.into_iter().take(MOST).map(|(_, id)| row(id));
        let new = exact.is_none().then(|| Related::NewTag(name.into()));
        new.into_iter().chain(known).collect()
    }

    /// How a row reads: what it is, and what Enter does with it.
    pub fn tell(&self, row: &Related) -> (String, &'static str) {
        let name = |id: &Id| self.names().get(id).cloned().unwrap_or_default();
        match row {
            Related::Tag(id) => (format!("#{}", name(id)), "已有這個標籤，Enter 拿掉"),
            Related::OtherTag(id) => (format!("#{}", name(id)), "Enter 加上這個標籤"),
            Related::NewTag(name) => (format!("#{name}"), "Enter 建立並加上這個標籤"),
            Related::From(id) => (name(id), "連到這則筆記，Enter 開啟"),
            Related::To(id) => (name(id), "這則筆記連過去，Enter 開啟"),
            Related::Other(id) => (name(id), "Enter 在游標處插入連結"),
            Related::File(id) => self.tell_file(*id),
            Related::AddFile => ("加入檔案".into(), "加密存進筆記庫，也可以把檔案拖到內文"),
            Related::Sensitive(true) if self.home() == Some(Home::Team) => (
                "已標為敏感".into(),
                "匯出時會略過；今天與總表照常列入，Enter 取消",
            ),
            Related::Sensitive(true) => (
                "已標為敏感".into(),
                "不列入今天、總表，也不一起匯出，Enter 取消",
            ),
            Related::Sensitive(false) => ("標為敏感".into(), "之後不列入今天、總表，也不一起匯出"),
        }
    }

    /// The same when picking a note to take in.
    pub fn tell_merge(&self, id: Id) -> (String, &'static str) {
        let name = self.names().get(&id).cloned().unwrap_or_default();
        (name, "Enter 把這則併入目前的筆記")
    }

    /// Gives the open note a tag, takes a tag or a file away, or turns whether it is
    /// sensitive. Save
    /// it first.
    pub fn relate(&mut self, row: &Related) -> Result<(), SaveError> {
        let open = self.open_note().zip(self.home());
        let Some((id, home)) = open.filter(|_| !self.unsaved()) else {
            return Err(Error::new(ErrorKind::Cancelled).into());
        };
        let stored = self.vaults().note(id).cloned();
        if stored.is_none() && self.vaults().object(id).is_some() {
            return Err(SaveError::Taken);
        }
        let mut note = stored.unwrap_or_else(|| Note::new(self.now_ms()));
        match row {
            Related::Tag(tag) => note.tags.retain(|have| have != tag),
            Related::OtherTag(tag) if !note.tags.contains(tag) => note.tags.push(*tag),
            Related::NewTag(name) => {
                let tag = match self.vaults().tag(home, name) {
                    Some(tag) => tag,
                    None => {
                        let tag = self.note_id()?;
                        self.store(home, tag, Object::Tag { name: name.clone() })?;
                        tag
                    }
                };
                if !note.tags.contains(&tag) {
                    note.tags.push(tag);
                }
            }
            Related::Sensitive(now) => note.sensitive = !now,
            Related::File(file) => note.files.retain(|have| have.id != *file),
            _ => return Ok(()),
        }
        self.step(home, id, Object::Note(Box::new(note)))
    }

    /// Takes another note into the open one, below its text and with its title as a
    /// heading. Links to it lead to the open note from then on. Save that first.
    pub fn merge(&mut self, other: Id) -> Result<(), MergeError> {
        let cancelled = || SaveError::from(Error::new(ErrorKind::Cancelled));
        let Some((id, home, note)) = self.here().filter(|_| !self.unsaved()) else {
            return Err(cancelled().into());
        };
        let taken = self.vaults().note(other).ok_or_else(cancelled)?;
        let loose = matches!(taken.kind, NoteKind::Plain | NoteKind::Meeting { .. });
        if other == id || !loose {
            return Err(MergeError::Kind);
        }
        if self.vaults().home(other) != Some(home) {
            return Err(MergeError::Apart);
        }
        if home == Home::Team {
            let document = Document::parse(taken.text.clone()).map_err(SaveError::Syntax)?;
            let read = NoteWork::read(other, taken.kind.clone(), "", &document);
            if !read.loose_logs.is_empty() || read.tasks.iter().any(|t| !t.logs.is_empty()) {
                return Err(MergeError::Logs);
            }
        }
        let mut note = note.clone();
        note.text = joined(note.clone(), taken)?;
        for tag in &taken.tags {
            if !note.tags.contains(tag) {
                note.tags.push(*tag);
            }
        }
        let had = |id: &Id| note.files.iter().any(|file| file.id == *id);
        let files = taken.files.iter().filter(|file| !had(&file.id)).cloned();
        let files: Vec<_> = files.collect();
        note.files.extend(files);
        let title = taken.title.trim();
        let names = std::iter::once(title).chain(taken.aliases.iter().map(String::as_str));
        for name in names {
            if !name.is_empty() && name != note.title && !note.aliases.iter().any(|a| a == name) {
                note.aliases.push(name.into());
            }
        }
        note.sensitive |= taken.sensitive;
        let changes = vec![
            Change::Put(id, Object::Note(Box::new(note))),
            Change::Put(other, Object::Merged { into: id }),
        ];
        Ok(self.steps(home, changes)?)
    }
}

/// The text of both notes, if each still means what it did.
fn joined(note: Note, taken: &Note) -> Result<String, MergeError> {
    let parse = |text: String| Document::parse(text).map_err(SaveError::Syntax);
    let gap = match note.text.is_empty() || note.text.ends_with('\n') {
        true => "",
        false => "\n",
    };
    let heading = fastnotes_core::syntax::escape("## ", &title_of(taken));
    let above = format!("{}{gap}\n## {heading}\n", note.text);
    let all = parse(format!("{above}{}", taken.text))?;
    let [first, second] = [parse(note.text.clone())?, parse(taken.text.clone())?];
    // As the text above ends with a line of its own, the lines below begin here.
    let from = above.matches('\n').count();
    let below = all.lines().iter().skip(from).map(|line| &line.kind);
    if !below.eq(second.lines().iter().map(|line| &line.kind)) {
        return Err(MergeError::Open);
    }
    let names = |document: &Document| {
        let names = document.lines().iter().filter_map(|l| l.fields().anchor);
        names.collect::<std::collections::HashSet<_>>()
    };
    if !names(&first).is_disjoint(&names(&second)) {
        return Err(MergeError::SameLines);
    }
    // Tasks count as before.
    let tasks = |document: &Document| {
        NoteWork::read(Id([0; 16]), NoteKind::Plain, "", document)
            .tasks
            .len()
    };
    if tasks(&all) != tasks(&first) + tasks(&second) {
        return Err(MergeError::Open);
    }
    Ok(all.text().to_string())
}

/// What went wrong and what to do, for the user.
pub fn explain_merge(error: &MergeError) -> &'static str {
    match error {
        MergeError::Kind => "只能併入一般筆記與會議筆記",
        MergeError::Apart => "個人筆記與團隊筆記不能合併",
        MergeError::Open => "目前這則結尾的程式碼區塊沒有結束，請先補上 ```",
        MergeError::SameLines => "兩則有相同代號的行，可能是複製來的，不能自動合併",
        MergeError::Logs => "裡面有工作進度，合併後會無法確認是誰寫的，所以不能併入",
        MergeError::Save(error) => explain(error),
    }
}
