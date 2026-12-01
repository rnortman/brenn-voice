//! Blocks captured from `null` reach brenn-acoustics through one conversion:
//! between the capture buffer and the beamformer the only code that touches a
//! sample is `InputBlock::to_planar_f32`. The beams are handed the capture's
//! own indices, under a stream key registered on the capture's clock.

use std::num::NonZeroU32;

use alsa_pcm::{Capture, Captured};
use audio_input::{ChannelRole, SampleFormat, StreamSpec};
use brenn_acoustics::array::LineArray;
use brenn_acoustics::beam::FixedBeams;
use brenn_stage::{ClockId, ClockSpec, Planar, PlanarMut, Span, StreamClocks, StreamKey};

const ROLES: &[ChannelRole] = &[
    ChannelRole::Beam { index: 0 },
    ChannelRole::Beam { index: 1 },
    ChannelRole::Microphone { index: 0 },
    ChannelRole::Microphone { index: 1 },
    ChannelRole::Microphone { index: 2 },
    ChannelRole::Microphone { index: 3 },
];

/// Blocks to carry through.
const BLOCKS: usize = 20;

#[test]
fn captured_blocks_reach_the_fixed_beams_through_one_conversion() {
    let spec = StreamSpec::new(16_000, SampleFormat::S16Le, ROLES).expect("spec");
    let mut capture = Capture::open_device("null", spec)
        .expect("the ALSA configuration in force must define the `null` PCM");
    let period = capture.opened().granted.period_frames as usize;

    let mics_key = StreamKey(1);
    let clock = ClockSpec {
        id: ClockId(1),
        nominal_hz: NonZeroU32::new(spec.rate_hz()).expect("a spec's rate is not zero"),
    };
    let mut clocks = StreamClocks::<1>::new();
    clocks.register(mics_key, clock).expect("register");
    assert_eq!(clocks.shared(&[mics_key]), Ok(clock));

    // Four microphones 33 mm apart at 16 kHz, steered broadside.
    let array = LineArray::new(4, 1.54).expect("array");
    let mut beams = FixedBeams::new(array, &[std::f32::consts::FRAC_PI_2]).expect("beams");

    let mut planar = vec![vec![0.0f32; period]; ROLES.len()];
    // Room for one block's output: what a block's span writes is no longer
    // than the block.
    let mut beam_out = vec![0.0f32; period];

    capture.start().expect("start");
    let mut blocks = 0;
    // The capture's index of the first frame carried, and of the frame after
    // the last.
    let mut first = None;
    let mut last_end = 0u64;
    let mut frames_out = 0u64;
    // The frame the beams write next: the end of the span they last returned.
    let mut written_to = 0u64;
    while blocks < BLOCKS {
        let block = match capture.turn().expect("turn") {
            Captured::Block { block, .. } => block,
            Captured::Idle => continue,
            Captured::Gap { gap, detail, .. } => panic!("a gap on null: {gap:?} {detail}"),
        };
        let frames = block.frames();
        let mut out: Vec<&mut [f32]> = planar.iter_mut().map(|c| &mut c[..frames]).collect();
        block.to_planar_f32(&mut out).expect("convert");
        let mics: Vec<&[f32]> = planar[2..].iter().map(|c| &c[..frames]).collect();
        let source = Planar::new(mics_key, block.first_frame(), &mics).expect("source");
        let span = Span::from_len(block.first_frame(), frames as u64).expect("span");
        first.get_or_insert(block.first_frame());
        let mut beam: [&mut [f32]; 1] = [&mut beam_out[..frames]];
        let mut sink = PlanarMut::new(written_to, &mut beam).expect("sink");
        let written = beams
            .process(&source, span, &mut sink)
            .expect("the beams take the block");
        written_to = written.end();
        last_end = block.end_frame();
        frames_out += written.len();
        blocks += 1;
    }
    capture.stop().expect("stop");
    let mut beam: [&mut [f32]; 1] = [&mut beam_out[..]];
    let tail = beams
        .lost(&mut PlanarMut::new(written_to, &mut beam).expect("sink"))
        .expect("the beams write the waiting frames");
    frames_out += tail.len();
    let first = first.expect("a block was carried");
    assert_eq!(
        frames_out,
        last_end - first,
        "one output frame per input frame"
    );
    assert_eq!(capture.position(), last_end);
}
