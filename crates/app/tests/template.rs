//! Notes filled into Word files of the user.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use fastnotes_app::export::{fill, unpack, Format, Manner, TemplateError};
use fastnotes_app::paragraph::Names;
use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_note::Note;

const TEXT: &str = "# 本週完成\n- 甲案：已 <驗收> {{標題}}\n- 乙案\n\n# 其他推進\n第一行\n\n\
- [ ] 寄報告 @[n:01010101010101010101010101010101] due:2026-12-28 ^t1\n\
- [!decision] 用 **甲** 案\n\n| 名 | 值 |\n|---|---|\n| 一 | 二 |\n\n```\nlet x\n```\n";

fn note() -> Note {
    let mut note = Note::new(1);
    note.title = "週報 & \u{202e}反".into();
    note.text = TEXT.into();
    note
}

fn filled(template: &[u8], note: &Note) -> Result<String, TemplateError> {
    let mut names = Names::new();
    names.insert(Id([1; 16]), "李美玲".into());
    let manner = Manner {
        format: Format::Word,
        words: &str::to_string,
        simplified: false,
    };
    let today = Date::new(2026, 12, 25).unwrap();
    let file = fill(note, &names, manner, template, today)?;
    let parts = unpack(&file).unwrap();
    assert!(!parts.iter().any(|(name, _)| name.starts_with("docProps")));
    let main = parts
        .into_iter()
        .find(|(name, _)| name == "word/document.xml");
    let out =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("filled-{}.docx", template.len()));
    std::fs::write(out, &file).unwrap();
    Ok(String::from_utf8(main.unwrap().1).unwrap())
}

const WORDS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

/// A small template with this in its body, and other parts besides.
fn template(body: &str, more: &[(&str, &str)]) -> Vec<u8> {
    let main = format!(
        "<?xml version=\"1.0\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/\
         wordprocessingml/2006/main\"><w:body>{body}</w:body></w:document>"
    );
    let mut parts = vec![
        (
            "[Content_Types].xml",
            "<Types><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.\
             openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>",
        ),
        (
            "_rels/.rels",
            "<Relationships><Relationship Id=\"r1\" Type=\"http://x/officeDocument\" \
             Target=\"word/document.xml\"/></Relationships>",
        ),
        ("word/document.xml", &main),
    ];
    parts.retain(|(name, _)| !more.iter().any(|(other, _)| other == name));
    parts.extend(more);
    let parts: Vec<(&str, &[u8])> = parts.iter().map(|(n, c)| (*n, c.as_bytes())).collect();
    fastnotes_app::export::pack(&parts)
}

fn p(text: &str) -> String {
    format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
}

fn words(xml: &str) -> String {
    let xml = xml.replace("</w:p>", "|");
    let pieces = xml
        .split('<')
        .map(|part| part.split_once('>').map_or(part, |p| p.1));
    pieces.collect()
}

#[test]
fn the_templates_that_come_with_it_are_filled() {
    let report = include_bytes!("../../../docs/templates/週報.docx");
    let text = words(&filled(report, &note()).unwrap());
    assert!(
        text.contains("週報 &amp; ‹202E›反|日期：2026/12/25|需關注事項|無|本週完成|"),
        "{text}"
    );
    // What was filled in is not looked at again.
    assert!(
        text.contains("本週完成|甲案：已 &lt;驗收&gt; {{標題}}|乙案|其他推進|第一行|"),
        "{text}"
    );
    let month = include_bytes!("../../../docs/templates/月報.docx");
    assert!(words(&filled(month, &note()).unwrap()).contains("本月完成|無|"));
    let meeting = include_bytes!("../../../docs/templates/會議紀錄.docx");
    let text = words(&filled(meeting, &note()).unwrap());
    assert!(
        text.contains("決議|用 甲 案|待辦|項目|負責人|期限|寄報告|李美玲|12/28 週一|"),
        "{text}"
    );
    assert!(text.contains("風險|無|內容|本週完成|•甲案"), "{text}");
}

#[test]
fn a_mark_may_be_in_pieces_and_rows_go_with_their_table() {
    let body = "<w:p><w:r><w:t>甲{</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>{標</w:t></w:r>\
                <w:r><w:t>題}</w:t></w:r><w:r><w:t>}乙</w:t></w:r></w:p>";
    let xml = filled(&template(body, &[]), &note()).unwrap();
    assert!(words(&xml).contains("甲週報 &amp; ‹202E›反乙|"), "{xml}");

    let row = |text: &str| format!("<w:tr><w:tc>{}</w:tc></w:tr>", p(text));
    let rows = [row("{{#沒有}}"), row("{{內容}}"), row("{{/沒有}}")].concat();
    let body = format!("{}<w:tbl><w:tblPr/>{rows}</w:tbl>", p("{{標題}}"));
    let xml = filled(&template(&body, &[]), &note()).unwrap();
    assert!(!xml.contains("w:tbl"), "{xml}");
}

#[test]
fn what_is_wrong_with_a_template_is_said() {
    let wrong = |texts: &[&str]| {
        let body: String = texts.iter().map(|text| p(text)).collect();
        filled(&template(&body, &[]), &note()).unwrap_err()
    };
    assert_eq!(wrong(&["沒有記號"]), TemplateError::NoMarks);
    assert_eq!(wrong(&["{{標頭}}"]), TemplateError::Unknown("標頭".into()));
    assert_eq!(wrong(&["{{內容}}"]), TemplateError::Unknown("內容".into()));
    assert_eq!(
        wrong(&["見 {{內文}}"]),
        TemplateError::NotAlone("內文".into())
    );
    let unpaired = TemplateError::Unpaired("甲".into());
    assert_eq!(wrong(&["{{#甲}}", "乙"]), unpaired);
    assert_eq!(wrong(&["{{/甲}}"]), unpaired);
    let nested = TemplateError::Nested("乙".into());
    assert_eq!(wrong(&["{{#甲}}", "{{#乙}}", "{{/乙}}", "{{/甲}}"]), nested);
    // Lists as large as they come do not take all the memory.
    let mut long = note();
    long.text = format!("# 甲\n{}", "- 乙\n".repeat(15_000));
    let many = [&["{{#甲}}"][..], &["{{內容}}"; 200], &["{{/甲}}"]].concat();
    let body: String = many.iter().map(|text| p(text)).collect();
    let all = filled(&template(&body, &[]), &long);
    assert_eq!(all.unwrap_err(), TemplateError::TooLarge);
}

#[test]
fn a_template_that_does_something_is_refused() {
    let refused = |body: &str, more: &[(&str, &str)]| {
        let body = format!("{}{body}", p("{{標題}}"));
        let result = filled(&template(&body, more), &note());
        assert_eq!(result.unwrap_err(), TemplateError::Refused, "{body}");
    };
    let relation = |kind: &str, target: &str, mode: &str| {
        format!(
            "<Relationships><Relationship Id=\"r\" Type=\"http://x/{kind}\" \
             Target=\"{target}\"{mode}/></Relationships>"
        )
    };
    let outside = " TargetMode=\"External\"";
    for (kind, target, mode) in [
        ("image", "http://a/b.png", outside),
        ("image", "file:///c:/b.png", ""),
        ("image", "\\\\server\\b.png", ""),
        ("hyperlink", "file://server/a", outside),
        ("oleObject", "embeddings/a.bin", ""),
        ("vbaProject", "vbaProject.bin", ""),
        ("aFChunk", "a.htm", ""),
    ] {
        let relation = relation(kind, target, mode);
        refused("", &[("word/_rels/document.xml.rels", &relation)]);
    }
    refused("", &[("word/vbaProject.bin", "x")]);
    let macros = "<Types><Default ContentType=\"application/vnd.ms-word.document.macroEnabled\
                  .main+xml\"/></Types>";
    refused("", &[("[Content_Types].xml", macros)]);

    refused("<w:altChunk/>", &[]);
    refused("<x:object xmlns:x=\"y\"/>", &[]);
    refused(
        "<w:p xmlns:w=\"urn:x\"><w:fldSimple w:instr=\"PAGE\"/></w:p>",
        &[],
    );
    let alias = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    refused(&format!("<w:p xmlns:x=\"{alias}\"/>"), &[]);
    refused(&format!("<p xmlns=\"{alias}\"/>"), &[]);
    refused("<x:webVideoPr embeddedHtml=\"a\"/>", &[]);
    refused("<x:imagedata src=\"http://a/b.png\"/>", &[]);
    for decoy in [
        "Type=\"http://x/image\" Target=\"a.png\" x:TargetMode=\"Internal\" TargetMode=\"External\"",
        "x:Type=\"http://x/image\" Type=\"http://x/oleObject\" Target=\"a.png\"",
    ] {
        let relation = format!("<Relationships><Relationship Id=\"r\" {decoy}/></Relationships>");
        refused("", &[("word/_rels/document.xml.rels", &relation)]);
    }
    refused("", &[("word/_rels/document.xml.rels", "<x/>")]);
    // A picture that Word would read as a part with fields.
    let hidden = "<Types><Default Extension=\"png\" ContentType=\"application/vnd.openxmlformats-\
                  officedocument.wordprocessingml.header+xml\"/></Types>";
    refused("", &[("[Content_Types].xml", hidden)]);
    let hidden = "<Types><Override Extension=\"xml\" PartName=\"/word/a.png\" ContentType=\"\
                  application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml\"/>\
                  </Types>";
    refused("", &[("[Content_Types].xml", hidden)]);
    for (kind, target) in [("header", "media/a.png"), ("image", " //server/a.png")] {
        let relation = relation(kind, target, "");
        refused("", &[("word/_rels/document.xml.rels", &relation)]);
    }

    let links = relation("hyperlink", "https://example.com/", outside);
    let more = [("word/_rels/document.xml.rels", &*links)];
    // As a picture it would be fetched.
    refused("<a:blip r:link=\"r\"/>", &more);
    let body = format!("{}<w:hyperlink r:id=\"r\"/>", p("{{標題}}"));
    assert!(filled(&template(&body, &more), &note()).is_ok());
}

const BEGIN: &str = "<w:r><w:fldChar w:fldCharType=\"begin\"/></w:r>";
const SEPARATE: &str = "<w:r><w:fldChar w:fldCharType=\"separate\"/></w:r>";
const END: &str = "<w:r><w:fldChar w:fldCharType=\"end\"/></w:r>";

fn says(said: &str) -> String {
    format!("<w:r><w:instrText xml:space=\"preserve\">{said}</w:instrText></w:r>")
}

fn shows(text: &str) -> String {
    format!("<w:r><w:t>{text}</w:t></w:r>")
}

/// What becomes of this when a template has it.
fn settled(body: &str) -> String {
    tried(body).unwrap()
}

fn tried(body: &str) -> Result<String, TemplateError> {
    let body = format!("{}{body}", p("{{標題}}"));
    let all = filled(&template(&body, &[]), &note())?;
    let from = all.find("</w:p>").unwrap() + "</w:p>".len();
    Ok(all[from..].replace("</w:body></w:document>", ""))
}

#[test]
fn only_plain_fields_stay() {
    let page = says(" PAGE ");
    let number = format!("{BEGIN}{page}{SEPARATE}{}{END}", shows("1"));
    let evil = says(" INCLUDEPICTURE \"http://a\" ");
    let (one, two) = (shows("一"), shows("二"));
    let same = |body: &str| assert_eq!(settled(body), body);
    same(&format!("<w:p>{one}{number}{two}</w:p>"));
    same("<w:p><w:fldSimple w:instr=\" NUMPAGES \"><w:r><w:t>3</w:t></w:r></w:fldSimple></w:p>");
    same(&format!(
        "<w:p><mc:AlternateContent><mc:Choice Requires=\"wps\">{number}</mc:Choice>\
         <mc:Fallback>{number}</mc:Fallback></mc:AlternateContent></w:p>"
    ));
    let boxed = format!("<w:r><w:pict><w:p>{number}</w:p></w:pict></w:r>");
    same(&format!(
        "<w:p>{BEGIN}{page}{SEPARATE}{boxed}{END}{boxed}</w:p>"
    ));

    // The pieces may be in one run and cut anywhere, and keep the looks.
    let run = "<w:r><w:rPr><w:b/></w:rPr><w:t>一</w:t><w:fldChar w:fldCharType=\"begin\">\
               <w:ffData/></w:fldChar><w:instrText> PA</w:instrText><w:instrText>GE </w:instrText>\
               <w:fldChar w:fldCharType=\"separate\"/><w:t>1</w:t>\
               <w:fldChar w:fldCharType=\"end\"/></w:r>";
    let bold = |text: &str| text.replace("<w:r>", "<w:r><w:rPr><w:b/></w:rPr>");
    assert_eq!(settled(run), bold(&format!("{one}{number}")));

    // Of all others only the text stays that they showed.
    let becomes = |body: &str, text: &str| assert_eq!(settled(body), text, "{body}");
    let field = |said: &str| format!("{one}{BEGIN}{said}{SEPARATE}{two}{END}");
    let text = format!("{one}{two}");
    becomes(&field(&evil), &text);
    becomes(
        &field(&format!("{}{}", says(" DDE"), says("AUTO a b "))),
        &text,
    );
    becomes(&field(&says(" HYPERLINK \"ms-word:a\" ")), &text);
    becomes(&field(&says(" =SUM(ABOVE) ")), &text);
    becomes(&format!("{one}{page}{END}{SEPARATE}{two}"), &text);
    becomes(
        &format!("{one}<w:fldSimple w:instr=\" DDEAUTO c \">{two}</w:fldSimple>"),
        &text,
    );
    becomes(
        &format!("{one}<w:fldSimple x:instr=\"PAGE\" w:instr=\"DDE a\">{two}</w:fldSimple>"),
        &text,
    );
    // Those that others put together, in whatever they are put.
    let picture = shows("INCLUDEPICTURE \"http://a\"");
    let inner = format!("{BEGIN}{page}{SEPARATE}{picture}{END}");
    becomes(&field(&format!("{inner}{page}")), &text);
    becomes(&field(&format!("{picture}{page}")), &text);
    for around in ["w:ins", "w:del", "w:sdt", "x:y"] {
        let inner = format!("<{around}>{inner}</{around}>");
        becomes(
            &field(&format!("{inner}{page}")),
            &format!("{one}<{around}/>{two}"),
        );
    }
    // What Word may read where this does not look.
    for decoy in [
        "<x:instrText> DATE </x:instrText>",
        "<w:delInstrText> DATE </w:delInstrText>",
        "<w:rPr><w:instrText> DATE </w:instrText></w:rPr>",
        "<w:t> DATE </w:t>",
    ] {
        becomes(&field(&format!("<w:r>{decoy}</w:r>{evil}")), &text);
    }
    let looks = "<w:r><w:rPr><w:instrText>DDE a</w:instrText></w:rPr>";
    let odd = number.replace("<w:r>", looks);
    assert_eq!(settled(&odd), number.replace("<w:r>", "<w:r><w:rPr/>"));

    // A table of contents over several paragraphs becomes text; the numbers in it stay.
    let link = format!("<w:hyperlink w:anchor=\"a\">{one}{number}</w:hyperlink>");
    becomes(
        &format!(
            "<w:p>{BEGIN}{}{SEPARATE}{link}</w:p><w:p>{link}</w:p><w:p>{END}</w:p>",
            says(" TOC \\o ")
        ),
        &format!("<w:p>{link}</w:p><w:p>{link}</w:p><w:p/>"),
    );
}

/// However the pieces are mixed, those that stay are as this program writes them.
#[test]
fn mixed_pieces_of_fields_never_stay() {
    let rounds = std::env::var("FASTNOTES_ROUNDS").map_or(300, |n| n.parse().unwrap());
    let pieces = [
        BEGIN.to_string(),
        SEPARATE.to_string(),
        END.to_string(),
        says(" PAGE "),
        says(" EVIL "),
        shows("一"),
        "<w:proofErr/>".into(),
        "<w:r><w:instrText> EVIL </w:instrText><w:fldChar w:fldCharType=\"begin\"/></w:r>".into(),
        "<w:r><w:rPr><w:instrText> EVIL </w:instrText></w:rPr></w:r>".into(),
        "<x:instrText> EVIL </x:instrText>".into(),
        "<w:p>".into(),
        "<w:ins>".into(),
        "<w:r>".into(),
        "<w:fldSimple w:instr=\" PAGE \">".into(),
        "<w:fldSimple w:instr=\" EVIL \">".into(),
    ];
    let mut state = 7_u64;
    let mut next = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state >> 33).unwrap() % below
    };
    let mut looked = 0;
    for _ in 0..rounds {
        let mut body = String::new();
        let mut open: Vec<&str> = Vec::new();
        for _ in 0..next(40) {
            let piece = &pieces[next(pieces.len())];
            body.push_str(piece);
            if !piece.contains("</") && !piece.ends_with("/>") {
                open.push(piece[1..].split([' ', '>']).next().unwrap());
            }
            if next(4) == 0 {
                body.extend(open.pop().map(|name| format!("</{name}>")));
            }
        }
        body.extend(open.iter().rev().map(|name| format!("</{name}>")));
        // Most have to end for the rest to be looked at.
        body.push_str(&END.repeat(body.matches("\"begin\"").count()));
        let out = match tried(&body) {
            Ok(out) => out,
            Err(error) => {
                assert_eq!(error, TemplateError::OpenField);
                continue;
            }
        };
        looked += 1;
        // Take out each field that is as it should be, and nothing of any may be left.
        let start = format!("{BEGIN}<w:r><w:instrText xml:space=\"preserve\">");
        let mut rest = String::new();
        for (at, part) in out.split(&start).enumerate() {
            let after = part.split_once(&format!("</w:instrText></w:r>{SEPARATE}"));
            match (at, after) {
                (0, _) => rest.push_str(part),
                (_, Some((said, after))) if said.trim_start().starts_with("PAGE") => {
                    let end = after.find(END).expect("an end");
                    rest.push_str(&after[..end]);
                    rest.push_str(&after[end + END.len()..]);
                }
                _ => panic!("{body}\n{out}"),
            }
        }
        let left = ["EVIL", "instrText", "fldChar"]
            .iter()
            .any(|bad| rest.contains(bad));
        assert!(!left, "{body}\n{out}");
    }
    assert!(looked * 2 > rounds, "{looked}");
}

#[test]
fn a_template_that_is_no_word_file_is_refused() {
    let unreadable = |template: &[u8]| {
        let result = filled(template, &note());
        assert_eq!(result.unwrap_err(), TemplateError::Unreadable);
    };
    unreadable(b"");
    unreadable(b"PK\x05\x06");
    let text = "<!DOCTYPE x [<!ENTITY a \"b\">]><x>&a;</x>";
    unreadable(&template("", &[("word/a.xml", text)]));
    let deep = "<a>".repeat(100_000) + &"</a>".repeat(100_000);
    unreadable(&template("", &[("word/a.xml", &deep)]));
    // Many small things in parts that are each small enough.
    let many = format!("<a>{}</a>", "<a/>".repeat(400_000));
    let more = [
        ("word/a.xml", &*many),
        ("word/b.xml", &many),
        ("word/c.xml", &many),
    ];
    unreadable(&template(&p("{{標題}}"), &more));

    // Bytes changed anywhere: an answer, whatever it is.
    let good = include_bytes!("../../../docs/templates/週報.docx");
    for at in (0..good.len()).step_by(97) {
        let mut bad = good.to_vec();
        bad[at] ^= 0x41;
        let _ = filled(&bad, &note());
    }
}

#[test]
fn many_marks_in_one_paragraph_take_no_time() {
    let runs = "<w:r><w:t>{{標題}}</w:t></w:r>".repeat(40_000);
    let start = std::time::Instant::now();
    let body = format!("<w:p>{runs}</w:p>");
    assert!(filled(&template(&body, &[]), &note()).is_ok());
    // It took nine seconds when each piece looked at every mark.
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
}

fn relation(id: &str, kind: &str, target: &str) -> String {
    let away = if kind == "hyperlink" {
        " TargetMode=\"External\""
    } else {
        ""
    };
    format!("<Relationship Id=\"{id}\" Type=\"http://x/{kind}\" Target=\"{target}\"{away}/>")
}

fn relations(inside: &[String]) -> String {
    format!("<Relationships>{}</Relationships>", inside.concat())
}

#[test]
fn a_link_is_no_picture_however_the_parts_are_named() {
    let refused = |body: &str, more: &[(&str, &str)]| {
        let result = filled(
            &template(&format!("{}{body}", p("{{標題}}")), more),
            &note(),
        );
        assert_eq!(result.err(), Some(TemplateError::Refused), "{more:?}");
    };
    let link = relations(&[relation("r", "hyperlink", "http://203.0.113.9/a.png")]);
    let picture = "<w:p><w:r><w:drawing><a:blip r:link=\"R\"/></w:drawing></w:r></w:p>";
    let own = ("word/_rels/document.xml.rels", &*link);
    let none = relations(&[]);
    refused(picture, &[own]);
    for other in [
        "word/_rels/_rels/document.xml.rels",
        "_rels/word/_rels/document.xml.rels",
        "word/_rels/document.xml.rels.rels",
        "word/document.xml.rels",
        "word/_rels/.rels",
        "word/%5Frels/document.xml.rels",
        "word//_rels/document.xml.rels",
        "word/./_rels/document.xml.rels",
    ] {
        refused(picture, &[own, (other, &none)]);
        refused("", &[(other, &none)]);
    }
    let header = format!(
        "<w:hdr xmlns:w=\"{WORDS}\"><w:p><w:r><w:pict><v:imagedata r:id=\"r\"/></w:pict></w:r></w:p></w:hdr>"
    );
    for folder in ["word/", "word/x_rels/", "word/_rels/", "word/deep/"] {
        let (part, about) = (
            format!("{folder}header1.xml"),
            format!("{folder}_rels/header1.xml.rels"),
        );
        refused("", &[(&part, &header), (&about, &link)]);
    }
}

#[test]
fn a_small_template_cannot_take_all_the_room_or_time() {
    let start = std::time::Instant::now();
    let looks = "<w:b/>".repeat(16_000);
    let pieces = "<w:fldChar/>".repeat(16_000);
    let body = format!("<w:p><w:r><w:rPr>{looks}</w:rPr>{pieces}</w:r></w:p>");
    let result = filled(&template(&body, &[]), &note());
    assert_eq!(result.err(), Some(TemplateError::TooLarge));

    let links: Vec<String> = (0..20_000)
        .map(|n| relation(&format!("l{n}"), "hyperlink", "http://a.b"))
        .collect();
    let body = p("{{標題}}") + &"<w:p w:x=\"1\"/>".repeat(20_000);
    let links = relations(&links);
    filled(
        &template(&body, &[("word/_rels/document.xml.rels", &links)]),
        &note(),
    )
    .unwrap();

    let mut long = note();
    long.text = format!("# 甲\n{}", "- 項目\n".repeat(10_000));
    let body = p("{{標題}}") + &(p("{{^甲}}") + &p("{{/甲}}")).repeat(10_000);
    filled(&template(&body, &[]), &long).unwrap();
    assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
}

#[test]
fn a_field_without_an_end_is_told_and_no_text_is_lost() {
    let begin = "<w:r><w:fldChar w:fldCharType=\"begin\"/></w:r>";
    let body = format!("<w:p>{begin}</w:p>{}", p("{{內文}}"));
    let result = filled(&template(&body, &[]), &note());
    assert_eq!(result.err(), Some(TemplateError::OpenField));
    // The start of a bookmark within a field stays with its end.
    let mark = |kind: &str| format!("<w:r><w:fldChar w:fldCharType=\"{kind}\"/></w:r>");
    let body = format!(
        "{}<w:p>{}<w:bookmarkStart w:id=\"1\" w:name=\"here\"/><w:r><w:instrText>PAGE</w:instrText>\
         </w:r>{}<w:r><w:t>1</w:t></w:r><w:bookmarkEnd w:id=\"1\"/>{}</w:p>",
        p("{{標題}}"),
        mark("begin"),
        mark("separate"),
        mark("end")
    );
    let xml = filled(&template(&body, &[]), &note()).unwrap();
    let start = xml.find("bookmarkStart").unwrap();
    assert!(start < xml.find("bookmarkEnd").unwrap() && xml.contains(">PAGE<"));
}

#[test]
fn settings_name_no_other_place_and_nobody_is_named() {
    let settings = format!(
        "<w:settings xmlns:w=\"{WORDS}\"><w:attachedSchema w:val=\"\\\\203.0.113.9\\a\"/>\
         <w:smartTagType w:url=\"\\\\203.0.113.9\\a\"/><w:linkStyles/><w:zoom w:percent=\"90\"/>\
         </w:settings>"
    );
    let main = relations(&[
        relation("s", "settings", "settings.xml"),
        relation("p", "people", "Who.xml"),
    ]);
    let who = "<w:x>祕密</w:x>";
    let file = template(
        &p("{{標題}}"),
        &[
            ("word/_rels/document.xml.rels", &main),
            ("word/settings.xml", &settings),
            ("word/Who.xml", who),
            ("word/People.xml", who),
            ("DocProps/app.xml", who),
        ],
    );
    let all = whole(&file);
    assert!(all.contains("zoom") && !all.contains("祕密") && !all.contains("203.0.113.9"));
    for bad in [
        "o:href=\"/&#9;/203.0.113.9/a.png\"",
        "src=\"/&#10;/203.0.113.9/a.png\"",
        "src=\"%5C%5C203.0.113.9%5Ca.png\"",
        "sl:schemaLocation=\"\\\\203.0.113.9\\a.xsd\"",
        "style=\"background-image:url(//203.0.113.9/a.png)\"",
    ] {
        let body = format!("{}<w:p><v:imagedata {bad}/></w:p>", p("{{標題}}"));
        let result = filled(&template(&body, &[]), &note());
        assert_eq!(result.err(), Some(TemplateError::Refused), "{bad}");
    }
}

/// Every part of what comes of a template, one after the other.
fn whole(template: &[u8]) -> String {
    let manner = Manner {
        format: Format::Word,
        words: &str::to_string,
        simplified: false,
    };
    let today = Date::new(2026, 12, 25).unwrap();
    let file = fill(&note(), &Names::new(), manner, template, today).unwrap();
    let parts = unpack(&file).unwrap().into_iter();
    parts
        .map(|(name, content)| name + &String::from_utf8(content).unwrap())
        .collect()
}

#[test]
fn a_drawing_in_a_part_that_is_named_as_words_is_refused() {
    for types in [
        "<Types><Override PartName=\"/word/a.xml\" ContentType=\"image/svg+xml\"/></Types>",
        "<Types><Default Extension=\"xml\" ContentType=\"IMAGE/SVG+XML\"/></Types>",
    ] {
        let more = [("[Content_Types].xml", types), ("word/a.xml", "<svg/>")];
        let result = filled(&template(&p("{{標題}}"), &more), &note());
        assert_eq!(result.unwrap_err(), TemplateError::Refused, "{types}");
    }
}

#[test]
fn copies_are_counted_by_their_bytes() {
    let mut long = note();
    long.text = format!("# 甲\n{}", "- 乙\n".repeat(600));
    // Few elements, each with a great deal in it.
    let heavy = "A".repeat(1 << 20);
    let block = format!("<w:p w:x=\"{heavy}\"><w:r><w:t>{{{{內容}}}}</w:t></w:r></w:p>");
    let body = [p("{{#甲}}"), block, p("{{/甲}}")].concat();
    let result = filled(&template(&body, &[]), &long);
    assert_eq!(result.err(), Some(TemplateError::TooLarge));

    let looks = format!("<w:b w:val=\"{heavy}\"/>");
    let pieces = "<w:fldChar/>".repeat(600);
    let body = format!("<w:p><w:r><w:rPr>{looks}</w:rPr>{pieces}</w:r></w:p>");
    let result = filled(&template(&body, &[]), &note());
    assert_eq!(result.err(), Some(TemplateError::TooLarge));
}

#[test]
fn an_element_has_no_more_attributes_and_no_odder_names_than_word_writes() {
    let many: String = (0..300).map(|n| format!(" w:a{n}=\"1\"")).collect();
    for body in [
        format!("<w:p{many}/>"),
        "<w:p\"x/>".into(),
        "<w:p a&lt=\"1\"/>".into(),
    ] {
        let result = filled(&template(&(p("{{標題}}") + &body), &[]), &note());
        assert_eq!(result.err(), Some(TemplateError::Unreadable), "{body}");
    }
}

#[test]
fn rows_in_controls_are_filled_and_the_table_stays() {
    let row = |text: &str| format!("<w:tr><w:tc>{}</w:tc></w:tr>", p(text));
    let control =
        |inside: &str| format!("<w:sdt><w:sdtPr/><w:sdtContent>{inside}</w:sdtContent></w:sdt>");
    let custom = |inside: &str| format!("<w:customXml><w:customXmlPr/>{inside}</w:customXml>");
    for rows in [
        control(&[row("{{#本週完成}}"), row("{{內容}}"), row("{{/本週完成}}")].concat()),
        custom(&row("{{標題}}")),
        [
            control(&row("{{#本週完成}}")),
            control(&row("{{內容}}")),
            custom(&row("{{/本週完成}}")),
        ]
        .concat(),
    ] {
        let body = format!("<w:tbl><w:tblPr/>{rows}</w:tbl>");
        // Without the braces that are words of the note, any that are left are marks.
        let mut note = note();
        note.text = TEXT.replace(" {{標題}}", "");
        let xml = filled(&template(&body, &[]), &note).unwrap();
        assert!(xml.contains("<w:tbl>"), "{xml}");
        assert!(!xml.contains("{{"), "{xml}");
        if rows.contains("{{標題}}") {
            assert!(words(&xml).contains("週報 &amp; ‹202E›反"), "{xml}");
        }
    }
    // A paragraph in a control at the end of a cell is its last one.
    let cell = format!("<w:tc>{}</w:tc>", control(&p("{{標題}}")));
    let body = format!("<w:tbl><w:tr>{cell}</w:tr></w:tbl>");
    let xml = filled(&template(&body, &[]), &note()).unwrap();
    assert!(xml.contains("</w:sdt></w:tc>"), "{xml}");
}

#[test]
fn an_empty_header_or_footnote_is_still_one() {
    for (part, root, inside) in [
        ("word/header1.xml", "w:hdr", ""),
        ("word/footnotes.xml", "w:footnotes", "w:footnote"),
    ] {
        let list = p("{{#沒有}}") + &p("甲") + &p("{{/沒有}}");
        let list = match inside {
            "" => list,
            inside => format!("<{inside}>{list}</{inside}>"),
        };
        let xml = format!("<{root} xmlns:w=\"{WORDS}\">{list}</{root}>");
        let file = template(&p("{{標題}}"), &[(part, &xml)]);
        let all = whole(&file);
        let at = all.find(part).unwrap();
        let close = if inside.is_empty() { root } else { inside };
        assert!(all[at..].contains(&format!("<w:p/></{close}>")), "{all}");
    }
}

#[test]
fn a_heading_of_any_length_names_its_list() {
    let name = "很長的標題".repeat(12);
    let mut long = note();
    long.text = format!("# {name}\n- 內容在此\n");
    let body = [
        p(&format!("{{{{#{name}}}}}")),
        p("{{內容}}"),
        p(&format!("{{{{/{name}}}}}")),
    ];
    let xml = filled(&template(&body.concat(), &[]), &long).unwrap();
    assert!(words(&xml).contains("內容在此"), "{xml}");
}

#[test]
fn a_section_that_ends_with_a_mark_still_ends() {
    let mark = |text: &str, wide: u32| {
        format!(
            "<w:p><w:pPr><w:sectPr><w:pgSz w:w=\"{wide}\"/></w:sectPr></w:pPr>\
             <w:r><w:t>{text}</w:t></w:r></w:p>"
        )
    };
    let body = [
        mark("{{#沒有}}", 1),
        p("甲"),
        mark("{{/沒有}}", 2),
        mark("{{內文}}", 3),
    ];
    let xml = filled(&template(&body.concat(), &[]), &note()).unwrap();
    for wide in 1..=3 {
        assert!(xml.contains(&format!("<w:pgSz w:w=\"{wide}\"/>")), "{xml}");
    }
}

#[test]
fn a_picture_is_what_its_name_says() {
    for (end, named, good) in [
        ("png", "image/png", true),
        ("jpg", "image/jpeg", true),
        ("png", "image/svg", false),
        ("png", "image/jpeg", false),
        ("xml", "image/png", false),
    ] {
        let types = format!(
            "<Types><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.\
             openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\
             <Default Extension=\"{end}\" ContentType=\"{named}\"/></Types>"
        );
        let file = template(&p("{{標題}}"), &[("[Content_Types].xml", &types)]);
        let result = filled(&file, &note());
        assert_eq!(result.is_ok(), good, "{end} {named}");
    }
}
