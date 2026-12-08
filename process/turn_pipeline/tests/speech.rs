//! Speech over a reply on the real scorers: the committed command, with no
//! wake phrase, laid on the microphones while the reference sounds a turn's
//! reply, under Barge's speech rule as the settings and a reply's
//! `<barge/>` mark select it.
//!
//! **Clocks.** Every frame index here is of the capture's clock,
//! [`turn_script::CLOCK`], in the epoch the test last stated; every reading
//! is a [`std::time::Duration`] the test keeps from zero.

use announcements::Owner;
use brain_codec::{BargeSpeech, TurnRef};
use brain_link::Purpose;
use transcript::{Confidence, Failure, FailureKind, Transcript};
use transcript_gate::{Decision, Provenance, Reason, Verdict};
use turn_pipeline::{BuildError, Config, Laxer, Pipeline};
use turn_script::{
    BEAMS, EPOCH, Mode, ROUTE, Rec, Run, Taken, config, first, least, models, reply, s, spec,
    spoken, started,
};
use utterance_capture::Opening;

/// A reply that does not say the wake phrase.
const NOON: &str = "It is noon, and the weather is fine all afternoon.";

/// Frames after the next one handed at which the command starts over a reply.
const INTO: usize = 4_000;

/// [`config`] under `wake`, every reply that carries no mark governed by
/// `unmarked`, with the least sustain capture's onset allows: its
/// threshold, 0.5, over its length, three 512-frame chunks.
fn speech(unmarked: BargeSpeech) -> Config<'static> {
    let mut c = config(Mode::Wake);
    c.speech = barge::Speech {
        unmarked,
        sustain: barge::Sustain {
            threshold: c.capture.onset,
            frames: c.capture.onset_frames,
        },
    };
    c
}

/// A run of `config` whose first turn is dispatched; its reply is not yet
/// taken.
fn dispatched(config: Config<'static>) -> Run {
    let mut run = Run::with(config);
    run.dispatch();
    run
}

/// The open turn's publish answered and its reply, `body` after the reply
/// marker, taken: what was said. Nothing is started.
fn replied(run: &mut Run, body: &str) -> usize {
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn.clone(),
        },
        outcome: Ok(()),
    });
    let from = run.said.len();
    run.taken(Taken::BusEvent(reply(format!(
        "<reply to=\"{turn}\"/>{body}"
    ))));
    from
}

/// The command laid on the microphones [`INTO`] frames on, the reference
/// sounding from now until well after it.
fn spoken_over(run: &mut Run) {
    let command = oww_test_data::command_s16();
    run.say(INTO, command);
    run.sound(INTO + command.len() + 8_000);
}

/// Whether `r` is a cut by speech of `turn`'s reply.
fn speech_cut(r: &Rec, turn: &TurnRef) -> bool {
    matches!(
        r,
        Rec::Barge { owner: Owner::Turn(t), spared: None, speech: Some(_), .. } if t == turn
    )
}

/// Whether `r` is any message of Barge's of a run of speech.
fn by_speech(r: &Rec) -> bool {
    matches!(
        r,
        Rec::Barge {
            speech: Some(_),
            ..
        }
    )
}

/// The command spoken over the reply and fed through until it is long
/// settled: what was said from the start of the speech.
fn spoken_and_fed(run: &mut Run) -> usize {
    let from = run.said.len();
    spoken_over(run);
    run.feed(INTO + oww_test_data::command_s16().len() + 40_000);
    from
}

#[test]
fn speech_over_a_reply_under_cut_cuts_it_and_is_dispatched_as_a_barge() {
    let mut run = dispatched(speech(BargeSpeech::Cut));
    let first_turn = run.turn();
    replied(&mut run, NOON);
    run.voice(started(1));
    let from = run.said.len();
    spoken_over(&mut run);
    let at = run.until(|r| speech_cut(r, &first_turn));
    let said = &run.said;
    // The watch's probabilities come before the cut, on the turn's channel.
    let Rec::Barge {
        address,
        speech: Some(ear),
        ..
    } = &said[at]
    else {
        unreachable!()
    };
    assert_eq!((address.stream, address.epoch), (BEAMS, EPOCH));
    assert_eq!((ear.stream, ear.route.as_str()), (BEAMS, ROUTE));
    let utterance = said
        .iter()
        .find_map(|r| match r.turn() {
            Some(turn_ledger::Said::Started { utterance, .. }) => Some(*utterance),
            _ => None,
        })
        .unwrap();
    assert_eq!(ear.channel, utterance.body.channel);
    assert!(matches!(&said[at - 1], Rec::Speech(p) if p.address.span.end() == address.span.end()));
    assert!(
        address.span.end() - address.span.start() >= 1_536,
        "{address:?}"
    );
    assert!(said[from..at].iter().any(|r| matches!(r, Rec::Speech(_))));
    // Asked of whatever plays, told to the ledger, then a window the barge
    // opened, from before the run.
    assert!(matches!(&said[at + 1], Rec::Cut(Owner::Turn(t)) if *t == first_turn));
    let interrupted = first(
        said,
        at,
        |r| matches!(r.turn(), Some(turn_ledger::Said::Interrupted { turn }) if *turn == first_turn),
    );
    let opened = first(said, interrupted, |r| {
        matches!(r.capture(), Some(utterance_capture::Said::Opened(_)))
    });
    let Some(utterance_capture::Said::Opened(window)) = said[opened].capture() else {
        unreachable!()
    };
    assert_eq!(window.body.opening, Opening::Barge);
    assert_eq!(window.body.channel, ear.channel);
    assert!(window.span.start() < address.span.start(), "{window:?}");
    // Heard, lent, and dispatched under the barge's provenance with what was
    // heard of the cut reply.
    run.until(Rec::is_transcribe);
    let lent = run.lent();
    assert_eq!(lent.body.opening, Opening::Barge);
    assert_eq!(lent.body.over_playback, Some(true));
    assert_eq!(run.hint(), None, "a barge's utterance has no phrase");
    let decided = run.said.len();
    run.now += s(1);
    run.transcript("stop");
    run.decided();
    let said = &run.said[decided..];
    assert!(said.iter().any(|r| matches!(
        r,
        Rec::Gate(d) if d.body.provenance == Provenance::Barge && d.body.verdict == Verdict::Dispatch
    )));
    let dispatched = bodies(said);
    let [body] = &dispatched[..] else {
        panic!("{dispatched:?}");
    };
    assert!(body.contains(r#""via":"barge""#), "{body}");
    assert!(
        body.contains(&format!(r#""interrupted":{{"utterance":"{first_turn}""#)),
        "{body}"
    );
    assert!(!body.contains(r#""barge":"#), "{body}");
    assert_eq!(
        run.said.iter().filter(|r| matches!(r, Rec::Cut(_))).count(),
        1
    );
}

/// Frames the reply sounds over the room, in whole blocks, before the command
/// is laid over it in [`a_barge_reads_the_room_from_before_the_reply`].
const LEAD: usize = 38 * turn_script::BLOCK;

#[test]
fn a_barge_reads_the_room_from_before_the_reply() {
    // The room sounds before the first turn's wake. The reply then sounds on
    // the reference, and is heard in the microphones louder than the room,
    // for `LEAD` frames before anyone speaks, and on under the command that
    // cuts it.
    let room = 100;
    let reply_heard = 2_000;
    let config = speech(BargeSpeech::Cut);
    let reading = config.room.block_frames;
    let mut run = Run::with(config);
    run.room(0, turn_script::BEFORE, room);
    run.dispatch();
    let first_turn = run.turn();
    replied(&mut run, NOON);
    run.voice(started(1));
    let voiced = run.said.len();
    let command = oww_test_data::command_s16();
    let sounding = LEAD + command.len() + 8_000;
    let reply_start = run.next;
    run.room(0, sounding, reply_heard);
    run.sound(sounding);
    run.feed(LEAD);
    assert!(
        !run.said[voiced..].iter().any(by_speech),
        "{:?}",
        &run.said[voiced..]
    );
    run.say(0, command);
    run.until(|r| speech_cut(r, &first_turn));
    run.until(Rec::is_transcribe);
    let utterance = run.lent();
    assert_eq!(utterance.body.opening, Opening::Barge);
    let from = run.said.len();
    run.now += s(1);
    run.transcript("stop");
    run.decided();
    let said = &run.said[from..];
    let levels: Vec<_> = said.iter().filter_map(Rec::level).collect();
    let [(address, level)] = levels[..] else {
        panic!("one level: {said:?}");
    };
    assert_eq!(*address, utterance.address);
    // Every played-over reading is the reply's: nothing else sounds on the
    // reference in this run.
    assert!(level.room.playing > 0, "{level:?}");
    let ambient = level.ambient.expect("the room was heard");
    assert!(!ambient.carried, "{level:?}");
    // No reading of the reply is taken as room: the ambient's age runs from
    // its newest reading's end to the utterance's start, so that end lies
    // before the first reading wholly of the reply ends. Whole milliseconds
    // round the age down, which can only move that end later.
    let frames_per_ms = u64::from(turn_script::CLOCK.nominal_hz.get()) / 1_000;
    let newest_room_end =
        utterance.address.span.start() - u64::from(ambient.age_ms) * frames_per_ms;
    assert!(
        newest_room_end < reply_start + reading,
        "the ambient's newest reading ends at {newest_room_end}, the reply starts at {reply_start}: {level:?}"
    );
    assert!(
        (ambient.dbfs - turn_script::tone_dbfs(room)).abs() < 1.0,
        "{ambient:?} for a room at {} and a reply at {}",
        turn_script::tone_dbfs(room),
        turn_script::tone_dbfs(reply_heard)
    );
    let speech = level.speech_dbfs.expect("the speech was heard");
    assert!(speech > ambient.dbfs + 20.0, "{level:?}");
    let body = &bodies(said)[0];
    assert!(body.contains(r#""via":"barge""#), "{body}");
    assert!(body.contains(r#""level":{"speech_dbfs":"#), "{body}");
}

#[test]
fn a_dropped_reply_s_mark_changes_nothing() {
    let mut run = dispatched(speech(BargeSpeech::Off));
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn.clone(),
        },
        outcome: Ok(()),
    });
    // A reply to no open turn, marked `cut`, is dropped and its mark told to
    // nobody.
    let said = run.taken(Taken::BusEvent(reply(format!(
        r#"<reply to="{turn}x"/><barge speech="cut"/>{NOON}"#
    ))));
    assert!(
        said.iter()
            .any(|r| matches!(r.turn(), Some(turn_ledger::Said::Dropped { .. }))),
        "{said:?}"
    );
    assert!(
        said.iter().all(|r| !matches!(r, Rec::BargeMark(_))),
        "{said:?}"
    );
    let said = run.taken(Taken::BusEvent(reply(format!(
        "<reply to=\"{turn}\"/>{NOON}"
    ))));
    assert!(
        said.iter().all(|r| !matches!(r, Rec::BargeMark(_))),
        "{said:?}"
    );
    run.voice(started(1));
    let from = spoken_and_fed(&mut run);
    let said = &run.said[from..];
    assert!(
        said.iter()
            .all(|r| !matches!(r, Rec::Speech(_) | Rec::Cut(_)) && !by_speech(r)),
        "{said:?}"
    );
}

/// The dispatches' bodies in `said`, rendered.
fn bodies(said: &[Rec]) -> Vec<String> {
    said.iter()
        .filter_map(|r| match r.turn() {
            Some(turn_ledger::Said::Dispatch { body, .. }) => Some(body.render()),
            _ => None,
        })
        .collect()
}

#[test]
fn speech_over_a_reply_under_off_is_not_scored_and_cuts_nothing() {
    let mut run = dispatched(speech(BargeSpeech::Off));
    replied(&mut run, NOON);
    run.voice(started(1));
    let from = spoken_and_fed(&mut run);
    let said = &run.said[from..];
    assert!(
        said.iter()
            .all(|r| !matches!(r, Rec::Speech(_) | Rec::Cut(_)) && !by_speech(r)),
        "{said:?}"
    );
}

#[test]
fn speech_with_no_reply_in_progress_under_cut_is_not_scored_and_opens_nothing() {
    let mut run = dispatched(speech(BargeSpeech::Cut));
    replied(&mut run, NOON);
    run.voice(started(1));
    run.sound(3_200);
    run.feed(3_200);
    run.voice(turn_ledger::Voice::Played);
    run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Ended { .. })));
    let from = spoken_and_fed(&mut run);
    let said = &run.said[from..];
    assert!(
        said.iter()
            .all(|r| !matches!(r, Rec::Speech(_) | Rec::Cut(_))
                && !by_speech(r)
                && r.capture().is_none()),
        "{said:?}"
    );
}

/// A run of `config` whose first turn's reply, NOON, is started and the
/// command spoken over it, until the utterance that cut it is lent: the run
/// and the cut turn.
fn cut_by_speech(config: Config<'static>) -> (Run, TurnRef) {
    let mut run = dispatched(config);
    let turn = run.turn();
    replied(&mut run, NOON);
    run.voice(started(1));
    spoken_over(&mut run);
    run.until(|r| speech_cut(r, &turn));
    run.until(Rec::is_transcribe);
    (run, turn)
}

#[test]
fn a_declined_barge_starts_no_turn_says_the_estimate_alone_and_gives_capture_the_wait_back() {
    let failure = Failure {
        kind: FailureKind::Unreachable,
        detail: "connection refused".to_owned(),
    };
    let unsure = Transcript {
        text: "stop".to_owned(),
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
        // A failed wake would be noticed; a failed barge is declined.
        let mut c = speech(BargeSpeech::Cut);
        c.gate.notice_failed_wake = true;
        let (mut run, turn) = cut_by_speech(c);
        // The play is told cut, and the turn ends once the reference is
        // quiet.
        run.voice(turn_ledger::Voice::Cut);
        let ended = |r: &Rec| matches!(r.turn(), Some(turn_ledger::Said::Ended { turn: t, .. }) if *t == turn);
        if !run.said.iter().any(ended) {
            run.until(ended);
        }
        let utterance = run.lent().address;
        run.now += s(1);
        run.taken(Taken::Transcript { utterance, heard });
        let said = run.decided();
        let Some(Rec::Gate(decision)) = said.iter().find(|r| matches!(r, Rec::Gate(_))) else {
            panic!("{said:?}")
        };
        assert_eq!(
            decision.body,
            Decision {
                provenance: Provenance::Barge,
                verdict: Verdict::Decline(reason),
            }
        );
        assert!(
            !said.iter().any(|r| matches!(
                r.turn(),
                Some(turn_ledger::Said::Started { .. } | turn_ledger::Said::Say { .. })
            )),
            "no turn: {said:?}"
        );
        assert!(
            said.iter().any(|r| matches!(
                r.turn(),
                Some(turn_ledger::Said::Interruption { body, .. }) if body.interrupted.turn == turn
            )),
            "{said:?}"
        );
        assert!(
            said.iter().any(|r| matches!(
                r.capture(),
                Some(utterance_capture::Said::Opened(m))
                    if m.body.restores == Some(utterance.span) && m.body.opening == Opening::Barge
            )),
            "{said:?}"
        );
    }
}

/// The record from `from` on: the turn's segment, then what Barge said of
/// its mark, then the speech asked.
fn marked_before_its_speech(said: &[Rec], turn: &TurnRef, speech: BargeSpeech) {
    let segment = first(said, 0, |r| {
        matches!(r.turn(), Some(turn_ledger::Said::Segment { .. }))
    });
    let mark = first(said, segment, |r| matches!(r, Rec::BargeMark(_)));
    let Rec::BargeMark(marked) = &said[mark] else {
        unreachable!()
    };
    assert_eq!(
        *marked,
        barge::Marked::Set {
            owner: Owner::Turn(turn.clone()),
            speech,
        }
    );
    first(said, mark, |r| r.say().is_some());
}

#[test]
fn a_reply_marked_cut_under_off_is_cut_and_the_unmarked_reply_after_it_is_not() {
    let mut run = dispatched(speech(BargeSpeech::Off));
    let turn = run.turn();
    let from = replied(&mut run, &format!(r#"<barge speech="cut"/>{NOON}"#));
    marked_before_its_speech(&run.said[from..], &turn, BargeSpeech::Cut);
    run.voice(started(1));
    spoken_over(&mut run);
    run.until(|r| speech_cut(r, &turn));
    run.until(Rec::is_transcribe);
    run.now += s(1);
    run.transcript("stop");
    run.decided();
    let next = run.turn();
    assert_ne!(next, turn);
    replied(&mut run, NOON);
    run.voice(started(1));
    let from = spoken_and_fed(&mut run);
    let said = &run.said[from..];
    assert!(
        said.iter()
            .all(|r| !matches!(r, Rec::Speech(_) | Rec::Cut(_)) && !by_speech(r)),
        "{said:?}"
    );
}

#[test]
fn a_reply_marked_off_under_cut_is_not_cut_and_the_unmarked_reply_after_it_is() {
    let mut run = dispatched(speech(BargeSpeech::Cut));
    let turn = run.turn();
    let from = replied(&mut run, &format!(r#"<barge speech="off"/>{NOON}"#));
    marked_before_its_speech(&run.said[from..], &turn, BargeSpeech::Off);
    run.voice(started(1));
    let from = spoken_and_fed(&mut run);
    let said = &run.said[from..];
    assert!(
        said.iter()
            .all(|r| !matches!(r, Rec::Speech(_) | Rec::Cut(_)) && !by_speech(r)),
        "{said:?}"
    );
    run.voice(turn_ledger::Voice::Played);
    run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Ended { .. })));
    run.dispatch();
    let next = run.turn();
    assert_ne!(next, turn);
    replied(&mut run, NOON);
    run.voice(started(1));
    spoken_over(&mut run);
    run.until(|r| speech_cut(r, &next));
}

/// A run under `off` whose first turn's reply has two segments, `first`
/// before its first and `second` before its second, the first started: the
/// run and the turn. The second is taken by [`second_segment`].
fn two_segments(first: &str) -> (Run, TurnRef) {
    let mut run = dispatched(speech(BargeSpeech::Off));
    let turn = run.turn();
    replied(&mut run, &format!("{first}<continued/>It is noon."));
    run.voice(started(1));
    (run, turn)
}

/// The first segment played whole over 3 200 frames of the reference, and
/// the second taken, `second` before its text, and started.
fn second_segment(run: &mut Run, second: &str) {
    run.sound(3_200);
    run.feed(3_200);
    run.voice(turn_ledger::Voice::Played);
    let turn = run.turn();
    run.taken(Taken::BusEvent(reply(format!(
        "<reply to=\"{turn}\"/>{second}The weather is fine all afternoon."
    ))));
    run.voice(started(2));
}

#[test]
fn a_mark_in_the_first_segment_governs_the_second_unmarked() {
    let (mut run, turn) = two_segments(r#"<barge speech="cut"/>"#);
    second_segment(&mut run, "");
    spoken_over(&mut run);
    run.until(|r| speech_cut(r, &turn));
}

#[test]
fn a_mark_in_the_second_segment_alone_governs_from_the_second() {
    let (mut run, turn) = two_segments("");
    let from = spoken_and_fed(&mut run);
    assert!(
        run.said[from..]
            .iter()
            .all(|r| !matches!(r, Rec::Speech(_)) && !by_speech(r)),
        "{:?}",
        &run.said[from..]
    );
    second_segment(&mut run, r#"<barge speech="cut"/>"#);
    spoken_over(&mut run);
    run.until(|r| speech_cut(r, &turn));
}

#[test]
fn a_second_segment_marked_off_ends_the_watch_the_first_began() {
    let (mut run, _) = two_segments(r#"<barge speech="cut"/>"#);
    run.feed(3_200);
    assert!(run.said.iter().any(|r| matches!(r, Rec::Speech(_))));
    second_segment(&mut run, r#"<barge speech="off"/>"#);
    let from = spoken_and_fed(&mut run);
    let said = &run.said[from..];
    assert!(
        said.iter()
            .all(|r| !matches!(r, Rec::Speech(_) | Rec::Cut(_)) && !by_speech(r)),
        "{said:?}"
    );
}

#[test]
fn speech_over_an_announcement_under_cut_cuts_nothing() {
    let mut run = turn_script::heard_and_answered(speech(BargeSpeech::Cut), NOON);
    run.announce(NOON);
    run.now += s(1);
    run.taken(Taken::Time);
    let id = run.announcement();
    run.voice_of(Owner::Announcement(id), started(1));
    let from = spoken_and_fed(&mut run);
    let said = &run.said[from..];
    assert!(
        said.iter()
            .all(|r| !matches!(r, Rec::Speech(_) | Rec::Cut(_)) && !by_speech(r)),
        "{said:?}"
    );
}

#[test]
fn a_listen_window_after_a_watched_reply_opens_as_before() {
    let mut run = dispatched(speech(BargeSpeech::Cut));
    replied(&mut run, "Anything else?<listen/>");
    run.voice(started(1));
    run.sound(3_200);
    run.feed(3_200);
    // The watch scored the reply's silence and cut nothing.
    assert!(run.said.iter().any(|r| matches!(r, Rec::Speech(_))));
    run.voice(turn_ledger::Voice::Played);
    let from = run.said.len();
    let at = run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Opened(_))));
    let Some(utterance_capture::Said::Opened(window)) = run.said[at].capture() else {
        unreachable!()
    };
    assert_eq!(window.body.opening, Opening::Listen);
    assert!(
        run.said[from..].iter().all(|r| !by_speech(r)),
        "{:?}",
        &run.said[from..]
    );
    // The window's probabilities are read from its own start.
    run.feed(3_200);
    let read = run.said[at..]
        .iter()
        .find_map(|r| match r {
            Rec::Speech(p) => Some(p.address.span.start()),
            _ => None,
        })
        .unwrap();
    assert!(read < window.span.start(), "{read} {window:?}");
}

#[test]
fn a_build_refuses_a_sustain_laxer_than_the_onset_on_each_axis_and_cut_under_mute() {
    let refused = |c: Config<'static>| match Pipeline::new(c, spec(), models()) {
        Err(e) => e,
        Ok(_) => panic!("built"),
    };
    let mut c = speech(BargeSpeech::Off);
    c.speech.sustain.threshold = c.capture.onset - 0.01;
    assert!(matches!(
        refused(c),
        BuildError::Sustain(Laxer::Threshold { .. })
    ));
    let mut c = speech(BargeSpeech::Off);
    c.speech.sustain.frames = c.capture.onset_frames - 1;
    assert!(matches!(
        refused(c),
        BuildError::Sustain(Laxer::Frames { .. })
    ));
    let mut c = config(Mode::Mute);
    c.speech.unmarked = BargeSpeech::Cut;
    assert!(matches!(
        refused(c),
        BuildError::Speech(barge::InvalidSpeech::Deaf)
    ));
    let mut c = config(Mode::Wake);
    c.speech.sustain = barge::Sustain::PORTED;
    Pipeline::new(c, spec(), models()).unwrap();
}

#[test]
fn a_retention_below_a_barge_s_window_s_reach_is_refused() {
    // A sustain long enough that a barge's window reaches back further than
    // a grant's.
    let mut c = turn_script::configured(1_000_000, Mode::Wake);
    let wake = least(&c);
    // The whole least retention is more than a grant's window reaches.
    c.speech.sustain.frames = wake;
    let longest = least(&c);
    assert!(longest > wake, "{longest} {wake}");
    c.front.retain_frames = longest as usize - 1;
    let Err(BuildError::Retention { least: said, .. }) = Pipeline::new(c.clone(), spec(), models())
    else {
        panic!("taken")
    };
    assert_eq!(said, longest);
    c.front.retain_frames = longest as usize;
    let pipeline = Pipeline::new(c, spec(), models()).unwrap();
    assert_eq!(pipeline.least_retain_frames(), longest);
}
