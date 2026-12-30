//! What goes wrong on the way to the notes and in what is kept beside them leaves a line in
//! the log, without a name. A program of its own, as the log counts what comes from one place.
#![allow(clippy::unwrap_used)]

use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use fastnotes_app::backup;
use fastnotes_app::desk::Desk;
use fastnotes_app::page::Of;
use fastnotes_app::place::{Place, Secret};
use fastnotes_app::vaults::Home;
use fastnotes_vault::env::{Clock, SystemClock, SystemRng};
use fastnotes_vault::inbox::MAX_FILE;
use fastnotes_vault::real_disk::RealDisk;
use zeroize::Zeroizing;

const PASSWORD: &str = "夠長的主密碼 一二三四五六";

type Notes = Desk<RealDisk, SystemClock, SystemRng>;

fn computer(root: &Path) -> (Place, Notes) {
    let place = Place::new(root, 256 << 20);
    let (made, _) = place.create(PASSWORD).unwrap();
    let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    (place, desk)
}

/// The files below a folder that have this ending.
fn ending(folder: &Path, end: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(ending(&path, end));
        } else if path.extension().is_some_and(|e| e == end) {
            found.push(path);
        }
    }
    found
}

/// The times of the backups that the page lists.
fn times(desk: &Notes, place: &Place) -> Vec<u64> {
    let rows = desk.backup_page(place).rows.into_iter();
    let times = rows.filter_map(|row| match row.of {
        Of::Day(time_ms) => Some(time_ms),
        _ => None,
    });
    times.collect()
}

fn back_up(desk: &mut Notes, place: &Place) {
    // The name of a list has the time in it.
    std::thread::sleep(std::time::Duration::from_millis(5));
    let now = SystemClock.now_ms();
    let report = desk.back_up(true).unwrap().run();
    assert!(desk.backed_up(report).is_none());
    // Some of these are over damage on purpose, so only a failure is ruled out.
    let page = desk.backup_page(place);
    let failed = |(words, _): &(String, bool)| words.starts_with("上次沒有備份成功");
    assert!(!page.said.iter().any(failed), "{:?}", page.said);
    let made = times(desk, place);
    assert!(
        made.first().is_some_and(|time| *time >= now),
        "{made:?} {now}"
    );
}

fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::hard_link(from, to)?;
    std::fs::remove_file(from)
}

#[test]
fn what_is_left_behind_or_put_aside_is_noted() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("logged-restore");
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    assert!(fast_log::start(&root.join("FastNotes"), "1.2.3"));
    let log = root.join("FastNotes").join("Logs").join("errors.log");
    let mut seen = 0;
    // The stages and files of the lines since the last time.
    let mut noted = || {
        let text = std::fs::read_to_string(&log).unwrap();
        for name in ["secret", "王主任", PASSWORD] {
            assert!(!text.contains(name), "{text}");
        }
        let new = text.get(seen..).unwrap().to_string();
        seen = text.len();
        let word = |line: &str, name: &str| {
            let found = line.split(' ').find_map(|word| word.strip_prefix(name));
            found.unwrap().split(':').next().unwrap().to_string()
        };
        let lines = new.lines();
        lines
            .map(|line| format!("{} {}", word(line, "stage="), word(line, "at=")))
            .collect::<Vec<_>>()
    };

    // A jotting that cannot be opened, and one that cannot even be put aside.
    let (_, mut desk) = computer(&root.join("jots"));
    let inbox = root.join("jots/data/vault/inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("secret.fni"), "secret").unwrap();
    assert_eq!(desk.collect_jots().unwrap().aside, 1);
    assert_eq!(noted(), ["Jot app/jot.rs"]);
    std::fs::remove_dir_all(inbox.join("bad")).unwrap();
    std::fs::write(inbox.join("bad"), "").unwrap();
    std::fs::write(inbox.join("secret.fni"), "secret").unwrap();
    assert_eq!(desk.collect_jots().unwrap().left, 1);
    assert_eq!(noted(), ["Jot app/jot.rs"]);
    drop(desk);

    // A backup with a file that was damaged, and with a list that cannot be read.
    let kept = root.join("secret-kept");
    std::fs::create_dir_all(&kept).unwrap();
    let (place, mut desk) = computer(&root.join("backed"));
    desk.back_up_to(&place, &kept).unwrap();
    back_up(&mut desk, &place);
    assert_eq!(noted(), [""; 0]);
    let found = backup::Found::look(&kept).unwrap();
    std::fs::write(&ending(&kept, "fnb")[0], "damaged").unwrap();
    back_up(&mut desk, &place);
    assert_eq!(noted(), ["Backup app/backup.rs"]);
    let list = ending(&kept, "fnl").remove(0);
    std::fs::write(list.with_file_name("20000101-0000000000000001.fnl"), "x").unwrap();
    back_up(&mut desk, &place);
    assert!(noted().contains(&"Backup app/backup.rs".to_string()));
    drop(desk);

    // A jotting that does not come along with a restore.
    let (mut place, desk) = computer(&root.join("restored"));
    drop(desk);
    let inbox = root.join("restored/data/vault/inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("secret.fni"), vec![0; MAX_FILE + 1]).unwrap();
    let right = Secret::Password(Zeroizing::new(PASSWORD.into()));
    assert_eq!(place.restore(&found, &right).unwrap().jots_left, 1);
    assert_eq!(noted(), ["Restore app/place.rs"]);

    // A mark of a restore that this program did not write.
    let next = root.join("restored/restoring");
    std::fs::create_dir_all(&next).unwrap();
    std::fs::write(next.join("restored"), "secret").unwrap();
    assert!(!place.settle().unwrap());
    assert_eq!(noted(), ["Restore app/place.rs"]);

    // An attachment that is damaged here before it was sent.
    let share = root.join("secret-share");
    std::fs::create_dir_all(&share).unwrap();
    let (place, mut desk) = computer(&root.join("manager"));
    desk.found(&place).unwrap();
    desk.add_person("王主任").unwrap();
    desk.share(share.to_str().unwrap()).unwrap();
    let trip = |desk: &mut Notes| {
        let brought = desk.trip().unwrap().unwrap().run(move_new);
        desk.arrive(&place, brought).unwrap()
    };
    while trip(&mut desk).again {}
    desk.begin(Home::Team).unwrap();
    desk.save("secret", "一\n", Instant::now()).unwrap();
    let bytes = Zeroizing::new(b"secret".to_vec());
    let files = desk.attach(&[("secret.txt".into(), bytes)]).unwrap();
    assert!(trip(&mut desk).again);
    assert_eq!(noted(), [""; 0]);
    let name = files[0].id.to_string();
    let here = any_named(&root.join("manager"), &name).unwrap();
    std::fs::write(here, "x").unwrap();
    trip(&mut desk);
    assert_eq!(noted(), ["Share app/share.rs"]);
}

fn any_named(folder: &Path, name: &str) -> Option<PathBuf> {
    let mut entries = std::fs::read_dir(folder).ok()?.flatten();
    entries.find_map(|entry| {
        let path = entry.path();
        if path.is_dir() {
            return any_named(&path, name);
        }
        path.file_stem()
            .is_some_and(|stem| *stem == *name)
            .then_some(path)
    })
}
