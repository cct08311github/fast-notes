//! What the open note is: a button that tells it, and the line under the title that
//! sets it.

use fast_ui::d2d::Renderer;
use fast_ui::input::Event;
use fast_ui::paint::{Font, Painter, Rect, Text};
use fast_ui::theme::{CONTROL, GAP};
use fast_ui::widgets::{Button, ButtonKind, Field, FieldAction};

use super::edits::Edit;

const HELP: &str = "會議 1/5 14:00 週會、專案、重大專案、目標 2027、重點 1月 目標名稱、一般";

/// What the user wants done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Show the line, or take it away.
    Turn,
    /// Type in it.
    Type,
}

/// The button and the line. The owner sets the keyboard focus of the button.
pub struct Kind {
    /// Where the line is typed.
    pub edit: Edit,
    /// Tells what the note is.
    pub button: Button,
    /// What it is, as it would be typed.
    line: String,
    field: Field,
    open: bool,
    typed: String,
    hint: (String, bool),
    hint_at: Rect,
}

impl Kind {
    /// The line, not shown.
    pub fn new(edit: Edit) -> Kind {
        Kind {
            edit,
            button: Button::new("", ButtonKind::Normal),
            line: String::new(),
            field: Field::new("這則筆記是什麼"),
            open: false,
            typed: String::new(),
            hint: Default::default(),
            hint_at: Rect::default(),
        }
    }

    /// Tells what the note is, and whether others of the team see it.
    pub fn tell(&mut self, line: String, shared: bool) {
        self.button.label = match shared {
            true => format!("團隊・{line}"),
            false => line.clone(),
        };
        self.line = line;
    }

    /// Whether the line is shown.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Shows the line with what the note is now, ready to be typed over.
    pub fn open(&mut self) {
        self.open = true;
        self.edit.set(&self.line);
        self.typed.clear();
    }

    /// Takes the line away.
    pub fn close(&mut self) {
        self.open = false;
        self.edit.set("");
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

    /// Tells what the line would do, or what is wrong with it.
    pub fn hint(&mut self, words: String, bad: bool) {
        self.hint = (words, bad);
    }

    /// Places the button, which ends at `right`, and gives where it begins.
    pub fn place_button(&mut self, right: f32, y: f32, most: f32, m: &Renderer) -> f32 {
        let w = self.button.width(m).min(most).floor();
        self.button.rect = Rect::new(right - w, y, w, CONTROL);
        right - w
    }

    /// Places the line below `y`, and gives its height.
    pub fn place(&mut self, x: f32, y: f32, w: f32, scale: f32, m: &Renderer) -> f32 {
        if !self.open {
            self.hide();
            return 0.0;
        }
        self.field.focused = self.edit.focused();
        self.field.filled = !self.typed.is_empty();
        let high = self.field.place(x, y + 2.0 * GAP, w, m);
        let edit = self.field.editing().then(|| self.field.edit_rect());
        self.edit.place(edit, scale);
        let under = y + 2.0 * GAP + high + 2.0;
        self.hint_at = Rect::new(x, under, w, Font::Small.line());
        self.hint_at.bottom() + 2.0 * GAP - y
    }

    /// Draws both.
    pub fn paint(&self, p: &mut Painter) {
        let t = p.theme;
        self.button.paint(p);
        if self.open {
            self.field.paint(p);
            let (words, color) = match &self.hint {
                (words, true) => (words.as_str(), t.error),
                (words, false) if !words.is_empty() => (words.as_str(), t.text_dim),
                _ => (HELP, t.text_dim),
            };
            p.text(Text::new(self.hint_at, words, Font::Small, color).sensitive());
        }
    }

    /// Follows the mouse, or a key for the button.
    pub fn event(&mut self, event: &Event) -> Option<Ask> {
        if self.button.event(event) {
            return Some(Ask::Turn);
        }
        let typing = self.open && self.field.event(event) == Some(FieldAction::Focus);
        typing.then_some(Ask::Type)
    }
}
