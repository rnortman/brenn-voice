//! Silero VAD: a speech-versus-non-speech scorer over 16 kHz mono audio, a
//! stage on the `brenn_stage` protocol.
//!
//! The caller hands over the model as bytes ([`SileroModel::from_bytes`], or
//! the committed graph, [`GRAPH`]) and audio as a span of a one-channel
//! stream of 16-bit samples, read through a [`FrameSource`]
//! ([`SileroVad::score`]). For every 512-frame chunk the span completes the
//! stage says one [`Message`] of a [`SpeechProbability`], stamped with the
//! source's stream and the chunk's span. The library opens no file, device or
//! socket.
//!
//! The model and the stage's state are separate. A [`SileroModel`] holds the
//! ONNX Runtime session and carries no per-stream state, so one model can serve
//! any number of streams, driven one call at a time; it is a resource passed on
//! every call. A [`SileroVad`] is one stream's state: the recurrent state, the
//! carried context, the place in the stream, and the frames of a chunk not yet
//! complete. It is `Clone`, and a clone continues exactly as the original
//! would.
//!
//! **Saved state.** [`SileroVad::save`] writes the stream's state to bytes
//! by `brenn_stage::saved`'s rules, and [`SileroVad::restore`] reads them
//! back into a stage that then continues exactly as the saved one would,
//! scoring with the same model. Nothing carries between calls inside the
//! model's session: each inference is handed the recurrent state and gives
//! the next back, so the state saved is the whole of it.
//!
//! **Spans.** The first span after [`SileroVad::new`] or [`SileroVad::reset`]
//! anchors the stream: its chunk grid starts at that span's first frame. Every
//! later span must start where the last one ended; one that does not is
//! refused, and a caller states a hole or a jump with `reset`. Frames short of
//! a chunk are kept for the next span. A span of no frames is accepted and
//! does nothing. Refusals are decided before anything changes. An inference
//! failure stops the stream until `reset`.
//!
//! **Timing** ([`SILERO_TIMING`]). A chunk's message is said by the call that
//! consumes its last frame, so the lag is `SILERO_CHUNK - 1` frames. The
//! context is five chunks, 2 560 frames. The state is recurrent, and a
//! chunk's probability never becomes independent of where the stream
//! started, so the figure is for this state: a stream started cold (after
//! `new` or `reset`) that many frames or more before a chunk, on the same
//! chunk grid, scores the chunk within 0.3 of a stream started at the running
//! speech's beginning, wherever that earlier stream scores the chunk at or
//! below 0.2 or at or above 0.8. Past the context, then, a chunk the earlier
//! stream scores at 0.8 or more is scored at 0.5 or more, and one it scores
//! at 0.2 or less at 0.5 or less. Five chunks is the least count that does
//! this. The figure promises two things not:
//!
//! - Nearer its start than the context, a cold stream may score plain speech
//!   as silence.
//! - Where the earlier stream scores a chunk between 0.2 and 0.8, the figure
//!   promises nothing at any distance from the start. There the model's
//!   answer depends on what it heard over many seconds: two streams started
//!   seconds apart were measured half the range apart, and the same audio
//!   heard a second time by one stream scored differently.
//!
//! It was measured on running speech built from the two committed test clips,
//! with a cold stream started at every chunk of it; on silence a stream
//! settles at once.
//!
//! The model's invocation contract has one trap worth stating up front: it is
//! fed [`SILERO_CONTEXT`] + [`SILERO_CHUNK`] = 576 samples per step, not the 512
//! it advances by. Fed the bare chunk, it scores speech at P≈0.003, confidently
//! and stably wrong, and nothing complains, because the graph's `input` dims are
//! dynamic. The stage does the carrying.
//!
//! Inference allocates on every chunk and runs a model runtime: this is not
//! front-end code that can run on a microcontroller.
//!
//! **Clocks.** One input stream, so one clock, in one epoch: every span is
//! frames of the source's stream's clock in one epoch, and every message is
//! stamped with the source's stream and the chunk's span and names no epoch,
//! which the glue holding the stream holds. The library reads no clock and no
//! rate: the stream's clock must have a nominal rate of
//! [`SILERO_SAMPLE_RATE`], which the caller checks. Every length here is in
//! frames, a duration only at that nominal rate. [`SileroVad::reset`] is the
//! discontinuity operation, for any frames the stream will not be given: a
//! loss of known length, a break of the clock or a new epoch alike. A
//! probability is on no clock.

use brenn_stage::{
    Cursor, FrameSource, Message, MessageSink, Span, SpanError, StreamKey, Timing, check_held,
    chunks, saved,
};
use ort::session::{Session, builder::GraphOptimizationLevel};
use ort::value::Tensor;
use speech_probability::SpeechProbability;

/// Frames per Silero chunk (32 ms at a nominal 16 kHz), frames of the
/// stream's clock: the stage says one probability per chunk.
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

/// Chunks of context a probability needs: see the module documentation,
/// **Timing**.
const CONTEXT_CHUNKS: u64 = 5;

/// The stage's timing, in frames of the scored stream's clock: lag
/// `SILERO_CHUNK - 1` (511); context 5 chunks (2 560 frames), for a stream
/// started cold on the same chunk grid, within 0.3 of a stream started
/// earlier wherever that one scores at or below 0.2 or at or above 0.8, and
/// promising nothing between (module documentation, **Timing**). A duration
/// only at the nominal rate.
pub const SILERO_TIMING: Timing = Timing {
    lag: SILERO_CHUNK as u64 - 1,
    context: CONTEXT_CHUNKS * SILERO_CHUNK as u64,
};

/// The committed graph, `model/silero_vad.onnx`, under the MIT licence in
/// `model/LICENSE`: the bytes `model/README.md` pins.
pub const GRAPH: &[u8] = include_bytes!("../model/silero_vad.onnx");

/// A failure of the Silero VAD stage: loading the model, a span refused,
/// running the model, or a non-finite score from it.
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
    /// The source does not have the one channel the scorer reads.
    #[error("the Silero VAD scorer reads a one-channel source, and this one has {got}")]
    Channels { got: usize },
    /// The span does not start where the last one ended, and no `reset` was
    /// called between them; or the source does not hold the span asked for.
    /// Its indices are frames of the scored stream's clock, naming no stream
    /// and no epoch.
    #[error(transparent)]
    Span(#[from] SpanError),
    /// An earlier call failed in inference, leaving the recurrent state out
    /// of step with the caller's stream; only a `reset` starts it again.
    #[error("an earlier inference failure stopped the stream; reset it before scoring again")]
    Failed,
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

/// One stream's Silero state, owned by the caller. Cold-starts from zeros and
/// is anchored by the first span it is given; drive it with
/// [`score`](SileroVad::score) and [`reset`](SileroVad::reset) it on a
/// discontinuity in the stream, so classification never carries state across
/// a hole.
#[derive(Clone)]
pub struct SileroVad {
    state: Vec<f32>,
    /// Trailing [`SILERO_CONTEXT`] samples of the previous chunk, prepended to
    /// the next one. Zeros at cold start.
    context: Vec<f32>,
    /// Where the next span must start; unanchored until a span anchors the
    /// stream after `new` or `reset`.
    cursor: Cursor,
    /// Samples of the chunk not yet complete, from frame `pending_start`.
    pending: Vec<i16>,
    /// Frame index of the first frame of `pending`: the start of the next
    /// chunk on the grid. Meaningless while the cursor is unanchored.
    pending_start: u64,
    /// Set by a `score` whose chunk failed in inference; only `reset` clears
    /// it.
    failed: bool,
}

impl Default for SileroVad {
    fn default() -> SileroVad {
        SileroVad::new()
    }
}

impl SileroVad {
    /// A fresh stage with zeroed recurrent state and context, anchored by the
    /// first span it is given.
    pub fn new() -> SileroVad {
        SileroVad {
            state: vec![0.0; SILERO_STATE_LEN],
            context: vec![0.0; SILERO_CONTEXT],
            cursor: Cursor::new(),
            pending: Vec::with_capacity(SILERO_CHUNK),
            pending_start: 0,
            failed: false,
        }
    }

    /// State a discontinuity: clear the recurrent state, the carried context,
    /// the frames of a chunk not yet complete and a stop set by an inference
    /// failure, back to cold start. The next span anchors the stream wherever
    /// it starts. The context is audio from before the hole, so carrying it
    /// across would prepend unrelated samples to the first chunk after it.
    ///
    /// The discontinuity operation, for any frames the stage will not be
    /// given: a loss of known length, a break of the stream's clock, or a new
    /// epoch. It takes no index and says nothing; what was buffered before it
    /// is dropped.
    pub fn reset(&mut self) {
        *self = SileroVad::new();
    }

    /// Consume `span` of channel 0 of `audio`. Says one message per chunk the
    /// span completes, in order, stamped with `audio.stream()` and the chunk's
    /// span on the grid the anchoring span started; the body is the chunk's
    /// P(speech), finite and in `[0, 1]`. Frames short of a chunk are kept for
    /// the next span.
    ///
    /// A span of no frames returns `Ok` at once, checks nothing and says
    /// nothing. Otherwise refused before anything changes, in this order: a
    /// stream stopped by an inference failure ([`SileroError::Failed`]); a
    /// source of other than one channel ([`SileroError::Channels`]); a span
    /// that does not start where the last ended
    /// ([`SpanError::NotContinuous`]); a source that does not hold the span
    /// ([`SpanError::NotHeld`]); both wrapped in [`SileroError::Span`].
    ///
    /// An inference failure part-way through the span returns that error and
    /// stops the stream: the messages already said stand, and until
    /// [`reset`](SileroVad::reset) every span that is not empty is refused
    /// with [`SileroError::Failed`].
    ///
    /// **Clocks:** `span` is frames of `audio`'s stream's clock in the one
    /// epoch the stream has been in since it was anchored; every message's
    /// span is on that clock and names no epoch.
    pub fn score(
        &mut self,
        model: &mut SileroModel,
        audio: &(impl FrameSource<i16> + ?Sized),
        span: Span,
        said: &mut impl MessageSink<Message<SpeechProbability>>,
    ) -> Result<(), SileroError> {
        if span.is_empty() {
            return Ok(());
        }
        if self.failed {
            return Err(SileroError::Failed);
        }
        if audio.channels() != 1 {
            return Err(SileroError::Channels {
                got: audio.channels(),
            });
        }
        self.cursor.check(span)?;
        check_held(audio, span)?;
        if !self.cursor.anchored() {
            self.pending_start = span.start();
        }
        self.cursor.advance(span);
        let stream = audio.stream();
        for mut piece in chunks(audio, 0, span) {
            while !piece.is_empty() {
                let take = (SILERO_CHUNK - self.pending.len()).min(piece.len());
                self.pending.extend_from_slice(&piece[..take]);
                piece = &piece[take..];
                if self.pending.len() == SILERO_CHUNK {
                    self.chunk(model, stream, said)?;
                }
            }
        }
        Ok(())
    }

    /// Score the complete chunk in `pending`, say its message and move the
    /// grid on one chunk; stop the stream if inference fails.
    fn chunk(
        &mut self,
        model: &mut SileroModel,
        stream: StreamKey,
        said: &mut impl MessageSink<Message<SpeechProbability>>,
    ) -> Result<(), SileroError> {
        let chunk: &[i16; SILERO_CHUNK] = self
            .pending
            .as_slice()
            .try_into()
            .expect("a chunk is scored when it is complete");
        let p = match push(&mut self.state, &mut self.context, model, chunk) {
            Ok(p) => p,
            Err(e) => {
                self.failed = true;
                return Err(e);
            }
        };
        let span = Span::from_len(self.pending_start, SILERO_CHUNK as u64)
            .expect("a chunk ends within the frame index");
        self.pending.clear();
        self.pending_start = span.end();
        said.emit(Message {
            stream,
            span,
            body: SpeechProbability { p },
        });
        Ok(())
    }

    /// Appends the stream's state to `put`: the recurrent state, the carried
    /// context, the cursor, the frames of the chunk not yet complete with the
    /// frame they start at, and whether an inference failure stopped the
    /// stream. The model is a resource and is not saved.
    ///
    /// **Clocks:** the cursor and `pending_start` are frames of the scored
    /// stream's clock in the one epoch the stream has been in since it was
    /// anchored; the bytes name neither stream nor epoch.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(SILERO_MARK);
        put.f32s(&self.state);
        put.f32s(&self.context);
        self.cursor.save(put);
        put.usize(self.pending.len());
        for &sample in &self.pending {
            put.i16(sample);
        }
        put.u64(self.pending_start);
        put.bool(self.failed);
    }

    /// Restores a state [`SileroVad::save`] saved. Refuses, changing nothing,
    /// another mark, a pending count of a whole chunk or more, and bytes that
    /// end early.
    ///
    /// **Clocks:** its caller answers for handing it next the span of the
    /// same stream, in the same epoch, that starts where the saved state's
    /// cursor stood, or for calling [`reset`](SileroVad::reset) first.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let mut ahead = take.clone();
        ahead.mark(SILERO_MARK)?;
        let state = ahead.f32s(SILERO_STATE_LEN)?;
        let context = ahead.f32s(SILERO_CONTEXT)?;
        let mut cursor = Cursor::new();
        cursor.restore(&mut ahead)?;
        let count = ahead.usize("pending count")?;
        if count >= SILERO_CHUNK {
            return Err(saved::Refused::Value {
                what: "pending count",
            });
        }
        let mut pending = Vec::with_capacity(SILERO_CHUNK);
        for _ in 0..count {
            pending.push(ahead.i16()?);
        }
        let pending_start = ahead.u64()?;
        let failed = ahead.bool("failed")?;
        let mut back = SileroVad::new();
        state.copy_to(&mut back.state);
        context.copy_to(&mut back.context);
        back.cursor = cursor;
        back.pending = pending;
        back.pending_start = pending_start;
        back.failed = failed;
        *take = ahead;
        *self = back;
        Ok(())
    }
}

/// [`SileroVad`]'s mark in saved bytes.
const SILERO_MARK: u32 = u32::from_le_bytes(*b"svd1");

/// Classify one chunk, advancing the recurrent state and the carried context,
/// and return P(speech). Samples are normalized to `[-1, 1]` and the previous
/// chunk's trailing [`SILERO_CONTEXT`] samples are prepended before inference:
/// the model reads `SILERO_CONTEXT + SILERO_CHUNK` samples per step while
/// advancing by `SILERO_CHUNK`. An inference failure leaves both untouched.
fn push(
    state: &mut Vec<f32>,
    context: &mut [f32],
    model: &mut SileroModel,
    chunk: &[i16; SILERO_CHUNK],
) -> Result<f32, SileroError> {
    let mut samples: Vec<f32> = Vec::with_capacity(SILERO_CONTEXT + SILERO_CHUNK);
    samples.extend_from_slice(context);
    samples.extend(chunk.iter().map(|&s| f32::from(s) / 32_768.0));

    let (p, next) = model.run(&samples, state)?;
    *state = next;
    context.copy_from_slice(&samples[samples.len() - SILERO_CONTEXT..]);
    Ok(p)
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
mod tests;
