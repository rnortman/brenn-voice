//! The value an I/O library hands a sans-I/O one: the input block, the gap
//! reported beside it, the clock pair that dates them and the form of the
//! boot identity its monotonic reading is in, the one conversion from
//! a block to planar `f32` and its inverse from `f32` to S16 at a gain, a
//! capture stream's accounting, and each channel's level.
//!
//! A block borrows the source's own samples, interleaved, in the format the
//! source delivered them. Every buffer is the caller's: the capture buffer,
//! the roles, the planar outputs and the level storage. Nothing here
//! allocates, starts a thread or reads a clock.
//!
//! # Clocks
//!
//! A frame index here counts frames of the capture stream's clock, from 0 at
//! the capture's open, in the one epoch of that clock the capturing process
//! is in. No item names a stream key or an epoch: a recording's header and
//! the glue holding the stream hold them. Every channel of a stream is one
//! stream on one clock. A rate is nominal: what the device was asked for and
//! granted, not a measurement against any other clock.

mod accounting;
mod block;
mod clock;
mod level;

pub use accounting::{AccountingError, CaptureAccounting, Lateness, Waited};
pub use block::{
    BlockError, ChannelRole, ConvertError, DropCause, Gap, InputBlock, LossCause, ParseError,
    SampleFormat, SpecError, StreamSpec, f32_to_s16, gain_s16,
};
pub use clock::{ClockPair, is_boot_id};
pub use level::{ChannelLevel, LevelError, LevelMeter};
