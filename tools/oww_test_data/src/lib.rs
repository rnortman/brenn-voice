//! openWakeWord's pinned graphs, the front from `//sansio/openwakeword_graphs`
//! and three heads compiled in here, and the test clips: the "Hey Jarvis"
//! phrase, the "What time is it?" command, and the "Alexa" and "Hey Mycroft"
//! clips of the two other pinned heads, for tests that score audio.
//!
//! A pinned head is named by the name of its release file without the
//! version: `alexa`, `hey_jarvis`, `hey_mycroft`. [`head_path`] gives one as
//! a file, for a test whose statement or command line names a head's path.
//!
//! **Clocks:** the clips are frames of no stream; their samples are in the
//! order they were recorded at [`OWW_SAMPLE_RATE_HZ`], and placing them at an
//! index of a clock is the caller's.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use audio_input::{ChannelRole, InputBlock, SampleFormat, StreamSpec};
use openwakeword::{OWW_SAMPLE_RATE_HZ, OwwHeads};
use openwakeword_embeddings::{FrontGraphs, OwwFront};

const PHRASE_WAV: &[u8] = include_bytes!(env!("WAKE_PHRASE_WAV"));
const ALEXA_WAV: &[u8] = include_bytes!(env!("ALEXA_WAV"));
const HEY_MYCROFT_WAV: &[u8] = include_bytes!(env!("HEY_MYCROFT_WAV"));

/// Each pinned head's name, release file name and bytes, in the order of
/// their names.
const PINNED: [(&str, &str, &[u8]); 3] = [
    (
        "alexa",
        "alexa_v0.1.onnx",
        include_bytes!(env!("OWW_ALEXA")),
    ),
    (
        "hey_jarvis",
        "hey_jarvis_v0.1.onnx",
        include_bytes!(env!("OWW_HEY_JARVIS")),
    ),
    (
        "hey_mycroft",
        "hey_mycroft_v0.1.onnx",
        include_bytes!(env!("OWW_HEY_MYCROFT")),
    ),
];

/// The names of the pinned heads, in the order of their names.
pub const HEADS: [&str; 3] = [PINNED[0].0, PINNED[1].0, PINNED[2].0];

/// The pinned head called `name`: its release file name and bytes. Panics on
/// a name that is no pinned head.
fn pinned(name: &str) -> (&'static str, &'static [u8]) {
    PINNED
        .iter()
        .find(|(pinned, _, _)| *pinned == name)
        .map(|&(_, file, bytes)| (file, bytes))
        .unwrap_or_else(|| panic!("{name:?} is no pinned head; the pinned heads are {HEADS:?}"))
}

/// The bytes of the pinned head called `name`. Panics on a name that is no
/// pinned head.
fn head(name: &str) -> &'static [u8] {
    pinned(name).1
}

/// The pinned front and one wake head, `hey_jarvis`, loaded over its seed.
pub fn models() -> (OwwFront, OwwHeads) {
    models_of(&["hey_jarvis"])
}

/// The pinned front and the pinned heads named in `heads`, in that order,
/// loaded over the front's seed. Panics on a name that is no pinned head.
pub fn models_of(heads: &[&str]) -> (OwwFront, OwwHeads) {
    let bytes: Vec<&[u8]> = heads.iter().map(|&name| head(name)).collect();
    over_the_pinned_front(&bytes)
}

/// The pinned front with two wake heads over its seed: `hey_jarvis`, of a
/// window of 16, and then `oww_test_graphs::A_HEAD_OF_22`, of a window of 22,
/// whose score is the sum of the oldest embedding of its window.
pub fn models_beside_a_head_of_22() -> (OwwFront, OwwHeads) {
    over_the_pinned_front(&[head("hey_jarvis"), oww_test_graphs::A_HEAD_OF_22])
}

/// The pinned front with two wake heads over its seed: `hey_jarvis`, of a
/// window of 16, and then `oww_test_graphs::A_HEAD_OF_48`, of a window of 48,
/// held after a start or a reset until chunk 7, whose score is the sum of
/// the oldest embedding of its window.
pub fn models_beside_a_head_of_48() -> (OwwFront, OwwHeads) {
    over_the_pinned_front(&[head("hey_jarvis"), oww_test_graphs::A_HEAD_OF_48])
}

/// The pinned front with one wake head that takes the window and answers one
/// value that is never a number, `oww_test_graphs::A_HEAD_ANSWERING_NO_NUMBER`:
/// they load, run the five warm-up chunks, and every score fails with
/// `OwwError::NonFiniteScore`.
pub fn models_failing_at_the_first_score() -> (OwwFront, OwwHeads) {
    over_the_pinned_front(&[oww_test_graphs::A_HEAD_ANSWERING_NO_NUMBER])
}

/// The pinned front and `heads` loaded over its seed. Panics on a front or a
/// head that does not load.
fn over_the_pinned_front(heads: &[&[u8]]) -> (OwwFront, OwwHeads) {
    let front = OwwFront::from_bytes(&FrontGraphs {
        melspectrogram: openwakeword_graphs::MELSPECTROGRAM,
        embedding: openwakeword_graphs::EMBEDDING,
    })
    .unwrap_or_else(|e| panic!("load the pinned openWakeWord front: {e}"));
    let heads = OwwHeads::from_bytes(heads, front.seed())
        .unwrap_or_else(|e| panic!("load the openWakeWord wake heads: {e}"));
    (front, heads)
}

/// The pinned head called `name` as a file, under its release file's name,
/// in a directory this test binary makes once and keeps until it exits. The
/// file is written the first time it is asked for, and every call gives the
/// same path, good for the whole of any test and from any thread. No test
/// writes to that directory: a test that needs a file to replace or break
/// makes its own. Panics on a name that is no pinned head.
pub fn head_path(name: &str) -> PathBuf {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    static WRITTEN: OnceLock<Mutex<HashMap<&'static str, PathBuf>>> = OnceLock::new();
    let (file, bytes) = pinned(name);
    let dir = DIR.get_or_init(|| {
        tempfile::tempdir().unwrap_or_else(|e| panic!("make a directory for the heads: {e}"))
    });
    let mut written = WRITTEN
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    written
        .entry(file)
        .or_insert_with(|| {
            let path = dir.path().join(file);
            std::fs::write(&path, bytes)
                .unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
            path
        })
        .clone()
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
        assert_eq!(models().1.heads(), 1);
        assert_eq!(models_of(&["alexa", "hey_mycroft"]).1.heads(), 2);
        assert_eq!(models_failing_at_the_first_score().1.heads(), 1);
    }

    #[test]
    fn each_name_gives_its_own_head() {
        let bytes: Vec<_> = HEADS.iter().map(|&name| head(name)).collect();
        for (i, a) in bytes.iter().enumerate() {
            for b in &bytes[i + 1..] {
                assert_ne!(a, b);
            }
            assert_ne!(*a, openwakeword_graphs::MELSPECTROGRAM);
            assert_ne!(*a, openwakeword_graphs::EMBEDDING);
        }
        assert_eq!(head("alexa").len(), 854_246);
        assert_eq!(head("hey_mycroft").len(), 857_691);
    }

    #[test]
    fn a_head_s_path_is_a_file_of_its_bytes_and_the_same_on_every_call() {
        for (name, file, bytes) in PINNED {
            let path = head_path(name);
            assert_eq!(path.file_name().unwrap(), file);
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "{name}");
            assert_eq!(head_path(name), path, "{name} asked again");
        }
        assert_eq!(
            head_path("alexa").parent(),
            head_path("hey_mycroft").parent(),
            "one directory"
        );
    }

    #[test]
    #[should_panic(expected = "is no pinned head")]
    fn a_path_for_a_name_that_is_no_pinned_head_panics() {
        head_path("timer");
    }

    #[test]
    #[should_panic(expected = "is no pinned head")]
    fn models_of_a_name_that_is_no_pinned_head_panics() {
        models_of(&["hey_jarvis", "Hey Jarvis"]);
    }

    #[test]
    fn the_two_head_clips_are_the_committed_clips() {
        assert_eq!(alexa_s16().len(), 13_653);
        assert_eq!(hey_mycroft_s16().len(), 15_360);
    }
}
