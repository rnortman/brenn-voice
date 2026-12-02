//! Each test binds a server on the loopback address, on a thread of its own,
//! that reads whole requests (framed on `Content-Length`) and answers each as
//! told. The test target's environment names a proxy on a closed port, so a
//! client that took its proxy from the environment would fail every test that
//! reaches a server.

use std::net::TcpListener;
use std::time::{Duration, Instant};

use loopback_http::{Behavior, Server};
use synthesis::FailureKind;

use super::*;

/// A server answering by `behavior`, and its base URL.
fn serve(behavior: Behavior) -> (String, Server) {
    let server = Server::start(behavior);
    (server.url().to_owned(), server)
}

/// A one-channel 16-bit WAV of `samples` at `rate`.
fn wav_body(rate: u32, samples: &[i16]) -> Vec<u8> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut bytes = std::io::Cursor::new(Vec::new());
    let mut w = hound::WavWriter::new(&mut bytes, spec).expect("a WAV writer");
    for &sample in samples {
        w.write_sample(sample).expect("a sample written");
    }
    w.finalize().expect("the WAV finished");
    bytes.into_inner()
}

/// A `200 OK` answering with `wav` as `audio/wav`.
fn wav_ok(wav: Vec<u8>) -> Behavior {
    Behavior::Sized("audio/wav", wav)
}

const SAMPLES: [i16; 6] = [10, -20, 30, -40, 500, -500];

fn params(url: String) -> Params {
    Params {
        url,
        model: "Kokoro-82M".into(),
        voice: "af_heart".into(),
        rate_hz: 16_000,
        budgets: Budgets {
            connect: Duration::from_secs(2),
            total: Duration::from_secs(5),
        },
    }
}

fn synthesiser(url: String) -> HttpSynthesiser {
    HttpSynthesiser::new(params(url)).expect("built")
}

fn hi() -> Text<'static> {
    Text::new("hi").expect("text")
}

#[test]
fn success_yields_one_chunk_with_samples() {
    let (url, server) = serve(wav_ok(wav_body(16_000, &SAMPLES)));
    let speech = synthesiser(url)
        .synthesise(Text::new("hey jarvis").expect("text"))
        .expect("speech");
    assert_eq!(speech.samples(), &SAMPLES);
    assert_eq!(speech.rate_hz(), 16_000);
    assert_eq!(speech.channels(), 1);

    let mut requests = server.requests();
    assert_eq!(requests.len(), 1);
    let req = String::from_utf8_lossy(&requests.remove(0)).into_owned();
    assert!(req.starts_with("POST /v1/audio/speech "), "{req}");
    assert!(
        req.to_ascii_lowercase()
            .contains("content-type: application/json"),
        "{req}"
    );
    assert!(req.contains(r#""input":"hey jarvis""#), "{req}");
    assert!(req.contains(r#""sample_rate":16000"#), "{req}");
}

#[test]
fn non_2xx_is_status_error() {
    let (url, _server) = serve(Behavior::Status(500, "boom"));
    let failure = synthesiser(url).synthesise(hi()).expect_err("refused");
    assert_eq!(failure.kind, FailureKind::Refused);
    assert_eq!(failure.detail, "status 500: boom");
}

#[test]
fn oversized_content_length_is_rejected() {
    // A reply claiming more than the 16 MiB cap; its two bytes are never read.
    let raw = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\nxx",
        MAX_BODY_BYTES + 1
    )
    .into_bytes();
    let (url, _server) = serve(Behavior::Raw(raw));
    let failure = synthesiser(url).synthesise(hi()).expect_err("unreadable");
    assert_eq!(failure.kind, FailureKind::Unreadable);
    assert!(
        failure.detail.contains(&(MAX_BODY_BYTES + 1).to_string()),
        "{}",
        failure.detail
    );
}

#[test]
fn connect_refused_is_connect_error() {
    // A port that was bound and is not listening.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("address");
    drop(listener);
    let failure = synthesiser(format!("http://{addr}"))
        .synthesise(hi())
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
    let mut s = HttpSynthesiser::new(p).expect("built");
    let started = Instant::now();
    let failure = s.synthesise(hi()).expect_err("timed out");
    assert_eq!(failure.kind, FailureKind::TimedOut, "{failure}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "timed out on budget"
    );
}

#[test]
fn unparseable_url_fails_to_build() {
    let err = HttpSynthesiser::new(params("http://[not a url".into())).expect_err("refused");
    assert!(
        matches!(err, BuildError::Endpoint(EndpointError::Url { .. })),
        "{err:?}"
    );
}

#[test]
fn a_reply_at_another_rate_is_unreadable() {
    let (url, _server) = serve(wav_ok(wav_body(24_000, &SAMPLES)));
    let failure = synthesiser(url).synthesise(hi()).expect_err("unreadable");
    assert_eq!(failure.kind, FailureKind::Unreadable);
    assert!(failure.detail.contains("24000"), "{}", failure.detail);
    assert!(failure.detail.contains("16000"), "{}", failure.detail);
}

#[test]
fn two_calls_on_one_synthesiser_both_succeed() {
    let (url, server) = serve(wav_ok(wav_body(16_000, &SAMPLES)));
    let mut s = synthesiser(url);
    for _ in 0..2 {
        assert_eq!(s.synthesise(hi()).expect("speech").samples(), &SAMPLES);
    }
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    for req in &requests {
        assert!(req.starts_with(b"POST /v1/audio/speech "));
    }
}

#[test]
fn what_the_form_refuses_is_refused_at_build() {
    let url = || "http://127.0.0.1:8000".to_owned();
    let mut p = params(url());
    p.model = String::new();
    assert_eq!(
        HttpSynthesiser::new(p).expect_err("refused"),
        BuildError::Form(FormError::EmptyModel)
    );
    let mut p = params(url());
    p.voice = String::new();
    assert_eq!(
        HttpSynthesiser::new(p).expect_err("refused"),
        BuildError::Form(FormError::EmptyVoice)
    );
    let mut p = params(url());
    p.rate_hz = 96_000;
    assert_eq!(
        HttpSynthesiser::new(p).expect_err("refused"),
        BuildError::Form(FormError::Rate { rate_hz: 96_000 })
    );
}
