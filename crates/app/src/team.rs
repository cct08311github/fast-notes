//! The team space at the desk: making it, who is in it, and which page of it is shown.

use fastnotes_core::id::Id;
use fastnotes_note::library::{Change, Library, SaveError};
use fastnotes_note::{Note, Object, Team};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::report::{weekly, Period};
use fastnotes_work::{NoteKind, NoteWork};

use crate::board::{
    name_parts, overview_page, plan_page, project_page, projects_page, report_page, Part,
};
use crate::desk::{title_of, Desk};
use crate::vaults::Home;

/// A page of the team space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Board {
    /// What needs the manager, and what everybody has.
    Overview,
    /// The goals of the year and what counts this month.
    Plan,
    /// The projects, and the one that is open.
    Projects,
    /// The report of this week.
    Week,
}

impl Board {
    /// All of them with their names, in the order they are shown.
    pub const ALL: [(Board, &'static str); 4] = [
        (Board::Overview, "總覽"),
        (Board::Plan, "計畫"),
        (Board::Projects, "專案"),
        (Board::Week, "週報"),
    ];

    /// What the page says when there is nothing on it.
    pub fn empty(self) -> &'static str {
        match self {
            Board::Overview => "團隊還沒有工作",
            Board::Plan => "還沒有年度目標或本月重點",
            Board::Projects => "還沒有專案",
            Board::Week => "這週還沒有可以寫進週報的工作",
        }
    }
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// Whether there is a team space.
    pub fn has_team(&self) -> bool {
        self.vaults().team.is_some()
    }

    /// Whether the user is in the team by name; until then the space is not ready.
    pub fn in_team(&self) -> bool {
        self.has_team() && self.vaults().note(self.vaults().me(Home::Team)).is_some()
    }

    /// A page of the team space; empty if there is none.
    pub fn board(&self, board: Board) -> Vec<Part> {
        let team = self.vaults().team.as_ref().map(Library::<D, Team>::work);
        let Some((team, today)) = team.zip(self.today()) else {
            return Vec::new();
        };
        let mut parts = match board {
            Board::Overview => overview_page(team, today),
            Board::Plan => plan_page(team, today),
            Board::Projects => {
                let mut parts = projects_page(team, today);
                let open = self.open_note().and_then(|id| {
                    let name = title_of(self.vaults().note(id)?);
                    Some((name, project_page(team, id, today)?))
                });
                if let Some((name, page)) = open {
                    let named = page.into_iter().map(|part| Part {
                        title: format!("{name}：{}", part.title),
                        ..part
                    });
                    parts.extend(named);
                }
                parts
            }
            Board::Week => {
                let from = today.add_days(-(today.weekday() as i32));
                let to = from.and_then(|from| from.add_days(6));
                let week = from.zip(to).map(|(from, to)| Period { from, to });
                week.map_or_else(Vec::new, |week| {
                    report_page(&weekly(team, week, today), today)
                })
            }
        };
        if let Some(undecided) = self.undecided_rows() {
            parts.insert(0, undecided);
        }
        // Each of the pages counted its rows from the start.
        name_parts(&mut parts);
        parts
    }

    /// Their note, saying whether this person has left.
    pub(crate) fn person_left(&self, id: Id, gone: bool) -> Option<Change> {
        let mut note = self.vaults().note(id)?.clone();
        let NoteKind::Person { left, .. } = &mut note.kind else {
            return None;
        };
        *left = gone;
        Some(Change::Put(id, Object::Note(Box::new(note))))
    }

    /// Adds a person to the team. The first one is the user, for whom the space was made.
    pub fn add_person(&mut self, name: &str) -> Result<(), SaveError> {
        let name = name.trim();
        let members = self.vaults().members();
        if name.is_empty() || members.iter().any(|member| member.name == name) {
            return Err(Error::new(ErrorKind::Exists).into());
        }
        // Who left and is back is the same person.
        let gone = |note: &NoteWork| match &note.kind {
            NoteKind::Person {
                name: known, left, ..
            } => *left && known == name,
            _ => false,
        };
        let team = self.vaults().team.iter();
        let mut notes = team.flat_map(|team| team.work().notes());
        let back = notes.find(|note| gone(note)).map(|note| note.id);
        drop(notes);
        if let Some(back) = back.and_then(|id| self.person_left(id, false)) {
            return self.steps(Home::Team, vec![back]);
        }
        let id = match self.in_team() {
            true => self.note_id()?,
            false => self.vaults().me(Home::Team),
        };
        let mut note = Note::new(self.now_ms());
        note.title = name.into();
        note.kind = NoteKind::Person {
            name: name.into(),
            left: false,
        };
        self.step(Home::Team, id, Object::Note(Box::new(note)))
    }
}

/// The name in a typed line that adds a person.
pub fn person_line(line: &str) -> Option<&str> {
    let line = line.trim();
    let words = ["人員", "人员", "同事"];
    let rest = words.iter().find_map(|word| line.strip_prefix(word))?;
    let name = rest.trim_start_matches([' ', '\u{3000}', '：', ':']);
    (name.len() < rest.len() && !name.is_empty()).then_some(name)
}
