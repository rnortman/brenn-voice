//! The replay's tests, on recordings written in memory through the capture
//! stream's own writer and its roll: one test per row of the mapping, the
//! replay's ends, its refusals before anything is written, and its limits.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use aec_beams_pipeline::{PipelineError, Rings, Said};
use block_relay::{Consumer, Handed};
use brenn_stage::{ClockId, EpochId, FrameSource, StreamKey};
use event_lines::Lines;
use frame_log::{
    FrameLogReader, HostMicros, LogMeta, Selection, series_walk, write_header, write_record,
};
use front_end_lines::Detail;
use recorded_series::{
    BLOCK, CLOCK_ID, Capture, EPOCH, ID, RATE, ROLES, STREAM_KEY, Shared, as_schema_2, name, of,
    parsed, walk_of, without_ts,
};
use serde_json::Value;
use wire_frames::wide::{FrontEndDropCause, LossCause};

use crate::front::{Announcement, Follow, FrontEnd, build};
use crate::replay::{
    EndKind, Ended, REPRODUCIBLE_EVENTS, ReplayEnd, Replayed as ReplayedConsumer, replay,
    replay_with,
};
use crate::settings::{FrontArgs, LinesArgs, PipelineArgs};

fn args() -> FrontArgs {
    FrontArgs {
        pipeline: PipelineArgs {
            cancelled_stream_key: 8,
            beams_stream_key: 9,
            canceller_partitions: 1,
            canceller_drift: 0.99,
            array_mics: 2,
            array_spacing_frames: 1.0,
            beam_angles_deg: vec![90.0],
            retain_frames: 1000,
            reference_block_frames: 256,
            reference_floor: 0.0,
        },
        lines: LinesArgs {
            lines: Detail::Messages,
            lines_out: "replay.jsonl".to_owned(),
        },
    }
}

/// A replay's end, its own lines and the front end's.
struct Replayed {
    end: ReplayEnd,
    out: Vec<Value>,
    front: Vec<Value>,
}

impl Replayed {
    fn ended(&self) -> &Ended {
        match &self.end {
            ReplayEnd::Ended(ended) => ended,
            other => panic!("the replay did not run: {other:?}"),
        }
    }

    fn out_of(&self, event: &str) -> Vec<&Value> {
        of(&self.out, event)
    }

    /// Each `front_end_discontinuity`: its cause, where and how many frames.
    fn discontinuities(&self) -> Vec<(String, u64, Option<u64>)> {
        of(&self.front, "front_end_discontinuity")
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
}

fn run_with(files: &[(String, Vec<u8>)], front: &FrontArgs) -> Replayed {
    let mut out = Lines::new("test", Vec::new());
    let lines = Shared::default();
    let end = replay(
        walk_of(files),
        front,
        &mut out,
        Lines::new("test", lines.clone()),
    );
    let front = lines.lines();
    Replayed {
        end,
        out: parsed(&out.into_inner()),
        front,
    }
}

fn run(files: &[(String, Vec<u8>)]) -> Replayed {
    run_with(files, &args())
}

/// The lines a replay can reproduce, without `ts_ms`.
fn reproducible(lines: &[Value]) -> Vec<Value> {
    recorded_series::reproducible(lines, &REPRODUCIBLE_EVENTS)
}

#[test]
fn audio_is_handed_as_blocks_and_the_replay_states_what_it_replays() {
    let mut c = Capture::new(&ROLES);
    c.blocks(8);
    let files = c.end();
    let r = run(&files);
    let ended = r.ended();
    assert_eq!(ended.end, EndKind::RecordingEnd);
    assert!(ended.whole(), "{ended:?}");
    assert_eq!((ended.blocks, ended.frames), (8, 8 * BLOCK));
    assert_eq!(
        (ended.first_frame, ended.end_frame),
        (Some(0), Some(8 * BLOCK))
    );
    assert_eq!(ended.tail.as_ref().unwrap().name(), "ended");
    assert!(r.discontinuities().is_empty(), "{:?}", r.front);

    let observations = of(&r.front, "front_end_observation");
    assert_eq!(observations.len(), 2 * 8, "one per microphone per block");
    for o in &observations {
        assert_eq!(o["epoch_id"], "0123456789abcdef");
    }

    let events: Vec<&str> = r.out.iter().map(|l| l["event"].as_str().unwrap()).collect();
    assert_eq!(
        events,
        ["replay_started", "front_end_started", "replay_ended"]
    );
    let started = r.out_of("replay_started")[0];
    assert_eq!(started["record_id"], ID);
    assert_eq!(started["files"], serde_json::json!([name(0)]));
    assert_eq!(started["stream_key"], STREAM_KEY);
    assert_eq!(started["clock_id"], CLOCK_ID);
    assert_eq!(started["nominal_rate_hz"], RATE);
    assert_eq!(started["epoch_id"], "0123456789abcdef");
    assert_eq!(
        started["host_boot_id"],
        "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0"
    );
    assert_eq!(started["missing_prefix"], Value::Null);
    let front = r.out_of("front_end_started")[0];
    assert!(front.get("queue_blocks").is_none(), "{front}");
    assert_eq!(front["streams"]["captured"], STREAM_KEY);
    let ended_line = r.out_of("replay_ended")[0];
    assert_eq!(ended_line["end"], "recording_end");
    assert_eq!(ended_line["stream_key"], STREAM_KEY);
    assert_eq!(ended_line["epoch_id"], "0123456789abcdef");
    assert_eq!(ended_line["blocks"], 8);
    assert_eq!(ended_line["tail"]["end"], "ended");
    assert!(r.out_of("front_end_time").is_empty());
}

#[test]
fn a_front_end_drop_is_a_drop_of_its_recorded_cause_and_its_audio_is_not_handed() {
    let mut c = Capture::new(&ROLES);
    c.blocks(3);
    c.dropped_block(FrontEndDropCause::QueueFull);
    c.dropped_block(FrontEndDropCause::CatchingUp);
    c.blocks(3);
    let files = c.end();
    let r = run(&files);
    let ended = r.ended();
    assert_eq!((ended.blocks, ended.front_end_losses), (6, 2));
    assert_eq!(ended.end_frame, Some(8 * BLOCK));
    assert_eq!(
        r.discontinuities(),
        [
            ("dropped_queue_full".to_owned(), 3 * BLOCK, Some(BLOCK)),
            ("dropped_catching_up".to_owned(), 4 * BLOCK, Some(BLOCK)),
        ]
    );
}

#[test]
fn a_schema_2_front_end_loss_is_a_drop_whose_cause_was_not_recorded() {
    let mut c = Capture::new(&ROLES);
    c.blocks(3);
    c.dropped_block(FrontEndDropCause::QueueFull);
    c.blocks(3);
    let files = as_schema_2(&c.end());
    let r = run(&files);
    let ended = r.ended();
    assert_eq!((ended.blocks, ended.front_end_losses), (6, 1));
    assert_eq!(ended.end_frame, Some(7 * BLOCK));
    assert_eq!(
        r.discontinuities(),
        [(
            "dropped_cause_not_recorded".to_owned(),
            3 * BLOCK,
            Some(BLOCK)
        )]
    );
}

#[test]
fn a_capture_s_loss_is_a_gap_of_its_cause_as_recorded() {
    let mut c = Capture::new(&ROLES);
    c.blocks(2);
    c.gap(LossCause::Overrun, None);
    c.blocks(2);
    c.gap(LossCause::Suspend, Some(100));
    c.blocks(2);
    c.gap(LossCause::TransferError, Some(50));
    c.blocks(2);
    let files = c.end();
    let r = run(&files);
    let ended = r.ended();
    assert_eq!((ended.blocks, ended.capture_gaps), (8, 3));
    assert_eq!(ended.end_frame, Some(8 * BLOCK + 150));
    assert_eq!(
        r.discontinuities(),
        [
            ("overrun".to_owned(), 2 * BLOCK, None),
            ("suspend".to_owned(), 4 * BLOCK, Some(100)),
            ("transfer_error".to_owned(), 6 * BLOCK + 100, Some(50)),
        ]
    );
    assert!(r.out_of("replay_limit").is_empty());
}

#[test]
fn a_recorder_s_loss_is_a_drop_by_the_recorder_over_its_frames_and_a_limit() {
    let mut c = Capture::new(&ROLES);
    c.blocks(2);
    c.gap(LossCause::WriterBacklog, Some(BLOCK));
    c.blocks(2);
    let files = c.end();
    let r = run(&files);
    let ended = r.ended();
    assert_eq!((ended.blocks, ended.writer_backlog_losses), (4, 1));
    assert_eq!(ended.capture_gaps, 0);
    assert_eq!(
        r.discontinuities(),
        [("dropped_by_recorder".to_owned(), 2 * BLOCK, Some(BLOCK))]
    );
    let limits = r.out_of("replay_limit");
    assert_eq!(limits.len(), 1);
    assert_eq!(limits[0]["kind"], "writer_backlog");
    assert_eq!(limits[0]["at_frame"], 2 * BLOCK);
    assert_eq!(limits[0]["frames"], BLOCK);
    assert_eq!(limits[0]["stream_key"], STREAM_KEY);
    assert_eq!(limits[0]["epoch_id"], "0123456789abcdef");
}

#[test]
fn every_other_step_hands_nothing() {
    // A hello, a `Describe`, a segment's opening, the reads and the end are
    // all steps; only the audio reaches the front end.
    let mut c = Capture::new(&ROLES);
    c.blocks(1);
    let files = c.end();
    let r = run(&files);
    let ended = r.ended();
    assert_eq!(
        (ended.blocks, ended.front_end_losses, ended.capture_gaps),
        (1, 0, 0)
    );
    assert!(r.discontinuities().is_empty());
}

#[test]
fn a_writer_backlog_loss_with_no_count_ends_the_replay_as_refused() {
    let mut c = Capture::new(&ROLES);
    c.blocks(2);
    c.gap(LossCause::WriterBacklog, None);
    c.blocks(2);
    let files = c.end();
    let r = run(&files);
    let ended = r.ended();
    assert_eq!(ended.end, EndKind::Refused);
    assert!(!ended.whole());
    assert_eq!(ended.blocks, 2);
    assert_eq!(ended.tail, None);
    let detail = ended.detail.as_deref().unwrap();
    assert!(
        detail.contains("writer_backlog") && detail.contains("no count"),
        "{detail}"
    );
    assert!(r.out_of("replay_limit").is_empty());
    assert_eq!(r.out_of("replay_ended")[0]["end"], "refused");
}

#[test]
fn a_recorded_jump_ends_the_replay_as_the_front_end_s_refusal() {
    let mut c = Capture::new(&ROLES);
    c.blocks(2);
    c.block_at(3 * BLOCK, None);
    c.blocks(1);
    let files = c.end();
    let r = run(&files);
    let ended = r.ended();
    assert_eq!(ended.end, EndKind::Refused);
    assert_eq!(ended.blocks, 2);
    let detail = ended.detail.as_deref().unwrap();
    assert!(detail.starts_with("the front end refused: "), "{detail}");
    // Not finished: no depth line closes an interval after a refusal.
    assert!(of(&r.front, "front_end_depth").is_empty(), "{:?}", r.front);
}

/// A follower that counts the beams' frames it is shown, reading each time
/// from where it last read, and writes a `followed` line after each
/// discontinuity's.
/// What it counted, `wrote` calls and beams' frames, is shared with the test.
#[derive(Default)]
struct Counting {
    beams_read_to: Option<u64>,
    counted: Arc<Mutex<(u64, u64)>>,
}

impl Follow<Shared> for Counting {
    fn wrote(&mut self, rings: Rings<'_>, _: &mut Lines<Shared>) {
        let held = rings.beams.held();
        let from = self
            .beams_read_to
            .map_or(held.start(), |s| s.max(held.start()));
        let mut counted = self.counted.lock().unwrap();
        counted.0 += 1;
        counted.1 += held.end().saturating_sub(from);
        self.beams_read_to = Some(held.end().max(from));
    }

    fn said(&mut self, said: &Said, lines: &mut Lines<Shared>) {
        if let Said::Discontinuity(d) = said {
            lines.emit(
                "followed",
                &serde_json::json!({ "start_frame": d.address.span.start() }),
            );
        }
    }
}

/// The front end with a follower behind it, as a replay's consumer.
struct Following {
    front: FrontEnd<Shared>,
    announcement: Announcement,
    follow: Counting,
}

impl Consumer for Following {
    type Error = PipelineError;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), PipelineError> {
        self.front.handed_with(handed, &mut self.follow)
    }

    fn spent(&mut self, frames: u64, spent_us: u64) {
        self.front.spent(frames, spent_us);
    }

    fn finish(&mut self) -> Result<(), PipelineError> {
        self.front.finish()
    }
}

impl ReplayedConsumer for Following {
    fn started<W: Write>(&self, out: &mut Lines<W>) {
        front_end_lines::started(out, &self.announcement.started(None));
    }

    fn lines_failed(&self) -> bool {
        self.front.lines_failed()
    }

    fn refuser(&self) -> &'static str {
        "the front end"
    }
}

/// `replay_with` given the front end built and started as `replay` builds
/// it, with a follower behind it, is `replay`: the same lines on both
/// writers and the same end. The follower's lines sit among the front end's,
/// each directly after the discontinuity it follows, and it was shown the
/// beams.
#[test]
fn replay_with_a_follower_is_replay_and_the_follower_follows() {
    let mut c = Capture::new(&ROLES);
    c.blocks(4);
    c.dropped_block(FrontEndDropCause::QueueFull);
    c.blocks(3);
    c.gap(LossCause::Overrun, None);
    c.blocks(3);
    c.gap(LossCause::Suspend, Some(100));
    c.blocks(3);
    let files = c.end();
    let plain = run(&files);

    let mut out = Lines::new("test", Vec::new());
    let lines = Shared::default();
    let follow = Counting::default();
    let counted = follow.counted.clone();
    let end = replay_with(walk_of(&files), &mut out, None, |recorded| {
        let built = build(&args(), recorded.captured, recorded.clock, recorded.spec)?;
        let (front, announcement) = built.start(recorded.epoch, Lines::new("test", lines.clone()));
        Ok(Following {
            front,
            announcement,
            follow,
        })
    });
    let front = lines.lines();
    let out = parsed(&out.into_inner());

    let strip = |l: &[Value]| -> Vec<Value> { l.iter().map(without_ts).collect() };
    let own: Vec<Value> = front
        .iter()
        .filter(|l| l["event"] != "followed")
        .cloned()
        .collect();
    assert_eq!(strip(&own), strip(&plain.front));
    assert_eq!(strip(&out), strip(&plain.out));
    assert_eq!(end, plain.end);

    let followed: Vec<usize> = (0..front.len())
        .filter(|&i| front[i]["event"] == "followed")
        .collect();
    assert_eq!(followed.len(), 3);
    for i in followed {
        let before = &front[i - 1];
        assert_eq!(before["event"], "front_end_discontinuity");
        assert_eq!(front[i]["start_frame"], before["at_frame"]);
    }
    // Thirteen blocks handed: every block and every discontinuity shows the
    // rings at least once, and the beams' frames shown are at most those of
    // the blocks.
    let (wrote, beams_frames) = *counted.lock().unwrap();
    assert!(wrote >= 13 + 3, "{wrote}");
    assert!(
        beams_frames > 0 && beams_frames <= 13 * BLOCK,
        "{beams_frames}"
    );
}

/// A consumer `start` refuses is unbuildable with the refusal's text, and
/// nothing is written.
#[test]
fn replay_with_a_refused_start_is_unbuildable_and_writes_nothing() {
    let mut c = Capture::new(&ROLES);
    c.blocks(2);
    let files = c.end();
    let mut out = Lines::new("test", Vec::new());
    let mut seen = None;
    let end = replay_with(walk_of(&files), &mut out, None, |recorded| {
        seen = Some((recorded.captured, recorded.clock, recorded.epoch));
        Err::<Following, _>("no consumer".to_owned())
    });
    assert_eq!(end, ReplayEnd::Unbuildable("no consumer".to_owned()));
    assert!(out.into_inner().is_empty());
    let (captured, clock, epoch) = seen.unwrap();
    assert_eq!(captured, StreamKey(STREAM_KEY));
    assert_eq!(clock.id, ClockId(CLOCK_ID));
    assert_eq!(clock.nominal_hz.get(), RATE);
    assert_eq!(epoch, EpochId(EPOCH));
}

/// The recorded stream states the pod as the hello names it and the period
/// as the first header grants it.
#[test]
fn the_recorded_stream_states_the_hello_s_pod_and_the_granted_period() {
    for block in [BLOCK, 160] {
        let mut c = Capture::with_block(&ROLES, block);
        c.blocks(2);
        let files = c.end();
        let mut out = Lines::new("test", Vec::new());
        let mut seen = None;
        let end = replay_with(walk_of(&files), &mut out, None, |recorded| {
            seen = Some((recorded.pod.to_owned(), recorded.period_frames));
            Err::<Following, _>("no consumer".to_owned())
        });
        assert_eq!(end, ReplayEnd::Unbuildable("no consumer".to_owned()));
        assert_eq!(
            seen,
            Some(("flex-bench".to_owned(), u32::try_from(block).unwrap()))
        );
    }
}

#[test]
fn a_rolled_recording_replays_as_the_same_items_in_one_file() {
    let script = |rolls: &[usize]| {
        let mut c = Capture::new(&ROLES);
        for item in 0..7 {
            if rolls.contains(&item) {
                c.roll();
            }
            match item {
                0 | 2 | 6 => c.blocks(3),
                1 => c.gap(LossCause::Overrun, None),
                3 => c.dropped_block(FrontEndDropCause::CatchingUp),
                4 => c.gap(LossCause::WriterBacklog, Some(BLOCK)),
                5 => c.blocks(1),
                _ => unreachable!(),
            }
        }
        c.end()
    };
    let whole = run(&script(&[]));
    // One roll inside a segment, one directly after a loss.
    let rolled_files = script(&[3, 5]);
    assert_eq!(rolled_files.len(), 3);
    let rolled = run(&rolled_files);
    assert_eq!(reproducible(&rolled.front), reproducible(&whole.front));
    assert!(!reproducible(&whole.front).is_empty());
    let references = of(&whole.front, "front_end_reference");
    assert!(
        references.iter().any(|r| r["active"] == true),
        "{references:?}"
    );
    assert!(
        references.iter().any(|r| r["active"] == false),
        "{references:?}"
    );
    assert_eq!(rolled.ended().blocks, whole.ended().blocks);
    assert_eq!(rolled.ended().end_frame, whole.ended().end_frame);
    assert!(rolled.ended().whole());
    let limits = |r: &Replayed| -> Vec<Value> { reproducible_limits(&r.out) };
    assert_eq!(limits(&rolled), limits(&whole));
}

fn reproducible_limits(lines: &[Value]) -> Vec<Value> {
    of(lines, "replay_limit")
        .into_iter()
        .map(|l| {
            let mut l = l.clone();
            l.as_object_mut().unwrap().remove("ts_ms");
            l
        })
        .collect()
}

#[test]
fn a_missing_prefix_is_stated_and_a_limit_at_the_first_surviving_index() {
    let mut c = Capture::new(&ROLES);
    c.blocks(3);
    c.roll();
    c.blocks(3);
    let files = c.end();
    let r = run(&files[1..]);
    let ended = r.ended();
    assert_eq!(ended.first_frame, Some(3 * BLOCK));
    assert!(ended.whole());
    let started = r.out_of("replay_started")[0];
    assert_eq!(started["missing_prefix"]["rolled_from"], name(0));
    assert_eq!(started["missing_prefix"]["files"], 1);
    let limits = r.out_of("replay_limit");
    assert_eq!(limits.len(), 1);
    assert_eq!(limits[0]["kind"], "missing_prefix");
    assert_eq!(limits[0]["at_frame"], 3 * BLOCK);
    assert_eq!(limits[0]["frames"], Value::Null);
}

#[test]
fn files_absent_between_present_ones_are_refused_before_anything_is_written() {
    let mut c = Capture::new(&ROLES);
    for _ in 0..2 {
        c.blocks(2);
        c.roll();
    }
    c.blocks(2);
    let files = c.end();
    let holed = [files[0].clone(), files[2].clone()];
    let r = run(&holed);
    match &r.end {
        ReplayEnd::NotStarted(text) => {
            assert!(text.contains(&name(0)) && text.contains(&name(2)), "{text}");
            assert!(text.contains("1 file(s)"), "{text}");
        }
        other => panic!("{other:?}"),
    }
    assert!(r.out.is_empty() && r.front.is_empty());
}

#[test]
fn channel_names_that_are_not_roles_are_refused_with_the_names() {
    let mut c = Capture::new(&["reference", "left", "right"]);
    c.blocks(1);
    let files = c.end();
    let r = run(&files);
    match &r.end {
        ReplayEnd::NotStarted(text) => {
            assert!(text.contains("left") && text.contains("right"), "{text}");
        }
        other => panic!("{other:?}"),
    }
    assert!(r.out.is_empty() && r.front.is_empty());
}

#[test]
fn a_front_end_the_pipeline_refuses_over_the_recorded_stream_is_a_usage_text() {
    let mut c = Capture::new(&ROLES);
    c.blocks(1);
    let files = c.end();
    let mut same_key = args();
    same_key.pipeline.cancelled_stream_key = STREAM_KEY;
    let r = run_with(&files, &same_key);
    match &r.end {
        ReplayEnd::Unbuildable(text) => assert!(text.starts_with("the front end: "), "{text}"),
        other => panic!("{other:?}"),
    }
    assert!(r.out.is_empty() && r.front.is_empty());
}

#[test]
fn a_torn_last_file_is_replayed_to_its_tear_and_is_whole() {
    let mut c = Capture::new(&ROLES);
    c.blocks(4);
    let mut files = c.end();
    let last = &mut files[0].1;
    // Cut into the end's record.
    last.truncate(last.len() - 3);
    let r = run(&files);
    let ended = r.ended();
    assert_eq!(ended.end, EndKind::RecordingEnd);
    assert_eq!(ended.tail.as_ref().unwrap().name(), "torn");
    assert!(ended.whole());
    assert_eq!(ended.blocks, 4);
}

#[test]
fn a_series_refusal_stops_at_the_position_reached_and_is_not_whole() {
    // A first file that ended, followed by a later file: no roll leaves it.
    let mut ended_first = Capture::new(&ROLES);
    ended_first.blocks(2);
    let mut rolled = Capture::new(&ROLES);
    rolled.blocks(2);
    rolled.roll();
    rolled.blocks(2);
    let files = [ended_first.end().remove(0), rolled.end().remove(1)];
    let r = run(&files);
    let ended = r.ended();
    assert_eq!(ended.end, EndKind::SeriesRefused);
    assert_eq!(ended.tail.as_ref().unwrap().name(), "refused");
    assert_eq!(ended.tail.as_ref().unwrap().unread, [name(1)]);
    assert!(!ended.whole());
    assert_eq!(ended.blocks, 2);
    assert_eq!(
        (ended.first_frame, ended.end_frame),
        (Some(0), Some(2 * BLOCK))
    );
}

/// The byte offset of each record of `bytes`, a frame log, and of its end.
fn record_offsets(bytes: &[u8]) -> Vec<usize> {
    let mut reader = FrameLogReader::new(bytes).unwrap();
    let mut offsets = vec![reader.offset() as usize];
    while reader.next().is_some() {
        offsets.push(reader.offset() as usize);
    }
    offsets
}

/// One file of `blocks` blocks, its header changed by `edit`.
fn reheaded(blocks: u64, edit: impl FnOnce(&mut LogMeta)) -> Vec<(String, Vec<u8>)> {
    let mut c = Capture::new(&ROLES);
    c.blocks(blocks);
    let mut files = c.end();
    let reader = FrameLogReader::new(&files[0].1[..]).unwrap();
    let mut meta = reader.meta().clone();
    let offset = reader.offset() as usize;
    edit(&mut meta);
    let mut bytes = Vec::new();
    write_header(&mut bytes, &meta).unwrap();
    bytes.extend_from_slice(&files[0].1[offset..]);
    files[0].1 = bytes;
    files
}

/// Assert the replay of `files` was refused at start with a text that
/// starts with `text`, and wrote nothing.
fn not_started(r: &Replayed, text: &str) {
    match &r.end {
        ReplayEnd::NotStarted(t) => assert!(t.starts_with(text), "{t}"),
        other => panic!("{other:?}"),
    }
    assert!(r.out.is_empty() && r.front.is_empty());
}

#[test]
fn a_recording_without_a_capture_or_a_timebase_is_refused_before_anything_is_written() {
    let words = "the recording states no stream key, clock or epoch";
    let no_timebase = reheaded(1, |m| m.capture.as_mut().unwrap().timebase = None);
    not_started(&run(&no_timebase), words);
    let no_capture = reheaded(1, |m| m.capture = None);
    not_started(&run(&no_capture), words);
}

#[test]
fn a_recording_with_no_hello_or_no_describe_is_refused_before_anything_is_written() {
    let mut c = Capture::new(&ROLES);
    c.blocks(1);
    let whole = c.end();
    let offsets = record_offsets(&whole[0].1);

    let mut head_only = whole.clone();
    head_only[0].1.truncate(offsets[0]);
    let r = run(&head_only);
    not_started(&r, "the recording has no hello: ");
    let ReplayEnd::NotStarted(text) = &r.end else {
        unreachable!()
    };
    assert!(text.contains("(unterminated)"), "{text}");

    let mut hello_only = whole.clone();
    hello_only[0].1.truncate(offsets[1]);
    not_started(
        &run(&hello_only),
        "the recording names no channels after its hello: ",
    );

    // The hello, then the records after the `Describe`.
    let mut no_describe = whole.clone();
    let bytes = &whole[0].1;
    no_describe[0].1 = [&bytes[..offsets[1]], &bytes[offsets[2]..]].concat();
    let r = run(&no_describe);
    not_started(&r, "the recording names no channels after its hello: ");
    let ReplayEnd::NotStarted(text) = &r.end else {
        unreachable!()
    };
    assert!(text.contains("(corrupt)"), "{text}");
}

/// A reader of `bytes` whose reads fail once they reach `fails_at`.
struct FailsAt<'a> {
    bytes: &'a [u8],
    at: usize,
    fails_at: usize,
}

impl Read for FailsAt<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.at >= self.fails_at {
            return Err(std::io::Error::other("the disk went away"));
        }
        let n = buf
            .len()
            .min(self.fails_at - self.at)
            .min(self.bytes.len() - self.at);
        buf[..n].copy_from_slice(&self.bytes[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Replay the one file `bytes`, named `name(0)`, through a reader that
/// fails at `fails_at`.
fn run_failing_at(bytes: &[u8], fails_at: usize) -> Replayed {
    let selection = Selection::of_names(&[name(0)]).unwrap();
    let open = |_| {
        FrameLogReader::new(FailsAt {
            bytes,
            at: 0,
            fails_at,
        })
    };
    let walk = series_walk(selection, open).unwrap();
    let mut out = Lines::new("test", Vec::new());
    let lines = Shared::default();
    let end = replay(walk, &args(), &mut out, Lines::new("test", lines.clone()));
    let front = lines.lines();
    Replayed {
        end,
        out: parsed(&out.into_inner()),
        front,
    }
}

#[test]
fn a_read_that_fails_before_the_describe_is_refused_before_anything_is_written() {
    let mut c = Capture::new(&ROLES);
    c.blocks(1);
    let files = c.end();
    let offsets = record_offsets(&files[0].1);
    let r = run_failing_at(&files[0].1, offsets[1]);
    not_started(&r, "reading the recording: ");
    let ReplayEnd::NotStarted(text) = &r.end else {
        unreachable!()
    };
    assert!(
        text.contains(&name(0)) && text.contains("the disk went away"),
        "{text}"
    );
}

#[test]
fn a_read_that_fails_part_way_ends_the_replay_finished_and_not_whole() {
    // Where the second block's records end: the start of the two-block
    // capture's end record.
    let mut two = Capture::new(&ROLES);
    two.blocks(2);
    let two = two.end();
    let offsets = record_offsets(&two[0].1);
    let after_two = offsets[offsets.len() - 2];
    let mut four = Capture::new(&ROLES);
    four.blocks(4);
    let four = four.end();

    let r = run_failing_at(&four[0].1, after_two);
    let ended = r.ended();
    assert_eq!(ended.end, EndKind::ReadFailed);
    assert!(!ended.whole());
    assert_eq!(ended.blocks, 2);
    assert_eq!(
        (ended.first_frame, ended.end_frame),
        (Some(0), Some(2 * BLOCK))
    );
    assert!(ended.tail.is_none());
    let detail = ended.detail.as_deref().unwrap();
    assert!(
        detail.starts_with(&name(0)) && detail.contains("the disk went away"),
        "{detail}"
    );
    let line = r.out_of("replay_ended")[0];
    assert_eq!(line["end"], "read_failed");
    assert_eq!(line["detail"], detail);
    // Finished: the open interval's depth line is written, one per
    // microphone, over the two blocks handed.
    let depth = of(&r.front, "front_end_depth");
    assert_eq!(depth.len(), 2, "{:?}", r.front);
    assert!(
        depth.iter().all(|d| d["end_frame"] == 2 * BLOCK),
        "{depth:?}"
    );
}

/// The front end as `replay` builds it, refusing at its finish.
struct RefusesAtFinish {
    front: FrontEnd<Shared>,
    announcement: Announcement,
}

impl Consumer for RefusesAtFinish {
    type Error = String;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), String> {
        self.front.handed(handed).map_err(|e| e.to_string())
    }

    fn spent(&mut self, frames: u64, spent_us: u64) {
        self.front.spent(frames, spent_us);
    }

    fn finish(&mut self) -> Result<(), String> {
        self.front.finish().map_err(|e| e.to_string())?;
        Err("an input past the recording's end".to_owned())
    }
}

impl ReplayedConsumer for RefusesAtFinish {
    fn started<W: Write>(&self, out: &mut Lines<W>) {
        front_end_lines::started(out, &self.announcement.started(None));
    }

    fn lines_failed(&self) -> bool {
        self.front.lines_failed()
    }

    fn refuser(&self) -> &'static str {
        "the finishing consumer"
    }
}

/// [`RefusesAtFinish`]'s refusal as a replay states it.
const REFUSED_AT_FINISH: &str = "the finishing consumer refused: an input past the recording's end";

/// The replay of `walk` through [`RefusesAtFinish`]: its end and its own
/// lines.
fn refused_at_finish<R: Read, O>(walk: frame_log::SeriesWalk<R, O>) -> (Ended, Vec<Value>)
where
    O: FnMut(usize) -> Result<FrameLogReader<R>, frame_log::FrameLogError>,
{
    let mut out = Lines::new("test", Vec::new());
    let end = replay_with(walk, &mut out, None, |recorded| {
        let built = build(&args(), recorded.captured, recorded.clock, recorded.spec)?;
        let (front, announcement) =
            built.start(recorded.epoch, Lines::new("test", Shared::default()));
        Ok(RefusesAtFinish {
            front,
            announcement,
        })
    });
    let ReplayEnd::Ended(ended) = end else {
        panic!("{end:?}")
    };
    (ended, parsed(&out.into_inner()))
}

#[test]
fn a_refusal_at_the_consumer_s_finish_ends_a_walk_that_reached_the_end_as_refused() {
    let files = c_with_blocks(4);
    let (ended, out) = refused_at_finish(walk_of(&files));
    assert_eq!(ended.end, EndKind::Refused);
    assert_eq!(ended.detail.as_deref(), Some(REFUSED_AT_FINISH));
    assert_eq!(ended.tail.as_ref().unwrap().name(), "ended");
    assert_eq!(ended.blocks, 4);
    assert!(!ended.whole());
    assert_eq!(ended.not_whole(), [REFUSED_AT_FINISH]);
    let line = of(&out, "replay_ended")[0];
    assert_eq!(line["end"], "refused");
    assert_eq!(line["detail"], REFUSED_AT_FINISH);
    assert_eq!(line["tail"]["end"], "ended");
}

#[test]
fn a_walk_that_stopped_short_keeps_its_end_and_the_consumer_s_finish_is_not_asked() {
    // A read that fails part-way.
    let files = c_with_blocks(4);
    let offsets = record_offsets(&files[0].1);
    let selection = Selection::of_names(&[name(0)]).unwrap();
    let bytes = &files[0].1;
    let open = |_| {
        FrameLogReader::new(FailsAt {
            bytes,
            at: 0,
            fails_at: offsets[offsets.len() - 2],
        })
    };
    let (ended, _) = refused_at_finish(series_walk(selection, open).unwrap());
    assert_eq!(ended.end, EndKind::ReadFailed);
    let detail = ended.detail.as_deref().unwrap();
    assert!(detail.contains("the disk went away"), "{detail}");
    assert!(ended.tail.is_none());

    // A last file whose tail is corrupt.
    let mut files = c_with_blocks(4);
    write_record(&mut files[0].1, HostMicros(1), &[0xff, 0xff, 0xff]).unwrap();
    let (ended, _) = refused_at_finish(walk_of(&files));
    assert_eq!(ended.end, EndKind::RecordingEnd);
    assert_eq!(ended.tail.as_ref().unwrap().name(), "corrupt");
    let detail = ended.detail.as_deref().unwrap();
    assert!(!detail.contains("an input past"), "{detail}");
    assert!(!ended.whole());
}

/// The files of a capture of `blocks` blocks.
fn c_with_blocks(blocks: u64) -> Vec<(String, Vec<u8>)> {
    let mut c = Capture::new(&ROLES);
    c.blocks(blocks);
    c.end()
}

/// A writer every write to fails.
struct Fails;

impl Write for Fails {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("no space left"))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The replay of `files` with front-end lines that refuse every write, and
/// the replay's own lines.
fn replayed_into_failing_lines(files: &[(String, Vec<u8>)]) -> (Ended, Vec<Value>) {
    let mut out = Lines::new("test", Vec::new());
    let end = replay(walk_of(files), &args(), &mut out, Lines::new("test", Fails));
    let ReplayEnd::Ended(ended) = end else {
        panic!("{end:?}")
    };
    (ended, parsed(&out.into_inner()))
}

#[test]
fn a_lines_file_that_stops_taking_writes_is_not_a_whole_replay() {
    let mut c = Capture::new(&ROLES);
    c.blocks(4);
    let files = c.end();
    let (ended, out) = replayed_into_failing_lines(&files);
    assert_eq!(ended.end, EndKind::RecordingEnd);
    assert!(ended.lines_failed);
    assert!(!ended.whole());
    assert_eq!(ended.not_whole(), ["a write of the lines failed"]);
    assert_eq!(of(&out, "replay_ended")[0]["lines_failed"], true);

    let whole = run(&files);
    assert!(!whole.ended().lines_failed && whole.ended().whole());
    assert!(whole.ended().not_whole().is_empty());
    assert_eq!(whole.out_of("replay_ended")[0]["lines_failed"], false);
}

/// A writer that takes every line but `replay_ended`.
#[derive(Default)]
struct FailsAtTheEnd(Vec<u8>);

impl Write for FailsAtTheEnd {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.windows(14).any(|w| w == b"\"replay_ended\"") {
            return Err(std::io::Error::other("the reader went away"));
        }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_replay_ended_line_that_is_not_written_is_not_a_whole_replay() {
    let mut c = Capture::new(&ROLES);
    c.blocks(4);
    let files = c.end();
    let mut out = Lines::new("test", FailsAtTheEnd::default());
    let lines = Shared::default();
    let end = replay(
        walk_of(&files),
        &args(),
        &mut out,
        Lines::new("test", lines.clone()),
    );
    let ReplayEnd::Ended(ended) = end else {
        panic!("{end:?}")
    };
    assert_eq!(ended.end, EndKind::RecordingEnd);
    assert!(ended.lines_failed);
    assert_eq!(ended.not_whole(), ["a write of the lines failed"]);
    let out = parsed(&out.into_inner().0);
    assert_eq!(of(&out, "replay_started").len(), 1);
    assert!(of(&out, "replay_ended").is_empty(), "{out:?}");
}

#[test]
fn a_replay_not_whole_for_two_reasons_states_both() {
    let mut ended_first = Capture::new(&ROLES);
    ended_first.blocks(2);
    let mut rolled = Capture::new(&ROLES);
    rolled.blocks(2);
    rolled.roll();
    rolled.blocks(2);
    let files = [ended_first.end().remove(0), rolled.end().remove(1)];
    let (ended, _) = replayed_into_failing_lines(&files);
    assert_eq!(ended.end, EndKind::SeriesRefused);
    let detail = ended.detail.as_deref().expect("a refusal states its text");
    assert_eq!(ended.not_whole(), [detail, "a write of the lines failed"]);
}

/// What a [`Logged`] consumer was handed: the kind and the first frame of
/// each item, in order.
type Log = Arc<Mutex<Vec<(&'static str, u64)>>>;

/// A consumer that takes everything and logs it.
struct Logged(Log);

impl Consumer for Logged {
    type Error = String;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), String> {
        let item = match handed {
            Handed::Block(block) => ("block", block.first_frame()),
            Handed::Gap(gap) => ("gap", gap.at_frame),
            Handed::Dropped(span, _) => ("dropped", span.start()),
        };
        self.0.lock().unwrap().push(item);
        Ok(())
    }

    fn spent(&mut self, _: u64, _: u64) {}

    fn finish(&mut self) -> Result<(), String> {
        Ok(())
    }
}

impl ReplayedConsumer for Logged {
    fn started<W: Write>(&self, _: &mut Lines<W>) {}

    fn lines_failed(&self) -> bool {
        false
    }

    fn refuser(&self) -> &'static str {
        "the log"
    }
}

/// `files` replayed into a [`Logged`] from `from`: the end, the replay's own
/// lines and what was handed.
fn logged_from(
    files: &[(String, Vec<u8>)],
    from: Option<u64>,
) -> (ReplayEnd, Vec<Value>, Vec<(&'static str, u64)>) {
    let log = Log::default();
    let mut out = Lines::new("test", Vec::new());
    let end = replay_with(walk_of(files), &mut out, from, |_| Ok(Logged(log.clone())));
    let handed = log.lock().unwrap().clone();
    (end, parsed(&out.into_inner()), handed)
}

/// A recording of blocks, a front-end loss, a counted gap, a break and the
/// blocks after it.
fn mixed() -> Vec<(String, Vec<u8>)> {
    let mut c = Capture::new(&ROLES);
    c.blocks(3);
    c.dropped_block(FrontEndDropCause::QueueFull);
    c.blocks(2);
    c.gap(LossCause::Suspend, Some(100));
    c.blocks(2);
    c.gap(LossCause::Overrun, None);
    c.block_at(c.position() + 500, None);
    c.blocks(1);
    c.end()
}

/// From the start of each item a replay from the first hands, the replay
/// hands exactly the items from there on, counts only those, writes no
/// limit and states the frame it started from.
#[test]
fn a_replay_from_a_frame_hands_and_counts_only_the_steps_from_there() {
    let files = mixed();
    let (whole_end, whole_out, whole) = logged_from(&files, None);
    let ReplayEnd::Ended(whole_ended) = whole_end else {
        panic!("{whole_end:?}")
    };
    assert_eq!(of(&whole_out, "replay_started")[0].get("from_frame"), None);
    assert_eq!(whole.len(), 12, "{whole:?}");
    for (i, &(_, at)) in whole.iter().enumerate() {
        let (end, out, handed) = logged_from(&files, Some(at));
        let ReplayEnd::Ended(ended) = end else {
            panic!("from {at}: {end:?}")
        };
        assert!(ended.whole(), "from {at}: {ended:?}");
        assert_eq!(handed, whole[i..], "from {at}");
        let count = |kind: &str| handed.iter().filter(|h| h.0 == kind).count() as u64;
        assert_eq!(ended.blocks, count("block"), "from {at}");
        assert_eq!(ended.frames, count("block") * BLOCK, "from {at}");
        assert_eq!(ended.front_end_losses, count("dropped"), "from {at}");
        assert_eq!(ended.capture_gaps, count("gap"), "from {at}");
        assert_eq!(ended.first_frame, whole_ended.first_frame);
        assert_eq!(ended.end_frame, whole_ended.end_frame);
        assert_eq!(of(&out, "replay_started")[0]["from_frame"], at);
        assert!(of(&out, "replay_limit").is_empty(), "from {at}");
    }
}

/// A frame no step starts at ends the replay refused, having handed
/// nothing: inside a block, inside a front-end loss, between a break and
/// the block after it, at the recording's end and past it.
#[test]
fn a_replay_from_a_frame_no_step_starts_at_is_refused() {
    let files = mixed();
    let (_, _, whole) = logged_from(&files, None);
    let lost = whole.iter().find(|h| h.0 == "dropped").unwrap().1;
    let broken = whole.iter().filter(|h| h.0 == "gap").nth(1).unwrap().1;
    let end = whole.last().unwrap().1 + BLOCK;
    for at in [BLOCK / 2, lost + 1, broken + 1, end, end + 1] {
        let (replay_end, out, handed) = logged_from(&files, Some(at));
        let ReplayEnd::Ended(ended) = replay_end else {
            panic!("from {at}: {replay_end:?}")
        };
        assert_eq!(ended.end, EndKind::Refused, "from {at}");
        assert_eq!(
            ended.detail,
            Some(format!("the recording states no step at frame {at}"))
        );
        assert!(handed.is_empty(), "from {at}: {handed:?}");
        assert_eq!((ended.blocks, ended.capture_gaps), (0, 0));
        assert_eq!(of(&out, "replay_ended")[0]["end"], "refused");
    }
}

/// From a frame of a recording whose first file is gone, no prefix limit
/// is written; from none, it is.
#[test]
fn a_replay_from_a_frame_writes_no_missing_prefix_limit() {
    let mut c = Capture::new(&ROLES);
    c.blocks(3);
    c.roll();
    c.blocks(3);
    let files = c.end();
    let (_, out, handed) = logged_from(&files[1..], Some(4 * BLOCK));
    assert_eq!(handed, [("block", 4 * BLOCK), ("block", 5 * BLOCK)]);
    let started = of(&out, "replay_started")[0];
    assert_eq!(started["missing_prefix"]["rolled_from"], name(0));
    assert_eq!(started["from_frame"], 4 * BLOCK);
    assert!(of(&out, "replay_limit").is_empty());
    let (_, out, _) = logged_from(&files[1..], None);
    assert_eq!(of(&out, "replay_limit")[0]["kind"], "missing_prefix");
}
