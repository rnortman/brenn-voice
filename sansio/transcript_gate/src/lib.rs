//! The transcript gate: whether a transcribed utterance becomes a turn.
//!
//! - [`Figures`] are the rule as data and [`Rule`] its validated form.
//!   [`Figures::PORTED`] is the legacy host's.
//! - [`decide`] takes an utterance with its transcript or the transcriber's
//!   failure and says a [`Decision`]: the utterance's [`Provenance`] and a
//!   [`Verdict`]: dispatch, a notice the device answers itself, or decline
//!   with its [`Reason`].
//!
//! # The rule
//!
//! In order:
//!
//! 1. a failure is [`Verdict::Notice`], with its kind, where
//!    `notice_failed_wake` is on and the utterance's provenance is
//!    [`Provenance::Wake`], and is declined [`Reason::Failed`], with its kind,
//!    otherwise. Every kind counts;
//! 2. a transcript whose text trims to nothing is declined [`Reason::Empty`],
//!    whatever its confidence says;
//! 3. a transcript with a confidence whose `no_speech_prob` is above
//!    `no_speech_max`, or whose `avg_logprob` is below `avg_logprob_min` when
//!    that is given, is declined [`Reason::LowConfidence`] with both figures.
//!    Both bounds are exclusive: a figure equal to its bound passes;
//! 4. anything else is dispatched. A transcript with no confidence is
//!    dispatched: its source gave none to judge by.
//!
//! The verdict depends on the provenance in rule 1 alone. The decision
//! carries it, because a decline is answered by provenance (a wake's wait
//! given back, or a listen window), and so that a provenance is classified in
//! this one place. The three provenances are of the opening of the window the
//! utterance was heard in: a wake's, a listen request's, and a barge's,
//! speech that cut the device's own reply with no wake word. An utterance
//! heard in a window given back keeps the provenance of the window it was
//! given back to: one given back to a grant is a wake's.
//!
//! An utterance's `over_playback`, whether the device's own playback played
//! over it, passes with the utterance and bears on no verdict.
//!
//! # Clocks
//!
//! The gate reads no frame. The utterance's envelope passes to the decision
//! as it came: a stream key and a span of that stream's clock in one epoch,
//! which the gate neither reads nor compares, and which its caller addresses
//! as it addresses the utterance. A figure, a provenance and a verdict are on
//! no clock. Nothing here depends on whether frames are missing.
//!
//! # Allocation
//!
//! None: the rule and the decision are plain `Copy` data, and the gate holds
//! no state.

use std::fmt;

use brenn_stage::Message;
use transcript::{Failure, FailureKind, Transcript};
use utterance_capture::{Opening, Utterance};

/// The rule, as data. Probabilities and log-probabilities are on no clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Figures {
    /// A transcript whose `no_speech_prob` is above this is declined.
    pub no_speech_max: f32,
    /// When given, a transcript whose `avg_logprob` is below it is declined.
    pub avg_logprob_min: Option<f32>,
    /// Whether a failed transcription of a wake's utterance becomes a turn
    /// the device answers itself, [`Verdict::Notice`], rather than a decline.
    pub notice_failed_wake: bool,
}

impl Figures {
    /// The legacy host's rule: `no_speech_max` 0.2, no floor on
    /// `avg_logprob`, a failed wake declined.
    pub const PORTED: Figures = Figures {
        no_speech_max: 0.2,
        avg_logprob_min: None,
        notice_failed_wake: false,
    };
}

/// Why [`Rule::new`] refused.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InvalidRule {
    /// `no_speech_max` is not finite or is outside [0, 1].
    NoSpeechMax(f32),
    /// `avg_logprob_min` is not finite or is above zero.
    AvgLogprobMin(f32),
}

impl fmt::Display for InvalidRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvalidRule::NoSpeechMax(v) => {
                write!(f, "no_speech_max {v} is not a probability in [0, 1]")
            }
            InvalidRule::AvgLogprobMin(v) => {
                write!(
                    f,
                    "avg_logprob_min {v} is not a finite figure at or below 0"
                )
            }
        }
    }
}

impl std::error::Error for InvalidRule {}

/// The rule, validated.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rule {
    figures: Figures,
}

impl Rule {
    /// The rule of `figures`. Refuses a `no_speech_max` that is not finite or
    /// is outside [0, 1], and an `avg_logprob_min` that is not finite or is
    /// above zero. A `no_speech_max` of 1 declines on no `no_speech_prob`.
    pub fn new(figures: Figures) -> Result<Rule, InvalidRule> {
        let max = figures.no_speech_max;
        if !(0.0..=1.0).contains(&max) {
            return Err(InvalidRule::NoSpeechMax(max));
        }
        if let Some(min) = figures.avg_logprob_min
            && !(min.is_finite() && min <= 0.0)
        {
            return Err(InvalidRule::AvgLogprobMin(min));
        }
        Ok(Rule { figures })
    }

    /// The figures.
    pub fn figures(&self) -> Figures {
        self.figures
    }
}

/// What opened the window an utterance was heard in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provenance {
    /// A granted address: the wake word.
    Wake,
    /// A request to listen after a turn's reply or an announcement.
    Listen,
    /// Speech that cut the device's own reply, with no wake word.
    Barge,
}

/// Whether an utterance becomes a turn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    /// It does.
    Dispatch,
    /// It becomes a turn with no dispatch, which the device closes with a
    /// notice: a wake's utterance the transcriber failed on, in the way
    /// named.
    Notice(FailureKind),
    /// It does not, and why.
    Decline(Reason),
}

/// Why an utterance was declined.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reason {
    /// The transcriber failed, in the way named.
    Failed(FailureKind),
    /// The text trims to nothing.
    Empty,
    /// The transcript's confidence passed a bound: its two figures.
    LowConfidence {
        /// The confidence's `no_speech_prob`.
        no_speech_prob: f32,
        /// The confidence's `avg_logprob`.
        avg_logprob: f32,
    },
}

/// The gate's decision on one utterance. Stamped with the utterance's
/// stream and span.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decision {
    /// What opened the utterance's window.
    pub provenance: Provenance,
    /// Whether it becomes a turn.
    pub verdict: Verdict,
}

/// The decision on `utterance`, which was `heard` as a transcript or a
/// failure, under `rule`. The decision's envelope is the utterance's,
/// unchanged.
// TODO(transcript-gate-own-playback-provenances): speech over the device's
// own playback that cut nothing is an utterance no opening produces, so it is
// no provenance.
pub fn decide(
    rule: &Rule,
    utterance: &Message<Utterance>,
    heard: Result<&Transcript, &Failure>,
) -> Message<Decision> {
    let provenance = match utterance.body.opening {
        Opening::Grant { .. } => Provenance::Wake,
        Opening::Listen => Provenance::Listen,
        Opening::Barge => Provenance::Barge,
    };
    let verdict = match heard {
        Err(failure) if rule.figures.notice_failed_wake && provenance == Provenance::Wake => {
            Verdict::Notice(failure.kind)
        }
        Err(failure) => Verdict::Decline(Reason::Failed(failure.kind)),
        Ok(transcript) if transcript.text.trim().is_empty() => Verdict::Decline(Reason::Empty),
        Ok(transcript) => match transcript.confidence {
            Some(c)
                if c.no_speech_prob() > rule.figures.no_speech_max
                    || rule
                        .figures
                        .avg_logprob_min
                        .is_some_and(|min| c.avg_logprob() < min) =>
            {
                Verdict::Decline(Reason::LowConfidence {
                    no_speech_prob: c.no_speech_prob(),
                    avg_logprob: c.avg_logprob(),
                })
            }
            _ => Verdict::Dispatch,
        },
    };
    Message {
        stream: utterance.stream,
        span: utterance.span,
        body: Decision {
            provenance,
            verdict,
        },
    }
}

#[cfg(test)]
mod tests;
