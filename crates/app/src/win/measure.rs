//! Times the window on a long invented note: `--measure FILE`.

use std::fmt::Write as _;
use std::process::Command;
use std::time::{Duration, Instant};

use fast_ui::ime::{Composition, Event};
use windows::Win32::Foundation::{FILETIME, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::UpdateWindow;
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::times::{self, PHASES};
use super::window::{create, frames, ime_events, present_at_once, with_view};
use crate::sample;

const LINES: usize = 10_000;
const TIMES: usize = 30;
const PROCESSES: usize = 7;

/// The lines typed in: a paragraph, a wrapped paragraph and a table row.
type Places = [usize; 3];

/// A note of every kind of line, the same on every run, and the lines typed in
/// near its start and in its middle.
fn long_note() -> (String, Places, Places) {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut below = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let id = "000000000000000000000000000000a1";
    let long = "這是一段很長的範例文字，用來測試換行與排版：The quick brown fox jumps over the lazy dog，然後繼續寫中文。".repeat(3);
    let mut lines: Vec<String> = Vec::with_capacity(LINES + 10);
    let (mut start, mut middle) = (None, None);
    while lines.len() < LINES {
        if start.is_none() || (middle.is_none() && lines.len() >= LINES / 2) {
            let at = lines.len();
            lines.push("## 量測段落".into());
            lines.push("一般段落：今天整理展示流程。".into());
            lines.push(long.clone());
            lines.push("| 項目 | 負責人 | 狀態 |".into());
            lines.push(String::new());
            let places = Some([at + 1, at + 2, at + 3]);
            if start.is_none() {
                start = places;
            } else {
                middle = places;
            }
        }
        let n = lines.len();
        match below(14) {
            0 => lines.push(format!(
                "{} 第 {n} 節 Section",
                "#".repeat(1 + below(6) as usize)
            )),
            1 => lines.push(format!("第 {n} 行：討論樣品的進度與下一步。")),
            2 => lines.push(long.clone()),
            3 => lines.push("混排**粗體**、*斜體*、~~刪除線~~與`code`，编号简体说明。".into()),
            4 => lines.push(format!("提到 @[n:{id}]，參考 [[n:{id}]]，標籤 #[t:{id}]。")),
            5 => lines.push("- 清單項目 with English".into()),
            6 => lines.push("  - 第二層項目 ✅".into()),
            7 => lines.push(format!("{}. 編號項目", 1 + below(9))),
            8 => lines.push("- [ ] 寄出草稿 due:2026-12-31".into()),
            9 => lines.push("> 引用：先求正確，再求快。".into()),
            10 => lines
                .extend(["```rust", "fn main() {", "    let x = 1;", "}", "```"].map(String::from)),
            11 => {
                lines.extend(["| 草稿 | 甲 | done |", "| 定稿 | 乙 | 👍 |", ""].map(String::from))
            }
            12 => lines.push("---".into()),
            _ => lines.push(String::new()),
        }
    }
    let text = lines.join("\n");
    (text, start.unwrap_or_default(), middle.unwrap_or_default())
}

fn fail(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn send(hwnd: HWND, msg: u32, w: usize, l: isize) {
    // SAFETY: a window of this thread; no message here takes a pointer.
    unsafe { SendMessageW(hwnd, msg, Some(WPARAM(w)), Some(LPARAM(l))) };
}

fn draw(hwnd: HWND) {
    // SAFETY: a window of this thread.
    let _ = unsafe { UpdateWindow(hwnd) };
}

/// Answers what waits in the queue, so that the system does not think the window hangs.
fn pump() {
    let mut msg = MSG::default();
    // SAFETY: `msg` outlives the calls.
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn key(hwnd: HWND, key: VIRTUAL_KEY, ctrl: bool) {
    let mut keys = [0u8; 256];
    keys[usize::from(VK_CONTROL.0)] = if ctrl { 0x80 } else { 0 };
    // SAFETY: the arrays outlive the calls.
    let _ = unsafe { SetKeyboardState(&keys) };
    send(hwnd, WM_KEYDOWN, usize::from(key.0), 0);
    let _ = unsafe { SetKeyboardState(&[0; 256]) };
}

fn show(text: String) -> Result<HWND, String> {
    let hwnd = create(text, sample::names(), None).map_err(fail)?;
    // SAFETY: a window of this thread.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
    draw(hwnd);
    Ok(hwnd)
}

fn ticks(t: FILETIME) -> u64 {
    u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)
}

/// In a process of its own: prints the milliseconds from the creation of the
/// process to the end of the first frame.
pub fn first_frame(which: &str) -> Result<(), String> {
    present_at_once();
    let text = match which {
        "long" => long_note().0,
        _ => sample::text(),
    };
    show(text)?;
    let drawn = frames() > 0;
    let (mut made, mut x, mut y, mut z) = Default::default();
    // SAFETY: the results are written to locals.
    let now = unsafe {
        GetProcessTimes(GetCurrentProcess(), &mut made, &mut x, &mut y, &mut z).map_err(fail)?;
        GetSystemTimePreciseAsFileTime()
    };
    if !drawn {
        return Err("no frame was drawn".to_string());
    }
    println!(
        "{}",
        ticks(now).saturating_sub(ticks(made)) as f64 / 10_000.0
    );
    Ok(())
}

/// Private bytes of this process, in MiB.
fn memory() -> f64 {
    let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = std::mem::size_of_val(&m) as u32;
    // SAFETY: the extended structure starts with the plain one, and its size is given.
    let _ = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut m as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            size,
        )
    };
    m.PrivateUsage as f64 / 1_048_576.0
}

/// The rows of the table.
struct Table(String);

impl Table {
    /// A row of samples in milliseconds, with the mean of each phase.
    fn row(&mut self, name: &str, mut all: Vec<f64>, spent: [Duration; PHASES]) {
        all.sort_by(f64::total_cmp);
        let n = all.len();
        let at = |q: f64| {
            let i = ((n as f64 * q).ceil() as usize).clamp(1, n.max(1)) - 1;
            all.get(i).copied().unwrap_or(f64::NAN)
        };
        let _ = write!(
            self.0,
            "{name:<34} {n:>4} {:>8.2} {:>8.2} {:>8.2}",
            at(0.5),
            at(0.95),
            at(1.0)
        );
        let mean = |d: Duration| d.as_secs_f64() * 1000.0 / n.max(1) as f64;
        let mut other = all.iter().sum::<f64>() / n.max(1) as f64;
        for phase in spent {
            other -= mean(phase);
            let _ = write!(self.0, " {:>7.2}", mean(phase));
        }
        let _ = writeln!(self.0, " {:>7.2}", other.max(0.0));
    }

    /// Times `act` and the frame after it, `count` times; `ready` is not timed.
    /// A time without a new frame is left out.
    fn time(
        &mut self,
        name: &str,
        hwnd: HWND,
        count: usize,
        mut ready: impl FnMut(usize),
        mut act: impl FnMut(usize),
    ) {
        let mut all = Vec::with_capacity(count);
        let mut spent = [Duration::ZERO; PHASES];
        for i in 0..count {
            ready(i);
            draw(hwnd);
            pump();
            times::take();
            let before = frames();
            let start = Instant::now();
            act(i);
            draw(hwnd);
            let time = start.elapsed();
            let phases = times::take();
            if frames() > before {
                all.push(time.as_secs_f64() * 1000.0);
                for (sum, phase) in spent.iter_mut().zip(phases) {
                    *sum += phase;
                }
            }
        }
        self.row(name, all, spent);
    }
}

fn caret_to(hwnd: HWND, line: usize) {
    with_view(|v| v.set_caret(line));
    key(hwnd, VK_END, false);
}

fn typing(table: &mut Table, hwnd: HWND, place: &str, lines: Places) {
    let kinds = ["paragraph", "wrapped paragraph", "table row"];
    for (kind, line) in kinds.iter().zip(lines) {
        caret_to(hwnd, line);
        table.time(
            &format!("type, {kind}, {place}"),
            hwnd,
            TIMES,
            |_| {},
            |_| send(hwnd, WM_CHAR, '字' as usize, 0),
        );
        // Back to the note as it was.
        for _ in 0..TIMES {
            key(hwnd, VIRTUAL_KEY(0x5a), true);
        }
    }
    caret_to(hwnd, lines[0]);
    let enter = |_| key(hwnd, VK_RETURN, false);
    table.time(&format!("Enter, {place}"), hwnd, TIMES, |_| {}, enter);
    let back = |_| key(hwnd, VK_BACK, false);
    table.time(
        &format!("Backspace at line start, {place}"),
        hwnd,
        TIMES,
        |_| {},
        back,
    );
    let write = |_| send(hwnd, WM_CHAR, 'a' as usize, 0);
    let undo = |_| key(hwnd, VIRTUAL_KEY(0x5a), true);
    table.time(&format!("undo, {place}"), hwnd, TIMES, write, undo);
    ime_events(hwnd, vec![Event::Started]);
    table.time(
        &format!("composition update, {place}"),
        hwnd,
        TIMES,
        |_| {},
        |i| {
            let text: Vec<u16> = "今天的會議"[..3 * (1 + i % 5)].encode_utf16().collect();
            let cursor = text.len();
            let composed = Composition {
                text,
                cursor,
                segments: Vec::new(),
            };
            ime_events(hwnd, vec![Event::Updated(composed)]);
        },
    );
    ime_events(hwnd, vec![Event::Cancelled]);
}

/// Opens a window on the long note, times it and writes the table to `file`.
pub fn run(file: &str) -> Result<(), String> {
    let program = std::env::current_exe().map_err(fail)?;
    let mut table = Table(String::new());
    for which in ["sample", "long"] {
        let mut all = Vec::new();
        for _ in 0..PROCESSES {
            let out = Command::new(&program)
                .args(["--first-frame", which])
                .output()
                .map_err(fail)?;
            if !out.status.success() {
                return Err(String::from_utf8_lossy(&out.stderr).into_owned());
            }
            let text = String::from_utf8_lossy(&out.stdout);
            all.push(text.trim().parse().map_err(fail)?);
        }
        let name = format!("process start to first frame, {which}");
        table.row(&name, all, Default::default());
    }

    present_at_once();
    let (text, start, middle) = long_note();
    let (lines, bytes) = (text.lines().count(), text.len());
    let hwnd = show(text)?;
    pump();
    let opened = memory();
    let (size, dpi) = (
        with_view(|v| v.size()).unwrap_or_default(),
        // SAFETY: a window of this thread.
        unsafe { GetDpiForWindow(hwnd) },
    );

    typing(&mut table, hwnd, "start", start);
    typing(&mut table, hwnd, "middle", middle);

    let top = |_| key(hwnd, VK_HOME, true);
    top(0);
    let wheel = |_| send(hwnd, WM_MOUSEWHEEL, usize::from((-120i16) as u16) << 16, 0);
    table.time("wheel step", hwnd, 200, |_| {}, wheel);
    top(0);
    table.time(
        "Page Down",
        hwnd,
        300,
        |_| {},
        |_| key(hwnd, VK_NEXT, false),
    );
    // A new width forgets the measured heights: what is jumped to was never laid out.
    let forget = |_| {
        with_view(|v| {
            let (w, h) = v.size();
            v.resize(w - 1.0, h);
            v.resize(w, h);
        });
        top(0);
    };
    table.time("Ctrl+End", hwnd, 10, forget, |_| key(hwnd, VK_END, true));

    forget(0);
    let scale = dpi as f32 / 96.0;
    let point = |x: f32, y: f32| {
        let part = |v: f32| (v * scale).round() as i32 as u16 as usize;
        (part(x) | (part(y) << 16)) as isize
    };
    let x = size.0 - 5.0;
    send(hwnd, WM_LBUTTONDOWN, 0, point(x, 4.0));
    table.time(
        "drag the scrollbar",
        hwnd,
        60,
        |_| {},
        |i| {
            // Jumps about, further each time, so that the places are new.
            let y = 4.0 + ((i * 37) % 60) as f32 / 60.0 * (size.1 - 8.0);
            send(hwnd, WM_MOUSEMOVE, 0, point(x, y));
        },
    );
    send(hwnd, WM_LBUTTONUP, 0, point(x, 4.0));

    let pasted = "貼上的一行 pasted line **粗體**\n".repeat(200);
    caret_to(hwnd, middle[0]);
    let back = |i: usize| {
        if i > 0 {
            key(hwnd, VIRTUAL_KEY(0x5a), true);
        }
    };
    // As the clipboard keys do, but without touching the clipboard.
    table.time("paste 200 lines", hwnd, 10, back, |_| {
        with_view(|v| v.paste(&pasted));
        // SAFETY: a window of this thread.
        let _ = unsafe { windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false) };
    });
    table.time("select all", hwnd, 10, top, |_| {
        key(hwnd, VIRTUAL_KEY(0x41), true)
    });

    let head = format!(
        "Screen trial, release build. Times in milliseconds.\n\
         NOT THE NUMBERS OF A REAL PC: a build machine without a graphics card draws in software.\n\
         Presenting does not wait for the screen's refresh (D2D1_PRESENT_OPTIONS_IMMEDIATELY).\n\
         From the message to the end of the drawn frame. view {:.0}x{:.0} DIP at {dpi} dpi; \
         note: {lines} lines, {} KiB, fixed seed; {} processors.\n\
         Private bytes: {opened:.1} MiB after opening, {:.1} MiB after everything.\n\
         Columns after 'worst' are means: layout, height index, drawing, present (EndDraw, \
         where Direct2D carries the drawing out), other (editing and the rest).\n\n\
         {:<34} {:>4} {:>8} {:>8} {:>8} {:>7} {:>7} {:>7} {:>7} {:>7}\n",
        size.0,
        size.1,
        bytes / 1024,
        std::thread::available_parallelism().map_or(0, usize::from),
        memory(),
        "what",
        "n",
        "median",
        "p95",
        "worst",
        "layout",
        "index",
        "draw",
        "present",
        "other",
    );
    std::fs::write(file, head + &table.0).map_err(fail)?;
    // SAFETY: a window of this thread.
    let _ = unsafe { DestroyWindow(hwnd) };
    Ok(())
}
