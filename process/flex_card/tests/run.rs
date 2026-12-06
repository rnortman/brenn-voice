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
use capture_recorder::{RecordDir, STOP_BOUND, SeriesDir};
use event_lines::Lines;
use flex_card::{
    Announce, Beside, FAILED, Front, Halt, OnEnd, Record, RelayArgs, open_record, opened, run,
};
use frame_log::CutShortWhy;
use frame_log::capture_stream::{Limits, MIN_FILE_BYTES, Recording};
use recorded_series::parsed;
use scripted_card::{
    BOOT_ID, CLOCK_ID, EPOCH_ID, MemDest, MemDir, RECORD_ID, STREAM_KEY, Scripted, TWO, Turn, act,
    cut_short_state, dir_record, flex_location, mem_record, no_front, no_play, overrun,
    recording_for, recording_read_as,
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
    assert_eq!(status, 0);
    let lines = parsed(&lines.into_inner());
    assert_eq!(events(&lines), ["capture_started", "capture_stopped"]);
    assert_eq!(lines[0]["device_state"]["why"], "stopped");
    assert_eq!(lines[1]["frames"], 0);
    assert_eq!(lines[1]["gaps"], 0);
}

#[test]
fn a_device_that_will_not_open_is_one_failed_line_and_exit_1() {
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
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
    scripted_card::scripted(stop, &TWO, SampleFormat::S16Le, script)
}

fn block(frames: usize) -> Turn {
    Turn::Period { frames, backlog: 0 }
}

fn blocks(n: usize) -> Vec<Turn> {
    (0..n).map(|_| block(20)).collect()
}

/// Runs `stream`, reading `stop`, to its end; returns the exit status and the
/// lines.
fn run_scripted(mut stream: Scripted<'_>, stop: &AtomicBool) -> (u8, Vec<Value>) {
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
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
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
    assert_eq!(status, FAILED);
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

/// Runs `stream` with `front` behind it into `record`; returns the exit
/// status and the lines.
fn run_fronted<S: SeriesDir, K: Consumer>(
    stream: &mut Scripted<'_>,
    stop: &AtomicBool,
    record: Record<S>,
    front: Front<K, Started>,
) -> (u8, Vec<Value>) {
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
/// Returns the exit status and the lines.
fn failing_front_under(on_end: OnEnd) -> (u8, Vec<Value>) {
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

#[test]
fn a_front_end_under_stop_that_fails_stops_the_capture_on_the_turn_that_finds_it() {
    let (status, lines) = failing_front_under(OnEnd::Stop);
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
    assert_eq!(lines[2]["at_frame"], 120);
    assert_eq!(lines[2]["detail"], "scripted: the front end failed");
    assert_eq!(lines[3]["end"], "failed");
    assert_eq!(lines[4]["frames"], 120);
}

#[test]
fn the_same_front_end_under_go_on_leaves_the_capture_running() {
    let (status, lines) = failing_front_under(OnEnd::GoOn);
    assert_eq!(status, FAILED);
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
/// given up at 3 blocks not taken: blocks 1 and 2 are queued and blocks 3 to
/// 5 not taken, so the sixth block reaches the bound. Returns the exit
/// status, the lines and how long the run took.
fn blocked_front_under(on_end: OnEnd) -> (u8, Vec<Value>, std::time::Duration) {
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
    let (status, lines, took) = blocked_front_under(OnEnd::Stop);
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
    assert_eq!(lines[2]["at_frame"], 120);
    assert_eq!(lines[2]["detail"], STALL_DETAIL);
    assert_eq!(lines[3]["end"], "stalled");
    assert_eq!(lines[3]["blocks_offered"], 6);
    assert_eq!(lines[3]["blocks_not_taken"], 3);
    assert_eq!(lines[3]["frames_not_taken"], 60);
    assert_eq!(lines[4]["frames"], 120);
    // The finish did not wait for the thread, which was held throughout.
    assert!(took < STOP_BOUND, "{took:?}");
}

#[test]
fn a_held_front_end_under_go_on_is_given_up_and_the_capture_goes_on() {
    let (status, lines, took) = blocked_front_under(OnEnd::GoOn);
    assert_eq!(status, FAILED);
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
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        assert_eq!(status, FAILED, "{on_end:?}");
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
