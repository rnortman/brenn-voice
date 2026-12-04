//! The process's start, up to the card: the command line, the configuration
//! checked, and the bus attached.

use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::time::Instant;

use super::*;
use crate::cli::tests::{whole, with, without};

/// A record directory and a token file only its owner can read.
struct Dirs {
    record: tempfile::TempDir,
    token: tempfile::TempDir,
}

impl Dirs {
    fn new() -> Dirs {
        let token = tempfile::tempdir().unwrap();
        let path = token.path().join("token");
        std::fs::write(&path, "t0ken\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        Dirs {
            record: tempfile::tempdir().unwrap(),
            token,
        }
    }

    /// A whole command line over these directories, attaching to `bus_url`.
    fn line(&self, bus_url: &str) -> Vec<OsString> {
        whole(
            self.record.path().to_str().unwrap(),
            bus_url,
            self.token.path().join("token").to_str().unwrap(),
        )
    }

    /// Whether the record directory is as it was made: empty.
    fn untouched(&self) -> bool {
        std::fs::read_dir(self.record.path()).unwrap().count() == 0
    }
}

/// A bus URL on a port the test holds open and never answers, and the
/// listener, which says whether anything dialled it.
fn unanswered_bus() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("ws://{}/remote/loopback/ws", listener.local_addr().unwrap());
    (listener, url)
}

fn dialled(listener: &TcpListener) -> bool {
    match listener.accept() {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => false,
        Err(e) => panic!("{e}"),
    }
}

/// The process run over `args`: its exit status and what it wrote on its
/// lines.
fn run_with(args: &[OsString]) -> (u8, Vec<u8>) {
    let mut out = Vec::new();
    let status = main_with(args, &mut out, Path::new(PROC), &GRAPHS);
    (status, out)
}

#[test]
fn a_command_line_it_does_not_understand_exits_2_before_anything_is_opened() {
    let dirs = Dirs::new();
    let (listener, url) = unanswered_bus();
    let line = dirs.line(&url);
    let mut lines = vec![
        Vec::new(),
        vec![OsString::from("--bogus"), "x".into()],
        [&line[..], &line[..2]].concat(),
        [&line[..], &[OsString::from("--play"), "reply.wav".into()]].concat(),
    ];
    // One flag of each group missing.
    for flag in [
        "--card",
        "--record-dir",
        "--playback-mixer",
        "--front-end-queue-blocks",
        "--retain-frames",
        "--wake-word",
        "--wake-meaning",
        "--listen-gain-db",
        "--transcribe-url",
        "--gate-no-speech-max",
        "--room",
        "--route-name",
        "--bus-url",
        "--speech-url",
        "--turn-record-detail",
    ] {
        lines.push(without(&line, flag));
    }
    for args in &lines {
        let (status, out) = run_with(args);
        assert_eq!(status, USAGE_ERROR, "{args:?}");
        assert!(out.is_empty(), "{args:?}");
    }
    assert!(dirs.untouched());
    assert!(!dialled(&listener));
}

#[test]
fn a_configuration_the_pipeline_refuses_exits_2_before_the_bus_is_dialled() {
    let dirs = Dirs::new();
    let (listener, url) = unanswered_bus();
    let line = dirs.line(&url);
    for (flag, value) in [
        ("--continuation-wait-s", "0"),
        ("--retain-frames", "1"),
        ("--wake-meaning", "address:elsewhere"),
        ("--route-utterances", "not a channel"),
        ("--transcribe-url", "https://127.0.0.1:9"),
        ("--speech-url", "https://127.0.0.1:9"),
    ] {
        let (status, out) = run_with(&with(&line, flag, value));
        assert_eq!(status, USAGE_ERROR, "{flag} {value}");
        assert!(out.is_empty(), "{flag} {value}");
    }
    assert!(dirs.untouched());
    assert!(!dialled(&listener));
}

#[test]
fn the_whole_line_s_configuration_is_one_the_pipeline_takes() {
    let dirs = Dirs::new();
    let line = dirs.line("ws://127.0.0.1:9/bus");
    let args = cli::parse(&line).unwrap();
    check(&args, models(&GRAPHS).unwrap()).unwrap();
}

#[test]
fn a_bus_nothing_answers_exits_1_after_the_first_attach_wait_and_no_card_is_looked_for() {
    let dirs = Dirs::new();
    let url = {
        let (listener, url) = unanswered_bus();
        drop(listener);
        url
    };
    let started = Instant::now();
    let (status, out) = run_with(&dirs.line(&url));
    assert_eq!(status, flex_card::FAILED);
    assert!(started.elapsed() >= Duration::from_millis(300));
    // The card's name matches none, and no `capture_failed` is written: the
    // card was not looked for.
    assert!(out.is_empty(), "{}", String::from_utf8_lossy(&out));
    assert!(dirs.untouched());
}

#[test]
fn a_token_file_others_can_read_exits_1_before_the_bus_is_dialled() {
    let dirs = Dirs::new();
    let (listener, url) = unanswered_bus();
    let token = dirs.token.path().join("token");
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o644)).unwrap();
    let (status, out) = run_with(&dirs.line(&url));
    assert_eq!(status, flex_card::FAILED);
    assert!(out.is_empty());
    assert!(dirs.untouched());
    assert!(!dialled(&listener));
}
