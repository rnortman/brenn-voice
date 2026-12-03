//! The pipeline built from the flags, and the consumer that hands it blocks,
//! gaps and losses and passes what it says to the interval figures and to
//! the front end's own lines.
//!
//! Wiring only: the figures are the meters', the lines are
//! `front_end_lines`', the stages are the pipeline's.

use std::io::Write;

use aec_beams_pipeline::{Cause, Config, Pipeline, PipelineError, Rings, Said, Tap};
use audio_input::StreamSpec;
use block_relay::{Consumer, Handed};
use brenn_acoustics::array::LineArray;
use brenn_acoustics::kalman_echo::KalmanConfig;
use brenn_stage::{Addressed, ClockSpec, EpochId, MessageSink, StreamKey, Timing};
use event_lines::Lines;
use front_end_figures::{DepthMeter, IntervalDepth, SpendMeter};
use front_end_lines::{Detail, Started};

use crate::flags::FrontArgs;

/// The figures' interval, in seconds of the captured stream's clock at its
/// nominal rate: every process that runs this front end reads this one.
pub const FIGURES_INTERVAL_SECONDS: u64 = 10;

/// [`FIGURES_INTERVAL_SECONDS`] as a count of frames of `clock` at its
/// nominal rate: a duration only at that rate, and only where no break lies
/// inside.
pub fn figures_interval_frames(clock: ClockSpec) -> u64 {
    u64::from(clock.nominal_hz.get()) * FIGURES_INTERVAL_SECONDS
}

/// A front end built before anything is opened: its pipeline over the
/// captured stream, and what `front_end_started` states of it.
pub struct Built {
    pipeline: Pipeline,
    clock: ClockSpec,
    captured: StreamKey,
    array: LineArray,
    front: FrontArgs,
}

/// The pipeline `front` configures over the stream `spec` of key `captured`
/// on `clock`: its three keys on that clock. `clock` and `captured` are the
/// captured stream's, configuration or a record's statement, never minted
/// here. `Err` is a usage error's text: an array, a stage or a retention the
/// pipeline refuses, equal keys, or a stream without the reference or a
/// configured microphone.
pub fn build(
    front: &FrontArgs,
    captured: StreamKey,
    clock: ClockSpec,
    spec: StreamSpec<'_>,
) -> Result<Built, String> {
    let array = LineArray::new(front.array_mics, front.array_spacing_frames).map_err(|e| {
        format!(
            "--array-mics {} --array-spacing-frames {}: {e}",
            front.array_mics, front.array_spacing_frames
        )
    })?;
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
        reference_block: front.reference_block_frames,
        reference_floor: front.reference_floor,
    };
    let pipeline = Pipeline::new(config, spec).map_err(|e| format!("the front end: {e}"))?;
    Ok(Built {
        pipeline,
        clock,
        captured,
        array,
        front: front.clone(),
    })
}

impl Built {
    /// The canceller's and the beams' lags together, in frames of the
    /// captured stream's clock: how far the beams' written end trails the
    /// captured stream's.
    pub fn lags(&self) -> u64 {
        self.pipeline.canceller_timing().lag + self.pipeline.beams_timing().lag
    }

    /// The consumer: the pipeline told `epoch` of the captured stream's
    /// clock, minted where counting started (live) or read from the record
    /// (a replay), and no other; its per-frame lines on `lines`; its figures
    /// over [`figures_interval_frames`] of that clock. With it, what
    /// `front_end_started` states.
    pub fn start<F: Write>(self, epoch: EpochId, lines: Lines<F>) -> (FrontEnd<F>, Announcement) {
        let Built {
            pipeline,
            clock,
            captured,
            array,
            front,
        } = self;
        let announcement = Announcement {
            clock,
            epoch,
            captured,
            reference_timing: pipeline.reference_timing(),
            canceller: pipeline.canceller_config(),
            canceller_timing: pipeline.canceller_timing(),
            array,
            beams_timing: pipeline.beams_timing(),
            front,
        };
        let consumer = FrontEnd::new(
            pipeline,
            captured,
            epoch,
            array.mics(),
            figures_interval_frames(clock),
            announcement.front.lines,
            lines,
        );
        (consumer, announcement)
    }
}

/// What `front_end_started` states of a front end: the configuration its
/// pipeline was built with and the timings it reports, the captured stream's
/// key and clock and the epoch it was told, and the flags' choices for its
/// lines.
#[derive(Clone)]
pub struct Announcement {
    clock: ClockSpec,
    epoch: EpochId,
    captured: StreamKey,
    reference_timing: Timing,
    canceller: KalmanConfig,
    canceller_timing: Timing,
    array: LineArray,
    beams_timing: Timing,
    front: FrontArgs,
}

impl Announcement {
    /// What `front_end_started` states, with `queue_blocks` the queue
    /// between the capture and the front end, `None` where none stands
    /// between them.
    pub fn started(&self, queue_blocks: Option<usize>) -> Started<'_> {
        Started {
            clock: self.clock,
            epoch: self.epoch,
            captured: self.captured,
            cancelled: StreamKey(self.front.cancelled_stream_key),
            beams: StreamKey(self.front.beams_stream_key),
            reference_block: self.front.reference_block_frames,
            reference_floor: self.front.reference_floor,
            reference_timing: self.reference_timing,
            canceller: self.canceller,
            canceller_timing: self.canceller_timing,
            array: self.array,
            beam_angles_deg: &self.front.beam_angles_deg,
            beams_timing: self.beams_timing,
            retain_frames: self.front.retain_frames,
            queue_blocks,
            detail: self.front.lines,
            lines_out: &self.front.lines_out,
        }
    }
}

/// The front end's consumer: hands each block, gap and loss to the pipeline,
/// each observation to the depth meter, each block's time to the spend
/// meter, and writes what they say as the front end's per-frame lines.
///
/// **Clocks.** The three streams are on the captured stream's clock in the
/// one epoch it is told at construction, and it is told no other. Every line
/// it writes about frames carries the stream, that epoch and the span.
/// `spent_us` is its caller's host's monotonic time.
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
    /// `pipeline`, fresh, told `epoch` of the captured stream's clock; meters
    /// of `mics` microphones over `interval_frames` frames of that clock;
    /// lines as `detail` says, on `lines`.
    fn new(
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

    /// A write to its lines has failed, and no line after it was written.
    pub fn lines_failed(&self) -> bool {
        self.lines.failed()
    }

    /// As [`Consumer::handed`], with `follow` behind the pipeline: shown the
    /// rings wherever the pipeline wrote frames, and told each thing the
    /// pipeline says after the front end has written its own line of it.
    /// What the front end writes is what `handed` writes; the follower's
    /// lines go among them, on the same writer.
    pub fn handed_with(
        &mut self,
        handed: Handed<'_>,
        follow: &mut impl Follow<F>,
    ) -> Result<(), PipelineError> {
        let FrontEnd {
            pipeline,
            depth,
            lines,
            detail,
            ..
        } = self;
        let mut tap = Followed {
            lines,
            depth,
            detail: *detail,
            follow,
        };
        match handed {
            Handed::Block(block) => pipeline.block(&block, &mut tap),
            Handed::Gap(gap) => pipeline.gap(&gap, &mut tap),
            Handed::NotTaken(span) => pipeline.not_taken(span, &mut tap),
        }
    }

    /// As [`Consumer::finish`], with `follow` first: `follow` is called once
    /// with the four rings as they stand and the front end's lines, and then
    /// the front end writes its last depth and time lines, after whatever
    /// `follow` wrote.
    ///
    /// **Clocks.** As [`Follow::wrote`]: each ring is frames of its stream's
    /// clock in the front end's one epoch. Nothing was written to them since
    /// the last showing: they hold what was held after the last thing
    /// handed, and after a loss of known length nothing before the index
    /// after it.
    pub fn finish_with(&mut self, follow: impl FnOnce(Rings<'_>, &mut Lines<F>)) {
        follow(self.pipeline.rings(), &mut self.lines);
        let lines = &mut self.lines;
        self.depth
            .finish(&mut |d: Addressed<IntervalDepth>| front_end_lines::depth(lines, &d));
        if let Some(spend) = self.spend.finish() {
            front_end_lines::time(&mut self.lines, self.captured, self.epoch, &spend);
        }
    }
}

/// What runs behind the front end's pipeline inside one
/// [`FrontEnd::handed_with`]: shown the rings wherever frames were written,
/// told each thing the pipeline says after the front end has written its own
/// line of it, and given the front end's lines to write on.
///
/// **Clocks.** As [`Tap`]: each ring is frames of its stream's clock in the
/// front end's one epoch, and what one call of `wrote` shows is of that
/// epoch. The lines' `ts_ms` is the host's wall clock.
pub trait Follow<F: Write> {
    /// Frames were written to the rings and every one of them is held.
    fn wrote(&mut self, rings: Rings<'_>, lines: &mut Lines<F>);
    /// The pipeline said `said`, and the front end has written its line.
    fn said(&mut self, said: &Said, lines: &mut Lines<F>);
}

/// The follower of [`Consumer::handed`]: it reads nothing and writes nothing.
impl<F: Write> Follow<F> for () {
    fn wrote(&mut self, _: Rings<'_>, _: &mut Lines<F>) {}
    fn said(&mut self, _: &Said, _: &mut Lines<F>) {}
}

/// The pipeline's tap inside one [`FrontEnd::handed_with`]: the front end's
/// lines and meters, then the follower.
struct Followed<'a, F: Write, W: Follow<F>> {
    lines: &'a mut Lines<F>,
    depth: &'a mut DepthMeter,
    detail: Detail,
    follow: &'a mut W,
}

impl<F: Write, W: Follow<F>> MessageSink<Said> for Followed<'_, F, W> {
    fn emit(&mut self, said: Said) {
        say(self.lines, self.depth, self.detail, said);
        self.follow.said(&said, self.lines);
    }
}

impl<F: Write, W: Follow<F>> Tap for Followed<'_, F, W> {
    fn wrote(&mut self, rings: Rings<'_>) {
        self.follow.wrote(rings, self.lines);
    }
}

impl<F: Write + Send + 'static> Consumer for FrontEnd<F> {
    type Error = PipelineError;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), PipelineError> {
        self.handed_with(handed, &mut ())
    }

    fn spent(&mut self, frames: u64, spent_us: u64) {
        if let Some(spend) = self.spend.add(frames, spent_us) {
            front_end_lines::time(&mut self.lines, self.captured, self.epoch, &spend);
        }
    }

    fn finish(&mut self) {
        self.finish_with(|_, _| {});
    }
}

/// One thing the pipeline said, as lines: its own line as [`said_line`]
/// writes it, and an observation into the depth meter, whose closed
/// intervals are `front_end_depth`.
fn say<F: Write>(lines: &mut Lines<F>, depth: &mut DepthMeter, detail: Detail, said: Said) {
    said_line(lines, detail, &said);
    if let Said::Observation(o) = said {
        depth.observe(&o, &mut |d: Addressed<IntervalDepth>| {
            front_end_lines::depth(lines, &d)
        });
    }
}

/// One thing the pipeline said, as its own line: an observation as
/// `front_end_observation` and a block of the reference's as
/// `front_end_reference` when `detail` is [`Detail::Messages`], and nothing
/// otherwise; a discontinuity as `front_end_discontinuity` under every
/// `detail`. No figure: the depth meter is [`FrontEnd`]'s.
///
/// **Clocks.** Each line carries the message's full address, as said;
/// nothing is re-stamped, and nothing is assumed of one call against the
/// next.
pub fn said_line<F: Write>(lines: &mut Lines<F>, detail: Detail, said: &Said) {
    match said {
        Said::Reference(r) => {
            if detail == Detail::Messages {
                front_end_lines::reference(lines, r);
            }
        }
        Said::Observation(o) => {
            if detail == Detail::Messages {
                front_end_lines::observation(lines, o);
            }
        }
        Said::Discontinuity(d) => front_end_lines::discontinuity(
            lines,
            &Addressed {
                address: d.address,
                body: front_end_lines::Discontinuity {
                    cause: match d.body.cause {
                        Cause::Capture(cause) => front_end_lines::Cause::Capture(cause),
                        Cause::NotTaken => front_end_lines::Cause::NotTaken,
                        Cause::EpochEnded => front_end_lines::Cause::EpochEnded,
                    },
                    frames: d.body.frames,
                    cancelled_flushed: d.body.cancelled_flushed,
                    beams_flushed: d.body.beams_flushed,
                },
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use audio_input::{ChannelRole, InputBlock, SampleFormat};
    use brenn_stage::{ClockId, FrameSource, Span};

    use super::*;

    const ROLES: [ChannelRole; 3] = [
        ChannelRole::PlaybackReference,
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
    ];

    fn clock() -> ClockSpec {
        ClockSpec {
            id: ClockId(3),
            nominal_hz: NonZeroU32::new(16_000).unwrap(),
        }
    }

    fn args() -> FrontArgs {
        FrontArgs {
            cancelled_stream_key: 8,
            beams_stream_key: 9,
            canceller_partitions: 1,
            canceller_drift: 0.99,
            array_mics: 2,
            array_spacing_frames: 1.0,
            beam_angles_deg: vec![90.0],
            retain_frames: 1000,
            reference_block_frames: 256,
            reference_floor: 1e-6,
            lines: Detail::Summary,
            lines_out: "front.jsonl".to_owned(),
        }
    }

    fn spec() -> StreamSpec<'static> {
        StreamSpec::new(16_000, SampleFormat::S16Le, &ROLES).unwrap()
    }

    #[test]
    fn the_interval_is_ten_seconds_of_the_clock_s_frames() {
        assert_eq!(figures_interval_frames(clock()), 160_000);
    }

    #[test]
    fn the_announcement_states_the_build_and_the_queue_given() {
        let built = build(&args(), StreamKey(7), clock(), spec()).unwrap();
        let (_front, announcement) = built.start(EpochId(0x42), Lines::new("test", Vec::new()));
        let started = announcement.started(None);
        assert_eq!(started.clock, clock());
        assert_eq!(started.epoch, EpochId(0x42));
        assert_eq!(started.captured, StreamKey(7));
        assert_eq!(started.cancelled, StreamKey(8));
        assert_eq!(started.beams, StreamKey(9));
        assert_eq!(started.beam_angles_deg, &[90.0]);
        assert_eq!(started.retain_frames, 1000);
        assert_eq!(started.reference_block, 256);
        assert_eq!(started.reference_floor, 1e-6);
        assert_eq!(
            started.reference_timing,
            Timing {
                lag: 255,
                context: 0
            }
        );
        assert_eq!(started.queue_blocks, None);
        assert_eq!(started.lines_out, "front.jsonl");
        assert_eq!(announcement.started(Some(4)).queue_blocks, Some(4));
    }

    #[test]
    fn the_lags_before_a_start_are_the_two_timings_the_announcement_states() {
        let built = build(&args(), StreamKey(7), clock(), spec()).unwrap();
        let lags = built.lags();
        let (_front, announcement) = built.start(EpochId(0x42), Lines::new("test", Vec::new()));
        let copy = announcement.clone();
        let started = copy.started(None);
        assert!(lags > 0);
        assert_eq!(
            lags,
            started.canceller_timing.lag + started.beams_timing.lag
        );
    }

    /// What a follower was shown: the beams' held span at each showing.
    #[derive(Default)]
    struct Shown(Vec<Span>);

    impl<F: Write> Follow<F> for Shown {
        fn wrote(&mut self, rings: Rings<'_>, _: &mut Lines<F>) {
            self.0.push(rings.beams.held());
        }
        fn said(&mut self, _: &Said, _: &mut Lines<F>) {}
    }

    /// A front end of [`args`] handed two blocks of 800 frames of a tone on
    /// every channel, its time spent stated, and what it was shown.
    fn handed_two_blocks() -> (FrontEnd<Vec<u8>>, Shown) {
        handed_two_blocks_with(&args())
    }

    /// As [`handed_two_blocks`], of a front end of `front`.
    fn handed_two_blocks_with(front: &FrontArgs) -> (FrontEnd<Vec<u8>>, Shown) {
        let built = build(front, StreamKey(7), clock(), spec()).unwrap();
        let (mut front, _) = built.start(EpochId(0x42), Lines::new("test", Vec::new()));
        let mut shown = Shown::default();
        let bytes: Vec<u8> = (0..800 * ROLES.len())
            .map(|i| (((i / ROLES.len()) as f32 * 0.3).sin() * 8_000.0) as i16)
            .flat_map(i16::to_le_bytes)
            .collect();
        for first in [0, 800] {
            let block = InputBlock::new(spec(), first, &bytes).unwrap();
            front.handed_with(Handed::Block(block), &mut shown).unwrap();
            front.spent(800, 100);
        }
        (front, shown)
    }

    /// The events written on `front`'s lines so far.
    fn events(front: &mut FrontEnd<Vec<u8>>) -> Vec<String> {
        let out = std::mem::replace(&mut front.lines, Lines::new("test", Vec::new()));
        String::from_utf8(out.into_inner())
            .unwrap()
            .lines()
            .map(|l| {
                let v: serde_json::Value = serde_json::from_str(l).unwrap();
                v["event"].as_str().unwrap().to_owned()
            })
            .collect()
    }

    #[test]
    fn finish_with_shows_the_last_rings_once_before_the_closing_lines() {
        let (mut front, shown) = handed_two_blocks();
        let last = *shown.0.last().expect("a block was shown");
        assert!(!last.is_empty());
        let before = events(&mut front);
        let mut calls = 0;
        front.finish_with(|rings, lines| {
            calls += 1;
            assert_eq!(rings.beams.held(), last);
            lines.emit("followed", &());
        });
        assert_eq!(calls, 1);
        let after = events(&mut front);
        assert_eq!(after[0], "followed");
        assert!(after.len() > 1, "{after:?}");
        assert!(
            after[1..]
                .iter()
                .all(|e| e == "front_end_depth" || e == "front_end_time"),
            "{before:?} then {after:?}"
        );

        let (mut plain, _) = handed_two_blocks();
        events(&mut plain);
        plain.finish();
        assert_eq!(events(&mut plain), after[1..]);
    }

    /// 1 600 frames of a tone on the reference in blocks of 256: six
    /// `front_end_reference` lines under `messages`, each active, and none
    /// under `summary`.
    #[test]
    fn the_reference_s_lines_are_written_under_messages_only() {
        let (mut summary, _) = handed_two_blocks();
        assert!(
            !events(&mut summary)
                .iter()
                .any(|e| e == "front_end_reference"),
            "summary"
        );
        let messages = FrontArgs {
            lines: Detail::Messages,
            ..args()
        };
        let (mut front, _) = handed_two_blocks_with(&messages);
        let out = std::mem::replace(&mut front.lines, Lines::new("test", Vec::new()));
        let references: Vec<serde_json::Value> = String::from_utf8(out.into_inner())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
            .filter(|v| v["event"] == "front_end_reference")
            .collect();
        assert_eq!(references.len(), 1_600 / 256);
        for (k, line) in references.iter().enumerate() {
            assert_eq!(line["stream_key"], 7);
            assert_eq!(line["epoch_id"], "0000000000000042");
            assert_eq!(line["start_frame"], 256 * k as u64);
            assert_eq!(line["end_frame"], 256 * (k as u64 + 1));
            assert_eq!(line["active"], true, "{line}");
        }
    }

    #[test]
    fn a_front_end_the_pipeline_refuses_is_a_usage_text() {
        let refused = build(&args(), StreamKey(8), clock(), spec()).err().unwrap();
        assert!(refused.starts_with("the front end: "), "{refused}");
        let mut wide = args();
        wide.array_spacing_frames = 0.0;
        let refused = build(&wide, StreamKey(7), clock(), spec()).err().unwrap();
        assert!(
            refused.starts_with("--array-mics 2 --array-spacing-frames 0: "),
            "{refused}"
        );
        for reference in [
            FrontArgs {
                reference_block_frames: 0,
                ..args()
            },
            FrontArgs {
                reference_floor: -1e-6,
                ..args()
            },
        ] {
            let refused = build(&reference, StreamKey(7), clock(), spec())
                .err()
                .unwrap();
            assert!(
                refused.starts_with("the front end: the reference's activity: "),
                "{refused}"
            );
        }
    }
}
