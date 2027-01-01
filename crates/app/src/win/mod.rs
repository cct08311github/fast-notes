//! The thin layer over Windows: the only place with `unsafe`.

pub mod clipboard;
pub mod crash;
pub(crate) mod folder;
pub mod frame;
pub mod layout;
#[cfg(feature = "trial")]
mod measure;
#[cfg(feature = "trial")]
mod png;
mod says;
mod times;
pub mod view;
pub mod window;

use fast_ui::d2d::system_theme;
use fast_ui::theme::{Theme, DARK, LIGHT};
use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

/// The colours the system asks for: its high contrast scheme, or light or dark.
pub fn current_theme() -> Theme {
    if let Some(theme) = system_theme() {
        return theme;
    }
    let (mut light, mut size) = (1u32, 4u32);
    // SAFETY: the value is one 32 bit number, written to a local of that size.
    let _ = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut light as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if light == 0 {
        DARK
    } else {
        LIGHT
    }
}

/// Says that the program could not start, which without a console would go unnoticed.
fn tell_failure(error: &str) {
    let words = format!(
        "FastNotes 開不起來。請重新啟動電腦後再開一次；還是不行時，請把下面這行告訴維護的人。\n\n{error}"
    );
    let words: Vec<u16> = words.encode_utf16().chain([0]).collect();
    // SAFETY: the text ends with a zero and outlives the call, and the title is static.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(words.as_ptr()),
            w!("FastNotes"),
            MB_OK | MB_ICONERROR,
        )
    };
}

/// Opens the notes and reports a failure to start even without a console.
pub fn run() -> Result<(), String> {
    crash::leave_no_copy();
    frame::open().inspect_err(|error| tell_failure(error))
}

/// Opens the sample, or draws it to a file with `--png FILE`.
///
/// With `--measure FILE` it times the window on a long note and writes a table.
///
/// Also `--theme light|dark|contrast`, `--scale S` `--caret LINE` (from 1) and
/// `--select FIRST-LAST` (lines) and `--compose LINE` (a composition, for a picture).
#[cfg(feature = "trial")]
pub fn trial(args: Vec<String>) -> Result<(), String> {
    use fast_ui::theme::SystemColors;

    crash::leave_no_copy();
    let mut args = args.into_iter();
    let (mut file, mut theme, mut scale, mut caret) = (None, None, 1.0f32, None);
    let (mut select, mut compose) = (None, None);
    while let Some(name) = args.next() {
        let value = args.next().ok_or_else(|| format!("{name} needs a value"))?;
        let bad = || format!("bad value for {name}: {value}");
        match name.as_str() {
            "--measure" => return measure::run(&value),
            "--first-frame" => return measure::first_frame(&value),
            "--trial" => {}
            "--png" => file = Some(value),
            "--theme" => {
                theme = Some(match value.as_str() {
                    "light" => LIGHT,
                    "dark" => DARK,
                    "contrast" => Theme::high_contrast(SystemColors::new(
                        0x000000, 0xffffff, 0x1aebff, 0x000000, 0x3ff23f,
                    )),
                    _ => return Err(bad()),
                });
            }
            "--scale" => {
                scale = value.parse().map_err(|_| bad())?;
                if !(0.5..=4.0).contains(&scale) {
                    return Err(bad());
                }
            }
            "--caret" => {
                let line: usize = value.parse().map_err(|_| bad())?;
                caret = Some(line.checked_sub(1).ok_or_else(bad)?);
            }
            "--compose" => {
                let line: usize = value.parse().map_err(|_| bad())?;
                compose = Some(line.checked_sub(1).ok_or_else(bad)?);
            }
            "--select" => {
                let (from, to) = value.split_once('-').ok_or_else(bad)?;
                let line = |v: &str| v.parse::<usize>().ok()?.checked_sub(1);
                select = Some((line(from).ok_or_else(bad)?, line(to).ok_or_else(bad)?));
            }
            _ => return Err(format!("unknown argument: {name}")),
        }
    }
    match file {
        Some(file) => png::draw(
            &file,
            theme.unwrap_or(LIGHT),
            scale,
            (caret, select, compose),
        ),
        None => window::open(theme, caret).map_err(|e| e.to_string()),
    }
}
