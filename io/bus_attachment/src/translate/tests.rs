use std::path::PathBuf;

use brenn_attach_blocking::{
    AttachmentFacts, BodyError, CallError, EndCause, FileError, OpenRefusal, PublishOutcome,
    ReadRefusal, RecvError, Status as UpStatus, SubscribeAnswer, UploadRefusal,
    handle::AttachError,
};
use brenn_attach_client::conn::DetachReason;
use brenn_attach_proto::{GapInfo, GapReason, MessageBody, VersionRange};
use brenn_envelope::testutils::{fixture_envelope, message_id};

use super::*;

fn up_facts() -> AttachmentFacts {
    AttachmentFacts {
        version: 6,
        participant_id: "remote:voice".to_string(),
        session_id: "session-1".to_string(),
        heartbeat_secs: 30,
        max_body_bytes: 65536,
        max_frame_bytes: 131072,
        alert_granted: true,
        blobs: None,
    }
}

fn our_facts() -> Facts {
    Facts {
        session: "session-1".to_string(),
        protocol: 6,
        max_body_bytes: 65536,
        alert_granted: true,
    }
}

fn closed_1011() -> DetachReason {
    DetachReason::TransportClosed {
        code: Some(1011),
        reason: "bad frame".to_string(),
    }
}

fn up_dial_failures() -> Vec<(brenn_attach_blocking::DialFailure, DialFailure)> {
    use brenn_attach_blocking::DialFailure as Up;
    vec![
        (
            Up::Io {
                detail: "refused".to_string(),
            },
            DialFailure::Io {
                detail: "refused".to_string(),
            },
        ),
        (
            Up::Tls {
                detail: "untrusted".to_string(),
            },
            DialFailure::Tls {
                detail: "untrusted".to_string(),
            },
        ),
        (
            Up::UpgradeRejected { status: 404 },
            DialFailure::UpgradeRejected { status: 404 },
        ),
        (
            Up::Handshake {
                detail: "no upgrade".to_string(),
            },
            DialFailure::Handshake {
                detail: "no upgrade".to_string(),
            },
        ),
        (Up::TimedOut, DialFailure::TimedOut),
    ]
}

fn up_ends() -> Vec<(EndCause, End)> {
    vec![
        (EndCause::Closed, End::Closed),
        (
            EndCause::CredentialRejected { status: 401 },
            End::CredentialRejected { status: 401 },
        ),
        (
            EndCause::Futile { attachments: 3 },
            End::Futile { attachments: 3 },
        ),
        (
            EndCause::Incompatible {
                ours: VersionRange::exactly(6),
                theirs: VersionRange { min: 3, max: 4 },
            },
            End::Incompatible {
                detail: "this client speaks 6..=6, the server 3..=4".to_string(),
            },
        ),
        (
            EndCause::Fatal {
                detail: "unknown frame".to_string(),
            },
            End::Protocol {
                detail: "unknown frame".to_string(),
            },
        ),
        (
            EndCause::Panicked {
                message: "boom".to_string(),
            },
            End::Fault {
                detail: "the supervisor panicked: boom".to_string(),
            },
        ),
    ]
}

#[test]
fn every_dial_failure_translates_variant_for_variant() {
    for (up, ours) in up_dial_failures() {
        assert_eq!(dial_failure(&up), ours, "{up:?}");
    }
}

#[test]
fn every_end_cause_translates_to_its_end() {
    for (up, ours) in up_ends() {
        assert_eq!(end(&up), ours, "{up:?}");
    }
}

#[test]
fn every_call_error_translates_to_its_failure() {
    assert_eq!(
        call_error(&CallError::NotAttached),
        CallFailure::NotAttached
    );
    assert_eq!(
        call_error(&CallError::ConnectionLost {
            reason: closed_1011()
        }),
        CallFailure::Lost {
            detail: "closed with code 1011: bad frame".to_string()
        }
    );
    assert_eq!(
        call_error(&CallError::ConnectionLost {
            reason: DetachReason::LivenessTimeout
        }),
        CallFailure::Lost {
            detail: "no frame from the server within the liveness window".to_string()
        }
    );
    assert_eq!(call_error(&CallError::Timeout), CallFailure::TimedOut);
    assert_eq!(
        call_error(&CallError::Interrupted),
        CallFailure::Interrupted
    );
    for (up, ours) in up_ends() {
        assert_eq!(
            call_error(&CallError::Ended(up)),
            CallFailure::Ended(ours.clone())
        );
    }
    for (up, needle) in [
        (CallError::AlreadySubscribed, "already held"),
        (CallError::NotSubscribed, "not held"),
        (CallError::LocalChannel, "local:"),
        (CallError::NoDepth, "both depths zero"),
    ] {
        match call_error(&up) {
            CallFailure::Misuse { detail } => assert!(detail.contains(needle), "{detail}"),
            other => panic!("{up:?} became {other:?}, not Misuse"),
        }
    }
    for (up, name) in [
        (CallError::NoBlobDoor, "NoBlobDoor"),
        (CallError::UploadNotGranted, "UploadNotGranted"),
        (CallError::AlertNotGranted, "AlertNotGranted"),
        (CallError::ForeignBlob, "ForeignBlob"),
        (CallError::BlobGone, "BlobGone"),
        (
            CallError::ContentType(BodyError::NotUtf8 { content_type: None }),
            "ContentType",
        ),
        (
            CallError::UploadRefused(UploadRefusal::HandleLimit),
            "UploadRefused",
        ),
        (
            CallError::OpenRefused(OpenRefusal::NotRetained),
            "OpenRefused",
        ),
        (CallError::ReadRefused(ReadRefusal::Closed), "ReadRefused"),
        (
            CallError::File {
                path: PathBuf::from("blob.bin"),
                error: FileError {
                    kind: std::io::ErrorKind::NotFound,
                    os_error: Some(2),
                    detail: "not found".to_string(),
                },
            },
            "File",
        ),
        (
            CallError::Fault {
                detail: "contract broken".to_string(),
            },
            "Fault",
        ),
    ] {
        match call_error(&up) {
            CallFailure::Fault { detail } => {
                assert!(detail.contains(name), "{detail} names {name}");
            }
            other => panic!("{up:?} became {other:?}, not Fault"),
        }
    }
}

#[test]
fn every_severity_translates_to_its_own() {
    for (ours, up) in [
        (Severity::Info, AlertSeverity::Info),
        (Severity::Warning, AlertSeverity::Warning),
        (Severity::Critical, AlertSeverity::Critical),
    ] {
        assert_eq!(severity(ours), up, "{ours:?}");
    }
}

#[test]
fn every_answer_to_an_alert_translates_to_its_failure() {
    assert_eq!(
        alert_error(&CallError::NotAttached),
        AlertFailure::NotAttached
    );
    assert_eq!(
        alert_error(&CallError::AlertNotGranted),
        AlertFailure::NotGranted
    );
    assert_eq!(alert_error(&CallError::Timeout), AlertFailure::TimedOut);
    assert_eq!(
        alert_error(&CallError::Interrupted),
        AlertFailure::Interrupted
    );
    for (up, ours) in up_ends() {
        assert_eq!(
            alert_error(&CallError::Ended(up)),
            AlertFailure::Ended(ours.clone())
        );
    }
    for (up, name) in [
        (
            CallError::ConnectionLost {
                reason: closed_1011(),
            },
            "ConnectionLost",
        ),
        (CallError::NoBlobDoor, "NoBlobDoor"),
        (
            CallError::Fault {
                detail: "contract broken".to_string(),
            },
            "Fault",
        ),
    ] {
        match alert_error(&up) {
            AlertFailure::Fault { detail } => {
                assert!(detail.contains(name), "{detail} names {name}");
            }
            other => panic!("{up:?} became {other:?}, not Fault"),
        }
    }
}

#[test]
fn every_publish_outcome_translates_to_its_answer() {
    assert_eq!(publish_outcome(PublishOutcome::Ok), Ok(()));
    for (up, refusal) in [
        (PublishOutcome::Failed, Refusal::Failed),
        (PublishOutcome::RateLimited, Refusal::RateLimited),
        (
            PublishOutcome::BodyTooLarge {
                len: 70000,
                max: 65536,
            },
            Refusal::BodyTooLarge {
                len: 70000,
                max: 65536,
            },
        ),
        (PublishOutcome::TextOnlyChannel, Refusal::TextOnlyChannel),
    ] {
        assert_eq!(publish_outcome(up), Err(CallFailure::Refused(refusal)));
    }
    match publish_outcome(PublishOutcome::AttachmentNotHeld) {
        Err(CallFailure::Fault { detail }) => assert!(detail.contains("AttachmentNotHeld")),
        other => panic!("AttachmentNotHeld became {other:?}"),
    }
}

#[test]
fn every_recv_error_translates() {
    for (up, ours) in up_ends() {
        assert_eq!(recv_error(&RecvError::Ended(up)), RecvFailure::Ended(ours));
    }
    assert_eq!(
        recv_error(&RecvError::Interrupted),
        RecvFailure::Interrupted
    );
}

#[test]
fn every_attach_error_translates() {
    assert_eq!(
        attach_error(&AttachError::Invalid {
            detail: "cleartext".to_string()
        }),
        AttachFailure::Invalid {
            detail: "cleartext".to_string()
        }
    );
    assert_eq!(
        attach_error(&AttachError::Timeout { last_failure: None }),
        AttachFailure::TimedOut { last_dial: None }
    );
    for (up, ours) in up_dial_failures() {
        assert_eq!(
            attach_error(&AttachError::Timeout {
                last_failure: Some(up)
            }),
            AttachFailure::TimedOut {
                last_dial: Some(ours)
            }
        );
    }
    for (up, ours) in up_ends() {
        assert_eq!(
            attach_error(&AttachError::Ended(up)),
            AttachFailure::Ended(ours)
        );
    }
    assert_eq!(
        attach_error(&AttachError::Interrupted),
        AttachFailure::Interrupted
    );
}

#[test]
fn every_status_translates() {
    assert_eq!(
        status(&UpStatus::Attached(up_facts())),
        Status::Attached(our_facts())
    );
    assert_eq!(
        status(&UpStatus::Detached {
            reason: closed_1011(),
            last_dial_failure: Some(brenn_attach_blocking::DialFailure::Io {
                detail: "refused".to_string()
            }),
        }),
        Status::Detached {
            detail: "closed with code 1011: bad frame".to_string(),
            last_dial: Some(DialFailure::Io {
                detail: "refused".to_string()
            }),
        }
    );
    assert_eq!(
        status(&UpStatus::Ended(EndCause::Closed)),
        Status::Ended(End::Closed)
    );
}

#[test]
fn subscribe_answers_and_gaps_translate() {
    assert_eq!(
        subscribe_answer(&SubscribeAnswer::Subscribed {
            replay_count: 2,
            gap: None
        }),
        Subscribed::Open {
            replay_count: 2,
            gap: None
        }
    );
    for (reason, ours) in [
        (GapReason::EpochChanged, Gap::EpochChanged),
        (GapReason::BeyondRetained, Gap::BeyondRetained),
    ] {
        assert_eq!(
            subscribe_answer(&SubscribeAnswer::Subscribed {
                replay_count: 0,
                gap: Some(GapInfo { reason })
            }),
            Subscribed::Open {
                replay_count: 0,
                gap: Some(ours)
            }
        );
    }
    assert_eq!(
        subscribe_answer(&SubscribeAnswer::Unavailable),
        Subscribed::Unavailable
    );
}

#[test]
fn events_translate_with_their_facts() {
    use brenn_attach_blocking::Event as Up;
    let channel = "brenn:voice.replies";
    let text = Up::Delivery(Box::new(brenn_attach_blocking::Delivery {
        channel: channel.to_string(),
        envelope: fixture_envelope(channel, "reply-1", MessageBody::text("hello")),
        seq: 5,
        dropped: 3,
    }));
    let Event::Delivery(delivery) = event(text, RECEIVED) else {
        panic!("a delivery stays a delivery");
    };
    let expected_ts = fixture_envelope(channel, "reply-1", MessageBody::text("hello"))
        .publish_ts
        .timestamp_millis();
    assert_eq!(
        delivery,
        Delivery {
            channel: channel.to_string(),
            body: Body::Text("hello".to_string()),
            message_id: message_id("reply-1").hyphenated().to_string(),
            sender: "fixture".to_string(),
            published_unix_ms: expected_ts,
            released_unix_ms: None,
            received_unix_ms: RECEIVED,
            seq: 5,
            dropped: 3,
        }
    );
    assert_eq!(delivery.message_id.len(), 36, "hyphenated");

    let binary = MessageBody::carrying(Some("application/octet-stream"), &[0, 1, 2]);
    let other = Up::Delivery(Box::new(brenn_attach_blocking::Delivery {
        channel: channel.to_string(),
        envelope: fixture_envelope(channel, "blob-1", binary),
        seq: 1,
        dropped: 0,
    }));
    let Event::Delivery(delivery) = event(other, RECEIVED) else {
        panic!("a delivery stays a delivery");
    };
    assert_eq!(
        delivery.body,
        Body::Other {
            content_type: Some("application/octet-stream".to_string()),
            bytes: vec![0, 1, 2],
        }
    );

    assert_eq!(
        event(
            Up::Resubscribed {
                channel: channel.to_string(),
                replay_count: 1,
                gap: Some(GapInfo {
                    reason: GapReason::BeyondRetained
                }),
            },
            RECEIVED
        ),
        Event::Resubscribed {
            channel: channel.to_string(),
            replay_count: 1,
            gap: Some(Gap::BeyondRetained),
        }
    );
    assert_eq!(
        event(
            Up::SubscriptionDropped {
                channel: channel.to_string()
            },
            RECEIVED
        ),
        Event::SubscriptionDropped {
            channel: channel.to_string()
        }
    );
    assert_eq!(
        event(Up::Attached(up_facts()), RECEIVED),
        Event::Attached(our_facts())
    );
    assert_eq!(
        event(
            Up::Detached {
                reason: closed_1011(),
                last_dial_failure: None,
            },
            RECEIVED
        ),
        Event::Detached {
            detail: "closed with code 1011: bad frame".to_string()
        }
    );
}

/// A host reading handed to the translation, distinct from the fixture's
/// publish stamp.
const RECEIVED: i64 = 1_767_225_700_123;

#[test]
fn a_parked_message_carries_its_release_and_one_never_parked_none() {
    let channel = "brenn:voice.announcements";
    let mut envelope = fixture_envelope(channel, "parked-1", MessageBody::text("later"));
    let published = envelope.publish_ts.timestamp_millis();
    envelope.deferred_until = Some(envelope.publish_ts + std::time::Duration::from_secs(3600));
    let parked = delivery(
        &brenn_attach_blocking::Delivery {
            channel: channel.to_string(),
            envelope,
            seq: 1,
            dropped: 0,
        },
        RECEIVED,
    );
    assert_eq!(parked.published_unix_ms, published);
    assert_eq!(parked.released_unix_ms, Some(published + 3_600_000));
    assert_eq!(parked.received_unix_ms, RECEIVED);

    let now = delivery(
        &brenn_attach_blocking::Delivery {
            channel: channel.to_string(),
            envelope: fixture_envelope(channel, "now-1", MessageBody::text("now")),
            seq: 2,
            dropped: 0,
        },
        RECEIVED,
    );
    assert_eq!(now.released_unix_ms, None);
}

#[test]
fn urgencies_and_resume_claims_translate() {
    use brenn_attach_blocking::ResumePolicy;
    use brenn_attach_proto::Urgency as Up;
    for (ours, up) in [
        (Urgency::VeryLow, Up::VeryLow),
        (Urgency::Low, Up::Low),
        (Urgency::Normal, Up::Normal),
        (Urgency::High, Up::High),
    ] {
        assert_eq!(urgency(ours), up);
    }
    assert_eq!(resume(Resume::Resume), ResumePolicy::Resume);
    assert_eq!(resume(Resume::Cursorless), ResumePolicy::Cursorless);
}
