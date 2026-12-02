//! openWakeWord's three graphs and the "Hey Jarvis" test phrase, embedded,
//! for tests that score audio.
//!
//! **Clocks:** the phrase is frames of no stream; its samples are in the
//! order they were recorded at [`OWW_SAMPLE_RATE_HZ`], and placing them at an
//! index of a clock is the caller's.

use std::io::Cursor;
use std::sync::OnceLock;

use audio_input::{ChannelRole, InputBlock, SampleFormat, StreamSpec};
use openwakeword::{OWW_SAMPLE_RATE_HZ, OwwGraphs, OwwModels};

const GRAPHS: OwwGraphs<'static> = OwwGraphs {
    melspectrogram: include_bytes!(env!("OWW_MELSPECTROGRAM")),
    embedding: include_bytes!(env!("OWW_EMBEDDING_MODEL")),
    wake_head: include_bytes!(env!("OWW_HEY_JARVIS")),
};

const PHRASE_WAV: &[u8] = include_bytes!(env!("WAKE_PHRASE_WAV"));

/// The pinned graphs, loaded: one wake head, "hey jarvis".
pub fn models() -> OwwModels {
    OwwModels::from_bytes(&GRAPHS).expect("load the pinned openWakeWord graphs")
}

/// The pinned graphs with the embedding graph loaded in the wake head's
/// place: loading takes it, as a wake head's shape is not checked at load,
/// and the first chunk the head runs on fails inference.
pub fn models_with_a_broken_wake_head() -> OwwModels {
    OwwModels::from_bytes(&OwwGraphs {
        wake_head: GRAPHS.embedding,
        ..GRAPHS
    })
    .expect("load the pinned graphs with the embedding graph as the wake head")
}

/// The test phrase as recorded: mono S16 at [`OWW_SAMPLE_RATE_HZ`]. A fixture
/// of another shape fails here and is never scored.
pub fn phrase_s16() -> &'static [i16] {
    static PHRASE: OnceLock<Vec<i16>> = OnceLock::new();
    PHRASE.get_or_init(|| {
        let mut reader = hound::WavReader::new(Cursor::new(PHRASE_WAV)).expect("read the phrase");
        let spec = reader.spec();
        assert_eq!(spec.channels, 1, "the phrase must be mono");
        assert_eq!(
            spec.sample_rate, OWW_SAMPLE_RATE_HZ,
            "the phrase must be at the scorer's rate"
        );
        assert_eq!(spec.bits_per_sample, 16, "the phrase must be S16");
        assert_eq!(
            spec.sample_format,
            hound::SampleFormat::Int,
            "the phrase must be S16"
        );
        reader
            .samples::<i16>()
            .map(|s| s.expect("a sample of the phrase"))
            .collect()
    })
}

/// The test phrase at full scale 1, as the capture's block conversion
/// scales S16: [`phrase_s16`] through `InputBlock::to_planar_f32`.
pub fn phrase_f32() -> &'static [f32] {
    static PHRASE: OnceLock<Vec<f32>> = OnceLock::new();
    PHRASE.get_or_init(|| {
        let bytes: Vec<u8> = phrase_s16().iter().flat_map(|s| s.to_le_bytes()).collect();
        let roles = [ChannelRole::Microphone { index: 0 }];
        let spec = StreamSpec::new(OWW_SAMPLE_RATE_HZ, SampleFormat::S16Le, &roles)
            .expect("a mono S16 spec");
        let block = InputBlock::new(spec, 0, &bytes).expect("the phrase as one block");
        let mut out = vec![0.0; block.frames()];
        block
            .to_planar_f32(&mut [&mut out])
            .expect("convert the phrase");
        out
    })
}

/// The test phrase as a plane wave across two microphones: `frames` frames
/// of three channels interleaved, in the order reference, microphone 0,
/// microphone 1. The reference is silent; microphone 1 carries
/// [`phrase_s16`] from frame `before` and microphone 0 the same from frame
/// `before + across`; every other sample is silence.
///
/// Panics if `frames` does not hold the phrase on both microphones.
///
/// **Clocks:** the frames are of no stream; placing frame 0 at an index of a
/// clock is the caller's.
pub fn phrase_across_two_mics(before: usize, across: usize, frames: usize) -> Vec<i16> {
    let phrase = phrase_s16();
    assert!(
        before + across + phrase.len() <= frames,
        "{frames} frames do not hold the phrase from frame {before} plus {across}"
    );
    let sample = |mic_at: usize, i: usize| -> i16 {
        i.checked_sub(mic_at)
            .and_then(|k| phrase.get(k).copied())
            .unwrap_or(0)
    };
    (0..frames)
        .flat_map(|i| [0, sample(before + across, i), sample(before, i)])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plane_wave_carries_the_phrase_on_both_microphones_apart() {
        let phrase = phrase_s16();
        let (before, across) = (5, 2);
        let frames = before + across + phrase.len() + 3;
        let wave = phrase_across_two_mics(before, across, frames);
        assert_eq!(wave.len(), 3 * frames);
        let channel = |c: usize| -> Vec<i16> { wave.iter().skip(c).step_by(3).copied().collect() };
        assert!(channel(0).iter().all(|&s| s == 0));
        let mic1 = channel(2);
        assert!(mic1[..before].iter().all(|&s| s == 0));
        assert_eq!(&mic1[before..before + phrase.len()], phrase);
        assert!(mic1[before + phrase.len()..].iter().all(|&s| s == 0));
        let mic0 = channel(1);
        assert!(mic0[..before + across].iter().all(|&s| s == 0));
        assert_eq!(
            &mic0[before + across..before + across + phrase.len()],
            phrase
        );
        assert!(
            mic0[before + across + phrase.len()..]
                .iter()
                .all(|&s| s == 0)
        );
    }

    #[test]
    #[should_panic(expected = "do not hold the phrase")]
    fn a_plane_wave_too_short_for_the_phrase_panics() {
        phrase_across_two_mics(5, 2, phrase_s16().len() + 6);
    }

    #[test]
    fn the_phrase_converts_at_the_s16_scale() {
        let s16 = phrase_s16();
        let f32 = phrase_f32();
        assert!(!s16.is_empty());
        assert_eq!(s16.len(), f32.len());
        for (&s, &x) in s16.iter().zip(f32) {
            assert_eq!(x, f32::from(s) / 32_768.0);
        }
    }

    #[test]
    fn the_graphs_load() {
        models();
    }
}
