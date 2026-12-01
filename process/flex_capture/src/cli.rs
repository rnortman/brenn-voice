//! The command line: eleven flags required, four of the stream and seven of
//! its recording, one optional, two that play a file, the second only with
//! the first, and eleven that run the front end, all or none; each at most
//! once, in any order.
//! No subcommand and no mode flag: the process has one job.

use std::ffi::OsString;
use std::str::FromStr;

use audio_input::{ChannelRole, SampleFormat, SpecError, StreamSpec};
use block_relay::MIN_QUEUE_BLOCKS;
use frame_log::capture_stream::Limits;
use front_end_lines::Detail;
use wire_frames::wire::POD_ID_MAX_BYTES;
use xvf_routing::OpAll;

pub const USAGE: &str = "usage: flex_capture --card <NAME> --rate <HZ> \
    --format <s16_le|s32_le> --roles <r0,r1,...> \
    --record-dir <DIR> --record-budget-bytes <N> --record-file-bytes <N> \
    --pod-id <ID> --build-commit <COMMIT> --stream-key <N> --clock-id <N> \
    [--op-all <c0,s0,c1,s1,c2,s2,c3,s3,c4,s4,c5,s5>] \
    [--play <WAV> [--play-at <S[,S...]>]] \
    [--cancelled-stream-key <N> --beams-stream-key <N> \
    --canceller-partitions <N> --canceller-drift <F> \
    --array-mics <N> --array-spacing-frames <F> --beam-angles-deg <A[,A...]> \
    --retain-frames <N> --front-end-queue-blocks <N> \
    --front-end-lines <summary|messages> --front-end-lines-out <PATH>]\n\
    The front-end flags are given all or none. --front-end-lines messages \
    adds a line per microphone per block of the canceller's, about 250 lines \
    a second at 16 kHz with four microphones. --front-end-lines-out must not \
    be the process's stdout. --front-end-queue-blocks is at least 2: with one \
    place, a front end that fell behind once would take no block again.";

/// The front-end flags, in the order the usage states them: given all or
/// none.
const FRONT_FLAGS: [&str; 11] = [
    "--cancelled-stream-key",
    "--beams-stream-key",
    "--canceller-partitions",
    "--canceller-drift",
    "--array-mics",
    "--array-spacing-frames",
    "--beam-angles-deg",
    "--retain-frames",
    "--front-end-queue-blocks",
    "--front-end-lines",
    "--front-end-lines-out",
];

/// How the front end is configured. The stages refuse what they cannot
/// run when the front end is built; this holds what the command line could
/// read.
#[derive(Debug, Clone, PartialEq)]
pub struct FrontArgs {
    /// The cancelled microphones' stream key. Configuration, as the captured
    /// stream's key.
    pub cancelled_stream_key: u32,
    /// The beams' stream key, likewise.
    pub beams_stream_key: u32,
    pub canceller_partitions: usize,
    /// Finite; the canceller refuses what it cannot run.
    pub canceller_drift: f32,
    pub array_mics: usize,
    /// The line array's spacing, in frames of the capture's clock at its
    /// nominal rate. Finite.
    pub array_spacing_frames: f32,
    /// One beam per angle, in degrees, each in `[0, 180]`.
    pub beam_angles_deg: Vec<f32>,
    /// Each ring's capacity, in frames of the capture's clock.
    pub retain_frames: usize,
    /// The queue between the capture and the front end, in blocks; at least
    /// [`MIN_QUEUE_BLOCKS`].
    pub queue_blocks: usize,
    pub lines: Detail,
    /// Where the front end's per-frame lines are appended: UTF-8, so
    /// `front_end_started` names it.
    pub lines_out: String,
}

impl FrontArgs {
    /// The beam angles in radians, in the order given.
    pub fn beam_angles_rad(&self) -> Vec<f32> {
        self.beam_angles_deg
            .iter()
            .map(|a| a.to_radians())
            .collect()
    }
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
    /// The file to play through the card; `None` plays nothing.
    pub play: Option<PlayArgs>,
    /// The front end to run behind the capture; `None` runs none.
    pub front: Option<FrontArgs>,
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
    let mut front: [Option<OsString>; FRONT_FLAGS.len()] = Default::default();
    let mut words = args.iter();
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
            other => match FRONT_FLAGS.iter().position(|f| *f == other) {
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
                Some(at) => parse_play_at(&text(at, "--play-at")?)?,
            },
        }),
    };
    let front = parse_front(front)?;
    let args = Args {
        card,
        rate_hz,
        format,
        roles,
        op_all,
        record,
        play,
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

/// The front-end flags' values, in [`FRONT_FLAGS`]' order: all or none.
fn parse_front(values: [Option<OsString>; FRONT_FLAGS.len()]) -> Result<Option<FrontArgs>, String> {
    let Some(given) = values.iter().position(Option::is_some) else {
        return Ok(None);
    };
    if let Some(missing) = values.iter().position(Option::is_none) {
        return Err(format!(
            "{} is required with {}",
            FRONT_FLAGS[missing], FRONT_FLAGS[given]
        ));
    }
    let mut texts = Vec::with_capacity(FRONT_FLAGS.len());
    for (value, flag) in values.into_iter().zip(FRONT_FLAGS) {
        let value = value.expect("every front-end flag is given");
        texts.push(
            value
                .into_string()
                .map_err(|v| format!("{flag} {v:?} is not UTF-8"))?,
        );
    }
    let [
        cancelled,
        beams,
        partitions,
        drift,
        mics,
        spacing,
        angles,
        retain,
        queue,
        lines,
        lines_out,
    ] = <[String; FRONT_FLAGS.len()]>::try_from(texts).expect("one text per front-end flag");
    // TODO(errhandling-front-end-queue-length-unbounded-allocated-after-capture-start):
    // no upper bound; a queue too large to allocate fails only once the
    // capture has started.
    let queue_blocks: usize = parse_decimal(&queue, "--front-end-queue-blocks", COUNT)?;
    if queue_blocks < MIN_QUEUE_BLOCKS {
        return Err(format!(
            "--front-end-queue-blocks {queue_blocks} is not at least {MIN_QUEUE_BLOCKS}"
        ));
    }
    let lines = match lines.as_str() {
        "summary" => Detail::Summary,
        "messages" => Detail::Messages,
        _ => {
            return Err(format!(
                "--front-end-lines {lines:?} is not summary or messages"
            ));
        }
    };
    if lines_out.is_empty() {
        return Err("--front-end-lines-out is empty".to_owned());
    }
    Ok(Some(FrontArgs {
        cancelled_stream_key: parse_decimal(&cancelled, "--cancelled-stream-key", IDENTITY)?,
        beams_stream_key: parse_decimal(&beams, "--beams-stream-key", IDENTITY)?,
        canceller_partitions: parse_decimal(&partitions, "--canceller-partitions", COUNT)?,
        canceller_drift: parse_finite(&drift, "--canceller-drift")?,
        array_mics: parse_decimal(&mics, "--array-mics", COUNT)?,
        array_spacing_frames: parse_finite(&spacing, "--array-spacing-frames")?,
        beam_angles_deg: parse_angles(&angles)?,
        retain_frames: parse_decimal(&retain, "--retain-frames", COUNT)?,
        queue_blocks,
        lines,
        lines_out,
    }))
}

/// A finite number in Rust's decimal notation.
fn parse_finite(value: &str, flag: &str) -> Result<f32, String> {
    value
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| format!("{flag} {value:?} is not a finite number"))
}

/// Comma-separated degrees, each in `[0, 180]`.
fn parse_angles(value: &str) -> Result<Vec<f32>, String> {
    if value.is_empty() {
        return Err("--beam-angles-deg is empty".to_owned());
    }
    value
        .split(',')
        .map(|s| {
            let angle = parse_finite(s, "--beam-angles-deg").map_err(|_| {
                format!("--beam-angles-deg {value:?}: {s:?} is not a number of degrees")
            })?;
            if !(0.0..=180.0).contains(&angle) {
                return Err(format!(
                    "--beam-angles-deg {value:?}: {s} is not within [0, 180]"
                ));
            }
            Ok(angle)
        })
        .collect()
}

/// What a count's refusal says it is not a decimal of.
const COUNT: &str = "count";

/// What a byte count's refusal says it is not a decimal of.
const BYTES: &str = "count of bytes";

/// What an identity's refusal says it is not a decimal of.
const IDENTITY: &str = "u32";

/// Decimal digits only, no sign and no suffix, that fit a `T`; refused as
/// not a decimal `what`.
fn parse_decimal<T: FromStr>(value: &str, flag: &str, what: &str) -> Result<T, String> {
    let refused = || format!("{flag} {value:?} is not a decimal {what}");
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refused());
    }
    value.parse().map_err(|_| refused())
}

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

/// Comma-separated whole seconds, strictly increasing.
fn parse_play_at(value: &str) -> Result<Vec<u32>, String> {
    if value.is_empty() {
        return Err("--play-at is empty".to_owned());
    }
    let at_s = value
        .split(',')
        .map(|s| {
            s.parse::<u32>()
                .map_err(|_| format!("--play-at {value:?}: {s:?} is not a whole number of seconds"))
        })
        .collect::<Result<Vec<u32>, String>>()?;
    if let Some(pair) = at_s.windows(2).find(|pair| pair[1] <= pair[0]) {
        return Err(format!(
            "--play-at {value:?}: {} does not come after {}",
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

    const FRONT: &str = "--cancelled-stream-key 8 --beams-stream-key 9 \
        --canceller-partitions 16 --canceller-drift 0.99999 --array-mics 4 \
        --array-spacing-frames 1.54 --beam-angles-deg 30,90,150 --retain-frames 16000 \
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
            FrontArgs {
                cancelled_stream_key: 8,
                beams_stream_key: 9,
                canceller_partitions: 16,
                canceller_drift: 0.99999,
                array_mics: 4,
                array_spacing_frames: 1.54,
                beam_angles_deg: vec![30.0, 90.0, 150.0],
                retain_frames: 16_000,
                queue_blocks: 100,
                lines: Detail::Messages,
                lines_out: "/scratch/front.jsonl".to_owned(),
            }
        );
        assert_eq!(parse(&words(&format!("{FRONT} {FULL}"))).unwrap(), args);
        let rad = front.beam_angles_rad();
        assert_eq!(rad.len(), 3);
        assert!((rad[0] - std::f32::consts::FRAC_PI_6).abs() < 1e-6);
        assert!((rad[2] - 5.0 * std::f32::consts::FRAC_PI_6).abs() < 1e-6);
        let summary = parse(&front_with("--front-end-lines", "summary")).unwrap();
        assert_eq!(summary.front.unwrap().lines, Detail::Summary);
        assert_eq!(parse(&words(FULL)).unwrap().front, None);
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
    fn a_front_end_value_it_cannot_read_is_refused() {
        for (flag, value, why) in [
            (
                "--cancelled-stream-key",
                "-1",
                "\"-1\" is not a decimal u32",
            ),
            (
                "--beams-stream-key",
                "4294967296",
                "\"4294967296\" is not a decimal u32",
            ),
            (
                "--canceller-partitions",
                "16.0",
                "\"16.0\" is not a decimal count",
            ),
            ("--canceller-drift", "NaN", "\"NaN\" is not a finite number"),
            ("--canceller-drift", "inf", "\"inf\" is not a finite number"),
            ("--array-mics", "four", "\"four\" is not a decimal count"),
            (
                "--array-spacing-frames",
                "1.5x",
                "\"1.5x\" is not a finite number",
            ),
            ("--retain-frames", "16k", "\"16k\" is not a decimal count"),
            ("--front-end-queue-blocks", "0", "0 is not at least 2"),
            ("--front-end-queue-blocks", "1", "1 is not at least 2"),
            (
                "--front-end-queue-blocks",
                "-1",
                "\"-1\" is not a decimal count",
            ),
            (
                "--front-end-lines",
                "all",
                "\"all\" is not summary or messages",
            ),
        ] {
            assert_eq!(
                parse(&front_with(flag, value)).unwrap_err(),
                format!("{flag} {why}"),
                "{flag} {value}"
            );
        }
        assert_eq!(
            parse(&front_with("--front-end-lines-out", "")).unwrap_err(),
            "--front-end-lines-out is empty"
        );
        let least = parse(&front_with("--front-end-queue-blocks", "2")).unwrap();
        assert_eq!(least.front.unwrap().queue_blocks, 2);
    }

    #[test]
    fn a_beam_angle_is_degrees_within_0_to_180() {
        let edges = parse(&front_with("--beam-angles-deg", "0,180")).unwrap();
        assert_eq!(edges.front.unwrap().beam_angles_deg, vec![0.0, 180.0]);
        for (list, why) in [
            ("181", "181 is not within [0, 180]"),
            ("30,-1", "-1 is not within [0, 180]"),
            ("30,,90", "\"\" is not a number of degrees"),
            ("thirty", "\"thirty\" is not a number of degrees"),
            ("30,inf", "\"inf\" is not a number of degrees"),
        ] {
            assert_eq!(
                parse(&front_with("--beam-angles-deg", list)).unwrap_err(),
                format!("--beam-angles-deg {list:?}: {why}"),
                "{list}"
            );
        }
        assert_eq!(
            parse(&front_with("--beam-angles-deg", "")).unwrap_err(),
            "--beam-angles-deg is empty"
        );
    }

    #[test]
    fn a_front_end_lines_path_that_is_not_utf8_is_refused() {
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
}
