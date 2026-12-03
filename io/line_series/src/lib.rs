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
//! [`select`] finds one run's files and [`lines`] reads them back, line by
//! line, in order.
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

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use frame_log::capture_stream::SeriesName;

#[cfg(test)]
mod tests;

const EXTENSION: &str = ".jsonl";

/// The name of one file of a series:
/// `<run>-<record_id>-<seq>.<kind>.jsonl`, where `<run>-<record_id>-<seq>` is
/// a recording's file name's stem, `frame_log`'s [`SeriesName::stem`], and
/// `kind` a label of lowercase letters and underscores. Within one kind,
/// names sort as bytes by `run`, then `record_id`, then `seq`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    stem: SeriesName,
    kind: String,
}

/// Why a name's parts cannot make a series name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("a kind of {0:?} is not one or more lowercase letters and underscores")]
    Kind(String),
    #[error("a record id of {0:?} is not 32 lowercase hex digits")]
    RecordId(String),
}

impl Name {
    /// The first file, `seq` 0, of run `run` of the series `kind` that
    /// refers to the recording `record_id`.
    pub fn first(kind: &str, run: u32, record_id: &str) -> Result<Name, NameError> {
        if !is_kind(kind) {
            return Err(NameError::Kind(kind.to_owned()));
        }
        if !frame_log::is_record_id(record_id) {
            return Err(NameError::RecordId(record_id.to_owned()));
        }
        Ok(Name {
            stem: SeriesName {
                run,
                record_id: record_id.to_owned(),
                seq: 0,
            },
            kind: kind.to_owned(),
        })
    }

    /// The name `name` states, when the whole of it is a series name.
    pub fn parse(name: &str) -> Option<Name> {
        let (stem, rest) = name.split_once('.')?;
        let kind = rest.strip_suffix(EXTENSION)?;
        if !is_kind(kind) {
            return None;
        }
        Some(Name {
            stem: SeriesName::parse_stem(stem)?,
            kind: kind.to_owned(),
        })
    }

    pub fn run(&self) -> u32 {
        self.stem.run
    }

    pub fn record_id(&self) -> &str {
        &self.stem.record_id
    }

    pub fn seq(&self) -> u32 {
        self.stem.seq
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The name of the file after this one in its run; `None` past the last
    /// `seq`.
    pub fn next(&self) -> Option<Name> {
        Some(Name {
            stem: self.stem.next()?,
            kind: self.kind.clone(),
        })
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}{EXTENSION}", self.stem.stem(), self.kind)
    }
}

fn is_kind(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_lowercase() || c == b'_')
}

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
        let listed = list(dir, &first.kind).map_err(SeriesError::Io)?;
        if let Some(highest) = listed
            .iter()
            .map(|l| l.name.run())
            .max()
            .filter(|&highest| highest >= first.run())
        {
            return Err(SeriesError::NotAfter {
                kind: first.kind.clone(),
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
            list(&self.dir, &self.name.kind)?,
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

/// The regular files of `kind` in `dir`, in byte order of their names.
fn list(dir: &Path, kind: &str) -> io::Result<Vec<Listed>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| at(dir, "listing", e))? {
        let entry = entry.map_err(|e| at(dir, "listing", e))?;
        let Some(name) = entry.file_name().to_str().and_then(Name::parse) else {
            continue;
        };
        if name.kind != kind {
            continue;
        }
        let path = entry.path();
        let meta = entry.metadata().map_err(|e| at(&path, "reading", e))?;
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

/// One run's files of a series, in `seq` order from 0 with none missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selected {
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
    #[error("the run's first file present is {seq}; file 0 is missing")]
    MissingFirst { seq: u32 },
    #[error("files {after} and {before} are present and none between them")]
    MissingBetween { after: u32, before: u32 },
}

/// The files of run `run` of the series `kind` that refers to the recording
/// `record_id` in `dir`, in `seq` order. A run whose first file present is
/// not `seq` 0, and one missing a file between two present, are refused:
/// what was pruned or lost is not passed over in silence.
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
    if first.name.seq() != 0 {
        return Err(SelectError::MissingFirst {
            seq: first.name.seq(),
        });
    }
    for pair in found.windows(2) {
        let (after, before) = (pair[0].name.seq(), pair[1].name.seq());
        if before != after + 1 {
            return Err(SelectError::MissingBetween { after, before });
        }
    }
    Ok(Selected {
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
                    line.pop();
                    return match String::from_utf8(line) {
                        Ok(line) => Some(Ok(line)),
                        Err(_) => self.fail(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("{} holds a line that is not UTF-8", path.display()),
                        )),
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
