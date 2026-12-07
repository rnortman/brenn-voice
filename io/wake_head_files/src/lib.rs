//! openWakeWord wake heads read from files, and the front of the two
//! compiled-in graphs with those heads loaded over its seed.
//!
//! Two steps: [`read`] reads every head's file whole, once, and [`Heads`]
//! holds the bytes read and each file's SHA-256; [`Heads::models`] loads the
//! front from `//sansio/openwakeword_graphs` and the heads over its seed, as often
//! as it is called, every call from the same bytes. So models built twice in
//! one run are of the same heads, and a head's digest is of the bytes that
//! score. A file that changes after `read` changes nothing here.
//!
//! The heads check each head's shape, and read its window, when they are
//! loaded, and every refusal of one head names the head's index and path.
//!
//! **Clocks:** nothing here passes frames, indices or time.

use std::fmt;
use std::path::{Path, PathBuf};

use openwakeword::{OwwError, OwwHeads};
use openwakeword_embeddings::{EmbeddingError, FrontGraphs, OwwFront};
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
    /// The front of the two graphs compiled in, and one head per file, in
    /// order, loaded and checked by `OwwHeads::from_bytes` over the front's
    /// seed, so the heads are always handed the front they were built over.
    /// May be called more than once; every call loads the bytes [`read`]
    /// read.
    ///
    /// A front that does not load is [`LoadError::Front`]. A head the heads
    /// refuse, its bytes no graph or the graph not a head's shape, is
    /// [`LoadError::Head`] with that head's index and path; every other
    /// refusal, no head given among them, is [`LoadError::Heads`].
    pub fn models(&self) -> Result<(OwwFront, OwwHeads), LoadError> {
        let front = OwwFront::from_bytes(&FrontGraphs {
            melspectrogram: openwakeword_graphs::MELSPECTROGRAM,
            embedding: openwakeword_graphs::EMBEDDING,
        })
        .map_err(LoadError::Front)?;
        let heads: Vec<&[u8]> = self.bytes.iter().map(Vec::as_slice).collect();
        let heads = OwwHeads::from_bytes(&heads, front.seed()).map_err(|source| {
            let index = match &source {
                OwwError::Load { head, .. } | OwwError::HeadShape { head, .. } => *head,
                _ => return LoadError::Heads(source),
            };
            LoadError::Head {
                index,
                path: self.paths[index].clone(),
                source,
            }
        })?;
        Ok((front, heads))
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
    /// The heads refused head `index`: its bytes are no graph, or the graph
    /// is not a head's shape.
    Head {
        index: usize,
        path: PathBuf,
        source: OwwError,
    },
    /// The compiled-in front did not load.
    Front(EmbeddingError),
    /// The heads' refusal that is no one head's: no head given.
    Heads(OwwError),
}

impl LoadError {
    /// The index of the head refused, for [`LoadError::Read`] and
    /// [`LoadError::Head`]; `None` for [`LoadError::Front`] and
    /// [`LoadError::Heads`].
    pub fn index(&self) -> Option<usize> {
        match self {
            Self::Read { index, .. } | Self::Head { index, .. } => Some(*index),
            Self::Front(_) | Self::Heads(_) => None,
        }
    }

    /// The error's text behind the key of the head refused:
    /// `<key(index)>: <path>: <reason>` for [`LoadError::Read`] and
    /// [`LoadError::Head`]; the text alone of the others, which are no one
    /// head's.
    pub fn keyed(&self, key: impl FnOnce(usize) -> String) -> String {
        match self.index() {
            Some(index) => format!("{}: {self}", key(index)),
            None => self.to_string(),
        }
    }
}

/// [`LoadError::Read`] and [`LoadError::Head`] display as the path and the
/// reason, and do not state the index; [`LoadError::Front`] and
/// [`LoadError::Heads`] as the library's text.
impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source, .. } => write!(f, "{}: {source}", path.display()),
            Self::Head { path, source, .. } => write!(f, "{}: {source}", path.display()),
            Self::Front(source) => write!(f, "{source}"),
            Self::Heads(source) => write!(f, "{source}"),
        }
    }
}

impl std::error::Error for LoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            Self::Head { source, .. } | Self::Heads(source) => Some(source),
            Self::Front(source) => Some(source),
        }
    }
}

#[cfg(test)]
mod tests;
