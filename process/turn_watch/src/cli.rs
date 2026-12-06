//! The command line: `--stdin <yes|no>`, `--past <show|skip>` and
//! `--then <follow|exit>`, required, and `--record-dir <DIR>` and
//! `--run <N>`, optional; each at most once and in any order, scanned by
//! `flag_words`. No positional word, and nothing has a default.

use std::ffi::OsString;
use std::path::PathBuf;

use flag_words::{IDENTITY, parse_decimal};

/// Whether event lines are read from standard input too.
const STDIN_FLAG: &str = "--stdin";
/// What is done with the lines already there at the start.
const PAST_FLAG: &str = "--past";
/// Whether the watch follows after the past or exits.
const THEN_FLAG: &str = "--then";
/// Names the directory of a turn record.
const RECORD_DIR_FLAG: &str = "--record-dir";
/// Chooses one run of that directory.
const RUN_FLAG: &str = "--run";

/// The usage text: one line.
pub fn usage() -> String {
    format!(
        "usage: turn_watch {STDIN_FLAG} <yes|no> {PAST_FLAG} <show|skip> {THEN_FLAG} \
         <follow|exit> [{RECORD_DIR_FLAG} <DIR>] [{RUN_FLAG} <N>]"
    )
}

/// What the command line asked for.
///
/// **Clocks.** None: a run's number and a path are on no clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    /// Event lines are read from standard input as well as the record.
    pub stdin: bool,
    /// The lines already there at the start are shown, not only read into
    /// the health.
    pub show_past: bool,
    /// After the past, every line as it comes, until the end; else exit.
    pub follow: bool,
    /// The directory of the turn record followed; `None` follows none.
    pub record_dir: Option<PathBuf>,
    /// The one run of `record_dir` followed; `None` follows the newest and
    /// each later one.
    pub run: Option<u32>,
}

/// Read the flags out of the arguments, which the caller has already
/// stripped of the program name. `Err` says what was not understood: a word
/// that is no flag of these, a flag given twice or without a value, one of
/// the three required flags missing or with a value it does not take, a
/// `--run` that is not a decimal `u32`, `--stdin no` with no `--record-dir`,
/// which would read nothing, or `--run` with no `--record-dir`.
pub fn parse(args: &[OsString]) -> Result<Args, String> {
    let mut slots = flag_words::scan(
        args,
        &[STDIN_FLAG, PAST_FLAG, THEN_FLAG, RECORD_DIR_FLAG, RUN_FLAG],
    )?;
    let stdin = choice(slots.one(STDIN_FLAG), STDIN_FLAG, ["yes", "no"])?;
    let show_past = choice(slots.one(PAST_FLAG), PAST_FLAG, ["show", "skip"])?;
    let follow = choice(slots.one(THEN_FLAG), THEN_FLAG, ["follow", "exit"])?;
    let record_dir = slots.one(RECORD_DIR_FLAG).map(PathBuf::from);
    let run = match slots.one(RUN_FLAG) {
        None => None,
        Some(n) => {
            let n = n
                .into_string()
                .map_err(|v| format!("{RUN_FLAG} {v:?} is not UTF-8"))?;
            Some(parse_decimal(&n, RUN_FLAG, IDENTITY)?)
        }
    };
    if record_dir.is_none() {
        if !stdin {
            return Err(format!(
                "{STDIN_FLAG} no needs {RECORD_DIR_FLAG}: there is nothing else to read"
            ));
        }
        if run.is_some() {
            return Err(format!("{RUN_FLAG} needs {RECORD_DIR_FLAG}"));
        }
    }
    Ok(Args {
        stdin,
        show_past,
        follow,
        record_dir,
        run,
    })
}

/// `slot`'s value as a choice of two: `true` for the first word of
/// `words`, `false` for the second. `Err` where it is missing or is
/// neither.
fn choice(slot: Option<OsString>, flag: &str, words: [&str; 2]) -> Result<bool, String> {
    let value = flag_words::required(slot, flag)?;
    match value.to_str() {
        Some(v) if v == words[0] => Ok(true),
        Some(v) if v == words[1] => Ok(false),
        _ => Err(format!(
            "{flag} {value:?} is not {} or {}",
            words[0], words[1]
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    const BASE: [&str; 6] = ["--stdin", "yes", "--past", "show", "--then", "follow"];

    fn with(extra: &[&str]) -> Result<Args, String> {
        let mut words = BASE.to_vec();
        words.extend_from_slice(extra);
        parse(&line(&words))
    }

    #[test]
    fn every_flag_in_any_order() {
        let args = parse(&line(&[
            "--run",
            "7",
            "--then",
            "exit",
            "--record-dir",
            "/rec",
            "--past",
            "skip",
            "--stdin",
            "no",
        ]))
        .unwrap();
        assert_eq!(
            args,
            Args {
                stdin: false,
                show_past: false,
                follow: false,
                record_dir: Some(PathBuf::from("/rec")),
                run: Some(7),
            }
        );
        let args = with(&[]).unwrap();
        assert!(args.stdin && args.show_past && args.follow);
        assert_eq!((args.record_dir, args.run), (None, None));
    }

    #[test]
    fn the_three_choices_are_required_and_take_only_their_two_words() {
        for (at, flag) in [(0, "--stdin"), (2, "--past"), (4, "--then")] {
            let mut words = BASE.to_vec();
            words.drain(at..at + 2);
            assert_eq!(
                parse(&line(&words)).unwrap_err(),
                format!("{flag} is required")
            );
        }
        let mut words = BASE.to_vec();
        words[3] = "all";
        assert_eq!(
            parse(&line(&words)).unwrap_err(),
            "--past \"all\" is not show or skip"
        );
        words[3] = "show";
        words[5] = "Follow";
        assert_eq!(
            parse(&line(&words)).unwrap_err(),
            "--then \"Follow\" is not follow or exit"
        );
    }

    #[test]
    fn a_flag_twice_a_stray_word_and_a_run_not_decimal_are_refused() {
        assert_eq!(
            with(&["--stdin", "no"]).unwrap_err(),
            "--stdin is given more than once"
        );
        assert_eq!(
            with(&["follow"]).unwrap_err(),
            "\"follow\" is not a flag this understands"
        );
        assert_eq!(
            with(&["--record-dir", "/rec", "--run", "-1"]).unwrap_err(),
            "--run \"-1\" is not a decimal u32"
        );
    }

    #[test]
    fn no_record_dir_is_refused_with_stdin_no_and_with_run() {
        let mut words = BASE.to_vec();
        words[1] = "no";
        assert_eq!(
            parse(&line(&words)).unwrap_err(),
            "--stdin no needs --record-dir: there is nothing else to read"
        );
        assert_eq!(
            with(&["--run", "3"]).unwrap_err(),
            "--run needs --record-dir"
        );
    }
}
