//! All the tasks of the user or of the team in one table, to be worked on in Excel.

use fastnotes_core::syntax::Due;
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_work::query::TaskView;
use fastnotes_work::Waiting;

use crate::day::day_words;
use crate::desk::{title_of, Desk};
use crate::export::{Cell, Table};
use crate::vaults::Home;

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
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
