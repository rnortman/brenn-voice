//! The bodies a host publishes to the brain: strict JSON from serde structs.

use serde::Serialize;

use crate::{Invalid, TurnRef, finite};

/// The advisory pre-warm nudge: a wake word fired on `pod`, a command may
/// follow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wake {
    pub pod: String,
}

#[derive(Serialize)]
struct WakeWire<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    pod: &'a str,
}

impl Wake {
    /// `{"type":"wake","pod":…}`.
    pub fn render(&self) -> String {
        render(&WakeWire {
            kind: "wake",
            pod: &self.pod,
        })
    }
}

/// A granted command word: `word` was said on `pod` in `room`, and the word is
/// complete in itself. It names no turn; no reply is expected or accepted for
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub pod: String,
    pub room: String,
    pub word: String,
}

#[derive(Serialize)]
struct CommandWire<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    pod: &'a str,
    room: &'a str,
    word: &'a str,
}

impl Command {
    /// `{"type":"command","pod":…,"room":…,"word":…}`.
    pub fn render(&self) -> String {
        render(&CommandWire {
            kind: "command",
            pod: &self.pod,
            room: &self.room,
            word: &self.word,
        })
    }
}

/// The estimate of where an interrupted reply was cut, as it appears on the
/// wire. One shape for both the `interrupted` field of an utterance and the
/// standalone [`Interruption`], so the peer has a single schema to learn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Interrupted {
    /// The turn whose reply was cut.
    #[serde(rename = "utterance")]
    pub turn: TurnRef,
    /// Milliseconds of the reply the listener heard before the cut, as the
    /// caller states them.
    pub heard_ms: u64,
    /// The reply's whole length in milliseconds, as the caller states it.
    pub total_ms: u64,
    /// The estimated words the listener heard before the cut. Rendered as
    /// `null`, not omitted, when there is no estimate: a reply with no text has
    /// nothing to cut, and a cut before the first word boundary yields no whole
    /// word.
    pub heard_text: Option<String>,
}

/// The prefix of `text` a listener is estimated to have heard before a cut: a
/// character-proportional cut at `heard_ms / total_ms`, trimmed back to the
/// last whole word. `None` when the cut lands before the first word boundary,
/// so a caller never has to tell "heard nothing" from an empty string.
///
/// Characters, not words or phonemes: the caller knows the reply's length and
/// the text that produced it, and nothing about how the synthesiser paced
/// them. It is an estimate for conversational context, never a transcript of
/// what was played. `heard_ms` and `total_ms` are durations in milliseconds as
/// the caller states them; only their ratio is used, and `heard_ms` beyond
/// `total_ms` counts as the whole.
pub fn heard_prefix(text: &str, heard_ms: u64, total_ms: u64) -> Option<String> {
    let total = total_ms.max(1);
    let heard = heard_ms.min(total);
    // Character indices, so the cut lands on a boundary in any script.
    let boundaries: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    let chars = boundaries.len();
    let cut_char = (chars as u128 * heard as u128 / total as u128) as usize;
    let cut = boundaries.get(cut_char).copied().unwrap_or(text.len());
    let heard_prefix = &text[..cut];
    // A cut that lands inside a word would quote half of it; drop that word by
    // trimming back to the last whitespace run.
    let mid_word = cut < text.len()
        && !heard_prefix.ends_with(char::is_whitespace)
        && !text[cut..].starts_with(char::is_whitespace);
    let whole_words = if mid_word {
        match heard_prefix.rfind(char::is_whitespace) {
            Some(i) => &heard_prefix[..i],
            // The cut is inside the reply's first word: nothing whole was heard.
            None => "",
        }
    } else {
        heard_prefix
    };
    let trimmed = whole_words.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// The notify-only notice for a cut reply after which no usable command was
/// captured: no utterance will follow to say so. No reply is expected or
/// accepted for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interruption {
    pub pod: String,
    pub room: String,
    pub interrupted: Interrupted,
}

#[derive(Serialize)]
struct InterruptionWire<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    pod: &'a str,
    room: &'a str,
    interrupted: &'a Interrupted,
}

impl Interruption {
    /// `{"type":"interruption","pod":…,"room":…,"interrupted":{…}}`.
    pub fn render(&self) -> String {
        render(&InterruptionWire {
            kind: "interruption",
            pod: &self.pod,
            room: &self.room,
            interrupted: &self.interrupted,
        })
    }
}

/// Which measured levels may drive automatic gain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LevelAdmission {
    /// Only a level read off an uncompressed raw microphone.
    RawMic,
    /// Any measured level, including one read off a processed beam.
    Any,
}

/// A pod's volume state as the brain sees it on an utterance: the held gain,
/// the automatic policy, and the operator's bounds. Every number is decibels
/// except `ambient_ref_dbfs`, which is dBFS. A non-finite number is refused
/// when the state is put into an [`Utterance`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct VolumeState {
    pub held_db: f32,
    pub auto: bool,
    pub level_source: LevelAdmission,
    pub k_ambient: f32,
    pub ambient_ref_dbfs: f32,
    pub auto_min_db: f32,
    pub auto_max_db: f32,
    pub min_db: f32,
    pub max_db: f32,
}

impl VolumeState {
    fn check(&self) -> Result<(), Invalid> {
        finite("volume.held_db", self.held_db)?;
        finite("volume.k_ambient", self.k_ambient)?;
        finite("volume.ambient_ref_dbfs", self.ambient_ref_dbfs)?;
        finite("volume.auto_min_db", self.auto_min_db)?;
        finite("volume.auto_max_db", self.auto_max_db)?;
        finite("volume.min_db", self.min_db)?;
        finite("volume.max_db", self.max_db)
    }
}

/// Which signal an utterance's levels were measured on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LevelSource {
    /// An uncompressed raw microphone channel: no AGC, no noise suppression.
    RawMic,
    /// The processed beam streamed as the speech channel.
    Beam,
}

/// The room's level before an utterance, or as last heard for speech that
/// answers none, as its caller measured it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Ambient {
    /// The level, dBFS.
    pub dbfs: f32,
    /// How many 100 ms readings it rests on.
    pub blocks: u16,
    /// Milliseconds from the newest reading used to the speech it was taken
    /// for, or for a level read as last heard to the last reading taken, as
    /// the caller states them.
    pub age_ms: u32,
    /// The reading is the last good one, carried because nothing recent was
    /// usable.
    pub carried: bool,
}

/// The readings on hand at a level measurement, and why any were set aside. A
/// reading set aside for more than one reason is counted under the first that
/// applies, in field order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct RoomSurvey {
    /// Readings held from before the speech.
    pub held: u16,
    /// Of those, how many were set aside as the host's own playback.
    pub playing: u16,
    /// … as speech addressed to the pod.
    pub addressed: u16,
    /// … as a dead channel.
    pub dead: u16,
}

/// How loudly an utterance was addressed, and how loud the room was before
/// it. A non-finite number is refused when the level is put into an
/// [`Utterance`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Level {
    /// The level of the speech that addressed the pod, dBFS; `None` when it
    /// could not be measured.
    pub speech_dbfs: Option<f32>,
    /// The room's level; `None` when the room has never been heard.
    pub ambient: Option<Ambient>,
    pub source: LevelSource,
    pub room: RoomSurvey,
}

impl Level {
    /// [`Invalid::NonFinite`] when a number in it is not finite: what
    /// [`Utterance::with_level`] refuses.
    pub fn check(&self) -> Result<(), Invalid> {
        if let Some(dbfs) = self.speech_dbfs {
            finite("level.speech_dbfs", dbfs)?;
        }
        if let Some(ambient) = &self.ambient {
            finite("level.ambient.dbfs", ambient.dbfs)?;
        }
        Ok(())
    }
}

/// What opened the window an utterance was heard in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    /// A wake word.
    Wake,
    /// A listen request: the microphone kept open after a reply or an
    /// announcement.
    Listen,
    /// Speech over a reply in progress that cut it, with no wake word.
    Barge,
}

/// The conversation turn: who said what, where, and, when it cut a reply off,
/// where that reply had reached. One message carries both, so the estimate can
/// neither be reordered against the new speech nor half-delivered.
#[derive(Debug, Clone, PartialEq)]
pub struct Utterance {
    turn: TurnRef,
    pod: String,
    room: String,
    speaker: Option<String>,
    text: String,
    via: Option<Via>,
    interrupted: Option<Interrupted>,
    volume: Option<VolumeState>,
    level: Option<Level>,
}

#[derive(Serialize)]
struct UtteranceWire<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    utterance: &'a TurnRef,
    pod: &'a str,
    room: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    speaker: Option<&'a str>,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    via: Option<Via>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interrupted: Option<&'a Interrupted>,
    #[serde(skip_serializing_if = "Option::is_none")]
    volume: Option<&'a VolumeState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    level: Option<&'a Level>,
}

impl Utterance {
    /// An utterance of `text` for `turn`, with no speaker, no opening, no
    /// interruption, no volume state and no level. [`Invalid::EmptyText`] when `text` is empty
    /// after trimming. The text is rendered as given, untrimmed.
    pub fn new(
        turn: TurnRef,
        pod: impl Into<String>,
        room: impl Into<String>,
        text: impl Into<String>,
    ) -> Result<Self, Invalid> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err(Invalid::EmptyText);
        }
        Ok(Self {
            turn,
            pod: pod.into(),
            room: room.into(),
            speaker: None,
            text,
            via: None,
            interrupted: None,
            volume: None,
            level: None,
        })
    }

    /// What opened the window the utterance was heard in.
    pub fn with_via(self, via: Via) -> Self {
        Self {
            via: Some(via),
            ..self
        }
    }

    /// Who was recognised speaking.
    pub fn with_speaker(self, speaker: impl Into<String>) -> Self {
        Self {
            speaker: Some(speaker.into()),
            ..self
        }
    }

    /// The reply this utterance cut off.
    pub fn with_interrupted(self, interrupted: Interrupted) -> Self {
        Self {
            interrupted: Some(interrupted),
            ..self
        }
    }

    /// The pod's volume state; [`Invalid::NonFinite`] when a number in it is
    /// not finite.
    pub fn with_volume(self, volume: VolumeState) -> Result<Self, Invalid> {
        volume.check()?;
        Ok(Self {
            volume: Some(volume),
            ..self
        })
    }

    /// How loudly the pod was addressed; [`Invalid::NonFinite`] when a number
    /// in it is not finite.
    pub fn with_level(self, level: Level) -> Result<Self, Invalid> {
        level.check()?;
        Ok(Self {
            level: Some(level),
            ..self
        })
    }

    pub fn turn(&self) -> &TurnRef {
        &self.turn
    }

    /// `{"type":"utterance","utterance":…,"pod":…,"room":…,"speaker":…,
    /// "text":…,"via":…,"interrupted":…,"volume":…,"level":…}`, in that
    /// order, each absent optional field omitted.
    pub fn render(&self) -> String {
        render(&UtteranceWire {
            kind: "utterance",
            utterance: &self.turn,
            pod: &self.pod,
            room: &self.room,
            speaker: self.speaker.as_deref(),
            text: &self.text,
            via: self.via,
            interrupted: self.interrupted.as_ref(),
            volume: self.volume.as_ref(),
            level: self.level.as_ref(),
        })
    }
}

/// Render an outbound body. Every shape is a struct of strings, integers,
/// booleans and numbers checked finite at construction, so serialisation
/// cannot fail; a failure here would be a serde contract violation, not a
/// condition to handle.
pub(crate) fn render<T: Serialize>(body: &T) -> String {
    serde_json::to_string(body).expect("outbound body serializes")
}
