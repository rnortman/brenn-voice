//! The carrier against a bus server bound on the loopback address.

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use brain_bus::{Answer, Budgets, Calls, Carrier, Reader, Received};
use brain_codec::{Answers, ContractChannels, ContractTerms, TurnRef, Utterance, Wake};
use brain_link::{Action, Lifetimes, Link, Outbound, Purpose, RouteChannels, Routes, Said};
use bus::{Body, CallFailure, End, Event, Hold, Publish, RecvFailure, Resume, Subscribed, Urgency};
use bus_attachment::{Attachment, Params};
use loopback_bus::{Delivery, PublishAnswer, Read, Script, Server};
use secret_file::{Posture, Secret};

const WAIT: Duration = Duration::from_secs(10);
const PUMP: Duration = Duration::from_millis(50);
const PUMPS: usize = 200;

const ROUTE: &str = "pod";
const UTTERANCES: &str = "brenn:pod.utterances";
const REPLIES: &str = "brenn:pod.replies";
const WAKE: &str = "brenn:pod.wake";
const HELP: &str = "brenn:pod.help";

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
        ident: "brain_bus test".to_string(),
        ca_pem: None,
        first_attach: Duration::from_secs(5),
    }
}

fn channels(wake: bool, contract: bool) -> RouteChannels {
    RouteChannels {
        utterances: UTTERANCES.to_owned(),
        replies: REPLIES.to_owned(),
        wake: wake.then(|| WAKE.to_owned()),
        contract: contract.then(|| HELP.to_owned()),
        announcements: None,
    }
}

/// A minute, default and most alike: the loopback bus stamps each publish as
/// it delivers.
fn lifetimes() -> Lifetimes {
    Lifetimes::new(Duration::from_secs(60), Duration::from_secs(60)).expect("valid lifetimes")
}

fn terms() -> ContractTerms {
    ContractTerms {
        poses: Vec::new(),
        motions: Vec::new(),
        continued_wait_s: 12,
        lifetime_s: 60,
        most_lifetime_s: 60,
        reports: false,
        volume: None,
        barge: None,
    }
}

/// A carrier for one route over a fresh attachment to `server`, with nothing
/// fed to its link.
fn carrier(server: &Server, channels: RouteChannels, budgets: Budgets) -> Carrier {
    let attachment = Attachment::attach(params(server.url()), &mut never).expect("an attachment");
    let routes =
        Routes::new(vec![(ROUTE.to_owned(), channels)], Vec::new()).expect("a route table");
    Carrier::new(
        Link::new(routes, lifetimes(), &terms(), None),
        Arc::new(attachment),
        budgets,
    )
}

/// Pumps until `done` holds of everything said so far, which `said` collects;
/// panics if [`PUMPS`] pumps pass first.
fn pump_until(carrier: &mut Carrier, said: &mut Vec<Said>, done: impl Fn(&[Said]) -> bool) {
    for _ in 0..PUMPS {
        carrier
            .pump(PUMP, &mut never, &mut |s| said.push(s))
            .expect("a pump that runs");
        if done(said) {
            return;
        }
    }
    panic!("not done within {PUMPS} pumps; said {said:?}");
}

fn count(said: &[Said], wanted: impl Fn(&Said) -> bool) -> usize {
    said.iter().filter(|s| wanted(s)).count()
}

fn is_listening(said: &Said) -> bool {
    matches!(said, Said::Listening { route, channel, .. } if route == ROUTE && channel == REPLIES)
}

/// Pumps until the replies channel is listening; everything said.
fn listening(carrier: &mut Carrier) -> Vec<Said> {
    let mut said = Vec::new();
    pump_until(carrier, &mut said, |said| said.iter().any(is_listening));
    said
}

fn subscribe_read() -> Read {
    Read::Subscribe {
        channel: REPLIES.to_owned(),
        push_depth: brain_link::REPLIES_PUSH_DEPTH,
        retain_depth: brain_link::REPLIES_RETAIN_DEPTH,
        resume: None,
    }
}

fn turn(token: &str) -> TurnRef {
    TurnRef::new(token).expect("a token")
}

fn utterance(token: &str) -> Utterance {
    Utterance::new(turn(token), "pod", "kitchen", "what time is it").expect("an utterance")
}

fn wake() -> Wake {
    Wake {
        pod: "pod".to_owned(),
    }
}

fn reply(text: &str, seq: u64) -> Delivery {
    Delivery {
        channel: REPLIES.to_owned(),
        body: Body::Text(text.to_owned()),
        label: format!("reply-{seq}"),
        seq,
        dropped: 0,
    }
}

#[test]
fn a_pump_subscribes_publishes_the_contract_and_reports_listening() {
    let server = Server::start(Script::default());
    let mut carrier = carrier(&server, channels(false, true), Budgets::default());

    let mut said = Vec::new();
    carrier
        .pump(PUMP, &mut never, &mut |s| said.push(s))
        .expect("a pump that runs");
    assert!(
        matches!(said.first(), Some(Said::Attached(facts)) if facts.protocol == 6),
        "the first pump says the first attachment: {said:?}"
    );
    let contract_published = |s: &Said| matches!(s, Said::ContractPublished { route, channel } if route == ROUTE && channel == HELP);
    pump_until(&mut carrier, &mut said, |said| {
        said.iter().any(is_listening) && said.iter().any(contract_published)
    });
    // A few more pumps, so that a second publish would have been said.
    for _ in 0..5 {
        carrier
            .pump(PUMP, &mut never, &mut |s| said.push(s))
            .expect("a pump that runs");
    }
    assert_eq!(count(&said, contract_published), 1, "said {said:?}");
    assert_eq!(count(&said, |s| matches!(s, Said::Attached(_))), 1);

    let document = brain_codec::contract(
        &ContractChannels {
            utterances: UTTERANCES.to_owned(),
            replies: REPLIES.to_owned(),
            wake: None,
            announcements: None,
        },
        &terms(),
    );
    let contract_read = Read::Publish {
        channel: HELP.to_owned(),
        text: document,
        urgency: Urgency::Low,
    };
    // The two calls run on threads of their own, so either may be read first.
    let reads = server.reads();
    assert_eq!(reads.len(), 2, "reads {reads:?}");
    assert!(reads.contains(&subscribe_read()), "reads {reads:?}");
    assert!(reads.contains(&contract_read), "reads {reads:?}");
}

#[test]
fn a_send_returns_before_its_answer_and_a_later_pump_says_the_outcome() {
    let server = Server::start(Script {
        publishes: vec![PublishAnswer::Silent, PublishAnswer::Ok],
        ..Script::default()
    });
    let budget = Duration::from_millis(500);
    let mut carrier = carrier(
        &server,
        channels(false, false),
        Budgets {
            publish: budget,
            subscribe: WAIT,
        },
    );
    listening(&mut carrier);

    let started = Instant::now();
    carrier
        .send(ROUTE, Outbound::Utterance(&utterance("t1")))
        .expect("a known route");
    assert!(
        started.elapsed() < budget,
        "the send waited {:?}",
        started.elapsed()
    );
    let reads = server.wait_reads(2, WAIT);
    assert_eq!(
        reads[1],
        Read::Publish {
            channel: UTTERANCES.to_owned(),
            text: utterance("t1").render(),
            urgency: Urgency::High,
        }
    );

    let mut said = Vec::new();
    pump_until(&mut carrier, &mut said, |said| {
        said.iter().any(|s| matches!(s, Said::SendFailed { .. }))
    });
    let failed = said
        .iter()
        .find(|s| matches!(s, Said::SendFailed { .. }))
        .expect("a send failed");
    assert_eq!(
        failed,
        &Said::SendFailed {
            route: ROUTE.to_owned(),
            channel: UTTERANCES.to_owned(),
            turn: turn("t1"),
            failure: CallFailure::TimedOut,
        }
    );
    assert!(CallFailure::TimedOut.may_have_landed());

    carrier
        .send(ROUTE, Outbound::Utterance(&utterance("t2")))
        .expect("a known route");
    let sent = Said::Sent {
        route: ROUTE.to_owned(),
        turn: turn("t2"),
    };
    pump_until(&mut carrier, &mut said, |said| said.contains(&sent));
}

#[test]
fn a_delivery_scripted_after_a_send_comes_out_as_a_reply() {
    let server = Server::start(Script::default());
    let mut carrier = carrier(&server, channels(false, false), Budgets::default());
    listening(&mut carrier);

    carrier
        .send(ROUTE, Outbound::Utterance(&utterance("t1")))
        .expect("a known route");
    server.wait_reads(2, WAIT);
    let id = server.deliver(&reply("<reply to=\"t1\"/>It is noon.", 1));

    let mut said = Vec::new();
    pump_until(&mut carrier, &mut said, |said| {
        said.iter().any(|s| matches!(s, Said::Reply { .. }))
    });
    let Some(Said::Reply {
        route,
        origin,
        reply,
        seq,
        dropped,
        ..
    }) = said.iter().find(|s| matches!(s, Said::Reply { .. }))
    else {
        unreachable!("a reply was said");
    };
    assert_eq!(route, ROUTE);
    assert_eq!(origin.channel, REPLIES);
    assert_eq!(reply.speech, "It is noon.");
    assert_eq!(reply.answers(), Answers::Named(&turn("t1")));
    assert_eq!(origin.message_id, id);
    assert_eq!((*seq, *dropped), (1, 0));
}

#[test]
fn the_server_dropping_and_returning_is_said_as_detached_attached_and_listening_again() {
    let server = Server::start(Script::default());
    let mut carrier = carrier(&server, channels(false, false), Budgets::default());
    let mut said = listening(&mut carrier);
    let before = said.len();

    server.drop_connections();
    let is_attached = |s: &Said| matches!(s, Said::Attached(_));
    pump_until(&mut carrier, &mut said, |said| {
        said[before..].iter().any(is_listening) && said[before..].iter().any(is_attached)
    });
    let after = &said[before..];
    let detached = after
        .iter()
        .position(|s| matches!(s, Said::Detached { .. }))
        .unwrap_or_else(|| panic!("no detach said: {after:?}"));
    let attached = after.iter().position(is_attached).expect("attached again");
    let listening = after
        .iter()
        .position(is_listening)
        .expect("listening again");
    // The attachment hands over subscription events ahead of the connection
    // state, so the resubscribe's `Listening` may come before the `Attached`.
    assert!(
        detached < attached && detached < listening,
        "said after the drop: {after:?}"
    );
}

#[test]
fn interrupted_ends_a_pump_with_nothing_said_as_ended() {
    let server = Server::start(Script::default());
    let mut carrier = carrier(&server, channels(false, false), Budgets::default());
    listening(&mut carrier);

    let mut said = Vec::new();
    assert_eq!(
        carrier.pump(WAIT, &mut || true, &mut |s| said.push(s)),
        Err(RecvFailure::Interrupted)
    );
    assert!(
        !said.iter().any(|s| matches!(s, Said::Ended(_))),
        "said {said:?}"
    );
    // Nothing ended: the carrier pumps on.
    carrier
        .pump(PUMP, &mut never, &mut |s| said.push(s))
        .expect("a pump that runs");
}

#[test]
fn an_attachment_closed_under_the_carrier_ends_a_pump_after_the_end_is_said() {
    let server = Server::start(Script::default());
    let attachment =
        Arc::new(Attachment::attach(params(server.url()), &mut never).expect("an attachment"));
    let routes = Routes::new(vec![(ROUTE.to_owned(), channels(false, false))], Vec::new())
        .expect("a route table");
    let mut carrier = Carrier::new(
        Link::new(routes, lifetimes(), &terms(), None),
        Arc::clone(&attachment),
        Budgets::default(),
    );
    listening(&mut carrier);

    attachment.close();
    for _ in 0..PUMPS {
        let mut said = Vec::new();
        match carrier.pump(PUMP, &mut never, &mut |s| said.push(s)) {
            Ok(()) => assert!(
                !said.iter().any(|s| matches!(s, Said::Ended(_))),
                "an end said by a pump that ran: {said:?}"
            ),
            Err(failure) => {
                assert_eq!(failure, RecvFailure::Ended(End::Closed));
                assert!(said.contains(&Said::Ended(End::Closed)), "said {said:?}");
                return;
            }
        }
    }
    panic!("no pump ended within {PUMPS} pumps");
}

#[test]
fn a_carrier_dropped_with_a_publish_unanswered_returns_within_a_second() {
    let server = Server::start(Script {
        publishes: vec![PublishAnswer::Silent],
        ..Script::default()
    });
    let mut carrier = carrier(&server, channels(false, false), Budgets::default());
    listening(&mut carrier);

    carrier
        .send(ROUTE, Outbound::Utterance(&utterance("t1")))
        .expect("a known route");
    server.wait_reads(2, WAIT);
    let started = Instant::now();
    drop(carrier);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the drop took {:?}",
        started.elapsed()
    );
}

#[test]
fn a_notice_publish_never_parks_the_event_pump() {
    let server = Server::start(Script {
        publishes: vec![PublishAnswer::Silent],
        ..Script::default()
    });
    let mut carrier = carrier(&server, channels(true, false), Budgets::default());
    listening(&mut carrier);

    // The server reads the wake publish and never answers it.
    carrier
        .send(ROUTE, Outbound::Wake(&wake()))
        .expect("a known route");
    let reads = server.wait_reads(2, WAIT);
    assert_eq!(
        reads[1],
        Read::Publish {
            channel: WAKE.to_owned(),
            text: wake().render(),
            urgency: Urgency::Low,
        }
    );

    server.deliver(&reply("still listening", 1));
    let mut said = Vec::new();
    pump_until(&mut carrier, &mut said, |said| {
        said.iter().any(|s| matches!(s, Said::Reply { .. }))
    });
    assert!(
        !said.iter().any(|s| matches!(s, Said::NoticeFailed { .. })),
        "the wake publish is still unanswered: {said:?}"
    );
}

fn attachment(server: &Server) -> Arc<Attachment> {
    Arc::new(Attachment::attach(params(server.url()), &mut never).expect("an attachment"))
}

/// Calls on `attachment` whose answers arrive on the returned receiver.
fn calls(attachment: &Arc<Attachment>, budgets: Budgets) -> (Calls, Receiver<Answer>) {
    let (answer, answers) = mpsc::channel();
    let calls = Calls::new(Arc::clone(attachment), budgets, move |a| {
        answer.send(a).expect("the test holds the receiver");
    });
    (calls, answers)
}

fn replies_hold() -> Hold {
    Hold {
        channel: REPLIES.to_owned(),
        push_depth: brain_link::REPLIES_PUSH_DEPTH,
        retain_depth: brain_link::REPLIES_RETAIN_DEPTH,
        resume: Resume::Resume,
    }
}

fn utterance_publish() -> (Publish, Purpose) {
    (
        Publish {
            channel: UTTERANCES.to_owned(),
            text: utterance("t1").render(),
            urgency: Urgency::High,
        },
        Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn("t1"),
        },
    )
}

#[test]
fn calls_hand_a_subscribe_s_and_a_publish_s_answer_to_the_closure() {
    let server = Server::start(Script {
        publishes: vec![PublishAnswer::Ok],
        ..Script::default()
    });
    let attachment = attachment(&server);
    let (mut calls, answers) = calls(&attachment, Budgets::default());

    calls.start(Action::Subscribe(replies_hold()));
    assert_eq!(
        answers.recv_timeout(WAIT),
        Ok(Answer::Subscribed {
            channel: REPLIES.to_owned(),
            answer: Ok(Subscribed::Open {
                replay_count: 0,
                gap: None
            }),
        })
    );

    let (publish, purpose) = utterance_publish();
    let started = Instant::now();
    calls.start(Action::Publish {
        publish: publish.clone(),
        purpose: purpose.clone(),
    });
    assert!(
        started.elapsed() < Duration::from_millis(100),
        "the start waited {:?}",
        started.elapsed()
    );
    assert_eq!(
        answers.recv_timeout(WAIT),
        Ok(Answer::Published {
            purpose,
            outcome: Ok(()),
        })
    );
    assert_eq!(
        server.reads()[1],
        Read::Publish {
            channel: publish.channel,
            text: publish.text,
            urgency: publish.urgency,
        }
    );
}

#[test]
fn dropped_calls_join_a_publish_in_flight_within_a_slice_and_hand_no_answer() {
    let server = Server::start(Script {
        publishes: vec![PublishAnswer::Silent],
        ..Script::default()
    });
    let attachment = attachment(&server);
    let (mut calls, answers) = calls(&attachment, Budgets::default());

    let (publish, purpose) = utterance_publish();
    calls.start(Action::Publish { publish, purpose });
    server.wait_reads(1, WAIT);
    let started = Instant::now();
    drop(calls);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the drop took {:?}",
        started.elapsed()
    );
    assert_eq!(answers.try_recv(), Err(mpsc::TryRecvError::Disconnected));
}

/// A reader on `attachment` whose handings arrive on the returned receiver.
fn reader(attachment: &Arc<Attachment>) -> (Reader, Receiver<Received>) {
    let (hand, handed) = mpsc::channel();
    let reader = Reader::start(Arc::clone(attachment), move |r| {
        // A test that has returned wants nothing more.
        let _ = hand.send(r);
    });
    (reader, handed)
}

/// The next handing that `wanted` holds of, every one before it collected
/// into `seen`; panics if [`WAIT`] passes first.
fn next_handed(
    handed: &Receiver<Received>,
    seen: &mut Vec<Received>,
    wanted: impl Fn(&Received) -> bool,
) -> Received {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .unwrap_or_else(|| panic!("nothing wanted within {WAIT:?}; handed {seen:?}"));
        let r = handed
            .recv_timeout(left)
            .unwrap_or_else(|e| panic!("{e}; handed {seen:?}"));
        if wanted(&r) {
            return r;
        }
        seen.push(r);
    }
}

#[test]
fn a_reader_hands_the_attachment_a_delivery_a_detach_and_the_attachment_again() {
    let server = Server::start(Script::default());
    let attachment = attachment(&server);
    let (_reader, handed) = reader(&attachment);

    let mut seen = Vec::new();
    let first = next_handed(&handed, &mut seen, |_| true);
    assert!(
        matches!(&first, Received::Event(Event::Attached(facts)) if facts.protocol == 6),
        "the first handing is the first attachment: {first:?}"
    );

    attachment
        .subscribe(&replies_hold(), WAIT, &mut never)
        .expect("the replies channel opens");
    let id = server.deliver(&reply("hello", 1));
    match next_handed(&handed, &mut seen, |r| {
        matches!(r, Received::Event(Event::Delivery(_)))
    }) {
        Received::Event(Event::Delivery(delivery)) => {
            assert_eq!(delivery.channel, REPLIES);
            assert_eq!(delivery.body, Body::Text("hello".to_owned()));
            assert_eq!(delivery.message_id, id);
        }
        other => unreachable!("a delivery was wanted: {other:?}"),
    }

    server.drop_connections();
    next_handed(&handed, &mut seen, |r| {
        matches!(r, Received::Event(Event::Detached { .. }))
    });
    next_handed(&handed, &mut seen, |r| {
        matches!(r, Received::Event(Event::Attached(_)))
    });
    assert!(
        !seen.iter().any(|r| matches!(r, Received::Ended(_))),
        "handed {seen:?}"
    );
}

#[test]
fn a_reader_hands_the_end_once_when_the_server_rejects_the_credential() {
    let server = Server::start(Script::default());
    let attachment = attachment(&server);
    let (reader, handed) = reader(&attachment);
    let mut seen = Vec::new();
    next_handed(&handed, &mut seen, |r| {
        matches!(r, Received::Event(Event::Attached(_)))
    });

    server.reject_from_now(401);
    server.drop_connections();
    let end = next_handed(&handed, &mut seen, |r| matches!(r, Received::Ended(_)));
    assert_eq!(
        end,
        Received::Ended(End::CredentialRejected { status: 401 })
    );
    // The thread returned after the end, so the drop finds it done and the
    // closure, with its sender, is gone.
    drop(reader);
    assert_eq!(handed.try_recv(), Err(mpsc::TryRecvError::Disconnected));
}

#[test]
fn a_dropped_reader_returns_within_a_slice_and_hands_no_end() {
    let server = Server::start(Script::default());
    let attachment = attachment(&server);
    let (reader, handed) = reader(&attachment);
    let mut seen = Vec::new();
    next_handed(&handed, &mut seen, |r| {
        matches!(r, Received::Event(Event::Attached(_)))
    });

    let started = Instant::now();
    drop(reader);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "the drop took {:?}",
        started.elapsed()
    );
    seen.extend(handed.try_iter());
    assert!(
        !seen.iter().any(|r| matches!(r, Received::Ended(_))),
        "handed {seen:?}"
    );
}
