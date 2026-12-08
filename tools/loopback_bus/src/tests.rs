use std::net::TcpStream;

use brenn_attach_proto::encode_client_hello;
use tungstenite::stream::MaybeTlsStream;

use super::*;

const WAIT: Duration = Duration::from_secs(5);

/// The host's wall clock in milliseconds since the Unix epoch.
fn wall_unix_ms() -> i64 {
    let since = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a wall clock after 1970");
    i64::try_from(since.as_millis()).expect("milliseconds within i64")
}

type Client = WebSocket<MaybeTlsStream<TcpStream>>;

fn codec() -> Codec {
    Codec::negotiated(PROTOCOL)
}

fn write(client: &mut Client, message: WireMessage) {
    let message = match message {
        WireMessage::Text(text) => Message::Text(text.into()),
        WireMessage::Binary(bytes) => Message::Binary(bytes.into()),
    };
    client.send(message).expect("a frame written");
}

fn read(client: &mut Client) -> WireMessage {
    loop {
        match client.read().expect("a frame read") {
            Message::Text(text) => return WireMessage::Text(text.to_string()),
            Message::Binary(bytes) => return WireMessage::Binary(bytes.to_vec()),
            Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
            Message::Close(close) => panic!("the server closed: {close:?}"),
        }
    }
}

fn read_frame(client: &mut Client) -> ServerFrame {
    codec().decode_server(read(client)).expect("a server frame")
}

/// A client through the handshake, with the welcome it was given.
fn attached(server: &Server) -> (Client, ServerFrame) {
    let (mut client, _) = tungstenite::connect(server.url()).expect("an upgrade");
    match read_server_hello_frame(&mut client) {
        HelloRead::Hello { versions, .. } => assert_eq!(versions, VersionRange::exactly(6)),
        other => panic!("not a hello: {other:?}"),
    }
    write(
        &mut client,
        encode_client_hello(VersionRange::exactly(6), "loopback_bus test"),
    );
    let welcome = read_frame(&mut client);
    (client, welcome)
}

fn read_server_hello_frame(client: &mut Client) -> HelloRead {
    brenn_attach_proto::read_server_hello(&read(client))
}

fn publish(channel: &str, text: &str, urgency: WireUrgency, correlation: u64) -> ClientFrame {
    ClientFrame::Publish {
        channel: channel.to_string(),
        attribution: None,
        body: MessageBody::text(text),
        urgency,
        correlation: Some(correlation),
        attachments: Vec::new(),
    }
}

#[test]
fn a_scripted_exchange_is_read_back_as_scripted() {
    let server = Server::start(Script {
        session: "s-1".to_string(),
        max_body_bytes: 1024,
        alert_granted: true,
        subscribes: vec![Subscribed::Unavailable],
        publishes: vec![PublishAnswer::Refused(Refusal::BodyTooLarge {
            len: 2000,
            max: 1024,
        })],
        ..Script::default()
    });
    let (mut client, welcome) = attached(&server);
    let ServerFrame::Welcome {
        version,
        session_id,
        heartbeat_secs,
        max_body_bytes,
        alert_granted,
        blobs,
        ..
    } = welcome
    else {
        panic!("not a welcome: {welcome:?}");
    };
    assert_eq!(
        (
            version,
            session_id.as_str(),
            heartbeat_secs,
            max_body_bytes,
            alert_granted,
            blobs
        ),
        (6, "s-1", HEARTBEAT_SECS, 1024, true, None)
    );
    server.wait_attachments(1, WAIT);

    for channel in ["brenn:a", "brenn:b"] {
        let subscribe = ClientFrame::Subscribe {
            channel: channel.to_string(),
            push_depth: 4,
            retain_depth: 0,
            resume: None,
        };
        write(&mut client, codec().encode_client(&subscribe));
    }
    assert_eq!(
        read_frame(&mut client),
        ServerFrame::SubscribeResult {
            channel: "brenn:a".to_string(),
            outcome: SubscribeOutcome::Unavailable,
            replay_count: 0,
            gap: None,
        }
    );
    assert_eq!(
        read_frame(&mut client),
        ServerFrame::SubscribeResult {
            channel: "brenn:b".to_string(),
            outcome: SubscribeOutcome::Ok,
            replay_count: 0,
            gap: None,
        }
    );

    let frame = publish("brenn:out", "too long", WireUrgency::High, 7);
    write(&mut client, codec().encode_client(&frame));
    assert_eq!(
        read_frame(&mut client),
        ServerFrame::PublishResult {
            correlation: Some(7),
            outcome: PublishOutcome::BodyTooLarge {
                len: 2000,
                max: 1024
            },
        }
    );
    let frame = publish("brenn:out", "fine", WireUrgency::VeryLow, 8);
    write(&mut client, codec().encode_client(&frame));
    assert_eq!(
        read_frame(&mut client),
        ServerFrame::PublishResult {
            correlation: Some(8),
            outcome: PublishOutcome::Ok,
        }
    );

    let before = wall_unix_ms();
    let id = server.deliver(&Delivery {
        channel: "brenn:b".to_string(),
        body: Body::Text("hello".to_string()),
        label: "m-1".to_string(),
        seq: 2,
        dropped: 1,
    });
    let after = wall_unix_ms();
    let ServerFrame::Deliver { channel, rows } = read_frame(&mut client) else {
        panic!("not a delivery");
    };
    assert_eq!(channel, "brenn:b");
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.envelope.message_id.hyphenated().to_string(), id);
    assert_eq!(row.envelope.body.as_text(), Some("hello"));
    assert_eq!(row.envelope.sender, SENDER);
    let published = row.envelope.publish_ts.timestamp_millis();
    assert!(
        (before..=after).contains(&published),
        "published at {published}, delivered between {before} and {after}"
    );
    assert_eq!(row.envelope.deferred_until, None);
    assert_eq!((row.seq, row.dropped), (2, 1));
    assert_eq!(cursor_text(&row.cursor), "loopback-2");

    let unsubscribe = ClientFrame::Unsubscribe {
        channel: "brenn:b".to_string(),
    };
    write(&mut client, codec().encode_client(&unsubscribe));
    assert_eq!(
        server.wait_reads(5, WAIT),
        vec![
            Read::Subscribe {
                channel: "brenn:a".to_string(),
                push_depth: 4,
                retain_depth: 0,
                resume: None,
            },
            Read::Subscribe {
                channel: "brenn:b".to_string(),
                push_depth: 4,
                retain_depth: 0,
                resume: None,
            },
            Read::Publish {
                channel: "brenn:out".to_string(),
                text: "too long".to_string(),
                urgency: Urgency::High,
            },
            Read::Publish {
                channel: "brenn:out".to_string(),
                text: "fine".to_string(),
                urgency: Urgency::VeryLow,
            },
            Read::Unsubscribe {
                channel: "brenn:b".to_string(),
            },
        ]
    );
}

#[test]
fn a_client_that_has_read_its_welcome_is_live_and_counted() {
    let server = Server::start(Script::default());
    let (mut client, _) = attached(&server);
    {
        let shared = server.state.lock();
        assert_eq!((shared.attachments, shared.live.len()), (1, 1));
    }
    let id = server.deliver(&Delivery {
        channel: "brenn:a".to_string(),
        body: Body::Text("straight after the welcome".to_string()),
        label: "m-0".to_string(),
        seq: 1,
        dropped: 0,
    });
    let ServerFrame::Deliver { rows, .. } = read_frame(&mut client) else {
        panic!("not a delivery");
    };
    assert_eq!(rows[0].envelope.message_id.hyphenated().to_string(), id);
}

#[test]
fn a_resume_claim_is_read_back_as_its_text() {
    let server = Server::start(Script::default());
    let (mut client, _) = attached(&server);
    let subscribe = ClientFrame::Subscribe {
        channel: "brenn:a".to_string(),
        push_depth: 1,
        retain_depth: 8,
        resume: Some(cursor(3)),
    };
    write(&mut client, codec().encode_client(&subscribe));
    assert_eq!(
        server.wait_reads(1, WAIT),
        vec![Read::Subscribe {
            channel: "brenn:a".to_string(),
            push_depth: 1,
            retain_depth: 8,
            resume: Some("loopback-3".to_string()),
        }]
    );
}

#[test]
fn a_silent_publish_is_read_and_not_answered_and_a_drop_ends_the_connection() {
    let server = Server::start(Script {
        publishes: vec![PublishAnswer::Silent],
        ..Script::default()
    });
    let (mut client, _) = attached(&server);
    server.wait_attachments(1, WAIT);
    let frame = publish("brenn:out", "unanswered", WireUrgency::Normal, 1);
    write(&mut client, codec().encode_client(&frame));
    server.wait_reads(1, WAIT);
    server.drop_connections();
    // The connection ends with no answer read before it.
    loop {
        match client.read() {
            Ok(Message::Ping(_) | Message::Pong(_)) => {}
            Ok(other) => panic!("read {other:?} where nothing was to be answered"),
            Err(_) => break,
        }
    }
}

#[test]
fn a_rejected_upgrade_answers_its_status_and_counts_no_attachment() {
    let server = Server::start(Script {
        reject: Some(401),
        ..Script::default()
    });
    match tungstenite::connect(server.url()) {
        Err(tungstenite::Error::Http(response)) => assert_eq!(response.status().as_u16(), 401),
        Err(other) => panic!("not an HTTP refusal: {other}"),
        Ok(_) => panic!("an upgrade the script refuses"),
    }
    assert!(server.reads().is_empty());
    assert_eq!(server.state.lock().attachments, 0);
}

#[test]
fn a_frame_with_no_script_is_read_as_unexpected() {
    let server = Server::start(Script::default());
    let (mut client, _) = attached(&server);
    let alert = ClientFrame::Alert {
        attribution: Some("someone-else".to_string()),
        severity: AlertSeverity::Info,
        title: "t".to_string(),
        body: "b".to_string(),
    };
    write(&mut client, codec().encode_client(&alert));
    let reads = server.wait_reads(1, WAIT);
    assert!(
        matches!(&reads[..], [Read::Unexpected { frame }] if frame.starts_with("Alert")),
        "{reads:?}"
    );
}

#[test]
fn an_alert_with_no_attribution_is_read_as_one_and_the_connection_stays_up() {
    let server = Server::start(Script::default());
    let (mut client, _) = attached(&server);
    server.wait_attachments(1, WAIT);
    let alert = ClientFrame::Alert {
        attribution: None,
        severity: AlertSeverity::Critical,
        title: "pod-kitchen".to_string(),
        body: "the mic array is mute".to_string(),
    };
    write(&mut client, codec().encode_client(&alert));
    assert_eq!(
        server.wait_reads(1, WAIT),
        vec![Read::Alert {
            severity: Severity::Critical,
            title: "pod-kitchen".to_string(),
            body: "the mic array is mute".to_string(),
        }]
    );
    // Unanswered and still up: a publish after it is answered as the first
    // frame the client reads.
    let frame = publish("brenn:out", "after", WireUrgency::Normal, 3);
    write(&mut client, codec().encode_client(&frame));
    assert_eq!(
        read_frame(&mut client),
        ServerFrame::PublishResult {
            correlation: Some(3),
            outcome: PublishOutcome::Ok,
        }
    );
    assert_eq!(server.state.lock().live.len(), 1);
}
