//! Putting back what is gone from the shared folder (`docs/team.md` §7). Whoever has
//! taken in a file can do so, as it is the same everywhere. All that this vault has is
//! looked at once, a part with every errand.

use std::collections::VecDeque;

use crate::folder::{Is, Spot};

/// How many files one errand looks at.
const LOOK: usize = 500;

/// How far the repair of the folder is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Repair {
    look: VecDeque<Spot>,
    /// What is to be put there, and whether something else is in its place.
    fill: VecDeque<(Spot, bool)>,
    wrong: Vec<Spot>,
    differs: usize,
    back: usize,
    lost: usize,
    /// Nobody asked for it, and nobody is told.
    pub(crate) quiet: bool,
    /// The one after which the others may go on in a copy of a space.
    pub(crate) last: bool,
}

/// What became of a file that was to be put there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Filled {
    /// It was put there.
    Back,
    /// It was there already.
    There,
    /// Something else is in its place, which stays.
    Other,
    /// It is damaged here.
    Lost,
}

impl Repair {
    pub(crate) fn new(spots: impl Iterator<Item = Spot>) -> Self {
        Repair {
            look: spots.collect(),
            ..Repair::default()
        }
    }

    /// Puts there what is missing of these, without a look at the rest.
    pub(crate) fn fill(spots: impl Iterator<Item = Spot>) -> Self {
        Repair {
            fill: spots.map(|spot| (spot, false)).collect(),
            quiet: true,
            ..Repair::default()
        }
    }

    /// How many files have not been seen to yet.
    pub fn left(&self) -> usize {
        self.look.len() + self.fill.len()
    }

    /// How many files are there again.
    pub fn back(&self) -> usize {
        self.back
    }

    /// In the place of how many files is something else.
    pub fn wrong(&self) -> usize {
        self.wrong.len()
    }

    /// In the place of how many files is another one that their writer signed, which
    /// cannot be replaced.
    pub fn differs(&self) -> usize {
        self.differs
    }

    /// How many files are missing there and are damaged here, too.
    pub fn lost(&self) -> usize {
        self.lost
    }

    /// Puts the right files in the place of the wrong ones, which get another name.
    pub(crate) fn replace(&mut self) {
        let wrong = self.wrong.drain(..).map(|spot| (spot, true));
        self.fill.extend(wrong);
    }

    /// Gives up putting anything there.
    pub(crate) fn drop_fill(&mut self) {
        self.fill.clear();
    }

    pub(crate) fn to_look(&self) -> impl Iterator<Item = &Spot> {
        self.look.iter().take(LOOK)
    }

    pub(crate) fn to_fill(&self) -> impl Iterator<Item = &(Spot, bool)> {
        self.fill.iter()
    }

    /// Notes what an errand saw, in the order it was asked to look.
    pub(crate) fn looked(&mut self, seen: Vec<Is>) {
        for is in seen {
            let Some(spot) = self.look.pop_front() else {
                return;
            };
            match is {
                Is::There => {}
                Is::Gone => self.fill.push_back((spot, false)),
                Is::Wrong => self.wrong.push(spot),
            }
        }
    }

    /// Notes what became of the files to put there, in the order that they were given
    /// to an errand.
    pub(crate) fn filled(&mut self, done: Vec<Filled>) {
        for filled in done {
            let Some((spot, instead)) = self.fill.pop_front() else {
                return;
            };
            match filled {
                Filled::Back => self.back += 1,
                Filled::There => {}
                // It was to be replaced, and only what nobody can replace stays then.
                Filled::Other if instead => self.differs += 1,
                Filled::Other => self.wrong.push(spot),
                Filled::Lost => self.lost += 1,
            }
        }
    }
}
