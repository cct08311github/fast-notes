//! The steps that undo and redo walk through.

use std::collections::VecDeque;

use crate::Selection;

/// Largest amount of text kept for undo and redo together, in bytes. The oldest
/// steps are dropped first.
pub const HISTORY_LIMIT: usize = 64 * 1024 * 1024;

/// Single edits of one kind that follow each other become one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    Typing,
    Backspace,
    ForwardDelete,
}

/// At `at`, `removed` was replaced by `inserted`.
#[derive(Clone, Debug)]
pub(crate) struct Step {
    pub at: usize,
    pub removed: String,
    pub inserted: String,
    pub before: Selection,
    pub after: Selection,
}

impl Step {
    /// What the step counts against the limit: what it holds, not only what it
    /// says. The fixed part keeps a huge number of tiny steps bounded too.
    fn size(&self) -> usize {
        size_of::<Step>() + self.removed.capacity() + self.inserted.capacity()
    }

    /// Neither step wrote anything, such as a space before fields.
    fn only_removed(&self, next: &Step) -> bool {
        self.inserted.is_empty() && next.inserted.is_empty()
    }

    /// Takes in the step that followed, if it continues this one.
    fn join(&mut self, next: &Step, group: Group) -> bool {
        let fits = match group {
            // Inside what the step wrote too: a space before fields is part of it.
            // Or it takes back a part of that.
            Group::Typing => {
                let offset = next.at.checked_sub(self.at);
                offset.is_some_and(|at| {
                    let taken = self.inserted.get(at..at + next.removed.len());
                    taken == Some(next.removed.as_str())
                        && (next.removed.is_empty() || next.inserted.is_empty())
                })
            }
            Group::Backspace => self.only_removed(next) && next.at + next.removed.len() == self.at,
            Group::ForwardDelete => self.only_removed(next) && next.at == self.at,
        };
        if !fits {
            return false;
        }
        match group {
            Group::Typing => {
                let at = next.at - self.at;
                self.inserted
                    .replace_range(at..at + next.removed.len(), &next.inserted);
            }
            Group::Backspace => {
                self.removed.insert_str(0, &next.removed);
                self.at = next.at;
            }
            Group::ForwardDelete => self.removed.push_str(&next.removed),
        }
        self.after = next.after;
        true
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct History {
    done: VecDeque<Step>,
    undone: Vec<Step>,
    /// Size of both lists.
    size: usize,
    /// The group the last done step may still grow by.
    open: Option<Group>,
}

impl History {
    /// Adds a new step, which ends every chance to redo. Writing what was there
    /// already is none: it leaves undo and redo as they were.
    pub fn record(&mut self, step: Step, group: Option<Group>) {
        if step.removed == step.inserted {
            self.open = None;
            return;
        }
        self.size -= self.undone.drain(..).map(|step| step.size()).sum::<usize>();
        let joined = match (group, self.done.back_mut()) {
            (Some(group), Some(last)) if self.open == Some(group) => {
                let before = last.size();
                let joined = last.join(&step, group);
                self.size = self.size - before + last.size();
                joined
            }
            _ => false,
        };
        if !joined {
            self.size += step.size();
            self.done.push_back(step);
        }
        self.open = group;
        // A run taken back as a whole leaves nothing to undo.
        let empty = |step: &Step| step.removed == step.inserted;
        if joined && self.done.back().is_some_and(empty) {
            self.size -= self.done.pop_back().map_or(0, |step| step.size());
            self.open = None;
        }
        while self.size > HISTORY_LIMIT {
            let Some(oldest) = self.done.pop_front() else {
                break;
            };
            self.size -= oldest.size();
        }
    }

    /// True while a run of typing goes on.
    pub fn is_typing(&self) -> bool {
        self.open == Some(Group::Typing)
    }

    /// Ends the joining of steps.
    pub fn close(&mut self) {
        self.open = None;
    }

    pub fn last_done(&self) -> Option<&Step> {
        self.done.back()
    }

    pub fn last_undone(&self) -> Option<&Step> {
        self.undone.last()
    }

    /// Moves the last done step over to redo.
    pub fn undone(&mut self) {
        self.undone.extend(self.done.pop_back());
        self.close();
    }

    /// Drops the step last taken back, so that it cannot be done again.
    pub fn forget_undone(&mut self) {
        self.size -= self.undone.pop().map_or(0, |step| step.size());
    }

    /// Moves it back.
    pub fn redone(&mut self) {
        self.done.extend(self.undone.pop());
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use crate::Editor;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn steps_in_a_long_line_hold_no_more_than_their_text() {
        let mut note = Editor::new("a".repeat(100_000)).unwrap();
        let count = 20;
        for n in 0..count {
            note.select(n * 10, n * 10 + 1).unwrap();
            note.insert("").unwrap();
            note.delete(crate::Direction::Backward).unwrap();
        }
        let history = &note.history;
        assert_eq!(history.done.len(), count);
        let held: usize = history
            .done
            .iter()
            .map(|step| step.removed.capacity() + step.inserted.capacity())
            .sum();
        assert!(held < 1000, "{held}");
        assert!(history.size < count * 200, "{}", history.size);
    }
}
