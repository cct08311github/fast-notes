//! The recovery key: 160 random bits shown as eight groups of Base32, and a
//! ninth group that catches typing mistakes (§3).

use zeroize::{Zeroize, Zeroizing};

use crate::env::Rng;
use crate::keys::{hkdf, Secret};
use crate::{Error, ErrorKind, Id, Result};

/// RFC 4648 Base32.
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
const CHECK_LABEL: &[u8] = b"fastnotes/v1/recovery-check";
const INFO: &[u8] = b"fastnotes/v1/recovery";
/// Nine groups of four and eight hyphens.
const TEXT_LEN: usize = 44;

/// The recovery key of a vault. Clears itself; prints only its name.
pub struct RecoveryKey(Zeroizing<[u8; 20]>);

impl std::fmt::Debug for RecoveryKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RecoveryKey")
    }
}

/// The first 20 bits of the BLAKE3 check hash, as the top of a `u32`.
fn check_bits(secret: &[u8; 20]) -> u32 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(CHECK_LABEL);
    hasher.update(secret);
    let mut hash = *hasher.finalize().as_bytes();
    hasher.zeroize();
    let bits = u32::from_be_bytes([hash[0], hash[1], hash[2], 0]) >> 12;
    hash.zeroize();
    bits
}

impl RecoveryKey {
    pub(crate) fn random(rng: &mut impl Rng) -> Result<Self> {
        let mut secret = Zeroizing::new([0u8; 20]);
        rng.fill(&mut *secret)?;
        Ok(RecoveryKey(secret))
    }

    /// The text to write down: `XXXX-XXXX-…`, nine groups.
    pub fn text(&self) -> Zeroizing<String> {
        let mut symbols = Zeroizing::new(Vec::with_capacity(36));
        let mut buffer = 0u32;
        let mut bits = 0u32;
        for byte in self.0.iter() {
            buffer = ((buffer << 8) | u32::from(*byte)) & 0xFFFF;
            bits += 8;
            while bits >= 5 {
                bits -= 5;
                symbols.push((buffer >> bits) & 31);
            }
        }
        let check = check_bits(&self.0);
        for shift in [15, 10, 5, 0] {
            symbols.push((check >> shift) & 31);
        }
        let mut text = Zeroizing::new(String::with_capacity(TEXT_LEN));
        for (i, value) in symbols.iter().enumerate() {
            if i > 0 && i % 4 == 0 {
                text.push('-');
            }
            if let Some(c) = ALPHABET.get(*value as usize) {
                text.push(char::from(*c));
            }
        }
        text
    }

    /// Reads exactly the form [`RecoveryKey::text`] writes. The format
    /// document allows no other spelling.
    pub fn parse(text: &str) -> Result<Self> {
        let bad = || Error::new(ErrorKind::BadRecoveryKey);
        if text.len() != TEXT_LEN {
            return Err(bad());
        }
        let mut secret = Zeroizing::new([0u8; 20]);
        let mut out = secret.iter_mut();
        let (mut buffer, mut bits, mut symbols, mut check) = (0u32, 0u32, 0u32, 0u32);
        for (i, c) in text.bytes().enumerate() {
            if i % 5 == 4 {
                if c != b'-' {
                    return Err(bad());
                }
                continue;
            }
            let value = ALPHABET.iter().position(|a| *a == c).ok_or_else(bad)? as u32;
            if symbols < 32 {
                buffer = ((buffer << 5) | value) & 0xFFFF;
                bits += 5;
                if bits >= 8 {
                    bits -= 8;
                    *out.next().ok_or_else(bad)? = (buffer >> bits) as u8;
                }
            } else {
                check = (check << 5) | value;
            }
            symbols += 1;
        }
        if check != check_bits(&secret) {
            return Err(bad());
        }
        Ok(RecoveryKey(secret))
    }

    pub(crate) fn kek(&self, vault: &Id) -> Result<Secret> {
        hkdf(&*self.0, vault, INFO)
    }
}
