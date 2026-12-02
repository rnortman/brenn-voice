//! The process's tests with the wake flags and the deciding flags, and with
//! the listening flags beside them, through
//! [`main_with`], on one recording: silence, the test phrase arriving as a
//! plane wave from the first beam's angle, silence, then a front-end loss, a
//! capture's loss of known length, a break, and a loss and a break with no
//! audio between, signal between the rest. With the transcribing flags too,
//! on a recording of the test phrase and the test command, against a server
//! the test binds on the loopback address.

use std::ffi::OsString;
use std::sync::OnceLock;

use aec_beams_front_end::FLAGS;
use loopback_http::{Behavior, Server};
use recorded_series::{BLOCK, Capture, EPOCH, ROLES, STREAM_KEY, of};
use serde_json::Value;
use wake_lines::{LISTEN_EVENTS, WAKE_EVENTS};
use wake_scoring_front_end::FLAGS as WAKE_FLAGS;
use wake_scoring_front_end::{DECIDE_FLAGS, LISTEN_FLAGS};
use wire_frames::wide::LossCause;

use crate::tests::{Files, Ran, command, replay_given, reproducible, run_args, written};

use super::*;

/// The front end's values, in [`FLAGS`]' order, but the lines file's: two
/// microphones four frames apart, beams at 60 and 120 degrees, and a
/// retention a scoring replay of [`BLOCK`]-frame blocks takes.
const FRONT: [&str; FLAGS.len() - 1] = [
    "8", "9", "1", "0.99", "2", "4.0", "60,120", "40000", "256", "0", "summary",
];
/// The beams' stream key and the captured stream's, as [`FRONT`] and the
/// recording give them.
const BEAMS: u64 = 9;
const CAPTURED: u64 = STREAM_KEY as u64;
/// The wake values, in the wake flags' order: the scored microphone is 0.
const WAKE: [&str; WAKE_FLAGS.len()] = ["hey_jarvis", "0.5", "0", "0"];
/// The deciding flags and their values: an address, a saying of 6 400
/// frames, no floor, source 1.
const DECIDE: [&str; 2 * DECIDE_FLAGS.len()] = [
    "--wake-meaning",
    "address:assistant",
    "--wake-saying-frames",
    "6400",
    "--wake-level-floor-db",
    "none",
    "--wake-source",
    "1",
];

/// Silence before the phrase, and after it, in frames.
const BEFORE: u64 = 40_000;
const AFTER: u64 = 16_000;
/// The plane wave from 60 degrees reaches microphone 1 first and
/// microphone 0 this many frames later: the spacing times cos 60 degrees.
const ACROSS: u64 = 2;

/// The flag groups a replay is given beside the front end's.
#[derive(Clone, Copy, PartialEq)]
enum Given {
    /// No group but the front end's.
    FrontOnly,
    /// The wake flags and the deciding flags.
    Wake,
    /// The wake, deciding and [`LISTEN`] flags, at a retention the
    /// listening's read-back takes.
    Listening,
}

/// Replay `files` at [`FRONT`] with the flag groups `given` names, the
/// lines in a fresh file.
fn replay(files: &[(String, Vec<u8>)], given: Given) -> Ran {
    let dir = written(files);
    let path = dir.path();
    let mut front = FRONT;
    if given == Given::Listening {
        let retain = FLAGS
            .iter()
            .position(|f| *f == "--retain-frames")
            .expect("the front end takes --retain-frames");
        front[retain] = "96000";
    }
    let mut rest: Vec<&dyn AsRef<std::ffi::OsStr>> = Vec::new();
    if given != Given::FrontOnly {
        rest.extend(DECIDE.iter().map(|w| w as &dyn AsRef<std::ffi::OsStr>));
    }
    if given == Given::Listening {
        rest.extend(LISTEN.iter().map(|w| w as &dyn AsRef<std::ffi::OsStr>));
    }
    rest.push(&path);
    replay_given(&front, (given != Given::FrontOnly).then_some(&WAKE), &rest)
}

/// The two ways the recording is rolled, before the items each names.
const ROLLS: [&[usize]; 2] = [&[1, 4], &[3, 8, 9]];

/// Where the phrase starts on microphone 1, the first it reaches.
fn phrase_at() -> u64 {
    BEFORE
}

/// The phrase as the beam steered at it hears it: the mean of microphone 1
/// delayed by one frame and microphone 0 advanced by one, so from one frame
/// after it reaches microphone 1. Frames of the captured stream's clock.
fn phrase_on_the_beam() -> u64 {
    phrase_at() + ACROSS / 2
}

/// The phrase's frames, the silence around it, and nothing on the
/// reference, written from the capture's position in blocks of samples.
fn phrase(c: &mut Capture) {
    let phrase = oww_test_data::phrase_s16();
    let start = c.position();
    let frames = (BEFORE + phrase.len() as u64 + ACROSS + AFTER).div_ceil(BLOCK) * BLOCK;
    let wave = oww_test_data::phrase_across_two_mics(
        phrase_at() as usize,
        ACROSS as usize,
        frames as usize,
    );
    for block in wave.chunks(BLOCK as usize * ROLES.len()) {
        c.given(block);
    }
    assert_eq!(c.position(), start + frames);
}

/// The recording, rolled before each item `rolls` names.
fn script(rolls: &[usize]) -> Files {
    let mut c = Capture::new(&ROLES);
    for item in 0..10 {
        if rolls.contains(&item) {
            c.roll();
        }
        match item {
            0 => phrase(&mut c),
            1 => c.lost_block(),
            2 | 4 | 6 | 9 => c.blocks(12),
            3 | 7 => c.gap(LossCause::Overrun, Some(100)),
            5 | 8 => c.gap(LossCause::Overrun, None),
            _ => unreachable!(),
        }
    }
    c.end()
}

/// The recording in one file, replayed once with the wake flags.
fn scored() -> &'static Ran {
    static SCORED: OnceLock<Ran> = OnceLock::new();
    SCORED.get_or_init(|| {
        let r = replay(&script(&[]), Given::Wake);
        assert_eq!(r.code, 0, "{}", r.err);
        assert!(r.err.is_empty(), "{}", r.err);
        r
    })
}

fn u(line: &Value, key: &str) -> u64 {
    line[key]
        .as_u64()
        .unwrap_or_else(|| panic!("{key} of {line}"))
}

/// The lines of `event` about stream `stream`.
fn of_stream<'a>(lines: &'a [Value], event: &str, stream: u64) -> Vec<&'a Value> {
    of(lines, event)
        .into_iter()
        .filter(|l| l["stream_key"] == stream)
        .collect()
}

#[test]
fn a_phrase_from_a_beam_s_angle_is_claimed_on_that_beam() {
    let r = scored();
    let claims = of_stream(r.front(), "wake_claim", BEAMS);
    let claim = claims
        .iter()
        .find(|c| c["channel"] == 0)
        .unwrap_or_else(|| panic!("a claim of beam 0 among {claims:?}"));
    assert_eq!(claim["word"], "hey_jarvis");
    assert_eq!(claim["epoch_id"], format!("{EPOCH:016x}"));
    assert_eq!(claim["direction"]["kind"], "fixed_beam");
    assert_eq!(
        claim["direction"]["angle_rad"].as_f64().unwrap() as f32,
        60_f32.to_radians()
    );
    assert!(claim["score"].as_f64().unwrap() >= 0.5, "{claim}");

    let phrase = oww_test_data::phrase_f32();
    let on_beam = phrase_on_the_beam();
    let phrase_end = on_beam + phrase.len() as u64;
    let (start, end, wake_end) = (
        u(claim, "start_frame"),
        u(claim, "end_frame"),
        u(claim, "wake_end_frame"),
    );
    assert!(
        (on_beam..phrase_end).contains(&wake_end),
        "{wake_end} in the phrase's {on_beam}..{phrase_end}"
    );
    assert!(end >= wake_end && start <= on_beam, "{claim}");

    // The beam steered at the phrase is the phrase, from `on_beam`: its mean
    // square over the claim's span, at full scale 1, silence around it.
    let sum: f64 = (start..end)
        .filter_map(|i| i.checked_sub(on_beam))
        .filter_map(|k| phrase.get(k as usize))
        .map(|&x| f64::from(x) * f64::from(x))
        .sum();
    let expected = sum / (end - start) as f64;
    let level = claim["level"].as_f64().unwrap();
    assert!(
        (level - expected).abs() <= 0.01 * expected,
        "level {level}, the phrase's mean square over the span {expected}"
    );
}

#[test]
fn the_scored_microphone_crosses_and_never_claims() {
    let r = scored();
    assert!(of_stream(r.front(), "wake_claim", CAPTURED).is_empty());
    let crossings = of_stream(r.front(), "wake_crossing", CAPTURED);
    assert!(!crossings.is_empty(), "no crossing of the microphone");
    let phrase = oww_test_data::phrase_s16();
    let on_mic = phrase_at() + ACROSS;
    for crossing in crossings {
        assert_eq!(crossing["channel"], 0);
        assert_eq!(crossing["word"], "hey_jarvis");
        let wake_end = u(crossing, "wake_end_frame");
        assert!(
            (on_mic..on_mic + phrase.len() as u64).contains(&wake_end),
            "{crossing}"
        );
    }
}

#[test]
fn every_discontinuity_resets_each_scored_stream_and_no_score_spans_one() {
    let r = scored();
    let lines = r.front();
    let mut told = 0;
    for (i, line) in lines.iter().enumerate() {
        if line["event"] != "front_end_discontinuity" {
            continue;
        }
        told += 1;
        let start = u(line, "at_frame");
        let end = start + line["frames"].as_u64().unwrap_or(0);
        for (stream, reset) in [BEAMS, CAPTURED].into_iter().zip(&lines[i + 1..i + 3]) {
            assert_eq!(reset["event"], "wake_reset", "{reset}");
            assert_eq!(reset["stream_key"], stream, "{reset}");
            assert_eq!(reset["epoch_id"], line["epoch_id"], "{reset}");
            assert_eq!(
                (u(reset, "start_frame"), u(reset, "end_frame")),
                (start, end),
                "{reset} after {line}"
            );
        }
    }
    // The front-end loss, the capture's loss, the break, and the loss and
    // the break with no audio between.
    assert_eq!(told, 5);

    for stream in [BEAMS, CAPTURED] {
        let resets = of_stream(lines, "wake_reset", stream);
        assert_eq!(resets.len(), 5);
        let scores = of_stream(lines, "wake_score", stream);
        assert!(
            scores.iter().filter(|s| !s["score"].is_null()).count() > 0,
            "stream {stream} scored nothing"
        );
        for score in &scores {
            let (s, e) = (u(score, "start_frame"), u(score, "end_frame"));
            for reset in &resets {
                let (rs, re) = (u(reset, "start_frame"), u(reset, "end_frame"));
                assert!(
                    !(s < re && e > rs),
                    "{score} shares a frame with {reset}: it spans its start or \
                     end, or lies within it"
                );
            }
        }
    }
}

/// Every kind of wake event but three is written: `wake_clipped`, which the
/// phrase does not saturate; `wake_refusal`, which the wired glue cannot
/// write; and `wake_dropped`, written only where the phrase is claimed on
/// both beams. In its place, the beams' claims are as many as the requests
/// and the drops together, whatever is claimed, since the phrase is followed
/// by a discontinuity that decides its saying.
#[test]
fn the_wake_lines_of_a_recording_in_one_file_or_rolled_are_alike() {
    let wake_lines = |r: &Ran| recorded_series::reproducible(r.front(), &WAKE_EVENTS);
    let expected = wake_lines(scored());
    for event in WAKE_EVENTS {
        if !["wake_clipped", "wake_refusal", "wake_dropped"].contains(&event) {
            assert!(!of(&expected, event).is_empty(), "no {event}");
        }
    }
    assert_eq!(
        of_stream(&expected, "wake_claim", BEAMS).len(),
        of(&expected, "wake_request").len() + of(&expected, "wake_dropped").len()
    );
    for rolls in ROLLS {
        let files = script(rolls);
        assert!(files.len() > 1);
        let r = replay(&files, Given::Wake);
        assert_eq!(r.code, 0, "{}", r.err);
        assert_eq!(wake_lines(&r), expected, "rolled before {rolls:?}");
    }
}

/// The listening flags and their values: no gain, a tail of 8 000 frames and
/// a wait of 128 000, so the window the phrase opens is still open at the
/// loss after it.
const LISTEN: [&str; 2 * LISTEN_FLAGS.len()] = [
    "--listen-gain-db",
    "0",
    "--listen-wake-tail-frames",
    "8000",
    "--listen-command-wait-frames",
    "128000",
];

/// With the listening flags, the wake and listening lines, as one sequence
/// in order, are the same for the recording in one file and rolled. The
/// phrase opens a window on the granted beam, which reads speech and is
/// closed by the loss after the phrase.
#[test]
fn the_wake_and_listening_lines_of_a_recording_in_one_file_or_rolled_are_alike() {
    let events: Vec<&str> = WAKE_EVENTS
        .iter()
        .chain(LISTEN_EVENTS.iter())
        .copied()
        .collect();
    let compared = |r: &Ran| recorded_series::reproducible(r.front(), &events);
    let one = replay(&script(&[]), Given::Listening);
    assert_eq!(one.code, 0, "{}", one.err);
    assert!(one.err.is_empty(), "{}", one.err);
    let expected = compared(&one);
    assert_eq!(of(&expected, "wake_grant").len(), 1, "{expected:?}");
    assert_eq!(of(&expected, "listen_opened").len(), 1, "{expected:?}");
    assert!(!of(&expected, "speech_probability").is_empty());
    assert!(!of(&expected, "speech_onset").is_empty());
    let closed = of(&expected, "listen_closed");
    assert_eq!(closed.len(), 1, "{expected:?}");
    assert_eq!(closed[0]["reason"], "discontinuity");
    for rolls in ROLLS {
        let files = script(rolls);
        assert!(files.len() > 1);
        let r = replay(&files, Given::Listening);
        assert_eq!(r.code, 0, "{}", r.err);
        assert_eq!(compared(&r), expected, "rolled before {rolls:?}");
    }
}

/// What the service answered for the committed command clip, as the
/// transcription formats' tests quote it.
const COMMAND_REPLY: &str = r#"{"task":"transcribe","language":"en","duration":1.088,"text":"What time is it?","words":null,"segments":[{"id":1,"seek":0,"start":0.0,"end":1.0,"text":" What time is it?","tokens":[50364,708,565,307,309,30,50414],"temperature":0.0,"avg_logprob":-0.3205566368997097,"compression_ratio":0.6666666666666666,"no_speech_prob":0.0150909423828125,"words":null}]}"#;

/// Silence between the wake phrase's end and the command, and after the
/// command: long enough for its utterance to be settled.
const PAUSE: usize = 8_000;
const AFTER_COMMAND: usize = 48_000;

/// The wake phrase from [`BEFORE`], the command [`PAUSE`] frames after it,
/// and [`AFTER_COMMAND`] of silence, as a plane wave from the first beam's
/// angle, in one file.
fn phrase_then_command() -> Files {
    let phrase = oww_test_data::phrase_s16();
    let command = oww_test_data::command_s16();
    let before = BEFORE as usize;
    let at = before + phrase.len() + PAUSE;
    let frames = (at + command.len() + ACROSS as usize + AFTER_COMMAND).div_ceil(BLOCK as usize)
        * BLOCK as usize;
    let wave =
        oww_test_data::across_two_mics(&[(before, phrase), (at, command)], ACROSS as usize, frames);
    let mut c = Capture::new(&ROLES);
    for block in wave.chunks(BLOCK as usize * ROLES.len()) {
        c.given(block);
    }
    c.end()
}

/// The front end's values with a retention that holds the utterance of the
/// phrase and the command until it is settled.
fn front_for_transcribing() -> [&'static str; FLAGS.len() - 1] {
    let mut front = FRONT;
    let retain = FLAGS
        .iter()
        .position(|f| *f == "--retain-frames")
        .expect("the front end takes --retain-frames");
    front[retain] = "160000";
    front
}

/// Replay `files` with the wake, deciding and listening flags and the
/// transcribing flags naming `url`, the lines in a fresh file.
fn replay_transcribing(files: &[(String, Vec<u8>)], url: &str) -> Ran {
    let dir = written(files);
    let path = dir.path();
    let transcribing = ["--transcribe-url", url, "--transcribe-model", "small"];
    let mut rest: Vec<&dyn AsRef<std::ffi::OsStr>> = Vec::new();
    rest.extend(DECIDE.iter().map(|w| w as &dyn AsRef<std::ffi::OsStr>));
    rest.extend(LISTEN.iter().map(|w| w as &dyn AsRef<std::ffi::OsStr>));
    rest.extend(
        transcribing
            .iter()
            .map(|w| w as &dyn AsRef<std::ffi::OsStr>),
    );
    rest.push(&path);
    replay_given(&front_for_transcribing(), Some(&WAKE), &rest)
}

#[test]
fn a_replay_with_the_transcribing_flags_transcribes_the_command_and_dispatches_it() {
    let service = Server::start(Behavior::Ok(COMMAND_REPLY));
    let url = service.url().to_owned();
    let r = replay_transcribing(&phrase_then_command(), &url);
    let requests = service.requests();
    assert_eq!(r.code, 0, "{}", r.err);
    assert!(r.err.is_empty(), "{}", r.err);

    let opening: Vec<&str> = r.out.iter().map(|l| l["event"].as_str().unwrap()).collect();
    let listening = opening
        .iter()
        .position(|e| *e == "listening_started")
        .expect("listening_started");
    assert_eq!(opening[listening + 1], "transcribing_started");
    let started = r.out_of("transcribing_started")[0];
    assert_eq!(started["url"], url.as_str());
    assert_eq!(started["model"], "small");
    assert_eq!(started["rate_hz"], 16_000);

    let lines = r.front();
    let settled = of(lines, "utterance_settled");
    assert_eq!(settled.len(), 1, "{lines:?}");
    assert!(of(lines, "utterance_unread").is_empty(), "{lines:?}");
    assert!(of(lines, "transcript_failed").is_empty(), "{lines:?}");
    let transcripts = of(lines, "transcript");
    assert_eq!(transcripts.len(), 1, "{lines:?}");
    let transcript = transcripts[0];
    assert_eq!(transcript["text"], "What time is it?");
    assert_eq!(transcript["start_frame"], settled[0]["start_frame"]);
    assert_eq!(transcript["end_frame"], settled[0]["end_frame"]);
    assert_eq!(transcript["confidence"]["segments"], 1);
    let gates = of(lines, "transcript_gate");
    assert_eq!(gates.len(), 1, "{lines:?}");
    assert_eq!(gates[0]["verdict"], "dispatch");
    assert_eq!(gates[0]["provenance"], "wake");
    let at = |event: &str| lines.iter().position(|l| l["event"] == event).unwrap();
    assert!(at("utterance_settled") < at("transcript"));
    assert!(at("transcript") < at("transcript_gate"));

    assert_eq!(requests.len(), 1, "one request for the one utterance");
    let request = &requests[0];
    assert!(request.starts_with(b"POST /v1/audio/transcriptions "));
    assert!(request.windows(4).any(|w| w == b"RIFF"));
}

#[test]
fn an_https_transcribing_url_is_refused_before_anything_is_replayed() {
    let r = replay_transcribing(&phrase_then_command(), "https://127.0.0.1:9");
    assert_eq!(r.code, 2, "{}", r.err);
    assert!(r.out.is_empty());
    assert!(r.front.is_none());
    assert!(
        r.err
            .starts_with("aec_beams_replay: URL \"https://127.0.0.1:9\": https needs a TLS stack"),
        "{}",
        r.err
    );
    assert!(r.err.ends_with(&format!("{}\n", cli::usage())), "{}", r.err);
}

#[test]
fn the_front_end_s_lines_are_the_same_with_the_wake_flags_and_without() {
    let without = replay(&script(&[]), Given::FrontOnly);
    assert_eq!(without.code, 0, "{}", without.err);
    let expected = reproducible(without.front());
    assert!(!of(&expected, "front_end_discontinuity").is_empty());
    assert_eq!(reproducible(scored().front()), expected);
    assert!(without.out_of("wake_scoring_started").is_empty());
    assert!(
        without
            .front()
            .iter()
            .all(|l| !l["event"].as_str().unwrap().starts_with("wake_"))
    );
}

#[test]
fn the_opening_lines_state_the_front_end_then_the_scoring() {
    let events: Vec<&str> = scored()
        .out
        .iter()
        .map(|l| l["event"].as_str().unwrap())
        .collect();
    assert_eq!(
        events[..4],
        [
            "replay_started",
            "front_end_started",
            "wake_scoring_started",
            "wake_deciding_started"
        ]
    );
    assert_eq!(events.last(), Some(&"replay_ended"));
    let started = scored().out_of("wake_scoring_started")[0];
    assert_eq!(started["streams"][0]["stream_key"], BEAMS);
    assert_eq!(started["streams"][1]["stream_key"], CAPTURED);
}

#[test]
fn a_retention_that_takes_no_block_with_the_wake_flags_is_a_usage_error() {
    let mut c = Capture::new(&ROLES);
    c.blocks(1);
    let dir = written(&c.end());
    let scratch = tempfile::tempdir().unwrap();
    let lines_out = scratch.path().join("front.jsonl");
    let mut args = command(&FRONT, Some(&WAKE), &lines_out, &[&dir.path()]);
    let at = args.iter().position(|a| a == "--retain-frames").unwrap();
    args[at + 1] = OsString::from("16000");
    let r = run_args(&args, &lines_out);
    assert_eq!(r.code, 2, "{}", r.err);
    assert!(r.out.is_empty());
    assert_eq!(r.front(), &[] as &[Value]);
    assert!(
        r.err.starts_with(
            "aec_beams_replay: --retain-frames 16000 takes no block with the wake flags"
        ),
        "{}",
        r.err
    );
    assert!(r.err.ends_with(&format!("{}\n", cli::usage())), "{}", r.err);
}

#[test]
fn a_block_too_long_for_the_retention_mid_replay_exits_1_as_refused() {
    let mut c = Capture::with_block(&ROLES, 9_000);
    c.blocks(1);
    let r = replay(&c.end(), Given::Wake);
    assert_eq!(r.code, 1, "{}", r.err);
    let ended = r.ended();
    assert_eq!(ended["end"], "refused");
    let detail = ended["detail"].as_str().unwrap();
    assert!(
        detail.starts_with(
            "the front end refused: a block of 9000 frames is longer than \
             --retain-frames 40000"
        ),
        "{detail}"
    );
    assert!(
        r.err
            .starts_with("aec_beams_replay: the replay is not whole: "),
        "{}",
        r.err
    );
    assert!(r.err.contains(detail), "{}", r.err);
}
