//! One whole file a run keeps beside its recording, of a kind and an
//! extension the caller names, saved once and found again by the recording's
//! run and `record_id`.
//!
//! The file is `<run>-<record_id>-0000000000.<kind><extension>`, `frame_log`'s
//! [`KindName::first`], the stem being a recording's file name's,
//! [`SeriesName::stem`](frame_log::capture_stream::SeriesName::stem), so the
//! recording's run and `record_id` find it. There is one file a run and kind,
//! `seq` 0. [`save`] writes the bytes under a temporary name, which is no name
//! of the kind, and renames the file into place, so a file under the kind's
//! name holds every byte it was handed; a save cut short leaves only a
//! temporary file, which the next [`save`] of the kind deletes.
//!
//! A file lives as long as some part of the recording it describes: [`save`]
//! refuses a run with no recording file in the directory, and deletes every
//! other file of the kind whose run and `record_id` have no recording file
//! left in the directory. It is under no byte budget.
//!
//! The bytes are moved and never read: nothing here parses them. Files of
//! every other name, another kind's under the same extension included, are
//! neither read nor deleted. There is no lock on the directory, no thread and
//! no fsync: one writer per directory and kind is the caller's to keep.
//!
//! **Clocks.** None: `run` orders runs in one directory and is no time, and
//! the bytes are on no clock.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use frame_log::capture_stream::{Extension, KindName};

#[cfg(test)]
mod tests;

/// Save `bytes` as run `run`'s file of the kind `kind` under the extension
/// `X` in `dir`, for the recording `record_id`.
///
/// In order: a `kind` that is no kind or a `record_id` that is not 32
/// lowercase hex digits is refused as [`io::ErrorKind::InvalidInput`], before
/// anything is touched; every temporary file of the kind an earlier save left
/// is deleted; a run and `record_id` with no regular recording file in `dir`
/// is refused as [`io::ErrorKind::NotFound`], naming both, with nothing
/// written; a file of the kind for the run already in `dir` is refused as
/// [`io::ErrorKind::AlreadyExists`], naming it, and left as it is, else the
/// bytes are written whole under a temporary name and renamed into place; and
/// every other file of the kind in `dir` whose run and `record_id` have no
/// regular recording file in `dir` is deleted.
///
/// The caller saves after its recording's first file is in `dir`: a file
/// saved before would describe no recording, and is refused.
pub fn save<X: Extension>(
    dir: &Path,
    kind: &str,
    run: u32,
    record_id: &str,
    bytes: &[u8],
) -> io::Result<()> {
    let name = KindName::<X>::first(kind, run, record_id)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    state_series::remove_temporaries::<X>(dir, kind)?;
    let recorded = frame_log::runs(&frame_log_file::list(dir).map_err(|e| at(dir, "listing", e))?);
    if !recorded
        .iter()
        .any(|r| r.run == run && r.record_id == record_id)
    {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "{}: no recording file of run {run} and record_id {record_id}, which {name} \
                 would describe",
                dir.display()
            ),
        ));
    }
    state_series::write_whole(dir, &name, bytes)?;
    for entry in fs::read_dir(dir).map_err(|e| at(dir, "listing", e))? {
        let entry = entry.map_err(|e| at(dir, "listing", e))?;
        let Some(file) = entry
            .file_name()
            .to_str()
            .and_then(KindName::<X>::parse)
            .filter(|n| n.kind() == kind)
        else {
            continue;
        };
        let of_a_recording = recorded
            .iter()
            .any(|r| r.run == file.run() && r.record_id == file.record_id());
        if !of_a_recording {
            remove(&entry.path())?;
        }
    }
    Ok(())
}

/// A run's file as [`load`] finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    /// Where it was read from: `dir` joined with its name.
    pub path: PathBuf,
    /// The bytes, as saved.
    pub bytes: Vec<u8>,
}

/// Why a run's file could not be loaded: the file, at `path`, could not be
/// read. A `kind` that is no kind or a `record_id` that is not one is
/// refused as [`io::ErrorKind::InvalidInput`], `path` being the directory.
#[derive(Debug)]
pub struct LoadError {
    pub path: PathBuf,
    pub error: io::Error,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.error)
    }
}

impl std::error::Error for LoadError {}

/// Run `run`'s file of the kind `kind` under the extension `X` in `dir`, for
/// the recording `record_id`; `None` where `dir` holds none.
pub fn load<X: Extension>(
    dir: &Path,
    kind: &str,
    run: u32,
    record_id: &str,
) -> Result<Option<Loaded>, LoadError> {
    let name = KindName::<X>::first(kind, run, record_id).map_err(|e| LoadError {
        path: dir.to_owned(),
        error: io::Error::new(io::ErrorKind::InvalidInput, e),
    })?;
    let path = dir.join(name.to_string());
    match fs::read(&path) {
        Ok(bytes) => Ok(Some(Loaded { path, bytes })),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(LoadError { path, error }),
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(at(path, "deleting", e)),
    }
}

fn at(path: &Path, doing: &str, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{doing} {}: {e}", path.display()))
}
