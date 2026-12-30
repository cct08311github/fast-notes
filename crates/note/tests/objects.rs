//! One way to write each object, and nothing else is read.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;
use fastnotes_note::*;
use fastnotes_work::{Light, NoteKind};

fn full(kind: NoteKind) -> Object {
    Object::Note(Box::new(Note {
        title: "週會".into(),
        text: "- [ ] 整理資料 due:2026-12-31 ^k3f9\n".into(),
        kind,
        tags: vec![Id([1; 16]), Id([2; 16])],
        files: vec![File {
            id: Id([3; 16]),
            len: 70_000,
            name: "../圖.png".into(),
        }],
        aliases: vec!["例會".into()],
        sensitive: true,
        origin: Origin::Imported,
        origin_note: "old.md".into(),
        created_ms: 1_767_225_600_000,
    }))
}

fn samples() -> Vec<Object> {
    let date = Date::new(2026, 12, 25).unwrap();
    let month = Month::new(2026, 12).unwrap();
    let mut out: Vec<Object> = [
        NoteKind::Plain,
        NoteKind::Work,
        NoteKind::Meeting {
            date,
            series: Some("週會".into()),
            time: None,
        },
        NoteKind::Project { major: true },
        NoteKind::Goal {
            from: 2026,
            to: Some(2028),
            light: Some(Light::Yellow),
            reason: "等待回覆".into(),
            updated: Some(date),
        },
        NoteKind::Focus {
            from: month,
            to: None,
            goal: Some(Id([4; 16])),
        },
        NoteKind::Person {
            name: "同事甲".into(),
            left: false,
        },
    ]
    .into_iter()
    .map(full)
    .collect();
    out.push(Object::Note(Box::new(Note::new(0))));
    out.push(Object::Tag {
        name: "重要".into(),
    });
    out.push(Object::Template {
        name: "會議".into(),
        text: "## 議題\n".into(),
    });
    out.push(Object::Merged { into: Id([5; 16]) });
    for rescued in [false, true] {
        out.push(Object::Settings(Settings {
            backups: "folder".into(),
            rescued,
        }));
    }
    out
}

#[test]
fn everything_comes_back() {
    for object in samples() {
        let bytes = object.to_bytes().unwrap();
        assert_eq!(Object::from_bytes(&bytes).unwrap(), object);
    }
    assert_eq!(samples()[0].attachments(), [Id([3; 16])]);
}

/// The bytes are fixed: a change of format has to be meant.
#[test]
fn vectors() {
    let settings = |rescued| {
        Object::Settings(Settings {
            backups: String::new(),
            rescued,
        })
    };
    let old = [0xA2, 0, 6, 1, 0x60];
    assert_eq!(**settings(false).to_bytes().unwrap(), old);
    assert_eq!(Object::from_bytes(&old).unwrap(), settings(false));
    assert_eq!(
        **settings(true).to_bytes().unwrap(),
        [0xA3, 0, 6, 1, 0x60, 2, 0xF5]
    );
    // Explicit false is not a second spelling of the original settings.
    assert!(Object::from_bytes(&[0xA3, 0, 6, 1, 0x60, 2, 0xF4]).is_err());
    let tag = Object::Tag { name: "a".into() };
    assert_eq!(**tag.to_bytes().unwrap(), [0xA2, 0, 2, 1, 0x61, b'a']);
    let mut note = Note::new(256);
    note.title = "t".into();
    note.kind = NoteKind::Project { major: true };
    let bytes = Object::Note(Box::new(note)).to_bytes().unwrap();
    assert_eq!(
        **bytes,
        [0xA5, 0, 1, 1, 0x61, b't', 2, 0x60, 3, 0x19, 1, 0, 4, 0x82, 2, 0xF5]
    );
}

#[test]
fn changed_or_cut_bytes_never_read_as_the_same_object() {
    for object in samples() {
        let good = object.to_bytes().unwrap();
        for at in 0..good.len() {
            assert!(Object::from_bytes(&good[..at]).is_err());
            for value in 0..=255u8 {
                let mut bad = good.to_vec();
                if bad[at] == value {
                    continue;
                }
                bad[at] = value;
                // Whatever still reads is written as exactly those bytes.
                if let Ok(other) = Object::from_bytes(&bad) {
                    assert_ne!(other, object);
                    assert_eq!(**other.to_bytes().unwrap(), bad[..]);
                }
            }
        }
        let long = [&good[..], &[0]].concat();
        assert!(Object::from_bytes(&long).is_err());
    }
}

#[test]
fn other_spellings_are_refused() {
    let refused: [&[u8]; 9] = [
        // A tag with a long number, with its keys exchanged, given twice.
        &[0xA2, 0, 0x18, 2, 1, 0x61, b'a'],
        &[0xA2, 1, 0x61, b'a', 0, 2],
        &[0xA3, 0, 2, 1, 0x61, b'a', 1, 0x61, b'a'],
        // An unknown key, an unknown kind of object, no fixed length.
        &[0xA3, 0, 2, 1, 0x61, b'a', 9, 0],
        &[0xA2, 0, 9, 1, 0x61, b'a'],
        &[0xBF, 0, 2, 1, 0x61, b'a', 0xFF],
        // Not UTF-8; a length of nearly everything; nothing.
        &[0xA2, 0, 2, 1, 0x61, 0xFF],
        &[
            0xA2, 0, 2, 1, 0x7B, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        ],
        &[],
    ];
    for bytes in refused {
        assert_eq!(Object::from_bytes(bytes), Err(Damaged), "{bytes:?}");
    }
    // A default that is written out.
    let plain = [0xA5, 0, 1, 1, 0x60, 2, 0x60, 3, 0, 8, 0xF4];
    assert_eq!(Object::from_bytes(&plain), Err(Damaged));
}

#[test]
fn what_is_too_long_is_not_written() {
    // Every name is short enough, but not all of them together.
    let mut many = Note::new(0);
    many.aliases = vec!["名".repeat(340); fastnotes_note::MAX_ITEMS];
    assert!(Object::Note(Box::new(many)).to_bytes().is_err());
    let with = |change: &dyn Fn(&mut Note)| {
        let mut note = Note::new(0);
        change(&mut note);
        Object::Note(Box::new(note)).to_bytes()
    };
    assert!(with(&|n| n.title = "a".repeat(MAX_NAME)).is_ok());
    assert!(with(&|n| n.title = "a".repeat(MAX_NAME + 1)).is_err());
    assert!(with(&|n| n.text = "\n".repeat(19_999)).is_ok());
    assert!(with(&|n| n.text = "\n".repeat(20_000)).is_err());
    assert!(with(&|n| n.text = "a".repeat((4 << 20) + 1)).is_err());
    assert!(with(&|n| n.tags = vec![Id([0; 16]); MAX_ITEMS + 1]).is_err());
}
