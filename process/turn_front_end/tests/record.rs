//! [`Record`] on a scripted turn: each message as the line its table names,
//! and under `decisions` exactly four kinds left out.
//!
//! **Clocks.** The run's indices are of `turn_script`'s capture clock in the
//! epochs it states; its readings are the [`std::time::Duration`]s it keeps
//! from zero.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::rc::Rc;
use std::time::Duration;

use aec_beams_pipeline::Said as FrontSaid;
use announcements::{Id, Owner};
use brain_codec::TurnRef;
use brenn_stage::{Address, Addressed, Message, Span};
use bus::{Event, Facts, Subscribed};
use event_lines::Lines;
use recorded_series::{Shared, without_ts};
use serde_json::Value;
use turn_front_end::Record;
use turn_lines::{Detail, Read, Started};
use turn_pipeline::{Said, Unreadable};
use turn_script::{
    AUDIBLE_WAIT, BEAMS, CAPTURED, CLOCK, EPOCH, NEXT_EPOCH, Rec, Run, Taken, s, spoken,
};
use wake_arbiter::{Refusal, Ruling, SourceId, Sourced};
use wake_claim::{Direction, WakeClaim};
use wake_policy::{Dropped, Meaning, Reason, WakeRequest};

/// The four events left out under [`Detail::Decisions`].
const LEFT_OUT: [&str; 4] = [
    "front_end_observation",
    "front_end_reference",
    "wake_score",
    "speech_probability",
];

fn header(detail: Detail) -> Started {
    Started {
        record_id: "0123456789abcdef0123456789abcdef".to_owned(),
        stream_key: CAPTURED,
        clock_id: CLOCK.id,
        nominal_rate_hz: CLOCK.nominal_hz.get(),
        epoch_id: EPOCH,
        epoch_first_seen_wall_us: 1_700_000_000_000_000,
        host_boot_id: "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0".to_owned(),
        now_origin_mono_us: 5_000_000,
        turn_tag: "t".to_owned(),
        earlier_epochs: 0,
        detail,
    }
}

/// The line the table names for `rec`.
fn event(rec: &Rec) -> String {
    match rec {
        Rec::Front(FrontSaid::Observation(_)) => "front_end_observation".into(),
        Rec::Front(FrontSaid::Reference(_)) => "front_end_reference".into(),
        Rec::Front(FrontSaid::Discontinuity(_)) => "front_end_discontinuity".into(),
        Rec::Wake { what, .. } => format!("wake_{what}"),
        Rec::Policy(p) if p.contains("Request") => "wake_request".into(),
        Rec::Policy(_) => "wake_dropped".into(),
        Rec::Ruling { granted: true } => "wake_grant".into(),
        Rec::Ruling { granted: false } => "wake_refusal".into(),
        Rec::Barge { spared: None, .. } => "barge_cut".into(),
        Rec::Barge {
            spared: Some(_), ..
        } => "barge_spared".into(),
        Rec::BargeMark(barge::Marked::Set { .. }) => "barge_mark_set".into(),
        Rec::BargeMark(barge::Marked::Refused { .. }) => "barge_mark_refused".into(),
        Rec::Cut(_) => "cut_asked".into(),
        Rec::Speech(_) => "speech_probability".into(),
        Rec::SpeechClipped => "speech_clipped".into(),
        Rec::Capture { said, .. } => match said {
            utterance_capture::Said::Opened(_) => "listen_opened",
            utterance_capture::Said::Onset(_) => "speech_onset",
            utterance_capture::Said::Held(_) => "listen_held",
            utterance_capture::Said::Utterance(_) => "utterance",
            utterance_capture::Said::Withdrawn(_) => "utterance_withdrawn",
            utterance_capture::Said::Settled(_) => "utterance_settled",
            utterance_capture::Said::Closed(_) => "listen_closed",
            utterance_capture::Said::Unopened(_) => "listen_unopened",
        }
        .into(),
        Rec::Gate(_) => "transcript_gate".into(),
        Rec::Turn(t) => match t {
            turn_ledger::Said::Nudge { .. } => "turn_nudge",
            turn_ledger::Said::Command { .. } => "turn_command",
            turn_ledger::Said::Dispatch { .. } => "turn_dispatch",
            turn_ledger::Said::Say { .. } => "turn_say",
            turn_ledger::Said::Listen { .. } => "turn_listen",
            turn_ledger::Said::Started { .. } => "turn_started",
            turn_ledger::Said::Segment { .. } => "turn_segment",
            turn_ledger::Said::Answered { .. } => "turn_answered",
            turn_ledger::Said::Horizon { .. } => "turn_horizon",
            turn_ledger::Said::Ended { .. } => "turn_ended",
            turn_ledger::Said::Dropped { .. } => "turn_reply_dropped",
            turn_ledger::Said::Cut { .. } => "turn_cut",
            turn_ledger::Said::Interrupted { .. } => "turn_interrupted",
            turn_ledger::Said::ReplyOver { .. } => "turn_reply_over",
            turn_ledger::Said::Interruption { .. } => "turn_interruption",
        }
        .into(),
        Rec::Announcements(a) => match a {
            announcements::Said::Taken { .. } => "announcement_taken",
            announcements::Said::Dropped { .. } => "announcement_dropped",
            announcements::Said::Expired { .. } => "announcement_expired",
            announcements::Said::Began { .. } => "announcement_began",
            announcements::Said::Say { .. } => "announcement_say",
            announcements::Said::Cut { .. } => "announcement_cut",
            announcements::Said::Interrupted { .. } => "announcement_interrupted",
            announcements::Said::Ended { .. } => "announcement_ended",
            announcements::Said::Listen { .. } => "announcement_listen",
            announcements::Said::Forgone { .. } => "announcement_forgone",
        }
        .into(),
        Rec::Level { .. } => "turn_level".into(),
        Rec::AnnouncementLevel { .. } => "announcement_level".into(),
        Rec::Volume(reply_volume::Said::Set { .. }) => "turn_volume_set".into(),
        Rec::Volume(reply_volume::Said::Refused { .. }) => "turn_volume_refused".into(),
        Rec::Volume(reply_volume::Said::Stale { .. }) => "turn_volume_stale".into(),
        Rec::Say { .. } => "turn_gain".into(),
        Rec::Link(l) => brain_lines::line(l).0.into(),
        Rec::Requests(r) => match r {
            transcript_requests::Said::Ask(_) => "transcript_ask",
            transcript_requests::Said::Forgo(_) => "transcript_forgone",
            transcript_requests::Said::Unanswered(_) => "transcript_unanswered",
            transcript_requests::Said::Stale(_) => "transcript_stale",
            transcript_requests::Said::InHand(_) => "transcript_in_hand",
            transcript_requests::Said::Dropped(_) => "transcript_dropped",
            transcript_requests::Said::Ready(_) => "transcript_ready",
        }
        .into(),
        Rec::Forgo(_) => "transcribe_forgo_asked".into(),
        Rec::Transcribe { .. } => "transcribe_asked".into(),
        Rec::Subscribe(_) => "subscribe_asked".into(),
        Rec::Publish { .. } => "publish_asked".into(),
        Rec::Unread { .. } => "turn_utterance_unread".into(),
        Rec::Unplaced(_) => "turn_unplaced".into(),
        Rec::Outside { .. } => "turn_input".into(),
    }
}

/// A run whose messages are written into a record of each detail, and the
/// two records' lines.
struct Recorded {
    run: Run,
    everything: Shared,
    decisions: Shared,
}

fn recorded() -> Recorded {
    let mut run = Run::new(turn_script::Mode::Wake);
    let everything = Shared::default();
    let decisions = Shared::default();
    let records = Rc::new(RefCell::new([
        Record::start(
            Lines::new("test", everything.clone()),
            &header(Detail::Everything),
        )
        .unwrap(),
        Record::start(
            Lines::new("test", decisions.clone()),
            &header(Detail::Decisions),
        )
        .unwrap(),
    ]));
    let tee = records.clone();
    run.tee = Some(Box::new(move |said| {
        for record in tee.borrow_mut().iter_mut() {
            record.said(said);
        }
    }));

    // The bus attaches before the first block: a link's line, a subscribe
    // asked, and an input with no index.
    run.now = s(1);
    run.taken(Taken::BusEvent(Event::Attached(Facts {
        session: "s-1".to_owned(),
        protocol: 6,
        max_body_bytes: 65_536,
        alert_granted: false,
    })));

    // An announcement, its hold open first: taken, said at the next
    // reading, and played whole.
    run.taken(Taken::Subscribed {
        channel: turn_script::ANNOUNCEMENTS.to_owned(),
        answer: Ok(Subscribed::Open {
            replay_count: 0,
            gap: None,
        }),
    });
    run.announce("Dinner is ready.");
    run.taken(Taken::Time);
    let announced = Owner::Announcement(run.announcement());
    run.voice_of(announced.clone(), turn_script::started(1));
    run.voice_of(announced, turn_ledger::Voice::Played);

    // A loss with no window open.
    run.gap(Some(1_600));

    // A turn heard, its transcript in hand before the utterance settled and
    // decided on at the reading after, sent, answered with a listen, played
    // unheard, its listen asked between a new epoch and its first block:
    // unplaced.
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    run.now = s(2);
    let utterance = run.lent().address;
    run.taken(Taken::Transcript {
        utterance,
        heard: Ok(spoken("what time is it")),
    });
    run.decided();
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: brain_link::Purpose::Utterance {
            route: turn_script::ROUTE.to_owned(),
            turn: turn.clone(),
        },
        outcome: Ok(()),
    });
    run.taken(Taken::BusEvent(turn_script::reply(format!(
        "<reply to=\"{turn}\"/>Anything else?<listen/>"
    ))));
    run.voice(turn_script::started(1));
    run.voice(turn_ledger::Voice::Played);
    run.epoch(NEXT_EPOCH);
    run.now += AUDIBLE_WAIT;
    let said = run.taken(Taken::Time);
    assert!(
        matches!(said.last(), Some(Rec::Unplaced(Owner::Turn(t))) if *t == turn),
        "{said:?}"
    );

    assert!(records.borrow().iter().all(|r| r.failure().is_none()));
    Recorded {
        run,
        everything,
        decisions,
    }
}

fn event_of(line: &Value) -> &str {
    line["event"]
        .as_str()
        .expect("an event line names its event")
}

#[test]
fn every_message_is_its_line_and_decisions_leaves_out_exactly_four() {
    let Recorded {
        run,
        everything,
        decisions,
    } = recorded();
    let everything = everything.lines();
    let decisions = decisions.lines();

    // Each record opens with its header, read back as written.
    for (lines, detail) in [
        (&everything, Detail::Everything),
        (&decisions, Detail::Decisions),
    ] {
        match turn_lines::read(&lines[0].to_string()) {
            Ok(Read::Started(started)) => assert_eq!(started, header(detail)),
            other => panic!("{other:?}"),
        }
    }

    // Under `everything`, one line per message, the line the table names.
    let said: Vec<String> = run.said.iter().map(event).collect();
    let written: Vec<&str> = everything[1..].iter().map(event_of).collect();
    assert_eq!(written, said);

    // The scripted run reaches every kind but a clipping, a crossing, a
    // refusal and a drop, which `the_messages_no_run_says_are_their_lines`
    // holds.
    let reached: BTreeSet<&str> = written.iter().copied().collect();
    for want in [
        "front_end_observation",
        "front_end_reference",
        "front_end_discontinuity",
        "wake_score",
        "wake_claim",
        "wake_reset",
        "wake_request",
        "wake_grant",
        "speech_probability",
        "listen_opened",
        "utterance",
        "utterance_settled",
        "listen_closed",
        "transcript_gate",
        "turn_nudge",
        "transcript_ask",
        "transcript_in_hand",
        "transcript_ready",
        "turn_dispatch",
        "turn_started",
        "turn_segment",
        "turn_say",
        "turn_answered",
        "turn_ended",
        "turn_listen",
        "announcement_taken",
        "announcement_began",
        "announcement_say",
        "announcement_ended",
        "turn_gain",
        "brenn_attached",
        "brenn_announcement",
        "transcribe_asked",
        "subscribe_asked",
        "publish_asked",
        "turn_unplaced",
        "turn_input",
    ] {
        assert!(reached.contains(want), "{want} not written: {reached:?}");
    }
    // The wake-opened utterance is asked with the wake word's phrase, named
    // by its word.
    let asked = everything[1..]
        .iter()
        .find(|l| event_of(l) == "transcribe_asked")
        .unwrap();
    assert_eq!(asked["hint_word"], turn_script::JARVIS.name, "{asked}");

    // Under `decisions`, the same lines less the four, and a discontinuity
    // of every cause said, the new epoch's ending included.
    let kept: Vec<Value> = everything[1..]
        .iter()
        .filter(|l| !LEFT_OUT.contains(&event_of(l)))
        .map(without_ts)
        .collect();
    let got: Vec<Value> = decisions[1..].iter().map(without_ts).collect();
    assert_eq!(got, kept);
    let causes: BTreeSet<&str> = decisions
        .iter()
        .filter(|l| event_of(l) == front_end_lines::DISCONTINUITY_EVENT)
        .map(|l| l["cause"].as_str().unwrap())
        .collect();
    assert_eq!(causes, BTreeSet::from(["epoch_ended", "overrun"]));
    assert!(decisions.iter().all(|l| !LEFT_OUT.contains(&event_of(l))));
}

#[test]
fn each_input_reads_back_as_it_was_taken() {
    let Recorded {
        run, everything, ..
    } = recorded();
    let lines = everything.lines();
    let inputs: Vec<&Value> = lines
        .iter()
        .filter(|l| event_of(l) == turn_lines::INPUT_EVENT)
        .collect();
    let taken: Vec<&Rec> = run
        .said
        .iter()
        .filter(|r| matches!(r, Rec::Outside { .. }))
        .collect();
    assert_eq!(inputs.len(), taken.len());
    assert!(taken.len() >= 6, "{taken:?}");
    for (line, rec) in inputs.into_iter().zip(taken) {
        let Rec::Outside { stamp, input } = rec else {
            unreachable!()
        };
        let Ok(Read::Input(placed, read)) = turn_lines::read(&line.to_string()) else {
            panic!("{line}")
        };
        assert_eq!((placed.at, placed.now), (stamp.at, stamp.now));
        assert_eq!(format!("{read:?}"), format!("{input:?}"));
    }
    // The first input was taken before the first block, a later one at an
    // index of the first epoch.
    assert_eq!(run.said.iter().find_map(outside_at), Some(None));
    let at_index = run
        .said
        .iter()
        .filter_map(outside_at)
        .find(Option::is_some)
        .flatten()
        .unwrap();
    assert_eq!((at_index.stream, at_index.epoch), (CAPTURED, EPOCH));
}

/// The messages the scripted run never says: a crossing, a clipping, a
/// drop, a refusal, a speech clipping, Barge's cut and sparing by a grant
/// and by speech, a reply's mark set and refused, and a cut asked, all at
/// one address of the captured stream in [`EPOCH`]; an
/// announcement dropped, cut, interrupted, listening on a beam, its listen
/// forgone, and its listen unplaced; a granted command and its failed
/// publish; an utterance that cannot be lent; and a transcript held for an
/// utterance since withdrawn, dropped.
fn unreached() -> Vec<Said<'static>> {
    let span = Span::new(14_400, 46_240).unwrap();
    let address = Address {
        stream: CAPTURED,
        epoch: EPOCH,
        span,
    };
    let claim = WakeClaim {
        word: "hey_jarvis",
        channel: 2,
        score: 0.875,
        level: 0.0625,
        direction: Direction::FixedBeam { angle: 1.5 },
        wake_end: 40_000,
    };
    let grant = Sourced {
        source: SourceId(5),
        request: Addressed {
            address,
            body: WakeRequest {
                claim,
                meaning: Meaning::Address { route: "assistant" },
                claims: 2,
            },
        },
    };
    let owner = || Owner::Turn(TurnRef::new("t-1").unwrap());
    let ear = utterance_capture::Ear {
        stream: BEAMS,
        channel: 2,
        direction: Direction::FixedBeam { angle: 1.5 },
        route: utterance_capture::Route::new("assistant").unwrap(),
    };
    let announcement = Id::new(NonZeroU64::new(2).unwrap());
    vec![
        Said::Wake(wake_scoring_pipeline::Said::Crossing(Addressed {
            address,
            body: wake_scoring_pipeline::Crossing {
                word: "hey_jarvis",
                channel: 0,
                score: 0.75,
                wake_end: 46_080,
            },
        })),
        Said::Wake(wake_scoring_pipeline::Said::Clipped(Addressed {
            address,
            body: wake_scoring_pipeline::Clipped {
                channel: 1,
                samples: 7,
            },
        })),
        Said::Policy {
            epoch: EPOCH,
            said: wake_policy::Said::Dropped(Message {
                stream: CAPTURED,
                span,
                body: Dropped {
                    claim,
                    reason: Reason::Late,
                },
            }),
        },
        Said::Ruling(Ruling::Refused {
            request: Sourced {
                source: SourceId(1),
                request: Addressed {
                    address,
                    body: WakeRequest {
                        claim,
                        meaning: Meaning::Command,
                        claims: 1,
                    },
                },
            },
            reason: Refusal::UnknownSource,
        }),
        Said::SpeechClipped(Addressed {
            address,
            body: wake_scoring_pipeline::Clipped {
                channel: 3,
                samples: 9,
            },
        }),
        Said::Barge(Addressed {
            address,
            body: barge::Said::Cut {
                owner: owner(),
                by: barge::By::Wake(grant),
            },
        }),
        Said::Barge(Addressed {
            address,
            body: barge::Said::Spared {
                owner: owner(),
                by: barge::By::Wake(grant),
                why: barge::Spared::SaysWord,
            },
        }),
        Said::Barge(Addressed {
            address,
            body: barge::Said::Cut {
                owner: owner(),
                by: barge::By::Speech(ear),
            },
        }),
        Said::Barge(Addressed {
            address,
            body: barge::Said::Spared {
                owner: owner(),
                by: barge::By::Speech(ear),
                why: barge::Spared::Nobody,
            },
        }),
        Said::BargeMark(barge::Marked::Set {
            owner: owner(),
            speech: brain_codec::BargeSpeech::Cut,
        }),
        Said::BargeMark(barge::Marked::Refused {
            owner: owner(),
            asked: brain_codec::BargeSpeech::Cut,
            why: barge::Refusal::Deaf,
        }),
        Said::Cut { owner: owner() },
        Said::Announcements(announcements::Said::Dropped {
            route: "assistant".to_owned(),
            reply: brain_codec::read_reply("Dinner is ready."),
            origin: unreached_origin(),
            life: unreached_life(),
            reason: announcements::DropReason::Backlogged,
        }),
        Said::Announcements(announcements::Said::Expired {
            announcement,
            route: "assistant".to_owned(),
            reply: brain_codec::read_reply("Dinner is ready."),
            origin: unreached_origin(),
            life: unreached_life(),
        }),
        Said::Announcements(announcements::Said::Cut { announcement }),
        Said::Announcements(announcements::Said::Interrupted {
            announcement,
            by: announcements::By::Turn,
        }),
        Said::Announcements(announcements::Said::Listen {
            announcement,
            route: "assistant".to_owned(),
            place: announcements::Place {
                stream: BEAMS,
                channel: 2,
                direction: Direction::FixedBeam { angle: 1.5 },
            },
            after: Some(address),
        }),
        Said::Announcements(announcements::Said::Forgone {
            announcement,
            why: announcements::Forgone::Engaged,
        }),
        Said::Unplaced {
            owner: Owner::Announcement(announcement),
        },
        Said::Turn(turn_ledger::Said::Command {
            body: brain_codec::Command {
                pod: "pod".to_owned(),
                room: "kitchen".to_owned(),
                word: "alexa".to_owned(),
            },
        }),
        Said::Link(brain_link::Said::CommandFailed {
            word: "alexa".to_owned(),
            channel: "brenn:pod.commands".to_owned(),
            failure: bus::CallFailure::NotAttached,
        }),
        Said::Unread {
            utterance: Addressed {
                address: Address {
                    stream: BEAMS,
                    epoch: EPOCH,
                    span,
                },
                body: utterance_capture::Utterance {
                    channel: 2,
                    direction: Direction::FixedBeam { angle: 1.5 },
                    route: utterance_capture::Route::new("assistant").unwrap(),
                    opening: utterance_capture::Opening::Listen,
                    end: utterance_capture::End::Speech,
                    over_playback: None,
                },
            },
            why: Unreadable::NotHeld,
        },
        Said::Requests(transcript_requests::Said::Dropped(address)),
    ]
}

/// The message an unreached announcement came in.
fn unreached_origin() -> brain_codec::Origin {
    brain_codec::Origin {
        channel: "brenn:pod.announcements".to_owned(),
        message_id: "m-1".to_owned(),
        published_unix_ms: 1_800_000_000_000,
        released_unix_ms: None,
        body: "Dinner is ready.".to_owned(),
    }
}

/// An unreached announcement's life.
fn unreached_life() -> announcements::Life {
    announcements::Life {
        lifetime: Duration::from_secs(30),
        expires_at: Duration::from_secs(31),
    }
}

/// The lines of [`unreached`]'s messages as their own line functions write
/// them.
fn unreached_lines() -> Vec<Value> {
    let out = Shared::default();
    let mut lines = Lines::new("test", out.clone());
    for said in unreached() {
        match said {
            Said::Wake(s) => wake_scoring_front_end::said_line(&mut lines, s),
            Said::Policy {
                epoch,
                said: wake_policy::Said::Dropped(d),
            } => wake_lines::dropped(&mut lines, &d.addressed(epoch)),
            Said::Ruling(r) => wake_lines::ruling(&mut lines, &r),
            Said::SpeechClipped(Addressed {
                address,
                body: wake_scoring_pipeline::Clipped { channel, samples },
            }) => wake_lines::speech_clipped(
                &mut lines,
                &Addressed {
                    address,
                    body: wake_lines::Clipped { channel, samples },
                },
            ),
            Said::Barge(b) => turn_lines::barge(&mut lines, &b),
            Said::BargeMark(m) => turn_lines::barge_mark(&mut lines, &m),
            Said::Cut { owner } => turn_lines::cut_asked(&mut lines, &owner),
            Said::Announcements(a) => turn_lines::announcements(&mut lines, &a),
            Said::Unplaced { owner } => turn_lines::unplaced(&mut lines, &owner),
            Said::Turn(t) => turn_lines::ledger(&mut lines, &t),
            Said::Link(l) => brain_lines::emit(&mut lines, &l),
            Said::Unread { utterance, why } => {
                assert_eq!(why, Unreadable::NotHeld);
                turn_lines::utterance_unread(&mut lines, &utterance, turn_lines::Unread::NotHeld)
            }
            Said::Requests(r) => turn_lines::requests(&mut lines, &r),
            other => panic!("not one of the unreached: {other:?}"),
        }
    }
    out.lines()
}

#[test]
fn the_messages_no_run_says_are_their_lines() {
    let want = unreached_lines();
    let events: Vec<&str> = want.iter().map(event_of).collect();
    assert_eq!(
        events,
        [
            "wake_crossing",
            "wake_clipped",
            "wake_dropped",
            "wake_refusal",
            "speech_clipped",
            "barge_cut",
            "barge_spared",
            "barge_cut",
            "barge_spared",
            "barge_mark_set",
            "barge_mark_refused",
            "cut_asked",
            "announcement_dropped",
            "announcement_expired",
            "announcement_cut",
            "announcement_interrupted",
            "announcement_listen",
            "announcement_forgone",
            "turn_unplaced",
            "turn_command",
            "brenn_command_publish_failed",
            "turn_utterance_unread",
            "transcript_dropped",
        ]
    );
    for detail in [Detail::Everything, Detail::Decisions] {
        let out = Shared::default();
        let mut record = Record::start(Lines::new("test", out.clone()), &header(detail)).unwrap();
        for said in unreached() {
            record.said(&said);
        }
        assert_eq!(record.failure(), None);
        let got: Vec<Value> = out.lines()[1..].iter().map(without_ts).collect();
        let want: Vec<Value> = want.iter().map(without_ts).collect();
        assert_eq!(got, want, "{detail:?}");
    }
}

/// `run` with a record of `decisions` tee'd from it: the record's lines.
fn teed(run: &mut Run) -> Shared {
    let out = Shared::default();
    let mut record =
        Record::start(Lines::new("test", out.clone()), &header(Detail::Decisions)).unwrap();
    run.tee = Some(Box::new(move |said| record.said(said)));
    out
}

/// The `barge_cut` lines of `out`.
fn barge_cuts(out: &Shared) -> Vec<Value> {
    out.lines()
        .into_iter()
        .filter(|l| event_of(l) == "barge_cut")
        .collect()
}

#[test]
fn the_barge_line_names_the_rule_that_cut() {
    // A wake over a sounding reply: `by` the wake, with its word.
    let mut run = Run::new(turn_script::Mode::Wake);
    let out = teed(&mut run);
    run.dispatch();
    run.answer("It is noon, and the weather is fine all afternoon.");
    let turn = run.turn();
    run.sound(turn_script::BEFORE + oww_test_data::phrase_s16().len() + 4_000);
    run.phrase_and_command();
    run.until(|r| matches!(r, Rec::Cut(Owner::Turn(t)) if *t == turn));
    let [cut] = &barge_cuts(&out)[..] else {
        panic!("{:?}", out.lines());
    };
    assert_eq!(cut["by"], "wake", "{cut}");
    assert_eq!(cut["word"], "hey_jarvis", "{cut}");
    assert_eq!(cut["turn"], turn.as_str(), "{cut}");

    // Speech over a reply under `cut`: `by` speech, with the ear's channel
    // and route and no word.
    let mut config = turn_script::config(turn_script::Mode::Wake);
    config.speech = barge::Speech {
        unmarked: brain_codec::BargeSpeech::Cut,
        sustain: barge::Sustain {
            threshold: config.capture.onset,
            frames: config.capture.onset_frames,
        },
    };
    let mut run = Run::with(config);
    let out = teed(&mut run);
    run.dispatch();
    run.answer("It is noon, and the weather is fine all afternoon.");
    let turn = run.turn();
    let command = oww_test_data::command_s16();
    run.say(4_000, command);
    run.sound(4_000 + command.len() + 8_000);
    run.until(|r| matches!(r, Rec::Cut(Owner::Turn(t)) if *t == turn));
    let [cut] = &barge_cuts(&out)[..] else {
        panic!("{:?}", out.lines());
    };
    assert_eq!(cut["by"], "speech", "{cut}");
    assert_eq!(cut["route"], turn_script::ROUTE, "{cut}");
    assert!(cut["channel"].is_u64(), "{cut}");
    assert!(cut.get("word").is_none(), "{cut}");
    assert_eq!(cut["turn"], turn.as_str(), "{cut}");
}

/// A writer into `out` that refuses every write while `broken` is set.
struct Breaks {
    out: Shared,
    broken: Rc<Cell<bool>>,
}

impl Write for Breaks {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.broken.get() {
            return Err(io::Error::other("broken"));
        }
        self.out.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_record_whose_writer_fails_says_so_and_writes_nothing_more() {
    let out = Shared::default();
    let broken = Rc::new(Cell::new(false));
    let mut record = Record::start(
        Lines::new(
            "test",
            Breaks {
                out: out.clone(),
                broken: broken.clone(),
            },
        ),
        &header(Detail::Decisions),
    )
    .unwrap();
    let unplaced = || Said::Unplaced {
        owner: Owner::Turn(TurnRef::new("t-1").unwrap()),
    };
    record.said(&unplaced());
    assert_eq!(record.failure(), None);
    broken.set(true);
    record.said(&unplaced());
    let failure = record.failure().map(str::to_owned);
    assert!(failure.is_some());
    broken.set(false);
    record.said(&unplaced());
    assert_eq!(record.failure().map(str::to_owned), failure);
    let events: Vec<String> = out.lines().iter().map(|l| event_of(l).to_owned()).collect();
    assert_eq!(events, ["turn_record_started", "turn_unplaced"]);
}

#[test]
fn a_header_its_reader_would_refuse_starts_no_record() {
    let out = Shared::default();
    let mut bad = header(Detail::Everything);
    bad.host_boot_id = bad.host_boot_id.to_uppercase();
    let refused = Record::start(Lines::new("test", out.clone()), &bad);
    assert!(
        matches!(&refused, Err(turn_lines::InvalidStarted(why)) if why.starts_with("host_boot_id")),
        "{:?}",
        refused.err()
    );
    assert!(out.lines().is_empty());
}

/// An outside input's index, `None` for any other record.
fn outside_at(rec: &Rec) -> Option<Option<Address>> {
    match rec {
        Rec::Outside { stamp, .. } => Some(stamp.at),
        _ => None,
    }
}
