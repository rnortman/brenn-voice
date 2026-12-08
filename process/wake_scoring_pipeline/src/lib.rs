//! Wake scoring as glue: openWakeWord scorers over every channel of a stream
//! of beams and over one channel of a stream of microphones, with a
//! [`WakeClaim`] for every fire on a beam.
//!
//! [`Scoring`] is glue in the sense of `brenn_stage`'s documentation: it holds
//! one scorer's state per scored channel, calls them in a fixed order, and
//! gives every message it passes on its full address. It holds no decision:
//! each word's threshold is given to [`OwwStream::arm`], the level is
//! [`mean_square`]'s, and the gain is applied by [`f32_to_s16`]. One word or
//! more are scored on every scored channel, word `i` by the models' head `i`,
//! over one front per channel: the channel's embeddings are computed once and
//! handed to its heads. Every beam that fires claims, under the
//! word that fired; nothing picks among beams or among words. The
//! single-microphone detector is scored and logged, and never claims.
//!
//! It is shown the streams through [`FrameSource<f32>`], whoever holds them,
//! with [`Scoring::score`], and is told of what the sources do not show with
//! [`Scoring::discontinuity`] and [`Scoring::epoch_began`]. Each channel's new
//! frames are converted to 16 bits at the gain into a buffer the glue owns,
//! and read from there by the channel's [`ChannelScorer`], which hands the
//! front's embeddings to the heads one at a time, in order.
//! [`ChannelScorer`] is the per-channel driver on its own, for a caller that
//! scores one channel without the claims.
//!
//! **Allocation.** It allocates: the front and the heads do on every chunk,
//! and the glue's buffers grow to the longest span read. It is in no tier and has
//! no no-allocation test.
//!
//! Its state can be saved to bytes with [`Scoring::save`] and restored with
//! [`Scoring::restore`] into glue built from the same words, beams and
//! microphone, which then continues exactly as the saved glue would.
//!
//! # What it says
//!
//! What it says is a function of the sequence of calls and their arguments;
//! it reads no clock. How the frames are cut into calls is part of that
//! sequence, and part of what it says depends on the cut.
//!
//! - **Does not depend on the cut.** For one scored channel taken alone: its
//!   [`Said::Score`], [`Said::Claim`] and [`Said::Crossing`] messages, their
//!   addresses and bodies, in their order, which is chunk by chunk and,
//!   within a chunk, word by word, each word's score followed directly by its
//!   claim or crossing if it fired; for one stream, its [`Said::Reset`]
//!   messages and where they fall among each of its channels' scores; and the
//!   count of samples saturated on one channel between two discontinuities,
//!   the sum of its [`Said::Clipped`] messages' `samples`. Every scored chunk
//!   is on a grid anchored where its stream first read after a start or a
//!   discontinuity, and every frame is read.
//! - **Depends on the cut.** The order of messages across channels and across
//!   streams: one call finishes one channel's chunks before the next
//!   channel's, so a call that completes two chunks says channel 0's two
//!   before channel 1's, and two calls completing one chunk each alternate.
//!   And each [`Said::Clipped`]'s span and count, which are of the span one
//!   call read.
//!
//! A comparison of two runs that cut the same frames differently compares the
//! first list, channel by channel; a comparison of two runs with the same cuts
//! may compare every message in order.
//!
//! # Clocks
//!
//! Two streams, each registered on the clock its configuration names, which
//! may be two clocks or one. Beside the table the glue holds one row per
//! clock with the identity of its current epoch once [`Scoring::epoch_began`]
//! has stated it, and it asks the table for a stream's clock before every
//! call that names the stream. Every index it takes or says is a frame of the
//! named stream's clock in that clock's stated epoch, and every message
//! carries its stream, that epoch and its span. A source shows frames of the
//! current epoch only. Where frames are missing the caller says so: a loss or
//! a break with [`Scoring::discontinuity`], the end of an epoch with
//! [`Scoring::epoch_began`]. No index crosses from one stream to another. A
//! threshold, a gain, a score and a level are on no clock; the scorer's
//! [`Scoring::timing`] is in frames of the scored stream's clock.

use audio_input::{ConvertError, f32_to_s16};
use brenn_acoustics::level::{LevelError, mean_square};
use brenn_stage::saved::{Put, Refused, Take};
use brenn_stage::{
    Address, Addressed, ClockEpochs, ClockError, ClockId, ClockSpec, EpochId, FrameSource, Message,
    MessageSink, Planar, Span, SpanError, StreamClocks, StreamKey, Timing, chunks,
};
use openwakeword::{
    ChunkScore, HeadScore, OWW_SAMPLE_RATE_HZ, OwwError, OwwHeads, OwwStream, WakeDetected,
};
use openwakeword_embeddings::{
    EMBEDDING_TIMING, Embedding, EmbeddingError, EmbeddingStream, OwwFront,
};
use wake_claim::{Direction, WakeClaim};

/// Frames from a [`WakeClaim`]'s `wake_end` to the end of its envelope's
/// span, the end of the chunk that fired, at which it is said: frames of the
/// scored stream's clock. No claim this glue says ends, as a span, further
/// after its `wake_end`.
pub const CLAIM_LAG_FRAMES: u64 = openwakeword::WAKE_END_LAG_SAMPLES;

/// Channel `channel` of `span` of `source`, converted by [`f32_to_s16`] at
/// `gain` into `out`, which is resized to the span's length: `out[i]` is
/// frame `span.start() + i`. Returns how many samples saturated. Refuses as
/// [`f32_to_s16`] does, with a [`ConvertError::NonFinite`]'s `at` counted
/// from the span's start; `out`'s contents are then unspecified. Allocates
/// only to grow `out`.
///
/// **Clocks.** `span` is in `source`'s stream's indices; it reads nothing
/// else of a clock and assumes nothing of one call after another.
///
/// # Panics
///
/// As [`chunks`]: on a channel the source does not have or a span it does
/// not hold.
pub fn channel_to_s16(
    source: &(impl FrameSource<f32> + ?Sized),
    channel: usize,
    span: Span,
    gain: f64,
    out: &mut Vec<i16>,
) -> Result<u64, ConvertError> {
    out.clear();
    out.resize(span.len() as usize, 0);
    let mut at = 0;
    let mut saturated = 0;
    for piece in chunks(source, channel, span) {
        saturated +=
            f32_to_s16(piece, gain, &mut out[at..at + piece.len()]).map_err(|e| match e {
                ConvertError::NonFinite { at: in_piece } => {
                    ConvertError::NonFinite { at: at + in_piece }
                }
                e => e,
            })?;
        at += piece.len();
    }
    Ok(saturated)
}

/// The models the glue scores with: the front, and the heads loaded over its
/// seed, `OwwHeads::from_bytes` handed `front.seed()`. The glue does not check
/// that pairing and cannot: heads over another front's seed score, for their
/// look-back after every start or discontinuity, windows that mix the two
/// fronts' embeddings. `//io/wake_head_files` and `//tools/oww_test_data`
/// each build their heads over the seed of the front they return with them.
pub struct Models {
    /// The front, run once per chunk of a scored channel.
    pub front: OwwFront,
    /// The heads, run on the front's embeddings.
    pub heads: OwwHeads,
}

impl From<(OwwFront, OwwHeads)> for Models {
    fn from((front, heads): (OwwFront, OwwHeads)) -> Models {
        Models { front, heads }
    }
}

/// What failed in a [`ChannelScorer::score`]: the front or the heads.
#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    /// The front refused the span or failed.
    #[error(transparent)]
    Embeddings(EmbeddingError),
    /// The heads refused an embedding or failed.
    #[error(transparent)]
    Heads(OwwError),
}

/// One scored channel: the front's state and the heads' state, driven
/// together. Each call embeds a span and hands every embedding, in order, to
/// the heads; [`ChannelScorer::reset`], [`ChannelScorer::save`] and
/// [`ChannelScorer::restore`] take both states together, so the two are
/// always anchored at the same frame, which [`Scoring::timing`]'s sum of the
/// two contexts assumes. The front's embeddings of a call are collected in a
/// buffer it owns, which grows to the most chunks one call completes.
///
/// **Clocks.** One channel of one stream, on that stream's clock in one
/// epoch. The spans of consecutive calls are consecutive frames of that
/// epoch: the front refuses a span that does not start where the last one
/// ended, and a loss, a break or a new epoch is the caller's to state with
/// [`ChannelScorer::reset`] before the next span. Every message is stamped
/// with the source's stream and its chunk's span and names no epoch; the
/// chunk handed to [`ChannelScorer::arm`] and what it returns are frames of
/// the same clock.
#[derive(Clone)]
pub struct ChannelScorer {
    embeddings: EmbeddingStream,
    heads: OwwStream,
    /// The front's embeddings of one call, reused.
    scratch: Vec<Message<Embedding>>,
}

impl ChannelScorer {
    /// Fresh states for `models`' front and heads, anchored by the first
    /// span they are handed.
    pub fn new(models: &Models) -> ChannelScorer {
        ChannelScorer {
            embeddings: EmbeddingStream::new(),
            heads: OwwStream::new(&models.heads),
            scratch: Vec::new(),
        }
    }

    /// Resets both states: the next span handed anchors them again. The
    /// discontinuity operation, for any frames the channel will not be
    /// given.
    pub fn reset(&mut self) {
        self.embeddings.reset();
        self.heads.reset();
    }

    /// Embeds `span` of `audio` with `models.front` and scores each
    /// embedding, in order, with `models.heads`, handing `messages` one
    /// message per head per chunk the span completes, chunk by chunk and,
    /// within a chunk, in head order.
    ///
    /// Refuses, before anything changes, heads stopped by a failure or of
    /// other windows than this scorer was made for, as [`OwwStream::check`]
    /// does, as [`ChannelError::Heads`]. Then refuses or fails as
    /// [`EmbeddingStream::embed`] does, as [`ChannelError::Embeddings`],
    /// before any embedding is scored; then fails as [`OwwStream::score`]
    /// does on a head's failure, as [`ChannelError::Heads`], after which
    /// every call is refused until [`ChannelScorer::reset`]. On a failure of
    /// the heads, the messages of the chunks before the one that failed have
    /// been handed to `messages`; a caller that says nothing of a failed
    /// call collects them and drops them. `models` are the ones this scorer
    /// was made for; only the heads' windows are checked.
    pub fn score(
        &mut self,
        models: &mut Models,
        audio: &(impl FrameSource<i16> + ?Sized),
        span: Span,
        messages: &mut impl MessageSink<Message<HeadScore>>,
    ) -> Result<(), ChannelError> {
        self.heads
            .check(&models.heads)
            .map_err(ChannelError::Heads)?;
        let scratch = &mut self.scratch;
        scratch.clear();
        self.embeddings
            .embed(&mut models.front, audio, span, &mut |m| scratch.push(m))
            .map_err(ChannelError::Embeddings)?;
        for embedding in scratch.iter() {
            self.heads
                .score(&mut models.heads, embedding, &mut *messages)
                .map_err(ChannelError::Heads)?;
        }
        Ok(())
    }

    /// [`OwwStream::arm`] on the heads' state: head `head`'s `score` of the
    /// chunk `chunk` against `threshold`, under that head's refractory.
    ///
    /// Panics if `head` is not below the models' head count.
    pub fn arm(
        &mut self,
        head: usize,
        chunk: Span,
        score: f32,
        threshold: f32,
    ) -> Option<WakeDetected> {
        self.heads.arm(head, chunk, score, threshold)
    }

    /// Saves the front's state and then the heads', as `brenn_stage::saved`
    /// states; the buffer is scratch and is not saved.
    pub fn save(&self, put: &mut Put<'_>) {
        self.embeddings.save(put);
        self.heads.save(put);
    }

    /// Restores what [`ChannelScorer::save`] saved, into a scorer made for
    /// heads of the same windows: it then continues exactly as the saved one
    /// would. Refuses whatever either state's restore refuses, heads of other
    /// windows among it, and then changes nothing, `take` included.
    pub fn restore(&mut self, take: &mut Take<'_>) -> Result<(), Refused> {
        let mut ahead = take.clone();
        let mut embeddings = self.embeddings.clone();
        let mut heads = self.heads.clone();
        embeddings.restore(&mut ahead)?;
        heads.restore(&mut ahead)?;
        self.embeddings = embeddings;
        self.heads = heads;
        *take = ahead;
        Ok(())
    }
}

/// A word scored, and the threshold its scores are armed at. Word `i` of a
/// [`Config`] is scored by head `i` of the models.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Word<'a> {
    /// The word's name: a label every message about it carries. Two words of
    /// one [`Config`] have two names.
    pub name: &'a str,
    /// The threshold given to the scorer's `arm` on every scored chunk. On no
    /// clock.
    pub threshold: f32,
}

/// How a [`Scoring`] is built.
///
/// Each stream is registered on its clock, which must have a nominal rate of
/// [`OWW_SAMPLE_RATE_HZ`]; the two may be one clock or two. The gain is on no
/// clock.
#[derive(Clone, Copy, Debug)]
pub struct Config<'a> {
    /// The words scored, one or more, in the order of the models' heads.
    pub words: &'a [Word<'a>],
    /// The factor every scored sample is multiplied by on its way to 16 bits.
    pub gain: f64,
    /// The beams' stream.
    pub beams: StreamKey,
    /// The beams' clock.
    pub beams_clock: ClockSpec,
    /// Where each of the beams' channels listens, in channel order: one
    /// scored channel per entry.
    pub beam_directions: &'a [Direction],
    /// The single-microphone detector's stream: a stream of microphones.
    pub mics: StreamKey,
    /// The microphones' clock.
    pub mics_clock: ClockSpec,
    /// The channels of the microphones' stream.
    pub mics_channels: usize,
    /// The one channel of it that is scored.
    pub mic: usize,
}

/// One chunk of one channel: its score, or a warm-up chunk. Addressed to the
/// chunk's span.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scored<'w> {
    /// The word scored.
    pub word: &'w str,
    /// The channel of the stream.
    pub channel: usize,
    /// The scorer's statement of the chunk.
    pub score: ChunkScore,
}

/// The single microphone fired: logged, and never a claim. Addressed to the
/// audio the firing score read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crossing<'w> {
    /// The word scored.
    pub word: &'w str,
    /// The channel of the stream.
    pub channel: usize,
    /// The score that fired.
    pub score: f32,
    /// Where the scorer places the end of the word: an index of the stream's
    /// clock in the envelope's epoch.
    pub wake_end: u64,
}

/// Samples of one channel saturated under the gain, in the span one call of
/// [`Scoring::score`] read, which is its address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clipped {
    /// The channel of the stream.
    pub channel: usize,
    /// How many of the span's samples of that channel saturated.
    pub samples: u64,
}

/// A stream's scorers were reset: addressed to the span
/// [`Scoring::discontinuity`] was given, or at a new epoch to the empty span
/// at the index the stream had read to, in the epoch that ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reset;

/// What the scoring says, each under its full address.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Said<'w> {
    /// One chunk of one channel: a score, or a warm-up chunk.
    Score(Addressed<Scored<'w>>),
    /// A beam fired, addressed to the audio the firing score read.
    Claim(Addressed<WakeClaim<'w>>),
    /// The single microphone fired: logged, and never a claim.
    Crossing(Addressed<Crossing<'w>>),
    /// Samples of one channel saturated under the gain, in the span one call
    /// of [`Scoring::score`] read: the address is that span, which is the
    /// caller's cut.
    Clipped(Addressed<Clipped>),
    /// A scored stream's scorers were told of a discontinuity.
    Reset(Addressed<Reset>),
}

/// Why a [`Scoring`] refused its configuration or a call.
///
/// Its indices and spans are frames of the named stream's clock in that
/// clock's stated epoch.
#[derive(Debug, thiserror::Error)]
pub enum ScoringError {
    /// No word is scored.
    #[error("no word is scored")]
    NoWords,
    /// A word's name is empty.
    #[error("a word's name is empty")]
    EmptyWord,
    /// Word `index` of [`Config::words`] has the name of an earlier word.
    #[error("word {index} is named by an earlier entry")]
    DuplicateWord { index: usize },
    /// The models hold another count of heads than there are words.
    #[error("{words} words scored by {heads} wake heads")]
    Heads { words: usize, heads: usize },
    /// No beam's direction was given.
    #[error("no beam is scored")]
    NoBeams,
    /// The microphone scored is not below the stream's channels.
    #[error("microphone {mic} of a stream of {channels} channels")]
    Mic { mic: usize, channels: usize },
    /// A stream's clock does not run at the scorer's rate.
    #[error(
        "stream {} is on a clock of {clock_hz} Hz and the scorer takes {OWW_SAMPLE_RATE_HZ} Hz",
        stream.0
    )]
    Rate { stream: StreamKey, clock_hz: u32 },
    /// The gain is not finite or not above zero.
    #[error("a gain of {gain} is not a finite factor above zero")]
    Gain { gain: f64 },
    /// The table of clocks refused: two equal keys, or one clock at two
    /// rates.
    #[error(transparent)]
    Clock(#[from] ClockError),
    /// The stream is neither of the two scored.
    #[error("stream {} is not scored", stream.0)]
    UnknownStream { stream: StreamKey },
    /// No scored stream is on the clock.
    #[error("no scored stream is on clock {}", clock.0)]
    UnknownClock { clock: ClockId },
    /// No epoch of the stream's clock has been stated.
    #[error("no epoch of the clock of stream {} has been stated", stream.0)]
    NoEpoch { stream: StreamKey },
    /// The source has another channel count than the stream configured.
    #[error("stream {} has {expected} channels and the source {got}", stream.0)]
    Channels {
        stream: StreamKey,
        expected: usize,
        got: usize,
    },
    /// The source does not hold the frame where reading goes on, or holds
    /// frames before it that the stream has not read: frames went by unread,
    /// or the source is behind where the stream goes on from.
    #[error(
        "stream {} reads on from frame {expected} and the source holds {held}",
        stream.0
    )]
    Missed {
        stream: StreamKey,
        expected: u64,
        held: Span,
    },
    /// A discontinuity stated behind frames already shown.
    #[error(
        "a discontinuity of stream {} at {span} is behind frame {read_to}, read already",
        stream.0
    )]
    DiscontinuityBehind {
        stream: StreamKey,
        read_to: u64,
        span: Span,
    },
    /// A discontinuity stated elsewhere than at the frame the stream goes on
    /// from: where it read to, or the end of a discontinuity stated since.
    /// Frames between were never shown, or were stated lost already.
    #[error(
        "a discontinuity of stream {} at {span} where the stream goes on from frame {next}",
        stream.0
    )]
    DiscontinuityElsewhere {
        stream: StreamKey,
        next: u64,
        span: Span,
    },
    /// A sample of a scored channel is not finite: `frame` is its index.
    #[error("stream {} channel {channel}: frame {frame} is not finite", stream.0)]
    NonFinite {
        stream: StreamKey,
        channel: usize,
        frame: u64,
    },
    /// A scored channel's heads failed.
    #[error("stream {} channel {channel}: the scorer: {error}", stream.0)]
    Scorer {
        stream: StreamKey,
        channel: usize,
        error: OwwError,
    },
    /// A scored channel's front failed.
    #[error("stream {} channel {channel}: the scorer: {error}", stream.0)]
    Embeddings {
        stream: StreamKey,
        channel: usize,
        error: EmbeddingError,
    },
    /// The level of a claim's span was refused for another reason than the
    /// span not being held, which is [`ScoringError::ClaimSpanNotHeld`].
    #[error("the level: {0}")]
    Level(LevelError),
    /// A claim's span is no longer held by the source.
    #[error(
        "a claim of stream {} over {span} where the source holds {held}",
        stream.0
    )]
    ClaimSpanNotHeld {
        stream: StreamKey,
        span: Span,
        held: Span,
    },
    /// [`Scoring::restore`] refused the saved bytes.
    #[error("restoring the wake scoring: {0}")]
    Restore(Refused),
    /// An earlier call failed part-way and the scoring is unusable.
    #[error("an earlier call failed and the wake scoring is unusable")]
    Unusable,
}

/// A word scored: its name, and the threshold its head's scores are armed at.
struct WordState {
    name: Box<str>,
    threshold: f32,
}

/// One scored channel: its scorer, and where it listens if it claims.
#[derive(Clone)]
struct Scorer {
    channel: usize,
    scorer: ChannelScorer,
    /// `Some` for a beam, which claims; `None` for the microphone, which
    /// crosses.
    direction: Option<Direction>,
}

/// One scored stream.
#[derive(Clone)]
struct StreamState {
    key: StreamKey,
    channels: usize,
    scorers: Box<[Scorer]>,
    /// The index after the last frame read in the current epoch; `None`
    /// until a frame has been read in it.
    read_to: Option<u64>,
    /// The latest discontinuity stated since the last read: reading goes on
    /// from its end.
    pending: Option<Span>,
}

impl StreamState {
    /// The frame the stream goes on from: the end of a discontinuity stated
    /// since the last read, else where it read to; `None` if neither.
    fn next(&self) -> Option<u64> {
        self.pending.map(|d| d.end()).or(self.read_to)
    }
}

/// The streams scored, and so the most clocks the glue holds an epoch for.
const STREAMS: usize = 2;

/// [`Scoring`]'s mark in saved bytes.
const MARK: u32 = u32::from_le_bytes(*b"wsc2");

/// Wake scorers over a stream of beams and one channel of a stream of
/// microphones. The [crate documentation](crate) says what it says, what
/// depends on how the frames are cut into calls, and its clocks.
///
/// A refusal documented as made before anything changes leaves the glue as
/// it was and usable. A failure while a call reads, converts, scores or
/// measures leaves it unusable: every later call answers
/// [`ScoringError::Unusable`].
pub struct Scoring {
    models: Models,
    /// In head order.
    words: Box<[WordState]>,
    gain: f64,
    clocks: StreamClocks<STREAMS>,
    epochs: ClockEpochs<STREAMS>,
    streams: [StreamState; STREAMS],
    /// One channel's new frames, converted, for the front to read.
    samples: Vec<i16>,
    /// The heads' messages of one channel in one call.
    chunks: Vec<Message<HeadScore>>,
    usable: bool,
}

impl Scoring {
    /// Scorers over `config`'s streams, on `models`; no epoch stated.
    ///
    /// Refuses, before anything is built: no word; a word with an empty name;
    /// a name stated twice ([`ScoringError::DuplicateWord`]); models whose
    /// count of heads is not the count of words ([`ScoringError::Heads`]); no
    /// beam; a
    /// microphone not below the microphones' channels; a clock whose nominal
    /// rate is not [`OWW_SAMPLE_RATE_HZ`]; equal keys, or one clock offered at
    /// two rates ([`ScoringError::Clock`]); a gain that is not finite or not
    /// above zero.
    pub fn new(config: Config<'_>, models: Models) -> Result<Scoring, ScoringError> {
        if config.words.is_empty() {
            return Err(ScoringError::NoWords);
        }
        for (i, word) in config.words.iter().enumerate() {
            if word.name.is_empty() {
                return Err(ScoringError::EmptyWord);
            }
            if config.words[..i].iter().any(|w| w.name == word.name) {
                return Err(ScoringError::DuplicateWord { index: i });
            }
        }
        if models.heads.heads() != config.words.len() {
            return Err(ScoringError::Heads {
                words: config.words.len(),
                heads: models.heads.heads(),
            });
        }
        if config.beam_directions.is_empty() {
            return Err(ScoringError::NoBeams);
        }
        if config.mic >= config.mics_channels {
            return Err(ScoringError::Mic {
                mic: config.mic,
                channels: config.mics_channels,
            });
        }
        for (stream, clock) in [
            (config.beams, config.beams_clock),
            (config.mics, config.mics_clock),
        ] {
            if clock.nominal_hz.get() != OWW_SAMPLE_RATE_HZ {
                return Err(ScoringError::Rate {
                    stream,
                    clock_hz: clock.nominal_hz.get(),
                });
            }
        }
        let mut clocks = StreamClocks::new();
        clocks.register(config.beams, config.beams_clock)?;
        clocks.register(config.mics, config.mics_clock)?;
        if !(config.gain.is_finite() && config.gain > 0.0) {
            return Err(ScoringError::Gain { gain: config.gain });
        }

        let beams = StreamState {
            key: config.beams,
            channels: config.beam_directions.len(),
            scorers: config
                .beam_directions
                .iter()
                .enumerate()
                .map(|(channel, &direction)| Scorer {
                    channel,
                    scorer: ChannelScorer::new(&models),
                    direction: Some(direction),
                })
                .collect(),
            read_to: None,
            pending: None,
        };
        let mics = StreamState {
            key: config.mics,
            channels: config.mics_channels,
            scorers: Box::new([Scorer {
                channel: config.mic,
                scorer: ChannelScorer::new(&models),
                direction: None,
            }]),
            read_to: None,
            pending: None,
        };
        Ok(Scoring {
            models,
            words: config
                .words
                .iter()
                .map(|w| WordState {
                    name: w.name.into(),
                    threshold: w.threshold,
                })
                .collect(),
            gain: config.gain,
            clocks,
            epochs: ClockEpochs::new(),
            streams: [beams, mics],
            samples: Vec::new(),
            chunks: Vec::new(),
            usable: true,
        })
    }

    /// The scorer's timing, in frames of a scored stream's clock: the front's
    /// and the heads' added, lag `EMBEDDING_TIMING.lag` and context
    /// `EMBEDDING_TIMING.context + heads.timing().context`; 1 279 and 32 000
    /// for heads of sixteen. The sum is exact for a longest window of six or
    /// more. Under six it is longer than needed by the heads' warm-up share,
    /// at most five chunks: the glue anchors a channel's two states together,
    /// and the front's ten chunks of context already carry a chunk past the
    /// heads' warm-up.
    pub fn timing(&self) -> Timing {
        Timing {
            lag: EMBEDDING_TIMING.lag,
            context: EMBEDDING_TIMING.context + self.models.heads.timing().context,
        }
    }

    /// The loaded heads' greatest reach back, in frames of a scored stream's
    /// clock: the longest span a claim's or a crossing's address covers,
    /// `heard_frames` of the longest window.
    pub fn heard_frames(&self) -> u64 {
        self.models.heads.heard_frames()
    }

    /// The window of word `word`'s head: the count of embeddings it reads.
    /// Panics if `word` is not below the count of words.
    pub fn window(&self, word: usize) -> usize {
        self.models.heads.window(word)
    }

    /// The channel of the microphones' stream that is scored alone, as built.
    pub fn mic(&self) -> usize {
        self.streams[1].scorers[0].channel
    }

    /// States the epoch of `clock`.
    ///
    /// The first call for a clock sets its epoch, and a call with the identity
    /// already stated does nothing. A call with another identity resets every
    /// scored channel of every stream on that clock, forgets where each has
    /// read to, and sets the new one. For each of those streams that read a
    /// frame in the epoch that ended it says one [`Said::Reset`] under that
    /// epoch, at the empty span at the index read to; of a stream that read no
    /// frame of it nothing is said, as it has no index there to be addressed
    /// at. A new epoch is itself the discontinuity: a caller does not also
    /// state it with [`Scoring::discontinuity`].
    ///
    /// Refuses, before anything changes, a clock no scored stream is on.
    pub fn epoch_began(
        &mut self,
        clock: ClockId,
        epoch: EpochId,
        said: &mut impl for<'w> MessageSink<Said<'w>>,
    ) -> Result<(), ScoringError> {
        self.check_usable()?;
        let scored = self.streams.iter().any(|s| {
            self.clocks
                .shared(&[s.key])
                .expect("a scored stream is registered")
                .id
                == clock
        });
        if !scored {
            return Err(ScoringError::UnknownClock { clock });
        }
        let Some(ended) = self.epochs.began(clock, epoch)? else {
            return Ok(());
        };
        for stream in &mut self.streams {
            let on = self
                .clocks
                .shared(&[stream.key])
                .expect("a scored stream is registered");
            if on.id != clock {
                continue;
            }
            for scorer in &mut stream.scorers {
                scorer.scorer.reset();
            }
            if let Some(at) = stream.read_to.take() {
                said.emit(Said::Reset(Addressed {
                    address: Address {
                        stream: stream.key,
                        epoch: ended,
                        span: Span::new(at, at).expect("an empty span"),
                    },
                    body: Reset,
                }));
            }
            stream.pending = None;
        }
        Ok(())
    }

    /// States a discontinuity of `stream`: `span` is the frames lost, or the
    /// empty span at a break's index, in indices of the stream's clock in its
    /// stated epoch, as the caller's source of the stream states it.
    ///
    /// Resets every scored channel of the stream and says one [`Said::Reset`]
    /// addressed to the stream, the epoch and `span`, every time, whether or
    /// not the stream has read a frame and whether or not it has read one
    /// since its last reset. The stream goes on from the end of `span`: the
    /// next [`Scoring::score`] reads from there, after a break where it
    /// stopped and after a loss from the first frame after it.
    ///
    /// Refuses, before anything changes: a stream that is neither of the two;
    /// a call before its clock's epoch is stated; a `span` that starts before
    /// the index the stream has read to
    /// ([`ScoringError::DiscontinuityBehind`]); and a `span` that starts
    /// elsewhere than the frame the stream goes on from, where it read to or
    /// the end of a discontinuity stated since
    /// ([`ScoringError::DiscontinuityElsewhere`]): the caller shows a stream
    /// every frame up to a discontinuity before stating it. Of a stream that
    /// has read nothing and been told of no discontinuity in the epoch, any
    /// `span` is taken.
    pub fn discontinuity(
        &mut self,
        stream: StreamKey,
        span: Span,
        said: &mut impl for<'w> MessageSink<Said<'w>>,
    ) -> Result<(), ScoringError> {
        self.check_usable()?;
        let (index, epoch) = self.stream_and_epoch(stream)?;
        let scored = &mut self.streams[index];
        if let Some(read_to) = scored.read_to
            && span.start() < read_to
        {
            return Err(ScoringError::DiscontinuityBehind {
                stream,
                read_to,
                span,
            });
        }
        if let Some(next) = scored.next()
            && span.start() != next
        {
            return Err(ScoringError::DiscontinuityElsewhere { stream, next, span });
        }
        for scorer in &mut scored.scorers {
            scorer.scorer.reset();
        }
        scored.pending = Some(span);
        said.emit(Said::Reset(Addressed {
            address: Address {
                stream,
                epoch,
                span,
            },
            body: Reset,
        }));
        Ok(())
    }

    /// Scores the frames of `source` not yet read.
    ///
    /// Reads from the frame the stream goes on from, to the end of what the
    /// source holds: the end of a discontinuity stated since the last read
    /// (see [`Scoring::discontinuity`]), else where the stream read to. A
    /// stream that has read nothing in this epoch and been told of no
    /// discontinuity in it reads from the first frame the source holds. A
    /// stream that has read nothing and holds nothing yet reads nothing and
    /// changes nothing. For each scored channel, in channel order: the frames
    /// are converted to 16 bits at the gain, with one [`Said::Clipped`]
    /// addressed to the span read if any saturated; scored; each chunk the
    /// span completes is said, word by word in word order, as a
    /// [`Said::Score`] of the word, and each scored chunk armed at that word's
    /// threshold, its fire said directly after its score. A beam's fire is one
    /// [`Said::Claim`] addressed to the audio the firing score read, carrying
    /// the channel's level over that span and its configured direction; the
    /// microphone's fire is one [`Said::Crossing`] addressed the same way.
    ///
    /// `source`'s indices are frames of its stream's clock in that clock's
    /// stated epoch.
    ///
    /// Refuses, before anything changes: a stream that is neither of the two;
    /// a call before its clock's epoch is stated; a source of another channel
    /// count than the stream's; a source that no longer holds the frame where
    /// reading goes on, or holds nothing that far, and of a stream that has
    /// read nothing a source that holds frames before it
    /// ([`ScoringError::Missed`]): frames went by unread, which is never
    /// papered over. Fails, leaving the glue unusable: a sample that is not
    /// finite ([`ScoringError::NonFinite`], at its frame), an inference
    /// failure, in the front ([`ScoringError::Embeddings`]) or a head
    /// ([`ScoringError::Scorer`]), all three naming the stream and channel,
    /// and a claim whose span the source no longer holds
    /// ([`ScoringError::ClaimSpanNotHeld`]).
    pub fn score(
        &mut self,
        source: &(impl FrameSource<f32> + ?Sized),
        said: &mut impl for<'w> MessageSink<Said<'w>>,
    ) -> Result<(), ScoringError> {
        self.check_usable()?;
        let stream = source.stream();
        let (index, epoch) = self.stream_and_epoch(stream)?;
        let scored = &self.streams[index];
        if source.channels() != scored.channels {
            return Err(ScoringError::Channels {
                stream,
                expected: scored.channels,
                got: source.channels(),
            });
        }
        let held = source.held();
        if scored.read_to.is_none() && held.is_empty() {
            return Ok(());
        }
        let from = scored.next().unwrap_or(held.start());
        let missed = match scored.read_to {
            Some(_) => from < held.start() || from > held.end(),
            // Nothing held has been read, so nothing held may lie before it.
            None => from != held.start(),
        };
        if missed {
            return Err(ScoringError::Missed {
                stream,
                expected: from,
                held,
            });
        }
        let span = Span::new(from, held.end()).expect("from is within what is held");
        if span.is_empty() {
            let scored = &mut self.streams[index];
            scored.read_to = Some(from);
            scored.pending = None;
            return Ok(());
        }

        self.usable = false;
        let Scoring {
            models,
            words,
            gain,
            streams,
            samples,
            chunks: messages,
            ..
        } = self;
        let scored = &mut streams[index];
        for scorer in &mut scored.scorers {
            let channel = scorer.channel;
            let saturated =
                channel_to_s16(source, channel, span, *gain, samples).map_err(|e| match e {
                    ConvertError::NonFinite { at } => ScoringError::NonFinite {
                        stream,
                        channel,
                        frame: from + at as u64,
                    },
                    e => unreachable!("a gain checked by new: {e}"),
                })?;
            if saturated > 0 {
                said.emit(Said::Clipped(Addressed {
                    address: Address {
                        stream,
                        epoch,
                        span,
                    },
                    body: Clipped {
                        channel,
                        samples: saturated,
                    },
                }));
            }
            let one = [samples.as_slice()];
            let converted =
                Planar::new(stream, from, &one).expect("the span read ends within the index");
            messages.clear();
            scorer
                .scorer
                .score(models, &converted, span, &mut |m| messages.push(m))
                .map_err(|error| match error {
                    ChannelError::Embeddings(error) => ScoringError::Embeddings {
                        stream,
                        channel,
                        error,
                    },
                    ChannelError::Heads(error) => ScoringError::Scorer {
                        stream,
                        channel,
                        error,
                    },
                })?;
            for m in messages.iter() {
                let word = &words[m.body.head];
                let name: &str = &word.name;
                said.emit(Said::Score(Addressed {
                    address: Address {
                        stream,
                        epoch,
                        span: m.span,
                    },
                    body: Scored {
                        word: name,
                        channel,
                        score: m.body.score,
                    },
                }));
                let ChunkScore::Score(score) = m.body.score else {
                    continue;
                };
                let Some(fire) = scorer
                    .scorer
                    .arm(m.body.head, m.span, score, word.threshold)
                else {
                    continue;
                };
                said.emit(fired(source, scorer, fire, name, stream, epoch)?);
            }
        }
        scored.read_to = Some(span.end());
        scored.pending = None;
        self.usable = true;
        Ok(())
    }

    /// Saves the glue's state, as `brenn_stage::saved` states: behind its
    /// mark, the epochs, then for each stream in the order the configuration
    /// names them (the beams, then the microphones) where it read to, the
    /// discontinuity stated since, and each scored channel's
    /// [`ChannelScorer`] in channel order. The words, the gain, the table of
    /// clocks, the channels and the directions are configuration and are not
    /// saved; the buffers are scratch. Allocates only where `put`'s
    /// vector is short.
    ///
    /// Refuses [`ScoringError::Unusable`] on glue that is.
    ///
    /// **Clocks.** Each stream's indices are of its clock in the epoch the
    /// saved epochs name for it; saving reads no clock.
    pub fn save(&self, put: &mut Put<'_>) -> Result<(), ScoringError> {
        self.check_usable()?;
        put.mark(MARK);
        self.epochs.save(put);
        for stream in &self.streams {
            put.option(stream.read_to, Put::u64);
            put.option(stream.pending, Put::span);
            for scorer in &stream.scorers {
                scorer.scorer.save(put);
            }
        }
        Ok(())
    }

    /// Restores a state [`Scoring::save`] saved into this glue, built from a
    /// configuration of the same words, beams and microphone: it then
    /// continues exactly as the saved glue would. Each scorer is restored by
    /// position, a stream's channels in their order and each scorer's heads
    /// in the models' order, and no word's name is saved or compared: its
    /// caller answers for the state having been saved under the same words in
    /// the same order. Nor is the microphone's channel or a clock's identity
    /// compared: the microphones' scorer is restored onto the channel this
    /// glue was built with, and the saved epochs are keyed by the clocks'
    /// identities as saved, so its caller answers for the state having been
    /// saved under the same channel and the same clocks. A word's threshold
    /// and the gain are this glue's own from here on.
    ///
    /// Refuses [`ScoringError::Restore`]: another mark, bytes that end
    /// early, and whatever a scorer's restore refuses, heads of other windows
    /// among it. A refusal of the mark or the epochs changes nothing; a
    /// refusal of a later part leaves the glue unusable. Refuses
    /// [`ScoringError::Unusable`] on glue that is. Bytes left after the state
    /// are the caller's to refuse.
    ///
    /// **Clocks.** The restored glue is in the saved epoch of each clock, and
    /// its caller shows it each stream next from where the saved glue would
    /// read, in that epoch, or states a discontinuity or an epoch first.
    pub fn restore(&mut self, take: &mut Take<'_>) -> Result<(), ScoringError> {
        self.check_usable()?;
        let mut ahead = take.clone();
        let mut epochs = ClockEpochs::new();
        ahead.mark(MARK).map_err(ScoringError::Restore)?;
        epochs.restore(&mut ahead).map_err(ScoringError::Restore)?;
        self.usable = false;
        for stream in &mut self.streams {
            stream.read_to = ahead
                .option("read to", |take| take.u64())
                .map_err(ScoringError::Restore)?;
            stream.pending = ahead
                .option("discontinuity pending", |take| take.span())
                .map_err(ScoringError::Restore)?;
            for scorer in &mut stream.scorers {
                scorer
                    .scorer
                    .restore(&mut ahead)
                    .map_err(ScoringError::Restore)?;
            }
        }
        self.epochs = epochs;
        *take = ahead;
        self.usable = true;
        Ok(())
    }

    fn check_usable(&self) -> Result<(), ScoringError> {
        if self.usable {
            Ok(())
        } else {
            Err(ScoringError::Unusable)
        }
    }

    /// The position of `stream` among the scored streams, and its clock's
    /// stated epoch, asked of the table.
    fn stream_and_epoch(&self, stream: StreamKey) -> Result<(usize, EpochId), ScoringError> {
        let index = self
            .streams
            .iter()
            .position(|s| s.key == stream)
            .ok_or(ScoringError::UnknownStream { stream })?;
        let clock = self.clocks.shared(&[stream])?.id;
        let epoch = self
            .epochs
            .of(clock)
            .ok_or(ScoringError::NoEpoch { stream })?;
        Ok((index, epoch))
    }
}

/// What a fire on `scorer`'s channel says: a claim for a beam, with its level
/// over the span the score read, and a crossing for the microphone.
fn fired<'w>(
    source: &(impl FrameSource<f32> + ?Sized),
    scorer: &Scorer,
    fire: WakeDetected,
    word: &'w str,
    stream: StreamKey,
    epoch: EpochId,
) -> Result<Said<'w>, ScoringError> {
    let address = Address {
        stream,
        epoch,
        span: fire.heard,
    };
    let Some(direction) = scorer.direction else {
        return Ok(Said::Crossing(Addressed {
            address,
            body: Crossing {
                word,
                channel: scorer.channel,
                score: fire.score,
                wake_end: fire.wake_end_sample,
            },
        }));
    };
    let level = mean_square(source, scorer.channel, fire.heard).map_err(|e| match e {
        LevelError::Span(SpanError::NotHeld { asked, held }) => ScoringError::ClaimSpanNotHeld {
            stream,
            span: asked,
            held,
        },
        e => ScoringError::Level(e),
    })?;
    Ok(Said::Claim(Addressed {
        address,
        body: WakeClaim {
            word,
            channel: scorer.channel,
            score: fire.score,
            level,
            direction,
            wake_end: fire.wake_end_sample,
        },
    }))
}
