//! openWakeWord's front: 16 kHz mono audio in, one 96-value embedding per
//! 1 280-frame chunk out, a stage on the `brenn_stage` protocol.
//!
//! openWakeWord scores a wake word in three passes: a mel spectrogram of each
//! chunk, one embedding per chunk from the last 76 mel frames, and a wake head
//! per word over a window of the most recent embeddings. The first two, the
//! front, are the same for every word, and are this library. A component that
//! scores heads takes the embeddings it emits as messages, so the front runs
//! once whatever heads stand behind it.
//!
//! The caller hands over the front's two ONNX graphs as bytes
//! ([`OwwFront::from_bytes`]) and audio as a span of a one-channel stream of
//! 16-bit samples, read through a [`FrameSource`]
//! ([`EmbeddingStream::embed`]). For every chunk the span completes the
//! stream emits one [`Message`] stamped with the source's stream and the
//! chunk's span, carrying the chunk's [`Embedding`], from the first chunk on:
//! the front has no warm-up. The library opens no file, device or socket.
//!
//! Two pieces, split so one loaded front serves any number of streams while
//! the rolling windows stay per stream:
//!
//! - [`OwwFront`] owns the two ONNX sessions and the seed, the embeddings of a
//!   fixed noise clip ([`OwwFront::seed`]) with which a heads component fills
//!   a cold history. Loaded once. `run` needs `&mut`, so one owner drives
//!   them, one stream at a time. It is a resource passed in on every call,
//!   not state.
//! - [`EmbeddingStream`] is the stage's state, owned by the caller: the
//!   raw-PCM mel lookback, the samples of a chunk not yet whole, the
//!   persistent 76-frame mel window, the anchor, the cursor and the count of
//!   chunks. It is `Clone`, and a clone continues exactly as the original
//!   would.
//!
//! **Saved state.** [`EmbeddingStream::save`] writes the stream's state to
//! bytes by `brenn_stage::saved`'s rules, and [`EmbeddingStream::restore`]
//! reads them back; the restored stream continues exactly as the saved one
//! would, with the same front. Nothing carries between calls inside a session:
//! each pass is handed its window and gives its output back, so the windows
//! saved are the whole of it.
//!
//! **Spans.** The first span after [`EmbeddingStream::new`] or
//! [`EmbeddingStream::reset`] anchors the stream: its chunk grid starts at
//! that span's first frame. Every later span must start where the last one
//! ended; one that does not is refused, and a caller states a hole or a jump
//! with `reset`. A span of no frames is accepted and does nothing. Refusals
//! are decided before anything changes. An inference failure stops the stream
//! until `reset`.
//!
//! **Timing** ([`EMBEDDING_TIMING`]). A chunk's message is emitted by the call
//! that consumes its last frame, so the lag is [`CHUNK_FRAMES`]` - 1` frames.
//! The context is 10 chunks, 12 800 frames: a stream anchored that many frames
//! before a chunk, on the same chunk grid, gives that chunk's embedding and
//! every later one exactly as a stream anchored earlier does. From the second
//! chunk on, a mel pass reads the same samples in both streams. The 76-frame
//! mel window holds a frame of the cold fill through chunk 9, and a frame of
//! the first chunk's pass, which ran over the chunk without a lookback,
//! through chunk 10; so chunk 11's embedding is the first whose window holds
//! only frames of passes the two streams ran over the same samples. Chunk 10's
//! frames are over the same samples too, from a pass of another length; the
//! context counts that chunk so as not to rest on such a pass giving the same
//! frames to the bit.
//!
//! **Upstream parity is the governing constraint.** Every geometry choice here
//! — the 480-sample raw lookback, the ones-filled mel window, one embedding per
//! 1 280-sample chunk, the noise clip of the seed — reproduces openWakeWord
//! 0.6.0's `Model.predict` step for step.
//!
//! **The framing invariant.** The mel model uses valid framing (window
//! [`MEL_STFT_WINDOW`], hop [`SAMPLES_PER_MEL_FRAME`], no edge padding), so a
//! chunk run over (lookback + chunk) emits a predictable frame count: 5 for the
//! first chunk (empty lookback) and exactly [`EMB_STEP`] = 8 for every chunk
//! after, over a full [`MEL_LOOKBACK_SAMPLES`] lookback. Those 8 frames per
//! chunk are what keep one embedding firing per chunk. The lookback is shorter
//! than the STFT window, so a streamed frame is *not* bit-identical to the same
//! frame from a whole-clip mel pass — it differs by the left context the
//! 480-sample lookback does not carry. That is upstream's behaviour too.
//!
//! **Cold start.** The mel window cold-starts from [`MEL_COLD_FILL`]. The seed
//! is computed when the front loads, from a fixed clip of low-amplitude noise
//! ([`cold_seed_noise`]): every [`EMB_WINDOW`]-frame window at stride
//! [`EMB_STEP`] of the clip's one mel pass, [`SEED_EMBEDDINGS`] of them. The
//! stream itself holds no embedding history; a heads component seeds its own
//! from [`OwwFront::seed`].
//!
//! **Input scale.** The mel model is fed the raw 16-bit sample magnitudes as
//! `f32`, not samples normalised to `[-1, 1]`, as openWakeWord does.
//!
//! Inference allocates on every chunk and runs a model runtime: this is not
//! front-end code that can run on a microcontroller.
//!
//! **Clocks.** One input stream, so one clock, in one epoch: every span is
//! frames of the source's stream's clock in one epoch, and every message is
//! stamped with the source's stream and the span of the chunk whose last frame
//! completed the embedding, and names no epoch, which the glue holding the
//! stream holds. The embedding read [`EMBEDDING_HEARD_FRAMES`] back from that
//! span's end, or to the anchor. An embedding's values are on no clock. The
//! library reads no clock and no rate: the stream's clock must have a nominal
//! rate of [`OWW_SAMPLE_RATE_HZ`], which the caller checks. Every length here
//! is in frames, and each figure in seconds or milliseconds is at that nominal
//! rate. [`EmbeddingStream::reset`] is the discontinuity operation, for any
//! frames the stream will not be given: a loss of known length, a break of the
//! clock or a new epoch alike.

use std::collections::VecDeque;
use std::fmt;

use brenn_stage::{
    Cursor, FrameSource, Message, MessageSink, Span, SpanError, StreamKey, Timing, check_held,
    chunks, saved,
};
use ort::session::{Session, builder::GraphOptimizationLevel};
use ort::value::Tensor;

/// The sample rate the graphs take, in Hz: the nominal rate the stream's
/// clock must have. A caller checks its audio against it: the library is
/// given samples and cannot see their rate.
pub const OWW_SAMPLE_RATE_HZ: u32 = 16_000;

/// Frames per processing chunk, 80 ms at a nominal 16 kHz: one embedding is
/// emitted per chunk, so this is also the advance between two embeddings.
pub const CHUNK_FRAMES: u64 = CHUNK as u64;

/// Values in one embedding.
pub const EMBEDDING_DIM: usize = EMB_DIM;

/// Mel bins per frame.
const MEL_BINS: usize = 32;
/// Mel frames per embedding-model input window.
const EMB_WINDOW: usize = 76;
/// Dimensions of one embedding.
const EMB_DIM: usize = 96;
/// Samples per processing chunk (80 ms at a nominal 16 kHz).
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
/// hops of raw lookback across chunks, and matching it is what makes the
/// per-step scores of heads over these embeddings equal `Model.predict`'s. It
/// is deliberately *shorter* than [`MEL_STFT_WINDOW`], so the first frames of
/// a chunk see less left context than a whole-clip pass would give them.
const MEL_LOOKBACK_SAMPLES: usize = 3 * SAMPLES_PER_MEL_FRAME;

// `step` appends every frame the mel pass returns, which is only correct while
// the lookback is too short to complete a frame of its own.
const _: () = assert!(MEL_LOOKBACK_SAMPLES < MEL_STFT_WINDOW);

/// Value the persistent mel window is filled with at cold start. Ones, not
/// zeros: openWakeWord 0.6.0 initialises its melspectrogram buffer to ones, and
/// the embedding model is only in distribution for a window shaped like that.
/// A "tidy-up" back to zeros changes every early embedding and silently
/// breaks per-step parity with the Python implementation.
const MEL_COLD_FILL: f32 = 1.0;

/// The frames an embedding reads back from its chunk's end: 12 640. It reads
/// [`EMB_WINDOW`] mel frames, 75 hops of [`SAMPLES_PER_MEL_FRAME`], the oldest
/// of which reads [`MEL_STFT_WINDOW`] samples. Frames of the stream's clock; a
/// duration only at the nominal rate. Before the stream's tenth chunk part of
/// the window is the cold fill, which is no frame of the stream, so the
/// embedding reads back no further than the anchor.
pub const EMBEDDING_HEARD_FRAMES: u64 =
    ((EMB_WINDOW - 1) * SAMPLES_PER_MEL_FRAME + MEL_STFT_WINDOW) as u64;

/// Chunks of context an embedding needs: see the module documentation,
/// **Timing**.
const CONTEXT_CHUNKS: u64 = 10;

/// The stage's timing, in frames of the stream's clock: lag
/// [`CHUNK_FRAMES`]` - 1` (1 279), context 10 chunks (12 800), for a stream
/// anchored on the same chunk grid. A duration only at the nominal rate.
pub const EMBEDDING_TIMING: Timing = Timing {
    lag: CHUNK_FRAMES - 1,
    context: CONTEXT_CHUNKS * CHUNK_FRAMES,
};

/// Samples of noise whose embeddings are the seed: 4 s at
/// [`OWW_SAMPLE_RATE_HZ`], openWakeWord 0.6.0's `AudioFeatures.reset` draw.
const COLD_SEED_SAMPLES: usize = 4 * OWW_SAMPLE_RATE_HZ as usize;

/// Mel frames of the seed clip's one pass under the model's valid framing:
/// 397.
const SEED_MEL_FRAMES: usize = (COLD_SEED_SAMPLES - MEL_STFT_WINDOW) / SAMPLES_PER_MEL_FRAME + 1;

/// Embeddings in the seed, [`OwwFront::seed`]: every [`EMB_WINDOW`]-frame
/// window at stride [`EMB_STEP`] of the seed clip's 397 mel frames, 41. A head
/// that reads more embeddings than this has no full window of seed and live
/// embeddings at a cold start.
pub const SEED_EMBEDDINGS: usize = (SEED_MEL_FRAMES - EMB_WINDOW) / EMB_STEP + 1;

/// Amplitude bound of that noise, uniform over `[-COLD_SEED_AMPLITUDE,
/// COLD_SEED_AMPLITUDE)` — upstream's `randint(-1000, 1000, 16000*4)`.
const COLD_SEED_AMPLITUDE: i16 = 1000;

/// Seed of the LCG [`cold_seed_noise`] draws from. Upstream's draw is unseeded
/// `np.random`, redrawn on every reset; ours is one fixed clip so the seed is
/// reproducible and the Python score-capture script reproduces it bit for bit.
const COLD_SEED_LCG_SEED: u64 = 12_345;

/// SHA-256 of [`cold_seed_noise`]'s output as little-endian S16 bytes. The
/// contract with the score-capture script, `capture_scores.py` among
/// `//sansio/openwakeword`'s test data: both sides carry this literal and
/// refuse to run on a mismatch, so a drift in either copy of the generator
/// fails loudly instead of silently re-blessing different scores. Test-only on
/// this side: `cold_seed_matches_pinned_digest` is what enforces it, and the
/// seed is computed straight from the generator.
#[cfg(test)]
const COLD_SEED_SHA256: &str = "be23a5a494c0650aea77466547dafe8f1abcb00fa6a5be1f079bc8061cbdefde";

/// Multiplier of the 64-bit LCG the seed clip is drawn from (Knuth's MMIX
/// constants).
const LCG_MULTIPLIER: u64 = 6364136223846793005;
/// Increment of that LCG.
const LCG_INCREMENT: u64 = 1442695040888963407;

/// `n` samples of deterministic uniform noise over `[-amplitude, amplitude)`,
/// from a 64-bit LCG: `state = state * LCG_MULTIPLIER + LCG_INCREMENT`
/// (mod 2^64) from `seed`, each sample mapped
/// `((state >> 33) % (2 * amplitude)) - amplitude`.
///
/// The recurrence, the seed and the mapping are part of the contract with the
/// score-capture script, which carries the same generator in Python; the
/// clip's SHA-256 pin is what keeps the copies honest.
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

/// The fixed noise clip whose embeddings are the seed: the generator at
/// [`COLD_SEED_LCG_SEED`]. Change the seed, the generator or the amplitude and
/// the seed, and every head's scores while its window holds seed embeddings,
/// change with them.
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

/// One of the front's two graphs, as an error names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontGraph {
    /// The mel spectrogram, `melspectrogram.onnx` in upstream's release.
    Melspectrogram,
    /// The embedding model, `embedding_model.onnx` in upstream's release.
    Embedding,
}

impl fmt::Display for FrontGraph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrontGraph::Melspectrogram => f.write_str("melspectrogram"),
            FrontGraph::Embedding => f.write_str("embedding"),
        }
    }
}

/// A failure of the front: loading a graph, running it, or a span or source
/// it refuses.
#[derive(Debug, thiserror::Error)]
pub enum EmbeddingError {
    /// A graph's bytes could not be loaded into an ONNX Runtime session. Names
    /// which graph it was and ONNX Runtime's reason; the library is never told
    /// where the bytes came from, and naming the source is the job of the code
    /// that read them.
    #[error("failed to load the openWakeWord {graph} graph: {detail}")]
    Load { graph: FrontGraph, detail: String },
    /// Inference failed, or an output had an unexpected shape, or the seed
    /// clip's pass gave another count of embeddings than [`SEED_EMBEDDINGS`].
    /// Tagged with the pass (`mel`, `embedding`) that produced it.
    #[error("openWakeWord inference failed: {0}")]
    Inference(String),
    /// The source does not have the one channel the front reads.
    #[error("the openWakeWord front reads a one-channel source, and this one has {got}")]
    Channels { got: usize },
    /// The span does not start where the last one ended, and no `reset` was
    /// called between them; or the source does not hold the span asked for.
    /// Its indices are frames of the stream's clock, naming no stream and no
    /// epoch.
    #[error(transparent)]
    Span(#[from] SpanError),
    /// The stream was ended by a `flush` that embedded a padded chunk; only a
    /// `reset` starts it again.
    #[error("the stream ended at a padded flush; reset it before embedding or flushing again")]
    Ended,
    /// An earlier call failed in inference part-way through a chunk, leaving
    /// the windows out of step with the caller's stream; only a `reset` starts
    /// it again.
    #[error(
        "an earlier inference failure stopped the stream; reset it before embedding or flushing again"
    )]
    Failed,
}

/// The bytes of the front's two graphs, by name: byte slices in a row could
/// be swapped without the compiler noticing.
#[derive(Debug, Clone, Copy)]
pub struct FrontGraphs<'a> {
    /// The mel spectrogram graph.
    pub melspectrogram: &'a [u8],
    /// The embedding graph.
    pub embedding: &'a [u8],
}

/// One chunk's embedding: the body of the [`Message`] stamped with that
/// chunk's span. Its values are on no clock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Embedding(pub [f32; EMBEDDING_DIM]);

/// The front's two ONNX sessions, loaded once, and the seed computed with
/// them. The rolling state lives in [`EmbeddingStream`], not here, so one
/// `OwwFront` drives any number of streams.
pub struct OwwFront {
    mel: Session,
    embedding: Session,
    /// The embeddings of [`cold_seed_noise`], oldest first, computed at load.
    /// Derived from the graphs rather than committed as a tensor, so a graph
    /// swap re-derives it and it cannot go stale.
    seed: [Embedding; SEED_EMBEDDINGS],
}

impl OwwFront {
    /// Load the two graphs from their bytes and compute the seed. Fails with
    /// [`EmbeddingError::Load`] naming the graph whose bytes did not load and
    /// ONNX Runtime's reason, the mel spectrogram's first; bytes that are not
    /// a loadable graph are an error, never a front that answers wrongly. A
    /// seeding failure (a graph of the wrong shape, or a mel pass of the seed
    /// clip that gives another count of embeddings than [`SEED_EMBEDDINGS`])
    /// is [`EmbeddingError::Inference`]: no front is returned without its
    /// seed.
    pub fn from_bytes(graphs: &FrontGraphs<'_>) -> Result<OwwFront, EmbeddingError> {
        let mut mel = load_session(graphs.melspectrogram, FrontGraph::Melspectrogram)?;
        let mut embedding = load_session(graphs.embedding, FrontGraph::Embedding)?;
        // Seeded before the struct exists, so there is no moment at which
        // `seed` holds a placeholder.
        let seed = compute_seed(&mut mel, &mut embedding)?;
        Ok(OwwFront {
            mel,
            embedding,
            seed,
        })
    }

    /// The embeddings of the fixed noise clip, oldest first: every
    /// [`EMB_WINDOW`]-frame window at stride [`EMB_STEP`] of the clip's one mel
    /// pass, as openWakeWord 0.6.0's `_get_embeddings` computes them. A heads
    /// component fills a cold history with the most recent of them it needs,
    /// and upstream's `get_features` hands a head the last of them it takes.
    pub fn seed(&self) -> &[Embedding; SEED_EMBEDDINGS] {
        &self.seed
    }

    /// Run the mel model over the given raw f32 samples, returning the scaled
    /// mel frames (`mel/10 + 2`).
    fn run_mel(&mut self, samples: &[f32]) -> Result<Vec<[f32; MEL_BINS]>, EmbeddingError> {
        run_mel_session(&mut self.mel, samples)
    }

    /// Run the embedding model over the current 76-frame mel window → a 96-dim
    /// embedding.
    fn run_embedding(
        &mut self,
        mel_window: &VecDeque<[f32; MEL_BINS]>,
    ) -> Result<[f32; EMB_DIM], EmbeddingError> {
        run_embedding_session(&mut self.embedding, mel_window)
    }
}

/// Embed [`cold_seed_noise`] the way openWakeWord 0.6.0's `_get_embeddings`
/// does: one mel pass over the whole clip, then every [`EMB_WINDOW`]-frame
/// window at stride [`EMB_STEP`] — the hard-coded stride upstream uses there,
/// independent of the streaming cadence.
///
/// Over the two sessions rather than over [`OwwFront`], so it can run before
/// one exists.
fn compute_seed(
    mel: &mut Session,
    embedding: &mut Session,
) -> Result<[Embedding; SEED_EMBEDDINGS], EmbeddingError> {
    let clip: Vec<f32> = cold_seed_noise().iter().map(|&s| f32::from(s)).collect();
    let frames = run_mel_session(mel, &clip)?;
    check_seed_frames(frames.len())?;
    let mut seed = [Embedding([0.0; EMB_DIM]); SEED_EMBEDDINGS];
    for (i, slot) in seed.iter_mut().enumerate() {
        let start = i * EMB_STEP;
        let window: VecDeque<[f32; MEL_BINS]> =
            frames[start..start + EMB_WINDOW].iter().copied().collect();
        *slot = Embedding(run_embedding_session(embedding, &window)?);
    }
    Ok(seed)
}

/// Refuse a seed clip's mel pass of `frames` frames unless it holds exactly
/// [`SEED_EMBEDDINGS`] [`EMB_WINDOW`]-frame windows at stride [`EMB_STEP`],
/// as [`EmbeddingError::Inference`] naming both counts: a graph whose framing
/// gives another seed fails at load rather than handing heads a seed of
/// another length.
///
/// Pure frame-count arithmetic, so the window count and the refusal are
/// checkable without a model.
fn check_seed_frames(frames: usize) -> Result<(), EmbeddingError> {
    let windows = frames
        .checked_sub(EMB_WINDOW)
        .map_or(0, |span| span / EMB_STEP + 1);
    if windows != SEED_EMBEDDINGS {
        return Err(inference(
            "mel",
            format!(
                "the {COLD_SEED_SAMPLES}-sample seed clip yielded {frames} frames, \
                 {windows} windows where the seed is {SEED_EMBEDDINGS}"
            ),
        ));
    }
    Ok(())
}

/// The mel pass over one session: raw f32 samples → scaled mel frames
/// (`mel/10 + 2`). The model input is the raw sample magnitudes (openWakeWord
/// does not normalize to `[-1, 1]`).
fn run_mel_session(
    mel: &mut Session,
    samples: &[f32],
) -> Result<Vec<[f32; MEL_BINS]>, EmbeddingError> {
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
) -> Result<[f32; EMB_DIM], EmbeddingError> {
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

/// One stream's rolling front state. Drive it with
/// [`embed`](EmbeddingStream::embed) as audio arrives,
/// [`flush`](EmbeddingStream::flush) at a clip's trailing partial chunk, and
/// [`reset`](EmbeddingStream::reset) on a discontinuity.
///
/// One input stream, one clock, one epoch: every span is frames of the
/// source's stream's clock in one epoch, and messages are stamped with the
/// source's stream and the chunk's span, naming no epoch. `reset` is the
/// discontinuity operation, for any frames the stream will not be given: a
/// loss of known length, a break or a new epoch; it takes no index and emits
/// nothing, and what was buffered before it is dropped.
#[derive(Clone)]
pub struct EmbeddingStream {
    /// Last `MEL_LOOKBACK_SAMPLES` raw samples, prepended to the next chunk for
    /// mel left context. Empty at cold-start, so the first chunk is framed from
    /// its own first sample and yields 5 frames instead of 8.
    lookback: Vec<f32>,
    /// Real samples not yet forming a whole chunk.
    pending: VecDeque<f32>,
    /// Persistent 76-frame mel window (cold-started from [`MEL_COLD_FILL`]).
    mel_window: VecDeque<[f32; MEL_BINS]>,
    /// Frame index of the first frame of the anchoring span; the chunk grid
    /// starts there. Meaningless while the cursor is unanchored.
    start: u64,
    /// Where the next span must start; unanchored until a span anchors the
    /// stream after `new` or `reset`.
    cursor: Cursor,
    /// Number of complete audio chunks processed since the last start or reset.
    total_chunks: u64,
    /// Set by a `flush` that embedded a padded chunk: the windows then hold
    /// audio the caller's stream does not, and only `reset` clears it.
    ended: bool,
    /// Set by an `embed` or `flush` whose chunk step failed: the step may have
    /// consumed the chunk's samples, or advanced the mel window without the
    /// lookback, and only `reset` clears it.
    failed: bool,
}

impl Default for EmbeddingStream {
    fn default() -> EmbeddingStream {
        EmbeddingStream::new()
    }
}

impl EmbeddingStream {
    /// A fresh stream with cold rolling state, anchored by the first span it
    /// is given.
    pub fn new() -> EmbeddingStream {
        EmbeddingStream {
            lookback: Vec::new(),
            pending: VecDeque::new(),
            mel_window: VecDeque::from(vec![[MEL_COLD_FILL; MEL_BINS]; EMB_WINDOW]),
            start: 0,
            cursor: Cursor::new(),
            total_chunks: 0,
            ended: false,
            failed: false,
        }
    }

    /// State a discontinuity: clear all rolling state back to cold-start — the
    /// buffered partial chunk, the lookback, the mel window, and the end set
    /// by a padded `flush` or an inference failure. The next span anchors the
    /// stream wherever it starts, below the last included.
    ///
    /// A caller that loses frames, or whose next span does not start where the
    /// last one ended, resets the stream; without the reset such a span is
    /// refused. It is the discontinuity operation for any frames the stream
    /// will not be given: a loss of known length, a break of the stream's
    /// clock, or a new epoch. It takes no index and emits nothing; what was
    /// buffered before it is dropped.
    ///
    /// Re-runs the constructor rather than clearing field by field: a field
    /// added to `EmbeddingStream` cannot then be initialised in one place and
    /// forgotten in the other, which would leak state across a re-anchor.
    pub fn reset(&mut self) {
        *self = EmbeddingStream::new();
    }

    /// Consume `span` of channel 0 of `audio`. For each chunk the span
    /// completes, in order, emits one message stamped with `audio.stream()`
    /// and the chunk's span, carrying the chunk's [`Embedding`], from the
    /// first chunk after a start or a reset on. A trailing partial chunk stays
    /// buffered for the next span or a `flush`.
    ///
    /// A span of no frames returns `Ok` at once, checks nothing and emits
    /// nothing. Otherwise refused before anything changes, in this order: a
    /// stream ended by a padded `flush` ([`EmbeddingError::Ended`]); a stream
    /// stopped by an inference failure ([`EmbeddingError::Failed`]); a source
    /// of other than one channel ([`EmbeddingError::Channels`]); a span that
    /// does not start where the last ended ([`SpanError::NotContinuous`]); a
    /// source that does not hold the span ([`SpanError::NotHeld`]); both
    /// wrapped in [`EmbeddingError::Span`].
    ///
    /// An inference failure part-way through the span returns that error and
    /// stops the stream: the chunk it failed on says nothing, the messages of
    /// the chunks before it stand, and until [`reset`](EmbeddingStream::reset)
    /// every span that is not empty and every `flush` is refused with
    /// [`EmbeddingError::Failed`].
    pub fn embed(
        &mut self,
        front: &mut OwwFront,
        audio: &(impl FrameSource<i16> + ?Sized),
        span: Span,
        messages: &mut impl MessageSink<Message<Embedding>>,
    ) -> Result<(), EmbeddingError> {
        if span.is_empty() {
            return Ok(());
        }
        if self.ended {
            return Err(EmbeddingError::Ended);
        }
        if self.failed {
            return Err(EmbeddingError::Failed);
        }
        if audio.channels() != 1 {
            return Err(EmbeddingError::Channels {
                got: audio.channels(),
            });
        }
        self.cursor.check(span)?;
        check_held(audio, span)?;
        if !self.cursor.anchored() {
            self.start = span.start();
        }
        self.cursor.advance(span);
        for piece in chunks(audio, 0, span) {
            self.pending.extend(piece.iter().map(|&s| f32::from(s)));
        }
        let stream = audio.stream();
        while self.pending.len() >= CHUNK {
            let chunk: Vec<f32> = self.pending.drain(..CHUNK).collect();
            self.step(front, &chunk, stream, messages)?;
        }
        Ok(())
    }

    /// Embed a clip's trailing partial chunk, zero-padded up to a whole chunk,
    /// as upstream's chunked `predict` does at the end of a clip, and emit its
    /// message, stamped with `stream` and the padded chunk's span, which ends
    /// past the audio given. A caller embedding a continuous stream never
    /// calls it: the padding is audio its stream does not hold.
    ///
    /// It takes the stream key from its caller, who passes the stream
    /// embedded; the padded span is in that stream's indices and ends past
    /// frames the stream holds.
    ///
    /// A `flush` that embedded a padded chunk ends the stream: until
    /// [`reset`](EmbeddingStream::reset), `embed` refuses every span that is
    /// not empty and `flush` refuses, both with [`EmbeddingError::Ended`].
    /// That refusal is checked first, then the refusal of a stream stopped by
    /// an inference failure ([`EmbeddingError::Failed`]), so a `flush` of such
    /// a stream is refused although nothing waits. Otherwise a `flush` with no
    /// partial chunk waiting emits nothing and changes nothing. An inference
    /// failure in the padded chunk stops the stream as one in `embed` does.
    ///
    /// Panics if the padded chunk would end past `u64::MAX`.
    pub fn flush(
        &mut self,
        front: &mut OwwFront,
        stream: StreamKey,
        messages: &mut impl MessageSink<Message<Embedding>>,
    ) -> Result<(), EmbeddingError> {
        if self.ended {
            return Err(EmbeddingError::Ended);
        }
        if self.failed {
            return Err(EmbeddingError::Failed);
        }
        if self.pending.is_empty() {
            return Ok(());
        }
        let mut chunk: Vec<f32> = self.pending.drain(..).collect();
        chunk.resize(CHUNK, 0.0);
        self.ended = true;
        self.step(front, &chunk, stream, messages)
    }

    /// Whole chunks processed since the last start or reset. Test-only: the
    /// positions a caller needs come stamped on the messages, so nothing
    /// outside reconstructs them from a count.
    #[cfg(test)]
    fn chunks_processed(&self) -> u64 {
        self.total_chunks
    }

    /// [`step_inner`](EmbeddingStream::step_inner), stopping the stream if it
    /// fails.
    fn step(
        &mut self,
        front: &mut OwwFront,
        chunk: &[f32],
        stream: StreamKey,
        messages: &mut impl MessageSink<Message<Embedding>>,
    ) -> Result<(), EmbeddingError> {
        let stepped = self.step_inner(front, chunk, stream, messages);
        if stepped.is_err() {
            self.failed = true;
        }
        stepped
    }

    /// One chunk step: mel over (lookback + chunk), append every frame the
    /// pass produced, embed the mel window, and emit the chunk's message.
    ///
    /// Every frame is new: the lookback is shorter than [`MEL_STFT_WINDOW`], so
    /// it contributes no complete frame of its own and only supplies left
    /// context. That is what makes the count 5 for the first chunk and
    /// [`EMB_STEP`] for every chunk after.
    fn step_inner(
        &mut self,
        front: &mut OwwFront,
        chunk: &[f32],
        stream: StreamKey,
        messages: &mut impl MessageSink<Message<Embedding>>,
    ) -> Result<(), EmbeddingError> {
        debug_assert_eq!(chunk.len(), CHUNK);
        let mut input = Vec::with_capacity(self.lookback.len() + chunk.len());
        input.extend_from_slice(&self.lookback);
        input.extend_from_slice(chunk);

        let frames = front.run_mel(&input)?;
        for frame in &frames {
            self.mel_window.pop_front();
            self.mel_window.push_back(*frame);
        }
        self.total_chunks += 1;
        let emb = front.run_embedding(&self.mel_window)?;
        let chunk_start = (self.total_chunks - 1)
            .checked_mul(CHUNK_FRAMES)
            .and_then(|offset| self.start.checked_add(offset))
            .expect("a chunk starts within the frame index");
        let span =
            Span::from_len(chunk_start, CHUNK_FRAMES).expect("a chunk ends within the frame index");

        let keep = input.len().min(MEL_LOOKBACK_SAMPLES);
        self.lookback = input[input.len() - keep..].to_vec();
        messages.emit(Message {
            stream,
            span,
            body: Embedding(emb),
        });
        Ok(())
    }

    /// Appends the stream's state to `put`: the mel lookback, the samples of a
    /// chunk not yet whole, the mel window, the anchor, the cursor, the chunks
    /// processed, and whether a padded `flush` ended the stream or an
    /// inference failure stopped it. The front is a resource and is not saved.
    ///
    /// **Clocks:** the anchor and the cursor are frames of the stream's clock
    /// in the one epoch the stream has been in since it was anchored; the
    /// bytes name neither stream nor epoch.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(EMBEDDING_MARK);
        put.usize(self.lookback.len());
        put.f32s(&self.lookback);
        put.usize(self.pending.len());
        let (front, back) = self.pending.as_slices();
        put.f32s(front);
        put.f32s(back);
        for frame in &self.mel_window {
            put.f32s(frame);
        }
        put.u64(self.start);
        self.cursor.save(put);
        put.u64(self.total_chunks);
        put.bool(self.ended);
        put.bool(self.failed);
    }

    /// Restores a state [`EmbeddingStream::save`] saved. Refuses, changing
    /// nothing, another mark, a lookback that is neither empty nor whole, a
    /// chunk's worth of samples or more pending, and bytes that end early.
    ///
    /// **Clocks:** its caller answers for handing it next the span of the
    /// same stream, in the same epoch, that starts where the saved state's
    /// cursor stood, or for calling [`reset`](EmbeddingStream::reset) first.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let refused = |what| saved::Refused::Value { what };
        let mut ahead = take.clone();
        ahead.mark(EMBEDDING_MARK)?;
        let lookback_len = ahead.usize("lookback length")?;
        if lookback_len != 0 && lookback_len != MEL_LOOKBACK_SAMPLES {
            return Err(refused("lookback length"));
        }
        let lookback = ahead.f32s(lookback_len)?;
        let pending_len = ahead.usize("pending count")?;
        if pending_len >= CHUNK {
            return Err(refused("pending count"));
        }
        let pending = ahead.f32s(pending_len)?;
        let mut mel_window = VecDeque::with_capacity(EMB_WINDOW);
        for _ in 0..EMB_WINDOW {
            let mut frame = [0.0; MEL_BINS];
            ahead.f32s(MEL_BINS)?.copy_to(&mut frame);
            mel_window.push_back(frame);
        }
        let start = ahead.u64()?;
        let mut cursor = Cursor::new();
        cursor.restore(&mut ahead)?;
        let total_chunks = ahead.u64()?;
        let ended = ahead.bool("ended")?;
        let failed = ahead.bool("failed")?;
        *self = EmbeddingStream {
            lookback: lookback.iter().collect(),
            pending: pending.iter().collect(),
            mel_window,
            start,
            cursor,
            total_chunks,
            ended,
            failed,
        };
        *take = ahead;
        Ok(())
    }
}

/// [`EmbeddingStream`]'s mark in saved bytes.
const EMBEDDING_MARK: u32 = u32::from_le_bytes(*b"owe1");

/// Load one graph's bytes into a single-threaded CPU session (graph
/// optimisation level 3, one intra-op thread, ONNX Runtime's default CPU
/// execution provider), mapping any failure to an [`EmbeddingError::Load`]
/// that names the graph.
fn load_session(bytes: &[u8], graph: FrontGraph) -> Result<Session, EmbeddingError> {
    let named = |detail: String| EmbeddingError::Load { graph, detail };
    Session::builder()
        .map_err(|e| named(e.to_string()))?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| named(e.to_string()))?
        .with_intra_threads(1)
        .map_err(|e| named(e.to_string()))?
        .commit_from_memory(bytes)
        .map_err(|e| named(e.to_string()))
}

/// Map a runtime `ort` failure — or an unexpected output shape — to
/// [`EmbeddingError::Inference`], tagged with the pass (`mel`/`embedding`)
/// that produced it. A shape surprise fails closed rather than panicking.
fn inference(stage: &str, e: impl fmt::Display) -> EmbeddingError {
    EmbeddingError::Inference(format!("{stage}: {e}"))
}

#[cfg(test)]
mod tests;
