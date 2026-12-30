//! What a shared folder needs of the system.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::NetworkManagement::WNet::WNetGetConnectionW;
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, MoveFileExW, MOVEFILE_WRITE_THROUGH};

/// `DRIVE_REMOTE`, which the bindings leave out.
const REMOTE: u32 = 4;
/// Paths of so many units need another form; the standard library sees to that by itself.
const LONG: usize = 240;

/// The volume and file index of an already opened staging file or directory.
pub(crate) fn identity(file: &std::fs::File) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };

    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file owns the handle throughout and info is writable.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
        .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xffff))?;
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((info.dwVolumeSerialNumber.into(), index))
}

/// Remove the object that the caller just verified, without looking its
/// name up a second time. Windows refuses a nonempty directory.
pub(crate) fn discard_staged(file: &std::fs::File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the checked handle stays open, and the pointer and size
    // describe the exact structure for FileDispositionInfo.
    unsafe {
        SetFileInformationByHandle(
            windows::Win32::Foundation::HANDLE(file.as_raw_handle()),
            FileDispositionInfo,
            std::ptr::from_ref(&info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    }
    .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xffff))
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// A path as the system takes it, however long it is.
fn whole(path: &Path) -> io::Result<Vec<u16>> {
    let path = std::path::absolute(path)?;
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    let start = |start: &str| {
        units
            .iter()
            .copied()
            .take(start.len())
            .eq(start.encode_utf16())
    };
    let (prefix, skip) = match units.len() < LONG || start(r"\\?\") {
        true => ("", 0),
        false if start(r"\\") => (r"\\?\UNC\", 2),
        false => (r"\\?\", 0),
    };
    let rest = units.iter().skip(skip).copied();
    Ok(prefix.encode_utf16().chain(rest).chain([0]).collect())
}

/// Gives a file another name, unless there is one with that name: then it fails with
/// [`io::ErrorKind::AlreadyExists`].
pub fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (whole(from)?, whole(to)?);
    let [from, to] = [&from, &to].map(|path| PCWSTR(path.as_ptr()));
    // Without the flag to replace, the system refuses a name that is taken.
    // SAFETY: both end with a zero and outlive the call.
    let done = unsafe { MoveFileExW(from, to, MOVEFILE_WRITE_THROUGH) };
    // The lower half of the code is that of the system.
    done.map_err(|error| io::Error::from_raw_os_error(error.code().0 & 0xffff))
}

/// The path that means the same on the other computers: that of the server in place of a
/// letter, which each user may have given to something else.
pub fn for_all(path: &str) -> String {
    let path = path.trim().trim_matches('"');
    let mut start = path.chars();
    let (Some(letter), Some(':')) = (start.next(), start.next()) else {
        return path.into();
    };
    if !letter.is_ascii_alphabetic() || !start.as_str().starts_with(['\\', '/']) {
        return path.into();
    }
    let drive = wide(OsStr::new(&format!("{letter}:")));
    let mut name = vec![0u16; 1024];
    let mut size = name.len() as u32;
    // SAFETY: the length goes with the buffer, and the drive ends with a zero.
    let error = unsafe {
        let name = Some(PWSTR(name.as_mut_ptr()));
        WNetGetConnectionW(PCWSTR(drive.as_ptr()), name, &mut size)
    };
    let end = name.iter().position(|unit| *unit == 0);
    let name = String::from_utf16(name.get(..end.unwrap_or(0)).unwrap_or_default());
    match name {
        Ok(name) if error.is_ok() && name.starts_with(r"\\") => {
            format!("{}{}", name.trim_end_matches('\\'), start.as_str())
        }
        _ => path.into(),
    }
}

/// Whether a folder is on this computer alone, as far as its path tells.
pub fn is_local(path: &str) -> bool {
    let mut start = path.chars();
    let (Some(letter), Some(':')) = (start.next(), start.next()) else {
        return false;
    };
    let root = wide(OsStr::new(&format!("{letter}:\\")));
    // SAFETY: it ends with a zero and outlives the call.
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) != REMOTE }
}

/// A rescue may use a canonical path with the Windows verbatim prefix.
/// UNC paths (including verbatim UNC) do not have a local drive letter.
pub(crate) fn local_vault(path: &Path) -> bool {
    let name = path.to_string_lossy();
    path.is_absolute() && is_local(name.strip_prefix(r"\\?\").unwrap_or(&name))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn rescue_refuses_network_and_relative_names_without_opening_them() {
        for path in [
            r"\\example.invalid\share",
            r"\\?\UNC\example.invalid\share",
            r"C:relative",
            "relative",
        ] {
            assert!(!local_vault(Path::new(path)));
        }
    }

    #[test]
    fn a_name_that_is_taken_is_not_replaced() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.work/move-new");
        let _ = std::fs::remove_dir_all(&folder);
        // Long enough to need the other form.
        let deep = folder.join("a".repeat(120)).join("b".repeat(120));
        for place in [folder.clone(), deep] {
            std::fs::create_dir_all(&place).unwrap();
            let [a, b, c] = ["a", "b", "c"].map(|name| place.join(name));
            std::fs::write(&a, "a").unwrap();
            std::fs::write(&b, "b").unwrap();
            let kind = move_new(&a, &b).unwrap_err().kind();
            assert_eq!(kind, io::ErrorKind::AlreadyExists);
            assert_eq!(std::fs::read(&b).unwrap(), b"b");
            move_new(&a, &c).unwrap();
            assert!(!a.exists() && std::fs::read(&c).unwrap() == b"a");
            let kind = move_new(&a, &b).unwrap_err().kind();
            assert_eq!(kind, io::ErrorKind::NotFound);
        }
    }

    #[test]
    fn a_path_without_a_letter_stays() {
        for path in [r"\\server\share\notes", r"C:\notes", "C:notes", ""] {
            assert_eq!(for_all(path), path);
        }
        assert!(is_local(r"C:\notes") && !is_local(r"\\server\share"));
    }
}
