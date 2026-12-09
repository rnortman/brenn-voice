//! Which of a process's troubles is an operator alert, at what severity and
//! how often.
//!
//! Glue states each trouble it sees as a [`Trouble`] and hands it to
//! [`Policy::take`], with no judgement of its own; the policy answers what
//! the trouble comes to, a [`Told`], and whether an alert is raised for it,
//! or nothing where there is no trouble to tell. The whole decision is here:
//!
//! | Trouble | Kind | Severity | Title | When raised |
//! |---|---|---|---|---|
//! | [`Trouble::Transcription`] | transcriber | warning | `speech-to-text failed: <kind>` | under the hold-down |
//! | [`Trouble::Synthesis`] | synthesiser | warning | `text-to-speech failed: <kind>` | under the hold-down |
//! | [`Trouble::SynthesisShape`] | synthesiser | warning | `text-to-speech failed: shape` | under the hold-down |
//! | [`Trouble::BusDetached`], the first since the last attachment | bus | warning | `the bus was lost` | never; told as kept for the next attachment |
//! | [`Trouble::BusDetached`] with a loss already kept | | | | not told |
//! | [`Trouble::BusAttached`] after a loss | bus | warning | `the bus was lost for <n> s` | under the hold-down |
//! | [`Trouble::BusAttached`] with no loss before it | | | | not told |
//! | [`Trouble::FrontEndDropped`] | front_end | warning | `the front end dropped audio` | once a run |
//! | [`Trouble::CaptureGaps`] | capture | warning | `the capture lost audio` | once a run |
//! | [`Trouble::LinesLost`] | stdout | warning | `stdout can no longer be written` | once a run |
//! | [`Trouble::PlaybackUnderrun`] | playback | warning | `a reply underran` | once a run |
//! | [`Trouble::CheckpointFailed`] | checkpoint | warning | `a checkpoint was not written` | once a run |
//! | [`Trouble::ChipStateNotRead`] | chip_state | warning | `the chip's state was not read` | once a run |
//! | [`Trouble::BrainPublish`] | brain | warning | `publishing to the brain failed: <what>` | under the hold-down |
//! | [`Trouble::BrainSubscription`] | brain | warning | `subscribing to the brain failed` | under the hold-down |
//! | [`Trouble::BrainUnknownChannel`] | brain | warning | `the bus named a channel no route holds` | under the hold-down |
//! | [`Trouble::BusEnded`] | stop | critical | `stopping: the bus attachment ended` | always |
//! | [`Trouble::PipelineEnded`] | stop | critical | `stopping: the turn pipeline ended` | always |
//! | [`Trouble::PlaybackDied`] | stop | critical | `stopping: playback failed` | always |
//! | [`Trouble::CaptureFailed`] | stop | critical | `stopping: capture failed: <reason>` | always |
//! | [`Trouble::RoutingRefused`] | stop | critical | `stopping: routing refused: <reason>` | always |
//! | [`Trouble::PlaybackRefused`] | stop | critical | `stopping: playback failed: <reason>` | always |
//! | [`Trouble::FrontEndGivenUp`] | stop | critical | `stopping: the front end did not keep up` | always |
//! | [`Trouble::RoutingNotRestored`] | stop | critical | `stopping: the routing was not put back` | always |
//! | [`Trouble::Panicked`] | stop | critical | `stopping: a thread panicked` | always |
//! | [`Trouble::Stopped`] | stop | critical | `stopping: exit status <status>` | only when no trouble of kind stop was taken before it; else not told |
//!
//! Each kind has one class, [`Kind::class`]:
//!
//! - [`Class::HeldDown`], for the transcriber, the synthesiser, the bus and
//!   the brain, each kind on its own: a trouble of a kind is raised when no
//!   alert of the kind has been raised, or the last was raised
//!   [`Rules::repeat_after`] or more before it; otherwise it is
//!   [`NotRaised::HeldDown`], counted, and the next alert of the kind states
//!   the count.
//! - [`Class::OncePerRun`], for the front end, the capture, stdout, the
//!   playback, the checkpoints and the chip's state: the first
//!   trouble of the kind is raised, its body's last line saying that later
//!   ones are not; every later one is [`NotRaised::OncePerRun`] and counted,
//!   whatever `repeat_after` is. The policy lives as long as the process, so
//!   a run is the process's.
//! - [`Class::Always`], for the stop kind: a process ends once.
//!
//! An alert that was not sent holds nothing back, whatever its class
//! ([`Policy::unsent`]): the next trouble of its kind is raised. A bus that
//! has ended for good is still raised, though nothing may be left to carry
//! it.
//!
//! The body is lines of text: [`Rules::origin`]; the trouble's detail; when
//! troubles of the kind went unalerted since the last alert, how many; and
//! for a kind alerted once a run, [`ONCE_PER_RUN`]. A trouble not raised is
//! told with the body it would have been raised with. Nothing is cut: the
//! client that raises the alert caps its title and body.
//!
//! A sans-I/O library. It allocates, per trouble, and is not a member of the
//! constrained tier.
//!
//! No prior applies: the policy judges nothing about a person. What it
//! decides is an observation, the [`Told`], for its caller to raise and to
//! state.
//!
//! # Clocks
//!
//! Every `now` is a reading of one monotonic clock from one origin, the
//! caller's, as a [`Duration`]. The policy assumes no reading is before the
//! last, and compares readings only with each other and with
//! [`Rules::repeat_after`], a duration on the same clock. The frame indices
//! a [`Trouble`] carries are the caller's, carried into the body as they
//! are: the policy compares none of them and assumes nothing of their clock.

use std::error::Error;
use std::fmt;
use std::time::Duration;

use bus::{Alert, End, Severity};
use source_failure::Failure;

#[cfg(test)]
mod tests;

/// The body's detail for a [`Trouble::Stopped`].
const STOPPED_DETAIL: &str = "No failure was reported; the process's lines on stdout state it.";

/// The last line of the body of an alert of a kind alerted once a run.
pub const ONCE_PER_RUN: &str = "Later alerts of this kind are not raised until the process restarts; each is a line on its stdout.";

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
    /// The front end dropped blocks between the capture's positions
    /// `since_frame` and `at_frame`: `blocks_queue_full` because its queue
    /// had no free place, `blocks_catching_up` while notices of earlier
    /// events waited before them, `frames` frames in all. The positions and
    /// `frames` are of the caller's capture clock.
    FrontEndDropped {
        since_frame: u64,
        at_frame: u64,
        blocks_queue_full: u64,
        blocks_catching_up: u64,
        frames: u64,
    },
    /// The capture or its recorder lost frames: `gaps` gaps between the
    /// capture's positions `since_frame` and `at_frame`, frame indices of the
    /// caller's capture clock.
    CaptureGaps {
        since_frame: u64,
        at_frame: u64,
        gaps: u64,
    },
    /// The process's stdout can no longer be written: `detail` is the error
    /// the write met.
    LinesLost { detail: String },
    /// A reply underran: `detail` states the play and its count of
    /// underruns, as its line states them.
    PlaybackUnderrun { detail: String },
    /// A checkpoint of the turn pipeline's state was not written to `file`.
    CheckpointFailed { file: String, detail: String },
    /// The chip's state was not read at the session's start, or its read was
    /// cut short.
    ChipStateNotRead { detail: String },
    /// A publish to the brain on `channel` failed; `may_have_landed` says
    /// whether it may have been stored all the same.
    BrainPublish {
        what: Published,
        channel: String,
        detail: String,
        may_have_landed: bool,
    },
    /// A subscription to the brain's `channel` was refused, unavailable or
    /// dropped.
    BrainSubscription { channel: String, detail: String },
    /// The bus named `channel`, which no route holds.
    BrainUnknownChannel { channel: String },
    /// The pipeline's thread ended on a failure, or would not start.
    PipelineEnded { detail: String },
    /// The playback stream died.
    PlaybackDied { detail: String },
    /// The capture failed: `reason` is its line's reason.
    CaptureFailed { reason: String, detail: String },
    /// The chip's routing refused the capture: `reason` is its line's
    /// reason.
    RoutingRefused { reason: String, detail: String },
    /// The playback mixer or device refused before the capture: `reason` is
    /// its line's reason.
    PlaybackRefused { reason: String, detail: String },
    /// The front end was given up as not keeping up with the capture, or its
    /// thread did not end within the stop bound.
    FrontEndGivenUp { detail: String },
    /// The chip's routing was not put back.
    RoutingNotRestored { detail: String },
    /// A thread of the process panicked: its name, the place in the source
    /// and the panic's message, each `None` where it is not known.
    Panicked {
        thread: Option<String>,
        location: Option<String>,
        message: Option<String>,
    },
    /// The process is ending with exit status `status`, not zero.
    Stopped { status: u8 },
}

/// What a publish to the brain that failed was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Published {
    Utterance,
    Wake,
    Interruption,
    Dropped,
    Missed,
    Command,
    Contract,
    Restarted,
}

impl Published {
    /// Its name in a title: `utterance`, `wake`, `interruption`, `dropped`,
    /// `missed`, `command`, `contract` or `restarted`.
    pub fn name(self) -> &'static str {
        match self {
            Published::Utterance => "utterance",
            Published::Wake => "wake",
            Published::Interruption => "interruption",
            Published::Dropped => "dropped",
            Published::Missed => "missed",
            Published::Command => "command",
            Published::Contract => "contract",
            Published::Restarted => "restarted",
        }
    }
}

/// The kinds a limit and a line name. Each kind's hold is at its
/// discriminant; `Stop` is the last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Transcriber,
    Synthesiser,
    Bus,
    Brain,
    FrontEnd,
    Capture,
    Stdout,
    Playback,
    Checkpoint,
    ChipState,
    Stop,
}

/// How many kinds there are.
const KINDS: usize = Kind::Stop as usize + 1;

impl Kind {
    /// The kind's name in a line: `transcriber`, `synthesiser`, `bus`,
    /// `brain`, `front_end`, `capture`, `stdout`, `playback`, `checkpoint`,
    /// `chip_state` or `stop`.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Transcriber => "transcriber",
            Kind::Synthesiser => "synthesiser",
            Kind::Bus => "bus",
            Kind::Brain => "brain",
            Kind::FrontEnd => "front_end",
            Kind::Capture => "capture",
            Kind::Stdout => "stdout",
            Kind::Playback => "playback",
            Kind::Checkpoint => "checkpoint",
            Kind::ChipState => "chip_state",
            Kind::Stop => "stop",
        }
    }

    /// How often the kind is alerted.
    pub fn class(self) -> Class {
        match self {
            Kind::Transcriber | Kind::Synthesiser | Kind::Bus | Kind::Brain => Class::HeldDown,
            Kind::FrontEnd
            | Kind::Capture
            | Kind::Stdout
            | Kind::Playback
            | Kind::Checkpoint
            | Kind::ChipState => Class::OncePerRun,
            Kind::Stop => Class::Always,
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// How often a kind is alerted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// A service's trouble: no more often than [`Rules::repeat_after`].
    HeldDown,
    /// Something that should not happen while the process runs on: once a
    /// run.
    OncePerRun,
    /// A stop: every one.
    Always,
}

/// Why a trouble told is not raised as an alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotRaised {
    /// Its kind was alerted less than [`Rules::repeat_after`] before it.
    HeldDown,
    /// Its kind is alerted once a run, and has been.
    OncePerRun,
    /// A loss of the bus, alerted when the bus attaches again.
    AtNextAttach,
}

impl NotRaised {
    /// The reason's name in a line: `held_down`, `once_per_run` or
    /// `at_next_attach`.
    pub fn name(self) -> &'static str {
        match self {
            NotRaised::HeldDown => "held_down",
            NotRaised::OncePerRun => "once_per_run",
            NotRaised::AtNextAttach => "at_next_attach",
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

/// What one trouble comes to, and whether an alert is raised for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    pub kind: Kind,
    /// The alert as it is raised, or as it would have been.
    pub alert: Alert,
    /// Troubles of this kind taken since the last alert of it and not
    /// alerted, this one not among them.
    pub earlier: u32,
    /// `None`: raise it.
    pub not_raised: Option<NotRaised>,
}

/// One kind's limit.
#[derive(Debug, Clone, Copy, Default)]
struct Hold {
    /// When the kind was last raised; `None` when never, or when the last
    /// raised was not sent.
    said: Option<Duration>,
    /// Troubles of the kind not alerted since it was last raised.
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
    holds: [Hold; KINDS],
    loss: Option<Loss>,
    stopping: bool,
}

/// What one trouble comes to before its kind's limit.
struct Said {
    kind: Kind,
    severity: Severity,
    title: String,
    detail: String,
    /// A loss of the bus kept for the next attachment, which no limit is
    /// asked of.
    kept: bool,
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
            holds: [Hold::default(); KINDS],
            loss: None,
            stopping: false,
        })
    }

    /// Take one trouble at `now` and answer what it comes to and whether to
    /// raise it, or `None` where there is no trouble to tell: an attachment
    /// with no loss before it, a loss while one is already kept, and a
    /// [`Trouble::Stopped`] after a stop was taken.
    pub fn take(&mut self, trouble: &Trouble, now: Duration) -> Option<Told> {
        let said = self.say(trouble, now)?;
        let class = said.kind.class();
        let hold = &mut self.holds[said.kind.index()];
        let not_raised = if said.kept {
            Some(NotRaised::AtNextAttach)
        } else {
            match (class, hold.said) {
                (Class::HeldDown, Some(last))
                    if now.saturating_sub(last) < self.rules.repeat_after =>
                {
                    Some(NotRaised::HeldDown)
                }
                (Class::OncePerRun, Some(_)) => Some(NotRaised::OncePerRun),
                _ => None,
            }
        };
        let earlier = hold.unalerted;
        match not_raised {
            None => {
                hold.said = Some(now);
                hold.unalerted = 0;
                hold.carried = earlier;
            }
            Some(NotRaised::AtNextAttach) => {}
            Some(NotRaised::HeldDown | NotRaised::OncePerRun) => {
                hold.unalerted = hold.unalerted.saturating_add(1);
            }
        }
        let mut body = format!("{}\n{}", self.rules.origin, said.detail);
        if earlier != 0 {
            body.push_str(&format!(
                "\n{earlier} more of this kind since the last alert were not alerted."
            ));
        }
        if class == Class::OncePerRun {
            body.push('\n');
            body.push_str(ONCE_PER_RUN);
        }
        Some(Told {
            kind: said.kind,
            alert: Alert {
                severity: said.severity,
                title: said.title,
                body,
            },
            earlier,
            not_raised,
        })
    }

    /// The alert last raised of `kind` was not sent: the next trouble of the
    /// kind is raised, whatever the kind's class, and counts among those not
    /// alerted this one and the troubles this one counted.
    pub fn unsent(&mut self, kind: Kind) {
        let hold = &mut self.holds[kind.index()];
        hold.said = None;
        hold.unalerted = hold
            .unalerted
            .saturating_add(hold.carried)
            .saturating_add(1);
        hold.carried = 0;
    }

    /// What `trouble` says, before its kind's limit, after keeping what it
    /// leaves for a later one; `None` where there is no trouble to tell.
    fn say(&mut self, trouble: &Trouble, now: Duration) -> Option<Said> {
        let warning = |kind, title: String, detail: &str| Said {
            kind,
            severity: Severity::Warning,
            title,
            detail: detail.to_owned(),
            kept: false,
        };
        let stop = |title: String, detail: String| Said {
            kind: Kind::Stop,
            severity: Severity::Critical,
            title,
            detail,
            kept: false,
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
                if self.loss.is_some() {
                    return None;
                }
                self.loss = Some(Loss {
                    at: now,
                    detail: detail.clone(),
                });
                Said {
                    kept: true,
                    ..warning(Kind::Bus, "the bus was lost".to_owned(), detail)
                }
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
            Trouble::FrontEndDropped {
                since_frame,
                at_frame,
                blocks_queue_full,
                blocks_catching_up,
                frames,
            } => warning(
                Kind::FrontEnd,
                "the front end dropped audio".to_owned(),
                &format!(
                    "{blocks} blocks, {frames} frames, dropped between capture frames \
                     {since_frame} and {at_frame}: {blocks_queue_full} with the queue full, \
                     {blocks_catching_up} while catching up. The front end is not keeping \
                     up with the capture.",
                    blocks = blocks_queue_full.saturating_add(*blocks_catching_up),
                ),
            ),
            Trouble::CaptureGaps {
                since_frame,
                at_frame,
                gaps,
            } => warning(
                Kind::Capture,
                "the capture lost audio".to_owned(),
                &format!(
                    "{gaps} gaps between capture frames {since_frame} and {at_frame}; \
                     each is a capture_gap line."
                ),
            ),
            Trouble::LinesLost { detail } => warning(
                Kind::Stdout,
                "stdout can no longer be written".to_owned(),
                detail,
            ),
            Trouble::PlaybackUnderrun { detail } => {
                warning(Kind::Playback, "a reply underran".to_owned(), detail)
            }
            Trouble::CheckpointFailed { file, detail } => warning(
                Kind::Checkpoint,
                "a checkpoint was not written".to_owned(),
                &format!("{file}: {detail}"),
            ),
            Trouble::ChipStateNotRead { detail } => warning(
                Kind::ChipState,
                "the chip's state was not read".to_owned(),
                detail,
            ),
            Trouble::BrainPublish {
                what,
                channel,
                detail,
                may_have_landed,
            } => warning(
                Kind::Brain,
                format!("publishing to the brain failed: {}", what.name()),
                &format!(
                    "on {channel}: {detail}; {}",
                    if *may_have_landed {
                        "it may have landed"
                    } else {
                        "it did not land"
                    }
                ),
            ),
            Trouble::BrainSubscription { channel, detail } => warning(
                Kind::Brain,
                "subscribing to the brain failed".to_owned(),
                &format!("on {channel}: {detail}"),
            ),
            Trouble::BrainUnknownChannel { channel } => warning(
                Kind::Brain,
                "the bus named a channel no route holds".to_owned(),
                &format!("the channel: {channel}"),
            ),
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
            Trouble::RoutingRefused { reason, detail } => stop(
                format!("stopping: routing refused: {reason}"),
                detail.clone(),
            ),
            Trouble::PlaybackRefused { reason, detail } => stop(
                format!("stopping: playback failed: {reason}"),
                detail.clone(),
            ),
            Trouble::FrontEndGivenUp { detail } => stop(
                "stopping: the front end did not keep up".to_owned(),
                detail.clone(),
            ),
            Trouble::RoutingNotRestored { detail } => stop(
                "stopping: the routing was not put back".to_owned(),
                detail.clone(),
            ),
            Trouble::Panicked {
                thread,
                location,
                message,
            } => stop(
                "stopping: a thread panicked".to_owned(),
                panicked_detail(thread.as_deref(), location.as_deref(), message.as_deref()),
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

/// The body's detail for a [`Trouble::Panicked`]: which thread panicked,
/// where and with what message, each part left out where it is not known.
fn panicked_detail(thread: Option<&str>, location: Option<&str>, message: Option<&str>) -> String {
    let mut detail = match thread {
        Some(name) => format!("thread {name:?} panicked"),
        None => "an unnamed thread panicked".to_owned(),
    };
    if let Some(at) = location {
        detail.push_str(&format!(" at {at}"));
    }
    match message {
        Some(message) => detail.push_str(&format!(": {message}")),
        None => detail.push_str("; its message is not text"),
    }
    detail
}
