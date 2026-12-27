//! The master key under a short password, for a vault that is unlocked often while the
//! program runs (§3). It is kept in memory only, so there is nothing to parse carefully:
//! whoever keeps it hides the bytes from other programs as well.

use zeroize::Zeroizing;

use crate::env::Rng;
use crate::header::Unlocked;
use crate::keys::{self, Argon2Params, MasterKey, Password, Secret};
use crate::{ErrorKind, Id, Result};

/// The fewest characters, after NFC, a short password may have.
pub const MIN_SHORT_CHARS: usize = 6;
/// How many bytes there are, a multiple of what Windows encrypts in memory at once.
pub const LEN: usize = 96;

/// The wrapped key: memory and passes of Argon2, salt, nonce, and ciphertext with tag.
#[derive(Clone)]
pub struct Quick(Zeroizing<[u8; LEN]>);

fn aad(vault: &Id) -> Vec<u8> {
    let mut aad = b"fastnotes/v1/quick/".to_vec();
    aad.extend_from_slice(vault);
    aad
}

impl Quick {
    /// Wraps the key of an open vault, with the settings of its password slot.
    pub fn new(
        unlocked: &Unlocked,
        short: &str,
        physical_memory: u64,
        rng: &mut impl Rng,
    ) -> Result<Self> {
        let password = Password::new(short);
        if password.chars() < MIN_SHORT_CHARS {
            return Err(ErrorKind::PasswordTooShort.into());
        }
        let params = unlocked.header.password_params();
        let params = params.unwrap_or(Argon2Params::MINIMUM);
        let (mut salt, mut nonce) = ([0u8; 16], [0u8; 24]);
        rng.fill(&mut salt)?;
        rng.fill(&mut nonce)?;
        let kek = keys::password_kek(&password, &salt, params, physical_memory)?;
        let aad = aad(&unlocked.header.vault());
        let wrapped = keys::wrap(&kek, &nonce, &aad, &unlocked.key)?;
        let mut bytes = Zeroizing::new([0u8; LEN]);
        let parts: [&[u8]; 5] = [
            &params.memory_kib.to_le_bytes(),
            &params.passes.to_le_bytes(),
            &salt,
            &nonce,
            &wrapped,
        ];
        let from = parts.iter().flat_map(|part| part.iter());
        bytes
            .iter_mut()
            .zip(from)
            .for_each(|(to, from)| *to = *from);
        Ok(Quick(bytes))
    }

    /// The bytes, to be encrypted in place while they are not needed.
    pub fn bytes(&mut self) -> &mut [u8; LEN] {
        &mut self.0
    }

    fn part<const N: usize>(&self, at: usize) -> Result<&[u8; N]> {
        let rest = self.0.get(at..).and_then(|rest| rest.first_chunk());
        Ok(rest.ok_or(ErrorKind::Damaged)?)
    }

    /// The salt and the settings of the derivation.
    pub(crate) fn setting(&self) -> Result<([u8; 16], Argon2Params)> {
        let params = Argon2Params {
            memory_kib: u32::from_le_bytes(*self.part(0)?),
            passes: u32::from_le_bytes(*self.part(4)?),
            lanes: 1,
        };
        Ok((*self.part(8)?, params))
    }

    /// What the short password makes of it; this takes a while.
    pub(crate) fn kek(&self, short: &str, physical_memory: u64) -> Result<Secret> {
        let (salt, params) = self.setting()?;
        let password = Password::new(short);
        keys::password_kek(&password, &salt, params, physical_memory)
    }

    /// The master key of this vault.
    pub(crate) fn open(&self, kek: &Secret, vault: &Id) -> Result<MasterKey> {
        keys::unwrap(kek, self.part(24)?, &aad(vault), self.part(48)?)
    }
}
