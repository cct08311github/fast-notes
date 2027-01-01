//! Where the vault is on this computer, and making and unlocking it. These take
//! about a second, so call them off the window's thread.

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use fastnotes_core::id::Id;
use fastnotes_note::library::{new_id, Library, SaveError};
use fastnotes_note::{Personal, Shared, Space, Team};
use fastnotes_team::seat::SeatKeys;
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng, SystemClock, SystemRng};
use fastnotes_vault::header::{
    change_password, check_password, check_quick, check_recovery, new_personal, new_rescue,
    new_team, open_team, open_with_password_again, open_with_quick_again, open_with_recovery,
    Derived, Header, HeaderPaths, Unlocked,
};
use fastnotes_vault::inbox::{Inbox, MAX_FILE, MOST};
use fastnotes_vault::keys::{Argon2Params, MasterKey};
use fastnotes_vault::open::{self, create, Layout};
use fastnotes_vault::quick::Quick;
use fastnotes_vault::real_disk::{Lock, RealDisk};
use fastnotes_vault::recovery::RecoveryKey;
use fastnotes_vault::{backup::Backup, Error, ErrorKind};
use zeroize::Zeroizing;

use crate::backup::{lost, Found};
use crate::desk::{explain_store, note, Desk};
use crate::vaults::{is_archived, Vaults};

mod rescue;
pub use rescue::Rescued;
mod stage;
use stage::Stage;

/// Serializes creation, layout moves and whole restores.
const RESTORES: &str = "restore.lock";
/// What a restore has to tell, until it is dismissed. In `restoring` it says that all of
/// the copy is there, and its first line names the folder for what is here now.
const RECORD: &str = "restored";
/// A damaged record retained for inspection, never a pending restore.
const RETIRED: &str = "restored.invalid";
/// Names reserved for copies kept before reusing restoring. Unlike the
/// restore result this survives even a failure before the new data is ready.
const KEPT: &str = "restore.kept";
const KEPT_HEADER: &str = "FastNotes kept folders 1\n";
/// The mark of an older version, in `restoring`: it moved three folders one by one. In it
/// is the name of the folder for what was here before.
const WHOLE: &str = "whole";
/// The most of a record that is read.
const MOST_RECORD: u64 = 64 * 1024;
/// The longest name of the folder of a vault that a record may give.
const MOST_FOLDER: usize = 64;
/// The most restores that one record tells of.
const MOST_SECTIONS: usize = 8;
/// Said of a record that cannot be read.
const UNREAD: &str = "上次還原的紀錄讀不出來，可能有內容沒有帶過來。請保留 FastNotes 資料夾裡的 before-restore- 開頭的資料夾，不要刪除";
/// The folders of the notes, the vault first.
const PARTS: [&str; 3] = ["vault", "spaces", "anchors"];
/// What is left as a file where the vault was, so that an older version does not offer to
/// make new notes.
const MOVED: &str = "筆記已移到 data 資料夾，請用新版 FastNotes 開啟。";
/// What the name of that folder begins with.
const ASIDE: &str = "before-restore-";
/// In the folder of a space while its vault is made and its key is not yet kept.
const MAKING: &str = "making";
/// In the folder of a space whose vault a restore could not bring back.
const LOST: &str = "lost";
/// How many of a kind are named among what did not come along.
const MOST_NAMED: usize = 3;
/// How many templates are offered.
const MOST_TEMPLATES: usize = 20;
/// The templates there are at first.
const TEMPLATES: [(&str, &[u8]); 3] = [
    (
        "週報.docx",
        include_bytes!("../../../docs/templates/週報.docx"),
    ),
    (
        "月報.docx",
        include_bytes!("../../../docs/templates/月報.docx"),
    ),
    (
        "會議紀錄.docx",
        include_bytes!("../../../docs/templates/會議紀錄.docx"),
    ),
];

/// A vault that was unlocked, of which nothing is read yet.
pub struct Opened {
    lock: Lock,
    folders: rescue::Folders,
    layout: Layout,
    unlocked: Unlocked,
}

/// The folders of the program.
#[derive(Clone, Debug)]
pub struct Place {
    root: PathBuf,
    /// The folder with the notes: `data` below the root, or the root itself.
    data: PathBuf,
    /// An older layout that could not be moved into `data` yet.
    stayed: bool,
    /// A completed rescue chosen explicitly, only for this session.
    rescued_id: Option<[u8; 16]>,
    vault: PathBuf,
    /// One folder for each team space, named like its vault.
    spaces: PathBuf,
    anchors: PathBuf,
    /// Word files of the user to export into.
    templates: PathBuf,
    /// Bytes of memory of this computer.
    memory: u64,
}

/// What came of [`Place::restore`].
#[derive(Debug, PartialEq, Eq)]
pub struct Restored {
    /// The folder with what was here, if there was anything.
    pub old: Option<PathBuf>,
    /// How many jottings that are in no note yet are only there.
    pub jots_left: usize,
    /// The jottings that were here could not be looked through at all.
    pub jots_unread: bool,
    /// The folders of vaults that were made since the backup, which the restored notes
    /// have no key for.
    pub newer: Vec<String>,
    /// The team vaults that were here could not be looked through.
    pub spaces_unread: bool,
    /// Team spaces that are not there now: the backup did not have them, and they could
    /// not be taken from what was here. Each with the name of its folder among those
    /// that were moved aside, if it was here.
    pub missing: Vec<Option<String>>,
    /// The folders of vaults that are only kept, which were here and are not now.
    pub old_left: Vec<String>,
    /// It was begun by an older version, so it is not known what did not come along.
    pub unclear: bool,
}

/// Why [`Place::restore`] did not restore.
#[derive(Debug, PartialEq, Eq)]
pub struct Unrestored {
    /// What went wrong.
    pub kind: ErrorKind,
    /// Set if an earlier restore that had stopped half way was ended on the way. The
    /// notes are then other ones than before.
    pub ended: bool,
    /// It was refused only because an older layout could not be moved yet.
    pub old_layout: bool,
}

impl From<Error> for Unrestored {
    fn from(error: Error) -> Self {
        Unrestored {
            kind: error.kind,
            ended: false,
            old_layout: false,
        }
    }
}

impl Restored {
    /// What to say: that it was restored and where what was here is, and what did not
    /// come along.
    pub fn words(&self) -> (String, Option<String>) {
        let name = |old: &PathBuf| old.file_name().unwrap_or_default().to_string_lossy().into();
        let old: Option<String> = self.old.as_ref().map(name);
        let done = match &old {
            Some(name) => format!("已還原。原來的檔案留在 FastNotes 資料夾的 {name}"),
            None => "已還原".into(),
        };
        let mut left = Vec::new();
        let kept = old.as_deref().unwrap_or("原來的資料夾");
        // After the first few of a kind the rest are only counted.
        let more = |all: usize, left: &mut Vec<String>| {
            if all > MOST_NAMED {
                let rest = all - MOST_NAMED;
                left.push(format!("另外還有 {rest} 個，都在 {kept} 的 spaces 裡"));
            }
        };
        for gone in self.missing.iter().take(MOST_NAMED) {
            let files = match (&old, gone) {
                (Some(old), Some(space)) => {
                    format!("原來的檔案在 {old} 的 spaces\\{space}")
                }
                _ => "這台電腦上沒有可以帶回的檔案".into(),
            };
            left.push(format!("備份裡沒有一個團隊空間，沒有還原它。{files}"));
        }
        // These may have no files here, so no folder is named for the rest.
        if self.missing.len() > MOST_NAMED {
            let rest = self.missing.len() - MOST_NAMED;
            left.push(format!("另外還有 {rest} 個團隊空間也沒有還原"));
        }
        if !self.missing.is_empty() {
            left.push("到「共用」頁可以貼邀請重新加入，或另建一個".into());
        }
        if old.is_some() {
            for name in self.old_left.iter().take(MOST_NAMED) {
                left.push(format!(
                    "舊的團隊資料沒有帶過來，原檔在 {kept} 的 spaces\\{name}"
                ));
            }
            more(self.old_left.len(), &mut left);
        }
        for name in self.newer.iter().take(MOST_NAMED) {
            left.push(format!(
                "有備份之後才有的團隊資料沒有帶過來，原檔在 {kept} 的 spaces\\{name}"
            ));
        }
        more(self.newer.len(), &mut left);
        if self.spaces_unread {
            left.push("原本的團隊資料讀不到，可能有沒帶過來的".into());
        }
        let old_teams = old.is_some() && !self.old_left.is_empty();
        if !self.newer.is_empty() {
            left.push("打開備份之後才有的團隊資料，金鑰只在還原前的筆記裡".into());
        }
        let mut keep = old_teams || !self.newer.is_empty() || self.spaces_unread;
        if self.jots_unread {
            left.push(format!(
                "鎖定時記下的內容讀不到，可能沒有帶過來，原檔在 {kept} 的 vault\\inbox"
            ));
        }
        let count = self.jots_left;
        if count > 0 {
            left.push(format!(
                "有 {count} 則鎖定時記下的內容沒有帶過來，還在原來的資料夾裡"
            ));
        }
        if self.unclear && old.is_some() {
            left.push("還原前的團隊資料或鎖定時記下的內容可能有沒帶過來的".into());
            keep = true;
        }
        if keep {
            left.push(format!("請保留整個 {kept}，不要刪除"));
        }
        (done, (!left.is_empty()).then(|| left.join("。")))
    }
}

/// The notes of this computer, held for this program alone.
pub type Notes = Vaults<RealDisk>;

/// What unlocks the vault.
pub enum Secret {
    /// The master password.
    Password(Zeroizing<String>),
    /// The recovery key as typed.
    Recovery(Zeroizing<String>),
    /// A short password, and what [`Place::quick`] made with it.
    Quick(Quick, Zeroizing<String>),
}

#[track_caller]
pub(crate) fn failed(error: std::io::Error) -> Error {
    fast_log::error("Place", &error);
    ErrorKind::Io.into()
}

/// Copies one jotting. It is not taken along as it is on the disk, as it could be read-only.
fn bring(from: &Path, to: &Path, stage: &mut Stage<'_>) -> std::io::Result<()> {
    let mut bytes = Vec::new();
    let most = MAX_FILE as u64 + 1;
    File::open(from)?.take(most).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FILE {
        return Err(std::io::ErrorKind::FileTooLarge.into());
    }
    let mut file = stage.create_new(to).map_err(std::io::Error::other)?;
    let written = file.write_all(&bytes).and_then(|()| file.sync_all());
    if written.is_err() {
        drop(file);
        let _ = stage.remove(to);
    }
    written
}

impl Place {
    /// The vault below this folder, such as `%LOCALAPPDATA%\FastNotes`.
    pub fn new(root: &Path, memory: u64) -> Self {
        Place::with(root, root.join("data"), memory)
    }

    /// A folder that has `vault`, `spaces` and `anchors` directly in it: the copy that a
    /// restore makes, what was set aside, a rescued vault, and an older layout that could
    /// not be moved.
    pub fn of(folder: &Path, memory: u64) -> Self {
        Place::with(folder, folder.to_path_buf(), memory)
    }

    fn with(root: &Path, data: PathBuf, memory: u64) -> Self {
        Place {
            root: root.to_path_buf(),
            stayed: false,
            rescued_id: None,
            vault: data.join("vault"),
            spaces: data.join("spaces"),
            anchors: data.join("anchors"),
            templates: root.join("templates"),
            data,
            memory,
        }
    }

    /// Whether this is an older layout that could not be moved into `data`.
    pub fn is_old_layout(&self) -> bool {
        self.stayed
    }

    /// The Word files that notes can be filled into, by name. The first time there are
    /// some to begin with; after that the folder is the user's.
    pub fn templates(&self) -> Vec<PathBuf> {
        if std::fs::create_dir(&self.templates).is_ok() {
            for (name, content) in TEMPLATES {
                // Without them there is still the other way to export.
                let _ = std::fs::write(self.templates.join(name), content);
            }
        }
        let files = std::fs::read_dir(&self.templates).into_iter().flatten();
        let files = files.flatten().map(|file| file.path());
        let mut files: Vec<PathBuf> = files
            .filter(|path| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                // Word keeps a file of that kind next to one that is open.
                let word = name.to_lowercase().ends_with(".docx");
                word && !name.starts_with("~$") && path.is_file()
            })
            .collect();
        files.sort();
        files.truncate(MOST_TEMPLATES);
        files
    }

    /// Whether this whole path is where the notes are, or has them in it.
    pub(crate) fn holds(&self, path: &Path) -> bool {
        let root = self.root.canonicalize();
        root.is_ok_and(|root| path.starts_with(&root) || root.starts_with(path))
    }

    /// Whether a folder is on the disk of the notes, as far as its name tells.
    pub(crate) fn shares_disk(&self, folder: &Path) -> bool {
        use std::ffi::OsString;
        use std::path::{Component, Prefix};

        let start = |path: &Path| {
            let Component::Prefix(prefix) = path.components().next()? else {
                return None;
            };
            // A resolved rescue path can have a verbatim drive prefix,
            // while the backup picker returns the ordinary spelling.
            Some(match prefix.kind() {
                Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                    OsString::from(format!("{}:", char::from(drive).to_ascii_lowercase()))
                }
                _ => prefix.as_os_str().to_ascii_lowercase(),
            })
        };
        start(&self.root).is_some_and(|here| start(folder) == Some(here))
    }

    /// What to go on with after [`Place::restore`] said that the secret is wrong for what
    /// was found: see [`Found::opened_by`]. If the secret does open it, it is damaged.
    pub fn another(&self, found: &Found, secret: &Secret) -> Result<Found, Error> {
        found.another(secret, self.memory)
    }

    /// Puts what is in a backup in the place of what is here. Until all of it is copied and
    /// checked, nothing changes.
    pub fn restore(&self, found: &Found, secret: &Secret) -> Result<Restored, Unrestored> {
        self.put_back(found, secret, &mut real)
            .inspect_err(|error| lost(&Error::new(error.kind)))
    }

    /// What [`Place::restore`] does, with these steps.
    fn put_back(
        &self,
        found: &Found,
        secret: &Secret,
        steps: &mut dyn Steps,
    ) -> Result<Restored, Unrestored> {
        let (backup, from) = found.backup();
        // Nothing here changes for a wrong secret.
        let own = found.unlock(secret, self.memory)?;
        // An older layout is moved when the program starts, before anything else.
        if self.data == self.root {
            return Err(Unrestored {
                kind: ErrorKind::Io,
                ended: false,
                old_layout: self.is_old_layout(),
            });
        }
        std::fs::create_dir_all(&self.root).map_err(|e| failed(e))?;
        let _alone = RealDisk.lock(&self.root.join(RESTORES))?;
        self.restore_paths()?;
        // One that stopped half way is ended first, before reusing its location.
        let ended = self.finish(steps)?;
        let refused = |kind| Unrestored {
            kind,
            ended,
            old_layout: false,
        };
        if self.pending_copy().map_err(|e| refused(e.kind))? {
            return Err(refused(ErrorKind::Io));
        }
        self.put_over(backup, from, own, steps)
            .map_err(|error| refused(error.kind))
    }

    /// The rest of [`Place::put_back`], once no restore is left half done.
    fn put_over(
        &self,
        backup: &Backup,
        from: &Path,
        own: Unlocked,
        steps: &mut dyn Steps,
    ) -> Result<Restored, Error> {
        let (lock, folders) = self.lock_vault(&mut RealDisk, true)?;
        let had = self.has_notes()?;
        let there = self.next();
        self.clear_next(steps)?;
        let mut stage = Stage::begin(&there.root)?;
        let ready = self.prepare(backup, from, own, had, &mut stage).and_then(
            |(name, restored, record)| {
                stage.unmarked()?;
                write_in(&there.root, RECORD, &record, steps)?;
                Ok((name, restored))
            },
        );
        let (name, restored) = ready.inspect_err(|_| {
            if let Err(error) = stage.discard(0) {
                note("Restore", error.kind);
            }
        })?;
        // Once marked, only the normal swap and restart protocol applies.
        // Windows needs the files closed before either rename.
        drop((stage, lock, folders));
        let done = steps.sync(&there.root).and_then(|()| self.swap(steps));
        if let Err(error) = done {
            // With nothing set aside, the next start must not restore by surprise.
            if matches!(present(&self.root.join(&name)), Ok(false)) {
                let _ = std::fs::remove_file(there.root.join(RECORD));
            }
            return Err(error);
        }
        Ok(restored)
    }

    /// Copy and check the backup while the active data is still in place.
    /// All staged handles are closed before any attempt to discard the copy.
    fn prepare(
        &self,
        backup: &Backup,
        from: &Path,
        own: Unlocked,
        had: bool,
        stage: &mut Stage<'_>,
    ) -> Result<(String, Restored, Vec<u8>), Error> {
        let there = self.next();
        for folder in [&there.vault, &there.spaces, &there.anchors] {
            stage.create_dir(folder)?;
        }
        let vault = own.header.vault();
        let layout = Layout::new(&there.vault, &there.anchors, &vault);
        backup.restore(&mut RealDisk, from, 0, &own, stage, &layout, true)?;
        let held = stage.lock(&layout.lock)?;
        let mine = Library::open(RealDisk, held, layout, own, Personal::new(Id(vault)))?;
        for (index, (vault, ..)) in backup.vaults()?.into_iter().enumerate().skip(1) {
            let Some(space) = mine.spaces().find(|space| space.vault == vault) else {
                continue;
            };
            let own = backup.unlock_team(index, MasterKey::from_stored(space.key.clone()))?;
            let layout = Layout::new(&there.spaces.join(folder(&vault)), &there.anchors, &vault);
            backup.restore(&mut RealDisk, from, index, &own, stage, &layout, true)?;
        }
        let mut missing = Vec::new();
        let mut old_left = Vec::new();
        let held: Vec<_> = backup
            .vaults()?
            .into_iter()
            .map(|(vault, ..)| vault)
            .collect();
        let known: Vec<Space> = mine.spaces().cloned().collect();
        let needed: Vec<_> = wanted(&known).map(|space| space.vault).collect();
        for space in known.iter().filter(|space| !held.contains(&space.vault)) {
            if self.carry(&there, space, stage)? {
                continue;
            }
            let name = folder(&space.vault);
            if !needed.contains(&space.vault) {
                // One that was replaced or archived may still hold what was not sent.
                if has_vault(&self.spaces.join(&name)) != Some(false) {
                    old_left.push(name);
                }
                continue;
            }
            let marked = there.spaces.join(&name);
            stage.create_dir(&marked)?;
            stage
                .create_new(&marked.join(LOST))?
                .sync_all()
                .map_err(failed)?;
            RealDisk.sync_dir(&marked)?;
            RealDisk.sync_dir(&there.spaces)?;
            let here = has_vault(&self.spaces.join(&name)) != Some(false);
            missing.push(here.then_some(name));
        }
        let names: Vec<String> = known.iter().map(|space| folder(&space.vault)).collect();
        let (mut newer, seen_all) = vaults_below(&self.spaces);
        newer.retain(|name| !names.contains(name));
        let name = self.free_name()?;
        let jots = self.keep_jots(&there, stage);
        let restored = Restored {
            old: had.then(|| self.root.join(&name)),
            jots_left: jots.unwrap_or(0),
            jots_unread: jots.is_none(),
            newer,
            spaces_unread: !seen_all,
            missing,
            old_left,
            unclear: false,
        };
        let mut record = record(&name, &restored).into_bytes();
        // What an earlier restore still has to tell is not forgotten.
        if self.told().is_some() {
            match read_record(&self.data.join(RECORD)) {
                Ok(earlier) => record.extend(earlier.unwrap_or_default().into_bytes()),
                // Not text, so that all of the record is told of as one that cannot be read.
                Err(()) => record.push(0xff),
            }
        }
        Ok((name, restored, record))
    }

    /// Copies the vault of a space that the backup does not have from here into what is
    /// restored, with what is kept about it outside. The key that the restored notes have
    /// for it has to open it, unless it is only kept and never opened. What is here stays
    /// as it is, and the copy takes its place with all the rest. False if it cannot be
    /// taken along.
    fn carry(&self, there: &Place, space: &Space, stage: &mut Stage<'_>) -> Result<bool, Error> {
        let name = folder(&space.vault);
        let from = Layout::new(&self.spaces.join(&name), &self.anchors, &space.vault);
        let to = Layout::new(&there.spaces.join(&name), &there.anchors, &space.vault);
        if has_vault(&from.root) == Some(false) {
            return Ok(false);
        }
        // Held while it is copied, so that nothing writes to it meanwhile.
        let _open = match is_archived(space) {
            true => None,
            false => match self.open_space(space) {
                // Shared since: the restored notes lack the keys to go on with that.
                Ok(team) if space.shared.is_none() && !team.exchange().is_empty() => {
                    return Ok(false);
                }
                Ok(team) => Some(team),
                Err(error) => {
                    note("Restore", error.kind);
                    return Ok(false);
                }
            },
        };
        let outside = [
            (&from.header.outside, &to.header.outside),
            (&from.mark, &to.mark),
        ];
        let start = stage.checkpoint();
        let copied = copy_folder(&from.root, &to.root, stage).and_then(|()| {
            for (from, to) in outside {
                if from.try_exists()? {
                    copy_file(from, to, stage)?;
                }
            }
            Ok(())
        });
        if let Err(error) = copied {
            fast_log::error("Restore", &error);
            // Half of it must not take the place of anything.
            stage.discard(start)?;
            if present(&to.root).map_err(failed)? {
                return Err(ErrorKind::Exists.into());
            }
            for (_, to) in outside {
                if present(to).map_err(failed)? {
                    return Err(ErrorKind::Exists.into());
                }
            }
            return Ok(false);
        }
        RealDisk.sync_dir(&there.spaces)?;
        RealDisk.sync_dir(&there.anchors)?;
        Ok(true)
    }

    /// Whether a restore left a space without its vault. It can be brought back by hand
    /// from what was moved aside, and then it is not lost any more.
    fn lost(&self, space: &Space) -> bool {
        let root = self.spaces.join(folder(&space.vault));
        root.join(LOST).is_file() && has_vault(&root) == Some(false)
    }

    /// The lost spaces that are not archived, each after those whose place it was to
    /// take: with it out of the way they would be in use again. In the order in which
    /// they are to be archived, so that stopping half way leaves the rest to be found.
    fn displaced<'a>(&self, known: &'a [Space]) -> Vec<&'a Space> {
        let there = || known.iter().filter(|space| !is_archived(space));
        let mut all: Vec<&Space> = Vec::new();
        for lost in there().filter(|space| self.lost(space)) {
            let mut chain = vec![lost];
            let mut at = lost;
            while let Some(shared) = at.shared.as_ref().filter(|_| !at.waits()) {
                let Some(before) = there().find(|space| Some(space.vault) == shared.instead) else {
                    break;
                };
                if chain.iter().any(|space| space.vault == before.vault) {
                    break;
                }
                chain.push(before);
                at = before;
            }
            for space in chain.into_iter().rev() {
                if !all.iter().any(|other| other.vault == space.vault) {
                    all.push(space);
                }
            }
        }
        all
    }

    /// The vaults that are only kept and are to be told of, and whether the folder of
    /// each is here: those that are, and those that are not and were not seen to yet.
    fn kept_aside(&self, known: &[Space]) -> Vec<([u8; 16], bool)> {
        let kept = known.iter().filter(|space| is_archived(space));
        let told = kept.filter_map(|space| {
            let noted = space.shared.as_ref().is_some_and(|shared| shared.noted);
            let here = has_vault(&self.spaces.join(folder(&space.vault))) != Some(false);
            let gone = !noted && !self.has_space(space);
            (here || gone).then_some((space.vault, here))
        });
        told.collect()
    }

    /// Whether the folder of a space is here, or may be.
    pub(crate) fn has_space(&self, space: &Space) -> bool {
        self.space_there(space) != Some(false)
    }

    /// Whether the folder of a space is here; `None` if that cannot be told.
    pub(crate) fn space_there(&self, space: &Space) -> Option<bool> {
        let found = there(&self.spaces.join(folder(&space.vault)));
        found.map_err(|e| failed(e)).ok()
    }

    /// What was jotted down and is in no note yet goes along with what is restored. If it is
    /// for another vault, that puts it aside. What cannot be copied stays in the folder with
    /// what was here before; gives how many that is, or nothing if they could not be
    /// looked through at all.
    fn keep_jots(&self, there: &Place, stage: &mut Stage<'_>) -> Option<usize> {
        let to = there.vault.join("inbox");
        let files = match std::fs::read_dir(self.vault.join("inbox")) {
            Ok(files) => files,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(0),
            Err(error) => {
                fast_log::error("Restore", &error);
                return None;
            }
        };
        let (mut brought, mut left) = (0, 0);
        for file in files {
            // One that cannot even be looked at may be one of them.
            let looked = file.and_then(|file| file.file_type().map(|kind| (file, kind)));
            let (file, kind) = match looked {
                Ok(looked) => looked,
                Err(error) => {
                    fast_log::error("Restore", &error);
                    left += 1;
                    continue;
                }
            };
            let path = file.path();
            if !kind.is_file() || path.extension().is_none_or(|end| end != "fni") {
                continue;
            }
            if brought >= MOST {
                fast_log::error("Restore", "TooMany");
                left += 1;
                continue;
            }
            let kept = stage
                .create_dir(&to)
                .map_err(std::io::Error::other)
                .and_then(|()| bring(&path, &to.join(file.file_name()), stage));
            match kept {
                Ok(()) => brought += 1,
                Err(error) => {
                    fast_log::error("Restore", &error);
                    left += 1;
                }
            }
        }
        if brought > 0 {
            // They are still where they were if this does not last.
            let _ = RealDisk.sync_dir(&to);
            let _ = RealDisk.sync_dir(&there.vault);
        }
        Some(left)
    }

    /// Only the managed data folder receives restore notices. In an older
    /// layout or a rescue a file at the root may just have the same name.
    fn restore_notice(&self) -> Option<PathBuf> {
        (self.data != self.root).then(|| self.data.join(RECORD))
    }

    /// What the last restore has to tell, until it is dismissed.
    pub fn told(&self) -> Option<String> {
        let notice = self.restore_notice()?;
        if !rescue::ordinary(&self.data).is_ok_and(|m| m.is_dir())
            && !matches!(present(&self.data), Ok(false))
        {
            return Some(UNREAD.into());
        }
        let text = match read_record(&notice) {
            Ok(text) => text.unwrap_or_default(),
            Err(()) => return Some(UNREAD.into()),
        };
        let Some(all) = self.sections(&text) else {
            return Some(UNREAD.into());
        };
        let mut words: Vec<String> = all
            .iter()
            .filter_map(|restored| restored.words().1)
            .collect();
        let mut copies = match self.kept_copies() {
            Ok(kept) => kept,
            Err(e) if e.kind == ErrorKind::Exists => Vec::new(),
            Err(_) => {
                words.push(UNREAD.into());
                return Some(words.join("。"));
            }
        };
        // An old copy with an unusable mark may have been set aside before
        // the move even began. Its `whole` travels with it, including across a
        // stop before the next mark. Keep the two-line move record unambiguous.
        // When data reappears before the swap, a move becomes "unclear".
        if text.lines().any(|line| matches!(line, "moved" | "unclear")) {
            let Some(kept) = self.kept_on_upgrade(&text) else {
                return Some(UNREAD.into());
            };
            copies.extend(kept);
        }
        copies.sort();
        copies.dedup();
        if copies.len() > MOST_SECTIONS {
            words.push(UNREAD.into());
        } else {
            for name in copies {
                words.push(format!(
                    "另有搬移或還原時留下的複本，請保留整個 {name}，不要刪除"
                ));
            }
        }
        (!words.is_empty()).then(|| words.join("。"))
    }

    /// Only completed renames count, including after a sudden stop. One more
    /// name than the limit suffices to remember to warn about all folders.
    fn kept_copies(&self) -> Result<Vec<String>, Error> {
        let path = self.root.join(KEPT);
        match rescue::ordinary(&path) {
            Ok(meta) if meta.is_file() => {}
            Err(e) if e.kind == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) if e.kind == ErrorKind::Io => return Err(e),
            _ => return Err(ErrorKind::Exists.into()),
        }
        let Some(bytes) = record_bytes(&path).map_err(|e| failed(e))? else {
            return Ok(Vec::new());
        };
        // A file with the same name is not ours to overwrite or dismiss.
        let list = bytes
            .strip_prefix(KEPT_HEADER.as_bytes())
            .ok_or(ErrorKind::Exists)?;
        let text = std::str::from_utf8(list).map_err(|_| ErrorKind::Damaged)?;
        if !text.ends_with('\n') {
            return Err(ErrorKind::Damaged.into());
        }
        let mut kept = Vec::new();
        for (index, line) in text.lines().enumerate() {
            if index > MOST_SECTIONS {
                return Err(ErrorKind::Damaged.into());
            }
            let name = aside(line.as_bytes()).ok_or(ErrorKind::Damaged)?;
            let folder = self.root.join(name);
            if present(&folder).map_err(|e| failed(e))? {
                if !rescue::ordinary(&folder)?.is_dir() {
                    return Err(ErrorKind::Damaged.into());
                }
                kept.push(name.to_owned());
            }
        }
        Ok(kept)
    }

    /// Only inspect the name and presence of a mark, never its contents.
    fn kept_on_upgrade(&self, record: &str) -> Option<Vec<String>> {
        let mut kept = Vec::new();
        let named: Vec<_> = record
            .lines()
            .filter_map(|line| aside(line.as_bytes()))
            .collect();
        for (index, entry) in std::fs::read_dir(&self.root).ok()?.enumerate() {
            if index >= rescue::MAX_ENTRIES {
                return None;
            }
            let entry = entry.ok()?;
            let name = entry.file_name();
            let Some(name) = name.to_str().and_then(|s| aside(s.as_bytes())) else {
                continue;
            };
            if named.contains(&name) {
                continue;
            }
            let path = entry.path();
            if rescue::ordinary(&path).ok()?.is_dir() && present(&path.join(WHOLE)).ok()? {
                if kept.len() >= MOST_SECTIONS {
                    return None;
                }
                kept.push(name.to_owned());
            }
        }
        kept.sort();
        Some(kept)
    }

    /// What a record says, the restores one by one. `None` if there are more of them
    /// than are looked into.
    fn sections(&self, text: &str) -> Option<Vec<Restored>> {
        let named = text.lines().filter(|line| aside(line.as_bytes()).is_some());
        if named.count() > MOST_SECTIONS {
            return None;
        }
        let mut all: Vec<Restored> = Vec::new();
        // Each folder is looked into once.
        let mut looked: Vec<(&str, bool)> = Vec::new();
        for line in text.lines() {
            if aside(line.as_bytes()).is_some() {
                let old = self.root.join(line);
                let had = match looked.iter().find(|(name, _)| *name == line) {
                    Some(&(_, had)) => had,
                    None => {
                        // What cannot be told is taken to be there.
                        let had = Place::of(&old, self.memory).has_notes().unwrap_or(true);
                        looked.push((line, had));
                        had
                    }
                };
                all.push(Restored {
                    old: had.then_some(old),
                    jots_left: 0,
                    jots_unread: false,
                    newer: Vec::new(),
                    spaces_unread: false,
                    missing: Vec::new(),
                    old_left: Vec::new(),
                    unclear: false,
                });
                continue;
            }
            let Some(restored) = all.last_mut() else {
                continue;
            };
            let (word, rest) = match line.split_once(' ') {
                Some((word, rest)) => (word, Some(rest)),
                None => (line, None),
            };
            let folder = rest.filter(|name| plain_name(name)).map(str::to_owned);
            match (word, rest) {
                ("jots", Some(count)) => match count.parse() {
                    Ok(count) => restored.jots_left = count,
                    // There were some, however many.
                    Err(_) => restored.jots_unread = true,
                },
                ("jots-unread", None) => restored.jots_unread = true,
                ("spaces-unread", None) => restored.spaces_unread = true,
                ("unclear" | "odd", None) => restored.unclear = true,
                ("missing", None) => restored.missing.push(None),
                ("old" | "newer" | "missing", _) => match (word, folder) {
                    ("old", Some(folder)) => restored.old_left.push(folder),
                    ("newer", Some(folder)) => restored.newer.push(folder),
                    (_, Some(folder)) => restored.missing.push(Some(folder)),
                    // A name that is not shown still says that something may be left.
                    (_, None) => restored.unclear = true,
                },
                _ => {}
            }
        }
        Some(all)
    }

    /// The user has read [`Place::told`].
    pub fn dismiss(&self) {
        let Some(path) = self.restore_notice() else {
            return;
        };
        // Do not clear a reservation while a restore holds the lock.
        let Ok(_alone) = RealDisk.lock(&self.root.join(RESTORES)) else {
            return;
        };
        if !rescue::ordinary(&self.data).is_ok_and(|m| m.is_dir()) {
            return;
        }
        let kept = match self.kept_copies() {
            Ok(names) if !names.is_empty() => Some(self.root.join(KEPT)),
            Err(e) if e.kind == ErrorKind::Damaged => {
                // A recognized, broken list was shown as a warning about
                // all folders. Preserve its bytes when that is acknowledged.
                if let Ok(name) = self.unused("restore.kept.invalid-") {
                    if real(&self.root.join(KEPT), &self.root.join(name)).is_ok() {
                        synced(&mut real, &self.root);
                    }
                }
                None
            }
            _ => None,
        };
        // A directory in place of the record caused the unreadable-record
        // warning. Preserve the entire directory, as with a broken list.
        let directory = rescue::ordinary(&path).is_ok_and(|m| m.is_dir());
        if directory {
            let data = Place::of(&self.data, self.memory);
            if let Ok(name) = data.unused("restored.invalid-") {
                if real(&path, &self.data.join(name)).is_ok() {
                    synced(&mut real, &self.data);
                }
            }
        }
        for file in (!directory).then_some(path).into_iter().chain(kept) {
            if !rescue::ordinary(&file).is_ok_and(|m| m.is_file()) {
                continue;
            }
            match std::fs::remove_file(file) {
                // It is told of again the next time.
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    fast_log::error("Restore", &error);
                }
                _ => {}
            }
        }
    }

    /// Ends what [`Place::restore`] could not, as the computer went off, and moves an
    /// older layout into `data`. Goes before all else at start. True if a restore that
    /// had stopped was ended.
    pub fn settle(&mut self) -> Result<bool, Error> {
        self.settle_by(&mut real)
    }

    /// [`Place::settle`] with these steps.
    fn settle_by(&mut self, steps: &mut dyn Steps) -> Result<bool, Error> {
        if self.data == self.root {
            // Only the folders of the program are settled.
            if !self.stayed {
                return Ok(false);
            }
            *self = Place::new(&self.root, self.memory);
        }
        self.restore_paths()?;
        self.finish_alone(steps).or_else(|error| {
            // Another owner may be about to move these folders. A busy lock
            // gives us no stable location at which to open the old layout.
            if error.kind == ErrorKind::Locked {
                return Err(error);
            }
            // A mark with nothing left in `restoring` keeps nothing from being opened.
            let waiting = self.marked().unwrap_or(true) && self.waiting().unwrap_or(true);
            let data = present(&self.data);
            if matches!(data, Ok(false)) && self.root.join("vault").is_dir() {
                // The notes are still where they were, and are opened there, or rescued.
                *self = Place::of(&self.root, self.memory);
                self.stayed = true;
                if !waiting {
                    return Ok(false);
                }
            }
            Err(error)
        })
    }

    /// Check the entry itself, including when its target no longer exists.
    fn restore_folder(&self, folder: &Path) -> Result<bool, Error> {
        let Some(meta) = looked(folder).map_err(failed)? else {
            return Ok(false);
        };
        if rescue::is_link(&meta) {
            if folder == self.data || folder == self.vault {
                return Err(ErrorKind::LinkedData.into());
            }
            return Err(ErrorKind::Damaged.into());
        }
        if !meta.is_dir() {
            return Err(ErrorKind::Damaged.into());
        }
        Ok(true)
    }

    /// An ordinary file named vault can be the notice left by a move.
    /// Look at the entry itself so an unavailable target still counts.
    fn linked_old_vault(&self) -> Result<bool, Error> {
        Ok(self.data != self.root
            && looked(&self.root.join("vault"))
                .map_err(failed)?
                .as_ref()
                .is_some_and(rescue::is_link))
    }

    /// Check the roots before looking for marks or taking a lock through
    /// them. A junction must not redirect a restore to a different tree.
    fn restore_paths(&self) -> Result<(), Error> {
        // Check before any move. An old link beside a current vault is
        // left alone, but a failed restore's empty destination cannot hide it.
        if self.linked_old_vault()? && self.current_vault_empty()? {
            return Err(ErrorKind::LinkedData.into());
        }
        for folder in [&self.data, &self.next().root] {
            if !self.restore_folder(folder)? {
                continue;
            }
            if folder == &self.data {
                self.restore_folder(&self.vault)?;
            }
            #[cfg(windows)]
            for name in [RECORD, WHOLE] {
                let path = folder.join(name);
                if present(&path).map_err(failed)? {
                    rescue::ordinary(&path)?;
                }
            }
        }
        Ok(())
    }

    /// Whether anything of the notes is in `restoring`.
    fn waiting(&self) -> std::io::Result<bool> {
        for part in PARTS {
            if present(&self.next().root.join(part))? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// [`Place::finish`] with [`RESTORES`] held, if there is anything to do.
    fn finish_alone(&self, steps: &mut dyn Steps) -> Result<bool, Error> {
        // Nothing is made for a start with nothing to do.
        if !self.marked().map_err(failed)? && !self.has_old_layout().map_err(failed)? {
            return Ok(false);
        }
        let _alone = RealDisk.lock(&self.root.join(RESTORES))?;
        self.restore_paths()?;
        self.finish(steps)
    }

    /// Goes on with what is half done. [`RESTORES`] must be held: only then does it stay
    /// as it is seen. True if that was a restore. A mere move of an older layout that
    /// cannot go through is moved back, and a restore that has set nothing aside is given
    /// up, so that it does not keep the notes shut at every start.
    fn finish(&self, steps: &mut dyn Steps) -> Result<bool, Error> {
        self.go_on_with(steps).inspect_err(|_| {
            if self.mere_move() {
                self.move_back(steps);
            } else if self.nothing_set_aside() {
                // `data` is used again from the next start on.
                let _ = std::fs::remove_file(self.next().root.join(RECORD));
            }
        })
    }

    /// Whether it is certain that a restore is waiting which has moved nothing: `data` is
    /// there, and the folder for what was in it is not. A record of a move of an older
    /// layout is none of these.
    fn nothing_set_aside(&self) -> bool {
        let mark = self.next().root.join(RECORD);
        let Ok(Some(bytes)) = record_bytes(&mark) else {
            return false;
        };
        // put_over may append an unreadable earlier notice. Only the
        // first section identifies this operation. Never discard a move.
        let mut lines = bytes.split(|&b| b == b'\n');
        let Some(name) = lines.next().and_then(aside) else {
            return false;
        };
        // Stop at the previous record or its sentinel. An incomplete or
        // unknown instruction in this one might be a move: keep the mark.
        let mut complete = bytes.len() as u64 <= MOST_RECORD;
        while let Some(line) = lines.next() {
            if aside(line).is_some() {
                // Beyond the limit we need the newline too: the name
                // itself might have been cut off after its first digit.
                complete |= lines.next().is_some();
                break;
            }
            if matches!(line, b"" | b"\xff") {
                if lines.next().is_some() {
                    return false;
                }
                break;
            }
            let Ok(word) = std::str::from_utf8(line) else {
                return false;
            };
            match word.split_once(' ') {
                None if matches!(word, "odd" | "jots-unread" | "spaces-unread" | "missing") => {}
                Some(("jots", n)) if n.parse::<usize>().is_ok() => {}
                Some(("old" | "newer" | "missing", folder)) if plain_name(folder) => {}
                _ => return false,
            }
        }
        complete
            && matches!(present(&self.data), Ok(true))
            && matches!(present(&self.root.join(name)), Ok(false))
    }

    /// Whether what is half done is a mere move of an older layout: there is no `data`,
    /// nothing was set aside, and no part is both at the root and in `restoring`, as it is
    /// with the copy of a backup.
    fn mere_move(&self) -> bool {
        let there = self.next().root;
        let name = if matches!(is_file(&there.join(RECORD)), Ok(true)) {
            let text = read_record(&there.join(RECORD)).ok().flatten();
            text.filter(|text| says_moved(text))
                .and_then(|text| text.lines().next().map(str::to_owned))
        } else if matches!(is_file(&there.join(WHOLE)), Ok(true)) {
            self.old_name().ok().flatten()
        } else {
            None
        };
        let apart = PARTS.iter().all(|part| {
            matches!(is_folder(&self.root.join(part)), Ok(false))
                || matches!(present(&there.join(part)), Ok(false))
        });
        name.is_some_and(|name| {
            apart
                && matches!(present(&self.data), Ok(false))
                && matches!(present(&self.root.join(name)), Ok(false))
        })
    }

    /// A not-yet-used destination has only ordinary empty folders
    /// and possibly a zero-length vault lock. An unknown item, a link
    /// or an unreadable directory is never evidence of an empty tree.
    fn vacant(&self, allow_marks: bool) -> bool {
        let Ok(entries) = std::fs::read_dir(&self.data) else {
            return false;
        };
        entries.enumerate().all(|(index, entry)| {
            let Ok(entry) = entry else { return false };
            let path = entry.path();
            if allow_marks && matches!(entry.file_name().to_str(), Some(RECORD | WHOLE)) {
                return rescue::ordinary(&path).is_ok_and(|m| m.is_file());
            }
            if index >= PARTS.len() + 2 || !rescue::ordinary(&path).is_ok_and(|m| m.is_dir()) {
                return false;
            }
            if path != self.vault {
                return (path == self.spaces || path == self.anchors) && is_empty_dir(&path);
            }
            let Ok(items) = std::fs::read_dir(path) else {
                return false;
            };
            items.enumerate().all(|(i, item)| {
                let Ok(item) = item else { return false };
                let Ok(meta) = rescue::ordinary(&item.path()) else {
                    return false;
                };
                if item.file_name() == "vault.lock" {
                    meta.is_file() && meta.len() == 0
                } else {
                    i < rescue::MAX_ENTRIES
                        && item.file_name() != "vault.hdr"
                        && meta.is_dir()
                        && is_empty_dir(&item.path())
                }
            })
        })
    }

    /// A failed first restore can leave just data/vault/vault.lock.
    /// Do not let it hide an older vault. Keep the empty tree too and
    /// then use the normal, restartable move. RESTORES is held throughout.
    fn uncover_old(&self, mark: &Path, steps: &mut dyn Steps) -> Result<(), Error> {
        let old = self.root.join("vault");
        if !self.has_old_layout().map_err(failed)? || !self.is_empty()? {
            return Ok(());
        }
        let there = self.next();
        let current = present(&self.data).map_err(|e| failed(e))?;
        let recorded = is_file(mark).map_err(|e| failed(e))?;
        let marked = recorded || is_file(&there.root.join(WHOLE)).map_err(|e| failed(e))?;
        let empty_copy =
            marked && present(&there.vault).map_err(|e| failed(e))? && there.is_empty()?;
        if !current && !empty_copy {
            return Ok(());
        }
        // Moving back can leave the mark but no vault. A real copy
        // still takes precedence even if an earlier notice is unreadable.
        if recorded
            && !there.is_empty()?
            && record_bytes(mark)
                .map_err(|e| failed(e))?
                .is_some_and(|bytes| {
                    bytes
                        .split(|&b| b == b'\n')
                        .next()
                        .and_then(aside)
                        .is_some()
                })
        {
            return Ok(());
        }
        let mut unused = Vec::new();
        if empty_copy {
            unused.push(&there);
        }
        if current {
            unused.push(self);
        }
        for part in PARTS {
            let path = self.root.join(part);
            if is_folder(&path).map_err(failed)? && !rescue::ordinary(&path)?.is_dir() {
                return Err(ErrorKind::Damaged.into());
            }
        }
        for place in &unused {
            if !rescue::ordinary(&place.data)?.is_dir() || !place.vacant(place.data == there.root) {
                return Err(ErrorKind::Damaged.into());
            }
        }
        let mut held = Vec::new();
        let original = is_folder(&old).map_err(failed)?.then_some(&old);
        for vault in original
            .into_iter()
            .chain(unused.iter().map(|place| &place.vault))
        {
            let file = vault.join("vault.lock");
            if present(&file).map_err(|e| failed(e))? {
                if !rescue::ordinary(&file)?.is_file() {
                    return Err(ErrorKind::Damaged.into());
                }
                held.push(RealDisk.lock(&file)?);
            }
        }
        // Windows needs the files closed for the rename. RESTORES stays held.
        drop(held);
        // The old vault stays at the root across either interruption.
        for place in unused {
            let kept = self.root.join(self.free_name()?);
            steps.rename(&place.data, &kept).map_err(|e| failed(e))?;
            steps.sync(&self.root)?;
        }
        Ok(())
    }

    /// [`Place::finish`] as far as it gets.
    fn go_on_with(&self, steps: &mut dyn Steps) -> Result<bool, Error> {
        let there = self.next();
        let mark = there.root.join(RECORD);
        self.uncover_old(&mark, steps)?;
        if is_file(&mark).map_err(|e| failed(e))? {
            let read = || read_record(&mark).ok().flatten().unwrap_or_default();
            let mut text = read();
            // A move lost by a power cut, or moving back that stopped half way, leaves a
            // folder at the root. It goes along before the copy is used.
            let rest: Vec<&str> = text.lines().skip(1).collect();
            if !present(&self.data).map_err(|e| failed(e))?
                && self.has_old_layout().map_err(|e| failed(e))?
            {
                let name = text.lines().next().unwrap_or_default();
                if matches!(rest[..], ["moved"] | ["unclear"]) {
                    self.gather(name, rest == ["unclear"], steps)?;
                    text = read();
                } else if name.is_empty()
                    || !present(&self.root.join(name)).map_err(|e| failed(e))?
                    || there.is_empty()?
                {
                    // A failed move back may have left a damaged record and
                    // the only vault at the root. Only a restore with the old
                    // data already set aside can explain an extra folder here.
                    return Err(ErrorKind::Damaged.into());
                }
            }
            // A mere move of an older layout says so itself.
            let mut moved = says_moved(&text);
            if moved && present(&self.data).map_err(|e| failed(e))? {
                // With `data` there it is no mere move: that is set aside, which has to
                // be told, though nothing says what did not come along.
                let told: String = text
                    .lines()
                    .map(|line| if line == "moved" { "unclear" } else { line })
                    .flat_map(|line| [line, "\n"])
                    .collect();
                write_in(&there.root, RECORD, told.as_bytes(), steps)?;
                synced(steps, &there.root);
                moved = false;
            }
            return Ok(self.swap(steps)? && !moved);
        }
        if present(&self.data).map_err(|e| failed(e))? {
            return Ok(false);
        }
        if is_file(&there.root.join(WHOLE)).map_err(|e| failed(e))? {
            if let Some(name) = self.old_name()? {
                let was = self.gather(&name, false, steps)?;
                self.swap(steps)?;
                return Ok(was);
            }
            // With no vault anywhere else the copy is all there is, whatever the mark says.
            if !is_folder(&self.root.join("vault")).map_err(|e| failed(e))?
                && is_folder(&there.vault).map_err(|e| failed(e))?
            {
                let name = self.free_name()?;
                self.gather(&name, true, steps)?;
                self.swap(steps)?;
                return Ok(true);
            }
        }
        if !self.has_old_layout().map_err(|e| failed(e))? {
            return Ok(false);
        }
        self.clear_next(steps)?;
        std::fs::create_dir_all(&there.root).map_err(|e| failed(e))?;
        // Marked as an older version does it, which moves all back if it is started while
        // this is half done.
        let name = self.free_name()?;
        write_in(&there.root, WHOLE, name.as_bytes(), steps)?;
        if let Err(error) = steps.sync(&there.root) {
            // Nothing has moved yet.
            let _ = std::fs::remove_file(there.root.join(WHOLE));
            return Err(error);
        }
        let was = self.gather(&name, false, steps)?;
        self.swap(steps)?;
        Ok(was)
    }

    /// A damaged move record may have gone away, leaving the only copy
    /// unmarked. Never remove a staging tree to make room for a new one.
    fn clear_next(&self, steps: &mut dyn Steps) -> Result<(), Error> {
        let there = self.next().root;
        if !present(&there).map_err(|e| failed(e))? {
            return Ok(());
        }
        if !rescue::ordinary(&there)?.is_dir() {
            return Err(ErrorKind::Damaged.into());
        }
        if is_empty_dir(&there) {
            return Ok(());
        }
        let name = self.free_name()?;
        // A plain upgrade with an unmarked, unfinished backup leaves
        // the original in use. Keep the copy without claiming a restore.
        let tell = present(&self.data).map_err(|e| failed(e))?
            || present(&there.join(WHOLE)).map_err(|e| failed(e))?
            || present(&there.join(RETIRED)).map_err(|e| failed(e))?;
        if tell && !self.next().vacant(false) {
            match self.kept_copies() {
                Ok(mut kept) if kept.len() <= MOST_SECTIONS => {
                    kept.push(name.clone());
                    let list = format!("{KEPT_HEADER}{}\n", kept.join("\n"));
                    write_in(&self.root, KEPT, list.as_bytes(), steps)?;
                    steps.sync(&self.root)?;
                }
                // Both already warn about all folders. Do not overwrite
                // the user's evidence or forget the outstanding warning.
                Ok(_) => {}
                Err(e) if e.kind == ErrorKind::Damaged => {}
                Err(e) => return Err(e),
            }
        }
        steps
            .rename(&there, &self.root.join(name))
            .map_err(|e| failed(e))?;
        synced(steps, &self.root);
        Ok(())
    }

    /// Whether there are folders of notes directly below the root.
    fn has_old_layout(&self) -> std::io::Result<bool> {
        for part in PARTS {
            if is_folder(&self.root.join(part))? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Brings all that is to be used into `restoring`, and what was there before a restore
    /// into the folder `name`. That is right for every state an older version can leave,
    /// and can be done again. True if something was there before, so it was a restore,
    /// or if that is `known`.
    fn gather(&self, name: &str, known: bool, steps: &mut dyn Steps) -> Result<bool, Error> {
        let there = self.next();
        let old = self.root.join(name);
        for part in PARTS {
            let here = self.root.join(part);
            if is_folder(&here).map_err(|e| failed(e))? {
                let new = there.root.join(part);
                let to = if present(&new).map_err(|e| failed(e))? {
                    std::fs::create_dir_all(&old).map_err(|e| failed(e))?;
                    old.join(part)
                } else {
                    new
                };
                steps.rename(&here, &to).map_err(|e| failed(e))?;
            }
            if part == "vault" {
                self.leave_word();
            }
        }
        let was = present(&old).map_err(|e| failed(e))?;
        synced(steps, &there.root);
        if was {
            synced(steps, &old);
        }
        synced(steps, &self.root);
        let what = if was || known { "unclear" } else { "moved" };
        let record = format!("{name}\n{what}\n");
        write_in(&there.root, RECORD, record.as_bytes(), steps)?;
        // The record is on the disk before this mark goes, so one of them is always
        // there. If that cannot be told, the mark travels along.
        if synced(steps, &there.root) {
            let _ = std::fs::remove_file(there.root.join(WHOLE));
        }
        Ok(was || known)
    }

    /// Undoes a mere move: what is in `restoring` and not at the root goes back, the vault
    /// last, and then the marks go. What cannot be moved back keeps them.
    fn move_back(&self, steps: &mut dyn Steps) {
        let there = self.next().root;
        // Only our own notice may make way for the returning vault. Another
        // file with that name is not part of the move.
        let word = self.root.join("vault");
        if matches!(is_folder(&there.join("vault")), Ok(true))
            && matches!(is_file(&word), Ok(true))
            && (!File::open(&word).is_ok_and(move_notice) || std::fs::remove_file(&word).is_err())
        {
            return;
        }
        for part in PARTS.iter().rev() {
            let (here, back) = (self.root.join(part), there.join(part));
            let waits = matches!(is_folder(&back), Ok(true)) && matches!(present(&here), Ok(false));
            if waits && steps.rename(&back, &here).is_err() {
                self.leave_word();
                return;
            }
        }
        // Keep the marks until the moves are on the disk and nothing
        // is left there, including a link that leads nowhere.
        let lasts = synced(steps, &self.root) && synced(steps, &there);
        if lasts && matches!(self.waiting(), Ok(false)) {
            for mark in [RECORD, WHOLE] {
                let _ = std::fs::remove_file(there.join(mark));
            }
        }
    }

    /// Leaves [`MOVED`] where the vault of an older version would be, if nothing is there,
    /// so that such a version does not make new notes next to `data`. Without it the notes
    /// are as safe.
    fn leave_word(&self) {
        self.write_notice(|file| file.write_all(MOVED.as_bytes()));
    }

    /// A partial notice at the old name would obstruct rollback. Publish only
    /// the fully synced file, without replacing a path created in the meantime.
    fn write_notice(&self, write: impl FnOnce(&mut File) -> std::io::Result<()>) {
        let word = self.root.join("vault");
        if !matches!(present(&word), Ok(false)) {
            return;
        }
        let tmp = self.root.join(format!(
            ".fastnotes-moved-{}-{}.tmp",
            std::process::id(),
            SystemClock.now_ms()
        ));
        let Ok(mut file) = File::create_new(&tmp) else {
            return;
        };
        let written = write(&mut file).and_then(|()| file.sync_all());
        drop(file);
        if written.is_ok() {
            #[cfg(windows)]
            if crate::win::folder::move_new(&tmp, &word).is_ok() {
                return;
            }
            #[cfg(not(windows))]
            let _ = std::fs::hard_link(&tmp, &word);
        }
        let _ = std::fs::remove_file(tmp);
    }

    /// Puts the copy in the place of what is here, which is moved aside: two renames.
    /// False if the mark is not one of this program. A failure leaves the mark.
    fn swap(&self, steps: &mut dyn Steps) -> Result<bool, Error> {
        let there = self.next();
        let mark = there.root.join(RECORD);
        let mut record = Vec::new();
        let file = File::open(&mark).map_err(|e| failed(e))?;
        // One byte more, so that one that is too long stays so when it is written again.
        file.take(MOST_RECORD + 1)
            .read_to_end(&mut record)
            .map_err(|e| failed(e))?;
        let name = record.split(|&byte| byte == b'\n').next().and_then(aside);
        let mut old = name.map(|name| self.root.join(name));
        let has_data = present(&self.data).map_err(|e| failed(e))?;
        if old.is_none() {
            note("Restore", ErrorKind::Damaged);
            if has_data {
                // Retire the instruction without discarding its contents.
                // A failed rename must not prevent opening the current data.
                let mut retired = there.root.join(RETIRED);
                if present(&retired).map_err(|e| failed(e))? {
                    retired = there.root.join(there.unused("restored.invalid-")?);
                }
                if steps.rename(&mark, &retired).is_ok() {
                    synced(steps, &there.root);
                }
                return Ok(false);
            }
            // What is in the copy is all there is.
        }
        synced(steps, &self.root);
        old = old.filter(|_| has_data);
        // Something has the name already: a run before this one moved the notes there,
        // and `data` has appeared again since. It is set aside under another name, which
        // is written down first, so that it is told of.
        if let Some(old) = &mut old {
            if present(old).map_err(|e| failed(e))? {
                let name = self.free_name()?;
                if !record.ends_with(b"\n") {
                    record.push(b'\n');
                }
                record.extend(format!("{name}\nunclear\n").into_bytes());
                write_in(&there.root, RECORD, &record, steps)?;
                synced(steps, &there.root);
                *old = self.root.join(name);
            }
        }
        if let Some(old) = &old {
            steps.rename(&self.data, old).map_err(|e| failed(e))?;
        }
        if let Err(error) = steps.rename(&there.root, &self.data) {
            if old.is_some_and(|old| steps.rename(&old, &self.data).is_ok()) {
                synced(steps, &self.root);
            }
            return Err(failed(error));
        }
        // A power cut may lose either rename. Without the second one the copy and its mark
        // are still in `restoring`, with or without `data`; without the first one `data` is
        // as it was. [`Place::finish`] goes on from all of these.
        synced(steps, &self.root);
        // It came along if the record could not be put on the disk before.
        let _ = std::fs::remove_file(self.data.join(WHOLE));
        self.leave_word();
        Ok(true)
    }

    /// A name for a folder that is set aside, which nothing has yet.
    fn free_name(&self) -> Result<String, Error> {
        self.unused(ASIDE)
    }

    fn unused(&self, prefix: &str) -> Result<String, Error> {
        let mut number = SystemClock.now_ms();
        loop {
            let name = format!("{prefix}{number}");
            if !present(&self.root.join(&name)).map_err(|e| failed(e))? {
                return Ok(name);
            }
            number += 1;
        }
    }

    /// The name in the old mark for the folder of what was here, if it is one of this
    /// program.
    fn old_name(&self) -> Result<Option<String>, Error> {
        // Longer than any mark of this program, and no more than that.
        let mut mark = Vec::new();
        let file = File::open(self.next().root.join(WHOLE)).map_err(|e| failed(e))?;
        file.take(64)
            .read_to_end(&mut mark)
            .map_err(|e| failed(e))?;
        Ok(aside(&mark).map(str::to_owned))
    }

    /// Whether a restore is still to be gone on with.
    pub fn unfinished(&self) -> bool {
        self.pending_copy().unwrap_or(false)
    }

    /// Evaluate even an invalid instruction under the restore lock. A
    /// legacy mark alongside current data alone is not a pending restore.
    fn marked(&self) -> std::io::Result<bool> {
        let there = self.next().root;
        Ok(is_file(&there.join(RECORD))?
            || (is_file(&there.join(WHOLE))? && !present(&self.root.join("data"))?))
    }

    /// A hint for display. Before writing, check under the restore lock.
    /// An invalid legacy mark on its own is not a pending copy. Keep
    /// the folder: put_over sets it aside.
    fn pending_copy(&self) -> Result<bool, Error> {
        self.restore_paths()?;
        if !self.marked().map_err(|e| failed(e))? {
            return Ok(false);
        }
        Ok(
            is_file(&self.next().root.join(RECORD)).map_err(|e| failed(e))?
                || self.waiting().map_err(|e| failed(e))?
                || self.has_old_layout().map_err(|e| failed(e))?
                || self.old_name()?.is_some(),
        )
    }

    /// Where a backup is copied to before it takes the place of what is here.
    fn next(&self) -> Place {
        Place::of(&self.root.join("restoring"), self.memory)
    }

    /// Hold the parent before inspecting its child. For an old layout
    /// or a selected rescue the parent is the selected folder itself.
    fn vault_folders(&self, create: bool) -> Result<Option<rescue::Folders>, Error> {
        let mut folders = rescue::Folders::default();
        for folder in [&self.data, &self.vault] {
            if !self.restore_folder(folder)? {
                if !create {
                    return Ok(None);
                }
                std::fs::create_dir_all(folder).map_err(failed)?;
            }
            folders.hold(folder)?;
        }
        Ok(Some(folders))
    }

    /// Taking the lock can itself create a file. Check both directories
    /// first, then recheck with the lock held before reading any header.
    fn lock_vault<D: Disk>(
        &self,
        disk: &mut D,
        create: bool,
    ) -> Result<(D::Lock, rescue::Folders), Error> {
        let folders = self.vault_folders(create)?.ok_or(ErrorKind::NotFound)?;
        let lock = disk.lock(&self.vault.join("vault.lock"))?;
        if !self.restore_folder(&self.data)? || !self.restore_folder(&self.vault)? {
            return Err(ErrorKind::NotFound.into());
        }
        Ok((lock, folders))
    }

    /// Whether there is anything of a vault here, whole or not.
    pub fn is_empty(&self) -> Result<bool, Error> {
        let empty = self.current_vault_empty()?;
        if empty && self.linked_old_vault()? {
            return Err(ErrorKind::LinkedData.into());
        }
        Ok(empty)
    }

    fn current_vault_empty(&self) -> Result<bool, Error> {
        let Some(_folders) = self.vault_folders(false)? else {
            return Ok(true);
        };
        // The lock file alone is left by a vault that was never made.
        Ok(std::fs::read_dir(&self.vault)
            .map_err(failed)?
            .all(|entry| {
                entry.is_ok_and(|e| {
                    let name = e.file_name();
                    name == "vault.lock" || (name != "vault.hdr" && is_empty_dir(&e.path()))
                })
            }))
    }

    /// Whether a restore moves anything aside from here that is to be told of. Spaces can
    /// be left without a vault, and are moved along with it.
    fn has_notes(&self) -> Result<bool, Error> {
        let spaces = there(&self.spaces).unwrap_or(true) && !is_empty_dir(&self.spaces);
        Ok(!self.is_empty()? || spaces)
    }

    /// Makes a new vault. The recovery key is given out this once.
    pub fn create(&self, password: &str) -> Result<(Notes, Zeroizing<String>), Error> {
        // The form can stay open while another window restores a backup.
        // Recheck the layout before even creating data/vault, and hold the
        // locks in the same order as put_back. A separate vault has no data/.
        if self.is_old_layout() || self.is_rescue() {
            return Err(ErrorKind::Exists.into());
        }
        let _alone = if self.data != self.root {
            std::fs::create_dir_all(&self.root).map_err(|e| failed(e))?;
            let lock = RealDisk.lock(&self.root.join(RESTORES))?;
            // Check the entries themselves before looking for old folders.
            if self.pending_copy()? || self.has_old_layout().map_err(|e| failed(e))? {
                return Err(ErrorKind::Exists.into());
            }
            Some(lock)
        } else {
            None
        };
        let (library, key) = self.create_on(RealDisk, password, false)?;
        if self.data != self.root {
            self.leave_word();
        }
        Ok((Vaults::alone(library), key))
    }

    fn create_on<D: Disk>(
        &self,
        mut disk: D,
        password: &str,
        rescue: bool,
    ) -> Result<(Library<D>, Zeroizing<String>), Error> {
        let (lock, _folders) = self.lock_vault(&mut disk, true)?;
        if !self.is_empty()? {
            return Err(ErrorKind::Exists.into());
        }
        let params = Argon2Params::calibrated(self.memory)?;
        let make = if rescue { new_rescue } else { new_personal };
        let (unlocked, recovery) = make(password, params, self.memory, &mut SystemRng)?;
        let vault = unlocked.header.vault();
        let layout = Layout::new(&self.vault, &self.anchors, &vault);
        let now = SystemClock.now_ms();
        create(&mut disk, &layout, &unlocked, now, &mut SystemRng)?;
        let library = Library::open(disk, lock, layout, unlocked, Personal::new(Id(vault)))?;
        Ok((library, recovery.text()))
    }

    /// Where something can be jotted down while the notes are locked. `header` is that of
    /// the notes if they were open before, as nothing vouches for the one on the disk.
    pub fn inbox(&self, header: Option<&Header>) -> Option<Inbox> {
        let _folders = self.vault_folders(false).ok()??;
        match header {
            Some(header) => Inbox::of(&self.vault, header),
            None => Inbox::claimed(&mut RealDisk, &self.vault, &self.anchors),
        }
    }

    /// Whether a secret opens a vault that is still open, with the header it was opened
    /// with.
    pub fn check(&self, header: &Header, secret: &Secret) -> Result<(), Error> {
        match secret {
            Secret::Password(password) => check_password(header, password, self.memory),
            Secret::Recovery(key) => check_recovery(header, &RecoveryKey::parse(key)?),
            Secret::Quick(quick, short) => check_quick(header, quick, short, self.memory),
        }
    }

    /// Unlocks the vault and reads every note.
    pub fn unlock(&self, secret: &Secret) -> Result<Notes, Error> {
        self.read(self.open(secret)?)
    }

    /// Opens the vault, of which nothing is read yet.
    pub fn open(&self, secret: &Secret) -> Result<Opened, Error> {
        let (lock, folders) = self.lock_vault(&mut RealDisk, false)?;
        let (layout, unlocked) = self.header(&mut RealDisk, secret, false)?;
        Ok(Opened {
            lock,
            folders,
            layout,
            unlocked,
        })
    }

    fn header<D: Disk>(
        &self,
        disk: &mut D,
        secret: &Secret,
        rescue: bool,
    ) -> Result<(Layout, Unlocked), Error> {
        // Dropped, and so cleared, when this returns.
        let mut derived = Derived::default();
        let open = |disk: &mut D, paths: &HeaderPaths| match secret {
            Secret::Password(password) => {
                open_with_password_again(disk, paths, password, self.memory, &mut derived)
            }
            Secret::Recovery(key) => open_with_recovery(disk, paths, &RecoveryKey::parse(key)?),
            Secret::Quick(quick, short) => {
                open_with_quick_again(disk, paths, quick, short, self.memory, &mut derived)
            }
        };
        let (layout, unlocked) = if rescue {
            open::unlock_for_rescue(disk, &self.vault, &self.anchors, open)?
        } else {
            open::unlock(disk, &self.vault, &self.anchors, open)?
        };
        if self
            .rescued_id
            .is_some_and(|id| id != unlocked.header.vault())
        {
            return Err(ErrorKind::Damaged.into());
        }
        Ok((layout, unlocked))
    }

    /// Gives an open vault another master password. If that fails the old one, the new
    /// one or both open it.
    pub fn change_password(&self, vault: &mut Opened, password: &str) -> Result<(), Error> {
        change_password(
            &mut RealDisk,
            &vault.layout.header,
            &mut vault.unlocked,
            password,
            Argon2Params::calibrated(self.memory)?,
            self.memory,
            &mut SystemRng,
        )
    }

    /// What opens the vault with a short password until the program ends.
    pub fn quick(&self, vault: &Opened, short: &str) -> Result<Quick, Error> {
        Quick::new(&vault.unlocked, short, self.memory, &mut SystemRng)
    }

    /// Reads every note of an open vault.
    pub fn read(&self, vault: Opened) -> Result<Notes, Error> {
        let Opened {
            lock,
            folders: _folders,
            layout,
            unlocked,
        } = vault;
        let me = Id(unlocked.header.vault());
        let mine = Library::open(RealDisk, lock, layout, unlocked, Personal::new(me))?;
        let mut vaults = Vaults::alone(mine);
        // Earlier rescues have only the completion marker at the selected location.
        vaults.selected_rescue = self.is_rescue();
        let known: Vec<Space> = vaults.mine.spaces().cloned().collect();
        let lost = self.displaced(&known);
        vaults.lost = lost.iter().map(|space| space.vault).collect();
        // One that does not open keeps nobody from the personal notes.
        let mut said = Vec::new();
        if self.data != self.root && self.has_old_layout().unwrap_or(true) {
            said.push("可能另有舊版資料夾未併入，請保留 FastNotes 裡的舊資料，不要刪除".into());
        }
        for space in wanted(&known) {
            match self.open_space(space) {
                Ok(team) if vaults.team.is_none() => {
                    vaults.team = Some(team);
                    if let Err(error) = vaults.open_exchange() {
                        note("Team", error.kind);
                        said.push("團隊空間的同步紀錄有問題，目前只能閱讀".into());
                    }
                }
                Ok(_) => said.push("還有另一個團隊空間，沒有顯示，檔案都保留著".into()),
                Err(error) => {
                    let why = explain_store(error.kind);
                    let why = why.trim_end_matches('。');
                    let folder = space.shared.as_ref().map(|shared| &shared.folder);
                    let folder = folder.filter(|folder| !folder.is_empty());
                    // Only here, on the screen: no file that is not encrypted has it.
                    let which = match folder.filter(|_| vaults.lost.contains(&space.vault)) {
                        Some(folder) => format!("（共用資料夾：{folder}）"),
                        None => String::new(),
                    };
                    let anew = match vaults.lost.contains(&space.vault) {
                        true => "。還原的備份裡沒有它，可以到「共用」頁貼邀請重新加入，或另建一個",
                        false => "",
                    };
                    said.push(format!("團隊空間{which}無法開啟：{why}{anew}"));
                }
            }
        }
        for (vault, here) in self.kept_aside(&known) {
            vaults.keep_aside(vault, here);
        }
        if self.unknown_space(&known) {
            let words = "有一個團隊空間的資料夾找不到金鑰，裡面可能有還沒送出的修改，請不要刪除";
            said.push(words.into());
        }
        vaults.trouble = (!said.is_empty()).then(|| said.join("；"));
        Ok(vaults)
    }

    /// Opens the vault of a space.
    pub(crate) fn open_space(&self, space: &Space) -> Result<Library<RealDisk, Team>, Error> {
        let root = self.spaces.join(folder(&space.vault));
        let layout = Layout::new(&root, &self.anchors, &space.vault);
        let lock = RealDisk.lock(&layout.lock)?;
        let key = MasterKey::from_stored(space.key.clone());
        let unlocked = open_team(&mut RealDisk, &layout.header, key)?;
        if unlocked.header.vault() != space.vault {
            return Err(ErrorKind::Damaged.into());
        }
        // As long as it is not shared, only who made it is in it. After that the list of
        // members says who the manager is.
        let manager = match space.shared {
            Some(_) => Id([0; 16]),
            None => space.me,
        };
        let shelf = Team::new(manager, space.me);
        let library = Library::open(RealDisk, lock, layout, unlocked, shelf)?;
        // Left over if the program stopped right after the key was kept.
        let _ = std::fs::remove_file(root.join(MAKING));
        Ok(library)
    }

    /// Whether there is a vault below the spaces that no key was kept for.
    fn unknown_space(&self, known: &[Space]) -> bool {
        let known: Vec<String> = known.iter().map(|space| folder(&space.vault)).collect();
        let (found, _) = vaults_below(&self.spaces);
        found.iter().any(|name| !known.contains(name))
    }

    /// Makes a team space with this user as its manager, and keeps its key in the
    /// personal vault, which has to be open for writing.
    pub fn found_space(
        &self,
        mine: &mut Library<RealDisk>,
    ) -> Result<Library<RealDisk, Team>, SaveError> {
        let me = new_id(&mut SystemRng)?;
        let space = self.make_space(mine, me, None)?;
        let mut team = self.open_space(&space)?;
        team.start_writing(false, &SystemClock)?;
        Ok(team)
    }

    /// Makes the vault of a space, and keeps its key.
    pub(crate) fn make_space(
        &self,
        mine: &mut Library<RealDisk>,
        me: Id,
        shared: Option<Shared>,
    ) -> Result<Space, SaveError> {
        // A space whose key could not be kept is of no use.
        if !mine.writes() {
            return Err(Error::new(ErrorKind::ReadOnly).into());
        }
        // A space that a restore could not bring back makes way for this one, and so do
        // those it was to replace. Their keys are kept, as their files may still be
        // brought back by hand.
        let known: Vec<Space> = mine.spaces().cloned().collect();
        let gone = self.displaced(&known);
        // One that does not open today still is the space of this user. Nothing is
        // written before this is known.
        let instead = shared.as_ref().and_then(|shared| shared.instead);
        let used = |space: &Space| {
            let leaving = gone.iter().any(|gone| gone.vault == space.vault);
            !is_archived(space) && Some(space.vault) != instead && !leaving
        };
        if known.iter().any(used) {
            return Err(Error::new(ErrorKind::Exists).into());
        }
        for space in gone {
            // It is to be told of if its folder is here; that it is not was said when
            // the restore was done.
            let noted = !self.has_space(space);
            archive(mine, space.clone(), noted)?;
        }
        let unlocked = new_team(&mut SystemRng)?;
        let space = Space {
            vault: unlocked.header.vault(),
            key: unlocked.key.stored(),
            me,
            shared,
        };
        let root = self.spaces.join(folder(&space.vault));
        std::fs::create_dir_all(&root).map_err(|e| failed(e))?;
        let layout = Layout::new(&root, &self.anchors, &space.vault);
        let _lock = RealDisk.lock(&layout.lock)?;
        let making = root.join(MAKING);
        File::create_new(&making)
            .and_then(|file| file.sync_all())
            .map_err(|e| failed(e))?;
        RealDisk.sync_dir(&root)?;
        let now = SystemClock.now_ms();
        create(&mut RealDisk, &layout, &unlocked, now, &mut SystemRng)?;
        mine.keep_space(space.clone(), &SystemClock, &mut SystemRng)?;
        // One that stays is removed when the space is next opened.
        let _ = std::fs::remove_file(&making);
        Ok(space)
    }

    /// Lets go of a space with nothing in it that anyone could miss, whose vault is
    /// closed.
    pub(crate) fn drop_space(
        &self,
        mine: &mut Library<RealDisk>,
        space: &Space,
    ) -> Result<(), SaveError> {
        mine.drop_space(space.id(), &SystemClock, &mut SystemRng)?;
        // Without the key it is of no use, but in nobody's way either.
        let _ = std::fs::remove_dir_all(self.spaces.join(folder(&space.vault)));
        Ok(())
    }
}

impl<C: Clock, R: Rng> Desk<RealDisk, C, R> {
    /// Makes the team space of this user.
    pub fn found(&mut self, place: &Place) -> Result<(), SaveError> {
        let team = place.found_space(self.personal())?;
        self.join(team);
        self.show_aside(place);
        Ok(())
    }

    /// Takes up the vaults that making a space has just put out of use, so that they are
    /// told of at once.
    pub(crate) fn show_aside(&mut self, place: &Place) {
        let known: Vec<Space> = self.vaults().mine.spaces().cloned().collect();
        for (vault, here) in place.kept_aside(&known) {
            self.vaults_mut().keep_aside(vault, here);
        }
    }
}

/// The spaces whose vaults are to be open, and in every backup: those that the user was
/// let into and whose place no other has taken.
pub(crate) fn wanted(known: &[Space]) -> impl Iterator<Item = &Space> {
    let ready = || known.iter().filter(|space| !space.waits());
    ready().filter(move |space| {
        let mut others = ready().filter_map(|other| other.shared.as_ref());
        !others.any(|other| other.instead == Some(space.vault))
    })
}

/// Whether something is at `path`. It is an error if that cannot be told, but not if a
/// file is where one of its folders should be.
fn there(path: &Path) -> std::io::Result<bool> {
    match path.try_exists() {
        Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => Ok(false),
        found => found,
    }
}

/// Whether there is a header of a vault in this folder; `None` if that cannot be told,
/// which is never taken to say that there is nothing.
fn has_vault(root: &Path) -> Option<bool> {
    let found = ["vault.hdr", "vault.hdr2"].map(|name| there(&root.join(name)));
    match found {
        [Ok(true), _] | [_, Ok(true)] => Some(true),
        [Ok(false), Ok(false)] => Some(false),
        [Err(error), _] | [_, Err(error)] => {
            failed(error);
            None
        }
    }
}

/// The names of the folders below `spaces` with a vault that was finished, in order,
/// and whether all of it could be looked through. Making one may have stopped before
/// there was anything in it, or before its key was kept: then nobody has written in it.
fn vaults_below(spaces: &Path) -> (Vec<String>, bool) {
    match std::fs::read_dir(spaces) {
        Ok(entries) => finished_below(entries.map(|entry| entry.map(|entry| entry.path()))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Vec::new(), true),
        Err(error) => finished_below(std::iter::once(Err(error))),
    }
}

/// [`vaults_below`] for what the folder lists. What can be seen is kept.
fn finished_below(entries: impl Iterator<Item = std::io::Result<PathBuf>>) -> (Vec<String>, bool) {
    // A file among them has nothing below it.
    let finished = |folder: &Path| -> std::io::Result<bool> {
        let has = there(&folder.join("vault.hdr"))? || there(&folder.join("vault.hdr2"))?;
        Ok(has && !there(&folder.join(MAKING))?)
    };
    let mut names = Vec::new();
    let mut all = true;
    for entry in entries {
        match entry.and_then(|folder| Ok((finished(&folder)?, folder))) {
            Ok((true, folder)) => {
                let name = folder.file_name().unwrap_or_default();
                names.push(name.to_string_lossy().into_owned());
            }
            Ok((false, _)) => {}
            Err(error) => {
                fast_log::error("Restore", &error);
                all = false;
            }
        }
    }
    names.sort();
    (names, all)
}

/// Keeps a space only for its key and files: it takes its own place, see [`is_archived`].
/// `noted` is whether the user needs no more telling of it.
fn archive(mine: &mut Library<RealDisk>, mut space: Space, noted: bool) -> Result<(), SaveError> {
    let vault = space.vault;
    if space.shared.is_none() {
        // Only the last field means anything; the format has no shorter way.
        let rng = &mut SystemRng;
        let keys = SeatKeys::random(rng)?;
        space.shared = Some(Shared {
            space: new_id(rng)?,
            seat: [keys.signing.stored(), keys.opening.stored()],
            owner: None,
            folder: String::new(),
            invites: Vec::new(),
            asking: None,
            instead: None,
            noted,
        });
    }
    if let Some(shared) = &mut space.shared {
        shared.instead = Some(vault);
        shared.noted = noted;
    }
    mine.change_space(space, &SystemClock, &mut SystemRng)
}

/// Copies a folder of a vault, without its lock, and puts the copy on the disk. Anything
/// but files and folders is not of this program.
fn copy_folder(from: &Path, to: &Path, stage: &mut Stage<'_>) -> std::io::Result<()> {
    stage.create_dir(to).map_err(std::io::Error::other)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if kind.is_dir() {
            copy_folder(&from, &to, stage)?;
        } else if !kind.is_file() {
            return Err(std::io::ErrorKind::Unsupported.into());
        } else if entry.file_name() != "vault.lock" {
            copy_file(&from, &to, stage)?;
        }
    }
    RealDisk.sync_dir(to).map_err(std::io::Error::other)
}

fn copy_file(from: &Path, to: &Path, stage: &mut Stage<'_>) -> std::io::Result<()> {
    let mut to = stage.create_new(to).map_err(std::io::Error::other)?;
    std::io::copy(&mut File::open(from)?, &mut to)?;
    to.sync_all()
}

/// The steps on the disk at which what is half done can stop, so that tests can make
/// them fail.
trait Steps {
    fn rename(&mut self, from: &Path, to: &Path) -> std::io::Result<()>;

    /// Puts the names in a folder on the disk.
    fn sync(&mut self, folder: &Path) -> Result<(), Error> {
        RealDisk.sync_dir(folder)
    }
}

impl<F: FnMut(&Path, &Path) -> std::io::Result<()>> Steps for F {
    fn rename(&mut self, from: &Path, to: &Path) -> std::io::Result<()> {
        self(from, to)
    }
}

fn real(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
}

/// Syncs a folder where going on is right even if that fails: a folder that never syncs
/// must not keep the notes shut. True if it is on the disk.
fn synced(steps: &mut dyn Steps, folder: &Path) -> bool {
    let synced = steps.sync(folder).is_ok();
    if !synced {
        fast_log::error("Restore", "Unsynced");
    }
    synced
}

/// Only the exact message left by `leave_word`, with nothing after it.
fn move_notice(file: File) -> bool {
    let mut bytes = Vec::new();
    file.take(MOVED.len() as u64 + 1)
        .read_to_end(&mut bytes)
        .is_ok()
        && bytes == MOVED.as_bytes()
}

/// Whether the first section of a record says that it is of a mere move.
fn says_moved(text: &str) -> bool {
    let section = text.lines().skip(1);
    let mut section = section.take_while(|line| aside(line.as_bytes()).is_none());
    section.any(|line| line == "moved")
}

/// Whether a name of a folder may be in a record and be shown from it.
fn plain_name(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.');
    !name.is_empty() && name.len() <= MOST_FOLDER && name.bytes().all(plain)
}

/// What [`RECORD`] says of a restore. Only the names of folders that lie openly on this
/// disk may be in it: it is not encrypted.
fn record(name: &str, restored: &Restored) -> String {
    let mut lines = vec![name.to_string()];
    if restored.jots_left > 0 {
        lines.push(format!("jots {}", restored.jots_left));
    }
    let old = restored.old_left.iter().map(|folder| ("old", folder));
    let newer = restored.newer.iter().map(|folder| ("newer", folder));
    let missing = restored.missing.iter().flatten();
    let missing = missing.map(|folder| ("missing", folder));
    let folders: Vec<_> = old.chain(newer).chain(missing).collect();
    // One with another name is not written, but it is not forgotten either.
    let odd = folders.iter().any(|(_, folder)| !plain_name(folder));
    let said = [
        (restored.jots_unread, "jots-unread"),
        (restored.spaces_unread, "spaces-unread"),
        (restored.unclear, "unclear"),
        // Not `unclear`, which alone says that the record is of a move of the layout.
        (odd, "odd"),
    ];
    lines.extend(
        said.iter()
            .filter(|(is, _)| *is)
            .map(|(_, word)| word.to_string()),
    );
    let folders = folders.iter().filter(|(_, folder)| plain_name(folder));
    lines.extend(folders.map(|(word, folder)| format!("{word} {folder}")));
    let unnamed = restored.missing.iter().filter(|folder| folder.is_none());
    lines.extend(unnamed.map(|_| "missing".to_string()));
    lines.push(String::new());
    lines.join("\n")
}

/// Read at most one extra byte to distinguish a long record from a complete one.
fn record_bytes(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match looked(path)? {
        Some(found) if found.is_file() => {}
        Some(_) => return Err(std::io::ErrorKind::InvalidData.into()),
        None => return Ok(None),
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MOST_RECORD + 1)
        .read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// The text of a record, `None` if there is none, and an error if it cannot be read.
fn read_record(path: &Path) -> Result<Option<String>, ()> {
    let unread = |error: std::io::Error| fast_log::error("Restore", &error);
    let Some(bytes) = record_bytes(path).map_err(unread)? else {
        return Ok(None);
    };
    if bytes.len() as u64 > MOST_RECORD {
        return Err(());
    }
    let text = String::from_utf8(bytes).map_err(|_| ())?;
    let first = text.split('\n').next().unwrap_or_default();
    match aside(first.as_bytes()) {
        Some(_) => Ok(Some(text)),
        None => Err(()),
    }
}

/// Writes a file that is there under its name only once all of it is on the disk. That
/// the name is on the disk too takes a sync of the folder, which is left to the caller.
fn write_in(folder: &Path, name: &str, bytes: &[u8], steps: &mut dyn Steps) -> Result<(), Error> {
    let part = folder.join(format!(
        ".{name}-{}-{}.tmp",
        std::process::id(),
        SystemClock.now_ms()
    ));
    let mut file = File::create_new(&part).map_err(|e| failed(e))?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let named = written.and_then(|()| steps.rename(&part, &folder.join(name)));
    if named.is_err() {
        let _ = std::fs::remove_file(part);
    }
    named.map_err(|e| failed(e))
}

/// What is under this name, a link not followed.
fn looked(path: &Path) -> std::io::Result<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(found) => Ok(Some(found)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether anything has this name.
fn present(path: &Path) -> std::io::Result<bool> {
    Ok(looked(path)?.is_some())
}

/// Whether an ordinary file has this name. Only that is a mark.
fn is_file(path: &Path) -> std::io::Result<bool> {
    Ok(looked(path)?.is_some_and(|found| found.is_file()))
}

/// Whether this is a folder, or a link to one.
fn is_folder(path: &Path) -> std::io::Result<bool> {
    match std::fs::metadata(path) {
        Ok(found) => Ok(found.is_dir()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// The folder name in a mark, if it is one that this program writes.
fn aside(mark: &[u8]) -> Option<&str> {
    let name = std::str::from_utf8(mark).ok()?;
    let digits = name.strip_prefix(ASIDE)?;
    let number = (1..=20).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit());
    number.then_some(name)
}

fn folder(vault: &[u8; 16]) -> String {
    Id(*vault).to_string()
}

fn is_empty_dir(path: &Path) -> bool {
    std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::share::Standing;

    const PASSWORD: &str = "夠長的主密碼 一二三四五六";

    #[cfg(windows)]
    #[test]
    fn a_canonical_rescue_path_and_a_picked_backup_can_share_a_drive() {
        let rescued = Path::new(r"\\?\C:\Notes\Rescued");
        let backup = Path::new(r"c:\Backups");
        assert!(Place::of(rescued, 0).shares_disk(backup));
        assert!(Place::new(backup, 0).shares_disk(rescued));
        assert!(!Place::of(rescued, 0).shares_disk(Path::new(r"D:\Backups")));
    }

    fn fresh(name: &str) -> PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
        let root = root.join(name);
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// A folder in each part, with these words in it.
    fn fill(folder: &Path, words: &str) {
        for part in PARTS {
            std::fs::create_dir_all(folder.join(part)).unwrap();
            std::fs::write(folder.join(part).join("x"), words).unwrap();
        }
    }

    /// What is in each part of a folder.
    fn found_in(folder: &Path) -> [String; 3] {
        PARTS.map(|part| std::fs::read_to_string(folder.join(part).join("x")).unwrap_or_default())
    }

    fn all(folder: &Path, words: &str) -> bool {
        found_in(folder).iter().all(|found| found == words)
    }

    /// A place with something in every part, and something restored that is whole.
    fn stopped(name: &str) -> Place {
        let root = fresh(name);
        let place = Place::new(&root, 0);
        fill(&place.data, "here");
        fill(&place.next().root, "restored");
        let record = place.next().root.join(RECORD);
        std::fs::write(record, "before-restore-1\n").unwrap();
        place
    }

    /// Fails the renames with these numbers, counting from 0.
    fn failing(at: &[usize]) -> impl FnMut(&Path, &Path) -> std::io::Result<()> + '_ {
        let mut number = 0;
        move |from, to| {
            number += 1;
            match at.contains(&(number - 1)) {
                true => Err(std::io::ErrorKind::PermissionDenied.into()),
                false => std::fs::rename(from, to),
            }
        }
    }

    /// Fails every rename from this one on, as if the computer went off.
    fn cut_at(first: usize) -> impl FnMut(&Path, &Path) -> std::io::Result<()> {
        let mut number = 0;
        move |from, to| {
            number += 1;
            match number > first {
                true => Err(std::io::ErrorKind::PermissionDenied.into()),
                false => std::fs::rename(from, to),
            }
        }
    }

    fn set_aside(root: &Path) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(root).unwrap();
        let mut found: Vec<PathBuf> = entries
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(ASIDE)
            })
            .collect();
        found.sort();
        found
    }

    fn link_folder(root: &Path, name: &str) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("outside"), root.join(name)).unwrap();
        #[cfg(windows)]
        {
            // A selected rescue uses a canonical drive path. Give cmd.exe
            // the ordinary drive spelling for its working directory.
            let root = root.to_str().unwrap();
            let made = std::process::Command::new("cmd.exe")
                .current_dir(root.strip_prefix(r"\\?\").unwrap_or(root))
                .args([
                    "/d",
                    "/c",
                    "mklink",
                    "/j",
                    &name.replace('/', "\\"),
                    "outside",
                ])
                .output()
                .unwrap();
            assert!(made.status.success(), "{name}");
        }
    }

    #[test]
    fn a_restore_refuses_redirected_roots_and_windows_junctions() {
        use std::fs;
        let (found, secret) = backed("restore-redirect");
        for name in [
            "data",
            "data/vault",
            "restoring",
            #[cfg(windows)]
            "restoring/restored",
            #[cfg(windows)]
            "restoring/whole",
            #[cfg(windows)]
            "data/restored",
        ] {
            let root = fresh(&format!("restore-redirect/{}", name.replace('/', "-")));
            let mut place = Place::new(&root, 256 << 20);
            let other = root.join("outside");
            fill(&other, "original");
            let record = other.join(RECORD);
            fs::write(&record, "before-restore-1\n").unwrap();
            let link = root.join(name);
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            link_folder(&root, name);
            let kind = place.settle().unwrap_err().kind;
            if matches!(name, "data" | "data/vault") {
                assert_eq!(kind, ErrorKind::LinkedData);
                let why = explain_store(kind);
                assert!(
                    why.contains("data") && why.contains("vault") && why.contains("連結"),
                    "{why}"
                );
                assert!(why.contains("原庫") && why.contains("所選資料夾"), "{why}");
                assert!(why.contains("實體資料夾") && !why.contains("損壞"), "{why}");
                assert!(!why.contains("還原") && !why.contains("救援"), "{why}");
                assert_eq!(place.is_empty().unwrap_err().kind, kind);
                assert!(matches!(place.open(&secret), Err(e) if e.kind == kind));
                // An already selected, flat vault can also be replaced by a link.
                let flat = Place::of(&link, 256 << 20);
                assert_eq!(flat.is_empty().unwrap_err().kind, kind);
                assert!(matches!(flat.open(&secret), Err(e) if e.kind == kind));
            } else {
                assert_eq!(kind, ErrorKind::Damaged, "{name}");
            }
            assert_eq!(place.restore(&found, &secret).unwrap_err().kind, kind);
            assert!(place.create(PASSWORD).is_err());
            place.dismiss();
            assert!(fs::symlink_metadata(&link).is_ok() && set_aside(&root).is_empty());
            assert!(all(&other, "original") && !other.join("vault/vault.lock").exists());
            assert!(!other.join("vault.lock").exists());
            assert_eq!(fs::read(record).unwrap(), b"before-restore-1\n");
            if matches!(name, "data" | "data/vault") {
                // A broken link still occupies the name. Putting the real folder back works.
                fs::rename(&other, root.join("kept")).unwrap();
                assert_eq!(place.settle().unwrap_err().kind, ErrorKind::LinkedData);
                assert_eq!(place.is_empty().unwrap_err().kind, ErrorKind::LinkedData);
                assert!(matches!(place.open(&secret), Err(e) if e.kind == ErrorKind::LinkedData));
                fs::rename(&link, root.join("pointer")).unwrap();
                fs::rename(root.join("kept"), &link).unwrap();
                assert!(!place.settle().unwrap() && all(&link, "original"));
            }
        }
    }

    #[test]
    fn the_vault_folder_is_checked_again_for_old_and_selected_rescue_layouts() {
        use std::fs;
        let (root, id) = old_layout("linked-vault-old");
        let mut old = Place::new(&root.canonicalize().unwrap(), 256 << 20);
        assert!(!old.settle_by(&mut cut_at(1)).unwrap() && old.is_old_layout());
        let parent = fresh("linked-vault-rescue").canonicalize().unwrap();
        let secret = Secret::Password(Zeroizing::new(PASSWORD.into()));
        let saved = old
            .rescue(&parent, &secret, PASSWORD, Default::default())
            .unwrap();
        let selected = old.rescued(&saved.place.root).unwrap();
        assert!(selected.is_rescue());
        for place in [old, selected] {
            assert!(!place.is_empty().unwrap());
            let kept = place.root.join("kept");
            fs::rename(&place.vault, &kept).unwrap();
            let outside = place.root.join("outside");
            fs::create_dir(&outside).unwrap();
            link_folder(&place.root, "vault");
            if place.is_old_layout() {
                let mut start = Place::new(&place.root, place.memory);
                assert_eq!(start.settle().unwrap_err().kind, ErrorKind::LinkedData);
                assert!(!start.data.exists());
            }
            assert_eq!(place.is_empty().unwrap_err().kind, ErrorKind::LinkedData);
            assert!(matches!(place.open(&secret), Err(e) if e.kind == ErrorKind::LinkedData));
            let flat = Place::of(&place.root, place.memory);
            assert!(matches!(flat.create(PASSWORD), Err(e) if e.kind == ErrorKind::LinkedData));
            assert!(is_empty_dir(&outside));
            fs::rename(&place.vault, place.root.join("pointer")).unwrap();
            fs::rename(kept, &place.vault).unwrap();
            opens_with(&place, id);
        }
    }

    #[cfg(windows)]
    #[test]
    fn both_folders_stay_in_place_while_the_opened_header_is_in_use() {
        use std::fs;
        let root = fresh("opened-folders");
        let place = Place::new(&root, 256 << 20);
        let (notes, key) = place.create(PASSWORD).unwrap();
        drop(notes);
        let opened = place.open(&Secret::Recovery(key)).unwrap();
        let moved = root.join("moved");
        for folder in [&place.vault, &place.data] {
            assert!(fs::rename(folder, &moved).is_err());
        }
        drop(opened);
        for folder in [&place.vault, &place.data] {
            fs::rename(folder, &moved).unwrap();
            fs::rename(&moved, folder).unwrap();
        }
    }

    #[test]
    fn a_broken_version_can_be_restored_without_discarding_the_original() {
        let (found, secret) = backed("restore-version-backup");
        let root = fresh("restore-version");
        let place = Place::new(&root, 256 << 20);
        let (notes, _) = place.create(PASSWORD).unwrap();
        let (layout, _) = notes.mine.source();
        drop(notes);
        let mut originals = Vec::new();
        for path in [
            layout.header.first,
            layout.header.second,
            layout.header.outside,
        ] {
            let mut bytes = std::fs::read(&path).unwrap();
            bytes[4..6].copy_from_slice(&[255, 127]);
            std::fs::write(&path, &bytes).unwrap();
            originals.push((path, bytes));
        }
        assert!(matches!(place.open(&secret), Err(e) if e.kind == ErrorKind::NewerVersion));
        place.restore(&found, &secret).unwrap();
        let kept = set_aside(&root);
        assert_eq!(kept.len(), 1);
        for (path, bytes) in originals {
            let original = kept[0].join(path.strip_prefix(&place.data).unwrap());
            assert!(std::fs::read(original).unwrap() == bytes);
        }
        assert!(place.unlock(&secret).is_ok());
    }

    #[test]
    fn staging_discards_only_its_own_files_and_never_a_marked_copy() {
        use std::fs;
        let root = fresh("restore-ownership");
        let empty = root.join("empty");
        fs::create_dir(&empty).unwrap();
        let mut borrowed = Stage::begin(&empty).unwrap();
        assert!(borrowed.remove(&empty).is_err());
        borrowed.discard(0).unwrap();
        assert!(empty.is_dir());
        let next = root.join("restoring");
        let mut stage = Stage::begin(&next).unwrap();
        let folder = next.join("vault");
        stage.create_dir(&folder).unwrap();
        let file = folder.join("new");
        let replacement = folder.join("replaced");
        let other = folder.join("other");
        drop(stage.create_new(&file).unwrap());
        drop(stage.create_new(&replacement).unwrap());
        fs::rename(&replacement, root.join("kept")).unwrap();
        fs::write(&replacement, b"different").unwrap();
        fs::write(&other, b"foreign").unwrap();
        assert!(stage.create_new(&other).is_err() && stage.remove(&other).is_err());
        assert!(stage.remove(&replacement).is_err());
        assert!(stage.discard(0).is_err());
        assert!(!file.exists());
        assert_eq!(fs::read(&replacement).unwrap(), b"different");
        assert_eq!(fs::read(&other).unwrap(), b"foreign");
        assert!(root.join("kept").is_file());
        for name in [RECORD, WHOLE, RETIRED] {
            let next = root.join(format!("marked-{name}"));
            let mut stage = Stage::begin(&next).unwrap();
            drop(stage.create_new(&next.join("only")).unwrap());
            fs::write(next.join(name), "mark").unwrap();
            assert!(stage.remove(&next.join("only")).is_err());
            assert!(stage.discard(0).is_err());
            assert!(next.join("only").is_file() && next.join(name).is_file());
        }
    }

    #[test]
    fn a_replaced_parent_is_never_a_staging_directory() {
        use std::fs;
        let root = fresh("restore-replaced-parent");
        let next = root.join("restoring");
        let mut stage = Stage::begin(&next).unwrap();
        let folder = next.join("vault");
        stage.create_dir(&folder).unwrap();
        let path = folder.join("file");
        drop(stage.create_new(&path).unwrap());
        fs::rename(&folder, root.join("original")).unwrap();
        fs::create_dir(&folder).unwrap();
        // The file itself has the expected identity but the parent does not.
        fs::rename(root.join("original/file"), &path).unwrap();
        assert!(stage.discard(0).is_err());
        assert!(path.is_file() && root.join("original").is_dir());
    }

    #[test]
    fn a_power_cut_anywhere_in_a_restore_leaves_no_mix() {
        let (found, secret) = backed("put-cut");
        for for_good in [true, false] {
            for n in 0.. {
                let root = fresh(&format!("put-cut/notes-{for_good}-{n}"));
                let place = Place::new(&root, 256 << 20);
                fill(&place.data, "here");
                let done = match for_good {
                    true => place.put_back(&found, &secret, &mut cut_at(n)),
                    false => place.put_back(&found, &secret, &mut failing(&[n])),
                };
                if done.is_ok() {
                    // There is no rename left to fail.
                    assert!(all(&set_aside(&root)[0], "here"));
                    assert!(!place.unfinished() && !place.next().root.exists());
                    break;
                }
                if !for_good {
                    // What was done is undone, and nothing is gone on with.
                    assert!(!place.unfinished(), "{n}");
                    assert!(all(&place.data, "here"), "{n}");
                }
                let mut again = Place::new(&root, 256 << 20);
                again.settle().unwrap();
                assert!(!again.unfinished(), "{n}");
                let aside = set_aside(&root);
                if all(&again.data, "here") {
                    assert_eq!(again.told(), None);
                } else {
                    assert!(all(&again.data, ""), "{for_good} {n}");
                    assert!(again.data.join("vault/vault.hdr").exists(), "{n}");
                    assert!(all(&aside[0], "here"), "{for_good} {n}");
                    assert!(again.data.join(RECORD).is_file(), "{n}");
                }
            }
        }
    }

    /// Fails the steps, renames and syncs counted as one, for which this says so.
    struct Broken<F: FnMut(usize, &Path) -> bool> {
        number: usize,
        fails: F,
    }

    fn broken<F: FnMut(usize, &Path) -> bool>(fails: F) -> Broken<F> {
        Broken { number: 0, fails }
    }

    impl<F: FnMut(usize, &Path) -> bool> Broken<F> {
        /// `target` is what a rename makes, or the folder that is synced.
        fn step(&mut self, target: &Path) -> bool {
            self.number += 1;
            (self.fails)(self.number - 1, target)
        }
    }

    impl<F: FnMut(usize, &Path) -> bool> Steps for Broken<F> {
        fn rename(&mut self, from: &Path, to: &Path) -> std::io::Result<()> {
            match self.step(to) {
                true => Err(std::io::ErrorKind::PermissionDenied.into()),
                false => std::fs::rename(from, to),
            }
        }

        fn sync(&mut self, folder: &Path) -> Result<(), Error> {
            match self.step(folder) {
                true => Err(ErrorKind::Io.into()),
                false => RealDisk.sync_dir(folder),
            }
        }
    }

    /// Every rename works, and no folder is ever synced.
    struct Unsyncable;

    impl Steps for Unsyncable {
        fn rename(&mut self, from: &Path, to: &Path) -> std::io::Result<()> {
            std::fs::rename(from, to)
        }

        fn sync(&mut self, _: &Path) -> Result<(), Error> {
            Err(ErrorKind::Io.into())
        }
    }

    /// The notes in the old place or in `data` are all of these words.
    fn readable(place: &Place, words: &str, what: &str) {
        assert!(
            all(&place.data, words),
            "{what} {:?}",
            found_in(&place.data)
        );
    }

    #[test]
    fn folders_that_never_sync_do_not_keep_the_notes_shut() {
        // An older layout stays where it is.
        let root = flat("unsynced-layout");
        let mut place = Place::new(&root, 0);
        for start in 0..3 {
            assert!(!place.settle_by(&mut Unsyncable).unwrap(), "{start}");
            assert!(place.is_old_layout() && !place.unfinished(), "{start}");
            readable(&place, "here", "layout");
        }
        let (root, id) = old_layout("unsynced-notes");
        let mut place = Place::new(&root, 256 << 20);
        assert!(!place.settle_by(&mut Unsyncable).unwrap());
        opens_with(&place, id);

        // A move of the layout that stopped anywhere.
        for n in 0..6 {
            let root = flat(&format!("unsynced-move-{n}"));
            let _ = Place::new(&root, 0).settle_by(&mut cut_at(n));
            for start in 0..3 {
                let mut place = Place::new(&root, 0);
                let what = format!("{n} {start}");
                assert!(!place.settle_by(&mut Unsyncable).unwrap(), "{what}");
                readable(&place, "here", &what);
                assert!(set_aside(&root).is_empty(), "{what}");
            }
        }

        // A restore of an older version, stopped after each of its moves.
        for moves in 0..=OLD_MOVES.len() {
            let root = old_stopped(&format!("unsynced-old-{moves}"), moves);
            for start in 0..3 {
                let mut place = Place::new(&root, 0);
                let ended = place.settle_by(&mut Unsyncable).unwrap();
                assert_eq!(ended, start == 0, "{moves} {start}");
                ended_as_restored(&place, &format!("{moves} {start}"));
                assert!(!place.data.join(WHOLE).exists());
            }
        }

        // A restore of this version, stopped at each rename.
        for n in 0..2 {
            let place = stopped(&format!("unsynced-swap-{n}"));
            assert!(place.finish(&mut cut_at(n)).is_err());
            for start in 0..3 {
                let mut again = Place::new(&place.root, 0);
                again.settle_by(&mut Unsyncable).unwrap();
                // With nothing moved, the restore was given up.
                let words = if n == 1 { "restored" } else { "here" };
                readable(&again, words, &format!("{n} {start}"));
            }
        }
    }

    #[test]
    fn writing_after_a_swap_with_unsynced_folders_survives_restart() {
        for moved in [false, true] {
            let root = fresh(&format!("restore-unsynced-write-{moved}"));
            let mut place = Place::new(&root, 256 << 20);
            fill(&place.data, "here");
            let copy = place.next();
            drop(copy.create(PASSWORD).unwrap());
            std::fs::write(copy.root.join(RECORD), "before-restore-1\n").unwrap();
            let old = root.join("before-restore-1");
            if moved {
                std::fs::rename(&place.data, &old).unwrap();
            }
            let mut renames = Vec::new();
            let mut steps = broken(|_, to| {
                if to == root {
                    return true;
                }
                renames.push(to.to_owned());
                false
            });
            assert!(place.settle_by(&mut steps).unwrap());
            let expected = if moved {
                vec![place.data.clone()]
            } else {
                vec![old.clone(), place.data.clone()]
            };
            assert_eq!(renames, expected);
            assert!(all(&old, "here") && !place.unfinished());
            let secret = Secret::Password(Zeroizing::new(PASSWORD.into()));
            let mut desk = Desk::new(place.unlock(&secret).unwrap(), SystemClock, SystemRng, 0);
            desk.start_writing(false).unwrap();
            let id = desk.begin(crate::vaults::Home::Mine).unwrap();
            let now = std::time::Instant::now();
            desk.touched(now);
            desk.save("之後", "一\n", now).unwrap();
            drop(desk);
            let mut again = Place::new(&root, 256 << 20);
            assert!(!again.settle_by(&mut Unsyncable).unwrap());
            opens_with(&again, id);
            assert!(all(&old, "here") && !again.unfinished());
        }
    }

    #[test]
    fn a_move_of_the_layout_that_fails_at_any_step_leaves_the_notes_open() {
        const STEPS: usize = 14;
        let mut plans: Vec<(String, Vec<usize>, usize)> = Vec::new();
        for n in 0..STEPS {
            plans.push((format!("one-{n}"), vec![n], usize::MAX));
            plans.push((format!("from-{n}"), Vec::new(), n));
            for m in n + 1..STEPS {
                plans.push((format!("two-{n}-{m}"), vec![n, m], usize::MAX));
            }
        }
        for (what, at, from) in &plans {
            let root = flat(&format!("layout-steps-{what}"));
            let mut place = Place::new(&root, 0);
            let done = place.settle_by(&mut broken(|n, _| at.contains(&n) || n >= *from));
            match done {
                Ok(ended) => {
                    assert!(!ended, "{what}");
                    readable(&place, "here", what);
                }
                // Only if moving back failed too.
                Err(_) => assert!(!what.starts_with("one-"), "{what}"),
            }
            assert!(set_aside(&root).is_empty(), "{what}");
            let mut again = Place::new(&root, 0);
            assert!(!again.settle().unwrap(), "{what}");
            all_in_data(&again, what);
        }
    }

    #[test]
    fn a_step_that_always_fails_leaves_the_notes_open_at_every_start() {
        let targets = [
            "restoring/whole",
            "restoring/vault",
            "restoring/spaces",
            "restoring/anchors",
            "restoring/restored",
            "data",
        ];
        for (at, target) in targets.iter().enumerate() {
            // From a fresh start, and going on with a move that stopped anywhere.
            for stopped_at in 0..=6 {
                let what = format!("{target} {stopped_at}");
                let root = flat(&format!("layout-always-{at}-{stopped_at}"));
                if stopped_at > 0 {
                    let _ = Place::new(&root, 0).settle_by(&mut cut_at(stopped_at - 1));
                }
                let lasting = root.join(target);
                for start in 0..3 {
                    let mut place = Place::new(&root, 0);
                    let mut steps = broken(|_, to: &Path| to == lasting);
                    let ended = place.settle_by(&mut steps).unwrap();
                    assert!(!ended, "{what} {start}");
                    readable(&place, "here", &what);
                    assert!(set_aside(&root).is_empty(), "{what}");
                }
                let mut again = Place::new(&root, 0);
                assert!(!again.settle().unwrap(), "{what}");
                all_in_data(&again, &what);
            }
        }
    }

    #[test]
    fn a_folder_left_at_the_root_goes_along_before_the_copy_is_used() {
        for part in PARTS {
            let root = fresh(&format!("layout-left-{part}"));
            // The record says that all was moved, and the move of one part was lost.
            fill(&root.join("restoring"), "here");
            std::fs::rename(root.join("restoring").join(part), root.join(part)).unwrap();
            let record = root.join("restoring").join(RECORD);
            std::fs::write(record, "before-restore-1\nmoved\n").unwrap();
            let mut place = Place::new(&root, 0);
            assert!(!place.settle().unwrap(), "{part}");
            all_in_data(&place, part);
        }
    }

    #[test]
    fn a_power_cut_between_the_two_renames_is_gone_on_from() {
        for n in 0..2 {
            let place = stopped(&format!("swap-cut-{n}"));
            assert!(place.finish(&mut cut_at(n)).is_err());
            let mut again = Place::new(&place.root, 0);
            // Unless nothing had moved, as then the restore is given up.
            assert_eq!(again.settle().unwrap(), n == 1, "{n}");
            let words = if n == 1 { "restored" } else { "here" };
            assert!(all(&again.data, words), "{n}");
            let old = again.root.join("before-restore-1");
            assert!(all(&again.data, "here") || all(&old, "here"), "{n}");
        }
    }

    #[test]
    fn the_mark_of_a_restore_goes_only_if_nothing_is_set_aside() {
        let (found, secret) = backed("put-marks");
        // The record, the move aside, the copy into place and the step back.
        for (at, gone) in [
            (&[0][..], true),
            (&[1], true),
            (&[2], true),
            (&[2, 3], false),
        ] {
            let root = fresh(&format!("put-marks/notes-{at:?}"));
            let mut place = Place::new(&root, 256 << 20);
            fill(&place.data, "here");
            assert!(place.put_back(&found, &secret, &mut failing(at)).is_err());
            assert_eq!(!place.unfinished(), gone, "{at:?}");
            place.settle().unwrap();
            assert_eq!(all(&place.data, "here"), gone, "{at:?}");
        }
        // The record cannot be put on the disk.
        let root = fresh("put-marks/notes-unsynced");
        let place = Place::new(&root, 256 << 20);
        fill(&place.data, "here");
        assert!(place.put_back(&found, &secret, &mut Unsyncable).is_err());
        assert!(!place.unfinished() && all(&place.data, "here"));
        assert!(set_aside(&root).is_empty());
    }

    #[test]
    fn a_stopped_restore_that_has_moved_nothing_does_not_keep_the_notes_shut() {
        // Every rename fails, or the second one after which the step back works.
        for (at, fails) in [&[0, 1, 2][..], &[1]].iter().enumerate() {
            let mut place = stopped(&format!("swap-given-up-{at}"));
            assert!(place.settle_by(&mut failing(fails)).is_err());
            assert!(!place.unfinished(), "{at}");
            assert!(!place.settle_by(&mut cut_at(0)).unwrap(), "{at}");
            assert!(all(&place.data, "here"), "{at}");
            assert!(set_aside(&place.root).is_empty(), "{at}");
        }
    }

    #[test]
    fn a_stopped_restore_that_has_set_something_aside_keeps_its_mark() {
        // The step back fails too.
        let mut place = stopped("swap-stuck");
        assert!(place.settle_by(&mut failing(&[1, 2])).is_err());
        assert!(place.unfinished() && !place.data.exists());
        assert!(place.settle().unwrap());
        assert!(all(&place.data, "restored"));
        assert!(all(&place.root.join("before-restore-1"), "here"));
    }

    #[test]
    fn a_move_of_the_layout_beside_data_keeps_its_mark() {
        for record in ["moved", "unclear"] {
            let mut place = stopped(&format!("swap-kept-{record}"));
            let mark = place.next().root.join(RECORD);
            std::fs::write(mark, format!("before-restore-1\n{record}\n")).unwrap();
            for start in 0..2 {
                assert!(place.settle_by(&mut cut_at(0)).is_err());
                assert!(place.unfinished(), "{record} {start}");
                assert!(all(&place.data, "here"), "{record} {start}");
            }
            assert!(place.settle().unwrap());
            assert!(all(&place.data, "restored"), "{record}");
        }
    }

    /// As [`stopped`], with the record of a restore that found a folder of a space whose
    /// name is not written down.
    fn stopped_odd(name: &str) -> Place {
        let place = stopped(name);
        let restored = Restored {
            old: None,
            jots_left: 0,
            jots_unread: false,
            newer: vec!["名稱".into()],
            spaces_unread: false,
            missing: Vec::new(),
            old_left: Vec::new(),
            unclear: false,
        };
        let text = record("before-restore-1", &restored);
        assert_eq!(text, "before-restore-1\nodd\n");
        std::fs::write(place.next().root.join(RECORD), text).unwrap();
        place
    }

    #[test]
    fn a_restore_with_a_name_that_is_not_written_is_not_taken_for_a_move_of_the_layout() {
        let mut place = stopped_odd("odd-first");
        assert!(place.settle_by(&mut cut_at(0)).is_err());
        assert!(!place.unfinished() && all(&place.data, "here"));

        // Stopped between the renames, also with a folder that an older version made.
        for stray in [false, true] {
            let mut place = stopped_odd(&format!("odd-between-{stray}"));
            assert!(place.finish(&mut failing(&[1, 2])).is_err());
            if stray {
                std::fs::create_dir(place.root.join("vault")).unwrap();
                std::fs::write(place.root.join("vault/x"), "stray").unwrap();
            }
            assert!(place.settle().unwrap(), "{stray}");
            assert!(all(&place.data, "restored"), "{stray}");
            let old = place.root.join("before-restore-1");
            assert!(all(&old, "here"), "{stray}");
            let told = place.told().unwrap();
            assert!(told.contains("請保留整個 before-restore-1"), "{told}");
        }
    }

    #[test]
    fn a_restore_sets_aside_a_half_done_move_of_the_layout_beside_data() {
        let (found, secret) = backed("put-half");
        let root = fresh("put-half/notes");
        let place = Place::new(&root, 256 << 20);
        fill(&place.data, "since");
        fill(&place.next().root, "only");
        std::fs::write(place.next().root.join(WHOLE), "before-restore-1").unwrap();
        let restored = place.restore(&found, &secret).unwrap();
        assert!(all(&restored.old.unwrap(), "since"));
        let aside = set_aside(&root);
        let kept = aside.iter().find(|folder| all(folder, "only")).unwrap();
        let kept = kept.file_name().unwrap().to_str().unwrap();
        let told = place.told().unwrap();
        assert!(told.contains(&format!("請保留整個 {kept}")), "{told}");
    }

    #[test]
    fn a_damaged_move_record_never_costs_the_only_copy_on_the_next_restore() {
        let (found, secret) = backed("put-after-damaged-move");
        for (i, mark) in [Some("?\nmoved\n"), None].into_iter().enumerate() {
            let (root, id) = old_layout(&format!("put-after-damaged-move/notes-{i}"));
            let mut place = Place::new(&root, 256 << 20);
            let there = place.next().root;
            std::fs::create_dir(&there).unwrap();
            for part in PARTS {
                std::fs::rename(root.join(part), there.join(part)).unwrap();
            }
            if let Some(mark) = mark {
                std::fs::write(there.join(RECORD), mark).unwrap();
            }
            fill(&place.data, "since");
            for _ in 0..2 {
                assert!(!place.settle().unwrap());
                assert!(all(&place.data, "since") && !place.unfinished());
                opens_with(&place.next(), id);
            }
            let restored = place.restore(&found, &secret).unwrap();
            assert!(all(&restored.old.unwrap(), "since"));
            place.unlock(&secret).unwrap();
            let copy = set_aside(&root)
                .into_iter()
                .find(|p| p.join("vault/vault.hdr").is_file())
                .unwrap();
            opens_with(&Place::of(&copy, 256 << 20), id);
            if let Some(mark) = mark {
                assert_eq!(std::fs::read(copy.join(RETIRED)).unwrap(), mark.as_bytes());
            }
            let name = copy.file_name().unwrap().to_str().unwrap();
            assert!(place.told().is_some_and(|s| s.contains(name)));
        }
    }

    #[test]
    fn failed_attempts_to_keep_a_copy_do_not_crowd_out_an_earlier_notice() {
        let (found, secret) = backed("put-keep-retries");
        let original = "before-restore-1\njots 3\n".repeat(MOST_SECTIONS);
        let place = with_record("put-keep-retries/notes", original.as_bytes());
        let place = Place::new(&place.root, 256 << 20);
        fill(&place.next().root, "only");
        std::fs::write(place.next().root.join(WHOLE), "broken").unwrap();
        let previous = place.told().unwrap();
        assert!(previous.contains("有 3 則"));
        for _ in 0..=MOST_SECTIONS {
            assert!(place.put_back(&found, &secret, &mut cut_at(1)).is_err());
            assert!(all(&place.next().root, "only"));
            assert_eq!(place.told().as_deref(), Some(previous.as_str()));
            assert_eq!(
                std::fs::read(place.data.join(RECORD)).unwrap(),
                original.as_bytes()
            );
        }
    }

    #[test]
    fn a_failed_retirement_keeps_the_pending_copy_until_the_next_start() {
        let mut place = stopped("keep-invalid-cut");
        let area = place.next().root;
        let record = area.join(RECORD);
        std::fs::write(&record, b"bad\nmoved\n").unwrap();
        std::fs::write(area.join(RETIRED), b"earlier").unwrap();
        assert!(!place.settle_by(&mut cut_at(0)).unwrap());
        assert!(place.unfinished() && record.is_file());
        assert!(all(&place.data, "here") && all(&area, "restored"));
        assert!(!place.settle().unwrap() && !place.unfinished());
        assert_eq!(std::fs::read(area.join(RETIRED)).unwrap(), b"earlier");
        assert!(std::fs::read_dir(&area).unwrap().flatten().any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("restored.invalid-")
                && std::fs::read(e.path()).unwrap() == b"bad\nmoved\n"
        }));
    }

    #[test]
    fn an_older_vault_cannot_displace_a_ready_copy_at_an_empty_destination() {
        let root = flat("layout-empty-ready");
        let mut place = Place::new(&root, 0);
        std::fs::create_dir_all(&place.vault).unwrap();
        fill(&place.next().root, "ready");
        std::fs::write(place.next().root.join(RECORD), b"before-restore-1\n\xff").unwrap();
        assert!(place.settle().unwrap());
        assert!(all(&place.data, "ready") && all(&root, "here"));
        assert_eq!(place.told().as_deref(), Some(UNREAD));
    }

    #[test]
    fn an_acknowledged_broken_list_is_kept_without_blocking_a_later_copy() {
        let place = with_record("keep-truncated", b"before-restore-1\njots 3\n");
        let file = place.root.join(KEPT);
        let damaged = format!("{KEPT_HEADER}before-restore-1\nbefore-rest");
        std::fs::write(&file, &damaged).unwrap();
        let earlier = place.told().unwrap();
        assert!(earlier.contains(UNREAD) && earlier.contains("有 3 則"));
        fill(&place.next().root, "only");
        place.clear_next(&mut real).unwrap();
        assert_eq!(place.told().unwrap(), earlier);
        assert_eq!(std::fs::read(&file).unwrap(), damaged.as_bytes());
        let held = RealDisk.lock(&place.root.join(RESTORES)).unwrap();
        place.dismiss();
        assert_eq!(place.told().unwrap(), earlier);
        drop(held);
        place.dismiss();
        assert!(!file.exists() && place.told().is_none());
        assert!(std::fs::read_dir(&place.root).unwrap().flatten().any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("restore.kept.invalid-")
                && std::fs::read(e.path()).unwrap() == damaged.as_bytes()
        }));
        fill(&place.next().root, "later");
        place.clear_next(&mut real).unwrap();
        let named = place.kept_copies().unwrap();
        assert_eq!(named.len(), 1);
        assert!(place.told().unwrap().contains(&named[0]));
        assert!(all(&place.root.join(&named[0]), "later"));
        assert!(set_aside(&place.root).iter().any(|p| all(p, "only")));
    }

    #[test]
    fn a_name_collision_is_neither_a_notice_nor_permission_to_replace_a_file() {
        let place = with_record("keep-name-taken", b"before-restore-1\njots 3\n");
        let path = place.root.join(KEPT);
        std::fs::write(&path, b"unrelated").unwrap();
        fill(&place.next().root, "only");
        assert!(place.told().is_some_and(|s| s.contains("有 3 則")));
        assert!(matches!(place.clear_next(&mut real), Err(e) if e.kind == ErrorKind::Exists));
        assert!(all(&place.next().root, "only"));
        place.dismiss();
        assert!(place.told().is_none());
        assert_eq!(std::fs::read(path).unwrap(), b"unrelated");
    }

    #[test]
    fn a_directory_named_like_the_list_reports_the_collision_and_keeps_both_copies() {
        let (found, secret) = backed("keep-directory");
        let root = fresh("keep-directory/target");
        let place = Place::new(&root, 256 << 20);
        fill(&place.data, "here");
        fill(&place.next().root, "only");
        let taken = root.join(KEPT);
        std::fs::create_dir(&taken).unwrap();
        std::fs::write(taken.join("x"), b"foreign").unwrap();
        let rejected = place.restore(&found, &secret).unwrap_err();
        assert_eq!(rejected.kind, ErrorKind::Exists);
        let text = found.why(rejected.kind);
        assert!(text.contains(KEPT) && !text.contains("備份有缺損"));
        assert!(place.told().is_none());
        place.dismiss();
        assert_eq!(std::fs::read(taken.join("x")).unwrap(), b"foreign");
        assert!(all(&place.next().root, "only") && all(&place.data, "here"));
        assert!(set_aside(&root).is_empty());
    }

    #[test]
    fn only_actual_copies_are_reported_after_stops_between_saves() {
        let place = with_record("keep-cuts", b"before-restore-1\njots 3\n");
        let there = place.next().root;
        for word in ["one", "two"] {
            fill(&there, word);
            for n in 0..=2 {
                assert!(place.clear_next(&mut broken(|at, _| at == n)).is_err());
                assert!(all(&there, word));
                let told = place.told().unwrap();
                assert!(told.contains("有 3 則") && !told.contains(UNREAD));
                assert_eq!(
                    told.matches("請保留整個").count(),
                    usize::from(word == "two")
                );
            }
            place.clear_next(&mut real).unwrap();
        }
        let mut again = Place::new(&place.root, 0);
        assert!(!again.settle().unwrap());
        let told = again.told().unwrap();
        assert!(told.contains("有 3 則"));
        assert_eq!(told.matches("請保留整個").count(), 2);
        let saved = set_aside(&place.root);
        again.dismiss();
        assert!(again.told().is_none());
        for word in ["one", "two"] {
            assert!(saved.iter().any(|path| all(path, word)));
        }
    }

    #[test]
    fn what_was_set_aside_is_told_of_even_if_the_restore_then_fails() {
        let (broken, secret) = backed("put-half-broken");
        std::fs::remove_dir_all(broken.backup().1.join("pool")).unwrap();
        let root = fresh("put-half-broken/notes");
        let place = Place::new(&root, 256 << 20);
        fill(&place.data, "since");
        fill(&place.next().root, "only");
        std::fs::write(place.next().root.join(WHOLE), "before-restore-1").unwrap();

        // It cannot be moved: nothing is said of it.
        assert!(place
            .put_back(&broken, &secret, &mut failing(&[1]))
            .is_err());
        assert!(all(&place.next().root, "only"));
        assert_eq!(place.told(), None);

        // The copy fails right after it was set aside.
        assert!(place.restore(&broken, &secret).is_err());
        let aside = set_aside(&root);
        let kept = aside.iter().find(|folder| all(folder, "only")).unwrap();
        let kept = kept.file_name().unwrap().to_str().unwrap();
        let once = |place: &Place| {
            let told = place.told().unwrap();
            let keep = format!("請保留整個 {kept}");
            assert_eq!(told.matches(&keep).count(), 1, "{told}");
        };
        once(&place);
        let mut again = Place::new(&root, 256 << 20);
        assert!(!again.settle().unwrap());
        once(&again);
        let (found, secret) = backed("put-half-whole");
        again.restore(&found, &secret).unwrap();
        once(&again);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_leads_nowhere_in_restoring_keeps_the_marks() {
        let root = flat("layout-link");
        std::fs::remove_dir_all(root.join("spaces")).unwrap();
        std::fs::create_dir(root.join("restoring")).unwrap();
        std::os::unix::fs::symlink("nowhere", root.join("restoring/spaces")).unwrap();
        std::fs::write(root.join("restoring/whole"), "before-restore-1").unwrap();
        let link = |path: PathBuf| std::fs::symlink_metadata(path).is_ok();
        let mut place = Place::new(&root, 0);
        // The move of the vault fails, and what was moved goes back.
        assert!(place.settle_by(&mut failing(&[0])).is_err());
        assert!(place.unfinished() && link(root.join("restoring/spaces")));

        let mut again = Place::new(&root, 0);
        again.settle().unwrap();
        assert!(link(again.data.join("spaces")));
        for part in ["vault", "anchors"] {
            let x = again.data.join(part).join("x");
            assert_eq!(std::fs::read_to_string(x).unwrap(), "here", "{part}");
        }
    }

    #[test]
    fn the_copy_of_a_backup_is_never_moved_in_beside_the_original_folders() {
        // An older version stopped before it had set anything aside.
        let root = fresh("layout-copy-apart");
        std::fs::create_dir_all(root.join("vault")).unwrap();
        std::fs::write(root.join("vault/x"), "here").unwrap();
        fill(&root.join("restoring"), "restored");
        std::fs::write(root.join("restoring/whole"), "before-restore-1").unwrap();
        let mut place = Place::new(&root, 0);
        assert!(!place.mere_move());
        // As if the folder for what is here could not be made.
        let old = root.join("before-restore-1");
        let mut steps = |_: &Path, _: &Path| -> std::io::Result<()> {
            let _ = std::fs::remove_dir(&old);
            Err(std::io::ErrorKind::PermissionDenied.into())
        };
        assert!(place.settle_by(&mut steps).is_err());
        assert!(!old.exists() && place.unfinished());
        assert!(!root.join("spaces").exists() && !root.join("anchors").exists());

        let mut again = Place::new(&root, 0);
        assert!(again.settle().unwrap());
        assert!(all(&again.data, "restored"));
        assert_eq!(found_in(&old)[0], "here");
    }

    #[test]
    fn two_runs_that_fail_never_leave_a_mix() {
        // Which renames fail in one run: none, one, or one and then the step back.
        let runs = [vec![], vec![0], vec![1], vec![1, 2]];
        for one in &runs {
            for two in &runs {
                let mut place = stopped("swap-every");
                for at in [one, two] {
                    if !place.unfinished() {
                        break;
                    }
                    let _ = place.finish(&mut failing(at));
                }
                let marked = place.unfinished();
                place.settle().unwrap();
                // Without a mark nothing goes on, so what is here is all of one kind.
                let restored = all(&place.data, "restored");
                assert!(
                    restored || (!marked && all(&place.data, "here")),
                    "{one:?} {two:?} {:?}",
                    found_in(&place.data)
                );
                if restored {
                    assert!(all(&place.root.join("before-restore-1"), "here"));
                }
            }
        }
    }

    /// As [`stopped`] between the two renames, with an empty `data` put there since.
    fn stopped_with_data_again(name: &str) -> Place {
        let place = stopped(name);
        let old = place.root.join("before-restore-1");
        std::fs::rename(&place.data, old).unwrap();
        std::fs::create_dir(&place.data).unwrap();
        place
    }

    #[test]
    fn data_that_appeared_between_the_renames_is_set_aside_under_another_name() {
        // The record, the two moves and the step back.
        for at in [&[][..], &[0], &[1], &[2], &[2, 3]] {
            let mut place = stopped_with_data_again(&format!("swap-again-{at:?}"));
            let done = place.finish(&mut failing(at));
            assert_eq!(done.is_ok(), at.is_empty(), "{at:?}");
            // The mark stays until it is done.
            assert_eq!(place.unfinished(), !at.is_empty(), "{at:?}");
            place.settle().unwrap();
            assert!(!place.unfinished(), "{at:?}");
            assert!(all(&place.data, "restored"), "{at:?}");
            assert!(all(&place.root.join("before-restore-1"), "here"), "{at:?}");
            assert_eq!(set_aside(&place.root).len(), 2, "{at:?}");
            // Nothing was in it, so there is nothing to tell.
            let told = place.told();
            assert!(told.is_none(), "{told:?}");
        }
        for n in 0..2 {
            let place = stopped_with_data_again(&format!("swap-again-cut-{n}"));
            assert!(place.finish(&mut cut_at(n)).is_err());
            assert!(place.unfinished(), "{n}");
            let mut again = Place::new(&place.root, 0);
            assert!(again.settle().unwrap(), "{n}");
            assert!(all(&again.data, "restored"), "{n}");
            assert!(all(&again.root.join("before-restore-1"), "here"), "{n}");
        }
    }

    #[test]
    fn data_that_is_set_aside_under_another_name_is_told_of() {
        for n in 0.. {
            let place = stopped_with_data_again(&format!("swap-named-{n}"));
            fill(&place.data, "since");
            let done = place.finish(&mut cut_at(n));
            let through = done.is_ok();
            let mut again = Place::new(&place.root, 0);
            again.settle().unwrap();
            assert!(all(&again.data, "restored"), "{n}");
            let aside = set_aside(&again.root);
            let new = aside.iter().find(|folder| all(folder, "since")).unwrap();
            let new = new.file_name().unwrap().to_str().unwrap();
            let told = again.told().unwrap();
            assert!(told.contains(&format!("請保留整個 {new}")), "{n} {told}");
            if through {
                break;
            }
        }
    }

    #[test]
    fn a_move_of_the_layout_beside_data_is_told_of_as_a_restore() {
        // One rename fails, or all from there on.
        for for_good in [false, true] {
            for n in 0.. {
                let what = format!("{for_good} {n}");
                let mut place = stopped(&format!("moved-data-{for_good}-{n}"));
                // Before the move, an older copy with an unusable mark was
                // set aside. Reappearing data must not hide that first copy.
                let earlier = place.root.join("before-restore-2");
                fill(&earlier, "copy");
                std::fs::write(earlier.join(WHOLE), "").unwrap();
                let mark = place.next().root.join(RECORD);
                std::fs::write(mark, "before-restore-1\nmoved\n").unwrap();
                let done = match for_good {
                    true => place.settle_by(&mut cut_at(n)),
                    false => place.settle_by(&mut failing(&[n])),
                };
                let through = done.is_ok();
                if !through {
                    // The mark of the only copy of the notes stays.
                    assert!(place.unfinished(), "{what}");
                    place = Place::new(&place.root, 0);
                    assert!(place.settle().unwrap(), "{what}");
                }
                assert!(all(&place.data, "restored"), "{what}");
                assert!(all(&place.root.join("before-restore-1"), "here"), "{what}");
                let told = place.told().unwrap();
                assert!(told.contains("請保留整個 before-restore-1"), "{told}");
                assert!(all(&earlier, "copy"), "{what}");
                assert!(told.contains("請保留整個 before-restore-2"), "{told}");
                if through {
                    assert_eq!(n, 3, "{what}");
                    break;
                }
            }
        }
    }

    /// An older layout, with something in every part.
    fn flat(name: &str) -> PathBuf {
        let root = fresh(name);
        fill(&root, "here");
        root
    }

    fn all_in_data(place: &Place, what: &str) {
        assert!(all(&place.data, "here"), "{what}");
        assert!(place.root.join("vault").is_file(), "{what}");
        assert!(set_aside(&place.root).is_empty(), "{what}");
        assert_eq!(place.told(), None, "{what}");
    }

    #[test]
    fn a_move_of_the_layout_that_fails_half_way_is_moved_back() {
        // The renames are the mark, the three parts, the record and the folder.
        for n in 1..4 {
            let root = flat(&format!("layout-undo-{n}"));
            let mut place = Place::new(&root, 0);
            assert!(!place.settle_by(&mut failing(&[n])).unwrap(), "{n}");
            assert!(place.is_old_layout() && !place.unfinished(), "{n}");
            assert!(all(&root, "here"), "{n} {:?}", found_in(&root));
            assert!(!root.join("restoring/whole").exists(), "{n}");
            assert!(!place.settle().unwrap());
            all_in_data(&place, &format!("{n}"));
        }
        // Also with the step back failing, at every rename of it.
        for n in 0..6 {
            for m in n + 1..9 {
                let what = format!("{n} {m}");
                let root = flat(&format!("layout-undo-{n}-{m}"));
                let mut place = Place::new(&root, 0);
                let _ = place.settle_by(&mut failing(&[n, m]));
                if place.is_old_layout() && !place.unfinished() {
                    assert!(all(&root, "here"), "{what} {:?}", found_in(&root));
                }
                let mut again = Place::new(&root, 0);
                assert!(!again.settle().unwrap(), "{what}");
                all_in_data(&again, &what);
            }
        }
    }

    #[test]
    fn a_mark_left_after_moving_back_never_swaps_an_empty_tree_over_the_old_vault() {
        for (i, instruction) in ["moved\n", "mov", "unclear\n", ""].iter().enumerate() {
            for lock in [false, true] {
                let root = flat(&format!("layout-back-empty-{i}-{lock}"));
                let mut place = Place::new(&root, 0);
                let mut steps = broken(|_, path| path == root || path == root.join("data"));
                assert!(!place.settle_by(&mut steps).unwrap());
                assert!(place.is_old_layout() && all(&root, "here"));
                let record = root.join("restoring/restored");
                assert!(record.is_file());
                std::fs::write(&record, format!("before-restore-1\n{instruction}")).unwrap();
                std::fs::create_dir_all(root.join("data/vault")).unwrap();
                File::create_new(root.join("data/vault/vault.lock")).unwrap();
                if lock {
                    std::fs::create_dir_all(root.join("restoring/vault")).unwrap();
                    File::create_new(root.join("restoring/vault/vault.lock")).unwrap();
                }
                for start in 0..2 {
                    let mut again = Place::new(&root, 0);
                    again.settle().unwrap();
                    assert!(
                        !again.is_empty().unwrap() && all(&again.data, "here"),
                        "{i} {lock} {start}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_broken_record_cannot_hide_a_vault_that_was_moved_back() {
        for (at, damaged) in ["bad", "before-restore-1\nmov"].iter().enumerate() {
            let root = flat(&format!("layout-back-mark-{at}"));
            let mut place = Place::new(&root, 0);
            // The final rename fails, and the moves back cannot be synced.
            let mut steps = broken(|_, path| path == root || path == root.join("data"));
            assert!(!place.settle_by(&mut steps).unwrap());
            assert!(all(&root, "here") && place.is_old_layout());
            let mark = root.join("restoring/restored");
            let original = std::fs::read(&mark).unwrap();
            std::fs::write(&mark, damaged).unwrap();
            assert!(!place.settle().unwrap());
            assert!(place.is_old_layout() && !place.is_empty().unwrap());
            assert!(!root.join("data").exists() && all(&root, "here"));
            assert_eq!(std::fs::read_to_string(&mark).unwrap(), *damaged);

            // With part of the move still waiting, do not open a mixed layout.
            std::fs::rename(root.join("anchors"), root.join("restoring/anchors")).unwrap();
            assert!(place.settle().is_err());
            assert!(!root.join("data").exists() && root.join("vault/x").exists());
            assert!(root.join("restoring/anchors/x").exists());
            std::fs::write(mark, original).unwrap();
            assert!(!place.settle().unwrap());
            all_in_data(&place, "back after a bad record");
        }
    }

    #[test]
    fn a_file_named_restored_in_an_older_layout_is_not_a_notice() {
        let root = flat("layout-old-restored-file");
        let file = root.join(RECORD);
        std::fs::write(&file, "unrelated file").unwrap();
        let mut place = Place::new(&root, 0);
        assert!(!place.settle_by(&mut failing(&[1])).unwrap());
        assert!(place.is_old_layout());
        assert!(place.told().is_none());
        place.dismiss();
        assert_eq!(std::fs::read_to_string(file).unwrap(), "unrelated file");
    }

    #[test]
    fn a_stale_creation_form_cannot_overtake_a_restore_or_an_older_layout() {
        let root = fresh("layout-stale-create");
        let mut place = Place::new(&root, 256 << 20);
        assert!(!place.settle().unwrap() && place.is_empty().unwrap());
        let lock = RealDisk.lock(&root.join(RESTORES)).unwrap();
        assert!(matches!(place.create(PASSWORD), Err(e) if e.kind == ErrorKind::Locked));
        assert!(!place.data.exists());
        drop(lock);

        fill(&root, "old");
        assert!(matches!(place.create(PASSWORD), Err(e) if e.kind == ErrorKind::Exists));
        assert!(all(&root, "old") && !place.data.exists());
        std::fs::create_dir(&place.next().root).unwrap();
        for part in PARTS {
            std::fs::rename(root.join(part), place.next().root.join(part)).unwrap();
        }
        std::fs::write(place.next().root.join(RECORD), "before-restore-1\n").unwrap();
        assert!(matches!(place.create(PASSWORD), Err(e) if e.kind == ErrorKind::Exists));
        assert!(all(&place.next().root, "old") && place.unfinished() && !place.data.exists());
        assert!(place.settle().unwrap() && all(&place.data, "old"));
    }

    #[test]
    fn an_older_folder_next_to_data_is_reported_without_touching_it() {
        let root = fresh("layout-two-vaults");
        let mut place = Place::new(&root, 256 << 20);
        // A version that did not see our notice started using the old layout.
        let (notes, key) = place.create(PASSWORD).unwrap();
        drop(notes);
        std::fs::rename(root.join("vault"), root.join("kept-notice")).unwrap();
        fill(&root, "older");
        assert!(!place.settle().unwrap());
        let opened = place.unlock(&Secret::Recovery(key)).unwrap();
        let desk = Desk::new(opened, SystemClock, SystemRng, 0);
        assert!(desk.warning().is_some_and(|s| s.contains("舊版資料夾")));
        assert!(all(&root, "older"));
    }

    #[test]
    fn a_stray_invalid_old_mark_alone_does_not_prevent_a_restore() {
        let (found, secret) = backed("put-orphan-backup");
        let root = fresh("put-orphan-target");
        let mut place = Place::new(&root, 256 << 20);
        let staging = place.next().root;
        std::fs::create_dir(&staging).unwrap();
        std::fs::write(staging.join(WHOLE), "junk").unwrap();
        assert!(!place.settle().unwrap());
        assert!(place.is_empty().unwrap());
        assert!(!place.unfinished());
        std::fs::create_dir(staging.join("anchors")).unwrap();
        assert!(place.unfinished());
        assert!(matches!(place.restore(&found, &secret), Err(e) if e.kind == ErrorKind::Io));
        assert!(!place.data.exists() && staging.join("anchors").is_dir());
        std::fs::rename(staging.join("anchors"), root.join("held-anchors")).unwrap();
        place.restore(&found, &secret).unwrap();
        place.unlock(&secret).unwrap();
        let saved = set_aside(&root)
            .into_iter()
            .find(|p| p.join(WHOLE).is_file())
            .unwrap();
        assert_eq!(std::fs::read(saved.join(WHOLE)).unwrap(), b"junk");
        assert!(!place.unfinished());
    }

    #[test]
    fn an_unreadable_earlier_notice_does_not_keep_an_unmoved_restore_pending() {
        let earlier = format!("before-restore-2\n{}", "missing\n".repeat(8192));
        for (i, suffix) in [vec![0xff], earlier.into_bytes(), b"jots 1\n\xff".to_vec()]
            .iter()
            .enumerate()
        {
            let mut place = stopped(&format!("unread-stopped-{i}"));
            let mark = place.next().root.join(RECORD);
            let mut record = b"before-restore-1\n".to_vec();
            record.extend(suffix);
            std::fs::write(&mark, record).unwrap();
            assert!(place.settle_by(&mut cut_at(0)).is_err());
            assert!(!place.unfinished());
            assert!(!place.settle_by(&mut cut_at(0)).unwrap());
            assert!(all(&place.data, "here") && all(&place.next().root, "restored"));
        }
        for word in ["moved", "unclear", "mov", "unknown", "jots 1\nmoved"] {
            let mut place = stopped(&format!("unread-move-{}", word.replace('\n', "-")));
            let mark = place.next().root.join(RECORD);
            let mut record = format!("before-restore-1\n{word}\n").into_bytes();
            record.push(0xff);
            std::fs::write(&mark, record).unwrap();
            assert!(place.settle_by(&mut cut_at(0)).is_err());
            assert!(place.unfinished() && all(&place.data, "here"));
        }
        let mut place = stopped("unread-aside-exists");
        fill(&place.root.join("before-restore-1"), "earlier");
        let mark = place.next().root.join(RECORD);
        std::fs::write(&mark, b"before-restore-1\n\xff").unwrap();
        assert!(place.settle_by(&mut cut_at(0)).is_err());
        assert!(place.unfinished() && all(&place.data, "here"));
        assert!(all(&place.root.join("before-restore-1"), "earlier"));
    }

    #[test]
    fn an_unfinished_first_section_keeps_the_restore_mark() {
        // The bounded read ends right after a full line, just before the
        // rest of this section. Do not mistake that boundary for EOF.
        let prefix = format!("before-restore-1\n{}", "missing\n".repeat(8190));
        assert_eq!(prefix.len() as u64, MOST_RECORD + 1);
        let cut_name = format!(
            "before-restore-1\n{}before-restore-2",
            "missing\n".repeat(8188)
        );
        assert_eq!(cut_name.len(), prefix.len());
        for (i, record) in [
            format!("{prefix}moved\n"),
            format!("{prefix}unclear\n"),
            format!("{prefix}unknown\n"),
            format!("{cut_name}x\n"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut place = stopped(&format!("unread-after-limit-{i}"));
            let mark = place.next().root.join(RECORD);
            std::fs::write(&mark, &record).unwrap();
            assert!(place.settle_by(&mut cut_at(0)).is_err());
            assert!(place.unfinished());
            assert_eq!(std::fs::read_to_string(mark).unwrap(), record);
            assert!(all(&place.data, "here") && all(&place.next().root, "restored"));
        }
    }

    #[test]
    fn a_busy_restore_cannot_be_opened_at_the_old_location() {
        let root = flat("layout-busy-owner");
        let lock = RealDisk.lock(&root.join(RESTORES)).unwrap();
        let mut place = Place::new(&root, 0);
        let busy = place.settle();
        assert!(matches!(busy, Err(e) if e.kind == ErrorKind::Locked));
        assert!(!place.is_old_layout() && all(&root, "here"));
        drop(lock);
        assert!(!place.settle().unwrap());
        all_in_data(&place, "after lock");
    }

    #[test]
    fn incomplete_notices_never_block_a_move_back() {
        for bytes in [0, MOVED.len() / 2, MOVED.len()] {
            let root = flat(&format!("layout-short-notice-{bytes}"));
            let mut place = Place::new(&root, 0);
            let next = place.next().root;
            std::fs::create_dir(&next).unwrap();
            std::fs::write(next.join(WHOLE), "before-restore-1").unwrap();
            let word = root.join("vault");
            std::fs::rename(&word, next.join("vault")).unwrap();
            place.write_notice(|file| {
                file.write_all(&MOVED.as_bytes()[..bytes])?;
                Err(std::io::ErrorKind::WriteZero.into())
            });
            assert!(!word.exists(), "{bytes}");
            assert!(!place.settle_by(&mut failing(&[0])).unwrap());
            assert!(place.is_old_layout() && all(&root, "here"));
            assert!(!place.unfinished());
        }
    }

    #[test]
    fn another_file_created_while_staging_a_notice_is_untouched() {
        let root = fresh("layout-first-writer");
        let word = root.join("vault");
        let place = Place::new(&root, 0);
        place.write_notice(|file| {
            file.write_all(MOVED.as_bytes())?;
            File::create_new(&word)?.write_all(b"keep")
        });
        assert_eq!(std::fs::read(word).unwrap(), b"keep");
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 1);
    }

    #[test]
    fn a_failed_layout_move_leaves_an_unrelated_file_named_vault_alone() {
        let root = fresh("layout-word-other");
        let word = root.join("vault");
        std::fs::write(&word, "keep this file").unwrap();
        std::fs::create_dir(root.join("anchors")).unwrap();
        let mut place = Place::new(&root, 0);
        // The mark is written, but the first folder cannot be moved.
        assert!(place.settle_by(&mut failing(&[1])).is_err());
        assert_eq!(std::fs::read_to_string(&word).unwrap(), "keep this file");
        assert!(root.join("anchors").is_dir());

        // Even with a vault waiting to go back, a file that merely starts
        // with our notice must stay, as must the mark on the only copy.
        let root = fresh("layout-word-longer");
        let word = root.join("vault");
        let other = format!("{MOVED}x");
        std::fs::write(&word, &other).unwrap();
        fill(&root.join("restoring"), "here");
        std::fs::write(root.join("restoring/whole"), "before-restore-1").unwrap();
        let mut place = Place::new(&root, 0);
        assert!(place.settle_by(&mut failing(&[0])).is_err());
        assert_eq!(std::fs::read_to_string(word).unwrap(), other);
        assert!(place.unfinished() && all(&root.join("restoring"), "here"));
    }

    #[test]
    fn a_mark_with_nothing_moved_yet_leaves_the_notes_where_they_are() {
        let root = flat("layout-marked");
        std::fs::create_dir_all(root.join("restoring")).unwrap();
        std::fs::write(root.join("restoring/whole"), "before-restore-1").unwrap();
        let mut place = Place::new(&root, 0);
        assert!(!place.settle_by(&mut failing(&[0])).unwrap());
        assert!(place.is_old_layout() && !place.unfinished());
        assert!(all(&root, "here") && !root.join("restoring/whole").exists());
    }

    #[test]
    fn a_copy_that_is_all_there_is_is_used_whatever_the_mark_says() {
        for beside in [false, true] {
            for n in 0.. {
                let what = format!("{beside} {n}");
                let root = fresh(&format!("only-copy-{beside}-{n}"));
                fill(&root.join("restoring"), "restored");
                std::fs::write(root.join("restoring/whole"), "junk").unwrap();
                if beside {
                    // Some of the copy had been moved into place already.
                    std::fs::rename(root.join("restoring/spaces"), root.join("spaces")).unwrap();
                }
                let mut place = Place::new(&root, 0);
                let done = place.settle_by(&mut cut_at(n));
                let (place, last) = match done {
                    Ok(ended) => {
                        assert!(ended, "{what}");
                        (place, true)
                    }
                    Err(_) => {
                        let mut again = Place::new(&root, 0);
                        assert!(again.settle().unwrap(), "{what}");
                        (again, false)
                    }
                };
                assert!(all(&place.data, "restored"), "{what}");
                assert!(!place.is_empty().unwrap(), "{what}");
                if last {
                    break;
                }
            }
        }
    }

    #[test]
    fn new_notes_leave_a_word_for_an_older_version() {
        let root = fresh("word-new");
        let place = Place::new(&root, 256 << 20);
        drop(place.create(PASSWORD).unwrap());
        assert_eq!(std::fs::read_to_string(root.join("vault")).unwrap(), MOVED);
        let mut place = Place::new(&root, 256 << 20);
        assert!(!place.settle().unwrap() && !place.is_old_layout());
        assert!(!place.is_empty().unwrap() && !place.has_old_layout().unwrap());

        // A folder that is not the program's own gets none.
        let root = fresh("word-none");
        drop(Place::of(&root, 256 << 20).create(PASSWORD).unwrap());
        assert!(root.join("vault").is_dir());

        // The same after a restore, where nothing is in the way.
        let mut place = stopped("word-swap");
        assert!(place.settle().unwrap());
        assert_eq!(
            std::fs::read_to_string(place.root.join("vault")).unwrap(),
            MOVED
        );
    }

    #[test]
    fn a_mark_that_is_gone_once_the_lock_is_held_is_nothing_to_go_on_with() {
        let place = stopped("swap-gone");
        std::fs::remove_file(place.next().root.join(RECORD)).unwrap();
        assert!(!place.finish(&mut cut_at(0)).unwrap());
        assert!(all(&place.data, "here"));
    }

    #[test]
    fn a_plain_restore_into_a_folder_that_was_not_there_works() {
        let mut place = stopped("swap-empty");
        std::fs::remove_dir_all(&place.data).unwrap();
        assert!(place.settle().unwrap());
        assert!(all(&place.data, "restored"));
        assert!(set_aside(&place.root).is_empty());
    }

    #[test]
    fn a_start_with_nothing_to_do_makes_nothing() {
        let root = fresh("settle-nothing");
        let mut place = Place::new(&root, 0);
        assert!(!place.settle().unwrap());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        let mut place = Place::new(&root.join("none"), 0);
        assert!(!place.settle().unwrap() && !root.join("none").exists());
        // A folder that was set aside is never moved about.
        fill(&root, "here");
        let mut place = Place::of(&root, 0);
        assert!(!place.settle().unwrap());
        assert!(all(&root, "here") && !root.join("data").exists());
    }

    /// The moves of an older version, in the order it makes them.
    const OLD_MOVES: [(&str, &str); 6] = [
        ("vault", "before-restore-1/vault"),
        ("spaces", "before-restore-1/spaces"),
        ("anchors", "before-restore-1/anchors"),
        ("restoring/anchors", "anchors"),
        ("restoring/spaces", "spaces"),
        ("restoring/vault", "vault"),
    ];

    /// An older version that stopped after so many of its moves.
    fn old_stopped(name: &str, moves: usize) -> PathBuf {
        let root = fresh(name);
        fill(&root, "here");
        fill(&root.join("restoring"), "restored");
        std::fs::create_dir_all(root.join("before-restore-1")).unwrap();
        std::fs::write(root.join("restoring/whole"), "before-restore-1").unwrap();
        for (from, to) in &OLD_MOVES[..moves] {
            std::fs::rename(root.join(from), root.join(to)).unwrap();
        }
        root
    }

    fn ended_as_restored(place: &Place, what: &str) {
        assert!(all(&place.data, "restored"), "{what}");
        let old = place.root.join("before-restore-1");
        assert!(all(&old, "here"), "{what}");
        assert!(!place.next().root.exists(), "{what}");
        let told = place.told().unwrap();
        assert!(told.contains("請保留整個 before-restore-1"), "{told}");
    }

    #[test]
    fn an_older_version_that_stopped_anywhere_is_gone_on_with() {
        for moves in 0..=OLD_MOVES.len() {
            let root = old_stopped(&format!("old-{moves}"), moves);
            let mut place = Place::new(&root, 0);
            assert!(place.settle().unwrap(), "{moves}");
            ended_as_restored(&place, &format!("{moves}"));
            assert!(!place.settle().unwrap());

            for n in 0.. {
                let root = old_stopped(&format!("old-{moves}-{n}"), moves);
                let mut place = Place::new(&root, 0);
                let done = place.settle_by(&mut cut_at(n));
                if done.is_ok() {
                    break;
                }
                assert!(place.unfinished(), "{moves} {n}");
                let mut again = Place::new(&root, 0);
                assert!(again.settle().unwrap(), "{moves} {n}");
                ended_as_restored(&again, &format!("{moves} {n}"));
            }
        }
    }

    /// Notes with one in them in the layout of an older version.
    fn old_layout(name: &str) -> (PathBuf, Id) {
        let root = fresh(name);
        let place = Place::of(&root, 256 << 20);
        let (made, _) = place.create(PASSWORD).unwrap();
        let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
        desk.start_writing(false).unwrap();
        let id = desk.begin(crate::vaults::Home::Mine).unwrap();
        let now = std::time::Instant::now();
        desk.touched(now);
        desk.save("原來的", "一\n", now).unwrap();
        std::fs::create_dir_all(root.join("spaces")).unwrap();
        (root, id)
    }

    fn opens_with(place: &Place, id: Id) {
        let secret = Secret::Password(Zeroizing::new(PASSWORD.into()));
        let notes = place.unlock(&secret).unwrap();
        assert_eq!(notes.note(id).unwrap().text, "一\n");
    }

    fn moved(root: &Path, id: Id, place: &Place) {
        assert!(root.join("data/vault").is_dir());
        assert!(root.join("data/anchors").is_dir());
        assert!(root.join("vault").is_file());
        assert!(!root.join("spaces").exists() && !root.join("anchors").exists());
        assert!(!root.join("restoring").exists());
        assert_eq!(place.told(), None);
        opens_with(place, id);
    }

    #[test]
    fn a_lock_appearing_after_destination_creation_leaves_an_incomplete_rescue() {
        let (root, id) = old_layout("layout-rescue-late-lock");
        let place = Place::of(&root.canonicalize().unwrap(), 256 << 20);
        let parent = fresh("layout-rescue-incomplete").canonicalize().unwrap();
        let out = parent.join("FastNotes-救援-未驗證");
        let secret = Secret::Password(Zeroizing::new(PASSWORD.into()));
        let mut created = false;
        let result = place.rescue_with(&parent, &secret, PASSWORD, Default::default(), || {
            assert!(out.is_dir());
            created = true;
            File::create_new(root.join(RESTORES)).unwrap();
        });
        assert!(created && matches!(result, Err(e) if e.kind == ErrorKind::Locked));
        assert!(out.join("vault/vault.hdr").is_file());
        assert!(!out.join("rescue.ok").exists() && place.rescued(&out).is_err());
        let again = place.rescue_with(&parent, &secret, PASSWORD, Default::default(), || {
            unreachable!("an occupied location must never be reserved again")
        });
        assert!(matches!(again, Err(e) if e.kind == ErrorKind::Exists));
        opens_with(&place, id);
    }

    #[test]
    fn an_old_space_or_anchor_beside_empty_data_does_not_block_creation() {
        for part in ["spaces", "anchors"] {
            for empty in [true, false] {
                let root = fresh(&format!("old-part-{part}-{empty}"));
                std::fs::create_dir_all(root.join("data/vault")).unwrap();
                std::fs::create_dir(root.join(part)).unwrap();
                if !empty {
                    std::fs::write(root.join(part).join("kept"), b"original").unwrap();
                }
                for _ in 0..2 {
                    let mut place = Place::new(&root, 256 << 20);
                    assert!(!place.settle().unwrap() && place.is_empty().unwrap());
                    assert!(!root.join(part).exists() && place.data.join(part).is_dir());
                }
                let place = Place::new(&root, 256 << 20);
                drop(place.create(PASSWORD).unwrap());
                if !empty {
                    assert_eq!(
                        std::fs::read(place.data.join(part).join("kept")).unwrap(),
                        b"original"
                    );
                }
                assert!(place
                    .unlock(&Secret::Password(Zeroizing::new(PASSWORD.into())))
                    .is_ok());
            }
        }
    }

    #[test]
    fn an_empty_destination_cannot_hide_a_link_to_an_older_vault() {
        use std::fs;
        for lock in [false, true] {
            for broken in [true, false] {
                let root = fresh(&format!("layout-linked-{lock}-{broken}"));
                let mut place = Place::new(&root, 256 << 20);
                fs::create_dir(&place.data).unwrap();
                if lock {
                    fs::create_dir(&place.vault).unwrap();
                    File::create_new(place.vault.join("vault.lock")).unwrap();
                }
                // The form was offered before the old vault became visible.
                assert!(!place.settle().unwrap() && place.is_empty().unwrap());
                let mut original = root.join("outside");
                fs::create_dir(&original).unwrap();
                fs::write(original.join("vault.hdr"), b"original").unwrap();
                link_folder(&root, "vault");
                if broken {
                    let kept = root.join("kept");
                    fs::rename(original, &kept).unwrap();
                    original = kept;
                }
                assert!(
                    matches!(place.create(PASSWORD), Err(e) if e.kind == ErrorKind::LinkedData)
                );
                assert_eq!(place.settle().unwrap_err().kind, ErrorKind::LinkedData);
                assert_eq!(place.is_empty().unwrap_err().kind, ErrorKind::LinkedData);
                assert!(rescue::is_link(
                    &fs::symlink_metadata(root.join("vault")).unwrap()
                ));
                assert!(set_aside(&root).is_empty() && !place.next().root.exists());
                assert_eq!(
                    fs::read_dir(&place.data).unwrap().count(),
                    usize::from(lock)
                );
                if lock {
                    assert_eq!(fs::read_dir(&place.vault).unwrap().count(), 1);
                    assert!(fs::read(place.vault.join("vault.lock")).unwrap().is_empty());
                }
                assert_eq!(fs::read(original.join("vault.hdr")).unwrap(), b"original");
                assert!(!original.join("vault.lock").exists());
            }
        }
    }

    #[test]
    fn an_old_vault_link_does_not_hide_an_existing_current_vault() {
        use std::fs;
        let root = fresh("layout-current-with-old-link");
        let mut place = Place::new(&root, 256 << 20);
        let (notes, key) = place.create(PASSWORD).unwrap();
        drop(notes);
        let secret = Secret::Recovery(key);
        let word = root.join("vault");
        assert_eq!(fs::read_to_string(&word).unwrap(), MOVED);
        fs::rename(&word, root.join("notice")).unwrap();
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        link_folder(&root, "vault");
        for broken in [false, true] {
            if broken {
                fs::rename(&outside, root.join("kept")).unwrap();
            }
            assert!(!place.settle().unwrap() && !place.is_empty().unwrap());
            place.unlock(&secret).unwrap();
            assert!(rescue::is_link(&fs::symlink_metadata(&word).unwrap()));
        }
        assert!(is_empty_dir(&root.join("kept")));
    }

    #[test]
    fn an_empty_destination_left_by_a_failed_restore_cannot_hide_the_old_vault() {
        let (found, secret) = backed("layout-empty");
        let (root, id) = old_layout("layout-empty/notes");
        let backup = found.backup().1;
        std::fs::rename(backup.join("pool"), backup.join("away")).unwrap();
        let other = fresh("layout-empty/first");
        let first = Place::new(&other, 256 << 20);
        assert!(first.restore(&found, &secret).is_err());
        assert!(first.is_empty().unwrap() && first.vault.join("vault.lock").is_file());
        for part in PARTS {
            std::fs::rename(root.join(part), other.join(part)).unwrap();
        }
        for _ in 0..2 {
            let mut again = Place::new(&other, 256 << 20);
            assert!(!again.settle().unwrap());
            assert!(!again.is_empty().unwrap());
            opens_with(&again, id);
            assert!(matches!(again.create(PASSWORD), Err(e) if e.kind == ErrorKind::Exists));
        }
        assert!(other.join("data/vault/vault.hdr").is_file());
    }

    #[test]
    fn an_empty_destination_is_not_moved_while_either_vault_is_in_use() {
        let root = flat("layout-empty-locked");
        let mut place = Place::new(&root, 0);
        std::fs::create_dir_all(&place.vault).unwrap();
        for vault in [place.vault.clone(), root.join("vault")] {
            let _held = RealDisk.lock(&vault.join("vault.lock")).unwrap();
            assert!(matches!(place.settle(), Err(e) if e.kind == ErrorKind::Locked));
            assert!(all(&root, "here") && place.vault.is_dir());
            assert!(set_aside(&root).is_empty());
        }
        assert!(!place.settle().unwrap() && all(&place.data, "here"));
    }

    #[test]
    fn other_data_is_not_mistaken_for_an_unused_destination() {
        for (i, name) in [
            "anchors/kept.hdr",
            "spaces/a/x",
            "vault/vault.lock",
            "other",
        ]
        .iter()
        .enumerate()
        {
            let root = flat(&format!("layout-not-empty-{i}"));
            let mut place = Place::new(&root, 0);
            let file = place.data.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "existing").unwrap();
            assert!(matches!(place.settle(), Err(e) if e.kind == ErrorKind::Damaged));
            assert!(all(&root, "here") && set_aside(&root).is_empty());
            assert_eq!(std::fs::read(file).unwrap(), b"existing");
        }
    }

    #[cfg(unix)]
    #[test]
    fn even_an_empty_link_is_not_part_of_an_unused_destination() {
        let root = flat("layout-not-empty-link");
        let mut place = Place::new(&root, 0);
        std::fs::create_dir_all(&place.vault).unwrap();
        let empty = root.join("elsewhere");
        std::fs::create_dir(&empty).unwrap();
        std::os::unix::fs::symlink(&empty, place.vault.join("live")).unwrap();
        assert!(matches!(place.settle(), Err(e) if e.kind == ErrorKind::Damaged));
        assert!(all(&root, "here") && set_aside(&root).is_empty());
        assert!(is_empty_dir(&empty) && place.vault.join("live").is_symlink());
    }

    #[test]
    fn an_empty_staging_folder_is_preserved_even_if_both_moves_are_interrupted() {
        for n in 0..=10 {
            let root = flat(&format!("layout-two-empty-{n}"));
            for here in ["data", "restoring"] {
                std::fs::create_dir_all(root.join(here).join("vault")).unwrap();
                File::create_new(root.join(here).join("vault/vault.lock")).unwrap();
            }
            let word = b"before-restore-1\nmoved\n";
            std::fs::write(root.join("restoring/restored"), word).unwrap();
            let _ = Place::new(&root, 0).settle_by(&mut cut_at(n));
            let mut again = Place::new(&root, 0);
            assert!(!again.settle().unwrap(), "{n}");
            assert!(
                all(&again.data, "here") && !again.is_empty().unwrap(),
                "{n}"
            );
            let saved = set_aside(&root);
            assert_eq!(saved.len(), 2, "{n}");
            assert!(saved.iter().all(|q| q.join("vault/vault.lock").is_file()));
            assert!(saved
                .iter()
                .any(|q| std::fs::read(q.join(RECORD)).is_ok_and(|b| b == word)));
        }
    }

    #[test]
    fn a_staged_lock_or_remaining_files_keep_both_destinations_in_place() {
        let root = flat("layout-empty-stage-busy");
        let mut place = Place::new(&root, 0);
        let there = place.next();
        std::fs::create_dir_all(&place.vault).unwrap();
        std::fs::create_dir_all(&there.vault).unwrap();
        std::fs::write(there.root.join(RECORD), "before-restore-1\nmoved\n").unwrap();
        let held = RealDisk.lock(&there.vault.join("vault.lock")).unwrap();
        assert!(matches!(place.settle(), Err(e) if e.kind == ErrorKind::Locked));
        assert!(all(&root, "here") && place.vault.is_dir() && set_aside(&root).is_empty());
        drop(held);
        std::fs::create_dir_all(&there.anchors).unwrap();
        std::fs::write(there.anchors.join("third"), "kept").unwrap();
        assert!(matches!(place.settle(), Err(e) if e.kind == ErrorKind::Damaged));
        assert!(all(&root, "here") && place.vault.is_dir() && set_aside(&root).is_empty());
        assert_eq!(std::fs::read(there.anchors.join("third")).unwrap(), b"kept");
        assert!(there.root.join(RECORD).is_file());
    }

    #[test]
    fn a_stop_while_making_room_for_the_old_layout_is_recoverable() {
        for n in 0..=9 {
            let root = flat(&format!("layout-empty-cut-{n}"));
            std::fs::create_dir_all(root.join("data/vault")).unwrap();
            let _ = Place::new(&root, 0).settle_by(&mut cut_at(n));
            let mut again = Place::new(&root, 0);
            assert!(!again.settle().unwrap(), "{n}");
            assert!(
                all(&again.data, "here") && !again.is_empty().unwrap(),
                "{n}"
            );
        }
    }

    #[test]
    fn an_older_layout_is_moved_into_data() {
        let (root, id) = old_layout("layout-move");
        std::fs::create_dir_all(root.join("restoring/vault")).unwrap();
        std::fs::write(root.join("restoring/vault/half"), "x").unwrap();
        let mut place = Place::new(&root, 256 << 20);
        assert!(!place.settle().unwrap());
        assert!(!root.join("data/vault/half").exists());
        let copies = set_aside(&root);
        assert_eq!(copies.len(), 1);
        assert_eq!(std::fs::read(copies[0].join("vault/half")).unwrap(), b"x");
        moved(&root, id, &place);
        assert_eq!(std::fs::read_to_string(root.join("vault")).unwrap(), MOVED);
    }

    #[test]
    fn a_move_of_the_layout_that_stopped_anywhere_is_done_again() {
        for n in 0.. {
            let (root, id) = old_layout(&format!("layout-cut-{n}"));
            let mut place = Place::new(&root, 256 << 20);
            if place.settle_by(&mut cut_at(n)).is_ok() && !place.is_old_layout() {
                moved(&root, id, &place);
                assert!(n > 4, "{n}");
                break;
            }
            let mut again = Place::new(&root, 256 << 20);
            assert!(!again.settle().unwrap(), "{n}");
            moved(&root, id, &again);
        }
    }

    #[test]
    fn a_mark_of_another_kind_beside_an_older_layout_keeps_the_copy() {
        let absolute = Path::new(env!("CARGO_MANIFEST_DIR")).display().to_string();
        let marks = [
            "",
            "../x",
            &absolute,
            "before-restore-",
            "before-restore-1x",
            "before-restore-123456789012345678901",
            "before-restore-1/../..",
        ];
        for (at, mark) in marks.iter().enumerate() {
            let root = fresh(&format!("layout-mark-{at}"));
            fill(&root, "here");
            fill(&root.join("restoring"), "restored");
            std::fs::write(root.join("restoring/whole"), mark).unwrap();
            let mut place = Place::new(&root, 0);
            assert!(!place.settle().unwrap(), "{mark}");
            assert!(all(&place.data, "here"), "{mark}");
            let aside = set_aside(&root);
            assert_eq!(aside.len(), 1, "{mark}");
            assert!(all(&aside[0], "restored"), "{mark}");
            assert!(!root.join("restoring").exists(), "{mark}");
            let kept = aside[0].file_name().unwrap().to_str().unwrap();
            assert!(
                place.told().is_some_and(|text| text.contains(kept)),
                "{mark}"
            );
        }
    }

    #[test]
    fn a_copy_kept_during_an_upgrade_is_reported_even_after_an_interruption() {
        for n in 0..=8 {
            let root = flat(&format!("layout-kept-cut-{n}"));
            fill(&root.join("restoring"), "copy");
            std::fs::write(root.join("restoring/whole"), "").unwrap();
            let _ = Place::new(&root, 0).settle_by(&mut cut_at(n));
            let mut again = Place::new(&root, 0);
            assert!(!again.settle().unwrap(), "{n}");
            assert!(all(&again.data, "here"), "{n}");
            let kept = set_aside(&root);
            assert_eq!(kept.len(), 1, "{n}");
            assert!(all(&kept[0], "copy"), "{n}");
            let name = kept[0].file_name().unwrap().to_str().unwrap();
            assert!(again.told().is_some_and(|text| text.contains(name)), "{n}");
            again.dismiss();
            assert!(again.told().is_none() && all(&kept[0], "copy"));
        }
    }

    #[test]
    fn a_layout_that_cannot_be_moved_is_used_where_it_is() {
        let (found, secret) = backed("layout-stays-backup");
        let (root, id) = old_layout("layout-stays");
        let mut place = Place::new(&root, 256 << 20);
        // The first rename writes the mark, the next one is the first move.
        assert!(!place.settle_by(&mut cut_at(1)).unwrap());
        assert!(place.is_old_layout() && !place.unfinished());
        assert!(!root.join("data").exists());
        opens_with(&place, id);
        let refused = place.restore(&found, &secret).unwrap_err();
        assert_eq!((refused.kind, refused.ended), (ErrorKind::Io, false));
        assert!(refused.old_layout);
        let plain = Place::of(&root, 256 << 20);
        assert!(!plain.restore(&found, &secret).unwrap_err().old_layout);
        let wrong = Secret::Password(Zeroizing::new("另一個夠長的主密碼 六五四三二一".into()));
        assert!(!place.restore(&found, &wrong).unwrap_err().old_layout);
        assert!(!root.join("data").exists() && set_aside(&root).is_empty());
        opens_with(&place, id);
        // It is tried again, also by the same start.
        assert!(!place.settle().unwrap());
        assert!(!place.is_old_layout());
        moved(&root, id, &place);
    }

    /// What an older version does with a mark: what is waiting takes the place of what is
    /// here, which is moved aside.
    fn old_rules(root: &Path, name: &str) {
        for part in ["anchors", "spaces", "vault"] {
            let new = root.join("restoring").join(part);
            if !new.exists() {
                continue;
            }
            let here = root.join(part);
            if here.exists() {
                std::fs::create_dir_all(root.join(name)).unwrap();
                std::fs::rename(&here, root.join(name).join(part)).unwrap();
            }
            std::fs::rename(new, here).unwrap();
        }
    }

    #[test]
    fn an_older_version_can_move_back_a_layout_that_is_half_moved() {
        let mut moved_back = 0;
        for n in 0..6 {
            let root = fresh(&format!("layout-back-{n}"));
            fill(&root, "here");
            let mut place = Place::new(&root, 0);
            let _ = place.settle_by(&mut cut_at(n));
            match std::fs::read_to_string(root.join("restoring/whole")) {
                Ok(name) => {
                    old_rules(&root, &name);
                    assert!(all(&root, "here"), "{n} {:?}", found_in(&root));
                    moved_back += 1;
                }
                // Without the mark it does nothing, and finds no room for new notes.
                Err(_) => assert!(
                    all(&root, "here") || root.join("vault").is_file(),
                    "{n} {:?}",
                    found_in(&root)
                ),
            }
        }
        assert!(moved_back >= 3, "{moved_back}");
    }

    #[test]
    fn a_mark_with_a_name_that_is_not_of_this_program_never_leaves_the_folder() {
        let absolute = Path::new(env!("CARGO_MANIFEST_DIR")).display().to_string();
        let marks = [
            "",
            "../x",
            &absolute,
            "before-restore-",
            "before-restore-1x",
            "before-restore-123456789012345678901",
            "before-restore-1/../..",
        ];
        for (at, mark) in marks.iter().enumerate() {
            let mut place = stopped(&format!("swap-mark-{at}"));
            std::fs::write(place.next().root.join(RECORD), mark).unwrap();
            assert!(!place.settle().unwrap(), "{mark}");
            assert!(!place.unfinished(), "{mark}");
            assert!(all(&place.data, "here"), "{mark}");
            assert!(all(&place.next().root, "restored"), "{mark}");
            assert!(set_aside(&place.root).is_empty(), "{mark}");

            // Without anything here the copy is all there is.
            std::fs::remove_dir_all(&place.data).unwrap();
            std::fs::write(place.next().root.join(RECORD), mark).unwrap();
            assert!(place.settle().unwrap(), "{mark}");
            assert!(all(&place.data, "restored"), "{mark}");
            assert!(set_aside(&place.root).is_empty(), "{mark}");
        }
    }

    #[test]
    fn a_folder_or_a_link_in_the_place_of_the_record_is_no_mark() {
        let mut place = stopped("swap-folder");
        let record = place.next().root.join(RECORD);
        std::fs::remove_file(&record).unwrap();
        std::fs::create_dir(&record).unwrap();
        assert!(!place.settle().unwrap() && !place.unfinished());
        assert!(all(&place.data, "here"));
        #[cfg(unix)]
        {
            std::fs::remove_dir(&record).unwrap();
            let real = place.root.join("real");
            std::fs::write(&real, "before-restore-1\n").unwrap();
            std::os::unix::fs::symlink(&real, &record).unwrap();
            assert!(!place.settle().unwrap() && !place.unfinished());
            assert!(all(&place.data, "here"));
        }
    }

    /// A restore with something of every kind to tell.
    fn everything(old: &Path) -> Restored {
        Restored {
            old: Some(old.to_path_buf()),
            jots_left: 2,
            jots_unread: true,
            newer: vec!["new-1".into()],
            spaces_unread: true,
            missing: vec![Some("gone_1".into()), None],
            old_left: vec!["old.1".into()],
            unclear: true,
        }
    }

    fn with_record(name: &str, bytes: &[u8]) -> Place {
        let root = fresh(name);
        let place = Place::new(&root, 0);
        std::fs::create_dir_all(&place.data).unwrap();
        fill(&root.join("before-restore-1"), "x");
        std::fs::write(place.data.join(RECORD), bytes).unwrap();
        place
    }

    #[test]
    fn a_record_says_all_that_was_to_be_told() {
        let place = with_record("record-all", b"");
        let old = place.root.join("before-restore-1");
        let restored = everything(&old);
        let text = record("before-restore-1", &restored);
        assert_eq!(place.sections(&text).unwrap(), [restored]);
        std::fs::write(place.data.join(RECORD), &text).unwrap();
        assert_eq!(place.told(), everything(&old).words().1);

        // An unknown line is left out, and so is a number that is none.
        let text = "before-restore-1\nsomething else\njots many\n";
        let read = place.sections(text).unwrap().remove(0);
        assert_eq!((read.jots_left, read.jots_unread), (0, true));
        std::fs::write(place.data.join(RECORD), text).unwrap();
        assert!(place.told().unwrap().contains("鎖定時記下的內容讀不到"));
        std::fs::write(
            place.data.join(RECORD),
            "before-restore-1\nsomething else\n",
        )
        .unwrap();
        assert_eq!(place.told(), None);

        // It is said once which folder to keep.
        let mut restored = everything(&old);
        restored.unclear = true;
        let words = restored.words().1.unwrap();
        assert_eq!(words.matches("請保留整個").count(), 1, "{words}");
    }

    #[test]
    fn a_name_that_is_not_plain_is_never_shown_and_never_forgotten() {
        let place = with_record("record-names", b"");
        let old = place.root.join("before-restore-1");
        let long = "a".repeat(MOST_FOLDER + 1);
        for name in [
            "名稱",
            "a b",
            "a\\b",
            "a/b",
            "a\u{7}b",
            "a\nnewer b",
            "",
            &long,
        ] {
            // Read.
            for word in ["old", "newer", "missing"] {
                if name.contains('\n') {
                    continue;
                }
                let text = format!("before-restore-1\n{word} {name}\n");
                let read = place.sections(&text).unwrap().remove(0);
                assert!(read.unclear, "{word} {name}");
                assert!(read.old_left.is_empty() && read.newer.is_empty());
                assert!(read.missing.is_empty(), "{word} {name}");
                std::fs::write(place.data.join(RECORD), text).unwrap();
                let told = place.told().unwrap();
                assert!(told.contains("請保留整個 before-restore-1"), "{told}");
            }
            // Written.
            let mut restored = everything(&old);
            restored.unclear = false;
            restored.old_left = vec![name.into()];
            let text = record("before-restore-1", &restored);
            assert!(text.lines().any(|line| line == "odd"), "{text}");
            assert!(place.sections(&text).unwrap()[0].unclear, "{text}");
            assert!(!text.lines().any(|line| line.starts_with("old ")), "{text}");
            assert!(text.lines().any(|line| line == "newer new-1"), "{text}");
            assert_eq!(text.lines().count(), 8, "{text}");
        }
    }

    #[test]
    fn a_record_of_too_many_restores_is_told_of_as_one_that_cannot_be_read() {
        let place = with_record("record-many", b"");
        let mut text = "before-restore-1\njots 1\n".repeat(MOST_SECTIONS);
        assert_eq!(place.sections(&text).unwrap().len(), MOST_SECTIONS);
        std::fs::write(place.data.join(RECORD), &text).unwrap();
        let words = place.told().unwrap();
        assert_eq!(words.matches("有 1 則").count(), MOST_SECTIONS);
        assert!(!words.contains(UNREAD));
        text.push_str("before-restore-1\n");
        std::fs::write(place.data.join(RECORD), &text).unwrap();
        assert_eq!(place.told().as_deref(), Some(UNREAD));
    }

    #[test]
    fn a_record_without_its_folder_names_none() {
        let place = with_record("record-gone", b"before-restore-2\nunclear\n");
        assert_eq!(place.told(), None);
        std::fs::write(place.data.join(RECORD), "before-restore-2\njots 1\n").unwrap();
        let told = place.told().unwrap();
        assert!(!told.contains("before-restore-"), "{told}");

        // A folder with only the lock of a vault has no notes.
        let vault = place.root.join("before-restore-2/vault");
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::write(vault.join("vault.lock"), "").unwrap();
        std::fs::write(place.data.join(RECORD), "before-restore-2\nunclear\n").unwrap();
        assert_eq!(place.told(), None);
        // Spaces alone are notes too.
        let spaces = place.root.join("before-restore-2/spaces/a");
        std::fs::create_dir_all(spaces).unwrap();
        let told = place.told().unwrap();
        assert!(told.contains("請保留整個 before-restore-2"), "{told}");
    }

    #[test]
    fn a_record_that_cannot_be_read_is_told_of() {
        let mut long = b"before-restore-1\n".to_vec();
        long.resize(MOST_RECORD as usize + 1, b'x');
        let records: [&[u8]; 4] = [
            b"garbage\njots 1\n",
            &long,
            b"before-restore-1\nold \xff\n",
            b"",
        ];
        for (at, bytes) in records.iter().enumerate() {
            let place = with_record(&format!("record-bad-{at}"), bytes);
            assert_eq!(place.told().as_deref(), Some(UNREAD), "{at}");
            place.dismiss();
            assert_eq!(place.told(), None);
            place.dismiss();
        }
        let place = with_record("record-folder", b"");
        std::fs::remove_file(place.data.join(RECORD)).unwrap();
        std::fs::create_dir(place.data.join(RECORD)).unwrap();
        std::fs::write(place.data.join(RECORD).join("foreign"), "untouched").unwrap();
        assert_eq!(place.told().as_deref(), Some(UNREAD));
        place.dismiss();
        let again = Place::new(&place.root, 0);
        assert_eq!(again.told(), None);
        assert!(std::fs::read_dir(&place.data).unwrap().flatten().any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("restored.invalid-")
                && std::fs::read(e.path().join("foreign")).unwrap() == b"untouched"
        }));
    }

    #[test]
    fn a_long_record_is_not_cut_or_rewritten_when_a_stalled_copy_is_set_aside() {
        let (found, secret) = backed("put-over-long");
        let (place, desk) = notes("put-over-long/notes");
        drop(desk);
        let mut long = b"before-restore-1\n".to_vec();
        long.resize(MOST_RECORD as usize + 128, b'x');
        let file = place.data.join(RECORD);
        std::fs::write(&file, &long).unwrap();
        assert_eq!(
            record_bytes(&file).unwrap().unwrap().len() as u64,
            MOST_RECORD + 1
        );
        fill(&place.next().root, "only");
        std::fs::write(place.next().root.join(WHOLE), "before-restore-1").unwrap();
        let old = place.restore(&found, &secret).unwrap().old.unwrap();
        assert!(std::fs::read(old.join(RECORD)).unwrap() == long);
        assert!(set_aside(&place.root).iter().any(|p| all(p, "only")));
        assert_eq!(place.told().as_deref(), Some(UNREAD));
    }

    #[test]
    fn a_record_that_cannot_be_read_is_still_told_of_after_another_restore() {
        let (found, secret) = backed("put-over-bad");
        let (place, desk) = notes("put-over-bad/notes");
        drop(desk);
        std::fs::write(place.data.join(RECORD), "garbage").unwrap();
        place.restore(&found, &secret).unwrap();
        assert_eq!(place.told().as_deref(), Some(UNREAD));
    }

    #[test]
    fn two_restores_that_were_not_dismissed_are_both_told_of() {
        let (found, secret) = backed("put-twice");
        let (place, desk) = notes("put-twice/notes");
        drop(desk);
        let inbox = place.vault.join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        std::fs::write(inbox.join("00.fni"), vec![0; MAX_FILE + 1]).unwrap();
        let first = place.restore(&found, &secret).unwrap();
        assert_eq!(first.jots_left, 1);
        // Spaces that the second restore finds, and has no key for.
        let newer = place.spaces.join("ffff");
        std::fs::create_dir_all(&newer).unwrap();
        std::fs::write(newer.join("vault.hdr"), "x").unwrap();
        let second = place.restore(&found, &secret).unwrap();
        assert_eq!(second.newer, ["ffff"]);
        assert_ne!(first.old, second.old);
        let told = place.told().unwrap();
        let name = second.old.unwrap();
        let name = name.file_name().unwrap().to_str().unwrap();
        for part in [
            &format!("原檔在 {name} 的 spaces\\ffff"),
            "有 1 則鎖定時記下的內容沒有帶過來",
        ] {
            assert!(told.contains(part), "{told}");
        }
        place.dismiss();
        assert_eq!(place.told(), None);
        // What was dismissed does not come back with the next one.
        place.restore(&found, &secret).unwrap();
        assert_eq!(place.told(), None);
    }

    /// A backup of new notes, and what opens it.
    fn backed(name: &str) -> (Found, Secret) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
        let root = root.join(name);
        let _ = std::fs::remove_dir_all(&root);
        let backups = root.join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        let source = Place::new(&root.join("source"), 256 << 20);
        let (made, _) = source.create(PASSWORD).unwrap();
        let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
        desk.start_writing(false).unwrap();
        desk.back_up_to(&source, &backups).unwrap();
        let report = desk.back_up(true).unwrap().run();
        desk.backed_up(report);
        let found = Found::look(&backups).unwrap();
        let secret = Secret::Password(Zeroizing::new(PASSWORD.into()));
        (found, secret)
    }

    type Own = Desk<RealDisk, SystemClock, SystemRng>;

    fn notes(name: &str) -> (Place, Own) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
        let root = root.join(name);
        let _ = std::fs::remove_dir_all(&root);
        let place = Place::new(&root, 256 << 20);
        let (made, _) = place.create(PASSWORD).unwrap();
        let mut desk = Desk::new(made, SystemClock, SystemRng, 0);
        desk.start_writing(false).unwrap();
        (place, desk)
    }

    /// An invitation of a colleague into a space of its own.
    fn invitation(name: &str) -> String {
        let (place, mut desk) = notes(name);
        let folder = place.root.join("share");
        std::fs::create_dir_all(&folder).unwrap();
        desk.found(&place).unwrap();
        desk.add_person("王主任").unwrap();
        desk.share(folder.to_str().unwrap()).unwrap();
        desk.invite("李美玲", false).unwrap().to_string()
    }

    /// What the vault of a shared space has about it, which takes the place of `instead`.
    fn shared(instead: Option<[u8; 16]>) -> Shared {
        let keys = SeatKeys::random(&mut SystemRng).unwrap();
        Shared {
            space: new_id(&mut SystemRng).unwrap(),
            seat: [keys.signing.stored(), keys.opening.stored()],
            owner: None,
            folder: String::new(),
            invites: Vec::new(),
            asking: None,
            instead,
            noted: false,
        }
    }

    /// Keeps the key of a space whose folder has a header, or the mark of a lost one.
    fn kept(place: &Place, desk: &mut Own, instead: Option<[u8; 16]>, lost: bool) -> [u8; 16] {
        let unlocked = new_team(&mut SystemRng).unwrap();
        let vault = unlocked.header.vault();
        let space = Space {
            vault,
            key: unlocked.key.stored(),
            me: new_id(&mut SystemRng).unwrap(),
            shared: Some(shared(instead)),
        };
        let root = place.spaces.join(folder(&vault));
        std::fs::create_dir_all(&root).unwrap();
        let file = if lost { LOST } else { "vault.hdr" };
        std::fs::write(root.join(file), "x").unwrap();
        let mine = desk.personal();
        mine.keep_space(space, &SystemClock, &mut SystemRng)
            .unwrap();
        vault
    }

    /// The spaces that are kept, and whether each is archived.
    fn archived(desk: &Own, vaults: &[[u8; 16]]) -> Vec<bool> {
        let mine = &desk.vaults().mine;
        let space = |vault: &[u8; 16]| mine.spaces().find(|space| space.vault == *vault);
        let archived = vaults.iter().map(|vault| space(vault).map(is_archived));
        archived.map(Option::unwrap).collect()
    }

    fn reopened(place: &Place, desk: Own) -> Own {
        drop(desk);
        let secret = Secret::Password(Zeroizing::new(PASSWORD.into()));
        let opened = place.unlock(&secret).unwrap();
        let mut desk = Desk::new(opened, SystemClock, SystemRng, 0);
        desk.start_writing(false).unwrap();
        desk
    }

    #[test]
    fn a_lost_space_that_was_taking_over_makes_way_with_those_before_it() {
        for join in [false, true] {
            let (place, mut desk) = notes(&format!("lost-chain-{join}"));
            let first = kept(&place, &mut desk, None, false);
            let second = kept(&place, &mut desk, Some(first), false);
            let third = kept(&place, &mut desk, Some(second), true);
            let mut desk = reopened(&place, desk);
            assert_eq!(desk.standing(), Standing::None);
            assert!(!desk.vaults().shut() && !desk.keeps_aside());
            if join {
                let invitation = invitation("lost-chain-manager");
                desk.ask_in(&place, &invitation).unwrap();
            } else {
                desk.found(&place).unwrap();
            }
            // Those that are still here are told of at once.
            assert!(desk.keeps_aside());
            assert_eq!(archived(&desk, &[first, second, third]), [true; 3]);
            let desk = reopened(&place, desk);
            assert!(desk.keeps_aside());
        }
    }

    #[test]
    fn a_space_that_makes_way_and_has_no_folder_is_not_told_of_again() {
        let (place, mut desk) = notes("lost-absent");
        let first = kept(&place, &mut desk, None, false);
        let second = kept(&place, &mut desk, Some(first), true);
        std::fs::remove_dir_all(place.spaces.join(folder(&first))).unwrap();
        place
            .make_space(desk.personal(), Id([1; 16]), None)
            .unwrap();
        let noted = |vault: [u8; 16]| {
            let mine = &desk.vaults().mine;
            let space = mine.spaces().find(|space| space.vault == vault).unwrap();
            space.shared.as_ref().unwrap().noted
        };
        assert!(noted(first));
        assert!(!noted(second));
        assert!(!reopened(&place, desk).keeps_aside());
    }

    #[test]
    fn nothing_is_written_if_another_space_stays_in_use() {
        let (place, mut desk) = notes("lost-used");
        let first = kept(&place, &mut desk, None, false);
        let second = kept(&place, &mut desk, Some(first), true);
        let third = kept(&place, &mut desk, None, false);
        let refused = place.make_space(desk.personal(), Id([1; 16]), None);
        assert_eq!(
            refused.unwrap_err(),
            SaveError::from(Error::new(ErrorKind::Exists))
        );
        assert_eq!(archived(&desk, &[first, second, third]), [false; 3]);
    }

    #[test]
    fn making_way_that_stopped_half_way_can_be_done_again() {
        let (place, mut desk) = notes("lost-half");
        let first = kept(&place, &mut desk, None, false);
        let second = kept(&place, &mut desk, Some(first), true);
        let known: Vec<Space> = desk.vaults().mine.spaces().cloned().collect();
        let order: Vec<_> = place.displaced(&known).iter().map(|s| s.vault).collect();
        // The one that was replaced goes first.
        assert_eq!(order, [first, second]);
        let before = known.iter().find(|space| space.vault == first).unwrap();
        archive(desk.personal(), before.clone(), false).unwrap();
        place
            .make_space(desk.personal(), Id([1; 16]), None)
            .unwrap();
        assert_eq!(archived(&desk, &[first, second]), [true; 2]);
    }

    #[test]
    fn spaces_that_replace_each_other_do_not_go_round_for_ever() {
        let (place, mut desk) = notes("lost-round");
        let first = kept(&place, &mut desk, None, true);
        let second = kept(&place, &mut desk, Some(first), true);
        let mine = desk.personal();
        let space = mine.spaces().find(|space| space.vault == first).cloned();
        let mut space = space.unwrap();
        space.shared = Some(shared(Some(second)));
        mine.change_space(space, &SystemClock, &mut SystemRng)
            .unwrap();
        let known: Vec<Space> = desk.vaults().mine.spaces().cloned().collect();
        assert_eq!(place.displaced(&known).len(), 2);
    }

    #[test]
    fn many_things_left_behind_are_counted_and_the_advice_is_said_once() {
        let names = |letter: &str| (1..=5).map(|n| format!("{letter}{n}")).collect::<Vec<_>>();
        let restored = Restored {
            old: Some(PathBuf::from("before-restore-1")),
            jots_left: 0,
            jots_unread: false,
            newer: names("n"),
            spaces_unread: true,
            missing: names("m").into_iter().map(Some).collect(),
            old_left: names("o"),
            unclear: false,
        };
        let words = restored.words().1.unwrap();
        for letter in ["m", "n", "o"] {
            for n in 1..=3 {
                assert!(words.contains(&format!("spaces\\{letter}{n}")), "{words}");
            }
            assert!(!words.contains(&format!("spaces\\{letter}4")), "{words}");
        }
        let more = "另外還有 2 個，都在 before-restore-1 的 spaces 裡";
        assert_eq!(words.matches(more).count(), 2, "{words}");
        let more = "另外還有 2 個團隊空間也沒有還原";
        assert_eq!(words.matches(more).count(), 1, "{words}");
        for once in [
            "請保留整個 before-restore-1，不要刪除",
            "金鑰只在",
            "貼邀請重新加入",
        ] {
            assert_eq!(words.matches(once).count(), 1, "{once}: {words}");
        }
        assert!(!words.contains("請不要刪除"), "{words}");
    }

    /// Notes with a restore that stopped half way, and a backup of which the files are
    /// gone, so that restoring it fails after the password was found to be right.
    fn stopped_and_broken(name: &str) -> (Place, Found, Secret) {
        let (found, secret) = backed(name);
        let place = stopped(&format!("{name}/notes"));
        let place = Place::new(&place.root, 256 << 20);
        std::fs::remove_dir_all(found.backup().1.join("pool")).unwrap();
        (place, found, secret)
    }

    #[test]
    fn a_wrong_password_ends_no_earlier_restore() {
        let (place, found, _) = stopped_and_broken("put-wrong");
        let wrong = Secret::Password(Zeroizing::new("另一個夠長的主密碼 六五四三二一".into()));
        let refused = place.restore(&found, &wrong).unwrap_err();
        assert_eq!(refused.kind, ErrorKind::WrongSecretOrDamaged);
        assert!(!refused.ended);
        assert!(place.unfinished());
    }

    #[test]
    fn a_restore_that_fails_still_says_that_it_ended_one() {
        let (place, found, secret) = stopped_and_broken("put-failed");
        std::fs::write(place.next().root.join(RECORD), "before-restore-1\njots 1\n").unwrap();
        assert!(place.restore(&found, &secret).unwrap_err().ended);
        assert!(!place.unfinished());
        assert!(all(&place.data, "restored"));
        let told = place.told().unwrap();
        assert!(told.contains("有 1 則鎖定時記下的內容沒有帶過來"), "{told}");
    }

    #[test]
    fn an_old_mark_next_to_the_notes_does_not_keep_them_from_being_restored() {
        let (found, secret) = backed("put-stale");
        let root = found.backup().1.join("../../put-stale-notes");
        let _ = std::fs::remove_dir_all(&root);
        let mut place = Place::new(&root, 256 << 20);
        drop(place.create(PASSWORD).unwrap());
        std::fs::create_dir_all(place.next().root).unwrap();
        std::fs::write(place.next().root.join(WHOLE), "before-restore-1").unwrap();
        assert!(!place.unfinished() && !place.settle().unwrap());
        assert!(place.restore(&found, &secret).unwrap().old.is_some());
        place.unlock(&secret).unwrap();
    }

    #[test]
    fn a_restore_that_stopped_is_ended_before_its_copy_is_removed() {
        let (found, secret) = backed("put-late");
        let place = stopped("put-late/notes");
        let place = Place::new(&place.root, 256 << 20);
        let restored = place.restore(&found, &secret).unwrap();
        assert!(all(&place.root.join("before-restore-1"), "here"));
        assert!(all(&restored.old.unwrap(), "restored"));
    }

    #[test]
    fn no_restore_begins_while_one_cannot_be_ended() {
        let (found, secret) = backed("put-marked");
        let place = stopped("put-marked/notes");
        let place = Place::new(&place.root, 256 << 20);
        // The earlier one cannot move anything, nor step back.
        let refused = place
            .put_back(&found, &secret, &mut failing(&[1, 2]))
            .unwrap_err();
        assert_eq!((refused.kind, refused.ended), (ErrorKind::Io, false));
        assert!(place.unfinished());
        assert!(all(&place.next().root, "restored"));
        assert!(all(&place.root.join("before-restore-1"), "here"));
    }

    #[test]
    fn an_entry_that_cannot_be_read_leaves_the_others_seen() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/below-one-bad");
        let _ = std::fs::remove_dir_all(&root);
        for name in ["a", "b"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("vault.hdr"), "x").unwrap();
        }
        std::fs::write(root.join("loose"), "x").unwrap();
        let entries = [
            Ok(root.join("b")),
            Err(std::io::ErrorKind::PermissionDenied.into()),
            Ok(root.join("loose")),
            Ok(root.join("a")),
        ];
        let seen = finished_below(entries.into_iter());
        assert_eq!(seen, (vec!["a".to_string(), "b".to_string()], false));
        let seen = finished_below([Ok(root.join("loose"))].into_iter());
        assert_eq!(seen, (Vec::new(), true));
    }

    #[test]
    fn what_cannot_be_looked_at_is_not_taken_to_be_gone() {
        // No system can look at a name with a NUL in it.
        let root = Path::new("\0");
        assert_eq!(has_vault(root), None);
        let unlocked = new_team(&mut SystemRng).unwrap();
        let space = Space {
            vault: unlocked.header.vault(),
            key: unlocked.key.stored(),
            me: Id([1; 16]),
            shared: None,
        };
        let place = Place::new(root, 0);
        assert_eq!(place.space_there(&space), None);
        assert!(place.has_space(&space));

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/not-gone");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(has_vault(&root), Some(false));
        assert_eq!(Place::new(&root, 0).space_there(&space), Some(false));
        std::fs::write(root.join("vault.hdr2"), "x").unwrap();
        assert_eq!(has_vault(&root), Some(true));
        // A file where the folders should be is certainly no space.
        std::fs::create_dir(root.join("data")).unwrap();
        std::fs::write(root.join("data/spaces"), "x").unwrap();
        assert!(!Place::new(&root, 0).has_space(&space));
    }

    #[test]
    fn a_space_that_waited_and_cannot_be_carried_is_told_of() {
        for broken in [false, true] {
            let (place, mut desk) = notes(&format!("put-waiting-{broken}"));
            let backups = place.root.join(format!("../put-waiting-{broken}-backups"));
            let _ = std::fs::remove_dir_all(&backups);
            std::fs::create_dir_all(&backups).unwrap();
            let space = place.make_space(desk.personal(), Id([0; 16]), Some(shared(None)));
            let vault = space.unwrap().vault;
            desk.back_up_to(&place, &backups).unwrap();
            let report = desk.back_up(true).unwrap().run();
            desk.backed_up(report);
            drop(desk);
            if broken {
                let root = place.spaces.join(folder(&vault));
                for header in ["vault.hdr", "vault.hdr2"] {
                    std::fs::write(root.join(header), "x").unwrap();
                }
                let outside = Layout::new(&root, &place.anchors, &vault).header.outside;
                let _ = std::fs::remove_file(outside);
            }

            let found = Found::look(&backups).unwrap();
            let secret = Secret::Password(Zeroizing::new(PASSWORD.into()));
            let restored = place.restore(&found, &secret).unwrap();
            let expected = broken.then(|| folder(&vault));
            assert_eq!(restored.old_left, Vec::from_iter(expected));
            assert!(restored.missing.is_empty() && restored.newer.is_empty());
            assert_eq!(place.spaces.join(folder(&vault)).exists(), !broken);
        }
    }

    #[test]
    fn team_data_newer_than_the_backup_is_told_of() {
        let (place, mut desk) = notes("put-newer-teams");
        let backups = place.root.join("../put-newer-teams-backups");
        let _ = std::fs::remove_dir_all(&backups);
        std::fs::create_dir_all(&backups).unwrap();
        desk.back_up_to(&place, &backups).unwrap();
        let report = desk.back_up(true).unwrap().run();
        desk.backed_up(report);
        desk.found(&place).unwrap();
        drop(desk);
        let (spaces, whole) = vaults_below(&place.spaces);
        assert!(whole);
        assert_eq!(spaces.len(), 1);
        let newer = &spaces[0];
        let making = place.spaces.join("0000");
        std::fs::create_dir_all(&making).unwrap();
        std::fs::write(making.join("vault.hdr"), "x").unwrap();
        std::fs::write(making.join(MAKING), "").unwrap();

        let found = Found::look(&backups).unwrap();
        let secret = Secret::Password(Zeroizing::new(PASSWORD.into()));
        let restored = place.restore(&found, &secret).unwrap();
        assert_eq!(restored.newer, std::slice::from_ref(newer));
        let aside = restored.old.as_ref().unwrap().file_name().unwrap();
        let aside = aside.to_str().unwrap();
        let words = restored.words().1.unwrap();
        for part in [
            format!("有備份之後才有的團隊資料沒有帶過來，原檔在 {aside} 的 spaces\\{newer}"),
            format!("請保留整個 {aside}，不要刪除"),
        ] {
            assert!(words.contains(&part), "{words}");
        }
    }

    #[test]
    fn old_team_data_that_does_not_come_back_is_told_of() {
        let (place, mut desk) = notes("put-old-teams");
        let backups = place.root.join("../put-old-teams-backups");
        let _ = std::fs::remove_dir_all(&backups);
        std::fs::create_dir_all(&backups).unwrap();
        let replaced = kept(&place, &mut desk, None, false);
        kept(&place, &mut desk, Some(replaced), false);
        let done_with = kept(&place, &mut desk, None, false);
        let mine = desk.personal();
        let space = mine.spaces().find(|space| space.vault == done_with);
        let space = space.unwrap().clone();
        archive(mine, space, false).unwrap();
        // A folder where the mark of the vault would be cannot be copied.
        let layout = Layout::new(
            &place.spaces.join(folder(&done_with)),
            &place.anchors,
            &done_with,
        );
        std::fs::create_dir_all(&layout.mark).unwrap();
        desk.back_up_to(&place, &backups).unwrap();
        let report = desk.back_up(true).unwrap().run();
        desk.backed_up(report);
        drop(desk);

        let found = Found::look(&backups).unwrap();
        let secret = Secret::Password(Zeroizing::new(PASSWORD.into()));
        let restored = place.restore(&found, &secret).unwrap();
        let mut old = restored.old_left.clone();
        old.sort();
        let mut expected = [folder(&replaced), folder(&done_with)];
        expected.sort();
        assert_eq!(old, expected);
        assert_eq!(restored.missing.len(), 1);
        let aside = restored.old.as_ref().unwrap().file_name().unwrap();
        let words = restored.words().1.unwrap();
        for name in expected {
            let told = format!(
                "舊的團隊資料沒有帶過來，原檔在 {} 的 spaces\\{name}",
                aside.to_str().unwrap()
            );
            assert!(words.contains(&told), "{words}");
            assert!(!place.spaces.join(&name).exists());
        }
    }
}
