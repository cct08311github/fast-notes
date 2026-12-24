//! Shared helpers: a seeded generator, random text, an independent oracle for
//! the stops and a screen that lays out only what changed.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use fastnotes_core::syntax::{Document, InlineKind, LineKind};
use fastnotes_edit::{Change, Editor, Run, RunKind};
use unicode_segmentation::UnicodeSegmentation;

/// 32 lowercase hexadecimal digits, a valid identifier.
pub const ID: &str = "0123456789abcdef0123456789abcdef";

/// A small xorshift generator; the same seed always gives the same text.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng((seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    pub fn pick<'a>(&mut self, list: &[&'a str]) -> &'a str {
        list[self.below(list.len())]
    }
}

/// Reports the seed when a test fails, including a panic inside the library.
struct Seed(u64);

impl Drop for Seed {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("failed with seed {}", self.0);
        }
    }
}

/// Runs `test` once per seed; FASTNOTES_ROUNDS changes the number of seeds.
pub fn rounds(default: u64, mut test: impl FnMut(&mut Rng)) {
    let count = std::env::var("FASTNOTES_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default);
    for seed in 0..count {
        let _report = Seed(seed);
        test(&mut Rng::new(seed));
    }
}

const FRAGMENTS: &[&str] = &[
    "[!log] ",
    "[!milestone] ",
    "@[n:",
    " by:[n:",
    " to:\"",
    "to:",
    "\"",
    "\\\"",
    " pct:5",
    " k:note",
    " on:2026-12-31",
    " from:tbd",
    " until:2027-01",
    " rep:yearly",
    "limit:",
    "tbd",
    "a",
    "b",
    "1",
    "x",
    "中",
    "文",
    " ",
    " ",
    " ",
    "\t",
    "\n",
    "\n",
    "\r",
    "\r\n",
    "\\",
    "`",
    "```",
    "````",
    "*",
    "**",
    "~~",
    "[",
    "]",
    "(",
    ")",
    "!",
    "@",
    "#",
    "![",
    "](a:",
    "[x](a:",
    "[[n:",
    "]]",
    "#[t:",
    "[t:",
    "@[n:",
    "[n:",
    "#^",
    "^",
    "^k3f9",
    " ^a1",
    "due",
    "due:",
    ":",
    " due:2026-12-31",
    "2026-12-31",
    "replaces",
    ":^a1",
    "-",
    "---",
    "- ",
    "- [ ] ",
    "- [!decision] ",
    "1. ",
    "# ",
    "> ",
    "|",
    "| ",
    " |",
    // Parts of graphemes.
    "\u{301}",
    "\u{200d}",
    "👨",
    "👩",
    "\u{1f1f9}",
    "\u{1f1fc}",
    "👍",
    "\u{1f3fd}",
    "\u{fe0f}",
    "\u{20e3}",
    "\u{1100}",
    "\u{1161}",
    "\u{11a8}",
    "क",
    "\u{94d}",
    "ष",
    "\u{93f}",
    "\u{600}",
];

/// Values of each field in the order they are written, `I` standing for an identifier.
const FIELD_WORDS: &[&str] = &[
    "@[n:I]",
    "due:tbd",
    "limit:2027-01",
    "proj:[n:I]",
    "focus:[n:I]",
    "rep:weekly",
    "done:2026-12-31",
    "replaces:^a1",
    "k:note",
    "on:2024-02-29",
    "by:[n:I]",
    "to:\"a \\\"b\\\" \\\\ ^c\"",
    "pct:50",
    "from:2027-01-31",
    "until:[n:I]",
    "^k3f9",
];

/// A list item with a state and some field words in order, fitting it or not.
fn field_line(rng: &mut Rng) -> String {
    let states = [
        "[ ]",
        "[x]",
        "[!decision]",
        "[!risk]",
        "[!log]",
        "[!milestone]",
    ];
    let mut out = format!("- {} a", rng.pick(&states));
    for word in FIELD_WORDS {
        if rng.below(4) == 0 {
            out.push(' ');
            out.push_str(&word.replace('I', ID));
        }
    }
    out.push('\n');
    out
}

/// Syntax and grapheme pieces glued at random, with a whole mark now and then.
pub fn fragments(rng: &mut Rng, max: usize) -> String {
    let marks = [
        "[[n:I]]",
        "[[n:I#^ab1]]",
        "#[t:I]",
        "@[n:I]",
        "![pic](a:I)",
        "[a\\]b.txt](a:I)",
        "\\*",
        "I)",
        "I]",
    ];
    let mut out = String::new();
    for _ in 0..rng.below(max + 1) {
        if rng.below(10) == 0 {
            out.push_str(&rng.pick(&marks).replace('I', ID));
        } else if rng.below(20) == 0 {
            out.push_str(&field_line(rng));
        } else {
            out.push_str(rng.pick(FRAGMENTS));
        }
    }
    out
}

fn is_atom(kind: &InlineKind) -> bool {
    matches!(
        kind,
        InlineKind::Escape
            | InlineKind::Note { .. }
            | InlineKind::Tag(_)
            | InlineKind::Person(_)
            | InlineKind::Attachment { .. }
    )
}

/// Every stop of a text, found the slow way from whole-line segmentation.
pub fn stops(text: &str) -> BTreeSet<usize> {
    let doc = Document::parse(text.to_string()).unwrap();
    let mut all = BTreeSet::new();
    for line in doc.lines() {
        // Nothing behind the content is a place for the caret.
        let source = &text[line.start..line.start + line.content.end as usize];
        let mut own: BTreeSet<usize> = source.grapheme_indices(true).map(|g| g.0).collect();
        own.extend([0, source.len()]);
        for inline in line.inlines.iter().filter(|i| is_atom(&i.kind)) {
            let (start, end) = (inline.range.start as usize, inline.range.end as usize);
            own.retain(|&at| at <= start || at >= end);
            own.extend([start, end]);
        }
        all.extend(own.into_iter().map(|at| at + line.start));
    }
    all
}

/// What the screen keeps of one paragraph.
pub type Shown = (LineKind, String, Vec<Run>);

pub fn shown(editor: &Editor, index: usize) -> Shown {
    let paragraph = editor.paragraph(index).expect("paragraph");
    (paragraph.kind, paragraph.text.into_owned(), paragraph.runs)
}

pub fn layout(editor: &Editor) -> Vec<Shown> {
    (0..editor.paragraph_count())
        .map(|i| shown(editor, i))
        .collect()
}

/// A screen that lays out only the paragraphs a change names.
pub struct Screen(pub Vec<Shown>);

impl Screen {
    pub fn new(editor: &Editor) -> Screen {
        Screen(layout(editor))
    }

    pub fn apply(&mut self, change: Change, editor: &Editor) {
        let new: Vec<Shown> = (change.first..change.first + change.added)
            .map(|i| shown(editor, i))
            .collect();
        self.0
            .splice(change.first..change.first + change.removed, new);
    }
}

/// Runs cover every paragraph, the paragraphs make up the text and the
/// document is what parsing the text gives.
pub fn check_state(editor: &Editor, composing: bool) {
    let text = editor.text();
    assert!(*editor.document() == Document::parse(text.to_string()).unwrap());
    let mut joined = Vec::new();
    for index in 0..editor.paragraph_count() {
        let paragraph = editor.paragraph(index).expect("paragraph");
        let mut at = 0;
        for run in &paragraph.runs {
            assert_eq!(run.range.start, at, "{:?}", paragraph);
            assert!(run.range.end > at, "{:?}", paragraph);
            assert!(paragraph.text.get(run.range.clone()).is_some());
            at = run.range.end;
        }
        assert_eq!(at, paragraph.text.len(), "{:?}", paragraph);
        let mut own = paragraph.text.to_string();
        for run in paragraph.runs.iter().rev() {
            if matches!(run.kind, RunKind::Preedit(_)) {
                own.replace_range(run.range.clone(), "");
            }
        }
        joined.push(own);
    }
    assert_eq!(joined.join("\n"), text);
    if !composing {
        let all = stops(text);
        let selection = editor.selection();
        assert!(all.contains(&selection.anchor), "{selection:?} in {text:?}");
        assert!(all.contains(&selection.head), "{selection:?} in {text:?}");
    }
}
