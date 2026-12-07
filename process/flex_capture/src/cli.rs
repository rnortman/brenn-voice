//! The command line: `--settings <FILE>`, required; two flags that play a
//! file, the second only with the first; four that say a text, all or none,
//! and one that places its plays, only with them; each at most once, in any
//! order. No subcommand and no mode flag: the process has one job.
//!
//! The words are scanned by `flag_words`. The statement the file holds:
//! `[card]` and `[recording]`, required, and `[relay]`, read by `flex_card`;
//! `[front_end]` and `[front_end_lines]`, read by `aec_beams_front_end`,
//! stated with `[relay]` all or none; `[wake]`, `[[word]]`, `[deciding]` and
//! `[listening]`, read by `wake_scoring_front_end` in its chain, only with
//! the front end's. Any other section is refused, `[transcription]` among
//! them.

use std::ffi::OsString;
use std::path::Path;

use aec_beams_front_end::FrontArgs;
use flag_words::all_or_none;
use flex_card::{CardArgs, RelayArgs};
use settings::Statement;
use wake_scoring_front_end::WakeConfig;

/// The usage text: one line.
pub fn usage() -> String {
    format!(
        "usage: flex_capture {SETTINGS_FLAG} <FILE> \
         [--play <WAV> [--play-at <S[,S...]>]] \
         [--say <TEXT> --say-url <URL> --say-model <MODEL> --say-voice <VOICE> \
         [--say-at <S[,S...]>]]"
    )
}

/// The front end the statement configures, the relay it runs behind, and
/// the wake scoring behind it when asked for.
///
/// **Clocks.** Every frame count of `args`, `wake` and `relay.stall_frames`
/// is of the capture clock; `relay.queue_blocks` is a count of blocks.
#[derive(Debug, Clone, PartialEq)]
pub struct FrontFlags {
    pub args: FrontArgs,
    /// The relay between the capture and the front end: its queue, and the
    /// frames of offered blocks after which a front end for which no block
    /// was taken is given up.
    pub relay: RelayArgs,
    /// The wake scoring over the front end's rings, the deciding of its
    /// claims when `[deciding]` is stated, and the listening behind it when
    /// `[listening]` is; `None` scores nothing.
    pub wake: Option<WakeConfig>,
}

/// What to play, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayArgs {
    /// The WAV file: UTF-8, so the lines name the file played.
    pub path: String,
    /// When each play starts, in whole seconds of captured frames since the
    /// capture started, at the capture clock's nominal rate; strictly
    /// increasing, and `[0]` without `--play-at`.
    pub at_s: Vec<u32>,
}

/// What to say, when, and the service that says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SayArgs {
    /// The text, as given: at least one character that is not white space.
    pub text: String,
    /// When each play starts, as [`PlayArgs::at_s`]; `[0]` without
    /// `--say-at`.
    pub at_s: Vec<u32>,
    /// The service's base URL.
    pub url: String,
    /// The model, as the service names it.
    pub model: String,
    /// The voice, as the service names it.
    pub voice: String,
}

/// Names the statement.
const SETTINGS_FLAG: &str = "--settings";

/// The say group's flags: `--say` first, then the three it needs.
const SAY_FLAGS: [&str; 4] = ["--say", "--say-url", "--say-model", "--say-voice"];

/// This process's optional flags apart from the groups: what to play, when,
/// and when to say.
const PLAY_FLAG: &str = "--play";
const PLAY_AT_FLAG: &str = "--play-at";
const SAY_AT_FLAG: &str = "--say-at";

/// The front end's sections, stated all or none.
const FRONT_SECTIONS: [(&str, &str); 3] = [
    ("front_end", "[front_end]"),
    ("front_end_lines", "[front_end_lines]"),
    ("relay", "[relay]"),
];

/// The wake scoring's sections, each stated only with the front end's.
const WAKE_SECTIONS: [(&str, &str); 4] = [
    ("wake", "[wake]"),
    ("word", "[[word]]"),
    ("deciding", "[deciding]"),
    ("listening", "[listening]"),
];

/// What the command line and the statement it names asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    /// The card, its stream and its recording.
    pub card: CardArgs,
    /// The file to play through the card; `None` plays no file.
    pub play: Option<PlayArgs>,
    /// The text to say through the card; `None` says nothing.
    pub say: Option<SayArgs>,
    /// The front end to run behind the capture; `None` runs none.
    pub front: Option<FrontFlags>,
}

/// Read the flags out of the arguments, which the caller has already stripped of
/// the program name, and the statement `--settings` names. `Err` says what
/// was not understood: a flag, a file that cannot be read or is not a
/// statement, a section missing, stated out of its rule or not read here, or
/// a key a section's reader refuses.
///
/// Each flag takes the next word as its value, which must not itself start with
/// `--`; `--flag=value` is not a spelling this accepts.
pub fn parse(args: &[OsString]) -> Result<Args, String> {
    let known = [
        &[SETTINGS_FLAG, PLAY_FLAG, PLAY_AT_FLAG, SAY_AT_FLAG][..],
        &SAY_FLAGS,
    ]
    .concat();
    let mut slots = flag_words::scan(args, &known)?;
    let settings = flag_words::required(slots.one(SETTINGS_FLAG), SETTINGS_FLAG)?;
    let text = |value: OsString, flag: &str| {
        value
            .into_string()
            .map_err(|v| format!("{flag} {v:?} is not UTF-8"))
    };
    let play = match (slots.one(PLAY_FLAG), slots.one(PLAY_AT_FLAG)) {
        (None, None) => None,
        (None, Some(_)) => return Err("--play-at is given only with --play".to_owned()),
        (Some(path), at) => Some(PlayArgs {
            path: text(path, PLAY_FLAG)?,
            at_s: match at {
                None => vec![0],
                Some(at) => parse_starts(PLAY_AT_FLAG, &text(at, PLAY_AT_FLAG)?)?,
            },
        }),
    };
    let say_at = slots.one(SAY_AT_FLAG);
    let say = match (all_or_none(slots.take(&SAY_FLAGS), &SAY_FLAGS)?, say_at) {
        (None, None) => None,
        (None, Some(_)) => return Err("--say-at is given only with --say".to_owned()),
        (Some([said, url, model, voice]), at) => {
            let said = text(said, "--say")?;
            if synthesis::Text::new(&said).is_none() {
                return Err("--say has nothing but white space to say".to_owned());
            }
            Some(SayArgs {
                text: said,
                at_s: match at {
                    None => vec![0],
                    Some(at) => parse_starts("--say-at", &text(at, "--say-at")?)?,
                },
                url: text(url, "--say-url")?,
                model: text(model, "--say-model")?,
                voice: text(voice, "--say-voice")?,
            })
        }
    };
    let (card, front) = read(settings_file::load(Path::new(&settings))?)?;
    Ok(Args {
        card,
        play,
        say,
        front,
    })
}

/// Every section of `statement` this process runs, read, and then any other
/// refused: the card's; the front end's, all or none; the wake scoring's,
/// only with the front end's.
fn read(mut statement: Statement) -> Result<(CardArgs, Option<FrontFlags>), String> {
    let card = flex_card::read_card(&mut statement)?;
    let stated = FRONT_SECTIONS.map(|(name, _)| statement.holds(name));
    let front = if stated.iter().all(|s| !s) {
        if let Some((_, header)) = WAKE_SECTIONS.iter().find(|(name, _)| statement.holds(name)) {
            return Err(format!("{header} is given without [front_end]"));
        }
        None
    } else {
        if let Some(missing) = stated.iter().position(|s| !s) {
            let given = stated.iter().position(|s| *s).expect("one is stated");
            return Err(format!(
                "{} is required with {}",
                FRONT_SECTIONS[missing].1, FRONT_SECTIONS[given].1
            ));
        }
        let args = aec_beams_front_end::read(&mut statement)?;
        let relay = flex_card::read_relay(&mut statement)?;
        let wake = wake_scoring_front_end::read(&mut statement)?;
        Some(FrontFlags { args, relay, wake })
    };
    statement.finish()?;
    Ok((card, front))
}

/// `flag`'s value: comma-separated whole seconds, strictly increasing.
fn parse_starts(flag: &str, value: &str) -> Result<Vec<u32>, String> {
    if value.is_empty() {
        return Err(format!("{flag} is empty"));
    }
    let at_s = value
        .split(',')
        .map(|s| {
            s.parse::<u32>()
                .map_err(|_| format!("{flag} {value:?}: {s:?} is not a whole number of seconds"))
        })
        .collect::<Result<Vec<u32>, String>>()?;
    if let Some(pair) = at_s.windows(2).find(|pair| pair[1] <= pair[0]) {
        return Err(format!(
            "{flag} {value:?}: {} does not come after {}",
            pair[1], pair[0]
        ));
    }
    Ok(at_s)
}

#[cfg(test)]
pub(crate) mod tests {
    use aec_beams_front_end::{LinesArgs, PipelineArgs};
    use front_end_lines::Detail;
    use settings::quoted;
    use statement_text::{added, cut, restated, without, written};
    use wake_scoring_front_end::{DecideArgs, ListenArgs, MeaningArg, WakeArgs, WordArgs};

    use super::*;

    /// The example statement, as committed beside the process.
    pub(crate) const EXAMPLE: &str = include_str!("../settings.example.toml");

    /// The wake scoring's sections, the later first, as their headers.
    pub(crate) const WAKE_HEADERS: [&str; 4] = ["[listening]", "[deciding]", "[[word]]", "[wake]"];

    /// [`EXAMPLE`] with the wake scoring's sections left out.
    pub(crate) fn front_only() -> String {
        WAKE_HEADERS
            .iter()
            .fold(EXAMPLE.to_owned(), |text, header| cut(&text, header))
    }

    /// [`EXAMPLE`]'s card and recording alone.
    pub(crate) fn card_only() -> String {
        ["[front_end]", "[front_end_lines]", "[relay]"]
            .iter()
            .fold(front_only(), |text, header| cut(&text, header))
    }

    /// `text` written and read with `extra` after `--settings <FILE>`.
    fn parse_with(text: &str, extra: &[&str]) -> Result<Args, String> {
        parse(&written(text).with(extra.iter().copied()).line)
    }

    fn parse_text(text: &str) -> Result<Args, String> {
        parse_with(text, &[])
    }

    #[test]
    fn the_card_s_sections_are_flex_card_s_among_this_process_s() {
        let mut statement = Statement::parse(&card_only()).unwrap();
        let card = flex_card::read_card(&mut statement).unwrap();
        let want = Args {
            card,
            play: None,
            say: None,
            front: None,
        };
        assert_eq!(parse_text(&card_only()), Ok(want.clone()));
        let written = written(&card_only());
        let mut shuffled = vec![OsString::from("--play-at"), OsString::from("1")];
        shuffled.extend(written.line.iter().cloned());
        shuffled.extend(["--play".into(), "a.wav".into()]);
        let played = parse(&shuffled).unwrap();
        assert_eq!(played.card, want.card);
    }

    #[test]
    fn each_section_and_flag_is_required() {
        assert_eq!(
            parse_text(&cut(&card_only(), "[card]")),
            Err("[card] is required".to_owned())
        );
        assert_eq!(
            parse_text(&cut(&card_only(), "[recording]")),
            Err("[recording] is required".to_owned())
        );
        assert_eq!(parse(&[]), Err("--settings is required".to_owned()));
        for key in [
            "dir",
            "budget_bytes",
            "file_bytes",
            "pod_id",
            "build_commit",
            "stream_key",
            "clock_id",
        ] {
            assert_eq!(
                parse_text(&without(&card_only(), "[recording]", key)),
                Err(format!("recording.{key} is required"))
            );
        }
    }

    #[test]
    fn a_flag_or_a_section_it_does_not_read_is_refused() {
        assert_eq!(
            parse_with(&card_only(), &["--settings", "x"]).unwrap_err(),
            "--settings is given more than once"
        );
        assert_eq!(
            parse(&["--settings".into(), "--play".into()]).unwrap_err(),
            "--settings needs a value"
        );
        assert_eq!(
            parse_with(&card_only(), &["--bogus"]).unwrap_err(),
            "\"--bogus\" is not a flag this understands"
        );
        assert_eq!(
            parse_with(&card_only(), &["--card", "x"]).unwrap_err(),
            "\"--card\" is not a flag this understands"
        );
        // The transcribing is the replay's alone.
        let text = format!(
            "{}\n[transcription]\nurl = \"http://127.0.0.1:9\"\nmodel = \"small\"\n",
            EXAMPLE
        );
        assert_eq!(
            parse_text(&text).unwrap_err(),
            "[transcription] is not a section this process reads"
        );
        assert_eq!(
            parse_text(&added(&card_only(), "[card]", "loud = 1")).unwrap_err(),
            "card.loud is not a key this understands"
        );
    }

    #[test]
    fn playback_mixer_is_taken_where_stated() {
        assert_eq!(parse_text(&card_only()).unwrap().card.playback_mixer, None);
        let args = parse_text(&added(&card_only(), "[card]", "playback_mixer = [50, 60]")).unwrap();
        assert_eq!(args.card.playback_mixer, Some(vec![50, 60]));
        assert_eq!(
            parse_text(&added(
                &card_only(),
                "[card]",
                "playback_mixer = [50, \"x\"]"
            ))
            .unwrap_err(),
            "card.playback_mixer[1] \"x\" is not a whole number"
        );
    }

    #[test]
    fn play_alone_is_one_play_at_the_start() {
        let args = parse_with(&card_only(), &["--play", "/scratch/a.wav"]).unwrap();
        assert_eq!(
            args.play,
            Some(PlayArgs {
                path: "/scratch/a.wav".to_owned(),
                at_s: vec![0],
            })
        );
    }

    #[test]
    fn play_at_lists_the_starts() {
        let args = parse_with(
            &card_only(),
            &["--play", "/scratch/a.wav", "--play-at", "20,55"],
        )
        .unwrap();
        assert_eq!(args.play.unwrap().at_s, vec![20, 55]);
        let one = parse_with(&card_only(), &["--play", "a.wav", "--play-at", "10"]).unwrap();
        assert_eq!(one.play.unwrap().at_s, vec![10]);
    }

    #[test]
    fn a_play_path_that_is_not_utf8_is_refused() {
        use std::os::unix::ffi::OsStringExt;
        let written = written(&card_only()).with([
            OsString::from("--play"),
            OsString::from_vec(b"\xff.wav".to_vec()),
        ]);
        assert_eq!(
            parse(&written.line).unwrap_err(),
            "--play \"\\xFF.wav\" is not UTF-8"
        );
    }

    #[test]
    fn play_at_without_play_is_refused() {
        assert_eq!(
            parse_with(&card_only(), &["--play-at", "10"]).unwrap_err(),
            "--play-at is given only with --play"
        );
    }

    #[test]
    fn a_play_at_list_that_is_empty_not_numbers_or_not_increasing_is_refused() {
        assert_eq!(
            parse_with(&card_only(), &["--play", "a.wav", "--play-at", ""]).unwrap_err(),
            "--play-at is empty"
        );
        for (list, why) in [
            ("ten", "\"ten\" is not a whole number of seconds"),
            ("10,", "\"\" is not a whole number of seconds"),
            ("1.5", "\"1.5\" is not a whole number of seconds"),
            ("-1", "\"-1\" is not a whole number of seconds"),
            (
                "4294967296",
                "\"4294967296\" is not a whole number of seconds",
            ),
            ("20,10", "10 does not come after 20"),
            ("10,10", "10 does not come after 10"),
        ] {
            let err =
                parse_with(&card_only(), &["--play", "a.wav", "--play-at", list]).unwrap_err();
            assert_eq!(err, format!("--play-at {list:?}: {why}"), "{list}");
        }
    }

    #[test]
    fn play_and_play_at_are_not_repeated() {
        assert_eq!(
            parse_with(&card_only(), &["--play", "a.wav", "--play", "b.wav"]).unwrap_err(),
            "--play is given more than once"
        );
        assert_eq!(
            parse_with(
                &card_only(),
                &["--play", "a.wav", "--play-at", "1", "--play-at", "2"]
            )
            .unwrap_err(),
            "--play-at is given more than once"
        );
    }

    const SAY_SERVICE: [&str; 6] = [
        "--say-url",
        "http://127.0.0.1:8000",
        "--say-model",
        "kokoro",
        "--say-voice",
        "af_heart",
    ];

    /// [`SAY_SERVICE`], `extra`, then `--say` with `text` as one word.
    fn saying<'a>(extra: &[&'a str], text: &'a str) -> Vec<&'a str> {
        let mut w = SAY_SERVICE.to_vec();
        w.extend(extra);
        w.extend(["--say", text]);
        w
    }

    #[test]
    fn say_with_its_service_is_one_play_at_the_start() {
        let args = parse_with(&card_only(), &saying(&[], " Hello there. ")).unwrap();
        assert_eq!(
            args.say,
            Some(SayArgs {
                text: " Hello there. ".to_owned(),
                at_s: vec![0],
                url: "http://127.0.0.1:8000".to_owned(),
                model: "kokoro".to_owned(),
                voice: "af_heart".to_owned(),
            })
        );
        assert_eq!(args.play, None);
    }

    #[test]
    fn say_at_lists_the_starts_and_say_goes_with_play() {
        let extra = ["--say-at", "10,11", "--play", "a.wav", "--play-at", "5"];
        let args = parse_with(&card_only(), &saying(&extra, "hi")).unwrap();
        assert_eq!(args.say.unwrap().at_s, vec![10, 11]);
        assert_eq!(args.play.unwrap().at_s, vec![5]);
    }

    #[test]
    fn say_and_its_service_are_given_together() {
        assert_eq!(
            parse_with(
                &card_only(),
                &[
                    "--say-url",
                    "http://127.0.0.1:8000",
                    "--say-model",
                    "kokoro",
                    "--say",
                    "hi"
                ]
            )
            .unwrap_err(),
            "--say-voice is required with --say"
        );
        assert_eq!(
            parse_with(&card_only(), &["--say-model", "kokoro"]).unwrap_err(),
            "--say is required with --say-model"
        );
        assert_eq!(
            parse_with(&card_only(), &SAY_SERVICE).unwrap_err(),
            "--say is required with --say-url"
        );
    }

    #[test]
    fn say_at_alone_is_refused() {
        assert_eq!(
            parse_with(&card_only(), &["--say-at", "10"]).unwrap_err(),
            "--say-at is given only with --say"
        );
    }

    #[test]
    fn a_say_of_white_space_is_refused() {
        for blank in ["", " ", " \t "] {
            let err = parse_with(&card_only(), &saying(&[], blank)).unwrap_err();
            assert_eq!(err, "--say has nothing but white space to say", "{blank:?}");
        }
    }

    #[test]
    fn say_at_is_read_as_play_at_is() {
        for (list, why) in [
            ("10,10", "10 does not come after 10"),
            ("1,x", "\"x\" is not a whole number of seconds"),
        ] {
            let err = parse_with(&card_only(), &saying(&["--say-at", list], "hi")).unwrap_err();
            assert_eq!(err, format!("--say-at {list:?}: {why}"), "{list}");
        }
    }

    #[test]
    fn the_say_flags_are_not_repeated() {
        for (extra, flag) in [
            (&["--say-at", "1", "--say-at", "2"][..], "--say-at"),
            (&["--say-url", "http://127.0.0.1:9"][..], "--say-url"),
            (&["--say-model", "m"][..], "--say-model"),
            (&["--say-voice", "v"][..], "--say-voice"),
        ] {
            let err = parse_with(&card_only(), &saying(extra, "hi")).unwrap_err();
            assert_eq!(err, format!("{flag} is given more than once"), "{extra:?}");
        }
        let mut twice = saying(&[], "hi");
        twice.extend(["--say", "again"]);
        assert_eq!(
            parse_with(&card_only(), &twice).unwrap_err(),
            "--say is given more than once"
        );
    }

    #[test]
    fn the_front_end_s_sections_are_read() {
        let args = parse_text(&front_only()).unwrap();
        let front = args.front.clone().unwrap();
        assert_eq!(
            front,
            FrontFlags {
                args: FrontArgs {
                    pipeline: PipelineArgs {
                        cancelled_stream_key: 8,
                        beams_stream_key: 9,
                        canceller_partitions: 16,
                        canceller_drift: 0.99999,
                        array_mics: 4,
                        array_spacing_frames: 1.54,
                        beam_angles_deg: vec![30.0, 90.0, 150.0],
                        retain_frames: 200_000,
                        reference_block_frames: 256,
                        reference_floor: 1e-6,
                    },
                    lines: LinesArgs {
                        lines: Detail::Messages,
                        lines_out: "front.jsonl".to_owned(),
                    },
                },
                relay: RelayArgs {
                    queue_blocks: 100,
                    stall_frames: 160_000,
                },
                wake: None,
            }
        );
        let summary = restated(
            &front_only(),
            "[front_end_lines]",
            "detail",
            &quoted("summary"),
        );
        assert_eq!(
            parse_text(&summary)
                .unwrap()
                .front
                .unwrap()
                .args
                .lines
                .lines,
            Detail::Summary
        );
        assert_eq!(parse_text(&card_only()).unwrap().front, None);
    }

    #[test]
    fn the_front_end_s_sections_are_all_or_none() {
        let cases = [
            (
                "[front_end]",
                "[front_end] is required with [front_end_lines]",
            ),
            (
                "[front_end_lines]",
                "[front_end_lines] is required with [front_end]",
            ),
            ("[relay]", "[relay] is required with [front_end]"),
        ];
        for (header, why) in cases {
            assert_eq!(
                parse_text(&cut(&front_only(), header)).unwrap_err(),
                why,
                "{header}"
            );
        }
        let relay_alone = format!(
            "{}\n[relay]\nqueue_blocks = 64\nstall_frames = 160000\n",
            card_only()
        );
        assert_eq!(
            parse_text(&relay_alone).unwrap_err(),
            "[front_end] is required with [relay]"
        );
    }

    #[test]
    fn the_relay_s_refusals_are_flex_card_s() {
        for (key, value) in [("queue_blocks", "1"), ("stall_frames", "0")] {
            let text = restated(&front_only(), "[relay]", key, value);
            let mut statement = Statement::parse(&text).unwrap();
            assert_eq!(
                parse_text(&text).unwrap_err(),
                flex_card::read_relay(&mut statement).unwrap_err(),
                "{key}"
            );
        }
        assert_eq!(
            parse_text(&without(&front_only(), "[relay]", "stall_frames")).unwrap_err(),
            "relay.stall_frames is required"
        );
        let least = restated(&front_only(), "[relay]", "queue_blocks", "2");
        let least = restated(&least, "[relay]", "stall_frames", "1");
        assert_eq!(
            parse_text(&least).unwrap().front.unwrap().relay,
            RelayArgs {
                queue_blocks: 2,
                stall_frames: 1,
            }
        );
    }

    #[test]
    fn the_library_s_refusal_of_a_front_end_value_is_the_command_line_s() {
        let text = restated(&front_only(), "[front_end]", "canceller_drift", "nan");
        assert_eq!(
            parse_text(&text).unwrap_err(),
            "front_end.canceller_drift nan is not a finite number"
        );
        let text = restated(&front_only(), "[front_end_lines]", "out", "\"\"");
        assert_eq!(
            parse_text(&text).unwrap_err(),
            "front_end_lines.out is empty"
        );
    }

    #[test]
    fn the_wake_sections_are_read_with_the_front_end_s() {
        let args = parse_text(EXAMPLE).unwrap();
        let front = args.front.clone().unwrap();
        let wake = front.wake.clone().unwrap();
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
                gain_db: 6.0,
                mic: 1,
            }
        );
        assert_eq!(
            wake.deciding,
            Some(DecideArgs {
                saying_frames: 9_600,
                source: 2,
            })
        );
        assert_eq!(
            wake.listening,
            Some(ListenArgs {
                gain_db: 6.0,
                wake_tail_frames: 8_000,
                command_wait_frames: 128_000,
                end_silence_frames: 19_968,
            })
        );
        let plain = parse_text(&front_only()).unwrap();
        assert_eq!(
            FrontFlags {
                wake: None,
                ..front
            },
            plain.front.unwrap()
        );
        let scoring = cut(&cut(EXAMPLE, "[listening]"), "[deciding]");
        let wake = parse_text(&scoring).unwrap().front.unwrap().wake.unwrap();
        assert_eq!((wake.deciding, wake.listening), (None, None));
    }

    #[test]
    fn the_wake_sections_are_only_with_the_front_end_s_and_in_their_chain() {
        let without_front = ["[front_end]", "[front_end_lines]", "[relay]"]
            .iter()
            .fold(EXAMPLE.to_owned(), |text, header| cut(&text, header));
        assert_eq!(
            parse_text(&without_front).unwrap_err(),
            "[wake] is given without [front_end]"
        );
        let listening_alone = format!(
            "{}\n[listening]\ngain_db = 0\nwake_tail_frames = 1\ncommand_wait_frames = 1\n\
             end_silence_frames = 19968\n",
            card_only()
        );
        assert_eq!(
            parse_text(&listening_alone).unwrap_err(),
            "[listening] is given without [front_end]"
        );
        assert_eq!(
            parse_text(&cut(EXAMPLE, "[[word]]")).unwrap_err(),
            "[wake] is given without [[word]]"
        );
        assert_eq!(
            parse_text(&cut(EXAMPLE, "[deciding]")).unwrap_err(),
            "[listening] is given without [deciding]"
        );
    }

    #[test]
    fn the_library_s_refusal_of_a_wake_value_is_the_command_line_s() {
        let text = restated(EXAMPLE, "[[word]]", "threshold", "1");
        assert_eq!(
            parse_text(&text).unwrap_err(),
            "word[0].threshold 1 is not a number inside (0, 1)"
        );
        let text = restated(EXAMPLE, "[listening]", "command_wait_frames", "0");
        assert_eq!(
            parse_text(&text).unwrap_err(),
            "listening.command_wait_frames 0 is not above zero"
        );
        let text = restated(EXAMPLE, "[listening]", "end_silence_frames", "4096");
        assert_eq!(
            parse_text(&text).unwrap_err(),
            "listening.end_silence_frames 4096 is not above 4096, the frames of quiet that \
             end a run of speech"
        );
        let text = restated(EXAMPLE, "[[word]]", "meaning", &quoted("command"));
        assert_eq!(
            parse_text(&text).unwrap_err(),
            "word[0].route is not taken with word[0].meaning \"command\""
        );
    }

    #[test]
    fn the_usage_is_one_line_naming_the_flags() {
        let usage = usage();
        assert!(!usage.contains('\n'), "{usage}");
        assert!(
            usage.starts_with("usage: flex_capture --settings <FILE> [--play <WAV>"),
            "{usage}"
        );
    }
}
