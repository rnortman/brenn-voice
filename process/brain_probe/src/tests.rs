//! The probe against a bus server bound on the loopback address.

use std::ffi::OsString;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use brain_codec::{TurnRef, Utterance, Wake};
use bus::{Body, Refusal, Subscribed, Urgency};
use loopback_bus::{Delivery, PublishAnswer, Read, Script, Server};
use serde_json::Value;

use super::run;

const WAIT: Duration = Duration::from_secs(10);
const UTTERANCES: &str = "brenn:pod.utterances";
const REPLIES: &str = "brenn:pod.replies";
const WAKE: &str = "brenn:pod.wake";
const HELP: &str = "brenn:pod.help";

fn never() -> bool {
    false
}

/// A token file of `mode` in a directory kept alive by the returned guard.
fn token_file(mode: u32) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join("token");
    std::fs::write(&path, "t0ken\n").expect("the token file writes");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
        .expect("the token file chmods");
    (dir, path)
}

fn args(url: &str, token: &Path, mode: &str) -> Vec<OsString> {
    let mut words: Vec<OsString> = [
        "--url",
        url,
        "--ident",
        "brain_probe test",
        "--first-attach-ms",
        "5000",
        "--token-file",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    words.push(token.as_os_str().to_owned());
    words.extend(mode.split_whitespace().map(OsString::from));
    words
}

/// The probe run on `words` with `interrupted`: its status, its stdout's
/// lines as JSON, and its stderr.
fn probe(words: &[OsString], interrupted: &mut dyn FnMut() -> bool) -> (u8, Vec<Value>, String) {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let status = run(words, &mut out, &mut err, interrupted);
    let lines = String::from_utf8(out)
        .expect("lines are UTF-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("a line is JSON"))
        .collect();
    (
        status,
        lines,
        String::from_utf8(err).expect("stderr is UTF-8"),
    )
}

fn events(lines: &[Value]) -> Vec<&str> {
    lines
        .iter()
        .map(|line| line["event"].as_str().expect("a line names its event"))
        .collect()
}

#[test]
fn a_token_file_of_mode_0644_is_refused_before_anything_is_dialled() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
    listener.set_nonblocking(true).expect("non-blocking");
    let url = format!("ws://{}/ws", listener.local_addr().expect("an address"));
    let (_dir, token) = token_file(0o644);

    let (status, lines, err) = probe(&args(&url, &token, "--attach-only"), &mut never);

    assert_eq!(status, 1);
    assert!(lines.is_empty(), "lines {lines:?}");
    assert!(
        err.starts_with("brain_probe: refusing token file") && err.contains("0644"),
        "stderr {err:?}"
    );
    assert!(
        matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "something was dialled"
    );
}

#[test]
fn a_command_line_not_understood_exits_1_with_the_usage() {
    let (status, lines, err) = probe(&[OsString::from("--attach-only")], &mut never);
    assert_eq!(status, 1);
    assert!(lines.is_empty());
    assert!(
        err.starts_with("brain_probe: --url is required\nusage: brain_probe"),
        "stderr {err:?}"
    );
}

#[test]
fn attach_only_writes_the_attached_line_with_the_servers_facts() {
    let server = Server::start(Script {
        session: "probe-session".to_owned(),
        max_body_bytes: 4096,
        alert_granted: true,
        ..Script::default()
    });
    let (_dir, token) = token_file(0o600);

    let (status, lines, err) = probe(&args(server.url(), &token, "--attach-only"), &mut never);

    assert_eq!(status, 0, "stderr {err:?}");
    assert_eq!(events(&lines), ["brenn_attached"]);
    let line = &lines[0];
    assert_eq!(line["session"], "probe-session");
    assert_eq!(line["protocol"], 6);
    assert_eq!(line["max_body_bytes"], 4096);
    assert_eq!(line["alert_granted"], true);
    assert!(server.reads().is_empty(), "reads {:?}", server.reads());
}

#[test]
fn a_server_that_rejects_the_token_ends_attach_only_with_status_1() {
    let server = Server::start(Script {
        reject: Some(401),
        ..Script::default()
    });
    let (_dir, token) = token_file(0o600);

    let (status, lines, err) = probe(&args(server.url(), &token, "--attach-only"), &mut never);

    assert_eq!(status, 1);
    assert!(lines.is_empty(), "lines {lines:?}");
    assert!(
        err.starts_with(&format!("brain_probe: attaching to {}: ", server.url())),
        "stderr {err:?}"
    );
}

const SAY: &str = "--say what-time-is-it --route pod --utterances brenn:pod.utterances \
     --replies brenn:pod.replies --wake brenn:pod.wake --contract brenn:pod.help \
     --pod pod0 --room kitchen --turn t1";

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
fn say_sends_the_contract_a_wake_and_the_utterance_and_ends_on_a_reply_that_is_not_continued() {
    let server = Server::start(Script::default());
    let (_dir, token) = token_file(0o600);
    let words = args(server.url(), &token, &format!("{SAY} --wait-ms 10000"));
    let running = thread::spawn(move || probe(&words, &mut never));

    // The subscribe, the contract, the wake and the utterance; the first two
    // and the last two each run on threads of their own.
    let reads = server.wait_reads(4, WAIT);
    let utterance = Utterance::new(
        TurnRef::new("t1").expect("a token"),
        "pod0",
        "kitchen",
        "what-time-is-it",
    )
    .expect("an utterance");
    assert!(
        reads.contains(&Read::Subscribe {
            channel: REPLIES.to_owned(),
            push_depth: brain_link::REPLIES_PUSH_DEPTH,
            retain_depth: brain_link::REPLIES_RETAIN_DEPTH,
            resume: None,
        }),
        "reads {reads:?}"
    );
    assert!(
        reads.iter().any(|read| matches!(
            read,
            Read::Publish { channel, urgency: Urgency::Low, text }
                if channel == HELP && text.contains(UTTERANCES) && text.contains(REPLIES)
        )),
        "reads {reads:?}"
    );
    assert!(
        reads.contains(&Read::Publish {
            channel: WAKE.to_owned(),
            text: Wake {
                pod: "pod0".to_owned()
            }
            .render(),
            urgency: Urgency::Low,
        }),
        "reads {reads:?}"
    );
    assert!(
        reads.contains(&Read::Publish {
            channel: UTTERANCES.to_owned(),
            text: utterance.render(),
            urgency: Urgency::High,
        }),
        "reads {reads:?}"
    );

    server.deliver(&reply("<reply to=\"t1\"/>It is<continued/>", 1));
    server.deliver(&reply("noon.", 2));
    let (status, lines, err) = running.join().expect("the probe returns");

    assert_eq!(status, 0, "stderr {err:?}");
    let events = events(&lines);
    assert_eq!(events.first(), Some(&"brenn_attached"), "{events:?}");
    assert!(events.contains(&"brenn_subscribed"), "{events:?}");
    let replies: Vec<&Value> = lines
        .iter()
        .filter(|line| line["event"] == "brenn_reply")
        .collect();
    assert_eq!(replies.len(), 2, "lines {lines:?}");
    assert_eq!(replies[0]["speech"], "It is");
    assert_eq!(replies[0]["answers"], "t1");
    assert_eq!(replies[0]["seq"], 1);
    let marks: Vec<&str> = replies[0]["marks"]
        .as_array()
        .expect("marks")
        .iter()
        .map(|mark| mark["mark"].as_str().expect("a mark's kind"))
        .collect();
    assert_eq!(marks, ["reply", "continued"]);
    assert_eq!(replies[1]["speech"], "noon.");
    assert_eq!(replies[1]["answers"], Value::Null);
    assert_eq!(replies[1]["seq"], 2);
    assert_eq!(events.last(), Some(&"brenn_reply"), "{events:?}");
}

#[test]
fn say_exits_1_when_no_reply_comes_within_the_wait() {
    let server = Server::start(Script::default());
    let (_dir, token) = token_file(0o600);

    let (status, lines, err) = probe(
        &args(server.url(), &token, &format!("{SAY} --wait-ms 300")),
        &mut never,
    );

    assert_eq!(status, 1);
    assert_eq!(
        err,
        "brain_probe: no reply that is not continued within 300 ms of the last\n"
    );
    assert!(events(&lines).contains(&"brenn_subscribed"), "{lines:?}");
}

#[test]
fn say_exits_1_when_the_utterance_publish_fails() {
    // The contract's, the wake's and the utterance's publishes are each
    // refused, in whichever order they are read.
    let server = Server::start(Script {
        publishes: vec![
            PublishAnswer::Refused(Refusal::Failed),
            PublishAnswer::Refused(Refusal::Failed),
            PublishAnswer::Refused(Refusal::Failed),
        ],
        ..Script::default()
    });
    let (_dir, token) = token_file(0o600);

    let (status, lines, err) = probe(
        &args(server.url(), &token, &format!("{SAY} --wait-ms 10000")),
        &mut never,
    );

    assert_eq!(status, 1, "lines {lines:?}");
    assert_eq!(
        err,
        "brain_probe: the utterance's publish failed: the peer accepted the frame but the \
         publish failed\n"
    );
    assert!(
        events(&lines).contains(&"brenn_utterance_publish_failed"),
        "{lines:?}"
    );
}

#[test]
fn say_exits_1_when_the_replies_channel_is_not_listening_within_the_wait() {
    let server = Server::start(Script {
        subscribes: vec![Subscribed::Unavailable],
        ..Script::default()
    });
    let (_dir, token) = token_file(0o600);

    let (status, lines, err) = probe(
        &args(server.url(), &token, &format!("{SAY} --wait-ms 300")),
        &mut never,
    );

    assert_eq!(status, 1, "lines {lines:?}");
    assert_eq!(
        err,
        "brain_probe: brenn:pod.replies was not listening within 300 ms\n"
    );
    let events = events(&lines);
    assert!(events.contains(&"brenn_channel_unavailable"), "{events:?}");
    assert!(!events.contains(&"brenn_subscribed"), "{events:?}");
    let reads = server.reads();
    assert!(
        !reads.iter().any(|read| matches!(
            read,
            Read::Publish { channel, .. } if channel == UTTERANCES || channel == WAKE
        )),
        "reads {reads:?}"
    );
}

#[test]
fn a_continued_reply_restarts_the_wait() {
    // A wait of two seconds: the continued reply comes one second in, and the
    // final one half a second after the first wait has run out, which only a
    // wait restarted by the continued reply still covers.
    let server = Server::start(Script::default());
    let (_dir, token) = token_file(0o600);
    let words = args(server.url(), &token, &format!("{SAY} --wait-ms 2000"));
    let running = thread::spawn(move || probe(&words, &mut never));

    // The utterance has been read, so the probe's wait for a reply began.
    server.wait_reads(4, WAIT);
    thread::sleep(Duration::from_millis(1000));
    server.deliver(&reply("<reply to=\"t1\"/>It is<continued/>", 1));
    thread::sleep(Duration::from_millis(1500));
    server.deliver(&reply("noon.", 2));
    let (status, lines, err) = running.join().expect("the probe returns");

    assert_eq!(status, 0, "stderr {err:?}");
    let replies = lines
        .iter()
        .filter(|line| line["event"] == "brenn_reply")
        .count();
    assert_eq!(replies, 2, "lines {lines:?}");
}

#[test]
fn the_stop_signal_ends_say_with_status_1_saying_so() {
    let server = Server::start(Script::default());
    let (_dir, token) = token_file(0o600);
    let words = args(server.url(), &token, &format!("{SAY} --wait-ms 10000"));
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    let running = thread::spawn(move || probe(&words, &mut || stopped.load(Ordering::SeqCst)));

    // The utterance has been read, so the probe is pumping for its reply.
    server.wait_reads(4, WAIT);
    stop.store(true, Ordering::SeqCst);
    let (status, lines, err) = running.join().expect("the probe returns");

    assert_eq!(status, 1, "lines {lines:?}");
    assert_eq!(err, "brain_probe: stopped by the stop signal\n");
    let events = events(&lines);
    assert_eq!(events.first(), Some(&"brenn_attached"), "{events:?}");
    assert!(events.contains(&"brenn_subscribed"), "{events:?}");
    assert!(!events.contains(&"brenn_reply"), "{events:?}");
}

#[test]
fn the_stop_signal_while_attaching_ends_with_status_1_saying_so() {
    let server = Server::start(Script::default());
    let (_dir, token) = token_file(0o600);

    let (status, lines, err) = probe(
        &args(server.url(), &token, &format!("{SAY} --wait-ms 10000")),
        &mut || true,
    );

    assert_eq!(status, 1);
    assert_eq!(err, "brain_probe: stopped by the stop signal\n");
    assert!(lines.is_empty(), "lines {lines:?}");
    assert!(server.reads().is_empty(), "reads {:?}", server.reads());
}

#[test]
fn publish_reaches_the_server_with_its_channel_text_and_urgency() {
    let server = Server::start(Script::default());
    let (_dir, token) = token_file(0o600);

    let (status, lines, err) = probe(
        &args(
            server.url(),
            &token,
            "--publish brenn:pod.replies --text noon. --urgency very-low",
        ),
        &mut never,
    );

    assert_eq!(status, 0, "stderr {err:?}");
    assert_eq!(events(&lines), ["brenn_attached", "published"]);
    assert_eq!(lines[1]["channel"], REPLIES);
    assert_eq!(
        server.reads(),
        [Read::Publish {
            channel: REPLIES.to_owned(),
            text: "noon.".to_owned(),
            urgency: Urgency::VeryLow,
        }]
    );
}

#[test]
fn a_refused_publish_exits_1_saying_it_did_not_land() {
    let server = Server::start(Script {
        publishes: vec![PublishAnswer::Refused(Refusal::RateLimited)],
        ..Script::default()
    });
    let (_dir, token) = token_file(0o600);

    let (status, _, err) = probe(
        &args(
            server.url(),
            &token,
            "--publish brenn:pod.replies --text noon. --urgency low",
        ),
        &mut never,
    );

    assert_eq!(status, 1);
    assert_eq!(
        err,
        "brain_probe: the publish on brenn:pod.replies failed: the peer rate-limited the \
         publish; it did not land\n"
    );
}
