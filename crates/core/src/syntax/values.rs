//! The values that trailing fields hold. Each has exactly one written form.

use std::fmt::{self, Write};

use crate::date::{Date, Month};
use crate::id::Id;

/// Longest quoted text of a log, counted in characters.
const MAX_LOG_TEXT: usize = 64;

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

/// When something is due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    /// On a day.
    Day(Date),
    /// Some time in a month.
    Month(Month),
    /// Not decided yet, written `tbd`.
    Undecided,
}

impl Due {
    /// Reads a date, a month or `tbd`.
    pub fn parse(text: &str) -> Option<Due> {
        match text {
            "tbd" => Some(Due::Undecided),
            _ => Date::parse(text)
                .map(Due::Day)
                .or_else(|| Month::parse(text).map(Due::Month)),
        }
    }
}

impl fmt::Display for Due {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Due::Day(day) => day.fmt(f),
            Due::Month(month) => month.fmt(f),
            Due::Undecided => f.write_str("tbd"),
        }
    }
}

/// The latest time allowed, which cannot be left undecided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    /// On a day.
    Day(Date),
    /// Some time in a month.
    Month(Month),
}

impl Limit {
    /// Reads a date or a month.
    pub fn parse(text: &str) -> Option<Limit> {
        Date::parse(text)
            .map(Limit::Day)
            .or_else(|| Month::parse(text).map(Limit::Month))
    }
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Limit::Day(day) => day.fmt(f),
            Limit::Month(month) => month.fmt(f),
        }
    }
}

/// A closed set of words, each the written form of one value.
macro_rules! words {
    ($(#[$doc:meta])* $name:ident { $($value:ident = $word:literal),+ }) => {
        $(#[$doc])*
        #[allow(missing_docs)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name {
            $($value),+
        }

        impl $name {
            /// Every value.
            pub const ALL: &'static [$name] = &[$($name::$value),+];

            /// The written form.
            pub fn as_str(self) -> &'static str {
                match self {
                    $($name::$value => $word),+
                }
            }

            /// Reads the written form.
            pub fn parse(text: &str) -> Option<$name> {
                Self::ALL.iter().copied().find(|value| value.as_str() == text)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

words!(
    /// How often a task comes back, after `rep:`.
    Repeat {
        Weekly = "weekly",
        Monthly = "monthly",
        Quarterly = "quarterly",
        Halfyearly = "halfyearly",
        Yearly = "yearly"
    }
);

words!(
    /// What a log records, after `k:`.
    LogKind {
        Note = "note",
        Reply = "reply",
        Wait = "wait",
        Help = "help",
        Resume = "resume",
        Due = "due",
        Assign = "assign",
        Done = "done",
        Reopen = "reopen"
    }
);

/// The value of `from:` or `until:`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value {
    /// A due time.
    Due(Due),
    /// A person.
    Person(Id),
}

impl Value {
    /// Reads a due time or `[n:person]`.
    pub fn parse(text: &str) -> Option<Value> {
        match person(text) {
            Some(id) => Some(Value::Person(id)),
            None => Due::parse(text).map(Value::Due),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Due(due) => due.fmt(f),
            Value::Person(id) => write!(f, "[n:{id}]"),
        }
    }
}

/// Reads `[n:id]`.
pub(super) fn person(text: &str) -> Option<Id> {
    Id::parse(text.strip_prefix("[n:")?.strip_suffix(']')?)
}

/// Progress from 0 to 100, after `pct:`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Percent(u8);

impl Percent {
    /// A percentage, if it is at most 100.
    pub fn new(value: u8) -> Option<Percent> {
        (value <= 100).then_some(Percent(value))
    }

    /// The number.
    pub fn get(self) -> u8 {
        self.0
    }

    /// Reads the number without sign or extra zeros.
    pub fn parse(text: &str) -> Option<Percent> {
        let value: u8 = text.parse().ok()?;
        Percent::new(value).filter(|_| value.to_string() == text)
    }
}

impl fmt::Display for Percent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The text after `to:`, 1 to 64 characters without a line break. Displayed,
/// it is the quoted form with `"` and `\` escaped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogText(Box<str>);

impl LogText {
    /// Takes plain text, if it fits.
    pub fn new(text: &str) -> Option<LogText> {
        let length = text.chars().take(MAX_LOG_TEXT + 1).count();
        let fits = (1..=MAX_LOG_TEXT).contains(&length) && !text.contains(['\n', '\r']);
        fits.then(|| LogText(text.into()))
    }

    /// The plain text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for LogText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_char('"')?;
        for c in self.0.chars() {
            if matches!(c, '"' | '\\') {
                f.write_char('\\')?;
            }
            f.write_char(c)?;
        }
        f.write_char('"')
    }
}
