//! The frame log: one format for a stream of wire frames, each with a stamp,
//! behind a self-describing header.
//!
//! - [`container`]: the framing, with no meaning given to the metadata or a
//!   record.
//! - [`HostMicros`]: a record's stamp.
//! - [`LogMeta`] and [`CaptureMeta`]: the header metadata.
//! - [`write_header`], [`write_record`] and [`FrameLogReader`]: the format in
//!   both directions.
//! - [`capture_stream`]: a capture's items framed and written as a log.
//!
//! TODO(frame-log-export-and-file-tools-not-ported): a log's audio exported
//! as a WAV file, the WAV reader, a capture log written from a WAV file, and
//! the program that offers them.
//!
//! Every read and write goes through the caller's `Read` or `Write`; nothing
//! here opens a file or reads a clock.

pub mod capture_stream;
pub mod container;
mod header;
mod log;
mod stamp;

pub use header::{
    BuildSource, CaptureGranted, CaptureMeta, CaptureMetaInvalid, Clocks, CutShortWhy, Device,
    DeviceControl, DeviceState, LogMeta, NotAttemptedWhy, RegisterEntry, RegisterReading,
    RegisterRefusal, UnavailableWhy, UsbLocation, WriterBuild, WriterInfo,
};
pub use log::{FrameLogError, FrameLogReader, LogItem, write_header, write_record};
pub use stamp::HostMicros;
