//! The process's tests with `[wake]`, its word and `[deciding]`, and with
//! `[listening]` beside them, through
//! [`main_with`], on one recording: silence, the test phrase arriving as a
//! plane wave from the first beam's angle, silence, then a front-end loss, a
//! capture's loss of known length, a break, and a loss and a break with no
//! audio between, signal between the rest. With `[transcription]` too,
//! on a recording of the test phrase and the test command, against a server
//! the test binds on the loopback address.
//!
//! Every statement here is the example's, `settings.example.toml`, with
//! its word's head the pinned `hey_jarvis` as a file, sections cut and the
//! retention restated: two microphones four frames
//! apart, beams at 60 and 120 degrees, `summary` lines; the word an address,
//! a saying of 6 400 frames, no floor, source 1, the scored microphone 0; no
//! listening gain, a tail of 8 000 frames and a wait of 128 000, so the
//! window the phrase opens is still open at the loss after it.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use loopback_http::{Behavior, Server};
use recorded_series::{BLOCK, Capture, EPOCH, ID, ROLES, STREAM_KEY, name, of};
use serde_json::Value;
use settings::quoted;
use statement_text::{cut, restated};
use wake_lines::{LISTEN_EVENTS, WAKE_EVENTS};
use wire_frames::wide::{FrontEndDropCause, LossCause};

use crate::cli::tests::example;
use crate::tests::{Files, Ran, command, replay_given, reproducible, run_args, written};

use super::*;

/// The beams' stream key and the captured stream's, as the example and the
/// recording give them.
const BEAMS: u64 = 9;
const CAPTURED: u64 = STREAM_KEY as u64;

/// [`example`] with each section of `cut_out` left out and
/// `front_end.retain_frames` restated.
fn statement(cut_out: &[&str], retain_frames: u32) -> String {
    let text = cut_out
        .iter()
        .fold(example(), |text, header| cut(&text, header));
    restated(
        &text,
        "[front_end]",
        "retain_frames",
        &retain_frames.to_string(),
    )
}

/// The sections [`Given`] leaves out, the later first.
const LISTENING_ON: [&str; 1] = ["[transcription]"];
const WAKE_ON: [&str; 2] = ["[transcription]", "[listening]"];
const FRONT_ONLY: [&str; 5] = [
    "[transcription]",
    "[listening]",
    "[deciding]",
    "[[word]]",
    "[wake]",
];

/// Silence before the phrase, and after it, in frames.
const BEFORE: u64 = 40_000;
const AFTER: u64 = 16_000;
/// The plane wave from 60 degrees reaches microphone 1 first and
/// microphone 0 this many frames later: the spacing times cos 60 degrees.
const ACROSS: u64 = 2;

/// The sections a replay is given beside the front end's.
#[derive(Clone, Copy, PartialEq)]
enum Given {
    /// No section but the front end's, at a retention of 40 000 frames.
    FrontOnly,
    /// `[wake]`, its word and `[deciding]`, at a retention a scoring replay
    /// of [`BLOCK`]-frame blocks takes, 40 000 frames.
    Wake,
    /// `[listening]` as well, at a retention the listening's read-back
    /// takes, 96 000 frames.
    Listening,
}

/// The statement of `given`.
fn given_statement(given: Given) -> String {
    match given {
        Given::FrontOnly => statement(&FRONT_ONLY, 40_000),
        Given::Wake => statement(&WAKE_ON, 40_000),
        Given::Listening => statement(&LISTENING_ON, 96_000),
    }
}

/// Replay `files` with the sections `given` names, the lines in a fresh
/// file; with the wake sections, beside the heads file of their heads.
fn replay(files: &[(String, Vec<u8>)], given: Given) -> Ran {
    let dir = written(files);
    let text = given_statement(given);
    if given != Given::FrontOnly {
        save_heads(dir.path(), &scoring_of(&text));
    }
    replay_given(&text, &[&dir.path()])
}

/// The heads of the words of `text`, a statement with the wake sections, as
/// a replay reads them.
pub(crate) fn scoring_of(text: &str) -> Vec<run_heads::Head> {
    let args = cli::parse(&statement_text::written(text).with(["/rec"]).line).unwrap();
    let words = args.wake.expect("the wake sections").scoring.words;
    run_heads::stated(
        &names_and_models(&words),
        read_heads(&words).unwrap().sha256(),
    )
    .unwrap()
}

/// `heads` saved as run 1's heads file in `dir`, which holds run 1's
/// recording, as `flex_capture` saves it.
pub(crate) fn save_heads(dir: &Path, heads: &[run_heads::Head]) {
    run_heads::save(dir, 1, ID, heads).unwrap();
}

/// Run 1's heads file in `dir`.
fn heads_path(dir: &Path) -> PathBuf {
    let name = run_heads::Name::first(run_heads::KIND, 1, ID).unwrap();
    dir.join(name.to_string())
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
            1 => c.dropped_block(FrontEndDropCause::QueueFull),
            2 | 4 | 6 | 9 => c.blocks(12),
            3 | 7 => c.gap(LossCause::Overrun, Some(100)),
            5 | 8 => c.gap(LossCause::Overrun, None),
            _ => unreachable!(),
        }
    }
    c.end()
}

/// The recording in one file, replayed once with the wake sections.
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

/// With `[listening]`, the wake and listening lines, as one sequence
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

/// Replay `files` with every section of the example, `transcription.url`
/// restated as `url`, at a retention that holds the utterance of the phrase
/// and the command until it is settled, the lines in a fresh file.
fn replay_transcribing(files: &[(String, Vec<u8>)], url: &str) -> Ran {
    let dir = written(files);
    let text = restated(
        &statement(&[], 160_000),
        "[transcription]",
        "url",
        &quoted(url),
    );
    save_heads(dir.path(), &scoring_of(&text));
    replay_given(&text, &[&dir.path()])
}

#[test]
fn a_replay_with_transcription_transcribes_the_command_and_dispatches_it() {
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
fn a_replay_sends_the_wake_word_s_phrase_as_wake_phrase_says_and_states_it() {
    let dir = written(&phrase_then_command());
    save_heads(dir.path(), &scoring_of(&statement(&[], 160_000)));
    for (wake_phrase, sent) in [
        ("prompt", Some("prompt")),
        ("hotwords", Some("hotwords")),
        ("none", None),
    ] {
        let service = Server::start(Behavior::Ok(COMMAND_REPLY));
        let text = restated(
            &statement(&[], 160_000),
            "[transcription]",
            "url",
            &quoted(service.url()),
        );
        let text = restated(
            &text,
            "[transcription]",
            "wake_phrase",
            &quoted(wake_phrase),
        );
        let r = replay_given(&text, &[&dir.path()]);
        let requests = service.requests();
        assert_eq!(r.code, 0, "{wake_phrase}: {}", r.err);

        let started = r.out_of("transcribing_started")[0];
        assert_eq!(started["wake_phrase"], wake_phrase);
        assert_eq!(started["hint_window_frames"], 6_400);
        assert_eq!(started["language"], Value::Null);
        assert_eq!(started.get("prompt"), None);
        assert_eq!(started.get("hotwords"), None);
        assert_eq!(of(r.front(), "transcript")[0]["hint_word"], "hey_jarvis");

        assert_eq!(requests.len(), 1, "one request for the one utterance");
        let request = String::from_utf8_lossy(&requests[0]);
        assert!(!request.contains("name=\"language\""), "{request}");
        for part in ["prompt", "hotwords"] {
            let named = format!("name=\"{part}\"\r\n\r\nhey jarvis\r\n");
            assert_eq!(
                request.contains(&named),
                sent == Some(part),
                "{wake_phrase}, part {part}: {request}"
            );
        }
    }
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
fn the_front_end_s_lines_are_the_same_with_the_wake_sections_and_without() {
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

/// A second `[[word]]` named `name`, scored by the head in the file
/// `model`: a command on `pod.command`.
fn second_word(name: &str, model: &std::path::Path) -> String {
    format!(
        "\n[[word]]\nname = \"{name}\"\nmodel = {}\nphrase = \"alexa\"\n\
         threshold = 0.5\nmeaning = \"command\"\nchannel = \"pod.command\"\n\
         level_floor_db = \"none\"\n",
        quoted(model.to_str().unwrap())
    )
}

#[test]
fn a_word_whose_head_cannot_be_read_or_is_refused_is_exit_1_naming_its_key() {
    let dir = written(&script(&[]));
    let heads = tempfile::tempdir().unwrap();
    let missing = heads.path().join("no such head.onnx");
    let wrong = heads.path().join("identity.onnx");
    std::fs::write(&wrong, oww_test_graphs::IDENTITY_OVER_A_WINDOW).unwrap();
    for head in [&missing, &wrong] {
        let text = format!(
            "{}{}",
            given_statement(Given::Wake),
            second_word("alexa", head)
        );
        let r = replay_given(&text, &[&dir.path()]);
        assert_eq!(r.code, 1, "{}", r.err);
        assert!(r.out.is_empty());
        assert!(r.front.is_none());
        assert!(
            r.err.starts_with(&format!(
                "aec_beams_replay: word[1].model: {}: ",
                head.display()
            )),
            "{}",
            r.err
        );
        assert!(!r.err.contains(&cli::usage()), "{}", r.err);
    }
}

#[test]
fn each_word_is_scored_by_the_head_its_model_names() {
    let dir = written(&script(&[]));
    let text = format!(
        "{}{}",
        given_statement(Given::Wake),
        second_word("alexa", &oww_test_data::head_path("alexa"))
    );
    save_heads(dir.path(), &scoring_of(&text));
    let r = replay_given(&text, &[&dir.path()]);
    assert_eq!(r.code, 0, "{}", r.err);
    let started = r.out_of("wake_scoring_started")[0];
    let words: Vec<&str> = started["words"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["word"].as_str().unwrap())
        .collect();
    assert_eq!(words, ["hey_jarvis", "alexa"]);
    let scores = of(r.front(), "wake_score");
    for word in ["hey_jarvis", "alexa"] {
        assert!(scores.iter().any(|l| l["word"] == word), "{word}");
    }
    // The phrase is "Hey Jarvis": only its word claims.
    let claims = of(r.front(), "wake_claim");
    assert!(!claims.is_empty());
    assert!(claims.iter().all(|l| l["word"] == "hey_jarvis"));
}

#[test]
fn a_retention_that_takes_no_block_with_the_wake_sections_is_a_usage_error() {
    let mut c = Capture::new(&ROLES);
    c.blocks(1);
    let dir = written(&c.end());
    let scratch = tempfile::tempdir().unwrap();
    let lines_out = scratch.path().join("front.jsonl");
    let text = statement(&WAKE_ON, 16_000);
    save_heads(dir.path(), &scoring_of(&text));
    let r = run_args(&command(&text, &lines_out, &[&dir.path()]).line, &lines_out);
    assert_eq!(r.code, 2, "{}", r.err);
    assert!(r.out.is_empty());
    assert_eq!(r.front(), &[] as &[Value]);
    assert!(
        r.err.starts_with(
            "aec_beams_replay: front_end.retain_frames 16000 takes no block with [wake]"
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
             front_end.retain_frames 40000"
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

/// A short recording of run 1, four blocks of signal, rolled after the
/// second where `rolled`.
fn short(rolled: bool) -> Files {
    let mut c = Capture::new(&ROLES);
    c.blocks(2);
    if rolled {
        c.roll();
    }
    c.blocks(2);
    c.end()
}

/// `heads` as run 1's heads file in `dir`, in place of any there.
fn restate_heads(dir: &Path, heads: &[run_heads::Head]) {
    let path = heads_path(dir);
    if path.exists() {
        std::fs::remove_file(path).unwrap();
    }
    save_heads(dir, heads);
}

/// The replay of `paths` with the wake sections, refused for its heads:
/// exit `code`, the usage line where it is 2, nothing on stdout and no lines
/// file; then the same replay with `--unchecked-heads`, exit 0 with the wake
/// scoring started. The refusal's text.
fn refused_for_heads(paths: &[&dyn AsRef<std::ffi::OsStr>], code: u8) -> String {
    let text = given_statement(Given::Wake);
    let r = replay_given(&text, paths);
    assert_eq!(r.code, code, "{}", r.err);
    assert_eq!(
        r.err.ends_with(&format!("{}\n", cli::usage())),
        code == EXIT_USAGE,
        "{}",
        r.err
    );
    assert!(r.out.is_empty(), "{:?}", r.out);
    assert!(r.front.is_none());

    let flag = OsString::from(cli::UNCHECKED_HEADS_FLAG);
    let mut unchecked: Vec<&dyn AsRef<std::ffi::OsStr>> = vec![&flag];
    unchecked.extend_from_slice(paths);
    let unchecked = replay_given(&text, &unchecked);
    assert_eq!(unchecked.code, EXIT_OK, "{}", unchecked.err);
    assert_eq!(unchecked.err, "");
    assert_eq!(unchecked.out_of("wake_scoring_started").len(), 1);
    r.err
}

#[test]
fn a_recording_with_no_heads_file_is_exit_2_naming_the_run_the_file_and_the_flag() {
    let dir = written(&short(false));
    let why = refused_for_heads(&[&dir.path()], EXIT_USAGE);
    let name = run_heads::Name::first(run_heads::KIND, 1, ID).unwrap();
    assert!(
        why.starts_with(&format!(
            "{PROGRAM}: run 1 of {}: no {name} beside the recording: the recording has no \
             statement of its heads: give --unchecked-heads to replay with the heads the \
             statement names\n",
            dir.path().display()
        )),
        "{why}"
    );
}

#[test]
fn heads_that_differ_from_the_run_s_are_exit_2_naming_where_they_part() {
    let dir = written(&short(false));
    let ours = scoring_of(&given_statement(Given::Wake));
    let mut theirs = ours.clone();
    theirs[0].sha256 = "0".repeat(64);
    theirs[0].path = "/elsewhere/hey_jarvis.onnx".to_owned();
    restate_heads(dir.path(), &theirs);
    let why = refused_for_heads(&[&dir.path()], EXIT_USAGE);
    assert!(
        why.starts_with(&format!(
            "{PROGRAM}: {}: word 0: the run scored hey_jarvis with the head read from \
             /elsewhere/hey_jarvis.onnx, SHA-256 {}, and this scoring has hey_jarvis with the \
             head read from {}, SHA-256 {}: give --unchecked-heads to replay with the heads \
             the statement names\n",
            heads_path(dir.path()).display(),
            theirs[0].sha256,
            ours[0].path,
            ours[0].sha256
        )),
        "{why}"
    );

    let two = [ours.clone(), ours].concat();
    restate_heads(dir.path(), &two);
    let why = refused_for_heads(&[&dir.path()], EXIT_USAGE);
    assert!(
        why.contains("the run scored 2 word(s) and this scoring has 1"),
        "{why}"
    );
}

#[test]
fn a_malformed_heads_file_is_exit_1_naming_it() {
    let dir = written(&short(false));
    std::fs::write(heads_path(dir.path()), "{\"heads\": [}\n").unwrap();
    let why = refused_for_heads(&[&dir.path()], EXIT_FAILED);
    assert!(
        why.starts_with(&format!(
            "{PROGRAM}: {} is not a heads file: ",
            heads_path(dir.path()).display()
        )),
        "{why}"
    );
}

#[test]
fn files_handed_by_name_are_checked_against_the_heads_file_beside_the_first() {
    let files = short(true);
    assert_eq!(files.len(), 2);
    let text = given_statement(Given::Wake);
    let dir = written(&files);
    save_heads(dir.path(), &scoring_of(&text));
    let (first, second) = (dir.path().join(name(0)), dir.path().join(name(1)));
    let r = replay_given(&text, &[&second, &first]);
    assert_eq!(r.code, EXIT_OK, "{}", r.err);
    assert_eq!(r.err, "");

    // The first file in one directory and the second in another: the heads
    // file is looked for beside the first.
    let (a, b) = (written(&files[..1]), written(&files[1..]));
    let (first, second) = (a.path().join(name(0)), b.path().join(name(1)));
    save_heads(b.path(), &scoring_of(&text));
    let why = refused_for_heads(&[&first, &second], EXIT_USAGE);
    assert!(
        why.starts_with(&format!("{PROGRAM}: run 1 of {}: no ", a.path().display())),
        "{why}"
    );
    save_heads(a.path(), &scoring_of(&text));
    let r = replay_given(&text, &[&second, &first]);
    assert_eq!(r.code, EXIT_OK, "{}", r.err);
}

#[test]
fn one_file_whose_name_states_no_run_is_exit_2_with_the_wake_sections() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("capture.flog");
    std::fs::write(&file, &short(false)[0].1).unwrap();
    let why = refused_for_heads(&[&file], EXIT_USAGE);
    assert!(
        why.starts_with(&format!(
            "{PROGRAM}: {}: the file's name states no run, so no statement of the run's heads \
             is found: give --unchecked-heads to replay with the heads the statement names\n",
            file.display()
        )),
        "{why}"
    );
    let r = replay_given(&given_statement(Given::FrontOnly), &[&file]);
    assert_eq!(r.code, EXIT_OK, "{}", r.err);
}

#[test]
fn a_run_that_scored_no_wake_word_is_scored_with_one_line_on_stderr() {
    let dir = written(&script(&[]));
    save_heads(dir.path(), &[]);
    let r = replay_given(&given_statement(Given::Wake), &[&dir.path()]);
    assert_eq!(r.code, EXIT_OK, "{}", r.err);
    assert_eq!(
        r.err,
        format!(
            "{PROGRAM}: {} states that the run scored no wake word: this replay's heads are \
             compared with nothing\n",
            heads_path(dir.path()).display()
        )
    );
    let wake_lines = |r: &Ran| recorded_series::reproducible(r.front(), &WAKE_EVENTS);
    assert_eq!(wake_lines(&r), wake_lines(scored()));
}

#[test]
fn without_the_wake_sections_no_heads_file_is_looked_for() {
    let dir = written(&short(false));
    let (flag, path) = (OsString::from(cli::UNCHECKED_HEADS_FLAG), dir.path());
    let text = given_statement(Given::FrontOnly);
    let lines: [&[&dyn AsRef<std::ffi::OsStr>]; 2] = [&[&path], &[&flag, &path]];
    for rest in lines {
        let r = replay_given(&text, rest);
        assert_eq!(r.code, EXIT_OK, "{}", r.err);
        assert_eq!(r.err, "");
    }
}
