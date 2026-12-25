//! The small part of CBOR (RFC 8949) that objects use: unsigned numbers, byte
//! and text strings, arrays, maps, false, true and null, lengths always given.
//! The reader accepts only the shortest form of a number.

use crate::Damaged;

const UINT: u8 = 0;
const BYTES: u8 = 2;
const TEXT: u8 = 3;
const ARRAY: u8 = 4;
const MAP: u8 = 5;
const FALSE: u8 = 0xF4;
const TRUE: u8 = 0xF5;
const NULL: u8 = 0xF6;

/// Writes onto the end of a buffer.
pub struct Out<'a>(pub &'a mut Vec<u8>);

impl Out<'_> {
    fn head(&mut self, major: u8, n: u64) {
        let major = major << 5;
        let bytes = n.to_be_bytes();
        let (extra, short): (u8, usize) = match n {
            0..=23 => {
                self.0.push(major | n as u8);
                return;
            }
            24..=0xFF => (24, 1),
            0x100..=0xFFFF => (25, 2),
            0x1_0000..=0xFFFF_FFFF => (26, 4),
            _ => (27, 8),
        };
        self.0.push(major | extra);
        self.0
            .extend_from_slice(bytes.get(8 - short..).unwrap_or_default());
    }

    /// A number.
    pub fn uint(&mut self, n: u64) {
        self.head(UINT, n);
    }

    /// Bytes.
    pub fn bytes(&mut self, bytes: &[u8]) {
        self.head(BYTES, bytes.len() as u64);
        self.0.extend_from_slice(bytes);
    }

    /// Text.
    pub fn text(&mut self, text: &str) {
        self.head(TEXT, text.len() as u64);
        self.0.extend_from_slice(text.as_bytes());
    }

    /// The head of an array of so many items.
    pub fn array(&mut self, len: usize) {
        self.head(ARRAY, len as u64);
    }

    /// The head of a map of so many pairs.
    pub fn map(&mut self, len: usize) {
        self.head(MAP, len as u64);
    }

    /// Yes or no.
    pub fn bool(&mut self, value: bool) {
        self.0.push(if value { TRUE } else { FALSE });
    }

    /// Nothing.
    pub fn null(&mut self) {
        self.0.push(NULL);
    }

    /// The value, or null.
    pub fn option<T>(&mut self, value: Option<T>, write: impl FnOnce(&mut Self, T)) {
        match value {
            Some(value) => write(self, value),
            None => self.null(),
        }
    }
}

/// Reads from the front.
pub struct In<'a>(pub &'a [u8]);

impl<'a> In<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Damaged> {
        let (head, rest) = self.0.split_at_checked(n).ok_or(Damaged)?;
        self.0 = rest;
        Ok(head)
    }

    /// Expects this key of a map and gives what is after it.
    pub fn key(&mut self, expected: u64) -> Result<&mut Self, Damaged> {
        match self.uint()? == expected {
            true => Ok(self),
            false => Err(Damaged),
        }
    }

    fn head(&mut self, major: u8) -> Result<u64, Damaged> {
        let first = *self.take(1)?.first().ok_or(Damaged)?;
        if first >> 5 != major {
            return Err(Damaged);
        }
        let (size, least) = match first & 31 {
            n @ 0..=23 => return Ok(u64::from(n)),
            24 => (1, 24),
            25 => (2, 0x100),
            26 => (4, 0x1_0000),
            27 => (8, 0x1_0000_0000),
            _ => return Err(Damaged),
        };
        let n = self
            .take(size)?
            .iter()
            .fold(0u64, |n, b| (n << 8) | u64::from(*b));
        if n < least {
            return Err(Damaged);
        }
        Ok(n)
    }

    fn len(&mut self, major: u8) -> Result<usize, Damaged> {
        usize::try_from(self.head(major)?).map_err(|_| Damaged)
    }

    /// A number.
    pub fn uint(&mut self) -> Result<u64, Damaged> {
        self.head(UINT)
    }

    /// Bytes.
    pub fn bytes(&mut self) -> Result<&'a [u8], Damaged> {
        let len = self.len(BYTES)?;
        self.take(len)
    }

    /// At most `limit` bytes of UTF-8.
    pub fn text(&mut self, limit: usize) -> Result<&'a str, Damaged> {
        let len = self.len(TEXT)?;
        if len > limit {
            return Err(Damaged);
        }
        std::str::from_utf8(self.take(len)?).map_err(|_| Damaged)
    }

    /// The length of an array of at most `limit` items.
    pub fn array(&mut self, limit: usize) -> Result<usize, Damaged> {
        self.len(ARRAY).and_then(|n| within(n, limit))
    }

    /// The length of a map of at most `limit` pairs.
    pub fn map(&mut self, limit: usize) -> Result<usize, Damaged> {
        self.len(MAP).and_then(|n| within(n, limit))
    }

    /// Yes or no.
    pub fn bool(&mut self) -> Result<bool, Damaged> {
        match self.take(1)? {
            [TRUE] => Ok(true),
            [FALSE] => Ok(false),
            _ => Err(Damaged),
        }
    }

    /// What is read, unless there is null.
    pub fn option<T>(
        &mut self,
        read: impl FnOnce(&mut Self) -> Result<T, Damaged>,
    ) -> Result<Option<T>, Damaged> {
        if self.0.first() == Some(&NULL) {
            self.take(1)?;
            return Ok(None);
        }
        read(self).map(Some)
    }
}

fn within(n: usize, limit: usize) -> Result<usize, Damaged> {
    if n > limit {
        return Err(Damaged);
    }
    Ok(n)
}
