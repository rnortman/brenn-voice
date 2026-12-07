//! The turn ledger: the one open turn, from the utterance that begins it to
//! the end of its reply's audio.
//!
//! One state value, [`Ledger`], with no I/O. It takes each thing it is told
//! through one operation and says what follows through a `said` closure: the
//! requests it makes of other pieces by way of glue, the lifecycle of a turn
//! for the record and for consumers outside the repository, and the replies it
//! drops. It reads no clock, mints no randomness and calls nothing. Its state
//! is `Clone`, and a clone continues exactly as the original.
//!
//! - A granted address asks for the wake nudge ([`Said::Nudge`]); a granted
//!   command asks for its message to be published ([`Said::Command`]).
//! - Capture's utterance is held until it is settled, then asked to be
//!   transcribed ([`Said::Transcribe`]).
//! - The gate's dispatch begins a turn: [`Said::Started`] and
//!   [`Said::Dispatch`]. Its notice, a wake that could not be transcribed,
//!   begins a turn with no dispatch, whose brain's part is over at once
//!   ([`Answer::Untranscribed`]) and which asks for its notice to be said.
//!   Either, while a turn is open, ends that turn, superseded.
//! - Each reply taken is a [`Said::Segment`] and, when it has speech, a
//!   [`Said::Say`]. The brain's part ends with [`Said::Answered`], and after
//!   a failure a notice is asked to be said.
//! - What became of each thing asked to be said comes back through
//!   [`Ledger::voice`]; the playback reference's blocks through
//!   [`Ledger::reference`]. A turn whose brain's part is over and whose speech
//!   is all settled ends once the reference has been quiet for
//!   [`Config::quiet_frames`], or after [`Config::audible_wait`]:
//!   [`Said::Horizon`], [`Said::Ended`] and, when the reply asked for it and
//!   all of it played whole, [`Said::Listen`].
//! - A turn's reply is in progress from the first thing it asks to be said
//!   until everything asked is settled with the brain's part over, or it is
//!   interrupted: [`Said::ReplyOver`]. An interruption is taken through
//!   [`Ledger::interrupted`], and a dispatch that supersedes a turn whose
//!   reply is in progress interrupts it and asks for its speech to be cut
//!   ([`Said::Cut`]). When an interrupted turn ends, how much of its reply
//!   was heard is estimated, and the next dispatch carries the estimate, or
//!   it is said alone ([`Said::Interruption`]).
//!
//! Not a `brenn_stage` stage: it reads no frame and consumes no span in
//! order. It allocates, and is not in the constrained tier.
//!
//! # Saved state
//!
//! [`Ledger::save`] writes the ledger's state to bytes by
//! `brenn_stage::saved`'s rules: the count of turns minted, the utterance
//! held, the open turn whole and the estimate waiting. [`Ledger::restore`]
//! reads them into a ledger built from a configuration, which then continues
//! exactly as the saved one would where the configuration is the saved one's.
//! The configuration is not saved: restored under another, its tag mints the
//! next token and its waits and `quiet_frames` rule from there on, over a turn
//! the saved configuration began.
//!
//! # Clocks
//!
//! - `now`, handed to [`Ledger::decided`], [`Ledger::reply`],
//!   [`Ledger::send_failed`], [`Ledger::voice`] and [`Ledger::time`], is a
//!   reading of one monotonic clock of the host that runs the ledger, a
//!   [`Duration`] from an origin its caller keeps: the clock the brain link
//!   is handed. The waits of [`Config`] and every `waited` are durations on
//!   it. The ledger compares readings only with each other. Every operation that takes `now`
//!   and does not refuse does first what [`Ledger::time`] does with it, so
//!   what a reading decides does not depend on whether glue called `time`
//!   with it first. A reading handed to `time` alone can start a wait
//!   with nothing said, and `time` says whether it kept it; in a replay glue
//!   hands the recorded readings, which hold every one kept.
//! - The reference stream's frames: [`Config::quiet_frames`], the count of
//!   inactive frames and a turn's audible span are frames of that stream's
//!   clock in one epoch. The ledger adds the lengths of consecutive blocks;
//!   a figure in seconds for `quiet_frames` is at that clock's nominal rate.
//! - What was heard of a play: frames of the reference stream's clock,
//!   summed within and across epochs and read at the `reference_hz` handed
//!   to [`Ledger::new`], that stream's nominal rate and the only rate the
//!   ledger reads. A play's `length` ([`Voice::Started`]) is a count of the
//!   playback device's frames at that stream's nominal rate, stated by
//!   whoever plays, as a duration. The two are set beside each other only as
//!   nominal durations in one estimate; no index of one clock is compared
//!   with one of the other, and the error is the two clocks' drift over one
//!   reply. A play's heard frames run from the first active block handed
//!   after its `Started`: the gap from one active block to the next is
//!   counted only where both were counted for the same play, in one stream
//!   and epoch, and an active block handed before a play's `Started` is not
//!   that play's, so the estimate understates by any such.
//! - [`Config::interruption_wait`] is on the clock of `now`.
//! - The addresses of grants and utterances are carried and compared for
//!   equality only; no index of one is set beside an index of another, and
//!   none is set beside the reference's. The ledger takes the gate's
//!   decisions as arriving in the order capture said their utterances, at
//!   most one for each ([`Ledger::decided`]).
//! - A token, a route, a count of things said and a segment index are on no
//!   clock.
//! - A [`Level`] handed to [`Ledger::decided`] is checked to hold finite
//!   numbers and is otherwise carried as handed: its age is its measurer's
//!   statement, in milliseconds, and the ledger neither ages it nor sets it
//!   beside any reading or index.
//! - Where frames are missing: a discontinuity of the reference is told with
//!   [`Ledger::reference_lost`], after which the inactive count starts again,
//!   `audible_wait` still bounds the turn, and the next active block adds its
//!   own length only to what was heard of whichever play it is counted for; a discontinuity of a stream an
//!   utterance is on is capture's to say, as a closed window, and the ledger
//!   holds no index of it.

use std::fmt;
use std::num::NonZeroU32;
use std::time::Duration;

use brain_codec::{
    Answers, Command, Interrupted, Interruption, Level, Reply, TurnRef, VolumeState,
};
use brenn_acoustics::activity::Block;
use brenn_stage::{Address, Addressed, Span, StreamKey};
use transcript_gate::{Decision, Provenance, Verdict};
use utterance_capture::{Settled, Utterance, Withdrawn};
use wake_arbiter::Sourced;
use wake_claim::Direction;
use wake_policy::Meaning;

mod saving;
#[cfg(test)]
mod tests;

/// The most segments one turn takes: a chain this long is a runaway either
/// way, and the one that reaches it ends the brain's part
/// [`Answer::Capped`] whatever it promised.
pub const MOST_CONTINUATIONS: u32 = 16;

/// The longest [`Config::tag`], in bytes.
pub const MOST_TAG_BYTES: usize = 8;

// The longest token minted, a tag, `-` and a `u64` in decimal, is a TurnRef's
// length.
const _: () = assert!(MOST_TAG_BYTES + 1 + 20 <= brain_codec::MAX_TURN_REF_BYTES);

/// Whether `tag` is one [`Ledger::new`] takes as [`Config::tag`]: a
/// [`TurnRef`] of at most [`MOST_TAG_BYTES`] bytes.
pub fn is_tag(tag: &str) -> bool {
    tag.len() <= MOST_TAG_BYTES && TurnRef::new(tag).is_ok()
}

/// The ledger's configuration. No default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The pod's name, put in every utterance and command body. Text the
    /// caller supplies.
    pub pod: String,
    /// The room's name, put in every utterance and command body. Text the
    /// caller supplies.
    pub room: String,
    /// This run of the ledger: a [`TurnRef`] of at most [`MOST_TAG_BYTES`]
    /// bytes. A turn's token is `<tag>-<n>`, `n`
    /// counting from 1. Minted by whoever starts the process, differing from
    /// run to run, so a reply to a turn of an earlier run names no turn of
    /// this one.
    pub tag: String,
    /// How long a turn waits for its first reply, from the dispatch; above
    /// zero, on the clock of `now`.
    pub response_wait: Duration,
    /// How long a turn waits for each promised continuation, from the reply
    /// that promised it; above zero, on the clock of `now`.
    pub continuation_wait: Duration,
    /// How many consecutive inactive frames of the reference end a turn's
    /// audio, once everything it asked to be said is settled; at least 1.
    /// Frames of the reference stream's clock. It must exceed the longest
    /// pause inside one play.
    pub quiet_frames: u64,
    /// The longest a turn whose speech is all settled waits for
    /// `quiet_frames`, on the clock of `now`; above zero. Bounds a reference
    /// that is not fed, stalls or breaks.
    pub audible_wait: Duration,
    /// The longest an estimate of an interrupted reply waits for a decision
    /// to carry it, from the first reading after the interrupted turn ended;
    /// above zero, on the clock of `now`. It must exceed the longest a
    /// command can take from the wake to its decision.
    pub interruption_wait: Duration,
}

/// Why [`Ledger::new`] refused a [`Config`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidConfig {
    /// A tag that is not a [`TurnRef`] or is longer than [`MOST_TAG_BYTES`].
    Tag { tag: String },
    /// A wait of zero, named by its field.
    Wait { field: &'static str },
    /// `quiet_frames` of zero.
    QuietFrames,
}

impl fmt::Display for InvalidConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvalidConfig::Tag { tag } => write!(
                f,
                "tag {tag:?} is not a turn token of at most {MOST_TAG_BYTES} bytes"
            ),
            InvalidConfig::Wait { field } => write!(f, "{field} is zero"),
            InvalidConfig::QuietFrames => f.write_str("quiet_frames is zero"),
        }
    }
}

impl std::error::Error for InvalidConfig {}

/// Why an operation was refused. A refusal changes nothing and says nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Misuse {
    /// A withdrawal or a settle naming another address than the utterance
    /// held, or one with none held.
    NotHeld,
    /// A dispatch with no text, or text that trims to nothing.
    NoText,
    /// A play reported over for the open turn when everything it asked to be
    /// said is already settled, or a play reported started that the open
    /// turn never asked for or whose start was already reported.
    Unasked,
    /// A dispatch handed a volume state holding a number that is not finite.
    VolumeNotFinite,
    /// A dispatch handed a level holding a number that is not finite.
    LevelNotFinite,
}

impl fmt::Display for Misuse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Misuse::NotHeld => "the address names no utterance held",
            Misuse::NoText => "a dispatch has no text",
            Misuse::Unasked => "a play the turn did not ask for, or one already settled or started",
            Misuse::VolumeNotFinite => "a volume state holds a number that is not finite",
            Misuse::LevelNotFinite => "a level holds a number that is not finite",
        })
    }
}

impl std::error::Error for Misuse {}

/// What became of something a turn asked to be said, reported by whatever
/// synthesises and plays. Every [`Said::Say`] is answered by exactly one of
/// [`Voice::Played`], [`Voice::Cut`] and [`Voice::Lost`], whatever happened.
/// Plays run one at a time: `Played` and `Cut` are of the play last
/// started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Voice {
    /// The play of the thing asked `said`th by the turn ([`Said::Say`]'s
    /// `said`) has begun; `length` is the play's length, a count of the
    /// playback device's frames at that stream's nominal rate, as a
    /// duration.
    Started { said: u32, length: Duration },
    /// The play last started was played whole.
    Played,
    /// The play last started was cut off part way.
    Cut,
    /// One thing asked never played or never finished: a synthesis that
    /// failed, a queue that refused, an eviction, a stop, a dead stream, or a
    /// notice for which nothing is configured.
    Lost,
}

/// A notice a turn asks to be said after a failure of the brain's part, or
/// in place of it. What is played for it, a text, a clip or nothing, is
/// configuration of whatever plays it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// The wake's utterance could not be transcribed.
    Untranscribed,
    /// The utterance's publish failed.
    Unsent,
    /// No reply came within the response wait.
    Unanswered,
    /// A promised continuation did not come within the continuation wait.
    Unfinished,
}

/// What a turn asks to be said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    /// A reply's speech, untrimmed.
    Text(String),
    /// A notice.
    Notice(Notice),
}

/// How the brain's part of a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// A reply that promised nothing more; `listen` when it asked to keep
    /// listening.
    Final { listen: bool },
    /// The [`MOST_CONTINUATIONS`]th segment promised more.
    Capped,
    /// The gate's [`Verdict::Notice`]: the wake's utterance could not be
    /// transcribed, nothing was dispatched, and the device answers it.
    Untranscribed,
    /// The utterance's publish failed before any reply.
    Unsent,
    /// No reply came; `waited` from the dispatch to the reading that found
    /// the deadline passed, on the clock of `now`.
    Unanswered { waited: Duration },
    /// A promised continuation did not come; `waited` from the last segment
    /// to the reading that found the deadline passed, on the clock of `now`.
    Unfinished { waited: Duration },
    /// The turn was interrupted while it waited on the brain.
    Interrupted,
}

impl Answer {
    /// The notice that follows the answer, if any.
    fn notice(self) -> Option<Notice> {
        match self {
            Answer::Final { .. } | Answer::Capped | Answer::Interrupted => None,
            Answer::Untranscribed => Some(Notice::Untranscribed),
            Answer::Unsent => Some(Notice::Unsent),
            Answer::Unanswered { .. } => Some(Notice::Unanswered),
            Answer::Unfinished { .. } => Some(Notice::Unfinished),
        }
    }
}

/// Why a reply was taken for no turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropReason {
    /// No turn is open, or the open one is no longer waiting on the brain.
    NoTurn,
    /// The reply came on another route than the open turn's.
    Route,
    /// The reply names another turn than the open one.
    Names { named: TurnRef, open: TurnRef },
}

/// What the ledger says.
#[derive(Debug, Clone, PartialEq)]
pub enum Said {
    /// For the brain link: send the wake nudge on `route`.
    Nudge { route: String },
    /// For the brain link: publish `body`, a granted command word, on that
    /// word's channel.
    Command { body: Command },
    /// For the transcriber: transcribe this utterance, under its full
    /// address as capture said it.
    Transcribe(Addressed<Utterance>),
    /// For the brain link: publish `body` on `route`.
    Dispatch {
        route: String,
        body: brain_codec::Utterance,
    },
    /// For the synthesiser and reply playback: say `what`, owned by `turn`.
    /// Answered through [`Ledger::voice`] by exactly one of
    /// [`Voice::Played`], [`Voice::Cut`] and [`Voice::Lost`]. `said` counts
    /// the things `turn` has asked to be said, from 1; its play's start is
    /// [`Voice::Started`] with it.
    ///
    /// `db` is the gain the reply asked for this speech alone, its
    /// `<volume/>` mark's `db`, as asked and unbounded; `None` where the
    /// reply asked for none and for every notice.
    ///
    /// `level` is the level of the utterance that began `turn`, as handed to
    /// [`Ledger::decided`], the same on every thing the turn asks, its
    /// notices included; `None` where none was handed.
    Say {
        turn: TurnRef,
        said: u32,
        what: What,
        interruptible: bool,
        db: Option<f32>,
        level: Option<Level>,
    },
    /// For whatever plays: everything held of `turn`'s speech goes. Each
    /// thing it asked is still answered through [`Ledger::voice`].
    Cut { turn: TurnRef },
    /// `turn` was interrupted while its reply was in progress.
    Interrupted { turn: TurnRef },
    /// `turn`'s reply is no longer in progress: everything it asked is
    /// settled with the brain's part over, or it was interrupted. Said once
    /// for every turn that asked for anything, after the first
    /// [`Said::Say`] of it.
    ReplyOver { turn: TurnRef },
    /// For the brain link: publish `body` on `route`, the interrupted
    /// turn's, telling the brain how much of its reply was heard when no
    /// dispatch carries it.
    Interruption { route: String, body: Interruption },
    /// For utterance capture: listen again on channel `channel` of `stream`,
    /// the stream, channel and direction the turn's utterance was heard on,
    /// for the turn's route. Said when the turn ends, once every thing it
    /// asked to be said played whole, at least one was asked, and its reply
    /// asked to keep listening.
    ///
    /// `after` is the turn's audible span on the reference stream, under its
    /// stream and epoch, or `None` when the reference showed none of the
    /// reply. Glue makes capture's `Listen` message from it: the window
    /// begins at `after`'s end where glue's clock table says the reference
    /// stream and `stream` share a clock and the epoch `after` names is the
    /// one `stream` is in; with no `after`, or with one glue cannot place on
    /// `stream`, the window begins at `stream`'s position when glue takes
    /// this, an empty span there. That is no earlier than the reply's end by
    /// the only account there is: a turn ends only once every play of it has
    /// settled. The ledger compares no index of one stream with an index of
    /// the other.
    Listen {
        turn: TurnRef,
        stream: StreamKey,
        channel: usize,
        direction: Direction,
        route: String,
        after: Option<Address>,
    },
    /// A turn began, for `utterance`, under its full address as capture said
    /// it, with the provenance the gate gave it.
    Started {
        turn: TurnRef,
        route: String,
        utterance: Addressed<Utterance>,
        provenance: Provenance,
    },
    /// A reply taken for `turn`, whole with every mark; `index` counts the
    /// turn's segments from 1; `assumed` when the reply named no turn.
    Segment {
        turn: TurnRef,
        index: u32,
        assumed: bool,
        reply: Reply,
    },
    /// The brain's part of `turn` is over. Said once for every turn but one
    /// superseded while it waited.
    Answered { turn: TurnRef, answer: Answer },
    /// Where `turn`'s reply was last audible: the span of the reference
    /// stream, in one epoch, from the first to the end of the last active
    /// block seen after a play of it started, in the last epoch it was seen
    /// in. Said just before [`Said::Ended`], when there is one.
    Horizon { turn: TurnRef, audible: Address },
    /// `turn` ended: superseded by the named turn, or its audio over.
    /// `asked` things were asked to be said and `played` of them played
    /// whole.
    Ended {
        turn: TurnRef,
        superseded_by: Option<TurnRef>,
        asked: u32,
        played: u32,
    },
    /// A reply taken for no turn, whole.
    Dropped {
        route: String,
        reply: Reply,
        reason: DropReason,
    },
}

/// The ledger: at most one open turn, and the one utterance capture has said
/// and not yet settled.
#[derive(Debug, Clone)]
pub struct Ledger {
    config: Config,
    /// Turns minted so far.
    minted: u64,
    /// Capture's utterance said and not yet settled or withdrawn.
    held: Option<Addressed<Utterance>>,
    open: Option<Turn>,
    /// The reference stream's nominal rate.
    reference_hz: NonZeroU32,
    /// The estimate of an interrupted turn's reply that no decision has yet
    /// carried.
    estimate: Option<Estimate>,
}

/// An estimate waiting for a decision to carry it.
#[derive(Debug, Clone)]
struct Estimate {
    route: String,
    interrupted: Interrupted,
    /// The first reading handed after the turn ended; `None` until one is.
    since: Option<Duration>,
}

/// Where a turn's reply stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplyState {
    /// Nothing asked yet.
    Unasked,
    /// From the first thing asked until [`Said::ReplyOver`].
    InProgress,
    Over,
}

/// One thing a turn asked to be said, and what was heard of its play.
#[derive(Debug, Clone)]
struct Play {
    /// `None` for a notice.
    text: Option<String>,
    /// The play's length, once it has started.
    length: Option<Duration>,
    /// Reference frames heard of it.
    heard: u64,
    /// The last reference block counted for it since it started or the
    /// reference was lost.
    last: Option<Address>,
    /// Whether it played whole.
    whole: bool,
}

/// The open turn.
#[derive(Debug, Clone)]
struct Turn {
    token: TurnRef,
    route: String,
    utterance: Addressed<Utterance>,
    /// The level of the utterance, carried on every thing the turn asks.
    level: Option<Level>,
    phase: Phase,
    /// Of the things asked to be said, how many are settled.
    settled: u32,
    /// Of those, how many played whole.
    played: u32,
    /// Every thing asked, in the order asked.
    plays: Vec<Play>,
    /// The play running or the last to run, as an index into `plays`.
    running: Option<usize>,
    progress: ReplyState,
    /// Whether the turn was interrupted, and whether it still awaited the
    /// brain when it was.
    interrupted: Option<Awaited>,
    /// The reference span over which the reply has been active.
    audible: Option<Address>,
    /// Inactive reference frames since everything asked was last settled.
    quiet: u64,
    /// The reading at which the turn was answered with everything it asked
    /// settled; `None` while it is not. Set once and never cleared: an
    /// answered turn asks for nothing more.
    done_at: Option<Duration>,
}

/// Whether the brain's part was still awaited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Awaited(bool);

#[derive(Debug, Clone, Copy)]
enum Phase {
    /// Waiting on the brain until `deadline`; the wait began at `since`.
    Awaiting {
        deadline: Duration,
        since: Duration,
        segments: u32,
    },
    Answered(Answer),
}

impl Turn {
    /// A turn begun, in `phase`, having asked nothing.
    fn new(
        token: TurnRef,
        route: String,
        utterance: Addressed<Utterance>,
        level: Option<Level>,
        phase: Phase,
    ) -> Turn {
        Turn {
            token,
            route,
            utterance,
            level,
            phase,
            settled: 0,
            played: 0,
            plays: Vec::new(),
            running: None,
            progress: ReplyState::Unasked,
            interrupted: None,
            audible: None,
            quiet: 0,
            done_at: None,
        }
    }

    fn awaiting(&self) -> bool {
        matches!(self.phase, Phase::Awaiting { .. })
    }

    /// Things asked to be said.
    fn asked(&self) -> u32 {
        u32::try_from(self.plays.len()).expect("a turn asks fewer than 2^32 things")
    }

    /// Whether any play of the turn has started.
    fn started(&self) -> bool {
        self.running.is_some()
    }

    /// Answered, with everything asked settled.
    fn done(&self) -> bool {
        !self.awaiting() && self.settled == self.asked()
    }

    /// Asks for `what` to be said: [`Said::Say`], and the reply is in
    /// progress if it was not.
    fn ask(&mut self, what: What, db: Option<f32>, said: &mut impl FnMut(Said)) {
        self.plays.push(Play {
            text: match &what {
                What::Text(text) => Some(text.clone()),
                What::Notice(_) => None,
            },
            length: None,
            heard: 0,
            last: None,
            whole: false,
        });
        if self.progress == ReplyState::Unasked {
            self.progress = ReplyState::InProgress;
        }
        said(Said::Say {
            turn: self.token.clone(),
            said: self.asked(),
            what,
            interruptible: true,
            db,
            level: self.level,
        });
    }

    /// [`Said::ReplyOver`], when the reply is in progress.
    fn reply_over(&mut self, said: &mut impl FnMut(Said)) {
        if self.progress == ReplyState::InProgress {
            self.progress = ReplyState::Over;
            said(Said::ReplyOver {
                turn: self.token.clone(),
            });
        }
    }

    /// Takes an interruption of the reply in progress: [`Said::Interrupted`],
    /// the brain's part ended [`Answer::Interrupted`] if it was awaited and
    /// `answer` asks for it, and [`Said::ReplyOver`].
    fn interrupt(&mut self, answer: bool, said: &mut impl FnMut(Said)) {
        let awaited = self.awaiting();
        self.interrupted = Some(Awaited(awaited));
        said(Said::Interrupted {
            turn: self.token.clone(),
        });
        if awaited && answer {
            self.phase = Phase::Answered(Answer::Interrupted);
            said(Said::Answered {
                turn: self.token.clone(),
                answer: Answer::Interrupted,
            });
        }
        self.reply_over(said);
    }
}

impl Ledger {
    /// A ledger with no turn open and nothing held, reading the reference
    /// stream at `reference_hz`, its nominal rate, handed by whoever holds
    /// that stream's clock. Refuses a tag outside its shape, a wait of zero
    /// and `quiet_frames` of zero, in that order.
    pub fn new(config: Config, reference_hz: NonZeroU32) -> Result<Ledger, InvalidConfig> {
        if !is_tag(&config.tag) {
            return Err(InvalidConfig::Tag { tag: config.tag });
        }
        for (field, wait) in [
            ("response_wait", config.response_wait),
            ("continuation_wait", config.continuation_wait),
            ("audible_wait", config.audible_wait),
            ("interruption_wait", config.interruption_wait),
        ] {
            if wait.is_zero() {
                return Err(InvalidConfig::Wait { field });
            }
        }
        if config.quiet_frames == 0 {
            return Err(InvalidConfig::QuietFrames);
        }
        Ok(Ledger {
            config,
            minted: 0,
            held: None,
            open: None,
            reference_hz,
            estimate: None,
        })
    }

    /// The open turn's token, if a turn is open.
    pub fn open(&self) -> Option<&TurnRef> {
        self.open.as_ref().map(|turn| &turn.token)
    }

    /// A request the arbiter granted, under its full address: for an address,
    /// [`Said::Nudge`] on its route; for a command, [`Said::Command`] with the
    /// configured pod and room and the granted word. An open turn is not
    /// touched. The address is not read.
    pub fn granted(&self, grant: &Sourced<'_>, said: &mut impl FnMut(Said)) {
        match grant.request.body.meaning {
            Meaning::Address { route } => said(Said::Nudge {
                route: route.to_owned(),
            }),
            Meaning::Command => said(Said::Command {
                body: Command {
                    pod: self.config.pod.clone(),
                    room: self.config.room.clone(),
                    word: grant.request.body.claim.word.to_owned(),
                },
            }),
        }
    }

    /// Capture said an utterance, under its full address. It is held until it
    /// is settled or withdrawn, and takes the place of one held before.
    pub fn utterance(&mut self, utterance: &Addressed<Utterance>) {
        self.held = Some(*utterance);
    }

    /// Capture withdrew the utterance at `withdrawn`'s address: it is
    /// dropped. [`Misuse::NotHeld`] when the address is not the held one's.
    pub fn withdrawn(&mut self, withdrawn: &Addressed<Withdrawn>) -> Result<(), Misuse> {
        self.release(withdrawn.address)?;
        Ok(())
    }

    /// Capture settled the utterance at `settled`'s address: it is dropped
    /// and [`Said::Transcribe`] asks for it. [`Misuse::NotHeld`] when the
    /// address is not the held one's.
    pub fn settled(
        &mut self,
        settled: &Addressed<Settled>,
        said: &mut impl FnMut(Said),
    ) -> Result<(), Misuse> {
        let utterance = self.release(settled.address)?;
        said(Said::Transcribe(utterance));
        Ok(())
    }

    fn release(&mut self, address: Address) -> Result<Addressed<Utterance>, Misuse> {
        match self.held {
            Some(held) if held.address == address => {
                self.held = None;
                Ok(held)
            }
            _ => Err(Misuse::NotHeld),
        }
    }

    /// The gate's decision on `utterance`, under its full address, with the
    /// transcript's text. `now` is first applied as [`Ledger::time`] applies
    /// it. A decline says the estimate waiting, if any, as
    /// [`Said::Interruption`], and does nothing more. A dispatch begins a
    /// turn: an open turn ends superseded ([`Said::Ended`] with
    /// `superseded_by`, and no horizon, no window and, if it was still
    /// waiting, no answer), interrupted first when its reply is in progress
    /// ([`Said::Cut`], [`Said::Interrupted`], [`Said::ReplyOver`]); then
    /// [`Said::Started`] and [`Said::Dispatch`] of an utterance body for the
    /// utterance's route, and the turn waits for its first reply until `now`
    /// plus [`Config::response_wait`]. The body carries `volume` as its
    /// volume state, and no `volume` field when it is `None`; it carries
    /// `level` as the utterance's level, and no `level` field when it is
    /// `None`. The estimate
    /// waiting, the superseded turn's included, rides the body as its
    /// `interrupted` when it is of the utterance's route, and is otherwise
    /// said alone as [`Said::Interruption`] before [`Said::Started`].
    /// [`Misuse::NoText`] for a dispatch whose text is absent or trims to
    /// nothing; [`Misuse::VolumeNotFinite`] for one whose `volume` holds a
    /// number that is not finite.
    ///
    /// A notice begins a turn with no dispatch: an open turn ends superseded
    /// as for a dispatch; the estimate waiting, the superseded turn's
    /// included, is said alone as [`Said::Interruption`]; then
    /// [`Said::Started`], [`Said::Answered`] with [`Answer::Untranscribed`],
    /// and [`Said::Say`] of [`Notice::Untranscribed`]. The turn then ends by
    /// the rules every answered turn has, and never asks to listen again.
    /// `text` and `volume` are not read.
    ///
    /// The turn a dispatch or a notice begins keeps `level`, and every
    /// [`Said::Say`] of it carries it. Whatever the decision, a `level` that
    /// holds a number that is not finite is [`Misuse::LevelNotFinite`], and
    /// nothing is said or changed.
    ///
    /// Decisions are taken to arrive in the order capture said their
    /// utterances, at most one for each: a dispatch or a notice is the
    /// person's latest words. The address is not compared with the open
    /// turn's, so a dispatch handed out of that order supersedes the open turn
    /// all the same, and a second dispatch for one utterance publishes it
    /// again.
    #[allow(clippy::too_many_arguments)]
    pub fn decided(
        &mut self,
        utterance: &Addressed<Utterance>,
        decision: Decision,
        text: Option<&str>,
        volume: Option<VolumeState>,
        level: Option<Level>,
        now: Duration,
        said: &mut impl FnMut(Said),
    ) -> Result<(), Misuse> {
        if let Some(level) = &level {
            level.check().map_err(|invalid| match invalid {
                brain_codec::Invalid::NonFinite { .. } => Misuse::LevelNotFinite,
                other => unreachable!("a level refuses only a non-finite number: {other}"),
            })?;
        }
        match decision.verdict {
            Verdict::Decline(_) => {
                self.apply(now, said);
                if let Some(estimate) = self.estimate.take() {
                    self.say_estimate(estimate, said);
                }
                return Ok(());
            }
            Verdict::Notice(_) => {
                self.apply(now, said);
                let token = self.supersede(said);
                if let Some(estimate) = self.estimate.take() {
                    self.say_estimate(estimate, said);
                }
                let route = utterance.body.route.as_str().to_owned();
                said(Said::Started {
                    turn: token.clone(),
                    route: route.clone(),
                    utterance: *utterance,
                    provenance: decision.provenance,
                });
                self.open = Some(Turn::new(
                    token,
                    route,
                    *utterance,
                    level,
                    Phase::Answered(Answer::Untranscribed),
                ));
                self.answer(Answer::Untranscribed, now, said);
                return Ok(());
            }
            Verdict::Dispatch => {}
        }
        let Some(text) = text else {
            return Err(Misuse::NoText);
        };
        let body = brain_codec::Utterance::new(
            self.next_token(),
            self.config.pod.as_str(),
            self.config.room.as_str(),
            text,
        )
        .map_err(|invalid| match invalid {
            brain_codec::Invalid::EmptyText => Misuse::NoText,
            other => unreachable!("an utterance body refuses only empty text: {other}"),
        })?;
        let body = match volume {
            Some(volume) => body.with_volume(volume).map_err(|invalid| match invalid {
                brain_codec::Invalid::NonFinite { .. } => Misuse::VolumeNotFinite,
                other => unreachable!("a volume state refuses only a non-finite number: {other}"),
            })?,
            None => body,
        };
        let body = match level {
            Some(level) => body
                .with_level(level)
                .unwrap_or_else(|invalid| unreachable!("the level was checked: {invalid}")),
            None => body,
        };
        self.apply(now, said);
        let token = self.supersede(said);
        let route = utterance.body.route.as_str().to_owned();
        let body = match self.estimate.take() {
            Some(estimate) if estimate.route == route => {
                body.with_interrupted(estimate.interrupted)
            }
            Some(estimate) => {
                self.say_estimate(estimate, said);
                body
            }
            None => body,
        };
        said(Said::Started {
            turn: token.clone(),
            route: route.clone(),
            utterance: *utterance,
            provenance: decision.provenance,
        });
        said(Said::Dispatch {
            route: route.clone(),
            body,
        });
        self.open = Some(Turn::new(
            token,
            route,
            *utterance,
            level,
            Phase::Awaiting {
                deadline: now.saturating_add(self.config.response_wait),
                since: now,
                segments: 0,
            },
        ));
        Ok(())
    }

    /// The token the next turn is minted with.
    fn next_token(&self) -> TurnRef {
        TurnRef::new(&format!("{}-{}", self.config.tag, self.minted + 1))
            .expect("a tag, '-' and a decimal count make a token")
    }

    /// Mints [`Ledger::next_token`] and ends the open turn, if any,
    /// superseded by it: interrupted first when its reply is in progress
    /// ([`Said::Cut`], [`Said::Interrupted`], [`Said::ReplyOver`]), then
    /// [`Said::Ended`], and its estimate made.
    fn supersede(&mut self, said: &mut impl FnMut(Said)) -> TurnRef {
        let token = self.next_token();
        self.minted += 1;
        if let Some(mut old) = self.open.take() {
            if old.progress == ReplyState::InProgress {
                said(Said::Cut {
                    turn: old.token.clone(),
                });
                old.interrupt(false, said);
            }
            said(Said::Ended {
                turn: old.token.clone(),
                superseded_by: Some(token.clone()),
                asked: old.asked(),
                played: old.played,
            });
            self.estimate_of(&old);
        }
        token
    }

    /// A reply read on `route`, at `now`, which is first applied as
    /// [`Ledger::time`] applies it: a reply read at or past the open turn's
    /// deadline finds it no longer waiting. Taken for the open turn when it
    /// is waiting on the brain, the route is its, and the reply names it or
    /// names no turn; otherwise [`Said::Dropped`] and nothing more changes,
    /// the deadline included.
    ///
    /// Taken: [`Said::Segment`], then [`Said::Say`] of its speech when that
    /// does not trim to nothing. A reply that promises nothing more ends the
    /// brain's part [`Answer::Final`]; one that promises more and is the
    /// [`MOST_CONTINUATIONS`]th ends it [`Answer::Capped`]; any other sets
    /// the deadline to `now` plus [`Config::continuation_wait`].
    pub fn reply(&mut self, route: &str, reply: Reply, now: Duration, said: &mut impl FnMut(Said)) {
        self.apply(now, said);
        let reason = match &self.open {
            Some(turn) if !turn.awaiting() => Some(DropReason::NoTurn),
            None => Some(DropReason::NoTurn),
            Some(turn) if turn.route != route => Some(DropReason::Route),
            Some(turn) => match reply.answers() {
                Answers::Named(named) if *named != turn.token => Some(DropReason::Names {
                    named: named.clone(),
                    open: turn.token.clone(),
                }),
                _ => None,
            },
        };
        if let Some(reason) = reason {
            said(Said::Dropped {
                route: route.to_owned(),
                reply,
                reason,
            });
            return;
        }
        let continuation_wait = self.config.continuation_wait;
        let turn = self
            .open
            .as_mut()
            .expect("a reply is taken for an open turn");
        let Phase::Awaiting { segments, .. } = turn.phase else {
            unreachable!("a reply is taken only while the turn awaits");
        };
        let index = segments + 1;
        let speech = (!reply.speech.trim().is_empty()).then(|| reply.speech.clone());
        let db = reply.volume().and_then(|mark| mark.db);
        let continued = reply.continued();
        let listen = reply.listen();
        said(Said::Segment {
            turn: turn.token.clone(),
            index,
            assumed: reply.answers() == Answers::Unnamed,
            reply,
        });
        if let Some(speech) = speech {
            turn.ask(What::Text(speech), db, said);
        }
        if !continued {
            self.answer(Answer::Final { listen }, now, said);
        } else if index >= MOST_CONTINUATIONS {
            self.answer(Answer::Capped, now, said);
        } else {
            turn.phase = Phase::Awaiting {
                deadline: now.saturating_add(continuation_wait),
                since: now,
                segments: index,
            };
        }
    }

    /// The brain link's report that the utterance publish of `turn` failed,
    /// at `now`, which is first applied as [`Ledger::time`] applies it. For
    /// the open turn, still waiting on the brain with no segment taken, the
    /// brain's part ends [`Answer::Unsent`] and its notice is asked for.
    /// Otherwise nothing more. Nothing is retried: a publish lost between the
    /// socket and its answer may still have landed.
    pub fn send_failed(&mut self, turn: &TurnRef, now: Duration, said: &mut impl FnMut(Said)) {
        self.apply(now, said);
        let unsent = self.open.as_ref().is_some_and(|open| {
            open.token == *turn && matches!(open.phase, Phase::Awaiting { segments: 0, .. })
        });
        if unsent {
            self.answer(Answer::Unsent, now, said);
        }
    }

    /// What became of something `turn` asked to be said. For the open turn:
    /// [`Voice::Started`] makes the thing asked `said`th the play running,
    /// with nothing of it heard yet, and each of the other three settles one
    /// thing asked, [`Voice::Played`] as played whole, the play running
    /// heard whole. One naming any other turn changes nothing: it is speech
    /// of a turn superseded or over. [`Misuse::Unasked`] when everything the
    /// open turn asked is already settled, or for a `Started` whose `said`
    /// the open turn never asked or has already seen start. Unless refused,
    /// `now` is first applied as [`Ledger::time`] applies it.
    pub fn voice(
        &mut self,
        turn: &TurnRef,
        voice: Voice,
        now: Duration,
        said: &mut impl FnMut(Said),
    ) -> Result<(), Misuse> {
        let unasked = self
            .open
            .as_ref()
            .filter(|open| open.token == *turn)
            .is_some_and(|open| match voice {
                Voice::Started { said, .. } => (said as usize)
                    .checked_sub(1)
                    .and_then(|index| open.plays.get(index))
                    .is_none_or(|play| play.length.is_some()),
                _ => open.settled == open.asked(),
            });
        if unasked {
            return Err(Misuse::Unasked);
        }
        self.apply(now, said);
        let Some(open) = self.open.as_mut().filter(|open| open.token == *turn) else {
            return Ok(());
        };
        match voice {
            Voice::Started { said, length } => {
                let index = said as usize - 1;
                open.plays[index].length = Some(length);
                open.running = Some(index);
                return Ok(());
            }
            Voice::Played => {
                open.played += 1;
                if let Some(index) = open.running {
                    open.plays[index].whole = true;
                }
            }
            Voice::Cut | Voice::Lost => {}
        }
        open.settled += 1;
        self.settle(now, said);
        Ok(())
    }

    /// One block of the playback reference, under its full address. Every
    /// block handed here is of one stream, in order; glue tells anything else
    /// with [`Ledger::reference_lost`]. For the open turn: an active block,
    /// once a play of the turn has started, extends the turn's audible span
    /// to the block's end, or begins it at the block when there is none or
    /// the one held is of another stream or epoch, and returns the inactive
    /// count to zero; before any play of the turn has started an active block
    /// is nobody's. An active block is also counted as heard of the play
    /// running or the last to run, and of no other: its own length when it
    /// is the first counted for that play or of another stream or epoch than
    /// the last counted for it, else the frames from that one's end to its
    /// own, so a pause inside one play counts as heard. An inactive block,
    /// while the turn is answered with everything it asked settled, adds its
    /// length to the inactive count, and the turn ends when that reaches
    /// [`Config::quiet_frames`].
    pub fn reference(&mut self, block: &Addressed<Block>, said: &mut impl FnMut(Said)) {
        let Some(turn) = self.open.as_mut() else {
            return;
        };
        let at = block.address;
        if block.body.active {
            if let Some(index) = turn.running {
                let play = &mut turn.plays[index];
                play.heard = play.heard.saturating_add(match play.last {
                    Some(last) if last.stream == at.stream && last.epoch == at.epoch => {
                        at.span.end().saturating_sub(last.span.end())
                    }
                    _ => at.span.len(),
                });
                play.last = Some(at);
            }
            if turn.started() {
                turn.audible = Some(match turn.audible {
                    Some(held) if held.stream == at.stream && held.epoch == at.epoch => Address {
                        span: Span::new(held.span.start(), held.span.end().max(at.span.end()))
                            .expect("a span's start is at or before a later end"),
                        ..held
                    },
                    _ => at,
                });
                turn.quiet = 0;
            }
        } else if turn.done() {
            turn.quiet = turn.quiet.saturating_add(at.span.len());
        }
        self.end_if_due(None, said);
    }

    /// A discontinuity of the reference stream: the inactive count returns
    /// to zero, and the next active block adds its own length only to what
    /// was heard. The audible span stands.
    pub fn reference_lost(&mut self) {
        if let Some(turn) = self.open.as_mut() {
            turn.quiet = 0;
            for play in &mut turn.plays {
                play.last = None;
            }
        }
    }

    /// The clock read `now`. A turn waiting on the brain past its deadline
    /// ends the brain's part [`Answer::Unanswered`] with no segment taken or
    /// [`Answer::Unfinished`] after one, and asks for its notice; what was
    /// already said stays said. A turn answered with everything it asked
    /// settled at least [`Config::audible_wait`] before `now` ends. An
    /// estimate waiting since a reading at least
    /// [`Config::interruption_wait`] before `now` is said alone as
    /// [`Said::Interruption`]; one that has waited for no reading yet waits
    /// from `now`. A turn left answered with everything settled by
    /// [`Ledger::interrupted`], which takes no reading, starts its
    /// `audible_wait` at `now`.
    ///
    /// Returns whether `now` was kept: true when an estimate's wait or a
    /// turn's `audible_wait` starts at it, which can happen with nothing
    /// said. A reading kept decides what later readings do, so a record
    /// from which a replay is to say the same messages holds every reading
    /// handed here that said something or was kept, and may leave out the
    /// rest.
    #[must_use]
    pub fn time(&mut self, now: Duration, said: &mut impl FnMut(Said)) -> bool {
        self.apply(now, said)
    }

    /// [`Ledger::time`], for the operations that apply their reading first.
    fn apply(&mut self, now: Duration, said: &mut impl FnMut(Said)) -> bool {
        let wait = self.config.interruption_wait;
        let mut kept = false;
        let since = self.estimate.as_mut().map(|e| {
            kept |= e.since.is_none();
            *e.since.get_or_insert(now)
        });
        if since.is_some_and(|since| now >= since.saturating_add(wait)) {
            let estimate = self.estimate.take().expect("an estimate waits");
            self.say_estimate(estimate, said);
        }
        if let Some(turn) = self.open.as_mut()
            && turn.done()
            && turn.done_at.is_none()
        {
            turn.done_at = Some(now);
            kept = true;
        }
        if let Some(Turn {
            phase:
                Phase::Awaiting {
                    deadline,
                    since,
                    segments,
                },
            ..
        }) = self.open
            && now >= deadline
        {
            let waited = now.saturating_sub(since);
            let answer = if segments == 0 {
                Answer::Unanswered { waited }
            } else {
                Answer::Unfinished { waited }
            };
            self.answer(answer, now, said);
        }
        self.end_if_due(Some(now), said);
        kept
    }

    /// The brain's part of the open turn ends with `answer`: [`Said::Answered`],
    /// then the answer's notice, if any, asked for.
    fn answer(&mut self, answer: Answer, now: Duration, said: &mut impl FnMut(Said)) {
        let turn = self.open.as_mut().expect("an answer is for an open turn");
        turn.phase = Phase::Answered(answer);
        said(Said::Answered {
            turn: turn.token.clone(),
            answer,
        });
        if let Some(notice) = answer.notice() {
            turn.ask(What::Notice(notice), None, said);
        }
        self.settle(now, said);
    }

    /// Marks the reading at which the open turn became answered with
    /// everything asked settled, says its reply over if it was in progress,
    /// and ends it if that is due now.
    fn settle(&mut self, now: Duration, said: &mut impl FnMut(Said)) {
        if let Some(turn) = self.open.as_mut()
            && turn.done()
        {
            if turn.done_at.is_none() {
                turn.done_at = Some(now);
            }
            turn.reply_over(said);
        }
        self.end_if_due(None, said);
    }

    /// Barge's cut of `turn`, by way of glue. For the open turn while its
    /// reply is in progress: [`Said::Interrupted`]; if it was waiting on the
    /// brain, [`Said::Answered`] with [`Answer::Interrupted`], after which a
    /// reply for it is dropped; and [`Said::ReplyOver`]. The turn stays open
    /// and asks for nothing more to be said; its plays' fates still arrive,
    /// and it ends by the rules it has, never with [`Said::Listen`]. Naming
    /// any other turn, or one whose reply is not in progress, it changes
    /// nothing and says nothing. Takes no reading: a turn this leaves
    /// answered with everything settled waits for the next reading to start
    /// its `audible_wait`.
    pub fn interrupted(&mut self, turn: &TurnRef, said: &mut impl FnMut(Said)) {
        let Some(open) = self
            .open
            .as_mut()
            .filter(|open| open.token == *turn && open.progress == ReplyState::InProgress)
        else {
            return;
        };
        open.interrupt(true, said);
        self.end_if_due(None, said);
    }

    /// Makes the estimate of `turn`'s reply, which has ended, when it was
    /// interrupted and the brain has something to learn: at least one text
    /// was asked, and either the brain's part was awaited when the
    /// interruption was taken or not every text played whole. It waits for
    /// a decision to carry it.
    fn estimate_of(&mut self, turn: &Turn) {
        let Some(Awaited(awaited)) = turn.interrupted else {
            return;
        };
        let mut texts = turn.plays.iter().filter(|play| play.text.is_some());
        let any = texts.clone().next().is_some();
        if !any || (!awaited && texts.all(|play| play.whole)) {
            return;
        }
        let hz = u128::from(self.reference_hz.get());
        let mut heard_ms = 0;
        let mut total_ms = 0;
        let mut words = Vec::new();
        for play in &turn.plays {
            let (Some(text), Some(length)) = (&play.text, play.length) else {
                continue;
            };
            let length_ms = u64::try_from(length.as_millis()).unwrap_or(u64::MAX);
            let heard = if play.whole {
                length_ms
            } else {
                let ms = u128::from(play.heard) * 1000 / hz;
                u64::try_from(ms).unwrap_or(u64::MAX).min(length_ms)
            };
            total_ms += length_ms;
            heard_ms += heard;
            if play.whole {
                words.push(text.trim().to_owned());
            } else if let Some(prefix) = brain_codec::heard_prefix(text, heard, length_ms) {
                words.push(prefix);
            }
        }
        let heard_text = words.join(" ");
        self.estimate = Some(Estimate {
            route: turn.route.clone(),
            interrupted: Interrupted {
                turn: turn.token.clone(),
                heard_ms,
                total_ms,
                heard_text: (!heard_text.is_empty()).then_some(heard_text),
            },
            since: None,
        });
    }

    /// Says `estimate` alone, for the brain link.
    fn say_estimate(&self, estimate: Estimate, said: &mut impl FnMut(Said)) {
        said(Said::Interruption {
            route: estimate.route,
            body: Interruption {
                pod: self.config.pod.clone(),
                room: self.config.room.clone(),
                interrupted: estimate.interrupted,
            },
        });
    }

    /// Ends the open turn when it is answered with everything asked settled
    /// and no play of it started, or its inactive count has reached
    /// `quiet_frames`, or, given a reading, `audible_wait` has passed since
    /// it was so.
    fn end_if_due(&mut self, now: Option<Duration>, said: &mut impl FnMut(Said)) {
        let due = self.open.as_ref().is_some_and(|turn| {
            turn.done()
                && (!turn.started()
                    || turn.quiet >= self.config.quiet_frames
                    || now.zip(turn.done_at).is_some_and(|(now, done_at)| {
                        now >= done_at.saturating_add(self.config.audible_wait)
                    }))
        });
        if !due {
            return;
        }
        let turn = self.open.take().expect("a turn due to end is open");
        if let Some(audible) = turn.audible {
            said(Said::Horizon {
                turn: turn.token.clone(),
                audible,
            });
        }
        said(Said::Ended {
            turn: turn.token.clone(),
            superseded_by: None,
            asked: turn.asked(),
            played: turn.played,
        });
        self.estimate_of(&turn);
        let listened = matches!(turn.phase, Phase::Answered(Answer::Final { listen: true }));
        if listened && turn.interrupted.is_none() && turn.asked() > 0 && turn.played == turn.asked()
        {
            said(Said::Listen {
                turn: turn.token,
                stream: turn.utterance.address.stream,
                channel: turn.utterance.body.channel,
                direction: turn.utterance.body.direction,
                route: turn.route,
                after: turn.audible,
            });
        }
    }
}
