//! A recording by path: a directory's series files listed without the
//! recorder's lock, command-line paths turned into one recording, its files
//! opened as the walk reaches them, and its summary.
//!
//! **Clocks.** Nothing here reads a clock or compares a stamp; frame indices
//! pass through unread. [`list`] may see a directory a recorder is writing:
//! the last file as far as it was written when read, and a file the recorder
//! deleted after the listing as a failed open.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

use frame_log::capture_stream::Listing;
use frame_log::{
    FrameLogError, FrameLogReader, Run, SelectError, Selection, SeriesReadError, SeriesSummary,
    SeriesWalk, SummaryError, runs, series_walk, summarize_series,
};

use crate::open;

/// A directory's series files: the entries whose names are series names,
/// with their lengths. Reads the directory's entries and their lengths and
/// nothing else, and takes no lock: a reader reads a directory a recorder may
/// be writing. An entry whose name is not UTF-8 is left out, as no series name
/// is; a link is listed as not a regular file; an entry that vanishes between
/// the listing and its lookup is left out.
pub fn list(dir: &Path) -> io::Result<Listing> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        let len = meta.file_type().is_file().then_some(meta.len());
        entries.push((name, len));
    }
    Ok(Listing::new(entries))
}

/// One recording named by paths: its selection, and the path of each of its
/// files, `files[i]` the path of `selection.names()[i]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selected {
    pub selection: Selection,
    pub files: Vec<PathBuf>,
}

/// One run of a directory, as [`SelectFailure::SeveralRuns`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFound {
    pub run: u32,
    pub record_id: String,
    pub files: usize,
    pub first_seq: u32,
    pub last_seq: u32,
}

impl From<&Run> for RunFound {
    fn from(r: &Run) -> Self {
        RunFound {
            run: r.run,
            record_id: r.record_id.clone(),
            files: r.files.len(),
            first_seq: r.files[0].seq,
            last_seq: r.files[r.files.len() - 1].seq,
        }
    }
}

/// Why paths do not name one recording.
#[derive(Debug)]
pub enum SelectFailure {
    NoPath,
    /// Several paths, one of them a directory.
    DirectoryAmongSeveral(PathBuf),
    /// The directory could not be listed.
    List {
        dir: PathBuf,
        error: io::Error,
    },
    NoSeriesFile(PathBuf),
    /// The directory holds several runs and none was chosen.
    SeveralRuns {
        dir: PathBuf,
        runs: Vec<RunFound>,
    },
    /// A run was chosen and files were named: a run is chosen in a directory.
    RunWithFiles,
    NoSuchRun {
        dir: PathBuf,
        run: u32,
    },
    /// The run number is under two or more `record_id`s.
    AmbiguousRun {
        dir: PathBuf,
        run: u32,
        record_ids: Vec<String>,
    },
    /// A path with no file name.
    NoFileName(PathBuf),
    Names(SelectError),
}

impl fmt::Display for SelectFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SelectFailure::NoPath => f.write_str("no recording named"),
            SelectFailure::DirectoryAmongSeveral(p) => write!(
                f,
                "{} is a directory: a directory is named alone",
                p.display()
            ),
            SelectFailure::List { dir, error } => {
                write!(f, "listing {}: {error}", dir.display())
            }
            SelectFailure::NoSeriesFile(dir) => {
                write!(f, "{} holds no series file", dir.display())
            }
            SelectFailure::SeveralRuns { dir, runs } => {
                write!(
                    f,
                    "{} holds several runs; name one with --run:",
                    dir.display()
                )?;
                for r in runs {
                    write!(
                        f,
                        "\n  run {} record {}: {} files, seq {} to {}",
                        r.run, r.record_id, r.files, r.first_seq, r.last_seq
                    )?;
                }
                Ok(())
            }
            SelectFailure::RunWithFiles => {
                f.write_str("--run chooses a run in a directory and is not given with files")
            }
            SelectFailure::NoSuchRun { dir, run } => {
                write!(f, "{} holds no run {run}", dir.display())
            }
            SelectFailure::AmbiguousRun {
                dir,
                run,
                record_ids,
            } => write!(
                f,
                "{} holds run {run} under several record ids: {}",
                dir.display(),
                record_ids.join(", ")
            ),
            SelectFailure::NoFileName(p) => write!(f, "{} names no file", p.display()),
            SelectFailure::Names(e) => e.fmt(f),
        }
    }
}

impl SelectFailure {
    /// The filesystem failed: the paths were not wrong, a read of them was.
    /// Every other failure is of the paths or the run as given.
    pub fn is_io(&self) -> bool {
        match self {
            SelectFailure::List { .. } => true,
            SelectFailure::NoPath
            | SelectFailure::DirectoryAmongSeveral(_)
            | SelectFailure::NoSeriesFile(_)
            | SelectFailure::SeveralRuns { .. }
            | SelectFailure::RunWithFiles
            | SelectFailure::NoSuchRun { .. }
            | SelectFailure::AmbiguousRun { .. }
            | SelectFailure::NoFileName(_)
            | SelectFailure::Names(_) => false,
        }
    }
}

impl std::error::Error for SelectFailure {}

/// The recording `paths` name: one directory, its only run or run `run`; or
/// one file of any name; or several files of one run, in any order.
pub fn select(paths: &[PathBuf], run: Option<u32>) -> Result<Selected, SelectFailure> {
    match paths {
        [] => Err(SelectFailure::NoPath),
        [dir] if dir.is_dir() => select_in(dir, run),
        _ => {
            if let Some(dir) = paths.iter().find(|p| p.is_dir()) {
                return Err(SelectFailure::DirectoryAmongSeveral(dir.clone()));
            }
            if run.is_some() {
                return Err(SelectFailure::RunWithFiles);
            }
            let mut names = Vec::with_capacity(paths.len());
            for path in paths {
                let name = path
                    .file_name()
                    .ok_or_else(|| SelectFailure::NoFileName(path.clone()))?;
                names.push(name.to_string_lossy().into_owned());
            }
            let selection = Selection::of_names(&names).map_err(SelectFailure::Names)?;
            let files = selection
                .names()
                .iter()
                .map(|n| {
                    let i = names.iter().position(|m| m == n).expect("a name given");
                    paths[i].clone()
                })
                .collect();
            Ok(Selected { selection, files })
        }
    }
}

fn select_in(dir: &Path, run: Option<u32>) -> Result<Selected, SelectFailure> {
    let listing = list(dir).map_err(|error| SelectFailure::List {
        dir: dir.to_owned(),
        error,
    })?;
    let found = runs(&listing);
    if found.is_empty() {
        return Err(SelectFailure::NoSeriesFile(dir.to_owned()));
    }
    let chosen = match run {
        None if found.len() == 1 => &found[0],
        None => {
            return Err(SelectFailure::SeveralRuns {
                dir: dir.to_owned(),
                runs: found.iter().map(RunFound::from).collect(),
            });
        }
        Some(n) => {
            let of_n: Vec<&Run> = found.iter().filter(|r| r.run == n).collect();
            match of_n[..] {
                [] => {
                    return Err(SelectFailure::NoSuchRun {
                        dir: dir.to_owned(),
                        run: n,
                    });
                }
                [one] => one,
                _ => {
                    return Err(SelectFailure::AmbiguousRun {
                        dir: dir.to_owned(),
                        run: n,
                        record_ids: of_n.iter().map(|r| r.record_id.clone()).collect(),
                    });
                }
            }
        }
    };
    let selection = Selection::of_run(chosen);
    let files = selection.names().iter().map(|n| dir.join(n)).collect();
    Ok(Selected { selection, files })
}

/// Opens a recording's files by their index in its selection.
pub type FileOpener =
    Box<dyn FnMut(usize) -> Result<FrameLogReader<BufReader<File>>, FrameLogError>>;

/// A walk across a recording's files.
pub type RecordingWalk = SeriesWalk<BufReader<File>, FileOpener>;

/// Walk the recording `selected` names. Opens its first file now and each
/// other as the walk reaches it.
pub fn walk_recording(selected: &Selected) -> Result<RecordingWalk, SeriesReadError> {
    let files = selected.files.clone();
    let opener: FileOpener = Box::new(move |i| open(&files[i]));
    series_walk(selected.selection.clone(), opener)
}

/// The first frame index the recording `selected` names states: walked from
/// its first surviving file until a step states one. `None` for a recording
/// that states no index. Steps are read and dropped; nothing past the step
/// that states the index is read.
///
/// **Clocks.** The index is of the recording's clock in its epoch, the first
/// file's header's `timebase`. Where earlier files are gone it is the first
/// index of what survives, not the capture's start.
pub fn first_frame(selected: &Selected) -> Result<Option<u64>, SeriesReadError> {
    let mut walk = walk_recording(selected)?;
    loop {
        if let Some(first) = walk.files().iter().find_map(|f| f.first_frame) {
            return Ok(Some(first));
        }
        match walk.next() {
            Some(step) => {
                step?;
            }
            None => return Ok(None),
        }
    }
}

/// What the recording `selected` names holds. A file that will not open,
/// first or later, is [`SummaryError::Series`].
pub fn summarize_recording(selected: &Selected) -> Result<SeriesSummary, SummaryError> {
    summarize_series(walk_recording(selected).map_err(SummaryError::Series)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_recorder::RecordDir;
    use frame_log::capture_stream::{
        Block, End, Event, FrameWriter, Granted, Recording, SampleFormat, SeriesName,
    };
    use frame_log::{
        BuildSource, Device, DeviceControl, Epoch, HostMicros, Timebase, WriterBuild, WriterInfo,
    };
    use wire_frames::wide::StreamEndReason;

    const ID: &str = "0123456789abcdef0123456789abcdef";
    const OTHER_ID: &str = "fedcba9876543210fedcba9876543210";

    fn recording(record_id: &str) -> Recording {
        Recording {
            record_id: record_id.to_owned(),
            pod_id: "bench".to_owned(),
            writer: WriterInfo {
                program: "test".to_owned(),
                build: WriterBuild {
                    commit: "c".repeat(40),
                    dirty: None,
                    source: BuildSource::Caller,
                },
            },
            device: Device {
                selector: "null".to_owned(),
                card_index: 0,
                card_name: "null".to_owned(),
                card_long_name: "null".to_owned(),
                pcm: "null".to_owned(),
                usb_id: None,
                usb: None,
            },
            granted: Granted {
                rate_hz: 16_000,
                channels: 1,
                sample_format: SampleFormat::S16Le,
                period_frames: 160,
                buffer_frames: 1600,
            },
            layout: vec!["mic0".to_owned()],
            device_control: DeviceControl { performed: false },
            device_state: None,
            timebase: Timebase {
                stream_key: 7,
                clock_id: 3,
                epoch: Epoch::new(0x0123_4567_89ab_cdef, 1_794_000_000_000_000),
                host_boot_id: "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0".to_owned(),
            },
        }
    }

    fn series_name(run: u32, record_id: &str, seq: u32) -> String {
        SeriesName {
            run,
            record_id: record_id.to_owned(),
            seq,
        }
        .to_string()
    }

    fn block(w: &mut FrameWriter<Vec<u8>>) {
        let at = w.position();
        w.block(Block {
            mono_us: 1_000_000 + at * 1_000_000 / 16_000,
            wall_us: HostMicros(5_000_000 + at),
            first_frame: at,
            backlog_frames: 0,
            pcm: vec![0; 320],
            front_end_dropped: None,
        })
        .unwrap();
    }

    /// Run `run` of `record_id` in `dir`: `files` files of two blocks each,
    /// rolled between, the last ended.
    fn write_run(dir: &Path, run: u32, record_id: &str, files: u32) {
        let rec = recording(record_id);
        let mut w = rec
            .open(Vec::new(), 1_000_000, HostMicros(5_000_000))
            .unwrap();
        for seq in 0..files {
            if seq > 0 {
                let old = rec
                    .roll(
                        &mut w,
                        Vec::new(),
                        1_000_000,
                        HostMicros(5_000_000),
                        HostMicros(6_000_000 + u64::from(seq)),
                        &series_name(run, record_id, seq - 1),
                    )
                    .unwrap();
                fs::write(dir.join(series_name(run, record_id, seq - 1)), old).unwrap();
            }
            block(&mut w);
            block(&mut w);
        }
        let at = w.position();
        w.event(
            2_000_000,
            Event::End(End {
                reason: StreamEndReason::Stopped,
                at_frame: at,
                wall_us: HostMicros(7_000_000),
                detail: String::new(),
            }),
        )
        .unwrap();
        fs::write(
            dir.join(series_name(run, record_id, files - 1)),
            w.get_ref(),
        )
        .unwrap();
    }

    #[test]
    fn list_finds_series_files_beside_others_while_a_recorder_holds_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        write_run(dir.path(), 1, ID, 2);
        fs::write(dir.path().join("notes.txt"), b"x").unwrap();
        fs::create_dir(dir.path().join(series_name(9, ID, 0))).unwrap();
        let _held = RecordDir::open(dir.path()).unwrap();
        let listing = list(dir.path()).unwrap();
        let names: Vec<&str> = listing.recordings.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(names, [series_name(1, ID, 0), series_name(1, ID, 1)]);
        assert!(listing.recordings.iter().all(|r| r.1 > 0));
        // The subdirectory's series name counts towards the next run.
        assert_eq!(listing.next_run, Some(10));
    }

    #[test]
    fn a_directory_of_one_run_is_that_run_in_order() {
        let dir = tempfile::tempdir().unwrap();
        write_run(dir.path(), 4, ID, 3);
        let selected = select(&[dir.path().to_owned()], None).unwrap();
        let expected: Vec<String> = (0..3).map(|s| series_name(4, ID, s)).collect();
        assert_eq!(selected.selection.names(), expected);
        let paths: Vec<PathBuf> = expected.iter().map(|n| dir.path().join(n)).collect();
        assert_eq!(selected.files, paths);
        assert_eq!(select(&[dir.path().to_owned()], Some(4)).unwrap(), selected);
    }

    #[test]
    fn files_in_any_order_are_ordered_by_seq() {
        let dir = tempfile::tempdir().unwrap();
        write_run(dir.path(), 1, ID, 3);
        let given: Vec<PathBuf> = [2, 0, 1]
            .iter()
            .map(|s| dir.path().join(series_name(1, ID, *s)))
            .collect();
        let selected = select(&given, None).unwrap();
        let expected: Vec<PathBuf> = (0..3)
            .map(|s| dir.path().join(series_name(1, ID, s)))
            .collect();
        assert_eq!(selected.files, expected);

        let one = dir.path().join("any-name.flog");
        fs::copy(&expected[0], &one).unwrap();
        let selected = select(std::slice::from_ref(&one), None).unwrap();
        assert_eq!(selected.selection.names(), ["any-name.flog"]);
        assert_eq!(selected.files, [one]);
    }

    #[test]
    fn every_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_owned();
        let only = std::slice::from_ref(&d);
        assert!(matches!(select(&[], None), Err(SelectFailure::NoPath)));
        assert!(matches!(
            select(only, None),
            Err(SelectFailure::NoSeriesFile(_))
        ));
        write_run(&d, 1, ID, 2);
        write_run(&d, 2, ID, 1);
        write_run(&d, 2, OTHER_ID, 3);

        let Err(e) = select(only, None) else { panic!() };
        let SelectFailure::SeveralRuns { runs, .. } = &e else {
            panic!("{e}")
        };
        assert_eq!(
            runs,
            &[
                RunFound {
                    run: 1,
                    record_id: ID.to_owned(),
                    files: 2,
                    first_seq: 0,
                    last_seq: 1,
                },
                RunFound {
                    run: 2,
                    record_id: ID.to_owned(),
                    files: 1,
                    first_seq: 0,
                    last_seq: 0,
                },
                RunFound {
                    run: 2,
                    record_id: OTHER_ID.to_owned(),
                    files: 3,
                    first_seq: 0,
                    last_seq: 2,
                },
            ]
        );
        let text = e.to_string();
        assert!(text.contains(&format!("run 2 record {OTHER_ID}: 3 files, seq 0 to 2")));

        assert!(matches!(
            select(only, Some(3)),
            Err(SelectFailure::NoSuchRun { run: 3, .. })
        ));
        let Err(SelectFailure::AmbiguousRun { record_ids, .. }) = select(only, Some(2)) else {
            panic!()
        };
        assert_eq!(record_ids, [ID, OTHER_ID]);
        assert_eq!(select(only, Some(1)).unwrap().selection.names().len(), 2);

        let file = d.join(series_name(1, ID, 0));
        assert!(matches!(
            select(&[file.clone(), d.clone()], None),
            Err(SelectFailure::DirectoryAmongSeveral(_))
        ));
        assert!(matches!(
            select(std::slice::from_ref(&file), Some(1)),
            Err(SelectFailure::RunWithFiles)
        ));
        assert!(matches!(
            select(&[file.clone(), d.join(series_name(2, ID, 0))], None),
            Err(SelectFailure::Names(SelectError::TwoRuns { .. }))
        ));
        assert!(matches!(
            select(&[file.clone(), d.join("other.flog")], None),
            Err(SelectFailure::Names(SelectError::NotSeries { .. }))
        ));
        assert!(matches!(
            select(&[file.clone(), file.clone()], None),
            Err(SelectFailure::Names(SelectError::Twice { .. }))
        ));
        assert!(matches!(
            select(&[file, d.join("absent/..")], None),
            Err(SelectFailure::NoFileName(_))
        ));
    }

    #[test]
    fn only_a_listing_that_failed_is_the_filesystem_s_failure() {
        let listing = SelectFailure::List {
            dir: PathBuf::from("d"),
            error: io::Error::from(io::ErrorKind::PermissionDenied),
        };
        assert!(listing.is_io());
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().to_owned();
        let only = std::slice::from_ref(&d);
        assert!(!select(&[], None).unwrap_err().is_io());
        assert!(!select(only, None).unwrap_err().is_io());
        write_run(&d, 1, ID, 1);
        assert!(!select(only, Some(3)).unwrap_err().is_io());
    }

    #[test]
    fn a_directory_s_recording_is_summarised_as_one() {
        let dir = tempfile::tempdir().unwrap();
        write_run(dir.path(), 1, ID, 3);
        let selected = select(&[dir.path().to_owned()], None).unwrap();
        let s = summarize_recording(&selected).unwrap();
        assert_eq!(s.record_id.as_deref(), Some(ID));
        assert_eq!(s.figures.frames_recorded, 6 * 160);
        assert_eq!(s.figures.frames_delivered, 6 * 160);
        let closed: Vec<_> = s.files.iter().map(|f| f.closed).collect();
        assert_eq!(closed, ["rolled", "rolled", "ended"]);
        assert_eq!(s.tail.end, "ended");
        assert_eq!(s.missing.prefix, None);
    }

    #[test]
    fn the_first_frame_is_the_first_surviving_file_s() {
        let dir = tempfile::tempdir().unwrap();
        write_run(dir.path(), 1, ID, 3);
        let whole = select(&[dir.path().to_owned()], None).unwrap();
        assert_eq!(first_frame(&whole).unwrap(), Some(0));
        fs::remove_file(dir.path().join(series_name(1, ID, 0))).unwrap();
        let rest = select(&[dir.path().to_owned()], None).unwrap();
        assert_eq!(first_frame(&rest).unwrap(), Some(2 * 160));
    }

    #[test]
    fn a_recording_that_states_no_index_has_no_first_frame() {
        let dir = tempfile::tempdir().unwrap();
        let rec = recording(ID);
        let w = rec
            .open(Vec::new(), 1_000_000, HostMicros(5_000_000))
            .unwrap();
        fs::write(dir.path().join(series_name(1, ID, 0)), w.get_ref()).unwrap();
        let selected = select(&[dir.path().to_owned()], None).unwrap();
        assert_eq!(first_frame(&selected).unwrap(), None);
    }

    #[test]
    fn a_file_gone_after_the_listing_is_an_error_naming_it() {
        let dir = tempfile::tempdir().unwrap();
        write_run(dir.path(), 1, ID, 3);
        let selected = select(&[dir.path().to_owned()], None).unwrap();
        fs::remove_file(&selected.files[1]).unwrap();
        let e = summarize_recording(&selected).unwrap_err();
        assert!(
            matches!(&e, SummaryError::Series(SeriesReadError::Open { name, .. })
                if *name == series_name(1, ID, 1)),
            "{e}"
        );
    }
}
