//! The brain link: which channels a route means, the subscriptions a process
//! holds, the contract document's publish, and the turning of deliveries and
//! call outcomes into what a turn ledger and a record are told.
//!
//! One state value, [`Link`], with no I/O. It asks its caller for every call
//! through [`Action`] and is handed every answer back, at any later time and
//! in any order, with the [`Purpose`] or channel it asked with. It tells its
//! caller what happened through [`Said`]. It holds no decision about a turn:
//! a reply is read and handed on whatever turn it names, and a failed
//! utterance publish is reported, not retried, since one lost between the
//! socket and its answer may still have landed, and a second copy would have
//! the peer answer twice.
//!
//! Clocks: `now`, handed to [`Link::event`], [`Link::subscribed`] and
//! [`Link::time`], is a reading of one monotonic clock of the host that runs
//! the link, a [`Duration`] from an origin its caller chooses and keeps. The
//! link compares readings only with each other and reads no clock.
//! [`RESUBSCRIBE_AFTER`] and [`Said::NotListening`]'s `retry_in` are durations
//! on that clock. Nothing it takes or says carries a frame index; a caller
//! that sets a [`Said`] beside frames stamps it where it takes it in.

use std::fmt;
use std::time::Duration;

use brain_codec::{ContractChannels, ContractTerms, Interruption, TurnRef, Utterance, Wake};
use bus::{Body, CallFailure, End, Event, Facts, Gap, Hold, Publish, Resume, Subscribed, Urgency};

mod routes;

pub use routes::{InvalidRoutes, RouteChannels, Routes};

#[cfg(test)]
mod tests;

/// How long after a hold was answered unavailable, dropped or failed it is
/// asked for again, on the clock of `now`.
pub const RESUBSCRIBE_AFTER: Duration = Duration::from_secs(30);

/// The push depth of every replies hold: at least one, with room for a burst
/// of continuation segments.
pub const REPLIES_PUSH_DEPTH: u64 = 4;

/// The retain depth of every replies hold. Replies are only meaningful live:
/// a stale answer to a turn that has long since ended is noise, so nothing is
/// retained and no cursor is resumed.
pub const REPLIES_RETAIN_DEPTH: u64 = 0;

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
    Utterance { route: String, turn: TurnRef },
    Interruption { route: String },
    Wake { route: String },
    Contract { route: String },
}

impl Purpose {
    /// The route the publish was on.
    pub fn route(&self) -> &str {
        match self {
            Purpose::Utterance { route, .. }
            | Purpose::Interruption { route }
            | Purpose::Wake { route }
            | Purpose::Contract { route } => route,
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
    /// The channel is no route's replies channel.
    UnexpectedChannel,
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
    /// A replies hold is open.
    Listening {
        route: String,
        channel: String,
        replay_count: u32,
        gap: Option<Gap>,
    },
    /// A replies hold is not held, and is asked for again in `retry_in` or at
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
        }
    }
}

impl std::error::Error for UnaskedPurpose {}

/// The state of one route's replies hold.
#[derive(Debug, Default)]
struct HoldState {
    /// The server has the subscription open.
    held: bool,
    /// The subscribe whose answer has not been handed back. There is at most
    /// one, so the answer handed back for the channel is its answer.
    asked: Option<Asked>,
    /// When to ask again.
    retry_at: Option<Duration>,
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
                        },
                        terms,
                    ),
                    published: false,
                    asked: None,
                })
            })
            .collect();
        let holds = (0..routes.len()).map(|_| HoldState::default()).collect();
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
            } => match self.routes.by_replies(channel) {
                Some(index) => {
                    self.supersede(index);
                    self.listening(index, *replay_count, *gap, said);
                }
                None => said(Said::UnknownChannel {
                    channel: channel.clone(),
                }),
            },
            Event::SubscriptionDropped { channel } => match self.routes.by_replies(channel) {
                Some(index) => {
                    self.supersede(index);
                    self.not_listening(index, now, false, None, act, said);
                }
                None => said(Said::UnknownChannel {
                    channel: channel.clone(),
                }),
            },
            Event::Delivery(delivery) => {
                let route = self.routes.by_replies(&delivery.channel);
                let reason = match (route, &delivery.body) {
                    (Some(index), Body::Text(text)) => {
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
                    (Some(_), Body::Other { .. }) => DropReason::NotText,
                    (None, _) => DropReason::UnexpectedChannel,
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
        let Some(index) = self.routes.by_replies(channel) else {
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
    /// A purpose the link could not have asked with, one naming a route the
    /// table does not hold or a wake or contract channel the route does not
    /// have, is refused as [`UnaskedPurpose`] whatever the outcome: nothing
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
        let index = self
            .routes
            .index_of(purpose.route())
            .ok_or_else(|| UnaskedPurpose::Route {
                route: purpose.route().to_owned(),
            })?;
        let channels = self.routes.channels(index);
        match purpose {
            Purpose::Utterance { route, turn } => match outcome {
                Ok(()) => said(Said::Sent { route, turn }),
                Err(failure) => said(Said::SendFailed {
                    route,
                    channel: channels.utterances.clone(),
                    turn,
                    failure,
                }),
            },
            Purpose::Interruption { route } => {
                if let Err(failure) = outcome {
                    said(Said::NoticeFailed {
                        route,
                        channel: channels.utterances.clone(),
                        notice: Notice::Interruption,
                        failure,
                    });
                }
            }
            Purpose::Wake { route } => {
                let Some(channel) = channels.wake.clone() else {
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

    fn ask(&mut self, index: usize, act: &mut impl FnMut(Action)) {
        let hold = &mut self.holds[index];
        hold.asked = Some(Asked {
            on: self.attachments,
            superseded: false,
        });
        hold.retry_at = None;
        act(Action::Subscribe(Hold {
            channel: self.routes.channels(index).replies.clone(),
            push_depth: REPLIES_PUSH_DEPTH,
            retain_depth: REPLIES_RETAIN_DEPTH,
            resume: Resume::Cursorless,
        }));
    }

    /// An event about the hold of route `index` was read: the answer to a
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

    /// The hold of route `index` is open.
    fn listening(
        &mut self,
        index: usize,
        replay_count: u32,
        gap: Option<Gap>,
        said: &mut impl FnMut(Said),
    ) {
        let hold = &mut self.holds[index];
        hold.held = true;
        hold.retry_at = None;
        said(Said::Listening {
            route: self.routes.name(index).to_owned(),
            channel: self.routes.channels(index).replies.clone(),
            replay_count,
            gap,
        });
    }

    /// The hold of route `index` is not held. `stale` is an answer to an ask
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
        let at_once = stale && self.attached;
        let retry_in = if at_once {
            Duration::ZERO
        } else {
            RESUBSCRIBE_AFTER
        };
        said(Said::NotListening {
            route: self.routes.name(index).to_owned(),
            channel: self.routes.channels(index).replies.clone(),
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
