//! A destination in memory that can hold its writes, refuse its header or
//! report itself under the floor, a series' directory in memory whose one
//! file is such a destination, records over it or over a real directory, and
//! a real directory that counts the items the recorder's writer has written,
//! and a script that holds the writer at the destination's gate.

use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use alsa_pcm::clock_pair;
use capture_recorder::{Destination, RecordDir, STOP_BOUND, SeriesDir, open_series};
use flex_card::Record;
use frame_log::capture_stream::{Limits, Recording, Truncate};
use frame_log_file::LogFile;

use crate::{Pace, Turn, act, periods};

#[derive(Default)]
struct DestState {
    data: Mutex<Vec<u8>>,
    /// Writes wait while this is true.
    closed: Mutex<bool>,
    opened: Condvar,
    /// Writes waiting at the closed gate now.
    blocked: AtomicU32,
    /// Writes that landed: the header, then one per record.
    writes: AtomicU32,
    /// The first write, the header, is refused.
    refuse_header: AtomicBool,
    free: AtomicU64,
    syncs: AtomicU32,
}

/// A destination in memory; its clones share it.
#[derive(Clone)]
pub struct MemDest(Arc<DestState>);

impl Default for MemDest {
    fn default() -> Self {
        Self::new()
    }
}

impl MemDest {
    pub fn new() -> Self {
        let state = DestState::default();
        state.free.store(u64::MAX, Ordering::SeqCst);
        MemDest(Arc::new(state))
    }

    /// Writes from now on wait until [`Self::open`].
    pub fn close(&self) {
        *self.0.closed.lock().unwrap() = true;
    }

    pub fn open(&self) {
        *self.0.closed.lock().unwrap() = false;
        self.0.opened.notify_all();
    }

    /// Wait until a write is held at the closed gate.
    pub fn until_blocked(&self) {
        while self.0.blocked.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Wait until `n` writes have landed.
    pub fn until_writes(&self, n: u32) {
        while self.0.writes.load(Ordering::SeqCst) < n {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Wait until `n` syncs have been asked for.
    pub fn until_syncs(&self, n: u32) {
        while self.0.syncs.load(Ordering::SeqCst) < n {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn refuse_header(&self) {
        self.0.refuse_header.store(true, Ordering::SeqCst);
    }

    pub fn set_free(&self, bytes: u64) {
        self.0.free.store(bytes, Ordering::SeqCst);
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.0.data.lock().unwrap().clone()
    }
}

/// Close the destination and deliver one period, then wait until the writer
/// is holding that block at the gate. The queue's two seconds (100 periods at
/// these parameters) then fill from the next period on, so the first dropped
/// block is period 101, at frame 2020.
pub fn held_writer(dest: &MemDest) -> impl Iterator<Item = Turn> + use<> {
    let (close, held) = (dest.clone(), dest.clone());
    [act(move || close.close())]
        .into_iter()
        .chain(periods(1))
        .chain([act(move || held.until_blocked())])
}

impl Write for MemDest {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut closed = self.0.closed.lock().unwrap();
        while *closed {
            self.0.blocked.fetch_add(1, Ordering::SeqCst);
            closed = self.0.opened.wait(closed).unwrap();
            self.0.blocked.fetch_sub(1, Ordering::SeqCst);
        }
        drop(closed);
        if self.0.refuse_header.load(Ordering::SeqCst) && self.0.writes.load(Ordering::SeqCst) == 0
        {
            return Err(io::Error::other("scripted: no space left on device"));
        }
        self.0.data.lock().unwrap().extend_from_slice(buf);
        self.0.writes.fetch_add(1, Ordering::SeqCst);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Truncate for MemDest {
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.0.data.lock().unwrap().truncate(len as usize);
        Ok(())
    }
}

impl Destination for MemDest {
    fn free_bytes(&self) -> io::Result<u64> {
        Ok(self.0.free.load(Ordering::SeqCst))
    }

    fn sync(&self) -> io::Result<()> {
        self.0.syncs.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// How the lines name the directory of [`MemDir`].
pub const MEM_DIR: &str = "mem:/scripted";

/// A series' directory in memory that lists nothing and whose one file is the
/// destination it was given: under [`unreached`] limits its series never
/// rolls or deletes.
pub struct MemDir(Option<MemDest>);

impl fmt::Display for MemDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(MEM_DIR)
    }
}

impl SeriesDir for MemDir {
    type File = MemDest;

    fn list(&self) -> io::Result<Vec<(String, Option<u64>)>> {
        Ok(Vec::new())
    }

    fn create(&mut self, _name: &str) -> io::Result<MemDest> {
        self.0
            .take()
            .ok_or_else(|| io::Error::other("scripted: the series' one file is taken"))
    }

    fn remove(&mut self, _name: &str) -> io::Result<()> {
        Err(io::Error::other("scripted: nothing to remove"))
    }
}

/// Limits no test reaches.
pub fn unreached() -> Limits {
    Limits::new(1 << 40, 1 << 41).expect("limits a series takes")
}

/// A record of `recording` whose series' one file is `dest`, ended within
/// `stop_bound`.
pub fn mem_record(dest: &MemDest, recording: Recording, stop_bound: Duration) -> Record<MemDir> {
    let series = open_series(
        MemDir(Some(dest.clone())),
        unreached(),
        recording,
        clock_pair,
        &mut |e| panic!("an empty directory has nothing to delete: {e:?}"),
    )
    .expect("an empty directory takes a series");
    Record { series, stop_bound }
}

/// A directory on a file system whose files count in a [`Pace`] the items the
/// recorder's writer has written to them, the files created and open, and
/// the bytes written to the newest. A frame writer writes a file's header
/// and prelude and flushes once, then writes each item, block or event,
/// whole and flushes once (held by `frame_log`'s
/// `the_header_and_prelude_are_one_write_and_each_item_another`), so every
/// flush of a file after its first is one item written.
pub struct CountedDir {
    dir: RecordDir,
    pace: Pace,
}

impl CountedDir {
    /// The directory at `dir`, counting in `pace`.
    pub fn open(dir: &Path, pace: &Pace) -> CountedDir {
        CountedDir {
            dir: RecordDir::open(dir).expect("a directory that takes a recording"),
            pace: pace.clone(),
        }
    }
}

impl fmt::Display for CountedDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.dir, f)
    }
}

impl SeriesDir for CountedDir {
    type File = CountedFile;

    fn list(&self) -> io::Result<Vec<(String, Option<u64>)>> {
        self.dir.list()
    }

    fn create(&mut self, name: &str) -> io::Result<CountedFile> {
        let file = self.dir.create(name)?;
        self.pace.change(|s| {
            s.creates += 1;
            s.files_open += 1;
            s.newest_bytes = 0;
        });
        Ok(CountedFile {
            file,
            pace: self.pace.clone(),
            headed: false,
        })
    }

    fn remove(&mut self, name: &str) -> io::Result<()> {
        self.dir.remove(name)
    }
}

/// A file of a [`CountedDir`].
pub struct CountedFile {
    file: LogFile,
    pace: Pace,
    /// The first flush, the header and prelude's, has been made.
    headed: bool,
}

impl Write for CountedFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.file.write(buf)?;
        self.pace.change(|s| s.newest_bytes += n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()?;
        if self.headed {
            self.pace.change(|s| s.written += 1);
        }
        self.headed = true;
        Ok(())
    }
}

impl Drop for CountedFile {
    fn drop(&mut self) {
        self.pace.change(|s| {
            s.files_open -= 1;
            s.writer_ended |= s.files_open == 0;
        });
    }
}

impl Truncate for CountedFile {
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.file.truncate(len)
    }
}

impl Destination for CountedFile {
    fn free_bytes(&self) -> io::Result<u64> {
        self.file.free_bytes()
    }

    fn sync(&self) -> io::Result<()> {
        self.file.sync()
    }
}

/// [`dir_record`], in a [`CountedDir`] whose writes `pace` counts.
pub fn counted_dir_record(
    dir: &Path,
    recording: Recording,
    pace: &Pace,
) -> (Record<CountedDir>, PathBuf) {
    record_in(CountedDir::open(dir, pace), dir, recording)
}

/// A record of `recording` in a series opened in the directory `dir`, and
/// the path of its first file.
pub fn dir_record(dir: &Path, recording: Recording) -> (Record<RecordDir>, PathBuf) {
    let opened = RecordDir::open(dir).expect("a directory that takes a recording");
    record_in(opened, dir, recording)
}

/// A record of `recording` in a series opened in `series_dir`, the directory
/// at `dir`, and the path of its first file.
fn record_in<S: SeriesDir>(
    series_dir: S,
    dir: &Path,
    recording: Recording,
) -> (Record<S>, PathBuf) {
    let series = open_series(series_dir, unreached(), recording, clock_pair, &mut |e| {
        panic!("an empty directory has nothing to delete: {e:?}")
    })
    .expect("an empty directory takes a series");
    let first = dir.join(series.first_file());
    let record = Record {
        series,
        stop_bound: STOP_BOUND,
    };
    (record, first)
}
