use std::sync::OnceLock;

use brenn_stage::{Pieces, Planar};
use oww_test_graphs::{A_HEAD_ANSWERING_NO_NUMBER, IDENTITY_OVER_A_WINDOW};

use super::*;

/// The stream key the tests' sources carry.
const KEY: StreamKey = StreamKey(7);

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
            assert_eq!(message.span.len(), CHUNK as u64, "a message is one chunk");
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

/// Score `span` of `source` into a vector of messages.
fn score_into(
    stream: &mut OwwStream,
    models: &mut OwwModels,
    source: &(impl FrameSource<i16> + ?Sized),
    span: Span,
) -> Result<Vec<Message<HeadScore>>, OwwError> {
    let mut messages = Vec::new();
    let mut sink = |m: Message<HeadScore>| messages.push(m);
    stream.score(models, source, span, &mut sink)?;
    Ok(messages)
}

/// The span `[start, end)`.
fn span(start: u64, end: u64) -> Span {
    Span::new(start, end).expect("an ordered span")
}

/// A one-head stream and the frame its next span starts at: each `push` scores the
/// whole of a one-channel [`Planar`] over `pcm` from that frame, and folds
/// its messages into a [`Report`].
#[derive(Clone)]
struct Fed {
    stream: OwwStream,
    next: u64,
}

impl Fed {
    /// A fresh stream whose first span will start at `start`.
    fn new(start: u64) -> Fed {
        Fed {
            stream: OwwStream::new(1),
            next: start,
        }
    }

    fn push(&mut self, models: &mut OwwModels, pcm: &[i16]) -> Result<Report, OwwError> {
        let channels = [pcm];
        let source = Planar::new(KEY, self.next, &channels).expect("a one-channel source");
        let held = source.held();
        let messages = score_into(&mut self.stream, models, &source, held)?;
        self.next = held.end();
        Ok(Report::fold(&messages))
    }

    fn flush(&mut self, models: &mut OwwModels) -> Result<Report, OwwError> {
        let mut messages = Vec::new();
        let mut sink = |m: Message<HeadScore>| messages.push(m);
        self.stream.flush(models, KEY, &mut sink)?;
        Ok(Report::fold(&messages))
    }

    /// A reset, the next span starting at `start`.
    fn reset(&mut self, start: u64) {
        self.stream.reset();
        self.next = start;
    }

    fn arm(&mut self, chunk: &ScoredChunk, threshold: f32) -> Option<WakeDetected> {
        let chunk_span = span(chunk.end_sample - CHUNK as u64, chunk.end_sample);
        self.stream.arm(0, chunk_span, chunk.score, threshold)
    }

    fn chunks_processed(&self) -> u64 {
        self.stream.chunks_processed()
    }

    fn embedding_window(&self) -> Vec<[f32; EMB_DIM]> {
        self.stream.embedding_window()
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

/// The front's two graphs and `heads`.
fn graphs_with<'a>(heads: &'a [&'a [u8]]) -> OwwGraphs<'a> {
    let graphs = graph_bytes();
    OwwGraphs {
        melspectrogram: &graphs.melspectrogram,
        embedding: &graphs.embedding,
        wake_heads: heads,
    }
}

/// The front's two graphs and `hey_jarvis` as the one head.
fn graphs() -> OwwGraphs<'static> {
    static ONE_HEAD: OnceLock<[&'static [u8]; 1]> = OnceLock::new();
    graphs_with(ONE_HEAD.get_or_init(|| [hey_jarvis()]))
}

fn test_models() -> OwwModels {
    OwwModels::from_bytes(&graphs()).expect("load the pinned openWakeWord graphs")
}

/// Models of the front and `heads`.
fn models_of(heads: &[&[u8]]) -> OwwModels {
    OwwModels::from_bytes(&graphs_with(heads)).expect("load the openWakeWord graphs")
}

/// The 16 kHz mono S16 "Hey Jarvis" synthetic test phrase as PCM. The spec
/// asserts fail loudly on a mis-encoded fixture rather than scoring garbage.
///
/// Decoded once per process: the fixture feeds most of the wake tests, and
/// re-reading it per call is a file read inside every one of them.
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
/// generator as the wake stream's cold seed with its own seed and
/// amplitude. The recurrence, the seed and the mapping are part of the
/// capture script's contract: change any of them and the scores pinned against
/// this clip change with them.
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

/// Re-derive the maximum wake score from a single whole-clip mel pass,
/// sliding the same windows over the contiguous frames.
///
/// **Not an oracle.** It reimplements this crate's own choices (the cold
/// fill, the 5-then-8 cadence, the seed history, the warm-up), so it can
/// only catch a streaming/batch *self*-consistency break — a chunking bug in
/// `push`/`flush` — never a wrong choice made in both places. The external
/// ground truth is `python_per_step_scores_regression`, which pins values
/// produced by openWakeWord 0.6.0 rather than by this crate.
fn whole_segment_max(models: &mut OwwModels, pcm: &[i16]) -> Option<f32> {
    let mut mel_window: VecDeque<[f32; MEL_BINS]> =
        VecDeque::from(vec![[MEL_COLD_FILL; MEL_BINS]; EMB_WINDOW]);
    let mut emb_window: VecDeque<[f32; EMB_DIM]> = models.cold_history.iter().copied().collect();
    let mut samples: Vec<f32> = pcm.iter().map(|&s| f32::from(s)).collect();
    let target = samples.len().max(1).div_ceil(CHUNK) * CHUNK;
    samples.resize(target, 0.0);

    let frames = models.run_mel(&samples).unwrap();
    // The first chunk contributes `mel_frame_count(CHUNK)` frames; every
    // chunk after contributes `EMB_STEP`. An embedding fires on each.
    let first = mel_frame_count(CHUNK);
    let mut frame_count = 0usize;
    let mut embeddings = 0u64;
    let mut best: Option<f32> = None;
    for frame in frames {
        mel_window.pop_front();
        mel_window.push_back(frame);
        frame_count += 1;
        if frame_count == first
            || (frame_count > first && (frame_count - first).is_multiple_of(EMB_STEP))
        {
            let emb = models.run_embedding(&mel_window).unwrap();
            emb_window.pop_front();
            emb_window.push_back(emb);
            embeddings += 1;
            if embeddings > WARMUP_CHUNKS {
                let score = models.run_wake(0, &emb_window).unwrap();
                best = Some(best.map_or(score, |b| b.max(score)));
            }
        }
    }
    best
}

/// Feed a whole clip through a fresh stream (push + flush)
/// and return the maximum score — the batch verdict, derived from streaming.
fn stream_max(models: &mut OwwModels, pcm: &[i16]) -> Option<f32> {
    let mut stream = Fed::new(0);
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

/// Pins the mel model's valid-framing geometry (`MEL_STFT_WINDOW`, hop): the
/// analytic [`mel_frame_count`] must equal the model's output for a spread of
/// lengths. Any model swap that changes the framing breaks here, before it can
/// corrupt the streaming frame accounting.
#[test]
fn mel_frame_count_matches_model() {
    let mut models = test_models();
    for n in [MEL_STFT_WINDOW, CHUNK, 2 * CHUNK, 3 * CHUNK, 25 * CHUNK] {
        let actual = models.run_mel(&vec![0.0; n]).unwrap().len();
        assert_eq!(
            actual,
            mel_frame_count(n),
            "mel({n}) produced {actual} frames, formula said {}",
            mel_frame_count(n)
        );
    }
}

/// The mel-contiguity pin: the first chunk over an empty lookback yields 5
/// frames, and every steady-state chunk adds exactly `EMB_STEP` (8) — the
/// cadence that makes one embedding fire per chunk.
#[test]
fn steady_state_adds_eight_frames_per_chunk() {
    assert_eq!(mel_frame_count(CHUNK), 5, "first chunk (no lookback)");
    assert_eq!(
        mel_frame_count(MEL_LOOKBACK_SAMPLES + CHUNK) - mel_frame_count(MEL_LOOKBACK_SAMPLES),
        EMB_STEP,
        "steady-state chunk over a full lookback"
    );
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
        // The bound is the cost of `MEL_LOOKBACK_SAMPLES` (480) being
        // shorter than `MEL_STFT_WINDOW` (640): the first frames of each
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
        // Not bit-equality: `MEL_LOOKBACK_SAMPLES` (480) is shorter than
        // `MEL_STFT_WINDOW` (640), so a streamed frame sees less left
        // context than the same frame of one contiguous pass. On this clip
        // that costs 5e-7; the bound is loose enough not to pin a float
        // detail and tight enough to catch a chunking regression.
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
    let mut stream = Fed::new(0);
    let pcm = seeded_noise(2, 32_000);
    let report = stream.push(&mut models, &pcm).unwrap();
    assert_eq!(
        report.unscored,
        Some(UnscoredRun {
            chunks: WARMUP_CHUNKS as u32,
            first_chunk_end: CHUNK as u64,
            last_chunk_end: WARMUP_CHUNKS * CHUNK as u64,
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
            WAKE_READINESS_SAMPLES + i as u64 * CHUNK as u64,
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
    let mut stream = Fed::new(0);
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
            first_chunk_end: CHUNK as u64,
            last_chunk_end: WARMUP_CHUNKS * CHUNK as u64,
        }),
        "and the stream reports the run it consumed, both ends of it"
    );
    let report = stream.push(&mut models, &seeded_noise(9, CHUNK)).unwrap();
    assert_eq!(report.scored.len(), 1, "the next chunk scores");
    assert_eq!(
        report.scored[0].end_sample, WAKE_READINESS_SAMPLES,
        "the first score ends at the readiness cursor"
    );
    assert_eq!(
        report.unscored, None,
        "a warmed push consumes nothing blind"
    );
}

/// The seed clip is exactly the bytes both this crate and the Python capture
/// script hash before they use it: a drift in either copy of the generator
/// fails here rather than quietly re-blessing different scores.
#[test]
fn cold_seed_matches_pinned_digest() {
    let seed = cold_seed_noise();
    assert_eq!(seed.len(), COLD_SEED_SAMPLES, "seed clip length");
    assert!(
        seed.iter()
            .all(|&s| (-COLD_SEED_AMPLITUDE..COLD_SEED_AMPLITUDE).contains(&s)),
        "every sample is within the upstream amplitude bound"
    );
    assert_eq!(
        sha256_s16(&seed),
        COLD_SEED_SHA256,
        "the seed clip's bytes moved; the pinned scores no longer describe this stream"
    );
}

/// The cold history is a function of the models and the seed clip alone: two
/// loads produce the same one, so a stream's starting point does not depend
/// on which `OwwModels` it happens to be driven by.
#[test]
fn cold_history_is_deterministic() {
    let a = test_models();
    let b = test_models();
    assert_eq!(a.cold_history, b.cold_history);
    assert!(
        a.cold_history.iter().flatten().any(|v| *v != 0.0),
        "a history of zeros would be the placeholder this replaces"
    );
}

/// The embedding a cold stream's first chunk must produce, re-derived from
/// the models: the mel pass over the chunk alone (no lookback yet) appended
/// to a [`MEL_COLD_FILL`] window, embedded once.
///
/// Named provenance, not a value: it is what lets the seed-install test
/// assert *which* embedding lands in the window's last slot rather than
/// merely that something other than the oldest seed entry did.
fn first_chunk_embedding(models: &mut OwwModels, pcm: &[i16]) -> [f32; EMB_DIM] {
    assert_eq!(pcm.len(), CHUNK, "the first step consumes one whole chunk");
    let mut mel_window: VecDeque<[f32; MEL_BINS]> =
        VecDeque::from(vec![[MEL_COLD_FILL; MEL_BINS]; EMB_WINDOW]);
    let samples: Vec<f32> = pcm.iter().map(|&s| f32::from(s)).collect();
    for frame in models.run_mel(&samples).unwrap() {
        mel_window.pop_front();
        mel_window.push_back(frame);
    }
    models.run_embedding(&mel_window).unwrap()
}

/// Which sixteen windows of the seed clip become the cold history, at the
/// boundaries of the arithmetic that picks them: exactly enough frames for
/// sixteen windows starts at 0, the seed clip's 397 frames start at
/// 200 (upstream's window starts 200, 208, …, 320), and a frame count one
/// window short — or below a single window — is a shortfall that names both
/// counts rather than seeding a stream from whatever it has.
#[test]
fn cold_history_window_arithmetic_holds_at_its_boundaries() {
    for (frames, first) in [
        (EMB_WINDOW + (WAKE_WINDOW - 1) * EMB_STEP, 0),
        (396, 200),
        (397, 200),
    ] {
        assert_eq!(
            cold_history_first_window(frames).expect("enough frames to seed"),
            first,
            "{frames} frames"
        );
    }
    assert_eq!(
        cold_history_first_window(mel_frame_count(COLD_SEED_SAMPLES)).expect("the seed clip seeds"),
        200,
        "the seed clip's own frame count"
    );

    for frames in [0, EMB_WINDOW - 1, EMB_WINDOW, 195] {
        match cold_history_first_window(frames) {
            Err(OwwError::Inference(msg)) => {
                assert!(
                    msg.contains(&format!("{frames} frames")),
                    "the shortfall names the frames it got: {msg}"
                );
                assert!(
                    msg.contains(&format!("of the {WAKE_WINDOW} windows")),
                    "and the number it needed: {msg}"
                );
            }
            other => panic!("{frames} frames cannot seed a history, got {other:?}"),
        }
    }
}

/// The seed-then-shift order, pinned directly: a fresh stream holds nothing,
/// and its first step leaves the seed history minus its oldest entry with
/// that step's own embedding at the end. Same after a reset.
///
/// The last slot is checked against the embedding the models actually
/// produce for that chunk, not merely against the seed entry it displaced:
/// a placeholder, a duplicated seed entry or an uninitialised slot all
/// differ from the displaced entry too, and a placeholder reaching the wake
/// head is the regression this seeding exists to prevent.
#[test]
fn first_step_installs_seed_history() {
    let mut models = test_models();
    let history = models.cold_history;
    let mut stream = Fed::new(0);
    assert_eq!(stream.chunks_processed(), 0);
    assert!(
        stream.embedding_window().is_empty(),
        "nothing before a step"
    );

    let pcm = seeded_noise(11, CHUNK);
    let expected = first_chunk_embedding(&mut models, &pcm);
    assert!(
        expected.iter().any(|v| *v != 0.0),
        "the re-derived embedding is not itself a placeholder"
    );
    assert_ne!(expected, history[0], "nor a copy of the displaced seed");

    let check_one_step = |stream: &mut Fed, models: &mut OwwModels| {
        stream.push(models, &pcm).unwrap();
        let window = stream.embedding_window();
        assert_eq!(
            window.len(),
            WAKE_WINDOW,
            "the window is full after one step"
        );
        assert_eq!(
            &window[..WAKE_WINDOW - 1],
            &history[1..],
            "the seed history shifted by one"
        );
        assert_eq!(
            window[WAKE_WINDOW - 1],
            expected,
            "the last slot holds this chunk's own embedding"
        );
    };

    check_one_step(&mut stream, &mut models);
    stream.reset(0);
    assert!(
        stream.embedding_window().is_empty(),
        "reset returns the window to empty"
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
    let mut stream = Fed::new(0);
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
    let mut stream = Fed::new(0);
    // Chunks 6..=25 are the shared cold start; 26..=50 are the settled tail
    // of a clip that is silence all the way through.
    let expected: Vec<(u64, f32)> = SILENT_PREFIX_SCORES
        .iter()
        .copied()
        .chain((26..=50).map(|chunk: u64| (chunk * CHUNK as u64, SETTLED_SILENCE_SCORE)))
        .collect();
    let silence = vec![0_i16; COLD_SEED_SAMPLES];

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
    let mut stream = Fed::new(0);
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
    let mut stream = Fed::new(0);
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
    let chunk_end = first.wake_end_sample + CHUNK as u64;
    assert_eq!(first.heard, span(chunk_end - WAKE_HEARD_SAMPLES, chunk_end));
    assert!(first.heard.start() <= lead as u64);
    assert!(first.heard.end() >= first.wake_end_sample);
}

/// A score reads 16 embeddings, the oldest fifteen chunks back, each over 76
/// mel frames, the oldest of which reads one STFT window.
#[test]
fn a_score_hears_31_840_frames() {
    assert_eq!(WAKE_HEARD_SAMPLES, 31_840);
    assert_eq!(WAKE_HEARD_SAMPLES, 15 * 1280 + 75 * 160 + 640);
}

/// `heard` is clipped at the anchor: a fire before the look-back fits after
/// the first frame given starts at that frame, before a reset and after it,
/// and a fire late in the stream is the whole look-back.
#[test]
fn heard_is_clipped_at_the_anchor() {
    const ANCHOR: u64 = 500_000;
    const RE_ANCHOR: u64 = 9_000_000;
    let mut models = test_models();
    let mut stream = Fed::new(ANCHOR);
    stream
        .push(&mut models, &[0_i16; CHUNK])
        .expect("one chunk anchors the stream");
    let at = |end: u64| ScoredChunk {
        score: 0.9,
        end_sample: end,
    };

    let early = stream
        .arm(&at(ANCHOR + 10 * CHUNK as u64), 0.5)
        .expect("crossing arms");
    assert_eq!(early.heard, span(ANCHOR, ANCHOR + 10 * CHUNK as u64));

    let late_end = ANCHOR + 60 * CHUNK as u64;
    let late = stream.arm(&at(late_end), 0.5).expect("past the refractory");
    assert_eq!(late.heard, span(late_end - WAKE_HEARD_SAMPLES, late_end));
    assert_eq!(late.heard.len(), WAKE_HEARD_SAMPLES);

    stream.reset(RE_ANCHOR);
    stream
        .push(&mut models, &[0_i16; CHUNK])
        .expect("one chunk anchors the stream again");
    let after = stream
        .arm(&at(RE_ANCHOR + 20 * CHUNK as u64), 0.5)
        .expect("a reset clears the refractory");
    assert_eq!(after.heard, span(RE_ANCHOR, RE_ANCHOR + 20 * CHUNK as u64));
}

/// A sub-chunk feed computes one embedding on flush but cannot be wake-scored.
#[test]
fn sub_chunk_does_not_score() {
    let mut models = test_models();
    let mut stream = Fed::new(0);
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
    let pcm = seeded_noise(5, 4 * CHUNK);

    let mut whole = Fed::new(0);
    let one_shot = whole.push(&mut models, &pcm).unwrap().scored;

    let mut split = Fed::new(0);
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

    let mut reused = Fed::new(0);
    let _ = reused.push(&mut models, &a).unwrap();
    reused.reset(0);
    let after_reset = reused.push(&mut models, &b).unwrap();

    let mut fresh = Fed::new(0);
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
    let mut stream = Fed::new(0);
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
    let mut stream = Fed::new(0);
    let scored = stream
        .push(
            &mut models,
            &vec![0_i16; WAKE_READINESS_SAMPLES as usize - 1],
        )
        .unwrap()
        .scored;
    assert!(
        scored.is_empty(),
        "under {WAKE_READINESS_SAMPLES} samples cannot be scored: {scored:?}"
    );

    let scored = stream.push(&mut models, &[0_i16]).unwrap().scored;
    assert_eq!(scored.len(), 1, "the readiness sample completes one chunk");
    assert!(
        stream.arm(&scored[0], -1.0).is_some(),
        "a threshold below every score fires on the first chunk there is"
    );
}

/// A reset drops the sub-chunk remainder `push` left buffered, so the next
/// chunk boundary is counted from the re-anchor rather than from audio on
/// the far side of the hole.
///
/// The feed is sized to tell the two apart: 6 980 samples after the reset
/// is five whole chunks and a remainder, which scores nothing. Carried
/// across, the stale 700 samples would complete a sixth chunk and produce a
/// score — one whose position names audio the stream was re-anchored away
/// from.
#[test]
fn reset_discards_the_buffered_partial_chunk() {
    let mut models = test_models();
    let mut stream = Fed::new(0);
    let stale = 700_usize;
    assert!(
        stream
            .push(&mut models, &seeded_noise(12, stale))
            .unwrap()
            .scored
            .is_empty(),
        "a sub-chunk push buffers and scores nothing"
    );

    stream.reset(0);
    let after = (WARMUP_CHUNKS as usize + 1) * CHUNK - stale;
    let report = stream.push(&mut models, &seeded_noise(13, after)).unwrap();
    assert!(
        report.scored.is_empty(),
        "the stale remainder must not complete a sixth chunk: {:?}",
        report.scored
    );
    assert_eq!(
        report.unscored.map(|run| run.last_chunk_end),
        Some(WARMUP_CHUNKS * CHUNK as u64),
        "and the chunk cursor counts from the reset, not from the stale audio"
    );
}

/// `arm` fires on a threshold crossing, then suppresses further crossings for
/// `REFRACTORY_SAMPLES`, then fires again once the window elapses.
#[test]
fn arm_enforces_threshold_and_refractory() {
    let mut stream = Fed::new(0);
    assert_eq!(
        stream.arm(
            &ScoredChunk {
                score: 0.4,
                end_sample: CHUNK as u64
            },
            0.5
        ),
        None
    );
    let first = stream
        .arm(
            &ScoredChunk {
                score: 0.9,
                end_sample: 2 * CHUNK as u64,
            },
            0.5,
        )
        .expect("crossing arms");
    assert_eq!(first.wake_end_sample, CHUNK as u64);
    assert_eq!(
        stream.arm(
            &ScoredChunk {
                score: 0.95,
                end_sample: 2 * CHUNK as u64 + REFRACTORY_SAMPLES - 1,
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
                    end_sample: 2 * CHUNK as u64 + REFRACTORY_SAMPLES,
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
    let end = u64::MAX - CHUNK as u64;
    let mut stream = Fed::new(end - 6 * CHUNK as u64);
    let fire = stream
        .arm(
            &ScoredChunk {
                score: 0.9,
                end_sample: end,
            },
            0.5,
        )
        .expect("crossing arms");
    assert_eq!(fire.wake_end_sample, end - CHUNK as u64);
    assert_eq!(
        stream.arm(
            &ScoredChunk {
                score: 0.9,
                end_sample: end + CHUNK as u64 - 1,
            },
            0.5
        ),
        None
    );
}

/// Bytes that are no graph, in each slot in turn with the others real, are a
/// load error naming that slot's graph; a head is named by its index.
#[test]
fn bytes_that_are_no_graph_are_a_load_error_naming_the_graph() {
    let not_a_graph: &[u8] = b"these bytes are not an ONNX graph";
    let first_bad = [not_a_graph, hey_jarvis()];
    let second_bad = [hey_jarvis(), not_a_graph];
    for graph in [
        OwwGraph::Melspectrogram,
        OwwGraph::Embedding,
        OwwGraph::WakeHead { index: 0 },
        OwwGraph::WakeHead { index: 1 },
    ] {
        let mut slots = graphs();
        match graph {
            OwwGraph::Melspectrogram => slots.melspectrogram = not_a_graph,
            OwwGraph::Embedding => slots.embedding = not_a_graph,
            OwwGraph::WakeHead { index: 0 } => slots.wake_heads = &first_bad,
            OwwGraph::WakeHead { .. } => slots.wake_heads = &second_bad,
        }
        match OwwModels::from_bytes(&slots) {
            Err(OwwError::Load { graph: named, .. }) => {
                assert_eq!(named, graph, "the error names the graph that did not load")
            }
            Err(other) => panic!("{graph}: expected a load error, got {other:?}"),
            Ok(_) => panic!("{graph}: bytes that are no graph loaded"),
        }
    }
}

#[test]
fn wake_error_display_names_the_cause() {
    let load = OwwError::Load {
        graph: OwwGraph::Melspectrogram,
        detail: "no such graph".to_string(),
    };
    assert!(load.to_string().contains("melspectrogram"));
    assert!(load.to_string().contains("no such graph"));
    assert!(
        OwwError::Inference("session run".to_string())
            .to_string()
            .contains("session run")
    );
    let non_finite = OwwError::NonFiniteScore { head: 2 }.to_string();
    assert!(non_finite.contains("non-finite") && non_finite.contains('2'));
    assert!(OwwError::Failed.to_string().contains("reset"));
    let heads = OwwError::Heads {
        stream: 3,
        models: 1,
    }
    .to_string();
    assert!(heads.contains('3') && heads.contains('1'), "{heads}");
    assert!(
        OwwError::Load {
            graph: OwwGraph::WakeHead { index: 4 },
            detail: String::new()
        }
        .to_string()
        .contains("wake head 4")
    );
}

/// Models of no head are refused before anything loads.
#[test]
fn no_head_is_refused() {
    match OwwModels::from_bytes(&graphs_with(&[])) {
        Err(OwwError::NoHeads) => {}
        Err(other) => panic!("expected NoHeads, got {other:?}"),
        Ok(_) => panic!("models of no head loaded"),
    }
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

    let run = |stream: &mut Fed, models: &mut OwwModels| {
        let report = stream.push(models, &pcm).unwrap();
        let fire = report
            .scored
            .iter()
            .find_map(|sc| stream.arm(sc, 0.5))
            .expect("the test phrase fires");
        (report, fire)
    };

    let mut at_zero = Fed::new(0);
    let (zero, zero_fire) = run(&mut at_zero, &mut models);
    let mut offset = Fed::new(OFFSET);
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
    let mut stream = Fed::new(0);
    let chunk = |n: u64, score: f32| ScoredChunk {
        score,
        end_sample: n * CHUNK as u64,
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
    assert_eq!(fired.wake_end_sample, 6 * CHUNK as u64);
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
    let mut stream = Fed::new(0);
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
    let mut original = Fed::new(40_000);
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

/// A source of two channels, a span that does not continue and a source that
/// does not hold the span are each refused with their own error, emit
/// nothing, and leave the stream scoring exactly as a clone taken before them.
#[test]
fn refused_spans_change_nothing() {
    let mut models = test_models();
    let mut fed = Fed::new(1_000);
    fed.push(&mut models, &seeded_noise(23, 2 * CHUNK + 100))
        .unwrap();
    let next = fed.next;
    let before = fed.clone();
    let audio = seeded_noise(24, 6 * CHUNK);

    let one = [audio.as_slice()];
    let two = [audio.as_slice(), audio.as_slice()];
    let stereo = Planar::new(KEY, next, &two).unwrap();
    let late = Planar::new(KEY, next + 1, &one).unwrap();
    let short = Planar::new(KEY, next, &one).unwrap();
    let past = span(next, next + 6 * CHUNK as u64 + 1);

    match score_into(&mut fed.stream, &mut models, &stereo, stereo.held()) {
        Err(OwwError::Channels { got: 2 }) => {}
        other => panic!("two channels: {other:?}"),
    }
    match score_into(&mut fed.stream, &mut models, &late, late.held()) {
        Err(OwwError::Span(SpanError::NotContinuous { expected, got })) => {
            assert_eq!((expected, got), (next, next + 1));
        }
        other => panic!("a span that does not continue: {other:?}"),
    }
    match score_into(&mut fed.stream, &mut models, &short, past) {
        Err(OwwError::Span(SpanError::NotHeld { asked, held })) => {
            assert_eq!((asked, held), (past, short.held()));
        }
        other => panic!("a span not held: {other:?}"),
    }
    assert_eq!(fed.chunks_processed(), before.chunks_processed());

    let mut before = before;
    let a = fed.push(&mut models, &audio).unwrap();
    let b = before.push(&mut models, &audio).unwrap();
    assert!(!a.scored.is_empty(), "the stream goes on scoring");
    assert_eq!(a, b, "as the clone taken before the refusals does");
}

/// Models whose one wake head answers no number: they load, seed and run the
/// five warm-up chunks, and fail with `NonFiniteScore` on the first chunk
/// scored.
fn models_failing_at_the_first_score() -> OwwModels {
    models_of(&[A_HEAD_ANSWERING_NO_NUMBER])
}

/// Score `span` of `source`, returning the call's result and every message
/// it emitted, the result an error or not.
fn score_keeping(
    stream: &mut OwwStream,
    models: &mut OwwModels,
    source: &(impl FrameSource<i16> + ?Sized),
    span: Span,
) -> (Result<(), OwwError>, Vec<Message<HeadScore>>) {
    let mut messages = Vec::new();
    let mut sink = |m: Message<HeadScore>| messages.push(m);
    let result = stream.score(models, source, span, &mut sink);
    (result, messages)
}

/// An inference failure part-way through a span returns that error, keeps the
/// messages already emitted, and stops the stream: a span that continues and
/// a `flush` are refused with `Failed`, an empty span is accepted, and after
/// `reset` the stream scores again from cold.
#[test]
fn an_inference_failure_stops_the_stream_until_reset() {
    let mut models = models_failing_at_the_first_score();
    let mut stream = OwwStream::new(1);
    let start = 3_000;
    let audio = seeded_noise(30, 8 * CHUNK + 100);
    let channels = [audio.as_slice()];
    let source = Planar::new(KEY, start, &channels).unwrap();
    let chunk = CHUNK as u64;

    let (result, emitted) = score_keeping(
        &mut stream,
        &mut models,
        &source,
        span(start, start + 7 * chunk),
    );
    match result {
        Err(OwwError::NonFiniteScore { head: 0 }) => {}
        other => panic!("the wake head fails on the first chunk scored: {other:?}"),
    }
    assert_eq!(
        emitted.iter().map(|m| (m.span, m.body)).collect::<Vec<_>>(),
        (0..WARMUP_CHUNKS)
            .map(|n| (
                span(start + n * chunk, start + (n + 1) * chunk),
                HeadScore {
                    head: 0,
                    score: ChunkScore::Warmup
                }
            ))
            .collect::<Vec<_>>(),
        "the warm-up messages emitted before the failure stand"
    );

    let rest = span(start + 7 * chunk, source.held().end());
    let (result, emitted) = score_keeping(&mut stream, &mut models, &source, rest);
    match result {
        Err(OwwError::Failed) => {}
        other => panic!("a span that continues after the failure: {other:?}"),
    }
    assert!(emitted.is_empty());
    let mut flushed = Vec::new();
    match stream.flush(&mut models, KEY, &mut |m: Message<HeadScore>| {
        flushed.push(m)
    }) {
        Err(OwwError::Failed) => {}
        other => panic!("a flush after the failure: {other:?}"),
    }
    assert!(flushed.is_empty());
    let empty = span(rest.start(), rest.start());
    assert_eq!(
        score_into(&mut stream, &mut models, &source, empty).unwrap(),
        []
    );

    stream.reset();
    let again = span(start, start + WARMUP_CHUNKS * chunk);
    let warmed = score_into(&mut stream, &mut models, &source, again).unwrap();
    assert_eq!(
        warmed.len(),
        WARMUP_CHUNKS as usize,
        "after reset the stream runs again"
    );
}

/// Inputs with two faults at once are refused with the first fault in the
/// documented order, and a span of no frames is accepted before any check.
#[test]
fn refusals_come_in_the_documented_order() {
    let mut models = test_models();
    let audio = seeded_noise(31, 7 * CHUNK + 100);
    let one = [audio.as_slice()];
    let two = [audio.as_slice(), audio.as_slice()];

    // Not continuous and not held: `SpanError::NotContinuous`.
    let mut fed = Fed::new(0);
    fed.push(&mut models, &audio[..CHUNK + 10]).unwrap();
    let next = fed.next;
    let late = Planar::new(KEY, next + 1, &one).unwrap();
    let past = span(next + 1, late.held().end() + 1);
    match score_into(&mut fed.stream, &mut models, &late, past) {
        Err(OwwError::Span(SpanError::NotContinuous { expected, got })) => {
            assert_eq!((expected, got), (next, next + 1));
        }
        other => panic!("not continuous and not held: {other:?}"),
    }

    // Two channels and not continuous: `Channels`.
    let late_stereo = Planar::new(KEY, next + 1, &two).unwrap();
    match score_into(
        &mut fed.stream,
        &mut models,
        &late_stereo,
        late_stereo.held(),
    ) {
        Err(OwwError::Channels { got: 2 }) => {}
        other => panic!("two channels and not continuous: {other:?}"),
    }

    // An empty span on a two-channel source at a start that does not continue.
    let empty = span(next + 1, next + 1);
    assert_eq!(
        score_into(&mut fed.stream, &mut models, &late_stereo, empty).unwrap(),
        []
    );
    assert_eq!(fed.chunks_processed(), 1, "and steps nothing");

    // Ended and two channels: `Ended`.
    let mut ended = Fed::new(0);
    ended.push(&mut models, &audio[..CHUNK + 10]).unwrap();
    ended.flush(&mut models).unwrap();
    let stereo = Planar::new(KEY, ended.next, &two).unwrap();
    match score_into(&mut ended.stream, &mut models, &stereo, stereo.held()) {
        Err(OwwError::Ended) => {}
        other => panic!("ended and two channels: {other:?}"),
    }

    // Stopped by a failure and two channels: `Failed`.
    let mut failing = models_failing_at_the_first_score();
    let mut stopped = Fed::new(0);
    match stopped.push(&mut failing, &audio[..7 * CHUNK]) {
        Err(OwwError::NonFiniteScore { head: 0 }) => {}
        other => panic!("the wake head fails: {other:?}"),
    }
    let stereo = Planar::new(KEY, 7 * CHUNK as u64, &two).unwrap();
    match score_into(&mut stopped.stream, &mut failing, &stereo, stereo.held()) {
        Err(OwwError::Failed) => {}
        other => panic!("stopped and two channels: {other:?}"),
    }

    // Ended and stopped, by a padded flush whose chunk fails: `Ended`.
    let mut both = Fed::new(0);
    both.push(&mut failing, &audio[..WARMUP_CHUNKS as usize * CHUNK + 100])
        .unwrap();
    match both.flush(&mut failing) {
        Err(OwwError::NonFiniteScore { head: 0 }) => {}
        other => panic!("the padded chunk fails in the wake head: {other:?}"),
    }
    match both.flush(&mut failing) {
        Err(OwwError::Ended) => {}
        other => panic!("ended and stopped: {other:?}"),
    }
}

/// A source that hands out pieces of at most seven frames, over spans that
/// cut chunks anywhere, gives exactly the messages one piece in one span does.
#[test]
fn a_source_in_small_pieces_gives_the_same_messages() {
    let mut models = test_models();
    let pcm = seeded_noise(21, 8 * CHUNK + 50);
    let channels = [pcm.as_slice()];
    let whole = Planar::new(KEY, 500, &channels).unwrap();
    let held = whole.held();

    let expected = score_into(&mut OwwStream::new(1), &mut models, &whole, held).unwrap();
    assert_eq!(expected.len(), 8, "one message per whole chunk");

    let pieces = Pieces::new(Planar::new(KEY, 500, &channels).unwrap(), 7);
    let mut stream = OwwStream::new(1);
    let mut got = Vec::new();
    let mut start = held.start();
    while start < held.end() {
        let end = (start + 999).min(held.end());
        got.extend(score_into(&mut stream, &mut models, &pieces, span(start, end)).unwrap());
        start = end;
    }
    assert_eq!(got, expected);
}

/// A `flush` that scores a padded chunk ends the stream: its message's span
/// ends past the audio given; a span that is not empty and a second `flush`
/// are refused until `reset`; an empty span is accepted and emits nothing;
/// after `reset` the stream scores again.
#[test]
fn a_padded_flush_ends_the_stream_until_reset() {
    let mut models = test_models();
    let mut fed = Fed::new(0);
    fed.push(&mut models, &seeded_noise(25, 7 * CHUNK + 100))
        .unwrap();
    let flushed = fed.flush(&mut models).unwrap();
    assert_eq!(
        flushed
            .scored
            .iter()
            .map(|s| s.end_sample)
            .collect::<Vec<_>>(),
        [8 * CHUNK as u64],
        "the padded chunk's span ends past the {} frames given",
        7 * CHUNK + 100
    );

    match fed.push(&mut models, &seeded_noise(26, CHUNK)) {
        Err(OwwError::Ended) => {}
        other => panic!("scoring after a padded flush: {other:?}"),
    }
    match fed.flush(&mut models) {
        Err(OwwError::Ended) => {}
        other => panic!("a second flush: {other:?}"),
    }
    assert_eq!(fed.push(&mut models, &[]).unwrap(), Report::default());

    fed.reset(0);
    let again = fed
        .push(
            &mut models,
            &seeded_noise(27, WAKE_READINESS_SAMPLES as usize),
        )
        .unwrap();
    assert_eq!(again.scored.len(), 1, "after reset the stream scores again");
    assert_eq!(again.unscored.map(|run| run.chunks), Some(5));
}

/// A `flush` with nothing waiting, on a stream that has not ended, emits
/// nothing and leaves the stream scoring exactly as a clone taken before it.
#[test]
fn a_flush_with_nothing_waiting_changes_nothing() {
    let mut models = test_models();
    let mut fed = Fed::new(0);
    fed.push(&mut models, &seeded_noise(28, 2 * CHUNK)).unwrap();
    let mut before = fed.clone();
    assert_eq!(fed.flush(&mut models).unwrap(), Report::default());

    let audio = seeded_noise(29, 5 * CHUNK);
    let a = fed.push(&mut models, &audio).unwrap();
    let b = before.push(&mut models, &audio).unwrap();
    assert!(!a.scored.is_empty());
    assert_eq!(a, b);
}

/// [`OWW_TIMING`]'s context, held: a stream anchored the context before a
/// chunk, on the same chunk grid, scores that chunk and every later one bit
/// for bit as a stream anchored much earlier does. Its earlier scores differ,
/// so the comparison is not of two streams that agree everywhere.
#[test]
fn a_stream_anchored_the_context_before_a_chunk_scores_it_as_an_earlier_one() {
    let mut models = test_models();
    let chunk = CHUNK as u64;
    let mut pcm = quiet_noise_pcm();
    pcm.extend(wake_phrase_pcm());
    let channels = [pcm.as_slice()];
    let first = 100 * chunk;
    let source = Planar::new(KEY, first, &channels).unwrap();
    let whole_chunks = pcm.len() as u64 / chunk;

    // The chunk whose score is held, 40th of the audio: the earlier stream
    // has 39 chunks behind it.
    let held_chunk_start = first + 39 * chunk;
    let late_start = held_chunk_start - OWW_TIMING.context;
    assert_eq!((late_start - first) % chunk, 0, "on the same chunk grid");

    let scores = |start: u64, models: &mut OwwModels| -> Vec<(u64, u32)> {
        let all = span(start, source.held().end());
        score_into(&mut OwwStream::new(1), models, &source, all)
            .unwrap()
            .into_iter()
            .filter_map(|m| match m.body.score {
                ChunkScore::Score(s) => Some((m.span.start(), s.to_bits())),
                ChunkScore::Warmup => None,
            })
            .collect()
    };
    let early = scores(first, &mut models);
    let late = scores(late_start, &mut models);

    let from = |list: &[(u64, u32)], at: u64| -> Vec<(u64, u32)> {
        list.iter().copied().filter(|(s, _)| *s >= at).collect()
    };
    let compared = from(&late, held_chunk_start);
    assert_eq!(
        compared.len() as u64,
        whole_chunks - 39,
        "every chunk from the held one on is scored"
    );
    assert_eq!(compared, from(&early, held_chunk_start));

    let (late_first_start, late_first) = late[0];
    let early_same = early
        .iter()
        .find(|(s, _)| *s == late_first_start)
        .expect("the earlier stream scores that chunk too");
    assert_ne!(
        late_first, early_same.1,
        "the later stream's first score still reads its start"
    );
}

/// Every message of scoring `pcm` from frame 0 through a fresh stream made
/// for the models' head count, and the call's result.
fn score_all(
    models: &mut OwwModels,
    pcm: &[i16],
) -> (Result<(), OwwError>, Vec<Message<HeadScore>>) {
    let channels = [pcm];
    let source = Planar::new(KEY, 0, &channels).unwrap();
    let mut stream = OwwStream::new(models.heads());
    score_keeping(&mut stream, models, &source, source.held())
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
    let bits = |m: &Message<HeadScore>| match m.body.score {
        ChunkScore::Warmup => None,
        ChunkScore::Score(s) => Some(s.to_bits()),
    };
    let alone_bits: Vec<_> = alone_messages.iter().map(|m| (m.span, bits(m))).collect();

    let orders: [[&[u8]; 3]; 3] = [
        [hey_jarvis(), alexa(), hey_mycroft()],
        [alexa(), hey_jarvis(), hey_mycroft()],
        [alexa(), hey_mycroft(), hey_jarvis()],
    ];
    for (at, heads) in orders.iter().enumerate() {
        let mut models = models_of(heads);
        assert_eq!(models.heads(), 3);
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

/// The highest score each head of `models` gives `pcm` behind 2 s of
/// silence, in head order.
fn highest_per_head(models: &mut OwwModels, pcm: &[i16]) -> Vec<f32> {
    let mut padded = vec![0_i16; 32_000];
    padded.extend_from_slice(pcm);
    padded.extend(vec![0_i16; 16_000]);
    let (result, messages) = score_all(models, &padded);
    result.unwrap();
    let mut highest = vec![0.0_f32; models.heads()];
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
    let mut stream = OwwStream::new(2);
    let chunk = |n: u64| span((n - 1) * CHUNK as u64, n * CHUNK as u64);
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
    let past = 7 + REFRACTORY_SAMPLES / CHUNK as u64;
    assert!(stream.arm(1, chunk(past), 0.9, 0.5).is_some());
}

/// `arm` on a head the stream was not made for panics, as an index does.
#[test]
#[should_panic]
fn arm_on_a_head_the_stream_was_not_made_for_panics() {
    OwwStream::new(1).arm(1, span(0, CHUNK as u64), 0.9, 0.5);
}

/// A stream handed models of another head count is refused, by `score` and
/// `flush`, after `Ended` and `Failed` and before `Channels`, and changes
/// nothing: the stream then scores as a clone taken before the refusals. A
/// reset keeps the head count.
#[test]
fn models_of_another_head_count_are_refused_and_change_nothing() {
    let mut one = test_models();
    let mut two = models_of(&[hey_jarvis(), hey_jarvis()]);
    let audio = seeded_noise(40, 8 * CHUNK + 100);
    let channels = [audio.as_slice()];
    let doubled = [audio.as_slice(), audio.as_slice()];
    let source = Planar::new(KEY, 0, &channels).unwrap();
    let stereo = Planar::new(KEY, CHUNK as u64 + 10, &doubled).unwrap();

    let mut stream = OwwStream::new(2);
    let first = span(0, CHUNK as u64 + 10);
    score_into(&mut stream, &mut two, &source, first).unwrap();
    let mut before = stream.clone();

    match score_into(&mut stream, &mut one, &stereo, stereo.held()) {
        Err(OwwError::Heads {
            stream: 2,
            models: 1,
        }) => {}
        other => panic!("one head's models and two channels: {other:?}"),
    }
    match stream.flush(&mut one, KEY, &mut |_: Message<HeadScore>| {
        panic!("a refused flush emits nothing")
    }) {
        Err(OwwError::Heads {
            stream: 2,
            models: 1,
        }) => {}
        other => panic!("a flush with one head's models: {other:?}"),
    }

    let rest = span(first.end(), source.held().end());
    let a = score_into(&mut stream, &mut two, &source, rest).unwrap();
    let b = score_into(&mut before, &mut two, &source, rest).unwrap();
    assert!(!a.is_empty());
    assert_eq!(a, b, "as the clone taken before the refusals");

    // Ended outranks the head count.
    stream
        .flush(&mut two, KEY, &mut |_: Message<HeadScore>| {})
        .unwrap();
    match stream.flush(&mut one, KEY, &mut |_: Message<HeadScore>| {}) {
        Err(OwwError::Ended) => {}
        other => panic!("ended, with one head's models: {other:?}"),
    }

    // Failed outranks the head count.
    let mut failing = models_of(&[hey_jarvis(), A_HEAD_ANSWERING_NO_NUMBER]);
    let mut stopped = OwwStream::new(2);
    let seven = span(0, 7 * CHUNK as u64);
    assert!(score_into(&mut stopped, &mut failing, &source, seven).is_err());
    match score_into(
        &mut stopped,
        &mut one,
        &source,
        span(seven.end(), source.held().end()),
    ) {
        Err(OwwError::Failed) => {}
        other => panic!("stopped, with one head's models: {other:?}"),
    }

    // A reset keeps the count.
    stopped.reset();
    match score_into(&mut stopped, &mut one, &source, source.held()) {
        Err(OwwError::Heads {
            stream: 2,
            models: 1,
        }) => {}
        other => panic!("a reset stream with one head's models: {other:?}"),
    }
    assert_eq!(
        score_into(&mut stopped, &mut two, &source, span(0, CHUNK as u64))
            .unwrap()
            .len(),
        2,
        "a reset stream still speaks for two heads"
    );
}

/// A head answering no number as the second of two heads: the models load,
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

/// What loading `heads` behind the pinned front refuses with; panics if the
/// models load.
fn refusal_of(heads: &[&[u8]]) -> OwwError {
    match OwwModels::from_bytes(&graphs_with(heads)) {
        Ok(_) => panic!("the models loaded"),
        Err(e) => e,
    }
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

/// A graph that does not take a `[1, 16, 96]` window, the embedding graph,
/// is refused at load as a head, as the only head and as the second of two,
/// and the error names its index and the shape scored.
#[test]
fn a_head_that_does_not_take_the_window_is_refused_at_load() {
    let embedding = graph_bytes().embedding.as_slice();
    for (heads, index) in [
        (vec![embedding], 0),
        (vec![hey_jarvis(), embedding], 1),
        (vec![embedding, hey_jarvis()], 0),
    ] {
        let refused = refusal_of(&heads);
        let said = refused.to_string();
        match refused {
            OwwError::HeadShape { head, detail } => {
                assert_eq!(head, index);
                assert!(!detail.is_empty());
            }
            other => panic!("the embedding graph as head {index}: {other:?}"),
        }
        assert!(said.contains("[1, 16, 96]"), "{said}");
    }
}

/// The check of the heads comes after every graph is loaded: bytes that are
/// no graph are still `Load` naming their graph, before any head is run, and
/// no head is still `NoHeads`.
#[test]
fn the_head_check_keeps_the_order_of_load_errors() {
    let embedding = graph_bytes().embedding.as_slice();
    match refusal_of(&[embedding, &b"not a graph"[..]]) {
        OwwError::Load {
            graph: OwwGraph::WakeHead { index: 1 },
            ..
        } => {}
        other => panic!("a head of no graph behind a head of another shape: {other:?}"),
    }
    let graphs = graph_bytes();
    match OwwModels::from_bytes(&OwwGraphs {
        melspectrogram: &graphs.melspectrogram,
        embedding: b"not a graph",
        wake_heads: &[embedding],
    }) {
        Err(OwwError::Load {
            graph: OwwGraph::Embedding,
            ..
        }) => {}
        Err(other) => panic!("an embedding of no graph: {other:?}"),
        Ok(_) => panic!("an embedding of no graph loaded"),
    }
    assert!(matches!(refusal_of(&[]), OwwError::NoHeads));
}

/// A head answering one value that is never a number is a head's shape: it
/// loads, and every score of it fails as `NonFiniteScore`.
#[test]
fn a_head_answering_no_number_loads_and_fails_at_its_first_score() {
    let mut models = models_of(&[A_HEAD_ANSWERING_NO_NUMBER]);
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

/// A stream saved past its warm-up, with part of a chunk pending and a
/// refractory set by a fire, restored into a stream made fresh, continues to
/// the original's scores to the bit and fires where it does, and saves again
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

    let mut original = Fed::new(2_000);
    let before = original.push(&mut models, first).unwrap();
    assert!(
        !armed(&mut original, &before, threshold).is_empty(),
        "the first phrase fires, setting the refractory"
    );
    assert!(original.chunks_processed() > WARMUP_CHUNKS);
    assert_ne!(cut % CHUNK, 0, "a partial chunk is pending");
    let bytes = saved_bytes(&original.stream);

    let mut restored = Fed {
        stream: OwwStream::new(1),
        next: original.next,
    };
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

/// Bytes of another head count, a wrong mark, truncated bytes and a pending
/// count of a whole chunk are each refused, consume nothing, and leave a
/// stream that scores as if not asked.
#[test]
fn a_refused_restore_changes_nothing() {
    let mut models = test_models();
    let audio = seeded_noise(44, 9 * CHUNK + 500);
    let (first, rest) = audio.split_at(7 * CHUNK + 200);
    let mut reference = Fed::new(0);
    reference.push(&mut models, first).unwrap();
    let expected = reference.clone().push(&mut models, rest).unwrap();

    let two_heads = {
        let mut models = models_of(&[hey_jarvis(), alexa()]);
        let mut stream = OwwStream::new(2);
        let channels = [first];
        let source = Planar::new(KEY, 0, &channels).unwrap();
        score_into(&mut stream, &mut models, &source, source.held()).unwrap();
        saved_bytes(&stream)
    };
    let one_head = saved_bytes(&reference.stream);
    let mut wrong_mark = one_head.clone();
    wrong_mark[0] ^= 1;
    let short = one_head[..one_head.len() - 1].to_vec();
    let mut whole_chunk = Vec::new();
    {
        let mut put = saved::Put::new(&mut whole_chunk);
        put.mark(OWW_MARK);
        put.usize(1);
        put.usize(0);
        put.usize(CHUNK);
    }

    let cases: [(&[u8], saved::Refused); 4] = [
        (&two_heads, saved::Refused::Value { what: "head count" }),
        (
            &wrong_mark,
            saved::Refused::Mark {
                expected: OWW_MARK,
                found: OWW_MARK ^ 1,
            },
        ),
        (&short, saved::Refused::Short { wanted: 1, left: 0 }),
        (
            &whole_chunk,
            saved::Refused::Value {
                what: "pending count",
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

/// A stream whose first step failed after installing the seed history, so
/// that its window is full and no chunk is counted, saves and restores: the
/// restored stream is stopped as the saved one is, and after a reset both
/// score alike. The same bytes with the stream not stopped are refused.
#[test]
fn a_stream_stopped_at_its_first_step_is_restored() {
    let mut models = test_models();
    let mut stopped = Fed::new(0);
    stopped
        .stream
        .emb_window
        .extend(models.cold_history.iter().copied());
    stopped.stream.failed = true;
    let bytes = saved_bytes(&stopped.stream);

    let mut restored = Fed::new(0);
    let mut take = saved::Take::new(&bytes);
    restored.stream.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(saved_bytes(&restored.stream), bytes, "a second save");
    let audio = seeded_noise(45, 7 * CHUNK);
    for fed in [&mut stopped, &mut restored] {
        match fed.push(&mut models, &audio) {
            Err(OwwError::Failed) => {}
            other => panic!("a stopped stream: {other:?}"),
        }
        fed.reset(0);
    }
    assert_eq!(
        restored.push(&mut models, &audio).unwrap(),
        stopped.push(&mut models, &audio).unwrap()
    );

    let mut running = bytes.clone();
    *running.last_mut().unwrap() = 0;
    let mut fresh = OwwStream::new(1);
    let mut take = saved::Take::new(&running);
    assert_eq!(
        fresh.restore(&mut take),
        Err(saved::Refused::Value {
            what: "chunks processed"
        })
    );
    assert_eq!(take.left(), running.len(), "nothing consumed");
}
