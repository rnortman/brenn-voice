//! openWakeWord's wake heads: a score per head for every embedding of
//! `//sansio/openwakeword_embeddings`'s front, a stage on the `brenn_stage`
//! protocol.
//!
//! openWakeWord scores a wake word in three passes: a mel spectrogram of each
//! 1 280-frame chunk, one embedding per chunk, and a wake head per word over a
//! window of the most recent embeddings. The first two are the front, a
//! library of their own; this library is the third. It is handed one
//! embedding at a time as the front's [`Message`] ([`OwwStream::score`]),
//! keeps as many embeddings as its longest head reads, and hands each head the
//! most recent of them it takes. For every embedding it emits one [`Message`]
//! per head, in head order, each stamped with the embedding's stream and span
//! and carrying a [`HeadScore`]: [`ChunkScore::Warmup`] for the five chunks
//! after a start or a reset, and for a head of a window over
//! [`SEED_EMBEDDINGS`] on every chunk before its window is full,
//! [`ChunkScore::Score`] after. A head's scores
//! depend on the embeddings alone, so they are the same whichever heads are
//! loaded beside it. Deciding that a score is a wake is a separate step
//! ([`OwwStream::arm`]), given a head and a threshold on every call. The
//! library opens no file, device or socket.
//!
//! **Windows.** A head's window is the count of embeddings its graph declares
//! for its input, `[1, W, 96]`, one or more. Every head is loaded, its input
//! checked and run once on the seed when the heads load
//! ([`OwwHeads::from_bytes`]): a head of another shape, or one that does not
//! answer one value, is refused there ([`OwwError::HeadShape`]), so loaded
//! heads hold none. A head of a window over [`SEED_EMBEDDINGS`] is held back
//! after a start or a reset until its window is full: counting chunks from 1,
//! it says [`ChunkScore::Warmup`] on every chunk before chunk `W - 41`, where
//! every head says it on the first five, so its first score is of chunk
//! `max(6, W - 41)` ([`readiness_frames`]). A head of a window up to 47 is
//! therefore first scored with every other.
//!
//! Two pieces, split so one set of loaded heads serves any number of streams
//! while the rolling windows stay per stream:
//!
//! - [`OwwHeads`] owns one ONNX session per head, each head's window, and the
//!   seed a cold stream's ring is filled from. Loaded once. `run` needs
//!   `&mut`, so one owner drives them, one stream at a time. It is a resource
//!   passed in on every call, not state.
//! - [`OwwStream`] is the stage's state, owned by the caller: the ring of the
//!   most recent embeddings, as many as the longest window, the anchor, the
//!   cursor, the count of chunks and one wake refractory per head. It is
//!   `Clone`, and a clone continues exactly as the original would.
//!
//! **Saved state.** [`OwwStream::save`] writes the stream's state to bytes by
//! `brenn_stage::saved`'s rules, and [`OwwStream::restore`] reads them back
//! into a stream made for heads of the same windows, which then continues
//! exactly as the saved one would, scoring with the same heads.
//!
//! **Messages.** The first message after [`OwwStream::new`] or
//! [`OwwStream::reset`] anchors the stream at its span's start. Every message
//! must be of one chunk, [`CHUNK_FRAMES`] long, and start where the last one
//! ended; one that does not is refused, and a caller states a hole or a jump
//! with `reset`. Refusals are decided before anything changes. An inference
//! failure stops the stream until `reset`.
//!
//! **Timing** ([`OwwHeads::timing`]). A chunk's messages are emitted by the
//! call that is handed its embedding, so the lag is 0. The context is the
//! chunks before a chunk whose embeddings a stream must have been handed for
//! that chunk's messages to be what an earlier start gives: the longest
//! window less one, so that the chunk's window holds no seed embedding, and
//! no fewer than the five warm-up chunks, so that the chunk is past the
//! warm-up. A third condition, that the chunk is past a long head's hold, is
//! covered by the first: a stream anchored `c` chunks before a chunk scores
//! it with a head of `W` when `c + 1 >= W - 41`, which `c = W - 1` meets.
//! All are counted in frames of the scored stream's clock; the front's own
//! timing is added by whoever runs both.
//!
//! **Upstream parity is the governing constraint.** For a head the seed
//! fills, a window up to [`SEED_EMBEDDINGS`], the seeded history, a head
//! handed the most recent embeddings it takes, and the five suppressed
//! warm-up chunks reproduce openWakeWord 0.6.0's `Model.predict` step for
//! step. The hold of a longer head is this library's own rule.
//! `python_per_step_scores_regression` in this crate's tests is that parity's
//! pin: per-step scores captured from the Python implementation on the same
//! graphs.
//!
//! **Cold start.** The ring is filled, on the stream's first chunk, with the
//! most recent embeddings of the seed its heads were loaded over
//! ([`OwwHeads::from_bytes`]), the front's embeddings of a fixed noise clip,
//! as many as the longest window up to the seed's 41. With a head of a longer
//! window the ring then grows by one embedding a chunk until it holds that
//! window. A head therefore never sees a placeholder embedding: every window
//! it scores is embeddings of real audio, seed or live. The first
//! [`WARMUP_CHUNKS`] chunks after a start or a reset are not scored at all,
//! which is where upstream zeroes its first five predictions; they are
//! emitted as [`ChunkScore::Warmup`], as are a long head's chunks before its
//! window is full, and a head's first score lands at [`readiness_frames`] of
//! its window.
//!
//! Inference allocates on every chunk and runs a model runtime: this is not
//! front-end code that can run on a microcontroller.
//!
//! **Clocks.** The stage takes no frames: it takes messages about one stream,
//! and assumes consecutive messages are of consecutive chunks of that stream
//! in one epoch, which the continuity check holds for a loss of known length
//! and which only its caller can hold for a break or a new epoch. It compares
//! no stream key. Its messages carry the embedding's stream and span and name
//! no epoch. A window, a head index and a score are on no clock; `arm`'s
//! chunk, the refractory and [`WakeDetected`]'s frames are frames of the
//! scored stream's clock, a duration only at the nominal rate of
//! [`OWW_SAMPLE_RATE_HZ`]. [`OwwStream::reset`] is the discontinuity
//! operation, called wherever the front's is.

use std::collections::VecDeque;

use brenn_stage::{Cursor, Message, MessageSink, Span, SpanError, Timing, saved};
use openwakeword_embeddings::{
    CHUNK_FRAMES, EMBEDDING_DIM, EMBEDDING_HEARD_FRAMES, Embedding, SEED_EMBEDDINGS,
};
use ort::session::{Session, builder::GraphOptimizationLevel};
use ort::value::{Tensor, TensorElementType, ValueType};

pub use openwakeword_embeddings::OWW_SAMPLE_RATE_HZ;

/// Frames after a detection's chunk end during which an [`OwwStream`]'s
/// further detections of the same head are suppressed, so one spoken phrase
/// fires once, not repeatedly: frames of the scored stream's clock, 2 s at a
/// nominal 16 kHz. Two detections of one head of one [`OwwStream`] end at
/// least this far apart; detections of different heads are not held apart.
pub const REFRACTORY_SAMPLES: u64 = 32_000;

/// Frames subtracted from a scored chunk's end to place a detection's
/// `wake_end_sample`: one chunk.
///
/// A chunk's end is where the audio the score saw ends, not where the phrase
/// ends — the wake head goes on climbing for several chunks after the phrase
/// is over (see the tail of `python_per_step_scores_regression`, whose maximum
/// lands past the end of the test phrase). The crossing is therefore observed
/// no earlier than the chunk in which it happened, and one chunk is backed off
/// so the position names the start of that chunk rather than its end: audio a
/// caller takes from that position on does not include the chunk whose
/// scoring produced the fire. `first_arm_lands_inside_the_wake_phrase` pins
/// the resulting position against the test phrase.
pub const WAKE_END_LAG_SAMPLES: u64 = CHUNK_FRAMES;

/// Chunks after a start or a reset whose scores are suppressed. openWakeWord
/// 0.6.0's `Model.predict` zeroes a model's first five predictions after
/// construction or `reset()`; we emit [`ChunkScore::Warmup`] for them rather
/// than a fabricated zero, so nothing downstream can mistake a warm-up for a
/// measurement.
const WARMUP_CHUNKS: u64 = 5;

/// The chunk, counted from 1 after a start or a reset, that is the first a
/// head of `window` embeddings scores: the first past the five warm-up
/// chunks, or for a window over [`SEED_EMBEDDINGS`] the first at which the
/// ring holds the window, chunk `window - 41`, whichever is later.
const fn first_scored_chunk(window: usize) -> u64 {
    let full = window.saturating_sub(SEED_EMBEDDINGS) as u64;
    if full > WARMUP_CHUNKS + 1 {
        full
    } else {
        WARMUP_CHUNKS + 1
    }
}

/// Frames from a stream's anchor to the end of the first chunk a head of
/// `window` embeddings scores after a start or a reset: 7 680 for any window
/// up to 47, 0.48 s at a nominal 16 kHz; 8 960 for 48; 24 320 for 60. Frames
/// of the scored stream's clock, a duration only at the nominal rate, counted
/// from the first frame of the message that anchored the stream. A stretch of
/// audio shorter than this is never scored by that head. It is when the first
/// score is emitted, not when scores stop depending on where the stream
/// started: that is [`OwwHeads::timing`]'s context.
///
/// Panics if `window` is 0, at compile time where it is evaluated there.
pub const fn readiness_frames(window: usize) -> u64 {
    assert!(window > 0, "a window is one embedding or more");
    first_scored_chunk(window) * CHUNK_FRAMES
}

/// The frames a score of a head of `window` embeddings reads back from its
/// chunk's end: the oldest embedding is `window - 1` chunks back and reads
/// [`EMBEDDING_HEARD_FRAMES`] back from its own chunk's end. 31 840 for a
/// window of 16, 39 520 for 22, 54 880 for 34. Frames of the scored stream's
/// clock; a duration only at the nominal rate. [`WakeDetected::heard`] is
/// this span, clipped at the anchor.
///
/// Panics if `window` is 0, at compile time where it is evaluated there.
pub const fn heard_frames(window: usize) -> u64 {
    assert!(window > 0, "a window is one embedding or more");
    (window as u64 - 1) * CHUNK_FRAMES + EMBEDDING_HEARD_FRAMES
}

/// A failure of the heads: loading one, running one, a non-finite score, or a
/// message or stream the heads refuse.
#[derive(Debug, thiserror::Error)]
pub enum OwwError {
    /// A head's bytes could not be loaded into an ONNX Runtime session. Names
    /// the head by its index and ONNX Runtime's reason; the library is never
    /// told where the bytes came from, and naming the source is the job of
    /// the code that read them.
    #[error("failed to load openWakeWord wake head {head}: {detail}")]
    Load { head: usize, detail: String },
    /// No head was given: the heads score one or more.
    #[error("no openWakeWord wake head was given; one or more is needed")]
    NoHeads,
    /// Inference failed, or an output had an unexpected shape. Tagged with the
    /// head (`wake[<index>]`) that produced it. A head of another shape is
    /// refused at load as [`OwwError::HeadShape`]; scoring with loaded heads
    /// fails in a head only on a runtime failure or a graph whose output
    /// depends on its input's values.
    #[error("openWakeWord inference failed: {0}")]
    Inference(String),
    /// A wake head is not a head of the shape scored: an input of a window of
    /// one or more embeddings of 96 values, and one score out.
    /// Found when the heads are loaded, from the input the graph declares and
    /// by running the head once on the seed; `detail` says what the head
    /// declares, ONNX Runtime's refusal of the window, or what the head
    /// answered.
    #[error(
        "openWakeWord wake head {head} is not a head of the shape scored, \
         a [1, W, 96] window of one or more embeddings in and one score out: {detail}"
    )]
    HeadShape { head: usize, detail: String },
    /// A wake head produced a non-finite (e.g. NaN) score, reported as an
    /// error rather than left to compare false against a threshold.
    #[error("openWakeWord wake head {head} produced a non-finite score")]
    NonFiniteScore { head: usize },
    /// The stream was made for heads of the windows `stream`, one per head,
    /// and the heads handed it have the windows `heads`.
    #[error("the stream was made for wake heads of windows {stream:?} and these have {heads:?}")]
    Heads {
        stream: Box<[usize]>,
        heads: Box<[usize]>,
    },
    /// The message's span is `frames` long where an embedding is of one chunk
    /// of [`CHUNK_FRAMES`].
    #[error(
        "an embedding is of one chunk of {CHUNK_FRAMES} frames, and this one's span is {frames}"
    )]
    Chunk { frames: u64 },
    /// The message's span does not start where the last one ended, and no
    /// `reset` was called between them. Its indices are frames of the scored
    /// stream's clock, naming no stream and no epoch.
    #[error(transparent)]
    Span(#[from] SpanError),
    /// An earlier call failed in a head, leaving the ring a chunk ahead of the
    /// messages said; only a `reset` starts it again.
    #[error("an earlier inference failure stopped the stream; reset it before scoring again")]
    Failed,
}

/// What one head says of one chunk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChunkScore {
    /// A chunk after a start or a reset that the head does not score: the
    /// first five for every head and, for a head of a window over
    /// [`SEED_EMBEDDINGS`], those before its window is full. No value stands
    /// in for a score.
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
    /// The head's index in the heads given to [`OwwHeads::from_bytes`].
    pub head: usize,
    /// What the head says of the chunk.
    pub score: ChunkScore,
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
    /// heard_frames(window)), end)` for a firing chunk ending at `end` of a
    /// head of `window` embeddings, where `anchor` is the first frame of the
    /// message that anchored the stream after its start or last reset.
    /// Clipped at the anchor because nothing before it was given; while the
    /// head's window still holds seed embeddings, part of what the score read
    /// is the seed, which is no frame of the stream. Frame indices of the
    /// scored stream's clock, in the epoch of the chunk passed to `arm`; it
    /// names neither stream nor epoch.
    pub heard: Span,
}

/// The wake heads' ONNX sessions, loaded once, each head's window, and the
/// seed a cold stream's ring is filled from. The rolling state lives in
/// [`OwwStream`], not here, so one `OwwHeads` drives any number of streams.
pub struct OwwHeads {
    /// One session per head, in head order; never empty.
    sessions: Vec<Session>,
    /// Each head's window, in head order: one or more.
    windows: Box<[usize]>,
    /// The seed's most recent [`OwwHeads::look_back`] embeddings, or all
    /// [`SEED_EMBEDDINGS`] of them where the look-back is longer, oldest
    /// first.
    seed: Box<[Embedding]>,
}

impl OwwHeads {
    /// Load the heads from their bytes, in the order their scores are
    /// numbered, over `seed`, the embeddings a cold ring is filled from.
    ///
    /// `seed` is [`OwwFront::seed`](openwakeword_embeddings::OwwFront::seed)
    /// of the front whose embeddings the heads will be handed, and holding
    /// that is the caller's: nothing here or in [`OwwStream::score`] can check
    /// it. Heads built over one front's seed and handed another front's
    /// embeddings score, for the first [`look_back`](OwwHeads::look_back)
    /// chunks after every start or reset, windows that mix the two, with no
    /// error.
    ///
    /// No head is refused ([`OwwError::NoHeads`]) before anything is loaded.
    /// Bytes that are no graph are [`OwwError::Load`], the first in index
    /// order. Then each head is checked, in index order, and the first refused
    /// is [`OwwError::HeadShape`]: a graph of other than one input, an input
    /// that is not a tensor of `f32` of three dimensions, a first dimension
    /// that is neither 1 nor open, a third that is neither 96 nor open, a
    /// window, the second, that is open or zero; then the head is run once on
    /// a probe of `window` embeddings, and one that refuses the tensor or
    /// whose first output is not one `f32` value is refused. For a window up
    /// to [`SEED_EMBEDDINGS`] the probe is the seed's most recent `window`
    /// embeddings, as scoring runs it; for a longer one it is the seed's 41 in
    /// order, then the seed again from its oldest until there are `window`,
    /// which is not a window any stream scores. The value is not judged and
    /// is emitted nowhere: a head that answers one value that is not finite
    /// loads, and fails at its first score with [`OwwError::NonFiniteScore`].
    pub fn from_bytes(
        heads: &[&[u8]],
        seed: &[Embedding; SEED_EMBEDDINGS],
    ) -> Result<OwwHeads, OwwError> {
        if heads.is_empty() {
            return Err(OwwError::NoHeads);
        }
        let mut sessions = heads
            .iter()
            .enumerate()
            .map(|(head, bytes)| load_session(bytes, head))
            .collect::<Result<Vec<_>, _>>()?;
        let mut windows = Vec::with_capacity(sessions.len());
        for (head, session) in sessions.iter_mut().enumerate() {
            let refused = |detail| OwwError::HeadShape { head, detail };
            let window = head_window(session).map_err(refused)?;
            run_head_session(session, probe(seed, window)).map_err(refused)?;
            windows.push(window);
        }
        let look_back = windows.iter().copied().max().expect("one head or more");
        Ok(OwwHeads {
            sessions,
            windows: windows.into(),
            seed: seed[SEED_EMBEDDINGS - look_back.min(SEED_EMBEDDINGS)..].into(),
        })
    }

    /// How many wake heads are loaded: one or more.
    pub fn heads(&self) -> usize {
        self.sessions.len()
    }

    /// The window of head `head`: the count of embeddings it reads, one or
    /// more. Panics if `head` is not below [`heads`](OwwHeads::heads).
    pub fn window(&self, head: usize) -> usize {
        self.windows[head]
    }

    /// The greatest of the heads' windows: the embeddings a stream keeps.
    pub fn look_back(&self) -> usize {
        self.windows
            .iter()
            .copied()
            .max()
            .expect("one head or more")
    }

    /// The greatest of the heads' reaches back, [`heard_frames`] of
    /// [`look_back`](OwwHeads::look_back): frames of the scored stream's
    /// clock.
    pub fn heard_frames(&self) -> u64 {
        heard_frames(self.look_back())
    }

    /// The stage's timing, in frames of the scored stream's clock: lag 0,
    /// context `max(look_back() - 1, 5)` chunks. The frames before a chunk
    /// whose embeddings a stream must have been handed for that chunk's
    /// messages to be what an earlier start gives, to be added to the front's
    /// own. Two things set it: the chunk's window must hold no seed
    /// embedding, which takes the `look_back() - 1` chunks before it, and the
    /// chunk must be past the warm-up, which takes the five warm-up chunks,
    /// since a stream anchored fewer chunks back says `Warmup` where an
    /// earlier start says `Score`. The second is the greater for a look-back
    /// of 1 to 5; 19 200 frames at 16, 26 880 at 22. A third, that the chunk
    /// is past the hold of a head of a window `W` over [`SEED_EMBEDDINGS`],
    /// takes `W - 42` chunks before it, which the first covers.
    pub fn timing(&self) -> Timing {
        let chunks = (self.look_back() as u64 - 1).max(WARMUP_CHUNKS);
        Timing {
            lag: 0,
            context: chunks * CHUNK_FRAMES,
        }
    }

    /// Run head `head` over the most recent `window(head)` embeddings of
    /// `ring`, which holds at least that many → one sigmoid score. A head that answers with other than one
    /// value is [`OwwError::Inference`], and a non-finite score is an error,
    /// never a silent below-threshold. Both name the head's index.
    fn run(&mut self, head: usize, ring: &VecDeque<Embedding>) -> Result<f32, OwwError> {
        let window = ring.range(ring.len() - self.windows[head]..);
        let score = run_head_session(&mut self.sessions[head], window)
            .map_err(|e| OwwError::Inference(format!("wake[{head}]: {e}")))?;
        if !score.is_finite() {
            return Err(OwwError::NonFiniteScore { head });
        }
        Ok(score)
    }
}

/// The window a head's graph declares for its one input, `[1, W, 96]` with
/// the first and third dimensions 1 and 96 or open; or why the input is not a
/// head's.
fn head_window(session: &Session) -> Result<usize, String> {
    let [input] = session.inputs() else {
        return Err(format!(
            "it declares {} inputs where one window is read",
            session.inputs().len()
        ));
    };
    let ValueType::Tensor { ty, shape, .. } = input.dtype() else {
        return Err("its input is not a tensor".to_owned());
    };
    if *ty != TensorElementType::Float32 {
        return Err(format!("its input is a tensor of {ty:?}, not of f32"));
    }
    let &[batch, window, dim] = &shape[..] else {
        return Err(format!(
            "its input has {} dimensions where three are read",
            shape.len()
        ));
    };
    if batch != 1 && batch != -1 {
        return Err(format!("its input's first dimension is {batch}, not 1"));
    }
    if dim != EMBEDDING_DIM as i64 && dim != -1 {
        return Err(format!(
            "its input's third dimension is {dim}, not {EMBEDDING_DIM}"
        ));
    }
    if window < 1 {
        return Err(if window == -1 {
            "its window is left open".to_owned()
        } else {
            format!("its window is {window} embeddings")
        });
    }
    Ok(window as usize)
}

/// The `window` embeddings a head is run on once when it loads: the seed's
/// most recent `window`, or for a window over [`SEED_EMBEDDINGS`] the seed in
/// order, repeated from its oldest until there are `window`.
fn probe(seed: &[Embedding; SEED_EMBEDDINGS], window: usize) -> impl Iterator<Item = &Embedding> {
    seed[SEED_EMBEDDINGS - window.min(SEED_EMBEDDINGS)..]
        .iter()
        .cycle()
        .take(window)
}

/// One head's pass over one session: a window of embeddings, as a
/// `[1, W, 96]` tensor, → the one value of the head's first output, unjudged.
/// Fails with the runtime's reason, or with the count of values when the
/// first output is not exactly one `f32`.
fn run_head_session<'a>(
    session: &mut Session,
    window: impl IntoIterator<Item = &'a Embedding>,
) -> Result<f32, String> {
    let mut flat = Vec::new();
    for embedding in window {
        flat.extend_from_slice(&embedding.0);
    }
    let rows = (flat.len() / EMBEDDING_DIM) as i64;
    let tensor = Tensor::from_array((vec![1_i64, rows, EMBEDDING_DIM as i64], flat))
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

/// One stream's rolling state over the heads. Drive it with
/// [`score`](OwwStream::score) as embeddings arrive and
/// [`reset`](OwwStream::reset) on a discontinuity. [`arm`](OwwStream::arm)
/// applies a threshold and the refractory to a scored chunk.
///
/// It takes messages about one stream, consecutive chunks of it in one epoch,
/// and stamps its own with their stream and span, naming no epoch. `reset` is
/// the discontinuity operation, for any chunks the stream will not be handed:
/// a loss of known length, a break or a new epoch; it takes no index and
/// emits nothing.
///
/// The invariant that keeps a placeholder out of the heads: `ring` is either
/// empty — no chunk since the last start or reset — or, after `k` chunks, the
/// most recent `min(look_back, 41 + k)` embeddings of the seed followed by
/// the stream's own, the first chunk installing the seed before it pushes its
/// own. A head is run only from [`score`](OwwStream::score), after that
/// install, and only on a chunk at which the ring holds its window; a
/// placeholder never enters the ring.
///
/// A stream is made for heads of given windows, and keeps one refractory per
/// head; it is driven only with heads of the same windows.
#[derive(Clone)]
pub struct OwwStream {
    /// The most recent embeddings, oldest first: empty, or after `k` chunks
    /// `min(look_back, 41 + k)` of them.
    ring: VecDeque<Embedding>,
    /// Each head's window, in head order, as the heads it was made for hold
    /// them.
    windows: Box<[usize]>,
    /// First frame of the anchoring message's span; the chunk grid starts
    /// there. Meaningless while the cursor is unanchored.
    start: u64,
    /// Where the next message's span must start; unanchored until a message
    /// anchors the stream after `new` or `reset`.
    cursor: Cursor,
    /// Chunks handed since the last start or reset.
    total_chunks: u64,
    /// Per head: no detection of that head fires while a chunk's end is below
    /// this.
    refractory_until: Vec<u64>,
    /// Set by a `score` in which a head failed: the ring holds the chunk whose
    /// messages were not said, and only `reset` clears it.
    failed: bool,
}

impl OwwStream {
    /// A fresh stream with an empty ring, anchored by the first message it is
    /// handed, made for heads of `heads`' windows and keeping a refractory for
    /// each.
    pub fn new(heads: &OwwHeads) -> OwwStream {
        OwwStream::of_windows(heads.windows.clone())
    }

    /// A fresh stream for heads of `windows`.
    fn of_windows(windows: Box<[usize]>) -> OwwStream {
        OwwStream {
            ring: VecDeque::new(),
            refractory_until: vec![0; windows.len()],
            windows,
            start: 0,
            cursor: Cursor::new(),
            total_chunks: 0,
            failed: false,
        }
    }

    /// The greatest of the stream's windows.
    fn look_back(&self) -> usize {
        self.windows
            .iter()
            .copied()
            .max()
            .expect("one head or more")
    }

    /// State a discontinuity: clear all rolling state back to cold start — the
    /// ring, so the next chunk re-installs the seed and the warm-up starts
    /// over, the refractories and the stop set by a failure. The next message
    /// anchors the stream wherever it starts. The windows are kept.
    ///
    /// Re-runs the constructor rather than clearing field by field: a field
    /// added to `OwwStream` cannot then be initialised in one place and
    /// forgotten in the other, which would leak state across a re-anchor.
    pub fn reset(&mut self) {
        *self = OwwStream::of_windows(std::mem::take(&mut self.windows));
    }

    /// What [`score`](OwwStream::score) refuses whatever the embedding, in
    /// this order: a stream stopped by a failure ([`OwwError::Failed`]);
    /// heads whose windows are not the stream's, count and each
    /// ([`OwwError::Heads`]). Changes nothing; a caller that must refuse
    /// before it computes the embeddings calls it first.
    pub fn check(&self, heads: &OwwHeads) -> Result<(), OwwError> {
        if self.failed {
            return Err(OwwError::Failed);
        }
        if heads.windows != self.windows {
            return Err(OwwError::Heads {
                stream: self.windows.clone(),
                heads: heads.windows.clone(),
            });
        }
        Ok(())
    }

    /// Score one embedding, the message of the chunk its span names: push it
    /// onto the ring, dropping the oldest once the ring holds the longest
    /// window, and emit one message per head, in head order, stamped with the
    /// embedding's stream and span: for head `i`, [`ChunkScore::Warmup`] on
    /// every chunk after a start or a reset before the first it scores, the
    /// sixth or, for a window over [`SEED_EMBEDDINGS`], chunk
    /// `window(i) - 41` if that is later; from it on [`ChunkScore::Score`] of
    /// the head run on the ring's most recent `window(i)` embeddings, oldest
    /// first.
    ///
    /// `heads` must have been loaded over the seed of the front that computed
    /// the embedding ([`OwwHeads::from_bytes`]); nothing here can check it.
    ///
    /// Refused before anything changes, in this order: what
    /// [`check`](OwwStream::check) refuses; a message whose span is
    /// not [`CHUNK_FRAMES`] long ([`OwwError::Chunk`]); a span that does not
    /// start where the last message's ended ([`SpanError::NotContinuous`],
    /// wrapped in [`OwwError::Span`]). The first message after a start or a
    /// reset anchors the stream at its span's start.
    ///
    /// A head's failure returns its error and stops the stream: the chunk says
    /// nothing for any head, and until [`reset`](OwwStream::reset) every call
    /// is refused with [`OwwError::Failed`].
    pub fn score(
        &mut self,
        heads: &mut OwwHeads,
        embedding: &Message<Embedding>,
        messages: &mut impl MessageSink<Message<HeadScore>>,
    ) -> Result<(), OwwError> {
        self.check(heads)?;
        let span = embedding.span;
        if span.len() != CHUNK_FRAMES {
            return Err(OwwError::Chunk { frames: span.len() });
        }
        self.cursor.check(span)?;
        if !self.cursor.anchored() {
            self.start = span.start();
        }
        self.cursor.advance(span);
        if self.ring.is_empty() {
            self.ring.extend(heads.seed.iter().copied());
        }
        if self.ring.len() == heads.look_back() {
            self.ring.pop_front();
        }
        self.ring.push_back(embedding.body);
        self.total_chunks += 1;
        let chunk = self.total_chunks;
        let scored = (0..heads.heads())
            .map(|head| {
                if chunk < first_scored_chunk(heads.window(head)) {
                    Ok(ChunkScore::Warmup)
                } else {
                    Ok(ChunkScore::Score(heads.run(head, &self.ring)?))
                }
            })
            .collect::<Result<Vec<_>, OwwError>>();
        let scores = match scored {
            Ok(scores) => scores,
            Err(error) => {
                self.failed = true;
                return Err(error);
            }
        };
        for (head, score) in scores.into_iter().enumerate() {
            messages.emit(Message {
                stream: embedding.stream,
                span,
                body: HeadScore { head, score },
            });
        }
        Ok(())
    }

    /// Chunks handed since the last start or reset. Test-only: the positions
    /// a caller needs come stamped on the messages.
    #[cfg(test)]
    fn chunks_processed(&self) -> u64 {
        self.total_chunks
    }

    /// The ring as it stands. Test-only: it lets the seed-then-shift order be
    /// pinned directly rather than inferred from scores.
    #[cfg(test)]
    fn ring(&self) -> Vec<Embedding> {
        self.ring.iter().copied().collect()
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
    /// no other. A fire starts it, `REFRACTORY_SAMPLES` (32 000 frames of the
    /// scored stream's clock, 2 s at a nominal 16 kHz) from the firing chunk's
    /// end and saturating at `u64::MAX`, whatever thresholds later calls are
    /// given; the detection is placed one chunk before the end of the audio
    /// the score saw, and carries the span the head's window read,
    /// [`heard_frames`] of its window back from the chunk's end and clipped at
    /// the anchor, as [`WakeDetected::heard`].
    ///
    /// Readiness is not re-checked here: a warm-up chunk's message carries no
    /// score, so a second guard on this side could only ever disagree with
    /// the first.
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
        let reach = heard_frames(self.windows[head]);
        let until = &mut self.refractory_until[head];
        if score > threshold && end >= *until {
            *until = end.saturating_add(REFRACTORY_SAMPLES);
            let from = end.saturating_sub(reach).max(self.start);
            Some(WakeDetected {
                score,
                wake_end_sample: end.saturating_sub(WAKE_END_LAG_SAMPLES),
                heard: Span::new(from.min(end), end).expect("the start is clamped to the end"),
            })
        } else {
            None
        }
    }

    /// Appends the stream's state to `put`: the head count, each head's
    /// window, the ring, the anchor, the cursor, the chunks handed, each
    /// head's refractory, and whether a failure stopped it. The heads are a
    /// resource and are not saved.
    ///
    /// **Clocks:** the anchor, the cursor and the refractories are frames of
    /// the scored stream's clock in the one epoch the stream has been in since
    /// it was anchored; the bytes name neither stream nor epoch.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(OWW_MARK);
        put.usize(self.windows.len());
        for &window in &self.windows {
            put.usize(window);
        }
        put.usize(self.ring.len());
        for embedding in &self.ring {
            put.f32s(&embedding.0);
        }
        put.u64(self.start);
        self.cursor.save(put);
        put.u64(self.total_chunks);
        for &until in &self.refractory_until {
            put.u64(until);
        }
        put.bool(self.failed);
    }

    /// Restores a state [`OwwStream::save`] saved into a stream made for
    /// heads of the same windows. Refuses, changing nothing, another mark,
    /// other windows than the stream's, count or each, a ring neither empty
    /// nor of `min(look_back, 42)` to `look_back` embeddings, `look_back`
    /// being the longest window, a ring empty beside chunks handed, not empty
    /// beside none, or of other than `min(look_back, 41 + k)` embeddings
    /// beside `k` chunks handed, and bytes that end early. Each head's refractory is
    /// restored by position in the heads and no head is named, so its caller
    /// answers for the state having been saved under the same heads in the
    /// same order: two heads of the same windows in another order are not
    /// told apart.
    ///
    /// **Clocks:** its caller answers for handing it next the message of the
    /// same stream, in the same epoch, that starts where the saved state's
    /// cursor stood, or for calling [`reset`](OwwStream::reset) first.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let refused = |what| saved::Refused::Value { what };
        let mut ahead = take.clone();
        ahead.mark(OWW_MARK)?;
        if ahead.usize("head count")? != self.windows.len() {
            return Err(refused("head count"));
        }
        for &window in &self.windows {
            if ahead.usize("window")? != window {
                return Err(refused("window"));
            }
        }
        let ring_len = ahead.usize("ring length")?;
        let look_back = self.look_back();
        if ring_len != 0 && !(look_back.min(SEED_EMBEDDINGS + 1)..=look_back).contains(&ring_len) {
            return Err(refused("ring length"));
        }
        let mut ring = VecDeque::with_capacity(ring_len);
        for _ in 0..ring_len {
            let mut embedding = Embedding([0.0; EMBEDDING_DIM]);
            ahead.f32s(EMBEDDING_DIM)?.copy_to(&mut embedding.0);
            ring.push_back(embedding);
        }
        let start = ahead.u64()?;
        let mut cursor = Cursor::new();
        cursor.restore(&mut ahead)?;
        let total_chunks = ahead.u64()?;
        let mut refractory_until = vec![0; self.windows.len()];
        for until in &mut refractory_until {
            *until = ahead.u64()?;
        }
        let failed = ahead.bool("failed")?;
        let held = (look_back as u64).min((SEED_EMBEDDINGS as u64).saturating_add(total_chunks));
        if (total_chunks == 0) != ring.is_empty() || (!ring.is_empty() && ring_len as u64 != held) {
            return Err(refused("chunks processed"));
        }
        *self = OwwStream {
            ring,
            windows: self.windows.clone(),
            start,
            cursor,
            total_chunks,
            refractory_until,
            failed,
        };
        *take = ahead;
        Ok(())
    }
}

/// [`OwwStream`]'s mark in saved bytes.
const OWW_MARK: u32 = u32::from_le_bytes(*b"oww2");

/// Load head `head`'s bytes into a single-threaded CPU session (graph
/// optimisation level 3, one intra-op thread, ONNX Runtime's default CPU
/// execution provider), mapping any failure to an [`OwwError::Load`] that
/// names the head.
fn load_session(bytes: &[u8], head: usize) -> Result<Session, OwwError> {
    let named = |detail: String| OwwError::Load { head, detail };
    Session::builder()
        .map_err(|e| named(e.to_string()))?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| named(e.to_string()))?
        .with_intra_threads(1)
        .map_err(|e| named(e.to_string()))?
        .commit_from_memory(bytes)
        .map_err(|e| named(e.to_string()))
}

#[cfg(test)]
mod tests;
