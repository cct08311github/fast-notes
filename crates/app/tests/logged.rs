//! What goes wrong outside the window leaves one line in the log each time, with its stage
//! and without a name. One test, as a program has one log.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::io::Read;
use std::path::{Path, PathBuf};

use fastnotes_app::backup::{self, explain_restore};
use fastnotes_app::desk::{explain_store, Desk};
use fastnotes_app::export::{read_template, store};
use fastnotes_app::page::Of;
use fastnotes_app::place::{Place, Secret};
use fastnotes_app::{files, import};
use fastnotes_core::id::Id;
use fastnotes_vault::disk::{Disk, MemDisk};
use fastnotes_vault::env::{SystemClock, SystemRng};
use fastnotes_vault::header::new_team;
use fastnotes_vault::open::{self, Layout};
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::{attachment, ErrorKind, Result};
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

/// A disk that gives back something else than was written.
#[derive(Default)]
struct Changing(MemDisk);

impl Disk for Changing {
    type File = <MemDisk as Disk>::File;
    type Lock = <MemDisk as Disk>::Lock;

    fn lock(&mut self, path: &Path) -> Result<Self::Lock> {
        self.0.lock(path)
    }
    fn create_new(&mut self, path: &Path) -> Result<Self::File> {
        self.0.create_new(path)
    }
    fn open(&mut self, path: &Path) -> Result<Self::File> {
        self.0.open(path)
    }
    fn read_at(&mut self, file: &Self::File, offset: u64, out: &mut [u8]) -> Result<usize> {
        let read = self.0.read_at(file, offset, out)?;
        if let Some(first) = out.first_mut() {
            *first ^= 1;
        }
        Ok(read)
    }
    fn write_at(&mut self, file: &Self::File, offset: u64, data: &[u8]) -> Result<()> {
        self.0.write_at(file, offset, data)
    }
    fn len(&mut self, file: &Self::File) -> Result<u64> {
        self.0.len(file)
    }
    fn sync_file(&mut self, file: &Self::File) -> Result<()> {
        self.0.sync_file(file)
    }
    fn sync_dir(&mut self, dir: &Path) -> Result<()> {
        self.0.sync_dir(dir)
    }
    fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
        self.0.rename(from, to)
    }
    fn remove(&mut self, path: &Path) -> Result<()> {
        self.0.remove(path)
    }
    fn create_dir(&mut self, dir: &Path) -> Result<()> {
        self.0.create_dir(dir)
    }
    fn list(&mut self, dir: &Path) -> Result<Vec<PathBuf>> {
        self.0.list(dir)
    }
}

/// A file that cannot be read.
struct Failing;

impl Read for Failing {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::PermissionDenied.into())
    }
}

/// Removes the copied files of the backups in a folder, which leaves the lists.
fn remove_pool(folder: &Path) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            remove_pool(&path);
        } else if path.extension().is_some_and(|e| e == "fnb") {
            std::fs::remove_file(path).unwrap();
        }
    }
}

fn move_new(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
}

#[test]
fn each_error_is_noted_once_and_without_a_name() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("logged");
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    assert!(fast_log::start(&root.join("FastNotes"), "1.2.3"));
    let log = root.join("FastNotes").join("Logs").join("errors.log");
    let mut seen = 0;
    // The stages and files of the lines since the last time.
    let mut noted = || {
        let text = std::fs::read_to_string(&log).unwrap();
        for name in ["secret", "王主任", "李美玲", PASSWORD] {
            assert!(!text.contains(name), "{text}");
        }
        let new = text.get(seen..).unwrap().to_string();
        seen = text.len();
        let word = |line: &str, name: &str| {
            let found = line.split(' ').find_map(|word| word.strip_prefix(name));
            let found = found.unwrap_or_else(|| panic!("{line}"));
            found.split(':').next().unwrap().to_string()
        };
        let lines = new.lines();
        lines
            .map(|line| format!("{} {}", word(line, "stage="), word(line, "at=")))
            .collect::<Vec<_>>()
    };

    let gone = root.join("secret").join("secret.docx");
    let full = root.join("secret-folder");
    std::fs::create_dir_all(full.join("below")).unwrap();

    assert!(read_template(&gone).is_err());
    assert_eq!(noted(), ["Template app/export/mod.rs"]);

    let picked = files::read(std::slice::from_ref(&gone));
    assert!(picked[0].bytes.is_err());
    assert_eq!(noted(), ["Attach app/files.rs"]);

    let found = import::gather(std::slice::from_ref(&gone));
    assert!(found[0].bytes.is_err());
    assert_eq!(noted(), ["Import app/import/gather.rs"]);

    let id = Id([1; 16]);
    assert!(store(&gone, b"text", id).is_err());
    assert_eq!(noted(), ["Export app/export/mod.rs"]);
    // A folder with something in it is in the way.
    assert!(store(&full, b"text", id).is_err());
    assert_eq!(noted(), ["Export app/export/mod.rs"]);

    assert!(backup::Found::look(&gone).is_err());
    assert_eq!(noted(), ["Place app/backup.rs"]);

    // The disk notes it, and the words for it do not do so again.
    let error = RealDisk.open(&full).unwrap_err();
    assert_eq!(noted(), ["Disk vault/real_disk.rs"]);
    assert_eq!(error.kind, ErrorKind::Io);
    explain_store(error.kind);
    explain_store(ErrorKind::WrongSecretOrDamaged);
    assert_eq!(noted(), [""; 0]);
    explain_store(ErrorKind::Damaged);
    assert_eq!(noted(), ["Store logged.rs"]);

    // A team whose folder is away.
    let share = root.join("secret-share");
    std::fs::create_dir_all(&share).unwrap();
    let (place, mut manager) = computer(&root.join("manager"));
    manager.found(&place).unwrap();
    manager.add_person("王主任").unwrap();
    manager.share(share.to_str().unwrap()).unwrap();
    let handed = manager.invite("李美玲", false).unwrap();
    let (theirs, mut other) = computer(&root.join("other"));
    // A mistyped password is no error of the program.
    let wrong = Secret::Password(Zeroizing::new("另一個夠長的主密碼 一二三".into()));
    drop(other);
    assert!(theirs.unlock(&wrong).is_err());
    let right = Secret::Password(Zeroizing::new(PASSWORD.into()));
    other = Desk::new(theirs.unlock(&right).unwrap(), SystemClock, SystemRng, 0);
    other.start_writing(false).unwrap();
    other.ask_in(&theirs, &handed).unwrap();
    std::fs::rename(&share, root.join("moved")).unwrap();
    assert_eq!(noted(), [""; 0]);
    manager.trip().unwrap().unwrap().run(move_new);
    assert_eq!(noted(), ["Share app/share.rs"]);
    other.trip().unwrap().unwrap().run(move_new);
    assert_eq!(noted(), ["Join app/share.rs"]);

    explain_restore(ErrorKind::WrongSecretOrDamaged);
    assert_eq!(noted(), [""; 0]);
    explain_restore(ErrorKind::Damaged);
    assert_eq!(noted(), ["Restore logged.rs"]);
    explain_restore(ErrorKind::NotFound);
    assert_eq!(noted(), [""; 0]);

    // No backups in a folder is no error; a list that is damaged is one, noted once.
    let empty = root.join("secret-empty");
    std::fs::create_dir_all(&empty).unwrap();
    let error = backup::Found::look(&empty).unwrap_err();
    explain_restore(error.kind);
    assert_eq!(noted(), [""; 0]);
    std::fs::write(empty.join("20261227-0000000000000001.fnl"), b"damaged").unwrap();
    let error = backup::Found::look(&empty).unwrap_err();
    explain_restore(error.kind);
    assert_eq!(noted(), ["Restore app/backup.rs"]);

    // A file that is gone from the backup that was chosen.
    let kept = root.join("secret-kept");
    std::fs::create_dir_all(&kept).unwrap();
    let (place, mut desk) = computer(&root.join("lost"));
    desk.back_up_to(&place, &kept).unwrap();
    let report = desk.back_up(true).unwrap().run();
    assert!(desk.backed_up(report).is_none());
    common::assert_made(&desk, &place);
    let found = backup::Found::look(&kept).unwrap();
    drop(desk);
    remove_pool(&kept);
    let right = Secret::Password(Zeroizing::new(PASSWORD.into()));
    let restored = Place::new(&root.join("restored"), 256 << 20);
    let error = restored.restore(&found, &right).unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    explain_restore(error.kind);
    assert_eq!(noted(), ["Restore app/place.rs"]);

    // The same when old notes are read out of it.
    let kept = root.join("secret-old");
    std::fs::create_dir_all(&kept).unwrap();
    let (place, mut desk) = computer(&root.join("read"));
    desk.back_up_to(&place, &kept).unwrap();
    let report = desk.back_up(true).unwrap().run();
    assert!(desk.backed_up(report).is_none());
    common::assert_made(&desk, &place);
    let rows = desk.backup_page(&place).rows;
    let time = rows.iter().find_map(|row| match row.of {
        Of::Day(time) => Some(time),
        _ => None,
    });
    remove_pool(&kept);
    let report = desk.look_into(time.unwrap()).unwrap().run();
    let error = desk.backed_up(report).unwrap().err().unwrap();
    assert_eq!(error.kind, ErrorKind::NotFound);
    explain_restore(error.kind);
    assert_eq!(noted(), ["Restore app/backup.rs"]);

    // A backup whose folder has given way to a file. The disk notes why.
    let folder = root.join("secret-backups");
    std::fs::create_dir_all(&folder).unwrap();
    let (place, mut desk) = computer(&root.join("backed"));
    desk.back_up_to(&place, &folder).unwrap();
    std::fs::remove_dir(&folder).unwrap();
    std::fs::write(&folder, b"in the way").unwrap();
    let report = desk.back_up(true).unwrap().run();
    assert!(desk.backed_up(report).is_none());
    // Windows says that the folder is not found, which the backup notes; elsewhere the disk
    // fails and notes it itself.
    let expected = if cfg!(windows) {
        ["Backup app/backup.rs"]
    } else {
        ["Disk vault/real_disk.rs"]
    };
    assert_eq!(noted(), expected);

    // A disk that does not give back what was written.
    let team = new_team(&mut SystemRng).unwrap();
    let layout = Layout::new(
        Path::new("vault"),
        Path::new("anchors"),
        &team.header.vault(),
    );
    let mut disk = Changing::default();
    let error = open::create(&mut disk, &layout, &team, 0, &mut SystemRng).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Io);
    assert_eq!(noted(), ["Disk vault/header.rs"]);
    let mut disk = MemDisk::default();
    let added = attachment::add(&mut disk, &layout, &team, &mut Failing, &mut SystemRng);
    assert_eq!(added.unwrap_err().kind, ErrorKind::Io);
    assert_eq!(noted(), ["Disk vault/attachment.rs"]);
}
