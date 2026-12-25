//! What is shown before the notes: making a vault, unlocking it, waiting, and what
//! has to be read first.

use fast_ui::d2d::Renderer;
use fast_ui::input::{Event, Key};
use fast_ui::paint::{Font, Painter, Rect, Text};
use fast_ui::theme::GAP;
use fast_ui::widgets::{next_focus, Button, ButtonKind, Card, CardKind, Field, FieldAction, Focus};
use zeroize::Zeroizing;

use super::edits::Edit;
use super::work::Work;

/// Width of what is asked.
const WIDTH: f32 = 420.0;

/// What a form asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// A master password for a new vault, twice.
    New,
    /// The master password.
    Password,
    /// The recovery key.
    Recovery,
}

/// What came of an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The form was filled in.
    Done,
    /// The other way to unlock was chosen.
    Other,
}

/// A form with one or two fields for secrets.
pub struct Gate {
    /// What it asks for.
    pub ask: Ask,
    fields: Vec<(Field, Edit)>,
    buttons: Vec<Button>,
    title: Rect,
    words: Rect,
}

impl Gate {
    /// The form, with what went wrong the last time.
    pub fn new(ask: Ask, edits: [Edit; 2], error: Option<&str>) -> Gate {
        let labels: &[&str] = match ask {
            Ask::New => &["主密碼（至少 12 個字）", "再輸入一次"],
            Ask::Password => &["主密碼"],
            Ask::Recovery => &["復原金鑰（九組，每組四個字）"],
        };
        let fields = labels.iter().zip(edits).map(|(label, edit)| {
            let mut field = Field::new("");
            field.label = (*label).into();
            field.masked = ask != Ask::Recovery;
            edit.set("");
            edit.hide_text(ask != Ask::Recovery);
            (field, edit)
        });
        let mut fields: Vec<_> = fields.collect();
        if let Some((field, _)) = fields.first_mut() {
            field.error = error.map(str::to_string);
        }
        let mut buttons = vec![Button::new(
            if ask == Ask::New {
                "建立筆記庫"
            } else {
                "解鎖"
            },
            ButtonKind::Primary,
        )];
        match ask {
            Ask::New => {}
            Ask::Password => buttons.push(Button::new("改用復原金鑰", ButtonKind::Normal)),
            Ask::Recovery => buttons.push(Button::new("改用主密碼", ButtonKind::Normal)),
        }
        Gate {
            ask,
            fields,
            buttons,
            title: Rect::default(),
            words: Rect::default(),
        }
    }

    fn says(&self) -> (&'static str, &'static str) {
        match self.ask {
            Ask::New => (
                "建立你的筆記庫",
                "筆記全部加密存在這台電腦，不會連上網路。主密碼忘記時只能用復原金鑰開啟，沒有其他辦法。",
            ),
            Ask::Password => ("解鎖筆記", "輸入主密碼以開啟筆記庫。"),
            Ask::Recovery => ("用復原金鑰解鎖", "輸入建立筆記庫時抄下的復原金鑰，包含中間的橫線。"),
        }
    }

    /// Places everything in the middle.
    pub fn layout(&mut self, bounds: Rect, scale: f32, m: &Renderer) {
        let w = WIDTH.min(bounds.w - 8.0 * GAP).max(1.0);
        let x = bounds.x + ((bounds.w - w) / 2.0).floor();
        let mut y = (bounds.h * 0.18).floor();
        self.title = Rect::new(x, y, w, Font::Title.line());
        y = self.title.bottom() + 2.0 * GAP;
        let high = fast_ui::paint::Measure::measure(m, self.says().1, Font::Body, Some(w)).1;
        self.words = Rect::new(x, y, w, high);
        y = self.words.bottom() + 6.0 * GAP;
        for (field, edit) in &mut self.fields {
            field.focused = edit.focused();
            field.filled = !edit.text().is_empty();
            y += field.place(x, y, w, m) + 4.0 * GAP;
            edit.place(field.editing().then(|| field.edit_rect()), scale);
        }
        let mut at = x;
        for button in &mut self.buttons {
            let wide = button.width(m);
            button.rect = Rect::new(at, y + GAP, wide, fast_ui::theme::CONTROL);
            at += wide + 2.0 * GAP;
        }
    }

    /// Draws it.
    pub fn paint(&self, p: &mut Painter) {
        let (title, words) = self.says();
        let t = p.theme;
        p.text(Text::new(self.title, title, Font::Title, t.text));
        p.text(Text::wrapped(self.words, words, Font::Body, t.text_dim));
        for (field, _) in &self.fields {
            field.paint(p);
        }
        for button in &self.buttons {
            button.paint(p);
        }
    }

    /// Lets typing go to the first field.
    pub fn start(&self) {
        if let Some((_, edit)) = self.fields.first() {
            edit.focus();
        }
    }

    /// Follows the mouse.
    pub fn mouse(&mut self, event: &Event) -> Option<Answer> {
        let mut into = None;
        for (field, edit) in &mut self.fields {
            if field.event(event) == Some(FieldAction::Focus) {
                into = Some(*edit);
            }
        }
        if let Some(edit) = into {
            self.focus_button(None);
            edit.focus();
        }
        if let Event::Down(..) = event {
            self.focus_button(None);
        }
        let hit = (0..self.buttons.len()).filter(|&i| self.buttons[i].event(event));
        hit.last().map(answer)
    }

    fn focus_button(&mut self, at: Option<usize>) {
        for (i, button) in self.buttons.iter_mut().enumerate() {
            button.focus = if at == Some(i) {
                Focus::Keyboard
            } else {
                Focus::None
            };
        }
    }

    /// Follows a key; Tab goes round fields and buttons. `leave` takes the keyboard
    /// out of the fields.
    pub fn key(&mut self, key: Key, shift: bool, leave: impl Fn()) -> Option<Answer> {
        let fields = self.fields.len();
        let field = self.fields.iter().position(|(_, edit)| edit.focused());
        let button = self.buttons.iter().position(|b| b.focus != Focus::None);
        match key {
            Key::Tab => {
                let now = field.or(button.map(|b| b + fields));
                let next = next_focus(now, fields + self.buttons.len(), shift, |_| true)?;
                self.focus_button(next.checked_sub(fields));
                match self.fields.get(next) {
                    Some((_, edit)) => edit.focus(),
                    None => leave(),
                }
                None
            }
            Key::Enter => match field {
                Some(at) if at + 1 < fields => {
                    self.fields[at + 1].1.focus();
                    None
                }
                Some(_) => Some(Answer::Done),
                None => self.press(key),
            },
            _ => self.press(key),
        }
    }

    fn press(&mut self, key: Key) -> Option<Answer> {
        let at = self.buttons.iter().position(|b| b.focus != Focus::None)?;
        self.buttons[at].event(&Event::Key(key)).then(|| answer(at))
    }

    /// The secret typed, if it can be right; otherwise the form says why not.
    pub fn secret(&mut self) -> Option<Zeroizing<String>> {
        let typed: Vec<_> = self.fields.iter().map(|(_, edit)| edit.text()).collect();
        let first = typed.first()?;
        let wrong = if first.is_empty() {
            Some((0, "請先輸入。"))
        } else if self.ask == Ask::New && first.chars().count() < 12 {
            Some((0, "主密碼至少要 12 個字。"))
        } else if typed.get(1).is_some_and(|again| again != first) {
            Some((1, "兩次輸入的主密碼不一樣。"))
        } else {
            None
        };
        for (field, _) in &mut self.fields {
            field.error = None;
        }
        if let Some((at, why)) = wrong {
            self.fields[at].0.error = Some(why.into());
            self.fields[at].1.focus();
            return None;
        }
        let secret = typed.into_iter().next()?;
        Some(match self.ask {
            Ask::Recovery => tidy(&secret),
            _ => secret,
        })
    }

    /// Takes the secrets out of the fields.
    pub fn clear(&self) {
        for (_, edit) in &self.fields {
            edit.set("");
            edit.place(None, 1.0);
        }
    }
}

/// A recovery key as it was shown: written by hand and typed again, it may have other
/// spaces, lines and case.
fn tidy(typed: &str) -> Zeroizing<String> {
    let mut key = Zeroizing::new(String::with_capacity(2 * typed.len()));
    let parts = typed.chars().filter(|c| !c.is_whitespace() && *c != '-');
    for (i, c) in parts.enumerate() {
        if i > 0 && i % 4 == 0 {
            key.push('-');
        }
        key.push(c.to_ascii_uppercase());
    }
    key
}

fn answer(button: usize) -> Answer {
    if button == 0 {
        Answer::Done
    } else {
        Answer::Other
    }
}

/// What a notice stands before.
pub enum Then {
    /// The recovery key was shown once; the notes come next.
    Key(Box<Work>),
    /// The vault is older than it was: go on with it, or only look.
    Older(Box<Work>),
    /// Nothing can be done here; the window closes.
    Close,
}

/// Something that has to be read before going on.
pub struct Notice {
    card: Card,
    key: Option<Zeroizing<String>>,
    place: Rect,
    /// What comes next.
    pub then: Then,
}

impl Notice {
    /// Shows the recovery key this once.
    pub fn key(key: Zeroizing<String>, work: Box<Work>) -> Notice {
        let card = Card::new(
            CardKind::Info,
            "請抄下復原金鑰",
            "忘記主密碼時，只有它能打開你的筆記。這個畫面只會出現一次，程式不會另外留存。",
            "抄在紙上，和電腦分開放。不要拍照上傳，也不要存在這台電腦。",
            vec![Button::new("已經抄好，開始使用", ButtonKind::Primary)],
        );
        let mut notice = Notice::new(card, Some(key), Then::Key(work));
        // Enter is still down from the form, and must not take the key away unseen.
        for button in &mut notice.card.buttons {
            button.focus = Focus::None;
        }
        notice
    }

    /// Asks whether to go on with an older vault.
    pub fn older(which: &str, work: Box<Work>) -> Notice {
        let card = Card::new(
            CardKind::Warning,
            &format!("{which}比上次開啟時舊，或內容不同"),
            "可能是還原了備份，也可能是檔案被換掉。最近的修改也許不在裡面。",
            "如果剛還原過備份，可以繼續使用。不確定時請先只看，不會更動任何檔案。",
            vec![
                Button::new("先只看，不修改", ButtonKind::Primary),
                Button::new("繼續使用這份", ButtonKind::Normal),
            ],
        );
        Notice::new(card, None, Then::Older(work))
    }

    /// Tells why there is nothing to open.
    pub fn failed(reason: &str) -> Notice {
        let card = Card::new(
            CardKind::Error,
            "無法開啟筆記",
            reason,
            "沒有更動任何檔案。",
            vec![Button::new("關閉", ButtonKind::Primary)],
        );
        Notice::new(card, None, Then::Close)
    }

    fn new(mut card: Card, key: Option<Zeroizing<String>>, then: Then) -> Notice {
        if let Some(button) = card.buttons.first_mut() {
            button.focus = Focus::Pointer;
        }
        Notice {
            card,
            key,
            place: Rect::default(),
            then,
        }
    }

    /// Places it in the middle.
    pub fn layout(&mut self, bounds: Rect, m: &Renderer) {
        let w = (WIDTH + 60.0).min(bounds.w - 8.0 * GAP).max(1.0);
        let x = bounds.x + ((bounds.w - w) / 2.0).floor();
        let y = (bounds.h * 0.18).floor();
        let above = if self.key.is_some() { 64.0 } else { 0.0 };
        self.place = Rect::new(x, y, w, 48.0);
        self.card.place(x, y + above, w, m);
    }

    /// Draws it.
    pub fn paint(&self, p: &mut Painter) {
        if let Some(key) = &self.key {
            let t = p.theme;
            p.fill(self.place, fast_ui::theme::CORNER, t.control);
            p.frame(self.place, fast_ui::theme::CORNER, 1.0, t.border);
            let text = Text::new(self.place, key, Font::Mono, t.text);
            p.text(text.centered().sensitive());
        }
        self.card.paint(p);
    }

    /// Follows the mouse: the button that was clicked.
    pub fn mouse(&mut self, event: &Event) -> Option<usize> {
        self.card.event(event)
    }

    /// Follows a key: the button that was pressed.
    pub fn key_down(&mut self, key: Key, shift: bool) -> Option<usize> {
        let buttons = &mut self.card.buttons;
        let now = buttons.iter().position(|b| b.focus != Focus::None);
        if key == Key::Tab {
            let next = next_focus(now, buttons.len(), shift, |_| true);
            for (i, button) in buttons.iter_mut().enumerate() {
                button.focus = if next == Some(i) {
                    Focus::Keyboard
                } else {
                    Focus::None
                };
            }
            return None;
        }
        let at = now?;
        buttons.get_mut(at)?.event(&Event::Key(key)).then_some(at)
    }
}
