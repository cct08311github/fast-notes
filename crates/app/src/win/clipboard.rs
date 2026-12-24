//! Plain text to and from the clipboard. Nothing here holds the window's state.

use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;

/// `CF_UNICODETEXT`.
const TEXT: u32 = 13;

/// Why the clipboard gave or took nothing.
#[derive(Debug, PartialEq, Eq)]
pub enum Fault {
    /// Another program holds it, or it refused.
    Busy,
    /// Longer than asked for.
    TooLong,
}

/// Open for as long as this lives.
struct Open;

impl Open {
    fn new(owner: HWND) -> Result<Open, Fault> {
        for _ in 0..5 {
            // SAFETY: a window of this thread.
            if unsafe { OpenClipboard(Some(owner)) }.is_ok() {
                return Ok(Open);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(Fault::Busy)
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: it was opened by this thread.
        let _ = unsafe { CloseClipboard() };
    }
}

/// The text on the clipboard, none if it holds no text. `limit` is in bytes of UTF-8.
pub fn read(owner: HWND, limit: usize) -> Result<Option<String>, Fault> {
    let _open = Open::new(owner)?;
    // SAFETY: the handle belongs to the clipboard, which stays open here; the
    // block is read only up to its own size.
    unsafe {
        let Ok(handle) = GetClipboardData(TEXT) else {
            return Ok(None);
        };
        let block = HGLOBAL(handle.0);
        let units = GlobalSize(block) / 2;
        // A unit of UTF-16 is at least one byte of UTF-8.
        if units > limit + 1 {
            return Err(Fault::TooLong);
        }
        let data = GlobalLock(block).cast::<u16>();
        if data.is_null() {
            return Err(Fault::Busy);
        }
        let all = std::slice::from_raw_parts(data, units);
        let end = all.iter().position(|&u| u == 0).unwrap_or(all.len());
        let text = String::from_utf16_lossy(all.get(..end).unwrap_or_default());
        let _ = GlobalUnlock(block);
        Ok(Some(text))
    }
}

/// Puts text on the clipboard.
pub fn write(owner: HWND, text: &str) -> Result<(), Fault> {
    // Other programs of Windows expect both bytes of a line break.
    let units: Vec<u16> = text
        .replace('\n', "\r\n")
        .encode_utf16()
        .chain([0])
        .collect();
    let _open = Open::new(owner)?;
    // SAFETY: the block is as large as what is copied into it; the clipboard owns
    // it once it took it, and it is freed here if it did not.
    unsafe {
        EmptyClipboard().map_err(|_| Fault::Busy)?;
        let block = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2).map_err(|_| Fault::Busy)?;
        let data = GlobalLock(block).cast::<u16>();
        if data.is_null() {
            let _ = GlobalFree(Some(block));
            return Err(Fault::Busy);
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), data, units.len());
        let _ = GlobalUnlock(block);
        if SetClipboardData(TEXT, Some(HANDLE(block.0))).is_err() {
            let _ = GlobalFree(Some(block));
            return Err(Fault::Busy);
        }
    }
    Ok(())
}
