//! Event lines as a series of files under a byte budget, and the series read
//! back in order.
//!
//! A series is the files of one `kind` in a directory, named
//! `<run>-<record_id>-<seq>.<kind>.jsonl` ([`Name`]). [`LineSeries`] writes
//! one run's files. At each flush it writes what it was given since the last
//! one to the current file whole; where that would take a file that holds
//! anything past the file size, it first closes the file, deletes the oldest
//! files of its kind until the closed files and a whole file more fit the
//! budget, and starts the next. Wrapped in `event_lines::Lines`, which writes
//! a whole line and then flushes, it rolls only between lines, so no line is
//! split across two files.
//!
//! A file then holds at most the file size, or one line longer than that
//! alone, and the files of one kind total at most the budget plus the length
//! of the last line written. A file just closed that holds no more than the
//! file size is never deleted at the roll that closes it, since the budget
//! is at least twice the file size; one that holds a single line longer than
//! the budget less the file size is.
//!
//! Deletion goes by name order, so a lower `run` is taken to be older. A run
//! is opened only above every run of its kind already in the directory: a
//! run opened below a later one would have its own files deleted first.
//!
//! [`select`] finds one run's files, from the first still present, and
//! [`lines`] reads them back, line by line, in order.
//!
//! [`newest`] and [`find`] name the run a directory holds, and [`Follow`]
//! reads a series that is still being written: a reader beside the one
//! writer, which takes no lock and never waits. Waiting between polls is its
//! caller's.
//!
//! Files of another kind, and every file whose name is not a series name (a
//! recording's `.flog` files among them), are neither counted nor deleted,
//! so a line series can share a directory with a recording. There is no lock
//! on the directory, no thread and no fsync: one writer per directory and
//! kind is the caller's to keep. Two writers of one kind in one directory
//! write different files, since their names differ, but each deletes the
//! other's.
//!
//! **Clocks:** a line series is on no clock. `run` orders runs in one
//! directory and is no time; what the lines say of clocks is theirs.
//! [`Follow::poll`] reads no clock.

use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::mem;
use std::path::{Path, PathBuf};

pub use frame_log::capture_stream::NameError;
use frame_log::capture_stream::{Extension, KindName};

#[cfg(test)]
mod follow_tests;
#[cfg(test)]
mod tests;

/// The extension of a line series' files, `.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Jsonl;

impl Extension for Jsonl {
    const EXTENSION: &'static str = ".jsonl";
}

/// The name of one file of a series:
/// `<run>-<record_id>-<seq>.<kind>.jsonl`, `frame_log`'s [`KindName`] under
/// the extension [`Jsonl`].
pub type Name = KindName<Jsonl>;

/// The file size and the budget of a series, both in bytes. Neither has a
/// default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    file_bytes: u64,
    budget_bytes: u64,
}

/// Why a file size and a budget cannot make a series.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LimitsError {
    #[error("a file size of 0 bytes holds no line (budget {budget_bytes} bytes)")]
    FileEmpty { budget_bytes: u64 },
    #[error(
        "a budget of {budget_bytes} bytes is less than {}, twice the file size of {file_bytes} \
         bytes: it must hold the file being written and one more",
        u128::from(*file_bytes) * 2
    )]
    BudgetTooSmall { file_bytes: u64, budget_bytes: u64 },
}

impl Limits {
    /// The limits of a series whose files hold at most `file_bytes` each, or
    /// one line longer than that alone, and whose files of one kind together
    /// hold at most `budget_bytes` and the last line written. A file size of
    /// zero, and a budget under twice the file size, are refused.
    pub fn new(file_bytes: u64, budget_bytes: u64) -> Result<Limits, LimitsError> {
        if file_bytes == 0 {
            return Err(LimitsError::FileEmpty { budget_bytes });
        }
        if file_bytes
            .checked_mul(2)
            .is_none_or(|twice| budget_bytes < twice)
        {
            return Err(LimitsError::BudgetTooSmall {
                file_bytes,
                budget_bytes,
            });
        }
        Ok(Limits {
            file_bytes,
            budget_bytes,
        })
    }

    pub fn file_bytes(&self) -> u64 {
        self.file_bytes
    }

    pub fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }
}

/// Why a series could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum SeriesError {
    #[error("{name} is file {seq} of its run; a series opens at file 0")]
    NotFirst { name: String, seq: u32 },
    #[error("{} already exists; a series does not write over a file", .0.display())]
    Exists(PathBuf),
    #[error(
        "run {run} of kind {kind} is not above run {highest}, already in the directory; the \
         oldest files are deleted first by run, so a run opens above every run of its kind"
    )]
    NotAfter {
        kind: String,
        run: u32,
        highest: u32,
    },
    #[error("{}", .0)]
    Io(io::Error),
}

/// One run of a series being written. It implements [`Write`]: `write`
/// holds what it is given, and `flush` writes all that is held to a file
/// whole, first rolling to the next file when it would take a file that
/// holds anything past `file_bytes` (see the crate documentation). What is
/// held when the series is dropped without a flush is not written.
///
/// A failed write, roll, deletion or creation is an error from `flush`, and
/// every later call fails too: a series that failed writes nothing more.
pub struct LineSeries {
    dir: PathBuf,
    limits: Limits,
    name: Name,
    file: Option<File>,
    /// What was written since the last flush, in no file yet.
    held: Vec<u8>,
    /// Bytes in the current file.
    bytes: u64,
    broken: bool,
    pruned: Box<Pruned>,
}

/// What a series tells of each file it deletes: its name and length.
type Pruned = dyn FnMut(&Name, u64) + Send;

impl fmt::Debug for LineSeries {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LineSeries")
            .field("dir", &self.dir)
            .field("limits", &self.limits)
            .field("name", &self.name)
            .field("file", &self.file)
            .field("held", &self.held.len())
            .field("bytes", &self.bytes)
            .field("broken", &self.broken)
            .finish_non_exhaustive()
    }
}

impl LineSeries {
    /// Open run `first.run()` of the series `first.kind()` in `dir`: list the
    /// directory, delete the oldest files of the kind until they and a whole
    /// file more fit the budget, and create `first`. A `first` that is not
    /// `seq` 0, one whose file exists already, and one whose run is not
    /// above every run of its kind in `dir` are refused before anything is
    /// deleted.
    ///
    /// `pruned` is called once for each file of the kind the series deletes,
    /// here and at each roll, with its name and its length in bytes as listed:
    /// after it is deleted, or when it is found already gone as it comes to
    /// be. It is called on the thread that opens or flushes the series, and
    /// for no file of another kind.
    pub fn open(
        dir: &Path,
        first: Name,
        limits: Limits,
        mut pruned: impl FnMut(&Name, u64) + Send + 'static,
    ) -> Result<LineSeries, SeriesError> {
        if first.seq() != 0 {
            return Err(SeriesError::NotFirst {
                name: first.to_string(),
                seq: first.seq(),
            });
        }
        let path = dir.join(first.to_string());
        match fs::symlink_metadata(&path) {
            Ok(_) => return Err(SeriesError::Exists(path)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(SeriesError::Io(at(&path, "reading", e))),
        }
        let listed = list(dir, first.kind()).map_err(SeriesError::Io)?;
        if let Some(highest) = listed
            .iter()
            .map(|l| l.name.run())
            .max()
            .filter(|&highest| highest >= first.run())
        {
            return Err(SeriesError::NotAfter {
                kind: first.kind().to_owned(),
                run: first.run(),
                highest,
            });
        }
        prune(listed, limits, &mut pruned).map_err(SeriesError::Io)?;
        let file = create(&path).map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => SeriesError::Exists(path.clone()),
            _ => SeriesError::Io(e),
        })?;
        Ok(LineSeries {
            dir: dir.to_owned(),
            limits,
            name: first,
            file: Some(file),
            held: Vec::new(),
            bytes: 0,
            broken: false,
            pruned: Box::new(pruned),
        })
    }

    /// The name of the file being written.
    pub fn current(&self) -> &Name {
        &self.name
    }

    fn live(&self) -> io::Result<()> {
        if self.broken || self.file.is_none() {
            return Err(io::Error::other(format!(
                "the line series {} failed earlier and writes nothing more",
                self.dir.join(self.name.to_string()).display()
            )));
        }
        Ok(())
    }

    /// Write what is held to the current file, rolling first when it would
    /// take a file that holds anything past the file size.
    fn land(&mut self) -> io::Result<()> {
        if self.held.is_empty() {
            return Ok(());
        }
        let len = self.held.len() as u64;
        if self.bytes > 0 && self.bytes.saturating_add(len) > self.limits.file_bytes {
            self.roll()?;
        }
        let path = self.dir.join(self.name.to_string());
        let file = self.file.as_mut().expect("a live series has a file");
        file.write_all(&self.held)
            .map_err(|e| at(&path, "writing", e))?;
        self.bytes += len;
        self.held.clear();
        Ok(())
    }

    fn roll(&mut self) -> io::Result<()> {
        let next = self.name.next().ok_or_else(|| {
            io::Error::other(format!("{} is the last file a run can have", self.name))
        })?;
        drop(self.file.take());
        prune(
            list(&self.dir, self.name.kind())?,
            self.limits,
            &mut self.pruned,
        )?;
        let file = create(&self.dir.join(next.to_string()))?;
        self.file = Some(file);
        self.name = next;
        self.bytes = 0;
        Ok(())
    }
}

impl Write for LineSeries {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.live()?;
        self.held.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.live()?;
        let landed = self.land();
        if landed.is_err() {
            self.broken = true;
        }
        landed
    }
}

fn at(path: &Path, doing: &str, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{doing} {}: {e}", path.display()))
}

/// `line`, read from `path` and ending in its newline, without the newline;
/// a line that is not UTF-8 is an error naming the path.
fn whole_line(mut line: Vec<u8>, path: &Path) -> io::Result<String> {
    line.pop();
    String::from_utf8(line).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} holds a line that is not UTF-8", path.display()),
        )
    })
}

fn create(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| at(path, "creating", e))
}

/// One file of a series as a listing finds it.
struct Listed {
    name: Name,
    path: PathBuf,
    bytes: u64,
}

/// The regular files of `kind` in `dir`, in byte order of their names. A
/// file found gone between the directory's read and its own is left out.
fn list(dir: &Path, kind: &str) -> io::Result<Vec<Listed>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| at(dir, "listing", e))? {
        let entry = entry.map_err(|e| at(dir, "listing", e))?;
        let Some(name) = entry.file_name().to_str().and_then(Name::parse) else {
            continue;
        };
        if name.kind() != kind {
            continue;
        }
        let path = entry.path();
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(at(&path, "reading", e)),
        };
        if !meta.is_file() {
            continue;
        }
        found.push(Listed {
            name,
            path,
            bytes: meta.len(),
        });
    }
    found.sort_by_cached_key(|l| l.name.to_string());
    Ok(found)
}

/// Delete the oldest of the `listed` files of one kind, in the order given,
/// while they and a whole file more exceed the budget, each deletion handed
/// to `pruned`. A file gone before it is deleted counts as deleted.
fn prune(
    listed: Vec<Listed>,
    limits: Limits,
    pruned: &mut dyn FnMut(&Name, u64),
) -> io::Result<()> {
    let mut total: u128 =
        listed.iter().map(|l| u128::from(l.bytes)).sum::<u128>() + u128::from(limits.file_bytes);
    for l in &listed {
        if total <= u128::from(limits.budget_bytes) {
            break;
        }
        match fs::remove_file(&l.path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(at(&l.path, "deleting", e)),
        }
        pruned(&l.name, l.bytes);
        total -= u128::from(l.bytes);
    }
    Ok(())
}

/// One run's files of a series, in `seq` order from `first_seq` with none
/// missing between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selected {
    /// The `seq` of the first file present: 0 where the run's first file is
    /// there, later where the budget or anything else took the run's oldest.
    pub first_seq: u32,
    pub files: Vec<PathBuf>,
}

/// Why a run's files could not be selected.
#[derive(Debug, thiserror::Error)]
pub enum SelectError {
    #[error("{0}")]
    Name(NameError),
    #[error("{0}")]
    Io(io::Error),
    #[error("no file of run {run} of {record_id} of kind {kind} is in the directory")]
    NoFiles {
        kind: String,
        run: u32,
        record_id: String,
    },
    #[error("files {after} and {before} are present and none between them")]
    MissingBetween { after: u32, before: u32 },
}

/// The files of run `run` of the series `kind` that refers to the recording
/// `record_id` in `dir`, in `seq` order from the first present. A run missing
/// a file between two present is refused: what was lost there is not passed
/// over in silence. A run whose first files are gone is not refused, and
/// [`Selected::first_seq`] says where it starts; a reader that needs the
/// whole run checks that it is 0.
pub fn select(dir: &Path, kind: &str, run: u32, record_id: &str) -> Result<Selected, SelectError> {
    Name::first(kind, run, record_id).map_err(SelectError::Name)?;
    let mut found: Vec<Listed> = list(dir, kind)
        .map_err(SelectError::Io)?
        .into_iter()
        .filter(|l| l.name.run() == run && l.name.record_id() == record_id)
        .collect();
    found.sort_by_key(|l| l.name.seq());
    let Some(first) = found.first() else {
        return Err(SelectError::NoFiles {
            kind: kind.to_owned(),
            run,
            record_id: record_id.to_owned(),
        });
    };
    let first_seq = first.name.seq();
    for pair in found.windows(2) {
        let (after, before) = (pair[0].name.seq(), pair[1].name.seq());
        if before != after + 1 {
            return Err(SelectError::MissingBetween { after, before });
        }
    }
    Ok(Selected {
        first_seq,
        files: found.into_iter().map(|l| l.path).collect(),
    })
}

/// Every line of the selected files, in order, without its newline. A last
/// line of the last file with no newline after it is a torn tail, a line
/// being written or cut off, and is not yielded. A line with no newline at
/// the end of any other file, a line that is not UTF-8, and a file that
/// cannot be opened or read are an error, after which nothing more is
/// yielded.
pub fn lines(selected: &Selected) -> SeriesLines {
    SeriesLines {
        files: selected.files.clone(),
        next_file: 0,
        reading: None,
        done: false,
    }
}

/// The lines of a selection, as [`lines`] yields them.
#[derive(Debug)]
pub struct SeriesLines {
    files: Vec<PathBuf>,
    next_file: usize,
    reading: Option<(PathBuf, BufReader<File>)>,
    done: bool,
}

impl SeriesLines {
    fn fail(&mut self, e: io::Error) -> Option<io::Result<String>> {
        self.done = true;
        Some(Err(e))
    }
}

impl Iterator for SeriesLines {
    type Item = io::Result<String>;

    fn next(&mut self) -> Option<io::Result<String>> {
        loop {
            if self.done {
                return None;
            }
            let Some((path, reader)) = self.reading.as_mut() else {
                let Some(path) = self.files.get(self.next_file).cloned() else {
                    self.done = true;
                    return None;
                };
                self.next_file += 1;
                match File::open(&path) {
                    Ok(file) => self.reading = Some((path, BufReader::new(file))),
                    Err(e) => return self.fail(at(&path, "opening", e)),
                }
                continue;
            };
            let mut line = Vec::new();
            let read = reader.read_until(b'\n', &mut line);
            let path = path.clone();
            match read {
                Err(e) => return self.fail(at(&path, "reading", e)),
                Ok(0) => {
                    self.reading = None;
                }
                Ok(_) if line.last() == Some(&b'\n') => {
                    return match whole_line(line, &path) {
                        Ok(line) => Some(Ok(line)),
                        Err(e) => self.fail(e),
                    };
                }
                Ok(_) if self.next_file == self.files.len() => {
                    self.done = true;
                    return None;
                }
                Ok(_) => {
                    return self.fail(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "{} ends in a line with no newline, and a later file follows",
                            path.display()
                        ),
                    ));
                }
            }
        }
    }
}

/// The run of `kind` in `dir` with the highest number, as that number and
/// its record id; `None` where `dir` holds no file of `kind`. Two record ids
/// under that run are an error naming a file of each.
pub fn newest(dir: &Path, kind: &str) -> io::Result<Option<(u32, String)>> {
    let listed = list(dir, kind)?;
    let Some(run) = listed.iter().map(|l| l.name.run()).max() else {
        return Ok(None);
    };
    Ok(record_of(&listed, run)?.map(|record_id| (run, record_id)))
}

/// The record id of run `run`'s files of `kind` in `dir`; `None` where `dir`
/// holds no file of that run. Two record ids under the run are an error
/// naming a file of each.
pub fn find(dir: &Path, kind: &str, run: u32) -> io::Result<Option<String>> {
    record_of(&list(dir, kind)?, run)
}

fn record_of(listed: &[Listed], run: u32) -> io::Result<Option<String>> {
    let of_run =
        run_files(listed, run).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(of_run.first().map(|l| l.name.record_id().to_owned()))
}

/// The files of run `run` among `listed`, in `seq` order, or the error that
/// two record ids share the run.
fn run_files(listed: &[Listed], run: u32) -> Result<Vec<&Listed>, FollowError> {
    let mut of_run: Vec<&Listed> = listed.iter().filter(|l| l.name.run() == run).collect();
    if let Some((first, rest)) = of_run.split_first()
        && let Some(other) = rest
            .iter()
            .find(|l| l.name.record_id() != first.name.record_id())
    {
        return Err(FollowError::TwoRecords {
            run,
            first: first.path.clone(),
            second: other.path.clone(),
        });
    }
    of_run.sort_by_key(|l| l.name.seq());
    Ok(of_run)
}

/// Why a [`Follow`] cannot go on. A later poll may fail again.
#[derive(Debug, thiserror::Error)]
pub enum FollowError {
    /// Listing the directory, or opening or reading a file, failed, or a
    /// line is not UTF-8; the message names the path.
    #[error("{0}")]
    Io(io::Error),
    #[error(
        "{} and {} are files of run {run} under two record ids; a directory holds one \
         writer's runs",
        first.display(),
        second.display()
    )]
    TwoRecords {
        run: u32,
        first: PathBuf,
        second: PathBuf,
    },
}

/// What one [`Follow::poll`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Polled {
    /// The next whole line, without its newline.
    Line(String),
    /// No whole line is there now; also while the directory holds no file
    /// to follow yet.
    Nothing,
    /// The files after `after_seq` and before `first_seq`, the lowest
    /// present above it, are gone. Reading goes on at `first_seq`.
    Skipped { after_seq: u32, first_seq: u32 },
    /// File `seq` ends in a line with no newline and a later file exists: a
    /// writer that died mid-line. The tail is left out and reading goes on.
    Torn { seq: u32 },
    /// Only under [`Follow::newest`]: the run being followed had no more
    /// lines and run `run` has a file. Reading goes on at that run's first
    /// file present.
    NextRun { run: u32, record_id: String },
}

/// A reader of one series that is still being written, beside its one
/// writer. It takes no lock, starts no thread and never waits.
///
/// A follow starts at the first file present of its run. A last line with
/// no newline is not yielded until its newline lands. At the end of a file
/// it lists the directory; where a later file is there, it reads the
/// current file to its end once more before moving, so that a line landed
/// between the read and the listing is not lost. A file it holds open and
/// the writer deletes is read to its end; a file found gone between the
/// listing and its opening is taken as deleted.
#[derive(Debug)]
pub struct Follow {
    dir: PathBuf,
    kind: String,
    /// Whether a higher run is followed once it has a file.
    to_newest: bool,
    /// The run asked for, under [`Follow::run`].
    run: Option<u32>,
    reading: Option<Reading>,
    /// What a move found, told before the next line.
    pending: VecDeque<Polled>,
}

#[derive(Debug)]
struct Reading {
    name: Name,
    path: PathBuf,
    reader: BufReader<File>,
    /// What was read past the last newline.
    partial: Vec<u8>,
}

impl Follow {
    /// Follow the highest run of `kind` in `dir` at the first poll that
    /// finds a file of `kind`, and each higher run once it has a file.
    pub fn newest(dir: &Path, kind: &str) -> Follow {
        Follow::new(dir, kind, true, None)
    }

    /// Follow run `run` of `kind` in `dir`, and no other. A run with no file
    /// yet is no error: [`Follow::poll`] gives [`Polled::Nothing`] until it
    /// has one.
    pub fn run(dir: &Path, kind: &str, run: u32) -> Follow {
        Follow::new(dir, kind, false, Some(run))
    }

    fn new(dir: &Path, kind: &str, to_newest: bool, run: Option<u32>) -> Follow {
        Follow {
            dir: dir.to_owned(),
            kind: kind.to_owned(),
            to_newest,
            run,
            reading: None,
            pending: VecDeque::new(),
        }
    }

    /// The file being read, or `None` before a poll has found one.
    pub fn file(&self) -> Option<&Path> {
        self.reading.as_ref().map(|r| r.path.as_path())
    }

    /// The next thing there is to tell, without waiting for one.
    pub fn poll(&mut self) -> Result<Polled, FollowError> {
        loop {
            if let Some(told) = self.pending.pop_front() {
                return Ok(told);
            }
            if let Some(line) = self.read_line()? {
                return Ok(Polled::Line(line));
            }
            let listed = list(&self.dir, &self.kind).map_err(FollowError::Io)?;
            let Some((name, path)) = self.next_file(&listed)? else {
                return Ok(Polled::Nothing);
            };
            if let Some(line) = self.read_line()? {
                return Ok(Polled::Line(line));
            }
            let file = match File::open(&path) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(FollowError::Io(at(&path, "opening", e))),
            };
            self.move_to(name, path, file);
        }
    }

    /// The next whole line of the file being read, if one is there.
    fn read_line(&mut self) -> Result<Option<String>, FollowError> {
        let Some(r) = self.reading.as_mut() else {
            return Ok(None);
        };
        match r.reader.read_until(b'\n', &mut r.partial) {
            Err(e) => Err(FollowError::Io(at(&r.path, "reading", e))),
            Ok(_) if r.partial.last() == Some(&b'\n') => {
                whole_line(mem::take(&mut r.partial), &r.path)
                    .map(Some)
                    .map_err(FollowError::Io)
            }
            Ok(_) => Ok(None),
        }
    }

    /// The file to read after the current one, or the first to read, as
    /// `listed` shows them.
    fn next_file(&self, listed: &[Listed]) -> Result<Option<(Name, PathBuf)>, FollowError> {
        let found = |l: &&Listed| (l.name.clone(), l.path.clone());
        let Some(reading) = &self.reading else {
            let Some(run) = self
                .run
                .or_else(|| listed.iter().map(|l| l.name.run()).max())
            else {
                return Ok(None);
            };
            return Ok(run_files(listed, run)?.first().map(found));
        };
        let run = reading.name.run();
        let of_run = run_files(listed, run)?;
        if let Some(other) = of_run
            .first()
            .filter(|l| l.name.record_id() != reading.name.record_id())
        {
            return Err(FollowError::TwoRecords {
                run,
                first: reading.path.clone(),
                second: other.path.clone(),
            });
        }
        if let Some(later) = of_run.iter().find(|l| l.name.seq() > reading.name.seq()) {
            return Ok(Some(found(later)));
        }
        if !self.to_newest {
            return Ok(None);
        }
        let Some(higher) = listed
            .iter()
            .map(|l| l.name.run())
            .filter(|&r| r > run)
            .max()
        else {
            return Ok(None);
        };
        Ok(run_files(listed, higher)?.first().map(found))
    }

    /// Read `file`, named `name`, from here on, holding what the move tells.
    fn move_to(&mut self, name: Name, path: PathBuf, file: File) {
        let (run, seq, record_id) = (name.run(), name.seq(), name.record_id().to_owned());
        let next = Reading {
            name,
            path,
            reader: BufReader::new(file),
            partial: Vec::new(),
        };
        let Some(previous) = self.reading.replace(next) else {
            return;
        };
        if !previous.partial.is_empty() {
            self.pending.push_back(Polled::Torn {
                seq: previous.name.seq(),
            });
        }
        if previous.name.run() != run {
            self.pending.push_back(Polled::NextRun { run, record_id });
        } else if previous.name.seq() + 1 != seq {
            self.pending.push_back(Polled::Skipped {
                after_seq: previous.name.seq(),
                first_seq: seq,
            });
        }
    }
}
