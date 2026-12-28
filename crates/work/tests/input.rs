//! The one line input of `docs/work.md` section 5.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::*;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Document, Due, Percent};
use fastnotes_work::input::{
    parse, progress, write, InputError, Member, NewTask, Parsed, Place, Prefix,
};
use fastnotes_work::{NoteKind, NoteWork};

const MING: Id = Id([11; 16]);
const MEI: Id = Id([12; 16]);
const HAO: Id = Id([13; 16]);
const ME: Id = Id([14; 16]);

fn member(id: Id, name: &str, manager: bool) -> Member {
    let name = name.to_string();
    Member { id, name, manager }
}

fn members() -> Vec<Member> {
    vec![
        member(MING, "王小明", false),
        member(MEI, "李美玲", false),
        member(HAO, "陳志豪", true),
    ]
}

fn on(today: &str, text: &str) -> Result<Parsed, InputError> {
    parse(text, Place::Top, day(today), ME, &members())
}

fn top(text: &str) -> Result<Parsed, InputError> {
    on("2026-12-24", text)
}

fn meeting(text: &str) -> Result<Parsed, InputError> {
    parse(text, Place::Meeting, today(), ME, &members())
}

fn task(title: &str, assignee: Id, due: Option<&str>) -> Result<Parsed, InputError> {
    Ok(Parsed::Task(NewTask {
        title: title.to_string(),
        assignee,
        due: due.map(|due| Due::parse(due).unwrap()),
    }))
}

fn due_of(today: &str, word: &str) -> Result<String, InputError> {
    match on(today, &format!("x {word}"))? {
        Parsed::Task(task) => Ok(task.due.map_or(task.title, |due| due.to_string())),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_table_of_test_sentences() {
    let cases = [
        (
            "整理名單 @李美玲 12/31",
            task("整理名單", MEI, Some("2026-12-31")),
        ),
        (
            "整理名單 12/31 @小明",
            task("整理名單", MING, Some("2026-12-31")),
        ),
        ("看報告 週五", task("看報告", ME, Some("2026-12-25"))),
        ("看報告 下週五", task("看報告", ME, Some("2027-01-01"))),
        ("排程 1/5", task("排程", ME, Some("2027-01-05"))),
        (
            "舊事 11/30",
            Err(InputError::YearNeeded {
                written: "11/30".into(),
            }),
        ),
        (
            "開會 2/30",
            Err(InputError::NoSuchDate {
                written: "2/30".into(),
            }),
        ),
        ("回覆第 3/4 點 @小明", task("回覆第 3/4 點", MING, None)),
        ("全天候 24/7 監控", task("全天候 24/7 監控", ME, None)),
        (
            "甲 @張三",
            Err(InputError::Unknown {
                name: "張三".into(),
                suggestion: None,
            }),
        ),
        ("甲 @小明 @美玲", Err(InputError::SeveralPeople)),
    ];
    for (input, expected) in cases {
        assert_eq!(top(input), expected, "{input}");
    }
}

#[test]
fn decisions_and_risks_are_refused_at_the_top() {
    for (text, kind) in [
        ("決議 通過", Prefix::Decision),
        ("决议：通過", Prefix::Decision),
        ("風險 延誤 @小明", Prefix::Risk),
        ("风险:延誤", Prefix::Risk),
    ] {
        assert_eq!(top(text), Err(InputError::NotAtTop { kind }), "{text}");
    }
}

#[test]
fn a_meeting_line_is_a_task_a_decision_a_risk_or_a_note() {
    let decision = |text: &str| Ok(Parsed::Decision(text.to_string()));
    let risk = |text: &str| Ok(Parsed::Risk(text.to_string()));
    let note = |text: &str| Ok(Parsed::Note(text.to_string()));
    assert_eq!(meeting("決議 通過 週五"), decision("通過 週五"));
    assert_eq!(meeting("决议：通過 @小明"), decision("通過 @小明"));
    assert_eq!(meeting("風險 延誤"), risk("延誤"));
    assert_eq!(meeting("风险: 延誤"), risk("延誤"));
    assert_eq!(
        meeting("待辦 寄出 週五"),
        task("寄出", ME, Some("2026-12-25"))
    );
    assert_eq!(meeting("待办:寄出"), task("寄出", ME, None));
    assert_eq!(meeting("請 @小明 寄出"), task("請 寄出", MING, None));
    assert_eq!(meeting("討論很久 週五"), note("討論很久 週五"));
    assert_eq!(meeting("信箱 a@b.tw"), note("信箱 a@b.tw"));
    // At the top the word for a task is part of the title.
    assert_eq!(top("待辦清單"), task("待辦清單", ME, None));
}

#[test]
fn names_are_full_short_me_or_manager() {
    for (name, id) in [("王小明", MING), ("小明", MING), ("我", ME), ("主管", HAO)] {
        assert_eq!(top(&format!("甲 @{name}")), task("甲", id, None), "{name}");
    }
    let four = [member(MING, "歐陽小明", false)];
    for name in ["歐陽小明", "陽小明", "小明"] {
        let found = parse(&format!("甲 @{name}"), Place::Top, today(), ME, &four);
        assert_eq!(found, task("甲", MING, None), "{name}");
    }
    let three = [member(MING, "司馬光", false)];
    let found = parse("甲 @光", Place::Top, today(), ME, &three);
    assert!(matches!(found, Err(InputError::Unknown { .. })));
}

#[test]
fn several_matches_are_refused() {
    let two = [member(MING, "王小明", true), member(MEI, "李小明", true)];
    for name in ["小明", "主管"] {
        let found = parse(&format!("甲 @{name}"), Place::Top, today(), ME, &two);
        let expected = InputError::Ambiguous {
            name: name.to_string(),
            matches: vec![MING, MEI],
        };
        assert_eq!(found, Err(expected));
    }
    assert_eq!(top("甲 @小明 @小明"), Err(InputError::SeveralPeople));
}

#[test]
fn a_name_run_into_the_text_suggests_but_never_assigns() {
    let unknown = |name: &str, suggestion| {
        Err(InputError::Unknown {
            name: name.to_string(),
            suggestion,
        })
    };
    assert_eq!(top("@小明請確認"), unknown("小明請確認", Some(MING)));
    assert_eq!(top("甲 @主管看"), unknown("主管看", Some(HAO)));
    let two = [member(MING, "王小明", false), member(MEI, "李小明", false)];
    let found = parse("@小明請確認", Place::Top, today(), ME, &two);
    assert_eq!(found, unknown("小明請確認", None));
    // Not after a blank, so no mention at all.
    assert_eq!(top("問@小明"), task("問@小明", ME, None));
    assert_eq!(top("價 @ 五"), task("價 @ 五", ME, None));
}

#[test]
fn date_words_in_both_scripts() {
    let cases = [
        ("今天", "2026-12-24"),
        ("明天", "2026-12-25"),
        ("後天", "2026-12-26"),
        ("后天", "2026-12-26"),
        ("週四", "2026-12-24"),
        ("周三", "2026-12-30"),
        ("星期日", "2026-12-27"),
        ("礼拜天", "2026-12-27"),
        ("禮拜一", "2026-12-28"),
        ("本週四", "2026-12-24"),
        ("本周日", "2026-12-27"),
        ("下週一", "2026-12-28"),
        ("下周四", "2026-12-31"),
        ("下星期日", "2027-01-03"),
        ("2027/3/1", "2027-03-01"),
        ("2020/1/5", "2020-01-05"),
        ("12/24", "2026-12-24"),
        ("待定", "tbd"),
    ];
    for (word, due) in cases {
        assert_eq!(due_of("2026-12-24", word), Ok(due.to_string()), "{word}");
    }
    for word in ["13/1", "0/5", "週八", "下週", "1/2/3", "12/31前", "3/100"] {
        assert_eq!(
            due_of("2026-12-24", word),
            Ok(format!("x {word}")),
            "{word}"
        );
    }
}

#[test]
fn passed_days() {
    let passed = InputError::DayPassed {
        date: day("2026-12-23"),
    };
    assert_eq!(due_of("2026-12-24", "本週三"), Err(passed));
    let year = |written: &str| {
        Err(InputError::YearNeeded {
            written: written.into(),
        })
    };
    let none = |written: &str| {
        Err(InputError::NoSuchDate {
            written: written.into(),
        })
    };
    // 180 days back is still refused, 181 is next year.
    assert_eq!(due_of("2026-12-24", "6/27"), year("6/27"));
    assert_eq!(due_of("2026-12-24", "6/26"), Ok("2027-06-26".into()));
    assert_eq!(due_of("2026-12-31", "1/1"), Ok("2027-01-01".into()));
    assert_eq!(due_of("2027-01-01", "12/31"), Ok("2027-12-31".into()));
    assert_eq!(due_of("2027-12-24", "2/29"), Ok("2028-02-29".into()));
    assert_eq!(due_of("2028-02-28", "2/29"), Ok("2028-02-29".into()));
    assert_eq!(due_of("2027-02-01", "2/29"), none("2/29"));
    assert_eq!(due_of("2028-12-24", "2/29"), none("2/29"));
    assert_eq!(due_of("2026-12-24", "2027/2/29"), none("2027/2/29"));
    assert_eq!(due_of("9999-12-31", "明天"), none("明天"));
}

#[test]
fn a_date_needs_a_blank_before_it_and_a_title_must_remain() {
    assert_eq!(top("週五"), task("週五", ME, None));
    assert_eq!(top("交週五"), task("交週五", ME, None));
    assert_eq!(top("交　週五"), task("交", ME, Some("2026-12-25")));
    for text in ["", "  ", "@小明", "@小明 週五", "@小明 待定"] {
        assert_eq!(top(text), Err(InputError::EmptyTitle), "{text:?}");
    }
    for text in ["決議", "風險： ", "待辦 @小明"] {
        assert_eq!(meeting(text), Err(InputError::EmptyTitle), "{text:?}");
    }
}

#[test]
fn titles_keep_their_bytes() {
    assert_eq!(
        top("  A  *b*　c @小明  週五 "),
        task("A  *b*　c", MING, Some("2026-12-25"))
    );
    assert_eq!(top("ask @小明  now"), task("ask now", MING, None));
    assert_eq!(top("a\r\nb"), task("a  b", ME, None));
}

#[test]
fn one_whole_percentage_is_progress() {
    let found = |text: &str| progress(text).map(Percent::get);
    assert_eq!(found("安裝率 30%"), Some(30));
    assert_eq!(found("0%"), Some(0));
    assert_eq!(found("完成100％了"), Some(100));
    assert_eq!(found("100% 的 %"), Some(100));
    // A dash that only sets words apart is no range.
    assert_eq!(found("安裝 - 50%"), Some(50));
    assert_eq!(found("約 ~50%"), Some(50));
    for text in [
        "",
        "30",
        "150%",
        "999999%",
        "12.5%",
        ".5%",
        "．5%",
        "進度．5%",
        "45% 到 50%",
        "-5%",
        "1,000%",
        "40 ~ 50%",
        "40～ 50%",
        "40 - 50%",
        "40 —50％",
        "40 – 50%",
        "−50%",
        "成長 －50%",
        "﹣50%",
        "%",
    ] {
        assert_eq!(found(text), None, "{text}");
    }
}

/// Reads the written line back as the value it was made from.
fn read_back(line: &str, by: Id) -> Parsed {
    assert!(!line.contains('\n'), "{line:?}");
    let document = Document::parse(line.to_string()).unwrap();
    let fields = document.lines()[0].fields().clone();
    assert_eq!(fields.anchor, Some(anchor("id1")), "{line:?}");
    let note = NoteWork::read(NOTE, NoteKind::Work, "", &document);
    if let Some(task) = note.tasks.first() {
        assert!(!task.done && task.limit.is_none() && task.by == Some(by));
        assert!(task.project.is_none() && task.focus.is_none() && task.repeat.is_none());
        return Parsed::Task(NewTask {
            title: task.at.text.clone(),
            assignee: task.assignee.unwrap(),
            due: task.due,
        });
    }
    if let Some(entry) = note.decisions.first() {
        assert_eq!(entry.by, Some(by));
        return Parsed::Decision(entry.at.text.clone());
    }
    if let Some(entry) = note.risks.first() {
        assert_eq!(entry.by, Some(by));
        return Parsed::Risk(entry.at.text.clone());
    }
    Parsed::Note(document.visible_text().text)
}

const PIECES: [&str; 48] = [
    "a",
    "中",
    " ",
    "  ",
    "　",
    "\t",
    "@",
    "@小明",
    "[",
    "]",
    "(",
    ")",
    "*",
    "**",
    "~~",
    "`",
    "```",
    "\\",
    "^",
    "^a1",
    "|",
    "#",
    "-",
    "+",
    ">",
    "1.",
    "2)",
    "_",
    "=",
    "<",
    "!",
    "\"",
    "due:",
    "due:2026-12-31",
    "by:",
    "to:\"",
    "done:",
    ":",
    "[n:",
    "[ ] ",
    "[!log]",
    "http://a.b",
    "決議",
    "週五",
    "12/31",
    "%",
    "\n",
    "待定",
];

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn text(&mut self) -> String {
        let length = self.below(12);
        (0..length)
            .map(|_| PIECES[self.below(PIECES.len())])
            .collect()
    }
}

#[test]
fn a_written_entry_reads_back_exactly_whatever_the_title_holds() {
    let mut random = Random(7);
    for round in 0..20_000 {
        let title = random.text().replace('\n', " ").trim().to_string();
        if title.is_empty() {
            continue;
        }
        let due = [None, Some("tbd"), Some("2027-01"), Some("2026-12-31")][round % 4];
        let entry = match round / 4 % 4 {
            0 => Parsed::Task(NewTask {
                title,
                assignee: MING,
                due: due.map(|due| Due::parse(due).unwrap()),
            }),
            1 => Parsed::Decision(title),
            2 => Parsed::Risk(title),
            _ => Parsed::Note(title),
        };
        let line = write(&entry, anchor("id1"), ME);
        assert_eq!(read_back(&line, ME), entry, "{line:?}");
    }
}

#[test]
fn random_input_never_panics_and_what_it_gives_can_be_written() {
    let mut random = Random(99);
    for round in 0..20_000 {
        let text = random.text();
        progress(&text);
        let place = [Place::Top, Place::Meeting][round % 2];
        let Ok(entry) = parse(&text, place, today(), ME, &members()) else {
            continue;
        };
        let line = write(&entry, anchor("id1"), ME);
        assert_eq!(read_back(&line, ME), entry, "{text:?}");
    }
}

#[test]
fn a_prefix_needs_a_blank_a_colon_or_the_end() {
    let decision = |text: &str| Ok(Parsed::Decision(text.to_string()));
    let note = |text: &str| Ok(Parsed::Note(text.to_string()));
    let risk = |text: &str| Ok(Parsed::Risk(text.to_string()));
    assert_eq!(top("風險評估報告"), task("風險評估報告", ME, None));
    assert_eq!(meeting("決議事項整理"), note("決議事項整理"));
    assert_eq!(meeting("待辦清單"), note("待辦清單"));
    assert_eq!(meeting("风险\u{3000}延誤"), risk("延誤"));
    assert_eq!(meeting("决议:通過"), decision("通過"));
}

#[test]
fn a_range_or_a_decimal_is_no_percentage() {
    let found = |text: &str| progress(text).map(Percent::get);
    for mark in ["~", "～", "–", "—", "－", "−", "．"] {
        assert_eq!(found(&format!("40{mark}50%")), None, "{mark}");
    }
    assert_eq!(found("進度——50%"), Some(50));
    assert_eq!(found("約～50%"), Some(50));
}

#[test]
fn a_full_width_minus_is_a_sign_unless_it_follows_words_or_digits() {
    let found = |text: &str| progress(text).map(Percent::get);
    for text in [
        "－50%",
        "成長 －50%",
        "成長：－50%",
        "成長，－50%",
        "（－50%）",
        "成長(－50%",
        "30%－50%",
        "3－5%",
    ] {
        assert_eq!(found(text), None, "{text}");
    }
    assert_eq!(found("進度－50%"), Some(50));
}

#[test]
fn a_range_needs_a_number_on_both_sides() {
    let found = |text: &str| progress(text).map(Percent::get);
    for mark in ["-", "−", "－", "﹣", "–", "——", "～", "~", "至", "到"] {
        for gap in ["", " "] {
            let text = format!("40{gap}{mark}{gap}50%");
            assert_eq!(found(&text), None, "{text}");
        }
    }
    // A number on its own, whatever words come before it.
    for text in [
        "40% - 50%",
        "40 - - 50%",
        "階段 2 - 50%",
        "階段2－50%",
        "第3 至 50%",
        "約 40 - 50%",
        "安裝率 40 到 50%",
        "（40 - 50%",
        "Q3-50%",
        "Q3 -50%",
        // A comma that sets words apart, not the thousands of a number.
        "KPI,40 ~ 50%",
        "KPI，40 ~ 50%",
        "1,000 - 50%",
        // A dash between two words or two numbers is no part of a name.
        "A-B 40 - 50%",
        "Q3 1-40 - 50%",
    ] {
        assert_eq!(found(text), None, "{text}");
    }
    // A number that is part of a name in Latin letters, or no number at all.
    for text in [
        "Q3 - 50%",
        "v2.1 - 50%",
        "Q3 至 50%",
        "Ｑ３－50%",
        "GPT-4 - 50%",
        "4-K - 50%",
        "v1.2 - 50%",
        "進度－50%",
        "已達到 50%",
    ] {
        assert_eq!(found(text), Some(50), "{text}");
    }
}
