//! [`turn_front_end::replay`] on scripted turns: a run's blocks and gaps
//! written as a recording and its messages as a turn record, then both read
//! back through a fresh pipeline, or one restored from a checkpoint the run
//! saved, whose record is compared with the run's line for line without
//! `ts_ms`.
//!
//! **Clocks.** The run's indices are of `turn_script`'s capture clock in the
//! recording's epoch, which the run is told in place of `turn_script`'s own;
//! the run through two epochs then tells it `turn_script`'s next epoch, whose
//! indices count again from 0 and whose recording states that epoch. Its
//! readings are the [`Duration`]s it keeps from zero.

use std::cell::RefCell;
use std::io::{self, Write};
use std::rc::Rc;

use aec_beams_front_end::replay::{EndKind, Recorded, ReplayEnd};
use announcements::Owner;
use audio_input::DropCause;
use brenn_stage::{ClockId, EpochId, StreamKey};
use bus::End;
use event_lines::Lines;
use line_series::{Limits, LineSeries, Name};
use recorded_series::{Capture, Shared, walk_of, without_ts};
use serde_json::{Value, json};
use turn_front_end::{Record, replay};
use turn_lines::CHECKPOINT_EVENT;
use turn_lines::{Checkpoint, Detail, Started};
use turn_pipeline::Pipeline;
use turn_script::{
    AUDIBLE_WAIT, BEFORE, BLOCK, CAPTURED, CLOCK, Mode, NEXT_EPOCH, Rec, Run, Taken, recording_of,
    s,
};

/// The recording's epoch, which every run here is told.
const EPOCH: EpochId = EpochId(recorded_series::EPOCH);

/// The header of a record of the recording [`recorded_series`] writes.
fn header(detail: Detail) -> Started {
    turn_script::recorded_header(detail, "t", 5_000_000)
}

/// The records a [`Live`] run writes its messages into, in turn.
type Records = Rc<RefCell<Vec<Record<Box<dyn Write>>>>>;

/// `header` started on `to`.
fn record_on(to: impl Write + 'static, header: &Started) -> Record<Box<dyn Write>> {
    Record::start(Lines::new("test", Box::new(to) as Box<dyn Write>), header).unwrap()
}

/// A run in the recording's epoch whose messages are written into a record
/// of each detail, and into any record added to `records`.
struct Live {
    run: Run,
    everything: Shared,
    decisions: Shared,
    records: Records,
}

impl Live {
    fn new(mode: Mode) -> Live {
        Live::built(turn_script::config(mode), turn_script::models())
    }

    /// A run of `config` and `models`, written as [`Live::new`] writes one.
    fn built(config: turn_pipeline::Config<'static>, models: turn_pipeline::Models) -> Live {
        let everything = Shared::default();
        let decisions = Shared::default();
        let records: Records = Rc::new(RefCell::new(vec![
            record_on(everything.clone(), &header(Detail::Everything)),
            record_on(decisions.clone(), &header(Detail::Decisions)),
        ]));
        let tee = records.clone();
        let run = Run::built_in(
            config,
            models,
            EPOCH,
            Some(Box::new(move |said| {
                for record in tee.borrow_mut().iter_mut() {
                    record.said(said);
                }
            })),
        );
        Live {
            run,
            everything,
            decisions,
            records,
        }
    }

    /// The run's blocks and gaps, as a recording's files.
    fn recording(&self) -> Vec<(String, Vec<u8>)> {
        self.recording_with(self.run.calls.len(), |_| false)
    }

    /// The run's first `upto` calls, as a recording's files, rolled before
    /// each call `roll_before` names by its position.
    fn recording_with(
        &self,
        upto: usize,
        roll_before: impl Fn(usize) -> bool,
    ) -> Vec<(String, Vec<u8>)> {
        recording_of(capture(), &self.run.calls[..upto], |i, capture| {
            if roll_before(i) {
                capture.roll();
            }
        })
    }

    /// The record of `detail`, as lines.
    fn record(&self, detail: Detail) -> Vec<String> {
        let shared = match detail {
            Detail::Everything => &self.everything,
            Detail::Decisions => &self.decisions,
        };
        lines_of(shared)
    }
}

/// The lines written to `shared`.
fn lines_of(shared: &Shared) -> Vec<String> {
    shared.lines().iter().map(Value::to_string).collect()
}

/// A capture of the recording [`header`] names, in blocks of
/// `turn_script`'s.
fn capture() -> Capture {
    Capture::with_block(&recorded_series::ROLES, BLOCK as u64)
}

/// What a replay gave: its end, its own lines and its record.
struct Replayed {
    end: ReplayEnd,
    out: Vec<Value>,
    record: Vec<Value>,
}

/// `files` replayed with the record `record` through a pipeline of
/// `turn_script`'s configuration under [`Mode::Wake`] and the header's tag,
/// its record of `detail`.
fn replayed(
    files: &[(String, Vec<u8>)],
    record: impl IntoIterator<Item = io::Result<String>, IntoIter: Send + 'static>,
    detail: Detail,
) -> Replayed {
    replayed_tagged(files, record, detail, None, Mode::Wake)
}

/// [`replayed`] under `mode`, the pipeline's ledger tagged `tag` where one
/// is given in place of the header's.
fn replayed_tagged(
    files: &[(String, Vec<u8>)],
    record: impl IntoIterator<Item = io::Result<String>, IntoIter: Send + 'static>,
    detail: Detail,
    tag: Option<&str>,
    mode: Mode,
) -> Replayed {
    let out = Shared::default();
    let lines = Shared::default();
    let given = lines.clone();
    let end = replay(
        walk_of(files),
        record.into_iter(),
        None,
        &mut Lines::new("test", out.clone()),
        |recorded, header| {
            let mut config = turn_script::config(mode);
            config.ledger.tag = tag.map_or_else(|| header.turn_tag.clone(), str::to_owned);
            let pipeline = Pipeline::new(config, recorded.spec, turn_script::models())
                .map_err(|e| e.to_string())?;
            Ok((pipeline, Lines::new("test", given), detail))
        },
    );
    Replayed {
        end,
        out: out.lines(),
        record: lines.lines(),
    }
}

/// [`replayed`] with `record`'s lines, each read without error.
fn replayed_lines(files: &[(String, Vec<u8>)], record: Vec<String>, detail: Detail) -> Replayed {
    replayed(files, record.into_iter().map(Ok), detail)
}

/// `lines` without their `ts_ms`.
fn bare(lines: &[Value]) -> Vec<Value> {
    lines.iter().map(without_ts).collect()
}

/// `lines` parsed.
fn parsed(lines: &[String]) -> Vec<Value> {
    lines
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn event_of(line: &Value) -> &str {
    line["event"].as_str().expect("an event line")
}

/// The replay ran to the recording's end, whole, with nothing refused.
fn assert_whole(end: &ReplayEnd) {
    match end {
        ReplayEnd::Ended(ended) => {
            assert_eq!(ended.end, EndKind::RecordingEnd, "{ended:?}");
            assert!(ended.whole(), "{ended:?}");
        }
        other => panic!("{other:?}"),
    }
}

/// The `turn_input` lines of `record`, in order.
fn inputs(record: &[Value]) -> Vec<&Value> {
    record
        .iter()
        .filter(|l| event_of(l) == turn_lines::INPUT_EVENT)
        .collect()
}

/// The replay was refused part-way, or at the recording's end: its detail.
fn assert_refused(end: &ReplayEnd) -> &str {
    match end {
        ReplayEnd::Ended(ended) => {
            assert_eq!(ended.end, EndKind::Refused, "{ended:?}");
            assert!(!ended.whole(), "{ended:?}");
            ended.detail.as_deref().expect("a refusal states its text")
        }
        other => panic!("{other:?}"),
    }
}

/// The publish of the turn the run last started, accepted.
fn published(run: &Run) -> Taken {
    Taken::Published {
        purpose: brain_link::Purpose::Utterance {
            route: turn_script::ROUTE.to_owned(),
            turn: run.turn(),
        },
        outcome: Ok(()),
    }
}

/// A whole turn, with the bus attached before the first block and ended
/// after the last: the room's sound, wake, utterance, transcript, its level,
/// dispatch, the publish's outcome, a reply, a say, the play's fate, the
/// horizon, the end. The index the run stands at after the last block.
fn whole_turn(run: &mut Run) -> u64 {
    run.now = s(1);
    run.attached();
    run.room(0, turn_script::BEFORE, 100);
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    run.now = s(2);
    run.transcript("what time is it");
    run.decided();
    let turn = run.turn();
    run.taken(published(run));
    run.taken(Taken::BusEvent(turn_script::reply(format!(
        "<reply to=\"{turn}\"/>It is noon."
    ))));
    run.voice(turn_script::started(1));
    run.sound(3_200);
    run.feed(3_200);
    run.now = s(3);
    run.voice(turn_ledger::Voice::Played);
    run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Ended { .. })));
    run.now = s(4);
    run.taken(Taken::BusEnded(End::Closed));
    run.next
}

#[test]
fn a_whole_turn_and_inputs_before_the_first_block_and_after_the_last_replay_as_recorded() {
    let mut live = Live::new(Mode::Wake);
    let last = whole_turn(&mut live.run);

    let files = live.recording();
    for detail in [Detail::Everything, Detail::Decisions] {
        let record = live.record(detail);
        let wrote = parsed(&record);
        let replay = replayed_lines(&files, record, detail);
        assert_whole(&replay.end);
        assert_eq!(bare(&replay.record), bare(&wrote), "{detail:?}");

        let inputs = inputs(&wrote);
        assert_eq!(inputs.first().unwrap()["at_frame"], Value::Null);
        assert_eq!(inputs.last().unwrap()["at_frame"], last);
        assert_eq!(inputs.last().unwrap()["input"]["kind"], "bus_ended");
        let reached: Vec<&str> = wrote.iter().map(event_of).collect();
        for want in [
            "turn_level",
            "turn_started",
            "turn_say",
            "turn_horizon",
            "turn_ended",
            "brenn_ended",
        ] {
            assert!(reached.contains(&want), "{want}: {reached:?}");
        }
        let level = wrote.iter().find(|l| event_of(l) == "turn_level").unwrap();
        assert!(level["ambient"]["dbfs"].is_f64(), "{level}");

        // The replay's own lines name the record it replayed.
        let started: Vec<&Value> = replay
            .out
            .iter()
            .filter(|l| event_of(l) == "turn_replay_started")
            .collect();
        assert_eq!(started.len(), 1);
        assert_eq!(started[0]["record_id"], recorded_series::ID);
        assert_eq!(started[0]["turn_tag"], "t");
        assert_eq!(started[0]["now_origin_mono_us"], 5_000_000);
        assert_eq!(started[0]["detail"], serde_json::to_value(detail).unwrap());
    }
}

#[test]
fn a_forgone_request_its_stale_answer_and_a_transcript_in_hand_replay_as_recorded() {
    let mut live = Live::new(Mode::Wake);
    let run = &mut live.run;
    run.now = s(1);
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    let forgone = run.lent().address;
    // Said again after a pause between the release and the continuation:
    // the first utterance withdrawn, its request forgone, the longer lent.
    run.say(2_000, oww_test_data::command_s16());
    run.until(|r| matches!(r, Rec::Forgo(a) if *a == forgone));
    run.until(Rec::is_transcribe);
    run.now = s(2);
    run.taken(Taken::Transcript {
        utterance: forgone,
        heard: Ok(turn_script::spoken("what time")),
    });
    // The longer one's transcript in hand, then the command said again:
    // the transcript held is dropped and the longest lent.
    run.now = s(3);
    run.transcript("what time");
    run.say(2_000, oww_test_data::command_s16());
    run.until(Rec::is_transcribe);
    // Its transcript in hand, and decided on at the reading after the
    // settling.
    run.now = s(4);
    run.transcript("what time is it");
    run.decided();
    run.feed(BLOCK);

    let files = live.recording();
    for detail in [Detail::Everything, Detail::Decisions] {
        let record = live.record(detail);
        let wrote = parsed(&record);
        let replay = replayed_lines(&files, record, detail);
        assert_whole(&replay.end);
        assert_eq!(bare(&replay.record), bare(&wrote), "{detail:?}");

        let reached: Vec<&str> = wrote.iter().map(event_of).collect();
        for want in [
            "transcribe_forgo_asked",
            "transcript_forgone",
            "transcript_stale",
            "transcript_in_hand",
            "transcript_dropped",
            "transcript_ready",
            "turn_started",
        ] {
            assert!(reached.contains(&want), "{want}: {reached:?}");
        }
    }
}

#[test]
fn a_declined_wake_and_its_retry_replay_as_recorded() {
    let mut live = Live::new(Mode::Wake);
    let run = &mut live.run;
    run.now = s(1);
    run.attached();
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    run.now = s(2);
    run.transcript("  ");
    run.decided();
    run.say(4_000, oww_test_data::command_s16());
    run.until(Rec::is_transcribe);
    run.now = s(3);
    run.transcript("what time is it");
    run.decided();
    run.taken(published(run));
    run.now = s(4);
    run.taken(Taken::BusEnded(End::Closed));

    let files = live.recording();
    for detail in [Detail::Everything, Detail::Decisions] {
        let record = live.record(detail);
        let wrote = parsed(&record);
        let given_back: Vec<&Value> = wrote
            .iter()
            .filter(|l| event_of(l) == "listen_opened" && !l["restored_start_frame"].is_null())
            .collect();
        assert_eq!(given_back.len(), 1, "{detail:?}");
        let verdicts: Vec<&Value> = wrote
            .iter()
            .filter(|l| event_of(l) == "transcript_gate")
            .map(|l| &l["verdict"])
            .collect();
        assert_eq!(
            verdicts,
            [&json!("decline"), &json!("dispatch")],
            "{detail:?}"
        );
        let replay = replayed_lines(&files, record, detail);
        assert_whole(&replay.end);
        assert_eq!(bare(&replay.record), bare(&wrote), "{detail:?}");
    }
}

#[test]
fn an_announcement_behind_a_turn_and_one_cut_by_a_wake_replay_as_recorded() {
    let mut live = Live::new(Mode::Wake);
    let run = &mut live.run;
    run.now = s(1);
    run.attached();
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    // Taken while the transcript is awaited: it waits behind the turn.
    run.announce("<volume hold=\"-12\"/>The timer is done.");
    run.now = s(2);
    run.transcript("what time is it");
    run.decided();
    let turn = run.turn();
    run.taken(published(run));
    run.taken(Taken::BusEvent(turn_script::reply(format!(
        "<reply to=\"{turn}\"/>It is noon."
    ))));
    run.voice(turn_script::started(1));
    run.sound(3_200);
    run.feed(3_200);
    run.now = s(3);
    run.voice(turn_ledger::Voice::Played);
    run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Ended { .. })));
    run.now = s(4);
    run.taken(Taken::Time);
    let behind = Owner::Announcement(run.announcement());
    run.voice_of(behind.clone(), turn_script::started(1));
    run.voice_of(behind, turn_ledger::Voice::Played);

    // Said with the device idle, then cut by a wake.
    run.announce("Dinner is ready, and it is getting cold.");
    run.now = s(5);
    run.taken(Taken::Time);
    let cut = Owner::Announcement(run.announcement());
    run.voice_of(cut.clone(), turn_script::started(1));
    run.phrase_and_command();
    run.until(|r| matches!(r, Rec::Barge { .. }));
    run.voice_of(cut, turn_ledger::Voice::Cut);
    run.now = s(6);
    run.taken(Taken::BusEnded(End::Closed));

    let files = live.recording();
    for detail in [Detail::Everything, Detail::Decisions] {
        let record = live.record(detail);
        let wrote = parsed(&record);
        let ended: Vec<&Value> = wrote
            .iter()
            .filter(|l| event_of(l) == "announcement_ended")
            .map(|l| &l["how"])
            .collect();
        assert_eq!(ended, [&json!("played"), &json!("cut")], "{detail:?}");
        let interrupted: Vec<&Value> = wrote
            .iter()
            .filter(|l| event_of(l) == "announcement_interrupted")
            .map(|l| &l["by"])
            .collect();
        assert_eq!(interrupted, [&json!("wake")], "{detail:?}");
        let voices: Vec<&Value> = inputs(&wrote)
            .into_iter()
            .filter(|l| l["input"]["kind"] == "voice" && !l["input"]["announcement"].is_null())
            .collect();
        assert_eq!(voices.len(), 4, "{detail:?}");
        // Each announcement's level as last heard, and the gain resolved
        // against it, which the replay writes again.
        let levels: Vec<&Value> = wrote
            .iter()
            .filter(|l| event_of(l) == "announcement_level")
            .map(|l| &l["announcement"])
            .collect();
        assert_eq!(levels, [&json!(1), &json!(2)], "{detail:?}");
        let gains = wrote
            .iter()
            .filter(|l| event_of(l) == "turn_gain" && !l["announcement"].is_null())
            .count();
        assert_eq!(gains, 2, "{detail:?}");

        let replay = replayed_lines(&files, record, detail);
        assert_whole(&replay.end);
        assert_eq!(bare(&replay.record), bare(&wrote), "{detail:?}");
    }
}

#[test]
fn an_announcement_that_listened_and_was_answered_replays_as_recorded() {
    let mut live = Live::new(Mode::Wake);
    let run = &mut live.run;
    run.now = s(1);
    run.heard_and_answered("It is noon.");
    run.announced_and_played("The timer is done. Set another?<listen/>");
    run.until(|r| matches!(r.announcements(), Some(announcements::Said::Listen { .. })));
    run.say(4_000, oww_test_data::command_s16());
    run.until(Rec::is_transcribe);
    run.now += s(1);
    run.transcript("set another one");
    run.decided();
    run.taken(published(run));
    run.now += s(1);
    run.taken(Taken::BusEnded(End::Closed));

    let files = live.recording();
    for detail in [Detail::Everything, Detail::Decisions] {
        let record = live.record(detail);
        let wrote = parsed(&record);
        let listened: Vec<&Value> = wrote
            .iter()
            .filter(|l| event_of(l) == "announcement_listen")
            .collect();
        assert_eq!(listened.len(), 1, "{detail:?}");
        let opened: Vec<&Value> = wrote
            .iter()
            .filter(|l| event_of(l) == "listen_opened")
            .map(|l| &l["opening"])
            .collect();
        assert!(opened.contains(&&json!("listen")), "{detail:?}: {opened:?}");
        let started: Vec<&Value> = wrote
            .iter()
            .filter(|l| event_of(l) == "turn_started")
            .map(|l| &l["provenance"])
            .collect();
        assert_eq!(started, [&json!("wake"), &json!("listen")], "{detail:?}");

        let replay = replayed_lines(&files, record, detail);
        assert_whole(&replay.end);
        assert_eq!(bare(&replay.record), bare(&wrote), "{detail:?}");
    }
}

#[test]
fn a_recorded_announcement_fate_the_replay_does_not_hold_ends_the_replay_refused_at_its_line() {
    let mut live = Live::new(Mode::Wake);
    let run = &mut live.run;
    run.now = s(1);
    run.attached();
    run.announce("The timer is done.");
    run.taken(Taken::Time);
    let owner = Owner::Announcement(run.announcement());
    run.voice_of(owner.clone(), turn_script::started(1));
    run.voice_of(owner, turn_ledger::Voice::Played);
    run.now = s(2);
    run.taken(Taken::BusEnded(End::Closed));

    let files = live.recording();
    let record = live.record(Detail::Decisions);
    let wrote = parsed(&record);
    let played = 1 + wrote
        .iter()
        .position(|l| {
            event_of(l) == turn_lines::INPUT_EVENT
                && l["input"]["kind"] == "voice"
                && !l["input"]["announcement"].is_null()
                && l["input"]["voice"] == "played"
        })
        .expect("the announcement's played voice line");

    // A pipeline whose route has no announcements channel drops the
    // delivery, takes the play's start, and refuses its fate.
    let out = Shared::default();
    let lines = Shared::default();
    let given = lines.clone();
    let end = replay(
        walk_of(&files),
        record.into_iter().map(Ok),
        None,
        &mut Lines::new("test", out),
        |recorded, header| {
            let mut config = turn_script::config(Mode::Wake);
            config.ledger.tag = header.turn_tag.clone();
            config.routes = brain_link::Routes::new(
                vec![(
                    turn_script::ROUTE.to_owned(),
                    brain_link::RouteChannels {
                        utterances: turn_script::UTTERANCES.to_owned(),
                        replies: turn_script::REPLIES.to_owned(),
                        wake: Some(turn_script::WAKE.to_owned()),
                        contract: None,
                        announcements: None,
                    },
                )],
                Vec::new(),
            )
            .unwrap();
            let pipeline = Pipeline::new(config, recorded.spec, turn_script::models())
                .map_err(|e| e.to_string())?;
            Ok((pipeline, Lines::new("test", given), Detail::Decisions))
        },
    );
    let text = assert_refused(&end);
    assert!(
        text.starts_with(&format!(
            "the turn replay refused: line {played} of the turn record: "
        )),
        "{text}"
    );
    assert!(text.contains("an announcement not in progress"), "{text}");
    let replayed = lines.lines();
    assert!(
        replayed.iter().any(|l| event_of(l) == "brenn_delivery_dropped"
            && l["reason"] == "unexpected_channel"),
        "{replayed:?}"
    );
    assert!(
        !replayed.iter().any(|l| event_of(l) == "announcement_taken"),
        "{replayed:?}"
    );
}

/// The command word of [`commanding`], and the channel it is published on.
const COMMAND_WORD: &str = "alexa";
const COMMANDS: &str = "brenn:pod.commands";

/// `turn_script`'s configuration under [`Mode::Wake`] with [`COMMAND_WORD`]
/// a command on [`COMMANDS`] beside the standard address, and its models.
fn commanding() -> (turn_pipeline::Config<'static>, turn_pipeline::Models) {
    static WORDS: [turn_pipeline::Word<'static>; 2] = [
        turn_script::JARVIS,
        turn_pipeline::Word {
            name: COMMAND_WORD,
            meaning: wake_policy::Meaning::Command,
            phrase: "alexa",
            ..turn_script::JARVIS
        },
    ];
    let mut config = turn_script::config(Mode::Wake);
    config.words = &WORDS;
    let routes = turn_script::routes()
        .iter()
        .map(|(name, channels)| (name.to_owned(), channels.clone()))
        .collect();
    config.routes =
        brain_link::Routes::new(routes, vec![(COMMAND_WORD.to_owned(), COMMANDS.to_owned())])
            .unwrap();
    let models = turn_pipeline::Models {
        wake: oww_test_data::models_of(&[turn_script::JARVIS.name, COMMAND_WORD]).into(),
        ..turn_script::models()
    };
    (config, models)
}

/// `files` replayed with `record`'s lines through a pipeline of what
/// `configured` gives, under the header's tag, its record of `detail`.
fn replayed_under(
    files: &[(String, Vec<u8>)],
    record: Vec<String>,
    detail: Detail,
    configured: fn() -> (turn_pipeline::Config<'static>, turn_pipeline::Models),
) -> Replayed {
    let out = Shared::default();
    let lines = Shared::default();
    let given = lines.clone();
    let end = replay(
        walk_of(files),
        record.into_iter().map(Ok),
        None,
        &mut Lines::new("test", out.clone()),
        |recorded, header| {
            let (mut config, models) = configured();
            config.ledger.tag = header.turn_tag.clone();
            let pipeline =
                Pipeline::new(config, recorded.spec, models).map_err(|e| e.to_string())?;
            Ok((pipeline, Lines::new("test", given), detail))
        },
    );
    Replayed {
        end,
        out: out.lines(),
        record: lines.lines(),
    }
}

/// A run in which the command word is said twice and granted twice, its
/// first publish's outcome accepted and its second's failed.
fn commanded_twice() -> Live {
    let (config, models) = commanding();
    let mut live = Live::built(config, models);
    let run = &mut live.run;
    run.now = s(1);
    run.attached();
    let alexa = oww_test_data::alexa_s16();
    run.say(BEFORE, alexa);
    // Two seconds later, beyond a saying and a refractory.
    run.say(BEFORE + alexa.len() + 32_000, alexa);
    let purpose = brain_link::Purpose::Command {
        word: COMMAND_WORD.to_owned(),
    };
    let is_command = |r: &Rec| {
        matches!(
            r,
            Rec::Publish {
                purpose: brain_link::Purpose::Command { .. },
                ..
            }
        )
    };
    run.until(is_command);
    run.now = s(2);
    run.taken(Taken::Published {
        purpose: purpose.clone(),
        outcome: Ok(()),
    });
    run.until(is_command);
    run.now = s(3);
    run.taken(Taken::Published {
        purpose,
        outcome: Err(bus::CallFailure::NotAttached),
    });
    run.now = s(4);
    run.taken(Taken::BusEnded(End::Closed));
    live
}

/// The positions in `record` of the recorded outcomes of a command's
/// publish.
fn command_outcomes(record: &[Value]) -> Vec<usize> {
    record
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            event_of(l) == turn_lines::INPUT_EVENT
                && l["input"]["kind"] == "published"
                && l["input"]["purpose"]["purpose"] == "command"
        })
        .map(|(i, _)| i)
        .collect()
}

#[test]
fn a_granted_command_and_its_recorded_outcomes_replay_as_recorded() {
    let live = commanded_twice();
    let files = live.recording();
    for detail in [Detail::Everything, Detail::Decisions] {
        let record = live.record(detail);
        let wrote = parsed(&record);
        let count = |event: &str| wrote.iter().filter(|l| event_of(l) == event).count();
        assert_eq!(count("turn_command"), 2, "{detail:?}");
        assert_eq!(count("brenn_command_publish_failed"), 1, "{detail:?}");
        assert_eq!(count("turn_started"), 0, "{detail:?}");
        let (restarted, asked): (Vec<&Value>, Vec<&Value>) = wrote
            .iter()
            .filter(|l| event_of(l) == "publish_asked")
            .partition(|l| l["purpose"] == "restarted");
        assert_eq!(restarted.len(), 1, "the attachment's report: {restarted:?}");
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert!(
            asked.iter().all(|l| l["purpose"] == "command"
                && l["word"] == COMMAND_WORD
                && l["channel"] == COMMANDS),
            "{asked:?}"
        );
        let outcomes = command_outcomes(&wrote);
        assert_eq!(outcomes.len(), 2, "{detail:?}");
        assert!(
            outcomes
                .iter()
                .all(|&i| wrote[i]["input"]["purpose"]["word"] == COMMAND_WORD),
            "{wrote:?}"
        );

        let replay = replayed_under(&files, record, detail, commanding);
        assert_whole(&replay.end);
        assert_eq!(bare(&replay.record), bare(&wrote), "{detail:?}");
    }
}

/// Under a configuration whose table holds no command word, the first
/// recorded outcome of a command's publish ends the replay refused at its
/// line.
#[test]
fn a_recorded_command_outcome_the_replay_does_not_hold_ends_the_replay_refused_at_its_line() {
    let live = commanded_twice();
    let files = live.recording();
    let record = live.record(Detail::Decisions);
    let at = 1 + command_outcomes(&parsed(&record))[0];
    let replay = replayed_under(&files, record, Detail::Decisions, || {
        (turn_script::config(Mode::Wake), turn_script::models())
    });
    let text = assert_refused(&replay.end);
    assert!(
        text.starts_with(&format!(
            "the turn replay refused: line {at} of the turn record: "
        )),
        "{text}"
    );
    assert!(
        text.contains("an outcome names command word \"alexa\", which the link does not hold"),
        "{text}"
    );
    assert!(
        !replay
            .record
            .iter()
            .any(|l| event_of(l) == "turn_command" || event_of(l) == "brenn_command_publish_failed"),
        "{:?}",
        replay.record
    );
}

/// A turn whose reply asks to keep listening, played whole, then after its
/// audible wait the time that asks to listen again taken before a break at
/// the index the capture goes on from, or after it, then two blocks.
fn listened_across_a_break(time_first: bool) -> Live {
    let mut live = Live::new(Mode::Wake);
    let run = &mut live.run;
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    run.transcript("what time is it");
    run.decided();
    let turn = run.turn();
    run.taken(published(run));
    run.taken(Taken::BusEvent(turn_script::reply(format!(
        "<reply to=\"{turn}\"/>Anything else?<listen/>"
    ))));
    run.voice(turn_script::started(1));
    run.voice(turn_ledger::Voice::Played);
    run.now += AUDIBLE_WAIT;
    if time_first {
        run.taken(Taken::Time);
        run.gap(None);
    } else {
        run.gap(None);
        run.taken(Taken::Time);
    }
    run.feed(2 * BLOCK);
    live
}

#[test]
fn a_time_input_either_side_of_a_break_is_handed_on_its_own_side() {
    let before = listened_across_a_break(true);
    let after = listened_across_a_break(false);
    let records: Vec<Vec<String>> = [&before, &after]
        .iter()
        .map(|l| l.record(Detail::Decisions))
        .collect();

    // The last input of each is the time, at the same index, after one
    // discontinuity fewer before the break than after it.
    let placed = |record: &[String]| {
        let wrote = parsed(record);
        let at = wrote
            .iter()
            .rposition(|l| event_of(l) == turn_lines::INPUT_EVENT)
            .unwrap();
        assert_eq!(wrote[at]["input"]["kind"], "time");
        let count = wrote[..at]
            .iter()
            .filter(|l| event_of(l) == front_end_lines::DISCONTINUITY_EVENT)
            .count();
        (wrote[at]["at_frame"].clone(), count)
    };
    let (at_before, count_before) = placed(&records[0]);
    let (at_after, count_after) = placed(&records[1]);
    assert_eq!(at_before, at_after);
    assert_eq!(count_before + 1, count_after);
    assert_ne!(bare(&parsed(&records[0])), bare(&parsed(&records[1])));

    for (live, record) in [before, after].iter().zip(records) {
        let wrote = parsed(&record);
        let replay = replayed_lines(&live.recording(), record, Detail::Decisions);
        assert_whole(&replay.end);
        assert_eq!(bare(&replay.record), bare(&wrote));
    }
}

/// A recording of three blocks of silence.
fn silence() -> Vec<(String, Vec<u8>)> {
    let mut capture = capture();
    for _ in 0..3 {
        capture.given(&[0; BLOCK * 3]);
    }
    capture.end()
}

/// `header` as its line.
fn header_line(header: &Started) -> String {
    let shared = Shared::default();
    turn_lines::started(&mut Lines::new("test", shared.clone()), header).unwrap();
    shared.lines()[0].to_string()
}

/// `files` replayed with `record`, refused before anything is built or
/// written: the refusal's text.
fn not_started(files: &[(String, Vec<u8>)], record: Vec<io::Result<String>>) -> String {
    let out = Shared::default();
    let end = replay(
        walk_of(files),
        record.into_iter(),
        None,
        &mut Lines::new("test", out.clone()),
        |_, _| -> Result<(Pipeline, Lines<Shared>, Detail), String> { panic!("nothing is built") },
    );
    assert!(out.lines().is_empty());
    match end {
        ReplayEnd::NotStarted(text) => text,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_replay_is_refused_before_anything_is_handed() {
    let good = || vec![Ok(header_line(&header(Detail::Decisions)))];

    // A recording with a missing prefix.
    let mut capture = capture();
    capture.given(&[0; BLOCK * 3]);
    capture.roll();
    capture.given(&[0; BLOCK * 3]);
    let files = capture.end();
    let text = not_started(&files[1..], good());
    assert!(text.contains("first file is absent"), "{text}");
    assert!(
        text.ends_with("a replay of such a run starts at a checkpoint"),
        "{text}"
    );

    let files = silence();
    // A record with no line, a first line that is no header, and an error as
    // its first item.
    let text = not_started(&files, Vec::new());
    assert!(text.contains("no line"), "{text}");
    let text = not_started(
        &files,
        vec![Ok(r#"{"ts_ms":1,"event":"wake_claim"}"#.into())],
    );
    assert!(text.contains("is not a turn_record_started"), "{text}");
    let text = not_started(
        &files,
        vec![Err(io::Error::new(io::ErrorKind::InvalidData, "torn"))],
    );
    assert!(text.contains("line 1 of the turn record: torn"), "{text}");

    // A header naming another recording, another epoch.
    let other = Started {
        record_id: "fedcba9876543210fedcba9876543210".to_owned(),
        ..header(Detail::Decisions)
    };
    let text = not_started(&files, vec![Ok(header_line(&other))]);
    assert!(text.contains("names the recording fedcba98"), "{text}");
    let other = Started {
        epoch_id: EpochId(1),
        ..header(Detail::Decisions)
    };
    let text = not_started(&files, vec![Ok(header_line(&other))]);
    assert!(text.contains("names epoch 0000000000000001"), "{text}");

    // A header naming another stream, clock, first sighting of the epoch, or
    // boot.
    let base = header(Detail::Decisions);
    let seen = base.epoch_first_seen_wall_us + 1;
    let boot = "00000000-0000-4000-8000-000000000000";
    for (other, names) in [
        (
            Started {
                stream_key: StreamKey(CAPTURED.0 + 1),
                ..base.clone()
            },
            format!("names stream key {}", CAPTURED.0 + 1),
        ),
        (
            Started {
                clock_id: ClockId(CLOCK.id.0 + 1),
                ..base.clone()
            },
            format!("names clock {}", CLOCK.id.0 + 1),
        ),
        (
            Started {
                epoch_first_seen_wall_us: seen,
                ..base.clone()
            },
            format!(
                "names epoch {} first seen at {seen}",
                event_lines::epoch_text(EPOCH)
            ),
        ),
        (
            Started {
                host_boot_id: boot.to_owned(),
                ..base.clone()
            },
            format!("names boot {boot}"),
        ),
    ] {
        let text = not_started(&files, vec![Ok(header_line(&other))]);
        assert!(text.contains(&names), "{names}: {text}");
    }

    // The same recording with a good header replays.
    let replay = replayed_lines(
        &files,
        vec![header_line(&header(Detail::Decisions))],
        Detail::Decisions,
    );
    assert_whole(&replay.end);
}

/// The `front_end_discontinuity` lines of `record`: each one's cause and
/// frames.
fn discontinuities(record: &[Value]) -> Vec<(String, Value)> {
    record
        .iter()
        .filter(|l| event_of(l) == front_end_lines::DISCONTINUITY_EVENT)
        .map(|l| (l["cause"].as_str().unwrap().to_owned(), l["frames"].clone()))
        .collect()
}

#[test]
fn a_loss_and_blocks_dropped_for_each_cause_replay_as_recorded() {
    let mut live = Live::new(Mode::Wake);
    live.run.phrase_and_command();
    live.run.until(Rec::is_transcribe);
    live.run.now = s(1);
    live.run.attached();
    live.run.gap(Some(320));
    live.run.now = s(2);
    live.run.transcript("what time is it");
    live.run.dropped(DropCause::QueueFull);
    live.run.dropped(DropCause::CatchingUp);
    live.run.taken(published(&live.run));
    live.run.feed(2 * BLOCK);

    let files = live.recording();
    for detail in [Detail::Everything, Detail::Decisions] {
        let record = live.record(detail);
        let wrote = parsed(&record);
        assert_eq!(
            discontinuities(&wrote),
            [
                ("overrun".to_owned(), Value::from(320)),
                ("dropped_queue_full".to_owned(), Value::from(BLOCK)),
                ("dropped_catching_up".to_owned(), Value::from(BLOCK)),
            ],
            "{detail:?}"
        );
        let replay = replayed_lines(&files, record, detail);
        assert_whole(&replay.end);
        assert_eq!(bare(&replay.record), bare(&wrote), "{detail:?}");
        // The attachment, its two holds' answers and the publish's outcome,
        // with the transcript.
        assert_eq!(inputs(&replay.record).len(), 5);
    }
}

/// Two blocks, then what `cut` hands, which the recording is cut before,
/// then the bus attached and ended at the index the run stands at: the run,
/// the number of its calls before the cut, and the number of lines of its
/// `decisions` record before the cut.
fn cut_by(cut: impl FnOnce(&mut Run)) -> (Live, usize, usize) {
    let mut live = Live::new(Mode::Wake);
    live.run.feed(2 * BLOCK);
    let calls = live.run.calls.len();
    let lines = live.record(Detail::Decisions).len();
    cut(&mut live.run);
    live.run.now = s(1);
    live.run.attached();
    live.run.now = s(2);
    live.run.taken(Taken::BusEnded(End::Closed));
    (live, calls, lines)
}

/// [`cut_by`] `cut`, replayed from the recording cut there: the lines before
/// the cut are the run's, and the first input past the recording's end is
/// named at `place` (its index and count).
fn assert_cut(cut: impl FnOnce(&mut Run), place: &str) {
    let (live, calls, before) = cut_by(cut);
    let record = live.record(Detail::Decisions);
    let wrote = parsed(&record);
    let first = 1 + wrote
        .iter()
        .position(|l| event_of(l) == turn_lines::INPUT_EVENT)
        .unwrap();
    let replay = replayed_lines(
        &live.recording_with(calls, |_| false),
        record,
        Detail::Decisions,
    );
    let text = assert_refused(&replay.end);
    assert!(
        text.starts_with(&format!(
            "the turn replay refused: line {first} of the turn record, an input at {place} \
             discontinuities"
        )),
        "{text}"
    );
    assert!(
        text.ends_with("the replay ended at frame 1280 after 0"),
        "{text}"
    );
    assert_eq!(bare(&replay.record), bare(&wrote[..before]));
}

#[test]
fn a_recording_cut_before_the_record_s_last_input_ends_the_replay_refused() {
    assert_cut(Run::block, "frame 1920 after 0");
    assert_cut(|run| run.gap(None), "frame 1280 after 1");
}

#[test]
fn a_recording_and_a_turn_record_each_in_several_files_replay_as_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let mut live = Live::new(Mode::Wake);
    let series = LineSeries::open(
        dir.path(),
        Name::first("turn", 1, recorded_series::ID).unwrap(),
        Limits::new(16_384, 1 << 30).unwrap(),
        |_: &Name, _| {},
    )
    .unwrap();
    live.records
        .borrow_mut()
        .push(record_on(series, &header(Detail::Everything)));
    whole_turn(&mut live.run);
    assert!(live.records.borrow().iter().all(|r| r.failure().is_none()));

    let files = live.recording_with(live.run.calls.len(), |i| i > 0 && i % 40 == 0);
    assert!(files.len() > 2, "{}", files.len());
    let selected = line_series::select(dir.path(), "turn", 1, recorded_series::ID).unwrap();
    assert!(selected.files.len() > 2, "{selected:?}");
    assert_eq!(selected.first_seq, 0);

    let replay = replayed(&files, line_series::lines(&selected), Detail::Everything);
    assert_whole(&replay.end);
    let wrote = parsed(&live.record(Detail::Everything));
    assert_eq!(bare(&replay.record), bare(&wrote));
}

/// The wall-clock reading [`NEXT_EPOCH`] was first seen at, in the run
/// through two epochs.
const NEXT_SEEN_WALL_US: u64 = 1_794_000_100_000_000;

#[test]
fn a_run_through_two_epochs_writes_a_record_of_each_and_replays_only_the_first() {
    let mut live = Live::new(Mode::Wake);
    live.run.feed(2 * BLOCK);
    live.run.attached();
    live.run.feed(BLOCK);
    let first_calls = live.run.calls.len();
    let first_record = live.everything.clone();
    let before = live.record(Detail::Everything).len();

    // The second epoch is told into the first epoch's record; its own record
    // starts once that call has returned, and its indices start again at 0.
    live.run.epoch(NEXT_EPOCH);
    let second_record = Shared::default();
    let second_header = Started {
        epoch_id: NEXT_EPOCH,
        epoch_first_seen_wall_us: NEXT_SEEN_WALL_US,
        earlier_epochs: 1,
        ..header(Detail::Everything)
    };
    *live.records.borrow_mut() = vec![record_on(second_record.clone(), &second_header)];
    live.run.next = 0;
    live.run.feed(2 * BLOCK);
    live.run.now = s(1);
    live.run.taken(Taken::BusEnded(End::Closed));
    live.run.feed(BLOCK);

    // The first record ends with what the second epoch's call said: the
    // epoch's end, under the first epoch, and after it the scoring's resets
    // alone. It replays up to those lines.
    let wrote = parsed(&lines_of(&first_record));
    assert!(wrote.len() > before);
    assert_eq!(
        discontinuities(&wrote[before..]),
        [("epoch_ended".to_owned(), Value::Null)]
    );
    let ended = before
        + wrote[before..]
            .iter()
            .position(|l| event_of(l) == front_end_lines::DISCONTINUITY_EVENT)
            .unwrap();
    assert_eq!(wrote[ended]["epoch_id"], event_lines::epoch_text(EPOCH));
    let after: Vec<&str> = wrote[ended + 1..].iter().map(event_of).collect();
    assert!(
        !after.is_empty() && after.iter().all(|&e| e == "wake_reset"),
        "{after:?}"
    );
    let first_files = live.recording_with(first_calls, |_| false);
    let replay = replayed_lines(&first_files, lines_of(&first_record), Detail::Everything);
    assert_whole(&replay.end);
    assert_eq!(bare(&replay.record), bare(&wrote[..before]));

    let second = lines_of(&second_record);
    match turn_lines::read(&second[0]).unwrap() {
        turn_lines::Read::Started(read) => assert_eq!(read, second_header),
        other => panic!("{other:?}"),
    }
    let second_lines = parsed(&second);
    for line in &second_lines {
        if let Some(epoch) = line.get("epoch_id") {
            assert_eq!(*epoch, event_lines::epoch_text(NEXT_EPOCH), "{line}");
        }
    }
    assert_eq!(inputs(&second_lines).len(), 1);

    // Its replay is refused before anything is handed.
    let second_files = recording_of(
        Capture::in_epoch(
            &recorded_series::ROLES,
            BLOCK as u64,
            NEXT_EPOCH.0,
            NEXT_SEEN_WALL_US,
        ),
        &live.run.calls[first_calls..],
        |_, _| {},
    );
    let text = not_started(&second_files, second.into_iter().map(Ok).collect());
    assert!(text.contains("told 1 epoch(s) before its own"), "{text}");
}

#[test]
fn a_replay_under_another_tag_departs_from_the_run_at_the_first_token() {
    let mut live = Live::new(Mode::Wake);
    whole_turn(&mut live.run);
    let files = live.recording();
    let record = live.record(Detail::Decisions);
    let wrote = bare(&parsed(&record));

    // The pipeline refuses no input for a turn its ledger never minted: the
    // link takes a publish's outcome for any token, and the ledger passes
    // over a reply and a play of a turn it does not hold. The replay runs to
    // the end and its record is the run's up to the first token minted.
    let replay = replayed_tagged(
        &files,
        record.into_iter().map(Ok),
        Detail::Decisions,
        Some("u"),
        Mode::Wake,
    );
    assert_whole(&replay.end);
    let replayed = bare(&replay.record);
    let at = wrote
        .iter()
        .zip(&replayed)
        .position(|(w, r)| w != r)
        .expect("the two records part");
    assert!(wrote[at].to_string().contains("\"t-1\""), "{}", wrote[at]);
    assert!(
        replayed[at].to_string().contains("\"u-1\""),
        "{}",
        replayed[at]
    );
    assert!(
        wrote[..at]
            .iter()
            .all(|l| !l.to_string().contains("\"t-1\"")),
        "{wrote:?}"
    );
}

/// The `wake_dropped` lines of `record` with the reason `own_playback`, and
/// its `wake_grant` lines.
fn drops_and_grants(record: &[Value]) -> (usize, usize) {
    let dropped = record
        .iter()
        .filter(|l| event_of(l) == "wake_dropped" && l["reason"] == "own_playback")
        .count();
    let granted = record
        .iter()
        .filter(|l| event_of(l) == "wake_grant")
        .count();
    (dropped, granted)
}

#[test]
fn a_recorded_muted_wake_replays_as_recorded_under_mute_and_to_a_grant_under_wake() {
    let mut live = Live::new(Mode::Mute);
    let run = &mut live.run;
    run.now = s(1);
    run.attached();
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    run.now = s(2);
    run.transcript("what time is it");
    run.decided();
    let turn = run.turn();
    run.taken(published(run));
    run.taken(Taken::BusEvent(turn_script::reply(format!(
        "<reply to=\"{turn}\"/>It is noon, and the weather is fine all afternoon."
    ))));
    run.voice(turn_script::started(1));
    // The wake phrase alone, said while the reply sounds.
    let phrase = oww_test_data::phrase_s16();
    run.sound(BEFORE + phrase.len() + 4_000);
    run.say(BEFORE, phrase);
    run.feed(BEFORE + phrase.len() + 24_000);

    let files = live.recording();
    let record = live.record(Detail::Everything);
    let wrote = parsed(&record);
    let (dropped, granted) = drops_and_grants(&wrote);
    assert!(dropped > 0, "{wrote:?}");
    assert_eq!(granted, 1, "the first wake alone is granted");

    let muted = replayed_tagged(
        &files,
        record.clone().into_iter().map(Ok),
        Detail::Everything,
        None,
        Mode::Mute,
    );
    assert_whole(&muted.end);
    assert_eq!(bare(&muted.record), bare(&wrote));

    let woken = replayed_tagged(
        &files,
        record.into_iter().map(Ok),
        Detail::Everything,
        None,
        Mode::Wake,
    );
    assert_eq!(drops_and_grants(&woken.record), (0, 2));
}

#[test]
fn a_turn_input_that_does_not_parse_ends_the_replay_refused_at_its_line() {
    let mut live = Live::new(Mode::Wake);
    whole_turn(&mut live.run);
    let files = live.recording();
    let record = live.record(Detail::Decisions);
    let wrote = parsed(&record);

    // What the replay wrote before the broken line is the run's.
    let transcript = 1 + wrote
        .iter()
        .position(|l| event_of(l) == turn_lines::INPUT_EVENT && l["input"]["kind"] == "transcript")
        .unwrap();
    let mut broken = record;
    let mut line: Value = serde_json::from_str(&broken[transcript - 1]).unwrap();
    line.as_object_mut().unwrap().remove("now_ns");
    broken[transcript - 1] = line.to_string();
    let replay = replayed_lines(&files, broken, Detail::Decisions);
    let text = assert_refused(&replay.end);
    assert!(
        text.starts_with(&format!(
            "the turn replay refused: line {transcript} of the turn record: "
        )),
        "{text}"
    );
    let n = replay.record.len();
    assert!(n < transcript, "{n}");
    assert_eq!(bare(&replay.record), bare(&wrote[..n]));
}

#[test]
fn a_record_refused_part_way_ends_the_replay_refused_at_its_line() {
    let mut live = Live::new(Mode::Wake);
    whole_turn(&mut live.run);
    let files = live.recording();
    let record = live.record(Detail::Decisions);
    let wrote = parsed(&record);
    let transcript = 1 + wrote
        .iter()
        .position(|l| event_of(l) == turn_lines::INPUT_EVENT && l["input"]["kind"] == "transcript")
        .unwrap();

    // `record` edited by `edit`, replayed: refused, with a text that starts
    // with `starts`, and a record that is the run's up to where it stopped.
    let refused = |edit: &dyn Fn(&mut Vec<io::Result<String>>), starts: String| {
        let mut edited: Vec<io::Result<String>> = record.iter().cloned().map(Ok).collect();
        edit(&mut edited);
        let replay = replayed(&files, edited, Detail::Decisions);
        let text = assert_refused(&replay.end);
        assert!(text.starts_with(&starts), "{starts}: {text}");
        let n = replay.record.len();
        assert_eq!(bare(&replay.record), bare(&wrote[..n]), "{starts}");
    };
    let at = |line: usize| format!("the turn replay refused: line {line} of the turn record: ");
    // The transcript's line with `field` set to `value`.
    let restamped = |field: &str, value: Value| {
        let mut line: Value = serde_json::from_str(&record[transcript - 1]).unwrap();
        line[field] = value;
        line.to_string()
    };

    // A second header after the transcript.
    refused(
        &|r| r.insert(transcript, Ok(header_line(&header(Detail::Decisions)))),
        format!("{}a second turn_record_started", at(transcript + 1)),
    );
    // The transcript stamped in another epoch, and in another stream.
    let epoch = restamped("epoch_id", event_lines::epoch_text(EpochId(1)).into());
    refused(
        &|r| r[transcript - 1] = Ok(epoch.clone()),
        format!(
            "{}an input stamped in stream {} epoch 0000000000000001, not the recording's",
            at(transcript),
            CAPTURED.0
        ),
    );
    let stream = restamped("stream_key", (CAPTURED.0 + 1).into());
    refused(
        &|r| r[transcript - 1] = Ok(stream.clone()),
        format!(
            "{}an input stamped in stream {} epoch {}, not the recording's",
            at(transcript),
            CAPTURED.0 + 1,
            event_lines::epoch_text(EPOCH)
        ),
    );
    // The transcript's line read as an error.
    refused(
        &|r| r[transcript - 1] = Err(io::Error::other("torn")),
        format!("{}torn", at(transcript)),
    );
    // The transcript handed twice: the pipeline asked for one.
    refused(
        &|r| r.insert(transcript, Ok(record[transcript - 1].clone())),
        format!("{}the turn pipeline refused: ", at(transcript + 1)),
    );
}

/// A replay of [`silence`] with `header`'s record, through the pipeline
/// `start` gives, refused before anything is written as unbuildable: the
/// refusal's text.
fn unbuildable(
    header: &Started,
    start: impl FnOnce(&Recorded<'_>) -> Result<Pipeline, String>,
) -> String {
    match refused_unwritten(header, start) {
        ReplayEnd::Unbuildable(text) => text,
        other => panic!("{other:?}"),
    }
}

/// A replay of [`silence`] with `header`'s record, through the pipeline
/// `start` gives, that wrote nothing: its end.
fn refused_unwritten(
    header: &Started,
    start: impl FnOnce(&Recorded<'_>) -> Result<Pipeline, String>,
) -> ReplayEnd {
    let out = Shared::default();
    let lines = Shared::default();
    let given = lines.clone();
    let end = replay(
        walk_of(&silence()),
        vec![Ok(header_line(header))].into_iter(),
        None,
        &mut Lines::new("test", out.clone()),
        |recorded, _| {
            Ok((
                start(recorded)?,
                Lines::new("test", given),
                Detail::Decisions,
            ))
        },
    );
    assert!(out.lines().is_empty(), "{end:?}: {:?}", out.lines());
    assert!(lines.lines().is_empty(), "{end:?}: {:?}", lines.lines());
    end
}

#[test]
fn a_record_whose_rate_is_not_the_recording_s_is_not_started_and_writes_nothing() {
    let hz = CLOCK.nominal_hz.get();
    let other_rate = Started {
        nominal_rate_hz: hz + 1,
        ..header(Detail::Decisions)
    };
    let end = refused_unwritten(&other_rate, |_| panic!("nothing is built"));
    assert_eq!(
        end,
        ReplayEnd::NotStarted(format!(
            "the turn record states a rate of {} Hz and the recording {hz} Hz",
            hz + 1
        ))
    );
}

#[test]
fn a_replay_that_cannot_be_built_is_unbuildable_and_writes_nothing() {
    let good = header(Detail::Decisions);
    let text = unbuildable(&good, |_| Err("no pipeline".to_owned()));
    assert_eq!(text, "no pipeline");

    // A pipeline handed a block in the recorded epoch, and one handed a
    // block in another epoch.
    let handed_a_block_in = |epoch| -> Result<Pipeline, String> {
        let mut run = Run::built_in(
            turn_script::config(turn_script::Mode::Wake),
            turn_script::models(),
            epoch,
            None,
        );
        run.block();
        Ok(run.pipeline)
    };
    let text = unbuildable(&good, |_| handed_a_block_in(EPOCH));
    assert_eq!(
        text,
        format!("the turn pipeline start gave is not fresh: its capture stands at frame {BLOCK}")
    );
    let text = unbuildable(&good, |_| handed_a_block_in(NEXT_EPOCH));
    assert_eq!(
        text,
        "the turn pipeline start gave is not fresh: told the recorded epoch, it ended one it \
         was told before"
    );
}

/// A writer every write to fails.
struct Fails;

impl Write for Fails {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("the disk is full"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_replay_whose_own_record_cannot_be_written_is_not_whole() {
    let end = replay(
        walk_of(&silence()),
        vec![Ok(header_line(&header(Detail::Decisions)))].into_iter(),
        None,
        &mut Lines::new("test", Shared::default()),
        |recorded, header| {
            let mut config = turn_script::config(turn_script::Mode::Wake);
            config.ledger.tag = header.turn_tag.clone();
            let pipeline = Pipeline::new(config, recorded.spec, turn_script::models())
                .map_err(|e| e.to_string())?;
            Ok((pipeline, Lines::new("test", Fails), Detail::Decisions))
        },
    );
    match end {
        ReplayEnd::Ended(ended) => {
            assert_eq!(ended.end, EndKind::RecordingEnd, "{ended:?}");
            assert!(ended.lines_failed, "{ended:?}");
            assert!(!ended.whole(), "{ended:?}");
        }
        other => panic!("{other:?}"),
    }
}

impl Live {
    /// Save the run's pipeline as checkpoint `seq` and write its line into
    /// each record, `headers` being each record's header in order, the
    /// discontinuities counted in the lines of `counted`: the saved bytes,
    /// and each record's checkpoint.
    fn checkpoint(
        &self,
        seq: u32,
        headers: &[Started],
        counted: &Shared,
    ) -> (Vec<u8>, Vec<Checkpoint>) {
        let mut state = Vec::new();
        self.run.pipeline.save(&mut state).unwrap();
        let at_frame = self
            .run
            .pipeline
            .front()
            .expected()
            .expect("a checkpoint is taken where the capture stands at an index");
        let discontinuities = counted
            .lines()
            .iter()
            .filter(|l| event_of(l) == front_end_lines::DISCONTINUITY_EVENT)
            .count() as u64;
        let mut records = self.records.borrow_mut();
        assert_eq!(records.len(), headers.len());
        let made = headers
            .iter()
            .zip(records.iter_mut())
            .map(|(header, record)| {
                let checkpoint = Checkpoint {
                    started: header.clone(),
                    seq,
                    file: format!("checkpoint-{seq}.turn.state"),
                    at_frame,
                    discontinuities,
                    state_bytes: state.len() as u64,
                };
                record.checkpoint(&checkpoint);
                checkpoint
            })
            .collect();
        (state, made)
    }
}

/// `files` replayed with `record` from `checkpoint`, through a pipeline of
/// `turn_script`'s configuration under [`Mode::Wake`] and the header's tag
/// restored from `state`, its record of `detail`.
fn replayed_from(
    files: &[(String, Vec<u8>)],
    record: impl IntoIterator<Item = io::Result<String>, IntoIter: Send + 'static>,
    checkpoint: &Checkpoint,
    state: &[u8],
    detail: Detail,
) -> Replayed {
    let out = Shared::default();
    let lines = Shared::default();
    let given = lines.clone();
    let end = replay(
        walk_of(files),
        record.into_iter(),
        Some(checkpoint),
        &mut Lines::new("test", out.clone()),
        |recorded, header| {
            let mut config = turn_script::config(Mode::Wake);
            config.ledger.tag = header.turn_tag.clone();
            let mut pipeline = Pipeline::new(config, recorded.spec, turn_script::models())
                .map_err(|e| e.to_string())?;
            pipeline.restore(state).map_err(|e| e.to_string())?;
            Ok((pipeline, Lines::new("test", given), detail))
        },
    );
    Replayed {
        end,
        out: out.lines(),
        record: lines.lines(),
    }
}

/// Two whole turns on a bus attached once, with silence between them and
/// the bus's end after the second, and checkpoint 0 taken into every record
/// of `headers` between the turns or, `awaiting`, while the first awaits the
/// brain: the checkpoint's state and each record's checkpoint.
fn two_turns(live: &mut Live, awaiting: bool, headers: &[Started]) -> (Vec<u8>, Vec<Checkpoint>) {
    let mut taken = None;
    live.run.now = s(1);
    live.run.attached();
    for (n, at) in [(0, 2), (1, 20)] {
        let run = &mut live.run;
        run.now = s(at);
        run.phrase_and_command();
        run.until(Rec::is_transcribe);
        run.now = s(at + 1);
        run.transcript("what time is it");
        run.decided();
        let turn = run.turn();
        run.taken(published(run));
        if awaiting && n == 0 {
            taken = Some(live.checkpoint(0, headers, &live.everything));
        }
        let run = &mut live.run;
        run.taken(Taken::BusEvent(turn_script::reply(format!(
            "<reply to=\"{turn}\"/>It is noon."
        ))));
        run.voice(turn_script::started(1));
        run.sound(3_200);
        run.feed(3_200);
        run.now = s(at + 2);
        run.voice(turn_ledger::Voice::Played);
        run.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Ended { .. })));
        run.feed(20 * BLOCK);
        if !awaiting && n == 0 {
            taken = Some(live.checkpoint(0, headers, &live.everything));
            live.run.feed(20 * BLOCK);
        }
    }
    live.run.now = s(40);
    live.run.taken(Taken::BusEnded(End::Closed));
    taken.expect("a checkpoint was taken")
}

/// The piece's gate test: a recording and a turn record each in several
/// files, both first files deleted, replayed from a checkpoint taken between
/// two turns, and from one taken while the first turn awaits the brain, so
/// that the restored pipeline carries an open turn, its token and its
/// subscription across the start.
#[test]
fn a_replay_from_a_checkpoint_with_both_first_files_gone_is_the_run_s_record_from_its_line() {
    for awaiting in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut live = Live::new(Mode::Wake);
        let series = LineSeries::open(
            dir.path(),
            Name::first("turn", 1, recorded_series::ID).unwrap(),
            Limits::new(4_096, 1 << 30).unwrap(),
            |_: &Name, _| {},
        )
        .unwrap();
        live.records
            .borrow_mut()
            .push(record_on(series, &header(Detail::Everything)));
        let headers = [
            header(Detail::Everything),
            header(Detail::Decisions),
            header(Detail::Everything),
        ];
        let (state, made) = two_turns(&mut live, awaiting, &headers);
        assert!(live.records.borrow().iter().all(|r| r.failure().is_none()));
        let at_frame = made[0].at_frame;

        let files = live.recording_with(live.run.calls.len(), |i| i > 0 && i % 40 == 0);
        assert!(files.len() > 2, "{}", files.len());
        let whole = line_series::select(dir.path(), "turn", 1, recorded_series::ID).unwrap();
        assert!(whole.files.len() > 2, "{whole:?}");
        std::fs::remove_file(&whole.files[0]).unwrap();
        let selected = line_series::select(dir.path(), "turn", 1, recorded_series::ID).unwrap();
        assert_eq!(selected.first_seq, 1);
        let survives = &files[1..];

        let everything = parsed(&live.record(Detail::Everything));
        let replay = replayed_from(
            survives,
            line_series::lines(&selected),
            &made[2],
            &state,
            Detail::Everything,
        );
        assert_whole(&replay.end);
        let want = recorded_series::from_checkpoint(&everything, CHECKPOINT_EVENT, 0);
        assert_eq!(bare(&replay.record), want, "awaiting {awaiting}");

        // The in-memory record of decisions, its lines before the
        // checkpoint's cut short as a deleted file cuts them.
        let decisions = live.record(Detail::Decisions);
        let wrote = parsed(&decisions);
        let cut = wrote
            .iter()
            .position(|l| event_of(l) == turn_lines::CHECKPOINT_EVENT)
            .unwrap()
            / 2;
        let surviving_lines: Vec<String> = decisions[cut..].to_vec();
        let replay = replayed_from(
            survives,
            surviving_lines.into_iter().map(Ok),
            &made[1],
            &state,
            Detail::Decisions,
        );
        assert_whole(&replay.end);
        assert_eq!(
            bare(&replay.record),
            recorded_series::from_checkpoint(&wrote, CHECKPOINT_EVENT, 0),
            "awaiting {awaiting}"
        );
        let said: Vec<&str> = replay.record.iter().map(event_of).collect();
        let count = |event: &str| said.iter().filter(|&&e| e == event).count();
        assert_eq!(count("turn_started"), 1, "{said:?}");
        assert!(count("publish_asked") > 0, "{said:?}");
        assert_eq!(
            count("turn_ended"),
            if awaiting { 2 } else { 1 },
            "{said:?}"
        );

        let started: Vec<&Value> = replay
            .out
            .iter()
            .filter(|l| event_of(l) == "turn_replay_started")
            .collect();
        assert_eq!(started[0]["from_frame"], at_frame);
        assert_eq!(
            started[0]["checkpoint"],
            json!({ "seq": 0, "file": "checkpoint-0.turn.state" })
        );
        let replay_started: Vec<&Value> = replay
            .out
            .iter()
            .filter(|l| event_of(l) == "replay_started")
            .collect();
        assert_eq!(replay_started[0]["from_frame"], at_frame);

        // From the run's start, over the whole of both, the record is the
        // run's without its checkpoint lines.
        let replay = replayed_lines(&files, decisions, Detail::Decisions);
        assert_whole(&replay.end);
        assert_eq!(
            bare(&replay.record),
            recorded_series::without_checkpoints(&wrote, CHECKPOINT_EVENT)
        );
        let started = replay
            .out
            .iter()
            .find(|l| event_of(l) == "turn_replay_started")
            .unwrap();
        assert_eq!(started.get("from_frame"), None);
        assert_eq!(started.get("checkpoint"), None);
    }
}

/// A later epoch's record, with a checkpoint taken at the first capture
/// call at which the epoch's capture stands at an index, is replayed from
/// that checkpoint against the epoch's recording as the record's header and
/// its lines after the checkpoint's line. No checkpoint can come before it:
/// told a new epoch, the pipeline stands at no index until its first call,
/// and the lines that call said before the checkpoint are not replayed.
#[test]
fn a_later_epoch_s_record_is_replayed_from_its_first_checkpoint() {
    let mut live = Live::new(Mode::Wake);
    live.run.feed(2 * BLOCK);
    live.run.attached();
    live.run.feed(BLOCK);
    let first_calls = live.run.calls.len();

    live.run.epoch(NEXT_EPOCH);
    let second_record = Shared::default();
    let second_header = Started {
        epoch_id: NEXT_EPOCH,
        epoch_first_seen_wall_us: NEXT_SEEN_WALL_US,
        earlier_epochs: 1,
        ..header(Detail::Everything)
    };
    *live.records.borrow_mut() = vec![record_on(second_record.clone(), &second_header)];
    live.run.next = 0;
    assert_eq!(live.run.pipeline.front().expected(), None);
    live.run.feed(BLOCK);
    let (state, made) = live.checkpoint(0, std::slice::from_ref(&second_header), &second_record);
    live.run.feed(2 * BLOCK);
    live.run.now = s(1);
    live.run.taken(Taken::BusEnded(End::Closed));
    live.run.feed(BLOCK);

    let second = lines_of(&second_record);
    let wrote = parsed(&second);
    let checkpoints = turn_front_end::checkpoints(second.iter().cloned().map(Ok)).unwrap();
    assert_eq!(checkpoints, made);
    let second_files = recording_of(
        Capture::in_epoch(
            &recorded_series::ROLES,
            BLOCK as u64,
            NEXT_EPOCH.0,
            NEXT_SEEN_WALL_US,
        ),
        &live.run.calls[first_calls..],
        |_, _| {},
    );
    let replay = replayed_from(
        &second_files,
        second.into_iter().map(Ok),
        &made[0],
        &state,
        Detail::Everything,
    );
    assert_whole(&replay.end);
    assert_eq!(
        bare(&replay.record),
        recorded_series::from_checkpoint(&wrote, CHECKPOINT_EVENT, 0)
    );
    assert_eq!(inputs(&wrote).len(), 1);
}

#[test]
fn a_replay_from_a_checkpoint_is_refused_where_the_record_or_the_pipeline_is_not_its() {
    let mut live = Live::new(Mode::Wake);
    live.run.feed(3 * BLOCK);
    let headers = [header(Detail::Everything), header(Detail::Decisions)];
    let (_, made) = live.checkpoint(0, &headers, &live.everything);
    live.run.feed(3 * BLOCK);
    let files = live.recording();
    let record = || live.record(Detail::Decisions).into_iter().map(Ok);

    // A record without the checkpoint's line.
    let absent = Checkpoint {
        seq: 1,
        ..made[1].clone()
    };
    let out = Shared::default();
    let end = replay(
        walk_of(&files),
        record(),
        Some(&absent),
        &mut Lines::new("test", out.clone()),
        |_, _| -> Result<(Pipeline, Lines<Shared>, Detail), String> { panic!("nothing is built") },
    );
    assert!(out.lines().is_empty());
    assert_eq!(
        end,
        ReplayEnd::NotStarted(format!(
            "the turn record holds no turn_checkpoint line of checkpoint 1 \
             (checkpoint-0.turn.state) at frame {}",
            made[1].at_frame
        ))
    );

    // A pipeline that does not stand at the checkpoint's frame: one as
    // built.
    let out = Shared::default();
    let lines = Shared::default();
    let given = lines.clone();
    let end = replay(
        walk_of(&files),
        record(),
        Some(&made[1]),
        &mut Lines::new("test", out.clone()),
        |recorded, header| {
            let mut config = turn_script::config(Mode::Wake);
            config.ledger.tag = header.turn_tag.clone();
            let pipeline = Pipeline::new(config, recorded.spec, turn_script::models())
                .map_err(|e| e.to_string())?;
            Ok((pipeline, Lines::new("test", given), Detail::Decisions))
        },
    );
    assert_eq!(
        end,
        ReplayEnd::Unbuildable(
            "the turn pipeline start gave does not stand at the checkpoint: its capture stands \
             at no frame"
                .to_owned()
        )
    );
    assert!(out.lines().is_empty());
    assert!(lines.lines().is_empty());
}
