//! What happens to the memory of the program when it breaks: notes and keys are in it.

use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, GetErrorMode, SetErrorMode, SetUnhandledExceptionFilter,
    EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX,
    THREAD_ERROR_MODE,
};
use windows::Win32::System::ErrorReporting::{WerSetFlags, WER_FAULT_REPORTING_FLAG_NOHEAP};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId, TerminateProcess};

/// The exit code after a panic, as Rust has it.
const PANICKED: u32 = 101;

/// The thread that is ending the program because of an error, or 0.
static ENDING: AtomicU32 = AtomicU32::new(0);

/// Has Windows write no copy of the memory to the disk when the program breaks, and notes
/// in the log that it did. Call this first: what is set here ends the program, so a hook or
/// filter set later has to see to that itself, which `fast_log::catch_crashes` does not.
///
/// It cannot stop an administrator, or a debugger that is attached.
pub fn leave_no_copy() {
    // SAFETY: numbers only.
    unsafe {
        SetUnhandledExceptionFilter(Some(faulted));
        // Windows does not ask that filter again about an error within it.
        AddVectoredExceptionHandler(1, Some(again));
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
        end_with(PANICKED, || {
            // This may look at the stack: a panic is raised by Rust code, which holds no
            // lock of Windows. `faulted` does not, as an error can happen anywhere.
            fast_log::panicked(about.location());
            before(about);
        });
    }));
}

/// Notes the error and ends the program. Only the first error is noted: whatever goes
/// wrong meanwhile, here or in another thread, ends it at once.
fn end_with(code: u32, note: impl FnOnce()) {
    // SAFETY: no pointers.
    let me = unsafe { GetCurrentThreadId() };
    if ENDING
        .compare_exchange(0, me, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        note();
    }
    stop(code);
}

/// Asked about every error before anything else is, handled ones too.
unsafe extern "system" fn again(_: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: no pointers.
    if ENDING.load(Ordering::SeqCst) == unsafe { GetCurrentThreadId() } {
        stop(PANICKED);
    }
    EXCEPTION_CONTINUE_SEARCH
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
    match record {
        Some(record) => {
            let code = record.ExceptionCode.0;
            let address = record.ExceptionAddress as usize;
            end_with(code as u32, || fast_log::faulted(code, address));
        }
        None => end_with(PANICKED, || {}),
    }
    // Not reached: go on looking for who handles it.
    EXCEPTION_CONTINUE_SEARCH
}
