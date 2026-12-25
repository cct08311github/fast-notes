//! Numbers and pieces of a fixed length at the start of a file.

use fastnotes_core::id::Id;
use fastnotes_note::Damaged;

/// Reads from the front.
pub(crate) struct Head<'a>(pub &'a [u8]);

impl<'a> Head<'a> {
    pub fn take(&mut self, len: usize) -> Result<&'a [u8], Damaged> {
        let (taken, rest) = self.0.split_at_checked(len).ok_or(Damaged)?;
        self.0 = rest;
        Ok(taken)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], Damaged> {
        self.take(N)?.try_into().map_err(|_| Damaged)
    }

    pub fn id(&mut self) -> Result<Id, Damaged> {
        self.array().map(Id)
    }

    pub fn u16(&mut self) -> Result<u16, Damaged> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Result<u32, Damaged> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Result<u64, Damaged> {
        self.array().map(u64::from_le_bytes)
    }
}

/// Bytes of a length that has to be this.
pub(crate) fn exactly<const N: usize>(bytes: &[u8]) -> Result<[u8; N], Damaged> {
    bytes.try_into().map_err(|_| Damaged)
}
