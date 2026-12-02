//! Each test binds a server on the loopback address, on a thread of its own,
//! that reads whole requests (framed on `Content-Length`) and answers each as
//! told. The test target's environment names a proxy on a closed port, so a
//! client that took its proxy from the environment would fail every test that
//! reaches a server.

use std::net::TcpListener;
use std::time::{Duration, Instant};

use loopback_http::{Behavior, Server};

use super::*;

/// A server answering by `behavior`, and its base URL.
fn serve(behavior: Behavior) -> (String, Server) {
    let server = Server::start(behavior);
    (server.url().to_owned(), server)
}

const FRAMES: [i16; 6] = [1, -2, 3, -4, 100, -100];

fn audio() -> Audio<'static> {
    Audio::new(&FRAMES, 16_000).expect("audio")
}

fn params(url: String) -> Params {
    Params {
        url,
        model: "faster-whisper-small".into(),
        hints: Hints {
            language: Some("en".into()),
            ..Hints::default()
        },
        budgets: Budgets {
            connect: Duration::from_secs(2),
            total: Duration::from_secs(5),
        },
    }
}

fn transcriber(url: String) -> HttpTranscriber {
    HttpTranscriber::new(params(url)).expect("built")
}

fn only_request(server: Server) -> Vec<u8> {
    let mut requests = server.requests();
    assert_eq!(requests.len(), 1);
    requests.remove(0)
}

#[test]
fn success_yields_one_final_event() {
    let (url, server) = serve(Behavior::Ok(r#"{"text":"hey jarvis what time is it"}"#));
    let heard = transcriber(url).transcribe(audio()).expect("a transcript");
    assert_eq!(heard.text, "hey jarvis what time is it");
    assert_eq!(heard.confidence, None);

    let req = only_request(server);
    let text = String::from_utf8_lossy(&req);
    assert!(text.starts_with("POST /v1/audio/transcriptions"), "{text}");
    assert!(
        text.to_ascii_lowercase().contains("multipart/form-data"),
        "{text}"
    );
    assert!(text.contains(r#"name="model""#), "{text}");
    assert!(text.contains("faster-whisper-small"), "{text}");
    assert!(text.contains(r#"name="language""#), "{text}");
    assert!(
        req.windows(4).any(|w| w == b"RIFF"),
        "carries the WAV bytes"
    );
}

#[test]
fn the_content_type_names_the_body_boundary() {
    let (url, server) = serve(Behavior::Ok(r#"{"text":"ok"}"#));
    transcriber(url).transcribe(audio()).expect("a transcript");
    let req = only_request(server);
    let text = String::from_utf8_lossy(&req);
    let boundary = text
        .lines()
        .find(|line| {
            line.to_ascii_lowercase()
                .starts_with("content-type: multipart/form-data")
        })
        .and_then(|line| line.split_once("boundary="))
        .map(|(_, boundary)| boundary.to_owned())
        .expect("a multipart content type");
    assert!(boundary.starts_with("brenn-voice-"), "{boundary}");
    assert!(text.contains(&format!("--{boundary}--")), "{text}");
}

#[test]
fn verbose_json_confidence_rides_the_final_event() {
    let body = r#"{"text":"ok","segments":[{"start":0.0,"end":1.0,"avg_logprob":-0.15,"no_speech_prob":0.03,"compression_ratio":1.1}]}"#;
    let (url, server) = serve(Behavior::Ok(body));
    let heard = transcriber(url).transcribe(audio()).expect("a transcript");
    let confidence = heard.confidence.expect("verbose_json carries confidence");
    assert!((confidence.avg_logprob() - (-0.15)).abs() < 1e-5);
    assert_eq!(confidence.segments(), 1);

    let req = String::from_utf8_lossy(&only_request(server)).into_owned();
    assert!(req.contains("verbose_json"), "{req}");
    assert!(req.contains(r#"name="temperature""#), "{req}");
}

#[test]
fn non_2xx_is_status_error() {
    let (url, _server) = serve(Behavior::Status(500, "boom"));
    let failure = transcriber(url).transcribe(audio()).expect_err("refused");
    assert_eq!(failure.kind, FailureKind::Refused);
    assert_eq!(failure.detail, "status 500: boom");
}

#[test]
fn a_refusal_carries_the_service_sentence() {
    let body = r#"{"detail":"Model 'nope' is not installed locally."}"#;
    let (url, _server) = serve(Behavior::Status(404, body));
    let failure = transcriber(url).transcribe(audio()).expect_err("refused");
    assert_eq!(failure.kind, FailureKind::Refused);
    assert_eq!(failure.detail, format!("status 404: {body}"));
}

#[test]
fn garbage_json_is_decode_error() {
    let (url, _server) = serve(Behavior::Ok("not json at all{"));
    let failure = transcriber(url)
        .transcribe(audio())
        .expect_err("unreadable");
    assert_eq!(failure.kind, FailureKind::Unreadable);
}

#[test]
fn oversized_content_length_is_rejected() {
    // A reply claiming a gigabyte; its two bytes are never read.
    let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                Content-Length: 1073741824\r\nConnection: close\r\n\r\n{}"
        .to_vec();
    let (url, _server) = serve(Behavior::Raw(raw));
    let failure = transcriber(url)
        .transcribe(audio())
        .expect_err("unreadable");
    assert_eq!(failure.kind, FailureKind::Unreadable);
    assert!(failure.detail.contains("1073741824"), "{}", failure.detail);
}

#[test]
fn unbounded_body_without_content_length_is_rejected() {
    // No Content-Length: the body runs past the cap and the connection ends.
    let mut raw =
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n".to_vec();
    raw.resize(raw.len() + MAX_BODY_BYTES as usize + 1024, b' ');
    let (url, _server) = serve(Behavior::Raw(raw));
    let failure = transcriber(url)
        .transcribe(audio())
        .expect_err("unreadable");
    assert_eq!(failure.kind, FailureKind::Unreadable);
}

#[test]
fn a_body_at_the_cap_is_read() {
    // A reply of exactly MAX_BODY_BYTES, padded with whitespace JSON allows.
    let json = br#"{"text":"ok"}"#;
    let mut body = json.to_vec();
    body.resize(MAX_BODY_BYTES as usize, b' ');
    let mut raw = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(&body);
    let (url, _server) = serve(Behavior::Raw(raw));
    let heard = transcriber(url).transcribe(audio()).expect("a transcript");
    assert_eq!(heard.text, "ok");
}

#[test]
fn connect_refused_is_connect_error() {
    // A port that was bound and is not listening.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("address");
    drop(listener);
    let failure = transcriber(format!("http://{addr}"))
        .transcribe(audio())
        .expect_err("unreachable");
    assert_eq!(failure.kind, FailureKind::Unreachable, "{failure}");
}

#[test]
fn stalled_server_times_out_within_budget() {
    let (url, _server) = serve(Behavior::Stall);
    let mut p = params(url);
    p.budgets = Budgets {
        connect: Duration::from_millis(200),
        total: Duration::from_millis(200),
    };
    let mut t = HttpTranscriber::new(p).expect("built");
    let started = Instant::now();
    let failure = t.transcribe(audio()).expect_err("timed out");
    assert_eq!(failure.kind, FailureKind::TimedOut, "{failure}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "timed out on budget"
    );
}

#[test]
fn two_calls_on_one_transcriber_both_succeed() {
    let (url, server) = serve(Behavior::Ok(r#"{"text":"again"}"#));
    let mut t = transcriber(url);
    for _ in 0..2 {
        assert_eq!(t.transcribe(audio()).expect("a transcript").text, "again");
    }
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    for req in &requests {
        assert!(req.starts_with(b"POST /v1/audio/transcriptions"));
    }
}

#[test]
fn a_proxy_in_the_environment_is_not_used() {
    // The test target names a proxy on a closed port; the request reaches the
    // server directly.
    assert!(
        std::env::var_os("ALL_PROXY").is_some(),
        "the test target names a proxy"
    );
    let (url, server) = serve(Behavior::Ok(r#"{"text":"direct"}"#));
    let heard = transcriber(url).transcribe(audio()).expect("a transcript");
    assert_eq!(heard.text, "direct");
    let req = only_request(server);
    assert!(req.starts_with(b"POST /v1/audio/transcriptions"));
}

#[test]
fn trailing_slashes_are_dropped_before_the_path() {
    let (url, server) = serve(Behavior::Ok(r#"{"text":"ok"}"#));
    transcriber(format!("{url}//"))
        .transcribe(audio())
        .expect("a transcript");
    assert!(only_request(server).starts_with(b"POST /v1/audio/transcriptions "));
}

#[test]
fn unparseable_url_fails_to_build() {
    let err = HttpTranscriber::new(params("http://[not a url".into())).expect_err("refused");
    assert!(matches!(err, BuildError::Url { .. }), "{err:?}");
    for url in ["", "127.0.0.1:8000", "http://", "/v1"] {
        let err = HttpTranscriber::new(params(url.into())).expect_err(url);
        assert!(
            matches!(err, BuildError::Url { .. } | BuildError::Scheme { .. }),
            "{url}: {err:?}"
        );
    }
}

#[test]
fn a_query_or_a_fragment_fails_to_build() {
    for url in [
        "http://127.0.0.1:8000?x=1",
        "http://127.0.0.1:8000/?x=1",
        "http://127.0.0.1:8000#a",
        "http://127.0.0.1:8000/v1/audio/transcriptions#",
    ] {
        let err = HttpTranscriber::new(params(url.into())).expect_err(url);
        assert_eq!(
            err,
            BuildError::Url {
                url: url.into(),
                reason: "a query or a fragment, which the endpoint's path cannot follow".into(),
            }
        );
    }
}

#[test]
fn a_refusal_whose_body_cannot_be_read_keeps_its_status() {
    // A 500 whose body runs past the cap with no Content-Length.
    let mut raw = b"HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/plain\r\n\
                    Connection: close\r\n\r\n"
        .to_vec();
    raw.resize(raw.len() + MAX_BODY_BYTES as usize + 1024, b'x');
    let (url, _server) = serve(Behavior::Raw(raw));
    let failure = transcriber(url).transcribe(audio()).expect_err("refused");
    assert_eq!(failure.kind, FailureKind::Refused);
    assert_eq!(failure.detail, "status 500: <error body unavailable>");
}

#[test]
fn https_scheme_rejected_naming_deferral() {
    let err = HttpTranscriber::new(params("https://127.0.0.1:8000".into())).expect_err("refused");
    assert!(matches!(err, BuildError::Scheme { .. }), "{err:?}");
    let text = err.to_string();
    assert!(text.contains("https"), "{text}");
    assert!(text.contains("TLS"), "{text}");

    let err = HttpTranscriber::new(params("ftp://127.0.0.1".into())).expect_err("refused");
    assert!(matches!(err, BuildError::Scheme { .. }), "{err:?}");
}

#[test]
fn zero_budgets_and_a_total_below_connect_are_refused() {
    let url = || "http://127.0.0.1:8000".to_owned();
    for budgets in [
        Budgets {
            connect: Duration::ZERO,
            total: Duration::from_secs(1),
        },
        Budgets {
            connect: Duration::from_secs(1),
            total: Duration::ZERO,
        },
    ] {
        let mut p = params(url());
        p.budgets = budgets;
        assert_eq!(
            HttpTranscriber::new(p).expect_err("refused"),
            BuildError::ZeroBudget
        );
    }
    let mut p = params(url());
    p.budgets = Budgets {
        connect: Duration::from_secs(2),
        total: Duration::from_secs(1),
    };
    assert!(matches!(
        HttpTranscriber::new(p).expect_err("refused"),
        BuildError::TotalBelowConnect { .. }
    ));
    let mut p = params(url());
    p.budgets = Budgets::PORTED;
    HttpTranscriber::new(p).expect("the ported budgets are taken");
}

#[test]
fn what_the_form_refuses_is_refused_at_build() {
    let mut p = params("http://127.0.0.1:8000".into());
    p.model = String::new();
    assert_eq!(
        HttpTranscriber::new(p).expect_err("refused"),
        BuildError::Form(FormError::EmptyModel)
    );
}
