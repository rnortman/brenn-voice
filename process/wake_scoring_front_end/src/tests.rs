//! The consumer's build, its refusals, the block bound, and its lines around
//! a discontinuity.

use std::num::NonZeroU32;

use aec_beams_front_end::FrontArgs;
use aec_beams_front_end::replay::Replayed;
use audio_input::{ChannelRole, Gap, InputBlock, LossCause, SampleFormat, StreamSpec};
use block_relay::{Consumer, Handed};
use brenn_stage::{ClockId, ClockSpec, EpochId, Message, Planar, Span, StreamKey};
use event_lines::Lines;
use front_end_lines::Detail;
use openwakeword::{OWW_TIMING, OwwModels, REFRACTORY_SAMPLES, WAKE_HEARD_SAMPLES};
use oww_test_data::{models, models_with_a_broken_wake_head};
use recorded_series::Shared;
use serde_json::Value;
use wake_claim::{Direction, WakeClaim};
use wake_policy::{Meaning, WakeRequest};
use wake_scoring_pipeline::ScoringError;

use crate::listen::Listening;
use crate::{
    Built, DecideArgs, ListenArgs, MeaningArg, WakeArgs, WakeConfig, WakeError, WakeFrontEnd,
    build, gain_factor,
};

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
    models: OwwModels,
    hz: u32,
) -> Result<Built, String> {
    let wake = WakeConfig {
        scoring: wake.clone(),
        deciding: None,
        listening: None,
    };
    build(front, &wake, models, CAPTURED, clock(hz), spec(hz))
}

/// [`build`] at 16 kHz with `deciding`.
fn build_deciding(
    front: &FrontArgs,
    deciding: &DecideArgs,
    models: OwwModels,
) -> Result<Built, String> {
    build(
        front,
        &WakeConfig {
            scoring: wake(),
            deciding: Some(deciding.clone()),
            listening: None,
        },
        models,
        CAPTURED,
        clock(16_000),
        spec(16_000),
    )
}

/// An address to `assistant`, a saying of 6 400 frames, the floor of
/// `level_floor_db`, source 5.
fn deciding(level_floor_db: Option<f64>) -> DecideArgs {
    DecideArgs {
        meaning: MeaningArg::Address("assistant".to_owned()),
        saying_frames: 6_400,
        level_floor_db,
        source: 5,
    }
}

fn front(retain_frames: usize) -> FrontArgs {
    FrontArgs {
        cancelled_stream_key: 8,
        beams_stream_key: 9,
        canceller_partitions: 1,
        canceller_drift: 0.99,
        array_mics: 2,
        array_spacing_frames: 1.0,
        beam_angles_deg: vec![60.0, 120.0],
        retain_frames,
        lines: Detail::Summary,
        lines_out: "front.jsonl".to_owned(),
    }
}

fn wake() -> WakeArgs {
    WakeArgs {
        word: "hey_jarvis".to_owned(),
        threshold: 0.5,
        gain_db: 0.0,
        mic: 1,
    }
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
    assert_eq!(refused, "--wake-mic 2 is not below --array-mics 2");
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
    let least = lags + WAKE_HEARD_SAMPLES;
    for retain in [16_000, least as usize] {
        let refused = build_at(&front(retain), &wake(), models(), 16_000)
            .err()
            .unwrap();
        assert_eq!(
            refused,
            format!(
                "--retain-frames {retain} takes no block with the wake flags: it must be at \
                 least the stages' lags ({lags} frames) plus WAKE_HEARD_SAMPLES (31840) plus \
                 the frames of the longest block handed"
            )
        );
    }
    let out = Shared::default();
    built(least as usize + 1, out.clone());
    assert!(out.lines().is_empty());
}

#[test]
fn a_front_end_the_pipeline_refuses_is_its_usage_text() {
    let mut odd = front(64_000);
    odd.beams_stream_key = CAPTURED.0;
    let refused = build_at(&odd, &wake(), models(), 16_000).err().unwrap();
    assert!(refused.starts_with("the front end: "), "{refused}");
}

#[test]
fn a_block_over_the_bound_is_refused_before_anything_changes() {
    let longest = 640;
    let retain = (lags() + WAKE_HEARD_SAMPLES) as usize + longest;
    let out = Shared::default();
    let mut consumer = built(retain, out.clone());

    let long = pcm(0, longest + 1);
    match consumer.handed(block(0, &long)) {
        Err(error @ WakeError::BlockTooLong { .. }) => assert_eq!(
            error.to_string(),
            format!(
                "a block of {} frames is longer than --retain-frames {retain} lets the wake \
                 scoring read; a block of that length needs --retain-frames {} or more",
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
        serde_json::json!([{ "word": "hey_jarvis", "threshold": 0.5 }])
    );
    assert_eq!(started["gain_db"], 0.0);
    assert_eq!(started["scorer"]["heard_frames"], WAKE_HEARD_SAMPLES);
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
        assert_eq!(
            built.longest_block(),
            retain as u64 - lags() - WAKE_HEARD_SAMPLES
        );
        // The least retention for the longest block is the retention given.
        assert_eq!(
            built.least_retain_frames(built.longest_block()),
            retain as u64
        );
        assert_eq!(
            built.least_retain_frames(320),
            lags() + WAKE_HEARD_SAMPLES + 320
        );
    }
    // The consumer takes a block of exactly that length.
    let longest = 640;
    let retain = (lags() + WAKE_HEARD_SAMPLES) as usize + longest;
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
    let retain = (lags() + WAKE_HEARD_SAMPLES) as usize + longest;
    let out = Shared::default();
    let mut consumer = build_at(
        &front(retain),
        &wake(),
        models_with_a_broken_wake_head(),
        16_000,
    )
    .unwrap_or_else(|e| panic!("{e}"))
    .start(EPOCH, Lines::new("test", out.clone()));

    let mut first = 0;
    let (error, before) = loop {
        assert!(first < 160_000, "the broken wake head fails");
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
    FrontArgs {
        array_spacing_frames: 4.0,
        ..front(40_000)
    }
}

/// The test phrase from the first beam's angle, with the silence around it,
/// handed in blocks of [`PHRASE_BLOCK`] to the consumer `deciding` builds:
/// every line it wrote.
fn phrase_lines(deciding: Option<&DecideArgs>) -> Vec<Value> {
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
    let advance = 64_000 - WAKE_HEARD_SAMPLES;
    let most = 32 * REFRACTORY_SAMPLES - advance - OWW_TIMING.lag;
    let mut at = deciding(None);
    at.saying_frames = most;
    assert!(build_deciding(&front(64_000), &at, models()).is_ok());
    at.saying_frames = most + 1;
    let refused = build_deciding(&front(64_000), &at, models()).err().unwrap();
    assert_eq!(
        refused,
        format!(
            "--wake-saying-frames {} with 2 beams and --retain-frames 64000 could leave 66 \
             claims pending, more than the wake policy's 64",
            most + 1
        )
    );
}

#[test]
fn a_deciding_the_policy_refuses_is_its_usage_text() {
    let mut empty = deciding(None);
    empty.meaning = MeaningArg::Address(String::new());
    let refused = build_deciding(&front(64_000), &empty, models())
        .err()
        .unwrap();
    assert_eq!(refused, "the wake policy: word 0 has an empty route");
}

/// No gain, the ported tail, and a wait of `command_wait_frames`.
fn listening(command_wait_frames: u64) -> ListenArgs {
    ListenArgs {
        gain_db: 0.0,
        wake_tail_frames: 8_000,
        command_wait_frames,
    }
}

/// [`build`] at 16 kHz with `deciding` and `listening`, either absent.
fn build_listening(
    front: &FrontArgs,
    deciding: Option<&DecideArgs>,
    listening: &ListenArgs,
) -> Result<Built, String> {
    build(
        front,
        &WakeConfig {
            scoring: wake(),
            deciding: deciding.cloned(),
            listening: Some(listening.clone()),
        },
        models(),
        CAPTURED,
        clock(16_000),
        spec(16_000),
    )
}

/// How far the listening of [`listening`] behind [`deciding`] reads back.
fn listen_reach() -> u64 {
    deciding(None).saying_frames
        + OWW_TIMING.lag
        + WAKE_HEARD_SAMPLES
        + utterance_capture::Figures::PORTED.wake_back_frames
        + silero_vad::SILERO_TIMING.context
}

#[test]
fn the_pending_bound_with_the_listening_advances_by_the_block_it_leaves() {
    // A showing's ring end advances by at most the retention less the
    // listening's reach back, so the claims pending at once end within a
    // stretch of the saying, the scorer's lag and that advance.
    let decide = deciding(None);
    let retain = 32 * REFRACTORY_SAMPLES + listen_reach() - decide.saying_frames - OWW_TIMING.lag;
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
            "--wake-saying-frames {} with 2 beams and --retain-frames {} could leave 66 claims \
             pending, more than the wake policy's 64",
            decide.saying_frames,
            retain + 1
        )
    );
}

#[test]
fn the_listening_without_the_deciding_or_with_a_command_is_refused() {
    let refused = build_listening(&front(160_000), None, &listening(128_000))
        .err()
        .unwrap();
    assert_eq!(
        refused,
        "the listening flags are given without the deciding flags"
    );
    let mut command = deciding(None);
    command.meaning = MeaningArg::Command;
    let refused = build_listening(&front(160_000), Some(&command), &listening(128_000))
        .err()
        .unwrap();
    assert_eq!(
        refused,
        "the listening flags with --wake-meaning command: no window could open"
    );
}

#[test]
fn a_route_or_a_rule_capture_refuses_is_the_listening_s_usage_text() {
    let mut long = deciding(None);
    long.meaning = MeaningArg::Address("r".repeat(65));
    let refused = build_listening(&front(160_000), Some(&long), &listening(128_000))
        .err()
        .unwrap();
    assert_eq!(refused, "--wake-meaning: a route of 65 bytes, more than 64");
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
            "--listen-gain-db NaN: a factor of NaN is not finite and above zero",
        ),
        (
            1e4,
            "--listen-gain-db 10000: a factor of inf is not finite and above zero",
        ),
        (
            f64::NEG_INFINITY,
            "--listen-gain-db -inf: a factor of 0 is not finite and above zero",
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
    let longest = DecideArgs {
        saying_frames: u64::MAX,
        ..deciding(None)
    };
    let refused = build_listening(&front(160_000), Some(&longest), &listening(128_000))
        .err()
        .unwrap();
    assert_eq!(
        refused,
        format!(
            "--retain-frames 160000 takes no block with the listening flags: it must be at \
             least the stages' lags ({} frames) plus the listening's reach back ({} \
             frames: --wake-saying-frames, the wake scorer's lag, WAKE_HEARD_SAMPLES, \
             wake_back_frames and the speech scorer's context) plus the frames of the longest \
             block handed",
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
            "--retain-frames {least} takes no block with the listening flags: it must be at \
             least the stages' lags ({lags} frames) plus the listening's reach back ({reach} \
             frames: --wake-saying-frames, the wake scorer's lag, WAKE_HEARD_SAMPLES, \
             wake_back_frames and the speech scorer's context) plus the frames of the longest \
             block handed"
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
    let front = FrontArgs {
        array_spacing_frames: 4.0,
        ..front(LISTEN_RETAIN)
    };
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
    let rule = utterance_capture::Rule::new(listening(16_000).figures()).unwrap();
    let model = silero_vad::SileroModel::from_bytes(silero_vad::GRAPH).unwrap();
    let mut listen = Listening::new(model, rule, gain_factor(gain_db), retain_frames, EPOCH);
    let first: [&[f32]; 1] = [&[0.0]];
    listen.shown(&Planar::new(BEAMS, 0, &first).unwrap());
    listen.granted(
        lines,
        Message {
            stream: BEAMS,
            span: Span::new(LISTEN_WAKE_END - 1_280, LISTEN_WAKE_END).unwrap(),
            body: WakeRequest {
                claim: WakeClaim {
                    word: "hey_jarvis",
                    channel: 1,
                    score: 0.9,
                    level: 1e-3,
                    direction: Direction::FixedBeam { angle: 0.0 },
                    wake_end: LISTEN_WAKE_END,
                },
                meaning: Meaning::Address { route: "assistant" },
                claims: 1,
            },
        },
    );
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
            "the listening had to read frame {READ_FROM}, which --retain-frames 1000 no \
             longer holds; it needed --retain-frames {least} or more"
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
