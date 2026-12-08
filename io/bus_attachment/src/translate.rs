//! The one translation between brenn's blocking client and `//sansio/bus`.
//!
//! Every `match` on a type of the client's names each variant and has no
//! wildcard arm, so a variant the client adds fails this library's build.

use brenn_attach_blocking::{
    AttachmentFacts, CallError, PublishOutcome, RecvError, ResumePolicy, Status as UpStatus,
    SubscribeAnswer, describe_detach, handle::AttachError,
};
use brenn_attach_proto::{AlertSeverity, GapInfo, GapReason, Urgency as UpUrgency};
use bus::{
    AlertFailure, Body, CallFailure, Delivery, DialFailure, End, Event, Facts, Gap, RecvFailure,
    Refusal, Resume, Severity, Status, Subscribed, Urgency,
};

use crate::AttachFailure;

#[cfg(test)]
mod tests;

pub(crate) fn urgency(urgency: Urgency) -> UpUrgency {
    match urgency {
        Urgency::VeryLow => UpUrgency::VeryLow,
        Urgency::Low => UpUrgency::Low,
        Urgency::Normal => UpUrgency::Normal,
        Urgency::High => UpUrgency::High,
    }
}

pub(crate) fn resume(resume: Resume) -> ResumePolicy {
    match resume {
        Resume::Resume => ResumePolicy::Resume,
        Resume::Cursorless => ResumePolicy::Cursorless,
    }
}

pub(crate) fn facts(facts: &AttachmentFacts) -> Facts {
    Facts {
        session: facts.session_id.clone(),
        protocol: facts.version,
        max_body_bytes: facts.max_body_bytes,
        alert_granted: facts.alert_granted,
    }
}

fn gap(gap: &Option<GapInfo>) -> Option<Gap> {
    gap.as_ref().map(|info| match info.reason {
        GapReason::EpochChanged => Gap::EpochChanged,
        GapReason::BeyondRetained => Gap::BeyondRetained,
    })
}

pub(crate) fn subscribe_answer(answer: &SubscribeAnswer) -> Subscribed {
    match answer {
        SubscribeAnswer::Subscribed {
            replay_count,
            gap: info,
        } => Subscribed::Open {
            replay_count: *replay_count,
            gap: gap(info),
        },
        SubscribeAnswer::Unavailable => Subscribed::Unavailable,
    }
}

pub(crate) fn dial_failure(failure: &brenn_attach_blocking::DialFailure) -> DialFailure {
    use brenn_attach_blocking::DialFailure as Up;
    match failure {
        Up::Io { detail } => DialFailure::Io {
            detail: detail.clone(),
        },
        Up::Tls { detail } => DialFailure::Tls {
            detail: detail.clone(),
        },
        Up::UpgradeRejected { status } => DialFailure::UpgradeRejected { status: *status },
        Up::Handshake { detail } => DialFailure::Handshake {
            detail: detail.clone(),
        },
        Up::TimedOut => DialFailure::TimedOut,
    }
}

pub(crate) fn end(cause: &brenn_attach_blocking::EndCause) -> End {
    use brenn_attach_blocking::EndCause as Up;
    match cause {
        Up::Closed => End::Closed,
        Up::CredentialRejected { status } => End::CredentialRejected { status: *status },
        Up::Futile { attachments } => End::Futile {
            attachments: *attachments,
        },
        Up::Incompatible { ours, theirs } => End::Incompatible {
            detail: format!(
                "this client speaks {}..={}, the server {}..={}",
                ours.min, ours.max, theirs.min, theirs.max
            ),
        },
        Up::Fatal { detail } => End::Protocol {
            detail: detail.clone(),
        },
        Up::Panicked { message } => End::Fault {
            detail: format!("the supervisor panicked: {message}"),
        },
    }
}

/// An answer the client should never give to the calls this library makes
/// (text publishes naming no blob, subscribes, unsubscribes), reported as
/// what it is.
fn fault(variant: &str, error: &CallError) -> CallFailure {
    CallFailure::Fault {
        detail: format!("the client answered {variant}: {error}"),
    }
}

pub(crate) fn call_error(error: &CallError) -> CallFailure {
    match error {
        CallError::NotAttached => CallFailure::NotAttached,
        CallError::ConnectionLost { reason } => CallFailure::Lost {
            detail: describe_detach(reason),
        },
        CallError::Timeout => CallFailure::TimedOut,
        CallError::Interrupted => CallFailure::Interrupted,
        CallError::Ended(cause) => CallFailure::Ended(end(cause)),
        CallError::AlreadySubscribed => CallFailure::Misuse {
            detail: "the channel is already held, or its subscribe is unanswered".to_string(),
        },
        CallError::NotSubscribed => CallFailure::Misuse {
            detail: "the channel is not held".to_string(),
        },
        CallError::LocalChannel => CallFailure::Misuse {
            detail: "a local: channel never crosses an attachment".to_string(),
        },
        CallError::NoDepth => CallFailure::Misuse {
            detail: "a hold with both depths zero asks for nothing".to_string(),
        },
        CallError::NoBlobDoor => fault("NoBlobDoor", error),
        CallError::UploadNotGranted => fault("UploadNotGranted", error),
        CallError::AlertNotGranted => fault("AlertNotGranted", error),
        CallError::ForeignBlob => fault("ForeignBlob", error),
        CallError::BlobGone => fault("BlobGone", error),
        CallError::ContentType(_) => fault("ContentType", error),
        CallError::UploadRefused(_) => fault("UploadRefused", error),
        CallError::OpenRefused(_) => fault("OpenRefused", error),
        CallError::ReadRefused(_) => fault("ReadRefused", error),
        CallError::File { .. } => fault("File", error),
        CallError::Fault { .. } => fault("Fault", error),
    }
}

pub(crate) fn severity(severity: Severity) -> AlertSeverity {
    match severity {
        Severity::Info => AlertSeverity::Info,
        Severity::Warning => AlertSeverity::Warning,
        Severity::Critical => AlertSeverity::Critical,
    }
}

/// An answer the client should never give to an alert, which the supervisor
/// answers at once with `Ok`, `NotAttached` or `AlertNotGranted`, reported as
/// what it is.
fn alert_fault(variant: &str, error: &CallError) -> AlertFailure {
    AlertFailure::Fault {
        detail: format!("the client answered {variant}: {error}"),
    }
}

pub(crate) fn alert_error(error: &CallError) -> AlertFailure {
    match error {
        CallError::NotAttached => AlertFailure::NotAttached,
        CallError::AlertNotGranted => AlertFailure::NotGranted,
        CallError::Timeout => AlertFailure::TimedOut,
        CallError::Interrupted => AlertFailure::Interrupted,
        CallError::Ended(cause) => AlertFailure::Ended(end(cause)),
        CallError::ConnectionLost { .. } => alert_fault("ConnectionLost", error),
        CallError::AlreadySubscribed => alert_fault("AlreadySubscribed", error),
        CallError::NotSubscribed => alert_fault("NotSubscribed", error),
        CallError::LocalChannel => alert_fault("LocalChannel", error),
        CallError::NoDepth => alert_fault("NoDepth", error),
        CallError::NoBlobDoor => alert_fault("NoBlobDoor", error),
        CallError::UploadNotGranted => alert_fault("UploadNotGranted", error),
        CallError::ForeignBlob => alert_fault("ForeignBlob", error),
        CallError::BlobGone => alert_fault("BlobGone", error),
        CallError::ContentType(_) => alert_fault("ContentType", error),
        CallError::UploadRefused(_) => alert_fault("UploadRefused", error),
        CallError::OpenRefused(_) => alert_fault("OpenRefused", error),
        CallError::ReadRefused(_) => alert_fault("ReadRefused", error),
        CallError::File { .. } => alert_fault("File", error),
        CallError::Fault { .. } => alert_fault("Fault", error),
    }
}

pub(crate) fn publish_outcome(outcome: PublishOutcome) -> Result<(), CallFailure> {
    match outcome {
        PublishOutcome::Ok => Ok(()),
        PublishOutcome::Failed => Err(CallFailure::Refused(Refusal::Failed)),
        PublishOutcome::RateLimited => Err(CallFailure::Refused(Refusal::RateLimited)),
        PublishOutcome::BodyTooLarge { len, max } => {
            Err(CallFailure::Refused(Refusal::BodyTooLarge { len, max }))
        }
        PublishOutcome::TextOnlyChannel => Err(CallFailure::Refused(Refusal::TextOnlyChannel)),
        PublishOutcome::AttachmentNotHeld => Err(CallFailure::Fault {
            detail: "the server answered AttachmentNotHeld to a publish that names no blob"
                .to_string(),
        }),
    }
}

pub(crate) fn recv_error(error: &RecvError) -> RecvFailure {
    match error {
        RecvError::Ended(cause) => RecvFailure::Ended(end(cause)),
        RecvError::Interrupted => RecvFailure::Interrupted,
    }
}

pub(crate) fn attach_error(error: &AttachError) -> AttachFailure {
    match error {
        AttachError::Invalid { detail } => AttachFailure::Invalid {
            detail: detail.clone(),
        },
        AttachError::Timeout { last_failure } => AttachFailure::TimedOut {
            last_dial: last_failure.as_ref().map(dial_failure),
        },
        AttachError::Ended(cause) => AttachFailure::Ended(end(cause)),
        AttachError::Interrupted => AttachFailure::Interrupted,
    }
}

pub(crate) fn status(status: &UpStatus) -> Status {
    match status {
        UpStatus::Attached(up) => Status::Attached(facts(up)),
        UpStatus::Detached {
            reason,
            last_dial_failure,
        } => Status::Detached {
            detail: describe_detach(reason),
            last_dial: last_dial_failure.as_ref().map(dial_failure),
        },
        UpStatus::Ended(cause) => Status::Ended(end(cause)),
    }
}

/// `received_unix_ms` is the host's wall clock when the client's event was
/// taken, in milliseconds since the Unix epoch.
pub(crate) fn delivery(
    delivery: &brenn_attach_blocking::Delivery,
    received_unix_ms: i64,
) -> Delivery {
    let envelope = &delivery.envelope;
    let body = match envelope.body.as_text() {
        Some(text) => Body::Text(text.to_string()),
        None => Body::Other {
            content_type: envelope.body.content_type().map(str::to_string),
            bytes: envelope.body.as_bytes().to_vec(),
        },
    };
    Delivery {
        channel: delivery.channel.clone(),
        body,
        message_id: envelope.message_id.hyphenated().to_string(),
        sender: envelope.sender.clone(),
        published_unix_ms: envelope.publish_ts.timestamp_millis(),
        released_unix_ms: envelope.deferred_until.map(|at| at.timestamp_millis()),
        received_unix_ms,
        seq: delivery.seq,
        dropped: delivery.dropped,
    }
}

/// `received_unix_ms` is the host's wall clock when the client's event was
/// taken, carried on a delivery and on nothing else.
pub(crate) fn event(event: brenn_attach_blocking::Event, received_unix_ms: i64) -> Event {
    use brenn_attach_blocking::Event as Up;
    match event {
        Up::Delivery(up) => Event::Delivery(delivery(&up, received_unix_ms)),
        Up::Resubscribed {
            channel,
            replay_count,
            gap: info,
        } => Event::Resubscribed {
            channel,
            replay_count,
            gap: gap(&info),
        },
        Up::SubscriptionDropped { channel } => Event::SubscriptionDropped { channel },
        Up::Attached(up) => Event::Attached(facts(&up)),
        Up::Detached {
            reason,
            last_dial_failure: _,
        } => Event::Detached {
            detail: describe_detach(&reason),
        },
    }
}
