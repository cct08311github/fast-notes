//! Many notes in one file, for other programs or to move them: Markdown with everything
//! that can be read in it, one file for each note, or JSON with the notes as they are.

use std::collections::VecDeque;
use std::collections::{BTreeMap, HashMap, HashSet};

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Anchor, Document, InlineKind, Mark};
use fastnotes_note::{File, Note, Origin};
use fastnotes_work::{Light, NoteKind};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use super::{file_name, zip};
use crate::files::disk_name;
use crate::paragraph::{clean, Names};
use crate::vaults::Home;

/// How much text goes into one file, for which the sizes in it have room.
const LARGEST: usize = 1 << 30;
/// The folder in it for the files of the notes.
pub(crate) const FILES: &str = "附件";
/// How many notes do.
const MANY: usize = 60_000;
/// The most entries of a packed file: it has two bytes for their number, of which the
/// last value stands for another format.
const ENTRIES: usize = u16::MAX as usize - 1;

/// A kind of file for many notes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFormat {
    /// A page of Markdown for each note, all in one packed file.
    Markdown,
    /// Everything as it is stored, with the ids.
    Json,
}

impl ArchiveFormat {
    /// The end of the file name.
    pub fn extension(self) -> &'static str {
        match self {
            ArchiveFormat::Markdown => "zip",
            ArchiveFormat::Json => "json",
        }
    }
}

/// A note to be written.
pub struct Kept<'a> {
    /// Its id.
    pub id: Id,
    /// The vault it is in.
    pub home: Home,
    /// What it holds.
    pub note: &'a Note,
    /// Its title, or what stands for it.
    pub title: String,
    /// What it is, as the user would write it.
    pub kind: String,
    /// UTC milliseconds.
    pub changed_ms: u64,
}

/// What is in the files of the notes, by their ids.
pub type Attached = HashMap<Id, Zeroizing<Vec<u8>>>;

/// Writes them all; `None` if they are too much for one file. Only Markdown has the files
/// that belong to notes, those that are in `files`.
pub fn write(
    notes: &[Kept],
    names: &Names,
    files: &Attached,
    format: ArchiveFormat,
) -> Option<Vec<u8>> {
    let size = notes.iter().map(|kept| kept.note.text.len()).sum::<usize>();
    if size > LARGEST || notes.len() > MANY {
        return None;
    }
    match format {
        ArchiveFormat::Markdown => markdown(notes, names, files),
        ArchiveFormat::Json => json(notes, names),
    }
}

fn markdown(notes: &[Kept], names: &Names, attached: &Attached) -> Option<Vec<u8>> {
    let mut taken = HashSet::new();
    let mut next: HashMap<String, usize> = HashMap::new();
    let stems = notes.iter().map(|kept| {
        // These have a meaning in links of other programs.
        let stem = file_name(&clean(&kept.title)).replace(['#', '^', '[', ']'], "-");
        let count = next.entry(stem.to_lowercase()).or_insert(1);
        let mut name = stem.clone();
        // Windows takes names that differ in capitals only for the same.
        while !taken.insert(name.to_lowercase()) {
            *count += 1;
            name = format!("{stem} {count}");
        }
        (kept.id, name)
    });
    let stems: HashMap<Id, String> = stems.collect();
    let name = |id: Id| clean(names.get(&id).map_or("找不到的筆記", String::as_str));
    // A link to what is not among them would lead nowhere, so only its words stay.
    let link = |id: Id, anchor: Option<Anchor>| {
        let part = anchor.map_or_else(String::new, |name| format!("#^{name}"));
        match stems.get(&id) {
            Some(stem) if *stem == name(id) => format!("[[{stem}{part}]]"),
            Some(stem) => format!("[[{stem}{part}|{}]]", name(id).replace([']', '|'], "-")),
            None => plain(&name(id)),
        }
    };
    let all = notes.iter().flat_map(|kept| &kept.note.files);
    let held = all.filter(|file| attached.contains_key(&file.id));
    let held: HashSet<Id> = held.map(|file| file.id).collect();
    if notes.len() + held.len() > ENTRIES {
        return None;
    }
    // Names of files are apart in the same way.
    let mut places: HashMap<Id, String> = HashMap::new();
    let mut taken = HashSet::new();
    let mut next: HashMap<(String, String), usize> = HashMap::new();
    for file in notes.iter().flat_map(|kept| &kept.note.files) {
        if !attached.contains_key(&file.id) || places.contains_key(&file.id) {
            continue;
        }
        let first = disk_name(file);
        let (stem, end) = first.rsplit_once('.').unwrap_or((&first, ""));
        let key = (stem.to_lowercase(), end.to_lowercase());
        let count = next.entry(key).or_insert(1);
        let mut name = first.clone();
        while !taken.insert(name.to_lowercase()) {
            *count += 1;
            name = match end {
                "" => format!("{stem} {count}"),
                end => format!("{stem} {count}.{end}"),
            };
        }
        places.insert(file.id, format!("{FILES}/{name}"));
    }
    let mut files = Vec::with_capacity(notes.len());
    // Names in place of ids can make it longer, a great deal for long ones.
    let mut long = 0;
    for kept in notes {
        let document = Document::parse(kept.note.text.clone()).ok()?;
        let tags = kept.note.tags.iter().map(|id| name(*id));
        let head = [
            ("title", json!(clean(&kept.title))),
            ("kind", json!(clean(&kept.kind))),
            ("tags", json!(tags.collect::<Vec<_>>())),
            ("aliases", json!(cleaned(&kept.note.aliases))),
            ("space", json!(space(kept.home))),
            ("created", json!(time(kept.note.created_ms))),
            ("changed", json!(time(kept.changed_ms))),
            ("id", json!(kept.id.to_string())),
        ];
        let mut out = String::from("---\n");
        for (key, value) in head {
            // What JSON writes is YAML too.
            out.push_str(&format!("{key}: {value}\n"));
        }
        out.push_str("---\n\n");
        let mut say = |mark| match mark {
            Mark::Note { id, anchor } => link(id, anchor),
            Mark::Person(id) => format!("@{}", plain(&name(id))),
            Mark::Tag(id) => format!("#[[{}]]", name(id).replace(['[', ']', '|'], "-")),
            Mark::Attachment { id, image, label } => match places.get(&id) {
                Some(place) => {
                    let sign = if image { "!" } else { "" };
                    format!("{sign}[{}](<{place}>)", clean(&label))
                }
                None => format!("（附件：{}）", clean(&label)),
            },
        };
        let lines = source(&document, &mut say);
        for line in inert(lines.iter().map(|line| clean(line)).collect()) {
            out.push_str(&line);
            out.push('\n');
        }
        long += out.len();
        if long > 2 * LARGEST {
            return None;
        }
        files.push((format!("{}.md", stems.get(&kept.id)?), out));
    }
    let files = files.iter().map(|(name, text)| (&**name, text.as_bytes()));
    let places = places.iter();
    let places = places.filter_map(|(id, name)| Some((&**name, attached.get(id)?.as_slice())));
    let mut files: Vec<(&str, &[u8])> = files.chain(places).collect();
    if files.len() > ENTRIES {
        return None;
    }
    // The order of a map is any.
    files.sort_by_key(|(name, _)| *name);
    Some(zip::pack(&files))
}

/// Lines of Markdown from which another program fetches nothing: a `<` that could begin
/// HTML and a `![` that could be a picture from elsewhere get a backslash. Code stays.
fn inert(lines: Vec<String>) -> Vec<String> {
    // A fence that others see and this program does not would shift what is code.
    let mut fence = 0;
    let mut sure = true;
    for line in &lines {
        let ticks = line.len() - line.trim_start_matches('`').len();
        let rest = &line[ticks..];
        if fence > 0 {
            if ticks >= fence && rest.trim().is_empty() {
                fence = 0;
            }
        } else if ticks >= 3 && !rest.contains('`') {
            fence = ticks;
        } else {
            let start = line.trim_start_matches([' ', '\t', '>', '-', '*', '+']);
            sure &= !start.starts_with("```") && !start.starts_with("~~~");
        }
    }
    let mut fence = 0;
    let out = lines.into_iter().map(|line| {
        let ticks = line.len() - line.trim_start_matches('`').len();
        let rest = &line[ticks..];
        if fence > 0 {
            if ticks >= fence && rest.trim().is_empty() {
                fence = 0;
            }
            if sure {
                return line;
            }
        } else if ticks >= 3 && !rest.contains('`') {
            fence = ticks;
            return line;
        }
        guarded(&line, sure)
    });
    out.collect()
}

/// [`inert`] for one line outside fences.
fn guarded(line: &str, sure: bool) -> String {
    let bytes = line.as_bytes();
    // Where the runs of backticks are, by length, so that a partner is found at once.
    let mut runs: HashMap<usize, VecDeque<usize>> = HashMap::new();
    let mut at = 0;
    while at < bytes.len() {
        let count = bytes[at..].iter().take_while(|b| **b == b'`').count();
        if count > 0 {
            runs.entry(count).or_default().push_back(at);
        }
        at += count.max(1);
    }
    let table = line.trim_start().starts_with('|');
    let mut out = String::with_capacity(line.len());
    let (mut from, mut at, mut escaped) = (0, 0, false);
    while let Some(byte) = bytes.get(at) {
        let after = bytes.get(at + 1).copied().unwrap_or_default();
        let mut step = 1;
        let open = !std::mem::take(&mut escaped);
        match byte {
            b'\\' => escaped = open,
            b'`' => {
                let count = bytes[at..].iter().take_while(|b| **b == b'`').count();
                if !open {
                    step = 1;
                } else {
                    let same = runs.entry(count).or_default();
                    while same.front().is_some_and(|next| *next <= at) {
                        same.pop_front();
                    }
                    step = count;
                    match same.front().and_then(|next| line.get(at..next + count)) {
                        // Code in a table ends at a bar for others.
                        Some(code) if sure && !(table && code.contains('|')) => step = code.len(),
                        Some(_) => {}
                        // It could pair with one further down and shift what is code.
                        None => {
                            out.push_str(&line[from..at]);
                            out.push_str(&"\\`".repeat(count));
                            from = at + count;
                        }
                    }
                }
            }
            b'<' if open && (after.is_ascii_alphabetic() || b"/!?".contains(&after)) => {
                out.push_str(&line[from..at]);
                out.push('\\');
                from = at;
            }
            b'!' if open && after == b'[' && !embedded(&line[at..]) => {
                out.push_str(&line[from..=at]);
                out.push('\\');
                from = at + 1;
            }
            _ => {}
        }
        at += step;
    }
    out.push_str(&line[from..]);
    out
}

/// Whether the `![` here is one that this export writes, which leads to nothing outside:
/// a note shown in place, or a file packed with it.
fn embedded(rest: &str) -> bool {
    if let Some(inner) = rest.strip_prefix("![[") {
        let end = inner.find(['[', ']', '`', '\\']);
        return end.and_then(|at| inner.get(at..)).is_some_and(|after| {
            let after = after.strip_prefix("]]");
            after.is_some_and(|after| !after.starts_with(['(', '[']))
        });
    }
    // The words of an attachment have their brackets escaped.
    let mut skip = false;
    let mut label = rest.strip_prefix("![").unwrap_or_default().char_indices();
    let end = label.find(|(_, c)| {
        !std::mem::take(&mut skip) && {
            skip = *c == '\\';
            matches!(c, '[' | ']' | '`')
        }
    });
    let target = end.and_then(|(at, _)| rest.get(at + 2..));
    target.is_some_and(|target| {
        let place = target.strip_prefix("](<");
        place.is_some_and(|place| place.starts_with(FILES))
    })
}

fn json(notes: &[Kept], names: &Names) -> Option<Vec<u8>> {
    // The names of all that is mentioned, as only the ids are in the notes.
    let mut mentioned = BTreeMap::new();
    let mut mention = |id: Id| {
        let name = || json!(names.get(&id));
        mentioned.entry(id.to_string()).or_insert_with(name);
    };
    let mut all = Vec::with_capacity(notes.len());
    for kept in notes {
        let note = kept.note;
        let document = Document::parse(note.text.clone()).ok()?;
        source(&document, &mut |mark| {
            if let Mark::Note { id, .. } | Mark::Person(id) | Mark::Tag(id) = mark {
                mention(id);
            }
            String::new()
        });
        note.tags.iter().for_each(|id| mention(*id));
        if let NoteKind::Focus { goal: Some(id), .. } = &note.kind {
            mention(*id);
        }
        let tags = note.tags.iter().map(Id::to_string);
        let files = note.files.iter().map(|file: &File| {
            json!({ "id": file.id.to_string(), "name": file.name, "bytes": file.len })
        });
        all.push(json!({
            "id": kept.id.to_string(),
            "space": space(kept.home),
            "title": note.title,
            "text": note.text,
            "kind": kind(&note.kind),
            "tags": tags.collect::<Vec<_>>(),
            "aliases": note.aliases,
            "files": files.collect::<Vec<_>>(),
            "origin": match note.origin {
                Origin::Written => "written",
                Origin::Imported => "imported",
                Origin::Recognised => "recognised",
                Origin::Generated => "generated",
                Origin::Locked => "locked",
            },
            "origin_note": note.origin_note,
            "created_ms": note.created_ms,
            "changed_ms": kept.changed_ms,
        }));
    }
    let whole = json!({
        "format": "fastnotes",
        "version": 1,
        "notes": all,
        "names": mentioned,
    });
    serde_json::to_vec_pretty(&whole).ok()
}

/// A moment as ISO 8601 has it, in UTC.
fn time(ms: u64) -> Option<String> {
    let (days, rest) = (ms / 86_400_000, ms % 86_400_000 / 1000);
    let day = Date::new(1970, 1, 1)?.add_days(i32::try_from(days).ok()?)?;
    let (hours, minutes, seconds) = (rest / 3600, rest / 60 % 60, rest % 60);
    Some(format!("{day}T{hours:02}:{minutes:02}:{seconds:02}Z"))
}

fn space(home: Home) -> &'static str {
    match home {
        Home::Mine => "personal",
        Home::Team => "team",
    }
}

fn kind(kind: &NoteKind) -> Value {
    let light = |light: &Light| match light {
        Light::Green => "green",
        Light::Yellow => "yellow",
        Light::Red => "red",
    };
    match kind {
        NoteKind::Plain => json!({ "is": "plain" }),
        NoteKind::Work => json!({ "is": "work" }),
        NoteKind::Meeting { date, series, time } => json!({
            "is": "meeting", "date": date.to_string(), "series": series, "time": time,
        }),
        NoteKind::Project { major } => json!({ "is": "project", "major": major }),
        NoteKind::Goal {
            from,
            to,
            light: state,
            reason,
            updated,
        } => json!({
            "is": "goal", "from": from, "to": to, "light": state.as_ref().map(light),
            "reason": reason, "updated": updated.map(|day| day.to_string()),
        }),
        NoteKind::Focus { from, to, goal } => json!({
            "is": "focus", "from": from.to_string(), "to": to.map(|to| to.to_string()),
            "goal": goal.map(|id| id.to_string()),
        }),
        NoteKind::Person { name, left } => json!({ "is": "person", "name": name, "left": left }),
    }
}

/// The lines as they are written, with something said in place of each mark.
pub(crate) fn source(document: &Document, say: &mut impl FnMut(Mark) -> String) -> Vec<String> {
    let text = document.text();
    let lines = document.lines().iter().map(|line| {
        let whole = text.get(line.range()).unwrap_or_default();
        let part = |from: u32, to: u32| whole.get(from as usize..to as usize).unwrap_or_default();
        let mut out = part(0, line.content.start).to_string();
        for inline in &line.inlines {
            match &inline.kind {
                InlineKind::Note { id, anchor } => {
                    let (id, anchor) = (*id, *anchor);
                    out.push_str(&say(Mark::Note { id, anchor }));
                }
                InlineKind::Attachment { id, image, label } => {
                    // As it is written, so with its escapes.
                    let (id, image) = (*id, *image);
                    let label = part(label.start, label.end).into();
                    out.push_str(&say(Mark::Attachment { id, image, label }));
                }
                InlineKind::Person(id) => out.push_str(&say(Mark::Person(*id))),
                InlineKind::Tag(id) => {
                    let after = part(inline.range.end, line.content.end);
                    let apart = (out.is_empty() || out.ends_with(' '))
                        && (after.is_empty() || after.starts_with(' '));
                    let said = say(Mark::Tag(*id));
                    out.push_str(&short_tag(&said).filter(|_| apart).unwrap_or(said));
                }
                _ => out.push_str(part(inline.range.start, inline.range.end)),
            }
        }
        let fields = line.fields().written();
        if fields.is_empty() {
            out.push_str(part(line.content.end, line.len as u32));
        }
        for field in fields {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            // An id is the end of a field; words in quotes are not looked into.
            let id = field.split_once("[n:").and_then(|(name, id)| {
                let id = Id::parse(id.strip_suffix(']')?)?;
                (!name.starts_with("to:")).then_some((name, id))
            });
            match id {
                Some(("@", id)) => out.push_str(&say(Mark::Person(id))),
                Some((name, id)) => {
                    out.push_str(name);
                    out.push_str(&say(Mark::Note { id, anchor: None }));
                }
                None => out.push_str(&field),
            }
        }
        out
    });
    lines.collect()
}

/// A tag without brackets, if its name needs none.
fn short_tag(tag: &str) -> Option<String> {
    let name = tag.strip_prefix("#[[")?.strip_suffix("]]")?;
    let part = |c: char| c.is_alphanumeric() || matches!(c, '-' | '/');
    let words = name.chars().any(|c| !c.is_ascii_digit());
    (words && name.chars().all(part)).then(|| format!("#{name}"))
}

/// A name in Markdown, where it must not begin anything.
pub(crate) fn plain(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(
            c,
            '\\' | '`' | '*' | '_' | '~' | '[' | ']' | '<' | '>' | '|'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn cleaned(names: &[String]) -> Vec<String> {
    names.iter().map(|name| clean(name)).collect()
}
