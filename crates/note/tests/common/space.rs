//! The vault of a team space.

use std::path::Path;

use fastnotes_core::id::Id;
use fastnotes_note::library::Library;
use fastnotes_note::{Space, Team};
use fastnotes_vault::disk::MemDisk;
use fastnotes_vault::env::SystemRng;
use fastnotes_vault::header::{new_team, open_team};
use fastnotes_vault::keys::MasterKey;
use fastnotes_vault::open::{create, Layout};

use super::Shared;

pub const ME: Id = Id([9; 16]);
pub const ANN: Id = Id([2; 16]);
pub const NOTE: Id = Id([1; 16]);

/// A vault that opens again with the key kept in `Space`.
pub struct Kept {
    disk: Shared,
    layout: Layout,
    pub space: Space,
}

/// That of a space of mine.
pub fn kept() -> Kept {
    kept_by(ME)
}

/// That of a space of this person.
pub fn kept_by(me: Id) -> Kept {
    let mut disk = Shared::new(MemDisk::default());
    let unlocked = new_team(&mut SystemRng).unwrap();
    let vault = unlocked.header.vault();
    let layout = Layout::new(Path::new("team"), Path::new("out"), &vault);
    create(&mut disk, &layout, &unlocked, 1, &mut SystemRng).unwrap();
    let space = Space {
        vault,
        key: unlocked.key.stored(),
        me,
        shared: None,
    };
    Kept {
        disk,
        layout,
        space,
    }
}

impl Kept {
    pub fn open(&self) -> Library<Shared, Team> {
        let mut disk = self.disk.clone();
        let key = MasterKey::from_stored(self.space.key.clone());
        let unlocked = open_team(&mut disk, &self.layout.header, key).unwrap();
        let shelf = Team::new(self.space.me, self.space.me);
        Library::open(disk, (), self.layout.clone(), unlocked, shelf).unwrap()
    }
}
