//! The wake scoring's four command-line flags, and the four of the deciding
//! behind it: their names in the order a usage states them, their usage
//! text, and their values read into [`WakeArgs`] and [`DecideArgs`], the two
//! together a [`WakeConfig`].
//!
//! Which words are flags and which are values is the caller's command
//! line's, and so is whether the wake flags are given all or none: [`parse`]
//! is handed the four values in [`FLAGS`]' order. [`parse_deciding_group`]
//! is handed the deciding's four as found, in [`DECIDE_FLAGS`]' order, and
//! holds the group's rule: all or none, and only with the wake flags.

use std::ffi::OsString;

use aec_beams_front_end::{COUNT, IDENTITY, parse_decimal};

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
        Ok(db) if db.is_finite() => {
            let gain = gain_factor(db);
            if gain.is_finite() && gain > 0.0 {
                Ok(db)
            } else {
                Err(format!(
                    "{flag} {db}: a factor of {gain} is not finite and above zero"
                ))
            }
        }
        _ => Err(format!(
            "{flag} {text:?} is not a finite number of decibels"
        )),
    }
}

/// The four flags' values, in [`FLAGS`]' order, read. `Err` says which value
/// was not understood and why.
pub fn parse(values: [OsString; FLAGS.len()]) -> Result<WakeArgs, String> {
    let mut texts = Vec::with_capacity(FLAGS.len());
    for (value, flag) in values.into_iter().zip(FLAGS) {
        texts.push(
            value
                .into_string()
                .map_err(|v| format!("{flag} {v:?} is not UTF-8"))?,
        );
    }
    let [word, threshold, gain_db, mic] =
        <[String; FLAGS.len()]>::try_from(texts).expect("one text per wake flag");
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

/// The wake scoring's configuration and the deciding of its claims behind
/// it: what the wake flags and the deciding flags read.
#[derive(Debug, Clone, PartialEq)]
pub struct WakeConfig {
    pub scoring: WakeArgs,
    /// The deciding of the scoring's claims; `None` decides nothing.
    pub deciding: Option<DecideArgs>,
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
    let Some(given) = values.iter().position(Option::is_some) else {
        return Ok(None);
    };
    if let Some(missing) = values.iter().position(Option::is_none) {
        return Err(format!(
            "{} is required with {}",
            DECIDE_FLAGS[missing], DECIDE_FLAGS[given]
        ));
    }
    if !wake_given {
        return Err(format!(
            "{} is given without the wake flags",
            DECIDE_FLAGS[given]
        ));
    }
    parse_deciding(values.map(|v| v.expect("every deciding flag is given"))).map(Some)
}

/// The deciding's four values, in [`DECIDE_FLAGS`]' order, read. `Err` says
/// which value was not understood and why.
pub fn parse_deciding(values: [OsString; DECIDE_FLAGS.len()]) -> Result<DecideArgs, String> {
    let mut texts = Vec::with_capacity(DECIDE_FLAGS.len());
    for (value, flag) in values.into_iter().zip(DECIDE_FLAGS) {
        texts.push(
            value
                .into_string()
                .map_err(|v| format!("{flag} {v:?} is not UTF-8"))?,
        );
    }
    let [meaning, saying_frames, level_floor_db, source] =
        <[String; DECIDE_FLAGS.len()]>::try_from(texts).expect("one text per deciding flag");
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
    let saying_frames: u64 = parse_decimal(&saying_frames, "--wake-saying-frames", COUNT)?;
    if saying_frames == 0 {
        return Err("--wake-saying-frames 0 is not above zero".to_owned());
    }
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
}
