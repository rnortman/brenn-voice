//! A capture recorded as a series of frame logs in one directory, held under a
//! byte budget: the caller's input blocks and gaps are handed through a
//! bounded queue to a writer thread, which frames and writes them, rolls the
//! recording to a new file before the current one passes its size, deleting
//! the oldest recordings the budget asks for first, watches the destination's
//! free space and ends the log itself when the destination runs low, a write
//! fails or a roll fails. A block the queue cannot take is dropped into a
//! measured `writer_backlog` gap; the capture is never held up by its
//! destination.
//!
//! Also the directory's checks before a capture starts, the opening of a
//! series, the record id and an epoch's identity.
//!
//! **Clocks.** Every index is a frame of the capture stream's clock, counted
//! from 0 at the capture's open, in the epoch the capturing process minted;
//! the recorder takes it from the block or gap it is handed and names no
//! stream or epoch, which the recording's `timebase` does. Every pair is this
//! host's `CLOCK_MONOTONIC` and `CLOCK_REALTIME`. A gap a source reports is
//! recorded as reported: a break of the capture clock when its length is
//! `None`. The recorder's own `writer_backlog` gap is the one loss of known
//! length: the device delivered the frames, so the index skips them and still
//! tracks time.

mod recorder;
mod series;
#[cfg(test)]
mod series_tests;
#[cfg(test)]
mod tests;

use std::fmt;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::time::Duration;

use audio_input::ClockPair;
use frame_log::capture_stream::{Granted, Truncate};
use frame_log_file::LogFile;

pub use recorder::{
    BacklogGap, Offered, RecordEnd, RecordFailure, Recorder, StartError, StreamEnd,
};
pub use series::{RecordDir, Series, SeriesDir, SeriesError, SeriesEvent, open_series};

/// The bound a capture's process gives each of the waits that end its stream,
/// each counted from the moment that call starts: the recorder's finish, the
/// hand-over of the last items and the writer's drain, sync and close
/// together, and a relay's finish, where one runs behind the capture. Two
/// such waits after a stop may take twice this.
pub const STOP_BOUND: Duration = Duration::from_secs(5);

/// Seconds of capture the free-space floor holds back, at the granted
/// parameters, beside [`FLOOR_EXTRA_BYTES`].
pub const FLOOR_SECONDS: u64 = 5;

/// Bytes the free-space floor holds back beside [`FLOOR_SECONDS`] of capture.
pub const FLOOR_EXTRA_BYTES: u64 = 1 << 20;

/// Seconds of periods the queue between the caller and the writer holds.
const QUEUE_SECONDS: u64 = 2;

/// Periods the queue holds: two seconds of them at the granted nominal rate,
/// at least two.
///
/// A block is queued only when nothing is pending before it. With one place,
/// a gap left pending by a dropped block would fill that place on the next
/// offer and the block would find it full, leaving a gap pending again: a
/// writer that fell behind once would drop every later block. With two or
/// more the pending gap is queued and the block after it is taken.
pub fn queue_capacity(granted: &Granted) -> usize {
    let periods = QUEUE_SECONDS * u64::from(granted.rate_hz) / u64::from(granted.period_frames);
    usize::try_from(periods).unwrap_or(usize::MAX).max(2)
}

/// Free bytes under which the writer ends the log with `destination_full`:
/// five seconds of capture at the granted parameters, the rate nominal, plus
/// 1 MiB, so the end still fits.
pub fn free_space_floor(granted: &Granted) -> u64 {
    let per_second = u64::from(granted.rate_hz).saturating_mul(granted.frame_bytes() as u64);
    FLOOR_SECONDS
        .saturating_mul(per_second)
        .saturating_add(FLOOR_EXTRA_BYTES)
}

/// The writer thread's clock: it stamps the ends it writes itself, its rolls
/// and its deletions. Its pair is this host's `CLOCK_MONOTONIC` and
/// `CLOCK_REALTIME` outside tests.
pub trait Clock: Send + 'static {
    fn pair(&self) -> ClockPair;
}

impl<F: Fn() -> ClockPair + Send + 'static> Clock for F {
    fn pair(&self) -> ClockPair {
        self()
    }
}

/// Where the log goes: written, cut back after a failed write, asked for its
/// free space, and synced at the end.
pub trait Destination: Write + Truncate + Send + 'static {
    /// Bytes still free to an unprivileged writer on the destination's file
    /// system.
    fn free_bytes(&self) -> io::Result<u64>;
    /// Push everything written to the storage device.
    fn sync(&self) -> io::Result<()>;
}

impl Destination for LogFile {
    fn free_bytes(&self) -> io::Result<u64> {
        let mut st = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: the descriptor is this open file's, and `st` is a valid place
        // for fstatvfs to write a statvfs into.
        let rc = unsafe { libc::fstatvfs(self.0.as_raw_fd(), st.as_mut_ptr()) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fstatvfs returned 0, so it filled `st`.
        let st = unsafe { st.assume_init() };
        // Both are u64 on 64-bit Linux and narrower on some 32-bit targets.
        #[allow(clippy::useless_conversion)]
        let (blocks, block_bytes) = (u64::from(st.f_bavail), u64::from(st.f_frsize));
        Ok(blocks.saturating_mul(block_bytes))
    }

    fn sync(&self) -> io::Result<()> {
        self.0.sync_all()
    }
}

/// 128 bits from the kernel's random source, as 32 lowercase hex digits.
///
/// # Panics
///
/// If the kernel's random source fails.
pub fn record_id() -> String {
    let mut bits = [0u8; 16];
    getrandom::fill(&mut bits).expect("the kernel's random source failed");
    bits.iter().map(|b| format!("{b:02x}")).collect()
}

/// An epoch's identity: 64 bits from the kernel's random source, minted once
/// where a clock's count starts, whether or not anything records it. It is
/// not a record's identity, and sits here because the random source does.
///
/// # Panics
///
/// If the kernel's random source fails.
pub fn epoch_id() -> u64 {
    let mut bits = [0u8; 8];
    getrandom::fill(&mut bits).expect("the kernel's random source failed");
    u64::from_ne_bytes(bits)
}

/// Why a capture's destination was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DestinationError {
    /// The directory cannot take a recording: it is missing, is not a
    /// directory, cannot be written and searched, or another recorder holds
    /// it.
    Refused(String),
}

impl fmt::Display for DestinationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for DestinationError {}
