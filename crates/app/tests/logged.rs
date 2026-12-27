//! What goes wrong outside the window leaves one line in the log each time, with its stage
//! and without a name. One test, as a program has one log.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::Path;

use fastnotes_app::desk::{explain_store, Desk};
use fastnotes_app::export::{read_template, store};
use fastnotes_app::place::{Place, Secret};
use fastnotes_app::{backup, files, import};
use fastnotes_core::id::Id;
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{SystemClock, SystemRng};
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::ErrorKind;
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
        assert!(!text.contains("secret"), "{text}");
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
}
