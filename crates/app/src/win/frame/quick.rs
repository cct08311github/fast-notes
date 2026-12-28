//! What the notes are unlocked with again while the program runs: the key under a short
//! password, encrypted once more by Windows for this process alone.

use fastnotes_vault::quick::{Quick, LEN};
use windows::Win32::Security::Cryptography::{
    CryptProtectMemory, CryptUnprotectMemory, CRYPTPROTECTMEMORY_SAME_PROCESS,
};

/// How often a short password may be wrong.
const TRIES: u8 = 5;

/// The key, which can be tried a few times.
pub struct Held {
    hidden: Quick,
    left: u8,
}

impl Held {
    /// Hides the key, if Windows can.
    pub fn new(mut quick: Quick) -> Option<Held> {
        let bytes = quick.bytes().as_mut_ptr().cast();
        // SAFETY: the array has that length, which is a multiple of 16.
        unsafe { CryptProtectMemory(bytes, LEN as u32, CRYPTPROTECTMEMORY_SAME_PROCESS) }
            .inspect_err(|error| fast_log::error("Quick", error.code().0))
            .ok()?;
        Some(Held {
            hidden: quick,
            left: TRIES,
        })
    }

    /// The key as it was, for one try.
    pub fn key(&self) -> Option<Quick> {
        let mut quick = self.hidden.clone();
        let bytes = quick.bytes().as_mut_ptr().cast();
        // SAFETY: as above, and it was encrypted with the same setting.
        unsafe { CryptUnprotectMemory(bytes, LEN as u32, CRYPTPROTECTMEMORY_SAME_PROCESS) }
            .inspect_err(|error| fast_log::error("Quick", error.code().0))
            .ok()?;
        Some(quick)
    }

    /// A try failed: how many are left.
    pub fn missed(&mut self) -> u8 {
        self.left = self.left.saturating_sub(1);
        self.left
    }

    /// The right one was typed.
    pub fn right(&mut self) {
        self.left = TRIES;
    }
}
