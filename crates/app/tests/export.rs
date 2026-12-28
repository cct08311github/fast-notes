//! Notes as files, and drafts of reports.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;

use common::{team_desk, write_in};
use fastnotes_app::day::Deed;
use fastnotes_app::draft::Draft;
use fastnotes_app::export::{
    export, file_name, store, template_day, unpack, write_archive, write_table, ArchiveFormat,
    Attached, Cell, Format, Kept, Manner, Table, TableFormat,
};
use fastnotes_app::paragraph::Names;
use fastnotes_app::vaults::Home;
use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_note::{File, Note};

const TEXT: &str = "# 一\n\n段落 **粗** *斜* ~~刪~~ `a<b`\n- 甲 & 乙\n  - 內層\n\
1. 第一\n- [x] 完成 due:2026-01-05 ^abc\n- [!decision] 用甲案\n> 引用\n\
| 名 | 值 |\n|---|---|\n| <x> | \"1\" |\n\n---\n```\n  let x = 1;\n```\n@[n:01010101010101010101010101010101] 您好\n";

fn written(format: Format) -> Vec<u8> {
    let mut note = Note::new(1);
    note.title = "報告 <一> \u{202e}反".into();
    note.text = TEXT.into();
    let mut names = Names::new();
    names.insert(Id([1; 16]), "李<美>玲".into());
    let manner = Manner {
        format,
        words: &str::to_string,
        simplified: false,
    };
    export(&note, &names, manner).unwrap()
}

#[test]
fn a_page_for_a_browser_has_words_only() {
    let page = String::from_utf8(written(Format::Html)).unwrap();
    assert!(page.contains("<title>報告 &lt;一&gt; ‹202E›反</title>"));
    assert!(page.contains("<b>粗</b> <i>斜</i> <s>刪</s> <code>a&lt;b</code>"));
    assert!(page.contains("<td> &lt;x&gt; </td><td> &quot;1&quot; </td>"));
    assert!(page.contains("@李&lt;美&gt;玲"));
    assert!(page.contains("default-src 'none'"));
    assert!(!page.contains("---") && !page.contains("0101") && !page.contains("^abc"));
}

#[test]
fn code_with_fences_in_it_stays_code_in_markdown() {
    let mut note = Note::new(1);
    note.text = "````\n```\n<b>甲</b>\n````\n**乙**\n".into();
    let manner = Manner {
        format: Format::Markdown,
        words: &str::to_string,
        simplified: false,
    };
    let page = String::from_utf8(export(&note, &Names::new(), manner).unwrap()).unwrap();
    assert!(page.contains("````\n```\n\\<b>甲\\</b>\n````\n"), "{page}");
}

#[test]
fn markdown_keeps_the_form_and_escapes_the_words() {
    let page = String::from_utf8(written(Format::Markdown)).unwrap();
    assert!(
        page.starts_with("# 報告 \\<一\\> ‹202E›反\n\n## 一\n\n段落 **粗** *斜* ~~刪~~ `a\\<b`\n")
    );
    assert!(page.contains("- 甲 \\& 乙\n    - 內層\n1. 第一\n- [x] 完成 到期 2026-01-05\n- **決議** 用甲案\n\n> 引用\n\n"));
    assert!(page.contains("| 名 | 值 |\n| --- | --- |\n| \\<x\\> | \"1\" |\n"));
    assert!(page.contains("```\n  let x = 1;\n```\n"));
}

#[test]
fn plain_text_is_for_any_program() {
    let page = String::from_utf8(written(Format::Plain)).unwrap();
    assert!(page.starts_with("\u{feff}報告 <一> ‹202E›反\r\n\r\n一\r\n"));
    assert!(page.contains("- 甲 & 乙\r\n  - 內層\r\n1. 第一\r\n[x] 完成"));
    assert!(page.contains("名\t值\r\n<x>\t\"1\"\r\n"));
}

#[test]
fn a_word_file_is_well_formed() {
    let file = written(Format::Word);
    assert!(file.starts_with(b"PK\x03\x04"));
    let parts = unpack(&file).unwrap();
    let main = parts.iter().find(|(name, _)| name == "word/document.xml");
    let text = std::str::from_utf8(&main.unwrap().1).unwrap();
    assert!(text.contains("<w:pStyle w:val=\"Heading1\"/>"));
    assert!(text.contains("a&lt;b") && text.contains("李&lt;美&gt;玲"));
    assert!(!text.contains("0101010101"));
    // For a look with another program.
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("export.docx");
    std::fs::write(out, &file).unwrap();
}

#[test]
fn names_of_files_that_windows_accepts() {
    assert_eq!(file_name("週報 2026/1/5–1/11"), "週報 2026-1-5–1-11");
    assert_eq!(file_name(" ..\\..\\a:b. "), "-..-a-b");
    assert_eq!(file_name("con.txt"), "_con.txt");
    assert_eq!(file_name("COM1"), "_COM1");
    assert_eq!(file_name("conout$"), "_conout$");
    assert_eq!(file_name("Company"), "Company");
    assert_eq!(file_name("?"), "-");
    assert_eq!(file_name(""), "筆記");
}

#[test]
fn a_file_is_replaced_as_a_whole() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("export-store");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("a.txt");
    store(&path, b"1", Id([1; 16])).unwrap();
    store(&path, b"2", Id([2; 16])).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"2");
    // It cannot take the place of a folder, and nothing is left behind.
    std::fs::create_dir(root.join("b")).unwrap();
    std::fs::write(root.join("b/c"), "").unwrap();
    assert!(store(&root.join("b"), b"3", Id([3; 16])).is_err());
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
}

#[test]
fn a_draft_is_a_private_note_that_is_not_written_twice() {
    let mut desk = team_desk();
    desk.add_person("王主任").unwrap();
    write_in(
        &mut desk,
        Home::Team,
        "系統更換",
        "- [ ] 訂測試日期 due:2025-12-30\n",
    );
    desk.set_kind("重大專案").unwrap();
    let at = desk.add_task(Home::Team, "寄報告 今天").unwrap();
    desk.act(at, Deed::Finish).unwrap();
    let at = desk.add_task(Home::Team, "- 看*合約* 1/9").unwrap();
    desk.act(at, Deed::Report("看了 40%")).unwrap();

    let (id, new) = desk
        .draft(Draft::near(0, desk.today().unwrap()).unwrap())
        .unwrap();
    assert!(new);
    assert_eq!(desk.vaults().home(id), Some(Home::Mine));
    let note = desk.vaults().note(id).unwrap();
    assert_eq!(note.title, "週報 2025/12/29–1/4");
    assert_eq!(
        note.text,
        "## 本週完成\n- 寄報告，已完成\n\n## 其他推進\n\
         - \\- 看\\*合約\\*，進度 40%，預計 1/9 完成\n\n## 重大項目進度\n\
         - 系統更換：訂測試日期，原訂 12/30，已逾期\n"
    );
    assert_eq!(
        desk.draft(Draft::near(0, desk.today().unwrap()).unwrap())
            .unwrap(),
        (id, false)
    );
    let (month, _) = desk
        .draft(Draft::near(3, desk.today().unwrap()).unwrap())
        .unwrap();
    assert_eq!(
        desk.vaults().note(month).unwrap().title,
        "月報 2025 年 12 月"
    );
}

#[test]
fn the_report_of_a_year_goes_by_its_goals() {
    let mut desk = team_desk();
    desk.add_person("王主任").unwrap();
    for (title, kind) in [
        ("降低*成本*", "目標 2024-2026 黃燈 廠商延後"),
        ("沒有動靜", "目標 2025"),
        ("明年的事", "目標 2026"),
    ] {
        write_in(&mut desk, Home::Team, title, "");
        desk.set_kind(kind).unwrap();
    }
    write_in(
        &mut desk,
        Home::Team,
        "雜項",
        "- [x] 換鎖 done:2025-05-02\n",
    );
    let (id, _) = desk
        .draft(Draft::near(5, desk.today().unwrap()).unwrap())
        .unwrap();
    let note = desk.vaults().note(id).unwrap();
    assert_eq!(note.title, "年終報告 2025 年");
    assert_eq!(
        note.text,
        "## 降低\\*成本\\*\n黃燈：廠商延後\n沒有記錄到工作\n\n## 沒有動靜\n沒有記錄到工作\n\n\
         ## 其他工作\n\n### 全年完成\n- 換鎖，已完成\n"
    );
}

#[test]
fn the_days_of_a_draft() {
    let today = Date::parse("2027-03-01").unwrap();
    let days = |draft: Option<Draft>| {
        let period = draft.unwrap().period().unwrap();
        (period.from.to_string(), period.to.to_string())
    };
    let of = |from: &str, to: &str| (from.to_string(), to.to_string());
    let near = |at| days(Draft::near(at, today));
    assert_eq!(near(0), of("2027-03-01", "2027-03-07"));
    assert_eq!(near(1), of("2027-02-22", "2027-02-28"));
    assert_eq!(near(3), of("2027-02-01", "2027-02-28"));
    assert_eq!(near(5), of("2026-01-01", "2026-12-31"));
    assert_eq!(Draft::near(Draft::NEAR.len(), today), None);

    for (line, from, to) in [
        ("產生週報", "2027-03-01", "2027-03-07"),
        // Later in this week, and no day of this year yet.
        ("產生週報 3/7", "2027-03-01", "2027-03-07"),
        ("產生 週報 3/8", "2026-03-02", "2026-03-08"),
        ("生成周报 2025/12/31", "2025-12-29", "2026-01-04"),
        ("產生月報", "2027-03-01", "2027-03-31"),
        ("產生月報 3月", "2027-03-01", "2027-03-31"),
        ("產生月報 10月", "2026-10-01", "2026-10-31"),
        ("產生月報 2024/2", "2024-02-01", "2024-02-29"),
        ("產生月報 2024年2月", "2024-02-01", "2024-02-29"),
        ("產生年終 2025", "2025-01-01", "2025-12-31"),
    ] {
        assert_eq!(days(Draft::parse(line, today)), of(from, to), "{line}");
    }
    for task in [
        "週報 3/5",
        "產生週報 給主管 3/5",
        "產生週報 2/30",
        "產生月報 13月",
        "產生月報 3/5",
        "產生年終 25",
        "產生報告",
    ] {
        assert_eq!(Draft::parse(task, today), None, "{task}");
    }
}

/// The part of this name in a file of Word or Excel.
fn part(file: &[u8], wanted: &str) -> String {
    let parts = unpack(file).unwrap();
    let found = parts.into_iter().find(|(name, _)| name == wanted);
    String::from_utf8(found.unwrap().1).unwrap()
}

#[test]
fn a_cell_with_too_many_words_says_that_it_was_cut() {
    const CUT: &str = "…（太長，未完整匯出）";
    for (length, cut) in [(32_767, false), (32_768, true)] {
        let table = Table {
            columns: vec![("內容", 20)],
            rows: vec![vec![Cell::Text("字".repeat(length))]],
        };
        let sheet = part(
            &write_table(table, TableFormat::Excel),
            "xl/worksheets/sheet1.xml",
        );
        let words = sheet.matches('字').count() + if cut { CUT.chars().count() } else { 0 };
        assert_eq!((sheet.contains(CUT), words), (cut, 32_767));
    }
}

#[test]
fn a_table_wider_than_word_takes_keeps_all_its_cells() {
    let mut note = Note::new(1);
    let row: String = (1..=70).map(|at| format!("| 格{at} ")).collect();
    note.text = format!("{row}|\n");
    let manner = Manner {
        format: Format::Word,
        words: &str::to_string,
        simplified: false,
    };
    let file = export(&note, &Names::new(), manner).unwrap();
    let main = part(&file, "word/document.xml");
    assert_eq!(main.matches("<w:tc>").count(), 63);
    let last = main.rsplit("<w:tc>").next().unwrap();
    for at in 63..=70 {
        assert!(last.contains(&format!("格{at}")), "{at}");
    }
    assert_eq!(last.matches("> / <").count(), 7);
}

#[test]
fn a_template_is_not_exchanged_for_none_without_a_day() {
    let template = Path::new("t.docx");
    let day = Date::new(2026, 1, 5).unwrap();
    assert_eq!(
        template_day(Some(template), None),
        Err("電腦的日期不正確，沒有匯出")
    );
    assert_eq!(
        template_day(Some(template), Some(day)),
        Ok(Some((template, day)))
    );
    assert_eq!(template_day(None, None), Ok(None));
}

#[test]
fn more_entries_than_a_packed_file_can_count_are_too_much() {
    let note = Note::new(1);
    let mut full = Note::new(1);
    let written = |full: &Note, attached: &Attached| {
        let kept = |id, note| Kept {
            id: Id([id; 16]),
            home: Home::Mine,
            note,
            title: "t".into(),
            kind: String::new(),
            changed_ms: 1,
        };
        let kept = [kept(1, full), kept(2, &note)];
        write_archive(&kept, &Names::new(), attached, ArchiveFormat::Markdown)
    };
    let mut attached = Attached::new();
    // With the two notes, one below what two bytes can count.
    for n in 0..u32::from(u16::MAX) - 3 {
        let mut id = [3; 16];
        id[..4].copy_from_slice(&n.to_le_bytes());
        attached.insert(Id(id), Vec::new().into());
        full.files.push(File {
            id: Id(id),
            len: 0,
            name: format!("{n}"),
        });
    }
    let packed = written(&full, &attached).unwrap();
    let end = &packed[packed.len() - 22..];
    assert_eq!(end[10..12], (u16::MAX - 1).to_le_bytes());

    let last = Id([4; 16]);
    attached.insert(last, Vec::new().into());
    full.files.push(File {
        id: last,
        len: 0,
        name: "last".into(),
    });
    assert!(written(&full, &attached).is_none());
}

#[test]
fn many_files_of_one_name_are_told_apart_in_little_time() {
    const COUNT: u32 = 20_000;
    let mut full = Note::new(1);
    let mut attached = Attached::new();
    for n in 0..COUNT {
        let mut id = [3; 16];
        id[..4].copy_from_slice(&n.to_le_bytes());
        attached.insert(Id(id), Vec::new().into());
        full.files.push(File {
            id: Id(id),
            len: 0,
            name: "a.png".into(),
        });
    }
    let kept = [Kept {
        id: Id([1; 16]),
        home: Home::Mine,
        note: &full,
        title: "t".into(),
        kind: String::new(),
        changed_ms: 1,
    }];
    let start = std::time::Instant::now();
    let out = write_archive(&kept, &Names::new(), &attached, ArchiveFormat::Markdown).unwrap();
    assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
    // The end of the list says how many there are; `pack` would hold two of a name.
    let count = out.len().checked_sub(12).and_then(|at| out.get(at..at + 2));
    assert_eq!(count, Some(&(COUNT as u16 + 1).to_le_bytes()[..]));
    let names: std::collections::HashSet<&[u8]> = out
        .windows(4)
        .enumerate()
        .filter(|(_, sign)| *sign == b"PK\x01\x02")
        .filter_map(|(at, _)| {
            let long = u16::from_le_bytes([*out.get(at + 28)?, *out.get(at + 29)?]);
            out.get(at + 46..at + 46 + usize::from(long))
        })
        .collect();
    assert_eq!(names.len(), COUNT as usize + 1);
}

fn shown(text: &str, format: Format) -> String {
    let mut note = Note::new(1);
    note.title = "題".into();
    note.text = text.into();
    let manner = Manner {
        format,
        words: &str::to_string,
        simplified: false,
    };
    String::from_utf8(export(&note, &Names::new(), manner).unwrap()).unwrap()
}

#[test]
fn only_the_second_row_of_a_table_draws_its_line() {
    let text = "| 名 |\n|---|\n| - |\n\n| --- |\n| 乙 |\n";
    let markdown = shown(text, Format::Markdown);
    assert!(
        markdown.contains("| 名 |\n| --- |\n| \\- |\n\n| \\--- |\n| --- |\n| 乙 |\n"),
        "{markdown}"
    );
    let html = shown(text, Format::Html);
    assert!(
        html.contains("<td> - </td>") && html.contains("<td> --- </td>"),
        "{html}"
    );
    let plain = shown(text, Format::Plain);
    assert!(plain.contains("名\r\n-\r\n\r\n---\r\n乙\r\n"), "{plain:?}");
    let mut note = Note::new(1);
    note.text = text.into();
    let manner = Manner {
        format: Format::Word,
        words: &str::to_string,
        simplified: false,
    };
    let word = export(&note, &Names::new(), manner).unwrap();
    let word = part(&word, "word/document.xml");
    assert_eq!(word.matches("<w:tr>").count(), 4, "{word}");
}

#[test]
fn blank_lines_at_the_start_of_code_and_signs_after_headings_stay() {
    let html = shown("```\n\nx\n```\n", Format::Html);
    assert!(html.contains("<pre>\n\nx\n"), "{html}");
    let markdown = shown("# C #\n## F#\n", Format::Markdown);
    assert!(
        markdown.contains("## C \\#\n") && markdown.contains("### F#\n"),
        "{markdown}"
    );
}

#[test]
fn code_with_a_bar_in_a_table_stays_in_its_cell() {
    let markdown = shown("| `a|<b>` |\n", Format::Markdown);
    assert!(markdown.contains("`a\\|\\<b>`"), "{markdown}");
}

#[test]
fn a_cell_is_counted_as_excel_counts_it() {
    let table = Table {
        columns: vec![("內容", 20)],
        rows: vec![vec![Cell::Text("😀".repeat(20_000))]],
    };
    let sheet = part(
        &write_table(table, TableFormat::Excel),
        "xl/worksheets/sheet1.xml",
    );
    let (_, rows) = sheet.split_once("</row>").unwrap();
    let (_, cell) = rows.split_once("<t xml:space=\"preserve\">").unwrap();
    let (cell, _) = cell.split_once("</t>").unwrap();
    let units = cell.encode_utf16().count();
    assert!(units <= 32_767 && units > 32_700, "{units}");
    assert!(cell.ends_with("…（太長，未完整匯出）"), "{units}");
}

/// Whether the `![` that `rest` begins with leads to a note or to a file packed with it,
/// judged by its own target only.
fn local(rest: &str) -> bool {
    if let Some(inner) = rest.strip_prefix("![[") {
        return inner.find(['[', ']']).is_some_and(|at| {
            let after = inner[at..].strip_prefix("]]");
            after.is_some_and(|after| !after.starts_with(['(', '[']))
        });
    }
    let mut depth = 0;
    let mut skip = false;
    let close = rest.char_indices().skip(1).find(|&(_, c)| {
        if std::mem::take(&mut skip) {
            return false;
        }
        match c {
            '\\' => skip = true,
            '[' => depth += 1,
            ']' => depth -= 1,
            _ => {}
        }
        c == ']' && depth == 0
    });
    let name = close.and_then(|(at, _)| rest[at..].strip_prefix("](<附件/"));
    name.and_then(|name| name.split_once('>'))
        .is_some_and(|(name, after)| {
            after.starts_with(')')
                && !matches!(name, "" | "." | "..")
                && !name.contains(['/', '\\'])
        })
}

/// Whether a `<` that could begin HTML, or a `![` that leads elsewhere, is left without a
/// backslash, wherever it is. It shares nothing with the export.
fn bare(text: &str) -> bool {
    text.split('\n').any(|line| {
        let mut slashes = 0;
        line.char_indices().any(|(at, c)| {
            let free = slashes % 2 == 0;
            slashes = if c == '\\' { slashes + 1 } else { 0 };
            let rest = &line[at..];
            let html = rest.strip_prefix('<').is_some_and(|next| {
                next.starts_with(|c: char| c.is_ascii_alphabetic() || "/!?".contains(c))
            });
            free && (html || (rest.starts_with("![") && !local(rest)))
        })
    })
}

#[test]
fn each_picture_is_judged_by_its_own_target() {
    for text in [
        "![a](http://x) ![b](<附件/y>)",
        "![a](http://x) ![[n]]",
        "![[a](http://x) [[n]]",
        "![a](<附件/../x>)",
    ] {
        assert!(bare(text), "{text}");
    }
    assert!(!bare("![a](<附件/y>) ![[n]] ![\\[b\\]](<附件/(z).png>)"));
}

#[test]
fn one_note_as_markdown_leaves_nothing_to_fetch_in_any_line() {
    let pieces = [
        "```",
        "`",
        "\n",
        "\n",
        " ",
        "|",
        "| ",
        "- ",
        "> ",
        "# ",
        "**",
        "$$",
        "[^",
        "]:",
        "![",
        "](",
        ")",
        "!",
        "[",
        "\\",
        "\\<",
        "<",
        "/",
        "b",
        "<img src=x>",
        "@",
    ];
    let manner = Manner {
        format: Format::Markdown,
        words: &str::to_string,
        simplified: false,
    };
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below as u64) as usize
    };
    let fixed = "```\n$$\n<img src=x> ![a](u)\n```\n`<i>` `![a](u)`\n| `<i>|` | b |\n\
[^`a]\n[^`a]: <img src=x>`";
    for round in 0..20_000 {
        let text: String = match round {
            0 => fixed.to_string(),
            _ => (0..next(30)).map(|_| pieces[next(pieces.len())]).collect(),
        };
        let mut note = Note::new(1);
        note.text = text.clone();
        let Some(page) = export(&note, &Names::new(), manner) else {
            continue;
        };
        let page = String::from_utf8(page).unwrap();
        assert!(!bare(&page), "{text:?} -> {page:?}");
    }
}
