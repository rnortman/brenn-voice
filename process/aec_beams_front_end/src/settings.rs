//! The front end's sections: `[front_end]`, the pipeline's ten keys, read by
//! [`read_pipeline`] into [`PipelineArgs`], and `[front_end_lines]`, the
//! lines' two, read by [`read_lines`] into [`LinesArgs`]; [`read`] takes both
//! into [`FrontArgs`]. A process that writes the front end's lines elsewhere
//! reads `[front_end]` alone.
//!
//! Every key is required; a key the section does not have is refused by the
//! statement, naming its path.
//!
//! **Clocks.** `front_end.cancelled_stream_key` and
//! `front_end.beams_stream_key` are configuration, stable across starts;
//! `front_end.array_spacing_frames`, `front_end.retain_frames` and
//! `front_end.reference_block_frames` are in frames of the captured stream's
//! clock at its nominal rate; the rest are on no clock.

use ::settings::{Section, Statement, quoted};
use aec_beams_pipeline::Config;
use brenn_acoustics::array::LineArray;
use brenn_stage::{ClockSpec, StreamKey};
use front_end_lines::Detail;

/// How the front end is configured: `[front_end]` and `[front_end_lines]`,
/// as a statement could state them. The stages refuse what they cannot run
/// when the front end is built.
#[derive(Debug, Clone, PartialEq)]
pub struct FrontArgs {
    pub pipeline: PipelineArgs,
    pub lines: LinesArgs,
}

/// How the front end's pipeline is configured: what `[front_end]`'s ten keys
/// could state. The stages refuse what they cannot run when the pipeline is
/// built.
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
        self.beam_angles_deg
            .iter()
            .map(|a| a.to_radians())
            .collect()
    }
}

/// Where and how much of the front end's per-frame lines are written: what
/// `[front_end_lines]`' two keys could state. On no clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinesArgs {
    pub lines: Detail,
    /// Not empty; UTF-8, so `front_end_started` names it.
    pub lines_out: String,
}

/// The front end pipeline's configuration from `args`, over the captured
/// stream of key `captured` on `clock`, with `beam_angles`, the caller's
/// [`PipelineArgs::beam_angles_rad`], borrowed. `clock` and `captured` are
/// the captured stream's, configuration or a record's statement, never
/// minted here; the cancelled microphones and the beams are put on the same
/// clock. `Err` is a usage error's text: an array [`LineArray`] refuses,
/// naming its two keys. Everything else the pipeline refuses when it is
/// built.
pub fn pipeline_config<'a>(
    args: &PipelineArgs,
    captured: StreamKey,
    clock: ClockSpec,
    beam_angles: &'a [f32],
) -> Result<Config<'a>, String> {
    let array = LineArray::new(args.array_mics, args.array_spacing_frames).map_err(|e| {
        format!(
            "front_end.array_mics {} front_end.array_spacing_frames {}: {e}",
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

/// `[front_end]` and `[front_end_lines]`, read. `Err` names the key at fault,
/// `[front_end]`'s before `[front_end_lines]`'.
pub fn read(statement: &mut Statement) -> Result<FrontArgs, String> {
    Ok(FrontArgs {
        pipeline: read_pipeline(statement)?,
        lines: read_lines(statement)?,
    })
}

/// `[front_end]`, read. `Err` names the key at fault, in the order
/// `cancelled_stream_key`, `beams_stream_key`, `canceller_partitions`,
/// `canceller_drift`, `array_mics`, `array_spacing_frames`,
/// `beam_angles_deg`, `retain_frames`, `reference_block_frames`,
/// `reference_floor`. The stages refuse what they cannot run when the
/// pipeline is built.
pub fn read_pipeline(statement: &mut Statement) -> Result<PipelineArgs, String> {
    statement.section("front_end", |front_end| {
        Ok(PipelineArgs {
            cancelled_stream_key: front_end.count("cancelled_stream_key")?,
            beams_stream_key: front_end.count("beams_stream_key")?,
            canceller_partitions: front_end.count("canceller_partitions")?,
            canceller_drift: front_end.finite("canceller_drift")?,
            array_mics: front_end.count("array_mics")?,
            array_spacing_frames: front_end.finite("array_spacing_frames")?,
            beam_angles_deg: read_angles(front_end)?,
            retain_frames: front_end.count("retain_frames")?,
            reference_block_frames: front_end.count("reference_block_frames")?,
            reference_floor: front_end.finite("reference_floor")?,
        })
    })
}

/// `[front_end_lines]`, read: `detail`, `"summary"` or `"messages"`, then
/// `out`, not empty. `Err` names the key at fault.
pub fn read_lines(statement: &mut Statement) -> Result<LinesArgs, String> {
    statement.section("front_end_lines", |lines| {
        let detail = lines.text("detail")?;
        let detail = match detail.as_str() {
            "summary" => Detail::Summary,
            "messages" => Detail::Messages,
            _ => {
                return Err(format!(
                    "{} {} is not summary or messages",
                    lines.name("detail"),
                    quoted(&detail)
                ));
            }
        };
        let out = lines.text("out")?;
        if out.is_empty() {
            return Err(format!("{} is empty", lines.name("out")));
        }
        Ok(LinesArgs {
            lines: detail,
            lines_out: out,
        })
    })
}

/// Degrees, at least one, each in `[0, 180]`.
fn read_angles(front_end: &mut Section) -> Result<Vec<f32>, String> {
    let path = front_end.name("beam_angles_deg");
    let angles = front_end.finites("beam_angles_deg")?;
    if angles.is_empty() {
        return Err(format!("{path} is empty"));
    }
    angles
        .into_iter()
        .enumerate()
        .map(|(i, angle)| {
            if !(0.0..=180.0).contains(&angle) {
                return Err(format!("{path}[{i}] {angle} is not within [0, 180]"));
            }
            Ok(angle as f32)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use statement_text::{added, restated, without};

    use super::*;

    /// The bench's front end, one key to a line.
    const FRONT: &str = r#"
[front_end]
cancelled_stream_key = 8
beams_stream_key = 9
canceller_partitions = 16
canceller_drift = 0.99999
array_mics = 4
array_spacing_frames = 1.54
beam_angles_deg = [30, 90, 150]
retain_frames = 16000
reference_block_frames = 256
reference_floor = 1e-6

[front_end_lines]
detail = "messages"
out = "/scratch/front.jsonl"
"#;

    /// The front end read out of `text` as a process reads it, every section
    /// taken.
    fn front(text: &str) -> Result<FrontArgs, String> {
        let mut statement = Statement::parse(text)?;
        let front = read(&mut statement)?;
        statement.finish()?;
        Ok(front)
    }

    /// [`FRONT`] with `key`, in whichever of the two sections has it, stating
    /// `value`.
    fn with(key: &str, value: &str) -> Result<FrontArgs, String> {
        let header = if ["detail", "out"].contains(&key) {
            "[front_end_lines]"
        } else {
            "[front_end]"
        };
        front(&restated(FRONT, header, key, value))
    }

    #[test]
    fn the_front_end_sections_are_read() {
        let read = front(FRONT).unwrap();
        assert_eq!(
            read,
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
        let edges = with("reference_block_frames", "1").unwrap();
        assert_eq!(edges.pipeline.reference_block_frames, 1);
        let zero = with("reference_floor", "0").unwrap();
        assert_eq!(zero.pipeline.reference_floor, 0.0);
        let rad = read.pipeline.beam_angles_rad();
        assert_eq!(rad.len(), 3);
        assert!((rad[0] - std::f32::consts::FRAC_PI_6).abs() < 1e-6);
        assert!((rad[2] - 5.0 * std::f32::consts::FRAC_PI_6).abs() < 1e-6);
        let summary = with("detail", "\"summary\"").unwrap();
        assert_eq!(summary.lines.lines, Detail::Summary);
    }

    #[test]
    fn the_configuration_is_the_ten_over_the_captured_stream() {
        let args = front(FRONT).unwrap().pipeline;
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
                .starts_with("front_end.array_mics 1 front_end.array_spacing_frames 1.54: ")
        );
    }

    #[test]
    fn the_two_sections_read_apart_are_what_they_read_together() {
        let mut statement = Statement::parse(FRONT).unwrap();
        let lines = read_lines(&mut statement).unwrap();
        let pipeline = read_pipeline(&mut statement).unwrap();
        statement.finish().unwrap();
        assert_eq!(front(FRONT), Ok(FrontArgs { pipeline, lines }));
        let (pipeline, lines) = FRONT.split_at(FRONT.find("[front_end_lines]").unwrap());
        let mut alone = Statement::parse(pipeline).unwrap();
        read_pipeline(&mut alone).unwrap();
        alone.finish().unwrap();
        let mut statement =
            Statement::parse(&restated(lines, "[front_end_lines]", "detail", "\"all\"")).unwrap();
        assert_eq!(
            read_lines(&mut statement).unwrap_err(),
            "front_end_lines.detail \"all\" is not summary or messages"
        );
        assert_eq!(
            front(pipeline).unwrap_err(),
            "[front_end_lines] is required"
        );
        assert_eq!(front(lines).unwrap_err(), "[front_end] is required");
    }

    #[test]
    fn a_front_end_value_it_cannot_read_is_refused() {
        for (key, value, why) in [
            (
                "cancelled_stream_key",
                "-1",
                "is not a whole number that fits u32",
            ),
            (
                "beams_stream_key",
                "4294967296",
                "is not a whole number that fits u32",
            ),
            ("canceller_partitions", "16.0", "is not a whole number"),
            ("canceller_drift", "nan", "is not a finite number"),
            ("canceller_drift", "inf", "is not a finite number"),
            ("canceller_drift", "\"0.99\"", "is not a finite number"),
            ("array_mics", "\"four\"", "is not a whole number"),
            ("array_spacing_frames", "\"1.5x\"", "is not a finite number"),
            ("retain_frames", "\"16k\"", "is not a whole number"),
            ("reference_block_frames", "256.0", "is not a whole number"),
            (
                "reference_block_frames",
                "-1",
                "is not a whole number that fits usize",
            ),
            ("reference_floor", "nan", "is not a finite number"),
            ("reference_floor", "1e300", "is not a finite number"),
            ("detail", "\"all\"", "is not summary or messages"),
            ("out", "7", "is not a string"),
        ] {
            let section = if ["detail", "out"].contains(&key) {
                "front_end_lines"
            } else {
                "front_end"
            };
            assert_eq!(
                with(key, value).unwrap_err(),
                format!("{section}.{key} {value} {why}"),
                "{key} {value}"
            );
        }
        assert_eq!(
            with("out", "\"\"").unwrap_err(),
            "front_end_lines.out is empty"
        );
    }

    #[test]
    fn a_beam_angle_is_degrees_within_0_to_180() {
        let edges = with("beam_angles_deg", "[0, 180.0]").unwrap();
        assert_eq!(edges.pipeline.beam_angles_deg, vec![0.0, 180.0]);
        for (list, refusal) in [
            ("[181]", "[0] 181 is not within [0, 180]"),
            ("[30, -1]", "[1] -1 is not within [0, 180]"),
            ("[30, 180.5]", "[1] 180.5 is not within [0, 180]"),
            ("[30, \"90\"]", "[1] \"90\" is not a finite number"),
            ("[30, inf]", "[1] inf is not a finite number"),
            ("\"30,90\"", " \"30,90\" is not an array of finite numbers"),
            ("[]", " is empty"),
        ] {
            assert_eq!(
                with("beam_angles_deg", list).unwrap_err(),
                format!("front_end.beam_angles_deg{refusal}"),
                "{list}"
            );
        }
    }

    #[test]
    fn each_key_is_required() {
        for (section, key) in [
            ("front_end", "cancelled_stream_key"),
            ("front_end", "beams_stream_key"),
            ("front_end", "canceller_partitions"),
            ("front_end", "canceller_drift"),
            ("front_end", "array_mics"),
            ("front_end", "array_spacing_frames"),
            ("front_end", "beam_angles_deg"),
            ("front_end", "retain_frames"),
            ("front_end", "reference_block_frames"),
            ("front_end", "reference_floor"),
            ("front_end_lines", "detail"),
            ("front_end_lines", "out"),
        ] {
            assert_eq!(
                front(&without(FRONT, &format!("[{section}]"), key)).unwrap_err(),
                format!("{section}.{key} is required")
            );
        }
    }

    #[test]
    fn a_key_a_section_does_not_have_is_refused() {
        assert_eq!(
            front(&added(FRONT, "[front_end]", "retane_frames = 1")).unwrap_err(),
            "front_end.retane_frames is not a key this understands"
        );
        assert_eq!(
            front(&FRONT.replace("retain_frames", "retane_frames")).unwrap_err(),
            "front_end.retain_frames is required"
        );
        assert_eq!(
            front(&added(FRONT, "[front_end_lines]", "lines = 1")).unwrap_err(),
            "front_end_lines.lines is not a key this understands"
        );
    }
}
