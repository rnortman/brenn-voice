//! The front end behind the capture, with the wake scoring behind it when
//! asked for: `aec_beams_front_end`'s consumer and announcement, or
//! `wake_scoring_front_end`'s, paired with the length of the relay's queue
//! they run behind.
//!
//! **Clocks.** The consumer is told the epoch this process minted, of the
//! capture's clock, `--clock-id` at `--rate`, and no other. Both scored
//! streams are on that clock in that epoch; every length here is frames of
//! it.

use std::io::Write;
use std::num::NonZeroU32;

use aec_beams_front_end::{FrontArgs, FrontEnd};
use block_relay::{Consumer, Handed};
use brenn_stage::{ClockId, ClockSpec, EpochId, StreamKey};
use event_lines::Lines;
use openwakeword::OwwModels;
use wake_scoring_front_end::{WakeConfig, WakeError, WakeFrontEnd};

use crate::cli::Args;

/// A front end built from the command line and not yet started: the front
/// end alone, or with the wake scoring behind it.
#[allow(clippy::large_enum_variant)] // One per process, moved once.
pub enum Built {
    Front(aec_beams_front_end::Built),
    Wake(wake_scoring_front_end::Built),
}

/// The front end `front` configures over `args`' stream, of key
/// `--stream-key` on the capture's clock, `--clock-id` at `--rate`, with the
/// wake scoring the wake flags configure on their models behind it when
/// `wake` is given, with the deciding of its claims the deciding flags
/// configure when they are given. `Err` is a usage error's text: what
/// [`aec_beams_front_end::build`] or [`wake_scoring_front_end::build`]
/// refuses, or with the wake flags a retention that takes no block of one
/// period of the capture at `--rate`.
pub fn build(
    args: &Args,
    front: &FrontArgs,
    wake: Option<(&WakeConfig, OwwModels)>,
) -> Result<Built, String> {
    let clock = ClockSpec {
        id: ClockId(args.record.clock_id),
        nominal_hz: NonZeroU32::new(args.rate_hz).expect("the command line refused a zero rate"),
    };
    let captured = StreamKey(args.record.stream_key);
    let Some((wake, models)) = wake else {
        return aec_beams_front_end::build(front, captured, clock, args.spec()).map(Built::Front);
    };
    let built =
        wake_scoring_front_end::build(front, wake, models, captured, clock, args.spec(), None)?;
    let longest = built.longest_block();
    let period = u64::from(
        alsa_pcm::period_frames(args.rate_hz)
            .expect("the command line refused a rate of no period"),
    );
    if longest < period {
        return Err(format!(
            "--retain-frames {} lets the wake scoring take a block of at most {longest} \
             frames and a period is {period}: it must be at least {}",
            front.retain_frames,
            built.least_retain_frames(period)
        ));
    }
    Ok(Built::Wake(built))
}

/// The consumer the process starts behind the relay: the front end alone, or
/// with the wake scoring behind it. It holds no decision: each call goes to
/// the one it holds.
///
/// TODO(quality-front-or-wake-dispatched-by-three-parallel-enums): the
/// choice is made in three enums here, over two libraries that start and
/// announce in different shapes.
///
/// **Clocks.** As the consumer it holds: every block, gap and loss on the
/// capture's clock in the epoch it was started in.
#[allow(clippy::large_enum_variant)] // One per process, moved once.
pub enum Behind<F: Write> {
    Front(FrontEnd<F>),
    Wake(WakeFrontEnd<F>),
}

impl<F: Write + Send + 'static> Consumer for Behind<F> {
    /// The front end's own refusal is [`WakeError::Pipeline`], whose text is
    /// the pipeline's.
    type Error = WakeError;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), WakeError> {
        match self {
            Behind::Front(front) => front.handed(handed).map_err(WakeError::Pipeline),
            Behind::Wake(wake) => wake.handed(handed),
        }
    }

    fn spent(&mut self, frames: u64, spent_us: u64) {
        match self {
            Behind::Front(front) => front.spent(frames, spent_us),
            Behind::Wake(wake) => wake.spent(frames, spent_us),
        }
    }

    fn finish(&mut self) {
        match self {
            Behind::Front(front) => front.finish(),
            Behind::Wake(wake) => wake.finish(),
        }
    }
}

/// What the opening lines state of the front end started.
enum Announcement {
    Front(Box<aec_beams_front_end::Announcement>),
    Wake(Box<wake_scoring_front_end::Announcement>),
}

/// A front end ready to start behind a capture: the relay's consumer, and
/// the relay's queue length with the rest of what the opening lines state.
/// The consumer is a [`Behind`] in the process; a test may wrap it.
pub struct Front<C> {
    pub consumer: C,
    announcement: Announcement,
    queue_blocks: usize,
}

impl<F: Write> Front<Behind<F>> {
    /// `built` started in the epoch `epoch` of the capture's clock, its
    /// per-frame lines on `lines`, behind a queue of `queue_blocks` blocks.
    pub fn new(
        built: Built,
        epoch: EpochId,
        queue_blocks: usize,
        lines: Lines<F>,
    ) -> Front<Behind<F>> {
        let (consumer, announcement) = match built {
            Built::Front(built) => {
                let (consumer, announcement) = built.start(epoch, lines);
                (
                    Behind::Front(consumer),
                    Announcement::Front(Box::new(announcement)),
                )
            }
            Built::Wake(built) => {
                let consumer = built.start(epoch, lines);
                let announcement = Announcement::Wake(Box::new(consumer.announcement().clone()));
                (Behind::Wake(consumer), announcement)
            }
        };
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

    /// The opening lines on `out`: `front_end_started`, stating the queue,
    /// and with the wake scoring `wake_scoring_started` after it, and with
    /// the deciding `wake_deciding_started` after that.
    pub fn started<W: Write>(&self, out: &mut Lines<W>) {
        let queue = Some(self.queue_blocks);
        match &self.announcement {
            Announcement::Front(a) => front_end_lines::started(out, &a.started(queue)),
            Announcement::Wake(a) => a.started(out, queue),
        }
    }
}
