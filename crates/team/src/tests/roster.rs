use fastnotes_core::id::Id;
use fastnotes_note::cbor::Out;
use fastnotes_vault::env::SystemRng;
use zeroize::Zeroizing;

use super::{admission, cbor, keys, mark, space, spoiled, Space, OTHER, OWNER};
use crate::roster::{Admission, Done, Origin, Role, Roster, Seen, MAX_SEATS};
use crate::seat::{hash, Signing};
use crate::{Refused, Use};

/// A signed entry with this content.
fn entry(space: &Space, number: u32, before: [u8; 32], version: u16, body: &[u8]) -> Vec<u8> {
    let mut file = b"FNTM".to_vec();
    file.extend(version.to_le_bytes());
    file.extend(space.roster.space.0);
    file.extend(number.to_le_bytes());
    file.extend(before);
    file.extend((body.len() as u32).to_le_bytes());
    file.extend(body);
    let signature = space.owner.sign(Use::Member, &file);
    file.extend(signature);
    file
}

/// The next entry, as it should be but for its content.
fn next(space: &Space, body: &[u8]) -> Vec<u8> {
    entry(space, 4, *space.roster.last(), 1, body)
}

struct Seat {
    signing: [u8; 32],
    sealing: [u8; 32],
    role: u64,
    person: Id,
    name: usize,
    invite: Option<Id>,
}

impl Seat {
    fn new() -> Self {
        let keys = keys().public();
        Seat {
            signing: keys.signing,
            sealing: keys.sealing,
            role: 2,
            person: Id([3; 16]),
            name: 43,
            invite: Some(Id([4; 16])),
        }
    }

    fn body(&self) -> Vec<u8> {
        cbor(|out| {
            out.map(7 + usize::from(self.invite.is_some()));
            pair(out, 0, 2);
            bytes(out, 1, &self.signing);
            bytes(out, 2, &self.sealing);
            pair(out, 3, self.role);
            bytes(out, 4, &self.person.0);
            bytes(out, 5, &vec![1; self.name]);
            bytes(out, 6, &[2; 96]);
            if let Some(invite) = self.invite {
                bytes(out, 7, &invite.0);
            }
        })
    }
}

fn pair(out: &mut Out, key: u64, value: u64) {
    out.uint(key);
    out.uint(value);
}

fn bytes(out: &mut Out, key: u64, value: &[u8]) {
    out.uint(key);
    out.bytes(value);
}

#[test]
fn members_are_read_and_get_the_key() {
    let made = space();
    let mut read = Roster::begin(made.roster.space, &made.files[0]).unwrap();
    for file in &made.files[1..] {
        read.add(file).unwrap();
    }
    assert_eq!(read.seats, made.roster.seats);
    assert_eq!((read.len(), read.manager), (3, OWNER));
    assert_eq!(read.hash(1), Some(&hash(&made.files[0]).unwrap()));
    assert_eq!((read.hash(0), read.hash(4)), (None, None));

    let names: Vec<_> = made
        .seats
        .iter()
        .map(|keys| {
            let key = read.key_for(keys).unwrap();
            assert_eq!(key.stored(), made.key.stored());
            let seat = read.seat(keys.public().id()).unwrap();
            read.name(seat, &key).unwrap().to_string()
        })
        .collect();
    assert_eq!(names, ["Ann", "陳"]);
    assert!(read.key_for(&keys()).is_err());
}

/// If this fails, the files of others can no longer be read.
#[test]
fn the_files_stay_as_they_are() {
    let marks: Vec<_> = space().files.iter().map(|file| mark(file)).collect();
    assert_eq!(
        marks,
        ["647ddfed80fff23e", "3241e2c10b509a93", "edfe63e50be683fa"]
    );
}

#[test]
fn nothing_can_be_changed() {
    let made = space();
    let mut roster = Roster::begin(made.roster.space, &made.files[0]).unwrap();
    for bad in spoiled(&made.files[0]) {
        assert!(Roster::begin(made.roster.space, &bad).is_err());
    }
    for file in &made.files[1..] {
        for bad in spoiled(file) {
            assert_eq!(roster.add(&bad), Err(Refused::Damaged));
        }
        roster.add(file).unwrap();
        // Not twice, and the same place is not proof of anything.
        assert!(roster.add(file).is_err());
        assert!(!roster.is_split_by(roster.len(), file));
    }
}

#[test]
fn entries_have_to_follow_the_rules() {
    let made = space();
    let refused = |body: &[u8]| {
        let mut roster = made.roster.clone();
        let result = roster.add(&next(&made, body));
        assert_eq!(roster.len() == 4, result.is_ok());
        result
    };
    let with = |change: &dyn Fn(&mut Seat)| {
        let mut seat = Seat::new();
        change(&mut seat);
        refused(&seat.body())
    };
    assert_eq!(with(&|_| {}), Ok(()));
    let bad = Err(Refused::Damaged);
    let there = made.seats[1].public();
    let changes: [&dyn Fn(&mut Seat); 9] = [
        // The seat is there, or the invitation was used.
        &|seat| (seat.signing, seat.sealing) = (there.signing, there.sealing),
        &|seat| seat.invite = Some(Id([9; 16])),
        // Only the manager is an owner, and nobody has two roles.
        &|seat| seat.role = 1,
        &|seat| seat.person = OWNER,
        &|seat| (seat.person, seat.role) = (OTHER, 3),
        &|seat| seat.role = 0,
        &|seat| seat.role = 4,
        // A name of no letters, and one that is too long.
        &|seat| seat.name = 40,
        &|seat| seat.name = 40 + 1025,
    ];
    for (at, change) in changes.into_iter().enumerate() {
        assert_eq!(with(change), bad, "{at}");
    }
    // A second computer of someone.
    assert_eq!(with(&|seat| seat.person = OTHER), Ok(()));
    assert_eq!(with(&|seat| (seat.person, seat.role) = (OWNER, 1)), Ok(()));

    // Bytes after it, and another beginning.
    assert_eq!(refused(&[Seat::new().body(), vec![0]].concat()), bad);
    let founding = cbor(|out| {
        out.map(5);
        pair(out, 0, 1);
        bytes(out, 1, &made.owner.public());
        for key in 2..5 {
            bytes(out, key, &[1; 32][..if key == 3 { 16 } else { 32 }]);
        }
    });
    assert_eq!(refused(&founding), bad);
    // A space that is no copy cannot be one that is whole.
    let done = cbor(|out| {
        out.map(4);
        pair(out, 0, 3);
        out.uint(1);
        out.array(0);
        pair(out, 2, 1);
        bytes(out, 3, &[0; 32]);
    });
    assert_eq!(refused(&done), bad);
}

#[test]
fn a_later_version_is_told_apart() {
    let made = space();
    let body = Seat::new().body();
    let last = *made.roster.last();
    let add = |file: &[u8]| made.roster.clone().add(file);
    assert_eq!(
        add(&entry(&made, 4, last, 2, &[1, 2, 3])),
        Err(Refused::Newer)
    );
    let unknown = cbor(|out| {
        out.map(1);
        pair(out, 0, 9);
    });
    assert_eq!(add(&next(&made, &unknown)), Err(Refused::Newer));
    // But only in its place, and signed.
    let wrong = [
        entry(&made, 5, last, 2, &body),
        entry(&made, 4, [0; 32], 2, &body),
        entry(&made, 4, last, 0, &body),
    ];
    for file in &wrong {
        assert_eq!(add(file), Err(Refused::Damaged));
    }
    let mut unsigned = entry(&made, 4, last, 2, &body);
    *unsigned.last_mut().unwrap() ^= 1;
    assert_eq!(add(&unsigned), Err(Refused::Damaged));
}

#[test]
fn two_entries_with_one_number_are_found() {
    let made = space();
    let other = entry(
        &made,
        3,
        *made.roster.hash(2).unwrap(),
        1,
        &Seat::new().body(),
    );
    assert!(made.roster.is_split_by(3, &other));
    // Of another number, or not of the owner, or of another space.
    assert!(!made.roster.is_split_by(2, &other));
    assert!(!made.roster.is_split_by(3, &made.files[2]));
    for bad in spoiled(&other) {
        assert!(!made.roster.is_split_by(3, &bad));
    }
    let mut elsewhere = space();
    elsewhere.roster.space = Id([1; 16]);
    let copied = entry(&elsewhere, 3, [0; 32], 1, &Seat::new().body());
    assert!(!made.roster.is_split_by(3, &copied));
}

#[test]
fn there_is_an_end_to_the_seats() {
    let made = space();
    let mut roster = made.roster.clone();
    let mut admit = || {
        let keys = keys();
        let who = admission(&keys, Role::Reader, Id([2; 16]), "x");
        let file = roster.admit(&made.owner, &made.key, &who, &mut SystemRng)?;
        roster.add(&file).unwrap();
        Ok::<_, fastnotes_vault::Error>(())
    };
    for _ in 2..MAX_SEATS {
        admit().unwrap();
    }
    assert!(admit().is_err());
}

#[test]
fn a_wrong_key_is_noticed() {
    let made = space();
    let keys = keys();
    let who = Admission {
        invite: Some(Id([1; 16])),
        ..admission(&keys, Role::Editor, OTHER, "x")
    };
    // The owner cannot make it by mistake.
    let wrong = crate::seat::SpaceKey::new(Id([1; 16]), made.key.stored());
    assert!(made
        .roster
        .admit(&made.owner, &wrong, &who, &mut SystemRng)
        .is_err());
    let wrong = crate::seat::SpaceKey::new(made.roster.space, Zeroizing::new([6; 32]));
    let file = made
        .roster
        .admit(&made.owner, &wrong, &who, &mut SystemRng)
        .unwrap();
    let mut roster = made.roster.clone();
    roster.add(&file).unwrap();
    assert!(roster.key_for(&keys).is_err());
}

#[test]
fn a_copy_says_when_it_is_whole() {
    let owner = Signing::random(&mut SystemRng).unwrap();
    let keys = keys();
    let from = Origin {
        space: Id([1; 16]),
        rebuilt: Some(1),
    };
    let first = admission(&keys, Role::Owner, OWNER, "Ann");
    let key = Zeroizing::new([5; 32]);
    let (mut roster, _, _) =
        Roster::found(&owner, &first, key, Some(from), &mut SystemRng).unwrap();
    assert_eq!(roster.origin, Some(from));
    assert_eq!(
        roster.builder().map(|seat| seat.id),
        Some(keys.public().id())
    );
    let seen = |seat, number| Seen {
        seat: Id([seat; 16]),
        number,
        hash: [1; 32],
    };
    let done = |taken: &[Seen]| Done {
        taken: taken.to_vec(),
        last: 3,
        hash: [2; 32],
    };
    let bad = [
        done(&[seen(2, 1), seen(1, 1)]),
        done(&[seen(1, 1), seen(1, 1)]),
        done(&[seen(1, 0)]),
        Done {
            last: 0,
            ..done(&[])
        },
    ];
    for bad in bad {
        assert!(roster.finish(&owner, bad).is_err());
    }
    let done = done(&[seen(1, 1), seen(2, 5)]);
    let file = roster.finish(&owner, done.clone()).unwrap();
    roster.add(&file).unwrap();
    assert_eq!(roster.done.as_ref(), Some(&done));
    assert!(roster.finish(&owner, done).is_err());
}
