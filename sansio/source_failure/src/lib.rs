//! Why a source gave no answer: the four ways any source fails, with a
//! detail for a record, shared by the seams whose sources are asked over a
//! network.
//!
//! - A [`Failure`] is one of four [`FailureKind`]s with a detail.
//! - [`refusal`] is the failure for a source that answered with a numeric
//!   status that was not a success, and a body saying why: the one text such
//!   a failure carries.
//!
//! It names no transport type and no seam.
//!
//! # Clocks
//!
//! A failure is on no clock and carries no index.

use std::error::Error;
use std::fmt;

/// The most of a refusal's body [`refusal`] keeps, in bytes.
const MAX_REFUSAL_BYTES: usize = 256;

/// Why a source gave no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// Which of the four ways it failed.
    pub kind: FailureKind,
    /// What the source's library said of it, for a record.
    pub detail: String,
}

/// The ways any source fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    /// No answer could be asked for, or the asking was cut off: a refused
    /// connection, a name that does not resolve, a connection lost part-way.
    Unreachable,
    /// A budget of the source's ran out.
    TimedOut,
    /// The source answered that it would not do what was asked.
    Refused,
    /// The source answered and the answer could not be understood, or was
    /// larger than its reader allows.
    Unreadable,
}

impl FailureKind {
    /// The kind's name in a record: `unreachable`, `timed_out`, `refused` or
    /// `unreadable`.
    pub fn name(self) -> &'static str {
        match self {
            FailureKind::Unreachable => "unreachable",
            FailureKind::TimedOut => "timed_out",
            FailureKind::Refused => "refused",
            FailureKind::Unreadable => "unreadable",
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.name(), self.detail)
    }
}

impl Error for Failure {}

/// The failure for an answer of status `status` and body `body`:
/// [`FailureKind::Refused`], with the detail `status <code>: <body>`, the
/// body read as UTF-8 with replacement and cut to 256 bytes on a character
/// boundary.
pub fn refusal(status: u16, body: &[u8]) -> Failure {
    let text = String::from_utf8_lossy(body);
    let mut end = text.len().min(MAX_REFUSAL_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Failure {
        kind: FailureKind::Refused,
        detail: format!("status {status}: {}", &text[..end]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_text_is_its_kind_and_detail() {
        let cases = [
            (FailureKind::Unreachable, "unreachable: no route"),
            (FailureKind::TimedOut, "timed_out: no route"),
            (FailureKind::Refused, "refused: no route"),
            (FailureKind::Unreadable, "unreadable: no route"),
        ];
        for (kind, text) in cases {
            let failure = Failure {
                kind,
                detail: "no route".into(),
            };
            assert_eq!(failure.to_string(), text);
        }
    }

    #[test]
    fn short_body_is_unchanged() {
        let failure = refusal(500, b"boom");
        assert_eq!(failure.kind, FailureKind::Refused);
        assert_eq!(failure.detail, "status 500: boom");
        let exactly_max = "a".repeat(256);
        assert_eq!(
            refusal(404, exactly_max.as_bytes()).detail,
            format!("status 404: {exactly_max}")
        );
    }

    #[test]
    fn long_ascii_body_truncates_to_256() {
        let body = "a".repeat(500);
        let detail = refusal(500, body.as_bytes()).detail;
        let out = detail.strip_prefix("status 500: ").unwrap();
        assert_eq!(out.len(), 256);
        assert!(body.starts_with(out));
    }

    #[test]
    fn multibyte_boundary_is_not_split() {
        // "é" is two bytes; the 256th byte lands inside the 128th.
        let body = "é".repeat(200);
        let detail = refusal(500, body.as_bytes()).detail;
        let out = detail.strip_prefix("status 500: ").unwrap();
        assert!(out.len() <= 256);
        assert!(out.len() >= 254, "walk-back drops at most one 2-byte char");
        assert!(body.starts_with(out));
    }

    #[test]
    fn a_body_that_is_not_utf8_is_read_with_replacement() {
        let failure = refusal(415, b"bad \xff byte");
        assert_eq!(failure.detail, "status 415: bad \u{fffd} byte");
    }
}
