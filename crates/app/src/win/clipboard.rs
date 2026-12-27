//! Plain text to and from the clipboard. Nothing here holds the window's state.

use std::time::Duration;

use windows::core::{w, PCWSTR};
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

/// Gives the clipboard one block, which it owns once it took it.
fn give(format: u32, bytes: &[u8]) -> Result<(), Fault> {
    // SAFETY: the block is as large as what is copied into it, and it is freed
    // here if the clipboard did not take it.
    unsafe {
        let block = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|_| Fault::Busy)?;
        let data = GlobalLock(block).cast::<u8>();
        if data.is_null() {
            let _ = GlobalFree(Some(block));
            return Err(Fault::Busy);
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
        let _ = GlobalUnlock(block);
        if SetClipboardData(format, Some(HANDLE(block.0))).is_err() {
            let _ = GlobalFree(Some(block));
            return Err(Fault::Busy);
        }
    }
    Ok(())
}

/// Puts text on the clipboard of this computer. Windows is told not to send it
/// to the user's other computers.
pub fn write(owner: HWND, text: &str) -> Result<(), Fault> {
    put(owner, text, &[w!("CanUploadToCloudClipboard")])
}

/// The same for text that is as good as a key: the history of the clipboard and programs
/// that follow it are told to leave it alone, too.
pub fn write_secret(owner: HWND, text: &str) -> Result<(), Fault> {
    let formats = [
        w!("CanUploadToCloudClipboard"),
        w!("CanIncludeInClipboardHistory"),
        w!("ExcludeClipboardContentFromMonitorProcessing"),
    ];
    put(owner, text, &formats)
}

/// Puts text there, with a zero in each of these formats.
fn put(owner: HWND, text: &str, formats: &[PCWSTR]) -> Result<(), Fault> {
    // Other programs of Windows expect both bytes of a line break.
    let bytes: Vec<u8> = text
        .replace('\n', "\r\n")
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_ne_bytes)
        .collect();
    let _open = Open::new(owner)?;
    // SAFETY: it is open.
    unsafe { EmptyClipboard() }.map_err(|_| Fault::Busy)?;
    // Before the text, so that the text is never there without them.
    for name in formats {
        // SAFETY: the name is a static string.
        let format = unsafe { RegisterClipboardFormatW(*name) };
        if format == 0 {
            return Err(Fault::Busy);
        }
        give(format, &0u32.to_ne_bytes())?;
    }
    give(TEXT, &bytes)
}
