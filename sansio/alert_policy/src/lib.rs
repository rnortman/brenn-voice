//! Which of a process's troubles is an operator alert, at what severity and
//! how often.
//!
//! Glue states each trouble it sees as a [`Trouble`] and hands it to
//! [`Policy::take`], with no judgement of its own; the policy answers the
//! [`Raise`] to make, or nothing. The whole decision is here:
//!
//! | Trouble | Kind | Severity | Title | When said |
//! |---|---|---|---|---|
//! | [`Trouble::Transcription`] | transcriber | warning | `speech-to-text failed: <kind>` | under the hold-down |
//! | [`Trouble::Synthesis`] | synthesiser | warning | `text-to-speech failed: <kind>` | under the hold-down |
//! | [`Trouble::SynthesisShape`] | synthesiser | warning | `text-to-speech failed: shape` | under the hold-down |
//! | [`Trouble::BusDetached`] | bus | | | never; the first loss since the last attachment is kept |
//! | [`Trouble::BusAttached`] after a loss | bus | warning | `the bus was lost for <n> s` | under the hold-down |
//! | [`Trouble::BusAttached`] with no loss before it | | | | never |
//! | [`Trouble::BusEnded`] | stop | critical | `stopping: the bus attachment ended` | always |
//! | [`Trouble::PipelineEnded`] | stop | critical | `stopping: the turn pipeline ended` | always |
//! | [`Trouble::PlaybackDied`] | stop | critical | `stopping: playback failed` | always |
//! | [`Trouble::CaptureFailed`] | stop | critical | `stopping: capture failed: <reason>` | always |
//! | [`Trouble::Stopped`] | stop | critical | `stopping: exit status <status>` | only when no trouble of kind stop was taken before it |
//!
//! The hold-down, for the transcriber, the synthesiser and the bus, each kind
//! on its own: a trouble of a kind is said when no alert of the kind has been
//! said, or the last was said [`Rules::repeat_after`] or more before it;
//! otherwise it is counted and the next alert of the kind states the count.
//! The stop kind has no hold-down: a process ends once. A bus that has ended
//! for good is still said, though nothing may be left to carry it.
//!
//! The body is lines of text: [`Rules::origin`]; the trouble's detail; and,
//! when troubles of the kind went unalerted since the last alert, how many.
//! Nothing is cut: the client that raises the alert caps its title and body.
//!
//! A sans-I/O library. It allocates, per trouble, and is not a member of the
//! constrained tier.
//!
//! No prior applies: the policy judges nothing about a person. What it
//! decides is an observation, the [`Raise`], for its caller to raise and to
//! state.
//!
//! # Clocks
//!
//! Every `now` is a reading of one monotonic clock from one origin, the
//! caller's, as a [`Duration`]. The policy assumes no reading is before the
//! last, and compares readings only with each other and with
//! [`Rules::repeat_after`], a duration on the same clock. No frame, frame
//! index or stream passes through it.

use std::error::Error;
use std::fmt;
use std::time::Duration;

use bus::{Alert, End, Severity};
use source_failure::Failure;

#[cfg(test)]
mod tests;

/// The body's detail for a [`Trouble::Stopped`].
const STOPPED_DETAIL: &str = "No failure was reported; the process's lines on stdout state it.";

/// A trouble of a process, as the glue that saw it states it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// A transcription failed.
    Transcription(Failure),
    /// The speech service failed to make a text into speech.
    Synthesis(Failure),
    /// The speech service answered with frames that are not for the stream.
    SynthesisShape { detail: String },
    /// The bus attachment dropped; reconnection is under way.
    BusDetached { detail: String },
    /// The bus attachment is live, for the first time or again.
    BusAttached,
    /// The bus attachment is over for good.
    BusEnded(End),
    /// The pipeline's thread ended on a failure.
    PipelineEnded { detail: String },
    /// The playback stream died.
    PlaybackDied { detail: String },
    /// The capture failed: `reason` is its line's reason.
    CaptureFailed { reason: String, detail: String },
    /// The process is ending with exit status `status`, not zero.
    Stopped { status: u8 },
}

/// The kinds a hold-down and a line name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Transcriber,
    Synthesiser,
    Bus,
    Stop,
}

impl Kind {
    /// The kind's name in a line: `transcriber`, `synthesiser`, `bus` or
    /// `stop`.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Transcriber => "transcriber",
            Kind::Synthesiser => "synthesiser",
            Kind::Bus => "bus",
            Kind::Stop => "stop",
        }
    }

    fn index(self) -> usize {
        match self {
            Kind::Transcriber => 0,
            Kind::Synthesiser => 1,
            Kind::Bus => 2,
            Kind::Stop => 3,
        }
    }
}

/// What a policy is built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rules {
    /// Who is in trouble, the first line of every body.
    pub origin: String,
    /// The least time between two alerts of one kind, on the clock of every
    /// `now`. Zero says every trouble.
    pub repeat_after: Duration,
}

/// Why rules make no policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidRules {
    /// The origin trims to nothing.
    BlankOrigin,
}

impl fmt::Display for InvalidRules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvalidRules::BlankOrigin => f.write_str("an alert's origin must name someone"),
        }
    }
}

impl Error for InvalidRules {}

/// One alert the policy says is to be raised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raise {
    pub kind: Kind,
    pub alert: Alert,
    /// Troubles of this kind taken since the last alert of it and not
    /// alerted.
    pub earlier: u32,
}

/// One kind's hold-down.
#[derive(Debug, Clone, Copy, Default)]
struct Hold {
    /// When the kind was last said; `None` when never, or when the last said
    /// was not sent.
    said: Option<Duration>,
    /// Troubles of the kind not alerted since it was last said.
    unalerted: u32,
    /// The count the alert last said of the kind carried, for
    /// [`Policy::unsent`] to put back.
    carried: u32,
}

/// The first loss of the bus since its last attachment.
#[derive(Debug, Clone)]
struct Loss {
    at: Duration,
    detail: String,
}

/// The decision, with what it remembers: each kind's last alert and count,
/// the bus's loss under way, and whether the process has said why it stops.
#[derive(Debug, Clone)]
pub struct Policy {
    rules: Rules,
    holds: [Hold; 4],
    loss: Option<Loss>,
    stopping: bool,
}

/// What one trouble comes to before the hold-down.
struct Said {
    kind: Kind,
    severity: Severity,
    title: String,
    detail: String,
}

impl Policy {
    /// A policy with nothing said yet. Refuses an `origin` that trims to
    /// nothing.
    pub fn new(rules: Rules) -> Result<Policy, InvalidRules> {
        if rules.origin.trim().is_empty() {
            return Err(InvalidRules::BlankOrigin);
        }
        Ok(Policy {
            rules,
            holds: [Hold::default(); 4],
            loss: None,
            stopping: false,
        })
    }

    /// Take one trouble at `now` and answer the alert to raise for it, or
    /// `None`.
    pub fn take(&mut self, trouble: &Trouble, now: Duration) -> Option<Raise> {
        let said = self.say(trouble, now)?;
        let hold = &mut self.holds[said.kind.index()];
        let held = match hold.said {
            Some(last) if said.kind != Kind::Stop => {
                now.saturating_sub(last) < self.rules.repeat_after
            }
            _ => false,
        };
        if held {
            hold.unalerted = hold.unalerted.saturating_add(1);
            return None;
        }
        let earlier = hold.unalerted;
        hold.said = Some(now);
        hold.unalerted = 0;
        hold.carried = earlier;
        let mut body = format!("{}\n{}", self.rules.origin, said.detail);
        if earlier != 0 {
            body.push_str(&format!(
                "\n{earlier} more of this kind since the last alert were not alerted."
            ));
        }
        Some(Raise {
            kind: said.kind,
            alert: Alert {
                severity: said.severity,
                title: said.title,
                body,
            },
            earlier,
        })
    }

    /// The alert last said of `kind` was not sent: the next trouble of the
    /// kind is said, and counts among those not alerted this one and the
    /// troubles this one counted.
    pub fn unsent(&mut self, kind: Kind) {
        let hold = &mut self.holds[kind.index()];
        hold.said = None;
        hold.unalerted = hold
            .unalerted
            .saturating_add(hold.carried)
            .saturating_add(1);
        hold.carried = 0;
    }

    /// What `trouble` says, before the hold-down; `None` for a trouble that
    /// is never said, after keeping what it leaves for a later one.
    fn say(&mut self, trouble: &Trouble, now: Duration) -> Option<Said> {
        let warning = |kind, title: String, detail: &str| Said {
            kind,
            severity: Severity::Warning,
            title,
            detail: detail.to_owned(),
        };
        let stop = |title: String, detail: String| Said {
            kind: Kind::Stop,
            severity: Severity::Critical,
            title,
            detail,
        };
        let said = match trouble {
            Trouble::Transcription(failure) => warning(
                Kind::Transcriber,
                format!("speech-to-text failed: {}", failure.kind.name()),
                &failure.detail,
            ),
            Trouble::Synthesis(failure) => warning(
                Kind::Synthesiser,
                format!("text-to-speech failed: {}", failure.kind.name()),
                &failure.detail,
            ),
            Trouble::SynthesisShape { detail } => warning(
                Kind::Synthesiser,
                "text-to-speech failed: shape".to_owned(),
                detail,
            ),
            Trouble::BusDetached { detail } => {
                if self.loss.is_none() {
                    self.loss = Some(Loss {
                        at: now,
                        detail: detail.clone(),
                    });
                }
                return None;
            }
            Trouble::BusAttached => {
                let loss = self.loss.take()?;
                let seconds = now.saturating_sub(loss.at).as_secs();
                warning(
                    Kind::Bus,
                    format!("the bus was lost for {seconds} s"),
                    &loss.detail,
                )
            }
            Trouble::BusEnded(end) => stop(
                "stopping: the bus attachment ended".to_owned(),
                end.to_string(),
            ),
            Trouble::PipelineEnded { detail } => stop(
                "stopping: the turn pipeline ended".to_owned(),
                detail.clone(),
            ),
            Trouble::PlaybackDied { detail } => {
                stop("stopping: playback failed".to_owned(), detail.clone())
            }
            Trouble::CaptureFailed { reason, detail } => stop(
                format!("stopping: capture failed: {reason}"),
                detail.clone(),
            ),
            Trouble::Stopped { status } => {
                if self.stopping {
                    return None;
                }
                stop(
                    format!("stopping: exit status {status}"),
                    STOPPED_DETAIL.to_owned(),
                )
            }
        };
        if said.kind == Kind::Stop {
            self.stopping = true;
        }
        Some(said)
    }
}
