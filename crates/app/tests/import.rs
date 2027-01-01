//! Notes from files of other programs.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use common::{desk, team_desk, write, TeamDesk, NOW};
use fastnotes_app::export::{pack, unpack_any, write_archive, ArchiveFormat, Attached, Kept, Room};
use fastnotes_app::files::mark;
use fastnotes_app::import::{gather, unpacked, Report, Source};
use fastnotes_app::paragraph::Names;
use fastnotes_app::vaults::Home;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Document, Inline, InlineKind, LineKind, State};
use fastnotes_note::{Note, Object, Origin};
use zeroize::Zeroizing;

fn file(name: &str, text: impl AsRef<[u8]>) -> Source {
    Source {
        name: name.into(),
        chosen: None,
        changed_ms: Some(5),
        bytes: Ok(text.as_ref().to_vec()),
    }
}

fn take(desk: &mut TeamDesk, files: Vec<Source>) -> Report {
    desk.import(unpacked(files), &|_| None).unwrap()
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
    write_archive(&all.collect::<Vec<_>>(), &names, &Attached::new(), format).unwrap()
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
    let (now, ids) = (notes_by_id(&new), new_ids(&new));
    for (id, was) in notes_by_id(&desk) {
        let is = &now[&ids[&id]];
        let was = Note {
            text: moved(&was.text, &ids),
            ..was
        };
        let same = |text: &str, desk: &TeamDesk| {
            let names = tags(desk).into_iter();
            names.fold(text.to_string(), |text, (name, id)| {
                text.replace(&id.to_string(), &name)
            })
        };
        // What means nothing may have a sign before it now.
        let bare = |text: String| text.replace('\\', "");
        assert_eq!(bare(same(&is.text, &new)), bare(same(&was.text, &desk)));
        assert_eq!((&is.title, is.created_ms), (&was.title, was.created_ms));
        assert_eq!((&is.kind, is.origin), (&was.kind, Origin::Imported));
    }
    assert_eq!(take(&mut new, vec![file("a.json", &packed)]).known, count);
    // Nor does it come twice into the vault it is from.
    let mut desk = desk;
    assert_eq!(take(&mut desk, vec![file("a.json", packed)]).added, 0);
}

/// What the notes of a file are here, as each says what it was there.
fn new_ids(desk: &TeamDesk) -> HashMap<Id, Id> {
    let notes = notes_by_id(desk).into_iter();
    notes
        .filter_map(|(id, note)| Some((Id::parse(&note.origin_note)?, id)))
        .collect()
}

fn moved(text: &str, ids: &HashMap<Id, Id>) -> String {
    ids.iter().fold(text.to_string(), |text, (old, new)| {
        text.replace(&old.to_string(), &new.to_string())
    })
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
    let (now, ids) = (notes_by_id(&new), new_ids(&new));
    let (old_tags, new_tags) = (tags(&desk), tags(&new));
    for (id, was) in notes_by_id(&desk) {
        let is = &now[&ids[&id]];
        let text = old_tags
            .iter()
            .fold(moved(&was.text, &ids), |text, (name, id)| {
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
    let report = desk.import(unpacked(files), &big5).unwrap();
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
    assert_eq!(unpack_any(&packed, &mut room(2, 2)).unwrap()[0].0, "一.md");
    assert!(unpack_any(&packed, &mut room(1, 2)).is_none());
    assert!(unpack_any(&packed, &mut room(2, 1)).is_none());
}

/// Whatever a file holds, no person comes from it, and links, tags and files are only
/// those that are there.
#[test]
fn any_text_is_taken_safely() {
    /// The id in the JSON.
    const OTHER: &str = "0123456789abcdef0123456789abcde0";
    const PIECES: [&str; 69] = [
        OTHER,
        "a.png",
        "](a.png)",
        "![",
        "](<附件/a.png>)",
        "- [!log] ",
        "pct:100 ",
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
        // The same as the program's own file, where marks are written another way.
        let json = serde_json::json!({
            "format": "fastnotes", "version": 1, "names": {OTHER: "頁"},
            "notes": [{
                "id": OTHER, "title": "自", "text": text, "kind": {"is": "plain"}, "tags": [],
                "aliases": [], "origin": "written", "created_ms": 1,
            }],
        });
        let files = vec![
            file("頁.md", &text),
            file("a.png", "png"),
            file("a.json", json.to_string()),
        ];
        let report = take(&mut desk, files);
        // Lists may be too deep to be a note at all.
        let bad = Document::parse(text.clone()).is_err();
        assert!(
            report.added == 2 || (bad && report.added == 1),
            "{text:?} {report:?}"
        );
        for (_, note) in notes_by_id(&desk) {
            let document = Document::parse(note.text.clone()).unwrap();
            for line in document.lines() {
                let fields = line.fields();
                let log =
                    matches!(line.kind, LineKind::ListItem(item) if item.state == Some(State::Log));
                assert!(!log, "{text:?}");
                assert!(fields.by.is_none() && fields.assignee.is_none(), "{text:?}");
                for link in [fields.project, fields.focus].into_iter().flatten() {
                    assert!(desk.vaults().object(link).is_some(), "{text:?}");
                }
                for inline in &line.inlines {
                    match &inline.kind {
                        InlineKind::Person(_) => panic!("{text:?} {:?}", note.text),
                        InlineKind::Attachment { id, .. } => {
                            assert!(note.files.iter().any(|file| file.id == *id), "{text:?}");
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
    put("圖/assets/b (1).png", "shown");
    put("圖/pages/乙.md", "![](../assets/b%20%281%29.png)");
    put("外/密.md", "外面");
    put("單.txt", "單");
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("外"), root.join("圖/link")).unwrap();
    let files = gather(&[root.join("圖"), root.join("單.txt"), root.join("沒有.md")]);
    let read = |file: &Source| match &file.bytes {
        Ok(bytes) => (file.name.to_string(), bytes.len()),
        Err(_) => (file.name.to_string(), 999),
    };
    let mut read: Vec<_> = files.iter().map(read).collect();
    read.retain(|(name, _)| name != "圖/link");
    let want = [
        // Only a file that a note names is read.
        ("圖/assets/a.png", 0),
        ("圖/assets/b (1).png", 5),
        ("圖/logseq/config.edn", 0),
        ("圖/pages/乙.md", 30),
        ("圖/pages/甲.md", 5),
        ("單.txt", 3),
        ("沒有.md", 999),
    ];
    assert_eq!(read, want.map(|(name, len)| (name.to_string(), len)));
    let (mut desk, _) = desk();
    let report = take(&mut desk, files);
    assert_eq!((report.added, report.left), (3, 1));
    assert_eq!(notes(&desk)["乙"].1.files.len(), 1);
}

#[test]
fn pictures_and_files_come_with_the_notes() {
    let (mut desk, _) = desk();
    let logseq = "- ![圖](../assets/a%20(1).png) [規格](<../assets/規 格.pdf> \"字\")\n- 又 ![](../assets/a%20(1).png)\n";
    let obsidian = "![[a (1).png|300]] [[規 格.pdf#page=2]] ![[沒有.png]] ![](https://a.example/a.png) ![x](../../../a.png)\n";
    let files = vec![
        file("圖/pages/甲.md", logseq),
        file("圖/assets/a (1).png", "one"),
        file("圖/assets/規 格.pdf", "two"),
        file("庫/深/乙.md", obsidian),
        file("庫/a (1).png", "three"),
        file("庫/沒用到.png", "four"),
        file("庫/空.png", ""),
    ];
    let report = take(&mut desk, files);
    assert_eq!((report.added, report.failed.len()), (2, 0));
    // One is not there, one leads out of all, three are not in a note.
    assert_eq!(report.left, 5);
    let all = notes(&desk);
    let one = &all["甲"].1;
    let [picture, paper] = one.files.as_slice() else {
        panic!("{:?}", one.files)
    };
    assert_eq!((picture.name.as_str(), paper.len), ("a (1).png", 3));
    let told = |label: &str, file: &fastnotes_note::File| {
        let mut text = mark(file);
        let from = text.find('[').unwrap() + 1;
        text.replace_range(from..text.find("](").unwrap(), label);
        text
    };
    let want = format!(
        "- {} {}\n- 又 {}",
        told("圖", picture),
        told("規格", paper),
        mark(picture)
    );
    assert_eq!(one.text, want);
    // By its last name alone, as Obsidian does; the first of that name.
    let other = &all["乙"].1;
    assert_eq!(other.files, one.files);
    assert!(other
        .text
        .starts_with(&format!("{} {}", mark(picture), mark(paper))));
    assert!(other.text.contains("（圖片：x ../../../a.png）") || other.text.contains("（圖片：x"));
    let picture = picture.clone();
    desk.open(all["甲"].0).unwrap();
    assert_eq!(*desk.read_file(picture.id).unwrap(), b"one");
}

#[test]
fn files_go_out_and_come_back_with_the_notes() {
    let (mut desk, _) = desk();
    let long = vec![7; 100_000];
    let page = "![圖 \\[1\\]](a.png) 與 ![](b/a.png) 和 [約](約.pdf)";
    let files = vec![
        file("甲.md", page),
        file("a.png", &long),
        file("b/a.png", "two"),
        file("約.pdf", "three"),
    ];
    assert_eq!(take(&mut desk, files).left, 0);
    let was = notes(&desk)["甲"].1.clone();
    assert_eq!(was.files.len(), 3);
    let archive = desk.archive(ArchiveFormat::Markdown).unwrap();
    assert_eq!((archive.sensitive, archive.lost), (0, 0));
    let mut room = Room {
        files: 9,
        bytes: 1 << 20,
    };
    let inner = unpack_any(&archive.content, &mut room).unwrap();
    let names: Vec<&str> = inner.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        ["甲.md", "附件/a 2.png", "附件/a.png", "附件/約.pdf"]
    );

    let (mut new, _) = common::desk();
    let report = take(&mut new, vec![file("x.zip", &archive.content)]);
    assert_eq!((report.added, report.left, report.note), (1, 0, None));
    let (id, is) = notes(&new)["甲"].clone();
    let ids: HashMap<Id, Id> = was
        .files
        .iter()
        .map(|f| f.id)
        .zip(is.files.iter().map(|f| f.id))
        .collect();
    assert_eq!(is.text.replace("a 2.png", "a.png"), moved(&was.text, &ids));
    new.open(id).unwrap();
    assert_eq!(*new.read_file(is.files[0].id).unwrap(), long);

    // Without them, and in the other format, only the names are there.
    let md = inner.into_iter().next().unwrap().1;
    let (mut new, _) = common::desk();
    assert_eq!(take(&mut new, vec![file("甲.md", md)]).left, 3);
    let want = "（附件：圖 \\[1\\]） 與 （附件：a.png） 和 （附件：約）";
    assert_eq!(notes(&new)["甲"].1.text, want);
    let json = desk.archive(ArchiveFormat::Json).unwrap().content;
    let (mut new, _) = common::desk();
    assert_eq!(take(&mut new, vec![file("a.json", json)]).left, 3);
    assert_eq!(notes(&new)["甲"].1.text, want);
}

#[test]
fn an_archive_keeps_text_files_and_literal_percent_signs_as_attachments() {
    let (mut original, _) = desk();
    let data = [
        ("說明.txt", "first"),
        ("範例.md", "# second"),
        ("文件.markdown", "third"),
        ("資料.json", r#"{"value":4}"#),
        ("a b.png", "space"),
        ("a%20b.png", "percent"),
    ];
    let picked: Vec<_> = data
        .iter()
        .map(|&(name, text)| (name.to_string(), Zeroizing::new(text.as_bytes().to_vec())))
        .collect();
    original.begin(Home::Mine).unwrap();
    let attached = original.attach(&picked).unwrap();
    let marks: Vec<_> = attached.iter().map(mark).collect();
    let text = format!("原文\n{}\n結尾", marks.join("\n"));
    let now = Instant::now();
    original.touched(now);
    // This page sorts after its attachments in the ZIP.
    original.save("龍", &text, now).unwrap();
    let archive = original.archive(ArchiveFormat::Markdown).unwrap();
    assert_eq!(archive.lost, 0);

    let (mut new, _) = desk();
    let report = take(&mut new, vec![file("匯出.ZIP", archive.content)]);
    assert_eq!(report.added, 1);
    assert!(report.failed.is_empty(), "{report:?}");
    assert_eq!((report.left, report.note), (0, None));
    let all = notes(&new);
    assert_eq!(all.len(), 1);
    let (id, note) = &all["龍"];
    assert_eq!(note.files.len(), data.len());
    new.open(*id).unwrap();
    let mut ids = HashMap::new();
    for ((old, new_file), (name, bytes)) in attached.iter().zip(&note.files).zip(data) {
        assert_eq!(new_file.name, name);
        assert_eq!(*new.read_file(new_file.id).unwrap(), bytes.as_bytes());
        ids.insert(old.id, new_file.id);
    }
    assert_eq!(note.text, moved(&text, &ids));
}

#[test]
fn ordinary_folders_and_other_archives_can_have_notes_under_attachments() {
    let packed = pack(&[
        ("page.md", "![a](<附件/a%20b.png>)".as_bytes()),
        ("附件/a b.png", b"space"),
        ("附件/other.md", b"other"),
    ]);
    let (mut new, _) = desk();
    let files = vec![
        file("book.zip", packed),
        file("folder/附件/readme.txt", "plain"),
    ];
    let report = take(&mut new, files);
    assert_eq!((report.added, report.note), (3, None));
    let all = notes(&new);
    assert_eq!(all["page"].1.files[0].name, "a b.png");
    assert_eq!(all["other"].1.text, "other");
    assert_eq!(all["readme"].1.text, "plain");
}

/// A file can say that this program wrote it, so nothing in it is believed.
#[test]
fn a_file_that_claims_to_be_our_own_gets_no_rights() {
    let (mut desk, _) = desk();
    let me = "0123456789abcdef0123456789abcdef";
    let text = format!(
        "- [ ] 交 @[n:{me}] due:2026-01-05 ^a\n  - [!log] 好 k:note pct:100 by:[n:{me}] ^b\n見 [[n:{me}]]"
    );
    let json = serde_json::json!({
        "format": "fastnotes", "version": 1, "names": {me: "我"},
        "notes": [{
            "id": me, "title": "自", "text": text, "kind": {"is": "person", "name": "我"},
            "tags": [], "aliases": [], "origin": "generated", "created_ms": 1,
            "sensitive": true,
        }],
    });
    let report = take(&mut desk, vec![file("a.json", json.to_string())]);
    assert_eq!(report.added, 1);
    let (id, note) = &notes(&desk)["自"];
    assert_ne!(id.to_string(), me);
    assert_eq!(
        note.text,
        format!(
            "- [ ] 交 @我 due:2026-01-05 ^a\n  - \\[!log\\] 好 k\\:note pct\\:100 by\\:[[n:{id}]] ^b\n見 [[n:{id}]]"
        )
    );
    assert!(note.sensitive);
    assert_eq!(note.origin, Origin::Generated);
}

#[test]
fn the_same_file_twice_is_one() {
    let (mut desk, _) = desk();
    let report = take(
        &mut desk,
        vec![file("甲.md", "a"), file("甲.md", "a"), file("甲.md", "b")],
    );
    assert_eq!((report.added, report.known), (2, 1));
}

/// A list where many names stand for the same bytes would take hours to unpack.
#[test]
fn packed_files_do_not_share_their_bytes() {
    // Of no use to pack, so it is as long as it was.
    let long: Vec<u8> = (0..70_000_u32)
        .map(|n| (n.wrapping_mul(0x9E37_79B9) >> 13) as u8)
        .collect();
    let mut packed = pack(&[("a", &long), ("b", b"")]);
    let room = || Room {
        files: 2,
        bytes: 1 << 20,
    };
    assert_eq!(unpack_any(&packed, &mut room()).unwrap()[0].1, long);
    let lists = (0..packed.len() - 4).filter(|at| packed[*at..].starts_with(b"PK\x01\x02"));
    let lists: Vec<usize> = lists.collect();
    // All but the name.
    packed.copy_within(lists[0]..lists[0] + 46, lists[1]);
    assert!(unpack_any(&packed, &mut room()).is_none());
}

/// A page with far more lines than a note may have is not read at all.
#[test]
fn a_file_with_far_too_many_lines_is_refused_at_once() {
    let (mut desk, _) = desk();
    let files = vec![
        file("a.md", "a\n".repeat(40_002)),
        file("b.txt", "a\r".repeat(40_002)),
        file("c.md", "a"),
    ];
    let report = take(&mut desk, files);
    let failed = [("a.md".into(), "行數太多"), ("b.txt".into(), "行數太多")];
    assert_eq!((report.added, report.failed.as_slice()), (1, &failed[..]));
}

fn json(notes: &[(&str, &str, u64, &str)]) -> Source {
    let notes: Vec<_> = notes
        .iter()
        .enumerate()
        .map(|(at, (title, text, created, origin))| {
            serde_json::json!({
                "id": format!("{:032x}", at + 1), "title": title, "text": text,
                "kind": {"is": "plain"}, "tags": [], "aliases": [], "origin": origin,
                "created_ms": created,
            })
        })
        .collect();
    let whole =
        serde_json::json!({"format": "fastnotes", "version": 1, "names": {}, "notes": notes});
    file("a.json", whole.to_string())
}

#[test]
fn a_text_in_json_that_is_too_long_is_not_taken_apart() {
    let mark = "[x](a:0123456789abcdef0123456789abcdef)\n";
    let person = "@[n:0123456789abcdef0123456789abcdef]\r";
    for text in [
        format!("{mark}{}", "a\n".repeat(40_002)),
        format!("{mark}{}", "a".repeat(4 << 20)),
        person.repeat(40_002),
    ] {
        let (mut desk, _) = desk();
        let files = vec![json(&[
            ("大", &text, 1, "written"),
            ("小", "b", 1, "written"),
        ])];
        let report = take(&mut desk, files);
        assert_eq!((report.added, report.failed.len(), report.left), (1, 1, 0));
        assert!(notes(&desk).contains_key("小"));
    }
}

#[test]
fn json_cannot_claim_to_be_from_later_or_from_a_locked_screen() {
    let (mut desk, _) = desk();
    take(&mut desk, vec![json(&[("自", "x", u64::MAX, "locked")])]);
    let note = notes(&desk).remove("自").unwrap().1;
    assert_eq!((note.origin, note.created_ms), (Origin::Imported, NOW));
}

/// The end of code must not be taken from a longer run that was only seen in part.
#[test]
fn backticks_far_away_do_not_end_code_too_early() {
    let id = "0123456789abcdef0123456789abcdef";
    let mut start = format!("@[n:{id}] [[n:{id}]] ");
    start.push_str(&"a".repeat(2046 - start.len()));
    let marks = format!("@[n:{id}] who:@[n:{id}] by:@[n:{id}] [x](a:{id}) due:2026-01-05");
    for head in [String::new(), format!("---\nid: {id}\n---\n\n")] {
        for begin in ["- [ ] ", ""] {
            let (mut desk, _) = desk();
            let text = format!("{head}{begin}`{start}```x {marks}``\n");
            assert_eq!(take(&mut desk, vec![file("頁.md", text)]).added, 1);
            let note = notes(&desk).remove("頁").unwrap().1;
            let document = Document::parse(note.text).unwrap();
            for line in document.lines() {
                let fields = line.fields();
                assert!(
                    fields.by.is_none() && fields.assignee.is_none(),
                    "{head}{begin}"
                );
                for inline in &line.inlines {
                    assert!(
                        !matches!(
                            inline.kind,
                            InlineKind::Person(_)
                                | InlineKind::Note { .. }
                                | InlineKind::Attachment { .. }
                        ),
                        "{head}{begin}: {:?}",
                        inline.kind
                    );
                }
            }
        }
    }
}

#[test]
fn a_day_of_finishing_on_an_open_task_stays_as_words() {
    for done in ["done:2026-01-05", "✅ 2026-01-05"] {
        let text = one(&format!("- [ ] 甲 {done} due:2026-02-01"));
        assert_eq!(text, "- [ ] 甲 完成：2026-01-05 due:2026-02-01");
    }
}

#[test]
fn tags_of_a_note_that_is_not_taken_are_not_made() {
    let (mut desk, _) = desk();
    let long = format!(
        "---\ntags: [屬性]\n---\n#內文 #[[另一個]]\n{}",
        "a\n".repeat(25_000)
    );
    let report = take(&mut desk, vec![file("長.md", long), file("好.md", "#留下")]);
    assert_eq!((report.added, report.failed.len()), (1, 1));
    let made: Vec<String> = tags(&desk).into_keys().collect();
    assert_eq!(made, ["留下"]);
}

#[test]
fn one_import_makes_only_so_many_tags() {
    let (mut desk, _) = desk();
    let mut text = String::new();
    for at in 0..5_010 {
        text.push_str(&format!("#t{at} "));
        if at % 50 == 49 {
            text.push('\n');
        }
    }
    let last = "---\ntags: [t0, 多的]\n---\n#[[又 多]] #t1 #t5000";
    let report = take(&mut desk, vec![file("甲.md", text), file("乙.md", last)]);
    assert_eq!((report.added, tags(&desk).len()), (2, 5_000));
    // Ten of the first, and two that only the second has.
    assert_eq!(report.untagged, 12);
    let all = notes(&desk);
    assert!(all["甲"].1.text.contains("#t5009"));
    let second = &all["乙"].1;
    assert!(second.text.contains("又 多") && second.text.contains("#t5000"));
    // Only the one that there was is a mark.
    assert_eq!(second.text.matches("#[t:").count(), 1, "{}", second.text);
    assert_eq!(second.tags.len(), 1);
    let told = all.iter().find(|(title, _)| title.starts_with("匯入報告"));
    assert!(told
        .unwrap()
        .1
         .1
        .text
        .contains("標籤太多，有 12 個沒有建立"));
}

#[test]
fn a_report_of_many_long_names_is_not_too_long_to_store() {
    let (mut desk, _) = desk();
    let mut files = vec![file("好.md", "a")];
    files.extend((0..5_000).map(|at| file(&format!("{}{at}.md", "長".repeat(300)), [0])));
    let report = take(&mut desk, files);
    assert_eq!((report.added, report.failed.len()), (1, 5_000));
    let all = notes(&desk);
    assert!(all.contains_key("好"));
    let told = all.iter().find(|(title, _)| title.starts_with("匯入報告"));
    let text = &told.unwrap().1 .1.text;
    assert!(text.len() < (1 << 20) + 1024, "{}", text.len());
    assert!(text.contains(&format!("- {}…：", "長".repeat(200))));
    assert!(!text.contains(&"長".repeat(201)));
    let named = text.lines().filter(|line| line.ends_with("UTF-8")).count();
    assert!(text.contains(&format!("- 還有 {} 個", 5_000 - named)));
}

/// Long lines with code in them, so that runs of backticks lie across where the end of one
/// is looked for no further.
#[test]
fn any_long_line_of_code_is_taken_safely() {
    const ID: &str = "0123456789abcdef0123456789abcdef";
    for first in 1..4 {
        for filler in 2_040..2_050 {
            for second in 1..4 {
                for end in 1..4 {
                    let (open, run) = ("`".repeat(first), "`".repeat(second));
                    let text = format!(
                        "{open}{}{run}x @[n:{ID}] by:@[n:{ID}]{}",
                        "a".repeat(filler),
                        "`".repeat(end)
                    );
                    let (mut desk, _) = desk();
                    take(&mut desk, vec![file("頁.md", text)]);
                    let note = notes(&desk).remove("頁").unwrap().1;
                    let document = Document::parse(note.text).unwrap();
                    for line in document.lines() {
                        assert!(line.fields().by.is_none());
                        let person = |i: &Inline| matches!(i.kind, InlineKind::Person(_));
                        let found = line.inlines.iter().any(person);
                        assert!(!found, "{first} {filler} {second} {end}");
                    }
                }
            }
        }
    }
}

#[test]
fn names_that_would_make_a_small_file_huge_are_refused() {
    let tag = "0123456789abcdef0123456789abcdef";
    let marks = format!("#[t:{tag}]\n").repeat(1_000);
    let notes: Vec<_> = (0..200)
        .map(|at| {
            serde_json::json!({
                "id": format!("{:032x}", at + 1), "title": format!("{at}"), "text": marks,
                "kind": {"is": "plain"}, "tags": [], "aliases": [], "origin": "written",
                "created_ms": 1,
            })
        })
        .collect();
    let whole = serde_json::json!({
        "format": "fastnotes", "version": 1, "names": {tag: "名".repeat(10_000)}, "notes": notes,
    });
    let (mut desk, _) = desk();
    let report = take(
        &mut desk,
        vec![file("a.json", whole.to_string()), file("b.md", "b")],
    );
    let failed = [("a.json".into(), "檔案太大，請分幾次匯出")];
    assert_eq!((report.added, report.failed.as_slice()), (1, &failed[..]));
}

const OLD: &str = "0123456789abcdef0123456789abcdef";

#[test]
fn a_line_that_begins_with_very_many_blanks_takes_little_time() {
    let text = format!(
        "---\nid: {OLD}\n---\n\n{}x {}\n",
        " ".repeat(3 << 20),
        "`a` ".repeat(3_900)
    );
    let (mut desk, _) = desk();
    let start = std::time::Instant::now();
    let report = take(&mut desk, vec![file("頁.md", text)]);
    assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
    assert_eq!(report.added, 1);
}

#[test]
fn a_changed_file_of_the_same_name_and_day_is_taken_too() {
    let (mut desk, _) = desk();
    take(&mut desk, vec![file("頁.md", "甲")]);
    let report = take(&mut desk, vec![file("頁.md", "乙")]);
    assert_eq!((report.added, report.known, report.changed), (1, 0, 1));
    assert!(report.note.is_some(), "the user is told");
    let again = take(&mut desk, vec![file("頁.md", "乙")]);
    assert_eq!((again.added, again.known, again.changed), (0, 1, 0));
}

#[test]
fn nothing_leads_to_a_note_that_is_not_taken() {
    let (mut desk, _) = desk();
    let block = "64f0a1b2-1234-4abc-9def-0123456789ab";
    let big = format!("- 甲\n  id:: {block}\n{}", "x\n".repeat(25_000));
    let files = vec![
        file("甲.md", format!("[[大]] [[大|那篇]] (({block})) [[乙]]")),
        file("乙.md", "- [ ] 事 proj:[[大]] ![](圖.png)"),
        file("大.md", format!("{big}![](圖.png) ![](另.png)")),
        file("圖.png", [1]),
        file("另.png", [2]),
    ];
    let report = take(&mut desk, files);
    assert_eq!((report.added, report.failed.len()), (2, 1));
    // The picture of the note that is not taken counts as not brought in.
    assert_eq!(report.left, 1);
    let all = notes(&desk);
    let shown = |title: &str| {
        let text = Document::parse(all[title].1.text.clone()).unwrap();
        text.visible_text().text
    };
    assert_eq!(
        shown("甲"),
        format!("[[大]] [[大|那篇]] (({block})) \u{fffc}")
    );
    assert!(shown("乙").contains("proj:[[大]]"), "{}", shown("乙"));
}

#[test]
fn a_tag_of_a_note_that_fails_only_later_is_not_made() {
    let (mut desk, _) = desk();
    // It fits only as long as the other can be led to.
    let long = "名".repeat(300);
    let line = format!("[[{long}]]\n");
    let files = vec![
        file("甲.md", format!("#孤 {}", line.repeat(4_620))),
        file(&format!("{long}.md"), "x\n".repeat(25_000)),
    ];
    let report = take(&mut desk, files);
    assert_eq!((report.added, report.failed.len()), (0, 2));
    assert!(tags(&desk).is_empty());
}

#[test]
fn an_address_elsewhere_is_no_link_to_a_note() {
    let (mut desk, _) = desk();
    let files = vec![
        file(
            "甲.md",
            "[遠](https://a.example/乙.md) [他](obsidian:乙.md)",
        ),
        file("乙.md", "x"),
    ];
    take(&mut desk, files);
    let text = &notes(&desk)["甲"].1.text;
    assert!(!text.contains("[[n:"), "{text}");
    assert!(text.contains("a.example/乙.md"));
}

#[test]
fn nothing_said_at_the_start_of_a_file_is_lost() {
    let text = one(
        "---\nn: [1, true, a]\nempty:\nnested:\n  k: v\nnone: []\nkind: 甲\nspace: 乙\n\
changed: 丙\ndate: someday\ntags:\n  - 好\n  sub: 丁\n---\n內文",
    );
    let shown = Document::parse(text).unwrap().visible_text().text;
    for kept in [
        "n: [1, true, a]",
        "nested:",
        "k: v",
        "none: []",
        "kind: 甲",
        "space: 乙",
        "changed: 丙",
        "date: someday",
        "sub: 丁",
        "好",
    ] {
        assert!(shown.contains(kept), "{kept}: {shown}");
    }
    assert!(!shown.contains("empty"));

    let (mut desk, _) = desk();
    take(
        &mut desk,
        vec![file("頁.md", "---\ntags: [1, \"a,b\", 'c,d']\n---\n")],
    );
    let tags = tags(&desk);
    for name in ["1", "a,b", "c,d"] {
        assert!(tags.contains_key(name), "{tags:?}");
    }

    let own = one(&format!("---\nkind: 甲\nid: {OLD}\n---\n\n內文\n"));
    assert_eq!(own, "內文");
}

#[test]
fn a_comma_within_a_link_does_not_divide_tags() {
    let (mut desk, _) = desk();
    take(
        &mut desk,
        vec![file("頁.md", "tags:: [[甲, 乙]], 丙\n\n- x")],
    );
    let tags = tags(&desk);
    assert_eq!(tags.len(), 2, "{tags:?}");
    assert!(tags.contains_key("甲, 乙") && tags.contains_key("丙"));
}

#[test]
fn notes_of_one_name_in_two_folders_are_not_mixed_up() {
    let (mut desk, _) = desk();
    let files = vec![
        file("v/a/乙.md", "甲的"),
        file("v/b/乙.md", "乙的"),
        file("v/b/丙.md", "[[乙]] [x](乙.md)"),
        file("v/丁.md", "[[b/乙]] [y](b/%E4%B9%99.md) [[c/乙]]"),
    ];
    take(&mut desk, files);
    let all = desk.vaults().objects();
    let second = all.filter_map(|(id, object)| match object {
        Object::Note(note) if note.text == "乙的" => Some(id),
        _ => None,
    });
    let second = second.collect::<Vec<_>>()[0];
    let link = format!("[[n:{second}]]");
    let all = notes(&desk);
    assert_eq!(all["丙"].1.text, format!("{link} {link}"));
    let from_top = &all["丁"].1.text;
    assert!(
        from_top.starts_with(&format!("{link} {link} ")),
        "{from_top}"
    );
    // Which one `c/乙` would be is not known.
    assert_eq!(from_top.matches("[[n:").count(), 2, "{from_top}");
}

#[test]
fn chosen_files_and_folders_of_one_name_stay_apart() {
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("import-same-names");
    let _ = std::fs::remove_dir_all(&root);
    let put = |name: &str, content: &str| {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };
    put("1/夾/甲.md", "![](圖.png)");
    put("1/夾/圖.png", "one");
    put("2/夾/乙.md", "![](圖.png)");
    put("2/夾/圖.png", "two!");
    put("1/.私.md", "hidden");
    put("1/舊.md.bak", "kept aside");
    let chosen = ["1/夾", "2/夾", "1/.私.md", "1/舊.md.bak"].map(|name| root.join(name));
    let files = gather(&chosen);
    assert!(files.iter().any(|file| &*file.name == "夾 (2)/圖.png"));
    let (mut desk, _) = desk();
    let report = take(&mut desk, files);
    assert_eq!((report.added, report.left), (4, 0));
    let all = notes(&desk);
    assert_eq!(all["甲"].1.files[0].len, 3);
    assert_eq!(all["乙"].1.files[0].len, 4);
    assert_eq!(all["舊"].1.text, "kept aside");
}

#[test]
fn days_of_logseq_that_cannot_be_the_day_of_a_task_stay_as_words() {
    let text = one(
        "- TODO 甲\n  SCHEDULED: <2026-01-05 Mon>\n  DEADLINE: <2026-01-09 Fri>\n\
- 乙\n  SCHEDULED: <2026-02-01 Sun>\n- TODO 丙\n  DEADLINE: <2026-03-01 Sun .+1w>\n",
    );
    let shown = Document::parse(text.clone()).unwrap().visible_text().text;
    assert!(text.contains("due:2026-01-09"), "{text}");
    for kept in ["排定：2026-01-05", "排定：2026-02-01", ".+1w"] {
        assert!(shown.contains(kept), "{kept}: {shown}");
    }
}

#[test]
fn a_journal_keeps_its_day_under_another_title() {
    let (mut desk, _) = desk();
    take(
        &mut desk,
        vec![file("journals/2026_01_02.md", "title:: 開會\n\n- x")],
    );
    let note = &notes(&desk)["開會"].1;
    assert_eq!(note.created_ms, 1_767_312_000_000);
    assert_eq!(note.aliases, ["2026-01-02"]);
}

#[test]
fn an_id_after_code_is_not_given_to_the_line_above() {
    let block = "64f0a1b2-1234-4abc-9def-0123456789ab";
    let text = one(&format!("- 上一行\n- ```\n  code\n  ```\n  id:: {block}\n"));
    assert!(text.starts_with("- 上一行\n"), "{text}");
}

#[test]
fn what_is_after_a_blank_in_an_address_is_not_lost() {
    let text = one("[甲](my notes.txt) [乙](https://a.example \"標題\")");
    let shown = Document::parse(text).unwrap().visible_text().text;
    assert_eq!(shown, "甲（my notes.txt） 乙（https://a.example）");
}

#[test]
fn a_log_without_an_end_is_words() {
    let text = one(
        "- 甲\n  :LOGBOOK:\n  要留\n  :LOGBOOK:\n  也留\n- 乙\n  :LOGBOOK:\n  CLOCK\n  :END:\n",
    );
    assert!(text.contains("要留") && text.contains("也留"), "{text}");
    assert!(!text.contains("CLOCK"));
}

#[test]
fn tags_beyond_what_a_note_may_have_are_told_of() {
    let (mut desk, _) = desk();
    let tags: Vec<String> = (0..5_003).map(|n| format!("t{n}")).collect();
    let text = format!("---\ntags: [{}]\n---\nx", tags.join(", "));
    let report = take(&mut desk, vec![file("頁.md", text)]);
    assert_eq!((report.added, report.cut), (1, 3));
    assert!(report.note.is_some());
}

#[test]
fn a_title_has_no_end_of_line() {
    let (mut desk, _) = desk();
    take(
        &mut desk,
        vec![file("頁.md", "---\ntitle: \"甲\\r乙\"\n---\nx")],
    );
    assert!(notes(&desk).contains_key("甲 乙"));
}

#[test]
fn what_another_program_would_fetch_is_not_left_live() {
    let (mut desk, _) = desk();
    let text = "<img src=//a.example/x> ![圖](http://a.example/y) `<i>` x <3\n\
```\n<b>\n```\n` 落單\n`<u>` <!-- c -->\n![[http://a.example/z]](w)";
    write(&mut desk, "網", text);
    let mut zip = kept(&desk, ArchiveFormat::Markdown);
    let mut room = Room {
        files: 9,
        bytes: 1 << 20,
    };
    let out = String::from_utf8(unpack_any(&zip, &mut room).unwrap().remove(0).1).unwrap();
    for kept in [
        "\\<img src=//a.example/x>",
        "!\\[圖](http://a.example/y)",
        "`\\<i>` x <3",
        "```\n\\<b>\n```",
        "` 落單\n`\\<u>` \\<!-- c -->",
        "!\\[[http://a.example/z]](w)",
    ] {
        assert!(out.contains(kept), "{kept}: {out}");
    }
    // It comes back as it was, but for what shows the same.
    let (mut other, _) = common::desk();
    take(&mut other, vec![file("x.zip", std::mem::take(&mut zip))]);
    let back = &notes(&other)["網"].1.text;
    assert!(back.starts_with("<img src=//a.example/x>"), "{back}");
    assert!(back.contains("`<u>` <!-- c -->"), "{back}");
}

/// The texts of notes written out as Markdown and taken in again.
fn back(texts: &[String]) -> Vec<String> {
    let (mut desk, _) = desk();
    let titles: Vec<String> = (0..texts.len()).map(|n| format!("n{n}")).collect();
    for (title, text) in titles.iter().zip(texts) {
        write(&mut desk, title, text);
    }
    let packed = kept(&desk, ArchiveFormat::Markdown);
    let (mut new, _) = common::desk();
    assert!(take(&mut new, vec![file("a.zip", packed)])
        .failed
        .is_empty());
    let all = notes(&new);
    titles
        .iter()
        .map(|title| all[title].1.text.clone())
        .collect()
}

#[test]
fn text_with_signs_that_the_export_escapes_comes_back_exactly() {
    let texts = [
        "落單 ` 一個",
        "\\<b 與 <b> 與 \\\\<b",
        "\\` 與 `` 與 ` a",
        "![x](u) 和 !\\[x\\](u)",
        "&lt;b &amp; &#96;",
        "`a|<b>` 與 ``` ` x",
        "```rust <b>\n<i> `\n ```\n```\n<u>",
        "````\nx\n````\n> ```\n> <b>\n> ```",
        "~~~\n<b>\n~~~\n```\n<i>",
        "- [ ] 事 ` due:2026-01-05 ^a1",
        "``` x\\\n<b>",
        "|a\\|",
        "  |縮排|\n\t---",
        "``a`>",
        "|`~||- ~|",
    ]
    .map(String::from);
    assert_eq!(back(&texts), texts);
}

#[test]
fn any_text_of_these_signs_comes_back() {
    let pieces = [
        "`",
        "```",
        "~",
        " ",
        "\t",
        "\u{a0}",
        "|",
        ">",
        "-",
        "\n",
        "<img src=x>",
        "\\",
        "a",
        "$$",
        "[^",
        "&amp;lt;",
        "&#91;",
        "![",
    ];
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below as u64) as usize
    };
    let texts: Vec<String> = (0..1_500)
        .map(|_| {
            let text: String = (0..next(16)).map(|_| pieces[next(pieces.len())]).collect();
            text
        })
        .collect();
    // What the importer tidies: blanks and tabs at the ends of lines, and the end of
    // the text.
    let tidy = |text: &str| {
        let lines = text.split('\n');
        let lines: Vec<&str> = lines.map(|l| l.trim_end_matches([' ', '\t'])).collect();
        lines.join("\n").trim_end_matches('\n').to_string()
    };
    let mut wrong = Vec::new();
    for (was, is) in texts.iter().zip(back(&texts)) {
        if tidy(was) != tidy(&is) {
            wrong.push((was.clone(), is));
        }
    }
    wrong.sort_by_key(|(was, _)| was.len());
    assert!(
        wrong.is_empty(),
        "{}: {:?}",
        wrong.len(),
        &wrong[..wrong.len().min(20)]
    );
}

#[test]
fn a_file_taken_in_before_without_a_sum_is_told_apart_from_a_changed_one() {
    let (mut desk, _) = desk();
    take(&mut desk, vec![file("頁.md", "甲")]);
    let id = notes(&desk)["頁"].0;
    // As earlier versions kept where a note is from.
    desk.set_origin_note(id, "頁.md");
    let report = take(&mut desk, vec![file("頁.md", "甲")]);
    assert_eq!((report.added, report.changed, report.unchecked), (1, 0, 1));
    let told = desk.vaults().note(report.note.unwrap()).unwrap();
    assert!(
        told.text.contains("以前的版本匯入過，無法比對內容"),
        "{}",
        told.text
    );
}

#[test]
fn a_file_with_only_another_time_is_not_said_to_say_something_else() {
    let (mut desk, _) = desk();
    take(&mut desk, vec![file("頁.md", "甲")]);
    let mut later = file("頁.md", "甲");
    later.changed_ms = Some(9_000);
    let report = take(&mut desk, vec![later]);
    assert_eq!((report.added, report.changed, report.retimed), (1, 0, 1));
    let told = desk.vaults().note(report.note.unwrap()).unwrap();
    let words = "內容和以前匯入的相同，只有檔案時間不同，另外匯入了一則";
    assert!(told.text.contains(words), "{}", told.text);
}

#[test]
fn a_changed_file_that_has_another_time_is_told_of() {
    let (mut desk, _) = desk();
    take(&mut desk, vec![file("頁.md", "甲")]);
    let mut later = file("頁.md", "乙");
    later.changed_ms = Some(9_000);
    let report = take(&mut desk, vec![later]);
    assert_eq!((report.added, report.changed), (1, 1));
    assert!(report.note.is_some());
}

/// Notes of JSON by id, title and text.
fn linked(notes: &[(u8, &str, String)]) -> Source {
    let notes: Vec<_> = notes
        .iter()
        .map(|(id, title, text)| {
            serde_json::json!({
                "id": format!("{id:032x}"), "title": title, "text": text,
                "kind": {"is": "plain"}, "tags": [], "aliases": [], "origin": "written",
                "created_ms": 1,
            })
        })
        .collect();
    let whole = serde_json::json!({
        "format": "fastnotes", "version": 1, "names": {}, "notes": notes,
    });
    file("a.json", whole.to_string())
}

#[test]
fn titles_written_out_for_links_share_one_limit() {
    let long = "名".repeat(300);
    let to = |id: u8| format!("[[n:{id:032x}]] ");
    // Too many lines, so it is not taken and links to it become its title.
    let big = (1, long.as_str(), "x\n".repeat(25_000));
    let twice = (2, "y", to(1).repeat(2));
    let both = (3, "丙", to(1) + &to(2));
    let other = (4, "丁", to(1));
    let files = vec![linked(&[big, twice, both, other])];
    // Room for the long title once, and for that of `y`.
    let room = long.len() + 1;
    let report = desk().0.import_within(files, &|_| None, room).unwrap();
    // What one that is not taken had used is free again.
    assert_eq!((report.added, report.failed.len()), (1, 3));
    let whys: Vec<&str> = report.failed.iter().map(|(_, why)| *why).collect();
    assert!(
        whys.contains(&"連結換成標題後內容太多，請分幾次匯入"),
        "{whys:?}"
    );

    let (mut new, _) = desk();
    let files = vec![linked(&[
        (1, long.as_str(), "x\n".repeat(25_000)),
        (2, "y", to(1).repeat(2)),
        (3, "丙", to(1) + &to(2)),
    ])];
    new.import_within(files, &|_| None, room).unwrap();
    let all = notes(&new);
    assert_eq!(all["丙"].1.text, format!("{long} y"));
    assert!(!all.contains_key("y"));
}

#[test]
fn a_name_with_a_comma_in_brackets_is_one() {
    let (mut desk, _) = desk();
    let page = "---\ntitle: [[Smith, John]]\ntags: [[甲, 乙]]\naliases: [[丙, 丁]]\n---\nx";
    take(&mut desk, vec![file("頁.md", page)]);
    let all = notes(&desk);
    let note = &all["[[Smith, John]]"].1;
    assert_eq!(note.aliases, ["丙, 丁", "頁"]);
    assert_eq!(tags(&desk).into_keys().collect::<Vec<_>>(), ["甲, 乙"]);
}

#[test]
fn an_id_after_code_names_the_item_it_is_in() {
    let block = "64f0a1b2-1234-4abc-9def-0123456789ab";
    let text = one(&format!("- 甲\n  ```\n  code\n  ```\n  id:: {block}\n"));
    assert_eq!(text, "- 甲 ^64f0a1b212344abc\n```\ncode\n```");
    // A block of nothing but code has no line that could be named.
    let text = one(&format!("- 上一行\n- ```\n  code\n  ```\n  id:: {block}\n"));
    assert_eq!(text, "- 上一行\n```\ncode\n```");
}

#[test]
fn a_link_cannot_write_a_deadline() {
    for line in [
        "- [ ] due[:2026-01-01](:2026-01-01)",
        "- [ ] 事 due[:2026-01-01](:2026-01-01)",
    ] {
        let text = Document::parse(one(line)).unwrap();
        assert!(text.lines()[0].fields().due.is_none(), "{line}");
    }
}

#[test]
fn a_second_copy_kept_aside_is_taken_too() {
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("import-two-copies");
    let _ = std::fs::remove_dir_all(&root);
    let chosen = ["1/a.md.bak", "2/a.md.bak"].map(|name| root.join(name));
    for (path, text) in chosen.iter().zip(["one", "two"]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let (mut desk, _) = desk();
    let report = take(&mut desk, gather(&chosen));
    assert_eq!((report.added, report.left), (2, 0));
    assert_eq!(notes(&desk)["a (2)"].1.text, "two");
}

/// A program that does not know the head of a page reads it as Markdown.
#[test]
fn the_head_of_a_page_holds_no_html_and_no_picture() {
    let (mut desk, _) = desk();
    let title = "<img src=x> ![a](http://a.example/y)";
    write(&mut desk, title, "x");
    let packed = kept(&desk, ArchiveFormat::Markdown);
    let mut room = Room {
        files: 9,
        bytes: 1 << 20,
    };
    let page = unpack_any(&packed, &mut room).unwrap().remove(0).1;
    let page = String::from_utf8(page).unwrap();
    assert!(!page.contains('<') && !page.contains("!["), "{page}");
    let (mut new, _) = common::desk();
    take(&mut new, vec![file("a.zip", packed)]);
    assert!(notes(&new).contains_key(title));
}

#[test]
fn files_chosen_one_by_one_find_those_that_were_beside_them() {
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("import-beside");
    let _ = std::fs::remove_dir_all(&root);
    let put = |name: &str, content: &str| {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    };
    let chosen = [
        put("1/a.md", "![](pic.png) [[b]] [x](b.md)"),
        put("1/pic.png", "one"),
        put("1/b.md", "first"),
        put("2/a.md", "![](pic.png) [[b]] [x](b.md)"),
        put("2/pic.png", "two!"),
        put("2/b.md", "second"),
        // Nothing of these names was beside this one, so neither is meant.
        put("3/c.md", "![](pic.png) [[b]]"),
    ];
    let (mut desk, _) = desk();
    let report = take(&mut desk, gather(&chosen));
    assert_eq!((report.added, report.left), (5, 1));
    let all = notes(&desk);
    for (note, len, other) in [("a", 3, "b"), ("a (2)", 4, "b (2)")] {
        let note = &all[note].1;
        assert_eq!(note.files.len(), 1, "{}", note.text);
        assert_eq!(note.files[0].len, len);
        let link = format!("[[n:{}]]", all[other].0);
        assert_eq!(note.text.matches(&link).count(), 2, "{}", note.text);
    }
    let lost = &all["c"].1;
    assert!(lost.files.is_empty());
    // Both stay as words.
    assert!(
        !lost.text.contains("[[n:") && lost.text.contains("pic.png"),
        "{}",
        lost.text
    );
}

#[test]
fn a_file_chosen_under_a_numbered_name_is_still_read() {
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("import-numbered");
    let _ = std::fs::remove_dir_all(&root);
    // The first of the name is named by no note.
    let chosen = ["1/pic.png", "2/a.md", "2/pic.png"].map(|name| root.join(name));
    for (path, content) in chosen.iter().zip(["one", "![](pic.png)", "two!"]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    let (mut desk, _) = desk();
    let report = take(&mut desk, gather(&chosen));
    assert_eq!((report.added, report.left), (1, 1));
    assert_eq!(notes(&desk)["a"].1.files[0].len, 4);
}

#[test]
fn a_title_or_a_size_after_the_name_of_a_picture_is_no_part_of_it() {
    let (mut desk, _) = desk();
    let report = take(
        &mut desk,
        vec![
            file(
                "a.md",
                "![甲](pic.png (標題)) ![乙](pic.png =100x200) ![丙](my pic.png) \
                 [丁](b.md (標題)) ![戊](沒有.png (標題))",
            ),
            file("pic.png", "one"),
            file("my pic.png", "three"),
            file("b.md", "x"),
        ],
    );
    assert_eq!((report.added, report.left), (2, 1));
    let all = notes(&desk);
    let note = &all["a"].1;
    assert_eq!(note.files.len(), 2, "{}", note.text);
    assert_eq!(note.text.matches("](a:").count(), 3, "{}", note.text);
    assert!(note.text.contains(&format!("[[n:{}]]", all["b"].0)));
    assert!(!note.text.contains("100x200"), "{}", note.text);
    assert_eq!(note.text.matches("標題").count(), 1, "{}", note.text);
    assert!(note.text.contains("沒有.png (標題)"), "{}", note.text);
}
