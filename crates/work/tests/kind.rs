//! The line that says what a note is.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;
use fastnotes_work::input::{kind, kind_words, KindError};
use fastnotes_work::{Light, NoteKind};

const GOAL: Id = Id([7; 16]);

fn today() -> Date {
    Date::new(2026, 12, 24).unwrap()
}

fn find(title: &str) -> Option<Id> {
    (title == "降低人工作業").then_some(GOAL)
}

fn read(line: &str) -> Result<NoteKind, KindError> {
    kind(line, today(), &NoteKind::Plain, find)
}

fn meeting(date: (u16, u8, u8), time: Option<&str>, series: Option<&str>) -> NoteKind {
    NoteKind::Meeting {
        date: Date::new(date.0, date.1, date.2).unwrap(),
        time: time.map(str::to_string),
        series: series.map(str::to_string),
    }
}

fn goal(from: u16, to: Option<u16>, light: Option<Light>, reason: &str) -> NoteKind {
    NoteKind::Goal {
        from,
        to,
        light,
        reason: reason.into(),
        updated: light.map(|_| today()),
    }
}

fn focus(from: (u16, u8), to: Option<(u16, u8)>, goal: Option<Id>) -> NoteKind {
    let month = |(year, month)| Month::new(year, month).unwrap();
    NoteKind::Focus {
        from: month(from),
        to: to.map(month),
        goal,
    }
}

#[test]
fn lines_are_read_and_written_again() {
    let cases = [
        ("", NoteKind::Plain),
        ("一般", NoteKind::Plain),
        ("工作", NoteKind::Work),
        ("項目", NoteKind::Project { major: false }),
        ("重大專案", NoteKind::Project { major: true }),
        ("會議", meeting((2026, 12, 24), None, None)),
        (
            "會議 1/5 14:00 週會",
            meeting((2027, 1, 5), Some("14:00"), Some("週會")),
        ),
        // A meeting may be written down after it was held.
        (
            "會議 12/20 9：05 部門 月會",
            meeting((2026, 12, 20), Some("09:05"), Some("部門 月會")),
        ),
        ("会议 本週一", meeting((2026, 12, 21), None, None)),
        ("會議 2026/1/5", meeting((2026, 1, 5), None, None)),
        ("會議 週會", meeting((2026, 12, 24), None, Some("週會"))),
        (
            "會議 比例 1:2 案",
            meeting((2026, 12, 24), None, Some("比例 1:2 案")),
        ),
        ("目標", goal(2026, None, None, "")),
        ("目標 2027-2028", goal(2027, Some(2028), None, "")),
        (
            "目標 2027 黃燈 廠商 延後",
            goal(2027, None, Some(Light::Yellow), "廠商 延後"),
        ),
        ("重點", focus((2026, 12), None, None)),
        ("重點 1月 降低人工作業", focus((2027, 1), None, Some(GOAL))),
        (
            "重點 2026/11-2027/2",
            focus((2026, 11), Some((2027, 2)), None),
        ),
    ];
    for (line, expected) in cases {
        assert_eq!(read(line), Ok(expected.clone()), "{line}");
        let words = kind_words(&expected, today(), |_| Some("降低人工作業".into()));
        assert_eq!(read(&words), Ok(expected), "{line} as {words}");
    }
}

#[test]
fn lines_that_say_nothing_clear_are_refused() {
    let written = |text: &str| text.to_string();
    let time = |text| KindError::NoSuchTime {
        written: written(text),
    };
    let extra = |text| KindError::Extra {
        written: written(text),
    };
    let cases = [
        (
            "隨便 1/5",
            KindError::NoSuchKind {
                written: written("隨便"),
            },
        ),
        ("會議 2/30", time("2/30")),
        ("會議 25:00 週會", time("25:00")),
        ("會議 12/20 9:75", time("9:75")),
        ("專案 其他", extra("其他")),
        ("目標 2027 其他", extra("其他")),
        ("目標 2028-2027", KindError::Backwards),
        ("目標 2028-明年", time("2028-明年")),
        ("目標 紅燈", KindError::NoReason),
        (
            "重點 沒有這個",
            KindError::NoSuchGoal {
                written: written("沒有這個"),
            },
        ),
    ];
    for (line, error) in cases {
        assert_eq!(read(line), Err(error), "{line}");
    }
    let person = NoteKind::Person {
        name: "王小明".into(),
        left: false,
    };
    assert_eq!(kind("專案", today(), &person, find), Err(KindError::Person));
}

#[test]
fn what_the_line_leaves_out_is_kept() {
    let earlier = Date::new(2026, 11, 1);
    let set = |light, reason: &str| NoteKind::Goal {
        from: 2026,
        to: None,
        light,
        reason: reason.into(),
        updated: earlier,
    };
    let old = set(Some(Light::Red), "人手不足");
    let updated = |line: &str| match kind(line, today(), &old, find).unwrap() {
        NoteKind::Goal { updated, .. } => updated,
        _ => panic!(),
    };
    assert_eq!(updated("目標 2026-2027 紅燈 人手不足"), earlier);
    assert_eq!(updated("目標 2026 綠燈 補齊了"), Some(today()));
    assert_eq!(updated("目標 2026"), None);

    let old = focus((2026, 12), None, Some(GOAL));
    let kept = kind("重點 2026/12-2027/1", today(), &old, |_| None).unwrap();
    assert_eq!(kept, focus((2026, 12), Some((2027, 1)), Some(GOAL)));
}

#[test]
fn the_last_month_of_a_focus_follows_the_first() {
    let span = |from, to| Ok(focus(from, Some(to), None));
    assert_eq!(read("重點 6月-8月"), span((2027, 6), (2027, 8)));
    assert_eq!(read("重點 11月-1月"), span((2026, 11), (2027, 1)));
    assert_eq!(read("重點 2026/11-1月"), span((2026, 11), (2027, 1)));
    assert_eq!(read("重點 2025/11-1月"), span((2025, 11), (2026, 1)));
}

#[test]
fn a_day_year_or_month_left_out_is_kept() {
    let again = |line: &str, now: &NoteKind| kind(line, today(), now, find);
    let old = meeting((2026, 3, 5), Some("14:00"), Some("週會"));
    let found = again("會議 月會", &old);
    assert_eq!(found, Ok(meeting((2026, 3, 5), None, Some("月會"))));
    let old = goal(2025, Some(2027), None, "");
    assert_eq!(again("目標", &old), Ok(old.clone()));
    let old = focus((2026, 3), Some((2026, 5)), None);
    assert_eq!(again("重點", &old), Ok(old.clone()));
}
