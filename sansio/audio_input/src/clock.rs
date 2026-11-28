//! When something happened to a stream, on the two clocks a capture is dated
//! by.

/// A monotonic and a wall reading taken as a pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockPair {
    /// `CLOCK_MONOTONIC`, microseconds: the monotonic time at which the wall
    /// reading was taken.
    pub mono_us: u64,
    /// `CLOCK_REALTIME`, microseconds since the Unix epoch.
    pub wall_us: u64,
}
