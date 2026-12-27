//! What is said for a moment: a toast, and a box of as many rows as it takes for words that
//! its one line would cut off.

use std::time::{Duration, Instant};

use fast_ui::input::Event;
use fast_ui::paint::{Font, Measure, Painter, Rect, Text};
use fast_ui::theme::{CORNER, GAP};
use fast_ui::widgets::{Button, ButtonKind, Toast};

use crate::decide::{box_place, clauses, long_stay, STILL};

/// What the toast says beside a button when no part of the words fits there.
const ABOVE: &str = "詳見上方";
/// Room inside the box around its words.
const INNER: f32 = 2.0 * GAP;
/// How long a toast stays without and with a button, unless set otherwise.
const STAY: (Duration, Duration) = (Duration::from_secs(4), Duration::from_secs(8));

/// What was said, while it may still turn out to be too long for the toast.
struct Fresh {
    words: String,
    action: Option<String>,
    secret: bool,
    at: Instant,
}

/// What the box shows.
struct Long {
    words: String,
    secret: bool,
    /// A second press is waited for.
    asks: bool,
    until: Instant,
    rect: Rect,
    /// How high all of the words are.
    needed: f32,
}

/// The messages of one window or column.
pub struct Says {
    toast: Toast,
    /// The words the toast was given.
    #[cfg(feature = "test-hooks")]
    short: String,
    fresh: Option<Fresh>,
    long: Option<Long>,
    stay: (Duration, Duration),
}

impl Default for Says {
    fn default() -> Says {
        Says {
            toast: Toast::default(),
            #[cfg(feature = "test-hooks")]
            short: String::new(),
            fresh: None,
            long: None,
            stay: STAY,
        }
    }
}

impl Says {
    /// Says something in place of anything else. Call [`Says::place`] after.
    pub fn show(&mut self, words: &str, action: Option<&str>, now: Instant) {
        self.say(words, action, false, now);
    }

    /// The same for words that must not be remembered by what draws them.
    pub fn show_sensitive(&mut self, words: &str, action: Option<&str>, now: Instant) {
        self.say(words, action, true, now);
    }

    fn say(&mut self, words: &str, action: Option<&str>, secret: bool, now: Instant) {
        self.long = None;
        self.put(words, action, secret, now);
        self.fresh = Some(Fresh {
            words: words.to_string(),
            action: action.map(str::to_string),
            secret,
            at: now,
        });
    }

    fn put(&mut self, words: &str, action: Option<&str>, secret: bool, now: Instant) {
        #[cfg(feature = "test-hooks")]
        {
            self.short = words.to_string();
        }
        if secret {
            self.toast.show_sensitive(words, action, now);
        } else {
            self.toast.show(words, action, now);
        }
    }

    /// Asks for a second press; the words stay as long as one is waited for.
    pub fn ask(&mut self, words: &str, now: Instant) {
        self.hide();
        self.long = Some(Long {
            words: words.to_string(),
            secret: false,
            asks: true,
            until: now + STILL,
            rect: Rect::default(),
            needed: 0.0,
        });
    }

    /// Whether these words still ask.
    pub fn asked(&self, words: &str, now: Instant) -> bool {
        let long = self.long.as_ref();
        long.is_some_and(|long| long.asks && long.words == words && now < long.until)
    }

    /// Sets the times of the system, for what is said from now on.
    pub fn set_stay(&mut self, plain: Duration, with_action: Duration) {
        self.stay = (plain, with_action);
        self.toast.set_stay(plain, with_action);
    }

    /// No second press is waited for any more, as what it was about is off the screen.
    pub fn unask(&mut self) {
        self.long = self.long.take().filter(|long| !long.asks);
    }

    /// Takes everything away.
    pub fn hide(&mut self) {
        self.toast.hide();
        #[cfg(feature = "test-hooks")]
        {
            self.short = String::new();
        }
        (self.fresh, self.long) = (None, None);
    }

    /// Takes the button of the toast from the keyboard; see [`Toast::take_action`].
    pub fn take_action(&mut self) -> bool {
        let taken = self.toast.take_action();
        if taken {
            (self.fresh, self.long) = (None, None);
        }
        taken
    }

    /// The toast at the bottom of `bounds`, the box above it and no higher than `column`.
    pub fn place(&mut self, bounds: Rect, column: Rect, m: &dyn Measure) {
        self.split(bounds, m);
        self.toast.place(bounds, m);
        let open = self.toast.is_open();
        let toast = self.toast.rect();
        let Some(long) = &mut self.long else {
            return;
        };
        let w = (bounds.w - 4.0 * GAP).max(1.0);
        let wrap = Some((w - 2.0 * INNER).max(1.0));
        let high = match long.secret {
            true => m.measure_sensitive(&long.words, Font::Body, wrap),
            false => m.measure(&long.words, Font::Body, wrap),
        };
        long.needed = high.1.ceil() + 2.0 * INNER;
        let foot = match open {
            true => toast.y - GAP,
            false => bounds.bottom() - 4.0 * GAP,
        };
        let (y, h) = box_place(foot, column.y, long.needed);
        long.rect = Rect::new(bounds.x + 2.0 * GAP, y, w, h);
    }

    /// Moves what does not fit in the line of the toast to the box.
    fn split(&mut self, bounds: Rect, m: &dyn Measure) {
        if !self.toast.is_open() {
            return;
        }
        let Some(fresh) = &self.fresh else {
            return;
        };
        // As wide as the toast makes its words at most.
        let pad = 3.0 * GAP;
        let button = fresh.action.as_ref().map_or(0.0, |label| {
            Button::new(label, ButtonKind::Normal).width(m) + pad
        });
        let room = (bounds.w - 4.0 * GAP).clamp(0.0, 480.0) - 2.0 * pad - button;
        let secret = fresh.secret;
        let fits = move |words: &str| {
            let size = match secret {
                true => m.measure_sensitive(words, Font::Body, None),
                false => m.measure(words, Font::Body, None),
            };
            size.0.ceil() <= room
        };
        if fits(&fresh.words) {
            return;
        }
        let Some(fresh) = self.fresh.take() else {
            return;
        };
        let (plain, with_action) = self.stay;
        let (rest, stay) = match &fresh.action {
            None => {
                self.toast.hide();
                #[cfg(feature = "test-hooks")]
                {
                    self.short = String::new();
                }
                (fresh.words.as_str(), plain)
            }
            Some(label) => {
                let cut = clauses(&fresh.words).find(|(head, _)| fits(head));
                let (head, rest) = cut.unwrap_or((ABOVE, fresh.words.as_str()));
                self.put(head, Some(label), fresh.secret, fresh.at);
                (rest, with_action)
            }
        };
        self.long = Some(Long {
            words: rest.to_string(),
            secret: fresh.secret,
            asks: false,
            until: fresh.at + long_stay(stay),
            rect: Rect::default(),
            needed: 0.0,
        });
    }

    /// Follows the mouse; true when the button of the toast is clicked.
    pub fn event(&mut self, event: &Event, now: Instant) -> bool {
        let picked = self.toast.event(event, now);
        if picked {
            (self.fresh, self.long) = (None, None);
        }
        picked
    }

    /// Whether a point is on the toast or the box.
    pub fn covers(&self, x: f32, y: f32) -> bool {
        self.toast.is_open() && self.toast.rect().contains(x, y)
            || self
                .long
                .as_ref()
                .is_some_and(|long| long.rect.contains(x, y))
    }

    /// Takes away what is due.
    pub fn tick(&mut self, now: Instant) {
        self.toast.tick(now);
        if !self.toast.is_open() {
            self.fresh = None;
            #[cfg(feature = "test-hooks")]
            {
                self.short = String::new();
            }
        }
        self.long = self.long.take().filter(|long| now < long.until);
    }

    /// When to call [`Says::tick`] next.
    pub fn wake(&self, now: Instant) -> Option<Instant> {
        let long = self.long.as_ref().map(|long| long.until.max(now));
        self.toast.wake(now).into_iter().chain(long).min()
    }

    /// Draws both.
    pub fn paint(&self, p: &mut Painter) {
        self.toast.paint(p);
        let Some(long) = &self.long else {
            return;
        };
        let t = p.theme;
        let rect = long.rect;
        p.fill(rect, CORNER, t.surface);
        p.frame(rect, CORNER, 1.0, t.border);
        let w = (rect.w - 2.0 * INNER).max(1.0);
        let h = (rect.h - 2.0 * INNER).max(1.0);
        let place = Rect::new(rect.x + INNER, rect.y + INNER, w, h);
        let words = Text::wrapped(place, &long.words, Font::Body, t.text);
        p.text(if long.secret {
            words.sensitive()
        } else {
            words
        });
    }

    /// The words of the toast, those of the box, whether the box holds them as secret,
    /// where the box is and how high all of its words are; for tests.
    #[cfg(feature = "test-hooks")]
    #[allow(clippy::type_complexity)]
    pub fn shown(&self) -> (Option<&str>, Option<(&str, bool, Rect, f32)>) {
        let toast = self.toast.is_open().then_some(self.short.as_str());
        let long = self.long.as_ref();
        let long = long.map(|l| (l.words.as_str(), l.secret, l.rect, l.needed));
        (toast, long)
    }
}
