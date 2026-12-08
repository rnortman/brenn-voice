//! The wire forms of what a `turn_input` and a request line carry: the bus's
//! values, the link's purposes, a transcriber's answer and a play's fate.
//! Each is written from the stage's own type and read back to it, and the
//! two directions are written side by side so that a field one gains is
//! missed by neither. An attachment's facts, its end and a subscription's
//! gap take `brain_lines`' forms, as the `brenn_*` lines state them.
//!
//! Every `Option` field is required on reading: a key that is absent is an
//! error, and `null` is `None`. A key that no form names is an error.

use std::time::Duration;

use brain_codec::TurnRef;
use brain_lines::{EndFields, FactsFields, GapFields};
use brain_link::Purpose;
use bus::{Body, CallFailure, Delivery, Event, Gap, Refusal, Resume, Subscribed, Urgency};
use serde::{Deserialize, Deserializer, Serialize};
use transcript::{Confidence, Failure, FailureKind, Transcript};
use turn_ledger::Voice;

/// Reads an `Option` whose key must be present.
pub(crate) fn required<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(d)
}

/// A turn's token, read back: `why` when it is not one.
pub(crate) fn turn_ref(token: String) -> Result<TurnRef, String> {
    TurnRef::new(&token).map_err(|_| format!("turn token {token:?}, which is not one"))
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum EventWire {
    Delivery {
        channel: String,
        body: BodyWire,
        message_id: String,
        sender: String,
        published_unix_ms: i64,
        #[serde(deserialize_with = "required")]
        released_unix_ms: Option<i64>,
        received_unix_ms: i64,
        seq: u64,
        dropped: u64,
    },
    Resubscribed {
        channel: String,
        replay_count: u32,
        #[serde(deserialize_with = "required")]
        gap: Option<GapFields>,
    },
    SubscriptionDropped {
        channel: String,
    },
    Attached(FactsFields),
    Detached {
        detail: String,
    },
}

impl From<&Event> for EventWire {
    fn from(event: &Event) -> Self {
        match event.clone() {
            Event::Delivery(Delivery {
                channel,
                body,
                message_id,
                sender,
                published_unix_ms,
                released_unix_ms,
                received_unix_ms,
                seq,
                dropped,
            }) => Self::Delivery {
                channel,
                body: match body {
                    Body::Text(text) => BodyWire::Text { text },
                    Body::Other {
                        content_type,
                        bytes,
                    } => BodyWire::Other {
                        content_type,
                        bytes,
                    },
                },
                message_id,
                sender,
                published_unix_ms,
                released_unix_ms,
                received_unix_ms,
                seq,
                dropped,
            },
            Event::Resubscribed {
                channel,
                replay_count,
                gap,
            } => Self::Resubscribed {
                channel,
                replay_count,
                gap: gap.map(GapFields::from),
            },
            Event::SubscriptionDropped { channel } => Self::SubscriptionDropped { channel },
            Event::Attached(facts) => Self::Attached((&facts).into()),
            Event::Detached { detail } => Self::Detached { detail },
        }
    }
}

impl From<EventWire> for Event {
    fn from(wire: EventWire) -> Self {
        match wire {
            EventWire::Delivery {
                channel,
                body,
                message_id,
                sender,
                published_unix_ms,
                released_unix_ms,
                received_unix_ms,
                seq,
                dropped,
            } => Event::Delivery(Delivery {
                channel,
                body: match body {
                    BodyWire::Text { text } => Body::Text(text),
                    BodyWire::Other {
                        content_type,
                        bytes,
                    } => Body::Other {
                        content_type,
                        bytes,
                    },
                },
                message_id,
                sender,
                published_unix_ms,
                released_unix_ms,
                received_unix_ms,
                seq,
                dropped,
            }),
            EventWire::Resubscribed {
                channel,
                replay_count,
                gap,
            } => Event::Resubscribed {
                channel,
                replay_count,
                gap: gap.map(Gap::from),
            },
            EventWire::SubscriptionDropped { channel } => Event::SubscriptionDropped { channel },
            EventWire::Attached(facts) => Event::Attached(facts.into()),
            EventWire::Detached { detail } => Event::Detached { detail },
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum BodyWire {
    Text {
        text: String,
    },
    Other {
        #[serde(deserialize_with = "required")]
        content_type: Option<String>,
        bytes: Vec<u8>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "failure", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum CallFailureWire {
    NotAttached,
    Refused { refusal: RefusalWire },
    Misuse { detail: String },
    Lost { detail: String },
    TimedOut,
    Interrupted,
    Ended { end: EndFields },
    Fault { detail: String },
}

impl From<&CallFailure> for CallFailureWire {
    fn from(failure: &CallFailure) -> Self {
        match failure.clone() {
            CallFailure::NotAttached => Self::NotAttached,
            CallFailure::Refused(refusal) => Self::Refused {
                refusal: refusal.into(),
            },
            CallFailure::Misuse { detail } => Self::Misuse { detail },
            CallFailure::Lost { detail } => Self::Lost { detail },
            CallFailure::TimedOut => Self::TimedOut,
            CallFailure::Interrupted => Self::Interrupted,
            CallFailure::Ended(end) => Self::Ended {
                end: EndFields::from(&end),
            },
            CallFailure::Fault { detail } => Self::Fault { detail },
        }
    }
}

impl From<CallFailureWire> for CallFailure {
    fn from(wire: CallFailureWire) -> Self {
        match wire {
            CallFailureWire::NotAttached => CallFailure::NotAttached,
            CallFailureWire::Refused { refusal } => CallFailure::Refused(refusal.into()),
            CallFailureWire::Misuse { detail } => CallFailure::Misuse { detail },
            CallFailureWire::Lost { detail } => CallFailure::Lost { detail },
            CallFailureWire::TimedOut => CallFailure::TimedOut,
            CallFailureWire::Interrupted => CallFailure::Interrupted,
            CallFailureWire::Ended { end } => CallFailure::Ended(end.into()),
            CallFailureWire::Fault { detail } => CallFailure::Fault { detail },
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum RefusalWire {
    RateLimited,
    BodyTooLarge { len: u64, max: u64 },
    Failed,
    TextOnlyChannel,
}

impl From<Refusal> for RefusalWire {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::RateLimited => Self::RateLimited,
            Refusal::BodyTooLarge { len, max } => Self::BodyTooLarge { len, max },
            Refusal::Failed => Self::Failed,
            Refusal::TextOnlyChannel => Self::TextOnlyChannel,
        }
    }
}

impl From<RefusalWire> for Refusal {
    fn from(wire: RefusalWire) -> Self {
        match wire {
            RefusalWire::RateLimited => Refusal::RateLimited,
            RefusalWire::BodyTooLarge { len, max } => Refusal::BodyTooLarge { len, max },
            RefusalWire::Failed => Refusal::Failed,
            RefusalWire::TextOnlyChannel => Refusal::TextOnlyChannel,
        }
    }
}

/// A subscribe's answer: the server's settling, or the call's failure.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum SubscribedWire {
    Open {
        replay_count: u32,
        #[serde(deserialize_with = "required")]
        gap: Option<GapFields>,
    },
    Unavailable,
    Failed {
        failure: CallFailureWire,
    },
}

impl From<&Result<Subscribed, CallFailure>> for SubscribedWire {
    fn from(answer: &Result<Subscribed, CallFailure>) -> Self {
        match answer {
            Ok(Subscribed::Open { replay_count, gap }) => Self::Open {
                replay_count: *replay_count,
                gap: gap.map(GapFields::from),
            },
            Ok(Subscribed::Unavailable) => Self::Unavailable,
            Err(failure) => Self::Failed {
                failure: failure.into(),
            },
        }
    }
}

impl From<SubscribedWire> for Result<Subscribed, CallFailure> {
    fn from(wire: SubscribedWire) -> Self {
        match wire {
            SubscribedWire::Open { replay_count, gap } => Ok(Subscribed::Open {
                replay_count,
                gap: gap.map(Gap::from),
            }),
            SubscribedWire::Unavailable => Ok(Subscribed::Unavailable),
            SubscribedWire::Failed { failure } => Err(failure.into()),
        }
    }
}

/// A publish's outcome: accepted, or the call's failure.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum OutcomeWire {
    Accepted,
    Failed { failure: CallFailureWire },
}

impl From<&Result<(), CallFailure>> for OutcomeWire {
    fn from(outcome: &Result<(), CallFailure>) -> Self {
        match outcome {
            Ok(()) => Self::Accepted,
            Err(failure) => Self::Failed {
                failure: failure.into(),
            },
        }
    }
}

impl From<OutcomeWire> for Result<(), CallFailure> {
    fn from(wire: OutcomeWire) -> Self {
        match wire {
            OutcomeWire::Accepted => Ok(()),
            OutcomeWire::Failed { failure } => Err(failure.into()),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "purpose", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum PurposeWire {
    Utterance { route: String, turn: String },
    Interruption { route: String },
    Wake { route: String },
    Contract { route: String },
    Restarted { route: String },
    Dropped { route: String },
    Missed { route: String },
    Command { word: String },
}

impl From<&Purpose> for PurposeWire {
    fn from(purpose: &Purpose) -> Self {
        match purpose.clone() {
            Purpose::Utterance { route, turn } => Self::Utterance {
                route,
                turn: turn.as_str().to_owned(),
            },
            Purpose::Interruption { route } => Self::Interruption { route },
            Purpose::Wake { route } => Self::Wake { route },
            Purpose::Contract { route } => Self::Contract { route },
            Purpose::Restarted { route } => Self::Restarted { route },
            Purpose::Dropped { route } => Self::Dropped { route },
            Purpose::Missed { route } => Self::Missed { route },
            Purpose::Command { word } => Self::Command { word },
        }
    }
}

impl TryFrom<PurposeWire> for Purpose {
    type Error = String;

    fn try_from(wire: PurposeWire) -> Result<Self, String> {
        Ok(match wire {
            PurposeWire::Utterance { route, turn } => Purpose::Utterance {
                route,
                turn: turn_ref(turn)?,
            },
            PurposeWire::Interruption { route } => Purpose::Interruption { route },
            PurposeWire::Wake { route } => Purpose::Wake { route },
            PurposeWire::Contract { route } => Purpose::Contract { route },
            PurposeWire::Restarted { route } => Purpose::Restarted { route },
            PurposeWire::Dropped { route } => Purpose::Dropped { route },
            PurposeWire::Missed { route } => Purpose::Missed { route },
            PurposeWire::Command { word } => Purpose::Command { word },
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum VoiceWire {
    Started { said: u32, length_us: u64 },
    Played,
    Cut,
    Lost,
}

impl From<Voice> for VoiceWire {
    fn from(voice: Voice) -> Self {
        match voice {
            Voice::Started { said, length } => Self::Started {
                said,
                length_us: u64::try_from(length.as_micros()).unwrap_or(u64::MAX),
            },
            Voice::Played => Self::Played,
            Voice::Cut => Self::Cut,
            Voice::Lost => Self::Lost,
        }
    }
}

impl From<VoiceWire> for Voice {
    fn from(wire: VoiceWire) -> Self {
        match wire {
            VoiceWire::Started { said, length_us } => Voice::Started {
                said,
                length: Duration::from_micros(length_us),
            },
            VoiceWire::Played => Voice::Played,
            VoiceWire::Cut => Voice::Cut,
            VoiceWire::Lost => Voice::Lost,
        }
    }
}

/// A transcriber's answer: what it heard, or its failure.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum HeardWire {
    Heard {
        text: String,
        #[serde(deserialize_with = "required")]
        confidence: Option<ConfidenceWire>,
    },
    Failed {
        failure_kind: FailureKindWire,
        detail: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfidenceWire {
    avg_logprob: f32,
    no_speech_prob: f32,
    compression_ratio: f32,
    segments: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FailureKindWire {
    Unreachable,
    TimedOut,
    Refused,
    Unreadable,
}

impl From<&Result<Transcript, Failure>> for HeardWire {
    fn from(heard: &Result<Transcript, Failure>) -> Self {
        match heard {
            Ok(Transcript { text, confidence }) => Self::Heard {
                text: text.clone(),
                confidence: confidence.map(|c| ConfidenceWire {
                    avg_logprob: c.avg_logprob(),
                    no_speech_prob: c.no_speech_prob(),
                    compression_ratio: c.compression_ratio(),
                    segments: c.segments(),
                }),
            },
            Err(Failure { kind, detail }) => Self::Failed {
                failure_kind: match kind {
                    FailureKind::Unreachable => FailureKindWire::Unreachable,
                    FailureKind::TimedOut => FailureKindWire::TimedOut,
                    FailureKind::Refused => FailureKindWire::Refused,
                    FailureKind::Unreadable => FailureKindWire::Unreadable,
                },
                detail: detail.clone(),
            },
        }
    }
}

impl TryFrom<HeardWire> for Result<Transcript, Failure> {
    type Error = String;

    fn try_from(wire: HeardWire) -> Result<Self, String> {
        Ok(match wire {
            HeardWire::Heard { text, confidence } => Ok(Transcript {
                text,
                confidence: match confidence {
                    None => None,
                    Some(ConfidenceWire {
                        avg_logprob,
                        no_speech_prob,
                        compression_ratio,
                        segments,
                    }) => Some(
                        Confidence::new(avg_logprob, no_speech_prob, compression_ratio, segments)
                            .ok_or_else(|| {
                            format!(
                                "a confidence of {segments} segments that is not one: \
                                     {avg_logprob}, {no_speech_prob}, {compression_ratio}"
                            )
                        })?,
                    ),
                },
            }),
            HeardWire::Failed {
                failure_kind,
                detail,
            } => Err(Failure {
                kind: match failure_kind {
                    FailureKindWire::Unreachable => FailureKind::Unreachable,
                    FailureKindWire::TimedOut => FailureKind::TimedOut,
                    FailureKindWire::Refused => FailureKind::Refused,
                    FailureKindWire::Unreadable => FailureKind::Unreadable,
                },
                detail,
            }),
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ResumeWire {
    Resume,
    Cursorless,
}

impl From<Resume> for ResumeWire {
    fn from(resume: Resume) -> Self {
        match resume {
            Resume::Resume => Self::Resume,
            Resume::Cursorless => Self::Cursorless,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UrgencyWire {
    VeryLow,
    Low,
    Normal,
    High,
}

impl From<Urgency> for UrgencyWire {
    fn from(urgency: Urgency) -> Self {
        match urgency {
            Urgency::VeryLow => Self::VeryLow,
            Urgency::Low => Self::Low,
            Urgency::Normal => Self::Normal,
            Urgency::High => Self::High,
        }
    }
}
