//! Signals generated in code, and the pipeline built and fed over them, for
//! the pipeline's test binaries. Each binary that uses them declares
//! `mod signals;`.

#![allow(dead_code)]

use std::num::NonZeroU32;

use aec_beams_pipeline::{Config, Pipeline};
use audio_input::{ChannelRole, SampleFormat, StreamSpec};
use brenn_acoustics::array::LineArray;
use brenn_stage::{ClockId, ClockSpec, StreamKey};

pub const RATE: u32 = 16_000;
pub const CAPTURED: StreamKey = StreamKey(10);
pub const CANCELLED: StreamKey = StreamKey(11);
pub const BEAMS: StreamKey = StreamKey(12);
pub const MICS: usize = 4;
/// The Flex's spacing at 16 kHz, in frames.
pub const SPACING: f32 = 1.54;
/// The canceller's partitions in these tests: the echo paths here are
/// shorter than one block.
pub const PARTITIONS: usize = 4;
pub const DRIFT: f32 = 0.99999;
pub const RETAIN: usize = 16_000;

/// The Flex's roles.
pub const FLEX_ROLES: [ChannelRole; 6] = [
    ChannelRole::PlaybackReference,
    ChannelRole::Beam { index: 1 },
    ChannelRole::Microphone { index: 0 },
    ChannelRole::Microphone { index: 1 },
    ChannelRole::Microphone { index: 2 },
    ChannelRole::Microphone { index: 3 },
];

/// Each microphone's echo path: a delay in frames and a gain.
pub const PATHS: [(usize, f32); MICS] = [(12, 0.6), (15, 0.55), (18, 0.5), (21, 0.45)];

pub fn clock() -> ClockSpec {
    ClockSpec {
        id: ClockId(3),
        nominal_hz: NonZeroU32::new(RATE).unwrap(),
    }
}

pub fn array() -> LineArray {
    LineArray::new(MICS, SPACING).unwrap()
}

pub fn config(angles: &[f32], retain_frames: usize) -> Config<'_> {
    Config {
        captured: CAPTURED,
        cancelled: CANCELLED,
        beams: BEAMS,
        clock: clock(),
        canceller_partitions: PARTITIONS,
        canceller_drift: DRIFT,
        array: array(),
        beam_angles: angles,
        retain_frames,
        reference_block: REFERENCE_BLOCK,
        reference_floor: REFERENCE_FLOOR,
    }
}

/// The reference's block in these tests.
pub const REFERENCE_BLOCK: usize = 256;
/// The reference's floor in these tests: a mean square well under the echo
/// scene's reference, about 0.01, and above a silent reference's, 0.
pub const REFERENCE_FLOOR: f32 = 1e-4;

/// Three beams: 30, 90 and 150 degrees.
pub const ANGLES: [f32; 3] = [
    std::f32::consts::FRAC_PI_6,
    std::f32::consts::FRAC_PI_2,
    5.0 * std::f32::consts::FRAC_PI_6,
];

pub fn spec(roles: &[ChannelRole]) -> StreamSpec<'_> {
    StreamSpec::new(RATE, SampleFormat::S16Le, roles).unwrap()
}

pub fn pipeline(retain_frames: usize, roles: &[ChannelRole]) -> Pipeline {
    Pipeline::new(config(&ANGLES, retain_frames), spec(roles)).unwrap()
}

/// `len` values of a fixed pseudo-random sequence from `seed`, within
/// `[-amplitude, amplitude)`.
pub fn noise(len: usize, amplitude: f32, seed: u64) -> Vec<f32> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 40) as f32 / (1u64 << 23) as f32 - 1.0) * amplitude
        })
        .collect()
}

/// The channels of a scene, one `Vec` per role of `FLEX_ROLES`.
pub struct Scene {
    pub channels: Vec<Vec<f32>>,
}

/// White noise played at about -20 dBFS; each microphone hears it through
/// its path in `PATHS`, with its own noise 20 dB under its echo. The beam
/// channel carries noise of its own.
pub fn echo_scene(frames: usize) -> Scene {
    // Uniform within [-a, a] has a mean square of a^2 / 3.
    let amplitude = 0.1 * 3f32.sqrt();
    let reference = noise(frames, amplitude, 1);
    let mut channels = vec![reference.clone(), noise(frames, 0.05, 2)];
    for (m, &(delay, gain)) in PATHS.iter().enumerate() {
        let near = noise(frames, gain * amplitude * 0.1, 3 + m as u64);
        let mic = (0..frames)
            .map(|n| {
                let echo = if n >= delay {
                    gain * reference[n - delay]
                } else {
                    0.0
                };
                echo + near[n]
            })
            .collect();
        channels.push(mic);
    }
    Scene { channels }
}

/// A sinusoid of `cycles` per frame arriving as a plane wave from `angle`
/// radians on the line of microphones, at an amplitude of 0.3, and a silent
/// reference. Microphone `m` hears it `m * SPACING * cos(angle)` frames
/// before microphone 0.
pub fn plane_wave_scene(frames: usize, cycles: f64, angle: f64) -> Scene {
    let mut channels = vec![vec![0.0; frames], vec![0.0; frames]];
    for m in 0..MICS {
        let lead = m as f64 * f64::from(SPACING) * angle.cos();
        channels.push(
            (0..frames)
                .map(|n| {
                    (0.3 * (2.0 * std::f64::consts::PI * cycles * (n as f64 + lead)).sin()) as f32
                })
                .collect(),
        );
    }
    Scene { channels }
}

/// The scene's channels quantised to S16 and interleaved in the order of
/// `roles`, each role taking the scene's channel of that role in
/// `FLEX_ROLES`.
pub fn interleave(scene: &Scene, roles: &[ChannelRole]) -> Vec<u8> {
    let order: Vec<usize> = roles
        .iter()
        .map(|r| FLEX_ROLES.iter().position(|f| f == r).unwrap())
        .collect();
    let frames = scene.channels[0].len();
    let mut bytes = Vec::with_capacity(frames * roles.len() * 2);
    for n in 0..frames {
        for &c in &order {
            let v = (scene.channels[c][n] * 32768.0)
                .round()
                .clamp(-32768.0, 32767.0) as i16;
            bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
    bytes
}
