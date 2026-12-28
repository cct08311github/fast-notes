use fastnotes_core::id::Id;
use fastnotes_note::cbor::Out;
use fastnotes_note::{read_vouched, Note, Object, VersionId};
use fastnotes_vault::env::{CountingRng, SystemRng};
use zeroize::Zeroizing;

use super::{cbor, mark, space, spoiled, Space};
use crate::change::{Attached, Change, Copied, Head, Placed, Version};
use crate::roster::Seen;
use crate::seat::encrypt;
use crate::{Refused, Use};

fn note(text: &str) -> Object {
    Object::Note(Box::new(Note {
        title: "a".into(),
        text: text.into(),
        ..Note::new(5)
    }))
}

fn version(object: u8) -> Version {
    Version {
        object: Id([object; 16]),
        parents: Vec::new(),
        vouched: Vec::new(),
        content: Some(note("b")),
        copied: None,
    }
}

fn id(seat: u8, number: u64, index: u32) -> VersionId {
    VersionId {
        seat: Id([seat; 16]),
        number,
        index,
    }
}

/// All that a file can say.
fn change() -> Change {
    let vouched = |first: u8| read_vouched(&[[first; 32], [first + 1; 32]].concat()).unwrap();
    let mut files: Vec<_> = (1..4)
        .map(|key| Attached {
            len: 1000,
            key: Zeroizing::new([key; 32]),
            content: [9; 32],
        })
        .collect();
    files.sort_by_key(|file| file.id().0);
    Change {
        versions: vec![
            version(1),
            Version {
                // By number, though 256 comes before 2 as bytes.
                parents: vec![id(1, 2, 0), id(1, 256, 0), id(1, 256, 1), id(2, 1, 0)],
                vouched: vouched(1),
                ..version(2)
            },
            Version {
                content: None,
                parents: vec![id(1, 1, 0)],
                ..version(3)
            },
            Version {
                copied: Some(Copied {
                    from: id(4, 4, 4),
                    vouched: vouched(3),
                }),
                ..version(4)
            },
        ],
        files,
    }
}

fn head(space: &Space) -> Head {
    Head {
        before: [1; 32],
        roster: space.roster.len(),
        roster_hash: *space.roster.last(),
        seen: vec![Seen {
            seat: space.seats[0].public().id(),
            number: 3,
            hash: [2; 32],
        }],
    }
}

fn file(space: &Space, change: &Change, head: &Head) -> Result<Vec<u8>, fastnotes_vault::Error> {
    let keys = &space.seats[1];
    let seat = (keys.public().id(), &keys.signing);
    let mut rng = CountingRng::default();
    let (file, hash) = change.file(&space.key, seat, 7, head, &mut rng)?;
    assert_eq!(hash, crate::seat::hash(&file).unwrap());
    Ok(file)
}

fn read(space: &Space, file: &[u8]) -> Result<(Head, Change), Refused> {
    let keys = space.seats[1].public();
    let signed = Placed::at(space.roster.space, keys.id(), 7, file)?.signed(&keys.signing)?;
    let head = signed.head()?;
    Ok((head, signed.open(&space.key)?))
}

/// A file whose content is anything, signed and encrypted as it should be.
fn by_hand(space: &Space, version: u16, mut plain: Vec<u8>) -> Vec<u8> {
    let keys = &space.seats[1];
    let seat = keys.public().id();
    let mut file = b"FNTC".to_vec();
    file.extend(version.to_le_bytes());
    file.extend(space.roster.space.0);
    file.extend(seat.0);
    file.extend(7_u64.to_le_bytes());
    file.extend([0; 32]);
    file.extend(3_u32.to_le_bytes());
    file.extend(space.roster.last());
    file.extend(0_u16.to_le_bytes());
    file.extend([4; 24]);
    file.extend((plain.len() as u32 + 16).to_le_bytes());
    let of: [&[u8]; 2] = [&seat.0, &7_u64.to_le_bytes()];
    let key = space.key.sub_key(b"fastnotes/v1/change-key/", &of).unwrap();
    encrypt(&key, &[4; 24], &file, &mut plain).unwrap();
    file.extend(plain);
    let signature = keys.signing.sign(Use::Change, &file);
    file.extend(signature);
    file
}

#[test]
fn a_change_is_read_back() {
    let space = space();
    let (change, head) = (change(), head(&space));
    let file = file(&space, &change, &head).unwrap();
    // If this fails, the files of others can no longer be read.
    assert_eq!(mark(&file), "d6e75da0acded3a4");
    assert_eq!(read(&space, &file), Ok((head, change)));
}

#[test]
fn nothing_can_be_changed_or_moved() {
    let space = space();
    let small = Change {
        versions: vec![version(1)],
        files: Vec::new(),
    };
    let file = file(&space, &small, &head(&space)).unwrap();
    for bad in spoiled(&file) {
        assert_eq!(read(&space, &bad), Err(Refused::Damaged));
    }
    let seat = space.seats[1].public().id();
    let place = space.roster.space;
    assert!(Placed::at(place, seat, 7, &file).is_ok());
    assert!(Placed::at(place, seat, 8, &file).is_err());
    assert!(Placed::at(place, space.seats[0].public().id(), 7, &file).is_err());
    assert!(Placed::at(Id([1; 16]), seat, 7, &file).is_err());
}

#[test]
fn a_later_version_is_told_apart() {
    let space = space();
    let file = by_hand(&space, 2, vec![1, 2, 3]);
    assert_eq!(read(&space, &file), Err(Refused::Newer));
    let file = by_hand(&space, 0, vec![1, 2, 3]);
    assert_eq!(read(&space, &file), Err(Refused::Damaged));
}

#[test]
fn what_others_would_refuse_is_not_written() {
    let space = space();
    let good = head(&space);
    let one = |version: Version| Change {
        versions: vec![version],
        files: Vec::new(),
    };
    let mut twice = change();
    twice.files.insert(0, twice.files[0].clone());
    let space_note = Object::Space(Box::new(fastnotes_note::Space {
        vault: [1; 16],
        key: Zeroizing::new([1; 32]),
        me: Id([1; 16]),
        shared: None,
    }));
    let bad = [
        Change::default(),
        twice,
        one(Version {
            parents: vec![id(1, 1, 1), id(1, 1, 0)],
            ..version(1)
        }),
        one(Version {
            parents: (0..65).map(|index| id(1, 1, index)).collect(),
            ..version(1)
        }),
        one(Version {
            vouched: read_vouched(&[1; 32]).unwrap(),
            content: None,
            ..version(1)
        }),
        one(Version {
            content: Some(space_note),
            ..version(1)
        }),
    ];
    for (at, bad) in bad.iter().enumerate() {
        assert!(file(&space, bad, &good).is_err(), "{at}");
    }

    let own = space.seats[1].public().id();
    let seen = |seat: Id, number| Seen {
        seat,
        number,
        hash: [2; 32],
    };
    let lists = [
        vec![seen(own, 1)],
        vec![seen(Id([2; 16]), 1), seen(Id([1; 16]), 1)],
        vec![seen(Id([2; 16]), 1), seen(Id([2; 16]), 1)],
        vec![seen(Id([2; 16]), 0)],
        vec![seen(Id([2; 16]), 10_000_000_000_000)],
        (0..64).map(|n| seen(Id([n; 16]), 1)).collect(),
    ];
    for seen in lists {
        let head = Head {
            seen,
            ..good.clone()
        };
        assert!(file(&space, &change(), &head).is_err());
    }
}

/// The content that a member can encrypt and sign, but not make others take.
#[test]
fn content_has_one_way_to_be_written() {
    let space = space();
    let versions = |write: &dyn Fn(&mut Out)| {
        cbor(|out| {
            out.map(1);
            out.uint(1);
            write(out);
        })
    };
    let one = |pairs: usize, write: &dyn Fn(&mut Out)| {
        versions(&|out| {
            out.array(1);
            out.map(pairs);
            write(out);
        })
    };
    let object = |out: &mut Out| {
        out.uint(1);
        out.bytes(&[1; 16]);
    };
    let bytes = |out: &mut Out, key, bytes: &[u8]| {
        out.uint(key);
        out.bytes(bytes);
    };
    let read = |plain: Vec<u8>| read(&space, &by_hand(&space, 1, plain));
    let good = note("b").to_bytes().unwrap();
    assert!(read(one(1, &object)).is_ok());
    assert!(read(one(2, &|out| {
        object(out);
        bytes(out, 4, &good);
    }))
    .is_ok());

    let long = "x\n".repeat(300_000);
    let long = note(&long).to_bytes();
    let bad: Vec<Vec<u8>> = vec![
        Vec::new(),
        vec![0xBF],
        // No version, more than there are, and far too many.
        versions(&|out| out.array(0)),
        versions(&|out| out.array(2)),
        versions(&|out| out.array(usize::MAX)),
        // Empty lists are left out.
        one(2, &|out| {
            object(out);
            out.uint(2);
            out.array(0);
        }),
        one(2, &|out| {
            object(out);
            bytes(out, 3, &[]);
        }),
        // Twice, in another order, unknown.
        one(2, &|out| {
            object(out);
            object(out);
        }),
        one(2, &|out| {
            bytes(out, 4, &good);
            object(out);
        }),
        one(2, &|out| {
            object(out);
            bytes(out, 7, &[]);
        }),
        // No object, a content that is none, vouching without content or source.
        one(1, &|out| bytes(out, 4, &good)),
        one(2, &|out| {
            object(out);
            bytes(out, 4, &[1]);
        }),
        one(2, &|out| {
            object(out);
            bytes(out, 3, &[1; 32]);
        }),
        one(2, &|out| {
            object(out);
            bytes(out, 6, &[1; 32]);
        }),
        // Something after it.
        [one(1, &object), vec![0]].concat(),
        // An attachment with an id that is not its own.
        cbor(|out| {
            out.map(2);
            out.uint(1);
            out.array(1);
            out.map(1);
            object(out);
            out.uint(2);
            out.array(1);
            out.array(4);
            out.bytes(&[1; 16]);
            out.uint(5);
            out.bytes(&[2; 32]);
            out.bytes(&[3; 32]);
        }),
    ];
    for (at, bad) in bad.into_iter().enumerate() {
        assert_eq!(read(bad), Err(Refused::Damaged), "{at}");
    }
    // Text of more lines than a note has, if it can be written at all.
    if let Ok(long) = long {
        let plain = one(2, &|out| {
            object(out);
            bytes(out, 4, &long);
        });
        assert_eq!(read(plain), Err(Refused::Damaged));
    }
}

#[test]
fn bytes_by_chance_do_no_harm() {
    let space = space();
    let whole = cbor(|out| {
        out.map(1);
        out.uint(1);
        out.array(1);
        out.map(2);
        out.uint(1);
        out.bytes(&[1; 16]);
        out.uint(4);
        out.bytes(&note("b").to_bytes().unwrap());
    });
    use fastnotes_vault::env::Rng;
    for _ in 0..2_000 {
        let mut random = [0; 4];
        SystemRng.fill(&mut random).unwrap();
        let mut plain = whole.clone();
        let at = usize::from(random[0]) * 256 + usize::from(random[1]);
        let at = at % plain.len();
        plain[at] = random[2];
        if random[3] < 64 {
            plain.truncate(at);
        }
        // Whatever is taken is what was written.
        if let Ok((_, change)) = read(&space, &by_hand(&space, 1, plain.clone())) {
            let again = file(&space, &change, &head(&space)).unwrap();
            assert_eq!(read(&space, &again).unwrap().1, change);
        }
    }
}
