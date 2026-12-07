use super::*;
use brenn_stage::StreamKey;

const TAIL: u64 = 100;
const BLOCK: u64 = 10;

fn rule() -> Rule {
    Rule::new(Figures {
        mode: Mode::Mute,
        tail_frames: TAIL,
    })
    .unwrap()
}

fn block(start: u64, len: u64, active: bool) -> Message<Playing> {
    Message {
        stream: StreamKey(3),
        span: Span::from_len(start, len).unwrap(),
        body: Playing { active },
    }
}

fn span(start: u64, end: u64) -> Span {
    Span::new(start, end).unwrap()
}

/// A state handed `BLOCK`-frame blocks from frame 0 to `through`, active in
/// each of `active`'s half-open ranges, which are multiples of `BLOCK`.
fn stated<const N: usize>(through: u64, active: &[(u64, u64)]) -> Sounding<N> {
    let rule = rule();
    let mut state = Sounding::<N>::new();
    let mut at = 0;
    while at < through {
        let on = active.iter().any(|&(s, e)| s <= at && at < e);
        state.block(&rule, block(at, BLOCK, on)).unwrap();
        at += BLOCK;
    }
    state
}

#[test]
fn a_mode_parses_from_its_name_and_nothing_else() {
    for mode in [Mode::Wake, Mode::Mute] {
        assert_eq!(mode.name().parse(), Ok(mode));
    }
    assert_eq!(Mode::Wake.name(), "wake");
    assert_eq!(Mode::Mute.name(), "mute");
    for text in ["", "Wake", "MUTE", "wake ", "off"] {
        assert_eq!(text.parse::<Mode>(), Err(NotAMode));
    }
}

#[test]
fn a_rule_refuses_a_tail_of_zero_and_keeps_its_figures() {
    let zero = Figures {
        mode: Mode::Wake,
        tail_frames: 0,
    };
    assert_eq!(Rule::new(zero), Err(InvalidRule::ZeroTail));
    let figures = Figures {
        mode: Mode::Wake,
        tail_frames: PORTED_TAIL_FRAMES,
    };
    let rule = Rule::new(figures).unwrap();
    assert_eq!(rule.figures(), figures);
    assert_eq!(rule.mode(), Mode::Wake);
    assert_eq!(rule.tail_frames(), 6_400);
}

#[test]
fn nothing_stated_is_sounding_and_played_over() {
    let rule = rule();
    let state = Sounding::<4>::new();
    assert_eq!(state.through(), None);
    assert!(state.sounds_at(&rule, 0));
    assert!(state.sounds_at(&rule, 1_000_000));
    assert!(state.sounds_in(&rule, span(5, 6)));
    assert!(state.plays_in(span(5, 6)));
    assert!(!state.plays_in(span(5, 5)));
}

#[test]
fn the_statement_reaches_its_last_block_s_end_and_no_further() {
    let rule = rule();
    let mut state = Sounding::<4>::new();
    let nothing = Behind {
        through: None,
        end: 0,
    };
    assert_eq!(state.reaches(0), Err(nothing));
    assert_eq!(
        nothing.to_string(),
        "ends at 0 where no playback has been stated"
    );
    state.block(&rule, block(1_000, BLOCK, false)).unwrap();
    assert_eq!(state.reaches(0), Ok(()));
    assert_eq!(state.reaches(1_010), Ok(()));
    let past = Behind {
        through: Some(1_010),
        end: 1_011,
    };
    assert_eq!(state.reaches(1_011), Err(past));
    assert_eq!(
        past.to_string(),
        "ends at 1011 where the playback statement reaches 1010"
    );
    state.lost();
    assert_eq!(
        state.reaches(0),
        Err(Behind {
            through: None,
            end: 0
        })
    );
}

#[test]
fn a_frame_before_the_first_block_is_sounding() {
    let rule = rule();
    let mut state = Sounding::<4>::new();
    state.block(&rule, block(1_000, BLOCK, false)).unwrap();
    assert_eq!(state.through(), Some(1_010));
    assert!(state.sounds_at(&rule, 999));
    assert!(!state.sounds_at(&rule, 1_000));
    assert!(state.plays_in(span(990, 1_005)));
    assert!(!state.plays_in(span(1_000, 1_010)));
}

#[test]
fn sounding_holds_from_a_run_s_first_frame_to_its_tail_s_last() {
    let rule = rule();
    let state = stated::<4>(1_000, &[(200, 300)]);
    assert!(!state.sounds_at(&rule, 199));
    assert!(state.sounds_at(&rule, 200));
    assert!(state.sounds_at(&rule, 299));
    assert!(state.sounds_at(&rule, 300 + TAIL - 1));
    assert!(!state.sounds_at(&rule, 300 + TAIL));
    assert!(state.sounds_in(&rule, span(150, 201)));
    assert!(!state.sounds_in(&rule, span(150, 200)));
    assert!(state.sounds_in(&rule, span(399, 450)));
    assert!(!state.sounds_in(&rule, span(400, 450)));
    assert!(!state.sounds_in(&rule, span(250, 250)));
}

#[test]
fn playing_holds_over_a_run_and_not_over_its_tail() {
    let state = stated::<4>(1_000, &[(200, 300)]);
    assert!(state.plays_in(span(299, 350)));
    assert!(!state.plays_in(span(300, 350)));
    assert!(!state.plays_in(span(100, 200)));
    assert!(state.plays_in(span(100, 201)));
}

#[test]
fn a_pause_of_the_tail_joins_and_one_frame_more_does_not() {
    let rule = rule();
    // A pause of exactly the tail, with a one-frame block to place it.
    let mut joined = Sounding::<4>::new();
    joined.block(&rule, block(0, 100, true)).unwrap();
    joined.block(&rule, block(100, TAIL, false)).unwrap();
    joined.block(&rule, block(100 + TAIL, 50, true)).unwrap();
    assert!(joined.plays_in(span(150, 151)));

    let mut apart = Sounding::<4>::new();
    apart.block(&rule, block(0, 100, true)).unwrap();
    apart.block(&rule, block(100, TAIL + 1, false)).unwrap();
    apart.block(&rule, block(101 + TAIL, 50, true)).unwrap();
    assert!(!apart.plays_in(span(150, 151)));
    // The pause sounds through the tail, and its one frame more does not.
    for frame in 100..100 + TAIL {
        assert!(apart.sounds_at(&rule, frame), "frame {frame}");
    }
    assert!(!apart.sounds_at(&rule, 100 + TAIL));
    assert!(apart.sounds_at(&rule, 101 + TAIL));
}

#[test]
fn a_block_that_does_not_continue_is_refused_and_changes_nothing() {
    let rule = rule();
    let mut state = stated::<4>(300, &[(100, 200)]);
    let before = state;
    assert_eq!(
        state.block(&rule, block(310, BLOCK, true)),
        Err(SpanError::NotContinuous {
            expected: 300,
            got: 310
        })
    );
    assert_eq!(state, before);
}

#[test]
fn lost_forgets_everything_and_the_next_block_anchors() {
    let rule = rule();
    let mut state = stated::<4>(300, &[(100, 200)]);
    state.lost();
    assert_eq!(state.through(), None);
    assert!(state.sounds_at(&rule, 250));
    // The next block may start anywhere, earlier frames included.
    state.block(&rule, block(50, BLOCK, false)).unwrap();
    assert_eq!(state.through(), Some(60));
    assert!(!state.sounds_at(&rule, 55));
    assert!(state.sounds_at(&rule, 49));
    assert!(!state.plays_in(span(50, 60)));
}

#[test]
fn a_new_run_past_the_kept_forgets_the_oldest_and_its_tail_is_sounding() {
    let rule = rule();
    // Runs of one block at 0, 200, 400, 600: a pause of 190 between them.
    let mut state = stated::<3>(700, &[(0, 10), (200, 210), (400, 410), (600, 610)]);
    assert_eq!(state.through(), Some(700));
    // The run at 0 is forgotten: frames before its end plus the tail sound.
    for frame in 0..10 + TAIL {
        assert!(state.sounds_at(&rule, frame), "frame {frame}");
    }
    assert!(state.plays_in(span(50, 60)));
    // Between its tail and the next run nothing sounds.
    assert!(!state.sounds_at(&rule, 10 + TAIL));
    assert!(!state.sounds_in(&rule, span(110, 200)));
    assert!(state.sounds_at(&rule, 200));
    // A further run forgets the one at 200 too.
    state.block(&rule, block(700, 100, false)).unwrap();
    state.block(&rule, block(800, BLOCK, true)).unwrap();
    assert!(state.sounds_at(&rule, 309));
    assert!(!state.sounds_at(&rule, 310));
}

#[test]
fn a_copy_continues_as_the_original() {
    let rule = rule();
    let mut state = stated::<4>(300, &[(100, 200)]);
    let mut copy = state;
    for s in [&mut state, &mut copy] {
        s.block(&rule, block(300, BLOCK, true)).unwrap();
        s.block(&rule, block(310, 500, false)).unwrap();
    }
    assert_eq!(state, copy);
    assert!(copy.plays_in(span(250, 260)));
    assert!(!copy.sounds_at(&rule, 310 + TAIL));
}

#[test]
fn an_empty_block_plays_in_no_frame() {
    let rule = rule();
    let mut state = Sounding::<4>::new();
    state.block(&rule, block(0, 0, true)).unwrap();
    assert_eq!(state.through(), Some(0));
    state.block(&rule, block(0, BLOCK, false)).unwrap();
    assert!(!state.sounds_at(&rule, 0));
}

fn saved_bytes<const N: usize>(state: &Sounding<N>) -> Vec<u8> {
    let mut out = Vec::new();
    state.save(&mut saved::Put::new(&mut out));
    out
}

/// The answers of `state` about every frame up to `to`, and about spans
/// ending at each.
fn answers<const N: usize>(state: &Sounding<N>, to: u64) -> Vec<(bool, bool, bool)> {
    let rule = rule();
    (0..to)
        .map(|f| {
            let reach = span(f.saturating_sub(25), f + 1);
            (
                state.sounds_at(&rule, f),
                state.sounds_in(&rule, reach),
                state.plays_in(reach),
            )
        })
        .collect()
}

#[test]
fn a_restored_statement_answers_and_continues_as_the_saved_one() {
    // Three runs kept in two, the oldest forgotten, playback sounding at the
    // end.
    let state = stated::<2>(600, &[(0, 50), (300, 350), (480, 600)]);
    assert_eq!(state.through(), Some(600));
    let bytes = saved_bytes(&state);
    let mut back = Sounding::<2>::new();
    let mut take = saved::Take::new(&bytes);
    back.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(
        saved_bytes(&back),
        bytes,
        "a second save is the first's bytes"
    );
    assert_eq!(back.through(), state.through());
    assert_eq!(answers(&back, 800), answers(&state, 800));
    let rule = rule();
    let (mut a, mut b) = (state, back);
    for (i, on) in [false, true, false, false, true].into_iter().enumerate() {
        let next = block(600 + i as u64 * BLOCK, BLOCK, on);
        a.block(&rule, next).unwrap();
        b.block(&rule, next).unwrap();
    }
    assert_eq!(answers(&b, 900), answers(&a, 900));
    assert_eq!(
        b.block(&rule, block(0, BLOCK, true)),
        a.block(&rule, block(0, BLOCK, true))
    );
}

#[test]
fn restore_refuses_too_many_runs_a_bad_run_a_wrong_mark_and_short_bytes_changing_nothing() {
    let three = stated::<3>(400, &[(0, 20), (200, 220), (350, 400)]);
    let bytes = saved_bytes(&three);
    let mut inverted = saved_bytes(&stated::<3>(100, &[(0, 20)]));
    let at = inverted.len() - 16;
    inverted[at..at + 8].copy_from_slice(&30u64.to_le_bytes());
    let mut wrong_mark = bytes.clone();
    wrong_mark[3] ^= 0x40;
    let short = &bytes[..bytes.len() - 3];
    let cases: [(&[u8], saved::Refused); 4] = [
        (&bytes, saved::Refused::Value { what: "run count" }),
        (&inverted, saved::Refused::Value { what: "run" }),
        (
            &wrong_mark,
            saved::Refused::Mark {
                expected: SOUNDING_MARK,
                found: SOUNDING_MARK ^ 0x4000_0000,
            },
        ),
        (short, saved::Refused::Short { wanted: 8, left: 5 }),
    ];
    let mut state = stated::<2>(150, &[(0, 30), (140, 150)]);
    let before = saved_bytes(&state);
    let mut two = Sounding::<3>::new();
    for (i, (offered, refused)) in cases.into_iter().enumerate() {
        let mut take = saved::Take::new(offered);
        let got = if i == 0 {
            state.restore(&mut take)
        } else {
            two.restore(&mut take)
        };
        assert_eq!(got, Err(refused));
        assert_eq!(take.left(), offered.len(), "nothing consumed");
    }
    assert_eq!(saved_bytes(&state), before);
    assert_eq!(two.through(), None, "the state offered stays as made");
    state.block(&rule(), block(150, BLOCK, false)).unwrap();
    assert_eq!(state.through(), Some(160));
}
