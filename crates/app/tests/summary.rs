//! The table of all tasks, for Excel.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;

use common::{team_desk, write_in};
use fastnotes_app::export::{risky, unpack, write_table, Cell, TableFormat};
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

    let csv = String::from_utf8(write_table(&table, TableFormat::Csv)).unwrap();
    assert!(csv.starts_with("\u{feff}\"項目\",\"負責人\""));
    assert!(csv.contains("\"寄報告\",\"李美玲\",2026/1/2,"));
    assert!(csv.contains("\r\n\"'=HYPERLINK(\"\"http://a\"\")\","));

    let excel = write_table(&table, TableFormat::Excel);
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
}
