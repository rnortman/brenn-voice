//! A live turn pipeline's settings, [`Settings`], read out of a statement
//! by [`Settings::read`]: the front end's `[front_end]`, the wake scoring's
//! `[wake]`, `[[word]]`, `[deciding]`, `[listening]` and `[transcription]`,
//! each required here, and the turn's own nine sections, `[gate]`,
//! `[turn]`, `[own_playback]`, `[[route]]`, `[bus]`, `[speech]`, `[volume]`,
//! `[turn_record]` and `[alerts]`.
//!
//! One `[[word]]` or more and one `[[route]]` or more are taken. Every key
//! is required but a word's `route` or `channel`, which its meaning decides,
//! a route's `wake`, `contract` and `announcements`,
//! `bus.ca_file` and the five `speech.notice_*`, each absent saying what it
//! says at [`RouteArgs`], [`BusArgs`] and [`Notices`]; a key a section does
//! not have is refused by the statement, naming its path. The gate's
//! `notice_failed_wake` is no key: [`crate::build`] sets it from whether
//! `[speech]` states what is said for a failed wake, so the turn and its
//! notice cannot disagree.
//!
//! **Clocks.** `turn.quiet_frames` and `turn.listen_wait_frames` are frames
//! of the captured stream's clock; `turn.response_wait_ms`, `turn.continuation_wait_s`,
//! `turn.audible_wait_ms`, `turn.interruption_wait_s` and
//! `bus.first_attach_ms` and `alerts.repeat_after_ms` are durations on the
//! host's monotonic clock; `turn.lifetime_s` and `turn.max_lifetime_s` are
//! durations compared with a difference of the bus server's and this host's
//! wall clocks; a
//! gain, a threshold, a byte count and a name are on no clock. The front
//! end's and the wake scoring's keys are on the clocks their readers state.

use std::time::Duration;

use ::settings::{Section, Statement, quoted};
use aec_beams_front_end::{PipelineArgs, holds_user_information};
use brain_codec::LevelAdmission;
use brain_link::{InvalidLifetimes, Lifetimes, RouteChannels};
use bus_attachment::{Params, ParamsError};
use line_series::Limits;
use turn_lines::Detail;
use wake_scoring_front_end::{DecideArgs, ListenArgs, TranscribeArgs, WakeArgs, WakeConfig};

/// The turn's figures, `[turn]`'s keys with `[own_playback]`'s. The
/// ledger refuses a zero wait or count when the pipeline is built; the
/// reader refuses a zero `listen_wait_frames`.
///
/// **Clocks.** `quiet_frames`, `listen_wait_frames` and `speech`'s
/// `sustain.frames` are frames of the captured stream's clock; the four
/// waits are durations on the host's monotonic clock; `lifetimes` are
/// durations compared with a difference of the bus server's and this host's
/// wall clocks.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnArgs {
    pub room: String,
    pub response_wait: Duration,
    /// Whole seconds.
    pub continuation_wait: Duration,
    pub quiet_frames: u64,
    pub audible_wait: Duration,
    /// Whole seconds.
    pub interruption_wait: Duration,
    /// How long a window opened by a request to listen, after a reply or an
    /// announcement that asked for it, waits for speech to begin; above
    /// zero.
    pub listen_wait_frames: u64,
    /// How old a reply or an announcement may be when the pod acts on it:
    /// `lifetime_s` where its `<lifetime/>` marker says nothing, whole
    /// seconds above zero, and `max_lifetime_s` the most a marker is
    /// honoured for, whole seconds not below `lifetime_s` and not above
    /// `u32::MAX`.
    pub lifetimes: Lifetimes,
    /// What the device does with sound heard over its own playback.
    pub own_playback: own_playback::Mode,
    /// `own_playback.speech`, `speech_threshold` and
    /// `speech_sustain_frames`: what sustained speech over a reply that
    /// carries no `<barge/>` mark does, and the rule's figures. Barge and
    /// the pipeline refuse a figure out of range when the pipeline is built.
    pub speech: barge::Speech,
}

/// One route: its name and its channels. The link's table refuses a name
/// or a channel it cannot carry when the pipeline is built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteArgs {
    pub name: String,
    pub channels: RouteChannels,
}

/// Where and as whom the process attaches to the bus.
///
/// **Clocks.** `first_attach` is a duration on the host's monotonic clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusArgs {
    pub url: String,
    /// UTF-8, so `turn_pipeline_started` names it.
    pub token_file: String,
    pub ident: String,
    pub first_attach: Duration,
    /// UTF-8, likewise.
    pub ca_file: Option<String>,
}

impl BusArgs {
    /// The attachment's parameters, the token and the certificates read
    /// from their files by [`Params::from_files`]. Nothing is dialled.
    pub fn params(&self) -> Result<Params, ParamsError> {
        Params::from_files(
            self.url.clone(),
            self.token_file.as_ref(),
            self.ident.clone(),
            self.ca_file.as_deref().map(AsRef::as_ref),
            self.first_attach,
        )
    }
}

/// What is said for each notice the turn ledger asks for; `None` says
/// nothing for it. Each given text has something besides white space.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Notices {
    pub unsent: Option<String>,
    pub unanswered: Option<String>,
    pub unfinished: Option<String>,
    /// What is said for a wake whose transcription failed. Stated, the gate
    /// makes such a wake a turn; `None`, the gate declines it.
    pub untranscribed: Option<Untranscribed>,
}

/// What is said for a wake whose transcription failed: `speech.
/// notice_untranscribed` or `speech.notice_untranscribed_clip`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Untranscribed {
    /// A text, said through the synthesiser; it has something besides white
    /// space.
    Text(String),
    /// The path of a WAV file, not empty, played as it is. The reader opens
    /// nothing; [`Notices::load`] reads it.
    Clip(String),
}

/// The speech service and the notices. The service's client refuses what it
/// cannot take when its caller builds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechArgs {
    pub url: String,
    pub model: String,
    pub voice: String,
    pub notices: Notices,
}

/// The turn record's detail and its series' limits, and the checkpoints
/// taken beside it.
///
/// **Clocks.** `checkpoint_every_frames` is frames of the captured stream's
/// clock; the sizes are on no clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordArgs {
    pub detail: Detail,
    pub limits: Limits,
    /// The frames between two checkpoints, above zero.
    pub checkpoint_every_frames: u64,
    /// The bytes the checkpoint files are kept under, above zero.
    pub checkpoint_budget_bytes: u64,
}

/// How often the process's troubles are alerted.
///
/// **Clocks.** `repeat_after` is a duration on the host's monotonic clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertArgs {
    /// The least time between two alerts of one kind; zero alerts every
    /// trouble.
    pub repeat_after: Duration,
}

/// A live turn pipeline's configuration and the services around it: what
/// [`Settings::read`] reads out of a statement.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub front: PipelineArgs,
    /// One word or more; each word's phrase holds a letter or a digit.
    pub wake: WakeArgs,
    pub deciding: DecideArgs,
    pub listening: ListenArgs,
    pub transcribing: TranscribeArgs,
    /// The gate's figures; `notice_failed_wake` is not read, [`crate::build`]
    /// setting it from `speech`.
    pub gate: transcript_gate::Figures,
    pub turn: TurnArgs,
    /// One route or more, in the order stated.
    pub routes: Vec<RouteArgs>,
    pub bus: BusArgs,
    pub speech: SpeechArgs,
    /// The volume state at start, as `reply_volume` accepts it. On no clock.
    pub volume: reply_volume::Config,
    /// `[volume]`'s `room_mic`: the array microphone the room's level is
    /// read from. [`build`](crate::build) refuses one not below
    /// `front_end.array_mics`.
    pub room_mic: usize,
    pub record: RecordArgs,
    pub alerts: AlertArgs,
}

impl Settings {
    /// Every section a live turn pipeline runs, read. `Err` names the
    /// section missing or the key at fault, in the order `[front_end]`, the
    /// wake scoring's sections, `[transcription]`, `[gate]`,
    /// `[own_playback]`, `[turn]`, `[[route]]`, `[bus]`, `[speech]`,
    /// `[volume]`, `[turn_record]`, `[alerts]`; no route is refused. The
    /// caller calls [`Statement::finish`] after its own sections. The
    /// pipeline and the clients refuse what they cannot take when they are
    /// built: a name stated twice, a channel stated twice and a word's route
    /// that no route names among them.
    pub fn read(statement: &mut Statement) -> Result<Settings, String> {
        let front = aec_beams_front_end::read_pipeline(statement)?;
        let WakeConfig {
            scoring,
            deciding,
            listening,
        } = wake_scoring_front_end::read(statement)?.ok_or("[wake] is required")?;
        let deciding = deciding.ok_or("[deciding] is required")?;
        let listening = listening.ok_or("[listening] is required")?;
        let transcribing = wake_scoring_front_end::read_transcribing(statement, true)?
            .ok_or("[transcription] is required")?;
        let gate = statement.section("gate", read_gate)?;
        let (own_playback, speech) = statement.section("own_playback", read_own_playback)?;
        let turn = statement.section("turn", |turn| read_turn(turn, own_playback, speech))?;
        let routes = statement.sections("route", read_route)?;
        if routes.is_empty() {
            return Err("[[route]] states no route: one or more is attached".to_owned());
        }
        let bus = statement.section("bus", read_bus)?;
        let speech = statement.section("speech", read_speech)?;
        let (volume, room_mic) = statement.section("volume", read_volume)?;
        Ok(Settings {
            front,
            wake: scoring,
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
            record: statement.section("turn_record", read_record)?,
            alerts: statement.section("alerts", read_alerts)?,
        })
    }
}

/// `[gate]`: `no_speech_max`, a number, and `avg_logprob_min`, `"none"` or
/// a number. The gate refuses a figure out of its range when the pipeline
/// is built. `notice_failed_wake` is no key: it is false here, and
/// [`crate::build`] sets it from `[speech]`.
fn read_gate(gate: &mut Section) -> Result<transcript_gate::Figures, String> {
    Ok(transcript_gate::Figures {
        no_speech_max: gate.finite("no_speech_max")?,
        avg_logprob_min: gate.finite_or_none("avg_logprob_min")?,
        notice_failed_wake: false,
    })
}

/// `[own_playback]`: `mode`, `wake` or `mute`; `speech`, `off` or `cut`;
/// `speech_threshold`, a finite number; `speech_sustain_frames`, a whole
/// number. Barge and the pipeline refuse a figure out of range, or `cut`
/// under `mute`, when the pipeline is built.
fn read_own_playback(own: &mut Section) -> Result<(own_playback::Mode, barge::Speech), String> {
    let mode = own.text("mode")?;
    let mode = mode
        .parse::<own_playback::Mode>()
        .map_err(|e| format!("{} {} is {e}", own.name("mode"), quoted(&mode)))?;
    let unmarked = own.text("speech")?;
    let unmarked = unmarked
        .parse::<brain_codec::BargeSpeech>()
        .map_err(|e| format!("{} {e}", own.name("speech")))?;
    let sustain = barge::Sustain {
        threshold: own.finite("speech_threshold")?,
        frames: own.count("speech_sustain_frames")?,
    };
    Ok((mode, barge::Speech { unmarked, sustain }))
}

/// `[turn]`: `room`, not empty, then the waits in milliseconds and whole
/// seconds, the quiet frames and the two lifetimes, with `[own_playback]`'s.
fn read_turn(
    turn: &mut Section,
    own_playback: own_playback::Mode,
    speech: barge::Speech,
) -> Result<TurnArgs, String> {
    let room = turn.text("room")?;
    if room.is_empty() {
        return Err(format!("{} is empty", turn.name("room")));
    }
    Ok(TurnArgs {
        room,
        response_wait: Duration::from_millis(turn.count("response_wait_ms")?),
        continuation_wait: Duration::from_secs(turn.count("continuation_wait_s")?),
        quiet_frames: turn.count("quiet_frames")?,
        audible_wait: Duration::from_millis(turn.count("audible_wait_ms")?),
        interruption_wait: Duration::from_secs(turn.count("interruption_wait_s")?),
        listen_wait_frames: turn.count_above_zero("listen_wait_frames")?,
        lifetimes: read_lifetimes(turn)?,
        own_playback,
        speech,
    })
}

/// `turn.lifetime_s`, above zero, and `turn.max_lifetime_s`, not below it
/// and not above `Lifetimes::LONGEST`.
fn read_lifetimes(turn: &mut Section) -> Result<Lifetimes, String> {
    let default = turn.count_above_zero("lifetime_s")?;
    let most: u64 = turn.count("max_lifetime_s")?;
    Lifetimes::new(Duration::from_secs(default), Duration::from_secs(most)).map_err(|e| match e {
        InvalidLifetimes::Zero | InvalidLifetimes::DefaultAboveMost => format!(
            "{} {most} is below {} {default}",
            turn.name("max_lifetime_s"),
            turn.name("lifetime_s")
        ),
        InvalidLifetimes::AboveLongest => format!(
            "{} {most} is above {}",
            turn.name("max_lifetime_s"),
            Lifetimes::LONGEST.as_secs()
        ),
    })
}

/// One `[[route]]`: `name`, `utterances` and `replies`, and `wake`,
/// `contract` and `announcements` where stated. The link's table refuses a
/// channel it cannot carry when the pipeline is built.
fn read_route(route: &mut Section) -> Result<RouteArgs, String> {
    Ok(RouteArgs {
        name: route.text("name")?,
        channels: RouteChannels {
            utterances: route.text("utterances")?,
            replies: route.text("replies")?,
            wake: route.optional_text("wake")?,
            contract: route.optional_text("contract")?,
            announcements: route.optional_text("announcements")?,
        },
    })
}

/// `[bus]`: `url`, `token_file` and `ident`, none empty, `ca_file` where
/// stated and not empty, a URL whose authority holds no user information,
/// then `first_attach_ms`. Neither file is read.
fn read_bus(bus: &mut Section) -> Result<BusArgs, String> {
    let url = bus.text("url")?;
    let token_file = bus.text("token_file")?;
    let ident = bus.text("ident")?;
    let ca_file = bus.optional_text("ca_file")?;
    for (key, value) in [
        ("url", &url),
        ("token_file", &token_file),
        ("ident", &ident),
    ] {
        if value.is_empty() {
            return Err(format!("{} is empty", bus.name(key)));
        }
    }
    if ca_file.as_deref() == Some("") {
        return Err(format!("{} is empty", bus.name("ca_file")));
    }
    if holds_user_information(&url) {
        return Err(format!(
            "{} holds user information, which is not taken: the bus's credential is {}",
            bus.name("url"),
            bus.name("token_file")
        ));
    }
    Ok(BusArgs {
        url,
        token_file,
        ident,
        first_attach: Duration::from_millis(bus.count("first_attach_ms")?),
        ca_file,
    })
}

/// `[speech]`: `url`, whose authority holds no user information, `model`
/// and `voice`, and each notice where stated: a text with something besides
/// white space, and `notice_untranscribed_clip` a path, not empty, which is
/// not opened. `notice_untranscribed` and `notice_untranscribed_clip` are
/// not both stated. The service's client refuses what it cannot take when
/// its caller builds it.
fn read_speech(speech: &mut Section) -> Result<SpeechArgs, String> {
    let url = speech.text("url")?;
    if holds_user_information(&url) {
        return Err(format!(
            "{} holds user information, which is not taken",
            speech.name("url")
        ));
    }
    let model = speech.text("model")?;
    let voice = speech.text("voice")?;
    let mut notice = |key: &str| match speech.optional_text(key)? {
        Some(text) if text.trim().is_empty() => Err(format!(
            "{} has nothing but white space to say",
            speech.name(key)
        )),
        text => Ok(text),
    };
    let unsent = notice("notice_unsent")?;
    let unanswered = notice("notice_unanswered")?;
    let unfinished = notice("notice_unfinished")?;
    let text = notice("notice_untranscribed")?;
    let clip = speech.optional_text("notice_untranscribed_clip")?;
    let untranscribed = match (text, clip) {
        (Some(_), Some(_)) => {
            return Err(format!(
                "{} and {} are both stated: one is said",
                speech.name("notice_untranscribed"),
                speech.name("notice_untranscribed_clip")
            ));
        }
        (_, Some(path)) if path.is_empty() => {
            return Err(format!(
                "{} is empty",
                speech.name("notice_untranscribed_clip")
            ));
        }
        (Some(text), None) => Some(Untranscribed::Text(text)),
        (None, Some(path)) => Some(Untranscribed::Clip(path)),
        (None, None) => None,
    };
    let notices = Notices {
        unsent,
        unanswered,
        unfinished,
        untranscribed,
    };
    Ok(SpeechArgs {
        url,
        model,
        voice,
        notices,
    })
}

/// `[volume]`, read into the volume state's configuration and the room's
/// microphone: `room_mic`, a count; `auto`; `auto_source`, `"raw_mic"` or
/// `"any"`; the seven figures; then the state's own checks.
fn read_volume(volume: &mut Section) -> Result<(reply_volume::Config, usize), String> {
    let room_mic: usize = volume.count("room_mic")?;
    let enabled = volume.flag("auto")?;
    let source = volume.text("auto_source")?;
    let level_source = match source.as_str() {
        "raw_mic" => LevelAdmission::RawMic,
        "any" => LevelAdmission::Any,
        _ => {
            return Err(format!(
                "{} {} is not raw_mic or any",
                volume.name("auto_source"),
                quoted(&source)
            ));
        }
    };
    let config = reply_volume::Config {
        bounds: reply_volume::Bounds {
            min_db: volume.finite("min_db")?,
            max_db: volume.finite("max_db")?,
        },
        held_db: volume.finite("db")?,
        auto: reply_volume::AutoPolicy {
            enabled,
            level_source,
            k_ambient: volume.finite("k_ambient")?,
            ambient_ref_dbfs: volume.finite("ambient_ref_dbfs")?,
            min_db: volume.finite("auto_min_db")?,
            max_db: volume.finite("auto_max_db")?,
        },
    };
    reply_volume::Volume::new(config).map_err(|refused| format!("[volume]: {refused}"))?;
    Ok((config, room_mic))
}

/// `[turn_record]`: `detail`, `"decisions"` or `"everything"`, then the two
/// sizes, which must make a series, then the checkpoints' interval and
/// budget, each a count above zero.
fn read_record(record: &mut Section) -> Result<RecordArgs, String> {
    let detail = record.text("detail")?;
    let detail = match detail.as_str() {
        "decisions" => Detail::Decisions,
        "everything" => Detail::Everything,
        _ => {
            return Err(format!(
                "{} {} is not decisions or everything",
                record.name("detail"),
                quoted(&detail)
            ));
        }
    };
    let budget = record.count("budget_bytes")?;
    let file = record.count("file_bytes")?;
    let limits = Limits::new(file, budget).map_err(|e| {
        format!(
            "{} {file} {} {budget}: {e}",
            record.name("file_bytes"),
            record.name("budget_bytes")
        )
    })?;
    let checkpoint_every_frames = record.count_above_zero("checkpoint_every_frames")?;
    let checkpoint_budget_bytes = record.count_above_zero("checkpoint_budget_bytes")?;
    Ok(RecordArgs {
        detail,
        limits,
        checkpoint_every_frames,
        checkpoint_budget_bytes,
    })
}

/// `[alerts]`: `repeat_after_ms`, a whole number of milliseconds, zero
/// taken.
fn read_alerts(alerts: &mut Section) -> Result<AlertArgs, String> {
    Ok(AlertArgs {
        repeat_after: Duration::from_millis(alerts.count("repeat_after_ms")?),
    })
}

#[cfg(test)]
mod tests {
    use statement_text::{added, cut, restated, without};
    use wake_scoring_front_end::{MeaningArg, PhraseAs, WordArgs};

    use super::*;

    /// Every section a live turn pipeline runs, as the bench runs it.
    const WHOLE: &str = r#"
[front_end]
cancelled_stream_key = 8
beams_stream_key = 9
canceller_partitions = 16
canceller_drift = 0.99999
array_mics = 4
array_spacing_frames = 1.54
beam_angles_deg = [30, 90, 150]
retain_frames = 96000
reference_block_frames = 256
reference_floor = 1e-6

[wake]
gain_db = 20
mic = 0

[[word]]
name = "hey_jarvis"
model = "heads/hey_jarvis_v0.1.onnx"
phrase = "hey jarvis"
threshold = 0.5
meaning = "address"
route = "assistant"
level_floor_db = "none"

[deciding]
saying_frames = 9600
source = 3

[listening]
gain_db = -6
wake_tail_frames = 8000
command_wait_frames = 32000
end_silence_frames = 19968

[transcription]
url = "http://127.0.0.1:8000"
model = "Systran/faster-whisper-small"
wake_phrase = "prompt"

[gate]
no_speech_max = 0.5
avg_logprob_min = "none"

[turn]
room = "kitchen"
response_wait_ms = 8000
continuation_wait_s = 12
quiet_frames = 8000
audible_wait_ms = 3000
interruption_wait_s = 30
listen_wait_frames = 128000
lifetime_s = 30
max_lifetime_s = 300

[own_playback]
mode = "wake"
speech = "off"
speech_threshold = 0.6
speech_sustain_frames = 4096

[[route]]
name = "assistant"
utterances = "pod.u"
replies = "pod.r"

[bus]
url = "ws://127.0.0.1:9/a"
token_file = "/run/token"
ident = "flex-1"
first_attach_ms = 5000

[speech]
url = "http://127.0.0.1:8000"
model = "kokoro"
voice = "af_heart"

[volume]
db = -6
min_db = -30
max_db = 6
room_mic = 0
auto = false
auto_source = "raw_mic"
k_ambient = 0.5
ambient_ref_dbfs = -50
auto_min_db = -6
auto_max_db = 6

[turn_record]
detail = "everything"
budget_bytes = 1048576
file_bytes = 65536
checkpoint_every_frames = 960000
checkpoint_budget_bytes = 4194304

[alerts]
repeat_after_ms = 900000
"#;

    /// The headers of the turn's own sections, as `WHOLE` states them.
    const OWN: [&str; 9] = [
        "[gate]",
        "[turn]",
        "[own_playback]",
        "[[route]]",
        "[bus]",
        "[speech]",
        "[volume]",
        "[turn_record]",
        "[alerts]",
    ];

    /// The settings read out of `text` as a process reads them, every
    /// section taken.
    fn settings(text: &str) -> Result<Settings, String> {
        let mut statement = Statement::parse(text)?;
        let settings = Settings::read(&mut statement)?;
        statement.finish()?;
        Ok(settings)
    }

    fn with(header: &str, key: &str, value: &str) -> Result<Settings, String> {
        settings(&restated(WHOLE, header, key, value))
    }

    #[test]
    fn every_section_is_read_into_the_settings() {
        assert_eq!(
            settings(WHOLE).unwrap(),
            Settings {
                front: PipelineArgs {
                    cancelled_stream_key: 8,
                    beams_stream_key: 9,
                    canceller_partitions: 16,
                    canceller_drift: 0.99999,
                    array_mics: 4,
                    array_spacing_frames: 1.54,
                    beam_angles_deg: vec![30.0, 90.0, 150.0],
                    retain_frames: 96_000,
                    reference_block_frames: 256,
                    reference_floor: 1e-6,
                },
                wake: WakeArgs {
                    words: vec![WordArgs {
                        name: "hey_jarvis".to_owned(),
                        model: "heads/hey_jarvis_v0.1.onnx".to_owned(),
                        threshold: 0.5,
                        meaning: MeaningArg::Address("assistant".to_owned()),
                        level_floor_db: None,
                        phrase: "hey jarvis".to_owned(),
                    }],
                    gain_db: 20.0,
                    mic: 0,
                },
                deciding: DecideArgs {
                    saying_frames: 9_600,
                    source: 3,
                },
                listening: ListenArgs {
                    gain_db: -6.0,
                    wake_tail_frames: 8_000,
                    command_wait_frames: 32_000,
                    end_silence_frames: 19_968,
                },
                transcribing: TranscribeArgs {
                    url: "http://127.0.0.1:8000".to_owned(),
                    model: "Systran/faster-whisper-small".to_owned(),
                    language: None,
                    wake_phrase: PhraseAs::Prompt,
                },
                gate: transcript_gate::Figures {
                    no_speech_max: 0.5,
                    avg_logprob_min: None,
                    notice_failed_wake: false,
                },
                turn: TurnArgs {
                    room: "kitchen".to_owned(),
                    response_wait: Duration::from_secs(8),
                    continuation_wait: Duration::from_secs(12),
                    quiet_frames: 8_000,
                    audible_wait: Duration::from_secs(3),
                    interruption_wait: Duration::from_secs(30),
                    listen_wait_frames: 128_000,
                    lifetimes: Lifetimes::new(Duration::from_secs(30), Duration::from_secs(300))
                        .unwrap(),
                    own_playback: own_playback::Mode::Wake,
                    speech: barge::Speech {
                        unmarked: brain_codec::BargeSpeech::Off,
                        sustain: barge::Sustain::PORTED,
                    },
                },
                routes: vec![RouteArgs {
                    name: "assistant".to_owned(),
                    channels: RouteChannels {
                        utterances: "pod.u".to_owned(),
                        replies: "pod.r".to_owned(),
                        wake: None,
                        contract: None,
                        announcements: None,
                    },
                }],
                bus: BusArgs {
                    url: "ws://127.0.0.1:9/a".to_owned(),
                    token_file: "/run/token".to_owned(),
                    ident: "flex-1".to_owned(),
                    first_attach: Duration::from_secs(5),
                    ca_file: None,
                },
                speech: SpeechArgs {
                    url: "http://127.0.0.1:8000".to_owned(),
                    model: "kokoro".to_owned(),
                    voice: "af_heart".to_owned(),
                    notices: Notices::default(),
                },
                volume: reply_volume::Config {
                    bounds: reply_volume::Bounds {
                        min_db: -30.0,
                        max_db: 6.0,
                    },
                    held_db: -6.0,
                    auto: reply_volume::AutoPolicy {
                        enabled: false,
                        level_source: LevelAdmission::RawMic,
                        k_ambient: 0.5,
                        ambient_ref_dbfs: -50.0,
                        min_db: -6.0,
                        max_db: 6.0,
                    },
                },
                room_mic: 0,
                record: RecordArgs {
                    detail: Detail::Everything,
                    limits: Limits::new(65_536, 1_048_576).unwrap(),
                    checkpoint_every_frames: 960_000,
                    checkpoint_budget_bytes: 4_194_304,
                },
                alerts: AlertArgs {
                    repeat_after: Duration::from_secs(900),
                },
            }
        );
    }

    #[test]
    fn the_gate_takes_a_figure_and_none_or_a_floor() {
        let floor = with("[gate]", "avg_logprob_min", "-1.5").unwrap();
        assert_eq!(floor.gate.avg_logprob_min, Some(-1.5));
        for (key, value, why) in [
            (
                "no_speech_max",
                "nan",
                "gate.no_speech_max nan is not a finite number",
            ),
            (
                "avg_logprob_min",
                "\"low\"",
                "gate.avg_logprob_min \"low\" is not \"none\" or a finite number",
            ),
            (
                "avg_logprob_min",
                "-1e300",
                "gate.avg_logprob_min -1e300 is not \"none\" or a finite number",
            ),
        ] {
            assert_eq!(with("[gate]", key, value).unwrap_err(), why);
        }
    }

    #[test]
    fn the_two_lifetimes_are_required_and_may_be_equal() {
        for key in ["lifetime_s", "max_lifetime_s"] {
            let without: String = WHOLE
                .lines()
                .filter(|line| !line.starts_with(&format!("{key} = ")))
                .map(|line| format!("{line}\n"))
                .collect();
            assert_eq!(
                settings(&without).unwrap_err(),
                format!("turn.{key} is required")
            );
        }
        let equal = with("[turn]", "max_lifetime_s", "30").unwrap();
        assert_eq!(equal.turn.lifetimes.most(), Duration::from_secs(30));
        let longest = with("[turn]", "max_lifetime_s", "4294967295").unwrap();
        assert_eq!(longest.turn.lifetimes.most(), Lifetimes::LONGEST);
    }

    #[test]
    fn the_turn_s_waits_are_milliseconds_and_whole_seconds() {
        let zero = with("[turn]", "continuation_wait_s", "0").unwrap();
        assert_eq!(zero.turn.continuation_wait, Duration::ZERO);
        for (name, mode) in [
            ("\"wake\"", own_playback::Mode::Wake),
            ("\"mute\"", own_playback::Mode::Mute),
        ] {
            let read = with("[own_playback]", "mode", name).unwrap();
            assert_eq!(read.turn.own_playback, mode);
        }
        for (header, key, value, why) in [
            ("[turn]", "room", "\"\"", "turn.room is empty"),
            (
                "[turn]",
                "continuation_wait_s",
                "1.5",
                "turn.continuation_wait_s 1.5 is not a whole number",
            ),
            (
                "[turn]",
                "response_wait_ms",
                "\"8s\"",
                "turn.response_wait_ms \"8s\" is not a whole number",
            ),
            (
                "[turn]",
                "interruption_wait_s",
                "0.5",
                "turn.interruption_wait_s 0.5 is not a whole number",
            ),
            (
                "[turn]",
                "listen_wait_frames",
                "0",
                "turn.listen_wait_frames 0 is not above zero",
            ),
            (
                "[turn]",
                "lifetime_s",
                "0",
                "turn.lifetime_s 0 is not above zero",
            ),
            (
                "[turn]",
                "max_lifetime_s",
                "29",
                "turn.max_lifetime_s 29 is below turn.lifetime_s 30",
            ),
            (
                "[turn]",
                "max_lifetime_s",
                "0",
                "turn.max_lifetime_s 0 is below turn.lifetime_s 30",
            ),
            (
                "[turn]",
                "max_lifetime_s",
                "4294967296",
                "turn.max_lifetime_s 4294967296 is above 4294967295",
            ),
            (
                "[turn]",
                "lifetime_s",
                "1.5",
                "turn.lifetime_s 1.5 is not a whole number",
            ),
            (
                "[turn]",
                "listen_wait_frames",
                "-1",
                "turn.listen_wait_frames -1 is not a whole number that fits u64",
            ),
            (
                "[[word]]",
                "phrase",
                "\" ,!\"",
                "word[0].phrase \" ,!\" holds no letter or digit",
            ),
            (
                "[[word]]",
                "phrase",
                "\"\"",
                "word[0].phrase \"\" holds no letter or digit",
            ),
            (
                "[own_playback]",
                "mode",
                "\"speech\"",
                "own_playback.mode \"speech\" is not wake or mute",
            ),
            (
                "[own_playback]",
                "mode",
                "\"Mute\"",
                "own_playback.mode \"Mute\" is not wake or mute",
            ),
        ] {
            assert_eq!(with(header, key, value).unwrap_err(), why);
        }
    }

    #[test]
    fn the_speech_rule_is_off_or_cut_with_a_threshold_and_a_length() {
        let cut = with("[own_playback]", "speech", "\"cut\"").unwrap();
        assert_eq!(cut.turn.speech.unmarked, brain_codec::BargeSpeech::Cut);
        let read = with("[own_playback]", "speech_threshold", "0.75").unwrap();
        assert_eq!(read.turn.speech.sustain.threshold, 0.75);
        let read = with("[own_playback]", "speech_sustain_frames", "2048").unwrap();
        assert_eq!(read.turn.speech.sustain.frames, 2_048);
        for (key, value, why) in [
            (
                "speech",
                "\"wake\"",
                "own_playback.speech \"wake\" is neither \"off\" nor \"cut\"",
            ),
            (
                "speech",
                "\"Cut\"",
                "own_playback.speech \"Cut\" is neither \"off\" nor \"cut\"",
            ),
            (
                "speech_threshold",
                "nan",
                "own_playback.speech_threshold nan is not a finite number",
            ),
            (
                "speech_threshold",
                "\"high\"",
                "own_playback.speech_threshold \"high\" is not a finite number",
            ),
            (
                "speech_sustain_frames",
                "1.5",
                "own_playback.speech_sustain_frames 1.5 is not a whole number",
            ),
            (
                "speech_sustain_frames",
                "-1",
                "own_playback.speech_sustain_frames -1 is not a whole number that fits u64",
            ),
        ] {
            assert_eq!(with("[own_playback]", key, value).unwrap_err(), why);
        }
    }

    #[test]
    fn a_route_s_optional_channels_are_none_when_not_stated() {
        let route = settings(WHOLE).unwrap().routes.remove(0);
        assert_eq!(
            (
                route.channels.wake,
                route.channels.contract,
                route.channels.announcements
            ),
            (None, None, None)
        );
        let all = added(
            &added(
                &added(WHOLE, "[[route]]", "wake = \"pod.w\""),
                "[[route]]",
                "contract = \"pod.c\"",
            ),
            "[[route]]",
            "announcements = \"pod.a\"",
        );
        let all = settings(&all).unwrap().routes.remove(0);
        assert_eq!(all.channels.wake.as_deref(), Some("pod.w"));
        assert_eq!(all.channels.contract.as_deref(), Some("pod.c"));
        assert_eq!(all.channels.announcements.as_deref(), Some("pod.a"));
    }

    #[test]
    fn one_route_or_more_is_attached() {
        assert_eq!(
            settings(&cut(WHOLE, "[[route]]")).unwrap_err(),
            "[[route]] states no route: one or more is attached"
        );
        let second = "[[route]]\nname = \"radio\"\nutterances = \"r.u\"\nreplies = \"r.r\"\n";
        let two = settings(&format!("{WHOLE}\n{second}")).unwrap();
        assert_eq!(
            two.routes
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            ["assistant", "radio"]
        );
        assert_eq!(two.routes[1].channels.replies, "r.r");
        assert_eq!(
            settings(&format!("{WHOLE}\n{}", second.replace("replies", "replys"))).unwrap_err(),
            "route[1].replies is required"
        );
    }

    #[test]
    fn one_word_or_more_is_read_and_each_phrase_holds_a_word() {
        let address = "[[word]]\nname = \"alexa\"\nmodel = \"heads/alexa_v0.1.onnx\"\n\
                       phrase = \"alexa\"\nthreshold = 0.5\nmeaning = \"address\"\n\
                       route = \"radio\"\nlevel_floor_db = \"none\"\n";
        let command = "[[word]]\nname = \"hey_mycroft\"\nmodel = \"heads/alexa_v0.1.onnx\"\n\
                       phrase = \"hey mycroft\"\nthreshold = 0.5\nmeaning = \"command\"\n\
                       channel = \"pod.lights_off\"\nlevel_floor_db = \"none\"\n";
        let three = settings(&format!("{WHOLE}\n{address}\n{command}")).unwrap();
        let words = &three.wake.words;
        assert_eq!(
            words.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(),
            ["hey_jarvis", "alexa", "hey_mycroft"]
        );
        assert_eq!(words[1].meaning, MeaningArg::Address("radio".to_owned()));
        assert_eq!(
            words[2].meaning,
            MeaningArg::Command("pod.lights_off".to_owned())
        );
        assert_eq!(words[2].phrase, "hey mycroft");
        assert_eq!(words[2].model, "heads/alexa_v0.1.onnx");
        let mute = command.replace("\"hey mycroft\"", "\"?\"");
        assert_eq!(
            settings(&format!("{WHOLE}\n{address}\n{mute}")).unwrap_err(),
            "word[2].phrase \"?\" holds no letter or digit"
        );
    }

    #[test]
    fn the_bus_s_files_are_named_and_not_read() {
        let ca = settings(&added(WHOLE, "[bus]", "ca_file = \"/etc/ca.pem\"")).unwrap();
        assert_eq!(ca.bus.ca_file.as_deref(), Some("/etc/ca.pem"));
        assert_eq!(
            with("[bus]", "first_attach_ms", "-1").unwrap_err(),
            "bus.first_attach_ms -1 is not a whole number that fits u64"
        );
        assert_eq!(
            with("[bus]", "token_file", "\"\"").unwrap_err(),
            "bus.token_file is empty"
        );
        assert_eq!(
            settings(&added(WHOLE, "[bus]", "ca_file = \"\"")).unwrap_err(),
            "bus.ca_file is empty"
        );
        for url in ["ws://owner:secret@127.0.0.1:9/a", "wss://owner@bus.test/a"] {
            assert_eq!(
                with("[bus]", "url", &format!("{url:?}")).unwrap_err(),
                "bus.url holds user information, which is not taken: the bus's credential \
                 is bus.token_file"
            );
        }
        with("[bus]", "url", "\"ws://127.0.0.1:9/a@b\"").unwrap();
    }

    #[test]
    fn a_notice_says_something() {
        let unsent = settings(&added(WHOLE, "[speech]", "notice_unsent = \"Not sent.\"")).unwrap();
        assert_eq!(
            unsent.speech.notices,
            Notices {
                unsent: Some("Not sent.".to_owned()),
                unanswered: None,
                unfinished: None,
                untranscribed: None,
            }
        );
        assert_eq!(
            settings(&added(WHOLE, "[speech]", "notice_unfinished = \" \\t\"")).unwrap_err(),
            "speech.notice_unfinished has nothing but white space to say"
        );
        for url in [
            "http://owner:secret@127.0.0.1:8000",
            "http://owner@127.0.0.1:8000/v1",
        ] {
            assert_eq!(
                with("[speech]", "url", &format!("{url:?}")).unwrap_err(),
                "speech.url holds user information, which is not taken"
            );
        }
        with("[speech]", "url", "\"http://127.0.0.1:8000/a@b\"").unwrap();
    }

    #[test]
    fn a_failed_wake_s_notice_is_a_text_or_a_clip() {
        for (key, value, untranscribed) in [
            (
                "notice_untranscribed",
                "\"I could not hear that.\"",
                Untranscribed::Text("I could not hear that.".to_owned()),
            ),
            (
                "notice_untranscribed_clip",
                "\"/srv/could-not-hear.wav\"",
                Untranscribed::Clip("/srv/could-not-hear.wav".to_owned()),
            ),
        ] {
            let read = settings(&added(WHOLE, "[speech]", &format!("{key} = {value}"))).unwrap();
            assert_eq!(read.speech.notices.untranscribed, Some(untranscribed));
            assert!(!read.gate.notice_failed_wake, "{key}");
        }
        let both = added(
            &added(WHOLE, "[speech]", "notice_untranscribed = \"Again?\""),
            "[speech]",
            "notice_untranscribed_clip = \"/srv/a.wav\"",
        );
        for (text, why) in [
            (
                both,
                "speech.notice_untranscribed and speech.notice_untranscribed_clip are both \
                 stated: one is said",
            ),
            (
                added(WHOLE, "[speech]", "notice_untranscribed_clip = \"\""),
                "speech.notice_untranscribed_clip is empty",
            ),
            (
                added(WHOLE, "[speech]", "notice_untranscribed = \"  \""),
                "speech.notice_untranscribed has nothing but white space to say",
            ),
        ] {
            assert_eq!(settings(&text).unwrap_err(), why);
        }
    }

    #[test]
    fn the_volume_reads_into_the_state_s_configuration() {
        let any = with("[volume]", "auto_source", "\"any\"").unwrap();
        assert_eq!(any.volume.auto.level_source, LevelAdmission::Any);
        let on = with("[volume]", "auto", "true").unwrap();
        assert!(on.volume.auto.enabled);
        let last = with("[volume]", "room_mic", "3").unwrap();
        assert_eq!(last.room_mic, 3);
        for key in [
            "db",
            "min_db",
            "max_db",
            "k_ambient",
            "ambient_ref_dbfs",
            "auto_min_db",
            "auto_max_db",
        ] {
            for value in ["\"loud\"", "inf", "nan"] {
                assert_eq!(
                    with("[volume]", key, value).unwrap_err(),
                    format!("volume.{key} {value} is not a finite number")
                );
            }
        }
        for (key, value, why) in [
            (
                "room_mic",
                "-1",
                "volume.room_mic -1 is not a whole number that fits usize",
            ),
            (
                "auto",
                "\"off\"",
                "volume.auto \"off\" is not true or false",
            ),
            (
                "auto_source",
                "\"beam\"",
                "volume.auto_source \"beam\" is not raw_mic or any",
            ),
            (
                "db",
                "7",
                "[volume]: the standing volume lies outside the volume's bounds",
            ),
            (
                "min_db",
                "10",
                "[volume]: the volume's min_db is above its max_db",
            ),
            (
                "auto_min_db",
                "7",
                "[volume]: the automatic adjustment's min_db is above its max_db",
            ),
            (
                "ambient_ref_dbfs",
                "3",
                "[volume]: the ambient reference lies outside -100 to 0 dBFS",
            ),
        ] {
            assert_eq!(with("[volume]", key, value).unwrap_err(), why);
        }
    }

    #[test]
    fn the_record_s_sizes_must_make_a_series() {
        let decisions = with("[turn_record]", "detail", "\"decisions\"").unwrap();
        assert_eq!(decisions.record.detail, Detail::Decisions);
        assert_eq!(
            with("[turn_record]", "detail", "\"all\"").unwrap_err(),
            "turn_record.detail \"all\" is not decisions or everything"
        );
        assert!(
            with("[turn_record]", "budget_bytes", "65536")
                .unwrap_err()
                .starts_with("turn_record.file_bytes 65536 turn_record.budget_bytes 65536: ")
        );
        let one = with("[turn_record]", "checkpoint_every_frames", "1").unwrap();
        assert_eq!(one.record.checkpoint_every_frames, 1);
        for key in ["checkpoint_every_frames", "checkpoint_budget_bytes"] {
            assert_eq!(
                with("[turn_record]", key, "0").unwrap_err(),
                format!("turn_record.{key} 0 is not above zero")
            );
            assert_eq!(
                with("[turn_record]", key, "-1").unwrap_err(),
                format!("turn_record.{key} -1 is not a whole number that fits u64")
            );
        }
    }

    #[test]
    fn the_alerts_repeat_after_whole_milliseconds() {
        let zero = with("[alerts]", "repeat_after_ms", "0").unwrap();
        assert_eq!(zero.alerts.repeat_after, Duration::ZERO);
        for (value, why) in [
            ("1.5", "alerts.repeat_after_ms 1.5 is not a whole number"),
            (
                "-1",
                "alerts.repeat_after_ms -1 is not a whole number that fits u64",
            ),
        ] {
            assert_eq!(with("[alerts]", "repeat_after_ms", value).unwrap_err(), why);
        }
    }

    #[test]
    fn each_section_is_required() {
        for (header, why) in [
            ("[front_end]", "[front_end] is required"),
            ("[transcription]", "[transcription] is required"),
            ("[gate]", "[gate] is required"),
            ("[turn]", "[turn] is required"),
            ("[own_playback]", "[own_playback] is required"),
            ("[bus]", "[bus] is required"),
            ("[speech]", "[speech] is required"),
            ("[volume]", "[volume] is required"),
            ("[turn_record]", "[turn_record] is required"),
            ("[alerts]", "[alerts] is required"),
        ] {
            assert_eq!(settings(&cut(WHOLE, header)).unwrap_err(), why);
        }
        let chain = cut(&cut(WHOLE, "[transcription]"), "[listening]");
        assert_eq!(settings(&chain).unwrap_err(), "[listening] is required");
        let chain = cut(&chain, "[deciding]");
        assert_eq!(settings(&chain).unwrap_err(), "[deciding] is required");
        let chain = cut(&cut(&chain, "[wake]"), "[[word]]");
        assert_eq!(settings(&chain).unwrap_err(), "[wake] is required");
    }

    #[test]
    fn each_key_of_the_turn_s_own_sections_is_required() {
        for (header, keys) in [
            ("[gate]", &["no_speech_max", "avg_logprob_min"][..]),
            (
                "[turn]",
                &[
                    "room",
                    "response_wait_ms",
                    "continuation_wait_s",
                    "quiet_frames",
                    "audible_wait_ms",
                    "interruption_wait_s",
                    "listen_wait_frames",
                ],
            ),
            (
                "[own_playback]",
                &[
                    "mode",
                    "speech",
                    "speech_threshold",
                    "speech_sustain_frames",
                ],
            ),
            ("[[route]]", &["name", "utterances", "replies"]),
            ("[bus]", &["url", "token_file", "ident", "first_attach_ms"]),
            ("[speech]", &["url", "model", "voice"]),
            (
                "[volume]",
                &[
                    "db",
                    "min_db",
                    "max_db",
                    "room_mic",
                    "auto",
                    "auto_source",
                    "k_ambient",
                    "ambient_ref_dbfs",
                    "auto_min_db",
                    "auto_max_db",
                ],
            ),
            (
                "[turn_record]",
                &[
                    "detail",
                    "budget_bytes",
                    "file_bytes",
                    "checkpoint_every_frames",
                    "checkpoint_budget_bytes",
                ],
            ),
            ("[alerts]", &["repeat_after_ms"]),
        ] {
            let section = header.trim_matches(['[', ']']);
            let section = if section == "route" {
                "route[0]"
            } else {
                section
            };
            for key in keys {
                assert_eq!(
                    settings(&without(WHOLE, header, key)).unwrap_err(),
                    format!("{section}.{key} is required")
                );
            }
        }
    }

    #[test]
    fn a_key_a_section_does_not_have_is_refused() {
        for header in OWN {
            let section = header.trim_matches(['[', ']']);
            let section = if section == "route" {
                "route[0]"
            } else {
                section
            };
            assert_eq!(
                settings(&added(WHOLE, header, "wurd = 1")).unwrap_err(),
                format!("{section}.wurd is not a key this understands")
            );
        }
        assert_eq!(
            settings(&format!("{WHOLE}\n[card]\nname = \"x\"\n")).unwrap_err(),
            "[card] is not a section this process reads"
        );
    }
}
