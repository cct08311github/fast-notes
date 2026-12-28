//! Splitting a pasted weekly report, `docs/work.md` section 6.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fastnotes_work::input::{split_report, OldReport, OldTopic};

fn topic(title: &str, lines: &[&str]) -> OldTopic {
    OldTopic {
        title: title.to_string(),
        lines: lines.iter().map(|l| l.to_string()).collect(),
    }
}

#[test]
fn topics_and_their_lines() {
    let text = "本周情况\r\n\n1. 样例系统：完成测试\n  • 等待回复\n（二）演示流程:\n   - 草拟说明\n3、空主题二\n③ 范例清单： 第一版 : 续\n";
    let found = split_report(text);
    assert_eq!(found.before, ["本周情况"]);
    assert_eq!(
        found.topics,
        [
            topic("样例系统", &["完成测试", "等待回复"]),
            topic("演示流程", &["草拟说明", "空主题二"]),
            topic("范例清单", &["第一版 : 续"]),
        ]
    );
}

#[test]
fn only_real_bullets_and_numbers_are_removed() {
    let text = "主题：\n2026/1/5 上线\n3.5版发布\n-5%变动\n2) 甲\n一、乙\n(3)丙\n- [x] 丁\n-\n";
    let found = split_report(text);
    assert_eq!(
        found.topics,
        [topic(
            "主题",
            &[
                "2026/1/5 上线",
                "3.5版发布",
                "-5%变动",
                "甲",
                "乙",
                "丙",
                "[x] 丁"
            ]
        )]
    );
    assert!(found.before.is_empty());
}

#[test]
fn a_colon_too_far_in_names_no_topic() {
    let near = "题".repeat(30);
    let far = "题".repeat(31);
    let text = format!("{far}：内容\n{near}：内容\n：无题");
    let found = split_report(&text);
    assert_eq!(found.before, [format!("{far}：内容")]);
    assert_eq!(found.topics, [topic(&near, &["内容", "：无题"])]);
    assert_eq!(split_report(""), OldReport::default());
}

#[test]
fn a_large_paste_is_read_in_one_pass() {
    let one = "- ".repeat(512 * 1024);
    assert!(split_report(&one).topics.is_empty());
    let long = "字".repeat(350_000);
    assert_eq!(split_report(&long).before.len(), 1);
    let many = "a：b\nc\n".repeat(150_000);
    assert_eq!(split_report(&many).topics.len(), 150_000);
}

#[test]
fn a_colon_between_digits_is_part_of_a_figure() {
    let text = "10:30 開會\n10:30 會議：討論\n1：2 比例\n１０：３０ 例會: 紀錄\n版本２:说明\n";
    let found = split_report(text);
    assert_eq!(found.before, ["10:30 開會"]);
    assert_eq!(
        found.topics,
        [
            topic("10:30 會議", &["討論", "1：2 比例"]),
            topic("１０：３０ 例會", &["紀錄"]),
            topic("版本２", &["说明"]),
        ]
    );
}

#[test]
fn the_colon_of_an_address_names_no_topic() {
    let found = split_report("見 http://example.com\n網站 http://example.com：已上線");
    assert_eq!(found.before, ["見 http://example.com"]);
    assert_eq!(
        found.topics,
        [topic("網站 http://example.com", &["已上線"])]
    );
}

#[test]
fn no_colon_inside_an_address_names_a_topic() {
    let text = "主题:http://example.com:8080/a\n见 http://example.com:8080/a?t=1:2\nftp://example.com:21/a 备份: 完成";
    let found = split_report(text);
    assert_eq!(
        found.topics,
        [
            topic(
                "主题",
                &[
                    "http://example.com:8080/a",
                    "见 http://example.com:8080/a?t=1:2"
                ]
            ),
            topic("ftp://example.com:21/a 备份", &["完成"]),
        ]
    );
}

#[test]
fn a_colon_followed_by_a_blank_ends_an_address() {
    let text = "網站 http://example.com: 已上線\n下載 http://example.com/x:\nhttp://a.b:8080/x";
    let found = split_report(text);
    assert_eq!(
        found.topics,
        [
            topic("網站 http://example.com", &["已上線"]),
            topic("下載 http://example.com/x", &["http://a.b:8080/x"]),
        ]
    );
}
