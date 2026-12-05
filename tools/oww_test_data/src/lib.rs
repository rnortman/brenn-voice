//! openWakeWord's pinned graphs, from `//sansio/openwakeword_graphs`, and the
//! test clips: the "Hey Jarvis" phrase, the "What time is it?" command, and
//! the "Alexa" and "Hey Mycroft" clips of the two other pinned heads, for
//! tests that score audio.
//!
//! **Clocks:** the clips are frames of no stream; their samples are in the
//! order they were recorded at [`OWW_SAMPLE_RATE_HZ`], and placing them at an
//! index of a clock is the caller's.

use std::io::Cursor;
use std::sync::OnceLock;

use audio_input::{ChannelRole, InputBlock, SampleFormat, StreamSpec};
use openwakeword::{OWW_SAMPLE_RATE_HZ, OwwGraphs, OwwModels};

const PHRASE_WAV: &[u8] = include_bytes!(env!("WAKE_PHRASE_WAV"));
const ALEXA_WAV: &[u8] = include_bytes!(env!("ALEXA_WAV"));
const HEY_MYCROFT_WAV: &[u8] = include_bytes!(env!("HEY_MYCROFT_WAV"));

/// The pinned graphs, loaded: one wake head, `hey_jarvis`.
pub fn models() -> OwwModels {
    models_of(&["hey_jarvis"])
}

/// The pinned front and the pinned heads named in `heads`, in that order.
/// Panics on a name that is no pinned head.
pub fn models_of(heads: &[&str]) -> OwwModels {
    openwakeword_graphs::models(heads)
        .unwrap_or_else(|e| panic!("load the pinned openWakeWord graphs: {e}"))
}

/// The pinned front with the embedding graph loaded as the one wake head:
/// loading takes it, as a wake head's shape is not checked at load, and the
/// first chunk the head runs on fails inference.
pub fn models_with_a_broken_wake_head() -> OwwModels {
    OwwModels::from_bytes(&OwwGraphs {
        melspectrogram: openwakeword_graphs::MELSPECTROGRAM,
        embedding: openwakeword_graphs::EMBEDDING,
        wake_heads: &[openwakeword_graphs::EMBEDDING],
    })
    .expect("load the pinned graphs with the embedding graph as the wake head")
}

const COMMAND_WAV: &[u8] = include_bytes!(env!("COMMAND_PHRASE_WAV"));

/// The "Alexa" clip as recorded: mono S16 at [`OWW_SAMPLE_RATE_HZ`].
pub fn alexa_s16() -> &'static [i16] {
    static CLIP: OnceLock<Vec<i16>> = OnceLock::new();
    CLIP.get_or_init(|| read_s16(ALEXA_WAV, "the Alexa clip"))
}

/// The "Hey Mycroft" clip as recorded: mono S16 at [`OWW_SAMPLE_RATE_HZ`].
pub fn hey_mycroft_s16() -> &'static [i16] {
    static CLIP: OnceLock<Vec<i16>> = OnceLock::new();
    CLIP.get_or_init(|| read_s16(HEY_MYCROFT_WAV, "the Hey Mycroft clip"))
}

/// The command's audible end: one past the last frame of [`command_s16`]
/// whose sample has a magnitude of 100 or more. What follows it is the
/// synthesiser's floor. Frames of the clip, of no stream.
pub const COMMAND_AUDIBLE_END: usize = 15_631;

/// The test phrase as recorded: mono S16 at [`OWW_SAMPLE_RATE_HZ`]. A fixture
/// of another shape fails here and is never scored.
pub fn phrase_s16() -> &'static [i16] {
    static PHRASE: OnceLock<Vec<i16>> = OnceLock::new();
    PHRASE.get_or_init(|| read_s16(PHRASE_WAV, "the phrase"))
}

/// The test command, "What time is it?", as recorded: mono S16 at
/// [`OWW_SAMPLE_RATE_HZ`]. A fixture of another shape fails here and is never
/// scored.
pub fn command_s16() -> &'static [i16] {
    static COMMAND: OnceLock<Vec<i16>> = OnceLock::new();
    COMMAND.get_or_init(|| read_s16(COMMAND_WAV, "the command"))
}

/// The samples of `wav`, which must be mono S16 at [`OWW_SAMPLE_RATE_HZ`];
/// `what` names it in a failure.
fn read_s16(wav: &[u8], what: &str) -> Vec<i16> {
    let mut reader =
        hound::WavReader::new(Cursor::new(wav)).unwrap_or_else(|e| panic!("read {what}: {e}"));
    let spec = reader.spec();
    assert_eq!(spec.channels, 1, "{what} must be mono");
    assert_eq!(
        spec.sample_rate, OWW_SAMPLE_RATE_HZ,
        "{what} must be at the scorer's rate"
    );
    assert_eq!(spec.bits_per_sample, 16, "{what} must be S16");
    assert_eq!(
        spec.sample_format,
        hound::SampleFormat::Int,
        "{what} must be S16"
    );
    reader
        .samples::<i16>()
        .map(|s| s.unwrap_or_else(|e| panic!("a sample of {what}: {e}")))
        .collect()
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
    across_two_mics(&[(before, phrase_s16())], across, frames)
}

/// Clips as one plane wave across two microphones: `frames` frames of three
/// channels interleaved, in the order reference, microphone 0, microphone 1.
/// The reference is silent; microphone 1 carries each `(at, clip)` of
/// `placed` from frame `at`, and microphone 0 the same from frame
/// `at + across`; every other sample is silence. Where two clips overlap,
/// the later in `placed` is heard.
///
/// Panics if `frames` does not hold every clip on both microphones.
///
/// **Clocks:** the frames are of no stream; placing frame 0 at an index of a
/// clock is the caller's.
pub fn across_two_mics(placed: &[(usize, &[i16])], across: usize, frames: usize) -> Vec<i16> {
    let mut mic1 = vec![0i16; frames];
    for &(at, clip) in placed {
        assert!(
            at + across + clip.len() <= frames,
            "{frames} frames do not hold a clip from frame {at} plus {across}"
        );
        mic1[at..at + clip.len()].copy_from_slice(clip);
    }
    (0..frames)
        .flat_map(|i| {
            let mic0 = i.checked_sub(across).map_or(0, |k| mic1[k]);
            [0, mic0, mic1[i]]
        })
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
    fn the_plane_wave_carries_each_clip_where_it_is_placed() {
        let (first, second): (&[i16], &[i16]) = (&[1, 2, 3], &[4, 5]);
        let wave = across_two_mics(&[(1, first), (6, second)], 2, 10);
        assert_eq!(wave.len(), 30);
        let channel = |c: usize| -> Vec<i16> { wave.iter().skip(c).step_by(3).copied().collect() };
        assert_eq!(channel(0), [0; 10]);
        assert_eq!(channel(2), [0, 1, 2, 3, 0, 0, 4, 5, 0, 0]);
        assert_eq!(channel(1), [0, 0, 0, 1, 2, 3, 0, 0, 4, 5]);
    }

    #[test]
    #[should_panic(expected = "do not hold a clip")]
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
    fn the_command_is_the_committed_clip() {
        assert_eq!(command_s16().len(), 17_408);
        assert_ne!(command_s16(), phrase_s16());
        let command = command_s16();
        assert!(
            command[COMMAND_AUDIBLE_END..]
                .iter()
                .all(|s| s.unsigned_abs() < 100)
        );
        assert!(command[COMMAND_AUDIBLE_END - 1].unsigned_abs() >= 100);
    }

    #[test]
    fn the_graphs_load() {
        assert_eq!(models().heads(), 1);
        assert_eq!(models_of(&["alexa", "hey_mycroft"]).heads(), 2);
    }

    #[test]
    fn the_two_head_clips_are_the_committed_clips() {
        assert_eq!(alexa_s16().len(), 13_653);
        assert_eq!(hey_mycroft_s16().len(), 15_360);
    }
}
