//! Calls brenn-acoustics through the pin and checks that it answers.

use brenn_acoustics::delay::gcc_phat;

/// Frames of each channel.
const LEN: usize = 4096;
/// Frames by which the second channel lags the first.
const DELAY: usize = 7;
/// The largest lag searched.
const MAX_LAG: usize = 32;
/// The accuracy `gcc_phat` documents for sound with energy across the band.
const TOLERANCE: f32 = 0.05;

/// Uniform noise in `[-1, 1)` from a fixed-seed xorshift generator: energy in
/// every part of the band, and the same sequence on every run.
fn noise(len: usize) -> Vec<f32> {
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ((state >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
        })
        .collect()
}

#[test]
fn gcc_phat_finds_a_whole_frame_delay_through_the_pin() {
    let source = noise(LEN + DELAY);
    let a = &source[DELAY..];
    let b = &source[..LEN];
    let delay = gcc_phat(a, b, MAX_LAG).expect("full-band noise has a delay");
    assert!(
        (delay.frames - DELAY as f32).abs() <= TOLERANCE,
        "estimated {} frames, built in {DELAY}",
        delay.frames
    );
}
