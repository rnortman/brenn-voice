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
use openwakeword::{OwwModels, WAKE_HEARD_SAMPLES};
use oww_test_data::{models, models_with_a_broken_wake_head};
use recorded_series::Shared;
use serde_json::Value;
use wake_scoring_pipeline::ScoringError;

use crate::{Built, WakeArgs, WakeError, WakeFrontEnd, build};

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
    build(front, wake, models, CAPTURED, clock(hz), spec(hz))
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
