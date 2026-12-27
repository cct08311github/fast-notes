//! Several versions of a note in the vault of a team space.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{BTreeSet, HashMap};

use common::space::{kept, kept_by, Kept, ANN, ME, NOTE};
use common::Shared;
use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::merge::Part;
use fastnotes_core::syntax::Anchor;
use fastnotes_note::library::{Change, Library};
use fastnotes_note::merge::{Open, Pick};
use fastnotes_note::{Arrived, Member, Note, Object, Stored, Team, VersionId, Vouch, Write};
use fastnotes_vault::env::{Clock, SystemClock, SystemRng};
use fastnotes_work::{LogState, NoteKind};
use zeroize::Zeroizing;

const MINE: Id = Id([0x10; 16]);
const HERS: Id = Id([0x20; 16]);
const HER_OLD: Id = Id([0x21; 16]);
/// A seat of hers that comes before mine.
const HER_LOW: Id = Id([0x05; 16]);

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
    let seats = [(MINE, ME), (HERS, ANN), (HER_OLD, ANN), (HER_LOW, ANN)];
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

fn full(title: &str, kind: NoteKind, text: &str) -> Object {
    let mut note = Note::new(1);
    (note.title, note.kind, note.text) = (title.into(), kind, text.into());
    Object::Note(Box::new(note))
}

fn line_note(text: &str) -> Object {
    full("", NoteKind::Plain, text)
}

fn pending(space: &Space) -> Note {
    match &space.pending().next().unwrap().1.object {
        Some(Object::Note(note)) => (**note).clone(),
        other => panic!("{other:?}"),
    }
}

/// What the editor does: the shown note with other words.
fn edit(space: &mut Space, change: impl FnOnce(&mut Note)) {
    let mut note = space.note(NOTE).unwrap().clone();
    change(&mut note);
    save(space, Change::Put(NOTE, Object::Note(Box::new(note))));
}

fn write(space: &mut Space, text: &str) {
    edit(space, |note| note.text = text.into());
}

/// Mine, not sent yet, next to hers, both made from the same.
fn unsent(base: &Object, mine: &Object, hers: &Object) -> (Kept, Space) {
    let kept = kept();
    let mut space = open(&kept);
    let first = id(MINE, 1);
    receive(&mut space, vec![version(first, &[], Some(base.clone()))]);
    save(&mut space, Change::Put(NOTE, mine.clone()));
    let her = version(id(HERS, 1), &[first], Some(hers.clone()));
    receive(&mut space, vec![her]);
    space.base(NOTE, Some(base.clone()));
    (kept, space)
}

fn reopen(kept: &Kept, space: Space, base: &Object) -> Space {
    drop(space);
    let mut space = open(kept);
    space.base(NOTE, Some(base.clone()));
    space
}

fn heads(space: &Space) -> Vec<VersionId> {
    space
        .states(NOTE)
        .iter()
        .filter_map(|(head, _)| *head)
        .collect()
}

const TASK: &str = "- [ ] 寄報告 due:2026-12-30 ^a\n備註\n";
const DONE: &str = "- [x] 寄報告 due:2026-12-30 ^a\n備註\n";
const LATER: &str = "- [ ] 寄報告 due:2026-12-31 ^a\n備註\n";

#[test]
fn my_line_stays_mine_while_hers_is_shown() {
    let base = line_note(TASK);
    let (kept, mut space) = unsent(&base, &line_note(DONE), &line_note(LATER));
    assert_eq!(text(&space), LATER);
    let mut written = LATER.to_string();
    let mut mine = DONE.to_string();
    for (round, added) in ["一\n", "二\n", "三\n"].into_iter().enumerate() {
        if round == 2 {
            space = reopen(&kept, space, &base);
        }
        let shown = format!("{}{added}", text(&space));
        written = shown.clone();
        mine.push_str(added);
        write(&mut space, &shown);
        assert_eq!(text(&space), written);
        assert_eq!(pending(&space).text, mine);
        assert_eq!(space.joined(NOTE).open, [Open::Lines]);
        assert_eq!(space.open_choices().len(), 1);
        assert_eq!(parents(&space), [id(MINE, 1)]);
        assert_eq!(heads(&space), [id(HERS, 1)]);
    }
    assert!(written.starts_with(LATER));
    let joined = space.joined(NOTE);
    let states: Vec<_> = space.states(NOTE).into_iter().map(|(_, s)| s).collect();
    let chosen = joined.settle(&states, Pick::Second).unwrap();
    save(&mut space, Change::Choose(NOTE, chosen));
    assert_eq!(text(&space), mine);
    assert!(space.open_choices().is_empty());
    assert_eq!(parents(&space), [id(MINE, 1), id(HERS, 1)]);
}

#[test]
fn my_sent_line_stays_mine_in_what_is_written_next() {
    for her in [HERS, HER_LOW] {
        let base = line_note(TASK);
        let kept = kept();
        let mut space = open(&kept);
        let first = id(MINE, 1);
        receive(&mut space, vec![version(first, &[], Some(base.clone()))]);
        let mine = version(id(MINE, 2), &[first], Some(line_note(DONE)));
        let hers = version(id(her, 1), &[first], Some(line_note(LATER)));
        receive(&mut space, vec![mine, hers]);
        space.base(NOTE, Some(base));
        assert_eq!(text(&space), LATER);
        write(&mut space, &format!("{LATER}一\n"));
        assert_eq!(pending(&space).text, format!("{DONE}一\n"), "{her}");
        assert_eq!(parents(&space), [id(MINE, 2)]);
        assert_eq!(heads(&space), [id(her, 1)]);
        assert_eq!(space.open_choices().len(), 1);
    }
}

#[test]
fn my_title_and_kind_stay_while_hers_are_shown() {
    let base = full("原", NoteKind::Plain, "內文\n");
    let mine = full("我的", NoteKind::Work, "內文\n");
    let hers = full("她的", NoteKind::Project { major: true }, "內文\n");
    let kept = kept();
    let mut space = open(&kept);
    let first = id(MINE, 1);
    receive(&mut space, vec![version(first, &[], Some(base.clone()))]);
    let mine = version(id(MINE, 2), &[first], Some(mine));
    let hers = version(id(HER_LOW, 1), &[first], Some(hers));
    receive(&mut space, vec![mine, hers]);
    space.base(NOTE, Some(base));
    assert_eq!(space.note(NOTE).unwrap().title, "她的");
    write(&mut space, "內文\n多\n");
    let own = pending(&space);
    assert_eq!((own.title.as_str(), own.kind), ("我的", NoteKind::Work));
    assert_eq!(own.text, "內文\n多\n");
    assert_eq!(space.joined(NOTE).open, [Open::Title, Open::Kind]);
    // What I type over hers is what I want.
    edit(&mut space, |note| note.title = "新的".into());
    assert_eq!(pending(&space).title, "新的");
}

#[test]
fn what_i_type_over_a_line_to_choose_counts() {
    let base = line_note(TASK);
    let (_kept, mut space) = unsent(&base, &line_note(DONE), &line_note(LATER));
    let new = LATER.replace("寄報告", "寄月報告");
    write(&mut space, &new);
    assert_eq!(pending(&space).text, new);
    assert_eq!(space.open_choices().len(), 1);

    // Mine is shown, and typed into hers.
    let hers = TASK.replace("12-30", "12-01");
    let (_kept, mut space) = unsent(&base, &line_note(DONE), &line_note(&hers));
    assert_eq!(text(&space), hers);
    write(&mut space, DONE);
    assert_eq!(pending(&space).text, DONE);
    write(&mut space, &hers);
    assert_eq!(pending(&space).text, hers);
    assert!(space.open_choices().is_empty());
}

#[test]
fn what_is_taken_back_leaves_my_own_as_it_was() {
    let base = line_note("- [ ] 寄報告 due:2026-12-30 ^a\n備註\n尾\n");
    let mine = line_note("- [x] 寄報告 due:2026-12-30 ^a\n備註\n尾\n");
    let hers = line_note("- [ ] 寄報告 due:2026-12-31 ^a\n備註\n她的尾\n");
    let (_kept, mut space) = unsent(&base, &mine, &hers);
    let shown = text(&space).to_string();
    write(&mut space, &format!("{shown}多\n"));
    write(&mut space, &shown);
    let own = "- [x] 寄報告 due:2026-12-30 ^a\n備註\n她的尾\n";
    assert_eq!(pending(&space).text, own);
}

fn three(with_pending: bool) {
    let base = line_note("原\n");
    let kept = kept();
    let mut space = open(&kept);
    let first = id(MINE, 1);
    receive(&mut space, vec![version(first, &[], Some(base.clone()))]);
    let her = |seat, text| version(id(seat, 1), &[first], Some(line_note(text)));
    let mut others = vec![her(HERS, "她一\n"), her(HER_OLD, "她二\n")];
    if with_pending {
        save(&mut space, Change::Put(NOTE, line_note("我\n")));
    } else {
        others.push(her(MINE, "我\n"));
        others.last_mut().unwrap().id = id(MINE, 2);
    }
    receive(&mut space, others);
    assert_eq!(space.states(NOTE).len(), 3);
    assert_eq!(space.joined(NOTE).open, [Open::Whole]);
    if with_pending {
        assert_eq!(text(&space), "我\n");
    }
    let shown = text(&space).to_string();
    write(&mut space, &format!("{shown}一\n"));
    drop(space);
    let mut space = open(&kept);
    assert_eq!(text(&space), format!("{shown}一\n"));
    write(&mut space, &format!("{shown}一\n二\n"));
    assert_eq!(text(&space), format!("{shown}一\n二\n"));
    assert_eq!(pending(&space).text, format!("{shown}一\n二\n"));
    assert_eq!(heads(&space).len(), 2);
}

#[test]
fn of_three_versions_the_one_not_sent_is_shown_and_written_on() {
    three(true);
    three(false);
}

#[test]
fn what_she_wrote_under_my_name_is_not_said_by_writing_elsewhere() {
    let text_with = |log: &str| format!("- [ ] 甲 ^t\n{log}尾\n");
    let line = |said: &str| format!("  - [!log] {said} k:note by:[n:{ME}] ^a\n");
    let base = work(&text_with("備\n"));
    let mine = text_with(&line("可以"));
    let hers = text_with(&line("不可以"));
    for (pick, state) in [
        (Pick::Second, LogState::Used),
        (Pick::First, LogState::Unverified),
    ] {
        let kept = kept();
        let mut space = open(&kept);
        let first = id(MINE, 1);
        receive(&mut space, vec![version(first, &[], Some(base.clone()))]);
        let name = Anchor::parse("a").unwrap();
        save(&mut space, Change::Say(NOTE, work(&mine), name));
        let her = version(id(HER_LOW, 1), &[first], Some(work(&hers)));
        receive(&mut space, vec![her]);
        space.base(NOTE, Some(base.clone()));
        assert_eq!(text(&space), hers);
        assert_eq!(log_states(&space), [LogState::Unverified]);
        put(&mut space, &format!("{hers}多\n"));
        assert_eq!(log_states(&space), [LogState::Unverified]);
        assert_eq!(pending(&space).text, format!("{mine}多\n"));
        send(&mut space, 2);
        space = reopen(&kept, space, &base);
        assert_eq!(log_states(&space), [LogState::Unverified]);
        let joined = space.joined(NOTE);
        let states: Vec<_> = space.states(NOTE).into_iter().map(|(_, s)| s).collect();
        // Hers is first, as heads are in the order of their seats.
        let chosen = joined.settle(&states, pick).unwrap();
        save(&mut space, Change::Choose(NOTE, chosen));
        assert_eq!(log_states(&space), [state]);
    }
}

#[test]
fn my_line_stays_also_when_the_lines_no_longer_pair() {
    let base = line_note("- [ ] 甲事 ^k1\n- [ ] 乙事 ^k2\n第三段的內容");
    let mine = line_note("- [ ] 甲事 ^k1\n我的結尾");
    let hers = line_note("她的開頭\n- [ ] 乙事 ^k2\n她的結尾");
    let (_kept, mut space) = unsent(&base, &mine, &hers);
    assert_eq!(space.joined(NOTE).open, [Open::Lines]);
    for added in ["一", "二"] {
        let shown = format!("{}\n{added}", text(&space));
        write(&mut space, &shown);
        let own = pending(&space).text;
        assert!(own.lines().any(|line| line == "我的結尾"), "{own}");
        assert!(own.lines().any(|line| line == added), "{own}");
        assert_eq!(parents(&space), [id(MINE, 1)]);
        assert_eq!(heads(&space), [id(HERS, 1)]);
    }
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// The lines of `base` as someone changed some, took some out and added some.
fn changed(base: &[String], who: &str, rng: &mut Rng) -> Vec<String> {
    let mut lines = Vec::new();
    for (at, line) in base.iter().enumerate() {
        if rng.below(6) == 0 {
            lines.push(format!("{who}新增{at}"));
        }
        match rng.below(6) {
            0 => {}
            1 | 2 => lines.push(match line.split_once(" ^") {
                Some((words, name)) => format!("{words} {who}改 ^{name}"),
                None => format!("{line} {who}改"),
            }),
            _ => lines.push(line.clone()),
        }
    }
    lines
}

fn to_choose(space: &Space) -> usize {
    let parts = space.joined(NOTE).parts;
    parts
        .iter()
        .filter(|p| matches!(p, Part::Choice { .. }))
        .count()
}

#[test]
fn writing_elsewhere_loses_nothing_of_mine() {
    let rounds = std::env::var("FASTNOTES_ROUNDS").map_or(300, |n| n.parse().unwrap());
    let mut with_choices = 0;
    for seed in 0..rounds {
        let rng = &mut Rng((seed + 1u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let base: Vec<String> = (0..3 + rng.below(5))
            .map(|at| match rng.below(2) {
                0 => format!("第{at}段的內容"),
                _ => format!("- [ ] 第{at}件要做的事 ^k{at}"),
            })
            .collect();
        let mine = changed(&base, "我", rng);
        let hers = changed(&base, "她", rng);
        let object = |lines: &[String]| line_note(&lines.join("\n"));
        let (kept, mut space) = unsent(&object(&base), &object(&mine), &object(&hers));
        if to_choose(&space) == 0 {
            continue;
        }
        with_choices += 1;
        let mut added = Vec::new();
        for round in 0..3 {
            if rng.below(3) == 0 {
                space = reopen(&kept, space, &object(&base));
            }
            let mut shown: Vec<String> = text(&space).split('\n').map(String::from).collect();
            let new = format!("後來寫的{round}");
            shown.insert(rng.below(shown.len() + 1), new.clone());
            added.push(new);
            // Also a line that nobody changed is written on.
            let untouched =
                |line: &String| base.contains(line) && mine.contains(line) && hers.contains(line);
            if let Some(line) = shown.iter_mut().find(|line| untouched(line)) {
                let words = format!("改{round} ");
                line.insert_str(line.find('第').unwrap(), &words);
                added.push(line.clone());
            }
            write(&mut space, &shown.join("\n"));
            let own = pending(&space).text;
            let own: Vec<&str> = own.split('\n').collect();
            let tell = || format!("seed {seed}\n{base:?}\n{mine:?}\n{hers:?}\n{own:?}");
            for line in mine.iter().filter(|line| !base.contains(line)) {
                assert!(own.contains(&line.as_str()), "{line} {}", tell());
            }
            for line in &added {
                assert!(own.contains(&line.as_str()), "{line} {}", tell());
            }
            // The lines may pair in another way, so that there is nothing left to choose;
            // both are there then, and it still counts as open.
            assert_eq!(space.open_choices().len(), 1, "{}", tell());
            assert_eq!(heads(&space), [id(HERS, 1)], "{}", tell());
            assert_eq!(parents(&space), [id(MINE, 1)], "{}", tell());
        }
    }
    assert!(with_choices > rounds / 8, "{with_choices}");
}

/// A clock that was set back long ago.
struct SetBack;

impl Clock for SetBack {
    fn now_ms(&self) -> u64 {
        1_000
    }
}

#[test]
fn an_older_version_is_not_listed_before_what_was_made_from_it() {
    let kept = kept();
    let mut space = open(&kept);
    let mine = |text: &str| Change::Put(NOTE, note(text));
    receive(
        &mut space,
        vec![version(id(HERS, 1), &[], Some(note("一")))],
    );
    // Written after that came, by a clock that says otherwise.
    for text in ["二", "三"] {
        space
            .save(vec![mine(text)], &SetBack, &mut SystemRng)
            .unwrap();
    }
    let parents = parents(&space);
    assert_eq!(parents, [id(HERS, 1)]);
    let sent = version(id(MINE, 1), &parents, Some(note("三")));
    receive(&mut space, vec![sent]);
    save(&mut space, mine("四"));
    let (older, whole) = space.older(NOTE).unwrap();
    let texts: Vec<_> = older
        .iter()
        .map(|older| match &older.object {
            Object::Note(note) => note.text.as_str(),
            _ => "",
        })
        .collect();
    assert!(whole);
    let at = |text| texts.iter().position(|t| *t == text).unwrap();
    assert!(at("二") < at("一"), "{texts:?}");
}

#[test]
fn what_cannot_be_read_now_is_not_said_to_be_deleted() {
    let kept = kept();
    let mut space = open(&kept);
    for text in ["一", "二"] {
        save(&mut space, Change::Put(NOTE, note(text)));
    }
    drop(space);
    kept.spoil(Stored::Gone(NOTE, None).record());
    let mut space = kept.open();
    assert_eq!(space.unreadable().len(), 1);
    let (gone, whole) = space.deleted().unwrap();
    assert!(gone.is_empty() && !whole, "{}", gone.len());
    assert!(!space.older(NOTE).unwrap().1);
}

#[test]
fn a_deletion_in_between_keeps_what_came_after_it_first() {
    let kept = kept();
    let mut space = open(&kept);
    receive(
        &mut space,
        vec![version(id(HERS, 1), &[], Some(note("一")))],
    );
    let act = |space: &mut Space, change| {
        space.save(vec![change], &SetBack, &mut SystemRng).unwrap();
    };
    act(&mut space, Change::Delete(NOTE));
    let deleted = parents(&space);
    receive(&mut space, vec![version(id(MINE, 1), &deleted, None)]);
    for text in ["二", "三"] {
        act(&mut space, Change::Put(NOTE, note(text)));
    }
    assert_eq!(parents(&space), [id(MINE, 1)]);
    let (older, whole) = space.older(NOTE).unwrap();
    let texts: Vec<_> = older
        .iter()
        .map(|older| match &older.object {
            Object::Note(note) => note.text.as_str(),
            _ => "",
        })
        .collect();
    assert!(whole);
    let at = |text| texts.iter().position(|t| *t == text).unwrap();
    assert!(at("二") < at("一"), "{texts:?}");
}
