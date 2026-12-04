//! The card's and its recording's command-line flags, and the relay's queue
//! flag: their names in the order a usage states them, their usage text, and
//! their values read into [`CardArgs`] and a queue length.
//!
//! Which words are flags and which are values, and whether every required
//! flag was given, is the caller's command line's: [`parse_card`] is handed
//! one value per flag of [`CARD_FLAGS`] in its order and the optional
//! [`OP_ALL_FLAG`]'s and [`PLAYBACK_MIXER_FLAG`]'s values if given, and
//! [`parse_queue`] the value of [`QUEUE_FLAG`].

use std::ffi::OsString;
use std::num::NonZeroU32;

use audio_input::{ChannelRole, SampleFormat, SpecError, StreamSpec};
use block_relay::MIN_QUEUE_BLOCKS;
use brenn_stage::{ClockId, ClockSpec, StreamKey};
use flag_words::{COUNT, IDENTITY, parse_decimal, texts};
use frame_log::capture_stream::Limits;
use wire_frames::wire::POD_ID_MAX_BYTES;
use xvf_routing::OpAll;

/// The card's four flags and its recording's seven, all required, in the
/// order [`CARD_USAGE_FLAGS`] states them and [`parse_card`] takes their
/// values.
pub const CARD_FLAGS: [&str; 11] = [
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
];

/// The routing to write to the chip for the capture: optional.
pub const OP_ALL_FLAG: &str = "--op-all";

/// The figure for each of the card's `PCM` playback elements, in index
/// order: optional.
pub const PLAYBACK_MIXER_FLAG: &str = "--playback-mixer";

/// The card's and its recording's flags with the shapes of their values, in
/// [`CARD_FLAGS`]' order, then [`OP_ALL_FLAG`] and [`PLAYBACK_MIXER_FLAG`]
/// in brackets, as a usage text states them.
pub const CARD_USAGE_FLAGS: &str = "--card <NAME> --rate <HZ> \
    --format <s16_le|s32_le> --roles <r0,r1,...> \
    --record-dir <DIR> --record-budget-bytes <N> --record-file-bytes <N> \
    --pod-id <ID> --build-commit <COMMIT> --stream-key <N> --clock-id <N> \
    [--op-all <c0,s0,c1,s1,c2,s2,c3,s3,c4,s4,c5,s5>] \
    [--playback-mixer <v0,v1,...>]";

/// What a usage text says of [`PLAYBACK_MIXER_FLAG`]'s value and of what is
/// done with it, whether the flag is required or optional.
pub const PLAYBACK_MIXER_USAGE_NOTES: &str = "--playback-mixer is one figure \
    for each of the card's PCM playback elements, in index order, each the \
    element's own integer; the elements are set, and every playback switch of \
    theirs put on, before the playback device opens.";

/// The relay's queue length between the capture and what runs behind it.
pub const QUEUE_FLAG: &str = "--front-end-queue-blocks";

/// [`QUEUE_FLAG`] with the shape of its value, as a usage text states it.
pub const QUEUE_USAGE_FLAGS: &str = "--front-end-queue-blocks <N>";

/// What a usage text says of [`QUEUE_FLAG`].
pub const QUEUE_USAGE_NOTES: &str = "--front-end-queue-blocks is at least 2: \
    with one place, a front end that fell behind once would take no block \
    again.";

/// Where and as what a capture is recorded.
///
/// **Clocks.** `stream_key` and `clock_id` are configuration, stable across
/// starts; the rest are on no clock.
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

/// The card to capture from, the stream asked of it, its routing, and where
/// the capture is recorded.
///
/// **Clocks.** `rate_hz` is the capture clock's nominal rate, the one the
/// card is asked for; the record's identities are as [`RecordArgs`] states.
#[derive(Debug, Clone, PartialEq)]
pub struct CardArgs {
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
    /// The figure to write to each of the card's `PCM` playback elements, in
    /// index order, each the element's own integer and not a level in
    /// decibels; `None` reads and writes nothing.
    pub playback_mixer: Option<Vec<i64>>,
    /// The series to record the capture in.
    pub record: RecordArgs,
}

impl CardArgs {
    /// The stream the arguments describe. [`parse_card`] has refused every
    /// set of values whose stream is not one.
    pub fn spec(&self) -> StreamSpec<'_> {
        StreamSpec::new(self.rate_hz, self.format, &self.roles)
            .expect("the command line was checked to be a stream")
    }

    /// The captured stream's key, `--stream-key`.
    pub fn stream_key(&self) -> StreamKey {
        StreamKey(self.record.stream_key)
    }

    /// The capture's clock: `--clock-id` at `--rate`. [`parse_card`] has
    /// refused a zero rate.
    pub fn clock(&self) -> ClockSpec {
        ClockSpec {
            id: ClockId(self.record.clock_id),
            nominal_hz: NonZeroU32::new(self.rate_hz).expect("the parse refused a zero rate"),
        }
    }

    /// One period at `--rate`, the longest block the capture hands, in
    /// frames of the capture's clock. [`parse_card`] has refused a rate of
    /// no period.
    pub fn period_frames(&self) -> u64 {
        u64::from(
            alsa_pcm::period_frames(self.rate_hz).expect("the parse refused a rate of no period"),
        )
    }
}

/// The card's and its recording's values, one per flag of [`CARD_FLAGS`] in
/// its order, and [`OP_ALL_FLAG`]'s and [`PLAYBACK_MIXER_FLAG`]'s if given.
/// `Err` names the flag at fault: the first value that is not UTF-8, then the
/// first refused, in [`CARD_FLAGS`]' order with `--op-all` and
/// `--playback-mixer` after `--roles`; a stream the rate, the format and the
/// roles do not make last.
pub fn parse_card(
    values: [OsString; CARD_FLAGS.len()],
    op_all: Option<OsString>,
    playback_mixer: Option<OsString>,
) -> Result<CardArgs, String> {
    let [
        card,
        rate,
        format,
        roles_text,
        dir,
        budget_bytes,
        file_bytes,
        pod_id,
        build_commit,
        stream_key,
        clock_id,
    ] = texts(CARD_FLAGS, values)?;
    if card.is_empty() {
        return Err("--card is empty".to_owned());
    }
    let rate_hz: u32 = rate
        .parse()
        .map_err(|_| format!("--rate {rate:?} is not a whole number of hertz"))?;
    if alsa_pcm::period_frames(rate_hz).is_none() {
        return Err(format!(
            "--rate {rate_hz} gives a 20 ms period of no frames"
        ));
    }
    let format: SampleFormat = format
        .parse()
        .map_err(|e| format!("--format {format:?}: {e}"))?;
    let roles = parse_roles(&roles_text)?;
    let op_all = match op_all {
        Some(value) => {
            let [value] = texts([OP_ALL_FLAG], [value])?;
            Some(parse_op_all(&value)?)
        }
        None => None,
    };
    let playback_mixer = match playback_mixer {
        Some(value) => {
            let [value] = texts([PLAYBACK_MIXER_FLAG], [value])?;
            Some(parse_playback_mixer(&value)?)
        }
        None => None,
    };
    let budget_bytes: u64 = parse_decimal(&budget_bytes, "--record-budget-bytes", BYTES)?;
    let file_bytes: u64 = parse_decimal(&file_bytes, "--record-file-bytes", BYTES)?;
    let stream_key: u32 = parse_decimal(&stream_key, "--stream-key", IDENTITY)?;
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
    let args = CardArgs {
        card,
        rate_hz,
        format,
        roles,
        op_all,
        playback_mixer,
        record,
    };
    StreamSpec::new(args.rate_hz, args.format, &args.roles).map_err(|e| match e {
        SpecError::RoleTwice(_) => format!("--roles {roles_text:?}: {e}"),
        SpecError::ZeroRate | SpecError::NoRoles => {
            format!("--rate {rate_hz} --roles {roles_text:?}: {e}")
        }
    })?;
    Ok(args)
}

/// [`QUEUE_FLAG`]'s value: the relay's queue length in blocks, at least
/// [`MIN_QUEUE_BLOCKS`].
pub fn parse_queue(value: OsString) -> Result<usize, String> {
    let [queue] = texts([QUEUE_FLAG], [value])?;
    // TODO(errhandling-front-end-queue-length-unbounded-allocated-after-capture-start):
    // no upper bound; a queue too large to allocate fails only once the
    // capture has started.
    let queue_blocks: usize = parse_decimal(&queue, QUEUE_FLAG, COUNT)?;
    if queue_blocks < MIN_QUEUE_BLOCKS {
        return Err(format!(
            "{QUEUE_FLAG} {queue_blocks} is not at least {MIN_QUEUE_BLOCKS}"
        ));
    }
    Ok(queue_blocks)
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

/// Comma-separated decimal integers, at least one. Whether each is in its
/// element's range is the card's to say, when the mixer is read.
fn parse_playback_mixer(value: &str) -> Result<Vec<i64>, String> {
    value
        .split(',')
        .enumerate()
        .map(|(i, figure)| {
            let digits = figure.strip_prefix('-').unwrap_or(figure);
            let parsed = if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                figure.parse::<i64>().ok()
            } else {
                None
            };
            parsed.ok_or_else(|| {
                format!(
                    "{PLAYBACK_MIXER_FLAG} {value:?}: figure {i}, {figure:?}, is not a decimal integer"
                )
            })
        })
        .collect()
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

    /// The card's flags read out of `args` as a process reads them: scanned
    /// for with `flag_words`, each required one required, then parsed.
    fn parse(args: &[OsString]) -> Result<CardArgs, String> {
        let mut flags = CARD_FLAGS.to_vec();
        flags.push(OP_ALL_FLAG);
        flags.push(PLAYBACK_MIXER_FLAG);
        let mut slots = flag_words::scan(args, &flags)?;
        let values = flag_words::all_required(slots.take(&CARD_FLAGS), &CARD_FLAGS)?;
        parse_card(
            values,
            slots.one(OP_ALL_FLAG),
            slots.one(PLAYBACK_MIXER_FLAG),
        )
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
        let want = CardArgs {
            card: "Flex".to_owned(),
            rate_hz: 16_000,
            format: SampleFormat::S16Le,
            roles: vec![
                ChannelRole::Beam { index: 0 },
                ChannelRole::Microphone { index: 0 },
                ChannelRole::PlaybackReference,
            ],
            op_all: None,
            playback_mixer: None,
            record: RecordArgs {
                dir: "/scratch/rec".to_owned(),
                limits: Limits::new(8_388_608, 41_943_040).unwrap(),
                pod_id: "bench".to_owned(),
                build_commit: COMMIT.to_owned(),
                stream_key: 7,
                clock_id: 3,
            },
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
    fn the_stream_key_the_clock_and_the_period_come_from_their_own_flags() {
        let args = parse(&words(&FULL.replace("16000", "48000"))).unwrap();
        assert_eq!(args.stream_key(), StreamKey(7));
        assert_eq!(
            args.clock(),
            ClockSpec {
                id: ClockId(3),
                nominal_hz: NonZeroU32::new(48_000).unwrap(),
            }
        );
        assert_eq!(
            args.period_frames(),
            u64::from(alsa_pcm::period_frames(48_000).unwrap())
        );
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
    fn playback_mixer_is_optional_and_taken_in_any_place() {
        assert_eq!(parse(&words(FULL)).unwrap().playback_mixer, None);
        let last = parse(&words(&format!("{FULL} --playback-mixer 50,60"))).unwrap();
        assert_eq!(last.playback_mixer, Some(vec![50, 60]));
        let first = parse(&words(&format!("--playback-mixer 50,60 {FULL}"))).unwrap();
        assert_eq!(first, last);
        let one = parse(&words(&format!("{FULL} --playback-mixer -3"))).unwrap();
        assert_eq!(one.playback_mixer, Some(vec![-3]));
    }

    #[test]
    fn playback_mixer_that_is_not_decimal_integers_is_refused() {
        for (value, i, figure) in [
            ("50,", 1, ""),
            (",50", 0, ""),
            ("50,,60", 1, ""),
            ("50,loud", 1, "loud"),
            ("+50", 0, "+50"),
            ("0x3", 0, "0x3"),
            ("-", 0, "-"),
            ("5.0", 0, "5.0"),
            ("9223372036854775808", 0, "9223372036854775808"),
        ] {
            assert_eq!(
                parse(&words(&format!("{FULL} --playback-mixer {value}"))).unwrap_err(),
                format!(
                    "--playback-mixer {value:?}: figure {i}, {figure:?}, is not a decimal integer"
                ),
                "{value}"
            );
        }
        // Words split on whitespace cannot carry an empty value; build it.
        let mut w = words(&format!("{FULL} --playback-mixer 0"));
        let at = w.len() - 1;
        w[at] = OsString::new();
        assert_eq!(
            parse(&w).unwrap_err(),
            "--playback-mixer \"\": figure 0, \"\", is not a decimal integer"
        );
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
    fn a_queue_length_it_cannot_read_or_below_2_is_refused() {
        for (value, why) in [
            ("0", "0 is not at least 2"),
            ("1", "1 is not at least 2"),
            ("-1", "\"-1\" is not a decimal count"),
        ] {
            assert_eq!(
                parse_queue(value.into()).unwrap_err(),
                format!("--front-end-queue-blocks {why}"),
                "{value}"
            );
        }
        assert_eq!(parse_queue("2".into()), Ok(2));
        use std::os::unix::ffi::OsStringExt;
        assert_eq!(
            parse_queue(OsString::from_vec(b"\xff".to_vec())).unwrap_err(),
            "--front-end-queue-blocks \"\\xFF\" is not UTF-8"
        );
    }

    #[test]
    fn the_usage_states_each_flag_in_order_and_the_queue_s_least() {
        let mut from = 0;
        for flag in CARD_FLAGS
            .iter()
            .chain([&OP_ALL_FLAG, &PLAYBACK_MIXER_FLAG])
        {
            let at = CARD_USAGE_FLAGS[from..]
                .find(&format!("{flag} <"))
                .unwrap_or_else(|| panic!("{flag} in order in the usage"));
            from += at + flag.len();
        }
        assert!(CARD_USAGE_FLAGS.ends_with(']'));
        assert_eq!(QUEUE_USAGE_FLAGS, format!("{QUEUE_FLAG} <N>"));
        assert!(
            QUEUE_USAGE_NOTES
                .starts_with(&format!("{QUEUE_FLAG} is at least {MIN_QUEUE_BLOCKS}: "))
        );
    }

    #[test]
    fn the_mixer_s_usage_names_the_flag_and_the_element_the_session_sets() {
        assert!(PLAYBACK_MIXER_USAGE_NOTES.starts_with(&format!("{PLAYBACK_MIXER_FLAG} is ")));
        assert!(PLAYBACK_MIXER_USAGE_NOTES.contains(&format!(
            "the card's {} playback elements",
            crate::session::PLAYBACK_ELEMENT
        )));
    }
}
