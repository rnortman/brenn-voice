//! The front end and the wake scoring over its rings, built from the flags,
//! as one consumer.

use std::fmt;
use std::io::Write;

use aec_beams_front_end::replay::Replayed;
use aec_beams_front_end::{Follow, FrontArgs, FrontEnd};
use aec_beams_pipeline::{PipelineError, Rings, Said as FrontSaid};
use audio_input::StreamSpec;
use block_relay::{Consumer, Handed};
use brenn_stage::{Addressed, ClockSpec, EpochId, FrameSource, Message, StreamKey};
use event_lines::Lines;
use openwakeword::{
    ChunkScore, OWW_SAMPLE_RATE_HZ, OWW_TIMING, OwwModels, REFRACTORY_SAMPLES, WAKE_HEARD_SAMPLES,
};
use wake_arbiter::{OneSource, Ruling, SourceId, Sourced};
use wake_claim::Direction;
use wake_policy::{Meaning, Pending, Policy, PolicyError, Said as PolicySaid, WordPolicy};
use wake_scoring_pipeline::{
    Clipped, Config, Crossing, Reset, Said, Scored, Scoring, ScoringError, Word,
};

use crate::flags::{DecideArgs, MeaningArg, WakeArgs, WakeConfig};

/// Claims the wake policy holds pending at most. [`build`] refuses a deciding
/// under which more could pend ([`most_pending`]).
const PENDING_CLAIMS: usize = 64;

/// Why a [`WakeFrontEnd`] refused what it was handed.
#[derive(Debug)]
pub enum WakeError {
    /// The front end's pipeline refused.
    Pipeline(PipelineError),
    /// The wake scoring failed.
    Scoring(ScoringError),
    /// The wake policy refused a claim, a bound or a discontinuity.
    Policy(PolicyError),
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
            Self::Policy(error) => write!(f, "the wake policy: {error}"),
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

/// The front end `front` configures over the captured stream `spec` of key
/// `captured` on `clock`, and the wake scoring `wake.scoring` configures
/// over its rings on `models`: every beam scored and claiming, and
/// microphone `wake.scoring.mic` of the captured microphones scored and not
/// claiming. Built
/// before anything is opened; [`Built::start`] makes the consumer.
///
/// The beams' stream is `front.beams_stream_key` with one
/// [`Direction::FixedBeam`] per beam angle in order; the microphones' stream
/// is `captured` with `front.array_mics` channels, the pipeline's captured
/// microphones. Both are put on `clock`: the canceller and the beams keep the
/// capture's clock, epoch and indices, as the pipeline's configuration
/// states, and this is the one place the wiring relies on it. `captured` and
/// `clock` are the captured stream's, configuration or a record's statement,
/// never minted here.
///
/// With `wake.deciding`, every claim is handed to a wake policy of the one
/// word `wake.scoring.word` names, as `wake.deciding` describes it, and
/// every request it says to the arbiter for its source; without it, claims
/// are written and nothing is decided.
///
/// `Err` is a usage error's text, and nothing has been written: a
/// `--wake-mic` not below `--array-mics`; a captured rate other than the
/// scorer's; whatever the front end refuses to build; a `--retain-frames`
/// not above the stages' lags plus [`WAKE_HEARD_SAMPLES`], under which no
/// block could be taken; whatever the scoring refuses; whatever the policy
/// refuses; and a deciding under which the policy could be handed more
/// claims pending than it holds ([`most_pending`]).
pub fn build(
    front: &FrontArgs,
    wake: &WakeConfig,
    models: OwwModels,
    captured: StreamKey,
    clock: ClockSpec,
    spec: StreamSpec<'_>,
) -> Result<Built, String> {
    let WakeConfig {
        scoring: wake,
        deciding,
    } = wake;
    if wake.mic >= front.array_mics {
        return Err(format!(
            "--wake-mic {} is not below --array-mics {}",
            wake.mic, front.array_mics
        ));
    }
    let rate_hz = clock.nominal_hz.get();
    if rate_hz != OWW_SAMPLE_RATE_HZ {
        return Err(format!(
            "the wake scoring takes a stream at {OWW_SAMPLE_RATE_HZ} Hz and the captured \
             stream is at {rate_hz} Hz"
        ));
    }
    let front_built = aec_beams_front_end::build(front, captured, clock, spec)?;
    let lags = front_built.lags();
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
    let config = Config {
        words: &[Word {
            name: &wake.word,
            threshold: wake.threshold,
        }],
        gain: wake.gain(),
        beams,
        beams_clock: clock,
        beam_directions: &directions,
        mics: captured,
        mics_clock: clock,
        mics_channels: front.array_mics,
        mic: wake.mic,
    };
    let scoring = Scoring::new(config, models).map_err(|e| format!("the wake scoring: {e}"))?;
    let decide = deciding.as_ref().map(|d| Decide::of(wake, d)).transpose()?;
    if let Some(decide) = &decide {
        let most = most_pending(
            directions.len() as u64,
            decide.saying_frames,
            scoring.timing().lag,
            retain_frames - WAKE_HEARD_SAMPLES,
        );
        if most > PENDING_CLAIMS as u64 {
            return Err(format!(
                "--wake-saying-frames {} with {} beams and --retain-frames {retain_frames} \
                 could leave {most} claims pending, more than the wake policy's \
                 {PENDING_CLAIMS}",
                decide.saying_frames,
                directions.len(),
            ));
        }
    }
    Ok(Built {
        front: front_built,
        scoring,
        decide,
        wake: wake.clone(),
        angles_rad,
        beams,
        mics: captured,
        clock,
        retain_frames: front.retain_frames,
        longest_block: retain_frames - lags - WAKE_HEARD_SAMPLES,
        lags,
    })
}

/// The most claims the wake policy can hold pending when `beams` beams claim,
/// with a saying of `saying_frames`, the scorer's `lag`, and a beams' ring
/// whose end advances by at most `advance` between two showings, all frames
/// of the captured stream's clock.
///
/// After a bound `b`, a claim is pending only if its saying's first claim
/// ends after `b - saying_frames`; the next bound is stated once the claims
/// ending at or before the ring's next end are handed in, at most
/// `b + lag + advance`. So every claim pending at once ends in a stretch of
/// `saying_frames + lag + advance` frames, and one beam's claims end at
/// least [`REFRACTORY_SAMPLES`] apart. A discontinuity decides every claim
/// pending, so none is held across one.
fn most_pending(beams: u64, saying_frames: u64, lag: u64, advance: u64) -> u64 {
    let stretch = saying_frames.saturating_add(lag).saturating_add(advance);
    beams.saturating_mul(stretch.div_ceil(REFRACTORY_SAMPLES))
}

/// The least `--retain-frames` under which the scoring reads a block of
/// `frames` frames whole behind stages lagging `lags` frames, all frames of
/// the captured stream's clock.
fn least_retain_frames(lags: u64, frames: u64) -> u64 {
    lags + WAKE_HEARD_SAMPLES + frames
}

/// The deciding's configuration: the one word's policy, owned, and the
/// source its requests are from.
///
/// **Clocks.** `saying_frames` is frames of the beams' stream's clock, the
/// captured stream's; a level floor and a source are on no clock.
#[derive(Clone, Debug)]
struct Decide {
    word: String,
    meaning: MeaningArg,
    level_floor: Option<f32>,
    saying_frames: u64,
    source: SourceId,
}

impl Decide {
    /// The deciding `deciding` describes for the word `wake` names. `Err` is
    /// a usage error's text: the policy's refusal.
    fn of(wake: &WakeArgs, deciding: &DecideArgs) -> Result<Self, String> {
        let decide = Self {
            word: wake.word.clone(),
            meaning: deciding.meaning.clone(),
            level_floor: deciding.level_floor(),
            saying_frames: deciding.saying_frames,
            source: SourceId(deciding.source),
        };
        Policy::new(&decide.words(), decide.saying_frames)
            .map_err(|e| format!("the wake policy: {e}"))?;
        Ok(decide)
    }

    /// The one word's policy, borrowed.
    fn words(&self) -> [WordPolicy<'_>; 1] {
        [WordPolicy {
            word: &self.word,
            meaning: match &self.meaning {
                MeaningArg::Command => Meaning::Command,
                MeaningArg::Address(route) => Meaning::Address { route },
            },
            level_floor: self.level_floor,
        }]
    }
}

/// The policy of `words`, which [`Decide::of`] took. Made at each use: a
/// [`Policy`] borrows the words it is made of, which [`Decide`] owns.
fn policy<'p>(words: &'p [WordPolicy<'p>], saying_frames: u64) -> Policy<'p> {
    Policy::new(words, saying_frames).expect("the policy was taken when built")
}

/// The front end and the wake scoring, built and not yet told an epoch.
///
/// **Clocks.** Both scored streams are on the captured stream's clock it was
/// built with; every length it states is frames of that clock.
pub struct Built {
    front: aec_beams_front_end::Built,
    scoring: Scoring,
    decide: Option<Decide>,
    wake: WakeArgs,
    angles_rad: Vec<f32>,
    beams: StreamKey,
    mics: StreamKey,
    clock: ClockSpec,
    retain_frames: usize,
    longest_block: u64,
    lags: u64,
}

impl Built {
    /// The longest block the consumer will take, in frames of the captured
    /// stream's clock: `--retain-frames` less the stages' lags less
    /// [`WAKE_HEARD_SAMPLES`].
    pub fn longest_block(&self) -> u64 {
        self.longest_block
    }

    /// The least `--retain-frames` under which the consumer takes a block of
    /// `frames` frames, all in frames of the captured stream's clock: the
    /// stages' lags plus [`WAKE_HEARD_SAMPLES`] plus `frames`.
    pub fn least_retain_frames(&self, frames: u64) -> u64 {
        least_retain_frames(self.lags, frames)
    }

    /// The consumer: the front end started in `epoch` of the captured
    /// stream's clock, minted where counting started (live) or read from the
    /// record (a replay) and nowhere here; the scoring told the same epoch of
    /// the same clock, and no other; the lines of both on `lines`.
    pub fn start<F: Write>(self, epoch: EpochId, lines: Lines<F>) -> WakeFrontEnd<F> {
        let Built {
            front,
            mut scoring,
            decide,
            wake,
            angles_rad,
            beams,
            mics,
            clock,
            retain_frames,
            longest_block,
            lags,
        } = self;
        let (front, announcement) = front.start(epoch, lines);
        scoring
            .epoch_began(clock.id, epoch, &mut |_: Said<'_>| {})
            .expect("a scoring with no epoch takes its first on a clock it scores");
        let deciding = decide.clone().map(|decide| Deciding {
            pending: Pending::new(),
            requests: Requests {
                arbiter: OneSource::new(decide.source),
                source: decide.source,
                epoch,
            },
            decide,
        });
        WakeFrontEnd {
            front,
            announcement: Announcement {
                front: announcement,
                decide,
                wake,
                angles_rad,
                beams,
                mics,
                clock: clock.id,
                epoch,
            },
            scoring,
            deciding,
            beams,
            mics,
            retain_frames,
            longest_block,
            lags,
        }
    }
}

/// What `front_end_started`, `wake_scoring_started` and, with the deciding,
/// `wake_deciding_started` state of a [`WakeFrontEnd`].
///
/// **Clocks.** Both scored streams are stated on the captured stream's clock
/// in the one epoch the consumer was told; the lengths stated are frames of
/// that clock.
#[derive(Clone)]
pub struct Announcement {
    front: aec_beams_front_end::Announcement,
    decide: Option<Decide>,
    wake: WakeArgs,
    angles_rad: Vec<f32>,
    beams: StreamKey,
    mics: StreamKey,
    clock: brenn_stage::ClockId,
    epoch: EpochId,
}

impl Announcement {
    /// `front_end_started`, with `queue_blocks` the queue between the
    /// capture and the consumer, `None` where none stands between them; then
    /// `wake_scoring_started`, the scoring's configuration; then, with the
    /// deciding, `wake_deciding_started`, the policy and the source.
    pub fn started<W: Write>(&self, out: &mut Lines<W>, queue_blocks: Option<usize>) {
        front_end_lines::started(out, &self.front.started(queue_blocks));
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
        if let Some(decide) = &self.decide {
            let words = decide.words();
            wake_lines::deciding_started(out, decide.source, &policy(&words, decide.saying_frames));
        }
    }
}

/// The deciding: its configuration, the claims pending, and where its
/// requests go.
struct Deciding {
    decide: Decide,
    pending: Pending<PENDING_CLAIMS>,
    requests: Requests,
}

impl Deciding {
    /// `then` handed the deciding inside one call: the policy made of its
    /// words, with the claims pending.
    fn with<R>(&mut self, then: impl FnOnce(&mut Decider<'_, '_>) -> R) -> R {
        let words = self.decide.words();
        then(&mut Decider {
            policy: policy(&words, self.decide.saying_frames),
            pending: &mut self.pending,
            requests: self.requests,
        })
    }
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
/// With the deciding, each claim is written and then handed to the wake
/// policy; after the beams are scored at a showing of the rings, the policy
/// is told every claim ending at or before the beams' ring's end less the
/// scorer's lag has been handed in; at each discontinuity, after the
/// scoring, it is told of the discontinuity. Each drop and request it says
/// is written, and each request is ruled on by the arbiter for this source
/// and the ruling written after it. A run that ends says nothing of a saying
/// whose window has not closed.
///
/// **Clocks.** Both scored streams are on the captured stream's clock in the
/// one epoch it is told at [`Built::start`], and it is told no other. The
/// beams keep the capture's clock, epoch and indices, so the span of a
/// discontinuity the pipeline addresses to the captured stream is the same
/// indices of the beams' stream; this is the one place the consumer relies
/// on it. The policy is handed the beams' claims alone, all on that clock in
/// that epoch, and each request is given that epoch for the arbiter. Every
/// line carries its stream, that epoch and its span; `ts_ms` is the host's
/// wall clock.
pub struct WakeFrontEnd<F: Write> {
    front: FrontEnd<F>,
    announcement: Announcement,
    scoring: Scoring,
    deciding: Option<Deciding>,
    beams: StreamKey,
    mics: StreamKey,
    retain_frames: usize,
    /// The longest block taken, in frames of the captured stream's clock.
    longest_block: u64,
    /// The stages' lags together, in frames of the captured stream's clock.
    lags: u64,
}

impl<F: Write> WakeFrontEnd<F> {
    /// What its opening lines state.
    pub fn announcement(&self) -> &Announcement {
        &self.announcement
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
                    least: least_retain_frames(self.lags, frames),
                });
            }
        }
        let mut follower = Scorer {
            scoring: &mut self.scoring,
            deciding: self.deciding.as_mut(),
            beams: self.beams,
            mics: self.mics,
            failed: None,
        };
        let handed = self.front.handed_with(handed, &mut follower);
        if let Some(error) = follower.failed {
            return Err(error);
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
    /// `wake_scoring_started`, then with the deciding
    /// `wake_deciding_started`.
    fn started<W: Write>(&self, out: &mut Lines<W>) {
        self.announcement().started(out, None);
    }

    fn lines_failed(&self) -> bool {
        self.front.lines_failed()
    }
}

/// The scoring behind the pipeline inside one call: the beams then the
/// captured microphones read at every showing of the rings, and both streams
/// told of each discontinuity, in that order; with the deciding, the policy
/// handed each claim, told the bound after the beams are read, and told each
/// discontinuity after the scoring. The first failure is kept and nothing is
/// done after it.
struct Scorer<'a> {
    scoring: &'a mut Scoring,
    deciding: Option<&'a mut Deciding>,
    beams: StreamKey,
    mics: StreamKey,
    failed: Option<WakeError>,
}

impl<F: Write> Follow<F> for Scorer<'_> {
    fn wrote(&mut self, rings: Rings<'_>, lines: &mut Lines<F>) {
        if self.failed.is_some() {
            return;
        }
        let lag = self.scoring.timing().lag;
        let scoring = &mut *self.scoring;
        let beams = match self.deciding.as_deref_mut() {
            None => score(scoring, rings.beams, lines, None),
            Some(deciding) => deciding.with(|decider| {
                score(scoring, rings.beams, lines, Some(decider))?;
                let bound = rings.beams.held().end().saturating_sub(lag);
                decider
                    .heard_through(lines, bound)
                    .map_err(WakeError::Policy)
            }),
        };
        if let Err(error) = beams.and_then(|()| score(scoring, rings.captured_mics, lines, None)) {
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
        let mut sink = |said: Said<'_>| say(lines, None, &mut None, said);
        let told = self
            .scoring
            .discontinuity(self.beams, span, &mut sink)
            .and_then(|()| self.scoring.discontinuity(self.mics, span, &mut sink));
        if let Err(error) = told {
            self.failed = Some(WakeError::Scoring(error));
            return;
        }
        if let Some(deciding) = self.deciding.as_deref_mut()
            && let Err(error) = deciding.with(|decider| decider.discontinuity(lines))
        {
            self.failed = Some(WakeError::Policy(error));
        }
    }
}

/// Scores `source`, writing each line; with `decider`, each claim is then
/// handed to it until it refuses one. A scoring failure is the error before
/// a refusal.
fn score<F: Write>(
    scoring: &mut Scoring,
    source: &(impl FrameSource<f32> + ?Sized),
    lines: &mut Lines<F>,
    mut decider: Option<&mut Decider<'_, '_>>,
) -> Result<(), WakeError> {
    let mut refused = None;
    scoring
        .score(source, &mut |said: Said<'_>| {
            say(lines, decider.as_deref_mut(), &mut refused, said)
        })
        .map_err(WakeError::Scoring)?;
    refused.map_or(Ok(()), |error| Err(WakeError::Policy(error)))
}

/// The deciding inside one call: the policy made of its words, the claims
/// pending, and where its requests go.
struct Decider<'p, 's> {
    policy: Policy<'p>,
    pending: &'s mut Pending<PENDING_CLAIMS>,
    requests: Requests,
}

impl Decider<'_, '_> {
    /// Hands the policy one claim, writing what it says.
    fn claim<F: Write>(
        &mut self,
        lines: &mut Lines<F>,
        claim: Message<wake_claim::WakeClaim<'_>>,
    ) -> Result<(), PolicyError> {
        let requests = self.requests;
        self.pending.claim(self.policy, claim, &mut |said| {
            requests.decided(lines, said)
        })
    }

    /// Tells the policy every claim ending at or before `end` has been
    /// handed in, writing what it says.
    fn heard_through<F: Write>(
        &mut self,
        lines: &mut Lines<F>,
        end: u64,
    ) -> Result<(), PolicyError> {
        let requests = self.requests;
        self.pending
            .heard_through(self.policy, end, &mut |said| requests.decided(lines, said))
    }

    /// Tells the policy of a discontinuity, writing what it says.
    fn discontinuity<F: Write>(&mut self, lines: &mut Lines<F>) -> Result<(), PolicyError> {
        let requests = self.requests;
        self.pending
            .discontinuity(self.policy, &mut |said| requests.decided(lines, said))
    }
}

/// Where the policy's requests go: given `epoch`, the one epoch of the
/// captured stream's clock the claims are in, wrapped with `source`, and
/// ruled on by `arbiter`.
#[derive(Clone, Copy)]
struct Requests {
    arbiter: OneSource,
    source: SourceId,
    epoch: EpochId,
}

impl Requests {
    /// One thing the policy said, as its line: a request is given the epoch,
    /// written, wrapped with the source and ruled on by the arbiter, whose
    /// ruling is written after it.
    fn decided<F: Write>(self, lines: &mut Lines<F>, said: PolicySaid<'_>) {
        let Self {
            arbiter,
            source,
            epoch,
        } = self;
        match said {
            PolicySaid::Dropped(dropped) => wake_lines::dropped(lines, &dropped.addressed(epoch)),
            PolicySaid::Request(request) => {
                let request = request.addressed(epoch);
                wake_lines::request(lines, &request);
                arbiter.request(Sourced { source, request }, &mut |ruling: Ruling<'_>| {
                    wake_lines::ruling(lines, &ruling)
                });
            }
        }
    }
}

/// One thing the scoring said, as its line; a claim is then handed to
/// `decider` when one is given, unless an earlier claim was refused, and its
/// refusal kept in `refused`. Each body is taken apart whole, so a field the
/// scoring's bodies gain does not compile here until its line carries it.
fn say<F: Write>(
    lines: &mut Lines<F>,
    decider: Option<&mut Decider<'_, '_>>,
    refused: &mut Option<PolicyError>,
    said: Said<'_>,
) {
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
        Said::Claim(c) => {
            wake_lines::claim(lines, &c);
            if let Some(decider) = decider
                && refused.is_none()
            {
                let claim = Message {
                    stream: c.address.stream,
                    span: c.address.span,
                    body: c.body,
                };
                if let Err(error) = decider.claim(lines, claim) {
                    *refused = Some(error);
                }
            }
        }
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

#[cfg(test)]
mod tests {
    use brenn_stage::{Address, Span};
    use recorded_series::Shared;
    use serde_json::Value;
    use wake_claim::WakeClaim;

    use super::*;

    const EPOCH: EpochId = EpochId(7);

    /// A claim of `word` on beam `channel`, its span ending at 31 840.
    fn claim(word: &str, channel: usize) -> Said<'_> {
        Said::Claim(Addressed {
            address: Address {
                stream: StreamKey(9),
                epoch: EPOCH,
                span: Span::new(0, WAKE_HEARD_SAMPLES).unwrap(),
            },
            body: WakeClaim {
                word,
                channel,
                score: 0.9,
                level: 1e-4,
                direction: Direction::FixedBeam { angle: 0.0 },
                wake_end: WAKE_HEARD_SAMPLES - 1_280,
            },
        })
    }

    #[test]
    fn a_refused_claim_is_kept_and_no_later_claim_is_handed_in() {
        let decide = Decide {
            word: "hey_jarvis".to_owned(),
            meaning: MeaningArg::Command,
            level_floor: None,
            saying_frames: 6_400,
            source: SourceId(1),
        };
        let mut deciding = Deciding {
            pending: Pending::new(),
            requests: Requests {
                arbiter: OneSource::new(decide.source),
                source: decide.source,
                epoch: EPOCH,
            },
            decide,
        };
        let out = Shared::default();
        let mut lines = Lines::new("test", out.clone());
        let mut refused = None;
        deciding.with(|decider| {
            for said in [claim("lights_off", 0), claim("hey_jarvis", 1)] {
                say(&mut lines, Some(&mut *decider), &mut refused, said);
            }
            // The second claim was never handed in, so no bound decides it.
            decider.heard_through(&mut lines, u64::MAX).unwrap();
        });
        assert_eq!(refused, Some(PolicyError::UnknownWord));
        let events: Vec<Value> = out.lines().iter().map(|l| l["event"].clone()).collect();
        assert_eq!(events, ["wake_claim", "wake_claim"]);
        assert_eq!(
            WakeError::Policy(PolicyError::UnknownWord).to_string(),
            "the wake policy: a claim of a word the policy has no entry for"
        );
    }
}
