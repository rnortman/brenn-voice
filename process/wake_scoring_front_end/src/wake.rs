//! The front end and the wake scoring over its rings, built from their
//! sections, as one consumer.

use std::fmt;
use std::io::Write;

use aec_beams_front_end::replay::Replayed;
use aec_beams_front_end::{Follow, FrontArgs, FrontEnd};
use aec_beams_pipeline::{PipelineError, Rings, Said as FrontSaid};
use audio_input::StreamSpec;
use block_relay::{Consumer, Handed};
use brenn_stage::{Addressed, ClockSpec, EpochId, FrameSource, Message, StreamKey, Timing};
use event_lines::Lines;
use openai_transcription::PhraseAs;
use openwakeword::{ChunkScore, OWW_SAMPLE_RATE_HZ, REFRACTORY_SAMPLES};
use openwakeword_embeddings::EMBEDDING_TIMING;
use silero_vad::{GRAPH, SILERO_SAMPLE_RATE, SILERO_TIMING, SileroError, SileroModel};
use transcript::{Phrase, Transcriber};
use utterance_capture::{CaptureError, Route, Rule};
use wake_arbiter::{OneSource, Ruling, SourceId, Sourced};
use wake_claim::Direction;
use wake_hint::{UnknownWord, WakeHints};
use wake_policy::{Meaning, Pending, Policy, PolicyError, Said as PolicySaid, WordPolicy};
use wake_scoring_pipeline::{
    CLAIM_LAG_FRAMES, Clipped, Config, Crossing, Models, Reset, Said, Scored, Scoring,
    ScoringError, Word,
};

use crate::listen::{Listening, Transcribe};
use crate::settings::{
    DecideArgs, ListenArgs, MeaningArg, TranscribeArgs, WakeArgs, WakeConfig, WordArgs,
    checked_gain_db, wake_phrase_value,
};

/// Claims the wake policy holds pending at most. [`build`] refuses a deciding
/// under which more could pend ([`most_pending`]).
const PENDING_CLAIMS: usize = 64;

/// The transcribing behind the listening: what `[transcription]` states, which
/// `transcribing_started` states, and the transcriber its caller built from
/// them.
///
/// **Clocks.** The transcriber is handed frames of the beams' stream at its
/// clock's nominal rate and reads no frame clock; a budget it keeps is its
/// own.
pub struct Transcribing {
    pub args: TranscribeArgs,
    pub transcriber: Box<dyn Transcriber + Send>,
}

/// What `transcribing_started` states: the service, the model, the language,
/// the parts a wake word's phrase is sent as, the wake hints' window, the
/// rate the transcriber is handed frames at and the transcript gate's
/// figures.
///
/// **Clocks.** `rate_hz` is the nominal rate of the captured stream's clock,
/// and `hint_window_frames` frames of it.
#[derive(Clone, Debug)]
struct TranscribingStarted {
    url: String,
    model: String,
    language: Option<String>,
    wake_phrase: PhraseAs,
    hint_window_frames: u64,
    rate_hz: u32,
    gate: transcript_gate::Figures,
}

/// Why a [`WakeFrontEnd`] refused what it was handed.
#[derive(Debug)]
pub enum WakeError {
    /// The front end's pipeline refused.
    Pipeline(PipelineError),
    /// The wake scoring failed.
    Scoring(ScoringError),
    /// The wake policy refused a claim, a bound or a discontinuity.
    Policy(PolicyError),
    /// The wake hints refused a claim.
    Hint(UnknownWord),
    /// A block longer than the retention lets the scoring read whole:
    /// `frames` is its length and `least` the least `front_end.retain_frames` that
    /// takes a block of that length, frames of the captured stream's clock.
    BlockTooLong {
        frames: u64,
        retain_frames: usize,
        least: u64,
    },
    /// The speech scorer failed.
    Speech(SileroError),
    /// Utterance capture refused a speech probability.
    Listening(CaptureError),
    /// The beams' ring no longer held `frame`, the next frame the listening
    /// had to read: `least` is the least `front_end.retain_frames` under which it
    /// would have, frames of the captured stream's clock.
    ListenUnread {
        frame: u64,
        retain_frames: usize,
        least: u64,
    },
    /// A beam's sample at `frame` of the captured stream's clock was not
    /// finite.
    ListenNonFinite { channel: usize, frame: u64 },
}

impl fmt::Display for WakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pipeline(error) => error.fmt(f),
            Self::Scoring(error) => write!(f, "the wake scoring: {error}"),
            Self::Policy(error) => write!(f, "the wake policy: {error}"),
            Self::Hint(error) => write!(f, "the wake hints: {error}"),
            Self::BlockTooLong {
                frames,
                retain_frames,
                least,
            } => write!(
                f,
                "a block of {frames} frames is longer than front_end.retain_frames \
                 {retain_frames} lets the wake scoring read; a block of that length needs \
                 front_end.retain_frames {least} or more"
            ),
            Self::Speech(error) => write!(f, "the speech scorer: {error}"),
            Self::Listening(error) => write!(f, "utterance capture: {error}"),
            Self::ListenUnread {
                frame,
                retain_frames,
                least,
            } => write!(
                f,
                "the listening had to read frame {frame}, which front_end.retain_frames \
                 {retain_frames} no longer holds; it needed front_end.retain_frames {least} \
                 or more"
            ),
            Self::ListenNonFinite { channel, frame } => write!(
                f,
                "the listening: beam {channel} at frame {frame} is not finite"
            ),
        }
    }
}

impl std::error::Error for WakeError {}

/// The front end `front` configures over the captured stream `spec` of key
/// `captured` on `clock`, and the wake scoring `wake.scoring` configures
/// over its rings on `models`, word `i` scored by head `i`: every word on
/// every beam scored and claiming, and
/// microphone `wake.scoring.mic` of the captured microphones scored and not
/// claiming. Built
/// before anything is opened; [`Built::start`] makes the consumer.
///
/// The beams' stream is `front.pipeline.beams_stream_key` with one
/// [`Direction::FixedBeam`] per beam angle in order; the microphones' stream
/// is `captured` with `front.pipeline.array_mics` channels, the pipeline's captured
/// microphones. Both are put on `clock`: the canceller and the beams keep the
/// capture's clock, epoch and indices, as the pipeline's configuration
/// states, and this is the one place the wiring relies on it. `captured` and
/// `clock` are the captured stream's, configuration or a record's statement,
/// never minted here.
///
/// With `wake.deciding`, every claim is handed to a wake policy of the
/// words `wake.scoring.words` states, as `wake.deciding` describes it, and
/// every request it says to the arbiter for its source; without it, claims
/// are written and nothing is decided. With `wake.listening` as well, every
/// granted address opens a window of utterance capture on the granted beam,
/// and the speech scorer, loaded from [`GRAPH`], reads it. With
/// `transcribing` as well, each settled utterance is read back from the
/// beams' ring, handed to its transcriber with the phrase of the wake word
/// that opened it, where `//sansio/wake_hint`'s state of the words' names and
/// phrases answers one, and decided on by the transcript gate's ported rule.
///
/// `Err` is a usage error's text, and nothing has been written: a
/// transcribing without the listening; a
/// `wake.mic` not below `front_end.array_mics`; a captured rate other than the
/// scorer's; whatever the front end refuses to build; a `front_end.retain_frames`
/// not above the stages' lags plus the reach back of [`reach`], under which
/// no block could be taken; whatever the scoring refuses, a name stated
/// twice naming the second's key; whatever the policy refuses; a deciding
/// under which the policy could be handed more claims pending than it holds
/// ([`most_pending`]); the listening without the deciding or with no word
/// an address, under which no window could open; a route utterance capture
/// does not take, naming its word's key; a listening gain whose factor is
/// not finite and above zero; a rule capture refuses; and a word's phrase or
/// name the wake hints refuse, naming its key.
pub fn build(
    front: &FrontArgs,
    wake: &WakeConfig,
    models: Models,
    captured: StreamKey,
    clock: ClockSpec,
    spec: StreamSpec<'_>,
    transcribing: Option<Transcribing>,
) -> Result<Built, String> {
    let WakeConfig {
        scoring: wake,
        deciding,
        listening,
    } = wake;
    if transcribing.is_some() && listening.is_none() {
        return Err("[transcription] is given without [listening]".to_owned());
    }
    if wake.mic >= front.pipeline.array_mics {
        return Err(format!(
            "wake.mic {} is not below front_end.array_mics {}",
            wake.mic, front.pipeline.array_mics
        ));
    }
    let rate_hz = clock.nominal_hz.get();
    if rate_hz != OWW_SAMPLE_RATE_HZ {
        return Err(format!(
            "the wake scoring takes a stream at {OWW_SAMPLE_RATE_HZ} Hz and the captured \
             stream is at {rate_hz} Hz"
        ));
    }
    let listen = listening
        .as_ref()
        .map(|l| Listen::of(l, deciding.as_ref(), &wake.words))
        .transpose()?;
    let front_built = aec_beams_front_end::build(front, captured, clock, spec)?;
    let lags = front_built.lags();
    let retain_frames = front.pipeline.retain_frames as u64;
    let heard = models.heads.heard_frames();
    let reach = reach(deciding.as_ref(), listen.as_ref(), heard);
    if retain_frames <= lags.saturating_add(reach) {
        return Err(match &listen {
            None => format!(
                "front_end.retain_frames {retain_frames} takes no block with [wake]: it must be \
                 at least the stages' lags ({lags} frames) plus the wake heads' reach back \
                 ({heard} frames) plus the frames of the longest block handed"
            ),
            Some(_) => format!(
                "front_end.retain_frames {retain_frames} takes no block with [listening]: it \
                 must be at least the stages' lags ({lags} frames) plus the listening's reach \
                 back ({reach} frames: deciding.saying_frames, the wake scorer's lag, the \
                 wake heads' reach back, wake_back_frames and the speech scorer's context) plus \
                 the frames of the longest block handed"
            ),
        });
    }

    let angles_rad = front.pipeline.beam_angles_rad();
    let directions: Vec<Direction> = angles_rad
        .iter()
        .map(|&angle| Direction::FixedBeam { angle })
        .collect();
    let beams = StreamKey(front.pipeline.beams_stream_key);
    let words: Vec<Word<'_>> = wake
        .words
        .iter()
        .map(|w| Word {
            name: &w.name,
            threshold: w.threshold,
        })
        .collect();
    let config = Config {
        words: &words,
        gain: wake.gain(),
        beams,
        beams_clock: clock,
        beam_directions: &directions,
        mics: captured,
        mics_clock: clock,
        mics_channels: front.pipeline.array_mics,
        mic: wake.mic,
    };
    let scoring = Scoring::new(config, models).map_err(|e| scoring_refusal(&e))?;
    let decide = deciding.as_ref().map(|d| Decide::of(wake, d)).transpose()?;
    if let Some(decide) = &decide {
        let most = most_pending(
            config.words.len() as u64,
            directions.len() as u64,
            decide.saying_frames,
            scoring.timing().lag,
            retain_frames - reach,
        );
        if most > PENDING_CLAIMS as u64 {
            return Err(format!(
                "deciding.saying_frames {} with {} [[word]] on {} beams and front_end.retain_frames \
                 {retain_frames} could leave {most} claims pending, more than the wake policy's \
                 {PENDING_CLAIMS}",
                decide.saying_frames,
                config.words.len(),
                directions.len(),
            ));
        }
    }
    let transcribing = transcribing
        .map(|Transcribing { args, transcriber }| {
            let saying_frames = deciding
                .as_ref()
                .expect("[listening] is refused without [deciding]")
                .saying_frames;
            let figures = listen
                .as_ref()
                .expect("[transcription] is refused without [listening]")
                .rule
                .figures();
            let hints = hints(&wake.words, saying_frames, figures)?;
            // TODO(transcript-gate-figures-fixed-in-glue): the gate's figures are the
            // legacy host's, whatever model the transcriber is given; a run cannot set
            // them.
            let rule = transcript_gate::Rule::new(transcript_gate::Figures::PORTED)
                .expect("the ported figures are a rule");
            let hint_window_frames = hints.window_frames();
            Ok::<_, String>((
                Transcribe::new(transcriber, rate_hz, rule, hints),
                TranscribingStarted {
                    url: args.url,
                    model: args.model,
                    language: args.language,
                    wake_phrase: args.wake_phrase,
                    hint_window_frames,
                    rate_hz,
                    gate: rule.figures(),
                },
            ))
        })
        .transpose()?;
    Ok(Built {
        front: front_built,
        scoring,
        decide,
        listen,
        transcribing,
        wake: wake.clone(),
        angles_rad,
        beams,
        mics: captured,
        clock,
        retain_frames: front.pipeline.retain_frames,
        longest_block: retain_frames - lags - reach,
        lags,
        reach,
    })
}

/// `error`, the scoring's refusal, as a usage error's text: a name stated
/// twice is named by the key of its second statement.
fn scoring_refusal(error: &ScoringError) -> String {
    match error {
        ScoringError::DuplicateWord { index } => {
            format!("word[{index}].name: the wake scoring: {error}")
        }
        _ => format!("the wake scoring: {error}"),
    }
}

/// The wake hints of `words`, their names and phrases in the order stated,
/// under the policy's `saying_frames`, capture's `wake_tail_frames` and
/// `release_frames` from `figures`, and the scorer's [`CLAIM_LAG_FRAMES`].
/// `Err` is a usage error's text naming the word's key: a phrase
/// [`Phrase::new`] refuses, a name empty or stated twice. The settings reader
/// and the scoring refuse each before this is reached.
///
/// **Clocks.** `saying_frames` and the figures are frames of the beams'
/// stream's clock, the captured stream's, and so is the claim lag.
fn hints(
    words: &[WordArgs],
    saying_frames: u64,
    figures: &utterance_capture::Figures,
) -> Result<WakeHints, String> {
    let words = words
        .iter()
        .enumerate()
        .map(|(index, w)| {
            Phrase::new(&w.phrase)
                .map(|phrase| wake_hint::Word {
                    name: &w.name,
                    phrase,
                })
                .map_err(|e| format!("word[{index}].phrase: {e}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    WakeHints::new(
        &words,
        wake_hint::Figures::new(saying_frames, figures, CLAIM_LAG_FRAMES),
    )
    .map_err(|e| match e {
        wake_hint::Invalid::EmptyName { index } | wake_hint::Invalid::DuplicateName { index } => {
            format!("word[{index}].name: the wake hints: {e}")
        }
    })
}

/// How far behind a showing's ring end a read reaches, in frames of the
/// captured stream's clock, less the stages' lags and the block's length.
///
/// The wake scoring's: `heard`, the loaded heads' greatest reach back, a
/// claim's span back from a chunk's end. With the listening, an opening reads from the claim's
/// `wake_end` less the rule's `wake_back_frames` less the speech scorer's
/// context, at a showing as late as the saying's window, the wake scorer's
/// lag and one block after the saying's first claim ended; and `wake_end`
/// is no earlier than its claim's span's start, at most `heard` before its
/// end. Conservative by the frames between a claim's span's start and its
/// `wake_end`.
fn reach(deciding: Option<&DecideArgs>, listen: Option<&Listen>, heard: u64) -> u64 {
    match (deciding, listen) {
        (Some(deciding), Some(listen)) => deciding
            .saying_frames
            .saturating_add(EMBEDDING_TIMING.lag)
            .saturating_add(heard)
            .saturating_add(listen.rule.figures().wake_back_frames)
            .saturating_add(SILERO_TIMING.context),
        _ => heard,
    }
}

/// The listening's configuration: the rule, the gain, and the speech model.
struct Listen {
    args: ListenArgs,
    rule: Rule,
    model: SileroModel,
}

impl Listen {
    /// The listening `listening` describes behind `deciding` of `words`.
    /// `Err` is a usage error's text: no deciding; no word an address; a
    /// route utterance capture does not take, naming its word's key; a gain
    /// whose factor is not finite and above zero; a rule capture refuses; a
    /// speech model that does not load.
    fn of(
        listening: &ListenArgs,
        deciding: Option<&DecideArgs>,
        words: &[WordArgs],
    ) -> Result<Self, String> {
        if deciding.is_none() {
            return Err("[listening] is given without [deciding]".to_owned());
        }
        let mut addresses = 0;
        for (index, word) in words.iter().enumerate() {
            if let MeaningArg::Address(route) = &word.meaning {
                Route::new(route).map_err(|e| format!("word[{index}].route: {e}"))?;
                addresses += 1;
            }
        }
        if addresses == 0 {
            return Err(
                "[listening] with no word whose meaning is \"address\": no window could open"
                    .to_owned(),
            );
        }
        checked_gain_db(listening.gain_db, "listening.gain_db")?;
        let rule = Rule::new(listening.figures(), None)
            .map_err(|e| format!("the listening's rule: {e}"))?;
        let model =
            SileroModel::from_bytes(GRAPH).map_err(|e| format!("the speech scorer: {e}"))?;
        Ok(Self {
            args: listening.clone(),
            rule,
            model,
        })
    }

    /// What `listening_started` states of it.
    fn started(&self) -> wake_lines::Listening {
        wake_lines::Listening {
            gain_db: self.args.gain_db,
            rate_hz: SILERO_SAMPLE_RATE as u32,
            timing: SILERO_TIMING,
            figures: *self.rule.figures(),
            own_playback: self.rule.own_playback(),
        }
    }
}

/// The most claims the wake policy can hold pending when `words` words are
/// scored on each of `beams` beams, with a saying of `saying_frames`, the
/// scorer's `lag`, and a beams' ring whose end advances by at most `advance`
/// between two showings, all frames of the captured stream's clock.
///
/// After a bound `b`, a claim is pending only if its saying's first claim
/// ends after `b - saying_frames`; the next bound is stated once the claims
/// ending at or before the ring's next end are handed in, at most
/// `b + lag + advance`. So every claim pending at once ends in a stretch of
/// `saying_frames + lag + advance` frames, and one word's claims on one beam
/// end at least [`REFRACTORY_SAMPLES`] apart. A discontinuity decides every
/// claim pending, so none is held across one.
fn most_pending(words: u64, beams: u64, saying_frames: u64, lag: u64, advance: u64) -> u64 {
    let stretch = saying_frames.saturating_add(lag).saturating_add(advance);
    words
        .saturating_mul(beams)
        .saturating_mul(stretch.div_ceil(REFRACTORY_SAMPLES))
}

/// The least `front_end.retain_frames` under which the scoring and the listening
/// read a block of `frames` frames whole behind stages lagging `lags`
/// frames, reaching back `reach` frames ([`reach`]), all frames of the
/// captured stream's clock.
fn least_retain_frames(lags: u64, reach: u64, frames: u64) -> u64 {
    lags.saturating_add(reach).saturating_add(frames)
}

/// The deciding's configuration: the words' policies, owned, and the source
/// its requests are from.
///
/// **Clocks.** `saying_frames` is frames of the beams' stream's clock, the
/// captured stream's; a level floor and a source are on no clock.
#[derive(Clone, Debug)]
struct Decide {
    words: Vec<DecideWord>,
    saying_frames: u64,
    source: SourceId,
}

/// One word's policy, owned. On no clock.
#[derive(Clone, Debug)]
struct DecideWord {
    word: String,
    meaning: MeaningArg,
    level_floor: Option<f32>,
}

impl Decide {
    /// The deciding `deciding` describes for the words `wake` states. `Err`
    /// is a usage error's text: the policy's refusal.
    fn of(wake: &WakeArgs, deciding: &DecideArgs) -> Result<Self, String> {
        let decide = Self {
            words: wake
                .words
                .iter()
                .map(|w| DecideWord {
                    word: w.name.clone(),
                    meaning: w.meaning.clone(),
                    level_floor: w.level_floor(),
                })
                .collect(),
            saying_frames: deciding.saying_frames,
            source: SourceId(deciding.source),
        };
        Policy::new(&decide.words(), decide.saying_frames, None)
            .map_err(|e| format!("the wake policy: {e}"))?;
        Ok(decide)
    }

    /// The words' policies, borrowed, in the order stated.
    fn words(&self) -> Vec<WordPolicy<'_>> {
        self.words
            .iter()
            .map(|w| WordPolicy {
                word: &w.word,
                meaning: match &w.meaning {
                    MeaningArg::Command(_) => Meaning::Command,
                    MeaningArg::Address(route) => Meaning::Address { route },
                },
                level_floor: w.level_floor,
            })
            .collect()
    }
}

/// The policy of `words`, which [`Decide::of`] took. Made at each use: a
/// [`Policy`] borrows the words it is made of, which [`Decide`] owns. It has
/// no own-playback rule: this consumer takes no playback statement.
fn policy<'p>(words: &'p [WordPolicy<'p>], saying_frames: u64) -> Policy<'p> {
    Policy::new(words, saying_frames, None).expect("the policy was taken when built")
}

/// The front end and the wake scoring, built and not yet told an epoch.
///
/// **Clocks.** Both scored streams are on the captured stream's clock it was
/// built with; every length it states is frames of that clock.
pub struct Built {
    front: aec_beams_front_end::Built,
    scoring: Scoring,
    decide: Option<Decide>,
    listen: Option<Listen>,
    transcribing: Option<(Transcribe, TranscribingStarted)>,
    wake: WakeArgs,
    angles_rad: Vec<f32>,
    beams: StreamKey,
    mics: StreamKey,
    clock: ClockSpec,
    retain_frames: usize,
    longest_block: u64,
    lags: u64,
    reach: u64,
}

impl Built {
    /// The longest block the consumer will take, in frames of the captured
    /// stream's clock: `front_end.retain_frames` less the stages' lags less the
    /// reach back: the wake heads' reach back, and with the listening the
    /// saying's window, the wake scorer's lag, `wake_back_frames` and the
    /// speech scorer's context besides.
    pub fn longest_block(&self) -> u64 {
        self.longest_block
    }

    /// The least `front_end.retain_frames` under which the consumer takes a block of
    /// `frames` frames, all in frames of the captured stream's clock: the
    /// stages' lags plus the reach back of [`Built::longest_block`] plus
    /// `frames`.
    pub fn least_retain_frames(&self, frames: u64) -> u64 {
        least_retain_frames(self.lags, self.reach, frames)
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
            listen,
            transcribing,
            wake,
            angles_rad,
            beams,
            mics,
            clock,
            retain_frames,
            longest_block,
            lags,
            reach,
        } = self;
        let listening_started = listen.as_ref().map(Listen::started);
        let (transcribe, transcribing_started) = transcribing.unzip();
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
            listening: listen.map(|listen| {
                Listening::new(
                    listen.model,
                    listen.rule,
                    listen.args.gain(),
                    retain_frames,
                    epoch,
                    transcribe,
                )
            }),
        });
        let windows = (0..wake.words.len())
            .map(|word| scoring.window(word))
            .collect();
        WakeFrontEnd {
            front,
            announcement: Announcement {
                front: announcement,
                decide,
                listening: listening_started,
                transcribing: transcribing_started,
                wake,
                angles_rad,
                beams,
                mics,
                clock: clock.id,
                epoch,
                windows,
                timing: scoring.timing(),
                heard_frames: scoring.heard_frames(),
            },
            scoring,
            deciding,
            beams,
            mics,
            retain_frames,
            longest_block,
            lags,
            reach,
        }
    }
}

/// What `front_end_started`, `wake_scoring_started`, with the deciding
/// `wake_deciding_started`, with the listening `listening_started`, and with
/// the transcribing `transcribing_started` state of a [`WakeFrontEnd`].
///
/// **Clocks.** Both scored streams are stated on the captured stream's clock
/// in the one epoch the consumer was told; the lengths stated are frames of
/// that clock, and the transcribing's rate its nominal rate.
#[derive(Clone)]
pub struct Announcement {
    front: aec_beams_front_end::Announcement,
    decide: Option<Decide>,
    listening: Option<wake_lines::Listening>,
    transcribing: Option<TranscribingStarted>,
    wake: WakeArgs,
    angles_rad: Vec<f32>,
    beams: StreamKey,
    mics: StreamKey,
    clock: brenn_stage::ClockId,
    epoch: EpochId,
    /// Each word's head's window, in word order.
    windows: Box<[usize]>,
    /// The scoring's timing and reach back, frames of a scored stream's
    /// clock.
    timing: Timing,
    heard_frames: u64,
}

impl Announcement {
    /// `front_end_started`, with `queue_blocks` the queue between the
    /// capture and the consumer, `None` where none stands between them; then
    /// `wake_scoring_started`, the scoring's configuration; then, with the
    /// deciding, `wake_deciding_started`, the policy and the source; then,
    /// with the listening, `listening_started`, the speech scorer and the
    /// rule; then, with the transcribing, `transcribing_started`, the
    /// service, the model, the rate and the transcript gate's figures.
    pub fn started<W: Write>(&self, out: &mut Lines<W>, queue_blocks: Option<usize>) {
        front_end_lines::started(out, &self.front.started(queue_blocks));
        let words: Vec<wake_lines::Word<'_>> = self
            .wake
            .words
            .iter()
            .enumerate()
            .map(|(i, w)| wake_lines::Word {
                name: &w.name,
                threshold: w.threshold,
                window: self.windows[i],
            })
            .collect();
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
                timing: self.timing,
                heard_frames: self.heard_frames,
                streams: &streams,
            },
        );
        if let Some(decide) = &self.decide {
            let words = decide.words();
            wake_lines::deciding_started(out, decide.source, &policy(&words, decide.saying_frames));
        }
        if let Some(listening) = &self.listening {
            wake_lines::listening_started(out, listening);
        }
        if let Some(transcribing) = &self.transcribing {
            wake_lines::transcribing_started(
                out,
                &wake_lines::Transcribing {
                    url: &transcribing.url,
                    model: &transcribing.model,
                    language: transcribing.language.as_deref(),
                    wake_phrase: wake_phrase_value(transcribing.wake_phrase),
                    hint_window_frames: transcribing.hint_window_frames,
                    rate_hz: transcribing.rate_hz,
                    gate: transcribing.gate,
                },
            );
        }
    }
}

/// The deciding: its configuration, the claims pending, and where its
/// requests go.
struct Deciding {
    decide: Decide,
    pending: Pending<PENDING_CLAIMS>,
    requests: Requests,
    /// The listening after each grant; `None` listens to nothing.
    listening: Option<Listening>,
}

impl Deciding {
    /// `then` handed the deciding inside one call: the policy made of its
    /// words, with the claims pending, and the listening each grant is
    /// handed to.
    fn with<R>(&mut self, then: impl FnOnce(&mut Decider<'_, '_>) -> R) -> R {
        let words = self.decide.words();
        then(&mut Decider {
            policy: policy(&words, self.decide.saying_frames),
            pending: &mut self.pending,
            requests: self.requests,
            listening: self.listening.as_mut(),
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
/// scored stream over the same span. A `front_end_lines.detail` choice governs
/// the front end's observation lines only.
///
/// A block longer than the retention lets the scoring read whole is refused
/// before anything changes: between two showings of the rings a ring's end
/// advances by at most the block's length plus the stages' lags, and a
/// claim's span reaches the wake heads' reach back from a chunk's end, so
/// a block of at most `front_end.retain_frames` less both keeps every claim's span
/// held. With the listening the reach back is longer ([`Built::longest_block`]).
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
/// With the listening, each grant is handed to utterance capture, listening
/// on the granted claim's beam, and what it says is written after the grant.
/// At each showing of the rings, after the policy is told its bound and
/// before the microphones are scored, an open window's beam is scored for
/// speech from where the window's opening says, less the speech scorer's
/// context, to the ring's end, and each probability written and handed to
/// capture; those after a window closes in that call are dropped unwritten.
/// At each discontinuity, after the policy, capture is told of it, which
/// closes an open window. A frame the listening had to read and the ring no
/// longer holds fails the consumer, naming the least `front_end.retain_frames`. A
/// run that ends says nothing of a window still open.
///
/// With the transcribing, every claim of the beams is handed to the wake
/// hints before the policy, and each utterance capture says is decided on
/// when it is said: the phrase of the wake word whose claim its opening
/// is, or none, by the rule of `//sansio/wake_hint`'s crate documentation.
/// That rule's properties hold where claims are handed in by their
/// `wake_end`s to within its window; a block of at most one chunk of the
/// scorer hands them in that order exactly, and a block completing `n`
/// chunks hands them out of order by at most `n − 1` chunks. The consumer
/// does not check it.
///
/// With the transcribing, each utterance capture settles is queued, and the
/// queue is emptied at every showing of the rings, before the listening
/// reads and again after the probabilities of the call are handed on, and
/// once more at [`Consumer::finish`], before the front end's closing lines.
/// Each utterance, in the order settled, is written `utterance_unread` when
/// the beams' ring no longer holds its whole span, or its span starts before
/// a break its window opened after; else its beam over its
/// span is converted at the listening's gain and handed to the transcriber
/// with the phrase decided for it, `transcript` or `transcript_failed`
/// written with the phrase's word as `hint_word`, and the transcript gate's
/// `transcript_gate` after it. So the transcribing lines of an utterance that
/// ended its window follow its `utterance_settled` and `listen_closed`
/// directly; of one a grant or a discontinuity settled, they come at the next
/// showing or the finish. A call of the consumer, its finish included, may
/// block for as long as the transcriber's budget, so a caller behind a
/// capture gives it none. When the consumer has finished, every
/// `utterance_settled` is answered by exactly one of `transcript`,
/// `transcript_failed` and `utterance_unread`; a consumer that failed is not
/// finished, and a settled utterance may be left unanswered; an utterance
/// said and not settled when the run ends is not answered.
///
/// **Clocks.** Both scored streams are on the captured stream's clock in the
/// one epoch it is told at [`Built::start`], and it is told no other. The
/// beams keep the capture's clock, epoch and indices, so the span of a
/// discontinuity the pipeline addresses to the captured stream is the same
/// indices of the beams' stream; this is the one place the consumer relies
/// on it. The policy is handed the beams' claims alone, all on that clock in
/// that epoch, and each request is given that epoch for the arbiter. The
/// listening listens on the granted claim's own stream, the beams', so a
/// window's indices and the claim's are of that one clock in that one epoch.
/// An utterance read back is addressed by its own envelope, of that clock in
/// that epoch, and its frames are handed at the clock's nominal rate; a
/// text, a confidence and a failure are on no clock. Every line carries its
/// stream, that epoch and its span; `ts_ms` is the host's wall clock.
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
    /// How far a read reaches back besides, in frames of the captured
    /// stream's clock ([`reach`]).
    reach: u64,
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
                    least: least_retain_frames(self.lags, self.reach, frames),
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

    /// The front end's finish, after, with the transcribing, every utterance
    /// settled and not yet read is read against the beams' ring as it stands.
    /// The scoring has nothing to finish: a trailing partial chunk is not
    /// scored. An utterance said and not settled is not settled here, and a
    /// window still open is not closed.
    fn finish(&mut self) -> Result<(), WakeError> {
        let listening = self
            .deciding
            .as_mut()
            .and_then(|deciding| deciding.listening.as_mut());
        self.front.finish_with(|rings, lines| {
            if let Some(listening) = listening {
                listening.transcribe_settled(rings.beams, lines).expect(
                    "an utterance's frames were converted on its channel at its gain when it \
                     was scored, so none is not finite",
                );
            }
        });
        Ok(())
    }
}

impl<F: Write + Send + 'static> Replayed for WakeFrontEnd<F> {
    /// `front_end_started` without `queue_blocks`, then
    /// `wake_scoring_started`, then with the deciding
    /// `wake_deciding_started`, then with the listening `listening_started`,
    /// then with the transcribing `transcribing_started`.
    fn started<W: Write>(&self, out: &mut Lines<W>) {
        self.announcement().started(out, None);
    }

    fn lines_failed(&self) -> bool {
        self.front.lines_failed()
    }

    fn refuser(&self) -> &'static str {
        "the front end"
    }
}

/// The scoring behind the pipeline inside one call: the beams then the
/// captured microphones read at every showing of the rings, and both streams
/// told of each discontinuity, in that order; with the deciding, the policy
/// handed each claim, told the bound after the beams are read, and told each
/// discontinuity after the scoring; with the listening, an open window's
/// beam read after the bound and before the microphones, and capture told
/// each discontinuity after the policy. The first failure is kept and
/// nothing is done after it.
// TODO(bench-consumer-repeats-the-turn-pipeline): //process/turn_pipeline
// calls the policy, the arbiter, capture and the speech scorer over the same
// rings in this order, with the same reach-back and pending-claims arithmetic.
struct Scorer<'a> {
    scoring: &'a mut Scoring,
    deciding: Option<&'a mut Deciding>,
    beams: StreamKey,
    mics: StreamKey,
    failed: Option<WakeError>,
}

impl Scorer<'_> {
    fn listening(&mut self) -> Option<&mut Listening> {
        self.deciding.as_deref_mut()?.listening.as_mut()
    }
}

impl<F: Write> Follow<F> for Scorer<'_> {
    fn wrote(&mut self, rings: Rings<'_>, lines: &mut Lines<F>) {
        if self.failed.is_some() {
            return;
        }
        let lag = self.scoring.timing().lag;
        if let Some(listening) = self.listening() {
            listening.shown(rings.beams);
        }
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
        let listened = beams.and_then(|()| match self.listening() {
            None => Ok(()),
            Some(listening) => listening.read(rings.beams, lines),
        });
        if let Err(error) =
            listened.and_then(|()| score(&mut *self.scoring, rings.captured_mics, lines, None))
        {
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
            return;
        }
        if let Some(listening) = self.listening() {
            listening.discontinuity(lines, span.end());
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
    refused.map_or(Ok(()), Err)
}

/// The deciding inside one call: the policy made of its words, the claims
/// pending, where its requests go, and the listening each grant is handed
/// to.
struct Decider<'p, 's> {
    policy: Policy<'p>,
    pending: &'s mut Pending<PENDING_CLAIMS>,
    requests: Requests,
    listening: Option<&'s mut Listening>,
}

impl Decider<'_, '_> {
    /// Hands the policy one claim, writing what it says.
    fn claim<F: Write>(
        &mut self,
        lines: &mut Lines<F>,
        claim: Message<wake_claim::WakeClaim<'_>>,
    ) -> Result<(), PolicyError> {
        let requests = self.requests;
        let listening = &mut self.listening;
        self.pending.claim(self.policy, claim, &mut |said| {
            requests.decided(lines, listening.as_deref_mut(), said)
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
        let listening = &mut self.listening;
        self.pending.heard_through(self.policy, end, &mut |said| {
            requests.decided(lines, listening.as_deref_mut(), said)
        })
    }

    /// Tells the policy of a discontinuity, writing what it says.
    fn discontinuity<F: Write>(&mut self, lines: &mut Lines<F>) -> Result<(), PolicyError> {
        let requests = self.requests;
        let listening = &mut self.listening;
        self.pending.discontinuity(self.policy, &mut |said| {
            requests.decided(lines, listening.as_deref_mut(), said)
        })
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
    /// ruling is written after it; with `listening`, a grant is then handed
    /// to it under its address less the epoch.
    fn decided<F: Write>(
        self,
        lines: &mut Lines<F>,
        mut listening: Option<&mut Listening>,
        said: PolicySaid<'_>,
    ) {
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
                    wake_lines::ruling(lines, &ruling);
                    if let (Ruling::Granted(granted), Some(listening)) =
                        (ruling, listening.as_deref_mut())
                    {
                        let address = granted.request.address;
                        let request = Message {
                            stream: address.stream,
                            span: address.span,
                            body: granted.request.body,
                        };
                        listening.granted(lines, request);
                    }
                });
            }
        }
    }
}

/// One thing the scoring said, as [`said_line`] writes it; with `decider`,
/// unless an earlier claim was refused, a claim is then handed to its
/// listening, which tells the wake hints, and after it to the policy, and a
/// refusal of either is kept in `refused`.
///
/// **Clocks.** The listening is handed the claim addressed as said, epoch
/// included; the policy, its address less the epoch.
fn say<F: Write>(
    lines: &mut Lines<F>,
    decider: Option<&mut Decider<'_, '_>>,
    refused: &mut Option<WakeError>,
    said: Said<'_>,
) {
    said_line(lines, said);
    if let Said::Claim(c) = said
        && let Some(decider) = decider
        && refused.is_none()
    {
        if let Some(listening) = decider.listening.as_deref_mut()
            && let Err(error) = listening.claimed(&c)
        {
            *refused = Some(WakeError::Hint(error));
            return;
        }
        let claim = Message {
            stream: c.address.stream,
            span: c.address.span,
            body: c.body,
        };
        if let Err(error) = decider.claim(lines, claim) {
            *refused = Some(WakeError::Policy(error));
        }
    }
}

/// One thing the scoring said, as its line: `wake_score`, `wake_claim`,
/// `wake_crossing`, `wake_clipped` or `wake_reset`. Each body is taken apart
/// whole, so a field the scoring's bodies gain does not compile here until
/// its line carries it.
///
/// **Clocks.** Each line carries the message's full address, as said;
/// nothing is re-stamped, and nothing is assumed of one call against the
/// next.
pub fn said_line<F: Write>(lines: &mut Lines<F>, said: Said<'_>) {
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

#[cfg(test)]
mod tests {
    use brenn_stage::{Address, Span};
    use openwakeword::heard_frames;
    use openwakeword_embeddings::CHUNK_FRAMES;
    use recorded_series::Shared;
    use serde_json::Value;
    use wake_claim::WakeClaim;

    use super::*;

    const EPOCH: EpochId = EpochId(7);

    /// A claim of `word` on beam `channel`: the reach back of a head of
    /// sixteen embeddings from frame 0, its chunk the last of it.
    fn claim(word: &str, channel: usize) -> Said<'_> {
        Said::Claim(Addressed {
            address: Address {
                stream: StreamKey(9),
                epoch: EPOCH,
                span: Span::new(0, heard_frames(16)).unwrap(),
            },
            body: WakeClaim {
                word,
                channel,
                score: 0.9,
                level: 1e-4,
                direction: Direction::FixedBeam { angle: 0.0 },
                wake_end: heard_frames(16) - CHUNK_FRAMES,
            },
        })
    }

    #[test]
    fn a_refused_claim_is_kept_and_no_later_claim_is_handed_in() {
        let decide = Decide {
            words: vec![DecideWord {
                word: "hey_jarvis".to_owned(),
                meaning: MeaningArg::Command("pod.command".to_owned()),
                level_floor: None,
            }],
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
            listening: None,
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
        assert!(matches!(
            refused,
            Some(WakeError::Policy(PolicyError::UnknownWord))
        ));
        let events: Vec<Value> = out.lines().iter().map(|l| l["event"].clone()).collect();
        assert_eq!(events, ["wake_claim", "wake_claim"]);
        assert_eq!(
            WakeError::Policy(PolicyError::UnknownWord).to_string(),
            "the wake policy: a claim of a word the policy has no entry for"
        );
    }
}
