//! The front end behind the capture: `aec_beams_front_end`'s consumer and
//! announcement, paired with the length of the relay's queue they run behind.
//!
//! **Clocks.** The consumer is told the epoch this process minted, of the
//! capture's clock, `--clock-id` at `--rate`, and no other.

use std::io::Write;
use std::num::NonZeroU32;

use aec_beams_front_end::{Announcement, Built, FrontArgs, FrontEnd};
use brenn_stage::{ClockId, ClockSpec, EpochId, StreamKey};
use event_lines::Lines;
use front_end_lines::Started;

use crate::cli::Args;

/// The front end `front` configures over `args`' stream, of key
/// `--stream-key` on the capture's clock, `--clock-id` at `--rate`. `Err` is
/// a usage error's text, as [`aec_beams_front_end::build`] gives it.
pub fn build(args: &Args, front: &FrontArgs) -> Result<Built, String> {
    let clock = ClockSpec {
        id: ClockId(args.record.clock_id),
        nominal_hz: NonZeroU32::new(args.rate_hz).expect("the command line refused a zero rate"),
    };
    aec_beams_front_end::build(front, StreamKey(args.record.stream_key), clock, args.spec())
}

/// A front end ready to start behind a capture: the relay's consumer, and
/// the relay's queue length with the rest of what `front_end_started` states.
/// The consumer is a [`FrontEnd`] in the process; a test may wrap it.
pub struct Front<C> {
    pub consumer: C,
    announcement: Announcement,
    queue_blocks: usize,
}

impl<F: Write> Front<FrontEnd<F>> {
    /// `built` started in the epoch `epoch` of the capture's clock, its
    /// per-frame lines on `lines`, behind a queue of `queue_blocks` blocks.
    pub fn new(
        built: Built,
        epoch: EpochId,
        queue_blocks: usize,
        lines: Lines<F>,
    ) -> Front<FrontEnd<F>> {
        let (consumer, announcement) = built.start(epoch, lines);
        Front {
            consumer,
            announcement,
            queue_blocks,
        }
    }
}

impl<C> Front<C> {
    /// The same front end with its consumer replaced by `wrap`'s.
    #[cfg(test)]
    pub fn wrapped<D>(self, wrap: impl FnOnce(C) -> D) -> Front<D> {
        Front {
            consumer: wrap(self.consumer),
            announcement: self.announcement,
            queue_blocks: self.queue_blocks,
        }
    }

    /// The relay's queue length, in blocks.
    pub fn queue_blocks(&self) -> usize {
        self.queue_blocks
    }

    /// What `front_end_started` states.
    pub fn started(&self) -> Started<'_> {
        self.announcement.started(Some(self.queue_blocks))
    }
}
