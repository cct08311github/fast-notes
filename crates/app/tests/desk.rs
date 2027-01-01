//! Listing, opening and saving notes, and making and unlocking a vault.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{desk, write, HOUR, NOW};
use fastnotes_app::desk::{Desk, Row};
use fastnotes_app::place::{Place, Secret};
use fastnotes_app::vaults::Home;
use fastnotes_note::library::SaveError;
use fastnotes_vault::env::SystemRng;
use fastnotes_vault::ErrorKind;
use zeroize::Zeroizing;

#[test]
fn a_note_is_saved_a_moment_after_typing_stops() {
    let (mut desk, _) = desk();
    let id = desk.begin(Home::Mine).unwrap();
    assert_eq!(desk.due(), None);
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    desk.touched(at(0));
    desk.touched(at(500));
    assert_eq!(desk.due(), Some(at(1_500)));
    // Someone who never stops is saved all the same.
    for tenth in 6..200 {
        desk.touched(at(tenth * 100));
    }
    assert_eq!(desk.due(), Some(at(10_000)));
    desk.save("標題", "內容", at(10_000)).unwrap();
    assert!(!desk.unsaved() && desk.due().is_none());
    assert_eq!(desk.library().note(id).unwrap().text, "內容");
    assert_eq!(desk.position(id), Some(0));
    assert_eq!(desk.names()[&id], "標題");
}

#[test]
fn an_untouched_or_empty_note_is_not_stored() {
    let (mut desk, _) = desk();
    desk.begin(Home::Mine).unwrap();
    desk.save("", "", Instant::now()).unwrap();
    desk.touched(Instant::now());
    desk.save(" ", "\n", Instant::now()).unwrap();
    assert!(!desk.unsaved());
    assert_eq!(desk.listed(), 0);
}

#[test]
fn what_cannot_be_saved_stays_unsaved_and_is_tried_again() {
    let (mut desk, _) = desk();
    let id = desk.begin(Home::Mine).unwrap();
    let now = Instant::now();
    desk.touched(now);
    let long = "長".repeat(2_000);
    assert_eq!(desk.save(&long, "", now), Err(SaveError::TooLong));
    assert!(desk.unsaved());
    assert_eq!(desk.due(), Some(now + Duration::from_secs(5)));
    desk.touched(now);
    desk.save("短", "", now).unwrap();
    assert!(!desk.unsaved());
    assert_eq!(desk.library().note(id).unwrap().title, "短");
}

#[test]
fn what_is_not_saved_is_not_left() {
    let (mut desk, _) = desk();
    let other = write(&mut desk, "另一則", "");
    let id = desk.begin(Home::Mine).unwrap();
    let now = Instant::now();
    desk.touched(now);
    assert!(desk.open(other).is_none() && desk.begin(Home::Mine).is_err());
    assert_eq!(desk.open_note(), Some(id));
    // Half a word is not stored yet.
    desk.put_off(now + Duration::from_secs(9));
    assert_eq!(desk.due(), Some(now + Duration::from_secs(10)));
    desk.abandon();
    assert!(desk.open(other).is_some());
}

#[test]
fn the_list_shows_title_words_and_time() {
    let (mut desk, hands) = desk();
    hands.0.set(NOW - 400 * 24 * HOUR);
    write(
        &mut desk,
        "",
        "\n# 會議 **紀錄**\n- [ ] 寄報告 due:2026-01-05\n",
    );
    hands.0.set(NOW + HOUR);
    let new = write(&mut desk, "採購案", "第一段\n廠商已經回覆報價單的內容\n");
    hands.0.set(NOW + 2 * HOUR);
    let row = |title: &str, detail: &str, when: &str| Row {
        title: title.into(),
        marked: Vec::new(),
        detail: detail.into(),
        when: when.into(),
    };
    assert_eq!(desk.at(0), Some(new));
    // Nine in the morning in Taipei.
    assert_eq!(desk.row(0), Some(row("採購案", "第一段", "09:00")));
    assert_eq!(desk.row(1), Some(row("會議 紀錄", "寄報告", "2024/11/27")));
    assert_eq!(desk.row(2), None);

    desk.look_for("报价");
    assert_eq!((desk.listed(), desk.total()), (1, 1));
    assert_eq!(desk.row(0).unwrap().detail, "廠商已經回覆報價單的內容");
    desk.look_for("采购");
    let marked = desk.row(0).unwrap().marked;
    assert_eq!((marked.len(), marked[0].clone()), (1, 0..6));
    desk.look_for("沒有這個");
    assert_eq!(desk.listed(), 0);
}

#[test]
fn a_deleted_note_comes_back() {
    let (mut desk, _) = desk();
    let id = write(&mut desk, "甲", "內容");
    desk.delete(id).unwrap();
    assert_eq!((desk.open_note(), desk.listed()), (None, 0));
    assert!(!desk.names().contains_key(&id));
    assert_eq!(desk.undo().unwrap(), Some(id));
    assert_eq!(desk.library().note(id).unwrap().text, "內容");
    assert_eq!(desk.undo().unwrap(), None);
}

fn folder(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&path);
    path
}

#[test]
fn a_vault_on_disk_is_made_locked_and_unlocked() {
    let root = folder("place");
    // Little memory, so that the test is quick.
    let place = Place::new(&root, 256 << 20);
    assert!(place.is_empty().unwrap());
    let short = place.create("短密碼").err().unwrap();
    assert_eq!(short.kind, ErrorKind::PasswordTooShort);
    assert!(place.is_empty().unwrap());

    let password = "夠長的主密碼 一二三四五六";
    let (made, recovery) = place.create(password).unwrap();
    let mut desk = Desk::new(made, fastnotes_vault::env::SystemClock, SystemRng, 0);
    assert_eq!(desk.warning(), None);
    desk.start_writing(false).unwrap();
    let id = desk.begin(Home::Mine).unwrap();
    desk.touched(Instant::now());
    desk.save("甲", "內容", Instant::now()).unwrap();
    desk.mark(Instant::now()).unwrap();
    assert!(!place.is_empty().unwrap());
    assert_eq!(
        place.create(password).err().unwrap().kind,
        ErrorKind::Locked
    );
    let typed = |text: &str| Secret::Password(Zeroizing::new(text.into()));
    let second = place.unlock(&typed(password)).err().unwrap();
    assert_eq!(second.kind, ErrorKind::Locked);
    drop(desk);

    assert_eq!(
        place.create(password).err().unwrap().kind,
        ErrorKind::Exists
    );
    let wrong = place.unlock(&typed("不對的主密碼 一二三四五六"));
    assert_eq!(wrong.err().unwrap().kind, ErrorKind::WrongSecretOrDamaged);
    let recovery = Secret::Recovery(recovery);
    for secret in [&typed(password), &recovery] {
        let opened = place.unlock(secret).unwrap();
        assert_eq!(opened.note(id).unwrap().text, "內容");
        place.check(opened.mine.header(), secret).unwrap();
    }

    // Another password, first with the old one and then with the recovery key.
    let first = "另一個夠長的主密碼 甲乙丙";
    let mut vault = place.open(&typed(password)).unwrap();
    let short = place.change_password(&mut vault, "短密碼").unwrap_err();
    assert_eq!(short.kind, ErrorKind::PasswordTooShort);
    place.change_password(&mut vault, first).unwrap();
    assert_eq!(place.read(vault).unwrap().note(id).unwrap().text, "內容");
    let old = place.open(&typed(password)).err().unwrap();
    assert_eq!(old.kind, ErrorKind::WrongSecretOrDamaged);
    let mut vault = place.open(&recovery).unwrap();
    place.change_password(&mut vault, password).unwrap();
    drop(vault);
    assert!(place.open(&typed(first)).is_err());

    // What is told when the record outside is gone and a copy of the header is damaged.
    std::fs::remove_dir_all(root.join("data/anchors")).unwrap();
    std::fs::write(root.join("data/vault/vault.hdr2"), "x").unwrap();
    let opened = place.unlock(&typed(password)).unwrap();
    let desk = Desk::new(opened, fastnotes_vault::env::SystemClock, SystemRng, 0);
    let warning = desk.warning().unwrap();
    assert!(warning.contains("沒有筆記庫上次的紀錄") && warning.contains("備用的那一份"));
}

#[test]
fn a_team_space_is_made_and_opens_with_the_personal_notes() {
    let root = folder("space");
    let place = Place::new(&root, 256 << 20);
    let password = "夠長的主密碼 一二三四五六";
    let (mut made, _) = place.create(password).unwrap();
    // The key has nowhere to go before that.
    assert!(place.found_space(&mut made.mine).is_err());
    made.mine
        .start_writing(true, &fastnotes_vault::env::SystemClock)
        .unwrap();
    assert!(!root.join("data/spaces").exists());

    let team = place.found_space(&mut made.mine).unwrap();
    let mut desk = Desk::new(made, fastnotes_vault::env::SystemClock, SystemRng, 0);
    desk.join(team);
    desk.start_writing(true).unwrap();
    desk.add_person("王主任").unwrap();
    desk.mark(Instant::now()).unwrap();
    drop(desk);

    let secret = Secret::Password(Zeroizing::new(password.into()));
    let opened = place.unlock(&secret).unwrap();
    assert_eq!(opened.trouble, None);
    let members = opened.members();
    assert!(members.len() == 1 && members[0].manager);
    assert_eq!(members[0].id, opened.me(Home::Team));
    drop(opened);

    // The files of the space are gone: nothing is made in their place.
    let space = std::fs::read_dir(root.join("data/spaces")).unwrap();
    let space = space.flatten().next().unwrap().path();
    std::fs::rename(&space, root.join("data/spaces/other")).unwrap();
    let opened = place.unlock(&secret).unwrap();
    assert!(opened.team.is_none());
    assert!(opened.trouble.as_ref().unwrap().contains("無法開啟"));
    // Nor is another made for a user who has one.
    assert!(opened.shut());
    let mut desk = Desk::new(opened, fastnotes_vault::env::SystemClock, SystemRng, 0);
    desk.start_writing(true).unwrap();
    assert!(desk.found(&place).is_err() && desk.vaults().shut());
    assert!(!space.join("vault.hdr").exists());
}

#[test]
fn older_headers_in_the_vault_folder_are_told_of_before_and_after_they_are_replaced() {
    let root = folder("headers-put-back");
    let place = Place::new(&root, 256 << 20);
    let (first, password) = ("夠長的主密碼 一二三四五六", "另一個夠長的主密碼 七八九十");
    place.create(first).unwrap();
    let typed = |text: &str| Secret::Password(Zeroizing::new(text.into()));
    let copies = ["data/vault/vault.hdr", "data/vault/vault.hdr2"].map(|name| root.join(name));
    let old = std::fs::read(&copies[0]).unwrap();
    let mut vault = place.open(&typed(first)).unwrap();
    place.change_password(&mut vault, password).unwrap();
    drop(vault);
    for copy in &copies {
        std::fs::write(copy, &old).unwrap();
    }
    let opened = place.unlock(&typed(password)).unwrap();
    let mut desk = Desk::new(opened, fastnotes_vault::env::SystemClock, SystemRng, 0);
    let warning = desk.warning().unwrap();
    assert!(warning.contains("還沒換成較新的"), "{warning}");
    let wrong = |words: &str| words.contains("沒有完成") || words.contains("損壞");
    assert!(!wrong(&warning), "{warning}");
    desk.start_writing(true).unwrap();
    let warning = desk.warning().unwrap();
    assert!(
        warning.contains("已換成較新的，原來的舊密碼不能再用"),
        "{warning}"
    );
    assert!(!wrong(&warning), "{warning}");
}

#[test]
fn a_note_that_was_taken_into_another_is_not_written_over() {
    let (mut desk, _) = desk();
    let other = write(&mut desk, "甲", "內容");
    let id = write(&mut desk, "乙", "");
    let kept = |desk: &Desk<_, _, _>| desk.vaults().object(other).cloned();
    desk.merge(other).unwrap();
    let merged = kept(&desk);
    assert!(desk.open(other).is_none());
    assert_eq!(desk.open_note(), Some(id));
    assert_eq!(kept(&desk), merged);
}

#[test]
fn a_link_is_renamed_before_the_real_data_folder_is_put_in_its_place() {
    let words = fastnotes_app::desk::explain_store(ErrorKind::LinkedData);
    let (first, then) = words.split_once("連結本身改名").unwrap();
    assert!(first.contains("data") && first.contains("保留"));
    assert!(then.contains("實體資料夾") && then.contains("另開"));
    assert!(!words.contains("還原") && !words.contains("救援"));
}

#[test]
fn a_newer_header_calls_for_an_update_instead_of_rescue() {
    use fastnotes_vault::segment::file_name;
    use std::fs;

    let root = folder("warning-rescue");
    let place = Place::new(&root, 256 << 20);
    let (_, key) = place.create("long enough password").unwrap();
    let secret = Secret::Recovery(key);
    let warning = || {
        let notes = place.unlock(&secret).unwrap();
        let desk = Desk::new(notes, fastnotes_vault::env::SystemClock, SystemRng, 0);
        desk.warning().unwrap()
    };
    let dir = root.join("data/vault/live");
    let part = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
    fs::copy(part, dir.join(file_name(&[0xee; 16]))).unwrap();
    let words = warning();
    assert!(words.contains("主密碼") && words.contains("救援到新庫"));

    let header = root.join("data/vault/vault.hdr");
    let mut bytes = fs::read(&header).unwrap();
    bytes[4..6].copy_from_slice(&[255, 127]);
    fs::write(header, bytes).unwrap();
    let words = warning();
    assert!(words.contains("更新程式") && !words.contains("救援到新庫"));
    assert!(words.contains("標頭也可能損壞"), "{words}");

    // A readable copy permits viewing, but no password change can start.
    let mut vault = place.open(&secret).unwrap();
    let error = place
        .change_password(&mut vault, "another long password")
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NewerVersion);
    drop(vault);
    let old = Secret::Password(Zeroizing::new("long enough password".into()));
    assert!(place.unlock(&old).is_ok());
}

#[test]
fn refusing_a_change_leaves_all_header_copies_as_found() {
    use std::fs;

    let root = folder("change-unwritten");
    let place = Place::new(&root, 256 << 20);
    let (made, _) = place.create("long enough password").unwrap();
    let (layout, _) = made.mine.source();
    drop(made);
    let copies = [
        layout.header.first,
        layout.header.second,
        layout.header.outside,
    ];
    let read = || copies.each_ref().map(|p| fs::read(p).unwrap());
    let original = read();
    let old = Secret::Password(Zeroizing::new("long enough password".into()));
    let new = Secret::Password(Zeroizing::new("another long password".into()));
    let check = |password: &str, kind| {
        let before = read();
        let mut vault = place.open(&old).unwrap();
        let error = place.change_password(&mut vault, password).unwrap_err();
        assert_eq!(error.kind, kind);
        drop(vault);
        assert!(read() == before);
        assert!(place.open(&new).is_err());
        assert!(place.open(&old).is_ok());
    };
    check("short", ErrorKind::PasswordTooShort);
    for (path, bytes) in copies.iter().zip(&original) {
        let mut future = bytes.clone();
        future[4..6].copy_from_slice(&[255, 127]);
        fs::write(path, future).unwrap();
        check("another long password", ErrorKind::NewerVersion);
        fs::write(path, bytes).unwrap();
    }
}

#[test]
fn generic_store_errors_do_not_suggest_unavailable_rescue_buttons() {
    for kind in [ErrorKind::Unusable, ErrorKind::Damaged] {
        let words = fastnotes_app::desk::explain_store(kind);
        assert!(
            words.contains("保留") && !words.contains("救援到新庫"),
            "{words}"
        );
    }
}
