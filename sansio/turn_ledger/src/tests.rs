use std::mem;
use std::time::Duration;

use brain_codec::{Answers, Mark, TurnRef, read_reply};
use brenn_acoustics::activity::Block;
use brenn_stage::{Address, Addressed, EpochId, Span, StreamKey, saved};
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
/// The reference stream's nominal rate: a frame is a millisecond.
const REFERENCE_HZ: NonZeroU32 = NonZeroU32::new(1_000).unwrap();
/// The length every play is reported with unless a test says otherwise.
const LENGTH: Duration = Duration::from_secs(1);

fn config() -> Config {
    Config {
        pod: "kitchen-pod".into(),
        room: "kitchen".into(),
        tag: "r7".into(),
        response_wait: secs(30),
        continuation_wait: secs(20),
        quiet_frames: 4_000,
        audible_wait: secs(2),
        interruption_wait: secs(10),
    }
}

/// The start of the thing asked `said`th, of [`LENGTH`].
fn started(said: u32) -> Voice {
    Voice::Started {
        said,
        length: LENGTH,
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
    heard_on(start, ROUTE)
}

fn heard_on(start: u64, route: &str) -> Addressed<Utterance> {
    Addressed {
        address: address(HEARD, HEARD_EPOCH, start, start + 16_000),
        body: Utterance {
            channel: 2,
            direction: DIRECTION,
            route: Route::new(route).unwrap(),
            opening: Opening::Listen,
            end: End::Speech,
            over_playback: None,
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

fn say(turn: &str, said: u32, what: What) -> Said {
    Said::Say {
        turn: token(turn),
        said,
        what,
        interruptible: true,
        db: None,
        level: None,
    }
}

fn text(turn: &str, said: u32, speech: &str) -> Said {
    say(turn, said, What::Text(speech.into()))
}

fn reply_over(turn: &str) -> Said {
    Said::ReplyOver { turn: token(turn) }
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
            ledger: Ledger::new(config(), REFERENCE_HZ).unwrap(),
            out: Vec::new(),
        }
    }

    fn said(&mut self) -> Vec<Said> {
        mem::take(&mut self.out)
    }

    /// Dispatches an utterance heard at `start` with `words`, at `now`.
    fn dispatch(&mut self, start: u64, words: &str, now: Duration) {
        self.dispatch_on(start, ROUTE, words, now);
    }

    fn dispatch_on(&mut self, start: u64, route: &str, words: &str, now: Duration) {
        self.dispatch_with(start, route, words, None, now);
    }

    /// Dispatches as [`Bench::dispatch_on`] does, handing `level`.
    fn dispatch_with(
        &mut self,
        start: u64,
        route: &str,
        words: &str,
        level: Option<Level>,
        now: Duration,
    ) {
        self.ledger
            .decided(
                &heard_on(start, route),
                dispatch(),
                Some(words),
                None,
                level,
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

    /// [`Ledger::time`]: whether it kept `now`.
    fn time(&mut self, now: Duration) -> bool {
        self.ledger.time(now, &mut |s| self.out.push(s))
    }

    fn send_failed(&mut self, turn: &str, now: Duration) {
        self.ledger
            .send_failed(&token(turn), now, &mut |s| self.out.push(s));
    }

    /// One play of `turn`, the first thing it asked whose play has not
    /// started, started and played whole.
    fn played(&mut self, turn: &str, now: Duration) {
        let unstarted = self
            .ledger
            .open
            .as_ref()
            .filter(|open| open.token == token(turn))
            .and_then(|open| open.plays.iter().position(|play| play.length.is_none()));
        let said = unstarted.map_or(1, |index| index as u32 + 1);
        self.voice(turn, started(said), now).unwrap();
        self.voice(turn, Voice::Played, now).unwrap();
    }

    fn interrupted(&mut self, turn: &str) {
        self.ledger
            .interrupted(&token(turn), &mut |s| self.out.push(s));
    }

    fn decline(&mut self, start: u64, now: Duration) {
        let decline = Decision {
            provenance: Provenance::Wake,
            verdict: Verdict::Decline(Reason::Empty),
        };
        self.ledger
            .decided(&heard(start), decline, None, None, None, now, &mut |s| {
                self.out.push(s)
            })
            .unwrap();
    }
}

#[test]
fn a_configuration_outside_its_shape_is_refused() {
    let with = |change: fn(&mut Config)| {
        let mut config = config();
        change(&mut config);
        Ledger::new(config, REFERENCE_HZ).err()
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
        with(|c| c.interruption_wait = Duration::ZERO),
        wait("interruption_wait")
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
fn a_wake_nudges_the_peer_and_a_command_asks_for_its_message() {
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
        vec![
            Said::Nudge {
                route: ROUTE.into()
            },
            Said::Command {
                body: brain_codec::Command {
                    pod: "kitchen-pod".into(),
                    room: "kitchen".into(),
                    word: "hey_brenn".into(),
                },
            },
        ]
    );
    assert_eq!(bench.ledger.open(), Some(&token("r7-1")));
}

#[test]
fn a_settled_utterance_is_transcribed_and_a_later_one_takes_an_unsettled_one_s_place() {
    let mut ledger = Ledger::new(config(), REFERENCE_HZ).unwrap();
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
            .unwrap()
            .with_via(brain_codec::Via::Wake);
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
        r#"{"type":"utterance","utterance":"r7-1","pod":"kitchen-pod","room":"kitchen","text":" what time is it ","via":"wake"}"#
    );
    bench.reply(r#"<reply to="r7-1"/>It is noon."#, secs(6));
    assert_eq!(
        bench.said(),
        vec![
            segment("r7-1", 1, false, r#"<reply to="r7-1"/>It is noon."#),
            text("r7-1", 1, "It is noon."),
            answered("r7-1", Answer::Final { listen: false }),
        ]
    );
}

#[test]
fn a_dispatch_says_what_opened_its_window_by_the_decision_s_provenance() {
    for (provenance, via) in [
        (Provenance::Wake, brain_codec::Via::Wake),
        (Provenance::Listen, brain_codec::Via::Listen),
        (Provenance::Barge, brain_codec::Via::Barge),
    ] {
        let mut ledger = Ledger::new(config(), REFERENCE_HZ).unwrap();
        let mut out = Vec::new();
        ledger
            .decided(
                &heard(0),
                Decision {
                    provenance,
                    verdict: Verdict::Dispatch,
                },
                Some("hello"),
                None,
                None,
                secs(0),
                &mut |s| out.push(s),
            )
            .unwrap();
        let expected =
            brain_codec::Utterance::new(token("r7-1"), "kitchen-pod", "kitchen", "hello")
                .unwrap()
                .with_via(via);
        assert_eq!(dispatched(&out), &expected, "{provenance:?}");
    }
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
        .decided(
            &heard(40_000),
            decline,
            None,
            None,
            None,
            secs(2),
            &mut |s| out.push(s),
        )
        .unwrap();
    for words in [None, Some(""), Some(" \n\t")] {
        assert_eq!(
            ledger.decided(
                &heard(40_000),
                dispatch(),
                words,
                None,
                None,
                secs(2),
                &mut |s| out.push(s),
            ),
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
            text("r7-1", 1, "Once upon a time."),
            segment(
                "r7-1",
                2,
                false,
                r#"<reply to="r7-1"/><continued/>There was a fox."#
            ),
            text("r7-1", 2, "There was a fox."),
            segment("r7-1", 3, false, r#"<reply to="r7-1"/>The end."#),
            text("r7-1", 3, "The end."),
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
            say("r7-1", 1, What::Notice(Notice::Unanswered)),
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
        say("r7-1", 1, What::Notice(Notice::Unanswered)),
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
            say("r7-1", 2, What::Notice(Notice::Unfinished)),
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
        (secs(32), Step::Voice(started(1))),
        (secs(33), Step::Voice(Voice::Played)),
        (secs(40), Step::Dispatch(40_000, "again")),
        (secs(41), Step::Reply("<continued/><listen/>One.")),
        (secs(62), Step::SendFailed),
        (secs(63), Step::Voice(started(1))),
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
            say("r7-1", 2, What::Notice(Notice::Unfinished)),
        ]
    );
    // Both the segment and the notice are to be settled before the turn ends.
    bench.played("r7-1", secs(26));
    assert_eq!(bench.said(), vec![]);
    bench.played("r7-1", secs(27));
    bench.time(secs(29));
    assert_eq!(bench.said(), vec![reply_over("r7-1"), ended("r7-1", 2, 2)]);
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
            text("r7-1", 16, "Sixteen."),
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
    assert_eq!(
        bench.said(),
        vec![reply_over("r7-1"), ended("r7-1", 16, 16)]
    );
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
            say("r7-1", 1, What::Notice(Notice::Unsent)),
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
    assert_eq!(bench.said(), vec![reply_over("r7-1"), ended("r7-1", 1, 0)]);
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
    assert_eq!(said[1], text("r7-1", 1, "Real."));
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
    assert_eq!(said[3], text("r7-1", 2, "Mangled."));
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
    assert_eq!(said[1], text("r7-1", 1, "Hello there."));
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
    assert_eq!(said[1], text("r7-1", 1, "Hi."));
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
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    bench.reference(block(0, 4_000, false));
    bench.said();
    bench.voice("r7-1", Voice::Played, secs(2)).unwrap();
    bench.reference(block(4_000, 4_000, false));
    assert_eq!(
        bench.said(),
        vec![
            reply_over("r7-1"),
            ended("r7-1", 1, 1),
            listen("r7-1", None)
        ]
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
        bench.voice("r7-1", started(2), secs(3)).unwrap();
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
    bench.voice("r7-1", started(1), secs(1)).unwrap();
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
    bench.voice("r7-1", started(1), secs(1)).unwrap();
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
    assert_eq!(bench.said(), vec![reply_over("r7-1")]);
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
    bench.voice("r7-1", started(1), secs(1)).unwrap();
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
    assert_eq!(bench.said(), vec![reply_over("r7-1"), ended("r7-1", 1, 0)]);
}

#[test]
fn a_block_of_a_new_epoch_replaces_the_audible_span() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("Hello.", secs(1));
    bench.voice("r7-1", started(1), secs(1)).unwrap();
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
    bench.voice("r7-1", started(1), secs(1)).unwrap();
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
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    bench.reference(block(0, 256, true));
    bench.said();
    bench.dispatch(40_000, "never mind", secs(2));
    let said = bench.said();
    // Its reply was in progress: it is interrupted and its speech cut.
    assert_eq!(
        said[..4],
        [
            Said::Cut {
                turn: token("r7-1")
            },
            Said::Interrupted {
                turn: token("r7-1")
            },
            reply_over("r7-1"),
            Said::Ended {
                turn: token("r7-1"),
                superseded_by: Some(token("r7-2")),
                asked: 1,
                played: 0,
            },
        ]
    );
    assert!(matches!(&said[4], Said::Started { turn, .. } if *turn == token("r7-2")));
    assert!(matches!(said[5], Said::Dispatch { .. }));
    assert_eq!(said.len(), 6);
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
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    bench.reference(block(0, 256, true));
    let said = bench.said();
    assert!(said.contains(&answered("r7-1", Answer::Final { listen: true })));
    bench.dispatch(40_000, "stop", secs(2));
    let said = bench.said();
    assert_eq!(
        said[3],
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
            say("r7-2", 1, What::Notice(Notice::Unanswered)),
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
    assert_eq!(bench.said(), vec![reply_over("r7-1"), ended("r7-1", 2, 2)]);
    assert_eq!(
        Misuse::Unasked.to_string(),
        "a play the turn did not ask for, or one already settled or started"
    );
}

#[test]
fn a_clone_taken_mid_turn_continues_as_the_original() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<continued/>One.", secs(1));
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    bench.reference(block(0, 256, true));
    bench.said();
    let mut clone = bench.clone();
    for b in [&mut bench, &mut clone] {
        b.voice("r7-1", Voice::Played, secs(2)).unwrap();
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
        let Said::Say {
            turn, said, what, ..
        } = text("r7-1", 1, "One.")
        else {
            unreachable!()
        };
        Said::Say {
            turn,
            said,
            what,
            interruptible: true,
            db: Some(-40.0),
            level: None,
        }
    });
    assert_eq!(says_db(&said), vec![Some(-40.0), None, None]);
    // The continuation that never comes asks for a notice, with no `db`.
    bench.time(secs(30));
    let said = bench.said();
    assert!(said.contains(&say("r7-1", 4, What::Notice(Notice::Unfinished))));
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
    let mut ledger = Ledger::new(config(), REFERENCE_HZ).unwrap();
    ledger
        .decided(
            &heard(0),
            dispatch(),
            Some("hi"),
            Some(volume_state(-6.0)),
            None,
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
            r#"{"type":"utterance","utterance":"r7-1","pod":"kitchen-pod","room":"kitchen","text":"hi","via":"wake","volume":{"held_db":-6.0,"auto":false,"level_source":"raw_mic","k_ambient":0.5,"ambient_ref_dbfs":-50.0,"auto_min_db":-6.0,"auto_max_db":6.0,"min_db":-30.0,"max_db":6.0}}"#.to_owned(),
            r#"{"type":"utterance","utterance":"r7-2","pod":"kitchen-pod","room":"kitchen","text":"again","via":"wake"}"#.to_owned(),
        ]
    );
}

#[test]
fn a_volume_state_that_is_not_finite_is_refused_and_opens_no_turn() {
    let mut out = Vec::new();
    let mut ledger = Ledger::new(config(), REFERENCE_HZ).unwrap();
    for held_db in [f32::NAN, f32::INFINITY] {
        assert_eq!(
            ledger.decided(
                &heard(0),
                dispatch(),
                Some("hi"),
                Some(volume_state(held_db)),
                None,
                secs(0),
                &mut |s| out.push(s),
            ),
            Err(Misuse::VolumeNotFinite)
        );
    }
    assert!(out.is_empty());
    assert_eq!(ledger.open(), None);
    ledger
        .decided(
            &heard(0),
            dispatch(),
            Some("hi"),
            None,
            None,
            secs(0),
            &mut |s| out.push(s),
        )
        .unwrap();
    // Nothing was minted by the refusals.
    assert_eq!(ledger.open(), Some(&token("r7-1")));
    assert_eq!(
        Misuse::VolumeNotFinite.to_string(),
        "a volume state holds a number that is not finite"
    );
}

/// A level with a room heard, a speech level and a mixed survey.
fn level() -> Level {
    Level {
        speech_dbfs: Some(-30.5),
        ambient: Some(brain_codec::Ambient {
            dbfs: -71.25,
            blocks: 100,
            age_ms: 300,
            carried: false,
        }),
        source: brain_codec::LevelSource::RawMic,
        room: brain_codec::RoomSurvey {
            held: 140,
            playing: 30,
            addressed: 8,
            dead: 2,
        },
    }
}

/// The `level` of each `Say` the ledger says, in order.
fn says_level(said: &[Said]) -> Vec<Option<Level>> {
    said.iter()
        .filter_map(|s| match s {
            Said::Say { level, .. } => Some(*level),
            _ => None,
        })
        .collect()
}

#[test]
fn a_dispatch_carries_its_level_in_the_body_and_on_every_say_of_the_turn() {
    let mut bench = Bench::new();
    bench.dispatch_with(0, ROUTE, "hello", Some(level()), secs(0));
    let said = bench.said();
    assert_eq!(
        dispatched(&said),
        &body("r7-1", "hello", None).with_level(level()).unwrap()
    );
    assert!(
        dispatched(&said)
            .render()
            .ends_with(r#""text":"hello","via":"wake","level":{"speech_dbfs":-30.5,"ambient":{"dbfs":-71.25,"blocks":100,"age_ms":300,"carried":false},"source":"raw_mic","room":{"held":140,"playing":30,"addressed":8,"dead":2}}}"#),
        "{}",
        dispatched(&said).render()
    );
    bench.reply("<continued/>One.", secs(1));
    bench.reply("<continued/>Two.", secs(2));
    // The continuation that never comes asks for a notice.
    bench.time(secs(30));
    let said = bench.said();
    assert!(said.contains(&say("r7-1", 3, What::Notice(Notice::Unfinished)).with_level()));
    assert_eq!(says_level(&said), vec![Some(level()); 3]);
}

#[test]
fn a_dispatch_without_a_level_has_no_level_field_and_says_none() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    let said = bench.said();
    assert!(!dispatched(&said).render().contains("level"));
    bench.reply("Hi.", secs(1));
    assert_eq!(says_level(&bench.said()), vec![None]);
}

#[test]
fn a_notice_turn_carries_its_level_on_its_notice() {
    let mut bench = Bench::new();
    bench
        .ledger
        .decided(
            &heard(0),
            notice(),
            None,
            None,
            Some(level()),
            secs(0),
            &mut |s| bench.out.push(s),
        )
        .unwrap();
    let said = bench.said();
    assert!(
        said.contains(&untranscribed("r7-1", 1).with_level()),
        "{said:?}"
    );
    assert_eq!(says_level(&said), vec![Some(level())]);
}

#[test]
fn a_level_that_is_not_finite_is_refused_and_opens_no_turn() {
    let mut out = Vec::new();
    let mut ledger = Ledger::new(config(), REFERENCE_HZ).unwrap();
    let speech = Level {
        speech_dbfs: Some(f32::NAN),
        ..level()
    };
    let mut room = level();
    room.ambient.as_mut().unwrap().dbfs = f32::NEG_INFINITY;
    for level in [speech, room] {
        let decline = Decision {
            provenance: Provenance::Wake,
            verdict: Verdict::Decline(Reason::Empty),
        };
        for decision in [dispatch(), notice(), decline] {
            assert_eq!(
                ledger.decided(
                    &heard(0),
                    decision,
                    Some("hi"),
                    Some(volume_state(-6.0)),
                    Some(level),
                    secs(0),
                    &mut |s| out.push(s),
                ),
                Err(Misuse::LevelNotFinite)
            );
        }
    }
    assert!(out.is_empty());
    assert_eq!(ledger.open(), None);
    assert_eq!(
        Misuse::LevelNotFinite.to_string(),
        "a level holds a number that is not finite"
    );
}

impl Said {
    /// This `Say` with [`level`] as its level.
    fn with_level(self) -> Said {
        match self {
            Said::Say {
                turn,
                said,
                what,
                interruptible,
                db,
                level: _,
            } => Said::Say {
                turn,
                said,
                what,
                interruptible,
                db,
                level: Some(level()),
            },
            other => panic!("not a Say: {other:?}"),
        }
    }
}

// --- interruption ---

fn interruption(turn: &str, heard_ms: u64, total_ms: u64, text: Option<&str>) -> Interrupted {
    Interrupted {
        turn: token(turn),
        heard_ms,
        total_ms,
        heard_text: text.map(str::to_owned),
    }
}

/// The utterance body a dispatch of `words` for `turn`, heard in a wake's
/// window, publishes, carrying `interrupted`.
fn body(turn: &str, words: &str, interrupted: Option<Interrupted>) -> brain_codec::Utterance {
    let body = brain_codec::Utterance::new(token(turn), "kitchen-pod", "kitchen", words)
        .unwrap()
        .with_via(brain_codec::Via::Wake);
    match interrupted {
        Some(interrupted) => body.with_interrupted(interrupted),
        None => body,
    }
}

/// The body of the one dispatch in `said`.
fn dispatched(said: &[Said]) -> &brain_codec::Utterance {
    let bodies: Vec<_> = said
        .iter()
        .filter_map(|s| match s {
            Said::Dispatch { body, .. } => Some(body),
            _ => None,
        })
        .collect();
    assert_eq!(bodies.len(), 1, "{said:?}");
    bodies[0]
}

fn alone(interrupted: Interrupted) -> Said {
    Said::Interruption {
        route: ROUTE.into(),
        body: Interruption {
            pod: "kitchen-pod".into(),
            room: "kitchen".into(),
            interrupted,
        },
    }
}

impl Bench {
    /// A turn `r7-1` whose one reply, `speech`, starts to play with
    /// `length`; `feed` hands the reference; then it is interrupted and its
    /// play cut. Returns what a dispatch of `next` at 5 s says.
    fn cut_one(
        &mut self,
        speech: &str,
        length: Duration,
        feed: impl FnOnce(&mut Bench),
    ) -> Vec<Said> {
        self.dispatch(0, "hello", secs(0));
        self.reply(speech, secs(1));
        self.voice("r7-1", Voice::Started { said: 1, length }, secs(1))
            .unwrap();
        feed(self);
        self.interrupted("r7-1");
        self.voice("r7-1", Voice::Cut, secs(2)).unwrap();
        self.said();
        self.dispatch(40_000, "next", secs(5));
        self.said()
    }
}

#[test]
fn an_interrupt_chains_the_turns_transcript_and_response() {
    let mut bench = Bench::new();
    bench.dispatch(0, "what time is it", secs(0));
    bench.reply("<listen/>It is noon and the sun is high.", secs(1));
    bench
        .voice(
            "r7-1",
            Voice::Started {
                said: 1,
                length: secs(2),
            },
            secs(1),
        )
        .unwrap();
    bench.reference(block(0, 500, true));
    bench.said();
    bench.interrupted("r7-1");
    assert_eq!(
        bench.said(),
        vec![
            Said::Interrupted {
                turn: token("r7-1")
            },
            reply_over("r7-1"),
        ]
    );
    bench.voice("r7-1", Voice::Cut, secs(2)).unwrap();
    // The play's last frames show after the cut, and count.
    bench.reference(block(500, 100, true));
    bench.reference(block(600, 4_000, false));
    let said = bench.said();
    // A cut turn ends without a window, whatever its reply asked.
    assert_eq!(said.last(), Some(&ended("r7-1", 1, 0)));
    assert!(!said.iter().any(|s| matches!(s, Said::Listen { .. })));
    // The next dispatch carries the estimate; the one after it none.
    bench.dispatch(40_000, "what day", secs(3));
    let heard = interruption("r7-1", 600, 2_000, Some("It is"));
    assert_eq!(
        dispatched(&bench.said()),
        &body("r7-2", "what day", Some(heard))
    );
    bench.dispatch(80_000, "and the year", secs(4));
    assert_eq!(
        dispatched(&bench.said()),
        &body("r7-3", "and the year", None)
    );
}

impl Bench {
    /// Dispatches `words` heard at `start` on the bench's route, in a window
    /// a barge opened, at `now`.
    fn dispatch_barge(&mut self, start: u64, words: &str, now: Duration) {
        let decision = Decision {
            provenance: Provenance::Barge,
            verdict: Verdict::Dispatch,
        };
        self.ledger
            .decided(
                &heard(start),
                decision,
                Some(words),
                None,
                None,
                now,
                &mut |s| self.out.push(s),
            )
            .unwrap();
    }
}

fn barge_body(turn: &str, words: &str, interrupted: Option<Interrupted>) -> brain_codec::Utterance {
    let body = brain_codec::Utterance::new(token(turn), "kitchen-pod", "kitchen", words)
        .unwrap()
        .with_via(brain_codec::Via::Barge);
    match interrupted {
        Some(interrupted) => body.with_interrupted(interrupted),
        None => body,
    }
}

#[test]
fn a_barge_utterance_carries_the_chain_and_a_plain_one_does_not() {
    // Speech cut the turn's reply: the barge's dispatch on the same route
    // carries the estimate, as a wake's does, and says it came by a barge.
    let mut bench = Bench::new();
    bench.dispatch(0, "tell me a story", secs(0));
    bench.reply("Once upon a time there was a pod.", secs(1));
    bench
        .voice(
            "r7-1",
            Voice::Started {
                said: 1,
                length: secs(2),
            },
            secs(1),
        )
        .unwrap();
    bench.reference(block(0, 500, true));
    bench.interrupted("r7-1");
    bench.voice("r7-1", Voice::Cut, secs(2)).unwrap();
    bench.reference(block(500, 4_000, false));
    bench.said();
    bench.dispatch_barge(40_000, "no, a short one", secs(3));
    let heard = interruption("r7-1", 500, 2_000, Some("Once"));
    assert_eq!(
        dispatched(&bench.said()),
        &barge_body("r7-2", "no, a short one", Some(heard))
    );
    bench.dispatch(80_000, "thanks", secs(4));
    assert_eq!(dispatched(&bench.said()), &body("r7-3", "thanks", None));
}

#[test]
fn a_barge_utterance_whose_chain_is_empty_dispatches_plain() {
    let mut bench = Bench::new();
    bench.dispatch_barge(0, "hello", secs(0));
    assert_eq!(
        dispatched(&bench.said()),
        &barge_body("r7-1", "hello", None)
    );
}

#[test]
fn an_interrupted_turn_never_completes_even_if_a_clip_settles_clean() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<listen/>Hello there.", secs(1));
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    bench.interrupted("r7-1");
    // A fate in flight: the play settles as heard whole.
    bench.voice("r7-1", Voice::Played, secs(2)).unwrap();
    bench.said();
    bench.time(secs(5));
    assert_eq!(bench.said(), vec![ended("r7-1", 1, 1)]);
    // Every text played whole and the brain's part was over: nothing to tell.
    bench.dispatch(40_000, "next", secs(6));
    assert_eq!(dispatched(&bench.said()), &body("r7-2", "next", None));
}

#[test]
fn an_interruption_while_a_continuation_is_awaited_answers_the_turn_and_drops_the_late_reply() {
    let mut bench = Bench::new();
    bench.dispatch(0, "tell me a story", secs(0));
    bench.reply("<continued/>Once upon a time.", secs(1));
    bench.played("r7-1", secs(2));
    bench.said();
    bench.interrupted("r7-1");
    assert_eq!(
        bench.said(),
        vec![
            Said::Interrupted {
                turn: token("r7-1")
            },
            answered("r7-1", Answer::Interrupted),
            reply_over("r7-1"),
        ]
    );
    bench.reply("There was a fox.", secs(3));
    assert!(matches!(
        bench.said()[..],
        [Said::Dropped {
            reason: DropReason::NoTurn,
            ..
        }]
    ));
    // No notice is asked; the turn ends at the audible wait.
    bench.time(secs(5));
    assert_eq!(bench.said(), vec![ended("r7-1", 1, 1)]);
    // The brain's part was awaited: it is told, though all it said was heard.
    bench.decline(40_000, secs(6));
    assert_eq!(
        bench.said(),
        vec![alone(interruption(
            "r7-1",
            1_000,
            1_000,
            Some("Once upon a time.")
        ))]
    );
}

#[test]
fn interrupted_changes_nothing_for_another_turn_or_a_reply_not_in_progress() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    // Nothing asked yet: no reply in progress.
    bench.said();
    bench.interrupted("r7-1");
    assert_eq!(bench.said(), vec![]);
    bench.reply("<continued/>One.", secs(1));
    bench.said();
    bench.interrupted("r7-9");
    assert_eq!(bench.said(), vec![]);
    bench.interrupted("r7-1");
    assert_eq!(bench.said().len(), 3);
    // Once: its reply is over.
    bench.interrupted("r7-1");
    assert_eq!(bench.said(), vec![]);
    // A reply over by its own account takes no interruption either.
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("One.", secs(1));
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    bench.voice("r7-1", Voice::Played, secs(2)).unwrap();
    assert!(bench.said().contains(&reply_over("r7-1")));
    bench.interrupted("r7-1");
    assert_eq!(bench.said(), vec![]);
}

#[test]
fn a_superseding_dispatch_over_a_speaking_turn_cuts_it_and_carries_the_estimate() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("Hello there my friend.", secs(1));
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    bench.reference(block(0, 500, true));
    bench.said();
    bench.dispatch(40_000, "stop", secs(2));
    let said = bench.said();
    assert_eq!(
        said[..4],
        [
            Said::Cut {
                turn: token("r7-1")
            },
            Said::Interrupted {
                turn: token("r7-1")
            },
            reply_over("r7-1"),
            Said::Ended {
                turn: token("r7-1"),
                superseded_by: Some(token("r7-2")),
                asked: 1,
                played: 0,
            },
        ]
    );
    assert!(matches!(said[4], Said::Started { .. }));
    let heard = interruption("r7-1", 500, 1_000, Some("Hello there"));
    assert_eq!(dispatched(&said), &body("r7-2", "stop", Some(heard)));
}

#[test]
fn a_dispatch_on_another_route_says_the_estimate_alone_first() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("Hello there my friend.", secs(1));
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    bench.said();
    bench.dispatch_on(40_000, "other", "stop", secs(2));
    let said = bench.said();
    assert!(matches!(said[3], Said::Ended { .. }));
    assert_eq!(said[4], alone(interruption("r7-1", 0, 1_000, None)));
    assert!(matches!(said[5], Said::Started { .. }));
    assert_eq!(dispatched(&said), &body("r7-2", "stop", None));
}

#[test]
fn a_gated_barge_tells_the_brain_its_response_was_cut() {
    let mut bench = Bench::new();
    let said = bench.cut_one("Hello there my friend.", LENGTH, |b| {
        b.reference(block(0, 500, true))
    });
    let heard = interruption("r7-1", 500, 1_000, Some("Hello there"));
    assert_eq!(dispatched(&said), &body("r7-2", "next", Some(heard)));
    // Declined instead: said alone, at once, and once.
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("Hello there my friend.", secs(1));
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    bench.interrupted("r7-1");
    bench.voice("r7-1", Voice::Cut, secs(2)).unwrap();
    bench.time(secs(5));
    bench.said();
    bench.decline(40_000, secs(6));
    assert_eq!(
        bench.said(),
        vec![alone(interruption("r7-1", 0, 1_000, None))]
    );
    bench.decline(80_000, secs(7));
    bench.time(secs(60));
    assert_eq!(bench.said(), vec![]);
}

#[test]
fn an_estimate_no_decision_carries_is_said_alone_after_the_interruption_wait() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("Hello there.", secs(1));
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    bench.interrupted("r7-1");
    bench.voice("r7-1", Voice::Cut, secs(2)).unwrap();
    // Ended by the audible wait at 4 s; the wait counts from the next reading.
    bench.time(secs(4));
    assert_eq!(bench.said().last(), Some(&ended("r7-1", 1, 0)));
    bench.time(secs(5));
    bench.time(ms(14_999));
    assert_eq!(bench.said(), vec![]);
    bench.time(secs(15));
    assert_eq!(
        bench.said(),
        vec![alone(interruption("r7-1", 0, 1_000, None))]
    );
    bench.dispatch(40_000, "later", secs(16));
    assert_eq!(dispatched(&bench.said()), &body("r7-2", "later", None));
}

#[test]
fn a_reading_is_kept_where_a_wait_starts_at_it_and_nowhere_else() {
    let mut bench = Bench::new();
    bench.dispatch(0, "tell me a story", secs(0));
    assert!(!bench.time(secs(1)));
    bench.reply("<continued/>Once upon a time.", secs(1));
    bench.played("r7-1", secs(2));
    bench.interrupted("r7-1");
    bench.said();
    // `interrupted` took no reading: the audible wait starts at the next.
    assert!(bench.time(secs(3)));
    assert!(!bench.time(ms(4_999)));
    assert_eq!(bench.said(), vec![]);
    // Ended at the audible wait; the estimate made then waits from the next
    // reading.
    assert!(!bench.time(secs(5)));
    assert_eq!(bench.said(), vec![ended("r7-1", 1, 1)]);
    assert!(bench.time(secs(6)));
    assert!(!bench.time(ms(15_999)));
    assert_eq!(bench.said(), vec![]);
    assert!(!bench.time(secs(16)));
    assert_eq!(
        bench.said(),
        vec![alone(interruption(
            "r7-1",
            1_000,
            1_000,
            Some("Once upon a time.")
        ))]
    );
    assert!(!bench.time(secs(60)));
}

#[test]
fn heard_frames_bridge_a_pause_restart_after_a_lost_reference_and_stop_at_the_length() {
    let estimate = |feed: fn(&mut Bench)| {
        let mut bench = Bench::new();
        let said = bench.cut_one("Hello there my friend.", LENGTH, feed);
        dispatched(&said).clone()
    };
    let heard = |ms| body("r7-2", "next", Some(interruption("r7-1", ms, 1_000, None)));
    // A pause inside the play counts as heard.
    let paused = estimate(|b| {
        b.reference(block(0, 100, true));
        b.reference(block(100, 100, false));
        b.reference(block(200, 50, true));
    });
    assert_eq!(
        paused,
        body(
            "r7-2",
            "next",
            Some(interruption("r7-1", 250, 1_000, Some("Hello")))
        )
    );
    // After a lost reference the next block adds its own length only.
    let lost = estimate(|b| {
        b.reference(block(0, 50, true));
        b.ledger.reference_lost();
        b.reference(block(1_000, 50, true));
    });
    assert_eq!(lost, heard(100));
    // Never more than the play's length.
    let long = estimate(|b| b.reference(block(0, 5_000, true)));
    assert_eq!(
        long,
        body(
            "r7-2",
            "next",
            Some(interruption(
                "r7-1",
                1_000,
                1_000,
                Some("Hello there my friend.")
            ))
        )
    );
}

#[test]
fn of_two_segments_the_first_heard_whole_and_the_second_cut_none_of_the_silence_between_counts() {
    let mut bench = Bench::new();
    bench.dispatch(0, "count", secs(0));
    bench.reply("<continued/>One two three.", secs(1));
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    bench.reference(block(0, 1_000, true));
    bench.voice("r7-1", Voice::Played, secs(2)).unwrap();
    bench.reply("Four five six seven.", secs(3));
    // A long silence between the two segments is no play's.
    bench.reference(block(1_000, 3_000, false));
    bench.voice("r7-1", started(2), secs(3)).unwrap();
    bench.reference(block(4_000, 200, true));
    bench.interrupted("r7-1");
    bench.voice("r7-1", Voice::Cut, secs(4)).unwrap();
    bench.said();
    bench.dispatch(40_000, "next", secs(7));
    let heard = interruption("r7-1", 1_200, 2_000, Some("One two three. Four"));
    assert_eq!(
        dispatched(&bench.said()),
        &body("r7-2", "next", Some(heard))
    );
}

#[test]
fn a_turns_first_play_counts_nothing_from_before_its_start() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("Hi.", secs(1));
    bench.played("r7-1", secs(1));
    bench.reference(block(0, 1_000, true));
    bench.reference(block(1_000, 4_000, false));
    bench.said();
    // The next turn, in the same epoch: active audio before its play starts
    // is nobody's.
    bench.dispatch(40_000, "again", secs(5));
    bench.reply("Hello there my friend.", secs(6));
    bench.reference(block(5_000, 100, true));
    bench.voice("r7-2", started(1), secs(6)).unwrap();
    bench.reference(block(5_100, 100, true));
    bench.interrupted("r7-2");
    bench.voice("r7-2", Voice::Cut, secs(7)).unwrap();
    bench.said();
    bench.dispatch(80_000, "next", secs(10));
    let heard = interruption("r7-2", 100, 1_000, None);
    assert_eq!(
        dispatched(&bench.said()),
        &body("r7-3", "next", Some(heard))
    );
}

#[test]
fn a_turn_nothing_of_which_started_is_estimated_unheard() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("Hello there.", secs(1));
    bench.interrupted("r7-1");
    bench.voice("r7-1", Voice::Lost, secs(2)).unwrap();
    assert_eq!(bench.said().last(), Some(&ended("r7-1", 1, 0)));
    bench.dispatch(40_000, "next", secs(3));
    let heard = interruption("r7-1", 0, 0, None);
    assert_eq!(
        dispatched(&bench.said()),
        &body("r7-2", "next", Some(heard))
    );
}

#[test]
fn a_turn_whose_only_cut_speech_was_a_notice_tells_the_brain_nothing() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.send_failed("r7-1", secs(1));
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    bench.said();
    bench.interrupted("r7-1");
    assert_eq!(
        bench.said(),
        vec![
            Said::Interrupted {
                turn: token("r7-1")
            },
            reply_over("r7-1"),
        ]
    );
    bench.voice("r7-1", Voice::Cut, secs(2)).unwrap();
    bench.dispatch(40_000, "next", secs(5));
    assert_eq!(dispatched(&bench.said()), &body("r7-2", "next", None));
}

#[test]
fn a_start_the_turn_never_asked_or_already_saw_is_refused() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<continued/>One.", secs(1));
    bench.said();
    for said in [0, 2] {
        assert_eq!(
            bench.voice("r7-1", started(said), secs(1)),
            Err(Misuse::Unasked)
        );
    }
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    assert_eq!(
        bench.voice("r7-1", started(1), secs(1)),
        Err(Misuse::Unasked)
    );
    // Another turn's start changes nothing and is not refused.
    bench.voice("r7-9", started(7), secs(1)).unwrap();
    assert_eq!(bench.said(), vec![]);
}

#[test]
fn heard_milliseconds_are_read_at_the_reference_rate() {
    let at = |hz: u32| {
        let mut bench = Bench {
            ledger: Ledger::new(config(), NonZeroU32::new(hz).unwrap()).unwrap(),
            out: Vec::new(),
        };
        let said = bench.cut_one("Hello there my friend.", secs(10), |b| {
            b.reference(block(0, 4_000, true))
        });
        let Some(Said::Dispatch { body, .. }) = said
            .into_iter()
            .find(|s| matches!(s, Said::Dispatch { .. }))
        else {
            unreachable!()
        };
        body
    };
    let total = 10_000;
    assert_eq!(
        at(1_000),
        body(
            "r7-2",
            "next",
            Some(interruption("r7-1", 4_000, total, Some("Hello")))
        )
    );
    assert_eq!(
        at(2_000),
        body(
            "r7-2",
            "next",
            Some(interruption("r7-1", 2_000, total, None))
        )
    );
}

fn notice() -> Decision {
    Decision {
        provenance: Provenance::Wake,
        verdict: Verdict::Notice(transcript::FailureKind::Unreachable),
    }
}

fn untranscribed(turn: &str, said: u32) -> Said {
    say(turn, said, What::Notice(Notice::Untranscribed))
}

impl Bench {
    /// The gate's notice of an utterance heard at `start`, at `now`.
    fn notice(&mut self, start: u64, now: Duration) {
        self.ledger
            .decided(&heard(start), notice(), None, None, None, now, &mut |s| {
                self.out.push(s)
            })
            .unwrap();
    }
}

#[test]
fn a_notice_begins_a_turn_that_dispatches_nothing_and_says_the_notice() {
    let mut bench = Bench::new();
    bench.notice(0, secs(0));
    assert_eq!(
        bench.said(),
        vec![
            Said::Started {
                turn: token("r7-1"),
                route: ROUTE.into(),
                utterance: heard(0),
                provenance: Provenance::Wake,
            },
            answered("r7-1", Answer::Untranscribed),
            untranscribed("r7-1", 1),
        ]
    );
    assert_eq!(bench.ledger.open(), Some(&token("r7-1")));
    // It plays whole and the reference goes quiet: it ends, and asks to
    // listen to nothing.
    bench.played("r7-1", secs(1));
    bench.reference(block(0, 500, true));
    bench.reference(block(500, 4_000, false));
    let said = bench.said();
    assert_eq!(said.first(), Some(&reply_over("r7-1")));
    assert_eq!(said.last(), Some(&ended("r7-1", 1, 1)));
    assert!(!said.iter().any(|s| matches!(s, Said::Listen { .. })));
    assert_eq!(bench.ledger.open(), None);
}

#[test]
fn a_notice_whose_play_is_lost_ends_having_played_nothing() {
    let mut bench = Bench::new();
    bench.notice(0, secs(0));
    bench.said();
    bench.voice("r7-1", Voice::Lost, secs(1)).unwrap();
    assert_eq!(bench.said(), vec![reply_over("r7-1"), ended("r7-1", 1, 0)]);
}

#[test]
fn a_notice_while_a_turn_awaits_ends_it_superseded_and_its_reply_is_dropped() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.said();
    bench.notice(40_000, secs(2));
    let said = bench.said();
    assert_eq!(
        said[0],
        Said::Ended {
            turn: token("r7-1"),
            superseded_by: Some(token("r7-2")),
            asked: 0,
            played: 0,
        }
    );
    assert!(matches!(&said[1], Said::Started { turn, .. } if *turn == token("r7-2")));
    assert_eq!(
        said[2..],
        [
            answered("r7-2", Answer::Untranscribed),
            untranscribed("r7-2", 1)
        ]
    );
    // The brain's reply, to either turn, is for no turn: the notice turn
    // awaits nothing.
    for body in [r#"<reply to="r7-1"/>Hi."#, "Hi."] {
        bench.reply(body, secs(3));
        assert!(matches!(
            &bench.said()[..],
            [Said::Dropped {
                reason: DropReason::NoTurn,
                ..
            }]
        ));
    }
}

#[test]
fn a_notice_while_a_reply_plays_cuts_it_and_says_its_estimate_alone_first() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("<listen/>A long answer.", secs(1));
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    bench.reference(block(0, 256, true));
    bench.said();
    bench.notice(40_000, secs(2));
    let said = bench.said();
    assert_eq!(
        said[..4],
        [
            Said::Cut {
                turn: token("r7-1")
            },
            Said::Interrupted {
                turn: token("r7-1")
            },
            reply_over("r7-1"),
            Said::Ended {
                turn: token("r7-1"),
                superseded_by: Some(token("r7-2")),
                asked: 1,
                played: 0,
            },
        ]
    );
    // The estimate is of the same route, yet there is no body for it to
    // ride: it is said alone, before the turn starts.
    assert!(matches!(
        &said[4],
        Said::Interruption { route, body }
            if route == ROUTE && body.interrupted.turn == token("r7-1")
    ));
    assert!(matches!(&said[5], Said::Started { turn, .. } if *turn == token("r7-2")));
    assert_eq!(
        said[6..],
        [
            answered("r7-2", Answer::Untranscribed),
            untranscribed("r7-2", 1)
        ]
    );
    // The next dispatch carries no estimate: it was said.
    bench.voice("r7-1", Voice::Cut, secs(2)).unwrap();
    bench.voice("r7-2", Voice::Lost, secs(2)).unwrap();
    bench.dispatch(80_000, "again", secs(3));
    assert_eq!(dispatched(&bench.said()), &body("r7-3", "again", None));
}

#[test]
fn an_estimate_waiting_is_said_alone_by_a_notice() {
    let mut bench = Bench::new();
    bench.dispatch(0, "hello", secs(0));
    bench.reply("A long answer.", secs(1));
    bench.voice("r7-1", started(1), secs(1)).unwrap();
    bench.reference(block(0, 256, true));
    bench.interrupted("r7-1");
    bench.voice("r7-1", Voice::Cut, secs(2)).unwrap();
    bench.reference(block(256, 4_000, false));
    assert_eq!(bench.said().last(), Some(&ended("r7-1", 1, 0)));
    bench.notice(40_000, secs(3));
    let said = bench.said();
    assert!(matches!(
        &said[0],
        Said::Interruption { body, .. } if body.interrupted.turn == token("r7-1")
    ));
    assert!(matches!(&said[1], Said::Started { turn, .. } if *turn == token("r7-2")));
    assert!(!said.iter().any(|s| matches!(s, Said::Dispatch { .. })));
}

#[test]
fn the_next_token_follows_a_notice_turns() {
    let mut bench = Bench::new();
    bench.notice(0, secs(0));
    bench.voice("r7-1", Voice::Lost, secs(1)).unwrap();
    bench.said();
    bench.dispatch(40_000, "hello", secs(2));
    assert_eq!(dispatched(&bench.said()), &body("r7-2", "hello", None));
}

/// The bytes of `ledger`'s save.
fn saved_bytes(ledger: &Ledger) -> Vec<u8> {
    let mut out = Vec::new();
    ledger.save(&mut saved::Put::new(&mut out));
    out
}

/// Steps of one run through every part of the ledger's state: an utterance
/// held and settled, a turn awaiting, a play running and another waiting, an
/// utterance held while the turn is open, an interruption, an estimate
/// waiting, a dispatch that carries it, and a turn that asks to listen.
const SCRIPT_STEPS: usize = 21;

fn script_step(b: &mut Bench, step: usize) {
    let settled = |start| Addressed {
        address: heard(start).address,
        body: Settled,
    };
    match step {
        0 => b.ledger.utterance(&heard(0)),
        1 => b
            .ledger
            .settled(&settled(0), &mut |s| b.out.push(s))
            .unwrap(),
        2 => b.dispatch_with(0, ROUTE, "hello", Some(level()), secs(0)),
        3 => b.reply("<continued/>One.", secs(1)),
        4 => b.voice("r7-1", started(1), secs(1)).unwrap(),
        5 => b.reference(block(0, 256, true)),
        6 => b.reply("Two and more words.", secs(2)),
        7 => b.ledger.utterance(&heard(40_000)),
        8 => b.reference(block(256, 256, true)),
        9 => b.interrupted("r7-1"),
        10 => b.voice("r7-1", Voice::Cut, secs(3)).unwrap(),
        11 => b.voice("r7-1", Voice::Lost, secs(3)).unwrap(),
        12 => {
            b.time(secs(6));
        }
        13 => {
            b.time(secs(7));
        }
        14 => b
            .ledger
            .settled(&settled(40_000), &mut |s| b.out.push(s))
            .unwrap(),
        15 => b.dispatch(40_000, "next", secs(8)),
        16 => b.reply("<listen/>Three.", secs(9)),
        17 => b.played("r7-2", secs(10)),
        18 => b.reference(block(1_000, 256, true)),
        19 => b.reference(block(1_256, 5_000, false)),
        20 => {
            b.time(secs(20));
        }
        _ => unreachable!("the script has {SCRIPT_STEPS} steps"),
    }
}

/// Saved after every step of the script and restored into a ledger built
/// fresh, the ledger says what the original says for the rest of it, and
/// saves again to the first save's bytes.
#[test]
fn a_restored_ledger_continues_exactly_as_the_saved_one() {
    let mut whole = Bench::new();
    for step in 0..SCRIPT_STEPS {
        script_step(&mut whole, step);
    }
    let all = whole.said();
    assert_eq!(
        says_level(&all)[..2],
        [Some(level()); 2],
        "the first turn's level rides its says"
    );
    assert!(all.contains(&listen(
        "r7-2",
        Some(address(REFERENCE, REFERENCE_EPOCH, 1_000, 1_256))
    )));
    assert!(
        all.iter()
            .any(|s| matches!(s, Said::Dispatch { body: b, .. }
            if *b != body("r7-2", "next", None) && *b != body("r7-1", "hello", None))),
        "the second dispatch carries the estimate: {all:?}"
    );

    for cut in 0..=SCRIPT_STEPS {
        let mut original = Bench::new();
        for step in 0..cut {
            script_step(&mut original, step);
        }
        original.said();
        let bytes = saved_bytes(&original.ledger);
        let mut restored = Bench::new();
        let mut take = saved::Take::new(&bytes);
        restored.ledger.restore(&mut take).unwrap();
        take.finish().unwrap();
        assert_eq!(
            saved_bytes(&restored.ledger),
            bytes,
            "a second save at {cut}"
        );
        for step in cut..SCRIPT_STEPS {
            script_step(&mut original, step);
            script_step(&mut restored, step);
        }
        assert_eq!(original.said(), restored.said(), "cut at {cut}");
    }
}

/// A wrong mark, bytes that end early, a turn that settled more than it
/// asked, a running play it never asked, an answer of no kind and a level
/// that is not finite are each
/// refused, consume nothing, and leave a ledger that continues as if not
/// asked.
#[test]
fn a_refused_restore_changes_nothing() {
    let cut = 7;
    let mut reference = Bench::new();
    for step in 0..cut {
        script_step(&mut reference, step);
    }
    reference.said();
    let mut expected = reference.clone();
    for step in cut..SCRIPT_STEPS {
        script_step(&mut expected, step);
    }
    let expected = expected.said();

    let good = saved_bytes(&reference.ledger);
    let mut wrong_mark = good.clone();
    wrong_mark[0] ^= 1;
    let short = good[..good.len() - 1].to_vec();
    let altered = |alter: &dyn Fn(&mut Turn)| {
        let mut ledger = reference.ledger.clone();
        alter(ledger.open.as_mut().expect("a turn is open"));
        saved_bytes(&ledger)
    };
    let oversettled = altered(&|turn| turn.settled = 3);
    let unasked = altered(&|turn| turn.running = Some(2));
    let unmeasured = altered(&|turn| {
        turn.level = Some(Level {
            speech_dbfs: Some(f32::NAN),
            ..level()
        })
    });
    // Two answers whose bytes differ only in their tag, which is then set
    // past the last kind.
    let capped = altered(&|turn| turn.phase = Phase::Answered(Answer::Capped));
    let untranscribed = altered(&|turn| turn.phase = Phase::Answered(Answer::Untranscribed));
    let tag_at = (0..capped.len())
        .filter(|&i| capped[i] != untranscribed[i])
        .collect::<Vec<_>>();
    assert_eq!(tag_at.len(), 1, "the answers differ in their tag alone");
    let mut no_answer = capped.clone();
    no_answer[tag_at[0]] = 7;

    let cases: [(&[u8], saved::Refused); 6] = [
        (
            &wrong_mark,
            saved::Refused::Mark {
                expected: saving::LEDGER_MARK,
                found: saving::LEDGER_MARK ^ 1,
            },
        ),
        (&short, saved::Refused::Short { wanted: 1, left: 0 }),
        (
            &oversettled,
            saved::Refused::Value {
                what: "plays settled",
            },
        ),
        (
            &unasked,
            saved::Refused::Value {
                what: "play running",
            },
        ),
        (&no_answer, saved::Refused::Value { what: "answer" }),
        (&unmeasured, saved::Refused::Value { what: "level" }),
    ];
    let mut bench = reference.clone();
    for (bytes, refused) in cases {
        let mut take = saved::Take::new(bytes);
        assert_eq!(bench.ledger.restore(&mut take), Err(refused));
        assert_eq!(take.left(), bytes.len(), "nothing consumed");
        assert_eq!(saved_bytes(&bench.ledger), good);
    }
    for step in cut..SCRIPT_STEPS {
        script_step(&mut bench, step);
    }
    assert_eq!(bench.said(), expected);
}
