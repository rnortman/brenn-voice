use std::sync::OnceLock;

use super::*;

/// Path of a file the test target supplies as data, from the variable its
/// `BUILD.bazel` names it in.
fn data_path(var: &str) -> String {
    std::env::var(var).unwrap_or_else(|_| panic!("{var} is set by the test target"))
}

/// The three graphs' bytes as the test target supplies them, read once per
/// process.
fn graph_bytes() -> &'static (Vec<u8>, Vec<u8>, Vec<u8>) {
    static GRAPHS: OnceLock<(Vec<u8>, Vec<u8>, Vec<u8>)> = OnceLock::new();
    GRAPHS.get_or_init(|| {
        let read = |var: &str| {
            let path = data_path(var);
            std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"))
        };
        (
            read("OWW_MELSPECTROGRAM"),
            read("OWW_EMBEDDING_MODEL"),
            read("OWW_HEY_JARVIS"),
        )
    })
}

/// The three graphs, by name.
fn graphs() -> OwwGraphs<'static> {
    let (melspectrogram, embedding, wake_head) = graph_bytes();
    OwwGraphs {
        melspectrogram,
        embedding,
        wake_head,
    }
}

fn test_models() -> OwwModels {
    OwwModels::from_bytes(&graphs()).expect("load the pinned openWakeWord graphs")
}

/// The 16 kHz mono S16 "Hey Jarvis" synthetic test phrase as PCM. The spec
/// asserts fail loudly on a mis-encoded fixture rather than scoring garbage.
///
/// Decoded once per process: the fixture feeds most of the wake tests, and
/// re-reading it per call is a file read inside every one of them.
fn wake_phrase_pcm() -> Vec<i16> {
    static CLIP: OnceLock<Vec<i16>> = OnceLock::new();
    CLIP.get_or_init(|| {
        let path = data_path("WAKE_PHRASE_WAV");
        let mut reader = hound::WavReader::open(&path).expect("open wake-phrase fixture");
        let spec = reader.spec();
        assert_eq!(spec.channels, 1, "fixture must be mono");
        assert_eq!(
            spec.sample_rate, OWW_SAMPLE_RATE_HZ,
            "fixture must be at the scorer's rate"
        );
        assert_eq!(spec.bits_per_sample, 16, "fixture must be S16");
        reader.samples::<i16>().map(|s| s.unwrap()).collect()
    })
    .clone()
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
                let score = models.run_wake(&emb_window).unwrap();
                best = Some(best.map_or(score, |b| b.max(score)));
            }
        }
    }
    best
}

/// Feed a whole clip through a fresh stream (push + flush)
/// and return the maximum score — the batch verdict, derived from streaming.
fn stream_max(models: &mut OwwModels, pcm: &[i16]) -> Option<f32> {
    let mut stream = OwwStream::new(0);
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
    let mut stream = OwwStream::new(0);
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
    let mut stream = OwwStream::new(0);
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
    let mut stream = OwwStream::new(0);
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

    let check_one_step = |stream: &mut OwwStream, models: &mut OwwModels| {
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
    let mut stream = OwwStream::new(0);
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
    let mut stream = OwwStream::new(0);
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
    let mut stream = OwwStream::new(0);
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
    let mut stream = OwwStream::new(0);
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
}

/// A sub-chunk feed computes one embedding on flush but cannot be wake-scored.
#[test]
fn sub_chunk_does_not_score() {
    let mut models = test_models();
    let mut stream = OwwStream::new(0);
    let pcm = seeded_noise(3, 100);
    assert_eq!(
        stream.push(&mut models, &pcm).unwrap(),
        PushReport::default(),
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
    assert_eq!(
        stream.push(&mut models, &[]).unwrap(),
        PushReport::default()
    );
}

/// Chunks feed identically whether delivered whole or split at ragged offsets:
/// the pending buffer stitches the split, so the scores match.
#[test]
fn split_pushes_match_single_push() {
    let mut models = test_models();
    let pcm = seeded_noise(5, 4 * CHUNK);

    let mut whole = OwwStream::new(0);
    let one_shot = whole.push(&mut models, &pcm).unwrap().scored;

    let mut split = OwwStream::new(0);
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

    let mut reused = OwwStream::new(0);
    let _ = reused.push(&mut models, &a).unwrap();
    reused.reset(0);
    let after_reset = reused.push(&mut models, &b).unwrap();

    let mut fresh = OwwStream::new(0);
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
    let mut stream = OwwStream::new(0);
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
    let mut stream = OwwStream::new(0);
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
    let mut stream = OwwStream::new(0);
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
    let mut stream = OwwStream::new(0);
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
    let mut stream = OwwStream::new(end - 6 * CHUNK as u64);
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

/// Bytes that are no graph, in each of the three slots in turn with the other
/// two real, are a load error naming that slot's graph.
#[test]
fn bytes_that_are_no_graph_are_a_load_error_naming_the_graph() {
    let not_a_graph: &[u8] = b"these bytes are not an ONNX graph";
    for graph in [
        OwwGraph::Melspectrogram,
        OwwGraph::Embedding,
        OwwGraph::WakeHead,
    ] {
        let mut slots = graphs();
        match graph {
            OwwGraph::Melspectrogram => slots.melspectrogram = not_a_graph,
            OwwGraph::Embedding => slots.embedding = not_a_graph,
            OwwGraph::WakeHead => slots.wake_head = not_a_graph,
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
    assert!(OwwError::NonFiniteScore.to_string().contains("non-finite"));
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

    let run = |stream: &mut OwwStream, models: &mut OwwModels| {
        let report = stream.push(models, &pcm).unwrap();
        let fire = report
            .scored
            .iter()
            .find_map(|sc| stream.arm(sc, 0.5))
            .expect("the test phrase fires");
        (report, fire)
    };

    let mut at_zero = OwwStream::new(0);
    let (zero, zero_fire) = run(&mut at_zero, &mut models);
    let mut offset = OwwStream::new(OFFSET);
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
    }
}

/// The threshold is `arm`'s, given per call: the same score fails one
/// threshold and passes another, and a fire starts the refractory whatever
/// threshold a later call is given.
#[test]
fn the_threshold_is_given_on_each_call() {
    let mut stream = OwwStream::new(0);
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
    let mut stream = OwwStream::new(0);
    assert_eq!(stream.flush(&mut models).unwrap(), PushReport::default());
    stream
        .push(&mut models, &seeded_noise(14, 2 * CHUNK))
        .unwrap();
    assert_eq!(stream.flush(&mut models).unwrap(), PushReport::default());
    assert_eq!(stream.chunks_processed(), 2, "and steps nothing");
}
