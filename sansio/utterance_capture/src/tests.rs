use super::*;
use brenn_stage::saved;
use wake_claim::WakeClaim;

const CHUNK: u64 = 512;
/// The stream listened on.
const HEARD: StreamKey = StreamKey(7);
/// The stream the claim was scored on.
const SCORED: StreamKey = StreamKey(4);
const CHANNEL: usize = 2;
const DIRECTION: Direction = Direction::FixedBeam { angle: 1.5 };
/// The wake's end used unless a test says otherwise: chunk 100's start.
const W: u64 = 100 * CHUNK;

/// Short figures: onset two chunks, release three, continuation four,
/// preroll 100 frames, cap forty chunks; a window from ten chunks before
/// the wake's end, a tail of four chunks, waits of thirty.
fn figures() -> Figures {
    Figures {
        onset: 0.5,
        release: 0.35,
        onset_frames: 2 * CHUNK,
        release_frames: 3 * CHUNK,
        continuation_frames: 4 * CHUNK,
        preroll_frames: 100,
        max_utterance_frames: 40 * CHUNK,
        wake_back_frames: 10 * CHUNK,
        wake_tail_frames: 4 * CHUNK,
        command_wait_frames: 30 * CHUNK,
        listen_wait_frames: 30 * CHUNK,
    }
}

fn rule() -> Rule {
    Rule::new(figures(), None).unwrap()
}

fn request(wake_end: u64, meaning: Meaning<'static>) -> Message<WakeRequest<'static>> {
    Message {
        stream: SCORED,
        span: Span::new(wake_end - 20_000, wake_end + 1_280).unwrap(),
        body: WakeRequest {
            claim: WakeClaim {
                word: "hey_brenn",
                channel: CHANNEL,
                score: 0.9,
                level: 1e-4,
                direction: DIRECTION,
                wake_end,
            },
            meaning,
            claims: 3,
        },
    }
}

fn address(wake_end: u64) -> Message<WakeRequest<'static>> {
    request(wake_end, Meaning::Address { route: "assistant" })
}

fn on() -> Heard {
    Heard {
        stream: HEARD,
        channel: CHANNEL,
        direction: DIRECTION,
    }
}

fn listen_request(end: u64, route: &str) -> Message<Listen<'_>> {
    listen_request_from(end, route, 0)
}

fn listen_request_from(end: u64, route: &str, readable_from: u64) -> Message<Listen<'_>> {
    Message {
        stream: HEARD,
        span: Span::new(end - 1_000, end).unwrap(),
        body: Listen {
            channel: CHANNEL,
            direction: DIRECTION,
            route,
            readable_from,
        },
    }
}

fn grant(capture: &mut Capture, wake_end: u64) -> Vec<Said> {
    grant_from(capture, wake_end, 0)
}

fn grant_from(capture: &mut Capture, wake_end: u64, readable_from: u64) -> Vec<Said> {
    let mut said = Vec::new();
    capture
        .granted(&rule(), address(wake_end), on(), readable_from, &mut |m| {
            said.push(m)
        })
        .unwrap();
    said
}

fn listen(capture: &mut Capture, end: u64) -> Vec<Said> {
    let mut said = Vec::new();
    capture
        .listen(&rule(), listen_request(end, "assistant"), &mut |m| {
            said.push(m)
        })
        .unwrap();
    said
}

fn probability(span: Span, p: f32) -> Message<SpeechProbability> {
    Message {
        stream: HEARD,
        span,
        body: SpeechProbability { p },
    }
}

/// Feeds `probs` as consecutive chunks from chunk `first`; returns each
/// message with the chunk that said it.
fn feed(capture: &mut Capture, first: u64, probs: &[f32]) -> Vec<(u64, Said)> {
    let mut out = Vec::new();
    for (i, &p) in probs.iter().enumerate() {
        let i = first + i as u64;
        let span = Span::from_len(i * CHUNK, CHUNK).unwrap();
        capture
            .probability(&rule(), probability(span, p), &mut |m| out.push((i, m)))
            .unwrap();
    }
    out
}

/// `n` probabilities of `p`.
fn run(p: f32, n: usize) -> Vec<f32> {
    vec![p; n]
}

fn cat(parts: &[Vec<f32>]) -> Vec<f32> {
    parts.concat()
}

fn span(start: u64, end: u64) -> Span {
    Span::new(start, end).unwrap()
}

fn grant_opening(wake_end: u64) -> Opening {
    Opening::Grant {
        stream: SCORED,
        span: address(wake_end).span,
        wake_end,
    }
}

fn route() -> Route {
    Route::new("assistant").unwrap()
}

fn message<B>(span: Span, body: B) -> Message<B> {
    Message {
        stream: HEARD,
        span,
        body,
    }
}

fn opened(from: u64, deadline: u64, opening: Opening) -> Said {
    restored(from, deadline, opening, None)
}

fn restored(from: u64, deadline: u64, opening: Opening, restores: Option<Span>) -> Said {
    Said::Opened(message(
        span(from, deadline),
        Opened {
            channel: CHANNEL,
            direction: DIRECTION,
            route: route(),
            opening,
            restores,
        },
    ))
}

fn onset(start: u64, end: u64) -> Said {
    Said::Onset(message(span(start, end), Onset))
}

fn held(start: u64, end: u64, wake_end: u64, deadline: u64) -> Said {
    Said::Held(message(span(start, end), Held { wake_end, deadline }))
}

fn utterance(start: u64, end: u64, opening: Opening, why: End) -> Said {
    Said::Utterance(message(
        span(start, end),
        Utterance {
            channel: CHANNEL,
            direction: DIRECTION,
            route: route(),
            opening,
            end: why,
            over_playback: None,
        },
    ))
}

fn withdrawn(start: u64, end: u64) -> Said {
    Said::Withdrawn(message(span(start, end), Withdrawn))
}

fn settled(start: u64, end: u64) -> Said {
    Said::Settled(message(span(start, end), Settled))
}

fn closed(start: u64, end: u64, reason: Closing) -> Said {
    Said::Closed(message(span(start, end), Closed { reason }))
}

/// The window a grant at `W` opens: from chunk 90 to chunk 130.
const FROM: u64 = 90 * CHUNK;
const DEADLINE: u64 = 130 * CHUNK;
/// The start of speech whose onset run starts at chunk 96.
const WAKE_RUN: u64 = 96 * CHUNK - 100;

#[test]
fn a_granted_address_opens_a_window_and_a_command_says_nothing() {
    let mut capture = Capture::new();
    assert_eq!(
        grant(&mut capture, W),
        vec![opened(FROM, DEADLINE, grant_opening(W))]
    );
    assert!(capture.window.is_some());

    let mut idle = Capture::new();
    let mut said = Vec::new();
    idle.granted(&rule(), request(W, Meaning::Command), on(), 0, &mut |m| {
        said.push(m)
    })
    .unwrap();
    assert_eq!(said, vec![]);
    assert_eq!(idle, Capture::new());
}

#[test]
fn a_command_in_one_breath_is_one_utterance_holding_the_wake_end() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    // Silence, then speech from chunk 96 through 110, then silence.
    let probs = cat(&[run(0.1, 6), run(0.9, 15), run(0.1, 7)]);
    let said = feed(&mut capture, 90, &probs);
    assert_eq!(
        said,
        vec![
            (97, onset(WAKE_RUN, 98 * CHUNK)),
            (
                113,
                utterance(WAKE_RUN, 111 * CHUNK, grant_opening(W), End::Speech)
            ),
            (117, settled(WAKE_RUN, 111 * CHUNK)),
            (117, closed(FROM, 118 * CHUNK, Closing::Heard)),
        ]
    );
    assert!(capture.window.is_none());
}

#[test]
fn an_utterance_is_cut_release_and_continuation_after_its_speech_ends() {
    for continuation in [4, 9] {
        let rule = Rule::new(
            Figures {
                continuation_frames: continuation * CHUNK,
                ..figures()
            },
            None,
        )
        .unwrap();
        let mut capture = Capture::new();
        capture
            .granted(&rule, address(W), on(), 0, &mut |_| {})
            .unwrap();
        // Silence, then speech from chunk 96 through 110, then silence
        // longer than any wait for the cut.
        let probs = cat(&[run(0.1, 6), run(0.9, 15), run(0.1, 15)]);
        let mut said = Vec::new();
        for (i, &p) in probs.iter().enumerate() {
            let i = 90 + i as u64;
            let span = Span::from_len(i * CHUNK, CHUNK).unwrap();
            capture
                .probability(&rule, probability(span, p), &mut |m| said.push((i, m)))
                .unwrap();
        }
        // The speech ends with chunk 110; quiet through chunk 113 releases
        // it, and `continuation` chunks more cut it.
        let cut = 110 + 3 + continuation;
        assert_eq!(
            said,
            vec![
                (97, onset(WAKE_RUN, 98 * CHUNK)),
                (
                    113,
                    utterance(WAKE_RUN, 111 * CHUNK, grant_opening(W), End::Speech)
                ),
                (cut, settled(WAKE_RUN, 111 * CHUNK)),
                (cut, closed(FROM, (cut + 1) * CHUNK, Closing::Heard)),
            ],
            "continuation {continuation}"
        );
    }
}

#[test]
fn the_wake_word_alone_is_held_with_the_deadline_re_dated() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    // Speech from chunk 96 through 99, ending at the wake's end.
    let probs = cat(&[run(0.1, 6), run(0.9, 4), run(0.1, 3)]);
    let said = feed(&mut capture, 90, &probs);
    assert_eq!(
        said,
        vec![
            (97, onset(WAKE_RUN, 98 * CHUNK)),
            (102, held(WAKE_RUN, W, W, W + 30 * CHUNK)),
        ]
    );
    assert!(capture.window.is_some());
}

#[test]
fn a_wake_word_alone_onsetting_within_the_preroll_of_from_is_held_from_from() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    // Speech from `from`'s chunk through 93: the run reported starts the
    // preroll before `from`, and its `Onset` and its `Held` both start at
    // `from`.
    let probs = cat(&[run(0.9, 4), run(0.1, 3)]);
    let said = feed(&mut capture, 90, &probs);
    assert_eq!(
        said,
        vec![
            (91, onset(FROM, 92 * CHUNK)),
            (96, held(FROM, 94 * CHUNK, W, 94 * CHUNK + 30 * CHUNK)),
        ]
    );
}

/// The run of `the_wake_word_alone_is_held_with_the_deadline_re_dated`,
/// ending at chunk 100's start, under a grant at `wake_end`.
fn wake_run_under(wake_end: u64) -> Vec<(u64, Said)> {
    let mut capture = Capture::new();
    grant(&mut capture, wake_end);
    let first = (wake_end - figures().wake_back_frames).div_ceil(CHUNK);
    let mut probs = run(0.1, (96 - first) as usize);
    probs.extend(cat(&[run(0.9, 4), run(0.1, 3)]));
    feed(&mut capture, first, &probs)
}

#[test]
fn a_run_ending_exactly_the_tail_past_the_wake_end_is_an_utterance() {
    let tail = figures().wake_tail_frames;
    let said = wake_run_under(W - tail);
    assert!(
        matches!(said.last(), Some((102, Said::Utterance(_)))),
        "{said:?}"
    );
    let said = wake_run_under(W - tail + 1);
    assert!(
        matches!(said.last(), Some((102, Said::Held(_)))),
        "{said:?}"
    );
}

#[test]
fn a_run_ending_before_the_wake_end_is_held() {
    let said = wake_run_under(W + 5 * CHUNK);
    assert!(
        matches!(said.last(), Some((102, Said::Held(_)))),
        "{said:?}"
    );
}

#[test]
fn wake_word_pause_command_is_one_utterance_from_the_first_run() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    // The wake word 96 to 99, a pause past the continuation, the command 110
    // to 115.
    let probs = cat(&[
        run(0.1, 6),
        run(0.9, 4),
        run(0.1, 10),
        run(0.9, 6),
        run(0.1, 7),
    ]);
    let said = feed(&mut capture, 90, &probs);
    assert_eq!(
        said,
        vec![
            (97, onset(WAKE_RUN, 98 * CHUNK)),
            (102, held(WAKE_RUN, W, W, W + 30 * CHUNK)),
            (111, onset(110 * CHUNK - 100, 112 * CHUNK)),
            (
                118,
                utterance(WAKE_RUN, 116 * CHUNK, grant_opening(W), End::Speech)
            ),
            (122, settled(WAKE_RUN, 116 * CHUNK)),
            (122, closed(FROM, 123 * CHUNK, Closing::Heard)),
        ]
    );
}

#[test]
fn a_command_resuming_after_a_held_wake_joins_it_without_an_onset() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    let probs = cat(&[
        run(0.1, 6),
        run(0.9, 4),
        run(0.1, 3),
        run(0.9, 6),
        run(0.1, 3),
    ]);
    let said = feed(&mut capture, 90, &probs);
    assert_eq!(
        said,
        vec![
            (97, onset(WAKE_RUN, 98 * CHUNK)),
            (102, held(WAKE_RUN, W, W, W + 30 * CHUNK)),
            (
                111,
                utterance(WAKE_RUN, 109 * CHUNK, grant_opening(W), End::Speech)
            ),
        ]
    );
}

#[test]
fn a_wake_word_the_scorer_never_heard_starts_the_utterance_at_from() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    let probs = cat(&[run(0.1, 15), run(0.9, 6), run(0.1, 3)]);
    let said = feed(&mut capture, 90, &probs);
    assert_eq!(
        said,
        vec![
            (106, onset(105 * CHUNK - 100, 107 * CHUNK)),
            (
                113,
                utterance(FROM, 111 * CHUNK, grant_opening(W), End::Speech)
            ),
        ]
    );
}

#[test]
fn nothing_following_closes_the_window_at_the_deadline() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    let said = feed(&mut capture, 90, &run(0.1, 40));
    assert_eq!(
        said,
        vec![(129, closed(FROM, DEADLINE, Closing::NothingHeard))]
    );
    assert_eq!(capture, Capture::new());
    assert_eq!(
        feed(&mut capture, 130, &run(0.9, 5)),
        vec![],
        "speech after the close says nothing"
    );
}

#[test]
fn an_onset_building_at_the_deadline_holds_the_window_and_is_heard_out() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    let probs = cat(&[run(0.1, 39), run(0.9, 12), run(0.1, 7)]);
    let said = feed(&mut capture, 90, &probs);
    assert_eq!(
        said,
        vec![
            (130, onset(129 * CHUNK - 100, 131 * CHUNK)),
            (
                143,
                utterance(FROM, 141 * CHUNK, grant_opening(W), End::Speech)
            ),
            (147, settled(FROM, 141 * CHUNK)),
            (147, closed(FROM, 148 * CHUNK, Closing::Heard)),
        ]
    );
}

#[test]
fn a_held_wake_with_nothing_after_closes_at_its_re_dated_deadline() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    let probs = cat(&[run(0.1, 6), run(0.9, 4), run(0.1, 40)]);
    let said = feed(&mut capture, 90, &probs);
    assert_eq!(
        said,
        vec![
            (97, onset(WAKE_RUN, 98 * CHUNK)),
            (102, held(WAKE_RUN, W, W, W + 30 * CHUNK)),
            (129, closed(FROM, DEADLINE, Closing::NothingHeard)),
        ]
    );
}

#[test]
fn a_pause_inside_a_command_withdraws_and_says_a_longer_utterance() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    let probs = cat(&[
        run(0.1, 6),
        run(0.9, 15),
        run(0.1, 3),
        run(0.9, 4),
        run(0.1, 7),
    ]);
    let said = feed(&mut capture, 90, &probs);
    assert_eq!(
        said,
        vec![
            (97, onset(WAKE_RUN, 98 * CHUNK)),
            (
                113,
                utterance(WAKE_RUN, 111 * CHUNK, grant_opening(W), End::Speech)
            ),
            (114, withdrawn(WAKE_RUN, 111 * CHUNK)),
            (
                120,
                utterance(WAKE_RUN, 118 * CHUNK, grant_opening(W), End::Speech)
            ),
            (124, settled(WAKE_RUN, 118 * CHUNK)),
            (124, closed(FROM, 125 * CHUNK, Closing::Heard)),
        ]
    );
}

#[test]
fn the_cap_says_the_utterance_settles_it_and_closes_in_one_call() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    let probs = cat(&[run(0.1, 6), run(0.9, 50)]);
    let said = feed(&mut capture, 90, &probs);
    assert_eq!(
        said,
        vec![
            (97, onset(WAKE_RUN, 98 * CHUNK)),
            (
                135,
                utterance(WAKE_RUN, 136 * CHUNK, grant_opening(W), End::Capped)
            ),
            (135, settled(WAKE_RUN, 136 * CHUNK)),
            (135, closed(FROM, 136 * CHUNK, Closing::Heard)),
        ]
    );
}

#[test]
fn a_listen_request_opens_from_its_span_end_and_holds_nothing_as_a_wake() {
    let from = 50 * CHUNK;
    let deadline = 80 * CHUNK;
    let mut capture = Capture::new();
    assert_eq!(
        listen(&mut capture, from),
        vec![opened(from, deadline, Opening::Listen)]
    );
    // Speech from chunk 50, short enough that a grant would hold it.
    let probs = cat(&[run(0.9, 2), run(0.1, 7)]);
    let said = feed(&mut capture, 50, &probs);
    assert_eq!(
        said,
        vec![
            (51, onset(from, 52 * CHUNK)),
            (
                54,
                utterance(from, 52 * CHUNK, Opening::Listen, End::Speech)
            ),
            (58, settled(from, 52 * CHUNK)),
            (58, closed(from, 59 * CHUNK, Closing::Heard)),
        ]
    );

    let mut capture = Capture::new();
    listen(&mut capture, from);
    // A run starting later starts at its own start, not at `from`.
    let probs = cat(&[run(0.1, 5), run(0.9, 3), run(0.1, 3)]);
    let said = feed(&mut capture, 50, &probs);
    assert_eq!(
        said.last(),
        Some(&(
            60,
            utterance(55 * CHUNK - 100, 58 * CHUNK, Opening::Listen, End::Speech)
        ))
    );

    let mut capture = Capture::new();
    listen(&mut capture, from);
    let said = feed(&mut capture, 50, &run(0.1, 30));
    assert_eq!(
        said,
        vec![(79, closed(from, deadline, Closing::NothingHeard))]
    );
}

#[test]
fn off_the_probabilities_grid_the_settling_comes_up_to_two_spans_past_the_lag() {
    // Waits one frame past two and three chunks: each runs on to the next
    // chunk's end, a chunk less a frame past it.
    let off = Rule::new(
        Figures {
            release_frames: 2 * CHUNK + 1,
            continuation_frames: 3 * CHUNK + 1,
            ..figures()
        },
        None,
    )
    .unwrap();
    let from = 50 * CHUNK;
    let mut capture = Capture::new();
    capture
        .listen(&off, listen_request(from, "assistant"), &mut |_| {})
        .unwrap();
    let mut said = Vec::new();
    for (i, p) in cat(&[run(0.9, 2), run(0.1, 9)]).into_iter().enumerate() {
        let i = 50 + i as u64;
        let span = Span::from_len(i * CHUNK, CHUNK).unwrap();
        capture
            .probability(&off, probability(span, p), &mut |m| said.push((i, m)))
            .unwrap();
    }
    let speech_end = 52 * CHUNK;
    assert_eq!(
        said,
        vec![
            (51, onset(from, speech_end)),
            (
                54,
                utterance(from, speech_end, Opening::Listen, End::Speech)
            ),
            (58, settled(from, speech_end)),
            (58, closed(from, 59 * CHUNK, Closing::Heard)),
        ]
    );
    let lag = off.timing().lag;
    assert_eq!(lag, 5 * CHUNK + 2);
    // Chunk 57 ends past the speech's end plus the lag; the settling comes
    // with chunk 58, at the bound the documentation states.
    assert!(58 * CHUNK >= speech_end + lag);
    assert_eq!(59 * CHUNK, speech_end + lag + 2 * (CHUNK - 1));
}

#[test]
fn a_listen_deadline_that_would_overflow_saturates_and_never_closes() {
    let first = u64::MAX / CHUNK - 20;
    let mut capture = Capture::new();
    assert_eq!(
        listen(&mut capture, first * CHUNK),
        vec![opened(first * CHUNK, u64::MAX, Opening::Listen)]
    );
    assert_eq!(feed(&mut capture, first, &run(0.1, 19)), vec![]);
    assert!(capture.window.is_some());
}

#[test]
fn a_grant_over_a_run_in_progress_drops_the_run() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    feed(&mut capture, 90, &cat(&[run(0.1, 6), run(0.9, 15)]));
    let next = W + 20 * CHUNK;
    assert_eq!(
        grant(&mut capture, next),
        vec![
            closed(FROM, 111 * CHUNK, Closing::Superseded),
            opened(next - 10 * CHUNK, next + 30 * CHUNK, grant_opening(next)),
        ]
    );
}

#[test]
fn a_grant_over_an_unsettled_utterance_settles_it_closes_and_opens() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    feed(
        &mut capture,
        90,
        &cat(&[run(0.1, 6), run(0.9, 15), run(0.1, 3)]),
    );
    let next = W + 20 * CHUNK;
    let said = grant(&mut capture, next);
    assert_eq!(
        said,
        vec![
            settled(WAKE_RUN, 111 * CHUNK),
            closed(FROM, 114 * CHUNK, Closing::Superseded),
            opened(next - 10 * CHUNK, next + 30 * CHUNK, grant_opening(next)),
        ]
    );
    // The new window listens again from its own `from`, before frames the
    // old one heard, and anchors anew.
    let said = feed(&mut capture, 110, &run(0.9, 2));
    assert_eq!(said, vec![(111, onset(110 * CHUNK, 112 * CHUNK))]);
}

#[test]
fn a_grant_inside_a_listen_window_opens_with_its_own_provenance() {
    let mut capture = Capture::new();
    listen(&mut capture, 50 * CHUNK);
    assert_eq!(
        grant(&mut capture, W),
        vec![
            closed(50 * CHUNK, 50 * CHUNK, Closing::Superseded),
            opened(FROM, DEADLINE, grant_opening(W)),
        ]
    );
}

#[test]
fn a_listen_request_over_an_open_window_supersedes_it() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    feed(&mut capture, 90, &run(0.1, 5));
    assert_eq!(
        listen(&mut capture, 120 * CHUNK),
        vec![
            closed(FROM, 95 * CHUNK, Closing::Superseded),
            opened(120 * CHUNK, 150 * CHUNK, Opening::Listen),
        ]
    );
}

#[test]
fn a_granted_command_leaves_an_open_window_as_it_is() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    feed(&mut capture, 90, &cat(&[run(0.1, 6), run(0.9, 4)]));
    let before = capture.clone();
    for readable_from in [0, W, W + 100 * CHUNK] {
        let mut said = Vec::new();
        capture
            .granted(
                &rule(),
                request(W + 5 * CHUNK, Meaning::Command),
                on(),
                readable_from,
                &mut |m| said.push(m),
            )
            .unwrap();
        assert_eq!(said, vec![], "readable_from {readable_from}");
        assert_eq!(capture, before, "readable_from {readable_from}");
    }
}

#[test]
fn a_discontinuity_drops_a_run_settles_an_utterance_and_closes() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    feed(&mut capture, 90, &cat(&[run(0.1, 6), run(0.9, 15)]));
    let mut said = Vec::new();
    capture.discontinuity(&mut |m| said.push(m));
    assert_eq!(
        said,
        vec![closed(FROM, 111 * CHUNK, Closing::Discontinuity)]
    );

    let mut capture = Capture::new();
    grant(&mut capture, W);
    feed(
        &mut capture,
        90,
        &cat(&[run(0.1, 6), run(0.9, 15), run(0.1, 3)]),
    );
    let mut said = Vec::new();
    capture.discontinuity(&mut |m| said.push(m));
    assert_eq!(
        said,
        vec![
            settled(WAKE_RUN, 111 * CHUNK),
            closed(FROM, 114 * CHUNK, Closing::Discontinuity),
        ]
    );

    let mut said = Vec::new();
    capture.discontinuity(&mut |m| said.push(m));
    assert_eq!(said, vec![], "no window, nothing said");

    // The next window anchors anew, at a frame before the last one read.
    grant(&mut capture, W);
    let said = feed(&mut capture, 92, &run(0.9, 2));
    assert_eq!(said, vec![(93, onset(92 * CHUNK - 100, 94 * CHUNK))]);
}

#[test]
fn probabilities_with_no_window_or_before_from_say_and_change_nothing() {
    let mut capture = Capture::new();
    assert_eq!(feed(&mut capture, 0, &run(0.9, 10)), vec![]);
    assert_eq!(capture, Capture::new());

    grant(&mut capture, W);
    let before = capture.clone();
    assert_eq!(feed(&mut capture, 80, &run(0.9, 10)), vec![]);
    assert_eq!(capture, before);
    // A span straddling `from` is before it too.
    let mut said = Vec::new();
    capture
        .probability(
            &rule(),
            probability(span(FROM - 1, FROM + 511), 0.9),
            &mut |m| said.push(m),
        )
        .unwrap();
    assert_eq!(said, vec![]);
    assert_eq!(capture, before);
}

#[test]
fn a_gap_and_a_probability_out_of_range_are_refused_changing_nothing() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    feed(&mut capture, 90, &run(0.9, 1));
    let before = capture.clone();
    let mut said = Vec::new();
    let skipped = Span::from_len(92 * CHUNK, CHUNK).unwrap();
    assert_eq!(
        capture.probability(&rule(), probability(skipped, 0.9), &mut |m| said.push(m)),
        Err(CaptureError::Gap(SpanError::NotContinuous {
            expected: 91 * CHUNK,
            got: 92 * CHUNK
        }))
    );
    let next = Span::from_len(91 * CHUNK, CHUNK).unwrap();
    for p in [f32::NAN, -0.1, 1.1, f32::INFINITY] {
        for span in [next, skipped] {
            assert_eq!(
                capture.probability(&rule(), probability(span, p), &mut |m| said.push(m)),
                Err(CaptureError::Probability)
            );
        }
    }
    assert_eq!(said, vec![]);
    assert_eq!(capture, before);
    assert_eq!(
        feed(&mut capture, 91, &run(0.9, 1)),
        vec![(91, onset(FROM, 92 * CHUNK))]
    );
}

#[test]
fn a_probability_out_of_range_is_refused_with_no_window_and_before_from() {
    let bad = [f32::NAN, -0.1, 1.1, f32::INFINITY];
    let mut said = Vec::new();

    let mut idle = Capture::new();
    let first = Span::from_len(0, CHUNK).unwrap();
    for p in bad {
        assert_eq!(
            idle.probability(&rule(), probability(first, p), &mut |m| said.push(m)),
            Err(CaptureError::Probability)
        );
    }
    assert_eq!(idle, Capture::new());

    let mut capture = Capture::new();
    grant(&mut capture, W);
    let before = capture.clone();
    let early = Span::from_len(80 * CHUNK, CHUNK).unwrap();
    for p in bad {
        assert_eq!(
            capture.probability(&rule(), probability(early, p), &mut |m| said.push(m)),
            Err(CaptureError::Probability)
        );
    }
    assert_eq!(capture, before);
    assert_eq!(said, vec![]);
}

#[test]
fn the_rule_refuses_bad_thresholds_and_zero_lengths() {
    type Change = fn(&mut Figures);
    let with = |change: Change| {
        let mut f = figures();
        change(&mut f);
        Rule::new(f, None)
    };
    assert_eq!(with(|f| f.onset = f32::NAN), Err(InvalidRule::Onset));
    assert_eq!(with(|f| f.onset = 1.0), Err(InvalidRule::Onset));
    assert_eq!(with(|f| f.onset = 0.0), Err(InvalidRule::Onset));
    assert_eq!(
        with(|f| f.release = f32::INFINITY),
        Err(InvalidRule::Release)
    );
    assert_eq!(with(|f| f.release = 0.0), Err(InvalidRule::Release));
    assert_eq!(
        with(|f| f.release = 0.6),
        Err(InvalidRule::ReleaseAboveOnset)
    );
    assert!(with(|f| f.release = f.onset).is_ok());
    let zeroed: [(&str, Change); 9] = [
        ("onset_frames", |f| f.onset_frames = 0),
        ("release_frames", |f| f.release_frames = 0),
        ("continuation_frames", |f| f.continuation_frames = 0),
        ("preroll_frames", |f| f.preroll_frames = 0),
        ("max_utterance_frames", |f| f.max_utterance_frames = 0),
        ("wake_back_frames", |f| f.wake_back_frames = 0),
        ("wake_tail_frames", |f| f.wake_tail_frames = 0),
        ("command_wait_frames", |f| f.command_wait_frames = 0),
        ("listen_wait_frames", |f| f.listen_wait_frames = 0),
    ];
    for (figure, change) in zeroed {
        assert_eq!(with(change), Err(InvalidRule::ZeroLength { figure }));
    }
    assert!(Rule::new(Figures::PORTED, None).is_ok());
    assert_eq!(
        rule().timing(),
        Timing {
            lag: 7 * CHUNK,
            context: 0
        }
    );
}

#[test]
fn a_route_too_long_or_empty_is_refused_changing_nothing() {
    assert_eq!(Route::new(""), Err(RouteError::Empty));
    let longest = "r".repeat(ROUTE_BYTES);
    assert_eq!(Route::new(&longest).unwrap().as_str(), longest);
    let long = "r".repeat(ROUTE_BYTES + 1);
    assert_eq!(
        Route::new(&long),
        Err(RouteError::TooLong {
            len: ROUTE_BYTES + 1
        })
    );

    let mut capture = Capture::new();
    grant(&mut capture, W);
    let before = capture.clone();
    let mut said = Vec::new();
    let mut long_request = address(W + 40 * CHUNK);
    long_request.body.meaning = Meaning::Address { route: &long };
    assert_eq!(
        capture.granted(&rule(), long_request, on(), 0, &mut |m| said.push(m)),
        Err(CaptureError::Route(RouteError::TooLong {
            len: ROUTE_BYTES + 1
        }))
    );
    assert_eq!(
        capture.listen(&rule(), listen_request(W, ""), &mut |m| said.push(m)),
        Err(CaptureError::Route(RouteError::Empty))
    );
    assert_eq!(said, vec![]);
    assert_eq!(capture, before);
}

#[test]
fn a_clone_mid_run_continues_to_the_same_messages() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    feed(&mut capture, 90, &cat(&[run(0.1, 6), run(0.9, 8)]));
    let mut twin = capture.clone();
    let rest = cat(&[run(0.9, 7), run(0.1, 3), run(0.9, 2), run(0.1, 9)]);
    assert_eq!(feed(&mut capture, 104, &rest), feed(&mut twin, 104, &rest));
}

#[test]
fn one_call_never_says_more_than_three() {
    let mut capture = Capture::new();
    let mut most = 0;
    let mut count = |said: &[Said]| most = most.max(said.len());
    for round in 0..6u64 {
        let wake_end = W + round * 100 * CHUNK;
        count(&grant(&mut capture, wake_end));
        let first = wake_end / CHUNK - 10;
        let probs = cat(&[
            run(0.1, 6),
            run(0.9, 4 + round as usize * 3),
            run(0.1, 3),
            run(0.9, 3),
            run(0.1, (round % 3) as usize * 4),
        ]);
        for (i, &p) in probs.iter().enumerate() {
            let span = Span::from_len((first + i as u64) * CHUNK, CHUNK).unwrap();
            let mut said = Vec::new();
            capture
                .probability(&rule(), probability(span, p), &mut |m| said.push(m))
                .unwrap();
            count(&said);
        }
    }
    let mut said = Vec::new();
    capture.discontinuity(&mut |m| said.push(m));
    count(&said);
    // A cap says three in one call.
    grant(&mut capture, W);
    for (i, p) in cat(&[run(0.1, 6), run(0.9, 50)]).into_iter().enumerate() {
        let span = Span::from_len((90 + i as u64) * CHUNK, CHUNK).unwrap();
        let mut said = Vec::new();
        capture
            .probability(&rule(), probability(span, p), &mut |m| said.push(m))
            .unwrap();
        count(&said);
    }
    assert_eq!(most, 3);
}

/// The longest probability of the hold scripts.
const P: u64 = 4;
const HI: f32 = 0.9;
const LO: f32 = 0.1;

/// Small figures for the hold scripts, whose probabilities are 1 to [`P`]
/// frames long: onset 6, release 5, continuation 7, preroll 3, cap 40; a
/// window from 10 before the wake's end, a tail of 8, waits of 20. Their
/// `hold_frames(P)` is 47 + 6 + 33 = 86.
fn hold_figures() -> Figures {
    Figures {
        onset: 0.5,
        release: 0.35,
        onset_frames: 6,
        release_frames: 5,
        continuation_frames: 7,
        preroll_frames: 3,
        max_utterance_frames: 40,
        wake_back_frames: 10,
        wake_tail_frames: 8,
        command_wait_frames: 20,
        listen_wait_frames: 20,
    }
}

/// Consecutive probabilities from `at`, each at most [`P`] frames long.
struct Script {
    at: u64,
    probs: Vec<(Span, f32)>,
}

impl Script {
    fn from(at: u64) -> Script {
        Script {
            at,
            probs: Vec::new(),
        }
    }

    /// Probabilities of `p` up to `end`, [`P`] frames each but the last,
    /// which is what remains.
    fn to(mut self, end: u64, p: f32) -> Script {
        while self.at < end {
            let next = (self.at + P).min(end);
            self.probs.push((span(self.at, next), p));
            self.at = next;
        }
        self
    }
}

/// Drives `script` into `capture` under `rule` until it settles an
/// utterance; returns the frames from the utterance's start to the end of
/// the probability it settled at.
fn hold_of(rule: &Rule, capture: &mut Capture, script: Script) -> u64 {
    for (span, p) in script.probs {
        let mut settled = None;
        capture
            .probability(rule, probability(span, p), &mut |m| {
                if let Said::Settled(m) = m {
                    settled = Some(m.span.start());
                }
            })
            .unwrap();
        if let Some(start) = settled {
            return span.end() - start;
        }
    }
    panic!("the script settled no utterance");
}

/// A window granted at `W` under `rule`: from `W - 10` to `W + 20`.
fn granted_under(rule: &Rule) -> Capture {
    let mut capture = Capture::new();
    capture
        .granted(rule, address(W), on(), 0, &mut |_| {})
        .unwrap();
    capture
}

/// A listen window from `at` under `rule`.
fn listening_under(rule: &Rule, at: u64) -> Capture {
    let mut capture = Capture::new();
    capture
        .listen(rule, listen_request(at, "assistant"), &mut |_| {})
        .unwrap();
    capture
}

/// A granted window up to a release noticed one frame inside the cap: a
/// held wake from `from` to `W + 7`, its deadline re-dated to `W + 27`; an
/// onset run from `W + 26`, so a run from `W + 23`; speech to `W + 57`,
/// released at `W + 62`, 39 after the run's start; the continuation's low
/// probabilities to `W + 68`, one short of its end.
fn to_the_continuation() -> Script {
    Script::from(W - 10)
        .to(W + 7, HI)
        .to(W + 15, LO)
        .to(W + 26, LO)
        .to(W + 27, HI)
        .to(W + 57, HI)
        .to(W + 62, LO)
        .to(W + 68, LO)
}

#[test]
fn the_hold_is_met_by_a_held_wake_a_late_onset_a_late_resume_and_the_cap() {
    let rule = Rule::new(hold_figures(), None).unwrap();
    assert_eq!(rule.hold_frames(P), 86);
    let mut capture = granted_under(&rule);
    // The resume, `P` long, ends at `W + 72`; the next, `P` long, is capped.
    let script = to_the_continuation().to(W + 72, HI).to(W + 76, LO);
    assert_eq!(hold_of(&rule, &mut capture, script), rule.hold_frames(P));
}

#[test]
fn without_the_resume_the_hold_falls_short_by_one_probability() {
    let rule = Rule::new(hold_figures(), None).unwrap();
    let mut capture = granted_under(&rule);
    let script = to_the_continuation().to(W + 72, LO);
    assert_eq!(
        hold_of(&rule, &mut capture, script),
        rule.hold_frames(P) - P
    );
}

#[test]
fn a_run_capped_without_a_release_is_held_less() {
    let rule = Rule::new(hold_figures(), None).unwrap();
    let mut capture = granted_under(&rule);
    let script = Script::from(W - 10)
        .to(W + 7, HI)
        .to(W + 26, LO)
        .to(W + 100, HI);
    let hold = hold_of(&rule, &mut capture, script);
    assert_eq!(hold, 76);
    assert!(hold <= rule.hold_frames(P));
}

#[test]
fn a_granted_window_with_no_held_wake_is_held_less() {
    let rule = Rule::new(hold_figures(), None).unwrap();
    let mut capture = granted_under(&rule);
    // An onset run from `W + 19`, one before the deadline; a run from
    // `W + 16`, released, resumed and capped as late as it can be.
    let script = Script::from(W - 10)
        .to(W + 19, LO)
        .to(W + 50, HI)
        .to(W + 55, LO)
        .to(W + 61, LO)
        .to(W + 65, HI)
        .to(W + 69, LO);
    let hold = hold_of(&rule, &mut capture, script);
    assert_eq!(hold, 79);
    assert!(hold <= rule.hold_frames(P));
}

#[test]
fn a_listen_window_is_held_by_the_run_alone() {
    let rule = Rule::new(hold_figures(), None).unwrap();
    let at = W;
    let mut capture = listening_under(&rule, at);
    // An onset run from `at + 3`, so a run from `at`; released at 39 after
    // its start, resumed by the last probability allowed, then capped.
    let script = Script::from(at)
        .to(at + 3, LO)
        .to(at + 34, HI)
        .to(at + 39, LO)
        .to(at + 45, LO)
        .to(at + 49, HI)
        .to(at + 53, LO);
    let hold = hold_of(&rule, &mut capture, script);
    let figures = hold_figures();
    assert_eq!(
        hold,
        figures.max_utterance_frames + figures.continuation_frames + 2 * (P - 1)
    );
    assert!(hold <= rule.hold_frames(P));
}

#[test]
fn a_cap_shorter_than_the_onset_is_held_by_the_onset() {
    let figures = Figures {
        max_utterance_frames: 2,
        continuation_frames: 1,
        ..hold_figures()
    };
    let rule = Rule::new(figures, None).unwrap();
    let at = W;
    let mut capture = listening_under(&rule, at);
    // An onset run from `at + 3` becomes speech at the probability ending
    // `onset_frames + P - 1` after it, and is capped at the next.
    let script = Script::from(at)
        .to(at + 3, LO)
        .to(at + 8, HI)
        .to(at + 12, HI)
        .to(at + 16, LO);
    let hold = hold_of(&rule, &mut capture, script);
    assert_eq!(
        hold,
        figures.preroll_frames + figures.onset_frames + 1 + 2 * (P - 1)
    );
    assert_eq!(rule.hold_frames(P), hold + 33);
}

#[test]
fn the_hold_saturates_and_the_ported_figures_hold_1_128_892() {
    let ported = Rule::new(Figures::PORTED, None).unwrap();
    assert_eq!(ported.hold_frames(512), 1_128_892);
    let long = Rule::new(
        Figures {
            max_utterance_frames: u64::MAX,
            ..hold_figures()
        },
        None,
    )
    .unwrap();
    assert_eq!(long.hold_frames(P), u64::MAX);
    assert_eq!(long.hold_frames(u64::MAX), u64::MAX);
    // A preroll past the window's reach back leaves nothing before the run.
    let preroll = Rule::new(
        Figures {
            preroll_frames: 1_000,
            ..hold_figures()
        },
        None,
    )
    .unwrap();
    assert_eq!(preroll.hold_frames(P), 1_000 + 6 + 1 + 2 * (P - 1));
    assert_eq!(preroll.hold_frames(1), 1_007);
}

// The source's own playback.

/// The reference stream.
const REFERENCE: StreamKey = StreamKey(9);
/// The tail with the short figures: two chunks.
const TAIL: u64 = 2 * CHUNK;

fn own(mode: Mode, tail_frames: u64) -> own_playback::Rule {
    own_playback::Rule::new(own_playback::Figures { mode, tail_frames }).unwrap()
}

/// A capture with its rule, the playback statement handed to it so far and
/// the plays the statement holds. Every probability is handed after the
/// statement has reached its end.
struct Rig {
    rule: Rule,
    capture: Capture,
    block: u64,
    stated: u64,
    plays: Vec<Span>,
}

impl Rig {
    /// The short figures, with the tail of two chunks under `mode`.
    fn new(mode: Mode) -> Self {
        Self::with(Rule::new(figures(), Some(own(mode, TAIL))).unwrap(), 256)
    }

    fn with(rule: Rule, block: u64) -> Self {
        Self {
            rule,
            capture: Capture::new(),
            block,
            stated: 0,
            plays: Vec::new(),
        }
    }

    /// The device plays frames `start..end`.
    fn play(mut self, start: u64, end: u64) -> Self {
        self.plays.push(span(start, end));
        self
    }

    /// Hands blocks until the statement reaches `upto`; a block is active
    /// where a play overlaps it.
    fn state(&mut self, upto: u64) {
        while self.stated < upto {
            let block = Span::from_len(self.stated, self.block).unwrap();
            let active = self
                .plays
                .iter()
                .any(|p| p.start() < block.end() && block.start() < p.end());
            let message = Message {
                stream: REFERENCE,
                span: block,
                body: Playing { active },
            };
            self.capture.playback(&self.rule, message).unwrap();
            self.stated = block.end();
        }
    }

    fn grant(&mut self, wake_end: u64) -> Vec<Said> {
        let mut said = Vec::new();
        self.capture
            .granted(&self.rule, address(wake_end), on(), 0, &mut |m| {
                said.push(m)
            })
            .unwrap();
        said
    }

    fn listen(&mut self, end: u64) -> Vec<Said> {
        let mut said = Vec::new();
        self.capture
            .listen(&self.rule, listen_request(end, "assistant"), &mut |m| {
                said.push(m)
            })
            .unwrap();
        said
    }

    /// Feeds `probs` as consecutive chunks from chunk `first`, stating the
    /// playback through each before it; returns each message with the chunk
    /// that said it.
    fn feed(&mut self, first: u64, probs: &[f32]) -> Vec<(u64, Said)> {
        let mut out = Vec::new();
        for (i, &p) in probs.iter().enumerate() {
            let i = first + i as u64;
            let span = Span::from_len(i * CHUNK, CHUNK).unwrap();
            self.state(span.end());
            self.capture
                .probability(&self.rule, probability(span, p), &mut |m| out.push((i, m)))
                .unwrap();
        }
        out
    }
}

fn marked(start: u64, end: u64, opening: Opening, over: bool) -> Said {
    let Said::Utterance(mut m) = utterance(start, end, opening, End::Speech) else {
        unreachable!()
    };
    m.body.over_playback = Some(over);
    Said::Utterance(m)
}

fn c(chunk: u64) -> u64 {
    chunk * CHUNK
}

#[test]
fn under_mute_speech_over_the_reply_and_its_tail_opens_no_utterance() {
    // A play over chunks 92 to 96; its tail runs to chunk 98.
    for (mode, onset_at) in [(Mode::Mute, 99), (Mode::Wake, 93)] {
        let mut rig = Rig::new(mode).play(c(92), c(96));
        rig.grant(W);
        let said = rig.feed(92, &run(0.9, 8));
        let start = c(onset_at - 1) - 100;
        assert_eq!(
            said,
            vec![(onset_at, onset(start, c(onset_at + 1)))],
            "{mode:?}"
        );
    }
}

#[test]
fn under_mute_an_utterance_the_reply_starts_over_is_released_and_carved() {
    let mut rig = Rig::new(Mode::Mute).play(c(108), c(120));
    rig.grant(W);
    let said = rig.feed(96, &run(0.9, 15));
    assert_eq!(
        said,
        vec![
            (97, onset(WAKE_RUN, c(98))),
            (110, marked(WAKE_RUN, c(108), grant_opening(W), true)),
        ]
    );
}

#[test]
fn a_reply_starting_closes_a_listen_window_in_either_mode() {
    for mode in [Mode::Wake, Mode::Mute] {
        let mut rig = Rig::new(mode).play(c(55), c(60));
        rig.listen(c(50));
        let said = rig.feed(50, &cat(&[run(0.1, 2), run(0.9, 4)]));
        assert_eq!(
            said,
            vec![
                (53, onset(c(52) - 100, c(54))),
                (55, closed(c(50), c(56), Closing::Playback)),
            ],
            "{mode:?}"
        );
        assert!(rig.feed(56, &run(0.9, 4)).is_empty(), "{mode:?}");
    }
}

#[test]
fn speech_resuming_over_playback_is_not_heard() {
    // A listen window opened under a play closes at its first probability.
    let mut rig = Rig::new(Mode::Wake).play(c(40), c(70));
    rig.listen(c(50));
    assert_eq!(
        rig.feed(50, &run(0.9, 3)),
        vec![(50, closed(c(50), c(51), Closing::Playback))]
    );

    // An utterance said and not settled is settled as it stands.
    let mut rig = Rig::new(Mode::Wake).play(c(63), c(70));
    rig.listen(c(50));
    let said = rig.feed(50, &cat(&[run(0.9, 10), run(0.1, 3), run(0.9, 2)]));
    let listened = |start, end| {
        let Said::Utterance(mut m) = utterance(start, end, Opening::Listen, End::Speech) else {
            unreachable!()
        };
        m.body.over_playback = Some(false);
        Said::Utterance(m)
    };
    assert_eq!(
        said,
        vec![
            (51, onset(c(50), c(52))),
            (62, listened(c(50), c(60))),
            (63, settled(c(50), c(60))),
            (63, closed(c(50), c(64), Closing::Playback)),
        ]
    );
}

#[test]
fn speech_that_runs_into_a_reply_is_over_playback_and_the_mark_does_not_leak() {
    // A play over part of the speech, ended before the probability that
    // says it; a play over the release only; no play at all.
    let mut rig = Rig::new(Mode::Wake)
        .play(c(104), c(106))
        .play(c(159), c(160));
    for (wake_end, over) in [(W, true), (c(150), true), (c(200), false)] {
        let first = wake_end / CHUNK - 4;
        rig.grant(wake_end);
        let said = rig.feed(first, &cat(&[run(0.9, 12), run(0.1, 7)]));
        let start = c(first) - 100;
        let end = c(first + 12);
        let opening = grant_opening(wake_end);
        assert_eq!(
            said,
            vec![
                (first + 1, onset(start, c(first + 2))),
                (first + 14, marked(start, end, opening, over)),
                (first + 18, settled(start, end)),
                (
                    first + 18,
                    closed(wake_end - c(10), c(first + 19), Closing::Heard)
                ),
            ],
            "the wake at chunk {}",
            wake_end / CHUNK
        );
    }
}

#[test]
fn a_wake_barge_marks_a_carve_that_onsets_after_the_reply_stopped() {
    let mut rig = Rig::new(Mode::Wake).play(c(85), c(95));
    rig.grant(W);
    let said = rig.feed(90, &cat(&[run(0.1, 15), run(0.9, 11), run(0.1, 3)]));
    assert_eq!(
        said,
        vec![
            (106, onset(c(105) - 100, c(107))),
            (118, marked(FROM, c(116), grant_opening(W), true)),
        ]
    );
}

#[test]
fn under_wake_a_grant_s_window_over_a_play_reads_every_probability_as_it_is() {
    let mut rig = Rig::new(Mode::Wake).play(c(90), c(140));
    rig.grant(W);
    let said = rig.feed(90, &cat(&[run(0.1, 30), run(0.9, 3)]));
    assert_eq!(said, vec![(121, onset(c(120) - 100, c(122)))]);
}

#[test]
fn under_mute_a_window_muted_past_its_deadline_closes_nothing_heard() {
    let mut rig = Rig::new(Mode::Mute).play(c(90), c(140));
    rig.grant(W);
    let said = rig.feed(90, &run(0.9, 40));
    assert_eq!(
        said,
        vec![(129, closed(FROM, DEADLINE, Closing::NothingHeard))]
    );
}

#[test]
fn a_listen_window_in_the_tail_reads_as_it_is_under_wake_and_zeros_under_mute() {
    for (mode, onset_at) in [(Mode::Wake, 49), (Mode::Mute, 51)] {
        let mut rig = Rig::new(mode).play(c(40), c(48));
        rig.listen(c(48));
        let said = rig.feed(48, &run(0.9, 4));
        let start = (c(onset_at - 1) - 100).max(c(48));
        assert_eq!(
            said,
            vec![(onset_at, onset(start, c(onset_at + 1)))],
            "{mode:?}"
        );
    }
}

#[test]
fn a_probability_past_the_statement_is_refused_and_changes_nothing() {
    for stated in [None, Some(c(95))] {
        let mut rig = Rig::new(Mode::Wake);
        if let Some(upto) = stated {
            rig.state(upto);
        }
        rig.grant(W);
        let before = rig.capture.clone();
        let mut said = Vec::new();
        assert_eq!(
            rig.capture
                .probability(&rig.rule, probability(span(c(95), c(96)), 0.9), &mut |m| {
                    said.push(m)
                }),
            Err(CaptureError::PlaybackBehind(Behind {
                through: stated,
                end: c(96)
            }))
        );
        assert!(said.is_empty());
        assert_eq!(rig.capture, before);
    }

    // One before the window's `from`, and one with no window, are not read
    // and are not refused.
    let mut rig = Rig::new(Mode::Mute);
    let mut said = Vec::new();
    let mut sink = |m| said.push(m);
    let early = probability(span(c(80), c(81)), 0.9);
    rig.capture
        .probability(&rig.rule, early, &mut sink)
        .unwrap();
    rig.grant(W);
    rig.capture
        .probability(&rig.rule, early, &mut sink)
        .unwrap();
    assert!(said.is_empty());
}

#[test]
fn a_gap_is_refused_as_a_gap_before_the_statement_is_read() {
    let mut rig = Rig::new(Mode::Mute);
    rig.grant(W);
    rig.feed(90, &run(0.1, 2));
    let before = rig.capture.clone();
    let mut said = Vec::new();
    assert!(matches!(
        rig.capture
            .probability(&rig.rule, probability(span(c(95), c(96)), 0.9), &mut |m| {
                said.push(m)
            }),
        Err(CaptureError::Gap(_))
    ));
    assert_eq!(rig.capture, before);
}

#[test]
fn with_no_own_playback_rule_no_statement_is_kept() {
    let mut capture = Capture::new();
    let block = Message {
        stream: REFERENCE,
        span: span(0, 256),
        body: Playing { active: true },
    };
    capture.playback(&rule(), block).unwrap();
    assert_eq!(capture.playback_through(), None);
    assert_eq!(capture, Capture::new());
    assert_eq!(rule().own_playback(), None);
    let own = own(Mode::Mute, TAIL);
    assert_eq!(
        Rule::new(figures(), Some(own)).unwrap().own_playback(),
        Some(own)
    );
}

#[test]
fn an_utterance_withdrawn_and_said_again_is_marked_over_its_longer_span() {
    let mut rig = Rig::new(Mode::Wake).play(c(111), c(112));
    rig.grant(W);
    let said = rig.feed(
        96,
        &cat(&[run(0.9, 12), run(0.1, 3), run(0.9, 5), run(0.1, 3)]),
    );
    let opening = grant_opening(W);
    assert_eq!(
        said,
        vec![
            (97, onset(WAKE_RUN, c(98))),
            (110, marked(WAKE_RUN, c(108), opening, false)),
            (111, withdrawn(WAKE_RUN, c(108))),
            (118, marked(WAKE_RUN, c(116), opening, true)),
        ]
    );
}

#[test]
fn a_block_that_does_not_continue_is_refused_and_a_discontinuity_forgets_the_statement() {
    let mut rig = Rig::new(Mode::Mute);
    rig.state(c(10));
    let before = rig.capture.clone();
    let late = Message {
        stream: REFERENCE,
        span: span(c(11), c(12)),
        body: Playing { active: true },
    };
    assert_eq!(
        rig.capture.playback(&rig.rule, late),
        Err(CaptureError::Playback(SpanError::NotContinuous {
            expected: c(10),
            got: c(11)
        }))
    );
    assert_eq!(rig.capture, before);
    assert_eq!(rig.capture.playback_through(), Some(c(10)));

    rig.capture.discontinuity(&mut |_| {});
    assert_eq!(rig.capture.playback_through(), None);
    rig.capture.playback(&rig.rule, late).unwrap();
    assert_eq!(rig.capture.playback_through(), Some(c(12)));
}

// A short play over a command in a grant's window under `Mute`, with the
// ported figures, speech-level probabilities throughout, and blocks of 128
// frames so that a play of 640 frames is five of them. The word ends at chunk
// 1000; the window is from frame 488 000, and the first chunk it reads is
// chunk 954. The tail is 6 400 frames.

const PW: u64 = 1_000 * CHUNK;
const PFROM: u64 = PW - 24_000;
const PLAY: u64 = 640;

fn ported_rig(play_from: u64, play_len: u64) -> Rig {
    let rule = Rule::new(
        Figures::PORTED,
        Some(own(Mode::Mute, own_playback::PORTED_TAIL_FRAMES)),
    )
    .unwrap();
    let mut rig = Rig::with(rule, 128).play(play_from, play_from + play_len);
    rig.grant(PW);
    rig
}

fn ported_marked(end: u64) -> Said {
    marked(PFROM, end, grant_opening(PW), true)
}

#[test]
fn under_mute_a_short_play_starting_inside_the_wake_tail_holds_then_joins_the_command() {
    // The play starts 2 560 frames after the word's end and sounds to frame
    // 521 600: chunks 1005 to 1018 are read as zero.
    let mut rig = ported_rig(c(1005), PLAY);
    let said = rig.feed(954, &cat(&[run(0.9, 77), run(0.1, 8)]));
    assert_eq!(
        said,
        vec![
            (956, onset(PFROM, c(957))),
            (1012, held(PFROM, c(1005), PW, c(1005) + 128_000)),
            (1038, ported_marked(c(1031))),
        ]
    );
}

#[test]
fn under_mute_a_short_play_past_the_wake_tail_cuts_then_a_longer_utterance_follows() {
    // The play starts 10 240 frames after the word's end and sounds to frame
    // 529 280: chunks 1020 to 1033 are read as zero.
    let mut rig = ported_rig(c(1020), PLAY);
    let said = rig.feed(954, &cat(&[run(0.9, 92), run(0.1, 8)]));
    assert_eq!(
        said,
        vec![
            (956, onset(PFROM, c(957))),
            (1027, ported_marked(c(1020))),
            (1034, withdrawn(PFROM, c(1020))),
            (1053, ported_marked(c(1046))),
        ]
    );
}

#[test]
fn under_mute_a_long_play_past_the_wake_tail_settles_the_cut_utterance() {
    // The play sounds to frame 569 600, past the continuation's end.
    let mut rig = ported_rig(c(1020), c(1100) - c(1020));
    let said = rig.feed(954, &run(0.9, 170));
    assert_eq!(
        said,
        vec![
            (956, onset(PFROM, c(957))),
            (1027, ported_marked(c(1020))),
            (1058, settled(PFROM, c(1020))),
            (1058, closed(PFROM, c(1059), Closing::Heard)),
        ]
    );
}

#[test]
fn under_mute_a_long_play_inside_the_wake_tail_leaves_the_window_open_for_speech_after() {
    let mut rig = ported_rig(c(1005), c(1100) - c(1005));
    let said = rig.feed(954, &cat(&[run(0.9, 177), run(0.1, 8)]));
    assert_eq!(
        said,
        vec![
            (956, onset(PFROM, c(957))),
            (1012, held(PFROM, c(1005), PW, c(1005) + 128_000)),
            (1115, onset(c(1113) - 8_000, c(1116))),
            (1138, ported_marked(c(1131))),
        ]
    );
}

#[test]
fn under_mute_a_held_wake_with_nothing_past_the_tail_closes_at_its_re_dated_deadline() {
    let mut rig = ported_rig(c(1005), c(1100) - c(1005));
    let said = rig.feed(954, &cat(&[run(0.9, 159), run(0.1, 142)]));
    let deadline = c(1005) + 128_000;
    assert_eq!(
        said,
        vec![
            (956, onset(PFROM, c(957))),
            (1012, held(PFROM, c(1005), PW, deadline)),
            (1254, closed(PFROM, deadline, Closing::NothingHeard)),
        ]
    );
}

fn decline_on(
    capture: &mut Capture,
    stream: StreamKey,
    utterance: Span,
    readable_from: u64,
) -> Vec<Said> {
    let mut said = Vec::new();
    capture.declined(
        Message {
            stream,
            span: utterance,
            body: Decline { readable_from },
        },
        &mut |m| said.push(m),
    );
    said
}

fn decline(capture: &mut Capture, utterance: Span, readable_from: u64) -> Vec<Said> {
    decline_on(capture, HEARD, utterance, readable_from)
}

fn unopened(end: u64, deadline: u64) -> Said {
    Said::Unopened(message(span(end - 1_000, end), Unopened { deadline }))
}

/// The probabilities of a listen window from chunk 50: speech 52 to 56,
/// then silence past the settling.
fn listened_probs() -> Vec<f32> {
    cat(&[run(0.1, 2), run(0.9, 5), run(0.1, 7)])
}

/// The utterance [`listened_probs`] says.
fn listened() -> Span {
    span(c(52) - 100, c(57))
}

/// A listen window at chunk 50, to chunk 80, that hears [`listened`] and
/// closes `Heard` having read through chunk 64.
fn heard_listen(capture: &mut Capture) {
    listen(capture, c(50));
    let said = feed(capture, 50, &listened_probs());
    assert_eq!(
        said.last(),
        Some(&(63, closed(c(50), c(64), Closing::Heard)))
    );
}

/// The utterance [`heard_wake`] says.
fn commanded() -> Span {
    span(WAKE_RUN, c(111))
}

/// A grant at `W` whose window hears [`commanded`] and closes `Heard`
/// having read through chunk 118.
fn heard_wake(capture: &mut Capture) {
    grant(capture, W);
    let said = feed(capture, 90, &cat(&[run(0.1, 6), run(0.9, 15), run(0.1, 7)]));
    assert_eq!(
        said.last(),
        Some(&(117, closed(FROM, c(118), Closing::Heard)))
    );
}

#[test]
fn a_declined_listen_utterance_gives_the_window_back_to_its_own_deadline() {
    let mut capture = Capture::new();
    heard_listen(&mut capture);
    assert_eq!(
        decline(&mut capture, listened(), 0),
        vec![restored(c(64), c(80), Opening::Listen, Some(listened()))]
    );
    let retry = span(c(65) - 100, c(70));
    let said = feed(
        &mut capture,
        64,
        &cat(&[run(0.1, 1), run(0.9, 5), run(0.1, 7)]),
    );
    assert_eq!(
        said,
        vec![
            (66, onset(retry.start(), c(67))),
            (
                72,
                utterance(retry.start(), retry.end(), Opening::Listen, End::Speech)
            ),
            (76, settled(retry.start(), retry.end())),
            (76, closed(c(64), c(77), Closing::Heard)),
        ]
    );
    // A second decline comes back at the same deadline.
    assert_eq!(
        decline(&mut capture, retry, 0),
        vec![restored(c(77), c(80), Opening::Listen, Some(retry))]
    );
}

#[test]
fn a_declined_wake_utterance_gives_the_wait_back_dated_once_from_its_end() {
    let mut capture = Capture::new();
    heard_wake(&mut capture);
    // The command ended at chunk 111: the wait runs to 111 plus thirty.
    assert_eq!(
        decline(&mut capture, commanded(), 0),
        vec![restored(
            c(118),
            c(141),
            grant_opening(W),
            Some(commanded())
        )]
    );
    // The retry starts at its run, not at the window's `from`, and is no
    // wake word alone.
    let retry = span(c(120) - 100, c(125));
    let said = feed(
        &mut capture,
        118,
        &cat(&[run(0.1, 2), run(0.9, 5), run(0.1, 7)]),
    );
    assert_eq!(
        said,
        vec![
            (121, onset(retry.start(), c(122))),
            (
                127,
                utterance(retry.start(), retry.end(), grant_opening(W), End::Speech)
            ),
            (131, settled(retry.start(), retry.end())),
            (131, closed(c(118), c(132), Closing::Heard)),
        ]
    );
    // The retry's decline does not move the deadline.
    assert_eq!(
        decline(&mut capture, retry, 0),
        vec![restored(c(132), c(141), grant_opening(W), Some(retry))]
    );
}

#[test]
fn a_held_wake_then_a_command_dates_the_wait_from_the_command() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    let probs = cat(&[
        run(0.1, 6),
        run(0.9, 4),
        run(0.1, 10),
        run(0.9, 6),
        run(0.1, 7),
    ]);
    let said = feed(&mut capture, 90, &probs);
    assert_eq!(
        said.last(),
        Some(&(122, closed(FROM, c(123), Closing::Heard)))
    );
    let heard = span(WAKE_RUN, c(116));
    assert_eq!(
        decline(&mut capture, heard, 0),
        vec![restored(c(123), c(146), grant_opening(W), Some(heard))]
    );
}

#[test]
fn a_decline_of_another_utterance_or_with_nothing_spent_changes_nothing() {
    let mut idle = Capture::new();
    assert_eq!(decline(&mut idle, listened(), 0), vec![]);
    assert_eq!(idle, Capture::new());

    let mut capture = Capture::new();
    heard_listen(&mut capture);
    let before = capture.clone();
    assert_eq!(decline(&mut capture, span(c(52) - 100, c(58)), 0), vec![]);
    assert_eq!(decline_on(&mut capture, SCORED, listened(), 0), vec![]);
    assert_eq!(capture, before);
    // The spender's own decline still gives the wait back.
    assert_eq!(
        decline(&mut capture, listened(), 0),
        vec![restored(c(64), c(80), Opening::Listen, Some(listened()))]
    );
}

#[test]
fn a_decline_past_the_deadline_opens_and_closes_in_one_call() {
    for readable_from in [c(80), c(85)] {
        let mut capture = Capture::new();
        heard_listen(&mut capture);
        assert_eq!(
            decline(&mut capture, listened(), readable_from),
            vec![
                restored(
                    readable_from,
                    readable_from,
                    Opening::Listen,
                    Some(listened())
                ),
                closed(readable_from, readable_from, Closing::NothingHeard),
            ]
        );
        assert_eq!(capture, Capture::new());
        assert!(feed(&mut capture, 85, &run(0.9, 4)).is_empty());
    }
}

#[test]
fn a_readable_bound_past_read_moves_from_and_speech_across_it_is_said_from_there() {
    let mut capture = Capture::new();
    heard_wake(&mut capture);
    assert_eq!(
        decline(&mut capture, commanded(), c(122)),
        vec![restored(
            c(122),
            c(141),
            grant_opening(W),
            Some(commanded())
        )]
    );
    // Speech from chunk 120; chunks before `from` are not listened to.
    let said = feed(&mut capture, 120, &cat(&[run(0.9, 7), run(0.1, 7)]));
    assert_eq!(
        said,
        vec![
            (123, onset(c(122), c(124))),
            (
                129,
                utterance(c(122), c(127), grant_opening(W), End::Speech)
            ),
            (133, settled(c(122), c(127))),
            (133, closed(c(122), c(134), Closing::Heard)),
        ]
    );
}

#[test]
fn an_opening_or_a_discontinuity_forgets_the_wait_and_a_granted_command_does_not() {
    let openings: [fn(&mut Capture); 3] = [
        |capture| {
            grant(capture, W);
        },
        |capture| {
            listen(capture, c(70));
        },
        |capture| capture.discontinuity(&mut |_| {}),
    ];
    for open in openings {
        let mut capture = Capture::new();
        heard_listen(&mut capture);
        open(&mut capture);
        let before = capture.clone();
        assert_eq!(decline(&mut capture, listened(), 0), vec![]);
        assert_eq!(capture, before);
    }

    let mut capture = Capture::new();
    heard_listen(&mut capture);
    let mut said = Vec::new();
    capture
        .granted(&rule(), request(W, Meaning::Command), on(), 0, &mut |m| {
            said.push(m)
        })
        .unwrap();
    assert_eq!(said, vec![]);
    assert_eq!(
        decline(&mut capture, listened(), 0),
        vec![restored(c(64), c(80), Opening::Listen, Some(listened()))]
    );
}

#[test]
fn a_window_superseded_or_broken_keeps_nothing_for_its_utterance() {
    // An utterance said, not settled, when the window gives its place up.
    let unsettled = cat(&[run(0.1, 2), run(0.9, 5), run(0.1, 3)]);

    let mut capture = Capture::new();
    listen(&mut capture, c(50));
    feed(&mut capture, 50, &unsettled);
    grant(&mut capture, W);
    let said = feed(&mut capture, 90, &run(0.1, 40));
    assert_eq!(
        said.last(),
        Some(&(129, closed(FROM, DEADLINE, Closing::NothingHeard)))
    );
    assert_eq!(decline(&mut capture, listened(), 0), vec![]);

    let mut capture = Capture::new();
    listen(&mut capture, c(50));
    feed(&mut capture, 50, &unsettled);
    capture.discontinuity(&mut |_| {});
    assert_eq!(decline(&mut capture, listened(), 0), vec![]);
    assert_eq!(capture, Capture::new());
}

#[test]
fn speech_begun_before_the_decline_is_heard_whole_and_after_the_deadline_is_not() {
    let mut capture = Capture::new();
    heard_wake(&mut capture);
    decline(&mut capture, commanded(), 0);
    // Speech from chunk 119, which the person began while the turn decided.
    let retry = span(c(119) - 100, c(124));
    let said = feed(
        &mut capture,
        118,
        &cat(&[run(0.1, 1), run(0.9, 5), run(0.1, 3)]),
    );
    assert_eq!(
        said,
        vec![
            (120, onset(retry.start(), c(121))),
            (
                126,
                utterance(retry.start(), retry.end(), grant_opening(W), End::Speech)
            ),
        ]
    );

    let mut capture = Capture::new();
    heard_listen(&mut capture);
    decline(&mut capture, listened(), 0);
    let said = feed(&mut capture, 64, &cat(&[run(0.1, 16), run(0.9, 4)]));
    assert_eq!(
        said,
        vec![(79, closed(c(64), c(80), Closing::NothingHeard))]
    );
}

impl Rig {
    fn decline(&mut self, utterance: Span) -> Vec<Said> {
        decline(&mut self.capture, utterance, 0)
    }
}

#[test]
fn a_listen_window_given_back_over_a_play_closes_at_its_first_probability() {
    for mode in [Mode::Wake, Mode::Mute] {
        let mut rig = Rig::new(mode).play(c(66), c(70));
        rig.listen(c(50));
        rig.feed(50, &listened_probs());
        assert_eq!(rig.decline(listened()).len(), 1, "{mode:?}");
        assert_eq!(
            rig.feed(64, &run(0.9, 4)),
            vec![
                (65, onset(c(64), c(66))),
                (66, closed(c(64), c(67), Closing::Playback)),
            ],
            "{mode:?}"
        );
    }
}

#[test]
fn a_grant_s_wait_given_back_over_a_play_reads_under_wake_and_zeros_under_mute() {
    for (mode, expected) in [
        (Mode::Wake, vec![(119, onset(c(118), c(120)))]),
        (Mode::Mute, vec![]),
    ] {
        let mut rig = Rig::new(mode).play(c(118), c(140));
        rig.grant(W);
        rig.feed(90, &cat(&[run(0.1, 6), run(0.9, 15), run(0.1, 7)]));
        assert_eq!(rig.decline(commanded()).len(), 1, "{mode:?}");
        assert_eq!(rig.feed(118, &run(0.9, 3)), expected, "{mode:?}");
    }
}

#[test]
fn a_listen_request_a_wake_s_wait_outlasts_opens_nothing() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    feed(&mut capture, 90, &run(0.1, 5));
    let before = capture.clone();
    // Deadlines of chunk 129 and 130 against the grant's 130.
    for end in [c(99), c(100)] {
        assert_eq!(listen(&mut capture, end), vec![unopened(end, DEADLINE)]);
        assert_eq!(capture, before);
    }
    assert_eq!(
        listen(&mut capture, c(101)),
        vec![
            closed(FROM, c(95), Closing::Superseded),
            opened(c(101), c(131), Opening::Listen),
        ]
    );
}

#[test]
fn a_listen_request_over_a_wake_s_wait_given_back_follows_the_same_rule() {
    let mut capture = Capture::new();
    heard_wake(&mut capture);
    decline(&mut capture, commanded(), 0);
    let before = capture.clone();
    assert_eq!(listen(&mut capture, c(111)), vec![unopened(c(111), c(141))]);
    assert_eq!(capture, before);
    assert_eq!(
        listen(&mut capture, c(112)),
        vec![
            closed(c(118), c(118), Closing::Superseded),
            opened(c(112), c(142), Opening::Listen),
        ]
    );
}

#[test]
fn a_clone_with_a_wait_spent_continues_to_the_same_messages() {
    let mut capture = Capture::new();
    heard_wake(&mut capture);
    let mut twin = capture.clone();
    let declined = decline(&mut capture, commanded(), 0);
    assert_eq!(declined, decline(&mut twin, commanded(), 0));
    assert!(declined.len() <= 3);
    let rest = cat(&[run(0.1, 2), run(0.9, 5), run(0.1, 7)]);
    assert_eq!(feed(&mut capture, 118, &rest), feed(&mut twin, 118, &rest));
}

fn saved_bytes(capture: &Capture) -> Vec<u8> {
    let mut out = Vec::new();
    capture.save(&mut saved::Put::new(&mut out));
    out
}

/// The probabilities from chunk 90 of a grant at `W` under `Mute`: silence,
/// a command from chunk 101 to 108, a pause, speech resuming at 112 for two
/// chunks, then silence past the settling.
fn command_probs() -> Vec<f32> {
    cat(&[
        run(0.1, 11),
        run(0.9, 8),
        run(0.1, 3),
        run(0.9, 2),
        run(0.1, 10),
    ])
}

/// Hands `rig` the rest of a run from chunk `first`: the probabilities from
/// `probs`, the decline of the utterance that ended the run's window, and a
/// listen window's worth after it. Returns every message.
fn rest_of_run(rig: &mut Rig, first: u64, probs: &[f32], declined: Span) -> Vec<(u64, Said)> {
    let mut out = rig.feed(first, probs);
    let next = first + probs.len() as u64;
    out.extend(
        decline(&mut rig.capture, declined, 0)
            .into_iter()
            .map(|m| (next, m)),
    );
    out.extend(rig.feed(next, &cat(&[run(0.9, 4), run(0.1, 10)])));
    out
}

fn mute_rig() -> Rig {
    let mut rig = Rig::new(Mode::Mute).play(c(80), c(85)).play(c(118), c(119));
    rig.state(c(90));
    rig.grant(W);
    rig
}

#[test]
fn a_restored_capture_says_what_the_saved_one_would_at_each_point() {
    let probs = command_probs();
    let mut whole = mute_rig();
    let said = whole.feed(90, &probs);
    let declined = said
        .iter()
        .rev()
        .find_map(|(_, m)| match m {
            Said::Utterance(u) => Some(u.span),
            _ => None,
        })
        .expect("the run says an utterance");
    assert!(
        said.iter()
            .any(|(_, m)| matches!(m, Said::Closed(c) if c.body.reason == Closing::Heard)),
        "the run's window is heard"
    );
    // In silence, with speech begun, with an utterance unsettled, with the
    // window closed and its wait spent.
    for cut in [5, 13, 22, probs.len()] {
        let mut original = mute_rig();
        original.feed(90, &probs[..cut]);
        let bytes = saved_bytes(&original.capture);
        let mut back = Capture::new();
        let mut take = saved::Take::new(&bytes);
        back.restore(&mut take).unwrap();
        take.finish().unwrap();
        assert_eq!(saved_bytes(&back), bytes, "a second save at {cut}");
        let mut twin = Rig {
            rule: original.rule,
            capture: back,
            block: original.block,
            stated: original.stated,
            plays: original.plays.clone(),
        };
        let first = 90 + cut as u64;
        let expected = rest_of_run(&mut original, first, &probs[cut..], declined);
        assert_eq!(
            rest_of_run(&mut twin, first, &probs[cut..], declined),
            expected,
            "after a restore at {cut}"
        );
        assert!(
            expected
                .iter()
                .any(|(_, m)| matches!(m, Said::Opened(o) if o.body.restores.is_some())),
            "the decline gives the wait back after a restore at {cut}"
        );
    }
}

#[test]
fn restore_refuses_a_wrong_mark_and_short_bytes_changing_nothing() {
    let mut rig = mute_rig();
    rig.feed(90, &command_probs()[..13]);
    let bytes = saved_bytes(&rig.capture);
    let mut wrong_mark = bytes.clone();
    wrong_mark[1] ^= 1;
    let mut offered = mute_rig();
    offered.feed(90, &command_probs()[..5]);
    let before = saved_bytes(&offered.capture);
    for (bad, refused) in [
        (
            &wrong_mark[..],
            Some(saved::Refused::Mark {
                expected: u32::from_le_bytes(*b"cap1"),
                found: u32::from_le_bytes(*b"cap1") ^ 0x100,
            }),
        ),
        (&bytes[..bytes.len() - 1], None),
        (&bytes[..40], None),
    ] {
        let mut take = saved::Take::new(bad);
        let got = offered.capture.restore(&mut take);
        match refused {
            Some(refused) => assert_eq!(got, Err(refused)),
            None => assert!(matches!(got, Err(saved::Refused::Short { .. })), "{got:?}"),
        }
        assert_eq!(take.left(), bad.len(), "nothing consumed");
        assert_eq!(saved_bytes(&offered.capture), before);
    }
    let mut twin = mute_rig();
    twin.feed(90, &command_probs()[..5]);
    let rest = &command_probs()[5..];
    assert_eq!(offered.feed(95, rest), twin.feed(95, rest));
}

#[test]
fn a_window_whose_read_is_before_its_from_is_refused() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    let bytes = saved_bytes(&capture);
    // The window's `read`, after the mark, the flag, what it listens on,
    // its route and its opening.
    let read_at = 4 + 1 + (4 + 8 + 1 + 4) + (8 + "assistant".len()) + (1 + 4 + 16 + 8) + 16;
    let from = u64::from_le_bytes(bytes[read_at - 16..read_at - 8].try_into().unwrap());
    let read = u64::from_le_bytes(bytes[read_at..read_at + 8].try_into().unwrap());
    assert_eq!((from, read), (W - 10 * CHUNK, W - 10 * CHUNK));
    let mut bad = bytes.clone();
    bad[read_at..read_at + 8].copy_from_slice(&(from - 1).to_le_bytes());
    let mut back = Capture::new();
    let mut take = saved::Take::new(&bad);
    assert_eq!(
        back.restore(&mut take),
        Err(saved::Refused::Value { what: "window" })
    );
    assert_eq!(back, Capture::new());
}

#[test]
fn the_value_types_read_back_and_bad_ones_are_refused() {
    let body = Utterance {
        channel: 3,
        direction: DIRECTION,
        route: Route::new("kitchen").unwrap(),
        opening: grant_opening(W),
        end: End::Capped,
        over_playback: Some(true),
    };
    let listened = Utterance {
        opening: Opening::Listen,
        end: End::Speech,
        over_playback: None,
        ..body
    };
    for u in [body, listened] {
        let mut out = Vec::new();
        u.save(&mut saved::Put::new(&mut out));
        let mut take = saved::Take::new(&out);
        assert_eq!(Utterance::restore(&mut take), Ok(u));
        take.finish().unwrap();
        let mut last = out.clone();
        *last.last_mut().unwrap() = 3;
        let mut take = saved::Take::new(&last);
        assert_eq!(
            Utterance::restore(&mut take),
            Err(saved::Refused::Value {
                what: "utterance's playback"
            })
        );
        assert_eq!(take.left(), last.len());
        // The end's tag is the byte before the playback's.
        let mut end = out.clone();
        let at = end.len() - 2;
        end[at] = 2;
        let mut take = saved::Take::new(&end);
        assert_eq!(
            Utterance::restore(&mut take),
            Err(saved::Refused::Value {
                what: "utterance's end"
            })
        );
        assert_eq!(take.left(), end.len());
    }
    let long = "r".repeat(ROUTE_BYTES + 1);
    for name in [&b""[..], &[0xff, 0xfe][..], long.as_bytes()] {
        let mut out = Vec::new();
        saved::Put::new(&mut out).bytes(name);
        let mut take = saved::Take::new(&out);
        assert_eq!(
            Route::restore(&mut take),
            Err(saved::Refused::Value { what: "route" })
        );
        assert_eq!(take.left(), out.len());
    }
    let mut take = saved::Take::new(&[3]);
    assert_eq!(
        Opening::restore(&mut take),
        Err(saved::Refused::Value { what: "opening" })
    );
    assert_eq!(take.left(), 1);
}

// A barge: speech that cut the source's own reply.

fn barge_request(run: Span, route: &str, readable_from: u64) -> Message<Barged<'_>> {
    Message {
        stream: HEARD,
        span: run,
        body: Barged {
            channel: CHANNEL,
            direction: DIRECTION,
            route,
            readable_from,
        },
    }
}

fn barge_under(rule: &Rule, capture: &mut Capture, run: Span, readable_from: u64) -> Vec<Said> {
    let mut said = Vec::new();
    capture
        .barged(
            rule,
            barge_request(run, "assistant", readable_from),
            &mut |m| said.push(m),
        )
        .unwrap();
    said
}

fn barge(capture: &mut Capture, run: Span, readable_from: u64) -> Vec<Said> {
    barge_under(&rule(), capture, run, readable_from)
}

/// The run of speech that cut: chunks 52 to 55.
fn cutting() -> Span {
    span(c(52), c(56))
}

#[test]
fn a_barge_opens_from_a_preroll_before_its_run_to_the_command_wait_after() {
    let mut capture = Capture::new();
    assert_eq!(
        barge(&mut capture, cutting(), 0),
        vec![opened(c(52) - 100, c(86), Opening::Barge)]
    );

    // The earliest frame still readable raises the start.
    let mut capture = Capture::new();
    assert_eq!(
        barge(&mut capture, cutting(), c(53)),
        vec![opened(c(53), c(86), Opening::Barge)]
    );

    // Both ends saturate.
    let mut capture = Capture::new();
    assert_eq!(
        barge(&mut capture, span(50, u64::MAX - 10), 0),
        vec![opened(0, u64::MAX, Opening::Barge)]
    );

    // A readable bound past the deadline opens an empty window there.
    let mut capture = Capture::new();
    assert_eq!(
        barge(&mut capture, cutting(), c(90)),
        vec![opened(c(90), c(90), Opening::Barge)]
    );
}

#[test]
fn a_barge_s_utterance_starts_at_its_run_and_a_short_run_is_never_held() {
    let from = c(52) - 100;
    let mut capture = Capture::new();
    barge(&mut capture, cutting(), 0);
    // Speech as short as a wake word alone.
    let said = feed(&mut capture, 52, &cat(&[run(0.9, 2), run(0.1, 7)]));
    assert_eq!(
        said,
        vec![
            (53, onset(from, c(54))),
            (56, utterance(from, c(54), Opening::Barge, End::Speech)),
            (60, settled(from, c(54))),
            (60, closed(from, c(61), Closing::Heard)),
        ]
    );

    // Nothing heard closes at the deadline.
    let mut capture = Capture::new();
    barge(&mut capture, cutting(), 0);
    assert_eq!(
        feed(&mut capture, 52, &run(0.1, 34)),
        vec![(85, closed(from, c(86), Closing::NothingHeard))]
    );
}

#[test]
fn a_barge_window_is_not_closed_by_the_reply_it_cut_in_either_mode() {
    for mode in [Mode::Wake, Mode::Mute] {
        let mut rig = Rig::new(mode).play(c(40), c(70));
        rig.state(c(52));
        let said = barge_under(&rig.rule, &mut rig.capture, cutting(), 0);
        assert_eq!(said.len(), 1, "{mode:?}");
        let said = rig.feed(52, &run(0.1, 4));
        assert_eq!(said, vec![], "{mode:?}");
        assert!(rig.capture.window.is_some(), "{mode:?}");
    }

    // Under `Wake` speech over the dying reply is heard and marked.
    let from = c(52) - 100;
    let mut rig = Rig::new(Mode::Wake).play(c(40), c(70));
    barge_under(&rig.rule, &mut rig.capture, cutting(), 0);
    let said = rig.feed(52, &cat(&[run(0.9, 5), run(0.1, 7)]));
    assert_eq!(
        said,
        vec![
            (53, onset(from, c(54))),
            (59, marked(from, c(57), Opening::Barge, true)),
            (63, settled(from, c(57))),
            (63, closed(from, c(64), Closing::Heard)),
        ]
    );
}

#[test]
fn a_barge_s_utterance_withdrawn_and_said_again_keeps_its_opening() {
    let from = c(52) - 100;
    let mut capture = Capture::new();
    barge(&mut capture, cutting(), 0);
    let probs = cat(&[run(0.9, 4), run(0.1, 3), run(0.9, 3), run(0.1, 7)]);
    let said = feed(&mut capture, 52, &probs);
    assert_eq!(
        said,
        vec![
            (53, onset(from, c(54))),
            (58, utterance(from, c(56), Opening::Barge, End::Speech)),
            (59, withdrawn(from, c(56))),
            (64, utterance(from, c(62), Opening::Barge, End::Speech)),
            (68, settled(from, c(62))),
            (68, closed(from, c(69), Closing::Heard)),
        ]
    );
}

#[test]
fn a_declined_barge_gives_its_window_back_to_its_own_deadline() {
    let from = c(52) - 100;
    let mut capture = Capture::new();
    barge(&mut capture, cutting(), 0);
    feed(&mut capture, 52, &cat(&[run(0.9, 5), run(0.1, 7)]));
    let heard = span(from, c(57));
    assert_eq!(
        decline(&mut capture, heard, 0),
        vec![restored(c(64), c(86), Opening::Barge, Some(heard))]
    );
}

#[test]
fn a_barge_supersedes_a_window_and_a_listen_or_a_grant_supersedes_it() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    feed(&mut capture, 90, &run(0.1, 5));
    let run_ = span(c(96), c(100));
    assert_eq!(
        barge(&mut capture, run_, 0),
        vec![
            closed(FROM, c(95), Closing::Superseded),
            opened(c(96) - 100, c(130), Opening::Barge),
        ]
    );

    // A listen request supersedes it even where its deadline is earlier.
    let mut capture = Capture::new();
    barge(&mut capture, cutting(), 0);
    assert_eq!(
        listen(&mut capture, c(53)),
        vec![
            closed(c(52) - 100, c(52) - 100, Closing::Superseded),
            opened(c(53), c(83), Opening::Listen),
        ]
    );

    let mut capture = Capture::new();
    barge(&mut capture, span(c(92), c(96)), 0);
    assert_eq!(
        grant(&mut capture, W),
        vec![
            closed(c(92) - 100, c(92) - 100, Closing::Superseded),
            opened(FROM, DEADLINE, grant_opening(W)),
        ]
    );
}

#[test]
fn a_barge_with_a_route_refused_changes_nothing() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    let before = capture.clone();
    let mut said = Vec::new();
    assert_eq!(
        capture.barged(&rule(), barge_request(cutting(), "", 0), &mut |m| {
            said.push(m)
        }),
        Err(CaptureError::Route(RouteError::Empty))
    );
    assert_eq!(said, vec![]);
    assert_eq!(capture, before);
}

#[test]
fn a_barge_window_and_its_utterance_save_and_restore() {
    let mut capture = Capture::new();
    barge(&mut capture, cutting(), 0);
    feed(&mut capture, 52, &run(0.9, 3));
    let bytes = saved_bytes(&capture);
    let mut back = Capture::new();
    back.restore(&mut saved::Take::new(&bytes)).unwrap();
    assert_eq!(back, capture);
    let rest = cat(&[run(0.9, 2), run(0.1, 7)]);
    assert_eq!(feed(&mut back, 55, &rest), feed(&mut capture, 55, &rest));

    let body = Utterance {
        channel: 1,
        direction: DIRECTION,
        route: route(),
        opening: Opening::Barge,
        end: End::Speech,
        over_playback: Some(true),
    };
    let mut out = Vec::new();
    body.save(&mut saved::Put::new(&mut out));
    let mut take = saved::Take::new(&out);
    assert_eq!(Utterance::restore(&mut take), Ok(body));
    take.finish().unwrap();
}

#[test]
fn an_ear_reads_back_and_another_mark_or_short_bytes_are_refused() {
    let ear = Ear {
        stream: HEARD,
        channel: CHANNEL,
        direction: DIRECTION,
        route: Route::new("kitchen").unwrap(),
    };
    let mut out = Vec::new();
    ear.save(&mut saved::Put::new(&mut out));
    let mut take = saved::Take::new(&out);
    assert_eq!(Ear::restore(&mut take), Ok(ear));
    take.finish().unwrap();

    let mut other = out.clone();
    other[0] ^= 0xff;
    let mut take = saved::Take::new(&other);
    assert!(matches!(
        Ear::restore(&mut take),
        Err(saved::Refused::Mark { .. })
    ));
    assert_eq!(take.left(), other.len());

    let short = &out[..out.len() - 1];
    let mut take = saved::Take::new(short);
    assert!(matches!(
        Ear::restore(&mut take),
        Err(saved::Refused::Short { .. })
    ));
    assert_eq!(take.left(), short.len());
}

// A window raised to the earliest frame its caller can still read.

#[test]
fn a_grant_raised_inside_its_back_reach_opens_and_says_from_the_bound() {
    let from = c(94);
    let mut capture = Capture::new();
    assert_eq!(
        grant_from(&mut capture, W, from),
        vec![opened(from, DEADLINE, grant_opening(W))]
    );
    // Speech from chunk 90: the chunks before `from` are not read, and the
    // utterance holding the wake's end starts at `from`.
    let said = feed(&mut capture, 90, &cat(&[run(0.9, 19), run(0.1, 7)]));
    assert_eq!(
        said,
        vec![
            (95, onset(from, c(96))),
            (111, utterance(from, c(109), grant_opening(W), End::Speech)),
            (115, settled(from, c(109))),
            (115, closed(from, c(116), Closing::Heard)),
        ]
    );

    // No speech by the wake's end: the utterance starts at `from`.
    let mut capture = Capture::new();
    grant_from(&mut capture, W, from);
    let said = feed(
        &mut capture,
        90,
        &cat(&[run(0.1, 15), run(0.9, 6), run(0.1, 3)]),
    );
    assert_eq!(
        said,
        vec![
            (106, onset(c(105) - 100, c(107))),
            (113, utterance(from, c(111), grant_opening(W), End::Speech)),
        ]
    );

    // The wake word alone is held from `from`.
    let mut capture = Capture::new();
    grant_from(&mut capture, W, from);
    let said = feed(&mut capture, 90, &cat(&[run(0.9, 8), run(0.1, 3)]));
    assert_eq!(
        said,
        vec![
            (95, onset(from, c(96))),
            (100, held(from, c(98), W, c(98) + 30 * CHUNK)),
        ]
    );
}

#[test]
fn a_grant_raised_past_the_wake_s_end_says_an_utterance_from_the_bound() {
    let from = c(105);
    let mut capture = Capture::new();
    assert_eq!(
        grant_from(&mut capture, W, from),
        vec![opened(from, DEADLINE, grant_opening(W))]
    );
    let said = feed(&mut capture, 100, &cat(&[run(0.9, 11), run(0.1, 3)]));
    assert_eq!(
        said,
        vec![
            (106, onset(from, c(107))),
            (113, utterance(from, c(111), grant_opening(W), End::Speech)),
        ]
    );
}

#[test]
fn a_grant_raised_past_its_deadline_opens_empty_and_closes_nothing_heard() {
    let from = c(135);
    let mut capture = Capture::new();
    assert_eq!(
        grant_from(&mut capture, W, from),
        vec![opened(from, from, grant_opening(W))]
    );
    assert_eq!(
        feed(&mut capture, 134, &run(0.1, 2)),
        vec![(135, closed(from, c(136), Closing::NothingHeard))]
    );
    assert_eq!(capture, Capture::new());
}

fn listen_from(capture: &mut Capture, end: u64, readable_from: u64) -> Vec<Said> {
    let mut said = Vec::new();
    capture
        .listen(
            &rule(),
            listen_request_from(end, "assistant", readable_from),
            &mut |m| said.push(m),
        )
        .unwrap();
    said
}

#[test]
fn a_listen_request_raised_past_its_span_keeps_its_deadline() {
    let mut capture = Capture::new();
    assert_eq!(
        listen_from(&mut capture, c(50), c(55)),
        vec![opened(c(55), c(80), Opening::Listen)]
    );
    // Speech before `from` is not read.
    assert_eq!(
        feed(&mut capture, 50, &cat(&[run(0.9, 5), run(0.1, 25)])),
        vec![(79, closed(c(55), c(80), Closing::NothingHeard))]
    );

    // Raised past its deadline, it opens empty and closes at the first
    // probability it reads.
    let mut capture = Capture::new();
    assert_eq!(
        listen_from(&mut capture, c(50), c(85)),
        vec![opened(c(85), c(85), Opening::Listen)]
    );
    assert_eq!(
        feed(&mut capture, 84, &run(0.1, 2)),
        vec![(85, closed(c(85), c(86), Closing::NothingHeard))]
    );
    assert_eq!(capture, Capture::new());
}

#[test]
fn a_raised_listen_request_over_a_wake_s_window_is_compared_by_its_own_deadline() {
    let mut capture = Capture::new();
    grant(&mut capture, W);
    feed(&mut capture, 90, &run(0.1, 5));
    let before = capture.clone();
    assert_eq!(
        listen_from(&mut capture, c(99), c(110)),
        vec![unopened(c(99), DEADLINE)]
    );
    assert_eq!(capture, before);
    // Raised past its own deadline, it is compared at its start.
    assert_eq!(
        listen_from(&mut capture, c(50), c(125)),
        vec![unopened(c(50), DEADLINE)]
    );
    assert_eq!(capture, before);
    assert_eq!(
        listen_from(&mut capture, c(101), c(110)),
        vec![
            closed(FROM, c(95), Closing::Superseded),
            opened(c(110), c(131), Opening::Listen),
        ]
    );

    let mut capture = Capture::new();
    grant(&mut capture, W);
    feed(&mut capture, 90, &run(0.1, 5));
    assert_eq!(
        listen_from(&mut capture, c(50), c(135)),
        vec![
            closed(FROM, c(95), Closing::Superseded),
            opened(c(135), c(135), Opening::Listen),
        ]
    );
}

#[test]
fn a_raised_grant_s_window_saves_and_restores() {
    let mut capture = Capture::new();
    grant_from(&mut capture, W, c(94));
    feed(&mut capture, 90, &run(0.9, 7));
    let bytes = saved_bytes(&capture);
    let mut back = Capture::new();
    back.restore(&mut saved::Take::new(&bytes)).unwrap();
    assert_eq!(back, capture);
    let rest = cat(&[run(0.9, 12), run(0.1, 7)]);
    let said = feed(&mut back, 97, &rest);
    assert_eq!(said, feed(&mut capture, 97, &rest));
    assert_eq!(
        said.last(),
        Some(&(115, closed(c(94), c(116), Closing::Heard)))
    );
}
