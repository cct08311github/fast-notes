//! Rescue starts with a closed, possibly unusable vault. Nothing in it is disposable.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use fastnotes_app::desk::Desk;
use fastnotes_app::place::{Notes, Place, Secret};
use fastnotes_core::id::Id;
use fastnotes_core::search::Query;
use fastnotes_note::library::Change;
use fastnotes_note::{Note, Object, Settings};
use fastnotes_vault::attachment::{self, CHUNK};
use fastnotes_vault::env::{SystemClock, SystemRng};
use fastnotes_vault::open::Layout;
use fastnotes_vault::segment::RECORDS_START;
use fastnotes_vault::ErrorKind;
use zeroize::Zeroizing;

const ORIGINAL: &str = "自造內容的原庫密碼一二三四";
const NEW: &str = "自造內容的新庫密碼四三二一";
const RESULT: &str = "FastNotes-救援-未驗證";
const TEXT: &str = "sample-sparrow-never-plaintext";
const A: Id = Id([1; 16]);
const B: Id = Id([2; 16]);
const C: Id = Id([3; 16]);
const TAG: Id = Id([4; 16]);

fn password(value: &str) -> Secret {
    Secret::Password(Zeroizing::new(value.to_owned()))
}

fn stop() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

fn fixture(name: &str) -> (PathBuf, Place, Notes, Secret) {
    let parent = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("rescue-{name}"));
    if parent.exists() {
        fs::remove_dir_all(&parent).unwrap();
    }
    let place = Place::new(&parent.join("source"), 256 << 20);
    let (mut notes, recovery) = place.create(ORIGINAL).unwrap();
    notes.mine.start_writing(false, &SystemClock).unwrap();
    (parent, place, notes, Secret::Recovery(recovery))
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut all = BTreeMap::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all.insert(path.clone(), Vec::new());
            all.extend(snapshot(&path));
        } else {
            all.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
    all
}

fn put(notes: &mut Notes, id: Id, text: &str) {
    let mut note = Note::new(12);
    note.text = text.into();
    notes
        .mine
        .save(
            vec![Change::Put(id, Object::Note(Box::new(note)))],
            &SystemClock,
            &mut SystemRng,
        )
        .unwrap();
}

/// The Checkpoint was made before the first session opened a new segment.
fn segments(root: &Path) -> (PathBuf, PathBuf) {
    let mut live: Vec<_> = fs::read_dir(root.join("vault/live"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(live.len(), 2);
    live.sort_by_key(|path| fs::metadata(path).unwrap().len());
    (live.remove(0), live.remove(0))
}

#[test]
fn rescue_after_a_lost_checkpoint_and_a_hole_never_changes_the_source() {
    let (parent, place, mut notes, recovery) = fixture("hole");
    let source = parent.join("source");
    put(&mut notes, A, "old");
    put(&mut notes, B, "this record is lost");
    put(&mut notes, A, TEXT);
    put(&mut notes, C, "deleted");
    notes
        .mine
        .save(vec![Change::Delete(C)], &SystemClock, &mut SystemRng)
        .unwrap();
    let original = notes.mine.header().vault();
    drop(notes);

    let (first, live) = segments(&source);
    fs::remove_file(first).unwrap();
    let mut bytes = fs::read(&live).unwrap();
    let mut at = RECORDS_START as usize;
    for _ in 0..2 {
        at += 40 + u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
    }
    bytes[at + 40] ^= 1;
    fs::write(live, bytes).unwrap();
    assert!(place.unlock(&recovery).is_err());
    fs::remove_file(source.join("vault/vault.lock")).unwrap();
    let before = snapshot(&source);
    let rescued = place.rescue(&parent, &recovery, NEW, stop()).unwrap();
    assert!(rescued.words().contains("未驗證"));
    assert!(rescued.words().contains(RESULT));
    assert_eq!(rescued.report.damaged_segments, 1);
    assert_eq!(snapshot(&source), before);

    let root = parent.join(RESULT);
    let again = place.rescued(&root).unwrap();
    assert!(again.is_rescue());
    assert!(again.unlock(&password(ORIGINAL)).is_err());
    let mut opened = again.unlock(&Secret::Recovery(rescued.key)).unwrap();
    assert_ne!(opened.mine.header().vault(), original);
    assert!(opened.mine.findings().read_only.is_empty());
    assert!(opened.mine.unreadable().is_empty());
    assert_eq!(opened.note(A).unwrap().text, TEXT);
    assert!(opened.note(B).is_none() && opened.note(C).is_none());
    let (past, whole) = opened.mine.older(A).unwrap();
    assert!(whole && past.len() == 1);
    assert!(matches!(&past[0].object, Object::Note(n) if n.text == "old"));
    assert_eq!(opened.mine.deleted().unwrap().0[0].id, C);
    let query = Query {
        text: TEXT.into(),
        ..Query::default()
    };
    assert_eq!(opened.mine.search(&query, 2).hits[0].id, A);
    let desk = Desk::new(opened, SystemClock, SystemRng, 0);
    assert!(desk.warning().unwrap().contains("未驗證"));
    drop(desk);
    let read = again.unlock(&password(NEW)).unwrap();
    assert_eq!(read.note(A).unwrap().text, TEXT);
    for bytes in snapshot(&root).values() {
        for plain in [TEXT, NEW, ORIGINAL, "未驗證"] {
            assert!(!bytes.windows(plain.len()).any(|s| s == plain.as_bytes()));
        }
    }
    assert_eq!(snapshot(&source), before);
}

#[test]
fn rescue_preserves_ids_and_reencrypts_only_readable_files() {
    let (parent, place, mut notes, _) = fixture("files");
    let source = parent.join("source");
    let layout = Layout::new(
        &source.join("vault"),
        &source.join("anchors"),
        &notes.mine.header().vault(),
    );
    let data = vec![17; CHUNK + 91];
    let mut keep = |name: &str| {
        notes
            .mine
            .keep_file(name, &mut data.as_slice(), &mut SystemRng)
            .unwrap()
    };
    let good = keep("good.bin");
    let bad = keep("lost.bin");
    let inline = keep("inline.bin");
    let mut note = Note::new(123);
    note.sensitive = true;
    note.tags.push(TAG);
    note.files = vec![good.clone(), bad.clone()];
    note.text = format!("![圖](a:{})", inline.id);
    let tag = Object::Tag { name: "tag".into() };
    notes
        .mine
        .save(
            vec![Change::Put(TAG, tag.clone()), Change::Put(A, Object::Note(Box::new(note.clone())))],
            &SystemClock,
            &mut SystemRng,
        )
        .unwrap();
    notes
        .mine
        .set(
            Settings { backups: "do-not-follow".into() },
            &SystemClock,
            &mut SystemRng,
        )
        .unwrap();
    let changed = notes.mine.changed_ms(A);
    drop(notes);
    let wrong = attachment::path(&layout, &bad.id.0);
    let mut bytes = fs::read(&wrong).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(wrong, bytes).unwrap();
    let before = snapshot(&source);
    let rescued = place.rescue(&parent, &password(ORIGINAL), NEW, stop()).unwrap();
    assert_eq!(rescued.report.files, 2);
    assert_eq!(rescued.report.missing_files, 1);
    let mut library = rescued.place.unlock(&password(NEW)).unwrap().mine;
    assert_eq!(library.settings(), Settings::default());
    assert_eq!(library.note(A), Some(&note));
    assert_eq!(library.object(TAG), Some(&tag));
    assert_eq!(library.changed_ms(A), changed);
    assert_eq!(library.read_file(&good).unwrap().as_slice(), data);
    assert_eq!(library.read_file(&inline).unwrap().as_slice(), data);
    assert!(library.read_file(&bad).is_err());
    let to = Layout::new(
        &parent.join(RESULT).join("vault"),
        &parent.join(RESULT).join("anchors"),
        &library.header().vault(),
    );
    assert!(!attachment::path(&to, &bad.id.0).exists());
    assert_ne!(
        fs::read(attachment::path(&layout, &good.id.0)).unwrap(),
        fs::read(attachment::path(&to, &good.id.0)).unwrap()
    );
    assert_eq!(snapshot(&source), before);
}

#[test]
fn rescue_uses_the_outside_header_and_never_touches_a_conflicting_destination() {
    let (parent, place, mut notes, recovery) = fixture("safety");
    let source = parent.join("source");
    put(&mut notes, A, TEXT);
    let locked = place.rescue(&parent, &recovery, NEW, stop()).err().unwrap();
    assert_eq!(locked.kind, ErrorKind::Locked);
    drop(notes);
    for name in ["vault.hdr", "vault.hdr2"] {
        fs::write(source.join("vault").join(name), b"broken").unwrap();
    }
    let before = snapshot(&source);
    let dest = parent.join(RESULT);
    let cancelled = Arc::new(AtomicBool::new(true));
    let failed = place.rescue(&parent, &recovery, NEW, cancelled);
    assert_eq!(failed.err().unwrap().kind, ErrorKind::Cancelled);
    assert!(place.rescue(&parent, &password(NEW), NEW, stop()).is_err());
    assert!(place.rescue(&source, &recovery, NEW, stop()).is_err());
    assert!(place.rescue(&source.join("vault"), &recovery, NEW, stop()).is_err());
    assert!(!dest.exists());
    fs::create_dir(&dest).unwrap();
    assert!(place.rescued(&dest).is_err());
    let occupied = place.rescue(&parent, &recovery, NEW, stop()).err().unwrap();
    assert_eq!(occupied.kind, ErrorKind::Exists);
    fs::write(dest.join("keep"), b"leave this alone").unwrap();
    let occupied = snapshot(&dest);
    assert!(place.rescue(&parent, &recovery, NEW, stop()).is_err());
    assert_eq!(snapshot(&dest), occupied);
    let other = parent.join("separate");
    fs::create_dir(&other).unwrap();
    let rescued = place.rescue(&other, &recovery, NEW, stop()).unwrap();
    assert!(rescued.words().contains("標頭"));
    assert_eq!(rescued.place.unlock(&password(NEW)).unwrap().note(A).unwrap().text, TEXT);
    assert_eq!(snapshot(&source), before);
}

#[test]
fn no_data_or_no_authentic_header_means_no_output() {
    let (parent, place, notes, recovery) = fixture("nothing");
    drop(notes);
    let source = parent.join("source");
    let before = snapshot(&source);
    assert!(place.rescue(&parent, &recovery, NEW, stop()).is_err());
    assert_eq!(snapshot(&source), before);
    for path in before.keys().filter(|path| {
        path.extension().is_some_and(|ext| ext == "hdr" || ext == "hdr2")
    }) {
        fs::write(path, b"broken").unwrap();
    }
    let before = snapshot(&source);
    assert!(place.rescue(&parent, &recovery, NEW, stop()).is_err());
    assert!(!parent.join(RESULT).exists());
    assert_eq!(snapshot(&source), before);
}
