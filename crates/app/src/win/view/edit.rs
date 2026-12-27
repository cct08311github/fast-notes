//! Keys, the mouse, the caret and the selection of a [`View`].

use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use fast_ui::input::Event;
use fastnotes_core::id::Id;
use fastnotes_core::syntax::{InlineKind, SyntaxError, MAX_BYTES};
use fastnotes_edit::{Change, Direction, EditorError, Motion};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use super::super::layout::{Area, LineLayout, MARGIN};
use super::{View, PAD};
use crate::flow::Anchor;
use crate::paragraph::{ChipKind, Kind, Names, Sign};
use crate::text::{follows, word_at};

/// The keys held down.
#[derive(Clone, Copy, Default)]
pub struct Held {
    /// Control, without Alt.
    pub ctrl: bool,
    /// Shift.
    pub shift: bool,
}

pub(super) fn say(error: &EditorError) -> &'static str {
    match error {
        EditorError::Composing => "輸入法還在組字",
        EditorError::WouldCreateMark => "在這裡貼上會變成標記，沒有貼上",
        EditorError::WouldBreakCode => "在這裡貼上會破壞程式碼區塊，沒有貼上",
        EditorError::BadRange => "編輯範圍不對",
        EditorError::Syntax(_) | EditorError::CommitRefused { .. } => "超過一篇筆記的上限",
    }
}

/// Where the caret is in the shown text, that of the input method while it
/// composes, and whether it is at the end of the upper row of a wrap: it is
/// behind what was composed, and else where it was.
fn shown_caret(line: &LineLayout, at: usize, upstream: bool) -> (usize, bool) {
    match &line.paragraph.composed {
        Some(composed) => (
            composed.cursor,
            upstream || composed.cursor > composed.range.start,
        ),
        None => (line.paragraph.map.to_shown(at), upstream),
    }
}

impl View {
    /// Shows a message.
    pub fn tell(&mut self, message: &str) {
        self.toast.show(message, None, Instant::now());
        self.place_toast();
    }

    /// Lays out what a change touched and keeps the caret in sight; a refusal
    /// is told.
    pub(super) fn done(&mut self, result: Result<Change, EditorError>) {
        match result {
            Ok(change) => {
                self.changed(change);
                self.follow();
            }
            Err(error) => self.tell(say(&error)),
        }
    }

    /// The line of the head of the selection and the offset in its source.
    fn head(&self) -> (usize, usize) {
        let head = self.editor.selection().head;
        let lines = self.editor.document().lines();
        let number = lines.partition_point(|line| line.start <= head).max(1) - 1;
        let start = lines.get(number).map_or(0, |line| line.start);
        (number, head - start)
    }

    fn start_of(&self, number: usize) -> usize {
        let line = self.editor.document().lines().get(number);
        line.map_or(0, |line| line.start)
    }

    fn top_of(&self, number: usize) -> f32 {
        (self.flow.top(number) - self.bar.offset()) as f32 + PAD
    }

    /// Shows the marks of a line and hides those of the one that had them.
    pub(super) fn show_marks(&mut self, number: usize) {
        if self.marks == Some(number) {
            return;
        }
        let anchor = self.flow.anchor(self.bar.offset());
        let old = self.marks.replace(number);
        for n in old.into_iter().chain([number]) {
            self.cache.remove(&n);
            self.measure(n);
        }
        self.range(self.flow.scroll_of(anchor));
    }

    /// The caret moved by a command: its line shows its marks and is in view.
    fn follow(&mut self) {
        let (number, _) = self.head();
        self.lit = true;
        self.show_marks(number);
        self.reveal();
    }

    /// Scrolls as little as it takes to see the caret.
    pub fn reveal(&mut self) {
        // Real heights from the top of the view first.
        if self.visible().is_err() {
            return;
        }
        let (number, at) = self.head();
        let Ok(line) = self.line(number) else { return };
        self.flow.set(number, line.height);
        let (shown, upstream) = shown_caret(&line, at, self.upstream);
        let a = line.caret(shown, upstream);
        let top = self.flow.top(number) + f64::from(PAD + a.y);
        let offset = self.bar.offset();
        if top < offset {
            self.range(if number == 0 && a.y < a.h { 0.0 } else { top });
        } else if top + f64::from(a.h) > offset + f64::from(self.size.1) {
            // Lines above are measured, so that the estimates do not mislead.
            let mut room = self.size.1 - PAD - a.y - a.h;
            let mut first = number;
            while room > 0.0 && first > 0 {
                first -= 1;
                let Ok(above) = self.line(first) else { return };
                self.flow.set(first, above.height);
                room -= above.height;
            }
            let into = if room > 0.0 { -PAD - room } else { -room };
            self.range(self.flow.top(first) + f64::from(into));
        }
    }

    /// Where the caret is in the view, if its line is laid out in it.
    pub fn caret_area(&mut self) -> Option<Area> {
        let (number, at) = self.head();
        let line = self.cache.get(&number)?.clone();
        let (shown, upstream) = shown_caret(&line, at, self.upstream);
        let a = line.caret(shown, upstream);
        Some(Area {
            x: MARGIN + a.x,
            y: self.top_of(number) + a.y,
            ..a
        })
    }

    /// The rectangles of the selection in a line and its range of the shown text.
    pub(super) fn selected_in(
        &self,
        number: usize,
        line: &LineLayout,
    ) -> (Vec<Area>, Option<Range<usize>>) {
        let chosen = self.editor.selection().range();
        let Some(source) = self.editor.document().lines().get(number) else {
            return (Vec::new(), None);
        };
        let (start, end) = (source.start, source.range().end);
        if chosen.is_empty() || chosen.end <= start || chosen.start > end {
            return (Vec::new(), None);
        }
        let map = &line.paragraph.map;
        let from = map.to_shown(chosen.start.saturating_sub(start));
        let to = match chosen.end > end {
            true => line.paragraph.text.len(),
            false => map.to_shown(chosen.end - start),
        };
        let mut areas = line.areas(from..to);
        // The line break is selected too.
        if chosen.end > end {
            let a = line.caret(line.paragraph.text.len(), true);
            areas.push(Area { w: 6.0, ..a });
        }
        (areas, Some(from..to))
    }

    fn goto(&mut self, position: usize, extend: bool) {
        let anchor = match extend {
            true => self.editor.selection().anchor,
            false => position,
        };
        let result = self.editor.select(anchor, position);
        self.done(result.map(|()| Change::default()));
    }

    /// Up or down by one row, which may be in the next line.
    fn step(&mut self, down: bool, extend: bool) -> bool {
        let (number, at) = self.head();
        // Most often it is laid out already, which matters for a long line.
        let line = match self.marks == Some(number) {
            true => self.line(number),
            false => self.shape(number, true).map(Rc::new),
        };
        let Ok(line) = line else {
            return false;
        };
        let here = line.caret(line.paragraph.map.to_shown(at), self.upstream);
        let x = *self.wanted.get_or_insert(here.x);
        let middle = |a: Area| a.y + a.h / 2.0;
        let edge = if down {
            line.caret(line.paragraph.text.len(), true)
        } else {
            line.caret(0, false)
        };
        let before = self.editor.selection().head;
        let row = if down { here.h } else { -here.h };
        let mut y = middle(here) + row;
        // Rows of this line first. A row may hold no stop of its own, as inside a
        // long chip, and then the one behind it is taken.
        while if down {
            y < middle(edge) + 1.0
        } else {
            y > middle(edge) - 1.0
        } {
            let (shown, upstream) = line.hit(x, y);
            let position = self.start_of(number) + line.paragraph.map.to_source(shown);
            let there = line.caret(shown, upstream);
            let onwards = if down {
                position > before || (position == before && there.y > here.y + 1.0)
            } else {
                position < before || (position == before && there.y < here.y - 1.0)
            };
            if onwards {
                self.upstream = upstream;
                self.goto(position, extend);
                if position == before || self.editor.selection().head != before {
                    return true;
                }
            }
            y += row;
        }
        let (number, line, y) = {
            let next = if down {
                Some(number + 1).filter(|&n| n < self.lines())
            } else {
                number.checked_sub(1)
            };
            let Some(next) = next else {
                // Past the first or last row: to the end of the text on that side.
                let motion = if down {
                    Motion::TextEnd
                } else {
                    Motion::TextStart
                };
                self.upstream = false;
                let result = self.editor.move_caret(motion, extend);
                self.done(result.map(|()| Change::default()));
                return false;
            };
            let Ok(line) = self.shape(next, true) else {
                return false;
            };
            let first = if down {
                line.caret(0, false)
            } else {
                line.caret(line.paragraph.text.len(), true)
            };
            let y = middle(first);
            (next, line, y)
        };
        let (shown, upstream) = line.hit(x, y);
        self.upstream = upstream;
        let position = self.start_of(number) + line.paragraph.map.to_source(shown);
        self.goto(position, extend);
        self.editor.selection().head != before
    }

    fn page(&mut self, down: bool, extend: bool) {
        let distance = f64::from(self.size.1 - 48.0).max(24.0);
        // The row of the caret, not only its line, which may be many pages long.
        let place = |view: &mut View| {
            let (number, at) = view.head();
            let upstream = view.upstream;
            let row = view.line(number).map_or(0.0, |line| {
                let (shown, upstream) = shown_caret(&line, at, upstream);
                line.caret(shown, upstream).y
            });
            view.flow.top(number) + f64::from(row)
        };
        let from = place(self);
        let offset = self.bar.offset();
        // Bounded, so that a row that cannot be left never holds the window.
        for _ in 0..500 {
            if (place(self) - from).abs() >= distance {
                break;
            }
            if !self.step(down, extend) {
                break;
            }
        }
        let by = if down { distance } else { -distance };
        self.range(offset + by);
        self.reveal();
    }

    /// The start or end of the row the caret is in.
    fn row_end(&mut self, end: bool, extend: bool) {
        let (number, at) = self.head();
        let Ok(line) = self.line(number) else { return };
        let here = line.caret(line.paragraph.map.to_shown(at), self.upstream);
        let x = if end { 1.0e5 } else { -1.0e5 };
        let (shown, upstream) = line.hit(x, here.y + here.h / 2.0);
        self.upstream = upstream;
        let position = self.start_of(number) + line.paragraph.map.to_source(shown);
        self.goto(position, extend);
    }

    /// A key that is not text; false if it is not one of the editor's.
    /// The clipboard keys are the window's.
    pub fn key(&mut self, key: u16, held: Held) -> bool {
        let Held { ctrl, shift } = held;
        let vertical = [VK_UP, VK_DOWN, VK_PRIOR, VK_NEXT].contains(&VIRTUAL_KEY(key));
        if !vertical {
            self.wanted = None;
        }
        let motion = match VIRTUAL_KEY(key) {
            VK_LEFT => Some(Motion::Left),
            VK_RIGHT => Some(Motion::Right),
            VK_HOME if ctrl => Some(Motion::TextStart),
            VK_END if ctrl => Some(Motion::TextEnd),
            _ => None,
        };
        if let Some(motion) = motion {
            self.upstream = false;
            let result = self.editor.move_caret(motion, shift);
            self.done(result.map(|()| Change::default()));
            return true;
        }
        match VIRTUAL_KEY(key) {
            VK_UP => {
                self.step(false, shift);
            }
            VK_DOWN => {
                self.step(true, shift);
            }
            VK_PRIOR => self.page(false, shift),
            VK_NEXT => self.page(true, shift),
            VK_HOME => self.row_end(false, shift),
            VK_END => self.row_end(true, shift),
            VK_RETURN | VK_BACK | VK_DELETE if self.locked => self.refuse(),
            VIRTUAL_KEY(0x59 | 0x5a) if ctrl && self.locked => self.refuse(),
            VK_RETURN => self.insert("\n"),
            VK_BACK | VK_DELETE => {
                self.upstream = false;
                let side = match VIRTUAL_KEY(key) {
                    VK_BACK => Direction::Backward,
                    _ => Direction::Forward,
                };
                let result = self.editor.delete(side);
                self.done(result);
            }
            VIRTUAL_KEY(0x41) if ctrl => {
                let result = self.editor.select_all();
                self.done(result.map(|()| Change::default()));
            }
            VIRTUAL_KEY(0x5a) if ctrl && !shift => {
                let result = self.editor.undo();
                self.done(result);
            }
            VIRTUAL_KEY(0x59 | 0x5a) if ctrl => {
                let result = self.editor.redo();
                self.done(result);
            }
            _ => return false,
        }
        true
    }

    fn refuse(&mut self) {
        self.tell("這則筆記目前只能看，不能修改");
    }

    /// Typed text.
    pub fn insert(&mut self, text: &str) {
        if self.locked {
            return self.refuse();
        }
        self.upstream = false;
        self.wanted = None;
        let result = self.editor.insert(text);
        self.done(result);
    }

    /// Whether two brackets were just typed, which begin a link.
    pub fn begins_link(&self) -> bool {
        let selection = self.editor.selection();
        let before = self.editor.text().get(..selection.head);
        selection.range().is_empty() && before.is_some_and(|text| text.ends_with("[["))
    }

    /// Puts a link to a note at the caret, in place of brackets typed for it. False if
    /// it would be plain words there, as in code; then nothing changes.
    pub fn link(&mut self, id: Id, name: String) -> bool {
        if self.locked || self.composing {
            return false;
        }
        let begun = if self.begins_link() { 2 } else { 0 };
        self.names.insert(id, name);
        self.put_marks(begun, &format!("[[n:{id}]]"), 1)
    }

    /// Puts the marks of so many files at the caret; as [`View::link`].
    pub fn files(&mut self, marks: &str, count: usize) -> bool {
        !self.locked && !self.composing && self.put_marks(0, marks, count)
    }

    /// Puts marks at the caret in place of so many bytes before it. Nothing changes if
    /// they would not all be marks there.
    fn put_marks(&mut self, over: usize, marks: &str, count: usize) -> bool {
        let head = self.editor.selection().head;
        let marked = |view: &View| {
            let lines = view.editor.document().lines().iter();
            let all = lines.flat_map(|line| &line.inlines);
            let is_mark = |kind: &InlineKind| {
                matches!(
                    kind,
                    InlineKind::Note { .. } | InlineKind::Attachment { .. }
                )
            };
            all.filter(|inline| is_mark(&inline.kind)).count()
        };
        let before = marked(self);
        let result = self.editor.apply(head - over..head, marks);
        // Only what was just applied may be taken back: if it changed nothing, the last
        // step is the user's own.
        let applied = matches!(&result, Ok(change) if *change != Change::default());
        if result.is_ok() && marked(self) != before + count {
            if applied {
                let _ = self.editor.take_back();
            }
            return false;
        }
        let done = result.is_ok();
        (self.upstream, self.wanted) = (false, None);
        self.done(result);
        done
    }

    /// Text from the clipboard.
    pub fn paste(&mut self, text: &str) {
        if self.locked {
            return self.refuse();
        }
        self.upstream = false;
        self.wanted = None;
        let result = self.editor.paste(text);
        self.done(result);
    }

    /// Removes the selection, for cutting.
    pub fn remove_selection(&mut self) {
        if self.locked {
            return self.refuse();
        }
        if !self.editor.selection().range().is_empty() {
            let result = self.editor.delete(Direction::Backward);
            self.done(result);
        }
    }

    /// The most bytes of text worth taking from the clipboard: what the editor
    /// would not refuse for its length alone.
    pub fn paste_limit() -> usize {
        2 * MAX_BYTES
    }

    /// Where a point of the view is: line, its layout, point in it.
    fn under(&mut self, x: f32, y: f32) -> Option<(usize, std::rc::Rc<LineLayout>, f32, f32)> {
        let number = self.flow.line_at(self.bar.offset() + f64::from(y - PAD));
        let top = self.top_of(number);
        let line = self.line(number).ok()?;
        Some((number, line, x - MARGIN, y - top))
    }

    /// Moves the view so that the caret is at the height of `y` again, after its
    /// line was laid out anew.
    fn hold(&mut self, y: f32) {
        if let Some(a) = self.caret_area() {
            if (a.y + a.h / 2.0 - y).abs() > a.h / 2.0 {
                self.scroll_by(a.y + a.h / 2.0 - y);
            }
        }
    }

    fn press(&mut self, x: f32, y: f32, shift: bool, double: bool) {
        let now = Instant::now();
        let Some((number, line, lx, ly)) = self.under(x, y) else {
            return;
        };
        if let Kind::Item {
            sign: Sign::Task(_),
            ..
        } = line.paragraph.kind
        {
            // The box of a task does nothing yet.
            if self.marks != Some(number) && lx >= line.indent - 24.0 && lx < line.indent - 4.0 {
                return;
            }
        }
        let chip = line.chip_at(lx, ly);
        if let Some((ChipKind::Note | ChipKind::Attachment, range)) = &chip {
            let name = line.paragraph.text.get(range.clone()).unwrap_or_default();
            if self.links {
                self.asked = self.link_at(number, line.paragraph.map.to_source(range.start));
                return;
            }
            self.tell(&format!("「{name}」：試作版不開啟"));
        }
        // The height of the row that was clicked.
        let (shown, upstream) = line.hit(lx, ly);
        let row = line.caret(shown, upstream);
        let kept = self.top_of(number) + row.y + row.h / 2.0;
        let start = self.start_of(number);
        let map = &line.paragraph.map;
        let position = start + map.to_source(shown);
        let third = self.double.take().is_some_and(|(at, dx, dy)| {
            // SAFETY: no pointers.
            let time = Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() }));
            now.duration_since(at) <= time && (dx - x).abs() < 4.0 && (dy - y).abs() < 4.0
        });
        let source = self.editor.document().lines().get(number);
        let (from, to) = if third && !double {
            let end = source.map_or(0, |line| line.content.end as usize);
            (start, start + end)
        } else if double {
            self.double = Some((now, x, y));
            match chip {
                Some((_, range)) => (
                    start + map.to_source(range.start),
                    start + map.to_source(range.end),
                ),
                None => {
                    let text = source.and_then(|l| self.editor.text().get(l.range()));
                    let word = word_at(text.unwrap_or_default(), position - start);
                    (start + word.start, start + word.end)
                }
            }
        } else if shift {
            (self.editor.selection().anchor, position)
        } else {
            (position, position)
        };
        self.upstream = upstream && from == to;
        self.wanted = None;
        self.lit = true;
        if self.editor.select(from, to).is_ok() {
            self.show_marks(self.head().0);
            self.hold(kept);
            self.drag = Some((x, y));
        }
    }

    /// The note or file a link in a line leads to, by a place in the source of the link.
    fn link_at(&self, number: usize, at: usize) -> Option<Id> {
        let line = self.editor.document().lines().get(number)?;
        line.inlines.iter().find_map(|inline| match inline.kind {
            InlineKind::Note { id, .. } | InlineKind::Attachment { id, .. }
                if inline.range.contains(&u32::try_from(at).ok()?) =>
            {
                Some(id)
            }
            _ => None,
        })
    }

    fn drag_to(&mut self, x: f32, y: f32) {
        self.drag = Some((x, y));
        let inside = y.clamp(0.0, (self.size.1 - 1.0).max(0.0));
        let Some((number, line, lx, ly)) = self.under(x, inside) else {
            return;
        };
        let (shown, upstream) = line.hit(lx, ly);
        let position = self.start_of(number) + line.paragraph.map.to_source(shown);
        let anchor = self.editor.selection().anchor;
        if position != self.editor.selection().head && self.editor.select(anchor, position).is_ok()
        {
            self.upstream = upstream;
        }
    }

    /// Whether a drag is in progress.
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Scrolls while a drag is held past an edge; true if it did.
    pub fn drag_tick(&mut self) -> bool {
        let Some((x, y)) = self.drag else {
            return false;
        };
        let past = if y < 0.0 {
            y.min(-8.0)
        } else if y > self.size.1 {
            (y - self.size.1).max(8.0)
        } else {
            return false;
        };
        self.scroll_by(past);
        self.drag_to(x, y);
        true
    }

    /// The end of a drag: the line of the caret now shows its marks.
    pub fn release(&mut self) {
        if self.drag.take().is_none() {
            return;
        }
        let (number, _) = self.head();
        if self.marks != Some(number) {
            let kept = self.caret_area().map(|a| a.y + a.h / 2.0);
            self.show_marks(number);
            if let Some(y) = kept {
                self.hold(y);
            }
        }
    }

    /// A mouse event; true if something changed.
    pub fn mouse(&mut self, event: &Event, shift: bool) -> bool {
        let mut changed = self.toast.event(event, Instant::now());
        if let Event::Down(x, y) | Event::DoubleClick(x, y) = *event {
            // Nothing under a message is pressed.
            if self.toast.covers(x, y) {
                return true;
            }
        }
        changed |= self.bar.event(event);
        match *event {
            Event::Down(x, y) | Event::DoubleClick(x, y) => {
                if !self.bar.rect.contains(x, y) {
                    let double = matches!(event, Event::DoubleClick(..));
                    self.press(x, y, shift, double);
                }
                true
            }
            Event::Move(x, y) if self.drag.is_some() => {
                self.drag_to(x, y);
                true
            }
            Event::Up(..) | Event::CaptureLost => {
                self.release();
                true
            }
            _ => changed,
        }
    }

    /// Selects from a place in one line to a place in another, in shown bytes of
    /// the lines, for pictures.
    pub fn select_lines(&mut self, from: (usize, usize), to: (usize, usize)) {
        let anchor = self.editor.position_at(from.0, from.1);
        let head = self.editor.position_at(to.0, to.1);
        if self.editor.select(anchor, head).is_ok() {
            self.follow();
        }
    }

    /// Shows the text after someone else changed it, with the caret and what is seen of it
    /// where they were. There is nothing to undo then.
    pub fn refresh(&mut self, text: String, names: Names) -> Result<(), SyntaxError> {
        let (old, before) = (self.editor.text(), self.editor.selection());
        let [anchor, head] = [before.anchor, before.head].map(|at| follows(old, &text, at));
        // The line at the top and how far into it, as the heights are guessed anew.
        let top = self.flow.anchor(self.bar.offset());
        let start = follows(old, &text, self.start_of(top.line));
        self.replace(text, names)?;
        // Nothing is being composed in a new text.
        let _ = self.editor.select(anchor, head);
        self.show_marks(self.head().0);
        let lines = self.editor.document().lines();
        let line = lines.partition_point(|line| line.start <= start).max(1) - 1;
        // All that will be seen, so that guesses do not hold the view back.
        let mut number = line;
        let mut y = -top.into;
        while number < self.lines() && y < f64::from(self.size.1) {
            self.measure(number);
            y += self.flow.height(number);
            number += 1;
        }
        let anchor = Anchor {
            line,
            into: top.into,
        };
        self.range(self.flow.scroll_of(anchor));
        Ok(())
    }

    /// The line the caret is in.
    pub fn caret_line(&self) -> usize {
        self.head().0
    }

    /// Puts the caret at the start of a line.
    pub fn set_caret(&mut self, line: usize) {
        let start = self.start_of(line);
        if self.editor.select(start, start).is_ok() {
            self.show_marks(line);
        }
    }

    /// Whether what is on the screen agrees with the editor; for tests.
    pub fn check(&mut self) -> Result<(), String> {
        let seen = self.visible().map_err(|e| e.to_string())?;
        for (number, _, line) in &seen {
            let fresh = self
                .shape(*number, self.marks == Some(*number))
                .map_err(|e| e.to_string())?;
            if fresh.paragraph != line.paragraph || fresh.height != line.height {
                return Err(format!("line {number} is stale"));
            }
        }
        if self.marks.is_some_and(|line| line != self.head().0) && self.drag.is_none() {
            return Err("marks are not in the caret line".to_string());
        }
        if let Some(a) = self.caret_area() {
            if a.x < 0.0 || a.x > self.size.0 {
                return Err(format!("caret at x {}", a.x));
            }
        }
        Ok(())
    }
}
