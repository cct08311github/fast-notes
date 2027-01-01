//! The main window: first the way in, then the notes.
//!
//! Two rules keep it simple. Nothing here is told what was typed: after every event
//! [`Work::sync`] looks at the controls, so a notice that arrives while the state is
//! busy is not missed. And slow work is done by a thread that posts a message.

mod day;
mod edits;
mod gate;
mod kind;
mod open;
mod past;
mod quick;
mod relate;
mod save;
mod sheet;
mod work;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fast_ui::d2d::{notification_time, EditStyle, Renderer};
use fast_ui::input::{Event, Key};
use fast_ui::paint::{Font, Painter, Rect, Text};
use fast_ui::theme::Theme;
use fastnotes_core::id::Id;
use fastnotes_vault::env::{Clock as _, SystemClock, SystemRng};
use fastnotes_vault::inbox::Inbox;
use fastnotes_vault::quick::Quick;
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::{Error, ErrorKind};
use windows::core::{w, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromWindow, ScreenToClient, ValidateRect, HDC,
    MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::RegisterSuspendResumeNotification;
use windows::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};
use windows::Win32::System::SystemInformation::{
    GetTickCount, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DragAcceptFiles, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;
use zeroize::Zeroizing;

use self::edits::Edit;
use self::gate::{Answer, Ask, Gate, Notice, Offers, Then};
use self::quick::Held;
pub use self::save::Choice;
use self::work::{Panes, Side, Work};
use super::{current_theme, folder, window};
use crate::backup::{explain_refused, Found, Report};
use crate::decide::{ignores_repeat, least_window, Redraws, Typing};
use crate::desk::{changed_but_shut, explain_store, maybe_changed, note, restored_but_shut};
use crate::export::{ArchiveFormat, TableFormat};
use crate::files::{self, Picked};
use crate::import;
use crate::jot::Carried;
use crate::paragraph::Names;
use crate::place::{Notes, Place, Rescued, Restored, Secret};
use crate::share::Brought;
use crate::vaults::Home;
#[cfg(feature = "test-hooks")]
use crate::{page::Page, share::Standing};

const TIMER: usize = 1;
/// `TIME_ZONE_ID_DAYLIGHT`, which the bindings leave out.
const DAYLIGHT: u32 = 2;
/// Posted by the thread that made or unlocked the vault.
const ARRIVED: u32 = WM_APP + 2;

/// The completion message for the window tests that pause before dispatch.
#[cfg(feature = "test-hooks")]
pub fn arrival_message() -> u32 {
    ARRIVED
}
/// Posted to ask for a file with one of the dialogs in [`Dialog`], which cannot be done
/// while the state is busy.
const DIALOG: u32 = WM_APP + 3;
/// Posted by the thread that read the files to be brought in.
const GATHERED: u32 = WM_APP + 4;
/// Posted by the thread that went to the shared folder.
const LANDED: u32 = WM_APP + 5;
/// Posted by the thread that did something about the backups.
const BACKED: u32 = WM_APP + 6;
/// The user does something here until nothing was done for so long.
const ACTIVE: Duration = Duration::from_secs(60);
/// Locks after so long without keyboard and mouse.
const IDLE: Duration = Duration::from_secs(10 * 60);
/// The vaults are tidied when nobody has done anything for so long.
const REST: Duration = Duration::from_secs(60);
/// Looks at least so often whether that time has come.
const LOOK: Duration = Duration::from_secs(20);

/// What a file is asked for.
#[derive(Clone, Copy)]
enum Dialog {
    /// The open note.
    Note,
    /// The table of tasks.
    Table,
    /// The listed notes.
    Notes,
    /// Notes that come from files.
    Import,
    /// Files that are to belong to the open note.
    Attach,
    /// A file of the open note.
    File,
    /// The folder the team space is shared through.
    Folder,
    /// The folder for the backups.
    Backups,
    /// The folder of the backup that all is to be restored from.
    Restore,
    /// A parent folder for a separate, unverified vault.
    Rescue,
    /// A vault made by an earlier rescue.
    OpenRescued,
}

/// What files are read for.
#[derive(Clone, Copy)]
enum For {
    /// Notes are made of them.
    Notes,
    /// They are to belong to the open note.
    Files,
}

/// Files that a thread has read.
enum Taken {
    Notes(Vec<import::Source>),
    /// For the note with this id.
    Files(Id, Vec<Picked>),
}

/// What the window shows.
enum Screen {
    Ask(Gate),
    /// Making or unlocking the vault.
    Busy(&'static str),
    Notice(Notice),
    Work(Box<Work>),
}

/// What the thread has done.
enum Done {
    /// Made a vault, with this recovery key.
    Made(Notes, Zeroizing<String>),
    /// Unlocked it, and made what opens it with the short password if one was chosen.
    Unlocked(Notes, Option<std::result::Result<Quick, Error>>),
    /// Found backups.
    Found(Found),
    /// Restored one.
    Restored(Notes, Restored),
    /// Wrote and checked a new vault without opening it for use.
    Rescued(Box<Rescued>),
    /// Failed after reserving the destination. Never retry the same folder.
    IncompleteRescue(Error),
    /// Checked the marker of an existing rescue, without unlocking it.
    Selected(std::result::Result<Place, Error>),
    /// Restored one, which then did not open.
    Shut(Restored, Error),
    /// Did not restore, after ending an earlier restore that had stopped half way.
    Ended(Error),
    /// It was not restored, as an older layout could not be moved yet.
    Stayed(Error),
    /// Found that the secret opens the backup of another vault than the one shown.
    Another(Found),
    /// Changed the master password, and then opened the notes or not.
    Changed(std::result::Result<Notes, Error>),
    /// A copy opened, but another header prevented any change.
    Unchanged,
    /// Tried to change it, and it may be the old one or the new one.
    Unsure(Error),
    /// Found that the secret is the one of the notes that are kept.
    Same,
}

type Arrived = std::result::Result<Done, Error>;
type Gathered = (u64, Taken);
type Landed = (u64, Brought);
type Backed = (u64, Report);

/// The choice made before entering credentials. Cancelling returns to the original
/// screen without starting up again, which could resume an interrupted restore.
struct Rescue {
    parent: PathBuf,
    before: Screen,
    stop: Arc<AtomicBool>,
}

struct App {
    hwnd: HWND,
    renderer: Renderer,
    d2d: ID2D1Factory,
    target: Option<ID2D1HwndRenderTarget>,
    redraws: Redraws,
    theme: Theme,
    scale: f32,
    place: Place,
    secrets: [Edit; 3],
    /// Where what is jotted down is typed: unlike those, it lets input methods in.
    jot: Edit,
    panes: Panes,
    screen: Screen,
    /// Notes that were locked with something that could not be stored. They stay in
    /// memory behind the password.
    kept: Option<Box<Work>>,
    /// What is still to be told of after locking, until the program ends.
    carried: Rc<RefCell<Carried>>,
    /// What opens the notes with a short password, until the computer sleeps.
    quick: Option<Held>,
    /// Where something is jotted down while they are locked, once they were open.
    inbox: Option<Inbox>,
    /// The notes were to be locked while a thread was unlocking them.
    late: bool,
    /// What the running thread was asked for, to ask again if it fails.
    /// Only meaningful while handling its reply. Form submissions and
    /// restore_from set it before each job, including after a cancelled rescue.
    asked: Ask,
    sender: Sender<Arrived>,
    arrived: Receiver<Arrived>,
    /// Files read by a thread, with the number of the notes they are for.
    gathering: (Sender<Gathered>, Receiver<Gathered>),
    /// What was brought from the shared folder, with the same number.
    landing: (Sender<Landed>, Receiver<Landed>),
    /// A thread is on its way there. Only one goes at a time, as both would write for the
    /// same seat.
    away: bool,
    /// What a thread did about the backups, with the same number.
    backing: (Sender<Backed>, Receiver<Backed>),
    /// The backup that is to be restored.
    found: Option<Arc<Found>>,
    /// Present from picking a destination until cancelling or switching to the new vault.
    rescue: Option<Box<Rescue>>,
    /// Remember only the need for instructions, never the key itself.
    rescue_key_hidden: bool,
    /// Counts how often notes were unlocked, so that files that were read for notes that
    /// were locked meanwhile are not taken.
    count: u64,
    /// When the notes were unlocked, which counts as doing something: programs that
    /// type for the user may leave the system's own count alone.
    unlocked: Instant,
    /// Whether the vaults were tidied since something was done.
    tidied: bool,
}

/// The looks of the edit controls, apart from the state because they ask for them
/// while it is busy.
struct Styles {
    body: EditStyle,
    title: EditStyle,
    title_edit: Edit,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    static STYLES: RefCell<Option<Styles>> = const { RefCell::new(None) };
}

/// Runs `f` unless the state is busy, which it is when a call made with it sends the
/// window a message at once.
fn with<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Changes the state and shows what came of it.
fn update<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    with(|app| {
        let result = f(app);
        app.refresh();
        result
    })
}

impl App {
    fn size(&self) -> Rect {
        let mut r = RECT::default();
        // SAFETY: `r` outlives the call.
        let _ = unsafe { GetClientRect(self.hwnd, &mut r) };
        let dip = |v: i32| v as f32 / self.scale;
        Rect::new(0.0, 0.0, dip(r.right), dip(r.bottom))
    }

    /// Follows what was typed, places and draws everything again, and sets the timer.
    fn refresh(&mut self) {
        let now = Instant::now();
        if let Screen::Work(work) = &mut self.screen {
            work.sync(now);
        }
        let bounds = self.size();
        let mut wake = None;
        match &mut self.screen {
            Screen::Ask(gate) => gate.layout(bounds, self.scale, &self.renderer),
            // A message can be missed while the state is busy.
            Screen::Busy(_) => wake = Some(now + Duration::from_secs(1)),
            Screen::Notice(notice) => {
                notice.layout(bounds, &self.renderer);
                wake = Some(now + LOOK);
            }
            Screen::Work(work) => {
                work.layout(bounds, self.scale, &self.renderer);
                let look = now + LOOK;
                let trip = match self.away {
                    true => None,
                    false => work.trip_at(idle() < ACTIVE, now),
                };
                let times = [work.wake(now), trip, work.task_at(now)]
                    .into_iter()
                    .flatten();
                // The timer locks them.
                wake = Some(match work.is_closed() {
                    true => now,
                    false => times.fold(look, Instant::min),
                });
            }
        }
        // SAFETY: a window of this thread.
        unsafe {
            match wake {
                Some(at) => {
                    let ms = at.saturating_duration_since(now).as_millis() as u32;
                    SetTimer(Some(self.hwnd), TIMER, ms + 1, None);
                }
                None => {
                    let _ = KillTimer(Some(self.hwnd), TIMER);
                }
            }
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// Takes the colours and sizes of the system.
    fn restyle(&mut self) {
        self.theme = current_theme();
        let style = |font| self.renderer.edit_style(&self.theme, self.scale, font);
        let styles = Styles {
            body: style(Font::Body),
            title: style(Font::Title),
            title_edit: self.panes.title,
        };
        let edits = self.secrets.into_iter().chain([self.jot]);
        for edit in edits.chain(self.panes.task) {
            styles.body.apply(edit.0, "");
        }
        styles.body.apply(self.panes.kind.0, "");
        styles.body.apply(self.panes.relate.0, "");
        styles.body.apply(self.panes.share.0, "");
        styles.body.apply(self.panes.search.0, "搜尋筆記");
        styles.title.apply(self.panes.title.0, "標題");
        // The controls have the new fonts by now, so the old ones can go.
        STYLES.with(|s| *s.borrow_mut() = Some(styles));
        if let Screen::Work(work) = &mut self.screen {
            work.settings();
            if let Some(time) = notification_time() {
                let double = time.saturating_mul(2);
                work.toast.set_stay(time, double);
                window::with_view(|view| view.set_stay(time, double));
            }
        }
    }

    fn paint(&mut self) -> Result<()> {
        let mut r = RECT::default();
        // SAFETY: `r` outlives the call.
        unsafe { GetClientRect(self.hwnd, &mut r) }?;
        let size = D2D_SIZE_U {
            width: r.right.max(1) as u32,
            height: r.bottom.max(1) as u32,
        };
        let target = match &self.target {
            Some(target) => target.clone(),
            None => {
                let window = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd: self.hwnd,
                    pixelSize: size,
                    ..Default::default()
                };
                // SAFETY: the window is alive and the structures outlive the call.
                let target = unsafe {
                    self.d2d
                        .CreateHwndRenderTarget(&Default::default(), &window)?
                };
                self.target.insert(target).clone()
            }
        };
        let bounds = self.size();
        let mut p = Painter::new(self.theme, self.scale, &self.renderer);
        p.fill(bounds, 0.0, self.theme.bg);
        match &mut self.screen {
            Screen::Ask(gate) => gate.paint(&mut p),
            Screen::Busy(words) => {
                let at = Rect::new(0.0, (bounds.h * 0.4).floor(), bounds.w, Font::Title.line());
                p.text(Text::new(at, words, Font::Title, self.theme.text_dim).centered());
            }
            Screen::Notice(notice) => notice.paint(&mut p),
            Screen::Work(work) => work.paint(&mut p),
        }
        let shapes = p.finish();
        // SAFETY: drawing is between BeginDraw and EndDraw.
        unsafe {
            target.SetDpi(96.0 * self.scale, 96.0 * self.scale);
            let _ = target.Resize(&size);
            target.BeginDraw();
            let drawn = self.renderer.draw(&target, &shapes);
            // A lost device: the next frame makes a new target.
            if let Err(error) = target.EndDraw(None, None) {
                if error.code() != D2DERR_RECREATE_TARGET {
                    fast_log::error("Draw", error.code().0);
                }
                self.target = None;
                if self.redraws.failed() {
                    let _ = InvalidateRect(Some(self.hwnd), None, false);
                }
            } else {
                self.redraws.worked();
            }
            drawn
        }
    }

    fn ask(&mut self, ask: Ask, error: Option<&str>) {
        self.ask_telling(ask, "", error);
    }

    /// As [`App::ask`], saying first what was done just now.
    fn ask_telling(&mut self, ask: Ask, done: &str, error: Option<&str>) {
        let found = self.found.as_deref().filter(|_| ask.restores());
        let about = found.map(|found| found.tell(zone_ms()));
        let offers = Offers {
            // What could not be stored would be lost.
            closed: found.is_some() || self.kept.is_none(),
            original: !self.place.is_rescue(),
            jots: (ask.shortens() || ask == Ask::Quick) && self.inbox().is_some(),
        };
        let about = if self.rescue_key_hidden && (ask.shortens() || ask.changes()) {
            "救援庫未驗證。鎖定後復原金鑰不再顯示。可用新主密碼開啟。未抄下金鑰時，請重啟後從原庫另選位置救援。"
        } else {
            about.as_deref().unwrap_or(done)
        };
        let gate = Gate::new(ask, self.secrets, self.jot, about, offers, error);
        gate.start();
        self.screen = Screen::Ask(gate);
    }

    fn inbox(&self) -> Option<Inbox> {
        let known = self.inbox.clone();
        known.or_else(|| self.place.inbox(None))
    }

    /// Whether something is typed in the line for jotting that is not kept yet.
    fn jotted(&self) -> bool {
        matches!(&self.screen, Screen::Ask(gate) if gate.ask == Ask::Jot)
            && !self.jot.text().trim().is_empty()
    }

    /// Keeps what is in that line, a word that is half composed included. False if it
    /// could not be kept and is still there.
    fn keep_jot(&mut self) -> bool {
        if self.jot.focused() {
            // An input method gives its text to the control when it loses the focus.
            self.keyboard_here();
        }
        if self.jotted() {
            self.jot();
        }
        !self.jotted()
    }

    /// Keeps what was typed until the notes are unlocked, or says why not and leaves it
    /// there.
    fn jot(&mut self) {
        let inbox = self.inbox();
        let Screen::Ask(gate) = &mut self.screen else {
            return;
        };
        let Some((text, _)) = gate.secrets() else {
            return;
        };
        let now = SystemClock.now_ms();
        let kept = inbox
            .ok_or(Error::new(ErrorKind::NotFound))
            .and_then(|inbox| inbox.put(&mut RealDisk, &text, now, &mut SystemRng));
        match kept {
            Ok(_) => {
                gate.clear();
                let words = "已經記下，解鎖後會成為一則筆記。要看筆記請解鎖。";
                self.ask_locked(words, None);
            }
            Err(error) if error.kind == ErrorKind::TooLarge => {
                gate.refuse("沒有記下：這則太長，或還沒收進筆記的已經太多，請先解鎖。");
            }
            Err(error) => gate.refuse(&format!("沒有記下：{}", explain_store(error.kind))),
        }
    }

    /// Goes on with what a form was filled in with.
    fn answered(&mut self, answer: Answer) {
        let Screen::Ask(gate) = &mut self.screen else {
            return;
        };
        match answer {
            Answer::Done if gate.ask == Ask::Jot => return self.jot(),
            Answer::Done => {}
            Answer::Jot => {
                gate.clear();
                return self.ask(Ask::Jot, None);
            }
            Answer::Leave if gate.ask == Ask::Jot => {
                gate.clear();
                return self.ask_again(None);
            }
            Answer::Other => {
                gate.clear();
                let other = gate.ask.other();
                return self.ask(other, None);
            }
            Answer::Restore => return self.ask_folder(Dialog::Restore),
            Answer::Rescue => return self.ask_folder(Dialog::Rescue),
            Answer::OpenRescued => return self.ask_folder(Dialog::OpenRescued),
            Answer::Change => {
                gate.clear();
                let ask = match gate.ask {
                    Ask::Recovery => Ask::ChangeByKey,
                    _ => Ask::Change,
                };
                return self.ask(ask, None);
            }
            Answer::Earlier => {
                gate.clear();
                self.asked = gate.ask;
                if let Some(found) = self.found.clone() {
                    self.look(move || found.earlier());
                }
                return;
            }
            Answer::Leave if gate.ask.rescues() => {
                gate.clear();
                return self.leave_rescue(None);
            }
            Answer::Leave => {
                gate.clear();
                self.found = None;
                return self.first();
            }
        }
        let Some((secret, new)) = gate.secrets() else {
            return;
        };
        gate.clear();
        self.asked = gate.ask;
        self.late = false;
        self.screen = Screen::Busy(match self.asked {
            Ask::New => "正在建立筆記庫…",
            Ask::Password | Ask::Recovery | Ask::Quick => "正在解鎖…",
            Ask::Restore | Ask::RestoreKey => "正在還原，請不要關機…",
            Ask::Rescue | Ask::RescueKey => "正在救援到新庫，按 Esc 可停止…",
            Ask::Change | Ask::ChangeByKey => "正在更改主密碼，請不要關機…",
            Ask::Jot => "",
        });
        self.keyboard_here();
        let (place, asked, found) = (self.place.clone(), self.asked, self.found.clone());
        let kept = self.kept.as_ref().map(|work| work.header().clone());
        let quick = self
            .quick
            .as_ref()
            .filter(|_| asked == Ask::Quick)
            .and_then(Held::key);
        let rescue = self
            .rescue
            .as_ref()
            .map(|r| (r.parent.clone(), r.stop.clone()));
        self.send(move || {
            let open = |secret, short: Option<Zeroizing<String>>| {
                if let Some(header) = &kept {
                    return place.check(header, &secret).map(|()| Done::Same);
                }
                let vault = place.open(&secret)?;
                let quick = short.map(|short| place.quick(&vault, &short));
                Ok(Done::Unlocked(place.read(vault)?, quick))
            };
            let restore = |secret| {
                let found = found.ok_or(Error::new(ErrorKind::NotFound))?;
                let restored = match place.restore(&found, &secret) {
                    Ok(restored) => restored,
                    // The secret was found to be right before that.
                    Err(refused) if refused.ended => {
                        let kind = match refused.kind {
                            ErrorKind::WrongSecretOrDamaged => ErrorKind::Damaged,
                            kind => kind,
                        };
                        return Ok(Done::Ended(kind.into()));
                    }
                    // It is not restored before the user has seen which one it is.
                    Err(refused) if refused.kind == ErrorKind::WrongSecretOrDamaged => {
                        return place.another(&found, &secret).map(Done::Another);
                    }
                    Err(refused) if refused.old_layout => {
                        return Ok(Done::Stayed(refused.kind.into()));
                    }
                    Err(refused) => return Err(refused.kind.into()),
                };
                let notes = place.unlock(&secret);
                #[cfg(feature = "test-hooks")]
                let notes = match UNOPENED.swap(false, Ordering::Relaxed) {
                    true => Err(ErrorKind::Io.into()),
                    false => notes,
                };
                Ok(match notes {
                    Ok(notes) => Done::Restored(notes, restored),
                    Err(error) => Done::Shut(restored, error),
                })
            };
            let change = |secret, new: Option<Zeroizing<String>>| {
                let mut vault = place.open(&secret)?;
                let new = new.ok_or(Error::new(ErrorKind::PasswordTooShort))?;
                Ok(match place.change_password(&mut vault, &new) {
                    Ok(()) => {
                        let notes = place.read(vault);
                        #[cfg(feature = "test-hooks")]
                        let notes = match UNOPENED.swap(false, Ordering::Relaxed) {
                            true => Err(ErrorKind::Io.into()),
                            false => notes,
                        };
                        Done::Changed(notes)
                    }
                    // Both checks precede the first write to a header.
                    Err(error) if error.kind == ErrorKind::NewerVersion => Done::Unchanged,
                    Err(error) if error.kind == ErrorKind::PasswordTooShort => return Err(error),
                    Err(error) => Done::Unsure(error),
                })
            };
            match asked {
                // That is done at once.
                Ask::Jot => Err(ErrorKind::Cancelled.into()),
                Ask::Change => change(Secret::Password(secret), new),
                Ask::ChangeByKey => change(Secret::Recovery(secret), new),
                Ask::New => place.create(&secret).map(|(u, key)| Done::Made(u, key)),
                Ask::Password => open(Secret::Password(secret), new),
                Ask::Recovery => open(Secret::Recovery(secret), new),
                Ask::Quick => {
                    let quick = quick.ok_or(Error::new(ErrorKind::WrongSecretOrDamaged))?;
                    open(Secret::Quick(quick, secret), None)
                }
                Ask::Restore => restore(Secret::Password(secret)),
                Ask::RestoreKey => restore(Secret::Recovery(secret)),
                Ask::Rescue | Ask::RescueKey => {
                    let (parent, stop) = rescue.ok_or(ErrorKind::Cancelled)?;
                    let new = new.ok_or(ErrorKind::PasswordTooShort)?;
                    let secret = match asked {
                        Ask::RescueKey => Secret::Recovery(secret),
                        _ => Secret::Password(secret),
                    };
                    let mut created = false;
                    match place.rescue_with(&parent, &secret, &new, stop, || created = true) {
                        Ok(rescued) => Ok(Done::Rescued(Box::new(rescued))),
                        Err(error) if created => Ok(Done::IncompleteRescue(error)),
                        Err(error) => Err(error),
                    }
                }
            }
        });
    }

    /// Has a thread do something that takes a while.
    fn send(&self, work: impl FnOnce() -> Arrived + Send + 'static) {
        let sender = self.sender.clone();
        // Handles are plain numbers to other threads; posting to one is allowed.
        let window = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            let done = work();
            // If the window has gone nobody waits, and the vault is closed again.
            let _ = sender.send(done);
            // SAFETY: no pointers are passed; a window that has gone is an error.
            let _ = unsafe {
                PostMessageW(Some(HWND(window as *mut _)), ARRIVED, WPARAM(0), LPARAM(0))
            };
        });
    }

    /// Asks for a password, or for a new one if there are no notes yet.
    fn first(&mut self) {
        let old_layout = self.place.is_old_layout();
        let settled = self.place.settle();
        if matches!(settled, Ok(true)) {
            // These are of the notes that were here before.
            self.quick = None;
            self.inbox = None;
        }
        if old_layout != self.place.is_old_layout() {
            // The notes are elsewhere now, and so is where to jot down for them.
            self.inbox = None;
        }
        match settled.and_then(|ended| Ok((ended, self.place.is_empty()?))) {
            Ok((ended, empty)) => {
                let ask = if empty { Ask::New } else { Ask::Password };
                let words = ended.then(|| self.told_of_left("上次的還原中途停了，現在已經完成。"));
                self.ask_telling(ask, &words.unwrap_or_default(), None);
            }
            Err(error) => self.failed(error.kind, explain_store(error.kind)),
        }
    }

    /// What to say of a restore on the password screen.
    fn told_of_left(&self, done: &str) -> String {
        match self.place.told() {
            Some(left) => format!("{done}{left}。"),
            None => done.into(),
        }
    }

    /// Asks for a folder once the state is free.
    fn ask_folder(&self, dialog: Dialog) {
        let what = WPARAM(dialog as usize);
        // SAFETY: a window of this thread, and no pointers.
        let _ = unsafe { PostMessageW(Some(self.hwnd), DIALOG, what, LPARAM(0)) };
    }

    /// Has a thread look for backups.
    fn look(&mut self, find: impl FnOnce() -> std::result::Result<Found, Error> + Send + 'static) {
        self.screen = Screen::Busy("正在找備份…");
        self.keyboard_here();
        self.send(move || find().map(Done::Found));
    }

    /// The folder that was picked to restore from.
    fn restore_from(&mut self, folder: PathBuf) {
        // The notes may have been opened meanwhile.
        if self.offers_folder(Answer::Restore) {
            if let Screen::Ask(gate) = &self.screen {
                gate.clear();
            }
            self.asked = Ask::Restore;
            self.look(move || Found::look(&folder));
        }
    }

    fn failed(&mut self, kind: ErrorKind, why: &str) {
        self.screen = Screen::Notice(Notice::failed(kind, why, !self.place.is_rescue()));
    }

    /// Check the actual buttons again. Other messages can arrive while choosing a folder.
    fn offers_folder(&self, which: Answer) -> bool {
        self.kept.is_none()
            && self.rescue.is_none()
            && !self.place.is_rescue()
            && matches!(
                which,
                Answer::Restore | Answer::Rescue | Answer::OpenRescued
            )
            && match &self.screen {
                Screen::Ask(gate) => gate.offers(which),
                Screen::Notice(notice) => notice.offers(which),
                _ => false,
            }
    }

    fn folder_refused(&mut self, why: &str) {
        match &mut self.screen {
            Screen::Ask(gate) => {
                gate.refuse(why);
                gate.resume();
            }
            Screen::Notice(notice) => notice.folder_refused(why),
            _ => {}
        }
    }

    /// Only a completed rescue can be selected. Making a new one takes a separate form.
    fn rescue_folder(&mut self, which: Answer, path: PathBuf) {
        if !self.offers_folder(which) {
            return;
        }
        if let Screen::Ask(gate) = &self.screen {
            gate.clear();
        }
        if !folder::local_vault(&path) {
            return self.folder_refused("請選這台電腦上的資料夾。");
        }
        let before = std::mem::replace(&mut self.screen, Screen::Busy(""));
        let ask = match &before {
            Screen::Ask(gate) if gate.ask == Ask::Recovery => Ask::RescueKey,
            _ => Ask::Rescue,
        };
        let rescue = Box::new(Rescue {
            parent: path,
            before,
            stop: Arc::new(AtomicBool::new(false)),
        });
        if which == Answer::OpenRescued {
            let place = self.place.clone();
            let (path, stop) = (rescue.parent.clone(), rescue.stop.clone());
            self.rescue = Some(rescue);
            self.late = false;
            self.screen = Screen::Busy("正在檢查救援庫，按 Esc 可停止…");
            self.keyboard_here();
            self.send(move || Ok(Done::Selected(place.select_rescue(&path, &stop))));
        } else {
            self.rescue = Some(rescue);
            self.ask(ask, None);
        }
    }

    /// Restore the screen, not the vault. In particular do not call `first` here.
    fn leave_rescue(&mut self, why: Option<&str>) {
        let Some(rescue) = self.rescue.take() else {
            return;
        };
        self.late = false;
        self.screen = rescue.before;
        if let Some(why) = why {
            self.folder_refused(why);
        } else if let Screen::Ask(gate) = &mut self.screen {
            gate.resume();
        }
    }

    fn rescue_stopped(&self) -> bool {
        self.late
            || self
                .rescue
                .as_ref()
                .is_some_and(|r| r.stop.load(Ordering::Relaxed))
    }

    fn rescue_refused(&mut self, mut kind: ErrorKind, created: bool) {
        // An error may already be waiting in the queue when Esc arrives.
        // Always leave the form on stop, so a retry gets a fresh flag.
        if self.rescue_stopped() {
            kind = ErrorKind::Cancelled;
        } else if !created
            && matches!(
                kind,
                ErrorKind::WrongSecretOrDamaged
                    | ErrorKind::BadRecoveryKey
                    | ErrorKind::PasswordTooShort
            )
        {
            return self.ask(self.asked, Some(explain_store(kind)));
        }
        note("Rescue", kind);
        let why = match kind {
            ErrorKind::Cancelled => "救援已停止。",
            ErrorKind::Exists => "已有同名資料夾或位置與原庫重疊，請另選位置。",
            ErrorKind::Unusable => "找不到可救出的筆記，未完成救援。",
            ErrorKind::Damaged | ErrorKind::NotFound => {
                "無法確認原庫或新庫。請檢查檔案，並選擇不含連結的本機資料夾。"
            }
            ErrorKind::Locked => "無法確認原庫已關閉。請關閉其他視窗並檢查原庫鎖定檔。",
            ErrorKind::Io => "救援讀寫失敗，請檢查磁碟空間、權限與目的地。",
            ErrorKind::OutOfMemory => "救援時記憶體不足，請關閉其他程式再試。",
            ErrorKind::NewerVersion => "檔案標示較新版本，標頭也可能損壞。請保留原庫，先更新程式。",
            ErrorKind::TooLarge => "超出可安全處理的範圍，救援未完成。請保留原庫。",
            ErrorKind::TimedOut => {
                "原庫掃描超過五分鐘，未建立新庫。請先保留原庫，再從正常磁碟上的完整副本重試。"
            }
            _ => "救援未完成，請檢查原庫或另選本機資料夾。",
        };
        let advice = match created {
            true => "請保留未完成的資料夾，另選位置重試。",
            false if kind == ErrorKind::Cancelled => "未建立新庫，可以使用原位置或另選位置重試。",
            false => "",
        };
        self.leave_rescue(Some(&format!("{why}{advice}")));
    }

    /// Old jobs still hold their own senders. None can reach this vault.
    fn use_rescued(&mut self, place: Place) {
        self.place = place;
        self.quick = None;
        self.inbox = None;
        self.found = None;
        self.rescue = None;
        self.rescue_key_hidden = false;
        self.late = false;
        self.asked = Ask::Password;
        self.carried = Rc::default();
        self.gathering = channel();
        self.landing = channel();
        self.away = false;
        self.backing = channel();
        self.tidied = false;
        self.renderer.clear_cache();
    }

    fn ask_rescued(&mut self, key_hidden: bool) {
        self.renderer.clear_cache();
        self.rescue_key_hidden = key_hidden;
        self.ask_telling(
            Ask::Password,
            "救援庫（未驗證）。請輸入新庫的主密碼。",
            None,
        );
    }

    fn keyboard_here(&self) {
        // SAFETY: a window of this thread.
        let _ = unsafe { SetFocus(Some(self.hwnd)) };
    }

    /// The files to be brought in were read.
    fn gathered(&mut self) {
        while let Ok((count, files)) = self.gathering.1.try_recv() {
            let Screen::Work(work) = &mut self.screen else {
                continue;
            };
            match files {
                _ if count != self.count => {}
                Taken::Notes(files) => work.bring_in(files, Instant::now()),
                Taken::Files(note, files) => work.take_in(note, files, Instant::now()),
            }
        }
    }

    /// Has a thread go to the shared folder, if it is time.
    fn depart(&mut self) {
        let now = Instant::now();
        let Screen::Work(work) = &mut self.screen else {
            return;
        };
        let due = work.trip_at(idle() < ACTIVE, now);
        if self.away || due.is_none_or(|due| due > now) {
            return;
        }
        let Some(trip) = work.trip(now) else {
            return;
        };
        self.away = true;
        let (count, sender) = (self.count, self.landing.0.clone());
        // Handles are plain numbers to other threads; posting to one is allowed.
        let window = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            let _ = sender.send((count, trip.run(folder::move_new)));
            let window = Some(HWND(window as *mut _));
            // SAFETY: no pointers are passed; a window that has gone is an error.
            let _ = unsafe { PostMessageW(window, LANDED, WPARAM(0), LPARAM(0)) };
        });
    }

    /// The thread came back from the shared folder.
    fn landed(&mut self) {
        while let Ok((count, brought)) = self.landing.1.try_recv() {
            self.away = false;
            if let Screen::Work(work) = &mut self.screen {
                // What was written there is found again by the next trip.
                if count == self.count {
                    work.land(brought, Instant::now());
                }
            }
        }
    }

    /// Has a thread do what is due about the backups.
    fn back_up(&mut self) {
        let now = Instant::now();
        let Screen::Work(work) = &mut self.screen else {
            return;
        };
        if work.task_at(now).is_none_or(|due| due > now) {
            return;
        }
        let Some(task) = work.task() else {
            return;
        };
        let (count, sender) = (self.count, self.backing.0.clone());
        // Handles are plain numbers to other threads; posting to one is allowed.
        let window = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            let _ = sender.send((count, task.run()));
            let window = Some(HWND(window as *mut _));
            // SAFETY: no pointers are passed; a window that has gone is an error.
            let _ = unsafe { PostMessageW(window, BACKED, WPARAM(0), LPARAM(0)) };
        });
    }

    /// The thread did it.
    fn backed(&mut self) {
        while let Ok((count, report)) = self.backing.1.try_recv() {
            if let Screen::Work(work) = &mut self.screen {
                if count == self.count {
                    work.backed_up(report, Instant::now());
                }
            }
        }
    }

    /// The vault is open, or could not be opened.
    fn arrived(&mut self) {
        let Ok(done) = self.arrived.try_recv() else {
            return;
        };
        self.unlocked = Instant::now();
        // What was to be told of the notes that were here before is over.
        let others = matches!(
            done,
            Ok(Done::Restored(..) | Done::Shut(..) | Done::Ended(..))
        );
        if others {
            self.carried = Rc::default();
        }
        let carried = self.carried.clone();
        let new = |notes| {
            let (place, panes) = (self.place.clone(), self.panes);
            let carried = carried.clone();
            Box::new(Work::new(notes, place, panes, zone_ms(), carried))
        };
        match done {
            Err(error) if self.rescue.is_some() => self.rescue_refused(error.kind, false),
            Ok(Done::IncompleteRescue(error)) => self.rescue_refused(error.kind, true),
            Err(error) => self.refused("", error, false),
            Ok(Done::Selected(_)) if self.rescue_stopped() => {
                self.leave_rescue(Some("已停止檢查救援庫。"));
            }
            Ok(Done::Selected(Ok(place))) => {
                self.use_rescued(place);
                self.ask_rescued(false);
            }
            Ok(Done::Selected(Err(error))) => {
                note("OpenRescued", error.kind);
                let why = match error.kind {
                    ErrorKind::Io => "無法讀取救援庫。請檢查磁碟、檔案是否被占用及讀取權限。",
                    ErrorKind::Locked => "救援庫正在使用。請關閉其他視窗後再試。",
                    ErrorKind::NewerVersion => explain_store(error.kind),
                    ErrorKind::TimedOut => "檢查救援庫逾時。請檢查磁碟後再試。",
                    ErrorKind::Exists => "救援庫與原庫位置重疊。請選擇獨立的救援庫資料夾。",
                    ErrorKind::NotFound => "找不到救援庫或完成記號。請選救援完成的新庫資料夾。",
                    _ => "無法確認救援庫完整。請選救援完成且不含連結的新庫資料夾。",
                };
                self.leave_rescue(Some(why));
            }
            Ok(Done::Rescued(rescued)) => {
                // The stop request may have arrived just after the new vault was finished.
                let words = (!self.late).then(|| (rescued.words(), rescued.brief()));
                self.use_rescued(rescued.place);
                match words {
                    Some((full, brief)) => {
                        self.screen = Screen::Notice(Notice::rescued(full, brief, rescued.key))
                    }
                    None => self.ask_rescued(true),
                }
            }
            Ok(Done::Made(library, key)) => {
                self.screen = Screen::Notice(Notice::key(key, new(library)));
            }
            Ok(Done::Found(found)) => {
                self.found = Some(Arc::new(found));
                // The way to unlock it stays as it was chosen.
                self.ask(self.asked, None);
            }
            Ok(Done::Restored(library, restored)) => {
                self.quick = None;
                self.found = None;
                // It is of the notes that were here before, which may be another vault.
                self.inbox = None;
                let (done, _) = restored.words();
                let work = new(library);
                let told = self.told_of_left(&format!("{done}。"));
                let said = restored.old.is_some().then_some(done);
                self.enter(work, true, false, said);
                if matches!(self.screen, Screen::Ask(_)) && self.kept.is_none() {
                    self.ask_locked(&told, None);
                }
            }
            Ok(Done::Shut(restored, error)) => {
                self.quick = None;
                self.found = None;
                // It is of the notes that were here before.
                self.inbox = None;
                let (done, _) = restored.words();
                let why = restored_but_shut(error.kind);
                let done = self.told_of_left(&format!("{done}。"));
                self.ask_telling(Ask::Password, &done, Some(&why));
            }
            Ok(Done::Stayed(error)) => self.refused("", error, true),
            Ok(Done::Ended(error)) => {
                // These are of the notes that were here before.
                self.quick = None;
                self.inbox = None;
                let done = self.told_of_left("上次的還原中途停了，現在已經完成。");
                self.refused(&done, error, false);
            }
            Ok(Done::Another(found)) => {
                let words = self.found.as_ref().map(|shown| shown.tell_switched(&found));
                self.found = Some(Arc::new(found));
                self.ask(self.asked, words);
            }
            Ok(Done::Unlocked(library, quick)) => {
                // Not if the computer slept meanwhile: its memory may be on the disk.
                let quick = quick.filter(|_| !self.late);
                let chosen = quick.is_some();
                let quick = quick.and_then(|quick| match quick {
                    Ok(quick) => Held::new(quick),
                    Err(error) => {
                        note("Quick", error.kind);
                        None
                    }
                });
                let lost = chosen && quick.is_none();
                match &mut self.quick {
                    Some(held) if self.asked == Ask::Quick => held.right(),
                    held => *held = quick,
                }
                let words = "短密碼這次沒有設定成功，鎖定後請用主密碼解鎖";
                self.opened(new(library), lost.then_some(words));
            }
            Ok(Done::Changed(Ok(library))) => {
                self.quick = None;
                self.opened(new(library), Some("主密碼已更改"));
                // Locked meanwhile: the old password no longer opens them.
                if matches!(self.screen, Screen::Ask(_)) && self.kept.is_none() {
                    self.ask_locked("主密碼已更改。", None);
                }
            }
            Ok(Done::Changed(Err(error))) => {
                // It was made under the old password.
                self.quick = None;
                let words = changed_but_shut(error.kind);
                self.ask(Ask::Password, Some(&words));
            }
            Ok(Done::Unchanged) => {
                let why = maybe_changed(ErrorKind::NewerVersion);
                let words = format!("{why}可按「取消」，用原主密碼或復原金鑰開啟檢視。");
                self.ask(self.asked, Some(&words));
            }
            Ok(Done::Unsure(error)) => {
                self.quick = None;
                let words = maybe_changed(error.kind);
                self.ask(Ask::Password, Some(&words));
            }
            Ok(Done::Same) => {
                if let Some(held) = self.quick.as_mut().filter(|_| self.asked == Ask::Quick) {
                    held.right();
                }
                if let Some(work) = self.kept.take() {
                    self.show(work);
                    if let Screen::Work(work) = &mut self.screen {
                        work.resume(Instant::now());
                    }
                }
            }
        }
    }

    /// Shows notes that were unlocked, unless there is something to read first. `said`
    /// is told either way.
    fn opened(&mut self, work: Box<Work>, said: Option<&str>) {
        match work.doubted() {
            // They were to be locked meanwhile, and what has to be read first would keep
            // them open. It is shown the next time.
            Some(_) if std::mem::take(&mut self.late) => {
                drop(work);
                self.ask_saying(said);
            }
            Some(which) => self.screen = Screen::Notice(Notice::older(which, said, work)),
            None => self.enter(work, true, false, said.map(str::to_owned)),
        }
    }

    /// Shows notes that were unlocked, after what a restore has to tell, if that was not
    /// dismissed. `said` is told for a moment.
    fn enter(&mut self, work: Box<Work>, write: bool, confirmed: bool, said: Option<String>) {
        match self.place.told() {
            // As above: it is shown the next time.
            Some(_) if std::mem::take(&mut self.late) => {
                drop(work);
                self.ask_saying(said.as_deref());
            }
            Some(words) => {
                let notice = Notice::left(&words, work, write, confirmed, said);
                self.screen = Screen::Notice(notice);
            }
            None => self.go_on(work, write, confirmed, said),
        }
    }

    /// Shows notes, and tells `said` for a moment.
    fn go_on(&mut self, work: Box<Work>, write: bool, confirmed: bool, said: Option<String>) {
        self.work(work, write, confirmed);
        if let (Screen::Work(work), Some(said)) = (&mut self.screen, said) {
            work.say(&said, Instant::now());
        }
    }

    /// `done` is what to say first of a restore. `old_layout` if it was refused only
    /// because an older layout could not be moved yet.
    fn refused(&mut self, done: &str, error: Error, old_layout: bool) {
        if error.kind == ErrorKind::LinkedData && self.kept.is_none() {
            return self.failed(error.kind, explain_store(error.kind));
        }
        if error.kind == ErrorKind::NewerVersion && self.asked.changes() {
            // Gate only offers Change on a closed vault, never over unsaved notes.
            debug_assert!(self.kept.is_none());
            return self.failed(error.kind, &maybe_changed(error.kind));
        }
        if self.asked.restores() {
            let why = match self.found.as_deref() {
                Some(found) => found.why(error.kind),
                None => explain_refused(error.kind, false),
            };
            let told = |place: &Place| {
                let close = match old_layout {
                    true => "請先關閉開著 FastNotes 資料夾的程式，再重新啟動 FastNotes。",
                    false => "",
                };
                match place.unfinished() {
                    true => format!(
                        "{done}{why}{close}還原尚未完成，請保留檔案。下次開啟程式會再檢查。"
                    ),
                    false => format!("{done}{why}{close}"),
                }
            };
            return match self.found {
                Some(_) => {
                    let why = told(&self.place);
                    self.ask(self.asked, Some(&why));
                }
                None => {
                    self.first();
                    let why = told(&self.place);
                    if let Screen::Ask(gate) = &mut self.screen {
                        gate.refuse(&why);
                    }
                }
            };
        }
        if self.asked == Ask::Quick && error.kind == ErrorKind::WrongSecretOrDamaged {
            let left = self.quick.as_mut().map_or(0, Held::missed);
            if left == 0 {
                self.quick = None;
                let words = "短密碼已經不能用，請輸入主密碼。";
                return self.ask(Ask::Password, Some(words));
            }
            let words = format!("短密碼不對，還可以試 {left} 次。");
            return self.ask(Ask::Quick, Some(&words));
        }
        if self.place.is_rescue()
            && self.kept.is_none()
            && matches!(error.kind, ErrorKind::Unusable | ErrorKind::Damaged)
        {
            note("Store", error.kind);
            return self.failed(error.kind, "這份救援庫已損壞，無法開啟。");
        }
        let why = explain_store(error.kind);
        match error.kind {
            // Something that another try can put right.
            ErrorKind::WrongSecretOrDamaged
            | ErrorKind::BadRecoveryKey
            | ErrorKind::PasswordTooShort
            | ErrorKind::Locked
            | ErrorKind::OutOfMemory
            | ErrorKind::Io => self.ask(self.asked, Some(why)),
            _ if self.kept.is_some() => self.ask(self.asked, Some(why)),
            _ => self.failed(error.kind, why),
        }
    }

    fn work(&mut self, mut work: Box<Work>, write: bool, confirmed: bool) {
        work.start(write, confirmed, Instant::now());
        self.show(work);
    }

    fn show(&mut self, work: Box<Work>) {
        self.rescue_key_hidden = false;
        self.count += 1;
        self.inbox = self.place.inbox(Some(work.header()));
        self.screen = Screen::Work(work);
        self.restyle();
        if std::mem::take(&mut self.late) {
            self.sleep();
        }
    }

    /// Goes on after a notice. True if the window is to be closed.
    fn noticed(&mut self, button: usize) -> bool {
        let busy = Screen::Busy("");
        match std::mem::replace(&mut self.screen, busy) {
            Screen::Notice(notice) => match notice.then {
                Then::Key(work) => self.work(work, true, false),
                Then::Rescued { .. } => self.ask_rescued(false),
                Then::Older(work) => self.enter(work, button == 1, true, None),
                Then::Left {
                    work,
                    write,
                    confirmed,
                    said,
                    ..
                } => {
                    self.place.dismiss();
                    self.go_on(work, write, confirmed, said);
                }
                Then::Close { .. } => {
                    let dialog = match button {
                        1 => Dialog::Restore,
                        2 => Dialog::Rescue,
                        3 => Dialog::OpenRescued,
                        _ => return true,
                    };
                    self.screen = Screen::Notice(notice);
                    self.ask_folder(dialog);
                }
            },
            other => self.screen = other,
        }
        false
    }

    /// Whether ending now cuts nothing off: there is no note or jotting that could not be
    /// stored, and no thread is at making or restoring notes or changing the password.
    fn settled(&self) -> bool {
        self.kept.is_none() && !self.jotted() && !matches!(self.screen, Screen::Busy(_))
    }

    /// The thread still has to finish before the window can be closed.
    fn stop_rescue(&mut self) {
        if let Some(rescue) = &self.rescue {
            rescue.stop.store(true, Ordering::Relaxed);
            self.screen = Screen::Busy("正在停止救援…");
        }
    }

    /// Stores and closes the notes. If they cannot be stored they are kept behind the
    /// password. A rescue never leaves its new key on the locked screen.
    fn lock(&mut self) {
        match std::mem::replace(&mut self.screen, Screen::Busy("")) {
            Screen::Work(work) => self.put_away(work),
            Screen::Busy(_) if self.rescue.is_some() => {
                self.late = true;
                self.stop_rescue();
            }
            Screen::Ask(gate) if gate.ask.rescues() => {
                gate.empty();
                self.screen = Screen::Ask(gate);
            }
            Screen::Notice(Notice {
                then: Then::Rescued { .. },
                ..
            }) => self.ask_rescued(true),
            Screen::Notice(Notice {
                then: Then::Older(_),
                ..
            }) => self.ask_again(None),
            Screen::Notice(Notice {
                then: Then::Left { said, .. },
                ..
            }) => self.ask_saying(said.as_deref()),
            other => {
                self.late = matches!(other, Screen::Busy(_));
                self.screen = other;
            }
        }
    }

    fn put_away(&mut self, mut work: Box<Work>) {
        let now = Instant::now();
        let stored = work.leave(now);
        work.mark(now);
        if stored {
            work.wipe();
            // Closed before the password can be asked for, as that opens it again.
            drop(work);
            self.ask_again(None);
        } else {
            // The key of the notes must not be in use long after this.
            work.stop_backups();
            work.veil();
            self.kept = Some(work);
            let words = "有一則筆記還沒存檔，內容仍留著。解鎖後會再存一次。";
            self.ask_again(Some(words));
        }
        self.renderer.clear_cache();
    }

    /// Asks for what the locked notes are unlocked with.
    fn ask_again(&mut self, words: Option<&str>) {
        self.ask_locked("", words);
    }

    /// Asks again, saying what was done and has not been seen.
    fn ask_saying(&mut self, said: Option<&str>) {
        let done = said.map(|said| format!("{said}。")).unwrap_or_default();
        self.ask_locked(&done, None);
    }

    fn ask_locked(&mut self, done: &str, words: Option<&str>) {
        let ask = match self.quick {
            Some(_) => Ask::Quick,
            None => Ask::Password,
        };
        self.ask_telling(ask, done, words);
    }

    /// Locks, and only the master password unlocks: the memory may go to the disk.
    fn sleep(&mut self) {
        self.quick = None;
        self.lock();
        if let Screen::Ask(gate) = &self.screen {
            if gate.ask == Ask::Quick {
                gate.clear();
                self.ask(Ask::Password, None);
            } else if gate.ask != Ask::Jot {
                gate.empty();
            }
        }
    }

    fn mouse(&mut self, event: Event) -> bool {
        match &mut self.screen {
            Screen::Ask(gate) => {
                if let Some(answer) = gate.mouse(&event) {
                    self.answered(answer);
                }
            }
            Screen::Busy(_) => {}
            Screen::Notice(notice) => {
                if let Some(button) = notice.mouse(&event) {
                    return self.noticed(button);
                }
            }
            Screen::Work(work) => {
                if work.mouse(&event, Instant::now()) {
                    self.lock();
                }
            }
        }
        false
    }

    /// A key for the widgets: whether it was used, and whether the window closes.
    fn key(&mut self, code: u16, ctrl: bool, shift: bool) -> (bool, bool) {
        let now = Instant::now();
        let hwnd = self.hwnd;
        if ctrl
            && VIRTUAL_KEY(code) == VK_L
            && (self.rescue.is_some()
                || matches!(
                    &self.screen,
                    Screen::Notice(Notice {
                        then: Then::Rescued { .. },
                        ..
                    })
                ))
        {
            self.lock();
            return (true, false);
        }
        match &mut self.screen {
            Screen::Ask(gate) => {
                let Some(key) = key_of(code).filter(|_| !ctrl) else {
                    return (false, false);
                };
                if gate.ask.rescues() && key == Key::Escape {
                    self.answered(Answer::Leave);
                    return (true, false);
                }
                // SAFETY: a window of this thread.
                let leave = || drop(unsafe { SetFocus(Some(hwnd)) });
                if let Some(answer) = gate.key(key, shift, leave) {
                    self.answered(answer);
                }
                (matches!(key, Key::Tab | Key::Enter), false)
            }
            Screen::Busy(_) if self.rescue.is_some() && VIRTUAL_KEY(code) == VK_ESCAPE => {
                self.stop_rescue();
                (true, false)
            }
            Screen::Busy(_) => (false, false),
            Screen::Notice(notice) => {
                let pressed = key_of(code).and_then(|key| notice.key_down(key, shift));
                (true, pressed.is_some_and(|button| self.noticed(button)))
            }
            Screen::Work(work) => {
                let used = match (ctrl, VIRTUAL_KEY(code)) {
                    (true, VK_N) => {
                        work.begin(now);
                        true
                    }
                    (true, VK_F) => {
                        work.look();
                        true
                    }
                    (true, VK_S) => {
                        work.save_now(now);
                        true
                    }
                    (true, VK_T) => {
                        work.plan();
                        true
                    }
                    (true, VK_K) => {
                        work.turn_kind();
                        true
                    }
                    (true, VK_R) => {
                        work.turn_relate(now);
                        true
                    }
                    (true, VK_H) => {
                        work.look_back(now);
                        true
                    }
                    (true, VK_E) => {
                        work.ask_export(now);
                        true
                    }
                    (true, VK_1) => {
                        work.turn_to(Side::Day);
                        true
                    }
                    (true, VK_2) => {
                        work.turn_to(Side::Notes);
                        true
                    }
                    (true, VK_3) => {
                        work.turn_team();
                        true
                    }
                    (true, VK_4) => {
                        work.go_sheet(false, now);
                        true
                    }
                    (true, VK_5) => {
                        work.go_sheet(true, now);
                        true
                    }
                    (true, VK_L) => {
                        self.lock();
                        true
                    }
                    (true, VK_Z) => work.undo_key(now),
                    (false, VK_DELETE) => work.delete_key(now),
                    (false, VK_F6) => {
                        work.switch();
                        true
                    }
                    (true, _) => false,
                    (false, _) => {
                        let Some(key) = key_of(code) else {
                            return (false, false);
                        };
                        let (used, lock) = work.key(key, shift, now);
                        if lock {
                            self.lock();
                        }
                        used
                    }
                };
                (used, false)
            }
        }
    }

    fn tick(&mut self) {
        if let Screen::Work(work) = &mut self.screen {
            work.tick(Instant::now());
        }
        // A message can be missed while the state is busy.
        self.landed();
        self.depart();
        self.backed();
        self.back_up();
        if let Screen::Busy(_) = self.screen {
            self.arrived();
        }
        let quiet = idle().min(self.unlocked.elapsed());
        if quiet >= IDLE {
            return self.lock();
        }
        let begins = quiet >= REST && !self.tidied;
        self.tidied = quiet >= REST;
        if let (true, Screen::Work(work)) = (begins, &mut self.screen) {
            // Nobody waits for the window meanwhile, and whoever comes back ends it.
            self.tidied = work.tidy(&|| idle() < REST);
        }
        if matches!(&self.screen, Screen::Work(work) if work.is_closed()) {
            self.lock();
        }
    }

    fn wheel(&mut self, screen: LPARAM, delta: i16) {
        if let Screen::Notice(notice) = &mut self.screen {
            notice.wheel(delta);
            return;
        }
        let mut at = POINT {
            x: i32::from(screen.0 as u16 as i16),
            y: i32::from((screen.0 >> 16) as u16 as i16),
        };
        // SAFETY: `at` outlives the call.
        let _ = unsafe { ScreenToClient(self.hwnd, &mut at) };
        if let Screen::Work(work) = &mut self.screen {
            let (x, y) = (at.x as f32 / self.scale, at.y as f32 / self.scale);
            work.wheel(x, y, f32::from(delta) / WHEEL_DELTA as f32);
        }
    }
}

/// How long keyboard and mouse have been quiet.
fn idle() -> Duration {
    let mut last = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: the structure knows its size and outlives the call.
    unsafe {
        if !GetLastInputInfo(&mut last).as_bool() {
            return Duration::ZERO;
        }
        Duration::from_millis(u64::from(GetTickCount().wrapping_sub(last.dwTime)))
    }
}

/// Local time less UTC, in milliseconds.
fn zone_ms() -> i64 {
    let mut zone = TIME_ZONE_INFORMATION::default();
    // SAFETY: `zone` outlives the call.
    let kind = unsafe { GetTimeZoneInformation(&mut zone) };
    let extra = if kind == DAYLIGHT {
        zone.DaylightBias
    } else {
        zone.StandardBias
    };
    -i64::from(zone.Bias + extra) * 60_000
}

/// Bytes of memory of this computer.
fn memory() -> u64 {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: the structure knows its size and outlives the call.
    let known = unsafe { GlobalMemoryStatusEx(&mut status) };
    known.map_or(0, |()| status.ullTotalPhys)
}

fn key_of(code: u16) -> Option<Key> {
    Some(match VIRTUAL_KEY(code) {
        VK_UP => Key::Up,
        VK_DOWN => Key::Down,
        VK_HOME => Key::Home,
        VK_END => Key::End,
        VK_PRIOR => Key::PageUp,
        VK_NEXT => Key::PageDown,
        VK_RETURN => Key::Enter,
        VK_TAB => Key::Tab,
        VK_SPACE => Key::Space,
        VK_ESCAPE => Key::Escape,
        _ => return None,
    })
}

/// Keys that belong to the window, whichever part has the keyboard. While an input
/// method is composing, the key code is not one of these.
fn take_key(message: &MSG) -> bool {
    if message.message != WM_KEYDOWN {
        return false;
    }
    let down = |key: VIRTUAL_KEY| {
        // SAFETY: no pointers.
        unsafe { GetKeyState(i32::from(key.0)) < 0 }
    };
    let code = message.wParam.0 as u16;
    // Set for a key that repeats.
    let repeated = message.lParam.0 & (1 << 30) != 0;
    if repeated && ignores_repeat(code, typing_in(message.hwnd)) {
        return true;
    }
    // Ctrl and Alt together write characters on some keyboards.
    let (ctrl, shift) = (down(VK_CONTROL) && !down(VK_MENU), down(VK_SHIFT));
    let (used, close) = with(|app| {
        let (used, close) = app.key(code, ctrl, shift);
        if used {
            app.refresh();
        }
        (used, close)
    })
    .unwrap_or_default();
    if close {
        shut();
    }
    used
}

/// What has the keyboard: all parts of the window but the note are lines.
fn typing_in(hwnd: HWND) -> Typing {
    match with(|app| (app.hwnd, app.panes.note)) {
        Some((_, note)) if hwnd == note => Typing::Note,
        Some((main, _)) if hwnd != main => Typing::Line,
        _ => Typing::Elsewhere,
    }
}

/// Ends the window. The state must not be borrowed.
fn shut() {
    if let Some(hwnd) = with(|app| app.hwnd) {
        // SAFETY: a window of this thread.
        let _ = unsafe { DestroyWindow(hwnd) };
    }
}

/// Asks before something is lost. The state must not be borrowed, as the window goes
/// on getting messages meanwhile.
fn agreed(hwnd: HWND, question: windows::core::PCWSTR) -> bool {
    let style = MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2;
    // SAFETY: both strings are static.
    unsafe { MessageBoxW(Some(hwnd), question, w!("FastNotes"), style) == IDYES }
}

/// Stores and closes, unless the user wants to stay.
fn close(hwnd: HWND) {
    enum Then {
        Stay,
        Shut,
        Ask(windows::core::PCWSTR),
    }
    const LOSES: Then = Then::Ask(w!("這則筆記還沒存檔，關閉後最近的修改會消失。仍要關閉嗎？"));
    // Kept as the button does it, without asking.
    if update(App::keep_jot) == Some(false) {
        let words = w!("記下的內容還沒存起來，關閉後會消失。仍要關閉嗎？");
        if !agreed(hwnd, words) {
            update(|app| app.jot.focus());
            return;
        }
    }
    let then = update(|app| match &mut app.screen {
        Screen::Busy(_) if app.rescue.is_some() => {
            app.stop_rescue();
            Then::Stay
        }
        // The vault that is being made has a recovery key that nobody has seen.
        // One that is being restored is moved to its place at the end. A new password
        // is written to several files.
        Screen::Busy(_) if app.asked == Ask::New || app.asked.restores() || app.asked.changes() => {
            Then::Stay
        }
        _ if app.kept.is_some() => LOSES,
        Screen::Work(work) => {
            let now = Instant::now();
            if !work.leave(now) {
                return LOSES;
            }
            work.mark(now);
            Then::Shut
        }
        Screen::Notice(Notice {
            then: gate::Then::Key(_) | gate::Then::Rescued { .. },
            ..
        }) => Then::Ask(w!("復原金鑰只會顯示這一次。確定已經抄下，要關閉嗎？")),
        _ => Then::Shut,
    });
    let shuts = match then {
        Some(Then::Shut) => true,
        Some(Then::Ask(words)) => agreed(hwnd, words),
        // Nothing can be stored while the state is busy.
        Some(Then::Stay) | None => false,
    };
    if shuts {
        shut();
    }
}

/// Asks where the open note is to go as a file, and writes it. If the notes were locked
/// meanwhile, nothing is written.
fn export(hwnd: HWND) {
    let open = with(|app| match &app.screen {
        Screen::Work(work) => work.to_export().map(|open| (open, app.place.clone())),
        _ => None,
    });
    let Some(((id, name), place)) = open.flatten() else {
        return;
    };
    match save::ask(hwnd, &name, save::note_kinds(place.templates())) {
        Ok(Some((path, choice))) => export_to(id, &path, choice),
        Ok(None) => {}
        Err(error) => no_dialog(&error),
    }
}

/// The same for the table of the tasks that are shown.
fn export_table(hwnd: HWND) {
    let shown = with(|app| match &app.screen {
        Screen::Work(work) => Some(work.home()),
        _ => None,
    });
    let Some(home) = shown.flatten() else {
        return;
    };
    let name = match home {
        Home::Mine => "我的工作總表",
        Home::Team => "團隊工作總表",
    };
    match save::ask(hwnd, name, save::table_kinds()) {
        Ok(Some((path, format))) => table_to(home, &path, format),
        Ok(None) => {}
        Err(error) => no_dialog(&error),
    }
}

fn table_to(home: Home, path: &Path, format: TableFormat) {
    update(|app| {
        if let Screen::Work(work) = &mut app.screen {
            work.export_table(home, path, format, Instant::now());
        }
    });
}

/// The same for the notes that are listed.
fn export_notes(hwnd: HWND) {
    match save::ask(hwnd, "筆記", save::archive_kinds()) {
        Ok(Some((path, format))) => notes_to(&path, format),
        Ok(None) => {}
        Err(error) => no_dialog(&error),
    }
}

fn notes_to(path: &Path, format: ArchiveFormat) {
    update(|app| {
        if let Screen::Work(work) = &mut app.screen {
            work.export_notes(path, format, Instant::now());
        }
    });
}

/// Asks for files with notes and brings them in.
fn bring_in(hwnd: HWND) {
    match open::ask(hwnd) {
        Ok(Some(paths)) => gather(paths, For::Notes),
        Ok(None) => {}
        Err(error) => no_dialog(&error),
    }
}

/// Asks for the folder the backups go to.
fn back_up_in(hwnd: HWND) {
    match open::ask_folder(hwnd, w!("備份用的資料夾")) {
        Ok(Some(path)) => back_up_to(&path),
        Ok(None) => {}
        Err(error) => no_dialog(&error),
    }
}

fn back_up_to(path: &Path) {
    update(|app| {
        if let Screen::Work(work) = &mut app.screen {
            work.take_backups(path, Instant::now());
        }
    });
}

/// Asks for the folder with the backup that all is to be restored from.
fn restore_in(hwnd: HWND) {
    if with(|app| app.offers_folder(Answer::Restore)) != Some(true) {
        return;
    }
    match open::ask_folder(hwnd, w!("放備份的資料夾")) {
        Ok(Some(path)) => drop(update(|app| app.restore_from(path))),
        Ok(None) => {}
        Err(error) => no_dialog(&error),
    }
}

/// Asking for a parent and choosing a completed vault are separate operations.
fn rescue_in(hwnd: HWND, which: Answer) {
    if with(|app| app.offers_folder(which)) != Some(true) {
        return;
    }
    let title = match which {
        Answer::Rescue => w!("選擇本機資料夾，將在其中另建「FastNotes-救援-未驗證」"),
        Answer::OpenRescued => w!("選擇已完成的救援庫資料夾"),
        _ => return,
    };
    match open::ask_folder(hwnd, title) {
        Ok(Some(path)) => drop(update(|app| app.rescue_folder(which, path))),
        Ok(None) => {}
        Err(error) => {
            fast_log::error("Dialog", error.code().0);
            update(|app| {
                if app.offers_folder(which) {
                    app.folder_refused("無法開啟選擇資料夾的視窗。");
                }
            });
        }
    }
}

/// Asks for the folder the team space is to be shared through.
fn share_in(hwnd: HWND) {
    match open::ask_folder(hwnd, w!("和同事共用的資料夾")) {
        Ok(Some(path)) => drop(update(|app| {
            if let Screen::Work(work) = &mut app.screen {
                work.take_folder(&path, Instant::now());
            }
        })),
        Ok(None) => {}
        Err(error) => no_dialog(&error),
    }
}

/// Asks for files that are to belong to the open note.
fn attach(hwnd: HWND) {
    match open::ask_any(hwnd) {
        Ok(Some(paths)) => gather(paths, For::Files),
        Ok(None) => {}
        Err(error) => no_dialog(&error),
    }
}

/// Asks where a file of the open note is to go, and writes it.
fn give_out(hwnd: HWND) {
    let wanted = with(|app| match &mut app.screen {
        Screen::Work(work) => work.wanted_file(),
        _ => None,
    });
    let Some((id, name)) = wanted.flatten() else {
        return;
    };
    match save::ask(hwnd, &name, save::any_kind()) {
        Ok(Some((path, ()))) => file_to(id, &path),
        Ok(None) => {}
        Err(error) => no_dialog(&error),
    }
}

fn file_to(id: Id, path: &Path) {
    update(|app| {
        if let Screen::Work(work) = &mut app.screen {
            work.give_out(id, path, Instant::now());
        }
    });
}

/// Files dropped on the open note are to belong to it; others, and folders, are notes to
/// be brought in.
fn dropped(paths: Vec<PathBuf>, at: POINT) {
    let on_note = with(|app| match &app.screen {
        Screen::Work(work) => work.over_note(at.x as f32 / app.scale, at.y as f32 / app.scale),
        _ => false,
    });
    let files = on_note == Some(true) && !paths.iter().any(|path| path.is_dir());
    gather(paths, if files { For::Files } else { For::Notes });
}

/// Has a thread read the files, which may take a while.
fn gather(paths: Vec<PathBuf>, what: For) {
    let (Some(first), more) = (paths.first().cloned(), paths.len() > 1) else {
        return;
    };
    let ready = update(|app| {
        let Screen::Work(work) = &mut app.screen else {
            return None;
        };
        let note = match what {
            For::Notes => work.brings_in(&first, more, Instant::now()).then_some(None),
            For::Files => work.takes_in(&first, more, Instant::now()).map(Some),
        };
        // Handles are plain numbers to other threads; posting to one is allowed.
        Some((
            note?,
            app.count,
            app.gathering.0.clone(),
            app.hwnd.0 as isize,
        ))
    });
    let Some((note, count, sender, window)) = ready.flatten() else {
        return;
    };
    std::thread::spawn(move || {
        let read = match note {
            None => Taken::Notes(import::gather(&paths)),
            Some(note) => Taken::Files(note, files::read(&paths)),
        };
        let _ = sender.send((count, read));
        let window = Some(HWND(window as *mut _));
        // SAFETY: no pointers are passed; a window that has gone is an error.
        let _ = unsafe { PostMessageW(window, GATHERED, WPARAM(0), LPARAM(0)) };
    });
}

#[track_caller]
fn no_dialog(error: &windows::core::Error) {
    fast_log::error("Dialog", error.code().0);
    let words = format!("無法開啟選檔視窗（{:08X}）", error.code().0);
    #[cfg(feature = "test-hooks")]
    eprintln!("{words} {error}");
    update(|app| {
        if let Screen::Work(work) = &mut app.screen {
            work.say(&words, Instant::now());
        }
    });
}

fn export_to(id: Id, path: &Path, choice: Choice) {
    update(|app| {
        if let Screen::Work(work) = &mut app.screen {
            work.export(id, path, choice, Instant::now());
        }
    });
}

extern "system" fn procedure(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let mouse = |make: fn(f32, f32) -> Event| {
        let close = update(|app| {
            let part = |shift: u32| f32::from((lparam.0 >> shift) as u16 as i16) / app.scale;
            app.mouse(make(part(0), part(16)))
        });
        if close == Some(true) {
            shut();
        }
    };
    match msg {
        WM_PAINT => {
            // Validated first, so that painting can ask for another frame.
            // SAFETY: a window of this thread.
            let _ = unsafe { ValidateRect(Some(hwnd), None) };
            let _ = with(App::paint);
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_GETMINMAXINFO if lparam.0 != 0 => {
            // SAFETY: with this message the parameter points to the sizes to fill in.
            let sizes = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
            if let Some((x, y)) = least(hwnd) {
                sizes.ptMinTrackSize = POINT { x, y };
            }
            return LRESULT(0);
        }
        WM_SIZE => drop(update(|_| ())),
        WM_MOUSEMOVE => {
            let mut track = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: `track` outlives the call.
            let _ = unsafe { TrackMouseEvent(&mut track) };
            mouse(Event::Move);
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            // SAFETY: a window of this thread.
            unsafe {
                SetCapture(hwnd);
                let _ = SetFocus(Some(hwnd));
            }
            mouse(if msg == WM_LBUTTONDOWN {
                Event::Down
            } else {
                Event::DoubleClick
            });
        }
        WM_LBUTTONUP => {
            mouse(Event::Up);
            // SAFETY: no pointers.
            let _ = unsafe { ReleaseCapture() };
        }
        WM_MOUSELEAVE => mouse(|_, _| Event::Leave),
        WM_CAPTURECHANGED => mouse(|_, _| Event::CaptureLost),
        WM_MOUSEWHEEL => {
            let delta = (wparam.0 >> 16) as u16 as i16;
            update(|app| app.wheel(lparam, delta));
        }
        WM_CHAR => {
            update(|app| match &mut app.screen {
                Screen::Work(work) => work.typed(wparam.0 as u16),
                _ => false,
            });
        }
        WM_TIMER => drop(update(App::tick)),
        ARRIVED => drop(update(App::arrived)),
        // Asked a second time while the dialog is up.
        // SAFETY: a window of this thread.
        DIALOG if !unsafe { IsWindowEnabled(hwnd) }.as_bool() => {}
        DIALOG if wparam.0 == Dialog::Note as usize => export(hwnd),
        DIALOG if wparam.0 == Dialog::Table as usize => export_table(hwnd),
        DIALOG if wparam.0 == Dialog::Notes as usize => export_notes(hwnd),
        DIALOG if wparam.0 == Dialog::Import as usize => bring_in(hwnd),
        DIALOG if wparam.0 == Dialog::Attach as usize => attach(hwnd),
        DIALOG if wparam.0 == Dialog::File as usize => give_out(hwnd),
        DIALOG if wparam.0 == Dialog::Folder as usize => share_in(hwnd),
        DIALOG if wparam.0 == Dialog::Backups as usize => back_up_in(hwnd),
        DIALOG if wparam.0 == Dialog::Restore as usize => restore_in(hwnd),
        DIALOG if wparam.0 == Dialog::Rescue as usize => rescue_in(hwnd, Answer::Rescue),
        DIALOG if wparam.0 == Dialog::OpenRescued as usize => rescue_in(hwnd, Answer::OpenRescued),
        LANDED => drop(update(App::landed)),
        BACKED => drop(update(App::backed)),
        GATHERED => drop(update(App::gathered)),
        WM_DROPFILES => {
            let (paths, at) = open::dropped(HDROP(wparam.0 as *mut _));
            dropped(paths, at);
            return LRESULT(0);
        }
        // Something was typed, or the keyboard went elsewhere: refreshing sees to it.
        window::NEWS | WM_COMMAND => drop(update(|_| ())),
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            let (dc, edit) = (HDC(wparam.0 as *mut _), Edit(HWND(lparam.0 as *mut _)));
            let brush = STYLES.with(|s| {
                let styles = s.try_borrow().ok()?;
                let styles = styles.as_ref()?;
                let title = edit == styles.title_edit;
                let style = if title { &styles.title } else { &styles.body };
                Some(style.colors(dc))
            });
            if let Some(brush) = brush {
                return LRESULT(brush.0 as isize);
            }
        }
        WM_DPICHANGED if lparam.0 != 0 && wparam.0 & 0xffff != 0 => {
            // SAFETY: with this message the parameter points to the suggested rectangle.
            let r = unsafe { *(lparam.0 as *const RECT) };
            let scale = f32::from(wparam.0 as u16) / 96.0;
            update(|app| {
                app.scale = scale;
                window::rescale(scale);
                app.restyle();
            });
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            // SAFETY: a window of this thread, and no borrow is held.
            let _ = unsafe { SetWindowPos(hwnd, None, r.left, r.top, w, h, SWP_NOZORDER) };
            return LRESULT(0);
        }
        WM_SYSCOLORCHANGE | WM_SETTINGCHANGE | WM_THEMECHANGED => {
            update(App::restyle);
            if let Some(note) = with(|app| app.panes.note) {
                // Only windows without a parent are told by the system.
                // SAFETY: a window of this thread; its procedure reads no pointer.
                unsafe { SendMessageW(note, WM_SYSCOLORCHANGE, None, None) };
            }
        }
        WM_WTSSESSION_CHANGE if wparam.0 as u32 == WTS_SESSION_LOCK => drop(update(App::lock)),
        WM_POWERBROADCAST if wparam.0 as u32 == PBT_APMSUSPEND => drop(update(App::sleep)),
        // The session ends in a moment: there is no time to ask.
        WM_ENDSESSION if wparam.0 != 0 => {
            let settled = update(|app| {
                app.keep_jot();
                app.sleep();
                app.settled()
            });
            // With something cut off this is no plain end.
            if settled == Some(true) {
                fast_log::end();
            }
        }
        WM_CLOSE => {
            close(hwnd);
            return LRESULT(0);
        }
        WM_DESTROY => {
            // SAFETY: a window of this thread.
            unsafe {
                let _ = WTSUnRegisterSessionNotification(hwnd);
                PostQuitMessage(0);
            }
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: the arguments are the ones received.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// The least size of the window where it is now, by [`least_window`].
fn least(hwnd: HWND) -> Option<(i32, i32)> {
    // SAFETY: a window of this thread, and the structures outlive the calls.
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        let mut border = RECT::default();
        let style = WINDOW_STYLE(GetWindowLongPtrW(hwnd, GWL_STYLE) as u32);
        let none = WINDOW_EX_STYLE::default();
        AdjustWindowRectExForDpi(&mut border, style, false, none, dpi).ok()?;
        let screen = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut about = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(screen, &mut about).ok().ok()?;
        let work = about.rcWork;
        Some(least_window(
            dpi,
            (border.right - border.left, border.bottom - border.top),
            (work.right - work.left, work.bottom - work.top),
        ))
    }
}

/// Makes the window, not yet shown, for the vault below a folder.
pub fn create(root: &Path) -> Result<HWND> {
    // SAFETY: plain window setup; every string is static, and the window procedure has
    // the right signature.
    let (hwnd, instance) = unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = HINSTANCE::from(GetModuleHandleW(None)?);
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: w!("FastNotes"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class.lpszClassName,
            w!("FastNotes"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            Some(instance),
            None,
        )?;
        // Without this the notes lock by the time that passes alone.
        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        // Computers that sleep while they stay connected tell only who asked. The window
        // is there until the program ends, and so is this.
        let _ = RegisterSuspendResumeNotification(HANDLE(hwnd.0), DEVICE_NOTIFY_WINDOW_HANDLE);
        DragAcceptFiles(hwnd, true);
        (hwnd, instance)
    };
    let edit = |secret| Edit::new(hwnd, instance, secret);
    let secrets = [edit(true)?, edit(true)?, edit(true)?];
    let jot = edit(false)?.long();
    let panes = Panes {
        main: hwnd,
        search: edit(false)?,
        title: edit(false)?,
        task: [edit(false)?.long(), edit(false)?],
        kind: edit(false)?,
        relate: edit(false)?,
        share: edit(false)?.long(),
        note: window::create_in(Some(hwnd), String::new(), Names::default(), None)?,
    };
    window::with_view(|view| (view.links, view.locked) = (true, true));
    // SAFETY: a window of this thread.
    let scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
    let (sender, arrived) = channel();
    let mut app = App {
        hwnd,
        renderer: Renderer::new()?,
        // SAFETY: no pointers.
        d2d: unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? },
        target: None,
        redraws: Redraws::default(),
        theme: current_theme(),
        scale,
        place: Place::new(root, memory()),
        secrets,
        jot,
        panes,
        screen: Screen::Busy(""),
        kept: None,
        carried: Rc::default(),
        quick: None,
        inbox: None,
        late: false,
        asked: Ask::Password,
        sender,
        arrived,
        gathering: channel(),
        landing: channel(),
        away: false,
        backing: channel(),
        found: None,
        rescue: None,
        rescue_key_hidden: false,
        count: 0,
        unlocked: Instant::now(),
        tidied: false,
    };
    app.restyle();
    app.first();
    APP.with(|a| *a.borrow_mut() = Some(app));
    let px = |v: f32| (v * scale) as i32;
    // SAFETY: a window of this thread, and no borrow is held.
    unsafe {
        let flags = SWP_NOMOVE | SWP_NOZORDER;
        SetWindowPos(hwnd, None, 0, 0, px(1080.0), px(720.0), flags)?;
    }
    Ok(hwnd)
}

/// Hands on one message, keys of the window first.
pub fn dispatch(message: &MSG) {
    if !take_key(message) {
        // SAFETY: the message outlives the calls.
        unsafe {
            let _ = TranslateMessage(message);
            DispatchMessageW(message);
        }
    }
}

/// Lets go of the state once the window has gone, the notes included.
pub fn end() {
    APP.with(|a| a.borrow_mut().take());
    STYLES.with(|s| s.borrow_mut().take());
}

/// Opens the notes of this user and runs until the window is closed.
pub fn open() -> std::result::Result<(), String> {
    let root = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let root = root
        .filter(|path| path.is_absolute())
        .ok_or("LOCALAPPDATA is not set")?;
    let root = root.join("FastNotes");
    // Without it the notes work as well. Crashes are noted by what `leave_no_copy` set.
    fast_log::start(&root, env!("FAST_VERSION"));
    let run = || -> Result<()> {
        let hwnd = create(&root)?;
        // SAFETY: a window of this thread, and `message` outlives the calls.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWDEFAULT);
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                dispatch(&message);
            }
        }
        end();
        Ok(())
    };
    let result = run();
    if let Err(error) = &result {
        fast_log::error("Window", error.code().0);
    }
    fast_log::end();
    result.map_err(|e| e.to_string())
}

/// What the window shows, for tests.
#[cfg(feature = "test-hooks")]
pub fn showing() -> &'static str {
    let name = |app: &mut App| match &app.screen {
        Screen::Ask(gate) => match gate.ask {
            Ask::New => "new",
            Ask::Password => "password",
            Ask::Recovery => "recovery",
            Ask::Quick => "quick",
            Ask::Restore | Ask::RestoreKey => "restore",
            Ask::Rescue | Ask::RescueKey => "rescue",
            Ask::Change | Ask::ChangeByKey => "change",
            Ask::Jot => "jot",
        },
        Screen::Busy(_) => "busy",
        Screen::Notice(notice) => match notice.then {
            Then::Key(_) => "key",
            Then::Rescued { .. } => "rescued",
            Then::Older(_) => "older",
            Then::Left { .. } => "left",
            Then::Close { .. } => "failed",
        },
        Screen::Work(_) => "notes",
    };
    with(name).unwrap_or("nothing")
}

/// Whether the end of the session now would be a plain end, for tests.
#[cfg(feature = "test-hooks")]
pub fn settled() -> Option<bool> {
    with(|app| app.settled())
}

/// The controls of the window for tests: two for secrets, search, title, note, a new
/// task, words for one, what the note is, what it belongs with, sharing, a third for secrets
/// and what is jotted down.
#[cfg(feature = "test-hooks")]
pub fn controls() -> Option<[HWND; 12]> {
    with(|app| {
        let [first, again, third] = app.secrets;
        let Panes {
            search,
            title,
            note,
            task: [add, say],
            kind,
            relate,
            share,
            ..
        } = app.panes;
        [
            first.0, again.0, search.0, title.0, note, add.0, say.0, kind.0, relate.0, share.0,
            third.0, app.jot.0,
        ]
    })
}

/// Writes the open note to a file, for tests, without the dialog.
#[cfg(feature = "test-hooks")]
pub fn export_open(path: &Path, choice: Choice) {
    let open = with(|app| match &app.screen {
        Screen::Work(work) => work.to_export(),
        _ => None,
    });
    if let Some((id, _)) = open.flatten() {
        export_to(id, path, choice);
    }
}

/// Writes the tasks of the shown side to a file, for tests, without the dialog.
#[cfg(feature = "test-hooks")]
pub fn export_tasks(path: &Path, format: TableFormat) {
    let shown = with(|app| match &app.screen {
        Screen::Work(work) => Some(work.home()),
        _ => None,
    });
    if let Some(home) = shown.flatten() {
        table_to(home, path, format);
    }
}

/// Writes the listed notes to a file, for tests, without the dialog.
#[cfg(feature = "test-hooks")]
pub fn export_listed(path: &Path, format: ArchiveFormat) {
    notes_to(path, format);
}

/// Takes a folder for the backups, for tests, without the dialog.
#[cfg(feature = "test-hooks")]
pub fn back_up_into(path: &Path) {
    back_up_to(path);
}

/// Set by [`refuse_next_opening`].
#[cfg(feature = "test-hooks")]
static UNOPENED: AtomicBool = AtomicBool::new(false);

/// Has the notes not open after the next restore or change of the password, for tests.
#[cfg(feature = "test-hooks")]
pub fn refuse_next_opening() {
    UNOPENED.store(true, Ordering::Relaxed);
}

/// What tells the backup that is going on to stop, for tests.
#[cfg(feature = "test-hooks")]
pub fn backup_stop() -> Option<Arc<AtomicBool>> {
    with(|app| match &app.screen {
        Screen::Work(work) => Some(work.backup_stop()),
        _ => None,
    })
    .flatten()
}

/// The words of a form, or the line under the title of the notes, for tests.
#[cfg(feature = "test-hooks")]
pub fn told() -> Option<String> {
    with(|app| match &app.screen {
        Screen::Ask(gate) => Some(gate.told()),
        Screen::Work(work) => work.said().map(|(words, _)| words),
        Screen::Notice(notice) => Some(notice.told()),
        _ => None,
    })
    .flatten()
}

/// See [`Work::told_box`].
#[cfg(feature = "test-hooks")]
pub fn told_box() -> Option<([f32; 4], f32, [f32; 4])> {
    with(|app| match &app.screen {
        Screen::Work(work) => Some(work.told_box()),
        _ => None,
    })
    .flatten()
}

/// See [`Notice::places`].
#[cfg(feature = "test-hooks")]
pub fn notice_places() -> Option<Vec<[f32; 4]>> {
    with(|app| match &app.screen {
        Screen::Notice(notice) => Some(notice.places()),
        _ => None,
    })
    .flatten()
}

/// See [`Gate::places`].
#[cfg(feature = "test-hooks")]
pub fn gate_places() -> Option<([f32; 4], f32, [f32; 4])> {
    with(|app| match &app.screen {
        Screen::Ask(gate) => Some(gate.places()),
        _ => None,
    })
    .flatten()
}

/// What is said for a moment, for tests.
#[cfg(feature = "test-hooks")]
pub struct Noticed {
    /// The words of the toast.
    pub toast: Option<String>,
    /// Those of the box above it, empty without one.
    pub words: String,
    /// Whether the box holds them as secret.
    pub secret: bool,
    /// Where the box is, the line under the title and the left column, each as left, top,
    /// width and height.
    pub places: [[f32; 4]; 3],
    /// How high all of the words of the box are.
    pub needed: f32,
}

#[cfg(feature = "test-hooks")]
/// What is said now.
pub fn noticed() -> Option<Noticed> {
    with(|app| match &app.screen {
        Screen::Work(work) => {
            let (toast, words, secret, places, needed) = work.noticed()?;
            let places = places.map(|r| [r.x, r.y, r.w, r.h]);
            Some(Noticed {
                toast,
                words,
                secret,
                places,
                needed,
            })
        }
        _ => None,
    })
    .flatten()
}

/// Says something as the notes do, for tests.
#[cfg(feature = "test-hooks")]
pub fn say(words: &str, action: Option<&str>, secret: bool) {
    update(|app| {
        if let Screen::Work(work) = &mut app.screen {
            let now = Instant::now();
            if secret {
                work.toast.show_sensitive(words, action, now);
            } else {
                work.toast.show(words, action, now);
            }
        }
    });
}

/// See [`Work::past_note`].
#[cfg(feature = "test-hooks")]
pub fn past_note() -> Option<(String, [f32; 4], f32)> {
    with(|app| match &app.screen {
        Screen::Work(work) => Some(work.past_note()),
        _ => None,
    })
    .flatten()
}

/// Takes a folder with backups to restore from, for tests, without the dialog.
#[cfg(feature = "test-hooks")]
pub fn restore_out_of(path: &Path) {
    update(|app| app.restore_from(path.to_path_buf()));
}

/// Whether the two rescue buttons are offered, for tests.
#[cfg(feature = "test-hooks")]
pub fn rescue_choices() -> (bool, bool) {
    with(|app| {
        (
            app.offers_folder(Answer::Rescue),
            app.offers_folder(Answer::OpenRescued),
        )
    })
    .unwrap_or_default()
}

/// Whether the key is on screen, for tests. Never copies its contents.
#[cfg(feature = "test-hooks")]
pub fn key_visible() -> bool {
    with(|app| matches!(&app.screen, Screen::Notice(notice) if notice.key_visible()))
        .unwrap_or(false)
}

/// Takes the parent chosen for a rescue, for tests, without the dialog.
#[cfg(feature = "test-hooks")]
pub fn rescue_into(path: &Path) {
    update(|app| app.rescue_folder(Answer::Rescue, path.to_path_buf()));
}

/// Takes an earlier rescue to open, for tests, without the dialog.
#[cfg(feature = "test-hooks")]
pub fn open_rescued(path: &Path) {
    update(|app| app.rescue_folder(Answer::OpenRescued, path.to_path_buf()));
}

/// Brings in files, for tests, without the dialog.
#[cfg(feature = "test-hooks")]
pub fn import_files(paths: Vec<PathBuf>) {
    gather(paths, For::Notes);
}

/// Drops files on the open note, for tests.
#[cfg(feature = "test-hooks")]
pub fn drop_files(paths: Vec<PathBuf>) {
    let place = with(|app| match &app.screen {
        Screen::Work(work) => work.note_place(app.scale),
        _ => POINT::default(),
    });
    dropped(paths, place.unwrap_or_default());
}

/// Writes the file that is asked for, for tests, without the dialog.
#[cfg(feature = "test-hooks")]
pub fn export_file(id: Id, path: &Path) {
    file_to(id, path);
}

/// How many notes are stored, for tests.
#[cfg(feature = "test-hooks")]
pub fn stored() -> Option<usize> {
    with(|app| match &app.screen {
        Screen::Work(work) => Some(work.stored()),
        _ => None,
    })
    .flatten()
}

/// What the page about the backups shows, for tests.
#[cfg(feature = "test-hooks")]
pub fn backing() -> Option<Page> {
    with(|app| match &app.screen {
        Screen::Work(work) => Some(work.backing()),
        _ => None,
    })
    .flatten()
}

/// How this computer stands towards the others, what the page about it shows and in how
/// many notes there is something to choose, for tests.
#[cfg(feature = "test-hooks")]
pub fn sharing() -> Option<(Standing, Page, usize)> {
    with(|app| match &app.screen {
        Screen::Work(work) => Some(work.sharing()),
        _ => None,
    })
    .flatten()
}
