//! Markdown for other programs, without the fields and ids that only this one reads.

use super::{inert_line, pieces, rules, Manner, Page};
use crate::paragraph::{Kind, Paragraph, Sign};

pub fn write(page: &Page, manner: Manner) -> String {
    let title = heading(text(&(manner.words)(&page.title)));
    let mut out = format!("# {title}\n\n");
    let mut table = false;
    let mut before = &Kind::Text;
    // The signs around the code that is being written.
    let mut fence: Option<String> = None;
    for (at, line) in page.lines.iter().enumerate() {
        let row = line.kind == Kind::Table;
        if row && rules(&page.lines, at) {
            // Written after the first row, where a table has to have it.
            continue;
        }
        if line.kind == Kind::Text && line.text.trim().is_empty() {
            before = &Kind::Text;
            table = false;
            continue;
        }
        // Lines are paragraphs here; there, only a blank line ends one.
        let same = matches!(
            (&line.kind, before),
            (Kind::Item { .. }, Kind::Item { .. })
                | (Kind::Table, Kind::Table)
                | (Kind::Quote, Kind::Quote)
                | (Kind::Code | Kind::Fence, Kind::Code | Kind::Fence)
        );
        if !same && !out.ends_with("\n\n") {
            out.push('\n');
        }
        before = &line.kind;
        match &line.kind {
            Kind::Heading(level) => {
                // The title is the only heading of the first level.
                let level = usize::from(*level).saturating_add(1).min(6);
                out.push_str(&"#".repeat(level));
                out.push(' ');
            }
            Kind::Item { depth, sign } => {
                out.push_str(&"    ".repeat(usize::from(depth.saturating_sub(1))));
                match sign {
                    Sign::Bullet => out.push_str("- "),
                    Sign::Number(number) => {
                        out.push_str(number);
                        out.push(' ');
                    }
                    Sign::Task(done) => out.push_str(if *done { "- [x] " } else { "- [ ] " }),
                    Sign::Word(word) => {
                        out.push_str(&format!("- **{}** ", (manner.words)(word)));
                    }
                }
            }
            Kind::Quote => out.push_str("> "),
            Kind::Fence => {
                let start = fence.take();
                let signs = start.clone().unwrap_or_else(|| {
                    let code = page.lines.get(at + 1..).unwrap_or_default().iter();
                    let code = code.take_while(|line| line.kind == Kind::Code);
                    let most = code.map(|line| backticks(&line.text)).max();
                    "`".repeat(most.unwrap_or(0).max(2) + 1)
                });
                out.push_str(&signs);
                fence = start.is_none().then_some(signs);
            }
            Kind::Rule => out.push_str("---"),
            Kind::Code => out.push_str(&inert_line(&(manner.words)(&line.text))),
            Kind::Table => {
                let cells = line.cells.iter();
                let cells = cells.map(|cell| words(line, cell.start, cell.end, manner));
                let cells: Vec<String> = cells.map(|cell| cell.trim().to_string()).collect();
                out.push_str(&format!("| {} |", cells.join(" | ")));
                if !table {
                    out.push_str(&format!("\n|{}", " --- |".repeat(cells.len())));
                }
            }
            Kind::Text => {}
        }
        table = row;
        if !matches!(
            line.kind,
            Kind::Table | Kind::Code | Kind::Fence | Kind::Rule
        ) {
            // A blank before a field that is not shown.
            let all = words(line, 0, line.text.len(), manner);
            let all = all.trim_end();
            match line.kind {
                Kind::Heading(_) => out.push_str(&heading(all.into())),
                _ => out.push_str(all),
            }
        }
        out.push('\n');
    }
    out
}

fn words(line: &Paragraph, from: usize, to: usize, manner: Manner) -> String {
    let mut out = String::new();
    for (piece, run) in pieces(line, from, to) {
        let piece = (manner.words)(piece);
        if run.code {
            // Others may not take it for code.
            let piece = inert_line(&piece);
            // A table is cut at its bars before code is looked for.
            let piece = match line.kind {
                Kind::Table => piece.replace('|', "\\|"),
                _ => piece,
            };
            // As many backticks as it takes to hold those inside.
            let most = backticks(&piece);
            let ticks = "`".repeat(most + 1);
            let pad = if most > 0 { " " } else { "" };
            out.push_str(&format!("{ticks}{pad}{piece}{pad}{ticks}"));
            continue;
        }
        // Marks have to touch the words, not the blanks around them.
        let inner = piece.trim();
        let start = piece.len() - piece.trim_start().len();
        out.push_str(&piece[..start]);
        if !inner.is_empty() {
            let mut mark = String::new();
            for (on, sign) in [
                (run.style.strike, "~~"),
                (run.style.bold, "**"),
                (run.style.italic, "*"),
            ] {
                mark.push_str(if on { sign } else { "" });
            }
            let back: String = mark.chars().rev().collect();
            out.push_str(&format!("{mark}{}{back}", text(inner)));
        }
        out.push_str(&piece[start + inner.len()..]);
    }
    out
}

/// The `#` at the end of a heading would be taken for its close.
fn heading(mut words: String) -> String {
    let before = words.trim_end_matches('#');
    if before.len() < words.len() && (before.is_empty() || before.ends_with([' ', '\t'])) {
        words.insert(words.len() - 1, '\\');
    }
    words
}

/// The most backticks in a row.
fn backticks(text: &str) -> usize {
    let runs = text.split(|c| c != '`').map(str::len);
    runs.max().unwrap_or(0)
}

/// Words that stay words: every sign that could begin something is escaped.
fn text(words: &str) -> String {
    let mut out = String::with_capacity(words.len());
    for (at, c) in words.char_indices() {
        let anywhere = matches!(
            c,
            '\\' | '`' | '*' | '_' | '~' | '[' | ']' | '<' | '>' | '|' | '&'
        );
        let first = at == 0 && matches!(c, '#' | '-' | '+' | '=');
        let number =
            matches!(c, '.' | ')') && at > 0 && words[..at].chars().all(|c| c.is_ascii_digit());
        if anywhere || first || number {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
