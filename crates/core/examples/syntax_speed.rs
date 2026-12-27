//! Prints how long parsing takes for the worst 4 MiB texts and for one edit.
//! Run with `cargo run --release --example syntax_speed`.

use std::hint::black_box;
use std::time::{Duration, Instant};

use fastnotes_core::syntax::{Document, MAX_BYTES, MAX_LINES};

const ID: &str = "0123456789abcdef0123456789abcdef";

/// `piece` repeated up to the byte limit.
fn filled(piece: &str) -> String {
    piece.repeat(MAX_BYTES / piece.len())
}

/// Runs of 1, 2, 3 and more backticks, so that few find a partner.
fn growing_runs() -> String {
    let mut text = String::new();
    for length in 1.. {
        if text.len() + length + 1 > MAX_BYTES {
            break;
        }
        text.push_str(&"`".repeat(length));
        text.push('a');
    }
    text
}

fn deep_lists() -> String {
    let line = format!("{}- [ ] item due:2026-12-31 ^a1", " ".repeat(62));
    vec![line; MAX_LINES].join("\n")
}

/// A meeting note of about `size` bytes with the usual mix of constructs.
fn realistic(size: usize) -> String {
    let block = format!(
        "## Weekly review ^h1\n\
         The **current** plan is *unchanged*; see [[n:{ID}]] and #[t:{ID}].\n\
         - [ ] send the figures to @[n:{ID}] due:2026-12-31 ^k3f9\n\
         - [!decision] keep the `old --format` option ^d1\n\
         > quoted remark with a file [report.pdf](a:{ID})\n\
         | name | value |\n\
         \n\
         這是一段沒有任何記號的中文內容，用來代表一般筆記裡的長段落文字。\n\
         ```\ncode line\n```\n"
    );
    block.repeat(size / block.len())
}

fn best_of(times: u32, mut work: impl FnMut() -> Duration) -> Duration {
    (0..times).map(|_| work()).min().unwrap_or_default()
}

fn time_parse(text: &str) -> Duration {
    best_of(9, || {
        let copy = text.to_string();
        let start = Instant::now();
        let document = black_box(Document::parse(copy));
        let elapsed = start.elapsed();
        if let Err(error) = document {
            println!("refused: {error}");
        }
        elapsed
    })
}

/// One character inserted in the middle, then removed again outside the timing.
fn time_edit(text: String) -> Duration {
    let mut at = text.len() / 2;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let Ok(mut document) = Document::parse(text) else {
        return Duration::ZERO;
    };
    best_of(20, || {
        let start = Instant::now();
        let result = black_box(document.edit(at..at, "z"));
        let elapsed = start.elapsed();
        if result.and_then(|_| document.edit(at..at + 1, "")).is_err() {
            println!("edit refused");
        }
        elapsed
    })
}

fn main() {
    let cases = [
        ("plain Chinese", filled("這是一般的中文筆記內容。")),
        ("realistic note", realistic(MAX_BYTES / 5)),
        ("[", filled("[")),
        ("*", filled("*")),
        ("*a", filled("*a")),
        ("backtick runs", growing_runs()),
        ("\\*", filled("\\*")),
        ("|", filled("|")),
        ("[[n:", filled("[[n:")),
        ("#[t:", filled("#[t:")),
        (" ^a", filled(" ^a")),
        ("![", filled("![")),
        ("deep lists", deep_lists()),
    ];
    let mut plain = 0.0;
    println!("parse, best of 9:");
    for (name, text) in &cases {
        let time = time_parse(text);
        let per_byte = time.as_nanos() as f64 / text.len() as f64;
        if plain == 0.0 {
            plain = per_byte;
        }
        println!(
            "{name:>16} {:>8} bytes {:>9.2} ms {per_byte:>7.2} ns/byte {:>6.1}x plain",
            text.len(),
            time.as_secs_f64() * 1000.0,
            per_byte / plain
        );
    }
    println!("one character edit, best of 20:");
    for (name, text) in [
        ("realistic 100 KB", realistic(100 * 1024)),
        ("4 MiB one line [", "[".repeat(MAX_BYTES - 1)),
        ("4 MiB one line *a", "*a".repeat(MAX_BYTES / 2 - 1)),
    ] {
        let time = time_edit(text);
        println!("{name:>18} {:>9.3} ms", time.as_secs_f64() * 1000.0);
    }
}
