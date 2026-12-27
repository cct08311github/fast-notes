//! Several versions of a note in the vault of a team space.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{BTreeSet, HashMap};

use common::space::{kept, kept_by, Kept, ANN, ME, NOTE};
use common::Shared;
use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::Anchor;
use fastnotes_note::library::{Change, Library};
use fastnotes_note::merge::Open;
use fastnotes_note::{Arrived, Member, Note, Object, Team, VersionId, Vouch, Write};
use fastnotes_vault::env::{SystemClock, SystemRng};
use fastnotes_work::{LogState, NoteKind};
use zeroize::Zeroizing;

const MINE: Id = Id([0x10; 16]);
const HERS: Id = Id([0x20; 16]);
const HER_OLD: Id = Id([0x21; 16]);

type Space = Library<Shared, Team>;

fn note(text: &str) -> Object {
    let mut note = Note::new(1);
    note.text = text.into();
    Object::Note(Box::new(note))
}

fn open(kept: &Kept) -> Space {
    let mut space = kept.open();
    let member = |person| Member {
        person,
        owner: person == ME,
    };
    let seats = [(MINE, ME), (HERS, ANN), (HER_OLD, ANN)];
    let seats = seats.map(|(seat, person)| (seat, member(person)));
    space.seat(MINE, ME, HashMap::from(seats));
    space.start_writing(false, &SystemClock).unwrap();
    assert!(space.unreadable().is_empty());
    space
}

fn id(seat: Id, number: u64) -> VersionId {
    VersionId {
        seat,
        number,
        index: 0,
    }
}

fn version(id: VersionId, parents: &[VersionId], content: Option<Object>) -> Arrived {
    Arrived {
        id,
        object: NOTE,
        parents: parents.to_vec(),
        vouched: Vec::new(),
        proven: Vec::new(),
        content,
    }
}

fn receive(space: &mut Space, versions: Vec<Arrived>) -> BTreeSet<Id> {
    let done = space.receive(versions, Vec::new(), &SystemClock, &mut SystemRng);
    done.unwrap()
}

fn save(space: &mut Space, change: Change) {
    space
        .save(vec![change], &SystemClock, &mut SystemRng)
        .unwrap();
}

fn text(space: &Space) -> &str {
    space.note(NOTE).map_or("", |note| &note.text)
}

fn parents(space: &Space) -> Vec<VersionId> {
    space.pending().next().unwrap().1.parents.clone()
}

/// Sends what is pending as this file of mine.
fn send(space: &mut Space, number: u64) {
    let (object, pending) = space.pending().next().unwrap();
    let sent = Arrived {
        id: id(MINE, number),
        object,
        parents: pending.parents.clone(),
        vouched: pending.vouched.clone(),
        proven: Vec::new(),
        content: pending.object.clone(),
    };
    receive(space, vec![sent]);
    assert_eq!(space.pending().count(), 0);
}

const BASE: &str = "甲\n乙\n";

/// Mine and hers next to each other, both made from the same.
fn apart(mine: Option<&str>, hers: Option<&str>) -> (Kept, Space) {
    let kept = kept();
    let mut space = open(&kept);
    let base = id(MINE, 1);
    let changed = receive(&mut space, vec![version(base, &[], Some(note(BASE)))]);
    assert_eq!(changed, BTreeSet::from([NOTE]));
    let mine = version(id(MINE, 2), &[base], mine.map(note));
    let hers = version(id(HERS, 1), &[base], hers.map(note));
    receive(&mut space, vec![mine, hers]);
    let pairs = space.pairs();
    assert_eq!(pairs, [(NOTE, [vec![id(MINE, 2)], vec![id(HERS, 1)]])]);
    (kept, space)
}

#[test]
fn versions_that_fit_together_are_shown_as_one() {
    let (kept, mut space) = apart(Some("甲一\n乙\n"), Some("甲\n乙二\n"));
    // Nothing is known of what they were made from yet.
    assert_eq!(space.open_choices(), &BTreeSet::from([NOTE]));
    assert_eq!(text(&space), "甲一\n乙\n");
    space.base(NOTE, Some(note(BASE)));
    assert_eq!(text(&space), "甲一\n乙二\n");
    assert!(space.open_choices().is_empty());

    // What is written then has both in it.
    save(&mut space, Change::Put(NOTE, note("甲一\n乙二\n丙\n")));
    assert_eq!(parents(&space), [id(MINE, 2), id(HERS, 1)]);
    assert!(space.pairs().is_empty());
    drop(space);
    let mut space = open(&kept);
    assert_eq!(text(&space), "甲一\n乙二\n丙\n");

    // Something new comes before it was sent.
    let more = version(id(HERS, 2), &[id(HERS, 1)], Some(note("甲\n乙三\n")));
    receive(&mut space, vec![more]);
    let from = vec![id(MINE, 2), id(HERS, 1)];
    assert_eq!(space.pairs(), [(NOTE, [vec![id(HERS, 2)], from.clone()])]);
    save(&mut space, Change::Put(NOTE, note("甲一\n乙二\n丁\n")));
    // It is not in what I wrote, and still there.
    assert_eq!(parents(&space), from);
    send(&mut space, 3);
    let states = space.states(NOTE);
    let names: Vec<_> = states.iter().map(|(name, _)| name.unwrap()).collect();
    assert_eq!(names, [id(MINE, 3), id(HERS, 2)]);
}

#[test]
fn someone_chooses_where_both_changed_a_line() {
    let (kept, mut space) = apart(Some("甲一\n乙\n"), Some("甲二\n乙\n丙\n"));
    space.base(NOTE, Some(note(BASE)));
    // Mine is shown, with what she added.
    assert_eq!(text(&space), "甲一\n乙\n丙\n");
    assert_eq!(space.joined(NOTE).open, [Open::Lines]);
    save(&mut space, Change::Put(NOTE, note("甲一\n乙\n丙\n丁\n")));
    assert_eq!(parents(&space), [id(MINE, 2)]);
    assert_eq!(space.open_choices().len(), 1);
    drop(space);

    let mut space = open(&kept);
    assert_eq!(space.states(NOTE).len(), 2);
    let base = [vec![id(HERS, 1)], vec![id(MINE, 2)]];
    assert_eq!(space.pairs(), [(NOTE, base)]);
    save(&mut space, Change::Choose(NOTE, note("甲二\n乙\n")));
    assert_eq!(parents(&space), [id(MINE, 2), id(HERS, 1)]);
    assert!(space.open_choices().is_empty());
    assert_eq!(text(&space), "甲二\n乙\n");
}

#[test]
fn a_choice_made_by_hand_is_one() {
    let (_, mut space) = apart(Some("甲一\n乙\n"), Some("甲二\n乙\n"));
    space.base(NOTE, Some(note(BASE)));
    save(&mut space, Change::Put(NOTE, note("甲二\n乙\n")));
    assert!(space.open_choices().is_empty());
    save(&mut space, Change::Put(NOTE, note("甲三\n乙\n")));
    assert_eq!(parents(&space), [id(MINE, 2), id(HERS, 1)]);
}

#[test]
fn deleting_is_undone_by_a_change_but_not_by_none() {
    let (_, mut space) = apart(None, Some("甲一\n乙\n"));
    space.base(NOTE, Some(note(BASE)));
    assert_eq!(space.joined(NOTE).open, [Open::Deleted]);
    assert_eq!(text(&space), "甲一\n乙\n");
    // Who deletes it now has seen the change.
    save(&mut space, Change::Delete(NOTE));
    assert!(space.note(NOTE).is_none() && space.open_choices().is_empty());
    assert_eq!(parents(&space), [id(MINE, 2), id(HERS, 1)]);
    send(&mut space, 3);
    assert!(space.note(NOTE).is_none());

    let (kept, mut space) = apart(None, Some(BASE));
    space.base(NOTE, Some(note(BASE)));
    assert!(space.note(NOTE).is_none() && space.open_choices().is_empty());
    let (deleted, whole) = space.deleted().unwrap();
    assert!(whole);
    assert_eq!(
        deleted.iter().map(|d| &d.object).collect::<Vec<_>>(),
        [&note(BASE)]
    );
    // It can be brought back, for all.
    save(
        &mut space,
        Change::Back(deleted.into_iter().next().unwrap()),
    );
    assert_eq!(parents(&space), [id(MINE, 2), id(HERS, 1)]);
    drop(space);
    assert_eq!(text(&open(&kept)), BASE);
}

#[test]
fn what_never_was_sent_goes_without_a_trace_for_others() {
    let kept = kept();
    let mut space = open(&kept);
    save(&mut space, Change::Put(NOTE, note("甲")));
    save(&mut space, Change::Delete(NOTE));
    assert_eq!((space.pending().count(), space.objects().count()), (0, 0));
    assert_eq!(space.deleted().unwrap().0.len(), 1);
    drop(space);
    assert_eq!(open(&kept).deleted().unwrap().0.len(), 1);
}

fn log(by: Id, name: &str) -> String {
    format!("  - [!log] 可以 k:note by:[n:{by}] ^{name}\n")
}

/// What someone vouches for who writes this log below 甲.
fn said(by: Id, name: &str) -> (String, Vec<Vouch>) {
    let mut space = kept_by(by).open();
    space.start_writing(false, &SystemClock).unwrap();
    let text = format!("- [ ] 甲 ^t\n{}", log(by, name));
    let change = Change::Say(NOTE, note(&text), Anchor::parse(name).unwrap());
    save(&mut space, change);
    let vouched = space.pending().next().unwrap().1.vouched.clone();
    assert_eq!(vouched.len(), 1);
    (text, vouched)
}

#[test]
fn only_the_seats_of_a_person_vouch_for_them() {
    let (text, vouched) = said(ANN, "a");
    let states = |space: &Space| {
        let today = Date::parse("2026-12-25").unwrap();
        space.work().state(NOTE, 0, today).unwrap().logs
    };
    // By her, from either seat, but not by someone who puts it into theirs.
    for (seat, state) in [
        (HERS, LogState::Used),
        (HER_OLD, LogState::Used),
        (Id([0x30; 16]), LogState::Unverified),
        (MINE, LogState::Unverified),
    ] {
        let kept = kept();
        let mut space = open(&kept);
        let mut arrived = version(id(seat, 1), &[], Some(note(&text)));
        arrived.vouched = vouched.clone();
        receive(&mut space, vec![arrived]);
        assert_eq!(states(&space), [state], "{seat}");
        // What I write does not change that.
        save(&mut space, Change::Put(NOTE, note(&format!("{text}乙\n"))));
        assert_eq!(states(&space), [state], "{seat}");
        drop(space);
        let mut space = open(&kept);
        assert_eq!(states(&space), [state], "{seat}");
        // She takes it back.
        let parents = parents(&space);
        send(&mut space, 2);
        let next = version(id(seat, 3), &parents, Some(note(&text)));
        receive(&mut space, vec![next]);
        assert_eq!(states(&space), [LogState::Unverified], "{seat}");
    }
    // In a copy the owner says it for all, whoever is there now.
    let mut space = open(&kept());
    let mut arrived = version(id(MINE, 1), &[], Some(note(&text)));
    arrived.proven = vouched;
    receive(&mut space, vec![arrived]);
    assert_eq!(states(&space), [LogState::Used]);
}

#[test]
fn what_i_said_is_mine_after_it_was_sent() {
    let kept = kept();
    let mut space = open(&kept);
    let text = format!("- [ ] 甲 ^t\n{}", log(ME, "a"));
    let change = Change::Say(NOTE, note(&text), Anchor::parse("a").unwrap());
    save(&mut space, change);
    send(&mut space, 1);
    let states = |space: &Space| {
        let today = Date::parse("2026-12-25").unwrap();
        space.work().state(NOTE, 0, today).unwrap().logs
    };
    assert_eq!(states(&space), [LogState::Used]);
    // She takes the log out, I write on, and it is still said when it is there again.
    drop(space);
    let mut space = open(&kept);
    assert_eq!(states(&space), [LogState::Used]);
    let without = version(id(HERS, 1), &[id(MINE, 1)], Some(note("- [ ] 甲 ^t\n")));
    receive(&mut space, vec![without]);
    save(&mut space, Change::Put(NOTE, note("- [ ] 甲 ^t\n乙\n")));
    assert_eq!(space.pending().next().unwrap().1.vouched.len(), 1);
    // I delete it, and she brings it back.
    save(&mut space, Change::Delete(NOTE));
    send(&mut space, 2);
    drop(space);
    let mut space = open(&kept);
    let back = version(id(HERS, 2), &[id(MINE, 2)], Some(note(&text)));
    receive(&mut space, vec![back]);
    assert_eq!(states(&space), [LogState::Used]);
}

#[test]
fn only_the_owner_says_who_someone_is() {
    let kept = kept();
    let mut space = open(&kept);
    let person = |name: &str| {
        let mut note = Note::new(1);
        note.kind = NoteKind::Person {
            name: name.into(),
            left: false,
        };
        Some(Object::Note(Box::new(note)))
    };
    let of_ann = |id, content| Arrived {
        object: ANN,
        ..version(id, &[], content)
    };
    receive(&mut space, vec![of_ann(id(HERS, 1), person("主管"))]);
    assert!(space.note(ANN).is_none());
    receive(&mut space, vec![of_ann(id(MINE, 1), person("安"))]);
    assert_eq!(space.states(ANN).len(), 1);
    assert!(space.open_choices().is_empty());
}

#[test]
fn records_about_the_exchange_are_kept() {
    let kept = kept();
    let mut space = open(&kept);
    // A map that says only that it is of kind 19.
    let bytes = Zeroizing::new(vec![0xA1, 0x00, 0x13]);
    let write = Write::exchange(Id([5; 16]), bytes.clone(), Vec::new());
    space
        .receive(Vec::new(), vec![write], &SystemClock, &mut SystemRng)
        .unwrap();
    assert_eq!(space.exchange().get(&Id([5; 16])), Some(&bytes));
    drop(space);
    let space = open(&kept);
    assert_eq!(space.exchange().get(&Id([5; 16])), Some(&bytes));
    assert_eq!(space.objects().count(), 0);
}

fn work(text: &str) -> Object {
    let mut note = Note::new(1);
    note.kind = NoteKind::Work;
    note.text = text.into();
    Object::Note(Box::new(note))
}

fn log_states(space: &Space) -> Vec<LogState> {
    let today = Date::parse("2026-12-25").unwrap();
    space
        .work()
        .state(NOTE, 0, today)
        .map(|s| s.logs)
        .unwrap_or_default()
}

fn with_log() -> String {
    format!("- [ ] 甲 ^t\n  - [!log] 請主管決定 k:help by:[n:{ME}] ^a\n")
}

/// I said something, sent it, and it is what is shown.
fn sent_log() -> (Kept, Space, String) {
    let kept = kept();
    let mut space = open(&kept);
    let with = with_log();
    let name = Anchor::parse("a").unwrap();
    save(&mut space, Change::Say(NOTE, work(&with), name));
    send(&mut space, 1);
    assert_eq!(log_states(&space), [LogState::Used]);
    (kept, space, with)
}

fn put(space: &mut Space, text: &str) {
    save(space, Change::Put(NOTE, work(text)));
}

#[test]
fn choosing_what_others_made_says_nothing_again() {
    let (_kept, mut space, with) = sent_log();
    let without = "- [ ] 甲 ^t\n";
    put(&mut space, without);
    send(&mut space, 2);
    assert_eq!(log_states(&space), []);
    // She makes another version from the first, which still has it.
    let hers = format!("{with}- 丙\n");
    let her = version(id(HERS, 1), &[id(MINE, 1)], Some(work(&hers)));
    receive(&mut space, vec![her]);
    save(&mut space, Change::Choose(NOTE, work(&hers)));
    assert_eq!(log_states(&space), [LogState::Unverified]);
    // Nor does it by taking the line out and putting it back.
    put(&mut space, &format!("{without}- 丙\n"));
    put(&mut space, &hers);
    assert_eq!(log_states(&space), [LogState::Unverified]);
}

#[test]
fn choosing_my_own_version_keeps_what_is_vouched_for() {
    let (_kept, mut space, with) = sent_log();
    let mine = format!("{with}- 甲\n");
    put(&mut space, &mine);
    let hers = format!("{with}- 乙\n");
    let her = version(id(HERS, 1), &[id(MINE, 1)], Some(work(&hers)));
    receive(&mut space, vec![her]);
    save(&mut space, Change::Choose(NOTE, work(&mine)));
    assert_eq!(log_states(&space), [LogState::Used]);
}

#[test]
fn what_i_did_to_my_own_log_can_be_undone_after_it_was_sent() {
    let (_kept, mut space, with) = sent_log();
    // By mistake the task loses its name, so the log is below nothing with one.
    put(&mut space, &with.replace("- [ ] 甲 ^t", "- [ ] 甲"));
    send(&mut space, 2);
    put(&mut space, &with);
    assert_eq!(log_states(&space), [LogState::Used]);
}

#[test]
fn what_others_changed_in_between_is_not_taken_for_my_own() {
    let (_kept, mut space, with) = sent_log();
    let odd = with.replace("- [ ] 甲 ^t", "- [ ] 甲");
    put(&mut space, &odd);
    send(&mut space, 2);
    let hers = format!("{odd}- 丙\n");
    let her = version(id(HERS, 1), &[id(MINE, 2)], Some(work(&hers)));
    receive(&mut space, vec![her]);
    put(&mut space, &format!("{with}- 丙\n"));
    assert_eq!(log_states(&space), [LogState::Unverified]);
}

#[test]
fn what_others_put_back_is_not_mine_again_by_cutting_and_pasting_it() {
    let (_kept, mut space, with) = sent_log();
    let without = "- [ ] 甲 ^t\n";
    put(&mut space, without);
    send(&mut space, 2);
    // Her version follows mine and has the line just as it was, with nothing to choose.
    let her = version(id(HERS, 1), &[id(MINE, 2)], Some(work(&with)));
    receive(&mut space, vec![her]);
    assert!(space.open_choices().is_empty());
    assert_eq!(log_states(&space), [LogState::Unverified]);
    put(&mut space, without);
    put(&mut space, &with);
    assert_eq!(log_states(&space), [LogState::Unverified]);
}

#[test]
fn a_log_that_is_still_vouched_for_stays_so_when_cut_from_what_others_made() {
    let (_kept, mut space, with) = sent_log();
    let hers = format!("{with}- 丙\n");
    let her = version(id(HERS, 1), &[id(MINE, 1)], Some(work(&hers)));
    receive(&mut space, vec![her]);
    put(&mut space, "- [ ] 甲 ^t\n- 丙\n");
    put(&mut space, &hers);
    assert_eq!(log_states(&space), [LogState::Used]);
}

#[test]
fn my_log_can_be_put_back_if_what_others_made_does_not_name_it() {
    let (_kept, mut space, with) = sent_log();
    put(&mut space, "- [ ] 甲 ^t\n");
    send(&mut space, 2);
    let hers = "- [ ] 甲 ^t\n- 丙\n";
    let her = version(id(HERS, 1), &[id(MINE, 2)], Some(work(hers)));
    receive(&mut space, vec![her]);
    put(&mut space, &format!("{with}- 丙\n"));
    assert_eq!(log_states(&space), [LogState::Used]);
}
