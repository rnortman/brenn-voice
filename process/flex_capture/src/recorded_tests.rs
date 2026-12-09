//! A recorded capture with a play beside it: the scripted stream on the
//! capture accounting, recorded in a series whose one file is a destination
//! in memory, every log read back with the walker and the summary and held
//! to what a continuous capture writes.

use std::sync::atomic::AtomicBool;

use audio_input::{ChannelLevel, SampleFormat};
use capture_lines::CaptureLines;
use capture_recorder::STOP_BOUND;
use event_lines::Lines;
use recorded_series::{events, line, parsed};
use serde_json::Value;
use wire_frames::wide::StreamEndReason;
use wire_frames::wire::EndReason;

use crate::play::Plays;
use crate::scripted::{loaded, plays_of};
use flex_card::run;
use scripted_card::{
    FakeOut, MemDest, OutWrite, PERIOD, RECORD_ID, SIX, Scripted, audio_in, bytes_summary, gaps,
    mem_record, no_front, overrun, periods, scripted, segments,
};

/// Runs `stream` to its end, recorded in a series whose one file is `dest`,
/// playing `plays` when given. Returns the exit status and the lines.
fn record_playing(
    stream: &mut Scripted<'_>,
    stop: &AtomicBool,
    dest: &MemDest,
    plays: Option<&mut Plays<FakeOut>>,
) -> (u8, Vec<Value>) {
    let record = mem_record(dest, stream.recording(), STOP_BOUND);
    let channels = record.series.recording().granted.channels as usize;
    let mut levels = vec![ChannelLevel::default(); channels];
    let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
    let status = run(
        stream,
        &mut levels,
        stop,
        &mut lines,
        record,
        plays,
        no_front(),
    )
    .status();
    (status, parsed(&lines.into_inner()))
}

#[test]
fn a_play_beside_a_recording_leaves_its_blocks_as_they_are_without_one() {
    let script = || periods(10).chain([overrun()]).chain(periods(10));
    let stop = AtomicBool::new(false);
    let mut stream = scripted(&stop, &SIX, SampleFormat::S16Le, script());
    let without = MemDest::new();
    let (status, _) = record_playing(&mut stream, &stop, &without, None);
    assert_eq!(status, 0);

    let stop = AtomicBool::new(false);
    let mut stream = scripted(&stop, &SIX, SampleFormat::S16Le, script());
    let with = MemDest::new();
    let mut out = FakeOut::default();
    out.writes.extend([OutWrite::Take(20), OutWrite::Underrun]);
    let mut plays = plays_of(Some(loaded(100, vec![0, 160])), None, out);
    let (status, lines) = record_playing(&mut stream, &stop, &with, Some(&mut plays));
    assert_eq!(status, 0);
    let played: Vec<&str> = events(&lines)
        .into_iter()
        .filter(|e| e.starts_with("playback_"))
        .collect();
    assert_eq!(
        played,
        [
            "playback_started",
            "playback_underrun",
            "playback_ended",
            "playback_started",
            "playback_ended"
        ]
    );

    let (a, b) = (audio_in(&without.bytes()), audio_in(&with.bytes()));
    assert_eq!(a.len(), 20);
    assert_eq!(a, b);
    let (s, t) = (
        bytes_summary(&without.bytes()),
        bytes_summary(&with.bytes()),
    );
    assert_eq!(gaps(&s), gaps(&t));
    assert_eq!(segments(&s), segments(&t));
    assert_eq!(t.end.unwrap().detail, "told to stop");
}

#[test]
fn after_a_playback_failure_the_log_ends_stopped_with_its_detail_and_is_whole() {
    let stop = AtomicBool::new(false);
    let mut stream = scripted(&stop, &SIX, SampleFormat::S16Le, periods(10));
    let dest = MemDest::new();
    let mut out = FakeOut::default();
    out.writes
        .extend([OutWrite::Take(20), OutWrite::Fatal("the device went away")]);
    let mut plays = plays_of(Some(loaded(100, vec![0])), None, out);
    let (status, lines) = record_playing(&mut stream, &stop, &dest, Some(&mut plays));
    assert_eq!(status, 1);
    assert_eq!(
        events(&lines),
        [
            "capture_started",
            "playback_started",
            "playback_failed",
            "capture_stopped"
        ]
    );
    assert_eq!(line(&lines, "capture_stopped")["record_id"], RECORD_ID);
    assert!(stream.stopped);
    let s = bytes_summary(&dest.bytes());
    assert_eq!(s.frames_delivered, 2 * u64::from(PERIOD));
    assert_eq!(s.frames_recorded, 2 * u64::from(PERIOD));
    assert_eq!(
        segments(&s),
        [(0, 2 * u64::from(PERIOD), Some(EndReason::StreamEnd))]
    );
    let end = s.end.unwrap();
    assert_eq!(end.reason, StreamEndReason::Stopped);
    assert_eq!(end.at_frame, 2 * u64::from(PERIOD));
    assert_eq!(end.detail, "stopped after playback failed");
    assert_eq!(s.tail.verdict, "ended");
}
