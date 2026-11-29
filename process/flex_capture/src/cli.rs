//! The command line: four flags required, one optional, three that record the
//! capture, given together or not at all, and two that play a file, the second
//! only with the first; each at most once, in any order.
//! No subcommand and no mode flag: the process has one job.

use std::ffi::OsString;

use audio_input::{ChannelRole, SampleFormat, SpecError, StreamSpec};
use wire_frames::wire::POD_ID_MAX_BYTES;
use xvf_routing::OpAll;

pub const USAGE: &str = "usage: flex_capture --card <NAME> --rate <HZ> \
    --format <s16_le|s32_le> --roles <r0,r1,...> \
    [--op-all <c0,s0,c1,s1,c2,s2,c3,s3,c4,s4,c5,s5>] \
    [--out <PATH> --pod-id <ID> --build-commit <COMMIT>] \
    [--play <WAV> [--play-at <S[,S...]>]]";

/// Where and as what a capture is recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordArgs {
    /// The log's path, which must not exist: UTF-8, so the lines name the file
    /// the log is in.
    pub out: String,
    /// The hello's `pod_id`: 1 to 32 bytes.
    pub pod_id: String,
    /// The commit the caller states this program was built from: 40 hex
    /// digits, written as given.
    pub build_commit: String,
}

/// What to play, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayArgs {
    /// The WAV file: UTF-8, so the lines name the file played.
    pub path: String,
    /// When each play starts, in whole seconds of captured frames since the
    /// capture started; strictly increasing, and `[0]` without `--play-at`.
    pub at_s: Vec<u32>,
}

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// The log to record the capture in; `None` records nothing.
    pub record: Option<RecordArgs>,
    /// The file to play through the card; `None` plays nothing.
    pub play: Option<PlayArgs>,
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
    let mut out = None;
    let mut pod_id = None;
    let mut build_commit = None;
    let mut play = None;
    let mut play_at = None;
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
            "--out" => &mut out,
            "--pod-id" => &mut pod_id,
            "--build-commit" => &mut build_commit,
            "--play" => &mut play,
            "--play-at" => &mut play_at,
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
    let record = match (out, pod_id, build_commit) {
        (None, None, None) => None,
        (Some(out), Some(pod_id), Some(build_commit)) => Some(RecordArgs {
            out: text(out, "--out")?,
            pod_id: parse_pod_id(text(pod_id, "--pod-id")?)?,
            build_commit: parse_build_commit(text(build_commit, "--build-commit")?)?,
        }),
        (out, pod_id, build_commit) => {
            let missing: Vec<&str> = [
                (out.is_none(), "--out"),
                (pod_id.is_none(), "--pod-id"),
                (build_commit.is_none(), "--build-commit"),
            ]
            .into_iter()
            .filter_map(|(missing, flag)| missing.then_some(flag))
            .collect();
            return Err(format!(
                "--out, --pod-id and --build-commit are given together; missing: {}",
                missing.join(", ")
            ));
        }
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
    let args = Args {
        card,
        rate_hz,
        format,
        roles,
        op_all,
        record,
        play,
    };
    StreamSpec::new(args.rate_hz, args.format, &args.roles).map_err(|e| match e {
        SpecError::RoleTwice(_) => format!("--roles {roles_text:?}: {e}"),
        SpecError::ZeroRate | SpecError::NoRoles => {
            format!("--rate {rate_hz} --roles {roles_text:?}: {e}")
        }
    })?;
    Ok(args)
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

    const FULL: &str = "--card Flex --rate 16000 --format s16_le --roles beam0,mic0,reference";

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
            record: None,
            play: None,
        };
        assert_eq!(parse(&words(FULL)), Ok(want.clone()));
        assert_eq!(
            parse(&words(
                "--roles beam0,mic0,reference --format s16_le --rate 16000 --card Flex"
            )),
            Ok(want)
        );
        let s32 = parse(&words(&FULL.replace("s16_le", "s32_le"))).unwrap();
        assert_eq!(s32.format, SampleFormat::S32Le);
    }

    #[test]
    fn each_flag_is_required() {
        for flag in ["--card", "--rate", "--format", "--roles"] {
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

    const COMMIT: &str = "0123456789abcdef0123456789ABCDEF01234567";
    const RECORD: &str = "--out /scratch/a.flog --pod-id bench \
        --build-commit 0123456789abcdef0123456789ABCDEF01234567";

    #[test]
    fn the_three_record_flags_are_taken_together_in_any_place() {
        let want = Some(RecordArgs {
            out: "/scratch/a.flog".to_owned(),
            pod_id: "bench".to_owned(),
            build_commit: COMMIT.to_owned(),
        });
        let last = parse(&words(&format!("{FULL} {RECORD}"))).unwrap();
        assert_eq!(last.record, want);
        let first = parse(&words(&format!("{RECORD} {FULL}"))).unwrap();
        assert_eq!(first, last);
        let mixed = parse(&words(&format!(
            "--pod-id bench {FULL} --build-commit {COMMIT} --out /scratch/a.flog"
        )))
        .unwrap();
        assert_eq!(mixed, last);
    }

    #[test]
    fn a_record_flag_without_the_others_is_refused_naming_what_is_missing() {
        for (given, missing) in [
            ("--out /scratch/a.flog", "--pod-id, --build-commit"),
            ("--pod-id bench", "--out, --build-commit"),
            (&format!("--build-commit {COMMIT}")[..], "--out, --pod-id"),
            ("--out /scratch/a.flog --pod-id bench", "--build-commit"),
            (
                &format!("--pod-id bench --build-commit {COMMIT}")[..],
                "--out",
            ),
        ] {
            let err = parse(&words(&format!("{FULL} {given}"))).unwrap_err();
            assert_eq!(
                err,
                format!(
                    "--out, --pod-id and --build-commit are given together; missing: {missing}"
                ),
                "{given}"
            );
        }
        let twice = parse(&words(&format!("{FULL} {RECORD} --out /scratch/b.flog")));
        assert_eq!(twice.unwrap_err(), "--out is given more than once");
    }

    #[test]
    fn an_out_path_that_is_not_utf8_is_refused() {
        use std::os::unix::ffi::OsStringExt;
        let mut w = words(&format!("{FULL} {RECORD}"));
        let at = w.iter().position(|x| x == "/scratch/a.flog").unwrap();
        w[at] = OsString::from_vec(b"/scratch/\xff.flog".to_vec());
        assert_eq!(
            parse(&w).unwrap_err(),
            "--out \"/scratch/\\xFF.flog\" is not UTF-8"
        );
    }

    #[test]
    fn a_pod_id_is_1_to_32_bytes() {
        let full = format!("{FULL} {RECORD}");
        let at_most = "p".repeat(POD_ID_MAX_BYTES);
        let ok = parse(&words(&full.replace("bench", &at_most))).unwrap();
        assert_eq!(ok.record.unwrap().pod_id, at_most);
        let err = parse(&words(&full.replace("bench", &format!("{at_most}p")))).unwrap_err();
        assert!(err.starts_with("--pod-id"), "{err}");
        // Words split on whitespace cannot carry an empty value; build it.
        let mut w = words(&full);
        let at = w.iter().position(|x| x == "bench").unwrap();
        w[at] = OsString::new();
        assert!(parse(&w).unwrap_err().starts_with("--pod-id"));
    }

    #[test]
    fn a_build_commit_is_exactly_40_hex_digits() {
        let full = format!("{FULL} {RECORD}");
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

    #[test]
    fn a_play_path_that_is_not_utf8_is_refused() {
        use std::os::unix::ffi::OsStringExt;
        let mut w = words(&format!("{FULL} --play a.wav"));
        let at = w.len() - 1;
        w[at] = OsString::from_vec(b"\xff.wav".to_vec());
        assert_eq!(parse(&w).unwrap_err(), "--play \"\\xFF.wav\" is not UTF-8");
    }
}
