//! The main window from making a vault to unlocking it again, driven with messages.
//! With `FASTNOTES_PICTURES` set to a folder it leaves a picture of every screen there.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use fastnotes_app::decide::{LEAST, UNSTORED, WIPE_SURE};
use fastnotes_app::desk::Desk;
use fastnotes_app::export::{ArchiveFormat, Format, TableFormat};
use fastnotes_app::page::{Of, Row};
use fastnotes_app::place::Place;
use fastnotes_app::share::{explain_share, ShareError, Standing};
use fastnotes_app::vaults::Home;
use fastnotes_app::win::clipboard;
use fastnotes_app::win::frame::{
    arrival_message, back_up_into, backing, backup_stop, controls, create, dispatch, drop_files,
    end, export_file, export_listed, export_open, export_tasks, gate_places, import_files,
    key_visible, notice_places, noticed, open_rescued, past_note, refuse_next_opening,
    rescue_choices, rescue_into, restore_out_of, say, settled, sharing, showing, stored, told,
    told_box, Choice,
};
use fastnotes_app::win::window::with_view;
use fastnotes_core::id::Id;
use fastnotes_vault::env::{SystemClock, SystemRng};
use fastnotes_vault::inbox::MAX_FILE;
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Controls::{EM_GETIMESTATUS, EM_GETPASSWORDCHAR};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const PASSWORD: &str = "correct horse battery";

/// One window at a time: the system gives the keyboard to only one of them, and a
/// dialog of another test would take it away in the middle of this one.
static ALONE: Mutex<()> = Mutex::new(());

struct Frame(HWND, #[allow(dead_code)] MutexGuard<'static, ()>);

impl Frame {
    fn new(root: &Path) -> Frame {
        // A test that failed is no reason for the others to.
        let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        let hwnd = create(root).unwrap();
        // Wholly on the screen, as only that part is drawn.
        // SAFETY: a window of this thread.
        unsafe {
            SetWindowPos(hwnd, None, 0, 0, 1000, 700, SWP_NOZORDER).unwrap();
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        let frame = Frame(hwnd, alone);
        frame.run();
        frame
    }

    /// Hands on every message there is.
    fn run(&self) {
        let mut message = MSG::default();
        // SAFETY: the message outlives the call.
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            dispatch(&message);
        }
    }

    fn until(&self, what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(
                start.elapsed() < Duration::from_secs(120),
                "{what}: still {} {:?}",
                showing(),
                sharing()
            );
            self.run();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn until_shown(&self, screen: &str) {
        self.until(screen, || showing() == screen);
        self.run();
    }

    fn control(&self, index: usize) -> HWND {
        controls().unwrap()[index]
    }

    fn write(&self, index: usize, text: &str) {
        let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
        // SAFETY: the text ends with a zero and outlives the call.
        unsafe { SetWindowTextW(self.control(index), PCWSTR(units.as_ptr())).unwrap() };
        self.run();
    }

    fn read(&self, index: usize) -> String {
        let mut units = [0u16; 256];
        // SAFETY: the length goes with the buffer.
        let n = unsafe { GetWindowTextW(self.control(index), &mut units) };
        String::from_utf16(&units[..n as usize]).unwrap()
    }

    /// A key for whichever window has the keyboard, by the way of the message loop.
    fn key(&self, key: VIRTUAL_KEY, ctrl: bool) {
        self.press(key, ctrl);
        self.run();
    }

    /// The same, without handing on the messages that come of it. What a thread has done
    /// is only taken in by one of those, so right after this the window is still busy.
    fn press(&self, key: VIRTUAL_KEY, ctrl: bool) {
        let mut keys = [0u8; 256];
        keys[usize::from(VK_CONTROL.0)] = if ctrl { 0x80 } else { 0 };
        // SAFETY: the arrays outlive the calls.
        unsafe {
            SetKeyboardState(&keys).unwrap();
            let focus = GetFocus();
            if focus.is_invalid() {
                eprintln!("no control has the keyboard for {key:?}");
            }
            let hwnd = if focus.is_invalid() { self.0 } else { focus };
            dispatch(&MSG {
                hwnd,
                message: WM_KEYDOWN,
                wParam: WPARAM(usize::from(key.0)),
                ..Default::default()
            });
            SetKeyboardState(&[0; 256]).unwrap();
        }
    }

    fn focus(&self, hwnd: HWND) {
        // SAFETY: a window of this thread.
        unsafe { SetFocus(Some(hwnd)).unwrap() };
        self.run();
    }

    fn type_note(&self, text: &str) {
        for unit in text.encode_utf16() {
            // SAFETY: a window of this thread, and no pointers.
            unsafe {
                let to = (self.control(4), Some(WPARAM(usize::from(unit))));
                SendMessageW(to.0, WM_CHAR, to.1, Some(LPARAM(0)));
            }
        }
        self.run();
    }

    fn picture(&self, name: &str) {
        let Some(folder) = std::env::var_os("FASTNOTES_PICTURES").filter(|f| !f.is_empty()) else {
            return;
        };
        std::fs::create_dir_all(&folder).unwrap();
        self.run();
        // What was drawn reaches the screen a moment later.
        std::thread::sleep(Duration::from_millis(100));
        let file = PathBuf::from(folder).join(format!("{name}.bmp"));
        std::fs::write(file, bitmap(self.0)).unwrap();
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        // SAFETY: a window of this thread, or one that has gone.
        let _ = unsafe { DestroyWindow(self.0) };
        end();
    }
}

/// The window as it is on the screen, as a BMP file.
/// Waits on another thread for a dialog, which holds up this one, and dismisses it. Only
/// windows of the calling thread count, as other tests open dialogs of the same name.
fn close_dialog(title: &'static str) -> std::thread::JoinHandle<bool> {
    answer_dialog(title, IDCANCEL)
}

/// The same with another answer.
fn answer_dialog(title: &'static str, answer: MESSAGEBOX_RESULT) -> std::thread::JoinHandle<bool> {
    // SAFETY: no pointers.
    let thread = unsafe { GetCurrentThreadId() };
    std::thread::spawn(move || {
        let start = Instant::now();
        let mut dismissed = false;
        while start.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(dialog) = window_of(thread, title) {
                let cancel = WPARAM(answer.0 as usize);
                // SAFETY: no pointers.
                let _ = unsafe { PostMessageW(Some(dialog), WM_COMMAND, cancel, LPARAM(0)) };
                dismissed = true;
                // It may not have been ready; once it is gone it is not found again.
                std::thread::sleep(Duration::from_millis(500));
            }
            if dismissed && window_of(thread, title).is_none() {
                return true;
            }
        }
        false
    })
}

/// The visible window of a thread that has this title.
fn window_of(thread: u32, title: &str) -> Option<HWND> {
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: the value given to `EnumThreadWindows` below, which outlives the call.
        let (title, found) = unsafe { &mut *(found.0 as *mut (&str, Option<HWND>)) };
        let mut text = [0; 128];
        // Unlike `GetWindowTextW` it does not wait for the thread of the window, which
        // may itself be waiting for this one.
        // SAFETY: the length goes with the slice.
        let length = unsafe { InternalGetWindowText(window, &mut text) };
        let text = String::from_utf16_lossy(&text[..length.max(0) as usize]);
        // SAFETY: no pointers.
        let shown = text == *title && unsafe { IsWindowVisible(window) }.as_bool();
        // The main window has the same title as its questions.
        let mut class = [0; 16];
        // SAFETY: the length goes with the slice.
        let length = unsafe { GetClassNameW(window, &mut class) };
        if shown && String::from_utf16_lossy(&class[..length.max(0) as usize]) != "FastNotes" {
            *found = Some(window);
        }
        found.is_none().into()
    }
    let mut found = (title, None);
    let to = LPARAM(&mut found as *mut (&str, Option<HWND>) as isize);
    // SAFETY: `found` outlives the call, and only `each` uses it meanwhile.
    let _ = unsafe { EnumThreadWindows(thread, Some(each), to) };
    found.1
}

fn bitmap(hwnd: HWND) -> Vec<u8> {
    let mut r = RECT::default();
    // SAFETY: every handle is released, and every pointer is to a value that outlives
    // its call.
    unsafe {
        GetWindowRect(hwnd, &mut r).unwrap();
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let screen = GetDC(None);
        let (dc, picture) = (
            CreateCompatibleDC(Some(screen)),
            CreateCompatibleBitmap(screen, w, h),
        );
        let old = SelectObject(dc, picture.into());
        // 2 is PW_RENDERFULLCONTENT: also what Direct2D draws.
        let _ = PrintWindow(hwnd, dc, PRINT_WINDOW_FLAGS(2));
        // Wine draws nothing then, but the window is wholly on the screen.
        if GetPixel(dc, w / 2, h - 20) == COLORREF(0) {
            let _ = BitBlt(dc, 0, 0, w, h, Some(screen), r.left, r.top, SRCCOPY);
        }
        SelectObject(dc, old);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        let to = Some(pixels.as_mut_ptr().cast());
        GetDIBits(dc, picture, 0, h as u32, to, &mut info, DIB_RGB_COLORS);
        let _ = DeleteObject(picture.into());
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        let mut file = b"BM".to_vec();
        file.extend((54 + pixels.len() as u32).to_le_bytes());
        file.extend([0; 4]);
        file.extend(54u32.to_le_bytes());
        file.extend(40u32.to_le_bytes());
        file.extend(w.to_le_bytes());
        file.extend((-h).to_le_bytes());
        file.extend([1, 0, 32, 0]);
        file.extend([0; 24]);
        file.extend(pixels);
        file
    }
}

fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&folder);
    folder
}

/// Makes a vault and goes on to its notes.
fn begun(root: &Path) -> Frame {
    let frame = Frame::new(root);
    assert_eq!(showing(), "new");
    frame.picture("1-new");
    frame.write(0, PASSWORD);
    frame.write(1, PASSWORD);
    frame.focus(frame.control(1));
    frame.key(VK_RETURN, false);
    frame.until_shown("key");
    frame.picture("2-key");
    // Enter may still be down from the form.
    frame.key(VK_RETURN, false);
    assert_eq!(showing(), "key");
    frame.key(VK_TAB, false);
    frame.key(VK_RETURN, false);
    frame.until_shown("notes");
    frame
}

/// Unlocks a vault that [`begun`] made.
fn unlocked(root: &Path) -> Frame {
    let frame = Frame::new(root);
    assert_eq!(showing(), "password");
    frame.write(0, PASSWORD);
    frame.focus(frame.control(0));
    frame.key(VK_RETURN, false);
    frame.until_shown("notes");
    frame
}

#[test]
fn a_team_space_is_shared_from_an_invitation_on() {
    let root = folder("frame-share");
    // With the letter of its drive, which Wine leaves out.
    let share = std::path::absolute(root.join("share")).unwrap();
    std::fs::create_dir_all(&share).unwrap();
    let (ours, theirs) = (root.join("manager"), root.join("other"));
    let said = |part: &str| {
        let said = sharing().unwrap().1.said;
        said.iter().any(|(words, _)| words.contains(part))
    };
    let page = || sharing().unwrap().1;
    let standing = || sharing().unwrap().0;
    let text = || with_view(|v| v.editor.text().to_string()).unwrap();
    let locked = || with_view(|v| v.locked).unwrap();

    let frame = begun(&ours);
    frame.key(VK_3, true);
    frame.key(VK_T, true);
    frame.write(5, "王主任");
    frame.key(VK_RETURN, false);
    assert_eq!(standing(), Standing::Alone);
    frame.key(VK_4, true);
    frame.write(9, "共用");
    frame.key(VK_RETURN, false);
    assert_eq!(standing(), Standing::Alone);
    frame.picture("50-share-refused");
    frame.write(9, share.to_str().unwrap());
    frame.picture("51-share-folder");
    frame.key(VK_RETURN, false);
    assert_eq!(standing(), Standing::Shared);
    frame.write(9, "李美玲");
    frame.key(VK_RETURN, false);
    let handed = clipboard::read(frame.0, 4096).unwrap().unwrap();
    assert!(handed.starts_with("李美玲|"));
    frame.until("the first trip", || said("都已送出"));
    frame.picture("52-invited");
    frame.key(VK_N, true);
    frame.write(3, "週會");
    frame.type_note("討論時程");
    frame.key(VK_S, true);
    frame.until("the note is sent", || said("都已送出"));
    drop(frame);

    let frame = begun(&theirs);
    frame.key(VK_3, true);
    frame.key(VK_T, true);
    frame.write(5, &handed);
    frame.picture("53-invitation");
    frame.key(VK_RETURN, false);
    frame.until("asked", || page().letters.is_some());
    frame.picture("54-waits");
    let letters = page().letters.unwrap();
    drop(frame);

    let frame = unlocked(&ours);
    frame.until("the request", || {
        page().rows.first().is_some_and(|row| row.agree.is_some())
    });
    assert!(page().rows[0].detail.contains(&letters));
    frame.key(VK_3, true);
    frame.picture("55-asked");
    frame.key(VK_4, true);
    // From the line past the folder to the rows, and to what they ask.
    frame.key(VK_TAB, false);
    frame.key(VK_TAB, false);
    frame.key(VK_HOME, false);
    frame.picture("56-letters");
    frame.key(VK_RETURN, false);
    frame.key(VK_RETURN, false);
    frame.until("let in", || page().rows.len() == 4);
    frame.until("the list is sent", || said("都已送出"));
    frame.picture("57-let-in");
    drop(frame);

    let frame = unlocked(&theirs);
    frame.until("joined", || said("都已送出") && !said("正在接收"));
    frame.key(VK_3, true);
    frame.picture("58-joined");
    frame.key(VK_F, true);
    frame.write(2, "週會");
    frame.key(VK_RETURN, false);
    assert_eq!((text().as_str(), locked()), ("討論時程", false));
    // Who is in the team is for the manager to say.
    frame.key(VK_F, true);
    frame.write(2, "王主任");
    frame.key(VK_RETURN, false);
    assert!(locked());
    frame.picture("59-only-read");

    // Both change the same line while the folder is out of reach.
    let away = root.join("away");
    let moved = |from: &std::path::Path, to: &std::path::Path| {
        frame.until("nothing uses the folder", || {
            std::fs::rename(from, to).is_ok()
        });
    };
    moved(&share, &away);
    let edit = |frame: &Frame, words: &str| {
        frame.key(VK_F, true);
        frame.write(2, "週會");
        frame.key(VK_RETURN, false);
        frame.type_note(words);
        frame.key(VK_S, true);
    };
    edit(&frame, "下週");
    drop(frame);
    let frame = unlocked(&ours);
    edit(&frame, "明天");
    let mine = text();
    frame.until("out of reach", || said("連不上"));
    frame.until("the folder is back", || {
        std::fs::rename(&away, &share).is_ok()
    });
    frame.until("mine is sent", || said("都已送出"));
    drop(frame);
    let frame = unlocked(&theirs);
    let undecided = || sharing().unwrap().2;
    frame.until("both are there", || undecided() == 1);
    frame.key(VK_3, true);
    frame.picture("60-undecided");
    frame.key(VK_F, true);
    frame.write(2, "週會");
    frame.key(VK_RETURN, false);
    frame.picture("61-to-choose");
    // Past the buttons of the title.
    frame.focus(frame.control(3));
    for _ in 0..5 {
        frame.key(VK_TAB, false);
    }
    frame.key(VK_RETURN, false);
    frame.picture("62-versions");
    assert!(text().contains("明天") && text().contains("下週"));
    frame.key(VK_DOWN, false);
    if text() != mine {
        frame.key(VK_DOWN, false);
    }
    assert_eq!(text(), mine);
    frame.picture("63-theirs");
    frame.key(VK_TAB, false);
    frame.key(VK_RETURN, false);
    assert_eq!((text(), undecided()), (mine, 0));
    frame.until("the choice is sent", || said("都已送出"));
    frame.picture("64-chosen");
    drop(frame);

    // The manager makes the space anew, and the other goes there.
    let rows = |frame: &Frame, last: bool| {
        frame.key(VK_TAB, false);
        frame.key(VK_TAB, false);
        frame.key(if last { VK_END } else { VK_HOME }, false);
    };
    let frame = unlocked(&ours);
    frame.until("the choice is here", || said("都已送出"));
    frame.key(VK_4, true);
    rows(&frame, true);
    frame.picture("65-may-rebuild");
    frame.key(VK_RETURN, false);
    frame.key(VK_RETURN, false);
    assert!(page().rows[0].agree.is_some() && page().rows[1].agree.is_some());
    frame.picture("66-who-stays");
    // The plan is what the keys are on now.
    frame.key(VK_RETURN, false);
    frame.key(VK_RETURN, false);
    frame.until("made anew", || {
        let unheard = page().rows[1].detail.contains("還沒有收到過修改");
        unheard && said("都已送出")
    });
    frame.picture("67-rebuilt");
    drop(frame);
    let frame = unlocked(&theirs);
    let next = |row: &Row| row.title.contains("重建");
    frame.until("there is another space", || page().rows.iter().any(next));
    frame.key(VK_4, true);
    rows(&frame, false);
    frame.picture("68-next");
    frame.key(VK_RETURN, false);
    frame.key(VK_RETURN, false);
    frame.until("all of it came", || {
        let done = !said("正在接收") && !said("換過來");
        said("都已送出") && done && !page().rows.iter().any(next)
    });
    frame.key(VK_F, true);
    frame.write(2, "週會");
    frame.key(VK_RETURN, false);
    assert!(text().contains("明天"));
    frame.picture("69-went-on");
}

#[test]
fn from_a_new_vault_to_notes_and_back_after_locking() {
    let root = folder("frame-round");
    let frame = begun(&root);
    // Lines finish what an input method composes when the keyboard leaves them.
    for line in [3, 11] {
        let what = Some(WPARAM(EMSIS_COMPOSITIONSTRING as usize));
        // SAFETY: a window of this thread, and no pointers.
        let told = unsafe { SendMessageW(frame.control(line), EM_GETIMESTATUS, what, None) };
        let wanted = (EIMES_GETCOMPSTRATONCE | EIMES_COMPLETECOMPSTRKILLFOCUS) as isize;
        assert_eq!(told.0 & wanted, wanted, "control {line}");
    }
    frame.picture("3-empty");

    frame.key(VK_N, true);
    frame.write(3, "週會紀錄");
    frame.type_note("討論新版時程");
    frame.key(VK_S, true);
    frame.key(VK_N, true);
    frame.write(3, "採購清單");
    frame.type_note("螢幕兩台");
    frame.picture("4-notes");

    // Locking stores what was typed a moment ago, and leaves nothing on the screen.
    frame.key(VK_L, true);
    assert_eq!(showing(), "password");
    for control in 0..4 {
        assert_eq!(frame.read(control), "", "control {control}");
    }
    assert_eq!(with_view(|v| v.editor.text().to_string()).unwrap(), "");

    frame.write(0, "not the password");
    frame.focus(frame.control(0));
    frame.press(VK_RETURN, false);
    // Ending now would cut off what the thread is at.
    assert_eq!((showing(), settled()), ("busy", Some(false)));
    frame.until("refused", || showing() == "password");
    frame.picture("5-wrong");

    // Another password, which needs the old one.
    let press = |tabs| {
        frame.focus(frame.control(0));
        for _ in 0..tabs {
            frame.key(VK_TAB, false);
        }
        frame.key(VK_RETURN, false);
    };
    press(5);
    assert_eq!(showing(), "change");
    frame.picture("5-change");
    let other = "another long password";
    for (control, typed) in [(0, "not the password"), (1, other), (10, "something else")] {
        frame.write(control, typed);
    }
    frame.focus(frame.control(10));
    frame.key(VK_RETURN, false);
    frame.picture("5-differs");
    frame.write(10, other);
    frame.key(VK_RETURN, false);
    frame.until("the old one is wrong", || showing() == "change");
    frame.picture("5-change-wrong");
    for (control, typed) in [(0, PASSWORD), (1, other), (10, other)] {
        frame.write(control, typed);
    }
    frame.focus(frame.control(10));
    frame.key(VK_RETURN, false);
    frame.until_shown("notes");
    frame.picture("5-changed");
    frame.key(VK_L, true);
    press(5);
    for (control, typed) in [(0, other), (1, PASSWORD), (10, PASSWORD)] {
        frame.write(control, typed);
    }
    frame.focus(frame.control(10));
    frame.key(VK_RETURN, false);
    frame.until_shown("notes");
    frame.key(VK_L, true);

    // A short password, until it was wrong five times or the computer sleeps.
    let answer = |control, typed: &str| {
        frame.write(control, typed);
        frame.focus(frame.control(control));
        frame.key(VK_RETURN, false);
    };
    let choose = || {
        assert_eq!(showing(), "password");
        frame.write(0, PASSWORD);
        answer(1, "123456");
        frame.until_shown("notes");
        frame.key(VK_L, true);
        assert_eq!(showing(), "quick");
    };
    answer(1, "12345");
    assert_eq!(showing(), "password");
    frame.write(0, PASSWORD);
    answer(1, "12345");
    assert_eq!(showing(), "password");
    frame.picture("5-short");
    choose();
    frame.picture("5-quick");
    answer(0, "123456");
    frame.until_shown("notes");
    frame.key(VK_L, true);
    for left in (0..5).rev() {
        answer(0, "654321");
        let next = if left > 0 { "quick" } else { "password" };
        frame.until("refused", || showing() == next);
        frame.picture(if left > 0 {
            "5-quick-wrong"
        } else {
            "5-quick-gone"
        });
    }
    choose();

    // Something to keep without unlocking, by its button.
    let jot = |words: &str| {
        press(3);
        assert_eq!(showing(), "jot");
        answer(11, words);
    };
    jot("");
    assert_eq!(showing(), "jot");
    frame.picture("5-jot");
    // Only the fields for secrets keep input methods out.
    for (control, secret) in [(11, false), (0, true), (1, true), (10, true)] {
        // SAFETY: no pointers.
        let style = unsafe { GetWindowLongPtrW(frame.control(control), GWL_STYLE) };
        assert_eq!(
            style & ES_PASSWORD as isize != 0,
            secret,
            "control {control}"
        );
    }
    answer(11, "回電 [[甲]]");
    let fields = (frame.read(0), frame.read(11));
    assert_eq!((showing(), fields), ("quick", Default::default()));
    frame.picture("5-jotted");
    // SAFETY: a message without pointers to a window of this thread.
    unsafe {
        SendMessageW(
            frame.0,
            WM_POWERBROADCAST,
            Some(WPARAM(PBT_APMSUSPEND as usize)),
            None,
        )
    };
    assert_eq!(showing(), "password");
    // Something that is no jotting, which the line under the title tells of.
    let inbox = root.join("data").join("vault").join("inbox");
    std::fs::write(inbox.join("00.fni"), "no jotting").unwrap();
    frame.write(0, PASSWORD);
    frame.focus(frame.control(0));
    frame.key(VK_RETURN, false);
    frame.until_shown("notes");
    assert!(inbox.join("bad").join("00.fni").exists());
    frame.picture("5-aside");
    assert!(frame.read(3).starts_with("鎖定時收到"), "{}", frame.read(3));
    assert_eq!(
        with_view(|v| v.editor.text().to_string()).unwrap(),
        "回電 \\[\\[甲\\]\\]"
    );
    frame.key(VK_DELETE, false);
    assert_eq!(frame.read(3), "採購清單");
    assert_eq!(
        with_view(|v| v.editor.text().to_string()).unwrap(),
        "螢幕兩台"
    );

    // Looking for words of the other note, and opening it from there.
    frame.key(VK_F, true);
    frame.write(2, "時程");
    frame.key(VK_RETURN, false);
    assert_eq!(frame.read(3), "週會紀錄");
    frame.picture("6-search");

    // Making a meeting of it.
    frame.key(VK_K, true);
    assert_eq!(frame.read(7), "一般筆記");
    frame.write(7, "會議 2/30");
    frame.picture("17-kind-refused");
    frame.key(VK_RETURN, false);
    assert_eq!(frame.read(7), "會議 2/30");
    frame.write(7, "會議 今天 9:30 週會");
    frame.picture("18-kind");
    frame.key(VK_RETURN, false);
    assert_eq!(frame.read(7), "");
    frame.picture("19-meeting");

    // A tag, a link after two brackets, and what links here.
    let text = || with_view(|v| v.editor.text().to_string()).unwrap();
    frame.key(VK_R, true);
    frame.write(8, "#專案A");
    frame.picture("30-new-tag");
    frame.key(VK_RETURN, false);
    assert_eq!((frame.read(8), stored()), (String::new(), Some(3)));
    frame.key(VK_ESCAPE, false);
    frame.key(VK_END, true);
    frame.type_note(" [[");
    frame.write(8, "採購");
    frame.key(VK_RETURN, false);
    assert!(text().starts_with("討論新版時程 [[n:") && text().ends_with("]]"));
    frame.key(VK_R, true);
    frame.key(VK_RETURN, false);
    frame.key(VK_DOWN, false);
    frame.picture("31-related");
    frame.key(VK_RETURN, false);
    assert_eq!(frame.read(3), "採購清單");
    frame.key(VK_R, true);
    frame.key(VK_DOWN, false);
    frame.key(VK_RETURN, false);
    assert_eq!(frame.read(3), "週會紀錄");
    // Brackets are left alone when it is dismissed.
    frame.key(VK_END, true);
    frame.type_note("[[");
    frame.key(VK_ESCAPE, false);
    assert!(text().ends_with("]][["));
    frame.key(VK_BACK, false);
    frame.key(VK_BACK, false);

    // Taking the other note in, and taking that back.
    frame.key(VK_R, true);
    frame.key(VK_TAB, false);
    frame.key(VK_TAB, false);
    frame.key(VK_RETURN, false);
    frame.write(8, "採購");
    frame.picture("32-merge");
    frame.key(VK_RETURN, false);
    assert!(text().ends_with("\n## 採購清單\n螢幕兩台"), "{}", text());
    frame.picture("33-merged");
    frame.key(VK_F6, false);
    frame.key(VK_Z, true);
    assert!(text().ends_with("]]"));

    // What the note was before, which is only looked at until it is brought back.
    let whole = text();
    frame.key(VK_H, true);
    let old = text();
    assert!(old != whole, "{old}");
    frame.picture("34-older");
    frame.key(VK_F6, false);
    frame.type_note("沒有用");
    assert_eq!(text(), old);
    frame.key(VK_H, true);
    assert_eq!((text(), frame.read(3)), (whole.clone(), "週會紀錄".into()));
    frame.key(VK_H, true);
    frame.key(VK_RETURN, false);
    frame.key(VK_RETURN, false);
    assert_eq!(text(), old);
    frame.picture("35-brought-back");
    frame.key(VK_F6, false);
    frame.key(VK_Z, true);
    assert_eq!(text(), whole);

    // Files dropped on it are kept with it and given out again.
    let file = root.join("合約.pdf");
    std::fs::write(&file, b"%PDF").unwrap();
    drop_files(vec![file, root.join("沒有.txt")]);
    frame.until("the file that was dropped", || {
        text().contains("[合約.pdf](a:")
    });
    frame.picture("39-file");
    let whole = text();
    let id = whole.split("](a:").nth(1).and_then(|rest| rest.get(..32));
    let id = Id::parse(id.unwrap()).unwrap();
    let given = root.join("另存.pdf");
    export_file(id, &given);
    assert_eq!(std::fs::read(&given).unwrap(), b"%PDF");
    let asked = close_dialog("匯出（匯出的檔案不加密）");
    with_view(|view| view.asked = Some(id));
    frame.key(VK_F6, false);
    frame.run();
    assert!(asked.join().unwrap());
    frame.key(VK_R, true);
    frame.picture("40-files");
    frame.key(VK_ESCAPE, false);
    frame.key(VK_F, true);
    frame.write(2, "時程");
    frame.key(VK_RETURN, false);
    frame.key(VK_DOWN, false);

    // Deleting it from the list, and bringing it back.
    frame.key(VK_DELETE, false);
    assert_ne!(frame.read(3), "週會紀錄");
    frame.picture("7-deleted");
    // Later it is found among those that were deleted, after the button to import.
    frame.key(VK_TAB, false);
    frame.key(VK_TAB, false);
    frame.key(VK_RETURN, false);
    assert_eq!(text(), whole);
    frame.picture("36-gone");
    frame.key(VK_ESCAPE, false);
    frame.key(VK_Z, true);
    assert_eq!(frame.read(3), "週會紀錄");

    // Or it is removed for good, which takes a second press that is not made at once.
    frame.key(VK_DELETE, false);
    frame.key(VK_TAB, false);
    frame.key(VK_TAB, false);
    frame.key(VK_RETURN, false);
    assert_eq!(text(), whole);
    frame.key(VK_RETURN, false);
    frame.key(VK_TAB, false);
    frame.key(VK_RETURN, false);
    frame.key(VK_RETURN, false);
    assert_eq!(text(), whole);
    frame.picture("77-sure");
    // All of what the second press does is there on the smallest window.
    frame.resize(300, 200);
    let (words, at, needed) = past_note().unwrap();
    assert_eq!(words, WIPE_SURE);
    assert!(at[3] >= needed, "{at:?} {needed}");
    let (wide, high) = frame.inside();
    assert!(at[0] + at[2] <= wide && at[1] + at[3] <= high, "{at:?}");
    frame.picture("77-sure-least");
    frame.resize(1000, 700);
    std::thread::sleep(std::time::Duration::from_millis(800));
    frame.key(VK_RETURN, false);
    assert_ne!(text(), whole);
    frame.picture("78-wiped");
}

#[test]
fn a_backup_from_the_first_one_to_restoring_all() {
    let root = folder("frame-backup");
    let backups = root.join("備份");
    std::fs::create_dir_all(&backups).unwrap();
    let frame = begun(&root.join("notes"));
    frame.key(VK_N, true);
    frame.write(3, "週會紀錄");
    frame.type_note("討論新版時程");
    frame.key(VK_S, true);
    frame.key(VK_5, true);
    frame.picture("70-no-backups");
    let page = || backing().unwrap();
    assert!(page().rows.is_empty() && page().folder.is_some());
    back_up_into(&backups);
    frame.until("the first backup", || page().rows.len() == 2);
    frame.picture("71-backups");

    // The note is changed and comes back from there.
    frame.key(VK_F, true);
    frame.key(VK_RETURN, false);
    let text = || with_view(|v| v.editor.text().to_string()).unwrap();
    assert_eq!(text(), "討論新版時程");
    frame.type_note("不見了，");
    frame.key(VK_S, true);
    let changed = text();
    assert_ne!(changed, "討論新版時程");
    frame.key(VK_5, true);
    frame.key(VK_DOWN, false);
    frame.key(VK_RETURN, false);
    frame.key(VK_RETURN, false);
    frame.until("the note as it was", || text() == "討論新版時程");
    frame.picture("72-of-that-day");
    frame.key(VK_RETURN, false);
    frame.key(VK_RETURN, false);
    assert_eq!(frame.read(3), "週會紀錄");
    frame.picture("73-taken-back");
    drop(frame);

    // Another computer has nothing yet.
    let frame = Frame::new(&root.join("new"));
    assert_eq!(showing(), "new");
    frame.picture("74-new-computer");
    restore_out_of(&root.join("notes"));
    frame.until("nothing found", || showing() == "new");
    restore_out_of(&backups);
    frame.until_shown("restore");
    frame.picture("75-restore");
    frame.write(0, PASSWORD);
    frame.focus(frame.control(0));
    frame.key(VK_RETURN, false);
    frame.until_shown("notes");
    assert_eq!((stored(), frame.read(3)), (Some(1), "週會紀錄".into()));
    frame.picture("76-restored");
}

#[test]
fn jumping_to_a_task_in_a_long_note_and_finishing_it_keeps_it_in_view() {
    let root = folder("frame-long-task");
    let place = Place::new(&root, 256 << 20);
    let (made, _) = place.create(PASSWORD).unwrap();
    let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    desk.begin(Home::Mine).unwrap();
    let line = 180;
    let text = format!("{}- [ ] 整理資料", "背景\n".repeat(line));
    let now = Instant::now();
    desk.touched(now);
    desk.save("長筆記", &text, now).unwrap();
    assert_eq!(desk.page().items[0].at.line, line);
    drop(desk);

    let frame = unlocked(&root);
    let visible = |stage: &str| {
        with_view(|view| {
            assert_eq!(view.caret_line(), line, "{stage}");
            let offset = view.bar.offset();
            let seen = view
                .visible()
                .unwrap_or_else(|error| panic!("{stage} visible failed {:?}", error.code()));
            let caret = view.caret_area();
            let size = view.size();
            assert!(
                seen.iter().any(|(number, _, _)| *number == line),
                "{stage} missing line {line} of {} in {:?}..{:?}, size {size:?}, content {}, \
                 offset {offset} -> {}, caret {caret:?}, target layout {:?}",
                view.lines(),
                seen.first().map(|(n, y, row)| (*n, *y, row.height)),
                seen.last().map(|(n, y, row)| (*n, *y, row.height)),
                view.content(),
                view.bar.offset(),
                view.shape(line, true)
                    .map(|row| (row.height, row.caret(0, false)))
                    .map_err(|error| error.code()),
            );
            let area = caret.unwrap_or_else(|| panic!("{stage} missing caret"));
            assert!(
                area.y >= -1.0 && area.y + area.h <= size.1 + 1.0,
                "{stage} caret {area:?} outside {size:?}"
            );
        })
        .unwrap();
    };
    frame.key(VK_HOME, false);
    frame.key(VK_RETURN, false);
    visible("jump");
    frame.key(VK_1, true);
    frame.key(VK_SPACE, false);
    assert!(shown_text().contains("- [x] 整理資料"));
    visible("finish");
}

#[test]
fn the_day_from_a_typed_line_to_a_finished_task() {
    let root = folder("frame-day");
    let frame = begun(&root);
    let text = || with_view(|v| v.editor.text().to_string()).unwrap();
    // The line that adds tasks, and what it does.
    frame.key(VK_T, true);
    frame.write(5, "看不懂的日期 2/30");
    frame.picture("9-refused");
    for line in ["寄報告給內控單位 今天", "整理提案", "準備會議資料 明天"] {
        frame.write(5, line);
        frame.key(VK_RETURN, false);
        assert_eq!(frame.read(5), "", "{line}");
    }
    assert_eq!(stored(), Some(1));
    frame.key(VK_DOWN, false);
    frame.key(VK_HOME, false);
    assert!(text().contains("寄報告給內控單位"));
    frame.picture("10-day");

    // Typing on a task begins the words for it.
    // SAFETY: a window of this thread, and no pointers.
    unsafe {
        SendMessageW(
            frame.0,
            WM_CHAR,
            Some(WPARAM(usize::from(b'4'))),
            Some(LPARAM(0)),
        )
    };
    frame.run();
    assert_eq!(frame.read(6), "4");
    frame.write(6, "寫到 40%");
    frame.picture("11-report");
    frame.key(VK_RETURN, false);
    assert!(text().contains("pct:40"), "{}", text());

    frame.key(VK_SPACE, false);
    assert_eq!(text().matches("- [x]").count(), 1);
    frame.picture("12-finished");
    frame.key(VK_Z, true);
    assert_eq!(text().matches("- [x]").count(), 0);

    // After unlocking the day is what is shown first.
    frame.key(VK_L, true);
    for control in 5..7 {
        assert_eq!(frame.read(control), "");
    }
    frame.write(0, PASSWORD);
    frame.focus(frame.control(0));
    frame.key(VK_RETURN, false);
    frame.until_shown("notes");
    frame.picture("13-again");
    frame.key(VK_2, true);
    frame.picture("14-notes");
}

#[test]
fn the_team_from_its_first_name_to_its_report() {
    let root = folder("frame-team");
    let frame = begun(&root);
    let text = || with_view(|v| v.editor.text().to_string()).unwrap();
    let add = |line: &str| {
        frame.write(5, line);
        frame.focus(frame.control(5));
        frame.key(VK_RETURN, false);
        assert_eq!(frame.read(5), "", "{line}");
    };
    // A private line half written stays with the private notes.
    frame.key(VK_T, true);
    frame.write(5, "私人的事");
    frame.key(VK_3, true);
    assert_eq!(frame.read(5), "");
    frame.picture("20-no-team");
    assert!(!root.join("data/spaces").exists());
    for line in ["王主任", "人員 李美玲", "人員 陳志明"] {
        add(line);
    }
    frame.write(5, "人員 陳志明");
    frame.focus(frame.control(5));
    frame.key(VK_RETURN, false);
    assert_eq!(frame.read(5), "人員 陳志明");
    for line in ["寄報告 @李美玲 今天", "整理提案 @陳志明 1/5", "看合約 週五"] {
        add(line);
    }
    frame.picture("21-overview");
    // Personal notes only are counted here.
    assert_eq!(stored(), Some(0));

    // A note begun here is one of the team.
    frame.key(VK_N, true);
    frame.write(3, "系統更換");
    frame.type_note("- [ ] 訂測試日期 due:2026-12-20\n");
    frame.key(VK_K, true);
    frame.write(7, "重大專案");
    frame.key(VK_RETURN, false);
    assert_eq!(stored(), Some(0));
    // Again goes on to the next page.
    for name in ["22-new", "23-plan", "24-projects", "25-week"] {
        frame.key(VK_3, true);
        frame.picture(name);
    }

    // A draft of the week is a private note, and goes to a file.
    let near = |back: usize| (0..back).for_each(|_| frame.key(VK_TAB, false));
    frame.key(VK_HOME, false);
    near(1);
    frame.key(VK_RETURN, false);
    assert!(frame.read(3).starts_with("週報 "), "{}", frame.read(3));
    assert!(text().contains("系統更換：訂測試日期"), "{}", text());
    assert_eq!(stored(), Some(1));
    frame.picture("25a-draft");
    let choice = |format, template: Option<&str>, simplified| Choice {
        format,
        template: template.map(|name| root.join("templates").join(name)),
        simplified,
    };
    let file = root.join("out.txt");
    export_open(&file, choice(Format::Plain, None, false));
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(written.contains("- 系統更換："), "{written}");
    // Wine cannot do this, and then nothing is written.
    let file = root.join("simple.txt");
    export_open(&file, choice(Format::Plain, None, true));
    match std::fs::read_to_string(&file) {
        Ok(written) => assert!(written.contains("- 系统更换："), "{written}"),
        Err(_) => assert!(std::env::var_os("WINEPREFIX").is_some()),
    }

    let asked = close_dialog("匯出（匯出的檔案不加密）");
    frame.key(VK_E, true);
    assert!(asked.join().unwrap());
    // Asking put the first templates there.
    let file = root.join("out.docx");
    export_open(&file, choice(Format::Word, Some("週報.docx"), false));
    assert!(std::fs::read(&file).unwrap().starts_with(b"PK"));

    // All the tasks of the team, from the button of the first page.
    frame.key(VK_3, true);
    let file = root.join("out.xlsx");
    export_tasks(&file, TableFormat::Excel);
    assert!(std::fs::read(&file).unwrap().starts_with(b"PK"));
    // All notes, from the button under their list.
    frame.key(VK_2, true);
    frame.picture("27-all-notes");
    let file = root.join("out.zip");
    export_listed(&file, ArchiveFormat::Markdown);
    assert!(std::fs::read(&file).unwrap().starts_with(b"PK"));
    // Notes of others, in the code page of the system or not, taken in and back.
    let folder = root.join("舊筆記");
    std::fs::create_dir_all(folder.join("pages")).unwrap();
    std::fs::write(folder.join("pages/採購.md"), "- TODO 比價 [[廠商]]\n").unwrap();
    std::fs::write(folder.join("pages/廠商.md"), "- 三家\n").unwrap();
    std::fs::write(folder.join("合約.docx"), "x").unwrap();
    import_files(vec![folder]);
    frame.until("the notes that are brought in", || stored() == Some(4));
    assert!(text().contains("合約.docx：還不能匯入"), "{}", text());
    frame.picture("37-import");
    frame.key(VK_Z, true);
    assert_eq!(stored(), Some(1));
    frame.key(VK_3, true);
    let file = root.join("out.csv");
    export_tasks(&file, TableFormat::Csv);
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(written.contains("寄報告"), "{written}");
    // The report of any other month is typed.
    frame.write(5, "產生月報 2024/2");
    frame.picture("38-typed-draft");
    add("產生月報 2024/2");
    assert_eq!(frame.read(3), "月報 2024 年 2 月");
    assert_eq!(stored(), Some(2));
    frame.key(VK_3, true);
    frame.picture("25b-table");

    frame.key(VK_1, true);
    assert_eq!(frame.read(5), "私人的事");
    frame.picture("26-day");
    frame.key(VK_L, true);
    frame.write(0, PASSWORD);
    frame.focus(frame.control(0));
    frame.key(VK_RETURN, false);
    frame.until_shown("notes");
    frame.key(VK_3, true);
    frame.picture("27-again");
    assert!(!text().is_empty());
}

#[test]
fn what_cannot_be_stored_is_locked_all_the_same() {
    let root = folder("frame-kept");
    let frame = begun(&root);
    frame.key(VK_N, true);
    // Longer than a title may be, which typing does not allow.
    frame.write(3, &"長".repeat(400));
    frame.type_note("還沒存檔的內容");
    frame.key(VK_L, true);
    assert_eq!(showing(), "password");
    for control in 2..7 {
        // SAFETY: a window of this thread.
        let visible = unsafe { IsWindowVisible(frame.control(control)) };
        assert!(!visible.as_bool(), "control {control}");
    }
    frame.picture("15-kept");
    assert_eq!(settled(), Some(false));
    assert_eq!(rescue_choices(), (false, false));
    // A previously opened folder picker cannot replace the unsaved note either.
    rescue_into(&root);
    open_rescued(&root);
    assert_eq!((showing(), settled()), ("password", Some(false)));
    for password in ["not the password", PASSWORD] {
        frame.write(0, password);
        frame.focus(frame.control(0));
        frame.key(VK_RETURN, false);
        assert_eq!(showing(), "busy");
        frame.until("checked", || showing() != "busy");
        let there = password == PASSWORD;
        assert_eq!(showing(), if there { "notes" } else { "password" });
    }
    let text = with_view(|v| v.editor.text().to_string()).unwrap();
    assert_eq!(text, "還沒存檔的內容");
    assert_eq!(stored(), Some(0));
    frame.picture("16-back");
    frame.write(3, "短標題");
    frame.key(VK_L, true);
    frame.write(0, PASSWORD);
    frame.focus(frame.control(0));
    frame.key(VK_RETURN, false);
    frame.until_shown("notes");
    assert_eq!((stored(), frame.read(3)), (Some(1), "短標題".into()));
    assert_eq!(settled(), Some(true));
    frame.key(VK_L, true);
    assert_eq!((showing(), settled()), ("password", Some(true)));
}

#[test]
fn a_note_is_stored_by_itself() {
    let root = folder("frame-saves");
    let frame = begun(&root);
    frame.key(VK_N, true);
    frame.type_note("只有內文");
    frame.until("saving by itself", || stored() == Some(1));
}

#[test]
fn a_new_password_is_checked_before_anything_is_made() {
    let root = folder("frame-check");
    let frame = Frame::new(&root);
    let snapshot = || root.exists().then(|| originals(&root));
    let before = snapshot();
    for (first, again) in [("short", "short"), (PASSWORD, "correct horse battler")] {
        frame.write(0, first);
        frame.write(1, again);
        frame.focus(frame.control(1));
        frame.key(VK_RETURN, false);
        assert_eq!(showing(), "new");
        assert!(!root.join("data").exists() && !root.join("vault").exists());
        assert!(snapshot() == before);
    }
    frame.picture("8-refused");
    assert!(!root.join("data/vault").exists());
}

/// A vault made without the window, with one note that is backed up.
fn backed_up_by(root: &Path, password: &str, backups: &Path, title: &str) {
    let place = Place::new(root, 256 << 20);
    let (made, _) = place.create(password).unwrap();
    let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    desk.begin(Home::Mine).unwrap();
    let now = Instant::now();
    desk.touched(now);
    desk.save(title, "內容", now).unwrap();
    std::fs::create_dir_all(backups).unwrap();
    desk.back_up_to(&place, backups).unwrap();
    let report = desk.back_up(true).unwrap().run();
    assert!(desk.backed_up(report).is_none());
    // It was in fact made. Only its own folder is listed.
    let page = desk.backup_page(&place);
    assert!(!page.said.iter().any(|(_, bad)| *bad), "{:?}", page.said);
    let day = |row: &&Row| matches!(row.of, Of::Day(_));
    assert_eq!(page.rows.iter().filter(day).count(), 1);
}

/// Puts the password into the form and sends it.
fn answer_password(frame: &Frame) {
    frame.write(0, PASSWORD);
    frame.focus(frame.control(0));
    frame.key(VK_RETURN, false);
}

fn says(words: &str) -> bool {
    told().is_some_and(|told| told.contains(words))
}

const RESCUED: &str = "FastNotes-救援-未驗證";
const NEW_PASSWORD: &str = "another long password";

/// One saved note and a damaged copy of the header. Even that copy must stay as it is.
fn for_rescue(root: &Path) -> zeroize::Zeroizing<String> {
    std::fs::create_dir_all(root.join("out")).unwrap();
    let place = Place::new(&root.join("notes"), 256 << 20);
    let (made, key) = place.create(PASSWORD).unwrap();
    let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
    desk.start_writing(false).unwrap();
    desk.begin(Home::Mine).unwrap();
    let now = Instant::now();
    desk.touched(now);
    desk.save("花園", "種下向日葵", now).unwrap();
    desk.mark(now).unwrap();
    drop(desk);
    std::fs::write(root.join("notes/data/vault/vault.hdr2"), "x").unwrap();
    key
}

/// Keep empty directories too. Compare without printing the contents on failure.
fn originals(folder: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all.extend(originals(&path));
            all.push((path, None));
        } else {
            let bytes = std::fs::read(&path).unwrap();
            all.push((path, Some(bytes)));
        }
    }
    all.sort();
    all
}

fn fill_rescue(frame: &Frame, original: &str, new: &str, again: &str) {
    assert_eq!(showing(), "rescue");
    frame.write(0, original);
    frame.write(1, new);
    frame.write(10, again);
    frame.focus(frame.control(10));
}

fn still_locked(frame: &Frame) {
    assert_eq!(showing(), "password");
    assert!(!key_visible());
    for field in [0, 1, 10, 3] {
        assert!(frame.read(field).is_empty());
    }
    assert!(shown_text().is_empty());
    assert!(!says("種下向日葵"));
}

fn link_data(root: &Path, name: &str) {
    let made = std::process::Command::new("cmd.exe")
        .current_dir(root)
        .args(["/d", "/c", "mklink", "/j", name, "outside"])
        .output()
        .unwrap();
    assert!(made.status.success());
}

#[test]
fn a_data_junction_only_offers_to_close_and_leaves_the_target_alone() {
    check_junction_at_start("frame-data-junction", r"notes\data");
    check_junction_at_start("frame-vault-junction", r"notes\data\vault");
}

fn check_junction_at_start(name: &str, link: &str) {
    let root = folder(name);
    let notes = root.join("notes");
    let outside = root.join("outside");
    std::fs::create_dir_all(root.join(link).parent().unwrap()).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("kept"), "花園").unwrap();
    link_data(&root, link);
    let before = originals(&outside);
    let _frame = Frame::new(&notes);
    assert_eq!(showing(), "failed");
    assert!(
        says("data") && says("vault") && says("連結本身改名") && says("實體資料夾"),
        "{:?}",
        told()
    );
    assert!(!says("損壞") && !says("還原") && !says("救援"));
    assert_eq!(notice_places().unwrap().len(), 2); // Card and Close.
    assert_eq!(rescue_choices(), (false, false));
    restore_out_of(&root);
    rescue_into(&root);
    open_rescued(&root);
    assert_eq!(showing(), "failed");
    assert!(originals(&outside) == before);
}

#[test]
fn a_junction_put_in_place_while_asking_does_not_redirect_the_unlock() {
    check_junction_while_asking("frame-data-junction-late", r"notes\data");
    check_junction_while_asking("frame-vault-junction-late", r"notes\data\vault");
}

fn check_junction_while_asking(name: &str, link: &str) {
    let root = folder(name);
    let notes = root.join("notes");
    let outside = root.join("outside");
    let place = Place::new(&notes, 256 << 20);
    drop(place.create(PASSWORD).unwrap());
    let frame = Frame::new(&notes);
    assert_eq!(showing(), "password");
    std::fs::rename(root.join(link), &outside).unwrap();
    link_data(&root, link);
    let before = originals(&outside);
    answer_password(&frame);
    frame.until_shown("failed");
    assert!(says("連結本身改名") && !says("損壞"), "{:?}", told());
    assert_eq!(notice_places().unwrap().len(), 2);
    assert_eq!(rescue_choices(), (false, false));
    assert!(originals(&outside) == before);
}

#[test]
fn a_readable_header_allows_viewing_even_when_a_change_was_refused() {
    let root = folder("frame-change-readable");
    let frame = begun(&root);
    frame.lock();
    let header = root.join("data/vault/vault.hdr");
    let mut bytes = std::fs::read(&header).unwrap();
    bytes[4..6].copy_from_slice(&[255, 127]);
    std::fs::write(&header, bytes).unwrap();
    let before = originals(&root);
    (0..5).for_each(|_| frame.key(VK_TAB, false));
    frame.key(VK_RETURN, false);
    assert_eq!(showing(), "change");
    frame.write(0, PASSWORD);
    frame.write(1, NEW_PASSWORD);
    frame.write(10, NEW_PASSWORD);
    frame.focus(frame.control(10));
    frame.key(VK_RETURN, false);
    frame.until("refused change", || says("主密碼未更改"));
    assert_eq!(showing(), "change");
    assert!(says("原主密碼") && says("更新程式"), "{:?}", told());
    assert!(!says("無法開啟筆記") && !says("還原") && !says("救援"));
    restore_out_of(&root);
    assert_eq!(showing(), "change");
    assert!(originals(&root) == before);
    // Three fields, Change, Other, then Cancel.
    (0..5).for_each(|_| frame.key(VK_TAB, false));
    frame.key(VK_RETURN, false);
    frame.until_shown("password");
    answer_password(&frame);
    frame.until_shown("notes");
}

#[test]
fn changing_by_key_is_refused_before_writing_if_a_header_is_newer() {
    let root = folder("frame-change-by-key");
    let place = Place::new(&root, 256 << 20);
    let (made, key) = place.create(PASSWORD).unwrap();
    drop(made);
    // Open the form before the header changes, while Jot is still offered.
    let frame = Frame::new(&root);
    let header = root.join("data/vault/vault.hdr");
    let mut bytes = std::fs::read(&header).unwrap();
    bytes[4..6].copy_from_slice(&[255, 127]);
    std::fs::write(&header, bytes).unwrap();
    let before = originals(&root);
    (0..5).for_each(|_| frame.key(VK_TAB, false));
    frame.key(VK_RETURN, false);
    assert_eq!(showing(), "change");
    (0..4).for_each(|_| frame.key(VK_TAB, false));
    frame.key(VK_RETURN, false);
    frame.write(0, &key);
    frame.write(1, NEW_PASSWORD);
    frame.write(10, NEW_PASSWORD);
    frame.focus(frame.control(10));
    frame.key(VK_RETURN, false);
    frame.until("refused change by key", || says("主密碼未更改"));
    assert_eq!(showing(), "change");
    assert!(says("更新程式") && !says("還原") && !says("救援"));
    assert!(originals(&root) == before);
}

#[test]
fn no_readable_header_stops_a_password_change_before_the_first_write() {
    let root = folder("frame-change-none-readable");
    let place = Place::new(&root, 256 << 20);
    let (made, _) = place.create(PASSWORD).unwrap();
    let (layout, _) = made.mine.source();
    drop(made);
    let frame = Frame::new(&root);
    (0..5).for_each(|_| frame.key(VK_TAB, false));
    frame.key(VK_RETURN, false);
    assert_eq!(showing(), "change");
    for path in [
        layout.header.first,
        layout.header.second,
        layout.header.outside,
    ] {
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[4..6].copy_from_slice(&[255, 127]);
        std::fs::write(path, bytes).unwrap();
    }
    let before = originals(&root);
    frame.write(0, PASSWORD);
    frame.write(1, NEW_PASSWORD);
    frame.write(10, NEW_PASSWORD);
    frame.focus(frame.control(10));
    frame.key(VK_RETURN, false);
    frame.until_shown("failed");
    assert!(says("主密碼未更改") && says("更新程式"), "{:?}", told());
    assert!(says("從備份還原") && !says("救援"));
    assert_eq!(notice_places().unwrap().len(), 3);
    assert_eq!(rescue_choices(), (false, false));
    assert!(originals(&root) == before);
}

#[test]
fn a_newer_header_offers_an_update_and_confirmed_restore_but_no_rescue() {
    let root = folder("frame-newer-header");
    let notes = root.join("notes");
    let backups = root.join("backups");
    backed_up_by(&root.join("source"), PASSWORD, &backups, "花園");
    let place = Place::new(&notes, 256 << 20);
    let (made, _) = place.create(PASSWORD).unwrap();
    let (layout, _) = made.mine.source();
    drop(made);
    for path in [
        layout.header.first,
        layout.header.second,
        layout.header.outside,
    ] {
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[4..6].copy_from_slice(&[255, 127]);
        std::fs::write(path, bytes).unwrap();
    }
    let before = originals(&notes);
    let frame = Frame::new(&notes);
    answer_password(&frame);
    frame.until_shown("failed");
    assert!(says("更新程式") && says("標頭也可能損壞"), "{:?}", told());
    assert!(says("保留") && says("從備份還原") && !says("救援"));
    assert_eq!(notice_places().unwrap().len(), 3); // Card, Close and Restore.
    assert_eq!(rescue_choices(), (false, false));
    rescue_into(&root);
    open_rescued(&root);
    assert_eq!(showing(), "failed");
    restore_out_of(&backups);
    frame.until_shown("restore");
    assert!(says("保留"));
    assert!(originals(&notes) == before);
    answer_password(&frame);
    frame.until_shown("notes");
    assert_eq!(frame.read(3), "花園");
}

#[test]
fn rescue_is_offered_even_when_the_notes_cannot_be_opened() {
    let root = folder("frame-rescue-failed");
    let notes = root.join("notes");
    let out = root.join("out");
    std::fs::create_dir_all(&out).unwrap();
    // A restore of an older version was interrupted, and its lock cannot be opened.
    std::fs::create_dir_all(notes.join("restoring")).unwrap();
    std::fs::write(notes.join("restoring/whole"), "before-restore-1").unwrap();
    std::fs::create_dir_all(notes.join("restore.lock")).unwrap();
    let before = originals(&notes);
    let frame = Frame::new(&notes);
    assert_eq!(showing(), "failed");
    assert_eq!(rescue_choices(), (true, true));
    assert!(says("讀寫磁碟失敗"), "{:?}", told());
    frame.picture("rescue-choices");
    // Inaccessible completion record, then an unrelated location. Only
    // the latest selection error accompanies the original failure.
    use std::os::windows::fs::OpenOptionsExt;
    let held = std::fs::File::options()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(out.join("rescue.ok"))
        .unwrap();
    open_rescued(&out);
    frame.until_shown("failed");
    assert!(
        says("讀寫磁碟失敗") && says("無法讀取救援庫"),
        "{:?}",
        told()
    );
    drop(held);
    open_rescued(&notes);
    frame.until_shown("failed");
    assert!(says("讀寫磁碟失敗") && says("位置重疊") && !says("無法讀取救援庫"));
    rescue_into(Path::new(r"\\example.invalid\share"));
    assert_eq!(showing(), "failed");
    assert!(says("讀寫磁碟失敗") && says("這台電腦"), "{:?}", told());
    rescue_into(&out);
    frame.until_shown("rescue");
    fill_rescue(&frame, PASSWORD, NEW_PASSWORD, NEW_PASSWORD);
    frame.press(VK_RETURN, false);
    frame.until_shown("failed");
    assert!(says("讀寫磁碟失敗") && says("鎖定檔"), "{:?}", told());
    assert!(!says("這台電腦"));
    assert!(!out.join(RESCUED).exists());
    rescue_into(&out);
    frame.until_shown("rescue");
    frame.key(VK_ESCAPE, false);
    assert_eq!(showing(), "failed");
    assert_eq!(rescue_choices(), (true, true));
    restore_out_of(&out);
    assert_eq!(showing(), "busy");
    frame.until_shown("failed");
    assert_eq!(rescue_choices(), (true, true));
    assert!(originals(&notes) == before);
}

#[test]
fn a_released_restore_lock_allows_rescue_and_reopening_from_the_failure_notice() {
    let root = folder("frame-rescue-released");
    let _key = for_rescue(&root);
    let (notes, out) = (root.join("notes"), root.join("out"));
    // A restore of this version was interrupted.
    std::fs::create_dir_all(notes.join("restoring")).unwrap();
    std::fs::write(notes.join("restoring/restored"), "before-restore-1\n").unwrap();
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .open(notes.join("restore.lock"))
        .unwrap();
    let before = originals(&notes);
    let failed = || {
        lock.try_lock().unwrap();
        let frame = Frame::new(&notes);
        assert_eq!(showing(), "failed");
        lock.unlock().unwrap();
        frame
    };
    let frame = failed();
    rescue_into(&out);
    frame.until_shown("rescue");
    fill_rescue(&frame, PASSWORD, NEW_PASSWORD, NEW_PASSWORD);
    frame.press(VK_RETURN, false);
    frame.until_shown("rescued");
    assert!(key_visible());
    drop(frame);
    let frame = failed();
    open_rescued(&out.join(RESCUED));
    assert_eq!(showing(), "busy");
    queued_rescue(&frame);
    frame.key(VK_ESCAPE, false);
    frame.until_shown("failed");
    assert_eq!(rescue_choices(), (true, true));
    open_rescued(&out.join(RESCUED));
    assert_eq!(showing(), "busy");
    frame.until_shown("password");
    assert_eq!(rescue_choices(), (false, false));
    assert!(originals(&notes) == before);
}

#[test]
fn cancelling_a_rescue_by_key_masks_the_password_without_resuming_a_restore() {
    let root = folder("frame-rescue-return");
    let (notes, out) = (root.join("notes"), root.join("out"));
    std::fs::create_dir_all(&out).unwrap();
    std::fs::create_dir_all(notes.join("data/vault")).unwrap();
    std::fs::write(notes.join("data/vault/vault.hdr"), "damaged").unwrap();
    let frame = Frame::new(&notes);
    assert_eq!(showing(), "password");
    open_rescued(&out);
    assert_eq!(showing(), "busy");
    frame.until_shown("password");
    assert!(says("請選救援完成"));
    assert_eq!(rescue_choices(), (true, true));
    rescue_into(&out);
    frame.until_shown("rescue");
    for _ in 0..4 {
        frame.key(VK_TAB, false);
    }
    frame.key(VK_RETURN, false);
    // SAFETY: a window of this thread, and no pointers.
    let masked =
        || unsafe { SendMessageW(frame.control(0), EM_GETPASSWORDCHAR, None, None).0 != 0 };
    assert!(!masked());
    fill_rescue(&frame, "half a key", NEW_PASSWORD, NEW_PASSWORD);
    frame.send(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK as usize, 0);
    for field in [0, 1, 10] {
        assert!(frame.read(field).is_empty());
    }
    // A pending restore appeared after the window had been opened.
    std::fs::create_dir_all(notes.join("restoring")).unwrap();
    std::fs::write(notes.join("restoring/restored"), "before-restore-1\n").unwrap();
    let before = originals(&notes);
    frame.key(VK_ESCAPE, false);
    still_locked(&frame);
    assert!(masked());
    assert!(originals(&notes) == before);
}

#[test]
fn a_rescue_can_be_cancelled_and_needs_both_passwords() {
    let root = folder("frame-rescue-form");
    let (notes, out) = (root.join("notes"), root.join("out"));
    let _key = for_rescue(&root);
    let before = originals(&notes);
    let frame = Frame::new(&notes);
    assert_eq!(rescue_choices(), (true, true));
    rescue_into(&out);
    frame.until_shown("rescue");
    assert!(says("未驗證"));
    frame.picture("rescue-form");
    frame.resize(300, 200);
    frame.picture("rescue-small");
    let (wide, high) = frame.inside();
    let (words, needed, around) = gate_places().unwrap();
    assert!(within(around, [0.0, 0.0, wide, high]));
    assert!(words[3] >= needed);
    for (new, again) in [("short", "short"), (NEW_PASSWORD, "different")] {
        fill_rescue(&frame, PASSWORD, new, again);
        frame.press(VK_RETURN, false);
        assert_eq!(showing(), "rescue");
    }
    fill_rescue(&frame, PASSWORD, NEW_PASSWORD, NEW_PASSWORD);
    // From the last field past the primary action and the other way of unlocking.
    for _ in 0..3 {
        frame.key(VK_TAB, false);
    }
    frame.key(VK_RETURN, false);
    still_locked(&frame);
    assert!(originals(&notes) == before);
    assert!(!out.join(RESCUED).exists());

    rescue_into(&out);
    frame.until_shown("rescue");
    fill_rescue(&frame, "wrong original", NEW_PASSWORD, NEW_PASSWORD);
    frame.press(VK_RETURN, false);
    assert_eq!((showing(), settled()), ("busy", Some(false)));
    frame.until_shown("rescue");
    assert!(!key_visible());
    assert!(originals(&notes) == before);
    assert!(!out.join(RESCUED).exists());
}

#[test]
fn after_cancelling_the_form_or_closing_a_busy_rescue_the_original_unlocks() {
    let root = folder("frame-rescue-back");
    let (notes, out) = (root.join("notes"), root.join("out"));
    let _key = for_rescue(&root);
    for busy in [false, true] {
        let before = originals(&notes);
        let frame = Frame::new(&notes);
        rescue_into(&out);
        frame.until_shown("rescue");
        if busy {
            fill_rescue(&frame, "wrong original", NEW_PASSWORD, NEW_PASSWORD);
            frame.press(VK_RETURN, false);
            assert_eq!(showing(), "busy");
            frame.send(WM_CLOSE, 0, 0);
        } else {
            frame.key(VK_ESCAPE, false);
        }
        frame.until_shown("password");
        still_locked(&frame);
        assert!(originals(&notes) == before);
        frame.write(0, PASSWORD);
        frame.focus(frame.control(0));
        frame.key(VK_RETURN, false);
        frame.until_shown("notes");
    }
}

/// Let the worker finish without dispatching its reply (frame::ARRIVED).
fn queued_rescue(frame: &Frame) {
    let reply = arrival_message();
    let start = Instant::now();
    let mut msg = MSG::default();
    // SAFETY: this thread owns the window, and msg outlives the call.
    while !unsafe { PeekMessageW(&mut msg, Some(frame.0), reply, reply, PM_NOREMOVE) }.as_bool() {
        assert!(start.elapsed() < Duration::from_secs(120));
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn escape_wins_even_if_the_error_is_already_waiting_for_the_window() {
    let root = folder("frame-rescue-escape");
    let (notes, out) = (root.join("notes"), root.join("out"));
    let _key = for_rescue(&root);
    let before = originals(&notes);
    let frame = Frame::new(&notes);
    rescue_into(&out);
    frame.until_shown("rescue");
    fill_rescue(&frame, "not the password", NEW_PASSWORD, NEW_PASSWORD);
    frame.press(VK_RETURN, false);
    assert_eq!(showing(), "busy");
    queued_rescue(&frame);
    frame.key(VK_ESCAPE, false);
    still_locked(&frame);
    assert!(says("救援已停止"));
    assert!(says("未建立新庫") && says("另選位置"));
    assert!(!out.join(RESCUED).exists());
    restore_out_of(&out);
    assert_eq!(showing(), "busy");
    frame.until_shown("password");
    assert!(says("找不到可用或更早的備份"));
    rescue_into(&out);
    frame.until_shown("rescue");
    fill_rescue(&frame, PASSWORD, NEW_PASSWORD, NEW_PASSWORD);
    frame.key(VK_RETURN, false);
    frame.until_shown("rescued");
    assert!(originals(&notes) == before);
}

#[test]
fn control_l_clears_the_form_stops_a_worker_and_hides_a_rescued_key() {
    let root = folder("frame-rescue-shortcut");
    let (notes, out) = (root.join("notes"), root.join("out"));
    let _key = for_rescue(&root);
    let before = originals(&notes);
    let frame = Frame::new(&notes);
    rescue_into(&out);
    frame.until_shown("rescue");
    fill_rescue(&frame, PASSWORD, NEW_PASSWORD, NEW_PASSWORD);
    frame.key(VK_L, true);
    assert_eq!(showing(), "rescue");
    for field in [0, 1, 10] {
        assert!(frame.read(field).is_empty());
    }
    fill_rescue(&frame, "wrong original", NEW_PASSWORD, NEW_PASSWORD);
    frame.press(VK_RETURN, false);
    assert_eq!(showing(), "busy");
    frame.key(VK_L, true);
    frame.until_shown("password");
    still_locked(&frame);
    rescue_into(&out);
    frame.until_shown("rescue");
    fill_rescue(&frame, PASSWORD, NEW_PASSWORD, NEW_PASSWORD);
    frame.key(VK_RETURN, false);
    frame.until_shown("rescued");
    assert!(key_visible());
    frame.lock();
    still_locked(&frame);
    assert!(says("不再顯示"));
    assert!(originals(&notes) == before);
}

#[test]
fn locking_just_as_rescue_finishes_explains_how_to_get_another_key() {
    let root = folder("frame-rescue-late");
    let (notes, out) = (root.join("notes"), root.join("out"));
    let _key = for_rescue(&root);
    let frame = Frame::new(&notes);
    rescue_into(&out);
    frame.until_shown("rescue");
    fill_rescue(&frame, PASSWORD, NEW_PASSWORD, NEW_PASSWORD);
    frame.press(VK_RETURN, false);
    queued_rescue(&frame);
    frame.send(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK as usize, 0);
    frame.until_shown("password");
    still_locked(&frame);
    assert!(says("不再顯示") && says("另選位置"));
    answer_password(&frame);
    frame.until_shown("password");
    still_locked(&frame);
    assert!(says("密碼不對") && says("不再顯示") && says("另選位置"));
    for other in ["recovery", "password"] {
        frame.focus(frame.control(0));
        for _ in 0..3 {
            frame.key(VK_TAB, false);
        }
        frame.key(VK_RETURN, false);
        assert_eq!(showing(), other);
        assert!(!key_visible() && says("不再顯示") && says("另選位置"));
    }
    frame.write(0, NEW_PASSWORD);
    frame.focus(frame.control(0));
    frame.key(VK_RETURN, false);
    frame.until_shown("notes");
    frame.lock();
    still_locked(&frame);
    assert!(!says("不再顯示"));
}

#[test]
fn a_rescue_needs_the_new_password_and_stays_unverified_after_reopening() {
    let root = folder("frame-rescue-open");
    let (notes, out) = (root.join("notes"), root.join("out"));
    let _key = for_rescue(&root);
    let before = originals(&notes);
    let frame = Frame::new(&notes);
    rescue_into(&out);
    frame.until_shown("rescue");
    fill_rescue(&frame, PASSWORD, NEW_PASSWORD, NEW_PASSWORD);
    frame.press(VK_RETURN, false);
    assert_eq!((showing(), settled()), ("busy", Some(false)));
    frame.until_shown("rescued");
    assert!(key_visible());
    assert!(says(RESCUED) && says("復原金鑰") && says("缺"));
    let asked = answer_dialog("FastNotes", IDNO);
    frame.send(WM_CLOSE, 0, 0);
    assert!(asked.join().unwrap());
    assert!(key_visible());
    restore_out_of(&out);
    assert_eq!(showing(), "rescued");
    // A held Enter from the form must not dismiss the key.
    frame.key(VK_RETURN, false);
    assert_eq!(showing(), "rescued");
    frame.key(VK_TAB, false);
    frame.key(VK_RETURN, false);
    still_locked(&frame);
    assert_eq!(rescue_choices(), (false, false));
    restore_out_of(&out);
    rescue_into(&out);
    assert_eq!(showing(), "password");
    frame.write(0, PASSWORD);
    frame.focus(frame.control(0));
    frame.press(VK_RETURN, false);
    assert_eq!(showing(), "busy");
    frame.until_shown("password");
    let read = |frame: &Frame| {
        frame.write(0, NEW_PASSWORD);
        frame.focus(frame.control(0));
        frame.key(VK_RETURN, false);
        frame.until_shown("notes");
        assert!(says("未驗證"));
        frame.key(VK_F, true);
        frame.write(2, "向日葵");
        frame.key(VK_RETURN, false);
        assert_eq!(frame.read(3), "花園");
        assert_eq!(shown_text(), "種下向日葵");
        assert!(says("未驗證"));
    };
    read(&frame);
    frame.lock();
    still_locked(&frame);
    drop(frame);

    let frame = Frame::new(&notes);
    assert_eq!(showing(), "password");
    assert_eq!(rescue_choices(), (true, true));
    open_rescued(&out.join(RESCUED));
    frame.until_shown("password");
    assert_eq!(rescue_choices(), (false, false));
    read(&frame);
    drop(frame);

    let empty = root.join("empty");
    let frame = Frame::new(&empty);
    assert_eq!(showing(), "new");
    assert_eq!(rescue_choices(), (false, true));
    open_rescued(&out.join(RESCUED));
    frame.until_shown("password");
    read(&frame);
    // The backup contains the warning too, independently of the rescue
    // folder and its completion marker.
    let backups = root.join("backups");
    std::fs::create_dir(&backups).unwrap();
    frame.key(VK_5, true);
    back_up_into(&backups);
    frame.until("a backup of the rescue", || {
        backing().is_some_and(|page| page.rows.iter().any(|row| matches!(row.of, Of::Day(_))))
    });
    drop(frame);
    assert!(!empty.join("data").exists());

    let restored = root.join("restored");
    let frame = Frame::new(&restored);
    restore_out_of(&backups);
    frame.until_shown("restore");
    read(&frame);
    drop(frame);
    let frame = Frame::new(&restored);
    assert_eq!(showing(), "password");
    read(&frame);
    drop(frame);

    // A damaged rescue cannot itself offer either operation on the original.
    let live = out.join(RESCUED).join("vault/live");
    std::fs::rename(live, out.join("aside")).unwrap();
    let frame = Frame::new(&notes);
    open_rescued(&out.join(RESCUED));
    frame.until_shown("password");
    frame.write(0, NEW_PASSWORD);
    frame.focus(frame.control(0));
    frame.key(VK_RETURN, false);
    frame.until_shown("failed");
    assert!(says("救援庫") && says("重新啟動"));
    assert!(!says("救援到新庫") && !says("從備份還原"));
    assert_eq!(rescue_choices(), (false, false));
    drop(frame);
    assert!(originals(&notes) == before);
}

#[test]
fn a_lock_during_rescue_and_sleep_after_it_leave_no_key_or_notes_on_screen() {
    let root = folder("frame-rescue-lock");
    let (notes, out) = (root.join("notes"), root.join("out"));
    let key = for_rescue(&root);
    let before = originals(&notes);
    let frame = Frame::new(&notes);
    rescue_into(&out);
    frame.until_shown("rescue");
    fill_rescue(&frame, PASSWORD, NEW_PASSWORD, NEW_PASSWORD);
    answered_and_locked(&frame, 10);
    still_locked(&frame);
    drop(frame);

    let frame = Frame::new(&notes);
    let other = root.join("another");
    std::fs::create_dir_all(&other).unwrap();
    rescue_into(&other);
    frame.until_shown("rescue");
    // From the first field to the button for the original recovery key.
    for _ in 0..4 {
        frame.key(VK_TAB, false);
    }
    frame.key(VK_RETURN, false);
    fill_rescue(&frame, &key, NEW_PASSWORD, NEW_PASSWORD);
    frame.key(VK_RETURN, false);
    frame.until_shown("rescued");
    assert!(key_visible());
    frame.send(WM_POWERBROADCAST, PBT_APMSUSPEND as usize, 0);
    still_locked(&frame);
    assert!(says("不再顯示") && says("另選位置"));
    drop(frame);
    assert!(originals(&notes) == before);
}

#[test]
fn locking_with_a_note_that_is_not_stored_stops_the_backup() {
    let root = folder("frame-stop");
    let backups = root.join("備份");
    std::fs::create_dir_all(&backups).unwrap();
    let frame = begun(&root.join("notes"));
    back_up_into(&backups);
    frame.key(VK_N, true);
    // Longer than a title may be, which typing does not allow.
    frame.write(3, &"長".repeat(400));
    frame.type_note("還沒存檔的內容");
    let stop = backup_stop().unwrap();
    assert!(!stop.load(Ordering::Relaxed));
    frame.key(VK_L, true);
    assert_eq!(showing(), "password");
    assert!(stop.load(Ordering::Relaxed));
}

#[test]
fn another_persons_newer_backup_is_passed_over_after_being_shown() {
    let root = folder("frame-shared");
    let backups = root.join("備份");
    backed_up_by(&root.join("mine"), PASSWORD, &backups, "我的");
    std::thread::sleep(Duration::from_millis(5));
    let other = "another long password";
    backed_up_by(&root.join("theirs"), other, &backups, "別人的");

    let frame = Frame::new(&root.join("new"));
    restore_out_of(&backups);
    frame.until_shown("restore");
    answer_password(&frame);
    frame.until("the other one is shown", || says("不只一個人的備份"));
    assert_eq!(showing(), "restore");
    frame.picture("77-switched");
    assert!(!root.join("new/vault").exists());
    answer_password(&frame);
    frame.until_shown("notes");
    assert_eq!(frame.read(3), "我的");
}

/// A vault with a backup, and two jottings of which one is too long to be taken along
/// by a restore and the other cannot be opened.
fn with_bad_jottings(root: &Path) {
    backed_up_by(
        &root.join("notes"),
        PASSWORD,
        &root.join("備份"),
        "週會紀錄",
    );
    let inbox = root.join("notes/data/vault/inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("00.fni"), vec![0; MAX_FILE + 1]).unwrap();
    std::fs::write(inbox.join("01.fni"), [1]).unwrap();
}

const LEFT: &str = "還原時有內容沒有帶過來";

/// Reads the notice about a restore and goes on.
fn understood(frame: &Frame) {
    assert_eq!(showing(), "left");
    assert!(says(LEFT) && says("知道了"), "{:?}", told());
    frame.key(VK_RETURN, false);
    frame.until_shown("notes");
}

#[test]
fn what_a_restore_left_is_told_until_it_is_dismissed() {
    let root = folder("frame-told");
    with_bad_jottings(&root);
    let frame = Frame::new(&root.join("notes"));
    restore_out_of(&root.join("備份"));
    frame.until_shown("restore");
    answer_password(&frame);
    frame.until_shown("left");
    assert!(says("1 則鎖定時記下的內容沒有帶過來"), "{:?}", told());
    frame.picture("76-left");
    // Locking on it dismisses nothing.
    frame.send(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK as usize, 0);
    assert_eq!(showing(), "password");
    assert!(!says("鎖定時記下的內容沒有帶過來"), "{:?}", told());
    answer_password(&frame);
    frame.until_shown("left");
    assert!(says("1 則鎖定時記下的內容沒有帶過來"), "{:?}", told());
    understood(&frame);
    // What the jottings left is in the line under the title as before.
    assert!(!says("鎖定時記下的內容沒有帶過來"), "{:?}", told());
    assert!(says("有 1 則解不開"), "{:?}", told());

    frame.key(VK_N, true);
    frame.write(3, &"長".repeat(400));
    frame.type_note("還沒存檔的內容");
    frame.key(VK_L, true);
    assert_eq!(showing(), "password");
    // One more while it is locked.
    std::fs::write(root.join("notes/data/vault/inbox/02.fni"), [2]).unwrap();
    answer_password(&frame);
    frame.until_shown("notes");
    // What went wrong with saving is in the line until the note is stored.
    frame.write(3, "短標題");
    frame.key(VK_S, true);
    assert!(says("有 2 則解不開"), "{:?}", told());
    // With nothing left to store, locking lets go of the notes.
    frame.key(VK_L, true);
    assert_eq!(showing(), "password");
    answer_password(&frame);
    frame.until_shown("notes");
    assert!(says("有 2 則解不開"), "{:?}", told());
    drop(frame);
    // It does not come back.
    let _frame = unlocked(&root.join("notes"));
    assert!(!says(LEFT), "{:?}", told());
}

#[test]
fn what_is_jotted_down_after_restoring_another_vault_is_for_that_one() {
    let root = folder("frame-told-other");
    let notes = root.join("notes");
    backed_up_by(
        &root.join("other"),
        PASSWORD,
        &root.join("備份"),
        "週會紀錄",
    );
    // The vault here has been open, so the window has the key to jot down with.
    let frame = begun(&notes);
    frame.lock();
    let inbox = notes.join("data/vault/inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("00.fni"), vec![0; MAX_FILE + 1]).unwrap();
    restore_out_of(&root.join("備份"));
    frame.until_shown("restore");
    answer_password(&frame);
    frame.until_shown("left");
    frame.send(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK as usize, 0);
    frame.to_jot();
    frame.write(11, "記一下");
    frame.focus(frame.control(11));
    frame.key(VK_RETURN, false);
    assert!(says("已經記下"), "{:?}", told());
    answer_password(&frame);
    frame.until_shown("left");
    understood(&frame);
    assert_eq!(stored(), Some(2), "{:?}", told());
    let bad = notes.join("data/vault/inbox/bad");
    assert!(std::fs::read_dir(bad).map_or(true, |mut all| all.next().is_none()));
}

#[test]
fn what_was_done_is_still_said_if_the_notice_is_locked_away() {
    let root = folder("frame-told-change");
    let frame = begun(&root);
    frame.lock();
    let record = root.join("data/restored");
    std::fs::write(record, "before-restore-1\njots 1\n").unwrap();
    (0..5).for_each(|_| frame.key(VK_TAB, false));
    frame.key(VK_RETURN, false);
    assert_eq!(showing(), "change");
    frame.write(0, PASSWORD);
    frame.write(1, "another long password");
    frame.write(10, "another long password");
    frame.focus(frame.control(10));
    frame.key(VK_RETURN, false);
    frame.until_shown("left");
    frame.send(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK as usize, 0);
    assert_eq!(showing(), "password");
    assert!(says("主密碼已更改。"), "{:?}", told());
}

#[test]
fn a_restore_whose_notes_do_not_open_is_still_told_of() {
    let root = folder("frame-unopened");
    with_bad_jottings(&root);
    let frame = Frame::new(&root.join("notes"));
    restore_out_of(&root.join("備份"));
    frame.until_shown("restore");
    refuse_next_opening();
    answer_password(&frame);
    frame.until_shown("password");
    for words in [
        "已還原",
        "before-restore-",
        "1 則鎖定時記下的內容沒有帶過來",
        "筆記沒有打開：",
    ] {
        assert!(says(words), "{words}: {:?}", told());
    }
    frame.picture("78-restored-but-shut");
    answer_password(&frame);
    frame.until_shown("left");
    assert!(says("1 則鎖定時記下的內容沒有帶過來"), "{:?}", told());
    understood(&frame);
    assert_eq!(frame.read(3), "週會紀錄");
    frame.key(VK_L, true);
    answer_password(&frame);
    frame.until_shown("notes");
}

/// Takes the files away from all backups below this folder.
fn remove_pools(backups: &Path) {
    for entry in std::fs::read_dir(backups).unwrap() {
        let _ = std::fs::remove_dir_all(entry.unwrap().path().join("pool"));
    }
}

/// Sends the form, and has the computer locked before the thread is done.
fn answered_and_locked(frame: &Frame, field: usize) {
    frame.focus(frame.control(field));
    frame.press(VK_RETURN, false);
    assert_eq!(showing(), "busy");
    // SAFETY: a window of this thread, and no pointers.
    unsafe {
        let locked = Some(WPARAM(WTS_SESSION_LOCK as usize));
        SendMessageW(frame.0, WM_WTSSESSION_CHANGE, locked, Some(LPARAM(0)));
    }
    frame.until("done", || showing() != "busy");
}

#[test]
fn a_lock_while_restoring_still_tells_of_what_was_left() {
    let root = folder("frame-restore-late");
    with_bad_jottings(&root);
    let frame = Frame::new(&root.join("notes"));
    restore_out_of(&root.join("備份"));
    frame.until_shown("restore");
    frame.write(0, PASSWORD);
    answered_and_locked(&frame, 0);
    // No notice holds the notes open.
    assert_eq!(showing(), "password");
    for words in [
        "已還原",
        "before-restore-",
        "1 則鎖定時記下的內容沒有帶過來",
    ] {
        assert!(says(words), "{words}: {:?}", told());
    }
    answer_password(&frame);
    frame.until_shown("left");
    assert!(says("1 則鎖定時記下的內容沒有帶過來"), "{:?}", told());
}

#[test]
fn a_lock_while_changing_the_password_still_tells_of_it() {
    let root = folder("frame-change-late");
    let frame = begun(&root);
    frame.lock();
    (0..5).for_each(|_| frame.key(VK_TAB, false));
    frame.key(VK_RETURN, false);
    assert_eq!(showing(), "change");
    assert!(
        says("短密碼") && says("復原金鑰不變") && says("當時的主密碼"),
        "{:?}",
        told()
    );
    frame.write(0, PASSWORD);
    frame.write(1, "another long password");
    frame.write(10, "another long password");
    answered_and_locked(&frame, 10);
    assert_eq!(showing(), "password");
    assert!(says("主密碼已更改"), "{:?}", told());
}

#[test]
fn a_change_of_the_password_is_told_of_before_an_older_vault_is_gone_on_with() {
    let root = folder("frame-change-older");
    let frame = begun(&root);
    frame.lock();
    let (vault, before) = (root.join("data/vault"), root.join("before"));
    copy(&vault, &before);
    answer_password(&frame);
    frame.until_shown("notes");
    frame.key(VK_N, true);
    frame.write(3, "週會紀錄");
    frame.type_note("討論新版時程");
    frame.key(VK_S, true);
    frame.lock();
    // The vault as it was, beside what is known of it outside.
    std::fs::remove_dir_all(&vault).unwrap();
    copy(&before, &vault);
    (0..5).for_each(|_| frame.key(VK_TAB, false));
    frame.key(VK_RETURN, false);
    assert_eq!(showing(), "change");
    frame.write(0, PASSWORD);
    frame.write(1, "another long password");
    frame.write(10, "another long password");
    frame.focus(frame.control(10));
    frame.key(VK_RETURN, false);
    frame.until_shown("older");
    assert!(says("主密碼已更改。"), "{:?}", told());
    assert!(says("依設定嘗試備份") && says("保留舊備份"), "{:?}", told());
    assert!(!says("不會更動任何檔案"));
    // SAFETY: a window of this thread.
    unsafe { SetWindowPos(frame.0, None, 0, 0, 624, 440, SWP_NOMOVE | SWP_NOZORDER) }.unwrap();
    frame.picture("5-change-older");
    frame.resize(300, 200);
    let (wide, high) = frame.inside();
    // The notice uses logical units, while the client area is in physical pixels.
    // SAFETY: a window of this thread.
    let scale = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(frame.0) } as f32 / 96.;
    assert!(scale > 0.);
    let bounds = [0., 0., wide / scale, high / scale];
    for area in notice_places().unwrap() {
        assert!(within(area, bounds), "{area:?} in {bounds:?}");
    }
}

/// Copies a folder with all that is in it.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

#[test]
fn a_restore_that_fails_after_ending_an_earlier_one_tells_of_both() {
    let root = folder("frame-ended");
    let backups = root.join("備份");
    let notes = root.join("notes");
    backed_up_by(&notes, PASSWORD, &backups, "週會紀錄");
    let frame = Frame::new(&notes);
    // A restore stopped since the window was opened, with a jotting left behind.
    std::fs::create_dir_all(notes.join("restoring")).unwrap();
    copy(&notes.join("data"), &notes.join("restoring"));
    std::fs::write(
        notes.join("restoring/restored"),
        "before-restore-1\njots 1\n",
    )
    .unwrap();
    restore_out_of(&backups);
    frame.until_shown("restore");
    remove_pools(&backups);
    answer_password(&frame);
    frame.until("refused", || showing() != "busy");
    assert_eq!(showing(), "restore");
    for words in ["上次的還原中途停了", "1 則鎖定時記下的內容沒有帶過來"] {
        assert!(says(words), "{words}: {:?}", told());
    }
    // The notes are still to be had, and it is told there.
    (0..4).for_each(|_| frame.key(VK_TAB, false));
    frame.key(VK_RETURN, false);
    assert_eq!(showing(), "password");
    answer_password(&frame);
    frame.until_shown("left");
    assert!(says("1 則鎖定時記下的內容沒有帶過來"), "{:?}", told());
}

/// Notes that an older version was restoring when it stopped, all of its moves made: what
/// was here is in `before-restore-1`.
fn cut_short_by_an_older_version(root: &Path) {
    for (at, title) in [
        (root.join("before-restore-1"), "原來的"),
        (root.into(), "週會紀錄"),
    ] {
        let place = Place::of(&at, 256 << 20);
        let (made, _) = place.create(PASSWORD).unwrap();
        let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
        desk.start_writing(false).unwrap();
        desk.begin(Home::Mine).unwrap();
        let now = Instant::now();
        desk.touched(now);
        desk.save(title, "內容", now).unwrap();
    }
    std::fs::create_dir_all(root.join("restoring")).unwrap();
    std::fs::write(root.join("restoring/whole"), "before-restore-1").unwrap();
}

#[test]
fn an_empty_new_location_never_opens_the_creation_form_over_an_old_vault() {
    let root = folder("frame-empty-destination");
    let old = Place::of(&root, 256 << 20);
    drop(old.create(PASSWORD).unwrap());
    std::fs::create_dir_all(root.join("data/vault")).unwrap();
    std::fs::write(root.join("data/vault/vault.lock"), []).unwrap();
    let header = std::fs::read(root.join("vault/vault.hdr")).unwrap();
    for _ in 0..2 {
        let frame = unlocked(&root);
        assert_eq!(showing(), "notes");
        assert_eq!(
            std::fs::read(root.join("data/vault/vault.hdr")).unwrap(),
            header
        );
        drop(frame);
    }
}

#[test]
fn a_restore_that_was_cut_short_is_told_of_once_it_is_done() {
    let root = folder("frame-settled");
    cut_short_by_an_older_version(&root);
    let frame = Frame::new(&root);
    assert_eq!(showing(), "password");
    assert!(says("上次的還原中途停了，現在已經完成。"), "{:?}", told());
    assert!(says("請保留整個 before-restore-1"), "{:?}", told());
    frame.picture("79-settled");
    drop(frame);
    let frame = Frame::new(&root);
    assert!(!says("上次的還原"), "{:?}", told());
    answer_password(&frame);
    frame.until_shown("left");
    understood(&frame);
    assert_eq!(frame.read(3), "週會紀錄");
    drop(frame);
    let _frame = unlocked(&root);
    assert!(!says(LEFT), "{:?}", told());
}

#[test]
fn a_restore_says_on_the_smallest_window_that_there_may_be_newer_backups() {
    let root = folder("frame-not-all");
    let backups = root.join("備份");
    backed_up_by(&root.join("notes"), PASSWORD, &backups, "週會紀錄");
    // More folders than are looked through.
    for number in 0..=200 {
        std::fs::create_dir_all(backups.join(format!("其他 {number}"))).unwrap();
    }
    let frame = Frame::new(&root.join("new"));
    restore_out_of(&backups);
    frame.until_shown("restore");
    assert!(says("沒有全部找完，可能有更新的備份"), "{:?}", told());
    frame.resize(300, 200);
    let (wide, high) = frame.inside();
    let (words, needed, around) = gate_places().unwrap();
    assert!(within(around, [0.0, 0.0, wide, high]), "{around:?} {high}");
    frame.picture("77-not-all-least");
    assert!(words[3] >= needed, "{words:?} {needed}");
}

#[test]
fn the_overview_names_a_folder_only_if_there_are_files_to_keep() {
    let root = folder("frame-overview");
    drop(begun(&root));
    let name = "before-restore-12345678901234567890";
    for old in [false, true] {
        let sections = if old { 1 } else { 8 };
        let mut record = format!("{name}\n");
        if old {
            let folder = root.join(name).join("vault");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("vault.hdr"), [1]).unwrap();
            for word in ["old", "newer", "missing"] {
                for i in 0..50 {
                    record += &format!("{word} {}{i:02}\n", "W".repeat(62));
                }
            }
        } else {
            // Four short notices fit on some Windows fonts. Use all eight
            // allowed sections without introducing any files to keep.
            record += &"missing\n".repeat(50);
            record = record.repeat(sections);
        }
        let mark = root.join("data/restored");
        std::fs::write(&mark, record).unwrap();
        let frame = Frame::new(&root);
        frame.resize(300, 200);
        let (w, h) = frame.inside();
        answer_password(&frame);
        frame.until_shown("left");
        assert!(says("第 1／"), "{:?}", told());
        assert_eq!(says("before-restore-"), old);
        let mut seen = String::new();
        // The overview and up to eight sentences for each missing-only section.
        for _ in 0..=8 * 8 {
            let words = told().unwrap();
            assert_eq!(showing(), "left");
            assert!(mark.is_file());
            for place in notice_places().unwrap() {
                assert!(within(place, [0., 0., w, h]), "{words}");
            }
            seen.push_str(&words);
            frame.key(VK_NEXT, false);
            if told().unwrap() == words {
                break;
            }
        }
        assert_eq!(seen.matches("另外還有 47 個團隊空間").count(), sections);
        assert_eq!(seen.matches("到「共用」頁").count(), sections);
        assert_eq!(seen.contains(name), old);
        assert_eq!(seen.contains(&format!("{}02", "W".repeat(62))), old);
        assert!(!seen.contains(&format!("{}03", "W".repeat(62))));
        understood(&frame);
        assert!(!mark.exists());
    }
}

#[test]
fn a_long_warning_is_all_there_on_the_smallest_window() {
    let root = folder("frame-tall");
    drop(begun(&root));
    // A restore of this version that stopped between its two renames, with old team data
    // and a jotting that did not come along.
    std::fs::rename(root.join("data"), root.join("restoring")).unwrap();
    std::fs::create_dir_all(root.join("before-restore-1/vault/live")).unwrap();
    std::fs::write(root.join("before-restore-1/vault/vault.hdr"), [1]).unwrap();
    let mut record = String::from("before-restore-1\njots 1\n");
    for letter in ["a", "b", "c", "d"] {
        record += &format!("old {}\n", letter.repeat(32));
    }
    std::fs::write(root.join("restoring/restored"), &record).unwrap();
    let frame = Frame::new(&root);
    assert_eq!(showing(), "password");
    assert!(says("請保留整個 before-restore-1"), "{:?}", told());
    frame.resize(300, 200);
    let (wide, high) = frame.inside();
    let (words, needed, around) = gate_places().unwrap();
    assert!(within(around, [0.0, 0.0, wide, high]), "{around:?} {high}");
    eprintln!("gate {words:?} {needed} {around:?} {wide} {high}");
    frame.picture("80-long-gate-least");
    assert!(words[3] >= needed, "{words:?} {needed}");

    // Things that the line under the title tells of.
    let unknown = root.join("data/spaces").join("d".repeat(32));
    std::fs::create_dir_all(&unknown).unwrap();
    std::fs::write(unknown.join("vault.hdr"), [1]).unwrap();
    let inbox = root.join("data/vault/inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("00.fni"), vec![0; MAX_FILE + 1]).unwrap();
    std::fs::write(inbox.join("01.fni"), [1]).unwrap();

    // The notice fits too, with as much of it as there is room for, even for the longest
    // words of a restore: something of every kind.
    let mut record = String::from("before-restore-1\njots 1\njots-unread\nspaces-unread\n");
    for (word, letter) in [("old", "a"), ("newer", "b"), ("missing", "c")] {
        for number in 1..=4 {
            record += &format!("{word} {}{number}\n", letter.repeat(31));
        }
    }
    std::fs::write(root.join("data/restored"), record).unwrap();
    answer_password(&frame);
    frame.until_shown("left");
    let places = notice_places().unwrap();
    assert_eq!(places.len(), 4);
    for place in &places {
        assert!(within(*place, [0.0, 0.0, wide, high]), "{places:?} {high}");
    }
    assert!(
        places[1..].iter().all(|p| within(*p, places[0])),
        "{places:?}"
    );
    assert!(says("before-restore-"), "{:?}", told());
    frame.picture("80-long-notice-least");
    // The password form was submitted with Enter. An auto-repeat of that
    // same press must not acknowledge anything, even after the window changes.
    for hwnd in [frame.control(0), frame.0] {
        dispatch(&MSG {
            hwnd,
            message: WM_KEYDOWN,
            wParam: WPARAM(usize::from(VK_RETURN.0)),
            lParam: LPARAM(1 << 30),
            ..Default::default()
        });
        assert_eq!(showing(), "left");
        assert!(root.join("data/restored").is_file());
    }
    // A high-resolution wheel emits many messages for one notch.
    let wheel = |delta: i16| frame.send(WM_MOUSEWHEEL, usize::from(delta as u16) << 16, 0);
    for _ in 0..9 {
        wheel(-12);
        assert!(says("第 1／"), "{:?}", told());
    }
    wheel(0);
    wheel(-12);
    assert!(says("第 2／"));
    wheel(-180);
    assert!(says("第 3／"));
    wheel(-60);
    assert!(says("第 4／"));
    wheel(-90);
    wheel(60);
    wheel(60);
    assert!(says("第 3／"));
    wheel(240);
    assert!(says("第 1／"));
    wheel(-90);
    frame.key(VK_NEXT, false);
    wheel(-30);
    assert!(says("第 2／"));
    frame.key(VK_PRIOR, false);
    wheel(-90);
    assert!(says("第 1／"));
    assert!(root.join("data/restored").is_file());
    // Operate the two page buttons with part of a notch left over.
    frame.key(VK_TAB, false);
    frame.key(VK_TAB, false);
    frame.key(VK_RETURN, false);
    assert_eq!(showing(), "left");
    wheel(-30);
    assert!(says("第 2／"));
    frame.key(VK_TAB, false);
    frame.key(VK_TAB, false);
    frame.key(VK_RETURN, false);
    assert_eq!(showing(), "left");
    assert!(says("第 1／"));
    // Keep the keyboard focus on the previous-page button through the resize.
    // All details remain reachable without resizing or acknowledging anything.
    let mut seen = String::new();
    for _ in 0..32 {
        let previous = told().unwrap();
        frame.key(VK_NEXT, false);
        let words = told().unwrap();
        assert_eq!(showing(), "left");
        assert!(root.join("data/restored").is_file());
        if previous == words {
            break;
        }
        for place in notice_places().unwrap() {
            assert!(within(place, [0.0, 0.0, wide, high]), "{words}");
        }
        seen.push_str(&words);
    }
    for letter in ["a", "b", "c"] {
        assert!(seen.contains(&letter.repeat(31)), "{seen}");
    }
    assert!(seen.contains("請保留整個 before-restore-1") && seen.contains("有 1 則"));
    frame.picture("80-long-notice-page");
    frame.key(VK_PRIOR, false);
    assert!(!says("請保留整個 before-restore-1"));
    wheel(-90);
    // With room again all of it is there. The screen of the check on Windows is small.
    frame.resize(1000, 720);
    assert_eq!(notice_places().unwrap().len(), 2);
    assert!(says("請保留整個 before-restore-1"), "{:?}", told());
    frame.held(VK_RETURN);
    assert_eq!(showing(), "left");
    assert!(root.join("data/restored").is_file());
    frame.picture("80-long-notice");
    frame.resize(300, 200);
    wheel(-30);
    assert!(says("第 1／"));
    // The page button disappeared. A fresh Tab starts on the previous-page
    // button, and another one gives keyboard focus to the next-page button.
    frame.key(VK_TAB, false);
    frame.key(VK_RETURN, false);
    assert!(says("第 1／"), "{:?}", told());
    frame.key(VK_TAB, false);
    let [x, y, w, h] = notice_places().unwrap()[3];
    // SAFETY: a window of this thread.
    let scale = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(frame.0) } as f32 / 96.;
    let p = ((x + w / 2.) * scale) as isize | ((((y + h / 2.) * scale) as isize) << 16);
    frame.send(WM_LBUTTONDOWN, 1, p);
    frame.send(WM_LBUTTONUP, 0, p);
    assert!(says("第 2／"), "{:?}", told());
    frame.resize(1000, 720);
    assert_eq!(notice_places().unwrap().len(), 2);
    frame.resize(300, 200);
    assert_eq!(frame.inside(), (wide, high));
    assert_eq!(notice_places().unwrap().len(), 4);
    // The focused button was clicked and then disappeared. No Tab is needed.
    understood(&frame);

    for open in [false, true] {
        if open {
            frame.key(VK_N, true);
        }
        assert!(says("找不到金鑰"), "{:?}", told());
        let (at, needed, page) = told_box().unwrap();
        eprintln!("work {open} {at:?} {needed} {page:?}");
        frame.picture(if open {
            "82-long-warning-note"
        } else {
            "81-long-warning-none"
        });
        assert!(needed > 40.0, "{needed}");
        assert!(at[3] >= needed, "{at:?} {needed}");
        assert!(within(at, [0.0, 0.0, wide, high]), "{at:?}");
        if open {
            assert!(page[1] >= at[1] + at[3], "{at:?} {page:?}");
            assert!(page[3] >= 100.0, "{page:?}");
        }
    }
}

impl Frame {
    /// A key that is held down long enough to repeat.
    fn held(&self, key: VIRTUAL_KEY) {
        // SAFETY: the message goes by the way of the message loop.
        unsafe {
            let focus = GetFocus();
            let hwnd = if focus.is_invalid() { self.0 } else { focus };
            dispatch(&MSG {
                hwnd,
                message: WM_KEYDOWN,
                wParam: WPARAM(usize::from(key.0)),
                lParam: LPARAM(1 << 30),
                ..Default::default()
            });
        }
        self.run();
    }

    /// The width and height of the inside of the window.
    fn inside(&self) -> (f32, f32) {
        let mut rect = RECT::default();
        // SAFETY: a window of this thread, and the rectangle outlives the call.
        unsafe { GetClientRect(self.0, &mut rect).unwrap() };
        (rect.right as f32, rect.bottom as f32)
    }

    fn resize(&self, width: i32, height: i32) {
        // SAFETY: a window of this thread.
        unsafe { SetWindowPos(self.0, None, 0, 0, width, height, SWP_NOZORDER).unwrap() };
        self.run();
    }

    fn send(&self, message: u32, w: usize, l: isize) {
        // SAFETY: a window of this thread, and none of these messages takes a pointer.
        unsafe { SendMessageW(self.0, message, Some(WPARAM(w)), Some(LPARAM(l))) };
        self.run();
    }

    fn lock(&self) {
        self.key(VK_L, true);
        assert_eq!(showing(), "password");
    }

    /// From the locked screen to the line where something is jotted down.
    fn to_jot(&self) {
        for _ in 0..4 {
            self.key(VK_TAB, false);
        }
        self.key(VK_RETURN, false);
        assert_eq!(showing(), "jot");
    }

    fn note(&self, text: &str) {
        self.key(VK_N, true);
        self.type_note(text);
        self.key(VK_S, true);
    }
}

fn shown_text() -> String {
    with_view(|v| v.editor.text().to_string()).unwrap()
}

#[test]
fn a_key_that_is_held_down_does_nothing_outside_text() {
    let root = folder("frame-held");
    let frame = begun(&root);
    frame.note("甲");
    frame.note("乙");
    frame.key(VK_2, true);
    frame.held(VK_DELETE);
    assert_eq!(stored(), Some(2));
    frame.key(VK_DELETE, false);
    assert_eq!(stored(), Some(1));
}

#[test]
fn ctrl_i_does_not_put_a_tab_in_place_of_the_selection() {
    let root = folder("frame-tab");
    let frame = begun(&root);
    frame.note("內容");
    frame.focus(frame.control(4));
    frame.key(VK_A, true);
    let mut keys = [0u8; 256];
    keys[usize::from(VK_CONTROL.0)] = 0x80;
    // SAFETY: the array outlives the call; the message takes no pointer.
    unsafe {
        SetKeyboardState(&keys).unwrap();
        SendMessageW(frame.control(4), WM_CHAR, Some(WPARAM(9)), Some(LPARAM(0)));
        SetKeyboardState(&[0; 256]).unwrap();
    }
    frame.run();
    assert_eq!(shown_text(), "內容");
}

#[test]
fn delete_in_the_list_only_takes_the_note_that_is_open() {
    let root = folder("frame-delete-other");
    let frame = begun(&root);
    frame.note("alpha");
    frame.note("beta");
    frame.key(VK_F, true);
    frame.write(2, "alpha");
    frame.key(VK_DOWN, false);
    frame.key(VK_DELETE, false);
    assert_eq!(stored(), Some(2));
}

#[test]
fn a_note_with_changes_that_cannot_be_stored_is_deleted_only_when_asked_twice() {
    let root = folder("frame-delete-unsaved");
    let frame = begun(&root);
    frame.note("abc");
    frame.write(3, &"長".repeat(400));
    frame.key(VK_2, true);
    frame.key(VK_DELETE, false);
    assert_eq!(stored(), Some(1));
    // What a second press does is read next to why it was not stored, on more than the
    // one line a toast has.
    assert!(told().is_some());
    let said = noticed().unwrap();
    let ([at, line, column], words) = (said.places, said.words);
    assert!(words.ends_with("找不回來"), "{words}");
    let apart = at[0] + at[2] <= line[0] || at[1] >= line[1] + line[3];
    assert!(apart, "{at:?} {line:?}");
    assert!(within(at, column), "{at:?} {column:?}");
    assert!(
        at[3] >= said.needed && at[3] > 40.0,
        "{at:?} {}",
        said.needed
    );
    // At once is by accident.
    frame.key(VK_DELETE, false);
    assert_eq!(stored(), Some(1));
    std::thread::sleep(Duration::from_millis(800));
    frame.held(VK_DELETE);
    assert_eq!(stored(), Some(1));
    frame.key(VK_DELETE, false);
    assert_eq!(stored(), Some(0));
}

#[test]
fn a_new_note_is_stored_before_it_is_exported() {
    let root = folder("frame-export-new");
    let frame = begun(&root);
    frame.key(VK_N, true);
    frame.type_note("還沒存過");
    let asked = close_dialog("匯出（匯出的檔案不加密）");
    frame.key(VK_E, true);
    frame.run();
    assert_eq!(stored(), Some(1));
    assert!(asked.join().unwrap());
}

#[test]
fn what_is_jotted_down_is_kept_when_the_window_closes() {
    let root = folder("frame-jot-close");
    let frame = begun(&root);
    frame.lock();
    frame.to_jot();
    frame.write(11, "記一下");
    frame.send(WM_CLOSE, 0, 0);
    drop(frame);
    let _frame = unlocked(&root);
    assert_eq!(stored(), Some(1));
}

#[test]
fn what_is_jotted_down_is_kept_when_the_session_ends() {
    let root = folder("frame-jot-end");
    let frame = begun(&root);
    frame.lock();
    frame.to_jot();
    frame.write(11, "記一下");
    // Locking and sleeping leave it where it is.
    frame.send(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK as usize, 0);
    frame.send(WM_POWERBROADCAST, PBT_APMSUSPEND as usize, 0);
    assert_eq!((showing(), frame.read(11)), ("jot", "記一下".into()));
    assert_eq!(settled(), Some(false));
    frame.send(WM_ENDSESSION, 1, 0);
    assert_eq!((showing(), frame.read(11)), ("password", String::new()));
    assert_eq!(settled(), Some(true));
}

#[test]
fn what_cannot_be_jotted_down_is_asked_about() {
    let root = folder("frame-jot-long");
    let frame = begun(&root);
    frame.lock();
    frame.to_jot();
    frame.write(11, &"長".repeat(MAX_FILE));
    frame.send(WM_ENDSESSION, 1, 0);
    assert_eq!((showing(), settled()), ("jot", Some(false)));
    let asked = answer_dialog("FastNotes", IDNO);
    frame.send(WM_CLOSE, 0, 0);
    assert!(asked.join().unwrap());
    assert_eq!(showing(), "jot");
}

#[test]
fn sleeping_empties_the_fields_for_passwords() {
    let root = folder("frame-sleep-fields");
    let frame = begun(&root);
    frame.lock();
    frame.write(0, "half a pass");
    frame.write(1, "short1");
    frame.send(WM_POWERBROADCAST, PBT_APMSUSPEND as usize, 0);
    assert_eq!(
        (frame.read(0), frame.read(1)),
        (String::new(), String::new())
    );
}

fn copy_all(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        match entry.file_type().unwrap().is_dir() {
            true => copy_all(&entry.path(), &to),
            false => drop(std::fs::copy(entry.path(), to).unwrap()),
        }
    }
}

#[test]
fn a_lock_while_unlocking_an_older_vault_does_not_leave_it_open() {
    let root = folder("frame-late");
    let frame = begun(&root);
    frame.note("一");
    frame.lock();
    drop(frame);
    let kept = root.with_extension("old");
    let _ = std::fs::remove_dir_all(&kept);
    copy_all(&root.join("data/vault"), &kept);
    let frame = unlocked(&root);
    frame.note("二");
    frame.lock();
    drop(frame);
    std::fs::remove_dir_all(root.join("data/vault")).unwrap();
    copy_all(&kept, &root.join("data/vault"));

    let frame = Frame::new(&root);
    frame.write(0, PASSWORD);
    frame.focus(frame.control(0));
    frame.press(VK_RETURN, false);
    assert_eq!(showing(), "busy");
    // SAFETY: a window of this thread, and no pointers.
    unsafe {
        let locked = Some(WPARAM(WTS_SESSION_LOCK as usize));
        SendMessageW(frame.0, WM_WTSSESSION_CHANGE, locked, Some(LPARAM(0)));
    }
    frame.until("unlocked", || showing() != "busy");
    assert_eq!(showing(), "password");
    // It is asked about the next time.
    answer_password(&frame);
    frame.until_shown("older");
}

#[test]
fn a_short_password_does_not_outlast_a_change_that_did_not_open() {
    let root = folder("frame-changed");
    let frame = begun(&root);
    frame.lock();
    frame.write(0, PASSWORD);
    frame.write(1, "short1");
    frame.focus(frame.control(1));
    frame.key(VK_RETURN, false);
    frame.until_shown("notes");
    frame.key(VK_L, true);
    assert_eq!(showing(), "quick");
    let tab = |times| (0..times).for_each(|_| frame.key(VK_TAB, false));
    tab(2);
    frame.key(VK_RETURN, false);
    assert_eq!(showing(), "password");
    tab(5);
    frame.key(VK_RETURN, false);
    assert_eq!(showing(), "change");
    frame.write(0, PASSWORD);
    frame.write(1, "another long password");
    frame.write(10, "another long password");
    frame.focus(frame.control(10));
    refuse_next_opening();
    frame.key(VK_RETURN, false);
    frame.until_shown("password");
    frame.to_jot();
    tab(2);
    frame.key(VK_RETURN, false);
    assert_eq!(showing(), "password");
}

fn within(inner: [f32; 4], outer: [f32; 4]) -> bool {
    let [x, y, w, h] = inner;
    let [left, top, wide, high] = outer;
    x >= left && x + w <= left + wide && y >= top && y + h <= top + high
}

#[test]
fn the_window_stops_where_what_asks_twice_still_fits() {
    let root = folder("frame-least");
    let frame = begun(&root);
    frame.note("甲");
    frame.resize(300, 200);
    let (wide, high) = frame.inside();
    assert!(
        wide >= LEAST.0 as f32 && high >= LEAST.1 as f32,
        "{wide} {high}"
    );
    assert!(wide < 700.0 && high < 500.0, "{wide} {high}");
    let asks = [
        UNSTORED,
        explain_share(&ShareError::Uncollected),
        explain_share(&ShareError::Behind),
    ];
    // Over the list of each of the pages with the notes, the day and the team.
    for page in [VK_1, VK_2, VK_3] {
        frame.key(page, true);
        for words in asks {
            say(words, None, false);
            frame.run();
            let said = noticed().unwrap();
            let [at, _, column] = said.places;
            assert_eq!(said.words, words);
            assert!(at[3] >= said.needed, "{words}: {at:?} {}", said.needed);
            assert!(within(at, column), "{at:?} {column:?}");
        }
        frame.picture("least-asks");
    }
}

#[test]
fn what_a_toast_would_cut_off_is_told_in_a_box_on_a_narrow_window() {
    let root = folder("frame-long");
    let frame = begun(&root);
    frame.note("甲");
    // The narrowest the left column gets.
    frame.resize(560, 420);
    frame.key(VK_2, true);
    // A short one stays in the toast.
    say("已存檔", None, false);
    frame.run();
    let said = noticed().unwrap();
    assert_eq!(
        (said.toast.as_deref(), said.words.as_str()),
        (Some("已存檔"), "")
    );
    let longest =
        "團隊空間已經重建過，請先按「換過去」。沒有這個按鈕時，代表重建好的空間裡沒有這台電腦：\
                   請主管重新邀請，主管自己則改用「另建團隊空間」。";
    let with_button = "已取回筆記，但有 3 個附件在備份裡讀不到或已損壞，可以改用別天的備份";
    let cases = [
        (longest, None, false, None, longest),
        (
            with_button,
            Some("復原"),
            false,
            Some("已取回筆記"),
            &with_button[18..],
        ),
        (longest, None, true, None, longest),
    ];
    for (words, action, secret, toast, boxed) in cases {
        say(words, action, secret);
        frame.run();
        let said = noticed().unwrap();
        let [at, _, column] = said.places;
        assert_eq!(column[2], 200.0);
        assert_eq!(said.toast.as_deref(), toast, "{words}");
        assert_eq!((said.words.as_str(), said.secret), (boxed, secret));
        assert!(at[3] >= said.needed, "{at:?} {}", said.needed);
        assert!(within(at, column), "{at:?} {column:?}");
    }
    frame.picture("long-words");
}

#[test]
fn what_was_cut_for_one_width_is_cut_anew_for_another() {
    let root = folder("frame-long-anew");
    let frame = begun(&root);
    frame.note("甲");
    frame.key(VK_2, true);
    let words = "已取回筆記，附件有少";
    let show = |width| {
        frame.resize(width, 420);
        let said = noticed().unwrap();
        println!(
            "{width}: {:?} {:?} {:?}",
            said.toast, said.words, said.places[2]
        );
        (said.toast.unwrap_or_default(), said.words)
    };
    let whole = (words.to_string(), String::new());
    let cut = ("已取回筆記".to_string(), "附件有少".to_string());
    frame.resize(1200, 420);
    say(words, Some("復原"), false);
    frame.run();
    assert_eq!(show(1200), whole);
    assert_eq!(show(560), cut);
    assert_eq!(show(1200), whole);
    assert_eq!(show(560), cut);

    // Without a button all of it is in the one or the other.
    let words = "已取回筆記，附件有少數讀不到";
    frame.resize(1200, 420);
    say(words, None, false);
    frame.run();
    assert_eq!(show(1200), (words.to_string(), String::new()));
    assert_eq!(show(560), (String::new(), words.to_string()));
    assert_eq!(show(1200), (words.to_string(), String::new()));
}
