//! The command line: `--settings <FILE>`, `--recording <DIR>` and
//! `--record-out <FILE>`, required, and `--run <N>` and `--from-frame
//! <INDEX>`, optional; each at most once and in any order, scanned by
//! `flag_words`. No positional word.
//!
//! The statement the file holds: every section of a live turn pipeline, read
//! by `turn_front_end`'s [`Settings::read`], each required. Any other section
//! is refused, `[card]`, `[recording]` and `[relay]` among them.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use flag_words::{IDENTITY, parse_decimal};
use settings::Statement;
use turn_front_end::Settings;

/// Names the statement.
const SETTINGS_FLAG: &str = "--settings";
/// Names the directory of the recording and its turn record.
const RECORDING_FLAG: &str = "--recording";
/// Names the file the replay's record is written to.
const RECORD_OUT_FLAG: &str = "--record-out";
/// Chooses a run in the directory.
const RUN_FLAG: &str = "--run";
/// Asks for the latest checkpoint at or before a frame.
const FROM_FRAME_FLAG: &str = "--from-frame";

/// The usage text: one line.
pub fn usage() -> String {
    format!(
        "usage: turn_replay {SETTINGS_FLAG} <FILE> {RECORDING_FLAG} <DIR> {RECORD_OUT_FLAG} \
         <FILE> [{RUN_FLAG} <N>] [{FROM_FRAME_FLAG} <INDEX>]"
    )
}

/// What the command line and the statement it names asked for.
///
/// **Clocks.** Every frame count of `settings` is of the recorded capture
/// stream's clock; its waits are durations the recorded readings are
/// measured against. `from_frame` is a frame of the recording's clock in its
/// epoch. `run` and the paths are on no clock.
#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    /// The pipeline's configuration, and the services' a replay reads and
    /// does not use.
    pub settings: Settings,
    /// The directory holding the recording and its turn record.
    pub recording: PathBuf,
    /// The run to replay of a directory holding several; `None` names none.
    pub run: Option<u32>,
    /// The frame the replay is asked to start at or before; `None` asks for
    /// none.
    pub from_frame: Option<u64>,
    /// Where the replay's own turn record is written, as a new file.
    pub record_out: PathBuf,
}

/// Read the flags out of the arguments, which the caller has already
/// stripped of the program name, and the statement `--settings` names.
/// `Err` says what was not understood: a word that is no flag of these, a
/// flag given twice, without a value or, but for `--run` and `--from-frame`,
/// not at all; a `--run` that is not a decimal `u32`; a `--from-frame` that
/// is not a decimal `u64`; a `--recording` that is not a directory; a file
/// that cannot be read or is not a statement; a section missing or not read
/// here; or a key a section's reader refuses.
pub fn parse(args: &[OsString]) -> Result<Args, String> {
    let mut slots = flag_words::scan(
        args,
        &[
            SETTINGS_FLAG,
            RECORDING_FLAG,
            RECORD_OUT_FLAG,
            RUN_FLAG,
            FROM_FRAME_FLAG,
        ],
    )?;
    let settings = flag_words::required(slots.one(SETTINGS_FLAG), SETTINGS_FLAG)?;
    let recording = PathBuf::from(flag_words::required(
        slots.one(RECORDING_FLAG),
        RECORDING_FLAG,
    )?);
    let record_out = PathBuf::from(flag_words::required(
        slots.one(RECORD_OUT_FLAG),
        RECORD_OUT_FLAG,
    )?);
    let run = match slots.one(RUN_FLAG) {
        None => None,
        Some(n) => {
            let n = n
                .into_string()
                .map_err(|v| format!("{RUN_FLAG} {v:?} is not UTF-8"))?;
            Some(parse_decimal(&n, RUN_FLAG, IDENTITY)?)
        }
    };
    let from_frame = match slots.one(FROM_FRAME_FLAG) {
        None => None,
        Some(n) => {
            let n = n
                .into_string()
                .map_err(|v| format!("{FROM_FRAME_FLAG} {v:?} is not UTF-8"))?;
            Some(parse_decimal(&n, FROM_FRAME_FLAG, "u64")?)
        }
    };
    if !recording.is_dir() {
        return Err(format!(
            "{RECORDING_FLAG} {} is not a directory",
            recording.display()
        ));
    }
    let settings = read(settings_file::load(Path::new(&settings))?)?;
    Ok(Args {
        settings,
        recording,
        run,
        from_frame,
        record_out,
    })
}

/// Every section of `statement` this process runs, read, and then any other
/// refused.
fn read(mut statement: Statement) -> Result<Settings, String> {
    let settings = Settings::read(&mut statement)?;
    statement.finish()?;
    Ok(settings)
}

#[cfg(test)]
pub(crate) mod tests {
    use statement_text::{added, cut, written};

    use super::*;

    /// The example statement, as committed beside the process.
    pub(crate) const EXAMPLE: &str = include_str!("../settings.example.toml");

    /// `text` written, read with `extra` after `--settings <FILE>`.
    fn parse_with(text: &str, extra: &[&OsString]) -> Result<Args, String> {
        let written = written(text).with(extra.iter().copied().cloned());
        parse(&written.line)
    }

    /// A directory that exists, as a flag's value.
    fn dir() -> (tempfile::TempDir, OsString) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().as_os_str().to_owned();
        (dir, path)
    }

    fn word(s: &str) -> OsString {
        OsString::from(s)
    }

    #[test]
    fn the_example_reads_whole_and_the_flags_in_any_order() {
        let (_dir, path) = dir();
        let args = parse_with(
            EXAMPLE,
            &[
                &word("--run"),
                &word("3"),
                &word("--record-out"),
                &word("/scratch/replayed.jsonl"),
                &word("--recording"),
                &path,
            ],
        )
        .unwrap();
        assert_eq!(args.run, Some(3));
        assert_eq!(args.recording, PathBuf::from(&path));
        assert_eq!(args.record_out, PathBuf::from("/scratch/replayed.jsonl"));
        assert_eq!(args.settings.wake.words[0].name, "hey_jarvis");
        assert_eq!(args.settings.record.detail, turn_lines::Detail::Decisions);
    }

    /// `text` from its first section's header on.
    fn body(text: &str) -> &str {
        let at = text
            .find("\n[")
            .map(|at| at + 1)
            .expect("a section in the statement");
        &text[at..]
    }

    #[test]
    fn the_example_is_flex_assistant_s_without_the_three_refused_sections() {
        let live = include_str!("../../flex_assistant/settings.example.toml");
        let replay = cut(&cut(&cut(live, "[card]"), "[recording]"), "[relay]");
        assert_eq!(body(EXAMPLE), body(&replay));
    }

    #[test]
    fn every_flag_but_run_is_required() {
        let (_dir, path) = dir();
        let out = word("/scratch/out.jsonl");
        let recording = [&word("--recording"), &path];
        let record_out = [&word("--record-out"), &out];
        assert_eq!(
            parse_with(EXAMPLE, &record_out).unwrap_err(),
            "--recording is required"
        );
        assert_eq!(
            parse_with(EXAMPLE, &recording).unwrap_err(),
            "--record-out is required"
        );
        let mut line = vec![word("--recording"), path.clone()];
        line.extend([word("--record-out"), out.clone()]);
        assert_eq!(parse(&line).unwrap_err(), "--settings is required");
        let both = [&word("--recording"), &path, &word("--record-out"), &out];
        assert_eq!(parse_with(EXAMPLE, &both).unwrap().run, None);
    }

    #[test]
    fn a_flag_twice_a_word_that_is_no_flag_and_a_run_not_decimal_are_refused() {
        let (_dir, path) = dir();
        let out = word("/scratch/out.jsonl");
        let base = [&word("--recording"), &path, &word("--record-out"), &out];
        let with = |extra: &[&OsString]| {
            let mut all: Vec<&OsString> = base.to_vec();
            all.extend_from_slice(extra);
            parse_with(EXAMPLE, &all).unwrap_err()
        };
        assert_eq!(
            with(&[&word("--recording"), &path]),
            "--recording is given more than once"
        );
        assert_eq!(
            with(&[&word("recording")]),
            "\"recording\" is not a flag this understands"
        );
        assert_eq!(
            with(&[&word("--run"), &word("-1")]),
            "--run \"-1\" is not a decimal u32"
        );
        assert_eq!(
            with(&[&word("--from-frame"), &word("1e6")]),
            "--from-frame \"1e6\" is not a decimal u64"
        );
        assert_eq!(
            with(&[
                &word("--from-frame"),
                &word("1"),
                &word("--from-frame"),
                &word("2")
            ]),
            "--from-frame is given more than once"
        );
    }

    #[test]
    fn a_from_frame_is_read_as_a_u64() {
        let (_dir, path) = dir();
        let out = word("/scratch/out.jsonl");
        let line = [
            &word("--from-frame"),
            &word("18446744073709551615"),
            &word("--recording"),
            &path,
            &word("--record-out"),
            &out,
        ];
        assert_eq!(
            parse_with(EXAMPLE, &line).unwrap().from_frame,
            Some(u64::MAX)
        );
        assert_eq!(parse_with(EXAMPLE, &line[2..]).unwrap().from_frame, None);
    }

    #[test]
    fn a_recording_that_is_not_a_directory_is_refused() {
        let (dir, _) = dir();
        let file = dir.path().join("a-file");
        std::fs::write(&file, "").unwrap();
        let file = file.into_os_string();
        let out = word("/scratch/out.jsonl");
        assert_eq!(
            parse_with(
                EXAMPLE,
                &[&word("--recording"), &file, &word("--record-out"), &out]
            )
            .unwrap_err(),
            format!(
                "--recording {} is not a directory",
                PathBuf::from(&file).display()
            )
        );
    }

    #[test]
    fn the_card_the_recording_and_the_relay_are_refused_by_name() {
        let (_dir, path) = dir();
        let out = word("/scratch/out.jsonl");
        let flags = [&word("--recording"), &path, &word("--record-out"), &out];
        for (section, line) in [
            ("[card]", "name = \"no such card\""),
            ("[recording]", "dir = \"recordings\""),
            ("[relay]", "queue_blocks = 64"),
        ] {
            let text = format!("{EXAMPLE}\n{section}\n{line}\n");
            assert_eq!(
                parse_with(&text, &flags).unwrap_err(),
                format!("{section} is not a section this process reads")
            );
        }
    }

    #[test]
    fn a_missing_section_is_refused_by_name() {
        let (_dir, path) = dir();
        let out = word("/scratch/out.jsonl");
        let flags = [&word("--recording"), &path, &word("--record-out"), &out];
        let err = parse_with(&cut(EXAMPLE, "[turn_record]"), &flags).unwrap_err();
        assert!(err.contains("[turn_record]"), "{err}");
        let err = parse_with(&added(EXAMPLE, "[gate]", "stray = 1"), &flags).unwrap_err();
        assert!(err.contains("gate.stray"), "{err}");
    }
}
