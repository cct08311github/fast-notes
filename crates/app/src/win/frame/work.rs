//! The notes: at the left the page of the day, the list with its search, or the pages of
//! the team; at the right the open note.

use std::cell::RefCell;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
#[cfg(feature = "test-hooks")]
use std::sync::atomic::AtomicBool;
#[cfg(feature = "test-hooks")]
use std::sync::Arc;
use std::time::{Duration, Instant};

use fast_ui::d2d::{wheel_step, Renderer};
use fast_ui::icons::Icon;
use fast_ui::input::{Event, Key};
use fast_ui::paint::{Font, Measure, Painter, Rect, Text};
use fast_ui::theme::{CONTROL, GAP};
use fast_ui::widgets::{
    next_focus, Button, ButtonKind, Field, FieldAction, Focus, Items, List, ListAction, Row,
};
use fastnotes_core::date::Date;
use fastnotes_core::id::Id;
use fastnotes_note::library::new_id;
use fastnotes_note::library::SaveError;
use fastnotes_vault::env::{SystemClock, SystemRng};
use fastnotes_vault::header::Header;
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::{Error, ErrorKind};
use fastnotes_work::Source;
#[cfg(feature = "test-hooks")]
use windows::Win32::Foundation::POINT;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    PostMessageW, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE,
};
use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, ShowWindow, SWP_NOACTIVATE};

use super::super::says::Says;
use super::day::{Day, Wish};
use super::edits::Edit;
use super::kind::{Ask, Kind};
use super::open::decode;
use super::past::{self, PastPane};
use super::relate::{self, Relate};
use super::save::{simplified, Choice};
use super::sheet::{self, SheetPane};
use super::Dialog;
use crate::backup::{explain_folder, explain_restore, FolderError, Report, Task};
use crate::board::Part;
use crate::day::{explain_day, DayError, Deed};
use crate::decide::{after_trip, trip_words, After, Sure, Warned, UNSTORED};
use crate::desk::{explain, explain_store, note, title_of, Desk};
use crate::draft::Draft;
use crate::export::{
    explain_template, export, file_name, fill, read_template, risky, store, template_day,
    write_table, ArchiveFormat, Cell, Manner, TableFormat,
};
use crate::files::{self, Picked};
use crate::import;
use crate::jot::{Carried, Collected};
use crate::kind::explain_kind;
use crate::page::{Line, Of, Page};
use crate::paragraph::clean;
use crate::paragraph::Names;
use crate::past::{explain_wipe, Pasts};
use crate::place::{self, Place};
use crate::relate::{explain_merge, Related};
use crate::share::page::Did;
use crate::share::{
    explain_share, invited_to, will_ask, Asks, Brought, ShareError, Standing, Trip,
};
use crate::summary::Archive;
use crate::team::{person_line, Board};
use crate::tidy::explain_tidy;
use crate::vaults::Home;
use crate::win::{clipboard, folder, window};

/// Looks so often whether what came from the others can be shown.
const HELD: Duration = Duration::from_millis(500);
/// Before the buttons that write reports.
const DRAFTS: &str = "產生草稿";

type Notes = Desk<RealDisk, SystemClock, SystemRng>;

/// Height of the strip with the title.
const STRIP: f32 = 56.0;

/// The windows the notes are shown with.
#[derive(Clone, Copy)]
pub struct Panes {
    /// The main window.
    pub main: HWND,
    /// Words to look for.
    pub search: Edit,
    /// Title of the open note.
    pub title: Edit,
    /// Text of the open note.
    pub note: HWND,
    /// A new task, and words for one.
    pub task: [Edit; 2],
    /// What the open note is.
    pub kind: Edit,
    /// A tag, or words of another note.
    pub relate: Edit,
    /// An invitation, a shared folder, or someone to invite.
    pub share: Edit,
}

/// What the left column shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The page of the day.
    Day,
    /// The list of notes.
    Notes,
    /// The pages of the team.
    Team,
}

const SIDES: [(Side, &str); 3] = [
    (Side::Day, "今天"),
    (Side::Notes, "筆記"),
    (Side::Team, "團隊"),
];

/// What has the keyboard, in the order of Tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    /// By its place in [`SIDES`].
    Tab(usize),
    /// By its place in [`Board::ALL`].
    Board(usize),
    /// By its place in [`Draft::NEAR`].
    Draft(usize),
    /// All the tasks as a file.
    Table,
    /// Notes from files.
    Import,
    New,
    Add,
    Tasks,
    Say,
    Finish,
    Wait,
    Postpone,
    Search,
    List,
    /// What was deleted.
    Gone,
    /// Sharing the team space, and the parts of its page.
    Share,
    Lock,
    ShareLine,
    SharePick,
    ShareRows,
    ShareAgree,
    ShareTakeBack,
    ShareBack,
    Past,
    Take,
    Wipe,
    Back,
    Title,
    Relate,
    RelateLine,
    Older,
    Merge,
    Related,
    Kind,
    KindLine,
    Export,
    Delete,
    /// The versions of the open note to choose from.
    Choose,
    Note,
}

const STOPS: [Stop; 49] = [
    Stop::Tab(0),
    Stop::Tab(1),
    Stop::Tab(2),
    Stop::Board(0),
    Stop::Board(1),
    Stop::Board(2),
    Stop::Board(3),
    Stop::New,
    Stop::Add,
    Stop::Tasks,
    Stop::Say,
    Stop::Finish,
    Stop::Wait,
    Stop::Postpone,
    Stop::Draft(0),
    Stop::Draft(1),
    Stop::Draft(2),
    Stop::Draft(3),
    Stop::Draft(4),
    Stop::Draft(5),
    Stop::Table,
    Stop::Search,
    Stop::List,
    Stop::Import,
    Stop::Gone,
    Stop::Share,
    Stop::Lock,
    Stop::ShareLine,
    Stop::SharePick,
    Stop::ShareRows,
    Stop::ShareAgree,
    Stop::ShareTakeBack,
    Stop::ShareBack,
    Stop::Past,
    Stop::Take,
    Stop::Wipe,
    Stop::Back,
    Stop::Title,
    Stop::Relate,
    Stop::RelateLine,
    Stop::Older,
    Stop::Merge,
    Stop::Related,
    Stop::Kind,
    Stop::KindLine,
    Stop::Export,
    Stop::Delete,
    Stop::Choose,
    Stop::Note,
];

/// The rows of the list. A note not stored yet is the first one.
struct Rows<'a> {
    desk: &'a Notes,
    begun: Option<(Id, &'a str)>,
}

/// The list knows its rows by a number; ids are random, so half of one is enough.
pub fn number(id: Id) -> u64 {
    let half = id.0.first_chunk::<8>().copied().unwrap_or_default();
    u64::from_le_bytes(half)
}

impl Rows<'_> {
    fn at(&self, index: usize) -> Option<Id> {
        match (self.begun, index) {
            (Some((id, _)), 0) => Some(id),
            (Some(_), _) => self.desk.at(index - 1),
            (None, _) => self.desk.at(index),
        }
    }

    fn place(&self, id: Id) -> Option<usize> {
        match self.begun {
            Some((begun, _)) if begun == id => Some(0),
            Some(_) => self.desk.position(id).map(|at| at + 1),
            None => self.desk.position(id),
        }
    }
}

impl Items for Rows<'_> {
    fn count(&self) -> usize {
        self.desk.listed() + usize::from(self.begun.is_some())
    }

    fn id(&self, index: usize) -> u64 {
        self.at(index).map_or(0, number)
    }

    fn row(&self, index: usize) -> Row {
        let stored = match self.begun {
            Some((_, title)) if index == 0 => {
                let title = title.trim();
                let title = if title.is_empty() { "新筆記" } else { title };
                return Row::new(title).detail("寫下內容後就會存檔").sensitive();
            }
            Some(_) => self.desk.row(index - 1),
            None => self.desk.row(index),
        };
        let Some(row) = stored else {
            return Row::new("");
        };
        Row::new(row.title)
            .matched(row.marked)
            .detail(row.detail)
            .trailing(row.when)
            .sensitive()
    }
}

/// Above and below the words under the title, so that one line of them is in the middle
/// of the height of a control.
fn said_edge() -> f32 {
    ((CONTROL - Font::Body.line()) / 2.0).max(0.0)
}

/// The part of the place of those words that they are drawn in.
fn inset(at: Rect) -> Rect {
    let edge = said_edge();
    Rect::new(at.x, at.y + edge, at.w, (at.h - 2.0 * edge).max(0.0))
}

/// Places buttons of the same width side by side.
fn row(buttons: &mut [Button], x: f32, y: f32, wide: f32) {
    let step = (wide + GAP) / buttons.len() as f32;
    for (at, button) in buttons.iter_mut().enumerate() {
        let left = (step * at as f32).round();
        let w = (step * (at + 1) as f32).round() - left - GAP;
        button.rect = Rect::new(x + left, y, w.max(1.0), CONTROL);
    }
}

/// Which of the buttons was pressed. All of them get to see the event.
fn pressed(buttons: &mut [Button], event: &Event) -> Option<usize> {
    let all = buttons.iter_mut().enumerate();
    let hit = all.filter_map(|(at, button)| button.event(event).then_some(at));
    hit.last()
}

/// The unlocked notes and how they are shown.
pub struct Work {
    desk: Notes,
    place: Place,
    panes: Panes,
    /// Why nothing can be changed, if so.
    fixed: Option<&'static str>,
    /// What the user should know about the vault.
    warning: Option<String>,
    /// What is told once and not found again, so that it is kept for the warning. The
    /// window has it, as this goes away when the notes are locked.
    carried: Rc<RefCell<Carried>>,
    /// What went wrong when saving last.
    trouble: Option<&'static str>,
    /// See [`Work::is_closed`].
    closed: bool,
    side: Side,
    tabs: [Button; 3],
    /// Which page of the team is shown.
    board: Board,
    boards: [Button; 4],
    /// Write a report as a note.
    drafts: [Button; 6],
    drafts_at: Rect,
    table: Button,
    import: Button,
    day: Day,
    search: Field,
    list: List,
    new: Button,
    gone: Button,
    lock: Button,
    export: Button,
    delete: Button,
    /// Asked before a note is deleted with what is not stored.
    sure: Sure,
    /// About making the space anew or taking it over.
    warned: Warned,
    kind: Kind,
    relate: Relate,
    /// The file of the open note that is to be written somewhere.
    wanted: Option<Id>,
    /// Shown in place of the open note; then none is open, so that nothing of it can
    /// be taken for a change.
    past: PastPane,
    choose: Button,
    /// The same for the pages about sharing and backups.
    sheet: SheetPane,
    /// Whether that is about backups.
    backs: bool,
    /// What the user wants of the backups, until a thread does it.
    task: Option<Task>,
    /// When the last trip to the shared folder came back.
    landed: Option<Instant>,
    /// The next one is not to wait.
    hurry: bool,
    /// What a trip brought while the open note was not stored.
    brought: Option<Brought>,
    /// The last of the title, the words and the text that was taken note of.
    title: String,
    words: String,
    version: u64,
    left: Rect,
    strip: Rect,
    /// Height of what is between the title and the note.
    kind_high: f32,
    /// Where all of what [`Work::said`] has is drawn.
    told_at: Rect,
    /// How high all of those words are, for tests.
    #[cfg(feature = "test-hooks")]
    told_needed: f32,
    page: Rect,
    /// The day the page is of.
    shown_on: Option<Date>,
    /// Messages.
    pub toast: Says,
}

impl Work {
    /// The notes of an unlocked vault, not to be changed before [`Work::start`].
    pub fn new(
        notes: place::Notes,
        place: Place,
        panes: Panes,
        zone_ms: i64,
        carried: Rc<RefCell<Carried>>,
    ) -> Work {
        let mut search = Field::new("搜尋筆記");
        search.icon = Some(Icon::Search);
        let mut list = List::two_line("沒有筆記");
        list.wheel = wheel_step();
        Work {
            desk: Desk::new(notes, SystemClock, SystemRng, zone_ms),
            place,
            panes,
            fixed: Some("目前只能看，不能修改。"),
            warning: None,
            carried,
            trouble: None,
            closed: false,
            side: Side::Notes,
            tabs: SIDES.map(|(_, name)| Button::new(name, ButtonKind::Normal)),
            board: Board::Overview,
            boards: Board::ALL.map(|(_, name)| Button::new(name, ButtonKind::Normal)),
            drafts: Draft::NEAR.map(|name| Button::new(name, ButtonKind::Normal)),
            drafts_at: Rect::default(),
            table: Button::new("匯出工作總表", ButtonKind::Normal),
            import: Button::new("匯入", ButtonKind::Normal),
            day: Day::new(panes.task[0], panes.task[1]),
            search,
            list,
            new: Button::icon_only(Icon::Plus, "新增筆記"),
            gone: Button::new("已刪除", ButtonKind::Normal),
            lock: Button::new("鎖定", ButtonKind::Normal),
            export: Button::new("匯出", ButtonKind::Normal),
            delete: Button::icon_only(Icon::Trash, "刪除筆記"),
            sure: Sure::default(),
            warned: Warned::default(),
            kind: Kind::new(panes.kind),
            relate: Relate::new(panes.relate),
            wanted: None,
            past: PastPane::new(),
            choose: Button::new("選擇版本", ButtonKind::Primary),
            sheet: SheetPane::new(panes.share),
            backs: false,
            task: None,
            landed: None,
            hurry: false,
            brought: None,
            title: String::new(),
            words: String::new(),
            version: 0,
            left: Rect::default(),
            strip: Rect::default(),
            kind_high: 0.0,
            told_at: Rect::default(),
            #[cfg(feature = "test-hooks")]
            told_needed: 0.0,
            page: Rect::default(),
            shown_on: None,
            toast: Says::default(),
        }
    }

    /// Which vaults the user has to accept first.
    pub fn doubted(&self) -> Option<&'static str> {
        self.desk.doubted()
    }

    /// Shows the notes. `write` says whether they may be changed, and `confirmed`
    /// that the user accepted an older vault.
    pub fn start(&mut self, write: bool, confirmed: bool, now: Instant) {
        if write {
            match self.desk.start_writing(confirmed) {
                Ok(()) => self.fixed = None,
                Err(error) => self.fixed = Some(explain_store(error.kind)),
            }
        }
        let jots = self.jots();
        if self.desk.damaged() {
            note("Open", ErrorKind::Damaged);
        }
        let fixed = self.fixed.is_some();
        self.panes.search.set("");
        self.new.disabled = fixed;
        self.empties();
        self.close_page();
        self.listed();
        let first = self.day.selected().map(|item| item.at.note);
        // The day is what counts, unless there is nothing to do.
        self.turn(if first.is_some() {
            Side::Day
        } else {
            Side::Notes
        });
        if let Some(first) = first.or(self.desk.at(0)) {
            self.open(first, now);
        }
        if let Some(words) = jots {
            self.toast.show(&words, None, now);
        }
        self.focus(match self.side {
            Side::Day | Side::Team => Stop::Tasks,
            Side::Notes => Stop::List,
        });
    }

    /// Makes notes of what was jotted down while they were locked, and gives what to tell
    /// of that for a moment. What is wrong, with them or with the vaults, stays in the line
    /// under the title.
    fn jots(&mut self) -> Option<String> {
        let (mut jots, unread) = match self.desk.collect_jots() {
            Ok(jots) => (jots, None),
            Err(error) => {
                note("Jot", error.kind);
                let words = "鎖定時記下的內容讀不出來，下次解鎖會再試";
                (Collected::default(), Some(words.into()))
            }
        };
        let told = jots.words();
        self.carried.borrow_mut().count(&mut jots);
        let lost = self.desk.vaults().unreadable();
        let lost = (lost > 0).then(|| format!("有 {lost} 筆內容無法讀取，檔案保留著沒有更動"));
        let said = self.desk.warning();
        self.warning = None;
        let parts = [said, unread, jots.trouble(), lost];
        self.warn(parts.into_iter().flatten());
        told
    }

    /// Adds what is wrong to the line under the title.
    pub fn warn(&mut self, more: impl IntoIterator<Item = String>) {
        let parts = self.warning.take().into_iter().chain(more);
        let parts = parts.map(|words| words.trim_end_matches('。').to_string());
        let parts: Vec<_> = parts.collect();
        self.warning = (!parts.is_empty()).then(|| parts.join("；") + "。");
    }

    /// Says why the list is empty, if it is.
    fn empties(&mut self) {
        if self.words.trim().is_empty() {
            let hint = self.fixed.is_none().then_some("新增筆記");
            self.list.set_empty("還沒有任何筆記", hint);
        } else {
            self.list.set_empty("找不到符合的筆記", None);
        }
    }

    fn turn(&mut self, side: Side) {
        self.side = side;
        let kind = |chosen| match chosen {
            true => ButtonKind::Primary,
            false => ButtonKind::Normal,
        };
        for (tab, (at, _)) in self.tabs.iter_mut().zip(SIDES) {
            tab.kind = kind(at == side);
        }
        for (tab, (at, _)) in self.boards.iter_mut().zip(Board::ALL) {
            tab.kind = kind(at == self.board);
        }
        self.sheet.button.label = match side {
            Side::Team => "共用".into(),
            _ => "備份".into(),
        };
        match side {
            Side::Day => self.day.turn(Home::Mine),
            Side::Team => self.day.turn(Home::Team),
            Side::Notes => {}
        }
    }

    /// Shows the team, or the next of its pages.
    pub fn turn_team(&mut self) {
        let shown = Board::ALL
            .iter()
            .position(|(board, _)| *board == self.board);
        match shown.filter(|_| self.usable(Stop::Board(0))) {
            Some(at) => self.turn_board((at + 1) % Board::ALL.len()),
            None => self.turn_to(Side::Team),
        }
    }

    /// Shows a page of the team.
    fn turn_board(&mut self, index: usize) {
        if let Some((board, _)) = Board::ALL.get(index) {
            self.board = *board;
        }
        self.turn_to(Side::Team);
    }

    /// Where a new note or task goes.
    pub fn home(&self) -> Home {
        match self.side {
            Side::Team => Home::Team,
            Side::Day | Side::Notes => Home::Mine,
        }
    }

    /// Whether the team space still has to be made, or its manager to be named.
    fn founds(&self) -> bool {
        let own = matches!(self.desk.standing(), Standing::None | Standing::Alone);
        self.side == Side::Team && own && !self.desk.in_team()
    }

    /// Whether the open note cannot be changed.
    fn locked(&self) -> bool {
        self.fixed.is_some() || !self.desk.may_edit()
    }

    /// Shows the page of the day or of the team.
    fn show_tasks(&mut self) {
        let team = self.desk.in_team() && self.desk.writes_team();
        let may = self.side != Side::Team || team || self.founds();
        self.day.fix(self.fixed.is_some() || !may);
        if self.side != Side::Team {
            let page = self.desk.page();
            let foot = match (page.late, page.later) {
                (0, 0) => String::new(),
                (0, later) => format!("較晚的還有 {later} 件"),
                (late, 0) => format!("逾期 {late} 件"),
                (late, later) => format!("逾期 {late} 件・較晚 {later} 件"),
            };
            let foot = match self.desk.tell_backup() {
                Some(words) if foot.is_empty() => words.into(),
                Some(words) => format!("{foot}・{words}"),
                None => foot,
            };
            let part = Part {
                items: page.items,
                ..Part::default()
            };
            let words = "最近沒有要做的工作";
            self.day.explain("新增工作，例如：寄報告 週五", words);
            return self.day.show(vec![part], foot);
        }
        if self.desk.vaults().shut() {
            let words = "團隊空間沒有開啟";
            self.day.explain(words, words);
            return self.day.show(Vec::new(), String::new());
        }
        if self.founds() {
            let words = "您的個人筆記不會放進團隊空間";
            self.day
                .explain("輸入您的姓名建立，或貼上主管給的邀請", words);
            return self.day.show(Vec::new(), String::new());
        }
        if !self.desk.in_team() {
            let words = match self.desk.standing() {
                Standing::Waits(_) => "等主管核准，請按下面的「共用」看進度",
                _ => "正在接收團隊的內容…",
            };
            self.day.explain("", words);
            return self.day.show(Vec::new(), String::new());
        }
        let people = self.desk.vaults().members().len();
        let example = match self.board {
            Board::Week => "寄報告 @姓名 週五，或：產生月報 10月",
            Board::Plan => "寄報告 @姓名 週五，或：產生年終 2025",
            _ => "寄報告 @姓名 週五，或：人員 姓名",
        };
        self.day.explain(example, self.board.empty());
        let parts = self.desk.board(self.board);
        self.day.show(
            parts,
            match self.desk.tell_sync() {
                Some(words) => format!("{people} 人・{words}"),
                None => format!("團隊 {people} 人"),
            },
        );
    }

    /// What the typed line would do, in words.
    fn preview(&self, line: &str) -> Result<String, DayError> {
        if self.founds() {
            return Ok(match invited_to(line) {
                Some(folder) => will_ask(&folder),
                None => format!("Enter 建立團隊空間，主管：{line}"),
            });
        }
        match person_line(line).filter(|_| self.side == Side::Team) {
            Some(name) => Ok(format!("Enter 新增同事：{name}")),
            None => match self.typed_draft(line).and_then(Draft::title) {
                Some(title) => Ok(format!("Enter 產生草稿：{title}")),
                None => self.desk.preview(self.home(), line),
            },
        }
    }

    /// The report that a line typed on the pages of the team asks for.
    fn typed_draft(&self, line: &str) -> Option<Draft> {
        let team = self.side == Side::Team && self.desk.in_team();
        Draft::parse(line, self.desk.today()?).filter(|_| team)
    }

    /// Adds a person to the team, whose space is made for the first one.
    fn add_person(&mut self, name: &str, now: Instant) {
        let made = match self.desk.has_team() {
            true => Ok(()),
            false => self.desk.found(&self.place),
        };
        match made.and_then(|()| self.desk.add_person(name)) {
            Ok(()) => {
                self.panes.task[0].set("");
                self.listed();
                self.toast.show("已加入團隊", None, now);
            }
            Err(SaveError::Store(error)) if error.kind == ErrorKind::Exists => {
                self.day.hint("名單裡已經有這個名字".into(), true);
            }
            Err(SaveError::Store(error))
                if error.kind == ErrorKind::ReadOnly && self.fixed.is_none() =>
            {
                self.day.hint("只有主管可以新增同事".into(), true);
            }
            Err(error) => self.day.hint(explain(&error).into(), true),
        }
    }

    /// Shows the page about sharing or, from that of the day, the one about backups. If it
    /// is there already, that goes back to the notes.
    fn turn_sheet(&mut self, now: Instant) {
        let backs = self.side == Side::Day;
        if self.sheet.is_open() && self.backs == backs {
            return self.shut_sheet();
        }
        if !self.leave(now) {
            return;
        }
        self.desk.abandon();
        self.close_page();
        self.backs = backs;
        self.sheet.open(self.sheet_page());
        self.listed();
        let stops = [
            Stop::ShareLine,
            Stop::ShareRows,
            Stop::SharePick,
            Stop::ShareBack,
        ];
        let first = stops.into_iter().find(|stop| self.usable(*stop));
        self.focus(first.unwrap_or(Stop::Share));
    }

    fn shut_sheet(&mut self) {
        self.sheet.close();
        self.focus(match self.side {
            Side::Notes => Stop::List,
            Side::Day | Side::Team => Stop::Tasks,
        });
    }

    fn sheet_page(&self) -> Page {
        match self.backs {
            true => self.desk.backup_page(&self.place),
            false => self.desk.share_page(),
        }
    }

    /// Goes to the page about sharing, or to the one about backups.
    pub fn go_sheet(&mut self, backs: bool, now: Instant) {
        let side = if backs { Side::Day } else { Side::Team };
        if self.side != side {
            self.turn_to(side);
        }
        let there = self.sheet.is_open() && self.backs == backs;
        if self.usable(Stop::Share) && !there {
            self.turn_sheet(now);
        }
    }

    /// The folder that was picked for the backups.
    pub fn take_backups(&mut self, path: &Path, now: Instant) {
        let words = match self.desk.back_up_to(&self.place, path) {
            Ok(()) => "好，現在開始第一次備份",
            Err(error) => {
                if error == FolderError::Unreachable {
                    fast_log::error("Backup", "Unreachable");
                }
                explain_folder(&error)
            }
        };
        self.listed();
        self.toast.show(words, None, now);
    }

    /// When a thread is to do something about the backups, if anything.
    pub fn task_at(&self, now: Instant) -> Option<Instant> {
        match self.task {
            Some(_) => Some(now),
            None => self.desk.backup_at(now),
        }
    }

    /// Tidies the vaults until `cancel` says that the user is back.
    /// False if something was in the way that will be over.
    pub fn tidy(&mut self, cancel: &dyn Fn() -> bool) -> bool {
        self.desk.tidy_up(cancel).unwrap_or_else(|error| {
            note("Tidy", error.kind);
            self.trouble = Some(explain_tidy(error.kind));
            self.closed = error.kind == ErrorKind::Unusable;
            true
        })
    }

    /// Whether the notes have to be opened again before anything can be saved.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// What it is to do now.
    pub fn task(&mut self) -> Option<Task> {
        let task = self.task.take().or_else(|| self.desk.back_up(false));
        self.listed();
        task
    }

    /// That was done.
    pub fn backed_up(&mut self, report: Report, now: Instant) {
        let read = self.desk.backed_up(report);
        self.listed();
        // Who has gone elsewhere is not called back.
        if !self.sheet.is_open() || !self.backs {
            return;
        }
        match read {
            Some(Ok((time, pasts))) => {
                let none = "那時的筆記和現在的都一樣";
                self.show_past(Ok(pasts), format!("備份：{time}"), none, now);
            }
            Some(Err(error)) => self.toast.show(explain_restore(error.kind), None, now),
            None => {}
        }
    }

    fn share(&mut self, ask: sheet::Ask, now: Instant) {
        use sheet::Ask;
        // These say to press once more; a double press must not be that.
        let warns = matches!(ask, Ask::Agree(Of::Plan | Of::Again));
        if warns && self.warned.too_soon(now) {
            return;
        }
        let done = match ask {
            Ask::Turn => return self.shut_sheet(),
            Ask::Type => return self.focus(Stop::ShareLine),
            Ask::Rows => return self.focus(Stop::ShareRows),
            Ask::Pick if self.backs => return self.ask_place(Dialog::Backups),
            Ask::Pick => return self.ask_place(Dialog::Folder),
            Ask::Agree(Of::Backup) => {
                self.task = self.desk.back_up(true);
                return self.listed();
            }
            Ask::Agree(Of::Day(time_ms)) => {
                self.task = self.desk.look_into(time_ms);
                return self.listed();
            }
            Ask::Agree(Of::Invite(id)) => {
                self.desk.admit(id).map(|()| "已核准，正在通知對方的電腦")
            }
            Ask::Agree(Of::Seat(id)) if self.desk.is_planning() => {
                self.desk.plan_role(id);
                Ok("記下了，開始重建時才會改")
            }
            Ask::TakeBack(Of::Seat(id)) => {
                self.desk.plan_seat(id);
                Ok("記下了，開始重建時才會改")
            }
            Ask::Agree(Of::Rebuild) => {
                let done = self.desk.plan(false);
                // The same key again must not begin it.
                self.focus(Stop::ShareRows);
                done.map(|()| "請選出要移出的人，再按「開始重建」")
            }
            Ask::Agree(Of::Apart) => {
                let done = self.desk.plan(true);
                self.focus(Stop::ShareRows);
                done.map(|()| "確定的話，請按「開始另建」")
            }
            Ask::Agree(Of::Plan) => {
                let had = self.desk.open_note().is_some();
                let done = self.desk.rebuild(&self.place);
                self.left_page(had);
                done.map(|()| "已重建，正在放到共用資料夾")
            }
            Ask::TakeBack(Of::Plan) => {
                self.desk.drop_plan();
                Ok("沒有重建，什麼都沒改")
            }
            Ask::Agree(Of::Next) => {
                let had = self.desk.open_note().is_some();
                let done = self.desk.go_on(&self.place);
                self.left_page(had);
                done.map(|()| match self.desk.is_out() {
                    true => "已換過去。還要按「重新加入」才能送出修改",
                    false => "已換過去，正在接收團隊的內容",
                })
            }
            Ask::Agree(Of::Seat(id)) if self.desk.much().contains(&id) => {
                self.desk.allow(id);
                Ok("好，開始接收")
            }
            Ask::Agree(Of::Seat(id)) => {
                let handed = self.desk.invite_again(id);
                handed.map(|handed| match self.hand_over(&handed) {
                    true => "新邀請已複製，請只貼給本人。電腦遺失或被偷時，請改用重建移出",
                    false => "剪貼簿被占用，請再按一次",
                })
            }
            Ask::TakeBack(Of::Invite(id)) => self.desk.withdraw(id).map(|()| "已取消邀請"),
            Ask::Agree(Of::Files) => {
                self.desk.allow_files();
                Ok("好，開始下載")
            }
            Ask::Agree(Of::Folder) => {
                self.desk.repair();
                self.hurry = true;
                Ok("開始檢查，可以繼續做別的事")
            }
            Ask::Agree(Of::Wrong) => {
                self.hurry = true;
                let done = self.desk.replace_wrong();
                done.map(|()| "好，正在換成正確的內容")
            }
            Ask::Agree(Of::Aside) => {
                let done = self.desk.put_away();
                done.map(|()| "好，不再提示。舊的檔案仍在這台電腦")
            }
            Ask::Agree(Of::Again) => {
                let had = self.desk.open_note().is_some();
                let done = self.desk.come_back(&self.place);
                self.left_page(had);
                done.map(|()| "已重新加入，正在接收團隊的內容")
            }
            Ask::TakeBack(_) => return,
            Ask::Stop => {
                let done = self.desk.stop_asking(&self.place);
                done.map(|()| "已取消申請，沒有留下團隊的內容")
            }
        };
        match done {
            Ok(words) => self.shared(words, now),
            Err(error) => {
                if matches!(error, ShareError::Uncollected | ShareError::Behind) {
                    self.warned.told(now);
                }
                self.toast.show(explain_share(&error), None, now);
            }
        }
    }

    /// Something about sharing was done: the others are to hear of it at once.
    fn shared(&mut self, words: &str, now: Instant) {
        self.hurry = true;
        self.listed();
        self.toast.show(words, None, now);
        if self.stop().is_none_or(|stop| !self.usable(stop)) {
            let line = self.usable(Stop::ShareLine);
            self.focus(if line {
                Stop::ShareLine
            } else {
                Stop::ShareBack
            });
        }
    }

    /// Copies an invitation. Gives whether it is there.
    fn hand_over(&self, handed: &str) -> bool {
        clipboard::write_secret(self.panes.main, handed).is_ok()
    }

    /// Does what the line about sharing says.
    fn share_line(&mut self, line: Line, text: &str, now: Instant) -> Result<(), ShareError> {
        let text = match line {
            Line::Folder if invited_to(text).is_none() => folder::for_all(text),
            _ => text.into(),
        };
        let words = match self.desk.share_line(&self.place, line, &text)? {
            Did::Shared if folder::is_local(&text) => "這是本機資料夾，同事連不到",
            Did::Shared => "已開始共用，接著輸入姓名邀請同事",
            Did::Asked => "已送出申請，請和主管核對畫面上的字",
            Did::Invited(handed) => match self.hand_over(&handed) {
                true => "邀請已複製，請只貼給本人",
                false => "剪貼簿被占用，請再邀請一次",
            },
        };
        self.sheet.clear();
        self.shared(words, now);
        Ok(())
    }

    fn enter_share(&mut self, now: Instant) {
        let text = self.panes.share.text();
        let Some(line) = self.sheet.line().filter(|_| !text.trim().is_empty()) else {
            return;
        };
        if let Err(error) = self.share_line(line, &text, now) {
            self.sheet.hint(explain_share(&error).into(), true);
        }
    }

    /// The folder that was picked for the team space.
    pub fn take_folder(&mut self, path: &Path, now: Instant) {
        let Some(path) = path.to_str() else {
            return self.toast.show("這個資料夾的名稱無法使用", None, now);
        };
        let done = match self.desk.standing() {
            Standing::Shared => {
                let done = self.desk.move_folder(&folder::for_all(path));
                done.map(|()| self.shared("已換到這個資料夾", now))
            }
            _ => self.share_line(Line::Folder, path, now),
        };
        if let Err(error) = done {
            self.toast.show(explain_share(&error), None, now);
        }
    }

    /// When to go to the shared folder next, if there is one. `active` says whether the
    /// user does something here.
    pub fn trip_at(&self, active: bool, now: Instant) -> Option<Instant> {
        if self.brought.is_some() {
            return None;
        }
        let pause = self.desk.pause(active)?;
        let landed = self.landed.filter(|_| !self.hurry);
        Some(landed.map_or(now, |landed| landed + pause))
    }

    /// What to do there now.
    pub fn trip(&mut self, now: Instant) -> Option<Trip> {
        (self.landed, self.hurry) = (Some(now), false);
        self.desk.trip().unwrap_or_else(|error| {
            note("Share", error.kind);
            None
        })
    }

    /// A trip came back.
    pub fn land(&mut self, brought: Brought, now: Instant) {
        self.landed = Some(now);
        self.brought = Some(brought);
        self.sync(now);
        self.unpack(now);
    }

    /// Takes in what a trip brought, once the open note is stored: it may change.
    fn unpack(&mut self, now: Instant) {
        let composing = window::with_view(|view| view.composing()).unwrap_or(true);
        if composing || self.desk.unsaved() {
            return;
        }
        let Some(brought) = self.brought.take() else {
            return;
        };
        let (troubles, asking) = (self.desk.troubles(), self.asking());
        let undecided = self.desk.undecided();
        let open = self.desk.open_note();
        let had = open.is_some();
        let stored = open.filter(|&id| self.desk.vaults().note(id).is_some());
        // A part of it may have been taken in before something failed, so the screen
        // follows the vault either way: saving an old text would undo what came.
        let (arrival, failed) = match self.desk.arrive(&self.place, brought) {
            Ok(arrival) => (arrival, None),
            Err(error) => {
                self.desk.look_for(&self.words);
                (Default::default(), Some(explain(&error)))
            }
        };
        self.hurry |= arrival.again;
        self.left_page(had);
        let mut news = None;
        if let Some(id) = self.desk.open_note() {
            let there = self.desk.vaults().note(id).is_some();
            let taken = arrival.changed.contains(&id) || failed.is_some() && stored == Some(id);
            match after_trip(taken, there) {
                After::Gone => {
                    self.desk.abandon();
                    self.close_page();
                    news = Some("這則筆記剛被同事刪除".to_string());
                }
                After::Follow => {
                    // A linked note may have a new name even if this one did not change.
                    let names = !arrival.changed.is_empty() || arrival.joined || failed.is_some();
                    self.follow(names);
                }
                After::Keep => {}
            }
        }
        let new = self.desk.troubles();
        let new = new.into_iter().find(|words| !troubles.contains(words));
        let asks = self.asking().into_iter().find(|who| !asking.contains(who));
        let asks = asks.map(|(_, name)| format!("「{name}」申請加入，請按「共用」"));
        let both = self.desk.undecided().into_iter();
        let both = both.filter(|(id, _)| !undecided.iter().any(|(known, _)| known == id));
        let both = both.map(|(_, name)| format!("「{name}」兩人同時改到同一處，請選擇版本"));
        let news = news.or(both.take(1).next());
        let joined = arrival.joined.then(|| "已加入團隊空間".to_string());
        let news = match failed {
            // What happened to the open note comes first then.
            Some(_) => news.or(joined).or(asks).or(new),
            None => joined.or(asks).or(new).or(news),
        };
        match trip_words(failed, news) {
            Some((words, true)) => self.toast.show_sensitive(&words, None, now),
            Some((words, false)) => self.toast.show(&words, None, now),
            None => {}
        }
        self.listed();
    }

    /// Shows no note if there was one and it went with the space it was in.
    fn left_page(&mut self, had: bool) {
        if had && self.desk.open_note().is_none() {
            self.empty_page();
        }
    }

    /// Who asks to be let in.
    fn asking(&self) -> Vec<(Id, String)> {
        let open = self.desk.invites().into_iter();
        let asking = open.filter_map(|open| match open.request {
            Asks::Someone(name, _) => Some((open.invite, name)),
            _ => None,
        });
        asking.collect()
    }

    /// Shows the open note as it is stored now, with the caret where it was.
    fn follow(&mut self, names_may_have_changed: bool) {
        let open = self.desk.open_note();
        let Some(note) = open.and_then(|id| self.desk.vaults().note(id)) else {
            return;
        };
        let (title, text) = (note.title.clone(), note.text.clone());
        let locked = self.locked();
        let shown = window::with_view(|view| (view.editor.text() == text, view.locked));
        if names_may_have_changed || shown != Some((true, locked)) {
            let names = self.desk.names().clone();
            if !window::refresh(text, names, locked) {
                self.desk.abandon();
                return self.close_page();
            }
            self.version = window::with_view(|view| view.version).unwrap_or_default();
        }
        if self.title != title {
            self.panes.title.set(&title);
            self.title = self.panes.title.text().to_string();
        }
    }

    /// Shows the page of the day or the notes.
    pub fn turn_to(&mut self, side: Side) {
        self.turn(side);
        self.listed();
        self.focus(match side {
            Side::Day | Side::Team => Stop::Tasks,
            Side::Notes => Stop::List,
        });
    }

    /// Goes to where a task is written.
    fn go(&mut self, at: Source, now: Instant) {
        self.open(at.note, now);
        if self.desk.open_note() == Some(at.note) {
            window::go_to(at.line);
        }
    }

    fn wish(&mut self, wish: Option<Wish>, now: Instant) {
        match wish {
            Some(Wish::Show(at)) => self.go(at, now),
            Some(Wish::Open(at)) => {
                self.go(at, now);
                self.focus(Stop::Note);
            }
            Some(Wish::Add) => self.focus(Stop::Add),
            Some(Wish::Say) => self.focus(Stop::Say),
            Some(Wish::Finish) => self.act(Deed::Finish, now),
            Some(Wish::Resume) => self.act(Deed::Resume, now),
            None => {}
        }
    }

    /// Does something to the selected task.
    fn act(&mut self, deed: Deed, now: Instant) {
        let Some(chosen) = self.day.task().map(|item| item.key) else {
            return;
        };
        if !self.leave(now) {
            return;
        }
        // Storing may have moved the lines, or taken the task away.
        let task = self.day.task().filter(|item| item.key == chosen);
        let Some(at) = task.map(|item| item.at) else {
            let words = "這件工作剛剛有變動，請再選一次";
            return self.toast.show(words, None, now);
        };
        match self.desk.act(at, deed) {
            Ok(()) => {
                self.day.said();
                self.changed(at);
                let words = match deed {
                    Deed::Finish => "已完成",
                    Deed::Report(_) => "已記下進度",
                    Deed::Wait(_) => "已記下在等回覆",
                    Deed::Resume => "已記下可以繼續",
                    Deed::Postpone(_) => "已改期",
                };
                self.toast.show(words, Some("復原"), now);
                self.focus(Stop::Tasks);
            }
            Err(error) => match (&error, deed) {
                (DayError::Save(_), _) | (_, Deed::Finish | Deed::Resume) => {
                    self.toast.show(&explain_day(&error), None, now);
                }
                _ => self.day.refuse(explain_day(&error)),
            },
        }
    }

    /// Shows the line that says what the note is, or takes it away.
    pub fn turn_kind(&mut self) {
        if self.kind.is_open() {
            self.kind.close();
            self.focus(Stop::Note);
        } else if self.usable(Stop::Kind) {
            self.relate.close();
            self.kind.open();
            self.focus(Stop::KindLine);
        }
    }

    /// Shows what the note belongs together with, or takes that away.
    pub fn turn_relate(&mut self, now: Instant) {
        if self.relate.is_open() {
            self.relate.close();
            self.focus(Stop::Note);
        } else if self.usable(Stop::Relate) {
            // Links just typed are found once they are kept.
            if self.fixed.is_none() {
                self.leave(now);
            }
            self.open_relate(false);
        }
    }

    fn open_relate(&mut self, merging: bool) {
        self.kind.close();
        self.relate.open(merging);
        self.show_related();
        self.focus(Stop::RelateLine);
    }

    /// Fills the rows for what is typed now.
    fn show_related(&mut self) {
        if !self.relate.is_open() {
            return;
        }
        let line = self.relate.line();
        let merging = self.relate.merging();
        let mut rows = match line.trim().is_empty() && !merging {
            true => self.desk.related(),
            false => self.desk.suggest(line),
        };
        if merging {
            rows.retain(|row| matches!(row, Related::Other(_)));
        }
        let told = rows.iter().map(|row| match row {
            Related::Other(id) if merging => self.desk.tell_merge(*id),
            row => self.desk.tell(row),
        });
        let told = told.collect();
        self.relate.show(rows, told);
    }

    fn relate(&mut self, ask: relate::Ask, now: Instant) {
        use relate::Ask;
        match ask {
            Ask::Turn => self.turn_relate(now),
            Ask::Type => self.focus(Stop::RelateLine),
            Ask::Rows => self.focus(Stop::Related),
            Ask::Merge => self.open_relate(!self.relate.merging()),
            Ask::Past => self.look_back(now),
            Ask::Pick(Related::Other(id)) if self.relate.merging() => self.merge(id, now),
            Ask::Pick(Related::Other(id)) => {
                let name = self.desk.names().get(&id).cloned().unwrap_or_default();
                window::finish(self.panes.note);
                if window::link(id, name) {
                    self.relate.close();
                    self.focus(Stop::Note);
                } else {
                    let words = "這裡是程式碼或保護的位置，不能放連結";
                    self.toast.show(words, None, now);
                }
            }
            Ask::Pick(Related::From(id) | Related::To(id)) => {
                self.open(id, now);
                self.focus(Stop::Note);
            }
            Ask::Pick(Related::AddFile) => self.ask_place(Dialog::Attach),
            Ask::Pick(Related::File(id)) if self.desk.names_file(id) => self.ask_file(id),
            Ask::Pick(row) => {
                if self.fixed.is_some() || !self.leave(now) {
                    return;
                }
                // What was typed meanwhile may name it.
                if matches!(row, Related::File(id) if self.desk.names_file(id)) {
                    return self.show_related();
                }
                match self.desk.relate(&row) {
                    Ok(()) => {
                        let words = match row {
                            Related::Tag(_) => "已拿掉標籤",
                            Related::File(_) => "已拿掉附件",
                            Related::Sensitive(true) => "已取消敏感標記",
                            Related::Sensitive(false) => "已標為敏感",
                            _ => "已加上標籤",
                        };
                        self.toast.show(words, Some("復原"), now);
                        self.panes.relate.set("");
                        self.sync(now);
                        self.listed();
                        self.focus(Stop::RelateLine);
                    }
                    Err(error) => self.toast.show(explain(&error), None, now),
                }
            }
        }
    }

    /// Takes another note into the open one.
    fn merge(&mut self, other: Id, now: Instant) {
        if !self.leave(now) {
            return;
        }
        match self.desk.merge(other) {
            Ok(()) => {
                self.relate.close();
                self.reload();
                self.toast.show("已併入這則筆記的最後", Some("復原"), now);
                self.focus(Stop::Note);
            }
            Err(error) => self.toast.show(explain_merge(&error), None, now),
        }
    }

    /// Shows older versions of the open note, or goes back to the note.
    pub fn look_back(&mut self, now: Instant) {
        if self.past.is_open() {
            return self.come_back(now);
        }
        if self.desk.open_note().is_none() || !self.leave(now) {
            return;
        }
        let title = self
            .desk
            .open_note()
            .and_then(|id| self.desk.vaults().note(id));
        let title = title.map(|note| format!("舊版本：{}", title_of(note)));
        let pasts = self.desk.versions();
        self.show_past(
            pasts,
            title.unwrap_or_default(),
            "這則筆記還沒有舊版本",
            now,
        );
    }

    /// Shows the versions of the open note to choose from.
    fn show_choices(&mut self, now: Instant) {
        if self.desk.open_note().is_none() || !self.leave(now) {
            return;
        }
        let id = self.desk.open_note();
        let title = id.and_then(|id| self.desk.names().get(&id).cloned());
        let title = format!("選擇版本：{}", title.unwrap_or_default());
        let choices = self.desk.choices();
        self.show_past(choices, title, "已經不用選了", now);
    }

    /// Shows the notes that were deleted.
    fn show_gone(&mut self, now: Instant) {
        if self.leave(now) {
            let pasts = self.desk.deleted();
            self.show_past(pasts, "已刪除的筆記".into(), "沒有已刪除的筆記", now);
        }
    }

    fn show_past(&mut self, pasts: Result<Pasts, Error>, title: String, none: &str, now: Instant) {
        let pasts = match pasts {
            Ok(pasts) => pasts,
            Err(error) => return self.toast.show(explain_store(error.kind), None, now),
        };
        if !pasts.whole {
            note("Past", ErrorKind::Damaged);
        }
        if pasts.rows.is_empty() {
            let words = match pasts.whole {
                true => none,
                false => "歷史檔有缺損，讀不出來",
            };
            return self.toast.show(words, None, now);
        }
        let rows = pasts.rows.iter();
        let told = rows.map(|past| self.desk.tell_past(past)).collect();
        self.desk.abandon();
        self.close_page();
        self.past.open(pasts, told, title);
        self.look_at_past(now);
        self.focus(Stop::Past);
    }

    /// Shows the text of the chosen version.
    fn look_at_past(&mut self, now: Instant) {
        let Some(past) = self.past.chosen() else {
            return;
        };
        let words = self.desk.tell_change(past);
        let names = self.desk.names().clone();
        if window::replace(past.note.text.clone(), names, true) {
            self.past.tell(words);
        } else {
            fast_log::error("Show", "Replace");
            self.close_page();
            self.toast.show("這個版本無法顯示", None, now);
        }
        self.version = window::with_view(|view| view.version).unwrap_or_default();
    }

    fn ask_past(&mut self, ask: Option<past::Ask>, now: Instant) {
        match ask {
            Some(past::Ask::Look) => {
                self.focus(Stop::Past);
                self.look_at_past(now);
            }
            Some(past::Ask::Leave) => self.come_back(now),
            Some(past::Ask::Wipe) => self.wipe_past(now),
            Some(past::Ask::Take) => {
                let Some(past) = self.past.chosen().filter(|_| self.fixed.is_none()) else {
                    return;
                };
                let (id, chosen) = (past.id, past.is_choice());
                match self.desk.bring_back(past) {
                    Ok(_) if self.desk.vaults().note(id).is_none() => {
                        self.past.close();
                        self.close_page();
                        self.listed();
                        self.toast.show("已刪除", Some("復原"), now);
                        self.focus(Stop::List);
                    }
                    Ok(lost) => {
                        self.close_page();
                        self.open(id, now);
                        let words = match chosen {
                            true => "已使用這個版本".into(),
                            false if lost == 0 => "已換回這個版本".into(),
                            false => format!(
                                "已取回筆記，但有 {lost} 個附件在備份裡讀不到或已損壞，可以改用別天的備份"
                            ),
                        };
                        self.toast.show(&words, Some("復原"), now);
                        self.focus(Stop::Note);
                    }
                    // Something else came while the user was choosing.
                    Err(SaveError::Store(error)) if chosen && error.kind == ErrorKind::NotFound => {
                        self.come_back(now);
                        let words = "同事剛改過這則筆記，請再看一次";
                        self.toast.show(words, None, now);
                    }
                    Err(error) => self.toast.show(explain(&error), None, now),
                }
            }
            None => {}
        }
    }

    /// Removes the chosen note for good and shows those that are left.
    fn wipe_past(&mut self, now: Instant) {
        let Some(past) = self.past.chosen().filter(|_| self.fixed.is_none()) else {
            return;
        };
        let done = self.desk.wipe(past);
        self.closed |= matches!(&done, Err(error) if error.kind == ErrorKind::Unusable);
        let words = match done {
            Err(error) => {
                note("Wipe", error.kind);
                return self.toast.show(explain_wipe(error.kind), None, now);
            }
            Ok(0) => "已永久刪除",
            Ok(_) => "已刪除，但有檔案正被其他程式使用；解鎖期間會自動再清",
        };
        match self.desk.deleted() {
            Ok(pasts) if !pasts.rows.is_empty() => {
                self.show_past(Ok(pasts), "已刪除的筆記".into(), "", now);
            }
            _ => self.come_back(now),
        }
        self.toast.show(words, None, now);
    }

    /// Goes from older versions back to the note.
    fn come_back(&mut self, now: Instant) {
        let of = self.past.close().and_then(|pasts| pasts.of);
        self.close_page();
        if let Some(id) = of {
            self.open(id, now);
            self.focus(Stop::Note);
        } else {
            self.focus(Stop::List);
        }
    }

    /// Makes the note what was typed.
    fn set_kind(&mut self, now: Instant) {
        let line = self.panes.kind.text();
        if !self.leave(now) {
            return;
        }
        match self.desk.set_kind(&line) {
            Ok(()) => {
                self.kind.close();
                self.reload();
                self.listed();
                self.toast.show("已改變筆記種類", Some("復原"), now);
                self.focus(Stop::Note);
            }
            Err(error) => self.kind.hint(explain_kind(&error), true),
        }
    }

    /// Adds the task that was typed.
    fn add(&mut self, now: Instant) {
        let line = self.panes.task[0].text();
        if line.trim().is_empty() || !self.leave(now) {
            return;
        }
        if self.founds() && invited_to(&line).is_some() {
            match self.share_line(Line::Invitation, &line, now) {
                Ok(()) => {
                    self.panes.task[0].set("");
                    self.go_sheet(false, now);
                }
                Err(error) => self.day.hint(explain_share(&error).into(), true),
            }
            return;
        }
        let person = person_line(&line).filter(|_| self.side == Side::Team);
        let person = person.or(self.founds().then_some(&line));
        if let Some(name) = person {
            return self.add_person(name, now);
        }
        if let Some(draft) = self.typed_draft(&line) {
            self.panes.task[0].set("");
            return self.draft(draft, now);
        }
        match self.desk.add_task(self.home(), &line) {
            Ok(at) => {
                self.panes.task[0].set("");
                self.changed(at);
                let words = match self.day.select(at) {
                    true => "已新增工作",
                    false => {
                        "已新增工作，但這一頁目前沒有列出它：可能日期還沒到，或收合在某個標題下"
                    }
                };
                self.toast.show(words, Some("復原"), now);
            }
            Err(error) => self.day.hint(explain_day(&error), true),
        }
    }

    /// Shows a stored note again after something was done to it outside the editor.
    fn changed(&mut self, at: Source) {
        if self.desk.open_note() == Some(at.note) {
            self.reload();
            window::go_to(at.line);
        }
        self.listed();
    }

    /// Shows the open note again as it is stored now.
    fn reload(&mut self) {
        let open = self.desk.open_note();
        if let Some(note) = open.and_then(|id| self.desk.vaults().note(id)) {
            let (title, text) = (note.title.clone(), note.text.clone());
            self.show(title, text);
        }
    }

    /// Follows a character typed while the window itself has the keyboard: on a task
    /// it begins the words for it. True if it was used.
    pub fn typed(&mut self, unit: u16) -> bool {
        let used = unit > 0x20 && self.stop() == Some(Stop::Tasks) && self.day.task().is_some();
        if used {
            self.focus(Stop::Say);
            self.panes.task[1].type_unit(unit);
        }
        used
    }

    fn rows(&self) -> Rows<'_> {
        let open = self.desk.open_note();
        let begun = open.filter(|&id| self.desk.vaults().object(id).is_none());
        Rows {
            desk: &self.desk,
            begun: begun.map(|id| (id, self.title.as_str())),
        }
    }

    /// Follows changed rows, with the open note selected if it is among them.
    fn listed(&mut self) {
        let mut list = std::mem::replace(&mut self.list, List::new(""));
        let rows = self.rows();
        list.update(&rows);
        if let Some(at) = self.desk.open_note().and_then(|id| rows.place(id)) {
            if list.selected() != Some(at) {
                list.select(at, &rows);
            }
        }
        self.list = list;
        let shared = self.desk.home() == Some(Home::Team);
        self.kind.tell(self.desk.kind_line(), shared);
        let locked = self.locked();
        self.delete.disabled = locked;
        self.kind.button.disabled = locked;
        self.panes.title.lock(locked);
        if self.sheet.is_open() {
            self.sheet.show(self.sheet_page());
        }
        self.show_tasks();
        self.show_related();
        self.shown_on = self.desk.today();
    }

    fn with_list<R>(&mut self, f: impl FnOnce(&mut List, &Rows<'_>) -> R) -> R {
        let mut list = std::mem::replace(&mut self.list, List::new(""));
        let result = f(&mut list, &self.rows());
        self.list = list;
        result
    }

    /// Takes note of what was typed since the last time.
    pub fn sync(&mut self, now: Instant) {
        let (version, asked) =
            window::with_view(|view| (view.version, view.asked.take())).unwrap_or_default();
        if version != self.version {
            self.version = version;
            self.desk.touched(now);
            let begins = window::with_view(|view| !view.composing() && view.begins_link());
            if begins == Some(true) && !self.relate.is_open() && self.stop() == Some(Stop::Note) {
                self.open_relate(false);
            }
        }
        let title = self.panes.title.text();
        if *title != self.title {
            self.title = title.to_string();
            self.desk.touched(now);
        }
        let words = self.panes.search.text();
        if *words != self.words {
            self.words = words.to_string();
            self.desk.look_for(&self.words);
            self.empties();
            self.listed();
        }
        if let Some(line) = self.day.typed() {
            let hint = match line.trim() {
                "" => Ok(String::new()),
                line => {
                    let line = line.to_string();
                    self.preview(&line)
                }
            };
            match hint {
                Ok(words) => self.day.hint(words, false),
                Err(error) => self.day.hint(explain_day(&error), true),
            }
        }
        if let Some(line) = self.kind.typed() {
            match self.desk.preview_kind(line) {
                Ok(words) if words == line.trim() => self.kind.hint(String::new(), false),
                Ok(words) => self.kind.hint(format!("Enter 設為：{words}"), false),
                Err(error) => self.kind.hint(explain_kind(&error), true),
            }
        }
        if self.relate.typed().is_some() {
            self.show_related();
        }
        if let Some((line, text)) = self.sheet.typed() {
            let hint = match text.trim() {
                "" => Ok(String::new()),
                text => self.desk.preview_share(line, text),
            };
            match hint {
                Ok(words) => self.sheet.hint(words, false),
                Err(error) => self.sheet.hint(explain_share(&error).into(), true),
            }
        }
        if let Some(id) = asked.map(|id| self.desk.vaults().follow(id)) {
            if self.desk.file(id).is_some() {
                self.ask_file(id);
            } else if self.desk.vaults().note(id).is_some() {
                self.open(id, now);
            } else {
                self.toast
                    .show("找不到這則筆記或檔案，可能已經刪除", None, now);
            }
        }
    }

    /// Stores the open note as it is now. False if that failed.
    fn save(&mut self, now: Instant) -> bool {
        if self.fixed.is_some() || !self.desk.unsaved() {
            return true;
        }
        let text = window::with_view(|view| view.editor.text().to_string());
        let Some(text) = text else {
            return false;
        };
        match self.desk.save(&self.title, &text, now) {
            Ok(()) => {
                self.trouble = None;
                self.listed();
                true
            }
            Err(error) => {
                self.trouble = Some(explain(&error));
                false
            }
        }
    }

    /// Takes in what is being composed and stores the note, before something else
    /// is shown. False if it could not be stored; then it has to stay.
    pub fn leave(&mut self, now: Instant) -> bool {
        if self.panes.title.focused() {
            // An input method gives its text to the control when it loses the focus.
            // SAFETY: a window of this thread.
            let _ = unsafe { SetFocus(Some(self.panes.main)) };
        }
        window::finish(self.panes.note);
        self.sync(now);
        self.save(now)
    }

    /// Does what is due, and tells when to come back.
    pub fn tick(&mut self, now: Instant) {
        self.toast.tick(now);
        if self.shown_on != self.desk.today() {
            self.listed();
        }
        if self.desk.due().is_some_and(|due| due <= now) {
            // Half a word would take the place of what was there before it.
            if window::with_view(|view| view.composing()).unwrap_or(true) {
                self.desk.put_off(now);
            } else {
                self.save(now);
            }
        }
        if self.desk.mark_due().is_some_and(|due| due <= now) {
            self.mark(now);
        }
        self.unpack(now);
    }

    /// The next time [`Work::tick`] has something to do.
    pub fn wake(&self, now: Instant) -> Option<Instant> {
        let held = self.brought.is_some().then(|| now + HELD);
        let times = [
            self.toast.wake(now),
            self.desk.due(),
            self.desk.mark_due(),
            held,
        ];
        times.into_iter().flatten().min()
    }

    /// Notes outside the vault how far it is. Without that an older copy put in its
    /// place would not be noticed, but nothing is lost, so a failure is tried again.
    pub fn mark(&mut self, now: Instant) {
        if self.fixed.is_none() {
            let _ = self.desk.mark(now);
        }
    }

    /// Opens a note, once the one before is stored.
    fn open(&mut self, id: Id, now: Instant) {
        if self.desk.open_note() == Some(id) {
            return;
        }
        if !self.leave(now) {
            // The list goes back to the note that has to stay.
            return self.listed();
        }
        let Some(note) = self.desk.open(id) else {
            return;
        };
        let (title, text) = (note.title.clone(), note.text.clone());
        self.show(title, text);
        if self.desk.open_note().is_none() {
            self.toast.show("這則筆記無法顯示，沒有更動", None, now);
        }
    }

    /// Shows the open note, or closes it if that fails: what is on the screen would be
    /// stored in its place.
    fn show(&mut self, title: String, text: String) {
        self.toast.unask();
        let names = self.desk.names().clone();
        if !window::replace(text, names, self.locked()) {
            fast_log::error("Show", "Replace");
            self.desk.abandon();
            self.close_page();
            return self.listed();
        }
        self.panes.title.set(&title);
        self.sheet.close();
        self.past.close();
        self.kind.close();
        self.relate.close();
        // As the control has it, which may shorten it, so that this is no change.
        self.title = self.panes.title.text().to_string();
        self.version = window::with_view(|view| view.version).unwrap_or_default();
        self.trouble = None;
        self.listed();
    }

    fn close_page(&mut self) {
        self.sheet.close();
        self.empty_page();
    }

    /// Shows no note. The page about sharing stays.
    fn empty_page(&mut self) {
        self.toast.unask();
        window::replace(String::new(), Names::default(), true);
        self.panes.title.set("");
        self.past.close();
        self.kind.close();
        self.relate.close();
        self.title.clear();
        self.version = window::with_view(|view| view.version).unwrap_or_default();
        self.trouble = None;
    }

    /// Begins a new note.
    pub fn begin(&mut self, now: Instant) {
        if self.fixed.is_some() || !self.leave(now) {
            return;
        }
        let home = match self.desk.has_team() {
            true => self.home(),
            false => Home::Mine,
        };
        match self.desk.begin(home) {
            Ok(_) => {
                self.turn(Side::Notes);
                self.show(String::new(), String::new());
                self.focus(Stop::Title);
            }
            Err(error) => self.toast.show(explain_store(error.kind), None, now),
        }
    }

    /// Writes a report of the team as a note of one's own and opens it.
    fn draft(&mut self, draft: Draft, now: Instant) {
        if !self.leave(now) {
            return;
        }
        match self.desk.draft(draft) {
            Ok((id, new)) => {
                self.open(id, now);
                self.listed();
                let words = match new {
                    true => "草稿放在您的個人筆記，改好後可以匯出",
                    false => "這份草稿已經有了；要重新產生，請先刪除它",
                };
                self.toast.show(words, None, now);
                self.focus(Stop::Note);
            }
            Err(error) => self.toast.show(explain(&error), None, now),
        }
    }

    /// Tells the user something.
    pub fn say(&mut self, words: &str, now: Instant) {
        self.toast.show(words, None, now);
    }

    /// What is said and where, for tests.
    #[cfg(feature = "test-hooks")]
    #[allow(clippy::type_complexity)]
    pub fn noticed(&self) -> Option<(Option<String>, String, bool, [Rect; 3], f32)> {
        let (toast, long) = self.toast.shown();
        let (words, secret, at, needed) = long.unwrap_or(("", false, Rect::default(), 0.0));
        let places = [at, self.told_at, self.left];
        let toast = toast.map(str::to_string);
        Some((toast, words.to_string(), secret, places, needed))
    }

    /// The words under the older versions, where they are, as left, top, width and
    /// height, and how high all of them are; for tests.
    #[cfg(feature = "test-hooks")]
    pub fn past_note(&self) -> (String, [f32; 4], f32) {
        let (words, at, needed) = self.past.noted();
        (words.to_string(), [at.x, at.y, at.w, at.h], needed)
    }

    /// Stores the open note and has the window ask where to put it as a file.
    pub fn ask_export(&mut self, now: Instant) {
        if self.desk.open_note().is_none() {
            return;
        }
        // A new note is stored first, as it is the stored one that is written.
        if !self.leave(now) {
            let why = self.trouble.unwrap_or_default();
            let words = format!("沒有匯出，這則筆記還沒存檔。{why}");
            self.toast.show(&words, None, now);
        } else if self.to_export().is_some() {
            self.ask_place(Dialog::Note);
        } else {
            self.toast
                .show("這則筆記還是空的，寫一點內容再匯出", None, now);
        }
    }

    /// The same for the table of tasks, or for all listed notes.
    fn ask_table(&mut self, now: Instant) {
        if self.leave(now) {
            self.ask_place(match self.side {
                Side::Notes => Dialog::Notes,
                _ => Dialog::Table,
            });
        }
    }

    /// Has the window ask for files with notes.
    fn ask_import(&mut self, now: Instant) {
        if self.leave(now) {
            self.ask_place(Dialog::Import);
        }
    }

    /// Whether notes can be brought in; if so, says that they are being read.
    pub fn brings_in(&mut self, first: &Path, more: bool, now: Instant) -> bool {
        let name = first.file_name().unwrap_or_default().to_string_lossy();
        let words = match (self.fixed, more) {
            (Some(why), _) => why.into(),
            (None, false) => format!("正在讀取「{name}」…"),
            (None, true) => "正在讀取檔案…".into(),
        };
        self.toast.show(&words, None, now);
        self.fixed.is_none()
    }

    /// Brings in the notes of files.
    pub fn bring_in(&mut self, files: Vec<import::Source>, now: Instant) {
        // Why the open note could not be stored is told where it is.
        if self.fixed.is_some() || !self.leave(now) {
            return self.toast.show("沒有匯入：開著的筆記還沒存檔", None, now);
        }
        let report = match self.desk.import(files, &decode) {
            Ok(report) => report,
            Err(error) => return self.toast.show(explain(&error), None, now),
        };
        self.turn(Side::Notes);
        self.listed();
        if let Some(note) = report.note {
            self.open(note, now);
        }
        let known = match report.known {
            0 => String::new(),
            known => format!("，{known} 則已經有"),
        };
        let told = match report.note {
            Some(_) => "，詳見報告",
            None => "",
        };
        let words = format!("匯入了 {} 則{known}{told}", report.added);
        let undo = (report.added > 0).then_some("復原");
        self.toast.show(&words, undo, now);
        self.focus(Stop::List);
    }

    /// Whether a place of the window is on the open note.
    pub fn over_note(&self, x: f32, y: f32) -> bool {
        self.desk.open_note().is_some() && !self.past.is_open() && self.page.contains(x, y)
    }

    /// A pixel on the open note, for tests.
    #[cfg(feature = "test-hooks")]
    pub fn note_place(&self, scale: f32) -> POINT {
        POINT {
            x: ((self.page.x + self.page.w / 2.0) * scale) as i32,
            y: ((self.page.y + self.page.h / 2.0) * scale) as i32,
        }
    }

    /// Whether files can belong to the open note, which it tells; if so, says that they
    /// are being read.
    pub fn takes_in(&mut self, first: &Path, more: bool, now: Instant) -> Option<Id> {
        let note = self.desk.open_note()?;
        if self.fixed.is_none() && !self.desk.takes_files() {
            let words = match self.locked() {
                true => "這則筆記您只能看，不能加入檔案",
                false => "團隊空間開始共用後，才能在團隊筆記加入檔案",
            };
            self.toast.show(words, None, now);
            return None;
        }
        self.brings_in(first, more, now).then_some(note)
    }

    /// Gives these files to the note with this id, and names them where the caret is.
    pub fn take_in(&mut self, note: Id, read: Vec<Picked>, now: Instant) {
        let here = self.desk.open_note() == Some(note) && self.fixed.is_none();
        if !here || !self.leave(now) {
            let words = "沒有加入檔案：那則筆記已經關閉，或還沒存檔";
            return self.toast.show(words, None, now);
        }
        let (mut files, mut failed) = (Vec::new(), Vec::new());
        for Picked { name, bytes } in read {
            match bytes {
                Ok(bytes) => files.push((name, bytes)),
                Err(why) => failed.push(format!("「{}」{why}", clean(&name))),
            }
        }
        let new = match self.desk.attach(&files) {
            Ok(new) => new,
            Err(error) => return self.toast.show(explain(&error), None, now),
        };
        let marks: Vec<String> = new.iter().map(files::mark).collect();
        let named = marks.is_empty() || window::files(&marks.join(" "), marks.len());
        let mut words = match (new.len(), named) {
            (0, _) => "沒有加入檔案".into(),
            (n, true) => format!("加入了 {n} 個檔案，原檔還在原處"),
            (n, false) => format!("加入了 {n} 個檔案，列在「關聯」裡"),
        };
        if let Some(first) = failed.first() {
            words = match failed.len() {
                1 => format!("沒有加入{first}"),
                n => format!("{n} 個沒有加入，例如{first}"),
            };
        }
        self.toast.show(&words, None, now);
        self.sync(now);
        self.listed();
        self.focus(Stop::Note);
    }

    /// Has the window ask where a file of the open note is to go.
    fn ask_file(&mut self, id: Id) {
        self.wanted = Some(id);
        self.ask_place(Dialog::File);
    }

    /// The file that was asked for last, with a name for it on a disk.
    pub fn wanted_file(&mut self) -> Option<(Id, String)> {
        let id = self.wanted.take()?;
        Some((id, files::disk_name(self.desk.file(id)?)))
    }

    /// Writes a file of the open note somewhere.
    pub fn give_out(&mut self, id: Id, path: &Path, now: Instant) {
        if self.desk.awaits_file(id) {
            let words = "這個檔案還沒從共用資料夾送來，請稍後再試";
            return self.toast.show(words, None, now);
        }
        let team = self.desk.home() == Some(Home::Team);
        let words = match self.desk.read_file(id) {
            // Wiped from memory when dropped.
            Ok(bytes) => {
                self.put(path, Some(&bytes), now);
                return;
            }
            Err(error) if team => {
                note("File", error.kind);
                "這個檔案在這台電腦上損壞了，會重新下載"
            }
            Err(error) if error.kind == ErrorKind::NotFound => {
                note("File", error.kind);
                "找不到這個檔案，可能要從備份還原"
            }
            Err(error) if error.kind == ErrorKind::Damaged => {
                note("File", error.kind);
                "這個檔案損壞了，請從備份還原"
            }
            Err(error) => explain_store(error.kind),
        };
        self.toast.show(words, None, now);
    }

    fn ask_place(&self, what: Dialog) {
        let main = Some(self.panes.main);
        // SAFETY: a window of this thread, and no pointers.
        let _ = unsafe { PostMessageW(main, super::DIALOG, WPARAM(what as usize), LPARAM(0)) };
    }

    /// Writes the tasks of one vault to a file.
    pub fn export_table(&mut self, home: Home, path: &Path, format: TableFormat, now: Instant) {
        let table = self.desk.task_table(home);
        let marked = table.as_ref().is_some_and(|table| {
            let mut cells = table.rows.iter().flatten();
            let risky = |cell: &Cell| matches!(cell, Cell::Text(words) if risky(words));
            format == TableFormat::Csv && cells.any(risky)
        });
        let content = table.map(|table| write_table(table, format));
        if self.put(path, content.as_deref(), now) && marked {
            let words = "已匯出，沒有加密。像公式的文字前面加了單引號";
            self.toast.show(words, None, now);
        }
    }

    /// Writes the listed notes to a file.
    pub fn export_notes(&mut self, path: &Path, format: ArchiveFormat, now: Instant) {
        let Some(archive) = self.desk.archive(format) else {
            let words = "筆記太多，請先用搜尋縮小範圍再匯出";
            return self.toast.show(words, None, now);
        };
        let Archive {
            content,
            sensitive,
            lost,
        } = archive;
        if self.put(path, Some(&content), now) && sensitive + lost > 0 {
            let mut words = String::from("已匯出，沒有加密。");
            if sensitive > 0 {
                words.push_str(&format!("{sensitive} 則敏感筆記沒有匯出。"));
            }
            if lost > 0 {
                words.push_str(&format!("{lost} 個附件太大或讀不出來，沒有匯出"));
            }
            self.toast.show(&words, None, now);
        }
    }

    /// Puts what is to be written where the user said, and tells how that went.
    fn put(&mut self, path: &Path, content: Option<&[u8]>, now: Instant) -> bool {
        let name = new_id(&mut SystemRng);
        if let Err(error) = &name {
            note("Export", error.kind);
        }
        if content.is_none() {
            fast_log::error("Export", "NoContent");
        }
        let stored = content.zip(name.ok()).map(|(c, name)| store(path, c, name));
        let done = matches!(stored, Some(Ok(())));
        let words = match done {
            true => "已匯出，檔案沒有加密",
            false => "沒有匯出。請換一個資料夾，或先關閉同名的檔案",
        };
        self.toast.show(words, None, now);
        done
    }

    /// The open note, if it is stored, with a name for its file.
    pub fn to_export(&self) -> Option<(Id, String)> {
        let id = self.desk.open_note()?;
        let note = self.desk.vaults().note(id)?;
        Some((id, file_name(&title_of(note))))
    }

    /// Writes a note to a file.
    pub fn export(&mut self, id: Id, path: &Path, choice: Choice, now: Instant) {
        if choice.simplified && simplified("國") != "国" {
            fast_log::error("Export", "Simplified");
            let words = "這台電腦無法轉成簡體字，沒有匯出";
            return self.toast.show(words, None, now);
        }
        let manner = Manner {
            format: choice.format,
            words: match choice.simplified {
                true => &simplified,
                false => &str::to_string,
            },
            simplified: choice.simplified,
        };
        let note = self.desk.vaults().note(id);
        let names = &self.desk.names_for_files();
        let day = template_day(choice.template.as_deref(), self.desk.today());
        let template = match day {
            Ok(template) => template,
            Err(words) => return self.toast.show(words, None, now),
        };
        let content = match note.zip(template) {
            Some((note, (template, day))) => {
                let content = read_template(template);
                match content.and_then(|content| fill(note, names, manner, &content, day)) {
                    Ok(content) => Some(content),
                    Err(error) => {
                        return self.toast.show(&explain_template(&error), None, now);
                    }
                }
            }
            None => note.and_then(|note| export(note, names, manner)),
        };
        self.put(path, content.as_deref(), now);
    }

    fn remove(&mut self, now: Instant) {
        let Some(id) = self.desk.open_note().filter(|_| self.fixed.is_none()) else {
            return;
        };
        if self.desk.keeps(id) {
            let words = "同事的筆記不能刪除，工作與紀錄都靠它認人";
            return self.toast.show(words, None, now);
        }
        // Stored first, so that bringing it back brings back all of it. A note that
        // cannot be stored can still be deleted, but what would be lost is told first.
        let asked = self.toast.asked(UNSTORED, now);
        if !self.leave(now) && !self.sure.again(id, now, asked) {
            return self.toast.ask(UNSTORED, now);
        }
        let at = self.rows().place(id).unwrap_or(0);
        let stored = self.desk.vaults().object(id).is_some();
        match self.desk.delete(id) {
            Ok(()) => {
                self.close_page();
                if let Some(next) = self
                    .desk
                    .at(at)
                    .or_else(|| self.desk.at(at.checked_sub(1)?))
                {
                    self.open(next, now);
                }
                self.listed();
                if stored {
                    self.toast.show("已刪除筆記", Some("復原"), now);
                }
                self.focus(Stop::List);
            }
            Err(error) => self.trouble = Some(explain(&error)),
        }
    }

    fn restore(&mut self, now: Instant) {
        if !self.leave(now) {
            return;
        }
        match self.desk.undo() {
            Ok(Some(id)) if self.desk.vaults().note(id).is_none() => {
                if self.desk.open_note().is_none() {
                    self.close_page();
                }
            }
            Ok(Some(id)) if self.desk.open_note() == Some(id) => {
                let line = window::with_view(|view| view.caret_line()).unwrap_or(0);
                self.changed(Source {
                    note: id,
                    line,
                    anchor: None,
                });
            }
            Ok(Some(id)) => self.open(id, now),
            Ok(None) => self.toast.show("筆記後來又改過，不能復原這一步", None, now),
            Err(error) => self.toast.show(explain(&error), None, now),
        }
        self.listed();
    }

    /// How many notes are stored, for tests.
    #[cfg(feature = "test-hooks")]
    pub fn stored(&self) -> usize {
        self.desk.library().objects().count()
    }

    /// See [`super::backing`].
    #[cfg(feature = "test-hooks")]
    pub fn backing(&self) -> Page {
        self.desk.backup_page(&self.place)
    }

    /// See [`super::sharing`].
    #[cfg(feature = "test-hooks")]
    pub fn sharing(&self) -> (Standing, Page, usize) {
        let undecided = self.desk.undecided().len();
        (self.desk.standing(), self.desk.share_page(), undecided)
    }

    /// Which part has the keyboard.
    fn stop(&self) -> Option<Stop> {
        // SAFETY: no pointers.
        let focus = unsafe { GetFocus() };
        if focus == self.panes.note {
            return Some(Stop::Note);
        }
        if self.panes.search.focused() {
            return Some(Stop::Search);
        }
        if self.panes.title.focused() {
            return Some(Stop::Title);
        }
        if self.panes.task[0].focused() {
            return Some(Stop::Add);
        }
        if self.panes.task[1].focused() {
            return Some(Stop::Say);
        }
        if self.panes.kind.focused() {
            return Some(Stop::KindLine);
        }
        if self.panes.relate.focused() {
            return Some(Stop::RelateLine);
        }
        if self.panes.share.focused() {
            return Some(Stop::ShareLine);
        }
        let on = |f: Focus| f != Focus::None;
        let tab = self.tabs.iter().position(|tab| on(tab.focus));
        let board = self.boards.iter().position(|tab| on(tab.focus));
        let draft = self.drafts.iter().position(|tab| on(tab.focus));
        let tabs = tab.map(Stop::Tab).or(board.map(Stop::Board));
        if let Some(stop) = tabs.or(draft.map(Stop::Draft)) {
            return Some(stop);
        }
        let parts = [
            (on(self.day.list.focus), Stop::Tasks),
            (on(self.day.finish.focus), Stop::Finish),
            (on(self.day.wait.focus), Stop::Wait),
            (on(self.day.postpone.focus), Stop::Postpone),
            (on(self.new.focus), Stop::New),
            (on(self.list.focus), Stop::List),
            (on(self.gone.focus), Stop::Gone),
            (on(self.lock.focus), Stop::Lock),
            (on(self.sheet.button.focus), Stop::Share),
            (on(self.sheet.pick.focus), Stop::SharePick),
            (on(self.sheet.list.focus), Stop::ShareRows),
            (on(self.sheet.agree.focus), Stop::ShareAgree),
            (on(self.sheet.take_back.focus), Stop::ShareTakeBack),
            (on(self.sheet.back.focus), Stop::ShareBack),
            (on(self.past.list.focus), Stop::Past),
            (on(self.past.take.focus), Stop::Take),
            (on(self.past.wipe.focus), Stop::Wipe),
            (on(self.past.back.focus), Stop::Back),
            (on(self.choose.focus), Stop::Choose),
            (on(self.relate.past.focus), Stop::Older),
            (on(self.kind.button.focus), Stop::Kind),
            (on(self.relate.button.focus), Stop::Relate),
            (on(self.relate.merge.focus), Stop::Merge),
            (on(self.relate.list.focus), Stop::Related),
            (on(self.table.focus), Stop::Table),
            (on(self.import.focus), Stop::Import),
            (on(self.export.focus), Stop::Export),
            (on(self.delete.focus), Stop::Delete),
        ];
        parts.iter().find(|part| part.0).map(|part| part.1)
    }

    fn focus(&mut self, stop: Stop) {
        self.focus_as(stop, Focus::Keyboard);
    }

    fn focus_as(&mut self, stop: Stop, how: Focus) {
        let of = |at: Stop| if at == stop { how } else { Focus::None };
        for (at, tab) in self.tabs.iter_mut().enumerate() {
            tab.focus = of(Stop::Tab(at));
        }
        for (at, tab) in self.boards.iter_mut().enumerate() {
            tab.focus = of(Stop::Board(at));
        }
        for (at, tab) in self.drafts.iter_mut().enumerate() {
            tab.focus = of(Stop::Draft(at));
        }
        self.day.list.focus = of(Stop::Tasks);
        self.day.finish.focus = of(Stop::Finish);
        self.day.wait.focus = of(Stop::Wait);
        self.day.postpone.focus = of(Stop::Postpone);
        self.new.focus = of(Stop::New);
        self.list.focus = of(Stop::List);
        self.gone.focus = of(Stop::Gone);
        self.lock.focus = of(Stop::Lock);
        self.sheet.button.focus = of(Stop::Share);
        self.sheet.pick.focus = of(Stop::SharePick);
        self.sheet.list.focus = of(Stop::ShareRows);
        self.sheet.agree.focus = of(Stop::ShareAgree);
        self.sheet.take_back.focus = of(Stop::ShareTakeBack);
        self.sheet.back.focus = of(Stop::ShareBack);
        self.past.list.focus = of(Stop::Past);
        self.past.take.focus = of(Stop::Take);
        self.past.wipe.focus = of(Stop::Wipe);
        self.past.back.focus = of(Stop::Back);
        self.choose.focus = of(Stop::Choose);
        self.relate.past.focus = of(Stop::Older);
        self.table.focus = of(Stop::Table);
        self.import.focus = of(Stop::Import);
        self.export.focus = of(Stop::Export);
        self.delete.focus = of(Stop::Delete);
        self.kind.button.focus = of(Stop::Kind);
        self.relate.button.focus = of(Stop::Relate);
        self.relate.merge.focus = of(Stop::Merge);
        self.relate.list.focus = of(Stop::Related);
        match stop {
            Stop::Search => self.panes.search.focus(),
            Stop::Title => self.panes.title.focus(),
            Stop::Add => self.panes.task[0].focus(),
            Stop::Say => self.panes.task[1].focus(),
            Stop::KindLine => self.panes.kind.focus(),
            Stop::RelateLine => self.panes.relate.focus(),
            Stop::ShareLine => self.panes.share.focus(),
            _ => {
                let to = match stop {
                    Stop::Note => self.panes.note,
                    _ => self.panes.main,
                };
                // SAFETY: a window of this thread.
                let _ = unsafe { SetFocus(Some(to)) };
            }
        }
    }

    /// The drafts that the shown page offers, by their places in [`Draft::NEAR`].
    fn offered(&self) -> Range<usize> {
        let team = self.side == Side::Team && !self.founds() && self.fixed.is_none();
        match self.board {
            Board::Week if team => 0..4,
            Board::Plan if team && self.desk.in_team() => 4..6,
            _ => 0..0,
        }
    }

    /// Which draft was asked for.
    fn drafted(&mut self, event: &Event) -> Option<Draft> {
        let offered = self.offered();
        let first = offered.start;
        let buttons = self.drafts.get_mut(offered)?;
        let at = pressed(buttons, event)?;
        Draft::near(first + at, self.desk.today()?)
    }

    fn usable(&self, stop: Stop) -> bool {
        let (day, notes) = (self.side != Side::Notes, self.side == Side::Notes);
        let team = self.side == Side::Team && self.desk.in_team();
        match stop {
            Stop::Tab(_) => true,
            Stop::Board(_) => team,
            Stop::Draft(at) => self.offered().contains(&at),
            Stop::Table => match self.side {
                Side::Day => true,
                Side::Team => team && self.board == Board::Overview,
                Side::Notes => self.desk.total() > 0,
            },
            Stop::Import => notes && self.fixed.is_none(),
            Stop::Export => self.desk.open_note().is_some(),
            Stop::Add => day && self.day.adds(),
            Stop::Tasks => day,
            Stop::Say | Stop::Finish | Stop::Wait | Stop::Postpone => {
                day && self.day.task().is_some()
            }
            Stop::New => (notes || team && self.desk.writes_team()) && !self.new.disabled,
            Stop::Delete => !self.delete.disabled && self.desk.open_note().is_some(),
            Stop::Kind => !self.kind.button.disabled && self.desk.open_note().is_some(),
            Stop::KindLine => self.kind.is_open(),
            Stop::RelateLine | Stop::Older | Stop::Merge | Stop::Related => self.relate.is_open(),
            Stop::Share => match self.side {
                Side::Day => true,
                Side::Team => self.fixed.is_none(),
                Side::Notes => false,
            },
            Stop::ShareLine => self.sheet.line().is_some(),
            Stop::SharePick => self.sheet.picks(),
            Stop::ShareRows => self.sheet.has_rows(),
            Stop::ShareAgree => self.sheet.agrees(),
            Stop::ShareTakeBack => self.sheet.takes_back(),
            Stop::ShareBack => self.sheet.is_open(),
            Stop::Past | Stop::Back => self.past.is_open(),
            Stop::Choose => self.desk.is_undecided() && !self.locked(),
            Stop::Take => self.past.is_open() && self.fixed.is_none(),
            Stop::Wipe => self.past.may_wipe() && self.fixed.is_none(),
            Stop::Note => self.past.is_open() || self.desk.open_note().is_some(),
            Stop::Title | Stop::Relate => self.desk.open_note().is_some(),
            Stop::Search | Stop::List | Stop::Gone => notes,
            Stop::Lock => true,
        }
    }

    /// Places everything, the controls and the note included.
    pub fn layout(&mut self, bounds: Rect, scale: f32, m: &Renderer) {
        let wide = (bounds.w * 0.32).clamp(200.0, 320.0).min(bounds.w).floor();
        let pad = 2.0 * GAP;
        self.left = Rect::new(0.0, 0.0, wide, bounds.h);
        row(&mut self.tabs, pad, pad, wide - 2.0 * pad);
        let under = CONTROL + 2.0 * pad;
        let room = (wide - CONTROL - 3.0 * pad).max(1.0);
        row(&mut self.boards, pad, under, room);
        self.search.focused = self.panes.search.focused();
        self.search.filled = !self.words.is_empty();
        if self.search.filled != self.search.button.is_some() {
            let clear = || Button::icon_only(Icon::Close, "清除搜尋");
            self.search.button = self.search.filled.then(clear);
        }
        self.search.place(pad, under, room, m);
        self.new.rect = Rect::new(room + 2.0 * pad, under, CONTROL, CONTROL);
        let foot = bounds.h - CONTROL - pad;
        let w = self.lock.width(m);
        self.lock.rect = Rect::new(wide - w - pad, foot, w, CONTROL);
        let w = self.gone.width(m);
        self.gone.rect = Rect::new(self.lock.rect.x - pad - w, foot, w, CONTROL);
        let w = self.sheet.button.width(m);
        self.sheet.button.rect = Rect::new(self.lock.rect.x - pad - w, foot, w, CONTROL);
        let page = Rect::new(0.0, under, wide, (foot - pad - under).max(0.0));
        let top = under + CONTROL + pad;
        let mut end = foot - pad;
        let (table, import) = (self.usable(Stop::Table), self.usable(Stop::Import));
        if self.side == Side::Notes && (table || import) {
            end -= CONTROL + pad;
            let at = foot - pad - CONTROL;
            let mut w = wide - 2.0 * pad;
            if import {
                let own = if table { self.import.width(m) } else { w };
                self.import.rect = Rect::new(pad + w - own, at, own, CONTROL);
                w -= own + pad;
            }
            self.table.rect = Rect::new(pad, at, w.max(1.0), CONTROL);
            self.table.label = match self.desk.looking() {
                true => format!("匯出找到的 {} 則", self.desk.total()),
                false => format!("匯出全部 {} 則", self.desk.total()),
            };
        } else {
            self.table.label = "匯出工作總表".into();
        }
        let list = Rect::new(0.0, top, wide - 1.0, (end - top).max(0.0));
        self.list.set_rect(list);
        self.strip = Rect::new(wide, 0.0, (bounds.w - wide).max(0.0), STRIP);
        let side = self.strip.right() - CONTROL - pad;
        self.delete.rect = Rect::new(side, (STRIP - CONTROL) / 2.0, CONTROL, CONTROL);
        let w = self.export.width(m);
        let side = side - pad - w;
        self.export.rect = Rect::new(side, self.delete.rect.y, w, CONTROL);
        let line = Font::Title.line();
        let left = wide + 6.0 * GAP;
        let most = (self.strip.w * 0.45).max(1.0);
        let start = self
            .kind
            .place_button(side - pad, self.delete.rect.y, most, m);
        let start = self.relate.place_button(start - pad, self.delete.rect.y, m);
        let title = Rect::new(
            left,
            (STRIP - line) / 2.0,
            (start - left - pad).max(1.0),
            line,
        );
        let w = (self.strip.right() - left - pad).max(1.0);
        self.kind_high = self.kind.place(left, STRIP + 1.0, w, scale, m)
            + self.relate.place(left, STRIP + 1.0, w, scale, m);
        if self.past.is_open() {
            self.past.take.disabled = self.fixed.is_some();
            self.past.wipe.disabled = self.fixed.is_some();
            self.kind_high = self.past.place(self.strip, left, m);
        }
        if self.usable(Stop::Choose) {
            let w = self.choose.width(m);
            let y = self.strip.bottom() + 1.0 + self.kind_high + GAP;
            self.choose.rect = Rect::new(self.strip.right() - pad - w, y, w, CONTROL);
        }
        self.sheet.place(self.strip, bounds.h, left, scale, m);
        let open = self.desk.open_note().is_some();
        let said = self.said().map(|(words, _)| words);
        // The line under the title is as high as its words, so that none are cut off, but
        // they take no more than half of what is left, so that the note can still be
        // written in. Without a note there is nothing to leave room for.
        let above = STRIP + 1.0 + self.kind_high;
        let half = ((bounds.h - above) / 2.0).floor() + 2.0 * said_edge();
        let high = |words: &str, w: f32, most: f32| {
            let needed = m.measure(words, Font::Body, Some(w)).1.ceil() + 2.0 * said_edge();
            (needed, needed.min(most).max(CONTROL))
        };
        let mut needed = 0.0;
        let told = match &said {
            Some(words) if open => {
                let mut at = self.said_at();
                (needed, at.h) = high(words, at.w, half);
                self.told_at = at;
                match self.usable(Stop::Choose) {
                    true => at.h + 2.0 * GAP,
                    false => at.h,
                }
            }
            Some(_) => CONTROL,
            None => 0.0,
        };
        let under = above + told;
        self.page = Rect::new(wide, under, self.strip.w, (bounds.h - under).max(0.0));
        if !open {
            // In the middle of where a note would be.
            let w = (self.page.w - 8.0 * GAP).max(1.0);
            let mut h = CONTROL;
            if let Some(words) = &said {
                (needed, h) = high(words, w, self.page.h);
            }
            let y = (self.page.bottom() * 0.4).floor();
            let y = y.min(self.page.bottom() - h).max(self.page.y);
            self.told_at = Rect::new(self.page.x + 4.0 * GAP, y, w, h);
        }
        #[cfg(feature = "test-hooks")]
        {
            self.told_needed = needed;
        }
        #[cfg(not(feature = "test-hooks"))]
        let _ = needed;
        let search = self.side == Side::Notes && self.search.editing();
        let search = search.then(|| self.search.edit_rect());
        self.panes.search.place(search, scale);
        match self.side {
            Side::Team if !self.usable(Stop::Board(0)) => self.day.layout(page, scale, m),
            Side::Day | Side::Team => {
                // That of the team is under the row with its pages.
                let top = if self.side == Side::Day { page.y } else { top };
                let mut end = page.bottom();
                // What is at the end keeps its distance from the line below.
                let offered = self.offered();
                if !offered.is_empty() || self.usable(Stop::Table) {
                    end = foot - pad;
                }
                if let Some(buttons) = self.drafts.get_mut(offered).filter(|b| !b.is_empty()) {
                    let at = end - CONTROL;
                    let words = m.measure(DRAFTS, Font::Body, None).0.ceil();
                    self.drafts_at = Rect::new(pad, at, words, CONTROL);
                    let x = words + 2.0 * pad;
                    row(buttons, x, at, wide - pad - x);
                    end = at - pad;
                }
                if self.usable(Stop::Table) {
                    end -= CONTROL;
                    self.table.rect = Rect::new(pad, end, wide - 2.0 * pad, CONTROL);
                    end -= pad;
                }
                let high = (end - top).max(0.0);
                self.day.layout(Rect::new(0.0, top, wide, high), scale, m);
            }
            Side::Notes => self.day.hide(),
        }
        // Over the list, so that nothing to click is under it.
        let list = match self.side {
            Side::Day | Side::Team => self.day.list.rect(),
            Side::Notes => list,
        };
        self.toast.place(list, self.left, m);
        self.panes.title.place(open.then_some(title), scale);
        let px = |v: f32| (v * scale).round() as i32;
        let r = self.page;
        // SAFETY: a window of this thread.
        unsafe {
            if self.usable(Stop::Note) {
                let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW;
                let (w, h) = (px(r.w).max(1), px(r.h).max(1));
                let _ = SetWindowPos(self.panes.note, None, px(r.x), px(r.y), w, h, flags);
            } else {
                let _ = ShowWindow(self.panes.note, SW_HIDE);
            }
        }
    }

    /// The line under the title, if there is something to say, and whether it is bad.
    pub fn said(&self) -> Option<(String, bool)> {
        if let Some(words) = self.trouble {
            return Some((words.into(), true));
        }
        let parts = [self.fixed, self.warning.as_deref()];
        let mut words: String = parts.into_iter().flatten().collect();
        if self.fixed.is_none() && self.desk.home() == Some(Home::Team) {
            if self.locked() {
                words.push_str("這則筆記您只能看。");
            }
            if self.desk.is_undecided() {
                words.push_str("有人同時改到同一處，目前先顯示其中一個版本。");
            }
            let troubles = self.desk.troubles();
            if !troubles.is_empty() {
                words.push_str(&troubles.concat());
                return Some((words, true));
            }
        }
        (!words.is_empty()).then_some((words, false))
    }

    /// Where the words of [`Work::said`] are, how high all of them are, and where the
    /// note is, each place as left, top, width and height; for tests.
    #[cfg(feature = "test-hooks")]
    pub fn told_box(&self) -> ([f32; 4], f32, [f32; 4]) {
        let [at, page] = [self.told_at, self.page].map(|r| [r.x, r.y, r.w, r.h]);
        (at, self.told_needed, page)
    }

    /// Where that line begins when a note is open.
    fn said_at(&self) -> Rect {
        let left = self.strip.x + 6.0 * GAP;
        let mut right = self.strip.right() - 2.0 * GAP;
        let mut y = self.strip.bottom() + 1.0 + self.kind_high;
        if self.usable(Stop::Choose) {
            (right, y) = (self.choose.rect.x - 2.0 * GAP, self.choose.rect.y);
        }
        Rect::new(left, y, (right - left).max(1.0), CONTROL)
    }

    /// Draws all but the note.
    pub fn paint(&mut self, p: &mut Painter) {
        let t = p.theme;
        for tab in &self.tabs {
            tab.paint(p);
        }
        if self.usable(Stop::Board(0)) {
            for tab in &self.boards {
                tab.paint(p);
            }
            if self.usable(Stop::New) {
                self.new.paint(p);
            }
        }
        if self.usable(Stop::Share) {
            self.sheet.button.paint(p);
        }
        if self.usable(Stop::Table) {
            self.table.paint(p);
        }
        if self.usable(Stop::Import) {
            self.import.paint(p);
        }
        let offered = self.drafts.get(self.offered()).unwrap_or_default();
        if !offered.is_empty() {
            p.text(Text::new(self.drafts_at, DRAFTS, Font::Body, t.text));
            for button in offered {
                button.paint(p);
            }
        }
        if self.side == Side::Notes {
            self.search.paint(p);
            self.new.paint(p);
            self.with_list(|list, rows| list.paint(p, rows));
        } else {
            self.day.paint(p);
        }
        let count = match (self.words.trim().is_empty(), self.desk.total()) {
            _ if self.side != Side::Notes => self.day.count().to_string(),
            (true, n) => format!("共 {n} 則"),
            (false, n) if n > self.desk.listed() => {
                format!("找到 {n} 則，列出 {}", self.desk.listed())
            }
            (false, n) => format!("找到 {n} 則"),
        };
        let foot = match self.side {
            Side::Notes => self.gone.rect,
            _ if self.usable(Stop::Share) => self.sheet.button.rect,
            _ => self.lock.rect,
        };
        let words = Rect::new(3.0 * GAP, foot.y, (foot.x - 4.0 * GAP).max(1.0), foot.h);
        p.text(Text::new(words, &count, Font::Small, t.text_dim));
        if self.side == Side::Notes {
            self.gone.paint(p);
        }
        self.lock.paint(p);
        p.fill(
            Rect::new(self.left.right() - 1.0, 0.0, 1.0, self.left.h),
            0.0,
            t.line,
        );
        if self.desk.open_note().is_some() {
            p.fill(self.strip, 0.0, t.control);
            p.hairline(self.strip.x, self.strip.bottom(), self.strip.w);
            self.export.paint(p);
            self.delete.paint(p);
            self.kind.paint(p);
            self.relate.paint(p);
            if let Some((words, bad)) = self.said() {
                if self.usable(Stop::Choose) {
                    self.choose.paint(p);
                }
                let color = if bad { t.error } else { t.text_dim };
                p.text(Text::wrapped(
                    inset(self.told_at),
                    &words,
                    Font::Body,
                    color,
                ));
            }
        } else if self.past.is_open() {
            p.fill(self.strip, 0.0, t.control);
            p.hairline(self.strip.x, self.strip.bottom(), self.strip.w);
            self.past.paint(p);
        } else if self.sheet.is_open() {
            p.fill(self.strip, 0.0, t.control);
            p.hairline(self.strip.x, self.strip.bottom(), self.strip.w);
            self.sheet.paint(p);
        } else {
            let place = inset(self.told_at);
            let said = self.said().map(|(words, _)| words);
            let words = said.unwrap_or_else(|| "從左邊選一則筆記，或按 Ctrl+N 寫新的".into());
            p.text(Text::wrapped(place, &words, Font::Body, t.text_dim).centered());
        }
        self.toast.paint(p);
    }

    fn acted(&mut self, action: Option<ListAction>, now: Instant) {
        match action {
            Some(ListAction::Selected(at, _)) => {
                if let Some(id) = self.rows().at(at) {
                    self.open(id, now);
                }
            }
            Some(ListAction::Activated(at, _)) => {
                if let Some(id) = self.rows().at(at) {
                    self.open(id, now);
                    self.focus(Stop::Note);
                }
            }
            Some(ListAction::EmptyAction) => self.begin(now),
            Some(_) | None => {}
        }
    }

    /// Follows the mouse. True if the notes are to be locked.
    pub fn mouse(&mut self, event: &Event, now: Instant) -> bool {
        if self.toast.event(event, now) {
            self.restore(now);
            return false;
        }
        if let Event::Down(x, y) = *event {
            if self.toast.covers(x, y) {
                return false;
            }
            match self.side {
                Side::Day | Side::Team if self.day.list.rect().contains(x, y) => {
                    self.focus_as(Stop::Tasks, Focus::Pointer);
                }
                Side::Notes if self.list.rect().contains(x, y) => {
                    self.focus_as(Stop::List, Focus::Pointer);
                }
                _ => {}
            }
        }
        if let Some(at) = pressed(&mut self.tabs, event) {
            self.turn_to(SIDES[at].0);
            return false;
        }
        if self.usable(Stop::Board(0)) {
            if let Some(at) = pressed(&mut self.boards, event) {
                self.turn_board(at);
                return false;
            }
            if self.usable(Stop::New) && self.new.event(event) {
                self.begin(now);
                return false;
            }
        }
        if self.usable(Stop::Share) && self.sheet.button.event(event) {
            self.turn_sheet(now);
            return false;
        }
        if self.sheet.is_open() {
            if let Some(ask) = self.sheet.event(event) {
                self.share(ask, now);
                return false;
            }
        }
        if self.usable(Stop::Table) && self.table.event(event) {
            self.ask_table(now);
            return false;
        }
        if self.usable(Stop::Import) && self.import.event(event) {
            self.ask_import(now);
            return false;
        }
        if let Some(draft) = self.drafted(event) {
            self.draft(draft, now);
            return false;
        }
        match self.side {
            Side::Day | Side::Team => {
                let wish = self.day.event(event);
                self.wish(wish, now);
            }
            Side::Notes => {
                match self.search.event(event) {
                    Some(FieldAction::Focus) => self.focus(Stop::Search),
                    Some(FieldAction::Button) => self.panes.search.set(""),
                    Some(_) | None => {}
                }
                let action = self.with_list(|list, rows| list.event(event, rows));
                self.acted(action, now);
                if self.new.event(event) {
                    self.begin(now);
                }
                if self.gone.event(event) {
                    self.show_gone(now);
                }
            }
        }
        if self.past.is_open() {
            let ask = self.past.event(event);
            self.ask_past(ask, now);
        }
        if self.desk.open_note().is_some() {
            match self.kind.event(event) {
                Some(Ask::Turn) => self.turn_kind(),
                Some(Ask::Type) => self.focus(Stop::KindLine),
                None => {}
            }
            if let Some(ask) = self.relate.event(event) {
                self.relate(ask, now);
                return false;
            }
            if self.usable(Stop::Choose) && self.choose.event(event) {
                self.show_choices(now);
                return false;
            }
            if self.export.event(event) {
                self.ask_export(now);
            }
            if self.delete.event(event) {
                self.remove(now);
            }
        }
        self.lock.event(event)
    }

    /// The wheel over a point.
    pub fn wheel(&mut self, x: f32, y: f32, notches: f32) {
        let event = Event::Wheel(notches);
        match self.side {
            Side::Day | Side::Team if self.day.list.rect().contains(x, y) => {
                self.day.tasks(&event);
            }
            Side::Notes if self.list.rect().contains(x, y) => {
                self.with_list(|list, rows| list.event(&event, rows));
            }
            _ if self.sheet.is_open() && self.sheet.list.rect().contains(x, y) => {
                self.sheet.rows(&event);
            }
            _ if self.past.is_open() && self.past.list.rect().contains(x, y) => {
                self.past.rows(&event);
            }
            _ if self.relate.is_open() && self.relate.list.rect().contains(x, y) => {
                self.relate.rows_key(&event);
            }
            _ => {}
        }
    }

    /// Follows new settings of the system.
    pub fn settings(&mut self) {
        self.list.wheel = wheel_step();
        self.day.list.wheel = wheel_step();
        self.relate.list.wheel = wheel_step();
        self.past.list.wheel = wheel_step();
        self.sheet.list.wheel = wheel_step();
    }

    /// Goes to the search.
    pub fn look(&mut self) {
        self.turn(Side::Notes);
        self.focus(Stop::Search);
    }

    /// Goes to the line that adds tasks.
    pub fn plan(&mut self) {
        if self.side == Side::Notes {
            self.turn_to(Side::Day);
        }
        if self.usable(Stop::Add) {
            self.focus(Stop::Add);
        }
    }

    /// Stores at once, when asked to.
    pub fn save_now(&mut self, now: Instant) {
        if self.leave(now) && self.fixed.is_none() {
            self.toast.show("已存檔", None, now);
        }
    }

    /// Moves between the list and the note.
    pub fn switch(&mut self) {
        let to = match self.stop() {
            Some(Stop::Note | Stop::Title) if self.side != Side::Notes => Stop::Tasks,
            Some(Stop::Note | Stop::Title) => Stop::List,
            _ if self.usable(Stop::Note) => Stop::Note,
            _ => return,
        };
        self.focus(to);
    }

    /// Deletes, if the list has the keyboard. True if the key was used.
    pub fn delete_key(&mut self, now: Instant) -> bool {
        let here = self.stop() == Some(Stop::List);
        if here {
            let row = self.list.selected().and_then(|at| self.rows().at(at));
            // Another row may be marked than the note that is shown.
            if row == self.desk.open_note() {
                self.remove(now);
            } else {
                self.toast
                    .show("要刪除哪一則，請先按 Enter 打開它，再按 Delete", None, now);
            }
        }
        here
    }

    /// Brings back what was deleted, while the message offers it and no text has
    /// the keyboard. True if the key was used.
    pub fn undo_key(&mut self, now: Instant) -> bool {
        let text = match self.stop() {
            Some(Stop::Note | Stop::Title | Stop::Search) => true,
            // An empty line has nothing of its own to take back.
            Some(Stop::Add) => !self.panes.task[0].text().is_empty(),
            Some(Stop::Say) => !self.panes.task[1].text().is_empty(),
            Some(Stop::KindLine | Stop::RelateLine | Stop::ShareLine) => true,
            _ => false,
        };
        let used = !text && self.toast.take_action();
        if used {
            self.restore(now);
        }
        used
    }

    /// Follows a key. The first part tells whether it was used here, the second
    /// whether the notes are to be locked.
    pub fn key(&mut self, key: Key, shift: bool, now: Instant) -> (bool, bool) {
        let stop = self.stop();
        match (key, stop) {
            // In the text Tab is a character; F6 leaves it.
            (_, Some(Stop::Note)) => (false, false),
            (Key::Tab, _) => {
                let at = stop.and_then(|s| STOPS.iter().position(|x| *x == s));
                let usable = |i: usize| STOPS.get(i).is_some_and(|s| self.usable(*s));
                let next = next_focus(at, STOPS.len(), shift, usable);
                if let Some(next) = next.and_then(|i| STOPS.get(i)) {
                    self.focus(*next);
                }
                (true, false)
            }
            (Key::Down, Some(Stop::Search)) => {
                self.focus(Stop::List);
                (true, false)
            }
            (Key::Enter, Some(Stop::Search)) => {
                if let Some(id) = self.desk.at(0) {
                    self.open(id, now);
                }
                (true, false)
            }
            (Key::Escape, Some(Stop::Search)) => {
                self.panes.search.set("");
                (true, false)
            }
            (Key::Enter | Key::Down, Some(Stop::Title)) => {
                self.focus(Stop::Note);
                (true, false)
            }
            (Key::Enter, Some(Stop::Add)) => {
                self.add(now);
                (true, false)
            }
            (Key::Enter, Some(Stop::Say)) => {
                let words = self.panes.task[1].text();
                let deed = self.day.deed(&words);
                self.act(deed, now);
                (true, false)
            }
            (Key::Enter, Some(Stop::KindLine)) => {
                self.set_kind(now);
                (true, false)
            }
            (Key::Escape, Some(Stop::KindLine)) => {
                self.turn_kind();
                (true, false)
            }
            // With nothing typed, Enter must not at once take off the first tag.
            (Key::Enter | Key::Down, Some(Stop::RelateLine))
                if self.relate.line().trim().is_empty() =>
            {
                self.focus(Stop::Related);
                (true, false)
            }
            (Key::Enter, Some(Stop::RelateLine)) => {
                if let Some(ask) = self.relate.picked() {
                    self.relate(ask, now);
                }
                (true, false)
            }
            (Key::Escape, Some(Stop::Past | Stop::Take | Stop::Wipe | Stop::Back)) => {
                self.come_back(now);
                (true, false)
            }
            (Key::Enter, Some(Stop::Past)) => {
                self.focus(Stop::Take);
                (true, false)
            }
            (_, Some(Stop::Past)) => {
                let ask = self.past.rows(&Event::Key(key));
                self.ask_past(ask, now);
                (true, false)
            }
            (_, Some(Stop::Take)) => {
                let ask = self.past.take.event(&Event::Key(key));
                self.ask_past(ask.then_some(past::Ask::Take), now);
                (true, false)
            }
            (_, Some(Stop::Wipe)) => {
                if self.past.wipe.event(&Event::Key(key)) {
                    let ask = self.past.press_wipe(now);
                    self.ask_past(ask, now);
                }
                (true, false)
            }
            (_, Some(Stop::Back)) => {
                let ask = self.past.back.event(&Event::Key(key));
                self.ask_past(ask.then_some(past::Ask::Leave), now);
                (true, false)
            }
            (_, Some(Stop::Share)) => {
                if self.sheet.button.event(&Event::Key(key)) {
                    self.turn_sheet(now);
                }
                (true, false)
            }
            (Key::Enter, Some(Stop::ShareLine)) => {
                self.enter_share(now);
                (true, false)
            }
            (
                Key::Escape,
                Some(
                    Stop::ShareLine
                    | Stop::SharePick
                    | Stop::ShareRows
                    | Stop::ShareAgree
                    | Stop::ShareTakeBack
                    | Stop::ShareBack,
                ),
            ) => {
                self.shut_sheet();
                (true, false)
            }
            (Key::Enter, Some(Stop::ShareRows)) => {
                let next = [Stop::ShareAgree, Stop::ShareTakeBack];
                if let Some(next) = next.into_iter().find(|stop| self.usable(*stop)) {
                    self.focus(next);
                }
                (true, false)
            }
            (_, Some(Stop::ShareRows)) => {
                self.sheet.rows(&Event::Key(key));
                (true, false)
            }
            (
                _,
                Some(Stop::SharePick | Stop::ShareAgree | Stop::ShareTakeBack | Stop::ShareBack),
            ) => {
                if let Some(ask) = self.sheet.event(&Event::Key(key)) {
                    self.share(ask, now);
                }
                (true, false)
            }
            (_, Some(Stop::Gone)) => {
                if self.gone.event(&Event::Key(key)) {
                    self.show_gone(now);
                }
                (true, false)
            }
            (Key::Escape, Some(Stop::RelateLine | Stop::Older | Stop::Merge | Stop::Related)) => {
                self.turn_relate(now);
                (true, false)
            }
            (Key::Down | Key::Up, Some(Stop::RelateLine)) => {
                self.relate.rows_key(&Event::Key(key));
                (true, false)
            }
            (Key::Escape, Some(Stop::Add)) => {
                self.panes.task[0].set("");
                self.focus(Stop::Tasks);
                (true, false)
            }
            (Key::Escape, Some(Stop::Say)) => {
                self.day.said();
                self.focus(Stop::Tasks);
                (true, false)
            }
            (Key::Down, Some(Stop::Add)) => {
                self.focus(Stop::Tasks);
                (true, false)
            }
            (
                _,
                Some(
                    Stop::Search
                    | Stop::Title
                    | Stop::Add
                    | Stop::Say
                    | Stop::KindLine
                    | Stop::RelateLine
                    | Stop::ShareLine,
                ),
            )
            | (_, None) => (false, false),
            (Key::Escape, _) => {
                self.toast.hide();
                (true, false)
            }
            (Key::Space, Some(Stop::Tasks)) => {
                self.act(Deed::Finish, now);
                (true, false)
            }
            (_, Some(Stop::Tasks)) => {
                let wish = self.day.tasks(&Event::Key(key));
                self.wish(wish, now);
                (true, false)
            }
            (_, Some(Stop::Finish | Stop::Wait | Stop::Postpone)) => {
                let wish = self.day.event(&Event::Key(key));
                self.wish(wish, now);
                (true, false)
            }
            (_, Some(Stop::Tab(_))) => {
                if let Some(at) = pressed(&mut self.tabs, &Event::Key(key)) {
                    self.turn_to(SIDES[at].0);
                }
                (true, false)
            }
            (_, Some(Stop::Board(_))) => {
                if let Some(at) = pressed(&mut self.boards, &Event::Key(key)) {
                    self.turn_board(at);
                }
                (true, false)
            }
            (_, Some(Stop::List)) => {
                let action = self.with_list(|list, rows| list.event(&Event::Key(key), rows));
                self.acted(action, now);
                (true, false)
            }
            (_, Some(Stop::New)) => {
                if self.new.event(&Event::Key(key)) {
                    self.begin(now);
                }
                (true, false)
            }
            (_, Some(Stop::Draft(_))) => {
                if let Some(draft) = self.drafted(&Event::Key(key)) {
                    self.draft(draft, now);
                }
                (true, false)
            }
            (_, Some(Stop::Table)) => {
                if self.table.event(&Event::Key(key)) {
                    self.ask_table(now);
                }
                (true, false)
            }
            (_, Some(Stop::Import)) => {
                if self.import.event(&Event::Key(key)) {
                    self.ask_import(now);
                }
                (true, false)
            }
            (_, Some(Stop::Export)) => {
                if self.export.event(&Event::Key(key)) {
                    self.ask_export(now);
                }
                (true, false)
            }
            (_, Some(Stop::Kind)) => {
                if self.kind.event(&Event::Key(key)).is_some() {
                    self.turn_kind();
                }
                (true, false)
            }
            (_, Some(Stop::Related)) => {
                if let Some(ask) = self.relate.rows_key(&Event::Key(key)) {
                    self.relate(ask, now);
                }
                (true, false)
            }
            (_, Some(Stop::Relate)) => {
                if self.relate.button.event(&Event::Key(key)) {
                    self.turn_relate(now);
                }
                (true, false)
            }
            (_, Some(Stop::Choose)) => {
                if self.choose.event(&Event::Key(key)) {
                    self.show_choices(now);
                }
                (true, false)
            }
            (_, Some(Stop::Older)) => {
                if self.relate.past.event(&Event::Key(key)) {
                    self.look_back(now);
                }
                (true, false)
            }
            (_, Some(Stop::Merge)) => {
                if self.relate.merge.event(&Event::Key(key)) {
                    self.relate(relate::Ask::Merge, now);
                }
                (true, false)
            }
            (_, Some(Stop::Delete)) => {
                if self.delete.event(&Event::Key(key)) {
                    self.remove(now);
                }
                (true, false)
            }
            (_, Some(Stop::Lock)) => (true, self.lock.event(&Event::Key(key))),
        }
    }

    /// What tells whether a password is the one of these notes.
    pub fn header(&self) -> &Header {
        self.desk.library().header()
    }

    /// Stops what a thread does about the backups, and drops what was not begun. Nothing
    /// is begun while the notes are locked.
    pub fn stop_backups(&mut self) {
        self.task = None;
        self.desk.begin_backups();
    }

    /// See [`Desk::backup_stop`].
    #[cfg(feature = "test-hooks")]
    pub fn backup_stop(&self) -> Arc<AtomicBool> {
        self.desk.backup_stop()
    }

    /// Goes on after [`Work::veil`].
    pub fn resume(&mut self, now: Instant) {
        // What a thread did meanwhile was not taken in.
        self.desk.begin_backups();
        self.leave(now);
        if let Some(words) = self.jots() {
            self.listed();
            self.toast.show(&words, None, now);
        }
        self.focus(Stop::Lock);
    }

    /// Takes everything of the notes off the screen, before they are dropped.
    pub fn wipe(&mut self) {
        self.close_page();
        self.day.wipe();
        self.panes.search.set("");
        self.veil();
    }

    /// Takes the notes off the screen, with what is not stored kept in memory.
    pub fn veil(&mut self) {
        self.day.hide();
        self.kind.hide();
        self.relate.hide();
        self.sheet.hide();
        self.panes.search.place(None, 1.0);
        self.panes.title.place(None, 1.0);
        self.toast.hide();
        window::with_view(|view| view.renderer.clear_cache());
        // SAFETY: a window of this thread.
        let _ = unsafe { ShowWindow(self.panes.note, SW_HIDE) };
    }
}
