//! A capture's series through the process: the scripted stream recorded into
//! a series in a temporary directory, the script pacing itself on the
//! directory's writes so that no block is dropped, the directory's total read
//! at every step, and every file left read back with the walker and the
//! summary.

use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use audio_input::{ChannelLevel, SampleFormat};
use block_relay::Consumer;
use capture_lines::CaptureLines;
use capture_recorder::{Destination, RecordDir, STOP_BOUND, SeriesDir};
use event_lines::Lines;
use frame_log::capture_stream::{Limits, MIN_FILE_BYTES, SeriesName, Truncate};
use frame_log::{Step, Summary, walk};
use serde_json::Value;
use wire_frames::wide::StreamEndReason;

use crate::front::Front;
use crate::run::{self, Stream, open_record};
use crate::scripted::{PERIOD, RECORD_ID, SIX, Scripted, Turn, act, late, read_state, scripted};

/// The smallest file and a budget of two of them: a file closes a little
/// past 196 KB, so a run of these blocks rolls every few hundred periods and
/// keeps two closed files beside the one being written: the first deletion
/// is at the third roll.
fn limits() -> Limits {
    Limits::new(MIN_FILE_BYTES, 2 * MIN_FILE_BYTES).unwrap()
}

/// What a [`Watched`] directory's files have seen, shared with the script.
#[derive(Default)]
struct Seen {
    /// Flushes of every file: a head, then one per item.
    flushes: AtomicU64,
    /// Files whose head has been flushed.
    heads: AtomicU64,
    /// Files created.
    creates: AtomicU32,
    /// Bytes written to the newest file.
    newest_bytes: AtomicU64,
    /// An operation was refused as the test asked.
    refused: AtomicBool,
    /// A recording whose deletion is refused.
    refuse_remove: Mutex<Option<String>>,
    /// Creates allowed before one is refused.
    creates_left: Mutex<Option<u32>>,
}

impl Seen {
    /// Items written to the files: every flush that is not a head's.
    fn items(&self) -> u64 {
        self.flushes.load(Ordering::SeqCst) - self.heads.load(Ordering::SeqCst)
    }
}

/// A [`RecordDir`] whose files count their writes into a [`Seen`], and that
/// refuses a deletion or a create when told to.
struct Watched {
    dir: RecordDir,
    seen: Arc<Seen>,
}

impl fmt::Display for Watched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.dir.fmt(f)
    }
}

impl SeriesDir for Watched {
    type File = Counted;

    fn list(&self) -> io::Result<Vec<(String, Option<u64>)>> {
        self.dir.list()
    }

    fn create(&mut self, name: &str) -> io::Result<Counted> {
        if let Some(left) = self.seen.creates_left.lock().unwrap().as_mut() {
            if *left == 0 {
                self.seen.refused.store(true, Ordering::SeqCst);
                return Err(io::Error::other("scripted: no room for a new file"));
            }
            *left -= 1;
        }
        let file = self.dir.create(name)?;
        self.seen.newest_bytes.store(0, Ordering::SeqCst);
        self.seen.creates.fetch_add(1, Ordering::SeqCst);
        Ok(Counted {
            file,
            seen: self.seen.clone(),
            headed: false,
        })
    }

    fn remove(&mut self, name: &str) -> io::Result<()> {
        if self.seen.refuse_remove.lock().unwrap().as_deref() == Some(name) {
            self.seen.refused.store(true, Ordering::SeqCst);
            return Err(io::Error::other("scripted: the file is busy"));
        }
        self.dir.remove(name)
    }
}

/// A file of a [`Watched`] directory.
struct Counted {
    file: <RecordDir as SeriesDir>::File,
    seen: Arc<Seen>,
    headed: bool,
}

impl Write for Counted {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.file.write(buf)?;
        self.seen.newest_bytes.fetch_add(n as u64, Ordering::SeqCst);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()?;
        if !self.headed {
            self.headed = true;
            self.seen.heads.fetch_add(1, Ordering::SeqCst);
        }
        self.seen.flushes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

impl Truncate for Counted {
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.file.truncate(len)
    }
}

impl Destination for Counted {
    fn free_bytes(&self) -> io::Result<u64> {
        self.file.free_bytes()
    }

    fn sync(&self) -> io::Result<()> {
        self.file.sync()
    }
}

/// The series' recordings in `dir`, by name in byte order, with their
/// lengths: the regular files whose names parse.
fn recordings(dir: &Path) -> Vec<(String, u64)> {
    let mut found: Vec<(String, u64)> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().ok()?;
            SeriesName::parse(&name)?;
            let meta = std::fs::symlink_metadata(entry.path()).ok()?;
            meta.file_type().is_file().then_some((name, meta.len()))
        })
        .collect();
    found.sort();
    found
}

/// A test's directory, watched, the limits its series is opened under, and
/// the largest total of its recordings the script read.
pub(crate) struct Bench {
    tmp: tempfile::TempDir,
    seen: Arc<Seen>,
    peak: Arc<AtomicU64>,
    limits: Limits,
}

impl Bench {
    fn new() -> Self {
        Bench::with_limits(limits())
    }

    /// A bench whose series is opened under `limits`.
    pub(crate) fn with_limits(limits: Limits) -> Self {
        Bench {
            tmp: tempfile::tempdir().unwrap(),
            seen: Arc::default(),
            peak: Arc::default(),
            limits,
        }
    }

    pub(crate) fn path(&self) -> &Path {
        self.tmp.path()
    }

    fn watched(&self) -> Watched {
        Watched {
            dir: RecordDir::open(self.path()).unwrap(),
            seen: self.seen.clone(),
        }
    }

    /// `n` periods, each followed by a step that waits until the writer has
    /// written every block delivered and made any roll it owes, unless the
    /// directory refused something, and reads the directory's total; then a
    /// timed-out wait, so a stop set by the step is read before another block
    /// is delivered. With `stop_after_roll`, the step after the first roll
    /// sets `stop`.
    fn paced(
        &self,
        n: u64,
        stop: &'static AtomicBool,
        stop_after_roll: bool,
    ) -> impl Iterator<Item = Turn> + use<> {
        self.paced_from(0, n, stop, stop_after_roll)
    }

    /// [`Self::paced`], for the `n` blocks that follow `before` blocks
    /// already delivered.
    pub(crate) fn paced_from(
        &self,
        before: u64,
        n: u64,
        stop: &'static AtomicBool,
        stop_after_roll: bool,
    ) -> impl Iterator<Item = Turn> + use<> {
        let (seen, peak, dir) = (self.seen.clone(), self.peak.clone(), self.path().to_owned());
        let limits = self.limits;
        (before + 1..=before + n).flat_map(move |delivered| {
            let (seen, peak, dir) = (seen.clone(), peak.clone(), dir.clone());
            [
                late(0),
                act(move || {
                    let settled = || {
                        seen.refused.load(Ordering::SeqCst)
                            || (seen.items() >= delivered
                                && !limits.closes(seen.newest_bytes.load(Ordering::SeqCst)))
                    };
                    while !settled() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    let total = recordings(&dir).iter().map(|(_, len)| len).sum();
                    peak.fetch_max(total, Ordering::SeqCst);
                    if stop_after_roll && seen.creates.load(Ordering::SeqCst) >= 2 {
                        stop.store(true, Ordering::SeqCst);
                    }
                }),
                Turn::TimedOut,
            ]
        })
    }
}

/// The series opened in `watched` for `stream` and the stream run into it:
/// the exit status and the lines, those written while opening included.
fn record(stream: &mut Scripted<'_>, stop: &AtomicBool, bench: &Bench) -> (u8, Vec<Value>) {
    record_behind(stream, stop, bench, crate::scripted::no_front())
}

/// [`record`], with `front` behind the capture when given.
pub(crate) fn record_behind<K: Consumer>(
    stream: &mut Scripted<'_>,
    stop: &AtomicBool,
    bench: &Bench,
    front: Option<Front<K>>,
) -> (u8, Vec<Value>) {
    let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
    let status = match open_record(
        bench.watched(),
        bench.limits,
        stream.recording(),
        STOP_BOUND,
        &mut lines,
    ) {
        Ok(record) => {
            let mut levels = vec![ChannelLevel::default(); stream.spec().roles().len()];
            let no_play: Option<&mut crate::play::Plays<'_, crate::scripted::FakeOut>> = None;
            run::run(
                stream,
                &mut levels,
                stop,
                &mut lines,
                record,
                no_play,
                front,
            )
        }
        Err(status) => status,
    };
    let lines = std::str::from_utf8(&lines.into_inner())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    (status, lines)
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

/// A stop flag for a script's steps, which outlive the test's frame.
pub(crate) fn stop_flag() -> &'static AtomicBool {
    Box::leak(Box::new(AtomicBool::new(false)))
}

#[test]
fn a_run_that_rolls_and_deletes_keeps_its_budget_and_leaves_files_whose_indices_meet() {
    let bench = Bench::new();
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
    let bench = Bench::new();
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
    let bench = Bench::new();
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
    let bench = Bench::new();
    plant_earlier_run(bench.path(), &[400_000, 300_000, 300_000]);
    *bench.seen.refuse_remove.lock().unwrap() = Some(earlier(3, 1));
    let stop = stop_flag();
    let mut stream = scripted(
        stop,
        &SIX,
        SampleFormat::S32Le,
        bench.paced(10, stop, false),
    );
    let (status, lines) = record(&mut stream, stop, &bench);
    assert_eq!(status, run::FAILED);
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
    assert_eq!(bench.seen.creates.load(Ordering::SeqCst), 0);
    assert_eq!(
        recordings(bench.path()),
        [(earlier(3, 1), 300_000), (earlier(3, 2), 300_000)]
    );
}

#[test]
fn a_deletion_that_fails_at_a_roll_ends_the_file_with_destination_full() {
    let bench = Bench::new();
    // The run's first file is the first the budget asks to delete, at the
    // third roll.
    let first = SeriesName {
        run: 1,
        record_id: RECORD_ID.to_owned(),
        seq: 0,
    };
    let second = first.next().unwrap();
    let third = second.next().unwrap();
    *bench.seen.refuse_remove.lock().unwrap() = Some(first.to_string());
    let stop = stop_flag();
    let mut stream = scripted(
        stop,
        &SIX,
        SampleFormat::S32Le,
        bench.paced(1600, stop, false),
    );
    let (status, lines) = record(&mut stream, stop, &bench);
    assert_eq!(status, run::FAILED);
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
    let bench = Bench::new();
    *bench.seen.creates_left.lock().unwrap() = Some(1);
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
    assert_eq!(status, run::FAILED);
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
    let bench = Bench::new();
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
