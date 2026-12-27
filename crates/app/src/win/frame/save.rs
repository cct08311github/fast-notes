//! Where a file is to go, asked with the dialog of the system, and characters made
//! simplified by the system.

use std::path::PathBuf;

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND, LPARAM};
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

use crate::export::{ArchiveFormat, Format, TableFormat};

/// A kind of file as the dialog offers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// The kind.
    pub format: Format,
    /// The Word file to fill the note into, if there is one.
    pub template: Option<PathBuf>,
    /// Whether the words are made simplified.
    pub simplified: bool,
}

/// A kind of file with its name and the end of its file names.
pub type Kind<T> = (String, &'static str, T);

/// The kinds of files for a table.
pub fn table_kinds() -> Vec<Kind<TableFormat>> {
    let kinds = [("Excel", TableFormat::Excel), ("CSV", TableFormat::Csv)];
    let kinds = kinds.map(|(name, format)| (name.into(), format.extension(), format));
    kinds.into()
}

/// A file as it is, whatever is in it.
pub fn any_kind() -> Vec<Kind<()>> {
    vec![("原來的檔案".into(), "*", ())]
}

/// The kinds of files for many notes.
pub fn archive_kinds() -> Vec<Kind<ArchiveFormat>> {
    let kinds = [
        ("Markdown，每則一檔（ZIP）", ArchiveFormat::Markdown),
        ("JSON，供搬移", ArchiveFormat::Json),
    ];
    let kinds = kinds.map(|(name, format)| (name.into(), format.extension(), format));
    kinds.into()
}

/// The kinds of files for a note.
pub fn note_kinds(templates: Vec<PathBuf>) -> Vec<Kind<Choice>> {
    let choice = |format, template, simplified| Choice {
        format,
        template,
        simplified,
    };
    let both = |name: String, template: Option<PathBuf>| {
        let simple = format!("{name}（轉成簡體字）");
        [
            (name, choice(Format::Word, template.clone(), false)),
            (simple, choice(Format::Word, template, true)),
        ]
    };
    let mut all: Vec<_> = both("Word".into(), None).into();
    for path in templates {
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        all.extend(both(format!("Word 範本：{name}"), Some(path)));
    }
    let others = [
        ("網頁", Format::Html),
        ("Markdown", Format::Markdown),
        ("純文字", Format::Plain),
    ];
    all.extend(others.map(|(name, format)| (name.into(), choice(format, None, false))));
    let ends = |(name, choice): (String, Choice)| (name, choice.format.extension(), choice);
    all.into_iter().map(ends).collect()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Asks for a place and a kind of file. The state must not be borrowed, as the window
/// goes on getting messages meanwhile. `None` if the user thought better of it.
pub fn ask<T>(owner: HWND, name: &str, kinds: Vec<Kind<T>>) -> Result<Option<(PathBuf, T)>> {
    asked(|| show(owner, name, kinds))
}

/// Shows a dialog of the system; `None` if the user thought better of it.
pub fn asked<T>(show: impl FnOnce() -> Result<T>) -> Result<Option<T>> {
    // SAFETY: undone below if it succeeded, after everything made in between is gone.
    let started =
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let answer = show();
    if started.is_ok() {
        // SAFETY: goes with the call above.
        unsafe { CoUninitialize() };
    }
    match answer {
        Ok(answer) => Ok(Some(answer)),
        Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => Ok(None),
        Err(error) => Err(error),
    }
}

fn show<T>(owner: HWND, name: &str, mut kinds: Vec<Kind<T>>) -> Result<(PathBuf, T)> {
    let texts = kinds.iter();
    let texts = texts.map(|(name, end, _)| (wide(name), wide(&format!("*.{end}"))));
    let texts: Vec<_> = texts.collect();
    let types = texts.iter().map(|(name, end)| COMDLG_FILTERSPEC {
        pszName: PCWSTR(name.as_ptr()),
        pszSpec: PCWSTR(end.as_ptr()),
    });
    let types: Vec<_> = types.collect();
    let name = wide(name);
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
        dialog.SetTitle(w!("匯出（匯出的檔案不加密）"))?;
        dialog.SetFileTypes(&types)?;
        let end = wide(kinds.first().map_or("", |kind| kind.1));
        if end.first() != Some(&u16::from(b'*')) {
            dialog.SetDefaultExtension(PCWSTR(end.as_ptr()))?;
        }
        dialog.SetFileName(PCWSTR(name.as_ptr()))?;
        dialog.Show(Some(owner))?;
        let chosen = dialog.GetFileTypeIndex()?;
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let text = path.to_hstring();
        CoTaskMemFree(Some(path.0 as *const _));
        // Counted from one.
        let chosen = (chosen as usize).saturating_sub(1).min(kinds.len() - 1);
        Ok((
            PathBuf::from(text.to_os_string()),
            kinds.swap_remove(chosen).2,
        ))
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
