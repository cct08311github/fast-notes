//! Files that belong to a note.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Instant;

use common::{desk, team_desk, write, write_in, TeamDesk};
use fastnotes_app::export::{unpack_any, ArchiveFormat, Room};
use fastnotes_app::files::{disk_name, mark, read};
use fastnotes_app::relate::Related;
use fastnotes_app::vaults::Home;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::Document;
use fastnotes_note::File;
use zeroize::Zeroizing;

fn picked(name: &str, bytes: &[u8]) -> (String, Zeroizing<Vec<u8>>) {
    (name.into(), Zeroizing::new(bytes.to_vec()))
}

fn save(desk: &mut TeamDesk, title: &str, text: &str) {
    let now = Instant::now();
    desk.touched(now);
    desk.save(title, text, now).unwrap();
}

#[test]
fn a_file_is_kept_named_given_out_and_taken_away() {
    let (mut desk, _) = desk();
    // Also as the first thing of a new note.
    desk.begin(Home::Mine).unwrap();
    assert_eq!(desk.related(), [Related::AddFile]);
    let long = vec![7; (1 << 20) + 5];
    let two = [picked("合約 [1].pdf", &long), picked("空.TXT", b"")];
    let files = desk.attach(&two).unwrap();
    assert_eq!(files[0].len, long.len() as u64);
    assert_eq!(*desk.read_file(files[0].id).unwrap(), long);
    assert!(desk.read_file(files[1].id).unwrap().is_empty());

    // Not in the text it can be taken away, in the text it is given out.
    let row = Related::File(files[0].id);
    assert!(desk.related().contains(&row));
    let told = desk.tell(&row);
    assert_eq!(told.0, "合約 [1].pdf　1.1 MB");
    assert!(told.1.contains("拿掉"));
    save(&mut desk, "合約", &format!("見 {}\n", mark(&files[0])));
    assert!(desk.tell(&row).1.contains("另存"));
    save(&mut desk, "合約", "");
    desk.relate(&row).unwrap();
    assert!(desk.file(files[0].id).is_none() && desk.read_file(files[0].id).is_err());
    desk.undo().unwrap();
    assert_eq!(*desk.read_file(files[0].id).unwrap(), long);

    // Of another note it is not to be had by its id.
    write(&mut desk, "別的", &mark(&files[0]));
    assert!(desk.read_file(files[0].id).is_err());
}

#[test]
fn the_files_of_the_team_wait_for_its_keys() {
    let mut desk = team_desk();
    write_in(&mut desk, Home::Team, "共用", "");
    assert!(!desk.related().contains(&Related::AddFile));
    assert!(desk.attach(&[picked("a", b"a")]).is_err());
}

#[test]
fn names_of_files_make_one_mark_and_one_name_on_a_disk() {
    for (name, on_disk) in [
        ("a](a:x) [[n:y]] #標籤.png", "a](a-x) [[n-y]] #標籤.png"),
        ("con.txt", "_con.txt"),
        ("..\\..\\x.exe", "-..-x.exe"),
        ("a\nb", "a b"),
        ("說明.a/b", "說明.a-b"),
        ("", "筆記"),
    ] {
        let file = File {
            id: Id([3; 16]),
            len: 0,
            name: name.into(),
        };
        assert_eq!(disk_name(&file), on_disk);
        let document = Document::parse(format!("前 {} 後", mark(&file))).unwrap();
        let line = &document.lines()[0];
        let marks = line
            .inlines
            .iter()
            .map(|inline| format!("{:?}", inline.kind));
        let marks: Vec<_> = marks.filter(|kind| kind.contains("Id")).collect();
        assert_eq!(marks.len(), 1, "{name}: {marks:?}");
    }
    let long = File {
        id: Id([3; 16]),
        len: 0,
        name: "長".repeat(200) + ".docx",
    };
    assert!(disk_name(&long).ends_with("長.docx"));
}

#[test]
fn files_are_read_whole_or_not_at_all() {
    let folder = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("files");
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.bin"), b"abc").unwrap();
    let paths = [folder.join("a.bin"), folder.clone(), folder.join("none")];
    let read = read(&paths);
    assert_eq!(read[0].name, "a.bin");
    assert_eq!(**read[0].bytes.as_ref().unwrap(), b"abc");
    assert!(read[1].bytes.is_err() && read[2].bytes.is_err());
}

#[test]
fn a_name_that_reorders_letters_is_shown_and_saved_without_that() {
    let (mut desk, _) = desk();
    desk.begin(Home::Mine).unwrap();
    let name = "報告\u{202E}fdp.exe";
    let files = desk.attach(&[picked(name, b"a")]).unwrap();
    assert_eq!(files[0].name, name);
    assert_eq!(disk_name(&files[0]), "報告-fdp.exe");
    let told = desk.tell(&Related::File(files[0].id)).0;
    assert!(!told.contains('\u{202E}') && told.contains("fdp.exe"));
    save(&mut desk, "附件", &format!("見 {}\n", mark(&files[0])));
    let packed = desk.archive(ArchiveFormat::Markdown).unwrap().content;
    let mut room = Room {
        files: 10,
        bytes: 1 << 20,
    };
    for (path, content) in unpack_any(&packed, &mut room).unwrap() {
        assert!(!path.contains('\u{202E}'), "{path}");
        if path.ends_with(".md") {
            let text = String::from_utf8(content).unwrap();
            assert!(!text.contains('\u{202E}') && text.contains("報告-fdp.exe"));
        }
    }
}
