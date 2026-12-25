//! Times the queries on a large made-up team. Run in release:
//! `cargo run --release -p fastnotes-work --example query_speed`.

use std::collections::{HashMap, HashSet};
use std::hint::black_box;
use std::time::Instant;

use fastnotes_core::date::{Date, Month};
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Anchor, Document, SyntaxError};
use fastnotes_work::query::{meeting, overview, plan, plan_month, project, today};
use fastnotes_work::report::{weekly, Period};
use fastnotes_work::{Light, NoteKind, NoteWork, PersonalSnapshot, Signed, TeamSnapshot};

const NOTES: u32 = 10_000;
const TASKS_PER_NOTE: u32 = 2;
const PEOPLE: u32 = 30;
const PROJECTS: u32 = 200;
const RUNS: usize = 50;

fn id(n: u32) -> Id {
    let mut bytes = [0; 16];
    for (to, from) in bytes.iter_mut().zip(n.to_be_bytes()) {
        *to = from;
    }
    Id(bytes)
}

fn person(n: u32) -> Id {
    id(n % PEOPLE)
}

fn project_id(n: u32) -> Id {
    id(1000 + n % PROJECTS)
}

/// An ordinary note: two tasks with logs under a project heading.
fn body(n: u32) -> (String, Vec<(String, Id)>) {
    let mut text = format!("# item [[n:{}]]\n", project_id(n));
    let mut signed = Vec::new();
    for t in 0..TASKS_PER_NOTE {
        let number = n * TASKS_PER_NOTE + t;
        let who = person(number);
        let done = if number.is_multiple_of(3) { "x" } else { " " };
        let month = 1 + number % 12;
        let day = 1 + number % 28;
        text += &format!(
            "- [{done}] follow up item {number} with @[n:{}] @[n:{who}] due:2026-{month:02}-{day:02} focus:[n:{}] by:[n:{}] ^t{t}\n",
            person(number + 1),
            id(3000 + number % 24),
            person(0),
        );
        if number.is_multiple_of(4) {
            let kind = [
                "k:help",
                "k:wait to:\"audit\"",
                "k:note pct:40",
                "k:due from:2026-01-01",
            ];
            let kind = kind
                .get(number as usize / 4 % 4)
                .copied()
                .unwrap_or("k:note");
            text += &format!("  - [!log] said something {kind} on:2026-12-22 ^l{t}\n");
            signed.push((format!("l{t}"), who));
        }
    }
    text += "- [!decision] agreed to go on\nplain paragraph of the note\n";
    (text, signed)
}

fn read(n: u32, kind: NoteKind, text: String) -> Result<NoteWork, SyntaxError> {
    let document = Document::parse(text)?;
    Ok(NoteWork::read(id(n), kind, &format!("note {n}"), &document))
}

fn kind_of(n: u32, date: Date, month: Month) -> NoteKind {
    match n {
        0..PEOPLE => NoteKind::Person {
            name: format!("person {n}"),
            left: n % 10 == 9,
        },
        1000..1200 => NoteKind::Project {
            major: n.is_multiple_of(20),
        },
        2000..2010 => NoteKind::Goal {
            from: 2025,
            to: None,
            light: Some(Light::Green),
            reason: String::new(),
            updated: Some(date),
        },
        3000..3024 => NoteKind::Focus {
            from: month,
            to: None,
            goal: Some(id(2000 + n % 10)),
        },
        n if n.is_multiple_of(10) => NoteKind::Meeting {
            date,
            series: Some(format!("s{}", n % 7)),
            time: Some("10:00".to_string()),
        },
        n if n.is_multiple_of(3) => NoteKind::Plain,
        _ => NoteKind::Work,
    }
}

fn time<T>(name: &str, mut run: impl FnMut() -> T) {
    let mut spent: Vec<f64> = (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            black_box(run());
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    spent.sort_by(f64::total_cmp);
    let median = spent.get(RUNS / 2).copied().unwrap_or_default();
    let worst = spent.last().copied().unwrap_or_default();
    println!("{name:<20} median {median:8.3} ms   worst {worst:8.3} ms");
}

fn main() -> Result<(), SyntaxError> {
    let (Some(day), Some(month), Some(from)) = (
        Date::parse("2026-12-24"),
        Month::parse("2026-12"),
        Date::parse("2026-12-21"),
    ) else {
        return Ok(());
    };
    let manager = person(0);
    let mut notes = Vec::new();
    for n in 0..NOTES {
        let kind = kind_of(n, day, month);
        let has_tasks = matches!(
            kind,
            NoteKind::Work | NoteKind::Plain | NoteKind::Meeting { .. }
        );
        let (text, signed) = if has_tasks {
            body(n)
        } else {
            Default::default()
        };
        let signed: HashMap<Anchor, Signed> = signed
            .iter()
            .filter_map(|(name, who)| Some((Anchor::parse(name)?, (*who).into())))
            .collect();
        notes.push((n, kind, text, signed));
    }
    let start = Instant::now();
    let mut team = TeamSnapshot::new(manager);
    for (n, kind, text, signed) in &notes {
        team.replace(read(*n, kind.clone(), text.clone())?, signed.clone());
    }
    let built = start.elapsed().as_secs_f64() * 1000.0;
    let tasks: usize = team.notes().map(|note| note.tasks.len()).sum();
    println!("{NOTES} notes, {tasks} tasks; snapshot built from text in {built:.0} ms");

    let ordinary = body(4001).0;
    time("read one note", || {
        read(4001, NoteKind::Work, ordinary.clone())
    });
    let vault = PersonalSnapshot::new(person(1));
    let seen = HashSet::new();
    time("today", || {
        today(Some(&team), &vault, person(1), day, &seen)
    });
    time("today (manager)", || {
        today(Some(&team), &vault, manager, day, &seen)
    });
    time("overview", || overview(&team, day));
    time("plan year", || plan(&team, 2026, day));
    time("plan month", || plan_month(&team, month, day));
    time("project", || project(&team, project_id(1), day));
    time("meeting", || meeting(&team, id(4000), day));
    let period = Period { from, to: day };
    time("weekly report", || weekly(&team, period, day));
    Ok(())
}
