//! Where a file is to go, asked with the dialog of the system, and characters made
//! simplified by the system.

use std::path::PathBuf;

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::Globalization::{LCMapStringEx, LCMAP_SIMPLIFIED_CHINESE};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileSaveDialog, IFileSaveDialog, FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM,
    FOS_NOREADONLYRETURN, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, SIGDN_FILESYSPATH,
};

use crate::export::Format;

/// A kind of file as the dialog offers it, and whether it is in simplified characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    /// The kind.
    pub format: Format,
    /// Whether the words are made simplified.
    pub simplified: bool,
}

const fn choice(format: Format, simplified: bool) -> Choice {
    Choice { format, simplified }
}

const CHOICES: [(PCWSTR, PCWSTR, Choice); 5] = [
    (w!("Word"), w!("*.docx"), choice(Format::Word, false)),
    (
        w!("Word（轉成簡體字）"),
        w!("*.docx"),
        choice(Format::Word, true),
    ),
    (w!("網頁"), w!("*.html"), choice(Format::Html, false)),
    (w!("Markdown"), w!("*.md"), choice(Format::Markdown, false)),
    (w!("純文字"), w!("*.txt"), choice(Format::Plain, false)),
];

/// Asks for a place and a kind of file. The state must not be borrowed, as the window
/// goes on getting messages meanwhile. `None` if the user thought better of it.
pub fn ask(owner: HWND, name: &str) -> Option<(PathBuf, Choice)> {
    // SAFETY: undone below if it succeeded, after everything made in between is gone.
    let started =
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let answer = show(owner, name);
    if started.is_ok() {
        // SAFETY: goes with the call above.
        unsafe { CoUninitialize() };
    }
    answer.ok()
}

fn show(owner: HWND, name: &str) -> Result<(PathBuf, Choice)> {
    let types = CHOICES.map(|(name, spec, _)| COMDLG_FILTERSPEC {
        pszName: name,
        pszSpec: spec,
    });
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: the texts end with a zero and outlive the calls; the path is freed once.
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            FOS_OVERWRITEPROMPT
                | FOS_PATHMUSTEXIST
                | FOS_FORCEFILESYSTEM
                | FOS_NOREADONLYRETURN
                | FOS_DONTADDTORECENT,
        )?;
        dialog.SetTitle(w!("匯出筆記（匯出的檔案不加密）"))?;
        dialog.SetFileTypes(&types)?;
        dialog.SetDefaultExtension(w!("docx"))?;
        dialog.SetFileName(PCWSTR(name.as_ptr()))?;
        dialog.Show(Some(owner))?;
        let chosen = dialog.GetFileTypeIndex()?;
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let text = path.to_hstring();
        CoTaskMemFree(Some(path.0 as *const _));
        // Counted from one.
        let chosen = CHOICES.get((chosen as usize).saturating_sub(1));
        let chosen = chosen.map_or(choice(Format::Word, false), |c| c.2);
        Ok((PathBuf::from(text.to_os_string()), chosen))
    }
}

/// The words in simplified characters, one for one; as they are if the system cannot.
pub fn simplified(words: &str) -> String {
    let from: Vec<u16> = words.encode_utf16().collect();
    if from.is_empty() {
        return String::new();
    }
    let map = |to: Option<&mut [u16]>| {
        // SAFETY: the lengths go with the slices.
        unsafe {
            let how = LCMAP_SIMPLIFIED_CHINESE;
            LCMapStringEx(w!("zh-CN"), how, &from, to, None, None, LPARAM(0))
        }
    };
    let mut to = vec![0; usize::try_from(map(None)).unwrap_or(0)];
    match map(Some(&mut to)) {
        n if n > 0 && n as usize == to.len() => {
            String::from_utf16(&to).unwrap_or_else(|_| words.into())
        }
        _ => words.into(),
    }
}
