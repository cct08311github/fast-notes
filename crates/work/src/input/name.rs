//! `@name` in a typed line.

use fastnotes_core::id::Id;

use super::{InputError, Member};

/// The names written after an `@` that starts the line or follows a blank.
pub(super) fn mentions(line: &str) -> impl Iterator<Item = &str> {
    let words = line.split(char::is_whitespace);
    words.filter_map(|word| word.strip_prefix('@').filter(|name| !name.is_empty()))
}

/// The line without its mention, and the name in it. The blank before the
/// mention stays and those after it go, so that the words around do not join.
pub(super) fn take(line: &str) -> Result<(String, Option<&str>), InputError> {
    let mut found = mentions(line);
    let Some(name) = found.next() else {
        return Ok((line.to_string(), None));
    };
    if found.next().is_some() {
        return Err(InputError::SeveralPeople);
    }
    let written = format!("@{name}");
    let mut starts = line.match_indices(&written).map(|(at, _)| at);
    // The same letters inside a word, or followed by more of one, are no mention.
    let whole = starts.find(|&at| {
        let before = line.get(..at).unwrap_or_default();
        let after = line.get(at + written.len()..).unwrap_or_default();
        (before.is_empty() || before.ends_with(char::is_whitespace))
            && (after.is_empty() || after.starts_with(char::is_whitespace))
    });
    let Some(at) = whole else {
        return Ok((line.to_string(), None));
    };
    let before = line.get(..at).unwrap_or_default();
    let mut after = line.get(at + written.len()..).unwrap_or_default();
    if !before.is_empty() {
        after = after.trim_start();
    }
    Ok((format!("{before}{after}"), Some(name)))
}

/// The names that mean a member: the full one, without the family name, and
/// without a family name of two characters when the whole is long enough.
fn accepted(member: &Member) -> impl Iterator<Item = &str> {
    let name = member.name.as_str();
    let long = name.chars().count() >= 4;
    let skip = |count| {
        name.char_indices()
            .nth(count)
            .and_then(|(at, _)| name.get(at..))
    };
    let short = [skip(1), skip(2).filter(|_| long)];
    let manager = member.manager.then_some("主管");
    let all = std::iter::once(name).chain(short.into_iter().flatten());
    all.chain(manager).filter(|name| !name.is_empty())
}

/// The one person a written name means.
pub(super) fn resolve(written: &str, me: Id, members: &[Member]) -> Result<Id, InputError> {
    if written == "我" {
        return Ok(me);
    }
    let those = |fits: &dyn Fn(&str) -> bool| -> Vec<Id> {
        let found = members.iter().filter(|member| accepted(member).any(fits));
        found.map(|member| member.id).collect()
    };
    let matches = those(&|name| name == written);
    let name = written.to_string();
    match matches.as_slice() {
        [only] => Ok(*only),
        [] => {
            let suggestion = match those(&|name| written.starts_with(name)).as_slice() {
                [only] => Some(*only),
                _ => None,
            };
            Err(InputError::Unknown { name, suggestion })
        }
        _ => Err(InputError::Ambiguous { name, matches }),
    }
}
