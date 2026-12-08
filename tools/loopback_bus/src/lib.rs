//! A bus server on the loopback address for a test of a bus client. It accepts
//! websocket upgrades on a thread of its own, runs each connection on a thread
//! of its own, speaks attach protocol 6 through brenn's own codec, answers as
//! its [`Script`] says, and keeps everything it read until it is dropped.
//!
//! Its interface is `//sansio/bus` values and plain text, so a test that uses
//! it names no type of brenn's. Every envelope it delivers is
//! `brenn_envelope::testutils::fixture_envelope`'s, sent by [`SENDER`], never
//! parked for later, and stamped as published at the host's wall clock when
//! [`Server::deliver`] is called.
//!
//! Clocks: the server reads the host's wall clock once per
//! [`Server::deliver`], for the envelope's publish stamp, so a client that
//! reads the same wall clock sees a message milliseconds old. It reads no
//! other clock beyond the waits its callers bound; it advertises a heartbeat
//! of an hour and sends none, so no client's liveness window passes within a
//! test.

use std::collections::VecDeque;
use std::io::ErrorKind;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use brenn_attach_proto::{
    AlertSeverity, ClientFrame, Codec, Cursor, DeliverRow, GapInfo, GapReason, HelloRead,
    MessageBody, PublishOutcome, ServerFrame, SubscribeOutcome, Urgency as WireUrgency,
    VersionRange, WireMessage, encode_server_hello, negotiate, read_client_hello,
};
use brenn_envelope::testutils::fixture_envelope;
use bus::{Body, Gap, Refusal, Severity, Subscribed, Urgency};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::{Message, WebSocket};

/// The one protocol version this server speaks.
pub const PROTOCOL: u32 = 6;

/// The heartbeat the welcome advertises, in seconds. No heartbeat is sent.
pub const HEARTBEAT_SECS: u32 = 3600;

/// The sender of every delivered envelope.
pub const SENDER: &str = "fixture";

/// How the server answers one publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublishAnswer {
    Ok,
    Refused(Refusal),
    /// No answer: the publish is read and left unanswered.
    Silent,
}

/// What the server does, fixed when it starts.
#[derive(Debug, Clone)]
pub struct Script {
    /// Refuse every upgrade with this HTTP status.
    pub reject: Option<u16>,
    /// The welcome's session id.
    pub session: String,
    /// The welcome's body cap.
    pub max_body_bytes: u64,
    /// The welcome's alert grant.
    pub alert_granted: bool,
    /// Answers to subscribes, taken in the order the subscribes are read
    /// across every connection; once they run out, every subscribe is opened
    /// with nothing to replay and no gap.
    pub subscribes: Vec<Subscribed>,
    /// Answers to publishes, taken likewise; once they run out, every
    /// publish is answered `Ok`.
    pub publishes: Vec<PublishAnswer>,
}

impl Default for Script {
    fn default() -> Script {
        Script {
            reject: None,
            session: "loopback-session".to_string(),
            max_body_bytes: 65_536,
            alert_granted: false,
            subscribes: Vec::new(),
            publishes: Vec::new(),
        }
    }
}

/// One frame the server read from a client, after the handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    Subscribe {
        channel: String,
        push_depth: u64,
        retain_depth: u64,
        /// The cursor the client presented, as its text.
        resume: Option<String>,
    },
    Unsubscribe {
        channel: String,
    },
    Publish {
        channel: String,
        text: String,
        urgency: Urgency,
    },
    /// An operator alert with no attribution. Answered with nothing, as the
    /// server answers one; the grant is not checked here.
    Alert {
        severity: Severity,
        title: String,
        body: String,
    },
    /// A frame this server has no script for; the connection is dropped.
    Unexpected {
        frame: String,
    },
}

/// One message to deliver on a channel the client holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub channel: String,
    pub body: Body,
    /// A label the message's id is derived from; equal labels, equal ids.
    pub label: String,
    /// The row's place in its span. The client refuses one that does not
    /// exceed the last it accepted in the span.
    pub seq: u64,
    pub dropped: u64,
}

enum Command {
    Deliver(ServerFrame),
    Drop,
}

/// What a connection answers its handshake with: the script without its
/// refusal and its answer queues, which [`Shared`] holds.
#[derive(Clone)]
struct Handshake {
    session: String,
    max_body_bytes: u64,
    alert_granted: bool,
}

#[derive(Default)]
struct Shared {
    /// The HTTP status every upgrade from now on is refused with.
    reject: Option<u16>,
    reads: Vec<Read>,
    /// Upgrades accepted, rejected ones not counted.
    attachments: usize,
    /// Each connection from just before its welcome is sent, by its place
    /// among the attachments.
    live: Vec<(usize, Sender<Command>)>,
    subscribes: VecDeque<Subscribed>,
    publishes: VecDeque<PublishAnswer>,
}

struct State {
    shared: Mutex<Shared>,
    changed: Condvar,
    stop: AtomicBool,
}

impl State {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn record(&self, read: Read) {
        self.lock().reads.push(read);
        self.changed.notify_all();
    }
}

/// A bus server bound on `127.0.0.1` at a port the system chose. Dropped, it
/// stops taking connections, drops every connection it holds and joins its
/// threads: a client then finds nothing listening.
pub struct Server {
    url: String,
    state: Arc<State>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// The server started, answering by `script`.
    pub fn start(script: Script) -> Server {
        let Script {
            reject,
            session,
            max_body_bytes,
            alert_granted,
            subscribes,
            publishes,
        } = script;
        let handshake = Handshake {
            session,
            max_body_bytes,
            alert_granted,
        };
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the loopback address");
        listener
            .set_nonblocking(true)
            .expect("a listener that does not block");
        let url = format!(
            "ws://{}/remote/loopback/ws",
            listener.local_addr().expect("the bound address")
        );
        let state = Arc::new(State {
            shared: Mutex::new(Shared {
                reject,
                subscribes: subscribes.into(),
                publishes: publishes.into(),
                ..Shared::default()
            }),
            changed: Condvar::new(),
            stop: AtomicBool::new(false),
        });
        let accepting = Arc::clone(&state);
        let thread = thread::spawn(move || accept_loop(&listener, &handshake, &accepting));
        Server {
            url,
            state,
            thread: Some(thread),
        }
    }

    /// The URL a client dials, `ws://127.0.0.1:<port>/remote/loopback/ws`.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Every frame read so far, in the order read.
    pub fn reads(&self) -> Vec<Read> {
        self.state.lock().reads.clone()
    }

    /// Every frame read, once at least `count` have been; panics if `within`
    /// passes first.
    pub fn wait_reads(&self, count: usize, within: Duration) -> Vec<Read> {
        self.wait(within, |shared| shared.reads.len() >= count, "reads")
            .reads
            .clone()
    }

    /// Returns once at least `count` upgrades have been accepted; panics if
    /// `within` passes first.
    pub fn wait_attachments(&self, count: usize, within: Duration) {
        drop(self.wait(within, |shared| shared.attachments >= count, "attachments"));
    }

    /// Deliver one message on every live connection; the message's id, in
    /// hyphenated text. A connection is live before its welcome is sent, so a
    /// client that has attached is reached, and the message follows the
    /// welcome. The message is stamped as published at the host's wall clock
    /// read once in this call, the same stamp on every connection.
    pub fn deliver(&self, delivery: &Delivery) -> String {
        let body = match &delivery.body {
            Body::Text(text) => MessageBody::text(text.as_str()),
            Body::Other {
                content_type,
                bytes,
            } => MessageBody::from_parts(content_type.as_deref(), bytes)
                .expect("a body brenn accepts"),
        };
        let mut envelope = fixture_envelope(&delivery.channel, &delivery.label, body);
        envelope.publish_ts = SystemTime::now().into();
        let id = envelope.message_id.hyphenated().to_string();
        let frame = ServerFrame::Deliver {
            channel: delivery.channel.clone(),
            rows: vec![DeliverRow {
                envelope,
                seq: delivery.seq,
                cursor: cursor(delivery.seq),
                dropped: delivery.dropped,
            }],
        };
        self.send(|| Command::Deliver(frame.clone()));
        id
    }

    /// Drop every live connection without a close frame, a client that has
    /// attached included. The server keeps listening.
    pub fn drop_connections(&self) {
        self.send(|| Command::Drop);
    }

    /// Refuse every upgrade from now on with HTTP `status`, as
    /// [`Script::reject`] does from the start. Connections already attached
    /// are kept.
    pub fn reject_from_now(&self, status: u16) {
        self.state.lock().reject = Some(status);
    }

    /// Accept every upgrade from now on, undoing [`Server::reject_from_now`]
    /// and [`Script::reject`].
    pub fn accept_from_now(&self) {
        self.state.lock().reject = None;
    }

    fn send(&self, command: impl Fn() -> Command) {
        let live = self.state.lock().live.clone();
        assert!(!live.is_empty(), "loopback_bus: no live connection");
        for (_, connection) in live {
            // A connection that ended meanwhile has nothing to be told.
            let _ = connection.send(command());
        }
    }

    fn wait(
        &self,
        within: Duration,
        done: impl Fn(&Shared) -> bool,
        what: &str,
    ) -> MutexGuard<'_, Shared> {
        let deadline = Instant::now() + within;
        let mut shared = self.state.lock();
        while !done(&shared) {
            let left = deadline
                .checked_duration_since(Instant::now())
                .unwrap_or_else(|| {
                    panic!(
                        "loopback_bus: waited {within:?} for {what}; reads {:?}, attachments {}",
                        shared.reads, shared.attachments
                    )
                });
            shared = self
                .state
                .changed
                .wait_timeout(shared, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        shared
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            // A panic on the server's side fails the test that started it.
            thread.join().expect("the server's thread");
        }
    }
}

/// The cursor `loopback-<seq>`. The type has no constructor: a subscribe frame
/// presenting it is composed as text and read through the codec, so a change
/// of the wire fails here and not in a test's reading of it.
fn cursor(seq: u64) -> Cursor {
    let text = serde_json::json!({
        "type": "Subscribe",
        "channel": "brenn:cursor",
        "push_depth": 1,
        "retain_depth": 0,
        "resume": format!("loopback-{seq}"),
    })
    .to_string();
    match Codec::negotiated(PROTOCOL).decode_client(WireMessage::Text(text)) {
        Ok(ClientFrame::Subscribe {
            resume: Some(cursor),
            ..
        }) => cursor,
        other => panic!("a subscribe presenting a cursor, read as {other:?}"),
    }
}

/// A cursor's text, read from a subscribe frame presenting it as the codec
/// writes one.
fn cursor_text(cursor: &Cursor) -> String {
    let subscribe = ClientFrame::Subscribe {
        channel: "brenn:cursor".to_string(),
        push_depth: 1,
        retain_depth: 0,
        resume: Some(cursor.clone()),
    };
    let WireMessage::Text(text) = Codec::negotiated(PROTOCOL).encode_client(&subscribe) else {
        panic!("a subscribe written as anything but text");
    };
    let frame: serde_json::Value = serde_json::from_str(&text).expect("a subscribe as JSON");
    match &frame["resume"] {
        serde_json::Value::String(text) => text.clone(),
        other => panic!("a resume claim that is not text: {other}"),
    }
}

fn accept_loop(listener: &TcpListener, handshake: &Handshake, state: &Arc<State>) {
    let mut connections = Vec::new();
    while !state.stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                stream
                    .set_nonblocking(false)
                    .expect("a connection that blocks");
                let handshake = handshake.clone();
                let state = Arc::clone(state);
                connections.push(thread::spawn(move || {
                    connection(stream, &handshake, &state)
                }));
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("accept: {e}"),
        }
    }
    for connection in connections {
        connection.join().expect("a connection's thread");
    }
}

fn connection(stream: TcpStream, handshake: &Handshake, state: &State) {
    let reject = state.lock().reject;
    let upgrade = tungstenite::accept_hdr(stream, |_: &Request, response: Response| match reject {
        Some(status) => {
            let mut refusal = ErrorResponse::new(Some("refused by script".to_string()));
            *refusal.status_mut() =
                tungstenite::http::StatusCode::from_u16(status).expect("an HTTP status");
            Err(refusal)
        }
        None => Ok(response),
    });
    let Ok(mut ws) = upgrade else {
        return;
    };
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(10)))
        .expect("a read timeout");

    let ours = VersionRange::exactly(PROTOCOL);
    if send(&mut ws, encode_server_hello(ours, "loopback_bus")).is_err() {
        return;
    }
    let theirs = loop {
        match next(&mut ws, state) {
            Next::Message(message) => match read_client_hello(&message) {
                HelloRead::Hello { versions, .. } => break versions,
                HelloRead::NotHello { .. } | HelloRead::Unparseable { .. } => return,
            },
            Next::Idle => {}
            Next::Closed => return,
        }
    };
    let Some(version) = negotiate(ours, theirs) else {
        return;
    };
    let codec = Codec::negotiated(version);
    let welcome = ServerFrame::Welcome {
        version,
        participant_id: "loopback".to_string(),
        session_id: handshake.session.clone(),
        heartbeat_secs: HEARTBEAT_SECS,
        max_body_bytes: handshake.max_body_bytes,
        max_frame_bytes: codec.max_client_frame_bytes(
            usize::try_from(handshake.max_body_bytes).expect("a body cap that fits"),
        ) as u64,
        alert_granted: handshake.alert_granted,
        blobs: None,
    };

    // Live and counted before the welcome goes out, so a client that has read
    // it finds the connection reachable. A command sent meanwhile waits in the
    // inbox, which `serve` drains only after the welcome.
    let (commands, inbox) = mpsc::channel();
    let id = {
        let mut shared = state.lock();
        shared.attachments += 1;
        let id = shared.attachments;
        shared.live.push((id, commands));
        id
    };
    state.changed.notify_all();
    if send(&mut ws, codec.encode_server(&welcome)).is_ok() {
        serve(&mut ws, codec, &inbox, state);
    }
    state.lock().live.retain(|(live, _)| *live != id);
    // The connection ends without a close frame: a drop, as the client sees it.
    let _ = ws.get_ref().shutdown(Shutdown::Both);
}

fn serve(ws: &mut WebSocket<TcpStream>, codec: Codec, inbox: &Receiver<Command>, state: &State) {
    loop {
        loop {
            match inbox.try_recv() {
                Ok(Command::Deliver(frame)) => {
                    if send(ws, codec.encode_server(&frame)).is_err() {
                        return;
                    }
                }
                Ok(Command::Drop) | Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) => break,
            }
        }
        let message = match next(ws, state) {
            Next::Message(message) => message,
            Next::Idle => continue,
            Next::Closed => return,
        };
        let frame = match codec.decode_client(message) {
            Ok(frame) => frame,
            Err(error) => {
                state.record(Read::Unexpected {
                    frame: format!("undecodable: {error}"),
                });
                return;
            }
        };
        let answer = match frame {
            ClientFrame::Subscribe {
                channel,
                push_depth,
                retain_depth,
                resume,
            } => {
                let answer = state
                    .lock()
                    .subscribes
                    .pop_front()
                    .unwrap_or(Subscribed::Open {
                        replay_count: 0,
                        gap: None,
                    });
                state.record(Read::Subscribe {
                    channel: channel.clone(),
                    push_depth,
                    retain_depth,
                    resume: resume.map(|cursor| cursor_text(&cursor)),
                });
                Some(subscribe_result(channel, &answer))
            }
            ClientFrame::Unsubscribe { channel } => {
                state.record(Read::Unsubscribe { channel });
                None
            }
            ClientFrame::Publish {
                channel,
                attribution: None,
                body,
                urgency,
                correlation,
                attachments,
            } if attachments.is_empty() && body.is_text() => {
                let answer = state
                    .lock()
                    .publishes
                    .pop_front()
                    .unwrap_or(PublishAnswer::Ok);
                state.record(Read::Publish {
                    channel,
                    text: body.as_text().expect("a text body").to_string(),
                    urgency: urgency_of(urgency),
                });
                match (answer, correlation) {
                    (PublishAnswer::Silent, _) | (_, None) => None,
                    (PublishAnswer::Ok, correlation) => Some(ServerFrame::PublishResult {
                        correlation,
                        outcome: PublishOutcome::Ok,
                    }),
                    (PublishAnswer::Refused(refusal), correlation) => {
                        Some(ServerFrame::PublishResult {
                            correlation,
                            outcome: refused(refusal),
                        })
                    }
                }
            }
            ClientFrame::Alert {
                attribution: None,
                severity,
                title,
                body,
            } => {
                state.record(Read::Alert {
                    severity: severity_of(severity),
                    title,
                    body,
                });
                None
            }
            other => {
                state.record(Read::Unexpected {
                    frame: format!("{other:?}"),
                });
                return;
            }
        };
        if let Some(frame) = answer
            && send(ws, codec.encode_server(&frame)).is_err()
        {
            return;
        }
    }
}

enum Next {
    Message(WireMessage),
    /// Nothing arrived within the read timeout.
    Idle,
    /// The client closed, the socket failed, or the server is stopping.
    Closed,
}

fn next(ws: &mut WebSocket<TcpStream>, state: &State) -> Next {
    if state.stop.load(Ordering::Acquire) {
        return Next::Closed;
    }
    match ws.read() {
        Ok(Message::Text(text)) => Next::Message(WireMessage::Text(text.to_string())),
        Ok(Message::Binary(bytes)) => Next::Message(WireMessage::Binary(bytes.to_vec())),
        Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => Next::Idle,
        Ok(Message::Close(_)) => Next::Closed,
        Err(tungstenite::Error::Io(e))
            if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
        {
            Next::Idle
        }
        Err(_) => Next::Closed,
    }
}

fn send(ws: &mut WebSocket<TcpStream>, message: WireMessage) -> Result<(), tungstenite::Error> {
    let message = match message {
        WireMessage::Text(text) => Message::Text(text.into()),
        WireMessage::Binary(bytes) => Message::Binary(bytes.into()),
    };
    ws.send(message)
}

fn subscribe_result(channel: String, answer: &Subscribed) -> ServerFrame {
    match answer {
        Subscribed::Open { replay_count, gap } => ServerFrame::SubscribeResult {
            channel,
            outcome: SubscribeOutcome::Ok,
            replay_count: *replay_count,
            gap: gap.map(|gap| GapInfo {
                reason: match gap {
                    Gap::EpochChanged => GapReason::EpochChanged,
                    Gap::BeyondRetained => GapReason::BeyondRetained,
                },
            }),
        },
        Subscribed::Unavailable => ServerFrame::SubscribeResult {
            channel,
            outcome: SubscribeOutcome::Unavailable,
            replay_count: 0,
            gap: None,
        },
    }
}

fn refused(refusal: Refusal) -> PublishOutcome {
    match refusal {
        Refusal::RateLimited => PublishOutcome::RateLimited,
        Refusal::BodyTooLarge { len, max } => PublishOutcome::BodyTooLarge { len, max },
        Refusal::Failed => PublishOutcome::Failed,
        Refusal::TextOnlyChannel => PublishOutcome::TextOnlyChannel,
    }
}

fn urgency_of(urgency: WireUrgency) -> Urgency {
    match urgency {
        WireUrgency::VeryLow => Urgency::VeryLow,
        WireUrgency::Low => Urgency::Low,
        WireUrgency::Normal => Urgency::Normal,
        WireUrgency::High => Urgency::High,
    }
}

fn severity_of(severity: AlertSeverity) -> Severity {
    match severity {
        AlertSeverity::Info => Severity::Info,
        AlertSeverity::Warning => Severity::Warning,
        AlertSeverity::Critical => Severity::Critical,
    }
}

#[cfg(test)]
mod tests;
