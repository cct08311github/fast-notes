//! Text alone.

use super::{rules, Manner, Page};
use crate::paragraph::{Kind, Sign};

pub fn write(page: &Page, manner: Manner) -> String {
    let mut out = format!("{}\r\n\r\n", (manner.words)(&page.title));
    for (at, line) in page.lines.iter().enumerate() {
        if line.kind == Kind::Fence || rules(&page.lines, at) {
            continue;
        }
        if let Kind::Item { depth, sign } = &line.kind {
            out.push_str(&"  ".repeat(usize::from(depth.saturating_sub(1))));
            let sign = match sign {
                Sign::Bullet => "-",
                Sign::Number(number) => number,
                Sign::Task(false) => "[ ]",
                Sign::Task(true) => "[x]",
                Sign::Word(word) => word,
            };
            out.push_str(&(manner.words)(sign));
            out.push(' ');
        }
        let text = match line.kind {
            Kind::Rule => "--------".into(),
            Kind::Table => {
                let cells = line.cells.iter();
                let cells = cells.map(|cell| line.text.get(cell.clone()).unwrap_or_default());
                cells.map(str::trim).collect::<Vec<_>>().join("\t")
            }
            _ => line.text.clone(),
        };
        out.push_str((manner.words)(&text).trim_end());
        out.push_str("\r\n");
    }
    out
}
