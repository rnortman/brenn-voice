//! The front end behind a recorded capture: a front end held up drops blocks
//! and never the record's, each drop it states is a `FrontEndDropped` of the
//! record with the same cause, and a recording read back through a second
//! front end tells its pipeline what the live one was told and gives the
//! same lines, from one file or from a run recorded into several.
//!
//! The read-back is `aec_beams_front_end::replay`'s: audio as blocks, a
//! front-end drop as a drop of its recorded cause over its block, a
//! capture's loss as a gap of its cause, and a loss the recorder wrote as
//! `dropped_by_recorder` over its frames.

use std::io::Read;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use aec_beams_front_end::FrontArgs;
use aec_beams_front_end::replay::{EndKind, REPRODUCIBLE_EVENTS, ReplayEnd, replay};
use audio_input::{InputBlock, SampleFormat, StreamSpec};
use block_relay::{Consumer, Handed};
use capture_recorder::STOP_BOUND;
use event_lines::Lines;
use frame_log::capture_stream::{Limits, MIN_FILE_BYTES, SeriesName};
use frame_log::{FrameLogError, FrameLogReader, Selection, SeriesWalk};
use front_end_lines::Detail;
use recorded_series::{of, parsed};
use serde_json::Value;
use wake_scoring_front_end::WakeError;
use wire_frames::wide::FrontEndDropCause;

use crate::scripted::Wrap;
use crate::scripted::{
    FRONT_ROLES, SharedBuf, WIDE_FRONT_ROLES, front, front_args, front_over, no_front, run_with,
};
use flex_card::STOPPED;
use scripted_card::{
    Bench, MemDest, PERIOD, Pace, Paced, RATE, Turn, act, assert_blocks_are_the_delivered_frames,
    dir_record, held_writer, mem_record, overrun, periods, record_behind, scripted, stop_flag,
};

/// The lines a replay can reproduce, without `ts_ms`.
fn reproducible(lines: &[Value]) -> Vec<Value> {
    recorded_series::reproducible(lines, &REPRODUCIBLE_EVENTS)
}

/// Each `front_end_discontinuity`: its cause, where and how many frames.
fn discontinuities(lines: &[Value]) -> Vec<(String, u64, Option<u64>)> {
    of(lines, "front_end_discontinuity")
        .iter()
        .map(|d| {
            (
                d["cause"].as_str().unwrap().to_owned(),
                d["at_frame"].as_u64().unwrap(),
                d["frames"].as_u64(),
            )
        })
        .collect()
}

/// The name a live front end's discontinuity gives a drop the recording
/// states with `cause`.
fn live_name(cause: Option<FrontEndDropCause>) -> String {
    match cause.expect("a schema-3 recording states each drop's cause") {
        FrontEndDropCause::QueueFull => "dropped_queue_full",
        FrontEndDropCause::CatchingUp => "dropped_catching_up",
    }
    .to_owned()
}

/// The recording `walk` reads, read back through the library's replay over
/// [`front`]'s configuration with its observations on; the front end's lines
/// are returned and the replay's own dropped. The replay must reach the
/// recording's end.
fn replay_front<R: Read, O>(walk: SeriesWalk<R, O>) -> Vec<Value>
where
    O: FnMut(usize) -> Result<FrameLogReader<R>, FrameLogError>,
{
    replay_over(walk, &front_args(Detail::Messages)).1
}

/// The recording `walk` reads, read back through the library's replay over
/// `args`: the replay's own lines and the front end's. The replay must reach
/// the recording's end.
fn replay_over<R: Read, O>(walk: SeriesWalk<R, O>, args: &FrontArgs) -> (Vec<Value>, Vec<Value>)
where
    O: FnMut(usize) -> Result<FrameLogReader<R>, FrameLogError>,
{
    let out = SharedBuf::default();
    let mut own = Lines::new("test", Vec::new());
    let end = replay(walk, args, &mut own, Lines::new("test", out.clone()));
    match end {
        ReplayEnd::Ended(ended) => assert_eq!(ended.end, EndKind::RecordingEnd, "{ended:?}"),
        other => panic!("the read-back did not run: {other:?}"),
    }
    (parsed(&own.into_inner()), parsed(&out.bytes()))
}

/// Blocks after the held-up front end is let go.
const TAIL_BLOCKS: u64 = 40;

#[test]
fn a_front_end_held_up_loses_blocks_the_record_keeps_and_reads_back_the_same() {
    let stop = AtomicBool::new(false);
    let pace = Pace::default();
    let (holding, open, caught_up) = (pace.clone(), pace.clone(), pace.clone());
    // Block 0 is held at the gate; 1 and 2 fill the queue of two; 3 is
    // dropped with the queue full and 4 to 6 catching up. Once open and past block 2, a pause after each block lets
    // the front end drain what is pending, so the tail is taken and holds
    // whole blocks of the canceller's; whether a block of the first few
    // after the gate is taken is a race the assertions do not depend on.
    let mut script: Vec<Turn> = periods(1)
        .chain([act(move || holding.wait_until(|s| s.waiting))])
        .chain(periods(6))
        .chain([
            act(move || open.change(|s| s.open = true)),
            act(move || caught_up.wait_until(|s| s.events >= 3)),
        ])
        .collect();
    for _ in 0..TAIL_BLOCKS {
        script.extend(periods(1));
        script.push(act(|| std::thread::sleep(Duration::from_millis(5))));
    }
    let mut stream = scripted(&stop, &FRONT_ROLES, SampleFormat::S16Le, script);
    let dir = tempfile::tempdir().unwrap();
    let (record, path) = dir_record(dir.path(), stream.recording());
    let out = SharedBuf::default();
    let live = front(2, Detail::Messages, out.clone()).wrapped(|inner| Paced {
        inner,
        pace: pace.clone(),
    });
    let (status, lines) = run_with(&mut stream, &stop, record, Some(live));
    assert_eq!(status, STOPPED);
    assert!(of(&lines, "front_end_failed").is_empty(), "{lines:?}");
    let stopped = of(&lines, "front_end_stopped");
    assert_eq!(stopped.len(), 1, "{lines:?}");
    let stopped = stopped[0];
    assert_eq!(stopped["end"], "stopped");
    let blocks = 7 + TAIL_BLOCKS;
    assert_eq!(stopped["blocks_offered"], blocks);

    let summary = frame_log_file::summarize(&path).unwrap();
    assert_eq!(summary.blocks, Some(blocks));
    assert_eq!(summary.frames_recorded, blocks * u64::from(PERIOD));
    assert!(summary.discontinuities.is_empty(), "{summary:?}");
    assert_blocks_are_the_delivered_frames(&stream, &path);

    let front_lines = parsed(&out.bytes());
    let dropped: Vec<(String, u64, u64)> = discontinuities(&front_lines)
        .into_iter()
        .map(|(cause, at, frames)| {
            (
                cause,
                at,
                frames.expect("a block dropped is a loss of known length"),
            )
        })
        .collect();
    let recorded: Vec<(String, u64, u64)> = summary
        .front_end_losses
        .iter()
        .map(|l| (live_name(l.cause), l.at_frame, l.frames))
        .collect();
    assert_eq!(recorded, dropped);
    let queue_full = || "dropped_queue_full".to_owned();
    let catching_up = || "dropped_catching_up".to_owned();
    assert_eq!(
        recorded[..4],
        [
            (queue_full(), 60, 20),
            (catching_up(), 80, 20),
            (catching_up(), 100, 20),
            (catching_up(), 120, 20)
        ],
        "block 3 finds the queue full and 4 to 6 its notice pending: {recorded:?}"
    );
    let count = |name: &str| recorded.iter().filter(|r| r.0 == name).count();
    assert_eq!(
        stopped["blocks_dropped_queue_full"],
        count("dropped_queue_full")
    );
    assert_eq!(
        stopped["blocks_dropped_catching_up"],
        count("dropped_catching_up")
    );
    assert_eq!(stopped["frames_dropped"], 20 * recorded.len() as u64);

    let selected = frame_log_file::select(std::slice::from_ref(&path), None).unwrap();
    let replayed = replay_front(frame_log_file::walk_recording(&selected).unwrap());
    assert!(!of(&front_lines, "front_end_observation").is_empty());
    assert!(!of(&front_lines, "front_end_reference").is_empty());
    assert_eq!(reproducible(&replayed), reproducible(&front_lines));
}

/// Blocks of the run recorded into several files: a file of
/// [`MIN_FILE_BYTES`] holds about four hundred blocks of
/// [`WIDE_FRONT_ROLES`] at `S32Le`.
const ROLLING_BLOCKS: u64 = 1300;

/// The block before which the rolling run's overrun comes.
const OVERRUN_AFTER: u64 = 650;

/// [`front_args`] over the five microphones of [`WIDE_FRONT_ROLES`].
fn wide_args(detail: Detail) -> FrontArgs {
    let mut args = front_args(detail);
    args.pipeline.array_mics = 5;
    args
}

#[test]
fn a_live_run_recorded_into_several_files_replays_to_its_front_end_s_lines() {
    let stop = stop_flag();
    // Files of the smallest size under a budget that holds every file the
    // run writes, so none is deleted.
    let bench = Bench::with_limits(Limits::new(MIN_FILE_BYTES, 8 * MIN_FILE_BYTES).unwrap());
    let pace = Pace::default();
    let (holding, open) = (pace.clone(), pace.clone());
    // As the held-up front end's test: block 0 is held at the gate, 1 and 2
    // fill the queue of two, 3 to 6 are dropped. Every block waits for the
    // recorder's writer, so the recorder drops none.
    let mut script: Vec<Turn> = bench
        .paced_from(0, 1, stop, false)
        .chain([act(move || holding.wait_until(|s| s.waiting))])
        .chain(bench.paced_from(1, 6, stop, false))
        .chain([act(move || open.change(|s| s.open = true))])
        .collect();
    // From block 7 on, each offer and the overrun's gap first wait until the
    // consumer has been handed `sent` items, so the front end is not left
    // behind a script that runs faster than it. `sent` and `pending` count
    // the relay as if its queue of two were empty at every offer and the
    // consumer took nothing while the relay sends: by `Relay::block`'s order,
    // up to two pending items, then the block if none is left pending, and
    // the block dropped otherwise; a gap pending first. Blocks 0 to 2 are
    // sent, 3 to 6 pending. The relay sends at least as many items as this counts: the
    // consumer can take an item between two of the relay's sends, and the
    // relay then sends more. So the waits always end, the queue may hold an
    // item at an offer, and which blocks from 7 on are dropped depends on
    // when the consumer's thread wakes; no assertion depends on it.
    let (mut sent, mut pending) = (3u64, 4u64);
    let caught_up = |script: &mut Vec<Turn>, sent: u64| {
        let pace = pace.clone();
        script.push(act(move || {
            pace.wait_until(|s| s.events >= sent || s.ended)
        }));
    };
    for block in 7..ROLLING_BLOCKS {
        if block == OVERRUN_AFTER {
            caught_up(&mut script, sent);
            script.push(overrun());
            pending += 1;
            let n = pending.min(2);
            (sent, pending) = (sent + n, pending - n);
        }
        caught_up(&mut script, sent);
        script.extend(bench.paced_from(block, 1, stop, false));
        let n = pending.min(2);
        (sent, pending) = (sent + n, pending - n);
        if pending == 0 && n < 2 {
            sent += 1;
        } else {
            pending += 1;
        }
    }
    caught_up(&mut script, sent);
    let mut stream = scripted(stop, &WIDE_FRONT_ROLES, SampleFormat::S32Le, script);
    let out = SharedBuf::default();
    let live = front_over(
        &WIDE_FRONT_ROLES,
        SampleFormat::S32Le,
        wide_args(Detail::Messages),
        2,
        out.clone(),
    )
    .wrapped(|inner| Paced {
        inner,
        pace: pace.clone(),
    });
    let (status, lines) = record_behind(&mut stream, stop, &bench, Some(live));

    assert_eq!(status, STOPPED, "{lines:?}");
    assert!(of(&lines, "front_end_failed").is_empty(), "{lines:?}");
    let stopped = of(&lines, "front_end_stopped");
    assert_eq!(stopped.len(), 1, "{lines:?}");
    assert_eq!(stopped[0]["end"], "stopped");
    assert_eq!(stopped[0]["blocks_offered"], ROLLING_BLOCKS);
    assert_eq!(of(&lines, "capture_stopped").len(), 1, "{lines:?}");
    assert!(of(&lines, "capture_pruned").is_empty(), "{lines:?}");

    // The recording: at least three files from the run's first, nothing
    // missing, no block the recorder dropped, the front end's losses and
    // the overrun stated.
    let selected = frame_log_file::select(&[bench.path().to_owned()], None).unwrap();
    let names = selected.selection.names();
    assert!(names.len() >= 3, "{names:?}");
    assert_eq!(SeriesName::parse(&names[0]).unwrap().seq, 0, "{names:?}");
    let summary = frame_log_file::summarize_recording(&selected).unwrap();
    assert!(summary.missing.prefix.is_none(), "{:?}", summary.missing);
    assert!(summary.missing.between.is_empty(), "{:?}", summary.missing);
    let (last, rolled) = summary.files.split_last().unwrap();
    for f in rolled {
        assert_eq!(f.closed, "rolled", "{f:?}");
    }
    assert_eq!(last.closed, "ended", "{last:?}");
    assert_eq!(summary.figures.blocks, Some(ROLLING_BLOCKS));
    let causes: Vec<(String, u64)> = summary
        .figures
        .discontinuities
        .iter()
        .map(|d| {
            (
                d.cause.map(|c| c.to_string()).unwrap_or_default(),
                d.at_frame,
            )
        })
        .collect();
    assert_eq!(
        causes,
        [("overrun".to_owned(), OVERRUN_AFTER * u64::from(PERIOD))]
    );
    let recorded: Vec<(String, u64, u64)> = summary
        .figures
        .front_end_losses
        .iter()
        .map(|l| (live_name(l.cause), l.at_frame, l.frames))
        .collect();
    assert_eq!(
        recorded[..4].iter().map(|r| (r.1, r.2)).collect::<Vec<_>>(),
        [(60, 20), (80, 20), (100, 20), (120, 20)],
        "blocks 3 to 6 are dropped: {recorded:?}"
    );

    // The live front end said what the recording states, causes included.
    let front_lines = parsed(&out.bytes());
    let live_dropped: Vec<(String, u64, u64)> = discontinuities(&front_lines)
        .into_iter()
        .filter(|(cause, _, _)| cause.starts_with("dropped_"))
        .map(|(cause, at, frames)| (cause, at, frames.unwrap()))
        .collect();
    assert_eq!(live_dropped, recorded);
    assert!(!of(&front_lines, "front_end_observation").is_empty());
    assert!(!of(&front_lines, "front_end_reference").is_empty());
    assert!(!of(&front_lines, "front_end_depth").is_empty());

    // The replay of the directory says the same, with no limit.
    let (own, replayed) = replay_over(
        frame_log_file::walk_recording(&selected).unwrap(),
        &wide_args(Detail::Messages),
    );
    assert!(of(&own, "replay_limit").is_empty(), "{own:?}");
    let ended = of(&own, "replay_ended");
    assert_eq!(ended.len(), 1, "{own:?}");
    assert_eq!(ended[0]["end"], "recording_end");
    assert_eq!(ended[0]["blocks"], ROLLING_BLOCKS - recorded.len() as u64);
    assert_eq!(reproducible(&replayed), reproducible(&front_lines));
}

#[test]
fn a_recording_read_back_hands_a_recorder_s_loss_as_dropped_by_it_and_a_capture_s_as_its_gap() {
    let stop = AtomicBool::new(false);
    let dest = MemDest::new();
    let open = dest.clone();
    // `held_writer` drops the block at 2020; then an overrun at 2080, a
    // break.
    let script: Vec<Turn> = held_writer(&dest)
        .chain(periods(101))
        .chain([act(move || {
            open.open();
            open.until_writes(102);
        })])
        .chain(periods(2))
        .chain([overrun()])
        .chain(periods(2))
        .collect();
    let mut stream = scripted(&stop, &FRONT_ROLES, SampleFormat::S16Le, script);
    let record = mem_record(&dest, stream.recording(), STOP_BOUND);
    let (status, _) = run_with(&mut stream, &stop, record, no_front());
    assert_eq!(status, STOPPED);
    let bytes = dest.bytes();
    let summary = frame_log::summarize(FrameLogReader::new(&bytes[..]).unwrap()).unwrap();
    let gaps: Vec<(u64, Option<u64>)> = summary
        .discontinuities
        .iter()
        .map(|d| (d.at_frame, d.frames))
        .collect();
    assert_eq!(gaps, [(2020, Some(20)), (2080, None)]);

    let selection = Selection::of_names(&["capture.log".to_owned()]).unwrap();
    let walk = frame_log::series_walk(selection, |_| FrameLogReader::new(&bytes[..])).unwrap();
    let replayed = replay_front(walk);
    assert_eq!(
        discontinuities(&replayed),
        [
            ("dropped_by_recorder".to_owned(), 2020, Some(20)),
            ("overrun".to_owned(), 2080, None),
        ]
    );
    for d in of(&replayed, "front_end_discontinuity") {
        assert_eq!(d["stream_key"], scripted_card::STREAM_KEY);
        assert_eq!(d["epoch_id"], "0123456789abcdef");
    }
}

#[test]
fn the_front_end_alone_refuses_with_the_pipeline_s_own_text() {
    let mut front = front(1, Detail::Summary, SharedBuf::default());
    let spec = StreamSpec::new(RATE, SampleFormat::S16Le, &FRONT_ROLES).unwrap();
    let bytes = vec![0_u8; PERIOD as usize * FRONT_ROLES.len() * 2];
    let block = || Handed::Block(InputBlock::new(spec, 0, &bytes).unwrap());
    front.consumer.handed(block()).unwrap();
    // The same frames again do not start where the last block ended.
    let error = front.consumer.handed(block()).unwrap_err();
    let WakeError::Pipeline(pipeline) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(error.to_string(), pipeline.to_string());
}
