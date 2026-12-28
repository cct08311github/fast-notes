//! What the window decides, kept apart from it so that it can be tested without Windows.

use std::time::{Duration, Instant};

use fastnotes_core::id::Id;

/// Where the keyboard is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Typing {
    /// The text of a note.
    Note,
    /// A line to type in.
    Line,
    /// Anything else: a list, a button.
    Elsewhere,
}

const ENTER: u16 = 0x0d;
const SPACE: u16 = 0x20;
const DELETE: u16 = 0x2e;

/// Whether a key that repeats because it is held down is to do nothing: outside of text
/// Enter, Space and Delete press something, which holding must not do again and again.
/// In a line Enter does that as well.
pub fn ignores_repeat(key: u16, at: Typing) -> bool {
    match key {
        ENTER => at != Typing::Note,
        SPACE | DELETE => at == Typing::Elsewhere,
        _ => false,
    }
}

/// Whether a typed unit is not text: Ctrl+I types a tab.
pub fn drops_char(unit: u16, ctrl_without_alt: bool) -> bool {
    unit == 9 && ctrl_without_alt
}

/// The text that a UTF-16 unit completes. The first half of a pair is kept in `high` until
/// the second comes; if something else comes, only the half is lost.
pub fn typed_text(high: &mut Option<u16>, unit: u16) -> Option<String> {
    if (0xd800..0xdc00).contains(&unit) {
        *high = Some(unit);
        return None;
    }
    let first = high.take().filter(|_| (0xdc00..0xe000).contains(&unit));
    let units: Vec<u16> = first.into_iter().chain([unit]).collect();
    String::from_utf16(&units).ok()
}

/// A text as it goes to the clipboard: with both bytes of a line break, which other
/// programs of Windows expect, and ended by the only zero in it, as the text would be cut
/// at any other.
pub fn clipboard_units(text: &str) -> Vec<u16> {
    let text = text.replace('\0', "").replace('\n', "\r\n");
    text.encode_utf16().chain([0]).collect()
}

/// Two presses closer than this are one, made by accident.
const TWICE: Duration = Duration::from_millis(700);
/// The second press has to come within this time, which is also how long it is asked.
pub const STILL: Duration = Duration::from_secs(10);

/// What has to be asked for twice before it is done.
#[derive(Debug, Default)]
pub struct Sure(Option<(Id, Instant)>);

impl Sure {
    /// Asks for it with this note; true if that was the second time.
    /// What is no longer shown was not read, so it is asked anew.
    pub fn again(&mut self, id: Id, now: Instant, shown: bool) -> bool {
        if let Some((asked, at)) = self.0.filter(|_| shown) {
            let since = now.saturating_duration_since(at);
            if asked == id && by_accident(since) {
                return false;
            }
            if asked == id && since <= STILL {
                self.0 = None;
                return true;
            }
        }
        self.0 = Some((id, now));
        false
    }
}

/// Whether a press this long after the one before is part of it.
pub(crate) fn by_accident(since: Duration) -> bool {
    since < TWICE
}

/// Since the user was told that pressing once more does it all the same.
#[derive(Debug, Default)]
pub struct Warned(Option<Instant>);

impl Warned {
    /// They were told of it just now.
    pub fn told(&mut self, now: Instant) {
        self.0 = Some(now);
    }

    /// Whether this press came too soon for the words to have been read, so that it does
    /// not count.
    pub fn too_soon(&self, now: Instant) -> bool {
        self.0
            .is_some_and(|at| by_accident(now.saturating_duration_since(at)))
    }
}

/// What becomes of the open note once something was taken in from the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    /// It was removed.
    Gone,
    /// It is to be shown as it is stored now.
    Follow,
    /// It is new and not stored yet.
    Keep,
}

/// `there` says that the note is stored now, and `taken` that its absence means it was
/// removed: it is among what was changed or, if taking in failed and not all of that is
/// known, it was stored before.
pub fn after_trip(taken: bool, there: bool) -> After {
    match (there, taken) {
        (true, _) => After::Follow,
        (false, true) => After::Gone,
        (false, false) => After::Keep,
    }
}

/// What a trip has to tell for a moment, and whether it may name anyone. A failure to
/// take it in does not stand in the way of the rest.
pub fn trip_words(failed: Option<&str>, news: Option<String>) -> Option<(String, bool)> {
    match (failed, news) {
        (Some(failed), Some(news)) => {
            let failed = failed.trim_end_matches('。');
            Some((format!("{failed}。{news}"), true))
        }
        (Some(failed), None) => Some((failed.into(), false)),
        (None, news) => news.map(|news| (news, true)),
    }
}

/// How often in a row drawing is asked for again after it failed.
const REDRAWS: u8 = 3;

/// Keeps a device that fails every time from having the window drawn without end.
#[derive(Debug, Default)]
pub struct Redraws(u8);

impl Redraws {
    /// Drawing failed; whether to ask for it again at once.
    pub fn failed(&mut self) -> bool {
        self.0 = self.0.saturating_add(1);
        self.0 <= REDRAWS
    }

    /// Drawing worked.
    pub fn worked(&mut self) {
        self.0 = 0;
    }
}

/// Least time that words too long for one line stay.
const LONG: Duration = Duration::from_secs(10);

/// How long long words stay where the system would have them stay for `time`.
pub fn long_stay(time: Duration) -> Duration {
    time.max(LONG)
}

/// The least that the inside of the main window can be, in units of 96 to the inch: what
/// asks for a second press still fits. The left column is at its narrowest then.
pub const LEAST: (i32, i32) = (624, 440);

/// The least size of the window itself, in pixels, on a screen with `dpi` to the inch and
/// this much room, with a frame that adds `border` to the inside.
pub fn least_window(dpi: u32, border: (i32, i32), room: (i32, i32)) -> (i32, i32) {
    let px = |units: i32| (units * dpi as i32 + 48) / 96;
    let (wide, high) = (px(LEAST.0) + border.0, px(LEAST.1) + border.1);
    (wide.min(room.0), high.min(room.1))
}

/// Asked before a note whose changes cannot be stored is deleted.
pub const UNSTORED: &str = "這則有修改還沒存，再按一次會連同沒存的修改一起刪除，找不回來";
/// Asked before older versions are removed for good.
pub const WIPE_SURE: &str =
    "會連同所有舊版本清掉，之後無法復原。先前的備份裡還會有，直到那些備份過期；還原前保留的舊資料裡也還有。要刪除請再按一次。";

/// The ways to cut words into a first clause and the rest, the shortest clause first.
pub fn clauses(words: &str) -> impl Iterator<Item = (&str, &str)> {
    let marks = words
        .char_indices()
        .filter(|&(_, c)| "，。：；".contains(c));
    marks.filter_map(|(at, mark)| {
        let (head, rest) = (&words[..at], &words[at + mark.len_utf8()..]);
        (!head.is_empty() && !rest.is_empty()).then_some((head, rest))
    })
}

/// The top and height of a box that ends at `foot`, `needed` high but not above `top`.
pub fn box_place(foot: f32, top: f32, needed: f32) -> (f32, f32) {
    let high = needed.min(foot - top).max(0.0);
    (foot - high, high)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_keys_press_nothing_and_still_move_and_type() {
        use Typing::{Elsewhere, Line, Note};
        for key in [ENTER, SPACE, DELETE] {
            assert!(ignores_repeat(key, Elsewhere), "{key}");
            assert!(!ignores_repeat(key, Note), "{key}");
        }
        assert!(ignores_repeat(ENTER, Line));
        assert!(!ignores_repeat(SPACE, Line));
        assert!(!ignores_repeat(DELETE, Line));
        // Arrows, paging, Tab and Backspace.
        for key in [0x25, 0x26, 0x27, 0x28, 0x21, 0x22, 0x09, 0x08] {
            assert!(!ignores_repeat(key, Elsewhere), "{key}");
        }
    }

    #[test]
    fn only_a_tab_with_ctrl_is_not_text() {
        assert!(drops_char(9, true));
        assert!(!drops_char(9, false));
        assert!(!drops_char(u16::from(b'i'), true));
    }

    #[test]
    fn half_a_pair_takes_nothing_with_it() {
        let mut high = None;
        assert_eq!(typed_text(&mut high, 0xd840), None);
        assert_eq!(typed_text(&mut high, 0xdc00), Some("\u{20000}".into()));
        assert_eq!(typed_text(&mut high, 0xd840), None);
        assert_eq!(typed_text(&mut high, u16::from(b'a')), Some("a".into()));
        assert_eq!(typed_text(&mut high, 0xdc00), None);
    }

    #[test]
    fn a_zero_does_not_cut_what_is_copied() {
        let units = clipboard_units("a\0b\nc");
        assert_eq!(units, "a\u{62}\r\nc\0".encode_utf16().collect::<Vec<_>>());
    }

    #[test]
    fn twice_is_two_presses_a_moment_apart() {
        let (one, two) = (Id([1; 16]), Id([2; 16]));
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut sure = Sure::default();
        assert!(!sure.again(one, at(0), true));
        assert!(!sure.again(one, at(100), true));
        assert!(sure.again(one, at(800), true));
        assert!(!sure.again(one, at(900), true));
        assert!(!sure.again(two, at(2_000), true));
        assert!(!sure.again(one, at(3_000), true));
        assert!(!sure.again(one, at(60_000), true));
        assert!(sure.again(one, at(61_000), true));
        // Not shown any more, so it is asked again.
        assert!(!sure.again(one, at(70_000), true));
        assert!(!sure.again(one, at(71_000), false));
        assert!(sure.again(one, at(72_000), true));
    }

    #[test]
    fn a_removed_note_is_told_from_a_new_one() {
        assert_eq!(after_trip(true, true), After::Follow);
        assert_eq!(after_trip(false, true), After::Follow);
        assert_eq!(after_trip(true, false), After::Gone);
        assert_eq!(after_trip(false, false), After::Keep);
    }

    #[test]
    fn drawing_that_keeps_failing_is_not_asked_for_without_end() {
        let mut redraws = Redraws::default();
        assert_eq!((0..9).filter(|_| redraws.failed()).count(), 3);
        redraws.worked();
        assert!(redraws.failed());
    }

    #[test]
    fn long_words_stay_long_enough_to_be_read() {
        let secs = Duration::from_secs;
        assert_eq!(long_stay(secs(4)), secs(10));
        assert_eq!(long_stay(secs(30)), secs(30));
    }

    #[test]
    fn a_message_is_cut_at_its_clauses() {
        let cuts: Vec<_> = clauses("已新增，沒有列出：日期未到。").collect();
        assert_eq!(
            cuts,
            [
                ("已新增", "沒有列出：日期未到。"),
                ("已新增，沒有列出", "日期未到。")
            ]
        );
        assert_eq!(clauses("已完成").count(), 0);
    }

    #[test]
    fn the_window_is_no_smaller_than_its_words_need_or_the_screen_allows() {
        assert_eq!(least_window(96, (16, 39), (1920, 1040)), (640, 479));
        assert_eq!(least_window(144, (24, 59), (1920, 1040)), (960, 719));
        // A screen that is smaller than that.
        assert_eq!(least_window(192, (32, 78), (1024, 728)), (1024, 728));
    }

    #[test]
    fn a_box_does_not_leave_its_column() {
        assert_eq!(box_place(500.0, 0.0, 100.0), (400.0, 100.0));
        assert_eq!(box_place(80.0, 20.0, 100.0), (20.0, 60.0));
        assert_eq!(box_place(10.0, 20.0, 100.0), (10.0, 0.0));
    }

    #[test]
    fn a_press_right_after_a_warning_does_not_count() {
        let start = Instant::now();
        let mut warned = Warned::default();
        assert!(!warned.too_soon(start));
        warned.told(start);
        for (after, too_soon) in [(0, true), (699, true), (700, false), (20_000, false)] {
            let now = start + Duration::from_millis(after);
            assert_eq!(warned.too_soon(now), too_soon, "{after}");
        }
    }
}

#[cfg(test)]
mod news {
    use super::trip_words;

    #[test]
    fn a_failure_does_not_hide_what_else_there_is_to_tell() {
        let news = || Some("筆記刪了".to_string());
        assert_eq!(trip_words(None, None), None);
        assert_eq!(
            trip_words(Some("沒收下。"), None),
            Some(("沒收下。".into(), false))
        );
        assert_eq!(trip_words(None, news()), Some(("筆記刪了".into(), true)));
        assert_eq!(
            trip_words(Some("沒收下。"), news()),
            Some(("沒收下。筆記刪了".into(), true))
        );
    }
}
