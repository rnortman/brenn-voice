//! A capture's series through the loop: the scripted stream recorded into
//! a series in a temporary directory, the script pacing itself on the
//! directory's writes so that no block is dropped, the directory's total read
//! at every step, and every file left read back with the walker and the
//! summary.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use audio_input::SampleFormat;
use frame_log::capture_stream::{Limits, MIN_FILE_BYTES, SeriesName};
use frame_log::{Step, Summary, walk};
use serde_json::Value;
use wire_frames::wide::StreamEndReason;

use scripted_card::{
    Bench, PERIOD, RECORD_ID, SIX, Scripted, no_front, read_state, record_behind, recordings,
    scripted, stop_flag,
};

/// The smallest file and a budget of two of them: a file closes a little
/// past 196 KB, so a run of these blocks rolls every few hundred periods and
/// keeps two closed files beside the one being written: the first deletion
/// is at the third roll.
fn limits() -> Limits {
    Limits::new(MIN_FILE_BYTES, 2 * MIN_FILE_BYTES).unwrap()
}

/// A bench whose series is opened under [`limits`].
fn bench() -> Bench {
    Bench::with_limits(limits())
}

/// The series opened in `bench`'s directory for `stream` and the stream run
/// into it: the exit status and the lines, those written while opening
/// included.
fn record(stream: &mut Scripted<'_>, stop: &AtomicBool, bench: &Bench) -> (u8, Vec<Value>) {
    record_behind(stream, stop, bench, no_front())
}

/// Every line's event but `capture_level`'s, which comes every ten seconds
/// of frames whatever the series does.
fn events(lines: &[Value]) -> Vec<&str> {
    lines
        .iter()
        .map(|l| l["event"].as_str().unwrap())
        .filter(|e| *e != "capture_level")
        .collect()
}

fn all<'a>(lines: &'a [Value], event: &str) -> Vec<&'a Value> {
    lines.iter().filter(|l| l["event"] == event).collect()
}

fn one<'a>(lines: &'a [Value], event: &str) -> &'a Value {
    let found = all(lines, event);
    assert_eq!(found.len(), 1, "one {event} in {:?}", events(lines));
    found[0]
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap()
}

/// The files the lines leave: the first, each opened by a roll, less each
/// deleted, in byte order.
fn files_from_lines(lines: &[Value]) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for line in lines {
        match line["event"].as_str().unwrap() {
            "capture_started" => files.push(text(&line["file"]).to_owned()),
            "capture_rolled" => files.push(text(&line["opened"]).to_owned()),
            "capture_pruned" => files.retain(|f| f != text(&line["file"])),
            _ => {}
        }
    }
    files.sort();
    files
}

/// `name`'s summary, its walk's audio held to the bytes the stream
/// delivered at each index.
fn read_back(stream: &Scripted<'_>, dir: &Path, name: &str) -> Summary {
    let path = dir.join(name);
    let mut w = walk(frame_log_file::open(&path).unwrap());
    for step in w.by_ref() {
        if let Step::Audio(a) = step.unwrap() {
            assert_eq!(
                a.pcm,
                stream.expected_bytes(a.first_frame, a.frames),
                "{name}: audio at {}",
                a.first_frame
            );
        }
    }
    let s = frame_log_file::summarize(&path).unwrap();
    assert_eq!(s.record_id.as_deref(), Some(RECORD_ID), "{name}");
    for seg in &s.segments {
        assert_eq!((seg.not_sent_frames, seg.resent_frames), (0, 0), "{name}");
    }
    assert!(
        s.discontinuities.is_empty(),
        "{name}: {:?}",
        s.discontinuities
    );
    s
}

/// The first index a file accounts for and the index past its last.
fn span(s: &Summary) -> (u64, u64) {
    let first = s.segments.first().map(|g| g.base_frame);
    let last = s.segments.last().map(|g| g.base_frame + g.frames);
    match (first, last, &s.end) {
        (Some(first), Some(last), _) => (first, last),
        (None, None, Some(end)) => (end.at_frame, end.at_frame),
        other => panic!("a file with no audio and no end: {other:?}"),
    }
}

#[test]
fn a_run_that_rolls_and_deletes_keeps_its_budget_and_leaves_files_whose_indices_meet() {
    let bench = bench();
    let stop = stop_flag();
    let mut stream = scripted(
        stop,
        &SIX,
        SampleFormat::S32Le,
        bench.paced(1600, stop, false),
    );
    let (status, lines) = record(&mut stream, stop, &bench);
    assert_eq!(status, 0, "{lines:?}");
    let names = events(&lines);
    assert_eq!(names.first(), Some(&"capture_started"));
    assert_eq!(names.last(), Some(&"capture_stopped"));
    assert!(all(&lines, "capture_gap").is_empty(), "{names:?}");
    let rolled = all(&lines, "capture_rolled");
    let pruned = all(&lines, "capture_pruned");
    assert!(rolled.len() >= 4, "{} rolls", rolled.len());
    assert!(pruned.len() >= 2, "{} deletions", pruned.len());

    let budget = limits().budget_bytes();
    let peak = bench.peak.load(Ordering::SeqCst);
    assert!(peak <= budget, "{peak} on disk against {budget}");

    // Each roll closes the file the one before opened, at a later index, and
    // every line after the start carries the record's id.
    let started = one(&lines, "capture_started");
    assert_eq!(started["found_files"], 0);
    assert_eq!(started["budget_bytes"], budget);
    assert_eq!(started["file_bytes"], MIN_FILE_BYTES);
    let mut open = text(&started["file"]).to_owned();
    let mut at = 0;
    for r in &rolled {
        assert_eq!(r["record_id"], RECORD_ID);
        assert_eq!(text(&r["closed"]), open);
        let closed_bytes = r["closed_bytes"].as_u64().unwrap();
        assert!(closed_bytes <= MIN_FILE_BYTES, "{r}");
        assert!(limits().closes(closed_bytes), "{r}");
        assert!(r["at_frame"].as_u64().unwrap() > at, "{r}");
        at = r["at_frame"].as_u64().unwrap();
        open = text(&r["opened"]).to_owned();
    }
    for p in &pruned {
        assert_eq!(p["record_id"], RECORD_ID);
    }
    // The run's files are deleted oldest first.
    let deleted: Vec<&str> = pruned.iter().map(|p| text(&p["file"])).collect();
    let mut oldest_first = deleted.clone();
    oldest_first.sort();
    assert_eq!(deleted, oldest_first);

    // The lines alone give the files left.
    let on_disk = recordings(bench.path());
    let left: Vec<String> = on_disk.iter().map(|(name, _)| name.clone()).collect();
    assert_eq!(left, files_from_lines(&lines));
    assert!(left.len() >= 2, "{left:?}");
    assert_eq!(left.last(), Some(&open));
    for (name, len) in &on_disk {
        if let Some(r) = rolled.iter().find(|r| text(&r["closed"]) == name) {
            assert_eq!(r["closed_bytes"], *len, "{name}");
        }
    }

    // Each file left names the one before, takes up where it ended, and is
    // unterminated but the last, which the stop ended in the middle of a
    // file.
    let summaries: Vec<Summary> = left
        .iter()
        .map(|name| read_back(&stream, bench.path(), name))
        .collect();
    for (i, (name, s)) in left.iter().zip(&summaries).enumerate() {
        let opened_by = rolled.iter().find(|r| text(&r["opened"]) == name).unwrap();
        assert_eq!(s.header["rolled_from"], opened_by["closed"], "{name}");
        assert_eq!(span(s).0, opened_by["at_frame"], "{name}");
        if i + 1 < left.len() {
            assert_eq!(s.tail.verdict, "unterminated", "{name}");
            assert!(s.end.is_none(), "{name}");
            assert_eq!(span(s).1, span(&summaries[i + 1]).0, "{name}");
        }
    }
    let last = summaries.last().unwrap();
    assert_eq!(last.tail.verdict, "ended");
    let end = last.end.as_ref().unwrap();
    assert_eq!(end.reason, StreamEndReason::Stopped);
    assert_eq!(end.at_frame, 1600 * u64::from(PERIOD));
    assert_eq!(one(&lines, "capture_stopped")["frames"], end.at_frame);
    assert!(!limits().closes(on_disk.last().unwrap().1));
}

#[test]
fn every_file_a_run_that_rolls_and_deletes_leaves_states_the_device_state_of_capture_started() {
    let bench = bench();
    let stop = stop_flag();
    let mut stream = scripted(
        stop,
        &SIX,
        SampleFormat::S32Le,
        bench.paced(1600, stop, false),
    );
    let (status, lines) = record(&mut stream, stop, &bench);
    assert_eq!(status, 0, "{lines:?}");
    assert!(!all(&lines, "capture_rolled").is_empty());
    assert!(!all(&lines, "capture_pruned").is_empty());
    let state = &one(&lines, "capture_started")["device_state"];
    assert_eq!(*state, serde_json::to_value(read_state()).unwrap());

    let left: Vec<String> = recordings(bench.path())
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert!(left.len() >= 2, "{left:?}");
    for name in &left {
        let s = read_back(&stream, bench.path(), name);
        assert_eq!(s.header["capture"]["device_state"], *state, "{name}");
    }
}

/// The record id of an earlier run's recordings.
const EARLIER_ID: &str = "fedcba9876543210fedcba9876543210";

/// The name of file `seq` of run `run`, of [`EARLIER_ID`].
fn earlier(run: u32, seq: u32) -> String {
    SeriesName {
        run,
        record_id: EARLIER_ID.to_owned(),
        seq,
    }
    .to_string()
}

/// Run 3's recordings, of [`EARLIER_ID`], one per length and headerless, and
/// a file that is not a recording.
fn plant_earlier_run(dir: &Path, lengths: &[usize]) {
    for (seq, len) in lengths.iter().enumerate() {
        std::fs::write(dir.join(earlier(3, seq as u32)), vec![7; *len]).unwrap();
    }
    std::fs::write(dir.join("notes.txt"), b"not a recording").unwrap();
}

#[test]
fn a_run_over_an_earlier_run_deletes_its_oldest_and_leaves_a_foreign_file() {
    let bench = bench();
    plant_earlier_run(bench.path(), &[400_000, 300_000]);
    let stop = stop_flag();
    let mut stream = scripted(
        stop,
        &SIX,
        SampleFormat::S32Le,
        bench.paced(10, stop, false),
    );
    let (status, lines) = record(&mut stream, stop, &bench);
    assert_eq!(status, 0, "{lines:?}");
    assert_eq!(
        events(&lines),
        ["capture_pruned", "capture_started", "capture_stopped"]
    );
    // Deleted while the series was opened, before the record's id is on the
    // lines: the earlier files and a whole file more would pass the budget.
    let pruned = one(&lines, "capture_pruned");
    assert!(pruned.get("record_id").is_none(), "{pruned}");
    assert_eq!(text(&pruned["file"]), earlier(3, 0));
    assert_eq!(pruned["bytes"], 400_000);
    let started = one(&lines, "capture_started");
    assert_eq!(started["found_files"], 2);
    assert_eq!(started["found_bytes"], 700_000);
    let first = SeriesName {
        run: 4,
        record_id: RECORD_ID.to_owned(),
        seq: 0,
    }
    .to_string();
    assert_eq!(text(&started["file"]), first);

    let on_disk = recordings(bench.path());
    let left: Vec<&str> = on_disk.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(left, [earlier(3, 1).as_str(), first.as_str()]);
    assert_eq!(
        std::fs::read(bench.path().join(earlier(3, 1))).unwrap(),
        vec![7; 300_000]
    );
    assert_eq!(
        std::fs::read(bench.path().join("notes.txt")).unwrap(),
        b"not a recording"
    );
    let s = read_back(&stream, bench.path(), &first);
    assert!(s.header.get("rolled_from").is_none_or(Value::is_null));
    assert_eq!(s.tail.verdict, "ended");
    assert_eq!(s.frames_delivered, 10 * u64::from(PERIOD));
}

#[test]
fn a_deletion_that_fails_at_the_start_fails_the_capture_before_it_starts() {
    let bench = bench();
    plant_earlier_run(bench.path(), &[400_000, 300_000, 300_000]);
    *bench.refusals.refuse_remove.lock().unwrap() = Some(earlier(3, 1));
    let stop = stop_flag();
    let mut stream = scripted(
        stop,
        &SIX,
        SampleFormat::S32Le,
        bench.paced(10, stop, false),
    );
    let (status, lines) = record(&mut stream, stop, &bench);
    assert_eq!(status, flex_card::FAILED);
    // The deletion made before the refused one is on its line.
    assert_eq!(events(&lines), ["capture_pruned", "capture_failed"]);
    assert_eq!(text(&lines[0]["file"]), earlier(3, 0));
    let failed = one(&lines, "capture_failed");
    assert_eq!(failed["reason"], "prune_failed");
    assert!(failed.get("record_id").is_none(), "{failed}");
    assert!(failed["at_frame"].is_null(), "{failed}");
    let detail = text(&failed["detail"]);
    assert!(detail.contains(&earlier(3, 1)), "{detail}");
    assert!(detail.contains("scripted: the file is busy"), "{detail}");
    assert!(!stream.stopped, "the stream was never started");
    assert_eq!(bench.pace.read(|s| s.creates), 0);
    assert_eq!(
        recordings(bench.path()),
        [(earlier(3, 1), 300_000), (earlier(3, 2), 300_000)]
    );
}

#[test]
fn a_deletion_that_fails_at_a_roll_ends_the_file_with_destination_full() {
    let bench = bench();
    // The run's first file is the first the budget asks to delete, at the
    // third roll.
    let first = SeriesName {
        run: 1,
        record_id: RECORD_ID.to_owned(),
        seq: 0,
    };
    let second = first.next().unwrap();
    let third = second.next().unwrap();
    *bench.refusals.refuse_remove.lock().unwrap() = Some(first.to_string());
    let stop = stop_flag();
    let mut stream = scripted(
        stop,
        &SIX,
        SampleFormat::S32Le,
        bench.paced(1600, stop, false),
    );
    let (status, lines) = record(&mut stream, stop, &bench);
    assert_eq!(status, flex_card::FAILED);
    assert_eq!(
        events(&lines),
        [
            "capture_started",
            "capture_rolled",
            "capture_rolled",
            "capture_failed"
        ]
    );
    let failed = one(&lines, "capture_failed");
    assert_eq!(failed["reason"], "prune_failed");
    assert_eq!(failed["record_id"], RECORD_ID);
    let detail = text(&failed["detail"]);
    assert!(detail.contains(&first.to_string()), "{detail}");
    assert!(detail.ends_with("End{destination_full}"), "{detail}");
    assert!(stream.stopped);

    // Nothing was created: the budget holds.
    let left: Vec<String> = recordings(bench.path())
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    assert_eq!(
        left,
        [first.to_string(), second.to_string(), third.to_string()]
    );
    assert_eq!(left, files_from_lines(&lines));
    let s = read_back(&stream, bench.path(), &third.to_string());
    assert_eq!(s.tail.verdict, "ended");
    let end = s.end.as_ref().unwrap();
    assert_eq!(end.reason, StreamEndReason::DestinationFull);
    assert_eq!(end.at_frame, span(&s).1);
    assert!(end.detail.contains(&first.to_string()), "{}", end.detail);
    let before = read_back(&stream, bench.path(), &second.to_string());
    assert_eq!(before.tail.verdict, "unterminated");
    assert_eq!(span(&before).1, span(&s).0);
}

#[test]
fn a_next_file_that_cannot_be_created_ends_the_file_with_write_failed() {
    let bench = bench();
    *bench.refusals.creates_left.lock().unwrap() = Some(1);
    let first = SeriesName {
        run: 1,
        record_id: RECORD_ID.to_owned(),
        seq: 0,
    };
    let stop = stop_flag();
    let mut stream = scripted(
        stop,
        &SIX,
        SampleFormat::S32Le,
        bench.paced(1600, stop, false),
    );
    let (status, lines) = record(&mut stream, stop, &bench);
    assert_eq!(status, flex_card::FAILED);
    assert_eq!(events(&lines), ["capture_started", "capture_failed"]);
    let failed = one(&lines, "capture_failed");
    assert_eq!(failed["reason"], "roll_failed");
    assert_eq!(failed["record_id"], RECORD_ID);
    let detail = text(&failed["detail"]);
    assert!(
        detail.contains(&first.next().unwrap().to_string()),
        "{detail}"
    );
    assert!(
        detail.contains("scripted: no room for a new file"),
        "{detail}"
    );
    assert!(detail.ends_with("End{write_failed}"), "{detail}");

    let on_disk = recordings(bench.path());
    assert_eq!(on_disk.len(), 1, "{on_disk:?}");
    assert_eq!(on_disk[0].0, first.to_string());
    assert!(on_disk[0].1 <= MIN_FILE_BYTES);
    let s = read_back(&stream, bench.path(), &first.to_string());
    assert_eq!(s.tail.verdict, "ended");
    let end = s.end.as_ref().unwrap();
    assert_eq!(end.reason, StreamEndReason::WriteFailed);
    assert_eq!(end.at_frame, span(&s).1);
    assert_eq!(s.frames_delivered, end.at_frame);
}

#[test]
fn a_stop_just_after_a_roll_leaves_a_last_file_with_its_head_and_an_end() {
    let bench = bench();
    let stop = stop_flag();
    let mut stream = scripted(
        stop,
        &SIX,
        SampleFormat::S32Le,
        bench.paced(1600, stop, true),
    );
    let (status, lines) = record(&mut stream, stop, &bench);
    assert_eq!(status, 0, "{lines:?}");
    assert_eq!(
        events(&lines),
        ["capture_started", "capture_rolled", "capture_stopped"]
    );
    let rolled = one(&lines, "capture_rolled");
    let at_frame = rolled["at_frame"].as_u64().unwrap();
    assert_eq!(one(&lines, "capture_stopped")["frames"], at_frame);

    let left: Vec<String> = recordings(bench.path())
        .into_iter()
        .map(|(n, _)| n)
        .collect();
    assert_eq!(left, files_from_lines(&lines));
    assert_eq!(left.len(), 2, "{left:?}");
    let closed = read_back(&stream, bench.path(), &left[0]);
    assert_eq!(closed.tail.verdict, "unterminated");
    assert_eq!(span(&closed).1, at_frame);
    let last = read_back(&stream, bench.path(), &left[1]);
    assert_eq!(last.header["rolled_from"], rolled["closed"]);
    assert_eq!(last.tail.verdict, "ended");
    assert_eq!(last.frames_delivered, 0);
    assert!(last.segments.is_empty(), "{:?}", last.segments);
    let end = last.end.as_ref().unwrap();
    assert_eq!(end.reason, StreamEndReason::Stopped);
    assert_eq!(end.at_frame, at_frame);
}
