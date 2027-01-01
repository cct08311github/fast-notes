//! The personal vault and that of the team space next to each other. A note is in one of
//! them and never moves by itself; ids are random, so that one finds its vault.

use std::ops::Range;

use std::collections::BTreeSet;

use fastnotes_core::id::Id;
use fastnotes_core::search::{Hit, Query, Results};
use fastnotes_note::library::{Change, Library, Older, SaveError};
use fastnotes_note::{File, Note, Object, Shelf, Space, Team};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::input::Member;
use fastnotes_work::NoteKind;
use zeroize::Zeroizing;

use crate::relate::tag_in;
use crate::share::Sharing;

/// Which vault a note is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Home {
    /// The personal one, which nobody else can open.
    Mine,
    /// That of the team space.
    Team,
}

/// The vault an earlier state came from. A new team can take the old team's place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Origin {
    pub(crate) home: Home,
    pub(crate) vault: [u8; 16],
}

/// The vaults that are open.
#[derive(Debug)]
pub struct Vaults<D: Disk> {
    /// Opened explicitly from a rescue folder, where rescue is not offered again.
    pub(crate) selected_rescue: bool,
    /// The personal one.
    pub mine: Library<D>,
    /// That of the team space, if there is one.
    pub team: Option<Library<D, Team>>,
    /// What the user should hear about the team space.
    pub trouble: Option<String>,
    /// The exchange of the team space with the others.
    pub sharing: Sharing,
    /// Vaults of spaces that a restore could not bring back. Their spaces are passed
    /// over, so that the user can join or found one anew.
    pub(crate) lost: Vec<[u8; 16]>,

    /// The vaults of spaces before this one that are out of use and are to be told of.
    pub(crate) aside: BTreeSet<[u8; 16]>,
    /// Those of them whose folder is not on this computer.
    pub(crate) gone: BTreeSet<[u8; 16]>,
}

impl<D: Disk> Vaults<D> {
    /// Takes note of a vault that is out of use, and whether its folder is here.
    pub(crate) fn keep_aside(&mut self, vault: [u8; 16], here: bool) {
        self.aside.insert(vault);
        if !here {
            self.gone.insert(vault);
        }
    }

    /// The personal vault alone.
    pub fn alone(mine: Library<D>) -> Self {
        Vaults {
            selected_rescue: false,
            mine,
            team: None,
            trouble: None,
            sharing: Sharing::default(),
            lost: Vec::new(),

            aside: BTreeSet::new(),
            gone: BTreeSet::new(),
        }
    }

    /// Whether there is a team space that could not be opened.
    pub fn shut(&self) -> bool {
        self.team.is_none() && self.space().is_some_and(|space| !space.waits())
    }

    /// What is kept about the team space that is shown, or that could not be opened.
    pub fn space(&self) -> Option<&Space> {
        let open = self.team.as_ref().map(|team| team.header().vault());
        let spaces = self.spaces();
        let mut spaces = spaces.filter(|space| open.is_none_or(|vault| space.vault == vault));
        let first = spaces.next()?;
        // One that cannot be opened comes before one that takes its place later.
        let rest = spaces.find(|space| first.waits() && !space.waits());
        Some(rest.unwrap_or(first))
    }

    /// The spaces that are in use.
    fn spaces(&self) -> impl Iterator<Item = &Space> {
        let there = |space: &&Space| !is_archived(space) && !self.lost.contains(&space.vault);
        self.mine.spaces().filter(there)
    }

    /// The space that the user has asked to be let into.
    pub(crate) fn waiting(&self) -> Option<&Space> {
        self.spaces().find(|space| space.waits())
    }

    /// The space whose place the one that is open takes.
    pub(crate) fn leaving(&self) -> Option<&Space> {
        let instead = self.space().filter(|_| self.team.is_some())?;
        let instead = instead.shared.as_ref()?.instead?;
        self.spaces().find(|space| space.vault == instead)
    }

    /// Whether the user may change this object, or make it, as this kind of note.
    pub fn may_change(&self, home: Home, id: Id, object: Option<&Object>) -> bool {
        let shared = self.space().and_then(|space| space.shared.as_ref());
        let (Home::Team, Some(team), Some(_)) = (home, &self.team, shared) else {
            return true;
        };
        let person = |object: &Object| match object {
            Object::Note(note) => matches!(note.kind, NoteKind::Person { .. }),
            _ => false,
        };
        // Who is in the team is for the manager to say. The others would not see it.
        let people = object.is_some_and(person) || team.object(id).is_some_and(person);
        let exchange = self.sharing.exchange.as_ref();
        exchange.is_some_and(|exchange| exchange.may_write())
            && (!people || team.me() == team.work().manager())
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

    /// Which vault is currently open here.
    pub(crate) fn origin(&self, home: Home) -> Option<Origin> {
        let vault = match home {
            Home::Mine => self.mine.header().vault(),
            Home::Team => self.team.as_ref()?.header().vault(),
        };
        Some(Origin { home, vault })
    }

    /// The vault of a page, history row or undo step matters even if ids coincide.
    pub(crate) fn object_in(&self, home: Home, id: Id) -> Option<&Object> {
        match home {
            Home::Mine => self.mine.object(id),
            Home::Team => self.team.as_ref()?.object(id),
        }
    }

    pub(crate) fn note_in(&self, home: Home, id: Id) -> Option<&Note> {
        match home {
            Home::Mine => self.mine.note(id),
            Home::Team => self.team.as_ref()?.note(id),
        }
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
        let mut found = self.mine.search(&tagged(&self.mine, query), limit);
        if let Some(team) = &self.team {
            let more = team.search(&tagged(team, query), limit);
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

    /// Where the words of a query are in the title of one note.
    pub fn title_marks(&self, id: Id, query: &Query, limit: usize) -> Option<Vec<Range<usize>>> {
        let team = || {
            let team = self.team.as_ref()?;
            team.title_marks(id, &tagged(team, query), limit)
        };
        let mine = tagged(&self.mine, query);
        self.mine.title_marks(id, &mine, limit).or_else(team)
    }

    /// The notes of both that link to this one, or to one that was taken into it.
    pub fn linked_from(&self, id: Id) -> Vec<Id> {
        let taken = self.objects().filter_map(|(other, object)| {
            let merged = matches!(object, Object::Merged { .. });
            (merged && self.follow(other) == id).then_some(other)
        });
        let names = std::iter::once(id).chain(taken);
        let mut found: Vec<Id> = names
            .flat_map(|id| {
                let team = self.team.iter().flat_map(move |team| team.linked_from(id));
                self.mine.linked_from(id).into_iter().chain(team)
            })
            .filter(|other| *other != id)
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    /// The notes that a note of this vault links to.
    pub fn links_of(&self, home: Home, id: Id) -> Vec<Id> {
        match (home, &self.team) {
            (Home::Team, Some(team)) => team.links_of(id),
            _ => self.mine.links_of(id),
        }
    }

    /// The tag of this name in this vault.
    pub fn tag(&self, home: Home, name: &str) -> Option<Id> {
        match (home, &self.team) {
            (Home::Team, Some(team)) => team.tag(name),
            _ => self.mine.tag(name),
        }
    }

    /// The note this one was taken into, or itself if it was not.
    pub fn follow(&self, id: Id) -> Id {
        let mut at = id;
        // A few at most; a circle could only come from a damaged vault.
        for _ in 0..64 {
            match self.object(at) {
                Some(Object::Merged { into }) => at = *into,
                _ => return at,
            }
        }
        id
    }

    /// Saves these changes, all or none.
    pub fn save(
        &mut self,
        home: Home,
        changes: Vec<Change>,
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<(), SaveError> {
        let may = |change: &Change| self.may_change(home, change.id(), change.object());
        if !changes.iter().all(may) {
            return Err(Error::new(ErrorKind::ReadOnly).into());
        }
        match (home, &mut self.team) {
            (Home::Mine, _) => self.mine.save(changes, clock, rng),
            (Home::Team, Some(team)) => {
                team.save(changes, clock, rng)?;
                if let Some(exchange) = &self.sharing.exchange {
                    // It is saved. What cannot be put together now is so later.
                    let _ = exchange.merge(team);
                }
                Ok(())
            }
            (Home::Team, None) => Err(Error::new(ErrorKind::ReadOnly).into()),
        }
    }

    /// Stores files for a note of this vault, which is saved with them afterwards.
    pub fn keep_files(
        &mut self,
        home: Home,
        files: &[(String, Zeroizing<Vec<u8>>)],
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<Vec<File>, SaveError> {
        let shared = self.team.as_mut().zip(self.sharing.exchange.as_mut());
        match (home, shared) {
            (Home::Mine, _) => {
                let keep = |(name, bytes): &(String, Zeroizing<Vec<u8>>)| {
                    self.mine.keep_file(name, &mut &***bytes, rng)
                };
                Ok(files.iter().map(keep).collect::<Result<_, _>>()?)
            }
            (Home::Team, Some((team, exchange))) => exchange.add_files(team, files, clock, rng),
            (Home::Team, None) => Err(Error::new(ErrorKind::ReadOnly).into()),
        }
    }

    /// What is in a file of a note of this vault.
    pub fn read_file(&mut self, home: Home, file: &File) -> Result<Zeroizing<Vec<u8>>, Error> {
        let shared = self.team.as_mut().zip(self.sharing.exchange.as_mut());
        match (home, shared) {
            (Home::Mine, _) => self.mine.read_file(file),
            (Home::Team, Some((team, exchange))) => exchange.read_file(team, file.id),
            (Home::Team, None) => Err(ErrorKind::NotFound.into()),
        }
    }

    /// Whether a file has yet to come from the shared folder.
    pub fn awaits_file(&self, home: Home, id: Id) -> bool {
        let exchange = self.sharing.exchange.as_ref();
        home == Home::Team && exchange.is_some_and(|exchange| !exchange.has_file(id))
    }

    /// What an object of a vault was before; see [`Library::older`].
    pub fn older(&mut self, home: Home, id: Id) -> Result<(Vec<Older>, bool), Error> {
        match (home, &mut self.team) {
            (Home::Mine, _) => self.mine.older(id),
            (Home::Team, Some(team)) => team.older(id),
            (Home::Team, None) => Err(ErrorKind::ReadOnly.into()),
        }
    }

    /// What was deleted from a vault; see [`Library::deleted`].
    pub fn deleted(&mut self, home: Home) -> Result<(Vec<Older>, bool), Error> {
        match (home, &mut self.team) {
            (Home::Mine, _) => self.mine.deleted(),
            (Home::Team, Some(team)) => team.deleted(),
            (Home::Team, None) => Err(ErrorKind::ReadOnly.into()),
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

/// Whether this space is only kept for what could not be brought out of its vault. It
/// says that it took its own place, so that it counts as one that another has taken.
pub(crate) fn is_archived(space: &Space) -> bool {
    let shared = space.shared.as_ref();
    shared.is_some_and(|shared| shared.instead == Some(space.vault))
}

/// The query with words such as `#採購` as tags, where the vault has a tag of that name.
fn tagged<D: Disk, S: Shelf>(library: &Library<D, S>, query: &Query) -> Query {
    let mut query = query.clone();
    if query.text.contains(['#', '＃']) {
        let text = std::mem::take(&mut query.text);
        for word in text.split_whitespace() {
            match tag_in(word).and_then(|name| library.tag(name)) {
                Some(tag) => query.tags.push(tag),
                None => query.text.extend([word, " "]),
            }
        }
    }
    query
}
