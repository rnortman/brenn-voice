//! A capture's stream written as a frame log: what a device granted, what a
//! recording states and how its log is opened, the items a capture is made of
//! (blocks of samples, losses and an end), the framer that turns them into
//! wire frames, and the writer that puts those in a log.

mod framer;
mod granted;
mod recording;
mod writer;

use std::io;

pub use audio_input::SampleFormat;
pub use framer::{Block, End, Event, Framer, Gap, MAX_DETAIL_BYTES, Misplaced, Stamped, prelude};
pub use granted::{Granted, hello_format};
pub use recording::{OpenError, Recording};
pub use writer::FrameWriter;

/// A destination a capture's log can be cut back on.
pub trait Truncate {
    /// Cut the destination to `len` bytes and leave the next write at `len`.
    fn truncate(&mut self, len: u64) -> io::Result<()>;
}
