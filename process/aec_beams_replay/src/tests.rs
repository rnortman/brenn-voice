//! The process's tests, through [`main_with`], on recordings written to a
//! temporary directory through the capture stream's own writer and its roll.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use aec_beams_front_end::replay::REPRODUCIBLE_EVENTS;
use frame_log::capture_stream::SeriesName;
use frame_log::{FrameLogReader, HostMicros, write_header, write_record};
use recorded_series::{BLOCK, Capture, ID, ROLES, STREAM_KEY, name, of, parsed, without_ts};
use serde_json::Value;
use settings::quoted;
use statement_text::{Written, restated, without};
use wire_frames::wide::{FrontEndDropCause, LossCause};

use crate::wake_tests::{save_heads, scoring_of};

use super::*;

/// The front end's sections and nothing else; [`command`] states where the
/// lines go.
pub(crate) const FRONT: &str = "[front_end]
cancelled_stream_key = 8
beams_stream_key = 9
canceller_partitions = 1
canceller_drift = 0.99
array_mics = 2
array_spacing_frames = 1.0
beam_angles_deg = [90]
retain_frames = 1000
reference_block_frames = 256
reference_floor = 0

[front_end_lines]
detail = \"messages\"
out = \"\"
";

pub(crate) type Files = Vec<(String, Vec<u8>)>;

/// What a run of the process gave.
pub(crate) struct Ran {
    pub(crate) code: u8,
    pub(crate) out: Vec<Value>,
    pub(crate) err: String,
    /// The front end's lines file; `None` when it was never created.
    pub(crate) front: Option<Vec<Value>>,
}

impl Ran {
    pub(crate) fn out_of(&self, event: &str) -> Vec<&Value> {
        of(&self.out, event)
    }

    pub(crate) fn front(&self) -> &[Value] {
        self.front.as_deref().expect("the lines file was created")
    }

    pub(crate) fn ended(&self) -> &Value {
        let ended = self.out_of("replay_ended");
        assert_eq!(ended.len(), 1, "{:?}", self.out);
        ended[0]
    }
}

/// `--settings` naming `statement` with the lines going to `lines_out`, then
/// `rest`.
pub(crate) fn command(
    statement: &str,
    lines_out: &Path,
    rest: &[&dyn AsRef<std::ffi::OsStr>],
) -> Written {
    let out = lines_out.to_str().expect("a UTF-8 scratch path");
    statement_text::written(&restated(
        statement,
        "[front_end_lines]",
        "out",
        &quoted(out),
    ))
    .with(rest.iter().map(|a| a.as_ref().to_owned()))
}

pub(crate) fn run_args(args: &[OsString], lines_out: &Path) -> Ran {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = main_with(args, &mut out, &mut err);
    Ran {
        code,
        out: parsed(&out),
        err: String::from_utf8(err).unwrap(),
        front: fs::read(lines_out).ok().map(|b| parsed(&b)),
    }
}

/// Replay `rest` (paths, `--run`) at `messages`, the lines in a fresh file.
fn replay_of(rest: &[&dyn AsRef<std::ffi::OsStr>]) -> Ran {
    replay_at("messages", rest)
}

fn replay_at(detail: &str, rest: &[&dyn AsRef<std::ffi::OsStr>]) -> Ran {
    replay_given(
        &restated(FRONT, "[front_end_lines]", "detail", &quoted(detail)),
        rest,
    )
}

/// Replay `rest` with `statement`, the lines in a fresh file.
pub(crate) fn replay_given(statement: &str, rest: &[&dyn AsRef<std::ffi::OsStr>]) -> Ran {
    let scratch = tempfile::tempdir().unwrap();
    let lines_out = scratch.path().join("front.jsonl");
    run_args(&command(statement, &lines_out, rest).line, &lines_out)
}

/// The lines a replay can reproduce, without `ts_ms`.
pub(crate) fn reproducible(lines: &[Value]) -> Vec<Value> {
    recorded_series::reproducible(lines, &REPRODUCIBLE_EVENTS)
}

/// `files` written into a fresh directory.
pub(crate) fn written(files: &[(String, Vec<u8>)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes) in files {
        fs::write(dir.path().join(name), bytes).unwrap();
    }
    dir
}

/// One list of items: generated signal, a front-end loss, an overrun, a
/// `writer_backlog` loss, and more signal; rolled before each item `rolls`
/// names.
fn script(rolls: &[usize]) -> Files {
    let mut c = Capture::new(&ROLES);
    for item in 0..8 {
        if rolls.contains(&item) {
            c.roll();
        }
        match item {
            0 | 2 | 6 => c.blocks(4),
            1 => c.gap(LossCause::Overrun, Some(100)),
            3 => c.dropped_block(FrontEndDropCause::QueueFull),
            7 => c.dropped_block(FrontEndDropCause::CatchingUp),
            4 => c.gap(LossCause::WriterBacklog, Some(BLOCK)),
            5 => c.blocks(2),
            _ => unreachable!(),
        }
    }
    c.end()
}

/// Rolled inside a segment (before the front-end loss) and directly after
/// the `writer_backlog` loss.
fn series_a() -> Files {
    script(&[3, 5])
}

/// Rolled inside a segment (before the overrun), directly after the
/// overrun, and between two runs of signal.
fn series_b() -> Files {
    script(&[1, 2, 6])
}

#[test]
fn a_recording_in_one_file_or_rolled_anywhere_replays_alike() {
    let mut one = script(&[]);
    assert_eq!(one.len(), 1);
    one[0].0 = "capture.flog".to_owned();
    let one_dir = written(&one);
    let one_file = one_dir.path().join("capture.flog");
    let whole = replay_of(&[&one_file]);
    assert_eq!(whole.code, 0, "{}", whole.err);
    assert!(whole.err.is_empty(), "{}", whole.err);
    let expected = reproducible(whole.front());
    assert!(!of(&expected, "front_end_observation").is_empty());
    assert_eq!(of(&expected, "front_end_discontinuity").len(), 4);
    let verdicts: Vec<&Value> = of(&expected, "front_end_reference")
        .into_iter()
        .map(|r| &r["active"])
        .collect();
    assert!(verdicts.contains(&&Value::Bool(true)), "{verdicts:?}");
    assert!(verdicts.contains(&&Value::Bool(false)), "{verdicts:?}");
    let limits: Vec<Value> = whole
        .out_of("replay_limit")
        .into_iter()
        .map(without_ts)
        .collect();
    assert_eq!(limits.len(), 1);
    assert_eq!(limits[0]["kind"], "writer_backlog");
    assert_eq!(whole.ended()["end"], "recording_end");
    assert_eq!(whole.ended()["front_end_losses"], 2);
    assert_eq!(whole.ended()["writer_backlog_losses"], 1);
    assert_eq!(whole.ended()["capture_gaps"], 1);

    for files in [series_a(), series_b()] {
        assert!(files.len() >= 3);
        let dir = written(&files);
        let r = replay_of(&[&dir.path()]);
        assert_eq!(r.code, 0, "{}", r.err);
        assert_eq!(reproducible(r.front()), expected);
        let rolled_limits: Vec<Value> = r
            .out_of("replay_limit")
            .into_iter()
            .map(without_ts)
            .collect();
        assert_eq!(rolled_limits, limits);
        let started = r.out_of("replay_started")[0];
        let names: Vec<String> = files.iter().map(|f| f.0.clone()).collect();
        assert_eq!(started["files"], serde_json::json!(names));
        assert_eq!(started["missing_prefix"], Value::Null);
        assert_eq!(r.ended()["end_frame"], whole.ended()["end_frame"]);
        assert_eq!(r.ended()["tail"]["end"], "ended");
    }
}

/// Each `front_end_discontinuity` without its flushed spans: its address,
/// cause and length.
fn addressed_discontinuities(lines: &[Value]) -> Vec<Value> {
    of(lines, "front_end_discontinuity")
        .into_iter()
        .map(|d| {
            let mut d = without_ts(d);
            let o = d.as_object_mut().unwrap();
            o.remove("cancelled_flushed");
            o.remove("beams_flushed");
            d
        })
        .collect()
}

#[test]
fn a_missing_prefix_is_stated_and_its_discontinuities_are_the_whole_replay_s() {
    let files = series_a();
    let whole_dir = written(&files);
    let whole = replay_of(&[&whole_dir.path()]);
    assert_eq!(whole.code, 0, "{}", whole.err);

    let dir = written(&files[1..]);
    let r = replay_of(&[&dir.path()]);
    assert_eq!(r.code, 0, "{}", r.err);
    let started = r.out_of("replay_started")[0];
    assert_eq!(started["missing_prefix"]["rolled_from"], name(0));
    assert_eq!(started["missing_prefix"]["files"], 1);
    let first = r.ended()["first_frame"].as_u64().unwrap();
    assert!(first > 0);
    let limits = r.out_of("replay_limit");
    assert_eq!(limits[0]["kind"], "missing_prefix");
    assert_eq!(limits[0]["at_frame"], first);
    assert_eq!(limits[0]["frames"], Value::Null);
    assert_eq!(limits[0]["stream_key"], STREAM_KEY);
    assert_eq!(
        limits
            .iter()
            .filter(|l| l["kind"] == "missing_prefix")
            .count(),
        1
    );

    let from_first: Vec<Value> = of(whole.front(), "front_end_discontinuity")
        .into_iter()
        .filter(|d| d["at_frame"].as_u64().unwrap() >= first)
        .cloned()
        .collect();
    assert!(from_first.len() >= 2, "{from_first:?}");
    assert_eq!(
        addressed_discontinuities(r.front()),
        addressed_discontinuities(&from_first)
    );
    let replayed: Vec<Value> = of(r.front(), "front_end_discontinuity")
        .into_iter()
        .map(without_ts)
        .collect();
    let live: Vec<Value> = from_first.iter().map(without_ts).collect();
    // The surviving files open with a front-end loss and a `writer_backlog`
    // loss, no audio before either: the replay's stages have consumed
    // nothing at either, so both flush empty spans at 0, where the live
    // stages flush at the frame after the last they consumed. The third
    // follows the replay's first audio, and its whole line is the live
    // run's.
    assert_eq!(replayed.len(), 3);
    for (replayed, live) in replayed[..2].iter().zip(&live[..2]) {
        assert_eq!(replayed["cancelled_flushed"], serde_json::json!([0, 0]));
        assert_ne!(replayed["cancelled_flushed"], live["cancelled_flushed"]);
        assert_eq!(replayed["beams_flushed"], serde_json::json!([0, 0]));
        assert_ne!(replayed["beams_flushed"], live["beams_flushed"]);
    }
    assert_eq!(replayed[2..], live[2..]);
}

/// Each `front_end_observation`'s stream and span.
fn observation_spans(lines: &[Value]) -> Vec<(u64, u64, u64)> {
    of(lines, "front_end_observation")
        .into_iter()
        .map(|o| {
            (
                o["stream_key"].as_u64().unwrap(),
                o["start_frame"].as_u64().unwrap(),
                o["end_frame"].as_u64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn after_a_missing_prefix_off_the_grid_the_spans_differ_until_the_first_loss() {
    // Blocks of 320 frames: the first surviving index, 960, is not on the
    // canceller's grid of 256 from 0.
    let mut c = Capture::with_block(&ROLES, 320);
    c.blocks(3);
    c.roll();
    c.blocks(4);
    let gap_at = c.position();
    c.gap(LossCause::Overrun, Some(100));
    // A second loss with no audio between: the replay's stages consumed
    // audio before the first, so its flushed spans are the live run's.
    let second_at = c.position();
    c.gap(LossCause::Overrun, Some(100));
    let after = c.position();
    c.blocks(4);
    let files = c.end();
    let whole_dir = written(&files);
    let whole = replay_of(&[&whole_dir.path()]);
    assert_eq!(whole.code, 0, "{}", whole.err);
    let dir = written(&files[1..]);
    let cut = replay_of(&[&dir.path()]);
    assert_eq!(cut.code, 0, "{}", cut.err);
    assert_eq!(cut.ended()["first_frame"], 960);

    let (whole_spans, cut_spans) = (
        observation_spans(whole.front()),
        observation_spans(cut.front()),
    );
    let before = |spans: &[(u64, u64, u64)]| -> Vec<(u64, u64, u64)> {
        spans
            .iter()
            .copied()
            .filter(|s| s.1 >= 960 && s.2 <= gap_at)
            .collect()
    };
    let later = |spans: &[(u64, u64, u64)]| -> Vec<(u64, u64, u64)> {
        spans.iter().copied().filter(|s| s.1 >= after).collect()
    };
    assert!(!before(&cut_spans).is_empty());
    assert!(
        before(&cut_spans).iter().all(|s| !whole_spans.contains(s)),
        "{cut_spans:?} {whole_spans:?}"
    );
    assert!(!later(&cut_spans).is_empty());
    assert_eq!(later(&cut_spans), later(&whole_spans));

    let disc_at = |lines: &[Value], at: u64| -> Value {
        without_ts(
            of(lines, "front_end_discontinuity")
                .into_iter()
                .find(|d| d["at_frame"] == at)
                .expect("a discontinuity at the overrun"),
        )
    };
    let flushed = |d: Value| serde_json::json!([d["cancelled_flushed"], d["beams_flushed"]]);
    assert_ne!(
        flushed(disc_at(cut.front(), gap_at)),
        flushed(disc_at(whole.front(), gap_at))
    );
    assert_eq!(
        disc_at(cut.front(), second_at),
        disc_at(whole.front(), second_at)
    );

    // The reference's blocks: on the replay's grid from 960 until the
    // first loss, none of them a span of the live run's; from the first
    // loss on, each line the live run's whole, both verdicts among them.
    let references = |lines: &[Value]| -> Vec<Value> {
        of(lines, "front_end_reference")
            .into_iter()
            .map(without_ts)
            .collect()
    };
    let span = |r: &Value| (r["start_frame"].clone(), r["end_frame"].clone());
    let (whole_refs, cut_refs) = (references(whole.front()), references(cut.front()));
    let before_loss: Vec<&Value> = cut_refs
        .iter()
        .filter(|r| r["end_frame"].as_u64().unwrap() <= gap_at)
        .collect();
    assert_eq!(before_loss[0]["start_frame"], 960);
    assert!(
        before_loss
            .iter()
            .all(|c| whole_refs.iter().all(|w| span(w) != span(c))),
        "{cut_refs:?} {whole_refs:?}"
    );
    let from_loss = |refs: &[Value]| -> Vec<Value> {
        refs.iter()
            .filter(|r| r["start_frame"].as_u64().unwrap() >= gap_at)
            .cloned()
            .collect()
    };
    let live = from_loss(&whole_refs);
    assert_eq!(from_loss(&cut_refs), live);
    assert!(live.iter().any(|r| r["active"] == true), "{live:?}");
    assert!(live.iter().any(|r| r["active"] == false), "{live:?}");
}

#[test]
fn a_file_absent_between_present_ones_is_refused_before_anything_is_replayed() {
    let mut files = series_a();
    files.remove(1);
    let dir = written(&files);
    let r = replay_of(&[&dir.path()]);
    assert_eq!(r.code, 1);
    assert!(r.out.is_empty(), "{:?}", r.out);
    assert_eq!(r.front(), &[] as &[Value]);
    assert!(r.err.starts_with("aec_beams_replay: "), "{}", r.err);
    assert!(r.err.contains("1 file(s)"), "{}", r.err);
    assert!(
        r.err.contains(&name(0)) && r.err.contains(&name(2)),
        "{}",
        r.err
    );
}

#[test]
fn files_of_two_runs_are_refused_naming_both() {
    let files = series_a();
    let dir = written(&files);
    let other = SeriesName {
        run: 2,
        record_id: ID.to_owned(),
        seq: 0,
    }
    .to_string();
    fs::write(dir.path().join(&other), &files[0].1).unwrap();
    let first = dir.path().join(name(0));
    let second = dir.path().join(&other);
    let r = replay_of(&[&first, &second]);
    assert_eq!(r.code, 2);
    assert!(r.out.is_empty());
    assert!(r.front.is_none());
    assert!(
        r.err.contains(&name(0)) && r.err.contains(&other),
        "{}",
        r.err
    );

    let r = replay_of(&[&dir.path()]);
    assert_eq!(r.code, 2);
    assert!(
        r.err.contains("run 1 record ") && r.err.contains("run 2 record "),
        "{}",
        r.err
    );
    let r = replay_of(&[&"--run", &"1", &dir.path()]);
    assert_eq!(r.code, 0, "{}", r.err);
}

/// One file of `blocks` blocks, its capture header's `timebase` removed.
fn without_timebase(blocks: u64) -> Files {
    let mut c = Capture::new(&ROLES);
    c.blocks(blocks);
    let mut files = c.end();
    let reader = FrameLogReader::new(&files[0].1[..]).unwrap();
    let mut meta = reader.meta().clone();
    let offset = reader.offset() as usize;
    meta.capture.as_mut().unwrap().timebase = None;
    let mut bytes = Vec::new();
    write_header(&mut bytes, &meta).unwrap();
    bytes.extend_from_slice(&files[0].1[offset..]);
    files[0].1 = bytes;
    files
}

#[test]
fn a_recording_without_a_timebase_is_refused_in_wake_score_s_words() {
    let dir = written(&without_timebase(2));
    let r = replay_of(&[&dir.path()]);
    assert_eq!(r.code, 1);
    assert!(r.out.is_empty());
    assert_eq!(r.front(), &[] as &[Value]);
    assert_eq!(
        r.err,
        "aec_beams_replay: the recording states no stream key, clock or epoch\n"
    );
}

#[test]
fn channel_names_that_are_not_roles_are_refused_with_the_names() {
    let mut c = Capture::new(&["reference", "left", "right"]);
    c.blocks(1);
    let dir = written(&c.end());
    let r = replay_of(&[&dir.path()]);
    assert_eq!(r.code, 1);
    assert!(r.out.is_empty());
    assert!(
        r.err.contains("left") && r.err.contains("right"),
        "{}",
        r.err
    );
}

#[test]
fn a_front_end_the_pipeline_refuses_is_a_usage_error_and_writes_nothing() {
    let mut c = Capture::new(&ROLES);
    c.blocks(1);
    let dir = written(&c.end());
    let scratch = tempfile::tempdir().unwrap();
    let lines_out = scratch.path().join("front.jsonl");
    // The cancelled stream under the recorded stream's key.
    let statement = restated(
        FRONT,
        "[front_end]",
        "cancelled_stream_key",
        &STREAM_KEY.to_string(),
    );
    let r = run_args(
        &command(&statement, &lines_out, &[&dir.path()]).line,
        &lines_out,
    );
    assert_eq!(r.code, 2);
    assert!(r.out.is_empty());
    assert_eq!(r.front(), &[] as &[Value]);
    assert!(
        r.err.starts_with("aec_beams_replay: the front end: "),
        "{}",
        r.err
    );
    assert!(r.err.ends_with(&format!("{}\n", cli::usage())), "{}", r.err);
}

#[test]
fn a_torn_last_file_is_replayed_to_its_tear_and_exits_0() {
    let mut files = series_a();
    let last = &mut files.last_mut().unwrap().1;
    last.truncate(last.len() - 3);
    let dir = written(&files);
    let r = replay_of(&[&dir.path()]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(r.ended()["end"], "recording_end");
    assert_eq!(r.ended()["tail"]["end"], "torn");
    assert_eq!(r.ended()["tail"]["file"], name(2));
}

#[test]
fn a_corrupt_record_is_replayed_up_to_and_exits_1_stating_it() {
    let mut files = series_a();
    let last = &mut files.last_mut().unwrap().1;
    write_record(last, HostMicros(1), &[0xff, 0xff, 0xff]).unwrap();
    let dir = written(&files);
    let r = replay_of(&[&dir.path()]);
    assert_eq!(r.code, 1);
    let ended = r.ended();
    assert_eq!(ended["end"], "recording_end");
    assert_eq!(ended["tail"]["end"], "corrupt");
    assert!(!ended["detail"].as_str().unwrap().is_empty());
    assert!(
        r.err
            .starts_with("aec_beams_replay: the replay is not whole: "),
        "{}",
        r.err
    );
    assert!(!of(r.front(), "front_end_observation").is_empty());
}

#[test]
fn a_corrupt_record_and_a_failed_write_are_both_stated() {
    struct Fails;
    impl std::io::Write for Fails {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("no space left"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut files = series_a();
    let last = &mut files.last_mut().unwrap().1;
    write_record(last, HostMicros(1), &[0xff, 0xff, 0xff]).unwrap();
    let dir = written(&files);
    let scratch = tempfile::tempdir().unwrap();
    let lines_out = scratch.path().join("front.jsonl");
    let mut err = Vec::new();
    let code = main_with(
        &command(FRONT, &lines_out, &[&dir.path()]).line,
        Fails,
        &mut err,
    );
    assert_eq!(code, 1);
    let err = String::from_utf8(err).unwrap();
    let (_, why) = err
        .trim_end()
        .split_once("the replay is not whole: ")
        .expect(&err);
    let (corrupt, lines) = why.rsplit_once("; ").expect(why);
    assert!(!corrupt.is_empty(), "{err}");
    assert_eq!(lines, "a write of the lines failed");
}

#[test]
fn a_stdout_that_fails_only_at_replay_ended_exits_1() {
    struct FailsAtTheEnd;
    impl std::io::Write for FailsAtTheEnd {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if buf.windows(14).any(|w| w == b"\"replay_ended\"") {
                return Err(std::io::Error::other("the reader went away"));
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let dir = written(&series_a());
    let scratch = tempfile::tempdir().unwrap();
    let lines_out = scratch.path().join("front.jsonl");
    let mut err = Vec::new();
    let code = main_with(
        &command(FRONT, &lines_out, &[&dir.path()]).line,
        FailsAtTheEnd,
        &mut err,
    );
    assert_eq!(code, 1);
    let err = String::from_utf8(err).unwrap();
    assert_eq!(
        err,
        "aec_beams_replay: the replay is not whole: a write of the lines failed\n"
    );
}

#[test]
fn a_join_that_does_not_meet_stops_after_the_earlier_files_lines() {
    let mut short = Capture::new(&ROLES);
    short.blocks(2);
    short.roll();
    short.blocks(2);
    let mut long = Capture::new(&ROLES);
    long.blocks(3);
    long.roll();
    long.blocks(2);
    let files = [short.end().remove(0), long.end().remove(1)];
    let dir = written(&files);
    let r = replay_of(&[&dir.path()]);
    assert_eq!(r.code, 1);
    let ended = r.ended();
    assert_eq!(ended["end"], "series_refused");
    assert_eq!(ended["tail"]["end"], "refused");
    assert_eq!(ended["tail"]["file"], name(1));
    assert_eq!(ended["blocks"], 2);
    assert_eq!(ended["end_frame"], 2 * BLOCK);
    assert!(!of(r.front(), "front_end_observation").is_empty());
    assert!(r.err.contains("the replay is not whole: "), "{}", r.err);
}

#[test]
fn summary_lines_write_no_observation() {
    let dir = written(&series_a());
    let r = replay_at("summary", &[&dir.path()]);
    assert_eq!(r.code, 0, "{}", r.err);
    assert!(of(r.front(), "front_end_observation").is_empty());
    assert!(!of(r.front(), "front_end_depth").is_empty());
    assert!(!of(r.front(), "front_end_discontinuity").is_empty());
    assert_eq!(r.out_of("front_end_started")[0]["lines"], "summary");
}

#[test]
fn the_front_end_started_line_is_the_live_one_without_a_queue() {
    let dir = written(&series_a());
    let r = replay_of(&[&dir.path()]);
    let started = r.out_of("front_end_started");
    assert_eq!(started.len(), 1);
    assert!(started[0].get("queue_blocks").is_none(), "{}", started[0]);
    assert_eq!(started[0]["streams"]["captured"], STREAM_KEY);
    let events: Vec<&str> = r.out.iter().map(|l| l["event"].as_str().unwrap()).collect();
    assert_eq!(events.first(), Some(&"replay_started"));
    assert_eq!(events.get(1), Some(&"front_end_started"));
    assert_eq!(events.last(), Some(&"replay_ended"));
    assert!(!events.contains(&"front_end_time"));
}

#[test]
fn a_statement_it_does_not_understand_exits_2_with_usage() {
    let scratch = tempfile::tempdir().unwrap();
    let lines_out = scratch.path().join("front.jsonl");
    let statement = without(FRONT, "[front_end]", "canceller_partitions");
    let r = run_args(
        &command(&statement, &lines_out, &[&"/rec"]).line,
        &lines_out,
    );
    assert_eq!(r.code, 2);
    assert!(r.out.is_empty());
    assert!(r.front.is_none());
    assert_eq!(
        r.err,
        format!(
            "aec_beams_replay: front_end.canceller_partitions is required\n{}\n",
            cli::usage()
        )
    );
}

#[test]
fn a_settings_file_that_is_absent_exits_2_with_its_path() {
    let r = run_args(
        &[
            OsString::from("--settings"),
            OsString::from("/nonexistent/settings.toml"),
            OsString::from("/rec"),
        ],
        Path::new("/nonexistent/front.jsonl"),
    );
    assert_eq!(r.code, 2);
    assert!(r.out.is_empty());
    assert!(
        r.err
            .starts_with("aec_beams_replay: /nonexistent/settings.toml: "),
        "{}",
        r.err
    );
    assert!(r.err.ends_with(&format!("{}\n", cli::usage())), "{}", r.err);
}

#[test]
fn the_example_statement_is_read_and_replays() {
    let dir = written(&series_a());
    let scratch = tempfile::tempdir().unwrap();
    let lines_out = scratch.path().join("front.jsonl");
    let statement = cli::tests::example();
    save_heads(dir.path(), &scoring_of(&statement));
    let r = run_args(
        &command(&statement, &lines_out, &[&dir.path()]).line,
        &lines_out,
    );
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(r.ended()["end"], "recording_end");
    assert_eq!(r.out_of("transcribing_started").len(), 1);
}

#[test]
fn a_file_that_will_not_open_and_a_lines_file_that_will_not_open_exit_1() {
    let missing = PathBuf::from("/nonexistent/recording").join(name(0));
    let r = replay_of(&[&missing]);
    assert_eq!(r.code, 1);
    assert!(r.err.contains(&name(0)), "{}", r.err);
    assert!(r.front.is_none());

    let dir = written(&series_a());
    let lines_out = dir.path().join("absent").join("front.jsonl");
    let r = run_args(&command(FRONT, &lines_out, &[&dir.path()]).line, &lines_out);
    assert_eq!(r.code, 1);
    assert!(r.out.is_empty());
    assert!(
        r.err.contains("cannot take the front end's lines"),
        "{}",
        r.err
    );
}
