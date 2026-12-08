use brenn_stage::{Address, Span, saved};
use utterance_capture::{End, Route};
use wake_claim::Direction;

use super::*;

/// The stream of beams claims are scored on.
const BEAMS: StreamKey = StreamKey(2);
const EPOCH: EpochId = EpochId(0x5eed);
const DIRECTION: Direction = Direction::FixedBeam { angle: 0.5 };

const JARVIS: &str = "hey_jarvis";
const ALEXA: &str = "alexa";
const STOP: &str = "stop";

/// Where the opening word ends, far enough from zero that no edge saturates.
const W: u64 = 1_000_000;

fn words() -> [Word<'static>; 3] {
    [
        Word {
            name: JARVIS,
            phrase: Phrase::new("Hey Jarvis").unwrap(),
        },
        Word {
            name: ALEXA,
            phrase: Phrase::new("Alexa").unwrap(),
        },
        Word {
            name: STOP,
            phrase: Phrase::new("stop").unwrap(),
        },
    ]
}

/// Figures with the scorer's lag of 1 280 frames.
fn figures(saying_frames: u64, wake_tail_frames: u64, release_frames: u64) -> Figures {
    Figures {
        saying_frames,
        wake_tail_frames,
        release_frames,
        claim_lag_frames: 1_280,
    }
}

/// `flex_assistant`'s example: a window of 7 616, below `saying_frames`
/// and above half of it.
fn flex() -> Figures {
    figures(8_000, 4_800, 4_096)
}

/// `aec_beams_replay`'s example: a window of `saying_frames`, 6 400.
fn replay() -> Figures {
    figures(6_400, 8_000, 4_096)
}

/// A window of 1 000 under an odd `saying_frames` of 8 001: the contest
/// distance is 4 001.
fn narrow() -> Figures {
    figures(8_001, 1_280, 1_000)
}

fn hints(figures: Figures) -> WakeHints {
    WakeHints::new(&words(), figures).unwrap()
}

/// A claim of `word` ending at `wake_end`, on beam `channel` of the beams in
/// `epoch`.
fn claim_on(
    word: &'static str,
    wake_end: u64,
    channel: usize,
    stream: StreamKey,
    epoch: EpochId,
) -> Addressed<WakeClaim<'static>> {
    Addressed {
        address: Address {
            stream,
            epoch,
            span: Span::new(wake_end - 20_000, wake_end + 1_280).unwrap(),
        },
        body: WakeClaim {
            word,
            channel,
            score: 0.9,
            level: 0.01,
            direction: DIRECTION,
            wake_end,
        },
    }
}

fn claim(word: &'static str, wake_end: u64) -> Addressed<WakeClaim<'static>> {
    claim_on(word, wake_end, 1, BEAMS, EPOCH)
}

/// Each of `claims`, handed in in order.
fn claim_all(hints: &mut WakeHints, claims: &[(&'static str, u64)]) {
    for &(word, wake_end) in claims {
        hints.claimed(&claim(word, wake_end)).unwrap();
    }
}

/// An utterance over `[start, wake_end + 20 000)` in `epoch`, opened as
/// `opening`.
fn utterance_in(opening: Opening, start: u64, epoch: EpochId) -> Addressed<Utterance> {
    Addressed {
        address: Address {
            stream: BEAMS,
            epoch,
            span: Span::new(start, start + 40_000).unwrap(),
        },
        body: Utterance {
            channel: 1,
            direction: DIRECTION,
            route: Route::new("assistant").unwrap(),
            opening,
            end: End::Speech,
            over_playback: None,
        },
    }
}

fn grant(wake_end: u64) -> Opening {
    Opening::Grant {
        stream: BEAMS,
        span: Span::new(wake_end - 20_000, wake_end + 1_280).unwrap(),
        wake_end,
    }
}

/// The first utterance of the window a claim ending at `wake_end` opened.
fn opened_by(wake_end: u64) -> Addressed<Utterance> {
    utterance_in(grant(wake_end), wake_end - 10_000, EPOCH)
}

/// The word `hints` answers for the first utterance of the window opened at
/// `wake_end`.
fn word_for(hints: &WakeHints, wake_end: u64) -> Option<&str> {
    hints.hint(&opened_by(wake_end)).map(|hint| hint.word)
}

#[test]
fn a_grant_s_first_utterance_with_one_word_claimed_gets_that_word_and_phrase() {
    let mut hints = hints(flex());
    claim_all(&mut hints, &[(ALEXA, W)]);
    let hint = hints.hint(&opened_by(W)).unwrap();
    assert_eq!(hint.word, ALEXA);
    assert_eq!(hint.phrase.as_str(), "Alexa");
    assert_eq!(hint.phrase, Phrase::new("Alexa").unwrap());
}

#[test]
fn listen_barge_and_a_given_back_window_get_none() {
    let mut hints = hints(flex());
    claim_all(&mut hints, &[(JARVIS, W)]);
    for opening in [Opening::Listen, Opening::Barge] {
        assert_eq!(hints.hint(&utterance_in(opening, W - 10_000, EPOCH)), None);
    }
    let given_back = utterance_in(grant(W), W + 1, EPOCH);
    assert_eq!(hints.hint(&given_back), None);
    let starts_at_the_end = utterance_in(grant(W), W, EPOCH);
    assert_eq!(hints.hint(&starts_at_the_end).unwrap().word, JARVIS);
}

#[test]
fn the_window_is_the_smaller_of_saying_frames_and_the_bound() {
    assert_eq!(flex().window_frames(), 7_616);
    assert_eq!(replay().window_frames(), 6_400);
    assert_eq!(narrow().window_frames(), 1_000);
    assert_eq!(figures(8_000, 0, 1_000).window_frames(), 0, "saturates");
    let huge = Figures {
        saying_frames: 5,
        wake_tail_frames: u64::MAX,
        release_frames: u64::MAX,
        claim_lag_frames: 0,
    };
    assert_eq!(huge.window_frames(), 5);
    assert_eq!(hints(flex()).window_frames(), 7_616);
}

#[test]
fn figures_take_capture_s_wake_tail_and_release() {
    let capture = utterance_capture::Figures {
        wake_tail_frames: 4_800,
        ..utterance_capture::Figures::PORTED
    };
    assert_eq!(capture.release_frames, 4_096);
    assert_eq!(Figures::new(8_000, &capture, 1_280), flex());
}

#[test]
fn the_contest_distance_is_the_window_or_half_of_saying_frames() {
    assert_eq!(flex().contest_frames(), 7_616);
    assert_eq!(replay().contest_frames(), 6_400);
    assert_eq!(narrow().contest_frames(), 4_001, "rounded up");
}

/// A second word within the contest distance of the opening's end, before
/// or after it, handed in before or after the opening word, withholds the
/// hint at each edge; one frame outside either edge does not count.
#[test]
fn a_second_word_within_the_contest_distance_withholds_the_hint_at_each_edge() {
    for figures in [replay(), flex(), narrow()] {
        let d = figures.contest_frames();
        for (at, counts) in [
            (W - d, true),
            (W + d, true),
            (W - d - 1, false),
            (W + d + 1, false),
        ] {
            for second_first in [false, true] {
                let mut hints = hints(figures);
                let order = match second_first {
                    true => [(ALEXA, at), (JARVIS, W)],
                    false => [(JARVIS, W), (ALEXA, at)],
                };
                claim_all(&mut hints, &order);
                let expected = match counts {
                    true => None,
                    false => Some(JARVIS),
                };
                assert_eq!(
                    word_for(&hints, W),
                    expected,
                    "{figures:?} at {at} second first {second_first}"
                );
            }
        }
    }
}

/// With a window below half of `saying_frames`, a second word claimed either
/// side of the opening, each claim beyond the window, holds the opening in
/// its saying. At no step is its phrase answered, whichever order the claims
/// come in, and after the opening word is claimed again none is.
#[test]
fn a_second_word_s_saying_over_the_opening_is_never_answered_with() {
    let figures = figures(8_000, 1_280, 1_000);
    assert_eq!(figures.window_frames(), 1_000);
    let steps_a = [
        (JARVIS, W),
        (ALEXA, W - 3_000),
        (ALEXA, W + 3_000),
        (JARVIS, W + 8_001),
    ];
    let steps_b = [
        (ALEXA, W - 3_000),
        (ALEXA, W + 3_000),
        (JARVIS, W),
        (JARVIS, W + 8_001),
    ];
    for steps in [steps_a, steps_b] {
        let mut hints = hints(figures);
        let mut opened = false;
        let mut second = false;
        for (i, &step) in steps.iter().enumerate() {
            claim_all(&mut hints, &[step]);
            opened |= step == (JARVIS, W);
            second |= step.0 == ALEXA;
            // An opening is asked about only once its claim is in hand.
            if !opened {
                continue;
            }
            let word = word_for(&hints, W);
            assert_ne!(word, Some(ALEXA), "{steps:?} step {i}");
            if second {
                assert_eq!(word, None, "{steps:?} step {i}");
            }
        }
        assert_eq!(word_for(&hints, W), None);
    }
}

#[test]
fn a_second_word_s_saying_straddling_the_contest_edge_withholds_the_hint() {
    let figures = flex();
    let d = figures.contest_frames();
    let mut hints = hints(figures);
    claim_all(
        &mut hints,
        &[(JARVIS, W), (ALEXA, W + d), (ALEXA, W + d + 300)],
    );
    assert_eq!(word_for(&hints, W), None);
}

#[test]
fn one_word_on_several_channels_within_one_saying_gets_the_hint() {
    let mut hints = hints(flex());
    for (channel, wake_end) in [(0, W - 2_560), (3, W), (1, W - 1_280), (2, W + 1_280)] {
        hints
            .claimed(&claim_on(JARVIS, wake_end, channel, BEAMS, EPOCH))
            .unwrap();
    }
    assert_eq!(word_for(&hints, W), Some(JARVIS));
    assert_eq!(word_for(&hints, W - 2_560), Some(JARVIS));
}

#[test]
fn a_claim_more_than_saying_frames_before_the_entry_changes_it_nothing() {
    let mut hints = hints(flex());
    claim_all(&mut hints, &[(JARVIS, W)]);
    let before = hints.clone();
    claim_all(&mut hints, &[(JARVIS, W - 8_001)]);
    assert_eq!(hints, before);
    assert_eq!(word_for(&hints, W), Some(JARVIS));
}

#[test]
fn a_claim_widening_a_saying_past_saying_frames_changes_it_nothing() {
    let mut hints = hints(flex());
    claim_all(&mut hints, &[(JARVIS, W), (JARVIS, W + 4_000)]);
    let before = hints.clone();
    claim_all(&mut hints, &[(JARVIS, W - 5_000)]);
    assert_eq!(hints, before);
}

#[test]
fn two_words_on_one_sound_then_the_second_again_later_give_none() {
    let mut hints = hints(flex());
    claim_all(&mut hints, &[(JARVIS, W), (ALEXA, W + 2_560)]);
    claim_all(&mut hints, &[(ALEXA, W + 40_000)]);
    assert_eq!(word_for(&hints, W), None);
}

#[test]
fn two_words_on_one_sound_then_the_opening_word_again_later_give_none() {
    let mut hints = hints(flex());
    claim_all(&mut hints, &[(JARVIS, W), (ALEXA, W + 2_560)]);
    claim_all(&mut hints, &[(JARVIS, W + 8_001)]);
    assert_eq!(word_for(&hints, W), None);
    assert_eq!(word_for(&hints, W + 2_560), None);
}

/// The opening word's saying of two claims, the kept one the later, then the
/// word claimed again inside the window of the kept claim and more than
/// `saying_frames` after the first: no entry holds the opening.
#[test]
fn a_saying_replaced_from_inside_the_window_holds_the_opening_no_more() {
    let figures = replay();
    let mut hints = hints(figures);
    claim_all(
        &mut hints,
        &[
            (ALEXA, W - 600),
            (JARVIS, W - 500),
            (JARVIS, W),
            (JARVIS, W - 500 + 6_401),
            (ALEXA, W + 100_000),
        ],
    );
    assert!(6_401 - 500 <= figures.window_frames());
    assert_eq!(word_for(&hints, W), None);
}

/// The first known limit: one word alone, claimed again more than
/// `saying_frames` after its saying's first claim, before the question.
#[test]
fn the_opening_word_claimed_again_later_gives_none() {
    let mut hints = hints(flex());
    claim_all(&mut hints, &[(JARVIS, W), (JARVIS, W + 8_001)]);
    assert_eq!(word_for(&hints, W), None);
    assert_eq!(word_for(&hints, W + 8_001), Some(JARVIS));
}

/// The second known limit: a second word within the contest distance of an
/// earlier claim of the opening word's saying, and not of the kept claim.
#[test]
fn a_second_word_near_an_earlier_claim_of_the_saying_gives_none() {
    let figures = flex();
    let d = figures.contest_frames();
    let mut hints = hints(figures);
    claim_all(
        &mut hints,
        &[(ALEXA, W - 4_000 - d), (JARVIS, W - 4_000), (JARVIS, W)],
    );
    assert!(W - (W - 4_000 - d) > d);
    assert_eq!(word_for(&hints, W), None);
}

#[test]
fn claims_of_one_call_out_of_order_second_word_first_give_none() {
    let mut hints = hints(flex());
    claim_all(&mut hints, &[(ALEXA, W + 1_280), (JARVIS, W)]);
    assert_eq!(word_for(&hints, W), None);
}

#[test]
fn a_command_word_run_together_withholds_and_said_later_does_not() {
    let mut hints = hints(flex());
    claim_all(&mut hints, &[(JARVIS, W), (STOP, W + 6_400)]);
    assert_eq!(word_for(&hints, W), None);

    let mut hints = self::hints(flex());
    claim_all(&mut hints, &[(JARVIS, W), (STOP, W + 7_617)]);
    assert_eq!(word_for(&hints, W), Some(JARVIS));
}

#[test]
fn a_contested_saying_replaced_by_the_next_is_not_contested() {
    let mut hints = hints(flex());
    claim_all(&mut hints, &[(JARVIS, W), (ALEXA, W + 100)]);
    assert_eq!(word_for(&hints, W), None);
    claim_all(&mut hints, &[(JARVIS, W + 100_000)]);
    assert_eq!(word_for(&hints, W + 100_000), Some(JARVIS));
}

#[test]
fn a_claim_in_another_epoch_or_stream_is_not_counted_and_contests_nothing() {
    let other_epoch = EpochId(EPOCH.0 + 1);
    let other_stream = StreamKey(BEAMS.0 + 1);
    let mut hints = hints(flex());
    claim_all(&mut hints, &[(JARVIS, W)]);
    hints
        .claimed(&claim_on(ALEXA, W, 1, BEAMS, other_epoch))
        .unwrap();
    hints
        .claimed(&claim_on(STOP, W, 1, other_stream, EPOCH))
        .unwrap();
    assert_eq!(word_for(&hints, W), Some(JARVIS));

    let mut hints = self::hints(flex());
    hints
        .claimed(&claim_on(JARVIS, W, 1, BEAMS, other_epoch))
        .unwrap();
    assert_eq!(word_for(&hints, W), None);
    let in_other = utterance_in(grant(W), W - 10_000, other_epoch);
    assert_eq!(hints.hint(&in_other).unwrap().word, JARVIS);

    claim_all(&mut hints, &[(JARVIS, W)]);
    assert_eq!(word_for(&hints, W), Some(JARVIS), "a new epoch's claim");
    assert_eq!(hints.hint(&in_other), None, "replaced");
}

#[test]
fn an_unknown_word_is_refused_changing_nothing() {
    let mut hints = hints(flex());
    claim_all(&mut hints, &[(JARVIS, W)]);
    let before = hints.clone();
    assert_eq!(hints.claimed(&claim("computer", W + 100)), Err(UnknownWord));
    assert_eq!(hints, before);
}

#[test]
fn empty_and_duplicate_names_are_refused() {
    let phrase = Phrase::new("Hey Jarvis").unwrap();
    let empty = [
        Word {
            name: JARVIS,
            phrase,
        },
        Word { name: "", phrase },
    ];
    assert_eq!(
        WakeHints::new(&empty, flex()),
        Err(Invalid::EmptyName { index: 1 })
    );
    let twice = [
        Word {
            name: JARVIS,
            phrase,
        },
        Word {
            name: ALEXA,
            phrase,
        },
        Word {
            name: JARVIS,
            phrase,
        },
    ];
    assert_eq!(
        WakeHints::new(&twice, flex()),
        Err(Invalid::DuplicateName { index: 2 })
    );
    assert_eq!(
        Invalid::DuplicateName { index: 2 }.to_string(),
        "word 2 names a word an earlier one names"
    );
}

fn saved_bytes(hints: &WakeHints) -> Vec<u8> {
    let mut bytes = Vec::new();
    hints.save(&mut saved::Put::new(&mut bytes));
    bytes
}

/// The bytes of a state with one entry, `JARVIS`'s, uncontested: mark,
/// count, then each word's presence, `JARVIS`'s entry after its own.
fn one_entry() -> (WakeHints, Vec<u8>) {
    let mut hints = hints(flex());
    claim_all(&mut hints, &[(JARVIS, W)]);
    let bytes = saved_bytes(&hints);
    (hints, bytes)
}

#[test]
fn saved_and_restored_it_answers_as_the_original() {
    let mut original = hints(flex());
    claim_all(
        &mut original,
        &[(JARVIS, W), (ALEXA, W + 100), (STOP, W + 50_000)],
    );
    let bytes = saved_bytes(&original);
    let mut restored = hints(flex());
    let mut take = saved::Take::new(&bytes);
    restored.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(restored, original);
    assert_eq!(saved_bytes(&restored), bytes);
    for at in [W, W + 100, W + 50_000] {
        assert_eq!(restored.hint(&opened_by(at)), original.hint(&opened_by(at)));
    }
    assert_eq!(word_for(&restored, W), None, "contested, restored");
    assert_eq!(word_for(&restored, W + 50_000), Some(STOP));

    for claims in [[(JARVIS, W + 8_001)], [(ALEXA, W + 120_000)]] {
        let mut a = original.clone();
        let mut b = restored.clone();
        claim_all(&mut a, &claims);
        claim_all(&mut b, &claims);
        assert_eq!(a, b);
    }
}

#[test]
fn restore_refuses_bytes_not_of_this_state_changing_nothing() {
    let (_, bytes) = one_entry();
    // mark 4, count 8, JARVIS's presence 1, stream 4, epoch 8, first 8,
    // last 8, flag 1, then ALEXA's and STOP's presence.
    let flag_at = 4 + 8 + 1 + 4 + 8 + 8 + 8;
    let last_at = flag_at - 8;
    assert_eq!(bytes.len(), flag_at + 1 + 2);

    let mut mark = bytes.clone();
    mark[0] ^= 1;
    let mut count = bytes.clone();
    count[4] = 2;
    let mut flag = bytes.clone();
    flag[flag_at] = 2;
    let mut presence = bytes.clone();
    presence[flag_at + 1] = 7;
    let mut backwards = bytes.clone();
    backwards[last_at..flag_at].copy_from_slice(&(W - 1).to_le_bytes());

    let cases: Vec<(Vec<u8>, &str)> = vec![
        (mark, "mark"),
        (count, "count"),
        (flag, "flag"),
        (presence, "presence"),
        (backwards, "first after last"),
        (bytes[..bytes.len() - 1].to_vec(), "short"),
        (bytes[..flag_at].to_vec(), "short in an entry"),
    ];
    for (bad, what) in cases {
        let mut hints = hints(flex());
        claim_all(&mut hints, &[(ALEXA, 5 * W)]);
        let before = hints.clone();
        let mut take = saved::Take::new(&bad);
        let left = take.left();
        assert!(hints.restore(&mut take).is_err(), "{what}");
        assert_eq!(hints, before, "{what}");
        assert_eq!(take.left(), left, "{what}");
    }
    let mut two = WakeHints::new(&words()[..2], flex()).unwrap();
    assert_eq!(
        two.restore(&mut saved::Take::new(&bytes)),
        Err(saved::Refused::Value { what: "word count" })
    );
}
