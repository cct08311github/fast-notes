//! What the open note belongs together with: a button, and under the title a line to
//! type a tag or a note in, with what there is below it.

use fast_ui::d2d::{wheel_step, Renderer};
use fast_ui::input::Event;
use fast_ui::paint::{Painter, Rect};
use fast_ui::theme::{CONTROL, GAP};
use fast_ui::widgets::{Button, ButtonKind, Field, FieldAction, Items, List, ListAction, Row};

use super::edits::Edit;
use crate::relate::Related;

/// Most rows shown without scrolling.
const ROWS: f32 = 5.0;

/// What the user wants done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Show it, or take it away.
    Turn,
    /// Type in the line.
    Type,
    /// Pick a note to take in, or no longer.
    Merge,
    /// Show what the note was before.
    Past,
    /// Go to the rows.
    Rows,
    /// Do what the row says.
    Pick(Related),
}

struct Told<'a>(&'a [(String, &'static str)]);

impl Items for Told<'_> {
    fn count(&self) -> usize {
        self.0.len()
    }

    fn id(&self, index: usize) -> u64 {
        index as u64
    }

    fn row(&self, index: usize) -> Row {
        let (title, detail) = self.0.get(index).cloned().unwrap_or_default();
        Row::new(title).detail(detail).sensitive()
    }
}

/// The button and what it shows. The owner sets the keyboard focus of its parts.
pub struct Relate {
    /// Where the line is typed.
    pub edit: Edit,
    /// Shows it.
    pub button: Button,
    /// Turns to picking a note to take in.
    pub merge: Button,
    /// Goes to older versions.
    pub past: Button,
    /// The rows.
    pub list: List,
    field: Field,
    open: bool,
    merging: bool,
    typed: String,
    rows: Vec<Related>,
    told: Vec<(String, &'static str)>,
}

impl Relate {
    /// Not shown.
    pub fn new(edit: Edit) -> Relate {
        let mut list = List::two_line("沒有符合的筆記");
        list.wheel = wheel_step();
        Relate {
            edit,
            button: Button::new("關聯", ButtonKind::Normal),
            merge: Button::new("併入另一則", ButtonKind::Normal),
            past: Button::new("舊版本", ButtonKind::Normal),
            list,
            field: Field::new(""),
            open: false,
            merging: false,
            typed: String::new(),
            rows: Vec::new(),
            told: Vec::new(),
        }
    }

    /// Whether it is shown.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Whether a note to take in is being picked.
    pub fn merging(&self) -> bool {
        self.merging
    }

    /// Shows it with an empty line.
    pub fn open(&mut self, merging: bool) {
        (self.open, self.merging) = (true, merging);
        let hint = match merging {
            true => "要併入的筆記標題",
            false => "輸入標題插入連結，或輸入 #標籤",
        };
        self.field = Field::new(hint);
        self.merge.kind = match merging {
            true => ButtonKind::Primary,
            false => ButtonKind::Normal,
        };
        self.edit.set("");
        self.typed.clear();
        self.list.reset();
    }

    /// Takes it away.
    pub fn close(&mut self) {
        (self.open, self.merging) = (false, false);
        self.edit.set("");
        self.typed.clear();
        self.rows.clear();
        self.told.clear();
        self.hide();
    }

    /// Takes the control off the screen.
    pub fn hide(&self) {
        self.edit.place(None, 1.0);
    }

    /// What was typed, if it has changed since this was last asked.
    pub fn typed(&mut self) -> Option<&str> {
        let text = self.edit.text();
        if !self.open || *text == self.typed {
            return None;
        }
        self.typed = text.to_string();
        Some(&self.typed)
    }

    /// The line as it was last asked for.
    pub fn line(&self) -> &str {
        &self.typed
    }

    /// Shows these rows, each with its words.
    pub fn show(&mut self, rows: Vec<Related>, told: Vec<(String, &'static str)>) {
        let same = self.rows == rows;
        (self.rows, self.told) = (rows, told);
        if !same {
            self.list.reset();
        }
        self.list.update(&Told(&self.told));
    }

    /// The row that Enter is for.
    pub fn picked(&self) -> Option<Ask> {
        let row = self.rows.get(self.list.selected()?)?;
        Some(Ask::Pick(row.clone()))
    }

    /// Places the button, which ends at `right`, and gives where it begins.
    pub fn place_button(&mut self, right: f32, y: f32, m: &Renderer) -> f32 {
        let w = self.button.width(m);
        self.button.rect = Rect::new(right - w, y, w, CONTROL);
        right - w
    }

    /// Places the rest below `y`, and gives its height.
    pub fn place(&mut self, x: f32, y: f32, w: f32, scale: f32, m: &Renderer) -> f32 {
        if !self.open {
            self.hide();
            return 0.0;
        }
        let top = y + 2.0 * GAP;
        let wide = self.merge.width(m).min(w / 2.0);
        self.merge.rect = Rect::new(x + w - wide, top, wide, CONTROL);
        self.field.focused = self.edit.focused();
        self.field.filled = !self.typed.is_empty();
        let next = self.past.width(m).min(w / 3.0);
        let at = self.merge.rect.x - 2.0 * GAP - next;
        self.past.rect = Rect::new(at, top, next, CONTROL);
        let line = (at - x - 2.0 * GAP).max(1.0);
        let high = self.field.place(x, top, line, m);
        let edit = self.field.editing().then(|| self.field.edit_rect());
        self.edit.place(edit, scale);
        let under = top + high + GAP;
        let rows = (self.told.len() as f32).clamp(1.0, ROWS) * self.list.row_height();
        self.list.set_rect(Rect::new(x, under, w, rows));
        under + rows + 2.0 * GAP - y
    }

    /// Draws the button and what it shows.
    pub fn paint(&mut self, p: &mut Painter) {
        self.button.paint(p);
        if self.open {
            self.field.paint(p);
            self.past.paint(p);
            self.merge.paint(p);
            self.list.paint(p, &Told(&self.told));
        }
    }

    /// Follows the mouse.
    pub fn event(&mut self, event: &Event) -> Option<Ask> {
        if self.button.event(event) {
            return Some(Ask::Turn);
        }
        if !self.open {
            return None;
        }
        if self.field.event(event) == Some(FieldAction::Focus) {
            return Some(Ask::Type);
        }
        if self.merge.event(event) {
            return Some(Ask::Merge);
        }
        if self.past.event(event) {
            return Some(Ask::Past);
        }
        match self.list.event(event, &Told(&self.told)) {
            Some(ListAction::Selected(..)) => Some(Ask::Rows),
            Some(ListAction::Activated(..)) => self.picked(),
            _ => None,
        }
    }

    /// Follows a key for the rows.
    pub fn rows_key(&mut self, event: &Event) -> Option<Ask> {
        match self.list.event(event, &Told(&self.told)) {
            Some(ListAction::Activated(..)) => self.picked(),
            _ => None,
        }
    }
}
