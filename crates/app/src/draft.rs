//! A draft of a report: an ordinary note of the user's own, written from the tasks of
//! the team and then edited like any other. Changing it changes no task.

use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{escape, Due};
use fastnotes_note::library::SaveError;
use fastnotes_note::{Note, Object};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::report::{weekly, yearly, GoalPart, Item, Period, ReasonKind, Report, Section};
use fastnotes_work::Waiting;

use crate::board::{light, section_name};
use crate::desk::Desk;
use crate::vaults::Home;

/// Which report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Draft {
    /// From Monday to Sunday of the week with this day.
    Week(Date),
    /// A month.
    Month(Month),
    /// A year.
    Year(u16),
}

impl Draft {
    /// The names of what [`Draft::near`] gives, in its order.
    pub const NEAR: [&'static str; 6] = ["本週", "上週", "本月", "上月", "今年", "去年"];

    /// One of those that are asked for most, by its place in [`Draft::NEAR`].
    pub fn near(at: usize, today: Date) -> Option<Draft> {
        match at {
            0 => Some(Draft::Week(today)),
            1 => today.add_days(-7).map(Draft::Week),
            2 => Some(Draft::Month(today.in_month())),
            3 => today.in_month().add_months(-1).map(Draft::Month),
            4 => Some(Draft::Year(today.year())),
            5 => today.year().checked_sub(1).map(Draft::Year),
            _ => None,
        }
    }

    /// Reads a line such as `產生週報 10/5`, `產生月報 2026/10` or `產生年終 2025`. What
    /// names no year is the last one that has begun; nothing at all is the present one.
    /// Any other line is `None`, for it may be a task.
    pub fn parse(line: &str, today: Date) -> Option<Draft> {
        let line = line.trim();
        let mut verbs = ["產生", "产生", "生成"].iter();
        let rest = verbs.find_map(|verb| line.strip_prefix(verb))?.trim_start();
        let after = |words: &[&str]| {
            let rest = words.iter().find_map(|word| rest.strip_prefix(word))?;
            Some(rest.trim())
        };
        if let Some(day) = after(&["週報", "周報", "周报"]) {
            return week(day, today);
        }
        if let Some(month) = after(&["月報", "月报"]) {
            return a_month(month, today).map(Draft::Month);
        }
        let year = after(&["年終報告", "年终报告", "年終", "年终", "年報", "年报"])?;
        if year.is_empty() {
            return Some(Draft::Year(today.year()));
        }
        let year = year.strip_suffix('年').unwrap_or(year);
        number(year, 4).filter(|y| *y >= 1000).map(Draft::Year)
    }

    /// The days it is about.
    pub fn period(self) -> Option<Period> {
        let (from, to) = match self {
            Draft::Week(day) => {
                let from = day.add_days(-(day.weekday() as i32))?;
                (from, from.add_days(6)?)
            }
            Draft::Month(month) => {
                let from = Date::new(month.year(), month.number(), 1)?;
                (from, month.last_day())
            }
            Draft::Year(year) => (Date::new(year, 1, 1)?, Date::new(year, 12, 31)?),
        };
        Some(Period { from, to })
    }

    /// What its note is called.
    pub fn title(self) -> Option<String> {
        let Period { from, to } = self.period()?;
        Some(match self {
            Draft::Week(_) => format!(
                "週報 {}/{}/{}–{}/{}",
                from.year(),
                from.month(),
                from.day(),
                to.month(),
                to.day()
            ),
            Draft::Month(month) => format!("月報 {} 年 {} 月", month.year(), month.number()),
            Draft::Year(year) => format!("年終報告 {year} 年"),
        })
    }
}

/// A number of at most so many digits.
fn number(text: &str, most: usize) -> Option<u16> {
    let digits = (1..=most).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    text.parse().ok().filter(|_| digits)
}

/// `10/5` or `2026/10/5`, and nothing for this week.
fn week(text: &str, today: Date) -> Option<Draft> {
    if text.is_empty() {
        return Some(Draft::Week(today));
    }
    let parts: Vec<&str> = text.split('/').collect();
    let small = |text| u8::try_from(number(text, 2)?).ok();
    let day = match parts.as_slice() {
        [year, month, day] if year.len() == 4 => {
            Date::new(number(year, 4)?, small(month)?, small(day)?)
        }
        [month, day] => {
            let (month, day) = (small(month)?, small(day)?);
            let sunday = today.add_days(6 - today.weekday() as i32)?;
            // The week may end in the next year.
            let this = Date::new(sunday.year(), month, day);
            match this.filter(|this| *this <= sunday) {
                Some(this) => Some(this),
                None => Date::new(sunday.year().checked_sub(1)?, month, day),
            }
        }
        _ => None,
    };
    day.map(Draft::Week)
}

/// `10月`, `2026/10` or `2026年10月`, and nothing for this month.
fn a_month(text: &str, today: Date) -> Option<Month> {
    if text.is_empty() {
        return Some(today.in_month());
    }
    let short = text.strip_suffix('月');
    let year_first = text.split_once('/').or_else(|| short?.split_once('年'));
    let small = |text: &str| u8::try_from(number(text.trim(), 2)?).ok();
    if let Some((year, month)) = year_first {
        let year = number(year.trim(), 4).filter(|year| *year >= 1000)?;
        return Month::new(year, small(month)?);
    }
    let month = small(short?)?;
    let ahead = u16::from(month > today.month());
    Month::new(today.year().checked_sub(ahead)?, month)
}

/// The report as the text of a note: a heading for each section and in it one line
/// `主題：現況` for each subject.
fn sections(report: &Report, mark: &str, done: &str) -> String {
    let mut text = String::new();
    for &section in Section::ALL {
        let entries = report.entries(section);
        if entries.is_empty() {
            continue;
        }
        let name = match section {
            Section::Done => done,
            _ => section_name(section),
        };
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&format!("{mark} {name}\n"));
        for entry in entries {
            let items: Vec<String> = entry.items.iter().map(words).collect();
            let items = items.join("；");
            let line = match &entry.topic {
                Some(topic) => format!("{}：{items}", topic.title),
                None => items,
            };
            text.push_str(&format!("- {}\n", foreign("- ", &line)));
        }
    }
    text
}

/// Titles and texts of others, which here are words of one line and nothing else.
fn foreign(before: &str, words: &str) -> String {
    escape(before, &words.replace(['\r', '\n'], " "))
}

/// The report of a year: a heading for each goal with its light, and the sections below.
fn goals(parts: &[GoalPart]) -> String {
    let parts = parts.iter().map(|part| {
        let title = part.goal.as_ref().map_or("其他工作", |goal| &goal.title);
        let mut text = format!("## {}\n", foreign("## ", title));
        if let Some((goal, state)) = part
            .goal
            .as_ref()
            .and_then(|goal| Some((goal, goal.light?)))
        {
            let words = match goal.reason.trim() {
                "" => light(state).to_string(),
                reason => format!("{}：{reason}", light(state)),
            };
            text.push_str(&format!("{}\n", foreign("", &words)));
        }
        match sections(&part.report, "###", "全年完成") {
            work if work.is_empty() => text.push_str("沒有記錄到工作\n"),
            work => text.push_str(&format!("\n{work}")),
        }
        text
    });
    parts.collect::<Vec<_>>().join("\n")
}

/// What is said about a task.
fn words(item: &Item) -> String {
    let mut parts = vec![item.text.trim().to_string()];
    if let Some(progress) = item.progress.filter(|_| !item.done) {
        let to = progress.to.get();
        parts.push(match progress.from.map(|from| from.get()) {
            Some(from) if from < to => format!("進度由 {from}% 升到 {to}%"),
            Some(from) if from > to => format!("進度由 {from}% 調整為 {to}%"),
            _ => format!("進度 {to}%"),
        });
    }
    if item.done {
        parts.push("已完成".into());
    }
    match &item.waiting {
        Waiting::On { to, .. } => parts.push(format!("等 {to} 回覆")),
        Waiting::Manager { .. } if item.manager_replied => parts.push("主管已回覆".into()),
        Waiting::Manager { .. } => parts.push("需要主管協助".into()),
        Waiting::No => {}
    }
    for reason in &item.reasons {
        let text = reason.text.trim();
        if !text.is_empty() {
            parts.push(match reason.kind {
                ReasonKind::Due => format!("改期原因：{text}"),
                ReasonKind::Wait | ReasonKind::Help => text.into(),
            });
        }
    }
    if !item.done {
        let due = item.due.map(|due| match due {
            Due::Undecided => "日期待定".to_string(),
            Due::Day(day) => format!("{}/{}", day.month(), day.day()),
            Due::Month(month) => format!("{} 月底", month.number()),
        });
        match (due, item.overdue) {
            (Some(day), true) => parts.push(format!("原訂 {day}，已逾期")),
            (Some(day), false) if day.starts_with(|c: char| c.is_ascii_digit()) => {
                parts.push(format!("預計 {day} 完成"));
            }
            (Some(words), false) => parts.push(words),
            (None, _) => {}
        }
    }
    parts.join("，")
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// Writes a draft from the team space and tells its note. A draft of the same days
    /// that is there already is told instead, so that no edits are lost. Save the open
    /// note first.
    pub fn draft(&mut self, draft: Draft) -> Result<(Id, bool), SaveError> {
        let known = self.today().zip(draft.period()).zip(draft.title());
        let ((today, period), title) = known.ok_or(Error::new(ErrorKind::Overflow))?;
        let there = self
            .vaults()
            .mine
            .objects()
            .find(|(_, object, _)| match object {
                Object::Note(note) => note.title.trim() == title,
                _ => false,
            });
        if let Some((id, ..)) = there {
            return Ok((id, false));
        }
        let team = self.vaults().team.as_ref();
        let team = team.ok_or(Error::new(ErrorKind::ReadOnly))?;
        let mut note = Note::new(self.now_ms());
        let team = team.work();
        note.text = match draft {
            Draft::Week(_) => sections(&weekly(team, period, today), "##", "本週完成"),
            Draft::Month(_) => sections(&weekly(team, period, today), "##", "本月完成"),
            Draft::Year(year) => goals(&yearly(team, year, today)),
        };
        note.title = title;
        let id = self.note_id()?;
        self.step(Home::Mine, id, Object::Note(Box::new(note)))?;
        Ok((id, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastnotes_work::report::Written;
    use fastnotes_work::Source;

    #[test]
    fn a_week_that_ends_in_the_next_year_has_its_days_there() {
        let day = |y, m, d| Date::new(y, m, d);
        let week = |line, today| match Draft::parse(line, today) {
            Some(Draft::Week(day)) => Some(day),
            _ => None,
        };
        let Some(today) = day(2026, 12, 29) else {
            unreachable!()
        };
        assert_eq!(week("產生週報 1/2", today), day(2027, 1, 2));
        assert_eq!(week("產生週報 12/28", today), day(2026, 12, 28));
    }

    #[test]
    fn an_answered_call_for_help_is_told_as_answered() {
        let mut item = Item {
            source: Source {
                note: Id([1; 16]),
                line: 0,
                anchor: None,
            },
            text: "工作".into(),
            written: Written {
                words: "工作".into(),
                links: Vec::new(),
            },
            done: false,
            due: None,
            waiting: Waiting::Manager { since: None },
            manager_replied: false,
            overdue: false,
            progress: None,
            reasons: Vec::new(),
        };
        assert_eq!(words(&item), "工作，需要主管協助");
        item.manager_replied = true;
        assert_eq!(words(&item), "工作，主管已回覆");
    }
}
