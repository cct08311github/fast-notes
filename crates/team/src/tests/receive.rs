use fastnotes_core::id::Id;
use fastnotes_note::{Note, Object, VersionId};
use fastnotes_vault::env::SystemRng;
use fastnotes_work::NoteKind;
use zeroize::Zeroizing;

use super::{admission, keys, space, Space, OTHER, OWNER};
use crate::change::{Change, Copied, Head, Version};
use crate::receive::{Kept, Received, Refusal, Stop, Wait};
use crate::roster::{Admission, Done, Origin, Role, Roster, Seen};
use crate::seat::Signing;

const NOTE: Id = Id([1; 16]);

fn version(object: Id, parents: &[VersionId]) -> Version {
    let mut note = Note::new(0);
    note.title = "a".into();
    Version {
        object,
        parents: parents.to_vec(),
        vouched: Vec::new(),
        content: Some(Object::Note(Box::new(note))),
        copied: None,
    }
}

fn person(object: Id) -> Version {
    let mut note = Note::new(0);
    note.kind = NoteKind::Person {
        name: "x".into(),
        left: false,
    };
    Version {
        content: Some(Object::Note(Box::new(note))),
        ..version(object, &[])
    }
}

/// The head that the program would write.
fn head(to: &Received, seat: Id) -> Head {
    Head {
        before: to.last(seat).map_or([0; 32], |last| last.hash),
        roster: to.roster().len(),
        roster_hash: *to.roster().last(),
        seen: to.seen(seat),
    }
}

/// A file of this seat with the next number, whatever is in it.
fn file(space: &Space, to: &Received, by: usize, head: &Head, versions: &[Version]) -> Vec<u8> {
    let keys = &space.seats[by];
    let seat = keys.public().id();
    let change = Change {
        versions: versions.to_vec(),
        files: Vec::new(),
    };
    let by = (seat, &keys.signing);
    let file = change.file(&space.key, by, to.next(seat), head, &mut SystemRng);
    file.unwrap().0
}

fn check(space: &Space, to: &Received, by: usize, file: &[u8]) -> Result<Kept, Refusal> {
    let seat = space.seats[by].public().id();
    to.check(&space.key, seat, file).map(|(kept, _)| kept)
}

/// Sends as the program would, and takes it in.
fn send(space: &Space, to: &mut Received, by: usize, versions: &[Version]) -> VersionId {
    let seat = space.seats[by].public().id();
    let bytes = file(space, to, by, &head(to, seat), versions);
    let kept = check(space, to, by, &bytes).unwrap();
    let number = kept.number;
    to.add(kept).unwrap();
    VersionId {
        seat,
        number,
        index: 0,
    }
}

fn admit(space: &mut Space, role: Role, person: Id) -> usize {
    let keys = keys();
    let who = Admission {
        invite: Some(keys.public().id()),
        ..admission(&keys, role, person, "x")
    };
    let entry = space
        .roster
        .admit(&space.owner, &space.key, &who, &mut SystemRng);
    space.roster.add(entry.as_ref().unwrap()).unwrap();
    space.files.push(entry.unwrap());
    space.seats.push(keys);
    space.seats.len() - 1
}

#[test]
fn files_follow_each_other() {
    let space = space();
    let mut to = Received::new(space.roster.clone());
    let [owner, other] = [0, 1].map(|at| space.seats[at].public().id());
    let first = send(&space, &mut to, 0, &[version(NOTE, &[])]);
    let second = send(&space, &mut to, 1, &[version(NOTE, &[first])]);
    let third = version(NOTE, &[first, second]);
    let inner = VersionId { number: 2, ..first };
    let more = [third, version(NOTE, &[inner]), version(OTHER_NOTE, &[])];
    send(&space, &mut to, 0, &more);
    assert_eq!((to.next(owner), to.next(other)), (3, 2));
    let last = VersionId { index: 2, ..inner };
    assert_eq!(to.version(last).unwrap().object, OTHER_NOTE);
    assert_eq!(to.version(VersionId { index: 3, ..inner }), None);
    assert!(to.is_whole());

    // Only the next one fits.
    let kept = to.last(owner).unwrap().clone();
    assert!(to.add(kept).is_err());
}

const OTHER_NOTE: Id = Id([2; 16]);

#[test]
fn what_is_missing_is_waited_for() {
    let mut space = space();
    let before = Received::new(space.roster.clone());
    let late = admit(&mut space, Role::Editor, Id([5; 16]));
    let mut to = Received::new(space.roster.clone());
    let by = space.seats[0].public().id();
    let new = file(&space, &to, late, &head(&to, by), &[version(NOTE, &[])]);
    // The seat is not known yet, and then the entry that its first file names.
    assert_eq!(check(&space, &before, late, &new), Err(Wait::Seat.into()));
    let owners = file(&space, &to, 0, &head(&to, by), &[version(NOTE, &[])]);
    let wait = Err(Wait::Roster(4).into());
    assert_eq!(check(&space, &before, 0, &owners), wait);

    let empty = to.clone();
    let first = send(&space, &mut to, 0, &[version(NOTE, &[])]);
    let seat = space.seats[1].public().id();
    let after = file(&space, &to, 1, &head(&to, seat), &[version(NOTE, &[first])]);
    let wait = Err(Wait::Other(by, 1).into());
    assert_eq!(check(&space, &empty, 1, &after), wait);
    assert!(check(&space, &to, 1, &after).is_ok());

    // By someone who can write to the folder, but has no key.
    let mut bad = after.clone();
    bad[200] ^= 1;
    for bad in [&bad[..], &after[..100], &[], &owners] {
        assert_eq!(check(&space, &to, 1, bad), Err(Wait::File.into()));
    }
}

/// Each by a member with a right key: only that seat is stopped, or waits.
#[test]
fn a_member_can_only_stop_their_own_seat() {
    let mut space = space();
    let reader = admit(&mut space, Role::Reader, Id([6; 16]));
    let mut to = Received::new(space.roster.clone());
    let first = send(
        &space,
        &mut to,
        0,
        &[version(NOTE, &[]), version(OTHER_NOTE, &[])],
    );
    send(&space, &mut to, 1, &[version(NOTE, &[first])]);
    send(&space, &mut to, 0, &[version(NOTE, &[first])]);
    let seat = space.seats[1].public().id();
    let good = head(&to, seat);
    let with = |head: &Head, versions: &[Version]| {
        let bytes = file(&space, &to, 1, head, versions);
        check(&space, &to, 1, &bytes).map(|_| ())
    };
    let plain = [version(NOTE, &[])];
    assert_eq!(with(&good, &plain), Ok(()));
    let bytes = file(&space, &to, reader, &head(&to, Id([0; 16])), &plain);
    // Its own seat is not in what it has seen, so the head is good but for the role.
    assert_eq!(check(&space, &to, reader, &bytes), Err(Stop::Reader.into()));

    let changed = |change: &dyn Fn(&mut Head)| {
        let mut head = good.clone();
        change(&mut head);
        with(&head, &plain)
    };
    assert_eq!(changed(&|h| h.before = [1; 32]), Err(Stop::Forked.into()));
    assert_eq!(
        changed(&|h| h.roster_hash = [1; 32]),
        Err(Stop::Roster.into())
    );
    let earlier = |h: &mut Head| {
        h.roster = 2;
        h.roster_hash = *space.roster.hash(2).unwrap();
    };
    assert_eq!(changed(&earlier), Err(Stop::Roster.into()));
    assert_eq!(
        changed(&|h| h.seen[0].number = 1),
        Err(Wait::Differs(Seen {
            number: 1,
            ..good.seen[0]
        })
        .into())
    );
    assert_eq!(changed(&|h| h.seen.clear()), Err(Stop::Seen.into()));
    let nobody = Seen {
        seat: Id([0; 16]),
        ..good.seen[0]
    };
    assert_eq!(
        changed(&|h| h.seen.insert(0, nobody)),
        Err(Stop::Seen.into())
    );

    let at = |number, index| VersionId {
        number,
        index,
        ..first
    };
    let own = |number, index| VersionId {
        seat,
        number,
        index,
    };
    let parents = [
        // Another object, a file that is not there, a version that is not in it.
        at(1, 1),
        at(3, 0),
        at(1, 2),
        // Of itself, and of what comes after it.
        own(2, 0),
        own(2, 1),
        own(3, 0),
        own(1, 1),
        VersionId {
            seat: Id([0; 16]),
            ..first
        },
    ];
    for parent in parents {
        let bad = version(NOTE, &[parent]);
        assert_eq!(with(&good, &[bad]), Err(Stop::Parents.into()), "{parent:?}");
    }
    assert_eq!(with(&good, &[person(NOTE)]), Err(Stop::Person.into()));
    let gone = Version {
        content: None,
        ..version(OWNER, &[])
    };
    assert_eq!(with(&good, &[gone]), Err(Stop::Person.into()));
    let copied = Version {
        copied: Some(Copied {
            from: first,
            vouched: Vec::new(),
        }),
        ..version(NOTE, &[])
    };
    assert_eq!(with(&good, &[copied]), Err(Stop::Copied.into()));

    // The seat stays stopped, and no other.
    let bytes = file(&space, &to, 1, &good, &plain);
    to.stop(seat, Stop::Person);
    to.stop(seat, Stop::Form);
    assert_eq!(check(&space, &to, 1, &bytes), Err(Stop::Person.into()));
    send(&space, &mut to, 0, &[version(NOTE, &[first])]);
}

/// A version that was not in what the writer had seen is refused, though it is here.
#[test]
fn nothing_is_made_from_what_was_not_seen() {
    let space = space();
    let mut to = Received::new(space.roster.clone());
    let first = send(&space, &mut to, 0, &[version(NOTE, &[])]);
    let seen = head(&to, space.seats[1].public().id());
    let second = send(&space, &mut to, 0, &[version(NOTE, &[first])]);
    let result = |parent| {
        let bytes = file(&space, &to, 1, &seen, &[version(NOTE, &[parent])]);
        check(&space, &to, 1, &bytes).map(|_| ())
    };
    assert_eq!(result(first), Ok(()));
    assert_eq!(result(second), Err(Stop::Parents.into()));
}

#[test]
fn nobody_else_takes_the_place_of_a_person() {
    let mut space = space();
    let mut to = Received::new(space.roster.clone());
    // The owner writes who someone is before they have a seat.
    let coming = Id([5; 16]);
    let named = send(&space, &mut to, 0, &[person(coming)]);
    let seat = space.seats[1].public().id();
    let result = |to: &Received, version: Version| {
        let bytes = file(&space, to, 1, &head(to, seat), &[version]);
        check(&space, to, 1, &bytes).map(|_| ())
    };
    let stop = Err(Stop::Person.into());
    assert_eq!(result(&to, version(coming, &[named])), stop);
    // Something can stand next to it, but not once they are there.
    assert_eq!(result(&to, version(coming, &[])), Ok(()));
    admit(&mut space, Role::Editor, coming);
    let entry = space.files.last().unwrap();
    to.enter(entry).unwrap();
    let bytes = file(&space, &to, 1, &head(&to, seat), &[version(coming, &[])]);
    assert_eq!(check(&space, &to, 1, &bytes).map(|_| ()), stop);
    let members = to.members();
    assert_eq!((members.len(), members[&seat].owner), (3, false));
}

#[test]
fn what_two_versions_were_made_from_is_found() {
    let space = space();
    let mut to = Received::new(space.roster.clone());
    let mut add = |by, parents: &[VersionId]| send(&space, &mut to, by, &[version(NOTE, parents)]);
    let first = add(0, &[]);
    let second = add(0, &[first]);
    let [mine, hers] = [add(0, &[second]), add(1, &[second])];
    let both = add(0, &[mine, hers]);
    let more = add(1, &[mine]);
    let alone = add(1, &[]);
    // Two that each go on from the same two.
    let [left, right] = [add(0, &[mine, hers]), add(1, &[mine, hers])];
    let base = |a: &[VersionId], b: &[VersionId]| to.base(a, b);
    assert_eq!(base(&[mine], &[hers]), Some(second));
    assert_eq!(base(&[both], &[hers]), Some(hers));
    assert_eq!(base(&[both], &[more]), Some(mine));
    assert_eq!(base(&[mine, hers], &[more]), Some(mine));
    assert_eq!(base(&[first], &[both]), Some(first));
    assert_eq!(base(&[alone], &[both]), None);
    assert_eq!(base(&[left], &[right]), None);
    assert_eq!(base(&[], &[mine]), None);
}

#[test]
fn two_files_with_one_number_are_found() {
    let mut space = space();
    let mut to = Received::new(space.roster.clone());
    let seat = space.seats[1].public().id();
    let other = file(
        &space,
        &to,
        1,
        &head(&to, seat),
        &[version(OTHER_NOTE, &[])],
    );
    let fresh = to.clone();
    send(&space, &mut to, 1, &[version(NOTE, &[])]);
    assert!(to.is_split_by(seat, 1, &other));
    assert!(!to.is_split_by(seat, 2, &other));
    assert!(!to.is_split_by(space.seats[0].public().id(), 1, &other));
    let mut bad = other.clone();
    bad[90] ^= 1;
    assert!(!to.is_split_by(seat, 1, &bad));
    // Nothing is known of that number here, so nothing is proved.
    assert!(!fresh.is_split_by(seat, 1, &other));
    // The same seat with the same keys in another space.
    space.key.space = Id([1; 16]);
    let elsewhere = file(
        &space,
        &fresh,
        1,
        &head(&fresh, seat),
        &[version(NOTE, &[])],
    );
    assert!(!to.is_split_by(seat, 1, &elsewhere));
}

#[test]
fn a_copy_is_taken_in_only_as_a_whole() {
    let mut rng = SystemRng;
    let owner = Signing::random(&mut rng).unwrap();
    let seats = vec![keys(), keys()];
    let from = Origin {
        space: Id([1; 16]),
        rebuilt: Some(1),
    };
    let first = admission(&seats[0], Role::Owner, OWNER, "Ann");
    let key = Zeroizing::new([5; 32]);
    let (mut roster, key, _) = Roster::found(&owner, &first, key, Some(from), &mut rng).unwrap();
    let second = admission(&seats[1], Role::Editor, OTHER, "x");
    let entry = roster.admit(&owner, &key, &second, &mut rng).unwrap();
    roster.add(&entry).unwrap();
    let mut space = Space {
        owner,
        seats,
        key,
        roster,
        files: Vec::new(),
    };
    let mut to = Received::new(space.roster.clone());
    assert!(!to.is_whole());
    let [builder, other] = [0, 1].map(|at| space.seats[at].public().id());
    let copied = Version {
        copied: Some(Copied {
            from: VersionId {
                seat: Id([3; 16]),
                number: 1,
                index: 0,
            },
            vouched: Vec::new(),
        }),
        ..version(NOTE, &[])
    };
    let copied = [copied];
    let bytes = file(&space, &to, 0, &head(&to, builder), &copied);
    let early = file(&space, &to, 1, &head(&to, other), &[version(NOTE, &[])]);
    assert_eq!(check(&space, &to, 0, &bytes), Err(Wait::Copy.into()));
    assert_eq!(check(&space, &to, 1, &early), Err(Wait::Copy.into()));

    let done = Done {
        taken: Vec::new(),
        last: 1,
        hash: crate::seat::hash(&bytes).unwrap(),
    };
    let entry = space.roster.finish(&space.owner, done).unwrap();
    space.roster.add(&entry).unwrap();
    to.enter(&entry).unwrap();
    assert!(!to.is_whole());
    to.add(check(&space, &to, 0, &bytes).unwrap()).unwrap();
    assert!(to.is_whole());
    // Later, and by another, nothing is a copy.
    for by in [0, 1] {
        let seat = space.seats[by].public().id();
        let bytes = file(&space, &to, by, &head(&to, seat), &copied);
        assert_eq!(check(&space, &to, by, &bytes), Err(Stop::Copied.into()));
    }
}

/// Four members write at once, and four computers get the files in any order. All take in
/// the same.
#[test]
fn the_order_of_arrival_does_not_matter() {
    let mut space = space();
    for person in [21, 22] {
        admit(&mut space, Role::Editor, Id([person; 16]));
    }
    let mut state = 1_u64;
    let mut random = move |below: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) as usize % below
    };
    let mut computers = vec![Received::new(space.roster.clone()); 4];
    let mut folder: Vec<(usize, u64, Vec<u8>)> = Vec::new();
    for round in 0..400 {
        let who = random(4);
        let seat = space.seats[who].public().id();
        let own = &mut computers[who];
        if random(3) == 0 {
            // From whatever this one knows of the note.
            let known: Vec<_> = own
                .seen(Id([0; 16]))
                .iter()
                .map(|seen| VersionId {
                    seat: seen.seat,
                    number: seen.number,
                    index: 0,
                })
                .collect();
            let mut parents: Vec<_> = known.into_iter().filter(|_| random(2) == 0).collect();
            parents.sort_unstable();
            let bytes = file(
                &space,
                own,
                who,
                &head(own, seat),
                &[version(NOTE, &parents)],
            );
            let kept = check(&space, own, who, &bytes).unwrap();
            folder.push((who, kept.number, bytes));
            own.add(kept).unwrap();
        } else if !folder.is_empty() {
            let (by, number, bytes) = &folder[random(folder.len())];
            if own.next(space.seats[*by].public().id()) == *number {
                match check(&space, own, *by, bytes) {
                    Ok(kept) => own.add(kept).unwrap(),
                    Err(Refusal::Wait(Wait::Other(..))) => {}
                    Err(why) => panic!("{round}: {why:?}"),
                }
            }
        }
    }
    let end: Vec<_> = computers
        .into_iter()
        .map(|mut computer| {
            while folder.iter().any(|(by, number, bytes)| {
                let next = computer.next(space.seats[*by].public().id()) == *number;
                let kept = next
                    .then(|| check(&space, &computer, *by, bytes).ok())
                    .flatten();
                kept.is_some_and(|kept| computer.add(kept).is_ok())
            }) {}
            computer.seen(Id([0; 16]))
        })
        .collect();
    assert_eq!(end[0].len(), 4);
    assert_eq!(
        end[0].iter().map(|seen| seen.number).sum::<u64>(),
        folder.len() as u64
    );
    assert!(end.iter().all(|one| *one == end[0]));
}

#[test]
fn what_is_wrong_already_does_not_wait_for_the_list() {
    let space = space();
    let mut to = Received::new(space.roster.clone());
    send(&space, &mut to, 0, &[version(NOTE, &[])]);
    send(&space, &mut to, 1, &[version(NOTE, &[])]);
    let other = space.seats[1].public().id();
    let mut later = head(&to, other);
    later.roster += 1;
    // It only waits while it may still be right.
    let bytes = file(&space, &to, 1, &later, &[version(NOTE, &[])]);
    let waits = Err(Refusal::Wait(Wait::Roster(later.roster)));
    assert_eq!(check(&space, &to, 1, &bytes), waits);
    // It has seen less than the file before it, whatever the list will say.
    later.seen.clear();
    let bytes = file(&space, &to, 1, &later, &[version(NOTE, &[])]);
    assert_eq!(
        check(&space, &to, 1, &bytes),
        Err(Refusal::Stop(Stop::Seen))
    );
}
