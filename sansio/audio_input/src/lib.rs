//! The value an I/O library hands a sans-I/O one: the input block, the gap
//! reported beside it, the one conversion from a block to planar `f32`, a
//! capture stream's accounting, and each channel's level.
//!
//! A block borrows the source's own samples, interleaved, in the format the
//! source delivered them. Every buffer is the caller's: the capture buffer,
//! the roles, the planar outputs and the level storage. Nothing here
//! allocates, starts a thread or reads a clock.

mod accounting;
mod block;
mod level;

pub use accounting::{AccountingError, CaptureAccounting, Lateness, Waited};
pub use block::{
    BlockError, ChannelRole, ConvertError, Gap, InputBlock, LossCause, ParseError, SampleFormat,
    SpecError, StreamSpec,
};
pub use level::{ChannelLevel, LevelError, LevelMeter};
