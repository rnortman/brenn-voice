//! A series through its seams: an in-memory directory that records every
//! operation, can refuse each one and tracks the recordings' total after
//! every change; and the real directory in a temporary one. Every file
//! written is read back with the walker and the summary.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use frame_log::HostMicros;
use frame_log::capture_stream::{
    Block, End, Event, Limits, MIN_FILE_BYTES, Recording, SeriesName, Truncate,
};
use frame_log::{FrameLogReader, walk};
use wire_frames::wide::StreamEndReason;

use audio_input::{DropCause, InputBlock, SampleFormat, StreamSpec};

use crate::series::{RollError, SeriesWriter};
use crate::tests::{
    RATE, RECORD_ID, ROLES, StepClock, assert_blocks_are_the_delivered_frames, expected_bytes,
    recording, summary_of,
};
use crate::{
    BacklogGap, Destination, DestinationError, Offered, RecordDir, RecordEnd, RecordFailure,
    Recorder, Series, SeriesDir, SeriesError, SeriesEvent, StreamEnd, open_series,
};

/// Frames per block: 60,000 bytes, so a file of [`MIN_FILE_BYTES`] closes
/// after its fourth block.
const BLOCK_FRAMES: u64 = 5000;

#[derive(Default)]
struct DirState {
    /// Every entry by name; `None` is an entry that is not a regular file.
    entries: BTreeMap<String, Option<Arc<Mutex<Vec<u8>>>>>,
    /// `list`, `create <name>`, `remove <name>` and `sync <name>`, in order.
    ops: Vec<String>,
    list_fails: bool,
    create_fails: bool,
    /// The next file created refuses every write.
    next_refuses_writes: bool,
    sync_fails: bool,
    /// Removing this name fails.
    remove_fails: Option<String>,
    /// The recordings' greatest total after any change.
    peak: u64,
}

impl DirState {
    fn total(&self) -> u64 {
        self.entries
            .iter()
            .filter(|(name, _)| SeriesName::parse(name).is_some())
            .filter_map(|(_, data)| data.as_ref())
            .map(|data| data.lock().unwrap().len() as u64)
            .sum()
    }

    fn changed(&mut self) {
        self.peak = self.peak.max(self.total());
    }
}

#[derive(Clone, Default)]
struct MemDir(Arc<Mutex<DirState>>);

impl MemDir {
    fn with(&self, f: impl FnOnce(&mut DirState)) {
        f(&mut self.0.lock().unwrap());
    }

    fn put(&self, name: &str, bytes: Vec<u8>) {
        self.with(|d| {
            d.entries
                .insert(name.to_owned(), Some(Arc::new(Mutex::new(bytes))));
        });
    }

    fn put_other(&self, name: &str) {
        self.with(|d| {
            d.entries.insert(name.to_owned(), None);
        });
    }

    fn names(&self) -> Vec<String> {
        self.0.lock().unwrap().entries.keys().cloned().collect()
    }

    fn bytes(&self, name: &str) -> Vec<u8> {
        let d = self.0.lock().unwrap();
        let data = d.entries[name].as_ref().expect("a regular file");
        data.lock().unwrap().clone()
    }

    fn ops(&self) -> Vec<String> {
        self.0.lock().unwrap().ops.clone()
    }

    fn peak(&self) -> u64 {
        self.0.lock().unwrap().peak
    }
}

impl fmt::Display for MemDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("mem:/rec")
    }
}

impl SeriesDir for MemDir {
    type File = MemFile;

    fn list(&self) -> io::Result<Vec<(String, Option<u64>)>> {
        let mut d = self.0.lock().unwrap();
        d.ops.push("list".to_owned());
        if d.list_fails {
            return Err(io::Error::other("scripted: listing failed"));
        }
        Ok(d.entries
            .iter()
            .map(|(name, data)| {
                (
                    name.clone(),
                    data.as_ref().map(|data| data.lock().unwrap().len() as u64),
                )
            })
            .collect())
    }

    fn create(&mut self, name: &str) -> io::Result<MemFile> {
        let mut d = self.0.lock().unwrap();
        d.ops.push(format!("create {name}"));
        if d.create_fails {
            return Err(io::Error::other("scripted: no inode left"));
        }
        if d.entries.contains_key(name) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let data = Arc::new(Mutex::new(Vec::new()));
        d.entries.insert(name.to_owned(), Some(data.clone()));
        let refuses = std::mem::take(&mut d.next_refuses_writes);
        Ok(MemFile {
            name: name.to_owned(),
            dir: self.clone(),
            data,
            refuses,
        })
    }

    fn remove(&mut self, name: &str) -> io::Result<()> {
        let mut d = self.0.lock().unwrap();
        d.ops.push(format!("remove {name}"));
        if d.remove_fails.as_deref() == Some(name) {
            return Err(io::Error::other("scripted: read-only file system"));
        }
        match d.entries.remove(name) {
            Some(_) => {
                d.changed();
                Ok(())
            }
            None => Err(io::ErrorKind::NotFound.into()),
        }
    }
}

struct MemFile {
    name: String,
    dir: MemDir,
    data: Arc<Mutex<Vec<u8>>>,
    refuses: bool,
}

impl Write for MemFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.refuses {
            return Err(io::Error::other("scripted: no space left on device"));
        }
        self.data.lock().unwrap().extend_from_slice(buf);
        self.dir.with(DirState::changed);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Truncate for MemFile {
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.data.lock().unwrap().truncate(len as usize);
        Ok(())
    }
}

impl Destination for MemFile {
    fn free_bytes(&self) -> io::Result<u64> {
        Ok(u64::MAX)
    }

    fn sync(&self) -> io::Result<()> {
        let mut d = self.dir.0.lock().unwrap();
        d.ops.push(format!("sync {}", self.name));
        if d.sync_fails {
            return Err(io::Error::other("scripted: sync failed"));
        }
        Ok(())
    }
}

fn name(run: u32, seq: u32) -> String {
    SeriesName {
        run,
        record_id: RECORD_ID.to_owned(),
        seq,
    }
    .to_string()
}

/// A recording of an earlier run under another record id.
fn earlier(run: u32, seq: u32) -> String {
    SeriesName {
        run,
        record_id: "fedcba9876543210fedcba9876543210".to_owned(),
        seq,
    }
    .to_string()
}

fn limits(files: u64) -> Limits {
    Limits::new(MIN_FILE_BYTES, files * MIN_FILE_BYTES).unwrap()
}

/// Write one block at `*position`, then roll if the file is due to close,
/// as the writer thread does.
fn write_block<S: SeriesDir>(
    sw: &mut SeriesWriter<S>,
    clock: &StepClock,
    position: &mut u64,
    events: &mut Vec<SeriesEvent>,
) -> Result<(), RollError> {
    let at = clock.pair();
    sw.writer()
        .block(Block {
            mono_us: at.mono_us,
            wall_us: HostMicros(at.wall_us),
            first_frame: *position,
            backlog_frames: 0,
            pcm: expected_bytes(*position, BLOCK_FRAMES),
            front_end_dropped: None,
        })
        .unwrap();
    *position += BLOCK_FRAMES;
    if sw.roll_due() {
        sw.roll(&mut |e| events.push(e.clone()))?;
    }
    Ok(())
}

fn end<S: SeriesDir>(sw: &mut SeriesWriter<S>, clock: &StepClock, position: u64) {
    let at = clock.pair();
    sw.writer()
        .event(
            at.mono_us,
            Event::End(End {
                reason: StreamEndReason::Stopped,
                at_frame: position,
                wall_us: HostMicros(at.wall_us),
                detail: "told to stop".to_owned(),
            }),
        )
        .unwrap();
}

/// The operations the events imply: every roll syncs the file it closes,
/// then deletes, then creates the next file.
fn implied_ops(first: &str, events: &[SeriesEvent]) -> Vec<String> {
    let mut ops = vec!["list".to_owned()];
    let mut prunes = Vec::new();
    let mut opened = false;
    for e in events {
        match e {
            SeriesEvent::Pruned { file, .. } => prunes.push(format!("remove {file}")),
            SeriesEvent::Rolled {
                closed, opened: o, ..
            } => {
                if !opened {
                    ops.append(&mut prunes);
                    ops.push(format!("create {first}"));
                    opened = true;
                }
                ops.push(format!("sync {closed}"));
                ops.append(&mut prunes);
                ops.push(format!("create {o}"));
            }
        }
    }
    if !opened {
        ops.append(&mut prunes);
        ops.push(format!("create {first}"));
    }
    ops
}

/// Each file's first index, the index it ends at, and its `rolled_from`.
fn read_back(bytes: &[u8]) -> (u64, u64, Option<String>, &'static str) {
    assert_blocks_are_the_delivered_frames(bytes);
    let s = summary_of(bytes);
    assert_eq!(s.record_id.as_deref(), Some(RECORD_ID));
    let reader = FrameLogReader::new(bytes).unwrap();
    let rolled_from = reader.meta().rolled_from.clone();
    let mut w = walk(reader);
    let mut first = None;
    let mut last = 0;
    for step in w.by_ref() {
        if let frame_log::Step::Audio(a) = step.unwrap() {
            first.get_or_insert(a.first_frame);
            last = a.first_frame + a.frames;
        }
    }
    let verdict = w.tail().unwrap().verdict.name();
    (first.unwrap(), last, rolled_from, verdict)
}

#[test]
fn a_series_rolls_within_its_budget_and_reads_back_file_by_file() {
    let dir = MemDir::default();
    dir.put(&earlier(2, 0), vec![0; 300_000]);
    dir.put(&earlier(2, 1), vec![0; 300_000]);
    dir.put("notes.txt", b"kept".to_vec());
    dir.put_other(&earlier(6, 0));
    let clock = StepClock::new();
    let mut pruned = Vec::new();
    let series = open_series(
        dir.clone(),
        limits(3),
        recording(),
        clock.for_writer(),
        &mut |e| pruned.push(e.clone()),
    )
    .unwrap();
    assert_eq!(series.first_file(), name(7, 0));
    assert_eq!(series.run(), 7);
    assert_eq!((series.found_files(), series.found_bytes()), (2, 600_000));
    assert!(pruned.is_empty());
    let mut sw = series.start(clock.pair()).unwrap();

    let mut events = pruned;
    let mut position = 0;
    for _ in 0..30 {
        write_block(&mut sw, &clock, &mut position, &mut events).unwrap();
    }
    end(&mut sw, &clock, position);

    assert_eq!(dir.ops(), implied_ops(&name(7, 0), &events));
    assert!(dir.peak() <= 3 * MIN_FILE_BYTES, "{}", dir.peak());
    let rolls: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            SeriesEvent::Rolled {
                closed,
                closed_bytes,
                opened,
                at_frame,
                ..
            } => Some((closed.clone(), *closed_bytes, opened.clone(), *at_frame)),
            SeriesEvent::Pruned { .. } => None,
        })
        .collect();
    assert_eq!(rolls.len(), 7);
    for (i, (closed, closed_bytes, opened, at_frame)) in rolls.iter().enumerate() {
        let seq = i as u32;
        assert_eq!((closed, opened), (&name(7, seq), &name(7, seq + 1)));
        assert!(*closed_bytes <= MIN_FILE_BYTES);
        assert_eq!(*at_frame, (seq as u64 + 1) * 4 * BLOCK_FRAMES);
    }
    // The oldest go first: the earlier run's two, then this run's own.
    let gone: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            SeriesEvent::Pruned { file, bytes, .. } => Some((file.clone(), *bytes)),
            SeriesEvent::Rolled { .. } => None,
        })
        .collect();
    assert_eq!(
        gone[..2],
        [(earlier(2, 0), 300_000), (earlier(2, 1), 300_000)]
    );
    let own: Vec<_> = gone[2..].iter().map(|(file, _)| file.clone()).collect();
    assert_eq!(own, [name(7, 0), name(7, 1), name(7, 2)]);

    // What is left: the foreign entries, untouched, and the run's last files.
    let left = dir.names();
    assert!(left.contains(&"notes.txt".to_owned()));
    assert!(left.contains(&earlier(6, 0)));
    assert_eq!(dir.bytes("notes.txt"), b"kept");
    let files: Vec<_> = left
        .iter()
        .filter(|n| SeriesName::parse(n).is_some_and(|s| s.run == 7))
        .cloned()
        .collect();
    assert_eq!(files, (3..=7).map(|seq| name(7, seq)).collect::<Vec<_>>());
    let mut next_first = 3 * 4 * BLOCK_FRAMES;
    for (i, file) in files.iter().enumerate() {
        let bytes = dir.bytes(file);
        assert!(bytes.len() as u64 <= MIN_FILE_BYTES);
        let (first, last, rolled_from, verdict) = read_back(&bytes);
        assert_eq!(first, next_first, "{file}");
        assert_eq!(rolled_from, Some(name(7, 2 + i as u32)));
        let expected = if i + 1 == files.len() {
            "ended"
        } else {
            "unterminated"
        };
        assert_eq!(verdict, expected, "{file}");
        next_first = last;
    }
    assert_eq!(next_first, position);
}

#[test]
fn opening_deletes_the_oldest_until_a_whole_file_fits() {
    let dir = MemDir::default();
    dir.put(&earlier(1, 0), vec![0; 600_000]);
    dir.put(&earlier(1, 1), vec![0; 600_000]);
    dir.put(&earlier(2, 0), vec![0; 100]);
    let mut pruned = Vec::new();
    let series = open_series(
        dir.clone(),
        limits(2),
        recording(),
        StepClock::new().for_writer(),
        &mut |e| pruned.push(e.clone()),
    )
    .unwrap();
    assert_eq!((series.found_files(), series.found_bytes()), (3, 1_200_100));
    let gone: Vec<_> = pruned
        .iter()
        .map(|e| match e {
            SeriesEvent::Pruned { file, bytes, .. } => (file.clone(), *bytes),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(gone, [(earlier(1, 0), 600_000), (earlier(1, 1), 600_000)]);
    assert_eq!(
        dir.ops(),
        [
            "list".to_owned(),
            format!("remove {}", earlier(1, 0)),
            format!("remove {}", earlier(1, 1)),
            format!("create {}", name(3, 0)),
        ]
    );
    assert!(dir.names().contains(&earlier(2, 0)));
}

#[test]
fn a_directory_with_no_run_left_is_refused_and_nothing_is_touched() {
    let dir = MemDir::default();
    dir.put(&earlier(u32::MAX, 0), vec![0; 2 * MIN_FILE_BYTES as usize]);
    let result = open_series(
        dir.clone(),
        limits(2),
        recording(),
        StepClock::new().for_writer(),
        &mut |e| panic!("{e:?}"),
    );
    assert_eq!(
        result.err(),
        Some(SeriesError::Runs(
            "mem:/rec holds a recording of run 4294967295, the last there is; no run is left to \
             name this one"
                .to_owned()
        ))
    );
    assert_eq!(dir.ops(), ["list"]);
}

#[test]
fn each_failure_to_open_is_named() {
    let open = |dir: &MemDir, pruned: &mut Vec<SeriesEvent>| {
        open_series(
            dir.clone(),
            limits(2),
            recording(),
            StepClock::new().for_writer(),
            &mut |e| pruned.push(e.clone()),
        )
        .err()
    };
    let dir = MemDir::default();
    dir.with(|d| d.list_fails = true);
    assert_eq!(
        open(&dir, &mut Vec::new()),
        Some(SeriesError::List(
            "listing mem:/rec failed: scripted: listing failed".to_owned()
        ))
    );

    let dir = MemDir::default();
    dir.with(|d| d.create_fails = true);
    assert_eq!(
        open(&dir, &mut Vec::new()),
        Some(SeriesError::Create(format!(
            "creating {} in mem:/rec failed: scripted: no inode left",
            name(1, 0)
        )))
    );

    // A deletion that fails after one that succeeded: the first is reported.
    let dir = MemDir::default();
    dir.put(&earlier(1, 0), vec![0; 600_000]);
    dir.put(&earlier(1, 1), vec![0; 600_000]);
    dir.put(&earlier(1, 2), vec![0; 600_000]);
    dir.with(|d| d.remove_fails = Some(earlier(1, 1)));
    let mut pruned = Vec::new();
    assert_eq!(
        open(&dir, &mut pruned),
        Some(SeriesError::Prune(format!(
            "deleting {} from mem:/rec failed: scripted: read-only file system; the budget of \
             {} bytes cannot be kept",
            earlier(1, 1),
            2 * MIN_FILE_BYTES
        )))
    );
    assert!(matches!(&pruned[..], [SeriesEvent::Pruned { file, .. }] if *file == earlier(1, 0)));
    assert!(!dir.ops().iter().any(|op| op.starts_with("create")));
}

#[test]
fn a_recording_whose_head_would_be_refused_is_refused_before_the_directory_is_touched() {
    let refused = |rec: Recording| {
        let dir = MemDir::default();
        dir.put(&earlier(1, 0), vec![0; 600_000]);
        dir.put(&earlier(1, 1), vec![0; 600_000]);
        let result = open_series(
            dir.clone(),
            limits(2),
            rec,
            StepClock::new().for_writer(),
            &mut |e| panic!("{e:?}"),
        );
        assert!(dir.ops().is_empty(), "{:?}", dir.ops());
        assert_eq!(dir.names(), [earlier(1, 0), earlier(1, 1)]);
        result.err()
    };
    let mut rec = recording();
    rec.record_id = "/../../x".to_owned();
    assert_eq!(
        refused(rec),
        Some(SeriesError::Recording(
            "the recording cannot be written: invalid capture header: record_id \"/../../x\" is \
             not 32 lowercase hex digits"
                .to_owned()
        ))
    );
    let mut rec = recording();
    rec.layout.pop();
    assert!(matches!(
        refused(rec),
        Some(SeriesError::Recording(detail)) if detail.starts_with("the recording cannot be written: ")
    ));
}

/// A series of budget `2 × MIN_FILE_BYTES` over an earlier file the first
/// roll must delete, written up to that roll.
fn up_to_the_first_roll(dir: &MemDir, clock: &StepClock) -> (SeriesWriter<MemDir>, u64) {
    dir.put(&earlier(1, 0), vec![0; 500_000]);
    let series = open_series(
        dir.clone(),
        limits(2),
        recording(),
        clock.for_writer(),
        &mut |e| panic!("{e:?}"),
    )
    .unwrap();
    let mut sw = series.start(clock.pair()).unwrap();
    let mut position = 0;
    for _ in 0..3 {
        write_block(&mut sw, clock, &mut position, &mut Vec::new()).unwrap();
    }
    assert!(!sw.roll_due());
    (sw, position)
}

/// The block that makes the roll due, then the roll's result.
fn the_roll(
    sw: &mut SeriesWriter<MemDir>,
    clock: &StepClock,
    position: &mut u64,
) -> (Result<(), RollError>, Vec<SeriesEvent>) {
    let mut events = Vec::new();
    let result = write_block(sw, clock, position, &mut events);
    (result, events)
}

/// The writer is still on the first file, which takes an end and reads
/// back ended with every block.
fn ends_in_the_first_file(dir: &MemDir, mut sw: SeriesWriter<MemDir>, clock: &StepClock, at: u64) {
    assert_eq!(sw.file(), name(2, 0));
    end(&mut sw, clock, at);
    let (first, last, rolled_from, verdict) = read_back(&dir.bytes(&name(2, 0)));
    assert_eq!((first, last, rolled_from, verdict), (0, at, None, "ended"));
}

#[test]
fn a_failed_sync_at_a_roll_deletes_and_creates_nothing() {
    let (dir, clock) = (MemDir::default(), StepClock::new());
    let (mut sw, mut position) = up_to_the_first_roll(&dir, &clock);
    dir.with(|d| d.sync_fails = true);
    let before = dir.ops().len();
    let (result, events) = the_roll(&mut sw, &clock, &mut position);
    assert_eq!(
        result,
        Err(RollError::Sync(format!(
            "syncing {} before closing it failed: scripted: sync failed",
            name(2, 0)
        )))
    );
    assert!(events.is_empty());
    assert_eq!(dir.ops()[before..], [format!("sync {}", name(2, 0))]);
    ends_in_the_first_file(&dir, sw, &clock, position);
}

#[test]
fn a_failed_deletion_at_a_roll_creates_nothing() {
    let (dir, clock) = (MemDir::default(), StepClock::new());
    let (mut sw, mut position) = up_to_the_first_roll(&dir, &clock);
    dir.with(|d| d.remove_fails = Some(earlier(1, 0)));
    let (result, events) = the_roll(&mut sw, &clock, &mut position);
    assert_eq!(
        result,
        Err(RollError::Prune(format!(
            "deleting {} from mem:/rec failed: scripted: read-only file system; the budget of \
             {} bytes cannot be kept",
            earlier(1, 0),
            2 * MIN_FILE_BYTES
        )))
    );
    assert!(events.is_empty());
    assert!(dir.names().contains(&earlier(1, 0)));
    assert!(!dir.names().contains(&name(2, 1)));
    ends_in_the_first_file(&dir, sw, &clock, position);
}

#[test]
fn a_recording_already_gone_at_a_roll_counts_as_deleted() {
    let (dir, clock) = (MemDir::default(), StepClock::new());
    let (mut sw, mut position) = up_to_the_first_roll(&dir, &clock);
    dir.with(|d| {
        d.entries.remove(&earlier(1, 0));
    });
    let (result, events) = the_roll(&mut sw, &clock, &mut position);
    result.unwrap();
    assert!(matches!(
        &events[..],
        [
            SeriesEvent::Pruned { file, bytes: 500_000, .. },
            SeriesEvent::Rolled { opened, .. },
        ] if *file == earlier(1, 0) && *opened == name(2, 1)
    ));
    assert_eq!(sw.file(), name(2, 1));
}

#[test]
fn a_next_file_that_cannot_be_created_leaves_the_writer_where_it_was() {
    let (dir, clock) = (MemDir::default(), StepClock::new());
    let (mut sw, mut position) = up_to_the_first_roll(&dir, &clock);
    dir.with(|d| d.create_fails = true);
    let (result, events) = the_roll(&mut sw, &clock, &mut position);
    assert_eq!(
        result,
        Err(RollError::Roll(format!(
            "creating {} in mem:/rec failed: scripted: no inode left",
            name(2, 1)
        )))
    );
    // The earlier file went to make room before the creation was tried.
    assert!(matches!(&events[..], [SeriesEvent::Pruned { .. }]));
    ends_in_the_first_file(&dir, sw, &clock, position);
}

#[test]
fn a_next_file_whose_head_fails_is_removed_again() {
    let (dir, clock) = (MemDir::default(), StepClock::new());
    let (mut sw, mut position) = up_to_the_first_roll(&dir, &clock);
    dir.with(|d| d.next_refuses_writes = true);
    let (result, _) = the_roll(&mut sw, &clock, &mut position);
    assert_eq!(
        result,
        Err(RollError::Roll(format!(
            "writing the head of {} failed: scripted: no space left on device",
            name(2, 1)
        )))
    );
    assert!(!dir.names().contains(&name(2, 1)));
    ends_in_the_first_file(&dir, sw, &clock, position);
}

#[test]
fn a_next_file_that_cannot_be_removed_again_is_named() {
    let (dir, clock) = (MemDir::default(), StepClock::new());
    let (mut sw, mut position) = up_to_the_first_roll(&dir, &clock);
    dir.with(|d| {
        d.next_refuses_writes = true;
        d.remove_fails = Some(name(2, 1));
    });
    let (result, _) = the_roll(&mut sw, &clock, &mut position);
    assert_eq!(
        result,
        Err(RollError::Roll(format!(
            "writing the head of {0} failed: scripted: no space left on device; removing {0} \
             again failed, and it is left in mem:/rec: scripted: read-only file system",
            name(2, 1)
        )))
    );
    ends_in_the_first_file(&dir, sw, &clock, position);
}

#[test]
fn a_run_with_no_file_left_to_name_ends_where_it_is_after_its_deletions() {
    let (dir, clock) = (MemDir::default(), StepClock::new());
    let (mut sw, mut position) = up_to_the_first_roll(&dir, &clock);
    sw.on_the_last_seq();
    let last = SeriesName {
        run: 2,
        record_id: RECORD_ID.to_owned(),
        seq: u32::MAX,
    }
    .to_string();
    let before = dir.ops().len();
    let (result, events) = the_roll(&mut sw, &clock, &mut position);
    assert_eq!(
        result,
        Err(RollError::Roll(format!(
            "{last} is the last file a run can name; the recording cannot carry on"
        )))
    );
    // Synced, and the earlier file deleted to make room, before the name ran
    // out; nothing created.
    assert_eq!(
        dir.ops()[before..],
        [
            format!("sync {}", name(2, 0)),
            format!("remove {}", earlier(1, 0))
        ]
    );
    assert!(matches!(&events[..], [SeriesEvent::Pruned { file, .. }] if *file == earlier(1, 0)));
    assert_eq!(dir.names(), [name(2, 0)]);
    assert_eq!(sw.file(), last);
    end(&mut sw, &clock, position);
    let (first, last_index, _, verdict) = read_back(&dir.bytes(&name(2, 0)));
    assert_eq!((first, last_index, verdict), (0, position, "ended"));
}

fn refusal(path: &Path, why: &str) -> Result<(), DestinationError> {
    Err(DestinationError::Refused(format!(
        "{} cannot take a recording: {why}",
        path.display()
    )))
}

#[test]
fn a_record_dir_refuses_what_cannot_take_a_recording() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("missing");
    assert_eq!(
        RecordDir::open(&missing).map(|_| ()),
        refusal(&missing, "no directory is there")
    );
    let dangling = tmp.path().join("dangling");
    std::os::unix::fs::symlink(&missing, &dangling).unwrap();
    assert_eq!(
        RecordDir::open(&dangling).map(|_| ()),
        refusal(&dangling, "no directory is there")
    );
    let file = tmp.path().join("file");
    std::fs::write(&file, b"kept").unwrap();
    assert_eq!(
        RecordDir::open(&file).map(|_| ()),
        refusal(&file, "it is not a directory")
    );
    assert_eq!(std::fs::read(&file).unwrap(), b"kept");
    assert!(!missing.exists());

    let held = tmp.path().join("held");
    std::fs::create_dir(&held).unwrap();
    let first = RecordDir::open(&held).unwrap();
    assert_eq!(first.path(), held);
    assert_eq!(
        RecordDir::open(&held).map(|_| ()),
        refusal(&held, "another recorder holds it")
    );
    drop(first);
    RecordDir::open(&held).unwrap();
}

/// A directory without write permission: refused exactly when a file cannot
/// be created in it, whatever privileges the test runs with.
#[test]
fn a_record_dir_that_cannot_be_written_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let ro = tmp.path().join("ro");
    std::fs::create_dir(&ro).unwrap();
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
    let opened = RecordDir::open(&ro).map(|_| ());
    let created = std::fs::File::create_new(ro.join("probe")).map(|_| ());
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
    match (opened, created) {
        (Ok(()), Ok(())) => {}
        (opened, Err(_)) => assert_eq!(
            opened,
            refusal(
                &ro,
                "it cannot be written and searched: Permission denied (os error 13)"
            )
        ),
        other => panic!("the refusal and create disagree: {other:?}"),
    }
}

#[test]
fn a_record_dir_lists_regular_files_with_their_lengths() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    std::fs::write(p.join(earlier(1, 0)), vec![0; 7]).unwrap();
    std::fs::write(p.join("notes.txt"), b"kept").unwrap();
    std::fs::create_dir(p.join(earlier(2, 0))).unwrap();
    std::os::unix::fs::symlink(p.join(earlier(1, 0)), p.join(earlier(3, 0))).unwrap();
    let dir = RecordDir::open(p).unwrap();
    let mut listed = dir.list().unwrap();
    listed.sort();
    let mut expected = vec![
        (earlier(1, 0), Some(7)),
        ("notes.txt".to_owned(), Some(4)),
        (earlier(2, 0), None),
        (earlier(3, 0), None),
    ];
    expected.sort();
    assert_eq!(listed, expected);
    assert_eq!(dir.to_string(), p.display().to_string());
}

/// Every entry is listed, created and removed in the directory locked at the
/// open, wherever its path leads afterwards.
#[test]
fn a_record_dir_stays_in_the_directory_it_locked() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let (a, b, link) = (p.join("a"), p.join("b"), p.join("current"));
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    std::fs::write(a.join(earlier(1, 0)), vec![0; 3]).unwrap();
    std::fs::write(b.join(earlier(1, 0)), vec![0; 5]).unwrap();
    std::os::unix::fs::symlink(&a, &link).unwrap();
    let mut dir = RecordDir::open(&link).unwrap();

    // The link moves to `b`, which another recorder can then take.
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&b, &link).unwrap();
    let other = RecordDir::open(&link).unwrap();
    assert_eq!(dir.list().unwrap(), [(earlier(1, 0), Some(3))]);
    assert_eq!(other.list().unwrap(), [(earlier(1, 0), Some(5))]);
    drop(dir.create(&name(2, 0)).unwrap());
    dir.remove(&earlier(1, 0)).unwrap();
    let names = |d: &Path| {
        let mut n: Vec<_> = std::fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        n.sort();
        n
    };
    assert_eq!(names(&a), [name(2, 0)]);
    assert_eq!(names(&b), [earlier(1, 0)]);

    // `a` is renamed and a new directory made at its name.
    let moved = p.join("a.old");
    std::fs::rename(&a, &moved).unwrap();
    std::fs::create_dir(&a).unwrap();
    drop(dir.create(&name(2, 1)).unwrap());
    assert_eq!(dir.list().unwrap().len(), 2);
    assert_eq!(names(&moved), [name(2, 0), name(2, 1)]);
    assert!(names(&a).is_empty());

    // A name is an entry of the directory, never a path out of it.
    for bad in ["../escape", "", ".", "..", "a\0b"] {
        assert_eq!(
            dir.create(bad).map(|_| ()).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "{bad:?}"
        );
        assert_eq!(
            dir.remove(bad).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "{bad:?}"
        );
    }
    assert!(!p.join("escape").exists());
}

#[test]
fn a_series_in_a_record_dir_rolls_over_earlier_files_and_reads_back() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    // A file a crash left with no header is still a recording.
    std::fs::write(p.join(earlier(2, 0)), vec![0; 400_000]).unwrap();
    std::fs::write(p.join("notes.txt"), b"kept").unwrap();
    std::fs::create_dir(p.join(earlier(4, 0))).unwrap();
    let clock = StepClock::new();
    let series = open_series(
        RecordDir::open(p).unwrap(),
        limits(2),
        recording(),
        clock.for_writer(),
        &mut |e| panic!("{e:?}"),
    )
    .unwrap();
    assert_eq!(series.first_file(), name(5, 0));
    assert_eq!((series.found_files(), series.found_bytes()), (1, 400_000));
    let mut sw = series.start(clock.pair()).unwrap();
    let mut events = Vec::new();
    let mut position = 0;
    for _ in 0..11 {
        write_block(&mut sw, &clock, &mut position, &mut events).unwrap();
    }
    end(&mut sw, &clock, position);
    drop(sw);

    assert!(matches!(
        &events[0],
        SeriesEvent::Pruned { file, bytes: 400_000, .. } if *file == earlier(2, 0)
    ));
    assert!(!p.join(earlier(2, 0)).exists());
    assert_eq!(std::fs::read(p.join("notes.txt")).unwrap(), b"kept");
    assert!(p.join(earlier(4, 0)).is_dir());
    let mut files: Vec<_> = std::fs::read_dir(p)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| SeriesName::parse(n).is_some())
        .collect();
    files.sort();
    assert_eq!(files, [earlier(4, 0), name(5, 0), name(5, 1), name(5, 2)]);
    let mut total = 0;
    for (i, file) in files[1..].iter().enumerate() {
        let path = p.join(file);
        total += std::fs::metadata(&path).unwrap().len();
        let s = frame_log_file::summarize(&path).unwrap();
        assert_eq!(s.record_id.as_deref(), Some(RECORD_ID));
        let (blocks, verdict) = if i == 2 {
            (3, "ended")
        } else {
            (4, "unterminated")
        };
        assert_eq!(s.frames_delivered, blocks * BLOCK_FRAMES, "{file}");
        assert_eq!(s.tail.verdict, verdict, "{file}");
    }
    assert!(total <= 2 * MIN_FILE_BYTES);
}

/// What a recorder over a series came to.
struct Ran {
    end: RecordEnd,
    /// Every series event, drained while feeding and at the finish, in order.
    events: Vec<SeriesEvent>,
    position: u64,
}

/// A recorder over `series`, fed `blocks` blocks of [`BLOCK_FRAMES`] as a
/// capture loop feeds it, draining the series' events after each, then
/// stopped as a capture loop stops it.
fn record(series: Series<MemDir>, clock: &StepClock, blocks: usize) -> Ran {
    record_with(series, clock, blocks, None)
}

/// As [`record`], every block's front-end drop as given.
fn record_with(
    series: Series<MemDir>,
    clock: &StepClock,
    blocks: usize,
    front_end_dropped: Option<DropCause>,
) -> Ran {
    // These runs expect no stall, so they stop under the recorder's own bound;
    // `BOUND` is short for the tests that wait a stall out.
    let mut rec = Recorder::start(series, clock.pair(), crate::STOP_BOUND).unwrap();
    let spec = StreamSpec::new(RATE, SampleFormat::S16Le, &ROLES).unwrap();
    let mut events = Vec::new();
    let mut position = 0;
    let mut no_backlog = |g: &BacklogGap| panic!("{g:?}");
    for _ in 0..blocks {
        let bytes = expected_bytes(position, BLOCK_FRAMES);
        let block = InputBlock::new(spec, position, &bytes).unwrap();
        let offered = rec.block(&block, 0, clock.pair(), front_end_dropped, &mut no_backlog);
        if offered == Offered::Queued {
            position += BLOCK_FRAMES;
        }
        rec.series_events(&mut |e| events.push(e.clone()));
    }
    let end = (!rec.writer_ended()).then(|| StreamEnd {
        reason: StreamEndReason::Stopped,
        at_frame: position,
        at: clock.pair(),
        detail: "told to stop".to_owned(),
    });
    let (end, last) = rec.finish(end, &mut no_backlog);
    events.extend(last);
    Ran {
        end,
        events,
        position,
    }
}

fn opened(dir: &MemDir, limits: Limits, clock: &StepClock) -> Series<MemDir> {
    open_series(
        dir.clone(),
        limits,
        recording(),
        clock.for_writer(),
        &mut |e| panic!("{e:?}"),
    )
    .unwrap()
}

/// The rolls among `events`: closed, opened and the first index of the file
/// opened.
fn rolls(events: &[SeriesEvent]) -> Vec<(String, String, u64)> {
    events
        .iter()
        .filter_map(|e| match e {
            SeriesEvent::Rolled {
                closed,
                opened,
                at_frame,
                ..
            } => Some((closed.clone(), opened.clone(), *at_frame)),
            SeriesEvent::Pruned { .. } => None,
        })
        .collect()
}

#[test]
fn a_recorder_rolls_its_series_within_the_budget_and_reports_each_roll_and_deletion() {
    let dir = MemDir::default();
    dir.put(&earlier(2, 0), vec![0; 300_000]);
    dir.put("notes.txt", b"kept".to_vec());
    let clock = StepClock::new();
    let ran = record(opened(&dir, limits(3), &clock), &clock, 30);
    assert_eq!(ran.end, RecordEnd::Ended);
    assert_eq!(ran.position, 30 * BLOCK_FRAMES);

    // Each roll synced the file it closed, then deleted, then created; the
    // events say so in the order the directory saw it.
    let mut ops = dir.ops();
    // The final sync, after the end.
    assert_eq!(ops.pop(), Some(format!("sync {}", name(3, 7))));
    assert_eq!(ops, implied_ops(&name(3, 0), &ran.events));
    assert!(dir.peak() <= 3 * MIN_FILE_BYTES, "{}", dir.peak());
    let rolls = rolls(&ran.events);
    assert_eq!(rolls.len(), 7);
    for (i, (closed, opened, at_frame)) in rolls.iter().enumerate() {
        let seq = i as u32;
        assert_eq!((closed, opened), (&name(3, seq), &name(3, seq + 1)));
        assert_eq!(*at_frame, (u64::from(seq) + 1) * 4 * BLOCK_FRAMES);
    }
    // The oldest went first: the earlier run's file, then this run's own.
    let gone: Vec<_> = ran
        .events
        .iter()
        .filter_map(|e| match e {
            SeriesEvent::Pruned { file, .. } => Some(file.clone()),
            SeriesEvent::Rolled { .. } => None,
        })
        .collect();
    let own = gone.len() - 1;
    assert!(own > 0, "{gone:?}");
    assert_eq!(gone[0], earlier(2, 0));
    assert_eq!(
        gone[1..],
        (0..own as u32).map(|seq| name(3, seq)).collect::<Vec<_>>()
    );

    // The events alone give the files left; they meet, each names the one
    // before, and only the last ends.
    let files: Vec<_> = dir
        .names()
        .into_iter()
        .filter(|n| SeriesName::parse(n).is_some())
        .collect();
    let seqs = own as u32..=7;
    assert_eq!(
        files,
        seqs.clone().map(|seq| name(3, seq)).collect::<Vec<_>>()
    );
    let mut next_first = own as u64 * 4 * BLOCK_FRAMES;
    for (seq, file) in seqs.zip(&files) {
        let (first, last, rolled_from, verdict) = read_back(&dir.bytes(file));
        assert_eq!(first, next_first, "{file}");
        assert_eq!(
            rolled_from,
            seq.checked_sub(1).map(|before| name(3, before))
        );
        let i = (seq - own as u32) as usize;
        let last_file = i + 1 == files.len();
        assert_eq!(verdict, if last_file { "ended" } else { "unterminated" });
        next_first = last;
    }
    assert_eq!(next_first, ran.position);
    assert_eq!(dir.bytes("notes.txt"), b"kept");
}

#[test]
fn a_roll_never_separates_a_front_end_drop_from_its_block() {
    let dir = MemDir::default();
    let clock = StepClock::new();
    let ran = record_with(
        opened(&dir, limits(3), &clock),
        &clock,
        30,
        Some(DropCause::QueueFull),
    );
    assert_eq!(ran.end, RecordEnd::Ended);
    assert_eq!(ran.position, 30 * BLOCK_FRAMES);
    assert!(!rolls(&ran.events).is_empty());
    let files: Vec<_> = dir
        .names()
        .into_iter()
        .filter(|n| SeriesName::parse(n).is_some())
        .collect();
    assert!(files.len() > 1, "{files:?}");
    for file in &files {
        let bytes = dir.bytes(file);
        assert!(bytes.len() as u64 <= MIN_FILE_BYTES, "{file}");
        let (first, last, _, _) = read_back(&bytes);
        let s = summary_of(&bytes);
        assert!(s.discontinuities.is_empty(), "{file}");
        // Every block in the file is named by a loss in the same file, and
        // nothing else is.
        let losses: Vec<(u64, u64)> = s
            .front_end_losses
            .iter()
            .map(|l| (l.at_frame, l.frames))
            .collect();
        let blocks: Vec<(u64, u64)> = (first..last)
            .step_by(BLOCK_FRAMES as usize)
            .map(|at| (at, BLOCK_FRAMES))
            .collect();
        assert_eq!(losses, blocks, "{file}");
    }
}

/// The single end the file holds: its reason and index, and its detail.
fn end_of(bytes: &[u8]) -> (StreamEndReason, u64, String) {
    let s = summary_of(bytes);
    assert_eq!(s.tail.verdict, "ended");
    let end = s.end.expect("an end");
    (end.reason, end.at_frame, end.detail)
}

#[test]
fn a_deletion_that_fails_at_a_roll_ends_the_file_with_destination_full() {
    let dir = MemDir::default();
    let clock = StepClock::new();
    let series = opened(&dir, limits(2), &clock);
    // Two closed files and the one closing leave no room for a whole file
    // more: the third roll must delete the run's first file.
    dir.with(|d| d.remove_fails = Some(name(1, 0)));
    let ran = record(series, &clock, 16);
    let detail = format!(
        "deleting {} from mem:/rec failed: scripted: read-only file system; the budget of {} \
         bytes cannot be kept",
        name(1, 0),
        2 * MIN_FILE_BYTES
    );
    assert_eq!(
        ran.end,
        RecordEnd::PruneFailed {
            detail: detail.clone(),
            end_written: true
        }
    );
    assert_eq!(
        ran.end.failure().unwrap(),
        (
            RecordFailure::PruneFailed,
            format!("{detail}; the log ends with End{{destination_full}}")
        )
    );
    assert_eq!(rolls(&ran.events).len(), 2);
    assert!(!dir.names().contains(&name(1, 3)));
    assert_eq!(
        end_of(&dir.bytes(&name(1, 2))),
        (StreamEndReason::DestinationFull, 12 * BLOCK_FRAMES, detail)
    );
    assert!(dir.peak() <= 2 * MIN_FILE_BYTES);
}

#[test]
fn a_next_file_that_cannot_be_created_ends_the_file_with_write_failed() {
    let dir = MemDir::default();
    let clock = StepClock::new();
    let series = opened(&dir, limits(2), &clock);
    dir.with(|d| d.create_fails = true);
    let ran = record(series, &clock, 8);
    let detail = format!(
        "creating {} in mem:/rec failed: scripted: no inode left",
        name(1, 1)
    );
    assert_eq!(
        ran.end,
        RecordEnd::RollFailed {
            detail: detail.clone(),
            end_written: true
        }
    );
    assert_eq!(ran.end.failure().unwrap().0, RecordFailure::RollFailed);
    assert!(ran.events.is_empty(), "{:?}", ran.events);
    assert_eq!(
        dir.ops(),
        [
            "list".to_owned(),
            format!("create {}", name(1, 0)),
            format!("sync {}", name(1, 0)),
            format!("create {}", name(1, 1)),
            format!("sync {}", name(1, 0)),
        ]
    );
    assert_eq!(
        end_of(&dir.bytes(&name(1, 0))),
        (StreamEndReason::WriteFailed, 4 * BLOCK_FRAMES, detail)
    );
}

#[test]
fn a_failed_sync_at_a_roll_is_a_failed_write_and_nothing_is_deleted_or_created() {
    let dir = MemDir::default();
    dir.put(&earlier(1, 0), vec![0; 500_000]);
    let clock = StepClock::new();
    let series = opened(&dir, limits(2), &clock);
    dir.with(|d| d.sync_fails = true);
    let ran = record(series, &clock, 8);
    let first = name(2, 0);
    let detail = format!("syncing {first} before closing it failed: scripted: sync failed");
    assert_eq!(
        ran.end,
        RecordEnd::WriteFailed {
            detail: format!(
                "{detail}; syncing the log after its end failed: scripted: sync failed"
            ),
            end_written: true
        }
    );
    assert!(ran.events.is_empty(), "{:?}", ran.events);
    assert_eq!(
        dir.ops(),
        [
            "list".to_owned(),
            format!("create {first}"),
            format!("sync {first}"),
            format!("sync {first}"),
        ]
    );
    assert!(dir.names().contains(&earlier(1, 0)));
    assert_eq!(
        end_of(&dir.bytes(&first)),
        (StreamEndReason::WriteFailed, 4 * BLOCK_FRAMES, detail)
    );
}
