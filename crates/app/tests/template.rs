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

    let field = |parts: &[&str]| -> String {
        let parts = parts.iter().map(|part| match *part {
            "begin" | "separate" | "end" => format!("<w:fldChar w:fldCharType=\"{part}\"/>"),
            said => format!("<w:instrText>{said}</w:instrText>"),
        });
        format!("<w:p>{}</w:p>", parts.collect::<String>())
    };
    refused("<w:altChunk/>", &[]);
    refused("<x:object xmlns:x=\"y\"/>", &[]);
    refused("<w:fldSimple w:instr=\" DDEAUTO c:\\a \"/>", &[]);
    refused(&field(&["begin", " DDE", "AUTO a b ", "end"]), &[]);
    refused(
        &field(&["begin", " INCLUDEPICTURE \"http://a\" ", "separate", "end"]),
        &[],
    );
    // A field that another one puts together.
    refused(
        &field(&["begin", "begin", " QUOTE 68 ", "end", " x", "end"]),
        &[],
    );
    refused(
        &field(&["begin", "TIME", "begin", " PAGE ", "end", "end"]),
        &[],
    );
    refused(&field(&["begin", " PAGE "]), &[]);
    refused(&field(&[" PAGE ", "end"]), &[]);
    refused(
        &field(&["begin", " HYPERLINK \"\\\\\\\\server\\a\" ", "end"]),
        &[],
    );

    // What Word leaves out must not hide the rest from the check.
    let picture = "<w:instrText>INCLUDEPICTURE \"http://a\"</w:instrText>";
    for decoy in [
        "<mc:AlternateContent><mc:Choice Requires=\"z\"><w:r><w:instrText> DATE </w:instrText>\
         </w:r></mc:Choice><mc:Fallback/></mc:AlternateContent>",
        "<x:y><w:instrText> DATE </w:instrText></x:y>",
        "<x:instrText> DATE </x:instrText>",
        "<w:delInstrText> DATE </w:delInstrText>",
        "<w:del><w:r><w:instrText> DATE </w:instrText></w:r></w:del>",
    ] {
        let begin = "<w:fldChar w:fldCharType=\"begin\"/>";
        let end = "<w:fldChar w:fldCharType=\"end\"/>";
        refused(&format!("<w:p>{begin}{decoy}{picture}{end}</w:p>"), &[]);
    }
    refused(
        "<w:fldSimple x:instr=\" PAGE \" w:instr=\" INCLUDEPICTURE a \"/>",
        &[],
    );
    refused(
        "<w:fldChar x:fldCharType=\"end\" w:fldCharType=\"begin\"/>",
        &[],
    );
    refused(
        "<w:p xmlns:w=\"urn:x\"><w:fldSimple w:instr=\"PAGE\"/></w:p>",
        &[],
    );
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

    let links = relation("hyperlink", "https://example.com/", outside);
    let numbers = field(&["begin", " PAGE ", "separate", "end"]);
    // A box with a field of its own, in both of its forms.
    let boxed = format!(
        "<w:p><mc:AlternateContent><mc:Choice Requires=\"wps\">{numbers}</mc:Choice>\
         <mc:Fallback>{numbers}</mc:Fallback></mc:AlternateContent></w:p>"
    );
    let body = format!("{}{numbers}{boxed}", p("{{標題}}"));
    let more = [("word/_rels/document.xml.rels", &*links)];
    assert!(filled(&template(&body, &more), &note()).is_ok());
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
