//! A capture's series in a temporary directory: the scripted stream recorded
//! into it, the script pacing itself on the directory's writes so that no
//! block is dropped, the directory's total read at every step, and a
//! deletion or a create refused when the test says.

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use audio_input::ChannelLevel;
use block_relay::Consumer;
use capture_lines::CaptureLines;
use capture_recorder::{STOP_BOUND, SeriesDir};
use event_lines::Lines;
use flex_card::{Announce, Front, Stream, open_record};
use frame_log::capture_stream::{Limits, SeriesName};
use recorded_series::parsed;
use serde_json::Value;

use crate::{CountedDir, CountedFile, PROGRAM, Pace, Scripted, Turn, act, late, no_play};

/// What a [`Bench`]'s directory refuses, set by the test.
#[derive(Default)]
pub struct Refusals {
    /// A recording whose deletion is refused.
    pub refuse_remove: Mutex<Option<String>>,
    /// Creates allowed before one is refused.
    pub creates_left: Mutex<Option<u32>>,
}

/// A [`CountedDir`] that refuses a deletion or a create when told to, and
/// marks the refusal in its [`Pace`].
struct Watched {
    dir: CountedDir,
    pace: Pace,
    refusals: Arc<Refusals>,
}

impl fmt::Display for Watched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.dir.fmt(f)
    }
}

impl SeriesDir for Watched {
    type File = CountedFile;

    fn list(&self) -> io::Result<Vec<(String, Option<u64>)>> {
        self.dir.list()
    }

    fn create(&mut self, name: &str) -> io::Result<CountedFile> {
        if let Some(left) = self.refusals.creates_left.lock().unwrap().as_mut() {
            if *left == 0 {
                self.pace.change(|s| s.refused = true);
                return Err(io::Error::other("scripted: no room for a new file"));
            }
            *left -= 1;
        }
        self.dir.create(name)
    }

    fn remove(&mut self, name: &str) -> io::Result<()> {
        if self.refusals.refuse_remove.lock().unwrap().as_deref() == Some(name) {
            self.pace.change(|s| s.refused = true);
            return Err(io::Error::other("scripted: the file is busy"));
        }
        self.dir.remove(name)
    }
}

/// The series' recordings in `dir`, by name in byte order, with their
/// lengths: the regular files whose names parse.
pub fn recordings(dir: &Path) -> Vec<(String, u64)> {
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
pub struct Bench {
    tmp: tempfile::TempDir,
    /// What the directory's writer has done, and whether it refused.
    pub pace: Pace,
    /// What the directory refuses.
    pub refusals: Arc<Refusals>,
    /// The largest total of the recordings a step read.
    pub peak: Arc<AtomicU64>,
    /// The limits the series is opened under.
    pub limits: Limits,
}

impl Bench {
    /// A bench whose series is opened under `limits`.
    pub fn with_limits(limits: Limits) -> Self {
        Bench {
            tmp: tempfile::tempdir().unwrap(),
            pace: Pace::default(),
            refusals: Arc::default(),
            peak: Arc::default(),
            limits,
        }
    }

    pub fn path(&self) -> &Path {
        self.tmp.path()
    }

    fn watched(&self) -> Watched {
        Watched {
            dir: CountedDir::open(self.path(), &self.pace),
            pace: self.pace.clone(),
            refusals: self.refusals.clone(),
        }
    }

    /// `n` periods, each followed by a step that waits until the writer has
    /// written every block delivered and made any roll it owes, unless the
    /// directory refused something or the writer has ended, and reads the
    /// directory's total; then a timed-out wait, so a stop set by the step is
    /// read before another block is delivered. With `stop_after_roll`, the
    /// step after the first roll sets `stop`.
    pub fn paced(
        &self,
        n: u64,
        stop: &'static AtomicBool,
        stop_after_roll: bool,
    ) -> impl Iterator<Item = Turn> + use<> {
        self.paced_from(0, n, stop, stop_after_roll)
    }

    /// [`Self::paced`], for the `n` blocks that follow `before` blocks
    /// already delivered.
    pub fn paced_from(
        &self,
        before: u64,
        n: u64,
        stop: &'static AtomicBool,
        stop_after_roll: bool,
    ) -> impl Iterator<Item = Turn> + use<> {
        let (pace, peak, dir) = (self.pace.clone(), self.peak.clone(), self.path().to_owned());
        let limits = self.limits;
        (before + 1..=before + n).flat_map(move |delivered| {
            let (pace, peak, dir) = (pace.clone(), peak.clone(), dir.clone());
            [
                late(0),
                act(move || {
                    pace.wait_until(|s| {
                        s.refused
                            || s.writer_ended
                            || (s.written >= delivered && !limits.closes(s.newest_bytes))
                    });
                    let total = recordings(&dir).iter().map(|(_, len)| len).sum();
                    peak.fetch_max(total, Ordering::SeqCst);
                    if stop_after_roll && pace.read(|s| s.creates) >= 2 {
                        stop.store(true, Ordering::SeqCst);
                    }
                }),
                Turn::TimedOut,
            ]
        })
    }
}

/// The series opened in `bench`'s directory for `stream` and the stream run
/// into it, with `front` behind the capture when given and nothing beside
/// it: the exit status and the lines, those written while opening included.
pub fn record_behind<K: Consumer, A: Announce>(
    stream: &mut Scripted<'_>,
    stop: &AtomicBool,
    bench: &Bench,
    front: Option<Front<K, A>>,
) -> (u8, Vec<Value>) {
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
    let status = match open_record(
        bench.watched(),
        bench.limits,
        stream.recording(),
        STOP_BOUND,
        &mut lines,
    ) {
        Ok(record) => {
            let mut levels = vec![ChannelLevel::default(); stream.spec().roles().len()];
            flex_card::run(
                stream,
                &mut levels,
                stop,
                &mut lines,
                record,
                no_play(),
                front,
            )
            .status()
        }
        Err(_) => flex_card::FAILED,
    };
    (status, parsed(&lines.into_inner()))
}

/// A stop flag for a script's steps, which outlive the test's frame.
pub fn stop_flag() -> &'static AtomicBool {
    Box::leak(Box::new(AtomicBool::new(false)))
}
