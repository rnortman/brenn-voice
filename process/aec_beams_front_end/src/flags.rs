//! The front end's command-line flags: their names in the order a usage
//! states them, their usage text, and their values read into [`FrontArgs`].
//!
//! Which words are flags and which are values, and whether the flags are
//! given all or none, is the caller's command line's: [`parse`] is handed one
//! value per flag in [`FLAGS`]' order.
//!
//! The twelve are two groups: the pipeline's ten, [`PIPELINE_FLAGS`], read
//! by [`parse_pipeline`] into [`PipelineArgs`], and the lines' two,
//! [`LINES_FLAGS`], read by [`parse_lines`] into [`LinesArgs`]. A process
//! that writes the front end's lines elsewhere takes the ten alone.

use std::ffi::OsString;

use aec_beams_pipeline::Config;
use brenn_acoustics::array::LineArray;
use brenn_stage::{ClockSpec, StreamKey};
use flag_words::{COUNT, IDENTITY, parse_decimal, parse_finite, texts};
use front_end_lines::Detail;

/// The pipeline's flags, in the order [`PIPELINE_USAGE_FLAGS`] states them
/// and [`parse_pipeline`] takes their values.
pub const PIPELINE_FLAGS: [&str; 10] = [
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
];

/// The front end's lines' flags, in the order [`LINES_USAGE_FLAGS`] states
/// them and [`parse_lines`] takes their values.
pub const LINES_FLAGS: [&str; 2] = ["--front-end-lines", "--front-end-lines-out"];

/// The front end's flags, the pipeline's then the lines', in the order
/// [`USAGE_FLAGS`] states them and [`parse`] takes their values.
pub const FLAGS: [&str; 12] = {
    let mut flags = [""; 12];
    let mut i = 0;
    while i < PIPELINE_FLAGS.len() {
        flags[i] = PIPELINE_FLAGS[i];
        i += 1;
    }
    flags[10] = LINES_FLAGS[0];
    flags[11] = LINES_FLAGS[1];
    flags
};

macro_rules! pipeline_usage_flags {
    () => {
        "--cancelled-stream-key <N> --beams-stream-key <N> \
         --canceller-partitions <N> --canceller-drift <F> \
         --array-mics <N> --array-spacing-frames <F> --beam-angles-deg <A[,A...]> \
         --retain-frames <N> \
         --reference-block-frames <N> --reference-floor <F>"
    };
}

macro_rules! lines_usage_flags {
    () => {
        "--front-end-lines <summary|messages> --front-end-lines-out <PATH>"
    };
}

/// The pipeline's ten flags with the shapes of their values, in
/// [`PIPELINE_FLAGS`]' order, as a usage text states them.
pub const PIPELINE_USAGE_FLAGS: &str = pipeline_usage_flags!();

/// The lines' two flags with the shapes of their values, in
/// [`LINES_FLAGS`]' order, as a usage text states them.
pub const LINES_USAGE_FLAGS: &str = lines_usage_flags!();

/// The flags with the shapes of their values, in [`FLAGS`]' order, as
/// a usage text states them.
pub const USAGE_FLAGS: &str = concat!(pipeline_usage_flags!(), " ", lines_usage_flags!());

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

/// How the front end is configured: the pipeline's ten flags and the lines'
/// two, as the command line could read them. The stages refuse what they
/// cannot run when the front end is built.
#[derive(Debug, Clone, PartialEq)]
pub struct FrontArgs {
    pub pipeline: PipelineArgs,
    pub lines: LinesArgs,
}

/// How the front end's pipeline is configured: what its ten flags could
/// read. The stages refuse what they cannot run when the pipeline is built.
///
/// **Clocks.** Each field states its own: the two keys are configuration,
/// stable across starts; the frame counts are of the captured stream's
/// clock at its nominal rate; the rest are on no clock.
#[derive(Debug, Clone, PartialEq)]
pub struct PipelineArgs {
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
}

impl PipelineArgs {
    /// The beam angles in radians, in the order given.
    pub fn beam_angles_rad(&self) -> Vec<f32> {
        radians(&self.beam_angles_deg)
    }
}

/// Where and how much of the front end's per-frame lines are written: what
/// its two lines' flags could read. On no clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinesArgs {
    pub lines: Detail,
    /// Not empty; UTF-8, so `front_end_started` names it.
    pub lines_out: String,
}

fn radians(degrees: &[f32]) -> Vec<f32> {
    degrees.iter().map(|a| a.to_radians()).collect()
}

/// The front end pipeline's configuration from `args`, over the captured
/// stream of key `captured` on `clock`, with `beam_angles`, the caller's
/// [`PipelineArgs::beam_angles_rad`], borrowed. `clock` and `captured` are
/// the captured stream's, configuration or a record's statement, never
/// minted here; the cancelled microphones and the beams are put on the same
/// clock. `Err` is a usage error's text: an array [`LineArray`] refuses,
/// naming its two flags. Everything else the pipeline refuses when it is
/// built.
pub fn pipeline_config<'a>(
    args: &PipelineArgs,
    captured: StreamKey,
    clock: ClockSpec,
    beam_angles: &'a [f32],
) -> Result<Config<'a>, String> {
    let array = LineArray::new(args.array_mics, args.array_spacing_frames).map_err(|e| {
        format!(
            "--array-mics {} --array-spacing-frames {}: {e}",
            args.array_mics, args.array_spacing_frames
        )
    })?;
    Ok(Config {
        captured,
        cancelled: StreamKey(args.cancelled_stream_key),
        beams: StreamKey(args.beams_stream_key),
        clock,
        canceller_partitions: args.canceller_partitions,
        canceller_drift: args.canceller_drift,
        array,
        beam_angles,
        retain_frames: args.retain_frames,
        reference_block: args.reference_block_frames,
        reference_floor: args.reference_floor,
    })
}

/// The flags' values, in [`FLAGS`]' order, read: [`parse_pipeline`]'s ten,
/// then [`parse_lines`]' two. `Err` says which value was not understood and
/// why.
pub fn parse(values: [OsString; FLAGS.len()]) -> Result<FrontArgs, String> {
    let mut values = values.into_iter();
    let pipeline = std::array::from_fn(|_| values.next().expect("ten pipeline values"));
    let lines = std::array::from_fn(|_| values.next().expect("two lines values"));
    Ok(FrontArgs {
        pipeline: parse_pipeline(pipeline)?,
        lines: parse_lines(lines)?,
    })
}

/// The pipeline's ten values, in [`PIPELINE_FLAGS`]' order, read. `Err` says
/// which value was not understood and why.
pub fn parse_pipeline(values: [OsString; PIPELINE_FLAGS.len()]) -> Result<PipelineArgs, String> {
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
    ] = texts(PIPELINE_FLAGS, values)?;
    Ok(PipelineArgs {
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
    })
}

/// The lines' two values, in [`LINES_FLAGS`]' order, read. `Err` says which
/// value was not understood and why.
pub fn parse_lines(values: [OsString; LINES_FLAGS.len()]) -> Result<LinesArgs, String> {
    let [lines, lines_out] = texts(LINES_FLAGS, values)?;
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
    Ok(LinesArgs { lines, lines_out })
}

/// Whether `url`'s authority, what follows its `scheme://` (or the whole of a
/// URL without one) up to the first `/`, `?` or `#`, holds user information:
/// an `@`.
pub fn holds_user_information(url: &str) -> bool {
    url.split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .contains('@')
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
            }
        );
        let edges = parse(front_with("--reference-block-frames", "1")).unwrap();
        assert_eq!(edges.pipeline.reference_block_frames, 1);
        let zero = parse(front_with("--reference-floor", "0")).unwrap();
        assert_eq!(zero.pipeline.reference_floor, 0.0);
        let rad = front.pipeline.beam_angles_rad();
        assert_eq!(rad.len(), 3);
        assert!((rad[0] - std::f32::consts::FRAC_PI_6).abs() < 1e-6);
        assert!((rad[2] - 5.0 * std::f32::consts::FRAC_PI_6).abs() < 1e-6);
        let summary = parse(front_with("--front-end-lines", "summary")).unwrap();
        assert_eq!(summary.lines.lines, Detail::Summary);
    }

    #[test]
    fn the_ten_and_the_two_read_apart_are_what_the_twelve_read_together() {
        assert_eq!(FLAGS[..10], PIPELINE_FLAGS);
        assert_eq!(FLAGS[10..], LINES_FLAGS);
        assert_eq!(
            USAGE_FLAGS,
            format!("{PIPELINE_USAGE_FLAGS} {LINES_USAGE_FLAGS}")
        );
        let [pipeline @ .., lines, lines_out] = values(FRONT);
        let pipeline = parse_pipeline(pipeline).unwrap();
        let lines = parse_lines([lines, lines_out]).unwrap();
        let together = parse(values(FRONT)).unwrap();
        assert_eq!(together, FrontArgs { pipeline, lines });
        assert_eq!(
            parse_lines(["all".into(), "x".into()]).unwrap_err(),
            "--front-end-lines \"all\" is not summary or messages"
        );
    }

    #[test]
    fn the_configuration_is_the_ten_over_the_captured_stream() {
        let args = parse(values(FRONT)).unwrap().pipeline;
        let clock = ClockSpec {
            id: brenn_stage::ClockId(3),
            nominal_hz: std::num::NonZeroU32::new(16_000).unwrap(),
        };
        let angles = args.beam_angles_rad();
        let config = pipeline_config(&args, StreamKey(7), clock, &angles).unwrap();
        assert_eq!(config.captured, StreamKey(7));
        assert_eq!(config.cancelled, StreamKey(8));
        assert_eq!(config.beams, StreamKey(9));
        assert_eq!(config.clock, clock);
        assert_eq!(config.canceller_partitions, 16);
        assert_eq!(config.canceller_drift, 0.99999);
        assert_eq!(config.array.mics(), 4);
        assert_eq!(config.beam_angles, &angles[..]);
        assert_eq!(config.retain_frames, 16_000);
        assert_eq!(config.reference_block, 256);
        assert_eq!(config.reference_floor, 1e-6);
        let one_mic = PipelineArgs {
            array_mics: 1,
            ..args.clone()
        };
        assert!(
            pipeline_config(&one_mic, StreamKey(7), clock, &angles)
                .unwrap_err()
                .starts_with("--array-mics 1 --array-spacing-frames 1.54: ")
        );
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
        assert_eq!(edges.pipeline.beam_angles_deg, vec![0.0, 180.0]);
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
}
