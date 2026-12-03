//! The command line: the front end's flags, all required; the four wake
//! flags, all or none; the four deciding flags, all or none and only with
//! the wake flags; the three listening flags, all or none and only with the
//! deciding flags; the two transcribing flags, all or none and only with the
//! listening flags; `--run` optional; each at most once and in any order;
//! and the recording's paths, one directory or one or more files. A word
//! that starts with `--` is a flag; every other word not taken as a flag's
//! value is a path.

use std::ffi::OsString;
use std::path::PathBuf;

use aec_beams_front_end::{FLAGS, FrontArgs, USAGE_FLAGS, USAGE_NOTES};
use flag_words::{IDENTITY, parse_decimal};
use wake_scoring_front_end::FLAGS as WAKE_FLAGS;
use wake_scoring_front_end::{
    DECIDE_FLAGS, LISTEN_FLAGS, TRANSCRIBE_FLAGS, TranscribeArgs, WakeConfig,
};

/// The usage text: the front end's flags, the wake flags, the deciding
/// flags, the listening flags, the transcribing flags, then the recording's.
pub fn usage() -> String {
    format!(
        "usage: aec_beams_replay {USAGE_FLAGS} [{}] [{}] [{}] [{}] [{RUN_FLAG} <N>] \
         <dir | log...>\n\
         Every front-end flag is required. The wake flags are given all or none: \
         with them the beams and one microphone are scored for the wake word. The \
         deciding flags are given all or none, and only with the wake flags. The \
         listening flags are given all or none, and only with the deciding flags. The \
         transcribing flags are given all or none, and only with the listening flags: \
         with them the replay makes requests of the service they name, and is as \
         repeatable as that service. A directory is replayed as its only run, or as \
         run N with {RUN_FLAG}; files are one recording, given in any order. \
         {USAGE_NOTES} {} {} {} {}",
        wake_scoring_front_end::USAGE_FLAGS,
        wake_scoring_front_end::DECIDE_USAGE_FLAGS,
        wake_scoring_front_end::LISTEN_USAGE_FLAGS,
        wake_scoring_front_end::TRANSCRIBE_USAGE_FLAGS,
        wake_scoring_front_end::USAGE_NOTES,
        wake_scoring_front_end::DECIDE_USAGE_NOTES,
        wake_scoring_front_end::LISTEN_USAGE_NOTES,
        wake_scoring_front_end::TRANSCRIBE_USAGE_NOTES,
    )
}

/// Chooses a run in a directory.
const RUN_FLAG: &str = "--run";

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub front: FrontArgs,
    /// The wake scoring's configuration, the deciding of its claims when the
    /// deciding flags are given, and the listening behind it when the
    /// listening flags are; `None` when no wake flag is given.
    pub wake: Option<WakeConfig>,
    /// The service each settled utterance is transcribed by, when the
    /// transcribing flags are given; `None` transcribes nothing.
    pub transcribe: Option<TranscribeArgs>,
    /// The run to replay of a directory holding several; `None` names none.
    pub run: Option<u32>,
    /// One directory, or the files of one recording, as given.
    pub paths: Vec<PathBuf>,
}

/// Read the flags and paths out of the arguments, which the caller has
/// already stripped of the program name. `Err` says what was not understood.
///
/// Each flag takes the next word as its value, which must not itself start
/// with `--`; `--flag=value` is not a spelling this accepts.
pub fn parse(args: &[OsString]) -> Result<Args, String> {
    let mut front: [Option<OsString>; FLAGS.len()] = Default::default();
    let mut wake: [Option<OsString>; WAKE_FLAGS.len()] = Default::default();
    let mut deciding: [Option<OsString>; DECIDE_FLAGS.len()] = Default::default();
    let mut listening: [Option<OsString>; LISTEN_FLAGS.len()] = Default::default();
    let mut transcribing: [Option<OsString>; TRANSCRIBE_FLAGS.len()] = Default::default();
    let mut run = None;
    let mut paths = Vec::new();
    let mut words = args.iter();
    // TODO(reuse-flag-scanning-loop-copied-from-flex-capture): this loop and
    // its refusal texts repeat flag_words' scan, with the paths besides.
    while let Some(word) = words.next() {
        if !word.to_string_lossy().starts_with("--") {
            paths.push(PathBuf::from(word));
            continue;
        }
        let flag = word
            .to_str()
            .ok_or_else(|| format!("{word:?} is not a flag this understands"))?;
        let slot: &mut Option<OsString> = match flag {
            RUN_FLAG => &mut run,
            other => {
                let groups: [(&[&str], &mut [Option<OsString>]); 5] = [
                    (&FLAGS, &mut front),
                    (&WAKE_FLAGS, &mut wake),
                    (&DECIDE_FLAGS, &mut deciding),
                    (&LISTEN_FLAGS, &mut listening),
                    (&TRANSCRIBE_FLAGS, &mut transcribing),
                ];
                groups
                    .into_iter()
                    .find_map(|(flags, slots)| {
                        flags
                            .iter()
                            .position(|f| *f == other)
                            .map(|at| &mut slots[at])
                    })
                    .ok_or_else(|| format!("{other:?} is not a flag this understands"))?
            }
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
    if let Some(missing) = front.iter().position(Option::is_none) {
        return Err(format!("{} is required", FLAGS[missing]));
    }
    let front = aec_beams_front_end::parse(front.map(|v| v.expect("every flag is given")))?;
    let scoring = if wake.iter().all(Option::is_none) {
        None
    } else if let Some(missing) = wake.iter().position(Option::is_none) {
        return Err(format!(
            "{} is required: the wake flags are given all or none",
            WAKE_FLAGS[missing]
        ));
    } else {
        Some(wake_scoring_front_end::parse(
            wake.map(|v| v.expect("every wake flag is given")),
        )?)
    };
    let deciding = wake_scoring_front_end::parse_deciding_group(deciding, scoring.is_some())?;
    let listening = wake_scoring_front_end::parse_listening_group(listening, deciding.is_some())?;
    let transcribe =
        wake_scoring_front_end::parse_transcribing_group(transcribing, listening.is_some())?;
    let wake = scoring.map(|scoring| WakeConfig {
        scoring,
        deciding,
        listening,
    });
    let run = match run {
        None => None,
        Some(n) => {
            let n = n
                .into_string()
                .map_err(|v| format!("{RUN_FLAG} {v:?} is not UTF-8"))?;
            Some(parse_decimal(&n, RUN_FLAG, IDENTITY)?)
        }
    };
    if paths.is_empty() {
        return Err("no recording named: give a directory or one or more files".to_owned());
    }
    Ok(Args {
        front,
        wake,
        transcribe,
        run,
        paths,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wake_scoring_front_end::{DecideArgs, ListenArgs, WakeArgs};

    /// The front end's flags and their values, in [`FLAGS`]' order.
    fn front() -> Vec<OsString> {
        let values = crate::tests::FRONT
            .iter()
            .chain(std::iter::once(&"/scratch/replay.jsonl"));
        FLAGS
            .iter()
            .zip(values)
            .flat_map(|(f, v)| [OsString::from(f), OsString::from(v)])
            .collect()
    }

    fn words(extra: &[&str]) -> Vec<OsString> {
        let mut w = front();
        w.extend(extra.iter().map(OsString::from));
        w
    }

    #[test]
    fn the_flags_the_run_and_the_paths_are_read_in_any_place() {
        let args = parse(&words(&["--run", "3", "/rec"])).unwrap();
        assert_eq!(args.run, Some(3));
        assert_eq!(args.paths, [PathBuf::from("/rec")]);
        assert_eq!(args.front.pipeline.cancelled_stream_key, 8);
        assert_eq!(args.front.lines.lines_out, "/scratch/replay.jsonl");

        let mut first = vec![OsString::from("b.flog"), OsString::from("a.flog")];
        first.extend(front());
        let args = parse(&first).unwrap();
        assert_eq!(args.run, None);
        assert_eq!(
            args.paths,
            [PathBuf::from("b.flog"), PathBuf::from("a.flog")]
        );
    }

    #[test]
    fn every_front_end_flag_is_required() {
        for (i, flag) in FLAGS.iter().enumerate() {
            let mut w = front();
            w.drain(2 * i..2 * i + 2);
            w.push(OsString::from("/rec"));
            assert_eq!(parse(&w), Err(format!("{flag} is required")));
        }
    }

    #[test]
    fn a_command_line_it_does_not_understand_is_refused_with_why() {
        let cases: [(&[&str], &str); 6] = [
            (
                &[],
                "no recording named: give a directory or one or more files",
            ),
            (&["--run", "x", "/rec"], "--run \"x\" is not a decimal u32"),
            (
                &["--run", "1", "--run", "2", "/rec"],
                "--run is given more than once",
            ),
            (&["/rec", "--run"], "--run needs a value"),
            (
                &["--loud", "1", "/rec"],
                "\"--loud\" is not a flag this understands",
            ),
            (
                &["--front-end-lines", "x", "/rec"],
                "--front-end-lines is given more than once",
            ),
        ];
        for (extra, why) in cases {
            assert_eq!(parse(&words(extra)), Err(why.to_owned()), "{extra:?}");
        }
    }

    #[test]
    fn the_library_s_refusal_of_a_value_is_the_command_line_s() {
        let mut w = front();
        w[1] = OsString::from("eight");
        w.push(OsString::from("/rec"));
        assert_eq!(
            parse(&w),
            Err("--cancelled-stream-key \"eight\" is not a decimal u32".to_owned())
        );
    }

    /// The four wake flags and their values, in [`WAKE_FLAGS`]' order.
    fn wake() -> Vec<OsString> {
        WAKE_FLAGS
            .iter()
            .zip(["hey_jarvis", "0.5", "20", "1"])
            .flat_map(|(f, v)| [OsString::from(f), OsString::from(v)])
            .collect()
    }

    #[test]
    fn without_the_wake_flags_nothing_is_scored() {
        assert_eq!(parse(&words(&["/rec"])).unwrap().wake, None);
    }

    #[test]
    fn the_wake_flags_are_read_in_any_place() {
        let mut w = wake();
        w.extend(words(&["/rec"]));
        let args = parse(&w).unwrap();
        assert_eq!(
            args.wake,
            Some(WakeConfig {
                scoring: WakeArgs {
                    word: "hey_jarvis".to_owned(),
                    threshold: 0.5,
                    gain_db: 20.0,
                    mic: 1,
                },
                deciding: None,
                listening: None,
            })
        );
        assert_eq!(args.front.pipeline.cancelled_stream_key, 8);
        assert_eq!(args.paths, [PathBuf::from("/rec")]);
    }

    #[test]
    fn the_wake_flags_are_given_all_or_none() {
        for (i, flag) in WAKE_FLAGS.iter().enumerate() {
            let mut w = words(&["/rec"]);
            let mut given = wake();
            given.drain(2 * i..2 * i + 2);
            w.extend(given);
            assert_eq!(
                parse(&w),
                Err(format!(
                    "{flag} is required: the wake flags are given all or none"
                ))
            );
        }
        let mut w = words(&["/rec", "--wake-mic", "1"]);
        w.extend(wake().drain(..2));
        assert_eq!(
            parse(&w),
            Err("--wake-threshold is required: the wake flags are given all or none".to_owned())
        );
    }

    #[test]
    fn a_wake_command_line_it_does_not_understand_is_refused_with_why() {
        let mut twice = words(&["/rec", "--wake-word", "x"]);
        twice.extend(wake());
        assert_eq!(
            parse(&twice),
            Err("--wake-word is given more than once".to_owned())
        );
        let mut no_value = words(&["/rec"]);
        no_value.extend(wake());
        no_value.pop();
        assert_eq!(parse(&no_value), Err("--wake-mic needs a value".to_owned()));
        let mut refused = words(&["/rec"]);
        refused.extend(wake());
        let gain_db = refused.len() - 3;
        refused[gain_db] = OsString::from("loud");
        assert_eq!(
            parse(&refused),
            Err("--wake-gain-db \"loud\" is not a finite number of decibels".to_owned())
        );
    }

    #[test]
    fn the_usage_states_the_front_end_s_flags_the_wake_flags_then_the_recording() {
        let usage = usage();
        assert!(
            usage.starts_with(&format!(
                "usage: aec_beams_replay {USAGE_FLAGS} [{}] [{}] [{}] [{}] [--run <N>] \
                 <dir | log...>\n",
                wake_scoring_front_end::USAGE_FLAGS,
                wake_scoring_front_end::DECIDE_USAGE_FLAGS,
                wake_scoring_front_end::LISTEN_USAGE_FLAGS,
                wake_scoring_front_end::TRANSCRIBE_USAGE_FLAGS
            )),
            "{usage}"
        );
        assert!(usage.contains(USAGE_NOTES), "{usage}");
        assert!(
            usage.ends_with(&format!(
                "{} {} {} {}",
                wake_scoring_front_end::USAGE_NOTES,
                wake_scoring_front_end::DECIDE_USAGE_NOTES,
                wake_scoring_front_end::LISTEN_USAGE_NOTES,
                wake_scoring_front_end::TRANSCRIBE_USAGE_NOTES
            )),
            "{usage}"
        );
        assert!(usage.contains("given all or none"), "{usage}");
        assert!(usage.contains("only with the wake flags"), "{usage}");
        assert!(usage.contains("only with the deciding flags"), "{usage}");
        assert!(usage.contains("only with the listening flags"), "{usage}");
    }

    /// The four deciding flags and their values, in [`DECIDE_FLAGS`]' order.
    fn deciding() -> Vec<OsString> {
        DECIDE_FLAGS
            .iter()
            .zip(["address:assistant", "9600", "-55", "7"])
            .flat_map(|(f, v)| [OsString::from(f), OsString::from(v)])
            .collect()
    }

    #[test]
    fn the_deciding_flags_are_read_in_any_place_with_the_wake_flags() {
        let mut w = deciding();
        w.extend(words(&["/rec"]));
        w.extend(wake());
        let args = parse(&w).unwrap();
        assert_eq!(
            args.wake.unwrap().deciding,
            Some(DecideArgs {
                meaning: wake_scoring_front_end::MeaningArg::Address("assistant".to_owned()),
                saying_frames: 9_600,
                level_floor_db: Some(-55.0),
                source: 7,
            })
        );
        let mut plain = words(&["/rec"]);
        plain.extend(wake());
        assert_eq!(parse(&plain).unwrap().wake.unwrap().deciding, None);
    }

    #[test]
    fn the_deciding_flags_are_all_or_none_and_only_with_the_wake_flags() {
        for (i, flag) in DECIDE_FLAGS.iter().enumerate() {
            let mut w = words(&["/rec"]);
            w.extend(wake());
            let mut given = deciding();
            given.drain(2 * i..2 * i + 2);
            w.extend(given);
            assert_eq!(
                parse(&w),
                Err(format!(
                    "{flag} is required with {}",
                    DECIDE_FLAGS[usize::from(i == 0)]
                ))
            );
        }
        let mut without = words(&["/rec"]);
        without.extend(deciding());
        assert_eq!(
            parse(&without),
            Err("--wake-meaning is given without the wake flags".to_owned())
        );
        let mut refused = words(&["/rec"]);
        refused.extend(wake());
        refused.extend(deciding());
        let floor = refused.len() - 3;
        refused[floor] = OsString::from("quiet");
        assert_eq!(
            parse(&refused),
            Err(
                "--wake-level-floor-db \"quiet\" is not none or a finite number of decibels"
                    .to_owned()
            )
        );
    }

    /// The three listening flags and their values, in [`LISTEN_FLAGS`]' order.
    fn listening() -> Vec<OsString> {
        LISTEN_FLAGS
            .iter()
            .zip(["6", "8000", "128000"])
            .flat_map(|(f, v)| [OsString::from(f), OsString::from(v)])
            .collect()
    }

    #[test]
    fn the_listening_flags_are_read_in_any_place_with_the_deciding_flags() {
        let mut w = listening();
        w.extend(deciding());
        w.extend(words(&["/rec"]));
        w.extend(wake());
        let wake = parse(&w).unwrap().wake.unwrap();
        assert!(wake.deciding.is_some());
        assert_eq!(
            wake.listening,
            Some(ListenArgs {
                gain_db: 6.0,
                wake_tail_frames: 8_000,
                command_wait_frames: 128_000,
            })
        );
        let mut plain = words(&["/rec"]);
        plain.extend(wake_and_deciding());
        assert_eq!(parse(&plain).unwrap().wake.unwrap().listening, None);
    }

    #[test]
    fn the_listening_flags_are_all_or_none_and_only_with_the_deciding_flags() {
        for (i, flag) in LISTEN_FLAGS.iter().enumerate() {
            let mut w = words(&["/rec"]);
            w.extend(wake_and_deciding());
            let mut given = listening();
            given.drain(2 * i..2 * i + 2);
            w.extend(given);
            assert_eq!(
                parse(&w),
                Err(format!(
                    "{flag} is required with {}",
                    LISTEN_FLAGS[usize::from(i == 0)]
                ))
            );
        }
        for before in [wake(), Vec::new()] {
            let mut without = words(&["/rec"]);
            without.extend(before);
            without.extend(listening());
            assert_eq!(
                parse(&without),
                Err("--listen-gain-db is given without the deciding flags".to_owned())
            );
        }
        let mut refused = words(&["/rec"]);
        refused.extend(wake_and_deciding());
        refused.extend(listening());
        let tail = refused.len() - 3;
        refused[tail] = OsString::from("0");
        assert_eq!(
            parse(&refused),
            Err("--listen-wake-tail-frames 0 is not above zero".to_owned())
        );
    }

    /// The wake flags then the deciding flags.
    fn wake_and_deciding() -> Vec<OsString> {
        let mut w = wake();
        w.extend(deciding());
        w
    }

    /// The two transcribing flags and their values, in [`TRANSCRIBE_FLAGS`]'
    /// order.
    fn transcribing() -> Vec<OsString> {
        TRANSCRIBE_FLAGS
            .iter()
            .zip(["http://127.0.0.1:9", "small"])
            .flat_map(|(f, v)| [OsString::from(f), OsString::from(v)])
            .collect()
    }

    /// The wake, deciding and listening flags.
    fn through_listening() -> Vec<OsString> {
        let mut w = wake_and_deciding();
        w.extend(listening());
        w
    }

    #[test]
    fn the_transcribing_flags_are_read_in_any_place_with_the_listening_flags() {
        let mut w = transcribing();
        w.extend(words(&["/rec"]));
        w.extend(through_listening());
        let args = parse(&w).unwrap();
        assert!(args.wake.unwrap().listening.is_some());
        assert_eq!(
            args.transcribe,
            Some(TranscribeArgs {
                url: "http://127.0.0.1:9".to_owned(),
                model: "small".to_owned(),
            })
        );
        let mut plain = words(&["/rec"]);
        plain.extend(through_listening());
        assert_eq!(parse(&plain).unwrap().transcribe, None);
    }

    #[test]
    fn the_transcribing_flags_are_all_or_none_and_only_with_the_listening_flags() {
        for (i, flag) in TRANSCRIBE_FLAGS.iter().enumerate() {
            let mut w = words(&["/rec"]);
            w.extend(through_listening());
            let mut given = transcribing();
            given.drain(2 * i..2 * i + 2);
            w.extend(given);
            assert_eq!(
                parse(&w),
                Err(format!(
                    "{flag} is required with {}",
                    TRANSCRIBE_FLAGS[usize::from(i == 0)]
                ))
            );
        }
        for before in [wake_and_deciding(), wake(), Vec::new()] {
            let mut without = words(&["/rec"]);
            without.extend(before);
            without.extend(transcribing());
            assert_eq!(
                parse(&without),
                Err("--transcribe-url is given without the listening flags".to_owned())
            );
        }
        let mut twice = words(&["/rec", "--transcribe-model", "large"]);
        twice.extend(through_listening());
        twice.extend(transcribing());
        assert_eq!(
            parse(&twice),
            Err("--transcribe-model is given more than once".to_owned())
        );
    }
}
