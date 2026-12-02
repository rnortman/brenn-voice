//! The command line: eleven flags required, four of the stream and seven of
//! its recording, one optional, two that play a file, the second only with
//! the first, four that say a text, all or none, and one that places its
//! plays, only with them, those that run the front end, all or none, four
//! that score the wake word behind it, all or none and only with the front
//! end's, and
//! four that decide its claims, all or none and only with the wake flags,
//! and three that listen after each granted address, all or none and only
//! with the deciding flags; each at most once, in any order.
//! No subcommand and no mode flag: the process has one job.
//!
//! The front end's flags ([`FLAGS`]), their values and their usage text are
//! `aec_beams_front_end`'s; `--front-end-queue-blocks`, the relay's, is this
//! process's own. The four wake flags, the four deciding flags and the three
//! listening flags, their values and their usage texts are
//! `wake_scoring_front_end`'s.

use std::ffi::OsString;

use aec_beams_front_end::{
    COUNT, FLAGS, FrontArgs, IDENTITY, USAGE_FLAGS, USAGE_NOTES, parse_decimal,
};
use audio_input::{ChannelRole, SampleFormat, SpecError, StreamSpec};
use block_relay::MIN_QUEUE_BLOCKS;
use frame_log::capture_stream::Limits;
use wake_scoring_front_end::{DECIDE_FLAGS, FLAGS as WAKE_FLAGS, LISTEN_FLAGS, WakeConfig};
use wire_frames::wire::POD_ID_MAX_BYTES;
use xvf_routing::OpAll;

/// The usage text: this process's flags, then the front end's, the queue's
/// after the library's, then the wake scoring's, then the deciding's,
/// then the listening's, and what holds of them.
pub fn usage() -> String {
    format!(
        "usage: flex_capture --card <NAME> --rate <HZ> \
         --format <s16_le|s32_le> --roles <r0,r1,...> \
         --record-dir <DIR> --record-budget-bytes <N> --record-file-bytes <N> \
         --pod-id <ID> --build-commit <COMMIT> --stream-key <N> --clock-id <N> \
         [--op-all <c0,s0,c1,s1,c2,s2,c3,s3,c4,s4,c5,s5>] \
         [--play <WAV> [--play-at <S[,S...]>]] \
         [--say <TEXT> --say-url <URL> --say-model <MODEL> --say-voice <VOICE> \
         [--say-at <S[,S...]>]] \
         [{USAGE_FLAGS} {QUEUE_FLAG} <N>] \
         [{wake_usage}] [{decide_usage}] [{listen_usage}]\n\
         --say's text is synthesised once, before the capture opens, by a request \
         to the OpenAI-compatible service at --say-url (plain http), at --rate; a \
         run with it is as repeatable as the service. --play-at and --say-at are \
         whole seconds of captured frames, strictly increasing, 0 when absent. \
         With --play or --say the playback device is opened, and starts closer \
         together than a play is long wait their turn, two at most; one more is \
         rejected. \
         The front-end flags are given all or none. {QUEUE_FLAG} is at least \
         {MIN_QUEUE_BLOCKS}: with one place, a front end that fell behind once \
         would take no block again. {USAGE_NOTES} \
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

/// The relay's queue length: this process's own front-end flag.
const QUEUE_FLAG: &str = "--front-end-queue-blocks";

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
    /// [`MIN_QUEUE_BLOCKS`].
    pub queue_blocks: usize,
    /// The wake scoring over the front end's rings, the deciding of its
    /// claims when the deciding flags are given, and the listening behind it
    /// when the listening flags are; `None` scores nothing.
    pub wake: Option<WakeConfig>,
}

/// Where and as what a capture is recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordArgs {
    /// The directory the series is written in: UTF-8, so the lines name it.
    pub dir: String,
    /// The budget and the file size, in bytes.
    pub limits: Limits,
    /// The hello's `pod_id`: 1 to 32 bytes.
    pub pod_id: String,
    /// The commit the caller states this program was built from: 40 hex
    /// digits, written as given.
    pub build_commit: String,
    /// The captured stream's key. Configuration: the same command line gives
    /// the same key at every start, after a reboot as much as before one.
    pub stream_key: u32,
    /// The identity of the capture's sample clock. Configuration, as
    /// `stream_key`; the operator's to keep distinct between boards, since
    /// nothing here can tell two boards given one identity apart.
    pub clock_id: u32,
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

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    /// Matched case-insensitively against each card's name and long name; exactly
    /// one card must match.
    pub card: String,
    pub rate_hz: u32,
    pub format: SampleFormat,
    /// One role per channel, in interleave order. Its length is the channel count
    /// demanded of the device.
    pub roles: Vec<ChannelRole>,
    /// The routing to write to the chip's `AUDIO_MGR_OP_ALL` for the capture,
    /// in the vendor's range; `None` writes nothing.
    pub op_all: Option<OpAll>,
    /// The series to record the capture in.
    pub record: RecordArgs,
    /// The file to play through the card; `None` plays no file.
    pub play: Option<PlayArgs>,
    /// The text to say through the card; `None` says nothing.
    pub say: Option<SayArgs>,
    /// The front end to run behind the capture; `None` runs none.
    pub front: Option<FrontFlags>,
}

impl Args {
    /// The stream the command line describes. [`parse`] has refused every
    /// command line whose stream is not one.
    pub fn spec(&self) -> StreamSpec<'_> {
        StreamSpec::new(self.rate_hz, self.format, &self.roles)
            .expect("the command line was checked to be a stream")
    }
}

/// Read the flags out of the arguments, which the caller has already stripped of
/// the program name. `Err` says what was not understood.
///
/// Each flag takes the next word as its value, which must not itself start with
/// `--`; `--flag=value` is not a spelling this accepts.
pub fn parse(args: &[OsString]) -> Result<Args, String> {
    let mut card = None;
    let mut rate = None;
    let mut format = None;
    let mut roles = None;
    let mut op_all = None;
    let mut record_dir = None;
    let mut budget_bytes = None;
    let mut file_bytes = None;
    let mut pod_id = None;
    let mut build_commit = None;
    let mut stream_key = None;
    let mut clock_id = None;
    let mut play = None;
    let mut play_at = None;
    let mut say: [Option<OsString>; SAY_FLAGS.len()] = Default::default();
    let mut say_at = None;
    let mut front: [Option<OsString>; FRONT_FLAGS.len()] = Default::default();
    let mut wake: [Option<OsString>; WAKE_FLAGS.len()] = Default::default();
    let mut deciding: [Option<OsString>; DECIDE_FLAGS.len()] = Default::default();
    let mut listening: [Option<OsString>; LISTEN_FLAGS.len()] = Default::default();
    let mut words = args.iter();
    // TODO(reuse-flag-scanning-loop-copied-from-flex-capture): aec_beams_replay
    // repeats this loop's scan of the front end's flags and its refusal texts.
    while let Some(flag) = words.next() {
        let flag = flag
            .to_str()
            .ok_or_else(|| format!("{flag:?} is not a flag this understands"))?;
        let slot: &mut Option<OsString> = match flag {
            "--card" => &mut card,
            "--rate" => &mut rate,
            "--format" => &mut format,
            "--roles" => &mut roles,
            "--op-all" => &mut op_all,
            "--record-dir" => &mut record_dir,
            "--record-budget-bytes" => &mut budget_bytes,
            "--record-file-bytes" => &mut file_bytes,
            "--pod-id" => &mut pod_id,
            "--build-commit" => &mut build_commit,
            "--stream-key" => &mut stream_key,
            "--clock-id" => &mut clock_id,
            "--play" => &mut play,
            "--play-at" => &mut play_at,
            "--say" => &mut say[0],
            "--say-url" => &mut say[1],
            "--say-model" => &mut say[2],
            "--say-voice" => &mut say[3],
            "--say-at" => &mut say_at,
            other => match (
                FRONT_FLAGS.iter().position(|f| *f == other),
                WAKE_FLAGS.iter().position(|f| *f == other),
                DECIDE_FLAGS.iter().position(|f| *f == other),
                LISTEN_FLAGS.iter().position(|f| *f == other),
            ) {
                (Some(at), _, _, _) => &mut front[at],
                (None, Some(at), _, _) => &mut wake[at],
                (None, None, Some(at), _) => &mut deciding[at],
                (None, None, None, Some(at)) => &mut listening[at],
                (None, None, None, None) => {
                    return Err(format!("{other:?} is not a flag this understands"));
                }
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
    let wake = all_or_none(wake, &WAKE_FLAGS)?;
    if wake.is_some() && front.iter().all(Option::is_none) {
        return Err(format!(
            "{} is given without the front-end flags",
            WAKE_FLAGS[0]
        ));
    }
    let deciding = wake_scoring_front_end::parse_deciding_group(deciding, wake.is_some())?;
    let listening = wake_scoring_front_end::parse_listening_group(listening, deciding.is_some())?;
    let required =
        |slot: Option<OsString>, flag: &str| slot.ok_or_else(|| format!("{flag} is required"));
    let text = |value: OsString, flag: &str| {
        value
            .into_string()
            .map_err(|v| format!("{flag} {v:?} is not UTF-8"))
    };

    let card = text(required(card, "--card")?, "--card")?;
    if card.is_empty() {
        return Err("--card is empty".to_owned());
    }
    let rate = text(required(rate, "--rate")?, "--rate")?;
    let rate_hz: u32 = rate
        .parse()
        .map_err(|_| format!("--rate {rate:?} is not a whole number of hertz"))?;
    if alsa_pcm::period_frames(rate_hz).is_none() {
        return Err(format!(
            "--rate {rate_hz} gives a 20 ms period of no frames"
        ));
    }
    let format = text(required(format, "--format")?, "--format")?;
    let format: SampleFormat = format
        .parse()
        .map_err(|e| format!("--format {format:?}: {e}"))?;
    let roles_text = text(required(roles, "--roles")?, "--roles")?;
    let roles = parse_roles(&roles_text)?;
    let op_all = match op_all {
        Some(value) => Some(parse_op_all(&text(value, "--op-all")?)?),
        None => None,
    };
    let dir = text(required(record_dir, "--record-dir")?, "--record-dir")?;
    let budget_bytes = text(
        required(budget_bytes, "--record-budget-bytes")?,
        "--record-budget-bytes",
    )?;
    let budget_bytes: u64 = parse_decimal(&budget_bytes, "--record-budget-bytes", BYTES)?;
    let file_bytes = text(
        required(file_bytes, "--record-file-bytes")?,
        "--record-file-bytes",
    )?;
    let file_bytes: u64 = parse_decimal(&file_bytes, "--record-file-bytes", BYTES)?;
    let pod_id = text(required(pod_id, "--pod-id")?, "--pod-id")?;
    let build_commit = text(required(build_commit, "--build-commit")?, "--build-commit")?;
    let stream_key = text(required(stream_key, "--stream-key")?, "--stream-key")?;
    let stream_key: u32 = parse_decimal(&stream_key, "--stream-key", IDENTITY)?;
    let clock_id = text(required(clock_id, "--clock-id")?, "--clock-id")?;
    let clock_id: u32 = parse_decimal(&clock_id, "--clock-id", IDENTITY)?;
    let record = RecordArgs {
        dir,
        limits: Limits::new(file_bytes, budget_bytes).map_err(|e| {
            format!("--record-file-bytes {file_bytes} --record-budget-bytes {budget_bytes}: {e}")
        })?,
        pod_id: parse_pod_id(pod_id)?,
        build_commit: parse_build_commit(build_commit)?,
        stream_key,
        clock_id,
    };
    let play = match (play, play_at) {
        (None, None) => None,
        (None, Some(_)) => return Err("--play-at is given only with --play".to_owned()),
        (Some(path), at) => Some(PlayArgs {
            path: text(path, "--play")?,
            at_s: match at {
                None => vec![0],
                Some(at) => parse_starts("--play-at", &text(at, "--play-at")?)?,
            },
        }),
    };
    let say = match (all_or_none(say, &SAY_FLAGS)?, say_at) {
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
    let args = Args {
        card,
        rate_hz,
        format,
        roles,
        op_all,
        record,
        play,
        say,
        front,
    };
    StreamSpec::new(args.rate_hz, args.format, &args.roles).map_err(|e| match e {
        SpecError::RoleTwice(_) => format!("--roles {roles_text:?}: {e}"),
        SpecError::ZeroRate | SpecError::NoRoles => {
            format!("--rate {rate_hz} --roles {roles_text:?}: {e}")
        }
    })?;
    Ok(args)
}

/// `values`, one per flag of `flags` in its order: all given, or none.
/// `Err` names the first flag missing and the first given.
fn all_or_none<const N: usize>(
    values: [Option<OsString>; N],
    flags: &[&str; N],
) -> Result<Option<[OsString; N]>, String> {
    let Some(given) = values.iter().position(Option::is_some) else {
        return Ok(None);
    };
    if let Some(missing) = values.iter().position(Option::is_none) {
        return Err(format!(
            "{} is required with {}",
            flags[missing], flags[given]
        ));
    }
    Ok(Some(values.map(|v| v.expect("every flag is given"))))
}

/// The front-end flags' values, in [`FRONT_FLAGS`]' order: all or none. The
/// wake scoring is left unset.
fn parse_front(
    values: [Option<OsString>; FRONT_FLAGS.len()],
) -> Result<Option<FrontFlags>, String> {
    let Some([front @ .., queue]) = all_or_none(values, &FRONT_FLAGS)? else {
        return Ok(None);
    };
    let args = aec_beams_front_end::parse(front)?;
    let queue = queue
        .into_string()
        .map_err(|v| format!("{QUEUE_FLAG} {v:?} is not UTF-8"))?;
    // TODO(errhandling-front-end-queue-length-unbounded-allocated-after-capture-start):
    // no upper bound; a queue too large to allocate fails only once the
    // capture has started.
    let queue_blocks: usize = parse_decimal(&queue, QUEUE_FLAG, COUNT)?;
    if queue_blocks < MIN_QUEUE_BLOCKS {
        return Err(format!(
            "{QUEUE_FLAG} {queue_blocks} is not at least {MIN_QUEUE_BLOCKS}"
        ));
    }
    Ok(Some(FrontFlags {
        args,
        queue_blocks,
        wake: None,
    }))
}

/// What a byte count's refusal says it is not a decimal of.
const BYTES: &str = "count of bytes";

/// Not empty, and no longer than the hello's field.
fn parse_pod_id(pod_id: String) -> Result<String, String> {
    if pod_id.is_empty() || pod_id.len() > POD_ID_MAX_BYTES {
        return Err(format!(
            "--pod-id {pod_id:?} is {} bytes; it must be 1 to {POD_ID_MAX_BYTES}",
            pod_id.len()
        ));
    }
    Ok(pod_id)
}

/// A commit the header states.
fn parse_build_commit(commit: String) -> Result<String, String> {
    if !frame_log::is_build_commit(&commit) {
        return Err(format!("--build-commit {commit:?} is not 40 hex digits"));
    }
    Ok(commit)
}

/// Twelve comma-separated decimal bytes, a routing in the vendor's range.
fn parse_op_all(value: &str) -> Result<OpAll, String> {
    let op_all = xvf_routing::parse_bytes(value).map_err(|e| format!("--op-all {value:?}: {e}"))?;
    xvf_routing::validate(&op_all).map_err(|e| format!("--op-all {value:?}: {e}"))?;
    Ok(op_all)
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

/// Comma-separated channel roles, each a role.
fn parse_roles(value: &str) -> Result<Vec<ChannelRole>, String> {
    value
        .split(',')
        .enumerate()
        .map(|(i, name)| {
            name.parse()
                .map_err(|e| format!("--roles {value:?}: channel {i}, {name:?}, is {e}"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use front_end_lines::Detail;
    use wake_scoring_front_end::{DecideArgs, ListenArgs, WakeArgs};

    use super::*;

    fn words(line: &str) -> Vec<OsString> {
        line.split_whitespace().map(OsString::from).collect()
    }

    const STREAM: &str = "--card Flex --rate 16000 --format s16_le --roles beam0,mic0,reference";
    const COMMIT: &str = "0123456789abcdef0123456789ABCDEF01234567";
    const RECORD: &str = "--record-dir /scratch/rec --record-budget-bytes 41943040 \
        --record-file-bytes 8388608 --pod-id bench \
        --build-commit 0123456789abcdef0123456789ABCDEF01234567 --stream-key 7 --clock-id 3";
    const FULL: &str = "--card Flex --rate 16000 --format s16_le --roles beam0,mic0,reference \
        --record-dir /scratch/rec --record-budget-bytes 41943040 \
        --record-file-bytes 8388608 --pod-id bench \
        --build-commit 0123456789abcdef0123456789ABCDEF01234567 --stream-key 7 --clock-id 3";

    #[test]
    fn every_flag_in_any_order() {
        let want = Args {
            card: "Flex".to_owned(),
            rate_hz: 16_000,
            format: SampleFormat::S16Le,
            roles: vec![
                ChannelRole::Beam { index: 0 },
                ChannelRole::Microphone { index: 0 },
                ChannelRole::PlaybackReference,
            ],
            op_all: None,
            record: RecordArgs {
                dir: "/scratch/rec".to_owned(),
                limits: Limits::new(8_388_608, 41_943_040).unwrap(),
                pod_id: "bench".to_owned(),
                build_commit: COMMIT.to_owned(),
                stream_key: 7,
                clock_id: 3,
            },
            play: None,
            say: None,
            front: None,
        };
        assert_eq!(parse(&words(FULL)), Ok(want.clone()));
        assert_eq!(
            parse(&words(&format!(
                "--roles beam0,mic0,reference --format s16_le --rate 16000 --card Flex {RECORD}"
            ))),
            Ok(want)
        );
        let s32 = parse(&words(&FULL.replace("s16_le", "s32_le"))).unwrap();
        assert_eq!(s32.format, SampleFormat::S32Le);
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
    fn a_stream_key_or_clock_id_is_a_decimal_u32() {
        let max = parse(&words(
            &FULL
                .replace("--stream-key 7", "--stream-key 4294967295")
                .replace("--clock-id 3", "--clock-id 0"),
        ))
        .unwrap();
        assert_eq!((max.record.stream_key, max.record.clock_id), (u32::MAX, 0));
        for (flag, value) in [("--stream-key", "7"), ("--clock-id", "3")] {
            for bad in ["", "+7", "-1", "0x7", "7a", "4294967296"] {
                let mut w = words(FULL);
                let at = w.iter().position(|x| x == flag).unwrap() + 1;
                assert_eq!(w[at], value);
                w[at] = OsString::from(bad);
                assert_eq!(
                    parse(&w).unwrap_err(),
                    format!("{flag} {bad:?} is not a decimal u32"),
                    "{flag} {bad}"
                );
            }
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

    #[test]
    fn bad_values_are_refused() {
        for (from, to) in [
            ("16000", "16k"),
            ("16000", "49"),
            ("s16_le", "s24_le"),
            ("Flex", "--"),
        ] {
            assert!(parse(&words(&FULL.replace(from, to))).is_err(), "{to}");
        }
        assert!(parse(&words(&FULL.replace("16000", "50"))).is_ok());
    }

    #[test]
    fn an_unknown_format_is_refused_with_the_line_s_names() {
        let err = parse(&words(&FULL.replace("s16_le", "s24_le"))).unwrap_err();
        assert!(err.starts_with("--format \"s24_le\""), "{err}");
        assert!(err.contains("s16_le") && err.contains("s32_le"), "{err}");
    }

    #[test]
    fn bad_role_names_are_refused() {
        for roles in [
            "mic0,,mic2",
            ",mic0",
            "mic0,",
            "mic0,beam0,mic0",
            "mic0,left",
        ] {
            let err = parse(&words(&FULL.replace("beam0,mic0,reference", roles))).unwrap_err();
            assert!(err.starts_with("--roles"), "{roles}: {err}");
        }
        let twice = parse(&words(
            &FULL.replace("beam0,mic0,reference", "mic0,beam0,mic0"),
        ));
        assert_eq!(
            twice.unwrap_err(),
            "--roles \"mic0,beam0,mic0\": the role mic0 is named twice"
        );
        let one = parse(&words(&FULL.replace("beam0,mic0,reference", "mic0"))).unwrap();
        assert_eq!(one.roles, vec![ChannelRole::Microphone { index: 0 }]);
    }

    const REFERENCE_ON_CHANNEL_0: &str = "12,0,1,0,1,2,7,3,1,1,1,3";

    #[test]
    fn op_all_is_optional_and_taken_in_any_place() {
        assert_eq!(parse(&words(FULL)).unwrap().op_all, None);
        let last = parse(&words(&format!("{FULL} --op-all {REFERENCE_ON_CHANNEL_0}"))).unwrap();
        assert_eq!(last.op_all, Some([12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3]));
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
    fn op_all_that_is_not_twelve_decimal_bytes_is_refused() {
        for value in [
            "12,0,1,0,1,2,7,3,1,1,1",
            "12,0,1,0,1,2,7,3,1,1,1,3,0",
            "12,0,1,0,1,2,7,3,1,1,1,256",
            "12,0,1,0,1,2,7,3,1,1,1,-1",
            "12,0,1,0,1,2,7,3,1,1,1,0x3",
            "12,0,1,0,1,2,7,3,1,1,1,3,",
        ] {
            let err = parse(&words(&format!("{FULL} --op-all {value}"))).unwrap_err();
            assert!(err.starts_with(&format!("--op-all {value:?}: ")), "{err}");
        }
        assert_eq!(
            parse(&words(&format!("{FULL} --op-all 12,0,1,0,1,2,7,3,1,1,1"))).unwrap_err(),
            "--op-all \"12,0,1,0,1,2,7,3,1,1,1\": 11 values; 12 are required"
        );
    }

    #[test]
    fn op_all_outside_the_vendor_s_range_is_refused() {
        for (value, why) in [
            ("13,0,1,0,1,2,7,3,1,1,1,3", "category 13 is above 12"),
            ("12,0,1,0,1,2,7,6,1,1,1,3", "source 6 is above 5"),
        ] {
            let err = parse(&words(&format!("{FULL} --op-all {value}"))).unwrap_err();
            assert!(
                err.starts_with(&format!("--op-all {value:?}: invalid routing: ")),
                "{err}"
            );
            assert!(err.ends_with(why), "{err}");
        }
    }

    #[test]
    fn an_empty_command_line_is_refused() {
        assert_eq!(parse(&[]).unwrap_err(), "--card is required");
    }

    #[test]
    fn the_record_flags_are_taken_in_any_place() {
        let last = parse(&words(FULL)).unwrap();
        let first = parse(&words(&format!("{RECORD} {STREAM}"))).unwrap();
        assert_eq!(first, last);
        let mixed = parse(&words(&format!(
            "--clock-id 3 --pod-id bench --record-file-bytes 8388608 {STREAM} \
             --build-commit {COMMIT} --stream-key 7 \
             --record-dir /scratch/rec --record-budget-bytes 41943040"
        )))
        .unwrap();
        assert_eq!(mixed, last);
    }

    #[test]
    fn a_record_dir_that_is_not_utf8_is_refused() {
        use std::os::unix::ffi::OsStringExt;
        let mut w = words(FULL);
        let at = w.iter().position(|x| x == "/scratch/rec").unwrap();
        w[at] = OsString::from_vec(b"/scratch/\xff".to_vec());
        assert_eq!(
            parse(&w).unwrap_err(),
            "--record-dir \"/scratch/\\xFF\" is not UTF-8"
        );
    }

    #[test]
    fn a_size_that_is_not_a_decimal_count_of_bytes_is_refused() {
        for flag in ["--record-budget-bytes", "--record-file-bytes"] {
            for bad in [
                "",
                "+8388608",
                "-1",
                "8M",
                "8388608B",
                "18446744073709551616",
            ] {
                let mut w = words(FULL);
                let at = w.iter().position(|x| x == flag).unwrap() + 1;
                w[at] = OsString::from(bad);
                assert_eq!(
                    parse(&w).unwrap_err(),
                    format!("{flag} {bad:?} is not a decimal count of bytes"),
                    "{flag} {bad}"
                );
            }
        }
    }

    #[test]
    fn a_file_size_or_budget_the_limits_refuse_is_refused_with_their_reason() {
        let small = FULL.replace("8388608", "524359");
        let err = parse(&words(&small)).unwrap_err();
        let limits = Limits::new(524_359, 41_943_040).unwrap_err();
        assert_eq!(
            err,
            format!("--record-file-bytes 524359 --record-budget-bytes 41943040: {limits}")
        );
        let tight = FULL.replace("41943040", "16777215");
        let err = parse(&words(&tight)).unwrap_err();
        let limits = Limits::new(8_388_608, 16_777_215).unwrap_err();
        assert_eq!(
            err,
            format!("--record-file-bytes 8388608 --record-budget-bytes 16777215: {limits}")
        );
        assert!(parse(&words(&FULL.replace("41943040", "16777216"))).is_ok());
    }

    #[test]
    fn a_pod_id_is_1_to_32_bytes() {
        let full = FULL;
        let at_most = "p".repeat(POD_ID_MAX_BYTES);
        let ok = parse(&words(&full.replace("bench", &at_most))).unwrap();
        assert_eq!(ok.record.pod_id, at_most);
        let err = parse(&words(&full.replace("bench", &format!("{at_most}p")))).unwrap_err();
        assert!(err.starts_with("--pod-id"), "{err}");
        // Words split on whitespace cannot carry an empty value; build it.
        let mut w = words(full);
        let at = w.iter().position(|x| x == "bench").unwrap();
        w[at] = OsString::new();
        assert!(parse(&w).unwrap_err().starts_with("--pod-id"));
    }

    #[test]
    fn a_build_commit_is_exactly_40_hex_digits() {
        let full = FULL;
        for bad in [
            &COMMIT[..39],
            &format!("{COMMIT}0")[..],
            &COMMIT.replace('A', "g"),
        ] {
            let err = parse(&words(&full.replace(COMMIT, bad))).unwrap_err();
            assert_eq!(
                err,
                format!("--build-commit {bad:?} is not 40 hex digits"),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_spec_is_the_command_line_s_stream() {
        let args = parse(&words(FULL)).unwrap();
        let spec = args.spec();
        assert_eq!(spec.rate_hz(), 16_000);
        assert_eq!(spec.format(), SampleFormat::S16Le);
        assert_eq!(spec.roles(), &args.roles[..]);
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
                    lines: Detail::Messages,
                    lines_out: "/scratch/front.jsonl".to_owned(),
                },
                queue_blocks: 100,
                wake: None,
            }
        );
        assert_eq!(parse(&words(&format!("{FRONT} {FULL}"))).unwrap(), args);
        let summary = parse(&front_with("--front-end-lines", "summary")).unwrap();
        assert_eq!(summary.front.unwrap().args.lines, Detail::Summary);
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
    fn a_queue_length_it_cannot_read_or_below_2_is_refused() {
        for (value, why) in [
            ("0", "0 is not at least 2"),
            ("1", "1 is not at least 2"),
            ("-1", "\"-1\" is not a decimal count"),
        ] {
            assert_eq!(
                parse(&front_with("--front-end-queue-blocks", value)).unwrap_err(),
                format!("--front-end-queue-blocks {why}"),
                "{value}"
            );
        }
        let least = parse(&front_with("--front-end-queue-blocks", "2")).unwrap();
        assert_eq!(least.front.unwrap().queue_blocks, 2);
        use std::os::unix::ffi::OsStringExt;
        let mut w = words(&format!("{FULL} {FRONT}"));
        let at = w.iter().position(|x| x == "100").unwrap();
        w[at] = OsString::from_vec(b"\xff".to_vec());
        assert_eq!(
            parse(&w).unwrap_err(),
            "--front-end-queue-blocks \"\\xFF\" is not UTF-8"
        );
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
