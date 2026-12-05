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
//! not retried for the same reason.
//!
//! A route holds one or two inbound channels: its replies channel and, where
//! it names one, its announcements channel. Each is a hold of its own, asked
//! for at every attachment (a route's replies hold before its announcements
//! hold), asked again [`RESUBSCRIBE_AFTER`] it was answered unavailable,
//! dropped or failed, and superseded by an event about it.
//!
//! No announcement the server replays is handed on: one published before its
//! hold was granted is timed for a moment that has passed. The server answers
//! a cursorless subscribe with the newest rows the channel retains, written
//! first in the span and numbered from 1, and says how many in the answer's
//! `replay_count`. An announcements hold keeps the count of its current span,
//! set by an [`Subscribed::Open`] answer that is not superseded and by an
//! [`Event::Resubscribed`], and unknown from the moment the hold is asked for
//! and whenever it is said not held. A text delivery on it is
//! [`Said::Announcement`] only where the count is known and the delivery's
//! `seq` exceeds it; at or below the count it is [`DropReason::Replayed`], and
//! with the count unknown [`DropReason::HoldNotOpen`]. The rows of a span may
//! reach the link before the subscribe's answer that says which of them are
//! replayed; they are dropped, not kept for the answer, so a live
//! announcement published between the server's grant and the link's reading
//! of the answer is lost and said dropped. A replies hold has no such rule:
//! every text delivery on it is a [`Said::Reply`].
//!
//! What this assumes of the caller: the events of one channel are handed to
//! [`Link::event`] in the order the server sent them, an
//! [`Event::Resubscribed`] before the rows of its span, and a delivery's `seq`
//! is the server's, restarting at 1 with each span. Nothing is assumed of
//! when a subscribe's answer is handed back. A `seq` and a replay count are
//! counts of messages on no clock; a delivery's publish time is not read, no
//! age is computed and nothing expires.
//!
//! Clocks: `now`, handed to [`Link::event`], [`Link::subscribed`] and
//! [`Link::time`], is a reading of one monotonic clock of the host that runs
//! the link, a [`Duration`] from an origin its caller chooses and keeps. The
//! link compares readings only with each other and reads no clock.
//! [`RESUBSCRIBE_AFTER`] and [`Said::NotListening`]'s `retry_in` are durations
//! on that clock. Nothing it takes or says carries a frame index; a caller
//! that sets a [`Said`] beside frames stamps it where it takes it in.
//!
//! **Saved state.** [`Link::save`] appends the subscriptions' and contracts'
//! state and the attachment count to bytes in `brenn_stage`'s saved layout,
//! and [`Link::restore`] reads them into a link built from the same routes,
//! which then continues exactly as the saved one would. A retry time saved is
//! a reading of the clock of `now`, and its restorer hands readings from the
//! same origin.

use std::fmt;
use std::time::Duration;

use brain_codec::{
    Command, ContractChannels, ContractTerms, Interruption, TurnRef, Utterance, Wake,
};
use brenn_stage::saved;
use bus::{Body, CallFailure, End, Event, Facts, Gap, Hold, Publish, Resume, Subscribed, Urgency};

mod routes;

/// [`Link`]'s mark in saved bytes.
const LINK_MARK: u32 = u32::from_le_bytes(*b"lnk1");

use routes::Inbound;

pub use routes::{InvalidRoutes, RouteChannels, Routes};

#[cfg(test)]
mod tests;

/// How long after a hold was answered unavailable, dropped or failed it is
/// asked for again, on the clock of `now`.
pub const RESUBSCRIBE_AFTER: Duration = Duration::from_secs(30);

/// The push depth of every replies hold: at least one, with room for a burst
/// of continuation segments.
pub const REPLIES_PUSH_DEPTH: u64 = 4;

/// The retain depth of every replies hold, asked for with no cursor. Replies
/// are only meaningful live, so the hold asks for no rows to be kept for it.
/// The server still answers every cursorless subscribe with the newest rows
/// the channel retains, up to the larger of the push and retain depths it
/// granted, and they are handed on as replies.
///
/// TODO(replies-hold-replays-retained-rows): a replayed reply that names no
/// turn is taken for the open turn's answer when one is waiting.
pub const REPLIES_RETAIN_DEPTH: u64 = 0;

/// The push depth of every announcements hold: how many announcements the
/// server may push in one burst. The link hands each on as it arrives and
/// bounds nothing itself; a caller that holds announcements to be said in
/// turn bounds what waits.
pub const ANNOUNCEMENTS_PUSH_DEPTH: u64 = 4;

/// The retain depth of every announcements hold, asked for with no cursor.
/// The rows the server replays all the same are dropped (see the crate
/// documentation).
pub const ANNOUNCEMENTS_RETAIN_DEPTH: u64 = 0;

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
            | Purpose::Contract { route } => Some(route),
            Purpose::Command { .. } => None,
        }
    }
}

/// A notice: a publish whose failure is reported and expects no reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    Wake,
    Interruption,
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
    /// A row on an announcements channel the server replayed: its `seq` is at
    /// or below its span's replay count.
    Replayed,
    /// A row on an announcements channel while the replay count of its span
    /// is unknown: the subscribe's answer has not been read, or the hold is
    /// not held.
    HoldNotOpen,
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
    /// channel. On an announcements channel, `replay_count` rows of the span
    /// are replayed and dropped.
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
    /// A text delivery on a route's replies channel, read. `seq` and
    /// `dropped` are the delivery's: a non-zero `dropped` is messages lost on
    /// the channel ahead of this one.
    Reply {
        route: String,
        channel: String,
        reply: brain_codec::Reply,
        message_id: String,
        seq: u64,
        dropped: u64,
    },
    /// A text delivery on a route's announcements channel, read, that the
    /// server did not replay. `seq` and `dropped` are as in [`Said::Reply`].
    Announcement {
        route: String,
        channel: String,
        reply: brain_codec::Reply,
        message_id: String,
        seq: u64,
        dropped: u64,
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
    /// A wake or interruption publish failed.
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
    /// `"wake"` for [`Purpose::Wake`] and `"contract"` for
    /// [`Purpose::Contract`].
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
    kind: Inbound,
    /// The server has the subscription open.
    held: bool,
    /// The subscribe whose answer has not been handed back. There is at most
    /// one, so the answer handed back for the channel is its answer.
    asked: Option<Asked>,
    /// When to ask again.
    retry_at: Option<Duration>,
    /// The replay count of the current span: known from an open answer or a
    /// resubscribe until the hold is asked for again or said not held. Only
    /// an announcements hold reads it.
    replay: Option<u32>,
}

impl HoldState {
    fn new(route: usize, kind: Inbound) -> Self {
        Self {
            route,
            kind,
            held: false,
            asked: None,
            retry_at: None,
            replay: None,
        }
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

/// The state of one route's contract document.
#[derive(Debug)]
struct ContractState {
    channel: String,
    /// Rendered once, so every publish of it carries the same bytes.
    body: String,
    published: bool,
    /// The attachment a publish is unanswered on.
    asked: Option<u64>,
}

/// The link's state. See the crate documentation.
#[derive(Debug)]
pub struct Link {
    routes: Routes,
    holds: Vec<HoldState>,
    contracts: Vec<Option<ContractState>>,
    /// Attachments seen, so an answer can tell whether a new attachment came
    /// while it was outstanding.
    attachments: u64,
    attached: bool,
}

impl Link {
    /// A link for `routes`, with each route's contract document rendered from
    /// its channels and `terms`. Nothing is asked for until the first
    /// [`Event::Attached`].
    pub fn new(routes: Routes, terms: &ContractTerms) -> Self {
        let contracts = routes
            .iter()
            .map(|(_, channels)| {
                channels.contract.as_ref().map(|channel| ContractState {
                    channel: channel.clone(),
                    body: brain_codec::contract(
                        &ContractChannels {
                            utterances: channels.utterances.clone(),
                            replies: channels.replies.clone(),
                            wake: channels.wake.clone(),
                            announcements: channels.announcements.clone(),
                        },
                        terms,
                    ),
                    published: false,
                    asked: None,
                })
            })
            .collect();
        let holds = routes
            .iter()
            .enumerate()
            .flat_map(|(index, (_, channels))| {
                let announcements = channels
                    .announcements
                    .as_ref()
                    .map(|_| HoldState::new(index, Inbound::Announcements));
                [Some(HoldState::new(index, Inbound::Replies)), announcements]
            })
            .flatten()
            .collect();
        Self {
            routes,
            holds,
            contracts,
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
                    self.listening(index, *replay_count, *gap, said);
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
                let found = self.routes.by_inbound(&delivery.channel);
                let reason = match (found, &delivery.body) {
                    (None, _) => DropReason::UnexpectedChannel,
                    (Some(_), Body::Other { .. }) => DropReason::NotText,
                    (Some((index, Inbound::Replies)), Body::Text(text)) => {
                        said(Said::Reply {
                            route: self.routes.name(index).to_owned(),
                            channel: delivery.channel.clone(),
                            reply: brain_codec::read_reply(text),
                            message_id: delivery.message_id.clone(),
                            seq: delivery.seq,
                            dropped: delivery.dropped,
                        });
                        return;
                    }
                    (Some((index, Inbound::Announcements)), Body::Text(text)) => {
                        let replay = self
                            .hold_of(&delivery.channel)
                            .and_then(|hold| self.holds[hold].replay);
                        match replay {
                            None => DropReason::HoldNotOpen,
                            Some(count) if delivery.seq <= u64::from(count) => DropReason::Replayed,
                            Some(_) => {
                                said(Said::Announcement {
                                    route: self.routes.name(index).to_owned(),
                                    channel: delivery.channel.clone(),
                                    reply: brain_codec::read_reply(text),
                                    message_id: delivery.message_id.clone(),
                                    seq: delivery.seq,
                                    dropped: delivery.dropped,
                                });
                                return;
                            }
                        }
                    }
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
                self.listening(index, replay_count, gap, said)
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
                let channel = self.channels_of(&route)?.utterances.clone();
                if let Err(failure) = outcome {
                    said(Said::NoticeFailed {
                        route,
                        channel,
                        notice: Notice::Interruption,
                        failure,
                    });
                }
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
                let attachments = self.attachments;
                let attached = self.attached;
                let Some(contract) = self.contracts[index].as_mut() else {
                    return Err(UnaskedPurpose::Channel {
                        route,
                        field: "contract",
                    });
                };
                let asked = contract.asked.take();
                let channel = contract.channel.clone();
                match outcome {
                    Ok(()) => {
                        contract.published = true;
                        said(Said::ContractPublished { route, channel });
                    }
                    Err(failure) => {
                        said(Said::ContractRefused {
                            route,
                            channel,
                            failure,
                        });
                        if attached && asked.is_some_and(|on| on < attachments) {
                            self.publish_contract(index, act);
                        }
                    }
                }
            }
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
    /// again and its span's replay count; for each route's contract, whether
    /// it is published and the attachment a publish is unanswered on; the
    /// attachments seen, and whether one is current. The routes and the
    /// contract documents are configuration and are not saved.
    ///
    /// Clocks: a retry time is a reading of the clock of `now`, from the
    /// origin the caller keeps, written as held; attachments, replay counts
    /// and the rest are counts on no clock.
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
            put.option(hold.replay, saved::Put::u32);
        }
        put.usize(self.contracts.iter().flatten().count());
        for contract in self.contracts.iter().flatten() {
            put.bool(contract.published);
            put.option(contract.asked, saved::Put::u64);
        }
        put.u64(self.attachments);
        put.bool(self.attached);
    }

    /// Restores a state [`Link::save`] saved into a link built from the same
    /// routes. Refuses, changing nothing, another mark, another count of
    /// holds or contracts, an attachment named that is later than the count
    /// seen, a retry time whose nanoseconds are not below a second, and bytes
    /// that end early.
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
            let replay = ahead.option("replay count", saved::Take::u32)?;
            holds.push(HoldState {
                route: hold.route,
                kind: hold.kind,
                held,
                asked,
                retry_at,
                replay,
            });
        }
        let present = self.contracts.iter().flatten().count();
        if ahead.usize("contracts")? != present {
            return Err(saved::Refused::Value { what: "contracts" });
        }
        let mut contracts = Vec::with_capacity(present);
        for _ in 0..present {
            let published = ahead.bool("contract published")?;
            let asked = ahead.option("contract asked", saved::Take::u64)?;
            contracts.push((published, asked));
        }
        let attachments = ahead.u64()?;
        let attached = ahead.bool("attached")?;
        let later = holds
            .iter()
            .filter_map(|hold| hold.asked.map(|asked| asked.on))
            .chain(contracts.iter().filter_map(|(_, on)| *on))
            .any(|on| on > attachments);
        if later {
            return Err(saved::Refused::Value { what: "attachment" });
        }
        *take = ahead;
        self.holds = holds;
        for (contract, (published, asked)) in self.contracts.iter_mut().flatten().zip(contracts) {
            contract.published = published;
            contract.asked = asked;
        }
        self.attachments = attachments;
        self.attached = attached;
        Ok(())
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
        hold.replay = None;
        let (push_depth, retain_depth) = match hold.kind {
            Inbound::Replies => (REPLIES_PUSH_DEPTH, REPLIES_RETAIN_DEPTH),
            Inbound::Announcements => (ANNOUNCEMENTS_PUSH_DEPTH, ANNOUNCEMENTS_RETAIN_DEPTH),
        };
        act(Action::Subscribe(Hold {
            channel,
            push_depth,
            retain_depth,
            resume: Resume::Cursorless,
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
    fn listening(
        &mut self,
        index: usize,
        replay_count: u32,
        gap: Option<Gap>,
        said: &mut impl FnMut(Said),
    ) {
        let channel = self.channel(index);
        let hold = &mut self.holds[index];
        hold.held = true;
        hold.retry_at = None;
        hold.replay = Some(replay_count);
        let route = hold.route;
        said(Said::Listening {
            route: self.routes.name(route).to_owned(),
            channel,
            replay_count,
            gap,
        });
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
        self.holds[index].held = false;
        self.holds[index].replay = None;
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
        let attachments = self.attachments;
        let Some(contract) = self.contracts[index].as_mut() else {
            return;
        };
        if contract.published || contract.asked.is_some() {
            return;
        }
        contract.asked = Some(attachments);
        act(Action::Publish {
            publish: Publish {
                channel: contract.channel.clone(),
                text: contract.body.clone(),
                urgency: Urgency::Low,
            },
            purpose: Purpose::Contract {
                route: self.routes.name(index).to_owned(),
            },
        });
    }
}
