//! What is taken out of the vaults as a whole: all the tasks of the user or of the team
//! in one table, to be worked on in Excel, and all the listed notes.

use std::collections::HashSet;

use fastnotes_core::id::Id;
use fastnotes_core::syntax::Due;
use fastnotes_note::File;
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_work::input::kind_words;
use fastnotes_work::query::TaskView;
use fastnotes_work::{Block, Mark, Target, Waiting};
use zeroize::Zeroizing;

use crate::day::day_words;
use crate::desk::{note, title_of, Desk};
use crate::export::{write_archive, ArchiveFormat, Attached, Cell, Kept, Table};
use crate::files::LARGEST;
use crate::paragraph::Names;
use crate::vaults::Home;

/// Stands for the title of a sensitive note in a file that is not encrypted.
const HIDDEN: &str = "（敏感筆記）";

/// Many notes in one file.
pub struct Archive {
    /// The file.
    pub content: Vec<u8>,
    /// How many notes were left out as they are sensitive.
    pub sensitive: usize,
    /// How many files of the notes there was no room for, or could not be read.
    pub lost: usize,
}

/// Reads files up to `room` bytes together. Gives them, and how many are missing.
fn gather(
    files: Vec<(Home, File)>,
    mut room: u64,
    mut get: impl FnMut(Home, &File) -> Option<Zeroizing<Vec<u8>>>,
) -> (Attached, usize) {
    let mut read = Attached::new();
    let mut lost = HashSet::new();
    for (home, file) in files {
        if read.contains_key(&file.id) {
            continue;
        }
        // What it says of its length spares reading what cannot fit. What counts is
        // the length of what came.
        let bytes = (file.len <= room).then(|| get(home, &file)).flatten();
        let fits = bytes.and_then(|bytes| {
            room = room.checked_sub(bytes.len() as u64)?;
            Some(bytes)
        });
        match fits {
            Some(bytes) => {
                lost.remove(&file.id);
                read.insert(file.id, bytes);
            }
            None => drop(lost.insert(file.id)),
        }
    }
    (read, lost.len())
}

/// The block with [`HIDDEN`] in place of the marks of what is `hidden`.
fn masked(block: &Block, hidden: impl Fn(Id) -> bool) -> Block {
    let mut text = String::new();
    let mut marks = Vec::new();
    let mut done = 0;
    for mark in &block.marks {
        text.push_str(block.text.get(done..mark.at).unwrap_or_default());
        done = mark.at + '\u{fffc}'.len_utf8();
        let (Target::Person(id) | Target::Note(id) | Target::Tag(id)) = mark.target;
        if hidden(id) {
            text.push_str(HIDDEN);
        } else {
            marks.push(Mark {
                at: text.len(),
                target: mark.target,
            });
            text.push('\u{fffc}');
        }
    }
    text.push_str(block.text.get(done..).unwrap_or_default());
    Block {
        line: block.line,
        anchor: block.anchor,
        text,
        marks,
    }
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// Whether this is, or leads to, a sensitive note.
    fn hidden(&self, id: Id) -> bool {
        let vaults = self.vaults();
        let note = vaults.note(vaults.follow(id));
        note.is_some_and(|note| note.sensitive)
    }

    /// The names that marks stand for, as they may go into a file that is not encrypted.
    pub fn names_for_files(&self) -> Names {
        let names = self
            .names()
            .iter()
            .map(|(id, name)| match self.hidden(*id) {
                true => (*id, HIDDEN.to_string()),
                false => (*id, name.clone()),
            });
        names.collect()
    }

    /// The title of another note, for such a file.
    fn title_for_files(&self, id: Id) -> Option<String> {
        match self.hidden(id) {
            true => Some(HIDDEN.into()),
            false => self.vaults().note(id).map(title_of),
        }
    }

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
                kind: kind_words(&note.kind, today, |id| self.title_for_files(id)),
                changed_ms: vaults.changed_ms(id)?,
            })
        });
        let kept: Vec<Kept> = kept.collect();
        Some(Archive {
            content: write_archive(&kept, &self.names_for_files(), &files, format)?,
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
        gather(files, LARGEST as u64, |home, file| {
            let bytes = self.vaults_mut().read_file(home, file);
            bytes.inspect_err(|error| note("Export", error.kind)).ok()
        })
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
        let title = |id| self.title_for_files(id);
        // The line of a task with the names that may be written.
        let line = |task: &TaskView| {
            if home != Home::Mine {
                return None;
            }
            let work = vaults.mine.work();
            let note = work.note(task.source.note)?;
            let mut tasks = note.tasks.iter();
            let found = tasks.find(|found| found.at.line == task.source.line)?;
            Some(work.named(&masked(&found.at, |id| self.hidden(id))))
        };
        let words = |words: Option<String>| words.map_or(Cell::Empty, Cell::Text);
        let due = |due: Option<Due>| match due {
            Some(Due::Day(day)) => Cell::Day(day),
            Some(other) => Cell::Text(day_words(other, today)),
            None => Cell::Empty,
        };
        let rows = tasks.into_iter().map(|task| {
            let text = line(&task);
            let state = state_words(&task);
            let who = task.assignee.and_then(|id| self.names().get(&id).cloned());
            vec![
                Cell::Text(text.unwrap_or(task.text)),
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

/// What the column of the state says of a task.
fn state_words(task: &TaskView) -> String {
    match &task.waiting {
        _ if task.done => "完成".into(),
        Waiting::On { to, .. } => format!("等 {to} 回覆"),
        Waiting::Manager { .. } if task.manager_replied => "主管已回覆".into(),
        Waiting::Manager { .. } => "需要主管".into(),
        Waiting::No if task.overdue => "逾期".into(),
        Waiting::No => "進行中".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastnotes_work::Source;

    #[test]
    fn an_answered_call_for_help_is_not_still_waiting() {
        let mut task = TaskView {
            source: Source {
                note: Id([1; 16]),
                line: 0,
                anchor: None,
            },
            text: String::new(),
            assignee: None,
            due: None,
            limit: None,
            project: None,
            done: false,
            done_on: None,
            waiting: Waiting::Manager { since: None },
            manager_replied: false,
            original_due: None,
            overdue: false,
            progress: None,
            reworded: false,
        };
        assert_eq!(state_words(&task), "需要主管");
        task.manager_replied = true;
        assert_eq!(state_words(&task), "主管已回覆");
    }

    #[test]
    fn a_file_read_after_it_failed_once_is_not_missing() {
        let file = |id| {
            let file = File {
                id: Id([id; 16]),
                len: 1,
                name: String::new(),
            };
            (Home::Mine, file)
        };
        let mut asked = 0;
        let (read, lost) = gather(vec![file(1), file(1), file(2), file(2)], 8, |_, file| {
            asked += 1;
            (file.id.0[0] == 1 && asked > 1).then(|| Zeroizing::new(vec![0]))
        });
        assert_eq!((read.len(), lost), (1, 1));
    }

    #[test]
    fn a_file_longer_than_it_says_does_not_go_over_the_room() {
        let file = |id, len| File {
            id: Id([id; 16]),
            len,
            name: String::new(),
        };
        let files = [file(1, 0), file(2, 0), file(3, 3), file(4, 9)];
        let files = files.map(|file| (Home::Mine, file)).to_vec();
        let mut asked = Vec::new();
        let (read, lost) = gather(files, 8, |_, file| {
            asked.push(file.id.0[0]);
            let len = match file.id.0[0] {
                1 => 5,
                2 => 4,
                _ => 3,
            };
            Some(Zeroizing::new(vec![0; len]))
        });
        let mut ids: Vec<u8> = read.keys().map(|id| id.0[0]).collect();
        ids.sort_unstable();
        assert_eq!((ids, lost), (vec![1, 3], 2));
        // What says that it cannot fit is not read at all.
        assert_eq!(asked, [1, 2, 3]);
    }
}
