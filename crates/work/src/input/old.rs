//! A weekly report written before, pasted to start the list of topics. Each is
//! confirmed by the user before anything is made of it.

/// A topic with what stood under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OldTopic {
    /// What was before the colon.
    pub title: String,
    /// What was behind it, and the lines that followed.
    pub lines: Vec<String>,
}

/// The pasted report taken apart.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OldReport {
    /// Lines before the first topic.
    pub before: Vec<String>,
    /// In the order written; a title may occur twice.
    pub topics: Vec<OldTopic>,
}

/// A title is at most this many characters.
const TITLE: usize = 30;
const BULLETS: &str = "-*+•·・●○◦‧▪▫■□◆◇►▶➢※–—";
const NUMERALS: &str = "一二三四五六七八九十";

/// Takes a pasted report apart.
pub fn split_report(text: &str) -> OldReport {
    let mut report = OldReport::default();
    for line in text.split(['\n', '\r']) {
        let line = unmarked(line.trim());
        if line.is_empty() {
            continue;
        }
        match heading(line) {
            Some((title, rest)) => {
                let lines = Vec::from_iter((!rest.is_empty()).then(|| rest.to_string()));
                let title = title.to_string();
                report.topics.push(OldTopic { title, lines });
            }
            None => match report.topics.last_mut() {
                Some(topic) => topic.lines.push(line.to_string()),
                None => report.before.push(line.to_string()),
            },
        }
    }
    report
}

/// The title and the rest of a line that starts a topic.
fn heading(line: &str) -> Option<(&str, &str)> {
    let mut near = line.char_indices().take(TITLE + 1);
    let (at, colon) = near.find(|&(at, c)| {
        matches!(c, ':' | '：') && !between_digits(line, at, c) && !in_address(line, at, c)
    })?;
    let title = line.get(..at)?.trim();
    let rest = line.get(at + colon.len_utf8()..)?.trim();
    (!title.is_empty()).then_some((title, rest))
}

/// `10:30` or `1：2`: a digit directly on both sides.
fn between_digits(line: &str, at: usize, colon: char) -> bool {
    let digit = |c: char| c.is_ascii_digit() || ('０'..='９').contains(&c);
    let before = line.get(..at).and_then(|text| text.chars().next_back());
    let after = line
        .get(at + colon.len_utf8()..)
        .and_then(|text| text.chars().next());
    before.is_some_and(digit) && after.is_some_and(digit)
}

/// A half width colon of `http://` and the like, or behind it up to the next blank.
/// One that a blank or nothing follows ends the address.
fn in_address(line: &str, at: usize, colon: char) -> bool {
    let rest = line.get(at + colon.len_utf8()..);
    let before = line.get(..at).unwrap_or_default();
    let word = before
        .rsplit(char::is_whitespace)
        .next()
        .unwrap_or_default();
    let ends = rest.is_none_or(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace));
    let inside = rest.is_some_and(|rest| rest.starts_with("//")) || word.contains("://");
    colon == ':' && !ends && inside
}

/// The line without the bullets and numbers in front of it.
fn unmarked(mut line: &str) -> &str {
    while let Some(rest) = bullet(line).or_else(|| number(line)) {
        line = rest.trim_start();
    }
    line
}

/// A sign before a digit is part of a figure.
fn bullet(line: &str) -> Option<&str> {
    let mut chars = line.chars();
    let mark = chars.next().filter(|c| BULLETS.contains(*c))?;
    let rest = chars.as_str();
    let signed = matches!(mark, '-' | '+') && rest.starts_with(|c: char| c.is_ascii_digit());
    (!signed).then_some(rest)
}

/// Strips `1.`, `2)`, `三、`, `(4)`, `（五）` or a circled number.
fn number(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix(|c| ('①'..='⑳').contains(&c)) {
        return Some(rest);
    }
    if let Some(inside) = line.strip_prefix(['(', '（']) {
        return count(inside)?.strip_prefix([')', '）']);
    }
    let rest = count(line)?;
    let mut chars = rest.chars();
    let end = chars.next().filter(|c| ".．、)）".contains(*c))?;
    let rest = chars.as_str();
    // `3.5` is a figure, not the third item.
    let decimal = matches!(end, '.' | '．') && rest.starts_with(|c: char| c.is_ascii_digit());
    (!decimal).then_some(rest)
}

/// What follows a number of one to three digits or numerals.
fn count(text: &str) -> Option<&str> {
    let digit = |c: char| c.is_ascii_digit() || NUMERALS.contains(c);
    let length: usize = text.chars().take(4).take_while(|&c| digit(c)).count();
    let at = text.char_indices().nth(length).map(|(at, _)| at)?;
    text.get(at..).filter(|_| (1..=3).contains(&length))
}
