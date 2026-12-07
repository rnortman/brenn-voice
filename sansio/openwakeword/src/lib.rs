//! openWakeWord: a streaming wake-word scorer over 16 kHz mono audio, a stage
//! on the `brenn_stage` protocol.
//!
//! The caller hands over the front's two ONNX graphs and one wake head or more
//! as bytes ([`OwwModels::from_bytes`]) and audio as a span of a one-channel
//! stream of 16-bit samples, read through a [`FrameSource`]
//! ([`OwwStream::score`]). Every 1 280-sample chunk runs one mel pass and one
//! embedding, and then every head on the same sixteen-embedding window. For
//! every chunk the span completes the stream emits one [`Message`] per head,
//! in head order, each stamped with the source's stream and the chunk's span
//! and carrying a [`HeadScore`]: [`ChunkScore::Warmup`] for the five chunks
//! after a start or a reset, [`ChunkScore::Score`] after. A head's scores
//! depend on the embedding window alone, so they are the same whichever heads
//! are loaded beside it. Deciding that a score is a wake is a separate step
//! ([`OwwStream::arm`]), given a head and a threshold on every call. The
//! library opens no file, device or socket.
//!
//! **Loading.** Every graph is loaded into a session, the front's two are run
//! to seed the cold embedding history, and then every head is run once on
//! that history: a head that does not take a `[1, 16, 96]` window and answer
//! one value is refused there ([`OwwError::HeadShape`]), so models that load
//! hold no head of another shape.
//!
//! Two pieces, split so one set of loaded graphs serves any number of streams
//! while the rolling windows stay per stream:
//!
//! - [`OwwModels`] owns the ONNX sessions (mel, embedding, and one per wake
//!   head). Loaded once. `run` needs `&mut`, so one owner drives them, one
//!   stream at a time. It is a resource passed in on every call, not state.
//! - [`OwwStream`] is the stage's state, owned by the caller: the raw-PCM mel
//!   lookback, the persistent 76-frame mel window, the 16-embedding window,
//!   the chunk cursor, the next frame expected, and one wake refractory per
//!   head. It is `Clone`, and a clone continues exactly as the original would.
//!
//! **Saved state.** [`OwwStream::save`] writes the stream's state to bytes by
//! `brenn_stage::saved`'s rules, and [`OwwStream::restore`] reads them back
//! into a stream made for the same head count, which then continues exactly
//! as the saved one would, scoring with the same models. Nothing carries
//! between calls inside a session: each pass is handed its windows and gives
//! its output back, so the windows saved are the whole of it.
//!
//! **Spans.** The first span after [`OwwStream::new`] or [`OwwStream::reset`]
//! anchors the stream: its chunk grid starts at that span's first frame. Every
//! later span must start where the last one ended; one that does not is
//! refused, and a caller states a hole or a jump with `reset`. A span of no
//! frames is accepted and does nothing. Refusals are decided before anything
//! changes. An inference failure stops the stream until `reset`.
//!
//! **Timing** ([`OWW_TIMING`]). A chunk's message is emitted by the call that
//! consumes its last frame, so the lag is `CHUNK - 1` frames. The context is
//! 25 chunks, 32 000 frames: a stream anchored that many frames before a chunk,
//! on the same chunk grid, scores that chunk and every later one exactly as a
//! stream anchored earlier does. It is not [`WAKE_READINESS_SAMPLES`], which is
//! when the first score is emitted: that score still reads eleven of the seed
//! embeddings below. From the second chunk on, a mel pass reads the same
//! samples in both streams; the 76-frame mel window holds a frame of the first
//! chunk's shorter pass through chunk 10, so chunk 11's embedding is the first
//! the two share, and a score reads sixteen embeddings, so chunk 26's score is
//! the first that reads only shared ones.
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
//! zeroes its first five predictions; they are emitted as
//! [`ChunkScore::Warmup`], and the first score lands at
//! [`WAKE_READINESS_SAMPLES`].
//!
//! **Input scale.** The mel model is fed the raw 16-bit sample magnitudes as
//! `f32`, not samples normalised to `[-1, 1]`, as openWakeWord does.
//!
//! Inference allocates on every chunk and runs a model runtime: this is not
//! front-end code that can run on a microcontroller.
//!
//! **Clocks.** One input stream, so one clock, in one epoch: every span is
//! frames of the source's stream's clock in one epoch, and every message is
//! stamped with the source's stream and the chunk's span and names no epoch,
//! which the glue holding the stream holds. A head index and a score are on
//! no clock. The library reads no clock and no
//! rate: the stream's clock must have a nominal rate of
//! [`OWW_SAMPLE_RATE_HZ`], which the caller checks. Every length here is in
//! frames, and each figure in seconds or milliseconds is at that nominal
//! rate. [`OwwStream::reset`] is the discontinuity operation, for any frames
//! the stream will not be given: a loss of known length, a break of the clock
//! or a new epoch alike.

use std::collections::VecDeque;
use std::fmt;

use brenn_stage::{
    Cursor, FrameSource, Message, MessageSink, Span, SpanError, StreamKey, Timing, check_held,
    chunks, saved,
};
use ort::session::{Session, builder::GraphOptimizationLevel};
use ort::value::Tensor;

/// The sample rate the graphs take, in Hz: the nominal rate the scored
/// stream's clock must have. A caller checks its audio against it: the
/// library is given samples and cannot see their rate.
pub const OWW_SAMPLE_RATE_HZ: u32 = 16_000;

/// Mel bins per frame.
const MEL_BINS: usize = 32;
/// Mel frames per embedding-model input window.
const EMB_WINDOW: usize = 76;
/// Dimensions of one embedding.
const EMB_DIM: usize = 96;
/// Embeddings per wake-model input window.
const WAKE_WINDOW: usize = 16;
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

/// Frames after a detection's chunk end during which an [`OwwStream`]'s
/// further detections of the same head are suppressed, so one spoken phrase
/// fires once, not repeatedly: frames of the scored stream's clock, 2 s at a
/// nominal 16 kHz. Two detections of one head of one [`OwwStream`] end at
/// least this far apart; detections of different heads are not held apart.
pub const REFRACTORY_SAMPLES: u64 = 32_000;

/// Samples subtracted from a scored chunk's end to place a detection's
/// `wake_end_sample`.
///
/// A chunk's end is the exact end of the last mel frame that step fed: after
/// `N` chunks the window holds `8N - 3` frames, the last of which ends at
/// `(8N - 4) * 160 + 640 = N * 1280` past the anchor. So the chunk's end is
/// where the *audio the score saw* ends, not where the phrase ends — the wake
/// head goes on climbing for several chunks after the phrase is over (see the
/// tail of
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
/// construction or `reset()`; we emit [`ChunkScore::Warmup`] for them rather
/// than a fabricated zero, so nothing downstream can mistake a warm-up for a
/// measurement.
const WARMUP_CHUNKS: u64 = 5;

/// The audio a stream must be given after a start or a reset before it emits
/// its first score: the end of the first chunk past the five warm-up chunks,
/// 7 680 frames of the stream's clock, 0.48 s at a nominal 16 kHz. A stretch
/// of audio shorter than this is
/// never scored. It is when the first score is emitted, not when scores stop
/// depending on where the stream started: that is [`OWW_TIMING`]'s context.
pub const WAKE_READINESS_SAMPLES: u64 = (WARMUP_CHUNKS + 1) * CHUNK as u64;

/// The frames a score reads back from its chunk's end: 31 840. A score reads
/// [`WAKE_WINDOW`] embeddings, the oldest fifteen chunks back, each over
/// [`EMB_WINDOW`] mel frames, the oldest of which reads [`MEL_STFT_WINDOW`]
/// samples. Frames of the scored stream's clock; a duration only at the
/// nominal rate. [`WakeDetected::heard`] is this span, clipped at the anchor.
pub const WAKE_HEARD_SAMPLES: u64 =
    ((WAKE_WINDOW - 1) * CHUNK + (EMB_WINDOW - 1) * SAMPLES_PER_MEL_FRAME + MEL_STFT_WINDOW) as u64;

/// Chunks of context a score needs: see the module documentation, **Timing**.
const CONTEXT_CHUNKS: u64 = 25;

/// The stage's timing, in frames of the scored stream's clock: lag
/// `CHUNK - 1` (1 279), context 25 chunks (32 000), for a stream anchored on
/// the same chunk grid. A duration only at the nominal rate.
pub const OWW_TIMING: Timing = Timing {
    lag: CHUNK as u64 - 1,
    context: CONTEXT_CHUNKS * CHUNK as u64,
};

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

/// One of the chain's graphs, as an error names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwwGraph {
    /// The mel spectrogram, `melspectrogram.onnx` in upstream's release.
    Melspectrogram,
    /// The embedding model, `embedding_model.onnx` in upstream's release.
    Embedding,
    /// A wake head, such as `hey_jarvis_v0.1.onnx`, by its index in
    /// [`OwwGraphs::wake_heads`].
    WakeHead { index: usize },
}

impl fmt::Display for OwwGraph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OwwGraph::Melspectrogram => f.write_str("melspectrogram"),
            OwwGraph::Embedding => f.write_str("embedding"),
            OwwGraph::WakeHead { index } => write!(f, "wake head {index}"),
        }
    }
}

/// A failure of the openWakeWord chain: loading a graph, running it, or a
/// non-finite score from it.
#[derive(Debug, thiserror::Error)]
pub enum OwwError {
    /// A graph's bytes could not be loaded into an ONNX Runtime session. Names
    /// which graph it was and ONNX Runtime's reason; the library is
    /// never told where the bytes came from, and naming the source is the job
    /// of the code that read them.
    #[error("failed to load the openWakeWord {graph} graph: {detail}")]
    Load { graph: OwwGraph, detail: String },
    /// [`OwwGraphs::wake_heads`] was empty: models score one head or more.
    #[error("no openWakeWord wake head was given; one or more is needed")]
    NoHeads,
    /// Inference failed, or an output had an unexpected shape. Tagged with the
    /// stage (`mel`, `embedding`, `wake[<index>]`) that produced it. A head
    /// that does not take the window or answers with other than one value is
    /// refused at load as [`OwwError::HeadShape`]; scoring with loaded models
    /// fails in a head only on a runtime failure or a graph whose output
    /// depends on its input's values.
    #[error("openWakeWord inference failed: {0}")]
    Inference(String),
    /// A wake head does not take a window of 16 embeddings of 96 values and
    /// answer one score. Found when the models are loaded, by running the head
    /// once on the cold history; `detail` is ONNX Runtime's refusal of the
    /// window, or what the head answered.
    #[error(
        "openWakeWord wake head {head} is not a head of the shape scored, \
         a [1, 16, 96] window in and one score out: {detail}"
    )]
    HeadShape { head: usize, detail: String },
    /// A wake head produced a non-finite (e.g. NaN) score, reported as an
    /// error rather than left to compare false against a threshold.
    #[error("openWakeWord wake head {head} produced a non-finite score")]
    NonFiniteScore { head: usize },
    /// The stream keeps refractories for `stream` heads and the models hold
    /// `models`.
    #[error("the stream was made for {stream} wake heads and the models hold {models}")]
    Heads { stream: usize, models: usize },
    /// The source does not have the one channel the scorer reads.
    #[error("the openWakeWord scorer reads a one-channel source, and this one has {got}")]
    Channels { got: usize },
    /// The span does not start where the last one ended, and no `reset` was
    /// called between them; or the source does not hold the span asked for.
    /// Its indices are frames of the scored stream's clock, naming no stream
    /// and no epoch.
    #[error(transparent)]
    Span(#[from] SpanError),
    /// The stream was ended by a `flush` that scored a padded chunk; only a
    /// `reset` starts it again.
    #[error("the stream ended at a padded flush; reset it before scoring or flushing again")]
    Ended,
    /// An earlier call failed in inference part-way through a chunk, leaving
    /// the windows out of step with the caller's stream; only a `reset` starts
    /// it again.
    #[error(
        "an earlier inference failure stopped the stream; reset it before scoring or flushing again"
    )]
    Failed,
}

/// What one head says of one chunk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChunkScore {
    /// One of the five chunks after a start or a reset, which are not scored.
    Warmup,
    /// The head's score of the audio through the chunk's end, in `[0, 1]`.
    Score(f32),
}

/// The body of the [`Message`] stamped with a chunk's span: one head's
/// [`ChunkScore`] of that chunk. The span is frames of the scored stream's
/// clock in one epoch; the message names no epoch. The head index is on no
/// clock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeadScore {
    /// The head's index in [`OwwGraphs::wake_heads`].
    pub head: usize,
    /// What the head says of the chunk.
    pub score: ChunkScore,
}

/// The bytes of the chain's graphs, by name: byte slices in a row could be
/// swapped without the compiler noticing.
#[derive(Debug, Clone, Copy)]
pub struct OwwGraphs<'a> {
    /// The mel spectrogram graph.
    pub melspectrogram: &'a [u8],
    /// The embedding graph.
    pub embedding: &'a [u8],
    /// The wake heads, in the order their scores are numbered: one or more.
    pub wake_heads: &'a [&'a [u8]],
}

/// A threshold-crossing wake, fired outside the refractory window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WakeDetected {
    pub score: f32,
    /// Index in the caller's stream one chunk before the end of the audio the
    /// firing score saw — approximately where the wake phrase completes. A
    /// frame index of the scored stream's clock, in the epoch of the chunk
    /// passed to `arm`; it names neither stream nor epoch.
    pub wake_end_sample: u64,
    /// The audio the firing score read: `[max(anchor, end -
    /// WAKE_HEARD_SAMPLES), end)` for a firing chunk ending at `end`, where
    /// `anchor` is the first frame of the span that anchored the stream after
    /// its start or last reset. Clipped at the anchor because nothing before
    /// it was given; before a stream's 25th chunk part of what the score read
    /// is the seed history, which is no frame of the stream. Frame indices of
    /// the scored stream's clock, in the epoch of the chunk passed to `arm`;
    /// it names neither stream nor epoch.
    pub heard: Span,
}

/// The openWakeWord ONNX sessions, loaded once: the front's two and one per
/// wake head. The rolling state that makes scoring incremental lives in
/// [`OwwStream`], not here, so one `OwwModels` drives any number of streams.
pub struct OwwModels {
    mel: Session,
    embedding: Session,
    /// One session per head, in head order; never empty.
    wakes: Vec<Session>,
    /// Embedding history a cold [`OwwStream`] starts from: the last
    /// [`WAKE_WINDOW`] embeddings of [`cold_seed_noise`], computed at load.
    /// Derived from the models rather than committed as a tensor, so a model
    /// swap re-derives it and it cannot go stale.
    cold_history: [[f32; EMB_DIM]; WAKE_WINDOW],
}

impl OwwModels {
    /// Load the graphs from their bytes and compute the cold embedding
    /// history. No head is refused ([`OwwError::NoHeads`]) before anything is
    /// loaded. Fails with [`OwwError::Load`] naming the graph whose bytes did
    /// not load and ONNX Runtime's reason; bytes that are not a loadable graph
    /// are an error, never a detector that answers wrongly. A seeding failure
    /// (a mel or embedding graph of the wrong shape) is [`OwwError::Inference`]:
    /// a stream is never left un-seeded.
    ///
    /// Last, every head is run once, in index order, on the cold history, a
    /// real `[1, 16, 96]` window, as scoring runs it: a head that does not
    /// take the window, or whose first output is not one `f32` value, is
    /// [`OwwError::HeadShape`] naming the first such head, and no models are
    /// returned. The value is not judged: a head that answers one value that
    /// is not finite loads, and fails at its first score with
    /// [`OwwError::NonFiniteScore`]. The run changes nothing a later score
    /// reads.
    pub fn from_bytes(graphs: &OwwGraphs<'_>) -> Result<OwwModels, OwwError> {
        if graphs.wake_heads.is_empty() {
            return Err(OwwError::NoHeads);
        }
        let mut mel = load_session(graphs.melspectrogram, OwwGraph::Melspectrogram)?;
        let mut embedding = load_session(graphs.embedding, OwwGraph::Embedding)?;
        let mut wakes = graphs
            .wake_heads
            .iter()
            .enumerate()
            .map(|(index, bytes)| load_session(bytes, OwwGraph::WakeHead { index }))
            .collect::<Result<Vec<_>, _>>()?;
        // Seeded before the struct exists, so there is no moment at which
        // `cold_history` holds the placeholder the seeding replaces.
        let cold_history = compute_cold_history(&mut mel, &mut embedding)?;
        check_head_shapes(&mut wakes, &cold_history)?;
        Ok(OwwModels {
            mel,
            embedding,
            wakes,
            cold_history,
        })
    }

    /// How many wake heads are loaded: one or more.
    pub fn heads(&self) -> usize {
        self.wakes.len()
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
    /// Run wake head `head` over the current 16-embedding window → one sigmoid
    /// score. A head that answers with other than one value is
    /// [`OwwError::Inference`], and a non-finite score is an error, never a
    /// silent below-threshold. Both name the head's index.
    fn run_wake(
        &mut self,
        head: usize,
        emb_window: &VecDeque<[f32; EMB_DIM]>,
    ) -> Result<f32, OwwError> {
        let score = run_head_session(&mut self.wakes[head], emb_window)
            .map_err(|e| inference(&format!("wake[{head}]"), e))?;
        if !score.is_finite() {
            return Err(OwwError::NonFiniteScore { head });
        }
        Ok(score)
    }
}

/// One head's pass over one session: a window of [`WAKE_WINDOW`] embeddings,
/// as a `[1, 16, 96]` tensor, → the one value of the head's first output,
/// unjudged. Fails with the runtime's reason, or with the count of values
/// when the first output is not exactly one `f32`.
fn run_head_session<'a>(
    session: &mut Session,
    emb_window: impl IntoIterator<Item = &'a [f32; EMB_DIM]>,
) -> Result<f32, String> {
    let mut flat = Vec::with_capacity(WAKE_WINDOW * EMB_DIM);
    for emb in emb_window {
        flat.extend_from_slice(emb);
    }
    let tensor = Tensor::from_array((vec![1_i64, WAKE_WINDOW as i64, EMB_DIM as i64], flat))
        .map_err(|e| e.to_string())?;
    let outputs = session
        .run(ort::inputs![tensor])
        .map_err(|e| e.to_string())?;
    if outputs.len() == 0 {
        return Err("model produced no outputs".to_owned());
    }
    let (_shape, data) = outputs[0]
        .try_extract_tensor::<f32>()
        .map_err(|e| e.to_string())?;
    let &[score] = data else {
        return Err(format!(
            "model produced {} values where one score is read",
            data.len()
        ));
    };
    Ok(score)
}

/// Run every head once on `cold_history`, in index order, refusing the first
/// that does not take the window or does not answer one `f32` value as
/// [`OwwError::HeadShape`]. The value is not judged.
fn check_head_shapes(
    wakes: &mut [Session],
    cold_history: &[[f32; EMB_DIM]; WAKE_WINDOW],
) -> Result<(), OwwError> {
    for (head, session) in wakes.iter_mut().enumerate() {
        run_head_session(session, cold_history)
            .map_err(|detail| OwwError::HeadShape { head, detail })?;
    }
    Ok(())
}

/// One stream's rolling openWakeWord state. Drive it with
/// [`score`](OwwStream::score) as audio arrives, [`flush`](OwwStream::flush) at
/// a clip's trailing partial chunk, and [`reset`](OwwStream::reset) on a
/// discontinuity. [`arm`](OwwStream::arm) applies a threshold and the
/// refractory to a scored chunk.
///
/// One input stream, one clock, one epoch: every span is frames of the
/// source's stream's clock in one epoch, and messages are stamped with the
/// source's stream and the chunk's span, naming no epoch. `reset` is the
/// discontinuity operation, for any frames the stream will not be given: a
/// loss of known length, a break or a new epoch; it takes no index and emits
/// nothing, and what was buffered before it is dropped.
///
/// The invariant that keeps a placeholder out of the wake head: `emb_window` is
/// either empty — no chunk stepped since the last start or reset — or a full
/// [`WAKE_WINDOW`] of real embeddings, the first step installing
/// [`OwwModels::cold_history`] before it pushes its own. A partially-filled
/// window is a state the type never enters, and
/// [`run_wake`](OwwModels::run_wake) is reached only from
/// [`step`](OwwStream::step), after that install.
///
/// A stream is made for a count of heads and keeps one refractory per head;
/// it is driven only with models of that many heads.
#[derive(Clone)]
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
    /// Frame index of the first frame of the anchoring span; the chunk grid
    /// starts there. Meaningless while the cursor is unanchored.
    start: u64,
    /// Where the next span must start; unanchored until a span anchors the
    /// stream after `new` or `reset`.
    cursor: Cursor,
    /// Number of complete audio chunks processed since the last start or reset.
    total_chunks: u64,
    /// Per head: no detection of that head fires while a chunk's end is below
    /// this. Its length is the head count the stream was made for.
    refractory_until: Vec<u64>,
    /// Set by a `flush` that scored a padded chunk: the windows then hold audio
    /// the caller's stream does not, and only `reset` clears it.
    ended: bool,
    /// Set by a `score` or `flush` whose chunk step failed: the step may have
    /// consumed the chunk's samples without counting the chunk, or advanced
    /// the windows without the lookback, and only `reset` clears it.
    failed: bool,
}

impl OwwStream {
    /// A fresh stream with cold rolling state, anchored by the first span it
    /// is given, keeping a refractory for each of `heads` heads. Takes no
    /// models: the embedding history is installed by the first
    /// [`step`](OwwStream::step), which already holds them, and models of
    /// another head count are refused by `score` and `flush`.
    pub fn new(heads: usize) -> OwwStream {
        OwwStream {
            lookback: Vec::new(),
            pending: VecDeque::new(),
            mel_window: VecDeque::from(vec![[MEL_COLD_FILL; MEL_BINS]; EMB_WINDOW]),
            emb_window: VecDeque::new(),
            start: 0,
            cursor: Cursor::new(),
            total_chunks: 0,
            refractory_until: vec![0; heads],
            ended: false,
            failed: false,
        }
    }

    /// State a discontinuity: clear all rolling state back to cold-start — the
    /// buffered partial chunk, the refractory, the end set by a padded
    /// `flush` or an inference failure, and the embedding window, so the next
    /// step re-installs the seed history and the warm-up starts over. The next
    /// span anchors the stream wherever it starts, below the last included.
    /// The head count is kept.
    ///
    /// A caller that loses frames, or whose next span does not start where the
    /// last one ended, resets the stream; without the reset such a span is
    /// refused. It is the discontinuity operation for any frames the stream
    /// will not be given: a loss of known length, a break of the stream's
    /// clock, or a new epoch. It takes no index and emits nothing; what was
    /// buffered before it is dropped.
    ///
    /// Re-runs the constructor rather than clearing field by field: a field
    /// added to `OwwStream` cannot then be initialised in one place and
    /// forgotten in the other, which would leak state across a re-anchor.
    pub fn reset(&mut self) {
        *self = OwwStream::new(self.refractory_until.len());
    }

    /// Consume `span` of channel 0 of `audio`. For each chunk the span
    /// completes, in order, emits one message per head, in head order, each
    /// stamped with `audio.stream()` and the chunk's span:
    /// [`ChunkScore::Warmup`] for the first [`WARMUP_CHUNKS`] chunks after a
    /// start or a reset, [`ChunkScore::Score`] after. A trailing partial chunk
    /// stays buffered for the next span or a `flush`.
    ///
    /// A span of no frames returns `Ok` at once, checks nothing and emits
    /// nothing. Otherwise refused before anything changes, in this order: a
    /// stream ended by a padded `flush` ([`OwwError::Ended`]); a stream stopped
    /// by an inference failure ([`OwwError::Failed`]); models of another head
    /// count than the stream's ([`OwwError::Heads`]); a source of other than
    /// one channel ([`OwwError::Channels`]); a span that does not start where
    /// the last ended ([`SpanError::NotContinuous`]); a source that does not
    /// hold the span ([`SpanError::NotHeld`]); both wrapped in
    /// [`OwwError::Span`].
    ///
    /// An inference failure part-way through the span returns that error and
    /// stops the stream: the chunk it failed on says nothing for any head, the
    /// messages of the chunks before it stand, and until
    /// [`reset`](OwwStream::reset) every span that is not empty and every
    /// `flush` is refused with [`OwwError::Failed`].
    pub fn score(
        &mut self,
        models: &mut OwwModels,
        audio: &(impl FrameSource<i16> + ?Sized),
        span: Span,
        messages: &mut impl MessageSink<Message<HeadScore>>,
    ) -> Result<(), OwwError> {
        if span.is_empty() {
            return Ok(());
        }
        if self.ended {
            return Err(OwwError::Ended);
        }
        if self.failed {
            return Err(OwwError::Failed);
        }
        self.check_heads(models)?;
        if audio.channels() != 1 {
            return Err(OwwError::Channels {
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
            self.step(models, &chunk, stream, messages)?;
        }
        Ok(())
    }

    /// Refuse models of another head count than the stream was made for.
    fn check_heads(&self, models: &OwwModels) -> Result<(), OwwError> {
        if models.heads() == self.refractory_until.len() {
            Ok(())
        } else {
            Err(OwwError::Heads {
                stream: self.refractory_until.len(),
                models: models.heads(),
            })
        }
    }

    /// [`step_inner`](OwwStream::step_inner), stopping the stream if it fails.
    fn step(
        &mut self,
        models: &mut OwwModels,
        chunk: &[f32],
        stream: StreamKey,
        messages: &mut impl MessageSink<Message<HeadScore>>,
    ) -> Result<(), OwwError> {
        let stepped = self.step_inner(models, chunk, stream, messages);
        if stepped.is_err() {
            self.failed = true;
        }
        stepped
    }

    /// Whole chunks processed since the last start or reset. Test-only: the
    /// positions a caller needs come stamped on the messages, so nothing
    /// outside reconstructs them from a count.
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
    /// as upstream's chunked `predict` does at the end of a clip, and emit its
    /// messages, one per head in head order, stamped with `stream` and the
    /// padded chunk's span, which ends
    /// past the audio given. A caller scoring a continuous stream never calls
    /// it: the padding is audio its stream does not hold.
    ///
    /// It takes the stream key from its caller, who passes the stream scored;
    /// the padded span is in that stream's indices and ends past frames the
    /// stream holds.
    ///
    /// A `flush` that scored a padded chunk ends the stream: until
    /// [`reset`](OwwStream::reset), `score` refuses every span that is not
    /// empty and `flush` refuses, both with [`OwwError::Ended`]. That refusal
    /// is checked first, then the refusal of a stream stopped by an inference
    /// failure ([`OwwError::Failed`]), so a `flush` of such a stream is
    /// refused although nothing waits, then models of another head count
    /// ([`OwwError::Heads`]). Otherwise
    /// a `flush` with no partial chunk waiting emits nothing and changes
    /// nothing. An inference failure in the padded chunk stops the stream as
    /// one in `score` does.
    ///
    /// Panics if the padded chunk would end past `u64::MAX`.
    pub fn flush(
        &mut self,
        models: &mut OwwModels,
        stream: StreamKey,
        messages: &mut impl MessageSink<Message<HeadScore>>,
    ) -> Result<(), OwwError> {
        if self.ended {
            return Err(OwwError::Ended);
        }
        if self.failed {
            return Err(OwwError::Failed);
        }
        self.check_heads(models)?;
        if self.pending.is_empty() {
            return Ok(());
        }
        let mut chunk: Vec<f32> = self.pending.drain(..).collect();
        chunk.resize(CHUNK, 0.0);
        self.ended = true;
        self.step(models, &chunk, stream, messages)
    }

    /// Decide whether a scored chunk is a wake of head `head`, at `threshold`:
    /// `head`, `chunk` and `score` are the head, span and score of a message
    /// whose body holds a [`ChunkScore::Score`]. `chunk` is a span of the
    /// scored stream's clock.
    ///
    /// This is where a caller applies what it knows from elsewhere: it chooses
    /// the threshold for this chunk, and may choose a different one for the
    /// next. The comparison is strict — the chunk fires when its score is above
    /// `threshold` and it lies outside the refractory window. A threshold of 1
    /// or more never fires, a negative one fires on any scored chunk outside the
    /// refractory, and NaN never fires; the value is not range-checked.
    ///
    /// The refractory is per head: a fire of one head suppresses that head and
    /// no other. A fire starts it, `REFRACTORY_SAMPLES` (32 000 frames of
    /// the scored stream's clock, 2 s at a nominal 16 kHz) from the
    /// firing chunk's end and saturating at `u64::MAX`, whatever thresholds
    /// later calls are given; the detection is placed one chunk before the end
    /// of the audio the score saw, and carries that audio's span as
    /// [`WakeDetected::heard`].
    ///
    /// Readiness is not re-checked here. [`step`](OwwStream::step) is the single
    /// gate: a warm-up chunk's message carries no score, so a second guard on
    /// this side could only ever disagree with the first.
    ///
    /// Panics if `head` is not below the head count the stream was made for.
    pub fn arm(
        &mut self,
        head: usize,
        chunk: Span,
        score: f32,
        threshold: f32,
    ) -> Option<WakeDetected> {
        let end = chunk.end();
        let until = &mut self.refractory_until[head];
        if score > threshold && end >= *until {
            *until = end.saturating_add(REFRACTORY_SAMPLES);
            let from = end.saturating_sub(WAKE_HEARD_SAMPLES).max(self.start);
            Some(WakeDetected {
                score,
                wake_end_sample: end.saturating_sub(WAKE_END_LAG_SAMPLES),
                heard: Span::new(from.min(end), end).expect("the start is clamped to the end"),
            })
        } else {
            None
        }
    }

    /// One chunk step: install the seed embedding history if this is the first
    /// step since a start or reset, mel over (lookback + chunk), append every
    /// frame the pass produced, and drive the embedding window and every head
    /// once per processed chunk. The chunk's messages are emitted once every
    /// head has scored it: a chunk on which any head fails emits nothing.
    ///
    /// Every frame is new: the lookback is shorter than [`MEL_STFT_WINDOW`], so
    /// it contributes no complete frame of its own and only supplies left
    /// context. That is what makes the count 5 for the first chunk and
    /// [`EMB_STEP`] for every chunk after.
    fn step_inner(
        &mut self,
        models: &mut OwwModels,
        chunk: &[f32],
        stream: StreamKey,
        messages: &mut impl MessageSink<Message<HeadScore>>,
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
        let chunk_start = (self.total_chunks - 1)
            .checked_mul(CHUNK as u64)
            .and_then(|offset| self.start.checked_add(offset))
            .expect("a chunk starts within the frame index");
        let span =
            Span::from_len(chunk_start, CHUNK as u64).expect("a chunk ends within the frame index");
        let scores = if self.total_chunks > WARMUP_CHUNKS {
            (0..models.heads())
                .map(|head| Ok(ChunkScore::Score(models.run_wake(head, &self.emb_window)?)))
                .collect::<Result<Vec<_>, OwwError>>()?
        } else {
            vec![ChunkScore::Warmup; models.heads()]
        };

        let keep = input.len().min(MEL_LOOKBACK_SAMPLES);
        self.lookback = input[input.len() - keep..].to_vec();
        for (head, score) in scores.into_iter().enumerate() {
            messages.emit(Message {
                stream,
                span,
                body: HeadScore { head, score },
            });
        }
        Ok(())
    }

    /// Appends the stream's state to `put`: the head count, the mel lookback,
    /// the samples of a chunk not yet whole, the mel window, the embedding
    /// window, the anchor, the cursor, the chunks processed, each head's
    /// refractory, and whether a padded `flush` ended the stream or an
    /// inference failure stopped it. The models are a resource and are not
    /// saved.
    ///
    /// **Clocks:** the anchor, the cursor and the refractories are frames of
    /// the scored stream's clock in the one epoch the stream has been in since
    /// it was anchored; the bytes name neither stream nor epoch.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(OWW_MARK);
        put.usize(self.refractory_until.len());
        put.usize(self.lookback.len());
        put.f32s(&self.lookback);
        put.usize(self.pending.len());
        let (front, back) = self.pending.as_slices();
        put.f32s(front);
        put.f32s(back);
        for frame in &self.mel_window {
            put.f32s(frame);
        }
        put.usize(self.emb_window.len());
        for emb in &self.emb_window {
            put.f32s(emb);
        }
        put.u64(self.start);
        self.cursor.save(put);
        put.u64(self.total_chunks);
        for &until in &self.refractory_until {
            put.u64(until);
        }
        put.bool(self.ended);
        put.bool(self.failed);
    }

    /// Restores a state [`OwwStream::save`] saved into a stream made for the
    /// same head count. Refuses, changing nothing, another mark, another head
    /// count, a lookback that is neither empty nor whole, a chunk's worth of
    /// samples or more pending, an embedding window that is neither empty nor
    /// full, and bytes that end early. A stream not stopped by a failure is
    /// also refused for an empty embedding window beside chunks processed or a
    /// full one beside none; a first step that failed leaves its window full
    /// and no chunk counted, and the stopped stream scores nothing until
    /// [`reset`](OwwStream::reset) empties it. Each head's refractory is
    /// restored by position in the models' heads and no head is named, so its
    /// caller answers for the state having been saved under the same heads in
    /// the same order.
    ///
    /// **Clocks:** its caller answers for handing it next the span of the
    /// same stream, in the same epoch, that starts where the saved state's
    /// cursor stood, or for calling [`reset`](OwwStream::reset) first.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let refused = |what| saved::Refused::Value { what };
        let mut ahead = take.clone();
        ahead.mark(OWW_MARK)?;
        let heads = ahead.usize("head count")?;
        if heads != self.refractory_until.len() {
            return Err(refused("head count"));
        }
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
        let emb_len = ahead.usize("embedding window length")?;
        if emb_len != 0 && emb_len != WAKE_WINDOW {
            return Err(refused("embedding window length"));
        }
        let mut emb_window = VecDeque::with_capacity(WAKE_WINDOW);
        for _ in 0..emb_len {
            let mut emb = [0.0; EMB_DIM];
            ahead.f32s(EMB_DIM)?.copy_to(&mut emb);
            emb_window.push_back(emb);
        }
        let start = ahead.u64()?;
        let mut cursor = Cursor::new();
        cursor.restore(&mut ahead)?;
        let total_chunks = ahead.u64()?;
        let mut refractory_until = vec![0; heads];
        for until in &mut refractory_until {
            *until = ahead.u64()?;
        }
        let ended = ahead.bool("ended")?;
        let failed = ahead.bool("failed")?;
        if !failed && (total_chunks == 0) != emb_window.is_empty() {
            return Err(refused("chunks processed"));
        }
        *self = OwwStream {
            lookback: lookback.iter().collect(),
            pending: pending.iter().collect(),
            mel_window,
            emb_window,
            start,
            cursor,
            total_chunks,
            refractory_until,
            ended,
            failed,
        };
        *take = ahead;
        Ok(())
    }
}

/// [`OwwStream`]'s mark in saved bytes.
const OWW_MARK: u32 = u32::from_le_bytes(*b"oww1");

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
/// `wake[<index>]`) that produced it. A shape surprise fails closed rather than
/// panicking.
fn inference(stage: &str, e: impl std::fmt::Display) -> OwwError {
    OwwError::Inference(format!("{stage}: {e}"))
}

#[cfg(test)]
mod tests;
