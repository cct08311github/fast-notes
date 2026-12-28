//! What [`crate::export::ArchiveFormat::Json`] wrote. That a file says so proves nothing,
//! so its texts go the same way as pages of Markdown.

use std::collections::{HashMap, HashSet};

use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Document, Mark, MAX_BYTES};
use fastnotes_note::{Origin, MAX_ITEMS, MAX_NAME};
use fastnotes_work::{Light, NoteKind};
use serde_json::Value;

use super::markdown::Page;
use super::{blank, limited, too_many_lines, Body, Found, Source, LARGEST};
use crate::export::{plain, source};

/// How much room reading a file may take, as its values take far more than their
/// characters.
const MEMORY: usize = 512 << 20;

/// Why a file is not taken for its size.
const TOO_LARGE: &str = "檔案太大，請分幾次匯出";

/// How many bytes names may still add to what one import makes. A short file can name a
/// long name any number of times, so this is asked before each is copied.
pub struct Room(usize);

impl Default for Room {
    fn default() -> Self {
        Room(LARGEST)
    }
}

impl Room {
    #[cfg(feature = "test-hooks")]
    pub(super) fn of(len: usize) -> Self {
        Room(len)
    }

    /// Takes room for this many if there is that much, for what may be given back.
    pub(super) fn lend(&mut self, len: usize) -> bool {
        let left = self.0.checked_sub(len);
        self.0 = left.unwrap_or(self.0);
        left.is_some()
    }

    pub(super) fn put_back(&mut self, len: usize) {
        self.0 += len;
    }

    /// Takes room for this many; nothing is left once there was not enough.
    fn take(&mut self, len: usize) -> bool {
        let left = self.0.checked_sub(len);
        self.0 = left.unwrap_or(0);
        left.is_some()
    }
}

/// The notes of a file, or why there are none.
pub fn read(
    file: &Source,
    bytes: &[u8],
    now: u64,
    room: &mut Room,
) -> Result<Vec<Found>, &'static str> {
    const OTHER: &str = "不是這個程式匯出的 JSON";
    if needed(bytes) > MEMORY {
        return Err(TOO_LARGE);
    }
    let whole: Value = serde_json::from_slice(bytes).map_err(|_| OTHER)?;
    if whole["format"] != "fastnotes" {
        return Err(OTHER);
    }
    if whole["version"] != 1 {
        return Err("是比較新的版本匯出的，請先更新程式");
    }
    let named = whole["names"].as_object().ok_or(OTHER)?.iter();
    let named =
        named.filter_map(|(id, name)| Some((Id::parse(id)?, cut(name.as_str()?).to_string())));
    let named: HashMap<Id, String> = named.collect();
    let notes = whole["notes"].as_array().ok_or(OTHER)?;
    let ids = notes
        .iter()
        .filter_map(|note| Id::parse(note["id"].as_str()?));
    let ids: HashSet<Id> = ids.collect();
    let notes = notes.iter();
    let notes = notes.map(|note| {
        let (mut found, tags) = one(file, note, now).ok_or(OTHER)?;
        let (tags, cut) = tags_of(&tags, &named, room).ok_or(TOO_LARGE)?;
        found.tags = tags;
        found.cut += cut;
        let written = note["text"].as_str().ok_or(OTHER)?;
        found.body = if written.len() > MAX_BYTES || too_many_lines(written) {
            // Left as it is, to be refused where all texts are looked at, which counts
            // only one kind of line end.
            found.note.text = written.replace('\r', "\n");
            Body::Ready
        } else {
            let text = text(written, &ids, &named, room).ok_or(TOO_LARGE)?;
            Body::Page(Page::own(&text))
        };
        Ok(found)
    });
    notes.collect()
}

/// About how much room the values of a text of JSON take, rather too much than too
/// little: an object or a list holds room for several as soon as it holds one.
fn needed(bytes: &[u8]) -> usize {
    let (mut room, mut string, mut skip) = (bytes.len(), false, false);
    for byte in bytes {
        if std::mem::take(&mut skip) {
            continue;
        }
        let more = match byte {
            b'\\' if string => {
                skip = true;
                0
            }
            b'"' => {
                string = !string;
                usize::from(string) * 32
            }
            _ if string => 0,
            b'{' => 700,
            b'[' => 170,
            b',' => 128,
            _ => 0,
        };
        room = room.saturating_add(more);
    }
    room
}

/// A name no longer than one may be. What this program wrote is not.
fn cut(name: &str) -> &str {
    let mut end = name.len().min(MAX_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.get(..end).unwrap_or_default()
}

/// The names of these tags and how many more there were than a note may have, or none
/// if there is no room for them.
fn tags_of(
    ids: &[String],
    named: &HashMap<Id, String>,
    room: &mut Room,
) -> Option<(Vec<String>, usize)> {
    let mut tags = Vec::new();
    let mut cut = 0;
    let names = ids.iter().filter_map(|id| named.get(&Id::parse(id)?));
    for name in names.filter(|name| !name.trim().is_empty()) {
        if tags.len() >= MAX_ITEMS / 2 {
            cut += 1;
            continue;
        }
        if !room.take(name.len()) {
            return None;
        }
        tags.push(name.clone());
    }
    Some((limited(tags).0, cut))
}

/// A note without its text and tags, and the ids of the tags.
fn one(file: &Source, read: &Value, now: u64) -> Option<(Found, Vec<String>)> {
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
    let (aliases, cut) = limited(words(&read["aliases"])?);
    note.aliases = aliases;
    let tags = words(&read["tags"])?;
    read["text"].as_str()?;
    let found = Found {
        file: file.name.clone(),
        name: note.title.clone(),
        id: Some(Id::parse(read["id"].as_str()?)?),
        note,
        tags: Vec::new(),
        cut,
        changed: false,
        retimed: false,
        unchecked: false,
        body: Body::Ready,
    };
    Some((found, tags))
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

/// The text as Markdown, where a note is named by its id; none if there is no room for
/// the names.
fn text(
    text: &str,
    ids: &HashSet<Id>,
    named: &HashMap<Id, String>,
    room: &mut Room,
) -> Option<String> {
    let Ok(document) = Document::parse(text.into()) else {
        // It is refused where all texts are looked at.
        return Some(text.into());
    };
    let mut over = false;
    let mut name = |id: Id| match named.get(&id) {
        Some(name) if !over && room.take(name.len()) => name.as_str(),
        Some(_) => {
            over = true;
            ""
        }
        None => "找不到的筆記",
    };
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
    (!over).then(|| lines.join("\n"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Arc;

    use super::*;

    const TAG: &str = "0123456789abcdef0123456789abcdef";

    fn file(notes: usize, text: &str, tags: &[&str], name: &str) -> (Source, Vec<u8>) {
        let notes: Vec<Value> = (0..notes)
            .map(|at| {
                serde_json::json!({
                    "id": format!("{:032x}", at + 1), "title": "題", "text": text,
                    "kind": {"is": "plain"}, "tags": tags, "aliases": [],
                    "origin": "written", "created_ms": 1,
                })
            })
            .collect();
        let whole = serde_json::json!({
            "format": "fastnotes", "version": 1, "names": {TAG: name}, "notes": notes,
        });
        let source = Source {
            chosen: None,
            name: "很多.json".into(),
            changed_ms: None,
            bytes: Ok(Vec::new()),
        };
        (source, serde_json::to_vec(&whole).unwrap())
    }

    #[test]
    fn marks_of_a_long_name_stop_when_there_is_no_room() {
        let marks = format!("#[t:{TAG}]\n").repeat(100);
        let (source, bytes) = file(1, &marks, &[], &"名".repeat(100_000));
        let mut room = Room(10 * MAX_NAME);
        let read = read(&source, &bytes, 2, &mut room);
        assert_eq!(read.err(), Some(TOO_LARGE));
        assert_eq!(room.0, 0);
    }

    #[test]
    fn tags_of_a_long_name_stop_when_there_is_no_room() {
        let (source, bytes) = file(100, "", &[TAG], &"a".repeat(MAX_NAME));
        let mut room = Room(10 * MAX_NAME);
        assert_eq!(
            read(&source, &bytes, 2, &mut room).err(),
            Some(TOO_LARGE),
            "each note has its own copy"
        );
        let mut room = Room(100 * MAX_NAME);
        assert_eq!(read(&source, &bytes, 2, &mut room).unwrap().len(), 100);
        assert_eq!(room.0, 0);
    }

    #[test]
    fn what_marks_of_names_add_is_counted() {
        let marks = format!("#[t:{TAG}] @[n:{TAG}] [[n:{TAG}]]");
        let (source, bytes) = file(1, &marks, &[], "名");
        let mut room = Room(100);
        assert!(read(&source, &bytes, 2, &mut room).is_ok());
        assert_eq!(room.0, 100 - 3 * "名".len());
    }

    #[test]
    fn many_small_values_are_refused_by_the_room_they_take() {
        let text = format!("[{}0]", "{\"\":0},".repeat(700_000));
        let (source, _) = file(0, "", &[], "名");
        let read = read(&source, text.as_bytes(), 2, &mut Room::default());
        assert_eq!(read.err(), Some(TOO_LARGE));
    }

    #[test]
    fn marks_within_texts_take_no_room_of_their_own() {
        let text = format!("\"{}\\\"{{\"", "{[,".repeat(100));
        assert_eq!(needed(text.as_bytes()), text.len() + 32);
    }

    #[test]
    fn a_name_is_cut_where_a_character_ends() {
        let long = "名".repeat(MAX_NAME);
        assert_eq!(cut(&long).len(), MAX_NAME / 3 * 3);
        let (source, bytes) = file(1, "", &[TAG], &long);
        let found = read(&source, &bytes, 2, &mut Room(MAX_NAME)).unwrap();
        assert_eq!(found[0].tags[0].len(), MAX_NAME / 3 * 3);
    }

    #[test]
    fn many_notes_of_one_file_share_its_name() {
        let (source, bytes) = file(50, "x", &[], "名");
        let found = read(&source, &bytes, 2, &mut Room(0)).unwrap();
        assert_eq!(Arc::strong_count(&source.name), 51);
        assert!(found.iter().all(|one| one.note.origin_note.is_empty()));
    }
}
