//! A note that several people changed at the same place: what there is to choose from,
//! one of which is stored as what they all come to (`docs/team.md` §6).

use fastnotes_core::id::Id;
use fastnotes_core::merge::Part;
use fastnotes_core::syntax::Document;
use fastnotes_note::merge::{Joined, Open, Pick};
use fastnotes_note::{Note, Object, VersionId};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};

use crate::board::{pick_row, Part as Rows};
use crate::desk::{title_of, Desk};
use crate::past::{How, Past, Pasts};
use crate::vaults::Home;

/// What there was to choose from: the versions with what was in them, and what they came
/// to. The one that was not sent has no name, and it changes as the user writes.
#[derive(Clone)]
pub(crate) struct Seen {
    states: Vec<(Option<VersionId>, Option<Object>)>,
    joined: Joined,
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// The notes of the team with something to choose, for who may do it, by their title.
    pub fn undecided(&self) -> Vec<(Id, String)> {
        let team = self.vaults().team.iter();
        let ids = team.flat_map(|team| team.open_choices());
        let ids = ids.filter(|id| self.has_choice(**id));
        let ids = ids.filter(|id| self.vaults().may_change(Home::Team, **id, None));
        let named =
            ids.filter_map(|id| Some((*id, title_of(self.vaults().note_in(Home::Team, *id)?))));
        let mut named: Vec<_> = named.collect();
        named.sort_by(|a, b| a.1.cmp(&b.1));
        named
    }

    /// The same as rows of a page.
    pub(crate) fn undecided_rows(&self) -> Option<Rows> {
        let rows = self.undecided().into_iter();
        let rows: Vec<_> = rows.map(|(id, title)| pick_row(id, &title)).collect();
        (!rows.is_empty()).then(|| Rows::new("請選擇版本", rows))
    }

    /// Whether there is something to choose in the open note.
    pub fn is_undecided(&self) -> bool {
        self.page_origin()
            .is_some_and(|origin| origin.home == Home::Team)
            && self.open_note().is_some_and(|id| self.has_choice(id))
    }

    /// Whether there is something to choose from in a note. One can still count as open
    /// for what is shown when its lines no longer leave anything to choose.
    fn has_choice(&self, id: Id) -> bool {
        let team = self.vaults().team.as_ref();
        team.is_some_and(|team| {
            team.open_choices().contains(&id) && !team.joined(id).open.is_empty()
        })
    }

    /// What there is to choose from for the open note.
    pub fn choices(&self) -> Result<Pasts, Error> {
        let none = || Error::new(ErrorKind::NotFound);
        let id = self.open_note().ok_or_else(none)?;
        let origin = self
            .page_origin()
            .filter(|origin| origin.home == Home::Team)
            .ok_or_else(none)?;
        let team = self.vaults().team.as_ref().ok_or_else(none)?;
        let (states, joined) = (team.states(id), team.joined(id));
        let seen = Seen {
            states: states
                .iter()
                .map(|(name, state)| (*name, state.cloned()))
                .collect(),
            joined: joined.clone(),
        };
        let names: Vec<Option<VersionId>> = states.iter().map(|(name, _)| *name).collect();
        let states: Vec<_> = states.into_iter().map(|(_, state)| state).collect();
        let row = |object: Option<Object>, title: String, detail: String| {
            let note = match &object {
                Some(Object::Note(note)) => (**note).clone(),
                _ => Note::new(0),
            };
            Past {
                id,
                home: Home::Team,
                origin,
                time_ms: 0,
                note,
                how: How::Version {
                    object,
                    of: seen.clone(),
                    told: (title, detail),
                },
            }
        };
        let mut rows = Vec::new();
        if let Some(both) = joined.settle(&states, Pick::Both) {
            let detail = "兩人寫的都留下，之後可以自己刪改".into();
            rows.push(row(Some(both), "兩邊都保留".into(), detail));
        }
        for (at, (name, state)) in names.iter().zip(&states).enumerate() {
            let pick = if at == 0 { Pick::First } else { Pick::Second };
            let who = self.version_name(*name);
            rows.push(match joined.settle(&states, pick) {
                Some(object) => {
                    let detail = tell_picked(&joined, &object, pick);
                    row(Some(object), who, detail)
                }
                None => row(state.cloned(), who, self.tell_state(*state)),
            });
        }
        // One state alone is no choice.
        match joined.open.is_empty() {
            true => Err(none()),
            false => Ok(Pasts {
                of: Some(id),
                rows,
                whole: true,
            }),
        }
    }

    /// Whether these are still all the versions there are of it, and say what they did.
    pub(crate) fn still(&self, id: Id, of: &Seen) -> bool {
        let Some(team) = self.vaults().team.as_ref() else {
            return false;
        };
        let states = team.states(id).into_iter();
        let states = states.map(|(name, state)| (name, state.cloned()));
        states.eq(of.states.iter().cloned()) && team.joined(id) == of.joined
    }

    fn version_name(&self, version: Option<VersionId>) -> String {
        let Some(version) = version else {
            return "您的版本（還沒送出）".into();
        };
        let exchange = self.vaults().sharing.exchange.as_ref();
        let me = self.vaults().me(Home::Team);
        let seat = exchange.and_then(|e| e.received().roster().seat(version.seat));
        if exchange.is_some_and(|exchange| exchange.seat() == version.seat) {
            "您的版本".into()
        } else if seat.is_some_and(|seat| seat.person == me) {
            "您在另一台電腦的版本".into()
        } else {
            format!("{}的版本", self.seat_name(version.seat))
        }
    }

    fn tell_state(&self, state: Option<&Object>) -> String {
        match state {
            Some(Object::Note(note)) => format!("整則使用「{}」", title_of(note)),
            Some(Object::Merged { into }) => {
                let into = self.names().get(into).cloned().unwrap_or_default();
                format!("併入「{into}」")
            }
            Some(_) => "整則使用".into(),
            None => "刪除這則筆記".into(),
        }
    }
}

/// What this one has where the two differ.
fn tell_picked(joined: &Joined, object: &Object, pick: Pick) -> String {
    let mut said = Vec::new();
    let sides = joined.parts.iter().filter_map(|part| match part {
        Part::Line(_) => None,
        Part::Choice { first, second } => Some(match pick {
            Pick::Second => second,
            _ => first,
        }),
    });
    let sides: Vec<_> = sides.collect();
    if !sides.is_empty() {
        // This side may have nothing at the first place and its words at another one.
        let words = sides.iter().find_map(|line| line.as_ref());
        let mut words = match words {
            Some(line) => format!("「{}」", shown(line)),
            None => "刪掉這一行".into(),
        };
        if sides.len() > 1 {
            words.push_str(&format!("等 {} 處", sides.len()));
        }
        said.push(words);
    }
    if let Object::Note(note) = object {
        if joined.open.contains(&Open::Title) {
            said.push(format!("標題「{}」", title_of(note)));
        }
    }
    if joined.open.contains(&Open::Kind) {
        said.push("筆記種類不同".into());
    }
    said.join("、")
}

/// A line as it is read.
fn shown(line: &str) -> String {
    let document = Document::parse(line.trim_start().into());
    let words = document.map(|document| document.visible_text().text);
    words.unwrap_or_default().trim().to_string()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_is_told_by_the_first_words_that_side_has() {
        let choice = |first: Option<&str>, second: Option<&str>| Part::Choice {
            first: first.map(String::from),
            second: second.map(String::from),
        };
        let joined = Joined {
            object: None,
            open: vec![Open::Lines],
            parts: vec![choice(None, Some("取消")), choice(Some("改期"), None)],
        };
        let note = Object::Note(Box::new(Note::new(0)));
        let told = |pick| tell_picked(&joined, &note, pick);
        assert_eq!(told(Pick::First), "「改期」等 2 處");
        assert_eq!(told(Pick::Second), "「取消」等 2 處");
        let joined = Joined {
            parts: vec![choice(None, Some("取消"))],
            ..joined
        };
        assert_eq!(tell_picked(&joined, &note, Pick::First), "刪掉這一行");
    }
}
