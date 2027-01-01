//! Several computers with a vault each on the disk, and a folder between them: from an
//! invitation to notes that come and go.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use fastnotes_app::backup::Found;
use fastnotes_app::desk::{explain, Desk};
use fastnotes_app::page::{Line, Of, Row};
use fastnotes_app::place::{Place, Secret};
use fastnotes_app::relate::Related;
use fastnotes_app::share::page::Did;
use fastnotes_app::share::{explain_share, invited_to, Arrival, Asks, ShareError, Standing};
use fastnotes_app::team::Board;
use fastnotes_app::vaults::Home;
use fastnotes_core::id::Id;
use fastnotes_note::library::SaveError;
use fastnotes_team::folder::Answer;
use fastnotes_team::roster::Role;
use fastnotes_vault::env::{Rng, SystemClock, SystemRng};
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::ErrorKind;
use zeroize::Zeroizing;

const PASSWORD: &str = "夠長的主密碼 一二三四五六";

type Notes = Desk<RealDisk, SystemClock, SystemRng>;

fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::hard_link(from, to)?;
    std::fs::remove_file(from)
}

struct Computer {
    place: Place,
    desk: Option<Notes>,
}

impl Computer {
    fn new(root: &Path) -> Computer {
        let place = Place::new(root, 256 << 20);
        let (made, _) = place.create(PASSWORD).unwrap();
        let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
        desk.start_writing(false).unwrap();
        Computer {
            place,
            desk: Some(desk),
        }
    }

    fn desk(&mut self) -> &mut Notes {
        self.desk.as_mut().unwrap()
    }

    /// Locks it and unlocks it again.
    fn again(&mut self) {
        self.desk = None;
        let secret = Secret::Password(Zeroizing::new(PASSWORD.into()));
        let opened = self.place.unlock(&secret).unwrap();
        assert_eq!(opened.trouble, None);
        let mut desk = Desk::new(opened, SystemClock, SystemRng, 0);
        desk.start_writing(false).unwrap();
        self.desk = Some(desk);
    }

    fn trip(&mut self) -> Arrival {
        let Some(trip) = self.desk().trip().unwrap() else {
            return Arrival::default();
        };
        let brought = trip.run(move_new);
        let desk = self.desk.as_mut().unwrap();
        desk.arrive(&self.place, brought).unwrap()
    }

    fn sync(&mut self) {
        for _ in 0..50 {
            if !self.trip().again {
                return;
            }
        }
        panic!("it goes on and on");
    }

    fn write(&mut self, title: &str, text: &str) -> Id {
        let desk = self.desk();
        let id = desk.begin(Home::Team).unwrap();
        self.type_in(title, text).unwrap();
        id
    }

    fn type_in(&mut self, title: &str, text: &str) -> Result<(), SaveError> {
        let now = Instant::now();
        self.desk().touched(now);
        self.desk().save(title, text, now)
    }

    fn text(&mut self, id: Id) -> Option<String> {
        Some(self.desk().vaults().note(id)?.text.clone())
    }
}

fn folder(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&path);
    path
}

/// A manager who shares a space, and the folder.
fn shared(name: &str) -> (PathBuf, Computer) {
    let root = folder(name);
    let share = root.join("share");
    std::fs::create_dir_all(&share).unwrap();
    let mut manager = Computer::new(&root.join("manager"));
    let place = manager.place.clone();
    manager.desk().found(&place).unwrap();
    // Before there is a name nobody could tell who shares it.
    let path = share.to_str().unwrap();
    assert_eq!(manager.desk().share(path), Err(ShareError::NotOwner));
    manager.desk().add_person("王主任").unwrap();
    assert_eq!(manager.desk().standing(), Standing::Alone);
    assert_eq!(manager.desk().share("共用"), Err(ShareError::NoFolder));
    manager.desk().share(path).unwrap();
    assert_eq!(manager.desk().standing(), Standing::Shared);
    (root, manager)
}

/// Lets another computer in, all the way.
fn join(root: &Path, manager: &mut Computer, name: &str, reads: bool) -> Computer {
    let mut other = Computer::new(&root.join(format!("{name}{}", rand())));
    let handed = manager.desk().invite(name, reads).unwrap();
    let place = other.place.clone();
    other.desk().ask_in(&place, &handed).unwrap();
    manager.sync();
    other.sync();
    manager.sync();
    let invite = manager.desk().invites().pop().unwrap().invite;
    manager.desk().admit(invite).unwrap();
    manager.sync();
    other.sync();
    assert_eq!(other.desk().standing(), Standing::Shared);
    other
}

fn rand() -> Id {
    fastnotes_note::library::new_id(&mut SystemRng).unwrap()
}

#[test]
fn from_an_invitation_to_notes_that_come_and_go() {
    let (root, mut manager) = shared("share-round");
    // What was written before there was anyone to read it goes, too.
    let first = manager.write("週會", "討論時程");
    manager.sync();
    assert!(manager.desk().troubles().is_empty() && !manager.desk().unsent());

    let handed = manager.desk().invite("李美玲", false).unwrap();
    assert_eq!(
        invited_to(&handed).as_deref(),
        root.join("share").to_str(),
        "the user sees where it leads"
    );
    let mut other = Computer::new(&root.join("other"));
    let place = other.place.clone();
    let cut = &handed[..handed.len() - 1];
    assert_eq!(other.desk().ask_in(&place, cut), Err(ShareError::NoInvite));
    other.desk().ask_in(&place, &handed).unwrap();
    assert_eq!(other.desk().standing(), Standing::Waits(None));
    // The manager was not there yet, and the space is no secret kept from its own user.
    assert!(!other.desk().vaults().shut());
    other.trip();
    let Standing::Waits(Some(Answer::Waits(words))) = other.desk().standing() else {
        panic!("{:?}", other.desk().standing());
    };
    // Waiting goes on after locking, with the same letters.
    other.again();
    other.trip();
    let same = Standing::Waits(Some(Answer::Waits(words.clone())));
    assert_eq!(other.desk().standing(), same);

    assert_eq!(manager.desk().invites()[0].request, Asks::Nothing);
    manager.sync();
    let open = manager.desk().invites().pop().unwrap();
    assert_eq!((open.name.as_str(), open.ended), ("李美玲", false));
    assert_eq!(open.request, Asks::Someone("李美玲".into(), words));
    manager.desk().admit(open.invite).unwrap();
    assert!(manager.desk().invites().is_empty());
    manager.sync();

    assert!(other.trip().joined);
    other.sync();
    assert_eq!(other.text(first).as_deref(), Some("討論時程"));
    let members = other.desk().vaults().members();
    let me = other.desk().vaults().me(Home::Team);
    let of = |name: &str| members.iter().find(|m| m.name == name).unwrap();
    assert!(of("王主任").manager && !of("李美玲").manager);
    assert_eq!(of("李美玲").id, me);
    assert!(!other.desk().lets_in());

    // Both ways, after locking, too.
    other.again();
    other.desk().open(first).unwrap();
    other.type_in("週會", "討論時程\n預算").unwrap();
    assert!(other.desk().unsent());
    other.sync();
    assert!(!other.desk().unsent());
    manager.again();
    manager.sync();
    assert_eq!(manager.text(first).as_deref(), Some("討論時程\n預算"));
    let seated = manager.desk().seated();
    assert_eq!(seated.len(), 2);
    assert!(seated[0].here && seated[0].role == Role::Owner);
    assert!(seated[1].name == "李美玲" && seated[1].heard_ms.is_some());
}

#[test]
fn the_page_leads_from_one_step_to_the_next() {
    let root = folder("share-page");
    let share = root.join("share");
    std::fs::create_dir_all(&share).unwrap();
    let path = share.to_str().unwrap();
    let mut manager = Computer::new(&root.join("manager"));
    let mut other = Computer::new(&root.join("other"));
    let (ours, theirs) = (manager.place.clone(), other.place.clone());
    assert_eq!(manager.desk().share_page().line, Some(Line::Invitation));
    assert_eq!(manager.desk().pause(true), None);
    manager.desk().found(&ours).unwrap();
    manager.desk().add_person("王主任").unwrap();
    let page = manager.desk().share_page();
    assert_eq!((page.line, page.rows.len()), (Some(Line::Folder), 0));
    let desk = manager.desk();
    assert_eq!(
        desk.preview_share(Line::Folder, "共用"),
        Err(ShareError::NoFolder)
    );
    assert!(desk.preview_share(Line::Folder, path).is_ok());
    let did = desk.share_line(&ours, Line::Folder, path);
    assert_eq!(did, Ok(Did::Shared));
    assert!(manager.desk().pause(true) < Some(std::time::Duration::from_secs(10)));
    manager.sync();
    assert!(manager.desk().pause(true) < manager.desk().pause(false));
    assert!(manager.desk().tell_sync().unwrap().ends_with("同步"));

    let did = manager
        .desk()
        .share_line(&ours, Line::Person, "李美玲 唯讀");
    let Ok(Did::Invited(handed)) = did else {
        panic!("{did:?}");
    };
    let row = manager.desk().share_page().rows.remove(0);
    assert!(row.title == "李美玲" && row.agree.is_none() && row.take_back.is_some());
    assert!(other.desk().preview_share(Line::Invitation, "x").is_err());
    let did = other.desk().share_line(&theirs, Line::Invitation, &handed);
    assert_eq!(did, Ok(Did::Asked));
    // What a trip brings after the user thought better of it counts for nothing.
    let late = other.desk().trip().unwrap().unwrap().run(move_new);
    other.desk().stop_asking(&theirs).unwrap();
    other.desk().arrive(&theirs, late).unwrap();
    assert_eq!(other.desk().standing(), Standing::None);

    manager.desk().withdraw(manager_invite(&row.of)).unwrap();
    let did = manager
        .desk()
        .share_line(&ours, Line::Person, "李美玲 唯讀");
    let Ok(Did::Invited(handed)) = did else {
        panic!("{did:?}");
    };
    other
        .desk()
        .share_line(&theirs, Line::Invitation, &handed)
        .unwrap();
    other.sync();
    let waits = other.desk().share_page();
    let letters = waits.letters.unwrap();
    assert!(waits.asks && waits.line.is_none());
    manager.sync();
    let row = manager.desk().share_page().rows.remove(0);
    assert!(row.agree.is_some() && row.detail.contains(&letters));
    manager.desk().admit(manager_invite(&row.of)).unwrap();
    manager.sync();
    other.sync();
    let page = other.desk().share_page();
    assert!(page.line == Some(Line::Another) && page.rows.len() == 3 && !page.asks);
    assert!(!other.desk().writes_team() && manager.desk().writes_team());
}

fn manager_invite(of: &Of) -> Id {
    match of {
        Of::Invite(id) => *id,
        of => panic!("{of:?}"),
    }
}

#[test]
fn only_the_manager_says_who_is_in_the_team() {
    let (root, mut manager) = shared("share-people");
    let mut other = join(&root, &mut manager, "李美玲", false);
    let read_only = |error: SaveError| match error {
        SaveError::Store(error) => assert_eq!(error.kind, ErrorKind::ReadOnly),
        _ => panic!("{error:?}"),
    };
    read_only(other.desk().add_person("陳").unwrap_err());
    assert_eq!(other.desk().invite("陳", false), Err(ShareError::NotOwner));
    let me = other.desk().vaults().me(Home::Team);
    other.desk().open(me).unwrap();
    read_only(other.type_in("李經理", "").unwrap_err());
    other.desk().abandon();
    other.sync();
    assert!(other.desk().troubles().is_empty());

    // Who may only read changes nothing at all.
    let mut reader = join(&root, &mut manager, "陳", true);
    reader.desk().begin(Home::Team).unwrap();
    read_only(reader.type_in("a", "b").unwrap_err());
    reader.desk().abandon();
    let id = manager.write("公告", "內容");
    manager.sync();
    reader.sync();
    assert_eq!(reader.text(id).as_deref(), Some("內容"));
    assert_eq!(manager.desk().seated()[2].role, Role::Reader);
}

#[test]
fn another_computer_of_the_manager_is_a_manager() {
    let (root, mut manager) = shared("share-twice");
    let mut second = join(&root, &mut manager, "王主任", false);
    assert!(second.desk().vaults().members()[0].manager);
    let me = second.desk().vaults().me(Home::Team);
    assert_eq!(me, manager.desk().vaults().me(Home::Team));
    // People may be added on both, but only one has the key that lets them in.
    second.desk().add_person("陳").unwrap();
    assert!(!second.desk().lets_in());
    second.sync();
    manager.sync();
    assert_eq!(manager.desk().vaults().members().len(), 2);
}

#[test]
fn a_code_is_good_for_one() {
    let (root, mut manager) = shared("share-code");
    manager.sync();
    let handed = manager.desk().invite("李美玲", false).unwrap();
    let mut one = Computer::new(&root.join("one"));
    let mut two = Computer::new(&root.join("two"));
    for computer in [&mut one, &mut two] {
        let place = computer.place.clone();
        computer.desk().ask_in(&place, &handed).unwrap();
        computer.trip();
    }
    assert_eq!(
        two.desk().standing(),
        Standing::Waits(Some(Answer::Taken)),
        "the user hears that someone was faster"
    );
    manager.sync();
    let old = manager.desk().invites()[0].invite;
    // Asking again gives another code, and then that of before is good for nothing.
    let handed = manager.desk().invite("李美玲", false).unwrap();
    assert_eq!(manager.desk().admit(old), Err(ShareError::NoRequest));
    assert_eq!(manager.desk().invites().len(), 1);
    let place = two.place.clone();
    two.desk().ask_in(&place, &handed).unwrap();
    two.trip();
    manager.sync();
    let invite = manager.desk().invites()[0].invite;
    manager.desk().admit(invite).unwrap();
    manager.sync();
    assert!(two.trip().joined && !one.trip().joined);

    // No longer waiting leaves nothing behind.
    let place = one.place.clone();
    one.desk().stop_asking(&place).unwrap();
    assert_eq!(one.desk().standing(), Standing::None);
    let spaces = std::fs::read_dir(root.join("one/data/spaces")).unwrap();
    assert_eq!(spaces.count(), 0);
    one.again();
}

#[test]
fn a_space_of_ones_own_makes_room_if_nothing_is_in_it() {
    let (root, mut manager) = shared("share-own");
    manager.sync();
    let handed = manager.desk().invite("李美玲", false).unwrap();
    let mut other = Computer::new(&root.join("other"));
    let place = other.place.clone();
    // As someone does who types their name where it says so.
    other.desk().found(&place).unwrap();
    other.desk().add_person("李美玲").unwrap();
    other.desk().ask_in(&place, &handed).unwrap();
    other.again();
    assert_eq!(other.desk().standing(), Standing::Waits(None));

    let mut full = Computer::new(&root.join("full"));
    let place = full.place.clone();
    full.desk().found(&place).unwrap();
    full.desk().add_person("李美玲").unwrap();
    let id = full.write("內容", "不可以不見");
    let asked = full.desk().ask_in(&place, &handed);
    assert_eq!(asked, Err(ShareError::HasNotes));
    full.desk().delete(id).unwrap();
    let asked = full.desk().ask_in(&place, &handed);
    assert_eq!(asked, Err(ShareError::HasNotes), "it can be brought back");
}

#[test]
fn a_folder_that_is_away_only_delays() {
    let (root, mut manager) = shared("share-away");
    let mut other = join(&root, &mut manager, "李美玲", false);
    std::fs::rename(root.join("share"), root.join("moved")).unwrap();
    let id = other.write("筆記", "先留著");
    other.sync();
    assert!(other.desk().unsent());
    let troubles = other.desk().troubles();
    assert!(troubles.len() == 1 && troubles[0].contains("連不上"));
    // Nothing is made where the folder should be.
    assert!(!root.join("share").exists());
    let invite = manager.desk().invite("陳", false);
    assert!(invite.is_ok());

    let moved = root.join("moved");
    other.desk().move_folder(moved.to_str().unwrap()).unwrap();
    other.again();
    other.sync();
    assert!(other.desk().troubles().is_empty() && !other.desk().unsent());
    manager.desk().move_folder(moved.to_str().unwrap()).unwrap();
    manager.sync();
    assert_eq!(manager.text(id).as_deref(), Some("先留著"));
}

#[test]
fn what_is_in_the_place_of_an_answer_is_put_aside() {
    let (root, mut manager) = shared("share-junk");
    manager.sync();
    let handed = manager.desk().invite("李美玲", false).unwrap();
    let invite = manager.desk().invites()[0].invite;
    let spaces = root.join("share/spaces");
    let space = std::fs::read_dir(spaces).unwrap().next().unwrap().unwrap();
    let place = space.path().join("join");
    std::fs::create_dir_all(&place).unwrap();
    std::fs::write(place.join(invite.to_string()), "x").unwrap();
    manager.sync();
    assert_eq!(manager.desk().invites()[0].request, Asks::Unreadable);
    assert_eq!(manager.desk().admit(invite), Err(ShareError::NoRequest));

    let mut other = Computer::new(&root.join("other"));
    let own = other.place.clone();
    other.desk().ask_in(&own, &handed).unwrap();
    other.trip();
    manager.sync();
    manager.desk().admit(invite).unwrap();
    manager.sync();
    assert!(other.trip().joined);
}

#[test]
fn letting_in_goes_on_where_it_stopped() {
    let (root, mut manager) = shared("share-stopped");
    manager.sync();
    let handed = manager.desk().invite("李美玲", false).unwrap();
    let mut other = Computer::new(&root.join("other"));
    let place = other.place.clone();
    other.desk().ask_in(&place, &handed).unwrap();
    other.trip();
    manager.sync();
    let invite = manager.desk().invites()[0].invite;
    // As it was before the personal vault heard that they are in.
    let copy = |from: &str, to: &str| {
        let _ = std::fs::remove_dir_all(root.join(to));
        copy_all(&root.join(from), &root.join(to));
    };
    manager.desk = None;
    copy("manager/data/vault", "kept");
    copy("manager/data/anchors", "kept-anchors");
    manager.again();
    manager.sync();
    manager.desk().admit(invite).unwrap();
    manager.sync();
    manager.desk = None;
    copy("kept", "manager/data/vault");
    let anchors = root.join("kept-anchors");
    for file in std::fs::read_dir(anchors).unwrap().flatten() {
        // Only the marks of the personal vault are those of before.
        let there = root.join("manager/data/anchors").join(file.file_name());
        if !std::fs::read_dir(root.join("manager/data/spaces"))
            .unwrap()
            .flatten()
            .any(|space| {
                let name = space.file_name().to_string_lossy().to_string();
                file.file_name().to_string_lossy().contains(&name)
            })
        {
            std::fs::copy(file.path(), there).unwrap();
        }
    }
    manager.again();
    manager.sync();
    assert!(manager.desk().invites().is_empty(), "it was used");

    // The same on the other side.
    other.desk = None;
    copy("other/data/vault", "kept");
    copy("other/data/anchors", "kept-anchors");
    other.again();
    assert!(other.trip().joined);
    other.desk = None;
    copy("kept", "other/data/vault");
    let secret = Secret::Password(Zeroizing::new(PASSWORD.into()));
    let opened = other.place.unlock(&secret).unwrap();
    let mut desk = Desk::new(opened, SystemClock, SystemRng, 0);
    desk.start_writing(true).unwrap();
    other.desk = Some(desk);
    assert!(other.trip().joined);
    other.sync();
    assert!(other.desk().troubles().is_empty());
    assert_eq!(other.desk().vaults().members().len(), 2);
}

fn copy_all(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let to = to.join(entry.file_name());
        match entry.path().is_dir() {
            true => copy_all(&entry.path(), &to),
            false => drop(std::fs::copy(entry.path(), to).unwrap()),
        }
    }
}

/// Two computers that changed a note at the same time, and the note.
fn both_changed(name: &str, manager: &str, other: &str) -> (Computer, Computer, Id) {
    both_changed_from(name, "- [ ] 訂會議室\n預算", manager, other)
}

/// The same, of a note with that text.
fn both_changed_from(
    name: &str,
    base: &str,
    manager: &str,
    other: &str,
) -> (Computer, Computer, Id) {
    let (root, mut first) = shared(name);
    let id = first.write("週會", base);
    let mut second = join(&root, &mut first, "李美玲", false);
    second.sync();
    for (computer, text) in [(&mut first, manager), (&mut second, other)] {
        computer.desk().open(id).unwrap();
        computer.type_in("週會", text).unwrap();
    }
    first.sync();
    second.sync();
    first.sync();
    (first, second, id)
}

fn told(computer: &mut Computer) -> Vec<(String, String)> {
    let choices = computer.desk().choices().unwrap();
    let rows = choices.rows.iter();
    rows.map(|past| computer.desk().tell_past(past)).collect()
}

#[test]
fn what_both_changed_is_chosen_by_one_of_them() {
    let (mut manager, mut other, id) = both_changed(
        "share-both",
        "- [ ] 訂大會議室\n預算\n甲",
        "- [ ] 訂小會議室\n預算\n",
    );
    for computer in [&mut manager, &mut other] {
        assert!(computer.desk().is_undecided());
        assert_eq!(computer.desk().undecided(), [(id, "週會".into())]);
        let page = computer.desk().board(Board::Week);
        assert_eq!(page[0].title, "請選擇版本");
        assert_eq!(page[0].items[0].at.note, id);
    }
    let mut rows = told(&mut manager);
    assert_eq!(rows.remove(0).0, "兩邊都保留");
    rows.sort();
    let row = |who: &str, line: &str| (who.to_string(), format!("「{line}」"));
    let found = [
        row("您的版本", "訂大會議室"),
        row("李美玲的版本", "訂小會議室"),
    ];
    assert_eq!(rows, found);

    // What only one changed is in each of them.
    let choices = manager.desk().choices().unwrap();
    for past in &choices.rows {
        assert!(past.note.text.contains("甲"), "{}", past.note.text);
    }
    let both = &choices.rows[0].note.text;
    assert!(both.contains("大會議室") && both.contains("小會議室"));

    let names = told(&mut manager);
    let at = names.iter().position(|(who, _)| who == "李美玲的版本");
    let hers = &choices.rows[at.unwrap()];
    manager.desk().bring_back(hers).unwrap();
    assert!(!manager.desk().is_undecided() && manager.desk().choices().is_err());
    manager.sync();
    other.sync();
    let text = other.text(id).unwrap();
    assert!(text.contains("小會議室") && !text.contains("大會議室") && text.contains("甲"));
    assert!(other.desk().undecided().is_empty());

    // It can be taken back, and that is a change like any other.
    manager.desk().undo().unwrap();
    manager.sync();
    other.sync();
    assert_eq!(manager.text(id), other.text(id));
    assert!(other.desk().undecided().is_empty());
}

#[test]
fn nobody_chooses_over_what_they_have_not_seen() {
    let (mut manager, mut other, id) =
        both_changed("share-unseen", "- [ ] 甲\n預算", "- [ ] 乙\n預算");
    let choices = manager.desk().choices().unwrap();
    other.type_in("週會", "- [ ] 丙\n預算").unwrap();
    other.sync();
    manager.sync();
    let refused = manager.desk().bring_back(&choices.rows[1]);
    assert_eq!(
        refused,
        Err(SaveError::Store(ErrorKind::NotFound.into())),
        "a version came that was not among them"
    );
    let choices = manager.desk().choices().unwrap();
    let texts: String = choices.rows.iter().map(|r| r.note.text.as_str()).collect();
    assert!(texts.contains('丙') || manager.text(id).unwrap().contains('丙'));
}

#[test]
fn what_a_colleague_took_into_another_note_is_not_written_over() {
    let (root, mut manager) = shared("share-taken");
    let mut other = join(&root, &mut manager, "李同事", false);
    let into = manager.write("甲", "");
    let taken = manager.write("乙", "內容");
    manager.sync();
    other.sync();
    manager.desk().open(taken).unwrap();
    other.desk().open(into).unwrap();
    other.desk().merge(taken).unwrap();
    other.sync();
    manager.sync();
    let related = manager.desk().relate(&Related::Sensitive(false));
    assert_eq!(related, Err(SaveError::Taken));
    let refused = manager.type_in("乙", "內容二");
    assert_eq!(refused, Err(SaveError::Taken));
    assert!(explain(&SaveError::Taken).starts_with("這則筆記已被併入別的筆記"));
    assert_eq!(manager.desk().vaults().follow(taken), into);
}

#[test]
fn a_choice_is_of_what_the_version_said_then() {
    let (mut manager, _other, id) = both_changed("share-stale", "- [ ] 甲\n預算", "- [ ] 乙\n預算");
    manager.desk().open(id).unwrap();
    manager.type_in("週會", "- [ ] 甲二\n預算").unwrap();
    let choices = manager.desk().choices().unwrap();
    manager.desk().open(id).unwrap();
    manager.type_in("週會", "- [ ] 甲三\n預算").unwrap();
    let refused = manager.desk().bring_back(&choices.rows[1]);
    assert_eq!(refused, Err(SaveError::Store(ErrorKind::NotFound.into())));
}

#[test]
fn a_note_someone_deleted_and_someone_changed_stays_or_goes() {
    let (root, mut manager) = shared("share-gone");
    let id = manager.write("週會", "預算");
    let mut other = join(&root, &mut manager, "李美玲", false);
    other.sync();
    manager.desk().open(id).unwrap();
    manager.type_in("週會", "預算\n時程").unwrap();
    other.desk().delete(id).unwrap();
    manager.sync();
    other.sync();
    manager.sync();
    assert_eq!(other.text(id).as_deref(), Some("預算\n時程"));
    let rows = told(&mut manager);
    assert!(rows.contains(&("李美玲的版本".into(), "刪除這則筆記".into())));
    assert!(rows.contains(&("您的版本".into(), "整則使用「週會」".into())));
    let at = rows.iter().position(|(_, what)| what == "刪除這則筆記");
    let choices = manager.desk().choices().unwrap();
    manager
        .desk()
        .bring_back(&choices.rows[at.unwrap()])
        .unwrap();
    assert_eq!(manager.text(id), None);
    manager.sync();
    other.sync();
    assert_eq!(other.text(id), None);
}

#[test]
fn a_file_goes_with_the_note() {
    let (root, mut manager) = shared("share-file");
    let id = manager.write("週會", "");
    let bytes = Zeroizing::new("時程表".as_bytes().to_vec());
    let files = manager
        .desk()
        .attach(&[("時程.txt".into(), bytes)])
        .unwrap();
    let file = files[0].id;
    let mut other = join(&root, &mut manager, "李美玲", false);
    let mut reader = join(&root, &mut manager, "陳大文", true);
    for computer in [&mut other, &mut reader] {
        computer.sync();
        computer.again();
        computer.desk().open(id).unwrap();
        assert!(!computer.desk().awaits_file(file));
        let bytes = computer.desk().read_file(file).unwrap();
        assert_eq!(*bytes, "時程表".as_bytes());
    }
    assert!(other.desk().takes_files() && !reader.desk().takes_files());
    // Before a space is shared there is nobody to have the key.
    let mut alone = Computer::new(&root.join("alone"));
    let place = alone.place.clone();
    alone.desk().found(&place).unwrap();
    alone.desk().add_person("王主任").unwrap();
    alone.write("週會", "");
    assert!(!alone.desk().takes_files());
}

#[test]
fn what_someone_took_out_of_the_folder_is_put_back() {
    let (root, mut manager) = shared("share-repair");
    let id = manager.write("週會", "一\n");
    let mut other = join(&root, &mut manager, "李美玲", false);
    assert_eq!(other.text(id).as_deref(), Some("一\n"));
    let row = |computer: &mut Computer, of: Of| {
        let rows = computer.desk().share_page().rows;
        rows.into_iter().find(|row| row.of == of)
    };
    assert!(row(&mut other, Of::Folder).unwrap().agree.is_some());
    std::fs::remove_dir_all(root.join("share/spaces")).unwrap();
    other.sync();
    assert!(other.desk().troubles()[0].contains("檢查共用資料夾"));
    other.desk().repair();
    assert!(row(&mut other, Of::Folder).unwrap().agree.is_none());
    other.sync();
    let done = row(&mut other, Of::Folder).unwrap();
    assert!(done.detail.contains("補回") && done.agree.is_some());
    other.sync();
    assert!(other.desk().troubles().is_empty());

    // What someone changed there only the manager has put right.
    let entry = std::fs::read_dir(root.join("share/spaces")).unwrap();
    let space = entry.map(|entry| entry.unwrap().path()).next().unwrap();
    std::fs::write(space.join("members/0000000002"), "x").unwrap();
    for (computer, may) in [(&mut other, false), (&mut manager, true)] {
        computer.desk().repair();
        computer.sync();
        assert_eq!(row(computer, Of::Wrong).is_some(), may);
        assert_eq!(computer.desk().replace_wrong().is_ok(), may);
        computer.sync();
    }
    assert!(row(&mut manager, Of::Wrong).is_none());
    assert_eq!(manager.desk().troubles(), [""; 0]);
}

/// Puts the files of a computer back as they were.
fn restore(computer: &mut Computer, root: &Path, copy: &Path) {
    computer.desk = None;
    std::fs::remove_dir_all(root).unwrap();
    copy_all(copy, root);
    computer.again();
}

/// How many spaces a computer has a vault of.
fn spaces(root: &Path) -> usize {
    std::fs::read_dir(root.join("data/spaces")).unwrap().count()
}

/// A computer whose vault was put back from a copy, and that wrote something after it.
/// Gives its folder and the two notes.
fn put_back(name: &str, manages: bool) -> (Computer, Computer, PathBuf, [Id; 2]) {
    let (root, mut manager) = shared(name);
    let mut other = join(&root, &mut manager, "李美玲", false);
    let [one, two] = match manages {
        true => [&mut manager, &mut other],
        false => [&mut other, &mut manager],
    };
    let id = one.write("週會", "一\n");
    one.sync();
    two.sync();
    let at = one.place.clone();
    let dirs = std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().path());
    let at = dirs
        .filter(|dir| format!("{at:?}").contains(&format!("{:?}", dir.join("data").join("vault"))));
    let at = at.last().unwrap();
    one.desk = None;
    copy_all(&at, &root.join("copy"));
    one.again();
    one.desk().open(id).unwrap();
    one.type_in("週會", "一\n二\n").unwrap();
    one.sync();
    restore(one, &at, &root.join("copy"));
    // Nobody has noticed yet.
    let bytes = Zeroizing::new("附件".as_bytes().to_vec());
    let new = one.write("新的", "還沒送出\n");
    one.desk().attach(&[("a.txt".into(), bytes)]).unwrap();
    one.desk().open(id).unwrap();
    one.type_in("週會", "零\n一\n").unwrap();
    one.sync();
    assert!(one.desk().is_out());
    assert!(one.desk().troubles()[0].contains("重新加入"));
    two.sync();
    assert_eq!(two.text(new), None);
    (manager, other, at, [id, new])
}

fn all_there(computers: [&mut Computer; 2], [id, new]: [Id; 2]) {
    for computer in computers {
        computer.sync();
        assert_eq!(computer.desk().troubles(), [""; 0]);
        assert_eq!(computer.text(id).as_deref(), Some("零\n一\n二\n"));
        assert!(computer.text(new).unwrap().starts_with("還沒送出"));
        computer.desk().open(new).unwrap();
        let file = computer.desk().vaults().note(new).unwrap().files[0].id;
        assert_eq!(*computer.desk().read_file(file).unwrap(), "附件".as_bytes());
        computer.again();
        assert_eq!(computer.desk().standing(), Standing::Shared);
        assert_eq!(computer.text(id).as_deref(), Some("零\n一\n二\n"));
    }
}

#[test]
fn a_computer_that_was_put_back_joins_again_and_loses_nothing() {
    for wiped in [false, true] {
        let name = format!("share-back-{wiped}");
        let (mut manager, mut other, at, notes) = put_back(&name, false);
        let place = other.place.clone();
        assert_eq!(
            other.desk().share_page().line,
            Some(Line::Another),
            "it can ask again"
        );
        let handed = manager.desk().invite("李美玲", false).unwrap();
        other.desk().ask_in(&place, &handed).unwrap();
        assert_eq!(spaces(&at), 2);
        // What there was can still be read meanwhile.
        other.again();
        other.sync();
        assert!(other.text(notes[0]).is_some());
        assert!(other.desk().share_page().letters.is_some());
        manager.sync();
        let invite = manager.desk().invites()[0].invite;
        manager.desk().admit(invite).unwrap();
        manager.sync();
        if wiped {
            // Only the list is left, so the rest comes from what it had before.
            let shared = at.parent().unwrap().join("share/spaces");
            let space = std::fs::read_dir(shared).unwrap().next().unwrap().unwrap();
            std::fs::remove_dir_all(space.path().join("new")).unwrap();
        }
        assert!(other.trip().joined);
        other.again();
        other.sync();
        assert_eq!(spaces(&at), 1);
        assert!(!other.desk().is_out());
        if wiped {
            assert!(!other.desk().troubles().is_empty());
            other.desk().repair();
            other.sync();
            manager.desk().repair();
            manager.sync();
        }
        other.sync();
        manager.sync();
        other.sync();
        all_there([&mut manager, &mut other], notes);
        assert_eq!(manager.desk().vaults().members().len(), 2);
    }
}

#[test]
fn a_manager_who_was_put_back_needs_nobody() {
    let (mut manager, mut other, at, notes) = put_back("share-back-own", true);
    let rows = manager.desk().share_page().rows;
    assert_eq!(rows[0].of, Of::Again);
    let place = manager.place.clone();
    manager.desk().come_back(&place).unwrap();
    manager.sync();
    assert_eq!(spaces(&at), 1);
    assert!(manager.desk().lets_in() && !manager.desk().is_out());
    assert_eq!(
        manager.desk().come_back(&place),
        Err(ShareError::Seated),
        "once is enough"
    );
    other.sync();
    all_there([&mut manager, &mut other], notes);
    assert!(manager.desk().invite("陳", false).is_ok());
}

#[test]
fn only_one_computer_at_a_time_looks_after_the_list() {
    let (root, mut first) = shared("share-passed");
    let at = root.join("manager");
    let mut other = join(&root, &mut first, "李美玲", false);
    // The computer broke, and the vault went to a new one.
    first.desk = None;
    copy_all(&at, &root.join("new"));
    first.again();
    join(&root, &mut first, "陳", false);
    let place = Place::new(&root.join("new"), 256 << 20);
    let mut second = Computer { place, desk: None };
    second.again();
    second.sync();
    assert!(!second.desk().lets_in());
    assert!(second
        .desk()
        .troubles()
        .iter()
        .any(|t| t.contains("由這台接手")));
    assert_eq!(second.desk().invite("林", false), Err(ShareError::NotOwner));
    second.again();
    let row = row_of(&mut second, Of::Again).unwrap();
    assert!(row.agree.is_some());
    second.sync();
    let place = second.place.clone();
    second.desk().come_back(&place).unwrap();
    second.sync();
    assert!(second.desk().lets_in());
    assert_eq!(second.desk().troubles(), [""; 0]);
    let mut third = join(&root, &mut second, "林", false);

    // The old one was repaired after all, and must not go on with the list.
    first.sync();
    assert!(!first.desk().lets_in() && first.desk().may_come_back());
    let row = row_of(&mut first, Of::Again).unwrap();
    assert_eq!(row.agree, Some("由這台接手"));
    let id = first.write("週會", "一\n");
    first.sync();
    for computer in [&mut other, &mut third, &mut second] {
        computer.sync();
        assert_eq!(computer.text(id).as_deref(), Some("一\n"));
        assert_eq!(computer.desk().troubles(), [""; 0]);
    }
}

#[test]
fn who_lost_everything_comes_back_as_who_they_are() {
    let (root, mut manager) = shared("share-again");
    let mut other = join(&root, &mut manager, "李美玲", false);
    let me = other.desk().vaults().me(Home::Team);
    let id = other.write("週會", "一\n");
    other.sync();
    manager.sync();
    drop(other);
    let seat = seat_of(&mut manager, "李美玲");
    let row = row_of(&mut manager, Of::Seat(seat)).unwrap();
    assert_eq!(row.agree, Some("協助重新加入"));
    let handed = manager.desk().invite_again(seat).unwrap();
    let mut other = Computer::new(&root.join("anew"));
    let place = other.place.clone();
    other.desk().ask_in(&place, &handed).unwrap();
    other.sync();
    manager.sync();
    let invite = manager.desk().invites()[0].invite;
    manager.desk().admit(invite).unwrap();
    manager.sync();
    other.sync();
    assert_eq!(other.desk().vaults().me(Home::Team), me);
    assert_eq!(other.text(id).as_deref(), Some("一\n"));
    assert_eq!(manager.desk().vaults().members().len(), 2);
}

#[test]
fn who_has_a_seat_does_not_ask_again() {
    let (root, mut manager) = shared("share-seated");
    let mut other = join(&root, &mut manager, "李美玲", false);
    let handed = manager.desk().invite("李美玲", false).unwrap();
    let place = other.place.clone();
    let asked = other.desk().ask_in(&place, &handed);
    assert_eq!(asked, Err(ShareError::Seated));
}

fn row_of(computer: &mut Computer, of: Of) -> Option<Row> {
    let mut rows = computer.desk().share_page().rows.into_iter();
    rows.find(|row| row.of == of)
}

fn seat_of(computer: &mut Computer, name: &str) -> Id {
    let seated = computer.desk().seated();
    seated.iter().find(|seat| seat.name == name).unwrap().seat
}

fn go_on(computer: &mut Computer) {
    computer.sync();
    let row = row_of(computer, Of::Next).unwrap();
    assert_eq!(row.agree, Some("換過去"), "{row:?}");
    let place = computer.place.clone();
    computer.desk().go_on(&place).unwrap();
    computer.sync();
}

#[test]
fn a_space_made_anew_without_a_button_says_why() {
    let (root, mut manager) = shared("share-next-not-yet");
    let mut other = join(&root, &mut manager, "李美玲", false);
    other.sync();
    manager.sync();
    manager.desk().plan(false).unwrap();
    let place = manager.place.clone();
    manager.desk().rebuild(&place).unwrap();
    manager.sync();
    other.sync();
    // The folder was not reached since it was opened.
    assert!(row_of(&mut other, Of::Next).unwrap().agree.is_some());
    // The folder cannot be reached any more.
    std::fs::rename(root.join("share"), root.join("away")).unwrap();
    other.sync();
    let row = row_of(&mut other, Of::Next).unwrap();
    assert_eq!(row.agree, None);
    assert!(row.detail.contains("現在還不能換"), "{row:?}");
    assert!(row.detail.contains("連上共用資料夾"), "{row:?}");
    assert!(!row.detail.contains("換過去以後"), "{row:?}");
}

#[test]
fn who_has_left_sees_nothing_more_and_the_others_go_on() {
    let (root, mut manager) = shared("share-rebuild");
    let mut stays = join(&root, &mut manager, "李美玲", false);
    let mut leaves = join(&root, &mut manager, "陳大文", false);
    let id = stays.write("週會", "一\n");
    let bytes = Zeroizing::new("附件".as_bytes().to_vec());
    stays.desk().attach(&[("a.txt".into(), bytes)]).unwrap();
    for _ in 0..2 {
        stays.sync();
        manager.sync();
        leaves.sync();
    }
    let place = manager.place.clone();
    assert_eq!(manager.desk().rebuild(&place), Err(ShareError::NotYet));
    assert!(row_of(&mut manager, Of::Rebuild).is_some());
    manager.desk().plan(false).unwrap();
    let [out, reads] = ["陳大文", "李美玲"].map(|name| seat_of(&mut manager, name));
    manager.desk().plan_seat(out);
    manager.desk().plan_role(reads);
    let row = row_of(&mut manager, Of::Seat(out)).unwrap();
    assert_eq!(row.take_back, Some("留下"));
    // Changing one's mind changes nothing.
    manager.desk().drop_plan();
    manager.desk().plan(false).unwrap();
    manager.desk().plan_seat(out);
    let row = &manager.desk().share_page().rows[0];
    assert!(row.of == Of::Plan && row.detail.contains("移出 1 台"));
    manager.desk().rebuild(&place).unwrap();
    // It goes on after locking, wherever it was.
    manager.trip();
    manager.again();
    let page = manager.desk().share_page();
    assert!(page.said[0].0.contains("重建的團隊空間"), "{page:?}");
    stays.sync();
    assert!(row_of(&mut stays, Of::Next).is_none());
    manager.sync();
    assert_eq!(manager.desk().troubles(), [""; 0]);
    assert_eq!(spaces(&root.join("manager")), 1);
    let members = manager.desk().vaults().members();
    assert_eq!(members.len(), 2);

    // What was written before anyone looked goes along, but not to the old space.
    stays.desk().open(id).unwrap();
    let text = stays.text(id).unwrap();
    stays.type_in("週會", &format!("{text}二\n")).unwrap();
    go_on(&mut stays);
    manager.sync();
    leaves.sync();
    assert!(manager.text(id).unwrap().ends_with("二\n"));
    assert!(!leaves.text(id).unwrap().contains("二"));
    assert!(leaves.desk().troubles()[0].contains("重新邀請"));
    assert!(row_of(&mut leaves, Of::Next).is_none());
    for computer in [&mut manager, &mut stays] {
        assert_eq!(computer.desk().troubles(), [""; 0]);
        computer.desk().open(id).unwrap();
        let file = computer.desk().vaults().note(id).unwrap().files[0].id;
        assert_eq!(*computer.desk().read_file(file).unwrap(), "附件".as_bytes());
    }

    // Whoever comes back is who they were, with what they did not send.
    let me = leaves.desk().vaults().me(Home::Team);
    let new = leaves.write("我的", "還沒送出\n");
    leaves.sync();
    let handed = manager.desk().invite("陳大文", false).unwrap();
    let place = leaves.place.clone();
    leaves.desk().ask_in(&place, &handed).unwrap();
    leaves.sync();
    manager.sync();
    let invite = manager.desk().invites()[0].invite;
    manager.desk().admit(invite).unwrap();
    manager.sync();
    leaves.sync();
    manager.sync();
    assert_eq!(manager.text(new).as_deref(), Some("還沒送出\n"));
    assert_eq!(leaves.desk().vaults().me(Home::Team), me);
    assert_eq!(manager.desk().vaults().members().len(), 3);
    assert_eq!(leaves.desk().troubles(), [""; 0]);
}

/// The attachments in the shared folder.
fn shared_files(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => shared_files(&path, found),
            false if path.components().any(|part| part.as_os_str() == "att") => found.push(path),
            false => {}
        }
    }
}

#[test]
fn a_file_that_the_manager_lacks_is_asked_about_and_comes_later() {
    let (root, mut manager) = shared("share-lacks");
    let mut other = join(&root, &mut manager, "李美玲", false);
    let id = other.write("週會", "一\n");
    let bytes = Zeroizing::new("附件".as_bytes().to_vec());
    other.desk().attach(&[("a.txt".into(), bytes)]).unwrap();
    other.sync();
    let mut files = Vec::new();
    shared_files(&root.join("share"), &mut files);
    assert_eq!(files.len(), 1);
    std::fs::remove_file(&files[0]).unwrap();
    manager.sync();
    manager.sync();
    assert!(manager.desk().troubles()[0].contains("1 個附件不在共用資料夾"));
    manager.desk().plan(false).unwrap();
    let row = row_of(&mut manager, Of::Plan).unwrap();
    assert_eq!(row.agree, Some("缺附件仍要重建"));
    assert!(row.detail.contains("還缺 1 個附件"));
    let place = manager.place.clone();
    manager.desk().rebuild(&place).unwrap();
    manager.sync();
    assert_eq!(spaces(&root.join("manager")), 1);
    go_on(&mut other);
    manager.sync();
    manager.sync();
    for computer in [&mut manager, &mut other] {
        assert_eq!(computer.desk().troubles(), [""; 0]);
        computer.desk().open(id).unwrap();
        let file = computer.desk().vaults().note(id).unwrap().files[0].id;
        assert_eq!(*computer.desk().read_file(file).unwrap(), "附件".as_bytes());
    }
}

#[test]
fn who_may_only_read_is_told_what_was_not_sent() {
    let (root, mut manager) = shared("share-reads");
    let mut other = join(&root, &mut manager, "李美玲", false);
    let id = other.write("週會", "一\n");
    other.sync();
    manager.sync();
    manager.desk().plan(false).unwrap();
    let seat = seat_of(&mut manager, "李美玲");
    manager.desk().plan_role(seat);
    let place = manager.place.clone();
    manager.desk().rebuild(&place).unwrap();
    manager.sync();
    other.desk().open(id).unwrap();
    other.type_in("週會", "一\n二\n").unwrap();
    go_on(&mut other);
    assert!(other.desk().troubles()[0].contains("1 則修改"));
    assert!(other.desk().unsent());
    let page = other.desk().share_page();
    let says = |text: &str| page.said.iter().any(|(words, _)| words.contains(text));
    assert!(says("有修改只留在這台電腦"));
    assert!(!says("修改都已送出") && !says("還有修改等著送出"));
    // Local-only changes do not hurry the next sync.
    assert!(other.desk().pause(true) < other.desk().pause(false));
    assert_eq!(other.text(id).as_deref(), Some("一\n二\n"));
    manager.sync();
    assert_eq!(manager.text(id).as_deref(), Some("一\n"));
}

#[test]
fn someone_goes_on_without_the_manager() {
    let (root, mut manager) = shared("share-apart");
    let mut one = join(&root, &mut manager, "李美玲", false);
    let mut two = join(&root, &mut manager, "陳大文", false);
    let id = one.write("週會", "一\n");
    one.sync();
    two.sync();
    drop(manager);
    let place = one.place.clone();
    assert!(!one.desk().lets_in());
    one.desk().plan(false).unwrap();
    one.desk().rebuild(&place).unwrap();
    one.sync();
    assert!(one.desk().lets_in());
    assert_eq!(one.desk().troubles(), [""; 0]);
    let me = one.desk().vaults().me(Home::Team);
    let members = one.desk().vaults().members();
    assert!(members.len() == 3 && members.iter().all(|m| m.manager == (m.id == me)));

    // Nobody else goes there without an invitation, and to no other space at all.
    two.desk().open(id).unwrap();
    two.type_in("週會", "一\n二\n").unwrap();
    two.sync();
    assert!(row_of(&mut two, Of::Next).is_none());
    let (_, mut stranger) = shared("share-stranger");
    let place = two.place.clone();
    for (host, strange) in [(&mut stranger, true), (&mut one, false)] {
        let handed = host.desk().invite("陳大文", false).unwrap();
        host.sync();
        two.desk().ask_in(&place, &handed).unwrap();
        two.sync();
        host.sync();
        let invite = host.desk().invites()[0].invite;
        host.desk().admit(invite).unwrap();
        host.sync();
        two.sync();
        let said = two.desk().troubles();
        assert_eq!(said.iter().any(|s| s.contains("另一個團隊")), strange);
        assert!(two.text(id).unwrap().ends_with("二\n"));
    }
    one.sync();
    assert_eq!(one.text(id).as_deref(), Some("一\n二\n"));
    assert_eq!(one.desk().vaults().members().len(), 3);
}

/// A manager with one invitation, someone who has answered it, and where the answer is.
fn answered(name: &str) -> (PathBuf, Computer, Zeroizing<String>, Id, PathBuf) {
    let (root, mut manager) = shared(name);
    manager.sync();
    let handed = manager.desk().invite("李美玲", false).unwrap();
    let invite = manager.desk().invites()[0].invite;
    let mut other = Computer::new(&root.join("first"));
    let place = other.place.clone();
    other.desk().ask_in(&place, &handed).unwrap();
    other.trip();
    manager.sync();
    let spaces = root.join("share/spaces");
    let space = std::fs::read_dir(spaces).unwrap().next().unwrap().unwrap();
    let file = space.path().join("join").join(invite.to_string());
    (root, manager, handed, invite, file)
}

fn request(manager: &mut Computer) -> Asks {
    manager.desk().invites().pop().unwrap().request
}

#[test]
fn a_request_that_came_again_can_still_be_let_in() {
    let (_, mut manager, _, invite, _) = answered("share-same-request");
    let first = request(&mut manager);
    assert!(matches!(first, Asks::Someone(..)));
    manager.sync();
    manager.sync();
    assert_eq!(request(&mut manager), first);
    manager.desk().admit(invite).unwrap();
}

#[test]
fn a_request_that_was_replaced_is_not_let_in() {
    let (root, mut manager, handed, invite, file) = answered("share-changed-request");
    let first = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    let mut second = Computer::new(&root.join("second"));
    let place = second.place.clone();
    second.desk().ask_in(&place, &handed).unwrap();
    second.trip();
    manager.sync();
    assert_eq!(request(&mut manager), Asks::Changed);
    assert_eq!(manager.desk().admit(invite), Err(ShareError::NoRequest));
    // The first one put back does not undo it.
    std::fs::write(&file, first).unwrap();
    manager.sync();
    assert_eq!(request(&mut manager), Asks::Changed);
    assert_eq!(manager.desk().admit(invite), Err(ShareError::NoRequest));
    manager.desk().withdraw(invite).unwrap();
    assert!(manager.desk().invites().is_empty());
}

#[test]
fn a_request_that_became_unreadable_is_not_let_in() {
    let (_, mut manager, _, invite, file) = answered("share-spoiled-request");
    let first = std::fs::read(&file).unwrap();
    std::fs::write(&file, "x").unwrap();
    manager.sync();
    assert_eq!(request(&mut manager), Asks::Changed);
    std::fs::write(&file, first).unwrap();
    manager.sync();
    assert_eq!(manager.desk().admit(invite), Err(ShareError::NoRequest));
}

#[test]
fn a_manager_who_cannot_be_let_in_again_is_not_left_waiting() {
    let (root, mut first) = shared("share-back-fails");
    first.desk = None;
    copy_all(&root.join("manager"), &root.join("new"));
    first.again();
    first.write("週會", "一\n");
    first.sync();
    // A copy of the vault, which is out as the other one has gone on.
    let place = Place::new(&root.join("new"), 256 << 20);
    let mut second = Computer { place, desk: None };
    second.again();
    second.sync();
    assert!(second.desk().is_out());
    // Both let someone in without knowing of each other, so that there are two lists,
    // and nothing more can go into either.
    join(&root, &mut first, "陳", false);
    let spaces = root.join("share/spaces");
    let space = std::fs::read_dir(spaces).unwrap().next().unwrap().unwrap();
    let members = std::fs::read_dir(space.path().join("members")).unwrap();
    let last = members.map(|entry| entry.unwrap().path()).max().unwrap();
    let entry = std::fs::read(&last).unwrap();
    std::fs::remove_file(&last).unwrap();
    join(&root, &mut second, "林", false);
    std::fs::write(&last, entry).unwrap();
    second.sync();
    assert!(second.desk().may_come_back());
    let place = second.place.clone();
    // Nothing more can go into this vault.
    let refused = second.desk().come_back(&place);
    assert!(
        matches!(
            &refused,
            Err(ShareError::Save(SaveError::Store(error))) if error.kind == ErrorKind::ReadOnly
        ),
        "{refused:?}"
    );
    assert_eq!(
        second.desk().stop_asking(&place),
        Err(ShareError::NoRequest)
    );
}

#[test]
fn a_path_with_characters_that_reorder_is_no_folder() {
    let (root, mut manager) = shared("share-hostile-path");
    let moved = root.join("share\u{202e}");
    std::fs::create_dir_all(&moved).unwrap();
    assert_eq!(
        manager.desk().move_folder(moved.to_str().unwrap()),
        Err(ShareError::NoFolder)
    );
}

#[test]
fn a_name_cannot_pass_for_the_letters_to_compare() {
    let (root, mut manager) = shared("share-forged-name");
    manager.sync();
    let handed = manager.desk().invite("李美玲", false).unwrap();
    let invite = manager.desk().invites()[0].invite;
    // Whoever asks can say anything of themselves.
    let (_, rest) = handed.split_once('|').unwrap();
    let forged = format!("王」。核對字：假的「{}|{rest}", "長".repeat(60));
    let mut other = Computer::new(&root.join("first"));
    let place = other.place.clone();
    other.desk().ask_in(&place, &forged).unwrap();
    other.trip();
    manager.sync();
    let Asks::Someone(name, letters) = request(&mut manager) else {
        panic!("no request");
    };
    assert!(name.starts_with("王。核對字：假的長"), "{name}");
    assert_eq!(name.chars().count(), 40);
    let row = row_of(&mut manager, Of::Invite(invite)).unwrap();
    let start = format!("核對字：{letters}。申請人自稱「{name}」，申請加入");
    assert!(row.detail.starts_with(&start), "{}", row.detail);
}

/// A manager with an attachment in a change that has not gone to the folder yet: the
/// file of it here, and where it goes there.
fn unsent_file(name: &str) -> (PathBuf, Computer, Id, PathBuf, PathBuf) {
    let (root, mut manager) = shared(name);
    manager.sync();
    let id = manager.write("週會", "一\n");
    let bytes = Zeroizing::new("附件".as_bytes().to_vec());
    let files = manager.desk().attach(&[("a.txt".into(), bytes)]).unwrap();
    // It is made ready to be sent, and goes with the next trip.
    assert!(manager.trip().again);
    let name = files[0].id.to_string();
    // Those that were sent are kept as attachments, too.
    let mut files = Vec::new();
    shared_files(&root.join("manager"), &mut files);
    let here = files
        .into_iter()
        .find(|path| path.file_stem().is_some_and(|stem| *stem == *name))
        .unwrap();
    let spaces = root.join("share/spaces");
    let space = std::fs::read_dir(spaces).unwrap().next().unwrap().unwrap();
    let there = space.path().join("att").join(&name[..2]).join(name);
    assert!(!there.exists());
    (root, manager, id, here, there)
}

/// Backs up into this folder and gives what the user is told.
fn told_of_backup(computer: &mut Computer) -> Option<&'static str> {
    let report = computer.desk().back_up(true).unwrap().run();
    assert!(computer.desk().backed_up(report).is_none());
    computer.desk().tell_backup()
}

fn back_up_into(computer: &mut Computer, folder: &Path) {
    std::fs::create_dir_all(folder).unwrap();
    let place = computer.place.clone();
    computer.desk().back_up_to(&place, folder).unwrap();
}

#[test]
fn a_backup_checks_the_files_of_a_shared_space() {
    let (root, mut manager, _, here, _) = unsent_file("share-backup-files");
    back_up_into(&mut manager, &root.join("backups"));
    assert_eq!(told_of_backup(&mut manager), None);
    let mut bytes = std::fs::read(&here).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&here, bytes).unwrap();
    assert_eq!(told_of_backup(&mut manager), Some("有檔案讀不到或損壞"));
    // A team vault may lack files that are still on their way.
    std::fs::remove_file(&here).unwrap();
    assert_eq!(told_of_backup(&mut manager), None);
}

#[test]
fn a_space_that_is_only_asked_for_is_not_missed_in_a_backup() {
    let (root, mut manager) = shared("share-backup-waits");
    manager.sync();
    let handed = manager.desk().invite("李美玲", false).unwrap();
    let mut other = Computer::new(&root.join("other"));
    let place = other.place.clone();
    other.desk().ask_in(&place, &handed).unwrap();
    back_up_into(&mut other, &root.join("backups"));
    assert_eq!(told_of_backup(&mut other), None);
}

#[test]
fn a_space_with_anything_in_ones_own_note_makes_no_room() {
    let (root, mut manager) = shared("share-own-note");
    manager.sync();
    let handed = manager.desk().invite("李美玲", false).unwrap();
    for (name, texts) in [
        ("written", &["自己記的事"][..]),
        ("erased", &["自己記的事", " \n"]),
    ] {
        let mut full = Computer::new(&root.join(name));
        let place = full.place.clone();
        full.desk().found(&place).unwrap();
        full.desk().add_person("李美玲").unwrap();
        let me = full.desk().vaults().me(Home::Team);
        for text in texts {
            full.desk().open(me).unwrap();
            full.type_in("李美玲", text).unwrap();
        }
        let asked = full.desk().ask_in(&place, &handed);
        assert_eq!(asked, Err(ShareError::HasNotes), "{name}");
        assert_eq!(spaces(&root.join(name)), 1);
    }
}

fn attached(manager: &mut Computer, id: Id) -> Id {
    manager.desk().open(id).unwrap();
    manager.desk().vaults().note(id).unwrap().files[0].id
}

#[test]
fn a_file_that_is_damaged_here_is_brought_back_from_the_folder() {
    let (_, mut manager, id, here, there) = unsent_file("share-damaged-here");
    std::fs::create_dir_all(there.parent().unwrap()).unwrap();
    std::fs::copy(&here, &there).unwrap();
    std::fs::write(&here, "x").unwrap();
    manager.sync();
    manager.sync();
    let file = attached(&mut manager, id);
    assert!(!manager.desk().awaits_file(file));
    assert_eq!(*manager.desk().read_file(file).unwrap(), "附件".as_bytes());
}

#[test]
fn a_file_that_is_damaged_everywhere_is_told_and_holds_nothing_up() {
    let (root, mut manager, id, here, there) = unsent_file("share-damaged-all");
    // Of the right length, and not what it was.
    let mut bytes = std::fs::read(&here).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&here, bytes).unwrap();
    manager.sync();
    manager.sync();
    assert!(!there.exists());
    let troubles = manager.desk().troubles();
    assert!(
        troubles
            .iter()
            .any(|t| t.contains("1 個附件不在共用資料夾")),
        "{troubles:?}"
    );
    let file = attached(&mut manager, id);
    assert!(manager.desk().awaits_file(file));
    // The note went, and what comes later goes too.
    let mut other = join(&root, &mut manager, "李美玲", false);
    assert_eq!(manager.text(id).as_deref(), Some("一\n"));
    assert_eq!(other.text(id), manager.text(id));
    let new = manager.write("新的", "二\n");
    manager.sync();
    other.sync();
    assert_eq!(other.text(new).as_deref(), Some("二\n"));
    assert!(!manager.trip().again);
}

/// A note can still count as open for what is shown when its lines no longer leave
/// anything to choose; it is not listed then, as there is nothing to open.
#[test]
fn what_is_listed_to_choose_can_be_opened() {
    let (mut manager, mut other, id) =
        both_changed("share-unpaired", "大會議室\n預算", "小會議室\n預算");
    for computer in [&mut manager, &mut other] {
        computer.desk().open(id).unwrap();
        assert!(computer.desk().is_undecided());
        // One of the two writes the line as it was, so only the other one changed it.
        computer.type_in("週會", "- [ ] 訂會議室\n預算").unwrap();
        let listed = !computer.desk().undecided().is_empty();
        assert_eq!(listed, computer.desk().choices().is_ok());
        assert_eq!(listed, computer.desk().is_undecided());
        assert!(!listed);
    }
}

/// The folders in the shared folder, one for each space.
fn space_dirs(share: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(share.join("spaces")).unwrap();
    entries.map(|entry| entry.unwrap().path()).collect()
}

/// The files of this kind below a folder.
fn files_in(folder: &Path, part: &str, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => files_in(&path, part, found),
            false if path.components().any(|p| p.as_os_str() == part) => found.push(path),
            false => {}
        }
    }
}

#[test]
fn what_has_not_all_come_is_told_before_the_space_is_made_anew() {
    let (root, mut manager) = shared("share-uncollected");
    let mut other = join(&root, &mut manager, "李美玲", false);
    other.write("週會", "一\n");
    other.sync();
    manager.sync();
    // The next file of theirs is not all there.
    let mut files = Vec::new();
    files_in(&space_dirs(&root.join("share"))[0], "new", &mut files);
    let seat = seat_of(&mut manager, "李美玲").to_string();
    files.retain(|path| path.to_str().unwrap().contains(&seat));
    files.sort();
    let last = files.last().unwrap();
    let number: u64 = last.file_name().unwrap().to_str().unwrap().parse().unwrap();
    std::fs::write(last.with_file_name(format!("{:020}", number + 1)), "x").unwrap();
    manager.sync();
    manager.desk().plan(false).unwrap();
    let place = manager.place.clone();
    assert_eq!(manager.desk().rebuild(&place), Err(ShareError::Uncollected));
    let row = row_of(&mut manager, Of::Plan).unwrap();
    assert!(row.detail.contains("李美玲"), "{row:?}");
    assert_eq!(row.agree, Some("仍要重建"));
    manager.desk().rebuild(&place).unwrap();
}

#[test]
fn the_space_is_not_made_anew_while_something_waits_to_go() {
    let (_, mut manager, _, _, _) = unsent_file("share-unsent-rebuild");
    manager.desk().plan(false).unwrap();
    let place = manager.place.clone();
    assert_eq!(manager.desk().rebuild(&place), Err(ShareError::NotYet));
    manager.sync();
    manager.desk().rebuild(&place).unwrap();
}

#[test]
fn taking_over_with_a_list_that_lacks_its_end_is_told_first() {
    let (root, mut manager) = shared("share-behind");
    let mut other = join(&root, &mut manager, "李美玲", false);
    let at = root.join("manager");
    manager.desk = None;
    copy_all(&at, &root.join("copy"));
    manager.again();
    manager.write("週會", "一\n");
    manager.sync();
    join(&root, &mut manager, "陳大文", false);
    // Who saw the list with them in it says so.
    other.sync();
    other.write("別的", "二\n");
    other.sync();
    let space = space_dirs(&root.join("share")).remove(0);
    let entries = std::fs::read_dir(space.join("members")).unwrap();
    let mut entries: Vec<_> = entries.map(|e| e.unwrap().path()).collect();
    entries.sort();
    std::fs::remove_file(entries.pop().unwrap()).unwrap();
    restore(&mut manager, &at, &root.join("copy"));
    manager.write("新的", "三\n");
    manager.sync();
    manager.sync();
    assert!(
        manager.desk().may_come_back(),
        "{:?}",
        manager.desk().troubles()
    );
    let place = manager.place.clone();
    assert_eq!(manager.desk().come_back(&place), Err(ShareError::Behind));
    manager.desk().come_back(&place).unwrap();
}

#[test]
fn what_cannot_be_read_of_the_old_vault_stays_there_and_holds_nothing_up() {
    let (root, mut manager) = shared("share-set-aside");
    let mut other = join(&root, &mut manager, "李美玲", false);
    let id = other.write("週會", "一\n");
    other.sync();
    manager.sync();
    let at = root.join(
        std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .find(|name| name.to_str().unwrap().starts_with("李美玲"))
            .unwrap(),
    );
    let mut before = Vec::new();
    files_in(&at.join("data/spaces"), "att", &mut before);
    // It is made ready to be sent, and goes with the next trip.
    other.desk().open(id).unwrap();
    other.type_in("週會", "一\n二\n").unwrap();
    assert!(other.trip().again);
    let mut made = Vec::new();
    files_in(&at.join("data/spaces"), "att", &mut made);
    made.retain(|path| !before.contains(path));
    assert!(!made.is_empty());
    for path in &made {
        std::fs::write(path, "x").unwrap();
    }

    let place = manager.place.clone();
    for round in 0..2 {
        manager.desk().plan(false).unwrap();
        manager.desk().rebuild(&place).unwrap();
        manager.sync();
        go_on(&mut other);
        manager.sync();
        other.sync();
        if round == 0 {
            let troubles = other.desk().troubles();
            assert!(
                troubles.iter().any(|t| t.contains("讀不出來")),
                "{troubles:?}"
            );
            // The old vault is kept, and is not missed.
            assert_eq!(spaces(&at), 2);
        }
        if round == 0 {
            put_away(&mut other);
        }
        other.again();
        other.sync();
        assert_eq!(other.desk().troubles(), [""; 0]);
        assert_eq!(other.desk().standing(), Standing::Shared);
        assert_eq!(other.text(id).as_deref(), Some("一\n"));
    }
    assert_eq!(spaces(&at), 2);
}

#[test]
fn another_folder_starts_with_nothing_known_of_it() {
    let (root, mut manager) = shared("share-moved");
    manager.sync();
    assert!(manager.desk().reached_ms().is_some());
    let trip = manager.desk().trip().unwrap().unwrap();
    let brought = trip.run(move_new);
    copy_all(&root.join("share"), &root.join("moved"));
    let moved = root.join("moved");
    manager.desk().move_folder(moved.to_str().unwrap()).unwrap();
    assert_eq!(manager.desk().reached_ms(), None);
    // What was still under way was for the other folder.
    let desk = manager.desk.as_mut().unwrap();
    desk.arrive(&manager.place, brought).unwrap();
    assert_eq!(manager.desk().reached_ms(), None);
    manager.sync();
    assert!(manager.desk().reached_ms().is_some());
}

#[test]
fn asking_again_does_not_cover_what_stops_the_exchange() {
    let (root, mut manager) = shared("share-two-errors");
    let mut other = join(&root, &mut manager, "李美玲", false);
    // Another team, whose invitation leads to another folder.
    let (second, mut another) = shared("share-two-errors-second");
    let handed = another.desk().invite("李美玲", false).unwrap();
    let place = other.place.clone();
    other.desk().ask_in(&place, &handed).unwrap();
    assert!(second.join("share").exists());
    std::fs::rename(root.join("share"), root.join("away")).unwrap();
    other.trip();
    let troubles = other.desk().troubles();
    assert!(
        troubles.iter().any(|t| t.contains("連不上")),
        "{troubles:?}"
    );
}

#[test]
fn a_plan_is_dropped_when_another_computer_has_taken_the_list_over() {
    let (root, mut first) = shared("share-plan-lost");
    let at = root.join("manager");
    let _other = join(&root, &mut first, "李美玲", false);
    first.desk = None;
    copy_all(&at, &root.join("new"));
    first.again();
    join(&root, &mut first, "陳", false);
    let place = Place::new(&root.join("new"), 256 << 20);
    let mut second = Computer { place, desk: None };
    second.again();
    second.sync();
    first.sync();
    first.desk().plan(false).unwrap();
    let place = second.place.clone();
    second.desk().come_back(&place).unwrap();
    second.sync();
    first.sync();
    let place = first.place.clone();
    assert_eq!(first.desk().rebuild(&place), Err(ShareError::PlanLost));
    assert!(!first.desk().is_planning());
}

#[test]
fn people_of_one_name_are_told_apart() {
    let (_, mut manager) = shared("share-namesakes");
    manager.sync();
    manager.desk().add_person("李美玲").unwrap();
    manager.desk().add_person("陳大文").unwrap();
    let members = manager.desk().vaults().members();
    let second = members.iter().find(|m| m.name == "陳大文").unwrap().id;
    manager.desk().open(second).unwrap();
    manager.type_in("李美玲", "").unwrap();
    assert_eq!(
        manager.desk().invite("李美玲", false),
        Err(ShareError::SameName)
    );
    let labelled = format!("李美玲（{:.4}）", second.to_string());
    manager.desk().invite(&labelled, false).unwrap();
    assert_eq!(manager.desk().invites()[0].name, labelled);
}

#[test]
fn an_old_vault_that_does_not_open_stays_there_and_holds_nothing_up() {
    let (root, mut manager) = shared("share-shut-old");
    let mut other = join(&root, &mut manager, "李美玲", false);
    let at = std::fs::read_dir(&root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            name.starts_with("李美玲")
        })
        .unwrap();
    let old = std::fs::read_dir(at.join("data/spaces")).unwrap().next();
    let old = old.unwrap().unwrap().path();

    let place = manager.place.clone();
    manager.desk().plan(false).unwrap();
    manager.desk().rebuild(&place).unwrap();
    manager.sync();
    other.sync();
    let place_of_other = other.place.clone();
    other.desk().go_on(&place_of_other).unwrap();
    let mut files = Vec::new();
    files_in(&old, old.file_name().unwrap().to_str().unwrap(), &mut files);
    for file in files {
        std::fs::write(file, "x").unwrap();
    }
    other.sync();
    let troubles = other.desk().troubles();
    assert!(
        troubles.iter().any(|t| t.contains("打不開")),
        "{troubles:?}"
    );
    other.again();
    other.sync();
    put_away(&mut other);
    assert_eq!(other.desk().troubles(), [""; 0]);
    assert_eq!(spaces(&at), 2);

    manager.desk().plan(false).unwrap();
    manager.desk().rebuild(&place).unwrap();
    manager.sync();
    go_on(&mut other);
    assert_eq!(other.desk().standing(), Standing::Shared);
    assert_eq!(spaces(&at), 2);
}

/// A manager who made the space anew, and whose computer was then put back to before
/// that. A member who has not moved yet, the folder, the space of before, and a note.
fn put_back_from_before_anew(name: &str) -> (Computer, Computer, PathBuf, PathBuf, Id, Id) {
    let (root, mut manager) = shared(name);
    let mut other = join(&root, &mut manager, "李美玲", false);
    let id = manager.write("週會", "一\n");
    manager.sync();
    other.sync();
    let old = space_dirs(&root.join("share")).remove(0);
    let at = root.join("manager");
    manager.desk = None;
    copy_all(&at, &root.join("copy"));
    manager.again();
    let later = manager.write("之後", "備份以後寫的\n");
    manager.sync();
    manager.desk().plan(false).unwrap();
    let place = manager.place.clone();
    manager.desk().rebuild(&place).unwrap();
    manager.sync();
    other.sync();
    // The computer as it was is kept, too, for those who have it go on.
    manager.desk = None;
    copy_all(&at, &root.join("original"));
    restore(&mut manager, &at, &root.join("copy"));
    (manager, other, root, old, id, later)
}

fn take_over_again(manager: &mut Computer) {
    manager.write("新的", "還沒送出\n");
    manager.sync();
    manager.sync();
    assert!(
        manager.desk().may_come_back(),
        "{:?}",
        manager.desk().troubles()
    );
    let place = manager.place.clone();
    manager.desk().come_back(&place).unwrap();
    manager.sync();
    manager.sync();
}

#[test]
fn a_manager_who_has_to_reach_the_folder_first_is_told_that() {
    let (mut manager, _other, root, _, _, _) = put_back_from_before_anew("share-anew-away");
    manager.write("新的", "還沒送出\n");
    manager.sync();
    manager.sync();
    assert!(manager.desk().is_out());
    assert!(row_of(&mut manager, Of::Next).unwrap().agree.is_some());
    std::fs::rename(root.join("share"), root.join("away")).unwrap();
    manager.sync();
    let row = row_of(&mut manager, Of::Next).unwrap();
    assert_eq!(row.agree, None);
    assert!(row.detail.contains("連上共用資料夾"), "{row:?}");
    assert!(!row.detail.contains("重新邀請"), "{row:?}");
}

#[test]
fn a_manager_put_back_from_before_makes_the_space_anew_again_if_it_is_gone() {
    // Whether or not the copy saw the other space before it went.
    for seen in [false, true] {
        let name = format!("share-anew-gone-{seen}");
        let (mut manager, mut other, root, old, id, later) = put_back_from_before_anew(&name);
        if seen {
            manager.sync();
        }
        for dir in space_dirs(&root.join("share")) {
            if dir != old {
                std::fs::remove_dir_all(dir).unwrap();
            }
        }
        take_over_again(&mut manager);
        assert!(!manager.desk().is_out() && manager.desk().lets_in());
        if seen {
            let sent = || {
                let mut files = Vec::new();
                files_in(&old, "new", &mut files);
                files.len()
            };
            let before = sent();
            manager.write("不送", "三\n");
            manager.sync();
            assert_eq!(sent(), before);
        }
        manager.desk().plan(false).unwrap();
        let place = manager.place.clone();
        manager.desk().rebuild(&place).unwrap();
        manager.sync();
        if seen {
            go_on(&mut other);
        } else {
            // It has the same count as the one that the other saw, and is not that one.
            other.sync();
            let troubles = other.desk().troubles();
            assert!(
                troubles.iter().any(|t| t.contains("不是同一個")),
                "{troubles:?}"
            );
            assert!(row_of(&mut other, Of::Next).is_none());
            // Being invited anew is the way there.
            let handed = manager.desk().invite("李美玲", false).unwrap();
            let place = other.place.clone();
            other.desk().ask_in(&place, &handed).unwrap();
            manager.sync();
            other.sync();
            manager.sync();
            let asked = manager.desk().invites().into_iter();
            let mut asked = asked.filter(|open| matches!(open.request, Asks::Someone(..)));
            let invite = asked.next_back().unwrap().invite;
            manager.desk().admit(invite).unwrap();
            manager.sync();
            other.sync();
        }
        manager.sync();
        other.sync();
        assert_eq!(manager.text(id).as_deref(), Some("一\n"));
        assert_eq!(other.text(id), manager.text(id));
        // It went to the space of before, which is still there, so both take it in from it.
        for computer in [&mut manager, &mut other] {
            assert_eq!(computer.text(later).as_deref(), Some("備份以後寫的\n"));
        }
        for computer in [&mut manager, &mut other] {
            assert_eq!(computer.desk().troubles(), [""; 0]);
        }
    }
}

#[test]
fn a_manager_put_back_from_before_goes_to_the_space_that_is_there() {
    let (mut manager, mut other, root, old, id, later) =
        put_back_from_before_anew("share-anew-there");
    let place = Place::new(&root.join("original"), 256 << 20);
    let mut original = Computer { place, desk: None };
    original.again();
    original.sync();
    let new = space_dirs(&root.join("share"))
        .into_iter()
        .find(|dir| *dir != old)
        .unwrap();
    let sent = || {
        let mut files = Vec::new();
        files_in(&new, "new", &mut files);
        files.len()
    };
    let unsent = manager.write("新的", "還沒送出\n");
    let bytes = Zeroizing::new("附件".as_bytes().to_vec());
    manager.desk().attach(&[("a.txt".into(), bytes)]).unwrap();
    manager.sync();
    manager.sync();
    assert!(manager.desk().is_out());
    // A new seat in the space of before would have no place in the other one.
    assert!(row_of(&mut manager, Of::Again).is_none());
    assert!(row_of(&mut manager, Of::Rebuild).is_none());
    let place = manager.place.clone();
    assert_eq!(manager.desk().come_back(&place), Err(ShareError::GoOn));
    let row = row_of(&mut manager, Of::Next).unwrap();
    assert!(row.detail.contains("重新加入"), "{row:?}");

    let before = sent();
    manager.desk().go_on(&place).unwrap();
    // Retired from the start on, also after the program ends before the first trip.
    manager.again();
    assert!(manager.desk().is_out());
    manager.sync();
    manager.again();
    manager.sync();
    assert!(manager.desk().is_out());
    assert_eq!(sent(), before);
    assert_eq!(manager.text(unsent).as_deref(), Some("還沒送出\n"));
    let row = row_of(&mut manager, Of::Again).unwrap();
    assert_eq!(row.agree, Some("重新加入"));

    manager.desk().come_back(&place).unwrap();
    manager.sync();
    manager.sync();
    assert!(!manager.desk().is_out());
    let theirs = original.write("原本的", "三\n");
    original.sync();
    manager.sync();
    original.sync();
    go_on(&mut other);
    other.sync();
    manager.sync();
    original.sync();
    other.sync();
    let here = |computer: &mut Computer| {
        let seated = computer.desk().seated();
        seated.iter().find(|seat| seat.here).unwrap().seat
    };
    assert_ne!(here(&mut manager), here(&mut original));
    for computer in [&mut manager, &mut original, &mut other] {
        assert_eq!(computer.text(id).as_deref(), Some("一\n"));
        assert_eq!(computer.text(unsent).as_deref(), Some("還沒送出\n"));
        assert_eq!(computer.text(theirs).as_deref(), Some("三\n"));
        assert_eq!(computer.text(later).as_deref(), Some("備份以後寫的\n"));
        computer.desk().open(unsent).unwrap();
        let file = computer.desk().vaults().note(unsent).unwrap().files[0].id;
        assert_eq!(*computer.desk().read_file(file).unwrap(), "附件".as_bytes());
    }
    for computer in [&mut manager, &mut other] {
        assert_eq!(computer.desk().troubles(), [""; 0]);
    }
}

#[test]
fn nobody_new_is_let_into_a_space_that_another_took_the_place_of() {
    let (mut manager, _other, root, ..) = put_back_from_before_anew("share-anew-admit");
    manager.sync();
    let handed = manager.desk().invite("陳大文", false).unwrap();
    let mut third = Computer::new(&root.join("third"));
    let place = third.place.clone();
    third.desk().ask_in(&place, &handed).unwrap();
    third.sync();
    manager.sync();
    let invite = manager.desk().invites()[0].invite;
    assert_eq!(manager.desk().admit(invite), Err(ShareError::Replaced));
}

#[test]
fn the_space_of_before_is_not_made_anew_while_the_other_one_is_there() {
    let (mut manager, _other, root, old, ..) = put_back_from_before_anew("share-anew-twice");
    let away = root.join("kept-away");
    let there = space_dirs(&root.join("share"))
        .into_iter()
        .find(|dir| *dir != old)
        .unwrap();
    std::fs::rename(&there, &away).unwrap();
    take_over_again(&mut manager);
    manager.desk().plan(false).unwrap();
    std::fs::rename(&away, &there).unwrap();
    manager.sync();
    let place = manager.place.clone();
    assert_eq!(manager.desk().rebuild(&place), Err(ShareError::GoOn));
    assert_eq!(manager.desk().plan(false), Err(ShareError::GoOn));
    assert!(row_of(&mut manager, Of::Rebuild).is_none());
    // Another space, which says that everyone has to be invited, can still be made.
    assert!(row_of(&mut manager, Of::Apart).is_some());
    assert_eq!(space_dirs(&root.join("share")).len(), 2);
    manager.desk().plan(true).unwrap();
}

fn password() -> Secret {
    Secret::Password(Zeroizing::new(PASSWORD.into()))
}

/// Backs up a computer into a folder.
fn back_up(computer: &mut Computer, folder: &Path) {
    std::fs::create_dir_all(folder).unwrap();
    let place = computer.place.clone();
    computer.desk().back_up_to(&place, folder).unwrap();
    let report = computer.desk().back_up(true).unwrap().run();
    computer.desk().backed_up(report);
    assert_eq!(computer.desk().tell_backup(), None);
}

/// Every file below a folder, with what is in it.
fn contents(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => found.extend(contents(&path)),
            false => found.push((path.clone(), std::fs::read(path).unwrap())),
        }
    }
    found.sort();
    found
}

#[test]
fn a_space_that_was_shared_after_the_backup_is_left_aside() {
    let root = folder("share-restored-unshared");
    let share = root.join("share");
    std::fs::create_dir_all(&share).unwrap();
    let mut manager = Computer::new(&root.join("manager"));
    let place = manager.place.clone();
    manager.desk().found(&place).unwrap();
    manager.desk().add_person("王主任").unwrap();

    // Backed up while the space could not be opened.
    let (spaces, away) = (root.join("manager/data/spaces"), root.join("manager/away"));
    manager.desk = None;
    std::fs::rename(&spaces, &away).unwrap();
    let opened = place.unlock(&password()).unwrap();
    let mut desk = Desk::new(opened, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    std::fs::create_dir_all(root.join("backups")).unwrap();
    desk.back_up_to(&place, &root.join("backups")).unwrap();
    let report = desk.back_up(true).unwrap().run();
    desk.backed_up(report);
    drop(desk);
    std::fs::rename(&away, &spaces).unwrap();

    manager.again();
    manager.desk().share(share.to_str().unwrap()).unwrap();
    let note = manager.write("週會", "共用之後寫的");
    manager.sync();
    manager.desk = None;

    let found = Found::look(&root.join("backups")).unwrap();
    let restored = place.restore(&found, &password()).unwrap();
    assert_eq!(restored.missing.len(), 1);
    assert!(restored.missing[0].is_some());
    let words = restored.words().1.unwrap();
    assert!(
        words.contains("備份裡沒有一個團隊空間，沒有還原它"),
        "{words}"
    );
    let shared = contents(&share);
    let opened = place.unlock(&password()).unwrap();
    assert!(opened.trouble.as_ref().unwrap().contains("重新加入"));
    let mut desk = Desk::new(opened, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    assert_eq!(desk.standing(), Standing::None);
    assert!(desk.trip().unwrap().is_none());
    desk.found(&place).unwrap();
    assert_eq!(desk.standing(), Standing::Alone);
    drop(desk);
    assert_eq!(contents(&share), shared);
    // What was written is still there, with the notes that were put aside.
    let aside = Place::of(&restored.old.unwrap(), 256 << 20);
    let opened = aside.unlock(&password()).unwrap();
    assert_eq!(opened.note(note).unwrap().text, "共用之後寫的");
}

#[test]
fn a_request_that_was_answered_after_the_backup_goes_on() {
    let (root, mut manager) = shared("share-restored-asking");
    let mut other = Computer::new(&root.join("other"));
    let place = other.place.clone();
    let handed = manager.desk().invite("李美玲", false).unwrap();
    other.desk().ask_in(&place, &handed).unwrap();
    back_up(&mut other, &root.join("backups"));
    manager.sync();
    other.sync();
    manager.sync();
    let invite = manager.desk().invites().pop().unwrap().invite;
    manager.desk().admit(invite).unwrap();
    manager.sync();
    other.sync();
    assert_eq!(other.desk().standing(), Standing::Shared);
    let sent = other.write("送出的", "一");
    other.sync();
    let unsent = other.write("還沒送出的", "二");
    other.desk = None;

    let found = Found::look(&root.join("backups")).unwrap();
    let restored = place.restore(&found, &password()).unwrap();
    assert_eq!(restored.missing, []);
    other.again();
    other.sync();
    assert_eq!(other.desk().standing(), Standing::Shared);
    assert!(other.desk().troubles().is_empty() && !other.desk().is_out());
    assert_eq!(other.text(sent).as_deref(), Some("一"));
    assert_eq!(other.text(unsent).as_deref(), Some("二"));
    manager.sync();
    assert!(manager.desk().troubles().is_empty());
    assert_eq!(manager.text(sent).as_deref(), Some("一"));
    assert_eq!(manager.text(unsent).as_deref(), Some("二"));
}

/// Puts away the notice about the vault of before, which stays over locking until then.
fn put_away(computer: &mut Computer) {
    computer.again();
    let troubles = computer.desk().troubles();
    assert!(
        troubles.iter().any(|t| t.contains("不在備份裡")),
        "{troubles:?}"
    );
    assert!(row_of(computer, Of::Aside).is_some());
    computer.desk().put_away().unwrap();
    assert!(row_of(computer, Of::Aside).is_none());
    computer.again();
}

#[test]
fn taking_over_a_short_list_says_that_others_may_stop() {
    let words = explain_share(&ShareError::Behind);
    assert!(words.contains("檢查共用資料夾"), "{words}");
    assert!(words.contains("停止同步"), "{words}");
}

#[test]
fn received_names_survive_an_error_sending_local_changes() {
    // With no other attachments the first attachment prefix stores what arrived,
    // and the second stores our outgoing changes.
    struct FailSending(u32);
    impl Rng for FailSending {
        fn fill(&mut self, out: &mut [u8]) -> fastnotes_vault::Result<()> {
            if out.len() == 19 {
                self.0 += 1;
                if self.0 == 2 {
                    return Err(ErrorKind::Random.into());
                }
            }
            SystemRng.fill(out)
        }
    }

    let (root, mut manager) = shared("share-send-failed");
    let mut other = join(&root, &mut manager, "同事", false);
    let id = manager.write("原名", "甲");
    let removed = manager.write("將刪除", "乙");
    manager.sync();
    other.sync();
    manager.sync();
    other.desk().open(id).unwrap();
    other.type_in("新名", "甲").unwrap();
    other.desk().delete(removed).unwrap();
    other.sync();
    let pending = manager.write("留在這裡", "丙");
    manager.desk = None;
    let opened = manager.place.unlock(&password()).unwrap();
    let mut desk = Desk::new(opened, SystemClock, FailSending(0), 0);
    desk.start_writing(false).unwrap();
    assert_eq!(desk.names()[&id], "原名");
    assert!(desk.names().contains_key(&removed));
    let brought = desk.trip().unwrap().unwrap().run(move_new);
    let error = desk.arrive(&manager.place, brought).err().unwrap();
    assert_eq!(error, SaveError::Store(ErrorKind::Random.into()));
    assert_eq!(desk.vaults().note(id).unwrap().title, "新名");
    assert!(desk.vaults().note(removed).is_none());
    assert!(desk.unsent());
    assert_eq!(desk.names()[&pending], "留在這裡");
    assert_eq!(desk.names()[&id], "新名");
    assert!(!desk.names().contains_key(&removed));
    assert_eq!(desk.names()[&desk.library().work().owner()], "我");
}

#[test]
fn what_was_brought_and_not_stored_is_missed_before_the_space_is_made_anew() {
    let (root, mut manager) = shared("share-unstored");
    let mut other = join(&root, &mut manager, "李美玲", false);
    other.write("週會", "一\n");
    other.sync();
    let trip = manager.desk().trip().unwrap().unwrap();
    let brought = trip.run(move_new);
    // What is brought is first kept as a file below `att`, so a file in the place of that
    // folder makes storing fail. Nothing in it is open, so it can be moved on any system.
    let spaces = root.join("manager").join("data").join("spaces");
    let space = std::fs::read_dir(&spaces).unwrap().next().unwrap().unwrap();
    let kept = space.path().join("att");
    std::fs::rename(&kept, root.join("aside")).unwrap();
    std::fs::write(&kept, "").unwrap();
    let place = manager.place.clone();
    assert!(manager.desk().arrive(&place, brought).is_err());
    assert!(!manager.desk().troubles().is_empty());
    assert_eq!(manager.desk().plan(false), Err(ShareError::NotYet));
}

#[test]
fn a_space_without_this_computer_ends_the_choice_of_who_stays() {
    let (mut manager, _other, root, old, ..) = put_back_from_before_anew("share-anew-plan");
    let away = root.join("kept-away");
    let there = space_dirs(&root.join("share"))
        .into_iter()
        .find(|dir| *dir != old)
        .unwrap();
    std::fs::rename(&there, &away).unwrap();
    take_over_again(&mut manager);
    manager.desk().plan(false).unwrap();
    std::fs::rename(&away, &there).unwrap();
    manager.sync();
    assert!(!manager.desk().is_planning());
    assert!(row_of(&mut manager, Of::Plan).is_none());
    let row = row_of(&mut manager, Of::Apart).unwrap();
    assert_eq!(row.agree, Some("準備另建"), "{row:?}");
    // What was chosen before cannot be done any more.
    let place = manager.place.clone();
    assert_eq!(manager.desk().rebuild(&place), Err(ShareError::GoOn));
    assert_eq!(space_dirs(&root.join("share")).len(), 2);
}
