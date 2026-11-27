//! Blocks captured from `null` reach brenn-acoustics through one conversion:
//! between the capture buffer and the beamformer the only code that touches a
//! sample is `InputBlock::to_planar_f32`.

use alsa_pcm::{Capture, Captured};
use audio_input::{ChannelRole, SampleFormat, StreamSpec};
use brenn_acoustics::array::LineArray;
use brenn_acoustics::beam::FixedBeams;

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

    // Four microphones 33 mm apart at 16 kHz, steered broadside.
    let array = LineArray::new(4, 1.54).expect("array");
    let mut beams = FixedBeams::new(array, &[std::f32::consts::FRAC_PI_2]).expect("beams");

    let mut planar = vec![vec![0.0f32; period]; ROLES.len()];
    let mut beam_out = vec![0.0f32; period];

    capture.start().expect("start");
    let mut blocks = 0;
    let mut frames_in = 0;
    let mut frames_out = 0;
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
        let mut beam: [&mut [f32]; 1] = [&mut beam_out[..frames]];
        beams
            .process(&mics, &mut beam)
            .expect("the beams take the block");
        frames_in += frames;
        frames_out += beam[0].len();
        blocks += 1;
    }
    capture.stop().expect("stop");
    assert_eq!(frames_out, frames_in, "one output frame per input frame");
    assert_eq!(capture.position(), frames_in as u64);
}
