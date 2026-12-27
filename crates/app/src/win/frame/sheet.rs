//! A page about sharing or backups, in the place of the open note: how it goes, a line to
//! type in, and the rows. What it shows is made by [`crate::share::page`] and
//! [`crate::backup`].

use fast_ui::d2d::{wheel_step, Renderer};
use fast_ui::icons::Icon;
use fast_ui::input::Event;
use fast_ui::paint::{Font, Measure, Painter, Rect, Text};
use fast_ui::theme::{CONTROL, GAP};
use fast_ui::widgets::{self, Button, ButtonKind, Field, FieldAction, Items, List, ListAction};

use super::edits::Edit;
use crate::page::{Line, Of, Page, Row};

/// What the user wants done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Show it, or take it away.
    Turn,
    /// Type in the line.
    Type,
    /// Pick a folder.
    Pick,
    /// Go to the rows.
    Rows,
    /// Let in who the row is about, or take in what they sent.
    Agree(Of),
    /// Take back an invitation.
    TakeBack(Of),
    /// Stop asking to be let in.
    Stop,
}

struct Told<'a>(&'a [Row]);

impl Items for Told<'_> {
    fn count(&self) -> usize {
        self.0.len()
    }

    fn id(&self, index: usize) -> u64 {
        self.0.get(index).map_or(0, |row| match row.of {
            Of::Seat(id) | Of::Invite(id) => super::work::number(id),
            Of::Files => 1,
            Of::Folder => 2,
            Of::Wrong => 3,
            Of::Again => 4,
            Of::Rebuild => 5,
            // The choice stays on it when the user begins to say who stays.
            Of::Plan => 5,
            Of::Apart => 7,
            Of::Next => 8,
            Of::Backup => 9,
            Of::Aside => 10,
            Of::Day(time_ms) => time_ms,
        })
    }

    fn row(&self, index: usize) -> widgets::Row {
        let Some(row) = self.0.get(index) else {
            return widgets::Row::new("");
        };
        let icon = match (row.agree, row.of) {
            (_, Of::Seat(_)) => Icon::Person,
            (None, Of::Invite(_)) => Icon::Plus,
            _ => Icon::Info,
        };
        widgets::Row::new(row.title.as_str())
            .detail(row.detail.as_str())
            .icon(icon)
            .sensitive()
    }
}

/// The button and what it shows. The owner sets the keyboard focus of its parts.
pub struct SheetPane {
    /// Where the line is typed.
    pub edit: Edit,
    /// Shows it.
    pub button: Button,
    /// Takes it away.
    pub back: Button,
    /// Picks a folder.
    pub pick: Button,
    /// Agrees to what the chosen row asks.
    pub agree: Button,
    /// Takes back the chosen invitation, or the request of this user.
    pub take_back: Button,
    /// Who is in, and the invitations.
    pub list: List,
    page: Page,
    /// The row the buttons under the list were named for.
    offered: Option<Of>,
    open: bool,
    typed: String,
    hint: (String, bool),
    field: Field,
    title_at: Rect,
    said_at: Vec<Rect>,
    letters_at: Rect,
    hint_at: Rect,
}

impl SheetPane {
    /// Not shown.
    pub fn new(edit: Edit) -> SheetPane {
        let mut list = List::two_line("");
        list.wheel = wheel_step();
        SheetPane {
            edit,
            button: Button::new("共用", ButtonKind::Normal),
            back: Button::new("返回", ButtonKind::Normal),
            pick: Button::new("", ButtonKind::Normal),
            agree: Button::new("", ButtonKind::Primary),
            take_back: Button::new("", ButtonKind::Normal),
            list,
            page: Page::default(),
            offered: None,
            open: false,
            typed: String::new(),
            hint: Default::default(),
            field: Field::new(""),
            title_at: Rect::default(),
            said_at: Vec::new(),
            letters_at: Rect::default(),
            hint_at: Rect::default(),
        }
    }

    /// Whether it is shown.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Shows it with an empty line.
    pub fn open(&mut self, page: Page) {
        self.open = true;
        self.clear();
        self.list.reset();
        self.show(page);
    }

    /// Follows what has changed. What was typed for another purpose goes.
    pub fn show(&mut self, page: Page) {
        if page.line != self.page.line {
            self.clear();
        }
        self.page = page;
        if let Some(line) = self.page.line {
            self.field.placeholder = line.hint().into();
        }
        self.list.update(&Told(&self.page.rows));
    }

    /// Takes it away.
    pub fn close(&mut self) {
        self.open = false;
        self.clear();
        self.page = Page::default();
        self.hide();
    }

    /// Empties the line.
    pub fn clear(&mut self) {
        self.edit.set("");
        self.typed.clear();
        self.hint = Default::default();
    }

    /// Takes the control off the screen.
    pub fn hide(&self) {
        self.edit.place(None, 1.0);
    }

    /// What was typed, if it has changed since this was last asked, and what for.
    pub fn typed(&mut self) -> Option<(Line, &str)> {
        let line = self.page.line.filter(|_| self.open)?;
        let text = self.edit.text();
        if *text == self.typed {
            return None;
        }
        self.typed = text.to_string();
        Some((line, &self.typed))
    }

    /// Tells what the line would do, or what is wrong with it.
    pub fn hint(&mut self, words: String, bad: bool) {
        self.hint = (words, bad);
    }

    /// What the line is for, if there is one.
    pub fn line(&self) -> Option<Line> {
        self.page.line.filter(|_| self.open)
    }

    fn chosen(&self) -> Option<&Row> {
        self.page.rows.get(self.list.selected()?)
    }

    /// The chosen row, if it is still the one the buttons were named for: the rows may
    /// have changed since.
    fn named(&self) -> Option<Of> {
        let chosen = self.chosen()?.of;
        (self.offered == Some(chosen)).then_some(chosen)
    }

    /// Whether there are any rows.
    pub fn has_rows(&self) -> bool {
        self.open && !self.page.rows.is_empty()
    }

    /// Whether a folder can be picked.
    pub fn picks(&self) -> bool {
        self.open && self.page.folder.is_some()
    }

    /// Whether the chosen row asks for something.
    pub fn agrees(&self) -> bool {
        self.open && self.chosen().is_some_and(|row| row.agree.is_some())
    }

    /// Whether there is something to take back.
    pub fn takes_back(&self) -> bool {
        let row = || self.chosen().is_some_and(|row| row.take_back.is_some());
        self.open && (self.page.asks || row())
    }

    /// Places all of it, with the title in the strip.
    pub fn place(&mut self, strip: Rect, bottom: f32, left: f32, scale: f32, m: &Renderer) {
        if !self.open {
            return self.hide();
        }
        let pad = 2.0 * GAP;
        let w = self.back.width(m);
        let y = strip.y + (strip.h - CONTROL) / 2.0;
        self.back.rect = Rect::new(strip.right() - pad - w, y, w, CONTROL);
        let line = Font::Title.line();
        let wide = (self.back.rect.x - left - pad).max(1.0);
        self.title_at = Rect::new(left, strip.y + (strip.h - line) / 2.0, wide, line);
        let wide = (strip.right() - left - pad).max(1.0);
        let mut y = strip.bottom() + 1.0 + pad;
        self.said_at.clear();
        for (words, _) in &self.page.said {
            let high = m.measure(words, Font::Body, Some(wide)).1.ceil();
            self.said_at.push(Rect::new(left, y, wide, high));
            y += high + GAP;
            // The letters are what the first words speak of.
            if self.said_at.len() == 1 && self.page.letters.is_some() {
                self.letters_at = Rect::new(left, y + GAP, wide, line);
                y = self.letters_at.bottom() + pad;
            }
        }
        y += GAP;
        let mut room = wide;
        if let Some(label) = self.page.folder {
            self.pick.label = label.into();
            let w = self.pick.width(m).min(wide / 2.0);
            // At the end of the line, or alone.
            let x = match self.page.line {
                Some(_) => left + wide - w,
                None => left,
            };
            self.pick.rect = Rect::new(x, y, w, CONTROL);
            room -= w + pad;
        }
        if self.page.line.is_some() {
            self.field.focused = self.edit.focused();
            self.field.filled = !self.typed.is_empty();
            self.field.place(left, y, room.max(1.0), m);
            let edit = self.field.editing().then(|| self.field.edit_rect());
            self.edit.place(edit, scale);
            self.hint_at = Rect::new(left, y + CONTROL + 2.0, wide, Font::Small.line());
            y = self.hint_at.bottom() + pad;
        } else {
            self.hide();
            if self.page.folder.is_some() {
                y += CONTROL + pad;
            }
        }
        // The buttons are right under the rows, which make room for them.
        let most = (bottom - y - CONTROL - 2.0 * pad).max(0.0);
        let rows = (self.page.rows.len() as f32 * self.list.row_height()).min(most);
        self.list.set_rect(Rect::new(left, y, wide, rows));
        let y = if rows > 0.0 { y + rows + pad } else { y };
        let row = self.chosen().cloned();
        self.offered = row.as_ref().map(|row| row.of);
        let agree = row.as_ref().and_then(|row| row.agree);
        let back = row.and_then(|row| row.take_back);
        let back = if self.page.asks {
            Some("取消申請")
        } else {
            back
        };
        let mut x = left;
        for (button, label) in [(&mut self.agree, agree), (&mut self.take_back, back)] {
            if let Some(label) = label {
                button.label = label.into();
                let w = button.width(m);
                button.rect = Rect::new(x, y, w, CONTROL);
                x += w + pad;
            }
        }
    }

    /// Draws what is in the place of the note.
    pub fn paint(&mut self, p: &mut Painter) {
        let t = p.theme;
        let title = Text::new(self.title_at, self.page.title, Font::Title, t.text);
        p.text(title);
        self.back.paint(p);
        for ((words, bad), at) in self.page.said.iter().zip(&self.said_at) {
            let color = if *bad { t.error } else { t.text };
            p.text(Text::wrapped(*at, words, Font::Body, color).sensitive());
        }
        if let Some(letters) = &self.page.letters {
            p.text(Text::new(self.letters_at, letters, Font::Title, t.text).sensitive());
        }
        if self.page.line.is_some() {
            self.field.paint(p);
            let color = if self.hint.1 { t.error } else { t.text_dim };
            p.text(Text::new(self.hint_at, &self.hint.0, Font::Small, color).sensitive());
        }
        if self.picks() {
            self.pick.paint(p);
        }
        if self.has_rows() {
            self.list.paint(p, &Told(&self.page.rows));
        }
        if self.agrees() {
            self.agree.paint(p);
        }
        if self.takes_back() {
            self.take_back.paint(p);
        }
    }

    /// Follows the mouse, or a key for the button that has the keyboard.
    pub fn event(&mut self, event: &Event) -> Option<Ask> {
        if self.back.event(event) {
            return Some(Ask::Turn);
        }
        if self.page.line.is_some() && self.field.event(event) == Some(FieldAction::Focus) {
            return Some(Ask::Type);
        }
        if self.picks() && self.pick.event(event) {
            return Some(Ask::Pick);
        }
        if self.agrees() && self.agree.event(event) {
            return Some(Ask::Agree(self.named()?));
        }
        if self.takes_back() && self.take_back.event(event) {
            return Some(match self.page.asks {
                true => Ask::Stop,
                false => Ask::TakeBack(self.named()?),
            });
        }
        self.rows(event)
    }

    /// Follows a key or the wheel for the rows.
    pub fn rows(&mut self, event: &Event) -> Option<Ask> {
        if !self.has_rows() {
            return None;
        }
        match self.list.event(event, &Told(&self.page.rows)) {
            Some(ListAction::Selected(..) | ListAction::Activated(..)) => Some(Ask::Rows),
            _ => None,
        }
    }
}
