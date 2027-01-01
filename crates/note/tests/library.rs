//! A vault used the way the windows use it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use common::Shared;
use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::search::Query;
use fastnotes_note::library::*;
use fastnotes_note::*;
use fastnotes_vault::backup::{back_up, folder, lists, Attachments, Backup, Source};
use fastnotes_vault::disk::{Disk, Fault, MemDisk};
use fastnotes_vault::env::{Clock, CountingRng, Rng};
use fastnotes_vault::header::new_team;
use fastnotes_vault::open::{create, open, Layout, MarkCheck};
use fastnotes_vault::segment::{Record, RecordKind};
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::NoteKind;

const NOW: u64 = 1_767_225_600_000;
const ME: Id = Id([9; 16]);

struct Fixed;
impl Clock for Fixed {
    fn now_ms(&self) -> u64 {
        NOW
    }
}

/// A computer whose time is more than a year behind.
struct Early;
impl Clock for Early {
    fn now_ms(&self) -> u64 {
        NOW - 400 * 24 * 3600 * 1000
    }
}

struct Seeded(u64);
impl Rng for Seeded {
    fn fill(&mut self, out: &mut [u8]) -> fastnotes_vault::Result<()> {
        for byte in out {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            *byte = (self.0 >> 33) as u8;
        }
        Ok(())
    }
}

fn layout() -> Layout {
    let vault = new_team(&mut CountingRng(0)).unwrap().header.vault();
    Layout::new(Path::new("vault"), Path::new("anchors"), &vault)
}

fn new_vault() -> MemDisk {
    let mut disk = MemDisk::default();
    let unlocked = new_team(&mut CountingRng(0)).unwrap();
    create(&mut disk, &layout(), &unlocked, NOW, &mut Seeded(1)).unwrap();
    disk
}

fn read(disk: &MemDisk) -> Library<MemDisk> {
    // The same bytes make the same keys.
    let unlocked = new_team(&mut CountingRng(0)).unwrap();
    Library::open(disk.clone(), (), layout(), unlocked, Personal::new(ME)).unwrap()
}

fn note(title: &str, text: &str) -> Object {
    let mut note = Note::new(NOW);
    note.title = title.into();
    note.text = text.into();
    Object::Note(Box::new(note))
}

fn words<D: Disk>(library: &Library<D>, text: &str) -> Vec<Id> {
    let query = Query {
        text: text.into(),
        ..Query::default()
    };
    let hits = library.search(&query, 10).hits;
    hits.iter().map(|hit| hit.id).collect()
}

const A: Id = Id([1; 16]);
const B: Id = Id([2; 16]);
const TAG: Id = Id([3; 16]);
const FILE: Id = Id([4; 16]);

/// Shares its disk with the test, which looks at it after the library is gone.
fn saved(changes: Vec<Vec<Change>>) -> MemDisk {
    let shared = Shared::new(new_vault());
    let unlocked = new_team(&mut CountingRng(0)).unwrap();
    let mut library =
        Library::open(shared.clone(), (), layout(), unlocked, Personal::new(ME)).unwrap();
    library.start_writing(false, &Fixed).unwrap();
    let mut rng = Seeded(2);
    for changes in changes {
        library.save(changes, &Fixed, &mut rng).unwrap();
    }
    library.save_mark().unwrap();
    let disk = shared.0.borrow().clone();
    disk
}

#[test]
fn what_is_saved_is_found_again() {
    let text = format!("看 [[n:{A}]] #[t:{TAG}]\n- [ ] 寄出報告 @[n:{ME}] due:2025-12-01\n");
    let disk = saved(vec![
        vec![
            Change::Put(A, note("系統升級", "时程已定")),
            Change::Put(B, note("週會", &text)),
            Change::Put(
                TAG,
                Object::Tag {
                    name: "ＡＢ".into(),
                },
            ),
        ],
        vec![Change::Put(A, note("系統升級", "時程延後"))],
    ]);
    let library = read(&disk);
    assert_eq!(library.findings().mark, MarkCheck::Same);
    assert_eq!(library.unreadable(), []);
    assert_eq!(library.note(A).unwrap().text, "時程延後");
    assert_eq!(words(&library, "时程"), [A]);
    assert_eq!(words(&library, "已定"), []);
    assert_eq!(library.linked_from(A), [B]);
    assert_eq!(library.titled(" 系统升级 "), [A]);
    assert_eq!(library.tag("ab"), Some(TAG));
    for query in [
        Query {
            tags: vec![TAG],
            ..Query::default()
        },
        Query {
            people: vec![ME],
            ..Query::default()
        },
    ] {
        assert_eq!(library.search(&query, 10).hits[0].id, B);
    }
    let today = Date::new(2026, 1, 1).unwrap();
    assert!(library.work().state(B, 0, today).is_some());
}

#[test]
fn deleted_notes_are_gone_everywhere() {
    let link = format!("[[n:{A}]]");
    let disk = saved(vec![
        vec![
            Change::Put(A, note("甲", "內容")),
            Change::Put(B, note("乙", &link)),
        ],
        vec![Change::Delete(B)],
        // Twice in one transaction: the last one counts.
        vec![Change::Delete(A), Change::Put(A, note("丙", "內容"))],
    ]);
    let library = read(&disk);
    assert!(library.object(B).is_none());
    assert_eq!(library.linked_from(A), []);
    assert_eq!(library.titled("甲"), []);
    assert_eq!(library.titled("丙"), [A]);
    assert_eq!(library.objects().count(), 1);
}

/// Whichever operation fails, what is shown is what is stored, and trying
/// again saves it.
#[test]
fn a_failed_save_changes_nothing_shown() {
    let mut failed = 0;
    for at in 0.. {
        let shared = Shared::new(new_vault());
        let unlocked = new_team(&mut CountingRng(0)).unwrap();
        let mut library =
            Library::open(shared.clone(), (), layout(), unlocked, Personal::new(ME)).unwrap();
        library.start_writing(false, &Fixed).unwrap();
        let mut rng = Seeded(3);
        let first = vec![Change::Put(A, note("甲", "舊的"))];
        library.save(first, &Fixed, &mut rng).unwrap();
        let change = vec![Change::Put(A, note("甲", "新的"))];
        shared.0.borrow_mut().fail_at(at, Fault::Once);
        let result = library.save(change.clone(), &Fixed, &mut rng);
        shared.0.borrow_mut().heal();
        if result.is_ok() {
            break;
        }
        failed += 1;
        assert_eq!(library.note(A).unwrap().text, "舊的");
        assert_eq!(words(&library, "新的"), []);
        library.save(change, &Fixed, &mut rng).unwrap();
        assert_eq!(read(&shared.0.borrow()).note(A).unwrap().text, "新的");
    }
    assert!(failed > 1);
}

#[test]
fn files_named_only_in_the_text_are_kept() {
    let text = format!("![圖](a:{FILE})");
    let mut disk = saved(vec![vec![Change::Put(A, note("甲", &text))]]);
    let unlocked = new_team(&mut CountingRng(0)).unwrap();
    let opened = open(&mut disk, &layout(), &unlocked).unwrap();
    assert_eq!(opened.objects[&A.0].attachments, [FILE.0]);
}

#[test]
fn unreadable_objects_are_reported_and_kept() {
    let mut disk = new_vault();
    let unlocked = new_team(&mut CountingRng(0)).unwrap();
    let mut opened = open(&mut disk, &layout(), &unlocked).unwrap();
    let mut writer = opened
        .start_writing(&mut disk, &layout(), &unlocked, false, NOW)
        .unwrap();
    let record = Record {
        kind: RecordKind::Put,
        object: A.0,
        object_generation: 7,
        time_ms: NOW,
        version: None,
        attachments: Vec::new(),
        content: b"from a later version".to_vec().into(),
    };
    writer
        .commit(&mut disk, &unlocked.key, &[record], &Fixed, &mut Seeded(4))
        .unwrap();
    let mut library = read(&disk);
    assert_eq!(library.unreadable(), [A]);
    assert!(library.object(A).is_none());
    library.start_writing(false, &Fixed).unwrap();
    for change in [Change::Put(A, note("新的", "")), Change::Delete(A)] {
        let refused = library.save(vec![change], &Fixed, &mut Seeded(5));
        assert!(matches!(refused, Err(SaveError::Store(_))));
    }
    assert_eq!(library.unreadable(), [A]);
}

#[test]
fn nothing_is_saved_unasked_or_beyond_limits() {
    let mut library = read(&new_vault());
    let mut rng = Seeded(5);
    let put = |object| vec![Change::Put(A, object)];
    assert_eq!(
        library.save(put(note("甲", "")), &Fixed, &mut rng),
        Err(SaveError::Store(Error::new(ErrorKind::ReadOnly)))
    );
    library.start_writing(false, &Fixed).unwrap();
    let deep = format!("{}- 深", "  ".repeat(40));
    assert!(matches!(
        library.save(put(note("甲", &deep)), &Fixed, &mut rng),
        Err(SaveError::Syntax(_))
    ));
    let long = "長".repeat(MAX_NAME);
    assert_eq!(
        library.save(put(note(&long, "")), &Fixed, &mut rng),
        Err(SaveError::TooLong)
    );
    assert_eq!(library.objects().count(), 0);
    let mut project = Note::new(NOW);
    project.kind = NoteKind::Project { major: false };
    library
        .save(put(Object::Note(Box::new(project))), &Fixed, &mut rng)
        .unwrap();
    let query = Query {
        kinds: vec![kind_number(&NoteKind::Project { major: true })],
        ..Query::default()
    };
    assert_eq!(library.search(&query, 10).total, 1);
}

fn never() -> bool {
    false
}

/// A vault whose one note was written again and again, with this many bytes each time.
fn worn(shared: &Shared, bytes: usize) -> Library<Shared> {
    let unlocked = new_team(&mut CountingRng(0)).unwrap();
    let shelf = Personal::new(ME);
    let mut library = Library::open(shared.clone(), (), layout(), unlocked, shelf).unwrap();
    library.start_writing(false, &Fixed).unwrap();
    for turn in 0..8 {
        let text = format!("{turn}{}", "x".repeat(bytes));
        let change = vec![Change::Put(A, note("甲", &text))];
        library
            .save(change, &Fixed, &mut Seeded(50 + turn))
            .unwrap();
    }
    library
}

#[test]
fn a_vault_that_is_compacted_goes_on() {
    let shared = Shared::new(new_vault());
    let mut library = worn(&shared, 600 << 10);
    let mut rng = Seeded(70);
    let cancelled = library.compact(&Fixed, &mut rng, &|| true);
    assert_eq!(cancelled.unwrap_err().kind, ErrorKind::Cancelled);
    let change = vec![Change::Put(B, note("乙", "中間"))];
    library.save(change, &Fixed, &mut rng).unwrap();
    assert!(library.compact(&Fixed, &mut rng, &never).unwrap());
    assert!(!library.compact(&Fixed, &mut rng, &never).unwrap());
    let change = vec![Change::Put(B, note("乙", "之後"))];
    library.save(change, &Fixed, &mut rng).unwrap();
    library.save_mark().unwrap();
    // One of the versions of those five minutes is left.
    assert_eq!(library.older(A).unwrap().0.len(), 1);
    drop(library);

    let mut again = read(&shared.0.borrow());
    assert!(!again.needs_confirmation());
    assert!(again.note(A).unwrap().text.starts_with('7'));
    assert_eq!(again.note(B).unwrap().text, "之後");
    again.start_writing(false, &Fixed).unwrap();
}

#[test]
fn compacting_that_fails_loses_nothing() {
    let shared = Shared::new(new_vault());
    drop(worn(&shared, 600 << 10));
    let disk = shared.0.borrow().clone();
    // The vault below is tested with every one; this is about what the notes make of it.
    let attempt = |at: Option<u64>| {
        let shared = Shared::new(disk.clone());
        let unlocked = new_team(&mut CountingRng(0)).unwrap();
        let shelf = Personal::new(ME);
        let mut library = Library::open(shared.clone(), (), layout(), unlocked, shelf).unwrap();
        library.start_writing(false, &Fixed).unwrap();
        let none = at.is_none();
        let at = at.unwrap_or(u64::MAX);
        shared.0.borrow_mut().fail_at(at, Fault::Once);
        let result = library.compact(&Fixed, &mut Seeded(70), &never);
        let count = shared.0.borrow().operations();
        shared.0.borrow_mut().heal();
        assert_eq!(result.is_ok(), none);
        let unknown = result.is_err_and(|error| error.kind == ErrorKind::Unusable);
        let change = vec![Change::Put(B, note("乙", "之後"))];
        let saved = library.save(change, &Fixed, &mut Seeded(80));
        assert_eq!(saved.is_err(), unknown);
        drop(library);
        let again = read(&shared.0.borrow());
        assert!(again.note(A).unwrap().text.starts_with('7'));
        assert_eq!(again.note(B).is_some(), !unknown);
        (count, unknown)
    };
    let (count, _) = attempt(None);
    assert!(!attempt(Some(count / 3)).1);
    assert!(attempt(Some(count - 4)).1);
}

#[test]
fn files_go_only_when_no_version_names_them() {
    let shared = Shared::new(new_vault());
    let mut library = worn(&shared, 1);
    let mut rng = Seeded(70);
    let mut keep = |library: &mut Library<Shared>, bytes: &[u8]| {
        let mut bytes = bytes;
        library.keep_file("a", &mut bytes, &mut rng).unwrap()
    };
    let files = [&b"one"[..], b"two", b"three"].map(|bytes| keep(&mut library, bytes));
    let named = |file: &File| format!("[a](a:{})", file.id);
    let mut rng = Seeded(90);
    for text in [named(&files[0]), named(&files[1])] {
        let change = vec![Change::Put(B, note("乙", &text))];
        library.save(change, &Fixed, &mut rng).unwrap();
    }
    // The user may still save something with the last one.
    assert_eq!(library.put_files_aside(&Fixed).unwrap(), 0);
    drop(library);

    let unlocked = new_team(&mut CountingRng(0)).unwrap();
    let shelf = Personal::new(ME);
    let mut again = Library::open(shared.clone(), (), layout(), unlocked, shelf).unwrap();
    assert_eq!(again.put_files_aside(&Fixed).unwrap(), 0);
    again.start_writing(false, &Fixed).unwrap();
    assert_eq!(again.put_files_aside(&Early).unwrap(), 0);
    assert_eq!(again.put_files_aside(&Fixed).unwrap(), 1);
    assert_eq!(&*again.read_file(&files[0]).unwrap(), b"one");
    assert_eq!(&*again.read_file(&files[1]).unwrap(), b"two");
    assert!(again.read_file(&files[2]).is_err());
    let trash = layout().attachments.join("trash");
    let left = || shared.0.borrow_mut().list(&trash).unwrap().len();
    again.drop_files(NOW, &Fixed).unwrap();
    assert_eq!(left(), 1);
    again.drop_files(NOW + 1, &Fixed).unwrap();
    assert_eq!(left(), 0);
}

#[test]
fn what_is_purged_leaves_nothing() {
    let shared = Shared::new(new_vault());
    let mut library = worn(&shared, 1);
    let mut rng = Seeded(70);
    let secret = library.keep_file("a", &mut &b"one"[..], &mut rng).unwrap();
    let both = library.keep_file("b", &mut &b"two"[..], &mut rng).unwrap();
    let text = format!("[a](a:{}) [b](a:{})", secret.id, both.id);
    let other = format!("[b](a:{})", both.id);
    let put = |id, text: &str| vec![Change::Put(id, note("乙", text))];
    library.save(put(B, &text), &Fixed, &mut rng).unwrap();
    library.save(put(A, "舊的"), &Fixed, &mut rng).unwrap();
    library.save(put(A, &other), &Fixed, &mut rng).unwrap();
    let there = library.purge(&[B], &Fixed, &mut rng);
    assert_eq!(there.unwrap_err().kind, ErrorKind::NotFound);
    let delete = vec![Change::Delete(B)];
    library.save(delete, &Fixed, &mut rng).unwrap();
    assert_eq!(library.deleted().unwrap().0.len(), 1);

    // Another program holds one of the files, but not for long.
    let count = {
        let shared = Shared::new(shared.0.borrow().clone());
        let unlocked = new_team(&mut CountingRng(0)).unwrap();
        let shelf = Personal::new(ME);
        let mut library = Library::open(shared.clone(), (), layout(), unlocked, shelf).unwrap();
        library.start_writing(false, &Fixed).unwrap();
        shared.0.borrow_mut().fail_at(u64::MAX, Fault::Once);
        library.purge(&[B], &Fixed, &mut Seeded(80)).unwrap();
        let count = shared.0.borrow().operations();
        count
    };
    let mut held = 0;
    for back in 1..12 {
        let shared = Shared::new(shared.0.borrow().clone());
        let unlocked = new_team(&mut CountingRng(0)).unwrap();
        let shelf = Personal::new(ME);
        let mut library = Library::open(shared.clone(), (), layout(), unlocked, shelf).unwrap();
        library.start_writing(false, &Fixed).unwrap();
        shared.0.borrow_mut().fail_at(count - back, Fault::Once);
        let left = library.purge(&[B], &Fixed, &mut Seeded(80));
        shared.0.borrow_mut().heal();
        if left == Ok(1) {
            held += 1;
            library.compact(&Fixed, &mut rng, &never).unwrap();
            assert!(library.read_file(&secret).is_err());
            assert_eq!(shared.0.borrow_mut().list(&layout().live).unwrap().len(), 2);
        }
    }
    assert!(held > 0);

    assert_eq!(library.purge(&[B], &Fixed, &mut rng).unwrap(), 0);
    assert!(library.deleted().unwrap().0.is_empty());
    assert!(library.older(B).unwrap().0.is_empty());
    assert!(library.read_file(&secret).is_err());
    assert_eq!(&*library.read_file(&both).unwrap(), b"two");
    assert_eq!(library.note(A).unwrap().text, other);
    library.save(put(A, "之後"), &Fixed, &mut rng).unwrap();
    drop(library);
    let mut again = read(&shared.0.borrow());
    assert!(again.deleted().unwrap().0.is_empty());
    assert_eq!(again.note(A).unwrap().text, "之後");
}

#[test]
fn a_purge_that_fails_anywhere_loses_nothing_saved_after_it() {
    let shared = Shared::new(new_vault());
    let open_on = |shared: &Shared| {
        let unlocked = new_team(&mut CountingRng(0)).unwrap();
        let shelf = Personal::new(ME);
        let mut library = Library::open(shared.clone(), (), layout(), unlocked, shelf).unwrap();
        library.start_writing(false, &Fixed).unwrap();
        library
    };
    let mut rng = Seeded(90);
    let mut library = open_on(&shared);
    let secret = library.keep_file("a", &mut &b"one"[..], &mut rng).unwrap();
    let text = format!("[a](a:{})", secret.id);
    for (id, text) in [(B, text.as_str()), (A, "舊的")] {
        let put = vec![Change::Put(id, note("乙", text))];
        library.save(put, &Fixed, &mut rng).unwrap();
    }
    let delete = vec![Change::Delete(B)];
    library.save(delete, &Fixed, &mut rng).unwrap();
    library.save_mark().unwrap();
    drop(library);
    let start = shared.0.borrow().clone();

    let (mut as_before, mut unusable) = (0, 0);
    for n in 0.. {
        let shared = Shared::new(start.clone());
        let mut library = open_on(&shared);
        shared.0.borrow_mut().fail_at(n, Fault::Once);
        let purged = library.purge(&[B], &Fixed, &mut Seeded(91));
        let reached = shared.0.borrow().operations() > n;
        shared.0.borrow_mut().heal();
        let after = vec![Change::Put(A, note("乙", "之後"))];
        match purged {
            Err(error) if error.kind == ErrorKind::Unusable => {
                unusable += 1;
                assert!(library.save(after, &Fixed, &mut rng).is_err(), "{n}");
            }
            result => {
                as_before += usize::from(result.is_err());
                library.save(after, &Fixed, &mut rng).unwrap();
                drop(library);
                assert_eq!(
                    read(&shared.0.borrow()).note(A).unwrap().text,
                    "之後",
                    "{n}"
                );
            }
        }
        let mut library = open_on(&shared);
        let findings = library.findings();
        assert!(
            findings.read_only.is_empty() && !findings.history_incomplete,
            "{n}"
        );
        let last = vec![Change::Put(A, note("乙", "最後"))];
        library.save(last, &Fixed, &mut rng).unwrap();
        drop(library);
        let mut library = open_on(&shared);
        assert_eq!(library.note(A).unwrap().text, "最後", "{n}");
        // Where the purge took, its file goes with the next tidying.
        if library.deleted().unwrap().0.is_empty() {
            library.put_files_aside(&Fixed).unwrap();
            library.drop_files(NOW + 1, &Fixed).unwrap();
            assert!(library.read_file(&secret).is_err(), "{n}");
            let mut disk = shared.0.borrow().clone();
            let trash = disk.list(&layout().attachments.join("trash")).unwrap();
            assert!(trash.is_empty(), "{n}");
        }
        if !reached {
            break;
        }
    }
    assert!(as_before > 0 && unusable > 4, "{as_before} {unusable}");
}

/// Which folder cannot be synced for a while.
#[derive(Clone, Copy)]
enum Block {
    Root,
    Attachments,
}

struct Unsynced(Shared, Rc<Cell<Option<Block>>>);

impl Disk for Unsynced {
    type File = <MemDisk as Disk>::File;
    type Lock = ();

    fn lock(&mut self, path: &Path) -> fastnotes_vault::Result<()> {
        self.0.lock(path)
    }
    fn create_new(&mut self, path: &Path) -> fastnotes_vault::Result<Self::File> {
        self.0.create_new(path)
    }
    fn open(&mut self, path: &Path) -> fastnotes_vault::Result<Self::File> {
        self.0.open(path)
    }
    fn read_at(
        &mut self,
        f: &Self::File,
        at: u64,
        out: &mut [u8],
    ) -> fastnotes_vault::Result<usize> {
        self.0.read_at(f, at, out)
    }
    fn write_at(&mut self, f: &Self::File, at: u64, data: &[u8]) -> fastnotes_vault::Result<()> {
        self.0.write_at(f, at, data)
    }
    fn len(&mut self, f: &Self::File) -> fastnotes_vault::Result<u64> {
        self.0.len(f)
    }
    fn sync_file(&mut self, f: &Self::File) -> fastnotes_vault::Result<()> {
        self.0.sync_file(f)
    }
    fn sync_dir(&mut self, dir: &Path) -> fastnotes_vault::Result<()> {
        let blocked = match self.1.get() {
            Some(Block::Root) => dir == layout().root,
            Some(Block::Attachments) => dir.starts_with(&layout().attachments),
            None => false,
        };
        if blocked {
            return Err(ErrorKind::Io.into());
        }
        self.0.sync_dir(dir)
    }
    fn rename(&mut self, from: &Path, to: &Path) -> fastnotes_vault::Result<()> {
        self.0.rename(from, to)
    }
    fn remove(&mut self, path: &Path) -> fastnotes_vault::Result<()> {
        self.0.remove(path)
    }
    fn create_dir(&mut self, dir: &Path) -> fastnotes_vault::Result<()> {
        self.0.create_dir(dir)
    }
    fn list(&mut self, dir: &Path) -> fastnotes_vault::Result<Vec<std::path::PathBuf>> {
        self.0.list(dir)
    }
}

#[test]
fn what_was_removed_and_not_synced_is_let_go_once_the_folder_is() {
    let unsynced = Rc::new(Cell::new(None));
    let disk = Unsynced(Shared::new(new_vault()), unsynced.clone());
    let unlocked = new_team(&mut CountingRng(0)).unwrap();
    let mut library = Library::open(disk, (), layout(), unlocked, Personal::new(ME)).unwrap();
    library.start_writing(false, &Fixed).unwrap();
    let mut rng = Seeded(2);
    let file = library.keep_file("a", &mut &b"one"[..], &mut rng).unwrap();
    let text = format!("[a](a:{})", file.id);
    for (id, text) in [(A, ""), (B, text.as_str()), (TAG, "")] {
        let put = vec![Change::Put(id, note("甲", text))];
        library.save(put, &Fixed, &mut rng).unwrap();
        library
            .save(vec![Change::Delete(id)], &Fixed, &mut rng)
            .unwrap();
    }
    unsynced.set(Some(Block::Attachments));
    assert_eq!(library.purge(&[B], &Fixed, &mut rng).unwrap(), 1);
    library.compact(&Fixed, &mut rng, &never).unwrap();
    assert_eq!(library.purge(&[A], &Fixed, &mut rng).unwrap(), 1);
    unsynced.set(None);
    library.compact(&Fixed, &mut rng, &never).unwrap();
    assert_eq!(library.purge(&[TAG], &Fixed, &mut rng).unwrap(), 0);
}

#[test]
fn the_name_of_the_first_attachment_folder_must_last() {
    let unsynced = Rc::new(Cell::new(None));
    let disk = Unsynced(Shared::new(new_vault()), unsynced.clone());
    let unlocked = new_team(&mut CountingRng(0)).unwrap();
    let mut library = Library::open(disk, (), layout(), unlocked, Personal::new(ME)).unwrap();
    library.start_writing(false, &Fixed).unwrap();
    unsynced.set(Some(Block::Root));
    let kept = library.keep_file("a", &mut &b"one"[..], &mut Seeded(2));
    assert_eq!(kept.unwrap_err().kind, ErrorKind::Io);
    let shared = library.put_sealed(FILE, b"already sealed");
    assert_eq!(shared.unwrap_err().kind, ErrorKind::Io);
    unsynced.set(None);
    library.put_sealed(FILE, b"already sealed").unwrap();
}

#[test]
fn a_purge_retry_does_not_remove_a_file_brought_back_from_backup() {
    let unsynced = Rc::new(Cell::new(None));
    let mut shared = Shared::new(new_vault());
    let disk = Unsynced(shared.clone(), unsynced.clone());
    let unlocked = new_team(&mut CountingRng(0)).unwrap();
    let mut library = Library::open(disk, (), layout(), unlocked, Personal::new(ME)).unwrap();
    library.start_writing(false, &Fixed).unwrap();
    let mut rng = Seeded(2);
    let file = library.keep_file("a", &mut &b"one"[..], &mut rng).unwrap();
    let text = format!("[a](a:{})", file.id);
    let put = |id| vec![Change::Put(id, note("甲", &text))];
    library.save(put(B), &Fixed, &mut rng).unwrap();
    library.save_mark().unwrap();
    let (layout, unlocked) = library.source();
    let known = Attachments {
        needed: [file.id.0].into_iter().collect(),
        ..Attachments::default()
    };
    let source = Source {
        layout: &layout,
        unlocked: &unlocked,
        attachments: &known,
    };
    let place = Path::new("daily");
    let made = back_up(&mut shared, place, &source, &[], 20260101, NOW, false).unwrap();
    assert_eq!(made.damaged, 0);
    let dir = folder(place, &unlocked.header.vault());
    let list = lists(&mut shared, &dir).unwrap().remove(0);
    let backup = Backup::read(&mut shared, &list).unwrap();
    backup.verify(&unlocked).unwrap();
    let mut from = shared.0.borrow().clone();

    library
        .save(vec![Change::Delete(B)], &Fixed, &mut rng)
        .unwrap();
    unsynced.set(Some(Block::Attachments));
    assert_eq!(library.purge(&[B], &Fixed, &mut rng).unwrap(), 1);
    unsynced.set(None);
    library
        .take_file((&backup, 0), (&mut from, &dir), file.id)
        .unwrap();
    // The file is needed even before the new reference is committed.
    assert!(!library.compact(&Fixed, &mut rng, &never).unwrap());
    assert_eq!(*library.read_file(&file).unwrap(), b"one");
    library.save(put(A), &Fixed, &mut rng).unwrap();
    library.compact(&Fixed, &mut rng, &never).unwrap();
    drop(library);
    let mut reopened = read(&shared.0.borrow());
    assert_eq!(reopened.note(A).unwrap().text, text);
    assert_eq!(*reopened.read_file(&file).unwrap(), b"one");
}

#[test]
fn a_sensitive_note_is_not_part_of_the_work() {
    let text = format!("看 [[n:{A}]]\n- [ ] 約談 due:2026-01-02\n");
    let marked = |sensitive| match note("面談", &text) {
        Object::Note(mut note) => {
            note.sensitive = sensitive;
            Change::Put(B, Object::Note(note))
        }
        other => unreachable!("{other:?}"),
    };
    let tasks = |library: &Library<MemDisk>| {
        let notes = library.work().notes();
        notes.map(|note| note.tasks.len()).sum::<usize>()
    };
    let mut library = read(&saved(vec![vec![
        Change::Put(A, note("系統升級", "")),
        marked(true),
    ]]));
    assert_eq!(tasks(&library), 0);
    // It links to notes and is found as before.
    assert_eq!(library.links_of(B), [A]);
    assert_eq!(library.linked_from(A), [B]);
    assert_eq!(words(&library, "約談"), [B]);

    // Marking and unmarking count at once.
    library.start_writing(false, &Fixed).unwrap();
    let mut rng = Seeded(3);
    for (sensitive, seen) in [(false, 1), (true, 0), (false, 1)] {
        library
            .save(vec![marked(sensitive)], &Fixed, &mut rng)
            .unwrap();
        assert_eq!(tasks(&library), seen);
        assert_eq!(library.linked_from(A), [B]);
    }
    library.save(vec![marked(true)], &Fixed, &mut rng).unwrap();
    library
        .save(vec![Change::Delete(B)], &Fixed, &mut rng)
        .unwrap();
    assert_eq!(library.linked_from(A), []);
}

#[test]
fn a_history_that_cannot_all_be_read_is_not_said_to_be_whole() {
    let mut disk = saved(vec![vec![Change::Put(A, note("甲", "舊"))]]);
    let unlocked = new_team(&mut CountingRng(0)).unwrap();
    let mut opened = open(&mut disk, &layout(), &unlocked).unwrap();
    let mut writer = opened
        .start_writing(&mut disk, &layout(), &unlocked, false, NOW)
        .unwrap();
    let good = note("甲", "新").to_bytes().unwrap();
    for (generation, content) in [(7, b"from a later version".to_vec()), (8, good.to_vec())] {
        let record = Record {
            kind: RecordKind::Put,
            object: A.0,
            object_generation: generation,
            time_ms: NOW,
            version: None,
            attachments: Vec::new(),
            content: content.into(),
        };
        writer
            .commit(&mut disk, &unlocked.key, &[record], &Fixed, &mut Seeded(4))
            .unwrap();
    }
    let mut library = read(&disk);
    let (older, whole) = library.older(A).unwrap();
    assert_eq!((older.len(), whole), (1, false));
    // What is in it is not shown to whoever looks at a log.
    assert!(!format!("{older:?}").contains('舊'));
}

#[test]
fn what_is_written_out_for_a_log_has_nothing_of_the_content() {
    let object = Object::Template {
        name: "範本名稱".into(),
        text: "範本內文".into(),
    };
    let tag = Object::Tag {
        name: "標籤名稱".into(),
    };
    let changes = [Change::Put(A, object.clone()), Change::Put(B, tag.clone())];
    let file = File {
        id: FILE,
        len: 1,
        name: "檔名".into(),
    };
    let told = format!("{changes:?} {object:?} {tag:?} {file:?}");
    for word in ["範本", "標籤", "檔名"] {
        assert!(!told.contains(word), "{told}");
    }
}
