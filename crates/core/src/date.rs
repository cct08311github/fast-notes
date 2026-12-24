//! Days and months of the Gregorian calendar, years 1 to 9999.
//!
//! Plain values: nothing here reads a clock, the caller says what day it is.

use std::fmt;

/// Last year that has a four digit written form.
const LAST_YEAR: u16 = 9999;

/// A month of a year.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Month {
    year: u16,
    month: u8,
}

/// A day of a month.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Date {
    year: u16,
    month: u8,
    day: u8,
}

/// Day of the week.
#[allow(missing_docs)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl Month {
    /// A month, if the year and the number are in range.
    pub fn new(year: u16, month: u8) -> Option<Month> {
        let valid = (1..=LAST_YEAR).contains(&year) && (1..=12).contains(&month);
        valid.then_some(Month { year, month })
    }

    /// Reads exactly `YYYY-MM`.
    pub fn parse(text: &str) -> Option<Month> {
        let (year, month) = text.split_once('-')?;
        Month::new(digits(year, 4)?, digits(month, 2)?.try_into().ok()?)
    }

    /// The year, 1 to 9999.
    pub fn year(self) -> u16 {
        self.year
    }

    /// The month of the year, 1 to 12.
    pub fn number(self) -> u8 {
        self.month
    }

    /// The last day of this month.
    pub fn last_day(self) -> Date {
        Date {
            year: self.year,
            month: self.month,
            day: length(self.year, self.month),
        }
    }

    /// The month that many months later, or earlier if negative.
    pub fn add_months(self, months: i32) -> Option<Month> {
        let index = i64::from(self.year - 1) * 12 + i64::from(self.month - 1);
        let index = u32::try_from(index + i64::from(months)).ok()?;
        let year = u16::try_from(index / 12 + 1).ok()?;
        Month::new(year, (index % 12) as u8 + 1)
    }
}

impl Date {
    /// A date, if that day exists.
    pub fn new(year: u16, month: u8, day: u8) -> Option<Date> {
        let last = Month::new(year, month)?.last_day().day;
        (1..=last)
            .contains(&day)
            .then_some(Date { year, month, day })
    }

    /// Reads exactly `YYYY-MM-DD`.
    pub fn parse(text: &str) -> Option<Date> {
        let (month, day) = text.rsplit_once('-')?;
        let month = Month::parse(month)?;
        Date::new(month.year, month.month, digits(day, 2)?.try_into().ok()?)
    }

    /// The year, 1 to 9999.
    pub fn year(self) -> u16 {
        self.year
    }

    /// The month, 1 to 12.
    pub fn month(self) -> u8 {
        self.month
    }

    /// The day of the month, from 1.
    pub fn day(self) -> u8 {
        self.day
    }

    /// The month this day is in.
    pub fn in_month(self) -> Month {
        Month {
            year: self.year,
            month: self.month,
        }
    }

    /// The day that many days later, or earlier if negative.
    pub fn add_days(self, days: i32) -> Option<Date> {
        Date::from_ordinal(self.ordinal().checked_add(days)?)
    }

    /// The day `wanted` of the month that many months later, or the last day of
    /// that month if it is shorter. A repeating task passes the day it was first
    /// due, so that a short month does not move all later ones.
    pub fn add_months(self, months: i32, wanted: u8) -> Option<Date> {
        let month = self.in_month().add_months(months)?;
        Date::new(month.year, month.month, wanted.min(month.last_day().day))
    }

    /// The day of the week.
    pub fn weekday(self) -> Weekday {
        use Weekday::*;
        // 0001-01-01 was a Monday.
        match self.ordinal() % 7 {
            0 => Monday,
            1 => Tuesday,
            2 => Wednesday,
            3 => Thursday,
            4 => Friday,
            5 => Saturday,
            _ => Sunday,
        }
    }

    /// Days from this day to `other`, negative if `other` is earlier.
    pub fn days_until(self, other: Date) -> i32 {
        other.ordinal() - self.ordinal()
    }

    /// Days since 0001-01-01.
    fn ordinal(self) -> i32 {
        let months = (1..self.month).map(|month| i32::from(length(self.year, month)));
        days_before(self.year) + months.sum::<i32>() + i32::from(self.day) - 1
    }

    fn from_ordinal(ordinal: i32) -> Option<Date> {
        if !(0..days_before(LAST_YEAR + 1)).contains(&ordinal) {
            return None;
        }
        // 146097 days make 400 years; the estimate is at most one year off.
        let mut year = (i64::from(ordinal) * 400 / 146_097) as u16 + 1;
        while days_before(year) > ordinal {
            year -= 1;
        }
        while days_before(year + 1) <= ordinal {
            year += 1;
        }
        let mut rest = ordinal - days_before(year);
        let mut month = 1;
        while rest >= i32::from(length(year, month)) {
            rest -= i32::from(length(year, month));
            month += 1;
        }
        Date::new(year, month, rest as u8 + 1)
    }
}

/// Days of all years before `year`.
fn days_before(year: u16) -> i32 {
    let past = i32::from(year) - 1;
    past * 365 + past / 4 - past / 100 + past / 400
}

/// Number of days of a month from 1 to 12.
fn length(year: u16, month: u8) -> u8 {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 31,
    }
}

/// A number written with exactly `width` digits.
fn digits(text: &str, width: usize) -> Option<u16> {
    let exact = text.len() == width && text.bytes().all(|b| b.is_ascii_digit());
    text.parse().ok().filter(|_| exact)
}

impl fmt::Display for Month {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}", self.year, self.month)
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{:02}", self.in_month(), self.day)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::{Date, Month, Weekday};

    fn date(text: &str) -> Date {
        Date::parse(text).unwrap()
    }

    #[test]
    fn dates_and_months_must_exist() {
        for good in ["0001-01-01", "2000-02-29", "2024-02-29", "9999-12-31"] {
            assert_eq!(date(good).to_string(), good);
        }
        for bad in [
            "1900-02-29",
            "2026-04-31",
            "2026-13-01",
            "2026-00-01",
            "2026-01-00",
            "+026-01-01",
            "2026/01/01",
            "2026-01-011",
            "2026-01",
        ] {
            assert_eq!(Date::parse(bad), None, "{bad}");
        }
        assert_eq!(Month::parse("2027-01").unwrap().to_string(), "2027-01");
        for bad in ["2027-13", "2027-00", "0000-01", "2027-1", "2027", "+027-01"] {
            assert_eq!(Month::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn months_are_added_with_clamping() {
        let end = date("2026-01-31");
        assert_eq!(end.add_months(1, 31), Some(date("2026-02-28")));
        assert_eq!(
            date("2026-02-28").add_months(1, 31),
            Some(date("2026-03-31"))
        );
        assert_eq!(end.add_months(-2, 31), Some(date("2025-11-30")));
        assert_eq!(end.add_months(25, 31), Some(date("2028-02-29")));
        assert_eq!(end.add_months(1, 0), None);
        assert_eq!(date("9999-12-01").add_months(1, 1), None);
        assert_eq!(date("0001-01-01").add_months(-1, 1), None);
        assert_eq!(end.add_months(i32::MIN, 1), None);
        let month = Month::parse("2024-02").unwrap();
        assert_eq!(month.last_day(), date("2024-02-29"));
        assert!(month < Month::parse("2024-03").unwrap());
    }

    #[test]
    fn days_are_counted_and_added() {
        assert_eq!(date("2026-12-31").add_days(1), Some(date("2027-01-01")));
        assert_eq!(date("2024-03-01").add_days(-1), Some(date("2024-02-29")));
        assert_eq!(date("9999-12-31").add_days(1), None);
        assert_eq!(date("0001-01-01").add_days(-1), None);
        assert_eq!(date("0001-01-02").add_days(i32::MAX), None);
        assert_eq!(date("2000-01-01").days_until(date("2001-01-01")), 366);
        assert_eq!(date("2001-01-01").days_until(date("2000-01-01")), -366);
        assert_eq!(date("0001-01-01").weekday(), Weekday::Monday);
        assert_eq!(date("2000-01-01").weekday(), Weekday::Saturday);
        assert_eq!(date("2026-12-24").weekday(), Weekday::Thursday);
        // Every day of a few centuries follows the one before it.
        let mut at = date("1896-01-01");
        for _ in 0..200_000 {
            let next = at.add_days(1).unwrap();
            assert!(next > at && at.days_until(next) == 1, "{at}");
            at = next;
        }
    }
}
