//! What each action changes in the task and what its log says.

use fastnotes_core::syntax::{Due, Fields, LogKind, LogText, State, Value};

use super::locate::{author, standing, Found};
use super::{Action, ActionError, Request, Space};
use crate::permit::Standing;

/// The change meant.
pub(super) struct Change {
    pub state: State,
    /// The fields of the task line afterwards.
    pub fields: Fields,
    /// The fields of the new log.
    pub log: Fields,
    /// Its text, on one line.
    pub text: String,
}

/// Whether a reader would see nothing here.
fn unseen(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
            | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// Line breaks become blanks, so that a log stays one line. Words that nobody
/// can see are no words, or they would pass for a reason.
fn flat(text: &str) -> String {
    let text = text.replace("\r\n", " ").replace(['\n', '\r'], " ");
    match text.chars().all(unseen) {
        true => String::new(),
        false => text.trim().to_string(),
    }
}

pub(super) fn plan(
    request: &Request,
    found: &Found,
    action: &Action,
) -> Result<Change, ActionError> {
    let task = &found.task;
    let line = request.document.lines().get(task.at.line);
    let mut change = Change {
        state: if task.done { State::Done } else { State::Todo },
        fields: line.ok_or(ActionError::NoSuchTask)?.fields().clone(),
        log: Fields {
            on: Some(request.today),
            by: Some(request.person),
            anchor: Some(request.name),
            ..Fields::default()
        },
        text: String::new(),
    };
    let open = || match task.done {
        true => Err(ActionError::AlreadyDone),
        false => Ok(()),
    };
    change.log.kind = Some(match action {
        Action::Finish => {
            open()?;
            change.state = State::Done;
            change.fields.done = Some(request.today);
            LogKind::Done
        }
        Action::Reopen { reason } => reopen(request, found, reason, &mut change)?,
        Action::Assign { to } => {
            let present = matches!(
                standing(request.space, *to),
                Standing::Member | Standing::Manager
            );
            if !present {
                return Err(ActionError::BadAssignee);
            }
            if task.assignee == Some(*to) {
                return Err(ActionError::NoChange);
            }
            change.fields.assignee = Some(*to);
            change.log.from = task.assignee.map(Value::Person);
            change.log.until = Some(Value::Person(*to));
            LogKind::Assign
        }
        Action::Postpone { due, reason } => {
            // A moved task could not take back the next one it brought.
            open()?;
            postpone(request, task.due, *due, reason, &mut change)?
        }
        Action::Wait { to, text } => {
            open()?;
            change.log.to = Some(LogText::new(&flat(to)).ok_or(ActionError::BadTo)?);
            change.text = flat(text);
            LogKind::Wait
        }
        Action::Resume { text } => {
            open()?;
            change.text = flat(text);
            LogKind::Resume
        }
        Action::Help { text } => {
            open()?;
            change.text = flat(text);
            LogKind::Help
        }
        Action::Reply { text } => {
            change.text = flat(text);
            if change.text.is_empty() {
                return Err(ActionError::EmptyText);
            }
            LogKind::Reply
        }
        Action::Note { text, progress } => {
            change.text = flat(text);
            change.log.progress = *progress;
            if change.text.is_empty() && progress.is_none() {
                return Err(ActionError::EmptyText);
            }
            LogKind::Note
        }
    });
    Ok(change)
}

/// Reopening what someone else, or nobody known, finished needs a reason. Only
/// the last finish or reopen counts, and only a finish of the day the task says
/// it was done: an older one says nothing about a box ticked by hand since.
fn reopen(
    request: &Request,
    found: &Found,
    reason: &str,
    change: &mut Change,
) -> Result<LogKind, ActionError> {
    if !found.task.done {
        return Err(ActionError::NotDone);
    }
    change.text = flat(reason);
    let mut logs = found.task.logs.iter().rev();
    let last = logs.find(|log| matches!(log.kind, Some(LogKind::Done | LogKind::Reopen)));
    let finish = last.filter(|log| {
        log.kind == Some(LogKind::Done) && log.on.is_some() && log.on == found.task.done_on
    });
    let finisher = finish.and_then(|log| author(request, log).ok());
    let team = matches!(request.space, Space::Team(_));
    if team && finisher != Some(request.person) && change.text.is_empty() {
        return Err(ActionError::ReasonNeeded);
    }
    change.state = State::Todo;
    change.fields.done = None;
    Ok(LogKind::Reopen)
}

/// Setting a first deadline needs no reason, moving or removing one does.
fn postpone(
    request: &Request,
    old: Option<Due>,
    new: Option<Due>,
    reason: &str,
    change: &mut Change,
) -> Result<LogKind, ActionError> {
    if old == new {
        return Err(ActionError::NoChange);
    }
    change.text = flat(reason);
    let team = matches!(request.space, Space::Team(_));
    if team && old.is_some() && change.text.is_empty() {
        return Err(ActionError::ReasonNeeded);
    }
    change.fields.due = new;
    change.log.from = old.map(Value::Due);
    change.log.until = new.map(Value::Due);
    Ok(LogKind::Due)
}
