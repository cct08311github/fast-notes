//! Rescue starts with a closed, possibly unusable vault. Nothing in it is disposable.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use fastnotes_app::backup::Found;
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

fn rescue_target(folder: &Path) -> (Layout, fastnotes_vault::header::Unlocked) {
    use fastnotes_vault::env::Clock;
    use fastnotes_vault::header::new_rescue;
    use fastnotes_vault::keys::Argon2Params;
    use fastnotes_vault::real_disk::RealDisk;

    let (own, _) = new_rescue(NEW, Argon2Params::MINIMUM, 256 << 20, &mut SystemRng).unwrap();
    let out = Layout::new(
        &folder.join("vault"),
        &folder.join("anchors"),
        &own.header.vault(),
    );
    fastnotes_vault::open::create(
        &mut RealDisk,
        &out,
        &own,
        SystemClock.now_ms(),
        &mut SystemRng,
    )
    .unwrap();
    (out, own)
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
    let mut live: Vec<_> = fs::read_dir(root.join("data/vault/live"))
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
    fs::remove_file(source.join("data/vault/vault.lock")).unwrap();
    let before = snapshot(&source);
    let rescued = place.rescue(&parent, &recovery, NEW, stop()).unwrap();
    assert!(rescued.words().contains("未驗證"));
    for words in [rescued.words(), rescued.brief()] {
        for text in ["保留原庫", "速記", "團隊資料"] {
            assert!(words.contains(text));
        }
    }
    assert!(rescued.words().contains("速記"));
    assert!(rescued.words().contains(RESULT));
    assert_eq!(rescued.report.damaged_segments, 1);
    assert!(rescued.words().contains("1 個缺損分段"));
    let brief = rescued.brief();
    assert!(brief.contains(RESULT) && brief.contains("救援說明"));
    assert!(brief.contains("個附件") && brief.contains("缺損"));
    assert!(brief.len() < rescued.words().len());
    assert!(!rescued.report.no_live);
    assert!(snapshot(&source) == before);

    let root = parent.join(RESULT);
    let again = place.rescued(&root).unwrap();
    assert!(again.is_rescue());
    let other = parent.join("another");
    fs::create_dir(&other).unwrap();
    let nested = again.rescue(&other, &password(NEW), ORIGINAL, stop());
    assert!(matches!(nested, Err(e) if e.kind == ErrorKind::Exists));
    assert!(!other.join(RESULT).exists());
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
    // Windows enforces the exclusive lock even for a read of vault.lock.
    drop(read);
    for bytes in snapshot(&root).values() {
        for plain in [TEXT, NEW, ORIGINAL, "未驗證"] {
            assert!(!bytes.windows(plain.len()).any(|s| s == plain.as_bytes()));
        }
    }
    assert!(snapshot(&source) == before);
}

#[test]
fn rescue_preserves_ids_and_reencrypts_only_readable_files() {
    let (parent, place, mut notes, _) = fixture("files");
    let source = parent.join("source");
    let layout = Layout::new(
        &source.join("data/vault"),
        &source.join("data/anchors"),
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
    let newer = keep("later.bin");
    let absent = keep("missing.bin");
    let mut note = Note::new(123);
    note.sensitive = true;
    note.tags.push(TAG);
    note.files = vec![good.clone(), bad.clone(), newer.clone(), absent.clone()];
    note.text = format!("![圖](a:{})", inline.id);
    let tag = Object::Tag { name: "tag".into() };
    notes
        .mine
        .save(
            vec![
                Change::Put(TAG, tag.clone()),
                Change::Put(A, Object::Note(Box::new(note.clone()))),
            ],
            &SystemClock,
            &mut SystemRng,
        )
        .unwrap();
    notes
        .mine
        .set(
            Settings {
                backups: "do-not-follow".into(),
                rescued: false,
            },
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
    let later = attachment::path(&layout, &newer.id.0);
    let mut bytes = fs::read(&later).unwrap();
    bytes[4..6].copy_from_slice(&u16::MAX.to_le_bytes());
    fs::write(later, bytes).unwrap();
    fs::rename(
        attachment::path(&layout, &absent.id.0),
        parent.join("aside"),
    )
    .unwrap();
    let before = snapshot(&source);
    let rescued = place
        .rescue(&parent, &password(ORIGINAL), NEW, stop())
        .unwrap();
    assert_eq!(rescued.report.files, 2);
    assert_eq!(rescued.report.missing_files, 3);
    assert_eq!(rescued.report.newer_files, 1);
    assert_eq!(rescued.report.unreadable_files, 0);
    assert!(rescued.words().contains("1 個附件標示新版"));
    let mut library = rescued.place.unlock(&password(NEW)).unwrap().mine;
    assert_eq!(
        library.settings(),
        Settings {
            backups: String::new(),
            rescued: true,
        }
    );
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
    for omitted in [bad, newer, absent] {
        assert!(!attachment::path(&to, &omitted.id.0).exists());
    }
    assert!(
        fs::read(attachment::path(&layout, &good.id.0)).unwrap()
            != fs::read(attachment::path(&to, &good.id.0)).unwrap()
    );
    assert!(snapshot(&source) == before);
}

#[test]
fn a_newer_tail_and_a_directory_named_like_a_segment_do_not_hide_other_notes() {
    let (parent, place, mut notes, recovery) = fixture("local-damage");
    put(&mut notes, A, TEXT);
    drop(notes);
    let source = parent.join("source");
    let (_, live) = segments(&source);
    let mut bytes = fs::read(&live).unwrap();
    bytes[4..6].copy_from_slice(&u16::MAX.to_le_bytes());
    let aside = source.join("data/vault/recovered");
    fs::create_dir_all(&aside).unwrap();
    fs::write(aside.join("unknown.tail"), bytes).unwrap();
    fs::create_dir(source.join("data/vault/live/broken.fns")).unwrap();
    let before = snapshot(&source);
    let saved = place.rescue(&parent, &recovery, NEW, stop()).unwrap();
    assert_eq!(saved.report.versions, 1);
    assert_eq!(saved.report.damaged_segments, 1);
    assert!(saved.words().contains("1 個標示新版"));
    let read = saved.place.unlock(&password(NEW)).unwrap();
    assert_eq!(read.note(A).unwrap().text, TEXT);
    assert!(snapshot(&source) == before);
}

#[test]
fn newer_segment_without_any_usable_records_requests_an_update_and_writes_nothing() {
    let (parent, place, mut notes, recovery) = fixture("newer-segment");
    put(&mut notes, A, TEXT);
    drop(notes);
    let source = parent.join("source");
    let (_, live) = segments(&source);
    let mut bytes = fs::read(&live).unwrap();
    for start in [0, fastnotes_vault::segment::SECOND_COPY as usize] {
        bytes[start + 4..start + 6].copy_from_slice(&u16::MAX.to_le_bytes());
    }
    fs::write(live, bytes).unwrap();
    let before = snapshot(&source);
    let result = place.rescue(&parent, &recovery, NEW, stop());
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::NewerVersion));
    assert!(!parent.join(RESULT).exists());
    assert!(snapshot(&source) == before);
}

#[test]
fn conflicting_file_lengths_do_not_hide_an_authenticated_attachment_in_either_order() {
    let (parent, place, mut notes, recovery) = fixture("lengths");
    let data = b"synthetic attachment";
    let mut keep = || {
        notes
            .mine
            .keep_file("sample.bin", &mut data.as_slice(), &mut SystemRng)
            .unwrap()
    };
    let (first, last) = (keep(), keep());
    for i in 0..3 {
        let mut note = Note::new(10);
        note.files = vec![first.clone(), last.clone()];
        if i != 0 {
            note.files[0].len += i;
        }
        if i != 2 {
            note.files[1].len += 1;
        }
        notes
            .mine
            .save(
                vec![Change::Put(A, Object::Note(Box::new(note)))],
                &SystemClock,
                &mut SystemRng,
            )
            .unwrap();
    }
    drop(notes);
    let source = parent.join("source");
    let before = snapshot(&source);
    let saved = place.rescue(&parent, &recovery, NEW, stop()).unwrap();
    assert_eq!((saved.report.files, saved.report.missing_files), (2, 0));
    assert!(saved.words().contains("2 個附件的長度"));
    let mut read = saved.place.unlock(&password(NEW)).unwrap();
    for file in [first, last] {
        assert_eq!(read.mine.read_file(&file).unwrap().as_slice(), data);
    }
    assert_eq!(read.mine.older(A).unwrap().0.len(), 2);
    assert!(snapshot(&source) == before);
}

#[test]
fn even_a_direct_rescue_write_rejects_an_empty_target_inside_the_source() {
    use fastnotes_note::library::rescue::Rescue;
    use fastnotes_vault::header::open_with_password;
    use fastnotes_vault::real_disk::RealDisk;

    let (parent, _place, mut notes, _recovery) = fixture("nested");
    put(&mut notes, A, TEXT);
    let vault = notes.mine.header().vault();
    drop(notes);
    let source = parent.join("source");
    let layout = Layout::new(
        &source.join("data/vault"),
        &source.join("data/anchors"),
        &vault,
    );
    let unlocked = open_with_password(&mut RealDisk, &layout.header, ORIGINAL, 256 << 20).unwrap();
    // The caller has already created an empty vault in the wrong place.
    for folder in [&layout.root, layout.mark.parent().unwrap()] {
        let nested = Place::new(&folder.join("nested"), 256 << 20);
        drop(nested.create(NEW).unwrap());
        let before = snapshot(&source);
        let target = nested.unlock(&password(NEW)).unwrap().mine;
        let mut disk = RealDisk;
        let rescue = Rescue::read(&mut disk, &layout, &unlocked).unwrap();
        let result = rescue.write(target, &SystemClock, &mut SystemRng);
        assert!(matches!(result, Err(e) if e.kind == ErrorKind::Exists));
        assert!(snapshot(&source) == before);
    }
}

#[test]
fn a_direct_rescue_write_cannot_publish_to_an_ordinary_vault() {
    use fastnotes_note::library::rescue::Rescue;
    use fastnotes_vault::real_disk::RealDisk;

    let (parent, _, mut notes, _) = fixture("ordinary-target");
    put(&mut notes, A, TEXT);
    let (layout, unlocked) = notes.mine.source();
    drop(notes);
    let out = Place::new(&parent.join("ordinary"), 256 << 20);
    drop(out.create(NEW).unwrap());
    // An open vault holds its lock file, which Windows does not let us read.
    let before = snapshot(&parent);
    let target = out.unlock(&password(NEW)).unwrap().mine;
    let mut disk = RealDisk;
    let rescue = Rescue::read(&mut disk, &layout, &unlocked).unwrap();
    let result = rescue.write(target, &SystemClock, &mut SystemRng);
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::Unusable));
    assert!(snapshot(&parent) == before);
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
        fs::write(source.join("data/vault").join(name), b"broken").unwrap();
    }
    let before = snapshot(&source);
    let dest = parent.join(RESULT);
    let cancelled = Arc::new(AtomicBool::new(true));
    let failed = place.rescue(&parent, &recovery, NEW, cancelled);
    assert_eq!(failed.err().unwrap().kind, ErrorKind::Cancelled);
    assert!(place.rescue(&parent, &password(NEW), NEW, stop()).is_err());
    assert!(place.rescue(&source, &recovery, NEW, stop()).is_err());
    assert!(place
        .rescue(&source.join("data/vault"), &recovery, NEW, stop())
        .is_err());
    let alias = parent.join("SOURCE");
    if alias.is_dir() {
        let result = place.rescue(&alias, &recovery, NEW, stop());
        assert!(matches!(result, Err(e) if e.kind == ErrorKind::Exists));
        assert!(snapshot(&source) == before);
    }
    assert!(!dest.exists());
    fs::create_dir(&dest).unwrap();
    assert!(place.rescued(&dest).is_err());
    // Reject even before trying to open the original with this wrong password.
    let blocked = place.rescue(&parent, &password(NEW), NEW, stop());
    assert!(matches!(blocked, Err(e) if e.kind == ErrorKind::Exists));
    let occupied = place.rescue(&parent, &recovery, NEW, stop()).err().unwrap();
    assert_eq!(occupied.kind, ErrorKind::Exists);
    fs::write(dest.join("keep"), b"leave this alone").unwrap();
    let occupied = snapshot(&dest);
    assert!(place.rescue(&parent, &recovery, NEW, stop()).is_err());
    assert!(snapshot(&dest) == occupied);
    let other = parent.join("separate");
    fs::create_dir(&other).unwrap();
    let rescued = place.rescue(&other, &recovery, NEW, stop()).unwrap();
    assert!(rescued.words().contains("標頭"));
    assert_eq!(
        rescued
            .place
            .unlock(&password(NEW))
            .unwrap()
            .note(A)
            .unwrap()
            .text,
        TEXT
    );
    assert!(snapshot(&source) == before);
}

#[test]
fn no_data_or_no_authentic_header_means_no_output() {
    let (parent, place, notes, recovery) = fixture("nothing");
    drop(notes);
    let source = parent.join("source");
    let before = snapshot(&source);
    let empty = place.rescue(&parent, &recovery, NEW, stop());
    assert!(matches!(empty, Err(e) if e.kind == ErrorKind::Unusable));
    assert!(!parent.join(RESULT).exists());
    assert!(snapshot(&source) == before);
    let mut notes = place.unlock(&recovery).unwrap();
    notes.mine.start_writing(false, &SystemClock).unwrap();
    put(&mut notes, A, TEXT);
    drop(notes);
    let before = snapshot(&source);
    for path in before.keys().filter(|path| {
        path.extension()
            .is_some_and(|ext| ext == "hdr" || ext == "hdr2")
    }) {
        fs::write(path, b"broken").unwrap();
    }
    let before = snapshot(&source);
    let damaged = place.rescue(&parent, &recovery, NEW, stop());
    assert!(matches!(damaged, Err(e) if e.kind == ErrorKind::Damaged));
    assert!(!parent.join(RESULT).exists());
    assert!(snapshot(&source) == before);
}

#[test]
fn running_out_of_scan_budget_is_not_an_empty_vault() {
    let (parent, place, mut notes, recovery) = fixture("scan-budget");
    put(&mut notes, A, TEXT);
    drop(notes);
    let source = parent.join("source");
    let (_, live) = segments(&source);
    let mut bytes = fs::read(&live).unwrap();
    bytes.truncate(RECORDS_START as usize);
    bytes.extend(b"FNR1".repeat(32_768));
    fs::write(&live, bytes).unwrap();
    let before = snapshot(&source);
    let result = place.rescue(&parent, &recovery, NEW, stop());
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::TooLarge));
    assert!(!parent.join(RESULT).exists());
    assert!(snapshot(&source) == before);
}

#[test]
fn failed_directory_reads_are_not_an_empty_vault() {
    use fastnotes_note::library::rescue::Rescue;
    use fastnotes_vault::disk::{Fault, MemDisk};
    use fastnotes_vault::header::open_with_password;
    use fastnotes_vault::real_disk::RealDisk;

    let (parent, _place, mut notes, _recovery) = fixture("failed-list");
    put(&mut notes, A, TEXT);
    let vault = notes.mine.header().vault();
    drop(notes);
    let source = parent.join("source");
    let layout = Layout::new(
        &source.join("data/vault"),
        &source.join("data/anchors"),
        &vault,
    );
    let unlocked = open_with_password(&mut RealDisk, &layout.header, ORIGINAL, 256 << 20).unwrap();
    let mut disk = MemDisk::default();
    disk.fail_at(0, Fault::Stop);
    let result = Rescue::read(&mut disk, &layout, &unlocked);
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::Io));

    let (_, live) = segments(&source);
    disk.put(&layout.hist.join("saved.fns"), fs::read(live).unwrap());
    disk.fail_at(0, Fault::Once);
    let rescue = Rescue::read(&mut disk, &layout, &unlocked).unwrap();
    let folder = parent.join("out");
    rescue_target(&folder);
    let target = Place::of(&folder, 256 << 20)
        .unlock(&password(NEW))
        .unwrap();
    let report = rescue
        .write(target.mine, &SystemClock, &mut SystemRng)
        .unwrap();
    assert_eq!((report.versions, report.unreadable_dirs), (1, 1));
    assert!(report.summary().contains("1 個資料夾無法讀取"));
}

#[test]
fn a_missing_or_unusable_outside_header_stops_before_writing_anything() {
    let (parent, place, mut notes, recovery) = fixture("no-outside");
    put(&mut notes, A, TEXT);
    let vault = notes.mine.header().vault();
    drop(notes);
    let source = parent.join("source");
    let layout = Layout::new(
        &source.join("data/vault"),
        &source.join("data/anchors"),
        &vault,
    );
    for header in [&layout.header.first, &layout.header.second] {
        fs::write(header, b"damaged").unwrap();
    }
    let outside = layout.header.outside;
    fs::rename(&outside, parent.join("aside")).unwrap();
    for missing in [true, false] {
        if !missing {
            fs::write(&outside, b"damaged").unwrap();
        }
        let before = snapshot(&source);
        assert!(place.rescue(&parent, &recovery, NEW, stop()).is_err());
        assert!(snapshot(&source) == before);
        assert!(!parent.join(RESULT).exists());
    }
}

#[test]
fn outside_header_with_only_a_second_segment_header_in_history() {
    let (parent, place, mut notes, recovery) = fixture("history");
    put(&mut notes, A, TEXT);
    let source = parent.join("source");
    drop(notes);
    let (first, live) = segments(&source);
    fs::remove_file(first).unwrap();
    let hist = source.join("data/vault/hist");
    fs::create_dir_all(&hist).unwrap();
    let mut bytes = fs::read(&live).unwrap();
    bytes[0] ^= 1;
    fs::write(hist.join("old.fns"), &bytes).unwrap();
    fs::write(hist.join("duplicate.fns"), &bytes).unwrap();
    fs::remove_file(live).unwrap();
    fs::remove_dir(source.join("data/vault/live")).unwrap();
    for name in ["vault.hdr", "vault.hdr2"] {
        fs::write(source.join("data/vault").join(name), b"broken").unwrap();
    }
    let before = snapshot(&source);
    let rescued = place.rescue(&parent, &recovery, NEW, stop()).unwrap();
    assert!(rescued.report.outside);
    assert!(rescued.report.no_live);
    assert!(rescued.words().contains("找不到現用分段"));
    assert_eq!(rescued.report.damaged_segments, 0);
    assert!(!rescued.words().contains("個缺損分段"));
    assert_eq!(rescued.report.versions, 1);
    assert_eq!(rescued.report.conflicts, 0);
    let read = rescued.place.unlock(&password(NEW)).unwrap();
    assert_eq!(read.note(A).unwrap().text, TEXT);
    assert!(snapshot(&source) == before);
}

#[test]
fn rescue_never_imports_team_keys_even_from_before_a_space_was_dropped() {
    let (parent, place, mut notes, recovery) = fixture("spaces");
    put(&mut notes, A, TEXT);
    drop(place.found_space(&mut notes.mine).unwrap());
    let id = notes.mine.spaces().next().unwrap().id();
    notes
        .mine
        .drop_space(id, &SystemClock, &mut SystemRng)
        .unwrap();
    drop(place.found_space(&mut notes.mine).unwrap());
    assert_eq!(notes.mine.spaces().count(), 1);
    drop(notes);
    let source = parent.join("source");
    let before = snapshot(&source);
    let saved = place.rescue(&parent, &recovery, NEW, stop()).unwrap();
    assert_eq!((saved.report.versions, saved.report.conflicts), (1, 0));
    let mut read = saved.place.unlock(&password(NEW)).unwrap();
    assert_eq!(read.note(A).unwrap().text, TEXT);
    assert_eq!(read.mine.spaces().count(), 0);
    assert!(read.mine.deleted().unwrap().0.is_empty());
    assert!(read.mine.older(id).unwrap().0.is_empty());
    assert!(!parent.join(RESULT).join("spaces").exists());
    assert!(snapshot(&source) == before);
}

#[test]
fn rescue_reopens_with_all_objects_across_multiple_batches() {
    let (parent, place, mut notes, recovery) = fixture("batches");
    let text = "a".repeat(3 << 20);
    for id in [A, B, C] {
        let template = Object::Template {
            name: "sample".into(),
            text: text.clone(),
        };
        let changes = vec![Change::Put(id, template)];
        notes
            .mine
            .save(changes, &SystemClock, &mut SystemRng)
            .unwrap();
    }
    let (layout, unlocked) = notes.mine.source();
    drop(notes);
    interrupted_after_first_batch(&parent, &layout, &unlocked);
    let saved = place.rescue(&parent, &recovery, NEW, stop()).unwrap();
    assert_eq!(saved.report.versions, 3);
    let read = saved.place.unlock(&password(NEW)).unwrap();
    assert!(read.mine.settings().rescued);
    for id in [A, B, C] {
        let Some(Object::Template { text: body, .. }) = read.mine.object(id) else {
            panic!("missing template");
        };
        assert!(body == &text);
    }
}

/// Stop before the report is committed, after at least 8 MiB of notes have landed.
fn interrupted_after_first_batch(
    parent: &Path,
    layout: &Layout,
    unlocked: &fastnotes_vault::header::Unlocked,
) {
    use fastnotes_note::library::{rescue::Rescue, Library};
    use fastnotes_note::Personal;
    use fastnotes_vault::disk::{Disk, Until};
    use fastnotes_vault::env::Clock;
    use fastnotes_vault::real_disk::RealDisk;

    struct AfterBatch(PathBuf, Arc<AtomicBool>);
    impl Clock for AfterBatch {
        fn now_ms(&self) -> u64 {
            // Query the file itself, not a directory entry cached before
            // the writer finished appending on Windows.
            if fs::read_dir(&self.0).unwrap().any(|entry| {
                let file = fs::File::open(entry.unwrap().path()).unwrap();
                file.metadata().unwrap().len() >= 8 << 20
            }) {
                self.1.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            SystemClock.now_ms()
        }
    }
    let folder = parent.join("partial");
    let place = Place::of(&folder, 256 << 20);
    let (out, own) = rescue_target(&folder);
    let clock = AfterBatch(out.live.clone(), stop());
    let mut disk = Until {
        disk: RealDisk,
        stop: clock.1.clone(),
    };
    let lock = disk.lock(&out.lock).unwrap();
    let shelf = Personal::new(Id(own.header.vault()));
    let target = Library::open(disk, lock, out, own, shelf).unwrap();
    let mut source = RealDisk;
    let rescue = Rescue::read(&mut source, layout, unlocked).unwrap();
    let result = rescue.write(target, &clock, &mut SystemRng);
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::Cancelled));
    let read = place.unlock(&password(NEW)).unwrap();
    assert!(read.mine.object(A).is_some());
    assert!(
        read.mine.settings().rescued,
        "a committed batch needs its warning"
    );
    assert!(read.mine.settings().backups.is_empty());
    assert!(!parent.join("partial/rescue.ok").exists());
}

#[test]
fn a_team_or_newer_vault_is_rejected_before_scanning_personal_records() {
    use fastnotes_note::library::rescue::Rescue;
    use fastnotes_vault::header::new_team;
    use fastnotes_vault::real_disk::RealDisk;

    let (parent, _, mut notes, _) = fixture("kind");
    put(&mut notes, A, TEXT);
    let (layout, mut unlocked) = notes.mine.source();
    drop(notes);
    let before = snapshot(&parent);
    let mut disk = RealDisk;
    let team = new_team(&mut SystemRng).unwrap();
    let result = Rescue::read(&mut disk, &layout, &team);
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::Damaged));
    unlocked.copies.newer_version = true;
    let result = Rescue::read(&mut disk, &layout, &unlocked);
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::NewerVersion));
    assert!(snapshot(&parent) == before);
}

#[test]
fn even_one_newer_vault_header_stops_rescue_before_output() {
    let (parent, place, mut notes, recovery) = fixture("newer-copy");
    put(&mut notes, A, TEXT);
    let source = parent.join("source");
    let id = notes.mine.header().vault();
    drop(notes);
    let layout = Layout::new(
        &source.join("data/vault"),
        &source.join("data/anchors"),
        &id,
    );
    for path in [
        layout.header.first,
        layout.header.second,
        layout.header.outside,
    ] {
        let mut bytes = fs::read(&path).unwrap();
        bytes[4..6].copy_from_slice(&[255, 127]);
        fs::write(path, bytes).unwrap();
        let before = snapshot(&source);
        let result = place.rescue(&parent, &recovery, NEW, stop());
        assert!(matches!(result, Err(e) if e.kind == ErrorKind::NewerVersion));
        assert!(snapshot(&source) == before && !parent.join(RESULT).exists());
    }
}

#[test]
fn abnormal_lock_files_block_rescue_without_being_replaced() {
    let (parent, place, mut notes, recovery) = fixture("lock-types");
    put(&mut notes, A, TEXT);
    drop(notes);
    let source = parent.join("source");
    for relative in ["restore.lock", "data/vault/vault.lock"] {
        let lock = source.join(relative);
        if lock.exists() {
            fs::rename(&lock, parent.join("fixture-lock")).unwrap();
        }
        fs::create_dir(&lock).unwrap();
        let before = snapshot(&source);
        let result = place.rescue(&parent, &recovery, NEW, stop());
        assert!(matches!(result, Err(e) if e.kind == ErrorKind::Locked));
        assert!(snapshot(&source) == before && !parent.join(RESULT).exists());
        fs::remove_dir(lock).unwrap();
    }
}

#[test]
fn restore_in_progress_blocks_rescue_without_resuming_it() {
    let (parent, place, mut notes, recovery) = fixture("restoring");
    put(&mut notes, A, TEXT);
    drop(notes);
    let source = parent.join("source");
    let lock = fs::File::create(source.join("restore.lock")).unwrap();
    let before = snapshot(&source);
    lock.try_lock().unwrap();
    let result = place.rescue(&parent, &recovery, NEW, stop());
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::Locked));
    assert!(!parent.join(RESULT).exists());
    drop(lock);
    assert!(snapshot(&source) == before);
}

#[test]
fn a_whole_restore_keeps_the_warning_on_a_backup_of_a_rescue() {
    let (parent, original, mut notes, recovery) = fixture("backed-up");
    put(&mut notes, A, TEXT);
    notes
        .mine
        .set(
            Settings {
                backups: "old backup folder".into(),
                rescued: false,
            },
            &SystemClock,
            &mut SystemRng,
        )
        .unwrap();
    drop(notes);
    let source = parent.join("source");
    let before = snapshot(&source);
    let rescued = original.rescue(&parent, &recovery, NEW, stop()).unwrap();
    let version = |folder: &Path, expected: &[u8]| {
        let files = snapshot(folder);
        let mut count = 0;
        for (path, bytes) in &files {
            if bytes.starts_with(b"FNVH") {
                assert_eq!(&bytes[4..7], expected, "{path:?}");
                count += 1;
            }
        }
        assert_eq!(count, 3);
    };
    version(&source.join("data"), &[1, 0, 1]);
    version(&parent.join(RESULT), &[2, 0, 3]);
    let mut from = rescued.place;
    for name in ["first", "second"] {
        let vaults = from.unlock(&password(NEW)).unwrap();
        let mut desk = Desk::new(vaults, SystemClock, SystemRng, 0);
        assert!(desk.warning().is_some_and(|s| s.contains("救援庫未驗證")));
        desk.start_writing(false).unwrap();
        if name == "first" {
            assert!(desk.library().settings().backups.is_empty());
            // The user can remove the report without removing the warning.
            let id = desk
                .vaults()
                .objects()
                .find_map(|(id, obj)| matches!(obj, Object::Note(_) if id != A).then_some(id))
                .unwrap();
            assert!(desk.vaults().note(id).unwrap().title.contains("救援說明"));
            desk.delete(id).unwrap();
            assert!(desk.vaults().note(id).is_none());
        }
        let backups = parent.join(format!("backups-{name}"));
        fs::create_dir(&backups).unwrap();
        desk.back_up_to(&from, &backups).unwrap();
        let report = desk.back_up(true).unwrap().run();
        assert!(desk.backed_up(report).is_none());
        drop(desk);

        let files = snapshot(&backups);
        let lists: Vec<_> = files
            .iter()
            .filter(|(path, _)| path.extension().is_some_and(|s| s == "fnl"))
            .collect();
        assert_eq!(lists.len(), 1);
        assert_eq!(&lists[0].1[4..6], &[2, 0]);
        let found = Found::look(&backups).unwrap();
        let root = parent.join(name);
        let restored = Place::new(&root, 256 << 20);
        restored.restore(&found, &password(NEW)).unwrap();
        version(&root.join("data"), &[2, 0, 3]);
        // Start again as the normal application. There is no external rescue marker.
        from = Place::new(&root, 256 << 20);
        assert!(!from.settle().unwrap() && !from.is_rescue());
        let vaults = from.unlock(&password(NEW)).unwrap();
        assert_eq!(vaults.note(A).unwrap().text, TEXT);
        assert!(vaults.mine.settings().rescued);
        assert!(!vaults
            .objects()
            .any(|(id, obj)| id != A && matches!(obj, Object::Note(_))));
        let desk = Desk::new(vaults, SystemClock, SystemRng, 0);
        assert!(desk.warning().is_some_and(|s| s.contains("救援庫未驗證")));
    }
    // Only the ordinary application location can offer a new rescue.
    for (place, root, offers) in [
        (
            original.rescued(&parent.join(RESULT)).unwrap(),
            parent.join(RESULT),
            false,
        ),
        (from, parent.join("second/data"), true),
    ] {
        let live = root.join("vault/live");
        let part = fs::read_dir(&live).unwrap().next().unwrap().unwrap().path();
        fs::copy(
            part,
            live.join(fastnotes_vault::segment::file_name(&[0xee; 16])),
        )
        .unwrap();
        let desk = Desk::new(
            place.unlock(&password(NEW)).unwrap(),
            SystemClock,
            SystemRng,
            0,
        );
        let words = desk.warning().unwrap();
        assert!(words.contains("救援庫未驗證"));
        assert_eq!(words.contains("救援到新庫"), offers, "{words}");
    }
    assert!(snapshot(&source) == before);
}

#[test]
fn rescue_reads_a_stalled_layout_move_without_resuming_it() {
    let (parent, place, mut notes, recovery) = fixture("stalled-move");
    put(&mut notes, A, TEXT);
    drop(notes);
    let root = parent.join("source");
    let moving = root.join("restoring");
    fs::rename(root.join("data"), &moving).unwrap();
    fs::rename(moving.join("anchors"), root.join("anchors")).unwrap();
    for name in ["vault.hdr", "vault.hdr2"] {
        fs::write(moving.join("vault").join(name), b"damaged").unwrap();
    }
    // Without a mark, or with the mark of a backup, never guess at a source.
    for mark in [None, Some("before-restore-1\njots 1\n")] {
        if let Some(mark) = mark {
            fs::write(moving.join("restored"), mark).unwrap();
        }
        let before = snapshot(&root);
        assert!(place.rescue(&parent, &recovery, NEW, stop()).is_err());
        assert!(snapshot(&root) == before && !parent.join(RESULT).exists());
    }
    // Only the vault has moved. The usable outside header is still at the root.
    fs::remove_file(moving.join("restored")).unwrap();
    fs::write(moving.join("whole"), "before-restore-1").unwrap();
    let refuse = || {
        let before = snapshot(&root);
        assert!(place.rescue(&parent, &recovery, NEW, stop()).is_err());
        assert!(snapshot(&root) == before && !parent.join(RESULT).exists());
    };
    // The older mark alone may be an actual backup. Other copies also make
    // the source ambiguous. In each case leave every file in place.
    fs::rename(root.join("vault"), parent.join("notice")).unwrap();
    refuse();
    fs::rename(parent.join("notice"), root.join("vault")).unwrap();
    for conflict in [moving.join("anchors"), root.join("before-restore-1")] {
        fs::create_dir(&conflict).unwrap();
        refuse();
        fs::remove_dir(&conflict).unwrap();
    }
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(moving.join("vault/vault.lock"))
        .unwrap();
    let before = snapshot(&root);
    lock.try_lock().unwrap();
    let result = place.rescue(&parent, &recovery, NEW, stop());
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::Locked));
    drop(lock);
    assert!(snapshot(&root) == before && !parent.join(RESULT).exists());

    let before = snapshot(&root);
    let rescued = place.rescue(&parent, &recovery, NEW, stop()).unwrap();
    assert!(rescued.report.outside);
    let read = rescued.place.unlock(&password(NEW)).unwrap();
    assert_eq!(read.note(A).unwrap().text, TEXT);
    assert!(snapshot(&root) == before);

    // Just before the last rename, both folders and the new record are in place.
    fs::rename(root.join("anchors"), moving.join("anchors")).unwrap();
    fs::write(moving.join("restored"), "before-restore-1\nmoved\n").unwrap();
    fs::remove_file(moving.join("whole")).unwrap();
    let before = snapshot(&root);
    let other = parent.join("other");
    fs::create_dir(&other).unwrap();
    let again = place.rescue(&other, &recovery, NEW, stop()).unwrap();
    assert!(again.report.outside);
    assert!(snapshot(&root) == before);
}

#[test]
fn a_file_named_restored_in_a_rescue_is_not_a_notice() {
    let (parent, place, mut notes, recovery) = fixture("other-file");
    put(&mut notes, A, TEXT);
    drop(notes);
    place.rescue(&parent, &recovery, NEW, stop()).unwrap();
    let root = parent.join(RESULT);
    let unrelated = root.join("restored");
    fs::write(&unrelated, "keep this file").unwrap();
    let again = place.rescued(&root).unwrap();
    assert!(again.told().is_none());
    again.dismiss();
    assert_eq!(fs::read_to_string(unrelated).unwrap(), "keep this file");
}

#[test]
fn completed_rescue_survives_loss_of_the_original_and_requires_its_own_marker() {
    let (parent, place, mut notes, recovery) = fixture("independent");
    put(&mut notes, A, TEXT);
    drop(notes);
    let saved = place.rescue(&parent, &recovery, NEW, stop()).unwrap();
    let root = parent.join(RESULT);
    let empty = Place::new(&parent.join("new-location"), 256 << 20);
    let again = empty.rescued(&root).unwrap();
    let read = again.unlock(&Secret::Recovery(saved.key)).unwrap();
    assert_eq!(read.note(A).unwrap().text, TEXT);
    drop(read);
    let marker = fs::read(root.join("rescue.ok")).unwrap();
    // A staged mark cannot be opened, even alongside a full-size final file.
    let staging = root.join("rescue.pending");
    assert!(!staging.exists());
    fs::write(&staging, &marker).unwrap();
    let staged = snapshot(&root);
    assert!(empty.rescued(&root).is_err());
    assert!(snapshot(&root) == staged);
    fs::rename(staging, root.join("previous-stage")).unwrap();
    for marker in [&[0; 16][..], &[0; 4]] {
        fs::write(root.join("rescue.ok"), marker).unwrap();
        assert!(empty.rescued(&root).is_err());
    }
    // A damaged first claim must not hide the intact second copy.
    let first = root.join("vault/vault.hdr");
    let mut header = fs::read(&first).unwrap();
    header[8] ^= 1;
    fs::write(first, &header).unwrap();
    fs::write(root.join("rescue.ok"), &marker).unwrap();
    let read_back = || {
        let before = snapshot(&root);
        let selected = empty.rescued(&root).unwrap();
        assert!(snapshot(&root) == before);
        let read = selected.unlock(&password(NEW)).unwrap();
        assert_eq!(read.note(A).unwrap().text, TEXT);
    };
    read_back();
    // The marker and the unauthenticated first claim agree. Only the
    // second header authenticates, and it belongs to a different id.
    fs::write(root.join("rescue.ok"), &header[8..24]).unwrap();
    let selected = empty.rescued(&root).unwrap();
    let result = selected.unlock(&password(NEW));
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::Damaged));
    // With both claims damaged, a live segment still names the outside header.
    fs::write(root.join("vault/vault.hdr2"), &header).unwrap();
    fs::write(root.join("rescue.ok"), &marker).unwrap();
    read_back();
    assert!(!parent.join("new-location").exists());
}

#[test]
fn rescue_finds_records_already_set_aside_by_a_previous_open() {
    let (parent, place, mut notes, recovery) = fixture("aside");
    put(&mut notes, A, TEXT);
    drop(notes);
    let source = parent.join("source");
    let (first, live) = segments(&source);
    let aside = source.join("data/vault/recovered");
    fs::create_dir_all(&aside).unwrap();
    fs::rename(first, aside.join("first.fns")).unwrap();
    fs::rename(live, aside.join("saved.FNS")).unwrap();
    fs::create_dir(source.join("data/vault/live/broken.fns")).unwrap();
    let before = snapshot(&source);
    let saved = place.rescue(&parent, &recovery, NEW, stop()).unwrap();
    assert!(saved.report.no_live);
    assert!(saved.words().contains("找不到現用分段"));
    assert_eq!(saved.report.damaged_segments, 1);
    assert_eq!(
        saved
            .place
            .unlock(&password(NEW))
            .unwrap()
            .note(A)
            .unwrap()
            .text,
        TEXT
    );
    assert!(snapshot(&source) == before);
}

#[test]
fn rescue_stops_at_the_directory_limit_before_creating_any_output() {
    let (parent, place, mut notes, recovery) = fixture("limit");
    put(&mut notes, A, TEXT);
    drop(notes);
    let dir = parent.join("source/data/vault/hist");
    fs::create_dir_all(&dir).unwrap();
    for i in 0..=10_000 {
        fs::File::create_new(dir.join(i.to_string())).unwrap();
    }
    let result = place.rescue(&parent, &recovery, NEW, stop());
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::TooLarge));
    assert!(!parent.join(RESULT).exists());
    assert_eq!(fs::read_dir(dir).unwrap().count(), 10_001);
}

#[test]
fn conflicting_versions_survive_but_an_unreadable_object_is_never_imported() {
    use fastnotes_vault::header::open_with_password;
    use fastnotes_vault::real_disk::RealDisk;
    use fastnotes_vault::segment::{
        chain_start, Record, RecordKind, Segment, SegmentHeader, SegmentKind,
    };

    let (parent, place, notes, recovery) = fixture("conflicts");
    let source = parent.join("source");
    let vault = notes.mine.header().vault();
    drop(notes);
    let layout = Layout::new(
        &source.join("data/vault"),
        &source.join("data/anchors"),
        &vault,
    );
    let unlocked = open_with_password(&mut RealDisk, &layout.header, ORIGINAL, 256 << 20).unwrap();
    let header = SegmentHeader {
        kind: SegmentKind::History,
        vault,
        segment: [31; 16],
        generation: 1,
        attempt: 0,
        previous: [0; 16],
        previous_len: 0,
        previous_chain: chain_start(&vault),
    };
    fs::create_dir_all(&layout.hist).unwrap();
    let mut segment =
        Segment::create(&mut RealDisk, &layout.hist, &unlocked.key, header, 0).unwrap();
    let record = |id: Id, time_ms, content| Record {
        kind: RecordKind::Put,
        object: id.0,
        object_generation: 7,
        time_ms,
        version: None,
        attachments: Vec::new(),
        content,
    };
    let data = |text: &str| {
        let mut note = Note::new(2);
        note.text = text.into();
        Object::Note(Box::new(note)).to_bytes().unwrap()
    };
    let delete = |object_generation, time_ms| Record {
        kind: RecordKind::Delete,
        object_generation,
        ..record(C, time_ms, Zeroizing::default())
    };
    // A leading delete has no object to put in the recycle bin.
    let orphan = Record {
        object: A.0,
        ..delete(1, 99)
    };
    segment
        .append(&mut RealDisk, &[orphan], 99, &mut SystemRng)
        .unwrap();
    let before = snapshot(&source);
    let empty = place.rescue(&parent, &recovery, NEW, stop());
    assert!(matches!(empty, Err(e) if e.kind == ErrorKind::Unusable));
    assert!(!parent.join(RESULT).exists() && snapshot(&source) == before);
    let rows = [
        record(A, 101, data("second")),
        record(B, 102, Zeroizing::new(vec![255])),
        record(B, 102, Zeroizing::new(vec![255])),
        record(A, 100, data("first")),
        record(A, 101, data("second")),
        // A delete tied with a Put sorts last, even with an earlier time.
        record(TAG, 106, data("also gone")),
        Record {
            object: TAG.0,
            ..delete(7, 101)
        },
        record(C, 102, data("gone")),
        delete(8, 103),
        delete(8, 104),
        delete(12, 105),
        Record {
            object: Settings::id().0,
            ..delete(7, 100)
        },
        Record {
            object: Settings::id().0,
            ..delete(7, 101)
        },
    ];
    segment
        .append(&mut RealDisk, &rows, 200, &mut SystemRng)
        .unwrap();
    drop(segment);
    let before = snapshot(&source);
    let saved = place.rescue(&parent, &recovery, NEW, stop()).unwrap();
    assert_eq!(saved.report.rejected, 2);
    assert!(saved.words().contains("略過記錄 2 次"));
    assert_eq!(saved.report.conflicts, 3);
    assert_eq!(saved.report.versions, 4);
    assert!(saved.words().contains("衝突"));
    let mut read = saved.place.unlock(&password(NEW)).unwrap();
    let (deleted, whole) = read.mine.deleted().unwrap();
    assert!(whole && deleted.len() == 2);
    assert!(deleted.iter().any(|v| v.id == C && v.time_ms == 105));
    assert!(deleted.iter().any(|v| v.id == TAG && v.time_ms == 101));
    assert!(read.note(TAG).is_none());
    assert!(read.note(B).is_none());
    assert_eq!(read.note(A).unwrap().text, "second");
    let (past, whole) = read.mine.older(A).unwrap();
    assert!(whole && past.len() == 1);
    assert!(matches!(&past[0].object, Object::Note(n) if n.text == "first"));
    assert!(snapshot(&source) == before);
}

#[test]
fn short_unlock_and_short_new_password_cannot_rescue() {
    let (parent, place, mut notes, recovery) = fixture("quick");
    put(&mut notes, A, TEXT);
    drop(notes);
    let opened = place.open(&recovery).unwrap();
    let short = Zeroizing::new("six or more".to_string());
    let quick = Secret::Quick(place.quick(&opened, &short).unwrap(), short);
    drop(opened);
    let source = parent.join("source");
    let before = snapshot(&source);
    assert!(place.rescue(&parent, &quick, NEW, stop()).is_err());
    assert!(place.rescue(&parent, &recovery, "short", stop()).is_err());
    // Twelve code points, but the last two form one letter after NFC.
    let brief = "abcdefghije\u{301}";
    let result = place.rescue(&parent, &recovery, brief, stop());
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::PasswordTooShort));
    assert!(!parent.join(RESULT).exists());
    assert!(snapshot(&source) == before);
    let astral = "𠀀".repeat(11);
    let result = place.rescue(&parent, &recovery, &astral, stop());
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::PasswordTooShort));
    assert!(!parent.join(RESULT).exists());
    let enough = "𠀀".repeat(12);
    let saved = place.rescue(&parent, &recovery, &enough, stop()).unwrap();
    assert!(saved.place.unlock(&password(&enough)).is_ok());
    assert!(snapshot(&source) == before);
}

#[cfg(unix)]
#[test]
fn a_link_among_readable_segments_is_reported_without_following_it() {
    let (parent, place, mut notes, recovery) = fixture("part-link");
    put(&mut notes, A, TEXT);
    drop(notes);
    let source = parent.join("source");
    let (_, live) = segments(&source);
    let link = source.join("data/vault/live/alias.fns");
    std::os::unix::fs::symlink(&live, &link).unwrap();
    let before = snapshot(&source);
    let saved = place.rescue(&parent, &recovery, NEW, stop()).unwrap();
    assert_eq!(saved.report.versions, 1);
    assert_eq!(saved.report.damaged_segments, 1);
    assert!(link.is_symlink());
    assert!(snapshot(&source) == before);
}

#[cfg(unix)]
#[test]
fn a_link_is_not_a_segment_or_a_destination() {
    use std::os::unix::fs::symlink;

    let (parent, place, mut notes, recovery) = fixture("link");
    put(&mut notes, A, TEXT);
    drop(notes);
    let source = parent.join("source");
    let alias = parent.join("alias");
    symlink(&source, &alias).unwrap();
    assert!(place.rescue(&alias, &recovery, NEW, stop()).is_err());
    assert!(!source.join(RESULT).exists());
    let (_, live) = segments(&source);
    let other = parent.join("elsewhere");
    fs::rename(&live, &other).unwrap();
    symlink(&other, &live).unwrap();
    let before = snapshot(&source);
    assert!(place.rescue(&parent, &recovery, NEW, stop()).is_err());
    assert!(!parent.join(RESULT).exists());
    assert!(live.is_symlink());
    assert!(snapshot(&source) == before);
}

#[cfg(windows)]
#[test]
fn junctions_are_not_rescue_destinations_or_source_directories() {
    let (parent, place, mut notes, recovery) = fixture("junction");
    put(&mut notes, A, TEXT);
    drop(notes);
    let source = parent.join("source");
    let vault = source.join("data/vault");
    let out = parent.join("out");
    fs::create_dir(&out).unwrap();
    // Fixed names relative to the isolated fixture. A junction needs no
    // developer-mode setting or ability to make symbolic links.
    let junction = |name: &str, target: &str| {
        let made = std::process::Command::new("cmd.exe")
            .current_dir(&parent)
            .args(["/d", "/c", "mklink", "/j", name, target])
            .output()
            .unwrap();
        assert!(made.status.success());
    };
    junction("alias", "out");
    let alias = parent.join("alias");
    assert!(place.rescue(&alias, &recovery, NEW, stop()).is_err());
    assert!(!out.join(RESULT).exists());
    junction(&format!(r"out\{RESULT}"), "source");
    let before = snapshot(&source);
    let result = place.rescue(&out, &recovery, NEW, stop());
    assert!(matches!(result, Err(e) if e.kind == ErrorKind::Exists));
    assert!(snapshot(&source) == before);
    fs::remove_dir(out.join(RESULT)).unwrap();
    fs::create_dir(parent.join("empty")).unwrap();
    junction(r"source\data\vault\live\alias.fns", "empty");
    let before = snapshot(&source);
    let saved = place.rescue(&parent, &recovery, NEW, stop()).unwrap();
    assert_eq!(saved.report.damaged_segments, 1);
    assert!(snapshot(&source) == before);
    fs::rename(vault.join("live"), parent.join("segments")).unwrap();
    junction(r"source\data\vault\live", "segments");
    let before = snapshot(&source);
    assert!(place.rescue(&out, &recovery, NEW, stop()).is_err());
    assert!(!out.join(RESULT).exists());
    assert!(snapshot(&source) == before);
}
