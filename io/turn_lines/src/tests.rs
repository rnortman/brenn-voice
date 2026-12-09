use super::*;
use brain_codec::{Reply, VolumeMark};
use brenn_stage::{ClockId, StreamKey};
use bus::{Body, Delivery, Facts, Gap, Refusal, Resume, Urgency};
use serde_json::{Value, json};
use transcript::{Confidence, FailureKind};
use transcript_gate::Provenance;
use utterance_capture::{Opening, Route};
use wake_claim::Direction;

/// The one line `write` writes.
fn written(write: impl FnOnce(&mut Lines<Vec<u8>>)) -> String {
    let mut lines = Lines::new("test", Vec::new());
    write(&mut lines);
    assert!(lines.failure().is_none());
    let out = String::from_utf8(lines.into_inner()).expect("lines are UTF-8");
    let line = out.strip_suffix('\n').expect("a line ends in a newline");
    assert!(!line.contains('\n'), "one line: {out:?}");
    line.to_owned()
}

/// A line's JSON without its `ts_ms`.
fn body(line: &str) -> Value {
    let mut value: Value = serde_json::from_str(line).expect("a line is JSON");
    let stamp = value
        .as_object_mut()
        .expect("a line is an object")
        .remove("ts_ms");
    assert!(stamp.is_some_and(|s| s.is_u64()), "{line}");
    value
}

fn address(stream: u32, epoch: u64, start: u64, end: u64) -> Address {
    Address {
        stream: StreamKey(stream),
        epoch: EpochId(epoch),
        span: Span::new(start, end).unwrap(),
    }
}

fn turn(token: &str) -> TurnRef {
    TurnRef::new(token).unwrap()
}

fn utterance(opening: Opening, end: utterance_capture::End) -> Addressed<Utterance> {
    Addressed {
        address: address(2, 0xab, 1600, 32_000),
        body: Utterance {
            channel: 3,
            direction: Direction::FixedBeam { angle: 0.5 },
            route: Route::new("kitchen").unwrap(),
            opening,
            end,
            over_playback: None,
        },
    }
}

fn grant() -> Opening {
    Opening::Grant {
        stream: StreamKey(1),
        span: Span::new(400, 1200).unwrap(),
        wake_end: 1100,
    }
}

fn granted_utterance_fields() -> Value {
    json!({
        "stream_key": 2,
        "epoch_id": "00000000000000ab",
        "start_frame": 1600,
        "end_frame": 32000,
        "channel": 3,
        "direction": {"kind": "fixed_beam", "angle_rad": 0.5},
        "route": "kitchen",
        "opening": "grant",
        "claim_stream_key": 1,
        "claim_start_frame": 400,
        "claim_end_frame": 1200,
        "wake_end_frame": 1100,
        "end": "speech",
        "over_playback": null,
    })
}

fn with(mut base: Value, more: Value) -> Value {
    let map = base.as_object_mut().unwrap();
    for (k, v) in more.as_object().unwrap() {
        map.insert(k.clone(), v.clone());
    }
    base
}

#[test]
fn transcribe_asked_states_the_utterance_gain_rate_and_hint_word_and_no_frames() {
    let granted = utterance(grant(), utterance_capture::End::Speech);
    assert_eq!(
        body(&written(|l| transcribe_asked(
            l,
            &granted,
            2.5,
            16_000,
            Some("hey_jarvis")
        ))),
        with(
            granted_utterance_fields(),
            json!({
                "event": "transcribe_asked", "gain": 2.5, "rate_hz": 16000,
                "hint_word": "hey_jarvis",
            }),
        )
    );
    let listened = utterance(Opening::Listen, utterance_capture::End::Capped);
    assert_eq!(
        body(&written(|l| transcribe_asked(
            l, &listened, 1.0, 16_000, None
        ))),
        json!({
            "event": "transcribe_asked",
            "stream_key": 2,
            "epoch_id": "00000000000000ab",
            "start_frame": 1600,
            "end_frame": 32000,
            "channel": 3,
            "direction": {"kind": "fixed_beam", "angle_rad": 0.5},
            "route": "kitchen",
            "opening": "listen",
            "end": "capped",
            "over_playback": null,
            "gain": 1.0,
            "rate_hz": 16000,
            "hint_word": null,
        })
    );
}

#[test]
fn subscribe_asked_states_every_field_of_the_hold() {
    for (resume, name) in [
        (Resume::Resume, "resume"),
        (Resume::Cursorless, "cursorless"),
    ] {
        let hold = Hold {
            channel: "brenn:replies".to_owned(),
            push_depth: 8,
            retain_depth: 3,
            resume,
        };
        assert_eq!(
            body(&written(|l| subscribe_asked(l, &hold))),
            json!({
                "event": "subscribe_asked",
                "channel": "brenn:replies",
                "push_depth": 8,
                "retain_depth": 3,
                "resume": name,
            })
        );
    }
}

#[test]
fn publish_asked_states_the_publish_and_its_purpose() {
    let urgencies = [
        (Urgency::VeryLow, "very_low"),
        (Urgency::Low, "low"),
        (Urgency::Normal, "normal"),
        (Urgency::High, "high"),
    ];
    let purposes = [
        (
            Purpose::Utterance {
                route: "r".to_owned(),
                turn: turn("t-1"),
            },
            json!({"purpose": "utterance", "route": "r", "turn": "t-1"}),
        ),
        (
            Purpose::Interruption {
                route: "r".to_owned(),
            },
            json!({"purpose": "interruption", "route": "r"}),
        ),
        (
            Purpose::Wake {
                route: "r".to_owned(),
            },
            json!({"purpose": "wake", "route": "r"}),
        ),
        (
            Purpose::Contract {
                route: "r".to_owned(),
            },
            json!({"purpose": "contract", "route": "r"}),
        ),
        (
            Purpose::Restarted {
                route: "r".to_owned(),
            },
            json!({"purpose": "restarted", "route": "r"}),
        ),
        (
            Purpose::Dropped {
                route: "r".to_owned(),
            },
            json!({"purpose": "dropped", "route": "r"}),
        ),
        (
            Purpose::Missed {
                route: "r".to_owned(),
            },
            json!({"purpose": "missed", "route": "r"}),
        ),
        (
            Purpose::Command {
                word: "w".to_owned(),
            },
            json!({"purpose": "command", "word": "w"}),
        ),
    ];
    for ((urgency, urgency_name), (purpose, purpose_fields)) in
        urgencies.into_iter().cycle().zip(purposes)
    {
        let publish = Publish {
            channel: "brenn:in".to_owned(),
            text: "say \"hi\"\n".to_owned(),
            urgency,
        };
        assert_eq!(
            body(&written(|l| publish_asked(l, &publish, &purpose))),
            with(
                json!({
                    "event": "publish_asked",
                    "channel": "brenn:in",
                    "text": "say \"hi\"\n",
                    "urgency": urgency_name,
                }),
                purpose_fields,
            )
        );
    }
}

#[test]
fn an_unread_utterance_states_its_address_its_body_and_why() {
    let granted = utterance(grant(), utterance_capture::End::Speech);
    for (why, name) in [
        (Unread::BeforeFloor, "before_floor"),
        (Unread::NotHeld, "not_held"),
    ] {
        assert_eq!(
            body(&written(|l| utterance_unread(l, &granted, why))),
            with(
                granted_utterance_fields(),
                json!({"event": "turn_utterance_unread", "why": name}),
            )
        );
    }
}

#[test]
fn an_unplaced_listen_states_its_owner() {
    assert_eq!(
        body(&written(|l| unplaced(l, &Owner::Turn(turn("abc-7"))))),
        json!({"event": "turn_unplaced", "turn": "abc-7"})
    );
    assert_eq!(
        body(&written(|l| unplaced(
            l,
            &Owner::Announcement(announcements::Id::new(NonZeroU64::new(3).unwrap()))
        ))),
        json!({"event": "turn_unplaced", "announcement": 3})
    );
}

#[test]
fn a_pruned_file_states_its_name_and_length() {
    let file = "0000000001-0123456789abcdef0123456789abcdef-0000000000.turn.jsonl";
    assert_eq!(
        body(&written(|l| record_pruned(l, file, 16_384))),
        json!({"event": "turn_record_pruned", "file": file, "bytes": 16_384})
    );
}

#[test]
fn a_stop_of_the_process_s_own_states_its_reason() {
    assert_eq!(
        body(&written(|l| assistant_stopping(l, Stopping::BusEnded))),
        json!({"event": "assistant_stopping", "reason": "bus_ended"})
    );
    assert_eq!(
        body(&written(|l| assistant_stopping(
            l,
            Stopping::ThreadPanicked
        ))),
        json!({"event": "assistant_stopping", "reason": "thread_panicked"})
    );
}

#[test]
fn a_start_that_failed_states_its_reason_detail_and_status() {
    for (reason, name, status) in [
        (NotStarted::Usage, "usage", 2),
        (NotStarted::Head, "head", 1),
        (NotStarted::Models, "models", 1),
        (NotStarted::Bus, "bus", 1),
        (NotStarted::Stopped, "stopped", 0),
    ] {
        assert_eq!(
            body(&written(|l| assistant_not_started(
                l, reason, "why", status
            ))),
            json!({
                "event": "assistant_not_started",
                "reason": name,
                "detail": "why",
                "status": status,
            })
        );
    }
}

#[test]
fn a_panic_states_its_thread_place_and_message_or_null() {
    assert_eq!(
        body(&written(|l| assistant_panicked(
            l,
            Some("capture"),
            Some("src/run.rs:3:5"),
            Some("boom")
        ))),
        json!({
            "event": "assistant_panicked",
            "thread": "capture",
            "location": "src/run.rs:3:5",
            "message": "boom",
        })
    );
    assert_eq!(
        body(&written(|l| assistant_panicked(l, None, None, None))),
        json!({
            "event": "assistant_panicked",
            "thread": null,
            "location": null,
            "message": null,
        })
    );
}

fn configured() -> PipelineStarted<'static> {
    PipelineStarted {
        stream_key: 4,
        clock_id: 9,
        nominal_rate_hz: 16_000,
        turn_tag: "0123abcd",
        pod: "flex",
        longest_block: 512,
        least_retain_frames: 70_000,
        front_end_queue_blocks: 100,
        cancelled_stream_key: 5,
        beams_stream_key: 6,
        canceller_partitions: 16,
        canceller_drift: 0.5,
        array_mics: 4,
        array_spacing_frames: 1.5,
        beam_angles_deg: &[30.0, 90.0],
        retain_frames: 80_000,
        reference_block_frames: 256,
        reference_floor: 0.25,
        words: &[
            StartedWord {
                name: "hey_jarvis",
                model: "heads/hey_jarvis_v0.1.onnx",
                model_sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                threshold: 0.5,
                meaning: "address",
                route: Some("assistant"),
                channel: None,
                level_floor_db: None,
                phrase: "hey jarvis",
            },
            StartedWord {
                name: "hey_mycroft",
                model: "/srv/heads/hey_mycroft_v0.1.onnx",
                model_sha256: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                threshold: 0.25,
                meaning: "command",
                route: None,
                channel: Some("pod.lights_off"),
                level_floor_db: Some(-55.0),
                phrase: "hey mycroft",
            },
        ],
        wake_gain_db: 20.0,
        wake_mic: 0,
        wake_saying_frames: 9_600,
        wake_source: 3,
        listen_gain_db: 30.0,
        listen_wake_tail_frames: 4_800,
        listen_command_wait_frames: 48_000,
        listen_end_silence_frames: 19_968,
        transcribe_url: "http://speech.test:8000/v1",
        transcribe_model: "whisper",
        transcribe_language: Some("en"),
        transcribe_wake_phrase: "prompt",
        transcribe_hint_window_frames: 7_616,
        gate_no_speech_max: 0.25,
        gate_avg_logprob_min: Some(-1.5),
        room: "kitchen",
        response_wait_ms: 8_000,
        continuation_wait_s: 12,
        quiet_frames: 8_000,
        audible_wait_ms: 3_000,
        interruption_wait_s: 30,
        listen_wait_frames: 160_000,
        own_playback: "mute",
        own_playback_tail_frames: 6_400,
        own_playback_speech: "off",
        own_playback_speech_threshold: 0.75,
        own_playback_speech_sustain_frames: 2_048,
        routes: &[
            StartedRoute {
                name: "assistant",
                utterances: "pod.utterances",
                replies: "pod.replies",
                wake: Some("pod.wake"),
                contract: None,
                announcements: Some("pod.announcements"),
            },
            StartedRoute {
                name: "other",
                utterances: "pod.other.utterances",
                replies: "pod.other.replies",
                wake: None,
                contract: Some("pod.other.contract"),
                announcements: None,
            },
        ],
        bus_url: "ws://127.0.0.1:9/attach",
        bus_token_file: "/run/token",
        bus_ident: "flex-1",
        bus_first_attach_ms: 5_000,
        bus_ca_file: None,
        speech_url: "http://other:8000",
        speech_model: "kokoro",
        speech_voice: "af_heart",
        volume_db: -6.0,
        volume_min_db: -30.0,
        volume_max_db: 6.0,
        volume_auto: false,
        volume_auto_source: LevelAdmission::RawMic,
        volume_k_ambient: 0.5,
        volume_ambient_ref_dbfs: -50.0,
        volume_auto_min_db: -6.0,
        volume_auto_max_db: 6.0,
        volume_room_mic: 1,
        notice_unsent: Some("I could not reach the brain."),
        notice_unanswered: None,
        notice_unfinished: None,
        notice_untranscribed: None,
        notice_untranscribed_clip: Some("/srv/could-not-hear.wav"),
        turn_record_detail: Detail::Decisions,
        turn_record_budget_bytes: 1 << 20,
        turn_record_file_bytes: 1 << 16,
        turn_record_checkpoint_every_frames: 9_600_000,
        turn_record_checkpoint_budget_bytes: 1 << 29,
        alerts_repeat_after_ms: 900_000,
    }
}

#[test]
fn the_pipeline_s_start_states_every_figure() {
    let front = json!({
        "event": "turn_pipeline_started",
        "stream_key": 4, "clock_id": 9, "nominal_rate_hz": 16_000,
        "turn_tag": "0123abcd", "pod": "flex",
        "longest_block": 512, "least_retain_frames": 70_000,
        "front_end_queue_blocks": 100,
        "cancelled_stream_key": 5, "beams_stream_key": 6,
        "canceller_partitions": 16, "canceller_drift": 0.5,
        "array_mics": 4, "array_spacing_frames": 1.5,
        "beam_angles_deg": [30.0, 90.0], "retain_frames": 80_000,
        "reference_block_frames": 256, "reference_floor": 0.25,
    });
    let wake = json!({
        "words": [
            {
                "name": "hey_jarvis", "model": "heads/hey_jarvis_v0.1.onnx",
                "model_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "threshold": 0.5, "meaning": "address",
                "route": "assistant", "channel": null, "level_floor_db": null,
                "phrase": "hey jarvis",
            },
            {
                "name": "hey_mycroft", "model": "/srv/heads/hey_mycroft_v0.1.onnx",
                "model_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "threshold": 0.25, "meaning": "command",
                "route": null, "channel": "pod.lights_off", "level_floor_db": -55.0,
                "phrase": "hey mycroft",
            },
        ],
        "wake_gain_db": 20.0, "wake_mic": 0,
        "wake_saying_frames": 9_600, "wake_source": 3,
        "listen_gain_db": 30.0, "listen_wake_tail_frames": 4_800,
        "listen_command_wait_frames": 48_000, "listen_end_silence_frames": 19_968,
        "transcribe_url": "http://speech.test:8000/v1",
        "transcribe_model": "whisper",
        "transcribe_language": "en", "transcribe_wake_phrase": "prompt",
        "transcribe_hint_window_frames": 7_616,
    });
    let turn = json!({
        "gate_no_speech_max": 0.25, "gate_avg_logprob_min": -1.5,
        "room": "kitchen", "response_wait_ms": 8_000,
        "continuation_wait_s": 12, "quiet_frames": 8_000,
        "audible_wait_ms": 3_000, "interruption_wait_s": 30,
        "listen_wait_frames": 160_000,
        "own_playback": "mute", "own_playback_tail_frames": 6_400,
        "own_playback_speech": "off", "own_playback_speech_threshold": 0.75,
        "own_playback_speech_sustain_frames": 2_048,
        "routes": [
            {
                "name": "assistant", "utterances": "pod.utterances",
                "replies": "pod.replies", "wake": "pod.wake",
                "contract": null, "announcements": "pod.announcements",
            },
            {
                "name": "other", "utterances": "pod.other.utterances",
                "replies": "pod.other.replies", "wake": null,
                "contract": "pod.other.contract", "announcements": null,
            },
        ],
    });
    let services = json!({
        "bus_url": "ws://127.0.0.1:9/attach", "bus_token_file": "/run/token",
        "bus_ident": "flex-1", "bus_first_attach_ms": 5_000,
        "bus_ca_file": null,
        "speech_url": "http://other:8000", "speech_model": "kokoro",
        "speech_voice": "af_heart",
        "volume_db": -6.0, "volume_min_db": -30.0, "volume_max_db": 6.0,
        "volume_auto": false, "volume_auto_source": "raw_mic",
        "volume_k_ambient": 0.5, "volume_ambient_ref_dbfs": -50.0,
        "volume_auto_min_db": -6.0, "volume_auto_max_db": 6.0,
        "volume_room_mic": 1,
        "notice_unsent": "I could not reach the brain.",
        "notice_unanswered": null, "notice_unfinished": null,
        "notice_untranscribed": null,
        "notice_untranscribed_clip": "/srv/could-not-hear.wav",
        "turn_record_detail": "decisions",
        "turn_record_budget_bytes": 1_048_576,
        "turn_record_file_bytes": 65_536,
        "turn_record_checkpoint_every_frames": 9_600_000,
        "turn_record_checkpoint_budget_bytes": 536_870_912,
        "alerts_repeat_after_ms": 900_000,
    });
    assert_eq!(
        body(&written(|l| pipeline_started(l, &configured()))),
        with(with(with(front, wake), turn), services)
    );
}

fn header(earlier_epochs: u64, detail: Detail) -> Started {
    Started {
        record_id: "0123456789abcdef0123456789abcdef".to_owned(),
        stream_key: StreamKey(4),
        clock_id: ClockId(9),
        nominal_rate_hz: 16_000,
        epoch_id: EpochId(0xfeed_0000_0000_beef),
        epoch_first_seen_wall_us: 1_700_000_000_000_000,
        host_boot_id: "01234567-89ab-cdef-0123-456789abcdef".to_owned(),
        now_origin_mono_us: 12_345_678,
        turn_tag: "run7".to_owned(),
        earlier_epochs,
        detail,
    }
}

#[test]
fn the_header_states_every_field_and_reads_back_equal() {
    assert_eq!(
        body(&written(
            |l| started(l, &header(0, Detail::Decisions)).unwrap()
        )),
        json!({
            "event": "turn_record_started",
            "record_id": "0123456789abcdef0123456789abcdef",
            "stream_key": 4,
            "clock_id": 9,
            "nominal_rate_hz": 16000,
            "epoch_id": "feed00000000beef",
            "epoch_first_seen_wall_us": 1_700_000_000_000_000u64,
            "host_boot_id": "01234567-89ab-cdef-0123-456789abcdef",
            "now_clock": "CLOCK_MONOTONIC",
            "now_origin_mono_us": 12_345_678,
            "turn_tag": "run7",
            "earlier_epochs": 0,
            "detail": "decisions",
        })
    );
    for (earlier, detail) in [
        (0, Detail::Decisions),
        (1, Detail::Everything),
        (u64::MAX, Detail::Decisions),
    ] {
        let h = header(earlier, detail);
        let line = written(|l| started(l, &h).unwrap());
        assert_eq!(read(&line).unwrap(), Read::Started(h));
    }
}

fn delivery(body: Body) -> Event {
    Event::Delivery(Delivery {
        channel: "brenn:replies".to_owned(),
        body,
        message_id: "m-1".to_owned(),
        sender: "brain".to_owned(),
        published_unix_ms: -5,
        released_unix_ms: Some(i64::MAX),
        received_unix_ms: i64::MIN,
        seq: u64::MAX,
        dropped: 2,
    })
}

/// [`delivery`] of a message never parked for later.
fn unparked(body: Body) -> Event {
    let Event::Delivery(mut d) = delivery(body) else {
        unreachable!("delivery makes a delivery");
    };
    d.released_unix_ms = None;
    d.received_unix_ms = 1_700_000_000_250;
    Event::Delivery(d)
}

fn ends() -> Vec<End> {
    vec![
        End::Closed,
        End::CredentialRejected { status: 401 },
        End::Incompatible {
            detail: "v9".to_owned(),
        },
        End::Futile { attachments: 3 },
        End::Protocol {
            detail: "bad frame".to_owned(),
        },
        End::Fault {
            detail: "panic".to_owned(),
        },
    ]
}

fn call_failures() -> Vec<CallFailure> {
    let mut failures = vec![
        CallFailure::NotAttached,
        CallFailure::Refused(Refusal::RateLimited),
        CallFailure::Refused(Refusal::BodyTooLarge { len: 9, max: 8 }),
        CallFailure::Refused(Refusal::Failed),
        CallFailure::Refused(Refusal::TextOnlyChannel),
        CallFailure::Misuse {
            detail: "held".to_owned(),
        },
        CallFailure::Lost {
            detail: "reset".to_owned(),
        },
        CallFailure::TimedOut,
        CallFailure::Interrupted,
        CallFailure::Fault {
            detail: "odd".to_owned(),
        },
    ];
    failures.extend(ends().into_iter().map(CallFailure::Ended));
    failures
}

fn purposes() -> Vec<Purpose> {
    vec![
        Purpose::Utterance {
            route: "kitchen".to_owned(),
            turn: turn("run7-12"),
        },
        Purpose::Interruption {
            route: "kitchen".to_owned(),
        },
        Purpose::Wake {
            route: "kitchen".to_owned(),
        },
        Purpose::Contract {
            route: "kitchen".to_owned(),
        },
        Purpose::Restarted {
            route: "kitchen".to_owned(),
        },
        Purpose::Dropped {
            route: "kitchen".to_owned(),
        },
        Purpose::Missed {
            route: "kitchen".to_owned(),
        },
        Purpose::Command {
            word: "lights_off".to_owned(),
        },
    ]
}

/// Text that JSON escapes, and text it does not.
const AWKWARD: &str = "\"quoted\" \\ back\nnew\tline \u{0} é 日本 🎙";

/// Every kind of input, every variant inside each.
fn every_input() -> Vec<Input> {
    let heard = |text: &str, confidence| Input::Transcript {
        utterance: address(2, u64::MAX, 0, 16_000),
        heard: Ok(Transcript {
            text: text.to_owned(),
            confidence,
        }),
    };
    let edges = [
        (f32::MIN_POSITIVE, f32::MAX, -f32::MAX),
        (f32::from_bits(1), -f32::from_bits(1), 0.1),
        (-0.0, 1.0e-7, 3.402_823_4e38),
        (-1.234_567_9, f32::EPSILON, 16_777_217.0),
    ];
    let mut inputs: Vec<Input> = edges
        .into_iter()
        .map(|(a, b, c)| heard("", Some(Confidence::new(a, b, c, u32::MAX).unwrap())))
        .collect();
    inputs.push(heard(AWKWARD, None));
    inputs.push(heard("turn the lights on", None));
    for kind in [
        FailureKind::Unreachable,
        FailureKind::TimedOut,
        FailureKind::Refused,
        FailureKind::Unreadable,
    ] {
        inputs.push(Input::Transcript {
            utterance: address(0, 0, 7, 7),
            heard: Err(Failure {
                kind,
                detail: AWKWARD.to_owned(),
            }),
        });
    }
    for event in [
        delivery(Body::Text(AWKWARD.to_owned())),
        unparked(Body::Text(AWKWARD.to_owned())),
        delivery(Body::Other {
            content_type: Some("application/octet-stream".to_owned()),
            bytes: vec![0, 1, 254, 255],
        }),
        delivery(Body::Other {
            content_type: None,
            bytes: Vec::new(),
        }),
        Event::Resubscribed {
            channel: "c".to_owned(),
            replay_count: 4,
            gap: None,
        },
        Event::Resubscribed {
            channel: "c".to_owned(),
            replay_count: 0,
            gap: Some(Gap::EpochChanged),
        },
        Event::Resubscribed {
            channel: "c".to_owned(),
            replay_count: u32::MAX,
            gap: Some(Gap::BeyondRetained),
        },
        Event::SubscriptionDropped {
            channel: "c".to_owned(),
        },
        Event::Attached(Facts {
            session: "s".to_owned(),
            protocol: 2,
            max_body_bytes: 65_536,
            alert_granted: true,
        }),
        Event::Detached {
            detail: AWKWARD.to_owned(),
        },
    ] {
        inputs.push(Input::BusEvent(event));
    }
    inputs.extend(ends().into_iter().map(Input::BusEnded));
    let answers = [
        Ok(Subscribed::Open {
            replay_count: 1,
            gap: None,
        }),
        Ok(Subscribed::Open {
            replay_count: 2,
            gap: Some(Gap::EpochChanged),
        }),
        Ok(Subscribed::Open {
            replay_count: 3,
            gap: Some(Gap::BeyondRetained),
        }),
        Ok(Subscribed::Unavailable),
    ];
    for answer in answers
        .into_iter()
        .chain(call_failures().into_iter().map(Err))
    {
        inputs.push(Input::Subscribed {
            channel: "brenn:replies".to_owned(),
            answer,
        });
    }
    for purpose in purposes() {
        inputs.push(Input::Published {
            purpose: purpose.clone(),
            outcome: Ok(()),
        });
        for failure in call_failures() {
            inputs.push(Input::Published {
                purpose: purpose.clone(),
                outcome: Err(failure),
            });
        }
    }
    let started = Voice::Started {
        said: 3,
        length: Duration::from_micros(1_234_567),
    };
    for voice in [started, Voice::Played, Voice::Cut, Voice::Lost] {
        for owner in [
            Owner::Turn(turn("run7-1")),
            Owner::Announcement(announcements::Id::new(NonZeroU64::new(12).unwrap())),
        ] {
            inputs.push(Input::Voice { owner, voice });
        }
    }
    inputs.push(Input::Time);
    inputs
}

fn placements() -> [Placed; 4] {
    [
        Placed {
            at: None,
            now: Duration::ZERO,
        },
        Placed {
            at: Some(address(1, 0xab, 640, 640)),
            now: Duration::new(12, 345_678_901),
        },
        Placed {
            at: Some(address(u32::MAX, u64::MAX, u64::MAX, u64::MAX)),
            now: Duration::MAX,
        },
        Placed {
            at: Some(address(0, 0, 0, 0)),
            now: Duration::from_nanos(1),
        },
    ]
}

#[test]
fn every_input_reads_back_equal_to_what_was_written() {
    let inputs = every_input();
    for (n, input) in inputs.iter().enumerate() {
        let placed = placements()[n % 4];
        let line = written(|l| super::input(l, &placed, input));
        assert_eq!(
            read(&line).unwrap(),
            Read::Input(placed, input.clone()),
            "{line}"
        );
    }
    for placed in placements() {
        let line = written(|l| super::input(l, &placed, &Input::Time));
        assert_eq!(read(&line).unwrap(), Read::Input(placed, Input::Time));
    }
}

#[test]
fn a_confidence_reads_back_to_the_last_bit() {
    for input in every_input() {
        let Input::Transcript {
            heard:
                Ok(Transcript {
                    confidence: Some(written_confidence),
                    ..
                }),
            ..
        } = input
        else {
            continue;
        };
        let line = written(|l| super::input(l, &placements()[0], &input));
        let Ok(Read::Input(
            _,
            Input::Transcript {
                heard:
                    Ok(Transcript {
                        confidence: Some(read_confidence),
                        ..
                    }),
                ..
            },
        )) = read(&line)
        else {
            panic!("{line}");
        };
        let bits = |c: Confidence| {
            [
                c.avg_logprob().to_bits(),
                c.no_speech_prob().to_bits(),
                c.compression_ratio().to_bits(),
            ]
        };
        assert_eq!(bits(read_confidence), bits(written_confidence), "{line}");
    }
}

#[test]
fn an_input_line_states_its_place_and_its_input() {
    let placed = Placed {
        at: Some(address(1, 0xab, 640, 640)),
        now: Duration::new(2, 5),
    };
    let input = Input::Voice {
        owner: Owner::Turn(turn("run7-1")),
        voice: Voice::Played,
    };
    assert_eq!(
        body(&written(|l| super::input(l, &placed, &input))),
        json!({
            "event": "turn_input",
            "stream_key": 1,
            "epoch_id": "00000000000000ab",
            "at_frame": 640,
            "now_ns": 2_000_000_005u64,
            "input": {"kind": "voice", "turn": "run7-1", "voice": "played"},
        })
    );
    let input = Input::Voice {
        owner: Owner::Announcement(announcements::Id::new(NonZeroU64::new(4).unwrap())),
        voice: Voice::Lost,
    };
    assert_eq!(
        body(&written(|l| super::input(l, &placed, &input)))["input"],
        json!({"kind": "voice", "announcement": 4, "voice": "lost"})
    );
    let before = Placed {
        at: None,
        now: Duration::ZERO,
    };
    assert_eq!(
        body(&written(|l| super::input(l, &before, &Input::Time))),
        json!({
            "event": "turn_input",
            "stream_key": null,
            "epoch_id": null,
            "at_frame": null,
            "now_ns": 0,
            "input": {"kind": "time"},
        })
    );
}

#[test]
fn another_events_line_reads_as_its_name_alone() {
    let line = r#"{"ts_ms":1,"event":"front_end_discontinuity","stream_key":1,"cause":"gap"}"#;
    assert_eq!(
        read(line).unwrap(),
        Read::Message("front_end_discontinuity".to_owned())
    );
    let unplaced = written(|l| unplaced(l, &Owner::Turn(turn("t-1"))));
    assert_eq!(
        read(&unplaced).unwrap(),
        Read::Message("turn_unplaced".to_owned())
    );
}

/// A `turn_input` line with `edit` made to its JSON.
fn edited_input(edit: impl FnOnce(&mut serde_json::Map<String, Value>)) -> String {
    let placed = placements()[1];
    let line = written(|l| {
        super::input(
            l,
            &placed,
            &Input::Subscribed {
                channel: "c".to_owned(),
                answer: Ok(Subscribed::Open {
                    replay_count: 1,
                    gap: None,
                }),
            },
        )
    });
    let mut value: Value = serde_json::from_str(&line).unwrap();
    edit(value.as_object_mut().unwrap());
    value.to_string()
}

#[test]
fn a_delivery_without_either_reading_of_its_age_is_refused() {
    let placed = placements()[1];
    let line = written(|l| {
        super::input(
            l,
            &placed,
            &Input::BusEvent(unparked(Body::Text("hi".to_owned()))),
        )
    });
    let value: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(value["input"]["event"]["released_unix_ms"], Value::Null);
    assert_eq!(
        value["input"]["event"]["received_unix_ms"],
        json!(1_700_000_000_250i64)
    );
    for key in ["released_unix_ms", "received_unix_ms"] {
        let mut edited = value.clone();
        edited["input"]["event"]
            .as_object_mut()
            .unwrap()
            .remove(key);
        let edited = edited.to_string();
        assert!(
            matches!(read(&edited), Err(ReadError::Fields { event, .. }) if event == INPUT_EVENT),
            "{key}: {:?}",
            read(&edited)
        );
    }
}

#[test]
fn a_line_that_is_not_an_event_line_is_refused() {
    for line in [
        "",
        "not json",
        "[1,2]",
        r#"{"event":"turn_input"}"#,
        r#"{"ts_ms":1}"#,
    ] {
        assert!(
            matches!(read(line), Err(ReadError::NotEvent(_))),
            "{line:?}: {:?}",
            read(line)
        );
    }
}

#[test]
fn an_input_with_a_field_missing_or_unknown_is_refused() {
    let fields = |line: &str| matches!(read(line), Err(ReadError::Fields { event, .. }) if event == INPUT_EVENT);
    for key in ["now_ns", "stream_key", "epoch_id", "at_frame", "input"] {
        let line = edited_input(|m| {
            m.remove(key);
        });
        assert!(fields(&line), "{key}: {:?}", read(&line));
    }
    let line = edited_input(|m| {
        m["input"].as_object_mut().unwrap().remove("answer");
    });
    assert!(fields(&line), "{:?}", read(&line));
    let line = edited_input(|m| {
        m["input"]["answer"].as_object_mut().unwrap().remove("gap");
    });
    assert!(fields(&line), "a required null: {:?}", read(&line));
    let line = edited_input(|m| {
        m.insert("extra".to_owned(), json!(1));
    });
    assert!(fields(&line), "{:?}", read(&line));
    let line = edited_input(|m| {
        m["input"]
            .as_object_mut()
            .unwrap()
            .insert("extra".to_owned(), json!(1));
    });
    assert!(fields(&line), "{:?}", read(&line));
}

#[test]
fn an_unknown_kind_is_refused() {
    let line = edited_input(|m| {
        m["input"]["kind"] = json!("grant");
    });
    assert!(
        matches!(read(&line), Err(ReadError::Fields { .. })),
        "{:?}",
        read(&line)
    );
}

#[test]
fn an_input_whose_fields_hold_no_value_is_refused() {
    let invalid = |line: &str| matches!(read(line), Err(ReadError::Invalid { event, .. }) if event == INPUT_EVENT);
    let line = edited_input(|m| {
        m["at_frame"] = Value::Null;
    });
    assert!(invalid(&line), "a place partly null: {:?}", read(&line));
    let line = edited_input(|m| {
        m["epoch_id"] = json!("00000000000000AB");
    });
    assert!(invalid(&line), "an upper-case epoch: {:?}", read(&line));
    let line = edited_input(|m| {
        m["epoch_id"] = json!("ab");
    });
    assert!(invalid(&line), "a short epoch: {:?}", read(&line));
    let longest = Duration::MAX.as_nanos();
    let line = edited_input(|_| {}).replace(
        "\"now_ns\":12345678901",
        &format!("\"now_ns\":{}", longest + 1),
    );
    assert!(invalid(&line), "a reading too long: {:?}", read(&line));
    let line = line.replace(&(longest + 1).to_string(), &longest.to_string());
    assert!(
        matches!(
            read(&line),
            Ok(Read::Input(
                Placed {
                    now: Duration::MAX,
                    ..
                },
                _
            ))
        ),
        "the longest reading: {:?}",
        read(&line)
    );
    let line = edited_input(|m| {
        m["input"] = json!({"kind": "voice", "turn": "", "voice": "played"});
    });
    assert!(invalid(&line), "an empty token: {:?}", read(&line));
    for (input, why) in [
        (json!({"kind": "voice", "voice": "played"}), "neither owner"),
        (
            json!({"kind": "voice", "turn": "run7-1", "announcement": 2, "voice": "played"}),
            "both owners",
        ),
        (
            json!({"kind": "voice", "announcement": 0, "voice": "played"}),
            "announcement 0",
        ),
    ] {
        let line = edited_input(|m| {
            m["input"] = input;
        });
        assert!(invalid(&line), "{why}: {:?}", read(&line));
    }
    let line = edited_input(|m| {
        m["input"] = json!({
            "kind": "transcript", "stream_key": 1, "epoch_id": "00000000000000ab",
            "start_frame": 9, "end_frame": 8,
            "heard": {"result": "heard", "text": "", "confidence": null},
        });
    });
    assert!(invalid(&line), "a span backwards: {:?}", read(&line));
    let line = edited_input(|m| {
        m["input"] = json!({
            "kind": "transcript", "stream_key": 1, "epoch_id": "00000000000000ab",
            "start_frame": 8, "end_frame": 9,
            "heard": {"result": "heard", "text": "", "confidence": {
                "avg_logprob": -1.0, "no_speech_prob": 0.1, "compression_ratio": 1.0,
                "segments": 0,
            }},
        });
    });
    assert!(
        invalid(&line),
        "a confidence of no segments: {:?}",
        read(&line)
    );
}

#[test]
fn a_header_whose_fields_hold_no_value_is_refused() {
    let line = written(|l| started(l, &header(0, Detail::Everything)).unwrap());
    let edited = |key: &str, value: Value| {
        let mut v: Value = serde_json::from_str(&line).unwrap();
        v[key] = value;
        v.to_string()
    };
    for (key, value) in [
        ("record_id", json!("0123")),
        ("record_id", json!("0123456789ABCDEF0123456789ABCDEF")),
        ("host_boot_id", json!("0123456789abcdef0123456789abcdef")),
        ("now_clock", json!("CLOCK_REALTIME")),
        ("turn_tag", json!("no spaces")),
        ("turn_tag", json!("ninebytes")),
        ("epoch_id", json!("xyz")),
    ] {
        let bad = edited(key, value);
        assert!(
            matches!(read(&bad), Err(ReadError::Invalid { event, .. }) if event == STARTED_EVENT),
            "{key}: {:?}",
            read(&bad)
        );
    }
    let bad = edited("detail", json!("most"));
    assert!(
        matches!(read(&bad), Err(ReadError::Fields { .. })),
        "{:?}",
        read(&bad)
    );
    let mut v: Value = serde_json::from_str(&line).unwrap();
    v.as_object_mut().unwrap().remove("earlier_epochs");
    assert!(
        matches!(read(&v.to_string()), Err(ReadError::Fields { .. })),
        "{:?}",
        read(&v.to_string())
    );
}

#[test]
fn a_header_read_would_refuse_is_refused_at_writing_and_nothing_is_written() {
    let good = header(0, Detail::Everything);
    let bad = [
        ("record_id", "0123".to_owned()),
        ("record_id", good.record_id.to_uppercase()),
        ("host_boot_id", good.host_boot_id.to_uppercase()),
        ("turn_tag", "no spaces".to_owned()),
        ("turn_tag", "ninebytes".to_owned()),
    ];
    for (field, value) in bad {
        let mut h = good.clone();
        match field {
            "record_id" => h.record_id = value,
            "host_boot_id" => h.host_boot_id = value,
            _ => h.turn_tag = value,
        }
        let mut lines = Lines::new("test", Vec::new());
        let refused = started(&mut lines, &h);
        assert!(
            matches!(&refused, Err(InvalidStarted(why)) if why.starts_with(field)),
            "{field}: {refused:?}"
        );
        assert!(lines.failure().is_none());
        assert!(lines.into_inner().is_empty(), "{field}");
    }
}

fn a_checkpoint(earlier_epochs: u64, detail: Detail) -> Checkpoint {
    Checkpoint {
        started: header(earlier_epochs, detail),
        seq: 3,
        file: "0000000001-0123456789abcdef0123456789abcdef-0000000003.turn.state".to_owned(),
        at_frame: 9_600_000,
        discontinuities: 2,
        state_bytes: 67_200_000,
    }
}

#[test]
fn a_checkpoint_states_its_header_flat_and_its_place_and_reads_back_equal() {
    let c = a_checkpoint(0, Detail::Decisions);
    assert_eq!(
        body(&written(|l| checkpoint(l, &c).unwrap())),
        json!({
            "event": "turn_checkpoint",
            "record_id": "0123456789abcdef0123456789abcdef",
            "stream_key": 4,
            "clock_id": 9,
            "nominal_rate_hz": 16000,
            "epoch_id": "feed00000000beef",
            "epoch_first_seen_wall_us": 1_700_000_000_000_000u64,
            "host_boot_id": "01234567-89ab-cdef-0123-456789abcdef",
            "now_clock": "CLOCK_MONOTONIC",
            "now_origin_mono_us": 12_345_678,
            "turn_tag": "run7",
            "earlier_epochs": 0,
            "detail": "decisions",
            "seq": 3,
            "file": c.file,
            "at_frame": 9_600_000,
            "discontinuities": 2,
            "state_bytes": 67_200_000,
        })
    );
    for (earlier, detail) in [(0, Detail::Decisions), (1, Detail::Everything)] {
        let c = a_checkpoint(earlier, detail);
        let line = written(|l| checkpoint(l, &c).unwrap());
        assert_eq!(read(&line).unwrap(), Read::Checkpoint(c));
    }
}

#[test]
fn a_checkpoint_whose_header_or_fields_hold_no_value_is_refused() {
    let line = written(|l| checkpoint(l, &a_checkpoint(0, Detail::Everything)).unwrap());
    let edited = |key: &str, value: Option<Value>| {
        let mut v: Value = serde_json::from_str(&line).unwrap();
        match value {
            Some(value) => v[key] = value,
            None => {
                v.as_object_mut().unwrap().remove(key);
            }
        }
        v.to_string()
    };
    for (key, value) in [
        ("record_id", json!("0123")),
        ("host_boot_id", json!("0123456789abcdef0123456789abcdef")),
        ("now_clock", json!("CLOCK_REALTIME")),
        ("turn_tag", json!("no spaces")),
        ("epoch_id", json!("xyz")),
    ] {
        let bad = edited(key, Some(value));
        assert!(
            matches!(read(&bad), Err(ReadError::Invalid { event, .. }) if event == CHECKPOINT_EVENT),
            "{key}: {:?}",
            read(&bad)
        );
    }
    for bad in [
        edited("at_frame", Some(json!(-1))),
        edited("seq", None),
        edited("state_bytes", None),
        edited("more", Some(json!(1))),
    ] {
        assert!(
            matches!(read(&bad), Err(ReadError::Fields { event, .. }) if event == CHECKPOINT_EVENT),
            "{bad}: {:?}",
            read(&bad)
        );
    }
}

#[test]
fn a_checkpoint_whose_header_read_would_refuse_is_refused_and_nothing_is_written() {
    let mut c = a_checkpoint(0, Detail::Everything);
    c.started.turn_tag = "no spaces".to_owned();
    let mut lines = Lines::new("test", Vec::new());
    let refused = checkpoint(&mut lines, &c);
    assert!(
        matches!(&refused, Err(InvalidStarted(why)) if why.starts_with("turn_tag")),
        "{refused:?}"
    );
    assert!(lines.into_inner().is_empty());
}

#[test]
fn a_checkpoint_file_written_pruned_or_failed_states_its_name() {
    let file = "0000000001-0123456789abcdef0123456789abcdef-0000000000.turn.state";
    assert_eq!(
        body(&written(|l| checkpoint_written(l, file, 67_200_000))),
        json!({"event": "turn_checkpoint_written", "file": file, "bytes": 67_200_000})
    );
    assert_eq!(
        body(&written(|l| checkpoint_pruned(l, file, 67_200_000))),
        json!({"event": "turn_checkpoint_pruned", "file": file, "bytes": 67_200_000})
    );
    assert_eq!(
        body(&written(|l| checkpoint_failed(l, file, "no space left"))),
        json!({"event": "turn_checkpoint_failed", "file": file, "detail": "no space left"})
    );
}

fn ledger_line(said: turn_ledger::Said) -> Value {
    let line = written(|l| ledger(l, &said));
    assert!(
        matches!(read(&line), Ok(Read::Message(ref e)) if line.contains(&format!("\"event\":\"{e}\""))),
        "a ledger line reads as a message: {line}"
    );
    body(&line)
}

/// A reply with a mark of each kind, and its fields as a line states them.
fn reply() -> (Reply, Value) {
    (
        brain_codec::read_reply(
            "<reply to=\"t-7\"/>Fine. <pose name=\"nod\" speed=\"1.5\"/>\"Thanks\"\n<volume db=\"-3\"/><whatever/>!<listen/><continued/>",
        ),
        json!({
            "speech": "Fine. \"Thanks\"\n!",
            "answers": "t-7",
            "marks": [
                {"at": 0, "mark": "reply", "to": "t-7"},
                {"at": 6, "mark": "cue", "kind": "pose", "name": "nod", "speed": 1.5},
                {
                    "at": 15,
                    "mark": "volume",
                    "db": -3.0,
                    "hold_db": null,
                    "auto": null,
                    "k_ambient": null,
                    "ambient_ref_dbfs": null,
                    "auto_min_db": null,
                    "auto_max_db": null,
                },
                {"at": 15, "mark": "unknown", "raw": "<whatever/>"},
                {"at": 16, "mark": "listen"},
                {"at": 16, "mark": "continued"},
            ],
        }),
    )
}

#[test]
fn the_ledgers_nudge_and_command_state_every_field() {
    use turn_ledger::Said;
    assert_eq!(
        ledger_line(Said::Nudge {
            route: "kitchen".to_owned()
        }),
        json!({"event": "turn_nudge", "route": "kitchen"})
    );
    assert_eq!(
        ledger_line(Said::Command {
            body: brain_codec::Command {
                pod: "pod".to_owned(),
                room: "kitchen".to_owned(),
                word: "lights_off".to_owned(),
            }
        }),
        json!({
            "event": "turn_command",
            "word": "lights_off",
            "body": {"type": "command", "pod": "pod", "room": "kitchen", "word": "lights_off"},
        })
    );
}

#[test]
fn what_the_transcript_requests_say_states_the_utterance_or_its_address() {
    use transcript_requests::Said;
    let granted = utterance(grant(), utterance_capture::End::Speech);
    for (said, event) in [
        (Said::Ask(granted), "transcript_ask"),
        (Said::InHand(granted), "transcript_in_hand"),
        (Said::Ready(granted), "transcript_ready"),
    ] {
        assert_eq!(
            body(&written(|l| requests(l, &said))),
            with(granted_utterance_fields(), json!({"event": event}))
        );
    }
    let at = json!({
        "stream_key": 2,
        "epoch_id": "00000000000000ab",
        "start_frame": 1600,
        "end_frame": 32000,
    });
    for (said, event) in [
        (Said::Forgo(granted.address), "transcript_forgone"),
        (Said::Unanswered(granted.address), "transcript_unanswered"),
        (Said::Stale(granted.address), "transcript_stale"),
        (Said::Dropped(granted.address), "transcript_dropped"),
    ] {
        assert_eq!(
            body(&written(|l| requests(l, &said))),
            with(at.clone(), json!({"event": event}))
        );
    }
    assert_eq!(
        body(&written(|l| forgo_asked(l, &granted.address))),
        with(at, json!({"event": "transcribe_forgo_asked"}))
    );
}

#[test]
fn a_dispatch_states_its_route_and_the_body_it_publishes() {
    let body_published =
        brain_codec::Utterance::new(turn("run7-1"), "pod", "den", " what's \"up\"\n")
            .unwrap()
            .with_speaker("ann");
    assert_eq!(
        ledger_line(turn_ledger::Said::Dispatch {
            route: "kitchen".to_owned(),
            body: body_published.clone(),
        }),
        json!({
            "event": "turn_dispatch",
            "route": "kitchen",
            "body": serde_json::from_str::<Value>(&body_published.render()).unwrap(),
        })
    );
    assert_eq!(
        serde_json::from_str::<Value>(&body_published.render()).unwrap(),
        json!({
            "type": "utterance",
            "utterance": "run7-1",
            "pod": "pod",
            "room": "den",
            "speaker": "ann",
            "text": " what's \"up\"\n",
        })
    );
}

#[test]
fn a_say_states_its_text_or_notice() {
    use turn_ledger::{Notice, Said, What};
    assert_eq!(
        ledger_line(Said::Say {
            turn: turn("run7-1"),
            said: 1,
            what: What::Text(" hi \"you\"\n".to_owned()),
            interruptible: true,
            db: Some(-12.5),
            level: None,
        }),
        json!({
            "event": "turn_say",
            "turn": "run7-1",
            "said": 1,
            "what": "text",
            "text": " hi \"you\"\n",
            "interruptible": true,
            "db": -12.5,
        })
    );
    for (notice, name) in [
        (Notice::Untranscribed, "untranscribed"),
        (Notice::Unsent, "unsent"),
        (Notice::Unanswered, "unanswered"),
        (Notice::Unfinished, "unfinished"),
    ] {
        assert_eq!(
            ledger_line(Said::Say {
                turn: turn("run7-2"),
                said: 2,
                what: What::Notice(notice),
                interruptible: false,
                db: None,
                level: None,
            }),
            json!({
                "event": "turn_say",
                "turn": "run7-2",
                "said": 2,
                "what": "notice",
                "notice": name,
                "interruptible": false,
                "db": null,
            })
        );
    }
}

fn volume_state() -> VolumeState {
    VolumeState {
        held_db: -9.0,
        auto: true,
        level_source: LevelAdmission::Any,
        k_ambient: 0.25,
        ambient_ref_dbfs: -55.0,
        auto_min_db: -3.0,
        auto_max_db: 4.0,
        min_db: -30.0,
        max_db: 6.0,
    }
}

#[test]
fn a_mark_set_or_refused_states_what_was_asked_and_the_state_or_why() {
    let asked = VolumeMark {
        db: Some(-2.0),
        hold_db: Some(-9.0),
        auto: Some(true),
        k_ambient: None,
        ambient_ref_dbfs: None,
        auto_min_db: Some(-3.0),
        auto_max_db: None,
    };
    let asked_fields = json!({
        "db": -2.0, "hold_db": -9.0, "auto": true, "k_ambient": null,
        "ambient_ref_dbfs": null, "auto_min_db": -3.0, "auto_max_db": null,
    });
    assert_eq!(
        body(&written(|l| volume(
            l,
            &reply_volume::Said::Set {
                asked,
                state: volume_state(),
            }
        ))),
        json!({
            "event": "turn_volume_set",
            "asked": asked_fields,
            "state": {
                "held_db": -9.0, "auto": true, "level_source": "any",
                "k_ambient": 0.25, "ambient_ref_dbfs": -55.0,
                "auto_min_db": -3.0, "auto_max_db": 4.0,
                "min_db": -30.0, "max_db": 6.0,
            },
        })
    );
    for (why, name) in [
        (reply_volume::Refusal::NonFinite, "non_finite"),
        (reply_volume::Refusal::MinAboveMax, "min_above_max"),
    ] {
        assert_eq!(
            body(&written(|l| volume(
                l,
                &reply_volume::Said::Refused { asked, why }
            ))),
            json!({
                "event": "turn_volume_refused",
                "asked": asked_fields,
                "why": name,
            })
        );
    }
    assert_eq!(
        body(&written(|l| volume(
            l,
            &reply_volume::Said::Stale {
                asked,
                stamp_unix_ms: 1_765_150_865_123,
            }
        ))),
        json!({
            "event": "turn_volume_stale",
            "asked": asked_fields,
            "stamp_unix_ms": 1_765_150_865_123_i64,
        })
    );
}

/// A volume state of the given bounds and standing volume, the automatic
/// adjustment off unless `auto`, admitting any level.
fn volume_config(held_db: f32, auto: bool) -> reply_volume::Config {
    reply_volume::Config {
        bounds: reply_volume::Bounds {
            min_db: -30.0,
            max_db: 6.0,
        },
        held_db,
        auto: reply_volume::AutoPolicy {
            enabled: auto,
            level_source: LevelAdmission::Any,
            k_ambient: 0.5,
            ambient_ref_dbfs: -50.0,
            min_db: -6.0,
            max_db: 6.0,
        },
    }
}

#[test]
fn a_level_is_written_under_its_utterances_address_with_and_without_an_ambient() {
    let utterance = Address {
        stream: StreamKey(9),
        epoch: EpochId(5),
        span: Span::new(32_000, 48_000).unwrap(),
    };
    let heard = brain_codec::Level {
        speech_dbfs: Some(-31.5),
        ambient: Some(brain_codec::Ambient {
            dbfs: -62.25,
            blocks: 100,
            age_ms: 300,
            carried: false,
        }),
        source: brain_codec::LevelSource::RawMic,
        room: brain_codec::RoomSurvey {
            held: 120,
            playing: 12,
            addressed: 5,
            dead: 3,
        },
    };
    let written_level = body(&written(|l| level(l, &utterance, &heard)));
    assert_eq!(
        written_level,
        json!({
            "event": "turn_level",
            "stream_key": 9, "epoch_id": "0000000000000005",
            "start_frame": 32_000, "end_frame": 48_000,
            "speech_dbfs": -31.5,
            "ambient": {"dbfs": -62.25, "blocks": 100, "age_ms": 300, "carried": false},
            "source": "raw_mic",
            "held": 120, "playing": 12, "addressed": 5, "dead": 3,
        })
    );
    let unheard = brain_codec::Level {
        speech_dbfs: None,
        ambient: None,
        room: brain_codec::RoomSurvey {
            held: 4,
            playing: 0,
            addressed: 0,
            dead: 4,
        },
        ..heard
    };
    assert_eq!(
        body(&written(|l| level(l, &utterance, &unheard))),
        json!({
            "event": "turn_level",
            "stream_key": 9, "epoch_id": "0000000000000005",
            "start_frame": 32_000, "end_frame": 48_000,
            "speech_dbfs": null,
            "ambient": null,
            "source": "raw_mic",
            "held": 4, "playing": 0, "addressed": 0, "dead": 4,
        })
    );
}

#[test]
fn an_announcement_s_level_is_written_by_its_number_with_no_speech_level() {
    let number = announcements::Id::new(NonZeroU64::new(7).unwrap());
    let heard = brain_codec::Level {
        speech_dbfs: None,
        ambient: Some(brain_codec::Ambient {
            dbfs: -48.5,
            blocks: 64,
            age_ms: 1_200,
            carried: false,
        }),
        source: brain_codec::LevelSource::RawMic,
        room: brain_codec::RoomSurvey {
            held: 90,
            playing: 20,
            addressed: 6,
            dead: 0,
        },
    };
    assert_eq!(
        body(&written(|l| announcement_level(l, number, &heard))),
        json!({
            "event": "announcement_level",
            "announcement": 7,
            "ambient": {"dbfs": -48.5, "blocks": 64, "age_ms": 1_200, "carried": false},
            "source": "raw_mic",
            "held": 90, "playing": 20, "addressed": 6, "dead": 0,
        })
    );
    let unheard = brain_codec::Level {
        ambient: None,
        room: brain_codec::RoomSurvey {
            held: 3,
            playing: 0,
            addressed: 0,
            dead: 3,
        },
        ..heard
    };
    assert_eq!(
        body(&written(|l| announcement_level(l, number, &unheard))),
        json!({
            "event": "announcement_level",
            "announcement": 7,
            "ambient": null,
            "source": "raw_mic",
            "held": 3, "playing": 0, "addressed": 0, "dead": 3,
        })
    );
}

#[test]
fn a_gain_states_how_it_was_resolved() {
    let off = reply_volume::Volume::new(volume_config(-4.0, false)).unwrap();
    assert_eq!(
        body(&written(|l| gain(
            l,
            &Owner::Turn(turn("run7-1")),
            1,
            &off.resolve(None, None)
        ))),
        json!({
            "event": "turn_gain",
            "turn": "run7-1", "said": 1,
            "held_db": -4.0, "auto_db": 0.0, "auto": "off",
            "ambient_weight": null, "override_db": null, "applied_db": -4.0,
        })
    );
    assert_eq!(
        body(&written(|l| gain(
            l,
            &Owner::Turn(turn("run7-1")),
            1,
            &off.resolve(Some(-40.0), None)
        ))),
        json!({
            "event": "turn_gain",
            "turn": "run7-1", "said": 1,
            "held_db": -4.0, "auto_db": 0.0, "auto": "overridden",
            "ambient_weight": null, "override_db": -40.0, "applied_db": -30.0,
        })
    );
    let on = reply_volume::Volume::new(volume_config(-4.0, true)).unwrap();
    let level = |age_ms, source| brain_codec::Level {
        speech_dbfs: None,
        ambient: Some(brain_codec::Ambient {
            dbfs: -46.0,
            blocks: 10,
            age_ms,
            carried: false,
        }),
        source,
        room: brain_codec::RoomSurvey::default(),
    };
    let raw = brain_codec::LevelSource::RawMic;
    for (resolution, auto, auto_db, weight, applied) in [
        (on.resolve(None, None), "no_level", 0.0, None, -4.0),
        (
            on.resolve(None, Some(&level(1_000, raw))),
            "applied",
            2.0,
            Some(1.0),
            -2.0,
        ),
        (
            on.resolve(None, Some(&level(400_000, raw))),
            "stale",
            0.0,
            Some(0.0),
            -4.0,
        ),
    ] {
        assert_eq!(
            body(&written(|l| gain(
                l,
                &Owner::Turn(turn("run7-2")),
                2,
                &resolution
            ))),
            json!({
                "event": "turn_gain",
                "turn": "run7-2", "said": 2,
                "held_db": -4.0, "auto_db": auto_db, "auto": auto,
                "ambient_weight": weight, "override_db": null, "applied_db": applied,
            })
        );
    }
    let raw_only = reply_volume::Volume::new(reply_volume::Config {
        auto: reply_volume::AutoPolicy {
            level_source: LevelAdmission::RawMic,
            ..volume_config(-4.0, true).auto
        },
        ..volume_config(-4.0, true)
    })
    .unwrap();
    let rejected = raw_only.resolve(None, Some(&level(1_000, brain_codec::LevelSource::Beam)));
    assert_eq!(
        body(&written(|l| gain(
            l,
            &Owner::Turn(turn("run7-2")),
            2,
            &rejected
        )))["auto"],
        json!("source_rejected")
    );
    // An announcement's gain names the announcement, and no turn.
    let announced = body(&written(|l| {
        gain(
            l,
            &Owner::Announcement(announcements::Id::new(NonZeroU64::new(5).unwrap())),
            1,
            &off.resolve(None, None),
        )
    }));
    assert_eq!(
        announced,
        json!({
            "event": "turn_gain",
            "announcement": 5, "said": 1,
            "held_db": -4.0, "auto_db": 0.0, "auto": "off",
            "ambient_weight": null, "override_db": null, "applied_db": -4.0,
        })
    );
}

#[test]
fn a_listen_states_its_stream_channel_direction_route_and_after() {
    let listen = |after| turn_ledger::Said::Listen {
        turn: turn("run7-1"),
        stream: StreamKey(2),
        channel: 4,
        direction: Direction::FixedBeam { angle: -1.25 },
        route: "kitchen".to_owned(),
        after,
    };
    let fields = |after| {
        json!({
            "event": "turn_listen",
            "turn": "run7-1",
            "stream_key": 2,
            "channel": 4,
            "direction": {"kind": "fixed_beam", "angle_rad": -1.25},
            "route": "kitchen",
            "after": after,
        })
    };
    assert_eq!(
        ledger_line(listen(Some(address(5, 0x1f, 300, 900)))),
        fields(json!({
            "stream_key": 5,
            "epoch_id": "000000000000001f",
            "start_frame": 300,
            "end_frame": 900,
        }))
    );
    assert_eq!(ledger_line(listen(None)), fields(Value::Null));
}

#[test]
fn a_turn_started_states_its_route_the_utterance_and_its_provenance() {
    for (provenance, name) in [
        (Provenance::Wake, "wake"),
        (Provenance::Listen, "listen"),
        (Provenance::Barge, "barge"),
    ] {
        assert_eq!(
            ledger_line(turn_ledger::Said::Started {
                turn: turn("run7-3"),
                route: "den".to_owned(),
                utterance: utterance(grant(), utterance_capture::End::Speech),
                provenance,
            }),
            with(
                granted_utterance_fields(),
                json!({
                    "event": "turn_started",
                    "turn": "run7-3",
                    "turn_route": "den",
                    "provenance": name,
                }),
            )
        );
    }
}

#[test]
fn a_segment_states_the_reply_whole() {
    let (reply, fields) = reply();
    for assumed in [false, true] {
        assert_eq!(
            ledger_line(turn_ledger::Said::Segment {
                turn: turn("run7-1"),
                index: 3,
                assumed,
                reply: reply.clone(),
            }),
            with(
                json!({
                    "event": "turn_segment",
                    "turn": "run7-1",
                    "index": 3,
                    "assumed": assumed,
                }),
                fields.clone(),
            )
        );
    }
    let unnamed = ledger_line(turn_ledger::Said::Segment {
        turn: turn("run7-1"),
        index: 1,
        assumed: true,
        reply: brain_codec::read_reply("hm"),
    });
    assert_eq!(unnamed["answers"], Value::Null);
    assert_eq!(unnamed["marks"], json!([]));
}

#[test]
fn an_answer_states_how_the_brains_part_ended() {
    use turn_ledger::Answer;
    for (answer, fields) in [
        (
            Answer::Final { listen: true },
            json!({"answer": "final", "listen": true}),
        ),
        (
            Answer::Final { listen: false },
            json!({"answer": "final", "listen": false}),
        ),
        (Answer::Capped, json!({"answer": "capped"})),
        (Answer::Untranscribed, json!({"answer": "untranscribed"})),
        (Answer::Unsent, json!({"answer": "unsent"})),
        (Answer::Interrupted, json!({"answer": "interrupted"})),
        (
            Answer::Unanswered {
                waited: Duration::from_millis(1500),
            },
            json!({"answer": "unanswered", "waited_ns": 1_500_000_000u64}),
        ),
        (
            Answer::Unfinished {
                waited: Duration::new(7, 1),
            },
            json!({"answer": "unfinished", "waited_ns": 7_000_000_001u64}),
        ),
    ] {
        assert_eq!(
            ledger_line(turn_ledger::Said::Answered {
                turn: turn("run7-1"),
                answer,
            }),
            with(json!({"event": "turn_answered", "turn": "run7-1"}), fields)
        );
    }
    // The longest wait is past what a JSON value holds as an integer, so its
    // digits are read off the line.
    let longest = Duration::MAX;
    let line = written(|l| {
        ledger(
            l,
            &turn_ledger::Said::Answered {
                turn: turn("run7-1"),
                answer: Answer::Unanswered { waited: longest },
            },
        )
    });
    assert!(
        line.contains(&format!("\"waited_ns\":{}", longest.as_nanos())),
        "{line}"
    );
}

#[test]
fn an_interruption_and_its_marks_state_every_field() {
    use turn_ledger::Said;
    let t = || turn("run7-1");
    for (said, event) in [
        (Said::Cut { turn: t() }, "turn_cut"),
        (Said::Interrupted { turn: t() }, "turn_interrupted"),
        (Said::ReplyOver { turn: t() }, "turn_reply_over"),
    ] {
        assert_eq!(ledger_line(said), json!({"event": event, "turn": "run7-1"}));
    }
    let body = brain_codec::Interruption {
        pod: "kitchen-pod".to_owned(),
        room: "kitchen".to_owned(),
        interrupted: brain_codec::Interrupted {
            turn: t(),
            heard_ms: 1_200,
            total_ms: 3_000,
            heard_text: Some("It is".to_owned()),
        },
    };
    assert_eq!(
        ledger_line(Said::Interruption {
            route: "assistant".to_owned(),
            body,
        }),
        json!({
            "event": "turn_interruption",
            "route": "assistant",
            "body": {
                "type": "interruption",
                "pod": "kitchen-pod",
                "room": "kitchen",
                "interrupted": {
                    "utterance": "run7-1",
                    "heard_ms": 1_200,
                    "total_ms": 3_000,
                    "heard_text": "It is",
                },
            },
        })
    );
}

#[test]
fn barge_s_cut_and_sparing_and_the_cut_asked_state_every_field() {
    let grant = wake_arbiter::Sourced {
        source: wake_arbiter::SourceId(5),
        request: Addressed {
            address: address(9, 0x1f, 6_400, 12_800),
            body: wake_policy::WakeRequest {
                claim: wake_claim::WakeClaim {
                    word: "hey_jarvis",
                    channel: 1,
                    score: 0.9,
                    level: 1e-4,
                    direction: Direction::FixedBeam { angle: 0.5 },
                    wake_end: 12_800,
                },
                meaning: wake_policy::Meaning::Address { route: "assistant" },
                claims: 3,
            },
        },
    };
    let by = barge::By::Wake(grant);
    let line = |said| {
        body(&written(|l| {
            barge(
                l,
                &Addressed {
                    address: grant.request.address,
                    body: said,
                },
            )
        }))
    };
    let fields = json!({
        "turn": "run7-1",
        "by": "wake",
        "word": "hey_jarvis",
        "source": 5,
        "stream_key": 9,
        "epoch_id": "000000000000001f",
        "start_frame": 6_400,
        "end_frame": 12_800,
    });
    let with = |event: &str, reason: Option<&str>| {
        let mut value = fields.clone();
        let object = value.as_object_mut().unwrap();
        object.insert("event".to_owned(), json!(event));
        if let Some(reason) = reason {
            object.insert("reason".to_owned(), json!(reason));
        }
        value
    };
    assert_eq!(
        line(barge::Said::Cut {
            owner: Owner::Turn(turn("run7-1")),
            by,
        }),
        with("barge_cut", None)
    );
    for (why, name) in [
        (barge::Spared::SaysWord, "says_word"),
        (barge::Spared::Nobody, "nobody"),
    ] {
        assert_eq!(
            line(barge::Said::Spared {
                owner: Owner::Turn(turn("run7-1")),
                by,
                why,
            }),
            with("barge_spared", Some(name))
        );
    }
    assert_eq!(
        body(&written(|l| cut_asked(l, &Owner::Turn(turn("run7-1"))))),
        json!({"event": "cut_asked", "turn": "run7-1"})
    );

    // An announcement's: `announcement` in the turn's place, and no `turn`.
    let announcement = || Owner::Announcement(announcements::Id::new(NonZeroU64::new(2).unwrap()));
    let announced = |event: &str, reason: Option<&str>| {
        let mut value = with(event, reason);
        let object = value.as_object_mut().unwrap();
        object.remove("turn");
        object.insert("announcement".to_owned(), json!(2));
        value
    };
    assert_eq!(
        line(barge::Said::Cut {
            owner: announcement(),
            by,
        }),
        announced("barge_cut", None)
    );
    assert_eq!(
        line(barge::Said::Spared {
            owner: announcement(),
            by,
            why: barge::Spared::SaysWord,
        }),
        announced("barge_spared", Some("says_word"))
    );
    assert_eq!(
        body(&written(|l| cut_asked(l, &announcement()))),
        json!({"event": "cut_asked", "announcement": 2})
    );
}

/// A run of speech's cut and sparing: `by` `speech`, under the run's
/// address, with the ear's channel and route and no word or source.
#[test]
fn barge_s_speech_cut_and_sparing_state_every_field() {
    let ear = Ear {
        stream: StreamKey(9),
        channel: 2,
        direction: Direction::FixedBeam { angle: 0.5 },
        route: Route::new("assistant").unwrap(),
    };
    let line = |said| {
        body(&written(|l| {
            barge(
                l,
                &Addressed {
                    address: address(9, 0x1f, 4_096, 8_192),
                    body: said,
                },
            )
        }))
    };
    let fields = |event: &str| {
        json!({
            "event": event,
            "turn": "run7-1",
            "by": "speech",
            "channel": 2,
            "route": "assistant",
            "stream_key": 9,
            "epoch_id": "000000000000001f",
            "start_frame": 4_096,
            "end_frame": 8_192,
        })
    };
    assert_eq!(
        line(barge::Said::Cut {
            owner: Owner::Turn(turn("run7-1")),
            by: barge::By::Speech(ear),
        }),
        fields("barge_cut")
    );
    let mut spared = fields("barge_spared");
    spared
        .as_object_mut()
        .unwrap()
        .insert("reason".to_owned(), json!("nobody"));
    assert_eq!(
        line(barge::Said::Spared {
            owner: Owner::Turn(turn("run7-1")),
            by: barge::By::Speech(ear),
            why: barge::Spared::Nobody,
        }),
        spared
    );
}

#[test]
fn a_barge_mark_set_and_refused_state_every_field() {
    use brain_codec::BargeSpeech;
    let line = |said: barge::Marked<Owner>| body(&written(|l| barge_mark(l, &said)));
    assert_eq!(
        line(barge::Marked::Set {
            owner: Owner::Turn(turn("run7-1")),
            speech: BargeSpeech::Cut,
        }),
        json!({"event": "barge_mark_set", "turn": "run7-1", "speech": "cut"})
    );
    assert_eq!(
        line(barge::Marked::Set {
            owner: Owner::Turn(turn("run7-1")),
            speech: BargeSpeech::Off,
        }),
        json!({"event": "barge_mark_set", "turn": "run7-1", "speech": "off"})
    );
    assert_eq!(
        line(barge::Marked::Refused {
            owner: Owner::Turn(turn("run7-2")),
            asked: BargeSpeech::Cut,
            why: barge::Refusal::Deaf,
        }),
        json!({
            "event": "barge_mark_refused",
            "turn": "run7-2",
            "asked": "cut",
            "why": "deaf",
        })
    );
}

#[test]
fn each_announcements_line_states_every_field() {
    use announcements::{DropReason, Id, Said};
    let id = Id::new(NonZeroU64::new(3).unwrap());
    let line = |said: Said| body(&written(|l| announcements(l, &said)));
    let (reply, reply_fields) = reply();
    assert_eq!(
        line(Said::Taken {
            announcement: id,
            route: "assistant".to_owned(),
            reply: reply.clone(),
        }),
        with(
            json!({"event": "announcement_taken", "announcement": 3, "route": "assistant"}),
            reply_fields.clone()
        )
    );
    let origin = brain_codec::Origin {
        channel: "brenn:pod.announcements".to_owned(),
        message_id: "m-9".to_owned(),
        published_unix_ms: 1_800_000_000_000,
        released_unix_ms: None,
        body: "The timer is done.".to_owned(),
    };
    let life = announcements::Life {
        lifetime: Duration::from_secs(30),
        expires_at: Duration::from_secs(130),
    };
    assert_eq!(
        line(Said::Dropped {
            route: "assistant".to_owned(),
            reply: reply.clone(),
            origin: origin.clone(),
            life,
            reason: DropReason::Backlogged,
        }),
        with(
            json!({
                "event": "announcement_dropped", "route": "assistant",
                "message_id": "m-9", "reason": "backlogged",
            }),
            reply_fields.clone()
        )
    );
    assert_eq!(
        line(Said::Expired {
            announcement: id,
            route: "assistant".to_owned(),
            reply,
            origin,
            life,
        }),
        with(
            json!({
                "event": "announcement_expired", "announcement": 3,
                "route": "assistant", "message_id": "m-9",
            }),
            reply_fields
        )
    );
    assert_eq!(
        line(Said::Began { announcement: id }),
        json!({"event": "announcement_began", "announcement": 3})
    );
    assert_eq!(
        line(Said::Say {
            announcement: id,
            text: "The timer is done.".to_owned(),
            db: Some(-6.0),
        }),
        json!({
            "event": "announcement_say", "announcement": 3,
            "text": "The timer is done.", "db": -6.0,
        })
    );
    assert_eq!(
        line(Said::Cut { announcement: id }),
        json!({"event": "announcement_cut", "announcement": 3})
    );
    for (by, name) in [(By::Wake, "wake"), (By::Turn, "turn")] {
        assert_eq!(
            line(Said::Interrupted {
                announcement: id,
                by,
            }),
            json!({"event": "announcement_interrupted", "announcement": 3, "by": name})
        );
    }
    for (how, name) in [
        (How::Played, "played"),
        (How::Cut, "cut"),
        (How::Lost, "lost"),
        (How::Silent, "silent"),
        (How::Expired, "expired"),
    ] {
        assert_eq!(
            line(Said::Ended {
                announcement: id,
                how,
            }),
            json!({"event": "announcement_ended", "announcement": 3, "how": name})
        );
    }
    let listen = |after| Said::Listen {
        announcement: id,
        route: "kitchen".to_owned(),
        place: announcements::Place {
            stream: StreamKey(2),
            channel: 4,
            direction: Direction::FixedBeam { angle: -1.25 },
        },
        after,
    };
    let fields = |after| {
        json!({
            "event": "announcement_listen",
            "announcement": 3,
            "route": "kitchen",
            "stream_key": 2,
            "channel": 4,
            "direction": {"kind": "fixed_beam", "angle_rad": -1.25},
            "after": after,
        })
    };
    assert_eq!(
        line(listen(Some(address(5, 0x1f, 300, 900)))),
        fields(json!({
            "stream_key": 5,
            "epoch_id": "000000000000001f",
            "start_frame": 300,
            "end_frame": 900,
        }))
    );
    assert_eq!(line(listen(None)), fields(Value::Null));
    for (why, name) in [
        (announcements::Forgone::Nowhere, "nowhere"),
        (announcements::Forgone::Engaged, "engaged"),
    ] {
        assert_eq!(
            line(Said::Forgone {
                announcement: id,
                why,
            }),
            json!({"event": "announcement_forgone", "announcement": 3, "why": name})
        );
    }
}

#[test]
fn a_horizon_and_an_end_state_every_field() {
    use turn_ledger::Said;
    assert_eq!(
        ledger_line(Said::Horizon {
            turn: turn("run7-1"),
            audible: address(5, 0x1f, 300, 900),
        }),
        json!({
            "event": "turn_horizon",
            "turn": "run7-1",
            "stream_key": 5,
            "epoch_id": "000000000000001f",
            "start_frame": 300,
            "end_frame": 900,
        })
    );
    for (superseded_by, name) in [(None, Value::Null), (Some(turn("run7-2")), json!("run7-2"))] {
        assert_eq!(
            ledger_line(Said::Ended {
                turn: turn("run7-1"),
                superseded_by,
                asked: 3,
                played: 2,
            }),
            json!({
                "event": "turn_ended",
                "turn": "run7-1",
                "superseded_by": name,
                "asked": 3,
                "played": 2,
            })
        );
    }
}

#[test]
fn a_dropped_reply_states_its_route_the_reply_and_why() {
    use turn_ledger::DropReason;
    let (reply, fields) = reply();
    for (reason, why) in [
        (DropReason::NoTurn, json!({"reason": "no_turn"})),
        (DropReason::Route, json!({"reason": "route"})),
        (
            DropReason::Names {
                named: turn("t-7"),
                open: turn("run7-1"),
            },
            json!({"reason": "names", "named": "t-7", "open": "run7-1"}),
        ),
    ] {
        assert_eq!(
            ledger_line(turn_ledger::Said::Dropped {
                route: "den".to_owned(),
                reply: reply.clone(),
                reason,
            }),
            with(
                with(
                    json!({"event": "turn_reply_dropped", "route": "den"}),
                    fields.clone()
                ),
                why
            )
        );
    }
}
