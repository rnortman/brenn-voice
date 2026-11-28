//! The wiring: a capture stream's turns to its event lines, its levels and,
//! when it is recorded, its recorder.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use alsa_pcm::{Capture, CaptureError, Captured, ClockPair, Opened, clock_pair};
use audio_input::{ChannelLevel, LevelMeter, StreamSpec};
use capture_lines::{CaptureLines, FailReason, Recorded};
use capture_recorder::{Destination, Offered, RecordEnd, Recorder, StreamEnd};
use frame_log::capture_stream::Recording;
use wire_frames::wide::StreamEndReason;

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

/// A capture's recording: the log's destination, what its header states, the
/// path `capture_started` names, and the bound on the recorder's end.
pub struct Record<D> {
    pub dest: D,
    pub recording: Recording,
    pub path: String,
    pub stop_bound: Duration,
}

/// Starts `capture` and turns it until `stop` is set, a turn fails or the
/// recorder ends the log itself, writing its events to `lines` and its levels
/// every [`LEVEL_INTERVAL_SECONDS`] into `levels`, one per channel of its
/// stream. `stop` is read before each turn. Given a `record`, every block and
/// gap is offered to a recorder writing its log, and the log is ended after
/// the stream is stopped. Returns the exit status: [`STOPPED`] after
/// `capture_stopped`, [`FAILED`] after `capture_failed`. The stream stays open
/// for the caller.
pub fn run<'s, S: Stream<'s>, W: Write, D: Destination>(
    capture: &mut S,
    levels: &mut [ChannelLevel],
    stop: &AtomicBool,
    lines: &mut CaptureLines<W>,
    record: Option<Record<D>>,
) -> u8 {
    let spec = capture.spec();
    let interval_frames = u64::from(spec.rate_hz()) * LEVEL_INTERVAL_SECONDS;
    let mut meter =
        LevelMeter::new(levels, &spec, interval_frames).expect("one level per channel of spec");
    let started_at = match capture.start() {
        Ok(at) => at,
        Err(e) => return failed(lines, &e, None),
    };
    let mut recorder = match record {
        None => {
            lines.started(capture.opened(), &spec, started_at, None);
            None
        }
        Some(record) => match Recorder::start(
            record.dest,
            &record.recording,
            started_at,
            clock_pair,
            record.stop_bound,
        ) {
            Ok(recorder) => {
                let recorded = Recorded {
                    record_id: &record.recording.record_id,
                    path: &record.path,
                };
                lines.started(capture.opened(), &spec, started_at, Some(recorded));
                Some(recorder)
            }
            Err(e) => {
                // The refusal is the capture's one terminal line, whatever
                // stopping the stream comes to.
                let _ = capture.stop();
                lines.failed_as(FailReason::from(&e), &e.to_string(), None, clock_pair());
                return FAILED;
            }
        },
    };
    let mut turn_failed = None;
    while !stop.load(Ordering::SeqCst) && !recorder.as_ref().is_some_and(Recorder::writer_ended) {
        let interval_done = match capture.turn() {
            Ok(captured) => turned(&captured, recorder.as_mut(), lines, &mut meter),
            Err(e) => {
                turn_failed = Some(e);
                break;
            }
        };
        if let Some((backlog_frames, read_at)) = interval_done {
            lines.level(
                capture.position(),
                backlog_frames,
                capture.gaps() + recorder.as_ref().map_or(0, Recorder::backlog_gaps),
                spec.roles(),
                meter.levels(),
                read_at,
            );
            meter.reset();
        }
    }
    let ended = match turn_failed {
        // A recorded stream is stopped before its log is ended; the failed
        // turn is what the capture reports.
        Some(e) => {
            if recorder.is_some() {
                let _ = capture.stop();
            }
            Err(e)
        }
        None => capture.stop(),
    };
    let position = capture.position();
    let gaps = capture.gaps() + recorder.as_ref().map_or(0, Recorder::backlog_gaps);
    let record_end = recorder.map(|recorder| {
        let end = (!recorder.writer_ended()).then(|| match &ended {
            Ok(()) => StreamEnd {
                reason: StreamEndReason::Stopped,
                at_frame: position,
                at: clock_pair(),
                detail: "told to stop".to_owned(),
            },
            Err(e) => StreamEnd {
                reason: StreamEndReason::StreamDied,
                at_frame: position,
                at: clock_pair(),
                detail: e.to_string(),
            },
        });
        recorder.finish(end, &mut |gap| lines.backlog_gap(gap))
    });
    // The record's failure is the line's reason; a failed stream is named in its
    // detail.
    if let Some((failure, detail)) = record_end.as_ref().and_then(RecordEnd::failure) {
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
            STOPPED
        }
        Err(e) => failed(lines, &e, Some(position)),
    }
}

/// One turn's lines, its offer to the recorder and its levels. A block the
/// recorder dropped is shown to `lines` as dropped; one it could no longer
/// take, after the writer ended the log, is shown to neither. Every block is
/// metered: the levels are the stream's. Returns the backlog and time of a
/// block that completes an interval.
fn turned<W: Write>(
    captured: &Captured<'_>,
    recorder: Option<&mut Recorder>,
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
            let offered = recorder.map(|r| {
                r.block(block, *backlog_frames, *read_at, &mut |gap| {
                    lines.backlog_gap(gap)
                })
            });
            match offered {
                None | Some(Offered::Queued) => lines.captured(captured),
                Some(Offered::Dropped) => lines.dropped(),
                Some(Offered::WriterGone) => {}
            }
            meter
                .add(block)
                .expect("a block of the meter's own stream")
                .then_some((*backlog_frames, *read_at))
        }
        Captured::Gap { gap, detail, at } => {
            lines.captured(captured);
            if let Some(r) = recorder {
                r.gap(gap, detail, *at, &mut |gap| lines.backlog_gap(gap));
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
    use crate::scripted::{RECORD_ID, Scripted, TWO, Turn, overrun};
    use audio_input::{ChannelRole, SampleFormat};
    use event_lines::Lines;
    use frame_log_file::LogFile;
    use serde_json::Value;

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

    /// Event lines that set `stop` once `levels` `capture_level` lines are
    /// written: `null` delivers without pacing, so a run on it is bounded by
    /// what it has written.
    struct StopAfterLevels<'a> {
        written: Vec<u8>,
        levels: usize,
        stop: &'a AtomicBool,
    }

    impl Write for StopAfterLevels<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            let seen = parsed(&self.written)
                .iter()
                .filter(|line| line["event"] == "capture_level")
                .count();
            if seen >= self.levels {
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

    /// A capture that is not recorded.
    fn no_record() -> Option<Record<LogFile>> {
        None
    }

    #[test]
    fn a_capture_on_null_states_its_grant_its_levels_and_its_end() {
        let stop = AtomicBool::new(false);
        let mut lines = CaptureLines::new(Lines::new(
            "flex_capture",
            StopAfterLevels {
                written: Vec::new(),
                levels: 3,
                stop: &stop,
            },
        ));
        let mut levels = [ChannelLevel::default(); 6];
        let mut capture = Capture::open_device("null", spec()).expect("null opens");
        let status = run(&mut capture, &mut levels, &stop, &mut lines, no_record());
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
        assert_eq!(stopped["gaps"], 0);
        assert!(
            !events(&lines).contains(&"capture_gap"),
            "{:?}",
            events(&lines)
        );
    }

    #[test]
    fn a_capture_told_to_stop_before_its_loop_is_an_empty_stopped_log() {
        let stop = AtomicBool::new(true);
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let mut levels = [ChannelLevel::default(); 6];
        let mut capture = Capture::open_device("null", spec()).expect("null opens");
        let status = run(&mut capture, &mut levels, &stop, &mut lines, no_record());
        assert_eq!(status, 0);
        let lines = parsed(&lines.into_inner());
        assert_eq!(events(&lines), ["capture_started", "capture_stopped"]);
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
        let status = run(&mut stream, &mut levels, stop, &mut lines, no_record());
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
        let path = dir.path().join("a.flog");
        let record = Record {
            dest: capture_recorder::create(&path).unwrap(),
            recording: stream.recording(),
            path: path.to_string_lossy().into_owned(),
            stop_bound: capture_recorder::STOP_BOUND,
        };
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let mut levels = [ChannelLevel::default(); 2];
        let status = run(&mut stream, &mut levels, &stop, &mut lines, Some(record));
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
        assert_eq!(lines[0]["path"], path.to_str().unwrap());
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
    }

    #[test]
    fn a_recording_refused_at_its_start_is_one_failed_line_naming_no_record() {
        let stop = AtomicBool::new(false);
        let mut stream = scripted(&stop, vec![block(20)]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.flog");
        let mut recording = stream.recording();
        // A layout of three names for two channels: a hello cannot state it.
        recording.layout.push("mic2".to_owned());
        let record = Record {
            dest: capture_recorder::create(&path).unwrap(),
            recording,
            path: path.to_string_lossy().into_owned(),
            stop_bound: capture_recorder::STOP_BOUND,
        };
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let mut levels = [ChannelLevel::default(); 2];
        let status = run(&mut stream, &mut levels, &stop, &mut lines, Some(record));
        let lines = parsed(&lines.into_inner());

        assert_eq!(status, 1);
        assert_eq!(events(&lines), ["capture_failed"]);
        assert_eq!(lines[0]["reason"], "params");
        assert!(lines[0].get("record_id").is_none(), "{}", lines[0]);
        assert!(lines[0]["at_frame"].is_null(), "{}", lines[0]);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
    }
}
