//! Turning a change into edits, and reading the result back.

use fastnotes_core::syntax::{escape, Document, Due, Line, LineKind, LogKind, State, Value};

use super::locate::Found;
use super::plan::Change;
use super::{ActionError, Edit, Outcome, Repeated, Request};
use crate::derive::is_valid;
use crate::note::{NoteWork, Task};
use crate::repeat::{next, next_line, with_fields, Next, Rule};

pub(super) fn write(
    request: &Request,
    found: &Found,
    change: Change,
) -> Result<Outcome, ActionError> {
    let document = request.document;
    let text = document.text();
    let lines = document.lines();
    let number = found.task.at.line;
    let line = lines.get(number).ok_or(ActionError::NoSuchTask)?;
    let depth = depth(line).ok_or(ActionError::NoSuchTask)?;
    if document
        .lines()
        .iter()
        .any(|l| l.fields().anchor == Some(request.name))
    {
        return Err(ActionError::NameTaken);
    }

    let prefix = format!("{}- [!log] ", " ".repeat(2 * usize::from(depth)));
    let words = format!("{prefix}{}", escape(&prefix, &change.text));
    let log = with_fields(words, &change.log);
    // After the whole list below the task, and so after its logs.
    let below = lines.iter().skip(number + 1);
    let last = number + below.take_while(|l| self::depth(l) > Some(depth)).count();
    let end = lines.get(last).ok_or(ActionError::NoSuchTask)?.range().end;
    let mut insert = Edit {
        range: end..end,
        text: format!("\n{log}"),
    };

    let mut removed = None;
    let repeated = match change.log.kind {
        Some(LogKind::Done) => add_next(request, found, line, &mut insert)?,
        Some(LogKind::Reopen) => {
            let (repeated, line) = take_next(request, found, line);
            removed = line;
            repeated
        }
        _ => Repeated::No,
    };

    let mut edits = Vec::new();
    edits.extend(task_line(text, line, &change));
    if let Some(gone) = removed.and_then(|n| lines.get(n)).map(Line::range) {
        let range = match gone.start {
            0 => 0..gone.end + 1,
            start => start - 1..gone.end,
        };
        if range.start == end {
            insert.range = range;
        } else {
            edits.push(Edit {
                range,
                text: String::new(),
            });
        }
    }
    edits.push(insert);
    edits.sort_by_key(|edit| edit.range.start);

    let mut after = text.to_string();
    for edit in edits.iter().rev() {
        after.replace_range(edit.range.clone(), &edit.text);
    }
    check(found, &change, &after)?;
    Ok(Outcome {
        edits,
        before: text.to_string(),
        after,
        repeat: repeated,
    })
}

fn depth(line: &Line) -> Option<u8> {
    match line.kind {
        LineKind::ListItem(item) => Some(item.depth),
        _ => None,
    }
}

/// The task line with its new state and fields, if it differs.
fn task_line(text: &str, line: &Line, change: &Change) -> Option<Edit> {
    let source = text.get(line.range()).unwrap_or_default();
    let words = source.get(..line.content.end as usize).unwrap_or_default();
    let mut words = words.to_string();
    let (from, to) = match change.state {
        State::Done => ("[ ]", "[x]"),
        _ => ("[x]", "[ ]"),
    };
    let prefix = words.get(..line.content.start as usize);
    if let Some(at) = prefix.and_then(|prefix| prefix.rfind(from)) {
        words.replace_range(at..at + from.len(), to);
    }
    let written = match change.fields == *line.fields() {
        true => words + source.get(line.content.end as usize..).unwrap_or_default(),
        false => with_fields(words, &change.fields),
    };
    (written != source).then(|| Edit {
        range: line.range(),
        text: written,
    })
}

/// The first dated deadline a task had. Logs of unknown authors count too:
/// machines that hold the same text must make the same next line.
fn rule(task: &Task) -> Option<Rule> {
    let moves = task
        .logs
        .iter()
        .filter(|log| log.kind == Some(LogKind::Due) && is_valid(log));
    let first = moves.filter_map(|log| match log.from {
        Some(Value::Due(due)) if due != Due::Undecided => Some(due),
        _ => None,
    });
    Some(Rule {
        anchor: task.at.anchor?,
        original_due: first.take(1).next().or(task.due),
    })
}

/// What follows the task, if it repeats and says enough.
fn following(found: &Found) -> Option<Next> {
    let task = &found.task;
    task.due.filter(|due| *due != Due::Undecided)?;
    let others = found.note.tasks.iter();
    let others: Vec<Rule> = others.filter_map(rule).collect();
    next(&rule(task)?, task.repeat?, &others)
}

fn add_next(
    request: &Request,
    found: &Found,
    line: &Line,
    insert: &mut Edit,
) -> Result<Repeated, ActionError> {
    if found.task.repeat.is_none() {
        return Ok(Repeated::No);
    }
    let Some(next) = following(found) else {
        return Ok(Repeated::NotMade);
    };
    if next.anchor == request.name {
        return Err(ActionError::NameTaken);
    }
    let lines = request.document.lines();
    if lines.iter().any(|l| l.fields().anchor == Some(next.anchor)) {
        return Ok(Repeated::AlreadyThere);
    }
    insert.text.push('\n');
    insert.text += &next_line(request.document.text(), line, &next);
    Ok(Repeated::Added)
}

/// The number of the next occurrence's line, if nobody has touched it.
fn take_next(request: &Request, found: &Found, line: &Line) -> (Repeated, Option<usize>) {
    let lines = request.document.lines();
    let next = following(found);
    let there = next.and_then(|next| {
        let named = |l: &Line| l.fields().anchor == Some(next.anchor);
        Some((next, lines.iter().position(named)?))
    });
    let Some((next, number)) = there else {
        return (Repeated::No, None);
    };
    let text = request.document.text();
    let untouched = lines.get(number).is_some_and(|there| {
        let below = lines.get(number + 1).and_then(depth);
        text.get(there.range()) == Some(next_line(text, line, &next).as_str())
            && below <= depth(there)
    });
    match untouched {
        true => (Repeated::Removed, Some(number)),
        false => (Repeated::AlreadyThere, None),
    }
}

/// Reads the result and compares it with what was meant.
fn check(found: &Found, change: &Change, after: &str) -> Result<(), ActionError> {
    let document = Document::parse(after.to_string()).map_err(|_| ActionError::TooLarge)?;
    let note = &found.note;
    let read = NoteWork::read(note.id, note.kind.clone(), &note.title, &document);
    let name = change.log.anchor;
    let task = read
        .tasks
        .iter()
        .find(|t| t.logs.iter().any(|l| l.at.anchor == name));
    let task = task.ok_or(ActionError::WouldReread)?;
    let fields = |line: usize| document.lines().get(line).map(Line::fields);
    let log = task.logs.last().ok_or(ActionError::WouldReread)?;
    let same = fields(task.at.line) == Some(&change.fields)
        && fields(log.at.line) == Some(&change.log)
        && log.at.text == change.text
        && log.at.marks.is_empty()
        && task.at.text == found.task.at.text
        && task.done == (change.state == State::Done)
        && task.logs.len() == found.task.logs.len() + 1;
    match same {
        true => Ok(()),
        false => Err(ActionError::WouldReread),
    }
}
