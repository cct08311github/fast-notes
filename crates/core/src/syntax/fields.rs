//! The values written at the end of a line.

use std::fmt;

use super::inline::Mark;
use super::values::{Anchor, Due, Limit, LogKind, LogText, Percent, Repeat, Value};
use crate::date::Date;
use crate::id::Id;

/// Every field name of the syntax. Text from elsewhere gets the colon behind
/// any of them escaped.
pub(super) const NAMES: [&str; 14] = [
    "due", "limit", "proj", "focus", "rep", "done", "by", "on", "k", "to", "pct", "from", "until",
    "replaces",
];

/// The trailing fields of a line, declared in the order they are written.
/// Which of them a line can have depends on its state. Displayed, they are the
/// text to put at its end.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fields {
    /// `@[n:person]`, who does a task.
    pub assignee: Option<Id>,
    /// `due:`, on tasks.
    pub due: Option<Due>,
    /// `limit:`, on tasks.
    pub limit: Option<Limit>,
    /// `proj:`, on tasks.
    pub project: Option<Id>,
    /// `focus:`, on tasks.
    pub focus: Option<Id>,
    /// `rep:`, on tasks.
    pub repeat: Option<Repeat>,
    /// `done:`, on finished tasks.
    pub done: Option<Date>,
    /// `replaces:`, on decisions.
    pub replaces: Option<Anchor>,
    /// `k:`, on logs.
    pub kind: Option<LogKind>,
    /// `on:`, on logs and milestones.
    pub on: Option<Date>,
    /// `by:`, on every line with a state.
    pub by: Option<Id>,
    /// `to:`, on logs.
    pub to: Option<LogText>,
    /// `pct:`, on logs.
    pub progress: Option<Percent>,
    /// `from:`, on logs.
    pub from: Option<Value>,
    /// `until:`, on logs.
    pub until: Option<Value>,
    /// `^name`, the name of this line.
    pub anchor: Option<Anchor>,
}

impl Fields {
    /// No field at all.
    pub(super) const NONE: Fields = Fields {
        assignee: None,
        due: None,
        limit: None,
        project: None,
        focus: None,
        repeat: None,
        done: None,
        replaces: None,
        kind: None,
        on: None,
        by: None,
        to: None,
        progress: None,
        from: None,
        until: None,
        anchor: None,
    };

    /// True when the line has no field.
    pub fn is_empty(&self) -> bool {
        *self == Fields::default()
    }

    /// The fields as written, in order. They end the line one space apart.
    pub fn written(&self) -> Vec<String> {
        // Named one by one, so that a new field cannot be forgotten here.
        let Fields {
            assignee,
            due,
            limit,
            project,
            focus,
            repeat,
            done,
            replaces,
            kind,
            on,
            by,
            to,
            progress,
            from,
            until,
            anchor,
        } = self;
        let all = [
            assignee.map(|id| Mark::Person(id).to_string()),
            due.map(|v| format!("due:{v}")),
            limit.map(|v| format!("limit:{v}")),
            project.map(|id| format!("proj:[n:{id}]")),
            focus.map(|id| format!("focus:[n:{id}]")),
            repeat.map(|v| format!("rep:{v}")),
            done.map(|v| format!("done:{v}")),
            replaces.map(|v| format!("replaces:^{v}")),
            kind.map(|v| format!("k:{v}")),
            on.map(|v| format!("on:{v}")),
            by.map(|id| format!("by:[n:{id}]")),
            to.as_ref().map(|v| format!("to:{v}")),
            progress.map(|v| format!("pct:{v}")),
            from.map(|v| format!("from:{v}")),
            until.map(|v| format!("until:{v}")),
            anchor.map(|v| format!("^{v}")),
        ];
        all.into_iter().flatten().collect()
    }
}

impl fmt::Display for Fields {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.written().join(" "))
    }
}
