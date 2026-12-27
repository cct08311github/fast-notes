//! Where the vault is on this computer, and making and unlocking it. These take
//! about a second, so call them off the window's thread.

use std::path::{Path, PathBuf};

use fastnotes_core::id::Id;
use fastnotes_note::library::{new_id, Library, SaveError};
use fastnotes_note::{Personal, Shared, Space, Team};
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, Rng, SystemClock, SystemRng};
use fastnotes_vault::header::{
    check_password, check_recovery, new_personal, new_team, open_team, open_with_password,
    open_with_recovery, Header, HeaderPaths,
};
use fastnotes_vault::keys::{Argon2Params, MasterKey};
use fastnotes_vault::open::{self, create, Layout};
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::recovery::RecoveryKey;
use fastnotes_vault::{Error, ErrorKind};
use zeroize::Zeroizing;

use crate::desk::{explain_store, Desk};
use crate::vaults::Vaults;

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

/// The folders of the program.
#[derive(Clone, Debug)]
pub struct Place {
    vault: PathBuf,
    /// One folder for each team space, named like its vault.
    spaces: PathBuf,
    anchors: PathBuf,
    /// Word files of the user to export into.
    templates: PathBuf,
    /// Bytes of memory of this computer.
    memory: u64,
}

/// The notes of this computer, held for this program alone.
pub type Notes = Vaults<RealDisk>;

/// What unlocks the vault.
pub enum Secret {
    /// The master password.
    Password(Zeroizing<String>),
    /// The recovery key as typed.
    Recovery(Zeroizing<String>),
}

#[track_caller]
fn failed(error: std::io::Error) -> Error {
    fast_log::error("Place", &error);
    ErrorKind::Io.into()
}

impl Place {
    /// The vault below this folder, such as `%LOCALAPPDATA%\FastNotes`.
    pub fn new(root: &Path, memory: u64) -> Self {
        Place {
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

    /// Makes a new vault. The recovery key is given out this once.
    pub fn create(&self, password: &str) -> Result<(Notes, Zeroizing<String>), Error> {
        std::fs::create_dir_all(&self.vault).map_err(|e| failed(e))?;
        let lock = RealDisk.lock(&self.vault.join("vault.lock"))?;
        if !self.is_empty()? {
            return Err(ErrorKind::Exists.into());
        }
        let params = Argon2Params::calibrated(self.memory)?;
        let (unlocked, recovery) = new_personal(password, params, self.memory, &mut SystemRng)?;
        let vault = unlocked.header.vault();
        let layout = Layout::new(&self.vault, &self.anchors, &vault);
        let now = SystemClock.now_ms();
        create(&mut RealDisk, &layout, &unlocked, now, &mut SystemRng)?;
        let library = Library::open(RealDisk, lock, layout, unlocked, Personal::new(Id(vault)))?;
        Ok((Vaults::alone(library), recovery.text()))
    }

    /// Whether a secret opens a vault that is still open, with the header it was opened
    /// with.
    pub fn check(&self, header: &Header, secret: &Secret) -> Result<(), Error> {
        match secret {
            Secret::Password(password) => check_password(header, password, self.memory),
            Secret::Recovery(key) => check_recovery(header, &RecoveryKey::parse(key)?),
        }
    }

    /// Unlocks the vault and reads every note.
    pub fn unlock(&self, secret: &Secret) -> Result<Notes, Error> {
        let lock = RealDisk.lock(&self.vault.join("vault.lock"))?;
        let open = |disk: &mut RealDisk, paths: &HeaderPaths| match secret {
            Secret::Password(password) => open_with_password(disk, paths, password, self.memory),
            Secret::Recovery(key) => open_with_recovery(disk, paths, &RecoveryKey::parse(key)?),
        };
        let (layout, unlocked) = open::unlock(&mut RealDisk, &self.vault, &self.anchors, open)?;
        let me = Id(unlocked.header.vault());
        let mine = Library::open(RealDisk, lock, layout, unlocked, Personal::new(me))?;
        let mut vaults = Vaults::alone(mine);
        let known: Vec<Space> = vaults.mine.spaces().cloned().collect();
        // One that does not open keeps nobody from the personal notes.
        let mut said = Vec::new();
        let ready = || known.iter().filter(|space| !space.waits());
        let replaced = |space: &&Space| {
            let mut others = ready().filter_map(|other| other.shared.as_ref());
            others.any(|other| other.instead == Some(space.vault))
        };
        for space in ready().filter(|space| !replaced(space)) {
            match self.open_space(space) {
                Ok(team) if vaults.team.is_none() => {
                    vaults.team = Some(team);
                    if vaults.open_exchange().is_err() {
                        said.push("團隊空間的同步紀錄有問題，目前只能閱讀".into());
                    }
                }
                Ok(_) => said.push("還有另一個團隊空間，沒有顯示，檔案都保留著".into()),
                Err(error) => {
                    let why = explain_store(error.kind);
                    let why = why.trim_end_matches('。');
                    said.push(format!("團隊空間無法開啟：{why}"));
                }
            }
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
        Library::open(RealDisk, lock, layout, unlocked, shelf)
    }

    /// Whether there is a vault below the spaces that no key was kept for.
    fn unknown_space(&self, known: &[Space]) -> bool {
        let Ok(folders) = std::fs::read_dir(&self.spaces) else {
            return false;
        };
        let known: Vec<String> = known.iter().map(|space| folder(&space.vault)).collect();
        folders.flatten().any(|found| {
            let name = found.file_name();
            let kept = known.iter().any(|folder| name == folder.as_str());
            // Making it may have stopped before there was anything in it.
            !kept && found.path().join("vault.hdr").exists()
        })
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
        // One that does not open today still is the space of this user.
        let instead = shared.as_ref().and_then(|shared| shared.instead);
        if mine.spaces().any(|space| Some(space.vault) != instead) {
            return Err(Error::new(ErrorKind::Exists).into());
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
        let now = SystemClock.now_ms();
        create(&mut RealDisk, &layout, &unlocked, now, &mut SystemRng)?;
        mine.keep_space(space.clone(), &SystemClock, &mut SystemRng)?;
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
        Ok(())
    }
}

fn folder(vault: &[u8; 16]) -> String {
    Id(*vault).to_string()
}

fn is_empty_dir(path: &Path) -> bool {
    std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}
