//! The turn's record, as event lines: the lines the turn pipeline's own
//! messages lack, and the record's header and outside inputs, which are
//! read back.
//!
//! Functions over the caller's [`Lines`], in the envelope of
//! [`event_lines`]. Each takes a stage's own type or a plain type of this
//! library's, and names no pipeline.
//!
//! Written and read back by [`read`]:
//!
//! - `turn_record_started`: the record's first line, [`Started`]: the
//!   recording it refers to, the capture stream's address apart from its
//!   indices, the clock every `now_ns` reads and its origin, the turn ledger's
//!   tag, how many epochs the pipeline was told before this record's, and
//!   the record's [`Detail`].
//! - `turn_input`: one outside input as it was taken in: `stream_key`,
//!   `epoch_id` and `at_frame` (each `null` before the epoch's first capture
//!   call), `now_ns`, and `input`, an object tagged by `kind`:
//!   `transcript`, `bus_event`, `bus_ended`, `subscribed`, `published`,
//!   `voice` or `time`, carrying every field of the input.
//! - `turn_checkpoint`: a checkpoint's place, [`Checkpoint`]: the header's
//!   fields restated, the checkpoint's number in its run, the file its state
//!   was handed to be written under, `at_frame`, `discontinuities` and
//!   `state_bytes`.
//!
//! Written only:
//!
//! - `transcribe_asked`: a request to transcribe an utterance: its address,
//!   its body as `utterance` states one, `gain`, `rate_hz` and `hint_word`,
//!   the word the wake hints answered for the utterance or `null`; its
//!   phrase is sent as `turn_pipeline_started`'s `transcribe_wake_phrase`
//!   says, and not at all under `none`. No frames.
//! - `subscribe_asked`: a request to subscribe: the hold, every field.
//! - `publish_asked`: a request to publish: the publish and its purpose.
//! - `transcribe_forgo_asked`: a request that an utterance's transcript,
//!   asked and not answered, be forgone: its address.
//! - `turn_utterance_unread`: an utterance not lent, its address and body,
//!   and `why`: `before_floor` or `not_held`.
//! - `turn_unplaced`: a listen request, a turn's or an announcement's, that
//!   opened no window: the owner's key, `turn` or `announcement`.
//! - `barge_cut`, `barge_spared`: what Barge said of a grant or of a run of
//!   speech over a play's owner in progress, by [`barge`]: `by` `wake`, with
//!   the grant's `word` and `source`, or `by` `speech`, with the ear's
//!   `channel` and `route` and no `word` or `source`.
//! - `barge_mark_set`, `barge_mark_refused`: what Barge said of a reply's
//!   `<barge/>` mark, by [`barge_mark`].
//! - `cut_asked`: a request that everything held to be said of an owner go.
//! - What the turn ledger says, one line for each of its messages, `turn_nudge`
//!   to `turn_reply_dropped`, by [`ledger`].
//! - What the announcements stage says, one line for each of its messages,
//!   `announcement_taken` to `announcement_forgone`, by [`announcements`].
//! - What the volume state says of a mark, `turn_volume_set`,
//!   `turn_volume_refused` or `turn_volume_stale`, by [`volume`]; the gain
//!   resolved for a thing
//!   asked to be said, `turn_gain`, by [`gain`].
//! - The level measured of an utterance, `turn_level`, by [`level`]; the
//!   room's level as last heard when an announcement came up to be said,
//!   `announcement_level`, by [`announcement_level`].
//! - What the transcript requests say, one line for each of their messages,
//!   `transcript_ask` to `transcript_ready`, by [`requests`].
//!
//! A line that names a play's owner names it by `turn`, a turn's token, or
//! by `announcement`, an announcement's number, and never both:
//! `barge_cut`, `barge_spared`, `barge_mark_set`, `barge_mark_refused`,
//! `cut_asked`, `turn_gain`, and `turn_input` of
//! kind `voice`. A turn's lines are what they were before an announcement
//! could own a play, so an older record reads as it did.
//!
//! Written beside the record, on the lines of the process that keeps it:
//!
//! - `turn_record_pruned`: a file of the record deleted to keep its budget,
//!   its name and length.
//! - `turn_checkpoint_written`, `turn_checkpoint_pruned`: a checkpoint file
//!   written whole, or deleted to keep the checkpoints' budget, its name and
//!   length; `turn_checkpoint_failed`: a checkpoint not written, its name and
//!   why.
//! - `turn_pipeline_started`: the live pipeline's configuration,
//!   [`PipelineStarted`]: every figure its process was given, by key, with
//!   the token file's path and never the token, and the own-playback tail
//!   the pipeline was built with.
//! - `assistant_stopping`: the process stops its capture because it can no
//!   longer answer anyone, and why, [`Stopping`].
//! - `assistant_not_started`: the process ends before its session, why
//!   ([`NotStarted`]), the refusal's text and the exit status.
//! - `assistant_panicked`: a thread of the process panicked: its name, the
//!   place and the message, each `null` where not known.
//!
//! **What the record holds.** Transcripts, the brain's deliveries and its
//! replies, and the utterance bodies published, whole.
//!
//! **Clocks.** An address is of the stream it names, in its epoch: the
//! capture's clock. A `turn_input`'s `at_frame` orders it against blocks and
//! losses only; which side of a break it was taken on is its line's place
//! among the record's discontinuity lines, so a reader keeps the lines'
//! order. A `turn_checkpoint`'s `at_frame` is of the capture's clock in the
//! epoch its restated header names, and its `discontinuities` counts those
//! lines before it. `now_ns` and `now_origin_mono_us` are readings of the host's
//! `CLOCK_MONOTONIC` in the boot the header names; nothing compares one
//! with a frame index. `rate_hz` and `nominal_rate_hz` are the nominal rate
//! of the capture's clock. A delivery's `published_unix_ms` and
//! `released_unix_ms` are the bus server's wall clock and its
//! `received_unix_ms` the host's, in milliseconds since the Unix epoch, each
//! written as the run read it so that a replay computes the ages the run did;
//! the last two are required on reading. `earlier_epochs` is a count, on no
//! clock. The envelope's `ts_ms` is the writer's wall clock, a diagnostic
//! stamp and no part of the record's content.

use std::io::Write;
use std::num::NonZeroU64;
use std::time::Duration;

use announcements::{By, How, Owner};
use brain_codec::{Ambient, Level, LevelAdmission, LevelSource, TurnRef, VolumeState};
use brain_lines::{EndFields, ReplyFields, VolumeMarkFields};
use brain_link::Purpose;
use brenn_stage::{Address, Addressed, ClockId, EpochId, Span, StreamKey};
use bus::{CallFailure, End, Event, Hold, Publish, Subscribed};
use event_lines::{AddressLine, Lines};
use reply_volume::{AutoStatus, Refusal, Resolution};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use transcript::{Failure, Transcript};
use turn_ledger::{Answer, DropReason, Notice, Voice, What};
use utterance_capture::{Ear, Utterance};
use wake_lines::{DirectionLine, ProvenanceName, UtteranceFields};

use wire::{
    EventWire, HeardWire, OutcomeWire, PurposeWire, ResumeWire, SubscribedWire, UrgencyWire,
    VoiceWire,
};

#[cfg(test)]
mod tests;
mod wire;

/// The kind a turn record's files are named under, in `line_series`' terms.
pub const RECORD_KIND: &str = "turn";

/// The record's first line's event.
pub const STARTED_EVENT: &str = "turn_record_started";

/// An outside input's event.
pub const INPUT_EVENT: &str = "turn_input";

/// A checkpoint's event.
pub const CHECKPOINT_EVENT: &str = "turn_checkpoint";

/// The clock every `now_ns` of a record reads, as its header names it.
pub const NOW_CLOCK: &str = "CLOCK_MONOTONIC";

/// Which of the pipeline's messages a record holds.
///
/// **Clocks.** On no clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Detail {
    /// Every message but the front end's observations and references, the
    /// wake scores and the speech probabilities, which a replay regenerates
    /// from the audio.
    Decisions,
    /// Every message.
    Everything,
}

/// A record's header: what `turn_record_started` states.
///
/// **Clocks.** `stream_key`, `clock_id`, `nominal_rate_hz`, `epoch_id` and
/// `epoch_first_seen_wall_us` are the capture stream's address apart from its
/// indices, as its recording's header states them: every frame index of the
/// record is of that clock in that epoch. `now_origin_mono_us` is the
/// reading of [`NOW_CLOCK`], in microseconds, in the boot `host_boot_id`
/// names, at which every `now_ns` of the record is zero. `epoch_first_seen_wall_us`
/// is a wall clock's reading, which tells two epochs apart should their
/// identities collide. `earlier_epochs` is a count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Started {
    /// The recording the record refers to: 32 lowercase hex digits.
    pub record_id: String,
    pub stream_key: StreamKey,
    pub clock_id: ClockId,
    pub nominal_rate_hz: u32,
    pub epoch_id: EpochId,
    pub epoch_first_seen_wall_us: u64,
    /// The kernel's boot identity, 8-4-4-4-12 lowercase hex digits.
    pub host_boot_id: String,
    pub now_origin_mono_us: u64,
    /// The turn ledger's tag for the run: a turn token of at most
    /// [`turn_ledger::MOST_TAG_BYTES`] bytes.
    pub turn_tag: String,
    /// How many epochs the pipeline whose messages the record holds was told
    /// before this record's; zero for its first epoch's record.
    pub earlier_epochs: u64,
    pub detail: Detail,
}

/// A checkpoint's place in a record: what `turn_checkpoint` states. The line
/// is written before the file its state was handed to be written under is
/// known to exist; a reader finds a checkpoint that cannot be used by that
/// file's absence or its length.
///
/// **Clocks.** `at_frame` is an index of the capture's clock in the epoch
/// `started` names: the index the capture stream stood at when the state was
/// saved, which is the first frame of the capture call handed next.
/// `discontinuities` is the number of `front_end_discontinuity` lines before
/// this line in the record, a count on no clock. The pair is the
/// checkpoint's place in the terms a replay places an outside input in, and
/// every line after this one in the record was said by the pipeline at or
/// after that place. `seq` and `state_bytes` are counts on no clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    /// The record's header, restated: a record whose first file is gone
    /// states its recording, stream, clock, epoch, boot, origin, tag,
    /// earlier epochs and detail here.
    pub started: Started,
    /// The checkpoint's number in its run, from 0.
    pub seq: u32,
    /// The file its state was handed to be written under.
    pub file: String,
    pub at_frame: u64,
    pub discontinuities: u64,
    /// The length of the saved state, in bytes.
    pub state_bytes: u64,
}

/// Where an outside input was taken in: the plain form of the turn
/// pipeline's stamp.
///
/// **Clocks.** `at` is of the capture's clock in its epoch: the empty span at
/// the index the stream goes on from, `None` before the epoch's first capture
/// call. Only its start is written. `now` is the reading of the host's clock
/// the input was handed with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    pub at: Option<Address>,
    pub now: Duration,
}

/// An outside input, owned: the plain form of the turn pipeline's input.
///
/// **Clocks.** An utterance's address is of the capture's clock; nothing else
/// here is on a frame clock.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Transcript {
        utterance: Address,
        heard: Result<Transcript, Failure>,
    },
    BusEvent(Event),
    BusEnded(End),
    Subscribed {
        channel: String,
        answer: Result<Subscribed, CallFailure>,
    },
    Published {
        purpose: Purpose,
        outcome: Result<(), CallFailure>,
    },
    /// What became of something `owner` asked to be said.
    Voice {
        owner: Owner,
        voice: Voice,
    },
    Time,
}

/// Why an utterance was not lent: the plain form of the turn pipeline's
/// reason.
///
/// **Clocks.** Each compares the utterance's span with what was held of its
/// stream's clock in the epoch it was said in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Unread {
    BeforeFloor,
    NotHeld,
}

#[derive(Serialize)]
struct StartedOut<'a> {
    record_id: &'a str,
    stream_key: u32,
    clock_id: u32,
    nominal_rate_hz: u32,
    #[serde(serialize_with = "event_lines::epoch_id")]
    epoch_id: EpochId,
    epoch_first_seen_wall_us: u64,
    host_boot_id: &'a str,
    now_clock: &'static str,
    now_origin_mono_us: u64,
    turn_tag: &'a str,
    earlier_epochs: u64,
    detail: Detail,
}

#[derive(Serialize)]
struct CheckpointOut<'a> {
    #[serde(flatten)]
    started: StartedOut<'a>,
    seq: u32,
    file: &'a str,
    at_frame: u64,
    discontinuities: u64,
    state_bytes: u64,
}

/// A `turn_checkpoint` line: the header's fields, as [`StartedIn`] reads
/// them, and the checkpoint's own. Listed whole, since a struct that refuses
/// unknown fields cannot take another's flattened.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckpointIn {
    #[serde(rename = "ts_ms")]
    _ts_ms: IgnoredAny,
    #[serde(rename = "event")]
    _event: IgnoredAny,
    record_id: String,
    stream_key: u32,
    clock_id: u32,
    nominal_rate_hz: u32,
    epoch_id: String,
    epoch_first_seen_wall_us: u64,
    host_boot_id: String,
    now_clock: String,
    now_origin_mono_us: u64,
    turn_tag: String,
    earlier_epochs: u64,
    detail: Detail,
    seq: u32,
    file: String,
    at_frame: u64,
    discontinuities: u64,
    state_bytes: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartedIn {
    #[serde(rename = "ts_ms")]
    _ts_ms: IgnoredAny,
    #[serde(rename = "event")]
    _event: IgnoredAny,
    record_id: String,
    stream_key: u32,
    clock_id: u32,
    nominal_rate_hz: u32,
    epoch_id: String,
    epoch_first_seen_wall_us: u64,
    host_boot_id: String,
    now_clock: String,
    now_origin_mono_us: u64,
    turn_tag: String,
    earlier_epochs: u64,
    detail: Detail,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum InputWire {
    Transcript {
        stream_key: u32,
        epoch_id: String,
        start_frame: u64,
        end_frame: u64,
        heard: HeardWire,
    },
    BusEvent {
        event: EventWire,
    },
    BusEnded {
        end: EndFields,
    },
    Subscribed {
        channel: String,
        answer: SubscribedWire,
    },
    Published {
        purpose: PurposeWire,
        outcome: OutcomeWire,
    },
    /// Exactly one of `turn` and `announcement` is written; a key that is
    /// absent reads as `None`, so a voice line written before an
    /// announcement could own a play reads as it did.
    Voice {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        announcement: Option<u64>,
        voice: VoiceWire,
    },
    Time,
}

/// A play's owner on a line, flattened into it: `turn`, a turn's token, or
/// `announcement`, an announcement's number.
#[derive(Serialize)]
#[serde(untagged)]
enum OwnerLine<'a> {
    Turn { turn: &'a TurnRef },
    Announcement { announcement: u64 },
}

impl<'a> OwnerLine<'a> {
    fn of(owner: &'a Owner) -> Self {
        match owner {
            Owner::Turn(turn) => OwnerLine::Turn { turn },
            Owner::Announcement(id) => OwnerLine::Announcement {
                announcement: id.get(),
            },
        }
    }
}

#[derive(Serialize)]
struct OwnedLine<'a> {
    #[serde(flatten)]
    owner: OwnerLine<'a>,
}

#[derive(Serialize)]
struct InputOut {
    stream_key: Option<u32>,
    epoch_id: Option<String>,
    at_frame: Option<u64>,
    now_ns: u128,
    input: InputWire,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputIn {
    #[serde(rename = "ts_ms")]
    _ts_ms: IgnoredAny,
    #[serde(rename = "event")]
    _event: IgnoredAny,
    #[serde(deserialize_with = "wire::required")]
    stream_key: Option<u32>,
    #[serde(deserialize_with = "wire::required")]
    epoch_id: Option<String>,
    #[serde(deserialize_with = "wire::required")]
    at_frame: Option<u64>,
    now_ns: u128,
    input: InputWire,
}

/// An event line's envelope, as far as telling events apart needs.
#[derive(Deserialize)]
struct EnvelopeIn {
    #[serde(rename = "ts_ms")]
    _ts_ms: u64,
    event: String,
}

/// An utterance's address and body, as the `utterance` line states them.
fn utterance_fields(utterance: &Addressed<Utterance>) -> UtteranceFields<'_> {
    UtteranceFields::of(AddressLine::of(&utterance.address), &utterance.body)
}

#[derive(Serialize)]
struct TranscribeLine<'r> {
    #[serde(flatten)]
    utterance: UtteranceFields<'r>,
    gain: f64,
    rate_hz: u32,
    hint_word: Option<&'r str>,
}

#[derive(Serialize)]
struct HoldLine<'a> {
    channel: &'a str,
    push_depth: u64,
    retain_depth: u64,
    resume: ResumeWire,
}

#[derive(Serialize)]
struct PublishLine<'a> {
    channel: &'a str,
    text: &'a str,
    urgency: UrgencyWire,
    #[serde(flatten)]
    purpose: PurposeWire,
}

#[derive(Serialize)]
struct UnreadLine<'r> {
    #[serde(flatten)]
    utterance: UtteranceFields<'r>,
    why: Unread,
}

/// Why a header was not written: a value [`read`] would refuse.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a turn_record_started header with {0}")]
pub struct InvalidStarted(pub String);

/// The fault [`read`] finds in a header's `record_id`, `host_boot_id` or
/// `turn_tag`, if any.
fn header_fault(record_id: &str, host_boot_id: &str, turn_tag: &str) -> Result<(), String> {
    if !frame_log::is_record_id(record_id) {
        return Err(format!(
            "record_id {record_id:?}, which is not 32 lowercase hex digits"
        ));
    }
    if !audio_input::is_boot_id(host_boot_id) {
        return Err(format!(
            "host_boot_id {host_boot_id:?}, which is not a boot identity"
        ));
    }
    if !turn_ledger::is_tag(turn_tag) {
        return Err(format!(
            "turn_tag {turn_tag:?}, which is not a turn ledger's tag: a turn token of at most {} \
             bytes",
            turn_ledger::MOST_TAG_BYTES
        ));
    }
    Ok(())
}

/// `turn_record_started`: the record's header, its first line. A header
/// whose `record_id`, `host_boot_id` or `turn_tag` [`read`] would refuse is
/// refused, and nothing is written.
pub fn started<W: Write>(lines: &mut Lines<W>, s: &Started) -> Result<(), InvalidStarted> {
    header_fault(&s.record_id, &s.host_boot_id, &s.turn_tag).map_err(InvalidStarted)?;
    lines.emit(STARTED_EVENT, &started_out(s));
    Ok(())
}

fn started_out(s: &Started) -> StartedOut<'_> {
    let Started {
        record_id,
        stream_key,
        clock_id,
        nominal_rate_hz,
        epoch_id,
        epoch_first_seen_wall_us,
        host_boot_id,
        now_origin_mono_us,
        turn_tag,
        earlier_epochs,
        detail,
    } = s;
    StartedOut {
        record_id,
        stream_key: stream_key.0,
        clock_id: clock_id.0,
        nominal_rate_hz: *nominal_rate_hz,
        epoch_id: *epoch_id,
        epoch_first_seen_wall_us: *epoch_first_seen_wall_us,
        host_boot_id,
        now_clock: NOW_CLOCK,
        now_origin_mono_us: *now_origin_mono_us,
        turn_tag,
        earlier_epochs: *earlier_epochs,
        detail: *detail,
    }
}

/// `turn_checkpoint`: a checkpoint's place in the record, its header's
/// fields flat beside its own. A checkpoint whose header [`started`] would
/// refuse is refused, and nothing is written.
pub fn checkpoint<W: Write>(lines: &mut Lines<W>, c: &Checkpoint) -> Result<(), InvalidStarted> {
    let s = &c.started;
    header_fault(&s.record_id, &s.host_boot_id, &s.turn_tag).map_err(InvalidStarted)?;
    lines.emit(
        CHECKPOINT_EVENT,
        &CheckpointOut {
            started: started_out(s),
            seq: c.seq,
            file: &c.file,
            at_frame: c.at_frame,
            discontinuities: c.discontinuities,
            state_bytes: c.state_bytes,
        },
    );
    Ok(())
}

/// `turn_input`: one outside input, where it was taken in.
pub fn input<W: Write>(lines: &mut Lines<W>, placed: &Placed, input: &Input) {
    let input = match input {
        Input::Transcript { utterance, heard } => InputWire::Transcript {
            stream_key: utterance.stream.0,
            epoch_id: event_lines::epoch_text(utterance.epoch),
            start_frame: utterance.span.start(),
            end_frame: utterance.span.end(),
            heard: heard.into(),
        },
        Input::BusEvent(event) => InputWire::BusEvent {
            event: event.into(),
        },
        Input::BusEnded(end) => InputWire::BusEnded { end: end.into() },
        Input::Subscribed { channel, answer } => InputWire::Subscribed {
            channel: channel.clone(),
            answer: answer.into(),
        },
        Input::Published { purpose, outcome } => InputWire::Published {
            purpose: purpose.into(),
            outcome: outcome.into(),
        },
        Input::Voice { owner, voice } => {
            let (turn, announcement) = match owner {
                Owner::Turn(turn) => (Some(turn.as_str().to_owned()), None),
                Owner::Announcement(id) => (None, Some(id.get())),
            };
            InputWire::Voice {
                turn,
                announcement,
                voice: (*voice).into(),
            }
        }
        Input::Time => InputWire::Time,
    };
    lines.emit(
        INPUT_EVENT,
        &InputOut {
            stream_key: placed.at.map(|a| a.stream.0),
            epoch_id: placed.at.map(|a| event_lines::epoch_text(a.epoch)),
            at_frame: placed.at.map(|a| a.span.start()),
            now_ns: placed.now.as_nanos(),
            input,
        },
    );
}

/// `transcribe_asked`: a request to transcribe `utterance`, whose frames
/// were converted at `gain`, of a clock at nominal rate `rate_hz`, with
/// `hint_word`, the word the wake hints answered for it, or `None`. The
/// word's phrase is sent as `turn_pipeline_started`'s
/// `transcribe_wake_phrase` says, and not at all under `none`. The phrase's
/// text is not written: the started line states each word's.
pub fn transcribe_asked<W: Write>(
    lines: &mut Lines<W>,
    utterance: &Addressed<Utterance>,
    gain: f64,
    rate_hz: u32,
    hint_word: Option<&str>,
) {
    lines.emit(
        "transcribe_asked",
        &TranscribeLine {
            utterance: utterance_fields(utterance),
            gain,
            rate_hz,
            hint_word,
        },
    );
}

/// `subscribe_asked`: a request to subscribe under `hold`.
pub fn subscribe_asked<W: Write>(lines: &mut Lines<W>, hold: &Hold) {
    let Hold {
        channel,
        push_depth,
        retain_depth,
        resume,
    } = hold;
    lines.emit(
        "subscribe_asked",
        &HoldLine {
            channel,
            push_depth: *push_depth,
            retain_depth: *retain_depth,
            resume: (*resume).into(),
        },
    );
}

/// `publish_asked`: a request to publish `publish`, for `purpose`.
pub fn publish_asked<W: Write>(lines: &mut Lines<W>, publish: &Publish, purpose: &Purpose) {
    let Publish {
        channel,
        text,
        urgency,
    } = publish;
    lines.emit(
        "publish_asked",
        &PublishLine {
            channel,
            text,
            urgency: (*urgency).into(),
            purpose: purpose.into(),
        },
    );
}

/// `turn_utterance_unread`: an utterance not lent, and why.
pub fn utterance_unread<W: Write>(
    lines: &mut Lines<W>,
    utterance: &Addressed<Utterance>,
    why: Unread,
) {
    lines.emit(
        "turn_utterance_unread",
        &UnreadLine {
            utterance: utterance_fields(utterance),
            why,
        },
    );
}

/// `transcribe_forgo_asked`: a request that the transcript of the utterance
/// at `utterance`, asked and not answered, be forgone. Its fields are the
/// address's.
///
/// **Clocks.** The address is of the capture's clock in the epoch it names.
pub fn forgo_asked<W: Write>(lines: &mut Lines<W>, utterance: &Address) {
    lines.emit("transcribe_forgo_asked", &AddressLine::of(utterance));
}

/// What the transcript requests said, as its line:
///
/// - `transcript_ask`, `transcript_in_hand`, `transcript_ready`: the
///   utterance's address and body.
/// - `transcript_forgone`, `transcript_unanswered`, `transcript_stale`,
///   `transcript_dropped`: the request's address.
///
/// **Clocks.** An address is of the capture's clock in the epoch it names.
pub fn requests<W: Write>(lines: &mut Lines<W>, said: &transcript_requests::Said) {
    use transcript_requests::Said;
    match said {
        Said::Ask(utterance) => lines.emit("transcript_ask", &utterance_fields(utterance)),
        Said::Forgo(address) => lines.emit("transcript_forgone", &AddressLine::of(address)),
        Said::Unanswered(address) => lines.emit("transcript_unanswered", &AddressLine::of(address)),
        Said::Stale(address) => lines.emit("transcript_stale", &AddressLine::of(address)),
        Said::InHand(utterance) => lines.emit("transcript_in_hand", &utterance_fields(utterance)),
        Said::Dropped(address) => lines.emit("transcript_dropped", &AddressLine::of(address)),
        Said::Ready(utterance) => lines.emit("transcript_ready", &utterance_fields(utterance)),
    }
}

/// `turn_unplaced`: a listen request of `owner`'s, a turn's or an
/// announcement's, opened no window. The line carries the owner's key,
/// `turn` or `announcement`.
pub fn unplaced<W: Write>(lines: &mut Lines<W>, owner: &Owner) {
    lines.emit(
        "turn_unplaced",
        &OwnedLine {
            owner: OwnerLine::of(owner),
        },
    );
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum SparedName {
    SaysWord,
    Nobody,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum BargeBy {
    Wake,
    Speech,
}

#[derive(Serialize)]
struct BargeLine<'a> {
    #[serde(flatten)]
    owner: OwnerLine<'a>,
    by: BargeBy,
    #[serde(skip_serializing_if = "Option::is_none")]
    word: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    channel: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route: Option<&'a str>,
    #[serde(flatten)]
    at: AddressLine,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<SparedName>,
}

/// What Barge said over an owner's speech in progress, as its line:
/// `barge_cut` or `barge_spared`, with the owner (`turn` or `announcement`),
/// `by`, and for a sparing `reason`, `says_word` or `nobody`. A grant's
/// (`by` `wake`) is under the grant's address and carries the granted
/// `word` and its `source`; a run of speech's (`by` `speech`) is under the
/// run's address and carries the ear's `channel` and `route`.
pub fn barge<W: Write>(lines: &mut Lines<W>, said: &Addressed<barge::Said<'_, Owner, Ear>>) {
    let (event, owner, by, reason) = match &said.body {
        barge::Said::Cut { owner, by } => ("barge_cut", owner, by, None),
        barge::Said::Spared { owner, by, why } => (
            "barge_spared",
            owner,
            by,
            Some(match why {
                barge::Spared::SaysWord => SparedName::SaysWord,
                barge::Spared::Nobody => SparedName::Nobody,
            }),
        ),
    };
    let (by, word, source, channel, route) = match by {
        barge::By::Wake(grant) => (
            BargeBy::Wake,
            Some(grant.request.body.claim.word),
            Some(grant.source.0),
            None,
            None,
        ),
        barge::By::Speech(ear) => (
            BargeBy::Speech,
            None,
            None,
            Some(ear.channel),
            Some(ear.route.as_str()),
        ),
    };
    lines.emit(
        event,
        &BargeLine {
            owner: OwnerLine::of(owner),
            by,
            word,
            source,
            channel,
            route,
            at: AddressLine::of(&said.address),
            reason,
        },
    );
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum MarkRefusalName {
    Deaf,
}

#[derive(Serialize)]
struct BargeMarkLine<'a> {
    #[serde(flatten)]
    owner: OwnerLine<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    speech: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    asked: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    why: Option<MarkRefusalName>,
}

/// What Barge said of a reply's `<barge/>` mark, as its line:
/// `barge_mark_set` with the owner (`turn` or `announcement`) and `speech`,
/// the reply's value from now (`off` or `cut`); or `barge_mark_refused` with
/// the owner, `asked`, the value the mark asked, and `why`, `deaf`. On no
/// clock.
pub fn barge_mark<W: Write>(lines: &mut Lines<W>, said: &barge::Marked<Owner>) {
    let (event, line) = match said {
        barge::Marked::Set { owner, speech } => (
            "barge_mark_set",
            BargeMarkLine {
                owner: OwnerLine::of(owner),
                speech: Some(speech.name()),
                asked: None,
                why: None,
            },
        ),
        barge::Marked::Refused { owner, asked, why } => (
            "barge_mark_refused",
            BargeMarkLine {
                owner: OwnerLine::of(owner),
                speech: None,
                asked: Some(asked.name()),
                why: Some(match why {
                    barge::Refusal::Deaf => MarkRefusalName::Deaf,
                }),
            },
        ),
    };
    lines.emit(event, &line);
}

/// `cut_asked`: a request that everything held to be said of `owner` go,
/// with the owner, `turn` or `announcement`.
pub fn cut_asked<W: Write>(lines: &mut Lines<W>, owner: &Owner) {
    lines.emit(
        "cut_asked",
        &OwnedLine {
            owner: OwnerLine::of(owner),
        },
    );
}

#[derive(Serialize)]
struct VolumeSetLine<'a> {
    asked: VolumeMarkFields,
    state: &'a VolumeState,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum RefusalName {
    NonFinite,
    MinAboveMax,
}

#[derive(Serialize)]
struct VolumeRefusedLine {
    asked: VolumeMarkFields,
    why: RefusalName,
}

#[derive(Serialize)]
struct VolumeStaleLine {
    asked: VolumeMarkFields,
    stamp_unix_ms: i64,
}

/// What the volume state said of a mark, as its line:
///
/// - `turn_volume_set`: `asked`, the mark's attributes (`db`, `hold_db`,
///   `auto`, `k_ambient`, `ambient_ref_dbfs`, `auto_min_db`, `auto_max_db`,
///   each `null` where not given), and `state`, the state after it, as an
///   utterance body's `volume` object.
/// - `turn_volume_refused`: `asked`, and `why`: `non_finite` or
///   `min_above_max`.
/// - `turn_volume_stale`: `asked`, and `stamp_unix_ms`, the mark's stamp: at
///   least one of its standing attributes was left out because a message of
///   a later stamp had set it.
///
/// Clocks: `stamp_unix_ms` is the bus server's wall clock in milliseconds
/// since the Unix epoch, as the volume state took it; nothing else is on a
/// clock.
pub fn volume<W: Write>(lines: &mut Lines<W>, said: &reply_volume::Said) {
    match said {
        reply_volume::Said::Set { asked, state } => lines.emit(
            "turn_volume_set",
            &VolumeSetLine {
                asked: VolumeMarkFields::of(asked),
                state,
            },
        ),
        reply_volume::Said::Refused { asked, why } => lines.emit(
            "turn_volume_refused",
            &VolumeRefusedLine {
                asked: VolumeMarkFields::of(asked),
                why: match why {
                    Refusal::NonFinite => RefusalName::NonFinite,
                    Refusal::MinAboveMax => RefusalName::MinAboveMax,
                },
            },
        ),
        reply_volume::Said::Stale {
            asked,
            stamp_unix_ms,
        } => lines.emit(
            "turn_volume_stale",
            &VolumeStaleLine {
                asked: VolumeMarkFields::of(asked),
                stamp_unix_ms: *stamp_unix_ms,
            },
        ),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum AutoName {
    Applied,
    Off,
    NoLevel,
    Stale,
    SourceRejected,
    Overridden,
}

#[derive(Serialize)]
struct GainLine<'a> {
    #[serde(flatten)]
    owner: OwnerLine<'a>,
    said: u32,
    held_db: f32,
    auto_db: f32,
    auto: AutoName,
    ambient_weight: Option<f32>,
    override_db: Option<f32>,
    applied_db: f32,
}

/// `turn_gain`: the gain resolved for one thing `owner` asked to be said, the
/// one its `turn_say` or `announcement_say` just before states: the owner
/// (`turn` or `announcement`), `said`, which thing the owner asked,
/// `held_db`, `auto_db`, `auto` (`applied`, `off`, `no_level`, `stale`,
/// `source_rejected` or `overridden`), `ambient_weight` and `override_db`
/// (each `null` where there is none), and `applied_db`. On no clock.
pub fn gain<W: Write>(lines: &mut Lines<W>, owner: &Owner, said: u32, gain: &Resolution) {
    lines.emit(
        "turn_gain",
        &GainLine {
            owner: OwnerLine::of(owner),
            said,
            held_db: gain.held_db,
            auto_db: gain.auto_db,
            auto: match gain.auto {
                AutoStatus::Applied => AutoName::Applied,
                AutoStatus::Off => AutoName::Off,
                AutoStatus::NoLevel => AutoName::NoLevel,
                AutoStatus::Stale => AutoName::Stale,
                AutoStatus::SourceRejected => AutoName::SourceRejected,
                AutoStatus::Overridden => AutoName::Overridden,
            },
            ambient_weight: gain.ambient_weight,
            override_db: gain.override_db,
            applied_db: gain.applied_db(),
        },
    );
}

/// The room's part of a level line: `ambient`, `source` and the survey's
/// counts, under the same keys in every line that carries a level.
#[derive(Serialize)]
struct RoomLine<'a> {
    ambient: Option<&'a Ambient>,
    source: LevelSource,
    held: u16,
    playing: u16,
    addressed: u16,
    dead: u16,
}

impl<'a> RoomLine<'a> {
    fn of(level: &'a Level) -> Self {
        RoomLine {
            ambient: level.ambient.as_ref(),
            source: level.source,
            held: level.room.held,
            playing: level.room.playing,
            addressed: level.room.addressed,
            dead: level.room.dead,
        }
    }
}

#[derive(Serialize)]
struct LevelLine<'a> {
    #[serde(flatten)]
    at: AddressLine,
    speech_dbfs: Option<f32>,
    #[serde(flatten)]
    room: RoomLine<'a>,
}

/// `turn_level`: the level measured of `utterance`, under its address:
/// `speech_dbfs` (`null` where none was measured), `ambient`, an object of
/// `dbfs`, `blocks`, `age_ms` and `carried`, or `null` where the room was
/// never heard, `source` (`raw_mic` or `beam`), and the survey's counts of
/// the readings before the speech, `held`, then those set aside as
/// `playing`, `addressed` and `dead`. Its address is of the capture's clock
/// in its epoch; `age_ms` counts that clock's frames at its nominal rate,
/// grown by the host's clock where `carried`.
pub fn level<W: Write>(lines: &mut Lines<W>, utterance: &Address, level: &Level) {
    lines.emit(
        "turn_level",
        &LevelLine {
            at: AddressLine::of(utterance),
            speech_dbfs: level.speech_dbfs,
            room: RoomLine::of(level),
        },
    );
}

#[derive(Serialize)]
struct AnnouncementLevelLine<'a> {
    announcement: u64,
    #[serde(flatten)]
    room: RoomLine<'a>,
}

/// `announcement_level`: the room's level as last heard when `announcement`
/// came up to be said: `announcement`, its number; `ambient`, an object of
/// `dbfs`, `blocks`, `age_ms` and `carried`, or `null` where the room was
/// never heard; `source` (`raw_mic` or `beam`); and the survey's counts of
/// the readings the room was read from, `held`, then those set aside as
/// `playing`, `addressed` and `dead`. It has no `speech_dbfs`: an
/// announcement answers no speech. On no frame of its own: `age_ms` counts
/// the capture clock's frames at its nominal rate back from the last reading
/// the room stage took, grown by the host's clock where `carried`.
pub fn announcement_level<W: Write>(
    lines: &mut Lines<W>,
    announcement: announcements::Id,
    level: &Level,
) {
    lines.emit(
        "announcement_level",
        &AnnouncementLevelLine {
            announcement: announcement.get(),
            room: RoomLine::of(level),
        },
    );
}

/// What `turn_pipeline_started` states: a live turn pipeline's whole
/// configuration as its process was given it, the figures the run adds, and
/// the least retention the pipeline was built to take. Plain values, as the
/// settings' readers read them.
///
/// What each field holds: `stream_key`, `clock_id` and `nominal_rate_hz`,
/// the captured stream's key, its clock's identity and that clock's nominal
/// rate; `turn_tag`, `pod`, `longest_block` and `least_retain_frames`, what
/// the run adds; `front_end_queue_blocks`, `relay.queue_blocks`. Every other
/// field holds one setting: a key of `[front_end]` or `[turn]` under its own
/// name; a key of `[wake]`, `[gate]`, `[[route]]`, `[bus]`, `[speech]`,
/// `[volume]`, `[turn_record]` or `[alerts]` under its section's name and its
/// own, as `wake_mic` holds `wake.mic`, but `[speech]`'s notices, which are
/// `notice_unsent`, `notice_unanswered`, `notice_unfinished`,
/// `notice_untranscribed` and `notice_untranscribed_clip`, each `null` when
/// not stated; every `[[word]]` in `words` and every `[[route]]` in
/// `routes`, in the order stated, each table's keys under their own names
/// ([`StartedWord`], [`StartedRoute`]); `[deciding]`'s keys as
/// `wake_saying_frames` and `wake_source`; `[listening]`'s as `listen_` and
/// the key; `[transcription]`'s as `transcribe_` and the key,
/// `transcribe_language` `null` when not stated, and
/// `transcribe_hint_window_frames`, a figure no key states: the wake hints'
/// window the pipeline derived;
/// `own_playback.mode` as `own_playback`, and `[own_playback]`'s other keys
/// under its section's name and their own. `own_playback_tail_frames` is a
/// fixed figure of the mode.
///
/// **Clocks.** `stream_key`, `clock_id` and `nominal_rate_hz` are the
/// captured stream's, on whose clock every field named `_frames` counts,
/// `longest_block` and `least_retain_frames` among them; `array_spacing_frames`
/// is in frames of that clock at its nominal rate. The fields named `_ms`
/// and `_s` are durations on the host's monotonic clock. Gains, thresholds,
/// floors, names and `front_end_queue_blocks`, a count of blocks, are on no
/// clock.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PipelineStarted<'a> {
    pub stream_key: u32,
    pub clock_id: u32,
    pub nominal_rate_hz: u32,
    pub turn_tag: &'a str,
    pub pod: &'a str,
    pub longest_block: u64,
    pub least_retain_frames: u64,
    /// The relay's queue in front of the pipeline, in blocks.
    pub front_end_queue_blocks: u64,
    pub cancelled_stream_key: u32,
    pub beams_stream_key: u32,
    pub canceller_partitions: u64,
    pub canceller_drift: f32,
    pub array_mics: u64,
    pub array_spacing_frames: f32,
    pub beam_angles_deg: &'a [f32],
    pub retain_frames: u64,
    pub reference_block_frames: u64,
    pub reference_floor: f32,
    pub words: &'a [StartedWord<'a>],
    pub wake_gain_db: f64,
    pub wake_mic: u64,
    pub wake_saying_frames: u64,
    pub wake_source: u32,
    pub listen_gain_db: f64,
    pub listen_wake_tail_frames: u64,
    pub listen_command_wait_frames: u64,
    pub listen_end_silence_frames: u64,
    pub transcribe_url: &'a str,
    pub transcribe_model: &'a str,
    pub transcribe_language: Option<&'a str>,
    pub transcribe_wake_phrase: &'a str,
    pub transcribe_hint_window_frames: u64,
    pub gate_no_speech_max: f32,
    pub gate_avg_logprob_min: Option<f32>,
    pub room: &'a str,
    pub response_wait_ms: u64,
    pub continuation_wait_s: u64,
    pub quiet_frames: u64,
    pub audible_wait_ms: u64,
    pub interruption_wait_s: u64,
    pub listen_wait_frames: u64,
    /// The mode's name, as `own_playback::Mode::name` writes it.
    pub own_playback: &'a str,
    /// The tail after the device's own playback in frames, a fixed
    /// figure of the mode and no setting's.
    pub own_playback_tail_frames: u64,
    /// `off` or `cut`, as `brain_codec::BargeSpeech::name` writes it.
    pub own_playback_speech: &'a str,
    pub own_playback_speech_threshold: f32,
    pub own_playback_speech_sustain_frames: u64,
    pub routes: &'a [StartedRoute<'a>],
    pub bus_url: &'a str,
    /// The file's path; the token is never written.
    pub bus_token_file: &'a str,
    pub bus_ident: &'a str,
    pub bus_first_attach_ms: u64,
    pub bus_ca_file: Option<&'a str>,
    pub speech_url: &'a str,
    pub speech_model: &'a str,
    pub speech_voice: &'a str,
    pub volume_db: f32,
    pub volume_min_db: f32,
    pub volume_max_db: f32,
    pub volume_auto: bool,
    /// `raw_mic` or `any`.
    pub volume_auto_source: LevelAdmission,
    pub volume_k_ambient: f32,
    pub volume_ambient_ref_dbfs: f32,
    pub volume_auto_min_db: f32,
    pub volume_auto_max_db: f32,
    pub volume_room_mic: u64,
    pub notice_unsent: Option<&'a str>,
    pub notice_unanswered: Option<&'a str>,
    pub notice_unfinished: Option<&'a str>,
    pub notice_untranscribed: Option<&'a str>,
    /// The clip's path.
    pub notice_untranscribed_clip: Option<&'a str>,
    pub turn_record_detail: Detail,
    pub turn_record_budget_bytes: u64,
    pub turn_record_file_bytes: u64,
    /// Frames of the captured stream's clock between two checkpoints.
    pub turn_record_checkpoint_every_frames: u64,
    pub turn_record_checkpoint_budget_bytes: u64,
    pub alerts_repeat_after_ms: u64,
}

/// One `[[word]]` as `turn_pipeline_started` states it: every key under its
/// own name, `route` and `channel` each `null` where the word's meaning
/// takes none, and `model_sha256` beside `model`. A threshold, a floor, a
/// name, a path and a digest are on no clock.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StartedWord<'a> {
    pub name: &'a str,
    /// The path of the word's head, as stated.
    pub model: &'a str,
    /// The SHA-256 of the head's file as the run read it, 64 lowercase hex
    /// digits.
    pub model_sha256: &'a str,
    pub threshold: f32,
    /// `command` or `address`.
    pub meaning: &'a str,
    pub route: Option<&'a str>,
    pub channel: Option<&'a str>,
    pub level_floor_db: Option<f64>,
    pub phrase: &'a str,
}

/// One `[[route]]` as `turn_pipeline_started` states it: every key under its
/// own name, each optional channel `null` where not stated. On no clock.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StartedRoute<'a> {
    pub name: &'a str,
    pub utterances: &'a str,
    pub replies: &'a str,
    pub wake: Option<&'a str>,
    pub contract: Option<&'a str>,
    pub announcements: Option<&'a str>,
}

/// `turn_pipeline_started`: `s`, every field, as given.
pub fn pipeline_started<W: Write>(lines: &mut Lines<W>, s: &PipelineStarted<'_>) {
    lines.emit("turn_pipeline_started", s);
}

/// `turn_record_pruned`: `file`, a file of a turn record that held `bytes`,
/// is gone, deleted to keep the record's budget or found already gone when
/// it came to be deleted.
pub fn record_pruned<W: Write>(lines: &mut Lines<W>, file: &str, bytes: u64) {
    lines.emit("turn_record_pruned", &PrunedLine { file, bytes });
}

#[derive(Serialize)]
struct PrunedLine<'a> {
    file: &'a str,
    bytes: u64,
}

/// `turn_checkpoint_written`: the checkpoint file `file` was written whole,
/// `bytes` long.
pub fn checkpoint_written<W: Write>(lines: &mut Lines<W>, file: &str, bytes: u64) {
    lines.emit("turn_checkpoint_written", &PrunedLine { file, bytes });
}

/// `turn_checkpoint_pruned`: the checkpoint file `file`, which held `bytes`,
/// is gone, deleted to keep the checkpoints' budget or found already gone
/// when it came to be deleted.
pub fn checkpoint_pruned<W: Write>(lines: &mut Lines<W>, file: &str, bytes: u64) {
    lines.emit("turn_checkpoint_pruned", &PrunedLine { file, bytes });
}

/// `turn_checkpoint_failed`: the checkpoint that was to be `file` was not
/// written, and why.
pub fn checkpoint_failed<W: Write>(lines: &mut Lines<W>, file: &str, detail: &str) {
    lines.emit("turn_checkpoint_failed", &FailedLine { file, detail });
}

#[derive(Serialize)]
struct FailedLine<'a> {
    file: &'a str,
    detail: &'a str,
}

/// Why a process that keeps a turn record stops its capture of its own
/// accord.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stopping {
    /// The bus attachment is over for good.
    BusEnded,
    /// A thread of the process panicked.
    ThreadPanicked,
}

/// `assistant_stopping`: the process stops its capture for `reason`. On no
/// clock; the capture's own end, written after it, states the position.
pub fn assistant_stopping<W: Write>(lines: &mut Lines<W>, reason: Stopping) {
    lines.emit("assistant_stopping", &StoppingLine { reason });
}

#[derive(Serialize)]
struct StoppingLine {
    reason: Stopping,
}

/// Why a process that keeps a turn record did not start its session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NotStarted {
    /// A command line, a statement or a configuration refused.
    Usage,
    /// A word's head not read, or refused.
    Head,
    /// The scorers' graphs would not load.
    Models,
    /// The bus's files refused, or no attachment within the first wait.
    Bus,
    /// A stop signal during the wait for the bus.
    Stopped,
}

/// `assistant_not_started`: the process ends before its session, for
/// `reason`, with exit status `status`; `detail` is the refusal's text. On
/// no clock: nothing was opened.
pub fn assistant_not_started<W: Write>(
    lines: &mut Lines<W>,
    reason: NotStarted,
    detail: &str,
    status: u8,
) {
    lines.emit(
        "assistant_not_started",
        &NotStartedLine {
            reason,
            detail,
            status,
        },
    );
}

#[derive(Serialize)]
struct NotStartedLine<'a> {
    reason: NotStarted,
    detail: &'a str,
    status: u8,
}

/// `assistant_panicked`: a thread of the process panicked: its name, the
/// place in the source as `file:line:column`, and the panic's message, each
/// `null` where it is not known. On no clock.
pub fn assistant_panicked<W: Write>(
    lines: &mut Lines<W>,
    thread: Option<&str>,
    location: Option<&str>,
    message: Option<&str>,
) {
    lines.emit(
        "assistant_panicked",
        &PanickedLine {
            thread,
            location,
            message,
        },
    );
}

#[derive(Serialize)]
struct PanickedLine<'a> {
    thread: Option<&'a str>,
    location: Option<&'a str>,
    message: Option<&'a str>,
}

#[derive(Serialize)]
struct RouteLine<'a> {
    route: &'a str,
}

#[derive(Serialize)]
struct DispatchLine<'a> {
    route: &'a str,
    body: serde_json::Value,
}

#[derive(Serialize)]
struct CommandLine<'a> {
    word: &'a str,
    body: serde_json::Value,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum NoticeName {
    Untranscribed,
    Unsent,
    Unanswered,
    Unfinished,
}

#[derive(Serialize)]
#[serde(tag = "what", rename_all = "snake_case")]
enum WhatLine<'a> {
    Text { text: &'a str },
    Notice { notice: NoticeName },
}

#[derive(Serialize)]
struct TurnLine<'a> {
    turn: &'a TurnRef,
}

#[derive(Serialize)]
struct SayLine<'a> {
    turn: &'a TurnRef,
    said: u32,
    #[serde(flatten)]
    what: WhatLine<'a>,
    interruptible: bool,
    db: Option<f32>,
}

#[derive(Serialize)]
struct ListenLine<'a> {
    turn: &'a TurnRef,
    stream_key: u32,
    channel: usize,
    direction: DirectionLine,
    route: &'a str,
    after: Option<AddressLine>,
}

#[derive(Serialize)]
struct TurnStartedLine<'a> {
    turn: &'a TurnRef,
    turn_route: &'a str,
    #[serde(flatten)]
    utterance: UtteranceFields<'a>,
    provenance: ProvenanceName,
}

#[derive(Serialize)]
struct SegmentLine<'a> {
    turn: &'a TurnRef,
    index: u32,
    assumed: bool,
    #[serde(flatten)]
    reply: ReplyFields<'a>,
}

#[derive(Serialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
enum AnswerLine {
    Final { listen: bool },
    Capped,
    Untranscribed,
    Unsent,
    Unanswered { waited_ns: u128 },
    Unfinished { waited_ns: u128 },
    Interrupted,
}

#[derive(Serialize)]
struct AnsweredLine<'a> {
    turn: &'a TurnRef,
    #[serde(flatten)]
    answer: AnswerLine,
}

#[derive(Serialize)]
struct HorizonLine<'a> {
    turn: &'a TurnRef,
    #[serde(flatten)]
    audible: AddressLine,
}

#[derive(Serialize)]
struct EndedLine<'a> {
    turn: &'a TurnRef,
    superseded_by: Option<&'a TurnRef>,
    asked: u32,
    played: u32,
}

#[derive(Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
enum DropLine<'a> {
    NoTurn,
    Route,
    Names {
        named: &'a TurnRef,
        open: &'a TurnRef,
    },
}

#[derive(Serialize)]
struct DroppedLine<'a> {
    route: &'a str,
    #[serde(flatten)]
    reply: ReplyFields<'a>,
    #[serde(flatten)]
    reason: DropLine<'a>,
}

/// What the turn ledger said, as its line. Every field of every message is
/// written; a reply whole with its marks, as `brenn_reply` states one, and a
/// dispatch's body as the object it publishes.
///
/// - `turn_nudge`: `route`.
/// - `turn_command`: `word`, and `body`, the command body published.
/// - `turn_dispatch`: `route`, and `body`, the utterance body published.
/// - `turn_say`: `turn`, `said`, the count of things the turn has asked,
///   `what` as `text` with `text` or `notice` with `notice` (`untranscribed`,
///   `unsent`, `unanswered` or `unfinished`), `interruptible`, and `db`, the gain the
///   reply asked for this speech alone, or `null`.
/// - `turn_cut`, `turn_interrupted`, `turn_reply_over`: `turn`.
/// - `turn_interruption`: `route`, and `body`, the interruption body
///   published.
/// - `turn_listen`: `turn`, the stream's `stream_key`, `channel`,
///   `direction`, `route`, and `after`, the audible span's address as an
///   object, or `null`.
/// - `turn_started`: `turn`, `turn_route`, the utterance's address and body,
///   and `provenance`, `wake`, `listen` or `barge`.
/// - `turn_segment`: `turn`, `index`, `assumed`, and the reply.
/// - `turn_answered`: `turn`, and `answer`: `final` with `listen`, `capped`,
///   `untranscribed`, `unsent`, `interrupted`, or `unanswered` or `unfinished` with
///   `waited_ns`.
/// - `turn_horizon`: `turn`, and the audible span's address.
/// - `turn_ended`: `turn`, `superseded_by` or `null`, `asked` and `played`.
/// - `turn_reply_dropped`: `route`, the reply, and `reason`: `no_turn`,
///   `route`, or `names` with `named` and `open`.
///
/// **Clocks.** An utterance's address is the capture's clock's; `after` and
/// an audible span are the reference stream's, each in the epoch it names.
/// `waited_ns` is a duration on the clock of the ledger's `now`, in whole
/// nanoseconds. A token, a route, a count and a text are on no clock.
pub fn ledger<W: Write>(lines: &mut Lines<W>, said: &turn_ledger::Said) {
    use turn_ledger::Said;
    match said {
        Said::Nudge { route } => lines.emit("turn_nudge", &RouteLine { route }),
        Said::Command { body } => lines.emit(
            "turn_command",
            &CommandLine {
                word: &body.word,
                body: serde_json::from_str(&body.render()).expect("a command body renders as JSON"),
            },
        ),
        Said::Dispatch { route, body } => lines.emit(
            "turn_dispatch",
            &DispatchLine {
                route,
                body: serde_json::from_str(&body.render())
                    .expect("an utterance body renders as JSON"),
            },
        ),
        Said::Say {
            turn,
            said,
            what,
            interruptible,
            db,
            level: _,
        } => lines.emit(
            "turn_say",
            &SayLine {
                turn,
                said: *said,
                what: match what {
                    What::Text(text) => WhatLine::Text { text },
                    What::Notice(notice) => WhatLine::Notice {
                        notice: match notice {
                            Notice::Untranscribed => NoticeName::Untranscribed,
                            Notice::Unsent => NoticeName::Unsent,
                            Notice::Unanswered => NoticeName::Unanswered,
                            Notice::Unfinished => NoticeName::Unfinished,
                        },
                    },
                },
                interruptible: *interruptible,
                db: *db,
            },
        ),
        Said::Listen {
            turn,
            stream,
            channel,
            direction,
            route,
            after,
        } => lines.emit(
            "turn_listen",
            &ListenLine {
                turn,
                stream_key: stream.0,
                channel: *channel,
                direction: DirectionLine::from(*direction),
                route,
                after: after.as_ref().map(AddressLine::of),
            },
        ),
        Said::Started {
            turn,
            route,
            utterance,
            provenance,
        } => lines.emit(
            "turn_started",
            &TurnStartedLine {
                turn,
                turn_route: route,
                utterance: utterance_fields(utterance),
                provenance: (*provenance).into(),
            },
        ),
        Said::Segment {
            turn,
            index,
            assumed,
            reply,
        } => lines.emit(
            "turn_segment",
            &SegmentLine {
                turn,
                index: *index,
                assumed: *assumed,
                reply: ReplyFields::of(reply),
            },
        ),
        Said::Answered { turn, answer } => lines.emit(
            "turn_answered",
            &AnsweredLine {
                turn,
                answer: match *answer {
                    Answer::Final { listen } => AnswerLine::Final { listen },
                    Answer::Capped => AnswerLine::Capped,
                    Answer::Untranscribed => AnswerLine::Untranscribed,
                    Answer::Unsent => AnswerLine::Unsent,
                    Answer::Unanswered { waited } => AnswerLine::Unanswered {
                        waited_ns: waited.as_nanos(),
                    },
                    Answer::Unfinished { waited } => AnswerLine::Unfinished {
                        waited_ns: waited.as_nanos(),
                    },
                    Answer::Interrupted => AnswerLine::Interrupted,
                },
            },
        ),
        Said::Horizon { turn, audible } => lines.emit(
            "turn_horizon",
            &HorizonLine {
                turn,
                audible: AddressLine::of(audible),
            },
        ),
        Said::Ended {
            turn,
            superseded_by,
            asked,
            played,
        } => lines.emit(
            "turn_ended",
            &EndedLine {
                turn,
                superseded_by: superseded_by.as_ref(),
                asked: *asked,
                played: *played,
            },
        ),
        Said::Cut { turn } => lines.emit("turn_cut", &TurnLine { turn }),
        Said::Interrupted { turn } => lines.emit("turn_interrupted", &TurnLine { turn }),
        Said::ReplyOver { turn } => lines.emit("turn_reply_over", &TurnLine { turn }),
        Said::Interruption { route, body } => lines.emit(
            "turn_interruption",
            &DispatchLine {
                route,
                body: serde_json::from_str(&body.render())
                    .expect("an interruption body renders as JSON"),
            },
        ),
        Said::Dropped {
            route,
            reply,
            reason,
        } => lines.emit(
            "turn_reply_dropped",
            &DroppedLine {
                route,
                reply: ReplyFields::of(reply),
                reason: match reason {
                    DropReason::NoTurn => DropLine::NoTurn,
                    DropReason::Route => DropLine::Route,
                    DropReason::Names { named, open } => DropLine::Names { named, open },
                },
            },
        ),
    }
}

#[derive(Serialize)]
struct AnnouncementLine {
    announcement: u64,
}

#[derive(Serialize)]
struct AnnouncementTakenLine<'a> {
    announcement: u64,
    route: &'a str,
    #[serde(flatten)]
    reply: ReplyFields<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum AnnouncementDropName {
    Backlogged,
}

#[derive(Serialize)]
struct AnnouncementDroppedLine<'a> {
    route: &'a str,
    message_id: &'a str,
    #[serde(flatten)]
    reply: ReplyFields<'a>,
    reason: AnnouncementDropName,
}

#[derive(Serialize)]
struct AnnouncementExpiredLine<'a> {
    announcement: u64,
    route: &'a str,
    message_id: &'a str,
    #[serde(flatten)]
    reply: ReplyFields<'a>,
}

#[derive(Serialize)]
struct AnnouncementBeganLine {
    announcement: u64,
}

#[derive(Serialize)]
struct AnnouncementSayLine<'a> {
    announcement: u64,
    text: &'a str,
    db: Option<f32>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ByName {
    Wake,
    Turn,
}

#[derive(Serialize)]
struct AnnouncementInterruptedLine {
    announcement: u64,
    by: ByName,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum HowName {
    Played,
    Cut,
    Lost,
    Silent,
    Expired,
}

#[derive(Serialize)]
struct AnnouncementEndedLine {
    announcement: u64,
    how: HowName,
}

#[derive(Serialize)]
struct AnnouncementListenLine<'a> {
    announcement: u64,
    route: &'a str,
    stream_key: u32,
    channel: usize,
    direction: DirectionLine,
    after: Option<AddressLine>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ForgoneName {
    Nowhere,
    Engaged,
}

#[derive(Serialize)]
struct AnnouncementForgoneLine {
    announcement: u64,
    why: ForgoneName,
}

/// What the announcements stage said, as its line. `announcement` is an
/// announcement's number, counted from 1 in the order the stage took them.
///
/// - `announcement_taken`: `announcement`, `route`, and the body whole with
///   its marks, as `brenn_reply` states one.
/// - `announcement_dropped`: `route`, the bus's `message_id` of the message
///   it came in, the body, and `reason`: `backlogged`.
/// - `announcement_expired`: `announcement`, `route`, the bus's `message_id`
///   and the body: it waited past its lifetime and was never said.
/// - `announcement_began`: `announcement`.
/// - `announcement_say`: `announcement`, `text`, and `db`, the gain the body
///   asked for this speech alone, or `null`.
/// - `announcement_cut`: `announcement`.
/// - `announcement_interrupted`: `announcement`, and `by`: `wake` or `turn`.
/// - `announcement_ended`: `announcement`, and `how`: `played`, `cut`,
///   `lost`, `silent` or `expired`.
/// - `announcement_listen`: `announcement`, `route`, the place's
///   `stream_key`, `channel` and `direction`, and `after`, the audible span's
///   address as an object, or `null`.
/// - `announcement_forgone`: `announcement`, and `why`: `nowhere` or
///   `engaged`.
///
/// Clocks: `after` is an index span of the playback reference's clock under
/// its own stream and epoch; everything else is on no clock: a number, a
/// route, a text, a mark and a place.
pub fn announcements<W: Write>(lines: &mut Lines<W>, said: &announcements::Said) {
    use announcements::{DropReason, Forgone, Said};
    match said {
        Said::Taken {
            announcement,
            route,
            reply,
        } => lines.emit(
            "announcement_taken",
            &AnnouncementTakenLine {
                announcement: announcement.get(),
                route,
                reply: ReplyFields::of(reply),
            },
        ),
        Said::Dropped {
            route,
            reply,
            origin,
            reason,
            ..
        } => lines.emit(
            "announcement_dropped",
            &AnnouncementDroppedLine {
                route,
                message_id: &origin.message_id,
                reply: ReplyFields::of(reply),
                reason: match reason {
                    DropReason::Backlogged => AnnouncementDropName::Backlogged,
                },
            },
        ),
        Said::Expired {
            announcement,
            route,
            reply,
            origin,
            ..
        } => lines.emit(
            "announcement_expired",
            &AnnouncementExpiredLine {
                announcement: announcement.get(),
                route,
                message_id: &origin.message_id,
                reply: ReplyFields::of(reply),
            },
        ),
        Said::Began { announcement } => lines.emit(
            "announcement_began",
            &AnnouncementBeganLine {
                announcement: announcement.get(),
            },
        ),
        Said::Say {
            announcement,
            text,
            db,
        } => lines.emit(
            "announcement_say",
            &AnnouncementSayLine {
                announcement: announcement.get(),
                text,
                db: *db,
            },
        ),
        Said::Cut { announcement } => lines.emit(
            "announcement_cut",
            &AnnouncementLine {
                announcement: announcement.get(),
            },
        ),
        Said::Interrupted { announcement, by } => lines.emit(
            "announcement_interrupted",
            &AnnouncementInterruptedLine {
                announcement: announcement.get(),
                by: match by {
                    By::Wake => ByName::Wake,
                    By::Turn => ByName::Turn,
                },
            },
        ),
        Said::Ended { announcement, how } => lines.emit(
            "announcement_ended",
            &AnnouncementEndedLine {
                announcement: announcement.get(),
                how: match how {
                    How::Played => HowName::Played,
                    How::Cut => HowName::Cut,
                    How::Lost => HowName::Lost,
                    How::Silent => HowName::Silent,
                    How::Expired => HowName::Expired,
                },
            },
        ),
        Said::Listen {
            announcement,
            route,
            place,
            after,
        } => lines.emit(
            "announcement_listen",
            &AnnouncementListenLine {
                announcement: announcement.get(),
                route,
                stream_key: place.stream.0,
                channel: place.channel,
                direction: DirectionLine::from(place.direction),
                after: after.as_ref().map(AddressLine::of),
            },
        ),
        Said::Forgone { announcement, why } => lines.emit(
            "announcement_forgone",
            &AnnouncementForgoneLine {
                announcement: announcement.get(),
                why: match why {
                    Forgone::Nowhere => ForgoneName::Nowhere,
                    Forgone::Engaged => ForgoneName::Engaged,
                },
            },
        ),
    }
}

/// One line of a record, read.
#[derive(Clone, Debug, PartialEq)]
pub enum Read {
    /// A `turn_record_started`.
    Started(Started),
    /// A `turn_input`.
    Input(Placed, Input),
    /// A `turn_checkpoint`.
    Checkpoint(Checkpoint),
    /// A line of any other event: its name, and nothing of its body.
    Message(String),
}

/// Why [`read`] refused a line.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// Not JSON, or no `ts_ms` and `event`.
    #[error("not an event line: {0}")]
    NotEvent(serde_json::Error),
    /// A field absent, of the wrong type, or unknown, an unknown `kind`
    /// included.
    #[error("a {event} line whose fields do not parse: {error}")]
    Fields {
        event: &'static str,
        error: serde_json::Error,
    },
    /// Fields that parse and hold no value.
    #[error("a {event} line with {why}")]
    Invalid { event: &'static str, why: String },
}

/// One line of a record, as [`started`], [`input`] and [`checkpoint`] wrote
/// it, or another event's line by its name.
pub fn read(line: &str) -> Result<Read, ReadError> {
    let envelope: EnvelopeIn = serde_json::from_str(line).map_err(ReadError::NotEvent)?;
    match envelope.event.as_str() {
        STARTED_EVENT => read_started(line).map(Read::Started),
        INPUT_EVENT => read_input(line).map(|(placed, input)| Read::Input(placed, input)),
        CHECKPOINT_EVENT => read_checkpoint(line).map(Read::Checkpoint),
        _ => Ok(Read::Message(envelope.event)),
    }
}

fn read_started(line: &str) -> Result<Started, ReadError> {
    let s: StartedIn = serde_json::from_str(line).map_err(|error| ReadError::Fields {
        event: STARTED_EVENT,
        error,
    })?;
    header_of(s).map_err(|why| ReadError::Invalid {
        event: STARTED_EVENT,
        why,
    })
}

fn read_checkpoint(line: &str) -> Result<Checkpoint, ReadError> {
    let c: CheckpointIn = serde_json::from_str(line).map_err(|error| ReadError::Fields {
        event: CHECKPOINT_EVENT,
        error,
    })?;
    let started = header_of(StartedIn {
        _ts_ms: c._ts_ms,
        _event: c._event,
        record_id: c.record_id,
        stream_key: c.stream_key,
        clock_id: c.clock_id,
        nominal_rate_hz: c.nominal_rate_hz,
        epoch_id: c.epoch_id,
        epoch_first_seen_wall_us: c.epoch_first_seen_wall_us,
        host_boot_id: c.host_boot_id,
        now_clock: c.now_clock,
        now_origin_mono_us: c.now_origin_mono_us,
        turn_tag: c.turn_tag,
        earlier_epochs: c.earlier_epochs,
        detail: c.detail,
    })
    .map_err(|why| ReadError::Invalid {
        event: CHECKPOINT_EVENT,
        why,
    })?;
    Ok(Checkpoint {
        started,
        seq: c.seq,
        file: c.file,
        at_frame: c.at_frame,
        discontinuities: c.discontinuities,
        state_bytes: c.state_bytes,
    })
}

/// The header `s` states, or the fault that makes it none.
fn header_of(s: StartedIn) -> Result<Started, String> {
    header_fault(&s.record_id, &s.host_boot_id, &s.turn_tag)?;
    if s.now_clock != NOW_CLOCK {
        return Err(format!(
            "now_clock {:?}, which is not {NOW_CLOCK}",
            s.now_clock
        ));
    }
    Ok(Started {
        record_id: s.record_id,
        stream_key: StreamKey(s.stream_key),
        clock_id: ClockId(s.clock_id),
        nominal_rate_hz: s.nominal_rate_hz,
        epoch_id: epoch_of(&s.epoch_id)?,
        epoch_first_seen_wall_us: s.epoch_first_seen_wall_us,
        host_boot_id: s.host_boot_id,
        now_origin_mono_us: s.now_origin_mono_us,
        turn_tag: s.turn_tag,
        earlier_epochs: s.earlier_epochs,
        detail: s.detail,
    })
}

fn read_input(line: &str) -> Result<(Placed, Input), ReadError> {
    let invalid = |why| ReadError::Invalid {
        event: INPUT_EVENT,
        why,
    };
    let i: InputIn = serde_json::from_str(line).map_err(|error| ReadError::Fields {
        event: INPUT_EVENT,
        error,
    })?;
    let at = match (i.stream_key, i.epoch_id, i.at_frame) {
        (None, None, None) => None,
        (Some(stream), Some(epoch), Some(frame)) => Some(Address {
            stream: StreamKey(stream),
            epoch: epoch_of(&epoch).map_err(invalid)?,
            span: Span::new(frame, frame).expect("an empty span is a span"),
        }),
        _ => {
            return Err(invalid(
                "some of stream_key, epoch_id and at_frame null and some not".to_owned(),
            ));
        }
    };
    let now = duration_of(i.now_ns)
        .ok_or_else(|| invalid(format!("now_ns {}, past the longest reading", i.now_ns)))?;
    let input = match i.input {
        InputWire::Transcript {
            stream_key,
            epoch_id,
            start_frame,
            end_frame,
            heard,
        } => Input::Transcript {
            utterance: Address {
                stream: StreamKey(stream_key),
                epoch: epoch_of(&epoch_id).map_err(invalid)?,
                span: Span::new(start_frame, end_frame).ok_or_else(|| {
                    invalid(format!(
                        "an utterance ending at {end_frame}, before its start {start_frame}"
                    ))
                })?,
            },
            heard: heard.try_into().map_err(invalid)?,
        },
        InputWire::BusEvent { event } => Input::BusEvent(event.into()),
        InputWire::BusEnded { end } => Input::BusEnded(end.into()),
        InputWire::Subscribed { channel, answer } => Input::Subscribed {
            channel,
            answer: answer.into(),
        },
        InputWire::Published { purpose, outcome } => Input::Published {
            purpose: purpose.try_into().map_err(invalid)?,
            outcome: outcome.into(),
        },
        InputWire::Voice {
            turn,
            announcement,
            voice,
        } => Input::Voice {
            owner: match (turn, announcement) {
                (Some(turn), None) => Owner::Turn(wire::turn_ref(turn).map_err(invalid)?),
                (None, Some(number)) => Owner::Announcement(announcements::Id::new(
                    NonZeroU64::new(number)
                        .ok_or_else(|| invalid("announcement 0, which is not one".to_owned()))?,
                )),
                (None, None) => {
                    return Err(invalid(
                        "a voice naming neither turn nor announcement".to_owned(),
                    ));
                }
                (Some(_), Some(_)) => {
                    return Err(invalid(
                        "a voice naming both a turn and an announcement".to_owned(),
                    ));
                }
            },
            voice: voice.into(),
        },
        InputWire::Time => Input::Time,
    };
    Ok((Placed { at, now }, input))
}

fn epoch_of(text: &str) -> Result<EpochId, String> {
    event_lines::parse_epoch_id(text)
        .ok_or_else(|| format!("epoch_id {text:?}, which is not 16 lowercase hex digits"))
}

/// `ns` nanoseconds, or `None` past the longest `Duration`.
fn duration_of(ns: u128) -> Option<Duration> {
    let secs = u64::try_from(ns / 1_000_000_000).ok()?;
    Some(Duration::new(secs, (ns % 1_000_000_000) as u32))
}
