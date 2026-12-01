//! Silero VAD: a speech-versus-non-speech classifier over 16 kHz mono audio.
//!
//! The caller hands over the model as bytes ([`SileroModel::from_bytes`]) and
//! audio as 512-sample chunks of 16-bit samples ([`SileroVad::push`]), and gets
//! back P(speech) for each chunk. The library opens no file, device or socket.
//!
//! The model and the recurrent state are separate. A [`SileroModel`] holds the
//! ONNX Runtime session and carries no per-stream state, so one model can serve
//! any number of streams, driven one call at a time. A [`SileroVad`] holds one
//! stream's recurrent state and carried context.
//!
//! The model's invocation contract has one trap worth stating up front: it is
//! fed [`SILERO_CONTEXT`] + [`SILERO_CHUNK`] = 576 samples per step, not the 512
//! it advances by. Fed the bare chunk, it scores speech at P≈0.003, confidently
//! and stably wrong, and nothing complains, because the graph's `input` dims are
//! dynamic. [`SileroVad::push`] does the carrying; a caller only ever passes
//! 512 new samples.
//!
//! Inference allocates on every chunk and runs a model runtime: this is not
//! front-end code that can run on a microcontroller.
//!
//! # Clocks
//!
//! A chunk carries no index, stream key or stamp: consecutive chunks pushed
//! into one [`SileroVad`] are taken as consecutive frames of one stream on
//! one clock, at a nominal 16 kHz, which the caller checks. The library
//! reads no clock and no rate. [`SileroVad::reset`] is its discontinuity
//! operation, for any frames it will not be given: a loss of known length, a
//! break of the clock or a new epoch alike.

use ort::session::{Session, builder::GraphOptimizationLevel};
use ort::value::Tensor;

/// Audio samples per Silero chunk (32 ms at a nominal 16 kHz), frames of the
/// stream's clock. This is the *hop*: the
/// caller feeds exactly this many new samples per step; other lengths are an
/// error.
pub const SILERO_CHUNK: usize = 512;
/// Samples of the previous chunk carried in front of the current one. The
/// model is fed `SILERO_CONTEXT + SILERO_CHUNK` samples per step even though it
/// advances by `SILERO_CHUNK`; without the carried context it scores speech as
/// confident non-speech. The graph's `input` dims are dynamic, so a
/// context-less tensor is accepted silently rather than rejected. A count of
/// frames of the stream's clock.
pub const SILERO_CONTEXT: usize = 64;
/// Audio sample rate the model is fed, in Hz: the nominal rate the stream's
/// clock must have. The library cannot see the stream's rate; the caller
/// checks it.
pub const SILERO_SAMPLE_RATE: i64 = 16_000;
/// Flattened length of the recurrent state tensor (`[2, 1, 128]`).
pub const SILERO_STATE_LEN: usize = 2 * 128;

/// A failure of the Silero VAD model: loading it, running it, or a non-finite
/// score from it.
#[derive(Debug, thiserror::Error)]
pub enum SileroError {
    /// The model bytes could not be loaded into an ONNX Runtime session. The
    /// library is never told where the bytes came from; naming the source is
    /// the job of the code that read them.
    #[error("failed to load the Silero VAD model: {detail}")]
    Load { detail: String },
    /// Inference failed, or the input or an output had an unexpected shape.
    #[error("Silero VAD inference failed: {0}")]
    Inference(String),
    /// The model produced a non-finite (e.g. NaN) score, reported as an error
    /// rather than left to compare false against a threshold.
    #[error("the Silero VAD model produced a non-finite score")]
    NonFiniteScore,
}

/// The Silero VAD ONNX Runtime session. Holds no per-stream state: the
/// recurrent state lives in [`SileroVad`], so one `SileroModel` serves every
/// stream its owner drives through it.
pub struct SileroModel {
    session: Session,
}

impl SileroModel {
    /// Load the model from the bytes of its ONNX graph. Fails with
    /// [`SileroError::Load`] carrying ONNX Runtime's reason; bytes that are not
    /// a loadable graph are an error, never a model that answers wrongly.
    pub fn from_bytes(bytes: &[u8]) -> Result<SileroModel, SileroError> {
        Ok(SileroModel {
            session: load_session(bytes)?,
        })
    }

    /// Run one `SILERO_CONTEXT + SILERO_CHUNK` sample buffer through the model
    /// given the current recurrent state, returning `(P(speech), next_state)`.
    /// The caller stores `next_state` back into its [`SileroVad`].
    fn run(&mut self, samples: &[f32], state: &[f32]) -> Result<(f32, Vec<f32>), SileroError> {
        let input = Tensor::from_array((
            vec![1_i64, (SILERO_CONTEXT + SILERO_CHUNK) as i64],
            samples.to_vec(),
        ))
        .map_err(|e| inference("input", e))?;
        let state_tensor = Tensor::from_array((vec![2_i64, 1, 128], state.to_vec()))
            .map_err(|e| inference("state", e))?;
        let sr = Tensor::from_array((Vec::<i64>::new(), vec![SILERO_SAMPLE_RATE]))
            .map_err(|e| inference("sr", e))?;

        let outputs = self
            .session
            .run(ort::inputs!["input" => input, "state" => state_tensor, "sr" => sr])
            .map_err(|e| inference("run", e))?;

        // Fallible name lookup: `Index` panics on a missing output name (a model
        // whose outputs are named differently). Fail closed to an inference
        // error instead.
        let (_shape, prob) = outputs
            .get("output")
            .ok_or_else(|| inference("output", "model has no output named `output`"))?
            .try_extract_tensor::<f32>()
            .map_err(|e| inference("output", e))?;
        let Some(&p) = prob.first() else {
            return Err(inference(
                "output",
                "model produced an empty probability tensor",
            ));
        };
        if !p.is_finite() {
            return Err(SileroError::NonFiniteScore);
        }

        let (_shape, next) = outputs
            .get("stateN")
            .ok_or_else(|| inference("stateN", "model has no output named `stateN`"))?
            .try_extract_tensor::<f32>()
            .map_err(|e| inference("stateN", e))?;
        if next.len() != SILERO_STATE_LEN {
            return Err(inference(
                "stateN",
                format!(
                    "state tensor length {} is not the expected {SILERO_STATE_LEN}",
                    next.len()
                ),
            ));
        }
        Ok((p, next.to_vec()))
    }
}

/// One stream's Silero recurrent state. Cold-starts from zeros; drive it with
/// [`push`](SileroVad::push) as 512-sample chunks arrive and
/// [`reset`](SileroVad::reset) on a discontinuity in the stream, so
/// classification never carries state across a hole.
pub struct SileroVad {
    state: Vec<f32>,
    /// Trailing [`SILERO_CONTEXT`] samples of the previous chunk, prepended to
    /// the next one. Zeros at cold start.
    context: Vec<f32>,
}

impl Default for SileroVad {
    fn default() -> SileroVad {
        SileroVad::new()
    }
}

impl SileroVad {
    /// A fresh classifier with zeroed recurrent state and context.
    pub fn new() -> SileroVad {
        SileroVad {
            state: vec![0.0; SILERO_STATE_LEN],
            context: vec![0.0; SILERO_CONTEXT],
        }
    }

    /// Clear the recurrent state and the carried context back to cold-start.
    /// For a discontinuity in the stream: the context is audio from before the
    /// hole, so carrying it across would prepend unrelated samples to the first
    /// chunk after it.
    ///
    /// The discontinuity operation, for any frames the classifier will not be
    /// given: a loss of known length, a break of the stream's clock, or a new
    /// epoch. It takes no index and returns nothing.
    pub fn reset(&mut self) {
        self.state.iter_mut().for_each(|s| *s = 0.0);
        self.context.iter_mut().for_each(|s| *s = 0.0);
    }

    /// Classify one 512-sample chunk, advancing the recurrent state, and return
    /// P(speech). The chunk must be exactly [`SILERO_CHUNK`] samples; a shorter
    /// tail is the caller's to zero-pad. Samples are normalized to `[-1, 1]`
    /// and the previous chunk's trailing [`SILERO_CONTEXT`] samples are
    /// prepended before inference: the model reads
    /// `SILERO_CONTEXT + SILERO_CHUNK` samples per step while advancing by
    /// `SILERO_CHUNK`.
    ///
    /// The chunk carries no index: it is taken as the frames of one stream's
    /// clock directly after the previous chunk pushed, with none lost
    /// between, unless [`reset`](Self::reset) was called.
    pub fn push(&mut self, model: &mut SileroModel, chunk: &[i16]) -> Result<f32, SileroError> {
        if chunk.len() != SILERO_CHUNK {
            return Err(inference(
                "input",
                format!(
                    "chunk length {} is not the required {SILERO_CHUNK} samples",
                    chunk.len()
                ),
            ));
        }
        let mut samples: Vec<f32> = Vec::with_capacity(SILERO_CONTEXT + SILERO_CHUNK);
        samples.extend_from_slice(&self.context);
        samples.extend(chunk.iter().map(|&s| f32::from(s) / 32_768.0));

        let (p, next) = model.run(&samples, &self.state)?;
        self.state = next;
        // Carry this chunk's tail; an inference failure above leaves the context
        // untouched alongside the state, so the pair stays consistent.
        self.context
            .copy_from_slice(&samples[samples.len() - SILERO_CONTEXT..]);
        Ok(p)
    }
}

/// Load an ONNX graph into a single-threaded CPU session (graph optimisation
/// level 3, one intra-op thread, ONNX Runtime's default CPU execution
/// provider), mapping any failure to [`SileroError::Load`].
fn load_session(bytes: &[u8]) -> Result<Session, SileroError> {
    let load = |detail: String| SileroError::Load { detail };
    Session::builder()
        .map_err(|e| load(e.to_string()))?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| load(e.to_string()))?
        .with_intra_threads(1)
        .map_err(|e| load(e.to_string()))?
        .commit_from_memory(bytes)
        .map_err(|e| load(e.to_string()))
}

/// Map a runtime `ort` failure, or an unexpected input or output shape, to
/// [`SileroError::Inference`], tagged with the stage that produced it. A shape
/// surprise fails closed rather than panicking.
fn inference(stage: &str, e: impl std::fmt::Display) -> SileroError {
    SileroError::Inference(format!("silero {stage}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The committed graph, `model/silero_vad.onnx`.
    const MODEL: &[u8] = include_bytes!("../model/silero_vad.onnx");
    /// The committed 16 kHz mono 16-bit synthetic speech clip,
    /// `testdata/wake-phrase.wav`.
    const WAKE_PHRASE_WAV: &[u8] = include_bytes!("../testdata/wake-phrase.wav");

    // TODO(silero-onset-predicate-from-endpointer): an utterance endpointer owns
    // these two values; when one is in this repository, the speech test reads
    // them from its default configuration and these constants go.
    /// P(speech) at or above which a chunk counts towards the onset of speech.
    const ONSET_THRESH: f32 = 0.5;
    /// Consecutive chunks at or above [`ONSET_THRESH`] that make an onset.
    const ONSET_CHUNKS: usize = 3;

    /// The onset predicate the speech test holds the model to: `ONSET_CHUNKS`
    /// consecutive chunks at or above `ONSET_THRESH`.
    fn onset_predicate() -> (f32, usize) {
        (ONSET_THRESH, ONSET_CHUNKS)
    }

    /// The identity of the committed graph: the sha256 and byte count
    /// `model/README.md` records for the upstream commit these bytes were
    /// fetched at.
    const GRAPH_SHA256: &str = "1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3";
    const GRAPH_BYTES: usize = 2_327_524;

    /// The committed file is the graph the README names, byte for byte.
    ///
    /// Upstream ships successive graphs at one path and its tags carry different
    /// bytes there, so a re-fetch by version name can land a neighbouring model
    /// that loads, runs, and answers plausibly: the behavioural tests below are
    /// thresholds on synthetic audio, and a graph with the same I/O signature
    /// would plausibly clear all of them. This is the only check that names the
    /// bytes, and the symptom it stands in front of is degraded speech
    /// detection nobody attributes to the model.
    #[test]
    fn the_committed_graph_is_the_pinned_bytes() {
        use sha2::{Digest, Sha256};

        /// What a mismatch means and what to do about it. The README's paragraph,
        /// said where the assertion fires.
        const REMEDY: &str = "re-fetch by commit, not by version name — \
                              sansio/silero_vad/model/README.md carries the commit and this hash";

        assert_eq!(
            MODEL.len(),
            GRAPH_BYTES,
            "the committed graph is {} bytes, not the pinned {GRAPH_BYTES}: {REMEDY}",
            MODEL.len()
        );
        let hex: String = Sha256::digest(MODEL)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(
            hex, GRAPH_SHA256,
            "the committed graph hashes {hex}: {REMEDY}"
        );
    }

    fn test_model() -> SileroModel {
        SileroModel::from_bytes(MODEL).expect("load committed silero model")
    }

    /// The committed speech clip as PCM. The format assertions fail loudly on a
    /// mis-encoded fixture rather than scoring garbage.
    fn wake_phrase_pcm() -> Vec<i16> {
        let mut reader = hound::WavReader::new(WAKE_PHRASE_WAV).expect("parse wake-phrase fixture");
        let spec = reader.spec();
        assert_eq!(spec.channels, 1, "fixture must be mono");
        assert_eq!(
            i64::from(spec.sample_rate),
            SILERO_SAMPLE_RATE,
            "fixture must be at the model's sample rate"
        );
        assert_eq!(spec.bits_per_sample, 16, "fixture must be S16");
        reader.samples::<i16>().map(|s| s.unwrap()).collect()
    }

    /// A 440 Hz sine at speech-band amplitude — deterministic, no fixture, and
    /// enough tonal energy to distinguish from digital silence.
    fn tone(chunks: usize) -> Vec<i16> {
        let n = chunks * SILERO_CHUNK;
        (0..n)
            .map(|i| {
                let t = i as f32 / SILERO_SAMPLE_RATE as f32;
                (8000.0 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()) as i16
            })
            .collect()
    }

    /// Round-trip pins the model's I/O contract against the committed file:
    /// `push` returns a finite probability in `[0, 1]` and advances the recurrent
    /// state (a shape or name mismatch surfaces here as a load/inference error,
    /// not a silent wrong answer).
    #[test]
    fn push_returns_probability_and_advances_state() {
        let mut model = test_model();
        let mut vad = SileroVad::new();
        let audio = tone(10);
        let before = vad.state.clone();
        for chunk in audio.chunks(SILERO_CHUNK) {
            let p = vad.push(&mut model, chunk).unwrap();
            assert!(p.is_finite(), "P(speech) must be finite, got {p}");
            assert!((0.0..=1.0).contains(&p), "P(speech) {p} out of range");
        }
        assert_ne!(vad.state, before, "recurrent state must advance");
    }

    /// Silence classifies well below any reasonable onset threshold — the model
    /// is doing real speech discrimination, not returning a constant.
    #[test]
    fn silence_scores_low() {
        let mut model = test_model();
        let mut vad = SileroVad::new();
        let mut last = 1.0;
        for chunk in vec![0_i16; 10 * SILERO_CHUNK].chunks(SILERO_CHUNK) {
            last = vad.push(&mut model, chunk).unwrap();
        }
        assert!(last < 0.5, "digital silence should score low, got {last}");
    }

    /// Speech scores high, and not only once: the onset predicate is not "P
    /// peaks above threshold once" but "`onset_chunks` consecutive chunks clear
    /// `onset_thresh`", so that is what this asserts — a model-file swap or a
    /// preprocessing regression (the `/32_768.0` normalization in `push`) fails
    /// here rather than as speech that is never detected. Paired with
    /// `silence_scores_low`, the two pin the discrimination in both directions.
    #[test]
    fn speech_scores_high_enough_to_onset() {
        let (thresh, onset_chunks) = onset_predicate();
        let mut model = test_model();
        let mut vad = SileroVad::new();
        // Whole chunks only; the clip's sub-chunk tail is dropped.
        let pcm = wake_phrase_pcm();
        let scores: Vec<f32> = pcm
            .as_chunks::<SILERO_CHUNK>()
            .0
            .iter()
            .map(|chunk| vad.push(&mut model, chunk).unwrap())
            .collect();

        let max = scores.iter().copied().fold(f32::MIN, f32::max);
        assert!(
            max >= thresh,
            "speech must reach the onset threshold: max P {max} < {thresh}\nscores: {scores:?}"
        );

        let run = scores
            .split(|&p| p < thresh)
            .map(<[f32]>::len)
            .max()
            .unwrap_or(0);
        assert!(
            run >= onset_chunks,
            "speech must hold above the onset threshold for {onset_chunks} consecutive \
             chunks (the onset predicate); longest run was {run}\n\
             scores: {scores:?}"
        );
    }

    /// The normalized trailing [`SILERO_CONTEXT`] samples of `chunk` — what the
    /// next step must prepend.
    fn normalized_tail(chunk: &[i16]) -> Vec<f32> {
        chunk[SILERO_CHUNK - SILERO_CONTEXT..]
            .iter()
            .map(|&s| f32::from(s) / 32_768.0)
            .collect()
    }

    /// The context is the *previous chunk's tail*. The coarse mutations are
    /// already caught (no context at all fails
    /// `speech_scores_high_enough_to_onset`; a never-populated one fails
    /// `reset_restores_cold_start`), but a mis-offset — the buffer's head, the
    /// chunk's head, a stale tail — leaves both green while feeding the model
    /// misaligned audio. So pin the content directly rather than through a
    /// threshold proxy on one fixture.
    #[test]
    fn context_carries_the_previous_chunks_tail() {
        let mut model = test_model();
        let mut vad = SileroVad::new();
        let audio = tone(2);
        let (first, second) = audio.split_at(SILERO_CHUNK);
        assert_ne!(
            normalized_tail(first),
            normalized_tail(second),
            "the two tails must differ, or tracking cannot be observed"
        );

        vad.push(&mut model, first).unwrap();
        assert_eq!(
            vad.context,
            normalized_tail(first),
            "context is the chunk's trailing {SILERO_CONTEXT} samples, normalized"
        );

        vad.push(&mut model, second).unwrap();
        assert_eq!(
            vad.context,
            normalized_tail(second),
            "and tracks the latest chunk rather than sticking at the first"
        );
    }

    /// `reset` returns the recurrent state *and* the carried context to
    /// cold-start, so a reused classifier scores a stream bit-identically to a
    /// fresh one — neither the state nor the previous chunk's tail bleeds across
    /// a discontinuity. The priming feed is non-silent so both would differ from
    /// zeros if either were left behind.
    #[test]
    fn reset_restores_cold_start() {
        let mut model = test_model();
        let a = tone(3);
        let b = tone(4);

        let mut reused = SileroVad::new();
        for chunk in a.chunks(SILERO_CHUNK) {
            reused.push(&mut model, chunk).unwrap();
        }
        assert_ne!(
            reused.context,
            vec![0.0; SILERO_CONTEXT],
            "priming must leave a non-zero context, or this test proves nothing"
        );
        reused.reset();
        let mut reused_scores = Vec::new();
        for chunk in b.chunks(SILERO_CHUNK) {
            reused_scores.push(reused.push(&mut model, chunk).unwrap());
        }

        let mut fresh = SileroVad::new();
        let mut fresh_scores = Vec::new();
        for chunk in b.chunks(SILERO_CHUNK) {
            fresh_scores.push(fresh.push(&mut model, chunk).unwrap());
        }
        assert_eq!(reused_scores, fresh_scores, "reset must clear all state");
    }

    /// A wrong chunk length is a precise error, never a silent misclassification.
    #[test]
    fn wrong_chunk_length_is_an_error() {
        let mut model = test_model();
        let mut vad = SileroVad::new();
        match vad.push(&mut model, &vec![0; SILERO_CHUNK - 1]) {
            Err(SileroError::Inference(msg)) => assert!(msg.contains("511")),
            other => panic!("expected an inference error, got {other:?}"),
        }
    }

    /// Bytes that are not an ONNX graph are a load error, not a panic and not
    /// a model that loads.
    #[test]
    fn bytes_that_are_no_model_are_a_load_error() {
        match SileroModel::from_bytes(b"this is not an onnx graph") {
            Err(SileroError::Load { .. }) => {}
            Err(other) => panic!("expected a load error, got {other:?}"),
            Ok(_) => panic!("expected load failure for bytes that are no model"),
        }
    }
}
