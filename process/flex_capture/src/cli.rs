//! The command line: eleven flags required, four of the stream and seven of
//! its recording, two of the card optional, two that play a file, the second only with
//! the first, four that say a text, all or none, and one that places its
//! plays, only with them, those that run the front end, all or none, four
//! that score the wake word behind it, all or none and only with the front
//! end's, and
//! four that decide its claims, all or none and only with the wake flags,
//! and three that listen after each granted address, all or none and only
//! with the deciding flags; each at most once, in any order.
//! No subcommand and no mode flag: the process has one job.
//!
//! The words are scanned by `flag_words`. The card's and its recording's
//! flags and the queue's, their values and their usage texts are
//! `flex_card`'s. The front end's flags ([`FLAGS`]), their values and their
//! usage text are `aec_beams_front_end`'s. The four wake flags, the four
//! deciding flags and the three listening flags, their values and their
//! usage texts are `wake_scoring_front_end`'s.

use std::ffi::OsString;

use aec_beams_front_end::{FLAGS, FrontArgs, USAGE_FLAGS, USAGE_NOTES};
use flag_words::all_or_none;
use flex_card::{
    CARD_FLAGS, CARD_USAGE_FLAGS, CardArgs, OP_ALL_FLAG, PLAYBACK_MIXER_FLAG,
    PLAYBACK_MIXER_USAGE_NOTES, QUEUE_FLAG, QUEUE_USAGE_FLAGS, QUEUE_USAGE_NOTES,
};
use wake_scoring_front_end::{DECIDE_FLAGS, FLAGS as WAKE_FLAGS, LISTEN_FLAGS, WakeConfig};

/// The usage text: the card's flags, then this process's, then the front
/// end's, the queue's after the library's, then the wake scoring's, then
/// the deciding's, then the listening's, and what holds of them.
pub fn usage() -> String {
    format!(
        "usage: flex_capture {CARD_USAGE_FLAGS} \
         [--play <WAV> [--play-at <S[,S...]>]] \
         [--say <TEXT> --say-url <URL> --say-model <MODEL> --say-voice <VOICE> \
         [--say-at <S[,S...]>]] \
         [{USAGE_FLAGS} {QUEUE_USAGE_FLAGS}] \
         [{wake_usage}] [{decide_usage}] [{listen_usage}]\n\
         --say's text is synthesised once, before the capture opens, by a request \
         to the OpenAI-compatible service at --say-url (plain http), at --rate; a \
         run with it is as repeatable as the service. --play-at and --say-at are \
         whole seconds of captured frames, strictly increasing, 0 when absent. \
         With --play or --say the playback device is opened, and starts closer \
         together than a play is long wait their turn, two at most; one more is \
         rejected. \
         {PLAYBACK_MIXER_USAGE_NOTES} Without {PLAYBACK_MIXER_FLAG} the mixer is \
         neither read nor written. \
         The front-end flags are given all or none. {QUEUE_USAGE_NOTES} {USAGE_NOTES} \
         The wake flags are given all or none, and only with the front-end flags. \
         {wake_notes} \
         The deciding flags are given all or none, and only with the wake flags. \
         {decide_notes} \
         The listening flags are given all or none, and only with the deciding flags. \
         {listen_notes}",
        wake_usage = wake_scoring_front_end::USAGE_FLAGS,
        wake_notes = wake_scoring_front_end::USAGE_NOTES,
        decide_usage = wake_scoring_front_end::DECIDE_USAGE_FLAGS,
        decide_notes = wake_scoring_front_end::DECIDE_USAGE_NOTES,
        listen_usage = wake_scoring_front_end::LISTEN_USAGE_FLAGS,
        listen_notes = wake_scoring_front_end::LISTEN_USAGE_NOTES,
    )
}

/// The front-end flags, given all or none: the library's in their order, then
/// [`QUEUE_FLAG`].
const FRONT_FLAGS: [&str; FLAGS.len() + 1] = {
    let mut all = [QUEUE_FLAG; FLAGS.len() + 1];
    let mut i = 0;
    while i < FLAGS.len() {
        all[i] = FLAGS[i];
        i += 1;
    }
    all
};

/// The front end the command line configures, the queue it runs behind, and
/// the wake scoring behind it when asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct FrontFlags {
    pub args: FrontArgs,
    /// The queue between the capture and the front end, in blocks; at least
    /// `block_relay::MIN_QUEUE_BLOCKS`.
    pub queue_blocks: usize,
    /// The wake scoring over the front end's rings, the deciding of its
    /// claims when the deciding flags are given, and the listening behind it
    /// when the listening flags are; `None` scores nothing.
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

/// The say group's flags: `--say` first, then the three it needs.
const SAY_FLAGS: [&str; 4] = ["--say", "--say-url", "--say-model", "--say-voice"];

/// This process's optional flags apart from the groups: what to play, when,
/// and when to say.
const PLAY_FLAG: &str = "--play";
const PLAY_AT_FLAG: &str = "--play-at";
const SAY_AT_FLAG: &str = "--say-at";

/// What the command line asked for.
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
/// the program name. `Err` says what was not understood.
///
/// Each flag takes the next word as its value, which must not itself start with
/// `--`; `--flag=value` is not a spelling this accepts.
pub fn parse(args: &[OsString]) -> Result<Args, String> {
    let known = [
        &CARD_FLAGS[..],
        &[
            OP_ALL_FLAG,
            PLAYBACK_MIXER_FLAG,
            PLAY_FLAG,
            PLAY_AT_FLAG,
            SAY_AT_FLAG,
        ],
        &SAY_FLAGS,
        &FRONT_FLAGS,
        &WAKE_FLAGS,
        &DECIDE_FLAGS,
        &LISTEN_FLAGS,
    ]
    .concat();
    let mut slots = flag_words::scan(args, &known)?;
    let wake = all_or_none(slots.take(&WAKE_FLAGS), &WAKE_FLAGS)?;
    let front = slots.take(&FRONT_FLAGS);
    if wake.is_some() && front.iter().all(Option::is_none) {
        return Err(format!(
            "{} is given without the front-end flags",
            WAKE_FLAGS[0]
        ));
    }
    let deciding =
        wake_scoring_front_end::parse_deciding_group(slots.take(&DECIDE_FLAGS), wake.is_some())?;
    let listening = wake_scoring_front_end::parse_listening_group(
        slots.take(&LISTEN_FLAGS),
        deciding.is_some(),
    )?;
    let text = |value: OsString, flag: &str| {
        value
            .into_string()
            .map_err(|v| format!("{flag} {v:?} is not UTF-8"))
    };

    let card = flex_card::parse_card(
        flag_words::all_required(slots.take(&CARD_FLAGS), &CARD_FLAGS)?,
        slots.one(OP_ALL_FLAG),
        slots.one(PLAYBACK_MIXER_FLAG),
    )?;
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
    let front = match (parse_front(front)?, wake) {
        (Some(front), Some(wake)) => Some(FrontFlags {
            wake: Some(WakeConfig {
                scoring: wake_scoring_front_end::parse(wake)?,
                deciding,
                listening,
            }),
            ..front
        }),
        (front, _) => front,
    };
    Ok(Args {
        card,
        play,
        say,
        front,
    })
}

/// The front-end flags' values, in [`FRONT_FLAGS`]' order: all or none. The
/// wake scoring is left unset.
fn parse_front(
    values: [Option<OsString>; FRONT_FLAGS.len()],
) -> Result<Option<FrontFlags>, String> {
    let Some([front @ .., queue]) = all_or_none(values, &FRONT_FLAGS)? else {
        return Ok(None);
    };
    Ok(Some(FrontFlags {
        args: aec_beams_front_end::parse(front)?,
        queue_blocks: flex_card::parse_queue(queue)?,
        wake: None,
    }))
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
mod tests {
    use aec_beams_front_end::{LinesArgs, PipelineArgs};
    use front_end_lines::Detail;
    use wake_scoring_front_end::{DecideArgs, ListenArgs, WakeArgs};

    use super::*;

    fn words(line: &str) -> Vec<OsString> {
        line.split_whitespace().map(OsString::from).collect()
    }

    const FULL: &str = "--card Flex --rate 16000 --format s16_le --roles beam0,mic0,reference \
        --record-dir /scratch/rec --record-budget-bytes 41943040 \
        --record-file-bytes 8388608 --pod-id bench \
        --build-commit 0123456789abcdef0123456789ABCDEF01234567 --stream-key 7 --clock-id 3";

    #[test]
    fn the_card_s_flags_are_flex_card_s_among_this_process_s() {
        let card = flex_card::parse_card(
            words(FULL)
                .into_iter()
                .skip(1)
                .step_by(2)
                .collect::<Vec<_>>()
                .try_into()
                .unwrap(),
            None,
            None,
        )
        .unwrap();
        let want = Args {
            card,
            play: None,
            say: None,
            front: None,
        };
        assert_eq!(parse(&words(FULL)), Ok(want.clone()));
        let mut shuffled = words(FULL);
        shuffled.rotate_left(8);
        assert_eq!(parse(&shuffled), Ok(want));
    }

    #[test]
    fn each_flag_is_required() {
        for flag in [
            "--card",
            "--rate",
            "--format",
            "--roles",
            "--record-dir",
            "--record-budget-bytes",
            "--record-file-bytes",
            "--pod-id",
            "--build-commit",
            "--stream-key",
            "--clock-id",
        ] {
            let mut w = words(FULL);
            let at = w.iter().position(|x| x == flag).unwrap();
            w.drain(at..at + 2);
            let err = parse(&w).unwrap_err();
            assert_eq!(err, format!("{flag} is required"));
        }
    }

    #[test]
    fn no_flag_is_repeated() {
        let err = parse(&words(&format!("{FULL} --rate 48000"))).unwrap_err();
        assert_eq!(err, "--rate is given more than once");
        let twice = parse(&words(&format!("{FULL} --record-dir /scratch/b")));
        assert_eq!(twice.unwrap_err(), "--record-dir is given more than once");
        for flag in ["--stream-key", "--clock-id"] {
            assert_eq!(
                parse(&words(&format!("{FULL} {flag} 7"))).unwrap_err(),
                format!("{flag} is given more than once")
            );
        }
    }

    #[test]
    fn a_flag_needs_a_value_that_is_not_a_flag() {
        assert_eq!(
            parse(&words("--card --rate 16000")).unwrap_err(),
            "--card needs a value"
        );
        assert_eq!(
            parse(&words(&format!("{FULL} --bogus"))).unwrap_err(),
            "\"--bogus\" is not a flag this understands"
        );
        // The transcribing is the replay's alone.
        assert_eq!(
            parse(&words(&format!(
                "{FULL} --transcribe-url http://127.0.0.1:9"
            )))
            .unwrap_err(),
            "\"--transcribe-url\" is not a flag this understands"
        );
        assert!(parse(&words(&FULL.replace(" beam0,mic0,reference", ""))).is_err());
    }

    const REFERENCE_ON_CHANNEL_0: &str = "12,0,1,0,1,2,7,3,1,1,1,3";

    #[test]
    fn op_all_is_taken_in_any_place() {
        let last = parse(&words(&format!("{FULL} --op-all {REFERENCE_ON_CHANNEL_0}"))).unwrap();
        assert_eq!(
            last.card.op_all,
            Some([12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3])
        );
        let first = parse(&words(&format!("--op-all {REFERENCE_ON_CHANNEL_0} {FULL}"))).unwrap();
        assert_eq!(first, last);
    }

    #[test]
    fn op_all_is_not_repeated_and_needs_a_value() {
        let err = parse(&words(&format!(
            "{FULL} --op-all {REFERENCE_ON_CHANNEL_0} --op-all {REFERENCE_ON_CHANNEL_0}"
        )))
        .unwrap_err();
        assert_eq!(err, "--op-all is given more than once");
        assert_eq!(
            parse(&words(&format!("{FULL} --op-all"))).unwrap_err(),
            "--op-all needs a value"
        );
    }

    #[test]
    fn playback_mixer_is_taken_with_or_without_and_in_any_place() {
        assert_eq!(parse(&words(FULL)).unwrap().card.playback_mixer, None);
        let last = parse(&words(&format!("{FULL} --playback-mixer 50,60"))).unwrap();
        assert_eq!(last.card.playback_mixer, Some(vec![50, 60]));
        let first = parse(&words(&format!("--playback-mixer 50,60 {FULL}"))).unwrap();
        assert_eq!(first, last);
        assert_eq!(
            parse(&words(&format!(
                "{FULL} --playback-mixer 50 --playback-mixer 60"
            )))
            .unwrap_err(),
            "--playback-mixer is given more than once"
        );
        assert_eq!(
            parse(&words(&format!("{FULL} --playback-mixer 50,x"))).unwrap_err(),
            "--playback-mixer \"50,x\": figure 1, \"x\", is not a decimal integer"
        );
        assert!(usage().contains("[--playback-mixer <v0,v1,...>]"));
        assert!(usage().contains(&format!(
            "{PLAYBACK_MIXER_USAGE_NOTES} Without --playback-mixer the mixer is neither read \
             nor written."
        )));
    }

    #[test]
    fn an_empty_command_line_is_refused() {
        assert_eq!(parse(&[]).unwrap_err(), "--card is required");
    }

    #[test]
    fn play_alone_is_one_play_at_the_start() {
        let args = parse(&words(&format!("{FULL} --play /scratch/a.wav"))).unwrap();
        assert_eq!(
            args.play,
            Some(PlayArgs {
                path: "/scratch/a.wav".to_owned(),
                at_s: vec![0],
            })
        );
    }

    #[test]
    fn play_at_lists_the_starts_in_any_place() {
        let last = parse(&words(&format!(
            "{FULL} --play /scratch/a.wav --play-at 20,55"
        )))
        .unwrap();
        assert_eq!(last.play.as_ref().unwrap().at_s, vec![20, 55]);
        let first = parse(&words(&format!(
            "--play-at 20,55 {FULL} --play /scratch/a.wav"
        )))
        .unwrap();
        assert_eq!(first, last);
        let one = parse(&words(&format!("{FULL} --play a.wav --play-at 10"))).unwrap();
        assert_eq!(one.play.unwrap().at_s, vec![10]);
    }

    #[test]
    fn play_at_without_play_is_refused() {
        assert_eq!(
            parse(&words(&format!("{FULL} --play-at 10"))).unwrap_err(),
            "--play-at is given only with --play"
        );
    }

    #[test]
    fn a_play_at_list_that_is_empty_not_numbers_or_not_increasing_is_refused() {
        let mut w = words(&format!("{FULL} --play a.wav --play-at 1"));
        let at = w.len() - 1;
        w[at] = OsString::new();
        assert_eq!(parse(&w).unwrap_err(), "--play-at is empty");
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
            let err = parse(&words(&format!("{FULL} --play a.wav --play-at {list}"))).unwrap_err();
            assert_eq!(err, format!("--play-at {list:?}: {why}"), "{list}");
        }
    }

    #[test]
    fn play_and_play_at_are_not_repeated() {
        assert_eq!(
            parse(&words(&format!("{FULL} --play a.wav --play b.wav"))).unwrap_err(),
            "--play is given more than once"
        );
        assert_eq!(
            parse(&words(&format!(
                "{FULL} --play a.wav --play-at 1 --play-at 2"
            )))
            .unwrap_err(),
            "--play-at is given more than once"
        );
    }

    const SAY_SERVICE: &str =
        "--say-url http://127.0.0.1:8000 --say-model kokoro --say-voice af_heart";

    /// `line`'s words, then `--say` with `text` as one word.
    fn saying(line: &str, text: &str) -> Vec<OsString> {
        let mut w = words(line);
        w.push("--say".into());
        w.push(text.into());
        w
    }

    #[test]
    fn say_with_its_service_is_one_play_at_the_start() {
        let args = parse(&saying(&format!("{FULL} {SAY_SERVICE}"), " Hello there. ")).unwrap();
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
        let args = parse(&saying(
            &format!("--say-at 10,11 {FULL} --play a.wav --play-at 5 {SAY_SERVICE}"),
            "hi",
        ))
        .unwrap();
        assert_eq!(args.say.unwrap().at_s, vec![10, 11]);
        assert_eq!(args.play.unwrap().at_s, vec![5]);
    }

    #[test]
    fn say_and_its_service_are_given_together() {
        assert_eq!(
            parse(&saying(
                &format!("{FULL} --say-url http://127.0.0.1:8000 --say-model kokoro"),
                "hi"
            ))
            .unwrap_err(),
            "--say-voice is required with --say"
        );
        assert_eq!(
            parse(&words(&format!("{FULL} --say-model kokoro"))).unwrap_err(),
            "--say is required with --say-model"
        );
        assert_eq!(
            parse(&words(&format!("{FULL} {SAY_SERVICE}"))).unwrap_err(),
            "--say is required with --say-url"
        );
    }

    #[test]
    fn say_at_alone_is_refused() {
        assert_eq!(
            parse(&words(&format!("{FULL} --say-at 10"))).unwrap_err(),
            "--say-at is given only with --say"
        );
    }

    #[test]
    fn a_say_of_white_space_is_refused() {
        for blank in ["", " ", " \t "] {
            let mut w = words(&format!("{FULL} {SAY_SERVICE}"));
            w.push("--say".into());
            w.push(blank.into());
            let err = parse(&w).unwrap_err();
            assert_eq!(err, "--say has nothing but white space to say", "{blank:?}");
        }
    }

    #[test]
    fn say_at_is_read_as_play_at_is() {
        for (list, why) in [
            ("10,10", "10 does not come after 10"),
            ("1,x", "\"x\" is not a whole number of seconds"),
        ] {
            let err = parse(&saying(
                &format!("{FULL} {SAY_SERVICE} --say-at {list}"),
                "hi",
            ))
            .unwrap_err();
            assert_eq!(err, format!("--say-at {list:?}: {why}"), "{list}");
        }
    }

    #[test]
    fn the_say_flags_are_not_repeated() {
        for (extra, flag) in [
            ("--say-at 1 --say-at 2", "--say-at"),
            ("--say-url http://127.0.0.1:9", "--say-url"),
            ("--say-model m", "--say-model"),
            ("--say-voice v", "--say-voice"),
        ] {
            let err = parse(&saying(&format!("{FULL} {SAY_SERVICE} {extra}"), "hi")).unwrap_err();
            assert_eq!(err, format!("{flag} is given more than once"), "{extra}");
        }
        let mut twice = saying(&format!("{FULL} {SAY_SERVICE}"), "hi");
        twice.extend(["--say".into(), "again".into()]);
        assert_eq!(parse(&twice).unwrap_err(), "--say is given more than once");
    }

    const FRONT: &str = "--cancelled-stream-key 8 --beams-stream-key 9 \
        --canceller-partitions 16 --canceller-drift 0.99999 --array-mics 4 \
        --array-spacing-frames 1.54 --beam-angles-deg 30,90,150 --retain-frames 16000 \
        --reference-block-frames 256 --reference-floor 1e-6 \
        --front-end-queue-blocks 100 --front-end-lines messages \
        --front-end-lines-out /scratch/front.jsonl";

    /// `FRONT` with `flag`'s value replaced by `value`.
    fn front_with(flag: &str, value: &str) -> Vec<OsString> {
        let mut w = words(&format!("{FULL} {FRONT}"));
        let at = w.iter().position(|x| x == flag).unwrap() + 1;
        w[at] = OsString::from(value);
        w
    }

    #[test]
    fn the_front_end_flags_in_any_place() {
        let args = parse(&words(&format!("{FULL} {FRONT}"))).unwrap();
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
                        retain_frames: 16_000,
                        reference_block_frames: 256,
                        reference_floor: 1e-6,
                    },
                    lines: LinesArgs {
                        lines: Detail::Messages,
                        lines_out: "/scratch/front.jsonl".to_owned(),
                    },
                },
                queue_blocks: 100,
                wake: None,
            }
        );
        assert_eq!(parse(&words(&format!("{FRONT} {FULL}"))).unwrap(), args);
        let summary = parse(&front_with("--front-end-lines", "summary")).unwrap();
        assert_eq!(summary.front.unwrap().args.lines.lines, Detail::Summary);
        assert_eq!(parse(&words(FULL)).unwrap().front, None);
    }

    #[test]
    fn the_usage_states_the_queue_after_the_library_s_flags() {
        let usage = usage();
        assert!(
            usage.contains(&format!(
                "[{USAGE_FLAGS} --front-end-queue-blocks <N>] [{}] [{}] [{}]\n",
                wake_scoring_front_end::USAGE_FLAGS,
                wake_scoring_front_end::DECIDE_USAGE_FLAGS,
                wake_scoring_front_end::LISTEN_USAGE_FLAGS
            )),
            "{usage}"
        );
        assert!(usage.contains(USAGE_NOTES), "{usage}");
        assert!(
            usage.ends_with(&format!(
                "The wake flags are given all or none, and only with the front-end flags. {} \
                 The deciding flags are given all or none, and only with the wake flags. {} \
                 The listening flags are given all or none, and only with the deciding \
                 flags. {}",
                wake_scoring_front_end::USAGE_NOTES,
                wake_scoring_front_end::DECIDE_USAGE_NOTES,
                wake_scoring_front_end::LISTEN_USAGE_NOTES
            )),
            "{usage}"
        );
        assert!(
            usage.contains("--front-end-queue-blocks is at least 2: "),
            "{usage}"
        );
    }

    #[test]
    fn the_front_end_flags_are_all_or_none() {
        for (i, flag) in FRONT_FLAGS.iter().enumerate() {
            let mut w = words(&format!("{FULL} {FRONT}"));
            let at = w.iter().position(|x| x == flag).unwrap();
            w.drain(at..at + 2);
            let given = if i == 0 {
                FRONT_FLAGS[1]
            } else {
                FRONT_FLAGS[0]
            };
            assert_eq!(
                parse(&w).unwrap_err(),
                format!("{flag} is required with {given}")
            );
        }
        let one = parse(&words(&format!("{FULL} --retain-frames 300"))).unwrap_err();
        assert_eq!(
            one,
            "--cancelled-stream-key is required with --retain-frames"
        );
        let twice = parse(&words(&format!("{FULL} {FRONT} --array-mics 4"))).unwrap_err();
        assert_eq!(twice, "--array-mics is given more than once");
    }

    #[test]
    fn the_queue_s_refusal_is_flex_card_s() {
        assert_eq!(
            parse(&front_with("--front-end-queue-blocks", "1")).unwrap_err(),
            flex_card::parse_queue("1".into()).unwrap_err()
        );
        let least = parse(&front_with("--front-end-queue-blocks", "2")).unwrap();
        assert_eq!(least.front.unwrap().queue_blocks, 2);
    }

    #[test]
    fn the_library_s_refusal_of_a_front_end_value_is_the_command_line_s() {
        assert_eq!(
            parse(&front_with("--canceller-drift", "NaN")).unwrap_err(),
            "--canceller-drift \"NaN\" is not a finite number"
        );
        use std::os::unix::ffi::OsStringExt;
        let mut w = words(&format!("{FULL} {FRONT}"));
        let at = w.iter().position(|x| x == "/scratch/front.jsonl").unwrap();
        w[at] = OsString::from_vec(b"/scratch/\xff".to_vec());
        assert_eq!(
            parse(&w).unwrap_err(),
            "--front-end-lines-out \"/scratch/\\xFF\" is not UTF-8"
        );
    }

    #[test]
    fn a_play_path_that_is_not_utf8_is_refused() {
        use std::os::unix::ffi::OsStringExt;
        let mut w = words(&format!("{FULL} --play a.wav"));
        let at = w.len() - 1;
        w[at] = OsString::from_vec(b"\xff.wav".to_vec());
        assert_eq!(parse(&w).unwrap_err(), "--play \"\\xFF.wav\" is not UTF-8");
    }

    const WAKE: &str = "--wake-word hey_jarvis --wake-threshold 0.5 --wake-gain-db 6 --wake-mic 1";

    #[test]
    fn the_wake_flags_in_any_place_with_the_front_end_s() {
        let args = parse(&words(&format!("{FULL} {FRONT} {WAKE}"))).unwrap();
        let front = args.front.clone().unwrap();
        assert_eq!(
            front.wake,
            Some(WakeConfig {
                scoring: WakeArgs {
                    word: "hey_jarvis".to_owned(),
                    threshold: 0.5,
                    gain_db: 6.0,
                    mic: 1,
                },
                deciding: None,
                listening: None,
            })
        );
        let plain = parse(&words(&format!("{FULL} {FRONT}"))).unwrap();
        assert_eq!(
            FrontFlags {
                wake: None,
                ..front
            },
            plain.front.unwrap()
        );
        assert_eq!(
            parse(&words(&format!("{WAKE} {FULL} {FRONT}"))).unwrap(),
            args
        );
    }

    #[test]
    fn the_wake_flags_are_all_or_none_and_only_with_the_front_end_s() {
        for (i, flag) in WAKE_FLAGS.iter().enumerate() {
            let mut w = words(&format!("{FULL} {FRONT} {WAKE}"));
            let at = w.iter().position(|x| x == flag).unwrap();
            w.drain(at..at + 2);
            let given = if i == 0 { WAKE_FLAGS[1] } else { WAKE_FLAGS[0] };
            assert_eq!(
                parse(&w).unwrap_err(),
                format!("{flag} is required with {given}")
            );
        }
        assert_eq!(
            parse(&words(&format!("{FULL} {WAKE}"))).unwrap_err(),
            "--wake-word is given without the front-end flags"
        );
        assert_eq!(
            parse(&words(&format!("{FULL} --wake-mic 0"))).unwrap_err(),
            "--wake-word is required with --wake-mic"
        );
        assert_eq!(
            parse(&words(&format!("{FULL} {FRONT} {WAKE} --wake-mic 0"))).unwrap_err(),
            "--wake-mic is given more than once"
        );
    }

    #[test]
    fn the_library_s_refusal_of_a_wake_value_is_the_command_line_s() {
        let wake = WAKE.replace("--wake-threshold 0.5", "--wake-threshold 1");
        assert_eq!(
            parse(&words(&format!("{FULL} {FRONT} {wake}"))).unwrap_err(),
            "--wake-threshold \"1\" is not a number inside (0, 1)"
        );
    }

    const DECIDE: &str = "--wake-meaning command --wake-saying-frames 9600 \
                          --wake-level-floor-db none --wake-source 2";

    #[test]
    fn the_deciding_flags_in_any_place_with_the_wake_flags() {
        let args = parse(&words(&format!("{FULL} {FRONT} {WAKE} {DECIDE}"))).unwrap();
        let wake = args.front.clone().unwrap().wake.unwrap();
        assert_eq!(
            wake.deciding,
            Some(DecideArgs {
                meaning: wake_scoring_front_end::MeaningArg::Command,
                saying_frames: 9_600,
                level_floor_db: None,
                source: 2,
            })
        );
        let plain = parse(&words(&format!("{FULL} {FRONT} {WAKE}"))).unwrap();
        assert_eq!(
            WakeConfig {
                deciding: None,
                ..wake
            },
            plain.front.unwrap().wake.unwrap()
        );
        assert_eq!(
            parse(&words(&format!("{DECIDE} {FULL} {WAKE} {FRONT}"))).unwrap(),
            args
        );
    }

    #[test]
    fn the_deciding_flags_are_all_or_none_and_only_with_the_wake_flags() {
        for (i, flag) in DECIDE_FLAGS.iter().enumerate() {
            let mut w = words(&format!("{FULL} {FRONT} {WAKE} {DECIDE}"));
            let at = w.iter().position(|x| x == flag).unwrap();
            w.drain(at..at + 2);
            let given = if i == 0 {
                DECIDE_FLAGS[1]
            } else {
                DECIDE_FLAGS[0]
            };
            assert_eq!(
                parse(&w).unwrap_err(),
                format!("{flag} is required with {given}")
            );
        }
        assert_eq!(
            parse(&words(&format!("{FULL} {FRONT} {DECIDE}"))).unwrap_err(),
            "--wake-meaning is given without the wake flags"
        );
        assert_eq!(
            parse(&words(&format!("{FULL} {FRONT} --wake-source 1"))).unwrap_err(),
            "--wake-meaning is required with --wake-source"
        );
        assert_eq!(
            parse(&words(&format!(
                "{FULL} {FRONT} {WAKE} {DECIDE} --wake-source 1"
            )))
            .unwrap_err(),
            "--wake-source is given more than once"
        );
        let refused = DECIDE.replace("command", "address:");
        assert_eq!(
            parse(&words(&format!("{FULL} {FRONT} {WAKE} {refused}"))).unwrap_err(),
            "--wake-meaning \"address:\" has an empty route"
        );
    }

    const LISTEN: &str = "--listen-gain-db 6 --listen-wake-tail-frames 8000 \
                          --listen-command-wait-frames 128000";

    #[test]
    fn the_listening_flags_in_any_place_with_the_deciding_flags() {
        let args = parse(&words(&format!("{FULL} {FRONT} {WAKE} {DECIDE} {LISTEN}"))).unwrap();
        let wake = args.front.clone().unwrap().wake.unwrap();
        assert!(wake.deciding.is_some());
        assert_eq!(
            wake.listening,
            Some(ListenArgs {
                gain_db: 6.0,
                wake_tail_frames: 8_000,
                command_wait_frames: 128_000,
            })
        );
        let plain = parse(&words(&format!("{FULL} {FRONT} {WAKE} {DECIDE}"))).unwrap();
        assert_eq!(
            WakeConfig {
                listening: None,
                ..wake
            },
            plain.front.unwrap().wake.unwrap()
        );
        assert_eq!(
            parse(&words(&format!("{LISTEN} {DECIDE} {FULL} {WAKE} {FRONT}"))).unwrap(),
            args
        );
    }

    #[test]
    fn the_listening_flags_are_all_or_none_and_only_with_the_deciding_flags() {
        for (i, flag) in LISTEN_FLAGS.iter().enumerate() {
            let mut w = words(&format!("{FULL} {FRONT} {WAKE} {DECIDE} {LISTEN}"));
            let at = w.iter().position(|x| x == flag).unwrap();
            w.drain(at..at + 2);
            let given = if i == 0 {
                LISTEN_FLAGS[1]
            } else {
                LISTEN_FLAGS[0]
            };
            assert_eq!(
                parse(&w).unwrap_err(),
                format!("{flag} is required with {given}")
            );
        }
        for without in [
            format!("{FULL} {FRONT} {WAKE} {LISTEN}"),
            format!("{FULL} {FRONT} {LISTEN}"),
        ] {
            assert_eq!(
                parse(&words(&without)).unwrap_err(),
                "--listen-gain-db is given without the deciding flags"
            );
        }
        assert_eq!(
            parse(&words(&format!(
                "{FULL} {FRONT} {WAKE} {DECIDE} {LISTEN} --listen-gain-db 0"
            )))
            .unwrap_err(),
            "--listen-gain-db is given more than once"
        );
        let refused = LISTEN.replace(
            "--listen-command-wait-frames 128000",
            "--listen-command-wait-frames 0",
        );
        assert_eq!(
            parse(&words(&format!("{FULL} {FRONT} {WAKE} {DECIDE} {refused}"))).unwrap_err(),
            "--listen-command-wait-frames 0 is not above zero"
        );
    }
}
