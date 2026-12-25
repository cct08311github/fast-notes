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
    /// From Monday to Sunday of this week.
    ThisWeek,
    /// The week before.
    LastWeek,
    /// This month.
    ThisMonth,
    /// The month before.
    LastMonth,
    /// This year.
    ThisYear,
    /// The year before.
    LastYear,
}

impl Draft {
    /// All of them with their names, in the order they are shown.
    pub const ALL: [(Draft, &'static str); 6] = [
        (Draft::ThisWeek, "本週"),
        (Draft::LastWeek, "上週"),
        (Draft::ThisMonth, "本月"),
        (Draft::LastMonth, "上月"),
        (Draft::ThisYear, "今年"),
        (Draft::LastYear, "去年"),
    ];

    /// The days it is about.
    pub fn period(self, today: Date) -> Option<Period> {
        let week = |back: i32| {
            let from = today.add_days(-(today.weekday() as i32) - back)?;
            let to = from.add_days(6)?;
            Some(Period { from, to })
        };
        let month = |month: Month| {
            let from = Date::new(month.year(), month.number(), 1)?;
            let to = month.last_day();
            Some(Period { from, to })
        };
        let year = |year: u16| {
            let from = Date::new(year, 1, 1)?;
            let to = Date::new(year, 12, 31)?;
            Some(Period { from, to })
        };
        match self {
            Draft::ThisYear => year(today.year()),
            Draft::LastYear => year(today.year().checked_sub(1)?),
            Draft::ThisWeek => week(0),
            Draft::LastWeek => week(7),
            Draft::ThisMonth => month(today.in_month()),
            Draft::LastMonth => {
                let first = Date::new(today.year(), today.month(), 1)?;
                month(first.add_days(-1)?.in_month())
            }
        }
    }

    fn title(self, period: Period) -> String {
        let Period { from, to } = period;
        match self {
            Draft::ThisWeek | Draft::LastWeek => format!(
                "週報 {}/{}/{}–{}/{}",
                from.year(),
                from.month(),
                from.day(),
                to.month(),
                to.day()
            ),
            Draft::ThisMonth | Draft::LastMonth => {
                format!("月報 {} 年 {} 月", from.year(), from.month())
            }
            Draft::ThisYear | Draft::LastYear => format!("年終報告 {} 年", from.year()),
        }
    }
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
        let days = self.today().and_then(|day| Some((day, draft.period(day)?)));
        let (today, period) = days.ok_or(Error::new(ErrorKind::Overflow))?;
        let title = draft.title(period);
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
            Draft::ThisWeek | Draft::LastWeek => {
                sections(&weekly(team, period, today), "##", "本週完成")
            }
            Draft::ThisMonth | Draft::LastMonth => {
                sections(&weekly(team, period, today), "##", "本月完成")
            }
            Draft::ThisYear | Draft::LastYear => goals(&yearly(team, period.from.year(), today)),
        };
        note.title = title;
        let id = self.note_id()?;
        self.step(Home::Mine, id, Object::Note(Box::new(note)))?;
        Ok((id, true))
    }
}
