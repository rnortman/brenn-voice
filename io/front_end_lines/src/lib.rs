//! What a capturing process's front end did, as event lines.
//!
//! Functions over the caller's [`Lines`], in the envelope of [`event_lines`].
//! Which writer each line goes to is the caller's: each function takes the
//! `Lines` it is given. [`open_lines_out`] opens the file a process names
//! for them, as every process opens it.
//!
//! - `front_end_started`: the front end's configuration, once, after the
//!   capture started.
//! - `front_end_reference`: the playback reference's level over one block,
//!   and whether it is above the configured floor.
//! - `front_end_observation`: one of the canceller's observations, one
//!   microphone's block.
//! - `front_end_depth`: one microphone's cancellation over an interval.
//! - `front_end_discontinuity`: a discontinuity stated to the stages, and
//!   what each flushed when told.
//! - `front_end_time`: the time the front end spent over an interval.
//! - `front_end_dropped`: blocks dropped before the front end over a
//!   stretch of the capture, by cause.
//! - `front_end_failed`: the front end failed; the capture goes on.
//! - `front_end_stopped`: the front end's end and its counts.
//!
//! **Clocks.** Every line about frames carries the full address: the stream
//! key, the epoch (`epoch_id`, 16 hex digits) and the span, as `start_frame`
//! and `end_frame` or as `at_frame` and a count, in frames of that stream's
//! clock in that epoch. A flushed span is printed `[start, end]`, start
//! included and end not, of the stream its key names. `spent_us` and
//! `max_spent_us` are microseconds of the host's monotonic clock, on no
//! stream's clock. A mean square, and `front_end_started`'s reference
//! `floor`, are at the reference samples' scale and on no clock. `front_end_failed`'s `at_frame` is the capture's position
//! when the failure was seen, an index of the capture's clock, and not the
//! frame that failed. `front_end_dropped`'s `since_frame` and `at_frame` are
//! the capture's positions likewise, bounding the stretch whose blocks it
//! counts. An `f32` is printed in its shortest form that reads
//! back to the same value.

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write;

use audio_input::{DropCause, LossCause};
use brenn_acoustics::activity::Block;
use brenn_acoustics::array::LineArray;
use brenn_acoustics::kalman_echo::{KalmanConfig, Observation};
use brenn_stage::{Addressed, ClockSpec, EpochId, Span, StreamKey, Timing};
use event_lines::{AddressLine, Lines};
use front_end_figures::{IntervalDepth, IntervalSpend};
use serde::{Serialize, Serializer};

/// How much the front end's lines say, as `front_end_started`'s `lines`
/// states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Detail {
    /// Figures over intervals and discontinuities.
    Summary,
    /// As `Summary`, and a `front_end_observation` per microphone per block
    /// of the canceller's and a `front_end_reference` per block of the
    /// reference's.
    Messages,
}

/// Why frames did not reach the stages, as `front_end_discontinuity`'s
/// `cause` states it: the capture's own name for a capture's loss
/// ([`LossCause::name`]), the drop's name for a block dropped
/// ([`DropCause::name`], each starting `dropped_`), or `epoch_ended`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The capture lost them.
    Capture(LossCause),
    /// The capture delivered the frames and whatever drives the front end
    /// dropped them, for the cause stated.
    Dropped(DropCause),
    /// The capture clock's epoch ended: the frames after it count in another
    /// epoch.
    EpochEnded,
}

impl Cause {
    /// The cause's name on a line.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Capture(cause) => cause.name(),
            Self::Dropped(cause) => cause.name(),
            Self::EpochEnded => "epoch_ended",
        }
    }
}

impl Serialize for Cause {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

/// A discontinuity the stages were told of, as `front_end_discontinuity`
/// states it.
///
/// `frames` is `None` for a break of the capture's clock or the end of its
/// epoch, else the loss's length in frames of that clock. The flushed spans
/// are what the canceller and the beams wrote when told, of the cancelled
/// stream and of the beams, on the capture's clock in the epoch of the
/// line's address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Discontinuity {
    pub cause: Cause,
    pub frames: Option<u64>,
    pub cancelled_flushed: Span,
    pub beams_flushed: Span,
}

/// How the front end ended, as `front_end_stopped`'s `end` states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    /// It was told to stop and did.
    Stopped,
    /// It failed.
    Failed,
    /// It did not end within its bound.
    Stalled,
}

/// The front end's configuration, as `front_end_started` states it.
///
/// `clock` is the capture's clock, on which the three streams are; `epoch` is
/// that clock's epoch. The timings, `reference_block` and `retain_frames` are
/// frames of that clock; `reference_floor` is a mean square of the
/// reference's samples and on no clock; `canceller.drift` is per block of the
/// canceller's, and the array's spacing is in frames of that clock.
#[derive(Debug, Clone, Copy)]
pub struct Started<'a> {
    pub clock: ClockSpec,
    pub epoch: EpochId,
    pub captured: StreamKey,
    pub cancelled: StreamKey,
    pub beams: StreamKey,
    /// The block over which the reference's level is said, in frames.
    pub reference_block: usize,
    /// The mean square above which a block of the reference is active.
    pub reference_floor: f32,
    pub reference_timing: Timing,
    pub canceller: KalmanConfig,
    pub canceller_timing: Timing,
    pub array: LineArray,
    /// One beam per angle, in degrees, in the beams' channel order.
    pub beam_angles_deg: &'a [f32],
    pub beams_timing: Timing,
    /// Each ring's capacity, in frames.
    pub retain_frames: usize,
    /// The queue between the capture and the front end, in blocks; `None`
    /// where no queue stands between them, and the line omits the key.
    pub queue_blocks: Option<usize>,
    pub detail: Detail,
    /// Where the front end's per-frame lines are written.
    pub lines_out: &'a str,
}

/// The blocks dropped before the front end over a stretch of the capture, as
/// `front_end_dropped` states it.
///
/// **Clocks.** `since_frame` and `at_frame` are the capture's positions at
/// the stretch's start and end, frame indices of the capture's clock in the
/// epoch its caller minted; the blocks counted are those the capture
/// delivered between them. `frames` counts frames of that clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dropped {
    pub since_frame: u64,
    pub at_frame: u64,
    /// Blocks dropped because the queue had no free place.
    pub blocks_queue_full: u64,
    /// Blocks dropped while notices of earlier events waited before them.
    pub blocks_catching_up: u64,
    /// The frames of every block dropped.
    pub frames: u64,
}

/// What the front end did by its end, as `front_end_stopped` states it.
/// Counts are of blocks and of frames of the capture's clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stopped<'a> {
    pub blocks_offered: u64,
    /// Blocks dropped because the queue had no free place.
    pub blocks_dropped_queue_full: u64,
    /// Blocks dropped while notices of earlier events waited before them.
    pub blocks_dropped_catching_up: u64,
    /// The frames of every block dropped.
    pub frames_dropped: u64,
    pub end: End,
    /// The failure's text; `None` unless the front end failed.
    pub detail: Option<&'a str>,
}

fn pair<S: Serializer>(span: &Span, s: S) -> Result<S::Ok, S::Error> {
    [span.start(), span.end()].serialize(s)
}

#[derive(Serialize)]
struct Streams {
    captured: u32,
    cancelled: u32,
    beams: u32,
}

#[derive(Serialize)]
struct ReferenceStarted {
    block_frames: usize,
    floor: f32,
    lag_frames: u64,
}

#[derive(Serialize)]
struct CancellerLine {
    mics: usize,
    partitions: usize,
    drift: f32,
    lag_frames: u64,
    context_frames: u64,
}

#[derive(Serialize)]
struct ArrayLine {
    mics: usize,
    spacing_frames: f32,
}

#[derive(Serialize)]
struct BeamsLine<'a> {
    angles_deg: &'a [f32],
    lag_frames: u64,
}

#[derive(Serialize)]
struct StartedLine<'a> {
    clock_id: u32,
    nominal_rate_hz: u32,
    #[serde(serialize_with = "event_lines::epoch_id")]
    epoch_id: EpochId,
    streams: Streams,
    reference: ReferenceStarted,
    canceller: CancellerLine,
    array: ArrayLine,
    beams: BeamsLine<'a>,
    retain_frames: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    queue_blocks: Option<usize>,
    lines: Detail,
    lines_out: &'a str,
}

#[derive(Serialize)]
struct ReferenceLine {
    #[serde(flatten)]
    at: AddressLine,
    mean_square: f32,
    active: bool,
}

#[derive(Serialize)]
struct ObservationLine {
    #[serde(flatten)]
    at: AddressLine,
    mic: usize,
    held: bool,
    mic_power: f32,
    output_power: f32,
}

#[derive(Serialize)]
struct Part {
    blocks: u64,
    mic_power: f64,
    output_power: f64,
    depth_db: Option<f64>,
}

#[derive(Serialize)]
struct DepthLine {
    #[serde(flatten)]
    at: AddressLine,
    mic: usize,
    adapting: Part,
    held: Part,
}

#[derive(Serialize)]
struct DiscontinuityLine {
    stream_key: u32,
    #[serde(serialize_with = "event_lines::epoch_id")]
    epoch_id: EpochId,
    at_frame: u64,
    frames: Option<u64>,
    cause: Cause,
    #[serde(serialize_with = "pair")]
    cancelled_flushed: Span,
    #[serde(serialize_with = "pair")]
    beams_flushed: Span,
}

#[derive(Serialize)]
struct TimeLine {
    stream_key: u32,
    #[serde(serialize_with = "event_lines::epoch_id")]
    epoch_id: EpochId,
    blocks: u64,
    frames: u64,
    spent_us: u64,
    max_spent_us: u64,
    max_spent_frames: u64,
}

#[derive(Serialize)]
struct FailedLine {
    at_frame: u64,
    detail: String,
}

#[derive(Serialize)]
struct DroppedLine {
    since_frame: u64,
    at_frame: u64,
    blocks_queue_full: u64,
    blocks_catching_up: u64,
    frames: u64,
}

#[derive(Serialize)]
struct StoppedLine<'a> {
    blocks_offered: u64,
    blocks_dropped_queue_full: u64,
    blocks_dropped_catching_up: u64,
    frames_dropped: u64,
    end: End,
    detail: Option<&'a str>,
}

/// `front_end_started`: the front end's configuration.
pub fn started<W: Write>(lines: &mut Lines<W>, s: &Started<'_>) {
    lines.emit(
        "front_end_started",
        &StartedLine {
            clock_id: s.clock.id.0,
            nominal_rate_hz: s.clock.nominal_hz.get(),
            epoch_id: s.epoch,
            streams: Streams {
                captured: s.captured.0,
                cancelled: s.cancelled.0,
                beams: s.beams.0,
            },
            reference: ReferenceStarted {
                block_frames: s.reference_block,
                floor: s.reference_floor,
                lag_frames: s.reference_timing.lag,
            },
            canceller: CancellerLine {
                mics: s.canceller.mics,
                partitions: s.canceller.partitions,
                drift: s.canceller.drift,
                lag_frames: s.canceller_timing.lag,
                context_frames: s.canceller_timing.context,
            },
            array: ArrayLine {
                mics: s.array.mics(),
                spacing_frames: s.array.spacing(),
            },
            beams: BeamsLine {
                angles_deg: s.beam_angles_deg,
                lag_frames: s.beams_timing.lag,
            },
            retain_frames: s.retain_frames,
            queue_blocks: s.queue_blocks,
            lines: s.detail,
            lines_out: s.lines_out,
        },
    );
}

/// `front_end_reference`: the playback reference's level over one block,
/// under the block's full address, of the capture's stream: its mean square
/// and whether that is above the floor `front_end_started` states. The
/// line's stream, epoch and span are the envelope's; nothing is re-stamped.
pub fn reference<W: Write>(lines: &mut Lines<W>, reference: &Addressed<Block>) {
    let Addressed { address, body } = reference;
    lines.emit(
        "front_end_reference",
        &ReferenceLine {
            at: AddressLine::of(address),
            mean_square: body.mean_square,
            active: body.active,
        },
    );
}

/// `front_end_observation`: the canceller's observation of one microphone's
/// block, under the block's full address. The line's stream, epoch and span
/// are the envelope's; nothing is re-stamped.
pub fn observation<W: Write>(lines: &mut Lines<W>, observation: &Addressed<Observation>) {
    let Addressed { address, body } = observation;
    lines.emit(
        "front_end_observation",
        &ObservationLine {
            at: AddressLine::of(address),
            mic: body.mic,
            held: body.held,
            mic_power: body.mic_power,
            output_power: body.output_power,
        },
    );
}

/// `front_end_depth`: one microphone's cancellation over the interval its
/// envelope addresses. The line's stream, epoch and span are the envelope's;
/// nothing is re-stamped. `depth_db` is null where there is none.
pub fn depth<W: Write>(lines: &mut Lines<W>, depth: &Addressed<IntervalDepth>) {
    let Addressed { address, body } = depth;
    lines.emit(
        "front_end_depth",
        &DepthLine {
            at: AddressLine::of(address),
            mic: body.mic,
            adapting: Part {
                blocks: body.adapting_blocks,
                mic_power: body.adapting_mic_power,
                output_power: body.adapting_output_power,
                depth_db: body.adapting_depth_db(),
            },
            held: Part {
                blocks: body.held_blocks,
                mic_power: body.held_mic_power,
                output_power: body.held_output_power,
                depth_db: body.held_depth_db(),
            },
        },
    );
}

/// The event of [`discontinuity`]'s line, for a reader that tells it from
/// other lines by name.
pub const DISCONTINUITY_EVENT: &str = "front_end_discontinuity";

/// `front_end_discontinuity`: the stages were told of a discontinuity at its
/// envelope's address: the lost frames, or the empty span at a break's index
/// or at the end of an epoch, in that epoch. The line's stream, epoch and
/// index are the envelope's; nothing is re-stamped.
pub fn discontinuity<W: Write>(lines: &mut Lines<W>, discontinuity: &Addressed<Discontinuity>) {
    let Addressed { address, body } = discontinuity;
    lines.emit(
        DISCONTINUITY_EVENT,
        &DiscontinuityLine {
            stream_key: address.stream.0,
            epoch_id: address.epoch,
            at_frame: address.span.start(),
            frames: body.frames,
            cause: body.cause,
            cancelled_flushed: body.cancelled_flushed,
            beams_flushed: body.beams_flushed,
        },
    );
}

/// `front_end_time`: the time the front end spent on the blocks of `stream`
/// in `epoch` over an interval.
pub fn time<W: Write>(
    lines: &mut Lines<W>,
    stream: StreamKey,
    epoch: EpochId,
    spend: &IntervalSpend,
) {
    lines.emit(
        "front_end_time",
        &TimeLine {
            stream_key: stream.0,
            epoch_id: epoch,
            blocks: spend.blocks,
            frames: spend.frames,
            spent_us: spend.spent_us,
            max_spent_us: spend.max_spent_us,
            max_spent_frames: spend.max_spent_frames,
        },
    );
}

/// `front_end_failed`: the front end failed with `detail`, seen when the
/// capture's position was `at_frame`.
pub fn failed<W: Write>(lines: &mut Lines<W>, at_frame: u64, detail: &dyn fmt::Display) {
    lines.emit(
        "front_end_failed",
        &FailedLine {
            at_frame,
            detail: detail.to_string(),
        },
    );
}

/// The file at `path` that is to take the front end's lines, opened for
/// appending and created if absent, so lines already in it stay. The refusal
/// names the path and the failure.
pub fn open_lines_out(path: &str) -> Result<File, String> {
    OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .map_err(|e| format!("{path} cannot take the front end's lines: {e}"))
}

/// `front_end_dropped`: blocks the capture delivered between two of its
/// positions were dropped before the front end, by cause.
pub fn dropped<W: Write>(lines: &mut Lines<W>, d: &Dropped) {
    lines.emit(
        "front_end_dropped",
        &DroppedLine {
            since_frame: d.since_frame,
            at_frame: d.at_frame,
            blocks_queue_full: d.blocks_queue_full,
            blocks_catching_up: d.blocks_catching_up,
            frames: d.frames,
        },
    );
}

/// `front_end_stopped`: the front end's end and its counts.
pub fn stopped<W: Write>(lines: &mut Lines<W>, s: &Stopped<'_>) {
    lines.emit(
        "front_end_stopped",
        &StoppedLine {
            blocks_offered: s.blocks_offered,
            blocks_dropped_queue_full: s.blocks_dropped_queue_full,
            blocks_dropped_catching_up: s.blocks_dropped_catching_up,
            frames_dropped: s.frames_dropped,
            end: s.end,
            detail: s.detail,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use brenn_stage::{Address, ClockId};
    use serde_json::{Value, json};
    use std::num::NonZeroU32;

    const EPOCH: EpochId = EpochId(0x00ab_cdef_0123_4567);

    fn at<B>(start: u64, end: u64, body: B) -> Addressed<B> {
        Addressed {
            address: Address {
                stream: StreamKey(3),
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

    fn started_with(angles: &[f32], queue_blocks: Option<usize>) -> Started<'_> {
        Started {
            clock: ClockSpec {
                id: ClockId(9),
                nominal_hz: NonZeroU32::new(16_000).unwrap(),
            },
            epoch: EPOCH,
            captured: StreamKey(1),
            cancelled: StreamKey(2),
            beams: StreamKey(3),
            reference_block: 256,
            reference_floor: 1e-6,
            reference_timing: Timing {
                lag: 255,
                context: 0,
            },
            canceller: KalmanConfig {
                mics: 4,
                partitions: 16,
                drift: 0.99999,
            },
            canceller_timing: Timing {
                lag: 255,
                context: 4096,
            },
            array: LineArray::new(4, 1.54).unwrap(),
            beam_angles_deg: angles,
            beams_timing: Timing {
                lag: 19,
                context: 38,
            },
            retain_frames: 16_000,
            queue_blocks,
            detail: Detail::Messages,
            lines_out: "/tmp/front.jsonl",
        }
    }

    #[test]
    fn started_states_the_clock_the_epoch_the_keys_and_the_configuration() {
        let angles = [30.0, 90.0, 150.0];
        let s = started_with(&angles, Some(100));
        assert_eq!(
            one(|l| started(l, &s)),
            json!({
                "event": "front_end_started",
                "clock_id": 9,
                "nominal_rate_hz": 16_000,
                "epoch_id": "00abcdef01234567",
                "streams": { "captured": 1, "cancelled": 2, "beams": 3 },
                "reference": { "block_frames": 256, "floor": 1e-6, "lag_frames": 255 },
                "canceller": {
                    "mics": 4,
                    "partitions": 16,
                    "drift": 0.99999,
                    "lag_frames": 255,
                    "context_frames": 4096,
                },
                "array": { "mics": 4, "spacing_frames": 1.54 },
                "beams": { "angles_deg": [30.0, 90.0, 150.0], "lag_frames": 19 },
                "retain_frames": 16_000,
                "queue_blocks": 100,
                "lines": "messages",
                "lines_out": "/tmp/front.jsonl",
            })
        );
    }

    #[test]
    fn started_without_a_queue_omits_the_key_and_is_otherwise_the_same() {
        let angles = [30.0, 90.0, 150.0];
        let mut with = one(|l| started(l, &started_with(&angles, Some(100))));
        let without = one(|l| started(l, &started_with(&angles, None)));
        assert!(without.get("queue_blocks").is_none(), "{without}");
        with.as_object_mut().unwrap().remove("queue_blocks");
        assert_eq!(without, with);
    }

    /// The line's fields in their order: the address, then the figures.
    #[test]
    fn a_reference_block_carries_its_full_address_its_level_and_its_verdict() {
        for (mean_square, active) in [(0.0, false), (0.25, true)] {
            let body = Block {
                mean_square,
                active,
            };
            let mut lines = Lines::new("test", Vec::new());
            reference(&mut lines, &at(512, 768, body));
            let text = String::from_utf8(lines.into_inner()).unwrap();
            let keys: Vec<&str> = [
                "event",
                "stream_key",
                "epoch_id",
                "start_frame",
                "end_frame",
                "mean_square",
                "active",
            ]
            .into_iter()
            .filter(|k| text.contains(&format!("\"{k}\":")))
            .collect();
            let order: Vec<usize> = keys
                .iter()
                .map(|k| text.find(&format!("\"{k}\":")).unwrap())
                .collect();
            assert_eq!(keys.len(), 7, "{text}");
            assert!(order.windows(2).all(|w| w[0] < w[1]), "{text}");
            assert_eq!(
                one(|l| reference(l, &at(512, 768, body))),
                json!({
                    "event": "front_end_reference",
                    "stream_key": 3,
                    "epoch_id": "00abcdef01234567",
                    "start_frame": 512,
                    "end_frame": 768,
                    "mean_square": mean_square,
                    "active": active,
                })
            );
        }
    }

    #[test]
    fn an_observation_carries_its_full_address() {
        let body = Observation {
            mic: 2,
            held: true,
            mic_power: 0.25,
            output_power: 0.125,
        };
        assert_eq!(
            one(|l| observation(l, &at(512, 768, body))),
            json!({
                "event": "front_end_observation",
                "stream_key": 3,
                "epoch_id": "00abcdef01234567",
                "start_frame": 512,
                "end_frame": 768,
                "mic": 2,
                "held": true,
                "mic_power": 0.25,
                "output_power": 0.125,
            })
        );
    }

    #[test]
    fn a_depth_states_both_parts_and_null_where_there_is_none() {
        let body = IntervalDepth {
            mic: 1,
            adapting_blocks: 4,
            adapting_mic_power: 1.0,
            adapting_output_power: 0.01,
            held_blocks: 0,
            held_mic_power: 0.0,
            held_output_power: 0.0,
        };
        let line = one(|l| depth(l, &at(0, 160_000, body)));
        assert_eq!(
            line,
            json!({
                "event": "front_end_depth",
                "stream_key": 3,
                "epoch_id": "00abcdef01234567",
                "start_frame": 0,
                "end_frame": 160_000,
                "mic": 1,
                "adapting": {
                    "blocks": 4,
                    "mic_power": 1.0,
                    "output_power": 0.01,
                    "depth_db": body.adapting_depth_db().unwrap(),
                },
                "held": {
                    "blocks": 0,
                    "mic_power": 0.0,
                    "output_power": 0.0,
                    "depth_db": null,
                },
            })
        );
    }

    #[test]
    fn a_discontinuity_names_its_cause_its_frames_and_the_flushed_spans() {
        for (cause, name, frames) in [
            (Cause::Capture(LossCause::Overrun), "overrun", Some(320)),
            (Cause::Capture(LossCause::Suspend), "suspend", None),
            (
                Cause::Capture(LossCause::TransferError),
                "transfer_error",
                None,
            ),
            (
                Cause::Dropped(DropCause::QueueFull),
                "dropped_queue_full",
                Some(320),
            ),
            (
                Cause::Dropped(DropCause::CatchingUp),
                "dropped_catching_up",
                Some(320),
            ),
            (
                Cause::Dropped(DropCause::CauseNotRecorded),
                "dropped_cause_not_recorded",
                Some(320),
            ),
            (
                Cause::Dropped(DropCause::ByRecorder),
                "dropped_by_recorder",
                Some(320),
            ),
            (Cause::EpochEnded, "epoch_ended", None),
        ] {
            let end = 6_400 + frames.unwrap_or(0);
            let line = one(|l| {
                discontinuity(
                    l,
                    &at(
                        6_400,
                        end,
                        Discontinuity {
                            cause,
                            frames,
                            cancelled_flushed: Span::new(6_336, 6_400).unwrap(),
                            beams_flushed: Span::new(6_317, 6_400).unwrap(),
                        },
                    ),
                )
            });
            assert_eq!(
                line,
                json!({
                    "event": "front_end_discontinuity",
                    "stream_key": 3,
                    "epoch_id": "00abcdef01234567",
                    "at_frame": 6_400,
                    "frames": frames,
                    "cause": name,
                    "cancelled_flushed": [6_336, 6_400],
                    "beams_flushed": [6_317, 6_400],
                })
            );
        }
    }

    #[test]
    fn a_time_line_carries_the_stream_the_epoch_and_the_figures() {
        let spend = IntervalSpend {
            blocks: 500,
            frames: 160_000,
            spent_us: 1_234_567,
            max_spent_us: 9_000,
            max_spent_frames: 320,
        };
        assert_eq!(
            one(|l| time(l, StreamKey(1), EPOCH, &spend)),
            json!({
                "event": "front_end_time",
                "stream_key": 1,
                "epoch_id": "00abcdef01234567",
                "blocks": 500,
                "frames": 160_000,
                "spent_us": 1_234_567,
                "max_spent_us": 9_000,
                "max_spent_frames": 320,
            })
        );
    }

    #[test]
    fn failed_and_stopped_state_the_end() {
        assert_eq!(
            one(|l| failed(l, 48_000, &"a block at 960 where 640 was expected")),
            json!({
                "event": "front_end_failed",
                "at_frame": 48_000,
                "detail": "a block at 960 where 640 was expected",
            })
        );
        for (end, name, detail) in [
            (End::Stopped, "stopped", None),
            (End::Failed, "failed", Some("broken")),
            (End::Stalled, "stalled", None),
        ] {
            let s = Stopped {
                blocks_offered: 100,
                blocks_dropped_queue_full: 2,
                blocks_dropped_catching_up: 1,
                frames_dropped: 960,
                end,
                detail,
            };
            assert_eq!(
                one(|l| stopped(l, &s)),
                json!({
                    "event": "front_end_stopped",
                    "blocks_offered": 100,
                    "blocks_dropped_queue_full": 2,
                    "blocks_dropped_catching_up": 1,
                    "frames_dropped": 960,
                    "end": name,
                    "detail": detail,
                })
            );
        }
    }

    #[test]
    fn dropped_states_the_stretch_and_the_counts_by_cause() {
        let d = Dropped {
            since_frame: 160_000,
            at_frame: 320_000,
            blocks_queue_full: 3,
            blocks_catching_up: 5,
            frames: 2_560,
        };
        assert_eq!(
            one(|l| dropped(l, &d)),
            json!({
                "event": "front_end_dropped",
                "since_frame": 160_000,
                "at_frame": 320_000,
                "blocks_queue_full": 3,
                "blocks_catching_up": 5,
                "frames": 2_560,
            })
        );
    }

    #[test]
    fn an_f32_printed_reads_back_to_the_same_value() {
        for power in [
            0.1f32,
            1.0 / 3.0,
            f32::MIN_POSITIVE,
            f32::MAX,
            1.1754942e-38,
            0.99999,
            3.4028e-12,
        ] {
            let body = Observation {
                mic: 0,
                held: false,
                mic_power: power,
                output_power: power,
            };
            let line = one(|l| observation(l, &at(0, 256, body)));
            let text = line["mic_power"].to_string();
            let back: f32 = text.parse().unwrap();
            assert_eq!(back.to_bits(), power.to_bits(), "{power} printed {text}");
        }
    }

    #[test]
    fn the_lines_file_is_created_if_absent_and_appended_to() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("front.jsonl");
        let path = path.to_str().unwrap();
        open_lines_out(path).unwrap().write_all(b"one\n").unwrap();
        open_lines_out(path).unwrap().write_all(b"two\n").unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "one\ntwo\n");
    }

    #[test]
    fn a_lines_file_that_will_not_open_is_refused_naming_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("absent").join("front.jsonl");
        let path = path.to_str().unwrap();
        let why = open_lines_out(path).unwrap_err();
        assert!(
            why.starts_with(&format!("{path} cannot take the front end's lines: ")),
            "{why}"
        );
    }
}
