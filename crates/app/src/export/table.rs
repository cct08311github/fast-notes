//! Rows and columns as a file of Excel or as CSV. There are no formulas: whatever a text
//! looks like, it stays one.

use fastnotes_core::date::Date;

use crate::paragraph::clean;

use super::word::text;
use super::xml::HEAD;
use super::zip;

/// Characters that Excel takes in one cell, counted as UTF-16 has them.
const LONGEST: usize = 32_767;
/// What ends the words of a cell that had more than that.
const CUT: &str = "…（太長，未完整匯出）";
/// The first day whose number is the same for all, as Excel thinks that 1900 had a
/// 29 February.
const MARCH_1900: i64 = 61;

/// A kind of file for a table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableFormat {
    /// Excel.
    Excel,
    /// Text with commas.
    Csv,
}

impl TableFormat {
    /// The end of the file name.
    pub fn extension(self) -> &'static str {
        match self {
            TableFormat::Excel => "xlsx",
            TableFormat::Csv => "csv",
        }
    }
}

/// What is in a cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cell {
    /// Words.
    Text(String),
    /// A day, which can be sorted and counted with.
    Day(Date),
    /// Of a hundred.
    Percent(u8),
    /// Nothing.
    Empty,
}

/// A table with its first row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    /// The columns with their widths, in characters.
    pub columns: Vec<(&'static str, u8)>,
    /// The rows below.
    pub rows: Vec<Vec<Cell>>,
}

/// The table as the content of a file.
pub fn write(mut table: Table, format: TableFormat) -> Vec<u8> {
    for cell in table.rows.iter_mut().flatten() {
        if let Cell::Text(words) = cell {
            *words = clean(words);
        }
    }
    match format {
        TableFormat::Excel => excel(&table),
        TableFormat::Csv => csv(&table).into_bytes(),
    }
}

/// Whether a spreadsheet could take the words for a formula. Such words get an
/// apostrophe before them in CSV, which cannot say that a cell is text.
pub fn risky(words: &str) -> bool {
    let odd = ['=', '+', '-', '@', '\t', '\r', '\n', '＝', '＋', '－', '＠'];
    // Blanks in front are dropped by some programs.
    words.starts_with(odd) || words.trim_start().starts_with(odd)
}

fn csv(table: &Table) -> String {
    let mut out = String::from("\u{feff}");
    let quoted = |words: &str| format!("\"{}\"", words.replace('"', "\"\""));
    let heads = table.columns.iter().map(|(name, _)| quoted(name));
    let line = |cells: Vec<String>| cells.join(",") + "\r\n";
    out.push_str(&line(heads.collect()));
    for row in &table.rows {
        let cells = row.iter().map(|cell| match cell {
            Cell::Text(words) if risky(words) => quoted(&format!("'{words}")),
            Cell::Text(words) => quoted(words),
            Cell::Day(day) => format!("{}/{}/{}", day.year(), day.month(), day.day()),
            Cell::Percent(percent) => format!("{percent}%"),
            Cell::Empty => String::new(),
        });
        out.push_str(&line(cells.collect()));
    }
    out
}

const SHEET: &str = "xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"";
const TYPES: &str = "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
<Default Extension=\"xml\" ContentType=\"application/xml\"/>\
<Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
<Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>\
<Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>\
</Types>";
const ROOT: &str = "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>\
</Relationships>";
const PARTS: &str = "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/>\
<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>\
</Relationships>";
/// The looks of cells by number: words, the first row, days, percentages.
const LOOKS: &str = "<numFmts count=\"1\"><numFmt numFmtId=\"164\" formatCode=\"yyyy/m/d\"/></numFmts>\
<fonts count=\"2\"><font><sz val=\"12\"/><name val=\"Microsoft JhengHei\"/></font>\
<font><b/><sz val=\"12\"/><name val=\"Microsoft JhengHei\"/></font></fonts>\
<fills count=\"3\"><fill><patternFill patternType=\"none\"/></fill>\
<fill><patternFill patternType=\"gray125\"/></fill>\
<fill><patternFill patternType=\"solid\"><fgColor rgb=\"FFE3EEF0\"/></patternFill></fill></fills>\
<borders count=\"1\"><border/></borders>\
<cellStyleXfs count=\"1\"><xf/></cellStyleXfs>\
<cellXfs count=\"4\">\
<xf numFmtId=\"49\" applyNumberFormat=\"1\" applyAlignment=\"1\"><alignment vertical=\"top\" wrapText=\"1\"/></xf>\
<xf numFmtId=\"49\" fontId=\"1\" fillId=\"2\" applyNumberFormat=\"1\" applyFont=\"1\" applyFill=\"1\"/>\
<xf numFmtId=\"164\" applyNumberFormat=\"1\" applyAlignment=\"1\"><alignment horizontal=\"left\" vertical=\"top\"/></xf>\
<xf numFmtId=\"9\" applyNumberFormat=\"1\" applyAlignment=\"1\"><alignment vertical=\"top\"/></xf>\
</cellXfs><cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles>";

fn excel(table: &Table) -> Vec<u8> {
    let last = column(table.columns.len().saturating_sub(1));
    let all = format!("$A$1:${last}${}", table.rows.len() + 1);
    let book = format!(
        "<workbook {SHEET} xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/\
         relationships\"><sheets><sheet name=\"工作\" sheetId=\"1\" r:id=\"rId1\"/></sheets>\
         <definedNames><definedName name=\"_xlnm._FilterDatabase\" localSheetId=\"0\" \
         hidden=\"1\">工作!{all}</definedName></definedNames></workbook>"
    );
    let styles = format!("<styleSheet {SHEET}>{LOOKS}</styleSheet>");
    let sheet = sheet(table, &all.replace('$', ""));
    let part = |text: &str| format!("{HEAD}{text}").into_bytes();
    let files = [
        ("[Content_Types].xml", part(TYPES)),
        ("_rels/.rels", part(ROOT)),
        ("xl/workbook.xml", part(&book)),
        ("xl/_rels/workbook.xml.rels", part(PARTS)),
        ("xl/worksheets/sheet1.xml", part(&sheet)),
        ("xl/styles.xml", part(&styles)),
    ];
    let files: Vec<(&str, &[u8])> = files.iter().map(|(n, c)| (*n, c.as_slice())).collect();
    zip::pack(&files)
}

fn sheet(table: &Table, all: &str) -> String {
    // The first row stays in sight.
    let mut out = format!(
        "<worksheet {SHEET}><sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"1\" \
         topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/></sheetView>\
         </sheetViews><cols>"
    );
    for (at, (_, wide)) in table.columns.iter().enumerate() {
        let at = at + 1;
        out.push_str(&format!(
            "<col min=\"{at}\" max=\"{at}\" width=\"{wide}\" customWidth=\"1\"/>"
        ));
    }
    out.push_str("</cols><sheetData>");
    let heads = table.columns.iter();
    let heads: Vec<Cell> = heads.map(|(name, _)| Cell::Text((*name).into())).collect();
    row(&heads, 1, 1, &mut out);
    for (at, cells) in table.rows.iter().enumerate() {
        row(cells, at + 2, 0, &mut out);
    }
    out + &format!("</sheetData><autoFilter ref=\"{all}\"/></worksheet>")
}

fn row(cells: &[Cell], number: usize, look: u8, out: &mut String) {
    out.push_str(&format!("<row r=\"{number}\">"));
    for (at, cell) in cells.iter().enumerate() {
        let place = format!("{}{number}", column(at));
        match cell {
            Cell::Empty => {}
            Cell::Text(words) => out.push_str(&words_cell(words, &place, look)),
            Cell::Day(day) => match serial(*day) {
                Some(days) => out.push_str(&format!("<c r=\"{place}\" s=\"2\"><v>{days}</v></c>")),
                None => out.push_str(&words_cell(&day.to_string(), &place, look)),
            },
            Cell::Percent(percent) => {
                let share = f32::from(*percent) / 100.0;
                out.push_str(&format!("<c r=\"{place}\" s=\"3\"><v>{share}</v></c>"));
            }
        }
    }
    out.push_str("</row>");
}

fn words_cell(words: &str, place: &str, look: u8) -> String {
    let long = |words: &str| words.chars().map(char::len_utf16).sum::<usize>();
    let words: String = match long(words) <= LONGEST {
        true => words.into(),
        false => {
            let mut room = LONGEST - long(CUT);
            let fits = words.chars().take_while(|c| {
                let left = room.checked_sub(c.len_utf16());
                room = left.unwrap_or(0);
                left.is_some()
            });
            fits.chain(CUT.chars()).collect()
        }
    };
    // `_x000D_` would be read as the character of that number.
    let words = text(&words.replace("_x", "_x005F_x"));
    format!(
        "<c r=\"{place}\" s=\"{look}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{words}\
         </t></is></c>"
    )
}

/// The day as Excel counts them.
fn serial(day: Date) -> Option<i64> {
    let days = i64::from(Date::new(1900, 3, 1)?.days_until(day));
    (days >= 0).then_some(days + MARCH_1900)
}

/// The letters of a column; more than 26 are not needed.
fn column(at: usize) -> char {
    char::from(b'A' + at.min(25) as u8)
}
