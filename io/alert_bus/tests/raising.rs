//! The alert thread against a bus server bound on the loopback address.

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use alert_bus::{BUDGET, Outcome};
use alert_policy::{Kind, Policy, Rules, Trouble};
use bus::{Alert, AlertFailure, End, Severity, Status};
use bus_attachment::{Attachment, Params};
use event_lines::Lines;
use loopback_bus::{Read, Script, Server};
use secret_file::{Posture, Secret};
use serde_json::Value;
use source_failure::{Failure, FailureKind};

const WAIT: Duration = Duration::from_secs(10);
const ORIGIN: &str = "alert_bus test";

fn never() -> bool {
    false
}

/// A server that grants the alert plane.
fn granting() -> Server {
    Server::start(Script {
        alert_granted: true,
        ..Script::default()
    })
}

fn attach(server: &Server) -> Arc<Attachment> {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join("token");
    std::fs::write(&path, "t0ken\n").expect("the token file writes");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .expect("the token file chmods");
    let params = Params {
        url: server.url().to_string(),
        token: Secret::read(&path, "token file", Posture::OwnerOnly).expect("the token"),
        ident: "alert_bus test".to_string(),
        ca_pem: None,
        first_attach: Duration::from_secs(5),
    };
    Arc::new(Attachment::attach(params, &mut never).expect("an attachment"))
}

fn policy(repeat_after: Duration) -> Policy {
    Policy::new(Rules {
        origin: ORIGIN.to_owned(),
        repeat_after,
    })
    .expect("a policy")
}

/// The thread over `attachment`, its outcomes sent down the returned
/// receiver.
fn started(
    attachment: &Arc<Attachment>,
    repeat_after: Duration,
) -> (alert_bus::Alerter, mpsc::Sender<Trouble>, Receiver<Outcome>) {
    let (tell, outcomes) = mpsc::channel();
    let (alerter, troubles) = alert_bus::start(
        Arc::clone(attachment),
        policy(repeat_after),
        BUDGET,
        move |outcome| {
            let _ = tell.send(outcome);
        },
    );
    (alerter, troubles, outcomes)
}

fn ended(detail: &str) -> Trouble {
    Trouble::PipelineEnded {
        detail: detail.to_owned(),
    }
}

fn transcription() -> Trouble {
    Trouble::Transcription(Failure {
        kind: FailureKind::Unreachable,
        detail: "connection refused".to_owned(),
    })
}

/// The lines `outcomes` are written as.
fn lines_of(outcomes: &[Outcome]) -> Vec<Value> {
    let mut lines = Lines::new("alert_bus test", Vec::new());
    for outcome in outcomes {
        alert_bus::line(&mut lines, outcome);
    }
    String::from_utf8(lines.into_inner())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Takes the server's connection away and returns once the attachment says
/// it is detached; the server refuses every upgrade until told otherwise.
fn gone(server: &Server, attachment: &Attachment) {
    server.reject_from_now(503);
    server.drop_connections();
    let deadline = Instant::now() + WAIT;
    while !matches!(attachment.status(), Status::Detached { .. }) {
        assert!(Instant::now() < deadline, "the attachment stayed attached");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_raised_alert_reaches_the_bus_on_the_attachment() {
    let server = granting();
    let attachment = attach(&server);
    let (alerter, troubles, outcomes) = started(&attachment, Duration::from_secs(60));
    troubles.send(ended("the relay stalled")).unwrap();
    let outcome = outcomes.recv_timeout(WAIT).expect("an outcome");
    assert_eq!(
        server.wait_reads(1, WAIT),
        vec![Read::Alert {
            severity: Severity::Critical,
            title: "stopping: the turn pipeline ended".to_owned(),
            body: format!("{ORIGIN}\nthe relay stalled"),
        }]
    );
    alerter.finish();
    let written = lines_of(&[outcome]);
    assert_eq!(written.len(), 1);
    assert_eq!(written[0]["event"], "alert_handed_off");
    assert_eq!(written[0]["kind"], "stop");
    assert!(outcomes.try_recv().is_err(), "a second outcome");
}

#[test]
fn an_alert_raised_while_detached_reaches_no_bus_and_says_so() {
    let server = granting();
    let attachment = attach(&server);
    gone(&server, &attachment);
    let (alerter, troubles, outcomes) = started(&attachment, Duration::from_secs(60));
    troubles.send(ended("x")).unwrap();
    let outcome = outcomes.recv_timeout(WAIT).expect("an outcome");
    assert_eq!(outcome.handed, Err(AlertFailure::NotAttached));
    let written = lines_of(&[outcome]);
    assert_eq!(written[0]["event"], "alert_not_handed_off");
    assert_eq!(written[0]["reason"], "not_attached");
    alerter.finish();
    assert_eq!(server.reads(), Vec::<Read>::new());
}

#[test]
fn troubles_are_raised_in_the_order_sent() {
    let server = granting();
    let attachment = attach(&server);
    let (alerter, troubles, outcomes) = started(&attachment, Duration::from_secs(60));
    let details: Vec<String> = (0..5).map(|n| n.to_string()).collect();
    for detail in &details {
        troubles.send(ended(detail)).unwrap();
    }
    alerter.finish();
    let bodies: Vec<String> = server
        .wait_reads(details.len(), WAIT)
        .into_iter()
        .map(|read| match read {
            Read::Alert { body, .. } => body,
            other => panic!("not an alert: {other:?}"),
        })
        .collect();
    let expected: Vec<String> = details
        .iter()
        .map(|detail| format!("{ORIGIN}\n{detail}"))
        .collect();
    assert_eq!(bodies, expected);
    let told: Vec<String> = outcomes.try_iter().map(|o| o.alert.body).collect();
    assert_eq!(told, expected);
}

#[test]
fn a_failure_that_sent_nothing_frees_the_kind() {
    let server = granting();
    let attachment = attach(&server);
    gone(&server, &attachment);
    let (alerter, troubles, outcomes) = started(&attachment, Duration::from_secs(3600));
    troubles.send(transcription()).unwrap();
    troubles.send(transcription()).unwrap();
    alerter.finish();
    let told: Vec<Outcome> = outcomes.try_iter().collect();
    assert_eq!(told.len(), 2, "{told:?}");
    for outcome in &told {
        assert_eq!(outcome.kind, Kind::Transcriber);
        assert_eq!(outcome.handed, Err(AlertFailure::NotAttached));
    }
    assert_eq!(told[0].earlier, 0);
    assert_eq!(told[1].earlier, 1);
}

#[test]
fn a_hold_down_says_nothing_of_a_trouble_inside_it() {
    let server = granting();
    let attachment = attach(&server);
    let (alerter, troubles, outcomes) = started(&attachment, Duration::from_secs(3600));
    troubles.send(transcription()).unwrap();
    troubles.send(transcription()).unwrap();
    alerter.finish();
    let told: Vec<Outcome> = outcomes.try_iter().collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].handed, Ok(()));
    assert_eq!(server.wait_reads(1, WAIT).len(), 1);
}

#[test]
fn finish_raises_what_is_queued_and_then_joins() {
    let server = granting();
    let attachment = attach(&server);
    let (alerter, troubles, outcomes) = started(&attachment, Duration::ZERO);
    for n in 0..20 {
        troubles.send(ended(&n.to_string())).unwrap();
    }
    // The sender is still held: finish does not wait for it.
    alerter.finish();
    assert_eq!(outcomes.try_iter().count(), 20);
    assert_eq!(server.wait_reads(20, WAIT).len(), 20);
    drop(troubles);
}

#[test]
fn finish_after_the_attachment_is_closed_says_it_ended() {
    let server = granting();
    let attachment = attach(&server);
    let (alerter, troubles, outcomes) = started(&attachment, Duration::from_secs(60));
    attachment.close();
    troubles.send(Trouble::Stopped { status: 1 }).unwrap();
    alerter.finish();
    let told: Vec<Outcome> = outcomes.try_iter().collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].handed, Err(AlertFailure::Ended(End::Closed)));
    assert_eq!(
        told[0].alert,
        Alert {
            severity: Severity::Critical,
            title: "stopping: exit status 1".to_owned(),
            body: format!(
                "{ORIGIN}\nNo failure was reported; the process's lines on stdout state it."
            ),
        }
    );
    let written = lines_of(&told);
    assert_eq!(written[0]["event"], "alert_not_handed_off");
    assert_eq!(written[0]["reason"], "ended");
    assert_eq!(written[0]["may_still_page"], false);
}

#[test]
fn a_drop_without_finish_returns_at_once_with_alerts_still_queued() {
    const SENT: usize = 100_000;
    let server = granting();
    let attachment = attach(&server);
    let (alerter, troubles, outcomes) = started(&attachment, Duration::ZERO);
    for n in 0..SENT {
        troubles.send(ended(&n.to_string())).unwrap();
    }
    let dropped = Instant::now();
    drop(alerter);
    assert!(
        dropped.elapsed() < Duration::from_secs(1),
        "the drop took {:?}",
        dropped.elapsed()
    );
    let told = outcomes.try_iter().count();
    assert!(told < SENT, "every alert was raised");
    // A send after the thread has ended is dropped by its sender.
    assert!(troubles.send(ended("late")).is_err());
}
