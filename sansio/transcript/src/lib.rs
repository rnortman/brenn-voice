//! What a speech-to-text source is asked and what it answers: the seam
//! between whoever holds an utterance's audio and whatever turns it into
//! text.
//!
//! - [`Audio`] is the audio of one request: frames of one channel and their
//!   rate.
//! - [`Transcriber`] is a source: one call, one request, answered with a
//!   [`Transcript`] or a [`Failure`].
//! - A [`Transcript`] is the text the source heard, untrimmed, and the
//!   [`Confidence`] the source gives, if it gives one. Empty text is a
//!   transcript, not a failure: the source heard no words.
//! - A [`Failure`] is one of four [`FailureKind`]s any source has, with a
//!   detail for a record.
//!
//! The seam names no transport, no stream key and no turn.
//!
//! # Clocks
//!
//! An [`Audio`]'s frames are consecutive frames of one channel of one
//! stream, on one clock, in one epoch, with none missing. Its caller holds
//! that, and cuts an utterance that covers a loss or a break before it
//! builds one; the type checks none of it. It carries no index, stream key
//! or epoch. Its rate is the nominal rate of that clock, the one figure of a
//! clock a source needs; a source that takes one rate only refuses another
//! as [`FailureKind::Refused`].
//!
//! A transcript, a confidence and a failure are on no clock and carry no
//! index: times a source reports inside the audio are not carried. A
//! [`Transcriber`] reads no frame clock; a budget it keeps is its own, on
//! whatever clock its documentation names.

use std::error::Error;
use std::fmt;

/// The audio of one request: frames of one channel, and their rate. Holds at
/// least one frame and a rate above zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Audio<'a> {
    frames: &'a [i16],
    rate_hz: u32,
}

impl<'a> Audio<'a> {
    /// `frames` at `rate_hz`. Refuses no frames and a rate of zero.
    pub fn new(frames: &'a [i16], rate_hz: u32) -> Option<Audio<'a>> {
        if frames.is_empty() || rate_hz == 0 {
            return None;
        }
        Some(Audio { frames, rate_hz })
    }

    /// The frames, in order.
    pub fn frames(&self) -> &'a [i16] {
        self.frames
    }

    /// The nominal rate of the frames' clock, in frames per second.
    pub fn rate_hz(&self) -> u32 {
        self.rate_hz
    }
}

/// What a source heard in an [`Audio`].
#[derive(Clone, Debug, PartialEq)]
pub struct Transcript {
    /// The words, as the source gave them, untrimmed. Empty when the source
    /// heard none.
    pub text: String,
    /// What the source says of its own transcript, when it says anything.
    pub confidence: Option<Confidence>,
}

/// What a source says of its own transcript, over the segments it cut the
/// audio into. Every figure is finite and the count is above zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Confidence {
    avg_logprob: f32,
    no_speech_prob: f32,
    compression_ratio: f32,
    segments: u32,
}

impl Confidence {
    /// A confidence of `segments` segments. Refuses a figure that is not
    /// finite and a count of zero.
    pub fn new(
        avg_logprob: f32,
        no_speech_prob: f32,
        compression_ratio: f32,
        segments: u32,
    ) -> Option<Confidence> {
        let finite =
            avg_logprob.is_finite() && no_speech_prob.is_finite() && compression_ratio.is_finite();
        if !finite || segments == 0 {
            return None;
        }
        Some(Confidence {
            avg_logprob,
            no_speech_prob,
            compression_ratio,
            segments,
        })
    }

    /// The mean log-probability of the source's tokens, weighted as the
    /// source's format library states. Negative; nearer zero is more
    /// confident.
    pub fn avg_logprob(&self) -> f32 {
        self.avg_logprob
    }

    /// The largest probability, over the segments, that a segment held no
    /// speech.
    pub fn no_speech_prob(&self) -> f32 {
        self.no_speech_prob
    }

    /// The largest compression ratio of any segment's text: high for text
    /// that repeats itself.
    pub fn compression_ratio(&self) -> f32 {
        self.compression_ratio
    }

    /// How many segments the figures summarise.
    pub fn segments(&self) -> u32 {
        self.segments
    }
}

/// Why a source gave no transcript.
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
    /// The source answered that it would not transcribe.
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

/// A speech-to-text source.
pub trait Transcriber {
    /// The transcript of `audio`, or why there is none. Blocks until the
    /// source has answered or failed. One call is one request; a source may
    /// keep a connection between calls.
    fn transcribe(&mut self, audio: Audio<'_>) -> Result<Transcript, Failure>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_refuses_no_frames_and_a_zero_rate() {
        assert_eq!(Audio::new(&[], 16_000), None);
        assert_eq!(Audio::new(&[1, 2], 0), None);
        let audio = Audio::new(&[1, -2, 3], 16_000).expect("taken");
        assert_eq!(audio.frames(), &[1, -2, 3]);
        assert_eq!(audio.rate_hz(), 16_000);
    }

    #[test]
    fn confidence_refuses_each_figure_not_finite_and_a_zero_count() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(Confidence::new(bad, 0.1, 1.2, 1), None, "{bad}");
            assert_eq!(Confidence::new(-0.3, bad, 1.2, 1), None, "{bad}");
            assert_eq!(Confidence::new(-0.3, 0.1, bad, 1), None, "{bad}");
        }
        assert_eq!(Confidence::new(-0.3, 0.1, 1.2, 0), None);
        let c = Confidence::new(-0.3, 0.1, 1.2, 2).expect("taken");
        assert_eq!(c.avg_logprob(), -0.3);
        assert_eq!(c.no_speech_prob(), 0.1);
        assert_eq!(c.compression_ratio(), 1.2);
        assert_eq!(c.segments(), 2);
    }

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
}
