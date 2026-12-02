//! A secret read from a file, and what such a file is allowed to look like.
//!
//! One definition for every credential a host holds — a bus bearer token,
//! whatever comes next — so its secrets cannot drift into different
//! protections, and so the next hardening of the posture (an ownership check,
//! a symlink refusal, a stricter answer to an unreadable stat) lands in one
//! place and covers all of them. The posture is that one policy's one
//! parameter, declared by the deployment.
//!
//! Unix only: the posture is a file mode.
//!
//! Clocks: none passes through this library.

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

/// Who protects a secrets file — the deployment's declaration, not a guess
/// from ownership or mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Posture {
    /// The file is the host's own: refused if any other local account can read it.
    OwnerOnly,
    /// The file is a member of a read-only tree the OS delivers to a
    /// single-purpose device world-readable by contract; the tree's
    /// protection (an authenticated fetch, a root-only ssh) is the file's.
    /// Refused only if any other account could *write* it.
    Payload,
}

/// Reject a secrets file the declared `posture` does not allow. Under
/// [`Posture::OwnerOnly`] that is a file any other local account can read,
/// matching ssh's posture on private keys; under [`Posture::Payload`] it is a
/// file any other account can write. `what` names the file in the message an
/// operator reads — "psk file", "token file" — and `None` means the posture is
/// satisfied.
///
/// A path that cannot be stat'd answers `None` rather than a refusal: the caller
/// is about to read the file and will report the real failure with the real
/// error, which is a better message than a mode check guessing at one.
pub fn mode_error(path: &Path, what: &str, posture: Posture) -> Option<String> {
    let mode = std::fs::metadata(path).ok()?.permissions().mode();
    refusal(mode, what, posture)
}

/// The refusal [`mode_error`] states for a file of `mode`, or `None`.
fn refusal(mode: u32, what: &str, posture: Posture) -> Option<String> {
    let mode = mode & 0o777;
    match posture {
        Posture::OwnerOnly if mode & 0o077 != 0 => Some(format!(
            "{what} mode {mode:04o} is group/world-accessible; chmod 600 it"
        )),
        Posture::Payload if mode & 0o022 != 0 => Some(format!(
            "{what} mode {mode:04o} is group/world-writable; a payload member is read-only"
        )),
        _ => None,
    }
}

/// A secret read off disk: the file's text, trimmed of surrounding
/// whitespace, never empty.
///
/// A distinct type rather than a `String` so the secret cannot reach a log
/// through a derived `Debug` on something holding it: this one prints a byte
/// count and nothing else.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Read, mode-check, and trim the secret at `path`. `what` names the file
    /// in every message ("token file").
    ///
    /// The file is opened once, and its mode is taken from the open file, so
    /// the text returned is the text of the file whose mode was checked.
    ///
    /// Refuses, in this order: a file that cannot be opened, a file `posture`
    /// refuses (the rule of [`mode_error`]), a file that cannot be read, and
    /// an empty result. Surrounding whitespace is trimmed — an editor's
    /// newline is not part of the secret — and an empty result is a refusal,
    /// since an empty credential would authenticate nothing while looking
    /// configured.
    pub fn read(path: &Path, what: &str, posture: Posture) -> Result<Secret, SecretError> {
        let read_error = |source: std::io::Error| SecretError::Read {
            what: what.to_string(),
            path: path.to_path_buf(),
            source,
        };
        let mut file = File::open(path).map_err(read_error)?;
        let mode = file.metadata().map_err(read_error)?.permissions().mode();
        if let Some(message) = refusal(mode, what, posture) {
            return Err(SecretError::Mode {
                what: what.to_string(),
                path: path.to_path_buf(),
                message,
            });
        }
        let mut text = String::new();
        file.read_to_string(&mut text).map_err(read_error)?;
        let secret = text.trim();
        if secret.is_empty() {
            return Err(SecretError::Empty {
                what: what.to_string(),
                path: path.to_path_buf(),
            });
        }
        Ok(Secret(secret.to_string()))
    }

    /// The secret's text. The one way to it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secret {{ bytes: {} }}", self.0.len())
    }
}

/// Why [`Secret::read`] refused a file, naming the file and its path.
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    /// The file's mode is one the posture refuses; the file was not read.
    #[error("refusing {what} {path}: {message}")]
    Mode {
        what: String,
        path: PathBuf,
        message: String,
    },
    /// The file could not be read.
    #[error("failed to read {what} {path}: {source}")]
    Read {
        what: String,
        path: PathBuf,
        source: std::io::Error,
    },
    /// The file holds nothing but whitespace.
    #[error("{what} {path} is empty")]
    Empty { what: String, path: PathBuf },
}
