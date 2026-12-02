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
//! - `brenn_subscribed`: a route's replies channel is listening;
//!   `replay_count`, and `gap` as `null`, `epoch_changed` or
//!   `beyond_retained`.
//! - `brenn_channel_unavailable`: a route's replies channel is not held.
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
//! - `brenn_delivery_dropped`: a delivery handed to nobody; its `channel`,
//!   `message_id`, `seq`, `dropped`, and `reason` as `not_text` or
//!   `unexpected_channel`.
//! - `brenn_utterance_sent`: an utterance publish was accepted.
//! - `brenn_utterance_publish_failed`: an utterance publish failed; `detail`
//!   and `may_have_landed`.
//! - `brenn_wake_publish_failed`, `brenn_interruption_publish_failed`: a
//!   notice's publish failed; `channel` and `detail`.
//! - `brenn_contract_published`, `brenn_contract_publish_failed`: the
//!   contract document's publish was accepted, or failed with `detail`.
//!
//! Every line that concerns a route names it, and every line that concerns a
//! channel names the channel. A `detail` is the failure's own text. No line
//! carries a credential.
//!
//! Clocks: `retry_in_ms` is a delay on the link's monotonic clock from the
//! moment the link said it. `ts_ms` is the envelope's, the writer's wall
//! clock. No line carries a frame index or a reading of a frame clock.

use std::io::Write;

use brain_codec::{Answers, CueKind, Mark, TurnRef};
use brain_link::{DropReason, Notice, Said};
use bus::{End, Gap};
use event_lines::Lines;
use serde::Serialize;

#[cfg(test)]
mod tests;

/// The fields of one line, to be serialised into the envelope.
#[derive(Debug, Serialize)]
#[serde(transparent)]
pub struct Fields<'a>(Inner<'a>);

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum Inner<'a> {
    Attached {
        session: &'a str,
        protocol: u32,
        max_body_bytes: u64,
        alert_granted: bool,
    },
    Detail {
        detail: &'a str,
    },
    Ended(EndFields<'a>),
    Subscribed {
        route: &'a str,
        channel: &'a str,
        replay_count: u32,
        gap: Option<&'static str>,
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
        speech: &'a str,
        answers: Option<&'a TurnRef>,
        marks: Vec<MarkLine<'a>>,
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
    Published {
        route: &'a str,
        channel: &'a str,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "cause", rename_all = "snake_case")]
enum EndFields<'a> {
    Closed,
    CredentialRejected { status: u16 },
    Incompatible { detail: &'a str },
    Futile { attachments: u32 },
    Protocol { detail: &'a str },
    Fault { detail: &'a str },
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
    Volume {
        db: Option<f32>,
        hold_db: Option<f32>,
        auto: Option<bool>,
        k_ambient: Option<f32>,
        ambient_ref_dbfs: Option<f32>,
        auto_min_db: Option<f32>,
        auto_max_db: Option<f32>,
    },
    Unknown {
        raw: &'a str,
    },
}

/// The event name and the fields of `said`'s line.
pub fn line(said: &Said) -> (&'static str, Fields<'_>) {
    let (event, inner) = match said {
        Said::Attached(facts) => (
            "brenn_attached",
            Inner::Attached {
                session: &facts.session,
                protocol: facts.protocol,
                max_body_bytes: facts.max_body_bytes,
                alert_granted: facts.alert_granted,
            },
        ),
        Said::Detached { detail } => ("brenn_detached", Inner::Detail { detail }),
        Said::Ended(end) => ("brenn_ended", Inner::Ended(end_fields(end))),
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
                gap: gap.map(gap_reason),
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
                speech: &reply.speech,
                answers: match reply.answers() {
                    Answers::Named(turn) => Some(turn),
                    Answers::Unnamed => None,
                },
                marks: reply
                    .marks
                    .iter()
                    .map(|placed| MarkLine {
                        at: placed.at,
                        mark: mark_fields(&placed.mark),
                    })
                    .collect(),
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

fn end_fields(end: &End) -> EndFields<'_> {
    match end {
        End::Closed => EndFields::Closed,
        End::CredentialRejected { status } => EndFields::CredentialRejected { status: *status },
        End::Incompatible { detail } => EndFields::Incompatible { detail },
        End::Futile { attachments } => EndFields::Futile {
            attachments: *attachments,
        },
        End::Protocol { detail } => EndFields::Protocol { detail },
        End::Fault { detail } => EndFields::Fault { detail },
    }
}

fn gap_reason(gap: Gap) -> &'static str {
    match gap {
        Gap::EpochChanged => "epoch_changed",
        Gap::BeyondRetained => "beyond_retained",
    }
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
        Mark::Volume(volume) => MarkFields::Volume {
            db: volume.db,
            hold_db: volume.hold_db,
            auto: volume.auto,
            k_ambient: volume.k_ambient,
            ambient_ref_dbfs: volume.ambient_ref_dbfs,
            auto_min_db: volume.auto_min_db,
            auto_max_db: volume.auto_max_db,
        },
        Mark::Unknown { raw } => MarkFields::Unknown { raw },
    }
}
