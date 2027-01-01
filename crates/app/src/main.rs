//! FastNotes, the program in the download.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    // Reject arguments before touching the notes or creating a log. Even a path
    // which is not Unicode must not turn an invocation into a crash.
    if std::env::args_os().nth(1).is_some() {
        return ExitCode::from(2);
    }

    #[cfg(windows)]
    if fastnotes_app::win::run().is_ok() {
        return ExitCode::SUCCESS;
    }
    #[cfg(not(windows))]
    eprintln!("FastNotes runs on Windows only.");
    ExitCode::FAILURE
}
