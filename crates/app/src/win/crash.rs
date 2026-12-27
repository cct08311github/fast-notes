//! What happens to the memory of the program when it breaks: notes and keys are in it.

use windows::Win32::System::Diagnostics::Debug::{
    GetErrorMode, SetErrorMode, SetUnhandledExceptionFilter, EXCEPTION_POINTERS,
    SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, THREAD_ERROR_MODE,
};
use windows::Win32::System::ErrorReporting::{WerSetFlags, WER_FAULT_REPORTING_FLAG_NOHEAP};
use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};

/// The exit code after a panic, as Rust has it.
const PANICKED: u32 = 101;

/// Has Windows write no copy of the memory to the disk when the program breaks. Call this
/// first: whatever notes panics and errors is set later, runs before what is set here, and
/// has to call it, as that ends the program.
///
/// It cannot stop an administrator, or a debugger that is attached.
pub fn leave_no_copy() {
    // SAFETY: numbers only.
    unsafe {
        SetUnhandledExceptionFilter(Some(faulted));
        // Should that be replaced, there is still no report.
        let mode = GetErrorMode() | SEM_FAILCRITICALERRORS.0 | SEM_NOGPFAULTERRORBOX.0;
        SetErrorMode(THREAD_ERROR_MODE(mode));
        // Some ways to end ask nobody, and a window that hangs can be reported as well.
        // Those reports go without what is on the heap.
        let _ = WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP);
    }
    // Rust ends a program that panicked in one of those ways.
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |about| {
        before(about);
        stop(PANICKED);
    }));
}

/// Ends the program at once.
fn stop(code: u32) {
    // SAFETY: the handle is always valid, and nothing runs after this.
    let _ = unsafe { TerminateProcess(GetCurrentProcess(), code) };
}

/// An error that nobody handles.
unsafe extern "system" fn faulted(about: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: Windows hands over valid structures, or none.
    let record = unsafe {
        about
            .as_ref()
            .and_then(|about| about.ExceptionRecord.as_ref())
    };
    stop(record.map_or(PANICKED, |record| record.ExceptionCode.0 as u32));
    // Not reached: go on looking for who handles it.
    0
}
