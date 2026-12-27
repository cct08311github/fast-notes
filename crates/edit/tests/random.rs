//! Random editing against a plain string with a selection.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{check_state, fragments, layout, stops, Rng, Screen};
use fastnotes_core::syntax::{escape, Document, Line, LineKind, State as ListState};
use fastnotes_edit::{
    Change, Direction, Editor, EditorError, ImeEvent, Motion, Segment, SegmentStyle, Selection,
};
use unicode_segmentation::UnicodeSegmentation;

type State = (String, Selection);

fn parse(text: &str) -> Document {
    Document::parse(text.to_string()).unwrap()
}

fn source<'a>(text: &'a str, line: &Line) -> &'a str {
    &text[line.range()]
}

fn line_at(document: &Document, at: usize) -> usize {
    document
        .lines()
        .iter()
        .rposition(|l| l.start <= at)
        .unwrap()
}

fn content_end(line: &Line) -> usize {
    line.start + line.content.end as usize
}

/// The fields of a line that start at or behind `at`, all of them when `at` is
/// in the content.
fn fields_behind(line: &Line, at: usize) -> Vec<String> {
    let mut end = line.range().end;
    let mut found = Vec::new();
    for field in line.fields().written().into_iter().rev() {
        let start = end - field.len();
        if at > content_end(line) && start < at {
            break;
        }
        end = start.saturating_sub(1);
        found.insert(0, field);
    }
    found
}

/// The table of the note syntax: which lines can have a field.
fn allowed(kind: LineKind, field: &str) -> bool {
    use ListState::*;
    let state = match kind {
        LineKind::ListItem(item) => item.state,
        LineKind::Heading(_) | LineKind::Quote | LineKind::Paragraph => None,
        _ => return false,
    };
    let task = matches!(state, Some(Todo | Done));
    let name = field.split(':').next().unwrap();
    match name {
        _ if field.starts_with('^') => true,
        _ if field.starts_with('@') => task,
        "due" | "limit" | "proj" | "focus" | "rep" => task,
        "done" => state == Some(Done),
        "replaces" => state == Some(Decision),
        "by" => state.is_some(),
        "on" => matches!(state, Some(Log | Milestone)),
        _ => state == Some(Log),
    }
}

/// Checks that replacing the selection of `old` by text with `breaks` line
fn end_of(text: &str, at: usize) -> usize {
    let document = parse(text);
    content_end(&document.lines()[line_at(&document, at)])
}

/// breaks, which gave `new`, kept every field that the rules do not take away.
fn check_fields(old: &str, selection: Selection, breaks: usize, new: &str) {
    let (before, after) = (parse(old), parse(new));
    let range = selection.range();
    let (i, j) = (line_at(&before, range.start), line_at(&before, range.end));
    let (upper, lower) = (&before.lines()[i], &before.lines()[j]);
    let context = format!("{old:?} {range:?} {breaks} became {new:?}");

    // Lines outside the selection keep their bytes.
    let behind = before.lines().len() - j - 1;
    assert_eq!(after.lines().len(), i + 1 + breaks + behind, "{context}");
    for n in 0..i {
        let kept = source(new, &after.lines()[n]);
        assert_eq!(kept, source(old, &before.lines()[n]), "{context}");
    }
    for n in 1..=behind {
        let kept = source(new, &after.lines()[i + breaks + n]);
        assert_eq!(kept, source(old, &before.lines()[j + n]), "{context}");
    }

    let first = &after.lines()[i];
    let last = &after.lines()[i + breaks];
    let survive = |line: &Line, fields: &[String], merged: bool| {
        let fields: Vec<&String> = fields
            .iter()
            .filter(|field| !merged || allowed(line.kind, field))
            .collect();
        let joined: Vec<&str> = fields.iter().map(|f| f.as_str()).collect();
        let text = source(new, line);
        assert!(text.ends_with(&joined.join(" ")), "{joined:?} {context}");
        // Names stay fields; so do the others unless the line changed kind and
        // cannot have one of them, which stops the reading there.
        let have = line.fields().written();
        let all = fields.iter().all(|field| allowed(line.kind, field));
        let still = |f: &&String| allowed(line.kind, f) && (all || f.starts_with('^'));
        for field in fields.into_iter().filter(still) {
            assert!(have.contains(field), "{field} {context}");
        }
    };
    let at_start = range.start <= upper.start + upper.content.start as usize;
    if i == j {
        let fields = fields_behind(upper, range.end);
        // Pushed down with the text, unless only the upper half can have them.
        let takes = fields.iter().all(|field| allowed(last.kind, field));
        let stayed = source(new, first).ends_with(&fields.join(" "));
        let holder = match breaks > 0 && (!at_start || (!takes && stayed)) {
            true => first,
            false => last,
        };
        survive(holder, &fields, false);
        return;
    }
    let only_break = j == i + 1 && range.start == content_end(upper) && range.end == lower.start;
    let mut above = upper.fields().written();
    let mut below = lower.fields().written();
    if !only_break && range.start == upper.start {
        above.clear();
    }
    if !only_break && range.end == content_end(lower) {
        below.clear();
    }
    if breaks > 0 {
        survive(first, &above, true);
        survive(last, &below, true);
    } else {
        survive(first, if above.is_empty() { &below } else { &above }, true);
    }
}

fn has_fields(text: &str, selection: Selection) -> bool {
    let document = parse(text);
    let range = selection.range();
    let touched = line_at(&document, range.start)..=line_at(&document, range.end);
    document.lines()[touched]
        .iter()
        .any(|line| !line.fields().is_empty())
}

struct Model {
    editor: Editor,
    screen: Screen,
    text: String,
    /// States an undo may return to, and a redo.
    past: Vec<State>,
    /// For each undo, the state it reached and the text a redo returns to.
    future: Vec<(State, String)>,
    /// True right after typing, when the caret may be behind a field.
    typing: bool,
    /// True after undo or redo, which may put the caret back behind a field.
    restored: bool,
    /// How many states there were when the run of typing began.
    run: usize,
}

fn normalised(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn replaced(text: &str, selection: Selection, new: &str) -> String {
    let mut out = text.to_string();
    out.replace_range(selection.range(), new);
    out
}

impl Model {
    fn new(text: String) -> Option<Model> {
        let editor = Editor::new(text.clone()).ok()?;
        let screen = Screen::new(&editor);
        Some(Model {
            editor,
            screen,
            text,
            past: Vec::new(),
            future: Vec::new(),
            typing: false,
            restored: false,
            run: 0,
        })
    }

    fn state(&self) -> State {
        (self.editor.text().to_string(), self.editor.selection())
    }

    /// The state an action starts from: unless typing goes on, a caret behind
    /// a field first goes back to the content end.
    fn settled(&self) -> State {
        let (text, mut selection) = self.state();
        let document = parse(&text);
        let end = content_end(&document.lines()[line_at(&document, selection.head)]);
        if selection.anchor == selection.head && selection.head > end {
            selection = Selection::caret(end);
        }
        (text, selection)
    }

    /// Checks an accepted replacement of the selection of `before`. `plain` is
    /// what it gives where no field is in the way.
    fn check_edit(&mut self, before: State, change: Change, new: &str, plain: String) {
        let got = self.editor.text().to_string();
        if has_fields(&before.0, before.1) {
            check_fields(&before.0, before.1, new.matches('\n').count(), &got);
        } else {
            assert_eq!(got, plain, "from {before:?}");
        }
        self.edited(before, change, got);
    }

    fn done(&mut self, change: Change) {
        self.screen.apply(change, &self.editor);
    }

    /// Books a successful edit that leads from `before` to the model text.
    fn edited(&mut self, before: State, change: Change, expected: String) {
        assert_eq!(self.editor.text(), expected, "from {before:?}");
        // Writing what was there already is no step.
        if expected != before.0 {
            self.past.push(before);
            self.future.clear();
        }
        self.text = expected;
        self.done(change);
    }

    fn refused(&mut self, before: State, error: EditorError) {
        assert!(
            matches!(
                error,
                EditorError::Syntax(_) | EditorError::WouldCreateMark | EditorError::WouldBreakCode
            ),
            "{error}"
        );
        assert_eq!(self.state(), before);
    }

    fn insert(&mut self, new: &str) {
        let typing = !new.is_empty() && !normalised(new).contains('\n');
        let before = if new.is_empty() || (typing && self.typing) {
            self.state()
        } else {
            self.restored = false;
            self.settled()
        };
        if typing && !self.typing {
            self.run = self.past.len();
        }
        match self.editor.insert(new) {
            Ok(change) => {
                if new.is_empty() {
                    let same = before.0.clone();
                    self.edited(before, change, same);
                    return;
                }
                let new = normalised(new);
                let plain = replaced(&before.0, before.1, &new);
                let old = before.0.clone();
                self.check_edit(before, change, &new, plain);
                // It also ends the run of typing.
                self.typing = typing && self.text != old;
            }
            Err(error) => {
                self.typing = self.typing && typing;
                self.refused(before, error);
            }
        }
    }

    fn paste(&mut self, new: &str) {
        let before = if new.is_empty() {
            self.state()
        } else {
            (self.typing, self.restored) = (false, false);
            self.settled()
        };
        match self.editor.paste(new) {
            Ok(change) => {
                let start = before.1.range().start;
                let line = before.0[..start].rfind('\n').map_or(0, |at| at + 1);
                let escaped = escape(&before.0[line..start], new);
                if new.is_empty() {
                    let same = before.0.clone();
                    self.edited(before, change, same);
                    return;
                }
                let mut plain = replaced(&before.0, before.1, &escaped);
                if self.editor.text() != plain {
                    // Into code it goes in as it is.
                    plain = replaced(&before.0, before.1, &normalised(new));
                }
                self.check_edit(before, change, &normalised(new), plain);
            }
            Err(error) => self.refused(before, error),
        }
    }

    fn delete(&mut self, direction: Direction) {
        // While typing goes on, Backspace corrects what is behind the caret.
        let correcting = self.typing
            && direction == Direction::Backward
            && self.editor.selection().range().is_empty();
        (self.typing, self.restored) = (correcting, false);
        let before = match correcting {
            true => self.state(),
            false => self.settled(),
        };
        let mut range = before.1.range();
        if range.is_empty() {
            let all = stops(&before.0);
            let at = range.start;
            match direction {
                Direction::Backward if at > end_of(&before.0, at) => {
                    let typed = before.0[..at].grapheme_indices(true).next_back();
                    range.start = typed.map_or(at, |(start, _)| start);
                }
                Direction::Backward => range.start = *all.range(..at).next_back().unwrap_or(&at),
                Direction::Forward => range.end = *all.range(at + 1..).next().unwrap_or(&at),
            }
        }
        let removed = Selection {
            anchor: range.start,
            head: range.end,
        };
        let plain = replaced(&before.0, removed, "");
        match self.editor.delete(direction) {
            Ok(change) if range.is_empty() => self.edited(before, change, plain),
            Ok(change) => {
                let got = self.editor.text().to_string();
                if has_fields(&before.0, removed) {
                    check_fields(&before.0, removed, 0, &got);
                } else {
                    assert_eq!(got, plain, "from {before:?}");
                }
                self.edited(before, change, got);
                // A run taken back as a whole leaves no step behind.
                let start = self.past.get(self.run);
                if correcting && start.is_some_and(|state| state.0 == self.text) {
                    self.past.truncate(self.run);
                }
            }
            Err(error) => self.refused(before, error),
        }
    }

    /// A raw replacement, fields included.
    fn apply(&mut self, rng: &mut Rng) {
        let mut ends = [
            rng.below(self.text.len() + 1),
            rng.below(self.text.len() + 1),
        ];
        ends.sort_unstable();
        let range = ends.map(|mut at| {
            while !self.text.is_char_boundary(at) {
                at -= 1;
            }
            at
        });
        let new = fragments(rng, 3);
        let mut plain = self.text.clone();
        plain.replace_range(range[0]..range[1], &normalised(&new));
        let changes = plain != self.text;
        let before = if changes {
            (self.typing, self.restored) = (false, false);
            self.settled()
        } else {
            self.state()
        };
        match self.editor.apply(range[0]..range[1], &new) {
            Ok(change) => self.edited(before, change, plain),
            Err(error) => self.refused(before, error),
        }
    }

    fn history(&mut self, undo: bool) {
        (self.typing, self.restored) = (false, true);
        let before = self.state();
        let change = if undo {
            self.editor.undo()
        } else {
            self.editor.redo()
        }
        .expect("undo and redo only return to valid texts");
        self.done(change);
        let after = self.state();
        if after == before {
            let left = match undo {
                true => self.past.len(),
                false => self.future.len(),
            };
            assert_eq!(left, 0, "nothing happened");
            return;
        }
        if undo {
            // Joined steps skip states, but never invent one.
            let reached = loop {
                let state = self.past.pop().expect("a state that was there before");
                if state == after {
                    break state;
                }
            };
            self.future.push((reached, before.0));
        } else {
            let (reached, text) = self.future.pop().expect("something was undone");
            // A step may lead only part of the way that several undos went back.
            assert_eq!(after.0, text);
            self.past.push(reached);
        }
        self.text = after.0;
    }

    fn ime(&mut self, rng: &mut Rng) {
        (self.typing, self.restored) = (false, false);
        let before = self.settled();
        let mut change = self.editor.handle_ime(ImeEvent::Start);
        if change.is_err() {
            assert_eq!(self.state(), before);
            return;
        }
        for _ in 0..rng.below(4) {
            self.done(change.expect("composing"));
            let text = fragments(rng, 4);
            let cursor = rng.below(text.len() + 3);
            let segments = vec![Segment {
                range: rng.below(text.len() + 2)..rng.below(text.len() + 4),
                style: SegmentStyle::Target,
            }];
            change = self.editor.handle_ime(ImeEvent::Update {
                text,
                segments,
                cursor,
            });
            check_state(&self.editor, true);
            assert_eq!(self.editor.insert("x"), Err(EditorError::Composing));
            let (paragraph, offset) = self.editor.caret();
            let shown = self.editor.paragraph(paragraph).unwrap();
            assert!(shown.text.is_char_boundary(offset));
            let at = self
                .editor
                .position_at(paragraph, rng.below(shown.text.len() + 2));
            assert!(at <= self.editor.text().len());
        }
        self.done(change.expect("composing"));
        if rng.below(3) == 0 {
            let change = self.editor.handle_ime(ImeEvent::Cancel).unwrap();
            self.done(change);
            assert_eq!(self.state(), before);
            return;
        }
        let new = fragments(rng, 4);
        match self.editor.handle_ime(ImeEvent::Commit(new.clone())) {
            Ok(change) => {
                if new.is_empty() {
                    self.done(change);
                    assert_eq!(self.state(), before);
                } else {
                    let new = normalised(&new);
                    let plain = replaced(&before.0, before.1, &new);
                    self.check_edit(before, change, &new, plain);
                }
            }
            Err(EditorError::CommitRefused { change, .. }) => {
                self.done(change);
                assert_eq!(self.state(), before);
            }
            Err(error) => panic!("{error}"),
        }
    }

    fn step(&mut self, rng: &mut Rng) {
        match rng.below(14) {
            13 => self.apply(rng),
            12 => {
                let typed = rng.pick(&[" due:2027-01-05", " ^k3", " rep:weekly x", "[ ] "]);
                for c in typed.chars() {
                    self.insert(&c.to_string());
                    self.check();
                }
            }
            0 | 1 => {
                let new = if rng.below(2) == 0 {
                    rng.pick(&["a", "中", " ", "\n", "`", "\u{301}", "]", ")"])
                        .to_string()
                } else {
                    fragments(rng, 6)
                };
                self.insert(&new);
            }
            2 => self.paste(&fragments(rng, 6)),
            3 => self.delete(Direction::Backward),
            4 => self.delete(Direction::Forward),
            5 => {
                let length = self.editor.text().len() + 2;
                let a = rng.below(length);
                let b = if rng.below(2) == 0 {
                    a
                } else {
                    rng.below(length)
                };
                self.editor.select(a, b).unwrap();
                (self.typing, self.restored) = (false, false);
            }
            6 | 7 => {
                let motions = [
                    Motion::Left,
                    Motion::Right,
                    Motion::ParagraphStart,
                    Motion::ParagraphEnd,
                    Motion::TextStart,
                    Motion::TextEnd,
                ];
                let motion = motions[rng.below(motions.len())];
                self.editor.move_caret(motion, rng.below(3) == 0).unwrap();
                (self.typing, self.restored) = (false, false);
            }
            8 => self.history(true),
            9 => self.history(false),
            _ => self.ime(rng),
        }
        self.check();
    }

    fn check(&mut self) {
        assert_eq!(self.editor.text(), self.text);
        // As if composing: where the caret may be is told here.
        check_state(&self.editor, true);
        let selection = self.editor.selection();
        let all = stops(&self.text);
        for at in [selection.anchor, selection.head] {
            let behind_field = (self.typing || self.restored) && self.settled().1 != selection;
            assert!(all.contains(&at) || behind_field, "{at} in {:?}", self.text);
        }
        let fresh = Editor::new(self.text.clone()).unwrap();
        assert_eq!(self.screen.0, layout(&fresh), "{:?}", self.text);
    }
}

#[test]
fn random_editing_matches_a_plain_string() {
    common::rounds(400, |rng| {
        let Some(mut model) = Model::new(fragments(rng, 30)) else {
            return;
        };
        let first = model.state();
        for _ in 0..40 {
            model.step(rng);
        }
        let last = model.state();
        assert!(Document::parse(last.0.clone()).is_ok());
        // All the way back and forward again.
        let mut undone = 0;
        while model.editor.undo().unwrap() != Change::default() {
            undone += 1;
            check_state(&model.editor, true);
        }
        assert_eq!(model.editor.text(), first.0);
        for _ in 0..undone {
            model.editor.redo().unwrap();
        }
        check_state(&model.editor, true);
        if model.future.is_empty() {
            assert_eq!(model.editor.text(), last.0);
        }
    });
}
