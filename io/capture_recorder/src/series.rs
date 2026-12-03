//! A recording written as a series of files in one directory under a byte
//! budget: the directory seam and the real directory, the opening of a series
//! before its stream starts, and the roll from one file to the next.

use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use audio_input::ClockPair;
use frame_log::HostMicros;
use frame_log::capture_stream::{FrameWriter, Limits, Listing, OpenError, Recording, SeriesName};
use frame_log_file::LogFile;

use crate::{Clock, Destination, DestinationError};

/// The directory a series is written in: listed, and files created in and
/// removed from it by name.
///
/// Its `Display` names the directory in the details of the errors a series
/// reports.
pub trait SeriesDir: fmt::Display + Send + 'static {
    type File: Destination;
    /// Every entry's name, with its length when it is a regular file.
    fn list(&self) -> io::Result<Vec<(String, Option<u64>)>>;
    /// Create `name`, which must not exist.
    fn create(&mut self, name: &str) -> io::Result<Self::File>;
    fn remove(&mut self, name: &str) -> io::Result<()>;
}

/// A directory on a file system, held with an exclusive advisory lock for as
/// long as the value lives, so that no two recorders write one directory.
///
/// Every entry is listed, created and removed relative to the directory
/// opened and locked, never by its path again: a link retargeted or the
/// directory renamed after the open does not move the recorder elsewhere.
#[derive(Debug)]
pub struct RecordDir {
    path: PathBuf,
    /// The directory, open, holding the lock.
    dir: File,
}

impl RecordDir {
    /// Refuse, as [`DestinationError::Refused`], a path that is missing (a
    /// dangling link included), that is not a directory, that this process's
    /// effective ids cannot write and search, or that another `RecordDir`
    /// holds; otherwise take the directory's lock.
    pub fn open(path: &Path) -> Result<RecordDir, DestinationError> {
        let refused = |why: String| {
            DestinationError::Refused(format!("{} cannot take a recording: {why}", path.display()))
        };
        let meta = match fs::metadata(path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(refused("no directory is there".to_owned()));
            }
            Err(e) => return Err(refused(e.to_string())),
        };
        if !meta.is_dir() {
            return Err(refused("it is not a directory".to_owned()));
        }
        // The lookup above succeeded on the same bytes, so they hold no NUL.
        let c_path =
            CString::new(path.as_os_str().as_bytes()).map_err(|e| refused(e.to_string()))?;
        // SAFETY: `c_path` is a NUL-terminated path that outlives the call.
        let rc = unsafe {
            libc::faccessat(
                libc::AT_FDCWD,
                c_path.as_ptr(),
                libc::W_OK | libc::X_OK,
                libc::AT_EACCESS,
            )
        };
        if rc != 0 {
            return Err(refused(format!(
                "it cannot be written and searched: {}",
                io::Error::last_os_error()
            )));
        }
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(path)
            .map_err(|e| refused(format!("opening it failed: {e}")))?;
        match dir.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(refused("another recorder holds it".to_owned()));
            }
            Err(TryLockError::Error(e)) => {
                return Err(refused(format!("locking it failed: {e}")));
            }
        }
        Ok(RecordDir {
            path: path.to_owned(),
            dir,
        })
    }

    /// The path the directory was opened by.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// `name` as an entry of a directory: no NUL, no `/`, not empty, `.` or `..`.
fn entry_name(name: &str) -> io::Result<CString> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{name:?} is not the name of an entry"),
        ));
    }
    CString::new(name).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
}

/// An open directory stream, closed on drop.
struct DirStream(*mut libc::DIR);

impl Drop for DirStream {
    fn drop(&mut self) {
        // SAFETY: the stream came from `fdopendir` and is closed only here.
        unsafe { libc::closedir(self.0) };
    }
}

impl fmt::Display for RecordDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.path.display())
    }
}

impl SeriesDir for RecordDir {
    type File = LogFile;

    /// An entry whose name is not UTF-8 is left out: no series name is. An
    /// entry that vanishes between the listing and its lookup is left out.
    /// A link is listed as not a regular file.
    fn list(&self) -> io::Result<Vec<(String, Option<u64>)>> {
        let dirfd = self.dir.as_raw_fd();
        // SAFETY: `dirfd` is open for as long as `self` lives.
        let fd = unsafe { libc::fcntl(dirfd, libc::F_DUPFD_CLOEXEC, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` is a descriptor this call owns; on success the stream
        // owns it.
        let stream = unsafe { libc::fdopendir(fd) };
        if stream.is_null() {
            let e = io::Error::last_os_error();
            // SAFETY: `fd` is still this call's, and closed once.
            unsafe { libc::close(fd) };
            return Err(e);
        }
        let stream = DirStream(stream);
        // The duplicate shares its offset with the locked descriptor, which an
        // earlier listing left at the end.
        // SAFETY: `stream.0` is an open stream.
        unsafe { libc::rewinddir(stream.0) };
        let mut entries = Vec::new();
        loop {
            // SAFETY: errno is this thread's; it is cleared so that the end of
            // the stream can be told from a failure.
            unsafe { *libc::__errno_location() = 0 };
            // SAFETY: `stream.0` is an open stream.
            let entry = unsafe { libc::readdir(stream.0) };
            if entry.is_null() {
                let e = io::Error::last_os_error();
                if e.raw_os_error() == Some(0) {
                    break;
                }
                return Err(e);
            }
            // SAFETY: `d_name` is NUL-terminated and valid until the next
            // `readdir` on the stream.
            let c_name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
            let Ok(name) = c_name.to_str() else {
                continue;
            };
            if name == "." || name == ".." {
                continue;
            }
            let mut stat = MaybeUninit::<libc::stat>::uninit();
            // SAFETY: `c_name` names an entry of `dirfd`, and `stat` is
            // written by the call before it is read.
            let rc = unsafe {
                libc::fstatat(
                    dirfd,
                    c_name.as_ptr(),
                    stat.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            };
            if rc != 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::NotFound {
                    continue;
                }
                return Err(e);
            }
            // SAFETY: `fstatat` succeeded and filled `stat`.
            let stat = unsafe { stat.assume_init() };
            let len = (stat.st_mode & libc::S_IFMT == libc::S_IFREG).then_some(stat.st_size as u64);
            entries.push((name.to_owned(), len));
        }
        Ok(entries)
    }

    /// Created as `File::create_new` creates, and never through a link.
    fn create(&mut self, name: &str) -> io::Result<LogFile> {
        let c_name = entry_name(name)?;
        // SAFETY: `c_name` is NUL-terminated and outlives the call, and the
        // directory's descriptor is open.
        let fd = unsafe {
            libc::openat(
                self.dir.as_raw_fd(),
                c_name.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW,
                0o666 as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` was just opened and nothing else owns it.
        Ok(LogFile(unsafe { File::from_raw_fd(fd) }))
    }

    fn remove(&mut self, name: &str) -> io::Result<()> {
        let c_name = entry_name(name)?;
        // SAFETY: as in `create`.
        if unsafe { libc::unlinkat(self.dir.as_raw_fd(), c_name.as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// What a series did to its directory, stamped by the series' clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeriesEvent {
    /// `closed` was synced and closed at `closed_bytes`, and the recording
    /// carries on in `opened`, whose first index is `at_frame`: in the same
    /// stream and epoch, so indices run on. `at` is this host's pair.
    Rolled {
        closed: String,
        closed_bytes: u64,
        opened: String,
        at_frame: u64,
        at: ClockPair,
    },
    /// `file`, a recording of `bytes`, was deleted to keep the budget, or was
    /// found already gone when it came to be deleted.
    Pruned {
        file: String,
        bytes: u64,
        at: ClockPair,
    },
}

/// Why a series could not be opened. Deletions made before the failure have
/// been reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeriesError {
    /// The directory could not be listed.
    List(String),
    /// The first file could not be created.
    Create(String),
    /// A recording the budget asked to delete could not be deleted.
    Prune(String),
    /// The directory's highest run is the last there is.
    Runs(String),
    /// The recording is one its files' head cannot state; nothing was
    /// listed, deleted or created.
    Recording(String),
}

impl fmt::Display for SeriesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Recording(detail)
            | Self::List(detail)
            | Self::Create(detail)
            | Self::Prune(detail)
            | Self::Runs(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for SeriesError {}

/// Why a roll failed. In every case the writer is still on the file it was
/// on, which holds what it held, and nothing was created that is left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RollError {
    /// The file being closed could not be synced; nothing was deleted or
    /// created.
    Sync(String),
    /// A recording the budget asked to delete could not be deleted; nothing
    /// was created.
    Prune(String),
    /// The next file could not be named, created or given its head.
    Roll(String),
}

impl fmt::Display for RollError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sync(detail) | Self::Prune(detail) | Self::Roll(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for RollError {}

/// The series' state shared by [`Series`] and [`SeriesWriter`].
struct State<S> {
    dir: S,
    limits: Limits,
    recording: Recording,
    clock: Box<dyn Clock>,
    /// The recordings closed before the file being written, oldest first, by
    /// name and length.
    closed: VecDeque<(String, u64)>,
    /// The file being written.
    current: SeriesName,
}

impl<S: SeriesDir> State<S> {
    /// Delete the oldest closed recordings until those left, `current_bytes`
    /// and a whole file more fit the budget. A recording already gone counts
    /// as deleted.
    fn prune(
        &mut self,
        current_bytes: u64,
        pruned: &mut dyn FnMut(&SeriesEvent),
    ) -> Result<(), String> {
        let lengths: Vec<u64> = self.closed.iter().map(|(_, bytes)| *bytes).collect();
        let n = self.limits.excess(&lengths, current_bytes);
        for _ in 0..n {
            let Some((file, bytes)) = self.closed.front().cloned() else {
                break;
            };
            match self.dir.remove(&file) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(format!(
                        "deleting {file} from {} failed: {e}; the budget of {} bytes cannot be \
                         kept",
                        self.dir,
                        self.limits.budget_bytes()
                    ));
                }
            }
            self.closed.pop_front();
            pruned(&SeriesEvent::Pruned {
                file,
                bytes,
                at: self.clock.pair(),
            });
        }
        Ok(())
    }
}

/// A series opened in its directory, its first file created and empty,
/// before its stream starts.
pub struct Series<S: SeriesDir> {
    state: State<S>,
    first: S::File,
    found_files: u64,
    found_bytes: u64,
}

/// Open `recording`'s series in `dir`: refuse a recording whose head would be
/// refused, list the directory, take the next run number, delete the oldest
/// recordings the budget asks for, reporting each to `pruned` as it goes, and
/// create the first file. Call it before the stream starts, so that none of
/// this happens during a capture. `clock` stamps every deletion and roll,
/// with this host's monotonic and wall readings outside tests.
///
/// A recording is an entry whose name is a series name and that is a regular
/// file. An entry whose name is a series name and that is not a regular file
/// is neither counted nor deleted, and its run still counts towards the next
/// run number.
pub fn open_series<S: SeriesDir, C: Clock>(
    dir: S,
    limits: Limits,
    recording: Recording,
    clock: C,
    pruned: &mut dyn FnMut(&SeriesEvent),
) -> Result<Series<S>, SeriesError> {
    // The head written to nowhere: the stamps are not checked, everything
    // else is, as when the first file's head is written.
    recording
        .open(io::sink(), 0, HostMicros(0))
        .map_err(|e| SeriesError::Recording(format!("the recording cannot be written: {e}")))?;
    let entries = dir
        .list()
        .map_err(|e| SeriesError::List(format!("listing {dir} failed: {e}")))?;
    let Listing {
        recordings,
        next_run,
    } = Listing::new(entries);
    let Some(run) = next_run else {
        return Err(SeriesError::Runs(format!(
            "{dir} holds a recording of run {}, the last there is; no run is left to name this \
             one",
            u32::MAX
        )));
    };
    let found_files = recordings.len() as u64;
    let found_bytes = recordings.iter().map(|(_, len)| *len).sum();
    let current = SeriesName {
        run,
        record_id: recording.record_id.clone(),
        seq: 0,
    };
    let mut state = State {
        dir,
        limits,
        recording,
        clock: Box::new(clock),
        closed: recordings.into(),
        current,
    };
    state.prune(0, pruned).map_err(SeriesError::Prune)?;
    let name = state.current.to_string();
    let first = state.dir.create(&name).map_err(|e| {
        SeriesError::Create(format!("creating {name} in {} failed: {e}", state.dir))
    })?;
    Ok(Series {
        state,
        first,
        found_files,
        found_bytes,
    })
}

impl<S: SeriesDir> Series<S> {
    /// The first file's name.
    pub fn first_file(&self) -> String {
        self.state.current.to_string()
    }

    /// Recordings the directory held when the series was opened, before any
    /// was deleted.
    pub fn found_files(&self) -> u64 {
        self.found_files
    }

    /// Their total length in bytes.
    pub fn found_bytes(&self) -> u64 {
        self.found_bytes
    }

    /// The run the series' files are named for: one more than the highest
    /// run its directory held when it was opened.
    pub fn run(&self) -> u32 {
        self.state.current.run
    }

    /// The directory the series is in.
    pub fn dir(&self) -> &S {
        &self.state.dir
    }

    pub fn limits(&self) -> Limits {
        self.state.limits
    }

    pub fn recording(&self) -> &Recording {
        &self.state.recording
    }

    /// Write the first file's head, with `started_at` as the stream's start
    /// pair, which every later file's head carries too.
    pub(crate) fn start(self, started_at: ClockPair) -> Result<SeriesWriter<S>, OpenError> {
        let w = self.state.recording.open(
            self.first,
            started_at.mono_us,
            HostMicros(started_at.wall_us),
        )?;
        Ok(SeriesWriter {
            state: self.state,
            w,
            started_at,
        })
    }
}

/// A series being written: the frame writer on its current file, and the
/// roll to the next.
pub(crate) struct SeriesWriter<S: SeriesDir> {
    state: State<S>,
    w: FrameWriter<S::File>,
    started_at: ClockPair,
}

impl<S: SeriesDir> SeriesWriter<S> {
    pub fn writer(&mut self) -> &mut FrameWriter<S::File> {
        &mut self.w
    }

    pub fn writer_ref(&self) -> &FrameWriter<S::File> {
        &self.w
    }

    /// The current file's name.
    #[cfg(test)]
    pub(crate) fn file(&self) -> String {
        self.state.current.to_string()
    }

    /// Make the current file the last its run can name.
    #[cfg(test)]
    pub(crate) fn on_the_last_seq(&mut self) {
        self.state.current.seq = u32::MAX;
    }

    /// A reading of the series' clock.
    pub fn now(&self) -> ClockPair {
        self.state.clock.pair()
    }

    /// The current file is to close: asked after every item written.
    pub fn roll_due(&self) -> bool {
        self.state.limits.closes(self.w.bytes())
    }

    /// Close the current file and carry the recording on in the next: sync
    /// the current file, delete the oldest recordings the budget asks for,
    /// create the next file and write its head, then close the current file.
    /// Each deletion and the roll are reported to `events` as they happen.
    ///
    /// The current file stays open until the next holds its head: on failure
    /// the writer is still on it and it can take an end. A next file created
    /// whose head could not be written is removed again; the error says if
    /// that failed too.
    pub fn roll(&mut self, events: &mut dyn FnMut(&SeriesEvent)) -> Result<(), RollError> {
        let closed = self.state.current.to_string();
        self.w.get_ref().sync().map_err(|e| {
            RollError::Sync(format!("syncing {closed} before closing it failed: {e}"))
        })?;
        let closed_bytes = self.w.bytes();
        self.state
            .prune(closed_bytes, events)
            .map_err(RollError::Prune)?;
        let Some(next) = self.state.current.next() else {
            return Err(RollError::Roll(format!(
                "{closed} is the last file a run can name; the recording cannot carry on"
            )));
        };
        let opened = next.to_string();
        let file = self.state.dir.create(&opened).map_err(|e| {
            RollError::Roll(format!(
                "creating {opened} in {} failed: {e}",
                self.state.dir
            ))
        })?;
        let at = self.state.clock.pair();
        let at_frame = self.w.position();
        match self.state.recording.roll(
            &mut self.w,
            file,
            self.started_at.mono_us,
            HostMicros(self.started_at.wall_us),
            HostMicros(at.wall_us),
            &closed,
        ) {
            Ok(old) => drop(old),
            Err((e, file)) => {
                drop(file);
                let detail = format!("writing the head of {opened} failed: {e}");
                return Err(RollError::Roll(match self.state.dir.remove(&opened) {
                    Ok(()) => detail,
                    Err(e) => format!(
                        "{detail}; removing {opened} again failed, and it is left in {}: {e}",
                        self.state.dir
                    ),
                }));
            }
        }
        self.state.closed.push_back((closed.clone(), closed_bytes));
        self.state.current = next;
        events(&SeriesEvent::Rolled {
            closed,
            closed_bytes,
            opened,
            at_frame,
            at,
        });
        Ok(())
    }
}
