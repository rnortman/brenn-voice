//! The command line: four flags, every one required, each at most once, in any
//! order. No subcommand and no mode flag: the process has one job.

use std::ffi::OsString;

use audio_input::{ChannelRole, SampleFormat, SpecError, StreamSpec};

pub const USAGE: &str = "usage: flex_capture --card <NAME> --rate <HZ> \
    --format <s16_le|s32_le> --roles <r0,r1,...>";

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
    let args = Args {
        card,
        rate_hz,
        format,
        roles,
    };
    StreamSpec::new(args.rate_hz, args.format, &args.roles).map_err(|e| match e {
        SpecError::RoleTwice(_) => format!("--roles {roles_text:?}: {e}"),
        SpecError::ZeroRate | SpecError::NoRoles => {
            format!("--rate {rate_hz} --roles {roles_text:?}: {e}")
        }
    })?;
    Ok(args)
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

    #[test]
    fn an_empty_command_line_is_refused() {
        assert_eq!(parse(&[]).unwrap_err(), "--card is required");
    }

    #[test]
    fn the_spec_is_the_command_line_s_stream() {
        let args = parse(&words(FULL)).unwrap();
        let spec = args.spec();
        assert_eq!(spec.rate_hz(), 16_000);
        assert_eq!(spec.format(), SampleFormat::S16Le);
        assert_eq!(spec.roles(), &args.roles[..]);
    }
}
