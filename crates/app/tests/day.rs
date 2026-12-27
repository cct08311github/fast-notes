//! The page of the day: adding tasks and what is done to them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{desk, write, HOUR, NOW};
use fastnotes_app::day::{explain_day, DayError, Deed, Item};
use fastnotes_app::relate::Related;
use fastnotes_app::vaults::Home;
use fastnotes_work::action::ActionError;
use fastnotes_work::NoteKind;

fn row<'a>(items: &'a [Item], title: &str) -> &'a Item {
    items.iter().find(|item| item.title == title).unwrap()
}

#[test]
fn a_typed_line_becomes_a_task_in_the_note_of_the_month() {
    let (mut desk, hands) = desk();
    assert_eq!(
        desk.preview(Home::Mine, "寄報告 1/2").unwrap(),
        "Enter 新增，期限 1/2 週五"
    );
    let first = desk.add_task(Home::Mine, "寄報告 1/2").unwrap();
    let second = desk.add_task(Home::Mine, "看 *提案*").unwrap();
    assert_eq!((first.note, second.line), (second.note, 1));
    let note = desk.library().note(first.note).unwrap();
    assert_eq!(
        (note.title.as_str(), &note.kind),
        ("2026 年 1 月的工作", &NoteKind::Work)
    );
    // Nobody is named in one's own notes.
    assert!(
        note.text.starts_with("- [ ] 寄報告 due:2026-01-02 ^"),
        "{}",
        note.text
    );
    let page = desk.page();
    let seen: Vec<_> = page
        .items
        .iter()
        .map(|i| (i.title.as_str(), i.when.as_str(), i.detail.as_str()))
        .collect();
    assert_eq!(
        seen,
        [
            ("寄報告", "明天", "還沒有進度"),
            ("看 *提案*", "", "還沒有進度")
        ]
    );

    // Far away, so it is only counted.
    desk.add_task(Home::Mine, "年會 3/1").unwrap();
    assert_eq!((desk.page().items.len(), desk.page().later), (2, 1));

    hands.0.set(NOW + 31 * 24 * HOUR);
    assert_eq!(desk.page().late, 1);
    assert_eq!(row(&desk.page().items, "寄報告").when, "逾期 30 天");
    let next = desk.add_task(Home::Mine, "二月的事").unwrap();
    assert_ne!(next.note, first.note);
}

#[test]
fn a_task_is_not_lost_in_a_note_with_an_open_block_of_code() {
    let (mut desk, _) = desk();
    let first = desk.add_task(Home::Mine, "甲").unwrap();
    desk.open(first.note).unwrap();
    let now = std::time::Instant::now();
    desk.touched(now);
    let note = desk.library().note(first.note).unwrap().clone();
    desk.save(&note.title, &format!("{}```\n", note.text), now)
        .unwrap();
    let second = desk.add_task(Home::Mine, "乙").unwrap();
    assert_ne!(first.note, second.note);
    assert_eq!(desk.page().items.len(), 2);
}

#[test]
fn what_is_done_to_a_task_is_logged_and_can_be_taken_back() {
    let (mut desk, hands) = desk();
    let at = desk.add_task(Home::Mine, "寄報告 1/1").unwrap();
    let key = desk.page().items[0].key;
    desk.act(at, Deed::Report("寫到 40%")).unwrap();
    desk.act(at, Deed::Wait("內控單位 規格")).unwrap();
    hands.0.set(NOW + 48 * HOUR);
    desk.act(at, Deed::Postpone("1/5")).unwrap();
    let item = desk.page().items[0].clone();
    assert_eq!(item.key, key);
    assert_eq!(item.detail, "等 內控單位 回覆，2 天・40%・原定 1/1 週四");
    assert_eq!((item.when.as_str(), item.late), ("1/5 週一", false));
    desk.act(at, Deed::Resume).unwrap();
    assert_eq!(desk.page().items[0].detail, "40%・原定 1/1 週四");

    let before = desk.library().note(at.note).unwrap().text.clone();
    desk.act(at, Deed::Finish).unwrap();
    assert!(desk.page().items.is_empty());
    assert_eq!(desk.undo().unwrap(), Some(at.note));
    assert_eq!(desk.library().note(at.note).unwrap().text, before);
    assert_eq!(desk.undo().unwrap(), None);
}

#[test]
fn a_change_after_an_action_ends_the_chance_to_take_it_back() {
    let (mut desk, _) = desk();
    let at = desk.add_task(Home::Mine, "寄報告").unwrap();
    desk.act(at, Deed::Finish).unwrap();
    desk.open(at.note).unwrap();
    let now = std::time::Instant::now();
    desk.touched(now);
    desk.save("改過", "- 別的\n", now).unwrap();
    assert_eq!(desk.undo().unwrap(), None);
    assert_eq!(desk.library().note(at.note).unwrap().title, "改過");
}

#[test]
fn a_task_written_by_hand_is_named_when_it_is_acted_on() {
    let (mut desk, _) = desk();
    let id = write(
        &mut desk,
        "專案甲",
        "開頭\n- [ ] 訂會議室  \n- [ ] 訂會議室",
    );
    let page = desk.page();
    assert_eq!(page.items.len(), 2);
    assert_ne!(page.items[0].key, page.items[1].key);
    assert_eq!(page.items[0].detail, "專案甲");
    for _ in 0..2 {
        let at = desk.page().items.last().unwrap().at;
        desk.act(at, Deed::Finish).unwrap();
    }
    assert!(desk.page().items.is_empty());
    let text = &desk.library().note(id).unwrap().text;
    assert_eq!(text.matches("done:2026-01-01").count(), 2, "{text}");
}

#[test]
fn what_cannot_be_done_is_explained_and_changes_nothing() {
    let (mut desk, _) = desk();
    let at = desk.add_task(Home::Mine, "寄報告 1/5").unwrap();
    let before = desk.library().note(at.note).unwrap().clone();
    for (deed, words) in [
        (
            Deed::Postpone("改天"),
            "看不懂日期「改天」，請寫成 1/5、週五或待定",
        ),
        (Deed::Postpone(" "), "請寫日期，例如 1/5、週五或待定"),
        (Deed::Postpone("1/5"), "期限和原來一樣"),
        (Deed::Report(" "), "請寫一點內容"),
        (Deed::Wait(""), "請寫在等誰，最多 64 個字"),
    ] {
        assert_eq!(explain_day(&desk.act(at, deed).unwrap_err()), words);
    }
    assert_eq!(desk.library().note(at.note).unwrap(), &before);
    let typed = desk.preview(Home::Mine, "甲 @小明").unwrap_err();
    assert!(explain_day(&typed).contains("小明"));
    desk.act(at, Deed::Finish).unwrap();
    let again = desk.act(at, Deed::Finish).unwrap_err();
    assert_eq!(again, DayError::Action(ActionError::AlreadyDone));
}

#[test]
fn a_line_put_in_above_does_not_pass_the_key_to_another_task() {
    let (mut desk, _) = desk();
    let id = write(&mut desk, "專案甲", "開頭\n- [ ] 甲\n- [ ] 乙\n");
    let key = |items: &[Item], title| row(items, title).key;
    let chosen = key(&desk.page().items, "乙");
    desk.open(id).unwrap();
    let now = std::time::Instant::now();
    desk.touched(now);
    let at = desk.page().items[0].at;
    assert!(
        desk.act(at, Deed::Finish).is_err(),
        "not over unsaved changes"
    );
    assert!(desk.add_task(Home::Mine, "丙").is_err());
    let text = "開頭\n新的一行\n- [ ] 甲\n- [ ] 乙\n";
    desk.save("專案甲", text, now).unwrap();
    assert!(desk.page().items.iter().all(|item| item.key != chosen));
}

#[test]
fn the_tasks_of_a_sensitive_note_stay_in_it() {
    let (mut desk, _) = desk();
    let at = desk.add_task(Home::Mine, "約談 1/2").unwrap();
    desk.open(at.note).unwrap();
    desk.relate(&Related::Sensitive(false)).unwrap();
    assert!(desk.page().items.is_empty());
    assert_eq!(desk.page().later, 0);
    let table = desk.task_table(Home::Mine).unwrap();
    assert!(table.rows.is_empty());

    // What is typed on the page goes where it is seen.
    let other = desk.add_task(Home::Mine, "寄報告 1/2").unwrap();
    assert_ne!(other.note, at.note);
    assert_eq!(desk.page().items.len(), 1);

    // What is in the note can still be done there.
    desk.act(at, Deed::Report("40%")).unwrap();
    desk.open(at.note).unwrap();
    desk.relate(&Related::Sensitive(true)).unwrap();
    assert_eq!(desk.page().items.len(), 2);
}
