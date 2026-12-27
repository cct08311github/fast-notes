//! A space that takes the place of another.

use fastnotes_core::date::Date;
use fastnotes_core::syntax::Anchor;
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
