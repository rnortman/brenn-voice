//! The wiring: a capture stream's turns to its event lines, its levels and its
//! recorder; the opening of the recorder's series in its directory, and each
//! roll and deletion of the series as an event line.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use alsa_pcm::{Capture, CaptureError, Captured, ClockPair, Opened, clock_pair};
use audio_input::{ChannelLevel, LevelMeter, StreamSpec};
use audio_output::FramesOut;
use block_relay::{Consumer, End, Finished, Relay};
use capture_lines::{CaptureLines, FailReason, Recorded};
use capture_recorder::{Offered, Recorder, Series, SeriesDir, StreamEnd, open_series};
use frame_log::capture_stream::{Limits, Recording};
use wire_frames::wide::StreamEndReason;

use crate::front::Front;
use crate::play::Plays;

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

/// Exit status after `capture_stopped`.
pub const STOPPED: u8 = 0;

/// Exit status after `capture_failed`.
pub const FAILED: u8 = 1;

/// The stream `opened` holds, or, when it failed to open, `capture_failed` on
/// `lines` and the exit status [`FAILED`].
pub fn opened<S, W: Write>(
    opened: Result<S, CaptureError>,
    lines: &mut CaptureLines<W>,
) -> Result<S, u8> {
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
/// `stop_bound`. A series refused is `capture_failed` on `lines` and the exit
/// status [`FAILED`].
pub fn open_record<S: SeriesDir, W: Write>(
    dir: S,
    limits: Limits,
    recording: Recording,
    stop_bound: Duration,
    lines: &mut CaptureLines<W>,
) -> Result<Record<S>, u8> {
    match open_series(dir, limits, recording, clock_pair, &mut |pruned| {
        lines.series(pruned)
    }) {
        Ok(series) => Ok(Record { series, stop_bound }),
        Err(e) => {
            lines.failed_as(FailReason::from(&e), &e.to_string(), None, clock_pair());
            Err(FAILED)
        }
    }
}

/// Starts `capture` and turns it until `stop` is set, a turn fails, the
/// recorder ends the log itself or the playback stream dies, writing its
/// events to `lines` and its levels every [`LEVEL_INTERVAL_SECONDS`] into
/// `levels`, one per channel of its stream. `stop` is read before each turn.
/// Every block and gap is offered to a recorder writing `record`'s series,
/// whose rolls and deletions are written to `lines` once per turn and after
/// the finish, and the log is ended after the stream is stopped. Given `plays`, one
/// playback step runs after each turn has gone to the recorder, the lines and
/// the meter, and what is playing and waiting is stopped before the capture
/// is.
///
/// Given `front`, a block relay runs its consumer on a thread of its own,
/// started after `capture_started` and announced as `front_end_started`,
/// followed by `wake_scoring_started` when the wake scoring runs behind it.
/// Each block is offered to the relay before the recorder, and recorded as
/// not taken by the front end when the relay did not take it; each gap is
/// offered after the recorder. Neither offer waits for the front end. The
/// first turn after the front end has ended writes `front_end_failed` and the
/// capture goes on; after the capture is stopped the relay is finished within
/// the record's stop bound and `front_end_stopped` written, before the
/// capture's own end, with `front_end_failed` first for a failure no turn
/// found.
///
/// Returns the exit status: [`STOPPED`] after `capture_stopped`, [`FAILED`]
/// after `capture_failed` or `playback_failed`, and after `capture_stopped`
/// when the front end did not end `stopped`. The streams stay open for the
/// caller.
pub fn run<'s, C: Stream<'s>, W: Write, S: SeriesDir, O: FramesOut, K: Consumer>(
    capture: &mut C,
    levels: &mut [ChannelLevel],
    stop: &AtomicBool,
    lines: &mut CaptureLines<W>,
    record: Record<S>,
    mut plays: Option<&mut Plays<O>>,
    front: Option<Front<K>>,
) -> u8 {
    let spec = capture.spec();
    let interval_frames = u64::from(spec.rate_hz()) * LEVEL_INTERVAL_SECONDS;
    let mut meter =
        LevelMeter::new(levels, &spec, interval_frames).expect("one level per channel of spec");
    let started_at = match capture.start() {
        Ok(at) => at,
        Err(e) => return failed(lines, &e, None),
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
            lines.failed_as(FailReason::from(&e), &e.to_string(), None, clock_pair());
            return FAILED;
        }
    };
    let mut front = front.map(|front| FrontRun::start(front, &spec, lines));
    let mut turn_failed = None;
    let mut play_died = false;
    while !stop.load(Ordering::SeqCst) && !recorder.writer_ended() {
        let relay = front.as_mut().and_then(FrontRun::relay);
        let interval_done = match capture.turn() {
            Ok(captured) => turned(&captured, &mut recorder, relay, lines, &mut meter),
            Err(e) => {
                turn_failed = Some(e);
                break;
            }
        };
        if let Some(front) = front.as_mut() {
            front.check(capture.position(), lines);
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
        }
        if let Some(plays) = plays.as_deref_mut()
            && plays.step(capture.position(), lines.lines()).is_err()
        {
            play_died = true;
            break;
        }
    }
    if let Some(plays) = plays
        && plays.stop(capture.position(), lines.lines()).is_err()
    {
        play_died = true;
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
    let front_failed =
        front.is_some_and(|front| !front.finish(stop_bound, capture.position(), lines));
    let position = capture.position();
    let gaps = capture.gaps() + recorder.backlog_gaps();
    let end = (!recorder.writer_ended()).then(|| match &ended {
        Ok(()) => StreamEnd {
            reason: StreamEndReason::Stopped,
            at_frame: position,
            at: clock_pair(),
            detail: if play_died {
                "stopped after playback failed"
            } else {
                "told to stop"
            }
            .to_owned(),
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
        lines.failed_as(failure.into(), &detail, Some(position), clock_pair());
        return FAILED;
    }
    match ended {
        Ok(()) => {
            lines.stopped(position, gaps, clock_pair());
            if play_died || front_failed {
                FAILED
            } else {
                STOPPED
            }
        }
        Err(e) => failed(lines, &e, Some(position)),
    }
}

/// A front end behind the capture.
enum FrontRun {
    /// Its relay, and whether `front_end_failed` has been said of it.
    Running { relay: Relay, failure_said: bool },
    /// The thread that would not start, as `front_end_failed` said it.
    NotStarted(String),
}

impl FrontRun {
    /// `front`'s opening lines on `lines`, then its consumer started behind
    /// a relay of `spec`. A thread that will not start is `front_end_failed`
    /// at frame 0, and the capture goes on without a front end.
    fn start<K: Consumer, W: Write>(
        front: Front<K>,
        spec: &StreamSpec<'_>,
        lines: &mut CaptureLines<W>,
    ) -> FrontRun {
        front.started(lines.lines());
        match Relay::start(
            spec.rate_hz(),
            spec.format(),
            spec.roles(),
            front.queue_blocks(),
            front.consumer,
        ) {
            Ok(relay) => FrontRun::Running {
                relay,
                failure_said: false,
            },
            Err(e) => {
                let detail = format!("the front end's thread would not start: {e}");
                front_end_lines::failed(lines.lines(), 0, &detail);
                FrontRun::NotStarted(detail)
            }
        }
    }

    /// The relay, while there is one.
    fn relay(&mut self) -> Option<&mut Relay> {
        match self {
            FrontRun::Running { relay, .. } => Some(relay),
            FrontRun::NotStarted(_) => None,
        }
    }

    /// `front_end_failed` at the capture's position `at_frame`, the first
    /// time the relay is found ended.
    fn check<W: Write>(&mut self, at_frame: u64, lines: &mut CaptureLines<W>) {
        let FrontRun::Running {
            relay,
            failure_said: failure_said @ false,
        } = self
        else {
            return;
        };
        if let Some(end) = relay.ended() {
            let detail = match end {
                End::Failed(detail) => detail.as_str(),
                End::Stopped | End::Stalled => {
                    unreachable!("a relay ends stopped or stalled only when finished")
                }
            };
            front_end_lines::failed(lines.lines(), at_frame, &detail);
            *failure_said = true;
        }
    }

    /// The relay finished within `bound` and `front_end_stopped` written; a
    /// failure no turn found is `front_end_failed` at `at_frame`, the
    /// capture's position, first. Whether the front end ended `stopped`.
    fn finish<W: Write>(self, bound: Duration, at_frame: u64, lines: &mut CaptureLines<W>) -> bool {
        let (finished, failure_said) = match self {
            FrontRun::Running {
                relay,
                failure_said,
            } => (relay.finish(bound), failure_said),
            FrontRun::NotStarted(detail) => (
                Finished {
                    end: End::Failed(detail),
                    blocks_offered: 0,
                    blocks_not_taken: 0,
                    frames_not_taken: 0,
                },
                true,
            ),
        };
        if let End::Failed(detail) = &finished.end
            && !failure_said
        {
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
                blocks_not_taken: finished.blocks_not_taken,
                frames_not_taken: finished.frames_not_taken,
                end,
                detail,
            },
        );
        end == front_end_lines::End::Stopped
    }
}

/// One turn's lines, its offers to the front end's relay and the recorder,
/// and its levels. A block is offered to `relay` first, and recorded as lost
/// to the front end when the relay did not take it; a gap goes to the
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
            let front_end_lost =
                relay.is_some_and(|relay| relay.block(block) == block_relay::Offered::NotTaken);
            let offered = recorder.block(
                block,
                *backlog_frames,
                *read_at,
                front_end_lost,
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

fn failed<W: Write>(
    lines: &mut CaptureLines<W>,
    error: &CaptureError,
    at_frame: Option<u64>,
) -> u8 {
    lines.failed(error, at_frame, clock_pair());
    FAILED
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Args, FrontFlags, RecordArgs};
    use crate::scripted::{BEAMS_KEY, CANCELLED_KEY, FRONT_ROLES, SharedBuf};
    use crate::scripted::{
        BOOT_ID, CLOCK_ID, EPOCH_ID, FakeOut, MemDest, MemDir, OutWrite, Pace, Paced, RECORD_ID,
        STREAM_KEY, Scripted, TWO, Turn, cut_short_state, die, dir_record, file_samples,
        flex_location, loaded, loaded_at, mem_record, no_front, overrun, plays_of, recording_for,
        recording_read_as, spoken,
    };
    use crate::scripted::{COMMIT, MEM_DIR, POD_ID, unreached};
    use aec_beams_front_end::FrontArgs;
    use std::sync::mpsc;

    use audio_input::{ChannelRole, SampleFormat};
    use block_relay::Handed;
    use capture_recorder::{RecordDir, STOP_BOUND};
    use event_lines::Lines;
    use frame_log::CutShortWhy;
    use frame_log::capture_stream::{MIN_FILE_BYTES, Recording};
    use front_end_lines::Detail;
    use serde_json::Value;
    use xvf_device_state::DeviceReading;

    const ROLES: [ChannelRole; 6] = [
        ChannelRole::Beam { index: 0 },
        ChannelRole::Beam { index: 1 },
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
        ChannelRole::Microphone { index: 2 },
        ChannelRole::Microphone { index: 3 },
    ];

    fn spec() -> StreamSpec<'static> {
        StreamSpec::new(16_000, SampleFormat::S16Le, &ROLES).unwrap()
    }

    /// Event lines that set `stop` once `count` lines of `event` are written:
    /// `null` delivers without pacing, so a run on it is bounded by what it
    /// has written. With `drained`, before it sets `stop` it waits until the
    /// [`Paced`] consumer counting there has been handed the `frames` the
    /// last line of `event` states, or has ended: written on the capture's
    /// thread, that line is the capture's position, every frame before it
    /// already offered.
    struct StopAfter<'a> {
        written: Vec<u8>,
        event: &'static str,
        count: usize,
        stop: &'a AtomicBool,
        drained: Option<Pace>,
    }

    impl Write for StopAfter<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            let lines = parsed(&self.written);
            let seen: Vec<&Value> = lines
                .iter()
                .filter(|line| line["event"] == self.event)
                .collect();
            if seen.len() >= self.count {
                if let Some(pace) = &self.drained {
                    let frames = seen[seen.len() - 1]["frames"]
                        .as_u64()
                        .unwrap_or_else(|| panic!("{} states its frames", self.event));
                    pace.wait_until(|s| s.frames >= frames || s.ended);
                }
                self.stop.store(true, Ordering::SeqCst);
            }
            Ok(())
        }
    }

    fn parsed(written: &[u8]) -> Vec<Value> {
        std::str::from_utf8(written)
            .expect("lines are UTF-8")
            .lines()
            .map(|line| serde_json::from_str(line).expect("a line is JSON"))
            .collect()
    }

    fn events(lines: &[Value]) -> Vec<&str> {
        lines.iter().map(|l| l["event"].as_str().unwrap()).collect()
    }

    /// A capture recorded in memory, for a run that is not about its
    /// recording.
    fn in_memory(recording: Recording) -> Record<MemDir> {
        mem_record(&MemDest::new(), recording, capture_recorder::STOP_BOUND)
    }

    /// [`in_memory`], for the capture on `null`.
    fn null_in_memory(capture: &Capture<'_>) -> Record<MemDir> {
        in_memory(recording_for(capture.opened(), &ROLES))
    }

    /// A capture that plays nothing.
    fn no_play() -> Option<&'static mut Plays<FakeOut>> {
        None
    }

    #[test]
    fn a_capture_on_null_states_its_grant_its_levels_and_its_end() {
        let stop = AtomicBool::new(false);
        let mut lines = CaptureLines::new(Lines::new(
            "flex_capture",
            StopAfter {
                written: Vec::new(),
                event: "capture_level",
                count: 3,
                stop: &stop,
                drained: None,
            },
        ));
        let mut levels = [ChannelLevel::default(); 6];
        let mut capture = Capture::open_device("null", spec()).expect("null opens");
        let record = null_in_memory(&capture);
        let status = run(
            &mut capture,
            &mut levels,
            &stop,
            &mut lines,
            record,
            no_play(),
            no_front(),
        );
        assert_eq!(status, 0);
        let lines = parsed(&lines.into_inner().written);

        let started = &lines[0];
        assert_eq!(started["event"], "capture_started");
        assert_eq!(started["device"], "null");
        assert_eq!(started["granted"]["rate_hz"], 16_000);
        assert_eq!(started["granted"]["format"], "s16_le");
        assert_eq!(started["granted"]["channels"], 6);
        assert_eq!(started["granted"]["period_frames"], 320);
        assert_eq!(started["granted"]["buffer_frames"], 320 * 16);
        let roles: Vec<&str> = started["roles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.as_str().unwrap())
            .collect();
        assert_eq!(roles, ["beam0", "beam1", "mic0", "mic1", "mic2", "mic3"]);

        let level_lines: Vec<&Value> = lines
            .iter()
            .filter(|l| l["event"] == "capture_level")
            .collect();
        assert_eq!(level_lines.len(), 3);
        let mut last_frames = 0;
        for level in &level_lines {
            let channels: Vec<&str> = level["channels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["role"].as_str().unwrap())
                .collect();
            assert_eq!(channels, roles);
            let frames = level["frames"].as_u64().unwrap();
            assert!(frames > last_frames, "{frames} after {last_frames}");
            assert!(frames >= 160_000, "an interval is ten seconds of frames");
            last_frames = frames;
        }

        let stopped = lines.last().unwrap();
        assert_eq!(stopped["event"], "capture_stopped");
        assert!(stopped["frames"].as_u64().unwrap() >= last_frames);
        // `null` delivers without pacing, faster than the writer may take it:
        // the only gaps are blocks the recorder dropped, none the stream's.
        let gaps: Vec<&Value> = lines
            .iter()
            .filter(|l| l["event"] == "capture_gap")
            .collect();
        assert!(
            gaps.iter().all(|g| g["cause"] == "writer_backlog"),
            "{gaps:?}"
        );
        assert_eq!(stopped["gaps"], gaps.len());
    }

    #[test]
    fn a_capture_told_to_stop_before_its_loop_is_an_empty_stopped_log() {
        let stop = AtomicBool::new(true);
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let mut levels = [ChannelLevel::default(); 6];
        let mut capture = Capture::open_device("null", spec()).expect("null opens");
        let reading = DeviceReading {
            usb: Some(flex_location()),
            state: cut_short_state(CutShortWhy::Stopped),
        };
        let record = in_memory(recording_read_as(capture.opened(), &ROLES, reading));
        let status = run(
            &mut capture,
            &mut levels,
            &stop,
            &mut lines,
            record,
            no_play(),
            no_front(),
        );
        assert_eq!(status, 0);
        let lines = parsed(&lines.into_inner());
        assert_eq!(events(&lines), ["capture_started", "capture_stopped"]);
        assert_eq!(lines[0]["device_state"]["why"], "stopped");
        assert_eq!(lines[1]["frames"], 0);
        assert_eq!(lines[1]["gaps"], 0);
    }

    #[test]
    fn a_device_that_will_not_open_is_one_failed_line_and_exit_1() {
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let status = opened(Capture::open_device("no_such_pcm", spec()), &mut lines).err();
        assert_eq!(status, Some(1));
        let lines = parsed(&lines.into_inner());
        assert_eq!(events(&lines), ["capture_failed"]);
        assert_eq!(lines[0]["reason"], "open");
        assert!(lines[0]["at_frame"].is_null());
        assert!(
            lines[0]["detail"].as_str().unwrap().contains("no_such_pcm"),
            "{}",
            lines[0]
        );
    }

    // ── On a scripted stream ─────────────────────────────────────────────────

    fn scripted<'a>(stop: &'a AtomicBool, script: Vec<Turn>) -> Scripted<'a> {
        crate::scripted::scripted(stop, &TWO, SampleFormat::S16Le, script)
    }

    fn block(frames: usize) -> Turn {
        Turn::Period { frames, backlog: 0 }
    }

    /// Runs `stream`, reading `stop`, to its end; returns the exit status and
    /// the lines.
    fn run_scripted(mut stream: Scripted<'_>, stop: &AtomicBool) -> (u8, Vec<Value>) {
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let mut levels = [ChannelLevel::default(); 2];
        let record = in_memory(stream.recording());
        let status = run(
            &mut stream,
            &mut levels,
            stop,
            &mut lines,
            record,
            no_play(),
            no_front(),
        );
        (status, parsed(&lines.into_inner()))
    }

    #[test]
    fn a_stream_that_will_not_start_is_one_failed_line_with_no_frame_and_exit_1() {
        let stop = AtomicBool::new(false);
        let mut stream = scripted(&stop, vec![block(20)]);
        stream.start_fails = true;
        let (status, lines) = run_scripted(stream, &stop);
        assert_eq!(status, 1);
        assert_eq!(events(&lines), ["capture_failed"]);
        assert_eq!(lines[0]["reason"], "stream_died");
        assert!(lines[0]["at_frame"].is_null(), "{}", lines[0]);
        assert!(
            lines[0]["detail"]
                .as_str()
                .unwrap()
                .contains("would not start"),
            "{}",
            lines[0]
        );
    }

    #[test]
    fn a_stream_that_stalls_mid_capture_fails_at_its_position_with_exit_1() {
        let stop = AtomicBool::new(false);
        let stalled = CaptureError::Stalled {
            waited_ms: 2000,
            timeouts: 20,
        };
        let stream = scripted(&stop, vec![block(20), block(20), Turn::Fail(stalled)]);
        let (status, lines) = run_scripted(stream, &stop);
        assert_eq!(status, 1);
        assert_eq!(events(&lines), ["capture_started", "capture_failed"]);
        assert_eq!(lines[1]["reason"], "stream_died");
        assert_eq!(lines[1]["at_frame"], 40);
    }

    #[test]
    fn a_stream_that_will_not_stop_fails_at_its_position_with_exit_1() {
        let stop = AtomicBool::new(false);
        let mut stream = scripted(&stop, vec![block(20)]);
        stream.stop_fails = true;
        let (status, lines) = run_scripted(stream, &stop);
        assert_eq!(status, 1);
        assert_eq!(events(&lines), ["capture_started", "capture_failed"]);
        assert_eq!(lines[1]["at_frame"], 20);
        assert!(
            lines[1]["detail"]
                .as_str()
                .unwrap()
                .contains("would not stop"),
            "{}",
            lines[1]
        );
    }

    #[test]
    fn a_gap_is_its_own_line_and_the_level_line_counts_it() {
        let stop = AtomicBool::new(false);
        // The interval is 10 000 frames at 1 kHz: the second block reaches it.
        let stream = scripted(&stop, vec![block(6000), overrun(), block(6000)]);
        let (status, lines) = run_scripted(stream, &stop);
        assert_eq!(status, 0);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "capture_gap",
                "capture_level",
                "capture_stopped"
            ]
        );
        assert_eq!(lines[1]["at_frame"], 6000);
        assert_eq!(lines[2]["frames"], 12_000);
        assert_eq!(lines[2]["gaps"], 1);
        assert_eq!(lines[3]["frames"], 12_000);
        assert_eq!(lines[3]["gaps"], 1);
    }

    // ── Recorded ─────────────────────────────────────────────────────────────

    #[test]
    fn a_recorded_capture_names_its_log_on_every_line_and_the_log_holds_the_stream() {
        let stop = AtomicBool::new(false);
        let mut stream = scripted(&stop, vec![block(20), block(20), overrun(), block(20)]);
        let dir = tempfile::tempdir().unwrap();
        let (record, path) = dir_record(dir.path(), stream.recording());
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let mut levels = [ChannelLevel::default(); 2];
        let status = run(
            &mut stream,
            &mut levels,
            &stop,
            &mut lines,
            record,
            no_play(),
            no_front(),
        );
        let lines = parsed(&lines.into_inner());

        assert_eq!(status, 0);
        assert_eq!(
            events(&lines),
            ["capture_started", "capture_gap", "capture_stopped"]
        );
        assert!(
            lines.iter().all(|l| l["record_id"] == RECORD_ID),
            "{lines:?}"
        );
        assert_eq!(lines[0]["dir"], dir.path().to_str().unwrap());
        assert_eq!(
            lines[0]["file"],
            path.file_name().unwrap().to_str().unwrap()
        );
        assert_eq!(lines[1]["at_frame"], 40);
        assert_eq!(lines[2]["frames"], 60);
        assert_eq!(lines[2]["gaps"], 1);

        let summary = frame_log_file::summarize(&path).unwrap();
        assert_eq!(summary.record_id.as_deref(), Some(RECORD_ID));
        assert_eq!(summary.frames_delivered, 60);
        assert_eq!(summary.frames_recorded, 60);
        assert_eq!(summary.blocks, Some(3));
        let losses: Vec<_> = summary
            .discontinuities
            .iter()
            .map(|d| (d.kind, d.at_frame))
            .collect();
        assert_eq!(losses, [("loss", 40)]);
        let end = summary.end.unwrap();
        assert_eq!(end.reason, StreamEndReason::Stopped);
        assert_eq!(end.at_frame, 60);
        assert_eq!(end.detail, "told to stop");
        assert_eq!(summary.tail.verdict, "ended");
        assert_eq!(
            summary.header["capture"]["timebase"],
            serde_json::json!({
                "stream_key": STREAM_KEY, "clock_id": CLOCK_ID,
                "epoch": {"id": format!("{EPOCH_ID:016x}"),
                          "first_seen_wall_us": 1_794_000_000_000_000_u64},
                "host_boot_id": BOOT_ID
            })
        );
    }

    #[test]
    fn a_recording_refused_at_its_start_is_one_failed_line_naming_no_record() {
        let stop = AtomicBool::new(false);
        let stream = scripted(&stop, vec![block(20)]);
        let dir = tempfile::tempdir().unwrap();
        let mut recording = stream.recording();
        // A layout of three names for two channels: a hello cannot state it.
        recording.layout.push("mic2".to_owned());
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let status = match open_record(
            RecordDir::open(dir.path()).unwrap(),
            Limits::new(MIN_FILE_BYTES, 2 * MIN_FILE_BYTES).unwrap(),
            recording,
            STOP_BOUND,
            &mut lines,
        ) {
            Ok(_) => panic!("the series opened"),
            Err(status) => status,
        };
        let lines = parsed(&lines.into_inner());

        assert_eq!(status, 1);
        assert_eq!(events(&lines), ["capture_failed"]);
        assert_eq!(lines[0]["reason"], "params");
        assert!(lines[0].get("record_id").is_none(), "{}", lines[0]);
        assert!(lines[0]["at_frame"].is_null(), "{}", lines[0]);
        // Refused before any file is created.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    // ── Playing ──────────────────────────────────────────────────────────────

    /// Runs `stream` to its end with `plays`, not recorded; returns the exit
    /// status and the lines.
    fn run_playing(
        mut stream: Scripted<'_>,
        stop: &AtomicBool,
        plays: &mut Plays<FakeOut>,
    ) -> (u8, Vec<Value>) {
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let mut levels = [ChannelLevel::default(); 2];
        let record = in_memory(stream.recording());
        let status = run(
            &mut stream,
            &mut levels,
            stop,
            &mut lines,
            record,
            Some(plays),
            no_front(),
        );
        (status, parsed(&lines.into_inner()))
    }

    fn blocks(n: usize) -> Vec<Turn> {
        (0..n).map(|_| block(20)).collect()
    }

    #[test]
    fn a_play_s_lines_come_between_the_capture_s_in_order() {
        let stop = AtomicBool::new(false);
        let mut plays = plays_of(Some(loaded(30, vec![0])), None, FakeOut::default());
        let (status, lines) = run_playing(scripted(&stop, blocks(4)), &stop, &mut plays);
        assert_eq!(status, STOPPED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "playback_started",
                "playback_ended",
                "capture_stopped"
            ]
        );
        assert_eq!(
            lines[1]["at_frame"], 20,
            "the first step follows the first turn"
        );
        assert_eq!(lines[1]["frames"], 30);
        assert_eq!(lines[2]["reason"], "played");
        assert_eq!(lines[2]["frames"], 30);
        assert_eq!(lines[2]["at_frame"], 40);
        assert_eq!(plays.out().written, file_samples(30));
        assert_eq!(plays.out().stops, 0);
    }

    #[test]
    fn a_text_s_lines_come_between_the_capture_s_in_order() {
        let stop = AtomicBool::new(false);
        let mut plays = plays_of(None, Some(spoken(30, vec![0])), FakeOut::default());
        let (status, lines) = run_playing(scripted(&stop, blocks(4)), &stop, &mut plays);
        assert_eq!(status, STOPPED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "playback_started",
                "playback_ended",
                "capture_stopped"
            ]
        );
        assert_eq!(lines[1]["source"], "speech");
        assert_eq!(lines[1]["text"], "Hello there.");
        assert_eq!(lines[1]["at_frame"], 20);
        assert_eq!(lines[1]["frames"], 30);
        assert_eq!(lines[2]["reason"], "played");
        assert_eq!(lines[2]["frames"], 30);
        assert_eq!(lines[2]["at_frame"], 40);
        assert_eq!(plays.out().written.len(), 60);
    }

    #[test]
    fn a_play_starts_at_its_position_and_not_before() {
        let stop = AtomicBool::new(false);
        let mut out = FakeOut::default();
        out.drains.extend([Ok(audio_output::Drained::Playing)]);
        let mut plays = plays_of(Some(loaded(10, vec![60])), None, out);
        let (status, lines) = run_playing(scripted(&stop, blocks(6)), &stop, &mut plays);
        assert_eq!(status, STOPPED);
        let started = lines
            .iter()
            .find(|l| l["event"] == "playback_started")
            .unwrap();
        assert_eq!(started["at_frame"], 60);
    }

    #[test]
    fn two_plays_are_numbered_and_each_ends_played() {
        let stop = AtomicBool::new(false);
        let mut plays = plays_of(Some(loaded(10, vec![0, 60])), None, FakeOut::default());
        let (status, lines) = run_playing(scripted(&stop, blocks(6)), &stop, &mut plays);
        assert_eq!(status, STOPPED);
        let plays_lines: Vec<(&str, u64, u64)> = lines
            .iter()
            .filter(|l| l.get("play").is_some())
            .map(|l| {
                (
                    l["event"].as_str().unwrap(),
                    l["play"].as_u64().unwrap(),
                    l["at_frame"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            plays_lines,
            [
                ("playback_started", 1, 20),
                ("playback_ended", 1, 40),
                ("playback_started", 2, 60),
                ("playback_ended", 2, 80),
            ]
        );
        assert_eq!(plays.out().written.len(), 40);
    }

    #[test]
    fn an_underrun_is_a_line_and_counted_on_the_play_s_end() {
        let stop = AtomicBool::new(false);
        let mut out = FakeOut::default();
        out.writes.extend([OutWrite::Take(10), OutWrite::Underrun]);
        let mut plays = plays_of(Some(loaded(30, vec![0])), None, out);
        let (status, lines) = run_playing(scripted(&stop, blocks(5)), &stop, &mut plays);
        assert_eq!(status, STOPPED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "playback_started",
                "playback_underrun",
                "playback_ended",
                "capture_stopped"
            ]
        );
        assert_eq!(lines[2]["frames_taken"], 10);
        assert_eq!(lines[2]["underruns"], 1);
        assert_eq!(lines[3]["underruns"], 1);
        assert_eq!(lines[3]["reason"], "played");
        assert_eq!(plays.out().written, file_samples(30));
    }

    #[test]
    fn a_stop_mid_play_ends_the_play_stopped_before_the_capture_and_exits_0() {
        let stop = AtomicBool::new(false);
        let mut out = FakeOut::default();
        out.writes.extend([OutWrite::Take(20); 10]);
        let mut plays = plays_of(Some(loaded(1000, vec![0])), None, out);
        let (status, lines) = run_playing(scripted(&stop, blocks(3)), &stop, &mut plays);
        assert_eq!(status, STOPPED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "playback_started",
                "playback_ended",
                "capture_stopped"
            ]
        );
        assert_eq!(lines[2]["reason"], "stopped");
        // Three blocks and the turn that finds the script spent: four writes.
        assert_eq!(lines[2]["frames"], 80);
        assert_eq!(lines[2]["at_frame"], 60);
        assert_eq!(plays.out().stops, 1);
    }

    #[test]
    fn a_dead_playback_stream_stops_the_capture_and_exits_1() {
        let stop = AtomicBool::new(false);
        let mut out = FakeOut::default();
        out.writes
            .extend([OutWrite::Take(20), OutWrite::Fatal("the device went away")]);
        let mut plays = plays_of(Some(loaded(100, vec![0])), None, out);
        let mut stream = scripted(&stop, blocks(10));
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let mut levels = [ChannelLevel::default(); 2];
        let record = in_memory(stream.recording());
        let status = run(
            &mut stream,
            &mut levels,
            &stop,
            &mut lines,
            record,
            Some(&mut plays),
            no_front(),
        );
        let lines = parsed(&lines.into_inner());
        assert_eq!(status, FAILED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "playback_started",
                "playback_failed",
                "capture_stopped"
            ]
        );
        assert_eq!(lines[2]["reason"], "stream_died");
        assert_eq!(lines[2]["detail"], "the device went away");
        assert_eq!(lines[2]["frames"], 20);
        assert_eq!(lines[2]["at_frame"], 40);
        assert_eq!(lines[3]["frames"], 40);
        assert!(stream.stopped, "the capture was stopped");
        assert!(!stop.load(Ordering::SeqCst), "the loop ended on its own");
    }

    #[test]
    fn a_capture_that_dies_mid_play_stops_the_play_then_fails() {
        let stop = AtomicBool::new(false);
        let mut out = FakeOut::default();
        out.writes.extend([OutWrite::Take(20); 10]);
        let mut plays = plays_of(Some(loaded(1000, vec![0])), None, out);
        let (status, lines) = run_playing(
            scripted(&stop, vec![block(20), block(20), die()]),
            &stop,
            &mut plays,
        );
        assert_eq!(status, FAILED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "playback_started",
                "playback_ended",
                "capture_failed"
            ]
        );
        assert_eq!(lines[2]["reason"], "stopped");
        assert_eq!(lines[2]["frames"], 40);
        assert_eq!(lines[3]["reason"], "stream_died");
        assert_eq!(plays.out().stops, 1);
    }

    #[test]
    fn a_whole_run_on_null_plays_and_records_until_told_to_stop() {
        let stop = AtomicBool::new(false);
        let mut lines = CaptureLines::new(Lines::new(
            "flex_capture",
            StopAfter {
                written: Vec::new(),
                event: "playback_ended",
                count: 1,
                stop: &stop,
                drained: None,
            },
        ));
        let mut levels = [ChannelLevel::default(); 6];
        let mut capture = Capture::open_device("null", spec()).expect("null opens for capture");
        let playback = alsa_pcm::Playback::open_device("null", crate::play::spec(16_000))
            .expect("null opens for playback");
        let opened = playback.opened().clone();
        let schedule =
            crate::play::Schedule::of(Some(loaded_at(16_000, 1600, vec![0])), None).unwrap();
        let mut plays = Plays::new(schedule, playback, opened);
        let dir = tempfile::tempdir().unwrap();
        let (record, path) = dir_record(dir.path(), recording_for(capture.opened(), &ROLES));
        let status = run(
            &mut capture,
            &mut levels,
            &stop,
            &mut lines,
            record,
            Some(&mut plays),
            no_front(),
        );
        assert_eq!(status, STOPPED);
        let lines = parsed(&lines.into_inner().written);
        // `null` delivers without pacing, so the capture may also report
        // itself late; the play's lines and the capture's ends are what count.
        let kept: Vec<&Value> = lines
            .iter()
            .filter(|l| l["event"] != "capture_late")
            .collect();
        let kept_events: Vec<&str> = kept.iter().map(|l| l["event"].as_str().unwrap()).collect();
        assert_eq!(
            kept_events,
            [
                "capture_started",
                "playback_started",
                "playback_ended",
                "capture_stopped"
            ]
        );
        assert_eq!(kept[0]["record_id"], RECORD_ID);
        assert_eq!(kept[1]["device"], "null");
        assert_eq!(kept[1]["granted"]["channels"], 2);
        assert_eq!(kept[1]["granted"]["rate_hz"], 16_000);
        assert_eq!(kept[2]["reason"], "played");
        assert_eq!(kept[2]["frames"], 1600);
        let summary = frame_log_file::summarize(&path).unwrap();
        let end = summary.end.unwrap();
        assert_eq!(end.reason, StreamEndReason::Stopped);
        assert_eq!(end.detail, "told to stop");
        assert_eq!(summary.tail.verdict, "ended");
        assert_eq!(
            summary.frames_delivered,
            kept[3]["frames"].as_u64().unwrap()
        );
    }

    const NULL_FRONT_ROLES: [ChannelRole; 3] = [
        ChannelRole::PlaybackReference,
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
    ];

    #[test]
    fn the_front_end_runs_on_a_real_pcm_s_blocks_into_its_lines_file() {
        let dir = tempfile::tempdir().unwrap();
        let lines_out = dir.path().join("front.jsonl");
        // `null` delivers without pacing: a queue longer than the run holds
        // every block, so none is not taken.
        let queue_blocks = 2000;
        let front_args = FrontArgs {
            cancelled_stream_key: CANCELLED_KEY,
            beams_stream_key: BEAMS_KEY,
            canceller_partitions: 1,
            canceller_drift: 0.99999,
            array_mics: 2,
            array_spacing_frames: 1.54,
            beam_angles_deg: vec![30.0, 150.0],
            retain_frames: 16_000,
            reference_block_frames: 256,
            reference_floor: 0.0,
            lines: Detail::Summary,
            lines_out: lines_out.to_str().unwrap().to_owned(),
        };
        let args = Args {
            card: "null".to_owned(),
            rate_hz: 16_000,
            format: SampleFormat::S16Le,
            roles: NULL_FRONT_ROLES.to_vec(),
            op_all: None,
            record: RecordArgs {
                dir: MEM_DIR.to_owned(),
                limits: unreached(),
                pod_id: POD_ID.to_owned(),
                build_commit: COMMIT.to_owned(),
                stream_key: STREAM_KEY,
                clock_id: CLOCK_ID,
            },
            play: None,
            say: None,
            front: Some(FrontFlags {
                args: front_args.clone(),
                queue_blocks,
                wake: None,
            }),
        };
        let built = crate::front::build(&args, &front_args, None).expect("the front end builds");
        let file =
            front_end_lines::open_lines_out(&front_args.lines_out).expect("the lines file opens");
        // The queue takes every block, so each reaches the consumer without a
        // later offer; the stop waits until every one has, and the stop's
        // bound has nothing left to drain.
        let pace = Pace::open();
        let front = Front::new(
            built,
            brenn_stage::EpochId(EPOCH_ID),
            queue_blocks,
            Lines::new("flex_capture", file),
        )
        .wrapped(|inner| Paced {
            inner,
            pace: pace.clone(),
        });
        let stop = AtomicBool::new(false);
        let mut lines = CaptureLines::new(Lines::new(
            "flex_capture",
            StopAfter {
                written: Vec::new(),
                event: "capture_level",
                count: 1,
                stop: &stop,
                drained: Some(pace),
            },
        ));
        let mut levels = [ChannelLevel::default(); NULL_FRONT_ROLES.len()];
        let mut capture = Capture::open_device("null", args.spec()).expect("null opens");
        let record = in_memory(recording_for(capture.opened(), &NULL_FRONT_ROLES));
        let status = run(
            &mut capture,
            &mut levels,
            &stop,
            &mut lines,
            record,
            no_play(),
            Some(front),
        );
        let lines = parsed(&lines.into_inner().written);
        assert_eq!(status, STOPPED, "{lines:?}");

        let started = of(&lines, "front_end_started");
        assert_eq!(started.len(), 1, "{lines:?}");
        let started = started[0];
        assert_eq!(started["clock_id"], CLOCK_ID);
        assert_eq!(started["nominal_rate_hz"], 16_000);
        assert_eq!(started["epoch_id"], EPOCH_HEX);
        assert_eq!(
            started["streams"],
            serde_json::json!({"captured": STREAM_KEY, "cancelled": CANCELLED_KEY,
                               "beams": BEAMS_KEY})
        );
        assert_eq!(started["canceller"]["mics"], 2);
        assert_eq!(started["canceller"]["partitions"], 1);
        assert_eq!(started["canceller"]["drift"], 0.99999);
        assert_eq!(started["array"]["mics"], 2);
        assert_eq!(
            started["beams"]["angles_deg"],
            serde_json::json!([30.0, 150.0])
        );
        assert_eq!(started["retain_frames"], 16_000);
        assert_eq!(started["queue_blocks"], 2000);
        assert_eq!(started["lines_out"], lines_out.to_str().unwrap());
        assert!(of(&lines, "front_end_failed").is_empty(), "{lines:?}");
        let stopped = of(&lines, "front_end_stopped");
        assert_eq!(stopped.len(), 1, "{lines:?}");
        assert_eq!(stopped[0]["end"], "stopped");
        assert_eq!(stopped[0]["blocks_not_taken"], 0);
        assert_eq!(stopped[0]["frames_not_taken"], 0);
        let captured_frames = lines.last().unwrap()["frames"].as_u64().unwrap();
        assert!(captured_frames >= 160_000, "{captured_frames}");

        let front_lines = parsed(&std::fs::read(&lines_out).unwrap());
        let times = of(&front_lines, "front_end_time");
        assert!(!times.is_empty(), "{front_lines:?}");
        for t in &times {
            assert_eq!(t["stream_key"], STREAM_KEY);
            assert_eq!(t["epoch_id"], EPOCH_HEX);
        }
        let blocks: u64 = times.iter().map(|t| t["blocks"].as_u64().unwrap()).sum();
        let frames: u64 = times.iter().map(|t| t["frames"].as_u64().unwrap()).sum();
        assert_eq!(blocks, stopped[0]["blocks_offered"].as_u64().unwrap());
        assert_eq!(frames, captured_frames, "every frame captured reached it");
        assert!(of(&front_lines, "front_end_discontinuity").is_empty());
        let depths = of(&front_lines, "front_end_depth");
        assert!(!depths.is_empty(), "{front_lines:?}");
        for d in &depths {
            assert_eq!(d["stream_key"], STREAM_KEY);
            assert_eq!(d["epoch_id"], EPOCH_HEX);
        }
    }

    fn front_scripted<'a>(stop: &'a AtomicBool, script: Vec<Turn>) -> Scripted<'a> {
        crate::scripted::scripted(stop, &FRONT_ROLES, SampleFormat::S16Le, script)
    }

    /// Runs `stream` with `front` behind it into `record`; returns the exit
    /// status and the process's lines.
    fn run_fronted<S: SeriesDir, K: Consumer>(
        stream: &mut Scripted<'_>,
        stop: &AtomicBool,
        record: Record<S>,
        front: Front<K>,
    ) -> (u8, Vec<Value>) {
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let mut levels = [ChannelLevel::default(); FRONT_ROLES.len()];
        let status = run(
            stream,
            &mut levels,
            stop,
            &mut lines,
            record,
            no_play(),
            Some(front),
        );
        (status, parsed(&lines.into_inner()))
    }

    fn of<'a>(lines: &'a [Value], event: &str) -> Vec<&'a Value> {
        lines.iter().filter(|l| l["event"] == event).collect()
    }

    const EPOCH_HEX: &str = "0123456789abcdef";

    #[test]
    fn a_front_end_runs_behind_the_capture_and_writes_its_lines_to_its_own_writer() {
        let stop = AtomicBool::new(false);
        let mut stream = front_scripted(&stop, blocks(60));
        let record = in_memory(stream.recording());
        let out = SharedBuf::default();
        let front = crate::scripted::front(100, Detail::Messages, out.clone());
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        assert_eq!(status, STOPPED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "front_end_started",
                "front_end_stopped",
                "capture_stopped"
            ]
        );
        let started = &lines[1];
        assert_eq!(started["clock_id"], CLOCK_ID);
        assert_eq!(started["nominal_rate_hz"], 1000);
        assert_eq!(started["epoch_id"], EPOCH_HEX);
        assert_eq!(
            started["streams"],
            serde_json::json!({"captured": STREAM_KEY, "cancelled": CANCELLED_KEY,
                               "beams": BEAMS_KEY})
        );
        assert_eq!(started["canceller"]["mics"], 2);
        assert_eq!(started["canceller"]["partitions"], 1);
        assert_eq!(started["canceller"]["drift"], 0.99);
        assert_eq!(started["array"]["mics"], 2);
        assert_eq!(started["beams"]["angles_deg"], serde_json::json!([90.0]));
        assert_eq!(started["retain_frames"], 1000);
        assert_eq!(started["queue_blocks"], 100);
        assert_eq!(started["lines"], "messages");
        assert_eq!(started["lines_out"], "scripted.jsonl");
        let stopped = &lines[2];
        assert_eq!(stopped["blocks_offered"], 60);
        assert_eq!(stopped["blocks_not_taken"], 0);
        assert_eq!(stopped["frames_not_taken"], 0);
        assert_eq!(stopped["end"], "stopped");
        assert!(stopped["detail"].is_null());

        let front_lines = parsed(&out.bytes());
        let observations = of(&front_lines, "front_end_observation");
        // 1200 frames hold four of the canceller's blocks of 256.
        assert_eq!(observations.len(), 4 * 2, "{front_lines:?}");
        for (i, o) in observations.iter().enumerate() {
            assert_eq!(o["stream_key"], STREAM_KEY);
            assert_eq!(o["epoch_id"], EPOCH_HEX);
            assert_eq!(o["mic"], i % 2);
            assert_eq!(o["start_frame"], 256 * (i / 2) as u64);
            assert_eq!(o["end_frame"], 256 * (i / 2 + 1) as u64);
        }
        let depths = of(&front_lines, "front_end_depth");
        assert_eq!(depths.len(), 2, "one interval, closed at the finish");
        for (mic, d) in depths.iter().enumerate() {
            assert_eq!(d["mic"], mic);
            assert_eq!(d["stream_key"], STREAM_KEY);
            assert_eq!(d["epoch_id"], EPOCH_HEX);
            assert_eq!(
                (d["start_frame"].as_u64(), d["end_frame"].as_u64()),
                (Some(0), Some(1024))
            );
        }
        let times = of(&front_lines, "front_end_time");
        assert_eq!(times.len(), 1, "{front_lines:?}");
        assert_eq!(times[0]["stream_key"], STREAM_KEY);
        assert_eq!(times[0]["epoch_id"], EPOCH_HEX);
        assert_eq!(times[0]["blocks"], 60);
        assert_eq!(times[0]["frames"], 1200);
        assert!(of(&front_lines, "front_end_discontinuity").is_empty());
        assert!(
            front_lines
                .iter()
                .all(|l| !l["event"].as_str().unwrap().starts_with("capture_")),
            "the capture's lines are not the front end's"
        );
    }

    #[test]
    fn summary_lines_leave_out_the_observations() {
        let stop = AtomicBool::new(false);
        let mut stream = front_scripted(&stop, blocks(60));
        let record = in_memory(stream.recording());
        let out = SharedBuf::default();
        let front = crate::scripted::front(100, Detail::Summary, out.clone());
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        assert_eq!(status, STOPPED);
        assert_eq!(of(&lines, "front_end_started")[0]["lines"], "summary");
        let front_lines = parsed(&out.bytes());
        assert!(of(&front_lines, "front_end_observation").is_empty());
        assert_eq!(of(&front_lines, "front_end_depth").len(), 2);
        assert_eq!(of(&front_lines, "front_end_time").len(), 1);
    }

    #[test]
    fn a_capture_gap_reaches_the_front_end_with_its_address_and_cause() {
        let stop = AtomicBool::new(false);
        let mut script = blocks(10);
        script.push(overrun());
        script.extend(blocks(10));
        let mut stream = front_scripted(&stop, script);
        let record = in_memory(stream.recording());
        let out = SharedBuf::default();
        let front = crate::scripted::front(100, Detail::Summary, out.clone());
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        assert_eq!(status, STOPPED);
        assert_eq!(of(&lines, "capture_gap").len(), 1);
        let front_lines = parsed(&out.bytes());
        let breaks = of(&front_lines, "front_end_discontinuity");
        assert_eq!(breaks.len(), 1, "{front_lines:?}");
        let d = breaks[0];
        assert_eq!(d["stream_key"], STREAM_KEY);
        assert_eq!(d["epoch_id"], EPOCH_HEX);
        assert_eq!(d["at_frame"], 200);
        assert!(d["frames"].is_null(), "an overrun is a break: {d}");
        assert_eq!(d["cause"], "overrun");
        assert_eq!(of(&lines, "front_end_stopped")[0]["blocks_offered"], 20);
    }

    /// A consumer that fails on the block after `blocks` blocks.
    struct FailAfter<K> {
        inner: K,
        blocks: u64,
    }

    impl<K: Consumer> Consumer for FailAfter<K> {
        type Error = String;

        fn handed(&mut self, handed: Handed<'_>) -> Result<(), String> {
            if matches!(handed, Handed::Block(_)) {
                if self.blocks == 0 {
                    return Err("scripted: the front end failed".to_owned());
                }
                self.blocks -= 1;
            }
            self.inner.handed(handed).map_err(|e| e.to_string())
        }

        fn spent(&mut self, frames: u64, spent_us: u64) {
            self.inner.spent(frames, spent_us);
        }

        fn finish(&mut self) {
            self.inner.finish();
        }
    }

    #[test]
    fn a_front_end_that_fails_does_not_stop_the_capture_or_its_record_and_exits_1() {
        let stop = AtomicBool::new(false);
        let mut stream = front_scripted(&stop, blocks(30));
        let dir = tempfile::tempdir().unwrap();
        let (record, path) = dir_record(dir.path(), stream.recording());
        let out = SharedBuf::default();
        let front = crate::scripted::front(100, Detail::Summary, out.clone())
            .wrapped(|inner| FailAfter { inner, blocks: 3 });
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        assert_eq!(status, FAILED);
        let kept: Vec<&str> = events(&lines)
            .into_iter()
            .filter(|e| *e != "front_end_failed")
            .collect();
        assert_eq!(
            kept,
            [
                "capture_started",
                "front_end_started",
                "front_end_stopped",
                "capture_stopped"
            ]
        );
        let failed = of(&lines, "front_end_failed");
        assert_eq!(failed.len(), 1, "{lines:?}");
        assert_eq!(failed[0]["detail"], "scripted: the front end failed");
        let at = failed[0]["at_frame"].as_u64().unwrap();
        assert!(
            (80..=600).contains(&at),
            "seen after the failing block: {at}"
        );
        let stopped = of(&lines, "front_end_stopped")[0];
        assert_eq!(stopped["end"], "failed");
        assert_eq!(stopped["detail"], "scripted: the front end failed");
        assert_eq!(stopped["blocks_offered"], 30);
        assert_eq!(lines.last().unwrap()["frames"], 600);

        let summary = frame_log_file::summarize(&path).unwrap();
        assert_eq!(summary.frames_recorded, 600);
        assert_eq!(summary.blocks, Some(30));
        assert!(
            summary.front_end_losses.is_empty(),
            "{:?}",
            summary.front_end_losses
        );
        let end = summary.end.unwrap();
        assert_eq!(end.reason, StreamEndReason::Stopped);
        assert_eq!(end.detail, "told to stop");
        assert_eq!(summary.tail.verdict, "ended");
    }

    /// Asserts that the recording at `path` holds every one of `blocks`
    /// blocks of 20 frames, no loss, and its end as told to stop.
    fn assert_recorded_whole(path: &std::path::Path, blocks: u64) {
        let summary = frame_log_file::summarize(path).unwrap();
        assert_eq!(summary.frames_recorded, 20 * blocks);
        assert_eq!(summary.blocks, Some(blocks));
        assert!(summary.discontinuities.is_empty(), "{summary:?}");
        assert!(
            summary.front_end_losses.is_empty(),
            "{:?}",
            summary.front_end_losses
        );
        let end = summary.end.unwrap();
        assert_eq!(end.reason, StreamEndReason::Stopped);
        assert_eq!(end.detail, "told to stop");
        assert_eq!(summary.tail.verdict, "ended");
    }

    #[test]
    fn a_front_end_that_will_not_start_is_said_once_and_the_capture_goes_on_and_exits_1() {
        let stop = AtomicBool::new(false);
        let mut stream = front_scripted(&stop, blocks(30));
        let dir = tempfile::tempdir().unwrap();
        let (record, path) = dir_record(dir.path(), stream.recording());
        let out = SharedBuf::default();
        // The relay refuses a queue below its least, whatever that is.
        let front = crate::scripted::front(
            block_relay::MIN_QUEUE_BLOCKS - 1,
            Detail::Summary,
            out.clone(),
        );
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        assert_eq!(status, FAILED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "front_end_started",
                "front_end_failed",
                "front_end_stopped",
                "capture_stopped"
            ]
        );
        let failed = &lines[2];
        assert_eq!(failed["at_frame"], 0);
        let detail = failed["detail"].as_str().unwrap();
        assert!(
            detail.starts_with("the front end's thread would not start: "),
            "{detail}"
        );
        let stopped = &lines[3];
        assert_eq!(stopped["end"], "failed");
        assert_eq!(stopped["detail"], detail);
        assert_eq!(stopped["blocks_offered"], 0);
        assert_eq!(stopped["blocks_not_taken"], 0);
        assert_eq!(stopped["frames_not_taken"], 0);
        assert_eq!(lines[4]["frames"], 600);
        assert!(out.bytes().is_empty(), "no consumer ran");
        assert_recorded_whole(&path, 30);
    }

    /// A consumer that holds the block after `blocks` blocks until the sender
    /// of `release` is dropped, then fails on it when `fails`.
    struct HeldAt<K> {
        inner: K,
        blocks: u64,
        release: mpsc::Receiver<()>,
        fails: bool,
    }

    impl<K: Consumer> Consumer for HeldAt<K> {
        type Error = String;

        fn handed(&mut self, handed: Handed<'_>) -> Result<(), String> {
            if matches!(handed, Handed::Block(_)) {
                if self.blocks == 0 {
                    let _ = self.release.recv();
                    if self.fails {
                        return Err("scripted: the front end failed".to_owned());
                    }
                }
                self.blocks = self.blocks.saturating_sub(1);
            }
            self.inner.handed(handed).map_err(|e| e.to_string())
        }

        fn spent(&mut self, frames: u64, spent_us: u64) {
            self.inner.spent(frames, spent_us);
        }

        fn finish(&mut self) {
            self.inner.finish();
        }
    }

    #[test]
    fn a_front_end_that_never_returns_is_stopped_stalled_and_the_capture_exits_1() {
        let stop = AtomicBool::new(false);
        let mut stream = front_scripted(&stop, blocks(10));
        let dir = tempfile::tempdir().unwrap();
        let (mut record, path) = dir_record(dir.path(), stream.recording());
        record.stop_bound = Duration::from_secs(1);
        let out = SharedBuf::default();
        let (release, held) = mpsc::channel();
        let front =
            crate::scripted::front(100, Detail::Summary, out.clone()).wrapped(|inner| HeldAt {
                inner,
                blocks: 0,
                release: held,
                fails: false,
            });
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        // The consumer's thread, left to itself, ends.
        drop(release);
        assert_eq!(status, FAILED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "front_end_started",
                "front_end_stopped",
                "capture_stopped"
            ]
        );
        let stopped = &lines[2];
        assert_eq!(stopped["end"], "stalled");
        assert!(stopped["detail"].is_null());
        assert_eq!(stopped["blocks_offered"], 10);
        assert_eq!(stopped["blocks_not_taken"], 0);
        assert_eq!(lines[3]["frames"], 200);
        assert_recorded_whole(&path, 10);
    }

    #[test]
    fn a_front_end_failure_first_seen_at_the_finish_is_said_once_at_the_capture_s_end() {
        let stop = AtomicBool::new(false);
        let mut stream = front_scripted(&stop, blocks(30));
        let (release, held) = mpsc::channel();
        // The last block's failure is let go only once the capture is
        // stopped, after the last turn's look at the relay.
        stream.on_stop = Some(Box::new(move || drop(release)));
        let dir = tempfile::tempdir().unwrap();
        let (record, path) = dir_record(dir.path(), stream.recording());
        let out = SharedBuf::default();
        let front =
            crate::scripted::front(100, Detail::Summary, out.clone()).wrapped(|inner| HeldAt {
                inner,
                blocks: 29,
                release: held,
                fails: true,
            });
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        assert_eq!(status, FAILED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "front_end_started",
                "front_end_failed",
                "front_end_stopped",
                "capture_stopped"
            ]
        );
        let failed = &lines[2];
        assert_eq!(failed["at_frame"], 600);
        assert_eq!(failed["detail"], "scripted: the front end failed");
        let stopped = &lines[3];
        assert_eq!(stopped["end"], "failed");
        assert_eq!(stopped["detail"], "scripted: the front end failed");
        assert_eq!(stopped["blocks_offered"], 30);
        assert_eq!(lines[4]["frames"], 600);
        assert_recorded_whole(&path, 30);
    }
}
