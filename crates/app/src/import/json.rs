//! What [`crate::export::ArchiveFormat::Json`] wrote: notes as they were, with their ids.

use std::collections::HashMap;
use std::rc::Rc;

use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Document, InlineKind};
use fastnotes_note::Origin;
use fastnotes_vault::Error;
use fastnotes_work::{Light, NoteKind};
use serde_json::Value;

use super::{blank, several, Body, Found, Names, Source};

/// The notes of a file, or why there are none.
pub fn read(file: &Source, bytes: &[u8], now: u64) -> Result<Vec<Found>, &'static str> {
    const OTHER: &str = "不是這個程式匯出的 JSON";
    let whole: Value = serde_json::from_slice(bytes).map_err(|_| OTHER)?;
    if whole["format"] != "fastnotes" {
        return Err(OTHER);
    }
    if whole["version"] != 1 {
        return Err("是比較新的版本匯出的，請先更新程式");
    }
    let named = whole["names"].as_object().ok_or(OTHER)?.iter();
    let named = named.filter_map(|(id, name)| Some((Id::parse(id)?, name.as_str()?.into())));
    let named: Rc<HashMap<Id, String>> = Rc::new(named.collect());
    let notes = whole["notes"].as_array().ok_or(OTHER)?.iter();
    let notes = notes.map(|note| one(file, note, &named, now).ok_or(OTHER));
    notes.collect()
}

fn one(file: &Source, read: &Value, named: &Rc<HashMap<Id, String>>, now: u64) -> Option<Found> {
    let mut note = blank(file, read["title"].as_str()?, now);
    note.text = read["text"].as_str()?.into();
    note.created_ms = read["created_ms"].as_u64()?;
    note.kind = kind(&read["kind"])?;
    note.origin = match read["origin"].as_str()? {
        "written" => Origin::Written,
        "recognised" => Origin::Recognised,
        "generated" => Origin::Generated,
        "locked" => Origin::Locked,
        _ => Origin::Imported,
    };
    note.origin_note = read["origin_note"].as_str()?.into();
    let words = |value: &Value| {
        let all = value.as_array()?.iter();
        all.map(|one| one.as_str().map(String::from))
            .collect::<Option<Vec<_>>>()
    };
    note.aliases = several(words(&read["aliases"])?);
    let tags = words(&read["tags"])?.into_iter();
    let tags = tags.filter_map(|id| named.get(&Id::parse(&id)?).cloned());
    Some(Found {
        file: file.name.clone(),
        name: note.title.clone(),
        id: Some(Id::parse(read["id"].as_str()?)?),
        note,
        tags: several(tags),
        body: Body::Native(named.clone()),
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

/// The text with the tags that these names have here. Files are not brought in, so only
/// their names stay.
pub fn own(
    text: &str,
    tags: &HashMap<Id, String>,
    names: &mut Names,
    id: &mut dyn FnMut() -> Result<Id, Error>,
) -> Result<String, Error> {
    let Ok(document) = Document::parse(text.into()) else {
        // It is refused where all texts are looked at.
        return Ok(text.into());
    };
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for line in document.lines() {
        for inline in &line.inlines {
            let place = |at: u32| line.start + at as usize;
            let new = match &inline.kind {
                InlineKind::Tag(tag) => match tags.get(tag).filter(|name| !name.is_empty()) {
                    Some(name) => format!("#[t:{}]", names.tag(name, id)?),
                    None => continue,
                },
                InlineKind::Attachment { label, .. } => {
                    names.left += 1;
                    // As it was written, so its escapes stay.
                    let label = text.get(place(label.start)..place(label.end));
                    format!("（附件：{}）", label.unwrap_or_default())
                }
                _ => continue,
            };
            out.push_str(
                text.get(done..place(inline.range.start))
                    .unwrap_or_default(),
            );
            out.push_str(&new);
            done = place(inline.range.end);
        }
    }
    out.push_str(text.get(done..).unwrap_or_default());
    Ok(out)
}
