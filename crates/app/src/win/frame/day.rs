//! The page of the day in the left column: the line that adds a task, the tasks, and
//! what is done to the selected one.

use fast_ui::d2d::{wheel_step, Renderer};
use fast_ui::icons::Icon;
use fast_ui::input::Event;
use fast_ui::paint::{Font, Painter, Rect, Text};
use fast_ui::theme::{CONTROL, GAP};
use fast_ui::widgets::{Button, ButtonKind, Field, FieldAction, Items, List, ListAction, Row};
use fastnotes_work::Source;

use super::edits::Edit;
use crate::day::{Deed, Item, Page};

/// What the words typed for a task mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Meaning {
    Report,
    Wait,
    Postpone,
}

/// What the user wants done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wish {
    /// Show where a task is written.
    Show(Source),
    /// And write there.
    Open(Source),
    /// Type in the line that adds tasks.
    Add,
    /// Type words for the selected task.
    Say,
    /// The selected task is finished.
    Finish,
    /// It need not wait any longer.
    Resume,
}

struct Rows<'a>(&'a [Item]);

impl Items for Rows<'_> {
    fn count(&self) -> usize {
        self.0.len()
    }

    fn id(&self, index: usize) -> u64 {
        self.0.get(index).map_or(0, |item| item.key)
    }

    fn row(&self, index: usize) -> Row {
        let Some(item) = self.0.get(index) else {
            return Row::new("");
        };
        let row = Row::new(item.title.as_str())
            .detail(item.detail.as_str())
            .trailing(item.when.as_str())
            .sensitive();
        match (item.late, item.task) {
            (true, _) => row.icon(Icon::Warning),
            (_, false) => row.icon(Icon::Person),
            _ => row,
        }
    }
}

/// The page and its controls. The keyboard focus of the parts is set by the owner.
pub struct Day {
    /// Where a new task is typed.
    pub add: Edit,
    /// Where words for the selected task are typed.
    pub say: Edit,
    page: Page,
    add_field: Field,
    say_field: Field,
    /// The tasks.
    pub list: List,
    /// Finishes the selected task.
    pub finish: Button,
    /// Says that it waits, or no longer.
    pub wait: Button,
    /// Moves its day.
    pub postpone: Button,
    meaning: Meaning,
    /// What would be added, or what is wrong with it.
    hint: (String, bool),
    hint_at: Rect,
    /// The last of the line that adds tasks that was taken note of.
    typed: String,
    /// Nothing can be changed.
    fixed: bool,
}

impl Day {
    /// An empty page.
    pub fn new(add: Edit, say: Edit) -> Day {
        let mut list = List::two_line("最近沒有要做的工作");
        list.wheel = wheel_step();
        let mut add_field = Field::new("新增工作，例如：寄報告 週五");
        add_field.icon = Some(Icon::Plus);
        Day {
            add,
            say,
            page: Page::default(),
            add_field,
            say_field: Field::default(),
            list,
            finish: Button::new("完成", ButtonKind::Normal),
            wait: Button::new("等回覆", ButtonKind::Normal),
            postpone: Button::new("改期", ButtonKind::Normal),
            meaning: Meaning::Report,
            hint: Default::default(),
            hint_at: Rect::default(),
            typed: String::new(),
            fixed: true,
        }
    }

    /// Says whether anything can be changed.
    pub fn fix(&mut self, fixed: bool) {
        self.fixed = fixed;
        self.add_field.disabled = fixed;
    }

    /// Shows what the notes hold now.
    pub fn show(&mut self, page: Page) {
        let before = self.list.selected_id();
        self.page = page;
        self.list.update(&Rows(&self.page.items));
        if self.list.selected_id() != before {
            self.mean(Meaning::Report);
        }
    }

    /// Selects a task, if it is on the page.
    pub fn select(&mut self, at: Source) {
        let found = |item: &Item| item.at.note == at.note && item.at.anchor == at.anchor;
        if let Some(index) = self.page.items.iter().position(found) {
            self.list.select(index, &Rows(&self.page.items));
            self.mean(Meaning::Report);
        }
    }

    /// The selected row.
    pub fn selected(&self) -> Option<&Item> {
        self.page.items.get(self.list.selected()?)
    }

    /// The selected task, if something can be done to it.
    pub fn task(&self) -> Option<&Item> {
        self.selected().filter(|item| item.task && !self.fixed)
    }

    /// Whether tasks can be added.
    pub fn adds(&self) -> bool {
        !self.fixed
    }

    fn mean(&mut self, meaning: Meaning) {
        self.meaning = meaning;
        self.say_field.error = None;
        self.say.set("");
    }

    /// What was typed to add a task, if it has changed since this was last asked.
    pub fn typed(&mut self) -> Option<&str> {
        let text = self.add.text();
        if *text == self.typed {
            return None;
        }
        self.typed = text.to_string();
        Some(&self.typed)
    }

    /// Tells what the typed line would do.
    pub fn hint(&mut self, words: String, bad: bool) {
        self.hint = (words, bad);
    }

    /// Says what is wrong with the words for the task.
    pub fn refuse(&mut self, words: String) {
        self.say_field.error = Some(words);
    }

    /// What the words mean for the task.
    pub fn deed<'a>(&self, words: &'a str) -> Deed<'a> {
        match self.meaning {
            Meaning::Report => Deed::Report(words),
            Meaning::Wait => Deed::Wait(words),
            Meaning::Postpone => Deed::Postpone(words),
        }
    }

    /// The words are used up, or no longer wanted.
    pub fn said(&mut self) {
        self.mean(Meaning::Report);
    }

    /// The numbers under the page.
    pub fn count(&self) -> String {
        match (self.page.late, self.page.later) {
            (0, 0) => String::new(),
            (0, later) => format!("較晚的還有 {later} 件"),
            (late, 0) => format!("逾期 {late} 件"),
            (late, later) => format!("逾期 {late} 件・較晚 {later} 件"),
        }
    }

    /// Places everything between a top and a bottom.
    pub fn layout(&mut self, place: Rect, scale: f32, m: &Renderer) {
        let pad = 2.0 * GAP;
        let wide = (place.w - 2.0 * pad).max(1.0);
        self.add_field.focused = self.add.focused();
        self.add_field.filled = !self.typed.is_empty();
        self.add_field.place(pad, place.y, wide, m);
        let edit = self.add_field.editing().then(|| self.add_field.edit_rect());
        self.add.place(edit, scale);
        let line = Font::Small.line();
        self.hint_at = Rect::new(pad + 2.0 * GAP, place.y + CONTROL + 2.0, wide, line);
        let top = self.hint_at.bottom() + GAP;

        let mut bottom = place.bottom();
        if let Some(waiting) = self.task().map(|item| item.waiting) {
            self.wait.label = if waiting { "可以繼續" } else { "等回覆" }.into();
            self.say_field.label = match self.meaning {
                Meaning::Report => "寫進度，按 Enter",
                Meaning::Wait => "在等誰？空一格後可寫內容",
                Meaning::Postpone => "改到哪天？1/5、週五、待定",
            }
            .into();
            self.say_field.focused = self.say.focused();
            self.say_field.filled = !self.say.text().is_empty();
            // Placed twice, as its height is known only then.
            let high = self.say_field.place(pad, 0.0, wide, m);
            let foot = bottom - CONTROL;
            self.say_field.place(pad, foot - pad - high, wide, m);
            let edit = self.say_field.editing().then(|| self.say_field.edit_rect());
            self.say.place(edit, scale);
            let mut x = pad;
            for button in [&mut self.finish, &mut self.wait, &mut self.postpone] {
                let w = button.width(m);
                button.rect = Rect::new(x, foot, w, CONTROL);
                x += w + pad;
            }
            bottom = foot - 2.0 * pad - high;
        } else {
            self.say.place(None, scale);
        }
        let high = (bottom - top).max(0.0);
        self.list.set_rect(Rect::new(0.0, top, place.w - 1.0, high));
    }

    /// Takes the controls off the screen.
    pub fn hide(&self) {
        self.add.place(None, 1.0);
        self.say.place(None, 1.0);
    }

    /// Forgets everything.
    pub fn wipe(&mut self) {
        self.hide();
        self.page = Page::default();
        self.add.set("");
        self.typed.clear();
        self.hint.0.clear();
        self.mean(Meaning::Report);
    }

    /// Draws it.
    pub fn paint(&mut self, p: &mut Painter) {
        let t = p.theme;
        self.add_field.paint(p);
        let color = if self.hint.1 { t.error } else { t.text_dim };
        p.text(Text::new(self.hint_at, &self.hint.0, Font::Small, color).sensitive());
        self.list.paint(p, &Rows(&self.page.items));
        if self.task().is_some() {
            self.say_field.paint(p);
            for button in [&self.finish, &self.wait, &self.postpone] {
                button.paint(p);
            }
        }
    }

    /// Follows the mouse, or a key for the part that has the keyboard.
    pub fn event(&mut self, event: &Event) -> Option<Wish> {
        if self.add_field.event(event) == Some(FieldAction::Focus) {
            return Some(Wish::Add);
        }
        if self.task().is_some() {
            if self.say_field.event(event) == Some(FieldAction::Focus) {
                return Some(Wish::Say);
            }
            if self.finish.event(event) {
                return Some(Wish::Finish);
            }
            if self.wait.event(event) {
                if self.task().is_some_and(|item| item.waiting) {
                    return Some(Wish::Resume);
                }
                self.mean(Meaning::Wait);
                return Some(Wish::Say);
            }
            if self.postpone.event(event) {
                self.mean(Meaning::Postpone);
                return Some(Wish::Say);
            }
        }
        self.tasks(event)
    }

    /// Gives an event to the tasks alone.
    pub fn tasks(&mut self, event: &Event) -> Option<Wish> {
        let before = self.list.selected_id();
        let action = self.list.event(event, &Rows(&self.page.items));
        if self.list.selected_id() != before {
            self.mean(Meaning::Report);
        }
        match action? {
            ListAction::Selected(at, _) => self.page.items.get(at).map(|i| Wish::Show(i.at)),
            ListAction::Activated(at, _) => self.page.items.get(at).map(|i| Wish::Open(i.at)),
            _ => None,
        }
    }
}
