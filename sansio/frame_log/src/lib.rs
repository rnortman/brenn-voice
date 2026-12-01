//! The frame log: one format for a stream of wire frames, each with a stamp,
//! behind a self-describing header.
//!
//! - [`container`]: the framing, with no meaning given to the metadata or a
//!   record.
//! - [`HostMicros`]: a record's stamp.
//! - [`LogMeta`] and [`CaptureMeta`]: the header metadata.
//! - [`write_header`], [`write_record`] and [`FrameLogReader`]: the format in
//!   both directions.
//! - [`walk()`]: one pass over a log's frames, checked against the stream's
//!   rules, ending in a tail verdict.
//! - [`summarize`]: what a log holds, from the walker.
//! - [`capture_stream`]: a capture's items framed and written as a log.
//!
//! TODO(frame-log-export-and-file-tools-not-ported): a log's audio exported
//! as a WAV file, the WAV reader, a capture log written from a WAV file, and
//! a program that offers them; a log's summary is printed by
//! `//process/frame_log_summary`.
//!
//! Every read and write goes through the caller's `Read` or `Write`; nothing
//! here opens a file or reads a clock.

pub mod capture_stream;
pub mod container;
mod header;
mod log;
mod stamp;
mod summary;
#[cfg(test)]
mod summary_tests;
#[cfg(test)]
mod test_logs;
mod unmeasured;
mod walk;

pub use header::{
    BuildSource, CaptureGranted, CaptureMeta, CaptureMetaInvalid, Clocks, CutShortWhy, Device,
    DeviceControl, DeviceState, Epoch, LogMeta, NotAttemptedWhy, RegisterEntry, RegisterReading,
    RegisterRefusal, Timebase, UnavailableWhy, UsbLocation, WriterBuild, WriterInfo,
    is_build_commit,
};
pub use log::{FrameLogError, FrameLogReader, LogItem, write_header, write_record};
pub use stamp::HostMicros;
pub use summary::{
    CaptureSummary, Cause, ClockPair, Discontinuity, EndSummary, FrontEndLoss, LateRun,
    OtherFrames, SegmentSummary, ShortBlock, Summary, SummaryError, TailSummary,
    WALL_STEP_THRESHOLD_US, WallStep, summarize,
};
pub use walk::{
    AudioStep, CorruptReason, Description, Jump, JumpKind, Step, Tail, Verdict, Walk, walk,
};
