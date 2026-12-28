//! The page of the day: the open tasks that ask for something soon, the one line that
//! adds a task, and what is done to a task. A task stays a line of its note.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use fastnotes_core::date::{Date, Weekday};
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{Anchor, Document, Due, SyntaxError};
use fastnotes_note::library::{Change, SaveError};
use fastnotes_note::{Note, Object};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng};
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::action::{act, Action, ActionError, Request, Space, Target};
use fastnotes_work::input::{self, InputError, NewTask, Parsed, Place, Prefix};
use fastnotes_work::query::{today, Mine, TaskView};
use fastnotes_work::{NoteKind, NoteWork, PersonalSnapshot, Source, Waiting};

use crate::desk::{explain, title_of, Desk};
use crate::vaults::Home;

/// A row of the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Stays the same while the lines around the task change.
    pub key: u64,
    /// Where it is written.
    pub at: Source,
    /// A task, and not a meeting.
    pub task: bool,
    /// Its words.
    pub title: String,
    /// Its note and how far it is.
    pub detail: String,
    /// When it is due, or begins.
    pub when: String,
    /// Past its day.
    pub late: bool,
    /// Waits for someone's answer.
    pub waiting: bool,
}

/// The page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    /// Meetings first, then tasks by their day, those without one last.
    pub items: Vec<Item>,
    /// Tasks past their day.
    pub late: usize,
    /// Open tasks due later than the page shows.
    pub later: usize,
}

/// Why nothing was done. The words say what to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DayError {
    /// What was typed.
    Input(InputError),
    /// The task.
    Action(ActionError),
    /// The store.
    Save(SaveError),
}

impl From<InputError> for DayError {
    fn from(error: InputError) -> Self {
        DayError::Input(error)
    }
}

impl From<ActionError> for DayError {
    fn from(error: ActionError) -> Self {
        DayError::Action(error)
    }
}

impl From<SaveError> for DayError {
    fn from(error: SaveError) -> Self {
        DayError::Save(error)
    }
}

impl From<Error> for DayError {
    fn from(error: Error) -> Self {
        DayError::Save(error.into())
    }
}

impl From<SyntaxError> for DayError {
    fn from(error: SyntaxError) -> Self {
        DayError::Save(SaveError::Syntax(error))
    }
}

/// What is done to a task, with the words typed for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deed<'a> {
    /// It is finished.
    Finish,
    /// How far it is; a percentage in the words counts.
    Report(&'a str),
    /// It waits for someone: the first word, and the rest is what for.
    Wait(&'a str),
    /// It need not wait any longer.
    Resume,
    /// Another day.
    Postpone(&'a str),
}

impl<D: Disk, C: Clock, R: Rng> Desk<D, C, R> {
    /// The local day it is.
    pub fn today(&self) -> Option<Date> {
        self.day_of(self.now_ms())
    }

    /// The page as of now.
    pub fn page(&self) -> Page {
        let Some(day) = self.today() else {
            return Page::default();
        };
        let work = self.library().work();
        let team = self.vaults().team.as_ref().map(|team| team.work());
        let me = self.vaults().me(Home::Team);
        let found = today(team, work, me, day, &HashSet::new());
        let mut page = Page::default();
        for meeting in found.meetings {
            let at = Source {
                note: meeting.id,
                line: 0,
                anchor: None,
            };
            page.items.push(Item {
                key: 0,
                at,
                task: false,
                title: meeting.title,
                detail: "會議".into(),
                when: meeting.time.unwrap_or_default(),
                late: false,
                waiting: false,
            });
        }
        let lists = [found.due, found.next, found.undated];
        for Mine { task, .. } in lists.into_iter().flatten() {
            page.late += usize::from(task.overdue);
            page.items.push(self.item(task, day));
        }
        let tasks = work.notes().flat_map(|note| &note.tasks);
        let own = |who: Option<_>| who.is_none_or(|who| who == work.owner());
        let mine = tasks.filter(|t| !t.done && own(t.assignee));
        let theirs = team.into_iter().flat_map(|team| team.notes());
        let theirs = theirs.flat_map(|note| &note.tasks);
        let theirs = theirs.filter(|t| !t.done && t.assignee == Some(me));
        let open = mine.count() + theirs.count();
        let shown = page.items.iter().filter(|item| item.task).count();
        page.later = open.saturating_sub(shown);
        name_items(page.items.iter_mut().map(|item| (0, item)));
        page
    }

    fn item(&self, task: TaskView, today: Date) -> Item {
        let place = self.vaults().note(task.source.note);
        // A note that only holds tasks says nothing about them.
        let place = place.filter(|note| note.kind != NoteKind::Work);
        task_item(task, place.map(title_of), today)
    }

    /// What a typed line would add to a vault, in words, before it is added.
    pub fn preview(&self, home: Home, line: &str) -> Result<String, DayError> {
        let day = self.today().ok_or(Error::new(ErrorKind::Overflow))?;
        let task = self.read(home, line, day)?;
        let due = match task.due {
            Some(Due::Undecided) => "日期待定".into(),
            Some(due) => format!("期限 {}", day_words(due, day)),
            None => "沒有期限".into(),
        };
        let who = match self.vaults().note(task.assignee) {
            Some(person) if home == Home::Team => format!("負責人 {}，", title_of(person)),
            _ => String::new(),
        };
        Ok(format!("Enter 新增，{who}{due}"))
    }

    fn read(&self, home: Home, line: &str, day: Date) -> Result<NewTask, DayError> {
        let members = match home {
            Home::Mine => Vec::new(),
            Home::Team => self.vaults().members(),
        };
        match input::parse(line, Place::Top, day, self.vaults().me(home), &members)? {
            Parsed::Task(task) => Ok(task),
            // Only a meeting has other lines.
            _ => Err(InputError::EmptyTitle.into()),
        }
    }

    /// Adds a task to the note for the tasks of this month, which is made if there is
    /// none, and tells where it is. Save the open note first.
    ///
    /// Each person has such a note of their own in the team space, so that two who add
    /// something do not change the same one.
    pub fn add_task(&mut self, home: Home, line: &str) -> Result<Source, DayError> {
        self.all_saved()?;
        let ms = self.now_ms();
        let day = self.day_of(ms).ok_or(Error::new(ErrorKind::Overflow))?;
        let task = self.read(home, line, day)?;
        let name = self.line_name()?;
        let me = self.vaults().me(home);
        let (line, title) = match home {
            Home::Mine => (
                input::write_own(&task.title, task.due, name),
                format!("{} 年 {} 月的工作", day.year(), day.month()),
            ),
            Home::Team => {
                let who = self.vaults().note(me).map(title_of).unwrap_or_default();
                let title = format!("{who} {} 年 {} 月新增的工作", day.year(), day.month());
                (input::write(&Parsed::Task(task), name, me), title)
            }
        };
        let month = |note: &Note| {
            let made = self.day_of(note.created_ms).map(Date::in_month);
            // What is added to a sensitive note would not be seen on the page.
            let mine = !note.sensitive && (home == Home::Mine || note.title == title);
            note.kind == NoteKind::Work && made == Some(day.in_month()) && mine
        };
        let mut notes = self.vaults().objects().filter_map(|(id, object)| {
            let Object::Note(note) = object else {
                return None;
            };
            let here = month(note) && self.vaults().home(id) == Some(home);
            here.then(|| (id, note.clone()))
        });
        // The line has to read as a task where it is put; in a note whose end is an open
        // block of code, for one, it would not.
        let found = notes.find_map(|(id, mut note)| {
            let at = put(&mut note, id, &line, name)?;
            Some((at, note))
        });
        drop(notes);
        let (at, note) = match found {
            Some(found) => found,
            None => {
                let mut note = Box::new(Note::new(ms));
                note.kind = NoteKind::Work;
                note.title = title;
                let id = self.note_id()?;
                let at = put(&mut note, id, &line, name).ok_or(ActionError::WouldReread)?;
                (at, note)
            }
        };
        self.step(home, at.note, Object::Note(note))?;
        Ok(at)
    }

    /// A change under what is not saved yet would be lost, or lose it.
    fn all_saved(&self) -> Result<(), Error> {
        match self.unsaved() {
            true => Err(Error::new(ErrorKind::Cancelled)),
            false => Ok(()),
        }
    }

    /// Does something to a task. Save the open note first, and show it again after.
    pub fn act(&mut self, at: Source, deed: Deed) -> Result<(), DayError> {
        self.all_saved()?;
        let day = self.today().ok_or(Error::new(ErrorKind::Overflow))?;
        let action = action(deed, day)?;
        let mut note = self
            .vaults()
            .note(at.note)
            .ok_or(ActionError::NoSuchNote)?
            .clone();
        let anchor = match at.anchor {
            Some(anchor) => anchor,
            // Written by hand. The name goes to the very end of a line.
            None => {
                let name = self.line_name()?;
                let lines = note.text.split_inclusive('\n').take(at.line + 1);
                let end: usize = lines.map(str::len).sum();
                let line = note.text.get(..end).unwrap_or_default();
                let line = line.strip_suffix('\n').unwrap_or(line);
                // Blanks after the name would make it part of the words.
                let blanks = line.trim_end_matches([' ', '\t']).len()..line.len();
                note.text.replace_range(blanks, &format!(" ^{name}"));
                name
            }
        };
        let document = Document::parse(note.text.clone())?;
        let home = self.vaults().home(at.note);
        let home = home.ok_or(ActionError::NoSuchNote)?;
        let me = self.vaults().me(home);
        let read = NoteWork::read(at.note, note.kind.clone(), &note.title, &document);
        let mut mine = PersonalSnapshot::new(me);
        let team = self.vaults().team.as_ref().filter(|_| home == Home::Team);
        let team = team.map(|team| team.work_with(read.clone(), &document));
        mine.replace(read);
        let request = Request {
            space: match &team {
                Some(team) => Space::Team(team),
                None => Space::Personal(&mine),
            },
            note: at.note,
            document: &document,
            target: Target {
                line: at.line,
                anchor: Some(anchor),
            },
            person: me,
            today: day,
            name: self.line_name()?,
        };
        let name = request.name;
        note.text = act(&request, &action)?.after;
        let note = Object::Note(Box::new(note));
        self.steps(home, vec![Change::Say(at.note, note, name)])?;
        Ok(())
    }
}

/// A task as a row, with something said about where it is or whose.
pub(crate) fn task_item(task: TaskView, place: Option<String>, today: Date) -> Item {
    let mut parts: Vec<String> = place.into_iter().collect();
    let since = |day: Option<Date>| match day.map(|day| day.days_until(today)) {
        Some(days) if days > 0 => format!("，{days} 天"),
        _ => String::new(),
    };
    match &task.waiting {
        Waiting::On { to, since: day } => parts.push(format!("等 {to} 回覆{}", since(*day))),
        Waiting::Manager { since: day } if task.manager_replied => {
            parts.push(format!("主管已回覆{}", since(*day)));
        }
        Waiting::Manager { since: day } => parts.push(format!("需要主管{}", since(*day))),
        Waiting::No => {}
    }
    if let Some(progress) = task.progress {
        parts.push(format!("{}%", progress.get()));
    }
    if task.reworded {
        parts.push("工作內容在回報後改過".into());
    }
    if let Some(due) = task.original_due.filter(|due| Some(*due) != task.due) {
        parts.push(format!("原定 {}", day_words(due, today)));
    }
    if parts.is_empty() {
        parts.push("還沒有進度".into());
    }
    Item {
        key: 0,
        at: task.source,
        task: true,
        when: when(&task, today),
        title: task.text,
        detail: parts.join("・"),
        late: task.overdue,
        waiting: matches!(task.waiting, Waiting::On { .. }),
    }
}

/// Gives every row a key of its own that stays when the lines around it change. A line
/// without a name is known by its place and its words: were it the place alone, a line
/// put in above would pass the key to another task. The number tells apart the parts of
/// a page that may show the same task.
pub(crate) fn name_items<'a>(items: impl Iterator<Item = (usize, &'a mut Item)>) {
    let mut keys = HashSet::new();
    for (part, item) in items {
        // Two lines of a note may have the same name, or none.
        let named = item
            .at
            .anchor
            .map(|a| key(&(part, item.at.note, a.as_str())));
        let words = (&item.title, &item.detail, &item.when);
        let line = key(&(part, item.at.note, item.at.line, item.task, words));
        item.key = named.filter(|k| !keys.contains(k)).unwrap_or(line);
        keys.insert(item.key);
    }
}

fn key(of: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    of.hash(&mut hasher);
    hasher.finish()
}

/// Writes a line at the end of a note and finds the task it is there.
fn put(note: &mut Note, id: Id, line: &str, name: Anchor) -> Option<Source> {
    if !note.text.is_empty() && !note.text.ends_with('\n') {
        note.text.push('\n');
    }
    note.text.push_str(line);
    note.text.push('\n');
    let document = Document::parse(note.text.clone()).ok()?;
    let read = NoteWork::read(id, note.kind.clone(), &note.title, &document);
    let task = read.tasks.iter().find(|t| t.at.anchor == Some(name))?;
    Some(Source {
        note: id,
        line: task.at.line,
        anchor: Some(name),
    })
}

fn action(deed: Deed, day: Date) -> Result<Action, DayError> {
    Ok(match deed {
        Deed::Finish => Action::Finish,
        Deed::Report(text) => Action::Note {
            text: text.into(),
            progress: input::progress(text),
        },
        Deed::Wait(text) => {
            let text = text.trim();
            let (to, text) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
            Action::Wait {
                to: to.into(),
                text: text.trim().into(),
            }
        }
        Deed::Resume => Action::Resume {
            text: String::new(),
        },
        Deed::Postpone(text) => Action::Postpone {
            due: Some(input::deadline(text, day)?),
            reason: String::new(),
        },
    })
}

fn week(day: Date) -> &'static str {
    match day.weekday() {
        Weekday::Monday => "週一",
        Weekday::Tuesday => "週二",
        Weekday::Wednesday => "週三",
        Weekday::Thursday => "週四",
        Weekday::Friday => "週五",
        Weekday::Saturday => "週六",
        Weekday::Sunday => "週日",
    }
}

/// A deadline as it is said today.
pub fn day_words(due: Due, today: Date) -> String {
    match due {
        Due::Undecided => "日期待定".into(),
        Due::Month(month) if month.year() == today.year() => format!("{} 月底", month.number()),
        Due::Month(month) => format!("{} 年 {} 月底", month.year(), month.number()),
        Due::Day(day) => {
            let date = match day.year() == today.year() {
                true => format!("{}/{}", day.month(), day.day()),
                false => format!("{}/{}/{}", day.year(), day.month(), day.day()),
            };
            format!("{date} {}", week(day))
        }
    }
}

fn when(task: &TaskView, today: Date) -> String {
    let Some(due) = task.due else {
        return String::new();
    };
    match fastnotes_work::last_day(due).map(|day| today.days_until(day)) {
        Some(days) if days < 0 => format!("逾期 {} 天", -days),
        Some(0) => "今天".into(),
        Some(1) => "明天".into(),
        _ => day_words(due, today),
    }
}

/// What went wrong and what to do, for the user.
pub fn explain_day(error: &DayError) -> String {
    let words = match error {
        DayError::Save(error) => explain(error),
        DayError::Input(error) => match error {
            InputError::Unknown { name, .. } => {
                return format!("沒有「{name}」這位同事；不寫 @ 就是自己的工作")
            }
            InputError::Ambiguous { .. } => "這個名字不只一個人",
            InputError::SeveralPeople => "一次只能寫一個人",
            InputError::NoSuchDate { written } if written.is_empty() => {
                "請寫日期，例如 1/5、週五或待定"
            }
            InputError::NoSuchDate { written } => {
                return format!("看不懂日期「{written}」，請寫成 1/5、週五或待定")
            }
            InputError::DayPassed { .. } => "這一天已經過去",
            InputError::YearNeeded { written } => {
                return format!("{written} 已經過去，要記過去的日期請寫年份")
            }
            InputError::NotAtTop {
                kind: Prefix::Decision,
            } => "決議請寫在會議筆記裡",
            InputError::NotAtTop { kind: Prefix::Risk } => "風險請寫在會議筆記裡",
            InputError::EmptyTitle => "請寫要做什麼",
        },
        DayError::Action(error) => match error {
            ActionError::EmptyText => "請寫一點內容",
            ActionError::BadTo => "請寫在等誰，最多 64 個字",
            ActionError::NoChange => "期限和原來一樣",
            ActionError::AlreadyDone => "這件工作已經完成",
            ActionError::TooLarge => "這則筆記太長，放不下新的紀錄",
            ActionError::NoSuchNote | ActionError::NoSuchTask | ActionError::Stale => {
                "找不到這件工作，它所在的筆記已經改過"
            }
            ActionError::Denied(_) => "只有負責人和主管可以修改這件工作",
            _ => "這件工作寫在特殊的位置，請直接在筆記裡修改",
        },
    };
    words.into()
}
