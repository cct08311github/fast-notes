//! A folder that is not all it should be.

use super::*;
use crate::folder::fork_name;

fn own_file(one: &mut Computer, number: u64) -> Vec<u8> {
    let seat = one.seat();
    one.exchange
        .original(&mut one.library, (seat, number))
        .unwrap()
}

/// Removes the copy here of a file of this seat.
fn lose(one: &mut Computer, number: u64) {
    let original = one.exchange.originals[&(one.seat(), number)].id;
    let path = fastnotes_vault::attachment::path(&one.layout, &original.0);
    one.disk.0.borrow_mut().remove(&path).unwrap();
}

#[test]
fn a_space_beside_that_cannot_be_read_holds_nothing_up() {
    let (folder, mut all) = team(1);
    let other = Id([99; 16]);
    folder.put(other, Spot::Member(1), b"x");
    let path = Spot::Member(1).path(other);
    for kind in [
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::InvalidInput,
        io::ErrorKind::InvalidData,
    ] {
        folder.0.borrow_mut().denied = vec![(path.clone(), kind)];
        all[1].write(NOTE, &format!("{kind:?}\n"));
        everyone(&mut all);
        assert_eq!(all[0].text(NOTE), Some(&*format!("{kind:?}\n")));
    }
    // What says that the folder is not there stops all of it.
    folder.0.borrow_mut().denied = vec![(path, io::ErrorKind::TimedOut)];
    all[1].write(NOTE, "later\n");
    let one = &mut all[1];
    let errand = one.exchange.errand(&mut one.library, false, Vec::new());
    let found = errand.unwrap().unwrap();
    let found = found.run(&mut folder.clone(), &mut SystemRng);
    assert_eq!(found.failed(), Some(io::ErrorKind::TimedOut));
}

#[test]
fn what_cannot_be_written_does_not_keep_the_others_away() {
    let (folder, mut all) = team(1);
    all[0].write(NOTE, "one\n");
    all[0].sync();
    all[1].write(MINE, "mine\n");
    folder.0.borrow_mut().read_only = true;
    // It is made into a file, which cannot go there.
    for _ in 0..3 {
        all[1].trip();
    }
    assert_eq!(all[1].text(NOTE), Some("one\n"));
    assert!(!all[1].exchange.is_uploaded());
    let one = &mut all[1];
    let errand = one.exchange.errand(&mut one.library, false, Vec::new());
    let found = errand.unwrap().unwrap();
    let found = found.run(&mut folder.clone(), &mut SystemRng);
    assert_eq!(found.failed(), Some(io::ErrorKind::PermissionDenied));
    folder.0.borrow_mut().read_only = false;
    everyone(&mut all);
    same(&all);
}

#[test]
fn a_file_that_cannot_be_read_is_not_sent_again_and_again() {
    let (_, mut all) = team(1);
    all[1].write(MINE, "x\n");
    assert!(all[1].trip());
    let number = all[1].exchange.received().next(all[1].seat()) - 1;
    lose(&mut all[1], number);
    assert!(!all[1].trip());
}

#[test]
fn what_is_put_back_by_another_does_not_count() {
    let (folder, mut all) = team(1);
    all[0].write(NOTE, "one\n");
    everyone(&mut all);
    let (space, seat) = (all[0].space, all[0].seat());
    let number = all[0].exchange.received().next(seat) - 1;
    let file = folder.take(space, Spot::Change(seat, number));
    all[1].exchange.repair();
    all[1].trip();
    folder.put(space, Spot::Change(seat, number), &file);
    all[1].sync();
    let repair = all[1].exchange.repaired().unwrap();
    assert_eq!((repair.left(), repair.back(), repair.wrong()), (0, 0, 0));
}

#[test]
fn an_older_folder_is_noticed_while_something_waits_to_go() {
    let (folder, mut all) = team(1);
    all[1].write(NOTE, "one\n");
    everyone(&mut all);
    let (space, seat) = (all[1].space, all[1].seat());
    let number = all[1].exchange.received().next(seat) - 1;
    all[1].write(NOTE, "two\n");
    assert!(all[1].trip());
    folder.take(space, Spot::Change(seat, number));
    all[1].trip();
    assert!(all[1].exchange.troubles().contains(&Trouble::Gone));
}

#[test]
fn a_fork_with_a_name_that_is_none_is_not_opened() {
    let (folder, mut all) = team(1);
    let (space, seat) = (all[1].space, all[1].seat());
    let good = Spot::Fork(seat, 1, [7; 32]).path(space);
    let below = good.parent().unwrap();
    let bad: Vec<PathBuf> = [
        "00000000000000000001-x",
        "00000000000000000001-0707070707070707070707070707070G",
        "00000000000000000001-07070707070707070707070707070707.tmp",
    ]
    .map(|name| below.join(name))
    .into();
    for path in &bad {
        folder.0.borrow_mut().files.insert(path.clone(), vec![1]);
    }
    all[0].sync();
    let reads = &folder.0.borrow().reads;
    assert!(!bad.iter().any(|path| reads.contains(path)));
}

#[test]
fn a_fork_of_the_same_name_of_another_seat_is_looked_at_too() {
    let (folder, mut all) = team(2);
    let space = all[0].space;
    let [a, b] = [all[1].seat(), all[2].seat()];
    let spots = [a, b].map(|seat| Spot::Fork(seat, 1, [7; 32]));
    assert_eq!(fork_name(1, &[7; 32]).len(), 53);
    folder.put(space, spots[0].clone(), b"x");
    all[0].sync();
    folder.put(space, spots[1].clone(), b"y");
    all[0].sync();
    let reads = &folder.0.borrow().reads;
    assert!(spots.iter().all(|spot| reads.contains(&spot.path(space))));
}

#[test]
fn only_what_the_program_left_behind_is_cleared_away() {
    let (folder, mut all) = team(1);
    all[1].write(NOTE, "one\n");
    everyone(&mut all);
    let (space, seat) = (all[1].space, all[1].seat());
    let spot = Spot::Change(seat, 1).path(space);
    let below = spot.parent().unwrap();
    let ours = below.join("00000000000000000002.0123456789abcdef.tmp");
    let others = [
        "note.tmp",
        "00000000000000000002.tmp",
        "00000000000000000002.0123456789abcdeg.tmp",
    ]
    .map(|name| below.join(name));
    for path in others.iter().chain([&ours]) {
        folder.0.borrow_mut().files.insert(path.clone(), vec![1]);
    }
    all[1].sync();
    let files = &folder.0.borrow().files;
    assert!(!files.contains_key(&ours));
    assert!(others.iter().all(|path| files.contains_key(path)));
}

#[test]
fn a_file_that_was_read_half_done_is_given_its_name_back() {
    let (folder, mut all) = team(1);
    all[1].write(NOTE, "one\n");
    assert!(all[1].trip());
    let (space, seat) = (all[1].space, all[1].seat());
    let number = all[1].exchange.received().next(seat) - 1;
    let file = own_file(&mut all[1], number);
    let spot = Spot::Change(seat, number);
    folder.put(space, spot.clone(), &file);
    folder.0.borrow_mut().torn = Some(spot.path(space));
    all[1].trip();
    assert!(folder.0.borrow().torn.is_none());
    assert!(all[1].exchange.is_uploaded());
    assert_eq!(folder.get(space, spot), Some(file));
    assert!(!folder.names().iter().any(|name| name.ends_with(".bad")));
}

#[test]
fn files_that_are_none_do_not_crowd_out_the_others() {
    let (folder, mut all) = team(3);
    let space = all[0].space;
    all[3].write(NOTE, "one\n");
    all[3].sync();
    for one in 1..3 {
        let seat = all[one].seat();
        let next = all[0].exchange.received().next(seat);
        let junk = vec![0; crate::change::MAX_FILE];
        folder.put(space, Spot::Change(seat, next), &junk);
    }
    all[0].sync();
    assert_eq!(all[0].text(NOTE), Some("one\n"));
}

#[test]
fn a_file_that_cannot_be_read_just_now_is_not_counted_as_lost() {
    use fastnotes_vault::disk::Fault;
    for at in 0.. {
        let (folder, mut all) = team(1);
        all[0].write(NOTE, "one\n");
        everyone(&mut all);
        let whole = folder.0.borrow().files.clone();
        folder.0.borrow_mut().files.clear();
        all[1].exchange.repair();
        all[1].trip();
        let one = &mut all[1];
        one.disk.0.borrow_mut().fail_at(at, Fault::Once);
        let errand = one.exchange.errand(&mut one.library, false, Vec::new());
        let reached = one.disk.0.borrow().operations() > at;
        one.disk.0.borrow_mut().heal();
        if !reached {
            break;
        }
        let Ok(Some(errand)) = errand else {
            continue;
        };
        let found = errand.run(&mut one.folder, &mut SystemRng);
        let env = (&SystemClock, &mut SystemRng);
        one.exchange
            .take(&mut one.library, found, env.0, env.1)
            .unwrap();
        one.sync();
        let repair = one.exchange.repaired().unwrap();
        assert_eq!((repair.left(), repair.lost()), (0, 0), "{at}");
        assert_eq!(folder.0.borrow().files, whole, "{at}");
    }
}
