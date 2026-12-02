//! The front end's command-line flags: their names in the order a usage
//! states them, their usage text, and their values read into [`FrontArgs`].
//!
//! Which words are flags and which are values, and whether the flags are
//! given all or none, is the caller's command line's: [`parse`] is handed one
//! value per flag in [`FLAGS`]' order.

use std::ffi::OsString;
use std::str::FromStr;

use front_end_lines::Detail;

/// The front end's flags, in the order [`USAGE_FLAGS`] states them and
/// [`parse`] takes their values.
pub const FLAGS: [&str; 12] = [
    "--cancelled-stream-key",
    "--beams-stream-key",
    "--canceller-partitions",
    "--canceller-drift",
    "--array-mics",
    "--array-spacing-frames",
    "--beam-angles-deg",
    "--retain-frames",
    "--reference-block-frames",
    "--reference-floor",
    "--front-end-lines",
    "--front-end-lines-out",
];

/// The flags with the shapes of their values, in [`FLAGS`]' order, as
/// a usage text states them.
pub const USAGE_FLAGS: &str = "--cancelled-stream-key <N> --beams-stream-key <N> \
    --canceller-partitions <N> --canceller-drift <F> \
    --array-mics <N> --array-spacing-frames <F> --beam-angles-deg <A[,A...]> \
    --retain-frames <N> \
    --reference-block-frames <N> --reference-floor <F> \
    --front-end-lines <summary|messages> --front-end-lines-out <PATH>";

/// What a usage text says of the front end's flags for any process that
/// takes them.
pub const USAGE_NOTES: &str = "--reference-block-frames is the block, in \
    frames, over which the playback reference's level is said, and \
    --reference-floor the mean square, at the samples' scale of [-1, 1), \
    above which a block of it is active. --front-end-lines messages \
    adds a line per microphone per block of the canceller's and one per \
    block of the reference's, about 312 lines a second at 16 kHz with four \
    microphones and a reference block of 256 frames. --front-end-lines-out \
    must not be the process's stdout.";

/// How the front end is configured. The stages refuse what they cannot run
/// when the front end is built; this holds what the command line could read.
#[derive(Debug, Clone, PartialEq)]
pub struct FrontArgs {
    /// The cancelled microphones' stream key. Configuration, stable across
    /// starts, as the captured stream's key.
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
    /// The block over which the reference's level is said, in frames of the
    /// capture's clock; the stage refuses zero.
    pub reference_block_frames: usize,
    /// The mean square above which a block of the reference is active, at
    /// the reference samples' scale; finite, and the stage refuses a
    /// negative one. On no clock.
    pub reference_floor: f32,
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

/// The flags' values, in [`FLAGS`]' order, read. `Err` says which value
/// was not understood and why.
pub fn parse(values: [OsString; FLAGS.len()]) -> Result<FrontArgs, String> {
    let mut texts = Vec::with_capacity(FLAGS.len());
    for (value, flag) in values.into_iter().zip(FLAGS) {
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
        reference_block,
        reference_floor,
        lines,
        lines_out,
    ] = <[String; FLAGS.len()]>::try_from(texts).expect("one text per front-end flag");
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
    Ok(FrontArgs {
        cancelled_stream_key: parse_decimal(&cancelled, "--cancelled-stream-key", IDENTITY)?,
        beams_stream_key: parse_decimal(&beams, "--beams-stream-key", IDENTITY)?,
        canceller_partitions: parse_decimal(&partitions, "--canceller-partitions", COUNT)?,
        canceller_drift: parse_finite(&drift, "--canceller-drift")?,
        array_mics: parse_decimal(&mics, "--array-mics", COUNT)?,
        array_spacing_frames: parse_finite(&spacing, "--array-spacing-frames")?,
        beam_angles_deg: parse_angles(&angles)?,
        retain_frames: parse_decimal(&retain, "--retain-frames", COUNT)?,
        reference_block_frames: parse_decimal(&reference_block, "--reference-block-frames", COUNT)?,
        reference_floor: parse_finite(&reference_floor, "--reference-floor")?,
        lines,
        lines_out,
    })
}

/// What a count's refusal by [`parse_decimal`] says it is not a decimal of.
pub const COUNT: &str = "count";

/// What an identity's refusal by [`parse_decimal`] says it is not a decimal
/// of.
pub const IDENTITY: &str = "u32";

/// Decimal digits only, no sign and no suffix, that fit a `T`; refused as
/// not a decimal `what`, naming `flag`.
pub fn parse_decimal<T: FromStr>(value: &str, flag: &str, what: &str) -> Result<T, String> {
    let refused = || format!("{flag} {value:?} is not a decimal {what}");
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refused());
    }
    value.parse().map_err(|_| refused())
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The bench's values, in [`FLAGS`]' order.
    const FRONT: [&str; 12] = [
        "8",
        "9",
        "16",
        "0.99999",
        "4",
        "1.54",
        "30,90,150",
        "16000",
        "256",
        "1e-6",
        "messages",
        "/scratch/front.jsonl",
    ];

    fn values(front: [&str; 12]) -> [OsString; 12] {
        front.map(OsString::from)
    }

    /// [`FRONT`] with `flag`'s value replaced by `value`.
    fn front_with(flag: &str, value: &str) -> [OsString; 12] {
        let mut v = values(FRONT);
        let at = FLAGS.iter().position(|f| *f == flag).unwrap();
        v[at] = OsString::from(value);
        v
    }

    #[test]
    fn the_front_end_flags_are_read() {
        let front = parse(values(FRONT)).unwrap();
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
                reference_block_frames: 256,
                reference_floor: 1e-6,
                lines: Detail::Messages,
                lines_out: "/scratch/front.jsonl".to_owned(),
            }
        );
        let edges = parse(front_with("--reference-block-frames", "1")).unwrap();
        assert_eq!(edges.reference_block_frames, 1);
        let zero = parse(front_with("--reference-floor", "0")).unwrap();
        assert_eq!(zero.reference_floor, 0.0);
        let rad = front.beam_angles_rad();
        assert_eq!(rad.len(), 3);
        assert!((rad[0] - std::f32::consts::FRAC_PI_6).abs() < 1e-6);
        assert!((rad[2] - 5.0 * std::f32::consts::FRAC_PI_6).abs() < 1e-6);
        let summary = parse(front_with("--front-end-lines", "summary")).unwrap();
        assert_eq!(summary.lines, Detail::Summary);
    }

    #[test]
    fn the_usage_states_the_flags_in_their_order() {
        let mut from = 0;
        for flag in FLAGS {
            let at = USAGE_FLAGS[from..]
                .find(&format!("{flag} <"))
                .unwrap_or_else(|| panic!("{flag} after byte {from} of {USAGE_FLAGS:?}"));
            from += at + flag.len();
        }
        assert_eq!(USAGE_FLAGS.matches("--").count(), FLAGS.len());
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
            (
                "--reference-block-frames",
                "256.0",
                "\"256.0\" is not a decimal count",
            ),
            (
                "--reference-block-frames",
                "",
                "\"\" is not a decimal count",
            ),
            ("--reference-floor", "NaN", "\"NaN\" is not a finite number"),
            ("--reference-floor", "", "\"\" is not a finite number"),
            (
                "--front-end-lines",
                "all",
                "\"all\" is not summary or messages",
            ),
        ] {
            assert_eq!(
                parse(front_with(flag, value)).unwrap_err(),
                format!("{flag} {why}"),
                "{flag} {value}"
            );
        }
        assert_eq!(
            parse(front_with("--front-end-lines-out", "")).unwrap_err(),
            "--front-end-lines-out is empty"
        );
    }

    #[test]
    fn a_beam_angle_is_degrees_within_0_to_180() {
        let edges = parse(front_with("--beam-angles-deg", "0,180")).unwrap();
        assert_eq!(edges.beam_angles_deg, vec![0.0, 180.0]);
        for (list, why) in [
            ("181", "181 is not within [0, 180]"),
            ("30,-1", "-1 is not within [0, 180]"),
            ("30,,90", "\"\" is not a number of degrees"),
            ("thirty", "\"thirty\" is not a number of degrees"),
            ("30,inf", "\"inf\" is not a number of degrees"),
        ] {
            assert_eq!(
                parse(front_with("--beam-angles-deg", list)).unwrap_err(),
                format!("--beam-angles-deg {list:?}: {why}"),
                "{list}"
            );
        }
        assert_eq!(
            parse(front_with("--beam-angles-deg", "")).unwrap_err(),
            "--beam-angles-deg is empty"
        );
    }

    #[test]
    fn a_front_end_lines_path_that_is_not_utf8_is_refused() {
        use std::os::unix::ffi::OsStringExt;
        let mut v = values(FRONT);
        v[11] = OsString::from_vec(b"/scratch/\xff".to_vec());
        assert_eq!(
            parse(v).unwrap_err(),
            "--front-end-lines-out \"/scratch/\\xFF\" is not UTF-8"
        );
    }

    #[test]
    fn a_decimal_is_digits_only_and_fits() {
        assert_eq!(
            parse_decimal::<u32>("4294967295", "--n", IDENTITY),
            Ok(u32::MAX)
        );
        for bad in ["", "+7", "-1", "0x7", "7a", "4294967296"] {
            assert_eq!(
                parse_decimal::<u32>(bad, "--n", IDENTITY).unwrap_err(),
                format!("--n {bad:?} is not a decimal u32")
            );
        }
    }
}
