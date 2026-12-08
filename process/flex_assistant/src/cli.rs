//! The command line, `--settings <FILE>` and nothing else, scanned by
//! `flag_words`; and the statement it names, read whole. The card's
//! `[card]` and `[recording]`, with `card.playback_mixer`, which this process
//! requires, and the relay's `[relay]` are `flex_card`'s; every section of a
//! live turn pipeline is read by `turn_front_end`'s [`Settings::read`]. Any
//! other section is refused. No subcommand and no mode flag. The file's
//! text, as read, is kept beside what was read from it, for the run to save
//! beside its recording.

use std::ffi::OsString;
use std::path::Path;

use flex_card::{CardArgs, RelayArgs};
use settings::Statement;
use turn_front_end::Settings;

/// The one flag.
const SETTINGS_FLAG: &str = "--settings";

/// The usage text: one line.
pub fn usage() -> String {
    format!("usage: flex_assistant {SETTINGS_FLAG} <FILE>")
}

/// What the statement asked for.
///
/// **Clocks.** As each section states its own: the card's rate is the
/// capture clock's nominal rate, and every frame count of `settings` is of
/// that clock, as is `relay.stall_frames`; the waits are durations on the
/// host's monotonic clock; the queue's length is a count of blocks.
#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    /// The card, its stream and its recording.
    pub card: CardArgs,
    /// The relay between the capture and the pipeline: its queue, and the
    /// frames of offered blocks after which a pipeline for which no block was
    /// taken is given up.
    pub relay: RelayArgs,
    /// The pipeline's configuration and the services around it.
    pub settings: Settings,
    /// The text of the file `--settings` named, the bytes the statement was
    /// parsed from, comments and layout included.
    pub statement: String,
}

/// The statement the arguments name, read, the arguments already stripped
/// of the program name. `Err` says what was not understood: a word that is
/// not `--settings`, the flag given twice, without a value or not at all, a
/// file that cannot be read or is not a statement, a section missing or
/// not read here, or a key a section's reader refuses.
pub fn parse(args: &[OsString]) -> Result<Args, String> {
    let mut slots = flag_words::scan(args, &[SETTINGS_FLAG])?;
    let path = flag_words::required(slots.one(SETTINGS_FLAG), SETTINGS_FLAG)?;
    let (statement, text) = settings_file::load_with_text(Path::new(&path))?;
    read(statement, text)
}

/// Every section of `statement` this process runs, read, and then any other
/// refused; `text` is what it was parsed from.
fn read(mut statement: Statement, text: String) -> Result<Args, String> {
    let card = flex_card::read_card(&mut statement)?;
    if card.playback_mixer.is_none() {
        return Err("card.playback_mixer is required".to_owned());
    }
    let relay = flex_card::read_relay(&mut statement)?;
    let settings = Settings::read(&mut statement)?;
    statement.finish()?;
    Ok(Args {
        card,
        relay,
        settings,
        statement: text,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use settings::quoted;
    use statement_text::{added, cut, restated, without, written};
    use turn_front_end::Untranscribed;
    use wake_scoring_front_end::PhraseAs;

    use super::*;

    /// The example statement, as committed beside the process.
    pub(crate) const EXAMPLE: &str = include_str!("../settings.example.toml");

    /// The Reachy Mini's example statement, as committed beside the process.
    pub(crate) const REACHY_EXAMPLE: &str = include_str!("../settings.reachy.example.toml");

    /// The example statement `text` with its word's head the pinned
    /// `hey_jarvis` as a file.
    pub(crate) fn example(text: &str) -> String {
        let head = oww_test_data::head_path("hey_jarvis");
        restated(text, "[[word]]", "model", &quoted(head.to_str().unwrap()))
    }

    /// [`EXAMPLE`] through [`example`], recording into `record_dir`,
    /// attaching to `bus_url` with the token in `token_file`.
    pub(crate) fn whole(record_dir: &str, bus_url: &str, token_file: &str) -> String {
        let text = restated(&example(EXAMPLE), "[recording]", "dir", &quoted(record_dir));
        let text = restated(&text, "[bus]", "url", &quoted(bus_url));
        restated(&text, "[bus]", "token_file", &quoted(token_file))
    }

    fn read_text(text: &str) -> Result<Args, String> {
        parse(&written(text).line)
    }

    fn statement() -> String {
        whole("/scratch/rec", "ws://127.0.0.1:9/bus", "/scratch/token")
    }

    #[test]
    fn a_whole_statement_fills_every_section_from_its_own_reader() {
        let args = read_text(&statement()).unwrap();
        assert_eq!(args.card.card, "no such card");
        assert_eq!(args.card.record.stream_key, 7);
        assert_eq!(args.card.playback_mixer, Some(vec![50, 50]));
        assert_eq!(
            args.relay,
            RelayArgs {
                queue_blocks: 64,
                stall_frames: 160_000,
            }
        );
        let s = &args.settings;
        assert_eq!(s.front.retain_frames, 1_200_000);
        assert_eq!(s.wake.words[0].name, "hey_jarvis");
        assert_eq!(s.deciding.saying_frames, 8000);
        assert_eq!(s.listening.command_wait_frames, 48_000);
        assert_eq!(s.listening.end_silence_frames, 12_000);
        assert_eq!(s.transcribing.model, "whisper");
        assert_eq!(s.turn.room, "bench");
        assert_eq!(s.turn.own_playback, own_playback::Mode::Mute);
        assert_eq!(s.routes[0].name, "brain");
        assert_eq!(s.routes[0].channels.wake, None);
        assert_eq!(s.bus.ident, "flex-bench");
        assert_eq!(s.bus.ca_file, None);
        assert_eq!(s.speech.voice, "af_heart");
        assert_eq!(s.speech.notices.unsent, None);
        assert_eq!(s.speech.notices.untranscribed, None);
        assert_eq!(s.volume.held_db, -6.0);
        assert!(s.volume.auto.enabled);
        assert_eq!(s.volume.auto.ambient_ref_dbfs, -72.0);
        assert_eq!(s.room_mic, 0);
        assert_eq!(s.record.limits.file_bytes(), 4_194_304);
        assert_eq!(s.alerts.repeat_after, std::time::Duration::from_secs(900));
    }

    #[test]
    fn the_statement_s_text_is_kept_as_the_file_holds_it() {
        let text = format!("# a comment the parser drops\n\n{}", statement());
        assert_eq!(read_text(&text).unwrap().statement, text);
    }

    #[test]
    fn the_optional_keys_are_read_where_stated() {
        let text = added(
            &statement(),
            "[speech]",
            "notice_unsent = \"I could not reach brenn.\"",
        );
        let text = added(&text, "[[route]]", "wake = \"ephemeral:pod.wake\"");
        let text = added(&text, "[bus]", "ca_file = \"/scratch/ca.pem\"");
        let text = added(&text, "[transcription]", "language = \"en\"");
        let text = restated(&text, "[transcription]", "wake_phrase", "\"both\"");
        let args = read_text(&text).unwrap();
        let s = &args.settings;
        assert_eq!(s.transcribing.language.as_deref(), Some("en"));
        assert_eq!(s.transcribing.wake_phrase, PhraseAs::Both);
        assert_eq!(
            s.speech.notices.unsent.as_deref(),
            Some("I could not reach brenn.")
        );
        assert_eq!(
            s.routes[0].channels.wake.as_deref(),
            Some("ephemeral:pod.wake")
        );
        assert_eq!(s.bus.ca_file.as_deref(), Some("/scratch/ca.pem"));
    }

    #[test]
    fn the_example_s_failed_wake_notices_each_read_as_written() {
        for (line, said) in [
            (
                "notice_untranscribed = \"I could not hear that.\"",
                Untranscribed::Text("I could not hear that.".to_owned()),
            ),
            (
                "notice_untranscribed_clip = \"could-not-hear.wav\"",
                Untranscribed::Clip("could-not-hear.wav".to_owned()),
            ),
        ] {
            assert!(EXAMPLE.contains(&format!("# {line}\n")), "{line}");
            let args = read_text(&added(&statement(), "[speech]", line)).unwrap();
            assert_eq!(args.settings.speech.notices.untranscribed, Some(said));
        }
    }

    /// Every required key of every section this process reads, by header,
    /// as the example states them.
    const REQUIRED: [(&str, &str, &[&str]); 19] = [
        (
            "[card]",
            "card",
            &["name", "rate_hz", "format", "roles", "playback_mixer"],
        ),
        (
            "[recording]",
            "recording",
            &[
                "dir",
                "budget_bytes",
                "file_bytes",
                "pod_id",
                "build_commit",
                "stream_key",
                "clock_id",
            ],
        ),
        ("[relay]", "relay", &["queue_blocks", "stall_frames"]),
        (
            "[front_end]",
            "front_end",
            &[
                "cancelled_stream_key",
                "beams_stream_key",
                "canceller_partitions",
                "canceller_drift",
                "array_mics",
                "array_spacing_frames",
                "beam_angles_deg",
                "retain_frames",
                "reference_block_frames",
                "reference_floor",
            ],
        ),
        ("[wake]", "wake", &["gain_db", "mic"]),
        (
            "[[word]]",
            "word[0]",
            &["name", "phrase", "threshold", "meaning", "level_floor_db"],
        ),
        ("[deciding]", "deciding", &["saying_frames", "source"]),
        (
            "[listening]",
            "listening",
            &[
                "gain_db",
                "wake_tail_frames",
                "command_wait_frames",
                "end_silence_frames",
            ],
        ),
        (
            "[transcription]",
            "transcription",
            &["url", "model", "wake_phrase"],
        ),
        ("[gate]", "gate", &["no_speech_max", "avg_logprob_min"]),
        (
            "[turn]",
            "turn",
            &[
                "room",
                "response_wait_ms",
                "continuation_wait_s",
                "quiet_frames",
                "audible_wait_ms",
                "interruption_wait_s",
                "listen_wait_frames",
                "lifetime_s",
                "max_lifetime_s",
            ],
        ),
        (
            "[own_playback]",
            "own_playback",
            &[
                "mode",
                "speech",
                "speech_threshold",
                "speech_sustain_frames",
            ],
        ),
        ("[[route]]", "route[0]", &["name", "utterances", "replies"]),
        (
            "[bus]",
            "bus",
            &["url", "token_file", "ident", "first_attach_ms"],
        ),
        ("[speech]", "speech", &["url", "model", "voice"]),
        (
            "[volume]",
            "volume",
            &[
                "db",
                "min_db",
                "max_db",
                "room_mic",
                "auto",
                "auto_source",
                "k_ambient",
                "ambient_ref_dbfs",
                "auto_min_db",
                "auto_max_db",
            ],
        ),
        (
            "[turn_record]",
            "turn_record",
            &[
                "detail",
                "budget_bytes",
                "file_bytes",
                "checkpoint_every_frames",
                "checkpoint_budget_bytes",
            ],
        ),
        ("[alerts]", "alerts", &["repeat_after_ms"]),
        ("[[word]]", "word[0]", &["route"]),
    ];

    #[test]
    fn each_required_key_of_each_section_is_required() {
        for (header, path, keys) in REQUIRED {
            for key in keys {
                let refused = read_text(&without(&statement(), header, key)).unwrap_err();
                let required = format!("{path}.{key} is required");
                if (header, *key) == ("[[word]]", "route") {
                    // `meaning = "address"` without its route.
                    assert!(refused.starts_with(&required), "{required}: {refused}");
                } else {
                    assert_eq!(refused, required);
                }
            }
        }
    }

    #[test]
    fn each_section_is_required() {
        for (header, _, _) in &REQUIRED[..18] {
            let refused = read_text(&cut(&statement(), header)).unwrap_err();
            let name = header.trim_matches(['[', ']']);
            assert!(refused.contains(&format!("{name}]")), "{header}: {refused}");
        }
    }

    #[test]
    fn a_flag_or_a_section_of_flex_capture_s_own_is_not_understood() {
        for flag in ["--play", "--say"] {
            let mut words = written(&statement()).line;
            words.extend([OsString::from(flag), "x".into()]);
            let why = parse(&words).unwrap_err();
            assert!(
                why.contains(flag) && why.contains("is not a flag this understands"),
                "{why}"
            );
        }
        let text = format!(
            "{}\n[front_end_lines]\ndetail = \"summary\"\nout = \"lines.jsonl\"\n",
            statement()
        );
        assert_eq!(
            read_text(&text).unwrap_err(),
            "[front_end_lines] is not a section this process reads"
        );
    }

    #[test]
    fn a_value_a_section_refuses_is_refused_naming_its_key() {
        for (header, key, value) in [
            ("[card]", "rate_hz", "\"fast\""),
            ("[card]", "playback_mixer", "\"loud\""),
            ("[relay]", "queue_blocks", "1"),
            ("[relay]", "stall_frames", "0"),
            ("[front_end]", "canceller_drift", "\"x\""),
            ("[[word]]", "threshold", "2"),
            ("[[word]]", "meaning", "\"nothing\""),
            ("[listening]", "gain_db", "\"x\""),
            (
                "[transcription]",
                "url",
                "\"http://user:secret@127.0.0.1:9\"",
            ),
            ("[gate]", "no_speech_max", "\"x\""),
            ("[turn]", "response_wait_ms", "\"x\""),
            ("[own_playback]", "mode", "\"speech\""),
            ("[bus]", "url", "\"ws://user:secret@127.0.0.1:9/bus\""),
            ("[speech]", "url", "\"http://user:secret@127.0.0.1:9\""),
            ("[volume]", "db", "\"loud\""),
            ("[volume]", "auto", "\"on\""),
            ("[turn_record]", "detail", "\"some\""),
            ("[alerts]", "repeat_after_ms", "\"15m\""),
        ] {
            let path = match header {
                "[[word]]" => "word[0]".to_owned(),
                _ => header.trim_matches(['[', ']']).to_owned(),
            };
            let named = format!("{path}.{key}");
            let why = read_text(&restated(&statement(), header, key, value)).unwrap_err();
            assert!(why.contains(&named), "{named}: {why}");
            assert!(!why.contains("secret"), "{named}: {why}");
        }
    }

    #[test]
    fn a_url_with_user_information_in_a_malformed_statement_is_not_printed() {
        for (header, key, path) in [
            ("[transcription]", "url", "[transcription]"),
            ("[speech]", "url", "[speech]"),
        ] {
            let text = restated(
                &statement(),
                header,
                key,
                "\"http://user:secret@127.0.0.1:9\"",
            )
            .replacen(&format!("\n{header}\n"), &format!("\n[{header}]\n"), 1);
            let why = read_text(&text).unwrap_err();
            assert!(why.contains(path), "{header}: {why}");
            assert!(!why.contains("secret"), "{header}: {why}");
        }
        let text = restated(
            &statement(),
            "[bus]",
            "url",
            "\"ws://user:secret@127.0.0.1:9/bus",
        );
        let why = read_text(&text).unwrap_err();
        assert!(why.contains(": line "), "{why}");
        assert!(!why.contains("secret"), "{why}");
    }

    #[test]
    fn an_unknown_key_and_an_unknown_section_are_refused() {
        assert_eq!(
            read_text(&added(&statement(), "[front_end]", "retane_frames = 1")).unwrap_err(),
            "front_end.retane_frames is not a key this understands"
        );
        assert_eq!(
            read_text(&format!("{}\n[listning]\ngain_db = 0\n", statement())).unwrap_err(),
            "[listning] is not a section this process reads"
        );
    }

    #[test]
    fn the_usage_is_one_line_naming_the_flag() {
        assert_eq!(usage(), "usage: flex_assistant --settings <FILE>");
    }
}
