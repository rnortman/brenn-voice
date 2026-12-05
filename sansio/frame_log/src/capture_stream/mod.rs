//! A capture's stream written as a frame log: what a device granted, what a
//! recording states and how its log is opened, the items a capture is made of
//! (blocks of samples, losses and an end), the framer that turns them into
//! wire frames, and the writer that puts those in a log.
//!
//! A recording is a series of files, each a whole frame log. Every file opens
//! with its own header and the stream's hello and `Describe`, the start pair
//! in every one; a file closed by a roll ends after its last item with no
//! segment end and no capture end, and the next file names it in
//! `rolled_from`. Frame indices run on across the files, and segment ids are
//! distinct across a series. When a file closes, which files are deleted and
//! how files are named are the `series` module's, as is the name of a file
//! another series keeps beside a recording, `<run>-<record_id>-<seq>.<kind>`
//! and an extension.
//!
//! **Clocks.** A series is one stream in one epoch across its files: its
//! indices are frames of the capture stream's clock, counted from 0 at the
//! capture's open, in the epoch the capturing process minted, and every
//! header repeats the `timebase` that names them. Every `mono_us` is the
//! recording host's `CLOCK_MONOTONIC` in the boot the header names, and
//! every `wall_us` and record stamp its `CLOCK_REALTIME`. A rate is nominal:
//! what the device was asked for and granted. A gap with `frames: None` is a
//! break of the capture clock; with `Some`, the recorder's own measured loss.

mod framer;
mod granted;
mod recording;
mod series;
mod writer;

use std::io;

pub use audio_input::SampleFormat;
pub use framer::{Block, End, Event, Framer, Gap, MAX_DETAIL_BYTES, Misplaced, Stamped, prelude};
pub use granted::{
    Granted, RecordedStream, RecordedStreamError, hello_format, recorded_stream, sample_format,
};
pub use recording::{OpenError, Recording};
pub use series::{
    Extension, KindName, Limits, LimitsError, Listing, MAX_RECORD_BYTES, MIN_FILE_BYTES, NameError,
    ROLL_RESERVE_BYTES, SeriesName, is_kind, next_run,
};
pub use writer::FrameWriter;

/// A destination a capture's log can be cut back on.
pub trait Truncate {
    /// Cut the destination to `len` bytes and leave the next write at `len`.
    fn truncate(&mut self, len: u64) -> io::Result<()>;
}
