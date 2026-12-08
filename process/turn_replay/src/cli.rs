//! The command line: `--recording <DIR>` and `--record-out <FILE>`,
//! required; `--settings <FILE>`, `--run <N>` and `--from-frame <INDEX>`,
//! optional, each at most once; `--unchecked-heads`, a switch taking no
//! value, at most once; and `--set <KEY>=<VALUE>`, any number of times; in
//! any order, scanned by `flag_words`. No positional word.
//!
//! A statement, the file `--settings` names or the run's saved copy, is read
//! by [`read`]: each `--set` laid over it in the order given, `[card]`,
//! `[recording]` and `[relay]` set aside unread, every section of a live
//! turn pipeline read by `turn_front_end`'s [`Settings::read`], each
//! required, and any other section refused. A `--set` of a key of one of
//! the three set-aside sections is refused.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use flag_words::{IDENTITY, parse_decimal};
use settings::Statement;
use turn_front_end::Settings;

/// Names the statement.
const SETTINGS_FLAG: &str = "--settings";
/// Gives one key of the statement a value.
const SET_FLAG: &str = "--set";
/// The sections of a live statement a replay sets aside unread: the card's,
/// the recording's and the relay's.
const SET_ASIDE: [&str; 3] = ["card", "recording", "relay"];
/// Names the directory of the recording and its turn record.
const RECORDING_FLAG: &str = "--recording";
/// Names the file the replay's record is written to.
const RECORD_OUT_FLAG: &str = "--record-out";
/// Chooses a run in the directory.
const RUN_FLAG: &str = "--run";
/// Asks for the latest checkpoint at or before a frame.
const FROM_FRAME_FLAG: &str = "--from-frame";
/// Scores with the heads the statement names without checking them against
/// the run's.
pub const UNCHECKED_HEADS_FLAG: &str = "--unchecked-heads";

/// The usage text: one line.
pub fn usage() -> String {
    format!(
        "usage: turn_replay {RECORDING_FLAG} <DIR> {RECORD_OUT_FLAG} <FILE> \
         [{SETTINGS_FLAG} <FILE>] [{SET_FLAG} <KEY>=<VALUE>]... [{RUN_FLAG} <N>] \
         [{FROM_FRAME_FLAG} <INDEX>] [{UNCHECKED_HEADS_FLAG}]"
    )
}

/// One `--set`: a key, `section.key` or `section[index].key`, and its value
/// as TOML text.
pub type Set = (String, String);

/// The statement a replay runs under, as the command line names it.
///
/// **Clocks.** Every frame count of the settings, and of a `--set`'s value,
/// is of the recorded capture stream's clock; its waits are durations the
/// recorded readings are measured against.
#[derive(Debug, Clone, PartialEq)]
pub enum Chosen {
    /// The statement `--settings` named, read with every `--set` over it:
    /// the pipeline's configuration, and the services' a replay reads and
    /// does not use.
    Given(Box<Settings>),
    /// No `--settings`: the run's saved copy, to be read by [`read`] with
    /// these `--set`s over it, in the order given.
    Saved(Vec<Set>),
}

/// What the command line and the statement it names asked for.
///
/// **Clocks.** `statement` is as [`Chosen`] states. `from_frame` is a frame
/// of the recording's clock in its epoch. `run` and the paths are on no
/// clock.
#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    /// The statement given, or the `--set`s to lay over the run's copy.
    pub statement: Chosen,
    /// The directory holding the recording and its turn record.
    pub recording: PathBuf,
    /// The run to replay of a directory holding several; `None` names none.
    pub run: Option<u32>,
    /// The frame the replay is asked to start at or before; `None` asks for
    /// none.
    pub from_frame: Option<u64>,
    /// Where the replay's own turn record is written, as a new file.
    pub record_out: PathBuf,
    /// Whether the heads the statement names are scored with unchecked
    /// against the run's.
    pub unchecked_heads: bool,
}

/// Read the flags out of the arguments, which the caller has already
/// stripped of the program name, and the statement `--settings` names,
/// where it is given. `Err` says what was not understood: a word that is no
/// flag of these, a flag but `--set` given twice, a flag but
/// `--unchecked-heads` without a value, `--recording` or `--record-out` not
/// given; a `--set` that is not
/// `<KEY>=<VALUE>` or names a key of a section set aside; a `--run` that is
/// not a decimal `u32`; a `--from-frame` that is not a decimal `u64`; a
/// `--recording` that is not a directory; and, of `--settings`, what
/// [`read`] refuses and a file that cannot be read or is not a statement.
pub fn parse(args: &[OsString]) -> Result<Args, String> {
    let mut slots = flag_words::scan_switches(
        args,
        &[
            SETTINGS_FLAG,
            RECORDING_FLAG,
            RECORD_OUT_FLAG,
            RUN_FLAG,
            FROM_FRAME_FLAG,
        ],
        &[SET_FLAG],
        &[UNCHECKED_HEADS_FLAG],
    )?;
    let unchecked_heads = slots.switch(UNCHECKED_HEADS_FLAG);
    let settings = slots.one(SETTINGS_FLAG);
    let sets = slots
        .many(SET_FLAG)
        .into_iter()
        .map(set)
        .collect::<Result<Vec<_>, _>>()?;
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
    let statement = match settings {
        None => Chosen::Saved(sets),
        Some(path) => Chosen::Given(Box::new(read(
            settings_file::load(Path::new(&path))?,
            &sets,
        )?)),
    };
    Ok(Args {
        statement,
        recording,
        run,
        from_frame,
        record_out,
        unchecked_heads,
    })
}

/// One `--set`'s value split at its first `=` into a key and a value. `Err`
/// where it is not UTF-8, has no `=` or nothing before it, its key is not a
/// key path (`settings::section_of`'s refusal), or its key is of a section
/// set aside.
fn set(word: OsString) -> Result<Set, String> {
    let word = word
        .into_string()
        .map_err(|v| format!("{SET_FLAG} {v:?} is not UTF-8"))?;
    let Some((key, value)) = word.split_once('=').filter(|(key, _)| !key.is_empty()) else {
        return Err(format!("{SET_FLAG} {word:?} is not <KEY>=<VALUE>"));
    };
    let section = settings::section_of(key).map_err(|why| format!("{SET_FLAG} {why}"))?;
    if SET_ASIDE.contains(&section) {
        return Err(format!(
            "{SET_FLAG} {key}: [{section}] is not read by a replay"
        ));
    }
    Ok((key.to_owned(), value.to_owned()))
}

/// `statement` with each of `sets` laid over it in order, `[card]`,
/// `[recording]` and `[relay]` set aside unread, every section of a live
/// turn pipeline read, and then any other refused. `Err` is a `--set` the
/// statement refuses, behind `--set `, a section missing or not read here,
/// or a key a section's reader refuses.
pub fn read(mut statement: Statement, sets: &[Set]) -> Result<Settings, String> {
    for (key, value) in sets {
        statement
            .set(key, value)
            .map_err(|why| format!("{SET_FLAG} {why}"))?;
    }
    for name in SET_ASIDE {
        statement.set_aside(name);
    }
    let settings = Settings::read(&mut statement)?;
    statement.finish()?;
    Ok(settings)
}

#[cfg(test)]
pub(crate) mod tests {
    use statement_text::{added, cut, written};

    use super::*;

    /// `flex_assistant`'s example statement, a live one, as committed.
    pub(crate) const EXAMPLE: &str = include_str!("../../flex_assistant/settings.example.toml");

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

    /// `--recording` naming a directory that exists and `--record-out`.
    fn required() -> (tempfile::TempDir, Vec<OsString>) {
        let (dir, path) = dir();
        let line = vec![
            word("--recording"),
            path,
            word("--record-out"),
            word("/scratch/out.jsonl"),
        ];
        (dir, line)
    }

    /// The settings `text` gives, read with `sets` over it.
    fn read_with(text: &str, sets: &[(&str, &str)]) -> Result<Settings, String> {
        let sets: Vec<Set> = sets
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        read(Statement::parse(text).unwrap(), &sets)
    }

    #[test]
    fn flex_assistant_s_example_reads_whole_and_the_flags_in_any_order() {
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
        let Chosen::Given(settings) = args.statement else {
            panic!("{:?} is not the statement given", args.statement);
        };
        assert_eq!(settings.wake.words[0].name, "hey_jarvis");
        assert_eq!(settings.record.detail, turn_lines::Detail::Decisions);
    }

    #[test]
    fn recording_and_record_out_are_required_and_settings_is_not() {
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
        let (_dir, line) = required();
        let args = parse(&line).unwrap();
        assert_eq!(args.statement, Chosen::Saved(Vec::new()));
        assert_eq!(args.run, None);
        assert_eq!(args.from_frame, None);
        let both = [&word("--recording"), &path, &word("--record-out"), &out];
        assert_eq!(parse_with(EXAMPLE, &both).unwrap().run, None);
    }

    #[test]
    fn each_set_is_kept_in_order_for_the_copy_or_laid_over_the_statement_given() {
        let (_dir, mut line) = required();
        line.extend([
            word("--set"),
            word("turn_record.detail=\"everything\""),
            word("--set"),
            word("word[0].threshold=0.7"),
            word("--set"),
            word("turn_record.detail=\"decisions\""),
        ]);
        let args = parse(&line).unwrap();
        assert_eq!(
            args.statement,
            Chosen::Saved(vec![
                ("turn_record.detail".to_owned(), "\"everything\"".to_owned()),
                ("word[0].threshold".to_owned(), "0.7".to_owned()),
                ("turn_record.detail".to_owned(), "\"decisions\"".to_owned()),
            ])
        );
        let written = written(EXAMPLE).with(line);
        let Chosen::Given(settings) = parse(&written.line).unwrap().statement else {
            panic!("a statement was given");
        };
        assert_eq!(settings.record.detail, turn_lines::Detail::Decisions);
        assert_eq!(settings.wake.words[0].threshold, 0.7);
    }

    #[test]
    fn a_set_that_is_not_key_equals_value_or_of_a_section_set_aside_is_refused() {
        for (given, refused) in [
            ("turn.room", "--set \"turn.room\" is not <KEY>=<VALUE>"),
            ("=1", "--set \"=1\" is not <KEY>=<VALUE>"),
            (
                "card.name=\"x\"",
                "--set card.name: [card] is not read by a replay",
            ),
            (
                "recording.dir=\"x\"",
                "--set recording.dir: [recording] is not read by a replay",
            ),
            (
                "relay.queue_blocks=1",
                "--set relay.queue_blocks: [relay] is not read by a replay",
            ),
            (
                "card[0].x=1",
                "--set card[0].x: [card] is not read by a replay",
            ),
            (
                "card=1",
                "--set card is not section.key or section[index].key",
            ),
            (
                "card[x].y=1",
                "--set card[x].y is not section.key or section[index].key",
            ),
        ] {
            let (_dir, mut line) = required();
            line.extend([word("--set"), word(given)]);
            assert_eq!(parse(&line).unwrap_err(), refused, "{given}");
        }
    }

    #[test]
    fn a_set_the_statement_or_a_reader_refuses_is_refused_naming_it() {
        let why = read_with(EXAMPLE, &[("turn_record.detail", "everything")]).unwrap_err();
        assert!(why.starts_with("--set turn_record.detail: "), "{why}");
        let why = read_with(EXAMPLE, &[("turn_record", "1")]).unwrap_err();
        assert_eq!(
            why,
            "--set turn_record is not section.key or section[index].key"
        );
        let why = read_with(EXAMPLE, &[("word[3].threshold", "0.5")]).unwrap_err();
        assert_eq!(why, "--set word[3] is not stated: [[word]] holds 1");
        assert_eq!(
            read_with(EXAMPLE, &[("turn.stray", "1")]).unwrap_err(),
            "turn.stray is not a key this understands"
        );
        assert_eq!(
            read_with(EXAMPLE, &[("front_end_lines.detail", "\"summary\"")]).unwrap_err(),
            "[front_end_lines] is not a section this process reads"
        );
    }

    #[test]
    fn a_key_the_statement_lacks_is_given_by_a_set() {
        let text = statement_text::without(EXAMPLE, "[turn]", "listen_wait_frames");
        assert_eq!(
            read_with(&text, &[]).unwrap_err(),
            "turn.listen_wait_frames is required"
        );
        let settings = read_with(&text, &[("turn.listen_wait_frames", "128000")]).unwrap();
        assert_eq!(settings.turn.listen_wait_frames, 128_000);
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
    fn unchecked_heads_takes_no_value_and_is_given_at_most_once() {
        let (_dir, line) = required();
        assert!(!parse(&line).unwrap().unchecked_heads);
        let flag = word("--unchecked-heads");
        let with = |extra: &[&OsString]| {
            let mut all = line.clone();
            all.extend(extra.iter().copied().cloned());
            parse(&all)
        };
        assert!(with(&[&flag]).unwrap().unchecked_heads);
        assert_eq!(
            with(&[&flag, &flag]).unwrap_err(),
            "--unchecked-heads is given more than once"
        );
        assert_eq!(
            with(&[&flag, &word("yes")]).unwrap_err(),
            "\"yes\" is not a flag this understands"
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
    fn the_card_the_recording_and_the_relay_are_set_aside_whatever_they_hold() {
        let held = added(EXAMPLE, "[card]", "no_key_flex_card_knows = 1");
        let held = added(&held, "[relay]", "queue_blocks_too = \"many\"");
        read_with(&held, &[]).unwrap();
        let none = cut(&cut(&cut(EXAMPLE, "[card]"), "[recording]"), "[relay]");
        read_with(&none, &[]).unwrap();
        // A bare value and an array of tables, each where a table stood.
        let shapes = format!("card = 1\n{none}\n[[relay]]\nx = 1\n");
        read_with(&shapes, &[]).unwrap();
    }

    #[test]
    fn a_section_neither_the_pipeline_s_nor_set_aside_is_refused_by_name() {
        let text = format!("{EXAMPLE}\n[front_end_lines]\ndetail = \"summary\"\n");
        assert_eq!(
            read_with(&text, &[]).unwrap_err(),
            "[front_end_lines] is not a section this process reads"
        );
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
