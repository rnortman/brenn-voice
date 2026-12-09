//! The turn pipeline on the real scorers: the committed wake phrase and
//! command across two microphones, with the bus, the transcripts and the
//! plays' fates handed in by the test.
//!
//! **Clocks.** Every frame index here is of the capture's clock,
//! [`turn_script::CLOCK`],
//! in the epoch the test last stated; every reading is a [`Duration`] the
//! test keeps from zero. The scripted turn is `turn_script`'s.

use std::num::{NonZeroU32, NonZeroU64};
use std::time::Duration;

use aec_beams_pipeline::{Cause, PipelineError as FrontError, Said as FrontSaid};
use announcements::Owner;
use audio_input::{DropCause, Gap, InputBlock, LossCause, SampleFormat, StreamSpec};
use brain_codec::TurnRef;
use brain_link::{Purpose, RouteChannels, Routes};
use brenn_stage::{Address, Addressed, EpochId, FrameSource, Message, Span, StreamKey};
use bus::{CallFailure, End, Event, Facts, Subscribed};
use reply_volume::{AutoStatus, Resolution};
use silero_vad::{SILERO_CHUNK, SILERO_TIMING, SileroModel};
use transcript::{Confidence, Failure, FailureKind, Transcript};
use transcript_gate::{Decision, Provenance, Reason, Verdict};
use turn_ledger::{Answer, Notice, Voice, What};
use turn_pipeline::{BuildError, Config, Models, Pipeline, PipelineError, Said, Stamp, Word};
use turn_script::{
    AUDIBLE_WAIT, BEAMS, BEFORE, BLOCK, BUDGET, CAPTURED, Call, EPOCH, INTERRUPTION_WAIT, JARVIS,
    Mode, NEXT_EPOCH, PAUSE, REPLIES, RESPONSE_WAIT, ROLES, ROUTE, Rec, Run, Taken, UTTERANCES,
    WAKE, answered, config, configured, dispatched, first, heard_and_answered, least, lent, models,
    noticing, reply, s, spec, spoken, started, tone_dbfs,
};
use utterance_capture::{Closing, Opened, Opening, Utterance};
use wake_policy::Meaning;
use wake_scoring_pipeline::{CLAIM_LAG_FRAMES, ScoringError};

#[test]
fn a_whole_turn() {
    let mut run = lent(Mode::Wake);
    let said = &run.said;
    let is_capture = |want: fn(&utterance_capture::Said) -> bool| {
        move |r: &Rec| r.capture().as_ref().is_some_and(want)
    };
    // From the claim to the transcript asked, in order.
    let claim = first(said, 0, |r| matches!(r, Rec::Wake { what: "claim", .. }));
    let request = first(
        said,
        claim,
        |r| matches!(r, Rec::Policy(p) if p.contains("Request")),
    );
    let grant = first(said, request, |r| {
        matches!(r, Rec::Ruling { granted: true })
    });
    let nudge = first(said, grant, |r| {
        matches!(r.turn(), Some(turn_ledger::Said::Nudge { .. }))
    });
    let publish = first(
        said,
        nudge,
        |r| matches!(r, Rec::Publish { purpose: Purpose::Wake { .. }, publish } if publish.channel == WAKE),
    );
    let opened = first(
        said,
        publish,
        is_capture(|s| matches!(s, utterance_capture::Said::Opened(_))),
    );
    let utterance = first(
        said,
        opened,
        is_capture(|s| matches!(s, utterance_capture::Said::Utterance(_))),
    );
    // Asked for and lent where capture says it, before it settles.
    let asked = first(said, utterance, |r| {
        matches!(r, Rec::Requests(transcript_requests::Said::Ask(_)))
    });
    assert_eq!(asked, utterance + 1);
    let lent_at = first(said, asked, Rec::is_transcribe);
    assert_eq!(lent_at, asked + 1);
    assert!(
        !said
            .iter()
            .any(|r| matches!(r.capture(), Some(utterance_capture::Said::Settled(_)))),
        "the utterance is not settled when it is lent"
    );
    let Rec::Transcribe {
        utterance,
        frames,
        gain,
        rate_hz,
        hint,
    } = &said[lent_at]
    else {
        unreachable!()
    };
    assert_eq!(
        hint.as_ref(),
        Some(&(JARVIS.name.to_owned(), turn_script::PHRASE.to_owned())),
        "a wake-opened utterance is asked with the word's phrase"
    );
    let lent = *utterance;
    assert_eq!(utterance.address.stream, BEAMS);
    assert_eq!(utterance.address.epoch, EPOCH);
    assert_eq!(frames.len() as u64, utterance.address.span.len());
    assert!(
        frames.iter().any(|x| x.abs() > 0.01),
        "the command is heard"
    );
    assert_eq!((*gain, *rate_hz), (1.0, 16_000));
    assert!(matches!(utterance.body.opening, Opening::Grant { .. }));
    // Every probability is of the beams in the epoch, and none is past the
    // window's opening less the speech scorer's context.
    for r in &said[..lent_at] {
        if let Rec::Speech(p) = r {
            assert_eq!((p.address.stream, p.address.epoch), (BEAMS, EPOCH));
        }
    }
    assert!(
        said[opened..lent_at]
            .iter()
            .any(|r| matches!(r, Rec::Speech(_)))
    );

    // The transcript, in hand while the utterance is unsettled, is held and
    // says nothing more; capture settles the utterance when the
    // continuation runs out, and the gate decides at the reading after.
    let after = run.transcript("what time is it").to_vec_debug();
    assert_eq!(after.len(), 2, "{after:?}");
    assert!(after[0].starts_with("Outside"), "{after:?}");
    assert!(after[1].starts_with("Requests(InHand("), "{after:?}");
    let from = run.said.len();
    let settled = run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Settled(_))));
    let said = &run.said;
    assert!(
        matches!(said[settled].capture(), Some(utterance_capture::Said::Settled(m)) if m.span == lent.address.span),
        "{:?}",
        &said[from..]
    );
    assert!(
        matches!(
            said[settled + 1].capture(),
            Some(utterance_capture::Said::Closed(c)) if c.body.reason == Closing::Heard
        ),
        "{:?}",
        &said[from..]
    );
    // Nothing is decided in the frame operation that settled it.
    assert!(
        !said[from..]
            .iter()
            .any(|r| matches!(r, Rec::Gate(_) | Rec::Requests(_))),
        "{:?}",
        &said[from..]
    );
    let time = run.said.len();
    let decided = run.taken(Taken::Time).to_vec_debug();
    assert!(decided[0].starts_with("Outside"), "{decided:?}");
    let said = &run.said;
    assert!(
        matches!(&said[time + 1], Rec::Requests(transcript_requests::Said::Ready(u)) if *u == lent),
        "{decided:?}"
    );
    let gate = time + 2;
    assert!(matches!(said[gate], Rec::Gate(_)), "{decided:?}");
    // The window the continuation closed is read no more.
    assert!(
        !said[settled..].iter().any(|r| matches!(r, Rec::Speech(_))),
        "{decided:?}"
    );
    let Rec::Gate(decision) = &said[gate] else {
        unreachable!()
    };
    assert_eq!(decision.body.verdict, Verdict::Dispatch);
    assert_eq!(decision.body.provenance, Provenance::Wake);
    let started = first(said, gate, |r| {
        matches!(r.turn(), Some(turn_ledger::Said::Started { .. }))
    });
    first(
        said,
        started,
        |r| matches!(r, Rec::Publish { publish, purpose: Purpose::Utterance { .. } } if publish.channel == UTTERANCES),
    );
    let turn = run.turn();

    // Its outcome is sent; a reply is a segment and a thing to say.
    let sent = run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn.clone(),
        },
        outcome: Ok(()),
    });
    assert!(matches!(sent[0], Rec::Outside { .. }));
    assert!(matches!(
        sent[1].link(),
        Some(brain_link::Said::Sent { .. })
    ));
    let replied = run.taken(Taken::BusEvent(reply(format!(
        "<reply to=\"{turn}\"/>It is noon."
    ))));
    assert!(matches!(
        replied[1].link(),
        Some(brain_link::Said::Reply { .. })
    ));
    let turned: Vec<&turn_ledger::Said> = replied.iter().filter_map(Rec::turn).collect();
    assert!(matches!(
        turned[0],
        turn_ledger::Said::Segment { index: 1, .. }
    ));
    assert!(turned.iter().any(|s| matches!(
        s,
        turn_ledger::Said::Say { what: What::Text(text), .. } if text == "It is noon."
    )));
    assert!(turned.iter().any(|s| matches!(
        s,
        turn_ledger::Said::Answered {
            answer: Answer::Final { listen: false },
            ..
        }
    )));

    // The play starts, the reference sounds, the play ends, the reference
    // goes quiet: the horizon on the capture's stream, then the end.
    assert_eq!(run.voice(turn_script::started(1)).len(), 1);
    let sounded = run.next;
    run.sound(3_200);
    run.feed(3_200);
    run.voice(Voice::Played);
    let from = run.said.len();
    let ended = run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Ended { .. })));
    let horizon = first(&run.said, from, |r| {
        matches!(r.turn(), Some(turn_ledger::Said::Horizon { .. }))
    });
    assert!(horizon < ended);
    let Some(turn_ledger::Said::Horizon { audible, .. }) = run.said[horizon].turn() else {
        unreachable!()
    };
    assert_eq!((audible.stream, audible.epoch), (CAPTURED, EPOCH));
    assert!(
        audible.span.start() >= sounded && !audible.span.is_empty(),
        "{audible:?}"
    );
    assert!(matches!(
        run.said[ended].turn(),
        Some(turn_ledger::Said::Ended {
            asked: 1,
            played: 1,
            superseded_by: None,
            ..
        })
    ));
}

/// Each record's `Debug`, for comparing and for its first word.
trait Debugged {
    fn to_vec_debug(&self) -> Vec<String>;
}

impl Debugged for [Rec] {
    fn to_vec_debug(&self) -> Vec<String> {
        self.iter().map(|r| format!("{r:?}")).collect()
    }
}

/// A reply that asks to keep listening, played over a sounding reference,
/// and a second command heard in the window it opens.
fn listening_again() -> Run {
    let mut run = answered(Mode::Wake, "Anything else?<listen/>");
    run.sound(3_200);
    run.feed(3_200);
    run.voice(Voice::Played);
    let listen = run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Listen { .. })));
    let Some(turn_ledger::Said::Listen { after, .. }) = run.said[listen].turn() else {
        unreachable!()
    };
    let after = after.expect("the reply was audible");
    let opened = first(&run.said, listen, |r| {
        matches!(r.capture(), Some(utterance_capture::Said::Opened(_)))
    });
    let Some(utterance_capture::Said::Opened(opened)) = run.said[opened].capture() else {
        unreachable!()
    };
    assert_eq!(opened.body.opening, Opening::Listen);
    assert_eq!(opened.span.start(), after.span.end());
    run.say(4_000, oww_test_data::command_s16());
    let from = run.said.len();
    run.until(Rec::is_transcribe);
    assert!(
        run.said[from..]
            .iter()
            .all(|r| !matches!(r, Rec::Unread { .. }))
    );
    assert_eq!(run.lent().body.opening, Opening::Listen);
    assert_eq!(
        run.hint(),
        None,
        "a listen window's utterance has no phrase"
    );
    run.now += s(1);
    run.transcript("and the date");
    run.decided();
    run
}

#[test]
fn listening_again_hears_a_second_command_with_the_listen_provenance() {
    let run = listening_again();
    let gate = run
        .said
        .iter()
        .rev()
        .find_map(|r| match r {
            Rec::Gate(d) => Some(d.body),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        gate,
        Decision {
            provenance: Provenance::Listen,
            verdict: Verdict::Dispatch
        }
    );
    let started = run
        .said
        .iter()
        .rev()
        .find_map(|r| match r.turn() {
            Some(turn_ledger::Said::Started { provenance, .. }) => Some(*provenance),
            _ => None,
        })
        .unwrap();
    assert_eq!(started, Provenance::Listen);
    assert!(matches!(
        run.said.last().unwrap(),
        Rec::Publish { publish, purpose: Purpose::Utterance { .. } }
            if publish.channel == UTTERANCES && publish.text.contains("and the date")
    ));
}

#[test]
fn each_decline_starts_no_turn_and_gives_capture_the_wait_back() {
    let failure = Failure {
        kind: FailureKind::Unreachable,
        detail: "connection refused".to_owned(),
    };
    let unsure = Transcript {
        text: "what time is it".to_owned(),
        confidence: Some(Confidence::new(-0.3, 0.9, 1.2, 1).unwrap()),
    };
    for (heard, reason) in [
        (Ok(spoken("  ")), Reason::Empty),
        (
            Ok(unsure),
            Reason::LowConfidence {
                no_speech_prob: 0.9,
                avg_logprob: -0.3,
            },
        ),
        (Err(failure), Reason::Failed(FailureKind::Unreachable)),
    ] {
        let mut run = lent(Mode::Wake);
        let utterance = run.lent().address;
        run.taken(Taken::Transcript { utterance, heard });
        let said = run.decided();
        assert!(matches!(said[0], Rec::Outside { .. }));
        let Rec::Gate(decision) = &said[first(said, 0, |r| matches!(r, Rec::Gate(_)))] else {
            unreachable!()
        };
        assert_eq!(decision.body.verdict, Verdict::Decline(reason));
        assert_eq!(decision.address, utterance);
        assert!(said.iter().all(|r| r.turn().is_none()), "no turn: {said:?}");
        assert!(given_back(said, utterance).is_some(), "{said:?}");
    }
    // A dispatch gives nothing back.
    let run = dispatched(Mode::Wake);
    assert!(!run.said.iter().any(restoring));
}

#[test]
fn a_failed_wake_with_a_notice_is_a_turn_that_says_it_and_dispatches_nothing() {
    let mut run = Run::with(noticing(Mode::Wake));
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    let utterance = run.lent().address;
    let from = run.said.len();
    // The failure is held like a transcript: no notice before the cut.
    let held = run.failed(FailureKind::TimedOut);
    assert_eq!(held.len(), 2, "{held:?}");
    let said = run.decided();
    let Rec::Gate(decision) = &said[first(said, 0, |r| matches!(r, Rec::Gate(_)))] else {
        unreachable!()
    };
    assert_eq!(
        decision.body,
        Decision {
            provenance: Provenance::Wake,
            verdict: Verdict::Notice(FailureKind::TimedOut),
        }
    );
    assert_eq!(decision.address, utterance);
    let turn = run.turn();
    let said = &run.said[from..];
    assert!(said.iter().any(|r| matches!(
        r.turn(),
        Some(turn_ledger::Said::Answered {
            answer: Answer::Untranscribed,
            ..
        })
    )));
    let asked: Vec<(&What, &Resolution)> = said.iter().filter_map(Rec::say).collect();
    assert_eq!(asked.len(), 1);
    assert_eq!(*asked[0].0, What::Notice(Notice::Untranscribed));
    assert_eq!(
        (
            asked[0].1.applied_db(),
            asked[0].1.auto,
            asked[0].1.override_db
        ),
        (-3.0, AutoStatus::Off, None)
    );
    assert!(
        !said.iter().any(|r| matches!(
            r,
            Rec::Publish {
                purpose: Purpose::Utterance { .. },
                ..
            }
        ) || matches!(r.turn(), Some(turn_ledger::Said::Dispatch { .. }))),
        "nothing dispatched: {said:?}"
    );
    assert!(said.iter().all(|r| !opened(r)), "no window: {said:?}");
    // Its play ends it, once the reference has been quiet; it asks to listen
    // to nothing.
    run.voice(started(1));
    run.voice(Voice::Played);
    let from = run.said.len();
    let at = run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Ended { .. })));
    assert_eq!(
        run.said[at].turn(),
        Some(&turn_ledger::Said::Ended {
            turn,
            superseded_by: None,
            asked: 1,
            played: 1,
        })
    );
    assert!(
        !run.said[from..]
            .iter()
            .any(|r| matches!(r.turn(), Some(turn_ledger::Said::Listen { .. })))
    );
}

/// The window capture opened giving back the wait `declined` spent, in
/// `said`.
fn given_back(said: &[Rec], declined: Address) -> Option<Message<Opened>> {
    said.iter().find_map(|r| match r.capture() {
        Some(utterance_capture::Said::Opened(m))
            if m.stream == declined.stream && m.body.restores == Some(declined.span) =>
        {
            Some(m)
        }
        _ => None,
    })
}

fn restoring(r: &Rec) -> bool {
    matches!(
        r.capture(),
        Some(utterance_capture::Said::Opened(m)) if m.body.restores.is_some()
    )
}

/// The retry after a declined wake, lent, transcribed and dispatched: a
/// turn of the wake's.
fn dispatched_as_the_wake_s(run: &mut Run, opened: &Message<Opened>) {
    run.until(Rec::is_transcribe);
    let retry = run.lent();
    assert_eq!(retry.body.opening, opened.body.opening);
    assert!(retry.address.span.start() >= opened.span.start());
    // The window given back starts after the wake word's end: its audio
    // holds no wake word, and it is asked with no phrase.
    assert_eq!(run.hint(), None);
    run.transcript("what time is it");
    let said = run.decided();
    assert!(said.iter().any(|r| matches!(
        r,
        Rec::Gate(d) if d.body == Decision {
            provenance: Provenance::Wake,
            verdict: Verdict::Dispatch,
        }
    )));
    assert!(said.iter().any(|r| matches!(
        r.turn(),
        Some(turn_ledger::Said::Started {
            provenance: Provenance::Wake,
            ..
        })
    )));
}

#[test]
fn a_declined_wake_gives_its_wait_back_and_the_command_after_it_is_the_wake_s() {
    let mut run = lent(Mode::Wake);
    let declined = run.lent().address;
    let from = run.said.len();
    run.transcript("  ");
    let decided = run.decided().len();
    let said = &run.said[from..];
    let opened = given_back(said, declined).unwrap_or_else(|| panic!("{said:?}"));
    assert!(matches!(opened.body.opening, Opening::Grant { .. }));
    // The window given back is opened at the reading that decided.
    assert!(first(said, 0, restoring) >= said.len() - decided);
    // Capture's closing, then the gate, then the window given back.
    let closed = first(
        said,
        0,
        |r| matches!(r.capture(), Some(utterance_capture::Said::Closed(c)) if c.body.reason == Closing::Heard),
    );
    let gate = first(said, 0, |r| matches!(r, Rec::Gate(_)));
    assert!(closed < gate);
    // The ring still holds every frame after the spent window: the window
    // given back starts where the spent one stopped reading when it closed.
    let read = run.said[..from + closed]
        .iter()
        .rev()
        .find_map(|r| match r {
            Rec::Speech(p) => Some(p.address.span.end()),
            _ => None,
        })
        .unwrap();
    assert_eq!(opened.span.start(), read, "{opened:?}");
    assert!(opened.span.start() >= declined.span.end());
    assert!(first(said, 0, restoring) > gate);
    run.say(4_000, oww_test_data::command_s16());
    dispatched_as_the_wake_s(&mut run, &opened);
}

/// The command lent, then said again after a pause longer than the release
/// and shorter than the continuation: the first utterance withdrawn and its
/// request forgone, and the longer one lent. The run, and the two
/// utterances.
fn said_again() -> (Run, Addressed<Utterance>, Addressed<Utterance>) {
    let mut run = lent(Mode::Wake);
    let forgone = run.lent();
    let hint = Some((JARVIS.name, turn_script::PHRASE));
    assert_eq!(run.hint(), hint);
    run.say(2_000, oww_test_data::command_s16());
    let withdrawn =
        run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Withdrawn(_))));
    let said = &run.said[withdrawn..];
    assert!(
        matches!(&said[1], Rec::Requests(transcript_requests::Said::Forgo(a)) if *a == forgone.address),
        "{said:?}"
    );
    assert!(
        matches!(&said[2], Rec::Forgo(a) if *a == forgone.address),
        "{said:?}"
    );
    run.until(Rec::is_transcribe);
    let wanted = run.lent();
    // A new request, decided again against the claims in hand.
    assert_eq!(run.hint(), hint);
    assert_eq!(wanted.address.span.start(), forgone.address.span.start());
    assert!(wanted.address.span.end() > forgone.address.span.end());
    (run, forgone, wanted)
}

#[test]
fn a_later_answer_passes_over_a_forgone_request_and_dispatches() {
    let (mut run, forgone, wanted) = said_again();
    let said = run.transcript("what time is it").to_vec();
    assert!(
        matches!(&said[1], Rec::Requests(transcript_requests::Said::Unanswered(a)) if *a == forgone.address),
        "{said:?}"
    );
    assert!(
        matches!(&said[2], Rec::Requests(transcript_requests::Said::InHand(u)) if *u == wanted),
        "{said:?}"
    );
    assert_eq!(said.len(), 3, "{said:?}");
    let said = run.decided();
    assert!(said.iter().any(
        |r| matches!(r, Rec::Gate(d) if d.address == wanted.address && d.body.verdict == Verdict::Dispatch)
    ));
}

#[test]
fn the_answer_to_a_forgone_request_is_stale_and_dispatches_nothing() {
    let (mut run, forgone, wanted) = said_again();
    let said = run
        .taken(Taken::Transcript {
            utterance: forgone.address,
            heard: Ok(spoken("what time")),
        })
        .to_vec();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(matches!(
        &said[1],
        Rec::Requests(transcript_requests::Said::Stale(a)) if *a == forgone.address
    ));
    let said = run.transcript("what time is it").to_vec();
    assert!(
        matches!(&said[1], Rec::Requests(transcript_requests::Said::InHand(u)) if *u == wanted),
        "{said:?}"
    );
    assert_eq!(said.len(), 2, "{said:?}");
    let said = run.decided();
    assert!(
        said.iter()
            .any(|r| matches!(r, Rec::Gate(d) if d.address == wanted.address))
    );
}

#[test]
fn a_transcript_handed_after_the_continuation_ran_out_is_dispatched() {
    let mut run = lent(Mode::Wake);
    let lent = run.lent();
    let settled = run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Settled(_))));
    assert!(
        !run.said[settled..]
            .iter()
            .any(|r| matches!(r, Rec::Requests(_))),
        "the settling of a request lent says nothing"
    );
    let said = run.transcript("what time is it").to_vec();
    assert!(
        matches!(&said[1], Rec::Requests(transcript_requests::Said::Ready(u)) if *u == lent),
        "{said:?}"
    );
    assert!(
        matches!(&said[2], Rec::Gate(d) if d.body.verdict == Verdict::Dispatch),
        "{said:?}"
    );
    assert!(said.iter().all(|r| r.capture().is_none()), "{said:?}");
}

#[test]
#[should_panic(expected = "the answer to the utterance last lent is not held")]
fn deciding_on_an_utterance_settled_before_its_transcript_came_panics() {
    let mut run = lent(Mode::Wake);
    run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Settled(_))));
    run.transcript("what time is it");
    run.decided();
}

#[test]
fn a_transcript_in_hand_does_not_end_the_wait_and_speech_resuming_drops_it() {
    let mut run = lent(Mode::Wake);
    let first_said = run.lent();
    let said = run.transcript("what time").to_vec();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(
        matches!(&said[1], Rec::Requests(transcript_requests::Said::InHand(u)) if *u == first_said),
        "{said:?}"
    );
    // A pause longer than the release and shorter than the silence, then
    // the command again: the utterance is withdrawn and its transcript
    // dropped, with nothing forgone.
    run.say(2_000, oww_test_data::command_s16());
    let withdrawn = run.until(|r| {
        matches!(r.capture(), Some(utterance_capture::Said::Withdrawn(m)) if m.span == first_said.address.span)
    });
    assert!(
        matches!(&run.said[withdrawn + 1], Rec::Requests(transcript_requests::Said::Dropped(a)) if *a == first_said.address),
        "{:?}",
        &run.said[withdrawn..]
    );
    run.until(Rec::is_transcribe);
    let second = run.lent();
    assert_eq!(second.address.span.start(), first_said.address.span.start());
    assert!(second.address.span.end() > first_said.address.span.end());
    run.now += s(1);
    let said = run.taken(Taken::Time);
    assert!(!said.iter().any(|r| matches!(r, Rec::Gate(_))), "{said:?}");
    run.transcript("what time is it");
    let said = run.decided().to_vec();
    assert!(said.iter().any(
        |r| matches!(r, Rec::Gate(d) if d.address == second.address && d.body.verdict == Verdict::Dispatch)
    ));
    // Nothing was decided on the first utterance, and one turn started.
    assert!(!run.said.iter().any(|r| {
        matches!(r, Rec::Gate(d) if d.address == first_said.address)
            || matches!(r, Rec::Forgo(a) if *a == first_said.address)
    }));
    let started = run
        .said
        .iter()
        .filter(|r| matches!(r.turn(), Some(turn_ledger::Said::Started { .. })))
        .count();
    assert_eq!(started, 1);
}

/// The scripted command under `config`, its transcript handed at the lend
/// where `early` and after the settling otherwise, and dispatched: the frame
/// the run had reached when capture settled the utterance.
fn settled_at(config: Config<'static>, early: bool) -> u64 {
    let mut run = Run::with(config);
    run.hear_command();
    if early {
        run.transcript("what time is it");
    }
    run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Settled(_))));
    let at = run.next;
    match early {
        true => run.decided(),
        false => run.transcript("what time is it"),
    };
    run.turn();
    at
}

#[test]
fn the_cut_does_not_move_with_the_transcript_s_answer() {
    assert_eq!(
        settled_at(config(Mode::Wake), true),
        settled_at(config(Mode::Wake), false)
    );
}

#[test]
fn the_cut_moves_with_the_continuation() {
    // A shorter continuation by a whole number of chunks and of blocks.
    let shorter = 5_120;
    let mut short = config(Mode::Wake);
    short.capture.continuation_frames -= shorter;
    assert_eq!(
        settled_at(config(Mode::Wake), true) - settled_at(short, true),
        shorter
    );
}

#[test]
fn a_held_transcript_s_utterance_settled_by_a_loss_is_decided_on_at_the_next_reading() {
    let mut run = lent(Mode::Wake);
    let lent = run.lent();
    run.transcript("what time is it");
    let from = run.said.len();
    run.gap(Some(320));
    let said = &run.said[from..];
    assert!(
        said.iter().any(|r| matches!(
            r.capture(),
            Some(utterance_capture::Said::Closed(c)) if c.body.reason == Closing::Discontinuity
        )),
        "{said:?}"
    );
    assert!(
        said.iter().any(
            |r| matches!(r.capture(), Some(utterance_capture::Said::Settled(m)) if m.span == lent.address.span)
        ),
        "{said:?}"
    );
    assert!(!said.iter().any(|r| matches!(r, Rec::Gate(_))), "{said:?}");
    let said = run.decided();
    assert!(
        matches!(&said[1], Rec::Requests(transcript_requests::Said::Ready(u)) if *u == lent),
        "{said:?}"
    );
    assert!(
        matches!(&said[2], Rec::Gate(d) if d.address == lent.address && d.body.verdict == Verdict::Dispatch),
        "{said:?}"
    );
}

#[test]
fn a_capped_utterance_is_lent_between_its_saying_and_its_settling_and_dispatched() {
    // A cap shorter than the command: one probability says the utterance
    // and settles it.
    let mut c = config(Mode::Wake);
    c.capture.max_utterance_frames = 6_400;
    let mut run = Run::with(c);
    run.phrase_and_command();
    let at = run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Utterance(_))));
    let said = &run.said[at..];
    let ask = first(said, 0, |r| {
        matches!(r, Rec::Requests(transcript_requests::Said::Ask(_)))
    });
    let utterance = match &said[ask] {
        Rec::Requests(transcript_requests::Said::Ask(u)) => *u,
        _ => unreachable!(),
    };
    assert_eq!(
        utterance.body.end,
        utterance_capture::End::Capped,
        "{said:?}"
    );
    let lent = first(said, 0, Rec::is_transcribe);
    let Rec::Transcribe {
        utterance: lent_utterance,
        frames,
        ..
    } = &said[lent]
    else {
        unreachable!()
    };
    assert_eq!(*lent_utterance, utterance);
    assert_eq!(frames.len() as u64, utterance.address.span.len());
    assert!(utterance.address.span.end() <= run.next);
    assert!(
        frames.iter().any(|x| x.abs() > 0.01),
        "the command is heard"
    );
    let settled = first(
        said,
        0,
        |r| matches!(r.capture(), Some(utterance_capture::Said::Settled(u)) if u.span == utterance.address.span),
    );
    assert!(ask < lent && lent < settled, "{said:?}");
    assert_eq!(run.lent(), utterance);
    assert!(
        !said.iter().any(|r| matches!(r, Rec::Unread { .. })),
        "{said:?}"
    );
    // The settling of a request lent says nothing; its answer is ready.
    assert!(
        !said[settled..]
            .iter()
            .any(|r| matches!(r, Rec::Requests(_))),
        "{said:?}"
    );
    let said = run.transcript("what time is it").to_vec();
    assert!(
        matches!(&said[1], Rec::Requests(transcript_requests::Said::Ready(u)) if *u == utterance),
        "{said:?}"
    );
    assert!(
        said.iter().any(
            |r| matches!(r, Rec::Gate(d) if d.address == utterance.address && d.body.verdict == Verdict::Dispatch)
        ),
        "{said:?}"
    );
}

/// Frames from a floor to the wake phrase in [`said_after_the_floor`]. Below
/// `preroll_frames` (8 000) less the speech scorer's onset delay, so the
/// phrase's run would start before the floor, and below `wake_back_frames`
/// (24 000) less the phrase's `wake_end` offset (about 14 080), so the
/// grant's window would start before it, were neither raised to the floor.
const LEAD: usize = 2_000;

/// Under `c`, the phrase said [`LEAD`] frames after a floor, the command
/// [`PAUSE`] frames after the phrase: the floor a loss sets where `loss`,
/// and otherwise the first frame of an epoch whose first block is handed at
/// [`BEFORE`], as to a pipeline that joins a capture already counting. From
/// frame 0 the window's nominal start saturates to the floor; from either
/// floor here it would lie below it. The wake claimed less than
/// `wake_back_frames` past the floor opens its window at the floor, and the
/// command's utterance starts there. The run from the record of capture's
/// `Utterance`, and that utterance.
fn said_after_the_floor(c: Config<'static>, loss: bool) -> (Run, usize, Addressed<Utterance>) {
    let mut run = Run::with(c);
    if loss {
        run.feed(BEFORE);
        run.gap(Some(5 * BLOCK as u64));
    } else {
        run.next = BEFORE as u64;
    }
    let floor = run.next;
    run.phrase_and_command_at(LEAD);
    let at = run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Utterance(_))));
    let Some(utterance_capture::Said::Utterance(said)) = run.said[at].capture() else {
        unreachable!()
    };
    let Rec::Capture { epoch, .. } = run.said[at] else {
        unreachable!()
    };
    let utterance = Addressed {
        address: Address {
            stream: said.stream,
            epoch,
            span: said.span,
        },
        body: said.body,
    };
    assert_eq!(
        utterance.address.span.start(),
        floor,
        "the utterance starts at the floor"
    );
    let opened = run.said[..at]
        .iter()
        .rev()
        .find_map(|r| match r.capture() {
            Some(utterance_capture::Said::Opened(o)) => Some(o),
            _ => None,
        })
        .expect("a window opened");
    assert!(
        matches!(opened.body.opening, Opening::Grant { .. }),
        "{opened:?}"
    );
    assert_eq!(opened.span.start(), floor, "the window opens at the floor");
    (run, at, utterance)
}

/// The utterance `said` from `at` on is asked and lent whole, with no
/// `Unread`.
fn lent_whole(said: &[Rec], utterance: Addressed<Utterance>) {
    assert!(
        matches!(&said[1], Rec::Requests(transcript_requests::Said::Ask(u)) if *u == utterance),
        "{said:?}"
    );
    let lent = first(said, 0, Rec::is_transcribe);
    let Rec::Transcribe {
        utterance: lent_utterance,
        frames,
        ..
    } = &said[lent]
    else {
        unreachable!()
    };
    assert_eq!(*lent_utterance, utterance);
    assert_eq!(frames.len() as u64, utterance.address.span.len());
    assert!(
        !said.iter().any(|r| matches!(r, Rec::Unread { .. })),
        "{said:?}"
    );
}

/// The phrase and the command laid again, well past the floor: lent and
/// dispatched on their transcript, at the reading after the settling where
/// `capped` is false, and in the transcript's call where the command is
/// capped and so settled when said.
fn heard_again(run: &mut Run, capped: bool) {
    run.hear_command();
    let lent = run.lent();
    let said = run.transcript("what time is it").to_vec();
    let said = match capped {
        true => said,
        false => run.decided().to_vec(),
    };
    assert!(
        said.iter().any(
            |r| matches!(r, Rec::Gate(d) if d.address == lent.address && d.body.verdict == Verdict::Dispatch)
        ),
        "{said:?}"
    );
}

/// A command after a phrase said soon after the floor, under the default
/// figures: lent whole, and dispatched on its transcript at the reading
/// after the settling.
fn dispatched_after_the_floor(loss: bool) -> Run {
    let (mut run, at, utterance) = said_after_the_floor(config(Mode::Wake), loss);
    lent_whole(&run.said[at..], utterance);
    assert_eq!(run.lent(), utterance);
    run.transcript("what time is it");
    let said = run.decided().to_vec();
    assert!(
        said.iter().any(
            |r| matches!(r, Rec::Gate(d) if d.address == utterance.address && d.body.verdict == Verdict::Dispatch)
        ),
        "{said:?}"
    );
    run
}

#[test]
fn a_command_said_soon_after_a_loss_starts_at_the_floor_and_is_dispatched() {
    let mut run = dispatched_after_the_floor(true);
    heard_again(&mut run, false);
}

#[test]
fn a_command_said_soon_after_the_epoch_s_first_frame_shown_is_dispatched() {
    dispatched_after_the_floor(false);
}

#[test]
fn a_capped_command_said_soon_after_a_loss_is_lent_and_settled_in_one_showing() {
    let mut c = config(Mode::Wake);
    c.capture.max_utterance_frames = 6_400;
    let (mut run, at, utterance) = said_after_the_floor(c, true);
    assert_eq!(utterance.body.end, utterance_capture::End::Capped);
    let said = run.said[at..].to_vec();
    lent_whole(&said, utterance);
    let lent = first(&said, 0, Rec::is_transcribe);
    let settled = first(
        &said,
        0,
        |r| matches!(r.capture(), Some(utterance_capture::Said::Settled(u)) if u.span == utterance.address.span),
    );
    assert!(lent < settled, "{said:?}");
    let said = run.transcript("what time is it").to_vec();
    assert!(
        said.iter().any(
            |r| matches!(r, Rec::Gate(d) if d.address == utterance.address && d.body.verdict == Verdict::Dispatch)
        ),
        "{said:?}"
    );
    heard_again(&mut run, true);
}

#[test]
fn a_command_said_while_the_transcriber_answers_is_heard_whole_in_the_wait_given_back() {
    // The service is slower than the continuation: the utterance settles
    // first, and the command is said after its window closed.
    let mut run = lent(Mode::Wake);
    let declined = run.lent().address;
    run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Settled(_))));
    let command = oww_test_data::command_s16().len();
    let spoken_at = run.next + 2_000;
    run.say(2_000, oww_test_data::command_s16());
    run.feed(2_000 + command + BLOCK);
    let from = run.said.len();
    run.transcript("  ");
    let said = &run.said[from..];
    let opened = given_back(said, declined).unwrap_or_else(|| panic!("{said:?}"));
    assert!(opened.span.start() <= spoken_at);
    dispatched_as_the_wake_s(&mut run, &opened);
    let retry = run
        .said
        .iter()
        .rev()
        .find_map(|r| match r {
            Rec::Transcribe { utterance, .. } => Some(*utterance),
            _ => None,
        })
        .unwrap();
    assert!(retry.address.span.start() <= spoken_at, "{retry:?}");
}

#[test]
fn a_decline_after_a_new_epoch_hands_capture_nothing() {
    let mut run = lent(Mode::Wake);
    run.epoch(NEXT_EPOCH);
    let said = run.transcript("  ");
    assert!(matches!(
        said[1],
        Rec::Requests(transcript_requests::Said::Ready(_))
    ));
    assert!(matches!(said[2], Rec::Gate(d) if d.body.verdict == Verdict::Decline(Reason::Empty)));
    assert!(said.iter().all(|r| r.capture().is_none()), "{said:?}");
    run.next = 0;
    run.wave.clear();
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    assert_eq!(run.lent().address.epoch, NEXT_EPOCH);
}

#[test]
fn a_decline_the_ring_outlived_opens_at_the_readable_bound_and_reading_goes_on() {
    let front = config(Mode::Wake).front;
    let retain = front.retain_frames as u64;
    let front = aec_beams_pipeline::Pipeline::new(front, spec()).unwrap();
    let lags = front.canceller_timing().lag + front.beams_timing().lag;
    let mut run = lent(Mode::Wake);
    let declined = run.lent().address;
    run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Settled(_))));
    run.feed(retain as usize + BLOCK);
    let from = run.said.len();
    run.transcript("  ");
    let said = &run.said[from..];
    let opened = given_back(said, declined).unwrap_or_else(|| panic!("{said:?}"));
    // The frames after the spent window are gone; the wait is not. At the
    // last showing the ring held `retain` frames ending at most the front
    // end's lags before the last block's end; by the next its start moves
    // by at most a block and those lags, and the window is first read from
    // its start less the speech scorer's context. So the window starts in
    // a stretch the lags wide, and not a frame the ring still holds after.
    let least = run.next - retain + BLOCK as u64 + SILERO_TIMING.context;
    assert!(
        (least..=least + lags).contains(&opened.span.start()),
        "{opened:?} not in {least}..={}",
        least + lags
    );
    assert!(
        !said
            .iter()
            .any(|r| matches!(r.capture(), Some(utterance_capture::Said::Closed(_)))),
        "{said:?}"
    );
    // The window is read from there to its deadline.
    let closed = run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Closed(_))));
    let Some(utterance_capture::Said::Closed(closed)) = run.said[closed].capture() else {
        unreachable!()
    };
    assert_eq!(closed.body.reason, Closing::NothingHeard);
    assert_eq!(closed.span.start(), opened.span.start());
    assert!(closed.span.end() >= opened.span.end());
}

#[test]
fn a_listen_request_a_wake_s_wait_outlasts_is_unopened_and_the_wake_s_window_stands() {
    // The turn ends only after a long quiet, so a wake word said after its
    // reply opens the grant's window before the turn asks to listen again.
    let mut config = config(Mode::Wake);
    config.ledger.quiet_frames = 48_000;
    let mut run = Run::with(config);
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    run.transcript("what time is it");
    run.decided();
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn.clone(),
        },
        outcome: Ok(()),
    });
    run.taken(Taken::BusEvent(reply(format!(
        "<reply to=\"{turn}\"/>Anything else?<listen/>"
    ))));
    run.voice(started(1));
    run.sound(3_200);
    run.feed(3_200);
    run.voice(Voice::Played);
    run.say(0, oww_test_data::phrase_s16());
    let granted = run.until(|r| {
        matches!(
            r.capture(),
            Some(utterance_capture::Said::Opened(m)) if matches!(m.body.opening, Opening::Grant { .. })
        )
    });
    let unopened = run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Unopened(_))));
    let said = &run.said;
    let listen = first(said, granted, |r| {
        matches!(r.turn(), Some(turn_ledger::Said::Listen { .. }))
    });
    assert!(listen < unopened);
    let Some(turn_ledger::Said::Listen { after, .. }) = said[listen].turn() else {
        unreachable!()
    };
    let after = after.expect("the reply was audible");
    // The standing deadline is the grant window's latest: its opening's, or
    // the word held alone's.
    let deadline = said[granted..unopened]
        .iter()
        .rev()
        .find_map(|r| match r.capture() {
            Some(utterance_capture::Said::Opened(m)) => Some(m.span.end()),
            Some(utterance_capture::Said::Held(m)) => Some(m.body.deadline),
            _ => None,
        })
        .unwrap();
    let Rec::Capture {
        epoch,
        said: utterance_capture::Said::Unopened(m),
    } = &said[unopened]
    else {
        unreachable!()
    };
    assert_eq!(*epoch, EPOCH);
    assert_eq!(m.stream, BEAMS);
    assert_eq!(
        m.span,
        Span::new(after.span.end(), after.span.end()).unwrap()
    );
    assert_eq!(m.body.deadline, deadline);
    assert!(
        said[granted..].iter().all(|r| !matches!(
            r.capture(),
            Some(utterance_capture::Said::Opened(m)) if m.body.opening == Opening::Listen
        ) && !matches!(
            r.capture(),
            Some(utterance_capture::Said::Closed(c)) if c.body.reason == Closing::Superseded
        )),
        "{:?}",
        &said[granted..]
    );
    // The wake's window goes on reading: the command after it is the wake's.
    run.say(2_000, oww_test_data::command_s16());
    run.until(Rec::is_transcribe);
    assert!(matches!(run.lent().body.opening, Opening::Grant { .. }));
}

#[test]
fn each_outside_input_is_stamped_before_what_follows() {
    let mut run = Run::new(Mode::Wake);
    let facts = Facts {
        session: "s-1".to_owned(),
        protocol: 6,
        max_body_bytes: 65_536,
        alert_granted: false,
    };
    run.now = s(1);
    let said = run.taken(Taken::BusEvent(Event::Attached(facts)));
    let Rec::Outside { stamp, .. } = &said[0] else {
        panic!("{said:?}")
    };
    assert_eq!(
        *stamp,
        Stamp {
            at: None,
            now: s(1)
        }
    );
    assert!(matches!(
        said[1].link(),
        Some(brain_link::Said::Attached(_))
    ));
    assert!(matches!(&said[2], Rec::Subscribe(hold) if hold.channel == REPLIES));

    // A refused input says nothing, and so does a time that changes nothing.
    // The route has no contract channel, so no contract publish was asked.
    let refused = run.refused(Taken::Published {
        purpose: Purpose::Contract {
            route: ROUTE.to_owned(),
        },
        outcome: Ok(()),
    });
    assert!(matches!(refused, PipelineError::Purpose(_)), "{refused}");
    run.now = s(2);
    assert!(run.taken(Taken::Time).is_empty());

    // After three blocks the stamp is the index the capture goes on from.
    run.feed(3 * BLOCK);
    run.now = s(3);
    let said = run.taken(Taken::Subscribed {
        channel: REPLIES.to_owned(),
        answer: Ok(Subscribed::Unavailable),
    });
    let Rec::Outside { stamp, .. } = &said[0] else {
        panic!("{said:?}")
    };
    let at = (3 * BLOCK) as u64;
    assert_eq!(
        *stamp,
        Stamp {
            at: Some(Address {
                stream: CAPTURED,
                epoch: EPOCH,
                span: Span::new(at, at).unwrap(),
            }),
            now: s(3),
        }
    );
    assert!(matches!(
        said[1].link(),
        Some(brain_link::Said::NotListening { .. })
    ));

    // A time at which the hold is asked again says so, stamped first.
    run.now = s(3) + brain_link::RESUBSCRIBE_AFTER;
    let said = run.taken(Taken::Time).to_vec_debug();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].starts_with("Outside"), "{said:?}");
    assert!(said[1].starts_with("Subscribe"), "{said:?}");
}

#[test]
fn the_bus_s_end_is_stamped_and_said_by_the_link() {
    let mut run = Run::new(Mode::Wake);
    run.feed(2 * BLOCK);
    run.now = s(4);
    let said = run.taken(Taken::BusEnded(End::CredentialRejected { status: 401 }));
    assert_eq!(said.len(), 2, "{said:?}");
    let Rec::Outside { stamp, .. } = &said[0] else {
        panic!("{said:?}")
    };
    let at = (2 * BLOCK) as u64;
    assert_eq!(
        *stamp,
        Stamp {
            at: Some(Address {
                stream: CAPTURED,
                epoch: EPOCH,
                span: Span::new(at, at).unwrap(),
            }),
            now: s(4),
        }
    );
    assert_eq!(
        said[1].link(),
        Some(&brain_link::Said::Ended(End::CredentialRejected {
            status: 401
        }))
    );
}

/// A fresh run handed `recorded`'s capture calls in order and, at each
/// stamp's index, its outside inputs with their readings. A break leaves
/// the index where it was, so an input stamped at a break's index goes on
/// the side of the break its `Outside` was said on: after as many of the
/// recorded breaks as were said before it.
fn replayed(recorded: &Run) -> Run {
    let mut breaks = 0;
    let inputs: Vec<(Stamp, usize, Taken)> = recorded
        .said
        .iter()
        .filter_map(|r| match r {
            Rec::Front(FrontSaid::Discontinuity(d))
                if d.body.frames.is_none() && d.body.cause != Cause::EpochEnded =>
            {
                breaks += 1;
                None
            }
            Rec::Outside { stamp, input } => Some((*stamp, breaks, input.clone())),
            _ => None,
        })
        .collect();
    assert!(inputs.len() >= 6, "{inputs:?}");

    let mut replay = Run::new(Mode::Wake);
    let mut inputs = inputs.into_iter().peekable();
    let mut broken = 0;
    let mut hand_through = |replay: &mut Run, upto: Option<u64>, broken: usize| {
        while let Some((stamp, after, _)) = inputs.peek() {
            let at = stamp.at.map(|a| a.span.start());
            if upto.is_some() && (at > upto || (at == upto && *after > broken)) {
                break;
            }
            let (stamp, _, input) = inputs.next().unwrap();
            replay.now = stamp.now;
            replay.take(input).unwrap_or_else(|e| panic!("{e}"));
        }
    };
    for call in &recorded.calls {
        match call {
            Call::Block(first, bytes) => {
                hand_through(&mut replay, Some(*first), broken);
                let block = InputBlock::new(spec(), *first, bytes).unwrap();
                let Run { pipeline, said, .. } = &mut replay;
                pipeline
                    .block(&block, &mut |s: Said<'_>| said.push(Rec::of(s)))
                    .unwrap();
            }
            Call::Gap(gap) => {
                hand_through(&mut replay, Some(gap.at_frame), broken);
                let Run { pipeline, said, .. } = &mut replay;
                pipeline
                    .gap(gap, &mut |s: Said<'_>| said.push(Rec::of(s)))
                    .unwrap();
                if gap.frames.is_none() {
                    broken += 1;
                }
            }
            Call::Dropped(span, cause) => {
                hand_through(&mut replay, Some(span.start()), broken);
                let Run { pipeline, said, .. } = &mut replay;
                pipeline
                    .dropped(*span, *cause, &mut |s: Said<'_>| said.push(Rec::of(s)))
                    .unwrap();
            }
        }
    }
    hand_through(&mut replay, None, broken);
    replay
}

#[test]
fn the_blocks_and_the_outside_inputs_handed_again_at_their_stamps_say_the_same() {
    let recorded = listening_again();
    let replay = replayed(&recorded);
    assert_eq!(replay.said.to_vec_debug(), recorded.said.to_vec_debug());
}

/// The index of Barge's message from `from` on: of `turn`'s reply, a cut for
/// `spared` `None`, else a sparing for that reason.
fn barged(run: &mut Run, turn: &TurnRef, spared: Option<barge::Spared>) -> usize {
    let at = run.until(|r| matches!(r, Rec::Barge { .. }));
    let Rec::Barge {
        address,
        owner,
        spared: why,
        speech,
    } = &run.said[at]
    else {
        unreachable!()
    };
    assert_eq!((owner, *why), (&Owner::Turn(turn.clone()), spared));
    assert_eq!(*speech, None, "a grant's");
    assert_eq!((address.stream, address.epoch), (BEAMS, EPOCH));
    // Barge speaks of a grant, after its ruling.
    assert!(matches!(run.said[at - 1], Rec::Ruling { granted: true }));
    at
}

/// [`answered`] with a reply that does not say the wake phrase, its play
/// started, then the wake phrase and a command said over it, heard and
/// transcribed, and the second dispatch's publish answered.
fn cut_by_a_wake() -> Run {
    let mut run = answered(
        Mode::Wake,
        "It is noon, and the weather is fine all afternoon.",
    );
    let turn = run.turn();
    run.phrase_and_command();
    let at = barged(&mut run, &turn, None);
    let said = &run.said;
    assert!(matches!(&said[at + 1], Rec::Cut(Owner::Turn(t)) if *t == turn));
    let interrupted = first(
        said,
        at,
        |r| matches!(r.turn(), Some(turn_ledger::Said::Interrupted { turn: t }) if *t == turn),
    );
    let over = first(
        said,
        interrupted,
        |r| matches!(r.turn(), Some(turn_ledger::Said::ReplyOver { turn: t }) if *t == turn),
    );
    // The grant still nudges and opens a window, after the interruption.
    let nudge = first(said, over, |r| {
        matches!(r.turn(), Some(turn_ledger::Said::Nudge { .. }))
    });
    first(said, nudge, |r| {
        matches!(r.capture(), Some(utterance_capture::Said::Opened(_)))
    });
    run.until(Rec::is_transcribe);
    run.now += s(1);
    run.transcript("stop");
    run.decided();
    let second = run.turn();
    assert_ne!(second, turn);
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: second,
        },
        outcome: Ok(()),
    });
    run
}

#[test]
fn a_wake_over_the_readback_cuts_it() {
    let run = cut_by_a_wake();
    let turn = run
        .said
        .iter()
        .find_map(|r| match r {
            Rec::Cut(Owner::Turn(t)) => Some(t.clone()),
            _ => None,
        })
        .unwrap();
    // One cut, asked once: the supersession of a turn already interrupted
    // asks for none.
    assert_eq!(
        run.said.iter().filter(|r| matches!(r, Rec::Cut(_))).count(),
        1
    );
    // The command's dispatch carries what was heard of the cut reply.
    let dispatched = bodies(&run.said);
    assert_eq!(dispatched.len(), 2, "{dispatched:?}");
    assert!(
        dispatched[1].contains(&format!(r#""interrupted":{{"utterance":"{turn}""#)),
        "{dispatched:?}"
    );
    assert!(!dispatched[0].contains("interrupted"), "{dispatched:?}");
}

#[test]
fn a_recorded_run_with_a_cut_replays_to_the_same_messages() {
    let recorded = cut_by_a_wake();
    let replay = replayed(&recorded);
    assert_eq!(replay.said.to_vec_debug(), recorded.said.to_vec_debug());
}

/// [`answered`] with `body`, its play told played whole where `played`, the
/// wake phrase alone said over the reply and granted, the cut turn brought
/// to its end by `end` and nothing more said: then a reading that says
/// nothing and one [`INTERRUPTION_WAIT`] later, which says the estimate
/// alone.
fn cut_and_then_silence(body: &str, played: bool, end: impl FnOnce(&mut Run, &TurnRef)) -> Run {
    let mut run = answered(Mode::Wake, body);
    let turn = run.turn();
    if played {
        run.voice(Voice::Played);
    }
    run.say(40_000, oww_test_data::phrase_s16());
    barged(&mut run, &turn, None);
    end(&mut run, &turn);
    // The estimate's wait starts at this reading, which says nothing.
    run.now += s(1);
    let said = run.taken(Taken::Time);
    assert!(
        matches!(said, [Rec::Outside { .. }]),
        "the reading is kept: {said:?}"
    );
    run.now += INTERRUPTION_WAIT;
    let said = run.taken(Taken::Time);
    assert!(
        said.iter().any(|r| matches!(
            r.turn(),
            Some(turn_ledger::Said::Interruption { body, .. }) if body.interrupted.turn == turn
        )),
        "{said:?}"
    );
    run
}

/// Whether `r` is the ledger's end of `turn`.
fn ended(r: &Rec, turn: &TurnRef) -> bool {
    matches!(r.turn(), Some(turn_ledger::Said::Ended { turn: t, .. }) if t == turn)
}

#[test]
fn a_cut_followed_by_silence_replays_its_lone_estimate_at_the_same_reading() {
    // The play is told cut, and the quiet reference ends the turn.
    let recorded = cut_and_then_silence(
        "It is noon, and the weather is fine all afternoon.",
        false,
        |run, turn| {
            run.now += s(1);
            run.voice(Voice::Cut);
            run.until(|r| ended(r, turn));
        },
    );
    let replay = replayed(&recorded);
    assert_eq!(replay.said.to_vec_debug(), recorded.said.to_vec_debug());
}

#[test]
fn a_cut_awaiting_a_continuation_replays_its_audible_wait_from_the_same_reading() {
    // Everything asked had played and a continuation was awaited: the cut
    // leaves the turn done with no reading, so its audible wait starts at
    // the next one, which says nothing.
    let recorded = cut_and_then_silence("<continued/>It is noon.", true, |run, turn| {
        run.now += s(1);
        let said = run.taken(Taken::Time);
        assert!(
            matches!(said, [Rec::Outside { .. }]),
            "the reading is kept: {said:?}"
        );
        run.now += AUDIBLE_WAIT;
        let said = run.taken(Taken::Time);
        assert!(said.iter().any(|r| ended(r, turn)), "{said:?}");
    });
    let replay = replayed(&recorded);
    assert_eq!(replay.said.to_vec_debug(), recorded.said.to_vec_debug());
}

#[test]
fn a_reply_that_says_the_wake_phrase_is_not_cut_by_its_own_words() {
    let mut run = answered(Mode::Wake, "Say hey, Jarvis! whenever you need me.");
    let turn = run.turn();
    run.phrase_and_command();
    let at = barged(&mut run, &turn, Some(barge::Spared::SaysWord));
    run.until(Rec::is_transcribe);
    assert!(
        run.said[at..].iter().all(|r| !matches!(r, Rec::Cut(_))
            && !matches!(r.turn(), Some(turn_ledger::Said::Interrupted { .. }))),
        "{:?}",
        &run.said[at..]
    );
    // The command's dispatch supersedes the speaking turn, which cuts it.
    let from = run.said.len();
    run.now += s(1);
    run.transcript("stop");
    run.decided();
    let said = &run.said;
    let cut = first(
        said,
        from,
        |r| matches!(r, Rec::Cut(Owner::Turn(t)) if *t == turn),
    );
    first(
        said,
        cut,
        |r| matches!(r.turn(), Some(turn_ledger::Said::Ended { turn: t, .. }) if *t == turn),
    );
}

#[test]
fn no_words_are_refused_by_barge_s_phrases_at_build() {
    let mut c = config(Mode::Wake);
    c.words = &[];
    let got = refusal(c);
    assert!(
        matches!(&got, BuildError::Barge(barge::InvalidConfig::NoWords)),
        "{got:?}"
    );
    assert_eq!(
        got.to_string(),
        "barge's phrases: no wake word has a phrase"
    );
}

/// [`played_unheard`] after its audible wait, broken at the index the
/// capture goes on from, with the time that asks to listen again taken
/// before the break or after it, then two blocks.
fn listened_across_a_break(time_first: bool) -> Run {
    let mut run = played_unheard();
    run.now += AUDIBLE_WAIT;
    if time_first {
        run.taken(Taken::Time);
        run.gap(None);
    } else {
        run.gap(None);
        run.taken(Taken::Time);
    }
    run.feed(2 * BLOCK);
    run
}

#[test]
fn an_input_on_either_side_of_a_break_has_one_stamp_and_is_placed_by_the_order_said() {
    let before = listened_across_a_break(true);
    let after = listened_across_a_break(false);
    // The index of the last time's `Outside`, and of the break's
    // discontinuity.
    let marks = |run: &Run| {
        let time = run
            .said
            .iter()
            .rposition(|r| {
                matches!(
                    r,
                    Rec::Outside {
                        input: Taken::Time,
                        ..
                    }
                )
            })
            .expect("a time said");
        let broke = run
            .said
            .iter()
            .position(
                |r| matches!(r, Rec::Front(FrontSaid::Discontinuity(d)) if d.body.frames.is_none()),
            )
            .expect("a break said");
        (time, broke)
    };
    let stamp = |run: &Run| match &run.said[marks(run).0] {
        Rec::Outside { stamp, .. } => *stamp,
        _ => unreachable!(),
    };
    assert_eq!(stamp(&before), stamp(&after));
    assert!(stamp(&before).at.is_some());
    let (time, broke) = marks(&before);
    assert!(time < broke);
    let (time, broke) = marks(&after);
    assert!(time > broke);

    // Before the break the window it opens is closed by it; after the break
    // the window stays open.
    let closed = |run: &Run| {
        run.said.iter().any(|r| {
            matches!(
                r.capture(),
                Some(utterance_capture::Said::Closed(c)) if c.body.reason == Closing::Discontinuity
            )
        })
    };
    let opened = |run: &Run| {
        run.said[marks(run).0..].iter().any(|r| {
            matches!(
                r.capture(),
                Some(utterance_capture::Said::Opened(o)) if o.body.opening == Opening::Listen
            )
        })
    };
    assert!(opened(&before) && closed(&before));
    assert!(opened(&after) && !closed(&after));

    for recorded in [before, after] {
        let replay = replayed(&recorded);
        assert_eq!(replay.said.to_vec_debug(), recorded.said.to_vec_debug());
    }
}

#[test]
fn no_reply_and_a_failed_publish_each_answer_the_turn_and_ask_for_a_notice() {
    let mut run = dispatched(Mode::Wake);
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn.clone(),
        },
        outcome: Ok(()),
    });
    run.now = RESPONSE_WAIT;
    let said = run.taken(Taken::Time);
    assert!(matches!(said[0], Rec::Outside { .. }), "{said:?}");
    let turned: Vec<&turn_ledger::Said> = said.iter().filter_map(Rec::turn).collect();
    assert!(matches!(
        turned[0],
        turn_ledger::Said::Answered {
            answer: Answer::Unanswered { .. },
            ..
        }
    ));
    assert!(matches!(
        turned[1],
        turn_ledger::Said::Say {
            what: What::Notice(Notice::Unanswered),
            ..
        }
    ));

    let mut run = dispatched(Mode::Wake);
    let turn = run.turn();
    let said = run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn,
        },
        outcome: Err(CallFailure::NotAttached),
    });
    assert!(matches!(said[0], Rec::Outside { .. }), "{said:?}");
    assert!(matches!(
        said[1].link(),
        Some(brain_link::Said::SendFailed {
            failure: CallFailure::NotAttached,
            ..
        })
    ));
    let turned: Vec<&turn_ledger::Said> = said.iter().filter_map(Rec::turn).collect();
    assert!(matches!(
        turned[0],
        turn_ledger::Said::Answered {
            answer: Answer::Unsent,
            ..
        }
    ));
    assert!(matches!(
        turned[1],
        turn_ledger::Said::Say {
            what: What::Notice(Notice::Unsent),
            ..
        }
    ));
}

/// The phrase and the command heard to the utterance said, and then the
/// capture lost `frames` frames, or broke for `None`: the run, with the
/// index of the first record after the gap. The utterance was lent where it
/// was said, and the gap settles it with nothing more asked.
fn settled_by(frames: Option<u64>) -> (Run, usize) {
    let mut run = Run::new(Mode::Wake);
    run.phrase_and_command();
    let said = run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Utterance(_))));
    let Some(Rec::Transcribe {
        utterance,
        frames: lent,
        ..
    }) = run.said[said..].iter().find(|r| r.is_transcribe())
    else {
        panic!("lent where said: {:?}", &run.said[said..]);
    };
    assert_eq!(lent.len() as u64, utterance.address.span.len());
    assert!(utterance.address.span.end() <= run.next);
    let from = run.said.len();
    run.gap(frames);
    let said = &run.said[from..];
    assert!(said.iter().any(|r| matches!(
        r.capture(),
        Some(utterance_capture::Said::Closed(c)) if c.body.reason == Closing::Discontinuity
    )));
    assert!(
        said.iter()
            .any(|r| matches!(r.capture(), Some(utterance_capture::Said::Settled(_)))),
        "{said:?}"
    );
    assert!(
        !said
            .iter()
            .any(|r| matches!(r, Rec::Requests(_) | Rec::Unread { .. }) || r.is_transcribe()),
        "{said:?}"
    );
    let after = run.said.len();
    run.block();
    (run, after)
}

/// After [`settled_by`], the transcript of the utterance lent goes to the
/// gate at once and dispatches.
fn decided_after(frames: Option<u64>) {
    let (mut run, after) = settled_by(frames);
    assert!(
        !run.said[after..]
            .iter()
            .any(|r| matches!(r, Rec::Unread { .. }) || r.is_transcribe())
    );
    let lent = run.lent();
    let said = run.transcript("what time is it").to_vec();
    assert!(
        matches!(&said[1], Rec::Requests(transcript_requests::Said::Ready(u)) if *u == lent),
        "{said:?}"
    );
    assert!(
        matches!(&said[2], Rec::Gate(d) if d.body.verdict == Verdict::Dispatch),
        "{said:?}"
    );
    assert!(!said.iter().any(|r| r.capture().is_some()), "{said:?}");
}

#[test]
fn a_loss_closes_the_window_and_the_utterance_it_settled_is_decided_on_its_transcript() {
    decided_after(Some(1_600));
}

#[test]
fn a_break_closes_the_window_and_the_utterance_it_settled_is_decided_on_its_transcript() {
    decided_after(None);
}

#[test]
fn a_new_epoch_ends_the_old_and_listening_goes_on_in_the_new() {
    let mut run = Run::new(Mode::Wake);
    run.feed(4 * BLOCK);
    assert!(
        run.said
            .iter()
            .any(|r| matches!(r, Rec::Wake { address, .. } if address.epoch == EPOCH)),
        "the first blocks are scored"
    );
    let from = run.said.len();
    run.epoch(EPOCH);
    assert_eq!(run.said.len(), from, "the same identity says nothing");

    run.phrase_and_command();
    run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Utterance(_))));
    let from = run.said.len();
    run.epoch(NEXT_EPOCH);
    let said = &run.said[from..];
    let ended = first(said, 0, |r| {
        matches!(r, Rec::Front(FrontSaid::Discontinuity(d))
            if d.body.cause == Cause::EpochEnded && d.address.epoch == EPOCH)
    });
    let resets: Vec<(usize, Address)> = said
        .iter()
        .enumerate()
        .filter_map(|(i, r)| match r {
            Rec::Wake {
                what: "reset",
                address,
            } => Some((i, *address)),
            _ => None,
        })
        .collect();
    assert_eq!(resets.len(), 2, "{said:?}");
    let mut streams: Vec<StreamKey> = resets.iter().map(|(_, a)| a.stream).collect();
    streams.sort_by_key(|k| k.0);
    assert_eq!(streams, [CAPTURED, BEAMS]);
    for (i, address) in &resets {
        assert!(*i > ended);
        assert_eq!(address.epoch, EPOCH);
    }
    assert!(!said.iter().any(|r| matches!(r, Rec::Requests(_))));
    // Capture's settling belongs to the epoch that ended.
    assert!(said.iter().any(|r| matches!(
        r,
        Rec::Capture { epoch, said: utterance_capture::Said::Settled(_) } if *epoch == EPOCH
    )));

    // The new epoch counts from 0, below the old epoch's last index.
    run.next = 0;
    run.wave.clear();
    run.phrase_and_command();
    let from = run.said.len();
    run.until(Rec::is_transcribe);
    assert!(
        !run.said[from..]
            .iter()
            .any(|r| matches!(r, Rec::Unread { .. }))
    );
    let lent = run.lent();
    assert_eq!(lent.address.epoch, NEXT_EPOCH);
    let wakes: Vec<EpochId> = run.said[from..]
        .iter()
        .filter_map(|r| match r {
            Rec::Wake { address, .. } => Some(address.epoch),
            _ => None,
        })
        .collect();
    assert!(!wakes.is_empty() && wakes.iter().all(|&e| e == NEXT_EPOCH));
}

/// A turn whose reply asks to keep listening, its one play played whole,
/// with no reference sounding and none of it fed after the play.
fn played_unheard() -> Run {
    let mut run = answered(Mode::Wake, "Anything else?<listen/>");
    run.voice(Voice::Played);
    run
}

#[test]
fn a_listen_request_between_a_new_epoch_and_its_first_block_is_unplaced() {
    let mut run = played_unheard();
    run.epoch(NEXT_EPOCH);
    run.now += AUDIBLE_WAIT;
    let turn = run.turn();
    let said = run.taken(Taken::Time);
    let Rec::Outside { stamp, .. } = &said[0] else {
        panic!("{said:?}")
    };
    assert_eq!(stamp.at, None);
    let turned: Vec<&turn_ledger::Said> = said.iter().filter_map(Rec::turn).collect();
    assert!(
        matches!(turned[0], turn_ledger::Said::Ended { .. }),
        "{said:?}"
    );
    assert!(matches!(
        turned[1],
        turn_ledger::Said::Listen { after: None, .. }
    ));
    assert!(matches!(said.last().unwrap(), Rec::Unplaced(Owner::Turn(t)) if *t == turn));
    assert!(!said.iter().any(|r| r.capture().is_some()));
}

#[test]
fn a_listen_request_with_nothing_audible_opens_at_the_stream_s_position() {
    let mut run = played_unheard();
    run.now += AUDIBLE_WAIT;
    let position = run.pipeline.front().beams().held().end();
    let said = run.taken(Taken::Time);
    assert!(
        !said
            .iter()
            .any(|r| matches!(r.turn(), Some(turn_ledger::Said::Horizon { .. })))
    );
    assert!(said.iter().any(|r| matches!(
        r.turn(),
        Some(turn_ledger::Said::Listen { after: None, .. })
    )));
    let opened = said
        .iter()
        .find_map(|r| match r.capture() {
            Some(utterance_capture::Said::Opened(m)) => Some(m),
            _ => None,
        })
        .expect("a window opened");
    assert_eq!(opened.body.opening, Opening::Listen);
    assert_eq!(opened.span.start(), position);
}

#[test]
fn refusals_change_nothing_and_say_nothing() {
    let mut run = Run::new(Mode::Wake);
    let too_long = vec![0u8; (BLOCK + 1) * ROLES.len() * 2];
    let block = InputBlock::new(spec(), 0, &too_long).unwrap();
    let Run { pipeline, said, .. } = &mut run;
    let refused = pipeline
        .block(&block, &mut |s: Said<'_>| said.push(Rec::of(s)))
        .expect_err("too long");
    assert!(
        matches!(refused, PipelineError::BlockTooLong { frames, longest_block }
            if frames == BLOCK as u64 + 1 && longest_block == BLOCK as u64),
        "{refused}"
    );
    assert!(run.said.is_empty());

    // The front end's refusals: a block out of place, and on a pipeline
    // told no epoch, any block.
    run.block();
    let from = run.said.len();
    let silence = vec![0u8; BLOCK * ROLES.len() * 2];
    let misplaced = InputBlock::new(spec(), run.next + 1, &silence).unwrap();
    let Run { pipeline, said, .. } = &mut run;
    let refused = pipeline
        .block(&misplaced, &mut |s: Said<'_>| said.push(Rec::of(s)))
        .expect_err("not continuous");
    assert!(
        matches!(refused, PipelineError::Front(FrontError::NotContinuous { expected, got })
            if expected == BLOCK as u64 && got == BLOCK as u64 + 1),
        "{refused}"
    );
    assert_eq!(run.said.len(), from, "{:?}", &run.said[from..]);
    let mut unstated = Pipeline::new(config(Mode::Wake), spec(), models()).unwrap();
    let first = InputBlock::new(spec(), 0, &silence).unwrap();
    let mut said = Vec::new();
    let refused = unstated
        .block(&first, &mut |s: Said<'_>| said.push(Rec::of(s)))
        .expect_err("no epoch");
    assert!(
        matches!(refused, PipelineError::Front(FrontError::NoEpoch)),
        "{refused}"
    );
    assert!(said.is_empty(), "{said:?}");
    unstated
        .epoch_began(EPOCH, &mut |s: Said<'_>| said.push(Rec::of(s)))
        .unwrap();
    unstated
        .block(&first, &mut |s: Said<'_>| said.push(Rec::of(s)))
        .unwrap();

    let nowhere = Address {
        stream: BEAMS,
        epoch: EPOCH,
        span: Span::new(0, 1).unwrap(),
    };
    let refused = run.refused(Taken::Transcript {
        utterance: nowhere,
        heard: Ok(spoken("hello")),
    });
    assert!(
        matches!(
            refused,
            PipelineError::Transcript {
                misuse: transcript_requests::Misuse::NotAsked,
                ..
            }
        ),
        "{refused}"
    );

    // The same pipeline goes on: it hears, lends, and is refused a
    // transcript for another address than the one lent.
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    let refused = run.refused(Taken::Transcript {
        utterance: nowhere,
        heard: Ok(spoken("hello")),
    });
    assert!(
        matches!(
            refused,
            PipelineError::Transcript {
                misuse: transcript_requests::Misuse::NotAsked,
                ..
            }
        ),
        "{refused}"
    );
    run.transcript("what time is it");
    run.decided();
    let turn = run.turn();
    let refused = run.refused(Taken::Published {
        purpose: Purpose::Utterance {
            route: "kitchen".to_owned(),
            turn: turn.clone(),
        },
        outcome: Err(CallFailure::NotAttached),
    });
    assert!(matches!(refused, PipelineError::Purpose(_)), "{refused}");
    let refused = run.refused(Taken::Voice {
        owner: Owner::Turn(turn.clone()),
        voice: Voice::Played,
    });
    assert!(
        matches!(refused, PipelineError::Voice(turn_ledger::Misuse::Unasked)),
        "{refused}"
    );
    // The turn's publish is still the one asked.
    let said = run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn,
        },
        outcome: Ok(()),
    });
    assert!(matches!(
        said[1].link(),
        Some(brain_link::Said::Sent { .. })
    ));
}

#[test]
fn a_scorer_s_failure_leaves_the_pipeline_unusable_and_every_call_refuses() {
    let models = Models {
        wake: oww_test_data::models_failing_at_the_first_score().into(),
        speech: SileroModel::from_bytes(silero_vad::GRAPH).unwrap(),
    };
    let mut run = Run::built(config(Mode::Wake), models);
    let failed = loop {
        assert!(run.next < BUDGET as u64, "no failure: {:?}", run.said);
        let bytes = vec![0u8; BLOCK * ROLES.len() * 2];
        let block = InputBlock::new(spec(), run.next, &bytes).unwrap();
        let Run { pipeline, said, .. } = &mut run;
        match pipeline.block(&block, &mut |s: Said<'_>| said.push(Rec::of(s))) {
            Ok(()) => run.next += BLOCK as u64,
            Err(e) => break e,
        }
    };
    assert!(matches!(failed, PipelineError::Scoring(_)), "{failed}");

    let from = run.said.len();
    let bytes = vec![0u8; BLOCK * ROLES.len() * 2];
    let block = InputBlock::new(spec(), run.next, &bytes).unwrap();
    let gap = Gap {
        at_frame: run.next,
        frames: None,
        cause: LossCause::Overrun,
    };
    let dropped = Span::new(run.next, run.next + 1).unwrap();
    let Run { pipeline, said, .. } = &mut run;
    let sink = &mut |s: Said<'_>| said.push(Rec::of(s));
    let refused = [
        pipeline.epoch_began(NEXT_EPOCH, sink),
        pipeline.block(&block, sink),
        pipeline.gap(&gap, sink),
        pipeline.dropped(dropped, DropCause::QueueFull, sink),
    ];
    for refused in refused {
        assert!(
            matches!(refused, Err(PipelineError::Unusable)),
            "{refused:?}"
        );
    }
    let turn = TurnRef::new("t1").unwrap();
    for input in [
        Taken::Transcript {
            utterance: Address {
                stream: BEAMS,
                epoch: EPOCH,
                span: Span::new(0, 1).unwrap(),
            },
            heard: Ok(spoken("hello")),
        },
        Taken::BusEvent(reply(String::new())),
        Taken::BusEnded(End::Closed),
        Taken::Subscribed {
            channel: REPLIES.to_owned(),
            answer: Ok(Subscribed::Unavailable),
        },
        Taken::Published {
            purpose: Purpose::Utterance {
                route: ROUTE.to_owned(),
                turn: turn.clone(),
            },
            outcome: Ok(()),
        },
        Taken::Voice {
            owner: Owner::Turn(turn.clone()),
            voice: Voice::Played,
        },
        Taken::Time,
    ] {
        let refused = run.take(input);
        assert!(
            matches!(refused, Err(PipelineError::Unusable)),
            "{refused:?}"
        );
    }
    assert_eq!(run.said.len(), from, "{:?}", &run.said[from..]);
}

/// What `new` says of `config`, refused.
fn refusal(config: Config<'static>) -> BuildError {
    match Pipeline::new(config, spec(), models()) {
        Ok(_) => panic!("built"),
        Err(e) => e,
    }
}

#[test]
fn the_least_retention_is_the_sum_of_its_parts_and_one_frame_less_is_refused() {
    let at = config(Mode::Wake);
    let least = least(&at);
    let built = Pipeline::new(at, spec(), models()).unwrap();
    assert_eq!(built.least_retain_frames(), least);
    assert!(matches!(
        refusal(configured(least as usize - 1, Mode::Wake)),
        BuildError::Retention { retain_frames, least: named }
            if retain_frames as u64 == least - 1 && named == least
    ));
}

/// With a head of 22 beside the pinned head of 16, the least retention is
/// 7 680 frames more than with the head of 16 alone, the heads' reach back
/// being the longer head's, and one frame less is refused.
#[test]
fn a_head_of_22_raises_the_least_retention_by_7_680_frames() {
    static TWO: [Word<'static>; 2] = [
        JARVIS,
        Word {
            name: "of_22",
            phrase: "of twenty two",
            ..JARVIS
        },
    ];
    let mut c = config(Mode::Wake);
    let sixteen = Pipeline::new(c.clone(), spec(), models())
        .unwrap()
        .least_retain_frames();
    c.words = &TWO;
    let with_22 = || Models {
        wake: oww_test_data::models_beside_a_head_of_22().into(),
        ..models()
    };
    let least = sixteen + 7_680;
    let mut short = c.clone();
    short.front.retain_frames = least as usize - 1;
    assert!(matches!(
        Pipeline::new(short, spec(), with_22()).err(),
        Some(BuildError::Retention { least: named, .. }) if named == least
    ));
    c.front.retain_frames = least as usize;
    let built = Pipeline::new(c, spec(), with_22()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(built.least_retain_frames(), least);
}

#[test]
fn each_configuration_new_refuses_names_what_it_refused() {
    let base = || config(Mode::Wake);
    let expect = |config: Config<'static>, want: fn(&BuildError) -> bool| {
        let got = refusal(config);
        assert!(want(&got), "{got:?}");
        assert!(!got.to_string().is_empty());
    };

    let mut c = base();
    c.capture.wake_tail_frames = 0;
    expect(c, |e| matches!(e, BuildError::Capture(_)));
    let mut c = base();
    c.gate.no_speech_max = 2.0;
    expect(c, |e| matches!(e, BuildError::Gate(_)));
    let mut c = base();
    c.ledger.quiet_frames = 0;
    expect(c, |e| matches!(e, BuildError::Ledger(_)));
    let mut c = base();
    c.ledger.audible_wait = Duration::ZERO;
    expect(c, |e| matches!(e, BuildError::Ledger(_)));
    let mut c = base();
    c.announcements_waiting = 0;
    expect(c, |e| {
        matches!(
            e,
            BuildError::Announcements(announcements::InvalidConfig::NoneWaiting)
        )
    });
    let mut c = base();
    c.front.reference_block = 0;
    expect(c, |e| matches!(e, BuildError::Front(_)));
    let mut c = base();
    c.own_playback.tail_frames = 0;
    expect(c, |e| matches!(e, BuildError::OwnPlayback(_)));

    // The wake scorer's lag, 1 279, plus two microphones' beams' lag, plus
    // one: a block of the most is taken and one frame more is refused.
    let at_most = |frames: usize| {
        let mut c = configured(1_000_000, Mode::Mute);
        c.front.reference_block = frames;
        Pipeline::new(c, spec(), models())
    };
    let most = match at_most(4_096).err().expect("refused") {
        BuildError::ReferenceBlock {
            frames: 4_096,
            most,
        } => most,
        other => panic!("{other:?}"),
    };
    assert!(most > 1_279, "{most}");
    at_most(most as usize).unwrap_or_else(|e| panic!("{e}"));
    assert!(matches!(
        at_most(most as usize + 1).err().expect("refused"),
        BuildError::ReferenceBlock { frames, most: named } if frames == most + 1 && named == most
    ));

    let mut c = base();
    c.mic = 2;
    expect(c, |e| {
        matches!(
            e,
            BuildError::Scoring(ScoringError::Mic {
                mic: 2,
                channels: 2
            })
        )
    });

    let mut c = base();
    c.front.clock.nominal_hz = NonZeroU32::new(8_000).unwrap();
    let at_8k = StreamSpec::new(8_000, SampleFormat::S16Le, &ROLES).unwrap();
    let got = Pipeline::new(c, at_8k, models()).err().expect("refused");
    assert!(
        matches!(
            got,
            BuildError::Rate {
                hz: 8_000,
                scorers_hz: 16_000
            }
        ),
        "{got:?}"
    );
    let mut c = base();
    c.wake_gain = f64::NAN;
    expect(
        c,
        |e| matches!(e, BuildError::Scoring(ScoringError::Gain { gain }) if gain.is_nan()),
    );
    let mut c = base();
    c.listen_gain = 0.0;
    expect(
        c,
        |e| matches!(e, BuildError::ListenGain { gain } if *gain == 0.0),
    );
    let mut c = base();
    c.listen_gain = f64::INFINITY;
    expect(
        c,
        |e| matches!(e, BuildError::ListenGain { gain } if gain.is_infinite()),
    );

    static LONG: [Word<'static>; 1] = [Word {
        meaning: Meaning::Address {
            route: "a-route-name-that-is-longer-than-any-route-utterance-capture-takes",
        },
        ..JARVIS
    }];
    let mut c = base();
    c.words = &LONG;
    expect(c, |e| matches!(e, BuildError::RouteName { .. }));
    static ELSEWHERE: [Word<'static>; 1] = [Word {
        meaning: Meaning::Address { route: "kitchen" },
        ..JARVIS
    }];
    let mut c = base();
    c.words = &ELSEWHERE;
    expect(
        c,
        |e| matches!(e, BuildError::UnknownRoute { route, .. } if route == "kitchen"),
    );

    static COMMAND: [Word<'static>; 1] = [Word {
        meaning: Meaning::Command,
        ..JARVIS
    }];
    let mut c = base();
    c.words = &COMMAND;
    expect(
        c,
        |e| matches!(e, BuildError::NoCommandChannel { word } if word == JARVIS.name),
    );
    let mut c = base();
    c.routes = commanding_routes(JARVIS.name);
    expect(
        c,
        |e| matches!(e, BuildError::NotACommand { word } if word == JARVIS.name),
    );

    let mut c = base();
    c.ledger.continuation_wait = Duration::from_millis(12_500);
    expect(c, |e| matches!(e, BuildError::ContinuationWait { .. }));

    let mut c = base();
    c.saying_frames = 2_000_000;
    let least = least(&c);
    c.front.retain_frames = least as usize;
    expect(c, |e| matches!(e, BuildError::Pending { capacity: 64, .. }));
}

/// The bound on claims pending counts each word on each beam: a saying
/// whose claims fit the policy with one word is refused with two, and two
/// words build where they fit.
#[test]
fn claims_pending_are_counted_for_every_word() {
    static TWO: [Word<'static>; 2] = [
        JARVIS,
        Word {
            name: "alexa",
            phrase: "alexa",
            ..JARVIS
        },
    ];
    let two_words = |mut c: Config<'static>| {
        c.words = &TWO;
        c
    };
    let two_models = || Models {
        wake: oww_test_data::models_of(&[JARVIS.name, "alexa"]).into(),
        ..models()
    };
    Pipeline::new(two_words(config(Mode::Wake)), spec(), two_models())
        .unwrap_or_else(|e| panic!("{e}"));

    // A saying under which every claim pending ends in a stretch of twenty
    // refractories: 2 beams × 20 for one word, 2 words × 2 beams × 20 for two.
    let mut c = config(Mode::Wake);
    let front = aec_beams_pipeline::Pipeline::new(c.front, spec()).unwrap();
    let advance = c.longest_block + front.canceller_timing().lag + front.beams_timing().lag;
    c.saying_frames = 20 * openwakeword::REFRACTORY_SAMPLES - 1_279 - advance;
    c.front.retain_frames = least(&c) as usize;
    Pipeline::new(c.clone(), spec(), models()).unwrap_or_else(|e| panic!("{e}"));
    let got = Pipeline::new(two_words(c), spec(), two_models())
        .err()
        .expect("refused");
    assert!(
        matches!(
            got,
            BuildError::Pending {
                most: 80,
                words: 2,
                capacity: 64
            }
        ),
        "{got:?}"
    );
    assert_eq!(
        got.to_string(),
        "80 claims of 2 word(s) could pend, more than the wake policy's 64"
    );
}

/// The channel every command word of a test is published on.
const COMMANDS: &str = "brenn:pod.commands";

/// The standard route's table with `word` a command on [`COMMANDS`].
fn commanding_routes(word: &str) -> Routes {
    let (name, channels) = turn_script::routes()
        .iter()
        .map(|(name, channels)| (name.to_owned(), channels.clone()))
        .next()
        .expect("the standard table has a route");
    Routes::new(
        vec![(name, channels)],
        vec![(word.to_owned(), COMMANDS.to_owned())],
    )
    .unwrap()
}

/// Two words over one run: "Alexa" a command, said first, and "Hey Jarvis"
/// the standard address, said after it with the command that follows. The
/// command is published on its channel at high urgency and opens no window;
/// the address then opens its window as it does alone.
#[test]
fn a_granted_command_is_published_and_opens_no_window_and_an_address_after_it_opens_one() {
    const ALEXA: &str = "alexa";
    static WORDS: [Word<'static>; 2] = [
        JARVIS,
        Word {
            name: ALEXA,
            meaning: Meaning::Command,
            phrase: "alexa",
            ..JARVIS
        },
    ];
    let mut c = config(Mode::Wake);
    c.words = &WORDS;
    c.routes = commanding_routes(ALEXA);
    let models = Models {
        wake: oww_test_data::models_of(&[JARVIS.name, ALEXA]).into(),
        ..models()
    };
    let mut run = Run::built(c, models);
    let alexa = oww_test_data::alexa_s16();
    let phrase = oww_test_data::phrase_s16();
    // Two seconds between the two words, beyond a saying and a refractory.
    let jarvis_at = BEFORE + alexa.len() + 32_000;
    run.say(BEFORE, alexa);
    run.say(jarvis_at, phrase);
    run.say(
        jarvis_at + phrase.len() + PAUSE,
        oww_test_data::command_s16(),
    );

    let asked = run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Command { .. })));
    let expected = brain_codec::Command {
        pod: "pod".to_owned(),
        room: "kitchen".to_owned(),
        word: ALEXA.to_owned(),
    };
    assert_eq!(
        run.said[asked].turn(),
        Some(&turn_ledger::Said::Command {
            body: expected.clone()
        })
    );
    let granted = run.said[..asked]
        .iter()
        .rposition(|r| matches!(r, Rec::Ruling { granted: true }))
        .expect("the command was granted");
    assert!(
        run.said[granted..asked]
            .iter()
            .all(|r| r.turn().is_none() && !matches!(r, Rec::Publish { .. })),
        "the command is the grant's first message to the ledger"
    );
    let Rec::Publish { publish, purpose } = &run.said[asked + 1] else {
        panic!("{:?}", run.said[asked + 1]);
    };
    assert_eq!(
        purpose,
        &Purpose::Command {
            word: ALEXA.to_owned()
        }
    );
    assert_eq!(publish.channel, COMMANDS);
    assert_eq!(publish.text, expected.render());
    assert_eq!(publish.urgency, bus::Urgency::High);

    let nudge = run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Nudge { .. })));
    let opened = |r: &Rec| {
        r.capture()
            .is_some_and(|s| matches!(s, utterance_capture::Said::Opened(_)))
    };
    assert!(
        !run.said[..nudge].iter().any(opened),
        "a command opens no window"
    );
    assert!(
        !run.said.iter().any(|r| {
            matches!(r.turn(), Some(turn_ledger::Said::Started { .. }))
                || matches!(r, Rec::Publish { purpose: Purpose::Command { word }, .. } if word == JARVIS.name)
        }),
        "a command starts no turn"
    );
    let commands = run
        .said
        .iter()
        .filter(|r| {
            matches!(
                r,
                Rec::Publish {
                    purpose: Purpose::Command { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(commands, 1, "one saying publishes once");
    assert!(
        run.said[nudge..].iter().any(opened),
        "the address opens its window"
    );
}

/// A run under [`Mode::Wake`] of `words`, [`JARVIS`] first and `alexa`
/// second, on `routes`, both heads loaded.
fn jarvis_and_alexa(words: &'static [Word<'static>; 2], routes: Routes) -> Run {
    let mut c = config(Mode::Wake);
    c.words = words;
    c.routes = routes;
    let models = Models {
        wake: oww_test_data::models_of(&[JARVIS.name, "alexa"]).into(),
        ..models()
    };
    Run::built(c, models)
}

/// The `wake_end`s of the claims said in `said`, in order: each claim's span
/// ends [`CLAIM_LAG_FRAMES`] after it.
fn claim_ends(said: &[Rec]) -> Vec<u64> {
    said.iter()
        .filter_map(|r| match r {
            Rec::Wake {
                what: "claim",
                address,
            } => Some(address.span.end() - CLAIM_LAG_FRAMES),
            _ => None,
        })
        .collect()
}

/// Two words whose heads are both `hey_jarvis`, the second armed higher so
/// that it crosses in a later chunk: one sound fires both. The utterance is
/// asked with no phrase.
#[test]
fn two_words_fired_on_one_sound_in_different_chunks_ask_with_no_phrase() {
    static WORDS: [Word<'static>; 2] = [
        JARVIS,
        Word {
            name: "hey_jarvis_higher",
            threshold: 0.9,
            phrase: "hey jarvis again",
            ..JARVIS
        },
    ];
    let mut c = config(Mode::Wake);
    c.words = &WORDS;
    let models = Models {
        wake: oww_test_data::models_of(&[JARVIS.name, JARVIS.name]).into(),
        ..models()
    };
    let mut run = Run::built(c, models);
    run.phrase_and_command();
    let lent = run.until(Rec::is_transcribe);
    assert!(matches!(run.lent().body.opening, Opening::Grant { .. }));
    let mut ends = claim_ends(&run.said[..lent]);
    ends.dedup();
    assert!(ends.len() >= 2, "claims in more than one chunk: {ends:?}");
    assert_eq!(run.hint(), None);
}

/// A command word said after the wake word, beyond the hints' window of its
/// end, is another sound: the utterance the wake word opened is asked with
/// the wake word's phrase.
#[test]
fn a_command_word_said_later_in_the_command_leaves_the_wake_word_s_phrase() {
    const ALEXA: &str = "alexa";
    static WORDS: [Word<'static>; 2] = [
        JARVIS,
        Word {
            name: ALEXA,
            meaning: Meaning::Command,
            phrase: "alexa",
            ..JARVIS
        },
    ];
    let mut c = config(Mode::Wake);
    c.words = &WORDS;
    c.routes = commanding_routes(ALEXA);
    let models = Models {
        wake: oww_test_data::models_of(&[JARVIS.name, ALEXA]).into(),
        ..models()
    };
    let mut run = Run::built(c, models);
    let phrase = oww_test_data::phrase_s16();
    let alexa = oww_test_data::alexa_s16();
    let alexa_at = BEFORE + phrase.len() + PAUSE;
    run.say(BEFORE, phrase);
    run.say(alexa_at, alexa);
    run.say(alexa_at + alexa.len(), oww_test_data::command_s16());
    run.until(Rec::is_transcribe);
    let Opening::Grant { wake_end, .. } = run.lent().body.opening else {
        panic!("{:?}", run.lent());
    };
    let window = run.pipeline.hint_window_frames();
    let later: Vec<u64> = claim_ends(&run.said)
        .into_iter()
        .filter(|&end| end > wake_end + window)
        .collect();
    assert!(!later.is_empty(), "alexa is claimed beyond the window");
    assert_eq!(run.hint(), Some((JARVIS.name, turn_script::PHRASE)));
}

/// A pair of the saying's and the wake tail's figures, the frames of the
/// command laid after the wake phrase so that capture says the utterance at
/// the earliest probability it can, and the hints' window the pair gives.
struct Timed {
    saying_frames: u64,
    wake_tail_frames: u64,
    command_frames: usize,
    window: u64,
}

/// `flex_assistant`'s example pair: the saying and a claim's lag reach past
/// the wake tail and the release, and the window is the bound.
const FLEX_PAIR: Timed = Timed {
    saying_frames: 8_000,
    wake_tail_frames: 4_800,
    command_frames: 3_600,
    window: 7_616,
};

/// `aec_beams_replay`'s example pair: the window is the saying.
const AEC_PAIR: Timed = Timed {
    saying_frames: 6_400,
    wake_tail_frames: 8_000,
    command_frames: 8_000,
    window: 6_400,
};

/// Where the command is laid: over the wake phrase's trailing silence,
/// just after its speech ends.
const COMMAND_ON: usize = 55_200;

/// The timing the hints' window rests on, under `flex_assistant`'s pair,
/// whose window is the bound, and `aec_beams_replay`'s, whose window is the
/// saying. [`JARVIS`] is said, then the first frames of the command, so
/// that capture says the utterance at the earliest probability it can, the
/// first ending at or after the opening's `wake_end` + `wake_tail_frames` +
/// `release_frames`. By then every chunk of the beams whose claim's
/// `wake_end` is within the window has been scored, and every claim whose
/// span ends by then is said before the utterance: a claim within the
/// window is in hand when the utterance is said. The request carries the
/// word's phrase.
#[test]
fn a_claim_within_the_hints_window_is_in_hand_when_the_utterance_is_said_at_the_earliest() {
    let release = utterance_capture::Figures::PORTED.release_frames;
    assert!(
        FLEX_PAIR.saying_frames + CLAIM_LAG_FRAMES > FLEX_PAIR.wake_tail_frames + release,
        "flex_assistant's pair is one where the bound is the window"
    );
    assert_eq!(
        FLEX_PAIR.window,
        FLEX_PAIR.wake_tail_frames + release - CLAIM_LAG_FRAMES
    );
    assert!(AEC_PAIR.saying_frames + CLAIM_LAG_FRAMES <= AEC_PAIR.wake_tail_frames + release);
    assert_eq!(AEC_PAIR.window, AEC_PAIR.saying_frames);
    for timed in [&FLEX_PAIR, &AEC_PAIR] {
        let mut run = Run::with(timed_config(timed));
        run.say(BEFORE, oww_test_data::phrase_s16());
        run.say(
            COMMAND_ON,
            &oww_test_data::command_s16()[..timed.command_frames],
        );
        let ask = run.until(Rec::is_transcribe);
        let (wake_end, said) = said_at_the_earliest(&run, ask, timed);
        let window = timed.window;
        let scored = run.said[..said]
            .iter()
            .filter_map(|r| match r {
                Rec::Wake {
                    what: "score",
                    address,
                } if address.stream == BEAMS => Some(address.span.end()),
                _ => None,
            })
            .max()
            .expect("the beams are scored");
        assert!(
            scored >= wake_end + window + CLAIM_LAG_FRAMES,
            "scored through {scored}, the window's last claim ends at {}",
            wake_end + window + CLAIM_LAG_FRAMES
        );
        assert_eq!(run.hint(), Some((JARVIS.name, turn_script::PHRASE)));
    }
}

/// The pipeline's configuration under `timed`'s saying and wake tail.
fn timed_config(timed: &Timed) -> Config<'static> {
    let mut c = config(Mode::Wake);
    c.saying_frames = timed.saying_frames;
    c.capture.wake_tail_frames = timed.wake_tail_frames;
    c.front.retain_frames = least(&c) as usize;
    c
}

/// Of `run`, whose last request, at `ask`, is of a grant's utterance under
/// `timed`: asserts that the pipeline's window is `timed`'s, that the
/// probability saying the utterance is the earliest capture can say it at,
/// the first ending at or after the opening's `wake_end` +
/// `wake_tail_frames` + `release_frames`, and that every claim whose span
/// ends by then is said before the utterance. Gives the opening's
/// `wake_end` and where the utterance is said.
fn said_at_the_earliest(run: &Run, ask: usize, timed: &Timed) -> (u64, usize) {
    let Opening::Grant { wake_end, .. } = run.lent().body.opening else {
        panic!("{:?}", run.lent());
    };
    assert_eq!(run.pipeline.hint_window_frames(), timed.window);
    let release = utterance_capture::Figures::PORTED.release_frames;
    let earliest = wake_end + timed.wake_tail_frames + release;
    let said = run.said[..ask]
        .iter()
        .rposition(|r| matches!(r.capture(), Some(utterance_capture::Said::Utterance(_))))
        .expect("the utterance is said before it is asked");
    let read = run.said[..said]
        .iter()
        .rev()
        .find_map(|r| match r {
            Rec::Speech(p) => Some(p.address.span.end()),
            _ => None,
        })
        .expect("a probability says the utterance");
    assert!(
        (earliest..earliest + SILERO_CHUNK as u64).contains(&read),
        "said at {read}, the earliest {earliest}"
    );
    for (at, r) in run.said.iter().enumerate() {
        if let Rec::Wake {
            what: "claim",
            address,
        } = r
            && address.span.end() <= read
        {
            assert!(
                at < said,
                "a claim ending at {} said after",
                address.span.end()
            );
        }
    }
    (wake_end, said)
}

/// The Alexa clip from where its speech starts.
const ALEXA_FROM: usize = 700;

/// A second word's claim placed against the hints' window under a pair of
/// figures: the Alexa clip's first `alexa_frames` from [`ALEXA_FROM`], laid
/// at `alexa_at` over the end of [`JARVIS`]'s phrase, which the pinned
/// `alexa` head claims `after` frames after the opening's `wake_end`, with
/// the utterance said at the earliest. `hinted` is whether the request
/// carries the opening word's phrase.
struct Placed {
    timed: &'static Timed,
    alexa_at: usize,
    alexa_frames: usize,
    after: u64,
    hinted: bool,
}

/// A second address word claimed at a chosen chunk against the hints'
/// window, the utterance said at the earliest probability capture can say
/// it at. Under `flex_assistant`'s pair: a claim in the last chunk whose
/// `wake_end` is within the window gives no phrase; one a chunk later
/// leaves the opening word's, though it is in hand when the utterance is
/// said. Under `aec_beams_replay`'s: a claim at the window's last chunk
/// gives no phrase. In each, the second word's grant comes after the ask,
/// so the request is decided before the grant is.
///
/// Under `flex_assistant`'s pair a claim a chunk beyond the window is in
/// hand at the earliest saying: its span ends 64 frames after the earliest
/// end, and the first probability at or after it ends later still. The
/// order where that claim comes after the utterance is said does not arise
/// at the earliest saying; the stage's answer does not depend on it.
#[test]
fn a_second_word_claimed_at_the_window_s_edge_withholds_the_phrase_and_beyond_it_does_not() {
    const ALEXA: &str = "alexa";
    static WORDS: [Word<'static>; 2] = [
        JARVIS,
        Word {
            name: ALEXA,
            phrase: "alexa",
            ..JARVIS
        },
    ];
    let chunk = CLAIM_LAG_FRAMES;
    let placed = [
        Placed {
            timed: &FLEX_PAIR,
            alexa_at: 54_300,
            alexa_frames: 6_000,
            after: 6_400,
            hinted: false,
        },
        Placed {
            timed: &FLEX_PAIR,
            alexa_at: 55_196,
            alexa_frames: 5_000,
            after: 7_680,
            hinted: true,
        },
        Placed {
            timed: &AEC_PAIR,
            alexa_at: 54_300,
            alexa_frames: 9_000,
            after: 6_400,
            hinted: false,
        },
    ];
    for p in &placed {
        let window = p.timed.window;
        if p.hinted {
            assert!(p.after > window && p.after - chunk <= window);
        } else {
            assert!(p.after <= window && p.after + chunk > window);
        }
        let mut c = timed_config(p.timed);
        c.words = &WORDS;
        let models = Models {
            wake: oww_test_data::models_of(&[JARVIS.name, ALEXA]).into(),
            ..models()
        };
        let mut run = Run::built(c, models);
        run.say(BEFORE, oww_test_data::phrase_s16());
        run.say(
            p.alexa_at,
            &oww_test_data::alexa_s16()[ALEXA_FROM..ALEXA_FROM + p.alexa_frames],
        );
        let ask = run.until(Rec::is_transcribe);
        let (wake_end, _) = said_at_the_earliest(&run, ask, p.timed);
        let ends = claim_ends(&run.said[..ask]);
        let second = ends.iter().find(|&&end| end != wake_end);
        assert_eq!(
            second,
            Some(&(wake_end + p.after)),
            "the second word's first claim: {ends:?}"
        );
        let expected = p.hinted.then_some((JARVIS.name, turn_script::PHRASE));
        assert_eq!(run.hint(), expected);
        let granted = |r: &Rec| matches!(r, Rec::Ruling { granted: true });
        assert_eq!(
            run.said[..ask].iter().filter(|r| granted(r)).count(),
            1,
            "the opening word's grant alone before the ask"
        );
        let second_grant = match run.said[ask..].iter().position(granted) {
            Some(at) => ask + at,
            None => run.until(granted),
        };
        assert!(
            second_grant > ask,
            "the second word's grant at {second_grant}, the ask at {ask}"
        );
    }
}

/// A command word said over the reply of a turn: Barge cuts the reply, and
/// the command is published on its channel and opens no window.
#[test]
fn a_command_said_over_a_reply_cuts_it_and_is_published() {
    static WORDS: [Word<'static>; 2] = [
        JARVIS,
        Word {
            name: "alexa",
            meaning: Meaning::Command,
            phrase: "alexa",
            ..JARVIS
        },
    ];
    let mut run = jarvis_and_alexa(&WORDS, commanding_routes("alexa"));
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    run.transcript("what time is it");
    run.decided();
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn.clone(),
        },
        outcome: Ok(()),
    });
    run.taken(Taken::BusEvent(reply(format!(
        "<reply to=\"{turn}\"/>It is noon, and the weather is fine all afternoon."
    ))));
    run.voice(started(1));

    run.say(BEFORE, oww_test_data::alexa_s16());
    let at = barged(&mut run, &turn, None);
    assert!(matches!(&run.said[at + 1], Rec::Cut(Owner::Turn(t)) if *t == turn));
    // Barge is handed the grant before the ledger: the command follows the
    // cut.
    let asked = first(&run.said, at, |r| {
        matches!(r.turn(), Some(turn_ledger::Said::Command { .. }))
    });
    let expected = brain_codec::Command {
        pod: "pod".to_owned(),
        room: "kitchen".to_owned(),
        word: "alexa".to_owned(),
    };
    let Rec::Publish { publish, purpose } = &run.said[asked + 1] else {
        panic!("{:?}", run.said[asked + 1]);
    };
    assert_eq!(
        purpose,
        &Purpose::Command {
            word: "alexa".to_owned()
        }
    );
    assert_eq!(publish.channel, COMMANDS);
    assert_eq!(publish.text, expected.render());
    assert_eq!(publish.urgency, bus::Urgency::High);
    assert!(
        !run.said[at..].iter().any(|r| {
            matches!(r.capture(), Some(utterance_capture::Said::Opened(_)))
                || matches!(r.turn(), Some(turn_ledger::Said::Nudge { .. }))
        }),
        "a command opens no window and nudges no route"
    );
}

/// The second route of [`two_addresses_on_two_routes_each_dispatch_and_hear_only_their_own`].
const SECOND: &str = "second";
const SECOND_UTTERANCES: &str = "brenn:second.utterances";
const SECOND_REPLIES: &str = "brenn:second.replies";

/// A delivery of `body` on `channel`, as [`reply`] makes one on
/// [`REPLIES`].
fn reply_on(channel: &str, body: String) -> Event {
    let Event::Delivery(mut delivery) = reply(body) else {
        unreachable!()
    };
    delivery.channel = channel.to_owned();
    Event::Delivery(delivery)
}

/// The turn `run` last started, dispatched on `route` and its utterances
/// `channel`, then published; a reply naming it on `other`'s replies channel
/// is dropped for its route, and one on its own route's is taken and said.
fn dispatched_on(run: &mut Run, route: &str, channel: &str, other: (&str, &str)) {
    let turn = run.turn();
    let dispatch = run
        .said
        .iter()
        .rposition(|r| matches!(r.turn(), Some(turn_ledger::Said::Dispatch { .. })))
        .expect("a dispatch");
    assert!(
        matches!(run.said[dispatch].turn(), Some(turn_ledger::Said::Dispatch { route: r, .. }) if r == route)
    );
    let Rec::Publish { publish, purpose } = &run.said[dispatch + 1] else {
        panic!("{:?}", run.said[dispatch + 1]);
    };
    assert_eq!(
        purpose,
        &Purpose::Utterance {
            route: route.to_owned(),
            turn: turn.clone(),
        }
    );
    assert_eq!(publish.channel, channel);
    run.taken(Taken::Published {
        purpose: purpose.clone(),
        outcome: Ok(()),
    });

    let (other_route, other_replies) = other;
    let from = run.said.len();
    run.taken(Taken::BusEvent(reply_on(
        other_replies,
        format!("<reply to=\"{turn}\"/>Not from here."),
    )));
    assert!(
        run.said[from..].iter().any(|r| matches!(
            r.turn(),
            Some(turn_ledger::Said::Dropped { route: r, reason: turn_ledger::DropReason::Route, .. })
                if r == other_route
        )),
        "{:?}",
        &run.said[from..]
    );
    assert!(run.said[from..].iter().all(|r| r.say().is_none()));

    let replies = if route == ROUTE {
        REPLIES
    } else {
        SECOND_REPLIES
    };
    let from = run.said.len();
    run.taken(Taken::BusEvent(reply_on(
        replies,
        format!("<reply to=\"{turn}\"/>It is noon."),
    )));
    assert!(
        run.said[from..].iter().any(|r| r.say().is_some()),
        "{:?}",
        &run.said[from..]
    );
}

/// Two addresses, each to its own route: "Alexa" to a second route and,
/// once its turn has ended, "Hey Jarvis" to the standard one. Each is
/// nudged and dispatched on its own route, and a reply naming its turn on
/// the other route is dropped.
#[test]
fn two_addresses_on_two_routes_each_dispatch_and_hear_only_their_own() {
    static WORDS: [Word<'static>; 2] = [
        JARVIS,
        Word {
            name: "alexa",
            meaning: Meaning::Address { route: SECOND },
            phrase: "alexa",
            ..JARVIS
        },
    ];
    let routes = Routes::new(
        vec![
            (
                ROUTE.to_owned(),
                turn_script::routes()
                    .iter()
                    .find_map(|(name, channels)| (name == ROUTE).then(|| channels.clone()))
                    .expect("the standard table has the route"),
            ),
            (
                SECOND.to_owned(),
                RouteChannels {
                    utterances: SECOND_UTTERANCES.to_owned(),
                    replies: SECOND_REPLIES.to_owned(),
                    wake: Some("brenn:second.wake".to_owned()),
                    contract: None,
                    announcements: None,
                },
            ),
        ],
        Vec::new(),
    )
    .unwrap();
    let mut run = jarvis_and_alexa(&WORDS, routes);
    run.attached();
    run.taken(Taken::Subscribed {
        channel: SECOND_REPLIES.to_owned(),
        answer: Ok(bus::Subscribed::Open {
            replay_count: 0,
            gap: None,
        }),
    });
    let nudged_on = |said: &[Rec]| -> Vec<String> {
        said.iter()
            .filter_map(|r| match r.turn() {
                Some(turn_ledger::Said::Nudge { route }) => Some(route.clone()),
                _ => None,
            })
            .collect()
    };

    let alexa = oww_test_data::alexa_s16();
    run.say(BEFORE, alexa);
    run.say(BEFORE + alexa.len() + PAUSE, oww_test_data::command_s16());
    run.until(Rec::is_transcribe);
    // Each word's utterance is asked with its own phrase.
    assert_eq!(run.hint(), Some(("alexa", "alexa")));
    run.transcript("what time is it");
    run.decided();
    assert_eq!(nudged_on(&run.said), [SECOND]);
    dispatched_on(&mut run, SECOND, SECOND_UTTERANCES, (ROUTE, REPLIES));
    run.voice(started(1));
    run.sound(3_200);
    run.feed(3_200);
    run.now = s(3);
    run.voice(Voice::Played);
    run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Ended { .. })));

    let from = run.said.len();
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    assert_eq!(run.hint(), Some((JARVIS.name, turn_script::PHRASE)));
    run.transcript("what time is it");
    run.decided();
    assert_eq!(nudged_on(&run.said[from..]), [ROUTE]);
    dispatched_on(&mut run, ROUTE, UTTERANCES, (SECOND, SECOND_REPLIES));
}

/// Each gain resolved for a thing said in `said`, in order.
fn gains(said: &[Rec]) -> Vec<(f32, AutoStatus)> {
    said.iter()
        .filter_map(Rec::say)
        .map(|(_, gain)| (gain.applied_db(), gain.auto))
        .collect()
}

/// The reply `body` read for the open turn, after the reply marker.
fn replied(run: &mut Run, body: &str) -> Vec<Rec> {
    let turn = run.turn();
    let from = run.said.len();
    run.taken(Taken::BusEvent(reply(format!(
        "<reply to=\"{turn}\"/>{body}"
    ))));
    run.said.split_off(from)
}

/// The utterance bodies the ledger dispatched in `said`, rendered.
fn bodies(said: &[Rec]) -> Vec<String> {
    said.iter()
        .filter_map(|r| match r.turn() {
            Some(turn_ledger::Said::Dispatch { body, .. }) => Some(body.render()),
            _ => None,
        })
        .collect()
}

/// The room's sound in the microphones, a tone's peak in 16 bits: above the
/// dead level and well under the clips'.
const ROOM: i16 = 100;
/// A reply's sound in the microphones, louder than the room.
const REPLY_HEARD: i16 = 2_000;

/// `config` with the automatic adjustment on.
fn automatic() -> Config<'static> {
    let mut c = config(Mode::Wake);
    c.volume.auto.enabled = true;
    c
}

/// A run of `config` in which the room sounds before the phrase, and the
/// phrase and the command, lent.
fn lent_in_a_room(config: Config<'static>) -> Run {
    let mut run = Run::with(config);
    run.room(0, BEFORE, ROOM);
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    run
}

/// [`lent_in_a_room`], transcribed, sent, answered with `body` after the
/// reply marker, and its one play started.
fn answered_in_a_room(config: Config<'static>, body: &str) -> Run {
    let mut run = lent_in_a_room(config);
    run.transcript("what time is it");
    run.decided();
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn.clone(),
        },
        outcome: Ok(()),
    });
    run.taken(Taken::BusEvent(reply(format!(
        "<reply to=\"{turn}\"/>{body}"
    ))));
    run.voice(started(1));
    run
}

/// The reply played: the reference sounding over `frames` frames and the
/// reply heard in the microphones, then the play's end.
fn played_in_a_room(run: &mut Run, frames: usize) {
    run.sound(frames);
    run.room(0, frames, REPLY_HEARD);
    run.feed(frames);
    run.voice(Voice::Played);
}

/// The levels said in `said`, with their utterances' addresses.
fn levels(said: &[Rec]) -> Vec<(Address, brain_codec::Level)> {
    said.iter()
        .filter_map(Rec::level)
        .map(|(a, l)| (*a, *l))
        .collect()
}

/// `level`'s ambient, which was read now and not carried.
fn heard(level: &brain_codec::Level) -> brain_codec::Ambient {
    let ambient = level.ambient.expect("the room was heard");
    assert!(!ambient.carried, "{level:?}");
    ambient
}

#[test]
fn an_utterance_carries_the_room_s_level_heard_before_its_wake() {
    let mut run = lent_in_a_room(config(Mode::Wake));
    let utterance = run.lent().address;
    let from = run.said.len();
    run.transcript("what time is it");
    run.decided();
    let said = &run.said[from..];
    let [(address, level)] = levels(said)[..] else {
        panic!("one level: {said:?}");
    };
    assert_eq!(address, utterance);
    let ambient = heard(&level);
    assert!(
        (ambient.dbfs - tone_dbfs(ROOM)).abs() < 1.0,
        "{ambient:?} for a room at {}",
        tone_dbfs(ROOM)
    );
    assert_eq!(level.source, brain_codec::LevelSource::RawMic);
    assert_eq!((level.room.addressed, level.room.playing), (0, 0));
    let speech = level.speech_dbfs.expect("the wake word was heard");
    assert!(speech > ambient.dbfs + 20.0, "{level:?}");
    // Said before the ledger starts the turn, and put in its body.
    let at = first(said, 0, |r| r.level().is_some());
    let dispatched = first(said, 0, |r| {
        matches!(r.turn(), Some(turn_ledger::Said::Dispatch { .. }))
    });
    assert!(at < dispatched);
    let body = &bodies(said)[0];
    assert!(body.contains(r#""level":{"speech_dbfs":"#), "{body}");
    assert!(body.contains(r#""source":"raw_mic""#), "{body}");
}

#[test]
fn with_the_adjustment_on_every_segment_of_the_reply_follows_the_room() {
    let mut run = lent_in_a_room(automatic());
    run.transcript("what time is it");
    run.decided();
    let [(_, level)] = levels(&run.said)[..] else {
        panic!("one level");
    };
    let ambient = heard(&level);
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn,
        },
        outcome: Ok(()),
    });
    let one = replied(&mut run, "<continued/>One.");
    let two = replied(&mut run, "Two.");
    let term = (0.5 * (ambient.dbfs - -50.0)).clamp(-6.0, 6.0);
    for said in [&one, &two] {
        let gains: Vec<&Resolution> = said.iter().filter_map(Rec::say).map(|s| s.1).collect();
        let [gain] = gains[..] else {
            panic!("one say: {said:?}");
        };
        assert_eq!(gain.auto, AutoStatus::Applied);
        assert_eq!(gain.ambient_weight, Some(1.0));
        assert!((gain.auto_db - term).abs() < 1e-4, "{gain:?} for {term}");
        assert!((gain.applied_db() - (-3.0 + term)).abs() < 1e-4, "{gain:?}");
    }
}

#[test]
fn a_second_turn_sets_the_reply_and_the_first_turn_aside() {
    let mut run = answered_in_a_room(config(Mode::Wake), "It is noon.");
    played_in_a_room(&mut run, 6_400);
    let phrase = oww_test_data::phrase_s16();
    let gap = 40_000;
    run.room(0, gap, ROOM);
    run.say(gap, phrase);
    run.say(gap + phrase.len() + PAUSE, oww_test_data::command_s16());
    run.until(Rec::is_transcribe);
    let from = run.said.len();
    run.now += s(5);
    run.transcript("and the date");
    run.decided();
    let [(_, level)] = levels(&run.said[from..])[..] else {
        panic!("one level");
    };
    let ambient = heard(&level);
    assert!((ambient.dbfs - tone_dbfs(ROOM)).abs() < 1.0, "{level:?}");
    // The reply's four readings and its tail's; the first turn's phrase and
    // command.
    assert!(level.room.playing >= 4, "{level:?}");
    assert!(level.room.addressed >= 10, "{level:?}");
}

#[test]
fn a_follow_up_in_a_listen_window_reads_the_room_before_its_own_speech() {
    let mut run = answered_in_a_room(config(Mode::Wake), "Anything else?<listen/>");
    played_in_a_room(&mut run, 3_200);
    run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Listen { .. })));
    // Past the reply's tail, the room alone for a while.
    let quiet = 40_000;
    run.room(0, quiet, ROOM);
    run.say(quiet, oww_test_data::command_s16());
    run.until(Rec::is_transcribe);
    let utterance = run.lent();
    assert_eq!(utterance.body.opening, Opening::Listen);
    let from = run.said.len();
    run.now += s(1);
    run.transcript("and the date");
    run.decided();
    let [(address, level)] = levels(&run.said[from..])[..] else {
        panic!("one level");
    };
    assert_eq!(address, utterance.address);
    let ambient = heard(&level);
    assert!((ambient.dbfs - tone_dbfs(ROOM)).abs() < 1.0, "{level:?}");
    // Read before the guard ahead of the command, from the room after the
    // reply, and not before the first wake.
    assert!(ambient.age_ms <= 500, "{level:?}");
    assert!(level.room.playing > 0, "{level:?}");
}

#[test]
fn silence_before_the_phrase_is_no_room_and_is_counted_dead() {
    let mut run = lent(Mode::Wake);
    let from = run.said.len();
    run.transcript("what time is it");
    run.decided();
    let [(_, level)] = levels(&run.said[from..])[..] else {
        panic!("one level");
    };
    assert_eq!(level.ambient, None);
    assert!(level.room.dead > 0, "{level:?}");
    assert_eq!(level.room.held, level.room.dead + level.room.addressed);
}

/// The level `run` says for the utterance it lent next, transcribed.
fn level_of_next(run: &mut Run) -> brain_codec::Level {
    run.until(Rec::is_transcribe);
    let from = run.said.len();
    run.transcript("what time is it");
    run.decided();
    let [(_, level)] = levels(&run.said[from..])[..] else {
        panic!("one level: {:?}", &run.said[from..]);
    };
    level
}

#[test]
fn a_new_epoch_reads_the_room_of_that_epoch_alone() {
    let louder = 4 * ROOM;
    let mut run = Run::with(config(Mode::Wake));
    run.room(0, BEFORE, louder);
    run.feed(BEFORE);
    run.epoch(NEXT_EPOCH);
    run.room(0, BEFORE, ROOM);
    run.phrase_and_command();
    let level = level_of_next(&mut run);
    assert_eq!(run.lent().address.epoch, NEXT_EPOCH);
    let ambient = heard(&level);
    assert!((ambient.dbfs - tone_dbfs(ROOM)).abs() < 1.0, "{level:?}");
    // No reading of the first epoch is held, so fewer readings than its
    // room alone gave.
    assert!(
        u64::from(level.room.held) < BEFORE as u64 / 1_600,
        "{level:?}"
    );
}

#[test]
fn after_a_loss_or_a_break_the_room_is_metered_on() {
    for frames in [Some(5 * BLOCK as u64), None] {
        let mut run = Run::with(config(Mode::Wake));
        run.room(0, BEFORE, ROOM);
        run.feed(BEFORE);
        run.gap(frames);
        run.room(0, BEFORE, ROOM);
        run.phrase_and_command();
        let level = level_of_next(&mut run);
        let ambient = heard(&level);
        assert!(
            (ambient.dbfs - tone_dbfs(ROOM)).abs() < 1.0,
            "{frames:?}: {level:?}"
        );
        // Readings from both sides of the gap.
        assert!(
            u64::from(level.room.held) > BEFORE as u64 / 1_600,
            "{frames:?}: {level:?}"
        );
    }
}

/// The levels said for announcements in `said`, with their numbers.
fn announcement_levels(said: &[Rec]) -> Vec<(announcements::Id, brain_codec::Level)> {
    said.iter()
        .filter_map(Rec::announcement_level)
        .map(|(a, l)| (a, *l))
        .collect()
}

/// A run of `config` in a room heard for [`BEFORE`] frames, attached, with
/// `body` announced and said at a reading a second on: the run, and what
/// that reading said.
fn announced_in_a_room(config: Config<'static>, body: &str) -> (Run, Vec<Rec>) {
    let mut run = Run::with(config);
    run.room(0, BEFORE, ROOM);
    run.feed(BEFORE);
    run.attached();
    run.announce(body);
    run.now = s(1);
    let said = run.taken(Taken::Time).to_vec();
    (run, said)
}

/// The one announcement level in `said`, of the announcement last taken.
fn one_announcement_level(run: &Run, said: &[Rec]) -> brain_codec::Level {
    let [(number, level)] = announcement_levels(said)[..] else {
        panic!("one announcement level: {said:?}");
    };
    assert_eq!(number, run.announcement());
    assert_eq!(level.speech_dbfs, None, "{level:?}");
    assert_eq!(level.source, brain_codec::LevelSource::RawMic);
    level
}

#[test]
fn an_announcement_follows_the_room_as_last_heard() {
    let (run, said) = announced_in_a_room(automatic(), "Dinner is ready.");
    let level = one_announcement_level(&run, &said);
    let ambient = heard(&level);
    assert!((ambient.dbfs - tone_dbfs(ROOM)).abs() < 1.0, "{level:?}");
    let gains: Vec<&Resolution> = said.iter().filter_map(Rec::say).map(|s| s.1).collect();
    let [gain] = gains[..] else {
        panic!("one say: {said:?}");
    };
    let term = (0.5 * (ambient.dbfs - -50.0)).clamp(-6.0, 6.0);
    assert_eq!(gain.auto, AutoStatus::Applied);
    assert!((gain.auto_db - term).abs() < 1e-4, "{gain:?} for {term}");
    assert!((gain.applied_db() - (-3.0 + term)).abs() < 1e-4, "{gain:?}");
    let stage = first(&said, 0, |r| {
        matches!(r.announcements(), Some(announcements::Said::Say { .. }))
    });
    let at = first(&said, 0, |r| r.announcement_level().is_some());
    let say = first(&said, 0, |r| r.say().is_some());
    assert!(stage < at && at < say, "{said:?}");
}

#[test]
fn with_the_adjustment_off_an_announcement_s_level_is_still_said() {
    let (run, said) = announced_in_a_room(config(Mode::Wake), "Dinner is ready.");
    let level = one_announcement_level(&run, &said);
    heard(&level);
    assert_eq!(gains(&said), vec![(-3.0, AutoStatus::Off)]);
}

#[test]
fn an_announcement_in_silence_hears_no_room() {
    let mut run = Run::with(automatic());
    run.feed(BEFORE);
    run.attached();
    run.announce("Dinner is ready.");
    run.now = s(1);
    let said = run.taken(Taken::Time).to_vec();
    let level = one_announcement_level(&run, &said);
    assert_eq!(level.ambient, None);
    assert!(level.room.dead > 0, "{level:?}");
    assert_eq!(gains(&said), vec![(-3.0, AutoStatus::NoLevel)]);
}

#[test]
fn an_announcement_after_a_reply_reads_the_room_and_sets_the_turn_aside() {
    let mut run = answered_in_a_room(automatic(), "It is noon.");
    played_in_a_room(&mut run, 6_400);
    run.room(0, 40_000, ROOM);
    run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Ended { .. })));
    run.attached();
    run.announce("Dinner is ready.");
    run.now += s(1);
    let said = run.taken(Taken::Time).to_vec();
    let level = one_announcement_level(&run, &said);
    let ambient = heard(&level);
    assert!((ambient.dbfs - tone_dbfs(ROOM)).abs() < 1.0, "{level:?}");
    // The reply's readings and its tail's; the turn's phrase and command.
    assert!(level.room.playing >= 4, "{level:?}");
    assert!(level.room.addressed >= 10, "{level:?}");
    assert_eq!(gains(&said)[..].len(), 1);
    assert_eq!(gains(&said)[0].1, AutoStatus::Applied);
}

#[test]
fn an_announcement_s_own_db_overrides_and_its_level_is_still_said() {
    let (run, said) = announced_in_a_room(automatic(), "<volume db=\"-9\"/>Dinner is ready.");
    let level = one_announcement_level(&run, &said);
    heard(&level);
    assert_eq!(gains(&said), vec![(-9.0, AutoStatus::Overridden)]);
}

#[test]
fn an_announcement_that_turns_the_adjustment_on_is_itself_adjusted() {
    let (run, said) =
        announced_in_a_room(config(Mode::Wake), "<volume auto=\"on\"/>Dinner is ready.");
    one_announcement_level(&run, &said);
    let [(_, auto)] = gains(&said)[..] else {
        panic!("one say: {said:?}");
    };
    assert_eq!(auto, AutoStatus::Applied);
}

#[test]
fn an_announcement_at_a_new_epoch_s_start_says_the_level_carried() {
    let mut run = Run::with(automatic());
    run.room(0, BEFORE, ROOM);
    run.feed(BEFORE);
    run.attached();
    let first = run.announced_and_played("Dinner is ready.");
    let [(number, before)] = announcement_levels(&run.said)[..] else {
        panic!("one announcement level");
    };
    assert_eq!(number, first);
    let before = heard(&before);
    run.epoch(NEXT_EPOCH);
    run.announce("The timer is done.");
    run.now += s(5);
    let said = run.taken(Taken::Time).to_vec();
    let level = one_announcement_level(&run, &said);
    assert_eq!(level.room, brain_codec::RoomSurvey::default());
    assert_eq!(
        level.ambient,
        Some(brain_codec::Ambient {
            age_ms: before.age_ms + 5_000,
            carried: true,
            ..before
        })
    );
}

#[test]
fn a_room_mic_past_the_array_is_refused_at_build() {
    let mut c = config(Mode::Wake);
    c.room_mic = 2;
    let got = refusal(c);
    assert!(
        matches!(got, BuildError::RoomMic { mic: 2, mics: 2 }),
        "{got:?}"
    );
}

#[test]
fn a_hold_governs_its_own_message_and_the_next_utterance_reports_it() {
    let run = dispatched(Mode::Wake);
    let started = bodies(&run.said);
    assert_eq!(started.len(), 1);
    assert!(
        started[0].contains(r#""volume":{"held_db":-3.0,"auto":false,"#),
        "{started:?}"
    );

    let mut run = answered(
        Mode::Wake,
        r#"<volume hold="-6" auto="on"/><listen/>Anything else?"#,
    );
    let set = first(&run.said, 0, |r| r.volume().is_some());
    let say = first(&run.said, set, |r| r.say().is_some());
    assert!(matches!(
        run.said[set].volume(),
        Some(reply_volume::Said::Set { state, .. }) if state.held_db == -6.0 && state.auto
    ));
    // The ledger's own `Say` is passed on for the record before the request.
    assert!(matches!(
        run.said[say - 1].turn(),
        Some(turn_ledger::Said::Say { db: None, .. })
    ));
    let (what, gain) = run.said[say].say().unwrap();
    assert_eq!(*what, What::Text("Anything else?".to_owned()));
    // On, and the microphones read dead before the phrase: no room was
    // heard, so the standing volume.
    assert_eq!((gain.applied_db(), gain.auto), (-6.0, AutoStatus::NoLevel));
    assert_eq!((gain.held_db, gain.auto_db), (-6.0, 0.0));

    run.sound(3_200);
    run.feed(3_200);
    run.voice(Voice::Played);
    run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Listen { .. })));
    run.say(4_000, oww_test_data::command_s16());
    run.until(Rec::is_transcribe);
    let from = run.said.len();
    run.transcript("and the date");
    run.decided();
    let next = bodies(&run.said[from..]);
    assert_eq!(next.len(), 1);
    assert!(
        next[0].contains(r#""volume":{"held_db":-6.0,"auto":true,"#),
        "{next:?}"
    );
}

#[test]
fn a_db_governs_one_message_and_a_later_hold_leaves_earlier_gains_as_resolved() {
    let mut run = dispatched(Mode::Wake);
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn,
        },
        outcome: Ok(()),
    });
    let one = replied(&mut run, "<continued/>One.");
    let two = replied(&mut run, r#"<continued/><volume db="-12"/>Two."#);
    let three = replied(&mut run, "<continued/>Three.");
    let four = replied(&mut run, r#"<continued/><volume hold="-9"/>Four."#);
    let five = replied(&mut run, "Five.");
    assert_eq!(gains(&one), vec![(-3.0, AutoStatus::Off)]);
    assert_eq!(gains(&two), vec![(-12.0, AutoStatus::Overridden)]);
    assert_eq!(
        two.iter()
            .filter_map(Rec::say)
            .next()
            .unwrap()
            .1
            .override_db,
        Some(-12.0)
    );
    // A mark with only `db` changes no state and says nothing of it.
    assert!(two.iter().all(|r| r.volume().is_none()));
    assert_eq!(gains(&three), vec![(-3.0, AutoStatus::Off)]);
    assert_eq!(gains(&four), vec![(-9.0, AutoStatus::Off)]);
    assert_eq!(gains(&five), vec![(-9.0, AutoStatus::Off)]);
    // The requests already made keep the gains they were made with.
    let all: Vec<Rec> = [one, two, three, four, five]
        .into_iter()
        .flatten()
        .collect();
    assert_eq!(
        gains(&all),
        vec![
            (-3.0, AutoStatus::Off),
            (-12.0, AutoStatus::Overridden),
            (-3.0, AutoStatus::Off),
            (-9.0, AutoStatus::Off),
            (-9.0, AutoStatus::Off),
        ]
    );
    // An override beyond the bounds is clamped into them.
    let mut run = answered(Mode::Wake, r#"<volume db="40"/>Loud."#);
    assert_eq!(gains(&run.said), vec![(6.0, AutoStatus::Overridden)]);
    run.voice(Voice::Played);
}

#[test]
fn a_refused_mark_is_said_and_its_speech_is_still_asked_for() {
    let run = answered(Mode::Wake, r#"<volume hold="-20" min="5" max="-5"/>Hi."#);
    let volumes: Vec<&reply_volume::Said> = run.said.iter().filter_map(Rec::volume).collect();
    assert!(
        matches!(
            volumes[..],
            [reply_volume::Said::Refused {
                why: reply_volume::Refusal::MinAboveMax,
                ..
            }]
        ),
        "{volumes:?}"
    );
    assert_eq!(gains(&run.said), vec![(-3.0, AutoStatus::Off)]);
}

#[test]
fn a_dropped_replys_standing_volume_is_applied_when_it_is_read() {
    let mut run = dispatched(Mode::Wake);
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn.clone(),
        },
        outcome: Ok(()),
    });
    let from = run.said.len();
    run.taken(Taken::BusEvent(reply(
        r#"<reply to="elsewhere-9"/><volume hold="-20"/>Not yours."#.to_owned(),
    )));
    let dropped = &run.said[from..];
    let set = first(dropped, 0, |r| r.volume().is_some());
    let ledger = first(dropped, 0, |r| {
        matches!(r.turn(), Some(turn_ledger::Said::Dropped { .. }))
    });
    assert!(set < ledger, "{dropped:?}");
    assert!(matches!(
        dropped[set].volume(),
        Some(reply_volume::Said::Set { state, .. }) if state.held_db == -20.0
    ));
    assert!(dropped.iter().all(|r| r.say().is_none()));
    let taken = replied(&mut run, "Yours.");
    assert_eq!(gains(&taken), vec![(-20.0, AutoStatus::Off)]);
}

#[test]
fn a_notice_resolves_at_the_standing_volume() {
    let mut run = dispatched(Mode::Wake);
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn,
        },
        outcome: Ok(()),
    });
    run.now = RESPONSE_WAIT;
    let said = run.taken(Taken::Time);
    let asked: Vec<(&What, &Resolution)> = said.iter().filter_map(Rec::say).collect();
    assert_eq!(asked.len(), 1);
    assert_eq!(*asked[0].0, What::Notice(Notice::Unanswered));
    assert_eq!(
        (
            asked[0].1.applied_db(),
            asked[0].1.auto,
            asked[0].1.override_db
        ),
        (-3.0, AutoStatus::Off, None)
    );
}

/// The contract `c`'s pipeline publishes on its first attaching, with the
/// route given a contract channel.
fn published_contract(mut c: Config<'static>) -> String {
    c.routes = Routes::new(
        vec![(
            ROUTE.to_owned(),
            RouteChannels {
                utterances: UTTERANCES.to_owned(),
                replies: REPLIES.to_owned(),
                wake: Some(WAKE.to_owned()),
                contract: Some("brenn:pod.contract".to_owned()),
                announcements: None,
            },
        )],
        Vec::new(),
    )
    .unwrap();
    let mut run = Run::with(c);
    let said = run.taken(Taken::BusEvent(Event::Attached(Facts {
        session: "s-1".to_owned(),
        protocol: 6,
        max_body_bytes: 65_536,
        alert_granted: false,
    })));
    said.iter()
        .find_map(|r| match r {
            Rec::Publish {
                publish,
                purpose: Purpose::Contract { .. },
            } => Some(publish.text.clone()),
            _ => None,
        })
        .expect("the contract is published on attaching")
}

#[test]
fn the_contract_published_tells_the_lifetimes_the_link_enforces_and_the_reports() {
    let mut c = config(Mode::Wake);
    c.lifetimes =
        brain_link::Lifetimes::new(Duration::from_millis(2_500), Duration::from_millis(90_200))
            .expect("valid lifetimes");
    let text = published_contract(c);
    assert!(text.contains("message lives 3 seconds;"), "{text}");
    assert!(text.contains("at most 91."), "{text}");
    for report in [
        "`{\"type\": \"dropped\", ...}`",
        "`{\"type\": \"missed\", ...}`",
        "`{\"type\": \"restarted\", \"pod\": \"...\", \"room\": \"...\"}`",
    ] {
        assert!(text.contains(report), "{report:?} in {text}");
    }
}

#[test]
fn the_contract_published_states_the_volume_and_that_every_utterance_carries_a_level() {
    let text = published_contract(config(Mode::Wake));
    assert!(text.contains("# Volume"), "{text}");
    assert!(text.contains("The operator allows\n-30 to 6 dB"), "{text}");
    assert!(text.contains("Starts off."), "{text}");
    assert!(text.contains("Defaults: A 0.5, B -50."), "{text}");
    assert!(text.contains("Defaults: -6 and 6."), "{text}");
    assert!(
        !text.contains("This pod does not measure the room"),
        "{text}"
    );
    assert!(
        text.contains("Every utterance also carries a `level` object"),
        "{text}"
    );
}

#[test]
fn a_volume_the_state_refuses_is_refused_at_build() {
    let mut c = config(Mode::Wake);
    c.volume.held_db = 7.0;
    let got = refusal(c);
    assert!(
        matches!(
            got,
            BuildError::Volume(reply_volume::InvalidConfig::HeldOutside)
        ),
        "{got:?}"
    );
    assert_eq!(
        got.to_string(),
        "the volume state: the standing volume lies outside the volume's bounds"
    );
    let mut c = config(Mode::Wake);
    c.volume.auto.ambient_ref_dbfs = 3.0;
    assert!(matches!(
        refusal(c),
        BuildError::Volume(reply_volume::InvalidConfig::AmbientRef)
    ));
}

// Sound over the device's own playback: the reference scripted active.

/// A reply that does not say the wake phrase.
const NOON: &str = "It is noon, and the weather is fine all afternoon.";

/// Whether `r` is the policy's drop of a claim for the device's own
/// playback.
fn dropped_for_playback(r: &Rec) -> bool {
    matches!(r, Rec::Policy(s) if s.contains("Dropped") && s.contains("OwnPlayback"))
}

fn opened(r: &Rec) -> bool {
    matches!(r.capture(), Some(utterance_capture::Said::Opened(_)))
}

fn onset(r: &Rec) -> bool {
    matches!(r.capture(), Some(utterance_capture::Said::Onset(_)))
}

/// The reason a window closed, where `r` is a closing.
fn closed(r: &Rec) -> Option<Closing> {
    match r.capture() {
        Some(utterance_capture::Said::Closed(m)) => Some(m.body.reason),
        _ => None,
    }
}

/// The utterance said, where `r` is one, under its span.
fn said_utterance(r: &Rec) -> Option<(Span, Utterance)> {
    match r.capture() {
        Some(utterance_capture::Said::Utterance(m)) => Some((m.span, m.body)),
        _ => None,
    }
}

/// The waiting turn's publish answered, its reply `body` taken and its one
/// play started.
fn answer(run: &mut Run, body: &str) {
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn.clone(),
        },
        outcome: Ok(()),
    });
    run.taken(Taken::BusEvent(reply(format!(
        "<reply to=\"{turn}\"/>{body}"
    ))));
    run.voice(started(1));
}

#[test]
fn under_mute_a_wake_over_the_sounding_reply_is_dropped_and_does_nothing() {
    let mut run = answered(Mode::Mute, NOON);
    let phrase = oww_test_data::phrase_s16().len();
    run.sound(BEFORE + phrase + 4_000);
    run.phrase_and_command();
    let from = run.said.len();
    run.until(dropped_for_playback);
    run.feed(PAUSE + oww_test_data::command_s16().len() + 40_000);
    let said = &run.said[from..];
    assert!(
        said.iter().all(|r| !matches!(
            r,
            Rec::Ruling { .. } | Rec::Barge { .. } | Rec::Cut(_) | Rec::Transcribe { .. }
        ) && !opened(r)),
        "{said:?}"
    );
    assert!(
        said.iter()
            .any(|r| matches!(r, Rec::Front(FrontSaid::Reference(b)) if b.body.active))
    );
}

#[test]
fn under_mute_a_wake_in_a_pause_longer_than_the_tail_is_granted_and_cuts_the_reply() {
    let mut run = answered(Mode::Mute, NOON);
    let turn = run.turn();
    let phrase = oww_test_data::phrase_s16().len();
    // The first segment ends 20 000 frames before the phrase starts, and the
    // second starts once the command is long settled.
    run.sound(BEFORE - 20_000);
    run.sound_at(BEFORE + phrase + 80_000, 6_400);
    run.phrase_and_command();
    let from = run.said.len();
    let at = barged(&mut run, &turn, None);
    assert!(matches!(&run.said[at + 1], Rec::Cut(Owner::Turn(t)) if *t == turn));
    run.until(Rec::is_transcribe);
    assert!(
        run.said[from..].iter().all(|r| !dropped_for_playback(r)),
        "{:?}",
        &run.said[from..]
    );
}

#[test]
fn under_wake_a_wake_over_the_sounding_reply_cuts_it_and_its_command_is_marked() {
    let mut run = answered(Mode::Wake, NOON);
    let turn = run.turn();
    let phrase = oww_test_data::phrase_s16().len();
    run.sound(BEFORE + phrase + 4_000);
    run.phrase_and_command();
    let from = run.said.len();
    let at = barged(&mut run, &turn, None);
    assert!(matches!(&run.said[at + 1], Rec::Cut(Owner::Turn(t)) if *t == turn));
    run.until(Rec::is_transcribe);
    assert!(run.said[from..].iter().all(|r| !dropped_for_playback(r)));
    assert_eq!(run.lent().body.over_playback, Some(true));
}

#[test]
fn a_play_over_a_listen_window_closes_it_for_playback_in_either_mode() {
    for mode in [Mode::Wake, Mode::Mute] {
        let mut run = answered(mode, "Anything else?<listen/>");
        run.sound(3_200);
        run.feed(3_200);
        run.voice(Voice::Played);
        run.until(opened);
        // Nothing heard over the tail; then a play.
        run.feed(12_800);
        run.sound(3_200);
        let from = run.said.len();
        let at = run.until(|r| closed(r).is_some());
        assert_eq!(closed(&run.said[at]), Some(Closing::Playback), "{mode:?}");
        assert!(
            run.said[from..at].iter().all(|r| !onset(r)),
            "{mode:?}: {:?}",
            &run.said[from..at]
        );
    }
}

/// [`dispatched`] under `mode`, then the wake phrase granted while the turn
/// waits for its first reply; the reply then answered and started, its
/// reference sounding from `sounds_after` frames past the phrase's end for
/// `sounding` frames, with the command said from [`PAUSE`] frames past the
/// phrase's end. Returns the run, the waiting turn, the index of the grant's
/// ruling, and the first frame the reference sounds in.
fn granted_then_answered_over(
    mode: Mode,
    sounds_after: usize,
    sounding: usize,
) -> (Run, TurnRef, usize, u64) {
    let mut run = dispatched(mode);
    let waiting = run.turn();
    let phrase = oww_test_data::phrase_s16().len();
    let base = run.next;
    run.say(BEFORE, oww_test_data::phrase_s16());
    run.say(BEFORE + phrase + PAUSE, oww_test_data::command_s16());
    run.sound_at(BEFORE + phrase + sounds_after, sounding);
    let ruled = run.until(|r| matches!(r, Rec::Ruling { granted: true }));
    // No reply is in progress: Barge says nothing.
    assert!(
        !matches!(run.said.get(ruled + 1), Some(Rec::Barge { .. })),
        "{:?}",
        &run.said[ruled..]
    );
    answer(&mut run, NOON);
    let sounds_from = base + (BEFORE + phrase + sounds_after) as u64;
    assert!(
        run.next < sounds_from + 6_400,
        "the reply's play starts late"
    );
    (run, waiting, ruled, sounds_from)
}

#[test]
fn under_mute_a_command_the_awaited_reply_sounds_over_is_not_heard() {
    // The reply starts before the command and sounds past the deadline.
    let (mut run, waiting, ruled, _) = granted_then_answered_over(Mode::Mute, 2_000, 160_000);
    let at = run.until(|r| closed(r).is_some());
    assert_eq!(closed(&run.said[at]), Some(Closing::NothingHeard));
    // The wake word alone is a run, held; nothing is heard after it.
    let held = first(&run.said, ruled, |r| {
        matches!(r.capture(), Some(utterance_capture::Said::Held(_)))
    });
    let said = &run.said[held..at];
    assert!(
        said.iter()
            .all(|r| !onset(r) && said_utterance(r).is_none() && !matches!(r, Rec::Cut(_))),
        "{said:?}"
    );
    // The speech lines hold the scorer's own probabilities.
    assert!(
        said.iter()
            .any(|r| matches!(r, Rec::Speech(p) if p.body.p >= 0.5)),
        "{said:?}"
    );
    run.feed(32_000);
    assert!(
        run.said[ruled..]
            .iter()
            .all(|r| !r.is_transcribe() && !matches!(r, Rec::Cut(Owner::Turn(t)) if *t == waiting))
    );
}

#[test]
fn under_mute_a_command_the_awaited_reply_starts_over_is_cut_short_where_it_began() {
    // The command runs from PAUSE past the word's end, more than the wake
    // tail, when the reply starts.
    let (mut run, waiting, ruled, sounds_from) =
        granted_then_answered_over(Mode::Mute, PAUSE + 6_000, 160_000);
    let lent = run.until(Rec::is_transcribe);
    let utterances: Vec<(Span, Utterance)> = run.said[ruled..lent]
        .iter()
        .filter_map(said_utterance)
        .collect();
    let [(span, utterance)] = utterances[..] else {
        panic!("{utterances:?}");
    };
    assert!(span.end() <= sounds_from, "{span:?} {sounds_from}");
    assert_eq!(utterance.over_playback, Some(true));
    let from = run.said.len();
    run.now += s(1);
    run.transcript("what is the date");
    run.decided();
    first(
        &run.said,
        from,
        |r| matches!(r, Rec::Cut(Owner::Turn(t)) if *t == waiting),
    );
}

#[test]
fn under_wake_a_command_the_awaited_reply_sounds_over_is_heard_and_cuts_it() {
    let (mut run, waiting, ruled, _) = granted_then_answered_over(Mode::Wake, 2_000, 160_000);
    let lent = run.until(Rec::is_transcribe);
    let heard = run.said[ruled..lent]
        .iter()
        .filter_map(said_utterance)
        .next_back();
    assert_eq!(heard.map(|(_, u)| u.over_playback), Some(Some(true)));
    assert_eq!(run.lent().body.over_playback, Some(true));
    let from = run.said.len();
    run.now += s(1);
    run.transcript("what is the date");
    run.decided();
    first(
        &run.said,
        from,
        |r| matches!(r, Rec::Cut(Owner::Turn(t)) if *t == waiting),
    );
}

#[test]
fn under_mute_a_segment_that_starts_before_the_cut_lands_leaves_the_command_whole() {
    let mut run = answered(Mode::Mute, NOON);
    let turn = run.turn();
    let phrase = oww_test_data::phrase_s16();
    let command = oww_test_data::command_s16();
    let base = run.next;
    run.say(BEFORE, phrase);
    run.say(BEFORE + phrase.len(), command);
    // Three reference blocks inside the command, before the ruling.
    run.sound_at(BEFORE + phrase.len() + 2_048, 768);
    let from = run.said.len();
    let at = barged(&mut run, &turn, None);
    assert!(matches!(&run.said[at + 1], Rec::Cut(Owner::Turn(t)) if *t == turn));
    let lent = run.until(Rec::is_transcribe);
    let word_end = base + (BEFORE + phrase.len()) as u64;
    let speech_end = word_end + oww_test_data::COMMAND_AUDIBLE_END as u64;
    let utterance = run.lent();
    let span = utterance.address.span;
    assert!(span.start() <= word_end, "{span:?} {word_end}");
    assert!(span.end() + 8_000 >= speech_end, "{span:?} {speech_end}");
    assert_eq!(utterance.body.over_playback, Some(true));
    assert_eq!(
        run.said[from..lent]
            .iter()
            .filter(|r| r.is_transcribe())
            .count(),
        0
    );
    let from = run.said.len();
    run.now += s(1);
    run.transcript("what is the date");
    run.decided();
    assert_eq!(bodies(&run.said[from..]).len(), 1);
}

#[test]
fn a_window_is_read_no_further_than_the_playback_statement() {
    // A reference block longer than a block handed: the statement trails
    // the ring, and every probability is read once the statement reaches
    // it.
    let mut c = configured(1_000_000, Mode::Mute);
    c.front.reference_block = 1_024;
    let least = least(&c);
    c.front.retain_frames = least as usize;
    let mut run = Run::with(c);
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    let mut through = 0;
    for r in &run.said {
        match r {
            Rec::Front(FrontSaid::Reference(b)) => through = b.address.span.end(),
            Rec::Speech(p) => assert!(p.address.span.end() <= through, "{p:?} {through}"),
            _ => {}
        }
    }
    let lent = run.lent();
    assert_eq!(lent.body.over_playback, Some(false));
}

/// What the announcements said among `said`, in order.
fn announced(said: &[Rec]) -> Vec<announcements::Said> {
    said.iter()
        .filter_map(|r| r.announcements().cloned())
        .collect()
}

/// The first announcement a run takes: number 1.
fn first_announcement() -> announcements::Id {
    announcements::Id::new(NonZeroU64::new(1).unwrap())
}

#[test]
fn an_announcement_with_the_device_idle_is_said_at_the_next_reading() {
    let mut run = Run::new(Mode::Wake);
    run.attached();
    let said = run.announce("<volume db=\"-6\"/>Dinner is ready.").to_vec();
    let id = first_announcement();
    assert!(matches!(
        said[1].link(),
        Some(brain_link::Said::Announcement { .. })
    ));
    assert!(matches!(
        &announced(&said)[..],
        [announcements::Said::Taken { announcement, .. }] if *announcement == id
    ));
    assert!(said.iter().all(|r| r.say().is_none()), "{said:?}");

    run.now = s(1);
    let said = run.taken(Taken::Time).to_vec();
    assert!(matches!(said[0], Rec::Outside { .. }), "{said:?}");
    let owner = Owner::Announcement(id);
    let asked = first(&said, 0, |r| r.say().is_some());
    let Rec::Say {
        owner: asked_by,
        said: count,
        what,
        interruptible,
        gain,
    } = &said[asked]
    else {
        unreachable!()
    };
    assert_eq!(
        (asked_by, *count, what, *interruptible),
        (&owner, 1, &What::Text("Dinner is ready.".to_owned()), true)
    );
    assert_eq!(
        (gain.auto, gain.applied_db()),
        (AutoStatus::Overridden, -6.0)
    );
    assert!(matches!(
        &announced(&said)[..],
        [
            announcements::Said::Began { .. },
            announcements::Said::Say { db: Some(-6.0), .. },
        ]
    ));

    // Its play's start goes to no stage; its end ends it, and a reading
    // after says nothing.
    let said = run.voice_of(owner.clone(), started(1)).to_vec();
    assert_eq!(said.len(), 1, "{said:?}");
    let said = run.voice_of(owner, Voice::Played).to_vec();
    assert!(matches!(
        &announced(&said)[..],
        [announcements::Said::Ended {
            how: announcements::How::Played,
            ..
        }]
    ));
    run.now = s(2);
    assert!(run.taken(Taken::Time).is_empty());
}

#[test]
fn an_announcement_waits_through_a_window_a_transcript_and_a_turn() {
    let mut run = Run::new(Mode::Wake);
    run.attached();
    run.phrase_and_command();
    run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Opened(_))));
    let from = run.said.len();
    run.announce("<volume hold=\"-12\"/>The timer is done.");
    // A reading at which the announcement is not said.
    let nothing_said = |run: &mut Run| {
        run.now += s(1);
        let said = run.taken(Taken::Time);
        assert!(announced(said).is_empty(), "{said:?}");
    };
    // A window is open.
    nothing_said(&mut run);
    // A transcript is awaited.
    run.until(Rec::is_transcribe);
    nothing_said(&mut run);
    // A transcript is held until the utterance settles, and decided on at
    // the reading after.
    run.transcript("what time is it");
    nothing_said(&mut run);
    let said = run.decided();
    assert!(announced(said).is_empty(), "{said:?}");
    // A turn is open, answered, and its reply played.
    nothing_said(&mut run);
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn.clone(),
        },
        outcome: Ok(()),
    });
    run.taken(Taken::BusEvent(reply(format!(
        "<reply to=\"{turn}\"/>It is noon."
    ))));
    run.voice(started(1));
    nothing_said(&mut run);
    run.sound(3_200);
    run.feed(3_200);
    run.voice(Voice::Played);
    run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Ended { .. })));
    assert!(
        matches!(
            &announced(&run.said[from..])[..],
            [announcements::Said::Taken { .. }]
        ),
        "{:?}",
        announced(&run.said[from..])
    );
    // The mark's standing volume was applied when the announcement was
    // read, so it governed the turn's speech, played next.
    let volumes: Vec<&reply_volume::Said> =
        run.said[from..].iter().filter_map(Rec::volume).collect();
    assert!(
        matches!(volumes[..], [reply_volume::Said::Set { state, .. }] if state.held_db == -12.0),
        "{volumes:?}"
    );
    let turn_gain = run.said[from..]
        .iter()
        .find_map(|r| match r {
            Rec::Say {
                owner: Owner::Turn(_),
                gain,
                ..
            } => Some(*gain),
            _ => None,
        })
        .unwrap();
    assert_eq!(turn_gain.held_db, -12.0);

    // The first reading after the turn ends says it, applying nothing again.
    let at = run.said.len();
    run.now += s(1);
    run.taken(Taken::Time);
    let began = first(&run.said, at, |r| {
        matches!(r.announcements(), Some(announcements::Said::Began { .. }))
    });
    assert!(run.said[at..].iter().all(|r| r.volume().is_none()));
    let Some((_, gain)) = run.said[began + 1..].iter().find_map(Rec::say) else {
        panic!("not asked: {:?}", &run.said[at..])
    };
    assert_eq!(gain.held_db, -12.0);
}

#[test]
fn an_announcement_waits_while_the_window_a_reply_asked_for_is_open() {
    let mut run = answered(Mode::Wake, "Anything else?<listen/>");
    run.attached();
    run.announce("The timer is done.");
    run.sound(3_200);
    run.feed(3_200);
    run.voice(Voice::Played);
    run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Opened(_))));
    run.now += s(1);
    run.taken(Taken::Time);
    run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Closed(_))));
    assert!(
        run.said
            .iter()
            .all(|r| !matches!(r.announcements(), Some(announcements::Said::Began { .. })))
    );
    run.now += s(1);
    let said = run.taken(Taken::Time).to_vec();
    assert!(matches!(
        &announced(&said)[..],
        [
            announcements::Said::Began { .. },
            announcements::Said::Say { .. }
        ]
    ));
}

/// A run with one announcement taken, said and its play started.
fn announcing(body: &str) -> Run {
    let mut run = Run::new(Mode::Wake);
    run.attached();
    run.announce(body);
    run.now = s(1);
    run.taken(Taken::Time);
    run.voice_of(Owner::Announcement(first_announcement()), started(1));
    run
}

#[test]
fn a_wake_over_an_announcement_cuts_it() {
    let mut run = announcing("Dinner is ready, and it is getting cold.");
    let owner = Owner::Announcement(first_announcement());
    run.phrase_and_command();
    let at = run.until(|r| matches!(r, Rec::Barge { .. }));
    assert!(matches!(
        &run.said[at],
        Rec::Barge { owner: o, spared: None, .. } if *o == owner
    ));
    assert!(matches!(&run.said[at + 1], Rec::Cut(o) if *o == owner));
    assert!(matches!(
        run.said[at + 2].announcements(),
        Some(announcements::Said::Interrupted {
            by: announcements::By::Wake,
            ..
        })
    ));
    let said = run.voice_of(owner, Voice::Cut).to_vec();
    assert!(matches!(
        &announced(&said)[..],
        [announcements::Said::Ended {
            how: announcements::How::Cut,
            ..
        }]
    ));
}

#[test]
fn an_announcement_that_says_the_wake_phrase_is_spared_and_cut_by_the_turn_after() {
    let mut run = announcing("Say hey jarvis to hear the news.");
    let owner = Owner::Announcement(first_announcement());
    run.phrase_and_command();
    let at = run.until(|r| matches!(r, Rec::Barge { .. }));
    assert!(matches!(
        &run.said[at],
        Rec::Barge { owner: o, spared: Some(barge::Spared::SaysWord), .. } if *o == owner
    ));
    run.until(Rec::is_transcribe);
    run.transcript("what is the news");
    let said = run.decided().to_vec();
    let started = first(&said, 0, |r| {
        matches!(r.turn(), Some(turn_ledger::Said::Started { .. }))
    });
    assert!(matches!(
        &said[started + 1],
        Rec::Announcements(announcements::Said::Cut { .. })
    ));
    assert!(matches!(&said[started + 2], Rec::Cut(o) if *o == owner));
    assert!(matches!(
        said[started + 3].announcements(),
        Some(announcements::Said::Interrupted {
            by: announcements::By::Turn,
            ..
        })
    ));
}

#[test]
fn a_silent_announcement_ends_silent_and_the_next_comes_up_at_once() {
    let mut run = Run::new(Mode::Wake);
    run.attached();
    run.announce("<volume hold=\"-9\"/>");
    run.announce("Hello.");
    run.now = s(1);
    let said = run.taken(Taken::Time).to_vec();
    assert!(matches!(
        &announced(&said)[..],
        [
            announcements::Said::Began { .. },
            announcements::Said::Ended {
                how: announcements::How::Silent,
                ..
            },
            announcements::Said::Began { .. },
            announcements::Said::Say { .. },
        ]
    ));
    let asked: Vec<_> = said.iter().filter_map(Rec::say).collect();
    assert_eq!(asked.len(), 1, "{said:?}");
    assert_eq!(asked[0].1.held_db, -9.0);
}

#[test]
fn five_announcements_while_a_transcript_is_awaited_take_four_and_drop_one() {
    let mut run = lent(Mode::Wake);
    run.attached();
    let mut taken = 0;
    let mut dropped = 0;
    for i in 0..5 {
        for said in announced(run.announce(&format!("Number {i}."))) {
            match said {
                announcements::Said::Taken { .. } => taken += 1,
                announcements::Said::Dropped {
                    reason: announcements::DropReason::Backlogged,
                    ..
                } => dropped += 1,
                other => panic!("{other:?}"),
            }
        }
    }
    assert_eq!((taken, dropped), (4, 1));
}

#[test]
fn a_fate_for_no_announcement_in_progress_is_refused_and_a_reply_for_no_turn_dropped() {
    let mut run = Run::new(Mode::Wake);
    run.attached();
    let refused = run.refused(Taken::Voice {
        owner: Owner::Announcement(first_announcement()),
        voice: Voice::Played,
    });
    assert!(
        matches!(
            refused,
            PipelineError::AnnouncementVoice(announcements::Misuse::Unasked)
        ),
        "{refused}"
    );
    let said = run.taken(Taken::BusEvent(reply("Hello there.".to_owned())));
    assert!(said.iter().any(|r| matches!(
        r.turn(),
        Some(turn_ledger::Said::Dropped {
            reason: turn_ledger::DropReason::NoTurn,
            ..
        })
    )));
    // The pipeline is still usable: an announcement is taken and said.
    run.announce("Still here.");
    run.now = s(1);
    assert!(run.taken(Taken::Time).iter().any(|r| matches!(
        r,
        Rec::Say {
            owner: Owner::Announcement(_),
            ..
        }
    )));
}

/// The window capture opened, the first from `from` on whose opening is
/// `listen`'s, a listen request's where true and a grant's where false.
fn opened_from(said: &[Rec], from: usize, listen: bool) -> Option<Message<Opened>> {
    said[from..].iter().find_map(|r| match r.capture() {
        Some(utterance_capture::Said::Opened(m))
            if (m.body.opening == Opening::Listen) == listen =>
        {
            Some(m)
        }
        _ => None,
    })
}

/// The place of the window `opened`: its stream, channel and direction.
fn place_of(opened: &Message<Opened>) -> announcements::Place {
    announcements::Place {
        stream: opened.stream,
        channel: opened.body.channel,
        direction: opened.body.direction,
    }
}

/// The first of the announcements' [`announcements::Said::Listen`] from
/// `from` on, fed for: its index.
fn announcement_listens(run: &mut Run) -> usize {
    run.until(|r| matches!(r.announcements(), Some(announcements::Said::Listen { .. })))
}

#[test]
fn an_announcement_that_asks_to_listen_opens_a_window_where_the_wake_was_heard() {
    let mut config = config(Mode::Wake);
    config.capture.listen_wait_frames = 64_000;
    let mut run = heard_and_answered(config, "It is noon.<listen/>");
    // The turn's own window lasts the figure, and closes before the
    // announcement comes up.
    run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Closed(_))));
    let granted = opened_from(&run.said, 0, false).expect("the wake's window");
    let turn_window = opened_from(&run.said, 0, true).expect("the turn's window");
    assert_eq!(turn_window.span.len(), 64_000);

    let from = run.said.len();
    let id = run.announced_and_played("The timer is done. Set another?<listen/>");
    let listen = announcement_listens(&mut run);
    let Some(announcements::Said::Listen {
        announcement,
        route,
        place,
        after,
    }) = run.said[listen].announcements().cloned()
    else {
        unreachable!()
    };
    assert_eq!(
        (announcement, route.as_str(), place),
        (id, ROUTE, place_of(&granted))
    );
    assert_eq!(place.stream, BEAMS);
    assert!(
        announced(&run.said[from..listen])
            .iter()
            .any(|s| matches!(s, announcements::Said::Ended { how: announcements::How::Played, announcement } if *announcement == id))
    );
    let after = after.expect("the announcement was audible");
    assert_eq!((after.stream, after.epoch), (CAPTURED, EPOCH));
    let opened = opened_from(&run.said, listen, true).expect("the announcement's window");
    assert_eq!(place_of(&opened), place);
    assert_eq!(opened.body.route.as_str(), ROUTE);
    assert_eq!(opened.span.start(), after.span.end());
    assert_eq!(opened.span.len(), 64_000);

    // What is said in it is the announcement's route's, a turn with the
    // listen provenance.
    run.say(4_000, oww_test_data::command_s16());
    run.until(Rec::is_transcribe);
    assert_eq!(run.lent().body.opening, Opening::Listen);
    assert_eq!(run.lent().body.route.as_str(), ROUTE);
    run.now += s(1);
    run.transcript("set another one");
    let said = run.decided().to_vec();
    let gate = said
        .iter()
        .find_map(|r| match r {
            Rec::Gate(d) => Some(d.body),
            _ => None,
        })
        .unwrap();
    assert_eq!(gate.provenance, Provenance::Listen);
    assert!(said.iter().any(|r| matches!(
        r.turn(),
        Some(turn_ledger::Said::Started {
            provenance: Provenance::Listen,
            ..
        })
    )));
    assert!(said.iter().any(|r| matches!(
        r,
        Rec::Publish { publish, purpose: Purpose::Utterance { .. } }
            if publish.channel == UTTERANCES && publish.text.contains("set another one")
    )));
}

#[test]
fn an_announcement_that_asks_to_listen_before_any_wake_is_forgone_and_opens_no_window() {
    let mut run = Run::new(Mode::Wake);
    run.attached();
    let from = run.said.len();
    let id = run.announced_and_played("Good morning. Anything for today?<listen/>");
    run.feed(16_000);
    run.now += AUDIBLE_WAIT;
    run.taken(Taken::Time);
    let told = announced(&run.said[from..]);
    assert!(
        matches!(
            &told[told.len() - 2..],
            [
                announcements::Said::Ended {
                    how: announcements::How::Played,
                    ..
                },
                announcements::Said::Forgone {
                    announcement,
                    why: announcements::Forgone::Nowhere,
                },
            ] if *announcement == id
        ),
        "{told:?}"
    );
    assert!(opened_from(&run.said, from, true).is_none());
}

#[test]
fn a_wake_heard_while_an_announcement_s_listen_waits_keeps_its_window_and_the_request_is_forgone() {
    // The request waits for 96 000 quiet frames, longer than the phrase and
    // the command take to be heard after the announcement.
    let mut config = config(Mode::Wake);
    config.ledger.quiet_frames = 96_000;
    let mut run = heard_and_answered(config, "It is noon.");
    let id = run.announced_and_played("The timer is done.<listen/>");
    let from = run.said.len();
    run.phrase_and_command();
    let forgone =
        run.until(|r| matches!(r.announcements(), Some(announcements::Said::Forgone { .. })));
    assert!(matches!(
        run.said[forgone].announcements(),
        Some(announcements::Said::Forgone {
            announcement,
            why: announcements::Forgone::Engaged,
        }) if *announcement == id
    ));
    let granted = run.said[from..]
        .iter()
        .position(|r| {
            matches!(
                r.capture(),
                Some(utterance_capture::Said::Opened(m))
                    if matches!(m.body.opening, Opening::Grant { .. })
            )
        })
        .expect("the wake's window");
    assert!(from + granted < forgone);
    assert!(opened_from(&run.said, from, true).is_none());
    assert!(
        !announced(&run.said[from..])
            .iter()
            .any(|s| matches!(s, announcements::Said::Listen { .. }))
    );
    assert!(matches!(run.lent().body.opening, Opening::Grant { .. }));
}

#[test]
fn the_ledger_s_quiet_frames_rule_an_announcement_s_wait_as_a_turn_s() {
    let mut config = config(Mode::Wake);
    config.ledger.quiet_frames = 48_000;
    let mut run = heard_and_answered(config, "It is noon.");
    let from = run.said.len();
    run.announced_and_played("The timer is done.<listen/>");
    let listen = announcement_listens(&mut run);
    let blocks: Vec<(bool, u64)> = run.said[from..listen]
        .iter()
        .filter_map(|r| match r {
            Rec::Front(FrontSaid::Reference(b)) => Some((b.body.active, b.address.span.len())),
            _ => None,
        })
        .collect();
    let last_active = blocks.iter().rposition(|(active, _)| *active).unwrap();
    let quiet = &blocks[last_active + 1..];
    let counted: u64 = quiet.iter().map(|(_, len)| len).sum();
    let last = quiet.last().unwrap().1;
    assert!(counted >= 48_000 && counted - last < 48_000, "{counted}");
}

#[test]
fn a_loss_while_an_announcement_s_listen_waits_starts_its_quiet_count_again() {
    let mut config = config(Mode::Wake);
    config.ledger.quiet_frames = 48_000;
    let mut run = heard_and_answered(config, "It is noon.");
    run.announced_and_played("The timer is done.<listen/>");
    // Half the figure of quiet reference, then frames lost.
    run.feed(24_000);
    assert!(
        announced(&run.said)
            .iter()
            .all(|s| !matches!(s, announcements::Said::Listen { .. }))
    );
    run.gap(Some(1_600));
    let from = run.said.len();
    let listen = announcement_listens(&mut run);
    let blocks: Vec<(bool, u64)> = run.said[from..listen]
        .iter()
        .filter_map(|r| match r {
            Rec::Front(FrontSaid::Reference(b)) => Some((b.body.active, b.address.span.len())),
            _ => None,
        })
        .collect();
    assert!(blocks.iter().all(|(active, _)| !active), "{blocks:?}");
    let counted: u64 = blocks.iter().map(|(_, len)| len).sum();
    let last = blocks.last().unwrap().1;
    assert!(counted >= 48_000 && counted - last < 48_000, "{counted}");
}

#[test]
fn an_announcement_s_listen_settled_between_a_new_epoch_and_its_first_block_is_unplaced() {
    let mut run = heard_and_answered(config(Mode::Wake), "It is noon.");
    let id = run.announced_and_played("The timer is done.<listen/>");
    run.epoch(NEXT_EPOCH);
    run.now += AUDIBLE_WAIT;
    let said = run.taken(Taken::Time).to_vec();
    assert!(
        matches!(
            &announced(&said)[..],
            [announcements::Said::Listen {
                announcement,
                after: Some(after),
                ..
            }] if *announcement == id && after.epoch == EPOCH
        ),
        "{said:?}"
    );
    assert!(matches!(
        said.last().unwrap(),
        Rec::Unplaced(Owner::Announcement(a)) if *a == id
    ));
    assert!(!said.iter().any(|r| r.capture().is_some()));
}

#[test]
fn an_announcing_route_whose_name_capture_does_not_take_is_refused() {
    let long = "r".repeat(65);
    let with = |announcements: bool| {
        let mut c = config(Mode::Wake);
        let standard = turn_script::routes()
            .iter()
            .map(|(name, channels)| (name.to_owned(), channels.clone()))
            .collect::<Vec<_>>();
        let mut table = standard;
        table.push((
            long.clone(),
            RouteChannels {
                utterances: "brenn:second.utterances".to_owned(),
                replies: "brenn:second.replies".to_owned(),
                wake: None,
                contract: None,
                announcements: announcements.then(|| "brenn:second.announcements".to_owned()),
            },
        ));
        c.routes = Routes::new(table, Vec::new()).unwrap();
        c
    };
    let refused = refusal(with(true));
    assert!(
        matches!(&refused, BuildError::AnnouncementsRoute { route, .. } if *route == long),
        "{refused:?}"
    );
    assert!(!refused.to_string().is_empty());
    Pipeline::new(with(false), spec(), models()).unwrap_or_else(|e| panic!("{e}"));
}

/// `event`, a scripted delivery, published and read `after_ms` later than
/// the script's own.
fn published_later(event: Event, after_ms: i64) -> Event {
    let Event::Delivery(mut delivery) = event else {
        panic!("not a delivery: {event:?}")
    };
    delivery.published_unix_ms += after_ms;
    delivery.received_unix_ms += after_ms;
    Event::Delivery(delivery)
}

/// `event`, a scripted delivery, read `late_ms` later than the script's.
fn read_late(event: Event, late_ms: i64) -> Event {
    let Event::Delivery(mut delivery) = event else {
        panic!("not a delivery: {event:?}")
    };
    delivery.received_unix_ms += late_ms;
    Event::Delivery(delivery)
}

/// The state the last [`reply_volume::Said::Set`] among `said` left.
fn last_set(said: &[Rec]) -> brain_codec::VolumeState {
    said.iter()
        .rev()
        .find_map(|r| match r.volume() {
            Some(reply_volume::Said::Set { state, .. }) => Some(*state),
            _ => None,
        })
        .expect("a volume set")
}

fn refused_for(said: &[Rec], why: brain_link::Refusal) -> bool {
    said.iter().any(
        |r| matches!(r.link(), Some(brain_link::Said::Refused { reason, .. }) if *reason == why),
    )
}

#[test]
fn a_refused_messages_standing_volume_is_applied_whichever_the_reason() {
    // Read before its hold's first answer: possibly replayed.
    let mut run = Run::new(Mode::Wake);
    let said = run
        .taken(Taken::BusEvent(turn_script::announcement(
            1,
            r#"<volume hold="-15"/>Said before the restart."#,
        )))
        .to_vec();
    assert!(
        refused_for(&said, brain_link::Refusal::Replayed),
        "{said:?}"
    );
    assert_eq!(last_set(&said).held_db, -15.0);
    assert!(announced(&said).is_empty(), "{said:?}");

    // Read past its lifetime.
    let mut run = Run::new(Mode::Wake);
    run.attached();
    let said = run
        .taken(Taken::BusEvent(read_late(
            turn_script::announcement(1, r#"<volume hold="-18"/>Too late."#),
            31_000,
        )))
        .to_vec();
    assert!(refused_for(&said, brain_link::Refusal::Expired), "{said:?}");
    assert_eq!(last_set(&said).held_db, -18.0);
    assert!(announced(&said).is_empty(), "{said:?}");
}

/// A start's replay of a route's two channels, the reply published a second
/// after the announcement, handed with the reply first or last.
fn replayed_at_a_start(reply_first: bool) -> Vec<Rec> {
    let mut run = Run::new(Mode::Wake);
    run.taken(Taken::BusEvent(Event::Attached(turn_script::facts())));
    for channel in [REPLIES, turn_script::ANNOUNCEMENTS] {
        run.taken(Taken::Subscribed {
            channel: channel.to_owned(),
            answer: Ok(Subscribed::Open {
                replay_count: 1,
                gap: None,
            }),
        });
    }
    let newer = published_later(
        reply(r#"<volume hold="-10" k_ambient="0.25"/>Newer."#.to_owned()),
        1_000,
    );
    let older = turn_script::announcement(1, r#"<volume hold="-20" auto="on"/>Older."#);
    let from = run.said.len();
    let order = if reply_first {
        [newer, older]
    } else {
        [older, newer]
    };
    for event in order {
        run.taken(Taken::BusEvent(event));
    }
    run.said[from..].to_vec()
}

#[test]
fn a_starts_replay_of_two_channels_leaves_the_latest_published_setting_in_either_order() {
    for reply_first in [true, false] {
        let said = replayed_at_a_start(reply_first);
        assert!(
            refused_for(&said, brain_link::Refusal::Replayed),
            "{said:?}"
        );
        let state = last_set(&said);
        assert_eq!(
            (state.held_db, state.k_ambient, state.auto),
            (-10.0, 0.25, true),
            "reply first: {reply_first}"
        );
        let stale = said
            .iter()
            .filter(|r| matches!(r.volume(), Some(reply_volume::Said::Stale { .. })))
            .count();
        assert_eq!(stale, usize::from(reply_first), "{said:?}");
    }
}

#[test]
fn an_announcement_waiting_behind_a_turn_does_not_replace_a_newer_replys_volume() {
    let mut run = dispatched(Mode::Wake);
    run.attached();
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn.clone(),
        },
        outcome: Ok(()),
    });
    run.announce(r#"<volume hold="-12"/>The timer is done."#);
    let from = run.said.len();
    run.taken(Taken::BusEvent(published_later(
        reply(format!(
            r#"<reply to="{turn}"/><volume hold="-6"/>It is noon."#
        )),
        1_000,
    )));
    assert_eq!(gains(&run.said[from..]), vec![(-6.0, AutoStatus::Off)]);
    run.voice(started(1));
    run.sound(3_200);
    run.feed(3_200);
    run.voice(Voice::Played);
    run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Ended { .. })));

    let at = run.said.len();
    run.now += s(1);
    run.taken(Taken::Time);
    assert!(
        announced(&run.said[at..])
            .iter()
            .any(|s| matches!(s, announcements::Said::Began { .. })),
        "{:?}",
        &run.said[at..]
    );
    assert!(run.said[at..].iter().all(|r| r.volume().is_none()));
    let asked: Vec<_> = run.said[at..].iter().filter_map(Rec::say).collect();
    assert_eq!(asked.len(), 1, "{:?}", &run.said[at..]);
    assert_eq!(asked[0].1.held_db, -6.0);
}

#[test]
fn a_backlogged_announcements_standing_volume_stands_over_the_older_waiting_ones() {
    let mut run = lent(Mode::Wake);
    run.attached();
    for i in 0..4 {
        run.announce(&format!(r#"<volume hold="-12"/>Number {i}."#));
    }
    let said = run
        .taken(Taken::BusEvent(published_later(
            turn_script::announcement(5, r#"<volume hold="-18"/>One too many."#),
            1_000,
        )))
        .to_vec();
    assert!(
        matches!(
            &announced(&said)[..],
            [announcements::Said::Dropped {
                reason: announcements::DropReason::Backlogged,
                ..
            }]
        ),
        "{said:?}"
    );
    assert_eq!(last_set(&said).held_db, -18.0);
}

/// Every `dropped` and `missed` report `said` asks to publish: its text, its
/// urgency and its purpose.
fn reports(said: &[Rec]) -> Vec<(String, bus::Urgency, Purpose)> {
    said.iter()
        .filter_map(|r| match r {
            Rec::Publish { publish, purpose }
                if matches!(purpose, Purpose::Dropped { .. } | Purpose::Missed { .. }) =>
            {
                Some((publish.text.clone(), publish.urgency, purpose.clone()))
            }
            _ => None,
        })
        .collect()
}

/// The message `event` delivers, as a report names it.
fn origin_of(event: &Event) -> brain_codec::Origin {
    let Event::Delivery(delivery) = event else {
        panic!("not a delivery: {event:?}")
    };
    let bus::Body::Text(body) = &delivery.body else {
        panic!("not text: {delivery:?}")
    };
    brain_codec::Origin {
        channel: delivery.channel.clone(),
        message_id: delivery.message_id.clone(),
        published_unix_ms: delivery.published_unix_ms,
        released_unix_ms: delivery.released_unix_ms,
        body: body.clone(),
    }
}

/// The one `dropped` report of `event`'s message, as the pipeline's pod and
/// room state it, with its urgency.
fn dropped_report(
    event: &Event,
    kind: brain_codec::Kind,
    reason: brain_codec::DroppedReason,
    age: Duration,
    urgency: bus::Urgency,
) -> (String, bus::Urgency, Purpose) {
    let report =
        brain_codec::Dropped::new("pod", "kitchen", kind, origin_of(event), reason, age, s(30));
    (
        report.render(),
        urgency,
        Purpose::Dropped {
            route: ROUTE.to_owned(),
        },
    )
}

/// Where a run's holds stand before the delivery a case hands it.
#[derive(Debug, Clone, Copy)]
enum Before {
    /// No answer read: every row is possibly replayed.
    Nothing,
    /// Both holds answered open with nothing replayed.
    Attached,
    /// The replies hold answered open counting one row replayed.
    Replaying,
}

/// A `dropped` report's kind, reason, age and urgency.
type Reported = (
    brain_codec::Kind,
    brain_codec::DroppedReason,
    Duration,
    bus::Urgency,
);

#[test]
fn each_refusal_of_a_message_that_acts_is_reported_at_its_urgency() {
    use brain_codec::DroppedReason::{Expired, Replayed};
    use brain_codec::Kind::{Announcement, Reply};
    use bus::Urgency::{Low, Normal};
    let late = |event: Event| read_late(event, 31_000);
    let fresh = Duration::from_millis(40);
    let old = Duration::from_millis(31_040);
    // (how the hold stands first, the delivery, what is reported)
    let cases: Vec<(Before, Event, Option<Reported>)> = vec![
        (
            Before::Nothing,
            turn_script::announcement(1, "Replayed, fresh."),
            Some((Announcement, Replayed, fresh, Normal)),
        ),
        (
            Before::Nothing,
            late(turn_script::announcement(1, "Replayed, stale.")),
            Some((Announcement, Replayed, old, Low)),
        ),
        (
            Before::Replaying,
            reply("<reply/>Replayed, fresh.".to_owned()),
            Some((Reply, Replayed, fresh, Normal)),
        ),
        (
            Before::Replaying,
            late(reply("<reply/>Replayed, stale.".to_owned())),
            None,
        ),
        (
            Before::Attached,
            late(turn_script::announcement(1, "Too late.")),
            Some((Announcement, Expired, old, Normal)),
        ),
        (
            Before::Attached,
            late(reply("<reply/>Too late.".to_owned())),
            Some((Reply, Expired, old, Normal)),
        ),
        (
            Before::Attached,
            late(turn_script::announcement(1, r#"<volume hold="-12"/>"#)),
            None,
        ),
    ];
    for (before, event, want) in cases {
        let mut run = Run::new(Mode::Wake);
        match before {
            Before::Nothing => {}
            Before::Attached => {
                run.attached();
            }
            Before::Replaying => {
                run.taken(Taken::BusEvent(Event::Attached(turn_script::facts())));
                run.taken(Taken::Subscribed {
                    channel: REPLIES.to_owned(),
                    answer: Ok(Subscribed::Open {
                        replay_count: 1,
                        gap: None,
                    }),
                });
            }
        }
        let said = run.taken(Taken::BusEvent(event.clone())).to_vec();
        assert!(
            said.iter()
                .any(|r| matches!(r.link(), Some(brain_link::Said::Refused { .. }))),
            "{event:?}: {said:?}"
        );
        let want: Vec<_> = want
            .into_iter()
            .map(|(kind, reason, age, urgency)| dropped_report(&event, kind, reason, age, urgency))
            .collect();
        assert_eq!(reports(&said), want, "{event:?}");
    }
}

#[test]
fn a_backlogged_announcement_is_reported() {
    let mut run = Run::new(Mode::Wake);
    run.attached();
    for n in 0..announcements::PORTED_WAITING {
        run.announce(&format!("Waiting {n}."));
    }
    let event = turn_script::announcement(99, "One too many.");
    let said = run.taken(Taken::BusEvent(event.clone())).to_vec();
    assert_eq!(
        reports(&said),
        vec![dropped_report(
            &event,
            brain_codec::Kind::Announcement,
            brain_codec::DroppedReason::Backlogged,
            Duration::from_millis(40),
            bus::Urgency::Normal,
        )]
    );
}

#[test]
fn an_announcement_that_waits_past_its_lifetime_is_not_said_and_is_reported() {
    let mut run = Run::new(Mode::Wake);
    run.attached();
    run.announce("First.");
    run.taken(Taken::Time);
    let first = run.announcement();
    run.voice_of(Owner::Announcement(first), started(1));
    let event = turn_script::announcement(2, "Second, waiting.");
    run.announce("Second, waiting.");
    run.now += s(31);
    let said = run.taken(Taken::Time).to_vec();
    assert!(
        announced(&said)
            .iter()
            .any(|a| matches!(a, announcements::Said::Expired { .. })),
        "{said:?}"
    );
    assert!(
        !announced(&said)
            .iter()
            .any(|a| matches!(a, announcements::Said::Say { .. })),
        "{said:?}"
    );
    // Its life ended 30 s less its 40 ms age after it was read; the offer
    // came 31 s after.
    assert_eq!(
        reports(&said),
        vec![dropped_report(
            &event,
            brain_codec::Kind::Announcement,
            brain_codec::DroppedReason::Expired,
            Duration::from_millis(31_040),
            bus::Urgency::Normal,
        )]
    );
}

#[test]
fn a_volume_only_announcement_backlogged_or_expired_is_not_reported() {
    let mut run = Run::new(Mode::Wake);
    run.attached();
    for n in 0..announcements::PORTED_WAITING {
        run.announce(&format!("Waiting {n}."));
    }
    let said = run.announce(r#"<volume hold="-12"/>"#).to_vec();
    assert!(
        matches!(
            &announced(&said)[..],
            [announcements::Said::Dropped {
                reason: announcements::DropReason::Backlogged,
                ..
            }]
        ),
        "{said:?}"
    );
    assert_eq!(reports(&said), vec![], "a message that does not act");

    let mut run = Run::new(Mode::Wake);
    run.attached();
    run.announce("First.");
    run.taken(Taken::Time);
    let first = run.announcement();
    run.voice_of(Owner::Announcement(first), started(1));
    run.announce(r#"<volume hold="-12"/>"#);
    run.now += s(31);
    let said = run.taken(Taken::Time).to_vec();
    assert!(
        announced(&said)
            .iter()
            .any(|a| matches!(a, announcements::Said::Expired { .. })),
        "{said:?}"
    );
    assert_eq!(reports(&said), vec![], "a message that does not act");
}

#[test]
fn a_span_that_may_have_lost_rows_is_reported_as_missed() {
    let mut run = Run::new(Mode::Wake);
    run.attached();
    let said = run
        .taken(Taken::BusEvent(Event::Resubscribed {
            channel: turn_script::ANNOUNCEMENTS.to_owned(),
            replay_count: 0,
            gap: Some(bus::Gap::EpochChanged),
        }))
        .to_vec();
    let report = brain_codec::Missed::new(
        "pod",
        "kitchen",
        brain_codec::Kind::Announcement,
        turn_script::ANNOUNCEMENTS,
        brain_codec::MissedCause::EpochChanged,
        None,
        None,
        None,
    );
    assert_eq!(
        reports(&said),
        vec![(
            report.render(),
            bus::Urgency::Normal,
            Purpose::Missed {
                route: ROUTE.to_owned()
            }
        )]
    );
}

#[test]
fn a_delivery_whose_dropped_is_above_zero_is_reported_as_an_overflow() {
    let mut run = Run::new(Mode::Wake);
    run.attached();
    let Event::Delivery(mut delivery) = turn_script::announcement(1, "Hello.") else {
        panic!("a delivery");
    };
    delivery.dropped = 3;
    let said = run
        .taken(Taken::BusEvent(Event::Delivery(delivery)))
        .to_vec();
    let report = brain_codec::Missed::new(
        "pod",
        "kitchen",
        brain_codec::Kind::Announcement,
        turn_script::ANNOUNCEMENTS,
        brain_codec::MissedCause::Overflow,
        Some(3),
        None,
        Some(turn_script::PUBLISHED_UNIX_MS),
    );
    let missed: Vec<_> = reports(&said)
        .into_iter()
        .filter(|(_, _, purpose)| matches!(purpose, Purpose::Missed { .. }))
        .collect();
    assert_eq!(
        missed,
        vec![(
            report.render(),
            bus::Urgency::Normal,
            Purpose::Missed {
                route: ROUTE.to_owned()
            }
        )]
    );
}

#[test]
fn the_restarted_report_is_published_at_the_first_attachment() {
    let mut run = Run::new(Mode::Wake);
    let said = run
        .taken(Taken::BusEvent(Event::Attached(turn_script::facts())))
        .to_vec();
    let restarted: Vec<_> = said
        .iter()
        .filter_map(|r| match r {
            Rec::Publish { publish, purpose } if matches!(purpose, Purpose::Restarted { .. }) => {
                Some((publish.clone(), purpose.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        restarted,
        vec![(
            bus::Publish {
                channel: turn_script::UTTERANCES.to_owned(),
                text: brain_codec::Restarted {
                    pod: "pod".to_owned(),
                    room: "kitchen".to_owned(),
                }
                .render(),
                urgency: bus::Urgency::Low,
            },
            Purpose::Restarted {
                route: ROUTE.to_owned()
            },
        )]
    );
}

#[test]
fn a_replayed_reply_naming_no_turn_is_not_taken_for_the_waiting_turns_answer() {
    let mut run = Run::new(Mode::Wake);
    run.taken(Taken::BusEvent(Event::Attached(turn_script::facts())));
    for (channel, replay_count) in [(REPLIES, 1), (turn_script::ANNOUNCEMENTS, 0)] {
        run.taken(Taken::Subscribed {
            channel: channel.to_owned(),
            answer: Ok(Subscribed::Open {
                replay_count,
                gap: None,
            }),
        });
    }
    run.dispatch();
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn.clone(),
        },
        outcome: Ok(()),
    });

    let replayed = reply("<reply/>An answer from before the start.".to_owned());
    let said = run.taken(Taken::BusEvent(replayed.clone())).to_vec();
    assert!(
        said.iter().any(|r| matches!(
            r.link(),
            Some(brain_link::Said::Refused {
                reason: brain_link::Refusal::Replayed,
                ..
            })
        )),
        "{said:?}"
    );
    assert!(said.iter().all(|r| r.turn().is_none()), "{said:?}");
    assert!(said.iter().all(|r| r.say().is_none()), "{said:?}");
    assert_eq!(
        reports(&said),
        vec![dropped_report(
            &replayed,
            brain_codec::Kind::Reply,
            brain_codec::DroppedReason::Replayed,
            Duration::from_millis(40),
            bus::Urgency::Normal,
        )]
    );

    // The turn still waits: its own reply, the span's next row, answers it.
    let Event::Delivery(mut live) = reply(format!("<reply to=\"{turn}\"/>It is noon.")) else {
        unreachable!()
    };
    live.seq = 2;
    let said = run.taken(Taken::BusEvent(Event::Delivery(live))).to_vec();
    assert!(
        said.iter().any(|r| matches!(
            r.turn(),
            Some(turn_ledger::Said::Segment { turn: answered, index: 1, .. }) if *answered == turn
        )),
        "{said:?}"
    );
}

#[test]
fn an_announcement_published_during_a_detach_is_said_after_the_resubscribe() {
    let mut run = Run::new(Mode::Wake);
    run.attached();
    run.taken(Taken::BusEvent(Event::Detached {
        detail: "transport closed".to_owned(),
    }));
    run.taken(Taken::BusEvent(Event::Attached(turn_script::facts())));
    run.taken(Taken::BusEvent(Event::Resubscribed {
        channel: turn_script::ANNOUNCEMENTS.to_owned(),
        replay_count: 1,
        gap: None,
    }));
    let missed = turn_script::announcement(1, "Published while away.");
    let said = run.taken(Taken::BusEvent(missed)).to_vec();
    assert!(
        said.iter()
            .any(|r| matches!(r.link(), Some(brain_link::Said::Announcement { .. }))),
        "{said:?}"
    );
    assert!(
        matches!(&announced(&said)[..], [announcements::Said::Taken { .. }]),
        "{said:?}"
    );

    run.now += s(1);
    let after = run.taken(Taken::Time).to_vec();
    let id = run.announcement();
    assert!(
        announced(&after).iter().any(
            |a| matches!(a, announcements::Said::Began { announcement } if *announcement == id)
        ),
        "{after:?}"
    );
    assert!(
        after.iter().any(|r| matches!(
            r.say(),
            Some((What::Text(text), _)) if text == "Published while away."
        )),
        "{after:?}"
    );
    for r in said.iter().chain(&after) {
        assert!(
            !matches!(
                r.announcements(),
                Some(announcements::Said::Expired { .. } | announcements::Said::Dropped { .. })
            ),
            "{r:?}"
        );
    }
    assert_eq!(reports(&said), vec![]);
    assert_eq!(reports(&after), vec![]);
}
