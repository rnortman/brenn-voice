//! The wiring: a capture stream's turns to its event lines, its levels and its
//! recorder; the opening of the recorder's series in its directory, and each
//! roll and deletion of the series as an event line; what runs beside the
//! capture on its thread, and what runs behind it on the relay's.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use alsa_pcm::{Capture, CaptureError, Captured, ClockPair, Opened, clock_pair};
use audio_input::{ChannelLevel, DropCause, LevelMeter, StreamSpec};
use block_relay::{Consumer, End, Finished, Relay};
use capture_lines::{CaptureLines, FailReason, Recorded};
use capture_recorder::{Offered, Recorder, Series, SeriesDir, StreamEnd, open_series};
use event_lines::Lines;
use frame_log::capture_stream::{Limits, Recording};
use wire_frames::wide::StreamEndReason;

use crate::RelayArgs;
use crate::ended::{Ended, Failure};

/// What [`run`] uses of a capture stream: [`Capture`]'s own methods.
pub trait Stream<'s> {
    fn spec(&self) -> StreamSpec<'s>;
    fn opened(&self) -> &Opened;
    fn start(&mut self) -> Result<ClockPair, CaptureError>;
    fn turn(&mut self) -> Result<Captured<'_>, CaptureError>;
    fn stop(&mut self) -> Result<(), CaptureError>;
    fn position(&self) -> u64;
    fn gaps(&self) -> u64;
}

impl<'s> Stream<'s> for Capture<'s> {
    fn spec(&self) -> StreamSpec<'s> {
        Capture::spec(self)
    }
    fn opened(&self) -> &Opened {
        Capture::opened(self)
    }
    fn start(&mut self) -> Result<ClockPair, CaptureError> {
        Capture::start(self)
    }
    fn turn(&mut self) -> Result<Captured<'_>, CaptureError> {
        Capture::turn(self)
    }
    fn stop(&mut self) -> Result<(), CaptureError> {
        Capture::stop(self)
    }
    fn position(&self) -> u64 {
        Capture::position(self)
    }
    fn gaps(&self) -> u64 {
        Capture::gaps(self)
    }
}

/// The interval each `capture_level` line covers, in seconds of delivered
/// frames.
pub const LEVEL_INTERVAL_SECONDS: u64 = 10;

/// Why what runs beside the capture stopped it. Its line is already
/// written; `after` completes the stream end's detail, "stopped after
/// `after`".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Halt {
    pub after: String,
}

/// What a process does on the capture's thread after each turn. No call
/// waits.
///
/// **Clocks.** `at_frame` is the capture's position, a frame index of the
/// capture's clock in the epoch its caller minted. What an implementation
/// plays is on the playback device's clock, which nothing numbers.
pub trait Beside {
    /// One step, with the capture at `at_frame`. `Err` stops the capture.
    fn step<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> Result<(), Halt>;
    /// After the loop, before the capture is stopped. `Err` makes the run's
    /// end the halt's.
    fn stop<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> Result<(), Halt>;
    /// The front end dropped blocks in the stretch `dropped` states, which
    /// is the `front_end_dropped` line just written. Does nothing unless
    /// implemented.
    fn dropped(&mut self, _dropped: &front_end_lines::Dropped) {}
    /// `gaps` `capture_gap` lines, the recorder's among them, were written
    /// between the capture's positions `since_frame` and `at_frame`. Does
    /// nothing unless implemented.
    fn gaps(&mut self, _since_frame: u64, _at_frame: u64, _gaps: u64) {}
}

/// The opening lines of what runs behind the capture, written on the
/// capture's thread before its relay starts.
pub trait Announce {
    /// The lines on `lines`, for a relay whose queue holds `queue_blocks`.
    fn started<W: Write>(&self, queue_blocks: usize, lines: &mut Lines<W>);
}

/// What the capture does when the consumer behind it ends before it is
/// finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnEnd {
    /// `front_end_failed`, and the capture goes on.
    GoOn,
    /// `front_end_failed`, and the turn that found it is the capture's last.
    Stop,
}

/// What runs behind the capture: the relay's consumer, the relay's queue
/// length and the bound at which the consumer is given up, its opening
/// lines, and what its end does to the capture.
///
/// **Clocks.** The consumer is handed the capture's blocks, gaps and losses,
/// every one on the capture's clock in the epoch the capture's caller
/// minted; it is told that epoch by whoever built it, not here. The queue's
/// length is a count of blocks, on no clock; `relay.stall_frames` is a length
/// in frames of the capture's clock, counted from the blocks offered.
pub struct Front<K, A> {
    pub consumer: K,
    pub relay: RelayArgs,
    pub announcement: A,
    pub on_end: OnEnd,
}

/// The stream `opened` holds, or, when it failed to open, `capture_failed` on
/// `lines` and that failure.
pub fn opened<S, W: Write>(
    opened: Result<S, CaptureError>,
    lines: &mut CaptureLines<W>,
) -> Result<S, Failure> {
    opened.map_err(|e| failed(lines, &e, None))
}

/// A capture's recording: its series, opened, and the bound on the recorder's
/// end.
pub struct Record<S: SeriesDir> {
    pub series: Series<S>,
    pub stop_bound: Duration,
}

/// `recording`'s series opened in `dir` under `limits`, each deletion that
/// makes written as `capture_pruned`, as the record of a capture ended within
/// `stop_bound`. A series refused is `capture_failed` on `lines` and that
/// failure.
pub fn open_record<S: SeriesDir, W: Write>(
    dir: S,
    limits: Limits,
    recording: Recording,
    stop_bound: Duration,
    lines: &mut CaptureLines<W>,
) -> Result<Record<S>, Failure> {
    match open_series(dir, limits, recording, clock_pair, &mut |pruned| {
        lines.series(pruned)
    }) {
        Ok(series) => Ok(Record { series, stop_bound }),
        Err(e) => Err(failed_as(lines, FailReason::from(&e), e.to_string(), None)),
    }
}

/// Starts `capture` and turns it until `stop` is set, a turn fails, the
/// recorder ends the log itself, what runs beside halts, or, under
/// [`OnEnd::Stop`], the front end ends, writing its events to `lines` and its
/// levels every [`LEVEL_INTERVAL_SECONDS`] into `levels`, one per channel of
/// its stream. `stop` is read before each turn. Every block and gap is
/// offered to a recorder writing `record`'s series, whose rolls and
/// deletions are written to `lines` once per turn and after the finish, and
/// the log is ended after the stream is stopped. Given `beside`, one step
/// runs after each turn has gone to the recorder, the lines and the meter,
/// and its stop runs before the capture is stopped.
///
/// At the end of each interval, after its `capture_level`, and once more
/// after the loop, before `beside`'s stop: `front_end_dropped` for the
/// blocks the relay dropped since the last interval, where it dropped any,
/// and `beside` told of it ([`Beside::dropped`]); then `beside` told of the
/// `capture_gap` lines written since, the capture's and the recorder's,
/// where there were any ([`Beside::gaps`]). Both come before the
/// interval's step.
///
/// Given `front`, a block relay runs its consumer on a thread of its own,
/// started after `capture_started` and announced by its opening lines. Each
/// block is offered to the relay before the recorder, and recorded as not
/// taken by the front end when the relay did not take it; each gap is
/// offered after the recorder. Neither offer waits for the front end. A
/// front end for which the relay has taken no block for `relay.stall_frames`
/// of offered blocks, because it is blocked or does not keep up with the
/// capture, is given up and its thread left to itself, which ends it as a
/// failure would.
/// The first turn after the front end has ended writes `front_end_failed`;
/// under [`OnEnd::GoOn`] the capture goes on, and under [`OnEnd::Stop`] that
/// turn is its last. After the capture is stopped the relay is finished within
/// the record's stop bound and `front_end_stopped` written, before the
/// capture's own end, with `front_end_failed` first for a failure no turn
/// found; a front end given up is finished at once and ends `stalled`.
///
/// A halt, of what runs beside or of the front end under [`OnEnd::Stop`],
/// ends the stream "stopped after" what halted. Returns how the capture
/// ended, its failures in the order their lines were written:
/// [`Failure::FrontEnd`] for each `front_end_failed`, [`Failure::Halted`]
/// for a halt of what runs beside, [`Failure::Capture`] for
/// `capture_failed`; no failure after `capture_stopped` with the front end
/// ended `stopped` and no halt. A front end whose thread did not end within
/// the record's stop bound is `front_end_failed` too, with `stalled`. The
/// streams stay open for the caller.
///
/// **Clocks.** Every position, on the lines, in the recording and handed to
/// `beside`, is a frame index of the capture's clock in the epoch the
/// recording's timebase states; the stream's frames are counted from the
/// start, and a gap advances the count by the frames it lost. The lines'
/// readings are this host's monotonic and wall clocks, read through
/// `//io/alsa_pcm`.
pub fn run<'s, C: Stream<'s>, W: Write, S: SeriesDir, B: Beside, K: Consumer, A: Announce>(
    capture: &mut C,
    levels: &mut [ChannelLevel],
    stop: &AtomicBool,
    lines: &mut CaptureLines<W>,
    record: Record<S>,
    mut beside: Option<&mut B>,
    front: Option<Front<K, A>>,
) -> Ended {
    let spec = capture.spec();
    let interval_frames = u64::from(spec.rate_hz()) * LEVEL_INTERVAL_SECONDS;
    let mut meter =
        LevelMeter::new(levels, &spec, interval_frames).expect("one level per channel of spec");
    let started_at = match capture.start() {
        Ok(at) => at,
        Err(e) => return Ended::on(failed(lines, &e, None)),
    };
    let series = &record.series;
    let record_id = series.recording().record_id.clone();
    let device_state = series.recording().device_state.clone();
    let dir = series.dir().to_string();
    let file = series.first_file();
    let recorded = Recorded {
        record_id: &record_id,
        dir: &dir,
        file: &file,
        budget_bytes: series.limits().budget_bytes(),
        file_bytes: series.limits().file_bytes(),
        found_files: series.found_files(),
        found_bytes: series.found_bytes(),
        device_state: device_state.as_ref(),
    };
    let stop_bound = record.stop_bound;
    let mut recorder = match Recorder::start(record.series, started_at, stop_bound) {
        Ok(recorder) => {
            lines.started(capture.opened(), &spec, started_at, Some(recorded));
            recorder
        }
        Err(e) => {
            // The refusal is the capture's one terminal line, whatever
            // stopping the stream comes to.
            let _ = capture.stop();
            return Ended::on(failed_as(lines, FailReason::from(&e), e.to_string(), None));
        }
    };
    let mut failures = Vec::new();
    let mut front = front.map(|front| FrontRun::start(front, &spec, lines, &mut failures));
    let mut stretch = Stretch::new(capture.position(), capture.gaps() + recorder.backlog_gaps());
    let mut turn_failed = None;
    let mut halt = None;
    while !stop.load(Ordering::SeqCst) && !recorder.writer_ended() {
        let relay = front.as_mut().and_then(FrontRun::relay);
        let interval_done = match capture.turn() {
            Ok(captured) => turned(
                &captured,
                &mut recorder,
                relay,
                lines,
                &mut meter,
                &mut stretch,
            ),
            Err(e) => {
                turn_failed = Some(e);
                break;
            }
        };
        if let Some(front) = front.as_mut() {
            failures.extend(front.check(capture.position(), lines));
        }
        recorder.series_events(&mut |event| lines.series(event));
        if let Some((backlog_frames, read_at)) = interval_done {
            lines.level(
                capture.position(),
                backlog_frames,
                capture.gaps() + recorder.backlog_gaps(),
                spec.roles(),
                meter.levels(),
                read_at,
            );
            meter.reset();
            stretch.close(
                capture.position(),
                capture.gaps() + recorder.backlog_gaps(),
                lines,
                beside.as_deref_mut(),
            );
        }
        if front.as_ref().is_some_and(FrontRun::halts) {
            halt = Some(Halt {
                after: "the front end failed".to_owned(),
            });
            break;
        }
        if let Some(beside) = beside.as_deref_mut()
            && let Err(halted) = beside.step(capture.position(), lines.lines())
        {
            failures.push(Failure::Halted {
                after: halted.after.clone(),
            });
            halt = Some(halted);
            break;
        }
    }
    stretch.close(
        capture.position(),
        capture.gaps() + recorder.backlog_gaps(),
        lines,
        beside.as_deref_mut(),
    );
    if let Some(beside) = beside
        && let Err(halted) = beside.stop(capture.position(), lines.lines())
        && halt.is_none()
    {
        failures.push(Failure::Halted {
            after: halted.after.clone(),
        });
        halt = Some(halted);
    }
    let ended = match turn_failed {
        // A recorded stream is stopped before its log is ended; the failed
        // turn is what the capture reports.
        Some(e) => {
            let _ = capture.stop();
            Err(e)
        }
        None => capture.stop(),
    };
    if let Some(front) = front {
        failures.extend(front.finish(stop_bound, capture.position(), lines));
    }
    let position = capture.position();
    let gaps = capture.gaps() + recorder.backlog_gaps();
    let end = (!recorder.writer_ended()).then(|| match &ended {
        Ok(()) => StreamEnd {
            reason: StreamEndReason::Stopped,
            at_frame: position,
            at: clock_pair(),
            detail: match &halt {
                Some(halt) => format!("stopped after {}", halt.after),
                None => "told to stop".to_owned(),
            },
        },
        Err(e) => StreamEnd {
            reason: StreamEndReason::StreamDied,
            at_frame: position,
            at: clock_pair(),
            detail: e.to_string(),
        },
    });
    let (record_end, events) = recorder.finish(end, &mut |gap| lines.backlog_gap(gap));
    for event in &events {
        lines.series(event);
    }
    // The record's failure is the line's reason; a failed stream is named in its
    // detail.
    if let Some((failure, detail)) = record_end.failure() {
        let detail = match &ended {
            Ok(()) => detail,
            Err(e) => format!("{detail}; the stream had also failed: {e}"),
        };
        failures.push(failed_as(lines, failure.into(), detail, Some(position)));
        return Ended { failures };
    }
    match ended {
        Ok(()) => lines.stopped(position, gaps, clock_pair()),
        Err(e) => failures.push(failed(lines, &e, Some(position))),
    }
    Ended { failures }
}

/// A front end behind the capture, and what its end does to the capture.
struct FrontRun {
    state: FrontState,
    on_end: OnEnd,
}

enum FrontState {
    /// Its relay, and whether `front_end_failed` has been said of it.
    Running { relay: Relay, failure_said: bool },
    /// The thread that would not start, as `front_end_failed` said it.
    NotStarted(String),
}

impl FrontRun {
    /// `front`'s opening lines on `lines`, then its consumer started behind
    /// a relay of `spec`. A thread that will not start is `front_end_failed`
    /// at frame 0, added to `failures`, and the capture goes on without a
    /// front end, for one turn under [`OnEnd::Stop`].
    fn start<K: Consumer, A: Announce, W: Write>(
        front: Front<K, A>,
        spec: &StreamSpec<'_>,
        lines: &mut CaptureLines<W>,
        failures: &mut Vec<Failure>,
    ) -> FrontRun {
        front
            .announcement
            .started(front.relay.queue_blocks, lines.lines());
        let state = match Relay::start(
            spec.rate_hz(),
            spec.format(),
            spec.roles(),
            front.relay.queue_blocks,
            front.relay.stall_frames,
            front.consumer,
        ) {
            Ok(relay) => FrontState::Running {
                relay,
                failure_said: false,
            },
            Err(e) => {
                let detail = format!("the front end's thread would not start: {e}");
                front_end_lines::failed(lines.lines(), 0, &detail);
                failures.push(Failure::FrontEnd {
                    stalled: false,
                    detail: detail.clone(),
                });
                FrontState::NotStarted(detail)
            }
        };
        FrontRun {
            state,
            on_end: front.on_end,
        }
    }

    /// The relay, while there is one.
    fn relay(&mut self) -> Option<&mut Relay> {
        match &mut self.state {
            FrontState::Running { relay, .. } => Some(relay),
            FrontState::NotStarted(_) => None,
        }
    }

    /// Whether the front end has ended, said so, and stops the capture.
    fn halts(&self) -> bool {
        self.on_end == OnEnd::Stop
            && match &self.state {
                FrontState::Running { failure_said, .. } => *failure_said,
                FrontState::NotStarted(_) => true,
            }
    }

    /// `front_end_failed` at the capture's position `at_frame`, the first
    /// time the relay is found ended, failed or with its consumer given up,
    /// and that failure.
    fn check<W: Write>(&mut self, at_frame: u64, lines: &mut CaptureLines<W>) -> Option<Failure> {
        let FrontState::Running {
            relay,
            failure_said: failure_said @ false,
        } = &mut self.state
        else {
            return None;
        };
        let stall_frames = relay.stall_frames();
        let (stalled, detail) = match relay.ended()? {
            End::Failed(detail) => (false, detail.clone()),
            End::Stalled => (
                true,
                format!(
                    "the front end did not keep up: no block was taken for it for \
                     {stall_frames} frames of the capture; its thread is left to itself"
                ),
            ),
            End::Stopped => unreachable!("a relay ends stopped only when finished"),
        };
        front_end_lines::failed(lines.lines(), at_frame, &detail);
        *failure_said = true;
        Some(Failure::FrontEnd { stalled, detail })
    }

    /// The relay finished within `bound` and `front_end_stopped` written; a
    /// failure no turn found, a thread that did not end within `bound`
    /// among them, is `front_end_failed` at `at_frame`, the capture's
    /// position, first, and is returned.
    fn finish<W: Write>(
        self,
        bound: Duration,
        at_frame: u64,
        lines: &mut CaptureLines<W>,
    ) -> Option<Failure> {
        let (finished, failure_said) = match self.state {
            FrontState::Running {
                relay,
                failure_said,
            } => (relay.finish(bound), failure_said),
            FrontState::NotStarted(detail) => (
                Finished {
                    end: End::Failed(detail),
                    blocks_offered: 0,
                    blocks_dropped_queue_full: 0,
                    blocks_dropped_catching_up: 0,
                    frames_dropped: 0,
                },
                true,
            ),
        };
        let failure = match &finished.end {
            _ if failure_said => None,
            End::Stopped => None,
            End::Failed(detail) => Some(Failure::FrontEnd {
                stalled: false,
                detail: detail.clone(),
            }),
            End::Stalled => Some(Failure::FrontEnd {
                stalled: true,
                detail: format!(
                    "the front end's thread did not end within {} ms of the stop; \
                     it is left to itself",
                    bound.as_millis()
                ),
            }),
        };
        if let Some(Failure::FrontEnd { detail, .. }) = &failure {
            front_end_lines::failed(lines.lines(), at_frame, detail);
        }
        let (end, detail) = match &finished.end {
            End::Stopped => (front_end_lines::End::Stopped, None),
            End::Failed(detail) => (front_end_lines::End::Failed, Some(detail.as_str())),
            End::Stalled => (front_end_lines::End::Stalled, None),
        };
        front_end_lines::stopped(
            lines.lines(),
            &front_end_lines::Stopped {
                blocks_offered: finished.blocks_offered,
                blocks_dropped_queue_full: finished.blocks_dropped_queue_full,
                blocks_dropped_catching_up: finished.blocks_dropped_catching_up,
                frames_dropped: finished.frames_dropped,
                end,
                detail,
            },
        );
        failure
    }
}

/// What [`run`] has seen since the end of the last interval: the blocks the
/// front end's relay dropped, by cause, and the gaps written.
///
/// **Clocks.** `since_frame` is the capture's position at the stretch's
/// start, a frame index of the capture's clock in the caller's epoch;
/// `frames` counts frames of that clock. `gaps_before` is the count of gaps
/// written when the stretch started, on no clock.
struct Stretch {
    since_frame: u64,
    queue_full: u64,
    catching_up: u64,
    frames: u64,
    gaps_before: u64,
}

impl Stretch {
    fn new(since_frame: u64, gaps_before: u64) -> Stretch {
        Stretch {
            since_frame,
            queue_full: 0,
            catching_up: 0,
            frames: 0,
            gaps_before,
        }
    }

    /// A block of `frames` frames the relay dropped for `cause`.
    fn dropped(&mut self, cause: DropCause, frames: u64) {
        match cause {
            DropCause::QueueFull => self.queue_full += 1,
            DropCause::CatchingUp => self.catching_up += 1,
            DropCause::CauseNotRecorded | DropCause::ByRecorder => {
                unreachable!("a relay drops only for a full queue or catching up")
            }
        }
        self.frames += frames;
    }

    /// The stretch ended at the capture's position `at_frame` with `gaps`
    /// gaps written since the capture started: `front_end_dropped` where the
    /// relay dropped a block, then `beside` told of the drops and of the
    /// gaps written in it, each only where there were any. The next stretch
    /// starts here.
    fn close<W: Write, B: Beside>(
        &mut self,
        at_frame: u64,
        gaps: u64,
        lines: &mut CaptureLines<W>,
        mut beside: Option<&mut B>,
    ) {
        if self.queue_full + self.catching_up > 0 {
            let dropped = front_end_lines::Dropped {
                since_frame: self.since_frame,
                at_frame,
                blocks_queue_full: self.queue_full,
                blocks_catching_up: self.catching_up,
                frames: self.frames,
            };
            front_end_lines::dropped(lines.lines(), &dropped);
            if let Some(beside) = beside.as_deref_mut() {
                beside.dropped(&dropped);
            }
        }
        if gaps > self.gaps_before
            && let Some(beside) = beside
        {
            beside.gaps(self.since_frame, at_frame, gaps - self.gaps_before);
        }
        *self = Stretch::new(at_frame, gaps);
    }
}

/// One turn's lines, its offers to the front end's relay and the recorder,
/// and its levels. A block is offered to `relay` first, and recorded as
/// dropped by the front end, with the relay's cause, when the relay dropped
/// it; a gap goes to the
/// recorder and then to `relay`. A block the recorder dropped is shown to
/// `lines` as dropped; one it could no longer take, after the writer ended
/// the log, is shown to neither. Every block is metered: the levels are the
/// stream's. Returns the backlog and time of a block that completes an
/// interval.
fn turned<W: Write>(
    captured: &Captured<'_>,
    recorder: &mut Recorder,
    relay: Option<&mut Relay>,
    lines: &mut CaptureLines<W>,
    meter: &mut LevelMeter<'_>,
    stretch: &mut Stretch,
) -> Option<(u32, ClockPair)> {
    match captured {
        Captured::Block {
            block,
            backlog_frames,
            read_at,
            ..
        } => {
            // TODO(front-end-end-not-stated-in-the-recording): a relay that
            // has ended is recorded as a block taken.
            let front_end_dropped = relay.and_then(|relay| match relay.block(block) {
                block_relay::Offered::Dropped(cause) => Some(cause),
                block_relay::Offered::Taken | block_relay::Offered::Ended => None,
            });
            if let Some(cause) = front_end_dropped {
                stretch.dropped(cause, block.frames() as u64);
            }
            let offered = recorder.block(
                block,
                *backlog_frames,
                *read_at,
                front_end_dropped,
                &mut |gap| lines.backlog_gap(gap),
            );
            match offered {
                Offered::Queued => lines.captured(captured),
                Offered::Dropped => lines.dropped(),
                Offered::WriterGone => {}
            }
            meter
                .add(block)
                .expect("a block of the meter's own stream")
                .then_some((*backlog_frames, *read_at))
        }
        Captured::Gap { gap, detail, at } => {
            lines.captured(captured);
            recorder.gap(gap, detail, *at, &mut |gap| lines.backlog_gap(gap));
            if let Some(relay) = relay {
                relay.gap(gap);
            }
            None
        }
        Captured::Idle => {
            lines.captured(captured);
            None
        }
    }
}

/// `capture_failed` for `error` on `lines`, and that failure.
pub(crate) fn failed<W: Write>(
    lines: &mut CaptureLines<W>,
    error: &CaptureError,
    at_frame: Option<u64>,
) -> Failure {
    let (reason, detail) = lines.failed(error, at_frame, clock_pair());
    Failure::Capture { reason, detail }
}

/// `capture_failed` for a failure that is not a [`CaptureError`] on
/// `lines`, and that failure.
pub(crate) fn failed_as<W: Write>(
    lines: &mut CaptureLines<W>,
    reason: FailReason,
    detail: String,
    at_frame: Option<u64>,
) -> Failure {
    lines.failed_as(reason, &detail, at_frame, clock_pair());
    Failure::Capture { reason, detail }
}
