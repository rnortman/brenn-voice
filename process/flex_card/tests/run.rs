//! The capture loop's cases: a capture on `null` and on a scripted stream,
//! recorded in memory or in a directory, with a step beside it and a
//! consumer behind it that are the tests' own.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use alsa_pcm::{Capture, CaptureError};
use audio_input::{ChannelLevel, ChannelRole, SampleFormat, StreamSpec};
use block_relay::{Consumer, Handed};
use capture_lines::CaptureLines;
use capture_lines::FailReason;
use capture_recorder::{RecordDir, STOP_BOUND, SeriesDir};
use event_lines::Lines;
use flex_card::{
    Announce, Beside, Ended, FAILED, Failure, Front, Halt, OnEnd, Record, RelayArgs, open_record,
    opened, run,
};
use frame_log::CutShortWhy;
use frame_log::capture_stream::{Limits, MIN_FILE_BYTES, Recording};
use recorded_series::parsed;
use scripted_card::{
    BOOT_ID, CLOCK_ID, EPOCH_ID, MemDest, MemDir, RECORD_ID, STREAM_KEY, Scripted, TWO, Turn, act,
    cut_short_state, dir_record, flex_location, held_writer, mem_record, no_front, no_play,
    overrun, periods, recording_for, recording_read_as,
};
use serde_json::Value;
use wire_frames::wide::StreamEndReason;
use xvf_device_state::DeviceReading;

/// The program these tests' lines name.
const PROGRAM: &str = "flex_card";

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
/// `null` delivers without pacing, so a run on it is bounded by what it has
/// written.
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
        let lines = parsed(&self.written);
        let seen = lines.iter().filter(|line| line["event"] == self.event);
        if seen.count() >= self.count {
            self.stop.store(true, Ordering::SeqCst);
        }
        Ok(())
    }
}

fn events(lines: &[Value]) -> Vec<&str> {
    lines.iter().map(|l| l["event"].as_str().unwrap()).collect()
}

fn of<'a>(lines: &'a [Value], event: &str) -> Vec<&'a Value> {
    lines.iter().filter(|l| l["event"] == event).collect()
}

/// A capture recorded in memory, for a run that is not about its recording.
fn in_memory(recording: Recording) -> Record<MemDir> {
    mem_record(&MemDest::new(), recording, STOP_BOUND)
}

/// [`in_memory`], for the capture on `null`.
fn null_in_memory(capture: &Capture<'_>) -> Record<MemDir> {
    in_memory(recording_for(capture.opened(), &ROLES))
}

#[test]
fn a_capture_on_null_states_its_grant_its_levels_and_its_end() {
    let stop = AtomicBool::new(false);
    let mut lines = CaptureLines::new(Lines::new(
        PROGRAM,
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
        no_front(),
    );
    assert_eq!(status, Ended::default());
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
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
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
    assert_eq!(status, Ended::default());
    let lines = parsed(&lines.into_inner());
    assert_eq!(events(&lines), ["capture_started", "capture_stopped"]);
    assert_eq!(lines[0]["device_state"]["why"], "stopped");
    assert_eq!(lines[1]["frames"], 0);
    assert_eq!(lines[1]["gaps"], 0);
}

#[test]
fn a_device_that_will_not_open_is_one_failed_line_and_exit_1() {
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
    let failure = opened(Capture::open_device("no_such_pcm", spec()), &mut lines)
        .err()
        .expect("no such PCM opens");
    let lines = parsed(&lines.into_inner());
    assert_eq!(events(&lines), ["capture_failed"]);
    assert_eq!(lines[0]["reason"], "open");
    assert!(lines[0]["at_frame"].is_null());
    assert!(
        lines[0]["detail"].as_str().unwrap().contains("no_such_pcm"),
        "{}",
        lines[0]
    );
    assert_eq!(capture_failure(&lines[0]), failure);
    assert_eq!(Ended::on(failure).status(), FAILED);
}

/// The [`Failure::Capture`] a `capture_failed` line states.
fn capture_failure(line: &Value) -> Failure {
    let reason = line["reason"].as_str().unwrap();
    Failure::Capture {
        reason: [
            FailReason::NoCard,
            FailReason::AmbiguousCard,
            FailReason::Open,
            FailReason::Params,
            FailReason::Destination,
            FailReason::StreamDied,
            FailReason::DestinationFull,
            FailReason::WriteFailed,
            FailReason::WriteStalled,
            FailReason::RollFailed,
            FailReason::PruneFailed,
        ]
        .into_iter()
        .find(|r| r.name() == reason)
        .expect("a reason the lines state"),
        detail: line["detail"].as_str().unwrap().to_owned(),
    }
}

// ── On a scripted stream ─────────────────────────────────────────────────

fn scripted<'a>(stop: &'a AtomicBool, script: Vec<Turn>) -> Scripted<'a> {
    scripted_card::scripted(stop, &TWO, SampleFormat::S16Le, script)
}

fn block(frames: usize) -> Turn {
    Turn::Period { frames, backlog: 0 }
}

fn blocks(n: usize) -> Vec<Turn> {
    (0..n).map(|_| block(20)).collect()
}

/// Runs `stream`, reading `stop`, to its end; returns how it ended and the
/// lines.
fn run_scripted(mut stream: Scripted<'_>, stop: &AtomicBool) -> (Ended, Vec<Value>) {
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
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
    let (ended, lines) = run_scripted(stream, &stop);
    assert_eq!(ended.status(), FAILED);
    assert_eq!(events(&lines), ["capture_failed"]);
    assert_eq!(ended, Ended::on(capture_failure(&lines[0])));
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
    let (ended, lines) = run_scripted(stream, &stop);
    assert_eq!(ended.status(), FAILED);
    assert_eq!(events(&lines), ["capture_started", "capture_failed"]);
    assert_eq!(ended, Ended::on(capture_failure(&lines[1])));
    assert_eq!(lines[1]["reason"], "stream_died");
    assert_eq!(lines[1]["at_frame"], 40);
}

#[test]
fn a_stream_that_will_not_stop_fails_at_its_position_with_exit_1() {
    let stop = AtomicBool::new(false);
    let mut stream = scripted(&stop, vec![block(20)]);
    stream.stop_fails = true;
    let (ended, lines) = run_scripted(stream, &stop);
    assert_eq!(ended.status(), FAILED);
    assert_eq!(events(&lines), ["capture_started", "capture_failed"]);
    assert_eq!(ended, Ended::on(capture_failure(&lines[1])));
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
    let (ended, lines) = run_scripted(stream, &stop);
    assert_eq!(ended, Ended::default());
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
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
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

    assert_eq!(status, Ended::default());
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
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
    let failure = match open_record(
        RecordDir::open(dir.path()).unwrap(),
        Limits::new(MIN_FILE_BYTES, 2 * MIN_FILE_BYTES).unwrap(),
        recording,
        STOP_BOUND,
        &mut lines,
    ) {
        Ok(_) => panic!("the series opened"),
        Err(failure) => failure,
    };
    let lines = parsed(&lines.into_inner());

    assert_eq!(events(&lines), ["capture_failed"]);
    assert_eq!(failure, capture_failure(&lines[0]));
    assert_eq!(lines[0]["reason"], "params");
    assert!(lines[0].get("record_id").is_none(), "{}", lines[0]);
    assert!(lines[0]["at_frame"].is_null(), "{}", lines[0]);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

// ── Beside and behind ────────────────────────────────────────────────────

/// A step beside the capture that halts it at its `halts_at`th step, and
/// counts its steps and stops.
struct HaltsAt {
    halts_at: u32,
    steps: u32,
    stops: u32,
}

impl Beside for HaltsAt {
    fn step<W: Write>(&mut self, _: u64, _: &mut Lines<W>) -> Result<(), Halt> {
        self.steps += 1;
        if self.steps == self.halts_at {
            return Err(Halt {
                after: "the scripted step halted".to_owned(),
            });
        }
        Ok(())
    }

    fn stop<W: Write>(&mut self, _: u64, _: &mut Lines<W>) -> Result<(), Halt> {
        self.stops += 1;
        Ok(())
    }
}

#[test]
fn a_step_beside_that_halts_stops_the_capture_with_its_reason_and_exits_1() {
    let stop = AtomicBool::new(false);
    let mut stream = scripted(&stop, blocks(30));
    let dir = tempfile::tempdir().unwrap();
    let (record, path) = dir_record(dir.path(), stream.recording());
    let mut beside = HaltsAt {
        halts_at: 5,
        steps: 0,
        stops: 0,
    };
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
    let mut levels = [ChannelLevel::default(); TWO.len()];
    let status = run(
        &mut stream,
        &mut levels,
        &stop,
        &mut lines,
        record,
        Some(&mut beside),
        no_front(),
    );
    let lines = parsed(&lines.into_inner());
    assert_eq!(
        status,
        Ended::on(Failure::Halted {
            after: "the scripted step halted".to_owned()
        })
    );
    assert_eq!(status.status(), FAILED);
    assert_eq!(events(&lines), ["capture_started", "capture_stopped"]);
    assert_eq!(lines[1]["frames"], 100);
    assert_eq!((beside.steps, beside.stops), (5, 1));
    let end = frame_log_file::summarize(&path).unwrap().end.unwrap();
    assert_eq!(end.reason, StreamEndReason::Stopped);
    assert_eq!(end.detail, "stopped after the scripted step halted");
}

/// A consumer that takes every item and does nothing with it.
struct Takes;

impl Consumer for Takes {
    type Error = String;

    fn handed(&mut self, _: Handed<'_>) -> Result<(), String> {
        Ok(())
    }

    fn spent(&mut self, _: u64, _: u64) {}

    fn finish(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// Opening lines of one `front_end_started`, stating the queue.
struct Started;

impl Announce for Started {
    fn started<W: Write>(&self, queue_blocks: usize, lines: &mut Lines<W>) {
        lines.emit(
            "front_end_started",
            &serde_json::json!({ "queue_blocks": queue_blocks }),
        );
    }
}

/// `consumer` behind a queue of 100 blocks, given up at a stall no test of
/// it reaches, under `on_end`.
fn behind<K>(consumer: K, on_end: OnEnd) -> Front<K, Started> {
    Front {
        consumer,
        relay: RelayArgs {
            queue_blocks: 100,
            stall_frames: u64::MAX,
        },
        announcement: Started,
        on_end,
    }
}

/// Runs `stream` with `front` behind it into `record`; returns how it ended
/// and the lines.
fn run_fronted<S: SeriesDir, K: Consumer>(
    stream: &mut Scripted<'_>,
    stop: &AtomicBool,
    record: Record<S>,
    front: Front<K, Started>,
) -> (Ended, Vec<Value>) {
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
    let mut levels = [ChannelLevel::default(); TWO.len()];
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

/// A consumer that fails on the block after its first `blocks`.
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

    fn finish(&mut self) -> Result<(), String> {
        self.inner.finish().map_err(|e| e.to_string())
    }
}

/// [`FailAfter`], which says on `dropped` when the relay's thread drops it:
/// after that thread has sent its end.
struct FailsAndSays<K> {
    inner: FailAfter<K>,
    dropped: mpsc::Sender<()>,
}

impl<K: Consumer> Consumer for FailsAndSays<K> {
    type Error = String;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), String> {
        self.inner.handed(handed)
    }

    fn spent(&mut self, frames: u64, spent_us: u64) {
        self.inner.spent(frames, spent_us);
    }

    fn finish(&mut self) -> Result<(), String> {
        self.inner.finish()
    }
}

impl<K> Drop for FailsAndSays<K> {
    fn drop(&mut self) {
        let _ = self.dropped.send(());
    }
}

/// A capture of 30 blocks whose consumer, under `on_end`, fails on its fourth
/// block; the sixth turn comes only after the relay's thread has ended.
/// Returns how it ended and the lines.
fn failing_front_under(on_end: OnEnd) -> (Ended, Vec<Value>) {
    let stop = AtomicBool::new(false);
    let (dropped, gone) = mpsc::channel();
    let mut script = blocks(5);
    script.push(act(move || {
        gone.recv().expect("the consumer is dropped once");
    }));
    script.extend(blocks(25));
    let mut stream = scripted(&stop, script);
    let record = in_memory(stream.recording());
    let consumer = FailsAndSays {
        inner: FailAfter {
            inner: Takes,
            blocks: 3,
        },
        dropped,
    };
    run_fronted(&mut stream, &stop, record, behind(consumer, on_end))
}

const FAILED_DETAIL: &str = "scripted: the front end failed";

/// A [`Failure::FrontEnd`].
fn front_failure(stalled: bool, detail: &str) -> Failure {
    Failure::FrontEnd {
        stalled,
        detail: detail.to_owned(),
    }
}

#[test]
fn a_front_end_under_stop_that_fails_stops_the_capture_on_the_turn_that_finds_it() {
    let (ended, lines) = failing_front_under(OnEnd::Stop);
    assert_eq!(ended, Ended::on(front_failure(false, FAILED_DETAIL)));
    assert_eq!(ended.status(), FAILED);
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
    assert_eq!(lines[2]["at_frame"], 120);
    assert_eq!(lines[2]["detail"], "scripted: the front end failed");
    assert_eq!(lines[3]["end"], "failed");
    assert_eq!(lines[4]["frames"], 120);
}

#[test]
fn the_same_front_end_under_go_on_leaves_the_capture_running() {
    let (ended, lines) = failing_front_under(OnEnd::GoOn);
    assert_eq!(ended, Ended::on(front_failure(false, FAILED_DETAIL)));
    assert_eq!(of(&lines, "front_end_failed")[0]["at_frame"], 120);
    assert_eq!(lines.last().unwrap()["event"], "capture_stopped");
    assert_eq!(lines.last().unwrap()["frames"], 600);
}

/// A consumer that says on `entered` when it is first handed something, then
/// waits in that call until `release` is dropped.
struct Blocks {
    entered: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}

impl Consumer for Blocks {
    type Error = String;

    fn handed(&mut self, _: Handed<'_>) -> Result<(), String> {
        let _ = self.entered.send(());
        let _ = self.release.recv();
        Ok(())
    }

    fn spent(&mut self, _: u64, _: u64) {}

    fn finish(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// A capture of 30 blocks of 20 frames whose consumer, under `on_end`, is
/// held in its first block for the whole run, behind a queue of 2 blocks and
/// given up at 3 blocks dropped: blocks 2 and 3 are queued, block 4 is
/// dropped with the queue full and blocks 5 and 6 catching up behind its
/// notice, which reaches the bound. Returns how it ended, the lines and how
/// long the run took.
fn blocked_front_under(on_end: OnEnd) -> (Ended, Vec<Value>, std::time::Duration) {
    let stop = AtomicBool::new(false);
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel::<()>();
    let mut script = blocks(1);
    script.push(act(move || {
        entered
            .recv()
            .expect("the consumer is handed the first block");
    }));
    script.extend(blocks(29));
    let mut stream = scripted(&stop, script);
    let record = in_memory(stream.recording());
    let front = Front {
        consumer: Blocks {
            entered: entered_tx,
            release: release_rx,
        },
        relay: RelayArgs {
            queue_blocks: 2,
            stall_frames: 60,
        },
        announcement: Started,
        on_end,
    };
    let before = std::time::Instant::now();
    let (status, lines) = run_fronted(&mut stream, &stop, record, front);
    let took = before.elapsed();
    drop(release);
    (status, lines, took)
}

const STALL_DETAIL: &str = "the front end did not keep up: no block was taken for it for 60 \
                            frames of the capture; its thread is left to itself";

#[test]
fn a_held_front_end_under_stop_is_given_up_and_stops_the_capture() {
    let (ended, lines, took) = blocked_front_under(OnEnd::Stop);
    assert_eq!(ended, Ended::on(front_failure(true, STALL_DETAIL)));
    assert_eq!(ended.status(), FAILED);
    assert_eq!(
        events(&lines),
        [
            "capture_started",
            "front_end_started",
            "front_end_failed",
            "front_end_dropped",
            "front_end_stopped",
            "capture_stopped"
        ]
    );
    assert_eq!(lines[2]["at_frame"], 120);
    assert_eq!(lines[2]["detail"], STALL_DETAIL);
    // No interval ended: the drops are the remainder's, from the start.
    assert_eq!(lines[3]["since_frame"], 0);
    assert_eq!(lines[3]["at_frame"], 120);
    assert_eq!(lines[3]["blocks_queue_full"], 1);
    assert_eq!(lines[3]["blocks_catching_up"], 2);
    assert_eq!(lines[3]["frames"], 60);
    assert_eq!(lines[4]["end"], "stalled");
    assert_eq!(lines[4]["blocks_offered"], 6);
    assert_eq!(lines[4]["blocks_dropped_queue_full"], 1);
    assert_eq!(lines[4]["blocks_dropped_catching_up"], 2);
    assert_eq!(lines[4]["frames_dropped"], 60);
    assert_eq!(lines[5]["frames"], 120);
    // The finish did not wait for the thread, which was held throughout.
    assert!(took < STOP_BOUND, "{took:?}");
}

#[test]
fn a_held_front_end_under_go_on_is_given_up_and_the_capture_goes_on() {
    let (ended, lines, took) = blocked_front_under(OnEnd::GoOn);
    assert_eq!(ended, Ended::on(front_failure(true, STALL_DETAIL)));
    let failed = of(&lines, "front_end_failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["at_frame"], 120);
    assert_eq!(failed[0]["detail"], STALL_DETAIL);
    let stopped = of(&lines, "front_end_stopped");
    assert_eq!(stopped[0]["end"], "stalled");
    assert_eq!(stopped[0]["blocks_offered"], 30);
    assert_eq!(lines.last().unwrap()["event"], "capture_stopped");
    assert_eq!(lines.last().unwrap()["frames"], 600);
    assert!(took < STOP_BOUND, "{took:?}");
}

/// A consumer that takes every block and whose finish waits until `release`
/// is dropped.
struct HeldAtFinish {
    release: mpsc::Receiver<()>,
}

impl Consumer for HeldAtFinish {
    type Error = String;

    fn handed(&mut self, _: Handed<'_>) -> Result<(), String> {
        Ok(())
    }

    fn spent(&mut self, _: u64, _: u64) {}

    fn finish(&mut self) -> Result<(), String> {
        let _ = self.release.recv();
        Ok(())
    }
}

#[test]
fn a_halt_and_a_front_end_found_stalled_at_the_finish_are_both_how_it_ended() {
    let stop = AtomicBool::new(false);
    let mut stream = scripted(&stop, blocks(30));
    let record = mem_record(
        &MemDest::new(),
        stream.recording(),
        std::time::Duration::from_millis(50),
    );
    let (release, held) = mpsc::channel::<()>();
    let mut beside = HaltsAt {
        halts_at: 5,
        steps: 0,
        stops: 0,
    };
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
    let mut levels = [ChannelLevel::default(); TWO.len()];
    let ended = run(
        &mut stream,
        &mut levels,
        &stop,
        &mut lines,
        record,
        Some(&mut beside),
        Some(behind(HeldAtFinish { release: held }, OnEnd::GoOn)),
    );
    drop(release);
    let lines = parsed(&lines.into_inner());
    let detail = "the front end's thread did not end within 50 ms of the stop; it is left to \
                  itself";
    assert_eq!(
        ended,
        Ended {
            failures: vec![
                Failure::Halted {
                    after: "the scripted step halted".to_owned()
                },
                front_failure(true, detail),
            ]
        }
    );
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
    assert_eq!(lines[2]["detail"], detail);
    assert_eq!(lines[2]["at_frame"], 100);
    assert_eq!(lines[3]["end"], "stalled");
}

/// What runs beside that writes down, in order, each call it gets.
#[derive(Default)]
struct Told {
    calls: Vec<String>,
}

impl Beside for Told {
    fn step<W: Write>(&mut self, at_frame: u64, _: &mut Lines<W>) -> Result<(), Halt> {
        self.calls.push(format!("step {at_frame}"));
        Ok(())
    }

    fn stop<W: Write>(&mut self, at_frame: u64, _: &mut Lines<W>) -> Result<(), Halt> {
        self.calls.push(format!("stop {at_frame}"));
        Ok(())
    }

    fn dropped(&mut self, d: &front_end_lines::Dropped) {
        self.calls.push(format!(
            "dropped {} {} {} {} {}",
            d.since_frame, d.at_frame, d.blocks_queue_full, d.blocks_catching_up, d.frames
        ));
    }

    fn gaps(&mut self, since_frame: u64, at_frame: u64, gaps: u64) {
        self.calls
            .push(format!("gaps {since_frame} {at_frame} {gaps}"));
    }
}

/// The `front_end_dropped` lines' figures, as [`Told`] writes them down.
fn dropped_lines(lines: &[Value]) -> Vec<String> {
    of(lines, "front_end_dropped")
        .iter()
        .map(|l| {
            format!(
                "dropped {} {} {} {} {}",
                l["since_frame"],
                l["at_frame"],
                l["blocks_queue_full"],
                l["blocks_catching_up"],
                l["frames"]
            )
        })
        .collect()
}

/// Five blocks of 5000 frames, the interval 10 000 frames at 1 kHz, behind
/// a consumer held in its first block until the script's end, with a queue
/// of 2 blocks and no stall bound, and a gap after the fourth block: blocks
/// 2 and 3 are queued, block 4 dropped with the queue full, and block 5
/// catching up behind its notice and the gap's. The gap and the last block
/// are after the last interval.
#[test]
fn each_interval_that_dropped_is_one_line_told_beside_before_its_step() {
    let stop = AtomicBool::new(false);
    let (entered_tx, entered) = mpsc::channel();
    let (release, release_rx) = mpsc::channel::<()>();
    let mut release = Some(release);
    let mut script = vec![block(5000)];
    script.push(act(move || {
        entered
            .recv()
            .expect("the consumer is handed the first block");
    }));
    script.extend([
        block(5000),
        block(5000),
        block(5000),
        overrun(),
        block(5000),
    ]);
    script.push(act(move || drop(release.take())));
    let mut stream = scripted(&stop, script);
    let record = in_memory(stream.recording());
    let front = Front {
        consumer: Blocks {
            entered: entered_tx,
            release: release_rx,
        },
        relay: RelayArgs {
            queue_blocks: 2,
            stall_frames: u64::MAX,
        },
        announcement: Started,
        on_end: OnEnd::GoOn,
    };
    let mut beside = Told::default();
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
    let mut levels = [ChannelLevel::default(); TWO.len()];
    let status = run(
        &mut stream,
        &mut levels,
        &stop,
        &mut lines,
        record,
        Some(&mut beside),
        Some(front),
    );
    let lines = parsed(&lines.into_inner());
    assert_eq!(status, Ended::default(), "{lines:?}");
    // The first interval, ended by block 2, dropped nothing and had no gap.
    assert_eq!(
        dropped_lines(&lines),
        [
            "dropped 10000 20000 1 0 5000",
            "dropped 20000 25000 0 1 5000"
        ]
    );
    assert_eq!(
        beside.calls,
        [
            "step 5000",
            "step 10000",
            "step 15000",
            "dropped 10000 20000 1 0 5000",
            "step 20000",
            // The gap's turn.
            "step 20000",
            "step 25000",
            // The turn that finds the script spent.
            "step 25000",
            "dropped 20000 25000 0 1 5000",
            "gaps 20000 25000 1",
            "stop 25000",
        ]
    );
    let events = events(&lines);
    let last_dropped = events
        .iter()
        .rposition(|e| *e == "front_end_dropped")
        .unwrap();
    assert_eq!(events[last_dropped + 1], "front_end_stopped");
    let stopped = &of(&lines, "front_end_stopped")[0];
    assert_eq!(stopped["end"], "stopped");
    assert_eq!(stopped["blocks_dropped_queue_full"], 1);
    assert_eq!(stopped["blocks_dropped_catching_up"], 1);
    assert_eq!(stopped["frames_dropped"], 10_000);
}

#[test]
fn a_front_end_that_drops_nothing_has_no_line_and_a_gap_is_told_once() {
    let stop = AtomicBool::new(false);
    let mut stream = scripted(
        &stop,
        vec![
            block(5000),
            overrun(),
            block(5000),
            block(5000),
            block(5000),
        ],
    );
    let record = in_memory(stream.recording());
    let mut beside = Told::default();
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
    let mut levels = [ChannelLevel::default(); TWO.len()];
    let status = run(
        &mut stream,
        &mut levels,
        &stop,
        &mut lines,
        record,
        Some(&mut beside),
        Some(behind(Takes, OnEnd::GoOn)),
    );
    let lines = parsed(&lines.into_inner());
    assert_eq!(status, Ended::default(), "{lines:?}");
    assert!(of(&lines, "front_end_dropped").is_empty(), "{lines:?}");
    let told: Vec<&String> = beside
        .calls
        .iter()
        .filter(|c| !c.starts_with("step"))
        .collect();
    assert_eq!(told, ["gaps 0 10000 1", "stop 20000"]);
}

/// The recorder's writer held at its destination while its queue fills and
/// three more blocks are dropped, and let go only in the script's last
/// turn: the recorder counts the dropped blocks' gap when it drops them,
/// and writes its `capture_gap` line when the gap enters the writer's
/// queue, which may be no sooner than the recorder's finish. What runs
/// beside is told every gap counted, before its stop, and the lines number
/// the same.
#[test]
fn every_gap_the_recorder_makes_is_told_beside_before_its_stop() {
    let stop = AtomicBool::new(false);
    let dest = MemDest::new();
    let open = dest.clone();
    let script: Vec<Turn> = held_writer(&dest)
        .chain(periods(103))
        .chain([act(move || open.open())])
        .collect();
    let mut stream = scripted(&stop, script);
    let record = mem_record(&dest, stream.recording(), STOP_BOUND);
    let mut beside = Told::default();
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
    let mut levels = [ChannelLevel::default(); TWO.len()];
    let status = run(
        &mut stream,
        &mut levels,
        &stop,
        &mut lines,
        record,
        Some(&mut beside),
        no_front(),
    );
    let lines = parsed(&lines.into_inner());
    assert_eq!(status, Ended::default(), "{lines:?}");

    let gap_lines = of(&lines, "capture_gap");
    assert!(
        gap_lines.iter().any(|g| g["cause"] == "writer_backlog"),
        "{lines:?}"
    );
    let stopped = &of(&lines, "capture_stopped")[0];
    let counted = stopped["gaps"].as_u64().unwrap();
    assert_eq!(gap_lines.len() as u64, counted, "{lines:?}");

    let told: Vec<&String> = beside
        .calls
        .iter()
        .filter(|c| !c.starts_with("step"))
        .collect();
    // The held block and a hundred more fill the queue; the three after
    // them, from frame 2020, are one gap.
    assert_eq!(told, ["gaps 0 2080 1", "stop 2080"]);
    let told_gaps: u64 = told
        .iter()
        .filter_map(|c| c.strip_prefix("gaps "))
        .map(|c| c.rsplit(' ').next().unwrap().parse::<u64>().unwrap())
        .sum();
    assert_eq!(told_gaps, counted, "{told:?}");
}

/// A consumer whose finish fails.
struct FailsAtFinish<K> {
    inner: K,
}

impl<K: Consumer> Consumer for FailsAtFinish<K> {
    type Error = String;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), String> {
        self.inner.handed(handed).map_err(|e| e.to_string())
    }

    fn spent(&mut self, frames: u64, spent_us: u64) {
        self.inner.spent(frames, spent_us);
    }

    fn finish(&mut self) -> Result<(), String> {
        self.inner.finish().map_err(|e| e.to_string())?;
        Err("scripted: the finish failed".to_owned())
    }
}

/// Asserts that the recording at `path` holds every one of `blocks` blocks of
/// 20 frames, no loss, and its end as told to stop.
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
fn a_consumer_whose_finish_fails_after_a_clean_stop_is_said_at_the_end_and_exits_1() {
    for on_end in [OnEnd::GoOn, OnEnd::Stop] {
        let stop = AtomicBool::new(false);
        let mut stream = scripted(&stop, blocks(30));
        let dir = tempfile::tempdir().unwrap();
        let (record, path) = dir_record(dir.path(), stream.recording());
        let front = behind(FailsAtFinish { inner: Takes }, on_end);
        let (ended, lines) = run_fronted(&mut stream, &stop, record, front);
        assert_eq!(
            ended,
            Ended::on(front_failure(false, "scripted: the finish failed")),
            "{on_end:?}"
        );
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "front_end_started",
                "front_end_failed",
                "front_end_stopped",
                "capture_stopped"
            ],
            "{on_end:?}"
        );
        assert_eq!(lines[2]["at_frame"], 600);
        assert_eq!(lines[2]["detail"], "scripted: the finish failed");
        assert_eq!(lines[3]["end"], "failed");
        assert_eq!(lines[3]["detail"], "scripted: the finish failed");
        assert_recorded_whole(&path, 30);
    }
}
