//! The consumer's build, its refusals, the block bound, and its lines around
//! a discontinuity.

use std::num::NonZeroU32;

use aec_beams_front_end::FrontArgs;
use aec_beams_front_end::replay::Replayed;
use audio_input::{ChannelRole, Gap, InputBlock, LossCause, SampleFormat, StreamSpec};
use block_relay::{Consumer, Handed};
use brenn_stage::{ClockId, ClockSpec, EpochId, StreamKey};
use event_lines::Lines;
use front_end_lines::Detail;
use openwakeword::{OWW_TIMING, OwwModels, REFRACTORY_SAMPLES, WAKE_HEARD_SAMPLES};
use oww_test_data::{models, models_with_a_broken_wake_head};
use recorded_series::Shared;
use serde_json::Value;
use wake_scoring_pipeline::ScoringError;

use crate::{Built, DecideArgs, MeaningArg, WakeArgs, WakeConfig, WakeError, WakeFrontEnd, build};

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
