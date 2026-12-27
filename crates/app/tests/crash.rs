//! That Windows writes no copy of the memory when the program breaks. The build machine
//! is set up to write one for every program, into the folder in `FASTNOTES_DUMPS`; without
//! that only the way the program ends is looked at.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use fastnotes_app::win::crash::leave_no_copy;
use windows::Win32::System::Diagnostics::Debug::{RaiseException, SetErrorMode, THREAD_ERROR_MODE};

const HOW: &str = "FASTNOTES_BREAK";
/// Where the program below keeps its log, if it has one.
const LOG: &str = "FASTNOTES_BREAK_LOG";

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
        false => {
            if how == "again" {
                // Stands for an error while the panic is being handled: this is the hook
                // that was there before, which runs after the line is written.
                // SAFETY: no pointers; nobody handles it.
                std::panic::set_hook(Box::new(|_| unsafe {
                    RaiseException(0xC000_0005, 1, None)
                }));
            }
            leave_no_copy();
        }
    }
    if let Some(folder) = std::env::var_os(LOG) {
        if !fast_log::start(&PathBuf::from(folder), "1.2.3") {
            std::process::exit(3);
        }
    }
    match how {
        "panic" | "again" => panic!("on purpose"),
        "thread" => {
            let _ = std::thread::spawn(|| panic!("on purpose")).join();
            // The whole program has ended by now.
            std::process::exit(0);
        }
        "both" => {
            let together = Arc::new(Barrier::new(2));
            let threads = [together.clone(), together].map(|together| {
                std::thread::spawn(move || {
                    together.wait();
                    panic!("on purpose");
                })
            });
            for thread in threads {
                let _ = thread.join();
            }
            // The whole program has ended by now.
            std::process::exit(0);
        }
        "overflow" => std::process::exit(overflow(0) as i32),
        // SAFETY: no pointers; nobody handles it, so nothing goes on after it.
        _ => unsafe { RaiseException(0xC000_0005, 1, None) },
    }
}

/// Calls itself until the stack is used up.
#[allow(unconditional_recursion)]
fn overflow(depth: u64) -> u64 {
    let room = std::hint::black_box([depth; 64]);
    // The room is used afterwards, so that each call needs a place of its own.
    overflow(depth + 1) + std::hint::black_box(room)[0]
}

/// The exit code, and how many copies there are of the memory of that program.
fn broken(how: &str, log: Option<&Path>) -> (i32, usize) {
    let mut run = Command::new(std::env::current_exe().unwrap());
    run.args(["breaks", "--exact", "--nocapture"]).env(HOW, how);
    match log {
        Some(folder) => run.env(LOG, folder),
        None => run.env_remove(LOG),
    };
    let mut run = run
        .stderr(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let id = format!(".{}.dmp", run.id());
    let start = Instant::now();
    let ended = loop {
        if let Some(ended) = run.try_wait().unwrap() {
            break ended;
        }
        if start.elapsed() >= Duration::from_secs(30) {
            let _ = run.kill();
            let _ = run.wait();
            panic!("{how}: the program did not end within 30 s");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let code = ended.code().unwrap();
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
        assert_eq!(broken("open-fault", None).1, 1);
    }
    for (how, code) in [
        ("panic", 101),
        ("thread", 101),
        ("fault", 0xC000_0005_u32 as i32),
        ("overflow", 0xC000_00FD_u32 as i32),
        ("both", 101),
    ] {
        assert_eq!(broken(how, None), (code, 0), "{how}");
    }
}

#[test]
fn a_crash_is_noted_in_one_line() {
    let fault = 0xC000_0005_u32 as i32;
    let overflow = 0xC000_00FD_u32 as i32;
    // An error within the handling of a fault cannot be brought about from outside;
    // "again" covers what handles it for both.
    for (how, code, stage) in [
        ("panic", 101, "Panic"),
        ("thread", 101, "Panic"),
        ("fault", fault, "Fault"),
        ("overflow", overflow, "Fault"),
        // Another error while the first one is being handled, after its line is written.
        ("again", 101, "Panic"),
        ("both", 101, "Panic"),
    ] {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("crash-{how}"));
        if folder.exists() {
            std::fs::remove_dir_all(&folder).unwrap();
        }
        assert_eq!(broken(how, Some(&folder)), (code, 0), "{how}");
        let log = std::fs::read_to_string(folder.join("Logs").join("errors.log"));
        let log = if how == "both" {
            // The second thread may end the program before the first one has written.
            let log = match log {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
                log => log.unwrap(),
            };
            assert!(log.lines().count() <= 1, "{how}: {log}");
            if log.is_empty() {
                continue;
            }
            assert!(log.ends_with('\n'), "{how}: {log}");
            log
        } else {
            let log = log.unwrap();
            assert_eq!(log.lines().count(), 1, "{how}: {log}");
            log
        };
        assert!(
            log.contains(&format!("kind=crash stage={stage}")),
            "{how}: {log}"
        );
        if stage == "Fault" {
            assert!(
                log.contains(&format!("code=0x{:08X}", code as u32)),
                "{how}: {log}"
            );
        }
        assert!(!log.contains("on purpose"), "{how}: {log}");
    }
}
