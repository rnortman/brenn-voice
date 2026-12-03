//! The wake scoring's four command-line flags, the four of the deciding
//! behind it and the three of the listening behind that: their names in the
//! order a usage states them, their usage text, and their values read into
//! [`WakeArgs`], [`DecideArgs`] and [`ListenArgs`], the three together a
//! [`WakeConfig`].
//!
//! Which words are flags and which are values is the caller's command
//! line's, and so is whether the wake flags are given all or none: [`parse`]
//! is handed the four values in [`FLAGS`]' order. [`parse_deciding_group`]
//! is handed the deciding's four as found, in [`DECIDE_FLAGS`]' order, and
//! holds the group's rule: all or none, and only with the wake flags.
//! [`parse_listening_group`] is handed the listening's three as found, in
//! [`LISTEN_FLAGS`]' order: all or none, and only with the deciding flags.
//! [`parse_transcribing_group`] is handed the transcribing's two as found,
//! in [`TRANSCRIBE_FLAGS`]' order: all or none, and only with the listening
//! flags. The transcribing's values are not part of [`WakeConfig`]: the
//! transcriber is its caller's, built from [`TranscribeArgs`].

use std::ffi::OsString;

use aec_beams_front_end::holds_user_information;
use flag_words::{COUNT, IDENTITY, all_or_none, parse_decimal, texts};
use utterance_capture::Figures;

/// The wake flags, in the order [`USAGE_FLAGS`] states them and [`parse`]
/// takes their values.
pub const FLAGS: [&str; 4] = [
    "--wake-word",
    "--wake-threshold",
    "--wake-gain-db",
    "--wake-mic",
];

/// The four flags with the shapes of their values, in [`FLAGS`]' order, as a
/// usage text states them.
pub const USAGE_FLAGS: &str =
    "--wake-word <NAME> --wake-threshold <T> --wake-gain-db <DB> --wake-mic <N>";

/// What a usage text says of the four flags for any process that takes them.
pub const USAGE_NOTES: &str = "--wake-word is a label for the wake head the \
    process embeds, written on every wake line; it selects nothing. \
    --wake-threshold is inside (0, 1). --wake-gain-db is the gain every scored \
    sample is given on its way to 16 bits. --wake-mic is the array microphone \
    the single-microphone detector scores, below --array-mics. With the wake \
    flags, --retain-frames must be at least the stages' lags plus \
    WAKE_HEARD_SAMPLES (31840) plus the frames of the longest block handed.";

/// How the wake scoring is configured: what the command line could read.
/// The scoring and the front end refuse what they cannot run when they are
/// built.
#[derive(Debug, Clone, PartialEq)]
pub struct WakeArgs {
    /// The word's label: not empty.
    pub word: String,
    /// Inside (0, 1). On no clock.
    pub threshold: f32,
    /// Finite decibels whose factor, [`WakeArgs::gain`], is finite and
    /// above zero.
    pub gain_db: f64,
    /// The array microphone the single-microphone detector scores.
    pub mic: usize,
}

impl WakeArgs {
    /// The factor `10^(gain_db / 20)`.
    pub fn gain(&self) -> f64 {
        gain_factor(self.gain_db)
    }
}

/// The factor of `db` decibels, `10^(db / 20)`. On no clock.
pub fn gain_factor(db: f64) -> f64 {
    10_f64.powf(db / 20.0)
}

/// `text`, the value of `flag`, read as a detection threshold: a number
/// inside (0, 1). `Err` names `flag` and the value. On no clock.
pub fn parse_threshold(text: &str, flag: &str) -> Result<f32, String> {
    match text.parse::<f32>() {
        Ok(t) if t > 0.0 && t < 1.0 => Ok(t),
        _ => Err(format!("{flag} {text:?} is not a number inside (0, 1)")),
    }
}

/// `text`, the value of `flag`, read as a gain in decibels: finite, and its
/// [`gain_factor`] finite and above zero. `Err` names `flag` and the value.
/// On no clock.
pub fn parse_gain_db(text: &str, flag: &str) -> Result<f64, String> {
    match text.parse::<f64>() {
        Ok(db) if db.is_finite() => checked_gain_db(db, flag),
        _ => Err(format!(
            "{flag} {text:?} is not a finite number of decibels"
        )),
    }
}

/// `db`, the value of `flag`, if its [`gain_factor`] is finite and above
/// zero. `Err` names `flag`, the value and its factor. On no clock.
pub(crate) fn checked_gain_db(db: f64, flag: &str) -> Result<f64, String> {
    let gain = gain_factor(db);
    if gain.is_finite() && gain > 0.0 {
        Ok(db)
    } else {
        Err(format!(
            "{flag} {db}: a factor of {gain} is not finite and above zero"
        ))
    }
}

/// The four flags' values, in [`FLAGS`]' order, read. `Err` says which value
/// was not understood and why.
pub fn parse(values: [OsString; FLAGS.len()]) -> Result<WakeArgs, String> {
    let [word, threshold, gain_db, mic] = texts(FLAGS, values)?;
    if word.is_empty() {
        return Err("--wake-word is empty".to_owned());
    }
    Ok(WakeArgs {
        word,
        threshold: parse_threshold(&threshold, "--wake-threshold")?,
        gain_db: parse_gain_db(&gain_db, "--wake-gain-db")?,
        mic: parse_decimal(&mic, "--wake-mic", COUNT)?,
    })
}

/// The deciding's flags, in the order [`DECIDE_USAGE_FLAGS`] states them and
/// [`parse_deciding`] takes their values.
pub const DECIDE_FLAGS: [&str; 4] = [
    "--wake-meaning",
    "--wake-saying-frames",
    "--wake-level-floor-db",
    "--wake-source",
];

/// The deciding's four flags with the shapes of their values, in
/// [`DECIDE_FLAGS`]' order, as a usage text states them.
pub const DECIDE_USAGE_FLAGS: &str = "--wake-meaning <command|address:ROUTE> \
    --wake-saying-frames <N> --wake-level-floor-db <none|DB> --wake-source <N>";

/// What a usage text says of the deciding's four flags for any process that
/// takes them.
pub const DECIDE_USAGE_NOTES: &str = "The deciding flags describe the word \
    --wake-word names and turn its claims into requests and grants. \
    --wake-meaning is command, or address: and a route that is not empty. \
    --wake-saying-frames is above zero: claims of the word whose spans end \
    within that many frames of the first are one saying. \
    --wake-level-floor-db is none, or the decibels against full scale of the \
    mean square below which a claim is dropped. --wake-source is this \
    process's source, a decimal u32.";

/// What a word means when acted on, as the command line gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeaningArg {
    /// `command`.
    Command,
    /// `address:<route>`, the route not empty.
    Address(String),
}

/// How the claims of the one word scored are decided: what the command line
/// could read. The policy refuses what it cannot take when it is built.
#[derive(Debug, Clone, PartialEq)]
pub struct DecideArgs {
    pub meaning: MeaningArg,
    /// Above zero: frames of the captured stream's clock.
    pub saying_frames: u64,
    /// Finite decibels of the mean square against full scale whose floor,
    /// [`DecideArgs::level_floor`], is finite; `None` for no floor. On no
    /// clock.
    pub level_floor_db: Option<f64>,
    /// This process's source. On no clock.
    pub source: u32,
}

impl DecideArgs {
    /// The floor as a mean square, `10^(db / 10)`, at full scale 1; `None`
    /// for no floor.
    pub fn level_floor(&self) -> Option<f32> {
        self.level_floor_db.map(level_floor)
    }
}

/// The mean square of `db` decibels against full scale, `10^(db / 10)`. On
/// no clock.
fn level_floor(db: f64) -> f32 {
    10_f64.powf(db / 10.0) as f32
}

/// The wake scoring's configuration, the deciding of its claims behind it
/// and the listening behind that: what the wake flags, the deciding flags
/// and the listening flags read.
#[derive(Debug, Clone, PartialEq)]
pub struct WakeConfig {
    pub scoring: WakeArgs,
    /// The deciding of the scoring's claims; `None` decides nothing.
    pub deciding: Option<DecideArgs>,
    /// The listening after each granted address; `None` listens to nothing.
    pub listening: Option<ListenArgs>,
}

/// The listening's flags, in the order [`LISTEN_USAGE_FLAGS`] states them
/// and [`parse_listening`] takes their values.
pub const LISTEN_FLAGS: [&str; 3] = [
    "--listen-gain-db",
    "--listen-wake-tail-frames",
    "--listen-command-wait-frames",
];

/// The listening's three flags with the shapes of their values, in
/// [`LISTEN_FLAGS`]' order, as a usage text states them.
pub const LISTEN_USAGE_FLAGS: &str = "--listen-gain-db <DB> --listen-wake-tail-frames <N> \
    --listen-command-wait-frames <N>";

/// What a usage text says of the listening's three flags for any process
/// that takes them.
pub const LISTEN_USAGE_NOTES: &str = "The listening flags open a window on \
    the granted beam after each granted address and capture the utterance \
    in it; they need the deciding flags, with an address. --listen-gain-db \
    is the gain every sample is given on its way to 16 bits for the speech \
    scorer. --listen-wake-tail-frames is above zero: a run of speech ending \
    within that many frames of the wake's end is the wake word alone. \
    --listen-command-wait-frames is above zero: how long a granted address \
    waits for speech to begin. Every other figure of the rule is utterance \
    capture's ported one, and listening_started states them all. With the \
    listening flags, --retain-frames must be at least the stages' lags plus \
    --wake-saying-frames, the wake scorer's lag, WAKE_HEARD_SAMPLES, the \
    rule's wake_back_frames and the speech scorer's context, plus the frames \
    of the longest block handed.";

/// How the listening is configured: what the command line could read. The
/// rule refuses what it cannot take when the consumer is built.
///
/// **Clocks.** `wake_tail_frames` and `command_wait_frames` are frames of
/// the captured stream's clock; the gain is on no clock.
#[derive(Debug, Clone, PartialEq)]
pub struct ListenArgs {
    /// Finite decibels whose factor, [`ListenArgs::gain`], is finite and
    /// above zero.
    pub gain_db: f64,
    /// Above zero.
    pub wake_tail_frames: u64,
    /// Above zero.
    pub command_wait_frames: u64,
}

impl ListenArgs {
    /// The factor `10^(gain_db / 20)`.
    pub fn gain(&self) -> f64 {
        gain_factor(self.gain_db)
    }

    /// The rule's figures: [`Figures::PORTED`] with the two the flags give.
    pub fn figures(&self) -> Figures {
        Figures {
            wake_tail_frames: self.wake_tail_frames,
            command_wait_frames: self.command_wait_frames,
            ..Figures::PORTED
        }
    }
}

/// The listening's three values as a command line found them, in
/// [`LISTEN_FLAGS`]' order, `deciding_given` whether it found the deciding
/// flags: `None` when none is given, else all three read by
/// [`parse_listening`]. `Err` names the first flag missing and the first
/// given, or the first given when the deciding flags are not, or says which
/// value was not understood and why.
pub fn parse_listening_group(
    values: [Option<OsString>; LISTEN_FLAGS.len()],
    deciding_given: bool,
) -> Result<Option<ListenArgs>, String> {
    group(LISTEN_FLAGS, values, deciding_given, "deciding")?
        .map(parse_listening)
        .transpose()
}

/// The listening's three values, in [`LISTEN_FLAGS`]' order, read. `Err`
/// says which value was not understood and why.
pub fn parse_listening(values: [OsString; LISTEN_FLAGS.len()]) -> Result<ListenArgs, String> {
    let [gain_db, wake_tail_frames, command_wait_frames] = texts(LISTEN_FLAGS, values)?;
    Ok(ListenArgs {
        gain_db: parse_gain_db(&gain_db, "--listen-gain-db")?,
        wake_tail_frames: above_zero(&wake_tail_frames, "--listen-wake-tail-frames")?,
        command_wait_frames: above_zero(&command_wait_frames, "--listen-command-wait-frames")?,
    })
}

/// The transcribing's flags, in the order [`TRANSCRIBE_USAGE_FLAGS`] states
/// them and [`parse_transcribing`] takes their values.
pub const TRANSCRIBE_FLAGS: [&str; 2] = ["--transcribe-url", "--transcribe-model"];

/// The transcribing's two flags with the shapes of their values, in
/// [`TRANSCRIBE_FLAGS`]' order, as a usage text states them.
pub const TRANSCRIBE_USAGE_FLAGS: &str = "--transcribe-url <URL> --transcribe-model <MODEL>";

/// What a usage text says of the transcribing's two flags for any process
/// that takes them.
pub const TRANSCRIBE_USAGE_NOTES: &str = "The transcribing flags send each \
    settled utterance's beam, converted at --listen-gain-db, to a \
    speech-to-text service and pass its transcript or failure through the \
    transcript gate; they need the listening flags. --transcribe-url is the \
    service's base URL, http only, with no user information. \
    --transcribe-model is the model as the \
    service names it. Neither has a default. An utterance is read back from \
    the beams' ring when it is settled, about 21000 frames after its speech \
    ended, so a run that transcribes needs a --retain-frames of the longest \
    utterance to be read plus about 21000 frames; an utterance the ring no \
    longer holds whole is reported utterance_unread and not transcribed, and \
    the run goes on. The deciding flags bound --retain-frames from above: a \
    retention under which the wake policy could hold more claims pending \
    than it takes is refused, and the refusal names the figures.";

/// How the transcribing is configured: what the command line could read.
/// The transcriber its caller builds from it refuses what it cannot take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscribeArgs {
    /// The service's base URL, as given.
    pub url: String,
    /// The model, as the service names it.
    pub model: String,
}

/// The transcribing's two values as a command line found them, in
/// [`TRANSCRIBE_FLAGS`]' order, `listening_given` whether it found the
/// listening flags: `None` when none is given, else both read by
/// [`parse_transcribing`]. `Err` names the first flag missing and the first
/// given, or the first given when the listening flags are not, or says which
/// value was not understood and why.
pub fn parse_transcribing_group(
    values: [Option<OsString>; TRANSCRIBE_FLAGS.len()],
    listening_given: bool,
) -> Result<Option<TranscribeArgs>, String> {
    group(TRANSCRIBE_FLAGS, values, listening_given, "listening")?
        .map(parse_transcribing)
        .transpose()
}

/// The transcribing's two values, in [`TRANSCRIBE_FLAGS`]' order, read.
/// `Err` names a value that is not UTF-8, or says the URL's authority holds
/// user information.
pub fn parse_transcribing(
    values: [OsString; TRANSCRIBE_FLAGS.len()],
) -> Result<TranscribeArgs, String> {
    let [url, model] = texts(TRANSCRIBE_FLAGS, values)?;
    if holds_user_information(&url) {
        return Err("--transcribe-url holds user information, which is not taken".to_owned());
    }
    Ok(TranscribeArgs { url, model })
}

/// The deciding's four values as a command line found them, in
/// [`DECIDE_FLAGS`]' order, `wake_given` whether it found the wake flags:
/// `None` when none is given, else all four read by [`parse_deciding`].
/// `Err` names the first flag missing and the first given, or the first
/// given when the wake flags are not, or says which value was not
/// understood and why.
pub fn parse_deciding_group(
    values: [Option<OsString>; DECIDE_FLAGS.len()],
    wake_given: bool,
) -> Result<Option<DecideArgs>, String> {
    group(DECIDE_FLAGS, values, wake_given, "wake")?
        .map(parse_deciding)
        .transpose()
}

/// The deciding's four values, in [`DECIDE_FLAGS`]' order, read. `Err` says
/// which value was not understood and why.
pub fn parse_deciding(values: [OsString; DECIDE_FLAGS.len()]) -> Result<DecideArgs, String> {
    let [meaning, saying_frames, level_floor_db, source] = texts(DECIDE_FLAGS, values)?;
    let meaning = match meaning.strip_prefix("address:") {
        _ if meaning == "command" => MeaningArg::Command,
        Some("") => return Err("--wake-meaning \"address:\" has an empty route".to_owned()),
        Some(route) => MeaningArg::Address(route.to_owned()),
        None => {
            return Err(format!(
                "--wake-meaning {meaning:?} is not command or address:<ROUTE>"
            ));
        }
    };
    let saying_frames = above_zero(&saying_frames, "--wake-saying-frames")?;
    let level_floor_db = match level_floor_db.as_str() {
        "none" => None,
        text => match text.parse::<f64>() {
            Ok(db) if db.is_finite() => {
                let floor = level_floor(db);
                if !floor.is_finite() {
                    return Err(format!(
                        "--wake-level-floor-db {db}: a floor of {floor} is not finite"
                    ));
                }
                Some(db)
            }
            _ => {
                return Err(format!(
                    "--wake-level-floor-db {text:?} is not none or a finite number of decibels"
                ));
            }
        },
    };
    Ok(DecideArgs {
        meaning,
        saying_frames,
        level_floor_db,
        source: parse_decimal(&source, "--wake-source", IDENTITY)?,
    })
}

/// One group's values as a command line found them, in `flags`' order:
/// `None` when none is given, else every one. `Err` names the first flag
/// missing and the first given, or, when `prerequisite_given` is false, the
/// first given without the `prerequisite` flags.
fn group<const N: usize>(
    flags: [&str; N],
    values: [Option<OsString>; N],
    prerequisite_given: bool,
    prerequisite: &str,
) -> Result<Option<[OsString; N]>, String> {
    let Some(values) = all_or_none(values, &flags)? else {
        return Ok(None);
    };
    if !prerequisite_given {
        return Err(format!(
            "{} is given without the {prerequisite} flags",
            flags[0]
        ));
    }
    Ok(Some(values))
}

/// `text`, `flag`'s value, as a decimal count above zero.
fn above_zero(text: &str, flag: &str) -> Result<u64, String> {
    match parse_decimal(text, flag, COUNT)? {
        0 => Err(format!("{flag} 0 is not above zero")),
        n => Ok(n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAKE: [&str; 4] = ["hey_jarvis", "0.5", "20", "0"];
    const DECIDE: [&str; 4] = ["address:assistant", "9600", "-55", "3"];

    fn deciding_with(flag: &str, value: &str) -> [OsString; 4] {
        let mut v = DECIDE.map(OsString::from);
        let at = DECIDE_FLAGS.iter().position(|f| *f == flag).unwrap();
        v[at] = OsString::from(value);
        v
    }

    #[test]
    fn the_deciding_flags_are_read() {
        let deciding = parse_deciding(DECIDE.map(OsString::from)).unwrap();
        assert_eq!(
            deciding,
            DecideArgs {
                meaning: MeaningArg::Address("assistant".to_owned()),
                saying_frames: 9_600,
                level_floor_db: Some(-55.0),
                source: 3,
            }
        );
        assert_eq!(deciding.level_floor(), Some(10_f64.powf(-5.5) as f32));
        let command = parse_deciding(deciding_with("--wake-meaning", "command")).unwrap();
        assert_eq!(command.meaning, MeaningArg::Command);
        let none = parse_deciding(deciding_with("--wake-level-floor-db", "none")).unwrap();
        assert_eq!((none.level_floor_db, none.level_floor()), (None, None));
        let zero = parse_deciding(deciding_with("--wake-level-floor-db", "0")).unwrap();
        assert_eq!(zero.level_floor(), Some(1.0));
        let colon = parse_deciding(deciding_with("--wake-meaning", "address:a:b")).unwrap();
        assert_eq!(colon.meaning, MeaningArg::Address("a:b".to_owned()));
        let one = parse_deciding(deciding_with("--wake-saying-frames", "1")).unwrap();
        assert_eq!(one.saying_frames, 1);
    }

    #[test]
    fn a_deciding_value_it_cannot_read_is_refused() {
        for (flag, value, why) in [
            (
                "--wake-meaning",
                "address:",
                "--wake-meaning \"address:\" has an empty route",
            ),
            (
                "--wake-meaning",
                "Command",
                "--wake-meaning \"Command\" is not command or address:<ROUTE>",
            ),
            (
                "--wake-meaning",
                "",
                "--wake-meaning \"\" is not command or address:<ROUTE>",
            ),
            (
                "--wake-saying-frames",
                "0",
                "--wake-saying-frames 0 is not above zero",
            ),
            (
                "--wake-saying-frames",
                "-1",
                "--wake-saying-frames \"-1\" is not a decimal count",
            ),
            (
                "--wake-level-floor-db",
                "NaN",
                "--wake-level-floor-db \"NaN\" is not none or a finite number of decibels",
            ),
            (
                "--wake-level-floor-db",
                "-inf",
                "--wake-level-floor-db \"-inf\" is not none or a finite number of decibels",
            ),
            (
                "--wake-level-floor-db",
                "None",
                "--wake-level-floor-db \"None\" is not none or a finite number of decibels",
            ),
            (
                "--wake-level-floor-db",
                "400",
                "--wake-level-floor-db 400: a floor of inf is not finite",
            ),
            (
                "--wake-source",
                "4294967296",
                "--wake-source \"4294967296\" is not a decimal u32",
            ),
        ] {
            assert_eq!(
                parse_deciding(deciding_with(flag, value)).unwrap_err(),
                why,
                "{flag} {value}"
            );
        }
        use std::os::unix::ffi::OsStringExt;
        let mut v = DECIDE.map(OsString::from);
        v[0] = OsString::from_vec(b"address:\xff".to_vec());
        assert_eq!(
            parse_deciding(v).unwrap_err(),
            "--wake-meaning \"address:\\xFF\" is not UTF-8"
        );
    }

    #[test]
    fn the_deciding_group_is_all_or_none_and_only_with_the_wake_flags() {
        let found = || DECIDE.map(|v| Some(OsString::from(v)));
        assert_eq!(parse_deciding_group(Default::default(), true), Ok(None));
        assert_eq!(parse_deciding_group(Default::default(), false), Ok(None));
        assert_eq!(
            parse_deciding_group(found(), true),
            Ok(Some(parse_deciding(DECIDE.map(OsString::from)).unwrap()))
        );
        for (i, flag) in DECIDE_FLAGS.iter().enumerate() {
            let mut values = found();
            values[i] = None;
            let given = DECIDE_FLAGS[usize::from(i == 0)];
            assert_eq!(
                parse_deciding_group(values, true).unwrap_err(),
                format!("{flag} is required with {given}")
            );
        }
        let mut source = <[Option<OsString>; 4]>::default();
        source[3] = Some(OsString::from("1"));
        assert_eq!(
            parse_deciding_group(source, false).unwrap_err(),
            "--wake-meaning is required with --wake-source"
        );
        assert_eq!(
            parse_deciding_group(found(), false).unwrap_err(),
            "--wake-meaning is given without the wake flags"
        );
        let mut refused = found();
        refused[0] = Some(OsString::from("address:"));
        assert_eq!(
            parse_deciding_group(refused, true).unwrap_err(),
            "--wake-meaning \"address:\" has an empty route"
        );
    }

    #[test]
    fn the_deciding_usage_states_the_flags_in_their_order() {
        let mut from = 0;
        for flag in DECIDE_FLAGS {
            let at = DECIDE_USAGE_FLAGS[from..]
                .find(&format!("{flag} <"))
                .unwrap_or_else(|| panic!("{flag} after byte {from} of {DECIDE_USAGE_FLAGS:?}"));
            from += at + flag.len();
        }
        assert_eq!(DECIDE_USAGE_FLAGS.matches("--").count(), DECIDE_FLAGS.len());
    }

    fn values(wake: [&str; 4]) -> [OsString; 4] {
        wake.map(OsString::from)
    }

    fn wake_with(flag: &str, value: &str) -> [OsString; 4] {
        let mut v = values(WAKE);
        let at = FLAGS.iter().position(|f| *f == flag).unwrap();
        v[at] = OsString::from(value);
        v
    }

    #[test]
    fn the_wake_flags_are_read() {
        let wake = parse(values(WAKE)).unwrap();
        assert_eq!(
            wake,
            WakeArgs {
                word: "hey_jarvis".to_owned(),
                threshold: 0.5,
                gain_db: 20.0,
                mic: 0,
            }
        );
        assert!((wake.gain() - 10.0).abs() < 1e-12);
        assert_eq!(parse(wake_with("--wake-gain-db", "0")).unwrap().gain(), 1.0);
        let quiet = parse(wake_with("--wake-gain-db", "-6.5")).unwrap();
        assert_eq!(quiet.gain_db, -6.5);
        assert_eq!(parse(wake_with("--wake-mic", "3")).unwrap().mic, 3);
    }

    #[test]
    fn the_usage_states_the_flags_in_their_order() {
        let mut from = 0;
        for flag in FLAGS {
            let at = USAGE_FLAGS[from..]
                .find(&format!("{flag} <"))
                .unwrap_or_else(|| panic!("{flag} after byte {from} of {USAGE_FLAGS:?}"));
            from += at + flag.len();
        }
        assert_eq!(USAGE_FLAGS.matches("--").count(), FLAGS.len());
    }

    #[test]
    fn a_wake_value_it_cannot_read_is_refused() {
        for (flag, value, why) in [
            ("--wake-word", "", "--wake-word is empty".to_owned()),
            (
                "--wake-threshold",
                "0",
                "--wake-threshold \"0\" is not a number inside (0, 1)".to_owned(),
            ),
            (
                "--wake-threshold",
                "1",
                "--wake-threshold \"1\" is not a number inside (0, 1)".to_owned(),
            ),
            (
                "--wake-threshold",
                "NaN",
                "--wake-threshold \"NaN\" is not a number inside (0, 1)".to_owned(),
            ),
            (
                "--wake-gain-db",
                "inf",
                "--wake-gain-db \"inf\" is not a finite number of decibels".to_owned(),
            ),
            (
                "--wake-gain-db",
                "loud",
                "--wake-gain-db \"loud\" is not a finite number of decibels".to_owned(),
            ),
            (
                "--wake-gain-db",
                "7000",
                "--wake-gain-db 7000: a factor of inf is not finite and above zero".to_owned(),
            ),
            (
                "--wake-gain-db",
                "-7000",
                "--wake-gain-db -7000: a factor of 0 is not finite and above zero".to_owned(),
            ),
            (
                "--wake-mic",
                "-1",
                "--wake-mic \"-1\" is not a decimal count".to_owned(),
            ),
        ] {
            assert_eq!(
                parse(wake_with(flag, value)).unwrap_err(),
                why,
                "{flag} {value}"
            );
        }
    }

    #[test]
    fn the_shared_parses_name_the_flag_they_are_given() {
        for flag in ["--wake-threshold", "--threshold"] {
            assert_eq!(parse_threshold("0.25", flag), Ok(0.25));
            for t in ["0", "1", "-0.5", "1.5", "NaN", "inf", "half", ""] {
                assert_eq!(
                    parse_threshold(t, flag).unwrap_err(),
                    format!("{flag} {t:?} is not a number inside (0, 1)")
                );
            }
        }
        for flag in ["--wake-gain-db", "--gain-db"] {
            assert_eq!(parse_gain_db("-6.5", flag), Ok(-6.5));
            assert_eq!(parse_gain_db("0", flag), Ok(0.0));
            for db in ["inf", "-inf", "NaN", "loud", "1e400"] {
                assert_eq!(
                    parse_gain_db(db, flag).unwrap_err(),
                    format!("{flag} {db:?} is not a finite number of decibels")
                );
            }
            assert_eq!(
                parse_gain_db("7000", flag).unwrap_err(),
                format!("{flag} 7000: a factor of inf is not finite and above zero")
            );
            assert_eq!(
                parse_gain_db("-7000", flag).unwrap_err(),
                format!("{flag} -7000: a factor of 0 is not finite and above zero")
            );
        }
    }

    #[test]
    fn the_gain_factor_is_ten_to_the_twentieth_of_the_decibels() {
        assert_eq!(gain_factor(0.0), 1.0);
        assert!((gain_factor(20.0) - 10.0).abs() < 1e-12);
        assert!((gain_factor(-6.0) - 0.501_187_233_627_272_2).abs() < 1e-12);
        assert_eq!(gain_factor(7000.0), f64::INFINITY);
    }

    const LISTEN: [&str; 3] = ["-6", "8000", "32000"];

    fn listening_with(flag: &str, value: &str) -> [OsString; 3] {
        let mut v = LISTEN.map(OsString::from);
        let at = LISTEN_FLAGS.iter().position(|f| *f == flag).unwrap();
        v[at] = OsString::from(value);
        v
    }

    #[test]
    fn the_listening_flags_are_read_into_the_ported_rule() {
        let listening = parse_listening(LISTEN.map(OsString::from)).unwrap();
        assert_eq!(
            listening,
            ListenArgs {
                gain_db: -6.0,
                wake_tail_frames: 8_000,
                command_wait_frames: 32_000,
            }
        );
        assert!((listening.gain() - gain_factor(-6.0)).abs() < 1e-12);
        assert_eq!(
            listening.figures(),
            Figures {
                command_wait_frames: 32_000,
                ..Figures::PORTED
            }
        );
        let tail = parse_listening(listening_with("--listen-wake-tail-frames", "1")).unwrap();
        assert_eq!(tail.figures().wake_tail_frames, 1);
    }

    #[test]
    fn a_listening_value_it_cannot_read_is_refused() {
        for (flag, value, why) in [
            (
                "--listen-gain-db",
                "NaN",
                "--listen-gain-db \"NaN\" is not a finite number of decibels",
            ),
            (
                "--listen-gain-db",
                "7000",
                "--listen-gain-db 7000: a factor of inf is not finite and above zero",
            ),
            (
                "--listen-wake-tail-frames",
                "0",
                "--listen-wake-tail-frames 0 is not above zero",
            ),
            (
                "--listen-wake-tail-frames",
                "-1",
                "--listen-wake-tail-frames \"-1\" is not a decimal count",
            ),
            (
                "--listen-command-wait-frames",
                "0",
                "--listen-command-wait-frames 0 is not above zero",
            ),
            (
                "--listen-command-wait-frames",
                "8 s",
                "--listen-command-wait-frames \"8 s\" is not a decimal count",
            ),
        ] {
            assert_eq!(
                parse_listening(listening_with(flag, value)).unwrap_err(),
                why,
                "{flag} {value}"
            );
        }
    }

    #[test]
    fn the_listening_group_is_all_or_none_and_only_with_the_deciding_flags() {
        let found = || LISTEN.map(|v| Some(OsString::from(v)));
        assert_eq!(parse_listening_group(Default::default(), true), Ok(None));
        assert_eq!(parse_listening_group(Default::default(), false), Ok(None));
        assert_eq!(
            parse_listening_group(found(), true),
            Ok(Some(parse_listening(LISTEN.map(OsString::from)).unwrap()))
        );
        for (i, flag) in LISTEN_FLAGS.iter().enumerate() {
            let mut values = found();
            values[i] = None;
            let given = LISTEN_FLAGS[usize::from(i == 0)];
            assert_eq!(
                parse_listening_group(values, true).unwrap_err(),
                format!("{flag} is required with {given}")
            );
        }
        assert_eq!(
            parse_listening_group(found(), false).unwrap_err(),
            "--listen-gain-db is given without the deciding flags"
        );
        let mut refused = found();
        refused[1] = Some(OsString::from("0"));
        assert_eq!(
            parse_listening_group(refused, true).unwrap_err(),
            "--listen-wake-tail-frames 0 is not above zero"
        );
    }

    #[test]
    fn the_listening_usage_states_the_flags_in_their_order() {
        let mut from = 0;
        for flag in LISTEN_FLAGS {
            let at = LISTEN_USAGE_FLAGS[from..]
                .find(&format!("{flag} <"))
                .unwrap_or_else(|| panic!("{flag} after byte {from} of {LISTEN_USAGE_FLAGS:?}"));
            from += at + flag.len();
        }
        assert_eq!(LISTEN_USAGE_FLAGS.matches("--").count(), LISTEN_FLAGS.len());
    }

    const TRANSCRIBE: [&str; 2] = ["http://127.0.0.1:8000", "Systran/faster-whisper-small"];

    #[test]
    fn the_transcribing_group_is_all_or_none_and_only_with_the_listening_flags() {
        let found = || TRANSCRIBE.map(|v| Some(OsString::from(v)));
        assert_eq!(parse_transcribing_group(Default::default(), true), Ok(None));
        assert_eq!(
            parse_transcribing_group(Default::default(), false),
            Ok(None)
        );
        assert_eq!(
            parse_transcribing_group(found(), true),
            Ok(Some(TranscribeArgs {
                url: "http://127.0.0.1:8000".to_owned(),
                model: "Systran/faster-whisper-small".to_owned(),
            }))
        );
        for (i, flag) in TRANSCRIBE_FLAGS.iter().enumerate() {
            let mut values = found();
            values[i] = None;
            let given = TRANSCRIBE_FLAGS[usize::from(i == 0)];
            assert_eq!(
                parse_transcribing_group(values, true).unwrap_err(),
                format!("{flag} is required with {given}")
            );
        }
        assert_eq!(
            parse_transcribing_group(found(), false).unwrap_err(),
            "--transcribe-url is given without the listening flags"
        );
        use std::os::unix::ffi::OsStringExt;
        let mut odd = found();
        odd[1] = Some(OsString::from_vec(b"small\xff".to_vec()));
        assert_eq!(
            parse_transcribing_group(odd, true).unwrap_err(),
            "--transcribe-model \"small\\xFF\" is not UTF-8"
        );
    }

    #[test]
    fn the_transcribing_usage_states_the_flags_in_their_order() {
        let mut from = 0;
        for flag in TRANSCRIBE_FLAGS {
            let at = TRANSCRIBE_USAGE_FLAGS[from..]
                .find(&format!("{flag} <"))
                .unwrap_or_else(|| {
                    panic!("{flag} after byte {from} of {TRANSCRIBE_USAGE_FLAGS:?}")
                });
            from += at + flag.len();
        }
        assert_eq!(
            TRANSCRIBE_USAGE_FLAGS.matches("--").count(),
            TRANSCRIBE_FLAGS.len()
        );
    }

    #[test]
    fn a_wake_word_that_is_not_utf8_is_refused() {
        use std::os::unix::ffi::OsStringExt;
        let mut v = values(WAKE);
        v[0] = OsString::from_vec(b"hey\xff".to_vec());
        assert_eq!(
            parse(v).unwrap_err(),
            "--wake-word \"hey\\xFF\" is not UTF-8"
        );
    }

    #[test]
    fn a_transcribe_url_whose_authority_holds_user_information_is_refused() {
        for url in [
            "http://owner:secret@127.0.0.1:9",
            "http://owner@127.0.0.1:9/v1",
        ] {
            assert_eq!(
                parse_transcribing([url, "whisper-1"].map(OsString::from)).unwrap_err(),
                "--transcribe-url holds user information, which is not taken"
            );
        }
        let at_in_path =
            parse_transcribing(["http://127.0.0.1:9/a@b", "whisper-1"].map(OsString::from))
                .unwrap();
        assert_eq!(at_in_path.url, "http://127.0.0.1:9/a@b");
    }
}
