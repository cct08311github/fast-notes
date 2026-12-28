//! Tags, links and taking one note into another.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{desk, team_desk, write, write_in, TeamDesk};
use fastnotes_app::relate::{MergeError, Related};
use fastnotes_app::vaults::Home;
use fastnotes_core::id::Id;
use fastnotes_note::Object;
use std::time::Instant;

fn titles(desk: &TeamDesk, words: &str) -> Vec<String> {
    let mut found = desk.suggest(words);
    found.retain(|row| matches!(row, Related::Other(_)));
    found.iter().map(|row| desk.tell(row).0).collect()
}

fn listed(desk: &mut TeamDesk, words: &str) -> usize {
    desk.look_for(words);
    desk.total()
}

#[test]
fn tags_are_made_given_found_and_taken_away() {
    let (mut desk, _) = desk();
    write(&mut desk, "別的", "內容 #採購\n");
    let id = write(&mut desk, "螢幕", "兩台\n");
    // Without such a tag the words themselves are looked for.
    assert_eq!(listed(&mut desk, "#採購"), 1);
    assert_eq!(desk.suggest("#採購"), [Related::NewTag("採購".into())]);
    desk.relate(&Related::NewTag("採購".into())).unwrap();
    let note = desk.vaults().note(id).unwrap();
    let tag = note.tags[0];
    assert_eq!(desk.related()[0], Related::Tag(tag));
    assert_eq!(desk.tell(&Related::Tag(tag)).0, "#採購");
    assert_eq!((listed(&mut desk, "＃採購 兩"), desk.at(0)), (1, Some(id)));
    assert!(desk.row(0).is_some());

    // Another note finds the same one, whatever the form of the character.
    write(&mut desk, "鍵盤", "");
    assert_eq!(
        desk.suggest("#採"),
        [Related::NewTag("採".into()), Related::OtherTag(tag)]
    );
    assert_eq!(desk.suggest("#采购"), [Related::OtherTag(tag)]);
    desk.relate(&Related::OtherTag(tag)).unwrap();
    assert_eq!(listed(&mut desk, "#採購"), 2);
    desk.relate(&Related::Tag(tag)).unwrap();
    assert_eq!(listed(&mut desk, "#採購"), 1);
    desk.undo().unwrap();
    assert_eq!(listed(&mut desk, "#採購"), 2);
    assert!(desk.suggest("#").is_empty() && desk.suggest("# #").is_empty());
}

#[test]
fn links_are_known_from_both_ends_and_do_not_leave_the_team() {
    let mut desk = team_desk();
    let mine = write_in(&mut desk, Home::Mine, "我的 甲案", "");
    let first = write_in(&mut desk, Home::Team, "團隊 甲案", "");
    let text = format!("見 [[n:{first}]]\n");
    let shown = write_in(&mut desk, Home::Mine, "清單", &format!("\u{fffc} {text}"));
    desk.look_for("");
    let at = (0..desk.total()).find(|at| desk.at(*at) == Some(shown));
    let line = desk.row(at.unwrap()).unwrap().detail;
    assert_eq!(line, "\u{fffc} 見 團隊 甲案");
    desk.look_for("見");
    assert_eq!(desk.row(0).unwrap().detail, line);
    desk.delete(shown).unwrap();
    let second = write_in(&mut desk, Home::Team, "週會", &text);
    assert_eq!(desk.related()[0], Related::To(first));
    assert_eq!(titles(&desk, "甲案"), ["團隊 甲案"]);
    desk.open(first);
    assert_eq!(desk.related()[0], Related::From(second));
    desk.open(mine);
    assert_eq!(titles(&desk, "甲案"), ["團隊 甲案"]);
    assert_eq!(titles(&desk, "").len(), 2);

    desk.relate(&Related::Sensitive(false)).unwrap();
    assert!(desk.vaults().note(mine).unwrap().sensitive);
    assert_eq!(desk.merge(first), Err(MergeError::Apart));
    let text = "- [ ] 事 ^t1\n  - [!log] 做了 on:2026-01-01 ^l1\n";
    let logs = write_in(&mut desk, Home::Team, "有進度", text);
    desk.open(first);
    assert_eq!(desk.merge(logs), Err(MergeError::Logs));
    desk.merge(second).unwrap();
}

#[test]
fn a_note_is_taken_into_another_with_all_that_leads_to_it() {
    let (mut desk, _) = desk();
    let other = write(&mut desk, "甲案 #1", "- [ ] 寄報告 due:2026-01-05 ^t1\n");
    desk.relate(&Related::NewTag("急".into())).unwrap();
    let link = write(&mut desk, "清單", &format!("[[n:{other}]]\n"));
    let id = write(&mut desk, "乙案", "內容");
    assert_eq!(desk.merge(id), Err(MergeError::Kind));
    desk.merge(other).unwrap();
    let note = desk.vaults().note(id).unwrap();
    assert_eq!(
        note.text,
        "內容\n\n## 甲案 #1\n- [ ] 寄報告 due:2026-01-05 ^t1\n"
    );
    assert_eq!(
        (note.tags.len(), &note.aliases[..]),
        (1, &["甲案 #1".to_string()][..])
    );
    assert!(matches!(desk.vaults().object(other), Some(Object::Merged { into }) if *into == id));
    assert_eq!(listed(&mut desk, ""), 2);
    assert_eq!(desk.names()[&other], "乙案");
    assert_eq!(desk.vaults().follow(other), id);
    assert!(desk.related().contains(&Related::From(link)));
    desk.open(link);
    assert_eq!(desk.related()[0], Related::To(id));

    // All of it at once is taken back.
    assert_eq!(desk.undo(), Ok(Some(id)));
    assert_eq!(desk.vaults().note(id).unwrap().text, "內容");
    assert_eq!(desk.vaults().note(other).unwrap().title, "甲案 #1");
    assert_eq!(desk.names()[&other], "甲案 #1");
}

#[test]
fn what_would_change_its_meaning_is_not_taken_in() {
    let (mut desk, _) = desk();
    let plain = write(&mut desk, "一", "# 標題\n- [ ] 事 ^t1\n");
    write(&mut desk, "二", "```\n沒有結束");
    assert_eq!(desk.merge(plain), Err(MergeError::Open));
    write(&mut desk, "三", "- [ ] 別的事 ^t1\n");
    assert_eq!(desk.merge(plain), Err(MergeError::SameLines));
    let project = write(&mut desk, "案", "");
    desk.set_kind("專案").unwrap();
    let id = write(&mut desk, "四", "- 一\n  - 二");
    assert_eq!(desk.merge(project), Err(MergeError::Kind));
    assert!(desk.merge(Id([3; 16])).is_err());
    let nested = write(&mut desk, "五", "  - [ ] 縮排的事\n");
    desk.open(id);
    desk.merge(nested).unwrap();
}

#[test]
fn what_was_taken_in_goes_by_the_new_name() {
    let (mut desk, _) = desk();
    let other = write(&mut desk, "甲", "內容");
    let id = write(&mut desk, "乙", "");
    desk.merge(other).unwrap();
    let now = Instant::now();
    desk.touched(now);
    desk.save("丙", "", now).unwrap();
    assert_eq!(desk.names()[&id], "丙");
    assert_eq!(desk.names()[&other], "丙");
}

#[test]
fn many_notes_of_ones_own_do_not_push_out_those_of_the_team() {
    let mut desk = team_desk();
    let team = write_in(&mut desk, Home::Team, "團隊週會", "甲案\n");
    for at in 0..210 {
        write_in(&mut desk, Home::Mine, &format!("甲案 {at}"), "");
    }
    write_in(&mut desk, Home::Team, "清單", "");
    assert_eq!(titles(&desk, "甲案"), [desk.names()[&team].clone()]);
}

#[test]
fn a_note_of_the_team_is_not_offered_to_be_marked_sensitive() {
    let mut desk = team_desk();
    write_in(&mut desk, Home::Team, "週會", "");
    let offered = desk.related();
    assert!(!offered.contains(&Related::Sensitive(false)), "{offered:?}");
    // One that carries the mark can lose it, and is told what it does there.
    desk.relate(&Related::Sensitive(false)).unwrap();
    assert!(desk.related().contains(&Related::Sensitive(true)));
    let (_, does) = desk.tell(&Related::Sensitive(true));
    assert!(does.contains("照常列入"), "{does}");
    write_in(&mut desk, Home::Mine, "我的", "");
    assert!(desk.related().contains(&Related::Sensitive(false)));
}
