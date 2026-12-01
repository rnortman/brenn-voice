//! The front end and the wake scoring over its rings, built from the flags,
//! as one consumer.

use std::fmt;
use std::io::Write;

use aec_beams_front_end::replay::{Recorded, Replayed};
use aec_beams_front_end::{Announcement, Follow, FrontArgs, FrontEnd};
use aec_beams_pipeline::{PipelineError, Rings, Said as FrontSaid};
use block_relay::{Consumer, Handed};
use brenn_stage::{Addressed, StreamKey};
use event_lines::Lines;
use openwakeword::{ChunkScore, OWW_SAMPLE_RATE_HZ, OWW_TIMING, OwwModels, WAKE_HEARD_SAMPLES};
use wake_claim::Direction;
use wake_scoring_pipeline::{
    Clipped, Config, Crossing, Reset, Said, Scored, Scoring, ScoringError, Word,
};

use crate::flags::WakeArgs;

/// Why a [`WakeFrontEnd`] refused what it was handed.
#[derive(Debug)]
pub enum WakeError {
    /// The front end's pipeline refused.
    Pipeline(PipelineError),
    /// The wake scoring failed.
    Scoring(ScoringError),
    /// A block longer than the retention lets the scoring read whole:
    /// `frames` is its length and `least` the least `--retain-frames` that
    /// takes a block of that length, frames of the captured stream's clock.
    BlockTooLong {
        frames: u64,
        retain_frames: usize,
        least: u64,
    },
}

impl fmt::Display for WakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pipeline(error) => error.fmt(f),
            Self::Scoring(error) => write!(f, "the wake scoring: {error}"),
            Self::BlockTooLong {
                frames,
                retain_frames,
                least,
            } => write!(
                f,
                "a block of {frames} frames is longer than --retain-frames {retain_frames} \
                 lets the wake scoring read; a block of that length needs --retain-frames \
                 {least} or more"
            ),
        }
    }
}

impl std::error::Error for WakeError {}

/// The front end `front` configures over the recorded stream, and the wake
/// scoring `wake` configures over its rings on `models`: every beam scored
/// and claiming, and microphone `wake.mic` of the captured microphones
/// scored and not claiming. Its lines go on `lines`, the front end's.
///
/// The beams' stream is `front.beams_stream_key` with one
/// [`Direction::FixedBeam`] per beam angle in order; the microphones' stream
/// is the recorded stream's key with `front.array_mics` channels, the
/// pipeline's captured microphones. Both are put on the recorded clock: the
/// canceller and the beams keep the capture's clock, epoch and indices, as
/// the pipeline's configuration states, and this is the one place the
/// wiring relies on it.
///
/// `Err` is a usage error's text, and nothing has been written: a
/// `--wake-mic` not below `--array-mics`; a recorded rate other than the
/// scorer's; whatever the front end refuses to build; a `--retain-frames`
/// not above the stages' lags plus [`WAKE_HEARD_SAMPLES`], under which no
/// block could be taken; and whatever the scoring refuses.
pub fn build<F: Write>(
    front: &FrontArgs,
    wake: &WakeArgs,
    models: OwwModels,
    recorded: &Recorded<'_>,
    lines: Lines<F>,
) -> Result<WakeFrontEnd<F>, String> {
    if wake.mic >= front.array_mics {
        return Err(format!(
            "--wake-mic {} is not below --array-mics {}",
            wake.mic, front.array_mics
        ));
    }
    let rate_hz = recorded.clock.nominal_hz.get();
    if rate_hz != OWW_SAMPLE_RATE_HZ {
        return Err(format!(
            "the wake scoring takes a stream at {OWW_SAMPLE_RATE_HZ} Hz and the recorded \
             stream is at {rate_hz} Hz"
        ));
    }
    let built =
        aec_beams_front_end::build(front, recorded.captured, recorded.clock, recorded.spec)?;
    let (front_end, announcement) = built.start(recorded.epoch, lines);
    let started = announcement.started(None);
    let lags = started.canceller_timing.lag + started.beams_timing.lag;
    let retain_frames = front.retain_frames as u64;
    if retain_frames <= lags + WAKE_HEARD_SAMPLES {
        return Err(format!(
            "--retain-frames {retain_frames} takes no block with the wake flags: it must be at \
             least the stages' lags ({lags} frames) plus WAKE_HEARD_SAMPLES \
             ({WAKE_HEARD_SAMPLES}) plus the frames of the longest block handed"
        ));
    }

    let angles_rad = front.beam_angles_rad();
    let directions: Vec<Direction> = angles_rad
        .iter()
        .map(|&angle| Direction::FixedBeam { angle })
        .collect();
    let beams = StreamKey(front.beams_stream_key);
    let mics = recorded.captured;
    let config = Config {
        words: &[Word {
            name: &wake.word,
            threshold: wake.threshold,
        }],
        gain: wake.gain(),
        beams,
        beams_clock: recorded.clock,
        beam_directions: &directions,
        mics,
        mics_clock: recorded.clock,
        mics_channels: front.array_mics,
        mic: wake.mic,
    };
    let mut scoring = Scoring::new(config, models).map_err(|e| format!("the wake scoring: {e}"))?;
    scoring
        .epoch_began(recorded.clock.id, recorded.epoch, &mut |_: Said<'_>| {})
        .expect("a scoring with no epoch takes its first on a clock it scores");
    Ok(WakeFrontEnd {
        front: front_end,
        announcement,
        scoring,
        wake: wake.clone(),
        angles_rad,
        beams,
        mics,
        clock: recorded.clock.id,
        epoch: recorded.epoch,
        retain_frames: front.retain_frames,
        longest_block: retain_frames - lags - WAKE_HEARD_SAMPLES,
        lags,
    })
}

/// The front end and the wake scoring behind it: a block, gap or loss is
/// handed to the front end's pipeline, and the scoring reads the beams and
/// the captured microphones inside the same call, wherever frames were
/// written, and is told every discontinuity the pipeline says.
///
/// Its lines are the front end's, on one writer: each wake line among the
/// front end's lines at the point it was said, the front end's line of a
/// discontinuity before the scoring's `wake_reset` lines of it, one per
/// scored stream over the same span. A `--front-end-lines` choice governs
/// the front end's observation lines only.
///
/// A block longer than the retention lets the scoring read whole is refused
/// before anything changes: between two showings of the rings a ring's end
/// advances by at most the block's length plus the stages' lags, and a
/// claim's span reaches [`WAKE_HEARD_SAMPLES`] back from a chunk's end, so
/// a block of at most `--retain-frames` less both keeps every claim's span
/// held.
///
/// **Clocks.** Both scored streams are on the captured stream's clock in the
/// one epoch it is told at construction, and it is told no other. The beams
/// keep the capture's clock, epoch and indices, so the span of a
/// discontinuity the pipeline addresses to the captured stream is the same
/// indices of the beams' stream; this is the one place the consumer relies
/// on it. Every line carries its stream, that epoch and its span; `ts_ms` is
/// the host's wall clock.
pub struct WakeFrontEnd<F: Write> {
    front: FrontEnd<F>,
    announcement: Announcement,
    scoring: Scoring,
    wake: WakeArgs,
    angles_rad: Vec<f32>,
    beams: StreamKey,
    mics: StreamKey,
    clock: brenn_stage::ClockId,
    epoch: brenn_stage::EpochId,
    retain_frames: usize,
    /// The longest block taken, in frames of the captured stream's clock.
    longest_block: u64,
    /// The stages' lags together, in frames of the captured stream's clock.
    lags: u64,
}

impl<F: Write> WakeFrontEnd<F> {
    /// `wake_scoring_started`: the scoring's configuration.
    fn wake_started<W: Write>(&self, out: &mut Lines<W>) {
        let words = [wake_lines::Word {
            name: &self.wake.word,
            threshold: self.wake.threshold,
        }];
        let streams = [
            wake_lines::Stream {
                key: self.beams,
                clock: self.clock,
                epoch: self.epoch,
                role: wake_lines::Role::Beams {
                    angles_rad: &self.angles_rad,
                },
            },
            wake_lines::Stream {
                key: self.mics,
                clock: self.clock,
                epoch: self.epoch,
                role: wake_lines::Role::Mic {
                    channel: self.wake.mic,
                },
            },
        ];
        wake_lines::started(
            out,
            &wake_lines::Started {
                words: &words,
                gain_db: self.wake.gain_db,
                rate_hz: OWW_SAMPLE_RATE_HZ,
                timing: OWW_TIMING,
                heard_frames: WAKE_HEARD_SAMPLES,
                streams: &streams,
            },
        );
    }
}

impl<F: Write + Send + 'static> Consumer for WakeFrontEnd<F> {
    type Error = WakeError;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), WakeError> {
        if let Handed::Block(block) = &handed {
            let frames = block.frames() as u64;
            if frames > self.longest_block {
                return Err(WakeError::BlockTooLong {
                    frames,
                    retain_frames: self.retain_frames,
                    least: self.lags + WAKE_HEARD_SAMPLES + frames,
                });
            }
        }
        let mut follower = Scorer {
            scoring: &mut self.scoring,
            beams: self.beams,
            mics: self.mics,
            failed: None,
        };
        let handed = self.front.handed_with(handed, &mut follower);
        if let Some(error) = follower.failed {
            return Err(WakeError::Scoring(error));
        }
        handed.map_err(WakeError::Pipeline)
    }

    fn spent(&mut self, frames: u64, spent_us: u64) {
        self.front.spent(frames, spent_us);
    }

    /// The front end's finish. The scoring has nothing to finish: a trailing
    /// partial chunk is not scored.
    fn finish(&mut self) {
        self.front.finish();
    }
}

impl<F: Write + Send + 'static> Replayed for WakeFrontEnd<F> {
    /// `front_end_started` without `queue_blocks`, then
    /// `wake_scoring_started`.
    fn started<W: Write>(&self, out: &mut Lines<W>) {
        front_end_lines::started(out, &self.announcement.started(None));
        self.wake_started(out);
    }

    fn lines_failed(&self) -> bool {
        self.front.lines_failed()
    }
}

/// The scoring behind the pipeline inside one call: the beams then the
/// captured microphones read at every showing of the rings, and both streams
/// told of each discontinuity, in that order. The first failure is kept and
/// nothing is done after it.
struct Scorer<'a> {
    scoring: &'a mut Scoring,
    beams: StreamKey,
    mics: StreamKey,
    failed: Option<ScoringError>,
}

impl<F: Write> Follow<F> for Scorer<'_> {
    fn wrote(&mut self, rings: Rings<'_>, lines: &mut Lines<F>) {
        if self.failed.is_some() {
            return;
        }
        let mut sink = |said: Said<'_>| say(lines, said);
        let scored = self
            .scoring
            .score(rings.beams, &mut sink)
            .and_then(|()| self.scoring.score(rings.captured_mics, &mut sink));
        if let Err(error) = scored {
            self.failed = Some(error);
        }
    }

    fn said(&mut self, said: &FrontSaid, lines: &mut Lines<F>) {
        if self.failed.is_some() {
            return;
        }
        let FrontSaid::Discontinuity(discontinuity) = said else {
            return;
        };
        let span = discontinuity.address.span;
        let mut sink = |said: Said<'_>| say(lines, said);
        let told = self
            .scoring
            .discontinuity(self.beams, span, &mut sink)
            .and_then(|()| self.scoring.discontinuity(self.mics, span, &mut sink));
        if let Err(error) = told {
            self.failed = Some(error);
        }
    }
}

/// One thing the scoring said, as its line. Each body is taken apart whole,
/// so a field the scoring's bodies gain does not compile here until its line
/// carries it.
fn say<F: Write>(lines: &mut Lines<F>, said: Said<'_>) {
    match said {
        Said::Score(Addressed {
            address,
            body:
                Scored {
                    word,
                    channel,
                    score,
                },
        }) => wake_lines::score(
            lines,
            &Addressed {
                address,
                body: wake_lines::Score {
                    channel,
                    word,
                    score: match score {
                        ChunkScore::Warmup => None,
                        ChunkScore::Score(score) => Some(score),
                    },
                },
            },
        ),
        Said::Claim(c) => wake_lines::claim(lines, &c),
        Said::Crossing(Addressed {
            address,
            body:
                Crossing {
                    word,
                    channel,
                    score,
                    wake_end,
                },
        }) => wake_lines::crossing(
            lines,
            &Addressed {
                address,
                body: wake_lines::Crossing {
                    channel,
                    word,
                    score,
                    wake_end,
                },
            },
        ),
        Said::Clipped(Addressed {
            address,
            body: Clipped { channel, samples },
        }) => wake_lines::clipped(
            lines,
            &Addressed {
                address,
                body: wake_lines::Clipped { channel, samples },
            },
        ),
        Said::Reset(Addressed {
            address,
            body: Reset,
        }) => wake_lines::reset(
            lines,
            &Addressed {
                address,
                body: wake_lines::Reset,
            },
        ),
    }
}
