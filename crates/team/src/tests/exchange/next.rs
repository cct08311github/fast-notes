//! A space that takes the place of another.

use std::collections::BTreeSet;

use fastnotes_core::date::Date;
use fastnotes_core::syntax::Anchor;
use fastnotes_vault::ErrorKind;
use fastnotes_work::LogState;

use super::*;

const MADE: Id = Id([3; 16]);

/// Makes the space anew with these seats, as far as the owner can without the others.
fn build(old: &mut Computer, keep: &[(Id, Role)]) -> Computer {
    let owner = old.owner.take().unwrap();
    let mut new = build_by(old, owner, copy(&old.keys), keep);
    while new.take_over(old) == Over::Again {}
    new
}

fn build_by(old: &mut Computer, owner: Signing, keys: SeatKeys, keep: &[(Id, Role)]) -> Computer {
    let by = (&owner, &keys);
    let built = old
        .exchange
        .build(&mut old.library, by, keep, &mut SystemRng);
    let built = built.unwrap();
    let mut new = Computer::new(&old.folder, old.me, keys, built.space, &built.list);
    let env = (&SystemClock, &mut SystemRng);
    let done = new.exchange.adopt(&mut new.library, built, env.0, env.1);
    done.unwrap();
    new.owner = Some(owner);
    new
}

/// Goes where the owner went.
fn follow(old: &mut Computer) -> Computer {
    old.sync();
    let next = old.exchange.next().unwrap();
    assert!(old.exchange.is_in(next));
    let list = next.list().to_vec();
    let keys = copy(&old.keys);
    let mut new = Computer::new(&old.folder, old.me, keys, next.space(), &list);
    settle(&mut new, old);
    new
}

fn settle(new: &mut Computer, old: &mut Computer) {
    for _ in 0..50 {
        new.sync();
        if matches!(new.take_over(old), Over::Done(_)) {
            new.sync();
            return;
        }
    }
    panic!("it goes on and on");
}

fn seats(all: &[Computer]) -> Vec<(Id, Role)> {
    all.iter().map(|one| (one.seat(), Role::Editor)).collect()
}

fn said(computer: &Computer, id: Id) -> Vec<LogState> {
    let today = Date::parse("2026-12-25").unwrap();
    computer.library.work().state(id, 0, today).unwrap().logs
}

#[test]
fn all_but_who_has_left_go_on_in_another_space() {
    let (_, mut all) = team(3);
    let hers = all[1].me;
    let text = format!("- [ ] a ^t\n  - [!log] b k:help by:[n:{hers}] ^l\n");
    let mut note = Note::new(0);
    (note.title, note.text) = ("t".into(), text);
    let object = Object::Note(Box::new(note));
    let name = Anchor::parse("l").unwrap();
    all[1].save(Change::Say(MADE, object, name));
    all[1].write(NOTE, "one\n");
    let file = all[2].attach(Id([4; 16]), "plan");
    everyone(&mut all);
    assert_eq!(said(&all[0], MADE), [LogState::Used]);
    // Both versions go along, as nobody has chosen.
    all[1].write(NOTE, "ONE\n");
    all[2].write(NOTE, "zero\n");
    everyone(&mut all);
    let gone = Id([5; 16]);
    all[0].write(gone, "x\n");
    all[0].sync();
    all[0].save(Change::Delete(gone));
    everyone(&mut all);
    assert_eq!(all[0].library.open_choices().len(), 1);

    let mut left = all.pop().unwrap();
    let mut old = all.remove(0);
    let new = build(&mut old, &seats(&all));
    // Nobody hears of it before all is there.
    all[0].sync();
    assert!(all[0].exchange.next().is_none());
    let mut team = vec![new];
    team[0].sync();
    assert!(!team[0].exchange.is_building() && team[0].exchange.troubles().is_empty());

    // What was written since is kept, but goes to the other space only.
    all[0].write(NOTE, "ONE\ntwo\n");
    let new = follow(&mut all[0]);
    assert_eq!(all[0].library.pending().count(), 1);
    team.push(new);
    let new = follow(&mut all[1]);
    team.push(new);
    everyone(&mut team);
    same(&team);
    for one in &mut team {
        one.again();
        assert_eq!(one.exchange.troubles(), []);
        assert_eq!(one.library.pending().count(), 0);
        assert_eq!(said(one, MADE), [LogState::Used]);
        assert_eq!(one.library.states(NOTE).len(), 2);
        assert!(one.exchange.has_file(file) && one.has_all_files());
        assert!(one.text(gone).is_none());
    }
    left.sync();
    assert_eq!(left.exchange.troubles(), [Trouble::Out]);
    // Not even the files that they had the key of can be read there.
    let sealed = team[0].library.sealed(file, 4).unwrap();
    let key = left
        .exchange
        .received()
        .roster()
        .key_for(&left.keys)
        .unwrap();
    let attached = left.exchange.files.get(&file).unwrap().attached.clone();
    assert!(attached.open(&key, &sealed).is_err());
    let next = SpaceKey::new(team[0].space, key.stored());
    assert!(attached.open(&next, &sealed).is_err());

    // It can be done again, and a role can change with it.
    let mut old = team.remove(0);
    let keep = [
        (team[0].seat(), Role::Reader),
        (team[1].seat(), Role::Editor),
    ];
    let mut again = vec![build(&mut old, &keep)];
    again[0].sync();
    again.extend(team.iter_mut().map(follow));
    everyone(&mut again);
    same(&again);
    assert!(!again[1].exchange.may_write());
    assert_eq!(said(&again[1], MADE), [LogState::Used]);
}

#[test]
fn what_the_owner_never_had_is_sent_again() {
    let (_, mut all) = team(1);
    all[1].write(NOTE, "one\n");
    everyone(&mut all);
    // In the folder, but it came after the owner had looked.
    let mut old = all.remove(0);
    let new = build(&mut old, &seats(&all));
    let mut member = all.remove(0);
    member.write(NOTE, "one\ntwo\n");
    member.write(MADE, "made\n");
    member.attach(MADE, "plan");
    member.sync();
    member.write(MADE, "made more\n");
    // The owner had something to say, too.
    old.write(NOTE, "zero\none\n");
    let mut team = vec![new];
    settle(&mut team[0], &mut old);
    team.push(follow(&mut member));
    everyone(&mut team);
    same(&team);
    assert_eq!(team[0].text(NOTE), Some("zero\none\ntwo\n"));
    assert_eq!(team[0].text(MADE), Some("made more\n"));
    assert!(team[0].has_all_files());
    // Doing it once more says nothing new.
    let done = team[1].take_over(&mut member);
    assert!(matches!(done, Over::Done(changed) if changed.is_empty()));
}

#[test]
fn deleting_an_older_version_stays_a_choice_after_rebuilding() {
    let (_, mut all) = team(1);
    all[0].write(NOTE, "one\n");
    everyone(&mut all);
    // This change was made into a file here, but nobody else has it.
    all[1].write(MADE, "draft\n");
    assert!(all[1].trip());
    assert!(!all[1].exchange.is_uploaded());
    all[1].save(Change::Delete(MADE));
    all[1].save(Change::Delete(NOTE));

    // Only the newer version is in the copy. The member never saw it before deleting.
    let mut old = all.remove(0);
    old.write(NOTE, "two\n");
    old.sync();
    let mut new = build(&mut old, &seats(&all));
    new.sync();
    let mut team = [new, follow(&mut all[0])];
    everyone(&mut team);
    for one in &mut team {
        one.again();
        assert_eq!(states(one, NOTE), ["", "two\n"]);
        assert!(one.library.open_choices().contains(&NOTE));
        assert!(one.library.states(MADE).is_empty());
    }
}

#[test]
fn a_copy_that_was_not_finished_goes_on() {
    let (folder, mut all) = team(1);
    all[1].attach(NOTE, "plan");
    everyone(&mut all);
    let mut old = all.remove(0);
    let before = folder.names().len();
    let owner = old.owner.take().unwrap();
    let keys = copy(&old.keys);
    let mut new = build_by(&mut old, owner, keys, &seats(&all));
    // Without the attachments nothing but the list goes there, and not its end.
    new.sync();
    assert_eq!(folder.names().len(), before + 3);
    new.again();
    assert!(new.exchange.is_building());
    assert_eq!(new.take_over(&mut old), Over::Again);
    assert_eq!(new.take_over(&mut old), Over::Again);
    new.again();
    assert_eq!(new.take_over(&mut old), Over::Later);
    for step in 1.. {
        folder.0.borrow_mut().steps = 0;
        folder.0.borrow_mut().fail_at = Some((step, step % 2 == 0));
        new.trip();
        // Looking at all of it takes a few trips on end.
        if step % 7 == 0 {
            new.again();
        }
        let whole = list(&mut folder.clone(), new.space);
        if whole.is_ok_and(|list| list.len() == 4) {
            break;
        }
        assert!(all[0].exchange.next().is_none());
    }
    folder.0.borrow_mut().fail_at = None;
    new.sync();
    let mut member = follow(&mut all[0]);
    assert!(member.has_all_files() && new.has_all_files());
    assert_eq!(new.exchange.troubles(), []);
}

#[test]
fn only_one_space_takes_the_place_of_another() {
    let (_, mut all) = team(1);
    all[1].write(NOTE, "one\n");
    everyone(&mut all);
    let owner = || Signing::from_stored(all[0].owner.as_ref().unwrap().stored());
    let (first, second) = (owner(), owner());
    let mut twin = all[0].copied();
    twin.owner = Some(first);
    let mut third = all[0].copied();
    third.owner = Some(second);
    let keep = seats(&all[1..]);
    // Someone else makes one that says the same.
    let mut other = all[0].copied();
    let stranger = Signing::random(&mut SystemRng).unwrap();
    let mut other = build_by(&mut other, stranger, keys(), &[]);
    while other.take_over(&mut twin) == Over::Again {}
    other.sync();
    assert!(!other.exchange.is_building());
    all[1].sync();
    assert!(all[1].exchange.next().is_none() && all[1].exchange.troubles().is_empty());

    build(&mut twin, &keep).sync();
    all[1].sync();
    assert_eq!(all[1].exchange.next().unwrap().count(), 1);
    build(&mut third, &keep).sync();
    all[1].write(NOTE, "one\ntwo\n");
    all[1].sync();
    assert!(all[1].exchange.next().is_none());
    assert_eq!(all[1].exchange.troubles(), [Trouble::TwoNext]);
    // The owner makes one that counts for more than both.
    all[0].sync();
    build(&mut all[0], &keep).sync();
    all[1].sync();
    assert_eq!(all[1].exchange.next().unwrap().count(), 2);
    assert_eq!(all[1].exchange.troubles(), []);
    let member = follow(&mut all[1]);
    assert_eq!(member.text(NOTE), Some("one\ntwo\n"));
}

#[test]
fn it_is_still_found_after_two_lists() {
    let (folder, mut all) = team(1);
    let owner = all[0].owner.take().unwrap();
    let mut twin = all[0].copied();
    twin.owner = Some(Signing::from_stored(owner.stored()));
    all[0].owner = Some(owner);
    let _ = join(&folder, &mut twin, Role::Editor, Id([6; 16]));
    all[1].sync();
    let last = Spot::Member(twin.exchange.received().roster().len());
    folder.take(twin.space, last);
    let _ = join(&folder, &mut all[0], Role::Editor, Id([5; 16]));
    all[1].write(NOTE, "one\n");
    all[1].sync();
    assert_eq!(all[1].exchange.troubles(), [Trouble::TwoLists]);
    let keep = seats(&all[1..]);
    build(&mut all[0], &keep).sync();
    let member = follow(&mut all[1]);
    assert_eq!(member.text(NOTE), Some("one\n"));
    assert_eq!(member.exchange.troubles(), []);
}

/// The place of the only attachment in the folder of a space.
fn file_in(folder: &Folder, space: Id) -> PathBuf {
    let inner = folder.0.borrow();
    let files = inner.files.keys().filter(|path| {
        let names = path.to_string_lossy();
        names.contains(&space.to_string()) && path.components().any(|c| c.as_os_str() == "att")
    });
    let files: Vec<_> = files.cloned().collect();
    assert_eq!(files.len(), 1);
    files[0].clone()
}

#[test]
fn an_attachment_that_the_owner_lacks_comes_from_who_has_it() {
    let (folder, mut all) = team(2);
    all[1].attach(NOTE, "plan");
    all[1].sync();
    all[2].sync();
    let path = file_in(&folder, all[0].space);
    folder.0.borrow_mut().files.remove(&path);
    all[0].sync();
    all[0].sync();
    assert_eq!(all[0].exchange.lacking(), 1);
    assert_eq!(all[0].exchange.troubles(), [Trouble::Absent(1)]);
    let mut old = all.remove(0);
    let mut team = vec![build(&mut old, &seats(&all))];
    team[0].sync();
    assert!(!team[0].exchange.is_building());

    // Whoever comes first brings it, even if it stops on the way.
    all[0].sync();
    let next = all[0].exchange.next().unwrap();
    let (space, list) = (next.space(), next.list().to_vec());
    let keys = copy(&all[0].keys);
    let mut new = Computer::new(&folder, all[0].me, keys, space, &list);
    new.sync();
    while new.take_over(&mut all[0]) == Over::Again {}
    // Nor does it help to put something else there first.
    let file = new.exchange.files.values().next().unwrap();
    folder.put(space, Spot::File(file.attached.clone()), b"x");
    new.again();
    new.sync();
    assert_eq!(new.exchange.repaired(), None);
    let names = folder.names();
    assert!(names.iter().any(|name| name.ends_with(".bad")));
    team.push(new);
    assert!(team[1].has_all_files());
    team.push(follow(&mut all[1]));
    everyone(&mut team);
    for one in &mut team {
        assert!(one.has_all_files());
        assert_eq!(one.exchange.troubles(), []);
    }
}

#[test]
fn what_was_brought_over_once_does_not_come_back() {
    let (_, mut all) = team(1);
    all[1].write(NOTE, "one\n");
    everyone(&mut all);
    let mut old = all.remove(0);
    let mut team = vec![build(&mut old, &seats(&all))];
    team[0].sync();
    all[0].write(NOTE, "one\ntwo\n");
    team.push(follow(&mut all[0]));
    everyone(&mut team);
    // The vault of before could not be removed, and is still there the next time.
    team[1].write(NOTE, "three\n");
    everyone(&mut team);
    team[1].again();
    let done = team[1].take_over(&mut all[0]);
    assert!(matches!(done, Over::Done(changed) if changed.is_empty()));
    assert_eq!(team[1].library.pending().count(), 0);
    assert_eq!(team[1].text(NOTE), Some("three\n"));
}

#[test]
fn who_has_the_other_file_of_a_seat_goes_along() {
    for stays in [false, true] {
        let (folder, mut all) = team(2);
        everyone(&mut all);
        let mut twin = all[1].copied();
        all[1].write(NOTE, "one\n");
        all[1].sync();
        all[0].sync();
        let (seat, space) = (all[1].seat(), all[1].space);
        let spot = |all: &[Computer]| {
            let last = all[0].exchange.received().last(seat).unwrap().number;
            Spot::Change(seat, last)
        };
        let first = folder.take(space, spot(&all));
        twin.write(NOTE, "other\n");
        twin.sync();
        all[2].sync();
        assert_eq!(all[2].text(NOTE), Some("other\n"));
        all[2].write(NOTE, "other\nmore\n");
        if stays {
            // Both are seen, so that nothing more is taken from this seat.
            folder.take(space, spot(&all));
            folder.put(space, spot(&all), &first);
            all[2].exchange.repair();
            all[2].sync();
        }
        let mut old = all.remove(0);
        let keep = if stays { &all[..] } else { &all[1..] };
        let mut new = build(&mut old, &seats(keep));
        new.sync();
        all[1].sync();
        let next = all[1].exchange.next().unwrap();
        assert_eq!(all[1].exchange.split_in(next), BTreeSet::from([seat]));
        let mut team = vec![new, follow(&mut all[1])];
        everyone(&mut team);
        same(&team);
        // What it was made from is not what is here, so both stay.
        let states = team[0].library.states(NOTE);
        let texts = states.iter().map(|(_, object)| match object {
            Some(Object::Note(note)) => note.text.as_str(),
            _ => "",
        });
        let texts: BTreeSet<&str> = texts.collect();
        assert_eq!(texts, BTreeSet::from(["one\n", "other\nmore\n"]));
    }
}

#[test]
fn who_missed_two_spaces_brings_what_nobody_had() {
    let (folder, mut all) = team(1);
    all[1].write(NOTE, "one\n");
    everyone(&mut all);
    let member = all.pop().unwrap();
    let mut old = all.pop().unwrap();
    old.write(Id([9; 16]), "seen\n");
    old.sync();
    let mut member = {
        let mut member = member;
        member.sync();
        member
    };
    let mut second = build(&mut old, &[(member.seat(), Role::Editor)]);
    // It is in the folder, but too late.
    member.write(MADE, "late\n");
    member.sync();
    assert!(member.exchange.is_uploaded());
    second.sync();
    second.write(NOTE, "one\ntwo\n");
    second.sync();
    let mut third = build(&mut second, &[]);
    third.sync();
    let mut new = anew(&folder, &mut third, member.me);
    settle(&mut new, &mut member);
    let mut team = [third, new];
    everyone(&mut team);
    same(&team);
    assert_eq!(team[0].text(MADE), Some("late\n"));
    // Nobody can say whether the one in between was made with this, so that the user
    // chooses.
    assert_eq!(states(&team[0], NOTE), ["one\n", "one\ntwo\n"]);
    assert_eq!(states(&team[0], Id([9; 16])), ["seen\n"]);
}

/// The versions of a note that no other took the place of.
fn states(of: &Computer, id: Id) -> Vec<String> {
    let states = of.library.states(id).into_iter();
    let text = |object: Option<&Object>| match object {
        Some(Object::Note(note)) => note.text.clone(),
        _ => String::new(),
    };
    let mut texts: Vec<_> = states.map(|(_, object)| text(object)).collect();
    texts.sort_unstable();
    texts
}

#[test]
fn what_only_another_computer_of_the_owner_had_seen_is_not_lost() {
    let (folder, mut all) = team(1);
    let mut other = join(&folder, &mut all[0], Role::Owner, OWNER);
    other.sync();
    let mut member = all.pop().unwrap();
    let mut old = all.pop().unwrap();
    old.sync();
    let mut second = build(&mut old, &[(member.seat(), Role::Editor)]);
    member.write(MADE, "late\n");
    member.sync();
    other.sync();
    other.write(NOTE, "theirs\n");
    other.sync();
    member.sync();
    second.sync();
    let mut third = build(&mut second, &[]);
    third.sync();
    let mut new = anew(&folder, &mut third, member.me);
    settle(&mut new, &mut member);
    third.sync();
    assert_eq!(third.text(MADE), Some("late\n"));
}

#[test]
fn what_someone_changed_who_comes_without_it_is_as_it_was_before() {
    let (folder, mut all) = team(2);
    let mut gone = all.pop().unwrap();
    let mut member = all.pop().unwrap();
    let mut old = all.pop().unwrap();
    let mut second = build(&mut old, &[(member.seat(), Role::Editor)]);
    member.write(MADE, "late\n");
    member.sync();
    gone.sync();
    gone.write(MADE, "late\nchanged\n");
    gone.sync();
    member.sync();
    assert_eq!(member.text(MADE), Some("late\nchanged\n"));
    second.sync();
    let mut third = build(&mut second, &[]);
    third.sync();
    // The one who changed it is there again, but has lost everything.
    anew(&folder, &mut third, gone.me).sync();
    let mut new = anew(&folder, &mut third, member.me);
    settle(&mut new, &mut member);
    third.sync();
    assert_eq!(third.text(MADE), Some("late\n"));
}

#[test]
fn who_may_only_read_from_now_on_keeps_what_was_not_sent() {
    let (_, mut all) = team(1);
    everyone(&mut all);
    let mut old = all.remove(0);
    let mut new = build(&mut old, &[(all[0].seat(), Role::Reader)]);
    new.sync();
    all[0].write(NOTE, "mine\n");
    let mut member = follow(&mut all[0]);
    member.again();
    member.sync();
    assert_eq!(member.text(NOTE), Some("mine\n"));
    assert_eq!(member.library.pending().count(), 1);
    new.sync();
    assert_eq!(new.text(NOTE), None);
}

#[test]
fn one_that_was_never_finished_counts() {
    let (_, mut all) = team(1);
    let owner = all[0].owner.take().unwrap();
    let again = Signing::from_stored(owner.stored());
    let keep = seats(&all[1..]);
    let own = copy(&all[0].keys);
    build_by(&mut all[0], owner, own, &keep).sync();
    all[0].sync();
    assert!(all[0].exchange.next().is_none());
    all[0].owner = Some(again);
    build(&mut all[0], &keep).sync();
    all[1].sync();
    assert_eq!(all[1].exchange.next().unwrap().count(), 2);
}

#[test]
fn a_space_without_anything_is_not_made_anew() {
    let (_, all) = team(0);
    let one = &all[0];
    let list = one.exchange.list(&one.library).unwrap();
    let folder = Folder::default();
    let mut bare = Computer::new(&folder, one.me, copy(&one.keys), one.space, &list);
    let by = (one.owner.as_ref().unwrap(), &one.keys);
    let built = bare
        .exchange
        .build(&mut bare.library, by, &[], &mut SystemRng);
    assert_eq!(built.unwrap_err().kind, ErrorKind::NotFound);
}

#[test]
fn many_attachments_go_into_several_files_of_the_copy() {
    let (_, mut all) = team(1);
    for id in [Id([40; 16]), Id([41; 16])] {
        attach_many(&mut all[0], id, MAX_PARTS / 2 + 1);
        all[0].sync();
    }
    let mut old = all.remove(0);
    let mut team = vec![build(&mut old, &seats(&all))];
    team[0].sync();
    team.push(follow(&mut all[0]));
    everyone(&mut team);
    // They come a few hundred at a time.
    for _ in 0..30 {
        team[1].sync();
    }
    assert_eq!(team[1].exchange.lacking(), 0);
    for one in &mut team {
        for id in [Id([40; 16]), Id([41; 16])] {
            let files = &one.library.note(id).unwrap().files;
            assert_eq!(files.len(), MAX_PARTS / 2 + 1);
            assert!(files.iter().all(|file| one.exchange.has_file(file.id)));
        }
        assert_eq!(one.exchange.troubles(), []);
    }
}

/// Takes the space out of the folder, and gives what was there.
fn remove_space(folder: &Folder, space: Id) -> BTreeMap<PathBuf, Vec<u8>> {
    let spot = Spot::Member(1).path(space);
    let root = spot.parent().unwrap().parent().unwrap();
    let files = &mut folder.0.borrow_mut().files;
    let taken: BTreeMap<_, _> = files
        .iter()
        .filter(|(path, _)| path.starts_with(root))
        .map(|(path, file)| (path.clone(), file.clone()))
        .collect();
    files.retain(|path, _| !path.starts_with(root));
    taken
}

#[test]
fn nothing_more_goes_into_a_space_that_another_took_the_place_of() {
    let (folder, mut all) = team(2);
    all[1].write(NOTE, "one\n");
    everyone(&mut all);
    let mut left = all.pop().unwrap();
    let mut old = all.remove(0);
    // The owner also has what was here before the space was made anew.
    let mut back = old.copied();
    let owner = old.owner.as_ref().unwrap();
    back.owner = Some(Signing::from_stored(owner.stored()));
    let mut new = build(&mut old, &seats(&all));
    new.sync();
    let mut member = all.remove(0);
    member.sync();
    left.sync();
    assert!(member.exchange.next().is_some());
    remove_space(&folder, new.space);
    for one in [&mut member, &mut left] {
        let before = folder.names();
        one.sync();
        one.write(NOTE, "two\n");
        one.sync();
        one.again();
        one.sync();
        assert!(!one.exchange.writes());
        assert!(one.exchange.troubles().contains(&Trouble::Replaced));
        assert_eq!(one.library.pending().count(), 1);
        assert_eq!(folder.names(), before);
    }
    // The owner can still make another, which counts further, and those who saw the
    // first go there. One who never saw it has to do so twice to count further.
    back.again();
    back.sync();
    let keep = [(member.seat(), Role::Editor)];
    let owner = back.owner.as_ref().unwrap().stored();
    build(&mut back, &keep).sync();
    back.owner = Some(Signing::from_stored(owner));
    back.sync();
    let mut again = build(&mut back, &keep);
    again.sync();
    let new = follow(&mut member);
    assert_eq!(new.exchange.troubles(), []);
    assert_eq!(new.exchange.received().roster().space, again.space);
}

#[test]
fn a_space_seen_that_could_not_be_stored_counts_even_when_it_is_gone() {
    use fastnotes_vault::disk::Fault;
    let (folder, mut all) = team(1);
    all[0].write(NOTE, "one\n");
    everyone(&mut all);
    let mut old = all.remove(0);
    let mut new = build(&mut old, &seats(&all));
    new.sync();
    let mut member = all.remove(0);
    let errand = member
        .exchange
        .errand(&mut member.library, false, Vec::new());
    let found = errand
        .unwrap()
        .unwrap()
        .run(&mut member.folder, &mut SystemRng);
    member.disk.0.borrow_mut().fail_at(0, Fault::Once);
    let env = (&SystemClock, &mut SystemRng);
    let taken = member
        .exchange
        .take(&mut member.library, found, env.0, env.1);
    assert!(taken.is_err());
    member.disk.0.borrow_mut().heal();
    remove_space(&folder, new.space);
    assert!(!member.exchange.writes());
    member.write(NOTE, "two\n");
    let before = folder.names();
    member.sync();
    assert_eq!(folder.names(), before);
    // Opened again, or with another folder, it has not looked yet: nothing is written,
    // and it is not said to be gone before the folder was listed.
    member.again();
    assert!(!member.exchange.writes());
    assert!(!member.exchange.troubles().contains(&Trouble::Replaced));
    member.sync();
    assert!(member.exchange.troubles().contains(&Trouble::Replaced));
    member.exchange.forget_folder();
    assert!(!member.exchange.writes());
    assert!(!member.exchange.troubles().contains(&Trouble::Replaced));
    member.sync();
    assert!(member.exchange.troubles().contains(&Trouble::Replaced));
}

#[test]
fn an_owner_who_saw_the_space_that_is_gone_counts_past_it() {
    let (folder, mut all) = team(1);
    all[0].write(NOTE, "one\n");
    everyone(&mut all);
    let mut back = all[0].copied();
    let mut old = all.remove(0);
    let mut new = build(&mut old, &seats(&all));
    new.sync();
    back.sync();
    let first = back.exchange.next().unwrap().count();
    remove_space(&folder, new.space);
    back.again();
    back.sync();
    assert!(back.exchange.troubles().contains(&Trouble::Replaced));
    back.owner = new.owner.take();
    let mut next = build(&mut back, &seats(&all));
    next.sync();
    all[0].sync();
    assert_eq!(all[0].exchange.next().unwrap().count(), first + 1);
}

#[test]
fn a_check_that_was_under_way_is_not_the_last_one() {
    let (folder, mut all) = team(1);
    all[0].write(NOTE, "one\n");
    everyone(&mut all);
    let mut old = all.remove(0);
    let mut new = build(&mut old, &seats(&all));
    // The user asks for a check before anything of it is in the folder.
    new.exchange.repair();
    new.trip();
    assert!(new.exchange.is_building());
    let own = Spot::Change(new.seat(), 1);
    let file = folder.take(new.space, own.clone());
    folder.put(new.space, own.clone(), b"x");
    new.sync();
    assert!(!new.exchange.is_building());
    assert_eq!(folder.get(new.space, own), Some(file));
}

#[test]
fn a_disk_that_fails_leaves_what_was_known_of_the_folder() {
    use fastnotes_vault::disk::Fault;
    let (_, mut all) = team(1);
    all[0].write(NOTE, "one\n");
    everyone(&mut all);
    let mut old = all.remove(0);
    let mut new = build(&mut old, &seats(&all));
    new.sync();
    let mut member = all.remove(0);
    member.sync();
    new.write(MADE, "made\n");
    member.exchange.repair();
    member.write(NOTE, "one\ntwo\n");
    assert!(member.exchange.next().is_some());
    let errand = member
        .exchange
        .errand(&mut member.library, false, Vec::new());
    let mut found = errand
        .unwrap()
        .unwrap()
        .run(&mut member.folder, &mut SystemRng);
    // Something that has to be stored, so that the disk is asked.
    found.copied = true;
    member.disk.0.borrow_mut().fail_at(0, Fault::Stop);
    let env = (&SystemClock, &mut SystemRng);
    let taken = member
        .exchange
        .take(&mut member.library, found, env.0, env.1);
    assert!(taken.is_err());
    member.disk.0.borrow_mut().heal();
    assert!(member.exchange.next().is_some());
    assert!(member.exchange.repaired().is_some());
}

#[test]
fn what_cannot_be_read_of_the_old_space_is_left_and_the_rest_comes() {
    let (_, mut all) = team(1);
    all[1].write(NOTE, "one\n");
    everyone(&mut all);
    all[1].write(NOTE, "two\n");
    // Made into a file, and not in the folder yet.
    assert!(all[1].trip());
    all[1].write(MINE, "waits\n");
    let mut old = all.remove(0);
    let mut new = build(&mut old, &seats(&all));
    new.sync();
    let mut member = all.remove(0);
    let seat = member.seat();
    let number = member.exchange.received().next(seat) - 1;
    let original = member.exchange.originals[&(seat, number)].id;
    let path = fastnotes_vault::attachment::path(&member.layout, &original.0);
    member.disk.0.borrow_mut().remove(&path).unwrap();
    member.sync();
    let list = member.exchange.next().unwrap().list().to_vec();
    let space = member.exchange.next().unwrap().space();
    let mut there = Computer::new(
        &member.folder.clone(),
        member.me,
        copy(&member.keys),
        space,
        &list,
    );
    settle(&mut there, &mut member);
    assert_eq!(there.exchange.left_behind(), 1);
    assert_eq!(there.text(NOTE), Some("one\n"));
    assert_eq!(there.text(MINE), Some("waits\n"));
    // Also when it is done once more, as after a crash.
    there.again();
    assert!(matches!(there.take_over(&mut member), Over::Done(_)));
    assert_eq!(there.exchange.left_behind(), 1);
}

#[test]
fn no_seat_is_let_into_a_space_that_another_took_the_place_of() {
    let (_, mut all) = team(1);
    all[0].write(NOTE, "one\n");
    everyone(&mut all);
    let mut back = all[0].copied();
    let owner = all[0].owner.as_ref().unwrap();
    let owner = Signing::from_stored(owner.stored());
    let mut old = all.remove(0);
    let mut new = build(&mut old, &seats(&all));
    new.sync();
    back.sync();
    let keys = SeatKeys::random(&mut SystemRng).unwrap();
    let who = Admission {
        keys: keys.public(),
        role: Role::Editor,
        person: back.me,
        name: "a",
        invite: None,
    };
    let env = (&SystemClock, &mut SystemRng);
    let done = back
        .exchange
        .admit(&mut back.library, &owner, &who, env.0, env.1);
    let Err(fastnotes_note::library::SaveError::Store(error)) = done else {
        panic!("{done:?}");
    };
    assert_eq!(error.kind, ErrorKind::ReadOnly);
}

/// The names and contents of all files of a space.
fn files_of(folder: &Folder, space: Id) -> BTreeMap<PathBuf, Vec<u8>> {
    let spot = Spot::Member(1).path(space);
    let root = spot.parent().unwrap().parent().unwrap();
    let files = &folder.0.borrow().files;
    let there = files.iter().filter(|(path, _)| path.starts_with(root));
    there
        .map(|(path, file)| (path.clone(), file.clone()))
        .collect()
}

#[test]
fn the_first_trip_that_sees_a_successor_writes_nothing_into_the_space() {
    for owner in [false, true] {
        let (folder, mut all) = team(2);
        everyone(&mut all);
        let mut left = all.pop().unwrap();
        let mut member = all.pop().unwrap();
        let mut old = all.pop().unwrap();
        // Made into a file with an attachment, and not in the folder yet.
        member.attach(NOTE, "plan");
        assert!(member.trip());
        assert!(!member.exchange.is_uploaded());
        if owner {
            // Also what has the list to see to, and is to put back what is missing.
            member.owner = Some(Signing::from_stored(old.owner.as_ref().unwrap().stored()));
            folder.take(member.space, Spot::Member(1));
            member.exchange.repair();
        }
        let mut new = build(&mut old, &[(member.seat(), Role::Editor)]);
        new.sync();
        let before = files_of(&folder, member.space);
        member.sync();
        member.again();
        member.sync();
        left.sync();
        assert!(files_of(&folder, member.space) == before, "{owner}");
        assert!(member.exchange.next().is_some());
        member.owner = None;
        let moved = follow(&mut member);
        let mut team = vec![new, moved];
        everyone(&mut team);
        same(&team);
        assert!(team[0].library.note(NOTE).is_some());
        assert!(team[0].has_all_files());
    }
}

#[test]
fn a_retired_seat_takes_in_what_its_other_computer_writes_later() {
    let (folder, mut all) = team(1);
    everyone(&mut all);
    let mut old = all.remove(0);
    let mut new = build(&mut old, &seats(&all));
    new.sync();
    let list = new.exchange.list(&new.library).unwrap();
    let keys = copy(&new.keys);
    let mut other = Computer::begun(&folder, new.me, keys, new.space, &list, true);
    other.sync();
    assert!(other.exchange.received().is_whole());
    new.write(MADE, "later\n");
    new.sync();
    other.sync();
    assert_eq!(other.text(MADE), Some("later\n"));
    assert_eq!(other.exchange.troubles(), [Trouble::Copied]);
}

#[test]
fn which_space_was_seen_is_kept_besides_its_count() {
    let (folder, mut all) = team(1);
    all[0].write(NOTE, "one\n");
    everyone(&mut all);
    let mut back = all[0].copied();
    let mut old = all.remove(0);
    let mut member = all.remove(0);
    let owner = old.owner.as_ref().unwrap().stored();
    back.owner = Some(Signing::from_stored(owner.clone()));
    let keep = [(member.seat(), Role::Editor)];
    let mut first = build(&mut old, &keep);
    first.sync();
    member.sync();
    let seen = first.space;
    assert_eq!(member.exchange.next().unwrap().space(), seen);

    // Another one with the same count, after the one that was seen is gone.
    let files = remove_space(&folder, seen);
    let mut same_count = build(&mut back, &keep);
    same_count.sync();
    member.again();
    member.sync();
    assert!(member.exchange.next().is_none());
    assert!(member.exchange.troubles().contains(&Trouble::ChangedNext));
    assert!(!member.exchange.writes());

    // The one that was seen is back.
    remove_space(&folder, same_count.space);
    folder.0.borrow_mut().files.extend(files);
    member.sync();
    assert_eq!(member.exchange.next().unwrap().space(), seen);

    // A higher count.
    back.owner = Some(Signing::from_stored(owner.clone()));
    back.again();
    back.sync();
    let mut higher = build(&mut back, &keep);
    higher.sync();
    member.sync();
    assert_eq!(member.exchange.next().unwrap().space(), higher.space);
    assert_eq!(member.exchange.next().unwrap().count(), 2);

    // A lower one, once the higher is gone.
    remove_space(&folder, higher.space);
    member.again();
    member.sync();
    assert!(member.exchange.next().is_none());
    assert!(member.exchange.troubles().contains(&Trouble::Replaced));
}

#[test]
fn two_of_one_count_stay_in_doubt_even_when_that_cannot_be_stored() {
    use fastnotes_vault::disk::Fault;
    let (folder, mut all) = team(1);
    all[0].write(NOTE, "one\n");
    everyone(&mut all);
    let mut back = all[0].copied();
    let mut old = all.remove(0);
    let mut member = all.remove(0);
    back.owner = Some(Signing::from_stored(old.owner.as_ref().unwrap().stored()));
    let keep = [(member.seat(), Role::Editor)];
    let mut built = build(&mut old, &keep);
    built.sync();
    member.sync();
    let first = built.space;
    assert_eq!(member.exchange.next().unwrap().space(), first);

    let mut second = build(&mut back, &keep);
    second.sync();
    let errand = member
        .exchange
        .errand(&mut member.library, false, Vec::new());
    let found = errand
        .unwrap()
        .unwrap()
        .run(&mut member.folder, &mut SystemRng);
    member.disk.0.borrow_mut().fail_at(0, Fault::Once);
    let env = (&SystemClock, &mut SystemRng);
    let taken = member
        .exchange
        .take(&mut member.library, found, env.0, env.1);
    assert!(taken.is_err());
    member.disk.0.borrow_mut().heal();
    // What the vault has names the first one, which must not be followed for that.
    remove_space(&folder, second.space);
    for again in [false, true] {
        if again {
            member.again();
        }
        member.sync();
        assert!(member.exchange.next().is_none());
        assert_eq!(member.exchange.troubles(), [Trouble::TwoNext]);
    }
}

#[test]
fn what_could_be_read_counts_although_nothing_could_be_written() {
    let (folder, mut all) = team(1);
    everyone(&mut all);
    all[1].write(NOTE, "mine\n");
    assert!(all[1].trip());
    let from = all[0].seat();
    all[1].exchange.load.insert(from, (5, 5));
    folder.0.borrow_mut().read_only = true;
    all[1].trip();
    assert!(!all[1].exchange.is_uploaded());
    assert_eq!(all[1].exchange.load.get(&from), None);
}

#[test]
fn a_seat_may_be_in_the_list_although_admitting_it_failed() {
    use fastnotes_vault::disk::Fault;
    let mut stored = false;
    for at in 0..40 {
        let (_, mut all) = team(0);
        let one = &mut all[0];
        let new = keys();
        let who = admission(&new, Role::Owner, one.me, "Ann");
        let owner = one.owner.take().unwrap();
        one.disk.0.borrow_mut().fail_at(at, Fault::Once);
        let done = one
            .exchange
            .admit(&mut one.library, &owner, &who, &SystemClock, &mut SystemRng);
        one.disk.0.borrow_mut().heal();
        if done.is_ok() {
            continue;
        }
        one.again();
        stored |= one
            .exchange
            .received()
            .roster()
            .seat(new.public().id())
            .is_some();
    }
    // So that who asked for it must look again before the keys are given up.
    assert!(stored);
}

#[test]
fn two_of_one_count_stay_in_doubt_after_one_is_gone() {
    let (folder, mut all) = team(1);
    all[0].write(NOTE, "one\n");
    everyone(&mut all);
    let owner = || Signing::from_stored(all[0].owner.as_ref().unwrap().stored());
    let (first, second) = (owner(), owner());
    let mut twin = all[0].copied();
    twin.owner = Some(first);
    let mut third = all[0].copied();
    third.owner = Some(second);
    let keep = seats(&all[1..]);
    build(&mut twin, &keep).sync();
    let gone = build(&mut third, &keep);
    let gone_space = gone.space;
    let mut gone = gone;
    gone.sync();
    all[1].sync();
    assert_eq!(all[1].exchange.troubles(), [Trouble::TwoNext]);
    remove_space(&folder, gone_space);
    for again in [false, true] {
        if again {
            all[1].again();
        }
        all[1].sync();
        assert!(all[1].exchange.next().is_none());
        assert_eq!(all[1].exchange.troubles(), [Trouble::TwoNext]);
        assert!(!all[1].exchange.writes());
    }
    // One with a higher count settles it.
    all[0].sync();
    build(&mut all[0], &keep).sync();
    all[1].sync();
    assert_eq!(all[1].exchange.next().unwrap().count(), 2);
    assert_eq!(all[1].exchange.troubles(), []);
}

#[test]
fn a_file_that_cannot_be_read_while_a_copy_is_checked_waits_for_the_next_time() {
    use fastnotes_vault::disk::Fault;
    let mut stalled = 0;
    for at in 0.. {
        let (folder, mut all) = team(1);
        all[1].write(NOTE, "one\n");
        everyone(&mut all);
        let mut old = all.remove(0);
        let mut new = build(&mut old, &seats(&all));
        // All is there, and the check has begun.
        while !new.exchange.is_uploaded() {
            new.trip();
        }
        folder.take(new.space, Spot::Change(new.seat(), 1));
        // Until it has seen that one is gone.
        new.trip();
        assert!(new.exchange.repaired().unwrap().left() > 0);
        new.disk.0.borrow_mut().fail_at(at, Fault::Once);
        let errand = new.exchange.errand(&mut new.library, true, Vec::new());
        let reached = new.disk.0.borrow().operations() > at;
        new.disk.0.borrow_mut().heal();
        if !reached {
            break;
        }
        let Ok(Some(errand)) = errand else {
            continue;
        };
        if !errand.stalled {
            continue;
        }
        stalled += 1;
        let found = errand.run(&mut new.folder, &mut SystemRng);
        let env = (&SystemClock, &mut SystemRng);
        let taken = new.exchange.take(&mut new.library, found, env.0, env.1);
        assert!(!taken.unwrap().1, "{at}");
        // Once it can be read it is put there, and the check ends.
        new.sync();
        assert!(folder
            .0
            .borrow()
            .files
            .contains_key(&Spot::Change(new.seat(), 1).path(new.space)));
        assert_eq!(new.exchange.repaired().map_or(0, |repair| repair.left()), 0);
    }
    assert!(stalled > 0);
}
