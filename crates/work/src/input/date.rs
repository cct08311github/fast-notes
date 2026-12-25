//! The date word at the end of a typed line.

use fastnotes_core::date::{Date, Month, Weekday};
use fastnotes_core::syntax::Due;

use super::InputError;

/// A day without a year that is further back than this means next year.
const NEXT_YEAR_AFTER: i32 = 180;

/// Splits a date word, with a blank before it, off the end of the line. A last
/// word that is no date stays in the title.
pub(super) fn split(line: &str, today: Date) -> Result<(&str, Option<Due>), InputError> {
    let Some((at, blank)) = line.char_indices().rfind(|(_, c)| c.is_whitespace()) else {
        return Ok((line, None));
    };
    let word = line.get(at + blank.len_utf8()..).unwrap_or_default();
    Ok(match read(word, today)? {
        Some(due) => (line.get(..at).unwrap_or_default(), Some(due)),
        None => (line, None),
    })
}

pub(super) fn read(word: &str, today: Date) -> Result<Option<Due>, InputError> {
    let missing = || InputError::NoSuchDate {
        written: word.to_string(),
    };
    let ahead = |days| today.add_days(days).map(Due::Day).ok_or_else(missing);
    Ok(Some(match word {
        "待定" => Due::Undecided,
        "今天" => ahead(0)?,
        "明天" => ahead(1)?,
        "後天" | "后天" => ahead(2)?,
        _ => {
            if let Some((week, day)) = weekday(word) {
                return in_week(week, day, today, word).map(Some);
            }
            return numbers(word, today);
        }
    }))
}

#[derive(Clone, Copy, PartialEq)]
enum Week {
    /// The next such day, today included.
    Coming,
    This,
    Next,
}

/// Reads such words as `週五`, `本周日` or `下禮拜一`; Monday is 0.
fn weekday(word: &str) -> Option<(Week, i32)> {
    let (week, rest) = match (word.strip_prefix('本'), word.strip_prefix('下')) {
        (Some(rest), _) => (Week::This, rest),
        (_, Some(rest)) => (Week::Next, rest),
        _ => (Week::Coming, word),
    };
    let names = ["週", "周", "星期", "礼拜", "禮拜"];
    let day = names.iter().find_map(|name| rest.strip_prefix(name))?;
    let number = match day {
        "一" => 0,
        "二" => 1,
        "三" => 2,
        "四" => 3,
        "五" => 4,
        "六" => 5,
        "日" | "天" => 6,
        _ => return None,
    };
    Some((week, number))
}

fn in_week(week: Week, day: i32, today: Date, word: &str) -> Result<Due, InputError> {
    use Weekday::*;
    let now = match today.weekday() {
        Monday => 0,
        Tuesday => 1,
        Wednesday => 2,
        Thursday => 3,
        Friday => 4,
        Saturday => 5,
        Sunday => 6,
    };
    let days = match week {
        Week::Coming => (day - now).rem_euclid(7),
        Week::This => day - now,
        Week::Next => day - now + 7,
    };
    let date = today.add_days(days).ok_or_else(|| InputError::NoSuchDate {
        written: word.to_string(),
    })?;
    match days < 0 {
        true => Err(InputError::DayPassed { date }),
        false => Ok(Due::Day(date)),
    }
}

/// A number of at most `width` digits.
pub(super) fn number(text: &str, width: usize) -> Option<u16> {
    let digits = (1..=width).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    text.parse().ok().filter(|_| digits)
}

/// Reads `month/day` or `year/month/day`. A month out of range is no date.
fn numbers(word: &str, today: Date) -> Result<Option<Due>, InputError> {
    let parts: Vec<&str> = word.split('/').collect();
    let (year, month, day) = match parts.as_slice() {
        [month, day] => (None, *month, *day),
        [year, month, day] if year.len() == 4 => match number(year, 4) {
            Some(year) => (Some(year), *month, *day),
            None => return Ok(None),
        },
        _ => return Ok(None),
    };
    let month = number(month, 2).filter(|month| (1..=12).contains(month));
    let (Some(month), Some(day)) = (month, number(day, 2)) else {
        return Ok(None);
    };
    let (month, day) = (month as u8, day as u8);
    let date = match year {
        Some(year) => Date::new(year, month, day),
        None => return without_year(month, day, today, word).map(Some),
    };
    let written = word.to_string();
    let date = date.ok_or(InputError::NoSuchDate { written })?;
    Ok(Some(Due::Day(date)))
}

fn without_year(month: u8, day: u8, today: Date, word: &str) -> Result<Due, InputError> {
    let written = word.to_string();
    let this = Date::new(today.year(), month, day);
    // Where the day does not exist this year, the end of its month tells how
    // long ago it would have been.
    let near = this.or_else(|| Month::new(today.year(), month).map(Month::last_day));
    let long_ago = near.is_some_and(|near| near.days_until(today) > NEXT_YEAR_AFTER);
    let date = match long_ago {
        true => Date::new(today.year() + 1, month, day),
        false => this,
    };
    match date {
        None => Err(InputError::NoSuchDate { written }),
        Some(date) if date < today => Err(InputError::YearNeeded { written }),
        Some(date) => Ok(Due::Day(date)),
    }
}
