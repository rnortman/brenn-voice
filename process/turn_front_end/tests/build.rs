//! `build` and `pipeline_started` over a whole statement's settings, on the
//! real scorers, with `turn_script`'s stream and wave.

use std::collections::VecDeque;
use std::time::Duration;

use event_lines::Lines;
use serde_json::{Value, json};
use settings::Statement;
use transcript::{Confidence, Failure, FailureKind, Transcript};
use transcript_gate::{Reason, Verdict};
use turn_front_end::{Run, Settings, Untranscribed, build, pipeline_started};
use turn_pipeline::Pipeline;
use turn_script::{BEAMS, CAPTURED, CLOCK, EPOCH, ROUTE, Rec, Taken, models, spec};
use wake_scoring_front_end::MeaningArg;

/// The settings of `turn_script`'s configuration, read out of a statement as
/// a process reads them, the retention at `retain_frames`.
fn settings(retain_frames: usize) -> Settings {
    let text = format!(
        r#"
[front_end]
cancelled_stream_key = 8
beams_stream_key = {beams}
canceller_partitions = 1
canceller_drift = 0.99
array_mics = 2
array_spacing_frames = 4
beam_angles_deg = [60, 120]
retain_frames = {retain_frames}
reference_block_frames = 256
reference_floor = 0

[wake]
gain_db = 0
mic = 1

[[word]]
name = "hey_jarvis"
phrase = "hey jarvis"
threshold = 0.5
meaning = "address"
route = "{ROUTE}"
level_floor_db = "none"

[deciding]
saying_frames = 6400
source = 5

[listening]
gain_db = 0
wake_tail_frames = 8000
command_wait_frames = 128000

[transcription]
url = "http://127.0.0.1:9/"
model = "whisper"

[gate]
no_speech_max = 0.2
avg_logprob_min = "none"

[turn]
room = "kitchen"
response_wait_ms = 10000
continuation_wait_s = 12
quiet_frames = 1600
audible_wait_ms = 5000
interruption_wait_s = 30

[own_playback]
mode = "mute"

[[route]]
name = "{ROUTE}"
utterances = "brenn:pod.utterances"
replies = "brenn:pod.replies"
wake = "brenn:pod.wake"

[bus]
url = "ws://127.0.0.1:9/attach"
token_file = "/run/token"
ident = "flex-1"
first_attach_ms = 5000

[speech]
url = "http://127.0.0.1:8/"
model = "kokoro"
voice = "af_heart"
notice_unsent = "Not sent."

[volume]
db = -3
min_db = -30
max_db = 6
auto = false
auto_source = "raw_mic"
k_ambient = 0.5
ambient_ref_dbfs = -50
auto_min_db = -6
auto_max_db = 6

[turn_record]
detail = "decisions"
budget_bytes = 1048576
file_bytes = 65536

[alerts]
repeat_after_ms = 900000
"#,
        beams = BEAMS.0,
    );
    let mut statement = Statement::parse(&text).unwrap();
    let settings = Settings::read(&mut statement).unwrap();
    statement.finish().unwrap();
    settings
}

const RUN: Run<'static> = Run {
    longest_block: turn_script::BLOCK as u64,
    pod: "pod",
    tag: "0123abcd",
};

fn built(settings: &Settings) -> Result<Pipeline, String> {
    build(settings, CAPTURED, CLOCK, spec(), models(), &RUN)
}

/// A retention above the least of `turn_script`'s settings, whose capture
/// figures are the ported ones.
const AMPLE: usize = 2_000_000;

/// The least retention `turn_script`'s settings take.
fn least() -> u64 {
    built(&settings(AMPLE)).unwrap().least_retain_frames()
}

#[test]
fn a_retention_one_below_the_least_is_refused_naming_the_least() {
    let least = least();
    built(&settings(least as usize)).unwrap();
    assert_eq!(
        built(&settings(least as usize - 1)).err().unwrap(),
        format!(
            "front_end.retain_frames {} is below the least that would do, {least}",
            least - 1
        )
    );
}

#[test]
fn a_word_whose_route_is_not_the_route_named_is_refused() {
    let mut other = settings(AMPLE);
    other.wake.words[0].meaning = MeaningArg::Address("elsewhere".to_owned());
    assert_eq!(
        built(&other).err().unwrap(),
        "word[0].route: word \"hey_jarvis\" names route \"elsewhere\", which routes does not hold"
    );
}

/// [`settings`] with a second route, `radio`, a second address, `alexa`, to
/// it, and a command, `hey_mycroft`, on `brenn:pod.lights_off`.
fn several(retain_frames: usize) -> Settings {
    let mut several = settings(retain_frames);
    let mut radio = several.routes[0].clone();
    radio.name = "radio".to_owned();
    radio.channels.utterances = "brenn:radio.utterances".to_owned();
    radio.channels.replies = "brenn:radio.replies".to_owned();
    radio.channels.wake = None;
    several.routes.push(radio);
    let mut alexa = several.wake.words[0].clone();
    alexa.name = "alexa".to_owned();
    alexa.phrase = "alexa".to_owned();
    alexa.meaning = MeaningArg::Address("radio".to_owned());
    let mut mycroft = alexa.clone();
    mycroft.name = "hey_mycroft".to_owned();
    mycroft.phrase = "hey mycroft".to_owned();
    mycroft.meaning = MeaningArg::Command("brenn:pod.lights_off".to_owned());
    several.wake.words.extend([alexa, mycroft]);
    several
}

/// [`build`] on the models of the three pinned heads.
fn built_three(settings: &Settings) -> Result<Pipeline, String> {
    let models = turn_pipeline::Models {
        wake: oww_test_data::models_of(&["hey_jarvis", "alexa", "hey_mycroft"]),
        ..models()
    };
    build(settings, CAPTURED, CLOCK, spec(), models, &RUN)
}

#[test]
fn several_words_and_routes_build_and_each_refusal_names_its_table() {
    built_three(&several(AMPLE)).unwrap_or_else(|e| panic!("{e}"));
    assert!(
        built(&several(AMPLE))
            .err()
            .unwrap()
            .starts_with("the wake scoring: "),
    );

    let mut unknown = several(AMPLE);
    unknown.wake.words[1].meaning = MeaningArg::Address("elsewhere".to_owned());
    assert!(
        built_three(&unknown)
            .err()
            .unwrap()
            .starts_with("word[1].route: "),
    );
    let mut named_twice = several(AMPLE);
    named_twice.routes[1].name = ROUTE.to_owned();
    assert!(
        built_three(&named_twice)
            .err()
            .unwrap()
            .starts_with("route[1].name: "),
    );
    let mut shared = several(AMPLE);
    shared.routes[1].channels.replies = shared.routes[0].channels.replies.clone();
    assert!(
        built_three(&shared)
            .err()
            .unwrap()
            .starts_with("route[0].replies and route[1].replies: "),
    );
    let mut on_route = several(AMPLE);
    on_route.wake.words[2].meaning =
        MeaningArg::Command(on_route.routes[1].channels.utterances.clone());
    assert!(
        built_three(&on_route)
            .err()
            .unwrap()
            .starts_with("word[2].channel and route[1].utterances: "),
    );
    let mut unshaped = several(AMPLE);
    unshaped.wake.words[2].meaning = MeaningArg::Command("unshaped".to_owned());
    assert!(
        built_three(&unshaped)
            .err()
            .unwrap()
            .starts_with("word[2].channel: "),
    );
    let mut twice = several(AMPLE);
    twice.wake.words[2].name = "alexa".to_owned();
    let refused = built_three(&twice).err().unwrap();
    assert!(refused.starts_with("word[2].name: "), "{refused}");
    // An address and a command of one name are refused at the second
    // statement's name before the command's channel is looked at.
    let mut twice_unshaped = several(AMPLE);
    twice_unshaped.wake.words[2].name = "alexa".to_owned();
    twice_unshaped.wake.words[2].meaning = MeaningArg::Command("unshaped".to_owned());
    let refused = built_three(&twice_unshaped).err().unwrap();
    assert!(refused.starts_with("word[2].name: "), "{refused}");
    let mut mute = several(AMPLE);
    mute.wake.words[1].phrase = "?".to_owned();
    assert!(
        built_three(&mute)
            .err()
            .unwrap()
            .starts_with("word[1].phrase: "),
    );

    let mut two_on_one = several(AMPLE);
    two_on_one.wake.words[1].meaning = MeaningArg::Address(ROUTE.to_owned());
    built_three(&two_on_one).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn a_continuation_wait_of_zero_is_refused_naming_its_key() {
    let mut zero = settings(AMPLE);
    zero.turn.continuation_wait = Duration::ZERO;
    assert_eq!(
        built(&zero).err().unwrap(),
        "turn.continuation_wait_s: the turn ledger: continuation_wait is zero"
    );
}

#[test]
fn a_reference_block_too_long_for_the_wake_policy_is_refused_naming_its_key() {
    let mut long = settings(AMPLE);
    long.front.reference_block_frames = 4_096;
    let refused = built(&long).err().unwrap();
    assert!(
        refused.starts_with(
            "front_end.reference_block_frames: front.reference_block 4096 is above the most that would do, "
        ),
        "{refused}"
    );
}

#[test]
fn each_wait_of_zero_is_refused_naming_its_key() {
    type Wait = fn(&mut Settings) -> &mut Duration;
    let waits: [(Wait, &str); 4] = [
        (|s| &mut s.turn.response_wait, "turn.response_wait_ms: "),
        (
            |s| &mut s.turn.continuation_wait,
            "turn.continuation_wait_s: ",
        ),
        (|s| &mut s.turn.audible_wait, "turn.audible_wait_ms: "),
        (
            |s| &mut s.turn.interruption_wait,
            "turn.interruption_wait_s: ",
        ),
    ];
    for (wait, key) in waits {
        let mut zero = settings(AMPLE);
        *wait(&mut zero) = Duration::ZERO;
        let refused = built(&zero).err().unwrap();
        assert!(refused.starts_with(key), "{key}{refused}");
    }
}

#[test]
fn each_channel_of_no_shape_is_refused_naming_its_key() {
    let mut utterances = settings(AMPLE);
    utterances.routes[0].channels.utterances = "unshaped".to_owned();
    let mut replies = settings(AMPLE);
    replies.routes[0].channels.replies = "unshaped".to_owned();
    let mut wake = settings(AMPLE);
    wake.routes[0].channels.wake = Some("unshaped".to_owned());
    let mut contract = settings(AMPLE);
    contract.routes[0].channels.contract = Some("unshaped".to_owned());
    for (bad, key) in [
        (utterances, "route[0].utterances: "),
        (replies, "route[0].replies: "),
        (wake, "route[0].wake: "),
        (contract, "route[0].contract: "),
    ] {
        let refused = built(&bad).err().unwrap();
        assert!(refused.starts_with(key), "{key}{refused}");
    }
}

#[test]
fn a_gate_figure_out_of_range_and_a_route_s_bad_channel_name_their_keys() {
    let mut gate = settings(AMPLE);
    gate.gate.no_speech_max = 1.5;
    assert!(
        built(&gate)
            .err()
            .unwrap()
            .starts_with("gate.no_speech_max: the transcript gate: "),
    );
    let mut twice = settings(AMPLE);
    twice.routes[0].channels.replies = twice.routes[0].channels.utterances.clone();
    assert!(
        built(&twice)
            .err()
            .unwrap()
            .starts_with("route[0].utterances and route[0].replies: "),
    );
}

#[test]
fn the_started_line_states_what_the_pipeline_was_built_from() {
    let least = least();
    let settings = settings(least as usize);
    let pipeline = built(&settings).unwrap();
    let mut lines = Lines::new("test", Vec::new());
    pipeline_started(
        &mut lines,
        &settings,
        CAPTURED,
        CLOCK,
        &RUN,
        pipeline.least_retain_frames(),
        48,
    );
    let out = String::from_utf8(lines.into_inner()).unwrap();
    assert!(!out.contains("secret"), "{out}");
    let line: Value = serde_json::from_str(out.trim_end()).unwrap();
    for (field, value) in [
        ("event", json!("turn_pipeline_started")),
        ("stream_key", json!(CAPTURED.0)),
        ("clock_id", json!(CLOCK.id.0)),
        ("nominal_rate_hz", json!(16_000)),
        ("turn_tag", json!("0123abcd")),
        ("pod", json!("pod")),
        ("longest_block", json!(turn_script::BLOCK)),
        ("least_retain_frames", json!(least)),
        ("front_end_queue_blocks", json!(48)),
        ("retain_frames", json!(least)),
        ("beam_angles_deg", json!([60.0, 120.0])),
        (
            "words",
            json!([{
                "name": "hey_jarvis", "threshold": 0.5, "meaning": "address",
                "route": "assistant", "channel": null, "level_floor_db": null,
                "phrase": "hey jarvis",
            }]),
        ),
        ("listen_command_wait_frames", json!(128_000)),
        ("transcribe_url", json!("http://127.0.0.1:9/")),
        ("gate_no_speech_max", json!(0.2)),
        ("gate_avg_logprob_min", Value::Null),
        ("room", json!("kitchen")),
        ("response_wait_ms", json!(10_000)),
        ("continuation_wait_s", json!(12)),
        ("quiet_frames", json!(1_600)),
        ("audible_wait_ms", json!(5_000)),
        ("interruption_wait_s", json!(30)),
        ("own_playback", json!("mute")),
        ("own_playback_tail_frames", json!(6_400)),
        (
            "routes",
            json!([{
                "name": "assistant", "utterances": "brenn:pod.utterances",
                "replies": "brenn:pod.replies", "wake": "brenn:pod.wake",
                "contract": null, "announcements": null,
            }]),
        ),
        ("bus_url", json!("ws://127.0.0.1:9/attach")),
        ("bus_token_file", json!("/run/token")),
        ("bus_first_attach_ms", json!(5_000)),
        ("volume_db", json!(-3.0)),
        ("volume_min_db", json!(-30.0)),
        ("volume_max_db", json!(6.0)),
        ("volume_auto", json!(false)),
        ("volume_auto_source", json!("raw_mic")),
        ("volume_k_ambient", json!(0.5)),
        ("volume_ambient_ref_dbfs", json!(-50.0)),
        ("volume_auto_min_db", json!(-6.0)),
        ("volume_auto_max_db", json!(6.0)),
        ("notice_unsent", json!("Not sent.")),
        ("notice_unanswered", Value::Null),
        ("notice_untranscribed", Value::Null),
        ("notice_untranscribed_clip", Value::Null),
        ("turn_record_detail", json!("decisions")),
        ("turn_record_budget_bytes", json!(1_048_576)),
        ("turn_record_file_bytes", json!(65_536)),
        ("alerts_repeat_after_ms", json!(900_000)),
    ] {
        assert_eq!(line[field], value, "{field}: {line}");
    }
    for gone in ["wake_word", "wake_meaning", "wake_phrase", "route_name"] {
        assert!(line.get(gone).is_none(), "{gone}: {line}");
    }

    let several = several(least as usize);
    let mut lines = Lines::new("test", Vec::new());
    pipeline_started(&mut lines, &several, CAPTURED, CLOCK, &RUN, least, 48);
    let out = String::from_utf8(lines.into_inner()).unwrap();
    let line: Value = serde_json::from_str(out.trim_end()).unwrap();
    let words: Vec<(&str, &str, &Value, &Value)> = line["words"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            (
                w["name"].as_str().unwrap(),
                w["meaning"].as_str().unwrap(),
                &w["route"],
                &w["channel"],
            )
        })
        .collect();
    assert_eq!(
        words,
        [
            ("hey_jarvis", "address", &json!("assistant"), &Value::Null),
            ("alexa", "address", &json!("radio"), &Value::Null),
            (
                "hey_mycroft",
                "command",
                &Value::Null,
                &json!("brenn:pod.lights_off")
            ),
        ]
    );
    let routes: Vec<&str> = line["routes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert_eq!(routes, ["assistant", "radio"]);
}

#[test]
fn the_started_line_states_a_failed_wake_s_text_or_clip() {
    for (said, text, clip) in [
        (
            Untranscribed::Text("Say that again?".to_owned()),
            json!("Say that again?"),
            Value::Null,
        ),
        (
            Untranscribed::Clip("/srv/again.wav".to_owned()),
            Value::Null,
            json!("/srv/again.wav"),
        ),
    ] {
        let mut settings = settings(least() as usize);
        settings.speech.notices.untranscribed = Some(said);
        let mut lines = Lines::new("test", Vec::new());
        pipeline_started(&mut lines, &settings, CAPTURED, CLOCK, &RUN, least(), 48);
        let out = String::from_utf8(lines.into_inner()).unwrap();
        let line: Value = serde_json::from_str(out.trim_end()).unwrap();
        assert_eq!(line["notice_untranscribed"], text, "{line}");
        assert_eq!(line["notice_untranscribed_clip"], clip, "{line}");
    }
}

/// The gate's verdict on the scripted utterance heard as `heard`, under the
/// pipeline `settings` build.
fn verdict_of(settings: &Settings, heard: Result<Transcript, Failure>) -> Verdict {
    let mut run = turn_script::Run {
        pipeline: built(settings).unwrap(),
        said: Vec::new(),
        wave: VecDeque::new(),
        next: 0,
        calls: Vec::new(),
        now: Duration::ZERO,
        tee: None,
        announced: 0,
    };
    run.epoch(EPOCH);
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    let utterance = run.lent().address;
    let said = run.taken(Taken::Transcript { utterance, heard });
    said.iter()
        .find_map(|r| match r {
            Rec::Gate(decision) => Some(decision.body.verdict),
            _ => None,
        })
        .expect("the gate decided")
}

/// The gate's verdict on the scripted utterance heard as a transcript whose
/// `no_speech_prob` is 0.3, under a gate of `no_speech_max`.
fn verdict_at(no_speech_max: f32) -> Verdict {
    let mut settings = settings(least() as usize);
    settings.gate.no_speech_max = no_speech_max;
    verdict_of(
        &settings,
        Ok(Transcript {
            text: "what time is it".to_owned(),
            confidence: Some(Confidence::new(-0.2, 0.3, 1.0, 1).unwrap()),
        }),
    )
}

#[test]
fn a_gate_figure_other_than_the_ported_one_changes_a_verdict() {
    assert!(matches!(verdict_at(0.2), Verdict::Decline(_)));
    assert_eq!(verdict_at(0.5), Verdict::Dispatch);
}

#[test]
fn a_failed_wake_is_a_notice_exactly_where_speech_states_one() {
    let failed = || {
        Err(Failure {
            kind: FailureKind::Unreachable,
            detail: "connection refused".to_owned(),
        })
    };
    let mut stated = settings(least() as usize);
    stated.speech.notices.untranscribed = Some(Untranscribed::Text("Again?".to_owned()));
    assert_eq!(
        verdict_of(&stated, failed()),
        Verdict::Notice(FailureKind::Unreachable)
    );
    // The figure as the settings hold it is not read: with no notice stated
    // a failed wake is declined, and with one stated it is a notice.
    let mut unstated = settings(least() as usize);
    unstated.gate.notice_failed_wake = true;
    assert_eq!(
        verdict_of(&unstated, failed()),
        Verdict::Decline(Reason::Failed(FailureKind::Unreachable))
    );
    stated.gate.notice_failed_wake = false;
    assert_eq!(
        verdict_of(&stated, failed()),
        Verdict::Notice(FailureKind::Unreachable)
    );
}
