//! Shared helpers: a seeded generator, text built from syntax pieces and short
//! ways to build a search index.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fastnotes_core::id::Id;
use fastnotes_core::search::{Entry, Index, Query};
use fastnotes_core::syntax::Document;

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

/// `default` seeds, or as many as FASTNOTES_ROUNDS asks for.
pub fn round_count(default: u64) -> u64 {
    std::env::var("FASTNOTES_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Runs `test` once per seed.
pub fn rounds(default: u64, mut test: impl FnMut(&mut Rng)) {
    for seed in 0..round_count(default) {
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
    "9",
    "x",
    "中",
    "é",
    "😀",
    " ",
    " ",
    " ",
    "  ",
    "\t",
    "\n",
    "\n",
    "\r",
    "\\",
    "\\\\",
    "`",
    "``",
    "```",
    "````",
    "*",
    "**",
    "***",
    "~",
    "~~",
    "[",
    "]",
    "(",
    ")",
    "![",
    "](a:",
    "[[n:",
    "]]",
    "#[t:",
    "@[n:",
    "#^",
    "^",
    "^k3f9",
    " ^a1",
    "due:",
    " due:2026-12-31",
    "replaces:",
    " replaces:^a1b2",
    ":",
    "-",
    "--",
    "---",
    "- ",
    "* ",
    "+ ",
    "1. ",
    "2) ",
    "# ",
    "## ",
    "#",
    "> ",
    ">",
    "|",
    "| ",
    " |",
    "[ ] ",
    "[x] ",
    "[!decision] ",
    "[!risk] ",
    ".",
    "!",
    "@",
    "due",
    "replaces",
];

/// A complete mark, so that random text often holds working ones.
fn mark(rng: &mut Rng) -> String {
    let patterns = [
        "[[n:I]]",
        "[[n:I#^ab1]]",
        "#[t:I]",
        "@[n:I]",
        "![pic](a:I)",
        "[a\\]b.txt](a:I)",
        "[中](a:I)",
    ];
    rng.pick(&patterns).replace('I', ID)
}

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

/// Syntax pieces glued at random.
pub fn fragments(rng: &mut Rng, max: usize) -> String {
    let mut out = String::new();
    for _ in 0..rng.below(max + 1) {
        if rng.below(12) == 0 {
            out.push_str(&mark(rng));
        } else if rng.below(20) == 0 {
            out.push_str(&field_line(rng));
        } else {
            out.push_str(rng.pick(FRAGMENTS));
        }
    }
    out
}

/// Arbitrary Unicode scalar values, biased towards ASCII.
pub fn unicode(rng: &mut Rng, max: usize) -> String {
    (0..rng.below(max + 1))
        .filter_map(|_| {
            let limit = if rng.below(2) == 0 { 128 } else { 0x11_0000 };
            char::from_u32(rng.below(limit) as u32)
        })
        .collect()
}

/// Mostly syntax pieces, sometimes arbitrary characters.
pub fn mixed(rng: &mut Rng) -> String {
    let mut out = String::new();
    for _ in 0..rng.below(8) {
        if rng.below(5) == 0 {
            out.push_str(&unicode(rng, 10));
        } else {
            out.push_str(&fragments(rng, 20));
        }
    }
    out
}

/// Every content byte belongs to exactly one inline, on character boundaries.
pub fn assert_tiles(doc: &Document) {
    let mut next_start = 0;
    for line in doc.lines() {
        assert_eq!(line.start, next_start);
        next_start = line.start + line.len + 1;
        let source = &doc.text()[line.range()];
        let mut at = line.content.start;
        for inline in &line.inlines {
            assert_eq!(inline.range.start, at, "{source:?}");
            assert!(inline.range.end > at, "{source:?}");
            at = inline.range.end;
            assert!(source
                .get(inline.range.start as usize..inline.range.end as usize)
                .is_some());
        }
        assert_eq!(at, line.content.end, "{source:?}");
    }
    assert_eq!(next_start, doc.text().len() + 1);
}

pub fn id(n: usize) -> Id {
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&(n as u64).to_be_bytes());
    Id(bytes)
}

pub fn entry<'a>(n: usize, title: &'a str, body: &'a str) -> Entry<'a> {
    Entry {
        id: id(n),
        title,
        body,
        kind: 0,
        date: n as i64,
        tags: Vec::new(),
        people: Vec::new(),
        project: None,
    }
}

pub fn index_of(notes: &[(&str, &str)]) -> Index {
    let mut index = Index::new();
    for (n, (title, body)) in notes.iter().enumerate() {
        index.put(entry(n, title, body));
    }
    index
}

pub fn text(text: &str) -> Query {
    Query {
        text: text.to_owned(),
        ..Query::default()
    }
}

pub fn found(index: &Index, query: &str) -> Vec<Id> {
    let results = index.search(&text(query), usize::MAX);
    results.hits.iter().map(|hit| hit.id).collect()
}
