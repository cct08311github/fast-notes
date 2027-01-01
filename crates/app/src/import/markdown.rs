//! Markdown as others write it, made into the text of a note.
//!
//! First a file is taken apart into lines, with what Logseq says about them in lines of
//! their own. Once all files are read and it is known what the names in them stand for,
//! the text is written anew: every piece that is not a mark goes through [`escape`].

use std::collections::HashSet;

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{
    escape, Anchor, Document, Due, InlineKind, Limit, Mark, Repeat, State,
};
use fastnotes_note::{File, MAX_ITEMS};
use fastnotes_vault::Error;
use serde_json::Value;

use super::shown::decoded;
use super::{blank, limited, short, stem, Body, Found, Maker, Names, Source};
use crate::export::{live, FILES};
use crate::files::is_picture;

/// A line longer than this is taken as plain words, so that nothing can take long.
const LONG: usize = 16 * 1024;
/// How deep lists go.
const DEEP: usize = 31;
/// How far the end of a link or a format is looked for.
const FAR: usize = 2 * 1024;
/// How many formats may be within each other.
const NESTED: usize = 8;

/// The text of a file, taken apart.
#[derive(Default)]
pub struct Page {
    parts: Vec<Part>,
    /// The program itself wrote it, so it means here what it meant there.
    own: bool,
}

enum Part {
    Line(Line),
    /// A block of code with the name of its language.
    Code(String, Vec<String>),
    /// A line of a block of code, or one of its ends, as this program wrote it.
    Kept(String),
}

#[derive(Default)]
struct Line {
    text: String,
    /// What Logseq calls it.
    block: Option<String>,
    /// From lines below it.
    scheduled: Option<Date>,
    deadline: Option<Date>,
    /// What those lines say beyond a day.
    also: Vec<String>,
}

/// The header written by the Markdown archive exporter. It identifies the layout
/// only. An id alone is common in other Markdown collections.
pub(super) fn exported(bytes: &[u8]) -> bool {
    let mut head = bytes.split(|&b| b == b'\n');
    let keys = [
        "title: ",
        "kind: ",
        "tags: ",
        "aliases: ",
        "space: ",
        "created: ",
        "changed: ",
    ];
    if head.next() != Some(b"---".as_slice()) {
        return false;
    }
    for key in keys {
        let field = head
            .next()
            .is_some_and(|line| line.starts_with(key.as_bytes()));
        if !field {
            return false;
        }
    }
    let id = head.next().and_then(|line| std::str::from_utf8(line).ok());
    let id = id.and_then(|line| line.strip_prefix("id: \"")?.strip_suffix('"'));
    id.and_then(Id::parse).is_some() && head.next() == Some(b"---".as_slice())
}

/// Reads one file.
pub fn read(file: &Source, text: &str, now: u64) -> Found {
    let mut head = Head::default();
    let text = head.front(text);
    let own = head.id.is_some();
    let parts = if own {
        // It is set between a blank line and an end.
        let text = text.strip_prefix('\n').unwrap_or(text);
        let text = text.strip_suffix('\n').unwrap_or(text);
        // Takes back what the export added.
        let lines = live(text.split('\n').map(String::from).collect());
        own_parts(&lines.join("\n"))
    } else {
        parts(text, &mut head)
    };
    let mut page = Page { parts, own };
    let (name, journal) = called(&file.name);
    let title = head.title.unwrap_or_else(|| name.clone());
    let mut note = blank(file, &title, now);
    let created = head.created.or_else(|| midnight(journal?));
    note.created_ms = created.unwrap_or(note.created_ms);
    if !own {
        page.drop_title(&note.title);
        if name != title {
            head.aliases.push(name.clone());
        }
    }
    let other = head.other.iter().map(|text| escaped_start(text));
    let mut other: Vec<String> = other.collect();
    if !other.is_empty() {
        other.push(String::new());
    }
    let other = other.into_iter().map(|text| {
        Part::Line(Line {
            text,
            ..Line::default()
        })
    });
    page.parts.splice(..0, other);
    let (aliases, cut_aliases) = limited(head.aliases);
    note.aliases = aliases;
    note.aliases.retain(|alias| *alias != note.title);
    let (tags, cut_tags) = limited(head.tags);
    Found {
        file: file.name.clone(),
        name,
        id: head.id,
        note,
        tags,
        cut: cut_aliases + cut_tags,
        changed: false,
        retimed: false,
        unchecked: false,
        body: Body::Page(page),
    }
}

/// What a page in a file of this name is called, and the day if it is a journal.
pub(super) fn called(file: &str) -> (String, Option<Date>) {
    // How Logseq writes the names of files.
    let name = stem(file)
        .replace("___", "/")
        .replace("%2F", "/")
        .replace("%3A", ":");
    let journal = Date::parse(&name.replace('_', "-")).filter(|_| name.len() == 10);
    (journal.map_or(name, |day| day.to_string()), journal)
}

fn midnight(day: Date) -> Option<u64> {
    let days = Date::new(1970, 1, 1)?.days_until(day);
    Some(u64::try_from(days).ok()? * 86_400_000)
}

/// A day, with the time of day if it is written as the program itself does.
fn moment(text: &str) -> Option<u64> {
    let day = midnight(Date::parse(text.get(..10)?)?)?;
    let time = text
        .get(10..)
        .and_then(|t| t.strip_prefix('T')?.strip_suffix('Z'));
    let time = time.and_then(|time| {
        let parts = time.split(':').map(|part| part.parse::<u64>().ok());
        match parts.collect::<Option<Vec<_>>>()?.as_slice() {
            [h @ 0..24, m @ 0..60, s @ 0..60] => Some(h * 3600 + m * 60 + s),
            _ => None,
        }
    });
    Some(day + time.unwrap_or(0) * 1000)
}

/// What a file says about itself.
#[derive(Default)]
struct Head {
    title: Option<String>,
    tags: Vec<String>,
    aliases: Vec<String>,
    /// In UTC milliseconds.
    created: Option<u64>,
    id: Option<Id>,
    /// What is not known here, as it was written.
    other: Vec<String>,
}

impl Head {
    /// Reads the part between two lines of `---` at the start and gives the rest.
    fn front<'a>(&mut self, text: &'a str) -> &'a str {
        let Some(rest) = text.strip_prefix("---\n") else {
            return text;
        };
        let mut at = 0;
        let mut lines = Vec::new();
        for line in rest.split_inclusive('\n') {
            at += line.len();
            let line = line.trim_end();
            if line == "---" || line == "..." {
                self.yaml(&lines);
                return rest.get(at..).unwrap_or_default();
            }
            lines.push(line);
        }
        // It has no end, so it was a rule.
        text
    }

    /// Only names with a value, a list in brackets or one with a line for each. All else
    /// stays as it was written.
    fn yaml(&mut self, lines: &[&str]) {
        // Some names are the program's own only in a file that is.
        self.id = lines.iter().find_map(|line| {
            let values = listed(line.strip_prefix("id:")?.trim());
            Id::parse(values.first()?)
        });
        let mut lines = lines.iter().peekable();
        while let Some(line) = lines.next() {
            let named = line
                .split_once(':')
                .filter(|(name, _)| !name.is_empty() && !name.starts_with([' ', '-', '#', '\t']));
            let Some((name, value)) = named else {
                if !line.trim().is_empty() {
                    self.other.push(line.to_string());
                }
                continue;
            };
            let value = value.trim();
            let mut values = listed(value);
            let mut written = vec![line.to_string()];
            // Whether all that is below it is a list of values.
            let mut list = true;
            if value.is_empty() {
                let below = |line: &&&str| {
                    line.starts_with([' ', '\t']) || line.trim_start().starts_with("- ")
                };
                while let Some(line) = lines.next_if(below) {
                    written.push(line.to_string());
                    match line.trim_start().strip_prefix("- ") {
                        Some(value) => values.push(unquoted(value)),
                        None => list = false,
                    }
                }
                if written.len() == 1 {
                    continue;
                }
            }
            if !list || !self.take(name.trim(), &values) {
                self.other.append(&mut written);
            }
        }
    }

    /// Whether this is something that is kept in another way.
    fn take(&mut self, name: &str, values: &[String]) -> bool {
        let first = values.first().map(String::as_str).unwrap_or_default();
        let bare = |name: &String| {
            let name = name.trim().trim_start_matches('#');
            let inner = name.strip_prefix("[[").and_then(|n| n.strip_suffix("]]"));
            inner.unwrap_or(name).to_string()
        };
        match name.to_lowercase().as_str() {
            "title" if !short(first).is_empty() => self.title = Some(first.into()),
            "tags" | "tag" => self.tags.extend(values.iter().map(bare)),
            "aliases" | "alias" => self.aliases.extend(values.iter().map(bare)),
            "created" | "date" => match moment(first) {
                Some(day) => self.created = Some(day),
                None => return false,
            },
            "id" => match Id::parse(first) {
                Some(id) => self.id = Some(id),
                None => return false,
            },
            // The program writes these; they follow from the rest or are of no use here.
            "kind" | "space" | "changed" => return self.id.is_some(),
            _ => return false,
        }
        true
    }
}

/// The values in `a`, `a, b` or `["a", "b"]`.
fn listed(value: &str) -> Vec<String> {
    if value.is_empty() {
        return Vec::new();
    }
    // One name in `[[ ]]`, such as `[[Smith, John]]`, however many commas it has.
    let linked = value.strip_prefix("[[").and_then(|v| v.strip_suffix("]]"));
    if linked.is_some_and(|name| !name.contains(['[', ']'])) {
        return vec![value.into()];
    }
    // Several of them without brackets around all, which would else be taken for those.
    if value.starts_with("[[") {
        let links = separated(value, &[',']);
        let whole = |link: &String| {
            let name = link.strip_prefix("[[").and_then(|v| v.strip_suffix("]]"));
            name.is_some_and(|name| !name.trim().is_empty() && !name.contains(['[', ']']))
        };
        if links.len() > 1 && links.iter().all(whole) {
            return links;
        }
    }
    // What this program writes is JSON.
    match serde_json::from_str(value) {
        Ok(Value::String(one)) => return vec![one],
        Ok(Value::Array(all)) => {
            let all = all.into_iter().map(|one| match one {
                Value::String(one) => one,
                other => other.to_string(),
            });
            return all.collect();
        }
        Ok(Value::Null) => return Vec::new(),
        _ => {}
    }
    match value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        // `[[a]]` is a link and not a list.
        Some(inner) if !(inner.starts_with('[') && separated(inner, &[',']).len() == 1) => {
            separated(inner, &[','])
        }
        _ => vec![unquoted(value)],
    }
}

/// The values between separators, none of which counts within quotes or `[[ ]]`.
fn separated(list: &str, by: &[char]) -> Vec<String> {
    let mut values = Vec::new();
    let mut from = 0;
    // Up to here is within quotes.
    let mut quoted = 0;
    // Where the last search for the end of each kind of quote began and ended, and
    // whether that end can close a value.
    let mut ends = [(0, 0, false); 2];
    let mut links = 0_usize;
    let mut before = ' ';
    // Whether nothing but blanks is in this value so far.
    let mut empty = true;
    for (at, c) in list.char_indices() {
        match c {
            _ if at < quoted => {}
            // Without its end, a quote is a character like any other, as in `'90s`.
            '"' | '\'' if empty => {
                let (began, end, closes) = &mut ends[usize::from(c == '"')];
                if at < *began || at >= *end {
                    (*began, *end) = (at, unpaired(list, at + 1, c));
                    // Looked at once: what is blank behind it may be long.
                    let after = list.get(*end + 1..).map(str::trim_start);
                    *closes = after.is_some_and(|after| after.is_empty() || after.starts_with(by));
                }
                if *closes {
                    quoted = *end + 1;
                }
            }
            '[' if before == '[' => links += 1,
            ']' if before == ']' => links = links.saturating_sub(1),
            c if by.contains(&c) && links == 0 => {
                values.push(unquoted(list.get(from..at).unwrap_or_default()));
                from = at + c.len_utf8();
                empty = true;
                before = c;
                continue;
            }
            _ => {}
        }
        empty &= c.is_whitespace();
        // Three in a row are not two pairs.
        before = match c {
            '[' | ']' if before == c => ' ',
            c => c,
        };
    }
    values.push(unquoted(list.get(from..).unwrap_or_default()));
    values
}

/// Where the first `quote` from `from` is that neither is doubled within single quotes nor
/// has a backslash within double quotes; the length of the list if there is none.
fn unpaired(list: &str, from: usize, quote: char) -> usize {
    let mut rest = list.get(from..).unwrap_or_default().char_indices();
    let mut rest = std::iter::from_fn(|| rest.next()).peekable();
    while let Some((at, c)) = rest.next() {
        if quote == '"' && c == '\\' {
            rest.next();
        } else if c == quote && (quote == '"' || rest.next_if(|(_, c)| *c == quote).is_none()) {
            return from + at;
        }
    }
    list.len()
}

fn unquoted(value: &str) -> String {
    let value = value.trim();
    let inner = |quote| value.strip_prefix(quote)?.strip_suffix(quote);
    if let Some(inner) = inner('\'') {
        return inner.replace("''", "'");
    }
    let Some(inner) = inner('"') else {
        return value.into();
    };
    // Only what stands for a quote or a backslash; another stays as written.
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        let next = (c == '\\').then(|| chars.next_if(|c| matches!(c, '"' | '\\')));
        out.push(next.flatten().unwrap_or(c));
    }
    out
}

/// A run of at least three of these at the start.
fn fence(line: &str) -> Option<(char, usize)> {
    let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let count = line.chars().take_while(|c| *c == mark).count();
    let rest = line.get(count..)?;
    (count >= 3 && !rest.contains('`')).then_some((mark, count))
}

/// The marker of a list item with the blank after it.
fn marker(line: &str) -> Option<&str> {
    let first = line.chars().next()?;
    let end = match first {
        '-' | '*' | '+' => 1,
        '0'..='9' => {
            let digits = line.bytes().take_while(u8::is_ascii_digit).count();
            let after = line.as_bytes().get(digits);
            if digits > 9 || !matches!(after, Some(b'.' | b')')) {
                return None;
            }
            digits + 1
        }
        _ => return None,
    };
    match line.as_bytes().get(end) {
        None => Some(line),
        Some(b' ' | b'\t') => line.get(..end + 1),
        Some(_) => None,
    }
}

/// `name:: value`, as Logseq has it.
fn property(line: &str) -> Option<(&str, &str)> {
    let (name, value) = line.split_once("::")?;
    let plain = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/');
    let good = !name.is_empty() && name.len() <= 64 && name.chars().all(plain);
    let apart = value.is_empty() || value.starts_with(' ');
    (good && apart).then_some((name, value.trim()))
}

/// The lines of a text that this program wrote. Code is told apart exactly as the program
/// does, so it can stay as it is.
fn own_parts(text: &str) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut lines = text.split('\n');
    while let Some(line) = lines.next() {
        if let Some(('`', count)) = fence(line) {
            parts.push(Part::Kept(line.into()));
            for line in lines.by_ref() {
                parts.push(Part::Kept(line.into()));
                let rest = line.trim_start_matches('`');
                let closes = rest.trim_start_matches([' ', '\t']).is_empty();
                if line.len() - rest.len() >= count && closes {
                    break;
                }
            }
            continue;
        }
        parts.push(Part::Line(Line {
            text: line.to_string(),
            ..Line::default()
        }));
    }
    parts
}

fn parts(text: &str, head: &mut Head) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    // The last line in them with words, so that a property need not look for it.
    let mut last: Option<usize> = None;
    // The list item that is read: how far it is set in, and its first line, which it
    // does not have if it begins with code.
    let mut within: Option<(usize, Option<usize>)> = None;
    let mut lines = text.trim_end().split('\n');
    // Until something else is said, properties are of the page.
    let mut begun = false;
    // No end of a log comes before the next item, so none is looked for again.
    let mut endless = false;
    while let Some(line) = lines.next() {
        let bare = line.trim();
        endless &= marker(bare).is_none();
        if bare == ":LOGBOOK:" && !endless {
            // When a task was worked on. Without its end it is words like any other.
            let block = lines.clone().map(str::trim);
            let mut block = block.take_while(|line| marker(line).is_none());
            if block.any(|line| line == ":END:") {
                lines.by_ref().find(|line| line.trim() == ":END:");
                continue;
            }
            endless = true;
        }
        let item = marker(bare).unwrap_or_default();
        let after = bare.get(item.len()..).unwrap_or_default();
        let indent = line.len() - line.trim_start().len();
        if !item.is_empty() {
            let first = fence(after).is_none().then_some(parts.len());
            within = Some((indent, first));
        } else if !bare.is_empty() && within.is_some_and(|(set, _)| indent <= set) {
            within = None;
        }
        if let Some((mark, count)) = fence(after) {
            begun = true;
            let info = after.trim_start_matches(mark).trim().to_string();
            let mut code = Vec::new();
            for line in lines.by_ref() {
                let inner = line.trim();
                if fence(inner).is_some_and(|(m, c)| m == mark && c >= count && inner.len() == c) {
                    break;
                }
                // No more than the block itself is set in.
                let blank = |c: char| matches!(c, ' ' | '\t');
                let set = line.chars().take_while(|c| blank(*c)).count();
                let own = indent + item.len();
                code.push(line.get(set.min(own)..).unwrap_or_default().to_string());
            }
            parts.push(Part::Code(info, code));
            // What follows belongs to the code, not to a line above it.
            last = None;
            continue;
        }
        if let Some((name, value)) = property(after) {
            // An id is that of the whole item, so it goes to its first line.
            let named = match within.filter(|_| name == "id") {
                Some((_, first)) => first,
                None => last,
            };
            let above = match named.and_then(|at| parts.get_mut(at)) {
                Some(Part::Line(line)) => Some(line),
                _ => None,
            };
            let known = match (name, above) {
                ("id", Some(line)) if item.is_empty() => {
                    line.block = Some(value.to_lowercase());
                    true
                }
                ("collapsed" | "heading" | "background-color", _) => true,
                // There is no line of this item to call by it.
                ("id", None) if item.is_empty() && matches!(within, Some((_, None))) => true,
                _ if name.starts_with("logseq.") => true,
                _ if !begun => {
                    let values = separated(value, &[',', '，']);
                    match name {
                        _ if value.is_empty() => true,
                        "title" => head.take(name, &[value.into()]),
                        _ => head.take(name, &values),
                    }
                }
                _ => false,
            };
            if !known {
                let text = line.replacen("::", "：", 1);
                last = Some(parts.len());
                parts.push(Part::Line(Line {
                    text,
                    ..Line::default()
                }));
            }
            continue;
        }
        if let Some(above) = last.filter(|at| at + 1 == parts.len()) {
            if let Some(Part::Line(above)) = parts.get_mut(above) {
                if time(bare, above) {
                    continue;
                }
            }
        }
        begun |= !after.is_empty();
        // A line of these makes the one above a heading.
        if bare.len() >= 2 && bare.bytes().all(|b| b == b'=') {
            if let Some(Part::Line(above)) = parts.last_mut() {
                let words = above.text.trim();
                if !words.is_empty() && marker(words).is_none() && !words.starts_with('#') {
                    above.text = format!("# {words}");
                    continue;
                }
            }
        }
        if !bare.is_empty() {
            last = Some(parts.len());
        }
        parts.push(Part::Line(Line {
            text: line.to_string(),
            ..Line::default()
        }));
    }
    parts
}

/// Takes a day that Logseq puts below a line, if the line is one.
fn time(bare: &str, above: &mut Line) -> bool {
    let scheduled = bare.strip_prefix("SCHEDULED: <");
    let Some(rest) = scheduled.or_else(|| bare.strip_prefix("DEADLINE: <")) else {
        return false;
    };
    let Some(day) = rest.get(..10).and_then(Date::parse) else {
        return false;
    };
    let place = match scheduled.is_some() {
        true => &mut above.scheduled,
        false => &mut above.deadline,
    };
    // The day and the name of the day are all that is known. A second one, a time or how
    // it repeats stays as words.
    let plain = rest.strip_suffix('>').is_some_and(|inner| {
        let after = inner.get(10..).unwrap_or_default().trim();
        after.chars().all(char::is_alphabetic)
    });
    if !plain || place.is_some() {
        above.also.push(bare.to_string());
    }
    place.get_or_insert(day);
    true
}

/// Words that begin nothing in Markdown.
fn escaped_start(text: &str) -> String {
    match text
        .trim_start()
        .starts_with(['#', '>', '|', '-', '*', '+'])
    {
        true => format!("\\{}", text.trim_start()),
        false => text.to_string(),
    }
}

impl Page {
    /// The text of a note of this program.
    pub fn own(text: &str) -> Page {
        Page {
            parts: own_parts(text),
            own: true,
        }
    }

    /// A first heading that only says the title again goes, and with it blank lines and
    /// empty headings.
    fn drop_title(&mut self, title: &str) {
        let mut title = title;
        // How many parts go, counted first so that they are taken out in one step.
        let mut gone = 0;
        while let Some(Part::Line(line)) = self.parts.get(gone) {
            if !line.text.trim().is_empty() {
                let heading = line.text.strip_prefix("# ");
                if line.block.is_some() || heading.is_none_or(|h| h.trim() != title) {
                    break;
                }
                title = "";
            }
            gone += 1;
        }
        self.parts.drain(..gone);
    }

    /// The lines that Logseq has a name for, with the name they get here.
    pub fn blocks(&self) -> impl Iterator<Item = (String, Anchor)> + '_ {
        self.parts.iter().filter_map(|part| match part {
            Part::Line(line) => {
                let block = line.block.as_ref()?;
                Some((block.clone(), block_name(block)?))
            }
            Part::Code(..) | Part::Kept(_) => None,
        })
    }

    /// The text of the note and the files in it. `page` is the name of the file it is from.
    pub fn write(
        &self,
        page: &str,
        names: &mut Names,
        make: &mut dyn Maker,
    ) -> Result<(String, Vec<File>), Error> {
        let mut out = String::new();
        let mut files = Vec::new();
        let mut taken = HashSet::new();
        // How far the lists above are set in, outermost first.
        let mut open: Vec<usize> = Vec::new();
        for part in &self.parts {
            match part {
                Part::Code(info, lines) => {
                    let inner = lines.iter().filter_map(|line| fence(line)).map(|(_, n)| n);
                    let ticks = "`".repeat(inner.max().map_or(3, |n| n + 1));
                    let info = info.replace(['`', '\\'], "");
                    out.push_str(&format!("{ticks}{info}\n"));
                    for line in lines {
                        out.push_str(line);
                        out.push('\n');
                    }
                    out.push_str(&ticks);
                }
                Part::Kept(line) => out.push_str(line),
                Part::Line(line) => {
                    let mut writer = Writer {
                        page,
                        names,
                        make,
                        files: &mut files,
                        out: String::new(),
                        own: self.own,
                        seen: 0,
                        begun: Begun::Marks,
                        added: Vec::new(),
                    };
                    writer.line(line, &mut open, &mut taken)?;
                    out.push_str(&writer.finish());
                }
            }
            out.push('\n');
        }
        out.pop();
        Ok((out, files))
    }
}

/// The first digits of what Logseq calls a line, which are random.
fn block_name(block: &str) -> Option<Anchor> {
    let digits = block.chars().filter(char::is_ascii_hexdigit);
    let digits: String = digits.take(16).collect();
    Anchor::parse(&digits).filter(|_| digits.len() == 16)
}

/// Writes one line.
struct Writer<'a, 'b> {
    page: &'a str,
    names: &'a mut Names,
    make: &'a mut (dyn Maker + 'b),
    files: &'a mut Vec<File>,
    out: String,
    own: bool,
    /// How much of `out` has gone into `begun`.
    seen: usize,
    begun: Begun,
    /// Where [`escape`] put backslashes into `out`.
    added: Vec<usize>,
}

/// What a line has begun with so far, as far as escaping what follows cares.
#[derive(Clone, Copy)]
enum Begun {
    /// Nothing but blanks and marks of a start.
    Marks,
    /// The same and then digits.
    Digits,
    /// More of these, in any order.
    Other,
    /// Words.
    Words,
}

impl Begun {
    fn after(self, c: char) -> Begun {
        match (self, c) {
            (Begun::Words, _) => Begun::Words,
            _ if !(c.is_ascii_digit() || " \t#-+>".contains(c)) => Begun::Words,
            (Begun::Marks, ' ' | '\t' | '#' | '-' | '+' | '>') => Begun::Marks,
            (Begun::Marks | Begun::Digits, '0'..='9') => Begun::Digits,
            _ => Begun::Other,
        }
    }
}

/// What stands at the end of a line, in the order it is written.
#[derive(Default)]
struct Fields {
    due: Option<Due>,
    limit: Option<Limit>,
    project: Option<Id>,
    focus: Option<Id>,
    repeat: Option<Repeat>,
    done: Option<Date>,
    replaces: Option<Anchor>,
    on: Option<Date>,
    name: Option<Anchor>,
    /// Those whose value is not known here.
    lost: Vec<String>,
}

impl Writer<'_, '_> {
    /// The line. Where this program wrote it, it is left without the backslashes added
    /// here if that reads the same: the same words shown, the same marks and fields.
    fn finish(self) -> String {
        if !self.own || self.added.is_empty() {
            return self.out;
        }
        let mut added = self.added.iter().peekable();
        let without = self.out.char_indices();
        let without = without.filter(|(at, _)| added.next_if(|next| *next == at).is_none());
        let without: String = without.map(|(_, c)| c).collect();
        match reading(&without) == reading(&self.out) {
            true => without,
            false => self.out,
        }
    }

    fn line(
        &mut self,
        line: &Line,
        open: &mut Vec<usize>,
        taken: &mut HashSet<Anchor>,
    ) -> Result<(), Error> {
        // Its own lines keep blanks of other kinds, which mean something to it.
        let text = match self.own {
            true => line.text.trim_end_matches([' ', '\t']),
            false => line.text.trim_end(),
        };
        let bare = text.trim_start_matches([' ', '\t']);
        if bare.is_empty() {
            return Ok(());
        }
        let blanks = text.get(..text.len() - bare.len()).unwrap_or_default();
        let set: usize = blanks.bytes().map(|b| if b == b'\t' { 4 } else { 1 }).sum();
        // This program reads no rule and no table in a line that is set in.
        let set_in = self.own && set > 0;
        if !set_in && self.rule(bare) {
            open.clear();
            self.out.push_str("---");
            return Ok(());
        }
        let mut state = None;
        let mut rest = bare;
        if let Some(item) = marker(bare) {
            while open.last().is_some_and(|above| *above >= set) {
                open.pop();
            }
            open.push(set);
            match self.own {
                true => self.out.push_str(blanks),
                false => self.out.push_str(&"  ".repeat((open.len() - 1).min(DEEP))),
            }
            // As it is, or with one blank.
            match self.own && item.ends_with([' ', '\t']) {
                true => self.out.push_str(item),
                false => {
                    self.out.push_str(item.trim_end());
                    self.out.push(' ');
                }
            }
            rest = bare.get(item.len()..).unwrap_or_default();
            if !self.own {
                rest = rest.trim_start();
            }
            (state, rest) = sign(rest, self.own);
            match state {
                Some(state) => self.out.push_str(&format!("{state} ")),
                // Here an item is no heading.
                None if !self.own => rest = heading(rest).map_or(rest, |(_, words)| words),
                None => {}
            }
        } else if let Some((level, words)) = heading(bare).filter(|_| !self.own || set == 0) {
            open.clear();
            self.out.push_str(&"#".repeat(level));
            self.out.push(' ');
            // Marks may close it, too.
            let end = words.trim_end_matches('#');
            rest = match end.ends_with(' ') && !self.own {
                true => end.trim_end(),
                false => words,
            };
        } else if bare.starts_with('>') && !self.own {
            self.out.push_str("> ");
            rest = bare.trim_start_matches(['>', ' ']);
        } else if let Some(words) = text.strip_prefix("> ").filter(|_| self.own) {
            self.out.push_str("> ");
            rest = words;
        } else if !set_in && bare.len() >= 2 && bare.starts_with('|') && bare.ends_with('|') {
            return self.table(bare);
        } else if self.own {
            self.out.push_str(blanks);
        } else if set == 0 {
            open.clear();
        }

        let (words, mut fields) = self.fields(rest, state);
        // An open task has no day on which it was finished; it stays as words.
        if state == Some(State::Todo) {
            if let Some(day) = fields.done.take() {
                fields.lost.insert(0, format!("完成：{day}"));
            }
        }
        let task = matches!(state, Some(State::Todo | State::Done));
        let mut days = [("期限", line.deadline), ("排定", line.scheduled)];
        if task && fields.due.is_none() {
            // A task has one day, the last one if there is such.
            if let Some((_, day)) = days.iter_mut().find(|(_, day)| day.is_some()) {
                fields.due = day.take().map(Due::Day);
            }
        }
        for (word, day) in days {
            if let Some(day) = day.filter(|day| fields.due != Some(Due::Day(*day))) {
                fields.lost.push(format!("{word}：{day}"));
            }
        }
        fields.lost.extend(line.also.iter().cloned());
        fields.name = fields.name.or(line.block.as_deref().and_then(block_name));
        fields.name = fields.name.filter(|name| taken.insert(*name));
        self.words(words, 0)?;
        for lost in std::mem::take(&mut fields.lost).into_iter().rev() {
            self.plain(" ");
            self.words(&lost, 0)?;
        }
        self.end(&fields, state);
        Ok(())
    }

    fn rule(&self, bare: &str) -> bool {
        let all = |mark: char| {
            let marks = bare.chars().filter(|c| *c == mark).count();
            marks >= 3 && bare.chars().all(|c| c == mark || c == ' ')
        };
        match self.own {
            true => bare.len() >= 3 && bare.bytes().all(|b| b == b'-'),
            false => ['-', '*', '_'].into_iter().any(all),
        }
    }

    /// Takes off what is at the end of a line and known as a field. Those with a name in
    /// them that means nothing here become words.
    fn fields<'t>(&self, text: &'t str, state: Option<State>) -> (&'t str, Fields) {
        let mut fields = Fields::default();
        let mut left = text;
        loop {
            let end = match self.own {
                true => left.trim_end_matches([' ', '\t']),
                false => left.trim_end(),
            };
            match self.field(end, state, &mut fields) {
                Some(before) => left = before,
                None => return (end, fields),
            }
        }
    }

    /// Takes the last field and gives what is before it.
    fn field<'t>(
        &self,
        end: &'t str,
        state: Option<State>,
        fields: &mut Fields,
    ) -> Option<&'t str> {
        let link = end.ends_with("]]").then(|| end.rfind("[[")).flatten();
        let to = end.get(..link.unwrap_or(end.len()))?;
        let start = to.rfind([' ', '\t']).map_or(0, |at| at + 1);
        let (before, last) = end.split_at_checked(start)?;
        if let Some(name) = last.strip_prefix('^') {
            return put(&mut fields.name, Anchor::parse(name)).then_some(before);
        }
        let task = matches!(state, Some(State::Todo | State::Done));
        let (name, value) = last.split_once(':').unwrap_or_default();
        let took = match name {
            "due" if task => put(&mut fields.due, Due::parse(value)),
            "limit" if task => put(&mut fields.limit, Limit::parse(value)),
            "rep" if task => put(&mut fields.repeat, Repeat::parse(value)),
            "done" if task => put(&mut fields.done, Date::parse(value)),
            "proj" if task => put(&mut fields.project, self.target(value)),
            "focus" if task => put(&mut fields.focus, self.target(value)),
            "on" if state == Some(State::Milestone) => put(&mut fields.on, Date::parse(value)),
            "replaces" if state == Some(State::Decision) => {
                let name = value.strip_prefix('^').and_then(Anchor::parse);
                put(&mut fields.replaces, name)
            }
            _ => false,
        };
        if took {
            return Some(before);
        }
        if let Some(day) = Date::parse(last).filter(|_| task) {
            // As the tasks plugin of Obsidian has it.
            let sign = before.trim_end();
            let sign = sign.strip_suffix('\u{fe0f}').unwrap_or(sign);
            if let Some(before) = sign.strip_suffix(['📅', '🗓']) {
                return put(&mut fields.due, Some(Due::Day(day))).then_some(before);
            }
            let before = sign.strip_suffix('✅')?;
            return put(&mut fields.done, Some(day)).then_some(before);
        }
        if !self.own || state.is_none() {
            return None;
        }
        // Who wrote it down is known only in the team it is from, and a project only if it
        // is among the files. Such names may have blanks in them.
        let names = [("by:", "記錄："), ("focus:", "重點："), ("proj:", "專案：")];
        names.into_iter().find_map(|(name, word)| {
            let at = end.rfind(name)?;
            let (before, field) = end.split_at_checked(at)?;
            let apart = before.is_empty() || before.ends_with(' ');
            let new = !fields.lost.iter().any(|lost| lost.starts_with(word));
            if !apart || !new || field.len() == name.len() {
                return None;
            }
            fields.lost.push(field.replacen(name, word, 1));
            Some(before)
        })
    }

    /// The note in `[[name]]`.
    fn target(&self, link: &str) -> Option<Id> {
        let name = link.strip_prefix("[[")?.strip_suffix("]]")?;
        let name = name.split_once('|').map_or(name, |(name, _)| name);
        self.names.note(self.page, name)
    }

    fn end(&mut self, fields: &Fields, state: Option<State>) {
        let id = |name: &str, id: Option<Id>| id.map(|id| format!("{name}[n:{id}]"));
        // Only a finished task has a day for it.
        let done = fields.done.filter(|_| state == Some(State::Done));
        let all = [
            fields.due.map(|due| format!("due:{due}")),
            fields.limit.map(|limit| format!("limit:{limit}")),
            id("proj:", fields.project),
            id("focus:", fields.focus),
            fields
                .repeat
                .map(|repeat| format!("rep:{}", repeat.as_str())),
            done.map(|day| format!("done:{day}")),
            fields.replaces.map(|name| format!("replaces:^{name}")),
            fields.on.map(|day| format!("on:{day}")),
            fields.name.map(|name| format!("^{name}")),
        ];
        for field in all.into_iter().flatten() {
            if !self.out.ends_with(' ') && !self.out.is_empty() {
                self.out.push(' ');
            }
            self.out.push_str(&field);
        }
    }

    fn table(&mut self, row: &str) -> Result<(), Error> {
        let mut inner = row.get(1..row.len() - 1).unwrap_or_default();
        // Its own row may end with a bar that is a word: then no bar closes it.
        let slashes = inner.len() - inner.trim_end_matches('\\').len();
        let closed = !(self.own && slashes % 2 == 1);
        if !closed {
            inner = row.get(1..).unwrap_or_default();
        }
        self.out.push('|');
        let mut from = 0;
        let mut code = false;
        let mut skip = false;
        // Where code ends that this program wrote, whose bars are no cuts.
        let mut within = 0;
        for (at, c) in inner.char_indices().chain([(inner.len(), '|')]) {
            // The end of the row is one even after a backslash.
            if std::mem::take(&mut skip) && at < inner.len() || at < within {
                continue;
            }
            match c {
                '\\' => skip = true,
                '`' if self.own => {
                    let rest = inner.get(at..).unwrap_or_default();
                    let ticks = rest.len() - rest.trim_start_matches('`').len();
                    let code = piece(rest, None).map_or(ticks, |(_, len)| len);
                    within = at + code;
                }
                '`' => code = !code,
                '|' if !code || at == inner.len() => {
                    self.words(inner.get(from..at).unwrap_or_default(), 0)?;
                    if closed || at < inner.len() {
                        self.out.push('|');
                    }
                    from = at + 1;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Words that mean nothing but themselves.
    fn plain(&mut self, words: &str) {
        // Kept as the line grows, so that a long one is not read again for each piece.
        for c in self.out.get(self.seen..).unwrap_or_default().chars() {
            self.begun = self.begun.after(c);
        }
        self.seen = self.out.len();
        let raw = words;
        let words = match self.begun {
            Begun::Marks => escape("", words),
            Begun::Digits => escape("1", words),
            Begun::Other => escape("1 ", words),
            // Then only the end of what went before matters.
            Begun::Words => {
                let mut from = self.out.len().saturating_sub(64);
                while !self.out.is_char_boundary(from) {
                    from -= 1;
                }
                let end = self.out.get(from..).unwrap_or_default();
                escape(&format!("x{end}"), words)
            }
        };
        (self.added).extend(backslashes(raw, &words).map(|at| self.out.len() + at));
        self.out.push_str(&words);
    }

    /// The title of a note that is not taken, where a link to it was. A file can ask for
    /// a long one any number of times, so there is a limit to all of them together.
    fn title(&mut self, title: &str) {
        if self.names.over {
            return;
        }
        let (words, added) = (self.out.len(), self.added.len());
        self.plain(title);
        let len = self.out.len() - words;
        if self.names.room.lend(len) {
            self.names.used += len;
        } else {
            self.names.over = true;
            self.out.truncate(words);
            self.added.truncate(added);
            self.seen = self.seen.min(words);
        }
    }

    /// Words with marks and formats in them.
    fn words(&mut self, text: &str, depth: usize) -> Result<(), Error> {
        if text.len() > LONG || depth > NESTED {
            self.plain(text);
            return Ok(());
        }
        let mut from = 0;
        let mut at = 0;
        while let Some(c) = text.get(at..).and_then(|rest| rest.chars().next()) {
            let rest = text.get(at..).unwrap_or_default();
            let before = text.get(..at).and_then(|text| text.chars().next_back());
            let mut far = rest.len().min(FAR);
            while !rest.is_char_boundary(far) {
                far -= 1;
            }
            let mut near = rest.get(..far).unwrap_or_default();
            // A run of backticks cut in two cannot end anything, as its length is unknown.
            if rest.get(far..).is_some_and(|more| more.starts_with('`')) {
                near = near.trim_end_matches('`');
            }
            let piece = match c {
                '\\' | '`' | '[' | '#' | '*' | '~' => piece(near, before),
                // These are only words here.
                '!' | '(' | '_' if !self.own => piece(near, before),
                '!' if near.starts_with("![") && !near.starts_with("![[") => piece(near, before),
                _ => None,
            };
            let piece = piece.filter(|(piece, _)| match piece {
                Piece::Address(_, to) | Piece::Picture(_, to) => !self.own || own_file(to),
                _ => true,
            });
            let Some((piece, len)) = piece else {
                // A run of backticks that begins nothing does so as a whole.
                at += match c {
                    '`' => rest.len() - rest.trim_start_matches('`').len(),
                    c => c.len_utf8(),
                };
                continue;
            };
            let known = match piece {
                Piece::Note(name, part, _) => {
                    let id = self.names.note(self.page, name);
                    id.map(|id| (id, part.and_then(Anchor::parse)))
                }
                Piece::Block(block) => {
                    let block = self.names.blocks.get(&block.to_lowercase());
                    block.map(|(id, name)| (*id, Some(*name)))
                }
                _ => None,
            };
            let piece = match piece {
                Piece::Note(name, _, label) if known.is_none() && !self.own => {
                    match self.names.shown.has(self.page, name) {
                        true => Piece::Address(label.unwrap_or(""), name),
                        false => piece,
                    }
                }
                piece => piece,
            };
            if matches!(piece, Piece::Note(..) | Piece::Block(_)) && known.is_none() {
                // A note of the same file that was not taken is told by its title.
                if let Piece::Note(name, _, _) = piece {
                    if let Some(title) = self.names.lost(name).filter(|_| self.own) {
                        self.plain(text.get(from..at).unwrap_or_default());
                        self.title(&title);
                        at += len;
                        from = at;
                        continue;
                    }
                }
                at += c.len_utf8();
                continue;
            }
            self.plain(text.get(from..at).unwrap_or_default());
            at += len;
            from = at;
            let written = text.get(at - len..at).unwrap_or_default();
            self.piece(piece, known, written, depth)?;
        }
        self.plain(text.get(from..).unwrap_or_default());
        Ok(())
    }

    /// Writes a piece that was written like this and leads here if it leads anywhere.
    fn piece(
        &mut self,
        piece: Piece<'_>,
        known: Option<(Id, Option<Anchor>)>,
        written: &str,
        depth: usize,
    ) -> Result<(), Error> {
        // A title in brackets or a size may follow a name after a blank, and a name may
        // have blanks in it, so the whole of it is looked for first.
        if let Piece::Picture(label, target) | Piece::Address(label, target) = piece {
            if self.file(label, target)? {
                return Ok(());
            }
            let first = before_blank(target).filter(|_| !self.names.shown.exported(self.page));
            if let Some(first) = first {
                if self.file(label, first)? {
                    return Ok(());
                }
            }
        }
        match piece {
            // The file that a note of this program had is not there.
            Piece::Picture(label, _) | Piece::Address(label, _) if self.own => {
                self.names.left += 1;
                // These words are not what the line said, so they stay escaped.
                let added = self.added.len();
                self.plain(&format!("（附件：{}）", unescaped(label)));
                self.added.truncate(added);
            }
            Piece::Note(name, _, label) => {
                // What this program writes there is only the title.
                let label = label.filter(|label| *label != name && !self.own);
                if let Some(label) = label {
                    self.plain(label);
                    self.plain("（");
                }
                self.link(known);
                if label.is_some() {
                    self.plain("）");
                }
            }
            Piece::Block(_) => self.link(known),
            Piece::Tag(name) => match self.names.tag(name, self.make)? {
                Some(tag) => self.out.push_str(&format!("#[t:{tag}]")),
                None => self.plain(written),
            },
            Piece::Raw(raw) => self.out.push_str(raw),
            Piece::Format(mark, inner) => {
                self.out.push_str(mark);
                self.words(inner, depth + 1)?;
                self.out.push_str(mark);
            }
            Piece::Picture(label, target) => {
                self.names.left += usize::from(!target.contains("://"));
                self.plain(&format!("（圖片：{} {target}）", label.trim()));
            }
            Piece::Address(label, target) => {
                // An address elsewhere is no file among these, whatever its end.
                let named = |target: &str| {
                    let file = target.strip_suffix(".md").filter(|_| !external(target));
                    file.and_then(|name| self.names.note(self.page, &decoded(name)))
                };
                let note = named(target).or_else(|| before_blank(target).and_then(named));
                if note.is_some() {
                    self.link(note.map(|id| (id, None)));
                    return Ok(());
                }
                self.words(label, depth + 1)?;
                if label != target {
                    self.plain(&format!("（{target}）"));
                }
            }
        }
        Ok(())
    }

    /// Stores the file at an address and puts its mark, if there is one.
    fn file(&mut self, label: &str, target: &str) -> Result<bool, Error> {
        if self.files.len() >= MAX_ITEMS {
            return Ok(false);
        }
        let shown = &mut self.names.shown;
        let Some(file) = shown.take(self.page, target, self.make)? else {
            return Ok(false);
        };
        let label = match unescaped(label).trim() {
            "" => file.name.clone(),
            label => label.into(),
        };
        let mark = Mark::Attachment {
            id: file.id,
            image: is_picture(&file.name),
            label,
        };
        self.out.push_str(&mark.to_string());
        if !self.files.contains(&file) {
            self.files.push(file);
        }
        Ok(true)
    }

    fn link(&mut self, to: Option<(Id, Option<Anchor>)>) {
        match to {
            Some((id, Some(name))) => self.out.push_str(&format!("[[n:{id}#^{name}]]")),
            Some((id, None)) => self.out.push_str(&format!("[[n:{id}]]")),
            None => {}
        }
    }
}

/// Puts a value where there is none yet.
fn put<T>(place: &mut Option<T>, value: Option<T>) -> bool {
    if place.is_some() || value.is_none() {
        return false;
    }
    *place = value;
    true
}

/// What an item is, and what is after the sign for it. Records of what happened to a task
/// mean nothing without who wrote them, so they are items like others.
fn sign(text: &str, own: bool) -> (Option<State>, &str) {
    let signs = [
        ("[ ]", State::Todo),
        ("[x]", State::Done),
        ("[!decision]", State::Decision),
        ("[!risk]", State::Risk),
        ("[!milestone]", State::Milestone),
    ];
    let others = [
        ("[X]", State::Done),
        ("TODO", State::Todo),
        ("DOING", State::Todo),
        ("NOW", State::Todo),
        ("LATER", State::Todo),
        ("WAITING", State::Todo),
        ("DONE", State::Done),
    ];
    let others = others.iter().filter(|_| !own);
    let found = signs.iter().chain(others).find_map(|(sign, state)| {
        let rest = text.strip_prefix(sign)?;
        (rest.is_empty() || rest.starts_with(' ')).then(|| (Some(*state), rest.trim_start()))
    });
    found.unwrap_or((None, text))
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.bytes().take_while(|b| *b == b'#').count();
    let words = line.get(level..)?;
    ((1..=6).contains(&level) && words.starts_with([' ', '\t'])).then(|| (level, words.trim()))
}

/// Something in a line that is more than its characters.
enum Piece<'a> {
    /// A link by name, with the line it leads to and what it shows.
    Note(&'a str, Option<&'a str>, Option<&'a str>),
    /// A line by what Logseq calls it.
    Block(&'a str),
    Tag(&'a str),
    /// What is written here in the same way.
    Raw(&'a str),
    /// Words between marks of this kind.
    Format(&'static str, &'a str),
    Picture(&'a str, &'a str),
    /// Words that lead to an address.
    Address(&'a str, &'a str),
}

/// Where `escaped` has backslashes that `words` had not.
fn backslashes<'a>(words: &'a str, escaped: &'a str) -> impl Iterator<Item = usize> + 'a {
    let mut words = words.bytes().peekable();
    let escaped = escaped.bytes().enumerate();
    escaped
        .filter(move |(_, c)| words.next_if_eq(c).is_none() && *c == b'\\')
        .map(|(at, _)| at)
}

/// What the program makes of a line.
fn reading(line: &str) -> Option<impl PartialEq> {
    let document = Document::parse(line.into()).ok()?;
    let [one] = document.lines() else {
        return None;
    };
    let marks = one.inlines.iter().filter(|inline| {
        matches!(
            inline.kind,
            InlineKind::Note { .. }
                | InlineKind::Tag(_)
                | InlineKind::Person(_)
                | InlineKind::Attachment { .. }
        )
    });
    let marks: Vec<InlineKind> = marks
        .map(|inline| match &inline.kind {
            // Where its words are moves with the backslashes before it.
            InlineKind::Attachment { id, image, .. } => InlineKind::Attachment {
                id: *id,
                image: *image,
                label: 0..0,
            },
            kind => kind.clone(),
        })
        .collect();
    let shown = document.visible_text().text;
    Some((one.kind, one.fields().clone(), shown, marks))
}

/// Whether an address says by what means it is reached, or names another machine.
fn external(target: &str) -> bool {
    let scheme = target.split_once(':').is_some_and(|(scheme, _)| {
        // One letter is that of a drive.
        scheme.len() > 1
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    });
    scheme || target.contains("://") || target.starts_with("//")
}

/// What begins here, after this character, and how long it is.
fn piece(rest: &str, before: Option<char>) -> Option<(Piece<'_>, usize)> {
    let apart = before.is_none_or(|c| c.is_whitespace() || "（(「『【、，。；：".contains(c));
    match rest.as_bytes() {
        [b'\\', next, ..] if next.is_ascii_punctuation() => Some((Piece::Raw(rest.get(..2)?), 2)),
        [b'`', ..] => {
            let count = rest.bytes().take_while(|b| *b == b'`').count();
            let mut at = count;
            loop {
                at += rest.get(at..)?.find('`')?;
                let run = rest.get(at..)?.bytes().take_while(|b| *b == b'`').count();
                at += run;
                if run == count {
                    return Some((Piece::Raw(rest.get(..at)?), at));
                }
            }
        }
        [b'!', b'[', b'[', ..] => {
            let (piece, len) = piece(rest.get(1..)?, before)?;
            match piece {
                Piece::Note(name, _, _) if picture(name) => {
                    Some((Piece::Picture("", name), len + 1))
                }
                piece => Some((piece, len + 1)),
            }
        }
        [b'!', b'[', ..] => {
            let (label, target, len) = address(rest.get(1..)?)?;
            Some((Piece::Picture(label, target), len + 1))
        }
        [b'[', b'[', ..] => {
            let inner = rest.get(2..)?;
            let inner = inner.get(..inner.find("]]")?)?;
            if inner.trim().is_empty() || inner.contains('[') {
                return None;
            }
            let (name, label) = match inner.split_once('|') {
                Some((name, label)) => (name, Some(label)),
                None => (inner, None),
            };
            let (name, part) = match name.split_once('#') {
                Some((name, part)) => (name, part.strip_prefix('^')),
                None => (name, None),
            };
            let len = inner.len() + 4;
            Some((Piece::Note(name.trim(), part, label), len))
        }
        [b'[', ..] => {
            let (label, target, len) = address(rest)?;
            Some((Piece::Address(label, target), len))
        }
        [b'(', b'(', ..] => {
            let inner = rest.get(2..)?;
            let inner = inner.get(..inner.find("))")?)?;
            (inner.len() == 36).then_some((Piece::Block(inner), 40))
        }
        [b'#', b'[', b'[', ..] => {
            let inner = rest.get(3..)?;
            let name = inner.get(..inner.find("]]")?)?;
            let good = !name.trim().is_empty() && name.len() <= 200 && !name.contains('[');
            good.then(|| (Piece::Tag(name.trim()), name.len() + 5))
        }
        [b'#', ..] if apart => {
            let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '/');
            let name = rest.get(1..)?;
            let end = name.find(|c| !part(c)).unwrap_or(name.len());
            let name = name.get(..end)?;
            let words = name.chars().any(|c| !c.is_ascii_digit());
            (words && !name.is_empty() && end <= 200).then_some((Piece::Tag(name), end + 1))
        }
        [b'*', ..] => {
            let count = rest.bytes().take_while(|b| *b == b'*').count();
            Some((Piece::Raw(rest.get(..count)?), count))
        }
        [b'~', b'~', ..] => Some((Piece::Raw("~~"), 2)),
        [b'_', ..] => {
            let count = rest.bytes().take_while(|b| *b == b'_').count();
            let mark = match count {
                1 => "*",
                2 => "**",
                _ => return None,
            };
            let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
            let inner = rest.get(count..)?;
            if word(before) || inner.starts_with(char::is_whitespace) {
                return None;
            }
            let sign = rest.get(..count)?;
            let end = inner.match_indices(sign).find_map(|(at, _)| {
                let last = inner.get(..at)?.chars().next_back()?;
                let next = inner.get(at + count..)?.chars().next();
                (!last.is_whitespace() && last != '_' && !word(next) && next != Some('_'))
                    .then_some(at)
            })?;
            Some((Piece::Format(mark, inner.get(..end)?), end + 2 * count))
        }
        _ => None,
    }
}

/// Whether this program wrote such an address for a file of a note.
fn own_file(target: &str) -> bool {
    target.starts_with("a:")
        || target
            .strip_prefix(FILES)
            .is_some_and(|t| t.starts_with('/'))
}

/// Words without the signs that only keep others from being marks.
fn unescaped(words: &str) -> String {
    let mut out = String::with_capacity(words.len());
    let mut chars = words.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.next_if(|next| c == '\\' && next.is_ascii_punctuation());
        out.push(next.unwrap_or(c));
    }
    out
}

fn picture(name: &str) -> bool {
    let end = name.rsplit_once('.').map(|(_, end)| end.to_lowercase());
    end.is_some_and(|end| {
        ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "pdf"].contains(&end.as_str())
    })
}

fn before_blank(target: &str) -> Option<&str> {
    target.split_once([' ', '\t']).map(|(first, _)| first)
}

/// `[words](address "title")` and its length.
fn address(rest: &str) -> Option<(&str, &str, usize)> {
    let mut depth = 0_usize;
    let mut skip = false;
    let mut end = None;
    for (at, c) in rest.char_indices() {
        match c {
            _ if std::mem::take(&mut skip) => {}
            '\\' => skip = true,
            '[' => depth += 1,
            ']' if depth == 1 => {
                end = Some(at);
                break;
            }
            ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    let end = end?;
    let label = rest.get(1..end)?;
    let inner = rest.get(end + 1..)?.strip_prefix('(')?;
    if let Some((target, rest)) = inner.strip_prefix('<').and_then(|t| t.split_once('>')) {
        // Anything may be in it, such as another bracket. A title may follow.
        let close = rest.find(')')?;
        let len = end + 2 + 1 + target.len() + 1 + close + 1;
        return (!target.is_empty()).then_some((label, target, len));
    }
    let mut depth = 1_usize;
    let close = inner.char_indices().find_map(|(at, c)| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        (depth == 0).then_some(at)
    })?;
    let mut target = inner.get(..close)?.trim();
    // A title in quotes may follow. Any other blank is part of the address.
    if let Some((first, more)) = target.split_once([' ', '\t']) {
        let more = more.trim_start();
        let quoted = ['"', '\'']
            .iter()
            .any(|quote| more.len() > 1 && more.starts_with(*quote) && more.ends_with(*quote));
        if quoted {
            target = first;
        }
    }
    (!target.is_empty()).then_some((label, target, end + 1 + close + 2))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// Reads a page that may be longer than an import takes, and tells what is left.
    fn lines(text: &str) -> usize {
        let file = Source {
            name: "x.md".into(),
            chosen: None,
            changed_ms: None,
            bytes: Ok(Vec::new()),
        };
        let start = Instant::now();
        let found = read(&file, text, 1);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
        match found.body {
            Body::Page(page) => page.parts.len(),
            Body::Ready => 0,
        }
    }

    #[test]
    fn a_quote_that_is_not_closed_is_a_word() {
        for (list, want) in [
            ("'90s, music", &["'90s", "music"][..]),
            ("'90s, music, 'rock'", &["'90s", "music", "rock"]),
            ("\"a, b\", c", &["a, b", "c"]),
            ("'it''s', b", &["it's", "b"]),
            ("'a, b' , c", &["a, b", "c"]),
            ("\"a\\\", b\", c", &["a\", b", "c"]),
            ("\"a, b", &["\"a", "b"]),
        ] {
            let got = separated(list, &[',']);
            let got: Vec<&str> = got.iter().map(|value| value.trim()).collect();
            assert_eq!(got, want, "{list:?}");
        }
    }

    #[test]
    fn what_quotes_escape_is_read_back() {
        for (value, want) in [
            ("'it''s'", &["it's"][..]),
            ("\"a\\\"b\"", &["a\"b"]),
            // Not JSON, which these two lists are read as otherwise.
            ("['it''s', \"a\\\\b\\q\"]", &["it's", "a\\b\\q"]),
            ("\"a\\q\\\"\"", &["a\\q\""]),
            ("it''s", &["it''s"]),
            // What this program writes, which is read once.
            ("[\"a\\\\\\\"\",\"''\"]", &["a\\\"", "''"]),
        ] {
            assert_eq!(listed(value), want, "{value}");
        }
        let mut head = Head::default();
        head.yaml(&["aliases:", "  - 'it''s'", "  - \"a\\\"b\""]);
        assert_eq!(head.aliases, ["it's", "a\"b"]);
    }

    /// Splits a list that may be long, and tells how many values it holds.
    fn values(list: &str) -> usize {
        let start = Instant::now();
        let found = separated(list, &[',']).len();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
        found
    }

    #[test]
    fn many_empty_quotes_are_read_in_one_pass() {
        assert_eq!(values(&"'', ".repeat(200_000)), 200_001);
    }

    #[test]
    fn many_quotes_that_are_not_closed_are_read_in_one_pass() {
        // No quote that could end one is followed by a separator.
        assert_eq!(values(&"'a, ".repeat(200_000)), 200_001);
        // The only quote has nothing behind it that could end it.
        let alone = format!("'a{}", ", b".repeat(200_000));
        assert_eq!(values(&alone), 200_001);
        // Every one shares a far end, behind which there is a lot of blank.
        let shared = format!("'a, {}'{}x", "''b, ".repeat(100_000), " ".repeat(400_000));
        assert_eq!(values(&shared), 100_002);
    }

    #[test]
    fn many_empty_headings_under_the_title_go_in_one_step() {
        let text = format!("# x\n{}end", "# \n\n".repeat(200_000));
        assert_eq!(lines(&text), 1);
    }

    #[test]
    fn properties_after_many_blank_lines_take_no_time() {
        let text = format!("{}{}x", "\n".repeat(80_000), "a::\n".repeat(80_000));
        assert_eq!(lines(&text), 1);
    }

    #[test]
    fn linked_names_with_commas_between_them_are_a_list() {
        assert_eq!(listed("[[a]], [[b]]"), ["[[a]]", "[[b]]"]);
        assert_eq!(
            listed("[[Smith, John]], [[b]]"),
            ["[[Smith, John]]", "[[b]]"]
        );
        assert_eq!(listed("[[Smith, John]]"), ["[[Smith, John]]"]);
        assert_eq!(listed("[[a], [b]]"), ["[a]", "[b]"]);
        assert_eq!(listed("[[[a]], [[b]]]"), ["[[a]]", "[[b]]"]);
        assert_eq!(listed(r#"["a","b"]"#), ["a", "b"]);
        assert_eq!(listed("[a, [[b, c]]]"), ["a", "[[b, c]]"]);
    }

    #[test]
    fn linked_names_become_tags_and_other_names() {
        let mut head = Head::default();
        head.yaml(&["tags: [[a]], [[b]]", "aliases: [[Smith, John]], [[c]]"]);
        assert_eq!(head.tags, ["a", "b"]);
        assert_eq!(head.aliases, ["Smith, John", "c"]);
        assert!(head.other.is_empty());
    }
}
