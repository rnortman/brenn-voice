//! The statement of the wake heads a run scored with, kept beside its
//! recording: for each word, its name, its head's path as the run's statement
//! wrote it and as the run read it, and the SHA-256 of the head's bytes.
//!
//! The file is `<run>-<record_id>-0000000000.heads.json` ([`Name`]),
//! `run_file`'s file of the kind [`KIND`] under the extension [`Json`]: saved
//! once, whole, after the recording's first file is in the directory, under no
//! byte budget, and deleted by a later save once no recording file of its run
//! and `record_id` is left. Its content is one JSON document, written
//! indented and ending in a newline:
//!
//! ```json
//! {
//!   "heads": [
//!     {
//!       "name": "hey_jarvis",
//!       "model": "models/hey_jarvis_v0.1.onnx",
//!       "path": "/home/pod/voice/models/hey_jarvis_v0.1.onnx",
//!       "sha256": "94a13cfe60075b132f6a472e7e462e8123ee70861bc3fb58434a73712ee0d2cb"
//!     }
//!   ]
//! }
//! ```
//!
//! Entry `i` is the run's word `i`. A run that scored no wake word states an
//! empty list: a file under the name is whole, so an empty list is a
//! statement and not the remains of a save cut short.
//!
//! [`stated`] joins a run's words with their digests and reads the working
//! directory to make each path absolute; [`save`] and [`load`] write
//! and read the document; [`difference`] and [`check`] compare a run's
//! statement with the heads a later scoring of its recording would use.
//!
//! There is no lock on the directory, no thread and no fsync: one writer per
//! directory is the caller's to keep.
//!
//! **Clocks.** None: a name, a path and a digest are on no clock, and `run`
//! orders runs in one directory and is no time.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use frame_log::capture_stream::{Extension, KindName};
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

/// The kind of a run's heads file, `heads`.
pub const KIND: &str = "heads";

/// The extension of a run's heads file, `.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Json;

impl Extension for Json {
    const EXTENSION: &'static str = ".json";
}

/// The name of a run's heads file: `<run>-<record_id>-<seq>.heads.json`,
/// `frame_log`'s [`KindName`] under the extension [`Json`] and the kind
/// [`KIND`]. A run's file is `Name::first(KIND, run, record_id)`.
pub type Name = KindName<Json>;

/// One word's head as a run scored with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Head {
    /// The word's name, as its statement wrote it. Not empty.
    pub name: String,
    /// The head's path as the statement wrote it, relative or absolute. Not
    /// empty.
    pub model: String,
    /// Where the run read the head: `model` made absolute against the
    /// working directory, no link resolved.
    pub path: String,
    /// The SHA-256 of the head's bytes as read, 64 lowercase hex digits.
    pub sha256: String,
}

/// The document a heads file holds.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    heads: Vec<Head>,
}

/// The heads of `words`, each a word's `(name, model)` in the order stated,
/// scored by the heads whose digests are `sha256`: entry `i` is word `i`
/// with `sha256[i]`, and its `path` is [`std::path::absolute`] of its
/// `model`, which resolves no link and opens nothing.
///
/// `Err` is [`std::path::absolute`]'s own (the working directory cannot be
/// read, an empty `model`), or [`io::ErrorKind::InvalidData`] naming the path
/// where the absolute path is not UTF-8.
///
/// # Panics
///
/// Where `words` and `sha256` are of different lengths: the caller's bug.
pub fn stated(words: &[(&str, &str)], sha256: &[String]) -> io::Result<Vec<Head>> {
    assert_eq!(
        words.len(),
        sha256.len(),
        "one digest for each word: {} words and {} digests",
        words.len(),
        sha256.len()
    );
    words
        .iter()
        .zip(sha256)
        .map(|(&(name, model), sha256)| {
            let path = std::path::absolute(model)?
                .into_os_string()
                .into_string()
                .map_err(|path| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("{} is not UTF-8", Path::new(&path).display()),
                    )
                })?;
            Ok(Head {
                name: name.to_owned(),
                model: model.to_owned(),
                path,
                sha256: sha256.clone(),
            })
        })
        .collect()
}

/// Save `heads` as run `run`'s heads file in `dir`, for the recording
/// `record_id`, through [`run_file::save`].
///
/// An entry with an empty `name` or `model`, a `path` that is not absolute or
/// a `sha256` that is not 64 lowercase hex digits is refused as
/// [`io::ErrorKind::InvalidInput`], naming its index, before anything is
/// touched. An empty list is saved as it is: the run scored no wake word.
/// Every refusal of [`run_file::save`] follows: a bad `record_id`, a run with
/// no recording file in `dir`, a heads file of the run already there.
pub fn save(dir: &Path, run: u32, record_id: &str, heads: &[Head]) -> io::Result<()> {
    if let Some(reason) = refusal(heads) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, reason));
    }
    let document = Document {
        heads: heads.to_vec(),
    };
    let mut bytes = serde_json::to_vec_pretty(&document).map_err(io::Error::other)?;
    bytes.push(b'\n');
    run_file::save::<Json>(dir, KIND, run, record_id, &bytes)
}

/// A run's heads file as [`load`] finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    /// Where it was read from: `dir` joined with its name.
    pub path: PathBuf,
    /// The heads it states, in order; empty where the run scored no wake
    /// word.
    pub heads: Vec<Head>,
}

/// Why a heads file could not be loaded.
#[derive(Debug)]
pub enum LoadError {
    /// The file, at `path`, could not be read; a `record_id` that is not one
    /// is refused as [`io::ErrorKind::InvalidInput`], `path` being the
    /// directory.
    Io { path: PathBuf, error: io::Error },
    /// The file at `path` is not a heads document, for `reason`.
    Malformed { path: PathBuf, reason: String },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::Io { path, error } => write!(f, "{}: {error}", path.display()),
            LoadError::Malformed { path, reason } => {
                write!(f, "{} is not a heads file: {reason}", path.display())
            }
        }
    }
}

impl std::error::Error for LoadError {}

/// Run `run`'s heads file in `dir`, for the recording `record_id`; `None`
/// where `dir` holds none.
///
/// A file that is not the document (not JSON, the document or an entry not a
/// JSON object, a key missing, a key it does not know, an entry [`save`]
/// would refuse) is [`LoadError::Malformed`],
/// naming its path. Nothing is coerced.
pub fn load(dir: &Path, run: u32, record_id: &str) -> Result<Option<Loaded>, LoadError> {
    let loaded = run_file::load::<Json>(dir, KIND, run, record_id)
        .map_err(|run_file::LoadError { path, error }| LoadError::Io { path, error })?;
    let Some(run_file::Loaded { path, bytes }) = loaded else {
        return Ok(None);
    };
    let malformed = |reason: String| LoadError::Malformed {
        path: path.clone(),
        reason,
    };
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| malformed(e.to_string()))?;
    if let Some(reason) = not_objects(&value) {
        return Err(malformed(reason));
    }
    let document: Document = serde_json::from_value(value).map_err(|e| malformed(e.to_string()))?;
    if let Some(reason) = refusal(&document.heads) {
        return Err(LoadError::Malformed { path, reason });
    }
    Ok(Some(Loaded {
        path,
        heads: document.heads,
    }))
}

/// Where two lists of heads first part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Difference {
    /// Every entry of the shorter list is the same as the longer's at its
    /// index, and the lists are of these lengths.
    Count { recorded: usize, scoring: usize },
    /// The entries at `index` are not the same: their names or their digests
    /// differ.
    Word {
        index: usize,
        recorded: Head,
        scoring: Head,
    },
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Difference::Count { recorded, scoring } => write!(
                f,
                "the run scored {recorded} word(s) and this scoring has {scoring}"
            ),
            Difference::Word {
                index,
                recorded,
                scoring,
            } => write!(
                f,
                "word {index}: the run scored {} with the head read from {}, SHA-256 {}, \
                 and this scoring has {} with the head read from {}, SHA-256 {}",
                recorded.name,
                recorded.path,
                recorded.sha256,
                scoring.name,
                scoring.path,
                scoring.sha256
            ),
        }
    }
}

/// The first place `recorded` and `scoring` part, entry by entry from the
/// first, or `None` where they are the same. Two entries are the same where
/// their `name` and their `sha256` are equal: `model` and `path` are not
/// compared, since the same head is read from another path in another
/// directory. Where every entry of the shorter list is the same as the
/// longer's and the lengths differ, the difference is
/// [`Difference::Count`]; an empty list against a list of some is one.
pub fn difference(recorded: &[Head], scoring: &[Head]) -> Option<Difference> {
    let parted = recorded
        .iter()
        .zip(scoring)
        .position(|(r, s)| r.name != s.name || r.sha256 != s.sha256);
    if let Some(index) = parted {
        return Some(Difference::Word {
            index,
            recorded: recorded[index].clone(),
            scoring: scoring[index].clone(),
        });
    }
    (recorded.len() != scoring.len()).then_some(Difference::Count {
        recorded: recorded.len(),
        scoring: scoring.len(),
    })
}

/// A run's heads checked against a later scoring's, as [`check`] finds them.
/// Either way a replay goes on. It displays as one sentence, the one a
/// replay says of [`Checked::ScoredNothing`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    /// The run's statement and the scoring's heads are the same.
    Same,
    /// The run's heads file, at `path`, states an empty list: the run scored
    /// no wake word, and the scoring's heads were compared with nothing.
    ScoredNothing { path: PathBuf },
}

impl fmt::Display for Checked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Checked::Same => write!(f, "the run's heads are this replay's"),
            Checked::ScoredNothing { path } => write!(
                f,
                "{} states that the run scored no wake word: this replay's heads are compared \
                 with nothing",
                path.display()
            ),
        }
    }
}

/// Why a run's heads could not be checked, or were not the scoring's.
/// [`Unchecked::is_refusal`] says which a replay refuses and which is a
/// failure.
#[derive(Debug)]
pub enum Unchecked {
    /// `dir` holds no heads file of run `run`; `name` is the file's name.
    Absent {
        dir: PathBuf,
        run: u32,
        name: String,
    },
    /// The heads file could not be loaded.
    Unread(LoadError),
    /// The heads file at `path` states heads that are not the scoring's.
    Differs {
        path: PathBuf,
        difference: Box<Difference>,
    },
}

impl fmt::Display for Unchecked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unchecked::Absent { dir, run, name } => write!(
                f,
                "run {run} of {}: no {name} beside the recording: the recording has no \
                 statement of its heads",
                dir.display()
            ),
            Unchecked::Unread(e) => write!(f, "{e}"),
            Unchecked::Differs { path, difference } => {
                write!(f, "{}: {difference}", path.display())
            }
        }
    }
}

impl std::error::Error for Unchecked {}

impl Unchecked {
    /// Whether a replay refuses to score this recording as the run's: it has
    /// no statement of its heads ([`Unchecked::Absent`]) or its statement
    /// differs ([`Unchecked::Differs`]). `false` for [`Unchecked::Unread`], a
    /// file that failed to load.
    pub fn is_refusal(&self) -> bool {
        match self {
            Unchecked::Absent { .. } | Unchecked::Differs { .. } => true,
            Unchecked::Unread(_) => false,
        }
    }
}

/// Run `run`'s heads in `dir`, for the recording `record_id`, checked against
/// `scoring`, the heads a later scoring of the recording uses.
///
/// [`load`]s the run's file: none is [`Unchecked::Absent`], a refusal
/// [`Unchecked::Unread`]. Where the list loaded is empty the run made no
/// scoring for `scoring` to differ from, and the check is
/// [`Checked::ScoredNothing`] whatever `scoring` holds; otherwise it is
/// [`Checked::Same`] where [`difference`] finds none, and
/// [`Unchecked::Differs`] where it finds one.
pub fn check(
    dir: &Path,
    run: u32,
    record_id: &str,
    scoring: &[Head],
) -> Result<Checked, Unchecked> {
    let name = Name::first(KIND, run, record_id).map_err(|e| {
        Unchecked::Unread(LoadError::Io {
            path: dir.to_owned(),
            error: io::Error::new(io::ErrorKind::InvalidInput, e),
        })
    })?;
    let Some(Loaded { path, heads }) = load(dir, run, record_id).map_err(Unchecked::Unread)? else {
        return Err(Unchecked::Absent {
            dir: dir.to_owned(),
            run,
            name: name.to_string(),
        });
    };
    if heads.is_empty() {
        return Ok(Checked::ScoredNothing { path });
    }
    match difference(&heads, scoring) {
        None => Ok(Checked::Same),
        Some(difference) => Err(Unchecked::Differs {
            path,
            difference: Box::new(difference),
        }),
    }
}

/// Why `heads` is not a statement [`save`] writes, naming the entry, or
/// `None` where it is one.
fn refusal(heads: &[Head]) -> Option<String> {
    heads.iter().enumerate().find_map(|(index, head)| {
        let why = if head.name.is_empty() {
            "an empty name".to_owned()
        } else if head.model.is_empty() {
            "an empty model".to_owned()
        } else if !Path::new(&head.path).is_absolute() {
            format!("a path that is not absolute, {:?}", head.path)
        } else if !is_digest(&head.sha256) {
            format!(
                "a sha256 that is not 64 lowercase hex digits, {:?}",
                head.sha256
            )
        } else {
            return None;
        };
        Some(format!("head {index} has {why}"))
    })
}

/// Why `value` is not shaped as the document, or `None`: the document and
/// each entry of its `heads` list are JSON objects. Serde's derived
/// deserialiser also takes a struct written as a JSON array, so the shape is
/// checked here; every other refusal is the typed deserialiser's.
fn not_objects(value: &serde_json::Value) -> Option<String> {
    let Some(document) = value.as_object() else {
        return Some("the document is not a JSON object".to_owned());
    };
    let heads = document.get("heads")?.as_array()?;
    heads
        .iter()
        .position(|head| !head.is_object())
        .map(|index| format!("head {index} is not a JSON object"))
}

fn is_digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}
