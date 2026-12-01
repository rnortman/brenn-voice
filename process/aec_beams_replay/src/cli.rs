//! The command line: the front end's ten flags, all required, `--run`
//! optional, each at most once and in any order, and the recording's paths,
//! one directory or one or more files. A word that starts with `--` is a
//! flag; every other word not taken as a flag's value is a path.

use std::ffi::OsString;
use std::path::PathBuf;

use aec_beams_front_end::{FLAGS, FrontArgs, IDENTITY, USAGE_FLAGS, USAGE_NOTES, parse_decimal};

/// The usage text: the front end's flags, then the recording's.
pub fn usage() -> String {
    format!(
        "usage: aec_beams_replay {USAGE_FLAGS} [{RUN_FLAG} <N>] <dir | log...>\n\
         Every front-end flag is required. A directory is replayed as its only \
         run, or as run N with {RUN_FLAG}; files are one recording, given in any \
         order. {USAGE_NOTES}"
    )
}

/// Chooses a run in a directory.
const RUN_FLAG: &str = "--run";

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub front: FrontArgs,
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
    let mut run = None;
    let mut paths = Vec::new();
    let mut words = args.iter();
    // TODO(reuse-flag-scanning-loop-copied-from-flex-capture): this loop and
    // its refusal texts repeat flex_capture's scan of the front end's flags.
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
            other => match FLAGS.iter().position(|f| *f == other) {
                Some(at) => &mut front[at],
                None => return Err(format!("{other:?} is not a flag this understands")),
            },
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
    Ok(Args { front, run, paths })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ten flags and their values, in [`FLAGS`]' order.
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
        assert_eq!(args.front.cancelled_stream_key, 8);
        assert_eq!(args.front.lines_out, "/scratch/replay.jsonl");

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

    #[test]
    fn the_usage_states_the_front_end_s_flags_then_the_recording() {
        let usage = usage();
        assert!(
            usage.starts_with(&format!(
                "usage: aec_beams_replay {USAGE_FLAGS} [--run <N>] <dir | log...>\n"
            )),
            "{usage}"
        );
        assert!(usage.ends_with(USAGE_NOTES), "{usage}");
    }
}
