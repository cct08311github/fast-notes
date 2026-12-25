//! The vault of a team space, and its key in the personal one.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;

use common::Shared;
use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::Anchor;
use fastnotes_note::library::{Change, Library, SaveError};
use fastnotes_note::{Cause, Note, Object, Personal, Shelf, Space, Team};
use fastnotes_vault::disk::MemDisk;
use fastnotes_vault::env::{SystemClock, SystemRng};
use fastnotes_vault::header::{new_team, open_team, write_new, HeaderPaths};
use fastnotes_vault::keys::MasterKey;
use fastnotes_vault::open::{create, Layout};
use fastnotes_work::{LogState, NoteKind, Waiting};

const ME: Id = Id([9; 16]);
const ANN: Id = Id([2; 16]);
const NOTE: Id = Id([1; 16]);

fn note(text: &str) -> Object {
    let mut note = Note::new(1);
    note.kind = NoteKind::Work;
    note.text = text.into();
    Object::Note(Box::new(note))
}

/// A vault that opens again with the key kept in `Space`.
struct Kept {
    disk: Shared,
    layout: Layout,
    space: Space,
}

fn kept() -> Kept {
    let mut disk = Shared::new(MemDisk::default());
    let unlocked = new_team(&mut SystemRng).unwrap();
    let vault = unlocked.header.vault();
    let layout = Layout::new(Path::new("team"), Path::new("out"), &vault);
    create(&mut disk, &layout, &unlocked, 1, &mut SystemRng).unwrap();
    let space = Space {
        vault,
        key: unlocked.key.stored(),
        me: ME,
    };
    Kept {
        disk,
        layout,
        space,
    }
}

impl Kept {
    fn open(&self) -> Library<Shared, Team> {
        let mut disk = self.disk.clone();
        let key = MasterKey::from_stored(self.space.key.clone());
        let unlocked = open_team(&mut disk, &self.layout.header, key).unwrap();
        let shelf = Team::new(ME, self.space.me);
        Library::open(disk, (), self.layout.clone(), unlocked, shelf).unwrap()
    }
}

fn save<S: Shelf>(library: &mut Library<Shared, S>, id: Id, text: &str) {
    library.start_writing(false, &SystemClock).unwrap();
    let change = Change::Put(id, note(text));
    library
        .save(vec![change], &SystemClock, &mut SystemRng)
        .unwrap();
}

/// Saves what an action of mine made, which wrote the log of this name.
fn say(library: &mut Library<Shared, Team>, id: Id, text: &str, name: &str) {
    library.start_writing(false, &SystemClock).unwrap();
    let change = Change::Say(id, note(text), Anchor::parse(name).unwrap());
    library
        .save(vec![change], &SystemClock, &mut SystemRng)
        .unwrap();
}

fn states(library: &Library<Shared, Team>, id: Id) -> Vec<LogState> {
    let today = Date::parse("2026-12-25").unwrap();
    library.work().state(id, 0, today).unwrap().logs
}

fn log(by: Id, name: &str) -> String {
    format!("  - [!log] 請主管決定 k:help by:[n:{by}] ^{name}\n")
}

#[test]
fn only_what_an_action_wrote_for_me_is_vouched_for() {
    let kept = kept();
    let typed = format!(
        "- [ ] 選廠商 ^task\n{}{}  - [!log] 沒寫是誰 k:note ^who\n",
        log(ME, "typed"),
        log(ANN, "hers")
    );
    let text = format!("{typed}{}", log(ME, "said"));
    let check = |library: &Library<Shared, Team>| {
        let mut expected = [LogState::Unverified; 4];
        expected[3] = LogState::Used;
        assert_eq!(states(library, NOTE), expected);
        let today = Date::parse("2026-12-25").unwrap();
        let state = library.work().state(NOTE, 0, today).unwrap();
        assert_eq!(state.waiting, Waiting::Manager { since: None });
    };
    let mut library = kept.open();
    save(&mut library, NOTE, &typed);
    assert_eq!(states(&library, NOTE), [LogState::Unverified; 3]);
    // Only with the name that the action gave it, and only under the hand of its author.
    for other in ["typed", "hers"] {
        save(&mut library, NOTE, &typed);
        say(&mut library, NOTE, &text, other);
        let used = states(&library, NOTE).contains(&LogState::Used);
        assert!(!used, "{other}");
    }
    save(&mut library, NOTE, &typed);
    say(&mut library, NOTE, &text, "said");
    check(&library);
    drop(library);
    let mut library = kept.open();
    assert!(library.unreadable().is_empty());
    check(&library);
    // It stays so when something else is written.
    save(&mut library, NOTE, &format!("前言\n\n{text}"));
    check(&library);
}

#[test]
fn a_log_without_names_of_its_own_is_not_vouched_for() {
    for text in [
        // The task has no name; the name of the task or of the log is there twice.
        format!("- [ ] 甲\n{}", log(ME, "a")),
        format!("- [ ] 甲 ^t\n{}- 乙 ^t\n", log(ME, "a")),
        format!("- [ ] 甲 ^t\n{}- 乙 ^a\n", log(ME, "a")),
    ] {
        let mut library = kept().open();
        say(&mut library, NOTE, &text, "a");
        assert_eq!(states(&library, NOTE), [LogState::Unverified], "{text}");
    }
}

#[test]
fn what_i_said_stays_mine_when_it_is_brought_back() {
    let kept = kept();
    let mut library = kept.open();
    let with = format!("- [ ] 甲 ^t\n{}", log(ME, "a"));
    say(&mut library, NOTE, &with, "a");
    // Taken out and put back at once, the line or the whole note.
    save(&mut library, NOTE, "- [ ] 甲 ^t\n");
    save(&mut library, NOTE, &with);
    assert_eq!(states(&library, NOTE), [LogState::Used]);
    let gone = || vec![Change::Delete(NOTE)];
    library.save(gone(), &SystemClock, &mut SystemRng).unwrap();
    save(&mut library, NOTE, &with);
    assert_eq!(states(&library, NOTE), [LogState::Used]);
    library.save(gone(), &SystemClock, &mut SystemRng).unwrap();
    drop(library);

    // Another day the same words typed again say nothing, but the old version does.
    let mut library = kept.open();
    save(&mut library, NOTE, &with);
    assert_eq!(states(&library, NOTE), [LogState::Unverified]);
    library.save(gone(), &SystemClock, &mut SystemRng).unwrap();
    // But not as long as it was just seen as nobody's.
    let back = |library: &mut Library<Shared, Team>| {
        library.start_writing(false, &SystemClock).unwrap();
        let (older, _) = library.older(NOTE).unwrap();
        let old = older.into_iter().find(|old| !old.vouched.is_empty());
        let back = vec![Change::Back(old.unwrap())];
        library.save(back, &SystemClock, &mut SystemRng).unwrap();
        states(library, NOTE)
    };
    assert_eq!(back(&mut library), [LogState::Unverified]);
    library.save(gone(), &SystemClock, &mut SystemRng).unwrap();
    drop(library);
    assert_eq!(back(&mut kept.open()), [LogState::Used]);
}

#[test]
fn deleting_and_writing_again_goes_on_from_the_same_record() {
    let kept = kept();
    let mut library = kept.open();
    save(&mut library, NOTE, "一");
    let gone = vec![Change::Delete(NOTE)];
    library.save(gone, &SystemClock, &mut SystemRng).unwrap();
    assert!(library.note(NOTE).is_none() && library.work().note(NOTE).is_none());
    drop(library);
    let mut library = kept.open();
    assert_eq!(library.objects().count(), 0);
    save(&mut library, NOTE, "二");
    drop(library);
    assert_eq!(kept.open().note(NOTE).unwrap().text, "二");
}

#[test]
fn a_record_is_read_only_as_what_was_written_for_it() {
    let team = Team::new(ME, ME);
    let text = format!("- [ ] 甲 ^t\n{}", log(ME, "a"));
    let document = fastnotes_core::syntax::Document::parse(text.clone()).unwrap();
    let said = Cause::Said(Anchor::parse("a").unwrap());
    let written = team.write(NOTE, &note(&text), Some(&document), said);
    let (bytes, vouched) = written.unwrap();
    assert_eq!(vouched.len(), 1);
    let at = team.record(NOTE);
    assert_eq!(team.read(at, &bytes).unwrap(), (NOTE, note(&text), vouched));
    // Not in the place of another object, nor cut short, nor with any byte changed
    // before what is vouched for.
    assert!(team.read(team.record(ANN), &bytes).is_err());
    assert!(team.read(at, &bytes[..bytes.len() - 1]).is_err());
    for changed in 0..23 {
        let mut other = bytes.to_vec();
        other[changed] ^= 1;
        assert!(team.read(at, &other).is_err(), "byte {changed}");
    }
    // A personal vault and a team's do not take each other's records.
    assert!(Personal::new(ME).read(at, &bytes).is_err());
    assert!(team.read(at, &note(&text).to_bytes().unwrap()).is_err());
}

#[test]
fn the_key_of_a_space_is_kept_out_of_sight() {
    let kept = kept();
    let mut disk = Shared::new(MemDisk::default());
    let unlocked = new_team(&mut SystemRng).unwrap();
    let vault = unlocked.header.vault();
    let layout = Layout::new(Path::new("mine"), Path::new("out"), &vault);
    create(&mut disk, &layout, &unlocked, 1, &mut SystemRng).unwrap();
    let key = unlocked.key.stored();
    let open = |disk: &Shared| {
        let mut disk = disk.clone();
        let key = MasterKey::from_stored(key.clone());
        let unlocked = open_team(&mut disk, &layout.header, key).unwrap();
        Library::open(disk, (), layout.clone(), unlocked, Personal::new(ME)).unwrap()
    };
    let mut library = open(&disk);
    library.start_writing(false, &SystemClock).unwrap();
    let (clock, mut rng) = (SystemClock, SystemRng);
    let space = kept.space.clone();
    library.keep_space(space.clone(), &clock, &mut rng).unwrap();
    assert!(library.keep_space(space.clone(), &clock, &mut rng).is_err());

    let id = space.id();
    assert!(library.object(id).is_none() && library.objects().next().is_none());
    assert_eq!(format!("{space:?}"), "Space");
    for change in [
        Change::Delete(id),
        Change::Put(id, note("別的")),
        Change::Put(NOTE, Object::Space(space.clone())),
    ] {
        let refused = library.save(vec![change], &clock, &mut rng);
        assert!(matches!(refused, Err(SaveError::Store(_))));
    }
    drop(library);
    let library = open(&disk);
    assert_eq!(library.spaces().collect::<Vec<_>>(), [&space]);
    // Under any other id it is not taken for a key.
    let bytes = Object::Space(space).to_bytes().unwrap();
    assert!(Personal::new(ME).read(NOTE, &bytes).is_err());
}

#[test]
fn a_header_alone_does_not_open_without_the_key() {
    let mut disk = Shared::new(MemDisk::default());
    let unlocked = new_team(&mut SystemRng).unwrap();
    let paths = HeaderPaths {
        first: "a".into(),
        second: "b".into(),
        outside: "c".into(),
    };
    write_new(&mut disk, &paths, &unlocked).unwrap();
    let other = new_team(&mut SystemRng).unwrap().key;
    assert!(open_team(&mut disk, &paths, other).is_err());
}
