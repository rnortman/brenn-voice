//! `Scoring` over plain `Planar` sources: what it says, what the cut of the
//! frames into calls changes and what it does not, and its refusals.

use std::num::NonZeroU32;

use audio_input::{ConvertError, f32_to_s16};
use brenn_acoustics::level::mean_square;
use brenn_stage::{
    Addressed, ClockError, ClockId, ClockSpec, EpochId, FrameSource, Message, Planar, Span,
    StreamKey,
};
use openwakeword::{HeadScore, OwwStream};
use oww_test_data::{alexa_s16, models, models_of, phrase_f32};
use wake_claim::Direction;
use wake_scoring_pipeline::{Config, Said, Scoring, ScoringError, Word, channel_to_s16};

const WORD: &str = "hey_jarvis";
const THRESHOLD: f32 = 0.5;
const BEAMS: StreamKey = StreamKey(2);
const MICS: StreamKey = StreamKey(0);
const CLOCK: ClockSpec = ClockSpec {
    id: ClockId(7),
    nominal_hz: NonZeroU32::new(16_000).unwrap(),
};
const EPOCH: EpochId = EpochId(0x5eed);
const DIRECTIONS: [Direction; 3] = [
    Direction::FixedBeam { angle: 0.5 },
    Direction::FixedBeam { angle: 1.5 },
    Direction::FixedBeam { angle: 2.5 },
];
/// Silence before the phrase, in frames.
const LEAD: usize = 32_000;
/// Frames of every test signal.
const FRAMES: usize = 80_000;
/// Where the cut tests' break falls, after the phrase.
const BREAK_AT: u64 = 56_000;
/// The cut tests' loss of known length.
const LOSS: (u64, u64) = (60_000, 60_500);

/// Silence with the phrase from [`LEAD`] on, at `scale`.
fn with_phrase(scale: f32) -> Vec<f32> {
    let mut signal = vec![0.0; FRAMES];
    for (i, &x) in phrase_f32().iter().enumerate() {
        signal[LEAD + i] = x * scale;
    }
    signal
}

/// The beams: silence with a loud tone after the phrase, the phrase, the
/// phrase at half scale.
fn beam_signals() -> Vec<Vec<f32>> {
    let mut tone = vec![0.0; FRAMES];
    for (i, x) in tone[70_000..72_000].iter_mut().enumerate() {
        *x = 0.9 * (i as f32 * 0.3).sin();
    }
    vec![tone, with_phrase(1.0), with_phrase(0.5)]
}

/// The beams of the two-word tests: [`beam_signals`] with the `alexa` clip
/// from [`LEAD`] on beam 0, before its tone.
fn two_word_beam_signals() -> Vec<Vec<f32>> {
    let mut beams = beam_signals();
    for (i, &x) in alexa_s16().iter().enumerate() {
        beams[0][LEAD + i] = f32::from(x) / 32_768.0;
    }
    beams
}

/// The microphones: silence, and the phrase on channel 1, which is scored.
fn mic_signals() -> Vec<Vec<f32>> {
    vec![vec![0.0; FRAMES], with_phrase(1.0)]
}

fn config<'a>(words: &'a [Word<'a>], gain: f64) -> Config<'a> {
    Config {
        words,
        gain,
        beams: BEAMS,
        beams_clock: CLOCK,
        beam_directions: &DIRECTIONS,
        mics: MICS,
        mics_clock: CLOCK,
        mics_channels: 2,
        mic: 1,
    }
}

const WORDS: [Word<'static>; 1] = [Word {
    name: WORD,
    threshold: THRESHOLD,
}];

/// The two-word tests' words, `hey_jarvis` and then `alexa`, scored by the
/// models of [`two_word_models`].
const TWO_WORDS: [Word<'static>; 2] = [
    Word {
        name: WORD,
        threshold: THRESHOLD,
    },
    Word {
        name: ALEXA,
        threshold: THRESHOLD,
    },
];

fn two_word_models() -> openwakeword::OwwModels {
    models_of(&[WORD, ALEXA])
}

fn scoring(gain: f64) -> Scoring {
    scoring_of(&WORDS, models(), gain)
}

/// A scoring of `words` on `models`, its clock's epoch stated.
fn scoring_of(words: &[Word<'_>], models: openwakeword::OwwModels, gain: f64) -> Scoring {
    let mut scoring = Scoring::new(config(words, gain), models).expect("build");
    scoring
        .epoch_began(CLOCK.id, EPOCH, &mut |_: Said<'_>| panic!("nothing said"))
        .unwrap();
    scoring
}

/// The second word of the two-word tests, scored by the `alexa` head.
const ALEXA: &str = "alexa";

/// `said` with its word checked to be one of the tests' words and made
/// static, so it can be kept.
fn own(said: Said<'_>) -> Said<'static> {
    let word = |w: &str| {
        *[WORD, ALEXA]
            .iter()
            .find(|&&known| known == w)
            .unwrap_or_else(|| panic!("an unknown word {w:?}"))
    };
    match said {
        Said::Score(m) => Said::Score(Addressed {
            address: m.address,
            body: wake_scoring_pipeline::Scored {
                word: word(m.body.word),
                ..m.body
            },
        }),
        Said::Claim(m) => Said::Claim(Addressed {
            address: m.address,
            body: wake_claim::WakeClaim {
                word: word(m.body.word),
                ..m.body
            },
        }),
        Said::Crossing(m) => Said::Crossing(Addressed {
            address: m.address,
            body: wake_scoring_pipeline::Crossing {
                word: word(m.body.word),
                ..m.body
            },
        }),
        Said::Clipped(m) => Said::Clipped(m),
        Said::Reset(m) => Said::Reset(m),
    }
}

/// Shows `scoring` frames `[first, end)` of `signals` as `stream`, keeping
/// what it says.
fn show(
    scoring: &mut Scoring,
    stream: StreamKey,
    signals: &[Vec<f32>],
    first: u64,
    end: u64,
    said: &mut Vec<Said<'static>>,
) -> Result<(), ScoringError> {
    let slices: Vec<&[f32]> = signals
        .iter()
        .map(|s| &s[first as usize..end as usize])
        .collect();
    let source = Planar::new(stream, first, &slices).unwrap();
    scoring.score(&source, &mut |s: Said<'_>| said.push(own(s)))
}

fn span(start: u64, end: u64) -> Span {
    Span::new(start, end).unwrap()
}

fn stream_of(said: &Said<'_>) -> StreamKey {
    match said {
        Said::Score(m) => m.address.stream,
        Said::Claim(m) => m.address.stream,
        Said::Crossing(m) => m.address.stream,
        Said::Clipped(m) => m.address.stream,
        Said::Reset(m) => m.address.stream,
    }
}

fn channel_of(said: &Said<'_>) -> Option<usize> {
    match said {
        Said::Score(m) => Some(m.body.channel),
        Said::Claim(m) => Some(m.body.channel),
        Said::Crossing(m) => Some(m.body.channel),
        Said::Clipped(m) => Some(m.body.channel),
        Said::Reset(_) => None,
    }
}

/// Every scored channel: `(stream, channel)`.
const SCORED: [(StreamKey, usize); 4] = [(BEAMS, 0), (BEAMS, 1), (BEAMS, 2), (MICS, 1)];

/// What does not depend on the cut, for one channel: its scores, claims and
/// crossings, with its stream's resets among them.
fn channel_view(said: &[Said<'static>], stream: StreamKey, channel: usize) -> Vec<Said<'static>> {
    said.iter()
        .filter(|s| stream_of(s) == stream)
        .filter(|s| match s {
            Said::Reset(_) => true,
            Said::Clipped(_) => false,
            _ => channel_of(s) == Some(channel),
        })
        .copied()
        .collect()
}

/// The samples saturated on one channel between one reset of its stream and
/// the next.
fn clipped_sums(said: &[Said<'static>], stream: StreamKey, channel: usize) -> Vec<u64> {
    let mut sums = vec![0];
    for s in said.iter().filter(|s| stream_of(s) == stream) {
        match s {
            Said::Reset(_) => sums.push(0),
            Said::Clipped(m) if m.body.channel == channel => {
                *sums.last_mut().unwrap() += m.body.samples
            }
            _ => {}
        }
    }
    sums
}

/// Runs both streams through a break at [`BREAK_AT`] and a loss [`LOSS`],
/// the frames cut at `ends`, each stream shown up to each end in turn, beams
/// first. Checks that every `Clipped` is addressed to the span its call read.
fn run_cut(ends: &[u64], gain: f64) -> Vec<Said<'static>> {
    run_cut_of(ends, scoring(gain), &beam_signals())
}

/// [`run_cut`] on `scoring`, its epoch stated and nothing read, with `beams`
/// as the beams.
fn run_cut_of(ends: &[u64], mut scoring: Scoring, beams: &[Vec<f32>]) -> Vec<Said<'static>> {
    let mics = mic_signals();
    let mut said = Vec::new();
    let mut first = 0;
    let mut read_to = [0, 0];
    for &end in ends {
        for (i, (stream, signals)) in [(BEAMS, beams), (MICS, &mics[..])].into_iter().enumerate() {
            let before = said.len();
            show(&mut scoring, stream, signals, first, end, &mut said).unwrap();
            for s in &said[before..] {
                if let Said::Clipped(m) = s {
                    assert_eq!(m.address.span, span(read_to[i], end));
                }
            }
            read_to[i] = end;
        }
        if end == BREAK_AT {
            for stream in [BEAMS, MICS] {
                let at = span(BREAK_AT, BREAK_AT);
                scoring
                    .discontinuity(stream, at, &mut |s: Said<'_>| said.push(own(s)))
                    .unwrap();
            }
        }
        if end == LOSS.0 {
            for stream in [BEAMS, MICS] {
                let lost = span(LOSS.0, LOSS.1);
                scoring
                    .discontinuity(stream, lost, &mut |s: Said<'_>| said.push(own(s)))
                    .unwrap();
            }
            first = LOSS.1;
            read_to = [LOSS.1; 2];
        }
    }
    said
}

/// Cut ends every `step` frames, with the break and the loss among them and
/// none inside the loss.
fn cut_every(step: u64) -> Vec<u64> {
    let mut ends: Vec<u64> = (1..)
        .map(|i| i * step)
        .take_while(|&e| e < FRAMES as u64)
        .chain([BREAK_AT, LOSS.0, FRAMES as u64])
        .filter(|&e| !(LOSS.0 < e && e <= LOSS.1))
        .collect();
    ends.sort_unstable();
    ends.dedup();
    ends
}

/// The same frames cut into calls three ways say the same of each channel
/// taken alone, and the same saturated samples per channel between resets.
#[test]
fn the_cut_changes_nothing_said_of_one_channel() {
    const GAIN: f64 = 1.5;
    let whole = run_cut(&[BREAK_AT, LOSS.0, FRAMES as u64], GAIN);
    let by_chunk = run_cut(&cut_every(1_280), GAIN);
    let ragged = run_cut(&cut_every(997), GAIN);

    for (stream, channel) in SCORED {
        let view = channel_view(&whole, stream, channel);
        assert!(view.iter().any(|s| matches!(s, Said::Score(_))));
        assert_eq!(view, channel_view(&by_chunk, stream, channel));
        assert_eq!(view, channel_view(&ragged, stream, channel));
        let sums = clipped_sums(&whole, stream, channel);
        assert_eq!(sums, clipped_sums(&by_chunk, stream, channel));
        assert_eq!(sums, clipped_sums(&ragged, stream, channel));
    }
    assert!(
        clipped_sums(&whole, BEAMS, 0).iter().sum::<u64>() > 0,
        "the tone saturates at the gain"
    );
    assert!(whole.iter().any(|s| matches!(s, Said::Claim(_))));
    assert!(whole.iter().any(|s| matches!(s, Said::Crossing(_))));

    // In one call, one channel's chunks are said before the next channel's.
    let first_call: Vec<usize> = whole
        .iter()
        .take_while(|s| !matches!(s, Said::Reset(_)))
        .filter(|s| stream_of(s) == BEAMS && matches!(s, Said::Score(_)))
        .filter_map(channel_of)
        .collect();
    assert!(first_call.is_sorted());
    assert_eq!(first_call.first(), Some(&0));
    assert_eq!(first_call.last(), Some(&2));
}

/// With two words, the same frames cut into calls three ways still say the
/// same of each channel taken alone: both words' scores, claims and
/// crossings, in their order.
#[test]
fn the_cut_changes_nothing_said_of_one_channel_with_two_words() {
    const GAIN: f64 = 1.5;
    let beams = two_word_beam_signals();
    let run = |ends: &[u64]| {
        run_cut_of(
            ends,
            scoring_of(&TWO_WORDS, two_word_models(), GAIN),
            &beams,
        )
    };
    let whole = run(&[BREAK_AT, LOSS.0, FRAMES as u64]);
    let by_chunk = run(&cut_every(1_280));
    let ragged = run(&cut_every(997));

    for (stream, channel) in SCORED {
        let view = channel_view(&whole, stream, channel);
        for word in [WORD, ALEXA] {
            assert!(
                view.iter()
                    .any(|s| matches!(s, Said::Score(m) if m.body.word == word))
            );
        }
        assert_eq!(view, channel_view(&by_chunk, stream, channel));
        assert_eq!(view, channel_view(&ragged, stream, channel));
    }
    for word in [WORD, ALEXA] {
        assert!(
            whole
                .iter()
                .any(|s| matches!(s, Said::Claim(m) if m.body.word == word)),
            "{word} claims"
        );
    }
}

/// The name of the word a score, claim or crossing is of.
fn word_of(said: &Said<'static>) -> Option<&'static str> {
    match said {
        Said::Score(m) => Some(m.body.word),
        Said::Claim(m) => Some(m.body.word),
        Said::Crossing(m) => Some(m.body.word),
        Said::Clipped(_) | Said::Reset(_) => None,
    }
}

/// Every scored channel scores both words on every chunk, in word order; a
/// fire follows its own word's score of the chunk directly and is said under
/// that word's name, armed at that word's threshold.
#[test]
fn two_words_score_in_word_order_and_claim_under_their_own_names() {
    let beams = two_word_beam_signals();
    let mics = mic_signals();
    let run = |words: &[Word<'_>]| {
        let mut scoring = scoring_of(words, two_word_models(), 1.0);
        let mut said = Vec::new();
        show(&mut scoring, BEAMS, &beams, 0, FRAMES as u64, &mut said).unwrap();
        show(&mut scoring, MICS, &mics, 0, FRAMES as u64, &mut said).unwrap();
        said
    };

    let said = run(&TWO_WORDS);
    for (stream, channel) in SCORED {
        let view = channel_view(&said, stream, channel);
        let scores: Vec<(&str, Span)> = view
            .iter()
            .filter_map(|s| match s {
                Said::Score(m) => Some((m.body.word, m.address.span)),
                _ => None,
            })
            .collect();
        assert!(!scores.is_empty());
        for pair in scores.chunks(2) {
            let [(first, at), (second, also_at)] = pair else {
                panic!("a chunk's scores come in pairs: {pair:?}");
            };
            assert_eq!((*first, *second), (WORD, ALEXA), "word order");
            assert_eq!(at, also_at, "one chunk");
        }
        for (i, s) in view.iter().enumerate() {
            let (word, score, heard) = match s {
                Said::Claim(m) => (m.body.word, m.body.score, m.address.span),
                Said::Crossing(m) => (m.body.word, m.body.score, m.address.span),
                _ => continue,
            };
            let Said::Score(before) = view[i - 1] else {
                panic!("a fire follows a score: {:?}", view[i - 1]);
            };
            assert_eq!(before.body.word, word);
            assert_eq!(before.body.score, openwakeword::ChunkScore::Score(score));
            assert_eq!(before.address.span.end(), heard.end());
            assert!(score > THRESHOLD);
        }
    }
    let claimed = |said: &[Said<'static>], word: &str| -> Vec<usize> {
        let mut channels: Vec<usize> = said
            .iter()
            .filter_map(|s| match s {
                Said::Claim(m) if m.body.word == word => Some(m.body.channel),
                _ => None,
            })
            .collect();
        channels.dedup();
        channels
    };
    assert_eq!(claimed(&said, ALEXA), [0], "alexa claims on its clip only");
    assert!(!claimed(&said, WORD).is_empty());
    assert!(
        !claimed(&said, WORD).contains(&0),
        "hey_jarvis not on alexa"
    );
    let crossings: Vec<&str> = said
        .iter()
        .filter(|s| matches!(s, Said::Crossing(_)))
        .filter_map(word_of)
        .collect();
    assert_eq!(crossings, [WORD]);

    // With alexa's threshold out of reach, only hey_jarvis claims, and alexa
    // is still scored on every chunk.
    let unreachable = [
        TWO_WORDS[0],
        Word {
            name: ALEXA,
            threshold: 1.0,
        },
    ];
    let held = run(&unreachable);
    assert!(claimed(&held, ALEXA).is_empty());
    assert_eq!(claimed(&held, WORD), claimed(&said, WORD));
    let scores_of = |said: &[Said<'static>]| -> Vec<Said<'static>> {
        said.iter()
            .filter(|s| matches!(s, Said::Score(_)))
            .copied()
            .collect()
    };
    assert_eq!(scores_of(&held), scores_of(&said));
}

/// Each discontinuity says one reset per stream, addressed to its span; the
/// grid re-anchors at the break's index and after the loss; no chunk spans
/// either.
#[test]
fn a_discontinuity_resets_and_no_chunk_spans_it() {
    let said = run_cut(&cut_every(3_000), 1.0);
    for stream in [BEAMS, MICS] {
        let resets: Vec<Span> = said
            .iter()
            .filter_map(|s| match s {
                Said::Reset(m) if m.address.stream == stream => {
                    assert_eq!(m.address.epoch, EPOCH);
                    Some(m.address.span)
                }
                _ => None,
            })
            .collect();
        assert_eq!(resets, [span(BREAK_AT, BREAK_AT), span(LOSS.0, LOSS.1)]);

        for channel in SCORED.iter().filter(|(s, _)| *s == stream).map(|&(_, c)| c) {
            let view = channel_view(&said, stream, channel);
            let chunks_after = |i: usize| -> Vec<Span> {
                view[i + 1..]
                    .iter()
                    .filter_map(|s| match s {
                        Said::Score(m) => Some(m.address.span),
                        _ => None,
                    })
                    .collect()
            };
            let breaks: Vec<usize> = view
                .iter()
                .enumerate()
                .filter(|(_, s)| matches!(s, Said::Reset(_)))
                .map(|(i, _)| i)
                .collect();
            for (&i, reset) in breaks.iter().zip(&resets) {
                let before = view[..i].iter().filter_map(|s| match s {
                    Said::Score(m) => Some(m.address.span),
                    _ => None,
                });
                assert!(before.clone().all(|c| c.end() <= reset.start()));
                let after = chunks_after(i);
                assert_eq!(after[0].start(), reset.end(), "re-anchored after the reset");
                assert!(after.iter().all(|c| c.start() >= reset.end()));
            }
        }
    }
}

/// Each channel of a stream scores as it would alone through a fresh scorer;
/// a beam's fire is a claim with its direction, the span the score heard and
/// the level over it; the microphone's is a crossing and never a claim.
#[test]
fn each_channel_scores_alone_and_beams_claim() {
    let beams = beam_signals();
    let mics = mic_signals();
    let mut scoring = scoring(1.0);
    let mut said = Vec::new();
    show(&mut scoring, BEAMS, &beams, 0, FRAMES as u64, &mut said).unwrap();
    show(&mut scoring, MICS, &mics, 0, FRAMES as u64, &mut said).unwrap();

    let mut models = models();
    for (stream, channel) in SCORED {
        let signal = match stream {
            BEAMS => &beams[channel],
            _ => &mics[channel],
        };
        let mut samples = vec![0_i16; FRAMES];
        f32_to_s16(signal, 1.0, &mut samples).unwrap();
        let one = [samples.as_slice()];
        let source = Planar::new(stream, 0, &one).unwrap();
        let mut alone = Vec::new();
        OwwStream::new(1)
            .score(&mut models, &source, source.held(), &mut |m| alone.push(m))
            .unwrap();
        let scored: Vec<Message<HeadScore>> = said
            .iter()
            .filter_map(|s| match s {
                Said::Score(m) if m.address.stream == stream && m.body.channel == channel => {
                    assert_eq!(m.address.epoch, EPOCH);
                    Some(Message {
                        stream,
                        span: m.address.span,
                        body: HeadScore {
                            head: 0,
                            score: m.body.score,
                        },
                    })
                }
                _ => None,
            })
            .collect();
        assert_eq!(scored, alone, "stream {stream:?} channel {channel}");
    }

    let claims: Vec<_> = said
        .iter()
        .filter_map(|s| match s {
            Said::Claim(m) => Some(*m),
            _ => None,
        })
        .collect();
    assert!(!claims.is_empty());
    let slices: Vec<&[f32]> = beams.iter().map(|s| s.as_slice()).collect();
    let source = Planar::new(BEAMS, 0, &slices).unwrap();
    for claim in &claims {
        let body = claim.body;
        assert_eq!(claim.address.stream, BEAMS);
        assert_eq!(claim.address.epoch, EPOCH);
        assert_ne!(body.channel, 0, "silence and a tone do not fire");
        assert_eq!(body.direction, DIRECTIONS[body.channel]);
        assert!(body.score > THRESHOLD);
        let heard = claim.address.span;
        assert_eq!(heard.len(), openwakeword::WAKE_HEARD_SAMPLES);
        assert!(heard.start() < body.wake_end && body.wake_end < heard.end());
        assert_eq!(
            body.level.to_bits(),
            mean_square(&source, body.channel, heard).unwrap().to_bits()
        );
    }
    let on_phrase = claims.iter().find(|c| c.body.channel == 1).unwrap();
    assert_eq!(on_phrase.body.wake_end, 46_080);

    let crossings: Vec<_> = said
        .iter()
        .filter_map(|s| match s {
            Said::Crossing(m) => Some(*m),
            _ => None,
        })
        .collect();
    assert_eq!(crossings.len(), 1);
    assert_eq!(crossings[0].address.stream, MICS);
    assert_eq!(crossings[0].body.channel, 1);
    assert_eq!(crossings[0].body.wake_end, 46_080);
    assert_eq!(crossings[0].address.span, on_phrase.address.span);
    assert!(
        !claims.iter().any(|c| c.address.stream == MICS),
        "the microphone never claims"
    );
}

/// A discontinuity says its reset whether or not the stream has read, and
/// again with nothing read between.
#[test]
fn every_discontinuity_says_a_reset() {
    let mut scoring = scoring(1.0);
    let mut said = Vec::new();
    for at in [span(100, 400), span(400, 400)] {
        scoring
            .discontinuity(MICS, at, &mut |s: Said<'_>| said.push(own(s)))
            .unwrap();
    }
    let resets: Vec<_> = said
        .iter()
        .map(|s| match s {
            Said::Reset(m) => (m.address.stream, m.address.epoch, m.address.span),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        resets,
        [(MICS, EPOCH, span(100, 400)), (MICS, EPOCH, span(400, 400))]
    );
}

/// A discontinuity behind frames already read is refused and changes
/// nothing: reading goes on where it stopped, with no reset.
#[test]
fn a_discontinuity_behind_what_was_read_is_refused() {
    let mics = mic_signals();
    let mut scoring = scoring(1.0);
    let mut said = Vec::new();
    show(&mut scoring, MICS, &mics, 0, 5_120, &mut said).unwrap();
    let refused = scoring.discontinuity(MICS, span(4_000, 4_000), &mut |_: Said<'_>| {
        panic!("nothing said")
    });
    assert!(matches!(
        refused,
        Err(ScoringError::DiscontinuityBehind { read_to: 5_120, .. })
    ));
    said.clear();
    show(&mut scoring, MICS, &mics, 0, 7_680, &mut said).unwrap();
    let spans: Vec<Span> = said
        .iter()
        .map(|s| match s {
            Said::Score(m) => m.address.span,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(spans, [span(5_120, 6_400), span(6_400, 7_680)]);
}

/// A discontinuity stated ahead of frames not yet shown is refused and
/// changes nothing; stated where the stream goes on, reading resumes at its
/// end, and a source that does not hold that frame is `Missed`.
#[test]
fn a_discontinuity_ahead_of_what_was_read_is_refused() {
    let mics = mic_signals();
    let mut scoring = scoring(1.0);
    let mut said = Vec::new();
    show(&mut scoring, MICS, &mics, 0, 5_000, &mut said).unwrap();
    for ahead in [span(6_000, 7_000), span(6_000, 6_000)] {
        let refused = scoring.discontinuity(MICS, ahead, &mut |_: Said<'_>| panic!("nothing said"));
        assert!(
            matches!(
                refused,
                Err(ScoringError::DiscontinuityElsewhere { stream: MICS, next: 5_000, span })
                    if span == ahead
            ),
            "{refused:?}"
        );
    }

    // Shown up to the loss first, the loss is taken; a second discontinuity
    // goes on from its end.
    show(&mut scoring, MICS, &mics, 0, 6_000, &mut said).unwrap();
    let mut sink = |s: Said<'_>| said.push(own(s));
    scoring
        .discontinuity(MICS, span(6_000, 7_000), &mut sink)
        .unwrap();
    assert!(matches!(
        scoring.discontinuity(MICS, span(6_500, 6_500), &mut sink),
        Err(ScoringError::DiscontinuityElsewhere { next: 7_000, .. })
    ));
    // A source restarted past the loss's end skipped frames 7 000 to 7 500.
    let refused = show(&mut scoring, MICS, &mics, 7_500, 9_000, &mut said);
    assert!(
        matches!(
            refused,
            Err(ScoringError::Missed {
                expected: 7_000,
                ..
            })
        ),
        "{refused:?}"
    );
    said.clear();
    show(&mut scoring, MICS, &mics, 7_000, 9_560, &mut said).unwrap();
    let first = said.iter().find_map(|s| match s {
        Said::Score(m) => Some(m.address.span),
        _ => None,
    });
    assert_eq!(first, Some(span(7_000, 8_280)));
}

/// Of a stream that has read nothing, a source holding frames before the end
/// of a discontinuity stated is `Missed`: no chunk straddles the break.
#[test]
fn an_unread_stream_reads_from_the_end_of_a_discontinuity() {
    let mics = mic_signals();
    let mut scoring = scoring(1.0);
    let mut said = Vec::new();
    // Holding nothing yet, the stream reads nothing and changes nothing.
    show(&mut scoring, MICS, &mics, 0, 0, &mut said).unwrap();
    let mut sink = |s: Said<'_>| said.push(own(s));
    scoring
        .discontinuity(MICS, span(6_000, 6_000), &mut sink)
        .unwrap();
    let refused = show(&mut scoring, MICS, &mics, 5_000, 8_000, &mut said);
    assert!(
        matches!(
            refused,
            Err(ScoringError::Missed {
                expected: 6_000,
                ..
            })
        ),
        "{refused:?}"
    );
    said.clear();
    show(&mut scoring, MICS, &mics, 6_000, 8_560, &mut said).unwrap();
    let spans: Vec<Span> = said
        .iter()
        .map(|s| match s {
            Said::Score(m) => m.address.span,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(spans, [span(6_000, 7_280), span(7_280, 8_560)]);
}

/// A source that returns its frames in pieces no longer than `piece` frames
/// and breaking at multiples of it, as a ring of that capacity wraps.
struct Pieces<'a> {
    inner: Planar<'a, f32>,
    piece: u64,
}

impl FrameSource<f32> for Pieces<'_> {
    fn stream(&self) -> StreamKey {
        self.inner.stream()
    }

    fn channels(&self) -> usize {
        self.inner.channels()
    }

    fn held(&self) -> Span {
        self.inner.held()
    }

    fn chunk(&self, channel: usize, span: Span) -> &[f32] {
        let to_wrap = self.piece - span.start() % self.piece;
        let whole = self.inner.chunk(channel, span);
        &whole[..whole.len().min(to_wrap as usize)]
    }
}

/// A sample that is not finite fails the call naming its stream, channel and
/// frame, also past a piece of the source, and leaves the scoring unusable.
#[test]
fn a_sample_not_finite_is_refused_at_its_frame() {
    let mut beams = beam_signals();
    beams[2][2_345] = f32::NAN;
    let mut scoring = scoring(1.0);
    let slices: Vec<&[f32]> = beams.iter().map(|s| &s[1_000..4_000]).collect();
    let source = Pieces {
        inner: Planar::new(BEAMS, 1_000, &slices).unwrap(),
        piece: 1_024,
    };
    let refused = scoring.score(&source, &mut |_: Said<'_>| {});
    assert!(
        matches!(
            refused,
            Err(ScoringError::NonFinite {
                stream: BEAMS,
                channel: 2,
                frame: 2_345
            })
        ),
        "{refused:?}"
    );
    assert_eq!(
        refused.unwrap_err().to_string(),
        "stream 2 channel 2: frame 2345 is not finite"
    );
    assert!(matches!(
        scoring.score(&source, &mut |_: Said<'_>| {}),
        Err(ScoringError::Unusable)
    ));
}

/// One channel of a span read across pieces converts as one call of
/// `f32_to_s16` on its frames, counting its saturations; a sample not
/// finite is named from the span's start.
#[test]
fn a_channel_converts_across_pieces_as_one_span() {
    let mut beams = beam_signals();
    beams[1][1_500] = 2.0;
    beams[1][3_100] = -2.0;
    let slices: Vec<&[f32]> = beams.iter().map(|s| &s[1_000..4_000]).collect();
    let source = Pieces {
        inner: Planar::new(BEAMS, 1_000, &slices).unwrap(),
        piece: 1_024,
    };
    let mut out = vec![7; 5];
    let saturated = channel_to_s16(&source, 1, span(1_200, 3_900), 1.5, &mut out).unwrap();
    let mut whole = vec![0; 2_700];
    let expected = f32_to_s16(&beams[1][1_200..3_900], 1.5, &mut whole).unwrap();
    assert_eq!((saturated, &out), (expected, &whole));
    assert!(saturated >= 2);

    beams[1][2_345] = f32::INFINITY;
    let slices: Vec<&[f32]> = beams.iter().map(|s| &s[1_000..4_000]).collect();
    let source = Pieces {
        inner: Planar::new(BEAMS, 1_000, &slices).unwrap(),
        piece: 1_024,
    };
    assert_eq!(
        channel_to_s16(&source, 1, span(1_200, 3_900), 1.0, &mut out),
        Err(ConvertError::NonFinite { at: 1_145 })
    );
}

/// A new epoch resets the streams on its clock and says a reset, under the
/// epoch that ended, for a stream that read in it and none for one that did
/// not; reading then starts at the source's first frame.
#[test]
fn a_new_epoch_resets_under_the_old_one() {
    let beams = beam_signals();
    let mut scoring = scoring(1.0);
    let mut said = Vec::new();
    show(&mut scoring, BEAMS, &beams, 0, 2_000, &mut said).unwrap();
    said.clear();
    let next = EpochId(0xbeef);
    let mut sink = |s: Said<'_>| said.push(own(s));
    scoring.epoch_began(CLOCK.id, EPOCH, &mut sink).unwrap();
    scoring.epoch_began(CLOCK.id, next, &mut sink).unwrap();
    assert!(matches!(
        scoring.epoch_began(ClockId(99), next, &mut sink),
        Err(ScoringError::UnknownClock { .. })
    ));
    let resets: Vec<_> = said
        .iter()
        .map(|s| match s {
            Said::Reset(m) => m.address,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(resets.len(), 1);
    assert_eq!(resets[0].stream, BEAMS);
    assert_eq!(resets[0].epoch, EPOCH);
    assert_eq!(resets[0].span, span(2_000, 2_000));

    said.clear();
    show(&mut scoring, BEAMS, &beams, 0, 1_280, &mut said).unwrap();
    let first = said.iter().find_map(|s| match s {
        Said::Score(m) => Some(m.address),
        _ => None,
    });
    let first = first.expect("a chunk from the source's first frame");
    assert_eq!(first.epoch, next);
    assert_eq!(first.span, span(0, 1_280));
}

/// A source that skipped ahead, or fell behind, with no discontinuity stated
/// is refused: frames went by unread.
#[test]
fn frames_gone_by_unread_are_refused() {
    let mics = mic_signals();
    let mut scoring = scoring(1.0);
    let mut said = Vec::new();
    show(&mut scoring, MICS, &mics, 0, 10_000, &mut said).unwrap();
    for (first, end) in [(12_000, 14_000), (0, 5_000)] {
        let refused = show(&mut scoring, MICS, &mics, first, end, &mut said);
        assert!(
            matches!(
                refused,
                Err(ScoringError::Missed { expected: 10_000, held, .. }) if held == span(first, end)
            ),
            "{refused:?}"
        );
    }
    show(&mut scoring, MICS, &mics, 8_000, 11_000, &mut said).expect("still usable");
}

/// A claim over frames the source no longer holds is refused, and the
/// scoring is unusable after it.
#[test]
fn a_claim_span_not_held_is_refused() {
    let beams = beam_signals();
    let mut scoring = scoring(1.0);
    let mut said = Vec::new();
    let mut first = 0;
    let refused = loop {
        assert!(first < FRAMES as u64, "the phrase fires");
        let end = first + 1_280;
        if let Err(e) = show(&mut scoring, BEAMS, &beams, first, end, &mut said) {
            break e;
        }
        first = end;
    };
    assert!(
        matches!(refused, ScoringError::ClaimSpanNotHeld { stream: BEAMS, held, .. }
            if held == span(first, first + 1_280)),
        "{refused:?}"
    );
    assert!(matches!(
        show(
            &mut scoring,
            BEAMS,
            &beams,
            first + 1_280,
            first + 2_560,
            &mut said
        ),
        Err(ScoringError::Unusable)
    ));
}

/// The calls that name a stream refuse one not scored, one before its
/// clock's epoch, and a source of another channel count.
#[test]
fn calls_refuse_what_they_cannot_place() {
    let mics = mic_signals();
    let mut unstated = Scoring::new(config(&WORDS, 1.0), models()).unwrap();
    let mut said = Vec::new();
    assert!(matches!(
        show(&mut unstated, MICS, &mics, 0, 100, &mut said),
        Err(ScoringError::NoEpoch { stream: MICS })
    ));
    let mut scoring = scoring(1.0);
    assert!(matches!(
        show(&mut scoring, StreamKey(9), &mics, 0, 100, &mut said),
        Err(ScoringError::UnknownStream { .. })
    ));
    assert!(matches!(
        show(&mut scoring, MICS, &mics[..1], 0, 100, &mut said),
        Err(ScoringError::Channels {
            expected: 2,
            got: 1,
            ..
        })
    ));
    assert!(matches!(
        scoring.discontinuity(StreamKey(9), span(0, 0), &mut |_: Said<'_>| {}),
        Err(ScoringError::UnknownStream { .. })
    ));
    assert!(said.is_empty());
    assert_eq!(scoring.timing(), openwakeword::OWW_TIMING);
}

/// Each refusal of `new`.
#[test]
fn new_refuses_what_it_cannot_score() {
    let twice = [WORDS[0], WORDS[0]];
    let two = [
        WORDS[0],
        Word {
            name: ALEXA,
            threshold: THRESHOLD,
        },
    ];
    let empty = [Word {
        name: "",
        threshold: THRESHOLD,
    }];
    let other_rate = ClockSpec {
        id: ClockId(8),
        nominal_hz: NonZeroU32::new(48_000).unwrap(),
    };
    let refused = |config: Config<'_>| Scoring::new(config, models()).err().expect("refused");
    assert!(matches!(refused(config(&[], 1.0)), ScoringError::NoWords));
    assert!(matches!(
        Scoring::new(config(&twice, 1.0), models_of(&[WORD, WORD])).err(),
        Some(ScoringError::DuplicateWord { index: 1 })
    ));
    assert!(matches!(
        refused(config(&two, 1.0)),
        ScoringError::Heads { words: 2, heads: 1 }
    ));
    assert!(matches!(
        Scoring::new(config(&WORDS, 1.0), models_of(&[WORD, ALEXA])).err(),
        Some(ScoringError::Heads { words: 1, heads: 2 })
    ));
    assert!(matches!(
        refused(config(&empty, 1.0)),
        ScoringError::EmptyWord
    ));
    assert!(matches!(
        refused(Config {
            beam_directions: &[],
            ..config(&WORDS, 1.0)
        }),
        ScoringError::NoBeams
    ));
    assert!(matches!(
        refused(Config {
            mic: 2,
            ..config(&WORDS, 1.0)
        }),
        ScoringError::Mic {
            mic: 2,
            channels: 2
        }
    ));
    assert!(matches!(
        refused(Config {
            mics_clock: other_rate,
            ..config(&WORDS, 1.0)
        }),
        ScoringError::Rate {
            stream: MICS,
            clock_hz: 48_000
        }
    ));
    assert!(matches!(
        refused(Config {
            mics: BEAMS,
            ..config(&WORDS, 1.0)
        }),
        ScoringError::Clock(ClockError::StreamRegistered { stream: BEAMS })
    ));
    for gain in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert!(matches!(
            refused(config(&WORDS, gain)),
            ScoringError::Gain { .. }
        ));
    }
}

/// The source type is any `FrameSource<f32>`, behind a reference or not.
#[test]
fn a_dyn_source_is_scored() {
    let mics = mic_signals();
    let slices: Vec<&[f32]> = mics.iter().map(|s| &s[..1_280]).collect();
    let source = Planar::new(MICS, 0, &slices).unwrap();
    let source: &dyn FrameSource<f32> = &source;
    let mut scoring = scoring(1.0);
    let mut said = Vec::new();
    scoring
        .score(source, &mut |s: Said<'_>| said.push(own(s)))
        .unwrap();
    assert_eq!(said.len(), 1);
}
