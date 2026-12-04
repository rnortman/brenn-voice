use std::mem;
use std::time::Duration;

use brain_codec::{Answers, Mark, TurnRef, read_reply};
use brenn_acoustics::activity::Block;
use brenn_stage::{Address, Addressed, EpochId, Span, StreamKey};
use transcript_gate::{Decision, Provenance, Reason, Verdict};
use utterance_capture::{End, Opening, Route, Settled, Utterance, Withdrawn};
use wake_arbiter::{SourceId, Sourced};
use wake_claim::{Direction, WakeClaim};
use wake_policy::{Meaning, WakeRequest};

use super::*;

const ROUTE: &str = "assistant";
/// The stream utterances are heard on.
const HEARD: StreamKey = StreamKey(3);
const HEARD_EPOCH: EpochId = EpochId(0x5eed);
/// The playback reference's stream.
const REFERENCE: StreamKey = StreamKey(1);
const REFERENCE_EPOCH: EpochId = EpochId(0xfeed);
const DIRECTION: Direction = Direction::FixedBeam { angle: 0.5 };

fn config() -> Config {
    Config {
        pod: "kitchen-pod".into(),
        room: "kitchen".into(),
        tag: "r7".into(),
        response_wait: secs(30),
        continuation_wait: secs(20),
        quiet_frames: 4_000,
        audible_wait: secs(2),
    }
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn token(t: &str) -> TurnRef {
    TurnRef::new(t).unwrap()
}

fn address(stream: StreamKey, epoch: EpochId, start: u64, end: u64) -> Address {
    Address {
        stream,
        epoch,
        span: Span::new(start, end).unwrap(),
    }
}

/// An utterance heard over `[start, start + 16 000)`.
fn heard(start: u64) -> Addressed<Utterance> {
    Addressed {
        address: address(HEARD, HEARD_EPOCH, start, start + 16_000),
        body: Utterance {
            channel: 2,
            direction: DIRECTION,
            route: Route::new(ROUTE).unwrap(),
            opening: Opening::Listen,
            end: End::Speech,
        },
    }
}

fn dispatch() -> Decision {
    Decision {
        provenance: Provenance::Wake,
        verdict: Verdict::Dispatch,
    }
}

/// A reference block over `[start, start + len)` of the first epoch.
fn block(start: u64, len: u64, active: bool) -> Addressed<Block> {
    block_in(REFERENCE_EPOCH, start, len, active)
}

fn block_in(epoch: EpochId, start: u64, len: u64, active: bool) -> Addressed<Block> {
    Addressed {
        address: address(REFERENCE, epoch, start, start + len),
        body: Block {
            mean_square: if active { 0.01 } else { 0.0 },
            active,
        },
    }
}

fn say(turn: &str, what: What) -> Said {
    Said::Say {
        turn: token(turn),
        what,
        interruptible: true,
        db: None,
    }
}

fn text(turn: &str, speech: &str) -> Said {
    say(turn, What::Text(speech.into()))
}

fn answered(turn: &str, answer: Answer) -> Said {
    Said::Answered {
        turn: token(turn),
        answer,
    }
}

fn ended(turn: &str, asked: u32, played: u32) -> Said {
    Said::Ended {
        turn: token(turn),
        superseded_by: None,
        asked,
        played,
    }
}

fn segment(turn: &str, index: u32, assumed: bool, body: &str) -> Said {
    Said::Segment {
        turn: token(turn),
        index,
        assumed,
        reply: read_reply(body),
    }
}

fn listen(turn: &str, after: Option<Address>) -> Said {
    Said::Listen {
        turn: token(turn),
        stream: HEARD,
        channel: 2,
        direction: DIRECTION,
        route: ROUTE.into(),
        after,
    }
}

/// A ledger and what it has said since last asked.
#[derive(Clone)]
struct Bench {
    ledger: Ledger,
    out: Vec<Said>,
}

impl Bench {
    fn new() -> Bench {
        Bench {
            ledger: Ledger::new(config()).unwrap(),
            out: Vec::new(),
        }
    }

    fn said(&mut self) -> Vec<Said> {
        mem::take(&mut self.out)
    }

    /// Dispatches an utterance heard at `start` with `words`, at `now`.
    fn dispatch(&mut self, start: u64, words: &str, now: Duration) {
        self.ledger
            .decided(
                &heard(start),
                dispatch(),
                Some(words),
                None,
                now,
                &mut |s| self.out.push(s),
            )
            .unwrap();
    }

    fn reply_on(&mut self, route: &str, body: &str, now: Duration) {
        self.ledger
            .reply(route, read_reply(body), now, &mut |s| self.out.push(s));
    }

    fn reply(&mut self, body: &str, now: Duration) {
        self.reply_on(ROUTE, body, now);
    }

    fn voice(&mut self, turn: &str, voice: Voice, now: Duration) -> Result<(), Misuse> {
        self.ledger
            .voice(&token(turn), voice, now, &mut |s| self.out.push(s))
    }

    fn reference(&mut self, block: Addressed<Block>) {
        self.ledger.reference(&block, &mut |s| self.out.push(s));
    }

    fn time(&mut self, now: Duration) {
        self.ledger.time(now, &mut |s| self.out.push(s));
    }

    fn send_failed(&mut self, turn: &str, now: Duration) {
        self.ledger
            .send_failed(&token(turn), now, &mut |s| self.out.push(s));
    }

    /// One play of `turn`, started and played whole.
    fn played(&mut self, turn: &str, now: Duration) {
        self.voice(turn, Voice::Started, now).unwrap();
        self.voice(turn, Voice::Played, now).unwrap();
    }
}

#[test]
fn a_configuration_outside_its_shape_is_refused() {
    let with = |change: fn(&mut Config)| {
        let mut config = config();
        change(&mut config);
        Ledger::new(config).err()
    };
    let tag = |t: &str| InvalidConfig::Tag { tag: t.into() };
    assert_eq!(with(|c| c.tag = String::new()), Some(tag("")));
    assert_eq!(with(|c| c.tag = "abcdefghi".into()), Some(tag("abcdefghi")));
    assert_eq!(with(|c| c.tag = "r 7".into()), Some(tag("r 7")));
    assert_eq!(with(|c| c.tag = "a.b_c-12".into()), None);
    let wait = |field| Some(InvalidConfig::Wait { field });
    assert_eq!(
        with(|c| c.response_wait = Duration::ZERO),
        wait("response_wait")
    );
    assert_eq!(
        with(|c| c.continuation_wait = Duration::ZERO),
        wait("continuation_wait")
    );
    assert_eq!(
        with(|c| c.audible_wait = Duration::ZERO),
        wait("audible_wait")
    );
    assert_eq!(
        with(|c| c.quiet_frames = 0),
        Some(InvalidConfig::QuietFrames)
    );
    assert_eq!(
        InvalidConfig::QuietFrames.to_string(),
        "quiet_frames is zero"
    );
}

#[test]
fn tokens_are_the_tag_and_a_count_from_one() {
    let mut bench = Bench::new();
    assert_eq!(bench.ledger.open(), None);
    for (n, start) in [(1, 0), (2, 40_000), (3, 80_000)] {
        bench.dispatch(start, "hello", secs(n));
        assert_eq!(bench.ledger.open(), Some(&token(&format!("r7-{n}"))));
    }
}

#[test]
fn a_wake_nudges_the_peer_and_a_command_says_nothing() {
    let grant = |meaning| Sourced {
        source: SourceId(1),
        request: Addressed {
            address: address(HEARD, HEARD_EPOCH, 100, 200),
            body: WakeRequest {
                claim: WakeClaim {
                    word: "hey_brenn",
                    channel: 2,
                    score: 0.9,
                    level: 1e-4,
                    direction: DIRECTION,
                    wake_end: 180,
                },
                meaning,
                claims: 1,
            },
        },
    };
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(1));
    bench.said();
    let mut out = Vec::new();
    bench
        .ledger
        .granted(&grant(Meaning::Address { route: ROUTE }), &mut |s| {
            out.push(s)
        });
    bench
        .ledger
        .granted(&grant(Meaning::Command), &mut |s| out.push(s));
    assert_eq!(
        out,
        vec![Said::Nudge {
            route: ROUTE.into()
        }]
    );
    assert_eq!(bench.ledger.open(), Some(&token("r7-1")));
}

#[test]
fn a_settled_utterance_is_transcribed_and_a_later_one_takes_an_unsettled_one_s_place() {
    let mut ledger = Ledger::new(config()).unwrap();
    let mut out = Vec::new();
    let settled = |u: &Addressed<Utterance>| Addressed {
        address: u.address,
        body: Settled,
    };
    let withdrawn = |u: &Addressed<Utterance>| Addressed {
        address: u.address,
        body: Withdrawn,
    };
    ledger.utterance(&heard(0));
    ledger.utterance(&heard(500));
    // The first was replaced: settling it names nothing held.
    assert_eq!(
        ledger.settled(&settled(&heard(0)), &mut |s| out.push(s)),
        Err(Misuse::NotHeld)
    );
    assert_eq!(
        ledger.withdrawn(&withdrawn(&heard(0))),
        Err(Misuse::NotHeld)
    );
    assert!(out.is_empty());
    ledger
        .settled(&settled(&heard(500)), &mut |s| out.push(s))
        .unwrap();
    assert_eq!(out, vec![Said::Transcribe(heard(500))]);
    // Settled once: it is no longer held.
    assert_eq!(
        ledger.settled(&settled(&heard(500)), &mut |s| out.push(s)),
        Err(Misuse::NotHeld)
    );
    // A withdrawn utterance is dropped, and its settle then names nothing.
    ledger.utterance(&heard(900));
    ledger.withdrawn(&withdrawn(&heard(900))).unwrap();
    assert_eq!(
        ledger.settled(&settled(&heard(900)), &mut |s| out.push(s)),
        Err(Misuse::NotHeld)
    );
    // Another epoch is another address.
    ledger.utterance(&heard(1_000));
    let mut other = settled(&heard(1_000));
    other.address.epoch = EpochId(1);
    assert_eq!(
        ledger.settled(&other, &mut |s| out.push(s)),
        Err(Misuse::NotHeld)
    );
    assert_eq!(out.len(), 1);
}

#[test]
fn a_turn_publishes_its_utterance_and_speaks_the_reply() {
    let mut bench = Bench::new();
    bench.dispatch(0, " what time is it ", secs(5));
    let body =
        brain_codec::Utterance::new(token("r7-1"), "kitchen-pod", "kitchen", " what time is it ")
            .unwrap();
    assert_eq!(
        bench.said(),
        vec![
            Said::Started {
                turn: token("r7-1"),
                route: ROUTE.into(),
                utterance: heard(0),
                provenance: Provenance::Wake,
            },
            Said::Dispatch {
                route: ROUTE.into(),
                body: body.clone(),
            },
        ]
    );
    assert_eq!(
        body.render(),
        r#"{"type":"utterance","utterance":"r7-1","pod":"kitchen-pod","room":"kitchen","text":" what time is it "}"#
    );
    bench.reply(r#"<reply to="r7-1"/>It is noon."#, secs(6));
    assert_eq!(
        bench.said(),
        vec![
            segment("r7-1", 1, false, r#"<reply to="r7-1"/>It is noon."#),
            text("r7-1", "It is noon."),
            answered("r7-1", Answer::Final { listen: false }),
        ]
    );
}

#[test]
fn a_decline_does_nothing_and_a_dispatch_with_no_text_is_refused() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(1));
    bench.said();
    let decline = Decision {
        provenance: Provenance::Listen,
        verdict: Verdict::Decline(Reason::Empty),
    };
    let mut out = Vec::new();
    let ledger = &mut bench.ledger;
    ledger
        .decided(&heard(40_000), decline, None, None, secs(2), &mut |s| {
            out.push(s)
        })
        .unwrap();
    for words in [None, Some(""), Some(" \n\t")] {
        assert_eq!(
            ledger.decided(&heard(40_000), dispatch(), words, None, secs(2), &mut |s| {
                out.push(s)
            }),
            Err(Misuse::NoText)
        );
    }
    assert!(out.is_empty());
    // Nothing was minted and the open turn still awaits its reply.
    assert_eq!(ledger.open(), Some(&token("r7-1")));
    bench.reply("Hi.", secs(3));
    assert_eq!(bench.said()[0], segment("r7-1", 1, true, "Hi."));
    bench.dispatch(80_000, "again", secs(4));
    assert_eq!(bench.ledger.open(), Some(&token("r7-2")));
}

#[test]
fn a_chain_speaks_each_segment_and_ends_on_the_terminal_one() {
    let mut bench = Bench::new();
    bench.dispatch(0, "tell me a story", secs(0));
    bench.said();
    bench.reply(
        r#"<reply to="r7-1"/><continued/>Once upon a time."#,
        secs(1),
    );
    bench.reply(r#"<reply to="r7-1"/><continued/>There was a fox."#, secs(2));
    bench.reply(r#"<reply to="r7-1"/>The end."#, secs(3));
    assert_eq!(
        bench.said(),
        vec![
            segment(
                "r7-1",
                1,
                false,
                r#"<reply to="r7-1"/><continued/>Once upon a time."#
            ),
            text("r7-1", "Once upon a time."),
            segment(
                "r7-1",
                2,
                false,
                r#"<reply to="r7-1"/><continued/>There was a fox."#
            ),
            text("r7-1", "There was a fox."),
            segment("r7-1", 3, false, r#"<reply to="r7-1"/>The end."#),
            text("r7-1", "The end."),
            answered("r7-1", Answer::Final { listen: false }),
        ]
    );
}

#[test]
fn no_response_times_out_and_asks_for_the_notice() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(10));
    bench.said();
    bench.time(secs(39));
    assert_eq!(bench.said(), vec![]);
    bench.time(secs(41));
    assert_eq!(
        bench.said(),
        vec![
            answered("r7-1", Answer::Unanswered { waited: secs(31) }),
            say("r7-1", What::Notice(Notice::Unanswered)),
        ]
    );
    // A reply racing in behind the failure finds no turn to join.
    bench.reply(r#"<reply to="r7-1"/>Late."#, secs(42));
    assert_eq!(
        bench.said(),
        vec![Said::Dropped {
            route: ROUTE.into(),
            reply: read_reply(r#"<reply to="r7-1"/>Late."#),
            reason: DropReason::NoTurn,
        }]
    );
}

#[test]
fn a_reply_or_a_publish_failure_read_past_the_deadline_finds_the_turn_unanswered() {
    let late = r#"<reply to="r7-1"/>Late."#;
    let unanswered = vec![
        answered("r7-1", Answer::Unanswered { waited: secs(31) }),
        say("r7-1", What::Notice(Notice::Unanswered)),
    ];

    // No call of `time` between the dispatch and the late reply.
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.said();
    bench.reply(late, secs(31));
    let mut expected = unanswered.clone();
    expected.push(Said::Dropped {
        route: ROUTE.into(),
        reply: read_reply(late),
        reason: DropReason::NoTurn,
    });
    assert_eq!(bench.said(), expected);

    // A promised continuation read past its wait.
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<continued/>First part.", secs(5));
    bench.said();
    bench.reply(late, secs(25));
    assert_eq!(
        bench.said()[..2],
        [
            answered("r7-1", Answer::Unfinished { waited: secs(20) }),
            say("r7-1", What::Notice(Notice::Unfinished)),
        ]
    );

    // A publish failure reported past the deadline: unanswered, not unsent.
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.said();
    bench.send_failed("r7-1", secs(31));
    assert_eq!(bench.said(), unanswered);
}

#[test]
fn a_reading_decides_the_same_whether_or_not_time_was_called_with_it_first() {
    enum Step {
        Dispatch(u64, &'static str),
        Reply(&'static str),
        Voice(Voice),
        SendFailed,
    }
    // Readings chosen to fall past a reply's wait and past the audible wait.
    let script = [
        (secs(0), Step::Dispatch(0, "hello")),
        (secs(31), Step::Reply("Late.")),
        (secs(32), Step::Voice(Voice::Started)),
        (secs(33), Step::Voice(Voice::Played)),
        (secs(40), Step::Dispatch(40_000, "again")),
        (secs(41), Step::Reply("<continued/><listen/>One.")),
        (secs(62), Step::SendFailed),
        (secs(63), Step::Voice(Voice::Started)),
        (secs(64), Step::Voice(Voice::Played)),
        (secs(65), Step::Voice(Voice::Played)),
        (secs(70), Step::Dispatch(80_000, "and again")),
    ];
    let mut bare = Bench::new();
    let mut ticked = Bench::new();
    for (now, step) in &script {
        ticked.time(*now);
        for bench in [&mut bare, &mut ticked] {
            match step {
                Step::Dispatch(start, words) => bench.dispatch(*start, words, *now),
                Step::Reply(body) => bench.reply(body, *now),
                Step::Voice(voice) => {
                    let open = bench.ledger.open().cloned().expect("a turn is open");
                    bench
                        .ledger
                        .voice(&open, *voice, *now, &mut |s| bench.out.push(s))
                        .unwrap();
                }
                Step::SendFailed => bench.send_failed("r7-2", *now),
            }
        }
    }
    let said = bare.said();
    assert_eq!(said, ticked.said());
    // The first turn was found unanswered and ended on its own; the second
    // was found unfinished and ended at the audible wait before the third
    // began, so neither was superseded.
    assert!(said.contains(&answered("r7-1", Answer::Unanswered { waited: secs(31) })));
    assert!(said.contains(&ended("r7-1", 1, 1)));
    assert!(said.contains(&answered("r7-2", Answer::Unfinished { waited: secs(21) })));
    assert!(said.contains(&ended("r7-2", 2, 2)));
    assert!(!said.iter().any(|s| matches!(
        s,
        Said::Ended {
            superseded_by: Some(_),
            ..
        }
    )));
    assert_eq!(bare.ledger.open(), Some(&token("r7-3")));
}

#[test]
fn a_promised_continuation_that_never_arrives_times_out_after_what_was_spoken() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<continued/>First part.", secs(5));
    bench.said();
    // The continuation's wait counts from the segment, not the dispatch.
    bench.time(secs(24));
    assert_eq!(bench.said(), vec![]);
    bench.time(secs(25));
    assert_eq!(
        bench.said(),
        vec![
            answered("r7-1", Answer::Unfinished { waited: secs(20) }),
            say("r7-1", What::Notice(Notice::Unfinished)),
        ]
    );
    // Both the segment and the notice are to be settled before the turn ends.
    bench.played("r7-1", secs(26));
    assert_eq!(bench.said(), vec![]);
    bench.played("r7-1", secs(27));
    bench.time(secs(29));
    assert_eq!(bench.said(), vec![ended("r7-1", 2, 2)]);
}

#[test]
fn a_runaway_chain_is_capped_without_a_notice_and_closes_whatever_it_asked() {
    let mut bench = Bench::new();
    bench.dispatch(0, "count", secs(0));
    bench.said();
    for n in 1..MOST_CONTINUATIONS {
        bench.reply(&format!("<continued/>{n}."), secs(u64::from(n)));
    }
    bench.said();
    bench.reply("<continued/><listen/>Sixteen.", secs(16));
    assert_eq!(
        bench.said(),
        vec![
            segment("r7-1", 16, true, "<continued/><listen/>Sixteen."),
            text("r7-1", "Sixteen."),
            answered("r7-1", Answer::Capped),
        ]
    );
    bench.reply("Seventeen.", secs(17));
    assert!(matches!(
        bench.said()[..],
        [Said::Dropped {
            reason: DropReason::NoTurn,
            ..
        }]
    ));
    for _ in 0..MOST_CONTINUATIONS {
        bench.played("r7-1", secs(18));
    }
    bench.time(secs(20));
    assert_eq!(bench.said(), vec![ended("r7-1", 16, 16)]);
}

#[test]
fn a_publish_failure_asks_for_the_notice_without_awaiting_a_response() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.said();
    // A failure naming another turn changes nothing.
    bench.send_failed("r7-9", secs(1));
    assert_eq!(bench.said(), vec![]);
    bench.send_failed("r7-1", secs(1));
    assert_eq!(
        bench.said(),
        vec![
            answered("r7-1", Answer::Unsent),
            say("r7-1", What::Notice(Notice::Unsent)),
        ]
    );
    // The publish may have landed; its reply finds no turn.
    bench.reply("Hello.", secs(2));
    assert!(matches!(
        bench.said()[..],
        [Said::Dropped {
            reason: DropReason::NoTurn,
            ..
        }]
    ));
    // Nothing configured for the notice: it is lost, and the turn, none of
    // whose plays started, ends at once.
    bench.voice("r7-1", Voice::Lost, secs(3)).unwrap();
    assert_eq!(bench.said(), vec![ended("r7-1", 1, 0)]);
}

#[test]
fn a_publish_failure_after_a_segment_changes_nothing() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<continued/>Part.", secs(1));
    bench.said();
    bench.send_failed("r7-1", secs(2));
    assert_eq!(bench.said(), vec![]);
}

#[test]
fn a_blank_terminal_message_ends_the_turn_silently() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.said();
    bench.reply("<listen/>  \n ", secs(1));
    assert_eq!(
        bench.said(),
        vec![
            segment("r7-1", 1, true, "<listen/>  \n "),
            answered("r7-1", Answer::Final { listen: true }),
            ended("r7-1", 0, 0),
        ]
    );
}

#[test]
fn a_mismatched_reply_id_is_dropped_naming_the_open_turn_and_the_real_response_still_lands() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.said();
    bench.reply(r#"<reply to="r7-01"/>Stray."#, secs(25));
    assert_eq!(
        bench.said(),
        vec![Said::Dropped {
            route: ROUTE.into(),
            reply: read_reply(r#"<reply to="r7-01"/>Stray."#),
            reason: DropReason::Names {
                named: token("r7-01"),
                open: token("r7-1"),
            },
        }]
    );
    // The deadline is still the dispatch's.
    bench.reply(r#"<reply to="r7-1"/>Real."#, secs(29));
    let said = bench.said();
    assert_eq!(said[1], text("r7-1", "Real."));
}

#[test]
fn a_dropped_reply_leaves_the_deadline_alone() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply_on("elsewhere", "Wrong route.", secs(20));
    bench.reply(r#"<reply to="x-1"/>Wrong turn."#, secs(25));
    let said = bench.said();
    assert!(matches!(
        said[2],
        Said::Dropped {
            reason: DropReason::Route,
            ..
        }
    ));
    assert_eq!(
        said[2],
        Said::Dropped {
            route: "elsewhere".into(),
            reply: read_reply("Wrong route."),
            reason: DropReason::Route,
        }
    );
    bench.time(secs(30));
    assert_eq!(
        bench.said()[0],
        answered("r7-1", Answer::Unanswered { waited: secs(30) })
    );
}

#[test]
fn a_message_with_no_reply_marker_or_a_mangled_one_is_taken_as_assumed() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.said();
    bench.reply("<continued/>No marker.", secs(1));
    let mangled = r#"<reply to="r7 1"/>Mangled."#;
    bench.reply(mangled, secs(2));
    let said = bench.said();
    assert_eq!(said[0], segment("r7-1", 1, true, "<continued/>No marker."));
    assert_eq!(said[2], segment("r7-1", 2, true, mangled));
    let Said::Segment { reply, .. } = &said[2] else {
        unreachable!()
    };
    assert_eq!(reply.answers(), Answers::Unnamed);
    assert_eq!(
        reply.unknown().collect::<Vec<_>>(),
        [r#"<reply to="r7 1"/>"#]
    );
    assert_eq!(said[3], text("r7-1", "Mangled."));
}

#[test]
fn an_unknown_marker_rides_the_segment_and_the_speech_survives() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.said();
    bench.reply("Hello <wave/>there.", secs(1));
    let said = bench.said();
    let Said::Segment { reply, .. } = &said[0] else {
        unreachable!()
    };
    assert_eq!(reply.unknown().collect::<Vec<_>>(), ["<wave/>"]);
    assert_eq!(said[1], text("r7-1", "Hello there."));
}

#[test]
fn a_reply_s_cues_are_handed_on_in_the_segment_before_its_speech() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.said();
    bench.reply(r#"<pose name="lean"/>Hi."#, secs(1));
    let said = bench.said();
    let Said::Segment { reply, .. } = &said[0] else {
        panic!("the segment comes first: {said:?}")
    };
    assert_eq!(
        reply.cues().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["lean"]
    );
    assert_eq!(said[1], text("r7-1", "Hi."));
}

#[test]
fn a_cue_only_and_a_volume_only_message_say_a_segment_and_no_speech() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.said();
    bench.reply(r#"<continued/><motion name="nod"/>"#, secs(1));
    bench.reply(r#"<volume db="-3"/> "#, secs(2));
    let said = bench.said();
    assert_eq!(
        said,
        vec![
            segment("r7-1", 1, true, r#"<continued/><motion name="nod"/>"#),
            segment("r7-1", 2, true, r#"<volume db="-3"/> "#),
            answered("r7-1", Answer::Final { listen: false }),
            ended("r7-1", 0, 0),
        ]
    );
    let Said::Segment { reply, .. } = &said[1] else {
        unreachable!()
    };
    assert!(
        reply
            .marks
            .iter()
            .any(|p| matches!(p.mark, Mark::Volume(_)))
    );
}

#[test]
fn a_message_with_no_turn_pending_is_dropped_whole() {
    let mut bench = Bench::new();
    let body = r#"<reply to="r7-1"/><pose name="lean"/>Hi."#;
    bench.reply(body, secs(0));
    assert_eq!(
        bench.said(),
        vec![Said::Dropped {
            route: ROUTE.into(),
            reply: read_reply(body),
            reason: DropReason::NoTurn,
        }]
    );
}

#[test]
fn a_plain_final_response_closes_the_turn_and_one_that_asks_to_listen_opens_a_window() {
    for (body, opens) in [
        ("Done.", false),
        ("<listen/>Anything else?", true),
        ("<continued/><listen/>One.", false),
        ("<continued/>One.", true),
    ] {
        let mut bench = Bench::new();
        bench.dispatch(0, "hello", secs(0));
        bench.reply(body, secs(1));
        if body.contains("<continued/>") {
            // The chain takes its disposition from the message that ends it.
            let last = if opens { "<listen/>Two." } else { "Two." };
            bench.reply(last, secs(2));
        }
        let asked = if body.contains("<continued/>") { 2 } else { 1 };
        for _ in 0..asked {
            bench.played("r7-1", secs(3));
        }
        bench.said();
        bench.time(secs(5));
        let mut expected = vec![ended("r7-1", asked, asked)];
        if opens {
            expected.push(listen("r7-1", None));
        }
        assert_eq!(bench.said(), expected, "{body}");
    }
}

#[test]
fn a_window_opens_once_whichever_of_the_answer_and_the_last_play_comes_second() {
    // The answer second: the play settled before the brain's part ended.
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<continued/>One.", secs(1));
    bench.played("r7-1", secs(2));
    bench.reply("<listen/>", secs(3));
    bench.said();
    bench.reference(block(0, 4_000, false));
    assert_eq!(
        bench.said(),
        vec![ended("r7-1", 1, 1), listen("r7-1", None)]
    );
    bench.reference(block(4_000, 4_000, false));
    bench.time(secs(10));
    assert_eq!(bench.said(), vec![]);

    // The last play second.
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<listen/>Yes?", secs(1));
    bench.voice("r7-1", Voice::Started, secs(1)).unwrap();
    bench.reference(block(0, 4_000, false));
    bench.said();
    bench.voice("r7-1", Voice::Played, secs(2)).unwrap();
    bench.reference(block(4_000, 4_000, false));
    assert_eq!(
        bench.said(),
        vec![ended("r7-1", 1, 1), listen("r7-1", None)]
    );
}

#[test]
fn a_turn_that_was_cut_lost_a_play_or_never_spoke_opens_no_window() {
    for ending in [Voice::Cut, Voice::Lost] {
        let mut bench = Bench::new();
        bench.dispatch(0, "hello", secs(0));
        bench.reply("<continued/>One.", secs(1));
        bench.reply("<listen/>Two.", secs(2));
        bench.played("r7-1", secs(3));
        bench.voice("r7-1", Voice::Started, secs(3)).unwrap();
        bench.voice("r7-1", ending, secs(4)).unwrap();
        bench.said();
        bench.time(secs(6));
        assert_eq!(bench.said(), vec![ended("r7-1", 2, 1)], "{ending:?}");
    }
    // Asked to listen and never spoke: no window.
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<listen/>", secs(1));
    let said = bench.said();
    assert_eq!(said.last(), Some(&ended("r7-1", 0, 0)));
    assert!(!said.iter().any(|s| matches!(s, Said::Listen { .. })));
}

#[test]
fn the_horizon_is_the_end_of_the_last_active_block_of_the_reply() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<listen/>Hello there.", secs(1));
    // Active before any play of the turn started: nobody's.
    bench.reference(block(0, 256, true));
    bench.voice("r7-1", Voice::Started, secs(1)).unwrap();
    bench.reference(block(256, 256, false));
    bench.reference(block(512, 256, true));
    bench.reference(block(768, 256, false));
    bench.reference(block(1_024, 256, true));
    bench.voice("r7-1", Voice::Played, secs(2)).unwrap();
    // Capture behind playback: the last frames show after the play ended.
    bench.reference(block(1_280, 256, true));
    bench.said();
    for n in 0..15 {
        bench.reference(block(1_536 + n * 256, 256, false));
    }
    assert_eq!(bench.said(), vec![]);
    bench.reference(block(1_536 + 15 * 256, 256, false));
    let audible = address(REFERENCE, REFERENCE_EPOCH, 512, 1_536);
    assert_eq!(
        bench.said(),
        vec![
            Said::Horizon {
                turn: token("r7-1"),
                audible,
            },
            ended("r7-1", 1, 1),
            listen("r7-1", Some(audible)),
        ]
    );
}

#[test]
fn quiet_frames_end_a_turn_only_once_everything_asked_is_settled() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<continued/>One.", secs(1));
    bench.voice("r7-1", Voice::Started, secs(1)).unwrap();
    bench.reference(block(0, 1_000, true));
    // Long silence while the brain's part is open ends nothing.
    bench.reference(block(1_000, 10_000, false));
    bench.voice("r7-1", Voice::Played, secs(2)).unwrap();
    bench.reference(block(11_000, 10_000, false));
    bench.reply("Two.", secs(3));
    // Answered, with "Two." unsettled: still nothing.
    bench.reference(block(21_000, 10_000, false));
    bench.said();
    bench.played("r7-1", secs(4));
    bench.reference(block(31_000, 3_000, false));
    // An active block starts the count again.
    bench.reference(block(34_000, 500, true));
    bench.reference(block(34_500, 3_000, false));
    // So does a discontinuity of the reference.
    bench.ledger.reference_lost();
    bench.reference(block(40_000, 3_999, false));
    assert_eq!(bench.said(), vec![]);
    bench.reference(block(43_999, 1, false));
    let audible = address(REFERENCE, REFERENCE_EPOCH, 0, 34_500);
    assert_eq!(
        bench.said(),
        vec![
            Said::Horizon {
                turn: token("r7-1"),
                audible,
            },
            ended("r7-1", 2, 2),
        ]
    );
}

#[test]
fn with_the_reference_unfed_a_turn_ends_at_the_audible_wait_and_its_window_has_no_after() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<listen/>Anything else?", secs(1));
    bench.voice("r7-1", Voice::Started, secs(1)).unwrap();
    bench.voice("r7-1", Voice::Played, ms(4_500)).unwrap();
    bench.said();
    bench.time(ms(6_499));
    assert_eq!(bench.said(), vec![]);
    bench.time(ms(6_500));
    assert_eq!(
        bench.said(),
        vec![ended("r7-1", 1, 1), listen("r7-1", None)]
    );
    assert_eq!(bench.ledger.open(), None);
}

#[test]
fn a_turn_none_of_whose_plays_started_ends_at_once() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<listen/>Hello.", secs(1));
    bench.said();
    bench.voice("r7-1", Voice::Lost, secs(2)).unwrap();
    assert_eq!(bench.said(), vec![ended("r7-1", 1, 0)]);
}

#[test]
fn a_block_of_a_new_epoch_replaces_the_audible_span() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("Hello.", secs(1));
    bench.voice("r7-1", Voice::Started, secs(1)).unwrap();
    bench.reference(block(0, 256, true));
    bench.reference(block(256, 256, true));
    bench.ledger.reference_lost();
    let next = EpochId(0xbeef);
    bench.reference(block_in(next, 10, 256, true));
    bench.voice("r7-1", Voice::Played, secs(2)).unwrap();
    bench.said();
    bench.reference(block_in(next, 266, 4_000, false));
    assert_eq!(
        bench.said(),
        vec![
            Said::Horizon {
                turn: token("r7-1"),
                audible: address(REFERENCE, next, 10, 266),
            },
            ended("r7-1", 1, 1),
        ]
    );
}

#[test]
fn a_block_of_another_stream_replaces_the_audible_span() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("Hello.", secs(1));
    bench.voice("r7-1", Voice::Started, secs(1)).unwrap();
    bench.reference(block(0, 256, true));
    bench.ledger.reference_lost();
    // Another stream, in the same epoch, with indices past the span held.
    let other = StreamKey(2);
    let on_other = |start: u64, len: u64, active: bool| Addressed {
        address: address(other, REFERENCE_EPOCH, start, start + len),
        ..block(start, len, active)
    };
    bench.reference(on_other(512, 256, true));
    bench.voice("r7-1", Voice::Played, secs(2)).unwrap();
    bench.said();
    bench.reference(on_other(768, 4_000, false));
    assert_eq!(
        bench.said(),
        vec![
            Said::Horizon {
                turn: token("r7-1"),
                audible: address(other, REFERENCE_EPOCH, 512, 768),
            },
            ended("r7-1", 1, 1),
        ]
    );
}

#[test]
fn a_dispatch_while_a_turn_awaits_ends_it_superseded_with_no_answer() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<continued/><listen/>Thinking.", secs(1));
    bench.voice("r7-1", Voice::Started, secs(1)).unwrap();
    bench.reference(block(0, 256, true));
    bench.said();
    bench.dispatch(40_000, "never mind", secs(2));
    let said = bench.said();
    assert_eq!(
        said[0],
        Said::Ended {
            turn: token("r7-1"),
            superseded_by: Some(token("r7-2")),
            asked: 1,
            played: 0,
        }
    );
    assert!(matches!(&said[1], Said::Started { turn, .. } if *turn == token("r7-2")));
    assert!(matches!(said[2], Said::Dispatch { .. }));
    assert_eq!(said.len(), 3);
    // The old turn's reply and its speech change nothing.
    bench.reply(r#"<reply to="r7-1"/>Done."#, secs(3));
    assert!(matches!(
        &bench.said()[..],
        [Said::Dropped {
            reason: DropReason::Names { named, open },
            ..
        }] if *named == token("r7-1") && *open == token("r7-2")
    ));
    bench.voice("r7-1", Voice::Played, secs(3)).unwrap();
    bench.voice("r7-1", Voice::Played, secs(3)).unwrap();
    // The old turn's audio is nobody's: no play of the new turn started.
    bench.reference(block(256, 256, true));
    bench.time(secs(10));
    assert_eq!(bench.said(), vec![]);
}

#[test]
fn a_dispatch_while_a_reply_plays_ends_it_superseded_with_no_horizon_or_window() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<listen/>A long answer.", secs(1));
    bench.voice("r7-1", Voice::Started, secs(1)).unwrap();
    bench.reference(block(0, 256, true));
    let said = bench.said();
    assert!(said.contains(&answered("r7-1", Answer::Final { listen: true })));
    bench.dispatch(40_000, "stop", secs(2));
    let said = bench.said();
    assert_eq!(
        said[0],
        Said::Ended {
            turn: token("r7-1"),
            superseded_by: Some(token("r7-2")),
            asked: 1,
            played: 0,
        }
    );
    assert!(!said.iter().any(|s| matches!(
        s,
        Said::Horizon { .. } | Said::Listen { .. } | Said::Answered { .. }
    )));
    bench.voice("r7-1", Voice::Played, secs(3)).unwrap();
    bench.time(secs(10));
    assert_eq!(bench.said(), vec![]);
    bench.time(secs(32));
    assert_eq!(
        bench.said(),
        vec![
            answered("r7-2", Answer::Unanswered { waited: secs(30) }),
            say("r7-2", What::Notice(Notice::Unanswered)),
        ]
    );
}

#[test]
fn a_settle_beyond_what_was_asked_is_refused_and_changes_nothing() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.said();
    assert_eq!(
        bench.voice("r7-1", Voice::Played, secs(1)),
        Err(Misuse::Unasked)
    );
    bench.reply("<continued/>One.", secs(1));
    bench.played("r7-1", secs(2));
    for voice in [Voice::Played, Voice::Cut, Voice::Lost] {
        assert_eq!(bench.voice("r7-1", voice, secs(2)), Err(Misuse::Unasked));
    }
    bench.reply("Two.", secs(3));
    bench.said();
    bench.played("r7-1", secs(4));
    bench.time(secs(6));
    assert_eq!(bench.said(), vec![ended("r7-1", 2, 2)]);
    assert_eq!(
        Misuse::Unasked.to_string(),
        "more plays settled than the turn asked for"
    );
}

#[test]
fn a_clone_taken_mid_turn_continues_as_the_original() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<continued/>One.", secs(1));
    bench.voice("r7-1", Voice::Started, secs(1)).unwrap();
    bench.reference(block(0, 256, true));
    bench.said();
    let mut clone = bench.clone();
    for b in [&mut bench, &mut clone] {
        b.played("r7-1", secs(2));
        b.reply("<listen/>Two.", secs(3));
        b.played("r7-1", secs(4));
        b.reference(block(256, 256, true));
        b.reference(block(512, 4_000, false));
        b.dispatch(40_000, "next", secs(5));
        b.time(secs(40));
    }
    let original = bench.said();
    assert_eq!(original, clone.said());
    assert!(original.contains(&listen(
        "r7-1",
        Some(address(REFERENCE, REFERENCE_EPOCH, 0, 512))
    )));
}

/// The `db` of each `Say` the ledger says, in order.
fn says_db(said: &[Said]) -> Vec<Option<f32>> {
    said.iter()
        .filter_map(|s| match s {
            Said::Say { db, .. } => Some(*db),
            _ => None,
        })
        .collect()
}

#[test]
fn a_say_carries_the_replys_db_as_asked_and_none_otherwise() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.said();
    bench.reply(r#"<continued/><volume db="-40"/>One."#, secs(1));
    bench.reply(r#"<continued/><volume hold="-6"/>Two."#, secs(2));
    bench.reply("<continued/>Three.", secs(3));
    let said = bench.said();
    assert_eq!(said[1], {
        let Said::Say { turn, what, .. } = text("r7-1", "One.") else {
            unreachable!()
        };
        Said::Say {
            turn,
            what,
            interruptible: true,
            db: Some(-40.0),
        }
    });
    assert_eq!(says_db(&said), vec![Some(-40.0), None, None]);
    // The continuation that never comes asks for a notice, with no `db`.
    bench.time(secs(30));
    let said = bench.said();
    assert!(said.contains(&say("r7-1", What::Notice(Notice::Unfinished))));
    assert_eq!(says_db(&said), vec![None]);
}

fn volume_state(held_db: f32) -> VolumeState {
    VolumeState {
        held_db,
        auto: false,
        level_source: brain_codec::LevelAdmission::RawMic,
        k_ambient: 0.5,
        ambient_ref_dbfs: -50.0,
        auto_min_db: -6.0,
        auto_max_db: 6.0,
        min_db: -30.0,
        max_db: 6.0,
    }
}

#[test]
fn a_dispatch_renders_the_volume_state_given_and_none_without() {
    let mut out = Vec::new();
    let mut ledger = Ledger::new(config()).unwrap();
    ledger
        .decided(
            &heard(0),
            dispatch(),
            Some("hi"),
            Some(volume_state(-6.0)),
            secs(0),
            &mut |s| out.push(s),
        )
        .unwrap();
    ledger
        .decided(
            &heard(40_000),
            dispatch(),
            Some("again"),
            None,
            secs(1),
            &mut |s| out.push(s),
        )
        .unwrap();
    let bodies: Vec<String> = out
        .iter()
        .filter_map(|s| match s {
            Said::Dispatch { body, .. } => Some(body.render()),
            _ => None,
        })
        .collect();
    assert_eq!(
        bodies,
        vec![
            r#"{"type":"utterance","utterance":"r7-1","pod":"kitchen-pod","room":"kitchen","text":"hi","volume":{"held_db":-6.0,"auto":false,"level_source":"raw_mic","k_ambient":0.5,"ambient_ref_dbfs":-50.0,"auto_min_db":-6.0,"auto_max_db":6.0,"min_db":-30.0,"max_db":6.0}}"#.to_owned(),
            r#"{"type":"utterance","utterance":"r7-2","pod":"kitchen-pod","room":"kitchen","text":"again"}"#.to_owned(),
        ]
    );
}

#[test]
fn a_volume_state_that_is_not_finite_is_refused_and_opens_no_turn() {
    let mut out = Vec::new();
    let mut ledger = Ledger::new(config()).unwrap();
    for held_db in [f32::NAN, f32::INFINITY] {
        assert_eq!(
            ledger.decided(
                &heard(0),
                dispatch(),
                Some("hi"),
                Some(volume_state(held_db)),
                secs(0),
                &mut |s| out.push(s),
            ),
            Err(Misuse::VolumeNotFinite)
        );
    }
    assert!(out.is_empty());
    assert_eq!(ledger.open(), None);
    ledger
        .decided(&heard(0), dispatch(), Some("hi"), None, secs(0), &mut |s| {
            out.push(s)
        })
        .unwrap();
    // Nothing was minted by the refusals.
    assert_eq!(ledger.open(), Some(&token("r7-1")));
    assert_eq!(
        Misuse::VolumeNotFinite.to_string(),
        "a volume state holds a number that is not finite"
    );
}
