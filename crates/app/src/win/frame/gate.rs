//! What is shown before the notes: making a vault, unlocking it, waiting, and what
//! has to be read first.

use fast_ui::d2d::Renderer;
use fast_ui::input::{Event, Key};
use fast_ui::paint::{Font, Painter, Rect, Text};
use fast_ui::theme::{CONTROL, GAP};
use fast_ui::widgets::{next_focus, Button, ButtonKind, Card, CardKind, Field, FieldAction, Focus};
use fastnotes_vault::quick::MIN_SHORT_CHARS;
use fastnotes_vault::ErrorKind;
use windows::Win32::UI::WindowsAndMessaging::WHEEL_DELTA;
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
    /// The master password of a backup.
    Restore,
    /// The recovery key of a backup.
    RestoreKey,
    /// The original master password and a new one for a separate vault.
    Rescue,
    /// The original recovery key and a new master password for that vault.
    RescueKey,
    /// The short password that was chosen when the notes were last unlocked in full.
    Quick,
    /// The master password and a new one, twice.
    Change,
    /// The recovery key and a new master password, twice.
    ChangeByKey,
    /// Something to be kept while the notes are locked.
    Jot,
}

impl Ask {
    /// Whether it is for a backup.
    pub fn restores(self) -> bool {
        matches!(self, Ask::Restore | Ask::RestoreKey)
    }

    /// Whether the original notes are only to be read.
    pub fn rescues(self) -> bool {
        matches!(self, Ask::Rescue | Ask::RescueKey)
    }

    /// Whether it is for a new master password.
    pub fn changes(self) -> bool {
        matches!(self, Ask::Change | Ask::ChangeByKey)
    }

    fn by_key(self) -> bool {
        matches!(
            self,
            Ask::Recovery | Ask::RestoreKey | Ask::RescueKey | Ask::ChangeByKey
        )
    }

    /// Whether a short password can be chosen with it.
    pub fn shortens(self) -> bool {
        matches!(self, Ask::Password | Ask::Recovery)
    }

    /// The other way to unlock the same.
    pub fn other(self) -> Ask {
        match self {
            Ask::New => Ask::New,
            Ask::Password => Ask::Recovery,
            Ask::Recovery | Ask::Quick => Ask::Password,
            Ask::Restore => Ask::RestoreKey,
            Ask::RestoreKey => Ask::Restore,
            Ask::Rescue => Ask::RescueKey,
            Ask::RescueKey => Ask::Rescue,
            Ask::Change => Ask::ChangeByKey,
            Ask::ChangeByKey => Ask::Change,
            Ask::Jot => Ask::Jot,
        }
    }
}

/// What came of an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The form was filled in.
    Done,
    /// The other way to unlock was chosen.
    Other,
    /// The notes are to come from a backup.
    Restore,
    /// Read what can be read into a new vault.
    Rescue,
    /// Open a vault made by an earlier rescue.
    OpenRescued,
    /// Another master password is wanted.
    Change,
    /// Something is to be jotted down, without unlocking.
    Jot,
    /// An older backup is wanted.
    Earlier,
    /// Nothing is to be restored or changed.
    Leave,
}

/// What a form offers besides what it asks for.
#[derive(Clone, Copy, Debug)]
pub struct Offers {
    /// No notes are kept in memory, so that others can be restored in their place or the
    /// password changed.
    pub closed: bool,
    /// Only the original vault offers to rescue or switch vaults.
    pub original: bool,
    /// Something can be jotted down while the notes are locked.
    pub jots: bool,
}

/// A form with up to three fields for secrets.
pub struct Gate {
    /// What it asks for.
    pub ask: Ask,
    fields: Vec<(Field, Edit)>,
    buttons: Vec<Button>,
    /// What each button stands for.
    answers: Vec<Answer>,
    says: (&'static str, String),
    title: Rect,
    words: Rect,
    /// How high all of the words are, for tests.
    #[cfg(feature = "test-hooks")]
    needed: f32,
}

impl Gate {
    /// The form, with what went wrong the last time. `about` tells which backup it is
    /// for, or what was done just now. The fields are secrets but the one for `jot`.
    pub fn new(
        ask: Ask,
        mut edits: [Edit; 3],
        jot: Edit,
        about: &str,
        offers: Offers,
        error: Option<&str>,
    ) -> Gate {
        let closed = offers.closed;
        const KEY: &str = "復原金鑰（九組，每組四個字）";
        const NEW: &str = "新的主密碼（至少 12 個字）";
        const SHORT: &str = "短密碼（可不填，至少 6 個字）";
        let labels: &[&str] = match ask {
            Ask::New => &["主密碼（至少 12 個字）", "再輸入一次"],
            Ask::Password if closed => &["主密碼", SHORT],
            Ask::Recovery if closed => &[KEY, SHORT],
            Ask::Password => &["主密碼"],
            Ask::Quick => &["短密碼"],
            Ask::Restore => &["備份當時的主密碼"],
            Ask::Recovery | Ask::RestoreKey => &[KEY],
            Ask::Rescue => &["原庫的主密碼", NEW, "再輸入一次新的"],
            Ask::RescueKey => &["原庫的復原金鑰（九組，每組四個字）", NEW, "再輸入一次新的"],
            Ask::Change => &["目前的主密碼", NEW, "再輸入一次新的"],
            Ask::ChangeByKey => &[KEY, NEW, "再輸入一次新的"],
            Ask::Jot => &["要記的事"],
        };
        jot.set("");
        jot.place(None, 1.0);
        if ask == Ask::Jot {
            edits[0] = jot;
        }
        let fields = labels
            .iter()
            .zip(edits)
            .enumerate()
            .map(|(i, (label, edit))| {
                let masked = ask != Ask::Jot && (i > 0 || !ask.by_key());
                let mut field = Field::new("");
                field.label = (*label).into();
                field.masked = masked;
                edit.set("");
                if ask != Ask::Jot {
                    edit.hide_text(masked);
                }
                (field, edit)
            });
        let mut fields: Vec<_> = fields.collect();
        if let Some((field, _)) = fields.first_mut() {
            field.error = error.map(str::to_string);
        }
        let first = match ask {
            Ask::New => "建立筆記庫",
            Ask::Password | Ask::Recovery | Ask::Quick => "解鎖",
            Ask::Restore | Ask::RestoreKey => "還原",
            Ask::Rescue | Ask::RescueKey => "開始救援",
            Ask::Change => "更改主密碼",
            Ask::ChangeByKey => "設定新的主密碼",
            Ask::Jot => "記下",
        };
        let other = match ask.by_key() || ask == Ask::Quick {
            true => "改用主密碼",
            false => "改用復原金鑰",
        };
        let change = match ask {
            Ask::Recovery => "設定新的主密碼",
            _ => "更改主密碼",
        };
        let unlocks = ask.shortens();
        let original = offers.original && closed;
        let more = [
            (!matches!(ask, Ask::New | Ask::Jot), Answer::Other, other),
            (
                (unlocks || ask == Ask::Quick) && offers.jots,
                Answer::Jot,
                "先記一筆",
            ),
            (unlocks && closed, Answer::Change, change),
            (
                (unlocks || ask == Ask::New) && original,
                Answer::Restore,
                "從備份還原",
            ),
            (unlocks && original, Answer::Rescue, "救援到新庫"),
            (
                (unlocks || ask == Ask::New) && original,
                Answer::OpenRescued,
                "開啟救援庫",
            ),
            (ask.restores(), Answer::Earlier, "更早的一份"),
            (
                ask.restores() || ask.rescues() || ask.changes() || ask == Ask::Jot,
                Answer::Leave,
                "取消",
            ),
        ];
        let mut buttons = vec![Button::new(first, ButtonKind::Primary)];
        let mut answers = vec![Answer::Done];
        for (_, answer, label) in more.into_iter().filter(|(shown, ..)| *shown) {
            buttons.push(Button::new(label, ButtonKind::Normal));
            answers.push(answer);
        }
        Gate {
            ask,
            fields,
            buttons,
            answers,
            says: says(ask, about),
            title: Rect::default(),
            words: Rect::default(),
            #[cfg(feature = "test-hooks")]
            needed: 0.0,
        }
    }

    /// Which folder choices are still available after a dialog.
    pub fn offers(&self, answer: Answer) -> bool {
        self.answers.contains(&answer)
    }

    /// What is under the title and what went wrong, for tests.
    #[cfg(feature = "test-hooks")]
    pub fn told(&self) -> String {
        let error = self
            .fields
            .first()
            .and_then(|(field, _)| field.error.clone());
        format!("{}{}", self.says.1, error.unwrap_or_default())
    }

    /// Tells what went wrong.
    pub fn refuse(&mut self, why: &str) {
        if let Some((field, _)) = self.fields.first_mut() {
            field.error = Some(why.into());
        }
    }

    /// Places everything in the middle. Where there is not room for all of it, the column
    /// gets wider, then begins higher up, and then the words get less, never the fields
    /// and buttons.
    pub fn layout(&mut self, bounds: Rect, scale: f32, m: &Renderer) {
        let most = (bounds.w - 8.0 * GAP).max(1.0);
        let above = Font::Title.line() + 2.0 * GAP;
        let mut w = WIDTH.min(most);
        let (wanted, room) = loop {
            let x = bounds.x + ((bounds.w - w) / 2.0).floor();
            let wanted = fast_ui::paint::Measure::measure(m, &self.says.1, Font::Body, Some(w)).1;
            // Under the words.
            let mut below = 6.0 * GAP;
            for (field, edit) in &mut self.fields {
                field.focused = edit.focused();
                field.filled = !edit.text().is_empty();
                below += field.place(x, 0.0, w, m) + 4.0 * GAP;
            }
            below += self.flow(x, 0.0, w, m);
            let room = bounds.h - 2.0 * GAP - above - below;
            if wanted <= room || w >= most {
                break (wanted, room);
            }
            w = most;
        };
        let x = bounds.x + ((bounds.w - w) / 2.0).floor();
        let top = (bounds.h * 0.18).min(2.0 * GAP + room - wanted);
        let top = top.max(2.0 * GAP).floor();
        self.title = Rect::new(x, top, w, Font::Title.line());
        let mut y = top + above;
        let mut high = wanted;
        if wanted > room + 2.0 * GAP - top {
            // Whole lines only.
            let line = Font::Body.line();
            high = ((room + 2.0 * GAP - top) / line).floor().max(0.0) * line;
        }
        self.words = Rect::new(x, y, w, high);
        #[cfg(feature = "test-hooks")]
        {
            self.needed = wanted;
        }
        y = self.words.bottom() + 6.0 * GAP;
        for (field, edit) in &mut self.fields {
            y += field.place(x, y, w, m) + 4.0 * GAP;
            edit.place(field.editing().then(|| field.edit_rect()), scale);
        }
        self.flow(x, y, w, m);
    }

    /// Places the buttons in rows from `y` on, and tells how much of the height they take.
    fn flow(&mut self, x: f32, mut y: f32, w: f32, m: &Renderer) -> f32 {
        let from = y;
        let mut at = x;
        for button in &mut self.buttons {
            let wide = button.width(m);
            if at > x && at + wide > x + w {
                (at, y) = (x, y + CONTROL + 2.0 * GAP);
            }
            button.rect = Rect::new(at, y + GAP, wide, CONTROL);
            at += wide + 2.0 * GAP;
        }
        match self.buttons.is_empty() {
            true => 0.0,
            false => y - from + GAP + CONTROL,
        }
    }

    /// Where the words are and how high all of them are, and what is around all that is
    /// placed, each as left, top, width and height; for tests.
    #[cfg(feature = "test-hooks")]
    pub fn places(&self) -> ([f32; 4], f32, [f32; 4]) {
        let fields = self.fields.iter().map(|(field, _)| field.box_rect());
        let buttons = self.buttons.iter().map(|button| button.rect);
        let all = fields
            .chain(buttons)
            .chain([self.title, self.words])
            .collect::<Vec<_>>();
        let least = |of: fn(&Rect) -> f32| all.iter().map(of).fold(f32::MAX, f32::min);
        let most = |of: fn(&Rect) -> f32| all.iter().map(of).fold(f32::MIN, f32::max);
        let (left, top) = (least(|r| r.x), least(|r| r.y));
        let around = [
            left,
            top,
            most(|r| r.right()) - left,
            most(|r| r.bottom()) - top,
        ];
        let words = self.words;
        ([words.x, words.y, words.w, words.h], self.needed, around)
    }

    /// Draws it.
    pub fn paint(&self, p: &mut Painter) {
        let (title, words) = &self.says;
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

    /// A cancelled form borrowed these same controls and may have unmasked the first.
    pub fn resume(&mut self) {
        self.focus_button(None);
        for (field, edit) in &self.fields {
            edit.hide_text(field.masked);
        }
        self.start();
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
        self.answers.get(hit.last()?).copied()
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
                // The short password can be left out, so nobody is led to it.
                Some(at) if at + 1 < fields && !self.ask.shortens() => {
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
        self.buttons[at]
            .event(&Event::Key(key))
            .then(|| self.answers.get(at).copied())?
    }

    /// The secret typed, and the new master password or the short one that was chosen, if
    /// they can be right; otherwise the form says why not.
    pub fn secrets(&mut self) -> Option<(Zeroizing<String>, Option<Zeroizing<String>>)> {
        let typed: Vec<_> = self.fields.iter().map(|(_, edit)| edit.text()).collect();
        // Where the new password is; it is typed once more in the next field.
        let new = typed.len().checked_sub(2).filter(|_| !self.ask.shortens());
        let empty = typed.iter().position(|typed| typed.is_empty());
        let short = typed.get(1).filter(|_| self.ask.shortens());
        let wrong = if let Some(at) = empty.filter(|at| *at == 0 || short.is_none()) {
            Some((at, "請先輸入。"))
        } else if short.is_some_and(|short| (1..MIN_SHORT_CHARS).contains(&short.chars().count())) {
            Some((1, "短密碼至少要 6 個字；不用的話請留空。"))
        } else if new.is_some_and(|at| typed[at].chars().count() < 12) {
            Some((new?, "主密碼至少要 12 個字。"))
        } else if new.is_some_and(|at| typed[at] != typed[at + 1]) {
            Some((new? + 1, "兩次輸入的主密碼不一樣。"))
        } else if self.ask == Ask::Change && typed[0] == typed[1] {
            Some((1, "新的主密碼和目前的一樣。"))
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
        let mut typed = typed.into_iter();
        let secret = typed.next()?;
        let new = typed
            .next()
            .filter(|new| self.ask != Ask::New && !new.is_empty());
        Some(match self.ask {
            ask if ask.by_key() => (tidy(&secret), new),
            _ => (secret, new),
        })
    }

    /// Empties the fields and leaves them where they are.
    pub fn empty(&self) {
        for (_, edit) in &self.fields {
            edit.set("");
        }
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

/// The title and what is under it.
fn says(ask: Ask, about: &str) -> (&'static str, String) {
    match ask {
        Ask::Password | Ask::Quick if !about.is_empty() => ("解鎖筆記", about.into()),
        Ask::Recovery if !about.is_empty() => ("用復原金鑰解鎖", about.into()),
        Ask::Change | Ask::ChangeByKey if !about.is_empty() => {
            (if ask == Ask::Change { "更改主密碼" } else { "設定新的主密碼" }, about.into())
        }
        Ask::Jot => (
            "先記一筆",
            "不用解鎖就能寫。內容會加密存放，寫下後在這裡看不到，下次解鎖時自動成為一則筆記。".into(),
        ),
        Ask::New => (
            "建立你的筆記庫",
            "筆記全部加密存在這台電腦，不會連上網路。主密碼忘記時只能用復原金鑰開啟，沒有其他辦法。".into(),
        ),
        Ask::Password => (
            "解鎖筆記",
            "輸入主密碼以開啟筆記庫。也填短密碼的話，之後鎖定時用它就能解鎖，直到電腦睡眠或程式關閉。短密碼不存檔，只能防止旁人順手打開。".into(),
        ),
        Ask::Quick => (
            "解鎖筆記",
            "輸入剛才設定的短密碼。".into(),
        ),
        Ask::Recovery => (
            "用復原金鑰解鎖",
            "輸入建立筆記庫時抄下的復原金鑰，包含中間的橫線。忘記主密碼時，請按「設定新的主密碼」。".into(),
        ),
        Ask::Change | Ask::ChangeByKey => (
            if ask == Ask::Change { "更改主密碼" } else { "設定新的主密碼" },
            "更改後短密碼會清除，復原金鑰不變。舊備份仍要用備份當時的主密碼或復原金鑰開啟。".into(),
        ),
        Ask::Rescue | Ask::RescueKey => (
            "救援到新庫",
            "原庫不變。請避開同步資料夾。新庫未驗證，可能不完整或含已刪除的筆記。".into(),
        ),
        Ask::Restore | Ask::RestoreKey => (
            "從備份還原",
            format!("{about}。這台電腦上原來的筆記會整份移到旁邊保留，不會刪除。只想找回幾則時，請取消，解鎖後用「今天」頁的「備份」。"),
        ),
    }
}

/// What a notice stands before.
pub enum Then {
    /// The recovery key was shown once; the notes come next.
    Key(Box<Work>),
    /// Both versions of the notice survive resizing, without a copy of the key.
    Rescued { full: String, brief: String },
    /// The vault is older than it was: go on with it, or only look.
    Older(Box<Work>),
    /// What a restore did not bring along. Page zero is the short overview,
    /// followed by each detail. None when all the text fits at once.
    Left {
        full: String,
        page: Option<usize>,
        wheel: i32,
        work: Box<Work>,
        write: bool,
        confirmed: bool,
        said: Option<String>,
    },
    /// Close, with the option of choosing a folder only at the original vault.
    Close {
        original: Option<String>,
        rescue: bool,
    },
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
        Notice::show_key(card, key, Then::Key(work))
    }

    /// Shows the result before asking for the new master password.
    pub fn rescued(full: String, brief: String, key: Zeroizing<String>) -> Notice {
        let card = Card::new(
            CardKind::Warning,
            "救援完成，請抄下新庫的復原金鑰",
            &full,
            "金鑰只顯示這一次。抄好後，請用新主密碼開啟救援庫。",
            vec![Button::new("已抄好，前往解鎖", ButtonKind::Primary)],
        );
        Notice::show_key(card, key, Then::Rescued { full, brief })
    }

    fn show_key(card: Card, key: Zeroizing<String>, then: Then) -> Notice {
        let mut notice = Notice::new(card, Some(key), then);
        // Enter is still down from the form, and must not take the key away unseen.
        for button in &mut notice.card.buttons {
            button.focus = Focus::None;
        }
        notice
    }

    /// Asks whether to go on with an older vault.
    pub fn older(which: &str, said: Option<&str>, work: Box<Work>) -> Notice {
        // What has just happened goes first, as this is all that is shown.
        let said = said.map(|said| format!("{said}。")).unwrap_or_default();
        let card = Card::new(
            CardKind::Warning,
            &format!("{which}比上次開啟時舊，或內容不同"),
            &format!("{said}可能是還原了備份，也可能是檔案被換掉。最近的修改也許不在裡面。"),
            "先只看不會修改筆記，仍會依設定嘗試備份。備份時若仍須確認這份筆記庫或無法完整備份，會保留舊備份。",
            vec![
                Button::new("先只看，不修改", ButtonKind::Primary),
                Button::new("繼續使用這份", ButtonKind::Normal),
            ],
        );
        Notice::new(card, None, Then::Older(work))
    }

    /// Tells what a restore did not bring along.
    pub fn left(
        words: &str,
        work: Box<Work>,
        write: bool,
        confirmed: bool,
        said: Option<String>,
    ) -> Notice {
        let full = format!("{words}。");
        let card = Card::new(
            CardKind::Warning,
            "還原時有內容沒有帶過來",
            &full,
            "按「知道了」以後不再提醒。原來的檔案不會自動刪除。",
            vec![Button::new("知道了", ButtonKind::Primary)],
        );
        let then = Then::Left {
            full,
            page: None,
            wheel: 0,
            work,
            write,
            confirmed,
            said,
        };
        Notice::new(card, None, then)
    }

    /// Tells why there is nothing to open.
    pub fn failed(kind: ErrorKind, reason: &str, original: bool) -> Notice {
        let restore = original && kind != ErrorKind::LinkedData;
        let rescue = restore && kind != ErrorKind::NewerVersion;
        let mut buttons = vec![Button::new("關閉", ButtonKind::Primary)];
        if restore {
            buttons.push(Button::new("從備份還原", ButtonKind::Normal));
        }
        if rescue {
            buttons.push(Button::new("救援到新庫", ButtonKind::Normal));
            buttons.push(Button::new("開啟救援庫", ButtonKind::Normal));
        }
        let next = match kind {
            ErrorKind::LinkedData => "請勿刪除連結指向的檔案。",
            ErrorKind::NewerVersion if restore => {
                "請保留整個筆記庫。更新後仍打不開時，可選「從備份還原」。"
            }
            ErrorKind::NewerVersion => "請保留整個筆記庫，更新後再試。",
            _ if original => "可從備份還原，或將能讀到的內容救援到新庫。",
            _ => "請重新啟動程式，選擇其他救援庫，或從原庫重新救援。",
        };
        let card = Card::new(CardKind::Error, "無法開啟筆記", reason, next, buttons);
        let original = restore.then(|| reason.to_owned());
        Notice::new(card, None, Then::Close { original, rescue })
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

    /// A folder choice must still be offered when the dialog returns.
    pub fn offers(&self, which: Answer) -> bool {
        match self.then {
            Then::Close {
                original: Some(_),
                rescue,
            } => {
                which == Answer::Restore
                    || (rescue && matches!(which, Answer::Rescue | Answer::OpenRescued))
            }
            _ => false,
        }
    }

    /// Keep the reason for opening this notice. Only the last failed
    /// attempt matters; a retry must not keep making the notice longer.
    pub fn folder_refused(&mut self, why: &str) {
        if let Then::Close {
            original: Some(reason),
            ..
        } = &self.then
        {
            self.card.reason = format!("{reason}\n{why}");
        }
    }

    /// Whether the key itself is on screen, without giving it out.
    #[cfg(feature = "test-hooks")]
    pub fn key_visible(&self) -> bool {
        self.key.is_some()
    }

    /// What it says, for tests.
    #[cfg(feature = "test-hooks")]
    pub fn told(&self) -> String {
        let card = &self.card;
        [&card.title, &card.reason, &card.next]
            .map(String::as_str)
            .concat()
    }

    /// Where the card and each of its buttons are, as left, top, width and height; for
    /// tests.
    #[cfg(feature = "test-hooks")]
    pub fn places(&self) -> Vec<[f32; 4]> {
        let card = std::iter::once(self.card.rect());
        let buttons = self.card.buttons.iter().map(|button| button.rect);
        let all = card.chain(buttons);
        all.map(|r| [r.x, r.y, r.w, r.h]).collect()
    }

    /// Places it in the middle.
    pub fn layout(&mut self, bounds: Rect, m: &Renderer) {
        let rescued = matches!(self.then, Then::Rescued { .. });
        // As much as fits is shown of what may be long.
        let long = rescued || matches!(self.then, Then::Left { .. });
        let fit = long || matches!(self.then, Then::Close { .. } | Then::Older(_));
        let wide = if fit { 600.0 } else { WIDTH + 60.0 };
        let w = wide.min(bounds.w - 8.0 * GAP).max(1.0);
        let x = bounds.x + ((bounds.w - w) / 2.0).floor();
        let mut y = (bounds.h * if long { 0.08 } else { 0.18 }).floor();
        let above = if self.key.is_some() { 64.0 } else { 0.0 };
        if let Then::Rescued { full, .. } | Then::Left { full, .. } = &self.then {
            self.card.reason.clone_from(full);
            let short = self.card.place(x, 0.0, w, m) + above + 4.0 * GAP > bounds.h;
            match &mut self.then {
                Then::Rescued { brief, .. } if short => self.card.reason.clone_from(brief),
                Then::Left { full, page, .. } if short => {
                    if page.is_none() {
                        self.card
                            .buttons
                            .push(Button::new("上一頁", ButtonKind::Normal));
                        self.card
                            .buttons
                            .push(Button::new("下一頁", ButtonKind::Normal));
                    }
                    let at = *page.get_or_insert(0);
                    let details = full.split_inclusive('。');
                    let pages = 1 + details.clone().count();
                    let overview = if full.contains("before-restore-") {
                        "請保留 FastNotes 裡以 before-restore- 開頭的資料夾。按「下一頁」或 Page Down 看明細。"
                    } else {
                        "按「下一頁」或 Page Down 查看沒有還原的內容。"
                    };
                    let words = std::iter::once(overview)
                        .chain(details)
                        .nth(at)
                        .unwrap_or(overview);
                    self.card.reason = format!("第 {}／{pages} 頁　{words}", at + 1);
                }
                Then::Left { page, wheel, .. } => {
                    *page = None;
                    *wheel = 0;
                    let buttons = &mut self.card.buttons;
                    if let Some(focus) = buttons
                        .iter()
                        .skip(1)
                        .map(|b| b.focus)
                        .find(|&focus| focus != Focus::None)
                    {
                        buttons[0].focus = focus;
                    }
                    buttons.truncate(1);
                }
                _ => {}
            }
        }
        if fit {
            let height = self.card.place(x, 0.0, w, m);
            let room = bounds.h - above - height - 2.0 * GAP;
            y = y.min(room.floor()).max(0.0);
        }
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

    /// High-resolution wheels can send a fraction of a notch per message.
    /// Keep only the unfinished motion in the current direction.
    pub fn wheel(&mut self, delta: i16) {
        if delta == 0 {
            return;
        }
        if let Then::Left {
            full,
            page: Some(at),
            wheel,
            ..
        } = &mut self.then
        {
            let delta = i32::from(delta);
            if wheel.signum() != delta.signum() {
                *wheel = 0;
            }
            *wheel += delta;
            let pages = -*wheel / WHEEL_DELTA as i32;
            *wheel %= WHEEL_DELTA as i32;
            if pages != 0 {
                *at = at
                    .saturating_add_signed(pages as isize)
                    .min(full.split_inclusive('。').count());
            }
        }
    }

    /// A click or key press starts a fresh page, without acknowledging the notice.
    fn page(&mut self, forward: bool) {
        if let Then::Left { wheel, .. } = &mut self.then {
            *wheel = 0;
            let step = WHEEL_DELTA as i16;
            self.wheel(if forward { -step } else { step });
        }
    }

    /// Only the first button on the restore notice can dismiss it.
    fn action(&mut self, button: usize) -> Option<usize> {
        if button != 0 && matches!(self.then, Then::Left { .. }) {
            self.page(button == 2);
            return None;
        }
        Some(button)
    }

    /// Follows the mouse: the button that was clicked.
    pub fn mouse(&mut self, event: &Event) -> Option<usize> {
        let button = self.card.event(event)?;
        self.action(button)
    }

    /// Follows a key: the button that was pressed.
    pub fn key_down(&mut self, key: Key, shift: bool) -> Option<usize> {
        if matches!(key, Key::PageUp | Key::PageDown) {
            self.page(key == Key::PageDown);
            return None;
        }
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
        buttons.get_mut(at)?.event(&Event::Key(key)).then_some(())?;
        self.action(at)
    }
}

#[test]
fn rescue_notices_keep_the_key_and_buttons_in_view() -> windows::core::Result<()> {
    use fast_ui::paint::Measure;
    use fastnotes_note::library::rescue::Report;

    let renderer = Renderer::with_locale("zh-TW")?;
    let report = Report {
        versions: 12_345,
        files: 4200,
        missing_files: 818,
        unreadable_files: 91,
        newer_files: 16,
        length_conflicts: 320,
        damaged_segments: 150,
        newer_segments: 7,
        no_live: true,
        unreadable_dirs: 1,
        limited: 3,
        rejected: 621,
        conflicts: 2400,
        outside: true,
    };
    let saved = crate::place::Rescued {
        place: crate::place::Place::new(std::path::Path::new("example"), 256 << 20),
        key: Zeroizing::new("X".repeat(44)),
        report,
    };
    let full = saved.words();
    let key_size = renderer.measure_sensitive(&saved.key, Font::Mono, None);
    let mut result = Notice::rescued(full.clone(), saved.brief(), saved.key);
    let mut failed = Notice::failed(ErrorKind::Damaged, &"字".repeat(35), true);
    failed.folder_refused("請換一個資料夾。");
    failed.folder_refused(&"字".repeat(45));
    assert!(!failed.card.reason.contains("請換"));
    assert_eq!(failed.card.reason.chars().count(), 81);
    assert_eq!(failed.card.buttons.len(), 4);
    let mut selected = Notice::failed(ErrorKind::Damaged, &"字".repeat(80), false);
    assert_eq!(selected.card.buttons.len(), 1);
    let mut newer = Notice::failed(ErrorKind::NewerVersion, "檔案標示較新版本。", true);
    assert_eq!(newer.card.buttons.len(), 2);
    assert!(newer.offers(Answer::Restore));
    assert!(!newer.offers(Answer::Rescue) && !newer.offers(Answer::OpenRescued));
    let external = Notice::failed(ErrorKind::NewerVersion, "檔案標示較新版本。", false);
    assert_eq!(external.card.buttons.len(), 1);
    assert!(!external.offers(Answer::Restore));

    // The smallest size is the client area on a 1024 x 768 display at 200%.
    // Grow again to check that fitting a short window did not discard details.
    for (w, h) in [(960., 600.), (624., 440.), (496., 325.), (960., 600.)] {
        let bounds = Rect::new(0., 0., w, h);
        let fits = |r: Rect| r.x >= 0. && r.y >= 0. && r.right() <= w && r.bottom() <= h;
        for notice in [&mut failed, &mut selected, &mut newer, &mut result] {
            notice.layout(bounds, &renderer);
            let card = notice.card.rect();
            assert!(fits(card), "{card:?} in {bounds:?}");
            for button in &notice.card.buttons {
                let r = button.rect;
                assert!(fits(r) && r.x >= card.x && r.y >= card.y);
                assert!(r.right() <= card.right() && r.bottom() <= card.bottom());
            }
        }
        assert!(result.key.is_some() && fits(result.place));
        assert!(key_size.0 <= result.place.w && key_size.1 <= result.place.h);
        assert!(result.place.bottom() <= result.card.rect().y);
        let words = &result.card.reason;
        for part in [
            "FastNotes-救援-未驗證",
            "12345",
            "4200",
            "缺",
            "速記",
            "團隊資料",
        ] {
            assert!(words.contains(part));
        }
        if h == 325. {
            assert!(words.contains("救援說明"));
        } else {
            assert_eq!(words, &full);
        }
    }
    Ok(())
}
