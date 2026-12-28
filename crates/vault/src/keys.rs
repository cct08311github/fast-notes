//! The master key, the keys derived from it and from passwords, and the slots
//! that wrap the master key (§3).

use argon2::{Algorithm, Argon2, Block, Params, Version};
use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{Tag, XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use sha2::Sha256;
use unicode_normalization::UnicodeNormalization;
use zeroize::{Zeroize, Zeroizing};

use crate::env::Rng;
use crate::{ErrorKind, Id, Result};

/// The fewest characters, after NFC, a master password may have.
pub const MIN_PASSWORD_CHARS: usize = 12;

/// The smallest and largest Argon2 memory, in KiB: 64 MiB and 1 GiB.
pub const MEMORY_KIB: (u32, u32) = (64 * 1024, 1024 * 1024);
/// The smallest and largest number of Argon2 passes.
pub const PASSES: (u32, u32) = (3, 16);

/// A 32-byte secret key that clears itself.
pub(crate) type Secret = Zeroizing<[u8; 32]>;

/// The master key of one vault. Its bytes leave the crate only by [`MasterKey::stored`],
/// for the key of a team's vault, which is kept as an object of the personal one.
pub struct MasterKey(pub(crate) Secret);

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MasterKey")
    }
}

impl MasterKey {
    pub(crate) fn random(rng: &mut impl Rng) -> Result<Self> {
        let mut key = Secret::default();
        rng.fill(&mut *key)?;
        Ok(MasterKey(key))
    }

    /// The bytes, to be kept in another vault and nowhere else.
    pub fn stored(&self) -> Zeroizing<[u8; 32]> {
        self.0.clone()
    }

    /// The key that was kept as [`MasterKey::stored`].
    pub fn from_stored(bytes: Zeroizing<[u8; 32]>) -> Self {
        MasterKey(bytes)
    }

    /// A chosen key, for tests and vectors only.
    #[cfg(feature = "test-hooks")]
    pub fn from_bytes_for_test(bytes: [u8; 32]) -> Self {
        MasterKey(Zeroizing::new(bytes))
    }

    /// The key bytes, for tests only.
    #[cfg(feature = "test-hooks")]
    pub fn bytes_for_test(&self) -> [u8; 32] {
        *self.0
    }
}

/// What a sub key is for. Each purpose and each thing has its own key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// The HMAC of the vault header; the id is the vault's.
    Header,
    /// The HMAC of a segment's file header; the id is the segment's.
    SegmentHeader,
    /// The records of a segment; the id is the segment's.
    Segment,
    /// The chunks of an attachment; the id is the attachment's.
    Attachment,
    /// The HMAC of a backup's list; the id is the personal vault's.
    Backup,
    /// The HMAC of the anti-rollback mark; the id is the vault's.
    Mark,
    /// The secret key of the quick notes taken while locked; the id is the vault's.
    Inbox,
}

impl Purpose {
    fn label(self) -> &'static str {
        match self {
            Purpose::Header => "header",
            Purpose::SegmentHeader => "segment-header",
            Purpose::Segment => "segment",
            Purpose::Attachment => "attachment",
            Purpose::Backup => "backup",
            Purpose::Mark => "anchor",
            Purpose::Inbox => "inbox",
        }
    }

    /// The HKDF `info` bytes: `fastnotes/v1/<purpose>/` and the id.
    pub fn info(self, id: &Id) -> Vec<u8> {
        let mut info = b"fastnotes/v1/".to_vec();
        info.extend_from_slice(self.label().as_bytes());
        info.push(b'/');
        info.extend_from_slice(id);
        info
    }
}

pub(crate) fn hkdf(input: &[u8], vault: &Id, info: &[u8]) -> Result<Secret> {
    let mut out = Secret::default();
    Hkdf::<Sha256>::new(Some(vault), input)
        .expand(info, &mut *out)
        .map_err(|_| ErrorKind::TooLarge)?;
    Ok(out)
}

pub(crate) fn sub_key(mk: &MasterKey, vault: &Id, purpose: Purpose, id: &Id) -> Result<Secret> {
    hkdf(&*mk.0, vault, &purpose.info(id))
}

/// A sub key's bytes, for tests and vectors only.
#[cfg(feature = "test-hooks")]
pub fn sub_key_for_test(mk: &MasterKey, vault: &Id, purpose: Purpose, id: &Id) -> Result<[u8; 32]> {
    sub_key(mk, vault, purpose, id).map(|k| *k)
}

/// A password in NFC, the only form that is ever hashed.
pub struct Password(Zeroizing<String>);

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password")
    }
}

impl Password {
    /// Normalises what was typed. No minimum: this is for opening.
    pub fn new(typed: &str) -> Self {
        // NFC at most triples the UTF-8 length; reserving it all at once
        // leaves no half-written copies behind.
        let mut text = Zeroizing::new(String::with_capacity(typed.len().saturating_mul(3)));
        text.extend(typed.nfc());
        Password(text)
    }

    /// For a new password: at least [`MIN_PASSWORD_CHARS`] characters after NFC.
    pub fn new_master(typed: &str) -> Result<Self> {
        let password = Password::new(typed);
        if password.chars() < MIN_PASSWORD_CHARS {
            return Err(ErrorKind::PasswordTooShort.into());
        }
        Ok(password)
    }

    pub(crate) fn same(&self, other: &Password) -> bool {
        *self.0 == *other.0
    }

    pub(crate) fn chars(&self) -> usize {
        self.0.chars().count()
    }

    /// The bytes that are hashed, for tests only.
    #[cfg(feature = "test-hooks")]
    pub fn bytes_for_test(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

/// Argon2id settings of a password slot. Parallelism is always 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Argon2Params {
    /// Memory in KiB.
    pub memory_kib: u32,
    /// Passes.
    pub passes: u32,
    /// Lanes; only 1 is accepted.
    pub lanes: u32,
}

impl Argon2Params {
    /// The smallest accepted settings.
    pub const MINIMUM: Self = Argon2Params {
        memory_kib: MEMORY_KIB.0,
        passes: PASSES.0,
        lanes: 1,
    };

    /// Settings that take about 0.7 seconds here: more memory first, and more
    /// passes once memory is at its limit.
    pub fn calibrated(physical_memory_bytes: u64) -> Result<Self> {
        let started = std::time::Instant::now();
        password_kek(
            &Password::new("calibration"),
            &[0; 16],
            Self::MINIMUM,
            physical_memory_bytes,
        )?;
        Ok(Self::scaled(
            started.elapsed().as_millis().max(1),
            physical_memory_bytes,
        ))
    }

    /// The settings to use where the smallest ones take so many milliseconds.
    fn scaled(least_ms: u128, physical_memory_bytes: u64) -> Self {
        const TARGET_MS: u128 = 700;
        const STEP_KIB: u128 = 8 * 1024;
        let least = u128::from(MEMORY_KIB.0);
        let largest = u128::from(MEMORY_KIB.1)
            .min(u128::from(physical_memory_bytes / 2 / 1024))
            .max(least);
        let least_ms = least_ms.max(1);
        let memory = (least * TARGET_MS / least_ms).clamp(least, largest) / STEP_KIB * STEP_KIB;
        let one_pass_ms = (least_ms * memory / least / u128::from(PASSES.0)).max(1);
        let passes = TARGET_MS / one_pass_ms;
        Argon2Params {
            memory_kib: u32::try_from(memory).unwrap_or(MEMORY_KIB.0),
            passes: u32::try_from(passes)
                .unwrap_or(PASSES.1)
                .clamp(PASSES.0, PASSES.1),
            lanes: 1,
        }
    }

    /// Refuses anything outside 64 MiB to min(1 GiB, half of physical memory),
    /// 3 to 16 passes and one lane. Nothing is allocated before this passes.
    pub fn check(&self, physical_memory_bytes: u64) -> Result<()> {
        let half_kib = physical_memory_bytes / 2 / 1024;
        let largest = u64::from(MEMORY_KIB.1).min(half_kib);
        let memory = u64::from(self.memory_kib);
        if memory < u64::from(MEMORY_KIB.0)
            || memory > largest
            || !(PASSES.0..=PASSES.1).contains(&self.passes)
            || self.lanes != 1
        {
            return Err(ErrorKind::ParamsOutOfRange.into());
        }
        Ok(())
    }
}

/// The key that wraps the master key in the password slot.
pub(crate) fn password_kek(
    password: &Password,
    salt: &[u8; 16],
    params: Argon2Params,
    physical_memory_bytes: u64,
) -> Result<Secret> {
    params.check(physical_memory_bytes)?;
    let settings = Params::new(params.memory_kib, params.passes, params.lanes, Some(32))
        .map_err(|_| ErrorKind::ParamsOutOfRange)?;
    let count = settings.block_count();
    let mut blocks: Vec<Block> = Vec::new();
    blocks
        .try_reserve_exact(count)
        .map_err(|_| ErrorKind::OutOfMemory)?;
    blocks.resize(count, Block::default());
    let mut out = Secret::default();
    let done = Argon2::new(Algorithm::Argon2id, Version::V0x13, settings)
        .hash_password_into_with_memory(password.0.as_bytes(), salt, &mut *out, &mut blocks);
    for block in &mut blocks {
        block.zeroize();
    }
    done.map_err(|_| ErrorKind::ParamsOutOfRange)?;
    Ok(out)
}

/// The master key encrypted under a key-encryption key: ciphertext and tag.
pub(crate) fn wrap(kek: &Secret, nonce: &[u8; 24], aad: &[u8], mk: &MasterKey) -> Result<[u8; 48]> {
    let mut body = Secret::new(*mk.0);
    let tag = XChaCha20Poly1305::new((&**kek).into())
        .encrypt_in_place_detached(XNonce::from_slice(nonce), aad, &mut *body)
        .map_err(|_| ErrorKind::TooLarge)?;
    let mut out = [0u8; 48];
    let (head, tail) = out.split_at_mut(32);
    head.copy_from_slice(&*body);
    tail.copy_from_slice(&tag);
    Ok(out)
}

pub(crate) fn unwrap(
    kek: &Secret,
    nonce: &[u8; 24],
    aad: &[u8],
    wrapped: &[u8; 48],
) -> Result<MasterKey> {
    let (body, tag) = wrapped.split_at(32);
    let mut key = Secret::default();
    key.copy_from_slice(body);
    XChaCha20Poly1305::new((&**kek).into())
        .decrypt_in_place_detached(
            XNonce::from_slice(nonce),
            aad,
            &mut *key,
            Tag::from_slice(tag),
        )
        .map_err(|_| ErrorKind::WrongSecretOrDamaged)?;
    Ok(MasterKey(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibration_stays_within_what_is_accepted() {
        const GIB: u64 = 1 << 30;
        for memory in [GIB / 4, GIB, 4 * GIB, 32 * GIB] {
            for ms in [0, 1, 30, 120, 700, 60_000] {
                let params = Argon2Params::scaled(ms, memory);
                assert!(
                    params.check(memory).is_ok(),
                    "{ms} ms, {memory}: {params:?}"
                );
            }
        }
        let slow = Argon2Params::scaled(5_000, 32 * GIB);
        assert_eq!(slow, Argon2Params::MINIMUM);
        // A quarter of a second for the least: about three times the memory.
        let usual = Argon2Params::scaled(250, 32 * GIB);
        assert_eq!((usual.memory_kib / 1024, usual.passes), (176, 3));
    }
}
