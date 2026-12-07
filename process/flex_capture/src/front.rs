//! The front end behind the capture, with the wake scoring behind it when
//! asked for: `aec_beams_front_end`'s consumer and announcement, or
//! `wake_scoring_front_end`'s, paired with the length of the relay's queue
//! they run behind.
//!
//! **Clocks.** The consumer is told the epoch this process minted, of the
//! capture's clock, `recording.clock_id` at `card.rate_hz`, and no other. Both scored
//! streams are on that clock in that epoch; every length here is frames of
//! it.

use std::io::Write;

use aec_beams_front_end::{FrontArgs, FrontEnd};
use block_relay::{Consumer, Handed};
use brenn_stage::EpochId;
use event_lines::Lines;
use wake_scoring_front_end::{WakeConfig, WakeError, WakeFrontEnd};
use wake_scoring_pipeline::Models;

use flex_card::{Announce, CardArgs, OnEnd, RelayArgs};

/// A front end built from the statement and not yet started: the front
/// end alone, or with the wake scoring behind it.
#[allow(clippy::large_enum_variant)] // One per process, moved once.
pub enum Built {
    Front(aec_beams_front_end::Built),
    Wake(wake_scoring_front_end::Built),
}

/// The front end `front` configures over `args`' stream, of key
/// `recording.stream_key` on the capture's clock, `recording.clock_id` at
/// `card.rate_hz`, with the wake scoring the wake sections configure on
/// their models behind it when `wake` is given, with the deciding of its
/// claims `[deciding]` configures when it is stated. `Err` is a usage
/// error's text: what [`aec_beams_front_end::build`] or
/// [`wake_scoring_front_end::build`] refuses, or with the wake sections a
/// retention that takes no block of one period of the capture at
/// `card.rate_hz`.
pub fn build(
    args: &CardArgs,
    front: &FrontArgs,
    wake: Option<(&WakeConfig, Models)>,
) -> Result<Built, String> {
    let clock = args.clock();
    let captured = args.stream_key();
    let Some((wake, models)) = wake else {
        return aec_beams_front_end::build(front, captured, clock, args.spec()).map(Built::Front);
    };
    let built =
        wake_scoring_front_end::build(front, wake, models, captured, clock, args.spec(), None)?;
    let longest = built.longest_block();
    let period = args.period_frames();
    if longest < period {
        return Err(format!(
            "front_end.retain_frames {} lets the wake scoring take a block of at most {longest} \
             frames and a period is {period}: it must be at least {}",
            front.pipeline.retain_frames,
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

    fn finish(&mut self) -> Result<(), WakeError> {
        match self {
            Behind::Front(front) => front.finish().map_err(WakeError::Pipeline),
            Behind::Wake(wake) => wake.finish(),
        }
    }
}

/// What the opening lines state of the front end started.
pub enum Announcement {
    Front(Box<aec_beams_front_end::Announcement>),
    Wake(Box<wake_scoring_front_end::Announcement>),
}

impl Announce for Announcement {
    /// `front_end_started`, stating the queue, and with the wake scoring
    /// `wake_scoring_started` after it, and with the deciding
    /// `wake_deciding_started` after that.
    fn started<W: Write>(&self, queue_blocks: usize, out: &mut Lines<W>) {
        let queue = Some(queue_blocks);
        match self {
            Announcement::Front(a) => front_end_lines::started(out, &a.started(queue)),
            Announcement::Wake(a) => a.started(out, queue),
        }
    }
}

/// A front end ready to start behind a capture: the relay's consumer, a
/// [`Behind`] in the process and possibly wrapped in a test, with the
/// relay's queue length and what the opening lines state. Its failure does
/// not stop the capture.
pub type Front<K> = flex_card::Front<K, Announcement>;

/// `built` started in the epoch `epoch` of the capture's clock, its per-frame
/// lines on `lines`, behind the relay `relay` states, under [`OnEnd::GoOn`].
///
/// **Clocks.** `relay.stall_frames` is a length in frames of the capture's
/// clock, in `epoch`.
pub fn start<F: Write>(
    built: Built,
    epoch: EpochId,
    relay: RelayArgs,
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
        relay,
        announcement,
        on_end: OnEnd::GoOn,
    }
}
