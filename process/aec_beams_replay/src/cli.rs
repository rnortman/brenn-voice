//! The command line: `--settings <FILE>`, required; `--run <N>`, optional;
//! `--unchecked-heads`, a switch taking no value; each at most once and in
//! any order; and the recording's paths, one directory or one or more
//! files. A word that starts with `--` is a flag; every other word not taken
//! as a flag's value is a path, the word after `--unchecked-heads` among
//! them.
//!
//! The statement the file holds: `[front_end]` and `[front_end_lines]`,
//! required, read by `aec_beams_front_end`; `[wake]`, `[[word]]`,
//! `[deciding]`, `[listening]` and `[transcription]`, optional under the
//! chain `wake_scoring_front_end` reads them in. Any other section is
//! refused. With the wake sections the beams and one microphone are scored
//! for the wake word; with `[transcription]` the replay makes requests of the
//! service it names, and is as repeatable as that service. A directory is
//! replayed as its only run, or as run N with `--run`; files are one
//! recording, given in any order.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use aec_beams_front_end::FrontArgs;
use flag_words::{IDENTITY, parse_decimal};
use settings::Statement;
use wake_scoring_front_end::{TranscribeArgs, WakeConfig};

/// Names the statement.
const SETTINGS_FLAG: &str = "--settings";
/// Chooses a run in a directory.
const RUN_FLAG: &str = "--run";
/// Scores with the heads the statement names without checking them against
/// the run's.
pub const UNCHECKED_HEADS_FLAG: &str = "--unchecked-heads";

/// The usage text: one line.
pub fn usage() -> String {
    format!(
        "usage: aec_beams_replay {SETTINGS_FLAG} <FILE> [{RUN_FLAG} <N>] \
         [{UNCHECKED_HEADS_FLAG}] <dir | log...>"
    )
}

/// What the command line and the statement it names asked for.
///
/// **Clocks.** As each section states its own: every frame count of `front`
/// and `wake` is of the recorded capture stream's clock; `run` and `paths`
/// are on no clock.
#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub front: FrontArgs,
    /// The wake scoring's configuration, the deciding of its claims when
    /// `[deciding]` is stated, and the listening behind it when `[listening]`
    /// is; `None` when no wake section is stated.
    pub wake: Option<WakeConfig>,
    /// The service each settled utterance is transcribed by, when
    /// `[transcription]` is stated; `None` transcribes nothing.
    pub transcribe: Option<TranscribeArgs>,
    /// The run to replay of a directory holding several; `None` names none.
    pub run: Option<u32>,
    /// Whether the heads the statement names are scored with unchecked
    /// against the run's.
    pub unchecked_heads: bool,
    /// One directory, or the files of one recording, as given.
    pub paths: Vec<PathBuf>,
}

/// Read the flags and paths out of the arguments, which the caller has
/// already stripped of the program name, and the statement `--settings`
/// names. `Err` says what was not understood: a flag, a file that cannot be
/// read or is not a statement, a section missing or not read here, or a key
/// a section's reader refuses.
///
/// Each flag but `--unchecked-heads` takes the next word as its value, which
/// must not itself start with `--`; `--flag=value` is not a spelling this
/// accepts.
pub fn parse(args: &[OsString]) -> Result<Args, String> {
    let mut settings = None;
    let mut run = None;
    let mut unchecked_heads = false;
    let mut paths = Vec::new();
    let mut words = args.iter();
    // TODO(reuse-flag-scanning-loop-copied-from-flex-capture): this loop and
    // its refusal texts repeat flag_words' scan, its switches included, with
    // the paths besides.
    while let Some(word) = words.next() {
        if !word.to_string_lossy().starts_with("--") {
            paths.push(PathBuf::from(word));
            continue;
        }
        let flag = word
            .to_str()
            .ok_or_else(|| format!("{word:?} is not a flag this understands"))?;
        if flag == UNCHECKED_HEADS_FLAG {
            if unchecked_heads {
                return Err(format!("{flag} is given more than once"));
            }
            unchecked_heads = true;
            continue;
        }
        let slot: &mut Option<OsString> = match flag {
            SETTINGS_FLAG => &mut settings,
            RUN_FLAG => &mut run,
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
    let settings = settings.ok_or_else(|| format!("{SETTINGS_FLAG} is required"))?;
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
    let (front, wake, transcribe) = read(settings_file::load(Path::new(&settings))?)?;
    Ok(Args {
        front,
        wake,
        transcribe,
        run,
        unchecked_heads,
        paths,
    })
}

/// Every section of `statement` this process runs, read, and then any other
/// refused.
fn read(
    mut statement: Statement,
) -> Result<(FrontArgs, Option<WakeConfig>, Option<TranscribeArgs>), String> {
    let front = aec_beams_front_end::read(&mut statement)?;
    let wake = wake_scoring_front_end::read(&mut statement)?;
    let listening = wake.as_ref().is_some_and(|w| w.listening.is_some());
    let transcribe = wake_scoring_front_end::read_transcribing(&mut statement, listening)?;
    statement.finish()?;
    Ok((front, wake, transcribe))
}

#[cfg(test)]
pub(crate) mod tests {
    use settings::quoted;
    use statement_text::{added, cut, restated, without, written};
    use wake_scoring_front_end::{
        DecideArgs, ListenArgs, MeaningArg, PhraseAs, WakeArgs, WordArgs,
    };

    use super::*;

    /// The example statement, as committed beside the process.
    pub(crate) const EXAMPLE: &str = include_str!("../settings.example.toml");

    /// [`EXAMPLE`] with its word's head the pinned `hey_jarvis` as a file.
    pub(crate) fn example() -> String {
        let head = oww_test_data::head_path("hey_jarvis");
        restated(
            EXAMPLE,
            "[[word]]",
            "model",
            &quoted(head.to_str().unwrap()),
        )
    }

    /// The example's `[front_end]` and `[front_end_lines]` alone, the lines
    /// to `/scratch/replay.jsonl`.
    fn front_only() -> String {
        let text = cut(EXAMPLE, "[transcription]");
        let text = cut(&text, "[listening]");
        let text = cut(&text, "[deciding]");
        let text = cut(&text, "[[word]]");
        let text = cut(&text, "[wake]");
        restated(
            &text,
            "[front_end_lines]",
            "out",
            &quoted("/scratch/replay.jsonl"),
        )
    }

    /// `text` written and read with `extra` after `--settings <FILE>`.
    fn parse_with(text: &str, extra: &[&str]) -> Result<Args, String> {
        let written = written(text);
        let mut line = written.line.clone();
        line.extend(extra.iter().map(OsString::from));
        parse(&line)
    }

    #[test]
    fn the_flags_the_run_and_the_paths_are_read_in_any_place() {
        let written = written(&front_only());
        let mut line = vec![OsString::from("--run"), OsString::from("3")];
        line.extend(written.line.iter().cloned());
        line.push(OsString::from("/rec"));
        let args = parse(&line).unwrap();
        assert_eq!(args.run, Some(3));
        assert_eq!(args.paths, [PathBuf::from("/rec")]);
        assert_eq!(args.front.pipeline.cancelled_stream_key, 8);
        assert_eq!(args.front.lines.lines_out, "/scratch/replay.jsonl");

        let mut first = vec![OsString::from("b.flog"), OsString::from("a.flog")];
        first.extend(written.line.iter().cloned());
        let args = parse(&first).unwrap();
        assert_eq!(args.run, None);
        assert_eq!(
            args.paths,
            [PathBuf::from("b.flog"), PathBuf::from("a.flog")]
        );
    }

    #[test]
    fn the_front_end_s_sections_are_required() {
        assert_eq!(
            parse_with(&cut(&front_only(), "[front_end]"), &["/rec"]),
            Err("[front_end] is required".to_owned())
        );
        assert_eq!(
            parse_with(&cut(&front_only(), "[front_end_lines]"), &["/rec"]),
            Err("[front_end_lines] is required".to_owned())
        );
        assert_eq!(
            parse(&[OsString::from("/rec")]),
            Err("--settings is required".to_owned())
        );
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
                &["--settings", "x", "/rec"],
                "--settings is given more than once",
            ),
        ];
        for (extra, why) in cases {
            assert_eq!(
                parse_with(&front_only(), extra),
                Err(why.to_owned()),
                "{extra:?}"
            );
        }
    }

    #[test]
    fn a_flag_other_than_its_own_and_a_live_run_s_section_are_not_understood() {
        assert_eq!(
            parse_with(&front_only(), &["--front-end-lines", "x", "/rec"]),
            Err("\"--front-end-lines\" is not a flag this understands".to_owned())
        );
        let with_relay = format!("{}\n[relay]\nqueue_blocks = 64\n", front_only());
        assert_eq!(
            parse_with(&with_relay, &["/rec"]),
            Err("[relay] is not a section this process reads".to_owned())
        );
    }

    #[test]
    fn the_library_s_refusal_of_a_value_is_the_command_line_s() {
        let text = restated(
            &front_only(),
            "[front_end]",
            "cancelled_stream_key",
            "\"eight\"",
        );
        assert_eq!(
            parse_with(&text, &["/rec"]),
            Err("front_end.cancelled_stream_key \"eight\" is not a whole number".to_owned())
        );
    }

    #[test]
    fn without_the_wake_sections_nothing_is_scored() {
        let args = parse_with(&front_only(), &["/rec"]).unwrap();
        assert_eq!(args.wake, None);
        assert_eq!(args.transcribe, None);
    }

    /// The example through `[deciding]`, no `[listening]` or `[transcription]`.
    fn through_deciding() -> String {
        cut(&cut(EXAMPLE, "[transcription]"), "[listening]")
    }

    #[test]
    fn the_example_s_sections_are_read_each_into_its_own_value() {
        let args = parse_with(EXAMPLE, &["/rec"]).unwrap();
        let wake = args.wake.unwrap();
        assert_eq!(
            wake.scoring,
            WakeArgs {
                words: vec![WordArgs {
                    name: "hey_jarvis".to_owned(),
                    model: "models/hey_jarvis_v0.1.onnx".to_owned(),
                    threshold: 0.5,
                    meaning: MeaningArg::Address("assistant".to_owned()),
                    level_floor_db: None,
                    phrase: "hey jarvis".to_owned(),
                }],
                gain_db: 0.0,
                mic: 0,
            }
        );
        assert_eq!(
            wake.deciding,
            Some(DecideArgs {
                saying_frames: 6_400,
                source: 1,
            })
        );
        assert_eq!(
            wake.listening,
            Some(ListenArgs {
                gain_db: 0.0,
                wake_tail_frames: 8_000,
                command_wait_frames: 128_000,
                end_silence_frames: 19_968,
            })
        );
        assert_eq!(
            args.transcribe,
            Some(TranscribeArgs {
                url: "http://127.0.0.1:9".to_owned(),
                model: "small".to_owned(),
                language: None,
                wake_phrase: PhraseAs::Prompt,
            })
        );
        assert_eq!(args.front.pipeline.retain_frames, 160_000);
        assert_eq!(args.front.lines.lines_out, "front.jsonl");
    }

    #[test]
    fn each_wake_section_is_optional_in_its_chain() {
        let wake = parse_with(&through_deciding(), &["/rec"])
            .unwrap()
            .wake
            .unwrap();
        assert!(wake.deciding.is_some());
        assert_eq!(wake.listening, None);
        let scoring = cut(&through_deciding(), "[deciding]");
        let wake = parse_with(&scoring, &["/rec"]).unwrap().wake.unwrap();
        assert_eq!(wake.deciding, None);
        let listening = cut(EXAMPLE, "[transcription]");
        let args = parse_with(&listening, &["/rec"]).unwrap();
        assert!(args.wake.unwrap().listening.is_some());
        assert_eq!(args.transcribe, None);
    }

    #[test]
    fn the_chain_s_refusals_are_the_command_line_s() {
        let cases = [
            (cut(EXAMPLE, "[[word]]"), "[wake] is given without [[word]]"),
            (
                cut(&cut(EXAMPLE, "[wake]"), "[[word]]"),
                "[deciding] is given without [wake]",
            ),
            (
                cut(EXAMPLE, "[deciding]"),
                "[listening] is given without [deciding]",
            ),
            (
                cut(EXAMPLE, "[listening]"),
                "[transcription] is given without [listening]",
            ),
        ];
        for (text, why) in cases {
            assert_eq!(parse_with(&text, &["/rec"]), Err(why.to_owned()), "{why}");
        }
    }

    #[test]
    fn a_wake_value_a_section_refuses_is_refused_naming_its_key() {
        let text = restated(EXAMPLE, "[wake]", "gain_db", "\"loud\"");
        assert_eq!(
            parse_with(&text, &["/rec"]),
            Err("wake.gain_db \"loud\" is not a finite number".to_owned())
        );
        let text = restated(EXAMPLE, "[listening]", "wake_tail_frames", "0");
        assert_eq!(
            parse_with(&text, &["/rec"]),
            Err("listening.wake_tail_frames 0 is not above zero".to_owned())
        );
        let text = without(EXAMPLE, "[listening]", "end_silence_frames");
        assert_eq!(
            parse_with(&text, &["/rec"]),
            Err("listening.end_silence_frames is required".to_owned())
        );
        let text = added(EXAMPLE, "[deciding]", "loud = 1");
        assert_eq!(
            parse_with(&text, &["/rec"]),
            Err("deciding.loud is not a key this understands".to_owned())
        );
    }

    #[test]
    fn the_usage_is_one_line_naming_the_flags_and_the_recording() {
        assert_eq!(
            usage(),
            "usage: aec_beams_replay --settings <FILE> [--run <N>] [--unchecked-heads] \
             <dir | log...>"
        );
    }

    #[test]
    fn unchecked_heads_takes_no_value_and_is_given_at_most_once() {
        let args = parse_with(&front_only(), &["/rec"]).unwrap();
        assert!(!args.unchecked_heads);
        let args = parse_with(&front_only(), &["--unchecked-heads", "/rec"]).unwrap();
        assert!(args.unchecked_heads);
        assert_eq!(args.paths, [PathBuf::from("/rec")]);
        assert_eq!(
            parse_with(
                &front_only(),
                &["--unchecked-heads", "/rec", "--unchecked-heads"]
            ),
            Err("--unchecked-heads is given more than once".to_owned())
        );
        assert_eq!(
            parse_with(&front_only(), &["--unchecked-heads=yes", "/rec"]),
            Err("\"--unchecked-heads=yes\" is not a flag this understands".to_owned())
        );
    }
}
