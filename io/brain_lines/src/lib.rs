//! What the brain link says, as event lines.
//!
//! The one translation from a [`Said`] to its line: [`line`] gives the event
//! name and the fields, in the envelope of [`event_lines`], and [`emit`]
//! writes them on the caller's [`Lines`].
//!
//! - `brenn_attached`: the attachment is live; every fact of it.
//! - `brenn_detached`: the attachment dropped; `detail`, what the loss said.
//! - `brenn_ended`: the attachment is over for good; `cause`, with `status`,
//!   `detail` or `attachments` where the cause has one. Every
//!   `retry_in_ms` an earlier line named is void after it: nothing is asked
//!   for once an attachment has ended.
//! - `brenn_subscribed`: one of a route's inbound channels, its replies or
//!   its announcements channel, named by `channel`, is listening;
//!   `replay_count`, and `gap` as `null`, `epoch_changed` or
//!   `beyond_retained`. On an announcements channel `replay_count` is how
//!   many rows of the span the server replayed, each of them dropped: at
//!   most that many lines that follow are `brenn_delivery_dropped` with
//!   `replayed`, and a replayed row that reached the link before this line
//!   was dropped `hold_not_open` instead.
//! - `brenn_channel_unavailable`: one of a route's inbound channels, named by
//!   `channel`, is not held.
//!   `retry_in_ms` is an integer, never null: the milliseconds until it is
//!   asked for again, or at the next attachment if that comes first; `0`
//!   means the subscribe is already out again, sent with this line. `detail`
//!   is the failed call's failure, `null` when the channel was answered
//!   unavailable or dropped.
//! - `brenn_unknown_channel`: an answer or a drop named a channel no route
//!   holds; `retry_in_ms` is `null`, since nothing was scheduled.
//! - `brenn_reply`: a reply read on a route's replies channel: its `channel`,
//!   `message_id`, `seq` and `dropped` (a non-zero `dropped` is messages lost
//!   ahead of it), the `speech`, each mark with its byte offset `at` into the
//!   speech, and `answers`, the turn it names or `null`.
//! - `brenn_announcement`: an announcement read on a route's announcements
//!   channel that the server did not replay, with the fields `brenn_reply`
//!   has.
//! - `brenn_delivery_dropped`: a delivery handed to nobody; its `channel`,
//!   `message_id`, `seq`, `dropped`, and `reason` as `not_text`,
//!   `unexpected_channel`, `replayed` (a row on an announcements channel the
//!   server replayed) or `hold_not_open` (a row on an announcements channel
//!   before its subscribe's answer was read, or while it is not held).
//! - `brenn_utterance_sent`: an utterance publish was accepted.
//! - `brenn_utterance_publish_failed`: an utterance publish failed; `detail`
//!   and `may_have_landed`.
//! - `brenn_wake_publish_failed`, `brenn_interruption_publish_failed`: a
//!   notice's publish failed; `channel` and `detail`.
//! - `brenn_command_publish_failed`: a granted command's publish failed;
//!   `word`, `channel`, `may_have_landed` and `detail`. It names no route.
//! - `brenn_contract_published`, `brenn_contract_publish_failed`: the
//!   contract document's publish was accepted, or failed with `detail`.
//!
//! [`FactsFields`], [`EndFields`], [`GapFields`], [`ReplyFields`] and
//! [`VolumeMarkFields`] are the forms these lines give an attachment's facts,
//! its end, a subscription's gap, a reply and a `<volume/>` mark, for any
//! other line that states one; the first three are read back too.
//!
//! Every line that concerns a route names it, and every line that concerns a
//! channel names the channel. A `detail` is the failure's own text. No line
//! carries a credential.
//!
//! Clocks: `retry_in_ms` is a delay on the link's monotonic clock from the
//! moment the link said it. `ts_ms` is the envelope's, the writer's wall
//! clock. No line carries a frame index or a reading of a frame clock.

use std::io::Write;

use brain_codec::{Answers, CueKind, Mark, Reply, TurnRef, VolumeMark};
use brain_link::{DropReason, Notice, Said};
use bus::{End, Facts, Gap};
use event_lines::Lines;
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

/// The fields of one line, to be serialised into the envelope.
#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct Fields<'a>(Inner<'a>);

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum Inner<'a> {
    Attached(FactsFields),
    Detail {
        detail: &'a str,
    },
    Ended(EndFields),
    Subscribed {
        route: &'a str,
        channel: &'a str,
        replay_count: u32,
        gap: Option<GapFields>,
    },
    Unavailable {
        route: &'a str,
        channel: &'a str,
        retry_in_ms: u64,
        detail: Option<String>,
    },
    UnknownChannel {
        channel: &'a str,
        retry_in_ms: Option<u64>,
    },
    Reply {
        route: &'a str,
        channel: &'a str,
        message_id: &'a str,
        seq: u64,
        dropped: u64,
        #[serde(flatten)]
        reply: ReplyFields<'a>,
    },
    Dropped {
        channel: &'a str,
        message_id: &'a str,
        seq: u64,
        dropped: u64,
        reason: &'static str,
    },
    Sent {
        route: &'a str,
        turn: &'a TurnRef,
    },
    SendFailed {
        route: &'a str,
        channel: &'a str,
        turn: &'a TurnRef,
        may_have_landed: bool,
        detail: String,
    },
    Failed {
        route: &'a str,
        channel: &'a str,
        detail: String,
    },
    CommandFailed {
        word: &'a str,
        channel: &'a str,
        may_have_landed: bool,
        detail: String,
    },
    Published {
        route: &'a str,
        channel: &'a str,
    },
}

/// An attachment's facts as `brenn_attached` states them: `session`,
/// `protocol`, `max_body_bytes` and `alert_granted`. Written and read back.
///
/// **Clocks.** On no clock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactsFields {
    session: String,
    protocol: u32,
    max_body_bytes: u64,
    alert_granted: bool,
}

impl From<&Facts> for FactsFields {
    fn from(facts: &Facts) -> Self {
        let Facts {
            session,
            protocol,
            max_body_bytes,
            alert_granted,
        } = facts.clone();
        FactsFields {
            session,
            protocol,
            max_body_bytes,
            alert_granted,
        }
    }
}

impl From<FactsFields> for Facts {
    fn from(fields: FactsFields) -> Self {
        let FactsFields {
            session,
            protocol,
            max_body_bytes,
            alert_granted,
        } = fields;
        Facts {
            session,
            protocol,
            max_body_bytes,
            alert_granted,
        }
    }
}

/// An attachment's end as `brenn_ended` states it: `cause`, with `status`,
/// `detail` or `attachments` where the cause has one. Written and read back.
///
/// **Clocks.** On no clock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cause", rename_all = "snake_case", deny_unknown_fields)]
pub enum EndFields {
    Closed,
    CredentialRejected { status: u16 },
    Incompatible { detail: String },
    Futile { attachments: u32 },
    Protocol { detail: String },
    Fault { detail: String },
}

impl From<&End> for EndFields {
    fn from(end: &End) -> Self {
        match end.clone() {
            End::Closed => Self::Closed,
            End::CredentialRejected { status } => Self::CredentialRejected { status },
            End::Incompatible { detail } => Self::Incompatible { detail },
            End::Futile { attachments } => Self::Futile { attachments },
            End::Protocol { detail } => Self::Protocol { detail },
            End::Fault { detail } => Self::Fault { detail },
        }
    }
}

impl From<EndFields> for End {
    fn from(fields: EndFields) -> Self {
        match fields {
            EndFields::Closed => End::Closed,
            EndFields::CredentialRejected { status } => End::CredentialRejected { status },
            EndFields::Incompatible { detail } => End::Incompatible { detail },
            EndFields::Futile { attachments } => End::Futile { attachments },
            EndFields::Protocol { detail } => End::Protocol { detail },
            EndFields::Fault { detail } => End::Fault { detail },
        }
    }
}

/// Why a subscription's replay fell short, as `brenn_subscribed`'s `gap`
/// states it: `epoch_changed` or `beyond_retained`. Written and read back.
///
/// **Clocks.** On no clock: the epoch named is the bus's, not a frame
/// clock's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapFields {
    EpochChanged,
    BeyondRetained,
}

impl From<Gap> for GapFields {
    fn from(gap: Gap) -> Self {
        match gap {
            Gap::EpochChanged => Self::EpochChanged,
            Gap::BeyondRetained => Self::BeyondRetained,
        }
    }
}

impl From<GapFields> for Gap {
    fn from(fields: GapFields) -> Self {
        match fields {
            GapFields::EpochChanged => Gap::EpochChanged,
            GapFields::BeyondRetained => Gap::BeyondRetained,
        }
    }
}

/// A reply's fields as `brenn_reply` states them: `speech`, `answers`, the
/// turn it names or `null`, and `marks`, each mark with its byte offset `at`
/// into the speech and its kind as `mark`, in the reply's order. For
/// `#[serde(flatten)]` in any line that states a reply.
///
/// **Clocks.** On no clock: an offset is a byte count into the speech.
#[derive(Debug, Serialize)]
pub struct ReplyFields<'a> {
    speech: &'a str,
    answers: Option<&'a TurnRef>,
    marks: Marks<'a>,
}

impl<'a> ReplyFields<'a> {
    pub fn of(reply: &'a Reply) -> Self {
        let Reply { speech, marks: _ } = reply;
        ReplyFields {
            speech,
            answers: match reply.answers() {
                Answers::Named(turn) => Some(turn),
                Answers::Unnamed => None,
            },
            marks: Marks::of(reply),
        }
    }
}

/// A reply's marks, in the reply's order.
#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Marks<'a>(Vec<MarkLine<'a>>);

impl<'a> Marks<'a> {
    fn of(reply: &'a Reply) -> Self {
        Marks(
            reply
                .marks
                .iter()
                .map(|placed| MarkLine {
                    at: placed.at,
                    mark: mark_fields(&placed.mark),
                })
                .collect(),
        )
    }
}

/// A `<volume/>` mark's attributes, each `null` where it was not given. For
/// any line that states what a volume mark asked.
///
/// **Clocks.** On no clock: every number is decibels except
/// `ambient_ref_dbfs`, which is dBFS.
#[derive(Debug, Serialize)]
pub struct VolumeMarkFields {
    db: Option<f32>,
    hold_db: Option<f32>,
    auto: Option<bool>,
    k_ambient: Option<f32>,
    ambient_ref_dbfs: Option<f32>,
    auto_min_db: Option<f32>,
    auto_max_db: Option<f32>,
}

impl VolumeMarkFields {
    pub fn of(mark: &VolumeMark) -> Self {
        let VolumeMark {
            db,
            hold_db,
            auto,
            k_ambient,
            ambient_ref_dbfs,
            auto_min_db,
            auto_max_db,
        } = *mark;
        VolumeMarkFields {
            db,
            hold_db,
            auto,
            k_ambient,
            ambient_ref_dbfs,
            auto_min_db,
            auto_max_db,
        }
    }
}

/// One mark of a reply, at its byte offset into the speech.
#[derive(Debug, Serialize)]
struct MarkLine<'a> {
    at: usize,
    #[serde(flatten)]
    mark: MarkFields<'a>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "mark", rename_all = "snake_case")]
enum MarkFields<'a> {
    Reply {
        to: Option<&'a TurnRef>,
    },
    Continued,
    Listen,
    Cue {
        kind: &'static str,
        name: &'a str,
        speed: Option<f64>,
    },
    Volume(VolumeMarkFields),
    Barge {
        speech: &'static str,
    },
    Unknown {
        raw: &'a str,
    },
}

/// The event name and the fields of `said`'s line.
pub fn line(said: &Said) -> (&'static str, Fields<'_>) {
    let (event, inner) = match said {
        Said::Attached(facts) => ("brenn_attached", Inner::Attached(facts.into())),
        Said::Detached { detail } => ("brenn_detached", Inner::Detail { detail }),
        Said::Ended(end) => ("brenn_ended", Inner::Ended(end.into())),
        Said::Listening {
            route,
            channel,
            replay_count,
            gap,
        } => (
            "brenn_subscribed",
            Inner::Subscribed {
                route,
                channel,
                replay_count: *replay_count,
                gap: gap.map(GapFields::from),
            },
        ),
        Said::NotListening {
            route,
            channel,
            retry_in,
            failure,
        } => (
            "brenn_channel_unavailable",
            Inner::Unavailable {
                route,
                channel,
                retry_in_ms: u64::try_from(retry_in.as_millis()).unwrap_or(u64::MAX),
                detail: failure.as_ref().map(ToString::to_string),
            },
        ),
        Said::UnknownChannel { channel } => (
            "brenn_unknown_channel",
            Inner::UnknownChannel {
                channel,
                retry_in_ms: None,
            },
        ),
        Said::Reply {
            route,
            channel,
            reply,
            message_id,
            seq,
            dropped,
        } => (
            "brenn_reply",
            Inner::Reply {
                route,
                channel,
                message_id,
                seq: *seq,
                dropped: *dropped,
                reply: ReplyFields::of(reply),
            },
        ),
        Said::Announcement {
            route,
            channel,
            reply,
            message_id,
            seq,
            dropped,
        } => (
            "brenn_announcement",
            Inner::Reply {
                route,
                channel,
                message_id,
                seq: *seq,
                dropped: *dropped,
                reply: ReplyFields::of(reply),
            },
        ),
        Said::Dropped {
            channel,
            message_id,
            seq,
            dropped,
            reason,
        } => (
            "brenn_delivery_dropped",
            Inner::Dropped {
                channel,
                message_id,
                seq: *seq,
                dropped: *dropped,
                reason: match reason {
                    DropReason::NotText => "not_text",
                    DropReason::UnexpectedChannel => "unexpected_channel",
                    DropReason::Replayed => "replayed",
                    DropReason::HoldNotOpen => "hold_not_open",
                },
            },
        ),
        Said::Sent { route, turn } => ("brenn_utterance_sent", Inner::Sent { route, turn }),
        Said::SendFailed {
            route,
            channel,
            turn,
            failure,
        } => (
            "brenn_utterance_publish_failed",
            Inner::SendFailed {
                route,
                channel,
                turn,
                may_have_landed: failure.may_have_landed(),
                detail: failure.to_string(),
            },
        ),
        Said::NoticeFailed {
            route,
            channel,
            notice,
            failure,
        } => (
            match notice {
                Notice::Wake => "brenn_wake_publish_failed",
                Notice::Interruption => "brenn_interruption_publish_failed",
            },
            Inner::Failed {
                route,
                channel,
                detail: failure.to_string(),
            },
        ),
        Said::CommandFailed {
            word,
            channel,
            failure,
        } => (
            "brenn_command_publish_failed",
            Inner::CommandFailed {
                word,
                channel,
                may_have_landed: failure.may_have_landed(),
                detail: failure.to_string(),
            },
        ),
        Said::ContractPublished { route, channel } => (
            "brenn_contract_published",
            Inner::Published { route, channel },
        ),
        Said::ContractRefused {
            route,
            channel,
            failure,
        } => (
            "brenn_contract_publish_failed",
            Inner::Failed {
                route,
                channel,
                detail: failure.to_string(),
            },
        ),
    };
    (event, Fields(inner))
}

/// Write `said`'s line on `lines`.
pub fn emit<W: Write>(lines: &mut Lines<W>, said: &Said) {
    let (event, fields) = line(said);
    lines.emit(event, &fields);
}

fn mark_fields(mark: &Mark) -> MarkFields<'_> {
    match mark {
        Mark::Reply { to } => MarkFields::Reply { to: to.as_ref() },
        Mark::Continued => MarkFields::Continued,
        Mark::Listen => MarkFields::Listen,
        Mark::Cue(cue) => MarkFields::Cue {
            kind: match cue.kind {
                CueKind::Pose => "pose",
                CueKind::Motion => "motion",
            },
            name: &cue.name,
            speed: cue.speed,
        },
        Mark::Volume(volume) => MarkFields::Volume(VolumeMarkFields::of(volume)),
        Mark::Barge(barge) => MarkFields::Barge {
            speech: barge.speech.name(),
        },
        Mark::Unknown { raw } => MarkFields::Unknown { raw },
    }
}
