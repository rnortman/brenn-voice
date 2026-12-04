//! The turn's own command-line flags, in seven groups no other package has:
//! the transcript gate's, the turn's, the route's, the bus's, the speech's,
//! the volume's and the turn record's. For each group: its names in the order a usage
//! states them, its usage text, and a parse of its values into an args
//! struct. A group with optional flags lists them apart and takes each as
//! found or not.
//!
//! Which words are flags and which are values, and whether every required
//! flag is given, is the caller's command line's: each parse is handed one
//! value per required flag in its group's order, and one per optional flag
//! as found. With the front end's ten flags of `aec_beams_front_end` and the
//! wake's, the deciding's, the listening's and the transcribing's of
//! `wake_scoring_front_end`, the seven make [`Settings`], the configuration of
//! a live turn pipeline and the services around it.
//!
//! **Clocks.** `--quiet-frames` is frames of the captured stream's clock;
//! `--response-wait-ms`, `--continuation-wait-s`, `--audible-wait-ms`,
//! `--interruption-wait-s` and `--bus-first-attach-ms` are durations on the
//! host's monotonic clock; a
//! gain, a threshold, a byte count and a name are on no clock.

use std::ffi::OsString;
use std::time::Duration;

use aec_beams_front_end::{PipelineArgs, holds_user_information};
use brain_codec::LevelAdmission;
use brain_link::RouteChannels;
use bus_attachment::{Params, ParamsError};
use flag_words::{COUNT, parse_decimal, parse_finite, texts};
use line_series::Limits;
use turn_lines::Detail;
use wake_scoring_front_end::{DecideArgs, ListenArgs, TranscribeArgs, WakeArgs};

/// The transcript gate's flags, in the order [`GATE_USAGE_FLAGS`] states
/// them and [`parse_gate`] takes their values.
pub const GATE_FLAGS: [&str; 2] = ["--gate-no-speech-max", "--gate-avg-logprob-min"];

/// The gate's flags with the shapes of their values.
pub const GATE_USAGE_FLAGS: &str = "--gate-no-speech-max <F> --gate-avg-logprob-min <none|F>";

/// The turn's flags, in the order [`TURN_USAGE_FLAGS`] states them and
/// [`parse_turn`] takes their values.
pub const TURN_FLAGS: [&str; 8] = [
    "--room",
    "--response-wait-ms",
    "--continuation-wait-s",
    "--quiet-frames",
    "--audible-wait-ms",
    "--interruption-wait-s",
    "--wake-phrase",
    "--own-playback",
];

/// The turn's flags with the shapes of their values.
pub const TURN_USAGE_FLAGS: &str = "--room <NAME> --response-wait-ms <MS> \
    --continuation-wait-s <S> --quiet-frames <N> --audible-wait-ms <MS> \
    --interruption-wait-s <S> --wake-phrase <TEXT> --own-playback <wake|mute>";

/// The route's required flags, in the order [`ROUTE_USAGE_FLAGS`] states
/// them and [`parse_route`] takes their values.
pub const ROUTE_FLAGS: [&str; 3] = ["--route-name", "--route-utterances", "--route-replies"];

/// The route's optional flags, after the required ones.
pub const ROUTE_OPTIONAL_FLAGS: [&str; 2] = ["--route-wake", "--route-contract"];

/// The route's flags with the shapes of their values.
pub const ROUTE_USAGE_FLAGS: &str = "--route-name <NAME> --route-utterances <CHANNEL> \
    --route-replies <CHANNEL> [--route-wake <CHANNEL>] [--route-contract <CHANNEL>]";

/// The bus's required flags, in the order [`BUS_USAGE_FLAGS`] states them
/// and [`parse_bus`] takes their values.
pub const BUS_FLAGS: [&str; 4] = [
    "--bus-url",
    "--bus-token-file",
    "--bus-ident",
    "--bus-first-attach-ms",
];

/// The bus's optional flag, after the required ones.
pub const BUS_OPTIONAL_FLAGS: [&str; 1] = ["--bus-ca-file"];

/// The bus's flags with the shapes of their values.
pub const BUS_USAGE_FLAGS: &str = "--bus-url <URL> --bus-token-file <PATH> \
    --bus-ident <IDENT> --bus-first-attach-ms <MS> [--bus-ca-file <PATH>]";

/// The speech's required flags, in the order [`SPEECH_USAGE_FLAGS`] states
/// them and [`parse_speech`] takes their values.
pub const SPEECH_FLAGS: [&str; 3] = ["--speech-url", "--speech-model", "--speech-voice"];

/// The speech's optional flags, the three notices' texts, after the
/// required ones.
pub const SPEECH_OPTIONAL_FLAGS: [&str; 3] = [
    "--notice-unsent",
    "--notice-unanswered",
    "--notice-unfinished",
];

/// The speech's flags with the shapes of their values.
pub const SPEECH_USAGE_FLAGS: &str = "--speech-url <URL> --speech-model <MODEL> \
    --speech-voice <VOICE> [--notice-unsent <TEXT>] \
    [--notice-unanswered <TEXT>] [--notice-unfinished <TEXT>]";

/// The volume's flags, in the order [`VOLUME_USAGE_FLAGS`] states them and
/// [`parse_volume`] takes their values.
pub const VOLUME_FLAGS: [&str; 9] = [
    "--volume-db",
    "--volume-min-db",
    "--volume-max-db",
    "--volume-auto",
    "--volume-auto-source",
    "--volume-k-ambient",
    "--volume-ambient-ref-dbfs",
    "--volume-auto-min-db",
    "--volume-auto-max-db",
];

/// The volume's flags with the shapes of their values.
pub const VOLUME_USAGE_FLAGS: &str = "--volume-db <DB> --volume-min-db <DB> \
    --volume-max-db <DB> --volume-auto <on|off> --volume-auto-source <raw_mic|any> \
    --volume-k-ambient <F> --volume-ambient-ref-dbfs <DBFS> --volume-auto-min-db <DB> \
    --volume-auto-max-db <DB>";

/// The turn record's flags, in the order [`RECORD_USAGE_FLAGS`] states them
/// and [`parse_record`] takes their values.
pub const RECORD_FLAGS: [&str; 3] = [
    "--turn-record-detail",
    "--turn-record-budget-bytes",
    "--turn-record-file-bytes",
];

/// The turn record's flags with the shapes of their values.
pub const RECORD_USAGE_FLAGS: &str = "--turn-record-detail <decisions|everything> \
    --turn-record-budget-bytes <N> --turn-record-file-bytes <N>";

/// What a usage text says of the six groups for any process that takes
/// them.
pub const USAGE_NOTES: &str = "Every flag of the seven turn groups not in \
    brackets is required, and none has a default. --gate-no-speech-max is the \
    no_speech_prob above which a transcript is declined; --gate-avg-logprob-min \
    is none, or the avg_logprob below which one is. --room is put in every \
    utterance published. --response-wait-ms is how long a turn waits for its \
    first reply, --continuation-wait-s, whole seconds, for each promised \
    continuation, and --audible-wait-ms for --quiet-frames frames of quiet \
    reference once its speech is settled; --interruption-wait-s, whole \
    seconds, is how long the estimate of a reply cut off waits for a \
    decision to carry it, and must exceed the longest a command takes from \
    the wake to its decision; the pipeline refuses a zero. --wake-phrase is \
    what a person says for --wake-word: a grant of the word over a reply in \
    progress stops the reply, unless the reply's own words have said the \
    phrase. --own-playback is what the device does with sound heard over its \
    own playback: wake, the wake word heard over a reply cuts it; mute, the \
    device is deaf to wake words and speech while its own playback sounds \
    and for 0.4 s after, so nothing heard over a reply interrupts it, and a \
    command a reply starts over is cut short or lost and has to be said \
    again. The \
    route's channels are the bus's; --wake-meaning must be address: and \
    --route-name. No URL may hold user information. --bus-token-file must \
    be readable by its owner alone; \
    --bus-ca-file is PEM, and without it the machine's trust store is read. \
    --bus-first-attach-ms bounds the first attachment. --speech-url is an \
    OpenAI-compatible speech service, http only. A notice with no text is not \
    said. --volume-db is the standing volume each reply plays at, in dB from \
    the voice's natural level, until a reply's <volume/> marker changes it, \
    inside --volume-min-db to --volume-max-db; the other volume flags start \
    the automatic adjustment the brain may tune, whose reference \
    --volume-ambient-ref-dbfs lies in -100 to 0. --volume-auto on is refused: \
    nothing measures the room's level. \
    --turn-record-detail decisions leaves out what a replay regenerates from \
    the audio; the record's files are each at most --turn-record-file-bytes, \
    and the oldest are deleted past --turn-record-budget-bytes, at least \
    twice the file size.";

/// The turn's figures: what the turn group could read. The ledger refuses
/// a zero wait or count when the pipeline is built.
///
/// **Clocks.** `quiet_frames` is frames of the captured stream's clock; the
/// three waits are durations on the host's monotonic clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnArgs {
    pub room: String,
    pub response_wait: Duration,
    /// Whole seconds.
    pub continuation_wait: Duration,
    pub quiet_frames: u64,
    pub audible_wait: Duration,
    /// Whole seconds.
    pub interruption_wait: Duration,
    /// What a person says for the wake word; it holds a letter or a digit.
    pub wake_phrase: String,
    /// What the device does with sound heard over its own playback.
    pub own_playback: own_playback::Mode,
}

/// The one route: its name and its channels. The link's table refuses a
/// channel it cannot carry when the pipeline is built.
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

/// The text said for each notice the turn ledger asks for; `None` says
/// nothing for it. Each given text has something besides white space.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Notices {
    pub unsent: Option<String>,
    pub unanswered: Option<String>,
    pub unfinished: Option<String>,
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

/// The turn record's detail and its series' limits. On no clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordArgs {
    pub detail: Detail,
    pub limits: Limits,
}

/// A live turn pipeline's configuration and the services around it: what
/// every group's flags read.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub front: PipelineArgs,
    pub wake: WakeArgs,
    pub deciding: DecideArgs,
    pub listening: ListenArgs,
    pub transcribing: TranscribeArgs,
    pub gate: transcript_gate::Figures,
    pub turn: TurnArgs,
    pub route: RouteArgs,
    pub bus: BusArgs,
    pub speech: SpeechArgs,
    /// The volume state at start, as `reply_volume` accepts it. On no clock.
    pub volume: reply_volume::Config,
    pub record: RecordArgs,
}

/// The gate's two values, in [`GATE_FLAGS`]' order, read. The gate refuses a
/// figure out of its range when the pipeline is built. `Err` says which
/// value was not understood and why.
pub fn parse_gate(
    values: [OsString; GATE_FLAGS.len()],
) -> Result<transcript_gate::Figures, String> {
    let [no_speech_max, avg_logprob_min] = texts(GATE_FLAGS, values)?;
    Ok(transcript_gate::Figures {
        no_speech_max: parse_finite(&no_speech_max, "--gate-no-speech-max")?,
        avg_logprob_min: match avg_logprob_min.as_str() {
            "none" => None,
            text => Some(parse_finite(text, "--gate-avg-logprob-min").map_err(|_| {
                format!("--gate-avg-logprob-min {text:?} is not none or a finite number")
            })?),
        },
    })
}

/// The turn's eight values, in [`TURN_FLAGS`]' order, read. `Err` says which
/// value was not understood and why.
pub fn parse_turn(values: [OsString; TURN_FLAGS.len()]) -> Result<TurnArgs, String> {
    let [
        room,
        response,
        continuation,
        quiet,
        audible,
        interruption,
        wake_phrase,
        own,
    ] = texts(TURN_FLAGS, values)?;
    let own_playback: own_playback::Mode = own
        .parse()
        .map_err(|e| format!("--own-playback {own:?} is {e}"))?;
    if room.is_empty() {
        return Err("--room is empty".to_owned());
    }
    if !barge::holds_a_word(&wake_phrase) {
        return Err(format!(
            "--wake-phrase {wake_phrase:?} holds no letter or digit"
        ));
    }
    Ok(TurnArgs {
        room,
        response_wait: Duration::from_millis(parse_decimal(
            &response,
            "--response-wait-ms",
            COUNT,
        )?),
        continuation_wait: Duration::from_secs(parse_decimal(
            &continuation,
            "--continuation-wait-s",
            COUNT,
        )?),
        quiet_frames: parse_decimal(&quiet, "--quiet-frames", COUNT)?,
        audible_wait: Duration::from_millis(parse_decimal(&audible, "--audible-wait-ms", COUNT)?),
        interruption_wait: Duration::from_secs(parse_decimal(
            &interruption,
            "--interruption-wait-s",
            COUNT,
        )?),
        wake_phrase,
        own_playback,
    })
}

/// The route's three values, in [`ROUTE_FLAGS`]' order, and its two
/// optional ones as found, in [`ROUTE_OPTIONAL_FLAGS`]' order, read. `Err`
/// names a value that is not UTF-8.
pub fn parse_route(
    values: [OsString; ROUTE_FLAGS.len()],
    optional: [Option<OsString>; ROUTE_OPTIONAL_FLAGS.len()],
) -> Result<RouteArgs, String> {
    let [name, utterances, replies] = texts(ROUTE_FLAGS, values)?;
    let [wake, contract] = optional_texts(ROUTE_OPTIONAL_FLAGS, optional)?;
    Ok(RouteArgs {
        name,
        channels: RouteChannels {
            utterances,
            replies,
            wake,
            contract,
        },
    })
}

/// The bus's four values, in [`BUS_FLAGS`]' order, and its optional one as
/// found, read. Neither file is read. `Err` says which value was not
/// understood and why: an empty value, a URL whose authority holds user
/// information, or a wait that is not a decimal count.
pub fn parse_bus(
    values: [OsString; BUS_FLAGS.len()],
    optional: [Option<OsString>; BUS_OPTIONAL_FLAGS.len()],
) -> Result<BusArgs, String> {
    let [url, token_file, ident, first_attach] = texts(BUS_FLAGS, values)?;
    let [ca_file] = optional_texts(BUS_OPTIONAL_FLAGS, optional)?;
    for (flag, value) in [
        ("--bus-url", &url),
        ("--bus-token-file", &token_file),
        ("--bus-ident", &ident),
    ] {
        if value.is_empty() {
            return Err(format!("{flag} is empty"));
        }
    }
    if ca_file.as_deref() == Some("") {
        return Err("--bus-ca-file is empty".to_owned());
    }
    if holds_user_information(&url) {
        return Err(
            "--bus-url holds user information, which is not taken: the bus's credential is \
             --bus-token-file"
                .to_owned(),
        );
    }
    Ok(BusArgs {
        url,
        token_file,
        ident,
        first_attach: Duration::from_millis(parse_decimal(
            &first_attach,
            "--bus-first-attach-ms",
            COUNT,
        )?),
        ca_file,
    })
}

/// The speech's three values, in [`SPEECH_FLAGS`]' order, and the three
/// notices as found, in [`SPEECH_OPTIONAL_FLAGS`]' order, read. `Err` says
/// which value was not understood and why: a URL whose authority holds user
/// information, or a notice of nothing but white space.
pub fn parse_speech(
    values: [OsString; SPEECH_FLAGS.len()],
    optional: [Option<OsString>; SPEECH_OPTIONAL_FLAGS.len()],
) -> Result<SpeechArgs, String> {
    let [url, model, voice] = texts(SPEECH_FLAGS, values)?;
    if holds_user_information(&url) {
        return Err("--speech-url holds user information, which is not taken".to_owned());
    }
    let notices = optional_texts(SPEECH_OPTIONAL_FLAGS, optional)?;
    for (flag, notice) in SPEECH_OPTIONAL_FLAGS.iter().zip(&notices) {
        if notice.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return Err(format!("{flag} has nothing but white space to say"));
        }
    }
    let [unsent, unanswered, unfinished] = notices;
    Ok(SpeechArgs {
        url,
        model,
        voice,
        notices: Notices {
            unsent,
            unanswered,
            unfinished,
        },
    })
}

/// The volume's nine values, in [`VOLUME_FLAGS`]' order, read into the
/// volume state's configuration. `Err` says which value was not understood
/// and why: a figure that is not a finite number, an `--volume-auto` that is
/// not `on` or `off`, `on` itself, since nothing measures the room's level,
/// a source that is not `raw_mic` or `any`, or a configuration the volume
/// state refuses.
pub fn parse_volume(
    values: [OsString; VOLUME_FLAGS.len()],
) -> Result<reply_volume::Config, String> {
    let [
        held,
        min,
        max,
        auto,
        source,
        k_ambient,
        ambient_ref,
        auto_min,
        auto_max,
    ] = texts(VOLUME_FLAGS, values)?;
    let enabled = match auto.as_str() {
        "off" => false,
        // TODO(room-level-for-volume): nothing measures the room's level, so
        // an automatic adjustment asked for at start could never act.
        "on" => {
            return Err(
                "--volume-auto on is refused: nothing measures the room's level, \
                 so the automatic adjustment would never act"
                    .to_owned(),
            );
        }
        _ => return Err(format!("--volume-auto {auto:?} is not on or off")),
    };
    let level_source = match source.as_str() {
        "raw_mic" => LevelAdmission::RawMic,
        "any" => LevelAdmission::Any,
        _ => {
            return Err(format!(
                "--volume-auto-source {source:?} is not raw_mic or any"
            ));
        }
    };
    let config = reply_volume::Config {
        bounds: reply_volume::Bounds {
            min_db: parse_finite(&min, "--volume-min-db")?,
            max_db: parse_finite(&max, "--volume-max-db")?,
        },
        held_db: parse_finite(&held, "--volume-db")?,
        auto: reply_volume::AutoPolicy {
            enabled,
            level_source,
            k_ambient: parse_finite(&k_ambient, "--volume-k-ambient")?,
            ambient_ref_dbfs: parse_finite(&ambient_ref, "--volume-ambient-ref-dbfs")?,
            min_db: parse_finite(&auto_min, "--volume-auto-min-db")?,
            max_db: parse_finite(&auto_max, "--volume-auto-max-db")?,
        },
    };
    reply_volume::Volume::new(config).map_err(|refused| format!("the volume flags: {refused}"))?;
    Ok(config)
}

/// The turn record's three values, in [`RECORD_FLAGS`]' order, read. `Err`
/// says which value was not understood and why, or why the two sizes make no
/// series.
pub fn parse_record(values: [OsString; RECORD_FLAGS.len()]) -> Result<RecordArgs, String> {
    let [detail, budget, file] = texts(RECORD_FLAGS, values)?;
    let detail = match detail.as_str() {
        "decisions" => Detail::Decisions,
        "everything" => Detail::Everything,
        _ => {
            return Err(format!(
                "--turn-record-detail {detail:?} is not decisions or everything"
            ));
        }
    };
    let budget = parse_decimal(&budget, "--turn-record-budget-bytes", COUNT)?;
    let file = parse_decimal(&file, "--turn-record-file-bytes", COUNT)?;
    let limits = Limits::new(file, budget).map_err(|e| {
        format!("--turn-record-file-bytes {file} --turn-record-budget-bytes {budget}: {e}")
    })?;
    Ok(RecordArgs { detail, limits })
}

/// [`texts`] of the values found, each absent one `None`.
fn optional_texts<const N: usize>(
    flags: [&str; N],
    values: [Option<OsString>; N],
) -> Result<[Option<String>; N], String> {
    let mut texts = Vec::with_capacity(N);
    for (value, flag) in values.into_iter().zip(flags) {
        texts.push(
            value
                .map(|v| {
                    v.into_string()
                        .map_err(|v| format!("{flag} {v:?} is not UTF-8"))
                })
                .transpose()?,
        );
    }
    Ok(texts.try_into().expect("one value per flag"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os<const N: usize>(texts: [&str; N]) -> [OsString; N] {
        texts.map(OsString::from)
    }

    fn some<const N: usize>(texts: [Option<&str>; N]) -> [Option<OsString>; N] {
        texts.map(|t| t.map(OsString::from))
    }

    /// `values` with `flag`'s replaced by `value`.
    fn with<const N: usize>(
        flags: [&str; N],
        values: [&str; N],
        flag: &str,
        value: &str,
    ) -> [OsString; N] {
        let mut v = os(values);
        v[flags.iter().position(|f| *f == flag).unwrap()] = value.into();
        v
    }

    #[test]
    fn each_usage_states_its_flags_in_their_order() {
        for (flags, usage) in [
            (&GATE_FLAGS[..], GATE_USAGE_FLAGS),
            (&TURN_FLAGS[..], TURN_USAGE_FLAGS),
            (
                &[&ROUTE_FLAGS[..], &ROUTE_OPTIONAL_FLAGS[..]].concat()[..],
                ROUTE_USAGE_FLAGS,
            ),
            (
                &[&BUS_FLAGS[..], &BUS_OPTIONAL_FLAGS[..]].concat()[..],
                BUS_USAGE_FLAGS,
            ),
            (
                &[&SPEECH_FLAGS[..], &SPEECH_OPTIONAL_FLAGS[..]].concat()[..],
                SPEECH_USAGE_FLAGS,
            ),
            (&VOLUME_FLAGS[..], VOLUME_USAGE_FLAGS),
            (&RECORD_FLAGS[..], RECORD_USAGE_FLAGS),
        ] {
            let mut from = 0;
            for flag in flags {
                let at = usage[from..]
                    .find(&format!("{flag} <"))
                    .unwrap_or_else(|| panic!("{flag} after byte {from} of {usage:?}"));
                from += at + flag.len();
            }
            assert_eq!(usage.matches("--").count(), flags.len(), "{usage}");
        }
    }

    #[test]
    fn the_gate_takes_a_figure_and_none_or_a_floor() {
        assert_eq!(
            parse_gate(os(["0.5", "none"])).unwrap(),
            transcript_gate::Figures {
                no_speech_max: 0.5,
                avg_logprob_min: None,
            }
        );
        assert_eq!(
            parse_gate(os(["0.2", "-1.5"])).unwrap().avg_logprob_min,
            Some(-1.5)
        );
        assert_eq!(
            parse_gate(os(["NaN", "none"])).unwrap_err(),
            "--gate-no-speech-max \"NaN\" is not a finite number"
        );
        assert_eq!(
            parse_gate(os(["0.2", "low"])).unwrap_err(),
            "--gate-avg-logprob-min \"low\" is not none or a finite number"
        );
    }

    const TURN: [&str; 8] = [
        "kitchen",
        "8000",
        "12",
        "8000",
        "3000",
        "30",
        "hey jarvis",
        "wake",
    ];

    #[test]
    fn the_turn_s_waits_are_milliseconds_and_whole_seconds() {
        assert_eq!(
            parse_turn(os(TURN)).unwrap(),
            TurnArgs {
                room: "kitchen".to_owned(),
                response_wait: Duration::from_secs(8),
                continuation_wait: Duration::from_secs(12),
                quiet_frames: 8_000,
                audible_wait: Duration::from_secs(3),
                interruption_wait: Duration::from_secs(30),
                wake_phrase: "hey jarvis".to_owned(),
                own_playback: own_playback::Mode::Wake,
            }
        );
        let zero = parse_turn(with(TURN_FLAGS, TURN, "--continuation-wait-s", "0")).unwrap();
        assert_eq!(zero.continuation_wait, Duration::ZERO);
        for (name, mode) in [
            ("wake", own_playback::Mode::Wake),
            ("mute", own_playback::Mode::Mute),
        ] {
            let read = parse_turn(with(TURN_FLAGS, TURN, "--own-playback", name)).unwrap();
            assert_eq!(read.own_playback, mode);
        }
        for (flag, value, why) in [
            ("--room", "", "--room is empty"),
            (
                "--continuation-wait-s",
                "1.5",
                "--continuation-wait-s \"1.5\" is not a decimal count",
            ),
            (
                "--response-wait-ms",
                "8s",
                "--response-wait-ms \"8s\" is not a decimal count",
            ),
            (
                "--interruption-wait-s",
                "0.5",
                "--interruption-wait-s \"0.5\" is not a decimal count",
            ),
            (
                "--wake-phrase",
                " ,!",
                "--wake-phrase \" ,!\" holds no letter or digit",
            ),
            (
                "--wake-phrase",
                "",
                "--wake-phrase \"\" holds no letter or digit",
            ),
            (
                "--own-playback",
                "speech",
                "--own-playback \"speech\" is not wake or mute",
            ),
            (
                "--own-playback",
                "Mute",
                "--own-playback \"Mute\" is not wake or mute",
            ),
        ] {
            assert_eq!(
                parse_turn(with(TURN_FLAGS, TURN, flag, value)).unwrap_err(),
                why
            );
        }
    }

    #[test]
    fn a_route_s_optional_channels_are_none_when_not_given() {
        let route = parse_route(os(["assistant", "pod.u", "pod.r"]), some([None, None])).unwrap();
        assert_eq!(
            route,
            RouteArgs {
                name: "assistant".to_owned(),
                channels: RouteChannels {
                    utterances: "pod.u".to_owned(),
                    replies: "pod.r".to_owned(),
                    wake: None,
                    contract: None,
                },
            }
        );
        let both = parse_route(
            os(["assistant", "pod.u", "pod.r"]),
            some([Some("pod.w"), Some("pod.c")]),
        )
        .unwrap();
        assert_eq!(both.channels.wake.as_deref(), Some("pod.w"));
        assert_eq!(both.channels.contract.as_deref(), Some("pod.c"));
    }

    const BUS: [&str; 4] = ["ws://127.0.0.1:9/a", "/run/token", "flex-1", "5000"];

    #[test]
    fn the_bus_s_files_are_named_and_not_read() {
        let bus = parse_bus(os(BUS), some([Some("/etc/ca.pem")])).unwrap();
        assert_eq!(
            bus,
            BusArgs {
                url: "ws://127.0.0.1:9/a".to_owned(),
                token_file: "/run/token".to_owned(),
                ident: "flex-1".to_owned(),
                first_attach: Duration::from_secs(5),
                ca_file: Some("/etc/ca.pem".to_owned()),
            }
        );
        assert_eq!(parse_bus(os(BUS), some([None])).unwrap().ca_file, None);
        assert_eq!(
            parse_bus(
                with(BUS_FLAGS, BUS, "--bus-first-attach-ms", "-1"),
                some([None])
            )
            .unwrap_err(),
            "--bus-first-attach-ms \"-1\" is not a decimal count"
        );
        assert_eq!(
            parse_bus(with(BUS_FLAGS, BUS, "--bus-token-file", ""), some([None])).unwrap_err(),
            "--bus-token-file is empty"
        );
        assert_eq!(
            parse_bus(os(BUS), some([Some("")])).unwrap_err(),
            "--bus-ca-file is empty"
        );
        for url in ["ws://owner:secret@127.0.0.1:9/a", "wss://owner@bus.test/a"] {
            let refused =
                parse_bus(with(BUS_FLAGS, BUS, "--bus-url", url), some([None])).unwrap_err();
            assert_eq!(
                refused,
                "--bus-url holds user information, which is not taken: the bus's credential \
                 is --bus-token-file"
            );
        }
        parse_bus(
            with(BUS_FLAGS, BUS, "--bus-url", "ws://127.0.0.1:9/a@b"),
            some([None]),
        )
        .unwrap();
    }

    const SPEECH: [&str; 3] = ["http://127.0.0.1:8000", "kokoro", "af_heart"];

    #[test]
    fn a_notice_says_something() {
        let speech = parse_speech(os(SPEECH), some([Some("Not sent."), None, None])).unwrap();
        assert_eq!(
            speech.notices,
            Notices {
                unsent: Some("Not sent.".to_owned()),
                unanswered: None,
                unfinished: None,
            }
        );
        assert_eq!(
            parse_speech(os(SPEECH), some([None, None, Some(" \t")])).unwrap_err(),
            "--notice-unfinished has nothing but white space to say"
        );
        for url in [
            "http://owner:secret@127.0.0.1:8000",
            "http://owner@127.0.0.1:8000/v1",
        ] {
            assert_eq!(
                parse_speech(
                    with(SPEECH_FLAGS, SPEECH, "--speech-url", url),
                    some([None; 3])
                )
                .unwrap_err(),
                "--speech-url holds user information, which is not taken"
            );
        }
        parse_speech(
            with(
                SPEECH_FLAGS,
                SPEECH,
                "--speech-url",
                "http://127.0.0.1:8000/a@b",
            ),
            some([None; 3]),
        )
        .unwrap();
    }

    const VOLUME: [&str; 9] = ["-6", "-30", "6", "off", "raw_mic", "0.5", "-50", "-6", "6"];

    #[test]
    fn the_volume_reads_into_the_state_s_configuration() {
        assert_eq!(
            parse_volume(os(VOLUME)).unwrap(),
            reply_volume::Config {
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
            }
        );
        let any = parse_volume(with(VOLUME_FLAGS, VOLUME, "--volume-auto-source", "any")).unwrap();
        assert_eq!(any.auto.level_source, LevelAdmission::Any);
        for flag in [
            "--volume-db",
            "--volume-min-db",
            "--volume-max-db",
            "--volume-k-ambient",
            "--volume-ambient-ref-dbfs",
            "--volume-auto-min-db",
            "--volume-auto-max-db",
        ] {
            for value in ["loud", "inf", "NaN"] {
                assert_eq!(
                    parse_volume(with(VOLUME_FLAGS, VOLUME, flag, value)).unwrap_err(),
                    format!("{flag} {value:?} is not a finite number")
                );
            }
        }
        for (flag, value, why) in [
            (
                "--volume-auto",
                "on",
                "--volume-auto on is refused: nothing measures the room's level, so the \
                 automatic adjustment would never act",
            ),
            (
                "--volume-auto",
                "yes",
                "--volume-auto \"yes\" is not on or off",
            ),
            (
                "--volume-auto-source",
                "beam",
                "--volume-auto-source \"beam\" is not raw_mic or any",
            ),
            (
                "--volume-db",
                "7",
                "the volume flags: the standing volume lies outside the volume's bounds",
            ),
            (
                "--volume-min-db",
                "10",
                "the volume flags: the volume's min_db is above its max_db",
            ),
            (
                "--volume-auto-min-db",
                "7",
                "the volume flags: the automatic adjustment's min_db is above its max_db",
            ),
            (
                "--volume-ambient-ref-dbfs",
                "3",
                "the volume flags: the ambient reference lies outside -100 to 0 dBFS",
            ),
        ] {
            assert_eq!(
                parse_volume(with(VOLUME_FLAGS, VOLUME, flag, value)).unwrap_err(),
                why
            );
        }
    }

    #[test]
    fn the_record_s_sizes_must_make_a_series() {
        let record = parse_record(os(["everything", "1048576", "65536"])).unwrap();
        assert_eq!(record.detail, Detail::Everything);
        assert_eq!(record.limits, Limits::new(65_536, 1_048_576).unwrap());
        assert_eq!(
            parse_record(os(["all", "1048576", "65536"])).unwrap_err(),
            "--turn-record-detail \"all\" is not decisions or everything"
        );
        assert!(
            parse_record(os(["decisions", "65536", "65536"]))
                .unwrap_err()
                .starts_with("--turn-record-file-bytes 65536 --turn-record-budget-bytes 65536: ")
        );
    }

    #[test]
    fn a_value_that_is_not_utf8_is_refused_by_its_flag() {
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(b"/run/\xff".to_vec());
        assert_eq!(
            parse_bus(os(BUS), [Some(bad)]).unwrap_err(),
            "--bus-ca-file \"/run/\\xFF\" is not UTF-8"
        );
    }
}
