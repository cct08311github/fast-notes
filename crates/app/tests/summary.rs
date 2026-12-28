//! The table of all tasks, for Excel.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;

use common::{team_desk, write_in};
use fastnotes_app::export::{
    risky, unpack, unpack_any, write_table, ArchiveFormat, Cell, Room, Table, TableFormat,
};
use fastnotes_app::relate::Related;
use fastnotes_app::vaults::Home;
use fastnotes_core::date::Date;

#[test]
fn the_tasks_of_the_team_become_a_table() {
    let mut desk = team_desk();
    desk.add_person("王主任").unwrap();
    desk.add_person("李美玲").unwrap();
    desk.add_task(Home::Team, "寄報告 @李美玲 明天").unwrap();
    desk.add_task(Home::Mine, "自己的事 今天").unwrap();
    let text = "- [x] =HYPERLINK(\"http://a\") done:2025-12-30 ^a1\n\
                - [ ] 訂 _x000D_ 會議室\n  - [!log] 問過了 on:2025-12-31 prog:40 ^l1\n";
    write_in(&mut desk, Home::Team, "雜項 <一>", text);

    let table = desk.task_table(Home::Team).unwrap();
    let words = |row: usize, column: usize| match &table.rows[row][column] {
        Cell::Text(words) => words.clone(),
        other => format!("{other:?}"),
    };
    assert_eq!(table.rows.len(), 3);
    assert_eq!(
        (words(0, 0), words(0, 1)),
        ("寄報告".into(), "李美玲".into())
    );
    assert_eq!(table.rows[0][2], Cell::Day(Date::new(2026, 1, 2).unwrap()));
    assert_eq!((words(1, 4), words(2, 4)), ("進行中".into(), "完成".into()));
    assert_eq!(desk.task_table(Home::Mine).unwrap().rows.len(), 1);

    let csv = String::from_utf8(write_table(table.clone(), TableFormat::Csv)).unwrap();
    assert!(csv.starts_with("\u{feff}\"項目\",\"負責人\""));
    assert!(csv.contains("\"寄報告\",\"李美玲\",2026/1/2,"));
    assert!(csv.contains("\r\n\"'=HYPERLINK(\"\"http://a\"\")\","));

    let excel = write_table(table.clone(), TableFormat::Excel);
    let parts = unpack(&excel).unwrap();
    let sheet = parts.iter().find(|p| p.0 == "xl/worksheets/sheet1.xml");
    let sheet = std::str::from_utf8(&sheet.unwrap().1).unwrap();
    // 2026-01-02 as Excel counts.
    assert!(sheet.contains("<v>46024</v>"), "{sheet}");
    assert!(!sheet.contains("<f") && sheet.contains(">=HYPERLINK("));
    assert!(sheet.contains("訂 _x005F_x000D_ 會議室") && sheet.contains("雜項 &lt;一&gt;"));
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("table.xlsx");
    std::fs::write(out, &excel).unwrap();
}

#[test]
fn words_that_look_like_a_formula_are_known() {
    for words in ["=1", "+1", "-1", "@a", " =1", "\t1", "＝1"] {
        assert!(risky(words), "{words}");
    }
    assert!(!risky("甲=乙") && !risky(""));

    // Nothing hides or turns other characters around, and so no formula either.
    let words = "\u{feff}=1\u{202e}2\u{0}";
    let table = Table {
        columns: vec![("甲", 9)],
        rows: vec![vec![Cell::Text(words.into())]],
    };
    let csv = String::from_utf8(write_table(table, TableFormat::Csv)).unwrap();
    assert_eq!(csv, "\u{feff}\"甲\"\r\n\"‹FEFF›=1‹202E›2‹0000›\"\r\n");
}

#[test]
fn all_notes_go_into_one_file_with_names_and_links() {
    let mut desk = team_desk();
    desk.add_person("李美玲").unwrap();
    let who = *desk
        .names()
        .iter()
        .find(|(_, name)| *name == "李美玲")
        .unwrap()
        .0;
    let first = write_in(&mut desk, Home::Mine, "會議: \"甲/乙\"", "內容 ^a1\n");
    let text = format!(
        "見 [[n:{first}#^a1]] 與 @[n:{who}]，[[n:{}]]\n- [ ] 寄報告 @[n:{who}] due:2026-01-05 ^t1\n\
         `[[n:{first}]]` \u{202e}\n```\n[[n:{first}]]\n```\n",
        "0a".repeat(16),
    );
    write_in(&mut desk, Home::Team, "同名", &text);
    write_in(&mut desk, Home::Mine, "同名", "另一則");

    let archive = desk.archive(ArchiveFormat::Markdown).unwrap();
    assert_eq!((archive.sensitive, archive.lost), (0, 0));
    let file = archive.content;
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("notes.zip");
    std::fs::write(out, &file).unwrap();
    // Packed names are not ASCII here, and only templates are ever unpacked.
    assert!(unpack(&file).is_none());

    let file = desk.archive(ArchiveFormat::Json).unwrap().content;
    let whole: serde_json::Value = serde_json::from_slice(&file).unwrap();
    let notes = whole["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 4, "{whole}");
    let same = notes.iter().find(|note| note["text"] == text.as_str());
    assert_eq!(same.unwrap()["space"], "team");
    assert_eq!(whole["names"][who.to_string()], "李美玲");
    assert!(whole["names"]["0a".repeat(16)].is_null());

    // Only what is looked for.
    desk.look_for("另一則");
    let file = desk.archive(ArchiveFormat::Json).unwrap().content;
    let whole: serde_json::Value = serde_json::from_slice(&file).unwrap();
    assert_eq!(whole["notes"].as_array().unwrap().len(), 1);
}

#[test]
fn a_file_that_is_not_encrypted_does_not_name_a_sensitive_note() {
    let mut desk = team_desk();
    let secret = write_in(&mut desk, Home::Mine, "機密甲", "琥珀色的內文");
    let goal = write_in(&mut desk, Home::Mine, "機密乙", "靛青色的內文");
    desk.set_kind("目標 2026").unwrap();
    write_in(&mut desk, Home::Mine, "重點", "");
    desk.set_kind("重點 1月 機密乙").unwrap();
    let text = format!("見 [[n:{secret}]]\n- [ ] 回覆 [[n:{secret}]] 與 [[n:{goal}]] 今天看 ^t1\n");
    write_in(&mut desk, Home::Mine, "一般", &text);
    for id in [secret, goal] {
        desk.open(id).unwrap();
        desk.relate(&Related::Sensitive(false)).unwrap();
    }

    let table = desk.task_table(Home::Mine).unwrap();
    let cells = format!("{:?}", table.rows);
    let shows = |out: &str| ["機密", "琥珀色", "靛青色"].iter().any(|w| out.contains(w));
    assert!(!shows(&cells), "{cells}");
    assert!(
        cells.contains("回覆 （敏感筆記） 與 （敏感筆記） 今天看"),
        "{cells}"
    );

    let json = desk.archive(ArchiveFormat::Json).unwrap().content;
    let pages = desk.archive(ArchiveFormat::Markdown).unwrap().content;
    let mut room = Room {
        files: 9,
        bytes: 1 << 20,
    };
    let pages = unpack_any(&pages, &mut room).unwrap().into_iter();
    let pages: String = pages
        .map(|(name, page)| name + &String::from_utf8(page).unwrap())
        .collect();
    for out in [String::from_utf8(json).unwrap(), pages] {
        assert!(!shows(&out), "{out}");
        assert!(out.contains("（敏感筆記）"), "{out}");
    }
    // The one the screen shows is not changed.
    let names = desk.names_for_files();
    assert_eq!(names[&secret], "（敏感筆記）");
    assert_eq!(desk.names()[&secret], "機密甲");
}
