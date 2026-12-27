//! That Windows writes no copy of the memory when the program breaks. The build machine
//! is set up to write one for every program, into the folder in `FASTNOTES_DUMPS`; without
//! that only the way the program ends is looked at.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use fastnotes_app::win::crash::leave_no_copy;
use windows::Win32::System::Diagnostics::Debug::{RaiseException, SetErrorMode, THREAD_ERROR_MODE};

const HOW: &str = "FASTNOTES_BREAK";

/// Not a test: what the test below starts as a program of its own.
#[test]
fn breaks() {
    let Ok(how) = std::env::var(HOW) else {
        return;
    };
    let (how, open) = match how.strip_prefix("open-") {
        Some(how) => (how, true),
        None => (&*how, false),
    };
    match open {
        // What started this may have forbidden it, which is handed down.
        // SAFETY: a number only.
        true => drop(unsafe { SetErrorMode(THREAD_ERROR_MODE(0)) }),
        false => leave_no_copy(),
    }
    match how {
        "panic" => panic!("on purpose"),
        "thread" => {
            let _ = std::thread::spawn(|| panic!("on purpose")).join();
            // The whole program has ended by now.
            std::process::exit(0);
        }
        // SAFETY: no pointers; nobody handles it, so nothing goes on after it.
        _ => unsafe { RaiseException(0xC000_0005, 1, None) },
    }
}

/// The exit code, and how many copies there are of the memory of that program.
fn broken(how: &str) -> (i32, usize) {
    let mut run = Command::new(std::env::current_exe().unwrap());
    run.args(["breaks", "--exact", "--nocapture"]).env(HOW, how);
    let mut run = run
        .stderr(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let id = format!(".{}.dmp", run.id());
    let code = run.wait().unwrap().code().unwrap();
    let Some(folder) = std::env::var_os("FASTNOTES_DUMPS").filter(|f| !f.is_empty()) else {
        return (code, 0);
    };
    let there = || {
        let files = std::fs::read_dir(PathBuf::from(&folder))
            .into_iter()
            .flatten();
        let names = files
            .flatten()
            .map(|f| f.file_name().to_string_lossy().into_owned());
        names.filter(|name| name.ends_with(&id)).count()
    };
    let until = Instant::now() + Duration::from_secs(5);
    while there() == 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
    }
    (code, there())
}

#[test]
fn no_copy_of_the_memory_is_left() {
    // First that the machine would write one, or the rest says nothing.
    if std::env::var_os("FASTNOTES_DUMPS").is_some_and(|f| !f.is_empty()) {
        assert_eq!(broken("open-fault").1, 1);
    }
    for (how, code) in [
        ("panic", 101),
        ("thread", 101),
        ("fault", 0xC000_0005_u32 as i32),
    ] {
        assert_eq!(broken(how), (code, 0), "{how}");
    }
}
