//! The notes: the list with its search at the left, the open note at the right.

use std::time::Instant;

use fast_ui::d2d::{wheel_step, Renderer};
use fast_ui::icons::Icon;
use fast_ui::input::{Event, Key};
use fast_ui::paint::{Font, Painter, Rect, Text};
use fast_ui::theme::{CONTROL, GAP};
use fast_ui::widgets::{
    next_focus, Button, ButtonKind, Field, FieldAction, Focus, Items, List, ListAction, Row, Toast,
};
use fastnotes_core::id::Id;
use fastnotes_vault::env::{SystemClock, SystemRng};
use fastnotes_vault::real_disk::RealDisk;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, ShowWindow, SWP_NOACTIVATE};
use windows::Win32::UI::WindowsAndMessaging::{SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE};

use super::edits::Edit;
use crate::desk::{explain, explain_store, Desk};
use crate::paragraph::Names;
use crate::place;
use crate::win::window;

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
}

/// What has the keyboard, in the order of Tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    Search,
    New,
    List,
    Lock,
    Title,
    Delete,
    Note,
}

const STOPS: [Stop; 7] = [
    Stop::Search,
    Stop::New,
    Stop::List,
    Stop::Lock,
    Stop::Title,
    Stop::Delete,
    Stop::Note,
];

/// The rows of the list. A note not stored yet is the first one.
struct Rows<'a> {
    desk: &'a Notes,
    begun: Option<(Id, &'a str)>,
}

/// The list knows its rows by a number; ids are random, so half of one is enough.
fn number(id: Id) -> u64 {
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

/// The unlocked notes and how they are shown.
pub struct Work {
    desk: Notes,
    panes: Panes,
    /// Why nothing can be changed, if so.
    fixed: Option<&'static str>,
    /// What went wrong when saving last.
    trouble: Option<&'static str>,
    search: Field,
    list: List,
    new: Button,
    lock: Button,
    delete: Button,
    /// The last of the title, the words and the text that was taken note of.
    title: String,
    words: String,
    version: u64,
    left: Rect,
    strip: Rect,
    page: Rect,
    /// Messages.
    pub toast: Toast,
}

impl Work {
    /// The notes of an unlocked vault, not to be changed before [`Work::start`].
    pub fn new(library: place::Notes, panes: Panes, zone_ms: i64) -> Work {
        let mut search = Field::new("搜尋筆記");
        search.icon = Some(Icon::Search);
        search.button = Some(Button::icon_only(Icon::Close, "清除搜尋"));
        let mut list = List::two_line("沒有筆記");
        list.wheel = wheel_step();
        Work {
            desk: Desk::new(library, SystemClock, SystemRng, zone_ms),
            panes,
            fixed: Some("目前只能看，不能修改。"),
            trouble: None,
            search,
            list,
            new: Button::icon_only(Icon::Plus, "新增筆記"),
            lock: Button::new("鎖定", ButtonKind::Normal),
            delete: Button::icon_only(Icon::Trash, "刪除筆記"),
            title: String::new(),
            words: String::new(),
            version: 0,
            left: Rect::default(),
            strip: Rect::default(),
            page: Rect::default(),
            toast: Toast::default(),
        }
    }

    /// Whether the user has to accept the vault first.
    pub fn needs_confirmation(&self) -> bool {
        self.desk.library().needs_confirmation()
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
        let fixed = self.fixed.is_some();
        self.panes.search.set("");
        self.panes.title.lock(fixed);
        (self.new.disabled, self.delete.disabled) = (fixed, fixed);
        let hint = (!fixed).then_some("新增筆記");
        self.list.set_empty("還沒有任何筆記", hint);
        self.close_page();
        if let Some(first) = self.desk.at(0) {
            self.open(first, now);
        }
        self.listed();
        let lost = self.desk.library().unreadable().len();
        if lost > 0 {
            let words = format!("有 {lost} 筆內容無法讀取，檔案保留著沒有更動");
            self.toast.show(&words, None, now);
        } else if self.desk.library().findings().torn {
            let words = "最後一次修改沒有寫完，殘留的部分已另外保存";
            self.toast.show(words, None, now);
        }
        self.focus(Stop::List);
    }

    fn rows(&self) -> Rows<'_> {
        let open = self.desk.open_note();
        let begun = open.filter(|&id| self.desk.library().object(id).is_none());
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
            self.listed();
        }
        if let Some(id) = asked {
            if self.desk.library().note(id).is_some() {
                self.open(id, now);
            } else {
                self.toast.show("找不到這則筆記，可能已經刪除", None, now);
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
        if self.desk.due().is_some_and(|due| due <= now) {
            self.save(now);
        }
        if self.desk.mark_due().is_some_and(|due| due <= now) {
            self.mark(now);
        }
    }

    /// The next time [`Work::tick`] has something to do.
    pub fn wake(&self, now: Instant) -> Option<Instant> {
        let times = [self.toast.wake(now), self.desk.due(), self.desk.mark_due()];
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
    }

    fn show(&mut self, title: String, text: String) {
        let names = self.desk.names().clone();
        window::replace(text, names, self.fixed.is_some());
        self.panes.title.set(&title);
        // As the control has it, which may shorten it, so that this is no change.
        self.title = self.panes.title.text().to_string();
        self.version = window::with_view(|view| view.version).unwrap_or_default();
        self.trouble = None;
        self.listed();
    }

    fn close_page(&mut self) {
        window::replace(String::new(), Names::default(), true);
        self.panes.title.set("");
        self.title.clear();
        self.version = window::with_view(|view| view.version).unwrap_or_default();
        self.trouble = None;
    }

    /// Begins a new note.
    pub fn begin(&mut self, now: Instant) {
        if self.fixed.is_some() || !self.leave(now) {
            return;
        }
        match self.desk.begin() {
            Ok(_) => {
                self.show(String::new(), String::new());
                self.focus(Stop::Title);
            }
            Err(error) => self.toast.show(explain_store(error.kind), None, now),
        }
    }

    fn remove(&mut self, now: Instant) {
        let Some(id) = self.desk.open_note().filter(|_| self.fixed.is_none()) else {
            return;
        };
        // Stored first, so that bringing it back brings back all of it. A note that
        // cannot be stored can still be deleted.
        let _ = self.leave(now);
        let at = self.rows().place(id).unwrap_or(0);
        let stored = self.desk.library().object(id).is_some();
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
        match self.desk.undelete() {
            Ok(Some(id)) => self.open(id, now),
            Ok(None) => {}
            Err(error) => self.toast.show(explain(&error), None, now),
        }
        self.listed();
    }

    /// How many notes are stored, for tests.
    #[cfg(feature = "test-hooks")]
    pub fn stored(&self) -> usize {
        self.desk.library().objects().count()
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
        let on = |f: Focus| f != Focus::None;
        let parts = [
            (on(self.new.focus), Stop::New),
            (on(self.list.focus), Stop::List),
            (on(self.lock.focus), Stop::Lock),
            (on(self.delete.focus), Stop::Delete),
        ];
        parts.iter().find(|part| part.0).map(|part| part.1)
    }

    fn focus(&mut self, stop: Stop) {
        self.focus_as(stop, Focus::Keyboard);
    }

    fn focus_as(&mut self, stop: Stop, how: Focus) {
        let of = |at: Stop| if at == stop { how } else { Focus::None };
        self.new.focus = of(Stop::New);
        self.list.focus = of(Stop::List);
        self.lock.focus = of(Stop::Lock);
        self.delete.focus = of(Stop::Delete);
        match stop {
            Stop::Search => self.panes.search.focus(),
            Stop::Title => self.panes.title.focus(),
            Stop::Note | Stop::New | Stop::List | Stop::Lock | Stop::Delete => {
                let to = match stop {
                    Stop::Note => self.panes.note,
                    _ => self.panes.main,
                };
                // SAFETY: a window of this thread.
                let _ = unsafe { SetFocus(Some(to)) };
            }
        }
    }

    fn usable(&self, stop: Stop) -> bool {
        match stop {
            Stop::New => !self.new.disabled,
            Stop::Delete => !self.delete.disabled && self.desk.open_note().is_some(),
            Stop::Title | Stop::Note => self.desk.open_note().is_some(),
            Stop::Search | Stop::List | Stop::Lock => true,
        }
    }

    /// Places everything, the controls and the note included.
    pub fn layout(&mut self, bounds: Rect, scale: f32, m: &Renderer) {
        let wide = (bounds.w * 0.32).clamp(200.0, 320.0).min(bounds.w).floor();
        let pad = 2.0 * GAP;
        self.left = Rect::new(0.0, 0.0, wide, bounds.h);
        let room = (wide - CONTROL - 3.0 * pad).max(1.0);
        self.search.focused = self.panes.search.focused();
        self.search.filled = !self.words.is_empty();
        self.search.place(pad, pad, room, m);
        self.new.rect = Rect::new(room + 2.0 * pad, pad, CONTROL, CONTROL);
        let foot = bounds.h - CONTROL - pad;
        let w = self.lock.width(m);
        self.lock.rect = Rect::new(wide - w - pad, foot, w, CONTROL);
        let top = CONTROL + 2.0 * pad;
        let list = Rect::new(0.0, top, wide - 1.0, (foot - pad - top).max(0.0));
        self.list.set_rect(list);
        self.toast
            .place(Rect::new(0.0, 0.0, wide, foot.max(0.0)), m);

        self.strip = Rect::new(wide, 0.0, (bounds.w - wide).max(0.0), STRIP);
        let side = self.strip.right() - CONTROL - pad;
        self.delete.rect = Rect::new(side, (STRIP - CONTROL) / 2.0, CONTROL, CONTROL);
        let line = Font::Title.line();
        let left = wide + 6.0 * GAP;
        let title = Rect::new(
            left,
            (STRIP - line) / 2.0,
            (side - left - pad).max(1.0),
            line,
        );
        let told = if self.said().is_some() { CONTROL } else { 0.0 };
        let under = STRIP + 1.0 + told;
        self.page = Rect::new(wide, under, self.strip.w, (bounds.h - under).max(0.0));

        let open = self.desk.open_note().is_some();
        let search = self.search.editing().then(|| self.search.edit_rect());
        self.panes.search.place(search, scale);
        self.panes.title.place(open.then_some(title), scale);
        let px = |v: f32| (v * scale).round() as i32;
        let r = self.page;
        // SAFETY: a window of this thread.
        unsafe {
            if open {
                let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW;
                let (w, h) = (px(r.w).max(1), px(r.h).max(1));
                let _ = SetWindowPos(self.panes.note, None, px(r.x), px(r.y), w, h, flags);
            } else {
                let _ = ShowWindow(self.panes.note, SW_HIDE);
            }
        }
    }

    /// The line under the title, if there is something to say, and whether it is bad.
    fn said(&self) -> Option<(&'static str, bool)> {
        let trouble = self.trouble.map(|words| (words, true));
        trouble.or(self.fixed.map(|words| (words, false)))
    }

    /// Draws all but the note.
    pub fn paint(&mut self, p: &mut Painter) {
        let t = p.theme;
        self.search.paint(p);
        self.new.paint(p);
        self.with_list(|list, rows| list.paint(p, rows));
        let count = match (self.words.trim().is_empty(), self.desk.total()) {
            (true, n) => format!("共 {n} 則"),
            (false, n) if n > self.desk.listed() => {
                format!("找到 {n} 則，列出 {}", self.desk.listed())
            }
            (false, n) => format!("找到 {n} 則"),
        };
        let foot = self.lock.rect;
        let words = Rect::new(3.0 * GAP, foot.y, (foot.x - 4.0 * GAP).max(1.0), foot.h);
        p.text(Text::new(words, &count, Font::Small, t.text_dim));
        self.lock.paint(p);
        p.fill(
            Rect::new(self.left.right() - 1.0, 0.0, 1.0, self.left.h),
            0.0,
            t.line,
        );
        if self.desk.open_note().is_some() {
            p.fill(self.strip, 0.0, t.control);
            p.hairline(self.strip.x, self.strip.bottom(), self.strip.w);
            self.delete.paint(p);
            if let Some((words, bad)) = self.said() {
                let left = self.strip.x + 6.0 * GAP;
                let w = (self.strip.right() - left - 2.0 * GAP).max(1.0);
                let place = Rect::new(left, self.strip.bottom() + 1.0, w, CONTROL);
                let color = if bad { t.error } else { t.text_dim };
                p.text(Text::new(place, words, Font::Body, color));
            }
        } else {
            let w = (self.page.w - 8.0 * GAP).max(1.0);
            let y = (self.page.bottom() * 0.4).floor();
            let place = Rect::new(self.page.x + 4.0 * GAP, y, w, CONTROL);
            let words = self.fixed.unwrap_or("從左邊選一則筆記，或按 Ctrl+N 寫新的");
            p.text(Text::new(place, words, Font::Body, t.text_dim).centered());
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
            if self.toast.is_open() && self.toast.rect().contains(x, y) {
                return false;
            }
            if self.list.rect().contains(x, y) {
                self.focus_as(Stop::List, Focus::Pointer);
            }
        }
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
        if self.desk.open_note().is_some() && self.delete.event(event) {
            self.remove(now);
        }
        self.lock.event(event)
    }

    /// The wheel over a point.
    pub fn wheel(&mut self, x: f32, y: f32, notches: f32) {
        if self.list.rect().contains(x, y) {
            self.with_list(|list, rows| list.event(&Event::Wheel(notches), rows));
        }
    }

    /// Follows new settings of the system.
    pub fn settings(&mut self) {
        self.list.wheel = wheel_step();
    }

    /// Goes to the search.
    pub fn look(&mut self) {
        self.focus(Stop::Search);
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
            Some(Stop::Note | Stop::Title) => Stop::List,
            _ if self.usable(Stop::Note) => Stop::Note,
            _ => Stop::List,
        };
        self.focus(to);
    }

    /// Deletes, if the list has the keyboard. True if the key was used.
    pub fn delete_key(&mut self, now: Instant) -> bool {
        let here = self.stop() == Some(Stop::List);
        if here {
            self.remove(now);
        }
        here
    }

    /// Brings back what was deleted, while the message offers it and no text has
    /// the keyboard. True if the key was used.
    pub fn undo_key(&mut self, now: Instant) -> bool {
        let text = matches!(self.stop(), Some(Stop::Note | Stop::Title | Stop::Search));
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
            (_, Some(Stop::Search | Stop::Title)) | (_, None) => (false, false),
            (Key::Escape, _) => {
                self.toast.hide();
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
            (_, Some(Stop::Delete)) => {
                if self.delete.event(&Event::Key(key)) {
                    self.remove(now);
                }
                (true, false)
            }
            (_, Some(Stop::Lock)) => (true, self.lock.event(&Event::Key(key))),
        }
    }

    /// Takes everything of the notes off the screen, before they are dropped.
    pub fn wipe(&mut self) {
        self.close_page();
        self.panes.search.set("");
        self.panes.search.place(None, 1.0);
        self.panes.title.place(None, 1.0);
        self.toast.hide();
        window::with_view(|view| view.renderer.clear_cache());
        // SAFETY: a window of this thread.
        let _ = unsafe { ShowWindow(self.panes.note, SW_HIDE) };
    }
}
