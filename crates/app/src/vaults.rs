//! The personal vault and that of the team space next to each other. A note is in one of
//! them and never moves by itself; ids are random, so that one finds its vault.

use fastnotes_core::id::Id;
use fastnotes_core::search::{Highlights, Hit, Query, Results};
use fastnotes_note::library::{Change, Library, SaveError};
use fastnotes_note::{Note, Object, Team};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::input::Member;
use fastnotes_work::NoteKind;

/// Which vault a note is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Home {
    /// The personal one, which nobody else can open.
    Mine,
    /// That of the team space.
    Team,
}

/// The vaults that are open.
#[derive(Debug)]
pub struct Vaults<D: Disk> {
    /// The personal one.
    pub mine: Library<D>,
    /// That of the team space, if there is one.
    pub team: Option<Library<D, Team>>,
    /// What the user should hear about the team space.
    pub trouble: Option<String>,
}

impl<D: Disk> Vaults<D> {
    /// The personal vault alone.
    pub fn alone(mine: Library<D>) -> Self {
        Vaults {
            mine,
            team: None,
            trouble: None,
        }
    }

    /// Whether there is a team space that could not be opened.
    pub fn shut(&self) -> bool {
        self.team.is_none() && self.mine.spaces().next().is_some()
    }

    /// How many records could not be read. They are kept as they are.
    pub fn unreadable(&self) -> usize {
        let team = self.team.as_ref().map_or(0, |team| team.unreadable().len());
        self.mine.unreadable().len() + team
    }

    /// Where an object is.
    pub fn home(&self, id: Id) -> Option<Home> {
        let team = self.team.as_ref();
        if self.mine.object(id).is_some() {
            Some(Home::Mine)
        } else if team.is_some_and(|team| team.object(id).is_some()) {
            Some(Home::Team)
        } else {
            None
        }
    }

    /// An object of either vault.
    pub fn object(&self, id: Id) -> Option<&Object> {
        let team = || self.team.as_ref()?.object(id);
        self.mine.object(id).or_else(team)
    }

    /// A note of either vault.
    pub fn note(&self, id: Id) -> Option<&Note> {
        let team = || self.team.as_ref()?.note(id);
        self.mine.note(id).or_else(team)
    }

    /// When an object was last saved, in UTC milliseconds.
    pub fn changed_ms(&self, id: Id) -> Option<u64> {
        let team = || self.team.as_ref()?.changed_ms(id);
        self.mine.changed_ms(id).or_else(team)
    }

    /// Every object of both vaults.
    pub fn objects(&self) -> impl Iterator<Item = (Id, &Object)> {
        let team = self.team.iter().flat_map(Library::objects);
        let all = self.mine.objects().chain(team);
        all.map(|(id, object, _)| (id, object))
    }

    /// The notes of both that match, best first.
    pub fn search(&self, query: &Query, limit: usize) -> Results {
        let mut found = self.mine.search(query, limit);
        if let Some(team) = &self.team {
            let more = team.search(query, limit);
            found.total += more.total;
            found.hits.extend(more.hits);
            // The order each of the two lists is in already.
            found.hits.sort_by_cached_key(|hit: &Hit| {
                let newest = std::cmp::Reverse(self.changed_ms(hit.id));
                (std::cmp::Reverse(hit.title_terms), newest, hit.id)
            });
            found.hits.truncate(limit);
        }
        found
    }

    /// Where the words of a query are in one note.
    pub fn highlights(&self, id: Id, query: &Query, limit: usize) -> Option<Highlights> {
        let team = || self.team.as_ref()?.highlights(id, query, limit);
        self.mine.highlights(id, query, limit).or_else(team)
    }

    /// Saves one change.
    pub fn save(
        &mut self,
        home: Home,
        change: Change,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        match (home, &mut self.team) {
            (Home::Mine, _) => self.mine.save(vec![change], clock, rng),
            (Home::Team, Some(team)) => team.save(vec![change], clock, rng),
            (Home::Team, None) => Err(Error::new(ErrorKind::ReadOnly).into()),
        }
    }

    /// Who the user is in a vault.
    pub fn me(&self, home: Home) -> Id {
        match (home, &self.team) {
            (Home::Team, Some(team)) => team.me(),
            _ => self.mine.work().owner(),
        }
    }

    /// Who is in the team now.
    pub fn members(&self) -> Vec<Member> {
        let Some(team) = &self.team else {
            return Vec::new();
        };
        let notes = team.work().notes();
        let people = notes.filter_map(|note| match &note.kind {
            NoteKind::Person { name, left: false } => Some(Member {
                id: note.id,
                name: name.clone(),
                manager: note.id == team.work().manager(),
            }),
            _ => None,
        });
        people.collect()
    }
}
