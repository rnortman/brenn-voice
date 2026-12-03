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
//! - [`series_walk()`]: one recording read across its files, in the order
//!   their names give, every join checked against the headers and the
//!   indices; [`Selection`] says which files are one recording and what is
//!   missing.
//! - [`summarize`]: what a log holds, from the walker.
//! - [`summarize_series`]: what a recording holds, read across its files,
//!   with each file read, what is missing and how the walk ended.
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
mod series_summary;
#[cfg(test)]
mod series_summary_tests;
mod series_walk;
#[cfg(test)]
mod series_walk_tests;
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
    DeviceControl, DeviceState, Epoch, LogMeta, NotAttemptedWhy, RECORD_ID_DIGITS, RegisterEntry,
    RegisterReading, RegisterRefusal, Timebase, UnavailableWhy, UsbLocation, WriterBuild,
    WriterInfo, is_build_commit, is_record_id,
};
pub use log::{FrameLogError, FrameLogReader, LogItem, write_header, write_record};
pub use series_summary::{
    BetweenSummary, FileSummary, MissingSummary, SeriesSummary, SeriesTailSummary, summarize_series,
};
pub use series_walk::{
    Closed, FileRead, MissingBetween, MissingPrefix, Refusal, Run, SelectError, Selection,
    SeriesEnd, SeriesReadError, SeriesTail, SeriesWalk, runs, series_walk,
};
pub use stamp::HostMicros;
pub use summary::{
    CaptureSummary, Cause, ClockPair, Discontinuity, EndSummary, Figures, FrontEndLoss, LateRun,
    OtherFrames, SegmentSummary, ShortBlock, Summary, SummaryError, TailSummary,
    WALL_STEP_THRESHOLD_US, WallStep, summarize,
};
pub use walk::{
    AudioStep, CorruptReason, Description, Jump, JumpKind, Step, Tail, Verdict, Walk, walk,
};
