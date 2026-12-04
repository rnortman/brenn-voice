//! The command line: every group required, since the process is all of
//! them. The card's and its recording's eleven flags, the optional
//! `--op-all`, `--playback-mixer`, which this process requires, and the
//! relay's queue flag are `flex_card`'s; the front end's
//! ten are `aec_beams_front_end`'s; the wake's, the deciding's, the
//! listening's and the transcribing's are `wake_scoring_front_end`'s; the
//! gate's, the turn's, the route's, the bus's, the speech's, the volume's
//! and the turn record's are `turn_front_end`'s. Each flag at most once, in any order,
//! scanned by `flag_words`. No subcommand and no mode flag.

use std::ffi::OsString;

use aec_beams_front_end::{PIPELINE_FLAGS, PIPELINE_USAGE_FLAGS};
use flag_words::all_required;
use flex_card::{
    CARD_FLAGS, CARD_USAGE_FLAGS, CardArgs, OP_ALL_FLAG, PLAYBACK_MIXER_FLAG,
    PLAYBACK_MIXER_USAGE_NOTES, QUEUE_FLAG, QUEUE_USAGE_FLAGS, QUEUE_USAGE_NOTES,
};
use turn_front_end::{
    BUS_FLAGS, BUS_OPTIONAL_FLAGS, BUS_USAGE_FLAGS, GATE_FLAGS, GATE_USAGE_FLAGS, RECORD_FLAGS,
    RECORD_USAGE_FLAGS, ROUTE_FLAGS, ROUTE_OPTIONAL_FLAGS, ROUTE_USAGE_FLAGS, SPEECH_FLAGS,
    SPEECH_OPTIONAL_FLAGS, SPEECH_USAGE_FLAGS, Settings, TURN_FLAGS, TURN_USAGE_FLAGS,
    VOLUME_FLAGS, VOLUME_USAGE_FLAGS,
};
use wake_scoring_front_end::{
    DECIDE_FLAGS, DECIDE_USAGE_FLAGS, FLAGS as WAKE_FLAGS, LISTEN_FLAGS, LISTEN_USAGE_FLAGS,
    TRANSCRIBE_FLAGS, TRANSCRIBE_USAGE_FLAGS, USAGE_FLAGS as WAKE_USAGE_FLAGS,
};

/// The usage text: the card's flags and the queue's, the front end's, the
/// wake's, the deciding's, the listening's, the transcribing's, then the seven
/// turn groups, and what holds of them.
pub fn usage() -> String {
    format!(
        "usage: flex_assistant {CARD_USAGE_FLAGS} {QUEUE_USAGE_FLAGS} \
         {PIPELINE_USAGE_FLAGS} {WAKE_USAGE_FLAGS} {DECIDE_USAGE_FLAGS} \
         {LISTEN_USAGE_FLAGS} {TRANSCRIBE_USAGE_FLAGS} {GATE_USAGE_FLAGS} \
         {TURN_USAGE_FLAGS} {ROUTE_USAGE_FLAGS} {BUS_USAGE_FLAGS} \
         {SPEECH_USAGE_FLAGS} {VOLUME_USAGE_FLAGS} {RECORD_USAGE_FLAGS}\n\
         Every group is required, and so is {PLAYBACK_MIXER_FLAG}. \
         {PLAYBACK_MIXER_USAGE_NOTES} {QUEUE_USAGE_NOTES} {front_notes} {wake_notes} \
         {decide_notes} {listen_notes} {transcribe_notes} {turn_notes}",
        front_notes = aec_beams_front_end::USAGE_NOTES,
        wake_notes = wake_scoring_front_end::USAGE_NOTES,
        decide_notes = wake_scoring_front_end::DECIDE_USAGE_NOTES,
        listen_notes = wake_scoring_front_end::LISTEN_USAGE_NOTES,
        transcribe_notes = wake_scoring_front_end::TRANSCRIBE_USAGE_NOTES,
        turn_notes = turn_front_end::USAGE_NOTES,
    )
}

/// What the command line asked for.
///
/// **Clocks.** As each group states its own: the card's rate is the capture
/// clock's nominal rate, and every frame count of `settings` is of that
/// clock; the waits are durations on the host's monotonic clock; the queue's
/// length is a count of blocks.
#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    /// The card, its stream and its recording.
    pub card: CardArgs,
    /// The relay's queue between the capture and the pipeline, in blocks.
    pub queue_blocks: usize,
    /// The pipeline's configuration and the services around it.
    pub settings: Settings,
}

/// Read the flags out of the arguments, which the caller has already
/// stripped of the program name. `Err` says what was not understood: a word
/// that is not a flag of this process, a flag given twice or without a
/// value, the first flag of a group missing, or a value a group's parse
/// refuses.
pub fn parse(args: &[OsString]) -> Result<Args, String> {
    let known = [
        &CARD_FLAGS[..],
        &[OP_ALL_FLAG, PLAYBACK_MIXER_FLAG, QUEUE_FLAG],
        &PIPELINE_FLAGS,
        &WAKE_FLAGS,
        &DECIDE_FLAGS,
        &LISTEN_FLAGS,
        &TRANSCRIBE_FLAGS,
        &GATE_FLAGS,
        &TURN_FLAGS,
        &ROUTE_FLAGS,
        &ROUTE_OPTIONAL_FLAGS,
        &BUS_FLAGS,
        &BUS_OPTIONAL_FLAGS,
        &SPEECH_FLAGS,
        &SPEECH_OPTIONAL_FLAGS,
        &VOLUME_FLAGS,
        &RECORD_FLAGS,
    ]
    .concat();
    let mut slots = flag_words::scan(args, &known)?;
    let card_values = all_required(slots.take(&CARD_FLAGS), &CARD_FLAGS)?;
    let playback_mixer = flag_words::required(slots.one(PLAYBACK_MIXER_FLAG), PLAYBACK_MIXER_FLAG)?;
    let card = flex_card::parse_card(card_values, slots.one(OP_ALL_FLAG), Some(playback_mixer))?;
    let queue_blocks =
        flex_card::parse_queue(flag_words::required(slots.one(QUEUE_FLAG), QUEUE_FLAG)?)?;
    let settings = Settings {
        front: aec_beams_front_end::parse_pipeline(all_required(
            slots.take(&PIPELINE_FLAGS),
            &PIPELINE_FLAGS,
        )?)?,
        wake: wake_scoring_front_end::parse(all_required(slots.take(&WAKE_FLAGS), &WAKE_FLAGS)?)?,
        deciding: wake_scoring_front_end::parse_deciding(all_required(
            slots.take(&DECIDE_FLAGS),
            &DECIDE_FLAGS,
        )?)?,
        listening: wake_scoring_front_end::parse_listening(all_required(
            slots.take(&LISTEN_FLAGS),
            &LISTEN_FLAGS,
        )?)?,
        transcribing: wake_scoring_front_end::parse_transcribing(all_required(
            slots.take(&TRANSCRIBE_FLAGS),
            &TRANSCRIBE_FLAGS,
        )?)?,
        gate: turn_front_end::parse_gate(all_required(slots.take(&GATE_FLAGS), &GATE_FLAGS)?)?,
        turn: turn_front_end::parse_turn(all_required(slots.take(&TURN_FLAGS), &TURN_FLAGS)?)?,
        route: turn_front_end::parse_route(
            all_required(slots.take(&ROUTE_FLAGS), &ROUTE_FLAGS)?,
            slots.take(&ROUTE_OPTIONAL_FLAGS),
        )?,
        bus: turn_front_end::parse_bus(
            all_required(slots.take(&BUS_FLAGS), &BUS_FLAGS)?,
            slots.take(&BUS_OPTIONAL_FLAGS),
        )?,
        speech: turn_front_end::parse_speech(
            all_required(slots.take(&SPEECH_FLAGS), &SPEECH_FLAGS)?,
            slots.take(&SPEECH_OPTIONAL_FLAGS),
        )?,
        volume: turn_front_end::parse_volume(all_required(
            slots.take(&VOLUME_FLAGS),
            &VOLUME_FLAGS,
        )?)?,
        record: turn_front_end::parse_record(all_required(
            slots.take(&RECORD_FLAGS),
            &RECORD_FLAGS,
        )?)?,
    };
    Ok(Args {
        card,
        queue_blocks,
        settings,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A whole command line: every group, each flag with a value the
    /// pipeline built from it takes, on a card no machine has, recording
    /// into `record_dir`, attaching to `bus_url` with the token in
    /// `token_file`.
    pub(crate) fn whole(record_dir: &str, bus_url: &str, token_file: &str) -> Vec<OsString> {
        [
            ("--card", "no such card"),
            ("--rate", "16000"),
            ("--format", "s16_le"),
            ("--roles", "reference,beam1,mic0,mic1,mic2,mic3"),
            ("--record-dir", record_dir),
            ("--record-budget-bytes", "41943040"),
            ("--record-file-bytes", "8388608"),
            ("--pod-id", "flex-bench"),
            ("--build-commit", "0123456789abcdef0123456789abcdef01234567"),
            ("--stream-key", "7"),
            ("--clock-id", "3"),
            ("--playback-mixer", "50,50"),
            ("--front-end-queue-blocks", "64"),
            ("--cancelled-stream-key", "8"),
            ("--beams-stream-key", "9"),
            ("--canceller-partitions", "8"),
            ("--canceller-drift", "0.99"),
            ("--array-mics", "4"),
            ("--array-spacing-frames", "1.5"),
            ("--beam-angles-deg", "0,45,90,135,180"),
            ("--retain-frames", "1200000"),
            ("--reference-block-frames", "256"),
            ("--reference-floor", "0.0001"),
            ("--wake-word", "hey_jarvis"),
            ("--wake-threshold", "0.5"),
            ("--wake-gain-db", "0"),
            ("--wake-mic", "0"),
            ("--wake-meaning", "address:brain"),
            ("--wake-saying-frames", "8000"),
            ("--wake-level-floor-db", "none"),
            ("--wake-source", "1"),
            ("--listen-gain-db", "30"),
            ("--listen-wake-tail-frames", "4800"),
            ("--listen-command-wait-frames", "48000"),
            ("--transcribe-url", "http://127.0.0.1:9"),
            ("--transcribe-model", "whisper"),
            ("--gate-no-speech-max", "0.5"),
            ("--gate-avg-logprob-min", "none"),
            ("--room", "bench"),
            ("--response-wait-ms", "10000"),
            ("--continuation-wait-s", "30"),
            ("--quiet-frames", "8000"),
            ("--audible-wait-ms", "5000"),
            ("--interruption-wait-s", "60"),
            ("--wake-phrase", "hey jarvis"),
            ("--own-playback", "mute"),
            ("--route-name", "brain"),
            ("--route-utterances", "ephemeral:pod.utterances"),
            ("--route-replies", "ephemeral:pod.replies"),
            ("--bus-url", bus_url),
            ("--bus-token-file", token_file),
            ("--bus-ident", "flex-bench"),
            ("--bus-first-attach-ms", "300"),
            ("--speech-url", "http://127.0.0.1:9"),
            ("--speech-model", "kokoro"),
            ("--speech-voice", "af_heart"),
            ("--volume-db", "-6"),
            ("--volume-min-db", "-30"),
            ("--volume-max-db", "6"),
            ("--volume-auto", "off"),
            ("--volume-auto-source", "raw_mic"),
            ("--volume-k-ambient", "0.5"),
            ("--volume-ambient-ref-dbfs", "-50"),
            ("--volume-auto-min-db", "-6"),
            ("--volume-auto-max-db", "6"),
            ("--turn-record-detail", "decisions"),
            ("--turn-record-budget-bytes", "16777216"),
            ("--turn-record-file-bytes", "4194304"),
        ]
        .into_iter()
        .flat_map(|(flag, value)| [OsString::from(flag), OsString::from(value)])
        .collect()
    }

    fn line() -> Vec<OsString> {
        whole("/scratch/rec", "ws://127.0.0.1:9/bus", "/scratch/token")
    }

    /// `words` without `flag` and its value.
    pub(crate) fn without(words: &[OsString], flag: &str) -> Vec<OsString> {
        let at = words
            .iter()
            .position(|w| w == flag)
            .unwrap_or_else(|| panic!("{flag} is in the line"));
        [&words[..at], &words[at + 2..]].concat()
    }

    /// `words` with `flag`'s value replaced by `value`.
    pub(crate) fn with(words: &[OsString], flag: &str, value: &str) -> Vec<OsString> {
        let mut words = words.to_vec();
        let at = words
            .iter()
            .position(|w| w == flag)
            .unwrap_or_else(|| panic!("{flag} is in the line"));
        words[at + 1] = value.into();
        words
    }

    #[test]
    fn a_whole_line_fills_every_group_from_its_own_parse() {
        let args = parse(&line()).unwrap();
        assert_eq!(args.card.card, "no such card");
        assert_eq!(args.card.record.stream_key, 7);
        assert_eq!(args.card.op_all, None);
        assert_eq!(args.card.playback_mixer, Some(vec![50, 50]));
        assert_eq!(args.queue_blocks, 64);
        let s = &args.settings;
        assert_eq!(s.front.retain_frames, 1_200_000);
        assert_eq!(s.wake.word, "hey_jarvis");
        assert_eq!(s.deciding.saying_frames, 8000);
        assert_eq!(s.listening.command_wait_frames, 48_000);
        assert_eq!(s.transcribing.model, "whisper");
        assert_eq!(s.turn.room, "bench");
        assert_eq!(s.turn.own_playback, own_playback::Mode::Mute);
        assert_eq!(s.route.name, "brain");
        assert_eq!(s.route.channels.wake, None);
        assert_eq!(s.bus.ident, "flex-bench");
        assert_eq!(s.bus.ca_file, None);
        assert_eq!(s.speech.voice, "af_heart");
        assert_eq!(s.speech.notices.unsent, None);
        assert_eq!(s.volume.held_db, -6.0);
        assert!(!s.volume.auto.enabled);
        assert_eq!(s.record.limits.file_bytes(), 4_194_304);
    }

    #[test]
    fn the_optional_flags_are_taken_in_any_place() {
        let mut words = vec![
            OsString::from("--notice-unsent"),
            "I could not reach brenn.".into(),
            "--route-wake".into(),
            "ephemeral:pod.wake".into(),
            "--bus-ca-file".into(),
            "/scratch/ca.pem".into(),
            "--op-all".into(),
            "12,0,1,0,1,2,7,3,1,1,1,3".into(),
        ];
        words.extend(line());
        let args = parse(&words).unwrap();
        assert!(args.card.op_all.is_some());
        let s = &args.settings;
        assert_eq!(
            s.speech.notices.unsent.as_deref(),
            Some("I could not reach brenn.")
        );
        assert_eq!(s.route.channels.wake.as_deref(), Some("ephemeral:pod.wake"));
        assert_eq!(s.bus.ca_file.as_deref(), Some("/scratch/ca.pem"));
    }

    #[test]
    fn each_required_flag_of_each_group_is_required() {
        let groups: [&[&str]; 14] = [
            &CARD_FLAGS,
            &[PLAYBACK_MIXER_FLAG, QUEUE_FLAG],
            &PIPELINE_FLAGS,
            &WAKE_FLAGS,
            &DECIDE_FLAGS,
            &LISTEN_FLAGS,
            &TRANSCRIBE_FLAGS,
            &GATE_FLAGS,
            &TURN_FLAGS,
            &ROUTE_FLAGS,
            &BUS_FLAGS,
            &SPEECH_FLAGS,
            &VOLUME_FLAGS,
            &RECORD_FLAGS,
        ];
        for flag in groups.into_iter().flatten() {
            assert_eq!(
                parse(&without(&line(), flag)),
                Err(format!("{flag} is required")),
                "{flag}"
            );
        }
    }

    #[test]
    fn a_flag_of_flex_capture_s_own_is_not_understood() {
        for flag in [
            "--play",
            "--say",
            "--front-end-lines",
            "--front-end-lines-out",
        ] {
            let mut words = line();
            words.extend([OsString::from(flag), "x".into()]);
            let why = parse(&words).unwrap_err();
            assert!(
                why.contains(flag) && why.contains("is not a flag this understands"),
                "{why}"
            );
        }
    }

    #[test]
    fn a_value_a_group_refuses_is_refused_naming_its_flag() {
        for (flag, value) in [
            ("--rate", "fast"),
            ("--playback-mixer", "loud"),
            ("--front-end-queue-blocks", "1"),
            ("--canceller-drift", "x"),
            ("--wake-threshold", "2"),
            ("--wake-meaning", "nothing"),
            ("--listen-gain-db", "x"),
            ("--transcribe-url", "http://user:secret@127.0.0.1:9"),
            ("--gate-no-speech-max", "x"),
            ("--response-wait-ms", "x"),
            ("--own-playback", "speech"),
            ("--bus-url", "ws://user:secret@127.0.0.1:9/bus"),
            ("--speech-url", "http://user:secret@127.0.0.1:9"),
            ("--volume-db", "loud"),
            ("--volume-auto", "on"),
            ("--turn-record-detail", "some"),
        ] {
            let why = parse(&with(&line(), flag, value)).unwrap_err();
            assert!(why.contains(flag), "{flag}: {why}");
            assert!(!why.contains("secret"), "{flag}: {why}");
        }
    }

    #[test]
    fn the_usage_states_every_flag() {
        let usage = usage();
        for flag in [
            &CARD_FLAGS[..],
            &[OP_ALL_FLAG, PLAYBACK_MIXER_FLAG, QUEUE_FLAG],
            &PIPELINE_FLAGS,
            &WAKE_FLAGS,
            &DECIDE_FLAGS,
            &LISTEN_FLAGS,
            &TRANSCRIBE_FLAGS,
            &GATE_FLAGS,
            &TURN_FLAGS,
            &ROUTE_FLAGS,
            &ROUTE_OPTIONAL_FLAGS,
            &BUS_FLAGS,
            &BUS_OPTIONAL_FLAGS,
            &SPEECH_FLAGS,
            &SPEECH_OPTIONAL_FLAGS,
            &VOLUME_FLAGS,
            &RECORD_FLAGS,
        ]
        .concat()
        {
            assert!(usage.contains(flag), "{flag}");
        }
        assert!(usage.starts_with("usage: flex_assistant "));
        assert!(
            usage.contains(&format!(
                "Every group is required, and so is --playback-mixer. \
                 {PLAYBACK_MIXER_USAGE_NOTES} "
            )),
            "{usage}"
        );
    }
}
