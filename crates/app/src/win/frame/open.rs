//! Which files are to be brought in or to belong to a note, from the dialog of the system or dropped on the
//! window, and text as older programs of this system wrote it.

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Globalization::{MultiByteToWideChar, CP_ACP, MB_ERR_INVALID_CHARS};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    DragFinish, DragQueryFileW, DragQueryPoint, FileOpenDialog, IFileOpenDialog, IShellItem,
    FOS_ALLOWMULTISELECT, FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM,
    FOS_PICKFOLDERS, HDROP, SIGDN_FILESYSPATH,
};

use super::save::asked;

/// Asks for files with notes. The state must not be borrowed. `None` if the user thought
/// better of it.
pub fn ask(owner: HWND) -> Result<Option<Vec<PathBuf>>> {
    let types = [COMDLG_FILTERSPEC {
        pszName: w!("筆記（Markdown、文字、JSON、ZIP）"),
        pszSpec: w!("*.md;*.markdown;*.txt;*.json;*.zip"),
    }];
    let title = w!("匯入（整個資料夾請直接拖進視窗）");
    asked(|| show(owner, title, &types))
}

/// The same for files of any kind that are to belong to a note.
pub fn ask_any(owner: HWND) -> Result<Option<Vec<PathBuf>>> {
    asked(|| show(owner, w!("加入檔案（加密存進筆記庫，原檔不動）"), &[]))
}

/// Asks for a folder, which is to be the one in the title.
pub fn ask_folder(owner: HWND, title: PCWSTR) -> Result<Option<PathBuf>> {
    asked(|| {
        let options = FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_DONTADDTORECENT;
        // SAFETY: the title lives as long as the program.
        unsafe {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(options)?;
            dialog.SetTitle(title)?;
            dialog.Show(Some(owner))?;
            path_of(&dialog.GetResult()?)
        }
    })
}

fn path_of(item: &IShellItem) -> Result<PathBuf> {
    // SAFETY: the text is freed once, after it was copied.
    unsafe {
        let path = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let text = path.to_hstring();
        CoTaskMemFree(Some(path.0 as *const _));
        Ok(PathBuf::from(text.to_os_string()))
    }
}

fn show(owner: HWND, title: PCWSTR, types: &[COMDLG_FILTERSPEC]) -> Result<Vec<PathBuf>> {
    // SAFETY: the texts live as long as the program.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            FOS_ALLOWMULTISELECT | FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_DONTADDTORECENT,
        )?;
        dialog.SetTitle(title)?;
        if !types.is_empty() {
            dialog.SetFileTypes(types)?;
        }
        dialog.Show(Some(owner))?;
        let chosen = dialog.GetResults()?;
        let mut paths = Vec::new();
        for at in 0..chosen.GetCount()? {
            paths.push(path_of(&chosen.GetItemAt(at)?)?);
        }
        Ok(paths)
    }
}

/// What was dropped on the window and where, in its pixels. The handle is done with after
/// this.
pub fn dropped(drop: HDROP) -> (Vec<PathBuf>, POINT) {
    /// The number that asks how many there are.
    const COUNT: u32 = u32::MAX;
    // SAFETY: the handle is that of the message, and the lengths go with the slices.
    unsafe {
        let mut at = POINT::default();
        let _ = DragQueryPoint(drop, &mut at);
        let paths = (0..DragQueryFileW(drop, COUNT, None)).map(|at| {
            let mut path = vec![0; DragQueryFileW(drop, at, None) as usize + 1];
            let len = DragQueryFileW(drop, at, Some(&mut path)) as usize;
            PathBuf::from(OsString::from_wide(path.get(..len).unwrap_or_default()))
        });
        let paths = paths.collect();
        DragFinish(drop);
        (paths, at)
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
