//! The pages of the team as rows under headings: what needs the manager and what each
//! person has, the plan, a project, and the report of a week. All of them are read from
//! the same tasks, which stay lines of their notes.

use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;
use fastnotes_work::query::{overview, plan, plan_month, project, EventKind, TaskView, Tasks};
use fastnotes_work::report::{Report, Section};
use fastnotes_work::{Light, NoteKind, Source, TeamSnapshot, Waiting};

use crate::day::{day_words, name_items, task_item, Item};

/// Rows under a heading.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Part {
    /// The heading.
    pub title: String,
    /// What it says in short, such as numbers.
    pub note: String,
    /// The rows.
    pub items: Vec<Item>,
}

impl Part {
    pub(crate) fn new(title: impl Into<String>, items: Vec<Item>) -> Part {
        let note = match items.len() {
            0 => String::new(),
            n => format!("{n} 件"),
        };
        Part {
            title: title.into(),
            note,
            items,
        }
    }
}

/// Leaves out what is empty, unless it says something, and names the rows.
fn page(parts: Vec<Part>) -> Vec<Part> {
    let mut parts = parts;
    parts.retain(|part| !part.items.is_empty() || !part.note.is_empty());
    name_parts(&mut parts);
    parts
}

/// Gives every row of a page a name of its own.
pub(crate) fn name_parts(parts: &mut [Part]) {
    let items = parts.iter_mut().enumerate();
    name_items(items.flat_map(|(at, part)| part.items.iter_mut().map(move |item| (at, item))));
}

fn name(team: &TeamSnapshot, person: Option<Id>) -> Option<String> {
    match &team.note(person?)?.kind {
        NoteKind::Person { name, .. } => Some(name.clone()),
        _ => None,
    }
}

/// Tasks with who does them, those past their day first.
fn rows(team: &TeamSnapshot, tasks: Vec<TaskView>, today: Date) -> Vec<Item> {
    let row = |task: TaskView| {
        let who = name(team, task.assignee);
        task_item(task, who, today)
    };
    by_day(tasks).into_iter().map(row).collect()
}

/// Tasks under the name of who does them.
fn unnamed(tasks: Vec<TaskView>, today: Date) -> Vec<Item> {
    let tasks = by_day(tasks).into_iter();
    tasks.map(|task| task_item(task, None, today)).collect()
}

fn by_day(mut tasks: Vec<TaskView>) -> Vec<TaskView> {
    tasks.sort_by_key(|task| {
        let day = task.due.and_then(fastnotes_work::last_day);
        (day.is_none(), day, task.source.note, task.source.line)
    });
    tasks
}

/// A row that is no task.
fn row(at: Source, title: &str, detail: String, when: String) -> Item {
    Item {
        key: 0,
        at,
        task: false,
        title: title.into(),
        detail,
        when,
        late: false,
        waiting: false,
    }
}

/// A note of which someone has to choose a version.
pub(crate) fn pick_row(note: Id, title: &str) -> Item {
    let detail = "兩人同時改到同一處".into();
    row(top(note), title, detail, String::new())
}

fn top(note: Id) -> Source {
    Source {
        note,
        line: 0,
        anchor: None,
    }
}

/// The overview, which only the manager gets to see: first what is stuck or late, then
/// what everybody has.
pub fn overview_page(team: &TeamSnapshot, today: Date) -> Vec<Part> {
    let found = overview(team, today);
    let theirs = found.people.iter().flat_map(|person| &person.tasks);
    let nobody = found.unassigned.iter().chain(&found.reassign);
    let open: Vec<&TaskView> = theirs.chain(nobody).collect();
    let pick = |test: &dyn Fn(&TaskView) -> bool| {
        let picked = open.iter().filter(|task| test(task));
        rows(team, picked.map(|&task| task.clone()).collect(), today)
    };
    let asks =
        |task: &TaskView| matches!(task.waiting, Waiting::Manager { .. }) && !task.manager_replied;
    let mut parts = vec![
        Part::new("需要您處理", pick(&asks)),
        Part::new("逾期", pick(&|task| task.overdue)),
    ];
    for group in found.waiting {
        // Those that have waited longest come first already.
        let tasks = group.tasks.into_iter();
        let row = |task: TaskView| {
            let who = name(team, task.assignee);
            task_item(task, who, today)
        };
        let items = tasks.map(|waited| row(waited.task)).collect();
        parts.push(Part::new(format!("等 {} 回覆", group.to), items));
    }
    parts.push(Part::new("日期待定", rows(team, found.undecided, today)));
    parts.push(Part::new("沒有負責人", rows(team, found.unassigned, today)));
    parts.push(Part::new("待改派", rows(team, found.reassign, today)));
    // Ids are random, so their order says nothing.
    let mut people = found.people;
    people.sort_by(|a, b| a.name.cmp(&b.name));
    for person in people {
        let counts = [
            ("未結", person.tasks.len()),
            ("逾期", person.overdue()),
            ("等回覆", person.waiting()),
            ("需要主管", person.needs_manager()),
        ];
        let counts = counts.iter().filter(|(what, n)| *n > 0 || *what == "未結");
        let words: Vec<String> = counts.map(|(what, n)| format!("{what} {n}")).collect();
        parts.push(Part {
            title: person.name.clone(),
            note: words.join("・"),
            items: unnamed(person.tasks, today),
        });
    }
    page(parts)
}

/// The name of a light.
pub fn light(light: Light) -> &'static str {
    match light {
        Light::Green => "綠燈",
        Light::Yellow => "黃燈",
        Light::Red => "紅燈",
    }
}

/// The goals of the year of `today` with what belongs to them, then what counts this
/// month.
pub fn plan_page(team: &TeamSnapshot, today: Date) -> Vec<Part> {
    let mut parts = Vec::new();
    for goal in plan(team, today.year(), today).goals {
        let mut words = vec![format!("完成 {}/{}", goal.done, goal.done + goal.open)];
        if let Some(year) = goal.since {
            words.push(format!("延續自 {year}"));
        }
        if let Some(shown) = goal.light {
            words.insert(0, light(shown).into());
            if goal.stale {
                words.push("燈號超過 30 天，請確認".into());
            }
        }
        let mut items = vec![row(top(goal.id), &goal.title, goal.reason, String::new())];
        items.extend(rows(team, goal.tasks.open, today));
        parts.push(Part {
            title: format!("{} 目標", today.year()),
            note: words.join("・"),
            items,
        });
    }
    let month = plan_month(team, today.in_month(), today);
    for focus in month.focuses {
        let goal = focus.goal.and_then(|id| team.note(id));
        let detail = goal.map_or_else(String::new, |goal| format!("目標：{}", goal.title));
        let Tasks { open, done } = focus.tasks;
        let since = |from: Month| format!("・延續自 {}/{}", from.year(), from.number());
        let since = focus.since.map(since).unwrap_or_default();
        let mut items = vec![row(top(focus.id), &focus.title, detail, String::new())];
        let note = format!("完成 {}/{}{since}", done.len(), done.len() + open.len());
        items.extend(rows(team, open, today));
        parts.push(Part {
            title: format!("{} 月重點", today.month()),
            note,
            items,
        });
    }
    page(parts)
}

/// Every project, the major ones first.
pub fn projects_page(team: &TeamSnapshot, today: Date) -> Vec<Part> {
    let mut parts = [Part::default(), Part::default()];
    for note in team.notes() {
        let Some(view) = project(team, note.id, today) else {
            continue;
        };
        let late = view.tasks.open.iter().filter(|task| task.overdue).count();
        let mut detail = format!(
            "未結 {}・完成 {}",
            view.tasks.open.len(),
            view.tasks.done.len()
        );
        if late > 0 {
            detail = format!("逾期 {late}・{detail}");
        }
        let next = view.timeline.iter().find(|event| {
            event.kind == EventKind::Milestone && event.date.is_some_and(|day| day >= today)
        });
        let when = next.and_then(|event| event.date);
        let when = when.map_or_else(String::new, |day| short(day, today));
        let mut item = row(top(view.id), &view.title, detail, when);
        item.late = late > 0;
        parts[usize::from(!view.major)].items.push(item);
    }
    let [major, other] = parts;
    page(vec![
        Part::new("重大專案", major.items),
        Part::new("專案與日常主題", other.items),
    ])
}

fn short(day: Date, today: Date) -> String {
    day_words(fastnotes_core::syntax::Due::Day(day), today)
}

/// One project: its open tasks, its timeline, its documents and what is finished.
pub fn project_page(team: &TeamSnapshot, id: Id, today: Date) -> Option<Vec<Part>> {
    let view = project(team, id, today)?;
    let events = view.timeline.iter().map(|event| {
        let kind = match event.kind {
            EventKind::Decision => "決議",
            EventKind::Risk => "風險",
            EventKind::Milestone => "里程碑",
        };
        let when = event.date.map_or_else(String::new, |day| short(day, today));
        row(event.source, &event.text, kind.into(), when)
    });
    let events = events.collect();
    let documents = view.documents.iter();
    let documents =
        documents.map(|note| row(top(note.id), &note.title, String::new(), String::new()));
    let documents = documents.collect();
    Some(page(vec![
        Part::new("未結工作", rows(team, view.tasks.open, today)),
        Part::new("時間軸", events),
        Part::new("相關文件", documents),
        Part::new("已完成", rows(team, view.tasks.done, today)),
    ]))
}

/// A report before it is written: one row for each subject in its section.
pub fn report_page(report: &Report, today: Date) -> Vec<Part> {
    let sections = Section::ALL.iter().map(|&section| {
        let entries = report.entries(section).iter();
        let items = entries.filter_map(|entry| {
            let first = entry.items.first()?;
            let title = entry
                .topic
                .as_ref()
                .map_or(&first.text, |topic| &topic.title);
            let texts: Vec<&str> = entry.items.iter().map(|item| &*item.text).collect();
            let due = entry.items.iter().filter(|item| !item.done);
            let due = due.filter_map(|item| item.due).next();
            let when = due.map_or_else(String::new, |due| day_words(due, today));
            let mut words = texts.join("；");
            if words == *title {
                words.clear();
            }
            let mut item = row(first.source, title, words, when);
            item.late = entry.items.iter().any(|item| item.overdue);
            Some(item)
        });
        Part::new(section_name(section), items.collect())
    });
    page(sections.collect())
}

/// The heading of a section.
pub fn section_name(section: Section) -> &'static str {
    match section {
        Section::Attention => "需關注事項",
        Section::Done => "本期完成",
        Section::Progress => "其他推進",
        Section::Major => "重大項目進度",
    }
}
