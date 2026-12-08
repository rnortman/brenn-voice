use std::sync::OnceLock;

use brenn_stage::{FrameSource, Planar, StreamKey};
use openwakeword_embeddings::{
    EMBEDDING_TIMING, EmbeddingStream, FrontGraphs, OwwFront, SEED_EMBEDDINGS,
};
use oww_test_graphs::{
    A_HEAD_ANSWERING_NO_NUMBER, A_HEAD_OF_1, A_HEAD_OF_22, A_HEAD_OF_41, A_HEAD_OF_42,
    A_HEAD_OF_48, A_HEAD_OF_AN_OPEN_WINDOW, IDENTITY_OVER_A_WINDOW,
};

use super::*;

/// The stream key the tests' sources carry.
const KEY: StreamKey = StreamKey(7);

/// Frames of one chunk, as an index of a vector of samples.
const CHUNK: usize = CHUNK_FRAMES as usize;

/// A `Score` message as the tests read it: the score and its span's end.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ScoredChunk {
    score: f32,
    end_sample: u64,
}

/// A run of `Warmup` messages: how many, and where the first and last end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UnscoredRun {
    chunks: u32,
    first_chunk_end: u64,
    last_chunk_end: u64,
}

/// The messages of one call, folded: the scores in order and the leading run
/// of warm-up chunks. No message at all is `Report::default()`.
#[derive(Debug, Clone, PartialEq, Default)]
struct Report {
    scored: Vec<ScoredChunk>,
    unscored: Option<UnscoredRun>,
}

impl Report {
    /// Fold one call's messages of a one-head stream, checking what every
    /// message must hold: head 0, the source's key, a span of one chunk, and
    /// warm-up chunks only before scores.
    fn fold(messages: &[Message<HeadScore>]) -> Report {
        let mut report = Report::default();
        for message in messages {
            assert_eq!(message.body.head, 0, "a one-head stream speaks for head 0");
            assert_eq!(message.stream, KEY, "stamped with the source's stream");
            assert_eq!(message.span.len(), CHUNK_FRAMES, "a message is one chunk");
            let end = message.span.end();
            match message.body.score {
                ChunkScore::Warmup => {
                    assert!(report.scored.is_empty(), "warm-up chunks lead");
                    report.unscored = Some(match report.unscored {
                        Some(run) => UnscoredRun {
                            chunks: run.chunks + 1,
                            last_chunk_end: end,
                            ..run
                        },
                        None => UnscoredRun {
                            chunks: 1,
                            first_chunk_end: end,
                            last_chunk_end: end,
                        },
                    });
                }
                ChunkScore::Score(score) => report.scored.push(ScoredChunk {
                    score,
                    end_sample: end,
                }),
            }
        }
        report
    }
}

/// A front and heads loaded over its seed, as every caller pairs them.
struct Models {
    front: OwwFront,
    heads: OwwHeads,
}

/// The span `[start, end)`.
fn span(start: u64, end: u64) -> Span {
    Span::new(start, end).expect("an ordered span")
}

/// Hand `embeddings` to `stream` in order, stopping at the first refusal or
/// failure: the result and every message emitted.
fn score_keeping(
    stream: &mut OwwStream,
    heads: &mut OwwHeads,
    embeddings: &[Message<Embedding>],
) -> (Result<(), OwwError>, Vec<Message<HeadScore>>) {
    let mut messages = Vec::new();
    for embedding in embeddings {
        let mut sink = |m: Message<HeadScore>| messages.push(m);
        if let Err(error) = stream.score(heads, embedding, &mut sink) {
            return (Err(error), messages);
        }
    }
    (Ok(()), messages)
}

/// [`score_keeping`], its messages only when every embedding scored.
fn score_into(
    stream: &mut OwwStream,
    heads: &mut OwwHeads,
    embeddings: &[Message<Embedding>],
) -> Result<Vec<Message<HeadScore>>, OwwError> {
    let (result, messages) = score_keeping(stream, heads, embeddings);
    result.map(|()| messages)
}

/// The embeddings of `span` of `source` through a fresh front stream.
fn embeddings_of(
    front: &mut OwwFront,
    source: &(impl FrameSource<i16> + ?Sized),
    span: Span,
) -> Vec<Message<Embedding>> {
    let mut messages = Vec::new();
    EmbeddingStream::new()
        .embed(front, source, span, &mut |m| messages.push(m))
        .expect("the front embeds");
    messages
}

/// The embeddings of `pcm` from frame `start` through a fresh front stream.
fn embeddings_from(front: &mut OwwFront, start: u64, pcm: &[i16]) -> Vec<Message<Embedding>> {
    let channels = [pcm];
    let source = Planar::new(KEY, start, &channels).expect("a one-channel source");
    embeddings_of(front, &source, source.held())
}

/// A front stream and a heads stream fed together, and the frame its next
/// span starts at: each `push` embeds the whole of a one-channel [`Planar`]
/// over `pcm` from that frame, hands every embedding to the heads, and folds
/// their messages into a [`Report`]. The front does not fail here; its own
/// refusals are its library's tests'.
#[derive(Clone)]
struct Fed {
    front: EmbeddingStream,
    stream: OwwStream,
    next: u64,
}

impl Fed {
    /// Fresh streams for `models`' heads whose first span will start at
    /// `start`.
    fn new(models: &Models, start: u64) -> Fed {
        Fed {
            front: EmbeddingStream::new(),
            stream: OwwStream::new(&models.heads),
            next: start,
        }
    }

    fn push(&mut self, models: &mut Models, pcm: &[i16]) -> Result<Report, OwwError> {
        let channels = [pcm];
        let source = Planar::new(KEY, self.next, &channels).expect("a one-channel source");
        let held = source.held();
        let mut embeddings = Vec::new();
        self.front
            .embed(&mut models.front, &source, held, &mut |m| {
                embeddings.push(m)
            })
            .expect("the front embeds");
        self.next = held.end();
        let messages = score_into(&mut self.stream, &mut models.heads, &embeddings)?;
        Ok(Report::fold(&messages))
    }

    fn flush(&mut self, models: &mut Models) -> Result<Report, OwwError> {
        let mut embeddings = Vec::new();
        self.front
            .flush(&mut models.front, KEY, &mut |m| embeddings.push(m))
            .expect("the front flushes");
        let messages = score_into(&mut self.stream, &mut models.heads, &embeddings)?;
        Ok(Report::fold(&messages))
    }

    /// A reset of both streams, the next span starting at `start`.
    fn reset(&mut self, start: u64) {
        self.front.reset();
        self.stream.reset();
        self.next = start;
    }

    fn arm(&mut self, chunk: &ScoredChunk, threshold: f32) -> Option<WakeDetected> {
        let chunk_span = span(chunk.end_sample - CHUNK_FRAMES, chunk.end_sample);
        self.stream.arm(0, chunk_span, chunk.score, threshold)
    }

    fn chunks_processed(&self) -> u64 {
        self.stream.chunks_processed()
    }
}

/// Path of a file the test target supplies as data, from the variable its
/// `BUILD.bazel` names it in.
fn data_path(var: &str) -> String {
    std::env::var(var).unwrap_or_else(|_| panic!("{var} is set by the test target"))
}

/// The five pinned graphs' bytes as the test target supplies them.
struct GraphBytes {
    melspectrogram: Vec<u8>,
    embedding: Vec<u8>,
    alexa: Vec<u8>,
    hey_jarvis: Vec<u8>,
    hey_mycroft: Vec<u8>,
}

/// The pinned graphs' bytes, read once per process.
fn graph_bytes() -> &'static GraphBytes {
    static GRAPHS: OnceLock<GraphBytes> = OnceLock::new();
    GRAPHS.get_or_init(|| {
        let read = |var: &str| {
            let path = data_path(var);
            std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"))
        };
        GraphBytes {
            melspectrogram: read("OWW_MELSPECTROGRAM"),
            embedding: read("OWW_EMBEDDING_MODEL"),
            alexa: read("OWW_ALEXA"),
            hey_jarvis: read("OWW_HEY_JARVIS"),
            hey_mycroft: read("OWW_HEY_MYCROFT"),
        }
    })
}

/// The pinned `hey_jarvis` head's bytes.
fn hey_jarvis() -> &'static [u8] {
    &graph_bytes().hey_jarvis
}

/// The pinned `alexa` head's bytes.
fn alexa() -> &'static [u8] {
    &graph_bytes().alexa
}

/// The pinned `hey_mycroft` head's bytes.
fn hey_mycroft() -> &'static [u8] {
    &graph_bytes().hey_mycroft
}

/// The pinned front.
fn test_front() -> OwwFront {
    let graphs = graph_bytes();
    OwwFront::from_bytes(&FrontGraphs {
        melspectrogram: &graphs.melspectrogram,
        embedding: &graphs.embedding,
    })
    .expect("load the pinned openWakeWord front")
}

/// The pinned front's seed, computed once per process.
fn seed() -> &'static [Embedding; SEED_EMBEDDINGS] {
    static SEED: OnceLock<[Embedding; SEED_EMBEDDINGS]> = OnceLock::new();
    SEED.get_or_init(|| *test_front().seed())
}

/// The pinned front and `heads` over its seed.
fn models_of(heads: &[&[u8]]) -> Models {
    let front = test_front();
    let heads = OwwHeads::from_bytes(heads, front.seed()).expect("load the wake heads");
    Models { front, heads }
}

/// The pinned front and `hey_jarvis` as the one head.
fn test_models() -> Models {
    models_of(&[hey_jarvis()])
}

/// What loading `heads` over the pinned seed refuses with; panics if they
/// load.
fn refusal_of(heads: &[&[u8]]) -> OwwError {
    match OwwHeads::from_bytes(heads, seed()) {
        Ok(_) => panic!("the heads loaded"),
        Err(e) => e,
    }
}

/// The 16 kHz mono S16 "Hey Jarvis" synthetic test phrase as PCM, decoded
/// once per process.
fn wake_phrase_pcm() -> Vec<i16> {
    static CLIP: OnceLock<Vec<i16>> = OnceLock::new();
    CLIP.get_or_init(|| read_clip("WAKE_PHRASE_WAV")).clone()
}

/// The 16 kHz mono S16 synthetic "Alexa" as PCM, decoded once per process.
fn alexa_pcm() -> Vec<i16> {
    static CLIP: OnceLock<Vec<i16>> = OnceLock::new();
    CLIP.get_or_init(|| read_clip("ALEXA_WAV")).clone()
}

/// The 16 kHz mono S16 synthetic "Hey Mycroft" as PCM, decoded once per
/// process.
fn hey_mycroft_pcm() -> Vec<i16> {
    static CLIP: OnceLock<Vec<i16>> = OnceLock::new();
    CLIP.get_or_init(|| read_clip("HEY_MYCROFT_WAV")).clone()
}

/// The samples of the clip the test target names in `var`, which must be
/// mono S16 at the scorer's rate.
fn read_clip(var: &str) -> Vec<i16> {
    let path = data_path(var);
    let mut reader =
        hound::WavReader::open(&path).unwrap_or_else(|e| panic!("open fixture {path}: {e}"));
    let spec = reader.spec();
    assert_eq!(spec.channels, 1, "{path} must be mono");
    assert_eq!(
        spec.sample_rate, OWW_SAMPLE_RATE_HZ,
        "{path} must be at the scorer's rate"
    );
    assert_eq!(spec.bits_per_sample, 16, "{path} must be S16");
    reader.samples::<i16>().map(|s| s.unwrap()).collect()
}

/// Multiplier of the 64-bit LCG every deterministic noise clip here is drawn
/// from (Knuth's MMIX constants), the generator of the score-capture script.
const LCG_MULTIPLIER: u64 = 6364136223846793005;
/// Increment of that LCG.
const LCG_INCREMENT: u64 = 1442695040888963407;

/// `n` samples of deterministic uniform noise over `[-amplitude, amplitude)`
/// from the LCG at `seed`, each sample mapped
/// `((state >> 33) % (2 * amplitude)) - amplitude`: the capture script's
/// generator, held to it by `quiet_noise_matches_pinned_digest`.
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

/// Samples in the quiet-noise stand-in: 4 s at [`OWW_SAMPLE_RATE_HZ`].
const QUIET_NOISE_SAMPLES: usize = 4 * OWW_SAMPLE_RATE_HZ as usize;

/// Amplitude bound of the quiet-noise stand-in, uniform over
/// `[-QUIET_NOISE_AMPLITUDE, QUIET_NOISE_AMPLITUDE)`. Uniform noise has RMS
/// `amplitude / sqrt(3)`, so 87 puts the clip at RMS ~= 50 — the level of the
/// quiet room audio a wake head has to sit through without firing. It matches
/// that audio in level only, not in spectrum: a level-matched sanity pin, not a
/// stand-in for a real capture.
const QUIET_NOISE_AMPLITUDE: i16 = 87;

/// Seed of the LCG [`quiet_noise_pcm`] draws from.
const QUIET_NOISE_LCG_SEED: u64 = 54_321;

/// SHA-256 of [`quiet_noise_pcm`]'s output as little-endian S16 bytes, pinned
/// on both sides of the score capture: `testdata/capture_scores.py` generates
/// the same clip and refuses to run when its copy of the generator has drifted
/// from this one.
const QUIET_NOISE_SHA256: &str = "d61a8caaccba050630e7ad191d2ecdf8e4cd138099176ae89fa567bd3cef9513";

/// The quiet-noise stand-in: 4 s of uniform noise at RMS ~= 50, from the same
/// generator as the front's seed clip with its own seed and amplitude. The
/// recurrence, the seed and the mapping are part of the capture script's
/// contract: change any of them and the scores pinned against this clip change
/// with them.
fn quiet_noise_pcm() -> Vec<i16> {
    bounded_lcg_noise(
        QUIET_NOISE_LCG_SEED,
        QUIET_NOISE_SAMPLES,
        QUIET_NOISE_AMPLITUDE,
    )
}

/// Deterministic pseudo-random S16 noise (the same LCG recurrence, no `rand`
/// dep, exactly reproducible below-threshold assertions). Unbounded: the raw
/// extraction truncated to `i16`, which is why it is not
/// [`bounded_lcg_noise`] with a full-scale amplitude.
fn seeded_noise(seed: u64, n: usize) -> Vec<i16> {
    let mut state = seed;
    (0..n)
        .map(|_| {
            state = state
                .wrapping_mul(LCG_MULTIPLIER)
                .wrapping_add(LCG_INCREMENT);
            (state >> 33) as i16
        })
        .collect()
}

/// SHA-256 of a clip as little-endian S16 bytes — the form both sides of the
/// score capture hash, so a digest asserted here is comparable to the script's.
fn sha256_s16(pcm: &[i16]) -> String {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    for sample in pcm {
        hasher.update(sample.to_le_bytes());
    }
    format!("{:x}", hasher.finalize())
}

/// Relative agreement the two implementations of the chunked pipeline are
/// held to. Both sides feed the same ONNX graphs the same 1 280-sample
/// chunks, so the gap is float reassociation between two onnxruntime builds,
/// nothing about framing. Measured across the three captured fixtures: worst
/// relative disagreement 4.4e-6 on the scores above 1e-3.
///
/// Relative, not absolute: most pinned scores are below 1e-4, and a single
/// absolute bound wide enough for the peak (1e-3) is satisfied by *any* score
/// below 1e-3 — which is the whole cold-start range these pins cover.
const ORACLE_REL_TOLERANCE: f32 = 1e-4;

/// Floor under the relative bound. The two runtimes disagree by a roughly
/// constant amount in the head's pre-sigmoid output, so at scores near zero
/// — where the sigmoid is its own exponent — that shows up as a relative
/// error of a percent or two on an absolute difference under 1e-7 (worst
/// measured: 9.0e-8, at a pinned 1.5e-5). The floor covers that range and
/// still holds the settled silence score, ~5e-6, to about a tenth of itself.
const ORACLE_ABS_FLOOR: f32 = 5e-7;

/// Check a run's scores against a table captured from the Python
/// implementation.
///
/// Every scored chunk must appear in the table and every table row must have
/// been scored: a pin that quietly skipped rows would let the warm-up
/// boundary or the chunk cadence move without failing anything.
fn assert_matches_oracle(scored: &[ScoredChunk], expected: &[(u64, f32)]) {
    assert_eq!(
        scored.len(),
        expected.len(),
        "scored {} chunks against a table of {}",
        scored.len(),
        expected.len()
    );
    for (sc, (end_sample, expected_score)) in scored.iter().zip(expected) {
        assert_eq!(
            sc.end_sample, *end_sample,
            "step cursor: expected {end_sample}, got {}",
            sc.end_sample
        );
        let bound = (ORACLE_REL_TOLERANCE * expected_score.abs()).max(ORACLE_ABS_FLOOR);
        assert!(
            (sc.score - expected_score).abs() <= bound,
            "score at {end_sample}: expected {expected_score} +/- {bound}, got {}",
            sc.score
        );
    }
}

/// Mel bins per frame of the pinned melspectrogram graph.
const MEL_BINS: usize = 32;
/// Mel frames per embedding window.
const EMB_WINDOW: usize = 76;
/// Mel frames a steady-state chunk adds.
const EMB_STEP: usize = 8;
/// Mel frames the first chunk, over no lookback, yields.
const FIRST_CHUNK_FRAMES: usize = 5;

/// The pinned front's two graphs as sessions of the test's own, run directly
/// by [`whole_segment_max`].
fn front_sessions() -> (Session, Session) {
    let graphs = graph_bytes();
    let load = |bytes: &[u8]| load_session(bytes, 0).expect("a pinned graph loads");
    (load(&graphs.melspectrogram), load(&graphs.embedding))
}

/// Re-derive the maximum wake score from a single whole-clip mel pass,
/// sliding the same windows over the contiguous frames.
///
/// **Not an oracle.** It reimplements the front's and the heads' own choices
/// (the ones-filled mel window, the 5-then-8 cadence, the seeded history, the
/// warm-up), so it can only catch a streaming/batch *self*-consistency break —
/// a chunking bug in the two stages — never a wrong choice made in both
/// places. The external ground truth is `python_per_step_scores_regression`,
/// which pins values produced by openWakeWord 0.6.0 rather than by this
/// crate.
fn whole_segment_max(models: &mut Models, pcm: &[i16]) -> Option<f32> {
    let (mut mel, mut embedding) = front_sessions();
    let mut samples: Vec<f32> = pcm.iter().map(|&s| f32::from(s)).collect();
    let target = samples.len().max(1).div_ceil(CHUNK) * CHUNK;
    samples.resize(target, 0.0);
    let input = Tensor::from_array((vec![1_i64, samples.len() as i64], samples)).unwrap();
    let outputs = mel.run(ort::inputs![input]).unwrap();
    let (_, data) = outputs[0].try_extract_tensor::<f32>().unwrap();
    let frames: Vec<f32> = data.iter().map(|v| v / 10.0 + 2.0).collect();
    drop(outputs);

    let mut mel_window: VecDeque<f32> = VecDeque::from(vec![1.0; EMB_WINDOW * MEL_BINS]);
    let mut ring: VecDeque<Embedding> = models.heads.seed.iter().copied().collect();
    let mut frame_count = 0usize;
    let mut embeddings = 0u64;
    let mut best: Option<f32> = None;
    for frame in frames.chunks(MEL_BINS) {
        mel_window.drain(..MEL_BINS);
        mel_window.extend(frame);
        frame_count += 1;
        if frame_count == FIRST_CHUNK_FRAMES
            || (frame_count > FIRST_CHUNK_FRAMES
                && (frame_count - FIRST_CHUNK_FRAMES).is_multiple_of(EMB_STEP))
        {
            let window: Vec<f32> = mel_window.iter().copied().collect();
            let input =
                Tensor::from_array((vec![1_i64, EMB_WINDOW as i64, MEL_BINS as i64, 1], window))
                    .unwrap();
            let outputs = embedding.run(ort::inputs![input]).unwrap();
            let (_, data) = outputs[0].try_extract_tensor::<f32>().unwrap();
            let mut emb = Embedding([0.0; EMBEDDING_DIM]);
            emb.0.copy_from_slice(&data[..EMBEDDING_DIM]);
            ring.pop_front();
            ring.push_back(emb);
            embeddings += 1;
            if embeddings > WARMUP_CHUNKS {
                let score = models.heads.run(0, &ring).unwrap();
                best = Some(best.map_or(score, |b| b.max(score)));
            }
        }
    }
    best
}

/// Feed a whole clip through fresh streams (push + flush) and return the
/// maximum score — the batch verdict, derived from streaming.
fn stream_max(models: &mut Models, pcm: &[i16]) -> Option<f32> {
    let mut stream = Fed::new(models, 0);
    let mut best: Option<f32> = None;
    let fold = |b: &mut Option<f32>, s: f32| *b = Some(b.map_or(s, |x: f32| x.max(s)));
    for sc in stream.push(models, pcm).unwrap().scored {
        fold(&mut best, sc.score);
    }
    for sc in stream.flush(models).unwrap().scored {
        fold(&mut best, sc.score);
    }
    best
}

/// Streaming and a whole-clip re-derivation agree on the wake decision
/// for the test phrase, and on the score to within the framing
/// difference between them.
#[test]
fn stream_matches_batch_on_wake_phrase() {
    let mut models = test_models();
    let pcm = wake_phrase_pcm();
    let reference = whole_segment_max(&mut models, &pcm).unwrap();
    let streamed = stream_max(&mut models, &pcm).unwrap();
    assert!(
        reference > 0.5,
        "batch oracle must detect the wake phrase, got {reference}"
    );
    assert!(
        streamed > 0.5,
        "streaming must detect the wake phrase, got {streamed}"
    );
    assert!(
        // The bound is the cost of the front's 480-sample lookback being
        // shorter than its 640-sample STFT window: the first frames of each
        // streamed chunk see less left context than the same frames of a
        // single contiguous pass, so the two mel spectra differ slightly at
        // every chunk boundary. Tighten this only by lengthening the
        // lookback — which would break parity with openWakeWord.
        (reference - streamed).abs() < 0.01,
        "streaming score {streamed} diverges materially from batch {reference}"
    );
}

/// Streaming reproduces the whole-clip pass on full-scale noise: both
/// reject, and the two maxima agree to well within the framing difference
/// between them.
#[test]
fn stream_matches_batch_on_noise() {
    let mut models = test_models();
    let pcm = seeded_noise(1, 32_000);
    let reference = whole_segment_max(&mut models, &pcm).unwrap();
    let streamed = stream_max(&mut models, &pcm).unwrap();
    assert!(
        reference <= 0.5,
        "noise must not wake the oracle: {reference}"
    );
    assert!(streamed <= 0.5, "noise must not wake streaming: {streamed}");
    // What makes the bound below mean anything: this clip drives the head
    // well up its range (measured 0.17), so agreement to 1e-3 is agreement
    // to under a percent of the value. Were the maximum to collapse toward
    // zero — a fixture change, a head swap — the comparison would pass on
    // any two small numbers, so the premise is asserted rather than assumed.
    assert!(
        reference > 0.05,
        "the reference score {reference} is too small for the bound below to constrain anything"
    );
    assert!(
        // Not bit-equality: the front's lookback is shorter than its STFT
        // window, so a streamed frame sees less left context than the same
        // frame of one contiguous pass. On this clip that costs 5e-7; the
        // bound is loose enough not to pin a float detail and tight enough to
        // catch a chunking regression.
        (reference - streamed).abs() < 1e-3,
        "streaming score {streamed} diverges from batch {reference}"
    );
}

/// Scores are finite and in `[0, 1]`; a 32 000-sample feed produces one score
/// per processed chunk (none from the warm-up chunks), each end-sample a
/// whole chunk further along.
///
/// The one unit case where a single `push` straddles the warm-up boundary,
/// which is the live path — a caller pushes whatever a block carries — so the
/// run's cursors are asserted here.
#[test]
fn push_scores_on_the_embedding_cadence() {
    let mut models = test_models();
    let mut stream = Fed::new(&models, 0);
    let pcm = seeded_noise(2, 32_000);
    let report = stream.push(&mut models, &pcm).unwrap();
    assert_eq!(
        report.unscored,
        Some(UnscoredRun {
            chunks: WARMUP_CHUNKS as u32,
            first_chunk_end: CHUNK_FRAMES,
            last_chunk_end: WARMUP_CHUNKS * CHUNK_FRAMES,
        }),
        "the warm-up run this push consumed before it started scoring"
    );
    let scored = report.scored;
    let chunk_count = 32_000_usize.div_ceil(CHUNK);
    assert_eq!(
        scored.len(),
        chunk_count.saturating_sub(WARMUP_CHUNKS as usize),
        "one score per chunk past the {WARMUP_CHUNKS} warm-up chunks over {chunk_count} chunks"
    );
    for (i, sc) in scored.iter().enumerate() {
        assert!(sc.score.is_finite(), "score {} not finite: {}", i, sc.score);
        assert!(
            (0.0..=1.0).contains(&sc.score),
            "sigmoid score {} out of range: {}",
            i,
            sc.score
        );
        assert_eq!(
            sc.end_sample,
            readiness_frames(16) + i as u64 * CHUNK_FRAMES,
            "score {i} window-end cursor"
        );
    }
}

/// Wake scoring starts on the first chunk past the warm-up, at that chunk's
/// own sample cursor — upstream's five suppressed predictions, reproduced by
/// producing no `ScoredChunk` at all for them.
#[test]
fn first_score_waits_for_warmup() {
    let mut models = test_models();
    let mut stream = Fed::new(&models, 0);
    let warmup = WARMUP_CHUNKS as usize;

    let warm = stream
        .push(&mut models, &seeded_noise(8, warmup * CHUNK))
        .unwrap();
    assert!(
        warm.scored.is_empty(),
        "the first {WARMUP_CHUNKS} chunks are suppressed"
    );
    assert_eq!(
        warm.unscored,
        Some(UnscoredRun {
            chunks: WARMUP_CHUNKS as u32,
            first_chunk_end: CHUNK_FRAMES,
            last_chunk_end: WARMUP_CHUNKS * CHUNK_FRAMES,
        }),
        "and the stream reports the run it consumed, both ends of it"
    );
    let report = stream.push(&mut models, &seeded_noise(9, CHUNK)).unwrap();
    assert_eq!(report.scored.len(), 1, "the next chunk scores");
    assert_eq!(
        report.scored[0].end_sample,
        readiness_frames(16),
        "the first score ends at the readiness cursor"
    );
    assert_eq!(
        report.unscored, None,
        "a warmed push consumes nothing blind"
    );
}

/// The seed-then-shift order, pinned directly: a fresh stream holds nothing,
/// and its first chunk leaves the seed's most recent sixteen less the oldest
/// with that chunk's own embedding at the end. Same after a reset.
///
/// The last slot is checked against the embedding the front emitted for that
/// chunk, not merely against the seed entry it displaced: a placeholder, a
/// duplicated seed entry or an uninitialised slot all differ from the
/// displaced entry too, and a placeholder reaching the wake head is the
/// regression this seeding exists to prevent.
#[test]
fn first_step_installs_seed_history() {
    let mut models = test_models();
    let history = &seed()[SEED_EMBEDDINGS - 16..];
    let mut stream = Fed::new(&models, 0);
    assert_eq!(stream.chunks_processed(), 0);
    assert!(stream.stream.ring().is_empty(), "nothing before a step");

    let pcm = seeded_noise(11, CHUNK);
    let expected = embeddings_from(&mut models.front, 0, &pcm)[0].body;
    assert!(
        expected.0.iter().any(|v| *v != 0.0),
        "the front's embedding is not itself a placeholder"
    );
    assert_ne!(expected, history[0], "nor a copy of the displaced seed");

    let check_one_step = |stream: &mut Fed, models: &mut Models| {
        stream.push(models, &pcm).unwrap();
        let ring = stream.stream.ring();
        assert_eq!(ring.len(), 16, "the ring is full after one step");
        assert_eq!(&ring[..15], &history[1..], "the seed shifted by one");
        assert_eq!(
            ring[15], expected,
            "the last slot holds this chunk's own embedding"
        );
    };

    check_one_step(&mut stream, &mut models);
    stream.reset(0);
    assert!(
        stream.stream.ring().is_empty(),
        "reset returns the ring to empty"
    );
    check_one_step(&mut stream, &mut models);
}

/// The Python implementation's scores over the 32 000 samples of digital
/// silence that open both the wake-phrase fixture and the silence fixture:
/// chunks 6..=25, the stream's cold start scored step for step.
///
/// Named once and shared by both tables below, because they are the same
/// measurement: a drift in the cold start — the failure this seeding exists
/// to prevent — then fails both tests and can only be re-blessed in one
/// place, rather than being pasted stale into the longer table.
///
/// Captured with `testdata/capture_scores.py --fixture silence` over the
/// pinned graphs.
const SILENT_PREFIX_SCORES: [(u64, f32); 20] = [
    (7_680, 0.000002563),
    (8_960, 0.000003457),
    (10_240, 0.000006527),
    (11_520, 0.000013530),
    (12_800, 0.000015259),
    (14_080, 0.000028193),
    (15_360, 0.000025392),
    (16_640, 0.000019789),
    (17_920, 0.000029117),
    (19_200, 0.000022173),
    (20_480, 0.000010639),
    (21_760, 0.000005692),
    (23_040, 0.000004858),
    (24_320, 0.000004649),
    (25_600, 0.000004619),
    (26_880, 0.000004381),
    (28_160, 0.000004292),
    (29_440, 0.000004351),
    (30_720, 0.000004858),
    (32_000, 0.000005037),
];

/// What digital silence settles to once the seed embeddings have left the
/// window: every chunk from 26 on scores the same value, so the silence
/// table names it once instead of repeating it 25 times.
const SETTLED_SILENCE_SCORE: f32 = 0.000005037;

/// Pins every scored step on the test phrase behind silence against
/// Python openWakeWord 0.6.0 `Model.predict`, chunk for chunk: the shape of
/// the whole climb, not just its peak, so a front end that drifts early and
/// still happens to cross the threshold late fails here.
///
/// Captured with `testdata/capture_scores.py --fixture wake-phrase
/// --wake-phrase-wav sansio/silero_vad/testdata/wake-phrase.wav` over the
/// pinned graphs; its README says what forces a re-capture.
#[test]
fn python_per_step_scores_regression() {
    let mut models = test_models();
    let mut stream = Fed::new(&models, 0);
    let mut pcm = vec![0_i16; 32_000];
    pcm.extend(wake_phrase_pcm());
    let mut scored = stream.push(&mut models, &pcm).unwrap().scored;
    scored.extend(stream.flush(&mut models).unwrap().scored);
    // The phrase's own climb, from where the fixture's leading silence ends.
    let phrase = [
        (33_280, 0.000002891),
        (34_560, 0.000002235),
        (35_840, 0.000001907),
        (37_120, 0.000001818),
        (38_400, 0.000001639),
        (39_680, 0.000002205),
        (40_960, 0.000009954),
        (42_240, 0.000315994),
        (43_520, 0.022298783),
        (44_800, 0.101_052_37),
        (46_080, 0.197_546_42),
        (47_360, 0.609_890_8),
        (48_640, 0.852_638_7),
        (49_920, 0.578_628_06),
        (51_200, 0.989_247_8),
        (52_480, 0.983_769_95),
        (53_760, 0.994_896_65),
    ];
    let expected: Vec<(u64, f32)> = SILENT_PREFIX_SCORES.iter().copied().chain(phrase).collect();
    assert_matches_oracle(&scored, &expected);
}

/// Digital silence, the input a broken cold start turned into a 0.9999
/// detection on another head: every scored step pinned against the Python
/// implementation, and — independently of the table, because a re-capture
/// could move it — nothing anywhere near a detection, before or after a reset.
///
/// Captured with `testdata/capture_scores.py --fixture silence` over the
/// pinned graphs.
#[test]
fn python_silence_scores_regression() {
    let mut models = test_models();
    let mut stream = Fed::new(&models, 0);
    // Chunks 6..=25 are the shared cold start; 26..=50 are the settled tail
    // of a clip that is silence all the way through.
    let expected: Vec<(u64, f32)> = SILENT_PREFIX_SCORES
        .iter()
        .copied()
        .chain((26..=50).map(|chunk: u64| (chunk * CHUNK_FRAMES, SETTLED_SILENCE_SCORE)))
        .collect();
    let silence = vec![0_i16; 64_000];

    for pass in ["cold", "after reset"] {
        let scored = stream.push(&mut models, &silence).unwrap().scored;
        assert_matches_oracle(&scored, &expected);
        for sc in &scored {
            assert!(
                sc.score < 0.01,
                "{pass}: silence scored {} at {}",
                sc.score,
                sc.end_sample
            );
            assert!(
                stream.arm(sc, 0.5).is_none(),
                "{pass}: silence armed at {}",
                sc.end_sample
            );
        }
        stream.reset(0);
    }
}

/// Quiet uniform noise at the level of a quiet room: pinned against the
/// Python implementation step for step, and never close to firing. The seeded
/// history is itself noise, so this is where a head that reacts to its own
/// cold start would show up as a score that keeps climbing instead of
/// settling.
///
/// Level-matched only — it is not a room recording, and no room recording
/// enters this tree. The durable check is the pin; a real capture is run
/// through the same script by hand.
///
/// Captured with `testdata/capture_scores.py --fixture quiet-noise` over the
/// pinned graphs.
#[test]
fn quiet_noise_never_arms() {
    let mut models = test_models();
    let mut stream = Fed::new(&models, 0);
    let expected = [
        (7_680, 0.000003427),
        (8_960, 0.000012606),
        (10_240, 0.000103831),
        (11_520, 0.000860631),
        (12_800, 0.001726121),
        (14_080, 0.004702747),
        (15_360, 0.006756723),
        (16_640, 0.006465554),
        (17_920, 0.017_624_23),
        (19_200, 0.040_995_09),
        (20_480, 0.014019519),
        (21_760, 0.000898659),
        (23_040, 0.000226647),
        (24_320, 0.000097662),
        (25_600, 0.000077516),
        (26_880, 0.000063598),
        (28_160, 0.000036955),
        (29_440, 0.000039160),
        (30_720, 0.000019312),
        (32_000, 0.000013590),
        (33_280, 0.000008404),
        (34_560, 0.000011951),
        (35_840, 0.000018835),
        (37_120, 0.000025332),
        (38_400, 0.000039846),
        (39_680, 0.000057817),
        (40_960, 0.000040531),
        (42_240, 0.000024974),
        (43_520, 0.000026226),
        (44_800, 0.000025094),
        (46_080, 0.000026315),
        (47_360, 0.000033617),
        (48_640, 0.000045478),
        (49_920, 0.000079632),
        (51_200, 0.000137925),
        (52_480, 0.000124246),
        (53_760, 0.000106305),
        (55_040, 0.000105709),
        (56_320, 0.000134289),
        (57_600, 0.000150889),
        (58_880, 0.000105023),
        (60_160, 0.000054926),
        (61_440, 0.000030249),
        (62_720, 0.000021309),
        (64_000, 0.000013262),
    ];
    let scored = stream.push(&mut models, &quiet_noise_pcm()).unwrap().scored;
    assert_matches_oracle(&scored, &expected);
    for sc in &scored {
        assert!(
            stream.arm(sc, 0.5).is_none(),
            "quiet noise armed at {} with {}",
            sc.end_sample,
            sc.score
        );
    }
}

/// The quiet-noise stand-in is exactly the clip the capture script
/// generates: same length, same amplitude bound, same bytes. Drift in either
/// copy of the generator fails here rather than moving the scores pinned
/// above under everyone.
#[test]
fn quiet_noise_matches_pinned_digest() {
    let pcm = quiet_noise_pcm();
    assert_eq!(pcm.len(), QUIET_NOISE_SAMPLES, "quiet-noise clip length");
    assert!(
        pcm.iter()
            .all(|&s| (-QUIET_NOISE_AMPLITUDE..QUIET_NOISE_AMPLITUDE).contains(&s)),
        "every sample is within the stand-in's amplitude bound"
    );
    assert_eq!(
        sha256_s16(&pcm),
        QUIET_NOISE_SHA256,
        "the quiet-noise clip's bytes moved; `quiet_noise_never_arms`'s pins no longer describe it"
    );
}

/// What [`WAKE_END_LAG_SAMPLES`] actually buys, measured against the test
/// phrase rather than restated from the constant.
///
/// The fixture is 32 000 samples of silence then the 20 507-sample "Hey
/// Jarvis" clip, so the phrase occupies 32 000..52 507. The first
/// threshold crossing must therefore name a position *inside* the phrase —
/// past enough of it to be the phrase that scored, and short of its end so
/// audio taken after it does not begin before the phrase is over. The head
/// goes on climbing past the end of the clip
/// (`python_per_step_scores_regression` peaks at 53 760), which is exactly why
/// the position is backed off.
#[test]
fn first_arm_lands_inside_the_wake_phrase() {
    let mut models = test_models();
    let mut stream = Fed::new(&models, 0);
    let lead = 32_000_usize;
    let phrase = wake_phrase_pcm();
    let phrase_end = lead + phrase.len();
    let mut pcm = vec![0_i16; lead];
    pcm.extend_from_slice(&phrase);

    let mut scored = stream.push(&mut models, &pcm).unwrap().scored;
    scored.extend(stream.flush(&mut models).unwrap().scored);
    let first = scored
        .iter()
        .find_map(|sc| stream.arm(sc, 0.5))
        .expect("the test phrase fires");

    assert_eq!(
        first.wake_end_sample, 46_080,
        "the first crossing's position moved; scores: {scored:?}"
    );
    assert!(
        first.wake_end_sample > lead as u64,
        "position {} precedes the phrase at {lead}",
        first.wake_end_sample
    );
    assert!(
        first.wake_end_sample < phrase_end as u64,
        "position {} runs past the phrase end {phrase_end}",
        first.wake_end_sample
    );
    let chunk_end = first.wake_end_sample + CHUNK_FRAMES;
    assert_eq!(first.heard, span(chunk_end - heard_frames(16), chunk_end));
    assert!(first.heard.start() <= lead as u64);
    assert!(first.heard.end() >= first.wake_end_sample);
}

/// A score of sixteen embeddings reads the oldest fifteen chunks back, each
/// over 76 mel frames, the oldest of which reads one STFT window; and the
/// three pinned heads each declare a window of sixteen.
#[test]
fn the_pinned_heads_take_sixteen_and_a_score_of_sixteen_hears_31_840_frames() {
    assert_eq!(heard_frames(16), 31_840);
    assert_eq!(heard_frames(16), 15 * 1280 + 75 * 160 + 640);
    assert_eq!(heard_frames(22), 39_520);
    assert_eq!(heard_frames(34), 54_880);
    let models = models_of(&[alexa(), hey_jarvis(), hey_mycroft()]);
    for head in 0..3 {
        assert_eq!(models.heads.window(head), 16, "head {head}");
    }
    assert_eq!(models.heads.look_back(), 16);
    assert_eq!(models.heads.heard_frames(), 31_840);
}

/// A window of none has no reach back: `heard_frames(0)` panics at run time,
/// in the optimised build the tests run, rather than wrapping.
#[test]
#[should_panic(expected = "a window is one embedding or more")]
fn heard_frames_of_no_window_panics() {
    heard_frames(std::hint::black_box(0));
}

/// `heard` is clipped at the anchor: a fire before the look-back fits after
/// the first frame given starts at that frame, before a reset and after it,
/// and a fire late in the stream is the whole look-back.
#[test]
fn heard_is_clipped_at_the_anchor() {
    const ANCHOR: u64 = 500_000;
    const RE_ANCHOR: u64 = 9_000_000;
    let mut models = test_models();
    let mut stream = Fed::new(&models, ANCHOR);
    stream
        .push(&mut models, &[0_i16; CHUNK])
        .expect("one chunk anchors the stream");
    let at = |end: u64| ScoredChunk {
        score: 0.9,
        end_sample: end,
    };

    let early = stream
        .arm(&at(ANCHOR + 10 * CHUNK_FRAMES), 0.5)
        .expect("crossing arms");
    assert_eq!(early.heard, span(ANCHOR, ANCHOR + 10 * CHUNK_FRAMES));

    let late_end = ANCHOR + 60 * CHUNK_FRAMES;
    let late = stream.arm(&at(late_end), 0.5).expect("past the refractory");
    assert_eq!(late.heard, span(late_end - heard_frames(16), late_end));
    assert_eq!(late.heard.len(), heard_frames(16));

    stream.reset(RE_ANCHOR);
    stream
        .push(&mut models, &[0_i16; CHUNK])
        .expect("one chunk anchors the stream again");
    let after = stream
        .arm(&at(RE_ANCHOR + 20 * CHUNK_FRAMES), 0.5)
        .expect("a reset clears the refractory");
    assert_eq!(after.heard, span(RE_ANCHOR, RE_ANCHOR + 20 * CHUNK_FRAMES));
}

/// A sub-chunk feed computes one embedding on flush but cannot be wake-scored.
#[test]
fn sub_chunk_does_not_score() {
    let mut models = test_models();
    let mut stream = Fed::new(&models, 0);
    let pcm = seeded_noise(3, 100);
    assert_eq!(
        stream.push(&mut models, &pcm).unwrap(),
        Report::default(),
        "100 samples is under one chunk: nothing scored, nothing consumed"
    );
    let flushed = stream.flush(&mut models).unwrap();
    assert!(
        flushed.scored.is_empty(),
        "the padded chunk is the first of the {WARMUP_CHUNKS} warm-up chunks"
    );
    assert_eq!(
        flushed.unscored.map(|run| run.chunks),
        Some(1),
        "and it is reported as consumed"
    );
    assert_eq!(stream.push(&mut models, &[]).unwrap(), Report::default());
}

/// Chunks feed identically whether delivered whole or split at ragged offsets:
/// the pending buffer stitches the split, so the scores match.
#[test]
fn split_pushes_match_single_push() {
    let mut models = test_models();
    let pcm = seeded_noise(5, 8 * CHUNK);

    let mut whole = Fed::new(&models, 0);
    let one_shot = whole.push(&mut models, &pcm).unwrap().scored;
    assert!(!one_shot.is_empty());

    let mut split = Fed::new(&models, 0);
    let mut split_scores = Vec::new();
    for part in pcm.chunks(700) {
        split_scores.extend(split.push(&mut models, part).unwrap().scored);
    }
    assert_eq!(
        one_shot, split_scores,
        "chunking must be delivery-invariant"
    );
}

/// `reset` returns the stream to cold-start, including wake readiness.
#[test]
fn reset_restores_cold_start() {
    let mut models = test_models();
    let a = seeded_noise(1, 3 * CHUNK);
    let b = seeded_noise(2, 3 * CHUNK);

    let mut reused = Fed::new(&models, 0);
    let _ = reused.push(&mut models, &a).unwrap();
    reused.reset(0);
    let after_reset = reused.push(&mut models, &b).unwrap();

    let mut fresh = Fed::new(&models, 0);
    let fresh_scores = fresh.push(&mut models, &b).unwrap();
    assert_eq!(
        after_reset.unscored, fresh_scores.unscored,
        "including the warm-up run each reports"
    );
    assert_eq!(
        after_reset, fresh_scores,
        "reset must clear all rolling state"
    );
}

#[test]
fn reset_clears_wake_readiness() {
    let mut models = test_models();
    let mut stream = Fed::new(&models, 0);
    let warmup = WARMUP_CHUNKS as usize;
    assert_eq!(
        stream
            .push(&mut models, &seeded_noise(8, (warmup + 1) * CHUNK))
            .unwrap()
            .scored
            .len(),
        1,
        "a warmed stream scores"
    );
    stream.reset(0);
    assert!(
        stream
            .push(&mut models, &seeded_noise(9, warmup * CHUNK))
            .unwrap()
            .scored
            .is_empty()
    );
    let scored = stream
        .push(&mut models, &seeded_noise(10, CHUNK))
        .unwrap()
        .scored;
    assert_eq!(
        scored.len(),
        1,
        "reset makes the stream serve its warm-up again"
    );
}

/// The cold-start guarantee, end to end through the public surface: a
/// stream fed nothing but digital silence offers `arm` no chunk it can fire
/// on until the warm-up has passed, even with the threshold below every
/// possible score. Readiness is enforced by there being no `ScoredChunk` to
/// arm, which is why `arm` needs no guard of its own. One sample more and
/// there is a chunk, and that threshold fires on it.
#[test]
fn a_threshold_below_zero_still_cannot_wake_on_cold_silence() {
    let mut models = test_models();
    let mut stream = Fed::new(&models, 0);
    let scored = stream
        .push(&mut models, &vec![0_i16; readiness_frames(16) as usize - 1])
        .unwrap()
        .scored;
    assert!(
        scored.is_empty(),
        "under {} samples cannot be scored: {scored:?}",
        readiness_frames(16)
    );

    let scored = stream.push(&mut models, &[0_i16]).unwrap().scored;
    assert_eq!(scored.len(), 1, "the readiness sample completes one chunk");
    assert!(
        stream.arm(&scored[0], -1.0).is_some(),
        "a threshold below every score fires on the first chunk there is"
    );
}

/// `arm` fires on a threshold crossing, then suppresses further crossings for
/// `REFRACTORY_SAMPLES`, then fires again once the window elapses.
#[test]
fn arm_enforces_threshold_and_refractory() {
    let mut stream = Fed::new(&test_models(), 0);
    assert_eq!(
        stream.arm(
            &ScoredChunk {
                score: 0.4,
                end_sample: CHUNK_FRAMES
            },
            0.5
        ),
        None
    );
    let first = stream
        .arm(
            &ScoredChunk {
                score: 0.9,
                end_sample: 2 * CHUNK_FRAMES,
            },
            0.5,
        )
        .expect("crossing arms");
    assert_eq!(first.wake_end_sample, CHUNK_FRAMES);
    assert_eq!(
        stream.arm(
            &ScoredChunk {
                score: 0.95,
                end_sample: 2 * CHUNK_FRAMES + REFRACTORY_SAMPLES - 1,
            },
            0.5
        ),
        None,
        "double-fire on one phrase must be suppressed"
    );
    assert!(
        stream
            .arm(
                &ScoredChunk {
                    score: 0.8,
                    end_sample: 2 * CHUNK_FRAMES + REFRACTORY_SAMPLES,
                },
                0.5
            )
            .is_some(),
        "a crossing past the refractory window arms again"
    );
}

/// A fire whose chunk ends within the refractory of `u64::MAX` saturates the
/// refractory's end instead of overflowing, and holds off the next chunk.
#[test]
fn a_refractory_near_the_top_of_the_index_saturates() {
    let end = u64::MAX - CHUNK_FRAMES;
    let mut stream = Fed::new(&test_models(), end - 6 * CHUNK_FRAMES);
    let fire = stream
        .arm(
            &ScoredChunk {
                score: 0.9,
                end_sample: end,
            },
            0.5,
        )
        .expect("crossing arms");
    assert_eq!(fire.wake_end_sample, end - CHUNK_FRAMES);
    assert_eq!(
        stream.arm(
            &ScoredChunk {
                score: 0.9,
                end_sample: end + CHUNK_FRAMES - 1,
            },
            0.5
        ),
        None
    );
}

/// Bytes that are no graph, in each head's slot in turn with the other real,
/// are a load error naming that head by its index.
#[test]
fn bytes_that_are_no_graph_are_a_load_error_naming_the_head() {
    let not_a_graph: &[u8] = b"these bytes are not an ONNX graph";
    for (heads, index) in [
        ([not_a_graph, hey_jarvis()], 0),
        ([hey_jarvis(), not_a_graph], 1),
    ] {
        match refusal_of(&heads) {
            OwwError::Load { head, .. } => {
                assert_eq!(head, index, "the error names the head that did not load")
            }
            other => panic!("head {index}: expected a load error, got {other:?}"),
        }
    }
}

#[test]
fn wake_error_display_names_the_cause() {
    let load = OwwError::Load {
        head: 4,
        detail: "no such graph".to_string(),
    }
    .to_string();
    assert!(load.contains("wake head 4") && load.contains("no such graph"));
    assert!(
        OwwError::Inference("session run".to_string())
            .to_string()
            .contains("session run")
    );
    let non_finite = OwwError::NonFiniteScore { head: 2 }.to_string();
    assert!(non_finite.contains("non-finite") && non_finite.contains('2'));
    assert!(OwwError::Failed.to_string().contains("reset"));
    let heads = OwwError::Heads {
        stream: vec![16, 22].into(),
        heads: vec![16].into(),
    }
    .to_string();
    assert!(
        heads.contains("[16, 22]") && heads.contains("[16]"),
        "{heads}"
    );
    let chunk = OwwError::Chunk { frames: 640 }.to_string();
    assert!(chunk.contains("640") && chunk.contains("1280"), "{chunk}");
}

/// Heads of no head are refused before anything loads.
#[test]
fn no_head_is_refused() {
    assert!(matches!(refusal_of(&[]), OwwError::NoHeads));
}

/// The same audio through a stream started at 0 and one started at
/// 1 000 000 scores the same, and every position the second reports is
/// larger by exactly 1 000 000; a reset re-anchors the same way.
#[test]
fn positions_are_counted_from_the_start_given() {
    const OFFSET: u64 = 1_000_000;
    const RE_ANCHOR: u64 = 7_000_000;
    let mut models = test_models();
    let mut pcm = vec![0_i16; 32_000];
    pcm.extend(wake_phrase_pcm());

    let run = |stream: &mut Fed, models: &mut Models| {
        let report = stream.push(models, &pcm).unwrap();
        let fire = report
            .scored
            .iter()
            .find_map(|sc| stream.arm(sc, 0.5))
            .expect("the test phrase fires");
        (report, fire)
    };

    let mut at_zero = Fed::new(&models, 0);
    let (zero, zero_fire) = run(&mut at_zero, &mut models);
    let mut offset = Fed::new(&models, OFFSET);
    let (moved, moved_fire) = run(&mut offset, &mut models);
    offset.reset(RE_ANCHOR);
    let (re_anchored, re_anchored_fire) = run(&mut offset, &mut models);

    for (base, report, fire) in [
        (OFFSET, &moved, moved_fire),
        (RE_ANCHOR, &re_anchored, re_anchored_fire),
    ] {
        assert_eq!(report.scored.len(), zero.scored.len());
        for (a, b) in zero.scored.iter().zip(&report.scored) {
            assert_eq!(a.score, b.score, "the start moves no score");
            assert_eq!(b.end_sample, a.end_sample + base);
        }
        let (z, r) = (zero.unscored.unwrap(), report.unscored.unwrap());
        assert_eq!(r.chunks, z.chunks);
        assert_eq!(r.first_chunk_end, z.first_chunk_end + base);
        assert_eq!(r.last_chunk_end, z.last_chunk_end + base);
        assert_eq!(fire.score, zero_fire.score);
        assert_eq!(fire.wake_end_sample, zero_fire.wake_end_sample + base);
        assert_eq!(
            fire.heard,
            span(zero_fire.heard.start() + base, zero_fire.heard.end() + base)
        );
    }
}

/// The threshold is `arm`'s, given per call: the same score fails one
/// threshold and passes another, and a fire starts the refractory whatever
/// threshold a later call is given.
#[test]
fn the_threshold_is_given_on_each_call() {
    let mut stream = Fed::new(&test_models(), 0);
    let chunk = |n: u64, score: f32| ScoredChunk {
        score,
        end_sample: n * CHUNK_FRAMES,
    };
    assert_eq!(
        stream.arm(&chunk(6, 0.6), 0.7),
        None,
        "0.6 is not above 0.7"
    );
    assert_eq!(
        stream.arm(&chunk(6, 0.99), f32::NAN),
        None,
        "NaN never fires"
    );
    let fired = stream.arm(&chunk(7, 0.6), 0.5).expect("0.6 is above 0.5");
    assert_eq!(fired.score, 0.6);
    assert_eq!(fired.wake_end_sample, 6 * CHUNK_FRAMES);
    assert_eq!(
        stream.arm(&chunk(8, 0.99), -1.0),
        None,
        "inside the refractory no threshold fires"
    );
}

/// `flush` with nothing buffered reports nothing: a fresh stream, and one
/// whose pushes ended on a chunk boundary.
#[test]
fn flush_on_an_empty_buffer_reports_nothing() {
    let mut models = test_models();
    let mut stream = Fed::new(&models, 0);
    assert_eq!(stream.flush(&mut models).unwrap(), Report::default());
    stream
        .push(&mut models, &seeded_noise(14, 2 * CHUNK))
        .unwrap();
    assert_eq!(stream.flush(&mut models).unwrap(), Report::default());
    assert_eq!(stream.chunks_processed(), 2, "and steps nothing");
}

/// A clone taken with part of a chunk buffered continues exactly as the
/// original: the same messages, the same scores to the bit.
#[test]
fn a_clone_taken_mid_chunk_continues_as_the_original() {
    let mut models = test_models();
    let pcm = seeded_noise(20, 9 * CHUNK + 300);
    let cut = 3 * CHUNK + 500;
    let mut original = Fed::new(&models, 40_000);
    original.push(&mut models, &pcm[..cut]).unwrap();
    let mut clone = original.clone();

    let a = original.push(&mut models, &pcm[cut..]).unwrap();
    let b = clone.push(&mut models, &pcm[cut..]).unwrap();
    assert!(!a.scored.is_empty(), "the rest scores");
    assert_eq!(a, b);
    let bits = |r: &Report| {
        r.scored
            .iter()
            .map(|s| s.score.to_bits())
            .collect::<Vec<_>>()
    };
    assert_eq!(bits(&a), bits(&b), "to the bit");
}

/// Heads whose one head answers no number: they load, run the five warm-up
/// chunks, and fail with `NonFiniteScore` on the first chunk scored.
fn models_failing_at_the_first_score() -> Models {
    models_of(&[A_HEAD_ANSWERING_NO_NUMBER])
}

/// A head's failure returns that error, keeps the messages already emitted,
/// and stops the stream: the next embedding is refused with `Failed`, and
/// after `reset` the stream scores again from cold.
#[test]
fn an_inference_failure_stops_the_stream_until_reset() {
    let mut models = models_failing_at_the_first_score();
    let mut stream = OwwStream::new(&models.heads);
    let start = 3_000;
    let embeddings = embeddings_from(&mut models.front, start, &seeded_noise(30, 8 * CHUNK));

    let (result, emitted) = score_keeping(&mut stream, &mut models.heads, &embeddings);
    match result {
        Err(OwwError::NonFiniteScore { head: 0 }) => {}
        other => panic!("the wake head fails on the first chunk scored: {other:?}"),
    }
    assert_eq!(
        emitted.iter().map(|m| (m.span, m.body)).collect::<Vec<_>>(),
        (0..WARMUP_CHUNKS)
            .map(|n| (
                span(start + n * CHUNK_FRAMES, start + (n + 1) * CHUNK_FRAMES),
                HeadScore {
                    head: 0,
                    score: ChunkScore::Warmup
                }
            ))
            .collect::<Vec<_>>(),
        "the warm-up messages emitted before the failure stand"
    );

    let (result, emitted) = score_keeping(&mut stream, &mut models.heads, &embeddings[6..]);
    match result {
        Err(OwwError::Failed) => {}
        other => panic!("the next embedding after the failure: {other:?}"),
    }
    assert!(emitted.is_empty());

    stream.reset();
    let warmed = score_into(
        &mut stream,
        &mut models.heads,
        &embeddings[..WARMUP_CHUNKS as usize],
    )
    .unwrap();
    assert_eq!(
        warmed.len(),
        WARMUP_CHUNKS as usize,
        "after reset the stream runs again"
    );
}

/// A message of another length than a chunk, one that does not follow the
/// last, and heads of other windows are each refused with their own error,
/// emit nothing, and leave the stream scoring exactly as a clone taken before
/// them; with two faults at once the first in the documented order is the
/// one refused.
#[test]
fn refused_messages_change_nothing_and_come_in_the_documented_order() {
    let mut models = models_of(&[hey_jarvis(), A_HEAD_OF_22]);
    let mut other = test_models();
    let embeddings = embeddings_from(&mut models.front, 1_000, &seeded_noise(23, 9 * CHUNK));
    let mut stream = OwwStream::new(&models.heads);
    score_into(&mut stream, &mut models.heads, &embeddings[..3]).unwrap();
    let mut before = stream.clone();
    let next = embeddings[3].span.start();

    let short = Message {
        span: span(next, next + CHUNK_FRAMES - 1),
        ..embeddings[3]
    };
    let late = embeddings[4];
    let refuse = |stream: &mut OwwStream, heads: &mut OwwHeads, m: &Message<Embedding>| {
        stream.score(heads, m, &mut |_: Message<HeadScore>| {
            panic!("a refused message emits nothing")
        })
    };
    match refuse(&mut stream, &mut models.heads, &short) {
        Err(OwwError::Chunk { frames }) => assert_eq!(frames, CHUNK_FRAMES - 1),
        other => panic!("a message shorter than a chunk: {other:?}"),
    }
    match refuse(&mut stream, &mut models.heads, &late) {
        Err(OwwError::Span(SpanError::NotContinuous { expected, got })) => {
            assert_eq!((expected, got), (next, late.span.start()));
        }
        other => panic!("a message that does not follow: {other:?}"),
    }
    // Other heads and a message that does not follow: `Heads`.
    match refuse(&mut stream, &mut other.heads, &late) {
        Err(OwwError::Heads { stream, heads }) => {
            assert_eq!((&*stream, &*heads), (&[16, 22][..], &[16][..]));
        }
        other => panic!("heads of other windows: {other:?}"),
    }
    // A short message that does not follow: `Chunk`.
    let short_late = Message {
        span: span(late.span.start(), late.span.end() - 1),
        ..late
    };
    assert!(matches!(
        refuse(&mut stream, &mut models.heads, &short_late),
        Err(OwwError::Chunk { .. })
    ));

    let a = score_into(&mut stream, &mut models.heads, &embeddings[3..]).unwrap();
    let b = score_into(&mut before, &mut models.heads, &embeddings[3..]).unwrap();
    assert!(a.iter().any(|m| m.body.score != ChunkScore::Warmup));
    assert_eq!(a, b, "as the clone taken before the refusals");

    // Stopped, and heads of other windows: `Failed`.
    let mut failing = models_of(&[hey_jarvis(), A_HEAD_ANSWERING_NO_NUMBER]);
    let mut stopped = OwwStream::new(&failing.heads);
    assert!(score_into(&mut stopped, &mut failing.heads, &embeddings[..6]).is_err());
    assert!(matches!(
        refuse(&mut stopped, &mut other.heads, &embeddings[6]),
        Err(OwwError::Failed)
    ));
    // A reset keeps the windows.
    stopped.reset();
    assert!(matches!(
        refuse(&mut stopped, &mut other.heads, &embeddings[0]),
        Err(OwwError::Heads { .. })
    ));
}

/// Every message of scoring `pcm` from frame 0 through fresh streams made
/// for the models' heads, and the heads' result.
fn score_all(models: &mut Models, pcm: &[i16]) -> (Result<(), OwwError>, Vec<Message<HeadScore>>) {
    let embeddings = embeddings_from(&mut models.front, 0, pcm);
    let mut stream = OwwStream::new(&models.heads);
    score_keeping(&mut stream, &mut models.heads, &embeddings)
}

/// The score bits of one message, `None` for a warm-up.
fn bits(m: &Message<HeadScore>) -> Option<u32> {
    match m.body.score {
        ChunkScore::Warmup => None,
        ChunkScore::Score(s) => Some(s.to_bits()),
    }
}

/// Three heads: each chunk says one message per head, in head order, warm-ups
/// included, all stamped with the chunk's span; and `hey_jarvis`'s messages
/// on its phrase are bit for bit those it says loaded alone, whichever index
/// it is at.
#[test]
fn each_chunk_says_one_message_per_head_and_a_head_scores_as_it_does_alone() {
    let mut pcm = vec![0_i16; 32_000];
    pcm.extend(wake_phrase_pcm());
    let (alone, alone_messages) = score_all(&mut test_models(), &pcm);
    alone.unwrap();
    let alone_bits: Vec<_> = alone_messages.iter().map(|m| (m.span, bits(m))).collect();

    let orders: [[&[u8]; 3]; 3] = [
        [hey_jarvis(), alexa(), hey_mycroft()],
        [alexa(), hey_jarvis(), hey_mycroft()],
        [alexa(), hey_mycroft(), hey_jarvis()],
    ];
    for (at, heads) in orders.iter().enumerate() {
        let mut models = models_of(heads);
        assert_eq!(models.heads.heads(), 3);
        let (result, messages) = score_all(&mut models, &pcm);
        result.unwrap();
        assert_eq!(messages.len(), 3 * alone_messages.len());
        for (three, alone) in messages.chunks(3).zip(&alone_bits) {
            assert_eq!(
                three.iter().map(|m| m.body.head).collect::<Vec<_>>(),
                [0, 1, 2],
                "head order"
            );
            for m in three {
                assert_eq!(m.stream, KEY);
                assert_eq!(m.span, alone.0, "every head's message has the chunk's span");
            }
            assert_eq!(
                (three[at].span, bits(&three[at])),
                *alone,
                "hey_jarvis at index {at} scores as it does alone"
            );
        }
        assert_eq!(
            messages
                .iter()
                .take(3 * WARMUP_CHUNKS as usize)
                .filter(|m| m.body.score == ChunkScore::Warmup)
                .count(),
            3 * WARMUP_CHUNKS as usize,
            "every head says each warm-up chunk"
        );
    }
}

/// A head of 22 beside `hey_jarvis`: the ring keeps 22; `hey_jarvis` scores
/// bit for bit as it does alone; and every score of the head of 22 is the sum
/// of the embedding 22 back, the oldest of its window, seed embeddings
/// included for its first chunks.
#[test]
fn a_head_of_22_reads_22_back_and_a_head_of_16_beside_it_scores_as_alone() {
    let mut pcm = vec![0_i16; 32_000];
    pcm.extend(wake_phrase_pcm());
    let (alone, alone_messages) = score_all(&mut test_models(), &pcm);
    alone.unwrap();

    let mut models = models_of(&[hey_jarvis(), A_HEAD_OF_22]);
    assert_eq!(models.heads.window(0), 16);
    assert_eq!(models.heads.window(1), 22);
    assert_eq!(models.heads.look_back(), 22);
    assert_eq!(models.heads.heard_frames(), 39_520);
    let embeddings = embeddings_from(&mut models.front, 0, &pcm);
    let (result, messages) = score_all(&mut models, &pcm);
    result.unwrap();
    assert_eq!(messages.len(), 2 * alone_messages.len());

    let history: Vec<Embedding> = seed()
        .iter()
        .copied()
        .chain(embeddings.iter().map(|m| m.body))
        .collect();
    let mut checked = 0;
    for (k, (pair, alone)) in messages.chunks(2).zip(&alone_messages).enumerate() {
        assert_eq!(
            (pair[0].span, bits(&pair[0])),
            (alone.span, bits(alone)),
            "hey_jarvis beside a head of 22 at chunk {k}"
        );
        let ChunkScore::Score(score) = pair[1].body.score else {
            continue;
        };
        let oldest = history[SEED_EMBEDDINGS + k + 1 - 22];
        let expected: f32 = oldest.0.iter().sum();
        assert!(
            (score - expected).abs() <= 1e-4 * expected.abs().max(1.0),
            "chunk {k}: {score} where the oldest of 22 sums to {expected}"
        );
        checked += 1;
    }
    assert!(checked > 22, "scores past the seed's share: {checked}");
}

/// A fire of the head of 22 hears 39 520 frames back from its chunk's end,
/// clipped at the anchor; `hey_jarvis` beside it hears its own 31 840.
#[test]
fn a_fire_of_the_head_of_22_hears_its_own_reach() {
    const ANCHOR: u64 = 200_000;
    let mut models = models_of(&[hey_jarvis(), A_HEAD_OF_22]);
    let mut stream = OwwStream::new(&models.heads);
    let embeddings = embeddings_from(&mut models.front, ANCHOR, &[0_i16; CHUNK]);
    score_into(&mut stream, &mut models.heads, &embeddings).unwrap();
    let chunk = |n: u64| span(ANCHOR + (n - 1) * CHUNK_FRAMES, ANCHOR + n * CHUNK_FRAMES);

    let early = stream.arm(1, chunk(20), 0.9, 0.5).expect("fires");
    assert_eq!(early.heard, span(ANCHOR, chunk(20).end()));
    let late = stream
        .arm(1, chunk(80), 0.9, 0.5)
        .expect("past the refractory");
    assert_eq!(late.heard.len(), 39_520);
    assert_eq!(late.heard.end(), chunk(80).end());
    let beside = stream.arm(0, chunk(80), 0.9, 0.5).expect("fires");
    assert_eq!(beside.heard.len(), 31_840);
}

/// The heads' timing, held: streams anchored the front's context plus the
/// heads' before a chunk, on the same chunk grid, score that chunk and every
/// later one bit for bit as streams anchored much earlier do, for heads of
/// sixteen, for a head of 22 beside one of sixteen, and for a head of 48,
/// held past the warm-up, beside one of sixteen. Its earlier scores differ,
/// so the comparison is not of two streams that agree everywhere.
#[test]
fn streams_anchored_the_context_before_a_chunk_score_it_as_earlier_ones() {
    for (heads, context, held) in [
        (vec![hey_jarvis()], 19_200, 39),
        (vec![hey_jarvis(), A_HEAD_OF_22], 26_880, 39),
        (vec![hey_jarvis(), A_HEAD_OF_48], 47 * CHUNK_FRAMES, 60),
    ] {
        let mut models = models_of(&heads);
        let timing = models.heads.timing();
        assert_eq!((timing.lag, timing.context), (0, context));
        let mut pcm = quiet_noise_pcm();
        pcm.extend(wake_phrase_pcm());
        let channels = [pcm.as_slice()];
        let first = 100 * CHUNK_FRAMES;
        let source = Planar::new(KEY, first, &channels).unwrap();
        let whole_chunks = pcm.len() as u64 / CHUNK_FRAMES;

        // The chunk whose scores are held, the `held + 1`th of the audio.
        assert!(
            whole_chunks > held + 1,
            "the audio reaches past the held chunk"
        );
        let held_chunk_start = first + held * CHUNK_FRAMES;
        let late_start = held_chunk_start - EMBEDDING_TIMING.context - timing.context;
        assert!(late_start >= first, "the later stream starts in the audio");
        assert_eq!((late_start - first) % CHUNK_FRAMES, 0, "on the same grid");

        let scores = |start: u64, models: &mut Models| -> Vec<(u64, usize, u32)> {
            let all = span(start, source.held().end());
            let embeddings = embeddings_of(&mut models.front, &source, all);
            let mut stream = OwwStream::new(&models.heads);
            score_into(&mut stream, &mut models.heads, &embeddings)
                .unwrap()
                .iter()
                .filter_map(|m| bits(m).map(|b| (m.span.start(), m.body.head, b)))
                .collect()
        };
        let early = scores(first, &mut models);
        let late = scores(late_start, &mut models);

        let from = |list: &[(u64, usize, u32)], at: u64| -> Vec<(u64, usize, u32)> {
            list.iter().copied().filter(|(s, ..)| *s >= at).collect()
        };
        let compared = from(&late, held_chunk_start);
        assert_eq!(
            compared.len() as u64,
            heads.len() as u64 * (whole_chunks - held),
            "every chunk from the held one on is scored"
        );
        assert_eq!(compared, from(&early, held_chunk_start));

        let (late_first_start, head, late_first) = late[0];
        let early_same = early
            .iter()
            .find(|(s, h, _)| *s == late_first_start && *h == head)
            .expect("the earlier stream scores that chunk too");
        assert_ne!(
            late_first, early_same.2,
            "the later stream's first score still reads its start"
        );
    }
}

/// A head of one embedding loads alone and its context is the warm-up's,
/// five chunks: two heads' streams handed one front's embeddings, the second
/// anchored that many frames before a chunk, say the same for that chunk and
/// every later one, bit for bit, and one anchored a chunk later says
/// `Warmup` for it where the first says `Score`.
#[test]
fn a_head_of_one_is_held_by_the_warm_up() {
    let mut models = models_of(&[A_HEAD_OF_1]);
    assert_eq!(models.heads.look_back(), 1);
    assert_eq!(models.heads.timing().context, 6_400);
    let embeddings = embeddings_from(&mut models.front, 0, &seeded_noise(50, 20 * CHUNK));
    let said = |from: usize, models: &mut Models| -> Vec<(Span, Option<u32>)> {
        let mut stream = OwwStream::new(&models.heads);
        score_into(&mut stream, &mut models.heads, &embeddings[from..])
            .unwrap()
            .iter()
            .map(|m| (m.span, bits(m)))
            .collect()
    };
    let held = 12;
    let early = said(0, &mut models);
    let late = said(held - 5, &mut models);
    assert_eq!(&late[5..], &early[held..]);
    let later = said(held - 4, &mut models);
    assert_eq!(later[4].0, early[held].0);
    assert_eq!(later[4].1, None, "still in its warm-up");
    assert!(early[held].1.is_some());
}

/// A head of 41 embeddings, the whole seed, loads, and every score is the sum
/// of the embedding 41 back: the seed from its first embedding on, then the
/// stream's own once the seed has shifted out.
#[test]
fn a_head_of_41_reads_the_whole_seed_and_then_its_own() {
    let mut models = models_of(&[A_HEAD_OF_41]);
    assert_eq!(models.heads.window(0), SEED_EMBEDDINGS);
    let pcm = seeded_noise(51, 48 * CHUNK);
    let embeddings = embeddings_from(&mut models.front, 0, &pcm);
    let (result, messages) = score_all(&mut models, &pcm);
    result.unwrap();
    assert_eq!(messages.len(), 48);

    let history: Vec<Embedding> = seed()
        .iter()
        .copied()
        .chain(embeddings.iter().map(|m| m.body))
        .collect();
    let mut checked = Vec::new();
    for (k, message) in messages.iter().enumerate() {
        let ChunkScore::Score(score) = message.body.score else {
            assert!(k < WARMUP_CHUNKS as usize, "chunk {k} scored");
            continue;
        };
        let oldest = k + 1;
        let expected: f32 = history[oldest].0.iter().sum();
        assert!(
            (score - expected).abs() <= 1e-4 * expected.abs().max(1.0),
            "chunk {k}: {score} where history[{oldest}] sums to {expected}"
        );
        checked.push(oldest);
    }
    assert_eq!(checked.first(), Some(&(WARMUP_CHUNKS as usize + 1)));
    assert!(*checked.last().unwrap() > SEED_EMBEDDINGS, "past the seed");
}

/// `score` within 1e-4 of the sum of `oldest`'s values, at chunk `k`.
fn assert_sums_to(score: f32, oldest: &Embedding, k: usize) {
    let expected: f32 = oldest.0.iter().sum();
    assert!(
        (score - expected).abs() <= 1e-4 * expected.abs().max(1.0),
        "chunk {k}: {score} where the oldest of the window sums to {expected}"
    );
}

/// The seed followed by `embeddings`' bodies: the history a stream's ring is
/// cut from.
fn history_of(embeddings: &[Message<Embedding>]) -> Vec<Embedding> {
    seed()
        .iter()
        .copied()
        .chain(embeddings.iter().map(|m| m.body))
        .collect()
}

/// A head of 42 embeddings, one longer than the seed, loads and is first
/// scored with every other head, at chunk 6; every score of it is the sum of
/// the oldest of a full window of seed and live embeddings, `history[k - 1]`
/// at chunk `k`, and later of live ones alone.
#[test]
fn a_head_of_42_loads_and_reads_a_full_window() {
    let mut models = models_of(&[A_HEAD_OF_42]);
    assert_eq!(models.heads.window(0), 42);
    assert_eq!(models.heads.look_back(), 42);
    assert_eq!(readiness_frames(42), 7_680);
    let pcm = seeded_noise(52, 50 * CHUNK);
    let embeddings = embeddings_from(&mut models.front, 0, &pcm);
    let (result, messages) = score_all(&mut models, &pcm);
    result.unwrap();
    assert_eq!(messages.len(), 50);

    let history = history_of(&embeddings);
    let mut checked = Vec::new();
    for (i, message) in messages.iter().enumerate() {
        let k = i + 1;
        let ChunkScore::Score(score) = message.body.score else {
            assert!(k <= WARMUP_CHUNKS as usize, "chunk {k} scored");
            continue;
        };
        assert_sums_to(score, &history[k - 1], k);
        checked.push(k - 1);
    }
    assert_eq!(checked.first(), Some(&(WARMUP_CHUNKS as usize)));
    assert!(*checked.last().unwrap() > SEED_EMBEDDINGS, "past the seed");
}

/// A head of 48 beside `hey_jarvis`: the head of 48 says `Warmup` on chunks
/// 1 to 6 and scores from chunk 7, whose window is the whole seed and seven
/// live embeddings, every score the sum of `history[k - 7]` at chunk `k`;
/// `hey_jarvis` says bit for bit what it says alone, a score on chunk 6
/// included.
#[test]
fn a_head_of_48_is_held_until_its_window_is_full_and_a_head_of_16_beside_it_scores_as_alone() {
    let pcm = seeded_noise(53, 60 * CHUNK);
    let (alone, alone_messages) = score_all(&mut test_models(), &pcm);
    alone.unwrap();

    let mut models = models_of(&[hey_jarvis(), A_HEAD_OF_48]);
    assert_eq!(models.heads.window(1), 48);
    assert_eq!(models.heads.look_back(), 48);
    assert_eq!(models.heads.heard_frames(), 72_800);
    assert_eq!(readiness_frames(48), 8_960);
    let embeddings = embeddings_from(&mut models.front, 0, &pcm);
    let (result, messages) = score_all(&mut models, &pcm);
    result.unwrap();
    assert_eq!(messages.len(), 2 * alone_messages.len());
    assert_eq!(alone_messages.len(), 60);

    let history = history_of(&embeddings);
    for (i, (pair, alone)) in messages.chunks(2).zip(&alone_messages).enumerate() {
        let k = i + 1;
        assert_eq!(
            (pair[0].span, bits(&pair[0])),
            (alone.span, bits(alone)),
            "hey_jarvis beside a head of 48 at chunk {k}"
        );
        assert_eq!(pair[1].span, alone.span);
        match pair[1].body.score {
            ChunkScore::Warmup => assert!(k <= 6, "chunk {k} held"),
            ChunkScore::Score(score) => {
                assert!(k >= 7, "chunk {k} scored");
                assert_sums_to(score, &history[k - 7], k);
            }
        }
    }
    assert!(
        bits(&messages[2 * 5]).is_some(),
        "hey_jarvis scores chunk 6"
    );
    assert_eq!(bits(&messages[2 * 5 + 1]), None, "the head of 48 holds it");
}

/// After a reset the head of 48 is held again: six `Warmup` chunks, then the
/// scores a fresh stream gives the same audio.
#[test]
fn after_a_reset_the_head_of_48_is_held_again() {
    let mut models = models_of(&[A_HEAD_OF_48]);
    let a = seeded_noise(54, 12 * CHUNK);
    let b = seeded_noise(55, 12 * CHUNK);

    let mut reused = Fed::new(&models, 0);
    let before = reused.push(&mut models, &a).unwrap();
    assert!(!before.scored.is_empty(), "scored before the reset");
    reused.reset(0);
    let after_reset = reused.push(&mut models, &b).unwrap();

    let mut fresh = Fed::new(&models, 0);
    let fresh_report = fresh.push(&mut models, &b).unwrap();
    assert_eq!(
        after_reset.unscored,
        Some(UnscoredRun {
            chunks: 6,
            first_chunk_end: CHUNK_FRAMES,
            last_chunk_end: 6 * CHUNK_FRAMES,
        })
    );
    assert_eq!(after_reset, fresh_report);
}

/// A stream over a head of 48 saved during its hold, after chunk 3 with a
/// ring of 44, restored into a fresh stream: both say the same messages
/// through the end of the hold and past it, and save the same bytes.
#[test]
fn a_stream_saved_during_the_hold_continues_exactly() {
    let mut models = models_of(&[A_HEAD_OF_48]);
    let embeddings = embeddings_from(&mut models.front, 0, &seeded_noise(56, 12 * CHUNK));
    let mut original = OwwStream::new(&models.heads);
    score_into(&mut original, &mut models.heads, &embeddings[..3]).unwrap();
    assert_eq!(original.ring().len(), 44);
    let bytes = saved_bytes(&original);

    let mut restored = OwwStream::new(&models.heads);
    let mut take = saved::Take::new(&bytes);
    restored.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(saved_bytes(&restored), bytes, "a second save");

    let said = |stream: &mut OwwStream, models: &mut Models| -> Vec<(Span, Option<u32>)> {
        score_into(stream, &mut models.heads, &embeddings[3..])
            .unwrap()
            .iter()
            .map(|m| (m.span, bits(m)))
            .collect()
    };
    let a = said(&mut original, &mut models);
    let b = said(&mut restored, &mut models);
    assert_eq!(a, b);
    assert_eq!(
        a.iter().filter(|(_, s)| s.is_none()).count(),
        3,
        "chunks 4 to 6"
    );
    assert_eq!(
        a.iter().filter(|(_, s)| s.is_some()).count(),
        6,
        "chunks 7 to 12"
    );
    assert_eq!(saved_bytes(&original), saved_bytes(&restored));
}

/// The frames to a head's first score: the end of chunk 6 for any window up
/// to 47, of chunk `window - 41` past it.
#[test]
fn readiness_frames_is_the_end_of_a_heads_first_scored_chunk() {
    for window in [1, 16, 41, 47] {
        assert_eq!(readiness_frames(window), 7_680, "window {window}");
    }
    assert_eq!(readiness_frames(48), 8_960);
    assert_eq!(readiness_frames(60), 24_320);
}

/// A head of an open window and the embedding graph as a head are refused at
/// load as `HeadShape`, as the only head and as the second of two, naming the
/// index and what the head declares.
#[test]
fn heads_of_another_shape_are_refused_at_load() {
    let embedding = graph_bytes().embedding.as_slice();
    for (bad, says) in [
        (A_HEAD_OF_AN_OPEN_WINDOW, "left open"),
        (embedding, "4 dimensions where three are read"),
    ] {
        for (heads, index) in [(vec![bad], 0), (vec![hey_jarvis(), bad], 1)] {
            let refused = refusal_of(&heads);
            let said = refused.to_string();
            match refused {
                OwwError::HeadShape { head, detail } => {
                    assert_eq!(head, index);
                    assert!(detail.contains(says), "{detail}");
                }
                other => panic!("head {index}: {other:?}"),
            }
            assert!(
                said.contains("a [1, W, 96] window of one or more embeddings in"),
                "{said}"
            );
        }
    }
}

/// The highest score each head of `models` gives `pcm` behind 2 s of
/// silence, in head order.
fn highest_per_head(models: &mut Models, pcm: &[i16]) -> Vec<f32> {
    let mut padded = vec![0_i16; 32_000];
    padded.extend_from_slice(pcm);
    padded.extend(vec![0_i16; 16_000]);
    let (result, messages) = score_all(models, &padded);
    result.unwrap();
    let mut highest = vec![0.0_f32; models.heads.heads()];
    for m in messages {
        if let ChunkScore::Score(s) = m.body.score {
            highest[m.body.head] = highest[m.body.head].max(s);
        }
    }
    highest
}

/// Each pinned head fires on its own clip and stays below 0.5 on the other
/// two heads' clips and on the quiet-noise fixture.
#[test]
fn each_pinned_head_fires_on_its_own_clip_and_on_no_other() {
    let mut models = models_of(&[alexa(), hey_jarvis(), hey_mycroft()]);
    let clips = [
        ("alexa", alexa_pcm()),
        ("hey_jarvis", wake_phrase_pcm()),
        ("hey_mycroft", hey_mycroft_pcm()),
    ];
    for (own, (name, clip)) in clips.iter().enumerate() {
        let highest = highest_per_head(&mut models, clip);
        for (head, score) in highest.iter().enumerate() {
            if head == own {
                assert!(*score > 0.5, "{name}'s head on its own clip: {score}");
            } else {
                assert!(*score < 0.5, "head {head} on {name}'s clip: {score}");
            }
        }
    }
    let highest = highest_per_head(&mut models, &quiet_noise_pcm());
    for (head, score) in highest.iter().enumerate() {
        assert!(*score < 0.5, "head {head} on quiet noise: {score}");
    }
}

/// The refractory is per head: a fire of one head does not suppress another,
/// and does suppress itself.
#[test]
fn the_refractory_is_per_head() {
    let models = models_of(&[hey_jarvis(), hey_jarvis()]);
    let mut stream = OwwStream::new(&models.heads);
    let chunk = |n: u64| span((n - 1) * CHUNK_FRAMES, n * CHUNK_FRAMES);
    assert!(stream.arm(0, chunk(7), 0.9, 0.5).is_some());
    assert!(
        stream.arm(1, chunk(7), 0.9, 0.5).is_some(),
        "head 0's fire does not hold head 1 off"
    );
    assert_eq!(
        stream.arm(0, chunk(8), 0.9, 0.5),
        None,
        "head 0 holds itself off"
    );
    assert_eq!(stream.arm(1, chunk(8), 0.9, 0.5), None);
    let past = 7 + REFRACTORY_SAMPLES / CHUNK_FRAMES;
    assert!(stream.arm(1, chunk(past), 0.9, 0.5).is_some());
}

/// `arm` on a head the stream was not made for panics, as an index does.
#[test]
#[should_panic]
fn arm_on_a_head_the_stream_was_not_made_for_panics() {
    OwwStream::new(&test_models().heads).arm(1, span(0, CHUNK_FRAMES), 0.9, 0.5);
}

/// A head answering no number as the second of two heads: the heads load,
/// the warm-up chunks say both heads' messages, and the first chunk scored
/// fails naming head 1, says nothing for either head and stops the stream.
#[test]
fn a_second_head_that_fails_says_nothing_for_either_and_stops_the_stream() {
    let mut models = models_of(&[hey_jarvis(), A_HEAD_ANSWERING_NO_NUMBER]);
    let audio = seeded_noise(41, 8 * CHUNK);
    let (result, messages) = score_all(&mut models, &audio);
    match result {
        Err(OwwError::NonFiniteScore { head: 1 }) => {}
        other => panic!("the second head fails at the first score: {other:?}"),
    }
    assert_eq!(
        messages.iter().map(|m| m.body).collect::<Vec<_>>(),
        (0..WARMUP_CHUNKS)
            .flat_map(|_| {
                (0..2).map(|head| HeadScore {
                    head,
                    score: ChunkScore::Warmup,
                })
            })
            .collect::<Vec<_>>(),
        "the warm-ups of both heads and nothing for the failing chunk"
    );
}

/// A head that takes the window and answers with more than one value is
/// refused at load, naming its index and the count it answered, and is never
/// read at its first value.
#[test]
fn a_head_answering_more_than_one_value_is_refused_at_load() {
    match refusal_of(&[hey_jarvis(), IDENTITY_OVER_A_WINDOW]) {
        OwwError::HeadShape { head: 1, detail } => {
            assert!(detail.contains("1536 values"), "{detail}");
        }
        other => panic!("a head of 1 536 values: {other:?}"),
    }
}

/// The check of the heads comes after every head is loaded: bytes that are
/// no graph are still `Load` naming their head, before any head is checked,
/// and no head is still `NoHeads`.
#[test]
fn the_head_check_keeps_the_order_of_load_errors() {
    let embedding = graph_bytes().embedding.as_slice();
    match refusal_of(&[embedding, &b"not a graph"[..]]) {
        OwwError::Load { head: 1, .. } => {}
        other => panic!("a head of no graph behind a head of another shape: {other:?}"),
    }
    match refusal_of(&[A_HEAD_OF_AN_OPEN_WINDOW, &b"not a graph"[..]]) {
        OwwError::Load { head: 1, .. } => {}
        other => panic!("a head of no graph behind a head of an open window: {other:?}"),
    }
    assert!(matches!(refusal_of(&[]), OwwError::NoHeads));
}

/// A head answering one value that is never a number is a head's shape: it
/// loads, and every score of it fails as `NonFiniteScore`.
#[test]
fn a_head_answering_no_number_loads_and_fails_at_its_first_score() {
    let mut models = models_failing_at_the_first_score();
    let audio = seeded_noise(42, 7 * CHUNK);
    let (result, messages) = score_all(&mut models, &audio);
    assert!(matches!(result, Err(OwwError::NonFiniteScore { head: 0 })));
    assert_eq!(messages.len(), WARMUP_CHUNKS as usize);
}

/// The bytes of `stream`'s save.
fn saved_bytes(stream: &OwwStream) -> Vec<u8> {
    let mut out = Vec::new();
    stream.save(&mut saved::Put::new(&mut out));
    out
}

/// `report`'s scored chunks armed in order at `threshold`: the detections.
fn armed(fed: &mut Fed, report: &Report, threshold: f32) -> Vec<WakeDetected> {
    report
        .scored
        .iter()
        .filter_map(|chunk| fed.arm(chunk, threshold))
        .collect()
}

/// Streams saved past their warm-up, with part of a chunk pending and a
/// refractory set by a fire, restored into streams made fresh, continue to
/// the original's scores to the bit and fire where it does, and save again
/// to the first save's bytes.
#[test]
fn a_restored_stream_continues_exactly_as_the_saved_one() {
    let mut models = test_models();
    let threshold = 0.5;
    let mut pcm = wake_phrase_pcm();
    pcm.extend(seeded_noise(43, 6 * CHUNK));
    pcm.extend(wake_phrase_pcm());
    let cut = pcm.len() / 2 + 300;
    let (first, rest) = pcm.split_at(cut);

    let mut original = Fed::new(&models, 2_000);
    let before = original.push(&mut models, first).unwrap();
    assert!(
        !armed(&mut original, &before, threshold).is_empty(),
        "the first phrase fires, setting the refractory"
    );
    assert!(original.chunks_processed() > WARMUP_CHUNKS);
    assert_ne!(cut % CHUNK, 0, "a partial chunk is pending");
    let bytes = saved_bytes(&original.stream);
    let mut front_bytes = Vec::new();
    original.front.save(&mut saved::Put::new(&mut front_bytes));

    let mut restored = Fed::new(&models, original.next);
    let mut take = saved::Take::new(&front_bytes);
    restored.front.restore(&mut take).unwrap();
    take.finish().unwrap();
    let mut take = saved::Take::new(&bytes);
    restored.stream.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(saved_bytes(&restored.stream), bytes, "a second save");

    let a = original.push(&mut models, rest).unwrap();
    let b = restored.push(&mut models, rest).unwrap();
    assert!(!a.scored.is_empty());
    let bits = |r: &Report| -> Vec<(u64, u32)> {
        r.scored
            .iter()
            .map(|c| (c.end_sample, c.score.to_bits()))
            .collect()
    };
    assert_eq!(bits(&a), bits(&b));
    let fired = armed(&mut original, &a, threshold);
    assert_eq!(fired, armed(&mut restored, &b, threshold));
    assert!(!fired.is_empty(), "the second phrase fires in both");
    assert_eq!(
        original.flush(&mut models).unwrap(),
        restored.flush(&mut models).unwrap()
    );
}

/// Bytes of another head count, of other windows, a wrong mark, truncated
/// bytes, a ring of another length and a ring full beside no chunk are each
/// refused, consume nothing, and leave a stream that scores as if not asked;
/// and for a head of 48, a ring shorter than 42, a full ring beside three
/// chunks, and a ring of 44 beside `u64::MAX` chunks, refused and not a
/// panic.
#[test]
fn a_refused_restore_changes_nothing() {
    let mut models = test_models();
    let audio = seeded_noise(44, 9 * CHUNK + 500);
    let (first, rest) = audio.split_at(7 * CHUNK + 200);
    let mut reference = Fed::new(&models, 0);
    reference.push(&mut models, first).unwrap();
    let expected = reference.clone().push(&mut models, rest).unwrap();

    let saved_under = |heads: &[&[u8]]| {
        let mut models = models_of(heads);
        let embeddings = embeddings_from(&mut models.front, 0, first);
        let mut stream = OwwStream::new(&models.heads);
        score_into(&mut stream, &mut models.heads, &embeddings).unwrap();
        saved_bytes(&stream)
    };
    let two_heads = saved_under(&[hey_jarvis(), alexa()]);
    let of_22 = saved_under(&[A_HEAD_OF_22]);
    let one_head = saved_bytes(&reference.stream);
    let mut wrong_mark = one_head.clone();
    wrong_mark[0] ^= 1;
    let short = one_head[..one_head.len() - 1].to_vec();
    let ring_of = |window: usize, len: usize, chunks: u64| {
        let mut out = Vec::new();
        let mut put = saved::Put::new(&mut out);
        put.mark(OWW_MARK);
        put.usize(1);
        put.usize(window);
        put.usize(len);
        for _ in 0..len {
            put.f32s(&[0.0; EMBEDDING_DIM]);
        }
        put.u64(0);
        Cursor::new().save(&mut put);
        put.u64(chunks);
        put.u64(0);
        put.bool(false);
        out
    };
    let ring_of_15 = ring_of(16, 15, 1);
    let full_beside_none = ring_of(16, 16, 0);

    let cases: [(&[u8], saved::Refused); 6] = [
        (&two_heads, saved::Refused::Value { what: "head count" }),
        (&of_22, saved::Refused::Value { what: "window" }),
        (
            &wrong_mark,
            saved::Refused::Mark {
                expected: OWW_MARK,
                found: OWW_MARK ^ 1,
            },
        ),
        (&short, saved::Refused::Short { wanted: 1, left: 0 }),
        (
            &ring_of_15,
            saved::Refused::Value {
                what: "ring length",
            },
        ),
        (
            &full_beside_none,
            saved::Refused::Value {
                what: "chunks processed",
            },
        ),
    ];
    let mut fed = reference.clone();
    let before = saved_bytes(&fed.stream);
    for (bytes, refused) in cases {
        let mut take = saved::Take::new(bytes);
        assert_eq!(fed.stream.restore(&mut take), Err(refused));
        assert_eq!(take.left(), bytes.len(), "nothing consumed");
        assert_eq!(saved_bytes(&fed.stream), before);
    }
    assert_eq!(fed.push(&mut models, rest).unwrap(), expected);

    // A head of 48, whose ring grows from 42 to 48 over its first chunks.
    let mut models = models_of(&[A_HEAD_OF_48]);
    let (first, rest) = audio.split_at(3 * CHUNK + 200);
    let mut reference = Fed::new(&models, 0);
    reference.push(&mut models, first).unwrap();
    assert_eq!(reference.stream.ring().len(), 44);
    let expected = reference.clone().push(&mut models, rest).unwrap();
    let ring_of_41 = ring_of(48, 41, 1);
    let full_beside_three = ring_of(48, 48, 3);
    let beside_the_most_chunks = ring_of(48, 44, u64::MAX);
    let cases: [(&[u8], saved::Refused); 3] = [
        (
            &ring_of_41,
            saved::Refused::Value {
                what: "ring length",
            },
        ),
        (
            &full_beside_three,
            saved::Refused::Value {
                what: "chunks processed",
            },
        ),
        (
            &beside_the_most_chunks,
            saved::Refused::Value {
                what: "chunks processed",
            },
        ),
    ];
    let mut fed = reference.clone();
    let before = saved_bytes(&fed.stream);
    for (bytes, refused) in cases {
        let mut take = saved::Take::new(bytes);
        assert_eq!(fed.stream.restore(&mut take), Err(refused));
        assert_eq!(take.left(), bytes.len(), "nothing consumed");
        assert_eq!(saved_bytes(&fed.stream), before);
    }
    assert_eq!(fed.push(&mut models, rest).unwrap(), expected);
}
