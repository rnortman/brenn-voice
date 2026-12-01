//! The wake scoring's four command-line flags: their names in the order a
//! usage states them, their usage text, and their values read into
//! [`WakeArgs`].
//!
//! Which words are flags and which are values, and whether the four are given
//! all or none, is the caller's command line's: [`parse`] is handed the four
//! values in [`FLAGS`]' order.

use std::ffi::OsString;

use aec_beams_front_end::{COUNT, parse_decimal};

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
        gain_of(self.gain_db)
    }
}

// TODO(quality-wake-gain-and-threshold-copied-from-wake-score-and-already-diverged):
// this factor, and the threshold and decibel parses in `parse`, repeat
// wake_score's; wake_score does not refuse a finite gain whose factor
// overflows.
fn gain_of(db: f64) -> f64 {
    10_f64.powf(db / 20.0)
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
    let threshold = match threshold.parse::<f32>() {
        Ok(t) if t > 0.0 && t < 1.0 => t,
        _ => {
            return Err(format!(
                "--wake-threshold {threshold:?} is not a number inside (0, 1)"
            ));
        }
    };
    let gain_db = match gain_db.parse::<f64>() {
        Ok(db) if db.is_finite() => {
            let gain = gain_of(db);
            if !(gain.is_finite() && gain > 0.0) {
                return Err(format!(
                    "--wake-gain-db {db}: a factor of {gain} is not finite and above zero"
                ));
            }
            db
        }
        _ => {
            return Err(format!(
                "--wake-gain-db {gain_db:?} is not a finite number of decibels"
            ));
        }
    };
    Ok(WakeArgs {
        word,
        threshold,
        gain_db,
        mic: parse_decimal(&mic, "--wake-mic", COUNT)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAKE: [&str; 4] = ["hey_jarvis", "0.5", "20", "0"];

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
