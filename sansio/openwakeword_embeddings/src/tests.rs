use std::sync::OnceLock;

use brenn_stage::{Pieces, Planar};
use oww_test_graphs::IDENTITY_OVER_A_WINDOW;

use super::*;

/// The stream key the tests' sources carry.
const KEY: StreamKey = StreamKey(7);

/// The span `[start, end)`.
fn span(start: u64, end: u64) -> Span {
    Span::new(start, end).expect("an ordered span")
}

/// Path of a file the test target supplies as data, from the variable its
/// `BUILD.bazel` names it in.
fn data_path(var: &str) -> String {
    std::env::var(var).unwrap_or_else(|_| panic!("{var} is set by the test target"))
}

/// The front's two pinned graphs' bytes, read once per process.
fn graphs() -> FrontGraphs<'static> {
    static GRAPHS: OnceLock<(Vec<u8>, Vec<u8>)> = OnceLock::new();
    let (melspectrogram, embedding) = GRAPHS.get_or_init(|| {
        let read = |var: &str| {
            let path = data_path(var);
            std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"))
        };
        (read("OWW_MELSPECTROGRAM"), read("OWW_EMBEDDING_MODEL"))
    });
    FrontGraphs {
        melspectrogram,
        embedding,
    }
}

fn test_front() -> OwwFront {
    OwwFront::from_bytes(&graphs()).expect("load the pinned openWakeWord front")
}

/// A front that loads and seeds and then fails in the embedding pass of every
/// chunk: its embedding session is swapped, after the seed is computed, for a
/// graph that does not take the mel window.
fn front_failing_at_every_chunk() -> OwwFront {
    let mut front = test_front();
    front.embedding = load_session(IDENTITY_OVER_A_WINDOW, FrontGraph::Embedding)
        .expect("the identity graph loads");
    front
}

/// Deterministic pseudo-random S16 noise (the LCG recurrence, no `rand`
/// dep). Unbounded: the raw extraction truncated to `i16`.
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

/// Embed `span` of `source` into a vector of messages.
fn embed_into(
    stream: &mut EmbeddingStream,
    front: &mut OwwFront,
    source: &(impl FrameSource<i16> + ?Sized),
    span: Span,
) -> Result<Vec<Message<Embedding>>, EmbeddingError> {
    let mut messages = Vec::new();
    stream.embed(front, source, span, &mut |m| messages.push(m))?;
    Ok(messages)
}

/// Embed `span` of `source`, returning the call's result and every message it
/// emitted, the result an error or not.
fn embed_keeping(
    stream: &mut EmbeddingStream,
    front: &mut OwwFront,
    source: &(impl FrameSource<i16> + ?Sized),
    span: Span,
) -> (Result<(), EmbeddingError>, Vec<Message<Embedding>>) {
    let mut messages = Vec::new();
    let result = stream.embed(front, source, span, &mut |m| messages.push(m));
    (result, messages)
}

/// Messages as their spans and their values' bits, for comparing to the bit.
fn bits(messages: &[Message<Embedding>]) -> Vec<(StreamKey, Span, Vec<u32>)> {
    messages
        .iter()
        .map(|m| {
            (
                m.stream,
                m.span,
                m.body.0.iter().map(|v| v.to_bits()).collect(),
            )
        })
        .collect()
}

/// A stream and the frame its next span starts at: each `push` embeds the
/// whole of a one-channel [`Planar`] over `pcm` from that frame.
#[derive(Clone)]
struct Fed {
    stream: EmbeddingStream,
    next: u64,
}

impl Fed {
    /// A fresh stream whose first span will start at `start`.
    fn new(start: u64) -> Fed {
        Fed {
            stream: EmbeddingStream::new(),
            next: start,
        }
    }

    fn push(
        &mut self,
        front: &mut OwwFront,
        pcm: &[i16],
    ) -> Result<Vec<Message<Embedding>>, EmbeddingError> {
        let channels = [pcm];
        let source = Planar::new(KEY, self.next, &channels).expect("a one-channel source");
        let held = source.held();
        let messages = embed_into(&mut self.stream, front, &source, held)?;
        self.next = held.end();
        Ok(messages)
    }

    fn flush(&mut self, front: &mut OwwFront) -> Result<Vec<Message<Embedding>>, EmbeddingError> {
        let mut messages = Vec::new();
        self.stream.flush(front, KEY, &mut |m| messages.push(m))?;
        Ok(messages)
    }

    /// A reset, the next span starting at `start`.
    fn reset(&mut self, start: u64) {
        self.stream.reset();
        self.next = start;
    }
}

/// The embedding a cold stream's first chunk must produce, re-derived from
/// the front: the mel pass over the chunk alone (no lookback yet) appended to
/// a [`MEL_COLD_FILL`] window, embedded once.
fn first_chunk_embedding(front: &mut OwwFront, pcm: &[i16]) -> [f32; EMB_DIM] {
    assert_eq!(pcm.len(), CHUNK, "the first step consumes one whole chunk");
    let mut mel_window: VecDeque<[f32; MEL_BINS]> =
        VecDeque::from(vec![[MEL_COLD_FILL; MEL_BINS]; EMB_WINDOW]);
    let samples: Vec<f32> = pcm.iter().map(|&s| f32::from(s)).collect();
    for frame in front.run_mel(&samples).unwrap() {
        mel_window.pop_front();
        mel_window.push_back(frame);
    }
    front.run_embedding(&mel_window).unwrap()
}

/// Pins the mel model's valid-framing geometry (`MEL_STFT_WINDOW`, hop): the
/// analytic [`mel_frame_count`] must equal the model's output for a spread of
/// lengths. Any model swap that changes the framing breaks here, before it can
/// corrupt the streaming frame accounting.
#[test]
fn mel_frame_count_matches_model() {
    let mut front = test_front();
    for n in [MEL_STFT_WINDOW, CHUNK, 2 * CHUNK, 3 * CHUNK, 25 * CHUNK] {
        let actual = front.run_mel(&vec![0.0; n]).unwrap().len();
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

/// The seed is a function of the graphs and the seed clip alone: two loads
/// produce the same one, so a heads component's starting point does not
/// depend on which `OwwFront` it happens to be handed.
#[test]
fn the_seed_is_deterministic() {
    let a = test_front();
    let b = test_front();
    assert_eq!(a.seed(), b.seed());
    assert!(
        a.seed().iter().flat_map(|e| e.0).any(|v| v != 0.0),
        "a seed of zeros would be a placeholder"
    );
}

/// The seed holds [`SEED_EMBEDDINGS`], 41, embeddings, the count of 76-frame
/// windows at stride 8 over the seed clip's 397 frames, and each is the
/// embedding of its window of the clip's one mel pass, oldest first.
#[test]
fn the_seed_holds_seed_embeddings() {
    assert_eq!(SEED_EMBEDDINGS, 41);
    assert_eq!(SEED_MEL_FRAMES, 397);
    assert_eq!(mel_frame_count(COLD_SEED_SAMPLES), SEED_MEL_FRAMES);

    let mut front = test_front();
    let clip: Vec<f32> = cold_seed_noise().iter().map(|&s| f32::from(s)).collect();
    let frames = front.run_mel(&clip).unwrap();
    assert_eq!(frames.len(), SEED_MEL_FRAMES);
    for i in [0, 25, SEED_EMBEDDINGS - 1] {
        let window: VecDeque<[f32; MEL_BINS]> = frames[i * EMB_STEP..i * EMB_STEP + EMB_WINDOW]
            .iter()
            .copied()
            .collect();
        let embedded = Embedding(front.run_embedding(&window).unwrap());
        assert_eq!(
            front.seed()[i],
            embedded,
            "seed embedding {i} is window {i} of the clip"
        );
    }
    assert_eq!(
        (SEED_EMBEDDINGS - 1) * EMB_STEP + EMB_WINDOW,
        SEED_MEL_FRAMES - 1,
        "the last window ends one frame short of the clip's last"
    );
}

/// How many windows of the seed clip's mel pass the seed takes, at the
/// boundaries of the arithmetic: every frame count that gives 41 windows
/// passes, and one that gives 40 or 42 — or none — is refused, naming the
/// frames it got and the 41 it needed rather than handing heads a seed of
/// another length.
#[test]
fn seed_window_arithmetic_holds_at_its_boundaries() {
    let fewest = EMB_WINDOW + (SEED_EMBEDDINGS - 1) * EMB_STEP;
    for frames in [fewest, SEED_MEL_FRAMES, fewest + EMB_STEP - 1] {
        check_seed_frames(frames).unwrap_or_else(|e| panic!("{frames} frames seed: {e}"));
    }
    for frames in [0, EMB_WINDOW - 1, EMB_WINDOW, fewest - 1, fewest + EMB_STEP] {
        match check_seed_frames(frames) {
            Err(EmbeddingError::Inference(msg)) => {
                assert!(
                    msg.contains(&format!("{frames} frames")),
                    "the refusal names the frames it got: {msg}"
                );
                assert!(
                    msg.contains(&format!("the seed is {SEED_EMBEDDINGS}")),
                    "and the number it needed: {msg}"
                );
            }
            other => panic!("{frames} frames cannot seed, got {other:?}"),
        }
    }
}

/// [`EMBEDDING_HEARD_FRAMES`] is 75 hops and one STFT window, 12 640 frames,
/// and the timing is a chunk less one frame of lag and ten chunks of context.
#[test]
fn the_figures_a_consumer_reads() {
    assert_eq!(EMBEDDING_HEARD_FRAMES, 12_640);
    assert_eq!(CHUNK_FRAMES, 1_280);
    assert_eq!(EMBEDDING_DIM, 96);
    assert_eq!(
        EMBEDDING_TIMING,
        Timing {
            lag: 1_279,
            context: 12_800
        }
    );
}

/// One message per whole chunk from the first chunk on, each stamped with the
/// source's stream and its chunk's span on the grid the anchor starts; the
/// first is the embedding the front gives that chunk over a cold mel window.
/// A partial chunk waits for the frames that complete it.
#[test]
fn one_message_per_chunk_from_the_first() {
    let mut front = test_front();
    let start = 5_000;
    let chunk = CHUNK_FRAMES;
    let pcm = seeded_noise(11, 3 * CHUNK + 700);
    let mut fed = Fed::new(start);

    assert_eq!(fed.push(&mut front, &pcm[..CHUNK - 1]).unwrap(), []);
    assert_eq!(fed.stream.chunks_processed(), 0, "a partial chunk waits");
    let first = fed.push(&mut front, &pcm[CHUNK - 1..CHUNK]).unwrap();
    assert_eq!(first.len(), 1, "the frame that completes the chunk");
    assert_eq!(first[0].stream, KEY);
    assert_eq!(first[0].span, span(start, start + chunk));
    let expected = first_chunk_embedding(&mut front, &pcm[..CHUNK]);
    assert!(expected.iter().any(|v| *v != 0.0));
    assert_eq!(first[0].body, Embedding(expected));

    let rest = fed.push(&mut front, &pcm[CHUNK..]).unwrap();
    assert_eq!(
        rest.iter().map(|m| m.span).collect::<Vec<_>>(),
        [
            span(start + chunk, start + 2 * chunk),
            span(start + 2 * chunk, start + 3 * chunk)
        ]
    );
    assert!(rest.iter().all(|m| m.stream == KEY));
    assert_ne!(rest[0].body, rest[1].body);
    assert_eq!(fed.stream.chunks_processed(), 3, "700 frames wait");
}

/// Chunks are delivered identically whether whole or split at ragged
/// offsets, through a source in pieces of at most seven frames, over spans
/// that cut chunks anywhere: the same messages to the bit.
#[test]
fn split_spans_and_small_pieces_give_the_same_embeddings() {
    let mut front = test_front();
    let pcm = seeded_noise(21, 8 * CHUNK + 50);
    let channels = [pcm.as_slice()];
    let whole = Planar::new(KEY, 500, &channels).unwrap();
    let held = whole.held();

    let expected = embed_into(&mut EmbeddingStream::new(), &mut front, &whole, held).unwrap();
    assert_eq!(expected.len(), 8, "one message per whole chunk");

    let mut split = Fed::new(500);
    let mut got = Vec::new();
    for part in pcm.chunks(700) {
        got.extend(split.push(&mut front, part).unwrap());
    }
    assert_eq!(bits(&got), bits(&expected), "split at 700 frames");

    let pieces = Pieces::new(Planar::new(KEY, 500, &channels).unwrap(), 7);
    let mut stream = EmbeddingStream::new();
    let mut got = Vec::new();
    let mut start = held.start();
    while start < held.end() {
        let end = (start + 999).min(held.end());
        got.extend(embed_into(&mut stream, &mut front, &pieces, span(start, end)).unwrap());
        start = end;
    }
    assert_eq!(bits(&got), bits(&expected), "pieces of seven frames");
}

/// A clone taken with part of a chunk buffered continues exactly as the
/// original: the same messages, to the bit.
#[test]
fn a_clone_taken_mid_chunk_continues_as_the_original() {
    let mut front = test_front();
    let pcm = seeded_noise(20, 9 * CHUNK + 300);
    let cut = 3 * CHUNK + 500;
    let mut original = Fed::new(40_000);
    original.push(&mut front, &pcm[..cut]).unwrap();
    let mut clone = original.clone();

    let a = original.push(&mut front, &pcm[cut..]).unwrap();
    let b = clone.push(&mut front, &pcm[cut..]).unwrap();
    assert!(!a.is_empty(), "the rest embeds");
    assert_eq!(bits(&a), bits(&b));
}

/// `reset` returns the stream to cold-start: a reused stream re-anchored at
/// the same frame gives what a fresh one does, and drops the partial chunk it
/// buffered, so the next chunk is counted from the re-anchor.
#[test]
fn reset_restores_cold_start() {
    let mut front = test_front();
    let b = seeded_noise(2, 3 * CHUNK);

    let mut reused = Fed::new(0);
    reused
        .push(&mut front, &seeded_noise(1, 2 * CHUNK + 700))
        .unwrap();
    reused.reset(0);
    let after_reset = reused.push(&mut front, &b).unwrap();
    let fresh = Fed::new(0).push(&mut front, &b).unwrap();
    assert_eq!(bits(&after_reset), bits(&fresh));
    assert_eq!(
        after_reset.len(),
        3,
        "the stale 700 frames complete nothing"
    );
}

/// A source of two channels, a span that does not continue and a source that
/// does not hold the span are each refused with their own error, emit
/// nothing, and leave the stream embedding exactly as a clone taken before
/// them.
#[test]
fn refused_spans_change_nothing() {
    let mut front = test_front();
    let mut fed = Fed::new(1_000);
    fed.push(&mut front, &seeded_noise(23, 2 * CHUNK + 100))
        .unwrap();
    let next = fed.next;
    let mut before = fed.clone();
    let audio = seeded_noise(24, 6 * CHUNK);

    let one = [audio.as_slice()];
    let two = [audio.as_slice(), audio.as_slice()];
    let stereo = Planar::new(KEY, next, &two).unwrap();
    let late = Planar::new(KEY, next + 1, &one).unwrap();
    let short = Planar::new(KEY, next, &one).unwrap();
    let past = span(next, next + 6 * CHUNK_FRAMES + 1);

    match embed_into(&mut fed.stream, &mut front, &stereo, stereo.held()) {
        Err(EmbeddingError::Channels { got: 2 }) => {}
        other => panic!("two channels: {other:?}"),
    }
    match embed_into(&mut fed.stream, &mut front, &late, late.held()) {
        Err(EmbeddingError::Span(SpanError::NotContinuous { expected, got })) => {
            assert_eq!((expected, got), (next, next + 1));
        }
        other => panic!("a span that does not continue: {other:?}"),
    }
    match embed_into(&mut fed.stream, &mut front, &short, past) {
        Err(EmbeddingError::Span(SpanError::NotHeld { asked, held })) => {
            assert_eq!((asked, held), (past, short.held()));
        }
        other => panic!("a span not held: {other:?}"),
    }
    assert_eq!(
        fed.stream.chunks_processed(),
        before.stream.chunks_processed()
    );

    let a = fed.push(&mut front, &audio).unwrap();
    let b = before.push(&mut front, &audio).unwrap();
    assert!(!a.is_empty(), "the stream goes on embedding");
    assert_eq!(bits(&a), bits(&b), "as the clone taken before the refusals");
}

/// Inputs with two faults at once are refused with the first fault in the
/// documented order, and a span of no frames is accepted before any check.
#[test]
fn refusals_come_in_the_documented_order() {
    let mut front = test_front();
    let audio = seeded_noise(31, 7 * CHUNK + 100);
    let one = [audio.as_slice()];
    let two = [audio.as_slice(), audio.as_slice()];

    // Not continuous and not held: `SpanError::NotContinuous`.
    let mut fed = Fed::new(0);
    fed.push(&mut front, &audio[..CHUNK + 10]).unwrap();
    let next = fed.next;
    let late = Planar::new(KEY, next + 1, &one).unwrap();
    let past = span(next + 1, late.held().end() + 1);
    match embed_into(&mut fed.stream, &mut front, &late, past) {
        Err(EmbeddingError::Span(SpanError::NotContinuous { expected, got })) => {
            assert_eq!((expected, got), (next, next + 1));
        }
        other => panic!("not continuous and not held: {other:?}"),
    }

    // Two channels and not continuous: `Channels`.
    let late_stereo = Planar::new(KEY, next + 1, &two).unwrap();
    match embed_into(
        &mut fed.stream,
        &mut front,
        &late_stereo,
        late_stereo.held(),
    ) {
        Err(EmbeddingError::Channels { got: 2 }) => {}
        other => panic!("two channels and not continuous: {other:?}"),
    }

    // An empty span on a two-channel source at a start that does not continue.
    let empty = span(next + 1, next + 1);
    assert_eq!(
        embed_into(&mut fed.stream, &mut front, &late_stereo, empty).unwrap(),
        []
    );
    assert_eq!(fed.stream.chunks_processed(), 1, "and steps nothing");

    // Ended and two channels: `Ended`.
    let mut ended = Fed::new(0);
    ended.push(&mut front, &audio[..CHUNK + 10]).unwrap();
    ended.flush(&mut front).unwrap();
    let stereo = Planar::new(KEY, ended.next, &two).unwrap();
    match embed_into(&mut ended.stream, &mut front, &stereo, stereo.held()) {
        Err(EmbeddingError::Ended) => {}
        other => panic!("ended and two channels: {other:?}"),
    }

    // Stopped by a failure and two channels: `Failed`.
    let mut failing = front_failing_at_every_chunk();
    let mut stopped = Fed::new(0);
    match stopped.push(&mut failing, &audio[..CHUNK]) {
        Err(EmbeddingError::Inference(_)) => {}
        other => panic!("the embedding pass fails: {other:?}"),
    }
    let stereo = Planar::new(KEY, CHUNK_FRAMES, &two).unwrap();
    match embed_into(&mut stopped.stream, &mut failing, &stereo, stereo.held()) {
        Err(EmbeddingError::Failed) => {}
        other => panic!("stopped and two channels: {other:?}"),
    }

    // Ended and stopped, by a padded flush whose chunk fails: `Ended`.
    let mut both = Fed::new(0);
    both.push(&mut failing, &audio[..100]).unwrap();
    match both.flush(&mut failing) {
        Err(EmbeddingError::Inference(_)) => {}
        other => panic!("the padded chunk fails: {other:?}"),
    }
    match both.flush(&mut failing) {
        Err(EmbeddingError::Ended) => {}
        other => panic!("ended and stopped: {other:?}"),
    }
}

/// An inference failure part-way through a span returns that error, keeps the
/// messages already emitted, and stops the stream: a span that continues and
/// a `flush` are refused with `Failed`, an empty span is accepted, and after
/// `reset` the stream embeds again from cold.
#[test]
fn an_inference_failure_stops_the_stream_until_reset() {
    let mut front = test_front();
    let start = 3_000;
    let chunk = CHUNK_FRAMES;
    let audio = seeded_noise(30, 4 * CHUNK + 100);
    let channels = [audio.as_slice()];
    let source = Planar::new(KEY, start, &channels).unwrap();

    let mut stream = EmbeddingStream::new();
    let (result, emitted) = embed_keeping(
        &mut stream,
        &mut front,
        &source,
        span(start, start + 2 * chunk),
    );
    result.unwrap();
    assert_eq!(emitted.len(), 2);

    // The same front with its embedding pass broken from here on.
    let mut failing = front_failing_at_every_chunk();
    let (result, emitted) = embed_keeping(
        &mut stream,
        &mut failing,
        &source,
        span(start + 2 * chunk, start + 3 * chunk),
    );
    match result {
        Err(EmbeddingError::Inference(msg)) => {
            assert!(msg.starts_with("embedding: "), "{msg}");
        }
        other => panic!("the embedding pass fails: {other:?}"),
    }
    assert!(emitted.is_empty(), "the chunk it failed on says nothing");

    let rest = span(start + 3 * chunk, source.held().end());
    let (result, emitted) = embed_keeping(&mut stream, &mut front, &source, rest);
    match result {
        Err(EmbeddingError::Failed) => {}
        other => panic!("a span that continues after the failure: {other:?}"),
    }
    assert!(emitted.is_empty());
    let mut flushed = Vec::new();
    match stream.flush(&mut front, KEY, &mut |m| flushed.push(m)) {
        Err(EmbeddingError::Failed) => {}
        other => panic!("a flush after the failure: {other:?}"),
    }
    assert!(flushed.is_empty());
    let empty = span(rest.start(), rest.start());
    assert_eq!(
        embed_into(&mut stream, &mut front, &source, empty).unwrap(),
        []
    );

    stream.reset();
    let again = span(start, start + 2 * chunk);
    let after = embed_into(&mut stream, &mut front, &source, again).unwrap();
    let fresh = embed_into(&mut EmbeddingStream::new(), &mut front, &source, again).unwrap();
    assert_eq!(after.len(), 2, "after reset the stream runs again");
    assert_eq!(bits(&after), bits(&fresh), "from cold");
}

/// A `flush` that embeds a padded chunk ends the stream: its message's span
/// ends past the audio given; a span that is not empty and a second `flush`
/// are refused until `reset`; an empty span is accepted and emits nothing;
/// after `reset` the stream embeds again.
#[test]
fn a_padded_flush_ends_the_stream_until_reset() {
    let mut front = test_front();
    let mut fed = Fed::new(0);
    let pushed = fed
        .push(&mut front, &seeded_noise(25, 7 * CHUNK + 100))
        .unwrap();
    assert_eq!(pushed.len(), 7);
    let flushed = fed.flush(&mut front).unwrap();
    assert_eq!(
        flushed.iter().map(|m| m.span).collect::<Vec<_>>(),
        [span(7 * CHUNK_FRAMES, 8 * CHUNK_FRAMES)],
        "the padded chunk's span ends past the {} frames given",
        7 * CHUNK + 100
    );
    assert_eq!(flushed[0].stream, KEY);

    match fed.push(&mut front, &seeded_noise(26, CHUNK)) {
        Err(EmbeddingError::Ended) => {}
        other => panic!("embedding after a padded flush: {other:?}"),
    }
    match fed.flush(&mut front) {
        Err(EmbeddingError::Ended) => {}
        other => panic!("a second flush: {other:?}"),
    }
    assert_eq!(fed.push(&mut front, &[]).unwrap(), []);

    fed.reset(0);
    let again = fed.push(&mut front, &seeded_noise(27, 2 * CHUNK)).unwrap();
    assert_eq!(again.len(), 2, "after reset the stream embeds again");
}

/// `flush` with nothing waiting, on a stream that has not ended, emits
/// nothing and leaves the stream embedding exactly as a clone taken before
/// it: a fresh stream, and one whose pushes ended on a chunk boundary.
#[test]
fn a_flush_with_nothing_waiting_changes_nothing() {
    let mut front = test_front();
    let mut fed = Fed::new(0);
    assert_eq!(fed.flush(&mut front).unwrap(), []);
    fed.push(&mut front, &seeded_noise(28, 2 * CHUNK)).unwrap();
    let mut before = fed.clone();
    assert_eq!(fed.flush(&mut front).unwrap(), []);
    assert_eq!(fed.stream.chunks_processed(), 2, "and steps nothing");

    let audio = seeded_noise(29, 5 * CHUNK);
    let a = fed.push(&mut front, &audio).unwrap();
    let b = before.push(&mut front, &audio).unwrap();
    assert_eq!(a.len(), 5);
    assert_eq!(bits(&a), bits(&b));
}

/// [`EMBEDDING_TIMING`]'s context, held: a stream anchored the context before
/// a chunk, on the same chunk grid, gives that chunk's embedding and every
/// later one bit for bit as a stream anchored much earlier does. The later
/// stream's ninth chunk differs, so the comparison is not of two streams that
/// agree everywhere.
#[test]
fn a_stream_anchored_the_context_before_a_chunk_embeds_it_as_an_earlier_one() {
    let mut front = test_front();
    let chunk = CHUNK_FRAMES;
    let pcm = seeded_noise(32, 40 * CHUNK);
    let channels = [pcm.as_slice()];
    let first = 100 * chunk;
    let source = Planar::new(KEY, first, &channels).unwrap();

    // The chunk whose embedding is held, 30th of the audio.
    let held_chunk_start = first + 29 * chunk;
    let late_start = held_chunk_start - EMBEDDING_TIMING.context;

    let embeddings = |start: u64, front: &mut OwwFront| {
        let all = span(start, source.held().end());
        bits(&embed_into(&mut EmbeddingStream::new(), front, &source, all).unwrap())
    };
    let early = embeddings(first, &mut front);
    let late = embeddings(late_start, &mut front);

    let from = |list: &[(StreamKey, Span, Vec<u32>)], at: u64| {
        list.iter()
            .filter(|(_, s, _)| s.start() >= at)
            .cloned()
            .collect::<Vec<_>>()
    };
    let compared = from(&late, held_chunk_start);
    assert_eq!(compared.len(), 11, "every chunk from the held one on");
    assert_eq!(compared, from(&early, held_chunk_start));

    // The later stream's ninth chunk, whose mel window still holds a frame of
    // the cold fill.
    let ninth = |list: &[(StreamKey, Span, Vec<u32>)]| {
        list.iter()
            .find(|(_, s, _)| s.start() == late_start + 8 * chunk)
            .cloned()
            .expect("both streams embed the later stream's ninth chunk")
    };
    assert_ne!(
        ninth(&late),
        ninth(&early),
        "the later stream's ninth chunk still reads its start"
    );
}

/// The bytes of `stream`'s save.
fn saved_bytes(stream: &EmbeddingStream) -> Vec<u8> {
    let mut out = Vec::new();
    stream.save(&mut saved::Put::new(&mut out));
    out
}

/// A stream saved with part of a chunk pending, restored into a stream made
/// fresh, continues to the original's embeddings to the bit, flushes as it
/// does, and saves again to the first save's bytes.
#[test]
fn a_restored_stream_continues_exactly_as_the_saved_one() {
    let mut front = test_front();
    let pcm = seeded_noise(43, 14 * CHUNK + 900);
    let cut = 6 * CHUNK + 300;
    let (first, rest) = pcm.split_at(cut);

    let mut original = Fed::new(2_000);
    original.push(&mut front, first).unwrap();
    let bytes = saved_bytes(&original.stream);

    let mut restored = Fed {
        stream: EmbeddingStream::new(),
        next: original.next,
    };
    let mut take = saved::Take::new(&bytes);
    restored.stream.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(saved_bytes(&restored.stream), bytes, "a second save");

    let a = original.push(&mut front, rest).unwrap();
    let b = restored.push(&mut front, rest).unwrap();
    assert_eq!(a.len(), 8);
    assert_eq!(bits(&a), bits(&b));
    assert_eq!(
        bits(&original.flush(&mut front).unwrap()),
        bits(&restored.flush(&mut front).unwrap())
    );
}

/// A wrong mark, truncated bytes, a lookback that is neither empty nor whole
/// and a pending count of a whole chunk are each refused, consume nothing,
/// and leave a stream that embeds as if not asked.
#[test]
fn a_refused_restore_changes_nothing() {
    let mut front = test_front();
    let audio = seeded_noise(44, 9 * CHUNK + 500);
    let (first, rest) = audio.split_at(7 * CHUNK + 200);
    let mut reference = Fed::new(0);
    reference.push(&mut front, first).unwrap();
    let expected = reference.clone().push(&mut front, rest).unwrap();

    let good = saved_bytes(&reference.stream);
    let mut wrong_mark = good.clone();
    wrong_mark[0] ^= 1;
    let short = good[..good.len() - 1].to_vec();
    let mut part_lookback = Vec::new();
    {
        let mut put = saved::Put::new(&mut part_lookback);
        put.mark(EMBEDDING_MARK);
        put.usize(MEL_LOOKBACK_SAMPLES - 1);
    }
    let mut whole_chunk = Vec::new();
    {
        let mut put = saved::Put::new(&mut whole_chunk);
        put.mark(EMBEDDING_MARK);
        put.usize(0);
        put.usize(CHUNK);
    }

    let cases: [(&[u8], saved::Refused); 4] = [
        (
            &wrong_mark,
            saved::Refused::Mark {
                expected: EMBEDDING_MARK,
                found: EMBEDDING_MARK ^ 1,
            },
        ),
        (&short, saved::Refused::Short { wanted: 1, left: 0 }),
        (
            &part_lookback,
            saved::Refused::Value {
                what: "lookback length",
            },
        ),
        (
            &whole_chunk,
            saved::Refused::Value {
                what: "pending count",
            },
        ),
    ];
    let mut fed = reference.clone();
    for (bytes, refused) in cases {
        let mut take = saved::Take::new(bytes);
        assert_eq!(fed.stream.restore(&mut take), Err(refused));
        assert_eq!(take.left(), bytes.len(), "nothing consumed");
        assert_eq!(saved_bytes(&fed.stream), good);
    }
    assert_eq!(bits(&fed.push(&mut front, rest).unwrap()), bits(&expected));
}

/// Bytes that are no graph, in each slot in turn with the other real, are a
/// load error naming that slot's graph.
#[test]
fn bytes_that_are_no_graph_are_a_load_error_naming_the_graph() {
    let not_a_graph: &[u8] = b"these bytes are not an ONNX graph";
    for graph in [FrontGraph::Melspectrogram, FrontGraph::Embedding] {
        let mut slots = graphs();
        match graph {
            FrontGraph::Melspectrogram => slots.melspectrogram = not_a_graph,
            FrontGraph::Embedding => slots.embedding = not_a_graph,
        }
        match OwwFront::from_bytes(&slots) {
            Err(EmbeddingError::Load { graph: named, .. }) => {
                assert_eq!(named, graph, "the error names the graph that did not load")
            }
            Err(other) => panic!("{graph}: expected a load error, got {other:?}"),
            Ok(_) => panic!("{graph}: bytes that are no graph loaded"),
        }
    }
}

/// An embedding graph that does not take the mel window fails the seed, as
/// `Inference`, and no front is returned.
#[test]
fn an_embedding_graph_that_does_not_take_the_window_fails_at_load() {
    let slots = FrontGraphs {
        embedding: IDENTITY_OVER_A_WINDOW,
        ..graphs()
    };
    match OwwFront::from_bytes(&slots) {
        Err(EmbeddingError::Inference(msg)) => assert!(msg.starts_with("embedding: "), "{msg}"),
        Err(other) => panic!("expected an inference error, got {other:?}"),
        Ok(_) => panic!("a front over a graph that takes no mel window loaded"),
    }
}

#[test]
fn embedding_error_display_names_the_cause() {
    let load = EmbeddingError::Load {
        graph: FrontGraph::Melspectrogram,
        detail: "no such graph".to_string(),
    };
    assert!(load.to_string().contains("melspectrogram"));
    assert!(load.to_string().contains("no such graph"));
    assert!(
        EmbeddingError::Load {
            graph: FrontGraph::Embedding,
            detail: String::new()
        }
        .to_string()
        .contains("embedding graph")
    );
    assert!(
        EmbeddingError::Inference("session run".to_string())
            .to_string()
            .contains("session run")
    );
    let channels = EmbeddingError::Channels { got: 3 }.to_string();
    assert!(channels.contains('3'), "{channels}");
    assert!(EmbeddingError::Failed.to_string().contains("reset"));
    assert!(EmbeddingError::Ended.to_string().contains("reset"));
}
