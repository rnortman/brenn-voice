//! Saved state as a series of whole files beside a recording, under a byte
//! budget.
//!
//! A series is the files of one `kind` in a directory, named
//! `<run>-<record_id>-<seq>.<kind>.state` ([`Name`]), the stem being a
//! recording's file name's, `frame_log`'s
//! [`SeriesName::stem`](frame_log::capture_stream::SeriesName::stem), so that a
//! recording's run and `record_id` find them. Each file is one saved state,
//! whole: [`StateSeries::write`] writes the bytes it is handed under a
//! temporary name, which is no series name, and renames the file into place.
//! A file under a series name therefore holds every byte it was handed, and
//! a write cut short leaves only a temporary file, which the next
//! [`StateSeries::open`] of the kind deletes.
//!
//! Before each write the oldest files of the kind are deleted, earlier runs'
//! included, until those left and the bytes to be written fit the budget.
//! Deletion goes by name order, so a lower `run` is taken to be older, as in
//! a line series. A series is opened for one run, only above every run of
//! its kind already in the directory: a run opened below a later one would
//! have its own files deleted first.
//!
//! [`list`] finds one run's files with their lengths, and [`read`] reads one
//! back. [`write_whole`] and [`remove_temporaries`] are the same whole-file
//! write and its cleaning up, without a budget, for any [`KindName`]: a kind
//! kept beside a recording under another extension writes through them.
//!
//! Files of another kind, and every file whose name is not a series name of
//! the kind or its temporary name, are neither counted nor deleted, so a
//! state series shares a directory with a recording and a line series. There
//! is no lock on the directory, no thread and no fsync: one writer per
//! directory and kind is the caller's to keep.
//!
//! **Clocks:** a state series is on no clock. `run` orders runs in one
//! directory and is no time; what the saved states say of clocks is theirs.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub use frame_log::capture_stream::NameError;
use frame_log::capture_stream::{Extension, KindName, is_kind};

#[cfg(test)]
mod tests;

/// What a file's name gains while it is being written.
const TEMPORARY: &str = ".tmp";

/// The extension of a state series' files, `.state`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State;

impl Extension for State {
    const EXTENSION: &'static str = ".state";
}

/// The name of one file of a series:
/// `<run>-<record_id>-<seq>.<kind>.state`, `frame_log`'s [`KindName`] under
/// the extension [`State`].
pub type Name = KindName<State>;

/// What a series tells of each file it deletes: its name and length.
type Pruned = dyn FnMut(&Name, u64) + Send;

/// The files of one kind in one directory, written whole under a budget.
pub struct StateSeries {
    dir: PathBuf,
    kind: String,
    run: u32,
    budget_bytes: u64,
    pruned: Box<Pruned>,
}

impl fmt::Debug for StateSeries {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StateSeries")
            .field("dir", &self.dir)
            .field("kind", &self.kind)
            .field("run", &self.run)
            .field("budget_bytes", &self.budget_bytes)
            .finish_non_exhaustive()
    }
}

impl StateSeries {
    /// Run `run` of the series `kind` in `dir`, whose files of the kind
    /// together hold at most `budget_bytes`. Deletes every temporary file of
    /// the kind an earlier write left ([`remove_temporaries`]), and nothing
    /// else. Refused as
    /// [`io::ErrorKind::InvalidInput`], before anything is deleted: a kind
    /// that is not a label, a budget of zero, and a run that is not above
    /// every run of the kind in `dir`, the refusal naming the highest run's
    /// file.
    ///
    /// `pruned` is called once for each file of the kind a write deletes,
    /// with its name and its length in bytes as listed: after it is deleted,
    /// or when it is found already gone as it comes to be. It is called on
    /// the thread that writes, and for no file of another kind and no
    /// temporary file.
    pub fn open(
        dir: &Path,
        kind: &str,
        run: u32,
        budget_bytes: u64,
        pruned: impl FnMut(&Name, u64) + Send + 'static,
    ) -> io::Result<StateSeries> {
        if !is_kind(kind) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                NameError::Kind(kind.to_owned()),
            ));
        }
        if budget_bytes == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("a budget of 0 bytes holds no state of kind {kind}"),
            ));
        }
        if let Some(highest) = listed(dir, kind)?
            .into_iter()
            .filter(|f| f.name.run() >= run)
            .max_by_key(|f| f.name.run())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "run {run} of kind {kind} is not above run {}, already in the directory as \
                     {}; the oldest files are deleted first by run, so a run opens above every \
                     run of its kind",
                    highest.name.run(),
                    highest.path.display()
                ),
            ));
        }
        remove_temporaries::<State>(dir, kind)?;
        Ok(StateSeries {
            dir: dir.to_owned(),
            kind: kind.to_owned(),
            run,
            budget_bytes,
            pruned: Box::new(pruned),
        })
    }

    pub fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    /// Write `bytes` as the file `name`, whole. First the oldest files of the
    /// kind, earlier runs' included, are deleted until those left and
    /// `bytes` fit the budget, each handed to `pruned`; then the bytes are
    /// written under a temporary name and renamed to `name`.
    ///
    /// Refused as [`io::ErrorKind::InvalidInput`] before anything is deleted:
    /// a `name` of another kind or another run, and `bytes` longer than the
    /// budget alone.
    /// Refused as [`io::ErrorKind::AlreadyExists`] likewise: a `name` whose
    /// file exists. A failure after that leaves the deletions made and at
    /// most a temporary file, never a part-written file under `name`.
    pub fn write(&mut self, name: &Name, bytes: &[u8]) -> io::Result<()> {
        if name.kind() != self.kind {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name} is not of the series' kind, {}", self.kind),
            ));
        }
        if name.run() != self.run {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name} is not of the series' run, {}", self.run),
            ));
        }
        let len = bytes.len() as u64;
        if len > self.budget_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{name}: {len} bytes are more than the budget of {} bytes alone",
                    self.budget_bytes
                ),
            ));
        }
        refuse_present(&self.dir, name)?;
        self.prune(len)?;
        write_renamed(&self.dir, name, bytes)
    }

    /// Delete the oldest files of the kind while they and `incoming` bytes
    /// exceed the budget.
    fn prune(&mut self, incoming: u64) -> io::Result<()> {
        let listed = listed(&self.dir, &self.kind)?;
        let mut total: u128 =
            listed.iter().map(|f| u128::from(f.bytes)).sum::<u128>() + u128::from(incoming);
        for f in &listed {
            if total <= u128::from(self.budget_bytes) {
                break;
            }
            match fs::remove_file(&f.path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(at(&f.path, "deleting", e)),
            }
            (self.pruned)(&f.name, f.bytes);
            total -= u128::from(f.bytes);
        }
        Ok(())
    }
}

/// Write `bytes` as the file `name` in `dir`, whole: under `name` with
/// `.tmp` added, which is no name of any [`KindName`], and then renamed to
/// `name`. A file under `name` therefore holds every byte it was handed.
///
/// Refused as [`io::ErrorKind::AlreadyExists`], before anything is written:
/// a `name` whose file exists. A failure after that leaves at most the
/// temporary file, never a part-written file under `name`; the temporary
/// file is deleted by [`remove_temporaries`] of `name`'s kind and extension,
/// and while it is there a write of the same `name` is refused.
///
/// This is how [`StateSeries::write`] writes, without its budget; a kind
/// kept beside a recording under a name of another extension writes its
/// files through it.
pub fn write_whole<X: Extension>(dir: &Path, name: &KindName<X>, bytes: &[u8]) -> io::Result<()> {
    refuse_present(dir, name)?;
    write_renamed(dir, name, bytes)
}

/// Delete every temporary file of the kind `kind` under the extension `X`
/// that a [`write_whole`] cut short left in `dir`: each file whose name is
/// such a [`KindName`] with `.tmp` added. Nothing else is deleted, and a
/// file found already gone is taken as deleted.
pub fn remove_temporaries<X: Extension>(dir: &Path, kind: &str) -> io::Result<()> {
    for entry in fs::read_dir(dir).map_err(|e| at(dir, "listing", e))? {
        let entry = entry.map_err(|e| at(dir, "listing", e))?;
        let temporary = entry
            .file_name()
            .to_str()
            .and_then(|n| n.strip_suffix(TEMPORARY))
            .and_then(KindName::<X>::parse)
            .is_some_and(|name| name.kind() == kind);
        if !temporary {
            continue;
        }
        let path = entry.path();
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(at(&path, "deleting", e)),
        }
    }
    Ok(())
}

/// `Err`, [`io::ErrorKind::AlreadyExists`], where `dir` holds a file named
/// `name`.
fn refuse_present<X: Extension>(dir: &Path, name: &KindName<X>) -> io::Result<()> {
    let path = dir.join(name.to_string());
    match fs::symlink_metadata(&path) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists", path.display()),
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(at(&path, "reading", e)),
    }
}

/// `bytes` written under `name`'s temporary name in `dir` and renamed to
/// `name`.
fn write_renamed<X: Extension>(dir: &Path, name: &KindName<X>, bytes: &[u8]) -> io::Result<()> {
    let path = dir.join(name.to_string());
    let temporary = dir.join(format!("{name}{TEMPORARY}"));
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .and_then(|mut file| file.write_all(bytes))
        .map_err(|e| at(&temporary, "writing", e));
    if let Err(e) = written {
        // The write's error is the one returned; a temporary file left here
        // is deleted by the next `remove_temporaries` of its kind.
        let _ = fs::remove_file(&temporary);
        return Err(e);
    }
    fs::rename(&temporary, &path).map_err(|e| at(&path, "renaming into", e))
}

fn at(path: &Path, doing: &str, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{doing} {}: {e}", path.display()))
}

/// One file of a series as a listing finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub name: Name,
    pub path: PathBuf,
    /// Its length when listed.
    pub bytes: u64,
}

/// The regular files of `kind` in `dir`, in byte order of their names.
fn listed(dir: &Path, kind: &str) -> io::Result<Vec<Found>> {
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
        found.push(Found {
            name,
            path,
            bytes: meta.len(),
        });
    }
    found.sort_by_cached_key(|f| f.name.to_string());
    Ok(found)
}

/// The files present of run `run` of the series `kind` that refers to the
/// recording `record_id` in `dir`, in `seq` order, with their lengths. A
/// file deleted after the listing is listed and fails to [`read`].
pub fn list(dir: &Path, kind: &str, run: u32, record_id: &str) -> io::Result<Vec<Found>> {
    Name::first(kind, run, record_id)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let mut found: Vec<Found> = listed(dir, kind)?
        .into_iter()
        .filter(|f| f.name.run() == run && f.name.record_id() == record_id)
        .collect();
    found.sort_by_key(|f| f.name.seq());
    Ok(found)
}

/// The bytes of the file at `path`.
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    fs::read(path).map_err(|e| at(path, "reading", e))
}
