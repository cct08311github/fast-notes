//! Notes from files of other programs.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{BTreeMap, HashMap};

use common::{desk, team_desk, write, TeamDesk};
use fastnotes_app::export::{pack, unpack_any, write_archive, ArchiveFormat, Kept, Room};
use fastnotes_app::import::{gather, Report, Source};
use fastnotes_app::paragraph::Names;
use fastnotes_app::vaults::Home;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Document, InlineKind};
use fastnotes_note::{Note, Object};

fn file(name: &str, text: impl AsRef<[u8]>) -> Source {
    Source {
        name: name.into(),
        changed_ms: Some(5),
        bytes: Ok(text.as_ref().to_vec()),
    }
}

fn take(desk: &mut TeamDesk, files: Vec<Source>) -> Report {
    desk.import(files, &|_| None).unwrap()
}

fn notes(desk: &TeamDesk) -> BTreeMap<String, (Id, Note)> {
    let all = desk.vaults().objects();
    let notes = all.filter_map(|(id, object)| match object {
        Object::Note(note) => Some((note.title.clone(), (id, (**note).clone()))),
        _ => None,
    });
    notes.collect()
}

fn tags(desk: &TeamDesk) -> HashMap<String, Id> {
    let all = desk.vaults().objects();
    let tags = all.filter_map(|(id, object)| match object {
        Object::Tag { name } => Some((name.clone(), id)),
        _ => None,
    });
    tags.collect()
}

/// The text of one page of Markdown.
fn one(text: &str) -> String {
    let (mut desk, _) = desk();
    let report = take(&mut desk, vec![file("頁.md", text)]);
    assert_eq!((report.added, report.failed.len()), (1, 0));
    notes(&desk)["頁"].1.text.clone()
}

#[test]
fn a_page_of_logseq() {
    let (mut desk, _) = desk();
    let block = "64f0a1b2-1234-4abc-9def-0123456789ab";
    let page = format!(
        "title:: 專案 甲\ntags:: 重要, [[待看]]\nalias:: 甲案\n\n\
- # 本週\n\t- TODO 寫計畫 #報告 給 [[李 四]]\n\t  SCHEDULED: <2026-01-05 Mon>\n\t  :LOGBOOK:\n\t  \
CLOCK: [2026-01-01 Thu 10:00:00]\n\t  :END:\n\t  id:: {block}\n\t\t- DONE 查資料\n\t\t  collapsed:: true\n\
- 說明 __重點__ _輕_ snake_case\n  ```rust\n  let a = 1;\n    b\n  ```\n"
    );
    let files = vec![
        file("logseq/config.edn", "{}"),
        file("logseq/bak/pages/舊.md", "- 舊"),
        file("pages/專案___甲.md", page),
        file(
            "journals/2026_01_02.md",
            format!("- 見 (({block})) 與 [[甲案]] ((x))\n"),
        ),
        file("pages/李 四.md", "- 經辦\n"),
        file("assets/圖.png", [1, 2]),
    ];
    let report = take(&mut desk, files);
    assert_eq!((report.added, report.left), (3, 1));
    assert!(report.failed.is_empty());
    let (all, tags) = (notes(&desk), tags(&desk));
    let (id, plan) = &all["專案 甲"];
    let who = all["李 四"].0;
    let tag = tags["報告"];
    assert_eq!(
        plan.text,
        format!(
            "- 本週\n  - [ ] 寫計畫 #[t:{tag}] 給 [[n:{who}]] due:2026-01-05 ^64f0a1b212344abc\n    \
- [x] 查資料\n- 說明 **重點** *輕* snake_case\n```rust\nlet a = 1;\n  b\n```"
        )
    );
    assert_eq!(plan.aliases, ["甲案", "專案/甲"]);
    assert_eq!(plan.tags, [tags["重要"], tags["待看"]]);
    let day = &all["2026-01-02"].1;
    assert_eq!(
        day.text,
        format!("- 見 [[n:{id}#^64f0a1b212344abc]] 與 [[n:{id}]] ((x))")
    );
    assert_eq!(day.created_ms % 86_400_000, 0);
    assert!(all.keys().any(|title| title.starts_with("匯入報告")));

    // The same again changes nothing, and one step takes all of it back.
    let again = take(&mut desk, vec![file("pages/李 四.md", "- 經辦\n")]);
    assert_eq!((again.added, again.known, again.note), (0, 1, None));
    desk.undo().unwrap();
    assert!(notes(&desk).is_empty());
}

#[test]
fn a_page_of_obsidian() {
    let (mut desk, _) = desk();
    let page = "---\ntitle: 會議\ntags:\n  - 部門/會議\n  - \"重要\"\naliases: [週會, 例會]\ndate: 2026-01-03\n\
status: 進行\n---\n# 會議\n\n> [!note] 注意\n\n1. 一\n   - 二 ^ab1\n- [ ] 交件 📅 2026-02-01\n- [x] 好了 ✅ 2026-01-02\n\
[[檔案/乙#^ab1|乙案]] ![[圖.png]] [網站](https://a.example/x_(1)) [乙](乙.md) #3 ==亮==\n***\n甲\n===\n~~~\n```\n~~~\n";
    let files = vec![
        file("會議紀錄.md", page),
        file("檔案/乙.md", "乙的內容 ^ab1\n"),
    ];
    let report = take(&mut desk, files);
    assert_eq!((report.added, report.left), (2, 1));
    let (all, tags) = (notes(&desk), tags(&desk));
    let other = all["乙"].0;
    let note = &all["會議"].1;
    let want = format!(
        "status: 進行\n\n> \\[!note\\] 注意\n\n1. 一\n  - 二 ^ab1\n- [ ] 交件 due:2026-02-01\n\
- [x] 好了 done:2026-01-02\n乙案（[[n:{other}#^ab1]]） （圖片： 圖.png） 網站（https://a.example/x_(1)） \
[[n:{other}]] #3 ==亮==\n---\n# 甲\n````\n```\n````"
    );
    assert_eq!(note.text, want);
    assert_eq!(note.aliases, ["週會", "例會", "會議紀錄"]);
    assert_eq!(note.tags, [tags["部門/會議"], tags["重要"]]);
    assert_eq!(note.created_ms, 1_767_398_400_000);
}

#[test]
fn what_is_not_known_stays_as_it_is() {
    let shown = |text: &str| {
        let text = Document::parse(one(text)).unwrap();
        text.visible_text().text
    };
    let id = "0123456789abcdef0123456789abcdef";
    for text in [
        "a:: b".to_string(),
        format!("[[n:{id}]] @[n:{id}] #[t:{id}] ![圖](a:{id})x"),
        "[[沒有這頁]] C# 5 * 3 ~ `` ` ``".into(),
        "due:2026-01-01 <b>x</b> &amp; 1\\. 2".into(),
        "未完的 `碼 與 [連結](".into(),
    ] {
        let document = Document::parse(one(&text)).unwrap();
        assert!(document.lines()[0].inlines.iter().all(|inline| !matches!(
            inline.kind,
            InlineKind::Note { .. }
                | InlineKind::Person(_)
                | InlineKind::Tag(_)
                | InlineKind::Attachment { .. }
        )));
        assert!(document.lines()[0].fields().is_empty());
    }
    assert_eq!(
        shown("due:2026-01-01 1\\. [[沒有]]"),
        "due:2026-01-01 1. [[沒有]]"
    );
}

/// The files as the program itself writes them.
fn kept(desk: &TeamDesk, format: ArchiveFormat) -> Vec<u8> {
    let mut names = Names::new();
    for (id, object) in desk.vaults().objects() {
        match object {
            Object::Note(note) => names.insert(id, note.title.clone()),
            Object::Tag { name } => names.insert(id, name.clone()),
            _ => None,
        };
    }
    let all = desk.vaults().objects();
    let all = all.filter_map(|(id, object)| match object {
        Object::Note(note) => Some(Kept {
            id,
            home: Home::Mine,
            note,
            title: note.title.clone(),
            kind: "一般".into(),
            changed_ms: 9,
        }),
        _ => None,
    });
    write_archive(&all.collect::<Vec<_>>(), &names, format).unwrap()
}

const OWN: &str = "# 甲\n\n段落 **粗** *斜* ~~刪~~ `a<b` \\[x\\] a_b_c\n  縮排\n- 甲 & 乙\n  - 內層 ^k1\n1. 第一\n\
- [!decision] 用甲案 replaces:^k1 ^k2\n- [!risk] 延誤\n- [!milestone] 上線 on:2026-03-01\n> 引用\n| 名 | 值 |\n|---|---|\n\n---\n\
````\n```\n  let x = 1;\n````\n[文字](https://a.example) TODO _x_ title:: b\n";

/// A desk with notes that use all there is.
fn full() -> TeamDesk {
    let (mut desk, _) = desk();
    let tag = |desk: &mut TeamDesk, name: &str| {
        let text = format!("#[[{name}]]");
        take(desk, vec![file(&format!("{name}.md"), text)]);
        tags(desk)[name]
    };
    let (easy, hard) = (tag(&mut desk, "報告"), tag(&mut desk, "年 度"));
    let first = write(&mut desk, "甲", OWN);
    write(&mut desk, "甲", "另一則");
    let text = format!(
        "- [ ] 寫 #[t:{easy}] 與#[t:{hard}]後 due:2026-01-05 limit:2026-02 proj:[n:{first}] rep:monthly ^t1\n\
- [x] 完 [[n:{first}#^k1]] done:2026-01-04\n尾"
    );
    write(&mut desk, "乙：<一>/二", &text);
    desk
}

#[test]
fn json_comes_back_as_it_was() {
    let desk = full();
    let packed = kept(&desk, ArchiveFormat::Json);
    let (mut new, _) = common::desk();
    let count = notes_by_id(&desk).len();
    let report = take(&mut new, vec![file("a.json", &packed)]);
    assert_eq!((report.added, report.failed.len()), (count, 0));
    for (id, was) in notes_by_id(&desk) {
        let is = &notes_by_id(&new)[&id];
        let same = |text: &str, desk: &TeamDesk| {
            let names = tags(desk).into_iter();
            names.fold(text.to_string(), |text, (name, id)| {
                text.replace(&id.to_string(), &name)
            })
        };
        assert_eq!(same(&is.text, &new), same(&was.text, &desk));
        assert_eq!((&is.title, is.created_ms), (&was.title, was.created_ms));
        assert_eq!((&is.kind, &is.origin), (&was.kind, &was.origin));
    }
    assert_eq!(take(&mut new, vec![file("a.json", &packed)]).known, count);
    // Nor does it come twice into the vault it is from.
    let mut desk = desk;
    assert_eq!(take(&mut desk, vec![file("a.json", packed)]).added, 0);
}

fn notes_by_id(desk: &TeamDesk) -> BTreeMap<Id, Note> {
    let all = desk.vaults().objects();
    let notes = all.filter_map(|(id, object)| match object {
        Object::Note(note) => Some((id, (**note).clone())),
        _ => None,
    });
    notes.collect()
}

#[test]
fn markdown_comes_back_as_it_was() {
    let desk = full();
    let packed = kept(&desk, ArchiveFormat::Markdown);
    let (mut new, _) = common::desk();
    let report = take(&mut new, vec![file("a.zip", packed)]);
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    let now = notes_by_id(&new);
    let (old_tags, new_tags) = (tags(&desk), tags(&new));
    for (id, was) in notes_by_id(&desk) {
        let is = &now[&id];
        let text = old_tags.iter().fold(was.text.clone(), |text, (name, id)| {
            text.replace(&id.to_string(), &new_tags[name].to_string())
        });
        let seen = |text: &str| {
            let text = Document::parse(text.into()).unwrap();
            let fields: Vec<_> = text
                .lines()
                .iter()
                .map(|line| line.fields().clone())
                .collect();
            let kinds: Vec<_> = text.lines().iter().map(|line| line.kind).collect();
            let marks: Vec<_> = text
                .lines()
                .iter()
                .flat_map(|line| line.inlines.iter().map(|inline| inline.kind.clone()))
                .filter(|kind| matches!(kind, InlineKind::Note { .. } | InlineKind::Tag(_)))
                .collect();
            let shown = text.visible_text().text;
            (shown, fields, kinds, marks)
        };
        assert_eq!(seen(&is.text), seen(&text), "{}", was.title);
        assert_eq!((&is.title, &is.aliases), (&was.title, &was.aliases));
        assert_eq!(is.created_ms / 1000, was.created_ms / 1000);
    }
}

#[test]
fn text_in_any_encoding() {
    let (mut desk, _) = desk();
    let wide: Vec<u8> = "中\r\n文"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let files = vec![
        file("a.txt", [&[0xff, 0xfe], wide.as_slice()].concat()),
        file("b.txt", "\u{feff}- 不是清單\r\n# 也不是"),
        file("c.txt", [0xa4, 0xa4]),
        file("d.txt", [0xa4]),
        file("e.txt", [1, 0, 2]),
        file("f.docx", "x"),
        file("g.json", "{}"),
        file("h.zip", "PK"),
    ];
    let big5 = |bytes: &[u8]| (bytes == [0xa4, 0xa4]).then(|| "中".to_string());
    let report = desk.import(files, &big5).unwrap();
    assert_eq!((report.added, report.failed.len()), (3, 5));
    let all = notes(&desk);
    assert_eq!(all["a"].1.text, "中\n文");
    assert_eq!(all["b"].1.text, "\\- 不是清單\n\\# 也不是");
    assert_eq!(all["c"].1.text, "中");
    let told = all.iter().find(|(title, _)| title.starts_with("匯入報告"));
    assert!(told.unwrap().1 .1.text.contains("- f.docx：還不能匯入"));
}

#[test]
fn packed_files_have_a_limit() {
    let packed = pack(&[("一.md", b"a"), ("二.md", b"b")]);
    let room = |files, bytes| Room { files, bytes };
    assert_eq!(unpack_any(&packed, &room(2, 2)).unwrap()[0].0, "一.md");
    assert!(unpack_any(&packed, &room(1, 2)).is_none());
    assert!(unpack_any(&packed, &room(2, 1)).is_none());
}

/// Whatever a file holds, no person and no attachment comes from it, and links and tags
/// lead only to what is there.
#[test]
fn any_text_is_taken_safely() {
    const PIECES: [&str; 62] = [
        "\n",
        "\n",
        "\n",
        " ",
        "  ",
        "\t",
        "- ",
        "* ",
        "1. ",
        "# ",
        "> ",
        "|",
        "`",
        "```",
        "~~~",
        "~~",
        "*",
        "**",
        "_",
        "__",
        "[",
        "]",
        "[[",
        "]]",
        "(",
        ")",
        "((",
        "))",
        "!",
        "#",
        "\\",
        "^",
        "^a1",
        "@[n:",
        "#[t:",
        "[[n:",
        "(a:",
        "0123456789abcdef0123456789abcdef",
        ":",
        "::",
        "due:",
        "by:",
        "proj:",
        "2026-01-05",
        "done:",
        "TODO ",
        "DONE ",
        "[ ] ",
        "[x] ",
        "[!decision] ",
        "id::",
        "---",
        "===",
        "頁",
        "頁|名",
        "字 ",
        "a",
        "📅 ",
        "\u{fe0f}",
        "id: ",
        "\"",
        "replaces:^a1",
    ];
    let rounds = std::env::var("FASTNOTES_ROUNDS").ok();
    let rounds: u64 = rounds.map_or(400, |rounds| rounds.parse().unwrap());
    for seed in 0..rounds {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut next = |most: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 20) as usize % most
        };
        let mut text = String::new();
        if next(2) == 0 {
            text.push_str("---\nid: 0123456789abcdef0123456789abcdef\n---\n\n");
        }
        for _ in 0..next(60) {
            text.push_str(PIECES[next(PIECES.len())]);
        }
        let (mut desk, _) = desk();
        let report = take(&mut desk, vec![file("頁.md", &text)]);
        assert_eq!(report.added, 1, "{text:?} {report:?}");
        for (_, note) in notes_by_id(&desk) {
            let document = Document::parse(note.text.clone()).unwrap();
            for line in document.lines() {
                let fields = line.fields();
                assert!(fields.by.is_none() && fields.assignee.is_none(), "{text:?}");
                for link in [fields.project, fields.focus].into_iter().flatten() {
                    assert!(desk.vaults().object(link).is_some(), "{text:?}");
                }
                for inline in &line.inlines {
                    match &inline.kind {
                        InlineKind::Person(_) | InlineKind::Attachment { .. } => {
                            panic!("{text:?} {:?}", note.text)
                        }
                        InlineKind::Note { id, .. } | InlineKind::Tag(id) => {
                            assert!(desk.vaults().object(*id).is_some(), "{text:?}");
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

#[test]
fn a_team_does_not_get_what_is_taken_in() {
    let mut desk = team_desk();
    take(&mut desk, vec![file("頁.md", "a")]);
    let id = notes(&desk)["頁"].0;
    assert_eq!(desk.vaults().home(id), Some(Home::Mine));
}

#[test]
fn folders_are_read_whole_and_lead_nowhere_else() {
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("import-gather");
    let _ = std::fs::remove_dir_all(&root);
    let put = |name: &str, content: &str| {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };
    put("圖/pages/甲.md", "- 甲");
    put("圖/logseq/config.edn", "{}");
    put("圖/logseq/bak/甲.md", "- 舊");
    put("圖/.git/x.md", "x");
    put("圖/assets/a.png", "png");
    put("外/密.md", "外面");
    put("單.txt", "單");
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("外"), root.join("圖/link")).unwrap();
    let files = gather(&[root.join("圖"), root.join("單.txt"), root.join("沒有.md")]);
    let read = |file: &Source| match &file.bytes {
        Ok(bytes) => (file.name.clone(), bytes.len()),
        Err(_) => (file.name.clone(), 999),
    };
    let mut read: Vec<_> = files.iter().map(read).collect();
    read.retain(|(name, _)| name != "圖/link");
    let want = [
        ("圖/assets/a.png", 0),
        ("圖/logseq/config.edn", 0),
        ("圖/pages/甲.md", 5),
        ("單.txt", 3),
        ("沒有.md", 999),
    ];
    assert_eq!(read, want.map(|(name, len)| (name.to_string(), len)));
    let (mut desk, _) = desk();
    let report = take(&mut desk, files);
    assert_eq!((report.added, report.left), (2, 1));
    assert!(notes(&desk).contains_key("甲"));
}
