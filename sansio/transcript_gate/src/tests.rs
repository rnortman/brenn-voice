use super::*;
use brenn_stage::{Span, StreamKey};
use transcript::Confidence;
use utterance_capture::{End, Route};
use wake_claim::Direction;

const HEARD: StreamKey = StreamKey(7);

fn span() -> Span {
    Span::new(51_200, 80_000).unwrap()
}

fn utterance(opening: Opening) -> Message<Utterance> {
    Message {
        stream: HEARD,
        span: span(),
        body: Utterance {
            channel: 2,
            direction: Direction::FixedBeam { angle: 1.5 },
            route: Route::new("brain").unwrap(),
            opening,
            end: End::Speech,
            over_playback: None,
        },
    }
}

fn wake() -> Message<Utterance> {
    utterance(Opening::Grant {
        stream: StreamKey(4),
        span: Span::new(40_000, 52_000).unwrap(),
        wake_end: 52_000,
    })
}

fn listen() -> Message<Utterance> {
    utterance(Opening::Listen)
}

fn barge() -> Message<Utterance> {
    utterance(Opening::Barge)
}

fn conf(no_speech_prob: f32, avg_logprob: f32) -> Option<Confidence> {
    Some(Confidence::new(avg_logprob, no_speech_prob, 1.2, 1).unwrap())
}

fn said(text: &str, confidence: Option<Confidence>) -> Transcript {
    Transcript {
        text: text.into(),
        confidence,
    }
}

fn rule(no_speech_max: f32, avg_logprob_min: Option<f32>) -> Rule {
    Rule::new(Figures {
        no_speech_max,
        avg_logprob_min,
        notice_failed_wake: false,
    })
    .unwrap()
}

fn noticing() -> Rule {
    Rule::new(Figures {
        notice_failed_wake: true,
        ..Figures::PORTED
    })
    .unwrap()
}

fn failure(kind: FailureKind) -> Failure {
    Failure {
        kind,
        detail: "x".into(),
    }
}

fn verdict(rule: &Rule, utterance: &Message<Utterance>, transcript: &Transcript) -> Verdict {
    decide(rule, utterance, Ok(transcript)).body.verdict
}

fn low(no_speech_prob: f32, avg_logprob: f32) -> Verdict {
    Verdict::Decline(Reason::LowConfidence {
        no_speech_prob,
        avg_logprob,
    })
}

const ALL_KINDS: [FailureKind; 4] = [
    FailureKind::Unreachable,
    FailureKind::TimedOut,
    FailureKind::Refused,
    FailureKind::Unreadable,
];

#[test]
fn confidence_gate_no_speech_boundary() {
    let gate = rule(0.2, None);
    // Strictly above the max declines, carrying the figures.
    assert_eq!(
        verdict(&gate, &wake(), &said("hi", conf(0.21, -0.5))),
        low(0.21, -0.5)
    );
    // At and below the max pass: the bound is exclusive.
    assert_eq!(
        verdict(&gate, &wake(), &said("hi", conf(0.2, -0.5))),
        Verdict::Dispatch
    );
    assert_eq!(
        verdict(&gate, &wake(), &said("hi", conf(0.04, -0.5))),
        Verdict::Dispatch
    );
}

#[test]
fn confidence_gate_optional_logprob() {
    // no_speech passes; only the logprob bound can decline.
    let off = rule(0.2, None);
    assert_eq!(
        verdict(&off, &wake(), &said("hi", conf(0.05, -1.05))),
        Verdict::Dispatch
    );
    let on = rule(0.2, Some(-0.9));
    // Below the floor declines; at or above passes: the bound is exclusive.
    assert_eq!(
        verdict(&on, &wake(), &said("hi", conf(0.05, -0.99))),
        low(0.05, -0.99)
    );
    assert_eq!(
        verdict(&on, &wake(), &said("hi", conf(0.05, -0.9))),
        Verdict::Dispatch
    );
    assert_eq!(
        verdict(&on, &wake(), &said("hi", conf(0.05, -0.28))),
        Verdict::Dispatch
    );
}

#[test]
fn confidence_gate_either_bound_rejects() {
    // A no_speech hit alone declines even when the logprob is healthy.
    let gate = rule(0.2, Some(-1.5));
    assert_eq!(
        verdict(&gate, &wake(), &said("hi", conf(0.37, -0.28))),
        low(0.37, -0.28)
    );
}

#[test]
fn spoken_text_is_none_for_an_absent_transcript() {
    // The transcriber failed: there is nothing to answer.
    let failure = Failure {
        kind: FailureKind::TimedOut,
        detail: "budget".into(),
    };
    let decision = decide(&rule(0.2, None), &wake(), Err(&failure)).body;
    assert_eq!(
        decision.verdict,
        Verdict::Decline(Reason::Failed(FailureKind::TimedOut))
    );
}

#[test]
fn spoken_text_is_none_for_text_that_trims_away() {
    // The two shapes a source returns for speech that carried no words.
    for text in ["", "  \n\t "] {
        assert_eq!(
            verdict(&rule(0.2, None), &wake(), &said(text, None)),
            Verdict::Decline(Reason::Empty),
            "{text:?}"
        );
    }
}

#[test]
fn spoken_text_is_the_trimmed_text() {
    // Surrounding whitespace is the source's, not the speaker's.
    assert_eq!(
        verdict(
            &rule(0.2, None),
            &wake(),
            &said("  turn on the light\n", conf(0.01, -0.2))
        ),
        Verdict::Dispatch
    );
}

#[test]
fn low_confidence_wake_is_declined_not_dispatched() {
    let decision = decide(
        &rule(0.2, None),
        &wake(),
        Ok(&said("phantom", conf(0.37, -0.99))),
    )
    .body;
    assert_eq!(decision.provenance, Provenance::Wake);
    assert_eq!(decision.verdict, low(0.37, -0.99));
}

#[test]
fn a_gated_follow_up_declines_without_telling_the_brain_it_was_cut() {
    // A listen window's utterance that transcribes to a hallucination is
    // declined, and the decision says which provenance it had.
    let decision = decide(
        &rule(0.2, None),
        &listen(),
        Ok(&said("phantom", conf(0.37, -0.99))),
    )
    .body;
    assert_eq!(decision.provenance, Provenance::Listen);
    assert_eq!(decision.verdict, low(0.37, -0.99));
}

#[test]
fn a_clean_follow_up_dispatches() {
    // The gate declines hallucinations, not follow-ups.
    let decision = decide(
        &rule(0.2, None),
        &listen(),
        Ok(&said("and another thing", conf(0.01, -0.2))),
    )
    .body;
    assert_eq!(decision.provenance, Provenance::Listen);
    assert_eq!(decision.verdict, Verdict::Dispatch);
}

#[test]
fn an_empty_transcript_never_reaches_the_brain() {
    assert_eq!(
        verdict(&rule(0.2, None), &wake(), &said("   \n ", None)),
        Verdict::Decline(Reason::Empty)
    );
}

#[test]
fn empty_text_carrying_a_gate_tripping_score_is_declined_as_empty() {
    // The emptiness test runs first: a confidence decline would claim a
    // hallucination where there was no text to hallucinate.
    let decision = decide(
        &rule(0.2, None),
        &listen(),
        Ok(&said("   ", conf(0.97, -1.5))),
    )
    .body;
    assert_eq!(decision.verdict, Verdict::Decline(Reason::Empty));
}

#[test]
fn stt_failure_still_mints_null_transcript() {
    // A failure of every kind is a decline that names it, for either
    // provenance.
    for kind in ALL_KINDS {
        let failure = Failure {
            kind,
            detail: "x".into(),
        };
        for (utterance, provenance) in [(wake(), Provenance::Wake), (listen(), Provenance::Listen)]
        {
            let decision = decide(&rule(0.2, None), &utterance, Err(&failure)).body;
            assert_eq!(
                decision,
                Decision {
                    provenance,
                    verdict: Verdict::Decline(Reason::Failed(kind)),
                }
            );
        }
    }
}

#[test]
fn a_failed_wake_is_a_notice_naming_its_kind_when_noticing() {
    // With the figure on, every kind of failure on a grant's utterance is a
    // notice that names it, and the provenance is still the wake's.
    for kind in ALL_KINDS {
        let decision = decide(&noticing(), &wake(), Err(&failure(kind))).body;
        assert_eq!(
            decision,
            Decision {
                provenance: Provenance::Wake,
                verdict: Verdict::Notice(kind),
            }
        );
    }
}

#[test]
fn a_failed_listen_utterance_is_declined_even_when_noticing() {
    // A listen window's utterance is not a wake's: its failure is declined
    // whatever the figure.
    for kind in ALL_KINDS {
        let decision = decide(&noticing(), &listen(), Err(&failure(kind))).body;
        assert_eq!(
            decision,
            Decision {
                provenance: Provenance::Listen,
                verdict: Verdict::Decline(Reason::Failed(kind)),
            }
        );
    }
}

#[test]
fn a_barge_utterance_that_trips_the_gate_is_declined_not_dispatched() {
    // A barge's transcript past a confidence bound is declined under the
    // barge's provenance, not the wake's.
    let decision = decide(
        &rule(0.2, None),
        &barge(),
        Ok(&said("phantom", conf(0.37, -0.99))),
    )
    .body;
    assert_eq!(
        decision,
        Decision {
            provenance: Provenance::Barge,
            verdict: low(0.37, -0.99),
        }
    );
}

#[test]
fn a_confident_barge_utterance_still_dispatches() {
    let decision = decide(
        &rule(0.2, None),
        &barge(),
        Ok(&said("stop, I meant the other one", conf(0.01, -0.2))),
    )
    .body;
    assert_eq!(
        decision,
        Decision {
            provenance: Provenance::Barge,
            verdict: Verdict::Dispatch,
        }
    );
}

#[test]
fn failed_barge_stt_still_declines_with_clip() {
    // A barge's utterance is not a wake's: its failure is declined, and no
    // notice is said for it, whatever the figure.
    for rule in [rule(0.2, None), noticing()] {
        for kind in ALL_KINDS {
            let decision = decide(&rule, &barge(), Err(&failure(kind))).body;
            assert_eq!(
                decision,
                Decision {
                    provenance: Provenance::Barge,
                    verdict: Verdict::Decline(Reason::Failed(kind)),
                }
            );
        }
    }
}

#[test]
fn an_empty_barge_is_declined_as_empty_under_its_provenance() {
    let decision = decide(&rule(0.2, None), &barge(), Ok(&said("  ", None))).body;
    assert_eq!(
        decision,
        Decision {
            provenance: Provenance::Barge,
            verdict: Verdict::Decline(Reason::Empty),
        }
    );
}

#[test]
fn noticing_bears_on_failures_alone() {
    // The figure bears on failures alone: an empty and a low-confidence wake
    // transcript are declined.
    assert_eq!(
        verdict(&noticing(), &wake(), &said("  ", None)),
        Verdict::Decline(Reason::Empty)
    );
    assert_eq!(
        verdict(&noticing(), &wake(), &said("phantom", conf(0.37, -0.99))),
        low(0.37, -0.99)
    );
    assert_eq!(
        verdict(&noticing(), &wake(), &said("hi", conf(0.01, -0.2))),
        Verdict::Dispatch
    );
}

#[test]
fn a_failed_wake_is_declined_when_not_noticing() {
    let ported = Rule::new(Figures::PORTED).unwrap();
    for kind in ALL_KINDS {
        assert_eq!(
            decide(&ported, &wake(), Err(&failure(kind))).body.verdict,
            Verdict::Decline(Reason::Failed(kind))
        );
    }
}

#[test]
fn a_transcript_with_no_confidence_dispatches() {
    // Even under bounds that decline every confidence.
    let strict = rule(0.0, Some(0.0));
    assert_eq!(
        verdict(&strict, &wake(), &said("what time is it", None)),
        Verdict::Dispatch
    );
    assert_eq!(
        verdict(&strict, &wake(), &said("what time is it", conf(0.01, -0.2))),
        low(0.01, -0.2)
    );
}

#[test]
fn the_decisions_envelope_is_the_utterances() {
    let utterance = wake();
    let decision = decide(&rule(0.2, None), &utterance, Ok(&said("hi", None)));
    assert_eq!(decision.stream, HEARD);
    assert_eq!(decision.span, span());
}

#[test]
fn the_rule_refuses_figures_out_of_range() {
    for max in [f32::NAN, f32::INFINITY, -0.01, 1.01] {
        let figures = Figures {
            no_speech_max: max,
            avg_logprob_min: None,
            notice_failed_wake: false,
        };
        assert!(
            matches!(Rule::new(figures), Err(InvalidRule::NoSpeechMax(_))),
            "{max}"
        );
    }
    for min in [f32::NAN, f32::NEG_INFINITY, 0.01] {
        let figures = Figures {
            no_speech_max: 0.2,
            avg_logprob_min: Some(min),
            notice_failed_wake: false,
        };
        assert!(
            matches!(Rule::new(figures), Err(InvalidRule::AvgLogprobMin(_))),
            "{min}"
        );
    }
    // The ends of each range are taken; 1 is the off position.
    for max in [0.0, 1.0] {
        assert_eq!(rule(max, Some(0.0)).figures().no_speech_max, max);
    }
    assert_eq!(
        Rule::new(Figures::PORTED).unwrap().figures(),
        Figures::PORTED
    );
    assert_eq!(
        verdict(&rule(1.0, None), &wake(), &said("hi", conf(1.0, -3.0))),
        Verdict::Dispatch
    );
}
