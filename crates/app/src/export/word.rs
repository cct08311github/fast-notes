//! A Word file. Headings and lists have the styles of Word, so that its own tools for
//! the outline and for changing the look of a whole report work. It names no author.

use std::collections::HashMap;

use super::xml::{escape, HEAD};
use super::{pieces, rules, zip, Manner, Page};
use crate::paragraph::{Kind, Paragraph, Sign};

const MAIN: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"";
const TYPES: &str = "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
<Default Extension=\"xml\" ContentType=\"application/xml\"/>\
<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\
<Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/>\
<Override PartName=\"/word/numbering.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml\"/>\
</Types>";
const ROOT: &str = "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\
</Relationships>";
const PARTS: &str = "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>\
<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering\" Target=\"numbering.xml\"/>\
</Relationships>";
/// How code looks.
const MONO: &str = "<w:rFonts w:ascii=\"Consolas\" w:hAnsi=\"Consolas\"/><w:sz w:val=\"20\"/>";
/// Levels of a list in Word.
const LEVELS: u8 = 9;
/// Columns of a table in Word.
const COLUMNS: usize = 63;
/// One level in, in twentieths of a point.
const INDENT: u32 = 420;

pub fn write(page: &Page, manner: Manner) -> Vec<u8> {
    let styles = styles(manner.simplified);
    let numbering = numbering();
    let document = document(page, manner);
    let part = |text: &str| format!("{HEAD}{text}").into_bytes();
    let files = [
        ("[Content_Types].xml", part(TYPES)),
        ("_rels/.rels", part(ROOT)),
        ("word/document.xml", part(&document)),
        ("word/styles.xml", part(&styles)),
        ("word/numbering.xml", part(&numbering)),
        ("word/_rels/document.xml.rels", part(PARTS)),
    ];
    let files: Vec<(&str, &[u8])> = files.iter().map(|(n, c)| (*n, c.as_slice())).collect();
    zip::pack(&files)
}

/// Whose styles are used.
pub enum Look<'a> {
    /// Those written with it.
    Own,
    /// Those of a template: ids by names, in small letters.
    Theirs(&'a HashMap<String, String>),
}

impl Look<'_> {
    /// The id of a style by its name.
    fn id(&self, name: &str) -> Option<String> {
        let words = name.split(' ').map(|word| {
            let (first, rest) = word.split_at(1);
            first.to_uppercase() + rest
        });
        match self {
            Look::Own => Some(words.collect()),
            Look::Theirs(styles) => styles.get(name).cloned(),
        }
    }

    fn style(&self, name: &str) -> String {
        let style = |id: String| format!("<w:pStyle w:val=\"{}\"/>", text(&id));
        self.id(name).map(style).unwrap_or_default()
    }
}

fn document(page: &Page, manner: Manner) -> String {
    let title = run(&(manner.words)(&page.title), "");
    let mut out = format!("<w:document {MAIN}><w:body>");
    out.push_str(&paragraph(&Look::Own.style("title"), &title));
    lines(page, manner, &Look::Own, &mut out);
    // A4 with margins of 2.54 cm.
    out.push_str(
        "<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/><w:pgMar w:top=\"1440\" \
         w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\" w:header=\"720\" \
         w:footer=\"720\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>",
    );
    out
}

/// The note without its title, in one element, to be put into a template.
pub fn body(page: &Page, manner: Manner, look: &Look) -> String {
    let mut out = format!("<w:body {MAIN}>");
    lines(page, manner, look, &mut out);
    out + "</w:body>"
}

fn lines(page: &Page, manner: Manner, look: &Look, out: &mut String) {
    let mut lines = page.lines.iter().enumerate().peekable();
    while let Some((_, line)) = lines.next() {
        let all = || words(line, 0, line.text.len(), manner);
        let whole = |properties: &str| run(&(manner.words)(&line.text), properties);
        match &line.kind {
            Kind::Fence => {}
            Kind::Text if line.text.trim().is_empty() => {}
            Kind::Text => out.push_str(&paragraph("", &all())),
            Kind::Heading(level) => match &*look.style(&format!("heading {level}")) {
                "" => out.push_str(&paragraph("<w:keepNext/>", &whole("<w:b/>"))),
                style => out.push_str(&paragraph(style, &all())),
            },
            Kind::Quote => out.push_str(&paragraph(&look.style("quote"), &all())),
            Kind::Code => {
                let text = match look {
                    Look::Own => whole(""),
                    Look::Theirs(_) => whole(MONO),
                };
                out.push_str(&paragraph(&look.style("code"), &text));
            }
            Kind::Rule => {
                let border = "<w:pBdr><w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"1\" \
                              w:color=\"808080\"/></w:pBdr>";
                out.push_str(&paragraph(border, ""));
            }
            Kind::Item { depth, sign } => {
                let level = depth.saturating_sub(1).min(LEVELS - 1);
                let sign = match (sign, look) {
                    (Sign::Bullet, Look::Own) => {
                        let bullet = format!(
                            "{}<w:numPr><w:ilvl w:val=\"{level}\"/><w:numId w:val=\"1\"/>\
                             </w:numPr>",
                            look.style("list bullet")
                        );
                        out.push_str(&paragraph(&bullet, &all()));
                        continue;
                    }
                    // The lists of a template are numbered in its own way.
                    (Sign::Bullet, Look::Theirs(_)) => run("•", ""),
                    (Sign::Number(number), _) => run(number, ""),
                    (Sign::Task(done), _) => run(if *done { "☑" } else { "☐" }, ""),
                    (Sign::Word(word), _) => run(&(manner.words)(word), "<w:b/>"),
                };
                let left = INDENT * (u32::from(level) + 1);
                let place = format!(
                    "{}<w:ind w:left=\"{left}\" w:hanging=\"{INDENT}\"/>",
                    look.style("list paragraph")
                );
                let text = format!("{sign}<w:r><w:tab/></w:r>{}", all());
                out.push_str(&paragraph(&place, &text));
            }
            Kind::Table => {
                let mut rows = vec![line];
                while let Some((at, next)) = lines.next_if(|(_, next)| next.kind == Kind::Table) {
                    if !rules(&page.lines, at) {
                        rows.push(next);
                    }
                }
                table(&rows, manner, look, out);
            }
        }
    }
}

fn table(rows: &[&Paragraph], manner: Manner, look: &Look, out: &mut String) {
    let columns = rows.iter().map(|row| row.cells.len()).max().unwrap_or(0);
    // Word takes no more, and refuses a table without any.
    let columns = columns.min(COLUMNS);
    if columns == 0 {
        return;
    }
    let wide = 9026 / columns;
    let (style, borders) = match look.id("table grid") {
        Some(id) => (
            format!("<w:tblStyle w:val=\"{}\"/>", text(&id)),
            String::new(),
        ),
        None => (String::new(), borders()),
    };
    out.push_str(&format!(
        "<w:tbl><w:tblPr>{style}<w:tblW w:w=\"0\" w:type=\"auto\"/>{borders}</w:tblPr>\
         <w:tblGrid>"
    ));
    out.push_str(&format!("<w:gridCol w:w=\"{wide}\"/>").repeat(columns));
    out.push_str("</w:tblGrid>");
    for row in rows {
        out.push_str("<w:tr>");
        for column in 0..columns {
            // The last column of a table that is too wide holds all that is left.
            let most = if column + 1 == COLUMNS { usize::MAX } else { 1 };
            let cells = row.cells.iter().skip(column).take(most);
            let cells: Vec<_> = cells.map(|c| words(row, c.start, c.end, manner)).collect();
            let text = cells.join(&run(" / ", ""));
            let width = format!("<w:tcPr><w:tcW w:w=\"{wide}\" w:type=\"dxa\"/></w:tcPr>");
            out.push_str(&format!("<w:tc>{width}{}</w:tc>", paragraph("", &text)));
        }
        out.push_str("</w:tr>");
    }
    // Two tables without a paragraph between them would become one.
    out.push_str("</w:tbl><w:p/>");
}

fn paragraph(properties: &str, runs: &str) -> String {
    match properties {
        "" => format!("<w:p>{runs}</w:p>"),
        _ => format!("<w:p><w:pPr>{properties}</w:pPr>{runs}</w:p>"),
    }
}

fn words(line: &Paragraph, from: usize, to: usize, manner: Manner) -> String {
    let mut out = String::new();
    for (piece, look) in pieces(line, from, to) {
        let on = |on: bool, tag: &'static str| if on { tag } else { "" };
        // In the order the format asks for.
        let properties = [
            on(
                look.code,
                "<w:rFonts w:ascii=\"Consolas\" w:hAnsi=\"Consolas\"/>",
            ),
            on(look.style.bold, "<w:b/>"),
            on(look.style.italic, "<w:i/>"),
            on(look.style.strike, "<w:strike/>"),
        ];
        out.push_str(&run(&(manner.words)(piece), &properties.concat()));
    }
    out
}

fn run(words: &str, properties: &str) -> String {
    let properties = match properties {
        "" => String::new(),
        _ => format!("<w:rPr>{properties}</w:rPr>"),
    };
    let texts: Vec<String> = words
        .split('\t')
        .map(|part| match part {
            "" => String::new(),
            _ => format!("<w:t xml:space=\"preserve\">{}</w:t>", text(part)),
        })
        .collect();
    format!("<w:r>{properties}{}</w:r>", texts.join("<w:tab/>"))
}

/// Words as the text of XML.
pub fn text(words: &str) -> String {
    let mut out = String::with_capacity(words.len());
    escape(words, &mut out);
    out
}

/// Lines around every cell.
fn borders() -> String {
    let line = |side: &str| {
        format!("<w:{side} w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"808080\"/>")
    };
    let sides = ["top", "left", "bottom", "right", "insideH", "insideV"];
    let borders: String = sides.iter().map(|side| line(side)).collect();
    format!("<w:tblBorders>{borders}</w:tblBorders>")
}

fn styles(simplified: bool) -> String {
    let (font, language) = match simplified {
        true => ("Microsoft YaHei", "zh-CN"),
        false => ("Microsoft JhengHei", "zh-TW"),
    };
    let mut out = format!(
        "<w:styles {MAIN}><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii=\"Calibri\" \
         w:eastAsia=\"{font}\" w:hAnsi=\"Calibri\" w:cs=\"Calibri\"/><w:sz w:val=\"24\"/>\
         <w:szCs w:val=\"24\"/><w:lang w:val=\"en-US\" w:eastAsia=\"{language}\"/></w:rPr>\
         </w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after=\"80\" w:line=\"300\" \
         w:lineRule=\"auto\"/></w:pPr></w:pPrDefault></w:docDefaults>"
    );
    let mut style = |id: &str, name: &str, paragraph: &str, run: &str| {
        let default = if id == "Normal" {
            " w:default=\"1\""
        } else {
            ""
        };
        let based = match id {
            "Normal" => "",
            _ => "<w:basedOn w:val=\"Normal\"/>",
        };
        out.push_str(&format!(
            "<w:style w:type=\"paragraph\"{default} w:styleId=\"{id}\"><w:name w:val=\"{name}\"/>\
             {based}<w:qFormat/><w:pPr>{paragraph}</w:pPr><w:rPr>{run}</w:rPr></w:style>"
        ));
    };
    style("Normal", "Normal", "", "");
    let title = "<w:spacing w:after=\"240\"/><w:jc w:val=\"center\"/>";
    style("Title", "Title", title, "<w:b/><w:sz w:val=\"36\"/>");
    for (level, size) in (1..=6).zip([32, 28, 26, 24, 24, 24]) {
        style(
            &format!("Heading{level}"),
            &format!("heading {level}"),
            &format!(
                "<w:keepNext/><w:spacing w:before=\"240\" w:after=\"80\"/>\
                 <w:outlineLvl w:val=\"{}\"/>",
                level - 1
            ),
            &format!("<w:b/><w:sz w:val=\"{size}\"/>"),
        );
    }
    style("ListParagraph", "List Paragraph", "", "");
    style("ListBullet", "List Bullet", "", "");
    let bar = "<w:pBdr><w:left w:val=\"single\" w:sz=\"18\" w:space=\"8\" w:color=\"A0A0A0\"/>\
               </w:pBdr><w:ind w:left=\"240\"/>";
    style("Quote", "Quote", bar, "");
    let shade = "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F2F2F2\"/>\
                 <w:spacing w:after=\"0\"/>";
    style("Code", "Code", shade, MONO);
    let borders = borders();
    out.push_str(&format!(
        "<w:style w:type=\"table\" w:styleId=\"TableGrid\"><w:name w:val=\"Table Grid\"/>\
         <w:tblPr>{borders}<w:tblCellMar><w:left w:w=\"108\" \
         w:type=\"dxa\"/><w:right w:w=\"108\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr>\
         </w:style></w:styles>"
    ));
    out
}

fn numbering() -> String {
    let mut out = format!(
        "<w:numbering {MAIN}><w:abstractNum w:abstractNumId=\"0\">\
         <w:multiLevelType w:val=\"hybridMultilevel\"/>"
    );
    for level in 0..LEVELS {
        let left = INDENT * (u32::from(level) + 1);
        out.push_str(&format!(
            "<w:lvl w:ilvl=\"{level}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"bullet\"/>\
             <w:lvlText w:val=\"•\"/><w:lvlJc w:val=\"left\"/><w:pPr><w:ind w:left=\"{left}\" \
             w:hanging=\"{INDENT}\"/></w:pPr></w:lvl>"
        ));
    }
    out.push_str(
        "</w:abstractNum><w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num>\
         </w:numbering>",
    );
    out
}
