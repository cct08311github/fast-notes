//! How long a large vault takes to open and a note to save, on this machine's
//! own disk. The folder is made in `.work/` and removed afterwards.
//!
//! The tests' key hooks refuse release builds, so run it with
//! `--release --config profile.release.debug-assertions=true`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::time::Instant;

use fastnotes_core::id::Id;
use fastnotes_core::search::Query;
use fastnotes_note::library::{new_id, Change, Library};
use fastnotes_note::Personal;
use fastnotes_note::{Note, Object};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{CountingRng, SystemClock, SystemRng};
use fastnotes_vault::header::new_team;
use fastnotes_vault::open::{create, Layout};
use fastnotes_vault::real_disk::RealDisk;

const NOTES: usize = 10_000;

fn main() {
    let root = Path::new(".work/library_speed");
    let _ = std::fs::remove_dir_all(root);
    let (clock, mut rng) = (SystemClock, SystemRng);
    // The same bytes make the same keys.
    let unlocked = || new_team(&mut CountingRng(0)).unwrap();
    let layout = Layout::new(
        &root.join("vault"),
        &root.join("anchors"),
        &unlocked().header.vault(),
    );
    create(&mut RealDisk, &layout, &unlocked(), 1, &mut rng).unwrap();
    let open = |layout: &Layout| {
        let lock = RealDisk.lock(&layout.lock).unwrap();
        Library::open(
            RealDisk,
            lock,
            layout.clone(),
            unlocked(),
            Personal::new(Id([1; 16])),
        )
        .unwrap()
    };
    let mut library = open(&layout);
    library.start_writing(false, &clock).unwrap();
    let changes: Vec<Change> = (0..NOTES)
        .map(|n| {
            let mut note = Note::new(0);
            note.title = format!("第 {n} 則會議筆記");
            for line in 0..20 {
                note.text += &format!("- [ ] 整理第 {line} 項資料並回覆 due:2026-12-31\n");
                note.text += "說明文字，記錄討論的背景與接下來要做的事。\n";
            }
            Change::Put(new_id(&mut rng).unwrap(), Object::Note(Box::new(note)))
        })
        .collect();
    let one = changes[..1].to_vec();
    for part in changes.chunks(1000) {
        library.save(part.to_vec(), &clock, &mut rng).unwrap();
    }
    library.save_mark().unwrap();
    drop(library);

    let start = Instant::now();
    let mut library = open(&layout);
    println!("open {NOTES} notes: {:?}", start.elapsed());
    library.start_writing(false, &clock).unwrap();
    let mut times: Vec<_> = (0..100)
        .map(|_| {
            let start = Instant::now();
            library.save(one.clone(), &clock, &mut rng).unwrap();
            start.elapsed()
        })
        .collect();
    times.sort_unstable();
    println!(
        "save one note: median {:?}, worst {:?}",
        times[50], times[99]
    );
    let query = Query {
        text: "第 77 則".into(),
        ..Query::default()
    };
    let start = Instant::now();
    let found = library.search(&query, 50).total;
    println!("search, {found} found: {:?}", start.elapsed());
    std::fs::remove_dir_all(root).unwrap();
}
