//! Where the vault is on this computer, and making and unlocking it. These take
//! about a second, so call them off the window's thread.

use std::path::{Path, PathBuf};

use fastnotes_core::id::Id;
use fastnotes_note::library::Library;
use fastnotes_note::Personal;
use fastnotes_vault::disk::Disk;
use fastnotes_vault::env::{Clock, SystemClock, SystemRng};
use fastnotes_vault::header::{
    check_password, check_recovery, new_personal, open_with_password, open_with_recovery, Header,
    HeaderPaths,
};
use fastnotes_vault::keys::Argon2Params;
use fastnotes_vault::open::{self, create, Layout};
use fastnotes_vault::real_disk::RealDisk;
use fastnotes_vault::recovery::RecoveryKey;
use fastnotes_vault::{Error, ErrorKind};
use zeroize::Zeroizing;

/// The folders of the program.
#[derive(Clone, Debug)]
pub struct Place {
    vault: PathBuf,
    anchors: PathBuf,
    /// Bytes of memory of this computer.
    memory: u64,
}

/// The notes of this computer, held for this program alone.
pub type Notes = Library<RealDisk>;

/// What unlocks the vault.
pub enum Secret {
    /// The master password.
    Password(Zeroizing<String>),
    /// The recovery key as typed.
    Recovery(Zeroizing<String>),
}

impl Place {
    /// The vault below this folder, such as `%LOCALAPPDATA%\FastNotes`.
    pub fn new(root: &Path, memory: u64) -> Self {
        Place {
            vault: root.join("vault"),
            anchors: root.join("anchors"),
            memory,
        }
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
            Err(_) => Err(ErrorKind::Io.into()),
        }
    }

    /// Makes a new vault. The recovery key is given out this once.
    pub fn create(&self, password: &str) -> Result<(Notes, Zeroizing<String>), Error> {
        std::fs::create_dir_all(&self.vault).map_err(|_| Error::new(ErrorKind::Io))?;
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
        Ok((library, recovery.text()))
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
        Library::open(RealDisk, lock, layout, unlocked, Personal::new(me))
    }
}

fn is_empty_dir(path: &Path) -> bool {
    std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}
