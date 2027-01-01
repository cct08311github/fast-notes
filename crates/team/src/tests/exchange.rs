//! Several computers with a vault each, and a folder in memory between them.

mod folder_faults;
mod next;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use fastnotes_core::id::Id;
use fastnotes_core::syntax::MAX_BYTES;
use fastnotes_note::library::{Change, Library, SaveError};
use fastnotes_note::{Note, Object, Team};
use fastnotes_vault::disk::{Disk, MemDisk};
use fastnotes_vault::env::{SystemClock, SystemRng};
use fastnotes_vault::header::{new_team, open_team};
use fastnotes_vault::keys::MasterKey;
use fastnotes_vault::open::{create, Layout};
use fastnotes_work::NoteKind;
use zeroize::Zeroizing;

use super::{admission, keys, OTHER, OWNER};
use crate::change::MAX_PARTS;
use crate::exchange::{Exchange, Over, Trouble};
use crate::folder::{list, Share, Spot};
use crate::receive::{Stop, Wait};
use crate::roster::{Admission, Role, Roster};
use crate::seat::{Opening, SeatKeys, Signing, SpaceKey};

const MINE: Id = Id([12; 16]);
const NOTE: Id = Id([1; 16]);

/// The folder. It can fail at a step, or lose the answer of one that was done.
#[derive(Clone, Default)]
struct Folder(Rc<RefCell<Inner>>);

#[derive(Default)]
struct Inner {
    files: BTreeMap<PathBuf, Vec<u8>>,
    steps: usize,
    fail_at: Option<(usize, bool)>,
    /// Nothing can be written.
    read_only: bool,
    /// What is below this cannot be reached, with this error.
    denied: Vec<(PathBuf, io::ErrorKind)>,
    /// The next read of this gives only its start.
    torn: Option<PathBuf>,
    /// Every file that was read.
    reads: Vec<PathBuf>,
}

impl Folder {
    fn step<T>(&self, act: impl FnOnce(&mut BTreeMap<PathBuf, Vec<u8>>) -> T) -> io::Result<T> {
        let inner = &mut *self.0.borrow_mut();
        inner.steps += 1;
        let fails = inner.fail_at.filter(|(at, _)| *at == inner.steps);
        if fails.is_some_and(|(_, done)| !done) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let result = act(&mut inner.files);
        match fails {
            Some(_) => Err(io::ErrorKind::TimedOut.into()),
            None => Ok(result),
        }
    }

    fn put(&self, space: Id, spot: Spot, bytes: &[u8]) {
        let path = spot.path(space);
        self.0.borrow_mut().files.insert(path, bytes.to_vec());
    }

    fn get(&self, space: Id, spot: Spot) -> Option<Vec<u8>> {
        self.0.borrow().files.get(&spot.path(space)).cloned()
    }

    fn take(&self, space: Id, spot: Spot) -> Vec<u8> {
        self.0.borrow_mut().files.remove(&spot.path(space)).unwrap()
    }

    /// Gives a file the name it has while it is out of the way.
    fn set_aside(&self, space: Id, spot: Spot) {
        let path = spot.path(space);
        let mut name = path.clone().into_os_string();
        name.push(".0123456789abcdef.bad");
        let files = &mut self.0.borrow_mut().files;
        let bytes = files.remove(&path).unwrap();
        files.insert(name.into(), bytes);
    }

    fn names(&self) -> Vec<String> {
        let inner = self.0.borrow();
        inner
            .files
            .keys()
            .map(|path| path.display().to_string().replace('\\', "/"))
            .collect()
    }
}

impl Share for Folder {
    fn names(&mut self, folder: &Path) -> io::Result<Vec<String>> {
        self.step(|files| {
            let below = files
                .keys()
                .filter_map(|path| path.strip_prefix(folder).ok());
            let first = below.filter_map(|path| path.iter().next());
            let mut names: Vec<_> = first.map(|n| n.to_str().unwrap().to_string()).collect();
            names.dedup();
            names
        })
    }

    fn read(&mut self, file: &Path, most: usize) -> io::Result<Option<Vec<u8>>> {
        let torn = {
            let inner = &mut *self.0.borrow_mut();
            inner.reads.push(file.into());
            if let Some((_, kind)) = inner.denied.iter().find(|(at, _)| file.starts_with(at)) {
                return Err((*kind).into());
            }
            inner.torn.take_if(|at| at == file).is_some()
        };
        self.step(|files| {
            let mut bytes = files.get(file)?.clone();
            bytes.truncate(if torn { bytes.len() / 2 } else { most + 1 });
            Some(bytes)
        })
    }

    fn write(&mut self, file: &Path, bytes: &[u8]) -> io::Result<()> {
        if self.0.borrow().read_only {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if self.in_the_way(file)?.is_some() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        self.step(|files| assert!(files.insert(file.into(), bytes.to_vec()).is_none()))
    }

    fn in_the_way(&mut self, file: &Path) -> io::Result<Option<PathBuf>> {
        let files = &self.0.borrow().files;
        let mut folders = file.ancestors().skip(1);
        Ok(folders.find(|f| files.contains_key(*f)).map(Into::into))
    }

    fn rename(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        if self.0.borrow().read_only {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.step(|files| {
            if files.contains_key(to) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let bytes = files.remove(from).ok_or(io::ErrorKind::NotFound)?;
            files.insert(to.into(), bytes);
            Ok(())
        })?
    }

    fn remove(&mut self, file: &Path) -> io::Result<()> {
        self.step(|files| drop(files.remove(file)))
    }
}

/// A disk that outlives the vault on it.
#[derive(Clone, Default)]
struct Kept(Rc<RefCell<MemDisk>>);

macro_rules! forward {
    ($($name:ident($($arg:ident: $t:ty),*) -> $r:ty;)*) => {
        impl Disk for Kept {
            type File = <MemDisk as Disk>::File;
            type Lock = ();
            $(fn $name(&mut self, $($arg: $t),*) -> fastnotes_vault::Result<$r> {
                self.0.borrow_mut().$name($($arg),*)
            })*
        }
    };
}

forward! {
    lock(path: &Path) -> ();
    create_new(path: &Path) -> Self::File;
    open(path: &Path) -> Self::File;
    read_at(file: &Self::File, offset: u64, out: &mut [u8]) -> usize;
    write_at(file: &Self::File, offset: u64, data: &[u8]) -> ();
    len(file: &Self::File) -> u64;
    sync_file(file: &Self::File) -> ();
    sync_dir(dir: &Path) -> ();
    rename(from: &Path, to: &Path) -> ();
    remove(path: &Path) -> ();
    create_dir(dir: &Path) -> ();
    list(dir: &Path) -> Vec<PathBuf>;
}

/// One computer.
struct Computer {
    disk: Kept,
    layout: Layout,
    master: Zeroizing<[u8; 32]>,
    me: Id,
    keys: SeatKeys,
    space: Id,
    folder: Folder,
    library: Library<Kept, Team>,
    exchange: Exchange,
    owner: Option<Signing>,
}

fn copy(keys: &SeatKeys) -> SeatKeys {
    SeatKeys {
        signing: Signing::from_stored(keys.signing.stored()),
        opening: Opening::from_stored(keys.opening.stored()),
    }
}

fn opened(disk: &Kept, layout: &Layout, master: &[u8; 32], me: Id) -> Library<Kept, Team> {
    let key = MasterKey::from_stored(Zeroizing::new(*master));
    let unlocked = open_team(&mut disk.clone(), &layout.header, key).unwrap();
    let shelf = Team::new(me, me);
    let mut library = Library::open(disk.clone(), (), layout.clone(), unlocked, shelf).unwrap();
    library.start_writing(true, &SystemClock).unwrap();
    library
}

impl Computer {
    fn new(folder: &Folder, me: Id, keys: SeatKeys, space: Id, list: &[Vec<u8>]) -> Self {
        Computer::begun(folder, me, keys, space, list, false)
    }

    /// The same, for a seat that another computer may be using if `retired`.
    fn begun(
        folder: &Folder,
        me: Id,
        keys: SeatKeys,
        space: Id,
        list: &[Vec<u8>],
        retired: bool,
    ) -> Self {
        let mut disk = Kept::default();
        let unlocked = new_team(&mut SystemRng).unwrap();
        let vault = unlocked.header.vault();
        let layout = Layout::new(Path::new("team"), Path::new("out"), &vault);
        create(&mut disk, &layout, &unlocked, 1, &mut SystemRng).unwrap();
        let master = unlocked.key.stored();
        let mut library = opened(&disk, &layout, &master, me);
        let env = (&SystemClock, &mut SystemRng);
        let begin = match retired {
            true => Exchange::begin_retired,
            false => Exchange::begin,
        };
        let exchange = begin(&mut library, copy(&keys), space, list, env).unwrap();
        Computer {
            disk,
            layout,
            master,
            me,
            keys,
            space,
            folder: folder.clone(),
            library,
            exchange,
            owner: None,
        }
    }

    /// Closes the vault and opens it again.
    fn again(&mut self) {
        self.library = opened(&self.disk, &self.layout, &self.master, self.me);
        self.exchange = Exchange::open(&mut self.library, copy(&self.keys), self.space).unwrap();
    }

    /// The same vault on another disk, as from a backup.
    fn copied(&self) -> Self {
        let disk = Kept(Rc::new(RefCell::new(self.disk.0.borrow().clone())));
        let mut library = opened(&disk, &self.layout, &self.master, self.me);
        let exchange = Exchange::open(&mut library, copy(&self.keys), self.space).unwrap();
        Computer {
            disk,
            layout: self.layout.clone(),
            master: self.master.clone(),
            me: self.me,
            keys: copy(&self.keys),
            space: self.space,
            folder: self.folder.clone(),
            library,
            exchange,
            owner: None,
        }
    }

    /// Goes to the folder once. Gives whether to go again at once.
    fn trip(&mut self) -> bool {
        let owner = self.owner.is_some();
        let errand = self.exchange.errand(&mut self.library, owner, Vec::new());
        let Some(errand) = errand.unwrap() else {
            return false;
        };
        let found = errand.run(&mut self.folder, &mut SystemRng);
        let env = (&SystemClock, &mut SystemRng);
        let taken = self.exchange.take(&mut self.library, found, env.0, env.1);
        let (_, more) = taken.unwrap();
        self.exchange.send(&mut self.library, env.0, env.1).unwrap() || more
    }

    fn sync(&mut self) {
        for _ in 0..50 {
            if !self.trip() {
                return;
            }
        }
        panic!("it goes on and on");
    }

    fn write(&mut self, id: Id, text: &str) {
        let mut note = self.library.note(id).cloned().unwrap_or(Note::new(0));
        note.title = "t".into();
        note.text = text.into();
        self.save(Change::Put(id, Object::Note(Box::new(note))));
    }

    fn save(&mut self, change: Change) {
        let saved = self
            .library
            .save(vec![change], &SystemClock, &mut SystemRng);
        saved.unwrap();
        self.exchange.merge(&mut self.library).unwrap();
    }

    /// Gives a note a file that holds its own name.
    fn attach(&mut self, id: Id, name: &str) -> Id {
        let file = (name.to_string(), Zeroizing::new(name.as_bytes().to_vec()));
        let (library, env) = (&mut self.library, (&SystemClock, &mut SystemRng));
        let files = self.exchange.add_files(library, &[file], env.0, env.1);
        let files = files.unwrap();
        let mut note = self.library.note(id).cloned().unwrap_or(Note::new(0));
        note.files.extend(files.iter().cloned());
        self.save(Change::Put(id, Object::Note(Box::new(note))));
        files[0].id
    }

    /// Whether every file of every note is here and is the right one.
    fn has_all_files(&mut self) -> bool {
        let objects = self.library.objects();
        let files = objects.filter_map(|(_, object, _)| match object {
            Object::Note(note) => Some(note.files.clone()),
            _ => None,
        });
        let files: Vec<_> = files.flatten().collect();
        files.iter().all(|file| {
            let bytes = self.exchange.read_file(&mut self.library, file.id);
            bytes.is_ok_and(|bytes| *bytes == file.name.as_bytes())
        })
    }

    fn text(&self, id: Id) -> Option<&str> {
        Some(&self.library.note(id)?.text)
    }

    fn seat(&self) -> Id {
        self.keys.public().id()
    }
}

fn person(name: &str) -> Object {
    let mut note = Note::new(0);
    note.kind = NoteKind::Person {
        name: name.into(),
        left: false,
    };
    note.title = name.into();
    Object::Note(Box::new(note))
}

/// The owner and this many others, who have each other's first notes.
fn team(others: usize) -> (Folder, Vec<Computer>) {
    let folder = Folder::default();
    let owner = Signing::random(&mut SystemRng).unwrap();
    let mine = keys();
    let first = admission(&mine, Role::Owner, OWNER, "Ann");
    let key = Zeroizing::new([5; 32]);
    let found = Roster::found(&owner, &first, key, None, &mut SystemRng);
    let (roster, _, files) = found.unwrap();
    let mut manager = Computer::new(&folder, OWNER, mine, roster.space, &files);
    manager.owner = Some(owner);
    manager.save(Change::Put(OWNER, person("Ann")));
    manager.sync();
    let mut all = vec![manager];
    for n in 0..others {
        let person = Id([OTHER.0[0] + n as u8; 16]);
        let one = join(&folder, &mut all[0], Role::Editor, person);
        all.push(one);
    }
    everyone(&mut all);
    (folder, all)
}

fn join(folder: &Folder, manager: &mut Computer, role: Role, me: Id) -> Computer {
    let new = keys();
    let who = Admission {
        invite: Some(Id(rand())),
        ..admission(&new, role, me, "陳")
    };
    let owner = manager.owner.take().unwrap();
    let (library, exchange) = (&mut manager.library, &mut manager.exchange);
    exchange
        .admit(library, &owner, &who, &SystemClock, &mut SystemRng)
        .unwrap();
    manager.owner = Some(owner);
    manager.save(Change::Put(me, person("陳")));
    manager.sync();
    let files = list(&mut folder.clone(), manager.space).unwrap();
    Computer::new(folder, me, new, manager.space, &files)
}

fn rand() -> [u8; 16] {
    fastnotes_note::library::new_id(&mut SystemRng).unwrap().0
}

/// Lets all of them exchange until nothing is left.
fn everyone(all: &mut [Computer]) {
    for _ in 0..3 {
        all.iter_mut().for_each(Computer::sync);
    }
}

fn same(all: &[Computer]) {
    let objects = |one: &Computer| -> Vec<(Id, Object)> {
        let objects = one.library.objects();
        objects
            .map(|(id, object, _)| (id, object.clone()))
            .collect()
    };
    let first = objects(&all[0]);
    assert!(!first.is_empty());
    for other in &all[1..] {
        assert_eq!(objects(other), first);
        assert_eq!(other.library.open_choices(), all[0].library.open_choices());
    }
}

#[test]
fn what_one_writes_the_others_read() {
    let (_, mut all) = team(2);
    all[0].write(NOTE, "one\n");
    everyone(&mut all);
    all[2].write(NOTE, "one\ntwo\n");
    all[1].write(Id([3; 16]), "x\n");
    everyone(&mut all);
    same(&all);
    assert_eq!(all[1].text(NOTE), Some("one\ntwo\n"));
    assert_eq!(all[0].library.pending().count(), 0);
    let person = all[1].library.work().manager();
    assert_eq!(person, OWNER);
    all[1].save(Change::Delete(NOTE));
    everyone(&mut all);
    same(&all);
    assert_eq!(all[0].text(NOTE), None);
    for one in &mut all {
        one.again();
        assert_eq!(one.exchange.troubles(), []);
        let seat = one.seat();
        assert!(one.exchange.heard(seat).is_some());
    }
    same(&all);
    everyone(&mut all);
    same(&all);
}

#[test]
fn two_changes_of_one_note_come_together() {
    let (_, mut all) = team(2);
    all[0].write(NOTE, "one\ntwo\nthree\n");
    everyone(&mut all);
    all[0].write(NOTE, "ONE\ntwo\nthree\n");
    all[1].write(NOTE, "one\ntwo\nthree\nfour\n");
    everyone(&mut all);
    same(&all);
    assert_eq!(all[2].text(NOTE), Some("ONE\ntwo\nthree\nfour\n"));
    // It stays so when it is read again, and one that goes on from it ends it.
    all[2].again();
    same(&all);
    all[2].write(NOTE, "ONE\ntwo\nfour\n");
    everyone(&mut all);
    same(&all);
    assert_eq!(all[0].library.states(NOTE).len(), 1);

    // The same line, so that someone has to choose.
    all[0].write(NOTE, "a\ntwo\nfour\n");
    all[1].write(NOTE, "b\ntwo\nfour\n");
    everyone(&mut all);
    same(&all);
    assert!(all[2].library.open_choices().contains(&NOTE));
    let mut note = all[1].library.note(NOTE).unwrap().clone();
    note.text = "a b\ntwo\nfour\n".into();
    all[1].save(Change::Choose(NOTE, Object::Note(Box::new(note))));
    everyone(&mut all);
    same(&all);
    assert_eq!(all[0].text(NOTE), Some("a b\ntwo\nfour\n"));
    assert!(all[0].library.open_choices().is_empty());
}

#[test]
fn what_is_not_sent_yet_goes_with_what_comes() {
    let (_, mut all) = team(1);
    all[0].write(NOTE, "one\ntwo\n");
    everyone(&mut all);
    all[0].write(NOTE, "one\ntwo\nthree\n");
    all[0].sync();
    all[1].write(NOTE, "zero\none\ntwo\n");
    // It comes while this one is still being written.
    let errand = {
        let one = &mut all[1];
        one.exchange
            .errand(&mut one.library, false, Vec::new())
            .unwrap()
    };
    let one = &mut all[1];
    let found = errand.unwrap().run(&mut one.folder, &mut SystemRng);
    one.exchange
        .take(&mut one.library, found, &SystemClock, &mut SystemRng)
        .unwrap();
    assert_eq!(one.text(NOTE), Some("zero\none\ntwo\nthree\n"));
    one.again();
    assert_eq!(one.text(NOTE), Some("zero\none\ntwo\nthree\n"));
    one.write(NOTE, "zero\none\ntwo\nthree\nend\n");
    everyone(&mut all);
    same(&all);
    assert_eq!(all[0].library.states(NOTE).len(), 1);
}

#[test]
fn what_no_longer_fits_while_there_are_two_versions_says_so() {
    let (_, mut all) = team(1);
    all[0].write(NOTE, "base\n");
    everyone(&mut all);
    // What is shown is the line of the seat that comes first.
    let long = usize::from(all[0].seat() < all[1].seat());
    let line = "a".repeat(MAX_BYTES - 100) + "\n";
    all[long].write(NOTE, &line);
    all[1 - long].write(NOTE, "short\n");
    everyone(&mut all);
    let one = &mut all[long];
    let mut note = one.library.note(NOTE).unwrap().clone();
    assert_eq!(note.text, "short\n");
    note.text += &"b".repeat(200);
    let change = Change::Put(NOTE, Object::Note(Box::new(note)));
    let saved = one.library.save(vec![change], &SystemClock, &mut SystemRng);
    assert_eq!(saved, Err(SaveError::TwoVersions));
}

/// Every one if there is time for it.
fn step(often: usize) -> usize {
    match std::env::var("FASTNOTES_ROUNDS") {
        Ok(_) => 1,
        Err(_) => often,
    }
}

#[test]
fn whatever_they_do_all_come_to_the_same() {
    let rounds = std::env::var("FASTNOTES_ROUNDS").map_or(4, |n| n.parse().unwrap());
    for round in 0..rounds {
        let (folder, mut all) = team(2);
        let mut random = Random(round);
        for _ in 0..60 {
            let one = random.below(all.len());
            let one = &mut all[one];
            let id = Id([random.below(2) as u8 + 1; 16]);
            match random.below(12) {
                0..5 => {
                    let mut lines: Vec<String> = one
                        .text(id)
                        .map_or(Vec::new(), |text| text.lines().map(Into::into).collect());
                    let at = random.below(lines.len() + 1);
                    match random.below(3) {
                        0 if at < lines.len() => drop(lines.remove(at)),
                        1 if at < lines.len() => lines[at].push('x'),
                        _ => lines.insert(at, random.below(1000).to_string()),
                    }
                    one.write(id, &(lines.join("\n") + "\n"));
                }
                5 => one.save(Change::Delete(id)),
                6 if one.library.open_choices().contains(&id) => {
                    let joined = one.library.joined(id);
                    if let Some(object) = joined.object {
                        one.save(Change::Choose(id, object));
                    }
                }
                7 => one.again(),
                9 => {
                    let name = random.below(1000).to_string();
                    one.attach(id, &name);
                }
                8 => {
                    let mut inner = folder.0.borrow_mut();
                    inner.fail_at = Some((inner.steps + random.below(20), random.below(2) == 0));
                }
                _ => drop(one.trip()),
            }
        }
        folder.0.borrow_mut().fail_at = None;
        everyone(&mut all);
        same(&all);
        all.iter_mut().for_each(Computer::again);
        same(&all);
        for one in &all {
            assert_eq!(one.exchange.troubles(), [], "{round}");
            assert_eq!(one.library.pending().count(), 0);
        }
        assert!(all.iter_mut().all(Computer::has_all_files), "{round}");
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % end
    }
}

#[test]
fn a_folder_that_fails_only_delays() {
    for done in [false, true] {
        for at in (1..).step_by(step(7)) {
            let (folder, mut all) = team(1);
            all[0].write(NOTE, "one\n");
            all[1].write(NOTE, "two\n");
            all[0].attach(Id([2; 16]), "plan");
            {
                let mut inner = folder.0.borrow_mut();
                inner.fail_at = Some((inner.steps + at, done));
            }
            all[0].sync();
            all[1].sync();
            let steps = folder.0.borrow().steps;
            let failed = folder.0.borrow().fail_at.unwrap().0 <= steps;
            for one in &mut all {
                one.again();
            }
            everyone(&mut all);
            same(&all);
            assert_eq!(all[0].library.states(NOTE).len(), 2);
            assert_eq!(all[0].exchange.troubles(), []);
            let left = folder
                .names()
                .into_iter()
                .filter(|name| name.contains(".tmp"));
            assert_eq!(left.count(), 0, "{at}");
            assert!(all.iter_mut().all(Computer::has_all_files), "{at}");
            if !failed {
                break;
            }
        }
    }
}

#[test]
fn a_disk_that_fails_only_delays() {
    use fastnotes_vault::disk::Fault;
    for at in (1..400).step_by(step(29)) {
        let (_, mut all) = team(1);
        all[0].write(NOTE, "one\n");
        all[1].write(NOTE, "two\n");
        all[0].sync();
        let one = &mut all[1];
        one.disk.0.borrow_mut().fail_at(at, Fault::Once);
        let errand = one.exchange.errand(&mut one.library, false, Vec::new());
        if let Ok(Some(errand)) = errand {
            let found = errand.run(&mut one.folder, &mut SystemRng);
            let env = (&SystemClock, &mut SystemRng);
            let _ = one.exchange.take(&mut one.library, found, env.0, env.1);
            let _ = one.exchange.send(&mut one.library, env.0, env.1);
        }
        one.disk.0.borrow_mut().heal();
        one.again();
        everyone(&mut all);
        same(&all);
        assert_eq!(all[0].library.states(NOTE).len(), 2);
    }
}

#[test]
fn what_is_in_the_way_gets_another_name() {
    let (folder, mut all) = team(1);
    let (space, seat) = (all[1].space, all[1].seat());
    let spot = Spot::Change(seat, all[1].exchange.received().next(seat));
    folder.put(space, spot, b"junk");
    all[0].sync();
    let waits = Trouble::Waits(seat, Wait::File);
    assert_eq!(all[0].exchange.troubles(), std::slice::from_ref(&waits));
    all[1].write(NOTE, "one\n");
    everyone(&mut all);
    same(&all);
    assert_eq!(all[0].exchange.troubles(), []);
    let bad = folder
        .names()
        .into_iter()
        .filter(|name| name.ends_with(".bad"));
    assert_eq!(bad.count(), 1);
    // The list, too.
    let member = Spot::Member(all[0].exchange.received().roster().len());
    let entry = folder.get(space, member.clone()).unwrap();
    folder.put(space, member.clone(), b"junk");
    all[0].sync();
    assert_eq!(folder.get(space, member), Some(entry));
}

#[test]
fn a_file_that_is_missing_holds_up_who_wrote_after_it() {
    let (folder, mut all) = team(2);
    let (space, seat) = (all[1].space, all[1].seat());
    let spot = Spot::Change(seat, all[1].exchange.received().next(seat));
    all[1].write(NOTE, "one\n");
    all[1].sync();
    all[2].sync();
    let file = folder.take(space, spot.clone());
    all[2].write(NOTE, "two\n");
    all[2].sync();
    all[0].sync();
    let Spot::Change(_, number) = spot else {
        unreachable!()
    };
    let waits = Trouble::Waits(all[2].seat(), Wait::Other(seat, number));
    assert_eq!(all[0].exchange.troubles(), [waits]);
    assert_eq!(all[0].text(NOTE), None);
    folder.put(space, spot, &file);
    everyone(&mut all);
    same(&all);
    assert_eq!(all[0].text(NOTE), Some("two\n"));
}

#[test]
fn a_copy_of_a_vault_does_not_send() {
    let (_, mut all) = team(1);
    let mut old = all[1].copied();
    all[1].write(NOTE, "one\n");
    everyone(&mut all);
    old.write(NOTE, "old\n");
    old.sync();
    assert_eq!(old.exchange.troubles(), [Trouble::Copied]);
    assert_eq!(old.library.pending().count(), 1);
    old.again();
    assert_eq!(old.exchange.troubles(), [Trouble::Copied]);
    everyone(&mut all);
    assert_eq!(all[0].text(NOTE), Some("one\n"));
    assert_eq!(all[0].exchange.troubles(), []);
}

#[test]
fn a_copy_that_is_found_still_reads_what_was_agreed_to() {
    let (_, mut all) = team(1);
    let mut old = all[1].copied();
    // Its file is made before the other one has written for the seat.
    old.write(NOTE, "old\n");
    old.trip();
    assert!(!old.exchange.is_uploaded());
    // Written without having seen that, so that it does not rest on it.
    let (seat, other) = (all[0].seat(), Id([4; 16]));
    all[0].write(other, "theirs\n");
    all[0].sync();
    // Two files, so that it is known before anything of the old one is put there.
    for text in ["one\n", "two\n"] {
        all[1].write(NOTE, text);
        all[1].sync();
    }
    old.exchange.load.insert(seat, (u64::MAX - 9, 0));
    old.exchange.allow(seat);
    old.trip();
    assert!(old.exchange.is_retired());
    assert_eq!(old.text(other), Some("theirs\n"));
    assert_eq!(old.exchange.troubles(), [Trouble::Copied]);
}

#[test]
fn two_copies_that_write_at_once_are_found() {
    let (folder, mut all) = team(2);
    let mut twin = all[1].copied();
    let (space, seat) = (all[1].space, all[1].seat());
    let number = all[1].exchange.received().next(seat);
    // Both make their next file before either is in the folder.
    for one in [&mut all[1], &mut twin] {
        one.trip();
        one.write(NOTE, if one.owner.is_some() { "" } else { "one\n" });
        one.trip();
        assert!(!one.exchange.is_uploaded());
    }
    all[1].sync();
    all[0].sync();
    twin.sync();
    assert!(twin.exchange.troubles().contains(&Trouble::Copied));
    // Someone who shows the other file to a third.
    let first = folder.take(space, Spot::Change(seat, number));
    let errand = twin.exchange.original(&mut twin.library, (seat, number));
    folder.put(space, Spot::Change(seat, number), &errand.unwrap());
    all[2].sync();
    folder.put(space, Spot::Change(seat, number), &first);
    // The two see that they do not have the same as soon as one refers to it.
    let id = Id([4; 16]);
    all[2].write(id, "x\n");
    everyone(&mut all);
    everyone(&mut all);
    let stopped = Trouble::Stopped(seat, Stop::Forked);
    assert!(all[0].exchange.troubles().contains(&stopped));
    assert!(all[2].exchange.troubles().contains(&stopped));
    assert!(all[1].exchange.troubles().contains(&Trouble::Copied));
    let forks = folder
        .names()
        .into_iter()
        .filter(|name| name.contains("/fork/"));
    assert_eq!(forks.count(), 2);
}

#[test]
fn who_may_only_read_sends_nothing() {
    let (folder, mut all) = team(1);
    let reader = join(&folder, &mut all[0], Role::Reader, Id([6; 16]));
    all.push(reader);
    all[1].write(NOTE, "one\n");
    everyone(&mut all);
    same(&all);
    all[2].write(NOTE, "two\n");
    everyone(&mut all);
    assert_eq!(all[0].text(NOTE), Some("one\n"));
    let seat = all[2].seat().to_string();
    assert!(!folder.names().iter().any(|name| name.contains(&seat)));
}

#[test]
fn what_others_would_refuse_is_not_sent() {
    let (_, mut all) = team(1);
    all[1].save(Change::Put(OWNER, person("me")));
    all[1].write(NOTE, "one\n");
    everyone(&mut all);
    assert_eq!(all[0].text(NOTE), Some("one\n"));
    assert_eq!(all[0].exchange.troubles(), []);
    assert_eq!(all[1].exchange.troubles(), [Trouble::Unsent(OWNER)]);
    assert_eq!(all[1].library.pending().count(), 1);
    let name = |one: &Computer| one.library.note(OWNER).unwrap().title.clone();
    assert_eq!(name(&all[0]), "Ann");
}

#[test]
fn nobody_is_let_in_while_part_of_the_list_is_missing() {
    let (folder, mut all) = team(1);
    let mut old = all[0].copied();
    let one = join(&folder, &mut all[0], Role::Editor, Id([6; 16]));
    all[1].sync();
    all[1].write(NOTE, "one\n");
    all[1].sync();
    // The owner has gone back, and so has the folder.
    let space = all[0].space;
    let last = all[0].exchange.received().roster().len();
    folder.take(space, Spot::Member(last));
    old.owner = all[0].owner.take();
    old.sync();
    assert!(old.exchange.is_short());
    assert_eq!(old.exchange.behind(), 1);
    let owner = old.owner.take().unwrap();
    let new = keys();
    let who = admission(&new, Role::Editor, Id([7; 16]), "Eve");
    let (library, env) = (&mut old.library, (&SystemClock, &mut SystemRng));
    let done = old.exchange.admit(library, &owner, &who, env.0, env.1);
    assert!(done.is_err());
    // But the owner can still come with another computer, whatever anyone says.
    let mut twin = old.copied();
    let who = admission(&new, Role::Owner, OWNER, "Ann");
    let library = &mut twin.library;
    let done = twin.exchange.admit(library, &owner, &who, env.0, env.1);
    done.unwrap();
    old.owner = Some(owner);
    // Someone who has it puts it back, and it was not written here.
    let mut one = one;
    one.exchange.repair();
    one.sync();
    old.sync();
    assert!(!old.exchange.is_short() && old.exchange.is_passed());
    assert_eq!(old.exchange.behind(), 0);
    old.again();
    assert!(old.exchange.is_passed());
}

#[test]
fn two_lists_stop_everything() {
    let (folder, mut all) = team(1);
    let owner = all[0].owner.take().unwrap();
    let mut twin = all[0].copied();
    twin.owner = Some(owner);
    let _ = join(&folder, &mut twin, Role::Editor, Id([6; 16]));
    all[1].sync();
    // The same number once more, with another in it.
    let last = Spot::Member(twin.exchange.received().roster().len());
    folder.take(twin.space, last);
    let mut other = all[0].copied();
    other.owner = twin.owner.take();
    let _ = join(&folder, &mut other, Role::Editor, Id([5; 16]));
    all[1].write(NOTE, "one\n");
    all[1].sync();
    assert_eq!(all[1].exchange.troubles(), [Trouble::TwoLists]);
    all[1].again();
    all[1].sync();
    assert_eq!(all[1].exchange.troubles(), [Trouble::TwoLists]);
    assert_eq!(all[1].library.pending().count(), 1);
}

#[test]
fn nothing_of_a_list_is_put_after_the_place_where_there_is_another() {
    let (folder, mut all) = team(1);
    let owner = all[0].owner.take().unwrap();
    let mut twin = all[0].copied();
    twin.owner = Some(Signing::from_stored(owner.stored()));
    all[0].owner = Some(owner);
    // One entry in the folder, and two here with the same numbers.
    let _ = join(&folder, &mut twin, Role::Editor, Id([6; 16]));
    let there = Spot::Member(twin.exchange.received().roster().len());
    let theirs = folder.take(twin.space, there.clone());
    let _ = join(&folder, &mut all[0], Role::Editor, Id([5; 16]));
    let _ = join(&folder, &mut all[0], Role::Editor, Id([4; 16]));
    let len = all[0].exchange.received().roster().len();
    let (space, after) = (all[0].space, Spot::Member(len));
    folder.take(space, after.clone());
    folder.take(space, Spot::Member(len - 1));
    folder.put(space, there.clone(), &theirs);
    all[0].write(NOTE, "one\n");
    let before = folder.names();
    all[0].sync();
    assert!(all[0].exchange.is_halted());
    assert_eq!(folder.get(space, after), None);
    assert_eq!(folder.names(), before);
}

#[test]
fn a_repair_that_finds_another_list_puts_nothing_more() {
    let (folder, mut all) = team(1);
    let owner = all[0].owner.take().unwrap();
    let mut twin = all[0].copied();
    twin.owner = Some(Signing::from_stored(owner.stored()));
    all[0].owner = Some(owner);
    let _ = join(&folder, &mut twin, Role::Editor, Id([6; 16]));
    let there = Spot::Member(twin.exchange.received().roster().len());
    let theirs = folder.take(twin.space, there.clone());
    let _ = join(&folder, &mut all[0], Role::Editor, Id([5; 16]));
    let _ = join(&folder, &mut all[0], Role::Editor, Id([4; 16]));
    all[0].write(NOTE, "one\n");
    all[0].sync();
    let space = all[0].space;
    let len = all[0].exchange.received().roster().len();
    // An entry in the middle and a file are gone, which the repair sees first.
    folder.take(space, there.clone());
    let change = Spot::Change(all[0].seat(), 1);
    folder.take(space, change.clone());
    assert!(folder.get(space, Spot::Member(len)).is_some());
    all[0].exchange.repair();
    all[0].trip();
    assert!(!all[0].exchange.is_halted());
    // The other list comes there before this computer puts its own back.
    folder.put(space, there, &theirs);
    all[0].sync();
    assert!(all[0].exchange.is_halted());
    assert_eq!(folder.get(space, change), None);
}

#[test]
fn what_stops_the_exchange_is_not_forgotten_when_it_cannot_be_stored() {
    use fastnotes_vault::disk::Fault;
    for copied in [false, true] {
        let (_, mut all) = team(1);
        let one = &mut all[1];
        let errand = one.exchange.errand(&mut one.library, false, Vec::new());
        let mut found = errand
            .unwrap()
            .unwrap()
            .run(&mut one.folder, &mut SystemRng);
        match copied {
            true => found.copied = true,
            false => found.split = true,
        }
        one.disk.0.borrow_mut().fail_at(0, Fault::Once);
        let env = (&SystemClock, &mut SystemRng);
        let taken = one.exchange.take(&mut one.library, found, env.0, env.1);
        assert!(taken.is_err());
        one.disk.0.borrow_mut().heal();
        let stopped = |exchange: &Exchange| match copied {
            true => exchange.is_retired(),
            false => exchange.is_halted(),
        };
        assert!(stopped(&one.exchange));
        // The next trip brings nothing new of it, and stores it.
        one.sync();
        one.again();
        assert!(stopped(&one.exchange));
    }
}

#[test]
fn a_seat_that_was_stopped_stays_stopped_when_it_cannot_be_stored() {
    use fastnotes_vault::disk::Fault;
    let (folder, mut all) = team(1);
    everyone(&mut all);
    let mut twin = all[1].copied();
    let (space, seat) = (all[1].space, all[1].seat());
    let number = all[1].exchange.received().next(seat);
    all[1].write(NOTE, "one\n");
    all[1].sync();
    all[0].sync();
    // Another file with the same number.
    let spot = || Spot::Change(seat, number);
    let first = folder.take(space, spot());
    twin.write(NOTE, "two\n");
    twin.sync();
    let other = folder.take(space, spot());
    folder.put(space, spot(), &first);
    let one = &mut all[0];
    let errand = one.exchange.errand(&mut one.library, false, Vec::new());
    let mut found = errand
        .unwrap()
        .unwrap()
        .run(&mut one.folder, &mut SystemRng);
    found.forks.push((seat, number, "other".into(), other));
    one.disk.0.borrow_mut().fail_at(0, Fault::Once);
    let env = (&SystemClock, &mut SystemRng);
    let taken = one.exchange.take(&mut one.library, found, env.0, env.1);
    assert!(taken.is_err());
    one.disk.0.borrow_mut().heal();
    let stopped = Trouble::Stopped(seat, Stop::Forked);
    assert!(one.exchange.troubles().contains(&stopped));
    // Nothing shows the other file again, so only what was kept in memory can.
    one.sync();
    one.again();
    assert!(one.exchange.troubles().contains(&stopped));
}

#[test]
fn much_at_once_is_asked_about() {
    let (_, mut all) = team(1);
    let seat = all[1].seat();
    all[0].exchange.load.insert(seat, (u64::MAX - 9, 0));
    all[1].write(NOTE, "one\n");
    all[1].sync();
    all[0].sync();
    let much = Trouble::Much(seat);
    assert_eq!(all[0].exchange.troubles(), [much]);
    assert_eq!(all[0].text(NOTE), None);
    all[0].exchange.allow(seat);
    everyone(&mut all);
    assert_eq!(all[0].exchange.troubles(), []);
    same(&all);
}

#[test]
fn an_attachment_goes_before_the_note_and_comes_after_it() {
    let (folder, mut all) = team(1);
    let space = all[0].space;
    let id = all[0].attach(NOTE, "plan");
    assert!(all[0].exchange.has_file(id) && all[0].has_all_files());
    // It is there as the same bytes, and nothing in clear.
    all[0].sync();
    let at =
        |id: Id| Path::new("spaces").join(format!("{space}/att/{}/{id}", &id.to_string()[..2]));
    let there = folder.0.borrow().files.get(&at(id)).cloned().unwrap();
    assert_eq!(all[0].library.sealed(id, 4).unwrap(), there);
    assert!(!there.windows(4).any(|part| part == b"plan"));

    // Without it the note is there all the same, and who writes in it loses nothing.
    folder.0.borrow_mut().files.remove(&at(id));
    all[1].sync();
    assert_eq!(all[1].library.note(NOTE).unwrap().files.len(), 1);
    assert!(!all[1].exchange.has_file(id) && !all[1].has_all_files());
    all[1].write(NOTE, "one\n");
    all[1].sync();

    // Another one in its place is not taken, and not brought again and again.
    folder
        .0
        .borrow_mut()
        .files
        .insert(at(id), vec![7; there.len()]);
    all[1].sync();
    assert_eq!(all[1].exchange.troubles(), [Trouble::Spoiled(1)]);
    folder.0.borrow_mut().files.insert(at(id), there);
    all[1].again();
    everyone(&mut all);
    assert!(all.iter_mut().all(Computer::has_all_files));
    assert_eq!(all[1].exchange.troubles(), []);
    all[1].again();
    assert!(all[1].has_all_files());
    same(&all);
}

#[test]
fn one_that_was_lost_here_is_brought_again() {
    let (_, mut all) = team(1);
    let id = all[0].attach(NOTE, "plan");
    everyone(&mut all);
    let path = fastnotes_vault::attachment::path(&all[1].layout, &id.0);
    all[1].disk.0.borrow_mut().remove(&path).unwrap();
    assert!(!all[1].has_all_files());
    all[1].sync();
    assert!(all[1].has_all_files());
}

#[test]
fn who_sends_very_much_in_attachments_is_not_followed_without_asking() {
    let (_, mut all) = team(1);
    all[0].attach(NOTE, "plan");
    all[1].exchange.brought.0 = (1 << 30) - 1;
    everyone(&mut all);
    assert_eq!(all[1].exchange.troubles(), [Trouble::MuchFiles(4)]);
    assert!(!all[1].has_all_files());
    all[1].exchange.allow_files();
    everyone(&mut all);
    assert!(all[1].has_all_files());
    assert_eq!(all[1].exchange.brought, (0, 0));
}

#[test]
fn all_wanted_attachments_must_fit_before_any_are_brought() {
    let (_, mut all) = team(1);
    all[0].attach(NOTE, "plan");
    all[0].attach(NOTE, "file");
    all[1].exchange.brought.0 = (1 << 30) - 4;
    everyone(&mut all);
    assert_eq!(all[1].exchange.troubles(), [Trouble::MuchFiles(8)]);
    assert_eq!(all[1].exchange.lacking(), 2);
    all[1].exchange.allow_files();
    everyone(&mut all);
    assert!(all[1].has_all_files());
    assert_eq!(all[1].exchange.brought, (0, 0));
}

#[test]
fn many_attachments_go_in_several_trips() {
    let (_, mut all) = team(1);
    let big = |n: u8| (format!("{n}"), Zeroizing::new(vec![n; 20 << 20]));
    let files: Vec<_> = (0..4).map(big).collect();
    let one = &mut all[0];
    let env = (&SystemClock, &mut SystemRng);
    let added = one
        .exchange
        .add_files(&mut one.library, &files, env.0, env.1);
    let mut note = Note::new(0);
    note.files = added.unwrap();
    let ids: Vec<Id> = note.files.iter().map(|file| file.id).collect();
    one.save(Change::Put(NOTE, Object::Note(Box::new(note))));
    everyone(&mut all);
    for (n, id) in ids.iter().enumerate() {
        let one = &mut all[1];
        let bytes = one.exchange.read_file(&mut one.library, *id).unwrap();
        assert!(bytes.len() == 20 << 20 && bytes.iter().all(|b| usize::from(*b) == n));
    }
}

#[test]
fn a_file_where_a_folder_should_be_gets_another_name() {
    let (folder, mut all) = team(1);
    let place = Spot::Change(all[1].seat(), 1).path(all[1].space);
    let seat = place.ancestors().nth(2).unwrap().to_path_buf();
    let was: Vec<_> = {
        let inner = &mut *folder.0.borrow_mut();
        let below = inner.files.keys().filter(|path| path.starts_with(&seat));
        below.cloned().collect()
    };
    for path in was {
        folder.0.borrow_mut().files.remove(&path);
    }
    folder.0.borrow_mut().files.insert(seat.clone(), vec![1]);
    all[1].write(NOTE, "one\n");
    all[1].sync();
    assert!(all[1].exchange.is_uploaded());
    let moved = format!("{}.", seat.display()).replace('\\', "/");
    let bad = |name: &String| name.starts_with(&moved) && name.ends_with(".bad");
    assert!(folder.names().iter().any(bad));
}

#[test]
fn what_is_gone_from_the_folder_is_put_back() {
    let (folder, mut all) = team(2);
    for (one, text) in [(0, "one\n"), (1, "two\n"), (0, "three\n")] {
        all[one].write(NOTE, text);
        everyone(&mut all);
    }
    all[0].attach(NOTE, "plan");
    everyone(&mut all);
    let whole = folder.0.borrow().files.clone();

    // All of it, so everyone sees that something is missing.
    folder.0.borrow_mut().files.clear();
    all[2].sync();
    assert!(all[2].exchange.troubles().contains(&Trouble::Gone));
    all[2].exchange.repair();
    all[2].sync();
    let repair = all[2].exchange.repaired().unwrap();
    assert_eq!((repair.left(), repair.back()), (0, whole.len()));
    assert_eq!(folder.0.borrow().files, whole);
    all[2].sync();
    assert_eq!(all[2].exchange.troubles(), []);

    // What is there is not touched, unless the user says so.
    let paths: Vec<PathBuf> = whole.keys().cloned().collect();
    for path in &paths {
        folder.0.borrow_mut().files.insert(path.clone(), vec![7; 9]);
        all[1].exchange.repair();
        all[1].sync();
        let repair = all[1].exchange.repaired().unwrap();
        assert_eq!((repair.back(), repair.wrong()), (0, 1), "{path:?}");
        assert_eq!(folder.0.borrow().files[path], [7; 9]);
        all[1].exchange.replace_wrong();
        all[1].sync();
        let repair = all[1].exchange.repaired().unwrap();
        assert_eq!((repair.back(), repair.wrong()), (1, 0));
        assert_eq!(folder.0.borrow().files[path], whole[path]);
    }
    let bad = |name: &String| name.ends_with(".bad");
    assert_eq!(folder.names().into_iter().filter(bad).count(), paths.len());
}

#[test]
fn an_older_state_of_the_folder_is_noticed() {
    let (folder, mut all) = team(1);
    all[0].write(NOTE, "one\n");
    everyone(&mut all);
    let old = folder.0.borrow().files.clone();
    all[0].write(NOTE, "two\n");
    everyone(&mut all);
    folder.0.borrow_mut().files = old;
    for one in &mut all {
        one.sync();
        assert_eq!(one.exchange.troubles(), [Trouble::Gone]);
    }
    all[1].exchange.repair();
    everyone(&mut all);
    everyone(&mut all);
    assert_eq!(all[0].exchange.troubles(), []);
    assert_eq!(all[1].exchange.troubles(), []);
}

#[test]
fn what_is_damaged_here_is_not_put_there() {
    let (folder, mut all) = team(1);
    let id = all[0].attach(NOTE, "plan");
    everyone(&mut all);
    let path = fastnotes_vault::attachment::path(&all[1].layout, &id.0);
    all[1].disk.0.borrow_mut().remove(&path).unwrap();
    let there = |name: &String| name.contains("/att/");
    for name in folder.names().iter().filter(|name| there(name)) {
        folder.0.borrow_mut().files.remove(Path::new(name));
    }
    all[1].exchange.repair();
    all[1].sync();
    let repair = all[1].exchange.repaired().unwrap();
    assert_eq!((repair.left(), repair.back(), repair.lost()), (0, 0, 1));
    assert!(!folder.names().iter().any(there));
    all[0].exchange.repair();
    all[0].sync();
    assert_eq!(all[0].exchange.repaired().unwrap().back(), 1);
}

#[test]
fn a_repair_goes_on_whatever_fails() {
    for done in [false, true] {
        for at in (1..).step_by(step(3)) {
            let (folder, mut all) = team(1);
            all[0].write(NOTE, "one\n");
            all[0].attach(NOTE, "plan");
            everyone(&mut all);
            let whole = folder.0.borrow().files.clone();
            folder.0.borrow_mut().files.clear();
            all[1].exchange.repair();
            let steps = folder.0.borrow().steps;
            folder.0.borrow_mut().fail_at = Some((steps + at, done));
            all[1].sync();
            let failed = folder.0.borrow().steps >= steps + at;
            folder.0.borrow_mut().fail_at = None;
            all[1].sync();
            assert_eq!(all[1].exchange.repaired().unwrap().left(), 0);
            let mut inner = folder.0.borrow_mut();
            inner.files.retain(|path, _| path.extension().is_none());
            assert_eq!(inner.files, whole, "{at}");
            if !failed {
                break;
            }
        }
    }
}

/// Another vault for another seat of the same person.
fn anew(folder: &Folder, manager: &mut Computer, me: Id) -> Computer {
    let new = keys();
    let who = Admission {
        invite: Some(Id(rand())),
        ..admission(&new, Role::Editor, me, "陳")
    };
    let owner = manager.owner.take().unwrap();
    let (library, exchange) = (&mut manager.library, &mut manager.exchange);
    let done = exchange.admit(library, &owner, &who, &SystemClock, &mut SystemRng);
    done.unwrap();
    manager.owner = Some(owner);
    manager.sync();
    let files = list(&mut folder.clone(), manager.space).unwrap();
    Computer::new(folder, me, new, manager.space, &files)
}

impl Computer {
    fn take_over(&mut self, from: &mut Computer) -> Over {
        let there = (&from.exchange, &mut from.library);
        let (library, env) = (&mut self.library, (&SystemClock, &mut SystemRng));
        let taken = self.exchange.take_over(library, there, env.0, env.1);
        taken.unwrap()
    }
}

#[test]
fn what_was_made_but_never_sent_goes_to_another_seat() {
    let (folder, mut all) = team(1);
    all[1].write(NOTE, "one\n");
    everyone(&mut all);
    let mut old = all.pop().unwrap();
    // A file that only this vault has, and more that was written after it.
    old.write(NOTE, "one\ntwo\n");
    let made = Id([3; 16]);
    old.write(made, "made\n");
    let file = old.attach(made, "plan");
    let errand = old.exchange.errand(&mut old.library, false, Vec::new());
    let found = errand
        .unwrap()
        .unwrap()
        .run(&mut old.folder, &mut SystemRng);
    let env = (&SystemClock, &mut SystemRng);
    let taken = old.exchange.take(&mut old.library, found, env.0, env.1);
    taken.unwrap();
    assert!(old.exchange.send(&mut old.library, env.0, env.1).unwrap());
    assert_eq!(old.library.pending().count(), 0);
    old.write(NOTE, "one\ntwo\nthree\n");
    old.again();
    // Meanwhile someone else has changed it, too.
    all[0].write(NOTE, "zero\none\n");
    all[0].sync();

    let mut new = anew(&folder, &mut all[0], old.me);
    new.sync();
    assert_eq!(new.text(made), None);
    assert!(matches!(new.take_over(&mut old), Over::Done(_)));
    // As if it had stopped before anyone knew that it was done.
    new.again();
    assert!(matches!(new.take_over(&mut old), Over::Done(changed) if changed.is_empty()));
    assert_eq!(new.library.pending().count(), 2);
    new.sync();
    assert!(matches!(new.take_over(&mut old), Over::Done(changed) if changed.is_empty()));
    all.push(new);
    everyone(&mut all);
    same(&all);
    for one in &mut all {
        assert_eq!(one.text(NOTE), Some("zero\none\ntwo\nthree\n"));
        assert_eq!(one.text(made), Some("made\n"));
        assert!(one.exchange.has_file(file) && one.has_all_files());
        assert_eq!(one.exchange.troubles(), []);
        assert_eq!(one.library.pending().count(), 0);
    }
}

#[test]
fn another_file_of_the_seat_does_not_hide_the_one_that_belongs_there() {
    let (folder, mut all) = team(1);
    all[1].write(NOTE, "one\n");
    everyone(&mut all);
    let mut twin = all[1].copied();
    all[1].write(NOTE, "two\n");
    all[1].sync();
    all[0].sync();
    let (seat, space) = (all[1].seat(), all[1].space);
    let kept = all[0].exchange.received().last(seat).unwrap().clone();
    let first = folder.take(space, Spot::Change(seat, kept.number));
    twin.write(NOTE, "three\n");
    twin.sync();
    let other = folder.get(space, Spot::Change(seat, kept.number)).unwrap();
    let spot = || Spot::Fork(seat, kept.number, kept.hash);
    folder.put(space, spot(), &other);
    all[0].exchange.repair();
    all[0].sync();
    all[0].sync();
    assert!(folder.get(space, spot()) == Some(first));
}

#[test]
fn a_file_that_is_damaged_here_stops_neither_opening_nor_the_others() {
    let (_, mut all) = team(1);
    all[0].write(NOTE, "a\n\nb\n");
    everyone(&mut all);
    let seat = all[0].seat();
    let number = all[1].exchange.received().last(seat).unwrap().number;
    // What both changes were made from.
    let base = all[1].exchange.originals[&(seat, number)].id;
    let path = fastnotes_vault::attachment::path(&all[1].layout, &base.0);
    all[1].disk.0.borrow_mut().remove(&path).unwrap();
    all[1].write(NOTE, "A\n\nb\n");
    all[0].write(NOTE, "a\n\nB\n");
    all[0].sync();
    all[1].again();
    all[1].sync();
    all[1].again();
    assert_eq!(all[1].library.states(NOTE).len(), 2);
    everyone(&mut all);
    assert_eq!(all[0].text(NOTE), Some("A\n\nB\n"));

    // One of its own that did not go out yet.
    all[1].write(MINE, "x\n");
    assert!(all[1].trip());
    let seat = all[1].seat();
    let last = all[1].exchange.received().last(seat).unwrap().number;
    let own = all[1].exchange.originals[&(seat, last)].id;
    let path = fastnotes_vault::attachment::path(&all[1].layout, &own.0);
    all[1].disk.0.borrow_mut().remove(&path).unwrap();
    all[0].write(NOTE, "new\n");
    all[0].sync();
    for _ in 0..3 {
        all[1].trip();
    }
    assert_eq!(all[1].text(NOTE), Some("new\n"));
    assert_eq!(all[1].exchange.troubles(), [Trouble::Broken]);
}

/// Gives a note this many new attachments of one byte each.
fn attach_many(one: &mut Computer, id: Id, count: usize) {
    let files: Vec<_> = (0..count)
        .map(|n| (n.to_string(), Zeroizing::new(vec![0])))
        .collect();
    let env = (&SystemClock, &mut SystemRng);
    let added = one
        .exchange
        .add_files(&mut one.library, &files, env.0, env.1);
    let mut note = Note::new(0);
    note.title = "t".into();
    note.files = added.unwrap();
    one.save(Change::Put(id, Object::Note(Box::new(note))));
}

#[test]
fn versions_with_too_many_attachments_together_go_one_after_another() {
    let (_, mut all) = team(1);
    let notes = [Id([40; 16]), Id([41; 16]), Id([42; 16])];
    attach_many(&mut all[1], notes[0], MAX_PARTS / 2 + 1);
    attach_many(&mut all[1], notes[1], MAX_PARTS / 2 + 1);
    all[1].write(notes[2], "small\n");
    // And one that nobody would take from this seat.
    all[1].save(Change::Put(OWNER, person("me")));
    for _ in 0..3 {
        all[1].sync();
    }
    assert_eq!(all[1].library.pending().count(), 1);
    assert_eq!(all[1].exchange.troubles(), [Trouble::Unsent(OWNER)]);
    all[0].sync();
    for id in notes {
        assert!(all[0].library.note(id).is_some());
    }
}

/// Changes one byte of the own copy of an attachment.
fn damage(one: &mut Computer, id: Id) {
    let path = fastnotes_vault::attachment::path(&one.layout, &id.0);
    let file = one.disk.open(&path).unwrap();
    let at = one.disk.len(&file).unwrap() - 1;
    let mut byte = [0];
    one.disk.read_at(&file, at, &mut byte).unwrap();
    one.disk.write_at(&file, at, &[byte[0] ^ 1]).unwrap();
}

#[test]
fn an_attachment_that_is_damaged_here_does_not_go_to_the_folder() {
    // Also one that fills a whole trip.
    for len in [10, (32 << 20) + 1] {
        let (folder, mut all) = team(1);
        let file = ("a".to_string(), Zeroizing::new(vec![1; len]));
        let env = (&SystemClock, &mut SystemRng);
        let one = &mut all[0];
        let added = one
            .exchange
            .add_files(&mut one.library, &[file], env.0, env.1);
        let mut note = Note::new(0);
        note.title = "t".into();
        note.files = added.unwrap();
        let id = note.files[0].id;
        one.save(Change::Put(NOTE, Object::Note(Box::new(note))));
        damage(one, id);
        one.sync();
        assert!(one.exchange.is_uploaded() && one.library.pending().count() == 0);
        assert!(!folder.names().iter().any(|name| name.contains("/att/")));
        all[1].sync();
        assert!(all[1].library.note(NOTE).is_some());
    }
}

#[test]
fn an_agreement_to_much_is_only_for_what_was_wanted_then() {
    let (folder, mut all) = team(1);
    all[0].attach(NOTE, "plan");
    let gone = all[0].attach(Id([2; 16]), "gone");
    all[0].sync();
    let attached = all[0].exchange.files[&gone].attached.clone();
    folder.take(all[0].space, Spot::File(attached));
    all[1].exchange.brought.0 = (1 << 30) - 1;
    all[1].sync();
    assert!(all[1].exchange.troubles().contains(&Trouble::MuchFiles(8)));
    all[1].exchange.allow_files();
    all[1].sync();
    let troubles = all[1].exchange.troubles();
    assert_eq!(troubles, [Trouble::Absent(1)]);
    // Much more than was agreed to.
    all[0].attach(Id([3; 16]), "a much longer file than the one that is gone");
    all[0].sync();
    all[1].sync();
    all[1].sync();
    let asked = |t: &Trouble| matches!(t, Trouble::MuchFiles(_));
    assert!(all[1].exchange.troubles().iter().any(asked));
}

#[test]
fn a_check_that_is_under_way_is_not_begun_again() {
    let (_, mut all) = team(0);
    attach_many(&mut all[0], NOTE, 600);
    all[0].sync();
    all[0].exchange.repair();
    all[0].trip();
    let under_way = all[0].exchange.repaired().cloned().unwrap();
    assert!(under_way.left() > 0);
    all[0].exchange.repair();
    assert_eq!(all[0].exchange.repaired(), Some(&under_way));
}

#[test]
fn an_attachment_that_cannot_be_read_holds_back_what_names_it() {
    use fastnotes_vault::disk::Fault;
    let mut held = 0;
    for at in 0.. {
        let (folder, mut all) = team(1);
        let id = all[0].attach(NOTE, "plan");
        // It is made into a file to send, which the next trip takes there.
        all[0].trip();
        all[1].write(MINE, "from the other\n");
        all[1].sync();
        let one = &mut all[0];
        let attached = one.exchange.files[&id].attached.clone();
        one.disk.0.borrow_mut().fail_at(at, Fault::Once);
        let errand = one.exchange.errand(&mut one.library, false, Vec::new());
        let reached = one.disk.0.borrow().operations() > at;
        one.disk.0.borrow_mut().heal();
        if !reached {
            break;
        }
        let Ok(Some(errand)) = errand else {
            continue;
        };
        let file = |(spot, _): &(Spot, Vec<u8>)| *spot == Spot::File(attached.clone());
        let change = |(spot, _): &(Spot, Vec<u8>)| matches!(spot, Spot::Change(..));
        if errand.put.iter().any(file) {
            continue;
        }
        held += 1;
        assert!(!errand.put.iter().any(change), "{at}");
        assert!(errand.broken, "{at}");
        let found = errand.run(&mut one.folder, &mut SystemRng);
        let env = (&SystemClock, &mut SystemRng);
        one.exchange
            .take(&mut one.library, found, env.0, env.1)
            .unwrap();
        // The rest was done, and it says that something does not go out.
        assert_eq!(one.text(MINE), Some("from the other\n"), "{at}");
        assert!(one.exchange.troubles().contains(&Trouble::Broken), "{at}");
        assert!(!one.exchange.is_uploaded(), "{at}");
        assert!(!folder.names().iter().any(|name| name.contains("/att/")));
        let again = one.exchange.errand(&mut one.library, false, Vec::new());
        let again = again.unwrap().unwrap();
        let places: Vec<_> = again.put.iter().collect();
        let before = places.iter().position(|put| file(put)).unwrap();
        assert!(before < places.iter().position(|put| change(put)).unwrap());
        one.sync();
        assert_eq!(one.exchange.troubles(), []);
        everyone(&mut all);
        assert!(all[1].has_all_files(), "{at}");
    }
    assert!(held > 0);
}

#[test]
fn what_is_known_of_the_folder_stays_when_the_vault_is_read_again() {
    use fastnotes_vault::disk::Fault;
    let (folder, mut all) = team(3);
    let (space, seat) = (all[1].space, all[1].seat());
    let spot = Spot::Change(seat, all[1].exchange.received().next(seat));
    all[1].write(NOTE, "one\n");
    all[1].sync();
    all[2].sync();
    folder.take(space, spot);
    all[2].write(NOTE, "two\n");
    all[2].sync();
    all[0].sync();
    let gaps = all[0].exchange.gaps();
    assert!(!gaps.is_empty());
    let troubles = all[0].exchange.troubles();
    all[0].exchange.brought = (7, 100);
    all[3].write(Id([2; 16]), "three\n");
    all[3].sync();
    let one = &mut all[0];
    let errand = one.exchange.errand(&mut one.library, true, Vec::new());
    let found = errand
        .unwrap()
        .unwrap()
        .run(&mut one.folder, &mut SystemRng);
    one.disk.0.borrow_mut().fail_at(0, Fault::Once);
    let env = (&SystemClock, &mut SystemRng);
    assert!(one
        .exchange
        .take(&mut one.library, found, env.0, env.1)
        .is_err());
    assert_eq!(one.exchange.gaps(), gaps);
    assert_eq!(one.exchange.troubles(), troubles);
    assert_eq!(one.exchange.brought, (7, 100));
}

#[test]
fn what_was_made_and_not_sent_stops_no_seat_when_it_is_retired() {
    let (_, mut all) = team(1);
    let mut twin = all[1].copied();
    // It makes its first file, which is not in the folder yet.
    all[1].write(NOTE, "one\n");
    all[1].trip();
    assert!(!all[1].exchange.is_uploaded());
    for text in ["two\n", "three\n"] {
        twin.write(NOTE, text);
        twin.sync();
    }
    all[1].sync();
    all[1].sync();
    assert_eq!(all[1].exchange.troubles(), [Trouble::Copied]);
}
