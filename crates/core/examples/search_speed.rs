//! Measures building the search index and searching it, on made-up notes.
//!
//! Run with `cargo run --release -p fastnotes-core --example search_speed`.

use std::hint::black_box;
use std::time::{Duration, Instant};

use fastnotes_core::id::Id;
use fastnotes_core::search::{Entry, Index, Query};
use fastnotes_core::syntax::Document;

const NOTES: u64 = 10_000;
const RUNS: usize = 50;
const LIMIT: usize = 50;
const TARGET: Duration = Duration::from_millis(50);
/// Words put into a few notes only, so that there is something rare to find.
const RARE: &str = "quokka";

const CHINESE: &[&str] = &[
    "我们",
    "今天的",
    "会议",
    "讨论了",
    "项目",
    "进度",
    "需要",
    "确认",
    "下周",
    "完成",
    "系统",
    "测试",
    "问题",
    "已经",
    "解决",
    "客户",
    "反馈",
    "报告",
    "数据",
    "迁移",
    "方案",
    "的",
    "和",
    "在",
    "对",
    "预算",
    "审批",
    "流程",
    "时间表",
    "风险",
    "供应商",
    "合同",
    "培训",
    "版本",
    "发布",
];

const ENGLISH: &[&str] = &[
    "the",
    "meeting",
    "budget",
    "review",
    "server",
    "update",
    "release",
    "plan",
    "API",
    "status",
    "follow",
    "up",
    "with",
    "team",
    "deadline",
    "draft",
    "Q3",
    "report",
    "database",
    "migration",
];

/// A small xorshift generator, so that every run makes the same notes.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }

    fn pick(&mut self, list: &[&'static str]) -> &'static str {
        let at = self.below(list.len() as u64) as usize;
        list.get(at).copied().unwrap_or_default()
    }
}

fn sentence(rng: &mut Rng, out: &mut String) {
    let english = rng.below(4) == 0;
    for _ in 0..6 + rng.below(12) {
        if english || rng.below(12) == 0 {
            out.push_str(rng.pick(ENGLISH));
            out.push(' ');
        } else {
            out.push_str(rng.pick(CHINESE));
        }
    }
    out.push_str(if english { ". " } else { "。" });
}

/// The source of one note: mostly short, now and then long.
fn note(rng: &mut Rng, number: u64) -> String {
    let paragraphs = match rng.below(20) {
        0 => 20 + rng.below(30),
        _ => 1 + rng.below(7),
    };
    let mut out = String::from("## ");
    sentence(rng, &mut out);
    for _ in 0..paragraphs {
        out.push_str(match rng.below(4) {
            0 => "\n- [ ] ",
            1 => "\n- ",
            _ => "\n\n",
        });
        for _ in 0..1 + rng.below(3) {
            sentence(rng, &mut out);
        }
    }
    if number % 3000 == 7 {
        out.push_str(RARE);
    }
    out
}

fn title(rng: &mut Rng) -> String {
    let words = [rng.pick(CHINESE), rng.pick(CHINESE), rng.pick(ENGLISH)];
    words.join(" ")
}

/// Titles and the text a reader sees of every note.
fn notes() -> Vec<(String, String)> {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    (0..NOTES)
        .map(|number| {
            let title = title(&mut rng);
            let source = note(&mut rng, number);
            let body = match Document::parse(source) {
                Ok(document) => document.visible_text().text,
                Err(error) => {
                    eprintln!("note {number} left empty: {error:?}");
                    String::new()
                }
            };
            (title, body)
        })
        .collect()
}

fn build(notes: &[(String, String)]) -> Index {
    let mut index = Index::new();
    for (number, (title, body)) in notes.iter().enumerate() {
        let mut id = [0; 16];
        for (to, from) in id.iter_mut().zip((number as u64).to_be_bytes()) {
            *to = from;
        }
        index.put(Entry {
            id: Id(id),
            title,
            body,
            kind: 0,
            date: number as i64,
            tags: Vec::new(),
            people: Vec::new(),
            project: None,
        });
    }
    index
}

/// Times each query, `RUNS` times over, and prints one line for all of them.
fn measure(index: &Index, name: &str, queries: &[String]) {
    let mut times = Vec::with_capacity(RUNS * queries.len());
    let mut total = 0;
    for _ in 0..RUNS {
        for text in queries {
            let query = Query {
                text: text.clone(),
                ..Query::default()
            };
            let started = Instant::now();
            total = black_box(index.search(black_box(&query), LIMIT)).total;
            times.push(started.elapsed());
        }
    }
    times.sort_unstable();
    let median = times.get(times.len() / 2).copied().unwrap_or_default();
    let worst = times.last().copied().unwrap_or_default();
    let verdict = if worst <= TARGET { "ok" } else { "MISSED" };
    println!(
        "{name:<28} matches {total:>6}  median {:>7.2} ms  worst {:>7.2} ms  {verdict}",
        median.as_secs_f64() * 1e3,
        worst.as_secs_f64() * 1e3,
    );
}

/// What is searched for after each key press.
fn typed(query: &str) -> Vec<String> {
    let ends = query.char_indices().map(|(at, c)| at + c.len_utf8());
    ends.filter_map(|end| query.get(..end))
        .map(str::to_string)
        .collect()
}

fn main() {
    let started = Instant::now();
    let notes = notes();
    let made = started.elapsed();
    let bytes: usize = notes.iter().map(|(t, b)| t.len() + b.len()).sum();
    let units: usize = notes
        .iter()
        .map(|(t, b)| t.encode_utf16().count() + b.encode_utf16().count())
        .sum();
    println!(
        "{NOTES} notes, visible text {:.1} MiB as UTF-8, {:.1} MiB folded",
        bytes as f64 / 1048576.0,
        (units * 2) as f64 / 1048576.0
    );
    println!("generate, parse, visible text: {made:?}");

    let started = Instant::now();
    let index = build(&notes);
    println!("build index: {:?}", started.elapsed());
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    println!("threads {threads}, {RUNS} runs, limit {LIMIT}");

    let one = |text: &str| vec![text.to_string()];
    measure(&index, "rare word", &one(RARE));
    measure(&index, "common word", &one("会议"));
    measure(&index, "one Chinese character", &one("的"));
    measure(&index, "no match", &one("zebra飞船"));
    measure(
        &index,
        "typing, per key press",
        &typed("会议 budget review"),
    );
}
