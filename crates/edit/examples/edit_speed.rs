//! Prints how long editing takes in large notes, on the machine it runs on.
//! Run with `cargo run --release -p fastnotes-edit --example edit_speed`.

use std::hint::black_box;
use std::process::Command;
use std::time::{Duration, Instant};

use fastnotes_core::syntax::{Document, MAX_BYTES, MAX_LINES};
use fastnotes_edit::{Change, Direction, Editor, EditorError, ImeEvent, Motion};

const ID: &str = "0123456789abcdef0123456789abcdef";
const KEYS: usize = 2_000;

/// A note just below both limits: mainly Chinese, with the usual constructs.
fn realistic() -> String {
    let sentence = "本週進度依照原定計畫推進，尚待確認的事項請在下次會議前整理完成。";
    let mut lines: Vec<String> = Vec::new();
    let mut size = 0;
    for number in 0.. {
        let line = match number % 40 {
            0 => format!("## 第 {number} 段 工作紀錄 ^h{number}"),
            3 => format!("- [ ] 寄送資料給 @[n:{ID}] due:2026-12-31 ^t{number}"),
            4 => format!("- [!decision] 保留**現行**做法 ^d{number}"),
            5 => format!("  - 參考 [[n:{ID}]] 與 #[t:{ID}]"),
            10 => "| 項目 | 數值 | 說明 |".to_string(),
            11 | 12 => format!("| {sentence} | 100 | [report.pdf](a:{ID}) |"),
            20 => "```".to_string(),
            21..=24 => "let total = items.iter().sum(); // 合計".to_string(),
            25 => "```".to_string(),
            1 | 9 | 19 | 29 => String::new(),
            _ => sentence.repeat(2 + number % 3),
        };
        size += line.len() + 1;
        if size > MAX_BYTES - 64 * 1024 || lines.len() == MAX_LINES - 100 {
            break;
        }
        lines.push(line);
    }
    lines.join("\n")
}

struct Times(Vec<Duration>);

impl Times {
    fn measure(&mut self, work: impl FnOnce()) {
        let start = Instant::now();
        work();
        self.0.push(start.elapsed());
    }

    fn report(mut self, name: &str) {
        self.0.sort();
        let at = |share: usize| {
            let index = (self.0.len() * share / 100).min(self.0.len().saturating_sub(1));
            self.0.get(index).copied().unwrap_or_default()
        };
        println!(
            "  {name:<44} median {:>10.3?}  p99 {:>10.3?}  worst {:>10.3?}  n={}",
            at(50),
            at(99),
            at(100),
            self.0.len()
        );
    }
}

/// What a screen does after a change: lay out the changed paragraphs, here at
/// most a screenful of them.
fn view(editor: &Editor, change: Result<Change, EditorError>) {
    match change {
        Ok(change) => {
            for index in change.first..change.first + change.added.min(60) {
                black_box(editor.paragraph(index));
            }
        }
        Err(error) => println!("refused: {error}"),
    }
}

fn timed(editor: &mut Editor, times: &mut Times, work: impl FnOnce(&mut Editor) -> ImeResult) {
    times.measure(|| {
        let change = work(editor);
        view(editor, change);
    });
}

type ImeResult = Result<Change, EditorError>;

fn open(text: String) -> Option<Editor> {
    match Editor::new(text) {
        Ok(editor) => Some(editor),
        Err(error) => {
            println!("refused: {error}");
            None
        }
    }
}

fn typing(text: &str) {
    let mut parse = Times(Vec::new());
    for _ in 0..20 {
        let copy = text.to_string();
        parse.measure(|| {
            black_box(Document::parse(copy).ok());
        });
    }
    println!("A. parsing the whole note");
    parse.report("parse");

    println!("B. in the middle of the note, with the view of the changed paragraph");
    let Some(mut editor) = open(text.to_string()) else {
        return;
    };
    let middle = editor.position_at(editor.paragraph_count() / 2 + 6, 30);
    let _ = editor.select(middle, middle);
    let mut times = Times(Vec::new());
    for _ in 0..KEYS {
        timed(&mut editor, &mut times, |e| e.insert("字"));
    }
    times.report("insert one character");
    let mut times = Times(Vec::new());
    for _ in 0..KEYS {
        timed(&mut editor, &mut times, |e| e.delete(Direction::Backward));
    }
    times.report("backspace");
    let mut updates = Times(Vec::new());
    let mut commits = Times(Vec::new());
    for key in 0..KEYS {
        let preedit = if key % 2 == 0 { "ㄓㄨㄥ" } else { "中" };
        timed(&mut editor, &mut updates, |e| {
            e.handle_ime(ImeEvent::Update {
                text: preedit.to_string(),
                segments: Vec::new(),
                cursor: preedit.len(),
            })
        });
        timed(&mut editor, &mut commits, |e| {
            e.handle_ime(ImeEvent::Commit("中".to_string()))
        });
    }
    updates.report("input method update");
    commits.report("input method commit");
    let mut times = Times(Vec::new());
    for _ in 0..KEYS {
        timed(&mut editor, &mut times, Editor::undo);
    }
    times.report("undo");

    println!("C. a code fence on the third line (the editor call and a screenful)");
    let mut opening = Times(Vec::new());
    let mut closing = Times(Vec::new());
    let top = editor.position_at(2, 0);
    for _ in 0..20 {
        let _ = editor.select(top, top);
        timed(&mut editor, &mut opening, |e| e.insert("```\n"));
        timed(&mut editor, &mut closing, |e| e.insert("```\n"));
        // Back to the note as it was, outside the timing.
        let _ = editor.undo();
        let _ = editor.undo();
    }
    opening.report("open the fence");
    closing.report("close it");
}

/// Times the caret going right and left in one long line. A sample is 100
/// moves, as one is often below the resolution of the clock.
fn moves(name: &str, text: String, samples: usize) {
    let size = text.len();
    let Some(mut editor) = open(text) else {
        return;
    };
    println!("D. {name}, one line of {size} bytes, caret in the middle");
    let _ = editor.select(size / 2, size / 2);
    for (label, motion) in [
        ("right, 100 moves", Motion::Right),
        ("left, 100 moves", Motion::Left),
    ] {
        let mut times = Times(Vec::new());
        for _ in 0..samples {
            times.measure(|| {
                for _ in 0..100 {
                    let _ = black_box(editor.move_caret(motion, false));
                }
            });
        }
        times.report(label);
    }
    let mut times = Times(Vec::new());
    for _ in 0..20 {
        timed(&mut editor, &mut times, |e| e.insert("a"));
    }
    times.report("insert one character (reparses the line)");
}

/// One huge grapheme: every move has to cross all of it.
fn long_grapheme() {
    let text = format!("a{}b", "\u{301}".repeat((1 << 19) - 1));
    let size = text.len();
    let Some(mut editor) = open(text) else {
        return;
    };
    println!("D. a letter and combining marks, one grapheme in {size} bytes");
    let mut right = Times(Vec::new());
    let mut left = Times(Vec::new());
    for _ in 0..50 {
        right.measure(|| {
            let _ = black_box(editor.move_caret(Motion::Right, false));
        });
        left.measure(|| {
            let _ = black_box(editor.move_caret(Motion::Left, false));
        });
    }
    right.report("right, over the grapheme");
    left.report("left, back over it");
}

fn output(program: &str, arguments: &[&str]) -> String {
    let out = Command::new(program).args(arguments).output();
    out.map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default()
}

fn main() {
    let cores = std::thread::available_parallelism().map_or(0, usize::from);
    println!(
        "CPU: {}, {cores} cores; OS: {} {}; {}",
        output("sysctl", &["-n", "machdep.cpu.brand_string"]),
        output("uname", &["-s"]),
        output("sw_vers", &["-productVersion"]),
        output("date", &["+%Y-%m-%d %H:%M"]),
    );
    println!("load at start: {}", output("uptime", &[]));
    println!("These numbers are of this Mac only.");

    let text = realistic();
    let lines = text.split('\n').count();
    println!("note: {} bytes, {lines} lines", text.len());
    typing(&text);

    moves("Chinese", "中".repeat(MAX_BYTES / 3 - 100), 100);
    moves("flags", "\u{1f1f9}\u{1f1fc}".repeat((1 << 20) / 8), 5);
    long_grapheme();
    println!("load at end: {}", output("uptime", &[]));
}
