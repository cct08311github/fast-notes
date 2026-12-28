//! One page without any script, which loads nothing.

use super::{pieces, rules, Manner, Page};
use crate::paragraph::{Kind, Paragraph, Sign};

const STYLE: &str = "body{font:16px/1.7 'Microsoft JhengHei UI','Microsoft YaHei UI',sans-serif;\
max-width:46em;margin:2em auto;padding:0 1em;color:#1c2529}\
p{margin:.4em 0}code,pre{font-family:Consolas,monospace;background:#f0f3f5}\
pre{padding:.7em;overflow:auto}blockquote{margin:.4em 0;padding-left:1em;border-left:3px solid #9bb0b8}\
table{border-collapse:collapse;margin:.6em 0}td{border:1px solid #9bb0b8;padding:.3em .6em}\
.i{text-indent:-1.5em}.s{display:inline-block;width:1.5em;text-indent:0}.w{font-weight:bold}\
@media print{body{margin:0;max-width:none}}";

pub fn write(page: &Page, manner: Manner) -> String {
    let title = text(&(manner.words)(&page.title));
    let language = if manner.simplified {
        "zh-Hans"
    } else {
        "zh-Hant"
    };
    let mut out = format!(
        "<!DOCTYPE html>\n<html lang=\"{language}\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta http-equiv=\"Content-Security-Policy\" \
         content=\"default-src 'none'; style-src 'unsafe-inline'\">\n\
         <title>{title}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<h1>{title}</h1>\n"
    );
    let (mut table, mut code) = (false, false);
    for (at, line) in page.lines.iter().enumerate() {
        let row = line.kind == Kind::Table;
        if row != table {
            out.push_str(if row { "<table>\n" } else { "</table>\n" });
            table = row;
        }
        let words = |from, to| words(line, from, to, manner);
        let all = || words(0, line.text.len());
        match &line.kind {
            Kind::Fence => {
                // A browser drops one line end right after `<pre>`; this is the one.
                out.push_str(if code { "</pre>\n" } else { "<pre>\n" });
                code = !code;
            }
            Kind::Code => {
                out.push_str(&text(&(manner.words)(&line.text)));
                out.push('\n');
            }
            Kind::Rule => out.push_str("<hr>\n"),
            Kind::Heading(level) => {
                let level = level.saturating_add(1).min(6);
                out.push_str(&format!("<h{level}>{}</h{level}>\n", all()));
            }
            Kind::Quote => out.push_str(&format!("<blockquote>{}</blockquote>\n", all())),
            Kind::Item { depth, sign } => {
                let left = f32::from(*depth) * 1.5;
                let sign = match sign {
                    Sign::Bullet => "<span class=\"s\">•</span>".into(),
                    Sign::Number(number) => format!("<span class=\"s\">{}</span>", text(number)),
                    Sign::Task(false) => "<span class=\"s\">☐</span>".into(),
                    Sign::Task(true) => "<span class=\"s\">☑</span>".into(),
                    Sign::Word(word) => {
                        format!("<span class=\"w\">{}</span> ", (manner.words)(word))
                    }
                };
                out.push_str(&format!(
                    "<p class=\"i\" style=\"margin-left:{left}em\">{sign}{}</p>\n",
                    all()
                ));
            }
            Kind::Table if rules(&page.lines, at) => {}
            Kind::Table => {
                let cells = line.cells.iter();
                let cells = cells.map(|c| format!("<td>{}</td>", words(c.start, c.end)));
                out.push_str(&format!("<tr>{}</tr>\n", cells.collect::<String>()));
            }
            Kind::Text if line.text.trim().is_empty() => {}
            Kind::Text => out.push_str(&format!("<p>{}</p>\n", all())),
        }
    }
    if table {
        out.push_str("</table>\n");
    }
    if code {
        out.push_str("</pre>\n");
    }
    out.push_str("</body>\n</html>\n");
    out
}

fn words(line: &Paragraph, from: usize, to: usize, manner: Manner) -> String {
    let mut out = String::new();
    for (piece, run) in pieces(line, from, to) {
        let tags = [
            (run.style.bold, "b"),
            (run.style.italic, "i"),
            (run.style.strike, "s"),
            (run.code, "code"),
        ];
        let on = tags.iter().filter(|(on, _)| *on).map(|(_, tag)| tag);
        let open: String = on.clone().map(|tag| format!("<{tag}>")).collect();
        let close: String = on.rev().map(|tag| format!("</{tag}>")).collect();
        out.push_str(&format!("{open}{}{close}", text(&(manner.words)(piece))));
    }
    out
}

fn text(words: &str) -> String {
    let mut out = String::with_capacity(words.len());
    for c in words.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}
