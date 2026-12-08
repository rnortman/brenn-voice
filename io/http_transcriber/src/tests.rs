//! Each test binds a server on the loopback address, on a thread of its own,
//! that reads whole requests (framed on `Content-Length`) and answers each as
//! told. The test target's environment names a proxy on a closed port, so a
//! client that took its proxy from the environment would fail every test that
//! reaches a server.

use std::time::Duration;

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
        language: Some("en".into()),
        phrase_as: PhraseAs::Both,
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
    let heard = transcriber(url)
        .transcribe(audio(), None)
        .expect("a transcript");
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
    assert!(!text.contains(r#"name="prompt""#), "{text}");
    assert!(!text.contains(r#"name="hotwords""#), "{text}");
    assert!(
        req.windows(4).any(|w| w == b"RIFF"),
        "carries the WAV bytes"
    );
}

#[test]
fn the_phrase_handed_in_goes_with_the_request() {
    let (url, server) = serve(Behavior::Ok(r#"{"text":"hey jarvis"}"#));
    let params = Params {
        language: None,
        ..params(url)
    };
    HttpTranscriber::new(params)
        .expect("built")
        .transcribe(audio(), Some(Phrase::new("Hey Jarvis,").expect("a phrase")))
        .expect("a transcript");
    let req = only_request(server);
    let text = String::from_utf8_lossy(&req);
    assert!(
        text.contains("name=\"prompt\"\r\n\r\nHey Jarvis,\r\n"),
        "{text}"
    );
    assert!(
        text.contains("name=\"hotwords\"\r\n\r\nHey Jarvis,\r\n"),
        "{text}"
    );
    assert!(!text.contains(r#"name="language""#), "{text}");
}

#[test]
fn the_content_type_names_the_body_boundary() {
    let (url, server) = serve(Behavior::Ok(r#"{"text":"ok"}"#));
    transcriber(url)
        .transcribe(audio(), None)
        .expect("a transcript");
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
    let heard = transcriber(url)
        .transcribe(audio(), None)
        .expect("a transcript");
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
    let failure = transcriber(url)
        .transcribe(audio(), None)
        .expect_err("refused");
    assert_eq!(failure.kind, FailureKind::Refused);
    assert_eq!(failure.detail, "status 500: boom");
}

#[test]
fn garbage_json_is_decode_error() {
    let (url, _server) = serve(Behavior::Ok("not json at all{"));
    let failure = transcriber(url)
        .transcribe(audio(), None)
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
        .transcribe(audio(), None)
        .expect_err("unreadable");
    assert_eq!(failure.kind, FailureKind::Unreadable);
    assert!(failure.detail.contains("1073741824"), "{}", failure.detail);
}

#[test]
fn two_calls_on_one_transcriber_both_succeed() {
    let (url, server) = serve(Behavior::Ok(r#"{"text":"again"}"#));
    let mut t = transcriber(url);
    for _ in 0..2 {
        assert_eq!(
            t.transcribe(audio(), None).expect("a transcript").text,
            "again"
        );
    }
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    for req in &requests {
        assert!(req.starts_with(b"POST /v1/audio/transcriptions"));
    }
}

#[test]
fn https_scheme_rejected_naming_deferral() {
    let err = HttpTranscriber::new(params("https://127.0.0.1:8000".into())).expect_err("refused");
    assert!(
        matches!(err, BuildError::Endpoint(EndpointError::Scheme { .. })),
        "{err:?}"
    );
    let text = err.to_string();
    assert!(text.contains("https"), "{text}");
    assert!(text.contains("TLS"), "{text}");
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
