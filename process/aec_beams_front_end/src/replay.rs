//! A recording read back through the front end: the recorded stream handed
//! to the pipeline as the live front end was handed it, and what the replay
//! is and where it stops being the live run's, as event lines.
//!
//! The mapping from a recording's steps to the consumer's inputs:
//!
//! | Step | Handed to the consumer |
//! |---|---|
//! | `Audio` | a block of the recorded stream's spec at its `first_frame` |
//! | `FrontEndDropped` (schema 3) | a drop over its frames of its recorded cause, `dropped_queue_full` or `dropped_catching_up`; the `Audio` after it is not handed |
//! | `FrontEndLoss` (schemas 1 and 2) | a drop over its frames, `dropped_cause_not_recorded`; the `Audio` after it is not handed |
//! | `Loss` of cause `overrun`, `suspend`, `transfer_error` | a gap of that cause, `at_frame` and `samples` as recorded |
//! | `Loss` of cause `writer_backlog` with a count | a drop over its frames, `dropped_by_recorder` |
//! | every other step | nothing |
//!
//! A `writer_backlog` loss with no count, which no recorder writes, and
//! anything the consumer refuses (a block not where the pipeline expects it,
//! a recorded jump) end the replay; neither panics. A join between files is
//! no step and hands nothing.
//!
//! **What a replay cannot reproduce.** A recording holds no mark of a live
//! front end that failed, nor of a relay or recorder that stalled at the
//! stop: a replay of such a run goes on past where the live lines end, and
//! cannot say so. A `writer_backlog` loss is a block the recorder dropped
//! that the live front end may have been handed, and the live consumer was
//! handed one drop per block where the recording states one loss: the
//! replay differs from there on, and says so in a `replay_limit` line.
//! A recording of schema 1 or 2 states that the live front end dropped a
//! block and not why: its replay's discontinuity at each such drop says
//! `dropped_cause_not_recorded` where the live run's said the cause, and is
//! the live run's in every other field. A schema-3 recording's replay states
//! each drop's cause as the live run did.
//!
//! After a missing prefix, the replay starts at the first surviving index
//! and differs from the live run in four ways, none of which converging
//! removes:
//!
//! - Every `front_end_discontinuity` line is the live run's in count, order,
//!   cause, stream, epoch, span and `frames`. Its `cancelled_flushed` and
//!   `beams_flushed` spans may differ at two kinds of discontinuity and are
//!   the live run's at every other: at the first one, where the stages
//!   flush what waits on their block grids, which differ unless they
//!   coincide; and at any before the replay has handed its first audio,
//!   where its stages, having consumed nothing, flush an empty span at
//!   index 0 and the live stages one at the frame after the last they
//!   consumed.
//! - Every `front_end_observation` span differs until the first gap or
//!   drop after the first surviving index, unless the grids coincide:
//!   the canceller's grid starts at the first span it consumes after
//!   construction or after a loss, the live run's at its start or its last
//!   loss before that index, the replay's at that index.
//! - Observation figures and `front_end_depth` lines differ to the end: the
//!   canceller's learned state survives a loss, so the replay's approaches
//!   the live run's and never equals it, and the depth intervals are one
//!   chain from the first observation, which no loss restarts.
//! - Every `front_end_reference` line before the first discontinuity that
//!   follows the replay's first audio differs in its span, and so in its
//!   figures, unless the grids coincide, for the observations' reason: the
//!   reference's grid is anchored at the first span consumed after
//!   construction or a discontinuity. The block cut short at that
//!   discontinuity differs likewise, and at a discontinuity before the
//!   replay's first audio the live run may say a block cut short where the
//!   replay, having consumed nothing, says none. From that first
//!   discontinuity on every `front_end_reference` line is the live run's
//!   whole, figures included: a block is a function of its frames alone,
//!   and the stage holds nothing across a discontinuity.
//!
//! A missing-prefix replay is compared with its live run on its
//! discontinuity lines, the flushed spans left out at the first
//! discontinuity and at any before the replay's first audio, and on its
//! `front_end_reference` lines from the first discontinuity that follows its
//! first audio.
//!
//! **Clocks.** The replay presents the recorded stream under the key, clock
//! and epoch its first header's `timebase` states and at the indices its
//! records state; it mints none and takes none as an argument. One call is
//! one recording, one stream in one epoch. A recorded break is handed on as
//! a break and a recorded loss as a loss of its length. Every line it writes
//! about frames carries the stream key, the epoch and an index or span of
//! that clock in that epoch. It reads no clock but the lines' own `ts_ms`
//! stamp.

use std::io::{Read, Write};
use std::num::NonZeroU32;

use aec_beams_pipeline::PipelineError;
use audio_input::{DropCause, Gap, InputBlock, StreamSpec};
use block_relay::{Consumer, Handed};
use brenn_stage::{ClockId, ClockSpec, EpochId, Span, StreamKey};
use event_lines::Lines;
use frame_log::capture_stream::recorded_stream;
use frame_log::{
    FrameLogError, FrameLogReader, MissingPrefix, SeriesEnd, SeriesTail, SeriesTailSummary,
    SeriesWalk, Step, Verdict,
};
use serde::{Serialize, Serializer};
use wire_frames::wide::{FrontEndDropCause, LossCause};

use crate::front::{Announcement, FrontEnd, build};
use crate::settings::FrontArgs;

/// The events of the front end's per-frame lines a replay reproduces: a
/// replay's lines of these events are compared with a live run's, each
/// without its `ts_ms`.
pub const REPRODUCIBLE_EVENTS: [&str; 4] = [
    "front_end_reference",
    "front_end_observation",
    "front_end_depth",
    front_end_lines::DISCONTINUITY_EVENT,
];

/// How a replay ended.
#[derive(Debug, PartialEq)]
pub enum ReplayEnd {
    /// The recording was refused before anything was built or written: a
    /// file absent between two present ones, a first header with no capture
    /// or no `timebase`, no hello or `Describe`, or channels that are not
    /// roles. The text says which.
    NotStarted(String),
    /// Nothing was made over the recorded stream: the consumer's maker
    /// refused, and nothing was written. From [`replay`], and from any maker
    /// that only builds what settings configure, the text is a usage
    /// error's; a caller whose maker does more states what else ends here.
    // TODO(quality-side-channel-flags-classify-replay-start-errors): a
    // maker's refusal is one text of no kind, so a caller whose maker refuses
    // for causes of several kinds tells them apart by a flag of its own.
    Unbuildable(String),
    /// The replay ran and `replay_ended` states this.
    Ended(Ended),
}

/// What `replay_ended` states.
///
/// `first_frame` and `end_frame` are indices of the recorded stream's clock
/// in the epoch `epoch_id` names: the first index the recording states and
/// the index after the last frame it accounted for, `None` when it stated
/// none.
#[derive(Debug, PartialEq, Serialize)]
pub struct Ended {
    pub stream_key: u32,
    #[serde(serialize_with = "event_lines::epoch_id")]
    pub epoch_id: EpochId,
    pub first_frame: Option<u64>,
    pub end_frame: Option<u64>,
    /// Blocks and frames handed as audio.
    pub blocks: u64,
    pub frames: u64,
    /// Front-end losses, `writer_backlog` losses and capture gaps handed.
    pub front_end_losses: u64,
    pub writer_backlog_losses: u64,
    pub capture_gaps: u64,
    pub end: EndKind,
    /// The refusal's or the failure's text.
    pub detail: Option<String>,
    /// Where and how the walk across the recording stopped, written as the
    /// recording's summary states it; `None` when the replay stopped before
    /// the walk did.
    #[serde(serialize_with = "tail_summary")]
    pub tail: Option<Box<SeriesTail>>,
    /// A write to the front end's lines or to the replay's own lines failed:
    /// the lines written are not the whole replay's. As `replay_ended`
    /// states it, a write before that line; as [`replay`] returns it, that
    /// line's own write too.
    pub lines_failed: bool,
}

impl Ended {
    /// The whole recording selected was replayed, to the end it has, and
    /// every line of it written: it reached the recording's end, the last
    /// file's tail is `ended`, `unterminated` or `torn`, and no write of its
    /// lines failed.
    pub fn whole(&self) -> bool {
        self.not_whole().is_empty()
    }

    /// Every reason the replay is not whole, in words: the stop's or the
    /// last file's tail's text when it did not reach the recording's end as
    /// a recording ends, then a failed write of its lines. Empty exactly
    /// when [`Ended::whole`] is true.
    pub fn not_whole(&self) -> Vec<&str> {
        let mut why = Vec::new();
        if !self.reached_the_end() {
            why.push(
                self.detail
                    .as_deref()
                    .unwrap_or("the replay did not reach the recording's end as a recording ends"),
            );
        }
        if self.lines_failed {
            why.push("a write of the lines failed");
        }
        why
    }

    /// The walk reached the recording's end and the last file's tail is
    /// `ended`, `unterminated` or `torn`.
    fn reached_the_end(&self) -> bool {
        self.end == EndKind::RecordingEnd
            && self.tail.as_ref().is_some_and(|t| match &t.end {
                SeriesEnd::Tail(tail) => match tail.verdict {
                    Verdict::Ended | Verdict::Unterminated | Verdict::Torn => true,
                    Verdict::Corrupt(_) => false,
                },
                SeriesEnd::Refused(_) => false,
            })
    }
}

fn tail_summary<S: Serializer>(tail: &Option<Box<SeriesTail>>, s: S) -> Result<S::Ok, S::Error> {
    tail.as_deref().map(SeriesTailSummary::from).serialize(s)
}

/// Why the replay stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EndKind {
    /// The walk reached the recording's end; its tail says how the last
    /// file ends.
    RecordingEnd,
    /// The consumer refused what it was handed, or the mapping refused a
    /// step.
    Refused,
    /// The series walk refused a join or a file.
    SeriesRefused,
    /// A file would not open or a read failed.
    ReadFailed,
}

/// `replay_started`: what is replayed.
#[derive(Serialize)]
struct Started<'a> {
    record_id: &'a str,
    files: &'a [String],
    stream_key: u32,
    clock_id: u32,
    nominal_rate_hz: u32,
    #[serde(serialize_with = "event_lines::epoch_id")]
    epoch_id: EpochId,
    host_boot_id: &'a str,
    missing_prefix: Option<&'a MissingPrefix>,
    #[serde(skip_serializing_if = "Option::is_none")]
    from_frame: Option<u64>,
}

/// `replay_limit`: from `at_frame` on the replay is not the live run's.
#[derive(Serialize)]
struct Limit {
    kind: LimitKind,
    stream_key: u32,
    #[serde(serialize_with = "event_lines::epoch_id")]
    epoch_id: EpochId,
    at_frame: u64,
    frames: Option<u64>,
}

/// Where a replay stops being the live run's.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum LimitKind {
    /// The recording's first file is absent; `at_frame` is the first
    /// surviving index. From there to the end the observation and depth
    /// lines are not the live run's, and the discontinuity lines are but
    /// for their flushed spans at the first discontinuity and at any before
    /// the replay's first audio.
    MissingPrefix,
    /// The recorder dropped `frames` frames from `at_frame`, which the live
    /// front end may have been handed: from here on the replay differs.
    WriterBacklog,
}

/// The recorded stream a replay presents: its key, clock, spec and epoch,
/// as the recording's first header and its `Describe` state them, and the
/// pod and the period the recording states of the capture that made it.
///
/// **Clocks.** `captured` is on `clock`, and `epoch` is that clock's epoch
/// as the record states it, minted where the recording's counting started
/// and nowhere here. One recording is one stream in one epoch.
/// `period_frames` is frames of `clock`: the period the first header states
/// as granted, the longest block the capture that made the recording
/// handed. A recording some other writer made may hold a longer block,
/// which a consumer built on the period then refuses.
#[derive(Clone, Copy, Debug)]
pub struct Recorded<'a> {
    pub captured: StreamKey,
    pub clock: ClockSpec,
    pub spec: StreamSpec<'a>,
    pub epoch: EpochId,
    /// The pod's name as the recording's hello states it.
    pub pod: &'a str,
    /// The period the recording's first header states as granted.
    pub period_frames: u32,
}

/// A consumer a replay can drive.
pub trait Replayed: Consumer {
    /// Its opening lines, written after `replay_started`.
    fn started<W: Write>(&self, out: &mut Lines<W>);
    /// A write to its own lines has failed.
    fn lines_failed(&self) -> bool;
    /// What a refusal of the consumer's is stated as coming from: a
    /// refusal's detail is this, " refused: " and the refusal's text.
    fn refuser(&self) -> &'static str;
}

/// The front end with what `front_end_started` states of it: the consumer
/// [`replay`] drives.
struct Announced<F: Write> {
    front: FrontEnd<F>,
    announcement: Announcement,
}

impl<F: Write + Send + 'static> Consumer for Announced<F> {
    type Error = PipelineError;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), PipelineError> {
        self.front.handed(handed)
    }

    fn spent(&mut self, frames: u64, spent_us: u64) {
        self.front.spent(frames, spent_us);
    }

    fn finish(&mut self) -> Result<(), PipelineError> {
        self.front.finish()
    }
}

impl<F: Write + Send + 'static> Replayed for Announced<F> {
    /// `front_end_started`, without `queue_blocks`: no queue stands between
    /// a recording and its replay.
    fn started<W: Write>(&self, out: &mut Lines<W>) {
        front_end_lines::started(out, &self.announcement.started(None));
    }

    fn lines_failed(&self) -> bool {
        self.front.lines_failed()
    }

    fn refuser(&self) -> &'static str {
        "the front end"
    }
}

/// Replay the recording `walk` reads through the front end `front`
/// configures, its per-frame lines on `front_lines` and the replay's own
/// lines (`replay_started`, `front_end_started` without `queue_blocks`,
/// `replay_limit`, `replay_ended`) on `out`: [`replay_with`] given the
/// front end built over the recorded stream and told its epoch.
pub fn replay<R: Read, O, W: Write, F: Write + Send + 'static>(
    walk: SeriesWalk<R, O>,
    front: &FrontArgs,
    out: &mut Lines<W>,
    front_lines: Lines<F>,
) -> ReplayEnd
where
    O: FnMut(usize) -> Result<FrameLogReader<R>, FrameLogError>,
{
    replay_with(walk, out, None, |recorded| {
        let built = build(front, recorded.captured, recorded.clock, recorded.spec)?;
        let (front, announcement) = built.start(recorded.epoch, front_lines);
        Ok(Announced {
            front,
            announcement,
        })
    })
}

/// Replay the recording `walk` reads through the consumer `start` makes of
/// the recorded stream, the replay's own lines (`replay_started`, the
/// consumer's opening lines, `replay_limit`, `replay_ended`) on `out`.
///
/// In order: refuse a recording with files absent between two present ones,
/// or whose first header states no capture or no `timebase`; take the hello
/// and the `Describe` and rebuild the stream's spec; make the consumer over
/// the recorded key, clock, spec and epoch, `Err` from `start` being
/// [`ReplayEnd::Unbuildable`] with its text and nothing written; write the
/// opening lines; hand every step as the mapping says; finish the consumer
/// unless it refused; where the walk reached the recording's end and its
/// last file's tail is not corrupt, a refusal of [`Consumer::finish`] ends
/// the replay [`EndKind::Refused`] with its text and the walk's tail kept,
/// and elsewhere it is not stated; write `replay_ended`. A refusal by the consumer, in
/// `handed` or at its finish, is stated as [`Replayed::refuser`],
/// " refused: " and its text. No `front_end_time`
/// line is written: the live host's time is not the replay's. The [`Ended`]
/// returned counts a failed write of `replay_ended` itself in
/// `lines_failed`.
///
/// **From a frame.** With `from` at `Some(c)`, a frame of the recorded
/// stream's clock in the recording's epoch, the consumer is one that already
/// stands at `c`: every step whose frames end at or before `c` and start
/// before it is walked and not handed, and counts in none of [`Ended`]'s
/// `blocks`, `frames` and losses; the first step handed must start at `c`. A
/// step that starts before `c` and ends after it, a first step with frames
/// that starts after `c`, and a recording that ends before a step at `c`, each
/// end the replay [`EndKind::Refused`]: the recording states no step at frame
/// `c`. No `replay_limit` of kind `missing_prefix` is written, since the
/// consumer was not built fresh at the first surviving index, and
/// `replay_started` states `from_frame`. With `None` every step is handed
/// from the recording's first.
pub fn replay_with<R: Read, O, W: Write, K: Replayed>(
    mut walk: SeriesWalk<R, O>,
    out: &mut Lines<W>,
    from: Option<u64>,
    start: impl FnOnce(&Recorded<'_>) -> Result<K, String>,
) -> ReplayEnd
where
    O: FnMut(usize) -> Result<FrameLogReader<R>, FrameLogError>,
{
    if let Some(text) = missing_between(&walk) {
        return ReplayEnd::NotStarted(text);
    }
    let Some(capture) = walk.meta().capture.clone() else {
        return ReplayEnd::NotStarted("the recording states no stream key, clock or epoch".into());
    };
    // TODO(replay-of-recordings-without-timebase): a recording made before
    // the header stated its `timebase` is refused here, and nothing replays it.
    let Some(timebase) = capture.timebase.clone() else {
        return ReplayEnd::NotStarted("the recording states no stream key, clock or epoch".into());
    };
    let hello = match walk.next() {
        Some(Ok(Step::Hello { hello, .. })) => hello,
        Some(Err(e)) => return ReplayEnd::NotStarted(format!("reading the recording: {e}")),
        _ => return ReplayEnd::NotStarted(stopped("the recording has no hello", &walk)),
    };
    let description = match walk.next() {
        Some(Ok(Step::Describe { description, .. })) => description,
        Some(Err(e)) => return ReplayEnd::NotStarted(format!("reading the recording: {e}")),
        _ => {
            return ReplayEnd::NotStarted(stopped(
                "the recording names no channels after its hello",
                &walk,
            ));
        }
    };
    let stream = match recorded_stream(&hello, &description) {
        Ok(stream) => stream,
        Err(e) => return ReplayEnd::NotStarted(format!("the recorded stream: {e}")),
    };
    let spec = stream.spec();
    let nominal_hz =
        NonZeroU32::new(stream.rate_hz()).expect("a stream spec refuses a rate of zero");
    let captured = StreamKey(timebase.stream_key);
    let clock = ClockSpec {
        id: ClockId(timebase.clock_id),
        nominal_hz,
    };
    let epoch = EpochId(
        timebase
            .epoch
            .id_bits()
            .expect("the reader refuses a header whose epoch is not 16 hex digits"),
    );
    let recorded = Recorded {
        captured,
        clock,
        spec,
        epoch,
        pod: hello.pod_id.as_str(),
        period_frames: capture.granted.period_frames,
    };
    let mut consumer = match start(&recorded) {
        Ok(consumer) => consumer,
        Err(text) => return ReplayEnd::Unbuildable(text),
    };

    let missing_prefix = walk.missing_prefix().cloned();
    out.emit(
        "replay_started",
        &Started {
            record_id: &capture.record_id,
            files: walk.selection().names(),
            stream_key: timebase.stream_key,
            clock_id: timebase.clock_id,
            nominal_rate_hz: stream.rate_hz(),
            epoch_id: epoch,
            host_boot_id: &timebase.host_boot_id,
            missing_prefix: missing_prefix.as_ref(),
            from_frame: from,
        },
    );
    consumer.started(out);

    let mut replaying = Replaying {
        spec,
        stream_key: timebase.stream_key,
        epoch,
        skip_audio: false,
        waiting: from,
        blocks: 0,
        frames: 0,
        front_end_losses: 0,
        writer_backlog_losses: 0,
        capture_gaps: 0,
    };
    // The prefix's limit is written once, before the step that states the
    // first index is handed, and only for a consumer built fresh there.
    let mut prefix_limit = missing_prefix.is_some() && from.is_none();
    let mut stop: Option<(EndKind, String)> = None;
    while let Some(step) = walk.next() {
        let step = match step {
            Ok(step) => step,
            Err(e) => {
                stop = Some((EndKind::ReadFailed, e.to_string()));
                break;
            }
        };
        if prefix_limit && let Some(at) = first_frame(&walk) {
            prefix_limit = false;
            replaying.limit(out, LimitKind::MissingPrefix, at, None);
        }
        if let Err(refused) = replaying.step(step, &mut consumer, out) {
            stop = Some((EndKind::Refused, refused));
            break;
        }
    }
    if stop.is_none()
        && let Some(at) = replaying.waiting
    {
        stop = Some((EndKind::Refused, no_step_at(at)));
    }
    // TODO(errhandling-turn-replay-finish-refusal-dropped-when-walk-stops-short):
    // where the walk stopped short (a read that failed, a series refused, a
    // corrupt tail), a refusal the consumer comes to at its finish is stated
    // nowhere.
    let (end, detail, tail) = match stop {
        Some((EndKind::Refused, detail)) => (EndKind::Refused, Some(detail), None),
        Some((kind, detail)) => {
            let _ = consumer.finish();
            (kind, Some(detail), None)
        }
        None => {
            let finished = consumer.finish();
            let tail = walk
                .tail()
                .expect("a walk that ends without an error has a tail");
            let (end, detail) = match &tail.end {
                SeriesEnd::Refused(_) => (EndKind::SeriesRefused, Some(tail.reason())),
                SeriesEnd::Tail(t) if matches!(t.verdict, Verdict::Corrupt(_)) => {
                    (EndKind::RecordingEnd, Some(tail.reason()))
                }
                SeriesEnd::Tail(_) => match finished {
                    Err(refused) => (
                        EndKind::Refused,
                        Some(format!("{} refused: {refused}", consumer.refuser())),
                    ),
                    Ok(()) => (EndKind::RecordingEnd, None),
                },
            };
            (end, detail, Some(Box::new(tail.clone())))
        }
    };
    let mut ended = Ended {
        stream_key: replaying.stream_key,
        epoch_id: epoch,
        first_frame: first_frame(&walk),
        end_frame: walk.position(),
        blocks: replaying.blocks,
        frames: replaying.frames,
        front_end_losses: replaying.front_end_losses,
        writer_backlog_losses: replaying.writer_backlog_losses,
        capture_gaps: replaying.capture_gaps,
        end,
        detail,
        tail,
        lines_failed: out.failure().is_some() || consumer.lines_failed(),
    };
    out.emit("replay_ended", &ended);
    ended.lines_failed |= out.failure().is_some();
    ReplayEnd::Ended(ended)
}

/// The refusal of a recording with files absent between two present ones,
/// naming each run of them and its neighbours.
fn missing_between<R: Read, O>(walk: &SeriesWalk<R, O>) -> Option<String>
where
    O: FnMut(usize) -> Result<FrameLogReader<R>, FrameLogError>,
{
    let between = walk.selection().missing_between();
    if between.is_empty() {
        return None;
    }
    let holes: Vec<String> = between
        .iter()
        .map(|m| format!("{} file(s) between {} and {}", m.files, m.after, m.before))
        .collect();
    Some(format!(
        "the recording has files absent between present ones: {}",
        holes.join("; ")
    ))
}

/// The first index the recording states, as the walk has read it so far.
fn first_frame<R: Read, O>(walk: &SeriesWalk<R, O>) -> Option<u64>
where
    O: FnMut(usize) -> Result<FrameLogReader<R>, FrameLogError>,
{
    walk.files().iter().find_map(|f| f.first_frame)
}

/// The refusal of a recording that states no step at frame `at`.
fn no_step_at(at: u64) -> String {
    format!("the recording states no step at frame {at}")
}

/// `what`, and how the walk stopped where it did.
fn stopped<R: Read, O>(what: &str, walk: &SeriesWalk<R, O>) -> String
where
    O: FnMut(usize) -> Result<FrameLogReader<R>, FrameLogError>,
{
    match walk.tail() {
        Some(tail) => format!("{what}: {} ({}): {}", tail.file, tail.name(), tail.reason()),
        None => what.to_owned(),
    }
}

/// A replay under way: the recorded stream's spec and address, and what has
/// been handed.
struct Replaying<'a> {
    spec: StreamSpec<'a>,
    stream_key: u32,
    epoch: EpochId,
    /// A front-end loss was handed; its audio, next, is not.
    skip_audio: bool,
    /// The frame the first step handed must start at, until one is.
    waiting: Option<u64>,
    blocks: u64,
    frames: u64,
    front_end_losses: u64,
    writer_backlog_losses: u64,
    capture_gaps: u64,
}

impl Replaying<'_> {
    /// Hand `step` to `consumer` as the mapping says, writing a limit on
    /// `out` where the replay stops being the live run's. `Err` is the text
    /// of a refusal, the consumer's or the mapping's.
    fn step<K: Replayed, W: Write>(
        &mut self,
        step: Step,
        consumer: &mut K,
        out: &mut Lines<W>,
    ) -> Result<(), String> {
        let hand = |consumer: &mut K, handed: Handed<'_>| {
            consumer
                .handed(handed)
                .map_err(|e| format!("{} refused: {e}", consumer.refuser()))
        };
        if let Some(at) = self.waiting {
            let Some((first, end)) = frames_of(&step) else {
                return Ok(());
            };
            if first < at && end <= at {
                return Ok(());
            }
            if first != at {
                return Err(no_step_at(at));
            }
            self.waiting = None;
        }
        match step {
            Step::Audio(audio) => {
                if std::mem::take(&mut self.skip_audio) {
                    return Ok(());
                }
                let block = InputBlock::new(self.spec, audio.first_frame, &audio.pcm)
                    .map_err(|e| format!("the audio at frame {}: {e}", audio.first_frame))?;
                hand(consumer, Handed::Block(block))?;
                self.blocks += 1;
                self.frames += audio.frames;
            }
            Step::FrontEndDropped {
                first_frame,
                frames,
                cause,
                ..
            } => {
                let span = Span::from_len(first_frame, frames).expect(
                    "the walker yields a front-end drop only with its audio, whose end it checked",
                );
                hand(consumer, Handed::Dropped(span, drop_cause(cause)))?;
                self.skip_audio = true;
                self.front_end_losses += 1;
            }
            Step::Loss {
                cause,
                at_frame,
                samples,
                ..
            } => {
                let gap = |cause| {
                    Handed::Gap(Gap {
                        at_frame,
                        frames: samples,
                        cause,
                    })
                };
                match cause {
                    LossCause::Overrun => hand(consumer, gap(audio_input::LossCause::Overrun))?,
                    LossCause::Suspend => hand(consumer, gap(audio_input::LossCause::Suspend))?,
                    LossCause::TransferError => {
                        hand(consumer, gap(audio_input::LossCause::TransferError))?
                    }
                    LossCause::WriterBacklog => {
                        let frames = samples.ok_or_else(|| {
                            format!(
                                "a writer_backlog loss at frame {at_frame} states no count; no \
                                 recorder writes one"
                            )
                        })?;
                        self.limit(out, LimitKind::WriterBacklog, at_frame, Some(frames));
                        let span = Span::new(at_frame, at_frame + frames)
                            .expect("the walker refuses a loss whose end overflows");
                        hand(consumer, Handed::Dropped(span, DropCause::ByRecorder))?;
                        self.writer_backlog_losses += 1;
                        return Ok(());
                    }
                }
                self.capture_gaps += 1;
            }
            _ => {}
        }
        Ok(())
    }

    fn limit<W: Write>(
        &self,
        out: &mut Lines<W>,
        kind: LimitKind,
        at_frame: u64,
        frames: Option<u64>,
    ) {
        out.emit(
            "replay_limit",
            &Limit {
                kind,
                stream_key: self.stream_key,
                epoch_id: self.epoch,
                at_frame,
                frames,
            },
        );
    }
}

/// A recorded front-end drop's cause as the live front end stated it, or
/// [`DropCause::CauseNotRecorded`] where the record states none.
fn drop_cause(cause: Option<FrontEndDropCause>) -> DropCause {
    match cause {
        Some(FrontEndDropCause::QueueFull) => DropCause::QueueFull,
        Some(FrontEndDropCause::CatchingUp) => DropCause::CatchingUp,
        None => DropCause::CauseNotRecorded,
    }
}

/// The first frame and the end of the frames `step` states, for a step the
/// mapping hands something for; `None` for every other. A loss with no count
/// states its index alone.
fn frames_of(step: &Step) -> Option<(u64, u64)> {
    match step {
        Step::Audio(audio) => Some((audio.first_frame, audio.first_frame + audio.frames)),
        Step::FrontEndDropped {
            first_frame,
            frames,
            ..
        } => Some((*first_frame, first_frame + frames)),
        Step::Loss {
            at_frame, samples, ..
        } => Some((*at_frame, at_frame + samples.unwrap_or(0))),
        _ => None,
    }
}
