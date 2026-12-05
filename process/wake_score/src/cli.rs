//! The command line: four flags required and one optional, each at most once,
//! in any order.

use std::ffi::OsString;
use std::path::PathBuf;

use wake_scoring_front_end::{parse_gain_db, parse_threshold};

pub const USAGE: &str = "usage: wake_score --log <PATH> --channel <NAME> --word <NAME> \
                         --threshold <T> [--gain-db <DB>]";

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    /// The frame log to score.
    pub log: PathBuf,
    /// The name of the channel to score, as the recording's `Describe` names it.
    pub channel: String,
    /// The word scored: the name of one of `openwakeword_graphs::HEADS`,
    /// whose head scores the channel.
    pub word: String,
    /// Handed to the scorer's fire step on every chunk; inside (0, 1).
    pub threshold: f32,
    /// Decibels applied to every sample before it is scored, finite and with a
    /// factor finite and above zero; `None` scores the samples as recorded.
    pub gain_db: Option<f64>,
}

/// Read the flags out of the arguments, which the caller has already stripped of
/// the program name. `Err` says what was not understood.
///
/// Each flag takes the next word as its value, which must not itself start with
/// `--`; `--flag=value` is not a spelling this accepts.
pub fn parse(args: &[OsString]) -> Result<Args, String> {
    let mut log = None;
    let mut channel = None;
    let mut word = None;
    let mut threshold = None;
    let mut gain_db = None;
    let mut words = args.iter();
    // TODO(reuse-flag-scanning-loop-copied-from-flex-capture): this loop and
    // its refusal texts repeat flag_words' scan.
    while let Some(flag) = words.next() {
        let flag = flag
            .to_str()
            .ok_or_else(|| format!("{flag:?} is not a flag this understands"))?;
        let slot: &mut Option<OsString> = match flag {
            "--log" => &mut log,
            "--channel" => &mut channel,
            "--word" => &mut word,
            "--threshold" => &mut threshold,
            "--gain-db" => &mut gain_db,
            other => return Err(format!("{other:?} is not a flag this understands")),
        };
        if slot.is_some() {
            return Err(format!("{flag} is given more than once"));
        }
        let value = words
            .next()
            .filter(|v| !v.to_string_lossy().starts_with("--"))
            .ok_or_else(|| format!("{flag} needs a value"))?;
        *slot = Some(value.clone());
    }
    let required =
        |slot: Option<OsString>, flag: &str| slot.ok_or_else(|| format!("{flag} is required"));
    let text = |value: OsString, flag: &str| {
        value
            .into_string()
            .map_err(|v| format!("{flag} {v:?} is not UTF-8"))
    };

    let log = PathBuf::from(required(log, "--log")?);
    let channel = text(required(channel, "--channel")?, "--channel")?;
    if channel.is_empty() {
        return Err("--channel is empty".to_owned());
    }
    let word = text(required(word, "--word")?, "--word")?;
    if openwakeword_graphs::head(&word).is_none() {
        return Err(format!(
            "--word {word:?} is no pinned head; the pinned heads are {}",
            openwakeword_graphs::HEADS.join(", ")
        ));
    }
    let threshold = parse_threshold(
        &text(required(threshold, "--threshold")?, "--threshold")?,
        "--threshold",
    )?;
    let gain_db = match gain_db {
        None => None,
        Some(value) => Some(parse_gain_db(&text(value, "--gain-db")?, "--gain-db")?),
    };
    Ok(Args {
        log,
        channel,
        word,
        threshold,
        gain_db,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<OsString> {
        line.split_whitespace().map(OsString::from).collect()
    }

    const FULL: &str = "--log a.framelog --channel mic0 --word hey_jarvis --threshold 0.5";

    #[test]
    fn every_flag_in_any_order() {
        let want = Args {
            log: PathBuf::from("a.framelog"),
            channel: "mic0".to_owned(),
            word: "hey_jarvis".to_owned(),
            threshold: 0.5,
            gain_db: None,
        };
        assert_eq!(parse(&words(FULL)), Ok(want.clone()));
        assert_eq!(
            parse(&words(
                "--threshold 0.5 --word hey_jarvis --channel mic0 --log a.framelog"
            )),
            Ok(want.clone())
        );
        let gained = parse(&words(&format!("--gain-db -6.5 {FULL}"))).unwrap();
        assert_eq!(
            gained,
            Args {
                gain_db: Some(-6.5),
                ..want
            }
        );
    }

    #[test]
    fn each_required_flag_is_required() {
        for flag in ["--log", "--channel", "--word", "--threshold"] {
            let mut w = words(FULL);
            let at = w.iter().position(|x| x == flag).unwrap();
            w.drain(at..at + 2);
            assert_eq!(parse(&w).unwrap_err(), format!("{flag} is required"));
        }
        assert_eq!(parse(&[]).unwrap_err(), "--log is required");
    }

    #[test]
    fn no_flag_is_repeated() {
        for extra in [
            "--log b",
            "--channel mic1",
            "--word alexa",
            "--threshold 0.6",
            "--gain-db 1 --gain-db 2",
        ] {
            let flag = extra.split_whitespace().next().unwrap();
            assert_eq!(
                parse(&words(&format!("{FULL} {extra}"))).unwrap_err(),
                format!("{flag} is given more than once")
            );
        }
    }

    #[test]
    fn a_flag_needs_a_value_that_is_not_a_flag() {
        assert_eq!(
            parse(&words(
                "--log --channel mic0 --word hey_jarvis --threshold 0.5"
            ))
            .unwrap_err(),
            "--log needs a value"
        );
        assert_eq!(
            parse(&words(&format!("{FULL} --gain-db"))).unwrap_err(),
            "--gain-db needs a value"
        );
        assert_eq!(
            parse(&words(&format!("{FULL} --bogus 1"))).unwrap_err(),
            "\"--bogus\" is not a flag this understands"
        );
        assert_eq!(
            parse(&words(&format!("{FULL} stray"))).unwrap_err(),
            "\"stray\" is not a flag this understands"
        );
    }

    #[test]
    fn a_threshold_outside_0_to_1_or_not_a_number_is_refused() {
        for t in ["0", "1", "-0.5", "1.5", "NaN", "inf", "half", ""] {
            let mut w = words(FULL);
            let at = w.iter().position(|x| x == "0.5").unwrap();
            w[at] = OsString::from(t);
            assert_eq!(
                parse(&w).unwrap_err(),
                format!("--threshold {t:?} is not a number inside (0, 1)"),
                "{t}"
            );
        }
        for t in ["0.001", "0.999"] {
            assert!(parse(&words(&FULL.replace("0.5", t))).is_ok(), "{t}");
        }
    }

    #[test]
    fn a_gain_that_is_not_finite_is_refused() {
        for db in ["inf", "-inf", "NaN", "loud", "1e400"] {
            assert_eq!(
                parse(&words(&format!("{FULL} --gain-db {db}"))).unwrap_err(),
                format!("--gain-db {db:?} is not a finite number of decibels"),
                "{db}"
            );
        }
        let zero = parse(&words(&format!("{FULL} --gain-db 0"))).unwrap();
        assert_eq!(zero.gain_db, Some(0.0));
    }

    #[test]
    fn a_gain_whose_factor_is_not_finite_and_above_zero_is_refused() {
        assert_eq!(
            parse(&words(&format!("{FULL} --gain-db 7000"))).unwrap_err(),
            "--gain-db 7000: a factor of inf is not finite and above zero"
        );
        assert_eq!(
            parse(&words(&format!("{FULL} --gain-db -7000"))).unwrap_err(),
            "--gain-db -7000: a factor of 0 is not finite and above zero"
        );
    }

    #[test]
    fn a_word_is_a_pinned_head_s_name() {
        for name in openwakeword_graphs::HEADS {
            let args = parse(&words(&FULL.replace("hey_jarvis", name))).unwrap();
            assert_eq!(args.word, name);
        }
        for name in ["hey_reachy", "Hey_Jarvis", "hey_jarvis_v0.1"] {
            assert_eq!(
                parse(&words(&FULL.replace("hey_jarvis", name))).unwrap_err(),
                format!(
                    "--word {name:?} is no pinned head; the pinned heads are alexa, hey_jarvis, \
                     hey_mycroft"
                ),
            );
        }
    }

    #[test]
    fn an_empty_or_non_utf8_channel_is_refused() {
        use std::os::unix::ffi::OsStringExt;
        let mut w = words(FULL);
        let at = w.iter().position(|x| x == "mic0").unwrap();
        w[at] = OsString::new();
        assert_eq!(parse(&w).unwrap_err(), "--channel is empty");
        w[at] = OsString::from_vec(b"mic\xff".to_vec());
        assert_eq!(
            parse(&w).unwrap_err(),
            "--channel \"mic\\xFF\" is not UTF-8"
        );
    }
}
