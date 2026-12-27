//! The program itself: one that was ended by force says so when it starts again.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowThreadProcessId, PostMessageW, WM_ENDSESSION,
};

/// Closes the program also when the test fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(folder: &Path) -> Running {
    let mut program = Command::new(env!("CARGO_BIN_EXE_fastnotes-trial"));
    Running(program.env("LOCALAPPDATA", folder).spawn().unwrap())
}

/// Waits for it for as long as the program runs.
fn until(program: &mut Running, what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        let ended = program.0.try_wait().unwrap();
        assert!(ended.is_none() || done(), "{what}, ended with {ended:?}");
        assert!(start.elapsed() < Duration::from_secs(30), "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn empty(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    if folder.exists() {
        std::fs::remove_dir_all(&folder).unwrap();
    }
    folder
}

/// Asks the program to close its window, as the button in its corner does. There may be no
/// window yet, so it asks again.
fn close(mut program: Running) {
    let id = program.0.id().to_string();
    let start = Instant::now();
    let ended = loop {
        if let Some(ended) = program.0.try_wait().unwrap() {
            break ended;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "it goes on");
        let _ = Command::new("taskkill").args(["/PID", &id]).output();
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(ended.success(), "{ended:?}");
}

#[test]
fn a_plain_end_is_not_noted() {
    let folder = empty("log-plain");
    let logs = folder.join("FastNotes").join("Logs");
    for _ in 0..2 {
        close(start(&folder));
        // The mark is empty after a plain end.
        assert_eq!(std::fs::read(logs.join("running")).unwrap(), b"");
        assert_eq!(std::fs::read(logs.join("errors.log")).unwrap(), b"");
    }
}

/// Whether the program is marked as running. Nobody else can read the mark while it is.
fn marked(logs: &Path) -> bool {
    std::fs::metadata(logs.join("running")).is_ok_and(|about| about.len() > 0)
}

/// The window of the program, once there is one.
fn window(program: &Running) -> Option<HWND> {
    let mut last = None;
    loop {
        // SAFETY: the texts live through the calls, and `owner` outlives its own.
        unsafe {
            let next = FindWindowExW(None, last, w!("FastNotes"), None).ok()?;
            let mut owner = 0;
            GetWindowThreadProcessId(next, Some(&mut owner));
            if owner == program.0.id() {
                return Some(next);
            }
            last = Some(next);
        }
    }
}

#[test]
fn the_end_of_the_session_is_a_plain_end() {
    let folder = empty("log-session");
    let logs = folder.join("FastNotes").join("Logs");
    let mut first = start(&folder);
    until(&mut first, "no log was started", || marked(&logs));
    let begun = Instant::now();
    let window = loop {
        match window(&first) {
            Some(window) => break window,
            None => std::thread::sleep(Duration::from_millis(20)),
        }
        let ended = first.0.try_wait().unwrap();
        assert!(ended.is_none(), "no window, ended with {ended:?}");
        assert!(begun.elapsed() < Duration::from_secs(30), "no window");
    };
    // SAFETY: only numbers are handed over.
    unsafe { PostMessageW(Some(window), WM_ENDSESSION, WPARAM(1), LPARAM(0)) }.unwrap();
    until(&mut first, "the end was not marked", || !marked(&logs));
    // Windows ends the program right after this.
    drop(first);
    close(start(&folder));
    assert_eq!(std::fs::read(logs.join("errors.log")).unwrap(), b"");
}

#[test]
fn an_end_by_force_is_noted() {
    let folder = empty("log");
    let logs = folder.join("FastNotes").join("Logs");
    let read = |name: &str| std::fs::read_to_string(logs.join(name)).unwrap_or_default();

    let mut first = start(&folder);
    until(&mut first, "no log was started", || marked(&logs));
    assert_eq!(read("errors.log"), "");
    drop(first);

    let mut second = start(&folder);
    until(&mut second, "the end was not noted", || {
        !read("errors.log").is_empty()
    });
    let log = read("errors.log");
    assert!(
        log.contains("kind=interrupted previousStart=2") && log.lines().count() == 1,
        "{log}"
    );
}
