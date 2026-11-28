//! A capture recorded as a frame log: the caller's input blocks and gaps are
//! handed through a bounded queue to a writer thread, which frames and writes
//! them, watches the destination's free space and ends the log itself when the
//! destination runs low or a write fails. A block the queue cannot take is
//! dropped into a measured `writer_backlog` gap; the capture is never held up
//! by its destination.
//!
//! Also the destination's checks before a capture starts, and the record id.

mod recorder;
#[cfg(test)]
mod tests;

use std::ffi::CString;
use std::fmt;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::Duration;

use audio_input::ClockPair;
use frame_log::capture_stream::{Granted, Truncate};
use frame_log_file::LogFile;

pub use recorder::{
    BacklogGap, Offered, RecordEnd, RecordFailure, Recorder, StartError, StreamEnd,
};

/// From the moment the caller stops its stream, how long the hand-over of the
/// last items and the writer's drain, sync and close may take together.
pub const STOP_BOUND: Duration = Duration::from_secs(5);

/// Seconds of capture the free-space floor holds back, at the granted
/// parameters, beside [`FLOOR_EXTRA_BYTES`].
pub const FLOOR_SECONDS: u64 = 5;

/// Bytes the free-space floor holds back beside [`FLOOR_SECONDS`] of capture.
pub const FLOOR_EXTRA_BYTES: u64 = 1 << 20;

/// Seconds of periods the queue between the caller and the writer holds.
const QUEUE_SECONDS: u64 = 2;

/// Periods the queue holds: two seconds of them, at least one.
pub fn queue_capacity(granted: &Granted) -> usize {
    let periods = QUEUE_SECONDS * u64::from(granted.rate_hz) / u64::from(granted.period_frames);
    usize::try_from(periods).unwrap_or(usize::MAX).max(1)
}

/// Free bytes under which the writer ends the log with `destination_full`:
/// five seconds of capture at the granted parameters plus 1 MiB, so the end
/// still fits.
pub fn free_space_floor(granted: &Granted) -> u64 {
    let per_second = u64::from(granted.rate_hz).saturating_mul(granted.frame_bytes() as u64);
    FLOOR_SECONDS
        .saturating_mul(per_second)
        .saturating_add(FLOOR_EXTRA_BYTES)
}

/// The writer thread's clock: it stamps the ends it writes itself.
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

/// Why a capture's destination was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DestinationError {
    /// Something is at the path: a capture never writes over a file.
    Exists(String),
    /// The file could not be created.
    Create(String),
}

impl fmt::Display for DestinationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exists(detail) | Self::Create(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for DestinationError {}

/// Refuse a path anything is at, a dangling link included, as `Exists`; and as
/// `Create`, a path whose lookup fails other than by finding nothing there, and
/// a free path whose directory is missing or not writable by this process's
/// effective ids, so [`create`] would refuse it. [`create`] still decides.
pub fn check_absent(path: &Path) -> Result<(), DestinationError> {
    match path.symlink_metadata() {
        Ok(_) => {
            return Err(DestinationError::Exists(format!(
                "{} already exists; a capture never writes over a file",
                path.display()
            )));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(DestinationError::Create(format!(
                "cannot tell whether {} exists: {e}",
                path.display()
            )));
        }
    }
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let refused = |e: io::Error| {
        DestinationError::Create(format!(
            "cannot create {}: {}: {e}",
            path.display(),
            dir.display()
        ))
    };
    // The lookup above succeeded on the same bytes, so they hold no NUL.
    let c_dir = CString::new(dir.as_os_str().as_bytes())
        .map_err(|e| refused(io::Error::new(io::ErrorKind::InvalidInput, e)))?;
    // SAFETY: `c_dir` is a NUL-terminated path that outlives the call.
    let rc =
        unsafe { libc::faccessat(libc::AT_FDCWD, c_dir.as_ptr(), libc::W_OK, libc::AT_EACCESS) };
    if rc != 0 {
        return Err(refused(io::Error::last_os_error()));
    }
    Ok(())
}

/// Create the log's file at `path`, which must not exist.
pub fn create(path: &Path) -> Result<LogFile, DestinationError> {
    File::create_new(path).map(LogFile).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            DestinationError::Exists(format!(
                "{} appeared after it was checked: {e}",
                path.display()
            ))
        } else {
            DestinationError::Create(format!("creating {} failed: {e}", path.display()))
        }
    })
}
