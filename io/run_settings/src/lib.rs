//! A run's settings kept beside its recording: the text of the statement the
//! run was given, saved once as one file and found again by the recording's
//! run and `record_id`.
//!
//! The file is `<run>-<record_id>-0000000000.settings.toml` ([`Name`]), the
//! stem being a recording's file name's, `frame_log`'s
//! [`SeriesName::stem`](frame_log::capture_stream::SeriesName::stem), so the
//! recording's run and `record_id` find it. There is one file a run, `seq` 0.
//! [`save`] writes the text under a temporary name, which is no settings
//! name, and renames the file into place, so a file under a settings name
//! holds every byte it was handed; a save cut short leaves only a temporary
//! file, which the next [`save`] deletes.
//!
//! A copy lives as long as some part of the recording it describes: [`save`]
//! refuses a run with no recording file in the directory, and deletes every
//! other copy whose run and `record_id` have no recording file
//! left in the directory. It is under no byte budget.
//!
//! The text is moved and never read: nothing here parses a statement. Files
//! of every other name are neither read nor deleted. There is no lock on the
//! directory, no thread and no fsync: one writer per directory is the
//! caller's to keep.
//!
//! **Clocks.** None: `run` orders runs in one directory and is no time, and
//! the text is on no clock.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use frame_log::capture_stream::{Extension, KindName};

#[cfg(test)]
mod tests;

/// The kind of a run's settings file, `settings`.
pub const KIND: &str = "settings";

/// The extension of a run's settings file, `.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toml;

impl Extension for Toml {
    const EXTENSION: &'static str = ".toml";
}

/// The name of a run's settings file:
/// `<run>-<record_id>-<seq>.settings.toml`, `frame_log`'s [`KindName`]
/// under the extension [`Toml`] and the kind [`KIND`]. A run's copy is
/// `Name::first(KIND, run, record_id)`.
pub type Name = KindName<Toml>;

/// Save `text` as run `run`'s copy in `dir`, for the recording `record_id`.
///
/// In order: a `record_id` that is not 32 lowercase hex digits is refused as
/// [`io::ErrorKind::InvalidInput`], before anything is touched; every
/// temporary file an earlier save left is deleted; a run and `record_id`
/// with no regular recording file in `dir` is refused as
/// [`io::ErrorKind::NotFound`], naming both, with nothing written; a copy of
/// the run already in `dir` is refused as [`io::ErrorKind::AlreadyExists`],
/// naming it, and left as it is, else the text is written whole under a
/// temporary name and renamed into place; and every other copy in `dir` whose run
/// and `record_id` have no regular recording file in `dir` is deleted.
///
/// The caller saves after its recording's first file is in `dir`: a copy
/// saved before would describe no recording, and is refused.
pub fn save(dir: &Path, run: u32, record_id: &str, text: &str) -> io::Result<()> {
    let name = Name::first(KIND, run, record_id)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    state_series::remove_temporaries::<Toml>(dir, KIND)?;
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
    state_series::write_whole(dir, &name, text.as_bytes())?;
    for entry in fs::read_dir(dir).map_err(|e| at(dir, "listing", e))? {
        let entry = entry.map_err(|e| at(dir, "listing", e))?;
        let Some(copy) = entry
            .file_name()
            .to_str()
            .and_then(Name::parse)
            .filter(|n| n.kind() == KIND)
        else {
            continue;
        };
        let of_a_recording = recorded
            .iter()
            .any(|r| r.run == copy.run() && r.record_id == copy.record_id());
        if !of_a_recording {
            remove(&entry.path())?;
        }
    }
    Ok(())
}

/// A run's copy as [`load`] finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    /// Where it was read from: `dir` joined with its name.
    pub path: PathBuf,
    /// The text, as saved.
    pub text: String,
}

/// Why a copy could not be loaded.
#[derive(Debug)]
pub enum LoadError {
    /// The copy, at `path`, could not be read; a `record_id` that is not
    /// one is refused as [`io::ErrorKind::InvalidInput`].
    Io { path: PathBuf, error: io::Error },
    /// The copy at this path is not UTF-8.
    NotUtf8(PathBuf),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Io { path, error } => write!(f, "{}: {error}", path.display()),
            LoadError::NotUtf8(path) => write!(f, "{} is not UTF-8", path.display()),
        }
    }
}

impl std::error::Error for LoadError {}

/// Run `run`'s copy in `dir`, for the recording `record_id`; `None` where
/// `dir` holds none.
pub fn load(dir: &Path, run: u32, record_id: &str) -> Result<Option<Loaded>, LoadError> {
    let name = Name::first(KIND, run, record_id).map_err(|e| LoadError::Io {
        path: dir.to_owned(),
        error: io::Error::new(io::ErrorKind::InvalidInput, e),
    })?;
    let path = dir.join(name.to_string());
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(LoadError::Io { path, error }),
    };
    match String::from_utf8(bytes) {
        Ok(text) => Ok(Some(Loaded { path, text })),
        Err(_) => Err(LoadError::NotUtf8(path)),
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
