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
use turn_lines::{StartedRoute, StartedWord};
use turn_pipeline::{BuildError, Config, Laxer, Models, Pipeline, Word};
use wake_arbiter::SourceId;
use wake_policy::{InvalidPolicy, Meaning};
use wake_scoring_front_end::{MeaningArg, wake_phrase_value};
use wake_scoring_pipeline::ScoringError;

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
    /// A saved pipeline's bytes, which [`build`] restores the pipeline it
    /// built from; `None` builds a fresh one. The saved state is of the
    /// stream, clock and epoch it was saved in, and who builds from it hands
    /// that stream on from the index it was saved at.
    pub resume: Option<&'a [u8]>,
}

/// The turn pipeline `settings` configure over the stream `spec` of key
/// `captured` on `clock`, running `models`, for `run`: every word, word `i`
/// scored by the models' head `i`, and every route, with each command
/// word's channel in the link's table. `clock` and `captured` are the
/// captured stream's, configuration or a record's statement, never minted
/// here; every frame count of `settings` and `run` is of that clock. `Err`
/// is a usage error's text: the pipeline's own refusal, naming the key
/// where one key is at fault, and for a retention under the least the least
/// that would do; a route or a command the link's table refuses, naming its
/// key; or a phrase Barge refuses, naming its word's key. A key names the
/// index of the table at fault; a name stated twice is named at its second
/// statement. Where `run` gives a saved state, `Err` is also the
/// pipeline's refusal of it, naming the part: the statement over this
/// stream does not take that state.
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
    let keys = Keys(settings);
    let words = &settings.wake.words;
    // A name stated twice among all the words is refused here, so every name
    // the link's table refuses is one word's.
    if let Some((index, word)) = words
        .iter()
        .enumerate()
        .find(|(index, w)| words[..*index].iter().any(|earlier| earlier.name == w.name))
    {
        return Err(format!(
            "word[{index}].name: an earlier word is named {:?} too",
            word.name
        ));
    }
    let routes = Routes::new(
        settings
            .routes
            .iter()
            .map(|r| (r.name.clone(), r.channels.clone()))
            .collect(),
        words
            .iter()
            .filter_map(|w| match &w.meaning {
                MeaningArg::Command(channel) => Some((w.name.clone(), channel.clone())),
                MeaningArg::Address(_) => None,
            })
            .collect(),
    )
    .map_err(|e| keys.route_refusal(&e))?;
    let pipeline_words: Vec<Word<'_>> = words
        .iter()
        .map(|w| Word {
            name: &w.name,
            threshold: w.threshold,
            meaning: match &w.meaning {
                MeaningArg::Command(_) => Meaning::Command,
                MeaningArg::Address(route) => Meaning::Address { route },
            },
            level_floor: w.level_floor(),
            phrase: &w.phrase,
        })
        .collect();
    let turn = &settings.turn;
    let mut capture = settings.listening.figures();
    capture.listen_wait_frames = turn.listen_wait_frames;
    let config = Config {
        front,
        longest_block: run.longest_block,
        words: &pipeline_words,
        wake_gain: settings.wake.gain(),
        mic: settings.wake.mic,
        saying_frames: settings.deciding.saying_frames,
        source: SourceId(settings.deciding.source),
        listen_gain: settings.listening.gain(),
        capture,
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
        room_mic: settings.room_mic,
        room: room_level::Figures::PORTED,
        routes,
        lifetimes: turn.lifetimes,
        speech: turn.speech,
        announcements_waiting: announcements::PORTED_WAITING,
    };
    let mut pipeline = Pipeline::new(config, spec, models).map_err(|e| keys.refusal(&e))?;
    if let Some(saved) = run.resume {
        pipeline
            .restore(saved)
            .map_err(|e| format!("the saved state does not suit the statement: {e}"))?;
    }
    Ok(pipeline)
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

/// The paths of the words' and the routes' keys in the statement `settings`
/// was read from, found by the names the refusals carry.
#[derive(Clone, Copy)]
struct Keys<'s>(&'s Settings);

impl Keys<'_> {
    /// The index of the `nth` word named `name`, counting from zero.
    fn word(&self, name: &str, nth: usize) -> Option<usize> {
        let words = self.0.wake.words.iter().enumerate();
        words
            .filter(|(_, w)| w.name == name)
            .nth(nth)
            .map(|(i, _)| i)
    }

    /// The index of the `nth` route named `name`, counting from zero.
    fn route(&self, name: &str, nth: usize) -> Option<usize> {
        let routes = self.0.routes.iter().enumerate();
        routes
            .filter(|(_, r)| r.name == name)
            .nth(nth)
            .map(|(i, _)| i)
    }

    /// The key of `field` of the route named `route`, by the field
    /// `brain_link` names it.
    fn channel(&self, route: &str, field: &str) -> Option<String> {
        if !matches!(
            field,
            "utterances" | "replies" | "wake" | "contract" | "announcements"
        ) {
            return None;
        }
        Some(format!("route[{}].{field}", self.route(route, 0)?))
    }

    /// `error` as a usage error's text, naming the key at fault where there
    /// is one, by its path in the statement.
    fn refusal(&self, error: &BuildError) -> String {
        let key = match error {
            BuildError::Gate(InvalidRule::NoSpeechMax(_)) => "gate.no_speech_max".to_owned(),
            BuildError::Gate(InvalidRule::AvgLogprobMin(_)) => "gate.avg_logprob_min".to_owned(),
            BuildError::Ledger(InvalidConfig::Wait { field }) => match *field {
                "response_wait" => "turn.response_wait_ms".to_owned(),
                "continuation_wait" => "turn.continuation_wait_s".to_owned(),
                "audible_wait" => "turn.audible_wait_ms".to_owned(),
                "interruption_wait" => "turn.interruption_wait_s".to_owned(),
                _ => return error.to_string(),
            },
            BuildError::Ledger(InvalidConfig::QuietFrames) => "turn.quiet_frames".to_owned(),
            BuildError::Rate { .. } => "card.rate_hz".to_owned(),
            BuildError::ListenGain { .. } => "listening.gain_db".to_owned(),
            BuildError::RoomMic { mic, mics } => {
                return format!("volume.room_mic {mic} is not below front_end.array_mics {mics}");
            }
            BuildError::RouteName { word, .. } | BuildError::UnknownRoute { word, .. } => {
                match self.word(word, 0) {
                    Some(index) => format!("word[{index}].route"),
                    None => return error.to_string(),
                }
            }
            BuildError::AnnouncementsRoute { route, .. } => match self.route(route, 0) {
                Some(index) => format!("route[{index}].name"),
                None => return error.to_string(),
            },
            BuildError::Policy(InvalidPolicy::DuplicateWord { index })
            | BuildError::Scoring(ScoringError::DuplicateWord { index })
            | BuildError::Hints(wake_hint::Invalid::DuplicateName { index })
            | BuildError::Hints(wake_hint::Invalid::EmptyName { index })
            | BuildError::Barge(barge::InvalidConfig::DuplicateWord { index }) => {
                format!("word[{index}].name")
            }
            BuildError::Barge(barge::InvalidConfig::NoWords) => "[[word]]".to_owned(),
            BuildError::Phrase { index, error } => {
                return format!("word[{index}].phrase: {error}");
            }
            BuildError::Speech(barge::InvalidSpeech::Deaf) => "own_playback.speech".to_owned(),
            BuildError::Speech(barge::InvalidSpeech::Threshold)
            | BuildError::Sustain(Laxer::Threshold { .. }) => {
                "own_playback.speech_threshold".to_owned()
            }
            BuildError::Speech(barge::InvalidSpeech::ZeroFrames)
            | BuildError::Sustain(Laxer::Frames { .. }) => {
                "own_playback.speech_sustain_frames".to_owned()
            }
            BuildError::ContinuationWait { .. } => "turn.continuation_wait_s".to_owned(),
            BuildError::ReferenceBlock { .. } => "front_end.reference_block_frames".to_owned(),
            BuildError::Retention {
                retain_frames,
                least,
            } => {
                return format!(
                    "front_end.retain_frames {retain_frames} is below the least that would do, \
                     {least}"
                );
            }
            _ => return error.to_string(),
        };
        format!("{key}: {error}")
    }

    /// `error` as a usage error's text, naming the keys at fault: a
    /// route's, or a command word's, found by its name, which no other word
    /// states. A refusal of no one key, or of a channel field this does not
    /// know, is named as the table's.
    fn route_refusal(&self, error: &InvalidRoutes) -> String {
        let keys = match error {
            InvalidRoutes::EmptyName => self.route("", 0).map(|i| format!("route[{i}].name")),
            InvalidRoutes::NamedTwice { route } => {
                self.route(route, 1).map(|i| format!("route[{i}].name"))
            }
            InvalidRoutes::Channel { route, field, .. } => self.channel(route, field),
            InvalidRoutes::ChannelTwice {
                first_route,
                first_field,
                second_route,
                second_field,
                ..
            } => self
                .channel(first_route, first_field)
                .zip(self.channel(second_route, second_field))
                .map(|(first, second)| format!("{first} and {second}")),
            InvalidRoutes::CommandChannel { word, .. } => {
                self.word(word, 0).map(|i| format!("word[{i}].channel"))
            }
            InvalidRoutes::CommandOnRoute {
                word, route, field, ..
            } => self
                .word(word, 0)
                .zip(self.channel(route, field))
                .map(|(i, route)| format!("word[{i}].channel and {route}")),
            _ => None,
        };
        match keys {
            Some(keys) => format!("{keys}: {error}"),
            None => format!("[[route]]: {error}"),
        }
    }
}

/// `turn_pipeline_started` on `lines`: every figure of `settings`, the
/// captured stream's key and clock, `run`'s three, `least_retain_frames`,
/// the least retention of the pipeline built from them, `hint_window_frames`,
/// its wake hints' window, and `queue_blocks`,
/// the length in blocks of the queue the pipeline is handed blocks through.
/// `model_sha256` holds the SHA-256 of each word's head as read, one per
/// word in word order; another count is the caller's bug and panics.
/// The token file's path is written and never the token. The three URLs are
/// written as `settings` holds them: [`Settings::read`] refuses one whose
/// authority holds user information, and nothing here checks a `settings`
/// built otherwise.
#[allow(clippy::too_many_arguments)]
pub fn pipeline_started<W: Write>(
    lines: &mut Lines<W>,
    settings: &Settings,
    model_sha256: &[String],
    captured: StreamKey,
    clock: ClockSpec,
    run: &Run<'_>,
    least_retain_frames: u64,
    hint_window_frames: u64,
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
        routes,
        bus,
        speech,
        volume,
        room_mic,
        record,
        alerts,
    } = settings;
    assert_eq!(
        model_sha256.len(),
        wake.words.len(),
        "one head's digest for each word"
    );
    let words: Vec<StartedWord<'_>> = wake
        .words
        .iter()
        .zip(model_sha256)
        .map(|(w, sha256)| {
            let (meaning, route, channel) = match &w.meaning {
                MeaningArg::Command(channel) => ("command", None, Some(channel.as_str())),
                MeaningArg::Address(route) => ("address", Some(route.as_str()), None),
            };
            StartedWord {
                name: &w.name,
                model: &w.model,
                model_sha256: sha256,
                threshold: w.threshold,
                meaning,
                route,
                channel,
                level_floor_db: w.level_floor_db,
                phrase: &w.phrase,
            }
        })
        .collect();
    let routes: Vec<StartedRoute<'_>> = routes
        .iter()
        .map(|r| StartedRoute {
            name: &r.name,
            utterances: &r.channels.utterances,
            replies: &r.channels.replies,
            wake: r.channels.wake.as_deref(),
            contract: r.channels.contract.as_deref(),
            announcements: r.channels.announcements.as_deref(),
        })
        .collect();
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
            words: &words,
            wake_gain_db: wake.gain_db,
            wake_mic: wake.mic as u64,
            wake_saying_frames: deciding.saying_frames,
            wake_source: deciding.source,
            listen_gain_db: listening.gain_db,
            listen_wake_tail_frames: listening.wake_tail_frames,
            listen_command_wait_frames: listening.command_wait_frames,
            listen_end_silence_frames: listening.end_silence_frames,
            transcribe_url: &transcribing.url,
            transcribe_model: &transcribing.model,
            transcribe_language: transcribing.language.as_deref(),
            transcribe_wake_phrase: wake_phrase_value(transcribing.wake_phrase),
            transcribe_hint_window_frames: hint_window_frames,
            gate_no_speech_max: gate.no_speech_max,
            gate_avg_logprob_min: gate.avg_logprob_min,
            room: &turn.room,
            response_wait_ms: turn.response_wait.as_millis() as u64,
            continuation_wait_s: turn.continuation_wait.as_secs(),
            quiet_frames: turn.quiet_frames,
            audible_wait_ms: turn.audible_wait.as_millis() as u64,
            interruption_wait_s: turn.interruption_wait.as_secs(),
            listen_wait_frames: turn.listen_wait_frames,
            own_playback: turn.own_playback.name(),
            own_playback_tail_frames: own_playback_figures(turn.own_playback).tail_frames,
            own_playback_speech: turn.speech.unmarked.name(),
            own_playback_speech_threshold: turn.speech.sustain.threshold,
            own_playback_speech_sustain_frames: turn.speech.sustain.frames,
            routes: &routes,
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
            volume_room_mic: *room_mic as u64,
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
            turn_record_checkpoint_every_frames: record.checkpoint_every_frames,
            turn_record_checkpoint_budget_bytes: record.checkpoint_budget_bytes,
            alerts_repeat_after_ms: alerts.repeat_after.as_millis() as u64,
        },
    );
}
