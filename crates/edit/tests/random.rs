//! Random editing against a plain string with a selection.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{check_state, fragments, layout, stops, Rng, Screen};
use fastnotes_core::syntax::{escape, Document};
use fastnotes_edit::{
    Change, Direction, Editor, EditorError, ImeEvent, Motion, Segment, SegmentStyle, Selection,
};

type State = (String, Selection);

struct Model {
    editor: Editor,
    screen: Screen,
    text: String,
    /// States an undo may return to, and a redo.
    past: Vec<State>,
    /// For each undo, the state it reached and the text a redo returns to.
    future: Vec<(State, String)>,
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
        })
    }

    fn state(&self) -> State {
        (self.editor.text().to_string(), self.editor.selection())
    }

    fn done(&mut self, change: Change) {
        self.screen.apply(change, &self.editor);
    }

    /// Books a successful edit that leads from `before` to the model text.
    fn edited(&mut self, before: State, change: Change, expected: String) {
        assert_eq!(self.editor.text(), expected, "from {before:?}");
        if change != Change::default() {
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
                EditorError::Syntax(_)
                    | EditorError::WouldCreateMark
                    | EditorError::WouldBreakCodeBlock
            ),
            "{error}"
        );
        assert_eq!(self.state(), before);
    }

    fn insert(&mut self, new: &str) {
        let before = self.state();
        match self.editor.insert(new) {
            Ok(change) => {
                let expected = if new.is_empty() {
                    before.0.clone()
                } else {
                    replaced(&before.0, before.1, &normalised(new))
                };
                self.edited(before, change, expected);
            }
            Err(error) => self.refused(before, error),
        }
    }

    fn paste(&mut self, new: &str) {
        let before = self.state();
        match self.editor.paste(new) {
            Ok(change) => {
                let start = before.1.range().start;
                let line = before.0[..start].rfind('\n').map_or(0, |at| at + 1);
                let escaped = escape(&before.0[line..start], new);
                let mut expected = replaced(&before.0, before.1, &escaped);
                if self.editor.text() != expected {
                    // Inside a code block it goes in as it is.
                    expected = replaced(&before.0, before.1, &normalised(new));
                }
                if new.is_empty() {
                    expected = before.0.clone();
                }
                self.edited(before, change, expected);
            }
            Err(error) => self.refused(before, error),
        }
    }

    fn delete(&mut self, direction: Direction) {
        let before = self.state();
        let mut range = before.1.range();
        if range.is_empty() {
            let all = stops(&before.0);
            let at = range.start;
            match direction {
                Direction::Backward => range.start = *all.range(..at).next_back().unwrap_or(&at),
                Direction::Forward => range.end = *all.range(at + 1..).next().unwrap_or(&at),
            }
        }
        let expected = replaced(
            &before.0,
            Selection {
                anchor: range.start,
                head: range.end,
            },
            "",
        );
        match self.editor.delete(direction) {
            Ok(change) => self.edited(before, change, expected),
            Err(error) => self.refused(before, error),
        }
    }

    fn history(&mut self, undo: bool) {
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
        let before = self.state();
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
                    let expected = replaced(&before.0, before.1, &normalised(&new));
                    self.edited(before, change, expected);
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
        match rng.below(12) {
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
            }
            8 => self.history(true),
            9 => self.history(false),
            _ => self.ime(rng),
        }
        assert_eq!(self.editor.text(), self.text);
        check_state(&self.editor, false);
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
            check_state(&model.editor, false);
        }
        assert_eq!(model.editor.text(), first.0);
        for _ in 0..undone {
            model.editor.redo().unwrap();
        }
        check_state(&model.editor, false);
        if model.future.is_empty() {
            assert_eq!(model.editor.text(), last.0);
        }
    });
}
