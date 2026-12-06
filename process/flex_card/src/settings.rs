//! The card's and its recording's sections, `[card]` and `[recording]`, read
//! into [`CardArgs`], and the relay's, `[relay]`, read into [`RelayArgs`].
//!
//! Every key is required but `card.op_all` and `card.playback_mixer`; a key
//! the section does not have is refused by the statement, naming its path.
//!
//! **Clocks.** `card.rate_hz` is the capture clock's nominal rate, the one the
//! card is asked for. `recording.stream_key` and `recording.clock_id` are
//! configuration, stable across starts: the same statement gives the same key
//! and the same clock identity at every start. `relay.stall_frames` is a
//! length in frames of the capture's clock. `relay.queue_blocks`, a count of
//! blocks, and the rest are on no clock.

use std::num::NonZeroU32;

use ::settings::{Section, Statement, quoted};
use audio_input::{ChannelRole, SampleFormat, SpecError, StreamSpec};
use block_relay::MIN_QUEUE_BLOCKS;
use brenn_stage::{ClockId, ClockSpec, StreamKey};
use frame_log::capture_stream::Limits;
use wire_frames::wire::POD_ID_MAX_BYTES;
use xvf_routing::OpAll;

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
    /// The captured stream's key. Configuration: the same statement gives the
    /// same key at every start, after a reboot as much as before one.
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
    /// The stream the arguments describe. [`read_card`] has refused every
    /// statement whose stream is not one.
    pub fn spec(&self) -> StreamSpec<'_> {
        StreamSpec::new(self.rate_hz, self.format, &self.roles)
            .expect("the statement was checked to be a stream")
    }

    /// The captured stream's key, `recording.stream_key`.
    pub fn stream_key(&self) -> StreamKey {
        StreamKey(self.record.stream_key)
    }

    /// The capture's clock: `recording.clock_id` at `card.rate_hz`.
    /// [`read_card`] has refused a zero rate.
    pub fn clock(&self) -> ClockSpec {
        ClockSpec {
            id: ClockId(self.record.clock_id),
            nominal_hz: NonZeroU32::new(self.rate_hz).expect("the reader refused a zero rate"),
        }
    }

    /// One period at `card.rate_hz`, the longest block the capture hands, in
    /// frames of the capture's clock. [`read_card`] has refused a rate of no
    /// period.
    pub fn period_frames(&self) -> u64 {
        u64::from(
            alsa_pcm::period_frames(self.rate_hz).expect("the reader refused a rate of no period"),
        )
    }
}

/// `[card]` and `[recording]`, read. `Err` names the key at fault: `[card]`'s
/// keys in the order `name`, `rate_hz`, `format`, `roles`, `op_all`,
/// `playback_mixer`; then `[recording]`'s, `dir`, `budget_bytes`,
/// `file_bytes`, `pod_id`, `build_commit`, `stream_key`, `clock_id`, then the
/// file size against the budget, the pod id's length and the commit's
/// digits; a stream the rate, the format and the roles do not make last.
pub fn read_card(statement: &mut Statement) -> Result<CardArgs, String> {
    let card = statement.section("card", read_card_section)?;
    let record = statement.section("recording", read_recording)?;
    let args = CardArgs {
        card: card.name,
        rate_hz: card.rate_hz,
        format: card.format,
        roles: card.roles,
        op_all: card.op_all,
        playback_mixer: card.playback_mixer,
        record,
    };
    StreamSpec::new(args.rate_hz, args.format, &args.roles).map_err(|e| match e {
        SpecError::RoleTwice(_) => format!("card.roles: {e}"),
        SpecError::ZeroRate | SpecError::NoRoles => {
            format!("card.rate_hz {} card.roles: {e}", args.rate_hz)
        }
    })?;
    Ok(args)
}

/// The relay's queue and the bound at which its consumer is given up.
///
/// **Clocks.** `stall_frames` is a length in frames of the capture's clock,
/// in whatever epoch the capture is in; `queue_blocks` is a count of blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayArgs {
    /// The relay's queue length in blocks, at least [`MIN_QUEUE_BLOCKS`].
    pub queue_blocks: usize,
    /// Frames of offered blocks that may pass with no block taken for the
    /// consumer before it is given up; above zero.
    pub stall_frames: u64,
}

/// `[relay]`, read. `Err` names the key at fault, `queue_blocks` then
/// `stall_frames`.
pub fn read_relay(statement: &mut Statement) -> Result<RelayArgs, String> {
    statement.section("relay", |relay| {
        // TODO(errhandling-front-end-queue-length-unbounded-allocated-after-capture-start):
        // no upper bound; a queue too large to allocate fails only once the
        // capture has started.
        let queue_blocks: usize = relay.count("queue_blocks")?;
        if queue_blocks < MIN_QUEUE_BLOCKS {
            return Err(format!(
                "{} {queue_blocks} is not at least {MIN_QUEUE_BLOCKS}",
                relay.name("queue_blocks")
            ));
        }
        let stall_frames = relay.count_above_zero("stall_frames")?;
        Ok(RelayArgs {
            queue_blocks,
            stall_frames,
        })
    })
}

/// What `[card]` states: [`CardArgs`] but its record.
struct CardSection {
    name: String,
    rate_hz: u32,
    format: SampleFormat,
    roles: Vec<ChannelRole>,
    op_all: Option<OpAll>,
    playback_mixer: Option<Vec<i64>>,
}

/// `[card]`'s keys.
fn read_card_section(card: &mut Section) -> Result<CardSection, String> {
    let name = card.text("name")?;
    if name.is_empty() {
        return Err(format!("{} is empty", card.name("name")));
    }
    let rate_hz: u32 = card.count("rate_hz")?;
    if alsa_pcm::period_frames(rate_hz).is_none() {
        return Err(format!(
            "{} {rate_hz} gives a 20 ms period of no frames",
            card.name("rate_hz")
        ));
    }
    let format = card.text("format")?;
    let format: SampleFormat = format
        .parse()
        .map_err(|e| format!("{} {}: {e}", card.name("format"), quoted(&format)))?;
    let roles = read_roles(card)?;
    let op_all = read_op_all(card)?;
    let playback_mixer = card.optional_integers::<i64>("playback_mixer")?;
    if playback_mixer.as_ref().is_some_and(Vec::is_empty) {
        return Err(format!("{} is empty", card.name("playback_mixer")));
    }
    Ok(CardSection {
        name,
        rate_hz,
        format,
        roles,
        op_all,
        playback_mixer,
    })
}

/// `[recording]`'s keys.
fn read_recording(recording: &mut Section) -> Result<RecordArgs, String> {
    let dir = recording.text("dir")?;
    let budget_bytes: u64 = recording.count("budget_bytes")?;
    let file_bytes: u64 = recording.count("file_bytes")?;
    let pod_id = recording.text("pod_id")?;
    let build_commit = recording.text("build_commit")?;
    let stream_key: u32 = recording.count("stream_key")?;
    let clock_id: u32 = recording.count("clock_id")?;
    let limits = Limits::new(file_bytes, budget_bytes).map_err(|e| {
        format!(
            "{} {file_bytes} {} {budget_bytes}: {e}",
            recording.name("file_bytes"),
            recording.name("budget_bytes")
        )
    })?;
    if pod_id.is_empty() || pod_id.len() > POD_ID_MAX_BYTES {
        return Err(format!(
            "{} {} is {} bytes; it must be 1 to {POD_ID_MAX_BYTES}",
            recording.name("pod_id"),
            quoted(&pod_id),
            pod_id.len()
        ));
    }
    if !frame_log::is_build_commit(&build_commit) {
        return Err(format!(
            "{} {} is not 40 hex digits",
            recording.name("build_commit"),
            quoted(&build_commit)
        ));
    }
    Ok(RecordArgs {
        dir,
        limits,
        pod_id,
        build_commit,
        stream_key,
        clock_id,
    })
}

/// One role per channel, each a role's name.
fn read_roles(card: &mut Section) -> Result<Vec<ChannelRole>, String> {
    let names = card.texts("roles")?;
    names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            name.parse()
                .map_err(|e| format!("{}[{i}] {} is {e}", card.name("roles"), quoted(name)))
        })
        .collect()
}

/// Twelve bytes, a routing in the vendor's range, or `None` when absent.
fn read_op_all(card: &mut Section) -> Result<Option<OpAll>, String> {
    let Some(bytes) = card.optional_integers::<u8>("op_all")? else {
        return Ok(None);
    };
    let op_all: OpAll = bytes.as_slice().try_into().map_err(|_| {
        format!(
            "{}: {} values; {} are required",
            card.name("op_all"),
            bytes.len(),
            size_of::<OpAll>()
        )
    })?;
    xvf_routing::validate(&op_all).map_err(|e| format!("{}: {e}", card.name("op_all")))?;
    Ok(Some(op_all))
}

#[cfg(test)]
mod tests {
    use statement_text::{added, restated, without};

    use super::*;

    const COMMIT: &str = "0123456789abcdef0123456789ABCDEF01234567";

    /// The bench's card and recording, one key to a line.
    const FULL: &str = r#"
[card]
name = "Flex"
rate_hz = 16000
format = "s16_le"
roles = ["beam0", "mic0", "reference"]

[recording]
dir = "/scratch/rec"
budget_bytes = 41943040
file_bytes = 8388608
pod_id = "bench"
build_commit = "0123456789abcdef0123456789ABCDEF01234567"
stream_key = 7
clock_id = 3
"#;

    /// [`FULL`] with `key`, in whichever of `[card]` and `[recording]` has
    /// it, stating `value`.
    fn with(key: &str, value: &str) -> String {
        let header = if ["name", "rate_hz", "format", "roles"].contains(&key) {
            "[card]"
        } else {
            "[recording]"
        };
        restated(FULL, header, key, value)
    }

    /// [`FULL`] with `line` added to `[card]`.
    fn card_with(line: &str) -> String {
        added(FULL, "[card]", line)
    }

    /// The card read out of `text` as a process reads it, every section
    /// taken.
    fn read(text: &str) -> Result<CardArgs, String> {
        let mut statement = Statement::parse(text)?;
        let card = read_card(&mut statement)?;
        statement.finish()?;
        Ok(card)
    }

    fn queue(value: &str) -> Result<usize, String> {
        relay_of(&format!(
            "[relay]\nqueue_blocks = {value}\nstall_frames = 1\n"
        ))
        .map(|relay| relay.queue_blocks)
    }

    fn stall(value: &str) -> Result<u64, String> {
        relay_of(&format!(
            "[relay]\nqueue_blocks = 2\nstall_frames = {value}\n"
        ))
        .map(|relay| relay.stall_frames)
    }

    #[test]
    fn every_key_is_read_in_any_order() {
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
        assert_eq!(read(FULL), Ok(want.clone()));
        let (card, recording) = FULL.split_at(FULL.find("[recording]").unwrap());
        assert_eq!(read(&format!("{recording}\n{card}")), Ok(want.clone()));
        let inline = format!(
            "recording = {{ clock_id = 3, stream_key = 7, build_commit = \"{COMMIT}\", \
             pod_id = \"bench\", file_bytes = 8388608, budget_bytes = 41943040, \
             dir = \"/scratch/rec\" }}\n\
             card.roles = [\"beam0\", \"mic0\", \"reference\"]\n\
             card.format = \"s16_le\"\ncard.rate_hz = 16000\ncard.name = \"Flex\"\n"
        );
        assert_eq!(read(&inline), Ok(want));
        let s32 = read(&with("format", "\"s32_le\"")).unwrap();
        assert_eq!(s32.format, SampleFormat::S32Le);
    }

    #[test]
    fn the_stream_key_the_clock_and_the_period_come_from_their_own_keys() {
        let args = read(&with("rate_hz", "48000")).unwrap();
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
    fn a_stream_key_or_clock_id_is_a_whole_u32() {
        let max = read(&restated(
            &with("stream_key", "4294967295"),
            "[recording]",
            "clock_id",
            "0",
        ))
        .unwrap();
        assert_eq!((max.record.stream_key, max.record.clock_id), (u32::MAX, 0));
        for key in ["stream_key", "clock_id"] {
            for (bad, why) in [
                ("\"7\"", "is not a whole number"),
                ("7.0", "is not a whole number"),
                ("-1", "is not a whole number that fits u32"),
                ("4294967296", "is not a whole number that fits u32"),
            ] {
                assert_eq!(
                    read(&with(key, bad)).unwrap_err(),
                    format!("recording.{key} {bad} {why}"),
                    "{key} {bad}"
                );
            }
        }
    }

    #[test]
    fn bad_values_are_refused() {
        for (key, value, refusal) in [
            (
                "rate_hz",
                "\"16k\"",
                "card.rate_hz \"16k\" is not a whole number",
            ),
            (
                "rate_hz",
                "49",
                "card.rate_hz 49 gives a 20 ms period of no frames",
            ),
            (
                "rate_hz",
                "16000.0",
                "card.rate_hz 16000.0 is not a whole number",
            ),
            ("name", "\"\"", "card.name is empty"),
            ("name", "7", "card.name 7 is not a string"),
        ] {
            assert_eq!(
                read(&with(key, value)).unwrap_err(),
                refusal,
                "{key} {value}"
            );
        }
        assert!(read(&with("rate_hz", "50")).is_ok());
    }

    #[test]
    fn an_unknown_format_is_refused_with_the_names_it_takes() {
        let err = read(&with("format", "\"s24_le\"")).unwrap_err();
        assert!(err.starts_with("card.format \"s24_le\": "), "{err}");
        assert!(err.contains("s16_le") && err.contains("s32_le"), "{err}");
    }

    #[test]
    fn bad_role_names_are_refused() {
        for roles in [
            r#"["mic0", "", "mic2"]"#,
            r#"["", "mic0"]"#,
            r#"["mic0", "beam0", "mic0"]"#,
            r#"["mic0", "left"]"#,
            r#""mic0""#,
            "[0]",
        ] {
            let err = read(&with("roles", roles)).unwrap_err();
            assert!(err.starts_with("card.roles"), "{roles}: {err}");
        }
        assert!(
            read(&with("roles", r#"["mic0", "left"]"#))
                .unwrap_err()
                .starts_with("card.roles[1] \"left\" is "),
        );
        assert_eq!(
            read(&with("roles", r#"["mic0", "beam0", "mic0"]"#)).unwrap_err(),
            "card.roles: the role mic0 is named twice"
        );
        assert!(
            read(&with("roles", "[]"))
                .unwrap_err()
                .starts_with("card.rate_hz 16000 card.roles: ")
        );
        let one = read(&with("roles", r#"["mic0"]"#)).unwrap();
        assert_eq!(one.roles, vec![ChannelRole::Microphone { index: 0 }]);
    }

    const REFERENCE_ON_CHANNEL_0: &str = "[12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3]";

    #[test]
    fn op_all_is_optional() {
        assert_eq!(read(FULL).unwrap().op_all, None);
        let stated = read(&card_with(&format!("op_all = {REFERENCE_ON_CHANNEL_0}"))).unwrap();
        assert_eq!(stated.op_all, Some([12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3]));
    }

    #[test]
    fn op_all_that_is_not_twelve_bytes_is_refused() {
        for (value, refusal) in [
            (
                "[12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1]",
                "card.op_all: 11 values; 12 are required",
            ),
            (
                "[12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3, 0]",
                "card.op_all: 13 values; 12 are required",
            ),
            (
                "[12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 256]",
                "card.op_all[11] 256 is not a whole number that fits u8",
            ),
            (
                "[12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, -1]",
                "card.op_all[11] -1 is not a whole number that fits u8",
            ),
            (
                "[12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, \"3\"]",
                "card.op_all[11] \"3\" is not a whole number",
            ),
            (
                "\"12,0,1,0,1,2,7,3,1,1,1,3\"",
                "card.op_all \"12,0,1,0,1,2,7,3,1,1,1,3\" is not an array of whole numbers",
            ),
        ] {
            assert_eq!(
                read(&card_with(&format!("op_all = {value}"))).unwrap_err(),
                refusal,
                "{value}"
            );
        }
    }

    #[test]
    fn op_all_outside_the_vendor_s_range_is_refused() {
        for (value, why) in [
            (
                "[13, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3]",
                "category 13 is above 12",
            ),
            (
                "[12, 0, 1, 0, 1, 2, 7, 6, 1, 1, 1, 3]",
                "source 6 is above 5",
            ),
        ] {
            let err = read(&card_with(&format!("op_all = {value}"))).unwrap_err();
            assert!(err.starts_with("card.op_all: invalid routing: "), "{err}");
            assert!(err.ends_with(why), "{err}");
        }
    }

    #[test]
    fn playback_mixer_is_optional() {
        assert_eq!(read(FULL).unwrap().playback_mixer, None);
        let two = read(&card_with("playback_mixer = [50, 60]")).unwrap();
        assert_eq!(two.playback_mixer, Some(vec![50, 60]));
        let one = read(&card_with("playback_mixer = [-3]")).unwrap();
        assert_eq!(one.playback_mixer, Some(vec![-3]));
    }

    #[test]
    fn playback_mixer_that_is_not_whole_numbers_is_refused() {
        for (value, refusal) in [
            ("[]", "card.playback_mixer is empty"),
            (
                "[50, \"loud\"]",
                "card.playback_mixer[1] \"loud\" is not a whole number",
            ),
            ("[5.0]", "card.playback_mixer[0] 5.0 is not a whole number"),
            (
                "50",
                "card.playback_mixer 50 is not an array of whole numbers",
            ),
        ] {
            assert_eq!(
                read(&card_with(&format!("playback_mixer = {value}"))).unwrap_err(),
                refusal,
                "{value}"
            );
        }
    }

    #[test]
    fn a_size_that_is_not_a_count_of_bytes_is_refused() {
        for key in ["budget_bytes", "file_bytes"] {
            for (bad, why) in [
                ("\"8M\"", "is not a whole number"),
                ("8388608.0", "is not a whole number"),
                ("-1", "is not a whole number that fits u64"),
            ] {
                assert_eq!(
                    read(&with(key, bad)).unwrap_err(),
                    format!("recording.{key} {bad} {why}"),
                    "{key} {bad}"
                );
            }
        }
    }

    #[test]
    fn a_file_size_or_budget_the_limits_refuse_is_refused_with_their_reason() {
        let err = read(&with("file_bytes", "524359")).unwrap_err();
        let limits = Limits::new(524_359, 41_943_040).unwrap_err();
        assert_eq!(
            err,
            format!("recording.file_bytes 524359 recording.budget_bytes 41943040: {limits}")
        );
        let err = read(&with("budget_bytes", "16777215")).unwrap_err();
        let limits = Limits::new(8_388_608, 16_777_215).unwrap_err();
        assert_eq!(
            err,
            format!("recording.file_bytes 8388608 recording.budget_bytes 16777215: {limits}")
        );
        assert!(read(&with("budget_bytes", "16777216")).is_ok());
    }

    #[test]
    fn a_pod_id_is_1_to_32_bytes() {
        let at_most = "p".repeat(POD_ID_MAX_BYTES);
        let ok = read(&with("pod_id", &format!("\"{at_most}\""))).unwrap();
        assert_eq!(ok.record.pod_id, at_most);
        for bad in [format!("\"{at_most}p\""), "\"\"".to_owned()] {
            let err = read(&with("pod_id", &bad)).unwrap_err();
            assert!(err.starts_with("recording.pod_id "), "{err}");
        }
    }

    #[test]
    fn a_build_commit_is_exactly_40_hex_digits() {
        for bad in [
            &COMMIT[..39],
            &format!("{COMMIT}0")[..],
            &COMMIT.replace('A', "g"),
        ] {
            let err = read(&with("build_commit", &format!("\"{bad}\""))).unwrap_err();
            assert_eq!(
                err,
                format!("recording.build_commit {bad:?} is not 40 hex digits"),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_spec_is_the_statement_s_stream() {
        let args = read(FULL).unwrap();
        let spec = args.spec();
        assert_eq!(spec.rate_hz(), 16_000);
        assert_eq!(spec.format(), SampleFormat::S16Le);
        assert_eq!(spec.roles(), &args.roles[..]);
    }

    #[test]
    fn each_key_but_the_optional_two_is_required() {
        for (section, key) in [
            ("card", "name"),
            ("card", "rate_hz"),
            ("card", "format"),
            ("card", "roles"),
            ("recording", "dir"),
            ("recording", "budget_bytes"),
            ("recording", "file_bytes"),
            ("recording", "pod_id"),
            ("recording", "build_commit"),
            ("recording", "stream_key"),
            ("recording", "clock_id"),
        ] {
            assert_eq!(
                read(&without(FULL, &format!("[{section}]"), key)).unwrap_err(),
                format!("{section}.{key} is required")
            );
        }
        let (card, recording) = FULL.split_at(FULL.find("[recording]").unwrap());
        assert_eq!(read(card).unwrap_err(), "[recording] is required");
        assert_eq!(read(recording).unwrap_err(), "[card] is required");
        assert_eq!(relay_of("").unwrap_err(), "[relay] is required");
        assert_eq!(
            relay_of("[relay]\nstall_frames = 1\n").unwrap_err(),
            "relay.queue_blocks is required"
        );
        assert_eq!(
            relay_of("[relay]\nqueue_blocks = 2\n").unwrap_err(),
            "relay.stall_frames is required"
        );
    }

    fn relay_of(text: &str) -> Result<RelayArgs, String> {
        read_relay(&mut Statement::parse(text)?)
    }

    #[test]
    fn both_relay_keys_are_read() {
        assert_eq!(
            relay_of("[relay]\nstall_frames = 160000\nqueue_blocks = 64\n"),
            Ok(RelayArgs {
                queue_blocks: 64,
                stall_frames: 160_000,
            })
        );
    }

    #[test]
    fn a_key_a_section_does_not_have_is_refused() {
        assert_eq!(
            read(&card_with("rate = 16000")).unwrap_err(),
            "card.rate is not a key this understands"
        );
        assert_eq!(
            read(&added(FULL, "[recording]", "budget = 1")).unwrap_err(),
            "recording.budget is not a key this understands"
        );
        assert_eq!(
            relay_of("[relay]\nqueue_blocks = 8\nstall_frames = 1\nblocks = 8\n").unwrap_err(),
            "relay.blocks is not a key this understands"
        );
    }

    #[test]
    fn a_queue_length_it_cannot_read_or_below_2_is_refused() {
        for (value, refusal) in [
            ("0", "relay.queue_blocks 0 is not at least 2"),
            ("1", "relay.queue_blocks 1 is not at least 2"),
            (
                "-1",
                "relay.queue_blocks -1 is not a whole number that fits usize",
            ),
            ("\"8\"", "relay.queue_blocks \"8\" is not a whole number"),
        ] {
            assert_eq!(queue(value).unwrap_err(), refusal, "{value}");
        }
        assert_eq!(queue("2"), Ok(2));
    }

    #[test]
    fn a_stall_bound_it_cannot_read_or_of_zero_is_refused() {
        for (value, refusal) in [
            ("0", "relay.stall_frames 0 is not above zero"),
            (
                "-1",
                "relay.stall_frames -1 is not a whole number that fits u64",
            ),
            ("\"8\"", "relay.stall_frames \"8\" is not a whole number"),
        ] {
            assert_eq!(stall(value).unwrap_err(), refusal, "{value}");
        }
        assert_eq!(stall("1"), Ok(1));
    }
}
