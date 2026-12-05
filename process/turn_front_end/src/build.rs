//! The turn pipeline built from [`Settings`], and the line that states what
//! it was built from.

use std::io::Write;

use audio_input::StreamSpec;
use brain_link::{InvalidRoutes, Routes};
use brenn_stage::{ClockSpec, StreamKey};
use event_lines::Lines;
use transcript_gate::InvalidRule;
use turn_ledger::InvalidConfig;
use turn_lines::PipelineStarted;
use turn_pipeline::{BuildError, Config, Models, Pipeline, Word};
use wake_arbiter::SourceId;
use wake_policy::Meaning;
use wake_scoring_front_end::MeaningArg;

use crate::settings::{Settings, Untranscribed};

/// What a run adds to its [`Settings`]: the longest block its capture hands,
/// the pod's name and the turn ledger's tag.
///
/// **Clocks.** `longest_block` is frames of the captured stream's clock.
#[derive(Debug, Clone, Copy)]
pub struct Run<'a> {
    pub longest_block: u64,
    pub pod: &'a str,
    /// A turn token of at most the ledger's length, differing from run to
    /// run.
    pub tag: &'a str,
}

/// The turn pipeline `settings` configure over the stream `spec` of key
/// `captured` on `clock`, running `models`, for `run`: one word, one route.
/// `clock` and `captured` are the captured stream's, configuration or a
/// record's statement, never minted here; every frame count of `settings`
/// and `run` is of that clock. `Err` is a usage error's text: the pipeline's
/// own refusal, naming the key where one key is at fault, and for a
/// retention under the least the least that would do; or a route the link's
/// table refuses, naming the route's key.
pub fn build(
    settings: &Settings,
    captured: StreamKey,
    clock: ClockSpec,
    spec: StreamSpec<'_>,
    models: Models,
    run: &Run<'_>,
) -> Result<Pipeline, String> {
    let angles = settings.front.beam_angles_rad();
    let front = aec_beams_front_end::pipeline_config(&settings.front, captured, clock, &angles)?;
    let route = &settings.route;
    let routes = Routes::new(vec![(route.name.clone(), route.channels.clone())])
        .map_err(|e| route_refusal(&e))?;
    let words = [Word {
        name: &settings.wake.word,
        threshold: settings.wake.threshold,
        meaning: match &settings.deciding.meaning {
            MeaningArg::Command => Meaning::Command,
            MeaningArg::Address(route) => Meaning::Address { route },
        },
        level_floor: settings.deciding.level_floor(),
    }];
    let turn = &settings.turn;
    let barge = barge::Config::new(&[barge::Phrase {
        word: &settings.wake.word,
        phrase: &turn.wake_phrase,
    }])
    .map_err(|e| format!("word[0].phrase: {e}"))?;
    let config = Config {
        front,
        longest_block: run.longest_block,
        words: &words,
        wake_gain: settings.wake.gain(),
        mic: settings.wake.mic,
        saying_frames: settings.deciding.saying_frames,
        source: SourceId(settings.deciding.source),
        listen_gain: settings.listening.gain(),
        capture: settings.listening.figures(),
        own_playback: own_playback_figures(turn.own_playback),
        gate: transcript_gate::Figures {
            notice_failed_wake: settings.speech.notices.untranscribed.is_some(),
            ..settings.gate
        },
        ledger: turn_ledger::Config {
            pod: run.pod.to_owned(),
            room: turn.room.clone(),
            tag: run.tag.to_owned(),
            response_wait: turn.response_wait,
            continuation_wait: turn.continuation_wait,
            quiet_frames: turn.quiet_frames,
            audible_wait: turn.audible_wait,
            interruption_wait: turn.interruption_wait,
        },
        volume: settings.volume,
        routes,
        barge,
        announcements: announcements::Config::new(announcements::PORTED_WAITING)
            .expect("the ported bound is above zero"),
    };
    Pipeline::new(config, spec, models).map_err(|e| refusal(&e))
}

// The server pushes no more announcements in one burst than the stage keeps
// waiting.
const _: () = assert!(brain_link::ANNOUNCEMENTS_PUSH_DEPTH == announcements::PORTED_WAITING as u64);

/// The own-playback figures of `mode`: the tail is a fixed figure, frames
/// of the captured stream's clock at a nominal 16 kHz, and not a setting.
fn own_playback_figures(mode: own_playback::Mode) -> own_playback::Figures {
    own_playback::Figures {
        mode,
        tail_frames: own_playback::PORTED_TAIL_FRAMES,
    }
}

/// `error` as a usage error's text, naming the key at fault where there is
/// one, by its path in the statement.
fn refusal(error: &BuildError) -> String {
    let key = match error {
        BuildError::Gate(InvalidRule::NoSpeechMax(_)) => "gate.no_speech_max",
        BuildError::Gate(InvalidRule::AvgLogprobMin(_)) => "gate.avg_logprob_min",
        BuildError::Ledger(InvalidConfig::Wait { field }) => match *field {
            "response_wait" => "turn.response_wait_ms",
            "continuation_wait" => "turn.continuation_wait_s",
            "audible_wait" => "turn.audible_wait_ms",
            "interruption_wait" => "turn.interruption_wait_s",
            _ => return error.to_string(),
        },
        BuildError::Ledger(InvalidConfig::QuietFrames) => "turn.quiet_frames",
        BuildError::Rate { .. } => "card.rate_hz",
        BuildError::ListenGain { .. } => "listening.gain_db",
        BuildError::RouteName { .. } | BuildError::UnknownRoute { .. } => "word[0].route",
        BuildError::ContinuationWait { .. } => "turn.continuation_wait_s",
        BuildError::ReferenceBlock { .. } => "front_end.reference_block_frames",
        BuildError::Retention {
            retain_frames,
            least,
        } => {
            return format!(
                "front_end.retain_frames {retain_frames} is below the least that would do, {least}"
            );
        }
        _ => return error.to_string(),
    };
    format!("{key}: {error}")
}

/// `error` as a usage error's text, naming the route's keys at fault. A
/// refusal of no one key, or of a channel field this does not know, is
/// named as the table's.
fn route_refusal(error: &InvalidRoutes) -> String {
    let keys = match error {
        InvalidRoutes::EmptyName => Some("route[0].name".to_owned()),
        InvalidRoutes::Channel { field, .. } => channel_key(field).map(str::to_owned),
        InvalidRoutes::ChannelTwice {
            first_field,
            second_field,
            ..
        } => channel_key(first_field)
            .zip(channel_key(second_field))
            .map(|(first, second)| format!("{first} and {second}")),
        _ => None,
    };
    match keys {
        Some(keys) => format!("{keys}: {error}"),
        None => format!("[[route]]: {error}"),
    }
}

/// The key of a route's channel, by the field `brain_link` names it.
fn channel_key(field: &str) -> Option<&'static str> {
    Some(match field {
        "utterances" => "route[0].utterances",
        "replies" => "route[0].replies",
        "wake" => "route[0].wake",
        "contract" => "route[0].contract",
        "announcements" => "route[0].announcements",
        _ => return None,
    })
}

/// `turn_pipeline_started` on `lines`: every figure of `settings`, the
/// captured stream's key and clock, `run`'s three, `least_retain_frames`,
/// the least retention of the pipeline built from them, and `queue_blocks`,
/// the length in blocks of the queue the pipeline is handed blocks through.
/// The token file's path is written and never the token. The three URLs are
/// written as `settings` holds them: [`Settings::read`] refuses one whose
/// authority holds user information, and nothing here checks a `settings`
/// built otherwise.
pub fn pipeline_started<W: Write>(
    lines: &mut Lines<W>,
    settings: &Settings,
    captured: StreamKey,
    clock: ClockSpec,
    run: &Run<'_>,
    least_retain_frames: u64,
    queue_blocks: usize,
) {
    let Settings {
        front,
        wake,
        deciding,
        listening,
        transcribing,
        gate,
        turn,
        route,
        bus,
        speech,
        volume,
        record,
        alerts,
    } = settings;
    let meaning = match &deciding.meaning {
        MeaningArg::Command => "command".to_owned(),
        MeaningArg::Address(route) => format!("address:{route}"),
    };
    turn_lines::pipeline_started(
        lines,
        &PipelineStarted {
            stream_key: captured.0,
            clock_id: clock.id.0,
            nominal_rate_hz: clock.nominal_hz.get(),
            turn_tag: run.tag,
            pod: run.pod,
            longest_block: run.longest_block,
            least_retain_frames,
            front_end_queue_blocks: queue_blocks as u64,
            cancelled_stream_key: front.cancelled_stream_key,
            beams_stream_key: front.beams_stream_key,
            canceller_partitions: front.canceller_partitions as u64,
            canceller_drift: front.canceller_drift,
            array_mics: front.array_mics as u64,
            array_spacing_frames: front.array_spacing_frames,
            beam_angles_deg: &front.beam_angles_deg,
            retain_frames: front.retain_frames as u64,
            reference_block_frames: front.reference_block_frames as u64,
            reference_floor: front.reference_floor,
            wake_word: &wake.word,
            wake_threshold: wake.threshold,
            wake_gain_db: wake.gain_db,
            wake_mic: wake.mic as u64,
            wake_meaning: &meaning,
            wake_saying_frames: deciding.saying_frames,
            wake_level_floor_db: deciding.level_floor_db,
            wake_source: deciding.source,
            listen_gain_db: listening.gain_db,
            listen_wake_tail_frames: listening.wake_tail_frames,
            listen_command_wait_frames: listening.command_wait_frames,
            transcribe_url: &transcribing.url,
            transcribe_model: &transcribing.model,
            gate_no_speech_max: gate.no_speech_max,
            gate_avg_logprob_min: gate.avg_logprob_min,
            room: &turn.room,
            response_wait_ms: turn.response_wait.as_millis() as u64,
            continuation_wait_s: turn.continuation_wait.as_secs(),
            quiet_frames: turn.quiet_frames,
            audible_wait_ms: turn.audible_wait.as_millis() as u64,
            interruption_wait_s: turn.interruption_wait.as_secs(),
            wake_phrase: &turn.wake_phrase,
            own_playback: turn.own_playback.name(),
            own_playback_tail_frames: own_playback_figures(turn.own_playback).tail_frames,
            route_name: &route.name,
            route_utterances: &route.channels.utterances,
            route_replies: &route.channels.replies,
            route_wake: route.channels.wake.as_deref(),
            route_contract: route.channels.contract.as_deref(),
            route_announcements: route.channels.announcements.as_deref(),
            bus_url: &bus.url,
            bus_token_file: &bus.token_file,
            bus_ident: &bus.ident,
            bus_first_attach_ms: bus.first_attach.as_millis() as u64,
            bus_ca_file: bus.ca_file.as_deref(),
            speech_url: &speech.url,
            speech_model: &speech.model,
            speech_voice: &speech.voice,
            volume_db: volume.held_db,
            volume_min_db: volume.bounds.min_db,
            volume_max_db: volume.bounds.max_db,
            volume_auto: volume.auto.enabled,
            volume_auto_source: volume.auto.level_source,
            volume_k_ambient: volume.auto.k_ambient,
            volume_ambient_ref_dbfs: volume.auto.ambient_ref_dbfs,
            volume_auto_min_db: volume.auto.min_db,
            volume_auto_max_db: volume.auto.max_db,
            notice_unsent: speech.notices.unsent.as_deref(),
            notice_unanswered: speech.notices.unanswered.as_deref(),
            notice_unfinished: speech.notices.unfinished.as_deref(),
            notice_untranscribed: match &speech.notices.untranscribed {
                Some(Untranscribed::Text(text)) => Some(text.as_str()),
                _ => None,
            },
            notice_untranscribed_clip: match &speech.notices.untranscribed {
                Some(Untranscribed::Clip(path)) => Some(path.as_str()),
                _ => None,
            },
            turn_record_detail: record.detail,
            turn_record_budget_bytes: record.limits.budget_bytes(),
            turn_record_file_bytes: record.limits.file_bytes(),
            alerts_repeat_after_ms: alerts.repeat_after.as_millis() as u64,
        },
    );
}
