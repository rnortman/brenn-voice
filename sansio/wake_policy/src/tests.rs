use super::*;

const WORD: &str = "hey_brenn";
const OTHER: &str = "lights_off";
const WINDOW: u64 = 9600;
const SPAN: u64 = 31_840;

const COMMAND: [WordPolicy<'static>; 1] = [WordPolicy {
    word: WORD,
    meaning: Meaning::Command,
    level_floor: None,
}];

fn policy(words: &'static [WordPolicy<'static>]) -> Policy<'static> {
    Policy::new(words, WINDOW).unwrap()
}

/// A claim of `word` on `stream`, `channel`, whose span ends at `end`.
fn claim_of(
    word: &'static str,
    stream: u32,
    end: u64,
    channel: usize,
    score: f32,
    level: f32,
) -> Message<WakeClaim<'static>> {
    Message {
        stream: StreamKey(stream),
        span: Span::new(end - SPAN, end).unwrap(),
        body: WakeClaim {
            word,
            channel,
            score,
            level,
            direction: Direction::FixedBeam {
                angle: channel as f32 * 0.5,
            },
            wake_end: end - 1280,
        },
    }
}

fn claim(end: u64, channel: usize, score: f32, level: f32) -> Message<WakeClaim<'static>> {
    claim_of(WORD, 1, end, channel, score, level)
}

/// What one run says: each claim handed in, then the bound `end`.
fn run(
    policy: Policy<'static>,
    claims: &[Message<WakeClaim<'static>>],
    end: u64,
) -> Vec<Said<'static>> {
    let mut state = Pending::<16>::new();
    let mut out = Vec::new();
    for c in claims {
        state.claim(policy, *c, &mut |m| out.push(m)).unwrap();
    }
    state
        .heard_through(policy, end, &mut |m| out.push(m))
        .unwrap();
    out
}

/// The (stream, span end, channel, reason) of a drop, or of a request with
/// no reason.
fn shape(said: &Said<'_>) -> (u32, u64, usize, Option<Reason>) {
    match said {
        Said::Request(m) => (m.stream.0, m.span.end(), m.body.claim.channel, None),
        Said::Dropped(m) => (
            m.stream.0,
            m.span.end(),
            m.body.claim.channel,
            Some(m.body.reason),
        ),
    }
}

fn shapes(said: &[Said<'_>]) -> Vec<(u32, u64, usize, Option<Reason>)> {
    said.iter().map(shape).collect()
}

#[test]
fn one_claim_past_its_window_is_one_request_carrying_it_whole() {
    static ADDRESS: [WordPolicy<'static>; 1] = [WordPolicy {
        word: WORD,
        meaning: Meaning::Address { route: "kitchen" },
        level_floor: None,
    }];
    for (words, meaning) in [
        (&COMMAND, Meaning::Command),
        (&ADDRESS, Meaning::Address { route: "kitchen" }),
    ] {
        let given = claim(100_000, 2, 0.9, 1e-4);
        let out = run(policy(words), &[given], 100_000 + WINDOW);
        assert_eq!(
            out,
            vec![Said::Request(Message {
                stream: given.stream,
                span: given.span,
                body: WakeRequest {
                    claim: given.body,
                    meaning,
                    claims: 1,
                },
            })]
        );
    }
}

#[test]
fn a_request_carries_the_policys_word_and_borrows_nothing_of_the_claim() {
    let p = policy(&COMMAND);
    let name = String::from(WORD);
    let mut state = Pending::<4>::new();
    let mut out = Vec::new();
    let mut given = claim(50_000, 0, 0.8, 1e-4);
    given.body.word = name.as_str();
    state.claim(p, given, &mut |m| out.push(m)).unwrap();
    drop(name);
    state
        .heard_through(p, 50_000 + WINDOW, &mut |m| out.push(m))
        .unwrap();
    let Said::Request(request) = out[0] else {
        panic!("{out:?}")
    };
    assert!(core::ptr::eq(request.body.claim.word, COMMAND[0].word));
}

#[test]
fn a_saying_on_five_channels_is_one_request_for_the_highest_score() {
    let base = 200_000;
    let scores = [0.6, 0.95, 0.7, 0.8, 0.5];
    for offsets in [
        [0, 2560, 2560, 0, 1280],
        [0, 0, 0, 0, 0],
        [0, 6400, 3200, 1280, 5120],
    ] {
        let claims: Vec<_> = (0..5)
            .map(|c| claim(base + offsets[c], c, scores[c], 1e-4))
            .collect();
        let out = run(policy(&COMMAND), &claims, base + WINDOW);
        let mut dropped: Vec<_> = [0, 2, 3, 4]
            .iter()
            .map(|&c| (1, base + offsets[c], c, Some(Reason::SameSaying)))
            .collect();
        dropped.sort_by_key(|&(_, end, channel, _)| (end, channel));
        dropped.push((1, base + offsets[1], 1, None));
        assert_eq!(shapes(&out), dropped, "offsets {offsets:?}");
        let Said::Request(request) = out[4] else {
            panic!("{out:?}")
        };
        assert_eq!(request.body.claims, 5);
    }
}

/// Every order of `items`.
fn permutations<T: Copy>(items: &[T]) -> Vec<Vec<T>> {
    if items.len() <= 1 {
        return vec![items.to_vec()];
    }
    let mut all = Vec::new();
    for i in 0..items.len() {
        let mut rest = items.to_vec();
        let first = rest.remove(i);
        for mut tail in permutations(&rest) {
            tail.insert(0, first);
            all.push(tail);
        }
    }
    all
}

#[test]
fn the_order_handed_in_and_the_bounds_stated_change_nothing() {
    let p = policy(&COMMAND);
    let base = 300_000;
    let offsets = [0, 2560, 2560, 0, 1280];
    let scores = [0.6, 0.7, 0.7, 0.9, 0.5];
    let claims: Vec<_> = (0..5)
        .map(|c| claim(base + offsets[c], c, scores[c], 1e-4 * (c + 1) as f32))
        .collect();
    let expected = run(p, &claims, base + WINDOW);
    assert_eq!(expected.len(), 5);

    for order in permutations(&[0, 1, 2, 3, 4]) {
        let handed: Vec<_> = order.iter().map(|&c| claims[c]).collect();
        assert_eq!(run(p, &handed, base + WINDOW), expected, "{order:?}");

        // A bound after every claim: just short of every claim not yet
        // handed in, which is a true statement.
        let mut state = Pending::<16>::new();
        let mut out = Vec::new();
        for (i, c) in handed.iter().enumerate() {
            state.claim(p, *c, &mut |m| out.push(m)).unwrap();
            if let Some(next) = handed[i + 1..].iter().map(|c| c.span.end()).min() {
                state
                    .heard_through(p, next - 1, &mut |m| out.push(m))
                    .unwrap();
            }
        }
        state
            .heard_through(p, base + WINDOW, &mut |m| out.push(m))
            .unwrap();
        assert_eq!(out, expected, "bounds after each, {order:?}");
    }
}

#[test]
fn ties_keep_the_higher_level_then_the_lower_channel() {
    let p = policy(&COMMAND);
    let end = 400_000;

    let out = run(
        p,
        &[claim(end, 0, 0.8, 1e-5), claim(end, 1, 0.8, 1e-4)],
        end + WINDOW,
    );
    assert_eq!(
        shapes(&out),
        vec![(1, end, 0, Some(Reason::SameSaying)), (1, end, 1, None)]
    );

    let out = run(
        p,
        &[claim(end, 3, 0.8, 1e-4), claim(end, 1, 0.8, 1e-4)],
        end + WINDOW,
    );
    assert_eq!(
        shapes(&out),
        vec![(1, end, 3, Some(Reason::SameSaying)), (1, end, 1, None)]
    );
}

#[test]
fn claims_alike_on_two_streams_keep_and_order_the_one_handed_in_first() {
    let p = policy(&COMMAND);
    let end = 500_000;
    let a = claim_of(WORD, 7, end, 2, 0.8, 1e-4);
    let b = claim_of(WORD, 3, end, 2, 0.8, 1e-4);

    for (first, second) in [(a, b), (b, a)] {
        let out = run(p, &[first, second], end + WINDOW);
        assert_eq!(
            shapes(&out),
            vec![
                (second.stream.0, end, 2, Some(Reason::SameSaying)),
                (first.stream.0, end, 2, None),
            ]
        );

        // With a third claim kept, both are dropped, the first handed first.
        let best = claim(end, 4, 0.99, 1e-4);
        let out = run(p, &[best, first, second], end + WINDOW);
        assert_eq!(
            shapes(&out),
            vec![
                (first.stream.0, end, 2, Some(Reason::SameSaying)),
                (second.stream.0, end, 2, Some(Reason::SameSaying)),
                (1, end, 4, None),
            ]
        );
    }
}

#[test]
fn a_level_floor_drops_the_claims_below_it() {
    static FLOORED: [WordPolicy<'static>; 1] = [WordPolicy {
        word: WORD,
        meaning: Meaning::Command,
        level_floor: Some(1e-4),
    }];
    let floor = Reason::Level { floor: 1e-4 };
    let p = policy(&FLOORED);
    let end = 600_000;

    // A quiet high score is dropped for its level; the louder claims compete.
    let out = run(
        p,
        &[
            claim(end, 0, 0.99, 1e-6),
            claim(end + 1280, 1, 0.7, 1e-3),
            claim(end + 2560, 2, 0.9, 1e-4),
        ],
        end + WINDOW,
    );
    assert_eq!(
        shapes(&out),
        vec![
            (1, end, 0, Some(floor)),
            (1, end + 1280, 1, Some(Reason::SameSaying)),
            (1, end + 2560, 2, None),
        ]
    );
    let Said::Request(request) = out[2] else {
        panic!("{out:?}")
    };
    assert_eq!(request.body.claims, 2);
    assert_eq!(request.body.claim.level, 1e-4, "exactly at the floor");

    // A saying wholly below the floor makes no request.
    let out = run(
        p,
        &[claim(end, 0, 0.9, 1e-6), claim(end, 1, 0.8, 9.9e-5)],
        end + WINDOW,
    );
    assert_eq!(
        shapes(&out),
        vec![(1, end, 0, Some(floor)), (1, end, 1, Some(floor))]
    );

    // A word with no floor drops nothing for its level.
    let out = run(
        policy(&COMMAND),
        &[claim(end, 0, 0.9, 0.0), claim(end, 1, 0.8, 1e-9)],
        end + WINDOW,
    );
    assert_eq!(
        shapes(&out),
        vec![(1, end, 1, Some(Reason::SameSaying)), (1, end, 0, None)]
    );
}

#[test]
fn the_window_ends_at_the_anchor_plus_the_saying_frames() {
    let p = policy(&COMMAND);
    let anchor = 700_000;
    let claims = [
        claim(anchor, 0, 0.6, 1e-4),
        claim(anchor + WINDOW, 1, 0.7, 1e-4),
        claim(anchor + WINDOW + 1, 2, 0.8, 1e-4),
    ];
    let mut state = Pending::<8>::new();
    let mut out = Vec::new();
    for c in claims {
        state.claim(p, c, &mut |m| out.push(m)).unwrap();
    }
    state
        .heard_through(p, anchor + WINDOW - 1, &mut |m| out.push(m))
        .unwrap();
    assert!(out.is_empty(), "{out:?}");
    state
        .heard_through(p, anchor + WINDOW, &mut |m| out.push(m))
        .unwrap();
    assert_eq!(
        shapes(&out),
        vec![
            (1, anchor, 0, Some(Reason::SameSaying)),
            (1, anchor + WINDOW, 1, None),
        ]
    );
    out.clear();
    state
        .heard_through(p, anchor + 2 * WINDOW, &mut |m| out.push(m))
        .unwrap();
    assert!(out.is_empty(), "the second saying's window is still open");
    state
        .heard_through(p, anchor + 2 * WINDOW + 1, &mut |m| out.push(m))
        .unwrap();
    assert_eq!(shapes(&out), vec![(1, anchor + WINDOW + 1, 2, None)]);
}

#[test]
fn a_long_block_with_two_sayings_decides_each_from_its_own_claims() {
    let p = policy(&COMMAND);
    let first = 800_000;
    let second = first + 160_000;
    let out = run(
        p,
        &[
            claim(second, 0, 0.9, 1e-4),
            claim(first + 2560, 1, 0.7, 1e-4),
            claim(first, 0, 0.8, 1e-4),
            claim(second + 1280, 1, 0.6, 1e-4),
        ],
        second + WINDOW,
    );
    assert_eq!(
        shapes(&out),
        vec![
            (1, first + 2560, 1, Some(Reason::SameSaying)),
            (1, first, 0, None),
            (1, second + 1280, 1, Some(Reason::SameSaying)),
            (1, second, 0, None),
        ]
    );
}

#[test]
fn two_words_decide_separately_in_order_of_anchor() {
    static TWO: [WordPolicy<'static>; 2] = [
        WordPolicy {
            word: WORD,
            meaning: Meaning::Address { route: "assistant" },
            level_floor: None,
        },
        WordPolicy {
            word: OTHER,
            meaning: Meaning::Command,
            level_floor: None,
        },
    ];
    let p = policy(&TWO);
    let end = 900_000;
    let out = run(
        p,
        &[
            claim_of(WORD, 1, end + 1280, 0, 0.9, 1e-4),
            claim_of(OTHER, 1, end, 1, 0.8, 1e-4),
            claim_of(WORD, 1, end + 2560, 1, 0.7, 1e-4),
            claim_of(OTHER, 1, end + 1280, 2, 0.6, 1e-4),
        ],
        end + 1280 + WINDOW,
    );
    let words: Vec<_> = out
        .iter()
        .map(|s| match s {
            Said::Request(m) => (
                m.body.claim.word,
                Some(m.body.meaning),
                m.body.claim.channel,
            ),
            Said::Dropped(m) => (m.body.claim.word, None, m.body.claim.channel),
        })
        .collect();
    assert_eq!(
        words,
        vec![
            (OTHER, None, 2),
            (OTHER, Some(Meaning::Command), 1),
            (WORD, None, 1),
            (WORD, Some(Meaning::Address { route: "assistant" }), 0),
        ]
    );

    // Equal anchors: the policy's order.
    let out = run(
        p,
        &[
            claim_of(OTHER, 1, end, 1, 0.8, 1e-4),
            claim_of(WORD, 1, end, 0, 0.9, 1e-4),
        ],
        end + WINDOW,
    );
    let words: Vec<_> = out
        .iter()
        .map(|s| match s {
            Said::Request(m) => m.body.claim.word,
            Said::Dropped(m) => m.body.claim.word,
        })
        .collect();
    assert_eq!(words, vec![WORD, OTHER]);
}

#[test]
fn a_late_claim_is_said_late_and_changes_nothing_pending() {
    let p = policy(&COMMAND);
    let end = 1_000_000;
    let mut state = Pending::<8>::new();
    let mut out = Vec::new();
    state
        .claim(p, claim(end, 0, 0.6, 1e-4), &mut |m| out.push(m))
        .unwrap();
    state.heard_through(p, end, &mut |m| out.push(m)).unwrap();
    let before = state.clone();
    for late in [end - 1, end] {
        state
            .claim(p, claim(late, 1, 0.99, 1e-4), &mut |m| out.push(m))
            .unwrap();
    }
    assert_eq!(state, before);
    assert_eq!(
        shapes(&out),
        vec![
            (1, end - 1, 1, Some(Reason::Late)),
            (1, end, 1, Some(Reason::Late)),
        ]
    );
    out.clear();
    state
        .heard_through(p, end + WINDOW, &mut |m| out.push(m))
        .unwrap();
    assert_eq!(shapes(&out), vec![(1, end, 0, None)]);
}

#[test]
fn a_discontinuity_decides_what_is_pending_and_forgets_the_bound() {
    let p = policy(&COMMAND);
    let end = 1_100_000;
    let mut state = Pending::<8>::new();
    let mut out = Vec::new();
    state
        .claim(p, claim(end, 0, 0.6, 1e-4), &mut |m| out.push(m))
        .unwrap();
    state
        .claim(p, claim(end + 1280, 1, 0.7, 1e-4), &mut |m| out.push(m))
        .unwrap();
    state
        .heard_through(p, end + 1280, &mut |m| out.push(m))
        .unwrap();
    assert!(out.is_empty());
    state.discontinuity(p, &mut |m| out.push(m)).unwrap();
    assert_eq!(
        shapes(&out),
        vec![
            (1, end, 0, Some(Reason::SameSaying)),
            (1, end + 1280, 1, None),
        ]
    );
    out.clear();

    // Below the old bound, taken; and a bound below the old one is not refused.
    state
        .claim(p, claim(end - 5000, 2, 0.5, 1e-4), &mut |m| out.push(m))
        .unwrap();
    state
        .heard_through(p, end - 5000 + WINDOW, &mut |m| out.push(m))
        .unwrap();
    assert_eq!(shapes(&out), vec![(1, end - 5000, 2, None)]);
}

#[test]
fn refusals_change_nothing() {
    static TWO: [WordPolicy<'static>; 2] = [
        WordPolicy {
            word: WORD,
            meaning: Meaning::Command,
            level_floor: None,
        },
        WordPolicy {
            word: OTHER,
            meaning: Meaning::Command,
            level_floor: None,
        },
    ];
    let p = policy(&COMMAND);
    let end = 1_200_000;
    let mut state = Pending::<2>::new();
    let mut out = Vec::new();
    state
        .claim(p, claim(end, 0, 0.6, 1e-4), &mut |m| out.push(m))
        .unwrap();
    state
        .heard_through(p, end - 10, &mut |m| out.push(m))
        .unwrap();
    let before = state.clone();

    assert_eq!(
        state.claim(p, claim_of(OTHER, 1, end, 0, 0.9, 1e-4), &mut |m| out
            .push(m)),
        Err(PolicyError::UnknownWord)
    );
    for (score, level) in [
        (f32::NAN, 1e-4),
        (-f32::NAN, 1e-4),
        (f32::INFINITY, 1e-4),
        (0.9, f32::NAN),
        (0.9, f32::INFINITY),
        (0.9, -1e-4),
    ] {
        // Neither kept nor, below the bound, said late.
        for at in [end, end - 20] {
            assert_eq!(
                state.claim(p, claim(at, 1, score, level), &mut |m| out.push(m)),
                Err(PolicyError::InvalidClaim),
                "{score} {level} at {at}"
            );
        }
    }
    assert_eq!(
        state.heard_through(p, end - 11, &mut |m| out.push(m)),
        Err(PolicyError::BoundFellBack {
            last: end - 10,
            end: end - 11
        })
    );
    let other = policy(&TWO);
    let word_count = Err(PolicyError::WordCount { used: 1, given: 2 });
    assert_eq!(
        state.claim(other, claim(end, 1, 0.9, 1e-4), &mut |m| out.push(m)),
        word_count
    );
    assert_eq!(
        state.heard_through(other, end + WINDOW, &mut |m| out.push(m)),
        word_count
    );
    assert_eq!(state.discontinuity(other, &mut |m| out.push(m)), word_count);
    assert_eq!(state, before);

    state
        .claim(p, claim(end, 1, 0.7, 1e-4), &mut |m| out.push(m))
        .unwrap();
    let full = state.clone();
    assert_eq!(
        state.claim(p, claim(end, 2, 0.9, 1e-4), &mut |m| out.push(m)),
        Err(PolicyError::Full { capacity: 2 })
    );
    assert_eq!(state, full);
    assert!(out.is_empty(), "{out:?}");
}

#[test]
fn a_policy_is_refused_for_each_thing_it_cannot_be() {
    let word = |word, meaning, level_floor| WordPolicy {
        word,
        meaning,
        level_floor,
    };
    let ok = word(WORD, Meaning::Command, None);
    assert_eq!(Policy::new(&[], WINDOW), Err(InvalidPolicy::NoWords));
    assert_eq!(Policy::new(&[ok], 0), Err(InvalidPolicy::NoSayingFrames));
    assert_eq!(
        Policy::new(&[ok, word("", Meaning::Command, None)], WINDOW),
        Err(InvalidPolicy::EmptyWord { index: 1 })
    );
    assert_eq!(
        Policy::new(&[ok, word(WORD, Meaning::Command, None)], WINDOW),
        Err(InvalidPolicy::DuplicateWord { index: 1 })
    );
    assert_eq!(
        Policy::new(&[word(WORD, Meaning::Address { route: "" }, None)], WINDOW),
        Err(InvalidPolicy::EmptyRoute { index: 0 })
    );
    for floor in [f32::NAN, f32::INFINITY, -1e-9] {
        assert_eq!(
            Policy::new(&[word(WORD, Meaning::Command, Some(floor))], WINDOW),
            Err(InvalidPolicy::LevelFloor { index: 0 })
        );
    }
    let fine = [ok, word(OTHER, Meaning::Address { route: "a" }, Some(0.0))];
    let p = Policy::new(&fine, WINDOW).unwrap();
    assert_eq!(p.words(), &fine);
    assert_eq!(p.saying_frames(), WINDOW);
    assert_eq!(
        p.timing(),
        Timing {
            lag: WINDOW,
            context: 0
        }
    );
}

#[test]
fn a_clone_taken_mid_saying_continues_to_the_same_messages() {
    let p = policy(&COMMAND);
    let end = 1_300_000;
    let mut state = Pending::<8>::new();
    let mut out = Vec::new();
    state
        .claim(p, claim(end, 0, 0.6, 1e-4), &mut |m| out.push(m))
        .unwrap();
    state
        .heard_through(p, end + 100, &mut |m| out.push(m))
        .unwrap();
    let mut copy = state.clone();
    let rest = [
        claim(end + 1280, 1, 0.9, 1e-4),
        claim(end + 2560, 2, 0.7, 1e-4),
    ];

    let finish = |state: &mut Pending<8>| {
        let mut out = Vec::new();
        for c in rest {
            state.claim(p, c, &mut |m| out.push(m)).unwrap();
        }
        state
            .heard_through(p, end + WINDOW, &mut |m| out.push(m))
            .unwrap();
        out
    };
    let original = finish(&mut state);
    assert_eq!(original.len(), 3);
    assert_eq!(finish(&mut copy), original);
}
