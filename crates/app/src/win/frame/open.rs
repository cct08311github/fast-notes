//! Which files are to be brought in, from the dialog of the system or dropped on the
//! window, and text as older programs of this system wrote it.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows::core::{w, Result};
use windows::Win32::Foundation::HWND;
use windows::Win32::Globalization::{MultiByteToWideChar, CP_ACP, MB_ERR_INVALID_CHARS};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    DragFinish, DragQueryFileW, FileOpenDialog, IFileOpenDialog, FOS_ALLOWMULTISELECT,
    FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, HDROP, SIGDN_FILESYSPATH,
};

use super::save::asked;

/// Asks for files. The state must not be borrowed. `None` if the user thought better of it.
pub fn ask(owner: HWND) -> Result<Option<Vec<PathBuf>>> {
    asked(|| show(owner))
}

fn show(owner: HWND) -> Result<Vec<PathBuf>> {
    let types = [COMDLG_FILTERSPEC {
        pszName: w!("筆記（Markdown、文字、JSON、ZIP）"),
        pszSpec: w!("*.md;*.markdown;*.txt;*.json;*.zip"),
    }];
    // SAFETY: the texts live as long as the program; each path is freed once.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_DONTADDTORECENT,
        )?;
        dialog.SetTitle(w!("匯入（整個資料夾請直接拖進視窗）"))?;
        dialog.SetFileTypes(&types)?;
        dialog.Show(Some(owner))?;
        let chosen = dialog.GetResults()?;
        let mut paths = Vec::new();
        for at in 0..chosen.GetCount()? {
            let path = chosen.GetItemAt(at)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let text = path.to_hstring();
            CoTaskMemFree(Some(path.0 as *const _));
            paths.push(PathBuf::from(text.to_os_string()));
        }
        Ok(paths)
    }
}

/// What was dropped on the window. The handle is done with after this.
pub fn dropped(drop: HDROP) -> Vec<PathBuf> {
    /// The number that asks how many there are.
    const COUNT: u32 = u32::MAX;
    // SAFETY: the handle is that of the message, and the lengths go with the slices.
    unsafe {
        let paths = (0..DragQueryFileW(drop, COUNT, None)).map(|at| {
            let mut path = vec![0; DragQueryFileW(drop, at, None) as usize + 1];
            let len = DragQueryFileW(drop, at, Some(&mut path)) as usize;
            PathBuf::from(OsString::from_wide(path.get(..len).unwrap_or_default()))
        });
        let paths = paths.collect();
        DragFinish(drop);
        paths
    }
}

/// Reads text in the code page of the system; `None` if it is not in that.
pub fn decode(bytes: &[u8]) -> Option<String> {
    // SAFETY: the lengths go with the slices.
    let map = |to: Option<&mut [u16]>| unsafe {
        MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS, bytes, to)
    };
    let mut to = vec![0; usize::try_from(map(None)).ok().filter(|len| *len > 0)?];
    let len = usize::try_from(map(Some(&mut to))).ok()?;
    (len == to.len()).then(|| String::from_utf16(&to).ok())?
}
