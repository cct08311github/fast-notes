//! Sealing for a public key, so that whoever seals something cannot open it again.

use crypto_box::aead::rand_core::{CryptoRng, Error as RandError, RngCore};
use crypto_box::{PublicKey, SecretKey};
use zeroize::Zeroizing;

use crate::env::Rng;
use crate::{ErrorKind, Result};

/// What sealing adds: a public key and a tag.
pub const SEAL: usize = 48;

/// The public key of a secret one.
pub fn public(secret: &[u8; 32]) -> [u8; 32] {
    SecretKey::from_bytes(*secret).public_key().to_bytes()
}

/// Something that only the owner of this public key can open.
pub fn seal(to: &[u8; 32], plain: &[u8], rng: &mut impl Rng) -> Result<Vec<u8>> {
    // The library cannot be told that there are no random bytes, so they come first.
    let mut random = Given(Zeroizing::new([0; 32]));
    rng.fill(&mut *random.0)?;
    let sealed = PublicKey::from_bytes(*to).seal(&mut random, plain);
    sealed.map_err(|_| ErrorKind::TooLarge.into())
}

/// What was sealed for the public key of this one.
pub fn unseal(secret: &[u8; 32], sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let opened = SecretKey::from_bytes(*secret).unseal(sealed);
    opened
        .map(Zeroizing::new)
        .map_err(|_| ErrorKind::Damaged.into())
}

/// Gives the 32 bytes that sealing needs, once.
struct Given(Zeroizing<[u8; 32]>);

impl CryptoRng for Given {}

impl RngCore for Given {
    fn next_u32(&mut self) -> u32 {
        let mut bytes = [0; 4];
        self.fill_bytes(&mut bytes);
        u32::from_le_bytes(bytes)
    }

    fn next_u64(&mut self) -> u64 {
        let mut bytes = [0; 8];
        self.fill_bytes(&mut bytes);
        u64::from_le_bytes(bytes)
    }

    fn fill_bytes(&mut self, out: &mut [u8]) {
        debug_assert_eq!(out.len(), 32, "the library asks for one key");
        // More than there are would repeat, so they are drawn out by hashing.
        let mut hash = blake3::Hasher::new();
        hash.update(&*self.0);
        let mut stream = hash.finalize_xof();
        stream.fill(out);
        stream.fill(&mut *self.0);
    }

    fn try_fill_bytes(&mut self, out: &mut [u8]) -> std::result::Result<(), RandError> {
        self.fill_bytes(out);
        Ok(())
    }
}
