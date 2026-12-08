//! The brain link: which channels a route means, the subscriptions a process
//! holds, the contract document's publish, and the turning of deliveries and
//! call outcomes into what a turn ledger and a record are told.
//!
//! One state value, [`Link`], with no I/O. It asks its caller for every call
//! through [`Action`] and is handed every answer back, at any later time and
//! in any order, with the [`Purpose`] or channel it asked with. It tells its
//! caller what happened through [`Said`]. It holds no decision about a turn
//! or an announcement: a reply is read and handed on whatever turn it names,
//! an announcement is read and handed on whenever it arrives, and a failed
//! utterance publish is reported, not retried, since one lost between the
//! socket and its answer may still have landed, and a second copy would have
//! the peer answer twice. A granted command is published once on its word's
//! channel, which no route names, and a failed publish of it is reported and
//! not retried for the same reason. A `dropped` or `missed` report its caller
//! sends ([`Outbound::Dropped`], [`Outbound::Missed`]) is published on the
//! route's utterances channel at an urgency the link chooses from the body,
//! and a failed one is reported and not retried, as no notice is. A
//! `restarted` report handed to [`Link::new`] is published on every route's
//! utterances channel at [`Urgency::Low`], at each attachment until one
//! publish of it is accepted, as a route's contract document is.
//!
//! A route holds one or two inbound channels: its replies channel and, where
//! it names one, its announcements channel. Each is a hold of its own, asked
//! for at every attachment (a route's replies hold before its announcements
//! hold), asked again [`RESUBSCRIBE_AFTER`] it was answered unavailable,
//! dropped or failed, and superseded by an event about it.
//!
//! Every hold is asked for with [`Resume::Resume`], so that the server hands
//! back the rows published while it was down, up to its push depth. The
//! server answers with the rows written first in the span, numbered from 1,
//! and says how many in the answer's `replay_count`.
//!
//! **The rule.** A text delivery on a route's inbound channel is judged in
//! order:
//!
//! 1. Its `message_id` is among the last [`SEEN_MESSAGES`] read on its hold
//!    in this run: [`Said::Dropped`] with [`DropReason::Seen`], its body not
//!    read.
//! 2. Its id joins the hold's seen, and its body is read.
//! 3. It is possibly replayed: [`Said::Refused`] with [`Refusal::Replayed`].
//!    A row is possibly replayed when it is read before its hold's first open
//!    answer of this run, or is one of the rows that answer counts as
//!    replayed: a run that has just started cannot know what the run before
//!    it acted on. That answer is the first [`Subscribed::Open`] answer that
//!    is not superseded, or the first [`Event::Resubscribed`]; the first span
//!    is over when the hold is asked for again, said not held or answered
//!    open a second time.
//! 4. Its age exceeds its lifetime: [`Said::Refused`] with
//!    [`Refusal::Expired`].
//! 5. Otherwise [`Said::Reply`] or [`Said::Announcement`].
//!
//! A message's stamp is the later of its publish and its release
//! ([`brain_codec::Origin::stamp_unix_ms`]); its age is the delivery's
//! `received_unix_ms` less the stamp, zero where that is negative. Its
//! lifetime is its `<lifetime/>` mark's, held to [`Lifetimes::most`], or
//! [`Lifetimes::default`] where it carries none.
//!
//! **A later span that may have lost rows.** For each span after a hold's
//! first, the link notes whether the row it reads with `seq` 1 was seen, and
//! that row's publish time, whether the row is text or is dropped as not
//! text. Once the span's answer is read and, where it
//! counts a replay, that row too, it says [`Said::Missed`] once when that row
//! was not seen, or there is none, and the answer states a gap or counts a
//! replay at or above the hold's push depth: a window that came back full
//! with nothing in it the link had read.
//!
//! **A loss the server states.** A delivery on a held channel whose `dropped`
//! is above zero, text or not, seen or not, in any span, the first included,
//! says [`Said::Missed`] with [`MissedCause::Overflow`] and `lost` that count,
//! before anything is said of the delivery itself. Its `after` is the
//! publish time of the last text delivery read on the hold before this one,
//! and its `before` this delivery's. It reads and sets nothing of a later
//! span's note: a span's judgement and an overflow are two losses, and each
//! is said.
//!
//! What this assumes of the caller: the events of one channel are handed to
//! [`Link::event`] in the order the server sent them, an
//! [`Event::Resubscribed`] before the rows of its span, and a delivery's `seq`
//! is the server's, restarting at 1 with each span. A delivery's `dropped`
//! is the server's count of the messages it dropped on the channel directly
//! ahead of that delivery, and is zero on the rows of a subscribe's
//! answer. Nothing is assumed of
//! when a subscribe's answer is handed back. A `seq` and a replay count are
//! counts of messages on no clock.
//!
//! Clocks: `now`, handed to [`Link::event`], [`Link::subscribed`] and
//! [`Link::time`], is a reading of one monotonic clock of the host that runs
//! the link, a [`Duration`] from an origin its caller chooses and keeps. The
//! link compares readings only with each other and reads no clock.
//! [`RESUBSCRIBE_AFTER`] and [`Said::NotListening`]'s `retry_in` are durations
//! on that clock. A delivery's `published_unix_ms` and `released_unix_ms` are
//! the bus server's wall clock and its `received_unix_ms` the host's; an age
//! is a difference of the two hosts' wall clocks, assumed to agree to within
//! seconds, and is compared with a lifetime and nothing else. An
//! `expires_in` is a duration with no origin, which its holder counts on its
//! own monotonic clock from the reading at which it took the message.
//! [`Said::Missed`]'s `after` and `before` are the server's wall clock.
//! Nothing it takes or says carries a frame index; a caller that sets a
//! [`Said`] beside frames stamps it where it takes it in.
//!
//! **Saved state.** [`Link::save`] appends the subscriptions', contracts' and
//! `restarted` reports' state and the attachment count to bytes in `brenn_stage`'s saved layout,
//! and [`Link::restore`] reads them into a link built from the same routes,
//! which then continues exactly as the saved one would. A retry time saved is
//! a reading of the clock of `now`, and its restorer hands readings from the
//! same origin.

use std::collections::VecDeque;
use std::fmt;
use std::time::Duration;

use brain_codec::{
    Command, ContractChannels, ContractTerms, Dropped, Interruption, Missed, Origin, Restarted,
    TurnRef, Utterance, Wake,
};
use brenn_stage::saved;
use bus::{
    Body, CallFailure, Delivery, End, Event, Facts, Gap, Hold, Publish, Resume, Subscribed, Urgency,
};

mod routes;

/// [`Link`]'s mark in saved bytes.
const LINK_MARK: u32 = u32::from_le_bytes(*b"lnk2");

pub use brain_codec::{Kind, MissedCause};
pub use routes::{InvalidRoutes, RouteChannels, Routes};

#[cfg(test)]
mod tests;

/// How long after a hold was answered unavailable, dropped or failed it is
/// asked for again, on the clock of `now`.
pub const RESUBSCRIBE_AFTER: Duration = Duration::from_secs(30);

/// The push depth of every replies hold: at least one, with room for a burst
/// of continuation segments. It is also how many rows the server hands back
/// when the hold opens at a start or after an outage in which more were
/// published, and so how many messages' standing volume settings reach the
/// link then.
///
/// TODO(standing-settings-lost-beyond-replayed-rows): a standing setting
/// published before those rows never reaches the pod.
pub const REPLIES_PUSH_DEPTH: u64 = 4;

/// The retain depth of every replies hold. The server answers a subscribe
/// with up to the larger of the push and retain depths it granted, so a
/// retain depth of 0 does not limit what a resume hands back; the rows it
/// hands back are judged by the rule in the crate documentation.
pub const REPLIES_RETAIN_DEPTH: u64 = 0;

/// The push depth of every announcements hold: how many announcements the
/// server may push in one burst, and how many rows it hands back when the
/// hold opens. The link hands each on as it arrives and bounds nothing
/// itself; a caller that holds announcements to be said in turn bounds what
/// waits.
pub const ANNOUNCEMENTS_PUSH_DEPTH: u64 = 4;

/// The retain depth of every announcements hold; as [`REPLIES_RETAIN_DEPTH`].
pub const ANNOUNCEMENTS_RETAIN_DEPTH: u64 = 0;

/// How many message ids each hold keeps of the text deliveries last read on
/// it. The server answers a subscribe with at most the larger of a hold's
/// push and retain depths, the newest rows the channel retains, and the link
/// reads a channel's rows in order, so every row of an answer the link has
/// read before is among the last that many it read. It must not fall below
/// the larger of [`REPLIES_PUSH_DEPTH`] and [`ANNOUNCEMENTS_PUSH_DEPTH`].
pub const SEEN_MESSAGES: usize = 16;

const _: () = assert!(
    SEEN_MESSAGES as u64 >= REPLIES_PUSH_DEPTH && SEEN_MESSAGES as u64 >= ANNOUNCEMENTS_PUSH_DEPTH
);

/// How old a message may be when the link hands it on: `default` for one
/// that carries no `<lifetime/>` mark, and `most` the longest a mark is
/// honoured for.
///
/// Clocks: both are durations compared with a difference of two wall-clock
/// readings of two hosts, the bus server's and the link's host's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lifetimes {
    default: Duration,
    most: Duration,
}

/// A [`Lifetimes`] refused by [`Lifetimes::new`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidLifetimes {
    /// `default` or `most` is zero.
    Zero,
    /// `default` is above `most`.
    DefaultAboveMost,
    /// `most` is above [`Lifetimes::LONGEST`].
    AboveLongest,
}

impl fmt::Display for InvalidLifetimes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvalidLifetimes::Zero => write!(f, "a lifetime is zero"),
            InvalidLifetimes::DefaultAboveMost => {
                write!(f, "the default lifetime is above the most honoured")
            }
            InvalidLifetimes::AboveLongest => write!(
                f,
                "the most honoured is above {} s",
                Lifetimes::LONGEST.as_secs()
            ),
        }
    }
}

impl std::error::Error for InvalidLifetimes {}

impl Lifetimes {
    /// The longest either duration may be: the most a `<lifetime/>` mark can
    /// state, `u32::MAX` seconds. A monotonic reading plus it does not
    /// overflow a [`Duration`].
    pub const LONGEST: Duration = Duration::from_secs(u32::MAX as u64);

    /// Refuses a zero duration, a `default` above `most` and a `most` above
    /// [`Lifetimes::LONGEST`].
    pub fn new(default: Duration, most: Duration) -> Result<Self, InvalidLifetimes> {
        if default.is_zero() || most.is_zero() {
            return Err(InvalidLifetimes::Zero);
        }
        if default > most {
            return Err(InvalidLifetimes::DefaultAboveMost);
        }
        if most > Self::LONGEST {
            return Err(InvalidLifetimes::AboveLongest);
        }
        Ok(Self { default, most })
    }

    /// The lifetime of a message that carries no `<lifetime/>` mark.
    pub fn default(&self) -> Duration {
        self.default
    }

    /// The longest a `<lifetime/>` mark is honoured for.
    pub fn most(&self) -> Duration {
        self.most
    }

    /// The lifetime of `reply`: its mark's seconds held to `most`, or
    /// `default`.
    fn of(&self, reply: &brain_codec::Reply) -> Duration {
        reply.lifetime().map_or(self.default, |s| {
            Duration::from_secs(u64::from(s)).min(self.most)
        })
    }
}

/// One outbound body, borrowed for the call that sends it.
#[derive(Debug, Clone, Copy)]
pub enum Outbound<'a> {
    /// Published on the route's utterances channel at [`Urgency::High`].
    Utterance(&'a Utterance),
    /// Published on the route's utterances channel at [`Urgency::High`].
    Interruption(&'a Interruption),
    /// Published on the route's wake channel at [`Urgency::Low`]; nothing at
    /// all for a route with no wake channel.
    Wake(&'a Wake),
    /// Published on the route's utterances channel at [`Urgency::Low`] where
    /// the report is of a message possibly replayed and already past its
    /// lifetime ([`Dropped::stale_replay`]), and at [`Urgency::Normal`]
    /// otherwise: the brain is woken for a report it can act on now.
    Dropped(&'a Dropped),
    /// Published on the route's utterances channel at [`Urgency::Normal`].
    Missed(&'a Missed),
}

/// What a publish was for. Handed back with its outcome to
/// [`Link::published`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Purpose {
    Utterance {
        route: String,
        turn: TurnRef,
    },
    Interruption {
        route: String,
    },
    Wake {
        route: String,
    },
    Contract {
        route: String,
    },
    /// The `restarted` report, on the route's utterances channel.
    Restarted {
        route: String,
    },
    /// A `dropped` report, on the route's utterances channel.
    Dropped {
        route: String,
    },
    /// A `missed` report, on the route's utterances channel.
    Missed {
        route: String,
    },
    /// A granted command word's message, on that word's channel.
    Command {
        word: String,
    },
}

impl Purpose {
    /// The route the publish was on; `None` for a command, which is on no
    /// route.
    pub fn route(&self) -> Option<&str> {
        match self {
            Purpose::Utterance { route, .. }
            | Purpose::Interruption { route }
            | Purpose::Wake { route }
            | Purpose::Contract { route }
            | Purpose::Restarted { route }
            | Purpose::Dropped { route }
            | Purpose::Missed { route } => Some(route),
            Purpose::Command { .. } => None,
        }
    }
}

/// A notice: a publish whose failure is reported, is not retried and expects
/// no reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    Wake,
    Interruption,
    Dropped,
    Missed,
}

/// A call the link asks its caller to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Subscribe; hand the answer to [`Link::subscribed`] with the hold's
    /// channel.
    Subscribe(Hold),
    /// Publish; hand the outcome to [`Link::published`] with `purpose`.
    Publish { publish: Publish, purpose: Purpose },
}

/// Why a delivery was handed to nobody.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropReason {
    /// The body is not text.
    NotText,
    /// The channel is no route's inbound channel.
    UnexpectedChannel,
    /// A message of the same `message_id` was read on the same hold in this
    /// run, among the last [`SEEN_MESSAGES`]: it was judged then, and nothing
    /// of it is read again.
    Seen,
}

/// Why a read message's action is not taken. Its body was read, settings and
/// all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Read in its hold's first span of the run, before that span's answer or
    /// among the rows it counts as replayed: an earlier run may have acted on
    /// it. Said whatever its age.
    Replayed,
    /// Its age exceeds its lifetime; the link did not act on it.
    Expired,
}

/// What the link tells its caller, for a turn ledger and a record. Each one
/// that concerns a channel names it beside its route.
#[derive(Debug, Clone, PartialEq)]
pub enum Said {
    Attached(Facts),
    Detached {
        detail: String,
    },
    Ended(End),
    /// A hold is open: a route's replies or announcements hold, named by its
    /// channel. `replay_count` rows open the span; in a hold's first span of
    /// the run they are refused as possibly replayed, and in a later one they
    /// are the rows published while the hold was down, less any seen.
    Listening {
        route: String,
        channel: String,
        replay_count: u32,
        gap: Option<Gap>,
    },
    /// A hold, named by its channel, is not held, and is asked for again in `retry_in` or at
    /// the next attachment, whichever comes first; `retry_in` is zero when it
    /// is asked for again at once. `failure` is the call's
    /// failure when the subscribe failed, `None` when it was answered
    /// unavailable or dropped.
    NotListening {
        route: String,
        channel: String,
        retry_in: Duration,
        failure: Option<CallFailure>,
    },
    /// A subscription answer or a drop named a channel no route holds;
    /// nothing is scheduled.
    UnknownChannel {
        channel: String,
    },
    /// A text delivery on a route's replies channel, read and within its
    /// lifetime. `origin` names it; `seq` and `dropped` are the delivery's: a
    /// non-zero `dropped` is messages lost on the channel ahead of this one.
    /// `age` is its age when read, `lifetime` its lifetime, and `expires_in`
    /// the lifetime less the age, zero where the two are equal; see the crate
    /// documentation for their clocks.
    Reply {
        route: String,
        origin: Origin,
        reply: brain_codec::Reply,
        seq: u64,
        dropped: u64,
        age: Duration,
        lifetime: Duration,
        expires_in: Duration,
    },
    /// A text delivery on a route's announcements channel, read and within
    /// its lifetime; the fields are as in [`Said::Reply`].
    Announcement {
        route: String,
        origin: Origin,
        reply: brain_codec::Reply,
        seq: u64,
        dropped: u64,
        age: Duration,
        lifetime: Duration,
        expires_in: Duration,
    },
    /// A text delivery on a route's inbound channel, read, whose action is
    /// not taken for `reason`. `kind` is its channel's; `reply` is its body
    /// read, settings and all; `age` and `lifetime` are as in [`Said::Reply`].
    Refused {
        route: String,
        kind: Kind,
        reply: brain_codec::Reply,
        origin: Origin,
        seq: u64,
        dropped: u64,
        reason: Refusal,
        age: Duration,
        lifetime: Duration,
    },
    /// Messages on `channel` may never have reached the link, or did not
    /// (see the crate documentation).
    ///
    /// For the span causes, a span after a hold's first: `lost` is `None`;
    /// messages published between `after`, the publish time of the last text
    /// delivery read on the hold before the span, and `before`, that of the
    /// span's first replayed row, may never have reached the link. Each is
    /// `None` where there is no such delivery.
    ///
    /// For [`MissedCause::Overflow`]: the server dropped `lost` messages,
    /// above zero, on the channel directly ahead of the delivery published at
    /// `before`, which is always present. `after` is the publish time of the
    /// last text delivery read on the hold before that delivery, `None` where
    /// there is none in this run. The count is the server's, not a "may", and
    /// nothing is claimed of the publish times between the two.
    ///
    /// `after` and `before` are the bus server's wall clock, in milliseconds
    /// since the Unix epoch.
    Missed {
        route: String,
        kind: Kind,
        channel: String,
        cause: MissedCause,
        lost: Option<u64>,
        after: Option<i64>,
        before: Option<i64>,
    },
    /// A delivery handed to nobody, with its `seq` and `dropped`.
    Dropped {
        channel: String,
        message_id: String,
        seq: u64,
        dropped: u64,
        reason: DropReason,
    },
    /// An utterance publish was accepted.
    Sent {
        route: String,
        turn: TurnRef,
    },
    /// An utterance publish failed. [`CallFailure::may_have_landed`] says
    /// whether it may have been stored; the link does not retry it.
    SendFailed {
        route: String,
        channel: String,
        turn: TurnRef,
        failure: CallFailure,
    },
    /// A wake, interruption, `dropped` or `missed` publish failed; it is not
    /// retried.
    NoticeFailed {
        route: String,
        channel: String,
        notice: Notice,
        failure: CallFailure,
    },
    /// A command's publish failed. [`CallFailure::may_have_landed`] says
    /// whether it may have been stored; the link does not retry it, since a
    /// command carried out twice is worse than one lost.
    CommandFailed {
        word: String,
        channel: String,
        failure: CallFailure,
    },
    /// The contract document was accepted; it is not published again.
    ContractPublished {
        route: String,
        channel: String,
    },
    /// The contract document's publish failed; it is published again at the
    /// next attachment.
    ContractRefused {
        route: String,
        channel: String,
        failure: CallFailure,
    },
    /// The `restarted` report was accepted on the route's utterances channel;
    /// it is not published again on that route.
    RestartedPublished {
        route: String,
        channel: String,
    },
    /// The `restarted` report's publish on the route's utterances channel
    /// failed; it is published again at the next attachment.
    RestartedRefused {
        route: String,
        channel: String,
        failure: CallFailure,
    },
}

/// A send naming a route the table does not hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownRoute {
    pub route: String,
}

impl fmt::Display for UnknownRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no route is named {:?}", self.route)
    }
}

impl std::error::Error for UnknownRoute {}

/// A command naming a word the table holds no channel for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownCommand {
    pub word: String,
}

impl fmt::Display for UnknownCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no command word is named {:?}", self.word)
    }
}

impl std::error::Error for UnknownCommand {}

/// An outcome handed to [`Link::published`] with a purpose the link could not
/// have asked with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnaskedPurpose {
    /// The purpose names a route the table does not hold.
    Route { route: String },
    /// The purpose names a channel its route does not have: `field` is
    /// `"wake"` for [`Purpose::Wake`], `"contract"` for
    /// [`Purpose::Contract`] and `"restarted"` for [`Purpose::Restarted`] on
    /// a link handed no `restarted` report.
    Channel { route: String, field: &'static str },
    /// The purpose names a command word the table does not hold.
    Command { word: String },
}

impl fmt::Display for UnaskedPurpose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UnaskedPurpose::Route { route } => write!(
                f,
                "an outcome names route {route:?}, which the link does not hold"
            ),
            UnaskedPurpose::Channel { route, field } => write!(
                f,
                "an outcome names the {field} channel of route {route:?}, which has none"
            ),
            UnaskedPurpose::Command { word } => write!(
                f,
                "an outcome names command word {word:?}, which the link does not hold"
            ),
        }
    }
}

impl std::error::Error for UnaskedPurpose {}

/// The state of one hold: a route's replies or announcements channel.
#[derive(Debug)]
struct HoldState {
    /// The route, by its index in the table.
    route: usize,
    kind: Kind,
    /// The server has the subscription open.
    held: bool,
    /// The subscribe whose answer has not been handed back. There is at most
    /// one, so the answer handed back for the channel is its answer.
    asked: Option<Asked>,
    /// When to ask again.
    retry_at: Option<Duration>,
    /// Where the hold stands with the rows the run may have inherited.
    first: FirstSpan,
    /// The ids of the last [`SEEN_MESSAGES`] text deliveries read, oldest
    /// first.
    seen: VecDeque<String>,
    /// The publish time of the last text delivery read.
    last_published: Option<i64>,
    /// The note of a span after the first, from its ask or resubscribe until
    /// the hold is asked for again or said not held.
    later: Option<LaterSpan>,
}

impl HoldState {
    fn new(route: usize, kind: Kind) -> Self {
        Self {
            route,
            kind,
            held: false,
            asked: None,
            retry_at: None,
            first: FirstSpan::Unanswered,
            seen: VecDeque::with_capacity(SEEN_MESSAGES),
            last_published: None,
            later: None,
        }
    }

    /// Its push depth.
    fn push_depth(&self) -> u64 {
        match self.kind {
            Kind::Reply => REPLIES_PUSH_DEPTH,
            Kind::Announcement => ANNOUNCEMENTS_PUSH_DEPTH,
        }
    }

    /// A row at `seq` read now is possibly replayed.
    fn possibly_replayed(&self, seq: u64) -> bool {
        match self.first {
            FirstSpan::Unanswered => true,
            FirstSpan::Counted(count) => seq <= u64::from(count),
            FirstSpan::Over => false,
        }
    }

    /// The first span is over, if it was counted.
    fn end_first(&mut self) {
        if let FirstSpan::Counted(_) = self.first {
            self.first = FirstSpan::Over;
        }
    }

    /// A span after the first begins, if the first is over.
    fn begin_later(&mut self) {
        self.later = match self.first {
            FirstSpan::Over => Some(LaterSpan {
                after: self.last_published,
                answer: None,
                first_row: None,
                said: false,
            }),
            FirstSpan::Unanswered | FirstSpan::Counted(_) => None,
        };
    }

    /// Whether `delivery`'s id is among the seen. A delivery at `seq` 1, text
    /// or not, is noted as the later span's first row where the span has
    /// none yet.
    fn note_first_row(&mut self, delivery: &Delivery) -> bool {
        let seen = self.seen.iter().any(|id| *id == delivery.message_id);
        if delivery.seq == 1
            && let Some(later) = &mut self.later
            && later.first_row.is_none()
        {
            later.first_row = Some((seen, delivery.published_unix_ms));
        }
        seen
    }

    /// `id` joins the seen, the oldest leaving beyond [`SEEN_MESSAGES`].
    fn see(&mut self, id: &str) {
        if self.seen.len() == SEEN_MESSAGES {
            self.seen.pop_front();
        }
        self.seen.push_back(id.to_owned());
    }
}

/// Where a hold stands with the rows its run may have inherited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FirstSpan {
    /// No open answer has been read for the hold in this run.
    Unanswered,
    /// The first open answer or resubscribe counted this many rows replayed.
    Counted(u32),
    /// The hold has been asked for again, said not held, or answered open a
    /// second time since it was counted.
    Over,
}

/// What a span after a hold's first has shown of whether rows were lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LaterSpan {
    /// The publish time of the last text delivery read before the span.
    after: Option<i64>,
    /// The span's answer: its replay count and gap.
    answer: Option<(u32, Option<Gap>)>,
    /// The span's row at `seq` 1: whether it was seen, and its publish time.
    first_row: Option<(bool, i64)>,
    /// [`Said::Missed`] was judged for the span.
    said: bool,
}

impl LaterSpan {
    /// Once the answer and, where it counts a replay, the first row are read
    /// and nothing was judged yet: the cause, when rows may be missing, and
    /// `before`.
    fn judge(&mut self, push_depth: u64) -> Option<(MissedCause, Option<i64>)> {
        let (count, gap) = self.answer?;
        if self.said || (count > 0 && self.first_row.is_none()) {
            return None;
        }
        self.said = true;
        if self.first_row.is_some_and(|(seen, _)| seen) {
            return None;
        }
        let cause = match gap {
            Some(Gap::BeyondRetained) => MissedCause::BeyondRetained,
            Some(Gap::EpochChanged) => MissedCause::EpochChanged,
            None if u64::from(count) >= push_depth => MissedCause::WindowFull,
            None => return None,
        };
        Some((cause, self.first_row.map(|(_, published)| published)))
    }
}

/// A subscribe whose answer has not been handed back.
#[derive(Debug, Clone, Copy)]
struct Asked {
    /// The attachment, numbered as [`Link::attachments`] counts, that the
    /// subscribe was asked on, or that the event superseding it was read on.
    on: u64,
    /// An event about the hold was read while the answer was outstanding.
    /// Upstream sends such an event only for a hold it holds, so the event is
    /// newer than the answer, and the answer changes nothing when it comes.
    superseded: bool,
}

/// The state of one body published at each attachment until one publish of
/// it is accepted: a route's contract document or its `restarted` report.
#[derive(Debug)]
struct UntilAccepted {
    channel: String,
    /// Rendered once, so every publish of it carries the same bytes.
    body: String,
    published: bool,
    /// The attachment a publish is unanswered on.
    asked: Option<u64>,
}

impl UntilAccepted {
    fn new(channel: String, body: String) -> Self {
        Self {
            channel,
            body,
            published: false,
            asked: None,
        }
    }

    /// Asks for its publish on attachment `attachments` at [`Urgency::Low`],
    /// unless it is published or a publish is unanswered.
    fn ask(&mut self, attachments: u64, purpose: Purpose, act: &mut impl FnMut(Action)) {
        if self.published || self.asked.is_some() {
            return;
        }
        self.asked = Some(attachments);
        act(Action::Publish {
            publish: Publish {
                channel: self.channel.clone(),
                text: self.body.clone(),
                urgency: Urgency::Low,
            },
            purpose,
        });
    }

    fn save(&self, put: &mut saved::Put<'_>) {
        put.bool(self.published);
        put.option(self.asked, saved::Put::u64);
    }
}

/// The link's state. See the crate documentation.
#[derive(Debug)]
pub struct Link {
    routes: Routes,
    lifetimes: Lifetimes,
    holds: Vec<HoldState>,
    contracts: Vec<Option<UntilAccepted>>,
    /// Each route's `restarted` report, in the routes' order; empty where the
    /// link was handed none.
    restarts: Vec<UntilAccepted>,
    /// Attachments seen, so an answer can tell whether a new attachment came
    /// while it was outstanding.
    attachments: u64,
    attached: bool,
}

impl Link {
    /// A link for `routes`, judging messages' ages by `lifetimes`, with each
    /// route's contract document rendered from its channels and `terms`, and,
    /// where `restarted` is handed, that report published on every route.
    /// Nothing is asked for until the first [`Event::Attached`].
    ///
    /// # Panics
    ///
    /// Where `terms.reports` and whether `restarted` is handed disagree: the
    /// contract would describe a `restarted` report that is never published,
    /// or one would be published that it does not describe.
    pub fn new(
        routes: Routes,
        lifetimes: Lifetimes,
        terms: &ContractTerms,
        restarted: Option<&Restarted>,
    ) -> Self {
        assert_eq!(
            terms.reports,
            restarted.is_some(),
            "the contract's `reports` term must be set exactly where a `restarted` report is handed"
        );
        let contracts = routes
            .iter()
            .map(|(_, channels)| {
                channels.contract.as_ref().map(|channel| {
                    UntilAccepted::new(
                        channel.clone(),
                        brain_codec::contract(
                            &ContractChannels {
                                utterances: channels.utterances.clone(),
                                replies: channels.replies.clone(),
                                wake: channels.wake.clone(),
                                announcements: channels.announcements.clone(),
                            },
                            terms,
                        ),
                    )
                })
            })
            .collect();
        let restarts = restarted.map_or_else(Vec::new, |restarted| {
            let body = restarted.render();
            routes
                .iter()
                .map(|(_, channels)| UntilAccepted::new(channels.utterances.clone(), body.clone()))
                .collect()
        });
        let holds = routes
            .iter()
            .enumerate()
            .flat_map(|(index, (_, channels))| {
                let announcements = channels
                    .announcements
                    .as_ref()
                    .map(|_| HoldState::new(index, Kind::Announcement));
                [Some(HoldState::new(index, Kind::Reply)), announcements]
            })
            .flatten()
            .collect();
        Self {
            routes,
            lifetimes,
            holds,
            contracts,
            restarts,
            attachments: 0,
            attached: false,
        }
    }

    pub fn routes(&self) -> &Routes {
        &self.routes
    }

    /// Send one outbound body on `route`: asks for its publish, whose outcome
    /// is said when it is handed to [`Link::published`].
    pub fn send(
        &mut self,
        route: &str,
        body: Outbound<'_>,
        act: &mut impl FnMut(Action),
    ) -> Result<(), UnknownRoute> {
        let index = self.routes.index_of(route).ok_or_else(|| UnknownRoute {
            route: route.to_owned(),
        })?;
        let channels = self.routes.channels(index);
        let route = route.to_owned();
        let (channel, text, urgency, purpose) = match body {
            Outbound::Utterance(utterance) => (
                channels.utterances.clone(),
                utterance.render(),
                Urgency::High,
                Purpose::Utterance {
                    route,
                    turn: utterance.turn().clone(),
                },
            ),
            Outbound::Interruption(interruption) => (
                channels.utterances.clone(),
                interruption.render(),
                Urgency::High,
                Purpose::Interruption { route },
            ),
            Outbound::Wake(wake) => {
                let Some(channel) = channels.wake.clone() else {
                    return Ok(());
                };
                (
                    channel,
                    wake.render(),
                    Urgency::Low,
                    Purpose::Wake { route },
                )
            }
            Outbound::Dropped(dropped) => (
                channels.utterances.clone(),
                dropped.render(),
                if dropped.stale_replay() {
                    Urgency::Low
                } else {
                    Urgency::Normal
                },
                Purpose::Dropped { route },
            ),
            Outbound::Missed(missed) => (
                channels.utterances.clone(),
                missed.render(),
                Urgency::Normal,
                Purpose::Missed { route },
            ),
        };
        act(Action::Publish {
            publish: Publish {
                channel,
                text,
                urgency,
            },
            purpose,
        });
        Ok(())
    }

    /// Publish a granted command once, on its word's channel at
    /// [`Urgency::High`]: asks for the publish, whose failure is said when its
    /// outcome is handed to [`Link::published`]. It is asked for whether or
    /// not the link is attached, and never asked again.
    pub fn command(
        &mut self,
        body: &Command,
        act: &mut impl FnMut(Action),
    ) -> Result<(), UnknownCommand> {
        let channel = self
            .routes
            .command_channel(&body.word)
            .ok_or_else(|| UnknownCommand {
                word: body.word.clone(),
            })?;
        act(Action::Publish {
            publish: Publish {
                channel: channel.to_owned(),
                text: body.render(),
                urgency: Urgency::High,
            },
            purpose: Purpose::Command {
                word: body.word.clone(),
            },
        });
        Ok(())
    }

    /// One event read from the attachment. `now` is on the link's clock.
    pub fn event(
        &mut self,
        event: &Event,
        now: Duration,
        act: &mut impl FnMut(Action),
        said: &mut impl FnMut(Said),
    ) {
        match event {
            Event::Attached(facts) => {
                self.attachments += 1;
                self.attached = true;
                said(Said::Attached(facts.clone()));
                for index in 0..self.holds.len() {
                    let hold = &self.holds[index];
                    if !hold.held && hold.asked.is_none() {
                        self.ask(index, act);
                    }
                }
                for index in 0..self.contracts.len() {
                    self.publish_contract(index, act);
                }
                for index in 0..self.restarts.len() {
                    self.publish_restarted(index, act);
                }
            }
            Event::Detached { detail } => {
                self.attached = false;
                said(Said::Detached {
                    detail: detail.clone(),
                });
            }
            Event::Resubscribed {
                channel,
                replay_count,
                gap,
            } => match self.hold_of(channel) {
                Some(index) => {
                    self.supersede(index);
                    self.listening(index, *replay_count, *gap, true, said);
                }
                None => said(Said::UnknownChannel {
                    channel: channel.clone(),
                }),
            },
            Event::SubscriptionDropped { channel } => match self.hold_of(channel) {
                Some(index) => {
                    self.supersede(index);
                    self.not_listening(index, now, false, None, act, said);
                }
                None => said(Said::UnknownChannel {
                    channel: channel.clone(),
                }),
            },
            Event::Delivery(delivery) => {
                let held = self.hold_of(&delivery.channel);
                if let Some(index) = held
                    && delivery.dropped > 0
                {
                    self.overflowed(index, delivery, said);
                }
                let reason = match (held, &delivery.body) {
                    (None, _) => DropReason::UnexpectedChannel,
                    (Some(index), Body::Other { .. }) => {
                        self.holds[index].note_first_row(delivery);
                        said(Said::Dropped {
                            channel: delivery.channel.clone(),
                            message_id: delivery.message_id.clone(),
                            seq: delivery.seq,
                            dropped: delivery.dropped,
                            reason: DropReason::NotText,
                        });
                        self.judge_later(index, said);
                        return;
                    }
                    (Some(index), Body::Text(text)) => match self.read(index, delivery, text) {
                        Some(read) => {
                            said(read);
                            self.judge_later(index, said);
                            return;
                        }
                        None => {
                            self.judge_later(index, said);
                            DropReason::Seen
                        }
                    },
                };
                said(Said::Dropped {
                    channel: delivery.channel.clone(),
                    message_id: delivery.message_id.clone(),
                    seq: delivery.seq,
                    dropped: delivery.dropped,
                    reason,
                });
            }
        }
    }

    /// A text delivery of `text` on hold `index`, judged by the rule in the
    /// crate documentation: what is said of it, or `None` where it is seen.
    fn read(&mut self, index: usize, delivery: &Delivery, text: &str) -> Option<Said> {
        let hold = &mut self.holds[index];
        let seen = hold.note_first_row(delivery);
        hold.last_published = Some(delivery.published_unix_ms);
        if seen {
            return None;
        }
        hold.see(&delivery.message_id);
        let replayed = hold.possibly_replayed(delivery.seq);
        let kind = hold.kind;
        let route = self.routes.name(hold.route).to_owned();
        let reply = brain_codec::read_reply(text);
        let origin = Origin {
            channel: delivery.channel.clone(),
            message_id: delivery.message_id.clone(),
            published_unix_ms: delivery.published_unix_ms,
            released_unix_ms: delivery.released_unix_ms,
            body: text.to_owned(),
        };
        let age = Duration::from_millis(
            u64::try_from(
                delivery
                    .received_unix_ms
                    .saturating_sub(origin.stamp_unix_ms()),
            )
            .unwrap_or(0),
        );
        let lifetime = self.lifetimes.of(&reply);
        let refusal = if replayed {
            Some(Refusal::Replayed)
        } else if age > lifetime {
            Some(Refusal::Expired)
        } else {
            None
        };
        let (seq, dropped) = (delivery.seq, delivery.dropped);
        Some(match (refusal, kind) {
            (Some(reason), _) => Said::Refused {
                route,
                kind,
                reply,
                origin,
                seq,
                dropped,
                reason,
                age,
                lifetime,
            },
            (None, Kind::Reply) => Said::Reply {
                route,
                origin,
                reply,
                seq,
                dropped,
                age,
                lifetime,
                expires_in: lifetime - age,
            },
            (None, Kind::Announcement) => Said::Announcement {
                route,
                origin,
                reply,
                seq,
                dropped,
                age,
                lifetime,
                expires_in: lifetime - age,
            },
        })
    }

    /// Says [`Said::Missed`] with [`MissedCause::Overflow`] for `delivery` on
    /// hold `index`, whose `dropped` is above zero, ahead of anything said of
    /// the delivery itself.
    fn overflowed(&self, index: usize, delivery: &Delivery, said: &mut impl FnMut(Said)) {
        let hold = &self.holds[index];
        said(Said::Missed {
            route: self.routes.name(hold.route).to_owned(),
            kind: hold.kind,
            channel: self.channel(index),
            cause: MissedCause::Overflow,
            lost: Some(delivery.dropped),
            after: hold.last_published,
            before: Some(delivery.published_unix_ms),
        });
    }

    /// Says [`Said::Missed`] for hold `index`'s later span, once, where what
    /// it has read shows rows may be missing.
    fn judge_later(&mut self, index: usize, said: &mut impl FnMut(Said)) {
        let hold = &mut self.holds[index];
        let push_depth = hold.push_depth();
        let Some(later) = &mut hold.later else {
            return;
        };
        let after = later.after;
        let Some((cause, before)) = later.judge(push_depth) else {
            return;
        };
        let (route, kind) = (hold.route, hold.kind);
        said(Said::Missed {
            route: self.routes.name(route).to_owned(),
            kind,
            channel: self.channel(index),
            cause,
            lost: None,
            after,
            before,
        });
    }

    /// The answer to a subscribe the link asked for on `channel`. An answer
    /// handed back after an event about the same hold was read is older than
    /// that event: it is said nothing of and changes nothing, and the hold is
    /// then asked for if an attachment or its retry came while it was
    /// outstanding.
    pub fn subscribed(
        &mut self,
        channel: &str,
        answer: Result<Subscribed, CallFailure>,
        now: Duration,
        act: &mut impl FnMut(Action),
        said: &mut impl FnMut(Said),
    ) {
        let Some(index) = self.hold_of(channel) else {
            said(Said::UnknownChannel {
                channel: channel.to_owned(),
            });
            return;
        };
        let asked = self.holds[index].asked.take();
        let stale = asked.is_some_and(|asked| asked.on < self.attachments);
        if asked.is_some_and(|asked| asked.superseded) {
            let hold = &self.holds[index];
            let due = stale || hold.retry_at.is_some_and(|at| at <= now);
            if self.attached && !hold.held && due {
                self.ask(index, act);
            }
            return;
        }
        match answer {
            Ok(Subscribed::Open { replay_count, gap }) => {
                self.listening(index, replay_count, gap, false, said)
            }
            Ok(Subscribed::Unavailable) => self.not_listening(index, now, stale, None, act, said),
            Err(failure) => self.not_listening(index, now, stale, Some(failure), act, said),
        }
    }

    /// The outcome of a publish the link asked for, with the purpose it was
    /// asked with.
    ///
    /// A command's outcome says nothing when accepted and
    /// [`Said::CommandFailed`] when not, and nothing is asked again.
    ///
    /// A purpose the link could not have asked with, one naming a route or a
    /// command word the table does not hold or a wake or contract channel the
    /// route does not have, is refused as [`UnaskedPurpose`] whatever the outcome: nothing
    /// is said, nothing is asked for and the link is unchanged.
    ///
    /// Not detected: an outcome handed back twice, or one for an ask the link
    /// did not make whose purpose names what the table holds. The link keeps
    /// no table of what is in flight, so it takes each outcome as the answer
    /// to the one ask it made with that purpose.
    ///
    /// TODO(brain-link-takes-an-outcome-it-did-not-ask-for): such an outcome
    /// is said as any other, and nothing downstream refuses it.
    pub fn published(
        &mut self,
        purpose: Purpose,
        outcome: Result<(), CallFailure>,
        act: &mut impl FnMut(Action),
        said: &mut impl FnMut(Said),
    ) -> Result<(), UnaskedPurpose> {
        match purpose {
            Purpose::Command { word } => {
                let channel = self
                    .routes
                    .command_channel(&word)
                    .ok_or_else(|| UnaskedPurpose::Command { word: word.clone() })?
                    .to_owned();
                if let Err(failure) = outcome {
                    said(Said::CommandFailed {
                        word,
                        channel,
                        failure,
                    });
                }
            }
            Purpose::Utterance { route, turn } => {
                let channel = self.channels_of(&route)?.utterances.clone();
                match outcome {
                    Ok(()) => said(Said::Sent { route, turn }),
                    Err(failure) => said(Said::SendFailed {
                        route,
                        channel,
                        turn,
                        failure,
                    }),
                }
            }
            Purpose::Interruption { route } => {
                self.notice_outcome(route, Notice::Interruption, outcome, said)?;
            }
            Purpose::Dropped { route } => {
                self.notice_outcome(route, Notice::Dropped, outcome, said)?;
            }
            Purpose::Missed { route } => {
                self.notice_outcome(route, Notice::Missed, outcome, said)?;
            }
            Purpose::Wake { route } => {
                let Some(channel) = self.channels_of(&route)?.wake.clone() else {
                    return Err(UnaskedPurpose::Channel {
                        route,
                        field: "wake",
                    });
                };
                if let Err(failure) = outcome {
                    said(Said::NoticeFailed {
                        route,
                        channel,
                        notice: Notice::Wake,
                        failure,
                    });
                }
            }
            Purpose::Contract { route } => {
                let index = self.asked_route(&route)?;
                let Some(contract) = self.contracts[index].as_mut() else {
                    return Err(UnaskedPurpose::Channel {
                        route,
                        field: "contract",
                    });
                };
                let channel = contract.channel.clone();
                let again = Self::answered(contract, self.attached, self.attachments, &outcome);
                said(match outcome {
                    Ok(()) => Said::ContractPublished { route, channel },
                    Err(failure) => Said::ContractRefused {
                        route,
                        channel,
                        failure,
                    },
                });
                if again {
                    self.publish_contract(index, act);
                }
            }
            Purpose::Restarted { route } => {
                let index = self.asked_route(&route)?;
                let Some(restart) = self.restarts.get_mut(index) else {
                    return Err(UnaskedPurpose::Channel {
                        route,
                        field: "restarted",
                    });
                };
                let channel = restart.channel.clone();
                let again = Self::answered(restart, self.attached, self.attachments, &outcome);
                said(match outcome {
                    Ok(()) => Said::RestartedPublished { route, channel },
                    Err(failure) => Said::RestartedRefused {
                        route,
                        channel,
                        failure,
                    },
                });
                if again {
                    self.publish_restarted(index, act);
                }
            }
        }
        Ok(())
    }

    /// Takes the answer to `doc`'s publish: published where `outcome` is
    /// accepted.
    /// True where it was refused, asked on an attachment before the current
    /// one, and the link is attached: it is to be asked again at once, since
    /// the current attachment's ask found it outstanding.
    fn answered(
        doc: &mut UntilAccepted,
        attached: bool,
        attachments: u64,
        outcome: &Result<(), CallFailure>,
    ) -> bool {
        let asked = doc.asked.take();
        let accepted = outcome.is_ok();
        doc.published |= accepted;
        !accepted && attached && asked.is_some_and(|on| on < attachments)
    }

    /// The outcome of a notice published on `route`'s utterances channel:
    /// [`Said::NoticeFailed`] where it failed, nothing where it was accepted.
    fn notice_outcome(
        &self,
        route: String,
        notice: Notice,
        outcome: Result<(), CallFailure>,
        said: &mut impl FnMut(Said),
    ) -> Result<(), UnaskedPurpose> {
        let channel = self.channels_of(&route)?.utterances.clone();
        if let Err(failure) = outcome {
            said(Said::NoticeFailed {
                route,
                channel,
                notice,
                failure,
            });
        }
        Ok(())
    }

    /// The table's index of `route`; a route it does not hold is
    /// [`UnaskedPurpose::Route`].
    fn asked_route(&self, route: &str) -> Result<usize, UnaskedPurpose> {
        self.routes
            .index_of(route)
            .ok_or_else(|| UnaskedPurpose::Route {
                route: route.to_owned(),
            })
    }

    /// The channels of `route`; a route the table does not hold is
    /// [`UnaskedPurpose::Route`].
    fn channels_of(&self, route: &str) -> Result<&RouteChannels, UnaskedPurpose> {
        Ok(self.routes.channels(self.asked_route(route)?))
    }

    /// Appends the link's state to `put`: for each hold, in the table's
    /// order, whether it is held, the subscribe outstanding, when it is asked
    /// again, where it stands with its first span, the ids it has seen, the
    /// publish time of the last delivery read and its later span's note; for
    /// each route's contract, then each route's `restarted` report, whether
    /// it is published and the attachment a publish is unanswered on; the
    /// attachments seen, and whether one is current. The routes, the
    /// contract documents and the `restarted` report are configuration and
    /// are not saved.
    ///
    /// Clocks: a retry time is a reading of the clock of `now`, from the
    /// origin the caller keeps, written as held; a publish time is the bus
    /// server's wall clock, written as read; attachments, replay counts and
    /// the rest are counts on no clock.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(LINK_MARK);
        put.usize(self.holds.len());
        for hold in &self.holds {
            put.bool(hold.held);
            put.option(hold.asked, |put, asked| {
                put.u64(asked.on);
                put.bool(asked.superseded);
            });
            put.option(hold.retry_at, saved::Put::duration);
            match hold.first {
                FirstSpan::Unanswered => put.u8(0),
                FirstSpan::Counted(count) => {
                    put.u8(1);
                    put.u32(count);
                }
                FirstSpan::Over => put.u8(2),
            }
            put.usize(hold.seen.len());
            for id in &hold.seen {
                put.str(id);
            }
            put.option(hold.last_published, saved::Put::i64);
            put.option(hold.later, |put, later| {
                put.option(later.after, saved::Put::i64);
                put.option(later.answer, |put, (count, gap)| {
                    put.u32(count);
                    put.option(gap, |put, gap| {
                        put.u8(match gap {
                            Gap::EpochChanged => 0,
                            Gap::BeyondRetained => 1,
                        })
                    });
                });
                put.option(later.first_row, |put, (seen, published)| {
                    put.bool(seen);
                    put.i64(published);
                });
                put.bool(later.said);
            });
        }
        put.usize(self.contracts.iter().flatten().count());
        for contract in self.contracts.iter().flatten() {
            contract.save(put);
        }
        put.usize(self.restarts.len());
        for restart in &self.restarts {
            restart.save(put);
        }
        put.u64(self.attachments);
        put.bool(self.attached);
    }

    /// Restores a state [`Link::save`] saved into a link built from the same
    /// routes and `restarted` report or none. Refuses, changing nothing,
    /// another mark, another count of holds, contracts or `restarted`
    /// reports, an attachment named that is later than the count
    /// seen, a retry time whose nanoseconds are not below a second, more seen
    /// ids than [`SEEN_MESSAGES`], an unknown first-span state or gap, and
    /// bytes that end early.
    /// Holds and contracts are restored by position in the routes' order and
    /// no route's name is saved, so its caller answers for the state having
    /// been saved under the same routes in the same order, each with the same
    /// inbound channels and contract.
    ///
    /// Clocks: its caller answers for handing it, next, readings of the same
    /// clock from the same origin as the saved link's, and the events and
    /// answers of the same attachment.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let mut ahead = take.clone();
        ahead.mark(LINK_MARK)?;
        if ahead.usize("holds")? != self.holds.len() {
            return Err(saved::Refused::Value { what: "holds" });
        }
        let mut holds = Vec::with_capacity(self.holds.len());
        for hold in &self.holds {
            let held = ahead.bool("hold held")?;
            let asked = ahead.option("subscribe asked", |take| {
                Ok(Asked {
                    on: take.u64()?,
                    superseded: take.bool("subscribe superseded")?,
                })
            })?;
            let retry_at = ahead.option("retry", |take| take.duration("reading"))?;
            let first = match ahead.u8()? {
                0 => FirstSpan::Unanswered,
                1 => FirstSpan::Counted(ahead.u32()?),
                2 => FirstSpan::Over,
                _ => return Err(saved::Refused::Value { what: "first span" }),
            };
            let count = ahead.usize("seen ids")?;
            if count > SEEN_MESSAGES {
                return Err(saved::Refused::Value { what: "seen ids" });
            }
            let mut seen = VecDeque::with_capacity(SEEN_MESSAGES);
            for _ in 0..count {
                seen.push_back(ahead.str("seen id")?.to_owned());
            }
            let last_published = ahead.option("last publish", saved::Take::i64)?;
            let later = ahead.option("later span", |take| {
                Ok(LaterSpan {
                    after: take.option("after", saved::Take::i64)?,
                    answer: take.option("answer", |take| {
                        let count = take.u32()?;
                        let gap = take.option("gap", |take| match take.u8()? {
                            0 => Ok(Gap::EpochChanged),
                            1 => Ok(Gap::BeyondRetained),
                            _ => Err(saved::Refused::Value { what: "gap" }),
                        })?;
                        Ok((count, gap))
                    })?,
                    first_row: take.option("first row", |take| {
                        Ok((take.bool("first row seen")?, take.i64()?))
                    })?,
                    said: take.bool("missed said")?,
                })
            })?;
            holds.push(HoldState {
                route: hold.route,
                kind: hold.kind,
                held,
                asked,
                retry_at,
                first,
                seen,
                last_published,
                later,
            });
        }
        let contracts = Self::take_until_accepted(
            &mut ahead,
            self.contracts.iter().flatten().count(),
            "contracts",
        )?;
        let restarts = Self::take_until_accepted(&mut ahead, self.restarts.len(), "restarts")?;
        let attachments = ahead.u64()?;
        let attached = ahead.bool("attached")?;
        let later = holds
            .iter()
            .filter_map(|hold| hold.asked.map(|asked| asked.on))
            .chain(contracts.iter().chain(&restarts).filter_map(|(_, on)| *on))
            .any(|on| on > attachments);
        if later {
            return Err(saved::Refused::Value { what: "attachment" });
        }
        *take = ahead;
        self.holds = holds;
        let docs = self
            .contracts
            .iter_mut()
            .flatten()
            .chain(&mut self.restarts);
        for (doc, (published, asked)) in docs.zip(contracts.into_iter().chain(restarts)) {
            doc.published = published;
            doc.asked = asked;
        }
        self.attachments = attachments;
        self.attached = attached;
        Ok(())
    }

    /// Reads `present` saved bodies' publish states, as [`UntilAccepted::save`]
    /// wrote them after their count; another count is refused as `what`.
    fn take_until_accepted(
        ahead: &mut saved::Take<'_>,
        present: usize,
        what: &'static str,
    ) -> Result<Vec<(bool, Option<u64>)>, saved::Refused> {
        if ahead.usize(what)? != present {
            return Err(saved::Refused::Value { what });
        }
        (0..present)
            .map(|_| {
                let published = ahead.bool("published")?;
                let asked = ahead.option("publish asked", saved::Take::u64)?;
                Ok((published, asked))
            })
            .collect()
    }

    /// The attachment is over for good.
    pub fn ended(&mut self, end: &End, said: &mut impl FnMut(Said)) {
        self.attached = false;
        said(Said::Ended(end.clone()));
    }

    /// The time on the link's clock: asks again for every hold whose retry is
    /// due while attached.
    pub fn time(&mut self, now: Duration, act: &mut impl FnMut(Action)) {
        if !self.attached {
            return;
        }
        for index in 0..self.holds.len() {
            let hold = &self.holds[index];
            let due = hold.retry_at.is_some_and(|at| at <= now);
            if due && !hold.held && hold.asked.is_none() {
                self.ask(index, act);
            }
        }
    }

    /// The hold whose channel is `channel`.
    fn hold_of(&self, channel: &str) -> Option<usize> {
        let (route, kind) = self.routes.by_inbound(channel)?;
        self.holds
            .iter()
            .position(|hold| hold.route == route && hold.kind == kind)
    }

    /// The channel of hold `index`.
    fn channel(&self, index: usize) -> String {
        let hold = &self.holds[index];
        self.routes.inbound(hold.route, hold.kind).to_owned()
    }

    fn ask(&mut self, index: usize, act: &mut impl FnMut(Action)) {
        let channel = self.channel(index);
        let hold = &mut self.holds[index];
        hold.asked = Some(Asked {
            on: self.attachments,
            superseded: false,
        });
        hold.retry_at = None;
        hold.end_first();
        hold.begin_later();
        let retain_depth = match hold.kind {
            Kind::Reply => REPLIES_RETAIN_DEPTH,
            Kind::Announcement => ANNOUNCEMENTS_RETAIN_DEPTH,
        };
        // TODO(cursors-not-kept-across-restarts): no saved cursor is presented
        // here, so a run's first subscribe is handed its channel's newest
        // messages again.
        act(Action::Subscribe(Hold {
            channel,
            push_depth: hold.push_depth(),
            retain_depth,
            resume: Resume::Resume,
        }));
    }

    /// An event about hold `index` was read: the answer to a
    /// subscribe still outstanding on it is older than the event. Its
    /// attachment becomes the current one, so that one the hold is skipped
    /// at while the answer is outstanding is seen when the answer comes.
    fn supersede(&mut self, index: usize) {
        let attachments = self.attachments;
        if let Some(asked) = &mut self.holds[index].asked {
            asked.on = attachments;
            asked.superseded = true;
        }
    }

    /// Hold `index` is open, with `replay_count` rows of its span replayed.
    /// `resubscribed` is a span the server opened without the link's asking,
    /// which begins at this answer.
    fn listening(
        &mut self,
        index: usize,
        replay_count: u32,
        gap: Option<Gap>,
        resubscribed: bool,
        said: &mut impl FnMut(Said),
    ) {
        let channel = self.channel(index);
        let hold = &mut self.holds[index];
        hold.held = true;
        hold.retry_at = None;
        match hold.first {
            FirstSpan::Unanswered => hold.first = FirstSpan::Counted(replay_count),
            FirstSpan::Counted(_) => {
                hold.first = FirstSpan::Over;
                hold.begin_later();
            }
            FirstSpan::Over if resubscribed || hold.later.is_none() => hold.begin_later(),
            FirstSpan::Over => {}
        }
        if let Some(later) = &mut hold.later {
            later.answer = Some((replay_count, gap));
        }
        let route = hold.route;
        said(Said::Listening {
            route: self.routes.name(route).to_owned(),
            channel,
            replay_count,
            gap,
        });
        self.judge_later(index, said);
    }

    /// Hold `index` is not held. `stale` is an answer to an ask
    /// made on an earlier attachment than the current one, whose own ask was
    /// skipped while that one was unanswered: the hold is then asked for at
    /// once while attached. Otherwise it is asked for again
    /// [`RESUBSCRIBE_AFTER`] from `now`.
    fn not_listening(
        &mut self,
        index: usize,
        now: Duration,
        stale: bool,
        failure: Option<CallFailure>,
        act: &mut impl FnMut(Action),
        said: &mut impl FnMut(Said),
    ) {
        let hold = &mut self.holds[index];
        hold.held = false;
        hold.end_first();
        hold.later = None;
        let at_once = stale && self.attached;
        let retry_in = if at_once {
            Duration::ZERO
        } else {
            RESUBSCRIBE_AFTER
        };
        said(Said::NotListening {
            route: self.routes.name(self.holds[index].route).to_owned(),
            channel: self.channel(index),
            retry_in,
            failure,
        });
        if at_once {
            self.ask(index, act);
        } else {
            self.holds[index].retry_at = Some(now + retry_in);
        }
    }

    fn publish_contract(&mut self, index: usize, act: &mut impl FnMut(Action)) {
        let route = self.routes.name(index).to_owned();
        if let Some(contract) = self.contracts[index].as_mut() {
            contract.ask(self.attachments, Purpose::Contract { route }, act);
        }
    }

    fn publish_restarted(&mut self, index: usize, act: &mut impl FnMut(Action)) {
        let route = self.routes.name(index).to_owned();
        self.restarts[index].ask(self.attachments, Purpose::Restarted { route }, act);
    }
}
