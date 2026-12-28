//! Older versions of a note or the deleted ones, in the place of the open note: a list
//! under the title, and below it the text of the chosen one, not to be changed.

use std::time::{Duration, Instant};

use fast_ui::d2d::{wheel_step, Renderer};
use fast_ui::input::Event;
use fast_ui::paint::{Font, Measure, Painter, Rect, Text};
use fast_ui::theme::{CONTROL, GAP};
use fast_ui::widgets::{Button, ButtonKind, Items, List, ListAction, Row};

use crate::decide::WIPE_SURE;
use crate::past::{Past, Pasts};

/// What the button to remove a note says at first.
const WIPE: &str = "永久刪除";
/// Most rows shown without scrolling.
const ROWS: f32 = 5.0;

/// Two presses within this time are one, made by accident.
const TWICE: Duration = Duration::from_millis(700);

/// What the user wants done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Show the chosen row.
    Look,
    /// Bring it back.
    Take,
    /// Remove it for good. The user was asked.
    Wipe,
    /// Go back to the notes as they are.
    Leave,
}

struct Told<'a>(&'a [(String, String)]);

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

/// The list and its buttons. The owner sets the keyboard focus of its parts.
pub struct PastPane {
    /// The rows.
    pub list: List,
    /// Brings the chosen one back.
    pub take: Button,
    /// Removes the chosen one for good, when it is pressed again.
    pub wipe: Button,
    /// Goes back.
    pub back: Button,
    /// When it was pressed first.
    asked: Option<Instant>,
    pasts: Option<Pasts>,
    told: Vec<(String, String)>,
    title: String,
    /// What to know of the chosen one.
    note: String,
    /// How high all of the words of the note are.
    #[cfg(feature = "test-hooks")]
    needed: f32,
    title_at: Rect,
    note_at: Rect,
}

impl PastPane {
    /// Not shown.
    pub fn new() -> PastPane {
        let mut list = List::two_line("");
        list.wheel = wheel_step();
        PastPane {
            list,
            take: Button::new("還原", ButtonKind::Primary),
            wipe: Button::new(WIPE, ButtonKind::Normal),
            back: Button::new("返回", ButtonKind::Normal),
            asked: None,
            pasts: None,
            told: Vec::new(),
            title: String::new(),
            note: String::new(),
            #[cfg(feature = "test-hooks")]
            needed: 0.0,
            title_at: Rect::default(),
            note_at: Rect::default(),
        }
    }

    /// Whether it is shown.
    pub fn is_open(&self) -> bool {
        self.pasts.is_some()
    }

    /// Shows these, of which there is at least one, each with its words.
    pub fn open(&mut self, pasts: Pasts, told: Vec<(String, String)>, title: String) {
        (self.pasts, self.told, self.title) = (Some(pasts), told, title);
        self.take.label = match self.chooses() {
            true => "用這個".into(),
            false => "還原".into(),
        };
        self.list.reset();
        self.list.update(&Told(&self.told));
    }

    /// Whether it is about versions to choose from.
    pub fn chooses(&self) -> bool {
        let rows = self.pasts.iter().flat_map(|pasts| &pasts.rows);
        rows.take(1).any(Past::is_choice)
    }

    /// Takes it away and gives what was shown.
    pub fn close(&mut self) -> Option<Pasts> {
        self.told.clear();
        self.title.clear();
        self.note.clear();
        self.pasts.take()
    }

    /// The chosen one.
    pub fn chosen(&self) -> Option<&Past> {
        let rows = &self.pasts.as_ref()?.rows;
        rows.get(self.list.selected()?)
    }

    /// Tells what to know of the chosen one, unless a part of the history is damaged:
    /// that comes first.
    pub fn tell(&mut self, words: String) {
        self.asked = None;
        self.wipe.label = WIPE.into();
        self.note = match self.pasts.as_ref().is_some_and(|pasts| !pasts.whole) {
            true => format!("歷史檔有缺損，更早的版本讀不出來。{words}"),
            false => words,
        };
    }

    /// Whether the chosen one can be removed for good.
    pub fn may_wipe(&self) -> bool {
        self.chosen().is_some_and(Past::may_go)
    }

    /// The button to do that was pressed. The first time it only says what that means.
    pub fn press_wipe(&mut self, now: Instant) -> Option<Ask> {
        let Some(asked) = self.asked else {
            self.asked = Some(now);
            self.wipe.label = "確定永久刪除".into();
            self.note = WIPE_SURE.into();
            return None;
        };
        (now.saturating_duration_since(asked) >= TWICE).then_some(Ask::Wipe)
    }

    /// Places the buttons and the title in the strip, the rest below it, and gives the
    /// height of that.
    pub fn place(&mut self, strip: Rect, left: f32, m: &Renderer) -> f32 {
        let y = strip.y + (strip.h - CONTROL) / 2.0;
        let mut right = strip.right() - 2.0 * GAP;
        let wipes = self.may_wipe();
        self.wipe.rect = Rect::default();
        let wipe = wipes.then_some(&mut self.wipe);
        for button in [&mut self.back, &mut self.take].into_iter().chain(wipe) {
            let w = button.width(m);
            button.rect = Rect::new(right - w, y, w, CONTROL);
            right -= w + 2.0 * GAP;
        }
        let line = Font::Title.line();
        let top = strip.y + (strip.h - line) / 2.0;
        self.title_at = Rect::new(left, top, (right - left).max(1.0), line);
        let w = (strip.right() - left - 2.0 * GAP).max(1.0);
        let rows = (self.told.len() as f32).clamp(1.0, ROWS) * self.list.row_height();
        let under = strip.bottom() + 1.0 + 2.0 * GAP;
        self.list.set_rect(Rect::new(left, under, w, rows));
        let high = m.measure(&self.note, Font::Body, Some(w)).1.ceil();
        self.note_at = Rect::new(left, under + rows, w, high.max(CONTROL));
        #[cfg(feature = "test-hooks")]
        {
            self.needed = high;
        }
        self.note_at.bottom() + GAP - strip.bottom()
    }

    /// The words under the list, where they are and how high all of them are; for tests.
    #[cfg(feature = "test-hooks")]
    pub fn noted(&self) -> (&str, Rect, f32) {
        (&self.note, self.note_at, self.needed)
    }

    /// Draws all of it but the text.
    pub fn paint(&mut self, p: &mut Painter) {
        let t = p.theme;
        // It names the note.
        p.text(Text::new(self.title_at, &self.title, Font::Title, t.text).sensitive());
        self.take.paint(p);
        self.back.paint(p);
        if self.may_wipe() {
            self.wipe.paint(p);
        }
        self.list.paint(p, &Told(&self.told));
        p.text(Text::wrapped(
            self.note_at,
            &self.note,
            Font::Body,
            t.text_dim,
        ));
    }

    /// Follows the mouse.
    pub fn event(&mut self, event: &Event) -> Option<Ask> {
        if self.take.event(event) {
            return Some(Ask::Take);
        }
        if self.back.event(event) {
            return Some(Ask::Leave);
        }
        if self.may_wipe() && self.wipe.event(event) {
            return self.press_wipe(Instant::now());
        }
        self.rows(event)
    }

    /// Follows a key or the wheel for the rows.
    pub fn rows(&mut self, event: &Event) -> Option<Ask> {
        match self.list.event(event, &Told(&self.told)) {
            Some(ListAction::Selected(..)) => Some(Ask::Look),
            _ => None,
        }
    }
}
