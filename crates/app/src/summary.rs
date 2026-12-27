//! What is taken out of the vaults as a whole: all the tasks of the user or of the team
//! in one table, to be worked on in Excel, and all the listed notes.

use std::collections::HashSet;

use fastnotes_core::id::Id;
use fastnotes_core::syntax::Due;
use fastnotes_note::File;
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_work::query::TaskView;
use fastnotes_work::Waiting;

use crate::day::day_words;
use crate::desk::{note, title_of, Desk};
use crate::export::{write_archive, ArchiveFormat, Attached, Cell, Kept, Table};
use crate::files::LARGEST;
use crate::vaults::Home;

/// Many notes in one file.
pub struct Archive {
    /// The file.
    pub content: Vec<u8>,
    /// How many notes were left out as they are sensitive.
    pub sensitive: usize,
    /// How many files of the notes there was no room for, or could not be read.
    pub lost: usize,
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// All notes that match what is looked for, also those that the list has no room
    /// for, as one file. `None` if they are too much for one.
    pub fn archive(&mut self, format: ArchiveFormat) -> Option<Archive> {
        let today = self.today()?;
        let found = self.matching();
        let (files, lost) = match format {
            ArchiveFormat::Markdown => self.files_of(&found),
            ArchiveFormat::Json => (Attached::new(), 0),
        };
        let kept = found.iter().filter_map(|&id| {
            let vaults = self.vaults();
            let note = vaults.note(id).filter(|note| !note.sensitive)?;
            Some(Kept {
                id,
                home: vaults.home(id)?,
                note,
                title: title_of(note),
                kind: self.words(&note.kind, today),
                changed_ms: vaults.changed_ms(id)?,
            })
        });
        let kept: Vec<Kept> = kept.collect();
        Some(Archive {
            content: write_archive(&kept, self.names(), &files, format)?,
            sensitive: found.len() - kept.len(),
            lost,
        })
    }

    /// What is in the files of these notes, as far as there is room and they can be read,
    /// and how many are missing.
    fn files_of(&mut self, notes: &[Id]) -> (Attached, usize) {
        let vaults = self.vaults();
        let notes = notes.iter();
        let notes = notes.filter_map(|id| vaults.home(*id).zip(vaults.note(*id)));
        let notes = notes.filter(|(_, note)| !note.sensitive);
        let files = notes.flat_map(|(home, note)| note.files.iter().map(move |f| (home, f)));
        let files: Vec<(Home, File)> = files.map(|(home, file)| (home, file.clone())).collect();
        let mut room = LARGEST as u64;
        let mut read = Attached::new();
        let mut lost = HashSet::new();
        for (home, file) in files {
            if read.contains_key(&file.id) {
                continue;
            }
            let bytes = room.checked_sub(file.len).and_then(|left| {
                let bytes = self.vaults_mut().read_file(home, &file);
                let bytes = bytes.inspect_err(|error| note("Export", error.kind)).ok()?;
                room = left;
                Some(bytes)
            });
            match bytes {
                Some(bytes) => drop(read.insert(file.id, bytes)),
                None => drop(lost.insert(file.id)),
            }
        }
        (read, lost.len())
    }

    /// The table of the tasks in one vault, the open ones first and the earliest
    /// deadline first.
    pub fn task_table(&self, home: Home) -> Option<Table> {
        let today = self.today()?;
        let vaults = self.vaults();
        let mut tasks: Vec<TaskView> = match home {
            Home::Mine => vaults.mine.work().tasks(today).collect(),
            Home::Team => vaults.team.as_ref()?.work().tasks(today).collect(),
        };
        tasks.sort_by_key(|task| {
            let due = task.due.and_then(fastnotes_work::last_day);
            let source = task.source;
            (task.done, due.is_none(), due, source.note, source.line)
        });
        let title = |id| vaults.note(id).map(title_of);
        let words = |words: Option<String>| words.map_or(Cell::Empty, Cell::Text);
        let due = |due: Option<Due>| match due {
            Some(Due::Day(day)) => Cell::Day(day),
            Some(other) => Cell::Text(day_words(other, today)),
            None => Cell::Empty,
        };
        let rows = tasks.into_iter().map(|task| {
            let state = match &task.waiting {
                _ if task.done => "完成".into(),
                Waiting::On { to, .. } => format!("等 {to} 回覆"),
                Waiting::Manager { .. } => "需要主管".into(),
                Waiting::No if task.overdue => "逾期".into(),
                Waiting::No => "進行中".into(),
            };
            let who = task.assignee.and_then(|id| self.names().get(&id).cloned());
            vec![
                Cell::Text(task.text),
                words(who),
                due(task.due),
                due(task.original_due.filter(|old| Some(*old) != task.due)),
                Cell::Text(state),
                task.progress
                    .map_or(Cell::Empty, |progress| Cell::Percent(progress.get())),
                words(task.project.and_then(title)),
                task.done_on.map_or(Cell::Empty, Cell::Day),
                words(title(task.source.note)),
            ]
        });
        Some(Table {
            columns: vec![
                ("項目", 44),
                ("負責人", 12),
                ("期限", 13),
                ("原定期限", 13),
                ("狀態", 16),
                ("進度", 8),
                ("專案", 24),
                ("完成日", 13),
                ("寫在哪則筆記", 32),
            ],
            rows: rows.collect(),
        })
    }
}
