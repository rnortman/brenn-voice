//! A recorded capture through `run`: the scripted stream on the capture
//! accounting, recorded in a series in a temporary directory or in one whose
//! one file is a destination in memory, every log read
//! back with the walker and the summary and held to what a continuous capture
//! writes: no audio unsent or resent between segments, no break inside one,
//! and no tail but `ended`, `unterminated` or `torn`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use audio_input::{ChannelLevel, SampleFormat};
use capture_lines::CaptureLines;
use capture_recorder::{STOP_BOUND, SeriesDir};
use event_lines::Lines;
use flex_card::{Record, run};
use frame_log::capture_stream::hello_format;
use frame_log::{CutShortWhy, DeviceState, NotAttemptedWhy, Step, UnavailableWhy};
use recorded_series::{events, line, parsed};
use serde_json::Value;
use wire_frames::wide::{LossCause, StreamEndReason};
use wire_frames::wire::EndReason;
use xvf_device_state::DeviceReading;

use scripted_card::{
    COMMIT, MemDest, PERIOD, RATE, RECORD_ID, SIX, Scripted, TWO, Turn, act,
    assert_blocks_are_the_delivered_frames, bytes_summary, cut_short_state, die, dir_record,
    end_reason, file_steps, file_summary, flex_location, gaps, held_writer, late, mem_record,
    no_front, no_play, overrun, periods, read_state, scripted, segments,
};

/// The program these tests' lines name.
const PROGRAM: &str = "flex_card";

/// Runs `stream` to its end, recorded in a series whose one file is `dest`.
/// Returns the exit status and the lines.
fn record(stream: &mut Scripted<'_>, stop: &AtomicBool, dest: &MemDest) -> (u8, Vec<Value>) {
    record_within(stream, stop, dest, STOP_BOUND)
}

/// [`record`], with the writer given `stop_bound` to finish once the stream
/// has stopped.
fn record_within(
    stream: &mut Scripted<'_>,
    stop: &AtomicBool,
    dest: &MemDest,
    stop_bound: Duration,
) -> (u8, Vec<Value>) {
    let record = mem_record(dest, stream.recording(), stop_bound);
    run_recorded(stream, stop, record)
}

/// Runs `stream` to its end into `record`.
fn run_recorded<S: SeriesDir>(
    stream: &mut Scripted<'_>,
    stop: &AtomicBool,
    record: Record<S>,
) -> (u8, Vec<Value>) {
    let channels = record.series.recording().granted.channels as usize;
    let mut levels = vec![ChannelLevel::default(); channels];
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
    let status = run(
        stream,
        &mut levels,
        stop,
        &mut lines,
        record,
        no_play(),
        no_front(),
    )
    .status();
    (status, parsed(&lines.into_inner()))
}

/// A recording into a series in a temporary directory: the exit status, the
/// lines, the first file's path and the directory that holds it.
fn record_to_file(
    stream: &mut Scripted<'_>,
    stop: &AtomicBool,
) -> (u8, Vec<Value>, PathBuf, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (record, path) = dir_record(dir.path(), stream.recording());
    let (status, lines) = run_recorded(stream, stop, record);
    (status, lines, path, dir)
}

fn late_lines(lines: &[Value]) -> Vec<u64> {
    lines
        .iter()
        .filter(|l| l["event"] == "capture_late")
        .map(|l| l["at_frame"].as_u64().unwrap())
        .collect()
}

/// The stream's position when the loop let it go.
fn stop_position(stream: &Scripted<'_>) -> u64 {
    <Scripted<'_> as flex_card::Stream<'static>>::position(stream)
}

fn every_frame_and_a_clean_stop(roles: &'static [audio_input::ChannelRole], format: SampleFormat) {
    let stop = AtomicBool::new(false);
    let mut stream = scripted(&stop, roles, format, periods(50));
    let (status, lines, path, _dir) = record_to_file(&mut stream, &stop);
    assert_eq!(status, 0);
    assert!(stream.stopped, "the stream is stopped");
    assert_eq!(events(&lines), ["capture_started", "capture_stopped"]);
    let started = line(&lines, "capture_started");
    let stopped = line(&lines, "capture_stopped");
    assert_eq!(started["record_id"], RECORD_ID);
    assert_eq!(stopped["record_id"], RECORD_ID);
    assert_eq!(started["frame"], 0);
    assert_eq!(started["dir"], path.parent().unwrap().to_str().unwrap());
    assert_eq!(started["file"], path.file_name().unwrap().to_str().unwrap());
    assert_eq!(started["granted"]["channels"], roles.len());
    assert_eq!(stopped["frames"], 50 * PERIOD);
    assert_eq!(stopped["gaps"], 0);

    let s = file_summary(&path);
    assert_eq!(s.record_id.as_deref(), Some(RECORD_ID));
    assert_eq!(s.header["build_id"], COMMIT);
    assert_eq!(s.header["created_epoch_us"], started["wall_us"]);
    let header = &s.header["capture"];
    assert_eq!(header["writer"]["build"]["source"], "caller");
    assert_eq!(
        header["device"],
        serde_json::to_value(stream.recording().device).unwrap()
    );
    assert_eq!(header["device"]["pcm"], started["device"]);
    assert_eq!(header["granted"]["period_frames"], PERIOD);
    assert_eq!(s.hello.sample_rate_hz, RATE);
    assert_eq!(usize::from(s.hello.channels), roles.len());
    assert_eq!(
        (s.hello.bits_per_sample, s.hello.codec),
        hello_format(format)
    );
    let capture = s.capture.as_ref().unwrap();
    assert_eq!(
        capture.channel_names,
        started["roles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    );
    assert_eq!(capture.period_frames, PERIOD);
    assert_eq!(capture.started.mono_us, started["mono_us"]);
    assert_eq!(capture.started.wall_us, started["wall_us"]);
    assert_eq!(s.frames_delivered, u64::from(50 * PERIOD));
    assert_eq!(s.frames_recorded, u64::from(50 * PERIOD));
    assert_eq!(
        segments(&s),
        [(0, u64::from(50 * PERIOD), Some(EndReason::StreamEnd))]
    );
    assert_eq!(s.blocks, Some(50));
    assert!(s.discontinuities.is_empty());
    assert_eq!(s.wall_steps.as_deref(), Some(&[][..]));
    assert_eq!(end_reason(&s), Some(StreamEndReason::Stopped));
    assert_eq!(s.end.as_ref().unwrap().at_frame, u64::from(50 * PERIOD));
    assert_eq!(s.tail.verdict, "ended");
    assert_blocks_are_the_delivered_frames(&stream, &path);
}

#[test]
fn six_channel_s16_records_every_frame_and_stops_cleanly() {
    every_frame_and_a_clean_stop(&SIX, SampleFormat::S16Le);
}

#[test]
fn two_channel_s32_records_every_frame_and_stops_cleanly() {
    every_frame_and_a_clean_stop(&TWO, SampleFormat::S32Le);
}

#[test]
fn an_overrun_is_an_unmeasured_gap_at_its_position() {
    let stop = AtomicBool::new(false);
    let script = periods(5).chain([overrun()]).chain(periods(5));
    let mut stream = scripted(&stop, &SIX, SampleFormat::S16Le, script);
    let (status, lines, path, _dir) = record_to_file(&mut stream, &stop);
    assert_eq!(status, 0);
    let s = file_summary(&path);
    assert_eq!(gaps(&s), [(LossCause::Overrun, 100, None)]);
    assert!(s.discontinuities[0].detail.contains("errno"));
    // The segment closes at the loss and the next opens where it happened:
    // the index does not advance over audio nothing counted.
    assert_eq!(
        segments(&s),
        [
            (0, 100, Some(EndReason::SourceLoss)),
            (100, 100, Some(EndReason::StreamEnd))
        ]
    );
    assert_eq!(s.frames_delivered, 200);
    let gap = line(&lines, "capture_gap");
    assert_eq!(gap["cause"], "overrun");
    assert_eq!(gap["at_frame"], 100);
    assert!(gap["frames"].is_null());
    assert_eq!(line(&lines, "capture_stopped")["gaps"], 1);
    assert_blocks_are_the_delivered_frames(&stream, &path);
}

#[test]
fn twenty_timeouts_in_a_row_end_the_stream() {
    let stop = AtomicBool::new(false);
    let script = periods(3)
        .chain((0..alsa_pcm::STALL_TIMEOUTS).map(|_| Turn::TimedOut))
        .chain(periods(3));
    let mut stream = scripted(&stop, &SIX, SampleFormat::S16Le, script);
    let (status, lines, path, _dir) = record_to_file(&mut stream, &stop);
    assert_eq!(status, 1);
    let failed = line(&lines, "capture_failed");
    assert_eq!(failed["reason"], "stream_died");
    assert!(
        failed["detail"]
            .as_str()
            .unwrap()
            .contains("delivered nothing"),
        "{failed}"
    );
    assert_eq!(failed["at_frame"], 60);
    let s = file_summary(&path);
    assert_eq!(end_reason(&s), Some(StreamEndReason::StreamDied));
    assert_eq!(s.frames_delivered, 60);
    assert_eq!(s.tail.verdict, "ended");
}

#[test]
fn a_stream_that_dies_ends_the_record_with_stream_died() {
    let stop = AtomicBool::new(false);
    let script = periods(4).chain([die()]).chain(periods(4));
    let mut stream = scripted(&stop, &SIX, SampleFormat::S16Le, script);
    let (status, lines, path, _dir) = record_to_file(&mut stream, &stop);
    assert_eq!(status, 1);
    let failed = line(&lines, "capture_failed");
    assert_eq!(failed["reason"], "stream_died");
    assert!(
        failed["detail"]
            .as_str()
            .unwrap()
            .contains("recovery failed")
    );
    let s = file_summary(&path);
    assert_eq!(end_reason(&s), Some(StreamEndReason::StreamDied));
    assert_eq!(s.frames_delivered, 80);
    assert_eq!(s.tail.verdict, "ended");
    assert!(stream.stopped);
}

#[test]
fn a_late_block_carries_its_backlog_and_each_late_run_is_announced_once() {
    let stop = AtomicBool::new(false);
    let script = periods(2)
        .chain([late(PERIOD), late(3 * PERIOD), late(PERIOD)])
        .chain(periods(2))
        .chain([late(2 * PERIOD), late(PERIOD - 1)]);
    let mut stream = scripted(&stop, &SIX, SampleFormat::S16Le, script);
    let (_, lines, path, _dir) = record_to_file(&mut stream, &stop);
    let late_lines: Vec<(u64, u64)> = lines
        .iter()
        .filter(|l| l["event"] == "capture_late")
        .map(|l| {
            (
                l["at_frame"].as_u64().unwrap(),
                l["backlog_frames"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(late_lines, [(40, 20), (140, 40)]);
    let s = file_summary(&path);
    let late = s.late.as_ref().unwrap();
    assert_eq!(late.len(), 2);
    assert_eq!(late[0].blocks, 3);
    assert_eq!(late[0].max_backlog_frames, 3 * PERIOD);
    assert!(s.discontinuities.is_empty());
    let backlogs: Vec<u32> = file_steps(&path)
        .0
        .iter()
        .filter_map(|i| match i {
            Step::Read { backlog_frames, .. } => Some(*backlog_frames),
            _ => None,
        })
        .collect();
    assert_eq!(backlogs, [0, 0, 20, 60, 20, 0, 0, 40, 19]);
}

// Two assertions of this test as ported were not kept: that
// `capture_started`'s `device.usb` is null exactly when the card is not on
// USB, and that the header's `device` equals the line's `device`. They held
// that the start line and the header state the same device record; this
// loop's `capture_started` states the device as the PCM's name only. In
// their place the test holds that the header's `device.usb` is null exactly
// when the reading has no location.
#[test]
fn the_header_and_capture_started_carry_the_same_device_state_for_each_outcome() {
    let unavailable = |why, kind: Option<&str>, begun: Option<u64>| DeviceState::Unavailable {
        why,
        detail: "scripted".to_owned(),
        kind: kind.map(str::to_owned),
        begun_mono_us: begun,
        wall_us: begun.map(|t| t + 1),
    };
    let states = [
        (read_state(), "read", true),
        (
            DeviceState::NotAttempted {
                why: NotAttemptedWhy::NotUsb,
                detail: "card 2's device is not on USB".to_owned(),
            },
            "not_attempted",
            false,
        ),
        (
            DeviceState::NotAttempted {
                why: NotAttemptedWhy::UnknownUsbId,
                detail: "046d:0825 at port 1-4".to_owned(),
            },
            "not_attempted",
            true,
        ),
        (
            unavailable(UnavailableWhy::Sysfs, None, None),
            "unavailable",
            false,
        ),
        (
            unavailable(UnavailableWhy::Open, Some("xvf3800"), None),
            "unavailable",
            true,
        ),
        (
            unavailable(UnavailableWhy::Transfer, Some("xvf3800"), Some(10)),
            "unavailable",
            true,
        ),
        (
            unavailable(UnavailableWhy::DeviceChanged, Some("xvf3800"), Some(10)),
            "unavailable",
            true,
        ),
        (cut_short_state(CutShortWhy::Deadline), "cut_short", true),
        (cut_short_state(CutShortWhy::Stopped), "cut_short", true),
    ];
    for (state, outcome, on_usb) in states {
        let stop = AtomicBool::new(false);
        let mut stream = scripted(&stop, &SIX, SampleFormat::S16Le, periods(3));
        let reading = DeviceReading {
            usb: on_usb.then(flex_location),
            state: state.clone(),
        };
        let dest = MemDest::new();
        let record = mem_record(&dest, stream.recording_read_as(reading), STOP_BOUND);
        let (status, lines) = run_recorded(&mut stream, &stop, record);
        assert_eq!(status, 0, "{outcome}");
        assert_eq!(events(&lines), ["capture_started", "capture_stopped"]);
        let started = line(&lines, "capture_started");
        assert_eq!(started["device_state"]["outcome"], outcome);
        assert_eq!(
            started["device_state"],
            serde_json::to_value(&state).unwrap()
        );

        let s = bytes_summary(&dest.bytes());
        assert_eq!(s.header["capture"]["device_state"], started["device_state"]);
        assert_eq!(s.header["capture"]["device"]["usb"].is_null(), !on_usb);
        assert_eq!(s.header["capture"]["device_control"]["performed"], false);
    }
}

#[test]
fn a_capture_told_to_stop_before_its_loop_is_an_empty_stopped_log() {
    let stop = AtomicBool::new(true);
    let mut stream = scripted(&stop, &SIX, SampleFormat::S16Le, periods(3));
    let dir = tempfile::tempdir().unwrap();
    let reading = DeviceReading {
        usb: Some(flex_location()),
        state: cut_short_state(CutShortWhy::Stopped),
    };
    let (record, path) = dir_record(dir.path(), stream.recording_read_as(reading));
    let (status, lines) = run_recorded(&mut stream, &stop, record);
    assert_eq!(status, 0);
    assert_eq!(events(&lines), ["capture_started", "capture_stopped"]);
    assert_eq!(
        line(&lines, "capture_started")["device_state"]["why"],
        "stopped"
    );
    assert_eq!(line(&lines, "capture_stopped")["frames"], 0);
    let (steps, tail) = file_steps(&path);
    assert_eq!(tail, "ended");
    assert!(
        !steps.iter().any(|s| matches!(s, Step::Audio(_))),
        "no audio in {steps:?}"
    );
    let s = file_summary(&path);
    assert_eq!(end_reason(&s), Some(StreamEndReason::Stopped));
    assert_eq!(s.end.as_ref().unwrap().at_frame, 0);
}

#[test]
fn a_late_block_the_queue_drops_announces_no_late_run() {
    let stop = AtomicBool::new(false);
    let dest = MemDest::new();
    let open = dest.clone();
    // The held block and a hundred more fill the queue; the late block after
    // them, at frame 2020, is dropped. The late block after the destination
    // opens again, at 2040, is the record's only late run.
    let script = held_writer(&dest)
        .chain(periods(100))
        .chain([late(PERIOD)])
        .chain([act(move || {
            open.open();
            // The header, the held block and the hundred queued behind it.
            open.until_writes(102);
        })])
        .chain([late(PERIOD)])
        .chain(periods(2));
    let mut stream = scripted(&stop, &SIX, SampleFormat::S16Le, script);
    let (status, lines) = record(&mut stream, &stop, &dest);
    assert_eq!(status, 0);
    assert_eq!(events(&lines).last(), Some(&"capture_stopped"));
    let s = bytes_summary(&dest.bytes());
    assert_eq!(gaps(&s), [(LossCause::WriterBacklog, 2020, Some(20))]);
    assert_eq!(late_lines(&lines), [2040]);
    let runs: Vec<u64> = s.late.unwrap().iter().map(|r| r.first_frame).collect();
    assert_eq!(runs, [2040]);
}

#[test]
fn a_header_the_destination_refuses_is_a_destination_failure() {
    let stop = AtomicBool::new(false);
    let dest = MemDest::new();
    dest.refuse_header();
    let mut stream = scripted(&stop, &SIX, SampleFormat::S16Le, periods(3));
    let (status, lines) = record(&mut stream, &stop, &dest);
    assert_eq!(status, 1);
    assert_eq!(events(&lines), ["capture_failed"]);
    let failed = line(&lines, "capture_failed");
    assert_eq!(failed["reason"], "destination");
    assert!(failed.get("record_id").is_none(), "{failed}");
    assert!(failed["at_frame"].is_null(), "{failed}");
    assert!(stream.stopped);
}

#[test]
fn a_record_that_fails_is_one_failed_line_at_the_loop_s_position() {
    let stop = AtomicBool::new(false);
    let dest = MemDest::new();
    let low = dest.clone();
    let script = periods(5)
        .chain([act(move || {
            // The header and five blocks, then the next one-second check finds
            // the floor and writes the end; the writer closes its queue before
            // it syncs the end.
            low.until_writes(6);
            low.set_free(1 << 20);
            low.until_syncs(1);
        })])
        .chain(periods(5));
    let mut stream = scripted(&stop, &SIX, SampleFormat::S16Le, script);
    let (status, lines) = record(&mut stream, &stop, &dest);
    assert_eq!(status, 1);
    assert_eq!(events(&lines), ["capture_started", "capture_failed"]);
    let failed = line(&lines, "capture_failed");
    assert_eq!(failed["reason"], "destination_full");
    assert_eq!(failed["record_id"], RECORD_ID);
    let detail = failed["detail"].as_str().unwrap();
    assert!(detail.contains("End{destination_full}"), "{detail}");
    // The capture had read one more period when it found the writer gone.
    assert_eq!(failed["at_frame"], 6 * PERIOD);
    assert_eq!(failed["at_frame"], stop_position(&stream));
    let s = bytes_summary(&dest.bytes());
    assert_eq!(end_reason(&s), Some(StreamEndReason::DestinationFull));
    assert_eq!(s.end.as_ref().unwrap().at_frame, 5 * u64::from(PERIOD));
    assert_eq!(s.frames_delivered, 5 * u64::from(PERIOD));
    assert_eq!(s.blocks, Some(5));
    assert_eq!(s.tail.verdict, "ended");
    assert!(
        !stop.load(Ordering::SeqCst),
        "the loop ended before its script"
    );
}

#[test]
fn a_stream_that_dies_while_the_record_fails_names_both_failures() {
    let stop = AtomicBool::new(false);
    let dest = MemDest::new();
    let script = held_writer(&dest).chain(periods(2)).chain([die()]);
    let mut stream = scripted(&stop, &SIX, SampleFormat::S16Le, script);
    let (status, lines) = record_within(&mut stream, &stop, &dest, Duration::from_millis(200));
    dest.open();
    assert_eq!(status, 1);
    assert_eq!(events(&lines), ["capture_started", "capture_failed"]);
    let failed = line(&lines, "capture_failed");
    assert_eq!(failed["reason"], "write_stalled");
    assert_eq!(failed["at_frame"], 3 * PERIOD);
    let detail = failed["detail"].as_str().unwrap();
    assert!(
        detail.ends_with("; the stream had also failed: stream stopped: scripted: recovery failed"),
        "{detail}"
    );
}
