//! The program itself: one that was ended by force says so when it starts again.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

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

#[test]
fn an_end_by_force_is_noted() {
    let folder = empty("log");
    let logs = folder.join("FastNotes").join("Logs");
    let read = |name: &str| std::fs::read_to_string(logs.join(name)).unwrap_or_default();

    let mut first = start(&folder);
    // Nobody else can read it while the program runs.
    let mark = logs.join("running");
    until(&mut first, "no log was started", || {
        std::fs::metadata(&mark).is_ok_and(|about| about.len() > 0)
    });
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
