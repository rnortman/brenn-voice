use std::time::Duration;

use brain_codec::{TurnRef, read_reply};
use brain_link::{DropReason, Notice, Said};
use bus::{CallFailure, End, Facts, Gap, Refusal};
use event_lines::Lines;
use serde_json::{Value, json};

use super::*;

const ROUTE: &str = "pod";
const REPLIES: &str = "brenn:pod.replies";
const UTTERANCES: &str = "brenn:pod.utterances";
const WAKE: &str = "brenn:pod.wake";
const HELP: &str = "brenn:pod.help";
const ID: &str = "00000000-0000-0000-0000-000000000001";

/// The event name and the fields of `said`'s line, as JSON.
fn rendered(said: &Said) -> (&'static str, Value) {
    let (event, fields) = line(said);
    (
        event,
        serde_json::to_value(&fields).expect("the fields serialise"),
    )
}

fn turn(token: &str) -> TurnRef {
    TurnRef::new(token).expect("a token")
}

#[test]
fn the_attached_line_carries_every_fact() {
    let said = Said::Attached(Facts {
        session: "s-1".to_owned(),
        protocol: 6,
        max_body_bytes: 65_536,
        alert_granted: true,
    });
    assert_eq!(
        rendered(&said),
        (
            "brenn_attached",
            json!({
                "session": "s-1",
                "protocol": 6,
                "max_body_bytes": 65_536,
                "alert_granted": true,
            })
        )
    );
}

#[test]
fn a_detach_is_reported_with_what_the_loss_said() {
    let said = Said::Detached {
        detail: "transport closed (1006)".to_owned(),
    };
    assert_eq!(
        rendered(&said),
        (
            "brenn_detached",
            json!({ "detail": "transport closed (1006)" })
        )
    );
}

#[test]
fn an_ended_line_names_its_cause() {
    let cases = [
        (End::Closed, json!({ "cause": "closed" })),
        (
            End::CredentialRejected { status: 401 },
            json!({ "cause": "credential_rejected", "status": 401 }),
        ),
        (
            End::Incompatible {
                detail: "ours 6..=6, theirs 4..=5".to_owned(),
            },
            json!({ "cause": "incompatible", "detail": "ours 6..=6, theirs 4..=5" }),
        ),
        (
            End::Futile { attachments: 3 },
            json!({ "cause": "futile", "attachments": 3 }),
        ),
        (
            End::Protocol {
                detail: "a frame out of order".to_owned(),
            },
            json!({ "cause": "protocol", "detail": "a frame out of order" }),
        ),
        (
            End::Fault {
                detail: "the supervisor panicked".to_owned(),
            },
            json!({ "cause": "fault", "detail": "the supervisor panicked" }),
        ),
    ];
    for (end, fields) in cases {
        assert_eq!(rendered(&Said::Ended(end)), ("brenn_ended", fields));
    }
}

#[test]
fn a_listening_line_renders_a_null_gap_and_a_gaps_reason() {
    let listening = |gap| Said::Listening {
        route: ROUTE.to_owned(),
        channel: REPLIES.to_owned(),
        replay_count: 2,
        gap,
    };
    let fields =
        |gap: Value| json!({ "route": ROUTE, "channel": REPLIES, "replay_count": 2, "gap": gap });
    assert_eq!(
        rendered(&listening(None)),
        ("brenn_subscribed", fields(Value::Null))
    );
    assert_eq!(
        rendered(&listening(Some(Gap::EpochChanged))),
        ("brenn_subscribed", fields(json!("epoch_changed")))
    );
    assert_eq!(
        rendered(&listening(Some(Gap::BeyondRetained))),
        ("brenn_subscribed", fields(json!("beyond_retained")))
    );
}

fn not_listening(retry_in: Duration, failure: Option<CallFailure>) -> Said {
    Said::NotListening {
        route: ROUTE.to_owned(),
        channel: REPLIES.to_owned(),
        retry_in,
        failure,
    }
}

#[test]
fn an_unavailable_response_channel_is_asked_for_again() {
    assert_eq!(
        rendered(&not_listening(Duration::from_secs(30), None)),
        (
            "brenn_channel_unavailable",
            json!({
                "route": ROUTE,
                "channel": REPLIES,
                "retry_in_ms": 30_000,
                "detail": null,
            })
        )
    );
}

#[test]
fn a_hold_asked_for_again_at_once_renders_a_zero_retry_and_its_failure() {
    let (event, fields) = rendered(&not_listening(
        Duration::ZERO,
        Some(CallFailure::Lost {
            detail: "transport closed".to_owned(),
        }),
    ));
    assert_eq!(event, "brenn_channel_unavailable");
    assert_eq!(fields["retry_in_ms"], json!(0));
    assert_eq!(
        fields["detail"],
        json!("the attachment dropped before the answer: transport closed")
    );
}

#[test]
fn an_unheld_channel_refusal_schedules_no_re_ask() {
    let said = Said::UnknownChannel {
        channel: "brenn:elsewhere".to_owned(),
    };
    assert_eq!(
        rendered(&said),
        (
            "brenn_unknown_channel",
            json!({ "channel": "brenn:elsewhere", "retry_in_ms": null })
        )
    );
}

#[test]
fn a_reply_line_carries_its_speech_its_marks_at_their_offsets_and_what_it_answers() {
    let reply = read_reply(
        "<reply to=\"t-7\"/>Fine. <pose name=\"nod\" speed=\"1.5\"/>Thanks<volume db=\"-3\"/>\
         <whatever/>!<listen/><continued/>",
    );
    let said = Said::Reply {
        route: ROUTE.to_owned(),
        channel: REPLIES.to_owned(),
        reply,
        message_id: ID.to_owned(),
        seq: 5,
        dropped: 3,
    };
    assert_eq!(
        rendered(&said),
        (
            "brenn_reply",
            json!({
                "route": ROUTE,
                "channel": REPLIES,
                "message_id": ID,
                "seq": 5,
                "dropped": 3,
                "speech": "Fine. Thanks!",
                "answers": "t-7",
                "marks": [
                    { "at": 0, "mark": "reply", "to": "t-7" },
                    { "at": 6, "mark": "cue", "kind": "pose", "name": "nod", "speed": 1.5 },
                    {
                        "at": 12,
                        "mark": "volume",
                        "db": -3.0,
                        "hold_db": null,
                        "auto": null,
                        "k_ambient": null,
                        "ambient_ref_dbfs": null,
                        "auto_min_db": null,
                        "auto_max_db": null,
                    },
                    { "at": 12, "mark": "unknown", "raw": "<whatever/>" },
                    { "at": 13, "mark": "listen" },
                    { "at": 13, "mark": "continued" },
                ],
            })
        )
    );
}

#[test]
fn a_barge_mark_is_written_with_its_speech() {
    let said = Said::Reply {
        route: ROUTE.to_owned(),
        channel: REPLIES.to_owned(),
        reply: read_reply("<reply to=\"t-7\"/>Go on.<barge speech=\"cut\"/>"),
        message_id: ID.to_owned(),
        seq: 2,
        dropped: 0,
    };
    let (_, fields) = rendered(&said);
    assert_eq!(
        fields["marks"],
        json!([
            { "at": 0, "mark": "reply", "to": "t-7" },
            { "at": 6, "mark": "barge", "speech": "cut" },
        ])
    );
}

#[test]
fn a_reply_that_names_no_turn_answers_null() {
    let said = Said::Reply {
        route: ROUTE.to_owned(),
        channel: REPLIES.to_owned(),
        reply: read_reply("<reply/><motion name=\"shrug\"/>hm"),
        message_id: ID.to_owned(),
        seq: 1,
        dropped: 0,
    };
    let (_, fields) = rendered(&said);
    assert_eq!(fields["answers"], Value::Null);
    assert_eq!(
        fields["marks"],
        json!([
            { "at": 0, "mark": "reply", "to": null },
            { "at": 0, "mark": "cue", "kind": "motion", "name": "shrug", "speed": null },
        ])
    );
}

#[test]
fn an_announcement_line_carries_the_fields_a_reply_line_has() {
    let said = Said::Announcement {
        route: ROUTE.to_owned(),
        channel: "brenn:pod.announce".to_owned(),
        reply: read_reply("<volume hold=\"-10\"/>Dinner is ready.<listen/>"),
        message_id: ID.to_owned(),
        seq: 4,
        dropped: 1,
    };
    assert_eq!(
        rendered(&said),
        (
            "brenn_announcement",
            json!({
                "route": ROUTE,
                "channel": "brenn:pod.announce",
                "message_id": ID,
                "seq": 4,
                "dropped": 1,
                "speech": "Dinner is ready.",
                "answers": null,
                "marks": [
                    {
                        "at": 0,
                        "mark": "volume",
                        "db": null,
                        "hold_db": -10.0,
                        "auto": null,
                        "k_ambient": null,
                        "ambient_ref_dbfs": null,
                        "auto_min_db": null,
                        "auto_max_db": null,
                    },
                    { "at": 16, "mark": "listen" },
                ],
            })
        )
    );
}

#[test]
fn a_dropped_line_carries_its_seq_dropped_and_reason() {
    for (reason, text) in [
        (DropReason::NotText, "not_text"),
        (DropReason::UnexpectedChannel, "unexpected_channel"),
        (DropReason::Replayed, "replayed"),
        (DropReason::HoldNotOpen, "hold_not_open"),
    ] {
        let said = Said::Dropped {
            channel: REPLIES.to_owned(),
            message_id: ID.to_owned(),
            seq: 9,
            dropped: 2,
            reason,
        };
        assert_eq!(
            rendered(&said),
            (
                "brenn_delivery_dropped",
                json!({
                    "channel": REPLIES,
                    "message_id": ID,
                    "seq": 9,
                    "dropped": 2,
                    "reason": text,
                })
            )
        );
    }
}

#[test]
fn an_utterance_sent_and_one_failed_render_the_turn_and_whether_it_may_have_landed() {
    assert_eq!(
        rendered(&Said::Sent {
            route: ROUTE.to_owned(),
            turn: turn("41"),
        }),
        (
            "brenn_utterance_sent",
            json!({ "route": ROUTE, "turn": "41" })
        )
    );
    for (failure, landed) in [
        (CallFailure::TimedOut, true),
        (CallFailure::NotAttached, false),
    ] {
        let detail = failure.to_string();
        let said = Said::SendFailed {
            route: ROUTE.to_owned(),
            channel: UTTERANCES.to_owned(),
            turn: turn("41"),
            failure,
        };
        assert_eq!(
            rendered(&said),
            (
                "brenn_utterance_publish_failed",
                json!({
                    "route": ROUTE,
                    "channel": UTTERANCES,
                    "turn": "41",
                    "may_have_landed": landed,
                    "detail": detail,
                })
            )
        );
    }
}

#[test]
fn a_failed_command_names_its_word_and_channel_and_whether_it_may_have_landed() {
    for (failure, landed) in [
        (CallFailure::TimedOut, true),
        (CallFailure::NotAttached, false),
    ] {
        let detail = failure.to_string();
        let said = Said::CommandFailed {
            word: "lights_off".to_owned(),
            channel: "brenn:pod.commands".to_owned(),
            failure,
        };
        assert_eq!(
            rendered(&said),
            (
                "brenn_command_publish_failed",
                json!({
                    "word": "lights_off",
                    "channel": "brenn:pod.commands",
                    "may_have_landed": landed,
                    "detail": detail,
                })
            )
        );
    }
}

#[test]
fn a_refused_wake_nudge_reports_the_wake_failure_line() {
    let said = Said::NoticeFailed {
        route: ROUTE.to_owned(),
        channel: WAKE.to_owned(),
        notice: Notice::Wake,
        failure: CallFailure::Refused(Refusal::Failed),
    };
    assert_eq!(
        rendered(&said),
        (
            "brenn_wake_publish_failed",
            json!({
                "route": ROUTE,
                "channel": WAKE,
                "detail": "the peer accepted the frame but the publish failed",
            })
        )
    );
}

#[test]
fn an_interruption_notice_rides_the_publish_channel_at_high_urgency() {
    let said = Said::NoticeFailed {
        route: ROUTE.to_owned(),
        channel: UTTERANCES.to_owned(),
        notice: Notice::Interruption,
        failure: CallFailure::Refused(Refusal::RateLimited),
    };
    assert_eq!(
        rendered(&said),
        (
            "brenn_interruption_publish_failed",
            json!({
                "route": ROUTE,
                "channel": UTTERANCES,
                "detail": "the peer rate-limited the publish",
            })
        )
    );
}

#[test]
fn the_contract_lines_name_the_channel_and_a_refusals_detail() {
    assert_eq!(
        rendered(&Said::ContractPublished {
            route: ROUTE.to_owned(),
            channel: HELP.to_owned(),
        }),
        (
            "brenn_contract_published",
            json!({ "route": ROUTE, "channel": HELP })
        )
    );
}

#[test]
fn a_refused_help_document_is_published_again_at_the_next_attachment() {
    let said = Said::ContractRefused {
        route: ROUTE.to_owned(),
        channel: HELP.to_owned(),
        failure: CallFailure::Refused(Refusal::RateLimited),
    };
    assert_eq!(
        rendered(&said),
        (
            "brenn_contract_publish_failed",
            json!({
                "route": ROUTE,
                "channel": HELP,
                "detail": "the peer rate-limited the publish",
            })
        )
    );
}

#[test]
fn emit_writes_the_line_in_the_envelope() {
    let mut lines = Lines::new("brain_lines test", Vec::new());
    emit(
        &mut lines,
        &Said::Detached {
            detail: "gone".to_owned(),
        },
    );
    let written = String::from_utf8(lines.into_inner()).expect("utf-8");
    let line: Value = serde_json::from_str(written.trim_end()).expect("one JSON line");
    assert_eq!(line["event"], json!("brenn_detached"));
    assert_eq!(line["detail"], json!("gone"));
    assert!(line["ts_ms"].is_u64());
}
