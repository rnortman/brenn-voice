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

const PATH: &str = "v1/things";

/// The cap the tests read replies under.
const CAP: u64 = 4096;

fn budgets() -> Budgets {
    Budgets {
        connect: Duration::from_secs(2),
        total: Duration::from_secs(5),
    }
}

fn endpoint(url: &str) -> Endpoint {
    Endpoint::new(url, PATH, budgets()).expect("built")
}

fn post(endpoint: &mut Endpoint) -> Result<Vec<u8>, Failure> {
    endpoint.post("application/json", br#"{"ask":1}"#, CAP)
}

fn only_request(server: Server) -> Vec<u8> {
    let mut requests = server.requests();
    assert_eq!(requests.len(), 1);
    requests.remove(0)
}

#[test]
fn a_post_sends_its_body_and_content_type_and_reads_the_reply() {
    let (url, server) = serve(Behavior::Ok(r#"{"ok":true}"#));
    let reply = post(&mut endpoint(&url)).expect("a reply");
    assert_eq!(reply, br#"{"ok":true}"#);
    let req = only_request(server);
    let text = String::from_utf8_lossy(&req);
    assert!(text.starts_with("POST /v1/things "), "{text}");
    assert!(
        text.to_ascii_lowercase()
            .contains("content-type: application/json"),
        "{text}"
    );
    assert!(text.ends_with(r#"{"ask":1}"#), "{text}");
}

#[test]
fn non_2xx_is_status_error() {
    let (url, _server) = serve(Behavior::Status(500, "boom"));
    let failure = post(&mut endpoint(&url)).expect_err("refused");
    assert_eq!(failure.kind, FailureKind::Refused);
    assert_eq!(failure.detail, "status 500: boom");
}

#[test]
fn a_refusal_carries_the_service_sentence() {
    let body = r#"{"detail":"Model 'nope' is not installed locally."}"#;
    let (url, _server) = serve(Behavior::Status(404, body));
    let failure = post(&mut endpoint(&url)).expect_err("refused");
    assert_eq!(failure.kind, FailureKind::Refused);
    assert_eq!(failure.detail, format!("status 404: {body}"));
}

#[test]
fn a_refusal_whose_body_cannot_be_read_keeps_its_status() {
    // A 500 whose body runs past the cap with no Content-Length.
    let mut raw = b"HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/plain\r\n\
                    Connection: close\r\n\r\n"
        .to_vec();
    raw.resize(raw.len() + MAX_ERROR_BODY_BYTES as usize + 1024, b'x');
    let (url, _server) = serve(Behavior::Raw(raw));
    let failure = post(&mut endpoint(&url)).expect_err("refused");
    assert_eq!(failure.kind, FailureKind::Refused);
    assert_eq!(failure.detail, "status 500: <error body unavailable>");
}

#[test]
fn oversized_content_length_is_rejected() {
    // A reply claiming a gigabyte; its two bytes are never read.
    let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                Content-Length: 1073741824\r\nConnection: close\r\n\r\n{}"
        .to_vec();
    let (url, _server) = serve(Behavior::Raw(raw));
    let failure = post(&mut endpoint(&url)).expect_err("unreadable");
    assert_eq!(failure.kind, FailureKind::Unreadable);
    assert!(failure.detail.contains("1073741824"), "{}", failure.detail);
}

#[test]
fn unbounded_body_without_content_length_is_rejected() {
    // No Content-Length: the body runs past the cap and the connection ends.
    let mut raw =
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n".to_vec();
    raw.resize(raw.len() + CAP as usize + 1024, b' ');
    let (url, _server) = serve(Behavior::Raw(raw));
    let failure = post(&mut endpoint(&url)).expect_err("unreadable");
    assert_eq!(failure.kind, FailureKind::Unreadable);
}

#[test]
fn a_body_at_the_cap_is_read() {
    let body = vec![b'a'; CAP as usize];
    let mut raw = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(&body);
    let (url, _server) = serve(Behavior::Raw(raw));
    assert_eq!(post(&mut endpoint(&url)).expect("a reply"), body);
}

#[test]
fn a_chunked_reply_with_no_content_length_is_read_whole() {
    // As the speech service sends a reply: chunked, with no Content-Length.
    let raw = b"HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\n\
                Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n\
                4\r\nRIFF\r\n6\r\n-rest-\r\n0\r\n\r\n"
        .to_vec();
    let (url, _server) = serve(Behavior::Raw(raw));
    assert_eq!(post(&mut endpoint(&url)).expect("a reply"), b"RIFF-rest-");
}

#[test]
fn connect_refused_is_connect_error() {
    // A port that was bound and is not listening.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("address");
    drop(listener);
    let failure = post(&mut endpoint(&format!("http://{addr}"))).expect_err("unreachable");
    assert_eq!(failure.kind, FailureKind::Unreachable, "{failure}");
}

#[test]
fn stalled_server_times_out_within_budget() {
    let (url, _server) = serve(Behavior::Stall);
    let budgets = Budgets {
        connect: Duration::from_millis(200),
        total: Duration::from_millis(200),
    };
    let mut e = Endpoint::new(&url, PATH, budgets).expect("built");
    let started = Instant::now();
    let failure = post(&mut e).expect_err("timed out");
    assert_eq!(failure.kind, FailureKind::TimedOut, "{failure}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "timed out on budget"
    );
}

#[test]
fn two_posts_on_one_endpoint_both_succeed() {
    let (url, server) = serve(Behavior::Ok(r#"{"again":1}"#));
    let mut e = endpoint(&url);
    for _ in 0..2 {
        assert_eq!(post(&mut e).expect("a reply"), br#"{"again":1}"#);
    }
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    for req in &requests {
        assert!(req.starts_with(b"POST /v1/things "));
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
    let (url, server) = serve(Behavior::Ok(r#"{"direct":1}"#));
    assert_eq!(
        post(&mut endpoint(&url)).expect("a reply"),
        br#"{"direct":1}"#
    );
    let req = only_request(server);
    assert!(req.starts_with(b"POST /v1/things "));
}

#[test]
fn trailing_slashes_are_dropped_before_the_path() {
    let (url, server) = serve(Behavior::Ok(r#"{"ok":1}"#));
    post(&mut endpoint(&format!("{url}//"))).expect("a reply");
    assert!(only_request(server).starts_with(b"POST /v1/things "));
}

#[test]
fn unparseable_url_fails_to_build() {
    let err = Endpoint::new("http://[not a url", PATH, budgets()).expect_err("refused");
    assert!(matches!(err, EndpointError::Url { .. }), "{err:?}");
    for url in ["", "127.0.0.1:8000", "http://", "/v1"] {
        let err = Endpoint::new(url, PATH, budgets()).expect_err(url);
        assert!(
            matches!(
                err,
                EndpointError::Url { .. } | EndpointError::Scheme { .. }
            ),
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
        "http://127.0.0.1:8000/v1/things#",
    ] {
        let err = Endpoint::new(url, PATH, budgets()).expect_err(url);
        assert_eq!(
            err,
            EndpointError::Url {
                url: url.into(),
                reason: "a query or a fragment, which the endpoint's path cannot follow".into(),
            }
        );
    }
}

#[test]
fn user_information_fails_to_build_without_the_url_being_named() {
    for url in [
        "http://user:secret@127.0.0.1:8000",
        "http://user@127.0.0.1:8000/v1",
        "http://user:secret@127.0.0.1:8000?x=1",
        "https://user:secret@127.0.0.1",
    ] {
        let err = Endpoint::new(url, PATH, budgets()).expect_err(url);
        assert_eq!(err, EndpointError::Credentials, "{url}");
        assert!(!err.to_string().contains("secret"), "{err}");
    }
    Endpoint::new("http://127.0.0.1:8000/a@b", PATH, budgets()).expect("an @ in the path");
}

#[test]
fn https_scheme_rejected_naming_deferral() {
    let err = Endpoint::new("https://127.0.0.1:8000", PATH, budgets()).expect_err("refused");
    assert!(matches!(err, EndpointError::Scheme { .. }), "{err:?}");
    let text = err.to_string();
    assert!(text.contains("https"), "{text}");
    assert!(text.contains("TLS"), "{text}");

    let err = Endpoint::new("ftp://127.0.0.1", PATH, budgets()).expect_err("refused");
    assert!(matches!(err, EndpointError::Scheme { .. }), "{err:?}");
}

#[test]
fn zero_budgets_and_a_total_below_connect_are_refused() {
    let url = "http://127.0.0.1:8000";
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
        assert_eq!(
            Endpoint::new(url, PATH, budgets).expect_err("refused"),
            EndpointError::ZeroBudget
        );
    }
    let below = Budgets {
        connect: Duration::from_secs(2),
        total: Duration::from_secs(1),
    };
    assert!(matches!(
        Endpoint::new(url, PATH, below).expect_err("refused"),
        EndpointError::TotalBelowConnect { .. }
    ));
    Endpoint::new(url, PATH, Budgets::PORTED).expect("the ported budgets are taken");
}
