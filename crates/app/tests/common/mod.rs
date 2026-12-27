//! A desk over a vault in memory, with a clock that is set by hand.
#![allow(dead_code)]

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::time::Instant;

use fastnotes_app::desk::Desk;
use fastnotes_app::page::Of;
use fastnotes_app::place::Place;
use fastnotes_app::vaults::{Home, Vaults};
use fastnotes_core::id::Id;
use fastnotes_note::library::Library;
use fastnotes_note::{Personal, Shelf, Team};
use fastnotes_vault::disk::{Disk, MemDisk};
use fastnotes_vault::env::{Clock, CountingRng, Rng, SystemRng};
use fastnotes_vault::header::new_team;
use fastnotes_vault::open::{create, Layout};

/// 2026-01-01 00:00 UTC.
pub const NOW: u64 = 1_767_225_600_000;
pub const HOUR: u64 = 3_600_000;
pub const TAIPEI: i64 = 8 * HOUR as i64;

#[derive(Clone)]
pub struct Hands(pub Rc<Cell<u64>>);
impl Clock for Hands {
    fn now_ms(&self) -> u64 {
        self.0.get()
    }
}

pub type TeamDesk = Desk<MemDisk, Hands, SystemRng>;

/// Who made the team space of [`team_desk`].
pub const BOSS: Id = Id([7; 16]);

/// A backup that was asked for was in fact made, with nothing amiss.
pub fn assert_made<D: Disk, C: Clock, R: Rng>(desk: &Desk<D, C, R>, place: &Place) {
    let page = desk.backup_page(place);
    assert!(!page.said.iter().any(|(_, bad)| *bad), "{:?}", page.said);
    assert!(page.rows.iter().any(|row| matches!(row.of, Of::Day(_))));
}

pub fn desk() -> (Desk<MemDisk, Hands, SystemRng>, Hands) {
    desk_over(Vaults::alone(vault(0, Personal::new(Id([9; 16])))))
}

pub fn team_desk() -> Desk<MemDisk, Hands, SystemRng> {
    let mut vaults = Vaults::alone(vault(0, Personal::new(Id([9; 16]))));
    vaults.team = Some(vault(1, Team::new(BOSS, BOSS)));
    desk_over(vaults).0
}

fn vault<S: Shelf>(seed: u8, shelf: S) -> Library<MemDisk, S> {
    let mut disk = MemDisk::default();
    let unlocked = new_team(&mut CountingRng(seed)).unwrap();
    let vault = unlocked.header.vault();
    let layout = Layout::new(Path::new("v"), Path::new("a"), &vault);
    create(&mut disk, &layout, &unlocked, NOW, &mut SystemRng).unwrap();
    Library::open(disk, (), layout, unlocked, shelf).unwrap()
}

fn desk_over(vaults: Vaults<MemDisk>) -> (Desk<MemDisk, Hands, SystemRng>, Hands) {
    let hands = Hands(Rc::new(Cell::new(NOW)));
    let mut desk = Desk::new(vaults, hands.clone(), SystemRng, TAIPEI);
    desk.start_writing(false).unwrap();
    (desk, hands)
}

pub fn write(desk: &mut Desk<MemDisk, Hands, SystemRng>, title: &str, text: &str) -> Id {
    write_in(desk, Home::Mine, title, text)
}

pub fn write_in(
    desk: &mut Desk<MemDisk, Hands, SystemRng>,
    home: Home,
    title: &str,
    text: &str,
) -> Id {
    let id = desk.begin(home).unwrap();
    let now = Instant::now();
    desk.touched(now);
    desk.save(title, text, now).unwrap();
    id
}
