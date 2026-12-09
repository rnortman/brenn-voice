use super::*;

use bus::{End, Severity};
use serde_json::{Value, json};

fn outcome(raised: Raised) -> Outcome {
    Outcome {
        kind: Kind::Transcriber,
        alert: Alert {
            severity: Severity::Warning,
            title: "speech-to-text failed: unreachable".to_owned(),
            body: "flex_assistant, pod kitchen\nconnection refused".to_owned(),
        },
        earlier: 3,
        raised,
    }
}

/// The one line `outcome` is written as, with its stamp taken out.
fn written(outcome: &Outcome) -> Value {
    let mut lines = Lines::new("alert_bus test", Vec::new());
    line(&mut lines, outcome);
    let text = String::from_utf8(lines.into_inner()).unwrap();
    let mut read: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(read.len(), 1, "{text}");
    let mut line = read.remove(0);
    assert!(line["ts_ms"].is_u64(), "{line}");
    line.as_object_mut().unwrap().remove("ts_ms");
    line
}

#[test]
fn a_hand_off_is_written_with_the_whole_alert_unconfirmed() {
    assert_eq!(
        written(&outcome(Raised::HandedOff)),
        json!({
            "event": "alert_handed_off",
            "kind": "transcriber",
            "severity": "warning",
            "title": "speech-to-text failed: unreachable",
            "body": "flex_assistant, pod kitchen\nconnection refused",
            "earlier": 3,
            "delivery": "unconfirmed",
        })
    );
}

#[test]
fn an_alert_not_handed_off_is_written_with_why() {
    let cases = [
        (AlertFailure::NotAttached, "not_attached", false),
        (AlertFailure::NotGranted, "not_granted", false),
        (AlertFailure::TimedOut, "timed_out", true),
        (AlertFailure::Interrupted, "interrupted", true),
        (AlertFailure::Ended(End::Closed), "ended", false),
        (
            AlertFailure::Fault {
                detail: "Busy".to_owned(),
            },
            "fault",
            true,
        ),
    ];
    for (failure, reason, may_still_page) in cases {
        assert_eq!(
            written(&outcome(Raised::NotHandedOff(failure.clone()))),
            json!({
                "event": "alert_not_handed_off",
                "kind": "transcriber",
                "severity": "warning",
                "title": "speech-to-text failed: unreachable",
                "body": "flex_assistant, pod kitchen\nconnection refused",
                "earlier": 3,
                "reason": reason,
                "detail": failure.to_string(),
                "may_still_page": may_still_page,
            }),
            "{failure:?}"
        );
    }
}

#[test]
fn an_alert_not_raised_is_written_with_why() {
    let cases = [
        (NotRaised::HeldDown, "held_down"),
        (NotRaised::OncePerRun, "once_per_run"),
        (NotRaised::AtNextAttach, "at_next_attach"),
    ];
    for (not, reason) in cases {
        assert_eq!(
            written(&outcome(Raised::NotRaised(not))),
            json!({
                "event": "alert_not_raised",
                "kind": "transcriber",
                "severity": "warning",
                "title": "speech-to-text failed: unreachable",
                "body": "flex_assistant, pod kitchen\nconnection refused",
                "earlier": 3,
                "reason": reason,
            }),
            "{not:?}"
        );
    }
}

#[test]
fn each_kind_and_severity_is_named() {
    let kinds = [
        (Kind::Transcriber, "transcriber"),
        (Kind::Synthesiser, "synthesiser"),
        (Kind::Bus, "bus"),
        (Kind::FrontEnd, "front_end"),
        (Kind::Capture, "capture"),
        (Kind::Stop, "stop"),
    ];
    for (kind, name) in kinds {
        let mut outcome = outcome(Raised::HandedOff);
        outcome.kind = kind;
        assert_eq!(written(&outcome)["kind"], name);
    }
    let severities = [
        (Severity::Info, "info"),
        (Severity::Warning, "warning"),
        (Severity::Critical, "critical"),
    ];
    for (severity, name) in severities {
        let mut outcome = outcome(Raised::HandedOff);
        outcome.alert.severity = severity;
        assert_eq!(written(&outcome)["severity"], name);
    }
}

#[test]
fn only_a_failure_that_cannot_page_frees_the_kind() {
    let cases = [
        (Ok(()), false),
        (Err(AlertFailure::NotAttached), true),
        (Err(AlertFailure::NotGranted), true),
        (Err(AlertFailure::Ended(End::Closed)), true),
        (Err(AlertFailure::TimedOut), false),
        (Err(AlertFailure::Interrupted), false),
        (
            Err(AlertFailure::Fault {
                detail: "Busy".to_owned(),
            }),
            false,
        ),
    ];
    let shape = Trouble::SynthesisShape {
        detail: "two channels".to_owned(),
    };
    for (handed, frees) in cases {
        let mut policy = Policy::new(alert_policy::Rules {
            origin: "alert_bus test".to_owned(),
            repeat_after: Duration::from_secs(60),
        })
        .unwrap();
        let first = policy.take(&shape, Duration::from_secs(1)).unwrap();
        settle(&mut policy, first.kind, &handed);
        let second = policy.take(&shape, Duration::from_secs(2)).unwrap();
        assert_eq!(second.not_raised.is_none(), frees, "{handed:?}");
    }
}
