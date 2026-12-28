//! 專案 and 會議.

use fastnotes_core::date::Date;
use fastnotes_core::id::Id;

use super::{all_tasks, TaskView, Tasks};
use crate::note::{Block, NoteKind, NoteWork, Source};
use crate::snapshot::TeamSnapshot;

/// What a point of a timeline is.
#[allow(missing_docs)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Decision,
    Risk,
    Milestone,
}

/// A point of the timeline of a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// The day of the meeting or of the milestone, if there is one.
    pub date: Option<Date>,
    /// What it is.
    pub kind: EventKind,
    /// Where it is written.
    pub source: Source,
    /// Its text.
    pub text: String,
}

/// A note named in a list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteRef {
    /// Its id.
    pub id: Id,
    /// Its title.
    pub title: String,
}

/// The page of a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectView {
    /// Its note.
    pub id: Id,
    /// Its title.
    pub title: String,
    /// 重大項目.
    pub major: bool,
    /// Its tasks.
    pub tasks: Tasks,
    /// By date, those without one last.
    pub timeline: Vec<Event>,
    /// Ordinary notes that link to it, by id.
    pub documents: Vec<NoteRef>,
}

/// A line of a meeting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// Where it is written.
    pub source: Source,
    /// Its text.
    pub text: String,
}

/// An agenda item with what is under it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Agenda {
    /// The heading; none for what comes before the first one.
    pub heading: Option<Line>,
    /// 1 to 6, or 0 without a heading.
    pub level: u8,
    /// The first note the heading links to.
    pub link: Option<Id>,
    /// In line order.
    pub tasks: Vec<TaskView>,
    /// In line order.
    pub decisions: Vec<Line>,
    /// In line order.
    pub risks: Vec<Line>,
}

/// The page of a meeting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeetingView {
    /// Its note.
    pub id: Id,
    /// Its title.
    pub title: String,
    /// Its day.
    pub date: Date,
    /// As written.
    pub time: Option<String>,
    /// The series it belongs to.
    pub series: Option<String>,
    /// In line order.
    pub agenda: Vec<Agenda>,
    /// Still open from the meeting of the series before this one.
    pub carried: Vec<TaskView>,
}

fn line(team: &TeamSnapshot, note: Id, at: &Block) -> Line {
    Line {
        source: at.source(note),
        text: team.named(at),
    }
}

/// The page of a project, or `None` if the id is not one.
pub fn project(team: &TeamSnapshot, id: Id, today: Date) -> Option<ProjectView> {
    let found = team.note(id)?;
    let NoteKind::Project { major } = found.kind else {
        return None;
    };
    let mut tasks = Tasks::default();
    for (note, task) in all_tasks(team) {
        if team
            .topic_of(note, task)
            .is_some_and(|topic| topic.id == id)
        {
            tasks.push(team, note, task, today);
        }
    }
    let mut timeline = Vec::new();
    let mut documents = Vec::new();
    for note in team.notes() {
        events(team, note, id, &mut timeline);
        if note.kind == NoteKind::Plain && note.links.binary_search(&id).is_ok() {
            documents.push(NoteRef {
                id: note.id,
                title: note.title.clone(),
            });
        }
    }
    timeline.sort_by_key(|e| (e.date.is_none(), e.date, e.source.note, e.source.line));
    Some(ProjectView {
        id,
        title: found.title.clone(),
        major,
        tasks,
        timeline,
        documents,
    })
}

/// What `note` adds to the timeline of the project `id`: everything if it is
/// that project, and otherwise what the headings put under it.
fn events(team: &TeamSnapshot, note: &NoteWork, id: Id, found: &mut Vec<Event>) {
    // What is written in another project belongs to that one.
    if note.id != id && matches!(note.kind, NoteKind::Project { .. }) {
        return;
    }
    let here = |heading: Option<usize>| {
        let under = || team.heading_project(note, heading);
        note.id == id || under().is_some_and(|project| project.id == id)
    };
    let held = match note.kind {
        NoteKind::Meeting { date, .. } => Some(date),
        _ => None,
    };
    let mut add = |date, kind, at: &Block| {
        let Line { source, text } = line(team, note.id, at);
        found.push(Event {
            date,
            kind,
            source,
            text,
        });
    };
    for entry in note.decisions.iter().filter(|e| here(e.heading)) {
        add(held, EventKind::Decision, &entry.at);
    }
    for entry in note.risks.iter().filter(|e| here(e.heading)) {
        add(held, EventKind::Risk, &entry.at);
    }
    for milestone in note.milestones.iter().filter(|m| here(m.heading)) {
        add(milestone.on, EventKind::Milestone, &milestone.at);
    }
}

/// The open tasks of the latest meeting of `series` that came before `now`.
fn carried(
    team: &TeamSnapshot,
    series: &str,
    now: (Date, Option<&str>, Id),
    today: Date,
) -> Vec<TaskView> {
    // Within a day those without a time come last, as on the page of the day.
    let order = |date: Date, time: Option<&'_ str>, id: Id| {
        (date, time.is_none(), time.map(str::to_string), id)
    };
    let now = order(now.0, now.1, now.2);
    let earlier = team.notes().filter_map(|note| match &note.kind {
        NoteKind::Meeting {
            date,
            series: Some(found),
            time,
        } if found == series => Some((order(*date, time.as_deref(), note.id), note)),
        _ => None,
    });
    let previous = earlier
        .filter(|(at, _)| *at < now)
        .max_by(|(a, _), (b, _)| a.cmp(b));
    let Some((_, note)) = previous else {
        return Vec::new();
    };
    let open = note.tasks.iter().filter(|task| !task.done);
    open.map(|task| team.view(note, task, today)).collect()
}

/// The page of a meeting, or `None` if the id is not one.
pub fn meeting(team: &TeamSnapshot, id: Id, today: Date) -> Option<MeetingView> {
    let note = team.note(id)?;
    let NoteKind::Meeting { date, series, time } = &note.kind else {
        return None;
    };
    // The first place is for what stands above every heading.
    let mut agenda = vec![Agenda::default()];
    agenda.extend(note.headings.iter().map(|h| Agenda {
        heading: Some(line(team, id, &h.at)),
        level: h.level,
        link: h.links.first().copied(),
        ..Agenda::default()
    }));
    let place = |heading: Option<usize>| heading.map_or(0, |h| h + 1);
    for task in &note.tasks {
        if let Some(item) = agenda.get_mut(place(task.heading)) {
            item.tasks.push(team.view(note, task, today));
        }
    }
    for entry in &note.decisions {
        if let Some(item) = agenda.get_mut(place(entry.heading)) {
            item.decisions.push(line(team, id, &entry.at));
        }
    }
    for entry in &note.risks {
        if let Some(item) = agenda.get_mut(place(entry.heading)) {
            item.risks.push(line(team, id, &entry.at));
        }
    }
    agenda.retain(|item| {
        item.heading.is_some()
            || !(item.tasks.is_empty() && item.decisions.is_empty() && item.risks.is_empty())
    });
    let now = (*date, time.as_deref(), id);
    Some(MeetingView {
        id,
        title: note.title.clone(),
        date: *date,
        time: time.clone(),
        series: series.clone(),
        agenda,
        carried: series
            .as_deref()
            .map_or_else(Vec::new, |s| carried(team, s, now, today)),
    })
}
