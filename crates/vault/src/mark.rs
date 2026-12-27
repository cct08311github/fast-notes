//! The anti-rollback mark kept outside the vault: how far the vault had got
//! when this computer last saw it (§5, §15.5).

use std::path::Path;

use hmac::{Hmac, Mac};
use sha2::Sha256;

use crate::disk::Disk;
use crate::keys::{sub_key, MasterKey, Purpose};
use crate::segment::Chain;
use crate::{Error, ErrorKind, Id, Result, FORMAT_VERSION};

const MAGIC: &[u8; 4] = b"FNAM";
const BODY: usize = 70;
/// The length of the file.
pub const MARK_LEN: usize = BODY + 32;

/// How far a vault had got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    /// The header generation.
    pub header_generation: u64,
    /// The last transaction.
    pub transaction: u64,
    /// The chain value there.
    pub chain: Chain,
}

/// What the mark on disk says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stored {
    /// There is none.
    Missing,
    /// It is damaged, or not made with this vault's key.
    Unusable,
    /// It holds.
    Known(Mark),
}

fn mac(mk: &MasterKey, vault: &Id, body: &[u8]) -> Result<Hmac<Sha256>> {
    let key = sub_key(mk, vault, Purpose::Mark, vault)?;
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(&*key).map_err(|_| Error::new(ErrorKind::Damaged))?;
    mac.update(body);
    Ok(mac)
}

impl Mark {
    fn to_bytes(self, mk: &MasterKey, vault: &Id) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(MARK_LEN);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(vault);
        out.extend_from_slice(&self.header_generation.to_le_bytes());
        out.extend_from_slice(&self.transaction.to_le_bytes());
        out.extend_from_slice(&self.chain);
        let tag = mac(mk, vault, &out)?.finalize().into_bytes();
        out.extend_from_slice(&tag);
        Ok(out)
    }

    fn parse(bytes: &[u8], mk: &MasterKey, vault: &Id) -> Option<Mark> {
        let (body, tag) = bytes.split_at_checked(BODY)?;
        mac(mk, vault, body).ok()?.verify_slice(tag).ok()?;
        let rest = body.strip_prefix(MAGIC.as_slice())?;
        let rest = rest.strip_prefix(FORMAT_VERSION.to_le_bytes().as_slice())?;
        let rest = rest.strip_prefix(vault.as_slice())?;
        let (generation, rest) = rest.split_first_chunk::<8>()?;
        let (transaction, chain) = rest.split_first_chunk::<8>()?;
        Some(Mark {
            header_generation: u64::from_le_bytes(*generation),
            transaction: u64::from_le_bytes(*transaction),
            chain: chain.try_into().ok()?,
        })
    }

    /// Reads the mark. Only a failing disk is an error.
    pub fn read<D: Disk>(disk: &mut D, path: &Path, mk: &MasterKey, vault: &Id) -> Result<Stored> {
        let file = match disk.open_to_read(path) {
            Ok(file) => file,
            Err(e) if e.kind == ErrorKind::NotFound => return Ok(Stored::Missing),
            Err(e) => return Err(e),
        };
        let mut bytes = [0u8; MARK_LEN + 1];
        let n = disk.read_at(&file, 0, &mut bytes)?;
        Ok(
            match Mark::parse(bytes.get(..n).unwrap_or_default(), mk, vault) {
                Some(mark) => Stored::Known(mark),
                None => Stored::Unusable,
            },
        )
    }

    /// Replaces the mark: a new file next to it, synced, then renamed.
    pub fn write<D: Disk>(
        self,
        disk: &mut D,
        path: &Path,
        mk: &MasterKey,
        vault: &Id,
    ) -> Result<()> {
        let new = path.with_extension("new");
        match disk.remove(&new) {
            Ok(()) => {}
            Err(e) if e.kind == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let file = disk.create_new(&new)?;
        disk.write_at(&file, 0, &self.to_bytes(mk, vault)?)?;
        disk.sync_file(&file)?;
        drop(file);
        disk.rename(&new, path)?;
        disk.sync_dir(path.parent().unwrap_or(Path::new(".")))
    }
}
