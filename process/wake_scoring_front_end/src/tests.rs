//! The consumer's build, its refusals, the block bound, its lines around a
//! discontinuity, the listening, and the transcribing with a scripted
//! transcriber.

use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};

use aec_beams_front_end::replay::Replayed;
use aec_beams_front_end::{FrontArgs, LinesArgs, PipelineArgs};
use audio_input::{ChannelRole, Gap, InputBlock, LossCause, SampleFormat, StreamSpec};
use block_relay::{Consumer, Handed};
use brenn_stage::{Addressed, ClockId, ClockSpec, EpochId, Message, Planar, Span, StreamKey};
use event_lines::Lines;
use front_end_lines::Detail;
use openai_transcription::PhraseAs;
use openwakeword::{REFRACTORY_SAMPLES, heard_frames};
use openwakeword_embeddings::EMBEDDING_TIMING;
use oww_test_data::{models, models_failing_at_the_first_score};
use recorded_series::Shared;
use serde_json::Value;
use transcript::{Audio, Confidence, Failure, FailureKind, Phrase, Transcriber, Transcript};
use wake_claim::{Direction, WakeClaim};
use wake_hint::WakeHints;
use wake_policy::{Meaning, WakeRequest};
use wake_scoring_pipeline::{Models, ScoringError};

use crate::listen::{Listening, Transcribe};
use crate::{
    Built, DecideArgs, ListenArgs, MeaningArg, TranscribeArgs, Transcribing, WakeArgs, WakeConfig,
    WakeError, WakeFrontEnd, WordArgs, build, gain_factor,
};

/// The reach back of the pinned heads, each of a window of sixteen.
const HEARD: u64 = heard_frames(16);

const ROLES: [ChannelRole; 3] = [
    ChannelRole::PlaybackReference,
    ChannelRole::Microphone { index: 0 },
    ChannelRole::Microphone { index: 1 },
];
const CAPTURED: StreamKey = StreamKey(7);
const EPOCH: EpochId = EpochId(0x00ab_cdef_0123_4567);

fn clock(hz: u32) -> ClockSpec {
    ClockSpec {
        id: ClockId(3),
        nominal_hz: NonZeroU32::new(hz).unwrap(),
    }
}

fn spec(hz: u32) -> StreamSpec<'static> {
    StreamSpec::new(hz, SampleFormat::S16Le, &ROLES).unwrap()
}

/// [`build`] over the captured stream [`CAPTURED`] at `hz`.
fn build_at(
    front: &FrontArgs,
    wake: &WakeArgs,
    models: impl Into<Models>,
    hz: u32,
) -> Result<Built, String> {
    let wake = WakeConfig {
        scoring: wake.clone(),
        deciding: None,
        listening: None,
    };
    build(
        front,
        &wake,
        models.into(),
        CAPTURED,
        clock(hz),
        spec(hz),
        None,
    )
}

/// [`build`] at 16 kHz with `deciding`.
fn build_deciding(
    front: &FrontArgs,
    deciding: &Decided,
    models: impl Into<Models>,
) -> Result<Built, String> {
    build(
        front,
        &deciding.config(None),
        models.into(),
        CAPTURED,
        clock(16_000),
        spec(16_000),
        None,
    )
}

/// A deciding and the words it decides: `[deciding]`'s two keys, and the
/// words' tables, each with its own meaning and floor.
#[derive(Clone)]
struct Decided {
    words: Vec<WordArgs>,
    saying_frames: u64,
    source: u32,
}

impl Decided {
    /// [`wake`] with these words, this deciding and `listening`.
    fn config(&self, listening: Option<&ListenArgs>) -> WakeConfig {
        WakeConfig {
            scoring: WakeArgs {
                words: self.words.clone(),
                ..wake()
            },
            deciding: Some(DecideArgs {
                saying_frames: self.saying_frames,
                source: self.source,
            }),
            listening: listening.cloned(),
        }
    }
}

/// [`wake`]'s word as an address to `assistant` with the floor of
/// `level_floor_db`, a saying of 6 400 frames, source 5.
fn deciding(level_floor_db: Option<f64>) -> Decided {
    let mut words = wake().words;
    words[0].level_floor_db = level_floor_db;
    Decided {
        words,
        saying_frames: 6_400,
        source: 5,
    }
}

fn front(retain_frames: usize) -> FrontArgs {
    FrontArgs {
        pipeline: PipelineArgs {
            cancelled_stream_key: 8,
            beams_stream_key: 9,
            canceller_partitions: 1,
            canceller_drift: 0.99,
            array_mics: 2,
            array_spacing_frames: 1.0,
            beam_angles_deg: vec![60.0, 120.0],
            retain_frames,
            reference_block_frames: 256,
            reference_floor: 0.0,
        },
        lines: LinesArgs {
            lines: Detail::Summary,
            lines_out: "front.jsonl".to_owned(),
        },
    }
}

/// [`front`] with the line array's spacing at four frames.
fn spaced(retain_frames: usize) -> FrontArgs {
    let mut front = front(retain_frames);
    front.pipeline.array_spacing_frames = 4.0;
    front
}

/// One word, `hey_jarvis` at 0.5, an address to `assistant` with no floor.
fn wake() -> WakeArgs {
    WakeArgs {
        words: vec![word("hey_jarvis", address("assistant"))],
        gain_db: 0.0,
        mic: 1,
    }
}

/// A word of `name` at threshold 0.5 meaning `meaning`, with no floor, its
/// head stated as a release file's name. Nothing here reads it.
fn word(name: &str, meaning: MeaningArg) -> WordArgs {
    WordArgs {
        name: name.to_owned(),
        model: format!("{name}_v0.1.onnx"),
        threshold: 0.5,
        meaning,
        level_floor_db: None,
        phrase: name.replace('_', " "),
    }
}

fn address(route: &str) -> MeaningArg {
    MeaningArg::Address(route.to_owned())
}

fn command(channel: &str) -> MeaningArg {
    MeaningArg::Command(channel.to_owned())
}

/// The two stages' lags together, as the front end of [`front`] has them.
fn lags() -> u64 {
    let built =
        aec_beams_front_end::build(&front(16_000), CAPTURED, clock(16_000), spec(16_000)).unwrap();
    let (_, announcement) = built.start(EPOCH, Lines::new("test", Vec::new()));
    let started = announcement.started(None);
    started.canceller_timing.lag + started.beams_timing.lag
}

/// `frames` frames of the three channels from `first`, a quiet tone on
/// each microphone and silence on the reference.
fn pcm(first: u64, frames: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(frames * ROLES.len() * 2);
    for i in 0..frames {
        let t = (first + i as u64) as f64;
        let s = (1_000.0 * (t * 0.05).sin()) as i16;
        for sample in [0, s, s / 2] {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
    }
    bytes
}

fn block(first: u64, bytes: &[u8]) -> Handed<'_> {
    Handed::Block(InputBlock::new(spec(16_000), first, bytes).unwrap())
}

fn built(retain_frames: usize, out: Shared) -> WakeFrontEnd<Shared> {
    build_at(&front(retain_frames), &wake(), models(), 16_000)
        .unwrap_or_else(|e| panic!("{e}"))
        .start(EPOCH, Lines::new("test", out))
}

#[test]
fn the_consumer_is_a_relay_s_consumer_and_a_replay_s() {
    fn consumer<C: Consumer + Replayed>() {}
    consumer::<WakeFrontEnd<Shared>>();
    consumer::<WakeFrontEnd<std::fs::File>>();
}

#[test]
fn a_wake_microphone_not_in_the_array_is_refused() {
    let mut beyond = wake();
    beyond.mic = 2;
    let refused = build_at(&front(64_000), &beyond, models(), 16_000)
        .err()
        .unwrap();
    assert_eq!(refused, "wake.mic 2 is not below front_end.array_mics 2");
}

#[test]
fn a_recording_at_another_rate_is_refused() {
    let refused = build_at(&front(64_000), &wake(), models(), 48_000)
        .err()
        .unwrap();
    assert_eq!(
        refused,
        "the wake scoring takes a stream at 16000 Hz and the captured stream is at 48000 Hz"
    );
}

#[test]
fn a_retention_that_takes_no_block_is_refused_naming_both_terms() {
    let lags = lags();
    let least = lags + HEARD;
    for retain in [16_000, least as usize] {
        let refused = build_at(&front(retain), &wake(), models(), 16_000)
            .err()
            .unwrap();
        assert_eq!(
            refused,
            format!(
                "front_end.retain_frames {retain} takes no block with [wake]: it must be at \
                 least the stages' lags ({lags} frames) plus the wake heads' \
                 reach back (31840 frames) plus the frames of the longest block handed"
            )
        );
    }
    let out = Shared::default();
    built(least as usize + 1, out.clone());
    assert!(out.lines().is_empty());
}

/// With a head of 22 beside a pinned head of 16, the least retention is
/// 7 680 frames more than with heads of 16 alone, and the refusal states the
/// longer reach back.
#[test]
fn a_head_of_22_raises_the_least_retention_by_7_680_frames() {
    let lags = lags();
    let mut two = wake();
    two.words.push(word("of_22", address("assistant")));
    let least = lags + heard_frames(22);
    assert_eq!(least, lags + HEARD + 7_680);
    for retain in [lags + HEARD + 1, least] {
        let refused = build_at(
            &front(retain as usize),
            &two,
            oww_test_data::models_beside_a_head_of_22(),
            16_000,
        )
        .err()
        .unwrap();
        assert_eq!(
            refused,
            format!(
                "front_end.retain_frames {retain} takes no block with [wake]: it must be at \
                 least the stages' lags ({lags} frames) plus the wake heads' \
                 reach back (39520 frames) plus the frames of the longest block handed"
            )
        );
    }
    let built = build_at(
        &front(least as usize + 1),
        &two,
        oww_test_data::models_beside_a_head_of_22(),
        16_000,
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(built.longest_block(), 1);
    assert_eq!(built.least_retain_frames(320), least + 320);

    let out = Shared::default();
    built
        .start(EPOCH, Lines::new("test", Shared::default()))
        .started(&mut Lines::new("test", out.clone()));
    let started = &out.lines()[1];
    assert_eq!(started["event"], "wake_scoring_started");
    assert_eq!(
        started["words"],
        serde_json::json!([
            { "word": "hey_jarvis", "threshold": 0.5, "window": 16 },
            { "word": "of_22", "threshold": 0.5, "window": 22 },
        ])
    );
    assert_eq!(started["scorer"]["heard_frames"], 39_520);
    assert_eq!(started["scorer"]["lag_frames"], 1_279);
    assert_eq!(started["scorer"]["context_frames"], 12_800 + 21 * 1_280);
}

#[test]
fn a_front_end_the_pipeline_refuses_is_its_usage_text() {
    let mut odd = front(64_000);
    odd.pipeline.beams_stream_key = CAPTURED.0;
    let refused = build_at(&odd, &wake(), models(), 16_000).err().unwrap();
    assert!(refused.starts_with("the front end: "), "{refused}");
}

#[test]
fn a_block_over_the_bound_is_refused_before_anything_changes() {
    let longest = 640;
    let retain = (lags() + HEARD) as usize + longest;
    let out = Shared::default();
    let mut consumer = built(retain, out.clone());

    let long = pcm(0, longest + 1);
    match consumer.handed(block(0, &long)) {
        Err(error @ WakeError::BlockTooLong { .. }) => assert_eq!(
            error.to_string(),
            format!(
                "a block of {} frames is longer than front_end.retain_frames {retain} lets the \
                 wake scoring read; a block of that length needs front_end.retain_frames {} or \
                 more",
                longest + 1,
                retain + 1
            )
        ),
        other => panic!("{other:?}"),
    }
    assert!(out.lines().is_empty());

    // The pipeline still expects frame 0: the refusal changed nothing.
    let mut first = 0;
    for _ in 0..80 {
        let bytes = pcm(first, longest);
        consumer.handed(block(first, &bytes)).unwrap();
        first += longest as u64;
    }
    let scores: Vec<Value> = out
        .lines()
        .into_iter()
        .filter(|l| l["event"] == "wake_score")
        .collect();
    assert!(!scores.is_empty());
    for stream in [9, CAPTURED.0] {
        assert!(
            scores.iter().any(|l| l["stream_key"] == stream),
            "no score of stream {stream}"
        );
    }
    assert!(
        scores
            .iter()
            .all(|l| l["epoch_id"] == "00abcdef01234567" && l["word"] == "hey_jarvis")
    );
}

#[test]
fn each_discontinuity_is_followed_by_a_reset_per_scored_stream_over_its_span() {
    let out = Shared::default();
    let mut consumer = built(64_000, out.clone());
    let bytes = pcm(0, 3_200);
    consumer.handed(block(0, &bytes)).unwrap();
    consumer
        .handed(Handed::Gap(Gap {
            at_frame: 3_200,
            frames: Some(320),
            cause: LossCause::Overrun,
        }))
        .unwrap();
    let bytes = pcm(3_520, 3_200);
    consumer.handed(block(3_520, &bytes)).unwrap();
    consumer
        .handed(Handed::Gap(Gap {
            at_frame: 6_720,
            frames: None,
            cause: LossCause::Suspend,
        }))
        .unwrap();
    consumer
        .handed(Handed::NotTaken(
            brenn_stage::Span::new(6_720, 7_040).unwrap(),
        ))
        .unwrap();

    let lines = out.lines();
    let discontinuities: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l["event"] == "front_end_discontinuity")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(discontinuities.len(), 3);
    for (i, (start, end)) in
        discontinuities
            .into_iter()
            .zip([(3_200, 3_520), (6_720, 6_720), (6_720, 7_040)])
    {
        assert_eq!(lines[i]["at_frame"], start);
        for (line, stream) in lines[i + 1..i + 3].iter().zip([9, CAPTURED.0]) {
            assert_eq!(line["event"], "wake_reset", "{line}");
            assert_eq!(line["stream_key"], stream);
            assert_eq!(line["epoch_id"], "00abcdef01234567");
            assert_eq!(line["start_frame"], start);
            assert_eq!(line["end_frame"], end);
        }
    }
}

#[test]
fn the_opening_lines_are_the_front_end_s_then_the_scoring_s() {
    let consumer = built(64_000, Shared::default());
    let out = Shared::default();
    let mut lines = Lines::new("test", out.clone());
    consumer.started(&mut lines);
    let opening = out.lines();
    assert_eq!(opening.len(), 2);
    assert_eq!(opening[0]["event"], "front_end_started");
    assert!(opening[0].get("queue_blocks").is_none());
    let started = &opening[1];
    assert_eq!(started["event"], "wake_scoring_started");
    assert_eq!(
        started["words"],
        serde_json::json!([{ "word": "hey_jarvis", "threshold": 0.5, "window": 16 }])
    );
    assert_eq!(started["gain_db"], 0.0);
    assert_eq!(started["scorer"]["heard_frames"], HEARD);
    let streams = started["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 2);
    assert_eq!(streams[0]["stream_key"], 9);
    assert_eq!(streams[0]["role"], "beams");
    let angles: Vec<f32> = streams[0]["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["angle_rad"].to_string().parse().unwrap())
        .collect();
    assert_eq!(angles, [60f32.to_radians(), 120f32.to_radians()]);
    assert_eq!(streams[1]["stream_key"], CAPTURED.0);
    assert_eq!(streams[1]["role"], "mic");
    assert_eq!(
        streams[1]["channels"],
        serde_json::json!([{ "channel": 1 }])
    );
    for stream in streams {
        assert_eq!(stream["clock_id"], 3);
        assert_eq!(stream["epoch_id"], "00abcdef01234567");
    }
    assert!(!consumer.lines_failed());
}

#[test]
fn several_words_are_scored_decided_and_stated_and_a_name_twice_is_refused() {
    let mut three = deciding(None);
    three.words = vec![
        word("hey_jarvis", address("assistant")),
        word("alexa", address("other")),
        word("hey_mycroft", command("pod.lights_off")),
    ];
    three.words[1].threshold = 0.6;
    let built = build_deciding(
        &front(64_000),
        &three,
        oww_test_data::models_of(&["hey_jarvis", "alexa", "hey_mycroft"]),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let out = Shared::default();
    let announcement = built
        .start(EPOCH, Lines::new("test", Shared::default()))
        .announcement()
        .clone();
    announcement.started(&mut Lines::new("test", out.clone()), None);
    let opening = out.lines();
    assert_eq!(opening[1]["event"], "wake_scoring_started");
    assert_eq!(
        opening[1]["words"],
        serde_json::json!([
            { "word": "hey_jarvis", "threshold": 0.5, "window": 16 },
            { "word": "alexa", "threshold": 0.6, "window": 16 },
            { "word": "hey_mycroft", "threshold": 0.5, "window": 16 },
        ])
    );
    assert_eq!(opening[2]["event"], "wake_deciding_started");
    let decided: Vec<&str> = opening[2]["words"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["word"].as_str().unwrap())
        .collect();
    assert_eq!(decided, ["hey_jarvis", "alexa", "hey_mycroft"]);

    let mut twice = three.clone();
    twice.words[2].name = "hey_jarvis".to_owned();
    let refused = build_deciding(
        &front(64_000),
        &twice,
        oww_test_data::models_of(&["hey_jarvis", "alexa", "hey_mycroft"]),
    )
    .err()
    .unwrap();
    assert!(
        refused.starts_with("word[2].name: the wake scoring: "),
        "{refused}"
    );
    let refused = build_deciding(&front(64_000), &three, models())
        .err()
        .unwrap();
    assert!(refused.starts_with("the wake scoring: "), "{refused}");
}

#[test]
fn the_announcement_states_a_queue_where_one_is_given() {
    let consumer = built(64_000, Shared::default());
    let replayed = Shared::default();
    consumer.started(&mut Lines::new("test", replayed.clone()));
    let without = Shared::default();
    let announcement = consumer.announcement().clone();
    announcement.started(&mut Lines::new("test", without.clone()), None);
    let with = Shared::default();
    announcement.started(&mut Lines::new("test", with.clone()), Some(100));

    let unstamped = |out: &Shared| {
        out.lines()
            .into_iter()
            .map(|mut l| {
                l.as_object_mut().unwrap().remove("ts_ms");
                l
            })
            .collect::<Vec<Value>>()
    };
    assert_eq!(unstamped(&without), unstamped(&replayed));
    let with = unstamped(&with);
    assert_eq!(with.len(), 2);
    assert_eq!(with[0]["event"], "front_end_started");
    assert_eq!(with[0]["queue_blocks"], 100);
    assert_eq!(with[1], unstamped(&replayed)[1]);
}

#[test]
fn the_longest_block_is_the_retention_less_the_lags_and_the_heard_frames() {
    for retain in [64_000usize, 40_000] {
        let built = build_at(&front(retain), &wake(), models(), 16_000).unwrap();
        assert_eq!(built.longest_block(), retain as u64 - lags() - HEARD);
        // The least retention for the longest block is the retention given.
        assert_eq!(
            built.least_retain_frames(built.longest_block()),
            retain as u64
        );
        assert_eq!(built.least_retain_frames(320), lags() + HEARD + 320);
    }
    // The consumer takes a block of exactly that length.
    let longest = 640;
    let retain = (lags() + HEARD) as usize + longest;
    let built = build_at(&front(retain), &wake(), models(), 16_000).unwrap();
    assert_eq!(built.longest_block(), longest as u64);
    let mut consumer = built.start(EPOCH, Lines::new("test", Shared::default()));
    let bytes = pcm(0, longest);
    consumer.handed(block(0, &bytes)).unwrap();
}

/// A scorer that fails inside a call ends that call with the scoring's error,
/// no wake line is written after it, and every later call is refused as
/// unusable with no wake line.
#[test]
fn a_scoring_failure_ends_the_call_and_every_call_after() {
    let longest = 640;
    let retain = (lags() + HEARD) as usize + longest;
    let out = Shared::default();
    let mut consumer = build_at(
        &front(retain),
        &wake(),
        models_failing_at_the_first_score(),
        16_000,
    )
    .unwrap_or_else(|e| panic!("{e}"))
    .start(EPOCH, Lines::new("test", out.clone()));

    let mut first = 0;
    let (error, before) = loop {
        assert!(first < 160_000, "the failing wake head fails");
        let before = out.lines().len();
        let bytes = pcm(first, longest);
        if let Err(error) = consumer.handed(block(first, &bytes)) {
            break (error, before);
        }
        first += longest as u64;
    };
    let WakeError::Scoring(ScoringError::Scorer {
        stream, channel, ..
    }) = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!((*stream, *channel), (CAPTURED, 1));
    assert!(
        error
            .to_string()
            .starts_with("the wake scoring: stream 7 channel 1: the scorer: "),
        "{error}"
    );
    let is_wake = |l: &Value| l["event"].as_str().unwrap().starts_with("wake_");
    let failing_call = &out.lines()[before..];
    let microphone = failing_call
        .iter()
        .position(|l| is_wake(l) && l["stream_key"] == CAPTURED.0);
    assert_eq!(microphone, None, "{failing_call:?}");

    let before = out.lines().len();
    let next = first + longest as u64;
    let bytes = pcm(next, longest);
    assert!(matches!(
        consumer.handed(block(next, &bytes)),
        Err(WakeError::Scoring(ScoringError::Unusable))
    ));
    assert!(!out.lines()[before..].iter().any(is_wake));
}

/// Silence before the phrase and after it, the frames between the two
/// microphones the plane wave from 60 degrees crosses, and the block, in
/// frames.
const BEFORE: usize = 40_000;
const AFTER: usize = 16_000;
const ACROSS: usize = 2;
const PHRASE_BLOCK: usize = 640;

/// Two microphones four frames apart, beams at 60 and 120 degrees, and a
/// retention that takes [`PHRASE_BLOCK`].
fn phrase_front() -> FrontArgs {
    spaced(40_000)
}

/// The test phrase from the first beam's angle, with the silence around it,
/// handed in blocks of [`PHRASE_BLOCK`] to the consumer `deciding` builds:
/// every line it wrote.
fn phrase_lines(deciding: Option<&Decided>) -> Vec<Value> {
    let phrase = oww_test_data::phrase_s16().len();
    let frames = (BEFORE + phrase + ACROSS + AFTER).div_ceil(PHRASE_BLOCK) * PHRASE_BLOCK;
    let wave = oww_test_data::phrase_across_two_mics(BEFORE, ACROSS, frames);
    let out = Shared::default();
    let built = match deciding {
        None => build_at(&phrase_front(), &wake(), models(), 16_000),
        Some(deciding) => build_deciding(&phrase_front(), deciding, models()),
    };
    let mut consumer = built
        .unwrap_or_else(|e| panic!("{e}"))
        .start(EPOCH, Lines::new("test", out.clone()));
    for (k, samples) in wave.chunks(PHRASE_BLOCK * ROLES.len()).enumerate() {
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let first = (k * PHRASE_BLOCK) as u64;
        consumer.handed(block(first, &bytes)).unwrap();
    }
    out.lines()
}

/// The fields a request, a drop and a ruling share with the claim they are
/// about.
fn claim_of(line: &Value) -> Value {
    let keys = [
        "stream_key",
        "epoch_id",
        "start_frame",
        "end_frame",
        "channel",
        "word",
        "score",
        "level",
        "direction",
        "wake_end_frame",
    ];
    keys.iter()
        .map(|k| ((*k).to_owned(), line[*k].clone()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

#[test]
fn a_phrase_from_a_beam_s_angle_is_one_request_and_one_grant() {
    let lines = phrase_lines(Some(&deciding(None)));
    let of = |event| recorded_series::of(&lines, event);
    let claims: Vec<Value> = of("wake_claim").into_iter().map(claim_of).collect();
    assert!(
        claims.iter().any(|c| c["channel"] == 0),
        "a claim of beam 0 among {claims:?}"
    );
    let requests = of("wake_request");
    let grants = of("wake_grant");
    assert_eq!((requests.len(), grants.len()), (1, 1), "{lines:?}");
    assert!(of("wake_refusal").is_empty());
    let (request, grant) = (requests[0], grants[0]);

    // The request is the claim of the highest score, its address the claim's.
    let kept = claim_of(request);
    assert!(claims.contains(&kept), "{request} is one of {claims:?}");
    let best = claims
        .iter()
        .map(|c| c["score"].as_f64().unwrap())
        .fold(f64::MIN, f64::max);
    assert_eq!(kept["score"].as_f64().unwrap(), best);
    assert_eq!(request["meaning"], "address");
    assert_eq!(request["route"], "assistant");
    assert_eq!(request["claims"], claims.len());
    assert_eq!(request["epoch_id"], "00abcdef01234567");

    // The grant names the same request, from source 5, and follows it.
    let mut granted = grant.clone();
    assert_eq!(
        granted.as_object_mut().unwrap().remove("source"),
        Some(5.into())
    );
    let unstamped = |line: &Value| {
        let mut line = line.clone();
        let fields = line.as_object_mut().unwrap();
        fields.remove("ts_ms");
        fields.remove("event");
        line
    };
    assert_eq!(unstamped(&granted), unstamped(request));
    let at = |event: &str| lines.iter().position(|l| l["event"] == event).unwrap();
    assert_eq!(at("wake_grant"), at("wake_request") + 1);

    // Every other claim is dropped as of the same saying.
    let dropped = of("wake_dropped");
    assert_eq!(dropped.len(), claims.len() - 1);
    for line in &dropped {
        assert_eq!(line["reason"], "same_saying", "{line}");
        assert!(claims.contains(&claim_of(line)), "{line}");
        assert_ne!(claim_of(line), kept);
    }
}

#[test]
fn a_floor_above_the_phrase_s_level_drops_every_claim_and_grants_nothing() {
    let lines = phrase_lines(Some(&deciding(Some(0.0))));
    let of = |event| recorded_series::of(&lines, event);
    let claims = of("wake_claim");
    assert!(!claims.is_empty());
    assert!(of("wake_request").is_empty());
    assert!(of("wake_grant").is_empty());
    let dropped = of("wake_dropped");
    assert_eq!(dropped.len(), claims.len());
    for line in dropped {
        assert_eq!(line["reason"], "level", "{line}");
        assert_eq!(line["level_floor"], 1.0, "{line}");
    }
}

#[test]
fn without_the_deciding_a_claim_is_written_and_nothing_decided() {
    let lines = phrase_lines(None);
    assert!(!recorded_series::of(&lines, "wake_claim").is_empty());
    for event in ["wake_request", "wake_dropped", "wake_grant", "wake_refusal"] {
        assert!(recorded_series::of(&lines, event).is_empty(), "{event}");
    }
}

#[test]
fn with_the_deciding_the_opening_lines_end_with_its_policy_and_source() {
    let consumer = build_deciding(&front(64_000), &deciding(Some(-55.0)), models())
        .unwrap_or_else(|e| panic!("{e}"))
        .start(EPOCH, Lines::new("test", Shared::default()));
    for queue in [None, Some(100)] {
        let out = Shared::default();
        consumer
            .announcement()
            .started(&mut Lines::new("test", out.clone()), queue);
        let opening = out.lines();
        let events: Vec<&str> = opening
            .iter()
            .map(|l| l["event"].as_str().unwrap())
            .collect();
        assert_eq!(
            events,
            [
                "front_end_started",
                "wake_scoring_started",
                "wake_deciding_started"
            ]
        );
        let mut deciding = opening[2].clone();
        deciding.as_object_mut().unwrap().remove("ts_ms");
        let floor = deciding["words"][0]
            .as_object_mut()
            .unwrap()
            .remove("level_floor")
            .unwrap();
        assert_eq!(
            floor.to_string().parse::<f32>().unwrap(),
            10_f64.powf(-5.5) as f32
        );
        assert_eq!(
            deciding,
            serde_json::json!({
                "event": "wake_deciding_started",
                "source": 5,
                "saying_frames": 6_400,
                "own_playback": null,
                "words": [{
                    "word": "hey_jarvis",
                    "meaning": "address",
                    "route": "assistant",
                }],
            })
        );
    }
    let replayed = Shared::default();
    consumer.started(&mut Lines::new("test", replayed.clone()));
    assert_eq!(replayed.lines()[2]["event"], "wake_deciding_started");
}

#[test]
fn a_discontinuity_decides_the_pending_saying_after_its_resets_and_starts_a_new_one() {
    const LOST: u64 = 320;
    let phrase = oww_test_data::phrase_s16().len();
    let frames = (BEFORE + phrase + ACROSS + AFTER).div_ceil(PHRASE_BLOCK) * PHRASE_BLOCK;
    let wave = oww_test_data::phrase_across_two_mics(BEFORE, ACROSS, frames);
    // A window longer than the phrase and its silence: no saying closes
    // before its loss.
    let mut long = deciding(None);
    long.saying_frames = 200_000;
    let out = Shared::default();
    let mut consumer = build_deciding(&phrase_front(), &long, models())
        .unwrap_or_else(|e| panic!("{e}"))
        .start(EPOCH, Lines::new("test", out.clone()));
    let second = frames as u64 + LOST;
    for first in [0, second] {
        for (k, samples) in wave.chunks(PHRASE_BLOCK * ROLES.len()).enumerate() {
            let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
            consumer
                .handed(block(first + (k * PHRASE_BLOCK) as u64, &bytes))
                .unwrap();
        }
        consumer
            .handed(Handed::Gap(Gap {
                at_frame: first + frames as u64,
                frames: Some(LOST),
                cause: LossCause::Overrun,
            }))
            .unwrap();
    }

    let lines = out.lines();
    let decided = |l: &Value| {
        ["wake_request", "wake_dropped", "wake_grant"].contains(&l["event"].as_str().unwrap())
    };
    let losses: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l["event"] == "front_end_discontinuity")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(losses.len(), 2);
    let mut from = 0;
    for (at, start) in losses.into_iter().zip([0, second]) {
        // Nothing is decided before the loss: the window is still open.
        assert!(
            !lines[from..at].iter().any(decided),
            "{:?}",
            &lines[from..at]
        );
        let claims: Vec<Value> = recorded_series::of(&lines[from..at], "wake_claim")
            .into_iter()
            .map(claim_of)
            .collect();
        assert!(!claims.is_empty());
        // Every claim of a saying is from its own side of the first loss.
        assert!(
            claims
                .iter()
                .all(|c| c["start_frame"].as_u64().unwrap() >= start),
            "{claims:?}"
        );
        // The scoring's resets, then the saying whole: its drops, its request
        // of every claim, and the grant.
        for line in &lines[at + 1..at + 3] {
            assert_eq!(line["event"], "wake_reset", "{line}");
        }
        let saying = &lines[at + 3..at + 4 + claims.len()];
        assert!(saying.iter().all(decided), "{saying:?}");
        let (request, grant) = (&saying[claims.len() - 1], &saying[claims.len()]);
        assert_eq!(request["event"], "wake_request");
        assert_eq!(request["claims"], claims.len());
        assert_eq!(grant["event"], "wake_grant");
        for line in &saying[..claims.len()] {
            assert!(claims.contains(&claim_of(line)), "{line}");
        }
        from = at + 4 + claims.len();
    }
    assert!(!lines[from..].iter().any(decided), "{:?}", &lines[from..]);
}

#[test]
fn a_deciding_that_could_leave_more_claims_pending_than_the_policy_holds_is_refused() {
    // Two beams, each claiming at most once a refractory; between two
    // showings the beams' ring's end advances by at most the retention less
    // the heard frames.
    let advance = 64_000 - HEARD;
    let most = 32 * REFRACTORY_SAMPLES - advance - EMBEDDING_TIMING.lag;
    let mut at = deciding(None);
    at.saying_frames = most;
    assert!(build_deciding(&front(64_000), &at, models()).is_ok());
    at.saying_frames = most + 1;
    let refused = build_deciding(&front(64_000), &at, models()).err().unwrap();
    assert_eq!(
        refused,
        format!(
            "deciding.saying_frames {} with 1 [[word]] on 2 beams and front_end.retain_frames 64000 \
             could leave 66 claims pending, more than the wake policy's 64",
            most + 1
        )
    );
}

#[test]
fn a_deciding_the_policy_refuses_is_its_usage_text() {
    let mut empty = deciding(None);
    empty.words[0].meaning = address("");
    let refused = build_deciding(&front(64_000), &empty, models())
        .err()
        .unwrap();
    assert_eq!(refused, "the wake policy: word 0 has an empty route");
}

/// No gain, the ported tail and silence, and a wait of
/// `command_wait_frames`.
fn listening(command_wait_frames: u64) -> ListenArgs {
    ListenArgs {
        gain_db: 0.0,
        wake_tail_frames: 8_000,
        command_wait_frames,
        end_silence_frames: 19_968,
    }
}

/// [`build`] at 16 kHz with `deciding` and `listening`, either absent.
fn build_listening(
    front: &FrontArgs,
    deciding: Option<&Decided>,
    listening: &ListenArgs,
) -> Result<Built, String> {
    build_transcribing(front, deciding, Some(listening), None)
}

/// [`build`] at 16 kHz with `deciding`, `listening` and `transcribing`, any
/// absent.
fn build_transcribing(
    front: &FrontArgs,
    deciding: Option<&Decided>,
    listening: Option<&ListenArgs>,
    transcribing: Option<Transcribing>,
) -> Result<Built, String> {
    let config = match deciding {
        Some(deciding) => deciding.config(listening),
        None => WakeConfig {
            scoring: wake(),
            deciding: None,
            listening: listening.cloned(),
        },
    };
    let models = oww_test_data::models_of(&vec!["hey_jarvis"; config.scoring.words.len()]);
    build(
        front,
        &config,
        models.into(),
        CAPTURED,
        clock(16_000),
        spec(16_000),
        transcribing,
    )
}

/// How far the listening of [`listening`] behind [`deciding`] reads back.
fn listen_reach() -> u64 {
    deciding(None).saying_frames
        + EMBEDDING_TIMING.lag
        + HEARD
        + utterance_capture::Figures::PORTED.wake_back_frames
        + silero_vad::SILERO_TIMING.context
}

#[test]
fn the_pending_bound_with_the_listening_advances_by_the_block_it_leaves() {
    // A showing's ring end advances by at most the retention less the
    // listening's reach back, so the claims pending at once end within a
    // stretch of the saying, the scorer's lag and that advance.
    let decide = deciding(None);
    let retain =
        32 * REFRACTORY_SAMPLES + listen_reach() - decide.saying_frames - EMBEDDING_TIMING.lag;
    assert!(build_listening(&front(retain as usize), Some(&decide), &listening(128_000)).is_ok());
    let refused = build_listening(
        &front(retain as usize + 1),
        Some(&decide),
        &listening(128_000),
    )
    .err()
    .unwrap();
    assert_eq!(
        refused,
        format!(
            "deciding.saying_frames {} with 1 [[word]] on 2 beams and front_end.retain_frames {} \
             could leave 66 claims pending, more than the wake policy's 64",
            decide.saying_frames,
            retain + 1
        )
    );
}

#[test]
fn the_listening_without_the_deciding_or_with_no_address_is_refused() {
    let refused = build_listening(&front(160_000), None, &listening(128_000))
        .err()
        .unwrap();
    assert_eq!(refused, "[listening] is given without [deciding]");
    let mut commands = deciding(None);
    commands.words = vec![
        word("hey_jarvis", command("pod.a")),
        word("alexa", command("pod.b")),
    ];
    let refused = build_listening(&front(160_000), Some(&commands), &listening(128_000))
        .err()
        .unwrap();
    assert_eq!(
        refused,
        "[listening] with no word whose meaning is \"address\": no window could open"
    );
    commands.words[1].meaning = address("assistant");
    assert!(build_listening(&front(160_000), Some(&commands), &listening(128_000)).is_ok());
}

#[test]
fn a_route_or_a_rule_capture_refuses_is_the_listening_s_usage_text() {
    let mut long = deciding(None);
    long.words[0].meaning = address(&"r".repeat(65));
    let refused = build_listening(&front(160_000), Some(&long), &listening(128_000))
        .err()
        .unwrap();
    assert_eq!(refused, "word[0].route: a route of 65 bytes, more than 64");
    long.words[0].meaning = address("assistant");
    long.words.push(word("alexa", address(&"r".repeat(65))));
    let refused = build_listening(&front(160_000), Some(&long), &listening(128_000))
        .err()
        .unwrap();
    assert_eq!(refused, "word[1].route: a route of 65 bytes, more than 64");
    let no_tail = ListenArgs {
        wake_tail_frames: 0,
        ..listening(128_000)
    };
    let refused = build_listening(&front(160_000), Some(&deciding(None)), &no_tail)
        .err()
        .unwrap();
    assert_eq!(refused, "the listening's rule: wake_tail_frames is zero");
}

#[test]
fn a_listening_gain_whose_factor_is_not_finite_and_above_zero_is_refused() {
    for (gain_db, refused) in [
        (
            f64::NAN,
            "listening.gain_db NaN: a factor of NaN is not finite and above zero",
        ),
        (
            1e4,
            "listening.gain_db 10000: a factor of inf is not finite and above zero",
        ),
        (
            f64::NEG_INFINITY,
            "listening.gain_db -inf: a factor of 0 is not finite and above zero",
        ),
    ] {
        let listen = ListenArgs {
            gain_db,
            ..listening(128_000)
        };
        let got = build_listening(&front(160_000), Some(&deciding(None)), &listen)
            .err()
            .unwrap();
        assert_eq!(got, refused);
    }
}

#[test]
fn a_saying_no_retention_holds_is_the_retention_s_refusal() {
    let longest = Decided {
        saying_frames: u64::MAX,
        ..deciding(None)
    };
    let refused = build_listening(&front(160_000), Some(&longest), &listening(128_000))
        .err()
        .unwrap();
    assert_eq!(
        refused,
        format!(
            "front_end.retain_frames 160000 takes no block with [listening]: it must be at \
             least the stages' lags ({} frames) plus the listening's reach back ({} \
             frames: deciding.saying_frames, the wake scorer's lag, the wake \
             heads' reach back, wake_back_frames and the speech scorer's context) plus the \
             frames of the longest block handed",
            lags(),
            u64::MAX
        )
    );
}

#[test]
fn a_retention_that_takes_no_block_with_the_listening_is_refused_naming_its_reach() {
    let lags = lags();
    let reach = listen_reach();
    let least = lags + reach;
    let refused = build_listening(
        &front(least as usize),
        Some(&deciding(None)),
        &listening(128_000),
    )
    .err()
    .unwrap();
    assert_eq!(
        refused,
        format!(
            "front_end.retain_frames {least} takes no block with [listening]: it must be at \
             least the stages' lags ({lags} frames) plus the listening's reach back ({reach} \
             frames: deciding.saying_frames, the wake scorer's lag, the wake \
             heads' reach back, wake_back_frames and the speech scorer's context) plus the \
             frames of the longest block handed"
        )
    );
    let built = build_listening(
        &front(least as usize + 1),
        Some(&deciding(None)),
        &listening(128_000),
    )
    .unwrap();
    assert_eq!(built.longest_block(), 1);
}

#[test]
fn with_the_listening_the_opening_lines_end_with_listening_started() {
    let consumer = build_listening(&front(160_000), Some(&deciding(None)), &listening(16_000))
        .unwrap_or_else(|e| panic!("{e}"))
        .start(EPOCH, Lines::new("test", Shared::default()));
    let events = |out: &Shared| -> Vec<String> {
        out.lines()
            .iter()
            .map(|l| l["event"].as_str().unwrap().to_owned())
            .collect()
    };
    let announced = Shared::default();
    consumer
        .announcement()
        .started(&mut Lines::new("test", announced.clone()), None);
    let replayed = Shared::default();
    consumer.started(&mut Lines::new("test", replayed.clone()));
    for out in [&announced, &replayed] {
        assert_eq!(
            events(out),
            [
                "front_end_started",
                "wake_scoring_started",
                "wake_deciding_started",
                "listening_started"
            ]
        );
        let started = &out.lines()[3];
        assert_eq!(started["gain_db"], 0.0);
        assert_eq!(started["rule"]["command_wait_frames"], 16_000);
        assert_eq!(
            started["scorer"]["context_frames"],
            silero_vad::SILERO_TIMING.context
        );
    }
}

/// The retention the listening's runs take: room for a block of either
/// length they hand.
const LISTEN_RETAIN: usize = 160_000;
/// Silence between the wake phrase's end and the command.
const PAUSE: usize = 8_000;
/// Silence after the last clip, long enough for an utterance to be released
/// and its continuation to run out.
const AFTER_LAST: usize = 48_000;

/// The wake phrase from [`BEFORE`], then the command [`PAUSE`] frames after
/// it when `command`, then [`AFTER_LAST`] of silence, as a plane wave from
/// the first beam's angle [`ACROSS`] frames apart: the wave, and the
/// command's first frame.
fn phrase_then(command: bool) -> (Vec<i16>, usize) {
    let phrase = oww_test_data::phrase_s16();
    let at = BEFORE + phrase.len() + PAUSE;
    let mut placed = vec![(BEFORE, phrase)];
    let mut end = BEFORE + phrase.len();
    if command {
        let clip = oww_test_data::command_s16();
        placed.push((at, clip));
        end = at + clip.len();
    }
    (
        oww_test_data::across_two_mics(&placed, ACROSS, end + AFTER_LAST),
        at,
    )
}

/// `wave` handed in blocks of `frames` frames to the consumer listening by
/// `listen` behind [`deciding`], with `lost` frames lost before the block
/// at frame `at` of the wave where given: every line it wrote.
fn listen_lines(
    listen: &ListenArgs,
    wave: &[i16],
    frames: usize,
    lost: Option<(usize, u64)>,
) -> Vec<Value> {
    let front = spaced(LISTEN_RETAIN);
    let out = Shared::default();
    let mut consumer = build_listening(&front, Some(&deciding(None)), listen)
        .unwrap_or_else(|e| panic!("{e}"))
        .start(EPOCH, Lines::new("test", out.clone()));
    let mut skipped = 0;
    for (k, samples) in wave.chunks(frames * ROLES.len()).enumerate() {
        let at = k * frames;
        if let Some((lost_at, lost_frames)) = lost
            && lost_at == at
        {
            consumer
                .handed(Handed::Gap(Gap {
                    at_frame: at as u64,
                    frames: Some(lost_frames),
                    cause: LossCause::Overrun,
                }))
                .unwrap();
            skipped = lost_frames;
        }
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        consumer
            .handed(block(at as u64 + skipped, &bytes))
            .unwrap_or_else(|e| panic!("{e}"));
    }
    out.lines()
}

/// Every `speech_probability` line lies inside a window's lines, at or
/// after the opening's start less the speech scorer's context.
fn every_probability_is_inside_a_window(lines: &[Value]) {
    let mut open: Option<u64> = None;
    for line in lines {
        match line["event"].as_str().unwrap() {
            "listen_opened" => open = Some(line["start_frame"].as_u64().unwrap()),
            "listen_closed" => open = None,
            "speech_probability" => {
                let from = open.unwrap_or_else(|| panic!("{line} outside a window"));
                assert!(
                    line["start_frame"].as_u64().unwrap()
                        >= from.saturating_sub(silero_vad::SILERO_TIMING.context),
                    "{line} before the window's read from {from}"
                );
            }
            _ => {}
        }
    }
}

#[test]
fn the_wake_phrase_a_pause_and_the_command_are_one_settled_utterance() {
    let (wave, command_at) = phrase_then(true);
    let lines = listen_lines(&listening(128_000), &wave, PHRASE_BLOCK, None);
    let of = |event| recorded_series::of(&lines, event);
    let at = |event: &str| lines.iter().position(|l| l["event"] == event).unwrap();
    let grants = of("wake_grant");
    assert_eq!(grants.len(), 1, "{lines:?}");
    let grant = grants[0];

    let opened = of("listen_opened");
    assert_eq!(opened.len(), 1, "{lines:?}");
    assert!(at("listen_opened") > at("wake_grant"));
    let opened = opened[0];
    assert_eq!(opened["opening"], "grant");
    assert_eq!(opened["route"], "assistant");
    assert_eq!(opened["channel"], grant["channel"]);
    assert_eq!(opened["stream_key"], grant["stream_key"]);
    assert_eq!(opened["claim_stream_key"], grant["stream_key"]);
    assert_eq!(opened["claim_start_frame"], grant["start_frame"]);
    assert_eq!(opened["claim_end_frame"], grant["end_frame"]);
    assert_eq!(opened["wake_end_frame"], grant["wake_end_frame"]);
    let wake_end = grant["wake_end_frame"].as_u64().unwrap();

    let utterances = of("utterance");
    assert!(!utterances.is_empty(), "{lines:?}");
    let settled = of("utterance_settled");
    assert_eq!(settled.len(), 1, "{lines:?}");
    let last = utterances.last().unwrap();
    for utterance in &utterances {
        assert_eq!(utterance["start_frame"], last["start_frame"], "{utterance}");
    }
    assert_eq!(last["end"], "speech");
    assert_eq!(last["wake_end_frame"], wake_end);
    assert_eq!(settled[0]["start_frame"], last["start_frame"]);
    assert_eq!(settled[0]["end_frame"], last["end_frame"]);
    let start = last["start_frame"].as_u64().unwrap();
    let end = last["end_frame"].as_u64().unwrap();
    assert!(start <= wake_end && wake_end < end, "{last}");
    // The command comes out whole: the utterance ends at or past the clip's
    // audible end as played on the later microphone, and within the clip.
    let later = (command_at + ACROSS) as u64;
    assert!(
        end >= later + oww_test_data::COMMAND_AUDIBLE_END as u64,
        "{last} ends before the command's audible end"
    );
    assert!(
        end <= later + oww_test_data::command_s16().len() as u64,
        "{last} ends past the command"
    );

    let closed = of("listen_closed");
    assert_eq!(closed.len(), 1, "{lines:?}");
    assert_eq!(closed[0]["reason"], "heard");
    assert!(at("listen_closed") > at("utterance_settled"));
    every_probability_is_inside_a_window(&lines);
}

#[test]
fn the_wake_phrase_alone_with_a_short_wait_is_nothing_heard() {
    let (wave, _) = phrase_then(false);
    let lines = listen_lines(&listening(16_000), &wave, PHRASE_BLOCK, None);
    let of = |event| recorded_series::of(&lines, event);
    assert_eq!(of("listen_opened").len(), 1, "{lines:?}");
    assert!(of("utterance").is_empty(), "{lines:?}");
    let closed = of("listen_closed");
    assert_eq!(closed.len(), 1, "{lines:?}");
    assert_eq!(closed[0]["reason"], "nothing_heard");
    assert!(!of("speech_probability").is_empty());
    assert!(of("speech_clipped").is_empty(), "{lines:?}");
    every_probability_is_inside_a_window(&lines);
}

#[test]
fn the_listening_s_gain_is_its_own_and_its_clips_are_the_window_s() {
    let (wave, _) = phrase_then(false);
    let loud = ListenArgs {
        gain_db: 20.0,
        ..listening(16_000)
    };
    let lines = listen_lines(&loud, &wave, PHRASE_BLOCK, None);
    let context = silero_vad::SILERO_TIMING.context;
    let mut open: Option<&Value> = None;
    let mut clips = 0;
    for line in &lines {
        match line["event"].as_str().unwrap() {
            "listen_opened" => open = Some(line),
            "listen_closed" => open = None,
            "speech_clipped" => {
                let opened = open.unwrap_or_else(|| panic!("{line} outside a window"));
                assert_eq!(line["stream_key"], opened["stream_key"], "{line}");
                assert_eq!(line["channel"], opened["channel"], "{line}");
                let from = opened["start_frame"].as_u64().unwrap();
                assert!(
                    line["start_frame"].as_u64().unwrap() >= from.saturating_sub(context),
                    "{line} before the window's read from {from}"
                );
                assert!(line["samples"].as_u64().unwrap() > 0, "{line}");
                clips += 1;
            }
            _ => {}
        }
    }
    assert!(clips > 0, "{lines:?}");
    // The wake scoring kept its own gain of 0 dB.
    assert!(
        recorded_series::of(&lines, "wake_clipped").is_empty(),
        "{lines:?}"
    );
    every_probability_is_inside_a_window(&lines);
}

/// The beams' stream of the listening's own tests.
const BEAMS: StreamKey = StreamKey(9);
/// The wake's end of the claim [`granted_listening`] grants.
const LISTEN_WAKE_END: u64 = 40_000;
/// The first frame that grant's window reads: the wake's end less the
/// rule's `wake_back_frames` less the speech scorer's context.
const READ_FROM: u64 = LISTEN_WAKE_END
    - utterance_capture::Figures::PORTED.wake_back_frames
    - silero_vad::SILERO_TIMING.context;

/// A listening by [`listening`]'s rule at `gain_db` over a beams' ring of
/// `retain_frames`, shown a ring from frame 0 and granted, on beam 1, a
/// claim whose wake ends at [`LISTEN_WAKE_END`], writing on `lines`.
fn granted_listening(gain_db: f64, retain_frames: usize, lines: &mut Lines<Shared>) -> Listening {
    let rule = utterance_capture::Rule::new(listening(16_000).figures(), None).unwrap();
    let model = silero_vad::SileroModel::from_bytes(silero_vad::GRAPH).unwrap();
    let mut listen = Listening::new(
        model,
        rule,
        gain_factor(gain_db),
        retain_frames,
        EPOCH,
        None,
    );
    let first: [&[f32]; 1] = [&[0.0]];
    listen.shown(&Planar::new(BEAMS, 0, &first).unwrap());
    listen.granted(lines, request_ending(LISTEN_WAKE_END));
    listen
}

#[test]
fn a_ring_past_the_frame_to_read_names_the_least_retention_that_holds_it() {
    let mut lines = Lines::new("test", Shared::default());
    let mut listen = granted_listening(0.0, 1_000, &mut lines);
    let beam = vec![0.0f32; 1_000];
    let channels: [&[f32]; 2] = [&beam, &beam];
    let ring = Planar::new(BEAMS, 20_000, &channels).unwrap();
    let error = listen.read(&ring, &mut lines).unwrap_err();
    // A ring of `least` frames ending where this one ends begins at the
    // frame to read.
    let least = 21_000 - READ_FROM;
    assert!(
        matches!(
            error,
            WakeError::ListenUnread {
                frame: READ_FROM,
                retain_frames: 1_000,
                least: l,
            } if l == least
        ),
        "{error}"
    );
    assert_eq!(
        error.to_string(),
        format!(
            "the listening had to read frame {READ_FROM}, which front_end.retain_frames 1000 \
             no longer holds; it needed front_end.retain_frames {least} or more"
        )
    );
}

#[test]
fn a_sample_not_finite_on_the_window_s_beam_names_its_frame() {
    let mut lines = Lines::new("test", Shared::default());
    let mut listen = granted_listening(0.0, 20_000, &mut lines);
    let quiet = vec![0.0f32; 20_000];
    let mut beam = quiet.clone();
    beam[15_000] = f32::NAN;
    let channels: [&[f32]; 2] = [&quiet, &beam];
    let ring = Planar::new(BEAMS, 0, &channels).unwrap();
    let error = listen.read(&ring, &mut lines).unwrap_err();
    assert!(
        matches!(
            error,
            WakeError::ListenNonFinite {
                channel: 1,
                frame: 15_000
            }
        ),
        "{error}"
    );
}

/// The `speech_clipped` lines a listening at `gain_db` writes, reading a
/// ring of 20 000 frames from frame 0 whose window's beam is 0.5 throughout
/// and whose other beam is silent.
fn clipped_at(gain_db: f64) -> Vec<Value> {
    let out = Shared::default();
    let mut lines = Lines::new("test", out.clone());
    let mut listen = granted_listening(gain_db, 20_000, &mut lines);
    let quiet = vec![0.0f32; 20_000];
    let half = vec![0.5f32; 20_000];
    let channels: [&[f32]; 2] = [&quiet, &half];
    listen
        .read(&Planar::new(BEAMS, 0, &channels).unwrap(), &mut lines)
        .unwrap_or_else(|e| panic!("{e}"));
    out.lines()
        .into_iter()
        .filter(|l| l["event"] == "speech_clipped")
        .collect()
}

#[test]
fn the_listening_converts_the_window_s_beam_at_its_gain() {
    assert_eq!(clipped_at(0.0), Vec::<Value>::new());
    let clipped = clipped_at(20.0);
    assert_eq!(clipped.len(), 1, "{clipped:?}");
    let line = &clipped[0];
    assert_eq!(line["stream_key"], BEAMS.0);
    assert_eq!(line["channel"], 1);
    assert_eq!(line["start_frame"], READ_FROM);
    assert_eq!(line["end_frame"], 20_000);
    assert_eq!(line["samples"], 20_000 - READ_FROM);
}

#[test]
fn the_listening_s_lines_do_not_depend_on_the_block_length() {
    let (wave, _) = phrase_then(true);
    let listened = |block| -> Vec<Value> {
        listen_lines(&listening(128_000), &wave, block, None)
            .into_iter()
            .filter(|l| {
                let event = l["event"].as_str().unwrap();
                wake_lines::LISTEN_EVENTS.contains(&event) && event != "speech_clipped"
            })
            .map(|mut l| {
                l.as_object_mut().unwrap().remove("ts_ms");
                l
            })
            .collect()
    };
    let short = listened(PHRASE_BLOCK);
    assert!(!recorded_series::of(&short, "utterance").is_empty());
    assert_eq!(short, listened(1_300));
}

#[test]
fn a_loss_between_the_wake_phrase_and_the_command_closes_the_window() {
    let (wave, command_at) = phrase_then(true);
    let lost_at = (command_at - PAUSE / 2) / PHRASE_BLOCK * PHRASE_BLOCK;
    let lines = listen_lines(
        &listening(128_000),
        &wave,
        PHRASE_BLOCK,
        Some((lost_at, 320)),
    );
    let of = |event| recorded_series::of(&lines, event);
    assert_eq!(of("listen_opened").len(), 1, "{lines:?}");
    let closed = of("listen_closed");
    assert_eq!(closed.len(), 1, "{lines:?}");
    assert_eq!(closed[0]["reason"], "discontinuity");
    let at = |event: &str| lines.iter().position(|l| l["event"] == event).unwrap();
    let closing = at("listen_closed");
    assert!(closing > at("front_end_discontinuity"));
    // Nothing after the loss is listened to: no window is open.
    assert!(
        !lines[closing + 1..]
            .iter()
            .any(|l| { wake_lines::LISTEN_EVENTS.contains(&l["event"].as_str().unwrap()) }),
        "{:?}",
        &lines[closing + 1..]
    );
    every_probability_is_inside_a_window(&lines);
}

#[test]
fn without_the_listening_nothing_is_listened_to() {
    let lines = phrase_lines(Some(&deciding(None)));
    assert!(!recorded_series::of(&lines, "wake_grant").is_empty());
    assert!(
        !lines
            .iter()
            .any(|l| wake_lines::LISTEN_EVENTS.contains(&l["event"].as_str().unwrap()))
    );
}

/// What a [`Scripted`] transcriber was handed: per call, the frames and the
/// rate, and apart, the phrase's text.
#[derive(Clone, Default)]
struct Calls {
    taken: Arc<Mutex<Vec<(usize, u32)>>>,
    phrases: Arc<Mutex<Vec<Option<String>>>>,
}

impl Calls {
    fn taken(&self) -> Vec<(usize, u32)> {
        self.taken.lock().unwrap().clone()
    }

    fn phrases(&self) -> Vec<Option<String>> {
        self.phrases.lock().unwrap().clone()
    }
}

/// A transcriber that records each call and gives the one answer it holds.
struct Scripted {
    calls: Calls,
    answer: Result<Transcript, Failure>,
}

impl Transcriber for Scripted {
    fn transcribe(
        &mut self,
        audio: Audio<'_>,
        phrase: Option<Phrase<'_>>,
    ) -> Result<Transcript, Failure> {
        self.calls
            .taken
            .lock()
            .unwrap()
            .push((audio.frames().len(), audio.rate_hz()));
        self.calls
            .phrases
            .lock()
            .unwrap()
            .push(phrase.map(|p| p.as_str().to_owned()));
        self.answer.clone()
    }
}

/// The wake hints of `words`, each a name and its phrase, under the saying
/// of [`deciding`], the tail of [`listening`] and the ported release.
fn hints_of(words: &[(&str, &str)]) -> WakeHints {
    let words: Vec<wake_hint::Word<'_>> = words
        .iter()
        .map(|&(name, phrase)| wake_hint::Word {
            name,
            phrase: Phrase::new(phrase).unwrap(),
        })
        .collect();
    WakeHints::new(
        &words,
        wake_hint::Figures {
            saying_frames: deciding(None).saying_frames,
            wake_tail_frames: listening(16_000).wake_tail_frames,
            release_frames: utterance_capture::Figures::PORTED.release_frames,
            claim_lag_frames: wake_scoring_pipeline::CLAIM_LAG_FRAMES,
        },
    )
    .unwrap()
}

/// The command's text with a confidence inside the ported bound.
fn heard_well() -> Result<Transcript, Failure> {
    Ok(Transcript {
        text: " What time is it?".to_owned(),
        confidence: Confidence::new(-0.3, 0.05, 1.1, 1),
    })
}

/// The transcribing of `answer`, recording its calls on `calls`.
fn transcribing(answer: Result<Transcript, Failure>, calls: &Calls) -> Transcribing {
    Transcribing {
        args: TranscribeArgs {
            url: "http://127.0.0.1:9".to_owned(),
            model: "scripted".to_owned(),
            language: None,
            wake_phrase: PhraseAs::Unsent,
        },
        transcriber: Box::new(Scripted {
            calls: calls.clone(),
            answer,
        }),
    }
}

/// A discontinuity handed before a block.
#[derive(Clone, Copy)]
enum Cut {
    /// A loss of known length, of this many frames.
    Loss(u64),
    /// A break of the capture's clock.
    Break,
}

/// How a transcribing run is handed its wave.
struct Run {
    retain_frames: usize,
    block: usize,
    /// A discontinuity handed before the block at this frame of the wave.
    cut: Option<(usize, Cut)>,
    /// The frame of the wave at which handing stops, after any cut there.
    end_at: Option<usize>,
}

impl Run {
    fn whole(block: usize) -> Self {
        Self {
            retain_frames: LISTEN_RETAIN,
            block,
            cut: None,
            end_at: None,
        }
    }
}

/// `wave` handed as `run` says to the consumer listening by
/// `listening(128_000)` behind [`deciding`] and transcribing with `answer`,
/// then finished: every line it wrote, and the transcriber's calls.
fn transcribed_lines(
    wave: &[i16],
    run: &Run,
    answer: Result<Transcript, Failure>,
) -> (Vec<Value>, Vec<(usize, u32)>) {
    let calls = Calls::default();
    let consumer = build_transcribing(
        &spaced(run.retain_frames),
        Some(&deciding(None)),
        Some(&listening(128_000)),
        Some(transcribing(answer, &calls)),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    (handed_and_finished(consumer, wave, run), calls.taken())
}

/// `wave` handed as `run` says to the consumer `built` makes, then
/// finished: every line it wrote.
fn handed_and_finished(built: Built, wave: &[i16], run: &Run) -> Vec<Value> {
    let out = Shared::default();
    let mut consumer = built.start(EPOCH, Lines::new("test", out.clone()));
    let mut skipped = 0;
    for (k, samples) in wave.chunks(run.block * ROLES.len()).enumerate() {
        let at = k * run.block;
        if let Some((cut_at, cut)) = run.cut
            && cut_at == at
        {
            let frames = match cut {
                Cut::Loss(frames) => Some(frames),
                Cut::Break => None,
            };
            consumer
                .handed(Handed::Gap(Gap {
                    at_frame: at as u64 + skipped,
                    frames,
                    cause: LossCause::Overrun,
                }))
                .unwrap_or_else(|e| panic!("{e}"));
            skipped += frames.unwrap_or(0);
        }
        if run.end_at == Some(at) {
            break;
        }
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        consumer
            .handed(block(at as u64 + skipped, &bytes))
            .unwrap_or_else(|e| panic!("{e}"));
    }
    consumer.finish().unwrap_or_else(|e| panic!("{e}"));
    out.lines()
}

/// `wave` handed in blocks of [`PHRASE_BLOCK`] to the consumer deciding
/// `words`, each scored by the head of its `heads` entry, with a saying of
/// 6 400 frames, listening by `listening(128_000)` and transcribing with
/// [`heard_well`], then finished: every line it wrote, and the transcriber's
/// calls.
fn hinted_lines(words: Vec<WordArgs>, heads: &[&str], wave: &[i16]) -> (Vec<Value>, Calls) {
    let decided = Decided {
        words,
        ..deciding(None)
    };
    hinted_lines_under(&decided, &listening(128_000), heads, wave)
}

/// [`hinted_lines`] deciding as `decided` says and listening as `listen`
/// says.
fn hinted_lines_under(
    decided: &Decided,
    listen: &ListenArgs,
    heads: &[&str],
    wave: &[i16],
) -> (Vec<Value>, Calls) {
    let calls = Calls::default();
    let built = build(
        &spaced(LISTEN_RETAIN),
        &decided.config(Some(listen)),
        oww_test_data::models_of(heads).into(),
        CAPTURED,
        clock(16_000),
        spec(16_000),
        Some(transcribing(heard_well(), &calls)),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let lines = handed_and_finished(built, wave, &Run::whole(PHRASE_BLOCK));
    (lines, calls)
}

/// The `wake_end_frame`s of `word`'s claims among `lines`.
fn claim_ends(lines: &[Value], word: &str) -> Vec<u64> {
    recorded_series::of(lines, "wake_claim")
        .into_iter()
        .filter(|l| l["word"] == word)
        .map(|l| l["wake_end_frame"].as_u64().unwrap())
        .collect()
}

#[test]
fn a_wake_opened_utterance_is_sent_with_its_word_s_phrase() {
    let (wave, _) = phrase_then(true);
    let (lines, calls) = hinted_lines(wake().words, &["hey_jarvis"], &wave);
    assert_eq!(calls.phrases(), [Some("hey jarvis".to_owned())]);
    let transcript = recorded_series::of(&lines, "transcript");
    assert_eq!(transcript.len(), 1, "{lines:?}");
    assert_eq!(transcript[0]["hint_word"], "hey_jarvis");
}

/// Two words whose heads are both `hey_jarvis`, the second armed higher:
/// one sound fires both, and the utterance is sent with no phrase.
#[test]
fn two_words_fired_on_one_sound_send_no_phrase() {
    let (wave, _) = phrase_then(true);
    let mut higher = word("hey_jarvis_higher", command("pod.higher"));
    higher.threshold = 0.9;
    let (lines, calls) = hinted_lines(
        vec![word("hey_jarvis", address("assistant")), higher],
        &["hey_jarvis", "hey_jarvis"],
        &wave,
    );
    assert!(!claim_ends(&lines, "hey_jarvis").is_empty());
    assert!(!claim_ends(&lines, "hey_jarvis_higher").is_empty());
    assert_eq!(calls.phrases(), [None]);
    let transcript = recorded_series::of(&lines, "transcript");
    assert_eq!(transcript.len(), 1, "{lines:?}");
    assert_eq!(transcript[0]["hint_word"], Value::Null);
}

/// A command word said after the wake word, beyond the hints' window of its
/// end, is another sound: the utterance is sent with the wake word's phrase.
#[test]
fn a_command_word_said_later_leaves_the_wake_word_s_phrase() {
    let phrase = oww_test_data::phrase_s16();
    let alexa = oww_test_data::alexa_s16();
    let clip = oww_test_data::command_s16();
    let alexa_at = BEFORE + phrase.len() + PAUSE;
    let clip_at = alexa_at + alexa.len();
    let wave = oww_test_data::across_two_mics(
        &[(BEFORE, phrase), (alexa_at, alexa), (clip_at, clip)],
        ACROSS,
        clip_at + clip.len() + AFTER_LAST,
    );
    let (lines, calls) = hinted_lines(
        vec![
            word("hey_jarvis", address("assistant")),
            word("alexa", command("pod.alexa")),
        ],
        &["hey_jarvis", "alexa"],
        &wave,
    );
    let opened = recorded_series::of(&lines, "listen_opened");
    assert_eq!(opened.len(), 1, "{lines:?}");
    let wake_end = opened[0]["wake_end_frame"].as_u64().unwrap();
    let window = hints_of(&[("hey_jarvis", "hey jarvis")]).window_frames();
    let alexa_ends = claim_ends(&lines, "alexa");
    assert!(!alexa_ends.is_empty(), "alexa is claimed");
    assert!(
        alexa_ends.iter().all(|&end| end > wake_end + window),
        "alexa is claimed beyond the window: {alexa_ends:?} against {wake_end} + {window}"
    );
    assert_eq!(calls.phrases(), [Some("hey jarvis".to_owned())]);
    assert_eq!(
        recorded_series::of(&lines, "transcript")[0]["hint_word"],
        "hey_jarvis"
    );
}

/// A pair of the saying's and the wake tail's figures, the frames of the
/// command laid after the wake phrase so that capture says the utterance at
/// the earliest probability it can, and the hints' window the pair gives.
struct Timed {
    saying_frames: u64,
    wake_tail_frames: u64,
    command_frames: usize,
    window: u64,
}

impl Timed {
    /// The deciding of `words` under the pair's saying.
    fn decided(&self, words: Vec<WordArgs>) -> Decided {
        Decided {
            words,
            saying_frames: self.saying_frames,
            ..deciding(None)
        }
    }

    /// `listening(128_000)` under the pair's wake tail.
    fn listen(&self) -> ListenArgs {
        ListenArgs {
            wake_tail_frames: self.wake_tail_frames,
            ..listening(128_000)
        }
    }
}

/// `aec_beams_replay`'s example pair: the window is the saying.
const AEC_PAIR: Timed = Timed {
    saying_frames: 6_400,
    wake_tail_frames: 8_000,
    command_frames: 8_000,
    window: 6_400,
};

/// A pair whose window is the bound: the saying and a claim's lag reach past
/// the wake tail and the release.
const BOUND_PAIR: Timed = Timed {
    saying_frames: 8_000,
    wake_tail_frames: 4_800,
    command_frames: 3_600,
    window: 7_616,
};

/// Where the command is laid: over the wake phrase's trailing silence,
/// just after its speech ends.
const COMMAND_ON: usize = 55_200;

/// The timing the hints' window rests on, under `aec_beams_replay`'s example
/// pair, whose window is the saying, and under a pair whose window is the
/// bound: capture says the utterance at the earliest probability it can, the
/// first ending at or after the opening's `wake_end` + `wake_tail_frames` +
/// `release_frames`; by then every chunk of the beams whose claim's
/// `wake_end` is within the window has been scored; every claim whose span
/// ends by then is written before the utterance; and the transcriber is
/// handed the word's phrase.
#[test]
fn a_claim_within_the_hints_window_is_in_hand_when_the_utterance_is_said_at_the_earliest() {
    let release = utterance_capture::Figures::PORTED.release_frames;
    let lag = wake_scoring_pipeline::CLAIM_LAG_FRAMES;
    assert!(AEC_PAIR.saying_frames + lag <= AEC_PAIR.wake_tail_frames + release);
    assert_eq!(AEC_PAIR.window, AEC_PAIR.saying_frames);
    assert!(BOUND_PAIR.saying_frames + lag > BOUND_PAIR.wake_tail_frames + release);
    assert_eq!(
        BOUND_PAIR.window,
        BOUND_PAIR.wake_tail_frames + release - lag
    );
    let phrase = oww_test_data::phrase_s16();
    for timed in [&AEC_PAIR, &BOUND_PAIR] {
        let command = &oww_test_data::command_s16()[..timed.command_frames];
        let wave = oww_test_data::across_two_mics(
            &[(BEFORE, phrase), (COMMAND_ON, command)],
            ACROSS,
            COMMAND_ON + command.len() + AFTER_LAST,
        );
        let calls = Calls::default();
        let built = build_transcribing(
            &spaced(LISTEN_RETAIN),
            Some(&timed.decided(wake().words)),
            Some(&timed.listen()),
            Some(transcribing(heard_well(), &calls)),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let lines = handed_and_finished(built, &wave, &Run::whole(PHRASE_BLOCK));
        let (wake_end, said) = said_at_the_earliest(&lines, timed);
        let scored = lines[..said]
            .iter()
            .filter(|l| l["event"] == "wake_score" && l["stream_key"] == BEAMS.0)
            .map(|l| l["end_frame"].as_u64().unwrap())
            .max()
            .expect("the beams are scored");
        assert!(
            scored >= wake_end + timed.window + lag,
            "scored through {scored}, the window's last claim ends at {}",
            wake_end + timed.window + lag
        );
        assert_eq!(calls.phrases(), [Some("hey jarvis".to_owned())]);
    }
}

/// Of `lines`, written under `timed` with one utterance opened by a grant:
/// asserts that the probability saying the utterance is the earliest capture
/// can say it at, the first ending at or after the opening's `wake_end` +
/// `wake_tail_frames` + `release_frames`, and that every claim whose span
/// ends by then is written before the utterance. Gives the opening's
/// `wake_end` and where the utterance is written.
fn said_at_the_earliest(lines: &[Value], timed: &Timed) -> (u64, usize) {
    let release = utterance_capture::Figures::PORTED.release_frames;
    let opened = recorded_series::of(lines, "listen_opened");
    let wake_end = opened[0]["wake_end_frame"].as_u64().unwrap();
    let earliest = wake_end + timed.wake_tail_frames + release;
    let said = lines
        .iter()
        .position(|l| l["event"] == "utterance")
        .unwrap_or_else(|| panic!("no utterance: {lines:?}"));
    let read = lines[..said]
        .iter()
        .rev()
        .find(|l| l["event"] == "speech_probability")
        .map(|l| l["end_frame"].as_u64().unwrap())
        .expect("a probability says the utterance");
    assert!(
        (earliest..earliest + silero_vad::SILERO_CHUNK as u64).contains(&read),
        "said at {read}, the earliest {earliest}"
    );
    for (at, line) in lines.iter().enumerate() {
        if line["event"] == "wake_claim" && line["end_frame"].as_u64().unwrap() <= read {
            assert!(at < said, "{line} written after the utterance");
        }
    }
    (wake_end, said)
}

/// The Alexa clip from where its speech starts.
const ALEXA_FROM: usize = 700;

/// A second address word claimed at a chosen chunk against the hints'
/// window, the utterance said at the earliest probability capture can say
/// it at: the Alexa clip's first frames from [`ALEXA_FROM`], laid over the
/// end of the wake phrase. Under the pair whose window is the bound, a claim
/// in the last chunk whose `wake_end` is within the window sends no phrase,
/// and one a chunk later leaves the opening word's, though it is written
/// before the utterance. Under `aec_beams_replay`'s pair a claim at the
/// window's last chunk sends no phrase. In each, the second word's grant is
/// written after the utterance is said, so the phrase is decided before the
/// grant is.
#[test]
fn a_second_word_claimed_at_the_window_s_edge_withholds_the_phrase_and_beyond_it_does_not() {
    let chunk = wake_scoring_pipeline::CLAIM_LAG_FRAMES;
    // The pair, where the Alexa clip is laid, how many of its frames, how
    // far after the opening's `wake_end` it is first claimed, and whether
    // the phrase is sent.
    let placed: [(&Timed, usize, usize, u64, bool); 3] = [
        (&BOUND_PAIR, 54_300, 6_000, 6_400, false),
        (&BOUND_PAIR, 55_196, 5_000, 7_680, true),
        (&AEC_PAIR, 54_300, 9_000, 6_400, false),
    ];
    let phrase = oww_test_data::phrase_s16();
    for (timed, alexa_at, alexa_frames, after, hinted) in placed {
        if hinted {
            assert!(after > timed.window && after - chunk <= timed.window);
        } else {
            assert!(after <= timed.window && after + chunk > timed.window);
        }
        let alexa = &oww_test_data::alexa_s16()[ALEXA_FROM..ALEXA_FROM + alexa_frames];
        let wave = oww_test_data::across_two_mics(
            &[(BEFORE, phrase), (alexa_at, alexa)],
            ACROSS,
            alexa_at + alexa.len() + AFTER_LAST,
        );
        let (lines, calls) = hinted_lines_under(
            &timed.decided(vec![
                word("hey_jarvis", address("assistant")),
                word("alexa", address("assistant")),
            ]),
            &timed.listen(),
            &["hey_jarvis", "alexa"],
            &wave,
        );
        let (wake_end, said) = said_at_the_earliest(&lines, timed);
        let alexa_ends = claim_ends(&lines, "alexa");
        assert_eq!(
            alexa_ends.first(),
            Some(&(wake_end + after)),
            "alexa's first claim: {alexa_ends:?}"
        );
        let expected = hinted.then(|| "hey jarvis".to_owned());
        assert_eq!(calls.phrases(), [expected]);
        let granted = |word: &str| {
            lines
                .iter()
                .position(|l| l["event"] == "wake_grant" && l["word"] == word)
                .unwrap_or_else(|| panic!("{word} is not granted: {lines:?}"))
        };
        assert!(granted("hey_jarvis") < said);
        assert!(
            granted("alexa") > said,
            "alexa's grant at {}, the utterance at {said}",
            granted("alexa")
        );
    }
}

/// The wake hints' routing inside the listening: a claim of a second word
/// within the window of the opening's `wake_end`, handed to the listening
/// before the utterance is said, sends it with no phrase; one beyond the
/// window leaves the opening word's phrase; a claim of a word the hints were
/// not built with is refused.
#[test]
fn the_listening_hands_each_claim_to_the_hints_and_sends_what_they_answer() {
    let window = hints_of(&[("hey_jarvis", "hey jarvis")]).window_frames();
    let claim = |word: &'static str, wake_end: u64| Addressed {
        address: brenn_stage::Address {
            stream: BEAMS,
            epoch: EPOCH,
            span: Span::new((wake_end + 1_280).saturating_sub(HEARD), wake_end + 1_280).unwrap(),
        },
        body: WakeClaim {
            word,
            channel: 1,
            score: 0.9,
            level: 1e-3,
            direction: Direction::FixedBeam { angle: 0.0 },
            wake_end,
        },
    };
    let command_at = LISTEN_WAKE_END as usize + 2_000;
    let mut beam = vec![0.0f32; command_at + oww_test_data::command_s16().len() + AFTER_LAST];
    for (b, s) in beam[command_at..]
        .iter_mut()
        .zip(oww_test_data::command_s16())
    {
        *b = f32::from(*s) / 32_768.0;
    }
    let quiet = vec![0.0f32; beam.len()];
    for (second_at, phrase, hint_word) in [
        (None, Some("hey jarvis"), Value::from("hey_jarvis")),
        (Some(LISTEN_WAKE_END + window), None, Value::Null),
        (Some(LISTEN_WAKE_END - window), None, Value::Null),
        (
            Some(LISTEN_WAKE_END + window + 1),
            Some("hey jarvis"),
            Value::from("hey_jarvis"),
        ),
    ] {
        let calls = Calls::default();
        let out = Shared::default();
        let mut lines = Lines::new("test", out.clone());
        let rule = utterance_capture::Rule::new(listening(16_000).figures(), None).unwrap();
        let model = silero_vad::SileroModel::from_bytes(silero_vad::GRAPH).unwrap();
        let mut listen = Listening::new(
            model,
            rule,
            1.0,
            200_000,
            EPOCH,
            Some(Transcribe::new(
                Box::new(Scripted {
                    calls: calls.clone(),
                    answer: heard_well(),
                }),
                16_000,
                transcript_gate::Rule::new(transcript_gate::Figures::PORTED).unwrap(),
                hints_of(&[("hey_jarvis", "hey jarvis"), ("alexa", "alexa")]),
            )),
        );
        let first: [&[f32]; 1] = [&[0.0]];
        listen.shown(&Planar::new(BEAMS, 0, &first).unwrap());
        listen
            .claimed(&claim("hey_jarvis", LISTEN_WAKE_END))
            .unwrap();
        if let Some(at) = second_at {
            listen.claimed(&claim("alexa", at)).unwrap();
        }
        listen.granted(&mut lines, request_ending(LISTEN_WAKE_END));
        let all: [&[f32]; 2] = [&quiet, &beam];
        listen
            .read(&Planar::new(BEAMS, 0, &all).unwrap(), &mut lines)
            .unwrap_or_else(|e| panic!("{e}"));
        let lines = out.lines();
        assert_eq!(
            calls.phrases(),
            [phrase.map(str::to_owned)],
            "second word at {second_at:?}: {lines:?}"
        );
        assert_eq!(
            recorded_series::of(&lines, "transcript")[0]["hint_word"],
            hint_word,
            "second word at {second_at:?}"
        );
        assert_eq!(
            listen.claimed(&claim("hey_mycroft", LISTEN_WAKE_END)),
            Err(wake_hint::UnknownWord)
        );
    }
}

#[test]
fn a_listening_without_a_transcriber_takes_every_claim() {
    let rule = utterance_capture::Rule::new(listening(16_000).figures(), None).unwrap();
    let model = silero_vad::SileroModel::from_bytes(silero_vad::GRAPH).unwrap();
    let mut listen = Listening::new(model, rule, 1.0, 200_000, EPOCH, None);
    let claim = Addressed {
        address: brenn_stage::Address {
            stream: BEAMS,
            epoch: EPOCH,
            span: Span::new(0, HEARD).unwrap(),
        },
        body: WakeClaim {
            word: "any_word",
            channel: 0,
            score: 0.9,
            level: 1e-3,
            direction: Direction::FixedBeam { angle: 0.0 },
            wake_end: HEARD - 1_280,
        },
    };
    assert_eq!(listen.claimed(&claim), Ok(()));
}

/// The events of `lines`, in order.
fn events(lines: &[Value]) -> Vec<&str> {
    lines.iter().map(|l| l["event"].as_str().unwrap()).collect()
}

/// The address of a line: stream, epoch and span.
fn address_of(line: &Value) -> [Value; 4] {
    ["stream_key", "epoch_id", "start_frame", "end_frame"].map(|k| line[k].clone())
}

/// The frames of a line's span.
fn span_of(line: &Value) -> u64 {
    line["end_frame"].as_u64().unwrap() - line["start_frame"].as_u64().unwrap()
}

#[test]
fn one_settled_utterance_is_one_call_and_its_lines_follow_the_closing() {
    let (wave, _) = phrase_then(true);
    let (lines, calls) = transcribed_lines(&wave, &Run::whole(PHRASE_BLOCK), heard_well());
    let of = |event| recorded_series::of(&lines, event);
    let settled = of("utterance_settled");
    assert_eq!(settled.len(), 1, "{lines:?}");
    let settled = settled[0];
    assert_eq!(calls, [(span_of(settled) as usize, 16_000)]);

    let events = events(&lines);
    let at = events
        .iter()
        .position(|e| *e == "utterance_settled")
        .unwrap();
    assert_eq!(
        events[at..at + 4],
        [
            "utterance_settled",
            "listen_closed",
            "transcript",
            "transcript_gate"
        ]
    );
    let (transcript, gate) = (&lines[at + 2], &lines[at + 3]);
    assert_eq!(address_of(transcript), address_of(settled));
    assert_eq!(address_of(gate), address_of(settled));
    assert_eq!(transcript["text"], " What time is it?");
    assert_eq!(transcript["channel"], of("utterance")[0]["channel"]);
    assert_eq!(transcript["clipped_samples"], 0);
    assert_eq!(transcript["confidence"]["segments"], 1);
    assert_eq!(gate["verdict"], "dispatch");
    assert_eq!(gate["provenance"], "wake");
    for event in ["transcript_failed", "utterance_unread"] {
        assert!(of(event).is_empty(), "{event}");
    }
}

#[test]
fn each_answer_is_its_line_and_the_gate_s_verdict() {
    let (wave, _) = phrase_then(true);
    for (answer, line, reason) in [
        (
            Err(Failure {
                kind: FailureKind::Unreachable,
                detail: "connection refused".to_owned(),
            }),
            "transcript_failed",
            "failed",
        ),
        (
            Ok(Transcript {
                text: "  ".to_owned(),
                confidence: None,
            }),
            "transcript",
            "empty",
        ),
        (
            Ok(Transcript {
                text: "Thank you.".to_owned(),
                confidence: Confidence::new(-0.9, 0.6, 1.0, 1),
            }),
            "transcript",
            "low_confidence",
        ),
    ] {
        let (lines, calls) = transcribed_lines(&wave, &Run::whole(PHRASE_BLOCK), answer);
        assert_eq!(calls.len(), 1, "{reason}");
        let heard: Vec<&Value> = lines
            .iter()
            .filter(|l| ["transcript", "transcript_failed"].contains(&l["event"].as_str().unwrap()))
            .collect();
        assert_eq!(heard.len(), 1, "{reason}: {lines:?}");
        assert_eq!(heard[0]["event"], line, "{reason}");
        let gate = recorded_series::of(&lines, "transcript_gate");
        assert_eq!(gate.len(), 1, "{reason}");
        assert_eq!(gate[0]["verdict"], "decline", "{reason}");
        assert_eq!(gate[0]["reason"], reason);
        match reason {
            "failed" => {
                assert_eq!(heard[0]["kind"], "unreachable");
                assert_eq!(heard[0]["detail"], "connection refused");
                assert_eq!(gate[0]["failure"], "unreachable");
            }
            "low_confidence" => {
                assert_eq!(gate[0]["no_speech_prob"], 0.6f32);
                assert_eq!(gate[0]["avg_logprob"], -0.9f32);
            }
            _ => assert_eq!(heard[0]["confidence"], Value::Null),
        }
    }
}

/// The wake phrase, then the command, [`PAUSE`], the command again and
/// [`AFTER_LAST`] of silence, from the first beam's angle.
fn command_twice() -> Vec<i16> {
    let phrase = oww_test_data::phrase_s16();
    let clip = oww_test_data::command_s16();
    let first = BEFORE + phrase.len() + PAUSE;
    let second = first + clip.len() + PAUSE;
    oww_test_data::across_two_mics(
        &[(BEFORE, phrase), (first, clip), (second, clip)],
        ACROSS,
        second + clip.len() + AFTER_LAST,
    )
}

#[test]
fn a_pause_inside_the_command_is_one_call_for_the_longer_utterance() {
    let (lines, calls) =
        transcribed_lines(&command_twice(), &Run::whole(PHRASE_BLOCK), heard_well());
    let of = |event| recorded_series::of(&lines, event);
    assert!(!of("utterance_withdrawn").is_empty(), "{lines:?}");
    let settled = of("utterance_settled");
    assert_eq!(settled.len(), 1, "{lines:?}");
    let longest = of("utterance").into_iter().map(span_of).max().unwrap();
    assert_eq!(span_of(settled[0]), longest);
    assert_eq!(calls, [(longest as usize, 16_000)]);
    assert_eq!(address_of(of("transcript")[0]), address_of(settled[0]));
}

#[test]
fn an_utterance_the_retention_does_not_hold_is_unread_and_the_run_goes_on() {
    let front = spaced(LISTEN_RETAIN);
    let retain = build_listening(&front, Some(&deciding(None)), &listening(128_000))
        .unwrap()
        .least_retain_frames(PHRASE_BLOCK as u64) as usize;
    let run = Run {
        retain_frames: retain,
        ..Run::whole(PHRASE_BLOCK)
    };
    let (lines, calls) = transcribed_lines(&command_twice(), &run, heard_well());
    let of = |event| recorded_series::of(&lines, event);
    let settled = of("utterance_settled");
    assert_eq!(settled.len(), 1, "{lines:?}");
    let unread = of("utterance_unread");
    assert_eq!(unread.len(), 1, "{lines:?}");
    assert_eq!(address_of(unread[0]), address_of(settled[0]));
    assert!(calls.is_empty());
    for event in ["transcript", "transcript_failed", "transcript_gate"] {
        assert!(of(event).is_empty(), "{event}");
    }
    // Every block was taken, and the front end finished after them.
    assert_eq!(events(&lines).last(), Some(&"front_end_depth"));
}

/// The first block at least 8 000 frames after the command's audible end on
/// the later microphone: past the speech scorer's release, so its utterance
/// is said, and well before capture's continuation runs out.
fn after_the_utterance_is_said(command_at: usize) -> usize {
    let quiet = command_at + ACROSS + oww_test_data::COMMAND_AUDIBLE_END;
    (quiet + 8_000).div_ceil(PHRASE_BLOCK) * PHRASE_BLOCK
}

/// The lines of a run cut by `cut` after the command's utterance is said
/// and before it settles, ending there when `last`, and the transcriber's
/// calls.
fn cut_after_the_utterance(cut: Cut, last: bool) -> (Vec<Value>, Vec<(usize, u32)>) {
    let (wave, command_at) = phrase_then(true);
    let at = after_the_utterance_is_said(command_at);
    let run = Run {
        cut: Some((at, cut)),
        end_at: last.then_some(at),
        ..Run::whole(PHRASE_BLOCK)
    };
    let (lines, calls) = transcribed_lines(&wave, &run, heard_well());
    let events = events(&lines);
    let discontinuity = events
        .iter()
        .position(|e| *e == "front_end_discontinuity")
        .unwrap();
    assert!(events[..discontinuity].contains(&"utterance"), "{lines:?}");
    assert!(
        !events[..discontinuity].contains(&"utterance_settled"),
        "{lines:?}"
    );
    (lines, calls)
}

/// From the first `utterance_settled` on, the listening's and the
/// transcribing's events of `lines`.
fn from_the_settling(lines: &[Value]) -> Vec<&str> {
    events(lines)
        .into_iter()
        .skip_while(|e| *e != "utterance_settled")
        .filter(|e| {
            wake_lines::LISTEN_EVENTS.contains(e) || wake_lines::TRANSCRIPT_EVENTS.contains(e)
        })
        .collect()
}

#[test]
fn a_loss_while_an_utterance_is_said_settles_it_unread() {
    for last in [false, true] {
        let (lines, calls) = cut_after_the_utterance(Cut::Loss(320), last);
        assert_eq!(
            from_the_settling(&lines),
            ["utterance_settled", "listen_closed", "utterance_unread"],
            "last {last}"
        );
        assert_eq!(
            recorded_series::of(&lines, "listen_closed")[0]["reason"],
            "discontinuity"
        );
        assert!(calls.is_empty(), "last {last}");
    }
}

#[test]
fn a_break_while_an_utterance_is_said_settles_it_and_it_is_transcribed() {
    for last in [false, true] {
        let (lines, calls) = cut_after_the_utterance(Cut::Break, last);
        assert_eq!(
            from_the_settling(&lines),
            [
                "utterance_settled",
                "listen_closed",
                "transcript",
                "transcript_gate"
            ],
            "last {last}"
        );
        assert_eq!(
            recorded_series::of(&lines, "listen_closed")[0]["reason"],
            "discontinuity"
        );
        let settled = recorded_series::of(&lines, "utterance_settled")[0];
        assert_eq!(calls, [(span_of(settled) as usize, 16_000)], "last {last}");
        if last {
            // At the finish, before the front end's closing lines.
            let events = events(&lines);
            let gate = events.iter().position(|e| *e == "transcript_gate").unwrap();
            let closing = &events[gate + 1..];
            assert!(
                !closing.is_empty()
                    && closing
                        .iter()
                        .all(|e| ["front_end_depth", "front_end_time"].contains(e)),
                "{closing:?}"
            );
        }
    }
}

#[test]
fn a_run_that_ends_with_an_utterance_said_and_not_settled_transcribes_nothing() {
    let (wave, command_at) = phrase_then(true);
    let run = Run {
        end_at: Some(after_the_utterance_is_said(command_at)),
        ..Run::whole(PHRASE_BLOCK)
    };
    let (lines, calls) = transcribed_lines(&wave, &run, heard_well());
    let of = |event| recorded_series::of(&lines, event);
    assert!(!of("utterance").is_empty(), "{lines:?}");
    assert!(of("utterance_settled").is_empty(), "{lines:?}");
    assert!(calls.is_empty());
    assert!(
        !lines
            .iter()
            .any(|l| wake_lines::TRANSCRIPT_EVENTS.contains(&l["event"].as_str().unwrap()))
    );
}

#[test]
fn the_transcribing_lines_do_not_depend_on_the_block_length() {
    let wave = command_twice();
    let transcribed = |block| -> Vec<Value> {
        transcribed_lines(&wave, &Run::whole(block), heard_well())
            .0
            .into_iter()
            .filter(|l| wake_lines::TRANSCRIPT_EVENTS.contains(&l["event"].as_str().unwrap()))
            .map(|mut l| {
                l.as_object_mut().unwrap().remove("ts_ms");
                l
            })
            .collect()
    };
    let short = transcribed(PHRASE_BLOCK);
    assert_eq!(short.len(), 2, "{short:?}");
    assert_eq!(short, transcribed(1_300));
}

#[test]
fn with_the_transcribing_the_opening_lines_end_with_transcribing_started() {
    for (stated_language, phrase_as, language, wake_phrase) in [
        (None, PhraseAs::Unsent, serde_json::Value::Null, "none"),
        (
            Some("en".to_owned()),
            PhraseAs::Both,
            serde_json::json!("en"),
            "both",
        ),
    ] {
        let mut given = transcribing(heard_well(), &Calls::default());
        given.args.language = stated_language;
        given.args.wake_phrase = phrase_as;
        let consumer = build_transcribing(
            &front(160_000),
            Some(&deciding(None)),
            Some(&listening(16_000)),
            Some(given),
        )
        .unwrap_or_else(|e| panic!("{e}"))
        .start(EPOCH, Lines::new("test", Shared::default()));
        let out = Shared::default();
        consumer.started(&mut Lines::new("test", out.clone()));
        let opening = out.lines();
        assert_eq!(
            events(&opening),
            [
                "front_end_started",
                "wake_scoring_started",
                "wake_deciding_started",
                "listening_started",
                "transcribing_started"
            ]
        );
        let mut started = opening[4].clone();
        started.as_object_mut().unwrap().remove("ts_ms");
        assert_eq!(
            started,
            serde_json::json!({
                "event": "transcribing_started",
                "url": "http://127.0.0.1:9",
                "model": "scripted",
                "language": language,
                "wake_phrase": wake_phrase,
                // deciding.saying_frames 6 400 against the tail of 8 000
                // and the release of 4 096 less the claim lag of 1 280.
                "hint_window_frames": 6_400,
                "rate_hz": 16_000,
                "no_speech_max": 0.2,
                "avg_logprob_min": null,
                "notice_failed_wake": false,
            })
        );
    }
}

#[test]
fn the_transcribing_without_the_listening_is_refused() {
    let refused = build_transcribing(
        &front(160_000),
        Some(&deciding(None)),
        None,
        Some(transcribing(heard_well(), &Calls::default())),
    )
    .err()
    .unwrap();
    assert_eq!(refused, "[transcription] is given without [listening]");
}

#[test]
fn without_the_transcribing_no_transcribing_line_is_written() {
    let (wave, _) = phrase_then(true);
    let lines = listen_lines(&listening(128_000), &wave, PHRASE_BLOCK, None);
    assert!(!recorded_series::of(&lines, "utterance_settled").is_empty());
    assert!(!lines.iter().any(|l| {
        let event = l["event"].as_str().unwrap();
        wake_lines::TRANSCRIPT_EVENTS.contains(&event) || event == "transcribing_started"
    }));
}

/// A request granted on beam 1 whose wake ends at `wake_end`.
fn request_ending(wake_end: u64) -> Message<WakeRequest<'static>> {
    Message {
        stream: BEAMS,
        span: Span::new(wake_end - 1_280, wake_end).unwrap(),
        body: WakeRequest {
            claim: WakeClaim {
                word: "hey_jarvis",
                channel: 1,
                score: 0.9,
                level: 1e-3,
                direction: Direction::FixedBeam { angle: 0.0 },
                wake_end,
            },
            meaning: Meaning::Address { route: "assistant" },
            claims: 1,
        },
    }
}

#[test]
fn an_utterance_a_second_grant_settles_is_transcribed_at_the_next_read() {
    let calls = Calls::default();
    let out = Shared::default();
    let mut lines = Lines::new("test", out.clone());
    let rule = utterance_capture::Rule::new(listening(16_000).figures(), None).unwrap();
    let model = silero_vad::SileroModel::from_bytes(silero_vad::GRAPH).unwrap();
    let mut listen = Listening::new(
        model,
        rule,
        1.0,
        200_000,
        EPOCH,
        Some(Transcribe::new(
            Box::new(Scripted {
                calls: calls.clone(),
                answer: heard_well(),
            }),
            16_000,
            transcript_gate::Rule::new(transcript_gate::Figures::PORTED).unwrap(),
            hints_of(&[("hey_jarvis", "hey jarvis")]),
        )),
    );
    // The command on beam 1 from 2 000 frames after the wake's end, read
    // first to 8 000 frames past its audible end, and then 4 000 more.
    let command_at = LISTEN_WAKE_END as usize + 2_000;
    let said_by = command_at + oww_test_data::COMMAND_AUDIBLE_END + 8_000;
    let mut beam = vec![0.0f32; said_by + 4_000];
    for (b, s) in beam[command_at..]
        .iter_mut()
        .zip(oww_test_data::command_s16())
    {
        *b = f32::from(*s) / 32_768.0;
    }
    let quiet = vec![0.0f32; beam.len()];
    let first: [&[f32]; 1] = [&[0.0]];
    listen.shown(&Planar::new(BEAMS, 0, &first).unwrap());
    listen.granted(&mut lines, request_ending(LISTEN_WAKE_END));
    let said: [&[f32]; 2] = [&quiet[..said_by], &beam[..said_by]];
    listen
        .read(&Planar::new(BEAMS, 0, &said).unwrap(), &mut lines)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        recorded_series::of(&out.lines(), "utterance").len(),
        1,
        "{:?}",
        out.lines()
    );
    listen.granted(&mut lines, request_ending(said_by as u64));
    assert!(calls.taken().is_empty());
    let all: [&[f32]; 2] = [&quiet, &beam];
    listen
        .read(&Planar::new(BEAMS, 0, &all).unwrap(), &mut lines)
        .unwrap_or_else(|e| panic!("{e}"));

    let lines = out.lines();
    let settled = recorded_series::of(&lines, "utterance_settled");
    assert_eq!(settled.len(), 1, "{lines:?}");
    assert_eq!(calls.taken(), [(span_of(settled[0]) as usize, 16_000)]);
    assert_eq!(
        from_the_settling(&lines)[..5],
        [
            "utterance_settled",
            "listen_closed",
            "listen_opened",
            "transcript",
            "transcript_gate"
        ],
        "{lines:?}"
    );
    assert_eq!(
        recorded_series::of(&lines, "listen_closed")[0]["reason"],
        "superseded"
    );
}

#[test]
fn an_utterance_whose_window_starts_before_a_break_is_unread() {
    // The command on beam 1 from 12 000 frames after the wake's end, past
    // the preroll, so the speech scorer hears no run at or before the wake's
    // end and the utterance starts at the window's `from`; a break, where
    // given, lies between `from` and the wake's end.
    let from = LISTEN_WAKE_END - utterance_capture::Figures::PORTED.wake_back_frames;
    let break_at = LISTEN_WAKE_END - 10_000;
    assert!(from < break_at);
    let command_at = LISTEN_WAKE_END as usize + 12_000;
    let mut beam = vec![0.0f32; command_at + oww_test_data::command_s16().len() + AFTER_LAST];
    for (b, s) in beam[command_at..]
        .iter_mut()
        .zip(oww_test_data::command_s16())
    {
        *b = f32::from(*s) / 32_768.0;
    }
    let quiet = vec![0.0f32; beam.len()];
    for broken in [false, true] {
        let calls = Calls::default();
        let out = Shared::default();
        let mut lines = Lines::new("test", out.clone());
        let rule = utterance_capture::Rule::new(listening(16_000).figures(), None).unwrap();
        let model = silero_vad::SileroModel::from_bytes(silero_vad::GRAPH).unwrap();
        let mut listen = Listening::new(
            model,
            rule,
            1.0,
            200_000,
            EPOCH,
            Some(Transcribe::new(
                Box::new(Scripted {
                    calls: calls.clone(),
                    answer: heard_well(),
                }),
                16_000,
                transcript_gate::Rule::new(transcript_gate::Figures::PORTED).unwrap(),
                hints_of(&[("hey_jarvis", "hey jarvis")]),
            )),
        );
        let first: [&[f32]; 1] = [&[0.0]];
        listen.shown(&Planar::new(BEAMS, 0, &first).unwrap());
        if broken {
            listen.discontinuity(&mut lines, break_at);
        }
        listen.granted(&mut lines, request_ending(LISTEN_WAKE_END));
        let all: [&[f32]; 2] = [&quiet, &beam];
        listen
            .read(&Planar::new(BEAMS, 0, &all).unwrap(), &mut lines)
            .unwrap_or_else(|e| panic!("{e}"));

        let lines = out.lines();
        let settled = recorded_series::of(&lines, "utterance_settled");
        assert_eq!(settled.len(), 1, "broken {broken}: {lines:?}");
        assert_eq!(settled[0]["start_frame"], from, "broken {broken}");
        if broken {
            assert_eq!(
                from_the_settling(&lines),
                ["utterance_settled", "listen_closed", "utterance_unread"]
            );
            let unread = recorded_series::of(&lines, "utterance_unread");
            assert_eq!(address_of(unread[0]), address_of(settled[0]));
            assert!(calls.taken().is_empty());
        } else {
            assert_eq!(
                from_the_settling(&lines),
                [
                    "utterance_settled",
                    "listen_closed",
                    "transcript",
                    "transcript_gate"
                ]
            );
            assert_eq!(calls.taken(), [(span_of(settled[0]) as usize, 16_000)]);
        }
    }
}
