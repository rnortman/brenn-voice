//! openWakeWord wake heads read from files, and the models of the front's two
//! compiled-in graphs and those heads.
//!
//! Two steps: [`read`] reads every head's file whole, once, and [`Heads`]
//! holds the bytes read and each file's SHA-256; [`Heads::models`] loads the
//! front from `//sansio/openwakeword_graphs` and the heads behind it, as often
//! as it is called, every call from the same bytes. So models built twice in
//! one run are of the same heads, and a head's digest is of the bytes that
//! score. A file that changes after `read` changes nothing here.
//!
//! The scorer checks each head's shape when the models are loaded, and every
//! refusal of one head names the head's index and path.
//!
//! **Clocks:** nothing here passes frames, indices or time.

use std::fmt;
use std::path::{Path, PathBuf};

use openwakeword::{OwwError, OwwGraph, OwwGraphs, OwwModels};
use sha2::{Digest, Sha256};

/// The heads' files, read: head `i` is the file `paths[i]` named.
#[derive(Debug, Clone)]
pub struct Heads {
    /// Each head's path, as given, in order.
    paths: Vec<PathBuf>,
    /// Each head's file's bytes as read, in order.
    bytes: Vec<Vec<u8>>,
    /// Each head's file's SHA-256, 64 lowercase hex digits, in order.
    sha256: Vec<String>,
}

/// Every file of `paths` read whole, in order. The first that cannot be read
/// is the one refused. Loads no graph; no path is not refused here, and is
/// the scorer's refusal from [`Heads::models`].
pub fn read(paths: &[&Path]) -> Result<Heads, LoadError> {
    let mut bytes = Vec::with_capacity(paths.len());
    for (index, &path) in paths.iter().enumerate() {
        let read = std::fs::read(path).map_err(|source| LoadError::Read {
            index,
            path: path.to_owned(),
            source,
        })?;
        bytes.push(read);
    }
    let sha256 = bytes.iter().map(|b| hex(&Sha256::digest(b))).collect();
    Ok(Heads {
        paths: paths.iter().map(|&p| p.to_owned()).collect(),
        bytes,
        sha256,
    })
}

impl Heads {
    /// The front's two graphs, compiled in, and one head per file, in order,
    /// loaded and checked by `OwwModels::from_bytes`. May be called more than
    /// once; every call loads the bytes [`read`] read.
    ///
    /// A head the scorer refuses, its bytes no graph or the graph not a
    /// head's shape, is [`LoadError::Head`] with that head's index and path;
    /// every other refusal, no head given among them, is
    /// [`LoadError::Models`].
    pub fn models(&self) -> Result<OwwModels, LoadError> {
        let heads: Vec<&[u8]> = self.bytes.iter().map(Vec::as_slice).collect();
        OwwModels::from_bytes(&OwwGraphs {
            melspectrogram: openwakeword_graphs::MELSPECTROGRAM,
            embedding: openwakeword_graphs::EMBEDDING,
            wake_heads: &heads,
        })
        .map_err(|source| {
            let index = match &source {
                OwwError::Load {
                    graph: OwwGraph::WakeHead { index },
                    ..
                } => *index,
                OwwError::HeadShape { head, .. } => *head,
                _ => return LoadError::Models(source),
            };
            LoadError::Head {
                index,
                path: self.paths[index].clone(),
                source,
            }
        })
    }

    /// For head `i`, the SHA-256 of its file's bytes as read: 64 lowercase
    /// hex digits.
    pub fn sha256(&self) -> &[String] {
        &self.sha256
    }
}

/// `bytes` as lowercase hex digits, two per byte.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A failure to read the heads' files or to load the models of them.
#[derive(Debug)]
pub enum LoadError {
    /// The file of head `index` could not be read.
    Read {
        index: usize,
        path: PathBuf,
        source: std::io::Error,
    },
    /// The scorer refused head `index`: its bytes are no graph, or the graph
    /// is not a head's shape.
    Head {
        index: usize,
        path: PathBuf,
        source: OwwError,
    },
    /// The scorer's refusal that is no one head's: no head given, or the
    /// front.
    Models(OwwError),
}

impl LoadError {
    /// The index of the head refused, for [`LoadError::Read`] and
    /// [`LoadError::Head`]; `None` for [`LoadError::Models`].
    pub fn index(&self) -> Option<usize> {
        match self {
            Self::Read { index, .. } | Self::Head { index, .. } => Some(*index),
            Self::Models(_) => None,
        }
    }

    /// The error's text behind the key of the head refused:
    /// `<key(index)>: <path>: <reason>` for [`LoadError::Read`] and
    /// [`LoadError::Head`]; [`LoadError::Models`]' text alone, which is no
    /// one head's.
    pub fn keyed(&self, key: impl FnOnce(usize) -> String) -> String {
        match self.index() {
            Some(index) => format!("{}: {self}", key(index)),
            None => self.to_string(),
        }
    }
}

/// [`LoadError::Read`] and [`LoadError::Head`] display as the path and the
/// reason, and do not state the index; [`LoadError::Models`] as the scorer's
/// text.
impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source, .. } => write!(f, "{}: {source}", path.display()),
            Self::Head { path, source, .. } => write!(f, "{}: {source}", path.display()),
            Self::Models(source) => write!(f, "{source}"),
        }
    }
}

impl std::error::Error for LoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            Self::Head { source, .. } | Self::Models(source) => Some(source),
        }
    }
}

#[cfg(test)]
mod tests;
