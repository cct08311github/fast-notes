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
    change_password, check_password, check_quick, check_recovery, new_personal, new_team,
    open_team, open_with_password_again, open_with_quick_again, open_with_recovery, Derived,
    Header, HeaderPaths, Unlocked,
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

/// Held while a backup is restored.
const RESTORES: &str = "restore.lock";
/// Written once all of a backup is there. In it is the name of the folder for what was
/// here before.
const WHOLE: &str = "whole";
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
    layout: Layout,
    unlocked: Unlocked,
}

/// The folders of the program.
#[derive(Clone, Debug)]
pub struct Place {
    root: PathBuf,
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
    /// What an earlier restore, ended by this one, had left to tell.
    before: Option<String>,
    /// It was ended later than it began, and is told of from what is on the disk.
    resumed: bool,
    /// Team spaces that are not there now: the backup did not have them, and they could
    /// not be taken from what was here.
    pub missing: Vec<Gone>,
    /// The folders of vaults that are only kept, which were here and are not now.
    pub old_left: Vec<String>,
}

/// Why [`Place::restore`] did not restore.
#[derive(Debug, PartialEq, Eq)]
pub struct Unrestored {
    /// What went wrong.
    pub kind: ErrorKind,
    /// Set if an earlier restore that had stopped half way was ended on the way, with
    /// what that left to tell. The notes are then other ones than before.
    pub ended: Option<Option<String>>,
}

impl From<Error> for Unrestored {
    fn from(error: Error) -> Self {
        Unrestored {
            kind: error.kind,
            ended: None,
        }
    }
}

/// A team space that a restore could not bring back.
#[derive(Debug, PartialEq, Eq)]
pub struct Gone {
    /// Its shared folder, empty if it was not shared.
    pub shared: String,
    /// The name of its folder among those that were moved aside, if it was here.
    pub left: Option<String>,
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
        left.extend(self.before.clone());
        let kept = old.as_deref().unwrap_or("原來的資料夾");
        // After the first few of a kind the rest are only counted.
        let more = |all: usize, left: &mut Vec<String>| {
            if all > MOST_NAMED {
                let rest = all - MOST_NAMED;
                left.push(format!("另外還有 {rest} 個，都在 {kept} 的 spaces 裡"));
            }
        };
        for gone in self.missing.iter().take(MOST_NAMED) {
            let folder = match gone.shared.as_str() {
                "" => String::new(),
                shared => format!("（共用資料夾：{shared}）"),
            };
            let files = match (&old, &gone.left) {
                (Some(old), Some(space)) => {
                    format!("原來的檔案在 {old} 的 spaces\\{space}")
                }
                _ => "這台電腦上沒有可以帶回的檔案".into(),
            };
            left.push(format!("備份裡沒有團隊空間{folder}，沒有還原它。{files}"));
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
        } else if self.resumed && old_teams {
            left.push("打開它們的金鑰可能只在還原前的筆記裡".into());
        }
        if old_teams || !self.newer.is_empty() || self.spaces_unread {
            left.push(format!("請保留整個 {kept}，不要刪除"));
        }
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
fn bring(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut bytes = Vec::new();
    let most = MAX_FILE as u64 + 1;
    File::open(from)?.take(most).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FILE {
        return Err(std::io::ErrorKind::FileTooLarge.into());
    }
    let mut file = File::create_new(to)?;
    let written = file.write_all(&bytes).and_then(|()| file.sync_all());
    if written.is_err() {
        drop(file);
        let _ = std::fs::remove_file(to);
    }
    written
}

/// Removes a folder of this program that may not be there.
#[track_caller]
fn remove_all(folder: &Path) -> Result<(), Error> {
    match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(failed(error)),
        _ => Ok(()),
    }
}

impl Place {
    /// The vault below this folder, such as `%LOCALAPPDATA%\FastNotes`.
    pub fn new(root: &Path, memory: u64) -> Self {
        Place {
            root: root.to_path_buf(),
            rescued_id: None,
            vault: root.join("vault"),
            spaces: root.join("spaces"),
            anchors: root.join("anchors"),
            templates: root.join("templates"),
            memory,
        }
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
        let start = |path: &Path| {
            path.components()
                .next()
                .map(|part| part.as_os_str().to_ascii_lowercase())
        };
        cfg!(windows) && start(&self.root) == start(folder)
    }

    /// What to go on with after [`Place::restore`] said that the secret is wrong for what
    /// was found: see [`Found::opened_by`]. If the secret does open it, it is damaged.
    pub fn another(&self, found: &Found, secret: &Secret) -> Result<Found, Error> {
        found.another(secret, self.memory)
    }

    /// Puts what is in a backup in the place of what is here. Until all of it is copied and
    /// checked, nothing changes.
    pub fn restore(&self, found: &Found, secret: &Secret) -> Result<Restored, Unrestored> {
        self.put_back(found, secret)
            .inspect_err(|error| lost(&Error::new(error.kind)))
    }

    /// What [`Place::restore`] does.
    fn put_back(&self, found: &Found, secret: &Secret) -> Result<Restored, Unrestored> {
        let (backup, from) = found.backup();
        // Nothing here changes for a wrong secret.
        let own = found.unlock(secret, self.memory)?;
        // One that stopped half way is ended first, as its copy is about to be removed.
        let ended = self.resume()?.map(|ended| ended.words().1);
        let put = || -> Result<Restored, Unrestored> {
            std::fs::create_dir_all(&self.root).map_err(|e| failed(e))?;
            let _alone = RealDisk.lock(&self.root.join(RESTORES))?;
            self.put_locked(backup, from, own, |folder| RealDisk.sync_dir(folder))
        };
        match put() {
            Ok(mut restored) => {
                restored.before = ended.flatten().or(restored.before);
                Ok(restored)
            }
            Err(error) => Err(Unrestored {
                ended: ended.or(error.ended),
                ..error
            }),
        }
    }

    /// What is done of [`Place::restore`] while [`RESTORES`] is held.
    fn put_locked(
        &self,
        backup: &Backup,
        from: &Path,
        own: Unlocked,
        sync: impl FnMut(&Path) -> Result<(), Error>,
    ) -> Result<Restored, Unrestored> {
        // Another may have stopped half way since, and what it copied is about to be
        // removed. Goes before the vault is made, as it may have to be moved here.
        let ended = self.end_marked(sync)?.map(|ended| ended.words().1);
        match self.put_over(backup, from, own) {
            Ok(mut restored) => {
                restored.before = ended.flatten();
                Ok(restored)
            }
            Err(error) => Err(Unrestored {
                kind: error.kind,
                ended,
            }),
        }
    }

    /// The rest of [`Place::put_locked`], once no restore is left half done.
    fn put_over(&self, backup: &Backup, from: &Path, own: Unlocked) -> Result<Restored, Error> {
        // Still marked: the moves are not known to be on the disk, so nothing is removed.
        if self.marked().map_err(|e| failed(e))? {
            return Err(ErrorKind::Io.into());
        }
        std::fs::create_dir_all(&self.vault).map_err(|e| failed(e))?;
        let lock = RealDisk.lock(&self.vault.join("vault.lock"))?;
        let had = self.has_notes()?;
        let there = self.next();
        remove_all(&there.root)?;
        for folder in there.parts() {
            std::fs::create_dir_all(folder).map_err(|e| failed(e))?;
        }
        let vault = own.header.vault();
        let layout = Layout::new(&there.vault, &there.anchors, &vault);
        backup.restore(&mut RealDisk, from, 0, &own, &mut RealDisk, &layout, true)?;
        let held = RealDisk.lock(&layout.lock)?;
        let mine = Library::open(RealDisk, held, layout, own, Personal::new(Id(vault)))?;
        for (index, (vault, ..)) in backup.vaults()?.into_iter().enumerate().skip(1) {
            let Some(space) = mine.spaces().find(|space| space.vault == vault) else {
                continue;
            };
            let own = backup.unlock_team(index, MasterKey::from_stored(space.key.clone()))?;
            let layout = Layout::new(&there.spaces.join(folder(&vault)), &there.anchors, &vault);
            let (from, to) = ((&mut RealDisk, from), &mut RealDisk);
            backup.restore(from.0, from.1, index, &own, to, &layout, true)?;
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
            if self.carry(&there, space)? {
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
            std::fs::create_dir_all(&marked).map_err(|e| failed(e))?;
            File::create(marked.join(LOST))
                .and_then(|file| file.sync_all())
                .map_err(|e| failed(e))?;
            RealDisk.sync_dir(&marked)?;
            RealDisk.sync_dir(&there.spaces)?;
            let shared = space.shared.as_ref();
            missing.push(Gone {
                shared: shared.map_or_else(String::new, |shared| shared.folder.clone()),
                left: (has_vault(&self.spaces.join(&name)) != Some(false)).then_some(name),
            });
        }
        let names: Vec<String> = known.iter().map(|space| folder(&space.vault)).collect();
        let (mut newer, seen_all) = vaults_below(&self.spaces);
        newer.retain(|name| !names.contains(name));
        let jots = self.keep_jots(&there);
        // Nothing can be moved while it is open.
        drop((mine, lock));
        let old = format!("{ASIDE}{}", SystemClock.now_ms());
        // Under its name only once all of it is written.
        let part = there.root.join("whole.tmp");
        let mut whole = File::create(&part).map_err(|e| failed(e))?;
        whole.write_all(old.as_bytes()).map_err(|e| failed(e))?;
        whole.sync_all().map_err(|e| failed(e))?;
        drop(whole);
        std::fs::rename(&part, there.root.join(WHOLE)).map_err(|e| failed(e))?;
        RealDisk.sync_dir(&there.root)?;
        self.swap()?;
        let old = had.then(|| self.root.join(old));
        Ok(Restored {
            old,
            jots_left: jots.unwrap_or(0),
            jots_unread: jots.is_none(),
            newer,
            spaces_unread: !seen_all,
            before: None,
            resumed: false,
            missing,
            old_left,
        })
    }

    /// Copies the vault of a space that the backup does not have from here into what is
    /// restored, with what is kept about it outside. The key that the restored notes have
    /// for it has to open it, unless it is only kept and never opened. What is here stays
    /// as it is, and the copy takes its place with all the rest. False if it cannot be
    /// taken along.
    fn carry(&self, there: &Place, space: &Space) -> Result<bool, Error> {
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
        let copied = copy_folder(&from.root, &to.root).and_then(|()| {
            for (from, to) in outside {
                if from.try_exists()? {
                    copy_file(from, to)?;
                }
            }
            Ok(())
        });
        if let Err(error) = copied {
            fast_log::error("Restore", &error);
            // Half of it must not take the place of anything.
            remove_all(&to.root)?;
            for (_, to) in outside {
                let _ = std::fs::remove_file(to);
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
    fn keep_jots(&self, there: &Place) -> Option<usize> {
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
            let kept = std::fs::create_dir_all(&to)
                .and_then(|()| bring(&path, &to.join(file.file_name())));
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

    /// Ends what [`Place::restore`] could not, as the computer went off: the notes from the
    /// backup are whole, but not all in their place. Goes before all else. Gives whether
    /// there was something to go on with.
    pub fn settle(&self) -> Result<bool, Error> {
        Ok(self.resume()?.is_some())
    }

    /// [`Place::settle`], and what did not come along.
    pub fn resume(&self) -> Result<Option<Restored>, Error> {
        if !self.marked().map_err(|e| failed(e))? {
            return Ok(None);
        }
        let _alone = RealDisk.lock(&self.root.join(RESTORES))?;
        self.end_marked(|folder| RealDisk.sync_dir(folder))
    }

    /// [`Place::go_on_by`], and what did not come along if it went on. [`RESTORES`] must be
    /// held. Another may have ended it before that, and then there is nothing to do.
    fn end_marked(
        &self,
        sync: impl FnMut(&Path) -> Result<(), Error>,
    ) -> Result<Option<Restored>, Error> {
        if !self.marked().map_err(|e| failed(e))? {
            return Ok(None);
        }
        let old = self.old_name()?;
        let ended = self.go_on_by(sync)?;
        Ok(old.filter(|_| ended).map(|old| self.left_after(&old)))
    }

    /// The name in the mark for the folder of what was here, if it is one of this program.
    fn old_name(&self) -> Result<Option<String>, Error> {
        // Longer than any mark of this program, and no more than that.
        let mut mark = Vec::new();
        let file = File::open(self.next().root.join(WHOLE)).map_err(|e| failed(e))?;
        file.take(64)
            .read_to_end(&mut mark)
            .map_err(|e| failed(e))?;
        Ok(aside(&mark).map(str::to_owned))
    }

    /// What is in the folder that was moved aside and not here now. There is no list of
    /// it, so this is told from the disk.
    fn left_after(&self, name: &str) -> Restored {
        let old = Place::new(&self.root.join(name), self.memory);
        let (mut old_left, seen_all) = vaults_below(&old.spaces);
        old_left.retain(|space| has_vault(&self.spaces.join(space)) != Some(true));
        let jots = self.jots_not_here(&old);
        let had = old.has_notes().unwrap_or(true);
        Restored {
            old: had.then_some(old.root),
            jots_left: jots.unwrap_or(0),
            jots_unread: jots.is_none(),
            newer: Vec::new(),
            spaces_unread: !seen_all,
            before: None,
            resumed: true,
            missing: Vec::new(),
            old_left,
        }
    }

    /// How many jottings of `old` are neither here nor put aside here. Nothing if those of
    /// `old` cannot be looked through.
    fn jots_not_here(&self, old: &Place) -> Option<usize> {
        let files = match std::fs::read_dir(old.vault.join("inbox")) {
            Ok(files) => files,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(0),
            Err(error) => {
                fast_log::error("Restore", &error);
                return None;
            }
        };
        let inbox = self.vault.join("inbox");
        let here = |name: &std::ffi::OsStr| {
            let bad = inbox.join("bad");
            // One put aside may have a number after its name.
            let numbered = (1..=9).any(|number| {
                let mut other = name.to_os_string();
                other.push(format!(".{number}"));
                bad.join(other).exists()
            });
            inbox.join(name).exists() || bad.join(name).exists() || numbered
        };
        let jot = |file: &std::fs::DirEntry| {
            let is_file = file.file_type().map_or(true, |kind| kind.is_file());
            is_file && file.path().extension().is_some_and(|end| end == "fni")
        };
        let left = files.filter(|file| match file {
            Ok(file) => jot(file) && !here(&file.file_name()),
            Err(_) => true,
        });
        Some(left.count())
    }

    /// Goes on with a restore if one is still marked. [`RESTORES`] must be held: only then
    /// does the mark stay as it is seen.
    #[cfg(test)]
    fn go_on(&self) -> Result<bool, Error> {
        self.go_on_by(|folder| RealDisk.sync_dir(folder))
    }

    /// [`Place::go_on`] with this way of putting a folder on the disk.
    fn go_on_by(&self, sync: impl FnMut(&Path) -> Result<(), Error>) -> Result<bool, Error> {
        if !self.marked().map_err(|e| failed(e))? {
            return Ok(false);
        }
        self.swap_by(|from, to| std::fs::rename(from, to), sync)
    }

    /// Whether a restore is still to be gone on with.
    pub fn unfinished(&self) -> bool {
        let marked = self.marked().map_err(|e| failed(e));
        marked.unwrap_or(false)
    }

    /// Whether [`WHOLE`] is there. Only an ordinary file is that.
    fn marked(&self) -> std::io::Result<bool> {
        match std::fs::symlink_metadata(self.next().root.join(WHOLE)) {
            Ok(found) => Ok(found.is_file()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Where a backup is copied to before it takes the place of what is here.
    fn next(&self) -> Place {
        Place::new(&self.root.join("restoring"), self.memory)
    }

    /// The vault comes last: without it there is nothing, so that it is never next to what
    /// does not belong to it.
    fn parts(&self) -> [&PathBuf; 3] {
        [&self.anchors, &self.spaces, &self.vault]
    }

    /// [`Place::swap_by`] with the disk as it is.
    fn swap(&self) -> Result<bool, Error> {
        self.swap_by(
            |from, to| std::fs::rename(from, to),
            |folder| RealDisk.sync_dir(folder),
        )
    }

    /// Moves what is here aside and what was restored to here, or nothing. What was done
    /// already is not done again, as nothing of it is there any more. False if the mark
    /// is not one of this program, or if all was moved before and still cannot be put on
    /// the disk.
    fn swap_by(
        &self,
        mut rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
        mut sync: impl FnMut(&Path) -> Result<(), Error>,
    ) -> Result<bool, Error> {
        let there = self.next();
        let whole = there.root.join(WHOLE);
        let Some(old) = self.old_name()? else {
            note("Restore", ErrorKind::Damaged);
            // It must not keep the program from starting.
            let _ = std::fs::remove_file(&whole);
            return Ok(false);
        };
        let old = Place::new(&self.root.join(old), self.memory);
        std::fs::create_dir_all(&old.root).map_err(|e| failed(e))?;
        let mut moves: Vec<(&PathBuf, &PathBuf)> = Vec::new();
        // No run has moved anything: all that was restored still waits, and nothing is set
        // aside. What cannot be told counts as moved.
        let mut untouched = true;
        for ((new, here), old) in there.parts().into_iter().zip(self.parts()).zip(old.parts()) {
            let waits = new.try_exists().map_err(|e| failed(e))?;
            untouched &= waits && matches!(old.try_exists(), Ok(false));
            if waits {
                if here.try_exists().map_err(|e| failed(e))? {
                    moves.insert(0, (here, old));
                }
                moves.push((new, here));
            }
        }
        // All of it was moved by an earlier run, and what is here may be in use since.
        let was_done = moves.is_empty() && self.parts().iter().all(|part| part.exists());
        for (at, (from, to)) in moves.iter().enumerate() {
            if let Err(error) = rename(from, to) {
                let mut back = true;
                for (from, to) in moves.iter().take(at).rev() {
                    back &= rename(to, from).is_ok();
                }
                // Only if nothing is moved now is there nothing to go on with. Undoing this
                // run does not undo an earlier one.
                if back && untouched {
                    let _ = std::fs::remove_file(&whole);
                }
                return Err(failed(error));
            }
        }
        // The moves must last before the mark goes; if not, the next start goes on.
        let mut moved_between = [&self.root, &old.root, &there.root].into_iter();
        if let Err(error) = moved_between.try_for_each(|folder| sync(folder)) {
            if !was_done {
                return Err(error);
            }
            // That must not keep the user out of the notes for good.
            fast_log::error("Restore", "Unsynced");
            // Nothing was gone on with, so there is nothing to tell.
            return Ok(false);
        }
        // It is empty by now, and does no harm.
        let _ = remove_all(&there.root);
        Ok(true)
    }

    /// Whether there is anything of a vault here, whole or not.
    pub fn is_empty(&self) -> Result<bool, Error> {
        match std::fs::read_dir(&self.vault) {
            // The lock file alone is left by a vault that was never made.
            Ok(mut entries) => Ok(entries.all(|entry| {
                entry.is_ok_and(|e| {
                    let name = e.file_name();
                    name == "vault.lock" || (name != "vault.hdr" && is_empty_dir(&e.path()))
                })
            })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(failed(error)),
        }
    }

    /// Whether a restore moves anything aside from here that is to be told of. Spaces can
    /// be left without a vault, and are moved along with it.
    fn has_notes(&self) -> Result<bool, Error> {
        let spaces = there(&self.spaces).unwrap_or(true) && !is_empty_dir(&self.spaces);
        Ok(!self.is_empty()? || spaces)
    }

    /// Makes a new vault. The recovery key is given out this once.
    pub fn create(&self, password: &str) -> Result<(Notes, Zeroizing<String>), Error> {
        let (library, key) = self.create_on(RealDisk, password)?;
        Ok((Vaults::alone(library), key))
    }

    fn create_on<D: Disk>(
        &self,
        mut disk: D,
        password: &str,
    ) -> Result<(Library<D>, Zeroizing<String>), Error> {
        std::fs::create_dir_all(&self.vault).map_err(|e| failed(e))?;
        let lock = disk.lock(&self.vault.join("vault.lock"))?;
        if !self.is_empty()? {
            return Err(ErrorKind::Exists.into());
        }
        let params = Argon2Params::calibrated(self.memory)?;
        let (unlocked, recovery) = new_personal(password, params, self.memory, &mut SystemRng)?;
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
        let lock = RealDisk.lock(&self.vault.join("vault.lock"))?;
        let (layout, unlocked) = self.header(&mut RealDisk, secret, false)?;
        Ok(Opened {
            lock,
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
            layout,
            unlocked,
        } = vault;
        let me = Id(unlocked.header.vault());
        let mine = Library::open(RealDisk, lock, layout, unlocked, Personal::new(me))?;
        let mut vaults = Vaults::alone(mine);
        vaults.rescued = self.is_rescue();
        let known: Vec<Space> = vaults.mine.spaces().cloned().collect();
        let lost = self.displaced(&known);
        vaults.lost = lost.iter().map(|space| space.vault).collect();
        // One that does not open keeps nobody from the personal notes.
        let mut said = Vec::new();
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
                    let anew = match vaults.lost.contains(&space.vault) {
                        true => "。還原的備份裡沒有它，可以到「共用」頁貼邀請重新加入，或另建一個",
                        false => "",
                    };
                    said.push(format!("團隊空間無法開啟：{why}{anew}"));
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
fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if kind.is_dir() {
            copy_folder(&from, &to)?;
        } else if !kind.is_file() {
            return Err(std::io::ErrorKind::Unsupported.into());
        } else if entry.file_name() != "vault.lock" {
            copy_file(&from, &to)?;
        }
    }
    RealDisk.sync_dir(to).map_err(std::io::Error::other)
}

fn copy_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut to = File::create_new(to)?;
    std::io::copy(&mut File::open(from)?, &mut to)?;
    to.sync_all()
}

/// The folder name in a mark of [`WHOLE`], if it is one that this program writes.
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

    /// A place with something in every part, and something restored that is whole.
    fn stopped(name: &str) -> Place {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
        let root = root.join(name);
        let _ = std::fs::remove_dir_all(&root);
        let place = Place::new(&root, 0);
        for (at, words) in [(&place, "here"), (&place.next(), "restored")] {
            for part in at.parts() {
                std::fs::create_dir_all(part).unwrap();
                std::fs::write(part.join("x"), words).unwrap();
            }
        }
        std::fs::write(place.next().root.join(WHOLE), "before-restore-1").unwrap();
        place
    }

    /// Fails the renames with these numbers, counting from 0.
    fn failing(place: &Place, at: &[usize]) {
        let mut number = 0;
        let rename = |from: &Path, to: &Path| {
            number += 1;
            match at.contains(&(number - 1)) {
                true => Err(std::io::ErrorKind::PermissionDenied.into()),
                false => std::fs::rename(from, to),
            }
        };
        let done = place.swap_by(rename, |_| Ok(()));
        assert!(done.is_err());
    }

    #[test]
    fn the_mark_goes_only_if_every_step_back_worked() {
        let place = stopped("swap-back");
        failing(&place, &[3]);
        assert!(!place.next().root.join(WHOLE).exists());

        // The first step back fails too.
        let place = stopped("swap-stuck");
        failing(&place, &[4, 5]);
        assert!(place.next().root.join(WHOLE).exists());
        assert!(place.settle().unwrap());
        for part in place.parts() {
            assert_eq!(std::fs::read(part.join("x")).unwrap(), b"restored");
        }
        assert!(!place.next().root.exists());
    }

    #[test]
    fn the_mark_stays_if_an_earlier_run_moved_something() {
        let place = stopped("swap-again");
        failing(&place, &[4, 5]);
        failing(&place, &[0]);
        assert!(place.next().root.join(WHOLE).exists());
        assert!(place.settle().unwrap());
        for part in place.parts() {
            assert_eq!(std::fs::read(part.join("x")).unwrap(), b"restored");
        }
    }

    #[test]
    fn two_runs_that_fail_never_leave_a_mix() {
        // Which renames fail in one run: none, one, or one and then a step back. A step
        // back can only be one of those that follow the first failure.
        let mut runs = vec![Vec::new()];
        for first in 0..6 {
            runs.push(vec![first]);
            runs.extend((first + 1..=2 * first).map(|back| vec![first, back]));
        }
        for one in &runs {
            for two in &runs {
                let place = stopped("swap-every");
                for at in [one, two] {
                    if !place.unfinished() {
                        break;
                    }
                    let mut number = 0;
                    let rename = |from: &Path, to: &Path| {
                        number += 1;
                        match at.contains(&(number - 1)) {
                            true => Err(std::io::ErrorKind::PermissionDenied.into()),
                            false => std::fs::rename(from, to),
                        }
                    };
                    let _ = place.swap_by(rename, |_| Ok(()));
                }
                let marked = place.unfinished();
                place.settle().unwrap();
                let found = place
                    .parts()
                    .map(|p| std::fs::read(p.join("x")).unwrap_or_default());
                let all = |words: &str| found.iter().all(|f| f == words.as_bytes());
                // Without a mark nothing goes on, so what is here is all of one kind.
                assert!(
                    all("restored") || (!marked && all("here")),
                    "{one:?} {two:?} {found:?}"
                );
            }
        }
    }

    #[test]
    fn a_mark_that_is_gone_once_the_lock_is_held_is_nothing_to_go_on_with() {
        let place = stopped("swap-gone");
        std::fs::remove_file(place.next().root.join(WHOLE)).unwrap();
        assert!(!place.go_on().unwrap());
        for part in place.parts() {
            assert_eq!(std::fs::read(part.join("x")).unwrap(), b"here");
        }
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

    fn no_sync(_: &Path) -> Result<(), Error> {
        Err(ErrorKind::Io.into())
    }

    /// Everything was moved, and the folders could not be put on the disk.
    fn moved_but_unsynced(name: &str) -> Place {
        let place = stopped(name);
        let rename = |from: &Path, to: &Path| std::fs::rename(from, to);
        assert!(place.swap_by(rename, no_sync).is_err());
        place
    }

    #[test]
    fn all_three_folders_are_on_the_disk_before_the_mark_goes() {
        let place = stopped("swap-three");
        let rename = |from: &Path, to: &Path| std::fs::rename(from, to);
        let mut synced = Vec::new();
        let done = place.swap_by(rename, |folder| {
            assert!(place.next().root.join(WHOLE).exists());
            synced.push(folder.to_path_buf());
            Ok(())
        });
        assert!(done.unwrap());
        let old = place.root.join("before-restore-1");
        assert_eq!(synced, [place.root.clone(), old, place.next().root]);
    }

    #[test]
    fn folders_that_never_sync_do_not_keep_the_notes_shut() {
        let place = moved_but_unsynced("swap-never");
        assert!(!place.go_on_by(no_sync).unwrap());
        assert!(place.unfinished());
        // The notes are used, and the next start must leave them alone.
        std::fs::write(place.vault.join("x"), "written since").unwrap();
        assert!(!place.go_on_by(no_sync).unwrap());
        assert_eq!(
            std::fs::read(place.vault.join("x")).unwrap(),
            b"written since"
        );
        assert!(place.settle().unwrap());
        assert!(!place.unfinished() && !place.next().root.exists());
        assert_eq!(
            std::fs::read(place.vault.join("x")).unwrap(),
            b"written since"
        );
        let old = place.root.join("before-restore-1/vault/x");
        assert_eq!(std::fs::read(old).unwrap(), b"here");
    }

    #[test]
    fn no_restore_begins_while_one_is_still_marked() {
        let (found, secret) = backed("put-marked");
        let (backup, from) = found.backup();
        let own = found.unlock(&secret, 256 << 20).unwrap();
        let place = moved_but_unsynced("put-marked/notes");
        let refused = place.put_locked(backup, from, own, no_sync).unwrap_err();
        assert_eq!(refused.kind, ErrorKind::Io);
        assert!(place.unfinished());
        assert_eq!(std::fs::read(place.vault.join("x")).unwrap(), b"restored");
    }

    #[test]
    fn a_restore_that_stopped_since_is_ended_before_its_copy_is_removed() {
        let (found, secret) = backed("put-late");
        let (backup, from) = found.backup();
        let own = found.unlock(&secret, 256 << 20).unwrap();

        // Marked after it was looked for, and before the lock was held.
        let place = stopped("put-late/notes");
        let sync = |folder: &Path| RealDisk.sync_dir(folder);
        let restored = place.put_locked(backup, from, own, sync).unwrap();
        let ended = place.root.join("before-restore-1/vault/x");
        assert_eq!(std::fs::read(ended).unwrap(), b"here");
        let old = restored.old.unwrap();
        assert_eq!(std::fs::read(old.join("vault/x")).unwrap(), b"restored");
    }

    #[test]
    fn the_mark_stays_until_the_moves_are_on_the_disk() {
        let place = stopped("swap-unsynced");
        let rename = |from: &Path, to: &Path| std::fs::rename(from, to);
        let failed = place.swap_by(rename, |_| Err(ErrorKind::Io.into()));
        assert_eq!(failed.unwrap_err().kind, ErrorKind::Io);
        assert!(place.next().root.join(WHOLE).exists());
        assert!(place.settle().unwrap());
        for part in place.parts() {
            assert_eq!(std::fs::read(part.join("x")).unwrap(), b"restored");
        }
        assert!(!place.next().root.exists());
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

    /// As [`stopped`], with team vaults and jottings of which only some are in what was
    /// restored.
    fn stopped_with_some_left(name: &str) -> Place {
        let place = stopped(name);
        let next = place.next();
        let put = |path: PathBuf| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        };
        put(place.spaces.join("aaa/vault.hdr"));
        put(place.spaces.join("bbb/vault.hdr"));
        put(place.spaces.join("bbb").join(MAKING));
        put(place.spaces.join("ccc/vault.hdr2"));
        put(next.spaces.join("ccc/vault.hdr"));
        for jot in ["1.fni", "2.fni", "3.fni", "4.tmp"] {
            put(place.vault.join("inbox").join(jot));
        }
        put(next.vault.join("inbox/1.fni"));
        put(next.vault.join("inbox/bad/2.fni.1"));
        place
    }

    fn told_of_what_was_left(restored: &Restored) {
        assert_eq!(restored.old_left, ["aaa"]);
        assert_eq!(restored.jots_left, 1);
        let words = restored.words().1.unwrap();
        for part in [
            "原檔在 before-restore-1 的 spaces\\aaa",
            "請保留整個 before-restore-1，不要刪除",
            "有 1 則鎖定時記下的內容沒有帶過來",
        ] {
            assert!(words.contains(part), "{words}");
        }
    }

    #[test]
    fn a_mark_that_another_has_ended_before_the_lock_was_held_is_no_error() {
        let place = stopped("resumed-gone");
        std::fs::remove_file(place.next().root.join(WHOLE)).unwrap();
        assert_eq!(place.end_marked(no_sync).unwrap(), None);
        assert_eq!(std::fs::read(place.vault.join("x")).unwrap(), b"here");
    }

    #[test]
    fn many_things_left_behind_are_counted_and_the_advice_is_said_once() {
        let names = |letter: &str| (1..=5).map(|n| format!("{letter}{n}")).collect::<Vec<_>>();
        let gone = |name: String| Gone {
            shared: String::new(),
            left: Some(name),
        };
        let restored = Restored {
            old: Some(PathBuf::from("before-restore-1")),
            jots_left: 0,
            jots_unread: false,
            newer: names("n"),
            spaces_unread: true,
            before: None,
            resumed: false,
            missing: names("m").into_iter().map(gone).collect(),
            old_left: names("o"),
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

    #[test]
    fn a_restore_gone_on_with_names_a_folder_only_if_notes_are_in_it() {
        let place = stopped("resumed-none");
        for part in place.parts() {
            std::fs::remove_file(part.join("x")).unwrap();
        }
        std::fs::write(place.vault.join("vault.lock"), "").unwrap();
        assert_eq!(place.resume().unwrap().unwrap().old, None);

        // Spaces alone are moved aside too.
        let place = stopped("resumed-spaces");
        std::fs::remove_file(place.vault.join("x")).unwrap();
        let old = place.resume().unwrap().unwrap().old.unwrap();
        assert_eq!(std::fs::read(old.join("spaces/x")).unwrap(), b"here");
    }

    #[test]
    fn a_restore_gone_on_with_tells_what_did_not_come_along() {
        let place = stopped_with_some_left("resumed-half");
        failing(&place, &[4, 5]);
        told_of_what_was_left(&place.resume().unwrap().unwrap());
        assert_eq!(place.resume().unwrap(), None);

        let place = stopped_with_some_left("resumed-unsynced");
        let rename = |from: &Path, to: &Path| std::fs::rename(from, to);
        assert!(place.swap_by(rename, no_sync).is_err());
        told_of_what_was_left(&place.resume().unwrap().unwrap());

        let place = stopped("resumed-whole");
        failing(&place, &[4, 5]);
        assert_eq!(place.resume().unwrap().unwrap().words().1, None);

        let place = stopped("resumed-unread");
        std::fs::write(place.vault.join("inbox"), "not a folder").unwrap();
        failing(&place, &[4, 5]);
        let words = place.resume().unwrap().unwrap().words().1.unwrap();
        assert!(words.contains("鎖定時記下的內容讀不到"), "{words}");
        assert!(!words.contains("1 則"), "{words}");
    }

    #[test]
    fn a_restore_ends_an_earlier_one_and_still_tells_of_it() {
        let (found, secret) = backed("put-after");
        let place = stopped_with_some_left("put-after/notes");
        let place = Place::new(&place.root, 256 << 20);
        let rename = |from: &Path, to: &Path| std::fs::rename(from, to);
        assert!(place.swap_by(rename, no_sync).is_err());
        let restored = place.restore(&found, &secret).unwrap();
        let words = restored.words().1.unwrap();
        assert!(words.contains("before-restore-1 的 spaces\\aaa"), "{words}");
    }

    /// A place with a restore that stopped half way, and a backup of which the files
    /// are gone, so that restoring it fails after the password was found to be right.
    fn stopped_and_broken(name: &str) -> (Place, Found, Secret) {
        let (found, secret) = backed(name);
        let place = stopped_with_some_left(&format!("{name}/notes"));
        let place = Place::new(&place.root, 256 << 20);
        let rename = |from: &Path, to: &Path| std::fs::rename(from, to);
        assert!(place.swap_by(rename, no_sync).is_err());
        std::fs::remove_dir_all(found.backup().1.join("pool")).unwrap();
        (place, found, secret)
    }

    #[test]
    fn a_wrong_password_ends_no_earlier_restore() {
        let (place, found, _) = stopped_and_broken("put-wrong");
        let wrong = Secret::Password(Zeroizing::new("另一個夠長的主密碼 六五四三二一".into()));
        let refused = place.restore(&found, &wrong).unwrap_err();
        assert_eq!(refused.kind, ErrorKind::WrongSecretOrDamaged);
        assert_eq!(refused.ended, None);
        assert!(place.unfinished());
    }

    fn told_although_it_failed(refused: Unrestored) {
        let words = refused.ended.unwrap().unwrap();
        assert!(words.contains("before-restore-1 的 spaces\\aaa"), "{words}");
    }

    #[test]
    fn a_restore_that_fails_still_tells_of_the_one_it_ended() {
        let (place, found, secret) = stopped_and_broken("put-failed");
        told_although_it_failed(place.restore(&found, &secret).unwrap_err());
        assert!(!place.unfinished());

        // Also if it stopped after it was looked for.
        let (place, found, secret) = stopped_and_broken("put-failed-late");
        let (backup, from) = found.backup();
        let own = found.unlock(&secret, 256 << 20).unwrap();
        let sync = |folder: &Path| RealDisk.sync_dir(folder);
        told_although_it_failed(place.put_locked(backup, from, own, sync).unwrap_err());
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
        std::fs::write(root.join("spaces"), "x").unwrap();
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
