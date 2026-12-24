//! The values written at the end of a line: due date, replaced block and anchor.

use std::fmt;

/// Every field name of the syntax, and the two that are parsed next. Text from
/// elsewhere gets the colon behind any of them escaped.
pub(super) const NAMES: [&str; 14] = [
    "due", "limit", "proj", "focus", "rep", "done", "by", "on", "k", "to", "pct", "from", "until",
    "replaces",
];

/// Name of a block, written `^name`: 1 to 16 of `a-z0-9`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Anchor {
    // Kept inline so that a mark holding one needs no allocation.
    bytes: [u8; 16],
    length: u8,
}

impl Anchor {
    /// Reads a name without the `^`.
    pub fn parse(name: &str) -> Option<Anchor> {
        let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
        if name.is_empty() || !name.bytes().all(allowed) {
            return None;
        }
        let mut bytes = [0; 16];
        bytes
            .get_mut(..name.len())?
            .copy_from_slice(name.as_bytes());
        Some(Anchor {
            bytes,
            length: name.len() as u8,
        })
    }

    /// The name without the `^`.
    pub fn as_str(&self) -> &str {
        let name = self.bytes.get(..usize::from(self.length));
        name.and_then(|name| std::str::from_utf8(name).ok())
            .unwrap_or_default()
    }
}

impl fmt::Display for Anchor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A day of the Gregorian calendar in the years 1 to 9999.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Date {
    year: u16,
    month: u8,
    day: u8,
}

impl Date {
    /// A date, if that day exists.
    pub fn new(year: u16, month: u8, day: u8) -> Option<Date> {
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let days = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => return None,
        };
        let exists = (1..=9999).contains(&year) && (1..=days).contains(&day);
        exists.then_some(Date { year, month, day })
    }

    /// Reads exactly `YYYY-MM-DD`.
    pub fn parse(text: &str) -> Option<Date> {
        let shape = |(i, b): (usize, u8)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        };
        if text.len() != 10 || !text.bytes().enumerate().all(shape) {
            return None;
        }
        Date::new(
            text.get(..4)?.parse().ok()?,
            text.get(5..7)?.parse().ok()?,
            text.get(8..)?.parse().ok()?,
        )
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
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// The trailing fields of a line. Displayed, they are the text to put at its end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fields {
    /// `due:`, on tasks only.
    pub due: Option<Date>,
    /// `replaces:`, on decisions only.
    pub replaces: Option<Anchor>,
    /// `^name`, the name of this line.
    pub anchor: Option<Anchor>,
}

impl Fields {
    /// True when the line has no field.
    pub fn is_empty(&self) -> bool {
        *self == Fields::default()
    }

    /// Takes the fields off the end of `text`, reading from right to left.
    /// Returns them with the length of the remaining content and the position
    /// of the first field; a separating space lies between the two, if any.
    pub(super) fn split(text: &str, task: bool, decision: bool) -> (Fields, usize, usize) {
        let mut rest = text;
        let mut start = text.len();
        let mut fields = Fields {
            anchor: take(&mut rest, &mut start, |word| {
                Anchor::parse(word.strip_prefix('^')?)
            }),
            ..Fields::default()
        };
        if decision {
            fields.replaces = take(&mut rest, &mut start, |word| {
                Anchor::parse(word.strip_prefix("replaces:^")?)
            });
        }
        if task {
            fields.due = take(&mut rest, &mut start, |word| {
                Date::parse(word.strip_prefix("due:")?)
            });
        }
        (fields, rest.len(), start)
    }
}

/// Removes the last word of `rest`, with the space before it, if it is a field.
fn take<T>(rest: &mut &str, start: &mut usize, read: impl Fn(&str) -> Option<T>) -> Option<T> {
    let at = rest.rfind(' ').map_or(0, |space| space + 1);
    let value = read(rest.get(at..)?)?;
    *start = at;
    *rest = rest.get(..at.saturating_sub(1))?;
    Some(value)
}

impl fmt::Display for Fields {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut space = "";
        if let Some(due) = self.due {
            write!(f, "due:{due}")?;
            space = " ";
        }
        if let Some(replaces) = self.replaces {
            write!(f, "{space}replaces:^{replaces}")?;
            space = " ";
        }
        if let Some(anchor) = self.anchor {
            write!(f, "{space}^{anchor}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Date;

    #[test]
    fn dates_must_exist() {
        for good in ["0001-01-01", "2000-02-29", "2024-02-29", "9999-12-31"] {
            assert_eq!(
                Date::parse(good).map(|d| d.to_string()).as_deref(),
                Some(good)
            );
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
        ] {
            assert_eq!(Date::parse(bad), None, "{bad}");
        }
    }
}
