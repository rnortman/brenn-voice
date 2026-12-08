//! The bodies exchanged with a brain over brenn's bus, as values.
//!
//! The two directions are deliberately asymmetric. **Outbound** bodies are
//! composed by code, so they are strict JSON built from serde structs:
//! [`Utterance`], [`Wake`], [`Interruption`] and [`Command`]; the reports of
//! what became of the messages the brain sent, [`Dropped`], [`Missed`] and
//! [`Restarted`]; and the [`contract`] document
//! that tells the brain what to send back, how long a message it sends stays
//! worth acting on, and, where its caller sends them, the three reports.
//! **Inbound** bodies are composed by
//! a language model with no harness code stamping envelopes, so strict parsing
//! would fail routinely: a body is the speech itself, with control
//! information in tag-shaped islands that [`read_reply`] lifts out and
//! everything else passed through verbatim. Two kinds arrive, told apart by
//! the channel they arrive on and not by anything in the body: a reply,
//! which names the turn it answers, and an announcement, speech nobody asked
//! for, which [`read_reply`] reads as it reads a reply. In an announcement
//! `<reply/>`, `<continued/>` and `<listen/>` are read as the marks they are;
//! what follows from them is the caller's. `<lifetime s="N"/>`, read as
//! [`Mark::Lifetime`], states how long either kind stays worth acting on;
//! measuring it is the caller's.
//!
//! No I/O, no transport and no turn: which turn is pending, whether a reply
//! answers it and what is done with its marks are the caller's. Names such as
//! a pod, a room, a speaker or a cue are text the caller supplies or the brain
//! sends; the codec gives them no meaning.
//!
//! Clocks: no value here is on a frame clock or carries a frame index.
//! [`Interrupted::heard_ms`], [`Interrupted::total_ms`] and [`Ambient::age_ms`]
//! are durations in milliseconds as their caller states them; a caller that
//! derives one from frames states the stream and its nominal rate where it
//! does so. [`ContractTerms::continued_wait_s`],
//! [`ContractTerms::lifetime_s`] and [`ContractTerms::most_lifetime_s`] are
//! durations in whole seconds as their caller states them, written into the
//! document as promises; the codec
//! measures nothing against it and reads no clock. [`Placed::at`] is a byte
//! offset into text. [`Mark::Lifetime`]'s seconds are a duration as the brain
//! states it. [`Origin`]'s readings and the instants a [`Dropped`] or a
//! [`Missed`] names are the bus server's wall clock in milliseconds since the
//! Unix epoch, written in UTC with milliseconds as `YYYY-MM-DDTHH:MM:SS.mmmZ`
//! by the proleptic Gregorian calendar: RFC 3339 in the years 0000 to 9999,
//! and outside them the same layout with the year written with its sign and
//! all its digits, at least four. Every reading is written. A [`Dropped`]'s
//! age and lifetime are durations as its caller states them.
//!
//! **Saved state.** [`TurnRef`], [`Interrupted`], [`BargeSpeech`], [`Reply`]
//! and [`Origin`] are values
//! other states hold, and each has a `save` that appends it to a
//! `brenn_stage::saved::Put` and a `restore` that reads it back, refusing a
//! value its constructor or [`read_reply`] would never give. They carry no
//! mark of their own: the state that holds one marks its bytes.

use std::fmt;
use std::str::FromStr;

use serde::Serialize;

mod contract;
mod outbound;
mod reply;
mod reports;
mod saving;

pub use contract::{
    ContractBarge, ContractChannels, ContractLevels, ContractTerms, ContractVolume, contract,
};
pub use outbound::{
    Ambient, Command, Interrupted, Interruption, Level, LevelAdmission, LevelSource, RoomSurvey,
    Utterance, Via, VolumeState, Wake, heard_prefix,
};
pub use reply::{
    Answers, BargeMark, BargeSpeech, Cue, CueKind, Mark, Placed, Reply, UnknownBargeSpeech,
    VolumeMark, read_reply,
};
pub use reports::{
    Dropped, DroppedReason, Kind, Missed, MissedCause, Origin, Restarted, lifetime_seconds,
};

#[cfg(test)]
mod tests;

/// The longest token a [`TurnRef`] holds, in bytes.
pub const MAX_TURN_REF_BYTES: usize = 32;

/// The name of a turn on the wire: 1 to [`MAX_TURN_REF_BYTES`] bytes of ASCII
/// letters, digits, `.`, `_` and `-`. Two tokens name the same turn when their
/// bytes are equal, so `041` does not name `41`. A decimal number is a valid
/// token. What a turn's identity is, and how a token is minted, are the
/// caller's.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct TurnRef(String);

impl TurnRef {
    /// The token, or [`Invalid::Turn`] when it is empty, too long, or holds a
    /// byte outside the token's alphabet.
    pub fn new(token: &str) -> Result<Self, Invalid> {
        let shaped = !token.is_empty()
            && token.len() <= MAX_TURN_REF_BYTES
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if shaped {
            Ok(Self(token.to_owned()))
        } else {
            Err(Invalid::Turn {
                token: token.to_owned(),
            })
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for TurnRef {
    type Err = Invalid;

    fn from_str(token: &str) -> Result<Self, Invalid> {
        Self::new(token)
    }
}

impl fmt::Display for TurnRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a value was refused at construction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invalid {
    /// A turn token outside the shape [`TurnRef`] states.
    Turn { token: String },
    /// An utterance whose text is empty after trimming.
    EmptyText,
    /// A number that is not finite, named by its field.
    NonFinite { field: &'static str },
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Invalid::Turn { token } => write!(
                f,
                "turn token {token:?} is not 1 to {MAX_TURN_REF_BYTES} bytes of ASCII letters, \
                 digits, '.', '_' and '-'"
            ),
            Invalid::EmptyText => f.write_str("utterance text is empty"),
            Invalid::NonFinite { field } => write!(f, "{field} is not a finite number"),
        }
    }
}

impl std::error::Error for Invalid {}

/// `Ok` when `value` is finite, else [`Invalid::NonFinite`] naming `field`.
fn finite(field: &'static str, value: f32) -> Result<(), Invalid> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(Invalid::NonFinite { field })
    }
}
