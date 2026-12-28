//! Randomness and time, replaceable by tests. Physical memory is passed to the
//! functions that need it.

use crate::{ErrorKind, Result};

/// A source of random bytes.
pub trait Rng {
    /// Fills the whole buffer.
    fn fill(&mut self, out: &mut [u8]) -> Result<()>;
}

/// The operating system's random generator.
#[derive(Debug, Default)]
pub struct SystemRng;

impl Rng for SystemRng {
    fn fill(&mut self, out: &mut [u8]) -> Result<()> {
        getrandom::getrandom(out).map_err(|_| ErrorKind::Random.into())
    }
}

/// The current time.
pub trait Clock {
    /// UTC, in milliseconds since 1970-01-01.
    fn now_ms(&self) -> u64;
}

/// The operating system's clock.
#[derive(Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }
}

/// A fixed stream for tests and vectors: 0, 1, 2 … wrapping after 255.
#[cfg(feature = "test-hooks")]
#[derive(Debug, Default)]
pub struct CountingRng(pub u8);

#[cfg(feature = "test-hooks")]
impl Rng for CountingRng {
    fn fill(&mut self, out: &mut [u8]) -> Result<()> {
        for byte in out {
            *byte = self.0;
            self.0 = self.0.wrapping_add(1);
        }
        Ok(())
    }
}
