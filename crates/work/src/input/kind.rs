//! What a note is, typed as one line such as `會議 1/5 14:00 週會`, and that line again.

use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;
use fastnotes_core::syntax::Due;

use super::{date, InputError};
use crate::note::{Light, NoteKind};

/// Why the line is refused. The screen turns this into words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KindError {
    /// The first word is no kind of note.
    NoSuchKind {
        /// As written.
        written: String,
    },
    /// Not a day, year or month that exists.
    NoSuchTime {
        /// As written.
        written: String,
    },
    /// The end is before the beginning.
    Backwards,
    /// Words that this kind has no place for.
    Extra {
        /// As written.
        written: String,
    },
    /// No goal has this title.
    NoSuchGoal {
        /// As written.
        written: String,
    },
    /// A light needs a reason.
    NoReason,
    /// A person is made by adding a member, and stays one.
    Person,
}

const LIGHTS: [(Light, [&str; 4]); 3] = [
    (Light::Green, ["綠燈", "绿灯", "綠", "绿"]),
    (Light::Yellow, ["黃燈", "黄灯", "黃", "黄"]),
    (Light::Red, ["紅燈", "红灯", "紅", "红"]),
];

/// Splits off the first word.
fn word(text: &str) -> (&str, &str) {
    let text = text.trim();
    let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    (word, rest.trim())
}

/// Reads the line. `now` is what the note is so far, of which is kept what the line does
/// not say; `goal` finds a goal by its title.
pub fn kind(
    line: &str,
    today: Date,
    now: &NoteKind,
    goal: impl Fn(&str) -> Option<Id>,
) -> Result<NoteKind, KindError> {
    if let NoteKind::Person { .. } = now {
        return Err(KindError::Person);
    }
    let (first, rest) = word(line);
    let (kind, rest) = match first {
        "" | "一般" | "一般筆記" | "一般笔记" | "筆記" | "笔记" => {
            (NoteKind::Plain, rest)
        }
        "工作" => (NoteKind::Work, rest),
        "專案" | "专案" | "項目" | "项目" | "主題" | "主题" => {
            (NoteKind::Project { major: false }, rest)
        }
        "重大專案" | "重大专案" | "重大項目" | "重大项目" => {
            (NoteKind::Project { major: true }, rest)
        }
        "會議" | "会议" => return meeting(rest, today, now),
        "目標" | "目标" => return year_goal(rest, today, now),
        "重點" | "重点" => return focus(rest, today, now, goal),
        _ => {
            return Err(KindError::NoSuchKind {
                written: first.into(),
            })
        }
    };
    match rest {
        "" => Ok(kind),
        _ => Err(KindError::Extra {
            written: rest.into(),
        }),
    }
}

/// The day of a meeting, which may have passed.
fn meeting_day(word: &str, today: Date) -> Result<Option<Date>, KindError> {
    let missing = || KindError::NoSuchTime {
        written: word.into(),
    };
    match date::read(word, today) {
        Ok(Some(Due::Day(day))) | Err(InputError::DayPassed { date: day }) => Ok(Some(day)),
        Ok(_) => Ok(None),
        Err(InputError::YearNeeded { .. }) => {
            let full = format!("{}/{word}", today.year());
            match date::read(&full, today) {
                Ok(Some(Due::Day(day))) => Ok(Some(day)),
                _ => Err(missing()),
            }
        }
        Err(_) => Err(missing()),
    }
}

/// A time such as `9:30`, in the one form that sorts.
fn clock(word: &str) -> Option<Result<String, KindError>> {
    let (hour, minute) = word.split_once([':', '：'])?;
    let read = |text: &str, most: u16| date::number(text, 2).filter(|n| *n <= most);
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits(hour) || !digits(minute) {
        return None;
    }
    let time = match (read(hour, 23), read(minute, 59)) {
        (Some(hour), Some(minute)) if word.ends_with(|c: char| c.is_ascii_digit()) => {
            Ok(format!("{hour:02}:{minute:02}"))
        }
        _ => Err(KindError::NoSuchTime {
            written: word.into(),
        }),
    };
    Some(time)
}

fn meeting(mut rest: &str, today: Date, now: &NoteKind) -> Result<NoteKind, KindError> {
    let mut day = match now {
        NoteKind::Meeting { date, .. } => *date,
        _ => today,
    };
    let (first, after) = word(rest);
    if let Some(found) = meeting_day(first, today)? {
        (day, rest) = (found, after);
    }
    let (first, after) = word(rest);
    let time = clock(first).transpose()?;
    if time.is_some() {
        rest = after;
    }
    Ok(NoteKind::Meeting {
        date: day,
        time,
        series: (!rest.is_empty()).then(|| rest.to_string()),
    })
}

/// A beginning and an end, joined by a dash; the end may be read by what the
/// beginning says.
fn span<T: PartialOrd>(
    word: &str,
    read: impl Fn(&str) -> Option<T>,
    end: impl Fn(&str, &T) -> Option<T>,
) -> Option<Result<(T, Option<T>), KindError>> {
    let (from, to) = match word.split_once(['-', '～', '~']) {
        Some((from, to)) => (from, Some(to)),
        None => (word, None),
    };
    let from = read(from)?;
    Some(match to.map(|to| end(to, &from)) {
        None => Ok((from, None)),
        Some(Some(to)) if to >= from => Ok((from, Some(to))),
        Some(Some(_)) => Err(KindError::Backwards),
        Some(None) => Err(KindError::NoSuchTime {
            written: word.into(),
        }),
    })
}

fn year(text: &str) -> Option<u16> {
    let text = text.strip_suffix('年').unwrap_or(text);
    date::number(text, 4).filter(|year| *year >= 1000)
}

fn year_goal(mut rest: &str, today: Date, now: &NoteKind) -> Result<NoteKind, KindError> {
    let (first, after) = word(rest);
    let (from, to) = match span(first, year, |text, _| year(text)).transpose()? {
        Some(years) => {
            rest = after;
            years
        }
        None => match now {
            NoteKind::Goal { from, to, .. } => (*from, *to),
            _ => (today.year(), None),
        },
    };
    let (first, reason) = word(rest);
    let light = LIGHTS.iter().find(|(_, names)| names.contains(&first));
    let light = light.map(|(light, _)| *light);
    let reason = match light {
        Some(_) if reason.is_empty() => return Err(KindError::NoReason),
        Some(_) => reason.to_string(),
        None if rest.is_empty() => String::new(),
        None => {
            return Err(KindError::Extra {
                written: rest.into(),
            })
        }
    };
    // The day a light was set stays while it says the same.
    let kept = match now {
        NoteKind::Goal {
            light: old,
            reason: why,
            updated,
            ..
        } if *old == light && *why == reason => *updated,
        _ => None,
    };
    Ok(NoteKind::Goal {
        from,
        to,
        light,
        reason,
        updated: light.and(kept.or(Some(today))),
    })
}

/// The number of a month written as `N月`.
fn month_number(text: &str) -> Option<u8> {
    u8::try_from(date::number(text.strip_suffix('月')?, 2)?).ok()
}

/// The last month of a span: `N月` alone is the first such month from `from` on.
fn last_month(text: &str, from: Month, today: Date) -> Option<Month> {
    match month_number(text) {
        Some(number) => Month::new(from.year() + u16::from(number < from.number()), number),
        None => month(text, today),
    }
}

fn month(text: &str, today: Date) -> Option<Month> {
    if text.ends_with('月') {
        let number = month_number(text)?;
        // Far back means next year, as for the day of a task.
        let next = number + 6 <= today.month();
        return Month::new(today.year() + u16::from(next), number);
    }
    let (year, number) = text.split_once('/')?;
    let year = date::number(year, 4).filter(|year| *year >= 1000)?;
    Month::new(year, u8::try_from(date::number(number, 2)?).ok()?)
}

fn focus(
    mut rest: &str,
    today: Date,
    now: &NoteKind,
    goal: impl Fn(&str) -> Option<Id>,
) -> Result<NoteKind, KindError> {
    let (first, after) = word(rest);
    let start = |text: &str| month(text, today);
    let end = |text: &str, from: &Month| last_month(text, *from, today);
    let (from, to) = match span(first, start, end).transpose()? {
        Some(months) => {
            rest = after;
            months
        }
        None => match now {
            NoteKind::Focus { from, to, .. } => (*from, *to),
            _ => (today.in_month(), None),
        },
    };
    let goal = match (rest, now) {
        ("", NoteKind::Focus { goal, .. }) => *goal,
        ("", _) => None,
        (title, _) => Some(goal(title).ok_or(KindError::NoSuchGoal {
            written: title.into(),
        })?),
    };
    Ok(NoteKind::Focus { from, to, goal })
}

/// The line that says what a note is. [`kind`] reads it back; `goal` names a goal.
pub fn kind_words(kind: &NoteKind, today: Date, goal: impl Fn(Id) -> Option<String>) -> String {
    let mut words = Vec::new();
    match kind {
        NoteKind::Plain => words.push("一般筆記".to_string()),
        NoteKind::Work => words.push("工作".into()),
        NoteKind::Person { .. } => words.push("人員".into()),
        NoteKind::Project { major: false } => words.push("專案".into()),
        NoteKind::Project { major: true } => words.push("重大專案".into()),
        NoteKind::Meeting { date, series, time } => {
            words.push("會議".into());
            let short = format!("{}/{}", date.month(), date.day());
            let same = matches!(meeting_day(&short, today), Ok(Some(day)) if day == *date);
            words.push(match same {
                true => short,
                false => format!("{}/{short}", date.year()),
            });
            words.extend(time.clone());
            words.extend(series.clone());
        }
        NoteKind::Goal {
            from,
            to,
            light,
            reason,
            ..
        } => {
            words.push("目標".into());
            words.push(match to {
                Some(to) => format!("{from}-{to}"),
                None => from.to_string(),
            });
            let light = LIGHTS.iter().find(|(l, _)| Some(*l) == *light);
            if let Some((_, [name, ..])) = light {
                words.push((*name).into());
                words.push(reason.clone());
            }
        }
        NoteKind::Focus { from, to, goal: id } => {
            words.push("重點".into());
            let month = |month: &Month| format!("{}/{}", month.year(), month.number());
            words.push(match to {
                Some(to) => format!("{}-{}", month(from), month(to)),
                None => month(from),
            });
            words.extend(id.and_then(goal));
        }
    }
    words.retain(|word| !word.is_empty());
    words.join(" ")
}
