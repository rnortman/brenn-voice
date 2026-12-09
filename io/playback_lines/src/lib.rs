//! The plays of a queue through a playback stream, as event lines.
//!
//! Functions over the caller's [`Lines`], in the envelope of [`event_lines`],
//! so that these lines and a capture's go out through one writer, in order.
//! Every line carries the clocks of its event as `mono_us` and `wall_us`, and
//! every line about a play its `at_frame`: the capture's position, in frames
//! delivered, when the event was seen, so a reader places a play against a
//! recording by frame as well as by clock.
//!
//! A play's source ([`Source`]) is written as `source`: `file`, with `path`
//! the file and `file_channels` its channel count, or `speech`, with `text`
//! what was said.
//!
//! - `playback_started`: the device took the play's first frames. `play` is
//!   the queue's number for the play, counted from 1; the source; `device`
//!   the PCM, `granted` what the device granted (`rate_hz`, `format`,
//!   `channels`, `period_frames`, `buffer_frames`), and `frames` the frames to
//!   be played.
//! - `playback_underrun`: the device underran and was recovered; the frames it
//!   had not taken are offered again. `frames_taken` is the play's position,
//!   `underruns` the play's underruns, this one included.
//! - `playback_ended`: the play is over. `reason` is `played` (the device
//!   played every frame and the stream is idle), `cut` (a cut for its owner
//!   ended it) or `stopped` (everything held was stopped); `frames` the frames
//!   the device took, `underruns` the play's.
//! - `playback_evicted`: a play accepted and never started was dropped.
//!   `play`, the source, `reason` (`stopped`, `cut` or `stream_died`) and
//!   `frames`, the play's length.
//! - `playback_rejected`: the queue did not accept a play. The source and
//!   `reason` (`queue_full`, `stream_dead` or `shape`); no `play`, since a
//!   rejected play was never numbered.
//! - `playback_dropped`: a clip made for a play was never offered to the
//!   queue. The source and `reason` (`cut`: its owner's speech was cut); no
//!   `play`.
//! - `playback_cut_refused`: the queue refused a cut and nothing changed.
//!   `reason` is `nothing_held`, `not_interruptible` or `stream_dead`.
//! - `playback_failed`: no play, or no more plays. `reason` is `file`,
//!   `synthesis`, `open`, `params`, `stream_died` or `mixer`; `detail` the
//!   error's text; and, once a play has started, that play's `play`, `frames`
//!   and `at_frame`.
//! - `playback_mixer_set`: the card's playback mixer was set. `name` is the
//!   elements' name, and `elements` each element in index order: its `index`,
//!   what was `found` before the write and what was `set`, as read back, each
//!   with its `volume` (`min`, `max` and each channel's value in `values`,
//!   or `null` for none) and its `switch` (each channel's, or `null` for
//!   none).
//! - `speech_synthesised`: a text was made into frames for the stream:
//!   `text`, the service's `url`, `model` and `voice`, the frames' nominal
//!   `rate_hz`, their `channels` and `frames`, `elapsed_us`, how long the
//!   request took, the clip's `gain_db`, and `clipped_samples`, how many of
//!   the speech's samples that gain saturated.
//! - `speech_not_synthesised`: a text was not made into frames for one play,
//!   and the process goes on: `text`, the service's `url`, `model` and
//!   `voice`, `kind` (the service's failure's kind, or `shape` for frames
//!   that are not for the stream), `detail`, and `elapsed_us`.
//!
//! [`event`] writes the line of each [`reply_playback::Event`] and
//! [`rejected`] that of an `enqueue` the queue refused, [`cut_refused`] that
//! of a `cut` it refused and [`dropped`] that of a clip a cut kept from it,
//! so every process that
//! plays through the queue writes the same lines for the same plays.
//!
//! **Clocks.** Every `at_frame` is a frame index of the capture clock: the
//! capture's position when the event was seen, not an index of the playback
//! clock. `frames` and `frames_taken` count the frames the playback device
//! took of the play, from the play's own zero: a count and not an index of
//! the playback clock, running over every epoch of that clock the play went
//! through (one at its start and one more after each underrun). The two
//! clocks are related only by these pairs of readings, to within one capture
//! turn. An evicted or a rejected play was never on the playback clock; its
//! `frames` is its length. A dropped clip was never on it either, and a
//! refused cut is about no frames. A `speech_synthesised` line is about frames on no
//! clock: `rate_hz` is their nominal rate, and `elapsed_us` is the difference
//! of two of this host's monotonic readings taken around the request, as it
//! is on a `speech_not_synthesised` line, which is about no frames. A
//! `playback_mixer_set` line is about no frames either.

use std::fmt;
use std::io::Write;

use alsa_mixer::{Found, Set};
use alsa_pcm::{ClockPair, Opened, PlaybackOpenError};
use event_lines::Lines;
use pcm_lines::GrantedLine;
use reply_playback::{ClipError, CutRefused, Ending, Event, Eviction, Rejected, Shape};
use serde::Serialize;
use source_failure::Failure;

/// What a play plays, as its lines name it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum Source {
    /// A file: its path as given, and its channel count.
    File { path: String, file_channels: u16 },
    /// Speech made from `text`.
    Speech { text: String },
}

/// Why playback failed; `playback_failed`'s `reason` states its
/// [`FailReason::name`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailReason {
    /// The file could not be read, or is not frames for the stream.
    File,
    /// The text could not be made into frames for the stream: the service
    /// failed, or what it said is not frames for the stream.
    Synthesis,
    /// The card list could not be read, no single card answered, or the
    /// playback PCM would not open; a busy device says so in `detail`.
    Open,
    /// The device refused the parameters; `detail` carries what it advertises.
    Params,
    /// The stream failed past recovery.
    StreamDied,
    /// The card's playback mixer was not set: refused before any write, a
    /// write refused, or a value read back that is not the one written;
    /// `detail` names what was found.
    Mixer,
}

impl FailReason {
    /// The text `playback_failed`'s `reason` states for this reason.
    pub fn name(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Synthesis => "synthesis",
            Self::Open => "open",
            Self::Params => "params",
            Self::StreamDied => "stream_died",
            Self::Mixer => "mixer",
        }
    }

    /// The reason a playback stream that would not open failed.
    pub fn of(error: &PlaybackOpenError) -> Self {
        match error {
            PlaybackOpenError::Enumerate { .. }
            | PlaybackOpenError::Select(_)
            | PlaybackOpenError::Open { .. } => Self::Open,
            PlaybackOpenError::Params { .. } => Self::Params,
        }
    }
}

/// How a play ended, as `playback_ended`'s `reason` states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum EndReason {
    Played,
    Cut,
    Stopped,
}

impl From<Ending> for EndReason {
    fn from(how: Ending) -> Self {
        match how {
            Ending::Played => Self::Played,
            Ending::Cut => Self::Cut,
            Ending::Stopped => Self::Stopped,
        }
    }
}

/// Why a play that never started was dropped, as `playback_evicted`'s
/// `reason` states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum EvictReason {
    Stopped,
    Cut,
    StreamDied,
}

impl From<Eviction> for EvictReason {
    fn from(why: Eviction) -> Self {
        match why {
            Eviction::Stopped => Self::Stopped,
            Eviction::Cut => Self::Cut,
            Eviction::Died => Self::StreamDied,
        }
    }
}

/// Why the queue did not accept a play, as `playback_rejected`'s `reason`
/// states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum RejectReason {
    QueueFull,
    StreamDead,
    Shape,
}

impl From<Rejected> for RejectReason {
    fn from(why: Rejected) -> Self {
        match why {
            Rejected::QueueFull => Self::QueueFull,
            Rejected::Dead => Self::StreamDead,
            Rejected::Shape => Self::Shape,
        }
    }
}

/// The playback stream plays go through, as `playback_started` names it: the
/// PCM and what it granted. Made from the stream's [`Opened`], so that a
/// caller that writes a play's lines holds no type of `alsa_pcm`'s.
///
/// **Clocks.** The grant's rate is nominal, the playback device's, on no
/// clock this side numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    device: String,
    granted: GrantedLine,
    shape: Shape,
}

impl Device {
    /// The stream's shape, as the queue that plays through it is made for.
    pub fn shape(&self) -> Shape {
        self.shape
    }
}

impl From<&Opened> for Device {
    fn from(opened: &Opened) -> Self {
        Self {
            device: opened.device.clone(),
            granted: GrantedLine::from(&opened.granted),
            shape: Shape {
                rate_hz: opened.granted.rate_hz,
                channels: u16::try_from(opened.granted.channels)
                    .expect("a stream opened with the channels demanded of it"),
            },
        }
    }
}

/// Where an event was seen: the capture's position and the clocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct At {
    /// Frames the capture had delivered: a frame index of the capture clock,
    /// not of the playback clock.
    pub frame: u64,
    /// This host's monotonic and wall readings.
    pub clocks: ClockPair,
}

/// The play a failure ended, as `playback_failed` states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InPlay {
    /// The queue's number for the play, counted from 1.
    pub play: u64,
    /// The frames the device took: a count, not an index of the playback
    /// clock.
    pub frames: u64,
    /// The capture's position when the failure was seen, a frame index of the
    /// capture clock.
    pub at_frame: u64,
}

#[derive(Serialize)]
struct PlaybackStarted<'a> {
    play: u64,
    #[serde(flatten)]
    source: &'a Source,
    device: &'a str,
    granted: GrantedLine,
    frames: u64,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct PlaybackUnderrun {
    play: u64,
    frames_taken: u64,
    underruns: u64,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct PlaybackEnded {
    play: u64,
    reason: EndReason,
    frames: u64,
    underruns: u64,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct PlaybackEvicted<'a> {
    play: u64,
    #[serde(flatten)]
    source: &'a Source,
    reason: EvictReason,
    frames: u64,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct PlaybackRejected<'a> {
    #[serde(flatten)]
    source: &'a Source,
    reason: RejectReason,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct SpeechSynthesised<'a> {
    text: &'a str,
    url: &'a str,
    model: &'a str,
    voice: &'a str,
    rate_hz: u32,
    channels: u16,
    frames: u64,
    elapsed_us: u64,
    gain_db: f32,
    clipped_samples: u32,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct PlaybackFailed {
    reason: &'static str,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    play: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frames: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    at_frame: Option<u64>,
    mono_us: u64,
    wall_us: u64,
}

/// The line of one thing the queue said, `event`, with the capture at `at`.
/// `source` gives the source of a play from its owner; `device` is the
/// stream the queue plays through, which `playback_started` names.
///
/// - `Started` is `playback_started`, written when the device took the
///   play's first frames;
/// - `Underrun` is `playback_underrun`;
/// - `Ended` is `playback_ended`, its `how` as the `reason`;
/// - `Evicted` is `playback_evicted`, its `why` as the `reason`;
/// - `Died` is `playback_failed` with `stream_died`, the device's reason as
///   the detail and the play it names, at `at`'s frame.
///
/// **Clocks.** `at` is read by the caller for this line: the capture's
/// position, a frame index of the capture clock, and the host's readings. The
/// event's counts are of the playback device's frames, not indices.
pub fn event<'a, W: Write, O>(
    lines: &mut Lines<W>,
    event: Event<'a, O>,
    source: impl Fn(&'a O) -> &'a Source,
    device: &Device,
    at: At,
) {
    match event {
        Event::Started {
            play,
            owner,
            frames,
        } => started(lines, play, source(owner), device, frames, at),
        Event::Underrun {
            play,
            frames_taken,
            underruns,
            ..
        } => underrun(lines, play, frames_taken, underruns, at),
        Event::Ended {
            play,
            how,
            frames_taken,
            underruns,
            ..
        } => ended(lines, play, how.into(), frames_taken, underruns, at),
        Event::Evicted {
            play,
            owner,
            why,
            frames,
        } => evicted(lines, play, source(owner), why.into(), frames, at),
        Event::Died { reason, during } => failed(
            lines,
            FailReason::StreamDied,
            &reason,
            during.map(|d| InPlay {
                play: d.play,
                frames: d.frames_taken,
                at_frame: at.frame,
            }),
            at.clocks,
        ),
    }
}

/// `playback_started`: play `play` of `source`, `frames` frames, on the stream
/// `device`.
fn started<W: Write>(
    lines: &mut Lines<W>,
    play: u64,
    source: &Source,
    device: &Device,
    frames: u64,
    at: At,
) {
    lines.emit(
        "playback_started",
        &PlaybackStarted {
            play,
            source,
            device: &device.device,
            granted: device.granted,
            frames,
            at_frame: at.frame,
            mono_us: at.clocks.mono_us,
            wall_us: at.clocks.wall_us,
        },
    );
}

/// `playback_underrun`: play `play` underran at `frames_taken` and the stream
/// was recovered; `underruns` is the play's count, this one included.
fn underrun<W: Write>(lines: &mut Lines<W>, play: u64, frames_taken: u64, underruns: u64, at: At) {
    lines.emit(
        "playback_underrun",
        &PlaybackUnderrun {
            play,
            frames_taken,
            underruns,
            at_frame: at.frame,
            mono_us: at.clocks.mono_us,
            wall_us: at.clocks.wall_us,
        },
    );
}

/// `playback_ended`: play `play` is over, for `reason`, after the device took
/// `frames` frames with `underruns` underruns.
fn ended<W: Write>(
    lines: &mut Lines<W>,
    play: u64,
    reason: EndReason,
    frames: u64,
    underruns: u64,
    at: At,
) {
    lines.emit(
        "playback_ended",
        &PlaybackEnded {
            play,
            reason,
            frames,
            underruns,
            at_frame: at.frame,
            mono_us: at.clocks.mono_us,
            wall_us: at.clocks.wall_us,
        },
    );
}

/// `playback_evicted`: play `play` of `source`, `frames` frames long, was
/// accepted and dropped for `reason` before the device took a frame of it.
fn evicted<W: Write>(
    lines: &mut Lines<W>,
    play: u64,
    source: &Source,
    reason: EvictReason,
    frames: u64,
    at: At,
) {
    lines.emit(
        "playback_evicted",
        &PlaybackEvicted {
            play,
            source,
            reason,
            frames,
            at_frame: at.frame,
            mono_us: at.clocks.mono_us,
            wall_us: at.clocks.wall_us,
        },
    );
}

/// `playback_rejected`: the queue did not accept a play of `source`, for
/// `why`, with the capture at `at`.
pub fn rejected<W: Write>(lines: &mut Lines<W>, source: &Source, why: Rejected, at: At) {
    lines.emit(
        "playback_rejected",
        &PlaybackRejected {
            source,
            reason: why.into(),
            at_frame: at.frame,
            mono_us: at.clocks.mono_us,
            wall_us: at.clocks.wall_us,
        },
    );
}

#[derive(Serialize)]
struct PlaybackDropped<'a> {
    #[serde(flatten)]
    source: &'a Source,
    reason: DropReason,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

/// Why a clip was dropped before it was offered to the queue, as
/// `playback_dropped`'s `reason` states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum DropReason {
    Cut,
}

/// `playback_dropped`: a clip of `source` was made and never offered to the
/// queue, since its owner's speech was cut, with the capture at `at`.
pub fn dropped<W: Write>(lines: &mut Lines<W>, source: &Source, at: At) {
    lines.emit(
        "playback_dropped",
        &PlaybackDropped {
            source,
            reason: DropReason::Cut,
            at_frame: at.frame,
            mono_us: at.clocks.mono_us,
            wall_us: at.clocks.wall_us,
        },
    );
}

/// Why the queue refused a cut, as `playback_cut_refused`'s `reason` states
/// it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum CutReason {
    NothingHeld,
    NotInterruptible,
    StreamDead,
}

impl From<CutRefused> for CutReason {
    fn from(why: CutRefused) -> Self {
        match why {
            CutRefused::NothingHeld => Self::NothingHeld,
            CutRefused::NotInterruptible => Self::NotInterruptible,
            CutRefused::Dead => Self::StreamDead,
        }
    }
}

#[derive(Serialize)]
struct PlaybackCutRefused {
    reason: CutReason,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

/// `playback_cut_refused`: the queue refused a cut for `why` and nothing
/// changed, with the capture at `at`.
pub fn cut_refused<W: Write>(lines: &mut Lines<W>, why: CutRefused, at: At) {
    lines.emit(
        "playback_cut_refused",
        &PlaybackCutRefused {
            reason: why.into(),
            at_frame: at.frame,
            mono_us: at.clocks.mono_us,
            wall_us: at.clocks.wall_us,
        },
    );
}

/// What a service was asked to say and what it said, as `speech_synthesised`
/// states it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Synthesised<'a> {
    /// The text, as given.
    pub text: &'a str,
    /// The service's base URL.
    pub url: &'a str,
    /// The model, as the service names it.
    pub model: &'a str,
    /// The voice, as the service names it.
    pub voice: &'a str,
    /// The frames' nominal rate, on no clock.
    pub rate_hz: u32,
    /// Their channel count.
    pub channels: u16,
    /// Their number: a count, not an index.
    pub frames: u64,
    /// How long the request took: the difference of two of this host's
    /// monotonic readings taken around it.
    pub elapsed_us: u64,
    /// The gain the clip was made at, decibels.
    pub gain_db: f32,
    /// How many of the speech's samples that gain saturated, each counted
    /// once whether it lands on one channel of the stream or two.
    pub clipped_samples: u32,
}

/// `speech_synthesised`: `what` was made into frames for the stream, written
/// with the clocks `at`.
pub fn synthesised<W: Write>(lines: &mut Lines<W>, what: Synthesised<'_>, at: ClockPair) {
    lines.emit(
        "speech_synthesised",
        &SpeechSynthesised {
            text: what.text,
            url: what.url,
            model: what.model,
            voice: what.voice,
            rate_hz: what.rate_hz,
            channels: what.channels,
            frames: what.frames,
            elapsed_us: what.elapsed_us,
            gain_db: what.gain_db,
            clipped_samples: what.clipped_samples,
            mono_us: at.mono_us,
            wall_us: at.wall_us,
        },
    );
}

/// Why a text was not made into frames for the stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsynthesised {
    /// The service failed.
    Source(Failure),
    /// What the service gave is not frames for the stream.
    Shape(ClipError),
}

/// What a service was asked to say and why nothing came of it, as
/// `speech_not_synthesised` states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotSynthesised<'a> {
    /// The text, as given.
    pub text: &'a str,
    /// The service's base URL.
    pub url: &'a str,
    /// The model, as the service names it.
    pub model: &'a str,
    /// The voice, as the service names it.
    pub voice: &'a str,
    /// Why there are no frames.
    pub why: &'a Unsynthesised,
    /// How long the request took: the difference of two of this host's
    /// monotonic readings taken around it.
    pub elapsed_us: u64,
}

#[derive(Serialize)]
struct SpeechNotSynthesised<'a> {
    text: &'a str,
    url: &'a str,
    model: &'a str,
    voice: &'a str,
    kind: &'static str,
    detail: String,
    elapsed_us: u64,
    mono_us: u64,
    wall_us: u64,
}

/// `speech_not_synthesised`: a text was not made into frames for the stream,
/// for one play of a process that goes on, written with the clocks `at`.
/// `kind` is the service's failure's kind (`unreachable`, `timed_out`,
/// `refused` or `unreadable`), or `shape` where the service answered with
/// frames that are not for the stream; `detail` says why.
pub fn not_synthesised<W: Write>(lines: &mut Lines<W>, what: NotSynthesised<'_>, at: ClockPair) {
    let (kind, detail) = match what.why {
        Unsynthesised::Source(failure) => (failure.kind.name(), failure.detail.clone()),
        Unsynthesised::Shape(error) => ("shape", error.to_string()),
    };
    lines.emit(
        "speech_not_synthesised",
        &SpeechNotSynthesised {
            text: what.text,
            url: what.url,
            model: what.model,
            voice: what.voice,
            kind,
            detail,
            elapsed_us: what.elapsed_us,
            mono_us: at.mono_us,
            wall_us: at.wall_us,
        },
    );
}

#[derive(Serialize)]
struct MixerVolume<'a> {
    min: i64,
    max: i64,
    values: &'a [i64],
}

#[derive(Serialize)]
struct MixerElement<'a> {
    volume: Option<MixerVolume<'a>>,
    switch: Option<&'a [bool]>,
}

impl<'a> From<&'a Found> for MixerElement<'a> {
    fn from(found: &'a Found) -> Self {
        Self {
            volume: found.volume.as_ref().map(|v| MixerVolume {
                min: v.min,
                max: v.max,
                values: &v.values,
            }),
            switch: found.switch.as_deref(),
        }
    }
}

#[derive(Serialize)]
struct MixerSetElement<'a> {
    index: u32,
    found: MixerElement<'a>,
    set: MixerElement<'a>,
}

#[derive(Serialize)]
struct PlaybackMixerSet<'a> {
    name: &'a str,
    elements: Vec<MixerSetElement<'a>>,
    mono_us: u64,
    wall_us: u64,
}

/// `playback_mixer_set`: the card's playback elements named `name` were set
/// as `set` says, in its order, written with the clocks `at`.
pub fn mixer_set<W: Write>(lines: &mut Lines<W>, name: &str, set: &[Set], at: ClockPair) {
    lines.emit(
        "playback_mixer_set",
        &PlaybackMixerSet {
            name,
            elements: set
                .iter()
                .map(|s| MixerSetElement {
                    index: s.found.index,
                    found: MixerElement::from(&s.found),
                    set: MixerElement::from(&s.set),
                })
                .collect(),
            mono_us: at.mono_us,
            wall_us: at.wall_us,
        },
    );
}

/// `playback_failed`: playback is over for `reason`, with `detail`. `during`
/// is the play the failure ended, `None` before any play started; its fields
/// are absent from the line then.
pub fn failed<W: Write>(
    lines: &mut Lines<W>,
    reason: FailReason,
    detail: &dyn fmt::Display,
    during: Option<InPlay>,
    at: ClockPair,
) {
    lines.emit(
        "playback_failed",
        &PlaybackFailed {
            reason: reason.name(),
            detail: detail.to_string(),
            play: during.map(|p| p.play),
            frames: during.map(|p| p.frames),
            at_frame: during.map(|p| p.at_frame),
            mono_us: at.mono_us,
            wall_us: at.wall_us,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use alsa_pcm::{SelectError, StreamGranted};
    use audio_input::SampleFormat;
    use serde_json::{Value, json};

    const CLOCKS: ClockPair = ClockPair {
        mono_us: 1_000,
        wall_us: 2_000,
    };

    const AT: At = At {
        frame: 32_000,
        clocks: CLOCKS,
    };

    fn opened() -> Opened {
        Opened {
            card: None,
            device: "hw:2".to_owned(),
            granted: StreamGranted {
                rate_hz: 16_000,
                channels: 2,
                format: SampleFormat::S16Le,
                period_frames: 320,
                buffer_frames: 1_280,
            },
        }
    }

    /// The one line `write` wrote, parsed.
    fn one(write: impl FnOnce(&mut Lines<Vec<u8>>)) -> Value {
        let mut lines = Lines::new("test", Vec::new());
        write(&mut lines);
        let out = String::from_utf8(lines.into_inner()).unwrap();
        let all: Vec<Value> = out
            .lines()
            .map(|l| serde_json::from_str(l).expect("each line is JSON"))
            .collect();
        assert_eq!(all.len(), 1, "{all:?}");
        all.into_iter().next().unwrap()
    }

    /// The line's keys and values, without the envelope's stamp.
    fn fields(mut line: Value) -> Value {
        let map = line.as_object_mut().unwrap();
        assert!(map.remove("ts_ms").unwrap().is_u64());
        line
    }

    fn file() -> Source {
        Source::File {
            path: "/tmp/wake.wav".to_owned(),
            file_channels: 1,
        }
    }

    fn speech() -> Source {
        Source::Speech {
            text: "Hello there.".to_owned(),
        }
    }

    /// `event`'s line, each play's owner being its source.
    fn said(lines: &mut Lines<Vec<u8>>, said: Event<'_, Source>) {
        event(lines, said, |owner| owner, &Device::from(&opened()), AT);
    }

    fn started_by(play: u64, owner: &Source, frames: u64) -> Event<'_, Source> {
        Event::Started {
            play,
            owner,
            frames,
        }
    }

    fn evicted_by(play: u64, owner: &Source, why: Eviction, frames: u64) -> Event<'_, Source> {
        Event::Evicted {
            play,
            owner,
            why,
            frames,
        }
    }

    #[test]
    fn a_stream_that_died_is_a_failure_naming_the_play_running_at_the_capture_s_position() {
        let owner = speech();
        let line = one(|l| {
            said(
                l,
                Event::Died {
                    reason: "No such device",
                    during: Some(reply_playback::During {
                        play: 2,
                        owner: &owner,
                        frames_taken: 960,
                    }),
                },
            )
        });
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_failed",
                "reason": "stream_died",
                "detail": "No such device",
                "play": 2,
                "frames": 960,
                "at_frame": 32_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
        let line = one(|l| {
            said(
                l,
                Event::Died {
                    reason: "gone",
                    during: None,
                },
            )
        });
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_failed",
                "reason": "stream_died",
                "detail": "gone",
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn a_device_has_the_shape_its_stream_was_granted() {
        assert_eq!(
            Device::from(&opened()).shape(),
            Shape {
                rate_hz: 16_000,
                channels: 2
            }
        );
    }

    fn not_said(why: &Unsynthesised) -> NotSynthesised<'_> {
        NotSynthesised {
            text: "Hello there.",
            url: "http://127.0.0.1:8000",
            model: "kokoro",
            voice: "af_heart",
            why,
            elapsed_us: 15_000_000,
        }
    }

    #[test]
    fn speech_not_synthesised_names_the_text_the_service_the_failure_and_the_time() {
        let failure = Unsynthesised::Source(Failure {
            kind: source_failure::FailureKind::TimedOut,
            detail: "no answer in 15 s".to_owned(),
        });
        let line = one(|l| not_synthesised(l, not_said(&failure), CLOCKS));
        assert_eq!(
            fields(line),
            json!({
                "event": "speech_not_synthesised",
                "text": "Hello there.",
                "url": "http://127.0.0.1:8000",
                "model": "kokoro",
                "voice": "af_heart",
                "kind": "timed_out",
                "detail": "no answer in 15 s",
                "elapsed_us": 15_000_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
        let shape = Unsynthesised::Shape(ClipError::Rate {
            clip_hz: 24_000,
            stream_hz: 16_000,
        });
        let line = one(|l| not_synthesised(l, not_said(&shape), CLOCKS));
        assert_eq!(line["kind"], "shape");
        assert_eq!(
            line["detail"],
            "the frames are at 24000 Hz; the stream is at 16000 Hz"
        );
    }

    #[test]
    fn started_names_the_play_the_file_the_device_and_the_grant() {
        let line = one(|l| said(l, started_by(1, &file(), 25_600)));
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_started",
                "play": 1,
                "source": "file",
                "path": "/tmp/wake.wav",
                "device": "hw:2",
                "granted": {
                    "rate_hz": 16_000,
                    "channels": 2,
                    "format": "s16_le",
                    "period_frames": 320,
                    "buffer_frames": 1_280,
                },
                "file_channels": 1,
                "frames": 25_600,
                "at_frame": 32_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn started_for_speech_names_its_text_where_a_file_names_its_path() {
        let line = one(|l| said(l, started_by(3, &speech(), 96_000)));
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_started",
                "play": 3,
                "source": "speech",
                "text": "Hello there.",
                "device": "hw:2",
                "granted": {
                    "rate_hz": 16_000,
                    "channels": 2,
                    "format": "s16_le",
                    "period_frames": 320,
                    "buffer_frames": 1_280,
                },
                "frames": 96_000,
                "at_frame": 32_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn evicted_names_the_play_its_source_the_reason_and_its_length() {
        for (reason, name) in [
            (Eviction::Stopped, "stopped"),
            (Eviction::Cut, "cut"),
            (Eviction::Died, "stream_died"),
        ] {
            let line = one(|l| said(l, evicted_by(2, &speech(), reason, 96_000)));
            assert_eq!(
                fields(line),
                json!({
                    "event": "playback_evicted",
                    "play": 2,
                    "source": "speech",
                    "text": "Hello there.",
                    "reason": name,
                    "frames": 96_000,
                    "at_frame": 32_000,
                    "mono_us": 1_000,
                    "wall_us": 2_000,
                })
            );
        }
        let line = one(|l| said(l, evicted_by(4, &file(), Eviction::Stopped, 25_600)));
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_evicted",
                "play": 4,
                "source": "file",
                "path": "/tmp/wake.wav",
                "file_channels": 1,
                "reason": "stopped",
                "frames": 25_600,
                "at_frame": 32_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn rejected_names_its_source_and_the_reason_and_no_play() {
        for (reason, name) in [
            (Rejected::QueueFull, "queue_full"),
            (Rejected::Dead, "stream_dead"),
            (Rejected::Shape, "shape"),
        ] {
            let line = one(|l| rejected(l, &file(), reason, AT));
            assert_eq!(
                fields(line),
                json!({
                    "event": "playback_rejected",
                    "source": "file",
                    "path": "/tmp/wake.wav",
                    "file_channels": 1,
                    "reason": name,
                    "at_frame": 32_000,
                    "mono_us": 1_000,
                    "wall_us": 2_000,
                })
            );
        }
        let line = one(|l| rejected(l, &speech(), Rejected::QueueFull, AT));
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_rejected",
                "source": "speech",
                "text": "Hello there.",
                "reason": "queue_full",
                "at_frame": 32_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn synthesised_names_the_text_the_service_and_the_frames() {
        let what = Synthesised {
            text: "Hello there.",
            url: "http://127.0.0.1:8000",
            model: "speaches-ai/Kokoro-82M-v1.0-ONNX",
            voice: "af_heart",
            rate_hz: 16_000,
            channels: 1,
            frames: 21_845,
            elapsed_us: 60_000,
            gain_db: -6.0,
            clipped_samples: 12,
        };
        let line = one(|l| synthesised(l, what, CLOCKS));
        assert_eq!(
            fields(line),
            json!({
                "event": "speech_synthesised",
                "text": "Hello there.",
                "url": "http://127.0.0.1:8000",
                "model": "speaches-ai/Kokoro-82M-v1.0-ONNX",
                "voice": "af_heart",
                "rate_hz": 16_000,
                "channels": 1,
                "frames": 21_845,
                "elapsed_us": 60_000,
                "gain_db": -6.0,
                "clipped_samples": 12,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn a_dropped_clip_names_its_source_and_the_cut() {
        let line = one(|l| dropped(l, &speech(), AT));
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_dropped",
                "source": "speech",
                "text": "Hello there.",
                "reason": "cut",
                "at_frame": 32_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn a_refused_cut_names_its_reason() {
        for (why, name) in [
            (CutRefused::NothingHeld, "nothing_held"),
            (CutRefused::NotInterruptible, "not_interruptible"),
            (CutRefused::Dead, "stream_dead"),
        ] {
            let line = one(|l| cut_refused(l, why, AT));
            assert_eq!(
                fields(line),
                json!({
                    "event": "playback_cut_refused",
                    "reason": name,
                    "at_frame": 32_000,
                    "mono_us": 1_000,
                    "wall_us": 2_000,
                })
            );
        }
    }

    #[test]
    fn a_synthesis_failure_carries_the_failures_text() {
        let line = one(|l| {
            failed(
                l,
                FailReason::Synthesis,
                &"refused: status 404: model not found",
                None,
                CLOCKS,
            )
        });
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_failed",
                "reason": "synthesis",
                "detail": "refused: status 404: model not found",
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn an_underrun_names_the_play_its_position_and_its_count() {
        let line = one(|l| {
            said(
                l,
                Event::Underrun {
                    play: 2,
                    owner: &file(),
                    frames_taken: 6_400,
                    underruns: 3,
                },
            )
        });
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_underrun",
                "play": 2,
                "frames_taken": 6_400,
                "underruns": 3,
                "at_frame": 32_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn ended_names_the_reason_the_frames_and_the_underruns() {
        for (reason, name) in [
            (Ending::Played, "played"),
            (Ending::Cut, "cut"),
            (Ending::Stopped, "stopped"),
        ] {
            let line = one(|l| {
                said(
                    l,
                    Event::Ended {
                        play: 1,
                        owner: &file(),
                        how: reason,
                        frames_taken: 25_600,
                        underruns: 0,
                    },
                )
            });
            assert_eq!(
                fields(line),
                json!({
                    "event": "playback_ended",
                    "play": 1,
                    "reason": name,
                    "frames": 25_600,
                    "underruns": 0,
                    "at_frame": 32_000,
                    "mono_us": 1_000,
                    "wall_us": 2_000,
                })
            );
        }
    }

    #[test]
    fn a_failure_before_any_play_carries_no_play() {
        let line = one(|l| {
            failed(
                l,
                FailReason::File,
                &"the file is at 48000 Hz; the stream is at 16000 Hz",
                None,
                CLOCKS,
            )
        });
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_failed",
                "reason": "file",
                "detail": "the file is at 48000 Hz; the stream is at 16000 Hz",
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn a_failure_during_a_play_names_it() {
        let during = InPlay {
            play: 2,
            frames: 960,
            at_frame: 48_000,
        };
        let line = one(|l| {
            failed(
                l,
                FailReason::StreamDied,
                &"No such device",
                Some(during),
                CLOCKS,
            )
        });
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_failed",
                "reason": "stream_died",
                "detail": "No such device",
                "play": 2,
                "frames": 960,
                "at_frame": 48_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn each_open_error_has_its_reason() {
        let cases = [
            (
                PlaybackOpenError::Enumerate {
                    detail: "d".to_owned(),
                },
                FailReason::Open,
            ),
            (
                PlaybackOpenError::Select(SelectError::NoMatch {
                    needle: "x".to_owned(),
                    cards: vec![],
                }),
                FailReason::Open,
            ),
            (
                PlaybackOpenError::Open {
                    device: "hw:2".to_owned(),
                    detail: "busy".to_owned(),
                },
                FailReason::Open,
            ),
            (
                PlaybackOpenError::Params {
                    device: "hw:2".to_owned(),
                    detail: "refused".to_owned(),
                },
                FailReason::Params,
            ),
        ];
        for (error, reason) in cases {
            assert_eq!(FailReason::of(&error), reason, "{error:?}");
        }
    }

    #[test]
    fn each_reason_has_its_name_and_its_line_states_it() {
        for (reason, name) in [
            (FailReason::File, "file"),
            (FailReason::Synthesis, "synthesis"),
            (FailReason::Open, "open"),
            (FailReason::Params, "params"),
            (FailReason::StreamDied, "stream_died"),
            (FailReason::Mixer, "mixer"),
        ] {
            assert_eq!(reason.name(), name);
            let line = one(|l| failed(l, reason, &"d", None, CLOCKS));
            assert_eq!(line["reason"], name, "{reason:?}");
        }
    }

    fn pcm(index: u32, values: &[i64], switch: Option<Vec<bool>>) -> Found {
        Found {
            index,
            volume: Some(alsa_mixer::Volume {
                min: 0,
                max: 60,
                values: values.to_vec(),
            }),
            switch,
        }
    }

    #[test]
    fn mixer_set_names_each_element_with_what_was_found_and_what_was_set() {
        let set = [
            Set {
                found: pcm(0, &[40, 40], Some(vec![true, false])),
                set: pcm(0, &[50, 50], Some(vec![true, true])),
            },
            Set {
                found: pcm(1, &[40], None),
                set: pcm(1, &[60], None),
            },
        ];
        let line = one(|l| mixer_set(l, "PCM", &set, CLOCKS));
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_mixer_set",
                "name": "PCM",
                "elements": [
                    {
                        "index": 0,
                        "found": {
                            "volume": {"min": 0, "max": 60, "values": [40, 40]},
                            "switch": [true, false],
                        },
                        "set": {
                            "volume": {"min": 0, "max": 60, "values": [50, 50]},
                            "switch": [true, true],
                        },
                    },
                    {
                        "index": 1,
                        "found": {
                            "volume": {"min": 0, "max": 60, "values": [40]},
                            "switch": null,
                        },
                        "set": {
                            "volume": {"min": 0, "max": 60, "values": [60]},
                            "switch": null,
                        },
                    },
                ],
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn a_mixer_not_set_is_a_failure_naming_what_was_found() {
        let error = alsa_mixer::MixerError::Refused {
            name: "PCM".to_owned(),
            why: alsa_mixer::Refusal::Count {
                figures: 1,
                elements: 2,
            },
            found: vec![
                pcm(0, &[40, 40], Some(vec![true, true])),
                pcm(1, &[40], None),
            ],
        };
        let line = one(|l| failed(l, FailReason::Mixer, &error, None, CLOCKS));
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_failed",
                "reason": "mixer",
                "detail": error.to_string(),
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }
}
