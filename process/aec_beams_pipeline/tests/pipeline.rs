//! The pipeline on generated blocks: cancellation from its own observations,
//! the same output for any cut and any retention, discontinuities, the
//! beams' direction, roles in any order, determinism, and its refusals.

mod signals;

use aec_beams_pipeline::{Cause, Config, Part, Pipeline, PipelineError, Ring, Rings, Said, Tap};
use audio_input::{ChannelRole, DropCause, Gap, InputBlock, LossCause, SampleFormat, StreamSpec};
use brenn_acoustics::activity::ActivityError;
use brenn_acoustics::beam::BeamError;
use brenn_acoustics::kalman_echo::{KalmanConfig, KalmanError};
use brenn_stage::saved::{Put, Refused, Take};
use brenn_stage::{ClockError, EpochId, FrameSource, MessageSink, Span, StreamKey, chunks};
use signals::*;

const EPOCH: EpochId = EpochId(0x5eed_0000_0000_0001);
const SECOND: usize = RATE as usize;

/// One input to the pipeline: a block of the scene's frames `from .. from +
/// len` at stream index `first`, a capture's gap, or a block dropped for a
/// cause.
#[derive(Clone, Copy, Debug)]
enum Step {
    Block { first: u64, from: usize, len: usize },
    Gap(Gap),
    Dropped(Span, DropCause),
}

/// Blocks of `len` frames over the scene's frames `from .. to`, at their own
/// indices; the last block is shorter if `len` does not divide the range.
fn blocks(from: usize, to: usize, len: usize) -> Vec<Step> {
    (from..to)
        .step_by(len)
        .map(|at| Step::Block {
            first: at as u64,
            from: at,
            len: len.min(to - at),
        })
        .collect()
}

/// What a run said, and every frame its rings held at any point, by index:
/// the captured microphones, the captured reference, the cancelled
/// microphones and the beams, NaN where a ring never held the frame.
struct Run {
    said: Vec<Said>,
    rings: [Vec<Vec<f32>>; 4],
    seen: [u64; 4],
}

fn rings(pipeline: &Pipeline) -> [&Ring; 4] {
    [
        pipeline.captured_mics(),
        pipeline.captured_reference(),
        pipeline.cancelled(),
        pipeline.beams(),
    ]
}

impl Run {
    fn new(pipeline: &Pipeline, frames: usize) -> Run {
        let rings = rings(pipeline).map(|r| vec![vec![f32::NAN; frames]; r.channels()]);
        Run {
            said: Vec::new(),
            rings,
            seen: [0; 4],
        }
    }

    /// Copies what each ring holds that this run has not seen yet.
    fn collect(&mut self, pipeline: &Pipeline) {
        for (i, ring) in rings(pipeline).into_iter().enumerate() {
            let held = ring.held();
            let from = self.seen[i].max(held.start());
            if from >= held.end() {
                continue;
            }
            let span = Span::new(from, held.end()).unwrap();
            for (c, out) in self.rings[i].iter_mut().enumerate() {
                let mut at = from as usize;
                for piece in chunks(ring, c, span) {
                    out[at..at + piece.len()].copy_from_slice(piece);
                    at += piece.len();
                }
            }
            self.seen[i] = held.end();
        }
    }

    /// The ring contents as bits, so that NaN compares equal to NaN.
    fn bits(&self) -> Vec<Vec<Vec<u32>>> {
        self.rings
            .iter()
            .map(|r| {
                r.iter()
                    .map(|c| c.iter().map(|v| v.to_bits()).collect())
                    .collect()
            })
            .collect()
    }
}

/// Feeds `steps` over `bytes`, interleaved in the order of `roles`, calling
/// `after` after each step.
fn feed(
    pipeline: &mut Pipeline,
    bytes: &[u8],
    roles: &[ChannelRole],
    steps: &[Step],
    said: &mut Vec<Said>,
    mut after: impl FnMut(&Pipeline, usize),
) {
    let spec = spec(roles);
    let fb = spec.frame_bytes();
    for (i, step) in steps.iter().enumerate() {
        match *step {
            Step::Block { first, from, len } => {
                let block =
                    InputBlock::new(spec, first, &bytes[from * fb..(from + len) * fb]).unwrap();
                pipeline.block(&block, &mut |s| said.push(s)).unwrap();
            }
            Step::Gap(gap) => pipeline.gap(&gap, &mut |s| said.push(s)).unwrap(),
            Step::Dropped(span, cause) => pipeline
                .dropped(span, cause, &mut |s| said.push(s))
                .unwrap(),
        }
        after(pipeline, i);
    }
}

/// A run of `steps` over `scene` through a fresh pipeline of `retain` frames,
/// its roles in the order `roles`, collecting every ring after each step.
fn run(scene: &Scene, roles: &[ChannelRole], retain: usize, steps: &[Step]) -> Run {
    let bytes = interleave(scene, roles);
    let mut pipeline = pipeline(retain, roles);
    pipeline.epoch_began(EPOCH, &mut |_| {}).unwrap();
    let mut run = Run::new(&pipeline, scene.channels[0].len());
    let mut said = Vec::new();
    feed(&mut pipeline, &bytes, roles, steps, &mut said, |p, _| {
        run.collect(p)
    });
    run.said = said;
    run
}

/// What a run said, split into the reference's blocks and everything else,
/// each in the order said: the pipeline states no order between the two, and
/// how a block is cut into pieces interleaves them differently.
fn by_kind(said: &[Said]) -> (Vec<Said>, Vec<Said>) {
    said.iter()
        .copied()
        .partition(|s| matches!(s, Said::Reference(_)))
}

/// The reference's blocks a run said, as their epochs, spans and verdicts.
fn references(said: &[Said]) -> Vec<(EpochId, Span, bool)> {
    said.iter()
        .filter_map(|s| match s {
            Said::Reference(r) => Some((r.address.epoch, r.address.span, r.body.active)),
            _ => None,
        })
        .collect()
}

/// The cancellation depth of microphone `mic`, in dB, over the observations
/// whose block ends within `[from, to)`: mean square in over mean square
/// out.
fn depth(said: &[Said], mic: usize, from: u64, to: u64) -> f64 {
    let (mut input, mut output, mut blocks) = (0.0f64, 0.0f64, 0);
    for s in said {
        if let Said::Observation(o) = s {
            let end = o.address.span.end();
            if o.body.mic == mic && (from..to).contains(&end) {
                input += f64::from(o.body.mic_power);
                output += f64::from(o.body.output_power);
                blocks += 1;
            }
        }
    }
    assert!(
        blocks > 0,
        "no block of mic {mic} ends within [{from}, {to})"
    );
    10.0 * (input / output).log10()
}

/// 12 s of 320-frame blocks; from the pipeline's own observations,
/// every microphone's depth over the blocks ending in `[10 s, 12 s)` is at
/// least 15 dB. Every observation's address is the captured key, the epoch
/// stated and a 256-frame span; so is every block of the reference's, each
/// active over the scene's playing reference.
#[test]
fn a_the_canceller_converges_through_the_pipeline() {
    let frames = A_FRAMES;
    let (_, run) = scene_a();
    for mic in 0..MICS {
        let late = depth(&run.said, mic, 10 * SECOND as u64, 12 * SECOND as u64);
        assert!(late >= 15.0, "mic {mic}: {late} dB over [10 s, 12 s)");
    }
    let mut count = 0;
    let mut reference = 0;
    for s in &run.said {
        if let Said::Reference(r) = s {
            assert_eq!(r.address.stream, CAPTURED);
            assert_eq!(r.address.epoch, EPOCH);
            assert_eq!(
                r.address.span,
                Span::from_len(reference * 256, 256).unwrap()
            );
            assert!(r.body.active, "{r:?}");
            reference += 1;
            continue;
        }
        let Said::Observation(o) = s else {
            panic!("a discontinuity in a run without one: {s:?}");
        };
        assert_eq!(o.address.stream, CAPTURED);
        assert_eq!(o.address.epoch, EPOCH);
        assert_eq!(o.address.span.len(), 256);
        assert_eq!(o.address.span.start() % 256, 0);
        count += 1;
    }
    assert_eq!(count, MICS * frames / 256);
    assert_eq!(reference as usize, frames / 256);
    // Every cancelled frame of every completed canceller block reached the
    // beams, but for the beams' lag.
    let beams_end = run.seen[3];
    assert_eq!(run.seen[2], (frames / 256 * 256) as u64);
    assert_eq!(beams_end, run.seen[2] - 19);
    assert!(
        run.rings[3][0][..beams_end as usize]
            .iter()
            .all(|v| v.is_finite())
    );
}

const A_FRAMES: usize = 12 * SECOND;

/// The convergence test's scene and its run in 320-frame blocks: what the
/// cuts, the retentions and the role orders are held equal to.
fn scene_a() -> (Scene, Run) {
    let scene = echo_scene(A_FRAMES);
    let run = run(&scene, &FLEX_ROLES, RETAIN, &blocks(0, A_FRAMES, 320));
    (scene, run)
}

/// the same input cut into blocks of 1, 77, 256, 320
/// and 1000 frames gives the same cancelled frames, beam frames,
/// observations and blocks of the reference's.
#[test]
fn b_any_cut_gives_the_same_frames_and_messages() {
    let (scene, reference) = scene_a();
    for len in [1, 77, 256, 320, 1000] {
        let cut = run(&scene, &FLEX_ROLES, RETAIN, &blocks(0, A_FRAMES, len));
        assert!(
            by_kind(&cut.said) == by_kind(&reference.said),
            "blocks of {len}: messages differ"
        );
        assert!(
            cut.bits() == reference.bits(),
            "blocks of {len}: frames differ"
        );
    }
}

/// a retention one frame above the lags, and one of
/// 300 frames, both shorter than a block, give the same observations, and
/// after each block every ring holds the reference run's frames at those
/// indices.
#[test]
fn b_a_retention_shorter_than_a_block_gives_the_same_frames_and_messages() {
    let (scene, reference) = scene_a();
    let bytes = interleave(&scene, &FLEX_ROLES);
    let steps = blocks(0, A_FRAMES, 320);
    let lags = {
        let p = pipeline(RETAIN, &FLEX_ROLES);
        (p.canceller_timing().lag + p.beams_timing().lag) as usize
    };
    assert_eq!(lags, 274);
    for retain in [lags + 1, 300] {
        let mut pipeline = pipeline(retain, &FLEX_ROLES);
        pipeline.epoch_began(EPOCH, &mut |_| {}).unwrap();
        let mut said = Vec::new();
        feed(
            &mut pipeline,
            &bytes,
            &FLEX_ROLES,
            &steps,
            &mut said,
            |p, _| {
                for (i, ring) in rings(p).into_iter().enumerate() {
                    let held = ring.held();
                    assert!(held.len() <= retain as u64);
                    for c in 0..ring.channels() {
                        let mut at = held.start() as usize;
                        for piece in chunks(ring, c, held) {
                            let expected = &reference.rings[i][c][at..at + piece.len()];
                            assert!(
                                piece
                                    .iter()
                                    .zip(expected)
                                    .all(|(a, b)| a.to_bits() == b.to_bits()),
                                "retention {retain}: ring {i} channel {c} differs within {held}"
                            );
                            at += piece.len();
                        }
                    }
                }
            },
        );
        assert!(
            by_kind(&said) == by_kind(&reference.said),
            "retention {retain}: messages differ"
        );
    }
}

/// a break in the middle of a block of the canceller's. Each stage
/// is told and what each flushed is in the rings at its own indices; the
/// block after is accepted at the same index; `unbroken` of each stream
/// starts at the break; and the depth from 0.5 s to 2.5 s after the break is
/// within 3 dB of the two seconds before it.
#[test]
fn c_a_break_tells_each_stage_and_keeps_what_it_learned() {
    let frames = 9 * SECOND;
    let scene = echo_scene(frames);
    let bytes = interleave(&scene, &FLEX_ROLES);
    // 301 blocks of 320: 96 320 frames, 64 into a block of the canceller's.
    let at = 301 * 320;
    let mut steps = blocks(0, at, 320);
    steps.push(Step::Gap(Gap {
        at_frame: at as u64,
        frames: None,
        cause: LossCause::Suspend,
    }));
    steps.extend(blocks(at, frames, 320));
    let gap_step = 301;

    let mut pipeline = pipeline(RETAIN, &FLEX_ROLES);
    pipeline.epoch_began(EPOCH, &mut |_| {}).unwrap();
    let mut said = Vec::new();
    let at = at as u64;
    feed(
        &mut pipeline,
        &bytes,
        &FLEX_ROLES,
        &steps,
        &mut said,
        |p, i| {
            if i == gap_step {
                assert_eq!(p.cancelled().held().end(), at);
                assert_eq!(p.beams().held().end(), at);
                for key in [CAPTURED, CANCELLED, BEAMS] {
                    assert_eq!(p.unbroken(key).unwrap(), Span::new(at, at).unwrap());
                }
                assert!(p.captured_mics().held().start() < at);
            }
            if i == gap_step + 1 {
                assert_eq!(
                    p.unbroken(CAPTURED).unwrap(),
                    Span::new(at, at + 320).unwrap()
                );
                assert_eq!(
                    p.unbroken(CANCELLED).unwrap(),
                    Span::new(at, at + 256).unwrap()
                );
                assert_eq!(
                    p.unbroken(BEAMS).unwrap(),
                    Span::new(at, at + 256 - 19).unwrap()
                );
            }
        },
    );

    let discontinuities: Vec<_> = said
        .iter()
        .filter_map(|s| match s {
            Said::Discontinuity(d) => Some(*d),
            Said::Observation(_) | Said::Reference(_) => None,
        })
        .collect();
    assert_eq!(discontinuities.len(), 1);
    let d = discontinuities[0];
    assert_eq!(d.address.stream, CAPTURED);
    assert_eq!(d.address.epoch, EPOCH);
    assert_eq!(d.address.span, Span::new(at, at).unwrap());
    assert_eq!(d.body.cause, Cause::Capture(LossCause::Suspend));
    assert_eq!(d.body.frames, None);
    assert_eq!(d.body.cancelled_flushed, Span::new(at - 64, at).unwrap());
    assert_eq!(d.body.beams_flushed, Span::new(at - 64 - 19, at).unwrap());
    // The reference's block cut short at the break is said just before it,
    // and the next block anchors a new grid at the break.
    let i = said
        .iter()
        .position(|s| matches!(s, Said::Discontinuity(_)))
        .unwrap();
    let Said::Reference(cut) = said[i - 1] else {
        panic!("the reference's block before the break: {:?}", said[i - 1]);
    };
    assert_eq!(cut.address.epoch, EPOCH);
    assert_eq!(cut.address.span, Span::new(at - 64, at).unwrap());
    let next = said[i..]
        .iter()
        .find_map(|s| match s {
            Said::Reference(r) => Some(r.address.span),
            _ => None,
        })
        .unwrap();
    assert_eq!(next, Span::from_len(at, 256).unwrap());

    let s = SECOND as u64;
    for mic in 0..MICS {
        let before = depth(&said, mic, at - 2 * s, at);
        let after = depth(&said, mic, at + s / 2, at + 5 * s / 2);
        assert!(
            (before - after).abs() <= 3.0,
            "mic {mic}: {before} dB before the break, {after} dB after"
        );
    }
}

/// A loss of known length: the stages flush before it, every ring holds
/// nothing before the index after it, and the next block is accepted there
/// and refused at the loss's own index.
#[test]
fn a_loss_empties_the_rings_and_moves_the_index() {
    let frames = 3 * SECOND;
    let scene = echo_scene(frames);
    let bytes = interleave(&scene, &FLEX_ROLES);
    let spec = spec(&FLEX_ROLES);
    let fb = spec.frame_bytes();
    let mut pipeline = pipeline(RETAIN, &FLEX_ROLES);
    pipeline.epoch_began(EPOCH, &mut |_| {}).unwrap();
    let mut said = Vec::new();
    feed(
        &mut pipeline,
        &bytes,
        &FLEX_ROLES,
        &blocks(0, 32_000, 320),
        &mut said,
        |_, _| {},
    );
    said.clear();
    let gap = Gap {
        at_frame: 32_000,
        frames: Some(640),
        cause: LossCause::Overrun,
    };
    pipeline.gap(&gap, &mut |s| said.push(s)).unwrap();
    let after = Span::new(32_640, 32_640).unwrap();
    for ring in rings(&pipeline) {
        assert_eq!(ring.held(), after);
    }
    // 32 000 is 125 blocks of the reference's too: no block was filling.
    let [Said::Discontinuity(d)] = said[..] else {
        panic!("one discontinuity: {said:?}");
    };
    assert_eq!(d.address.span, Span::new(32_000, 32_640).unwrap());
    assert_eq!(d.body.frames, Some(640));
    assert_eq!(d.body.cause, Cause::Capture(LossCause::Overrun));
    // 32 000 is 125 blocks of the canceller's: nothing waited in it.
    assert_eq!(d.body.cancelled_flushed, Span::new(32_000, 32_000).unwrap());
    assert_eq!(
        d.body.beams_flushed,
        Span::new(32_000 - 19, 32_000).unwrap()
    );

    let early = InputBlock::new(spec, 32_000, &bytes[32_000 * fb..32_320 * fb]).unwrap();
    assert_eq!(
        pipeline.block(&early, &mut |_| {}),
        Err(PipelineError::NotContinuous {
            expected: 32_640,
            got: 32_000
        })
    );
    let next = InputBlock::new(spec, 32_640, &bytes[32_640 * fb..32_960 * fb]).unwrap();
    pipeline.block(&next, &mut |s| said.push(s)).unwrap();
    assert_eq!(
        pipeline.captured_mics().held(),
        Span::new(32_640, 32_960).unwrap()
    );
    assert_eq!(
        pipeline.cancelled().held(),
        Span::new(32_640, 32_896).unwrap()
    );
}

/// a plane wave from 30 degrees on four microphones and a silent
/// reference; the beam at 30 degrees carries it at least 15 dB above the
/// beam at 150 degrees. At 0.1 cycles per frame the delay-and-sum response
/// of the 150-degree beam to it is about -23 dB.
#[test]
fn d_the_beam_on_the_source_is_the_loudest() {
    let frames = 2 * SECOND;
    let scene = plane_wave_scene(frames, 0.1, std::f64::consts::FRAC_PI_6);
    let bytes = interleave(&scene, &FLEX_ROLES);
    let angles = [
        std::f32::consts::FRAC_PI_6,
        5.0 * std::f32::consts::FRAC_PI_6,
    ];
    let mut pipeline = Pipeline::new(config(&angles, RETAIN), signals::spec(&FLEX_ROLES)).unwrap();
    pipeline.epoch_began(EPOCH, &mut |_| {}).unwrap();
    let mut said = Vec::new();
    feed(
        &mut pipeline,
        &bytes,
        &FLEX_ROLES,
        &blocks(0, frames, 320),
        &mut said,
        |_, _| {},
    );
    let ring = pipeline.beams();
    let held = ring.held();
    assert_eq!(held.len(), RETAIN as u64);
    let power = |beam: usize| {
        let (mut sum, mut n) = (0.0f64, 0usize);
        for piece in chunks(ring, beam, held) {
            sum += piece.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>();
            n += piece.len();
        }
        sum / n as f64
    };
    let on = power(0);
    let off = power(1);
    let margin = 10.0 * (on / off).log10();
    assert!(
        margin >= 15.0,
        "the source's beam is {margin} dB above the other"
    );
    // A plane wave on its own beam passes at gain 1: a mean square of
    // 0.3^2 / 2.
    assert!((on - 0.045).abs() < 0.002, "the source's beam: {on}");
}

/// the roles in another channel order, with the samples moved to
/// match, give the same frames and messages.
#[test]
fn e_roles_are_taken_by_role_not_position() {
    let (scene, reference) = scene_a();
    let roles = [
        ChannelRole::Microphone { index: 3 },
        ChannelRole::Beam { index: 1 },
        ChannelRole::Microphone { index: 1 },
        ChannelRole::PlaybackReference,
        ChannelRole::Microphone { index: 2 },
        ChannelRole::Microphone { index: 0 },
    ];
    let moved = run(&scene, &roles, RETAIN, &blocks(0, A_FRAMES, 320));
    assert!(moved.said == reference.said, "messages differ");
    assert!(moved.bits() == reference.bits(), "frames differ");
}

/// the same blocks, gaps and losses fed to two pipelines give the
/// same ring contents and the same messages; a run with one block replaced
/// by a drop differs, and each drop says its cause.
#[test]
fn g_the_output_is_a_function_of_the_calls() {
    let frames = 3 * SECOND;
    let scene = echo_scene(frames);
    let mut steps = blocks(0, 16_000, 320);
    steps.push(Step::Gap(Gap {
        at_frame: 16_000,
        frames: None,
        cause: LossCause::TransferError,
    }));
    steps.extend(blocks(16_000, 24_000, 320));
    steps.push(Step::Gap(Gap {
        at_frame: 24_000,
        frames: Some(320),
        cause: LossCause::Overrun,
    }));
    steps.extend(blocks(24_320, frames, 320));
    let one = run(&scene, &FLEX_ROLES, RETAIN, &steps);
    let two = run(&scene, &FLEX_ROLES, RETAIN, &steps);
    assert!(one.said == two.said);
    assert!(one.bits() == two.bits());

    let mut other = steps.clone();
    let i = other
        .iter()
        .position(|s| matches!(s, Step::Block { first: 32_000, .. }))
        .unwrap();
    other[i] = Step::Dropped(Span::new(32_000, 32_320).unwrap(), DropCause::QueueFull);
    other[i + 1] = Step::Dropped(Span::new(32_320, 32_640).unwrap(), DropCause::CatchingUp);
    let three = run(&scene, &FLEX_ROLES, RETAIN, &other);
    assert!(three.said != one.said);
    assert!(three.bits() != one.bits());
    let dropped: Vec<_> = three
        .said
        .iter()
        .filter_map(|s| match s {
            Said::Discontinuity(d) if matches!(d.body.cause, Cause::Dropped(_)) => Some(*d),
            _ => None,
        })
        .collect();
    assert_eq!(dropped.len(), 2);
    assert_eq!(dropped[0].address.span, Span::new(32_000, 32_320).unwrap());
    assert_eq!(dropped[0].body.frames, Some(320));
    assert_eq!(dropped[0].body.cause, Cause::Dropped(DropCause::QueueFull));
    assert_eq!(dropped[1].address.span, Span::new(32_320, 32_640).unwrap());
    assert_eq!(dropped[1].body.cause, Cause::Dropped(DropCause::CatchingUp));
}

/// A second epoch empties the rings, forgets the index expected next and
/// keeps the canceller's depth: the room is the same, so what was learned
/// still cancels.
#[test]
fn a_second_epoch_empties_the_rings_and_keeps_the_depth() {
    let frames = 8 * SECOND;
    let scene = echo_scene(frames);
    let bytes = interleave(&scene, &FLEX_ROLES);
    let mut pipeline = pipeline(RETAIN, &FLEX_ROLES);
    pipeline.epoch_began(EPOCH, &mut |_| {}).unwrap();
    let mut said = Vec::new();
    let split = 6 * SECOND;
    feed(
        &mut pipeline,
        &bytes,
        &FLEX_ROLES,
        &blocks(0, split, 320),
        &mut said,
        |_, _| {},
    );
    let s = SECOND as u64;
    let before: Vec<f64> = (0..MICS).map(|m| depth(&said, m, 5 * s, 6 * s)).collect();

    said.clear();
    pipeline.epoch_began(EPOCH, &mut |s| said.push(s)).unwrap();
    assert!(said.is_empty());
    assert!(!pipeline.captured_mics().held().is_empty());

    let next = EpochId(0x5eed_0000_0000_0002);
    pipeline.epoch_began(next, &mut |s| said.push(s)).unwrap();
    // 6 s is a whole number of the reference's blocks: none was filling.
    let [Said::Discontinuity(d)] = said.as_slice() else {
        panic!("one discontinuity is said for a new epoch: {said:?}");
    };
    let at = split as u64;
    assert_eq!(d.address.stream, CAPTURED);
    assert_eq!(d.address.epoch, EPOCH);
    assert_eq!(d.address.span, Span::new(at, at).unwrap());
    assert_eq!(d.body.cause, Cause::EpochEnded);
    assert_eq!(d.body.frames, None);
    // 6 s is a whole number of the canceller's blocks: it holds nothing to
    // flush, and the beams flush their own tail.
    assert!(d.body.cancelled_flushed.is_empty());
    assert_eq!(d.body.beams_flushed, Span::new(at - 19, at).unwrap());
    for ring in rings(&pipeline) {
        assert!(ring.held().is_empty());
    }

    // A third identity before any input in the second says nothing.
    let mut quiet = Vec::new();
    pipeline
        .epoch_began(EpochId(0x5eed_0000_0000_0003), &mut |s| quiet.push(s))
        .unwrap();
    assert!(quiet.is_empty());
    pipeline.epoch_began(next, &mut |s| quiet.push(s)).unwrap();
    assert!(quiet.is_empty());
    // The new epoch counts from 0; the scene carries on from 6 s.
    let steps: Vec<Step> = blocks(split, frames, 320)
        .into_iter()
        .map(|step| match step {
            Step::Block { first, from, len } => Step::Block {
                first: first - split as u64,
                from,
                len,
            },
            other => other,
        })
        .collect();
    said.clear();
    feed(
        &mut pipeline,
        &bytes,
        &FLEX_ROLES,
        &steps,
        &mut said,
        |_, _| {},
    );
    for s in &said {
        match s {
            Said::Observation(o) => assert_eq!(o.address.epoch, next),
            Said::Reference(r) => assert_eq!(r.address.epoch, next),
            Said::Discontinuity(_) => panic!("no discontinuity is said for a new epoch: {s:?}"),
        }
    }
    for (m, before) in before.into_iter().enumerate() {
        let after = depth(&said, m, s / 4, s + s / 4);
        assert!(
            after >= before - 3.0,
            "mic {m}: {before} dB before the new epoch, {after} dB after"
        );
    }
}

/// Construction's refusals, one each.
#[test]
fn construction_refuses_what_cannot_run() {
    let flex = signals::spec(&FLEX_ROLES);
    let no_reference = [
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
        ChannelRole::Microphone { index: 2 },
        ChannelRole::Microphone { index: 3 },
    ];
    assert_eq!(
        Pipeline::new(config(&ANGLES, RETAIN), signals::spec(&no_reference)).err(),
        Some(PipelineError::NoReference)
    );
    let no_mic2 = [
        ChannelRole::PlaybackReference,
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
        ChannelRole::Beam { index: 2 },
        ChannelRole::Microphone { index: 3 },
    ];
    assert_eq!(
        Pipeline::new(config(&ANGLES, RETAIN), signals::spec(&no_mic2)).err(),
        Some(PipelineError::NoMicrophone { index: 2 })
    );
    let fast = StreamSpec::new(48_000, SampleFormat::S16Le, &FLEX_ROLES).unwrap();
    assert_eq!(
        Pipeline::new(config(&ANGLES, RETAIN), fast).err(),
        Some(PipelineError::RateDiffers {
            spec_hz: 48_000,
            clock_hz: RATE
        })
    );
    let same_keys = Config {
        beams: CAPTURED,
        ..config(&ANGLES, RETAIN)
    };
    assert_eq!(
        Pipeline::new(same_keys, flex).err(),
        Some(PipelineError::Clock(ClockError::StreamRegistered {
            stream: CAPTURED
        }))
    );
    let no_partitions = Config {
        canceller_partitions: 0,
        ..config(&ANGLES, RETAIN)
    };
    assert_eq!(
        Pipeline::new(no_partitions, flex).err(),
        Some(PipelineError::Kalman(KalmanError::PartitionsOutOfRange {
            partitions: 0
        }))
    );
    let bad_angle = [0.5, 4.0];
    assert_eq!(
        Pipeline::new(config(&bad_angle, RETAIN), flex).err(),
        Some(PipelineError::Beam(BeamError::AngleOutOfRange { index: 1 }))
    );
    assert_eq!(
        Pipeline::new(config(&[], RETAIN), flex).err(),
        Some(PipelineError::Beam(BeamError::NoBeams))
    );
    assert_eq!(
        Pipeline::new(config(&ANGLES, 274), flex).err(),
        Some(PipelineError::RetentionTooShort {
            retain_frames: 274,
            lags: 274
        })
    );
    assert_eq!(
        Pipeline::new(config(&ANGLES, usize::MAX), flex).err(),
        Some(PipelineError::RetentionTooLarge {
            retain_frames: usize::MAX
        })
    );
    assert!(Pipeline::new(config(&ANGLES, 275), flex).is_ok());
    let no_block = Config {
        reference_block: 0,
        ..config(&ANGLES, RETAIN)
    };
    assert_eq!(
        Pipeline::new(no_block, flex).err(),
        Some(PipelineError::Activity(ActivityError::Block))
    );
    for floor in [-1e-9, f32::NAN, f32::INFINITY] {
        let bad_floor = Config {
            reference_floor: floor,
            ..config(&ANGLES, RETAIN)
        };
        assert_eq!(
            Pipeline::new(bad_floor, flex).err(),
            Some(PipelineError::Activity(ActivityError::Floor)),
            "{floor}"
        );
    }
}

/// The canceller's configuration is reported as the pipeline was configured,
/// with a partition count and a drift that are not the canceller's usual.
#[test]
fn the_canceller_s_configuration_is_reported_as_configured() {
    let config = Config {
        canceller_partitions: 2,
        canceller_drift: 0.99,
        ..config(&ANGLES, RETAIN)
    };
    let pipeline = Pipeline::new(config, signals::spec(&FLEX_ROLES)).unwrap();
    assert_eq!(
        pipeline.canceller_config(),
        KalmanConfig {
            mics: MICS,
            partitions: 2,
            drift: 0.99,
        }
    );
}

/// The calls' refusals, each leaving the pipeline usable.
#[test]
fn calls_refuse_what_was_not_promised() {
    let scene = echo_scene(2048);
    let bytes = interleave(&scene, &FLEX_ROLES);
    let spec = signals::spec(&FLEX_ROLES);
    let fb = spec.frame_bytes();
    let block = |first: u64, from: usize| {
        InputBlock::new(spec, first, &bytes[from * fb..(from + 320) * fb]).unwrap()
    };
    let gap = |at: u64, frames| Gap {
        at_frame: at,
        frames,
        cause: LossCause::Overrun,
    };
    let mut pipeline = pipeline(RETAIN, &FLEX_ROLES);
    let mut said = Vec::new();

    assert_eq!(
        pipeline.block(&block(0, 0), &mut |s| said.push(s)),
        Err(PipelineError::NoEpoch)
    );
    assert_eq!(
        pipeline.gap(&gap(0, None), &mut |s| said.push(s)),
        Err(PipelineError::NoEpoch)
    );
    assert_eq!(
        pipeline.dropped(Span::new(0, 320).unwrap(), DropCause::QueueFull, &mut |s| {
            said.push(s)
        }),
        Err(PipelineError::NoEpoch)
    );
    pipeline.epoch_began(EPOCH, &mut |_| {}).unwrap();
    pipeline.block(&block(0, 0), &mut |s| said.push(s)).unwrap();

    let other_roles = [
        ChannelRole::Microphone { index: 0 },
        ChannelRole::PlaybackReference,
        ChannelRole::Beam { index: 1 },
        ChannelRole::Microphone { index: 1 },
        ChannelRole::Microphone { index: 2 },
        ChannelRole::Microphone { index: 3 },
    ];
    let other_spec = signals::spec(&other_roles);
    let other = InputBlock::new(other_spec, 320, &bytes[320 * fb..640 * fb]).unwrap();
    assert_eq!(
        pipeline.block(&other, &mut |s| said.push(s)),
        Err(PipelineError::SpecDiffers)
    );
    assert_eq!(
        pipeline.block(&block(640, 640), &mut |s| said.push(s)),
        Err(PipelineError::NotContinuous {
            expected: 320,
            got: 640
        })
    );
    assert_eq!(
        pipeline.gap(&gap(321, None), &mut |s| said.push(s)),
        Err(PipelineError::NotContinuous {
            expected: 320,
            got: 321
        })
    );
    assert_eq!(
        pipeline.gap(&gap(320, Some(0)), &mut |s| said.push(s)),
        Err(PipelineError::NoFrames)
    );
    assert_eq!(
        pipeline.dropped(
            Span::new(320, 320).unwrap(),
            DropCause::QueueFull,
            &mut |s| said.push(s)
        ),
        Err(PipelineError::NoFrames)
    );
    assert_eq!(
        pipeline.gap(&gap(320, Some(u64::MAX)), &mut |s| said.push(s)),
        Err(PipelineError::LossPastEnd)
    );
    assert_eq!(
        pipeline.unbroken(StreamKey(99)),
        Err(PipelineError::Clock(ClockError::UnknownStream {
            stream: StreamKey(99)
        }))
    );
    assert!(!said.iter().any(|s| matches!(s, Said::Discontinuity(_))));
    // Still usable: the next block is taken.
    pipeline
        .block(&block(320, 320), &mut |s| said.push(s))
        .unwrap();
    assert_eq!(pipeline.captured_mics().held(), Span::new(0, 640).unwrap());
}

/// A gap or a loss before the first block: nothing is flushed, a
/// discontinuity is still said, and the index expected next is set.
#[test]
fn a_gap_before_the_first_block_sets_the_index() {
    let scene = echo_scene(2048);
    let bytes = interleave(&scene, &FLEX_ROLES);
    let spec = signals::spec(&FLEX_ROLES);
    let fb = spec.frame_bytes();
    let mut pipeline = pipeline(RETAIN, &FLEX_ROLES);
    pipeline.epoch_began(EPOCH, &mut |_| {}).unwrap();
    let mut said = Vec::new();
    pipeline
        .dropped(
            Span::new(100, 420).unwrap(),
            DropCause::CatchingUp,
            &mut |s| said.push(s),
        )
        .unwrap();
    let [Said::Discontinuity(d)] = said[..] else {
        panic!("one discontinuity: {said:?}");
    };
    assert!(d.body.cancelled_flushed.is_empty());
    assert!(d.body.beams_flushed.is_empty());
    assert_eq!(d.body.cause, Cause::Dropped(DropCause::CatchingUp));
    let at_100 = InputBlock::new(spec, 100, &bytes[..320 * fb]).unwrap();
    assert_eq!(
        pipeline.block(&at_100, &mut |_| {}),
        Err(PipelineError::NotContinuous {
            expected: 420,
            got: 100
        })
    );
    let at_420 = InputBlock::new(spec, 420, &bytes[..320 * fb]).unwrap();
    pipeline.block(&at_420, &mut |_| {}).unwrap();
    assert_eq!(
        pipeline.captured_mics().held(),
        Span::new(420, 740).unwrap()
    );
}

/// A tap that reads each ring at every `wrote` from where it last read to
/// the ring's end, keeping every frame it reads as its epoch's ordinal, its
/// index and its channels' bits; and at each discontinuity checks that it
/// has already read through the flushed spans.
struct Reader {
    epoch: usize,
    seen: [Option<u64>; 4],
    frames: [Vec<(usize, u64, Vec<u32>)>; 4],
    said: Vec<Said>,
}

impl Reader {
    fn new() -> Reader {
        Reader {
            epoch: 0,
            seen: [None; 4],
            frames: Default::default(),
            said: Vec::new(),
        }
    }

    /// The pipeline was told another epoch: its indices count afresh.
    fn next_epoch(&mut self) {
        self.epoch += 1;
        self.seen = [None; 4];
    }
}

impl MessageSink<Said> for Reader {
    fn emit(&mut self, said: Said) {
        if let Said::Discontinuity(d) = said {
            for (ring, flushed) in [(2, d.body.cancelled_flushed), (3, d.body.beams_flushed)] {
                assert!(
                    flushed.is_empty() || self.seen[ring].is_some_and(|s| s >= flushed.end()),
                    "ring {ring} read to {:?} at a discontinuity that flushed {flushed:?}",
                    self.seen[ring]
                );
            }
        }
        self.said.push(said);
    }
}

impl Tap for Reader {
    fn wrote(&mut self, rings: Rings<'_>) {
        let rings = [
            rings.captured_mics,
            rings.captured_reference,
            rings.cancelled,
            rings.beams,
        ];
        for (i, ring) in rings.into_iter().enumerate() {
            let held = ring.held();
            let from = self.seen[i].map_or(held.start(), |s| s.max(held.start()));
            if from < held.end() {
                let span = Span::new(from, held.end()).unwrap();
                let channels: Vec<Vec<f32>> = (0..ring.channels())
                    .map(|c| chunks(ring, c, span).flatten().copied().collect())
                    .collect();
                for (k, index) in (from..held.end()).enumerate() {
                    let bits = channels.iter().map(|c| c[k].to_bits()).collect();
                    self.frames[i].push((self.epoch, index, bits));
                }
            }
            self.seen[i] = Some(held.end().max(from));
        }
    }
}

/// A run read through a tap: blocks of 1 000 frames, a block dropped, a
/// capture's loss, a break, a second epoch, and a break to end it, through a
/// pipeline of `retain` frames.
fn tapped(retain: usize) -> Reader {
    let scene = echo_scene(40_000);
    let bytes = interleave(&scene, &FLEX_ROLES);
    let mut steps = blocks(0, 8_000, 1_000);
    steps.push(Step::Dropped(
        Span::new(8_000, 8_320).unwrap(),
        DropCause::QueueFull,
    ));
    steps.extend(blocks(8_320, 16_320, 1_000));
    steps.push(Step::Gap(Gap {
        at_frame: 16_320,
        frames: Some(640),
        cause: LossCause::Overrun,
    }));
    steps.extend(blocks(16_960, 24_960, 1_000));
    steps.push(Step::Gap(Gap {
        at_frame: 24_960,
        frames: None,
        cause: LossCause::Suspend,
    }));
    steps.extend(blocks(24_960, 32_000, 1_000));
    // The second epoch counts from 0 over the scene's frames from 32 000.
    let mut second: Vec<Step> = blocks(32_000, 40_000, 1_000)
        .into_iter()
        .map(|step| match step {
            Step::Block { first, from, len } => Step::Block {
                first: first - 32_000,
                from,
                len,
            },
            other => other,
        })
        .collect();
    second.push(Step::Gap(Gap {
        at_frame: 8_000,
        frames: None,
        cause: LossCause::Suspend,
    }));

    let spec = spec(&FLEX_ROLES);
    let fb = spec.frame_bytes();
    let mut pipeline = pipeline(retain, &FLEX_ROLES);
    let mut reader = Reader::new();
    pipeline.epoch_began(EPOCH, &mut reader).unwrap();
    for (e, steps) in [steps, second].iter().enumerate() {
        if e == 1 {
            pipeline
                .epoch_began(EpochId(0x5eed_0000_0000_0002), &mut reader)
                .unwrap();
            reader.next_epoch();
        }
        for step in steps {
            match *step {
                Step::Block { first, from, len } => {
                    let block =
                        InputBlock::new(spec, first, &bytes[from * fb..(from + len) * fb]).unwrap();
                    pipeline.block(&block, &mut reader).unwrap();
                }
                Step::Gap(gap) => pipeline.gap(&gap, &mut reader).unwrap(),
                Step::Dropped(span, cause) => pipeline.dropped(span, cause, &mut reader).unwrap(),
            }
        }
    }
    reader
}

/// A tap is shown every frame: with blocks many pieces long, a loss not
/// taken, a capture's loss, a break and a new epoch, a reader that reads each
/// ring at every `wrote` from where it last read ends with every frame of
/// every handed block in every ring, once each, in order, and the same
/// frames and messages as a reader of a pipeline whose pieces are whole
/// blocks. The reader itself holds that each discontinuity's flushed spans
/// were read before it was said.
#[test]
fn a_tap_is_shown_every_frame() {
    // 300 frames less the stages' lags: a block of 1 000 is many pieces.
    let cut = tapped(300);
    let whole = tapped(RETAIN);

    let handed: Vec<(usize, u64)> = [(0, 0..8_000), (0, 8_320..16_320), (0, 16_960..32_000)]
        .into_iter()
        .chain([(1, 0..8_000)])
        .flat_map(|(e, r)| r.map(move |i| (e, i)))
        .collect();
    for (ring, frames) in cut.frames.iter().enumerate() {
        let read: Vec<(usize, u64)> = frames.iter().map(|(e, i, _)| (*e, *i)).collect();
        assert!(read == handed, "ring {ring} was not read whole");
    }
    assert!(cut.frames == whole.frames);
    assert!(by_kind(&cut.said) == by_kind(&whole.said));
    let discontinuities = cut
        .said
        .iter()
        .filter(|s| matches!(s, Said::Discontinuity(_)))
        .count();
    assert_eq!(discontinuities, 5);
}

/// The spans of blocks of the reference's on a grid anchored at `from`, up
/// to `to`, the last cut short there if the grid does not reach it.
fn grid(from: u64, to: u64) -> Vec<Span> {
    let block = REFERENCE_BLOCK as u64;
    (from..to)
        .step_by(REFERENCE_BLOCK)
        .map(|start| Span::new(start, (start + block).min(to)).unwrap())
        .collect()
}

/// A reference silent, then a tone over frames 4 000 to 8 000, then silent,
/// with silent microphones; a break at 12 000, a loss of 320 frames at
/// 14 000 and a new epoch at 16 000. The reference's blocks are active
/// exactly where they hold the tone; each grid is anchored where frames
/// resume; each block cut short is said, under the capture's key and the
/// first epoch, just before the discontinuity that cut it.
#[test]
fn the_reference_s_blocks_follow_its_playing_and_its_discontinuities() {
    let frames = 16_000;
    let tone = 4_000..8_000;
    let reference: Vec<f32> = (0..frames)
        .map(|n| {
            if tone.contains(&n) {
                (0.3 * (2.0 * std::f64::consts::PI * 0.05 * n as f64 + 0.5).sin()) as f32
            } else {
                0.0
            }
        })
        .collect();
    let mut channels = vec![reference];
    channels.extend((0..FLEX_ROLES.len() - 1).map(|_| vec![0.0; frames]));
    let scene = Scene { channels };

    let mut steps = blocks(0, 12_000, 320);
    steps.push(Step::Gap(Gap {
        at_frame: 12_000,
        frames: None,
        cause: LossCause::Suspend,
    }));
    steps.extend(blocks(12_000, 14_000, 320));
    steps.push(Step::Gap(Gap {
        at_frame: 14_000,
        frames: Some(320),
        cause: LossCause::Overrun,
    }));
    steps.extend(blocks(14_320, frames, 320));
    let bytes = interleave(&scene, &FLEX_ROLES);
    let mut pipeline = pipeline(RETAIN, &FLEX_ROLES);
    pipeline.epoch_began(EPOCH, &mut |_| {}).unwrap();
    let mut said = Vec::new();
    feed(
        &mut pipeline,
        &bytes,
        &FLEX_ROLES,
        &steps,
        &mut said,
        |_, _| {},
    );
    pipeline
        .epoch_began(EpochId(0x5eed_0000_0000_0002), &mut |s| said.push(s))
        .unwrap();

    let expected: Vec<(EpochId, Span, bool)> = [(0, 12_000), (12_000, 14_000), (14_320, 16_000)]
        .into_iter()
        .flat_map(|(from, to)| grid(from, to))
        .map(|span| {
            let playing = span.start() < tone.end as u64 && span.end() > tone.start as u64;
            (EPOCH, span, playing)
        })
        .collect();
    assert_eq!(references(&said), expected);
    assert_eq!(expected.iter().filter(|(_, _, a)| *a).count(), 17);
    assert!(said.iter().all(|s| match s {
        Said::Reference(r) => r.address.stream == CAPTURED,
        _ => true,
    }));

    let mut cut = 0;
    for (i, s) in said.iter().enumerate() {
        let Said::Discontinuity(d) = s else {
            continue;
        };
        let Said::Reference(r) = said[i - 1] else {
            panic!("the reference's block before {d:?}: {:?}", said[i - 1]);
        };
        assert_eq!(r.address.epoch, d.address.epoch);
        assert_eq!(r.address.span.end(), d.address.span.start());
        assert!(r.address.span.len() < REFERENCE_BLOCK as u64);
        cut += 1;
    }
    assert_eq!(cut, 3);
    assert_eq!(pipeline.reference_timing().lag, REFERENCE_BLOCK as u64 - 1);
}

/// Each ring's held span and the bits of every frame it holds.
fn held_bits(pipeline: &Pipeline) -> Vec<(Span, Vec<u32>)> {
    rings(pipeline)
        .into_iter()
        .map(|ring| {
            let held = ring.held();
            let mut bits = Vec::new();
            for c in 0..ring.channels() {
                for piece in chunks(ring, c, held) {
                    bits.extend(piece.iter().map(|v| v.to_bits()));
                }
            }
            (held, bits)
        })
        .collect()
}

/// The saved bytes of `pipeline`.
fn saved(pipeline: &Pipeline) -> Vec<u8> {
    let mut out = Vec::new();
    pipeline.save(&mut Put::new(&mut out)).unwrap();
    out
}

/// A run of the echo scene with a break and a loss, cut after a block that
/// leaves the canceller a partial block and the reference a partial block
/// of its own: the state saved there and restored into a pipeline built
/// fresh stands where the saved one stood, and both, handed the rest, say
/// the same messages and hold the same frames to the bit.
#[test]
fn a_pipeline_restored_mid_run_continues_exactly() {
    let frames = 4 * SECOND;
    let scene = echo_scene(frames);
    let bytes = interleave(&scene, &FLEX_ROLES);
    let mut steps = blocks(0, 20 * 300, 300);
    steps.push(Step::Gap(Gap {
        at_frame: 6_000,
        frames: None,
        cause: LossCause::Suspend,
    }));
    steps.extend(blocks(6_000, 9_000, 300));
    steps.push(Step::Dropped(
        Span::new(9_000, 9_300).unwrap(),
        DropCause::QueueFull,
    ));
    steps.extend(blocks(9_300, frames, 300));
    // 30 300 frames: 64 more than the canceller's 118 blocks of 256, and
    // inside one of the reference's blocks.
    let cut = steps
        .iter()
        .position(|s| matches!(s, Step::Block { first: 30_000, .. }))
        .unwrap();

    let mut original = pipeline(RETAIN, &FLEX_ROLES);
    original.epoch_began(EPOCH, &mut |_| {}).unwrap();
    let mut said = Vec::new();
    feed(
        &mut original,
        &bytes,
        &FLEX_ROLES,
        &steps[..=cut],
        &mut said,
        |_, _| {},
    );
    let bytes_saved = saved(&original);

    let mut restored = pipeline(RETAIN, &FLEX_ROLES);
    let mut take = Take::new(&bytes_saved);
    restored.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(saved(&restored), bytes_saved);
    assert_eq!(restored.expected(), Some(30_300));
    assert_eq!(held_bits(&restored), held_bits(&original));
    for key in [CAPTURED, CANCELLED, BEAMS] {
        assert_eq!(restored.unbroken(key), original.unbroken(key));
    }
    // It has been told the saved epoch: telling it again says nothing.
    let mut told = Vec::new();
    restored.epoch_began(EPOCH, &mut |s| told.push(s)).unwrap();
    assert!(told.is_empty());

    let rest = &steps[cut + 1..];
    let (mut a, mut b) = (Vec::new(), Vec::new());
    feed(&mut original, &bytes, &FLEX_ROLES, rest, &mut a, |_, _| {});
    feed(&mut restored, &bytes, &FLEX_ROLES, rest, &mut b, |_, _| {});
    assert!(a.iter().any(|s| matches!(s, Said::Observation(_))));
    assert!(a == b, "the messages after the restore differ");
    assert_eq!(held_bits(&restored), held_bits(&original));
    // And a new epoch flushes the same from both.
    let (mut a, mut b) = (Vec::new(), Vec::new());
    original
        .epoch_began(EpochId(2), &mut |s| a.push(s))
        .unwrap();
    restored
        .epoch_began(EpochId(2), &mut |s| b.push(s))
        .unwrap();
    assert!(!a.is_empty());
    assert!(a == b);
}

/// Saved bytes a pipeline of another shape cannot take are refused, naming
/// the part: another mark changes nothing and leaves the pipeline usable;
/// beams of other angles, a canceller of other partitions and rings of
/// another retention are refused once earlier parts are restored, which
/// leaves the pipeline unusable.
#[test]
fn a_restore_of_another_shape_is_refused_naming_the_part() {
    let frames = SECOND;
    let scene = echo_scene(frames);
    let bytes = interleave(&scene, &FLEX_ROLES);
    let mut original = pipeline(RETAIN, &FLEX_ROLES);
    original.epoch_began(EPOCH, &mut |_| {}).unwrap();
    feed(
        &mut original,
        &bytes,
        &FLEX_ROLES,
        &blocks(0, frames, 320),
        &mut Vec::new(),
        |_, _| {},
    );
    let bytes_saved = saved(&original);

    let mut marked = bytes_saved.clone();
    marked[0] ^= 1;
    let mut fresh = pipeline(RETAIN, &FLEX_ROLES);
    let mut take = Take::new(&marked);
    assert!(matches!(
        fresh.restore(&mut take),
        Err(PipelineError::Restore {
            part: Part::Pipeline,
            refused: Refused::Mark { .. }
        })
    ));
    assert_eq!(take.left(), marked.len());
    assert!(fresh.usable());
    let mut short = Take::new(&bytes_saved[..bytes_saved.len() - 1]);
    assert!(matches!(
        fresh.restore(&mut short),
        Err(PipelineError::Restore {
            part: Part::BeamsRing,
            refused: Refused::Short { .. }
        })
    ));
    assert!(!fresh.usable());
    assert_eq!(
        fresh.restore(&mut Take::new(&bytes_saved)),
        Err(PipelineError::Unusable)
    );
    assert_eq!(
        fresh.save(&mut Put::new(&mut Vec::new())),
        Err(PipelineError::Unusable)
    );

    let other_angles = [ANGLES[0], ANGLES[1], ANGLES[2] - 0.1];
    let refused = |config: Config<'_>| {
        let mut fresh = Pipeline::new(config, spec(&FLEX_ROLES)).unwrap();
        let refused = fresh.restore(&mut Take::new(&bytes_saved)).unwrap_err();
        assert!(!fresh.usable());
        refused
    };
    assert_eq!(
        refused(config(&other_angles, RETAIN)),
        PipelineError::Restore {
            part: Part::Beams,
            refused: Refused::Value {
                what: "beam angles"
            },
        }
    );
    assert!(matches!(
        refused(config(&ANGLES[..2], RETAIN)),
        PipelineError::Restore {
            part: Part::Beams,
            refused: Refused::Value { .. }
        }
    ));
    assert!(matches!(
        refused(Config {
            canceller_partitions: PARTITIONS + 1,
            ..config(&ANGLES, RETAIN)
        }),
        PipelineError::Restore {
            part: Part::Canceller,
            refused: Refused::Value { .. }
        }
    ));
    assert!(matches!(
        refused(config(&ANGLES, RETAIN + 1)),
        PipelineError::Restore {
            part: Part::CapturedMics,
            refused: Refused::Value { .. }
        }
    ));
}
