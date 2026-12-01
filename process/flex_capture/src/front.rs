//! The front end behind the capture: the pipeline built from the command
//! line, and the consumer the block relay runs it in, which passes what the
//! pipeline says to the interval figures and to the front end's own lines.
//!
//! Wiring only: the figures are the meters', the lines are
//! `front_end_lines`', the stages are the pipeline's.
//!
//! **Clocks.** The three streams are on the capture's clock, `--clock-id` at
//! `--rate`, in the epoch this process minted; the consumer is told that one
//! epoch at its construction and no other. Every line it writes about frames
//! carries the stream, that epoch and the span. `spent_us` is this host's
//! monotonic time, read by the relay.

use std::io::Write;
use std::num::NonZeroU32;

use aec_beams_pipeline::{Cause, Config, Pipeline, PipelineError, Said};
use block_relay::{Consumer, Handed};
use brenn_acoustics::array::LineArray;
use brenn_acoustics::kalman_echo::KalmanConfig;
use brenn_stage::{Address, ClockId, ClockSpec, EpochId, Message, StreamKey};
use event_lines::Lines;
use front_end_figures::{DepthMeter, IntervalDepth, SpendMeter};
use front_end_lines::{Detail, Started};

use crate::cli::{Args, FrontArgs};

/// The front end the command line describes, built before anything is
/// opened: the pipeline over the capture's stream and what
/// `front_end_started` states of it.
pub struct Built {
    pub pipeline: Pipeline,
    pub clock: ClockSpec,
    pub captured: StreamKey,
    pub array: LineArray,
    pub front: FrontArgs,
}

/// The pipeline `front` configures over `args`' stream: its three keys on the
/// capture's clock, `--clock-id` at `--rate`. `Err` is a usage error's text:
/// an array, a stage or a retention the pipeline refuses, equal keys, or a
/// stream without the reference or a configured microphone.
pub fn build(args: &Args, front: &FrontArgs) -> Result<Built, String> {
    let array = LineArray::new(front.array_mics, front.array_spacing_frames).map_err(|e| {
        format!(
            "--array-mics {} --array-spacing-frames {}: {e}",
            front.array_mics, front.array_spacing_frames
        )
    })?;
    let clock = ClockSpec {
        id: ClockId(args.record.clock_id),
        nominal_hz: NonZeroU32::new(args.rate_hz).expect("the command line refused a zero rate"),
    };
    let captured = StreamKey(args.record.stream_key);
    let angles = front.beam_angles_rad();
    let config = Config {
        captured,
        cancelled: StreamKey(front.cancelled_stream_key),
        beams: StreamKey(front.beams_stream_key),
        clock,
        canceller_partitions: front.canceller_partitions,
        canceller_drift: front.canceller_drift,
        array,
        beam_angles: &angles,
        retain_frames: front.retain_frames,
    };
    let pipeline = Pipeline::new(config, args.spec()).map_err(|e| format!("the front end: {e}"))?;
    Ok(Built {
        pipeline,
        clock,
        captured,
        array,
        front: front.clone(),
    })
}

/// A front end ready to start behind a capture: the relay's consumer, and
/// the relay's queue length with the rest of what `front_end_started` states.
/// The consumer is a [`FrontEnd`] in the process; a test may wrap it.
pub struct Front<C> {
    pub consumer: C,
    announce: Announce,
}

/// What `front_end_started` states of a front end: the configuration its
/// pipeline was built with and the timings it reports, the epoch it was
/// told, and the command line's choices for the relay and the lines.
struct Announce {
    clock: ClockSpec,
    epoch: EpochId,
    captured: StreamKey,
    canceller: KalmanConfig,
    canceller_timing: brenn_stage::Timing,
    array: LineArray,
    beams_timing: brenn_stage::Timing,
    front: FrontArgs,
}

impl<F: Write> Front<FrontEnd<F>> {
    /// `built`'s pipeline told the epoch `epoch` of the capture's clock, its
    /// per-frame lines on `lines`, its figures over intervals of
    /// `interval_frames` frames of that clock.
    pub fn new(
        built: Built,
        epoch: EpochId,
        interval_frames: u64,
        lines: Lines<F>,
    ) -> Front<FrontEnd<F>> {
        let Built {
            pipeline,
            clock,
            captured,
            array,
            front,
        } = built;
        let announce = Announce {
            clock,
            epoch,
            captured,
            canceller: pipeline.canceller_config(),
            canceller_timing: pipeline.canceller_timing(),
            array,
            beams_timing: pipeline.beams_timing(),
            front,
        };
        Front {
            consumer: FrontEnd::new(
                pipeline,
                captured,
                epoch,
                array.mics(),
                interval_frames,
                announce.front.lines,
                lines,
            ),
            announce,
        }
    }
}

impl<C> Front<C> {
    /// The same front end with its consumer replaced by `wrap`'s.
    #[cfg(test)]
    pub fn wrapped<D>(self, wrap: impl FnOnce(C) -> D) -> Front<D> {
        Front {
            consumer: wrap(self.consumer),
            announce: self.announce,
        }
    }

    /// The relay's queue length, in blocks.
    pub fn queue_blocks(&self) -> usize {
        self.announce.front.queue_blocks
    }

    /// What `front_end_started` states.
    pub fn started(&self) -> Started<'_> {
        let a = &self.announce;
        Started {
            clock: a.clock,
            epoch: a.epoch,
            captured: a.captured,
            cancelled: StreamKey(a.front.cancelled_stream_key),
            beams: StreamKey(a.front.beams_stream_key),
            canceller: a.canceller,
            canceller_timing: a.canceller_timing,
            array: a.array,
            beam_angles_deg: &a.front.beam_angles_deg,
            beams_timing: a.beams_timing,
            retain_frames: a.front.retain_frames,
            queue_blocks: a.front.queue_blocks,
            detail: a.front.lines,
            lines_out: &a.front.lines_out,
        }
    }
}

/// The relay's consumer: hands each block, gap and loss to the pipeline,
/// each observation to the depth meter, each block's time to the spend
/// meter, and writes what they say as the front end's per-frame lines.
// TODO(quality-front-end-consumer-held-in-process): move this consumer, `say`
// and `depth_line` into a public library before a second process drives a
// pipeline into these lines.
pub struct FrontEnd<F: Write> {
    pipeline: Pipeline,
    depth: DepthMeter,
    spend: SpendMeter,
    lines: Lines<F>,
    captured: StreamKey,
    epoch: EpochId,
    detail: Detail,
}

impl<F: Write> FrontEnd<F> {
    /// `pipeline`, fresh, told `epoch` of the capture's clock; meters of
    /// `mics` microphones over `interval_frames` frames of that clock; lines
    /// as `detail` says, on `lines`.
    pub fn new(
        mut pipeline: Pipeline,
        captured: StreamKey,
        epoch: EpochId,
        mics: usize,
        interval_frames: u64,
        detail: Detail,
        lines: Lines<F>,
    ) -> FrontEnd<F> {
        pipeline
            .epoch_began(epoch, &mut |_| {})
            .expect("a pipeline with no epoch takes its first");
        FrontEnd {
            pipeline,
            depth: DepthMeter::new(mics, interval_frames)
                .expect("an array has microphones and the interval frames"),
            spend: SpendMeter::new(interval_frames).expect("the interval has frames"),
            lines,
            captured,
            epoch,
            detail,
        }
    }
}

impl<F: Write + Send + 'static> Consumer for FrontEnd<F> {
    type Error = PipelineError;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), PipelineError> {
        let FrontEnd {
            pipeline,
            depth,
            lines,
            detail,
            ..
        } = self;
        let mut said = |said: Said| say(lines, depth, *detail, said);
        match handed {
            Handed::Block(block) => pipeline.block(&block, &mut said),
            Handed::Gap(gap) => pipeline.gap(&gap, &mut said),
            Handed::NotTaken(span) => pipeline.not_taken(span, &mut said),
        }
    }

    fn spent(&mut self, frames: u64, spent_us: u64) {
        if let Some(spend) = self.spend.add(frames, spent_us) {
            front_end_lines::time(&mut self.lines, self.captured, self.epoch, &spend);
        }
    }

    fn finish(&mut self) {
        let epoch = self.epoch;
        let lines = &mut self.lines;
        self.depth
            .finish(&mut |d: Message<IntervalDepth>| depth_line(lines, epoch, &d));
        if let Some(spend) = self.spend.finish() {
            front_end_lines::time(&mut self.lines, self.captured, self.epoch, &spend);
        }
    }
}

/// One thing the pipeline said, as lines: an observation as
/// `front_end_observation` when `detail` asks for it, and into the depth
/// meter, whose closed intervals are `front_end_depth`; a discontinuity as
/// `front_end_discontinuity`.
fn say<F: Write>(lines: &mut Lines<F>, depth: &mut DepthMeter, detail: Detail, said: Said) {
    match said {
        Said::Observation(o) => {
            if detail == Detail::Messages {
                front_end_lines::observation(lines, &o.address, &o.body);
            }
            let epoch = o.address.epoch;
            let message = Message {
                stream: o.address.stream,
                span: o.address.span,
                body: o.body,
            };
            depth.observe(&message, &mut |d: Message<IntervalDepth>| {
                depth_line(lines, epoch, &d)
            });
        }
        Said::Discontinuity(d) => front_end_lines::discontinuity(
            lines,
            &d.address,
            &front_end_lines::Discontinuity {
                cause: match d.body.cause {
                    Cause::Capture(cause) => front_end_lines::Cause::Capture(cause),
                    Cause::NotTaken => front_end_lines::Cause::NotTaken,
                    Cause::EpochEnded => front_end_lines::Cause::EpochEnded,
                },
                frames: d.body.frames,
                cancelled_flushed: d.body.cancelled_flushed,
                beams_flushed: d.body.beams_flushed,
            },
        ),
    }
}

/// `front_end_depth` for an interval of the observations' stream in `epoch`.
fn depth_line<F: Write>(lines: &mut Lines<F>, epoch: EpochId, d: &Message<IntervalDepth>) {
    front_end_lines::depth(
        lines,
        &Address {
            stream: d.stream,
            epoch,
            span: d.span,
        },
        &d.body,
    );
}
