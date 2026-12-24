//! Appending to the chain of live segments. After a failed write or sync the
//! segment is never touched again: a new one continues from the last Commit
//! known to be on disk, with the attempt number one higher (§4).

use std::path::PathBuf;

use crate::disk::Disk;
use crate::env::{Clock, Rng};
use crate::keys::MasterKey;
use crate::segment::{chain_start, Chain, Record, Segment, SegmentHeader, SegmentKind};
use crate::{Error, ErrorKind, Id, Result};

/// A segment longer than this is followed by a new one.
pub const SEGMENT_LIMIT: u64 = 16 << 20;

/// The last Commit known to be on disk, where the next segment continues from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    /// Its segment; zero before the first.
    pub segment: Id,
    /// The committed length of that segment.
    pub len: u64,
    /// The chain value there.
    pub chain: Chain,
    /// The transaction number there.
    pub transaction: u64,
}

impl Position {
    /// Before the first transaction of a vault.
    pub fn start(vault: &Id) -> Self {
        Position {
            segment: Id::default(),
            len: 0,
            chain: chain_start(vault),
            transaction: 0,
        }
    }
}

/// Writes transactions into the vault's live folder. It always begins with a
/// new segment.
pub struct Writer<F> {
    dir: PathBuf,
    vault: Id,
    generation: u64,
    attempt: u32,
    last: Position,
    current: Option<Segment<F>>,
    limit: u64,
}

impl<F> std::fmt::Debug for Writer<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Writer")
    }
}

impl<F> Writer<F> {
    /// Continues from `last`. `attempt` must be higher than that of any
    /// segment already continuing from the same place; 0 if there is none.
    pub fn new(dir: PathBuf, vault: Id, generation: u64, attempt: u32, last: Position) -> Self {
        Writer {
            dir,
            vault,
            generation,
            attempt,
            last,
            current: None,
            limit: SEGMENT_LIMIT,
        }
    }

    /// A smaller segment limit, so that tests need not write 16 MiB.
    #[cfg(feature = "test-hooks")]
    pub fn set_limit_for_test(&mut self, limit: u64) {
        self.limit = limit;
    }

    /// The last Commit known to be on disk.
    pub fn position(&self) -> Position {
        self.last
    }

    /// Writes one transaction and returns its number once it is durable. After
    /// an error nothing is saved as far as the caller may assume; calling
    /// again writes it anew.
    pub fn commit<D: Disk<File = F>>(
        &mut self,
        disk: &mut D,
        mk: &MasterKey,
        records: &[Record],
        clock: &impl Clock,
        rng: &mut impl Rng,
    ) -> Result<u64> {
        if self
            .current
            .as_ref()
            .is_some_and(|s| s.committed_len() > self.limit)
        {
            self.current = None;
        }
        let mut segment = match self.current.take() {
            Some(segment) => segment,
            None => self.open_segment(disk, mk, rng)?,
        };
        match segment.append(disk, records, clock.now_ms(), rng) {
            Ok(number) => {
                self.last = Position {
                    segment: segment.header().segment,
                    len: segment.committed_len(),
                    chain: segment.chain(),
                    transaction: number,
                };
                self.current = Some(segment);
                Ok(number)
            }
            Err(error) => {
                if segment.is_broken() {
                    self.next_attempt()?;
                } else {
                    // Refused before anything was written.
                    self.current = Some(segment);
                }
                Err(error)
            }
        }
    }

    fn next_attempt(&mut self) -> Result<()> {
        self.attempt = self
            .attempt
            .checked_add(1)
            .ok_or(Error::new(ErrorKind::Overflow))?;
        Ok(())
    }

    fn open_segment<D: Disk<File = F>>(
        &mut self,
        disk: &mut D,
        mk: &MasterKey,
        rng: &mut impl Rng,
    ) -> Result<Segment<F>> {
        let mut id = Id::default();
        rng.fill(&mut id)?;
        let header = SegmentHeader {
            kind: SegmentKind::Live,
            vault: self.vault,
            segment: id,
            generation: self.generation,
            attempt: self.attempt,
            previous: self.last.segment,
            previous_len: self.last.len,
            previous_chain: self.last.chain,
        };
        match Segment::create(disk, &self.dir, mk, header, self.last.transaction) {
            Ok(segment) => Ok(segment),
            Err(error) => {
                // A file may have been left behind.
                self.next_attempt()?;
                Err(error)
            }
        }
    }
}
