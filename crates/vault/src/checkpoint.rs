//! What a Checkpoint record lists (§15.2).

use zeroize::Zeroizing;

use crate::segment::{Chain, Record, RecordKind};
use crate::{Error, ErrorKind, Id, Result};

/// One listed segment and how far it is committed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Listed {
    /// The segment.
    pub segment: Id,
    /// Its committed length.
    pub len: u64,
    /// The chain value there, which stands for all its records.
    pub chain: Chain,
}

/// The segments a generation starts from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checkpoint {
    /// Current versions, in `live/`.
    pub base: Vec<Listed>,
    /// Older versions, in `hist/`.
    pub history: Vec<Listed>,
}

const LISTED: usize = 56;

fn take<'a>(from: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (head, rest) = from
        .split_at_checked(n)
        .ok_or(Error::new(ErrorKind::Damaged))?;
    *from = rest;
    Ok(head)
}

fn array<const N: usize>(from: &mut &[u8]) -> Result<[u8; N]> {
    take(from, N)?
        .try_into()
        .map_err(|_| ErrorKind::Damaged.into())
}

impl Checkpoint {
    /// The record that holds this list.
    pub fn to_record(&self, time_ms: u64) -> Result<Record> {
        let mut content = Vec::new();
        for list in [&self.base, &self.history] {
            let count = u32::try_from(list.len()).map_err(|_| Error::new(ErrorKind::TooLarge))?;
            content.extend_from_slice(&count.to_le_bytes());
            for item in list {
                content.extend_from_slice(&item.segment);
                content.extend_from_slice(&item.len.to_le_bytes());
                content.extend_from_slice(&item.chain);
            }
        }
        Ok(Record {
            kind: RecordKind::Checkpoint,
            object: Id::default(),
            object_generation: 0,
            time_ms,
            version: None,
            attachments: Vec::new(),
            content: Zeroizing::new(content),
        })
    }

    /// Reads the list from a Checkpoint record.
    pub fn from_record(record: &Record) -> Result<Self> {
        let damaged = || Error::new(ErrorKind::Damaged);
        if record.kind != RecordKind::Checkpoint
            || record.object != Id::default()
            || record.object_generation != 0
            || record.version.is_some()
            || !record.attachments.is_empty()
        {
            return Err(damaged());
        }
        let mut rest: &[u8] = &record.content;
        let mut read = || -> Result<Vec<Listed>> {
            let count = u32::from_le_bytes(array(&mut rest)?) as usize;
            // Checked against what is there before anything is reserved.
            if count > rest.len() / LISTED {
                return Err(damaged());
            }
            (0..count)
                .map(|_| {
                    Ok(Listed {
                        segment: array(&mut rest)?,
                        len: u64::from_le_bytes(array(&mut rest)?),
                        chain: array(&mut rest)?,
                    })
                })
                .collect()
        };
        let list = Checkpoint {
            base: read()?,
            history: read()?,
        };
        let mut ids: Vec<Id> = list
            .base
            .iter()
            .chain(&list.history)
            .map(|l| l.segment)
            .collect();
        ids.sort_unstable();
        if !rest.is_empty() || ids.windows(2).any(|w| w.first() == w.last()) {
            return Err(damaged());
        }
        Ok(list)
    }
}
