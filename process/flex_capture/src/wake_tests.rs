//! The wake scoring behind a scripted live capture at 16 kHz: a phrase from
//! a beam's angle is claimed on that beam live, and its claims decided into
//! one request and one grant; a live run and its replay write the same wake
//! and front-end lines, the deciding's among them, across a front-end loss
//! and a capture break, and the listening's beside them when its section is
//! stated; and a scoring failure on the relay's thread fails
//! the front end and leaves the capture and its record running.
//!
//! The capture never waits for the consumer or for the recorder's writer,
//! and a script runs faster than real time, so each run is paced by its
//! script, and no outcome is left to how soon a thread wakes.
//!
//! - The recorder: before every turn that offers the recorder an item, a
//!   block (whatever the relay did with it) or a gap the script's source
//!   reports, the items offered and not yet written number fewer than
//!   `capture_recorder::queue_capacity` of the granted stream, so no offer
//!   finds the recorder's queue full and the recorder drops nothing.
//!   [`Scripted::pace_writer`](scripted_card::Scripted::pace_writer)
//!   inserts the waits, on the items a
//!   [`CountedDir`](scripted_card::CountedDir) counts written.
//! - The consumer: a turn waits until the consumer has been handed the
//!   blocks before it, and the last turn waits until it has been handed
//!   every block, so the stop's bound is never reached; in a run whose
//!   consumer fails, that wait ends on the failure. Where a script needs a
//!   block dropped, the consumer
//!   is held at the gate at the offer, so what the relay's queue holds then
//!   is set by the script.
//! - No turn waits on a count that only a later offer of the capture's
//!   thread can advance.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use aec_beams_front_end::replay::{EndKind, REPRODUCIBLE_EVENTS, ReplayEnd, replay_with};
use aec_beams_front_end::{FrontArgs, LinesArgs, PipelineArgs};
use event_lines::Lines;
use front_end_lines::Detail;
use openwakeword::readiness_frames;
use recorded_series::{of, parsed};
use serde_json::Value;
use wake_lines::{LISTEN_EVENTS, WAKE_EVENTS};
use wake_scoring_front_end::{DecideArgs, ListenArgs, MeaningArg, WakeArgs, WakeConfig, WordArgs};
use wake_scoring_pipeline::Models;
use wire_frames::wide::StreamEndReason;

use crate::front::{Behind, Front};
use crate::scripted::Wrap;
use crate::scripted::{
    BEAMS_KEY, CANCELLED_KEY, FRONT_ROLES, SharedBuf, run_with, wake_front_over,
};
use flex_card::{FAILED, STOPPED};
use scripted_card::{
    EPOCH_ID, Pace, Paced, STREAM_KEY, Turn, act, counted_dir_record, overrun, periods_of,
    scripted_at,
};

/// The scorer's rate, and a 20 ms period at it, in frames.
const RATE: u32 = 16_000;
const PERIOD: u32 = 320;

/// Silence before the phrase, and after it, in frames.
const BEFORE: usize = 40_000;
const AFTER: usize = 16_000;
/// The plane wave from 60 degrees reaches microphone 1 first and
/// microphone 0 this many frames later: the spacing times cos 60 degrees.
const ACROSS: usize = 2;

/// Two microphones four frames apart, beams at 60 and 120 degrees, and a
/// retention a scoring of one-period blocks takes.
fn front_args() -> FrontArgs {
    FrontArgs {
        pipeline: PipelineArgs {
            cancelled_stream_key: CANCELLED_KEY,
            beams_stream_key: BEAMS_KEY,
            canceller_partitions: 1,
            canceller_drift: 0.99,
            array_mics: 2,
            array_spacing_frames: 4.0,
            beam_angles_deg: vec![60.0, 120.0],
            retain_frames: 40_000,
            reference_block_frames: 256,
            reference_floor: 0.0,
        },
        lines: LinesArgs {
            lines: Detail::Summary,
            lines_out: "scripted.jsonl".to_owned(),
        },
    }
}

/// [`front_args`] with a retention the listening's read-back takes when
/// `listening` is given.
fn front_for(listening: Option<&ListenArgs>) -> FrontArgs {
    let mut args = front_args();
    if listening.is_some() {
        args.pipeline.retain_frames = 96_000;
    }
    args
}

/// No gain, a tail of 8 000 frames, a wait of 128 000, so a window the
/// phrase alone opens is still open at the end of [`phrase_wave`], and the
/// ported silence.
fn listen_args() -> ListenArgs {
    ListenArgs {
        gain_db: 0.0,
        wake_tail_frames: 8_000,
        command_wait_frames: 128_000,
        end_silence_frames: 19_968,
    }
}

/// `hey_jarvis` at threshold 0.5, an address to `assistant` with no floor;
/// no gain, microphone 0 scored.
fn wake_args() -> WakeArgs {
    WakeArgs {
        words: vec![WordArgs {
            name: "hey_jarvis".to_owned(),
            model: "hey_jarvis_v0.1.onnx".to_owned(),
            threshold: 0.5,
            meaning: MeaningArg::Address("assistant".to_owned()),
            level_floor_db: None,
            phrase: "hey jarvis".to_owned(),
        }],
        gain_db: 0.0,
        mic: 0,
    }
}

/// A saying of 6 400 frames, source 1.
fn deciding_args() -> DecideArgs {
    DecideArgs {
        saying_frames: 6_400,
        source: 1,
    }
}

/// The phrase from 60 degrees with the silence around it, in whole periods:
/// interleaved frames of [`FRONT_ROLES`], the reference silent.
fn phrase_wave() -> Vec<i16> {
    let phrase = oww_test_data::phrase_s16().len();
    let frames = (BEFORE + phrase + ACROSS + AFTER).div_ceil(PERIOD as usize) * PERIOD as usize;
    oww_test_data::phrase_across_two_mics(BEFORE, ACROSS, frames)
}

/// Silence between the phrase's end and the command, and after the command:
/// long enough for its utterance to be said and settled.
const PAUSE: usize = 8_000;
const AFTER_COMMAND: usize = 48_000;

/// The phrase, then the command [`PAUSE`] frames after it, from 60 degrees
/// with the silence around them, in whole periods: interleaved frames of
/// [`FRONT_ROLES`], the reference silent.
fn phrase_and_command_wave() -> Vec<i16> {
    let phrase = oww_test_data::phrase_s16();
    let command = oww_test_data::command_s16();
    let at = BEFORE + phrase.len() + PAUSE;
    let frames =
        (at + command.len() + ACROSS + AFTER_COMMAND).div_ceil(PERIOD as usize) * PERIOD as usize;
    oww_test_data::across_two_mics(&[(BEFORE, phrase), (at, command)], ACROSS, frames)
}

/// Periods in `wave`.
fn periods_in(wave: &[i16]) -> usize {
    wave.len() / FRONT_ROLES.len() / PERIOD as usize
}

/// The wake settings, deciding as [`deciding_args`] says, and listening as
/// `listening` says when given.
fn deciding_config(listening: Option<ListenArgs>) -> WakeConfig {
    WakeConfig {
        scoring: wake_args(),
        deciding: Some(deciding_args()),
        listening,
    }
}

/// What a live run wrote: its exit status, stdout's lines, the lines file's,
/// and the recording's first file; and the wake settings it ran with.
struct Live {
    status: u8,
    out: Vec<Value>,
    front: Vec<Value>,
    path: PathBuf,
    config: WakeConfig,
}

/// `script` captured from `samples` at 16 kHz and recorded in `dir`, with
/// the wake front end on `models` and `config`, behind a queue of
/// `queue_blocks`, paced by `pace`.
fn live(
    dir: &Path,
    samples: &[i16],
    script: Vec<Turn>,
    models: Models,
    config: WakeConfig,
    queue_blocks: usize,
    pace: &Pace,
) -> Live {
    let stop = AtomicBool::new(false);
    let mut stream = scripted_at(&stop, &FRONT_ROLES, RATE, PERIOD, samples, script);
    stream.pace_writer(pace);
    let (record, path) = counted_dir_record(dir, stream.recording(), pace);
    let lines_out = SharedBuf::default();
    let front: Front<Paced<Behind<SharedBuf>>> = wake_front_over(
        &FRONT_ROLES,
        RATE,
        front_for(config.listening.as_ref()),
        config.clone(),
        models,
        queue_blocks,
        lines_out.clone(),
    )
    .wrapped(|inner| Paced {
        inner,
        pace: pace.clone(),
    });
    let (status, out) = run_with(&mut stream, &stop, record, Some(front));
    Live {
        status,
        out,
        front: parsed(&lines_out.bytes()),
        path,
        config,
    }
}

/// `live`'s recording replayed through the wake glue's `build` and `start`
/// with the wake settings it ran with: the front end's lines. The replay must
/// reach the recording's end.
fn replayed(live: &Live) -> Vec<Value> {
    let selected = frame_log_file::select(std::slice::from_ref(&live.path), None).unwrap();
    let walk = frame_log_file::walk_recording(&selected).unwrap();
    let out = SharedBuf::default();
    let lines = Lines::new("test", out.clone());
    let mut own = Lines::new("test", Vec::new());
    let front = front_for(live.config.listening.as_ref());
    let end = replay_with(walk, &mut own, None, |recorded| {
        wake_scoring_front_end::build(
            &front,
            &live.config,
            oww_test_data::models().into(),
            recorded.captured,
            recorded.clock,
            recorded.spec,
            None,
        )
        .map(|built| built.start(recorded.epoch, lines))
    });
    match end {
        ReplayEnd::Ended(ended) => assert_eq!(ended.end, EndKind::RecordingEnd, "{ended:?}"),
        other => panic!("the replay did not run: {other:?}"),
    }
    parsed(&out.bytes())
}

/// The compared lines: the wake events, the listening's and the front end's
/// reproducible ones, as one sequence in order, without `ts_ms`. A run
/// without the listening writes no listening line.
fn compared(lines: &[Value]) -> Vec<Value> {
    let events: Vec<&str> = WAKE_EVENTS
        .iter()
        .chain(LISTEN_EVENTS.iter())
        .chain(REPRODUCIBLE_EVENTS.iter())
        .copied()
        .collect();
    recorded_series::reproducible(lines, &events)
}

fn u(line: &Value, key: &str) -> u64 {
    line[key]
        .as_u64()
        .unwrap_or_else(|| panic!("{key} of {line}"))
}

/// The phrase captured whole, behind a queue longer than the script, its
/// claims decided.
fn phrase_run(dir: &Path) -> Live {
    whole_run(dir, &phrase_wave(), None)
}

/// `wave` captured whole, behind a queue longer than the script, its claims
/// decided, listening as `listening` says when given.
fn whole_run(dir: &Path, wave: &[i16], listening: Option<ListenArgs>) -> Live {
    let n = periods_in(wave);
    let pace = Pace::open();
    let script: Vec<Turn> = periods_of(PERIOD, n)
        .chain([pace.handed(n as u64)])
        .collect();
    let live = live(
        dir,
        wave,
        script,
        oww_test_data::models().into(),
        deciding_config(listening),
        n + 1,
        &pace,
    );
    assert_eq!(live.status, STOPPED, "{:?}", live.out);
    live
}

#[test]
fn a_phrase_from_a_beam_s_angle_is_claimed_live_on_that_beam() {
    let dir = tempfile::tempdir().unwrap();
    let live = phrase_run(dir.path());

    let events: Vec<&str> = live
        .out
        .iter()
        .filter_map(|l| l["event"].as_str())
        .collect();
    let started = events
        .iter()
        .position(|e| *e == "front_end_started")
        .unwrap();
    assert_eq!(events[started + 1], "wake_scoring_started", "{events:?}");
    assert_eq!(events[started + 2], "wake_deciding_started", "{events:?}");
    let periods = periods_in(&phrase_wave());
    assert_eq!(live.out[started]["queue_blocks"], periods + 1);

    let claims = of(&live.front, "wake_claim").len();
    assert_eq!(of(&live.front, "wake_request").len(), 1);
    assert_eq!(of(&live.front, "wake_grant").len(), 1);
    assert_eq!(of(&live.front, "wake_dropped").len(), claims - 1);

    let claims = of(&live.front, "wake_claim");
    let claim = claims
        .iter()
        .find(|c| c["stream_key"] == BEAMS_KEY && c["channel"] == 0)
        .unwrap_or_else(|| panic!("a claim of beam 0 among {claims:?}"));
    assert_eq!(claim["word"], "hey_jarvis");
    assert_eq!(claim["epoch_id"], format!("{EPOCH_ID:016x}"));
    assert_eq!(claim["direction"]["kind"], "fixed_beam");
    assert_eq!(
        claim["direction"]["angle_rad"].as_f64().unwrap() as f32,
        60_f32.to_radians()
    );
    assert!(claim["score"].as_f64().unwrap() >= 0.5, "{claim}");

    // The beam steered at the phrase hears it from one frame after it
    // reaches microphone 1.
    let phrase = oww_test_data::phrase_f32();
    let on_beam = (BEFORE + ACROSS / 2) as u64;
    let phrase_end = on_beam + phrase.len() as u64;
    let (start, end, wake_end) = (
        u(claim, "start_frame"),
        u(claim, "end_frame"),
        u(claim, "wake_end_frame"),
    );
    assert!(
        (on_beam..phrase_end).contains(&wake_end),
        "{wake_end} in the phrase's {on_beam}..{phrase_end}"
    );
    assert!(end >= wake_end && start <= on_beam, "{claim}");
    let sum: f64 = (start..end)
        .filter_map(|i| i.checked_sub(on_beam))
        .filter_map(|k| phrase.get(k as usize))
        .map(|&x| f64::from(x) * f64::from(x))
        .sum();
    let expected = sum / (end - start) as f64;
    let level = claim["level"].as_f64().unwrap();
    assert!(
        (level - expected).abs() <= 0.01 * expected,
        "level {level}, the phrase's mean square over the span {expected}"
    );
}

/// Blocks held at the gate, queued behind it, and dropped while it holds
/// the consumer: the first of those with the queue full, the other two
/// catching up behind its notice.
const HELD: u64 = 1;
const QUEUED: u64 = 2;
const DROPPED: u64 = 3;
/// Blocks dropped after the first three: the relay queues its pending
/// losses one place each before a block, so with the queue empty and the
/// consumer held at each offer, the first offer queues two of the three and
/// is dropped catching up behind the third, and the second queues the third
/// and the first's and is dropped with the queue full.
const LOST_AFTER: u64 = 2;
/// Periods of signal from the first of those offers, and after the break.
const SIGNAL: usize = 20;

/// The phrase, each block handed before the next is captured; then the gate
/// closes on one block, two fill the queue of two and three are dropped;
/// then signal, of which the first two blocks are dropped, a break and
/// signal. Recorded in `dir`, its claims decided, listening as `listening`
/// says when given.
fn held_up_run(dir: &Path, listening: Option<ListenArgs>) -> Live {
    let wave = phrase_wave();
    let n = periods_in(&wave);
    let samples = [&wave[..], &wave[..]].concat();
    let pace = Pace::open();
    let mut script: Vec<Turn> = Vec::new();
    for i in 0..n {
        script.extend(periods_of(PERIOD, 1));
        script.push(pace.handed(i as u64 + 1));
    }
    let (close, held, open) = (pace.clone(), pace.clone(), pace.clone());
    script.push(act(move || close.change(|s| s.open = false)));
    script.extend(periods_of(PERIOD, 1));
    script.push(act(move || held.wait_until(|s| s.waiting)));
    script.extend(periods_of(PERIOD, (QUEUED + DROPPED) as usize));
    // Before each of the next two offers the gate admits two items and holds
    // the consumer on the third, taken from the queue, which is then empty
    // and stays so until the offer: the first offer queues two losses and is
    // dropped, the second two more and is dropped. A third admission
    // leaves the queue empty again and the gate opens, so the next offer
    // queues the last loss and its block, whether or not the consumer takes
    // the loss in between.
    let mut events = n as u64;
    for _ in 0..LOST_AFTER {
        events += 2;
        script.push(pace.admit_until_held(events));
        script.extend(periods_of(PERIOD, 1));
    }
    events += 2;
    script.push(pace.admit_until_held(events));
    script.push(act(move || open.change(|s| s.open = true)));
    let mut blocks = n as u64 + HELD + QUEUED;
    for i in LOST_AFTER as usize..2 * SIGNAL {
        if i == SIGNAL {
            script.push(overrun());
        }
        script.extend(periods_of(PERIOD, 1));
        blocks += 1;
        script.push(pace.handed(blocks));
    }
    live(
        dir,
        &samples,
        script,
        oww_test_data::models().into(),
        deciding_config(listening),
        QUEUED as usize,
        &pace,
    )
}

#[test]
fn a_live_run_and_its_replay_write_the_same_lines_across_a_loss_and_a_break() {
    let dir = tempfile::tempdir().unwrap();
    let whole = phrase_run(dir.path());
    assert!(!of(&whole.front, "wake_claim").is_empty());
    assert!(!of(&whole.front, "wake_grant").is_empty());
    assert_eq!(compared(&replayed(&whole)), compared(&whole.front));

    let n = periods_in(&phrase_wave());
    let dir = tempfile::tempdir().unwrap();
    let held_up = held_up_run(dir.path(), None);
    assert_eq!(held_up.status, STOPPED, "{:?}", held_up.out);
    assert!(!of(&held_up.front, "wake_grant").is_empty());
    let stopped = of(&held_up.out, "front_end_stopped");
    assert_eq!(stopped.len(), 1, "{:?}", held_up.out);
    assert_eq!(stopped[0]["end"], "stopped");
    let lost = DROPPED + LOST_AFTER;
    assert_eq!(stopped[0]["blocks_dropped_queue_full"], 2);
    assert_eq!(stopped[0]["blocks_dropped_catching_up"], lost - 2);

    let summary = frame_log_file::summarize(&held_up.path).unwrap();
    let recorded: Vec<(u64, u64)> = summary
        .front_end_losses
        .iter()
        .map(|l| (l.at_frame, l.frames))
        .collect();
    let first = (n as u64 + HELD + QUEUED) * u64::from(PERIOD);
    let expected: Vec<(u64, u64)> = (0..lost)
        .map(|k| (first + k * u64::from(PERIOD), u64::from(PERIOD)))
        .collect();
    assert_eq!(recorded, expected, "{:?}", held_up.out);
    let breaks: Vec<u64> = summary.discontinuities.iter().map(|d| d.at_frame).collect();
    let at_break = first + (DROPPED + SIGNAL as u64) * u64::from(PERIOD);
    assert_eq!(breaks, [at_break]);

    let lines = &held_up.front;
    let dropped: Vec<(u64, u64)> = of(lines, "front_end_discontinuity")
        .iter()
        .filter(|d| d["cause"].as_str().unwrap().starts_with("dropped_"))
        .map(|d| (u(d, "at_frame"), u(d, "frames")))
        .collect();
    assert_eq!(dropped, recorded);
    let causes: Vec<&str> = of(lines, "front_end_discontinuity")
        .iter()
        .filter_map(|d| d["cause"].as_str())
        .filter(|c| c.starts_with("dropped_"))
        .collect();
    assert_eq!(
        causes,
        [
            "dropped_queue_full",
            "dropped_catching_up",
            "dropped_catching_up",
            "dropped_catching_up",
            "dropped_queue_full"
        ]
    );
    let mut told = 0;
    for (i, line) in lines.iter().enumerate() {
        if line["event"] != "front_end_discontinuity" {
            continue;
        }
        told += 1;
        let start = u(line, "at_frame");
        let end = start + line["frames"].as_u64().unwrap_or(0);
        for (stream, reset) in [BEAMS_KEY, STREAM_KEY]
            .into_iter()
            .zip(&lines[i + 1..i + 3])
        {
            assert_eq!(reset["event"], "wake_reset", "{reset}");
            assert_eq!(reset["stream_key"], stream, "{reset}");
            assert_eq!(
                (u(reset, "start_frame"), u(reset, "end_frame")),
                (start, end),
                "{reset} after {line}"
            );
        }
    }
    assert_eq!(told, dropped.len() + 1);

    assert_eq!(compared(&replayed(&held_up)), compared(lines));
}

/// With the listening settings given, a live run and its replay write the same
/// wake, listening and front-end lines: on the phrase and the command, whose
/// window says one settled utterance and closes heard; and across the loss
/// and the break, where the window the phrase opened is still open at the
/// first loss and closes on it.
#[test]
fn with_the_listening_a_live_run_and_its_replay_write_the_same_lines() {
    let dir = tempfile::tempdir().unwrap();
    let whole = whole_run(dir.path(), &phrase_and_command_wave(), Some(listen_args()));
    let lines = compared(&whole.front);
    assert_eq!(of(&lines, "wake_grant").len(), 1, "{lines:?}");
    assert_eq!(of(&lines, "listen_opened").len(), 1, "{lines:?}");
    assert!(!of(&lines, "speech_probability").is_empty());
    assert_eq!(of(&lines, "utterance_settled").len(), 1, "{lines:?}");
    let closed = of(&lines, "listen_closed");
    assert_eq!(closed.len(), 1, "{lines:?}");
    assert_eq!(closed[0]["reason"], "heard");
    assert_eq!(compared(&replayed(&whole)), lines);

    let dir = tempfile::tempdir().unwrap();
    let held_up = held_up_run(dir.path(), Some(listen_args()));
    assert_eq!(held_up.status, STOPPED, "{:?}", held_up.out);
    let lines = compared(&held_up.front);
    assert_eq!(of(&lines, "listen_opened").len(), 1, "{lines:?}");
    assert!(!of(&lines, "speech_probability").is_empty());
    let closed = of(&lines, "listen_closed");
    assert_eq!(closed.len(), 1, "{lines:?}");
    assert_eq!(closed[0]["reason"], "discontinuity");
    assert_eq!(compared(&replayed(&held_up)), lines);
}

/// Periods of the failing head's run: enough for the wake head to run on its
/// first chunk and some after.
const BROKEN_PERIODS: usize = 250;
/// openWakeWord's chunk, and the chunks after a start that are scored
/// without the wake head, in frames and chunks of the scored stream's clock.
const CHUNK: u64 = 1_280;
const WARMUP_CHUNKS: u64 = 5;

#[test]
fn a_scoring_failure_live_fails_the_front_end_and_the_capture_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let wave = phrase_wave();
    let pace = Pace::open();
    // The last turn waits for every block, which the consumer, failed on an
    // early one, is never handed: the wait ends on the failure.
    let script: Vec<Turn> = periods_of(PERIOD, BROKEN_PERIODS)
        .chain([pace.handed(BROKEN_PERIODS as u64)])
        .collect();
    let live = live(
        dir.path(),
        &wave,
        script,
        oww_test_data::models_failing_at_the_first_score().into(),
        WakeConfig {
            scoring: wake_args(),
            deciding: None,
            listening: None,
        },
        BROKEN_PERIODS + 1,
        &pace,
    );
    assert_eq!(live.status, FAILED, "{:?}", live.out);

    let failed = of(&live.out, "front_end_failed");
    assert_eq!(failed.len(), 1, "{:?}", live.out);
    let detail = failed[0]["detail"].as_str().unwrap();
    // The failing head fails on the first chunk it runs on, the first after
    // the warm-up, which ends at `readiness_frames(16)`. The captured
    // microphone's chunk completes before the beams', which the stages
    // delay, so the microphone's fails first.
    assert!(
        detail.starts_with(&format!(
            "the wake scoring: stream {STREAM_KEY} channel 0: "
        )),
        "{detail}"
    );
    assert!(u(failed[0], "at_frame") >= readiness_frames(16), "{detail}");
    let stopped = of(&live.out, "front_end_stopped");
    assert_eq!(stopped.len(), 1, "{:?}", live.out);
    assert_eq!(stopped[0]["end"], "failed");
    assert_eq!(stopped[0]["detail"], detail);

    // The wake lines are the warm-up chunks of every scored channel, the
    // microphone's then the beams' of each chunk, and nothing of the chunk
    // that failed or after it.
    assert_eq!((WARMUP_CHUNKS + 1) * CHUNK, readiness_frames(16));
    let wake: Vec<(&str, u64, u64, u64, u64)> = live
        .front
        .iter()
        .filter(|l| {
            l["event"]
                .as_str()
                .is_some_and(|e| WAKE_EVENTS.contains(&e))
        })
        .map(|l| {
            assert!(l["score"].is_null(), "{l}");
            (
                l["event"].as_str().unwrap(),
                u(l, "stream_key"),
                u(l, "channel"),
                u(l, "start_frame"),
                u(l, "end_frame"),
            )
        })
        .collect();
    let warm_up: Vec<(&str, u64, u64, u64, u64)> = (0..WARMUP_CHUNKS)
        .flat_map(|k| {
            [(STREAM_KEY, 0), (BEAMS_KEY, 0), (BEAMS_KEY, 1)].map(|(stream, channel)| {
                let start = k * CHUNK;
                (
                    "wake_score",
                    u64::from(stream),
                    channel,
                    start,
                    start + CHUNK,
                )
            })
        })
        .collect();
    assert_eq!(wake, warm_up);

    let summary = frame_log_file::summarize(&live.path).unwrap();
    let frames = BROKEN_PERIODS as u64 * u64::from(PERIOD);
    assert_eq!(summary.blocks, Some(BROKEN_PERIODS as u64));
    assert_eq!(summary.frames_recorded, frames);
    let end = summary.end.unwrap();
    assert_eq!(end.reason, StreamEndReason::Stopped);
    assert_eq!(end.at_frame, frames);
    assert_eq!(of(&live.out, "capture_stopped").len(), 1, "{:?}", live.out);
}
