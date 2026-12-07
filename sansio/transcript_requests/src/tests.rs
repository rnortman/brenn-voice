use brenn_stage::{EpochId, Span, StreamKey, saved};
use transcript::{Confidence, FailureKind};
use utterance_capture::{End, Opening, Route};
use wake_claim::Direction;

use super::*;

/// The stream utterances are heard on.
const HEARD: StreamKey = StreamKey(3);
const HEARD_EPOCH: EpochId = EpochId(0x5eed);
const DIRECTION: Direction = Direction::FixedBeam { angle: 0.5 };

/// An utterance heard over `[start, start + 16 000)`.
fn heard(start: u64) -> Addressed<Utterance> {
    heard_to(start, start + 16_000)
}

/// An utterance heard over `[start, end)`.
fn heard_to(start: u64, end: u64) -> Addressed<Utterance> {
    Addressed {
        address: Address {
            stream: HEARD,
            epoch: HEARD_EPOCH,
            span: Span::new(start, end).unwrap(),
        },
        body: Utterance {
            channel: 2,
            direction: DIRECTION,
            route: Route::new("assistant").unwrap(),
            opening: Opening::Listen,
            end: End::Speech,
            over_playback: None,
        },
    }
}

fn at(start: u64) -> Address {
    heard(start).address
}

/// The transcript the bench answers with, naming the utterance's start.
fn words(start: u64) -> Answer {
    Ok(Transcript {
        text: format!("words at {start}"),
        confidence: Confidence::new(-0.25, 0.125, 1.5, 2),
    })
}

/// A failure, for answers that are not transcripts.
fn failed() -> Answer {
    failed_as(FailureKind::TimedOut)
}

/// A failure of `kind`.
fn failed_as(kind: FailureKind) -> Answer {
    Err(Failure {
        kind,
        detail: "no answer in time".into(),
    })
}

/// The requests and everything they said.
#[derive(Default)]
struct Bench {
    requests: Requests,
    said: Vec<Said>,
}

impl Bench {
    /// What `op` said, or its refusal; a refusal is checked to say and
    /// change nothing.
    fn run(
        &mut self,
        op: impl FnOnce(&mut Requests, &mut dyn FnMut(Said)) -> Result<(), Misuse>,
    ) -> Result<Vec<Said>, Misuse> {
        let before = self.requests.clone();
        let mut said = Vec::new();
        let result = op(&mut self.requests, &mut |s| said.push(s));
        if result.is_err() {
            assert_eq!(said, vec![]);
            assert_eq!(self.requests, before);
        }
        self.said.extend(said.iter().copied());
        result.map(|()| said)
    }

    fn said(&mut self, utterance: Addressed<Utterance>) -> Result<Vec<Said>, Misuse> {
        self.run(|r, s| r.said(&utterance, &mut |m| s(m)))
    }

    fn unmade(&mut self, utterance: Address) -> Result<Vec<Said>, Misuse> {
        self.run(|r, _| r.unmade(&utterance))
    }

    fn withdrawn(&mut self, utterance: Address) -> Result<Vec<Said>, Misuse> {
        self.run(|r, s| r.withdrawn(&utterance, &mut |m| s(m)))
    }

    fn settled(&mut self, utterance: Address) -> Result<Vec<Said>, Misuse> {
        self.run(|r, _| r.settled(&utterance))
    }

    /// Answers with the transcript [`words`] gives for the address's start.
    fn answered(&mut self, utterance: Address) -> Result<Vec<Said>, Misuse> {
        self.answered_with(utterance, words(utterance.span.start()))
    }

    fn answered_with(&mut self, utterance: Address, answer: Answer) -> Result<Vec<Said>, Misuse> {
        self.run(|r, s| r.answered(&utterance, answer.as_ref(), &mut |m| s(m)))
    }

    /// What [`Requests::due`] said and returned. `None` is checked to say
    /// and change nothing.
    fn due(&mut self) -> (Vec<Said>, Option<(Addressed<Utterance>, Answer)>) {
        let before = self.requests.clone();
        let mut said = Vec::new();
        let taken = self.requests.due(&mut |s| said.push(s));
        if taken.is_none() {
            assert_eq!(said, vec![]);
            assert_eq!(self.requests, before);
        }
        self.said.extend(said.iter().copied());
        (said, taken)
    }

    /// Takes the due request at `utterance`, checking it says `Ready` of it
    /// and hands back `answer`.
    fn takes(&mut self, utterance: Addressed<Utterance>, answer: Answer) {
        assert_eq!(
            self.due(),
            (vec![Said::Ready(utterance)], Some((utterance, answer)))
        );
    }

    /// Takes the due request at `utterance`, answered by [`words`].
    fn takes_words(&mut self, utterance: Addressed<Utterance>) {
        self.takes(utterance, words(utterance.address.span.start()));
    }

    fn outstanding(&self) -> Vec<Addressed<Utterance>> {
        self.requests.outstanding().copied().collect()
    }
}

#[test]
fn an_utterance_is_asked_when_said_and_one_said_over_it_unsettled_is_refused() {
    let mut bench = Bench::default();
    assert_eq!(bench.said(heard(0)), Ok(vec![Said::Ask(heard(0))]));
    // Capture says one utterance at a time: a second over the first is
    // refused, and the first is still settled as itself.
    assert_eq!(bench.said(heard(500)), Err(Misuse::Unsettled));
    assert_eq!(bench.settled(at(500)), Err(Misuse::NotUnsettled));
    assert_eq!(bench.withdrawn(at(500)), Err(Misuse::NotUnsettled));
    // Its settling says nothing: it was asked when said.
    assert_eq!(bench.settled(at(0)), Ok(vec![]));
    // Settled once: a second settling is refused.
    assert_eq!(bench.settled(at(0)), Err(Misuse::NotUnsettled));
    // A withdrawn utterance's settling is refused.
    assert_eq!(bench.said(heard(900)), Ok(vec![Said::Ask(heard(900))]));
    assert_eq!(bench.withdrawn(at(900)), Ok(vec![Said::Forgo(at(900))]));
    assert_eq!(bench.settled(at(900)), Err(Misuse::NotUnsettled));
    // Another epoch is another address.
    assert_eq!(bench.said(heard(1_000)), Ok(vec![Said::Ask(heard(1_000))]));
    let mut other = at(1_000);
    other.epoch = EpochId(1);
    assert_eq!(bench.settled(other), Err(Misuse::NotUnsettled));
    assert_eq!(
        bench.said,
        vec![
            Said::Ask(heard(0)),
            Said::Ask(heard(900)),
            Said::Forgo(at(900)),
            Said::Ask(heard(1_000)),
        ]
    );
}

#[test]
fn a_withdrawn_utterance_is_forgone_and_the_longer_one_after_it_asked() {
    let mut bench = Bench::default();
    let short = heard_to(0, 8_000);
    let long = heard_to(0, 16_000);
    assert_eq!(bench.said(short), Ok(vec![Said::Ask(short)]));
    assert_eq!(
        bench.withdrawn(short.address),
        Ok(vec![Said::Forgo(short.address)])
    );
    assert_eq!(bench.said(long), Ok(vec![Said::Ask(long)]));
    assert_eq!(bench.outstanding(), vec![short, long]);
}

#[test]
fn an_answer_before_the_settling_is_in_hand_and_the_settling_makes_it_due() {
    for answer in [words(0), failed()] {
        let mut bench = Bench::default();
        bench.said(heard(0)).unwrap();
        assert_eq!(
            bench.answered_with(at(0), answer.clone()),
            Ok(vec![Said::InHand(heard(0))])
        );
        // In hand: not unmade, not answered again, nothing said over it.
        assert_eq!(bench.unmade(at(0)), Err(Misuse::NotUnsettled));
        assert_eq!(bench.answered(at(0)), Err(Misuse::NotAsked));
        assert_eq!(bench.said(heard(500)), Err(Misuse::Unsettled));
        assert_eq!(bench.due(), (vec![], None));
        // The settling says nothing, and the request is outstanding until it
        // is taken.
        assert_eq!(bench.settled(at(0)), Ok(vec![]));
        assert_eq!(bench.outstanding(), vec![heard(0)]);
        bench.takes(heard(0), answer);
        assert_eq!(bench.outstanding(), vec![]);
        assert_eq!(bench.due(), (vec![], None));
    }
}

#[test]
fn an_answer_held_is_dropped_when_its_utterance_is_withdrawn() {
    let mut bench = Bench::default();
    let short = heard_to(0, 8_000);
    let long = heard_to(0, 16_000);
    bench.said(short).unwrap();
    bench.answered(short.address).unwrap();
    // Dropped, and no `Forgo`: the request was answered.
    assert_eq!(
        bench.withdrawn(short.address),
        Ok(vec![Said::Dropped(short.address)])
    );
    assert_eq!(bench.outstanding(), vec![]);
    assert!(!bench.requests.pending());
    assert_eq!(bench.due(), (vec![], None));
    // The same utterance said again, longer, is asked afresh.
    assert_eq!(bench.said(long), Ok(vec![Said::Ask(long)]));
    assert_eq!(bench.answered(long.address), Ok(vec![Said::InHand(long)]));
}

#[test]
fn an_answer_after_the_settling_is_due_at_once() {
    let mut bench = Bench::default();
    bench.said(heard(0)).unwrap();
    bench.settled(at(0)).unwrap();
    assert_eq!(bench.answered(at(0)), Ok(vec![]));
    assert_eq!(bench.outstanding(), vec![heard(0)]);
    // Answered once: a second answer is refused before the taking and
    // after it.
    assert_eq!(bench.answered(at(0)), Err(Misuse::NotAsked));
    bench.takes_words(heard(0));
    assert_eq!(bench.answered(at(0)), Err(Misuse::NotAsked));
    assert_eq!(bench.outstanding(), vec![]);
}

#[test]
fn due_takes_nothing_where_nothing_is_due() {
    let mut bench = Bench::default();
    assert_eq!(bench.due(), (vec![], None));
    bench.said(heard(0)).unwrap();
    assert_eq!(bench.due(), (vec![], None), "unsettled");
    bench.answered(at(0)).unwrap();
    assert_eq!(bench.due(), (vec![], None), "in hand");
    assert_eq!(bench.outstanding(), vec![heard(0)]);
}

#[test]
fn a_later_answer_while_an_older_request_is_due_is_taken_after_it() {
    let mut bench = Bench::default();
    bench.said(heard(0)).unwrap();
    bench.settled(at(0)).unwrap();
    bench.said(heard(40_000)).unwrap();
    bench.settled(at(40_000)).unwrap();
    bench.answered(at(0)).unwrap();
    assert_eq!(bench.answered(at(40_000)), Ok(vec![]));
    bench.takes_words(heard(0));
    bench.takes_words(heard(40_000));
    assert_eq!(bench.due(), (vec![], None));
}

#[test]
fn a_forgone_request_between_a_due_one_and_the_answer_is_unanswered() {
    let mut bench = Bench::default();
    bench.said(heard(0)).unwrap();
    bench.settled(at(0)).unwrap();
    bench.answered(at(0)).unwrap();
    bench.said(heard(40_000)).unwrap();
    bench.withdrawn(at(40_000)).unwrap();
    bench.said(heard(80_000)).unwrap();
    assert_eq!(
        bench.answered(at(80_000)),
        Ok(vec![
            Said::Unanswered(at(40_000)),
            Said::InHand(heard(80_000))
        ])
    );
    // The due one ahead is left, and taken first.
    assert_eq!(bench.outstanding(), vec![heard(0), heard(80_000)]);
    bench.takes_words(heard(0));
    assert_eq!(bench.due(), (vec![], None));
    bench.settled(at(80_000)).unwrap();
    bench.takes_words(heard(80_000));
}

#[test]
fn a_forgone_request_s_answer_is_stale_and_one_passed_over_is_unanswered() {
    // Answered: stale, and the request after it is answered as any other.
    let mut bench = Bench::default();
    let short = heard_to(0, 8_000);
    let long = heard_to(0, 16_000);
    bench.said(short).unwrap();
    bench.withdrawn(short.address).unwrap();
    bench.said(long).unwrap();
    assert_eq!(
        bench.answered(short.address),
        Ok(vec![Said::Stale(short.address)])
    );
    assert_eq!(bench.answered(long.address), Ok(vec![Said::InHand(long)]));

    // Passed over: unanswered.
    let mut bench = Bench::default();
    bench.said(short).unwrap();
    bench.withdrawn(short.address).unwrap();
    bench.said(long).unwrap();
    bench.settled(long.address).unwrap();
    assert_eq!(
        bench.answered(long.address),
        Ok(vec![Said::Unanswered(short.address)])
    );
    assert_eq!(bench.outstanding(), vec![long]);
    bench.takes_words(long);
    assert_eq!(bench.outstanding(), vec![]);
    // The passed-over request's answer then names nothing.
    assert_eq!(bench.answered(short.address), Err(Misuse::NotAsked));
}

#[test]
fn two_forgone_requests_ahead_of_an_answer_are_both_unanswered_in_order() {
    let mut bench = Bench::default();
    let first = heard_to(0, 4_000);
    let second = heard_to(0, 8_000);
    let third = heard_to(0, 16_000);
    for forgone in [first, second] {
        bench.said(forgone).unwrap();
        bench.withdrawn(forgone.address).unwrap();
    }
    bench.said(third).unwrap();
    assert_eq!(
        bench.answered(third.address),
        Ok(vec![
            Said::Unanswered(first.address),
            Said::Unanswered(second.address),
            Said::InHand(third),
        ])
    );
    assert_eq!(bench.outstanding(), vec![third]);
}

#[test]
fn a_forgone_request_with_nothing_after_it_stays_until_the_next_answer() {
    let mut bench = Bench::default();
    bench.said(heard(0)).unwrap();
    bench.withdrawn(at(0)).unwrap();
    assert_eq!(bench.outstanding(), vec![heard(0)]);
    assert!(!bench.requests.pending());
    bench.said(heard(40_000)).unwrap();
    bench.settled(at(40_000)).unwrap();
    assert_eq!(
        bench.answered(at(40_000)),
        Ok(vec![Said::Unanswered(at(0))])
    );
    bench.takes_words(heard(40_000));
}

#[test]
fn answers_out_of_order_or_to_nothing_asked_are_refused_changing_nothing() {
    let mut bench = Bench::default();
    bench.said(heard(0)).unwrap();
    bench.settled(at(0)).unwrap();
    bench.said(heard(40_000)).unwrap();
    // A settled request ahead: out of order.
    assert_eq!(bench.answered(at(40_000)), Err(Misuse::OutOfOrder));
    // An address no request has.
    assert_eq!(bench.answered(at(80_000)), Err(Misuse::NotAsked));
    bench.answered(at(0)).unwrap();
    assert_eq!(
        bench.answered(at(40_000)),
        Ok(vec![Said::InHand(heard(40_000))])
    );
    // A second answer.
    assert_eq!(bench.answered(at(40_000)), Err(Misuse::NotAsked));

    // An unmade request is asked of nobody.
    let mut bench = Bench::default();
    bench.said(heard(0)).unwrap();
    bench.unmade(at(0)).unwrap();
    assert_eq!(bench.answered(at(0)), Err(Misuse::NotAsked));
}

#[test]
fn an_utterance_said_over_one_unsettled_unmade_or_in_hand_is_refused() {
    let mut bench = Bench::default();
    bench.said(heard(0)).unwrap();
    assert_eq!(bench.said(heard(40_000)), Err(Misuse::Unsettled));
    bench.unmade(at(0)).unwrap();
    assert_eq!(bench.said(heard(40_000)), Err(Misuse::Unsettled));

    let mut bench = Bench::default();
    bench.said(heard(0)).unwrap();
    bench.answered(at(0)).unwrap();
    assert_eq!(bench.said(heard(40_000)), Err(Misuse::Unsettled));
    // A due request is not open: the next utterance is asked behind it.
    bench.settled(at(0)).unwrap();
    assert_eq!(
        bench.said(heard(40_000)),
        Ok(vec![Said::Ask(heard(40_000))])
    );
}

#[test]
fn an_unmade_request_goes_silently_at_its_withdrawal_and_at_its_settling() {
    let mut bench = Bench::default();
    bench.said(heard(0)).unwrap();
    assert_eq!(bench.unmade(at(0)), Ok(vec![]));
    // Unmade once: no longer unsettled.
    assert_eq!(bench.unmade(at(0)), Err(Misuse::NotUnsettled));
    assert_eq!(bench.withdrawn(at(0)), Ok(vec![]));
    assert_eq!(bench.outstanding(), vec![]);

    bench.said(heard(40_000)).unwrap();
    bench.unmade(at(40_000)).unwrap();
    assert_eq!(bench.settled(at(40_000)), Ok(vec![]));
    assert_eq!(bench.outstanding(), vec![]);
    assert_eq!(
        bench.said,
        vec![Said::Ask(heard(0)), Said::Ask(heard(40_000))]
    );

    // Only the unsettled request is made unmade.
    let mut bench = Bench::default();
    assert_eq!(bench.unmade(at(0)), Err(Misuse::NotUnsettled));
    bench.said(heard(0)).unwrap();
    assert_eq!(bench.unmade(at(40_000)), Err(Misuse::NotUnsettled));
    bench.settled(at(0)).unwrap();
    assert_eq!(bench.unmade(at(0)), Err(Misuse::NotUnsettled));
}

#[test]
fn two_requests_of_one_address_are_answered_oldest_first() {
    let mut bench = Bench::default();
    bench.said(heard(0)).unwrap();
    bench.withdrawn(at(0)).unwrap();
    bench.said(heard(0)).unwrap();
    assert_eq!(bench.answered(at(0)), Ok(vec![Said::Stale(at(0))]));
    assert_eq!(bench.answered(at(0)), Ok(vec![Said::InHand(heard(0))]));
}

#[test]
fn pending_counts_unsettled_in_hand_settled_and_due_requests_only() {
    let mut bench = Bench::default();
    assert!(!bench.requests.pending());
    bench.said(heard(0)).unwrap();
    assert!(bench.requests.pending(), "unsettled");
    bench.unmade(at(0)).unwrap();
    assert!(!bench.requests.pending(), "unmade");
    bench.settled(at(0)).unwrap();

    bench.said(heard(40_000)).unwrap();
    bench.withdrawn(at(40_000)).unwrap();
    assert!(!bench.requests.pending(), "forgone");
    let longer = heard_to(40_000, 60_000);
    bench.said(longer).unwrap();
    bench.settled(longer.address).unwrap();
    assert!(bench.requests.pending(), "settled");
    bench.answered(longer.address).unwrap();
    assert!(bench.requests.pending(), "due, answered after the settling");
    bench.takes_words(longer);
    assert!(!bench.requests.pending(), "taken");

    bench.said(heard(80_000)).unwrap();
    bench.answered(at(80_000)).unwrap();
    assert!(bench.requests.pending(), "in hand");
    bench.settled(at(80_000)).unwrap();
    assert!(bench.requests.pending(), "due, settled after the answer");
    bench.takes_words(heard(80_000));
    assert!(!bench.requests.pending(), "taken");
}

fn saved_bytes(requests: &Requests) -> Vec<u8> {
    let mut out = Vec::new();
    requests.save(&mut saved::Put::new(&mut out));
    out
}

fn restored(bytes: &[u8]) -> Result<Requests, saved::Refused> {
    let mut back = Requests::new();
    let mut take = saved::Take::new(bytes);
    back.restore(&mut take)?;
    take.finish()?;
    Ok(back)
}

/// Requests forgone, settled and, last, unsettled.
fn every_state(last: impl FnOnce(&mut Bench)) -> Bench {
    let mut bench = Bench::default();
    bench.said(heard(0)).unwrap();
    bench.withdrawn(at(0)).unwrap();
    bench.said(heard(40_000)).unwrap();
    bench.settled(at(40_000)).unwrap();
    bench.said(heard(80_000)).unwrap();
    last(&mut bench);
    bench
}

/// A copy of `bench`'s requests through saved bytes, having said nothing.
fn through_bytes(bench: &Bench) -> Bench {
    let back = Bench {
        requests: restored(&saved_bytes(&bench.requests)).unwrap(),
        said: Vec::new(),
    };
    assert_eq!(back.requests, bench.requests);
    assert_eq!(back.outstanding(), bench.outstanding());
    back
}

/// The same operation on two benches, saying and returning the same and
/// leaving the same.
fn both<T: PartialEq + std::fmt::Debug>(
    a: &mut Bench,
    b: &mut Bench,
    op: impl Fn(&mut Bench) -> T,
) -> T {
    let said = op(a);
    assert_eq!(said, op(b));
    assert_eq!(a.requests, b.requests);
    said
}

#[test]
fn saved_requests_in_every_state_restore_and_continue_as_the_original() {
    // Forgone, settled and unsettled.
    let mut original = every_state(|_| {});
    let mut back = through_bytes(&original);
    both(&mut original, &mut back, |b| b.settled(at(80_000))).unwrap();
    assert_eq!(
        both(&mut original, &mut back, |b| b.answered(at(40_000))),
        Ok(vec![Said::Unanswered(at(0))])
    );
    assert_eq!(
        both(&mut original, &mut back, Bench::due),
        (
            vec![Said::Ready(heard(40_000))],
            Some((heard(40_000), words(40_000)))
        )
    );

    // Forgone, settled and unmade.
    let mut original = every_state(|bench| {
        bench.unmade(at(80_000)).unwrap();
    });
    let mut back = through_bytes(&original);
    assert_eq!(
        both(&mut original, &mut back, |b| b.withdrawn(at(80_000))),
        Ok(vec![])
    );
    both(&mut original, &mut back, |b| b.said(heard(120_000))).unwrap();

    // In hand: a transcript with a confidence, one without, and a failure of
    // each kind.
    let bare = Ok(Transcript {
        text: "no confidence".into(),
        confidence: None,
    });
    let failures = [
        FailureKind::Unreachable,
        FailureKind::TimedOut,
        FailureKind::Refused,
        FailureKind::Unreadable,
    ]
    .map(failed_as);
    for answer in [words(0), bare].into_iter().chain(failures) {
        let mut original = Bench::default();
        original.said(heard(0)).unwrap();
        original.answered_with(at(0), answer.clone()).unwrap();
        let mut back = through_bytes(&original);
        assert_eq!(
            both(&mut original, &mut back, |b| b.settled(at(0))),
            Ok(vec![])
        );
        // Due, and saved again.
        let mut back = through_bytes(&back);
        assert_eq!(
            both(&mut original, &mut back, Bench::due),
            (vec![Said::Ready(heard(0))], Some((heard(0), answer)))
        );
    }

    // In hand behind a due request, the due one held as a failure.
    let mut original = Bench::default();
    original.said(heard(0)).unwrap();
    original.settled(at(0)).unwrap();
    original.answered_with(at(0), failed()).unwrap();
    original.said(heard(40_000)).unwrap();
    original.answered(at(40_000)).unwrap();
    let mut back = through_bytes(&original);
    assert_eq!(
        both(&mut original, &mut back, Bench::due),
        (vec![Said::Ready(heard(0))], Some((heard(0), failed())))
    );
    both(&mut original, &mut back, |b| b.settled(at(40_000))).unwrap();
    assert_eq!(
        both(&mut original, &mut back, Bench::due),
        (
            vec![Said::Ready(heard(40_000))],
            Some((heard(40_000), words(40_000)))
        )
    );

    assert_eq!(
        restored(&saved_bytes(&Requests::new())),
        Ok(Requests::new())
    );
}

/// Requests built in place, bypassing the operations, for states a restore
/// must refuse.
fn built(states: &[(State, Option<Answer>)]) -> Requests {
    let mut requests = Requests::new();
    for (i, (state, answer)) in states.iter().enumerate() {
        requests.requests.push_back(Request {
            utterance: heard(i as u64 * 40_000),
            state: *state,
            answer: answer.clone(),
        });
    }
    requests
}

#[test]
fn bytes_cut_short_a_bad_tag_a_misplaced_state_and_another_mark_are_refused() {
    let bench = every_state(|_| {});
    let bytes = saved_bytes(&bench.requests);
    let held = bench.requests.clone();

    let refuse = |bytes: &[u8]| {
        let mut requests = held.clone();
        let mut take = saved::Take::new(bytes);
        let refused = requests.restore(&mut take).unwrap_err();
        assert_eq!(requests, held);
        assert_eq!(take.left(), bytes.len());
        refused
    };
    let state = saved::Refused::Value {
        what: "request's state",
    };

    for cut in 0..bytes.len() {
        assert!(matches!(
            refuse(&bytes[..cut]),
            saved::Refused::Short { .. } | saved::Refused::Value { .. }
        ));
    }
    // Cut short inside a held answer.
    let in_hand = built(&[(State::InHand, Some(words(0)))]);
    let in_hand_bytes = saved_bytes(&in_hand);
    for cut in 0..in_hand_bytes.len() {
        assert!(matches!(
            refuse(&in_hand_bytes[..cut]),
            saved::Refused::Short { .. } | saved::Refused::Value { .. }
        ));
    }

    // The last byte is the last request's state.
    let mut bad = bytes.clone();
    *bad.last_mut().unwrap() = 6;
    assert_eq!(refuse(&bad), state);

    // A failure's kind it does not know, and an answer's tag. A failure's
    // bytes end with its detail: a length, then the text.
    let detail = "no answer in time".len();
    let failure = saved_bytes(&built(&[(State::InHand, Some(failed()))]));
    let kind_at = failure.len() - detail - 8 - 1;
    let mut bad = failure.clone();
    bad[kind_at] = 4;
    assert_eq!(
        refuse(&bad),
        saved::Refused::Value {
            what: "failure's kind"
        }
    );
    let mut bad = failure.clone();
    bad[kind_at - 1] = 2;
    assert_eq!(
        refuse(&bad),
        saved::Refused::Value {
            what: "answer's tag"
        }
    );

    // A confidence that is not finite: its segments are the last four bytes.
    let confident = saved_bytes(&built(&[(State::Due, Some(words(0)))]));
    let mut bad = confident.clone();
    let segments_at = bad.len() - 4;
    bad[segments_at - 4..segments_at].copy_from_slice(&f32::NAN.to_le_bytes());
    assert_eq!(
        refuse(&bad),
        saved::Refused::Value {
            what: "transcript's confidence"
        }
    );

    // A request still open ahead of the last.
    let misplaced = built(&[(State::Unsettled, None), (State::Settled, None)]);
    assert_eq!(refuse(&saved_bytes(&misplaced)), state);

    // A request in hand behind one that is not due.
    let behind = built(&[(State::Forgone, None), (State::InHand, Some(words(0)))]);
    assert_eq!(refuse(&saved_bytes(&behind)), state);

    // A request due behind one that is not due.
    let behind = built(&[(State::Settled, None), (State::Due, Some(words(0)))]);
    assert_eq!(refuse(&saved_bytes(&behind)), state);

    let mut other = bytes.clone();
    other[0] ^= 0xff;
    assert!(matches!(refuse(&other), saved::Refused::Mark { .. }));

    // The mark of the layout before held answers.
    let mut old = bytes.clone();
    old[..4].copy_from_slice(b"trq1");
    assert!(matches!(refuse(&old), saved::Refused::Mark { .. }));
}
