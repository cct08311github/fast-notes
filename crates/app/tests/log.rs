//! The program itself: one that was ended by force says so when it starts again.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::Path;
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

fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(30), "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn an_end_by_force_is_noted() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("log");
    let _ = std::fs::remove_dir_all(&folder);
    let logs = folder.join("FastNotes").join("Logs");
    let read = |name: &str| std::fs::read_to_string(logs.join(name)).unwrap_or_default();

    let first = start(&folder);
    // Nobody else can read it while the program runs.
    let mark = logs.join("running");
    until("no log was started", || {
        std::fs::metadata(&mark).is_ok_and(|about| about.len() > 0)
    });
    assert_eq!(read("errors.log"), "");
    drop(first);

    let _second = start(&folder);
    until("the end was not noted", || !read("errors.log").is_empty());
    let log = read("errors.log");
    assert!(
        log.contains("kind=interrupted previousStart=2") && log.lines().count() == 1,
        "{log}"
    );
}
