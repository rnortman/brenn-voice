//! openWakeWord: a streaming wake-word scorer over 16 kHz mono audio.
//!
//! The caller hands over the chain's three ONNX graphs as bytes
//! ([`OwwModels::from_bytes`]) and audio as 16-bit samples of any length
//! ([`OwwStream::push`]), and gets back one score per 1 280-sample chunk once
//! the stream's warm-up has passed, with the warm-up itself reported. Deciding
//! that a score is a wake is a separate step ([`OwwStream::arm`]), given a
//! threshold on every call. The library opens no file, device or socket.
//!
//! Two pieces, split so one set of loaded graphs serves any number of streams
//! while the rolling windows stay per stream:
//!
//! - [`OwwModels`] owns the three ONNX sessions (mel, embedding, wake). Loaded
//!   once. `run` needs `&mut`, so one owner drives them, one stream at a time.
//! - [`OwwStream`] holds one stream's rolling state: the raw-PCM mel lookback,
//!   the persistent 76-frame mel window, the 16-embedding window, the chunk
//!   cursor, and the wake refractory. It borrows the models per step.
//!
//! **Upstream parity is the governing constraint.** Every geometry choice here
//! — the 480-sample raw lookback, the ones-filled mel window, one embedding per
//! 1 280-sample chunk, the noise-seeded embedding history, the five suppressed
//! warm-up chunks — reproduces openWakeWord 0.6.0's `Model.predict` step for
//! step. `python_per_step_scores_regression` in this crate's tests is that
//! parity's pin: per-step scores captured from the Python implementation on the
//! same graphs. Change a constant here and that test is the thing that tells
//! you the front end has drifted.
//!
//! **The framing invariant.** The mel model uses valid framing (window
//! [`MEL_STFT_WINDOW`], hop [`SAMPLES_PER_MEL_FRAME`], no edge padding), so a
//! chunk run over (lookback + chunk) emits a predictable frame count: 5 for the
//! first chunk (empty lookback) and exactly [`EMB_STEP`] = 8 for every chunk
//! after, over a full [`MEL_LOOKBACK_SAMPLES`] lookback. Those 8 frames per
//! chunk are what keep one embedding firing per chunk. The lookback is shorter
//! than the STFT window, so a streamed frame is *not* bit-identical to the same
//! frame from a whole-clip mel pass — it differs by the left context the
//! 480-sample lookback does not carry. That is upstream's behaviour too, and it
//! is why the whole-clip comparison in the tests carries a tolerance.
//!
//! **Cold start.** The mel window cold-starts from [`MEL_COLD_FILL`]; the
//! embedding window is seeded, on the stream's first step, with embeddings the
//! models compute from a fixed clip of low-amplitude noise
//! ([`cold_seed_noise`], [`OwwModels::cold_history`]). The wake head therefore
//! never sees a placeholder embedding — every window it scores is sixteen
//! embeddings of real audio, seed or live. The first [`WARMUP_CHUNKS`] chunks
//! after a start or a reset are not scored at all, which is where upstream
//! zeroes its first five predictions; the first score lands at
//! [`WAKE_READINESS_SAMPLES`].
//!
//! **Input scale.** The mel model is fed the raw 16-bit sample magnitudes as
//! `f32`, not samples normalised to `[-1, 1]`, as openWakeWord does.
//!
//! Inference allocates on every chunk and runs a model runtime: this is not
//! front-end code that can run on a microcontroller.

use std::collections::VecDeque;
use std::fmt;

use ort::session::{Session, builder::GraphOptimizationLevel};
use ort::value::Tensor;

/// The sample rate the graphs take, in Hz. A caller checks its audio against
/// it: the library is given samples and cannot see their rate.
pub const OWW_SAMPLE_RATE_HZ: u32 = 16_000;

/// Mel bins per frame.
const MEL_BINS: usize = 32;
/// Mel frames per embedding-model input window.
const EMB_WINDOW: usize = 76;
/// Dimensions of one embedding.
const EMB_DIM: usize = 96;
/// Embeddings per wake-model input window.
const WAKE_WINDOW: usize = 16;
/// Samples per processing chunk (80 ms at 16 kHz).
const CHUNK: usize = 1280;
/// Mel frames a steady-state chunk appends to the mel window: 8, one per 10 ms
/// hop across an 80 ms chunk. One embedding is produced per processed chunk, so
/// this is the window's advance between successive embeddings.
const EMB_STEP: usize = 8;
/// Audio samples one mel frame advances (10 ms at 16 kHz): the mel model's STFT
/// hop.
const SAMPLES_PER_MEL_FRAME: usize = CHUNK / EMB_STEP;
/// The mel model's STFT window, in samples. Empirically pinned against the
/// pinned graph by `mel_frame_count_matches_model`: `run_mel` uses valid
/// framing, emitting `(n - MEL_STFT_WINDOW) / SAMPLES_PER_MEL_FRAME + 1` frames
/// for `n >= MEL_STFT_WINDOW` and none below. A model change breaks that test.
const MEL_STFT_WINDOW: usize = 640;

/// Raw-PCM samples of lookback prepended to each chunk before the mel pass: 3
/// mel hops, 30 ms. Not a free parameter — openWakeWord 0.6.0 keeps exactly 3
/// hops of raw lookback across chunks, and matching it is what makes our
/// per-step scores equal `Model.predict`'s. It is deliberately *shorter* than
/// [`MEL_STFT_WINDOW`], so the first frames of a chunk see less left context
/// than a whole-clip pass would give them.
const MEL_LOOKBACK_SAMPLES: usize = 3 * SAMPLES_PER_MEL_FRAME;

// `step` appends every frame the mel pass returns, which is only correct while
// the lookback is too short to complete a frame of its own.
const _: () = assert!(MEL_LOOKBACK_SAMPLES < MEL_STFT_WINDOW);

/// Value the persistent mel window is filled with at cold start. Ones, not
/// zeros: openWakeWord 0.6.0 initialises its melspectrogram buffer to ones, and
/// the embedding model is only in distribution for a window shaped like that.
/// A "tidy-up" back to zeros changes every warm-up embedding and silently
/// breaks per-step parity with the Python implementation.
const MEL_COLD_FILL: f32 = 1.0;

/// Samples after a detection during which further detections are suppressed
/// (~2 s at 16 kHz), so one spoken phrase fires once, not repeatedly.
const REFRACTORY_SAMPLES: u64 = 32_000;

/// Samples subtracted from the scoring cursor to place a detection's
/// `wake_end_sample`.
///
/// A step's `end_sample` is the exact end of the last mel frame that step fed:
/// after `N` chunks the window holds `8N - 3` frames, the last of which ends at
/// `(8N - 4) * 160 + 640 = N * 1280`. So `end_sample` is where the *audio the
/// score saw* ends, not where the phrase ends — the wake head goes on climbing
/// for several chunks after the phrase is over (see the tail of
/// `python_per_step_scores_regression`, whose maximum lands past the end of the
/// test phrase).
///
/// The crossing is therefore observed no earlier than the chunk in which it
/// happened, and one chunk is backed off so the position names the start of
/// that chunk rather than its end: audio a caller takes from that position on
/// does not include the chunk whose scoring produced the fire. It is "one
/// chunk", not "80 ms" — the quantity being undone is the step's own
/// granularity, so it tracks `CHUNK`. `first_arm_lands_inside_the_wake_phrase`
/// pins the resulting position against the test phrase.
const WAKE_END_LAG_SAMPLES: u64 = CHUNK as u64;

/// Chunks after a start or a reset whose scores are suppressed. openWakeWord
/// 0.6.0's `Model.predict` zeroes a model's first five predictions after
/// construction or `reset()`; we emit no [`ScoredChunk`] for them at all rather
/// than a fabricated zero, so nothing downstream can mistake a warm-up for a
/// measurement.
const WARMUP_CHUNKS: u64 = 5;

/// The audio a stream must be given after a start or a reset before it
/// produces its first score: the end of the first chunk past the five warm-up
/// chunks, 7 680 samples, 0.48 s at 16 kHz. A stretch of audio shorter than
/// this is never scored.
pub const WAKE_READINESS_SAMPLES: u64 = (WARMUP_CHUNKS + 1) * CHUNK as u64;

/// Samples of noise whose embeddings seed a cold stream's embedding history:
/// 4 s at [`OWW_SAMPLE_RATE_HZ`], openWakeWord 0.6.0's `AudioFeatures.reset`
/// draw.
const COLD_SEED_SAMPLES: usize = 4 * OWW_SAMPLE_RATE_HZ as usize;

/// Amplitude bound of that noise, uniform over `[-COLD_SEED_AMPLITUDE,
/// COLD_SEED_AMPLITUDE)` — upstream's `randint(-1000, 1000, 16000*4)`.
const COLD_SEED_AMPLITUDE: i16 = 1000;

/// Seed of the LCG [`cold_seed_noise`] draws from. Upstream's draw is unseeded
/// `np.random`, redrawn on every reset; ours is one fixed clip so the history
/// is reproducible and the Python capture script reproduces it bit for bit.
const COLD_SEED_LCG_SEED: u64 = 12_345;

/// SHA-256 of [`cold_seed_noise`]'s output as little-endian S16 bytes. The
/// contract with the score-capture script, `testdata/capture_scores.py`: both
/// sides carry this literal and refuse to run on a mismatch, so a drift in
/// either copy of the generator fails loudly instead of silently re-blessing
/// different scores. Test-only on this side: `cold_seed_matches_pinned_digest`
/// is what enforces it, and the scoring path takes the clip straight from the
/// generator.
#[cfg(test)]
const COLD_SEED_SHA256: &str = "be23a5a494c0650aea77466547dafe8f1abcb00fa6a5be1f079bc8061cbdefde";

/// Multiplier of the 64-bit LCG every deterministic noise clip in this crate is
/// drawn from (Knuth's MMIX constants).
const LCG_MULTIPLIER: u64 = 6364136223846793005;
/// Increment of that LCG.
const LCG_INCREMENT: u64 = 1442695040888963407;

/// `n` samples of deterministic uniform noise over `[-amplitude, amplitude)`,
/// from a 64-bit LCG: `state = state * LCG_MULTIPLIER + LCG_INCREMENT`
/// (mod 2^64) from `seed`, each sample mapped
/// `((state >> 33) % (2 * amplitude)) - amplitude`.
///
/// The recurrence, the seed and the mapping are part of the contract with the
/// score-capture script — `testdata/capture_scores.py` carries the same
/// generator in Python and the two clips' SHA-256 pins are what keep the
/// copies honest. One generator here, so a fix to it (the modulo bias, the
/// extraction width) reaches every clip rather than one of them.
fn bounded_lcg_noise(seed: u64, n: usize, amplitude: i16) -> Vec<i16> {
    let mut state = seed;
    let span = 2 * i64::from(amplitude);
    (0..n)
        .map(|_| {
            state = state
                .wrapping_mul(LCG_MULTIPLIER)
                .wrapping_add(LCG_INCREMENT);
            (((state >> 33) as i64 % span) - i64::from(amplitude)) as i16
        })
        .collect()
}

/// The fixed noise clip whose embeddings seed a cold embedding history: the
/// shared generator at [`COLD_SEED_LCG_SEED`]. Change the seed, the generator or
/// the amplitude and the pinned per-step scores for the chunks the seed still
/// occupies change with them.
fn cold_seed_noise() -> Vec<i16> {
    bounded_lcg_noise(COLD_SEED_LCG_SEED, COLD_SEED_SAMPLES, COLD_SEED_AMPLITUDE)
}

/// Frames `run_mel` emits for `n` raw samples under the model's valid framing.
/// The analytic form of the geometry `mel_frame_count_matches_model` pins
/// against the pinned graph.
///
/// Test-only. `step` does not consult it: the lookback is too short to complete
/// a frame, so every frame a chunk's pass returns is new and there is nothing
/// to subtract. It exists to state the framing the crate depends on in a form
/// a test can compare against the model itself.
#[cfg(test)]
fn mel_frame_count(n: usize) -> usize {
    if n < MEL_STFT_WINDOW {
        0
    } else {
        (n - MEL_STFT_WINDOW) / SAMPLES_PER_MEL_FRAME + 1
    }
}

/// One of the chain's three graphs, as an error names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwwGraph {
    /// The mel spectrogram, `melspectrogram.onnx` in upstream's release.
    Melspectrogram,
    /// The embedding model, `embedding_model.onnx` in upstream's release.
    Embedding,
    /// The wake head, such as `hey_jarvis_v0.1.onnx`.
    WakeHead,
}

impl fmt::Display for OwwGraph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            OwwGraph::Melspectrogram => "melspectrogram",
            OwwGraph::Embedding => "embedding",
            OwwGraph::WakeHead => "wake head",
        })
    }
}

/// A failure of the openWakeWord chain: loading a graph, running it, or a
/// non-finite score from it.
#[derive(Debug, thiserror::Error)]
pub enum OwwError {
    /// A graph's bytes could not be loaded into an ONNX Runtime session. Names
    /// which of the three it was and ONNX Runtime's reason; the library is
    /// never told where the bytes came from, and naming the source is the job
    /// of the code that read them.
    #[error("failed to load the openWakeWord {graph} graph: {detail}")]
    Load { graph: OwwGraph, detail: String },
    /// Inference failed, or an output had an unexpected shape. Tagged with the
    /// stage (`mel`, `embedding`, `wake`) that produced it.
    #[error("openWakeWord inference failed: {0}")]
    Inference(String),
    /// The wake head produced a non-finite (e.g. NaN) score, reported as an
    /// error rather than left to compare false against a threshold.
    #[error("the openWakeWord wake head produced a non-finite score")]
    NonFiniteScore,
}

/// The bytes of the chain's three graphs, by name: three byte slices in a row
/// could be swapped without the compiler noticing.
#[derive(Debug, Clone, Copy)]
pub struct OwwGraphs<'a> {
    /// The mel spectrogram graph.
    pub melspectrogram: &'a [u8],
    /// The embedding graph.
    pub embedding: &'a [u8],
    /// The wake head graph.
    pub wake_head: &'a [u8],
}

/// One chunk's wake score and the position at which the audio it saw ends.
///
/// `end_sample` is an index in the caller's stream, counted from the start the
/// [`OwwStream`] was given: the index of the sample after the last one the
/// score saw.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScoredChunk {
    pub score: f32,
    pub end_sample: u64,
}

/// The leading run of chunks one [`push`](OwwStream::push) or
/// [`flush`](OwwStream::flush) consumed without producing a score — the stream's
/// warm-up, seen from the caller's side. Carries both ends of the run, so an
/// observer reporting it names the span it actually covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnscoredRun {
    /// Chunks in the run.
    pub chunks: u32,
    /// Index in the caller's stream at which the run's first chunk ends.
    pub first_chunk_end: u64,
    /// Index in the caller's stream at which the run's last chunk ends.
    pub last_chunk_end: u64,
}

/// What one [`push`](OwwStream::push) or [`flush`](OwwStream::flush) did: the
/// steps it scored, and the leading run it consumed without scoring.
///
/// The stream reports its own cursors rather than leaving a caller to rebuild
/// them from a chunk length and a chunk count: the chunk-ordinal → sample-cursor
/// mapping is this crate's, and a second copy of it elsewhere drifts silently
/// the moment the cadence changes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PushReport {
    /// One entry per chunk that scored, in order.
    pub scored: Vec<ScoredChunk>,
    /// The warm-up chunks this call consumed, if any. Readiness is monotone, so
    /// these are always the leading chunks of the call.
    pub unscored: Option<UnscoredRun>,
}

/// A threshold-crossing wake, fired outside the refractory window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WakeDetected {
    pub score: f32,
    /// Index in the caller's stream one chunk before the end of the audio the
    /// firing score saw — approximately where the wake phrase completes.
    pub wake_end_sample: u64,
}

/// The three openWakeWord ONNX sessions, loaded once. The rolling state that
/// makes scoring incremental lives in [`OwwStream`], not here, so one
/// `OwwModels` drives any number of streams.
pub struct OwwModels {
    mel: Session,
    embedding: Session,
    wake: Session,
    /// Embedding history a cold [`OwwStream`] starts from: the last
    /// [`WAKE_WINDOW`] embeddings of [`cold_seed_noise`], computed at load.
    /// Derived from the models rather than committed as a tensor, so a model
    /// swap re-derives it and it cannot go stale.
    cold_history: [[f32; EMB_DIM]; WAKE_WINDOW],
}

impl OwwModels {
    /// Load the three graphs from their bytes and compute the cold embedding
    /// history. Fails with [`OwwError::Load`] naming the graph whose bytes did
    /// not load and ONNX Runtime's reason; bytes that are not a loadable graph
    /// are an error, never a detector that answers wrongly. A seeding failure
    /// (a mel or embedding graph of the wrong shape) is [`OwwError::Inference`]:
    /// a stream is never left un-seeded.
    pub fn from_bytes(graphs: &OwwGraphs<'_>) -> Result<OwwModels, OwwError> {
        let mut mel = load_session(graphs.melspectrogram, OwwGraph::Melspectrogram)?;
        let mut embedding = load_session(graphs.embedding, OwwGraph::Embedding)?;
        let wake = load_session(graphs.wake_head, OwwGraph::WakeHead)?;
        // Seeded before the struct exists, so there is no moment at which
        // `cold_history` holds the placeholder the seeding replaces.
        let cold_history = compute_cold_history(&mut mel, &mut embedding)?;
        Ok(OwwModels {
            mel,
            embedding,
            wake,
            cold_history,
        })
    }

    /// Run the mel model over the given raw f32 samples, returning the scaled mel
    /// frames (`mel/10 + 2`). The model input is the raw sample magnitudes
    /// (openWakeWord does not normalize to `[-1, 1]`).
    fn run_mel(&mut self, samples: &[f32]) -> Result<Vec<[f32; MEL_BINS]>, OwwError> {
        run_mel_session(&mut self.mel, samples)
    }

    /// Run the embedding model over the current 76-frame mel window → a 96-dim
    /// embedding.
    fn run_embedding(
        &mut self,
        mel_window: &VecDeque<[f32; MEL_BINS]>,
    ) -> Result<[f32; EMB_DIM], OwwError> {
        run_embedding_session(&mut self.embedding, mel_window)
    }
}

/// Embed [`cold_seed_noise`] the way openWakeWord 0.6.0's `_get_embeddings`
/// does: one mel pass over the whole clip, then [`EMB_WINDOW`]-frame windows at
/// stride [`EMB_STEP`] — the hard-coded stride upstream uses there, independent
/// of the streaming cadence — keeping the last [`WAKE_WINDOW`] of them, which is
/// the slice upstream's `get_features` hands the wake head.
///
/// Over the two sessions rather than over [`OwwModels`], so it can run before
/// one exists.
fn compute_cold_history(
    mel: &mut Session,
    embedding: &mut Session,
) -> Result<[[f32; EMB_DIM]; WAKE_WINDOW], OwwError> {
    let seed: Vec<f32> = cold_seed_noise().iter().map(|&s| f32::from(s)).collect();
    let frames = run_mel_session(mel, &seed)?;
    let first = cold_history_first_window(frames.len())?;
    let mut history = [[0.0; EMB_DIM]; WAKE_WINDOW];
    for (i, slot) in history.iter_mut().enumerate() {
        let start = first + i * EMB_STEP;
        let window: VecDeque<[f32; MEL_BINS]> =
            frames[start..start + EMB_WINDOW].iter().copied().collect();
        *slot = run_embedding_session(embedding, &window)?;
    }
    Ok(history)
}

/// Mel-frame offset of the first of the [`WAKE_WINDOW`] windows the cold
/// history keeps, for a seed clip whose mel pass produced `frames` frames:
/// [`EMB_WINDOW`]-frame windows at stride [`EMB_STEP`], the last sixteen of
/// them. Fewer than sixteen windows is [`OwwError::Inference`] — a model whose
/// framing cannot seed a history fails at load rather than running un-seeded.
///
/// Pure frame-count arithmetic, so the window selection and the shortfall are
/// checkable without a model.
fn cold_history_first_window(frames: usize) -> Result<usize, OwwError> {
    let windows = frames
        .checked_sub(EMB_WINDOW)
        .map_or(0, |span| span / EMB_STEP + 1);
    if windows < WAKE_WINDOW {
        return Err(inference(
            "mel",
            format!(
                "the {COLD_SEED_SAMPLES}-sample seed clip yielded {frames} frames, \
                 only {windows} of the {WAKE_WINDOW} windows the cold history needs"
            ),
        ));
    }
    Ok((windows - WAKE_WINDOW) * EMB_STEP)
}

/// The mel pass over one session: raw f32 samples → scaled mel frames
/// (`mel/10 + 2`). The model input is the raw sample magnitudes (openWakeWord
/// does not normalize to `[-1, 1]`).
fn run_mel_session(mel: &mut Session, samples: &[f32]) -> Result<Vec<[f32; MEL_BINS]>, OwwError> {
    let n = samples.len();
    let tensor = Tensor::from_array((vec![1_i64, n as i64], samples.to_vec()))
        .map_err(|e| inference("mel", e))?;
    let outputs = mel
        .run(ort::inputs![tensor])
        .map_err(|e| inference("mel", e))?;
    if outputs.len() == 0 {
        return Err(inference("mel", "model produced no outputs"));
    }
    let (_shape, data) = outputs[0]
        .try_extract_tensor::<f32>()
        .map_err(|e| inference("mel", e))?;
    if data.len() % MEL_BINS != 0 {
        return Err(inference(
            "mel",
            format!(
                "output length {} is not a multiple of {MEL_BINS} mel bins",
                data.len()
            ),
        ));
    }
    let frames = data.len() / MEL_BINS;
    let mut out = Vec::with_capacity(frames);
    for f in 0..frames {
        let mut frame = [0.0_f32; MEL_BINS];
        for (b, cell) in frame.iter_mut().enumerate() {
            *cell = data[f * MEL_BINS + b] / 10.0 + 2.0;
        }
        out.push(frame);
    }
    Ok(out)
}

/// The embedding pass over one session: a 76-frame mel window → a 96-dim
/// embedding.
fn run_embedding_session(
    embedding: &mut Session,
    mel_window: &VecDeque<[f32; MEL_BINS]>,
) -> Result<[f32; EMB_DIM], OwwError> {
    let mut flat = Vec::with_capacity(EMB_WINDOW * MEL_BINS);
    for frame in mel_window {
        flat.extend_from_slice(frame);
    }
    let tensor = Tensor::from_array((vec![1_i64, EMB_WINDOW as i64, MEL_BINS as i64, 1], flat))
        .map_err(|e| inference("embedding", e))?;
    let outputs = embedding
        .run(ort::inputs![tensor])
        .map_err(|e| inference("embedding", e))?;
    if outputs.len() == 0 {
        return Err(inference("embedding", "model produced no outputs"));
    }
    let (_shape, data) = outputs[0]
        .try_extract_tensor::<f32>()
        .map_err(|e| inference("embedding", e))?;
    if data.len() < EMB_DIM {
        return Err(inference(
            "embedding",
            format!(
                "output length {} is shorter than the {EMB_DIM}-dim embedding",
                data.len()
            ),
        ));
    }
    let mut emb = [0.0_f32; EMB_DIM];
    emb.copy_from_slice(&data[..EMB_DIM]);
    Ok(emb)
}

impl OwwModels {
    /// Run the wake model over the current 16-embedding window → one sigmoid
    /// score. A non-finite score is an error, never a silent below-threshold.
    fn run_wake(&mut self, emb_window: &VecDeque<[f32; EMB_DIM]>) -> Result<f32, OwwError> {
        let mut flat = Vec::with_capacity(WAKE_WINDOW * EMB_DIM);
        for emb in emb_window {
            flat.extend_from_slice(emb);
        }
        let tensor = Tensor::from_array((vec![1_i64, WAKE_WINDOW as i64, EMB_DIM as i64], flat))
            .map_err(|e| inference("wake", e))?;
        let outputs = self
            .wake
            .run(ort::inputs![tensor])
            .map_err(|e| inference("wake", e))?;
        if outputs.len() == 0 {
            return Err(inference("wake", "model produced no outputs"));
        }
        let (_shape, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| inference("wake", e))?;
        let Some(&score) = data.first() else {
            return Err(inference("wake", "model produced an empty score tensor"));
        };
        if !score.is_finite() {
            return Err(OwwError::NonFiniteScore);
        }
        Ok(score)
    }
}

/// One stream's rolling openWakeWord state. Drive it with
/// [`push`](OwwStream::push) as audio arrives, [`flush`](OwwStream::flush) at a
/// clip's trailing partial chunk, and [`reset`](OwwStream::reset) on a
/// discontinuity. [`arm`](OwwStream::arm) applies a threshold and the
/// refractory to a scored step.
///
/// The invariant that keeps a placeholder out of the wake head: `emb_window` is
/// either empty — no chunk stepped since the last start or reset — or a full
/// [`WAKE_WINDOW`] of real embeddings, the first step installing
/// [`OwwModels::cold_history`] before it pushes its own. A partially-filled
/// window is a state the type never enters, and
/// [`run_wake`](OwwModels::run_wake) is reached only from
/// [`step`](OwwStream::step), after that install.
pub struct OwwStream {
    /// Last `MEL_LOOKBACK_SAMPLES` raw samples, prepended to the next chunk for
    /// mel left context. Empty at cold-start, so the first chunk is framed from
    /// its own first sample and yields 5 frames instead of 8.
    lookback: Vec<f32>,
    /// Real samples not yet forming a whole chunk.
    pending: VecDeque<f32>,
    /// Persistent 76-frame mel window (cold-started from [`MEL_COLD_FILL`]).
    mel_window: VecDeque<[f32; MEL_BINS]>,
    /// Persistent 16-embedding window. Empty until the first step installs the
    /// models' seed history in front of that step's own embedding; full from
    /// then on.
    emb_window: VecDeque<[f32; EMB_DIM]>,
    /// Index in the caller's stream of the first sample pushed after the last
    /// start or reset.
    start: u64,
    /// Number of complete audio chunks processed since the last start or reset.
    total_chunks: u64,
    /// No detection fires while `end_sample < refractory_until`.
    refractory_until: u64,
}

impl OwwStream {
    /// A fresh stream with cold rolling state. Takes no models: the embedding
    /// history is installed by the first [`step`](OwwStream::step), which
    /// already holds them.
    ///
    /// `start` is the index, in the caller's stream, of the first sample that
    /// will be pushed. Every position the stream reports — a
    /// [`ScoredChunk::end_sample`], both ends of an [`UnscoredRun`], a
    /// [`WakeDetected::wake_end_sample`] — is an index in that same stream. The
    /// stream is given one channel, so a sample index of what it is given is a
    /// frame index of the multi-channel stream the channel was taken from: a
    /// caller pushing one channel of an input block passes that block's
    /// `InputBlock::first_frame` for the block it pushes first.
    ///
    /// Positions are `start` plus the samples pushed since, a plain `u64`
    /// addition not checked for overflow: the caller keeps `start` plus every
    /// sample it pushes within `u64`.
    pub fn new(start: u64) -> OwwStream {
        OwwStream {
            lookback: Vec::new(),
            pending: VecDeque::new(),
            mel_window: VecDeque::from(vec![[MEL_COLD_FILL; MEL_BINS]; EMB_WINDOW]),
            emb_window: VecDeque::new(),
            start,
            total_chunks: 0,
            refractory_until: 0,
        }
    }

    /// Clear all rolling state back to cold-start — the buffered partial chunk,
    /// the refractory, and the embedding window, so the next step re-installs
    /// the seed history and the warm-up starts over — and anchor the stream at
    /// `start`, the index in the caller's stream of the next sample it will
    /// push.
    ///
    /// The stream sees samples and no positions, so it cannot see a hole: a
    /// caller that loses samples, or whose next block does not start where the
    /// last one ended, resets the stream with the index of the next sample it
    /// will push, and scoring starts over with the warm-up. A caller that pushes
    /// across a hole without resetting gets scores over spliced audio, at
    /// positions that are wrong from the hole on.
    ///
    /// Re-runs the constructor rather than clearing field by field: a field
    /// added to `OwwStream` cannot then be initialised in one place and
    /// forgotten in the other, which would leak state across a re-anchor.
    pub fn reset(&mut self, start: u64) {
        *self = OwwStream::new(start);
    }

    /// Feed real PCM. Processes every whole chunk now available, reporting one
    /// [`ScoredChunk`] per processed chunk from the first chunk past the five
    /// warm-up chunks — the first [`WAKE_READINESS_SAMPLES`] after a start or a
    /// reset score none and are reported as the run's
    /// [`unscored`](PushReport::unscored) instead. A trailing partial chunk stays
    /// buffered for the next `push` or a `flush`. Takes no position and checks
    /// none: see [`reset`](OwwStream::reset).
    pub fn push(&mut self, models: &mut OwwModels, pcm: &[i16]) -> Result<PushReport, OwwError> {
        self.pending.extend(pcm.iter().map(|&s| f32::from(s)));
        let mut report = PushReport::default();
        while self.pending.len() >= CHUNK {
            let chunk: Vec<f32> = self.pending.drain(..CHUNK).collect();
            self.step(models, &chunk, &mut report)?;
        }
        Ok(report)
    }

    /// Whole chunks processed since the last start or reset. Test-only: the
    /// cursors a caller needs come off [`PushReport`], so nothing outside
    /// reconstructs them from a count.
    #[cfg(test)]
    fn chunks_processed(&self) -> u64 {
        self.total_chunks
    }

    /// The embedding window as it stands. Test-only: it lets the seed-then-shift
    /// order be pinned directly rather than inferred from scores.
    #[cfg(test)]
    fn embedding_window(&self) -> Vec<[f32; EMB_DIM]> {
        self.emb_window.iter().copied().collect()
    }

    /// Score a clip's trailing partial chunk, zero-padded up to a whole chunk,
    /// as upstream's chunked `predict` does at the end of a clip. Reports the
    /// embedding step completed by the padded chunk; an empty report when the
    /// buffer is empty. A caller scoring a continuous stream never calls it:
    /// the padding is audio its stream does not hold.
    pub fn flush(&mut self, models: &mut OwwModels) -> Result<PushReport, OwwError> {
        let mut report = PushReport::default();
        if self.pending.is_empty() {
            return Ok(report);
        }
        let mut chunk: Vec<f32> = self.pending.drain(..).collect();
        chunk.resize(CHUNK, 0.0);
        self.step(models, &chunk, &mut report)?;
        Ok(report)
    }

    /// Decide whether a freshly-scored step is a wake, at `threshold`.
    ///
    /// This is where a caller applies what it knows from elsewhere: it chooses
    /// the threshold for this chunk, and may choose a different one for the
    /// next. The comparison is strict — the chunk fires when its score is above
    /// `threshold` and it lies outside the refractory window. A threshold of 1
    /// or more never fires, a negative one fires on any scored chunk outside the
    /// refractory, and NaN never fires; the value is not range-checked.
    ///
    /// A fire starts the refractory, `REFRACTORY_SAMPLES` (32 000) from the
    /// firing chunk's end and saturating at `u64::MAX`, whatever thresholds
    /// later calls are given; the detection is placed one chunk before the end
    /// of the audio the score saw.
    ///
    /// Readiness is not re-checked here. [`step`](OwwStream::step) is the single
    /// gate: no `ScoredChunk` exists at all for the warm-up chunks, so a second
    /// guard on this side could only ever disagree with the first.
    pub fn arm(&mut self, chunk: &ScoredChunk, threshold: f32) -> Option<WakeDetected> {
        if chunk.score > threshold && chunk.end_sample >= self.refractory_until {
            self.refractory_until = chunk.end_sample.saturating_add(REFRACTORY_SAMPLES);
            Some(WakeDetected {
                score: chunk.score,
                wake_end_sample: chunk.end_sample.saturating_sub(WAKE_END_LAG_SAMPLES),
            })
        } else {
            None
        }
    }

    /// One chunk step: install the seed embedding history if this is the first
    /// step since a start or reset, mel over (lookback + chunk), append every
    /// frame the pass produced, and drive the embedding/wake windows once per
    /// processed chunk.
    ///
    /// Every frame is new: the lookback is shorter than [`MEL_STFT_WINDOW`], so
    /// it contributes no complete frame of its own and only supplies left
    /// context. That is what makes the count 5 for the first chunk and
    /// [`EMB_STEP`] for every chunk after.
    fn step(
        &mut self,
        models: &mut OwwModels,
        chunk: &[f32],
        report: &mut PushReport,
    ) -> Result<(), OwwError> {
        debug_assert_eq!(chunk.len(), CHUNK);
        if self.emb_window.is_empty() {
            self.emb_window.extend(models.cold_history.iter().copied());
        }
        let mut input = Vec::with_capacity(self.lookback.len() + chunk.len());
        input.extend_from_slice(&self.lookback);
        input.extend_from_slice(chunk);

        let frames = models.run_mel(&input)?;
        for frame in &frames {
            self.mel_window.pop_front();
            self.mel_window.push_back(*frame);
        }
        self.total_chunks += 1;
        let emb = models.run_embedding(&self.mel_window)?;
        self.emb_window.pop_front();
        self.emb_window.push_back(emb);
        let end_sample = self.start + self.total_chunks * CHUNK as u64;
        if self.total_chunks > WARMUP_CHUNKS {
            let score = models.run_wake(&self.emb_window)?;
            report.scored.push(ScoredChunk { score, end_sample });
        } else {
            report.note_unscored(end_sample);
        }

        let keep = input.len().min(MEL_LOOKBACK_SAMPLES);
        self.lookback = input[input.len() - keep..].to_vec();
        Ok(())
    }
}

impl PushReport {
    /// Extend the run of unscored chunks to one ending at `chunk_end`.
    fn note_unscored(&mut self, chunk_end: u64) {
        match &mut self.unscored {
            Some(run) => {
                run.chunks += 1;
                run.last_chunk_end = chunk_end;
            }
            None => {
                self.unscored = Some(UnscoredRun {
                    chunks: 1,
                    first_chunk_end: chunk_end,
                    last_chunk_end: chunk_end,
                });
            }
        }
    }
}

/// Load one graph's bytes into a single-threaded CPU session (graph
/// optimisation level 3, one intra-op thread, ONNX Runtime's default CPU
/// execution provider), mapping any failure to an [`OwwError::Load`] that
/// names the graph.
fn load_session(bytes: &[u8], graph: OwwGraph) -> Result<Session, OwwError> {
    let named = |detail: String| OwwError::Load { graph, detail };
    Session::builder()
        .map_err(|e| named(e.to_string()))?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| named(e.to_string()))?
        .with_intra_threads(1)
        .map_err(|e| named(e.to_string()))?
        .commit_from_memory(bytes)
        .map_err(|e| named(e.to_string()))
}

/// Map a runtime `ort` failure — or an unexpected output shape — during scoring
/// to [`OwwError::Inference`], tagged with the model stage (`mel`/`embedding`/
/// `wake`) that produced it. A shape surprise fails closed rather than
/// panicking.
fn inference(stage: &str, e: impl std::fmt::Display) -> OwwError {
    OwwError::Inference(format!("{stage}: {e}"))
}

#[cfg(test)]
mod tests;
