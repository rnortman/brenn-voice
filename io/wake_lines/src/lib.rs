//! What follows a wake, as event lines: the scoring, the deciding, the
//! listening and the transcribing.
//!
//! Functions over the caller's [`Lines`], in the envelope of [`event_lines`].
//! Which writer each line goes to is the caller's: each function takes the
//! `Lines` it is given. Each takes a body of this library's own plain types,
//! a [`WakeClaim`], what `wake_policy` and `wake_arbiter` say, a
//! [`SpeechProbability`], what `utterance_capture` says, a [`Transcript`] or
//! a [`Failure`], or the transcript gate's [`Decision`], under its address.
//!
//! - `wake_scoring_started`: the scoring's configuration, every word scored
//!   with its threshold and its head's window, once.
//! - `wake_score`: one chunk of one channel for one word, its score or
//!   `null` for a warm-up chunk. A run of several words writes one per word
//!   for each chunk of each channel.
//! - `wake_claim`: a beam fired for a word; the claim, which names it.
//! - `wake_crossing`: the single microphone fired for a word; logged, and
//!   never a claim.
//! - `wake_clipped`: samples of one channel saturated under the gain, in the
//!   span one call of the scoring read.
//! - `wake_reset`: a scored stream's scorers were told of a discontinuity.
//! - `wake_deciding_started`: the wake policy's words and window, its
//!   own-playback rule (`null` for none, or the mode and the tail), and the
//!   source its requests are from, once.
//! - `wake_request`: a saying's request, the claim kept and what its word
//!   means: an address with its route, or a command. Each word's sayings are
//!   decided apart, so one sound that fires two words is two requests.
//! - `wake_dropped`: a claim not acted on, and why: `own_playback`, `level`
//!   (with the floor), `same_saying` or `late`.
//! - `wake_grant`, `wake_refusal`: an arbiter's ruling on a request, with
//!   the source; a refusal with its reason.
//! - `listening_started`: the speech scorer's gain, rate and timing, every
//!   figure of the endpointing rule by its name, and the own-playback rule
//!   (`null` for none, or the mode and the tail), once.
//! - `speech_probability`: one chunk of the channel listened on, its
//!   probability of speech.
//! - `speech_clipped`: samples of the channel listened on saturated under
//!   the gain, in the span one call converted.
//! - `listen_opened`: a window opened, from where listening begins to its
//!   deadline; the channel, direction and route, and what opened it: a
//!   grant, with the granted claim's stream, span and `wake_end_frame`, or a
//!   listen request; for a window a decline gave back, and for no other,
//!   `restored_start_frame` and `restored_end_frame`, the declined
//!   utterance's span.
//! - `speech_onset`: speech began; the speech so far.
//! - `listen_held`: a run that was the wake word alone, with the window's
//!   new deadline.
//! - `utterance`: the address of an utterance's audio, as `listen_opened`
//!   states its window, why its speech ended, and `over_playback`: whether
//!   the source's own playback played over it, `true` or `false`, or `null`
//!   where the listening was told nothing of it.
//! - `utterance_withdrawn`, `utterance_settled`: an utterance already said
//!   is withdrawn, or will not be.
//! - `listen_closed`: a window closed, and why: `heard`, `nothing_heard`,
//!   `superseded`, `discontinuity` or `playback`.
//! - `listen_unopened`: a listen request that opened no window, under the
//!   request's address, with `deadline_frame`, the deadline of the window a
//!   grant opened that stood.
//! - `transcribing_started`: the transcribing's service, model and rate, and
//!   the transcript gate's figures, once.
//! - `utterance_unread`: a settled utterance whose audio was no longer held
//!   whole where it was to be read, or would have been read across a break,
//!   so it was not transcribed.
//! - `transcript`: what a transcriber heard in a settled utterance: its
//!   text, and its confidence or `null`.
//! - `transcript_failed`: a transcriber gave no transcript of a settled
//!   utterance: the kind of failure and its detail.
//! - `transcript_gate`: the transcript gate's decision on an utterance: its
//!   provenance, and dispatch, a notice with the failure's kind, or decline
//!   with the reason.
//!
//! **What a comparison may use.** Of the nine per-frame and per-saying
//! events ([`WAKE_EVENTS`]), two runs that cut the same frames into calls
//! differently agree on `wake_score`, `wake_claim` and `wake_crossing` taken
//! one channel of one stream at a time, and on `wake_reset` taken one stream
//! at a time; they may differ in the order of lines across channels and
//! across streams, and in `wake_clipped`'s spans and counts, of which only
//! the `samples` summed per channel between two resets agree. They agree on
//! `wake_request`, `wake_dropped`, `wake_grant` and `wake_refusal` in order
//! among themselves; where those fall among the score lines depends on the
//! cuts. Two runs with the same cuts agree on every line in order.
//!
//! Of the ten per-frame events of the listening ([`LISTEN_EVENTS`]), two
//! runs that cut the same frames into calls differently agree on the lines
//! in order among themselves, except `speech_clipped`'s spans and counts,
//! and except where an opening found a window open, since which frames the
//! superseded window had heard by then depends on the cut. Two runs with
//! the same cuts agree on every line in order.
//!
//! Of the four events of the transcribing ([`TRANSCRIPT_EVENTS`]): a
//! transcript is an outside input, so two runs agree on them only as far as
//! the source answered alike. With a source that answers alike, two runs
//! that cut the same frames into calls differently agree on the lines in
//! order among themselves, except for an utterance whose span starts within
//! one call's frames of the start of what the ring holds when it is read:
//! where the ring's start lies then depends on the cut, so such an
//! utterance may be read under one cut and `utterance_unread` under
//! another. Each of these lines follows the `utterance_settled` line of its
//! utterance and the `listen_closed` line of that utterance's window; after
//! a superseding grant it follows the new window's `listen_opened` too.
//!
//! **At the end of a run.** When the consumer that writes these lines
//! finished, every `utterance_settled` is followed by exactly one of
//! `transcript`, `transcript_failed` and `utterance_unread`, and each of the
//! first two by one `transcript_gate`. When the consumer failed, the record
//! ends where it failed and a settled utterance may be left without one. An
//! `utterance` line that no `utterance_settled` follows is an utterance the
//! run ended before settling, of which nothing more is said.
//!
//! **Clocks.** Every line about frames carries the full address: the stream
//! key, the epoch (`epoch_id`, 16 hex digits) and the span, as `start_frame`
//! and `end_frame`, in frames of that stream's clock in that epoch. The
//! line's address is the envelope's; nothing is re-stamped: a request, a
//! drop and a ruling carry the address of the claim they are about.
//! `wake_end_frame` is an index of the same stream's clock in the same
//! epoch. `wake_scoring_started` states each stream's clock and epoch, and
//! the scorer's lag, context and heard span in frames of a scored stream's
//! clock; `wake_deciding_started`'s `saying_frames` and `tail_frames` are
//! frames of the claims' streams' clock. A threshold, a gain, a score, a level, a level floor and
//! a source are on no clock. A listening line's address is of the stream
//! listened on; a grant's `claim_stream_key`, `claim_start_frame`,
//! `claim_end_frame` and `wake_end_frame`, `listen_held`'s
//! `wake_end_frame` and `deadline_frame`, `listen_opened`'s
//! `restored_start_frame` and `restored_end_frame`, and `listen_unopened`'s
//! `deadline_frame`, are indices of the same clock in the same epoch, which
//! the listening's caller holds.
//! `listening_started`'s timing, every length of its rule and its
//! `tail_frames` are frames of the stream listened on's clock. A probability and a route are on no
//! clock. A transcribing line's address is its utterance's, as `utterance`
//! states it; `transcribing_started`'s `rate_hz` is the rate of the frames a
//! transcriber is handed. A text, a confidence, a failure, a provenance, a
//! verdict and the gate's figures are on no clock. An `f32` is printed in
//! its shortest form that reads back to the same value.

use std::io::Write;

use brenn_stage::{Address, Addressed, ClockId, EpochId, Message, StreamKey, Timing};
use event_lines::{AddressLine, Lines};
use serde::Serialize;
use speech_probability::SpeechProbability;
use transcript::{Failure, Transcript};
use transcript_gate::{Decision, Provenance, Verdict};
use utterance_capture::{Closing, End, Figures, Opening, Said, Utterance};
use wake_arbiter::{Refusal, Ruling, SourceId};
use wake_claim::{Direction, WakeClaim};
use wake_policy::{Dropped, Meaning, Policy, Reason, WakeRequest};

/// The per-frame and per-saying events a wake scoring and its deciding
/// write: a comparison of two runs' wake lines reads these, each without its
/// `ts_ms`.
pub const WAKE_EVENTS: [&str; 9] = [
    "wake_score",
    "wake_claim",
    "wake_crossing",
    "wake_clipped",
    "wake_reset",
    "wake_request",
    "wake_dropped",
    "wake_grant",
    "wake_refusal",
];

/// The per-frame events the listening writes: a comparison of two runs'
/// listening lines reads these, each without its `ts_ms`.
pub const LISTEN_EVENTS: [&str; 10] = [
    "speech_probability",
    "speech_clipped",
    "listen_opened",
    "speech_onset",
    "listen_held",
    "utterance",
    "utterance_withdrawn",
    "utterance_settled",
    "listen_closed",
    "listen_unopened",
];

/// The events the transcribing writes for each settled utterance: a
/// comparison of two runs' transcribing lines reads these, each without its
/// `ts_ms`.
pub const TRANSCRIPT_EVENTS: [&str; 4] = [
    "utterance_unread",
    "transcript",
    "transcript_failed",
    "transcript_gate",
];

/// A word scored, its threshold, and its head's window, the embeddings it
/// reads, as `wake_scoring_started` states it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Word<'a> {
    pub name: &'a str,
    pub threshold: f32,
    pub window: usize,
}

/// What a scored stream is, as `wake_scoring_started` states it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Role<'a> {
    /// A stream of beams, every channel scored: the angle each listens at,
    /// in radians, in channel order.
    Beams { angles_rad: &'a [f32] },
    /// A stream of microphones, one channel scored.
    Mic { channel: usize },
}

/// A scored stream, its clock and its epoch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stream<'a> {
    pub key: StreamKey,
    pub clock: ClockId,
    pub epoch: EpochId,
    pub role: Role<'a>,
}

/// The scoring's configuration, as `wake_scoring_started` states it.
///
/// `rate_hz` is the rate the scorer takes; `timing` and `heard_frames` are
/// frames of a scored stream's clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Started<'a> {
    pub words: &'a [Word<'a>],
    pub gain_db: f64,
    pub rate_hz: u32,
    pub timing: Timing,
    pub heard_frames: u64,
    pub streams: &'a [Stream<'a>],
}

/// One chunk of one channel, as `wake_score` states it: `score` is `None`
/// for a warm-up chunk.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Score<'w> {
    pub channel: usize,
    pub word: &'w str,
    pub score: Option<f32>,
}

/// The single microphone fired, as `wake_crossing` states it. `wake_end` is
/// an index of the envelope's stream and epoch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crossing<'w> {
    pub channel: usize,
    pub word: &'w str,
    pub score: f32,
    pub wake_end: u64,
}

/// Samples of one channel saturated, as `wake_clipped` states it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clipped {
    pub channel: usize,
    pub samples: u64,
}

/// A scored stream's scorers were reset, as `wake_reset` states it: the
/// envelope's span is the frames lost, or empty at a break.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reset;

#[derive(Serialize)]
struct WordLine<'a> {
    word: &'a str,
    threshold: f32,
    window: usize,
}

#[derive(Serialize)]
struct ScorerLine {
    rate_hz: u32,
    lag_frames: u64,
    context_frames: u64,
    heard_frames: u64,
}

#[derive(Serialize)]
struct ChannelLine {
    channel: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    angle_rad: Option<f32>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum RoleName {
    Beams,
    Mic,
}

#[derive(Serialize)]
struct StreamLine {
    stream_key: u32,
    clock_id: u32,
    #[serde(serialize_with = "event_lines::epoch_id")]
    epoch_id: EpochId,
    role: RoleName,
    channels: Vec<ChannelLine>,
}

#[derive(Serialize)]
struct StartedLine<'a> {
    words: Vec<WordLine<'a>>,
    gain_db: f64,
    scorer: ScorerLine,
    streams: Vec<StreamLine>,
}

#[derive(Serialize)]
struct ScoreLine<'w> {
    #[serde(flatten)]
    at: AddressLine,
    channel: usize,
    word: &'w str,
    score: Option<f32>,
}

/// A direction's fields, as every line about a window states one: `kind`,
/// and `angle_rad` for a fixed beam.
///
/// **Clocks.** On no clock.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DirectionLine {
    FixedBeam { angle_rad: f32 },
}

impl From<Direction> for DirectionLine {
    fn from(direction: Direction) -> Self {
        match direction {
            Direction::FixedBeam { angle } => Self::FixedBeam { angle_rad: angle },
        }
    }
}

/// A claim's fields, as every line about a claim states them.
#[derive(Serialize)]
struct ClaimFields<'w> {
    channel: usize,
    word: &'w str,
    score: f32,
    level: f32,
    direction: DirectionLine,
    wake_end_frame: u64,
}

impl<'w> ClaimFields<'w> {
    fn of(claim: &WakeClaim<'w>) -> Self {
        Self {
            channel: claim.channel,
            word: claim.word,
            score: claim.score,
            level: claim.level,
            direction: claim.direction.into(),
            wake_end_frame: claim.wake_end,
        }
    }
}

#[derive(Serialize)]
struct ClaimLine<'w> {
    #[serde(flatten)]
    at: AddressLine,
    #[serde(flatten)]
    claim: ClaimFields<'w>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum MeaningName {
    Command,
    Address,
}

/// A meaning's fields: its name, and an address's route.
#[derive(Serialize)]
struct MeaningFields<'p> {
    meaning: MeaningName,
    #[serde(skip_serializing_if = "Option::is_none")]
    route: Option<&'p str>,
}

impl<'p> MeaningFields<'p> {
    fn of(meaning: Meaning<'p>) -> Self {
        match meaning {
            Meaning::Command => Self {
                meaning: MeaningName::Command,
                route: None,
            },
            Meaning::Address { route } => Self {
                meaning: MeaningName::Address,
                route: Some(route),
            },
        }
    }
}

#[derive(Serialize)]
struct PolicyWordLine<'p> {
    word: &'p str,
    #[serde(flatten)]
    meaning: MeaningFields<'p>,
    #[serde(skip_serializing_if = "Option::is_none")]
    level_floor: Option<f32>,
}

/// An own-playback rule: its mode, by its name, and its tail.
#[derive(Serialize)]
struct OwnPlaybackFields {
    mode: &'static str,
    tail_frames: u64,
}

impl OwnPlaybackFields {
    fn of(rule: own_playback::Rule) -> Self {
        Self {
            mode: rule.mode().name(),
            tail_frames: rule.tail_frames(),
        }
    }
}

#[derive(Serialize)]
struct DecidingStartedLine<'p> {
    source: u32,
    saying_frames: u64,
    own_playback: Option<OwnPlaybackFields>,
    words: Vec<PolicyWordLine<'p>>,
}

/// A request's fields after its address.
#[derive(Serialize)]
struct RequestFields<'p> {
    #[serde(flatten)]
    claim: ClaimFields<'p>,
    #[serde(flatten)]
    meaning: MeaningFields<'p>,
    claims: u32,
}

impl<'p> RequestFields<'p> {
    fn of(request: &WakeRequest<'p>) -> Self {
        Self {
            claim: ClaimFields::of(&request.claim),
            meaning: MeaningFields::of(request.meaning),
            claims: request.claims,
        }
    }
}

#[derive(Serialize)]
struct RequestLine<'p> {
    #[serde(flatten)]
    at: AddressLine,
    #[serde(flatten)]
    request: RequestFields<'p>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ReasonName {
    OwnPlayback,
    Level,
    SameSaying,
    Late,
}

#[derive(Serialize)]
struct DroppedLine<'p> {
    #[serde(flatten)]
    at: AddressLine,
    #[serde(flatten)]
    claim: ClaimFields<'p>,
    reason: ReasonName,
    #[serde(skip_serializing_if = "Option::is_none")]
    level_floor: Option<f32>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum RefusalName {
    UnknownSource,
}

#[derive(Serialize)]
struct RulingLine<'p> {
    source: u32,
    #[serde(flatten)]
    at: AddressLine,
    #[serde(flatten)]
    request: RequestFields<'p>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<RefusalName>,
}

#[derive(Serialize)]
struct CrossingLine<'w> {
    #[serde(flatten)]
    at: AddressLine,
    channel: usize,
    word: &'w str,
    score: f32,
    wake_end_frame: u64,
}

#[derive(Serialize)]
struct ClippedLine {
    #[serde(flatten)]
    at: AddressLine,
    channel: usize,
    samples: u64,
}

/// `wake_scoring_started`: the scoring's configuration.
pub fn started<W: Write>(lines: &mut Lines<W>, s: &Started<'_>) {
    lines.emit(
        "wake_scoring_started",
        &StartedLine {
            words: s
                .words
                .iter()
                .map(|w| WordLine {
                    word: w.name,
                    threshold: w.threshold,
                    window: w.window,
                })
                .collect(),
            gain_db: s.gain_db,
            scorer: ScorerLine {
                rate_hz: s.rate_hz,
                lag_frames: s.timing.lag,
                context_frames: s.timing.context,
                heard_frames: s.heard_frames,
            },
            streams: s
                .streams
                .iter()
                .map(|stream| {
                    let (role, channels) = match stream.role {
                        Role::Beams { angles_rad } => (
                            RoleName::Beams,
                            angles_rad
                                .iter()
                                .enumerate()
                                .map(|(channel, &angle)| ChannelLine {
                                    channel,
                                    angle_rad: Some(angle),
                                })
                                .collect(),
                        ),
                        Role::Mic { channel } => (
                            RoleName::Mic,
                            vec![ChannelLine {
                                channel,
                                angle_rad: None,
                            }],
                        ),
                    };
                    StreamLine {
                        stream_key: stream.key.0,
                        clock_id: stream.clock.0,
                        epoch_id: stream.epoch,
                        role,
                        channels,
                    }
                })
                .collect(),
        },
    );
}

/// `wake_score`: one chunk of one channel, under the chunk's address.
pub fn score<W: Write>(lines: &mut Lines<W>, score: &Addressed<Score<'_>>) {
    let body = &score.body;
    lines.emit(
        "wake_score",
        &ScoreLine {
            at: AddressLine::of(&score.address),
            channel: body.channel,
            word: body.word,
            score: body.score,
        },
    );
}

/// `wake_claim`: a claim, under its address, the audio that made the scorer
/// fire.
pub fn claim<W: Write>(lines: &mut Lines<W>, claim: &Addressed<WakeClaim<'_>>) {
    lines.emit(
        "wake_claim",
        &ClaimLine {
            at: AddressLine::of(&claim.address),
            claim: ClaimFields::of(&claim.body),
        },
    );
}

/// `wake_deciding_started`: the source the requests are from, the window of
/// a saying in frames of the claims' streams' clock, the own-playback rule,
/// and every word's policy.
pub fn deciding_started<W: Write>(lines: &mut Lines<W>, source: SourceId, policy: &Policy<'_>) {
    lines.emit(
        "wake_deciding_started",
        &DecidingStartedLine {
            source: source.0,
            saying_frames: policy.saying_frames(),
            own_playback: policy.own_playback().map(OwnPlaybackFields::of),
            words: policy
                .words()
                .iter()
                .map(|w| PolicyWordLine {
                    word: w.word,
                    meaning: MeaningFields::of(w.meaning),
                    level_floor: w.level_floor,
                })
                .collect(),
        },
    );
}

/// `wake_request`: a saying's request, under the kept claim's address.
pub fn request<W: Write>(lines: &mut Lines<W>, request: &Addressed<WakeRequest<'_>>) {
    lines.emit(
        "wake_request",
        &RequestLine {
            at: AddressLine::of(&request.address),
            request: RequestFields::of(&request.body),
        },
    );
}

/// `wake_dropped`: a claim not acted on and why, under its address.
pub fn dropped<W: Write>(lines: &mut Lines<W>, dropped: &Addressed<Dropped<'_>>) {
    let (reason, level_floor) = match dropped.body.reason {
        Reason::OwnPlayback => (ReasonName::OwnPlayback, None),
        Reason::Level { floor } => (ReasonName::Level, Some(floor)),
        Reason::SameSaying => (ReasonName::SameSaying, None),
        Reason::Late => (ReasonName::Late, None),
    };
    lines.emit(
        "wake_dropped",
        &DroppedLine {
            at: AddressLine::of(&dropped.address),
            claim: ClaimFields::of(&dropped.body.claim),
            reason,
            level_floor,
        },
    );
}

/// `wake_grant` or `wake_refusal`: an arbiter's ruling, under the address of
/// the request it rules on.
pub fn ruling<W: Write>(lines: &mut Lines<W>, ruling: &Ruling<'_>) {
    let (event, sourced, reason) = match ruling {
        Ruling::Granted(sourced) => ("wake_grant", sourced, None),
        Ruling::Refused {
            request,
            reason: Refusal::UnknownSource,
        } => ("wake_refusal", request, Some(RefusalName::UnknownSource)),
    };
    lines.emit(
        event,
        &RulingLine {
            source: sourced.source.0,
            at: AddressLine::of(&sourced.request.address),
            request: RequestFields::of(&sourced.request.body),
            reason,
        },
    );
}

/// `wake_crossing`: the single microphone fired, under the address of the
/// audio that made it fire.
pub fn crossing<W: Write>(lines: &mut Lines<W>, crossing: &Addressed<Crossing<'_>>) {
    let body = &crossing.body;
    lines.emit(
        "wake_crossing",
        &CrossingLine {
            at: AddressLine::of(&crossing.address),
            channel: body.channel,
            word: body.word,
            score: body.score,
            wake_end_frame: body.wake_end,
        },
    );
}

/// `wake_clipped`: samples of one channel saturated in the span its address
/// names, the span one call of the scoring read.
pub fn clipped<W: Write>(lines: &mut Lines<W>, clipped: &Addressed<Clipped>) {
    lines.emit(
        "wake_clipped",
        &ClippedLine {
            at: AddressLine::of(&clipped.address),
            channel: clipped.body.channel,
            samples: clipped.body.samples,
        },
    );
}

/// `wake_reset`: a scored stream's scorers were reset, under the address of
/// the discontinuity they were told of.
pub fn reset<W: Write>(lines: &mut Lines<W>, reset: &Addressed<Reset>) {
    lines.emit("wake_reset", &AddressLine::of(&reset.address));
}

/// The listening's configuration, as `listening_started` states it.
///
/// `rate_hz` is the rate the speech scorer takes; `timing`, every length of
/// `figures` and the own-playback rule's tail are frames of the stream
/// listened on's clock. `own_playback` is `None` for a listening told
/// nothing of its source's own playback.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listening {
    pub gain_db: f64,
    pub rate_hz: u32,
    pub timing: Timing,
    pub figures: Figures,
    pub own_playback: Option<own_playback::Rule>,
}

#[derive(Serialize)]
struct SpeechScorerLine {
    rate_hz: u32,
    lag_frames: u64,
    context_frames: u64,
}

#[derive(Serialize)]
struct RuleLine {
    onset: f32,
    release: f32,
    onset_frames: u64,
    release_frames: u64,
    continuation_frames: u64,
    preroll_frames: u64,
    max_utterance_frames: u64,
    wake_back_frames: u64,
    wake_tail_frames: u64,
    command_wait_frames: u64,
    listen_wait_frames: u64,
}

#[derive(Serialize)]
struct ListeningLine {
    gain_db: f64,
    scorer: SpeechScorerLine,
    rule: RuleLine,
    own_playback: Option<OwnPlaybackFields>,
}

#[derive(Serialize)]
struct ProbabilityLine {
    #[serde(flatten)]
    at: AddressLine,
    channel: usize,
    p: f32,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum OpeningName {
    Grant,
    Listen,
    Barge,
}

/// What opened a window, as `listen_opened` and `utterance` state it.
#[derive(Serialize)]
struct OpeningFields {
    opening: OpeningName,
    #[serde(skip_serializing_if = "Option::is_none")]
    claim_stream_key: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    claim_start_frame: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    claim_end_frame: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wake_end_frame: Option<u64>,
}

impl OpeningFields {
    fn of(opening: Opening) -> Self {
        match opening {
            Opening::Grant {
                stream,
                span,
                wake_end,
            } => Self {
                opening: OpeningName::Grant,
                claim_stream_key: Some(stream.0),
                claim_start_frame: Some(span.start()),
                claim_end_frame: Some(span.end()),
                wake_end_frame: Some(wake_end),
            },
            Opening::Listen => Self::named(OpeningName::Listen),
            Opening::Barge => Self::named(OpeningName::Barge),
        }
    }

    /// An opening with no claim behind it.
    fn named(opening: OpeningName) -> Self {
        Self {
            opening,
            claim_stream_key: None,
            claim_start_frame: None,
            claim_end_frame: None,
            wake_end_frame: None,
        }
    }
}

/// A window's fields: what it listens on, where it goes and what opened it.
#[derive(Serialize)]
struct WindowFields<'r> {
    channel: usize,
    direction: DirectionLine,
    route: &'r str,
    #[serde(flatten)]
    opening: OpeningFields,
}

impl<'r> WindowFields<'r> {
    fn of(channel: usize, direction: Direction, route: &'r str, opening: Opening) -> Self {
        Self {
            channel,
            direction: direction.into(),
            route,
            opening: OpeningFields::of(opening),
        }
    }
}

#[derive(Serialize)]
struct OpenedLine<'r> {
    #[serde(flatten)]
    at: AddressLine,
    #[serde(flatten)]
    window: WindowFields<'r>,
    #[serde(skip_serializing_if = "Option::is_none")]
    restored_start_frame: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    restored_end_frame: Option<u64>,
}

#[derive(Serialize)]
struct UnopenedLine {
    #[serde(flatten)]
    at: AddressLine,
    deadline_frame: u64,
}

#[derive(Serialize)]
struct HeldLine {
    #[serde(flatten)]
    at: AddressLine,
    wake_end_frame: u64,
    deadline_frame: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum EndName {
    Speech,
    Capped,
}

/// An utterance's address and body as the `utterance` line states them: the
/// address's fields, `channel`, `direction`, `route`, `opening` with the
/// claim's address and `wake_end_frame` for a grant, `end`, and
/// `over_playback`, `null` where the listening was told nothing of its
/// source's own playback. For `#[serde(flatten)]` in any line that states an
/// utterance.
///
/// **Clocks.** The address and the claim are of the capture's clock, each in
/// the epoch the address names; `wake_end_frame` is an index on the claim's
/// stream's clock.
#[derive(Serialize)]
pub struct UtteranceFields<'r> {
    #[serde(flatten)]
    at: AddressLine,
    #[serde(flatten)]
    window: WindowFields<'r>,
    end: EndName,
    over_playback: Option<bool>,
}

impl<'r> UtteranceFields<'r> {
    /// The body is taken apart whole, so a field an utterance gains does not
    /// compile here until its line carries it.
    pub fn of(at: AddressLine, body: &'r Utterance) -> Self {
        let Utterance {
            channel,
            direction,
            route,
            opening,
            end,
            over_playback,
        } = body;
        Self {
            at,
            window: WindowFields::of(*channel, *direction, route.as_str(), *opening),
            end: match end {
                End::Speech => EndName::Speech,
                End::Capped => EndName::Capped,
            },
            over_playback: *over_playback,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ClosingName {
    Heard,
    NothingHeard,
    Superseded,
    Discontinuity,
    Playback,
}

#[derive(Serialize)]
struct ClosedLine {
    #[serde(flatten)]
    at: AddressLine,
    reason: ClosingName,
}

/// `listening_started`: the listening's configuration.
pub fn listening_started<W: Write>(lines: &mut Lines<W>, l: &Listening) {
    let Figures {
        onset,
        release,
        onset_frames,
        release_frames,
        continuation_frames,
        preroll_frames,
        max_utterance_frames,
        wake_back_frames,
        wake_tail_frames,
        command_wait_frames,
        listen_wait_frames,
    } = l.figures;
    let own_playback = l.own_playback.map(OwnPlaybackFields::of);
    lines.emit(
        "listening_started",
        &ListeningLine {
            gain_db: l.gain_db,
            scorer: SpeechScorerLine {
                rate_hz: l.rate_hz,
                lag_frames: l.timing.lag,
                context_frames: l.timing.context,
            },
            rule: RuleLine {
                onset,
                release,
                onset_frames,
                release_frames,
                continuation_frames,
                preroll_frames,
                max_utterance_frames,
                wake_back_frames,
                wake_tail_frames,
                command_wait_frames,
                listen_wait_frames,
            },
            own_playback,
        },
    );
}

/// `speech_probability`: one chunk of `channel` of the stream listened on,
/// under the chunk's address.
pub fn speech_probability<W: Write>(
    lines: &mut Lines<W>,
    channel: usize,
    probability: &Addressed<SpeechProbability>,
) {
    lines.emit(
        "speech_probability",
        &ProbabilityLine {
            at: AddressLine::of(&probability.address),
            channel,
            p: probability.body.p,
        },
    );
}

/// `speech_clipped`: samples of the channel listened on saturated in the
/// span its address names, the span one call converted.
pub fn speech_clipped<W: Write>(lines: &mut Lines<W>, clipped: &Addressed<Clipped>) {
    lines.emit(
        "speech_clipped",
        &ClippedLine {
            at: AddressLine::of(&clipped.address),
            channel: clipped.body.channel,
            samples: clipped.body.samples,
        },
    );
}

/// One thing utterance capture said, as its line, under its stream and span
/// and `epoch`, the epoch of the stream listened on's clock when it was
/// said: `listen_opened`, `speech_onset`, `listen_held`, `utterance`,
/// `utterance_withdrawn`, `utterance_settled`, `listen_closed` or
/// `listen_unopened`.
pub fn listened<W: Write>(lines: &mut Lines<W>, epoch: EpochId, said: &Said) {
    let at = |stream: StreamKey, span| {
        AddressLine::of(&Address {
            stream,
            epoch,
            span,
        })
    };
    match *said {
        Said::Opened(Message { stream, span, body }) => lines.emit(
            "listen_opened",
            &OpenedLine {
                at: at(stream, span),
                window: WindowFields::of(
                    body.channel,
                    body.direction,
                    body.route.as_str(),
                    body.opening,
                ),
                restored_start_frame: body.restores.map(|s| s.start()),
                restored_end_frame: body.restores.map(|s| s.end()),
            },
        ),
        Said::Onset(Message { stream, span, .. }) => lines.emit("speech_onset", &at(stream, span)),
        Said::Held(Message { stream, span, body }) => lines.emit(
            "listen_held",
            &HeldLine {
                at: at(stream, span),
                wake_end_frame: body.wake_end,
                deadline_frame: body.deadline,
            },
        ),
        Said::Utterance(Message {
            stream,
            span,
            ref body,
        }) => lines.emit("utterance", &UtteranceFields::of(at(stream, span), body)),
        Said::Withdrawn(Message { stream, span, .. }) => {
            lines.emit("utterance_withdrawn", &at(stream, span))
        }
        Said::Settled(Message { stream, span, .. }) => {
            lines.emit("utterance_settled", &at(stream, span))
        }
        Said::Closed(Message { stream, span, body }) => lines.emit(
            "listen_closed",
            &ClosedLine {
                at: at(stream, span),
                reason: match body.reason {
                    Closing::Heard => ClosingName::Heard,
                    Closing::NothingHeard => ClosingName::NothingHeard,
                    Closing::Superseded => ClosingName::Superseded,
                    Closing::Discontinuity => ClosingName::Discontinuity,
                    Closing::Playback => ClosingName::Playback,
                },
            },
        ),
        Said::Unopened(Message { stream, span, body }) => lines.emit(
            "listen_unopened",
            &UnopenedLine {
                at: at(stream, span),
                deadline_frame: body.deadline,
            },
        ),
    }
}

/// The transcribing's configuration, as `transcribing_started` states it.
///
/// `rate_hz` is the rate of the frames each transcriber call is handed, the
/// nominal rate of the stream listened on's clock. The gate's figures are on
/// no clock. `language` goes with every request, `None` where not stated;
/// `wake_phrase` is the value of the key that says which parts the phrase of
/// the wake word that opened an utterance is sent as. `hint_window_frames`
/// is the window, in frames of the clock of the stream listened on, within
/// which a second word's claim of a wake word's end withholds that word's
/// phrase.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transcribing<'a> {
    pub url: &'a str,
    pub model: &'a str,
    pub language: Option<&'a str>,
    pub wake_phrase: &'a str,
    pub hint_window_frames: u64,
    pub rate_hz: u32,
    pub gate: transcript_gate::Figures,
}

/// What a transcriber made of a settled utterance's channel, as `transcript`
/// or `transcript_failed` states it: the channel read, the samples the gain
/// saturated in converting it, the name of the word the wake hints answered
/// for the utterance, `None` where they answered none, and the transcript or
/// the failure. The word's phrase is sent as `transcribing_started`'s
/// `wake_phrase` says, and not at all under `none`.
#[derive(Clone, Copy, Debug)]
pub struct Heard<'a> {
    pub channel: usize,
    pub clipped_samples: u64,
    pub hint_word: Option<&'a str>,
    pub heard: Result<&'a Transcript, &'a Failure>,
}

/// A settled utterance not transcribed because its audio was no longer held
/// whole, or would have been read across a break, as `utterance_unread`
/// states it: the envelope's span is the utterance's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unread;

#[derive(Serialize)]
struct GateFiguresLine {
    no_speech_max: f32,
    avg_logprob_min: Option<f32>,
    notice_failed_wake: bool,
}

#[derive(Serialize)]
struct TranscribingLine<'a> {
    url: &'a str,
    model: &'a str,
    language: Option<&'a str>,
    wake_phrase: &'a str,
    hint_window_frames: u64,
    rate_hz: u32,
    #[serde(flatten)]
    gate: GateFiguresLine,
}

#[derive(Serialize)]
struct ConfidenceLine {
    avg_logprob: f32,
    no_speech_prob: f32,
    compression_ratio: f32,
    segments: u32,
}

#[derive(Serialize)]
struct TranscriptLine<'a> {
    #[serde(flatten)]
    at: AddressLine,
    channel: usize,
    clipped_samples: u64,
    hint_word: Option<&'a str>,
    text: &'a str,
    confidence: Option<ConfidenceLine>,
}

#[derive(Serialize)]
struct FailedLine<'a> {
    #[serde(flatten)]
    at: AddressLine,
    channel: usize,
    clipped_samples: u64,
    hint_word: Option<&'a str>,
    kind: &'static str,
    detail: &'a str,
}

/// A provenance's name, as every line that states one writes it: `wake`,
/// `listen` or `barge`.
///
/// **Clocks.** On no clock.
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceName {
    Wake,
    Listen,
    Barge,
}

impl From<Provenance> for ProvenanceName {
    fn from(provenance: Provenance) -> Self {
        match provenance {
            Provenance::Wake => Self::Wake,
            Provenance::Listen => Self::Listen,
            Provenance::Barge => Self::Barge,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum VerdictName {
    Dispatch,
    Notice,
    Decline,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum DeclineName {
    Failed,
    Empty,
    LowConfidence,
}

#[derive(Serialize)]
struct GateLine {
    #[serde(flatten)]
    at: AddressLine,
    provenance: ProvenanceName,
    verdict: VerdictName,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<DeclineName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    no_speech_prob: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    avg_logprob: Option<f32>,
}

/// `transcribing_started`: the service and model transcribed with, the
/// `language`, `null` when not stated, the value of `wake_phrase`, the
/// window of the wake word's phrase as `hint_window_frames`, the rate of the
/// frames handed to it, and the transcript gate's figures,
/// `avg_logprob_min` `null` when there is none, and `notice_failed_wake`.
pub fn transcribing_started<W: Write>(lines: &mut Lines<W>, t: &Transcribing<'_>) {
    lines.emit(
        "transcribing_started",
        &TranscribingLine {
            url: t.url,
            model: t.model,
            language: t.language,
            wake_phrase: t.wake_phrase,
            hint_window_frames: t.hint_window_frames,
            rate_hz: t.rate_hz,
            gate: GateFiguresLine {
                no_speech_max: t.gate.no_speech_max,
                avg_logprob_min: t.gate.avg_logprob_min,
                notice_failed_wake: t.gate.notice_failed_wake,
            },
        },
    );
}

/// `utterance_unread`: a settled utterance not transcribed, under its
/// address.
pub fn utterance_unread<W: Write>(lines: &mut Lines<W>, unread: &Addressed<Unread>) {
    lines.emit("utterance_unread", &AddressLine::of(&unread.address));
}

/// `transcript` or `transcript_failed`: what a transcriber made of a settled
/// utterance, under the utterance's address, with `hint_word`, the word the
/// wake hints answered for the utterance or `null`; its phrase is sent as
/// `transcribing_started`'s `wake_phrase` says, and not at all under `none`.
/// The text and the detail are as given, untrimmed.
pub fn transcribed<W: Write>(lines: &mut Lines<W>, heard: &Addressed<Heard<'_>>) {
    let at = AddressLine::of(&heard.address);
    let Heard {
        channel,
        clipped_samples,
        hint_word,
        heard,
    } = heard.body;
    match heard {
        Ok(transcript) => lines.emit(
            "transcript",
            &TranscriptLine {
                at,
                channel,
                clipped_samples,
                hint_word,
                text: &transcript.text,
                confidence: transcript.confidence.map(|c| ConfidenceLine {
                    avg_logprob: c.avg_logprob(),
                    no_speech_prob: c.no_speech_prob(),
                    compression_ratio: c.compression_ratio(),
                    segments: c.segments(),
                }),
            },
        ),
        Err(failure) => lines.emit(
            "transcript_failed",
            &FailedLine {
                at,
                channel,
                clipped_samples,
                hint_word,
                kind: failure.kind.name(),
                detail: &failure.detail,
            },
        ),
    }
}

/// `transcript_gate`: the transcript gate's decision, under the address of
/// the utterance it decided on. Its verdict is `dispatch`, `notice` with the
/// failure's kind, or `decline`. A decline states its reason: `failed` with
/// the failure's kind, `empty`, or `low_confidence` with both figures.
pub fn transcript_gate<W: Write>(lines: &mut Lines<W>, decision: &Addressed<Decision>) {
    let Decision {
        provenance,
        verdict,
    } = decision.body;
    let mut line = GateLine {
        at: AddressLine::of(&decision.address),
        provenance: provenance.into(),
        verdict: VerdictName::Dispatch,
        reason: None,
        failure: None,
        no_speech_prob: None,
        avg_logprob: None,
    };
    match verdict {
        Verdict::Dispatch => {}
        Verdict::Notice(kind) => {
            line.verdict = VerdictName::Notice;
            line.failure = Some(kind.name());
        }
        Verdict::Decline(reason) => {
            line.verdict = VerdictName::Decline;
            line.reason = Some(match reason {
                transcript_gate::Reason::Failed(kind) => {
                    line.failure = Some(kind.name());
                    DeclineName::Failed
                }
                transcript_gate::Reason::Empty => DeclineName::Empty,
                transcript_gate::Reason::LowConfidence {
                    no_speech_prob,
                    avg_logprob,
                } => {
                    line.no_speech_prob = Some(no_speech_prob);
                    line.avg_logprob = Some(avg_logprob);
                    DeclineName::LowConfidence
                }
            });
        }
    }
    lines.emit("transcript_gate", &line);
}

#[cfg(test)]
mod tests {
    use super::*;
    use brenn_stage::{Address, Span};
    use own_playback::Mode;
    use serde_json::{Value, json};
    use transcript::{Confidence, FailureKind};
    use wake_arbiter::Sourced;
    use wake_policy::WordPolicy;

    const EPOCH: EpochId = EpochId(0x00ab_cdef_0123_4567);

    fn at<B>(start: u64, end: u64, body: B) -> Addressed<B> {
        Addressed {
            address: Address {
                stream: StreamKey(9),
                epoch: EPOCH,
                span: Span::new(start, end).unwrap(),
            },
            body,
        }
    }

    /// The one line `write` wrote, parsed, less the envelope's stamp.
    fn one(write: impl FnOnce(&mut Lines<Vec<u8>>)) -> Value {
        let mut lines = Lines::new("test", Vec::new());
        write(&mut lines);
        let out = String::from_utf8(lines.into_inner()).unwrap();
        let mut all: Vec<Value> = out
            .lines()
            .map(|l| serde_json::from_str(l).expect("each line is JSON"))
            .collect();
        assert_eq!(all.len(), 1, "{all:?}");
        let mut line = all.remove(0);
        assert!(
            line.as_object_mut()
                .unwrap()
                .remove("ts_ms")
                .unwrap()
                .is_u64()
        );
        line
    }

    #[test]
    fn started_states_the_words_the_gain_the_scorer_and_the_streams() {
        let angles = [0.5f32, 1.5];
        let words = [Word {
            name: "hey_jarvis",
            threshold: 0.5,
            window: 16,
        }];
        let streams = [
            Stream {
                key: StreamKey(9),
                clock: ClockId(3),
                epoch: EPOCH,
                role: Role::Beams {
                    angles_rad: &angles,
                },
            },
            Stream {
                key: StreamKey(1),
                clock: ClockId(3),
                epoch: EPOCH,
                role: Role::Mic { channel: 2 },
            },
        ];
        let s = Started {
            words: &words,
            gain_db: 20.0,
            rate_hz: 16_000,
            timing: Timing {
                lag: 1_279,
                context: 32_000,
            },
            heard_frames: 31_840,
            streams: &streams,
        };
        assert_eq!(
            one(|l| started(l, &s)),
            json!({
                "event": "wake_scoring_started",
                "words": [{ "word": "hey_jarvis", "threshold": 0.5, "window": 16 }],
                "gain_db": 20.0,
                "scorer": {
                    "rate_hz": 16_000,
                    "lag_frames": 1_279,
                    "context_frames": 32_000,
                    "heard_frames": 31_840,
                },
                "streams": [
                    {
                        "stream_key": 9,
                        "clock_id": 3,
                        "epoch_id": "00abcdef01234567",
                        "role": "beams",
                        "channels": [
                            { "channel": 0, "angle_rad": 0.5 },
                            { "channel": 1, "angle_rad": 1.5 },
                        ],
                    },
                    {
                        "stream_key": 1,
                        "clock_id": 3,
                        "epoch_id": "00abcdef01234567",
                        "role": "mic",
                        "channels": [{ "channel": 2 }],
                    },
                ],
            })
        );
    }

    #[test]
    fn a_score_carries_its_address_and_a_warmup_is_null() {
        for (score, printed) in [(Some(0.25f32), json!(0.25)), (None, json!(null))] {
            let body = Score {
                channel: 3,
                word: "hey_jarvis",
                score,
            };
            assert_eq!(
                one(|l| super::score(l, &at(1_280, 2_560, body))),
                json!({
                    "event": "wake_score",
                    "stream_key": 9,
                    "epoch_id": "00abcdef01234567",
                    "start_frame": 1_280,
                    "end_frame": 2_560,
                    "channel": 3,
                    "word": "hey_jarvis",
                    "score": printed,
                })
            );
        }
    }

    #[test]
    fn a_claim_states_its_span_level_direction_and_wake_end() {
        let body = WakeClaim {
            word: "hey_jarvis",
            channel: 1,
            score: 0.875,
            level: 0.0625,
            direction: Direction::FixedBeam { angle: 1.5 },
            wake_end: 40_000,
        };
        assert_eq!(
            one(|l| claim(l, &at(14_400, 46_240, body))),
            json!({
                "event": "wake_claim",
                "stream_key": 9,
                "epoch_id": "00abcdef01234567",
                "start_frame": 14_400,
                "end_frame": 46_240,
                "channel": 1,
                "word": "hey_jarvis",
                "score": 0.875,
                "level": 0.0625,
                "direction": { "kind": "fixed_beam", "angle_rad": 1.5 },
                "wake_end_frame": 40_000,
            })
        );
    }

    #[test]
    fn a_crossing_states_its_span_and_wake_end() {
        let body = Crossing {
            channel: 0,
            word: "hey_jarvis",
            score: 0.75,
            wake_end: 46_080,
        };
        assert_eq!(
            one(|l| crossing(l, &at(14_400, 46_240, body))),
            json!({
                "event": "wake_crossing",
                "stream_key": 9,
                "epoch_id": "00abcdef01234567",
                "start_frame": 14_400,
                "end_frame": 46_240,
                "channel": 0,
                "word": "hey_jarvis",
                "score": 0.75,
                "wake_end_frame": 46_080,
            })
        );
    }

    #[test]
    fn clipped_and_reset_carry_their_spans() {
        assert_eq!(
            one(|l| clipped(
                l,
                &at(
                    320,
                    640,
                    Clipped {
                        channel: 2,
                        samples: 17
                    }
                )
            )),
            json!({
                "event": "wake_clipped",
                "stream_key": 9,
                "epoch_id": "00abcdef01234567",
                "start_frame": 320,
                "end_frame": 640,
                "channel": 2,
                "samples": 17,
            })
        );
        for (start, end) in [(6_400, 6_720), (6_400, 6_400)] {
            assert_eq!(
                one(|l| reset(l, &at(start, end, Reset))),
                json!({
                    "event": "wake_reset",
                    "stream_key": 9,
                    "epoch_id": "00abcdef01234567",
                    "start_frame": start,
                    "end_frame": end,
                })
            );
        }
    }

    #[test]
    fn the_wake_events_are_the_per_frame_lines_written() {
        let mut lines = Lines::new("test", Vec::new());
        score(
            &mut lines,
            &at(
                0,
                1_280,
                Score {
                    channel: 0,
                    word: "w",
                    score: None,
                },
            ),
        );
        claim(
            &mut lines,
            &at(
                0,
                1_280,
                WakeClaim {
                    word: "w",
                    channel: 0,
                    score: 0.9,
                    level: 0.1,
                    direction: Direction::FixedBeam { angle: 0.0 },
                    wake_end: 1_000,
                },
            ),
        );
        crossing(
            &mut lines,
            &at(
                0,
                1_280,
                Crossing {
                    channel: 0,
                    word: "w",
                    score: 0.9,
                    wake_end: 1_000,
                },
            ),
        );
        clipped(
            &mut lines,
            &at(
                0,
                1_280,
                Clipped {
                    channel: 0,
                    samples: 1,
                },
            ),
        );
        reset(&mut lines, &at(1_280, 1_280, Reset));
        let kept = a_request(Meaning::Command);
        request(&mut lines, &at(0, 1_280, kept));
        dropped(
            &mut lines,
            &at(
                0,
                1_280,
                Dropped {
                    claim: kept.claim,
                    reason: Reason::Late,
                },
            ),
        );
        let sourced = Sourced {
            source: SourceId(1),
            request: at(0, 1_280, kept),
        };
        ruling(&mut lines, &Ruling::Granted(sourced));
        ruling(
            &mut lines,
            &Ruling::Refused {
                request: sourced,
                reason: Refusal::UnknownSource,
            },
        );
        let out = String::from_utf8(lines.into_inner()).unwrap();
        let events: Vec<String> = out
            .lines()
            .map(|l| {
                let v: Value = serde_json::from_str(l).unwrap();
                v["event"].as_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(events, WAKE_EVENTS);
    }

    /// A request of `meaning`, the claim kept on channel 2 of five.
    fn a_request(meaning: Meaning<'static>) -> WakeRequest<'static> {
        WakeRequest {
            claim: WakeClaim {
                word: "hey_jarvis",
                channel: 2,
                score: 0.875,
                level: 0.0625,
                direction: Direction::FixedBeam { angle: 1.5 },
                wake_end: 40_000,
            },
            meaning,
            claims: 5,
        }
    }

    /// The address and the claim's fields of [`a_request`]'s claim at
    /// 14 400..46 240, as every line about it states them, with `more`.
    fn claim_fields(event: &str, more: Value) -> Value {
        let mut line = json!({
            "event": event,
            "stream_key": 9,
            "epoch_id": "00abcdef01234567",
            "start_frame": 14_400,
            "end_frame": 46_240,
            "channel": 2,
            "word": "hey_jarvis",
            "score": 0.875,
            "level": 0.0625,
            "direction": { "kind": "fixed_beam", "angle_rad": 1.5 },
            "wake_end_frame": 40_000,
        });
        let fields = line.as_object_mut().unwrap();
        for (key, value) in more.as_object().unwrap() {
            fields.insert(key.clone(), value.clone());
        }
        line
    }

    #[test]
    fn deciding_started_states_the_source_the_window_and_each_word_s_policy() {
        let words = [
            WordPolicy {
                word: "stop",
                meaning: Meaning::Command,
                level_floor: Some(0.000_976_562_5),
            },
            WordPolicy {
                word: "hey_jarvis",
                meaning: Meaning::Address { route: "assistant" },
                level_floor: None,
            },
        ];
        let rule = |mode| {
            own_playback::Rule::new(own_playback::Figures {
                mode,
                tail_frames: 6_400,
            })
            .unwrap()
        };
        for (own, stated) in [
            (None, json!(null)),
            (
                Some(rule(Mode::Wake)),
                json!({ "mode": "wake", "tail_frames": 6_400 }),
            ),
            (
                Some(rule(Mode::Mute)),
                json!({ "mode": "mute", "tail_frames": 6_400 }),
            ),
        ] {
            let policy = Policy::new(&words, 9_600, own).unwrap();
            assert_eq!(
                one(|l| deciding_started(l, SourceId(4), &policy)),
                json!({
                    "event": "wake_deciding_started",
                    "source": 4,
                    "saying_frames": 9_600,
                    "own_playback": stated,
                    "words": [
                        { "word": "stop", "meaning": "command", "level_floor": 0.000_976_562_5 },
                        { "word": "hey_jarvis", "meaning": "address", "route": "assistant" },
                    ],
                })
            );
        }
    }

    #[test]
    fn a_request_states_the_claim_kept_its_meaning_and_its_claims() {
        for (meaning, more) in [
            (
                Meaning::Command,
                json!({ "meaning": "command", "claims": 5 }),
            ),
            (
                Meaning::Address { route: "assistant" },
                json!({ "meaning": "address", "route": "assistant", "claims": 5 }),
            ),
        ] {
            assert_eq!(
                one(|l| request(l, &at(14_400, 46_240, a_request(meaning)))),
                claim_fields("wake_request", more)
            );
        }
    }

    #[test]
    fn a_drop_states_the_claim_and_its_reason_a_level_with_the_floor() {
        let claim = a_request(Meaning::Command).claim;
        for (reason, more) in [
            (Reason::OwnPlayback, json!({ "reason": "own_playback" })),
            (
                Reason::Level { floor: 0.125 },
                json!({ "reason": "level", "level_floor": 0.125 }),
            ),
            (Reason::SameSaying, json!({ "reason": "same_saying" })),
            (Reason::Late, json!({ "reason": "late" })),
        ] {
            assert_eq!(
                one(|l| dropped(l, &at(14_400, 46_240, Dropped { claim, reason }))),
                claim_fields("wake_dropped", more)
            );
        }
    }

    #[test]
    fn a_ruling_states_the_source_and_the_request_a_refusal_its_reason() {
        let sourced = Sourced {
            source: SourceId(4),
            request: at(14_400, 46_240, a_request(Meaning::Address { route: "a" })),
        };
        let request = json!({ "source": 4, "meaning": "address", "route": "a", "claims": 5 });
        assert_eq!(
            one(|l| ruling(l, &Ruling::Granted(sourced))),
            claim_fields("wake_grant", request.clone())
        );
        let mut refused = request;
        refused["reason"] = json!("unknown_source");
        assert_eq!(
            one(|l| ruling(
                l,
                &Ruling::Refused {
                    request: sourced,
                    reason: Refusal::UnknownSource,
                }
            )),
            claim_fields("wake_refusal", refused)
        );
    }

    #[test]
    fn listening_started_states_the_gain_the_scorer_and_every_figure() {
        let rule = |mode| {
            own_playback::Rule::new(own_playback::Figures {
                mode,
                tail_frames: 6_400,
            })
            .unwrap()
        };
        for (own, stated) in [
            (None, json!(null)),
            (
                Some(rule(Mode::Wake)),
                json!({ "mode": "wake", "tail_frames": 6_400 }),
            ),
            (
                Some(rule(Mode::Mute)),
                json!({ "mode": "mute", "tail_frames": 6_400 }),
            ),
        ] {
            let l = Listening {
                gain_db: 6.0,
                rate_hz: 16_000,
                timing: Timing {
                    lag: 511,
                    context: 2_560,
                },
                figures: Figures::PORTED,
                own_playback: own,
            };
            assert_eq!(
                one(|lines| listening_started(lines, &l)),
                json!({
                    "event": "listening_started",
                    "gain_db": 6.0,
                    "scorer": { "rate_hz": 16_000, "lag_frames": 511, "context_frames": 2_560 },
                    "rule": {
                        "onset": 0.5,
                        "release": 0.35,
                        "onset_frames": 1_536,
                        "release_frames": 4_096,
                        "continuation_frames": 15_872,
                        "preroll_frames": 8_000,
                        "max_utterance_frames": 960_000,
                        "wake_back_frames": 24_000,
                        "wake_tail_frames": 8_000,
                        "command_wait_frames": 128_000,
                        "listen_wait_frames": 128_000,
                    },
                    "own_playback": stated,
                })
            );
        }
    }

    /// The address every listening line below is under: stream 9, frames
    /// `start..end`.
    fn address(event: &str, start: u64, end: u64, more: Value) -> Value {
        let mut line = json!({
            "event": event,
            "stream_key": 9,
            "epoch_id": "00abcdef01234567",
            "start_frame": start,
            "end_frame": end,
        });
        let fields = line.as_object_mut().unwrap();
        for (key, value) in more.as_object().unwrap() {
            fields.insert(key.clone(), value.clone());
        }
        line
    }

    fn message<B>(start: u64, end: u64, body: B) -> Message<B> {
        Message {
            stream: StreamKey(9),
            span: Span::new(start, end).unwrap(),
            body,
        }
    }

    #[test]
    fn a_probability_and_a_clip_carry_their_spans_and_channel() {
        assert_eq!(
            one(|l| speech_probability(l, 2, &at(512, 1_024, SpeechProbability { p: 0.875 }))),
            address(
                "speech_probability",
                512,
                1_024,
                json!({ "channel": 2, "p": 0.875 })
            )
        );
        assert_eq!(
            one(|l| speech_clipped(
                l,
                &at(
                    512,
                    4_096,
                    Clipped {
                        channel: 2,
                        samples: 3
                    }
                )
            )),
            address(
                "speech_clipped",
                512,
                4_096,
                json!({ "channel": 2, "samples": 3 })
            )
        );
    }

    /// A grant of the claim at 14 400..46 240 of stream 9, its word ending
    /// at 40 000.
    fn grant() -> Opening {
        Opening::Grant {
            stream: StreamKey(9),
            span: Span::new(14_400, 46_240).unwrap(),
            wake_end: 40_000,
        }
    }

    /// A window's fields on beam 2 at 1.5 rad to `assistant`, opened by
    /// `opening`, with `more`.
    fn window(opening: Opening, more: Value) -> Value {
        let mut fields = json!({
            "channel": 2,
            "direction": { "kind": "fixed_beam", "angle_rad": 1.5 },
            "route": "assistant",
        });
        let opened = match opening {
            Opening::Grant { .. } => json!({
                "opening": "grant",
                "claim_stream_key": 9,
                "claim_start_frame": 14_400,
                "claim_end_frame": 46_240,
                "wake_end_frame": 40_000,
            }),
            Opening::Listen => json!({ "opening": "listen" }),
            Opening::Barge => json!({ "opening": "barge" }),
        };
        let all = fields.as_object_mut().unwrap();
        for extra in [opened, more] {
            for (key, value) in extra.as_object().unwrap() {
                all.insert(key.clone(), value.clone());
            }
        }
        fields
    }

    #[test]
    fn an_opening_and_an_utterance_state_the_window_for_each_opening() {
        let route = utterance_capture::Route::new("assistant").unwrap();
        let direction = Direction::FixedBeam { angle: 1.5 };
        for opening in [grant(), Opening::Listen, Opening::Barge] {
            let opened = utterance_capture::Opened {
                channel: 2,
                direction,
                route,
                opening,
                restores: None,
            };
            assert_eq!(
                one(|l| listened(l, EPOCH, &Said::Opened(message(16_000, 168_000, opened)))),
                address("listen_opened", 16_000, 168_000, window(opening, json!({})))
            );
            let restored = utterance_capture::Opened {
                restores: Some(Span::new(30_000, 60_000).unwrap()),
                ..opened
            };
            assert_eq!(
                one(|l| listened(l, EPOCH, &Said::Opened(message(64_000, 168_000, restored)))),
                address(
                    "listen_opened",
                    64_000,
                    168_000,
                    window(
                        opening,
                        json!({ "restored_start_frame": 30_000, "restored_end_frame": 60_000 })
                    )
                )
            );
            for (end, name) in [(End::Speech, "speech"), (End::Capped, "capped")] {
                for (over_playback, over) in [
                    (None, json!(null)),
                    (Some(true), json!(true)),
                    (Some(false), json!(false)),
                ] {
                    let utterance = utterance_capture::Utterance {
                        channel: 2,
                        direction,
                        route,
                        opening,
                        end,
                        over_playback,
                    };
                    assert_eq!(
                        one(|l| listened(
                            l,
                            EPOCH,
                            &Said::Utterance(message(30_000, 60_000, utterance))
                        )),
                        address(
                            "utterance",
                            30_000,
                            60_000,
                            window(opening, json!({ "end": name, "over_playback": over }))
                        )
                    );
                }
            }
        }
    }

    #[test]
    fn the_other_listening_lines_carry_their_spans() {
        let held = utterance_capture::Held {
            wake_end: 40_000,
            deadline: 170_000,
        };
        for (said, line) in [
            (
                Said::Onset(message(30_000, 32_000, utterance_capture::Onset)),
                address("speech_onset", 30_000, 32_000, json!({})),
            ),
            (
                Said::Held(message(30_000, 42_000, held)),
                address(
                    "listen_held",
                    30_000,
                    42_000,
                    json!({ "wake_end_frame": 40_000, "deadline_frame": 170_000 }),
                ),
            ),
            (
                Said::Withdrawn(message(30_000, 60_000, utterance_capture::Withdrawn)),
                address("utterance_withdrawn", 30_000, 60_000, json!({})),
            ),
            (
                Said::Settled(message(30_000, 60_000, utterance_capture::Settled)),
                address("utterance_settled", 30_000, 60_000, json!({})),
            ),
            (
                Said::Unopened(message(
                    59_000,
                    60_000,
                    utterance_capture::Unopened { deadline: 170_000 },
                )),
                address(
                    "listen_unopened",
                    59_000,
                    60_000,
                    json!({ "deadline_frame": 170_000 }),
                ),
            ),
        ] {
            assert_eq!(one(|l| listened(l, EPOCH, &said)), line);
        }
        for (reason, name) in [
            (Closing::Heard, "heard"),
            (Closing::NothingHeard, "nothing_heard"),
            (Closing::Superseded, "superseded"),
            (Closing::Discontinuity, "discontinuity"),
            (Closing::Playback, "playback"),
        ] {
            let closed = utterance_capture::Closed { reason };
            assert_eq!(
                one(|l| listened(l, EPOCH, &Said::Closed(message(16_000, 76_000, closed)))),
                address("listen_closed", 16_000, 76_000, json!({ "reason": name }))
            );
        }
    }

    #[test]
    fn the_listen_events_are_the_per_frame_lines_written() {
        let mut lines = Lines::new("test", Vec::new());
        speech_probability(&mut lines, 0, &at(0, 512, SpeechProbability { p: 0.5 }));
        speech_clipped(
            &mut lines,
            &at(
                0,
                512,
                Clipped {
                    channel: 0,
                    samples: 1,
                },
            ),
        );
        let route = utterance_capture::Route::new("a").unwrap();
        let direction = Direction::FixedBeam { angle: 0.0 };
        let opened = utterance_capture::Opened {
            channel: 0,
            direction,
            route,
            opening: grant(),
            restores: None,
        };
        let utterance = utterance_capture::Utterance {
            channel: 0,
            direction,
            route,
            opening: grant(),
            end: End::Speech,
            over_playback: None,
        };
        let held = utterance_capture::Held {
            wake_end: 0,
            deadline: 1,
        };
        let closed = utterance_capture::Closed {
            reason: Closing::Heard,
        };
        for said in [
            Said::Opened(message(0, 1, opened)),
            Said::Onset(message(0, 1, utterance_capture::Onset)),
            Said::Held(message(0, 1, held)),
            Said::Utterance(message(0, 1, utterance)),
            Said::Withdrawn(message(0, 1, utterance_capture::Withdrawn)),
            Said::Settled(message(0, 1, utterance_capture::Settled)),
            Said::Closed(message(0, 1, closed)),
            Said::Unopened(message(0, 1, utterance_capture::Unopened { deadline: 1 })),
        ] {
            listened(&mut lines, EPOCH, &said);
        }
        let out = String::from_utf8(lines.into_inner()).unwrap();
        let events: Vec<String> = out
            .lines()
            .map(|l| {
                let v: Value = serde_json::from_str(l).unwrap();
                v["event"].as_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(events, LISTEN_EVENTS);
    }

    #[test]
    fn transcribing_started_states_the_service_the_rate_and_the_gate_s_figures() {
        for (figures, max, floor, notice, (language, wake_phrase, window)) in [
            (
                transcript_gate::Figures::PORTED,
                json!(0.2),
                json!(null),
                false,
                (None, "none", 6_400),
            ),
            (
                transcript_gate::Figures {
                    no_speech_max: 0.5,
                    avg_logprob_min: Some(-1.25),
                    notice_failed_wake: true,
                },
                json!(0.5),
                json!(-1.25),
                true,
                (Some("en"), "both", 7_616),
            ),
        ] {
            let t = Transcribing {
                url: "http://127.0.0.1:8000",
                model: "some-model",
                language,
                wake_phrase,
                hint_window_frames: window,
                rate_hz: 16_000,
                gate: figures,
            };
            assert_eq!(
                one(|l| transcribing_started(l, &t)),
                json!({
                    "event": "transcribing_started",
                    "url": "http://127.0.0.1:8000",
                    "model": "some-model",
                    "language": language,
                    "wake_phrase": wake_phrase,
                    "hint_window_frames": window,
                    "rate_hz": 16_000,
                    "no_speech_max": max,
                    "avg_logprob_min": floor,
                    "notice_failed_wake": notice,
                })
            );
        }
    }

    #[test]
    fn an_unread_utterance_is_its_address_alone() {
        assert_eq!(
            one(|l| utterance_unread(l, &at(30_000, 60_000, Unread))),
            address("utterance_unread", 30_000, 60_000, json!({}))
        );
    }

    #[test]
    fn a_transcript_states_its_text_and_its_confidence_or_null() {
        let confidence = Confidence::new(-0.9375, 0.125, 1.5, 3).unwrap();
        for (confidence, printed, hint_word) in [
            (
                Some(confidence),
                json!({
                    "avg_logprob": -0.9375,
                    "no_speech_prob": 0.125,
                    "compression_ratio": 1.5,
                    "segments": 3,
                }),
                Some("hey_jarvis"),
            ),
            (None, json!(null), None),
        ] {
            let transcript = Transcript {
                text: " Turn on the \"lights\".\n".to_owned(),
                confidence,
            };
            let heard = Heard {
                channel: 2,
                clipped_samples: 7,
                hint_word,
                heard: Ok(&transcript),
            };
            assert_eq!(
                one(|l| transcribed(l, &at(30_000, 60_000, heard))),
                address(
                    "transcript",
                    30_000,
                    60_000,
                    json!({
                        "channel": 2,
                        "clipped_samples": 7,
                        "hint_word": hint_word,
                        "text": " Turn on the \"lights\".\n",
                        "confidence": printed,
                    })
                )
            );
        }
    }

    #[test]
    fn a_failed_transcription_states_its_kind_and_detail() {
        for (kind, name, hint_word) in [
            (FailureKind::Unreachable, "unreachable", None),
            (FailureKind::TimedOut, "timed_out", Some("alexa")),
            (FailureKind::Refused, "refused", None),
            (FailureKind::Unreadable, "unreadable", Some("hey_jarvis")),
        ] {
            let failure = Failure {
                kind,
                detail: "status 404: {\"detail\":\"no\nmodel\"}".to_owned(),
            };
            let heard = Heard {
                channel: 0,
                clipped_samples: 0,
                hint_word,
                heard: Err(&failure),
            };
            assert_eq!(
                one(|l| transcribed(l, &at(30_000, 60_000, heard))),
                address(
                    "transcript_failed",
                    30_000,
                    60_000,
                    json!({
                        "channel": 0,
                        "clipped_samples": 0,
                        "hint_word": hint_word,
                        "kind": name,
                        "detail": "status 404: {\"detail\":\"no\nmodel\"}",
                    })
                )
            );
        }
    }

    #[test]
    fn a_gate_decision_states_its_provenance_verdict_and_reason() {
        let low = transcript_gate::Reason::LowConfidence {
            no_speech_prob: 0.375,
            avg_logprob: -1.5,
        };
        let mut cases = vec![
            (Verdict::Dispatch, json!({ "verdict": "dispatch" })),
            (
                Verdict::Decline(transcript_gate::Reason::Empty),
                json!({ "verdict": "decline", "reason": "empty" }),
            ),
            (
                Verdict::Decline(low),
                json!({
                    "verdict": "decline",
                    "reason": "low_confidence",
                    "no_speech_prob": 0.375,
                    "avg_logprob": -1.5,
                }),
            ),
        ];
        for (kind, name) in [
            (FailureKind::Unreachable, "unreachable"),
            (FailureKind::TimedOut, "timed_out"),
            (FailureKind::Refused, "refused"),
            (FailureKind::Unreadable, "unreadable"),
        ] {
            cases.push((
                Verdict::Decline(transcript_gate::Reason::Failed(kind)),
                json!({ "verdict": "decline", "reason": "failed", "failure": name }),
            ));
            cases.push((
                Verdict::Notice(kind),
                json!({ "verdict": "notice", "failure": name }),
            ));
        }
        for (provenance, name) in [
            (Provenance::Wake, "wake"),
            (Provenance::Listen, "listen"),
            (Provenance::Barge, "barge"),
        ] {
            for (verdict, fields) in &cases {
                let decision = Decision {
                    provenance,
                    verdict: *verdict,
                };
                let mut more = fields.clone();
                more["provenance"] = json!(name);
                assert_eq!(
                    one(|l| transcript_gate(l, &at(30_000, 60_000, decision))),
                    address("transcript_gate", 30_000, 60_000, more)
                );
            }
        }
    }

    #[test]
    fn the_transcript_events_are_the_per_utterance_lines_written() {
        let mut lines = Lines::new("test", Vec::new());
        transcribing_started(
            &mut lines,
            &Transcribing {
                url: "http://127.0.0.1:1",
                model: "m",
                language: None,
                wake_phrase: "prompt",
                hint_window_frames: 6_400,
                rate_hz: 16_000,
                gate: transcript_gate::Figures::PORTED,
            },
        );
        utterance_unread(&mut lines, &at(0, 1, Unread));
        let transcript = Transcript {
            text: "hi".to_owned(),
            confidence: None,
        };
        let failure = Failure {
            kind: FailureKind::Refused,
            detail: "no".to_owned(),
        };
        for heard in [Ok(&transcript), Err(&failure)] {
            let body = Heard {
                channel: 0,
                clipped_samples: 0,
                hint_word: None,
                heard,
            };
            transcribed(&mut lines, &at(0, 1, body));
        }
        let decision = Decision {
            provenance: Provenance::Wake,
            verdict: Verdict::Dispatch,
        };
        transcript_gate(&mut lines, &at(0, 1, decision));
        let out = String::from_utf8(lines.into_inner()).unwrap();
        let events: Vec<String> = out
            .lines()
            .map(|l| {
                let v: Value = serde_json::from_str(l).unwrap();
                v["event"].as_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(events[0], "transcribing_started");
        assert_eq!(events[1..], TRANSCRIPT_EVENTS);
    }

    #[test]
    fn an_f32_printed_reads_back_to_the_same_bits() {
        for value in [
            0.1f32,
            1.0 / 3.0,
            f32::MIN_POSITIVE,
            f32::MAX,
            1.1754942e-38,
            0.99999,
            3.4028e-12,
        ] {
            let body = WakeClaim {
                word: "w",
                channel: 0,
                score: value,
                level: value,
                direction: Direction::FixedBeam { angle: value },
                wake_end: 0,
            };
            let line = one(|l| claim(l, &at(0, 1_280, body)));
            for text in [
                line["score"].to_string(),
                line["level"].to_string(),
                line["direction"]["angle_rad"].to_string(),
            ] {
                let back: f32 = text.parse().unwrap();
                assert_eq!(back.to_bits(), value.to_bits(), "{value} printed {text}");
            }
        }
    }
}
