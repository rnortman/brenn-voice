//! The wiring: a capture stream's turns to its event lines, its levels and its
//! recorder; the opening of the recorder's series in its directory, and each
//! roll and deletion of the series as an event line.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use alsa_pcm::{Capture, CaptureError, Captured, ClockPair, Opened, clock_pair};
use audio_input::{ChannelLevel, LevelMeter, StreamSpec};
use audio_output::FramesOut;
use capture_lines::{CaptureLines, FailReason, Recorded};
use capture_recorder::{Offered, Recorder, Series, SeriesDir, StreamEnd, open_series};
use frame_log::capture_stream::{Limits, Recording};
use wire_frames::wide::StreamEndReason;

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
/// the meter, and a running play is stopped before the capture is. Returns the
/// exit status: [`STOPPED`] after `capture_stopped`, [`FAILED`] after
/// `capture_failed` or `playback_failed`. The streams stay open for the
/// caller.
pub fn run<'s, C: Stream<'s>, W: Write, S: SeriesDir, O: FramesOut>(
    capture: &mut C,
    levels: &mut [ChannelLevel],
    stop: &AtomicBool,
    lines: &mut CaptureLines<W>,
    record: Record<S>,
    mut plays: Option<&mut Plays<'_, O>>,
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
    let mut recorder = match Recorder::start(record.series, started_at, record.stop_bound) {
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
    let mut turn_failed = None;
    let mut play_died = false;
    while !stop.load(Ordering::SeqCst) && !recorder.writer_ended() {
        let interval_done = match capture.turn() {
            Ok(captured) => turned(&captured, &mut recorder, lines, &mut meter),
            Err(e) => {
                turn_failed = Some(e);
                break;
            }
        };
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
            if play_died { FAILED } else { STOPPED }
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
    recorder: &mut Recorder,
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
            let offered = recorder.block(block, *backlog_frames, *read_at, &mut |gap| {
                lines.backlog_gap(gap)
            });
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
    use crate::scripted::{
        BOOT_ID, CLOCK_ID, EPOCH_ID, FakeOut, MemDest, MemDir, OutWrite, RECORD_ID, STREAM_KEY,
        Scripted, TWO, Turn, cut_short_state, die, dir_record, fake_out_opened, flex_location,
        loaded, mem_record, overrun, recording_for, recording_read_as,
    };
    use audio_input::{ChannelRole, SampleFormat};
    use capture_recorder::{RecordDir, STOP_BOUND};
    use event_lines::Lines;
    use frame_log::CutShortWhy;
    use frame_log::capture_stream::{MIN_FILE_BYTES, Recording};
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
    /// has written.
    struct StopAfter<'a> {
        written: Vec<u8>,
        event: &'static str,
        count: usize,
        stop: &'a AtomicBool,
    }

    impl Write for StopAfter<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            let seen = parsed(&self.written)
                .iter()
                .filter(|line| line["event"] == self.event)
                .count();
            if seen >= self.count {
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
    fn no_play() -> Option<&'static mut Plays<'static, FakeOut>> {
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
        plays: &mut Plays<'_, FakeOut>,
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
        );
        (status, parsed(&lines.into_inner()))
    }

    fn blocks(n: usize) -> Vec<Turn> {
        (0..n).map(|_| block(20)).collect()
    }

    #[test]
    fn a_play_s_lines_come_between_the_capture_s_in_order() {
        let stop = AtomicBool::new(false);
        let file = loaded(30, vec![0]);
        let mut plays = Plays::new(&file, FakeOut::default(), fake_out_opened());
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
        assert_eq!(plays.out().written, file.wav.samples);
        assert_eq!(plays.out().stops, 0);
    }

    #[test]
    fn a_play_starts_at_its_position_and_not_before() {
        let stop = AtomicBool::new(false);
        let file = loaded(10, vec![60]);
        let mut out = FakeOut::default();
        out.drains.extend([Ok(audio_output::Drained::Playing)]);
        let mut plays = Plays::new(&file, out, fake_out_opened());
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
        let file = loaded(10, vec![0, 60]);
        let mut plays = Plays::new(&file, FakeOut::default(), fake_out_opened());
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
        let file = loaded(30, vec![0]);
        let mut out = FakeOut::default();
        out.writes.extend([OutWrite::Take(10), OutWrite::Underrun]);
        let mut plays = Plays::new(&file, out, fake_out_opened());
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
        assert_eq!(plays.out().written, file.wav.samples);
    }

    #[test]
    fn a_stop_mid_play_ends_the_play_stopped_before_the_capture_and_exits_0() {
        let stop = AtomicBool::new(false);
        let file = loaded(1000, vec![0]);
        let mut out = FakeOut::default();
        out.writes.extend([OutWrite::Take(20); 10]);
        let mut plays = Plays::new(&file, out, fake_out_opened());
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
        let file = loaded(100, vec![0]);
        let mut out = FakeOut::default();
        out.writes
            .extend([OutWrite::Take(20), OutWrite::Fatal("the device went away")]);
        let mut plays = Plays::new(&file, out, fake_out_opened());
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
        let file = loaded(1000, vec![0]);
        let mut out = FakeOut::default();
        out.writes.extend([OutWrite::Take(20); 10]);
        let mut plays = Plays::new(&file, out, fake_out_opened());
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
            },
        ));
        let mut levels = [ChannelLevel::default(); 6];
        let mut capture = Capture::open_device("null", spec()).expect("null opens for capture");
        let playback = alsa_pcm::Playback::open_device("null", crate::play::spec(16_000))
            .expect("null opens for playback");
        let opened = playback.opened().clone();
        let file = loaded(1600, vec![0]);
        let mut plays = Plays::new(&file, playback, opened);
        let dir = tempfile::tempdir().unwrap();
        let (record, path) = dir_record(dir.path(), recording_for(capture.opened(), &ROLES));
        let status = run(
            &mut capture,
            &mut levels,
            &stop,
            &mut lines,
            record,
            Some(&mut plays),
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
}
