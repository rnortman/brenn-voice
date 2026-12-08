//! The attachment against a bus server bound on the loopback address.

use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bus::{
    Alert, AlertFailure, Body, CallFailure, DialFailure, End, Event, Facts, Hold, Publish,
    RecvFailure, Refusal, Resume, Severity, Status, Subscribed, Urgency,
};
use bus_attachment::{AttachFailure, Attachment, Params, ParamsError};
use loopback_bus::{Delivery, PublishAnswer, Read, SENDER, Script, Server};
use secret_file::{Posture, Secret, SecretError};

const WAIT: Duration = Duration::from_secs(10);
const REPLIES: &str = "brenn:voice.replies";
const UTTERANCES: &str = "brenn:voice.utterances";

fn never() -> bool {
    false
}

fn params(url: &str) -> Params {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join("token");
    std::fs::write(&path, "t0ken\n").expect("the token file writes");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .expect("the token file chmods");
    Params {
        url: url.to_string(),
        token: Secret::read(&path, "token file", Posture::OwnerOnly).expect("the token"),
        ident: "bus_attachment test".to_string(),
        ca_pem: None,
        first_attach: Duration::from_secs(5),
    }
}

fn attach(server: &Server) -> Attachment {
    Attachment::attach(params(server.url()), &mut never).expect("an attachment")
}

/// The facts of a server started with `Script::default()`.
fn default_facts() -> Facts {
    let script = Script::default();
    Facts {
        session: script.session,
        protocol: 6,
        max_body_bytes: script.max_body_bytes,
        alert_granted: script.alert_granted,
    }
}

/// An attachment to a server started with `Script::default()`, whose first
/// event has been read and is the first attachment with the server's facts.
fn attached(server: &Server) -> Attachment {
    let attachment = attach(server);
    assert_eq!(
        attachment.recv(Some(WAIT), &mut never),
        Ok(Some(Event::Attached(default_facts())))
    );
    attachment
}

fn hold(resume: Resume) -> Hold {
    Hold {
        channel: REPLIES.to_string(),
        push_depth: 4,
        retain_depth: 0,
        resume,
    }
}

fn publish(text: &str, urgency: Urgency) -> Publish {
    Publish {
        channel: UTTERANCES.to_string(),
        text: text.to_string(),
        urgency,
    }
}

/// The first event `wanted` accepts, every earlier one read past; panics if
/// none comes within [`WAIT`].
fn recv_until(attachment: &Attachment, wanted: impl Fn(&Event) -> bool) -> Event {
    let deadline = Instant::now() + WAIT;
    let mut seen = Vec::new();
    while Instant::now() < deadline {
        match attachment.recv(Some(Duration::from_millis(100)), &mut never) {
            Ok(Some(event)) if wanted(&event) => return event,
            Ok(Some(event)) => seen.push(event),
            Ok(None) => {}
            Err(failure) => panic!("recv failed: {failure:?}; seen {seen:?}"),
        }
    }
    panic!("no wanted event within {WAIT:?}; seen {seen:?}");
}

fn subscribed(attachment: &Attachment, resume: Resume) {
    assert_eq!(
        attachment.subscribe(&hold(resume), WAIT, &mut never),
        Ok(Subscribed::Open {
            replay_count: 0,
            gap: None
        })
    );
}

#[test]
fn an_attach_reports_the_servers_facts() {
    let server = Server::start(Script {
        session: "s-7".to_string(),
        max_body_bytes: 4096,
        alert_granted: true,
        ..Script::default()
    });
    let attachment = attach(&server);
    let facts = Facts {
        session: "s-7".to_string(),
        protocol: 6,
        max_body_bytes: 4096,
        alert_granted: true,
    };
    assert_eq!(attachment.facts(), facts);
    assert_eq!(attachment.status(), Status::Attached(facts));
}

#[test]
fn the_first_recv_is_the_first_attachment_at_once_and_only_once() {
    let server = Server::start(Script {
        session: "s-8".to_string(),
        max_body_bytes: 2048,
        alert_granted: true,
        ..Script::default()
    });
    let attachment = attach(&server);
    let started = Instant::now();
    assert_eq!(
        attachment.recv(None, &mut || panic!("the first recv asks nothing")),
        Ok(Some(Event::Attached(Facts {
            session: "s-8".to_string(),
            protocol: 6,
            max_body_bytes: 2048,
            alert_granted: true,
        })))
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(
        attachment.recv(Some(Duration::from_millis(200)), &mut never),
        Ok(None)
    );
}

#[test]
fn after_the_server_drops_and_returns_attached_is_read_again() {
    let server = Server::start(Script::default());
    let attachment = attached(&server);
    server.drop_connections();
    let event = recv_until(&attachment, |event| matches!(event, Event::Attached(_)));
    assert_eq!(event, Event::Attached(default_facts()));
    server.wait_attachments(2, WAIT);
}

#[test]
fn of_several_threads_reading_one_reads_the_first_attachment() {
    let server = Server::start(Script::default());
    let attachment = attach(&server);
    let read: Vec<Option<Event>> = thread::scope(|scope| {
        let readers: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    attachment
                        .recv(Some(Duration::from_millis(300)), &mut never)
                        .expect("a read")
                })
            })
            .collect();
        readers
            .into_iter()
            .map(|reader| reader.join().expect("the reading thread"))
            .collect()
    });
    let attached: Vec<&Event> = read.iter().flatten().collect();
    assert_eq!(attached, vec![&Event::Attached(default_facts())]);
}

#[test]
fn an_attachment_closed_before_its_first_recv_reads_attached_and_then_the_end() {
    let server = Server::start(Script::default());
    let attachment = attach(&server);
    attachment.close();
    assert_eq!(
        attachment.recv(Some(WAIT), &mut never),
        Ok(Some(Event::Attached(default_facts())))
    );
    assert_eq!(
        attachment.recv(Some(WAIT), &mut never),
        Err(RecvFailure::Ended(End::Closed))
    );
}

#[test]
fn a_rejected_upgrade_ends_as_credential_rejected() {
    let server = Server::start(Script {
        reject: Some(401),
        ..Script::default()
    });
    assert_eq!(
        Attachment::attach(params(server.url()), &mut never).err(),
        Some(AttachFailure::Ended(End::CredentialRejected {
            status: 401
        }))
    );
}

#[test]
fn no_listener_within_the_first_attach_is_timed_out_with_the_last_dial() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the loopback address");
        listener.local_addr().expect("the bound address").port()
    };
    let mut params = params(&format!("ws://127.0.0.1:{port}/remote/none/ws"));
    params.first_attach = Duration::from_millis(1500);
    match Attachment::attach(params, &mut never).err() {
        Some(AttachFailure::TimedOut {
            last_dial: Some(DialFailure::Io { .. }),
        }) => {}
        other => panic!("not a timeout after a refused connect: {other:?}"),
    }
}

#[test]
fn a_cleartext_url_to_a_host_that_is_not_loopback_is_invalid() {
    let started = Instant::now();
    match Attachment::attach(params("ws://192.0.2.1/remote/x/ws"), &mut never).err() {
        Some(AttachFailure::Invalid { detail }) => {
            assert!(detail.contains("cleartext"), "{detail}");
        }
        other => panic!("not refused before dialling: {other:?}"),
    }
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_subscribe_is_answered_open_and_unavailable() {
    let server = Server::start(Script {
        subscribes: vec![
            Subscribed::Open {
                replay_count: 3,
                gap: Some(bus::Gap::BeyondRetained),
            },
            Subscribed::Unavailable,
        ],
        ..Script::default()
    });
    let attachment = attach(&server);
    assert_eq!(
        attachment.subscribe(&hold(Resume::Cursorless), WAIT, &mut never),
        Ok(Subscribed::Open {
            replay_count: 3,
            gap: Some(bus::Gap::BeyondRetained)
        })
    );
    let other = Hold {
        channel: "brenn:voice.other".to_string(),
        ..hold(Resume::Cursorless)
    };
    assert_eq!(
        attachment.subscribe(&other, WAIT, &mut never),
        Ok(Subscribed::Unavailable)
    );
    assert_eq!(
        server.wait_reads(2, WAIT),
        vec![
            Read::Subscribe {
                channel: REPLIES.to_string(),
                push_depth: 4,
                retain_depth: 0,
                resume: None,
            },
            Read::Subscribe {
                channel: "brenn:voice.other".to_string(),
                push_depth: 4,
                retain_depth: 0,
                resume: None,
            },
        ]
    );
}

#[test]
fn a_delivery_arrives_with_its_channel_text_seq_dropped_id_and_time() {
    let server = Server::start(Script::default());
    let attachment = attached(&server);
    subscribed(&attachment, Resume::Cursorless);
    let before = wall_unix_ms();
    let id = server.deliver(&Delivery {
        channel: REPLIES.to_string(),
        body: Body::Text("<reply to=\"t1\"/>hello".to_string()),
        label: "m-1".to_string(),
        seq: 1,
        dropped: 2,
    });
    let Event::Delivery(delivery) =
        recv_until(&attachment, |event| matches!(event, Event::Delivery(_)))
    else {
        unreachable!("recv_until returns the event it waited for");
    };
    let after = wall_unix_ms();
    assert!(
        (before..=after).contains(&delivery.published_unix_ms),
        "published at {}, delivered between {before} and {after}",
        delivery.published_unix_ms
    );
    assert!(
        (delivery.published_unix_ms..=after).contains(&delivery.received_unix_ms),
        "received at {}, published at {}, read by {after}",
        delivery.received_unix_ms,
        delivery.published_unix_ms
    );
    assert_eq!(
        delivery,
        bus::Delivery {
            channel: REPLIES.to_string(),
            body: Body::Text("<reply to=\"t1\"/>hello".to_string()),
            message_id: id,
            sender: SENDER.to_string(),
            published_unix_ms: delivery.published_unix_ms,
            released_unix_ms: None,
            received_unix_ms: delivery.received_unix_ms,
            seq: 1,
            dropped: 2,
        }
    );
}

/// The host's wall clock in milliseconds since the Unix epoch.
fn wall_unix_ms() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("a wall clock after 1970");
    i64::try_from(since.as_millis()).expect("milliseconds within i64")
}

#[test]
fn a_non_text_delivery_arrives_as_other() {
    let server = Server::start(Script::default());
    let attachment = attached(&server);
    subscribed(&attachment, Resume::Cursorless);
    let body = Body::Other {
        content_type: Some("application/octet-stream".to_string()),
        bytes: vec![0, 159, 146, 150],
    };
    server.deliver(&Delivery {
        channel: REPLIES.to_string(),
        body: body.clone(),
        label: "m-2".to_string(),
        seq: 1,
        dropped: 0,
    });
    match recv_until(&attachment, |event| matches!(event, Event::Delivery(_))) {
        Event::Delivery(delivery) => assert_eq!(delivery.body, body),
        other => panic!("not a delivery: {other:?}"),
    }
}

#[test]
fn a_publish_reaches_the_server_with_its_channel_text_and_urgency_and_is_answered_ok() {
    let server = Server::start(Script::default());
    let attachment = attach(&server);
    for (text, urgency) in [
        ("first", Urgency::High),
        ("second", Urgency::Low),
        ("third", Urgency::VeryLow),
        ("fourth", Urgency::Normal),
    ] {
        assert_eq!(
            attachment.publish(&publish(text, urgency), WAIT, &mut never),
            Ok(())
        );
    }
    let read = |text: &str, urgency| Read::Publish {
        channel: UTTERANCES.to_string(),
        text: text.to_string(),
        urgency,
    };
    assert_eq!(
        server.wait_reads(4, WAIT),
        vec![
            read("first", Urgency::High),
            read("second", Urgency::Low),
            read("third", Urgency::VeryLow),
            read("fourth", Urgency::Normal),
        ]
    );
}

#[test]
fn each_refusal_maps_to_its_refusal() {
    let refusals = [
        Refusal::RateLimited,
        Refusal::BodyTooLarge { len: 10, max: 5 },
        Refusal::Failed,
        Refusal::TextOnlyChannel,
    ];
    let server = Server::start(Script {
        publishes: refusals.into_iter().map(PublishAnswer::Refused).collect(),
        ..Script::default()
    });
    let attachment = attach(&server);
    for refusal in refusals {
        let answer = attachment.publish(&publish("x", Urgency::High), WAIT, &mut never);
        assert_eq!(answer, Err(CallFailure::Refused(refusal)));
    }
}

/// An attachment whose server is gone, once it has read the drop.
fn with_the_server_gone() -> Attachment {
    let server = Server::start(Script::default());
    let attachment = attached(&server);
    drop(server);
    recv_until(&attachment, |event| matches!(event, Event::Detached { .. }));
    attachment
}

#[test]
fn a_publish_with_the_server_gone_is_not_attached() {
    let attachment = with_the_server_gone();
    assert_eq!(
        attachment.publish(&publish("x", Urgency::High), WAIT, &mut never),
        Err(CallFailure::NotAttached)
    );
}

#[test]
fn after_a_drop_with_the_server_gone_status_is_detached_with_the_refused_dial() {
    let attachment = with_the_server_gone();
    let deadline = Instant::now() + WAIT;
    loop {
        match attachment.status() {
            Status::Detached {
                last_dial: Some(DialFailure::Io { .. }),
                ..
            } => break,
            Status::Detached {
                last_dial: Some(other),
                ..
            } => panic!("a refused connect reported as {other:?}"),
            Status::Detached {
                last_dial: None, ..
            } => {}
            other => panic!("not detached: {other:?}"),
        }
        assert!(Instant::now() < deadline, "no dial failure within {WAIT:?}");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_publish_unanswered_when_the_connection_drops_is_lost() {
    let server = Server::start(Script {
        publishes: vec![PublishAnswer::Silent],
        ..Script::default()
    });
    let attachment = attach(&server);
    let answer = thread::scope(|scope| {
        let publishing =
            scope.spawn(|| attachment.publish(&publish("x", Urgency::High), WAIT, &mut never));
        server.wait_reads(1, WAIT);
        server.drop_connections();
        publishing.join().expect("the publishing thread")
    });
    match answer {
        Err(failure @ CallFailure::Lost { .. }) => assert!(failure.may_have_landed()),
        other => panic!("not lost: {other:?}"),
    }
}

#[test]
fn after_a_drop_the_held_channel_is_re_sent_presenting_its_cursor_and_resubscribed_is_read() {
    let server = Server::start(Script::default());
    let attachment = attached(&server);
    subscribed(&attachment, Resume::Resume);
    server.deliver(&Delivery {
        channel: REPLIES.to_string(),
        body: Body::Text("one".to_string()),
        label: "m-3".to_string(),
        seq: 1,
        dropped: 0,
    });
    recv_until(&attachment, |event| matches!(event, Event::Delivery(_)));
    server.drop_connections();
    let event = recv_until(&attachment, |event| {
        matches!(event, Event::Resubscribed { .. })
    });
    assert_eq!(
        event,
        Event::Resubscribed {
            channel: REPLIES.to_string(),
            replay_count: 0,
            gap: None,
        }
    );
    assert_eq!(
        server.wait_reads(2, WAIT)[1],
        Read::Subscribe {
            channel: REPLIES.to_string(),
            push_depth: 4,
            retain_depth: 0,
            resume: Some("loopback-1".to_string()),
        }
    );
}

#[test]
fn a_cursorless_hold_is_re_sent_with_no_claim() {
    let server = Server::start(Script::default());
    let attachment = attached(&server);
    subscribed(&attachment, Resume::Cursorless);
    server.deliver(&Delivery {
        channel: REPLIES.to_string(),
        body: Body::Text("one".to_string()),
        label: "m-4".to_string(),
        seq: 1,
        dropped: 0,
    });
    recv_until(&attachment, |event| matches!(event, Event::Delivery(_)));
    server.drop_connections();
    recv_until(&attachment, |event| {
        matches!(event, Event::Resubscribed { .. })
    });
    match &server.wait_reads(2, WAIT)[1] {
        Read::Subscribe { resume, .. } => assert_eq!(resume, &None),
        other => panic!("not a subscribe: {other:?}"),
    }
}

#[test]
fn a_hold_answered_unavailable_on_the_resubscribe_is_subscription_dropped() {
    let server = Server::start(Script {
        subscribes: vec![
            Subscribed::Open {
                replay_count: 0,
                gap: None,
            },
            Subscribed::Unavailable,
        ],
        ..Script::default()
    });
    let attachment = attached(&server);
    subscribed(&attachment, Resume::Cursorless);
    server.drop_connections();
    let event = recv_until(&attachment, |event| {
        matches!(event, Event::SubscriptionDropped { .. })
    });
    assert_eq!(
        event,
        Event::SubscriptionDropped {
            channel: REPLIES.to_string(),
        }
    );
}

#[test]
fn interrupted_ends_a_recv_and_a_wait_that_ran_out_is_none() {
    let server = Server::start(Script::default());
    let attachment = attached(&server);
    assert_eq!(
        attachment.recv(Some(Duration::from_millis(200)), &mut never),
        Ok(None)
    );
    let started = Instant::now();
    assert_eq!(
        attachment.recv(Some(WAIT), &mut || true),
        Err(RecvFailure::Interrupted)
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(matches!(attachment.status(), Status::Attached(_)));
}

#[test]
fn interrupted_ends_a_publish_as_interrupted() {
    let server = Server::start(Script {
        publishes: vec![PublishAnswer::Silent],
        ..Script::default()
    });
    let attachment = attach(&server);
    let answer = attachment.publish(&publish("x", Urgency::High), WAIT, &mut || {
        !server.reads().is_empty()
    });
    assert_eq!(answer, Err(CallFailure::Interrupted));
}

#[test]
fn an_unsubscribe_reaches_the_server_with_its_channel_and_one_not_held_is_misuse() {
    let server = Server::start(Script::default());
    let attachment = attach(&server);
    subscribed(&attachment, Resume::Cursorless);
    assert_eq!(attachment.unsubscribe(REPLIES, &mut never), Ok(()));
    assert_eq!(
        server.wait_reads(2, WAIT)[1],
        Read::Unsubscribe {
            channel: REPLIES.to_string(),
        }
    );
    match attachment.unsubscribe(REPLIES, &mut never) {
        Err(failure @ CallFailure::Misuse { .. }) => assert!(!failure.may_have_landed()),
        other => panic!("not misuse: {other:?}"),
    }
}

#[test]
fn a_hold_refused_as_misuse_sends_nothing() {
    let server = Server::start(Script::default());
    let attachment = attach(&server);
    subscribed(&attachment, Resume::Cursorless);
    let refused = [
        hold(Resume::Cursorless),
        Hold {
            channel: "local:x".to_string(),
            ..hold(Resume::Cursorless)
        },
        Hold {
            channel: "brenn:voice.other".to_string(),
            push_depth: 0,
            retain_depth: 0,
            ..hold(Resume::Cursorless)
        },
    ];
    for refused in &refused {
        match attachment.subscribe(refused, WAIT, &mut never) {
            Err(failure @ CallFailure::Misuse { .. }) => assert!(!failure.may_have_landed()),
            other => panic!("{refused:?} not misuse: {other:?}"),
        }
    }
    // A publish after the refusals: the server reads it straight after the
    // one subscribe it answered, so no refused hold reached it.
    assert_eq!(
        attachment.publish(&publish("after", Urgency::Normal), WAIT, &mut never),
        Ok(())
    );
    assert_eq!(
        server.wait_reads(2, WAIT),
        vec![
            Read::Subscribe {
                channel: REPLIES.to_string(),
                push_depth: 4,
                retain_depth: 0,
                resume: None,
            },
            Read::Publish {
                channel: UTTERANCES.to_string(),
                text: "after".to_string(),
                urgency: Urgency::Normal,
            },
        ]
    );
}

#[test]
fn close_is_idempotent() {
    let server = Server::start(Script::default());
    let attachment = attach(&server);
    attachment.close();
    attachment.close();
    assert_eq!(attachment.status(), Status::Ended(End::Closed));
    assert_eq!(
        attachment.publish(&publish("x", Urgency::High), WAIT, &mut never),
        Err(CallFailure::Ended(End::Closed))
    );
}

fn alert(severity: Severity, title: &str, body: &str) -> Alert {
    Alert {
        severity,
        title: title.to_string(),
        body: body.to_string(),
    }
}

fn read_alert(severity: Severity, title: &str, body: &str) -> Read {
    Read::Alert {
        severity,
        title: title.to_string(),
        body: body.to_string(),
    }
}

/// A server that grants the alert plane.
fn granting() -> Server {
    Server::start(Script {
        alert_granted: true,
        ..Script::default()
    })
}

#[test]
fn an_alert_reaches_the_wire_unanswered() {
    let server = granting();
    let attachment = attach(&server);
    assert_eq!(
        attachment.alert(
            &alert(Severity::Warning, "pod-kitchen", "the mic array is mute"),
            WAIT,
            &mut never
        ),
        Ok(())
    );
    assert_eq!(
        server.wait_reads(1, WAIT),
        vec![read_alert(
            Severity::Warning,
            "pod-kitchen",
            "the mic array is mute"
        )]
    );
    // Nothing answered the alert, and the attachment carries on.
    assert_eq!(
        attachment.publish(&publish("after", Urgency::Normal), WAIT, &mut never),
        Ok(())
    );
    assert!(matches!(attachment.status(), Status::Attached(_)));
}

#[test]
fn each_severity_reaches_the_server_as_itself() {
    let server = granting();
    let attachment = attach(&server);
    let severities = [Severity::Info, Severity::Warning, Severity::Critical];
    for severity in severities {
        assert_eq!(
            attachment.alert(&alert(severity, "t", "b"), WAIT, &mut never),
            Ok(())
        );
    }
    assert_eq!(
        server.wait_reads(3, WAIT),
        severities
            .into_iter()
            .map(|severity| read_alert(severity, "t", "b"))
            .collect::<Vec<_>>()
    );
}

#[test]
fn an_alert_without_the_grant_is_not_granted_and_sends_nothing() {
    let server = Server::start(Script::default());
    let attachment = attach(&server);
    match attachment.alert(&alert(Severity::Critical, "t", "b"), WAIT, &mut never) {
        Err(failure @ AlertFailure::NotGranted) => assert!(!failure.may_still_page()),
        other => panic!("not refused for want of the grant: {other:?}"),
    }
    // A publish after the refusal is the first frame the server reads.
    assert_eq!(
        attachment.publish(&publish("after", Urgency::Normal), WAIT, &mut never),
        Ok(())
    );
    assert_eq!(
        server.wait_reads(1, WAIT),
        vec![Read::Publish {
            channel: UTTERANCES.to_string(),
            text: "after".to_string(),
            urgency: Urgency::Normal,
        }]
    );
}

#[test]
fn an_alert_after_close_is_ended() {
    let server = granting();
    let attachment = attach(&server);
    attachment.close();
    assert_eq!(
        attachment.alert(&alert(Severity::Info, "t", "b"), WAIT, &mut never),
        Err(AlertFailure::Ended(End::Closed))
    );
}

#[test]
fn a_long_title_is_read_at_no_more_than_256_bytes() {
    let server = granting();
    let attachment = attach(&server);
    let title = "é".repeat(200);
    assert_eq!(
        attachment.alert(&alert(Severity::Info, &title, "b"), WAIT, &mut never),
        Ok(())
    );
    match &server.wait_reads(1, WAIT)[..] {
        [Read::Alert { title: read, .. }] => {
            assert!(read.len() <= 256, "{} bytes", read.len());
            assert!(read.starts_with("éé"), "{read}");
        }
        other => panic!("not one alert: {other:?}"),
    }
}

#[test]
fn an_alert_raised_in_a_reconnect_gap_never_reaches_the_next_attachment() {
    let server = granting();
    let attachment = attach(&server);
    recv_until(&attachment, |event| matches!(event, Event::Attached(_)));
    // Refused with a status the client retries, so the gap lasts until the
    // server accepts again.
    server.reject_from_now(503);
    server.drop_connections();
    recv_until(&attachment, |event| matches!(event, Event::Detached { .. }));
    match attachment.alert(&alert(Severity::Critical, "t", "gap"), WAIT, &mut never) {
        Err(failure @ AlertFailure::NotAttached) => assert!(!failure.may_still_page()),
        other => panic!("not refused for want of an attachment: {other:?}"),
    }
    server.accept_from_now();
    recv_until(&attachment, |event| matches!(event, Event::Attached(_)));
    assert_eq!(
        attachment.publish(&publish("after", Urgency::Normal), WAIT, &mut never),
        Ok(())
    );
    assert_eq!(
        server.wait_reads(1, WAIT),
        vec![Read::Publish {
            channel: UTTERANCES.to_string(),
            text: "after".to_string(),
            urgency: Urgency::Normal,
        }]
    );
}

/// A token file of `mode` holding `t0ken`, in `dir`.
fn token_file(dir: &Path, mode: u32) -> PathBuf {
    let path = dir.join("token");
    std::fs::write(&path, "t0ken\n").expect("the token file writes");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
        .expect("the token file chmods");
    path
}

#[test]
fn parameters_from_good_files_hold_the_token_and_the_certificates() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let token = token_file(dir.path(), 0o600);
    let ca = dir.path().join("ca.pem");
    std::fs::write(&ca, b"-----BEGIN CERTIFICATE-----\n").expect("the CA file writes");

    let params = Params::from_files(
        "wss://bus.example/remote/pod/ws".to_owned(),
        &token,
        "ident".to_owned(),
        Some(&ca),
        Duration::from_millis(1500),
    )
    .expect("parameters");
    assert_eq!(params.url, "wss://bus.example/remote/pod/ws");
    assert_eq!(params.token.expose(), "t0ken");
    assert_eq!(params.ident, "ident");
    assert_eq!(
        params.ca_pem.as_deref(),
        Some(&b"-----BEGIN CERTIFICATE-----\n"[..])
    );
    assert_eq!(params.first_attach, Duration::from_millis(1500));

    let without = Params::from_files(
        "ws://127.0.0.1:1/remote/pod/ws".to_owned(),
        &token,
        "ident".to_owned(),
        None,
        WAIT,
    )
    .expect("parameters");
    assert_eq!(without.ca_pem, None);
}

#[test]
fn parameters_refuse_a_token_file_other_accounts_can_write() {
    for (mode, shown) in [(0o646, "0646"), (0o664, "0664")] {
        let dir = tempfile::tempdir().expect("a temp dir");
        let token = token_file(dir.path(), mode);
        let refused = Params::from_files(
            "ws://127.0.0.1:1/remote/pod/ws".to_owned(),
            &token,
            "ident".to_owned(),
            None,
            WAIT,
        )
        .err()
        .expect("a refusal");
        assert!(
            matches!(refused, ParamsError::Token(SecretError::Mode { .. })),
            "{refused:?}"
        );
        let text = refused.to_string();
        assert!(
            text.starts_with("refusing token file") && text.contains(shown),
            "{text}"
        );
    }
}

#[test]
fn parameters_take_a_token_file_other_accounts_can_read() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let token = token_file(dir.path(), 0o644);
    let params = Params::from_files(
        "ws://127.0.0.1:1/remote/pod/ws".to_owned(),
        &token,
        "ident".to_owned(),
        None,
        WAIT,
    )
    .expect("parameters");
    assert_eq!(params.token.expose(), "t0ken");
}

#[test]
fn parameters_refuse_a_certificate_file_that_is_not_there() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let token = token_file(dir.path(), 0o600);
    let ca = dir.path().join("absent.pem");
    let refused = Params::from_files(
        "wss://bus.example/remote/pod/ws".to_owned(),
        &token,
        "ident".to_owned(),
        Some(&ca),
        WAIT,
    )
    .err()
    .expect("a refusal");
    assert!(
        matches!(&refused, ParamsError::CaFile { path, .. } if *path == ca),
        "{refused:?}"
    );
    assert!(
        refused
            .to_string()
            .starts_with(&format!("failed to read CA file {}: ", ca.display())),
        "{refused}"
    );
}
