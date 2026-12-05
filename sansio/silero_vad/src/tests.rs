use brenn_stage::Planar;
use utterance_capture::Figures;

use super::*;

/// The stream every test source is of.
const KEY: StreamKey = StreamKey(7);

/// The committed 16 kHz mono 16-bit synthetic speech clips,
/// `testdata/wake-phrase.wav` and `testdata/command-phrase.wav`.
const WAKE_PHRASE_WAV: &[u8] = include_bytes!("../testdata/wake-phrase.wav");
const COMMAND_PHRASE_WAV: &[u8] = include_bytes!("../testdata/command-phrase.wav");

/// The clips' voiced spans, frames from the first whole chunk to the last that
/// is not digital silence, as `testdata/README.md` states them.
const WAKE_VOICED: std::ops::Range<usize> = 0..14_336;
const COMMAND_VOICED: std::ops::Range<usize> = 0..17_408;

/// The least length of the running speech the context is measured on.
const RUNNING_SPEECH_FRAMES: usize = 160_000;

/// The band of the reference's probabilities in which the context promises
/// nothing: a chunk the reference scores strictly between these two.
const BAND: (f32, f32) = (0.2, 0.8);

/// How far a cold stream's probability may differ from the reference's,
/// outside the band, past the context.
const CONTEXT_TOLERANCE: f32 = 0.3;

/// Chunks that must follow a cold stream's context for it to be started.
const COMPARED_AT_LEAST: usize = 32;

/// The identity of the committed graph: the sha256 and byte count
/// `model/README.md` records for the upstream commit these bytes were
/// fetched at.
const GRAPH_SHA256: &str = "1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3";
const GRAPH_BYTES: usize = 2_327_524;

/// The onset predicate the speech tests hold the model to:
/// `Figures::PORTED`'s onset threshold, and its onset length in whole chunks.
fn onset_predicate() -> (f32, usize) {
    let figures = Figures::PORTED;
    assert_eq!(
        figures.onset_frames % SILERO_CHUNK as u64,
        0,
        "the ported onset length is whole chunks"
    );
    (
        figures.onset,
        (figures.onset_frames / SILERO_CHUNK as u64) as usize,
    )
}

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
        GRAPH.len(),
        GRAPH_BYTES,
        "the committed graph is {} bytes, not the pinned {GRAPH_BYTES}: {REMEDY}",
        GRAPH.len()
    );
    let hex: String = Sha256::digest(GRAPH)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        hex, GRAPH_SHA256,
        "the committed graph hashes {hex}: {REMEDY}"
    );
}

/// The embedded graph loads into a model that scores.
#[test]
fn the_embedded_graph_loads() {
    let mut model = SileroModel::from_bytes(GRAPH).expect("load the embedded graph");
    let mut fed = Fed::new(0);
    let said = fed.feed(&mut model, &tone(1)).unwrap();
    assert_eq!(said.len(), 1);
}

fn test_model() -> SileroModel {
    SileroModel::from_bytes(GRAPH).expect("load committed silero model")
}

/// A clip as PCM. The format assertions fail loudly on a mis-encoded fixture
/// rather than scoring garbage.
fn clip_pcm(wav: &[u8]) -> Vec<i16> {
    let mut reader = hound::WavReader::new(wav).expect("parse the fixture");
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

/// A stage fed contiguous spans of one stream, from a frame it is told.
#[derive(Clone)]
struct Fed {
    vad: SileroVad,
    next: u64,
}

impl Fed {
    /// A fresh stage whose first span will start at `start`.
    fn new(start: u64) -> Fed {
        Fed {
            vad: SileroVad::new(),
            next: start,
        }
    }

    /// Score `pcm` as the next frames, in one span; return what was said.
    fn feed(
        &mut self,
        model: &mut SileroModel,
        pcm: &[i16],
    ) -> Result<Vec<Message<SpeechProbability>>, SileroError> {
        let channels = [pcm];
        let source = Planar::new(KEY, self.next, &channels).expect("a one-channel source");
        let held = source.held();
        let mut said = Vec::new();
        self.vad
            .score(model, &source, held, &mut |m| said.push(m))?;
        self.next = held.end();
        Ok(said)
    }

    /// Score `pcm` as the next frames, in spans of at most `cut` frames.
    fn feed_cut(
        &mut self,
        model: &mut SileroModel,
        pcm: &[i16],
        cut: usize,
    ) -> Vec<Message<SpeechProbability>> {
        pcm.chunks(cut)
            .flat_map(|piece| self.feed(model, piece).expect("score a piece"))
            .collect()
    }
}

fn probabilities(said: &[Message<SpeechProbability>]) -> Vec<f32> {
    said.iter().map(|m| m.body.p).collect()
}

/// Round-trip pins the model's I/O contract against the committed file:
/// `score` says one message per chunk, each a finite probability in `[0, 1]`,
/// and advances the recurrent state (a shape or name mismatch surfaces here
/// as a load/inference error, not a silent wrong answer).
#[test]
fn push_returns_probability_and_advances_state() {
    let mut model = test_model();
    let mut fed = Fed::new(0);
    let before = fed.vad.state.clone();
    let said = fed.feed(&mut model, &tone(10)).unwrap();
    assert_eq!(said.len(), 10, "one message per chunk");
    for p in probabilities(&said) {
        assert!(p.is_finite(), "P(speech) must be finite, got {p}");
        assert!((0.0..=1.0).contains(&p), "P(speech) {p} out of range");
    }
    assert_ne!(fed.vad.state, before, "recurrent state must advance");
}

/// Silence classifies well below any reasonable onset threshold — the model
/// is doing real speech discrimination, not returning a constant.
#[test]
fn silence_scores_low() {
    let mut model = test_model();
    let mut fed = Fed::new(0);
    let said = fed
        .feed(&mut model, &vec![0_i16; 10 * SILERO_CHUNK])
        .unwrap();
    let last = said.last().expect("ten chunks say ten messages").body.p;
    assert!(last < 0.5, "digital silence should score low, got {last}");
}

/// Assert that `pcm` holds a run of `onset_chunks` consecutive chunks at or
/// above `thresh`, scored from a cold start.
fn assert_onsets(pcm: &[i16], what: &str) {
    let (thresh, onset_chunks) = onset_predicate();
    let mut model = test_model();
    let mut fed = Fed::new(0);
    // Whole chunks only; the clip's sub-chunk tail stays pending.
    let scores = probabilities(&fed.feed(&mut model, pcm).unwrap());

    let max = scores.iter().copied().fold(f32::MIN, f32::max);
    assert!(
        max >= thresh,
        "{what} must reach the onset threshold: max P {max} < {thresh}\nscores: {scores:?}"
    );

    let run = scores
        .split(|&p| p < thresh)
        .map(<[f32]>::len)
        .max()
        .unwrap_or(0);
    assert!(
        run >= onset_chunks,
        "{what} must hold above the onset threshold for {onset_chunks} consecutive \
         chunks (the onset predicate); longest run was {run}\n\
         scores: {scores:?}"
    );
}

/// Speech scores high, and not only once: the onset predicate is not "P
/// peaks above threshold once" but "`onset_chunks` consecutive chunks clear
/// `onset_thresh`", so that is what this asserts — a model-file swap or a
/// preprocessing regression (the `/32_768.0` normalization in `push`) fails
/// here rather than as speech that is never detected. Paired with
/// `silence_scores_low`, the two pin the discrimination in both directions.
#[test]
fn speech_scores_high_enough_to_onset() {
    assert_onsets(&clip_pcm(WAKE_PHRASE_WAV), "the wake phrase");
}

/// The command clip onsets by the ported rule too.
#[test]
fn the_command_phrase_onsets() {
    assert_onsets(&clip_pcm(COMMAND_PHRASE_WAV), "the command phrase");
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
    let mut fed = Fed::new(0);
    let audio = tone(2);
    let (first, second) = audio.split_at(SILERO_CHUNK);
    assert_ne!(
        normalized_tail(first),
        normalized_tail(second),
        "the two tails must differ, or tracking cannot be observed"
    );

    fed.feed(&mut model, first).unwrap();
    assert_eq!(
        fed.vad.context,
        normalized_tail(first),
        "context is the chunk's trailing {SILERO_CONTEXT} samples, normalized"
    );

    fed.feed(&mut model, second).unwrap();
    assert_eq!(
        fed.vad.context,
        normalized_tail(second),
        "and tracks the latest chunk rather than sticking at the first"
    );
}

/// `reset` returns the recurrent state *and* the carried context to
/// cold-start, so a reused stage scores a stream bit-identically to a fresh
/// one — neither the state nor the previous chunk's tail bleeds across a
/// discontinuity. The priming feed is non-silent so both would differ from
/// zeros if either were left behind.
#[test]
fn reset_restores_cold_start() {
    let mut model = test_model();
    let a = tone(3);
    let b = tone(4);

    let mut reused = Fed::new(0);
    reused.feed(&mut model, &a).unwrap();
    assert_ne!(
        reused.vad.context,
        vec![0.0; SILERO_CONTEXT],
        "priming must leave a non-zero context, or this test proves nothing"
    );
    reused.vad.reset();
    let reused_scores = probabilities(&reused.feed(&mut model, &b).unwrap());

    let mut fresh = Fed::new(0);
    let fresh_scores = probabilities(&fresh.feed(&mut model, &b).unwrap());
    assert_eq!(reused_scores, fresh_scores, "reset must clear all state");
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

/// Every message is stamped with the source's stream and its chunk's span,
/// on a grid anchored at the first span's start, and the same frames cut
/// into spans of different lengths say the same messages.
#[test]
fn messages_are_stamped_on_the_anchored_grid_whatever_the_cut() {
    let mut model = test_model();
    let start = 1_000;
    let mut pcm = clip_pcm(WAKE_PHRASE_WAV);
    pcm.truncate(5 * SILERO_CHUNK + 100);

    let whole = Fed::new(start).feed_cut(&mut model, &pcm, pcm.len());
    assert_eq!(whole.len(), 5);
    for (k, m) in whole.iter().enumerate() {
        assert_eq!(m.stream, KEY);
        let chunk_start = start + (k * SILERO_CHUNK) as u64;
        assert_eq!(
            m.span,
            Span::new(chunk_start, chunk_start + SILERO_CHUNK as u64).unwrap()
        );
    }
    for cut in [1, 511, 512, 1_300] {
        assert_eq!(
            Fed::new(start).feed_cut(&mut model, &pcm, cut),
            whole,
            "spans of {cut} frames"
        );
    }
}

/// A span that completes no chunk says nothing; the next completes it.
#[test]
fn a_span_short_of_a_chunk_says_nothing_until_the_next_completes_it() {
    let mut model = test_model();
    let audio = tone(1);
    let mut fed = Fed::new(40);
    assert!(fed.feed(&mut model, &audio[..300]).unwrap().is_empty());
    let said = fed.feed(&mut model, &audio[300..]).unwrap();
    assert_eq!(said.len(), 1);
    assert_eq!(
        said[0].span,
        Span::new(40, 40 + SILERO_CHUNK as u64).unwrap()
    );

    let mut whole = Fed::new(40);
    assert_eq!(said, whole.feed(&mut model, &audio).unwrap());
}

/// Each refusal changes nothing: the span that does continue then says what
/// it would have said. After `reset` any span is taken and the grid is
/// anchored anew.
#[test]
fn refusals_change_nothing_and_reset_reanchors() {
    let mut model = test_model();
    let audio = tone(4);
    let (first, rest) = audio.split_at(SILERO_CHUNK + 100);

    let mut reference = Fed::new(0);
    reference.feed(&mut model, first).unwrap();
    let expected = reference.clone().feed(&mut model, rest).unwrap();

    let mut fed = Fed::new(0);
    fed.feed(&mut model, first).unwrap();
    let next = fed.next;
    let mut said = Vec::new();

    let two = [rest, rest];
    let stereo = Planar::new(KEY, next, &two).unwrap();
    match fed
        .vad
        .score(&mut model, &stereo, stereo.held(), &mut |m| said.push(m))
    {
        Err(SileroError::Channels { got: 2 }) => {}
        other => panic!("expected a channel refusal, got {other:?}"),
    }

    let one = [rest];
    let late = Planar::new(KEY, next + 1, &one).unwrap();
    match fed
        .vad
        .score(&mut model, &late, late.held(), &mut |m| said.push(m))
    {
        Err(SileroError::Span(SpanError::NotContinuous { .. })) => {}
        other => panic!("expected a continuity refusal, got {other:?}"),
    }

    let held = Planar::new(KEY, next, &one).unwrap();
    let beyond = Span::new(next, held.held().end() + 1).unwrap();
    match fed
        .vad
        .score(&mut model, &held, beyond, &mut |m| said.push(m))
    {
        Err(SileroError::Span(SpanError::NotHeld { .. })) => {}
        other => panic!("expected a held refusal, got {other:?}"),
    }
    assert!(said.is_empty(), "a refusal says nothing");

    assert_eq!(fed.clone().feed(&mut model, rest).unwrap(), expected);

    fed.vad.reset();
    fed.next = 90_000;
    let anew = fed.feed(&mut model, &audio).unwrap();
    let mut fresh = Fed::new(90_000);
    assert_eq!(anew, fresh.feed(&mut model, &audio).unwrap());
    assert_eq!(
        anew[0].span,
        Span::new(90_000, 90_000 + SILERO_CHUNK as u64).unwrap()
    );
}

/// A clone taken part-way through a chunk continues to the same messages as
/// the original.
#[test]
fn a_clone_taken_mid_chunk_continues_as_the_original() {
    let mut model = test_model();
    let pcm = clip_pcm(WAKE_PHRASE_WAV);
    let (first, rest) = pcm.split_at(3 * SILERO_CHUNK + 200);
    let mut original = Fed::new(0);
    original.feed(&mut model, first).unwrap();
    let mut clone = original.clone();
    assert_eq!(
        clone.feed(&mut model, rest).unwrap(),
        original.feed(&mut model, rest).unwrap()
    );
}

/// The bytes of `vad`'s save.
fn saved_bytes(vad: &SileroVad) -> Vec<u8> {
    let mut out = Vec::new();
    vad.save(&mut saved::Put::new(&mut out));
    out
}

/// A state saved past its context with part of a chunk pending, restored
/// into a fresh stage, continues to the original's messages to the bit, and
/// saves again to the first save's bytes.
#[test]
fn a_restored_stage_continues_exactly_as_the_saved_one() {
    let mut model = test_model();
    let pcm = running_speech();
    let (first, rest) = pcm.split_at(9 * SILERO_CHUNK + 300);
    let mut original = Fed::new(4_000);
    original.feed(&mut model, first).unwrap();
    let bytes = saved_bytes(&original.vad);

    let mut restored = Fed {
        vad: SileroVad::new(),
        next: original.next,
    };
    let mut take = saved::Take::new(&bytes);
    restored.vad.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(saved_bytes(&restored.vad), bytes, "a second save");

    let a = original.feed_cut(&mut model, rest, 700);
    let b = restored.feed_cut(&mut model, rest, 700);
    assert!(!a.is_empty());
    let bits = |said: &[Message<SpeechProbability>]| -> Vec<(Span, u32)> {
        said.iter().map(|m| (m.span, m.body.p.to_bits())).collect()
    };
    assert_eq!(bits(&a), bits(&b));
    assert_eq!(a, b);
}

/// A wrong mark, bytes that end early and a pending count of a whole chunk
/// are each refused, consume nothing, and leave a stage that scores as if
/// not asked.
#[test]
fn a_refused_restore_changes_nothing() {
    let mut model = test_model();
    let audio = tone(6);
    let (first, rest) = audio.split_at(2 * SILERO_CHUNK + 100);
    let mut reference = Fed::new(0);
    reference.feed(&mut model, first).unwrap();
    let expected = reference.clone().feed(&mut model, rest).unwrap();

    let other = {
        let mut other = Fed::new(77);
        other.feed(&mut model, &tone(1)[..50]).unwrap();
        saved_bytes(&other.vad)
    };
    let mut wrong_mark = other.clone();
    wrong_mark[0] ^= 1;
    let short = other[..other.len() - 1].to_vec();
    let mut whole_chunk = Vec::new();
    {
        let mut put = saved::Put::new(&mut whole_chunk);
        put.mark(SILERO_MARK);
        put.f32s(&[0.0; SILERO_STATE_LEN]);
        put.f32s(&[0.0; SILERO_CONTEXT]);
        Cursor::new().save(&mut put);
        put.usize(SILERO_CHUNK);
    }

    let cases: [(&[u8], saved::Refused); 3] = [
        (
            &wrong_mark,
            saved::Refused::Mark {
                expected: SILERO_MARK,
                found: SILERO_MARK ^ 1,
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
    let before = saved_bytes(&fed.vad);
    for (bytes, refused) in cases {
        let mut take = saved::Take::new(bytes);
        assert_eq!(fed.vad.restore(&mut take), Err(refused));
        assert_eq!(take.left(), bytes.len(), "nothing consumed");
        assert_eq!(saved_bytes(&fed.vad), before);
    }
    assert_eq!(fed.feed(&mut model, rest).unwrap(), expected);
}

/// The running speech the context is measured on: the two clips' voiced
/// spans, alternating, wake phrase first, end to end, to at least
/// [`RUNNING_SPEECH_FRAMES`], cut to whole chunks.
fn running_speech() -> Vec<i16> {
    let wake = clip_pcm(WAKE_PHRASE_WAV);
    let command = clip_pcm(COMMAND_PHRASE_WAV);
    let mut speech = Vec::new();
    for k in 0.. {
        if speech.len() >= RUNNING_SPEECH_FRAMES {
            break;
        }
        if k % 2 == 0 {
            speech.extend_from_slice(&wake[WAKE_VOICED]);
        } else {
            speech.extend_from_slice(&command[COMMAND_VOICED]);
        }
    }
    speech.truncate(speech.len() / SILERO_CHUNK * SILERO_CHUNK);
    speech
}

/// Whether the reference's `p` lies in [`BAND`], where the context promises
/// nothing.
fn in_band(p: f32) -> bool {
    p > BAND.0 && p < BAND.1
}

/// A cold stream: a fresh stage anchored at the start of chunk `start` of the
/// running speech, and its probabilities from there to the speech's end.
struct Cold {
    start: usize,
    scores: Vec<f32>,
}

impl Cold {
    /// The chunks of the running speech this stream compares for a context of
    /// `context` chunks, with its probability there: from `start + context`
    /// to the end.
    fn compared(&self, context: usize) -> impl Iterator<Item = (usize, f32)> + '_ {
        self.scores
            .iter()
            .enumerate()
            .skip(context)
            .map(|(i, &p)| (self.start + i, p))
    }

    /// The worst difference from `reference` over this stream's compared
    /// chunks for a context of `context` chunks, keeping those `keep` takes.
    fn worst(&self, reference: &[f32], context: usize, keep: &dyn Fn(f32) -> bool) -> f32 {
        self.compared(context)
            .filter(|&(k, _)| keep(reference[k]))
            .map(|(k, p)| (p - reference[k]).abs())
            .fold(0.0, f32::max)
    }
}

/// [`SILERO_TIMING`]'s context, on running speech: a stream started cold
/// that many frames before a chunk scores it within the tolerance of a stream
/// started at the speech's beginning wherever that stream scores it outside
/// the band; the count is the least that does; inside the band the figure
/// holds nothing; and the comparison is on speech, not on the band.
///
/// A cold stream is started at every chunk from chunk 1 that has more than
/// [`COMPARED_AT_LEAST`] chunks after its context, and each is scored once.
#[test]
fn context_holds_outside_the_band_on_running_speech() {
    let (onset, _) = onset_predicate();
    let mut model = test_model();
    let speech = running_speech();
    assert!(speech.len() >= RUNNING_SPEECH_FRAMES);
    assert!(
        speech
            .chunks(SILERO_CHUNK)
            .all(|chunk| chunk.iter().any(|&s| s != 0)),
        "no chunk of the running speech is digital silence"
    );
    let reference = probabilities(&Fed::new(0).feed(&mut model, &speech).unwrap());
    let len = reference.len();
    assert_eq!(len, speech.len() / SILERO_CHUNK);

    let context = (SILERO_TIMING.context / SILERO_CHUNK as u64) as usize;
    assert_eq!(context as u64 * SILERO_CHUNK as u64, SILERO_TIMING.context);
    let colds: Vec<Cold> = (1..)
        .take_while(|k| k + context + COMPARED_AT_LEAST < len)
        .map(|start| {
            let from = start * SILERO_CHUNK;
            let scores = probabilities(
                &Fed::new(from as u64)
                    .feed(&mut model, &speech[from..])
                    .unwrap(),
            );
            Cold { start, scores }
        })
        .collect();
    assert!(!colds.is_empty());

    let worst = |context: usize, keep: &dyn Fn(f32) -> bool| {
        colds
            .iter()
            .map(|cold| cold.worst(&reference, context, keep))
            .fold(0.0, f32::max)
    };

    let outside = worst(context, &|q| !in_band(q));
    assert!(
        outside <= CONTEXT_TOLERANCE,
        "outside the band, a cold stream {context} chunks in differs by {outside}"
    );

    let fewer = worst(context - 1, &|q| !in_band(q));
    assert!(
        fewer > CONTEXT_TOLERANCE,
        "a context of {} chunks would do: worst difference outside the band {fewer}",
        context - 1
    );

    let inside = worst(context, &in_band);
    assert!(
        inside > CONTEXT_TOLERANCE,
        "inside the band no cold stream differs by more than the tolerance \
         ({inside}), so the band is not needed"
    );

    let compared: Vec<usize> = colds
        .iter()
        .flat_map(|cold| cold.compared(context).map(|(k, _)| k))
        .collect();
    let banded = compared.iter().filter(|&&k| in_band(reference[k])).count();
    assert!(
        20 * banded <= compared.len(),
        "{banded} of {} compared chunks are in the band",
        compared.len()
    );
    let speaking = compared.iter().filter(|&&k| reference[k] >= onset).count();
    assert!(
        4 * speaking >= compared.len(),
        "{speaking} of {} compared chunks score as speech in the reference",
        compared.len()
    );
    for cold in &colds {
        assert!(
            cold.compared(context)
                .take(COMPARED_AT_LEAST)
                .any(|(k, _)| reference[k] >= onset),
            "the first {COMPARED_AT_LEAST} chunks compared of the cold stream at chunk {} \
             include speech",
            cold.start
        );
    }

    eprintln!(
        "context {context} chunks: {} cold streams, {} compared chunks, {banded} in the band; \
         worst outside the band {outside}, at one chunk less {fewer}; worst inside {inside}",
        colds.len(),
        compared.len()
    );
}
