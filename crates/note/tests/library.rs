//! A vault used the way the windows use it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::search::Query;
use fastnotes_note::library::*;
use fastnotes_note::*;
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
    Library::open(disk.clone(), (), layout(), unlocked, ME).unwrap()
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
    let mut library = Library::open(shared.clone(), (), layout(), unlocked, ME).unwrap();
    library.start_writing(false, &Fixed).unwrap();
    let mut rng = Seeded(2);
    for changes in changes {
        library.save(changes, &Fixed, &mut rng).unwrap();
    }
    library.save_mark().unwrap();
    let disk = shared.0.borrow().clone();
    disk
}

/// A disk two owners can look at.
#[derive(Clone)]
struct Shared(std::rc::Rc<std::cell::RefCell<MemDisk>>);

impl Shared {
    fn new(disk: MemDisk) -> Self {
        Shared(std::rc::Rc::new(std::cell::RefCell::new(disk)))
    }
}

macro_rules! forward {
    ($($name:ident($($arg:ident: $t:ty),*) -> $r:ty;)*) => {
        impl Disk for Shared {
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
    list(dir: &Path) -> Vec<std::path::PathBuf>;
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
        let mut library = Library::open(shared.clone(), (), layout(), unlocked, ME).unwrap();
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
