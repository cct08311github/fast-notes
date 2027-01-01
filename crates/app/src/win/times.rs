//! Where the time of a frame goes; read by the measuring mode.

use std::cell::Cell;
use std::time::{Duration, Instant};

/// Laying lines out with DirectWrite.
pub const LAYOUT: usize = 0;
/// Changing the index of line heights.
pub const INDEX: usize = 1;
/// Giving Direct2D the drawing, without the layouts made on the way.
pub const DRAW: usize = 2;
/// `EndDraw`: the drawing is carried out and presented.
pub const PRESENT: usize = 3;
/// Number of phases.
pub const PHASES: usize = 4;

thread_local!(static SPENT: [Cell<Duration>; PHASES] = Default::default());

/// Counts a duration to a phase.
pub fn add(phase: usize, time: Duration) {
    SPENT.with(|s| s[phase].set(s[phase].get() + time));
}

/// What a phase has so far.
pub fn so_far(phase: usize) -> Duration {
    SPENT.with(|s| s[phase].get())
}

/// Everything counted since the last call.
#[cfg(feature = "trial")]
pub fn take() -> [Duration; PHASES] {
    SPENT.with(|s| std::array::from_fn(|i| s[i].take()))
}

/// Counts the time until it is dropped.
pub struct Span(usize, Instant);

impl Span {
    /// Starts counting.
    pub fn new(phase: usize) -> Span {
        Span(phase, Instant::now())
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        add(self.0, self.1.elapsed());
    }
}
