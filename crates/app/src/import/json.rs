//! What [`crate::export::ArchiveFormat::Json`] wrote. That a file says so proves nothing,
//! so its texts go the same way as pages of Markdown.

use std::collections::{HashMap, HashSet};

use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Document, Mark, MAX_BYTES};
use fastnotes_note::Origin;
use fastnotes_work::{Light, NoteKind};
use serde_json::Value;

use super::markdown::Page;
use super::{blank, several, too_many_lines, Body, Found, Source};
use crate::export::{plain, source};

/// How many values a file may have, as each takes far more room than its characters.
const VALUES: usize = 4_000_000;

/// The notes of a file, or why there are none.
pub fn read(file: &Source, bytes: &[u8], now: u64) -> Result<Vec<Found>, &'static str> {
    const OTHER: &str = "不是這個程式匯出的 JSON";
    let values = bytes.iter().filter(|b| b"[{,".contains(b)).count();
    if values > VALUES {
        return Err("檔案太大，請分幾次匯出");
    }
    let whole: Value = serde_json::from_slice(bytes).map_err(|_| OTHER)?;
    if whole["format"] != "fastnotes" {
        return Err(OTHER);
    }
    if whole["version"] != 1 {
        return Err("是比較新的版本匯出的，請先更新程式");
    }
    let named = whole["names"].as_object().ok_or(OTHER)?.iter();
    let named = named.filter_map(|(id, name)| Some((Id::parse(id)?, name.as_str()?.into())));
    let named: HashMap<Id, String> = named.collect();
    let notes = whole["notes"].as_array().ok_or(OTHER)?;
    let ids = notes
        .iter()
        .filter_map(|note| Id::parse(note["id"].as_str()?));
    let ids: HashSet<Id> = ids.collect();
    let notes = notes.iter();
    let notes = notes.map(|note| one(file, note, &ids, &named, now).ok_or(OTHER));
    notes.collect()
}

fn one(
    file: &Source,
    read: &Value,
    ids: &HashSet<Id>,
    named: &HashMap<Id, String>,
    now: u64,
) -> Option<Found> {
    let mut note = blank(file, read["title"].as_str()?, now);
    note.created_ms = read["created_ms"].as_u64()?.min(now);
    note.kind = kind(&read["kind"])?;
    note.origin = match read["origin"].as_str()? {
        "recognised" => Origin::Recognised,
        "generated" => Origin::Generated,
        _ => Origin::Imported,
    };
    note.sensitive = read["sensitive"].as_bool().unwrap_or(false);
    let words = |value: &Value| {
        let all = value.as_array()?.iter();
        all.map(|one| one.as_str().map(String::from))
            .collect::<Option<Vec<_>>>()
    };
    note.aliases = several(words(&read["aliases"])?);
    let tags = words(&read["tags"])?.into_iter();
    let tags = tags.filter_map(|id| named.get(&Id::parse(&id)?).cloned());
    let tags = several(tags);
    let written = read["text"].as_str()?;
    let body = if written.len() > MAX_BYTES || too_many_lines(written) {
        // Left as it is, to be refused where all texts are looked at, which counts only
        // one kind of line end.
        note.text = written.replace('\r', "\n");
        Body::Ready
    } else {
        Body::Page(Page::own(&text(written, ids, named)))
    };
    Some(Found {
        file: file.name.clone(),
        name: note.title.clone(),
        id: Some(Id::parse(read["id"].as_str()?)?),
        note,
        tags,
        body,
    })
}

/// What a note is; one about a person becomes a plain one, as only a team has people.
fn kind(read: &Value) -> Option<NoteKind> {
    let year = |value: &Value| u16::try_from(value.as_u64()?).ok();
    let words = |value: &Value| value.as_str().map(String::from);
    // Absent and wrong are not the same.
    fn maybe<T>(value: &Value, read: impl Fn(&Value) -> Option<T>) -> Option<Option<T>> {
        match value.is_null() {
            true => Some(None),
            false => read(value).map(Some),
        }
    }
    let day = |value: &Value| Date::parse(value.as_str()?);
    let month = |value: &Value| Month::parse(value.as_str()?);
    Some(match read["is"].as_str()? {
        "plain" | "person" => NoteKind::Plain,
        "work" => NoteKind::Work,
        "meeting" => NoteKind::Meeting {
            date: day(&read["date"])?,
            series: maybe(&read["series"], words)?,
            time: maybe(&read["time"], words)?,
        },
        "project" => NoteKind::Project {
            major: read["major"].as_bool()?,
        },
        "goal" => NoteKind::Goal {
            from: year(&read["from"])?,
            to: maybe(&read["to"], year)?,
            light: maybe(&read["light"], |light| match light.as_str()? {
                "green" => Some(Light::Green),
                "yellow" => Some(Light::Yellow),
                "red" => Some(Light::Red),
                _ => None,
            })?,
            reason: words(&read["reason"])?,
            updated: maybe(&read["updated"], day)?,
        },
        "focus" => NoteKind::Focus {
            from: month(&read["from"])?,
            to: maybe(&read["to"], month)?,
            goal: maybe(&read["goal"], |id| Id::parse(id.as_str()?))?,
        },
        _ => return None,
    })
}

/// The text as Markdown, where a note is named by its id.
fn text(text: &str, ids: &HashSet<Id>, named: &HashMap<Id, String>) -> String {
    let Ok(document) = Document::parse(text.into()) else {
        // It is refused where all texts are looked at.
        return text.into();
    };
    let name = |id: Id| named.get(&id).map_or("找不到的筆記", String::as_str);
    let lines = source(&document, &mut |mark| match mark {
        Mark::Note { id, anchor } if ids.contains(&id) => match anchor {
            Some(anchor) => format!("[[{id}#^{anchor}]]"),
            None => format!("[[{id}]]"),
        },
        Mark::Note { id, .. } => plain(name(id)),
        Mark::Person(id) => format!("@{}", plain(name(id))),
        Mark::Tag(id) => format!("#[[{}]]", name(id)),
        Mark::Attachment { id, label, .. } => format!("[{label}](a:{id})"),
    });
    lines.join("\n")
}
