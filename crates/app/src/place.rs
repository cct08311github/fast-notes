//! Where the vault is on this computer, and making and unlocking it. These take
//! about a second, so call them off the window's thread.

use std::path::{Path, PathBuf};

use fastnotes_core::id::Id;
use fastnotes_note::library::Library;
use fastnotes_vault::env::{Clock, SystemClock, SystemRng};
use fastnotes_vault::header::{new_personal, open_with_password, open_with_recovery};
use fastnotes_vault::keys::Argon2Params;
use fastnotes_vault::open::{create, Layout};
use fastnotes_vault::real_disk::{Lock, RealDisk};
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

/// What unlocks the vault.
pub enum Secret {
    /// The master password.
    Password(Zeroizing<String>),
    /// The recovery key as typed.
    Recovery(Zeroizing<String>),
}

/// An unlocked vault, held for this program alone.
pub struct Unlocked {
    /// The notes.
    pub library: Library<RealDisk>,
    /// Lets the next program in when dropped, so it is kept as long as the notes.
    pub lock: Lock,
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
    pub fn create(&self, password: &str) -> Result<(Unlocked, Zeroizing<String>), Error> {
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
        let library = Library::open(RealDisk, layout, unlocked, Id(vault))?;
        Ok((Unlocked { library, lock }, recovery.text()))
    }

    /// Unlocks the vault and reads every note.
    pub fn unlock(&self, secret: &Secret) -> Result<Unlocked, Error> {
        let lock = RealDisk.lock(&self.vault.join("vault.lock"))?;
        let layout = Layout::find(&mut RealDisk, &self.vault, &self.anchors)?;
        let unlocked = match secret {
            Secret::Password(password) => {
                open_with_password(&mut RealDisk, &layout.header, password, self.memory)
            }
            Secret::Recovery(key) => {
                open_with_recovery(&mut RealDisk, &layout.header, &RecoveryKey::parse(key)?)
            }
        }?;
        let me = Id(unlocked.header.vault());
        let library = Library::open(RealDisk, layout, unlocked, me)?;
        Ok(Unlocked { library, lock })
    }
}

fn is_empty_dir(path: &Path) -> bool {
    std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}
