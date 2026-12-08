//! The turn pipeline saved and restored, on the real scorers: a scripted run
//! saved at several points and restored into pipelines built fresh, which
//! say what the run says from there on; and the restores a pipeline refuses.
//!
//! **Clocks.** Every frame index here is of the capture's clock,
//! [`turn_script::CLOCK`], in [`turn_script::EPOCH`]; every reading is a
//! [`Duration`] the test keeps from zero, the same origin for a run and the
//! pipelines restored from it.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_3};
use std::time::Duration;

use announcements::Owner;
use audio_input::{ChannelRole, InputBlock, SampleFormat, StreamSpec};
use brain_link::{Purpose, RouteChannels, Routes};
use brenn_acoustics::array::LineArray;
use brenn_stage::{ClockId, ClockSpec, StreamKey};
use turn_ledger::Voice;
use turn_pipeline::{Config, Layout, Models, Part, Pipeline, PipelineError, RestoreError, Word};
use turn_script::{
    ANNOUNCEMENTS, BLOCK, CLOCK, EPOCH, JARVIS, Mode, REPLIES, ROUTE, Rec, Run, Taken, UTTERANCES,
    WAKE, config, heard_and_answered, models, reply, s, spec, started,
};
use wake_policy::Meaning;

/// One step of the scripted run.
type Step = Box<dyn Fn(&mut Run)>;

/// What a run held at a cut: its pipeline's saved bytes and everything the
/// run keeps beside the pipeline.
struct Cut {
    name: &'static str,
    saved: Vec<u8>,
    said: Vec<Rec>,
    wave: std::collections::VecDeque<[i16; 3]>,
    next: u64,
    now: Duration,
    announced: u64,
    listening: bool,
}

fn debug(said: &[Rec]) -> Vec<String> {
    said.iter().map(|r| format!("{r:?}")).collect()
}

fn saved(pipeline: &Pipeline) -> Vec<u8> {
    let mut out = Vec::new();
    pipeline.save(&mut out).unwrap_or_else(|e| panic!("{e}"));
    out
}

/// The whole script: the bus attached, the room's sound, the phrase and the command,
/// the utterance lent and transcribed, the turn sent and answered, its reply
/// played, then an announcement said and a second taken while it plays.
/// Each step is named where the run is cut after it.
fn script() -> Vec<(Option<&'static str>, Step)> {
    vec![
        (
            None,
            Box::new(|run: &mut Run| {
                run.attached();
            }),
        ),
        (
            Some("in the room before the phrase"),
            Box::new(|run: &mut Run| {
                run.room(0, 20 * BLOCK, 100);
                run.feed(20 * BLOCK);
            }),
        ),
        (
            Some("between the wake's grant and the utterance's end"),
            Box::new(|run: &mut Run| {
                run.phrase_and_command();
                run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Opened(_))));
            }),
        ),
        (
            Some("with the utterance lent and no transcript"),
            Box::new(|run: &mut Run| {
                run.until(Rec::is_transcribe);
            }),
        ),
        (
            Some("with a transcript in hand"),
            Box::new(|run: &mut Run| {
                run.now = s(1);
                run.transcript("what time is it");
            }),
        ),
        (
            Some("with a request due"),
            Box::new(|run: &mut Run| {
                run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Settled(_))));
            }),
        ),
        (
            None,
            Box::new(|run: &mut Run| {
                run.taken(Taken::Time);
            }),
        ),
        (
            Some("awaiting the brain"),
            Box::new(|run: &mut Run| {
                let turn = run.turn();
                run.taken(Taken::Published {
                    purpose: Purpose::Utterance {
                        route: ROUTE.to_owned(),
                        turn,
                    },
                    outcome: Ok(()),
                });
                run.feed(4 * BLOCK);
            }),
        ),
        (
            Some("with a reply playing"),
            Box::new(|run: &mut Run| {
                run.now = s(2);
                let turn = run.turn();
                run.taken(Taken::BusEvent(reply(format!(
                    "<reply to=\"{turn}\"/>It is noon."
                ))));
                run.voice(started(1));
                run.sound(3_200);
                run.feed(2_000);
            }),
        ),
        (
            Some("with an announcement in progress"),
            Box::new(|run: &mut Run| {
                run.feed(1_280);
                run.voice(Voice::Played);
                run.announce("The timer is done.");
                run.feed(3_200);
                run.now = s(4);
                run.taken(Taken::Time);
                let id = run.announcement();
                run.voice_of(Owner::Announcement(id), started(1));
            }),
        ),
        (
            Some("with an announcement waiting"),
            Box::new(|run: &mut Run| {
                run.announce("Dinner is ready.");
            }),
        ),
        (
            None,
            Box::new(|run: &mut Run| {
                let first = announcements::Id::new(std::num::NonZeroU64::new(1).unwrap());
                run.voice_of(Owner::Announcement(first), Voice::Played);
                run.now = s(5);
                run.taken(Taken::Time);
                run.feed(4 * BLOCK);
                run.now = s(20);
                run.taken(Taken::Time);
            }),
        ),
    ]
}

/// A pipeline of `config` and `models`, as built, with `saved` restored into
/// it, in a run that stands where `cut` left the run it was saved from, told
/// the saved epoch again, which says nothing.
fn resumed(cut: &Cut, config: Config<'static>, models: Models) -> Run {
    let mut pipeline = Pipeline::new(config, spec(), models).unwrap();
    pipeline
        .restore(&cut.saved)
        .unwrap_or_else(|e| panic!("{}: {e}", cut.name));
    let mut run = Run {
        pipeline,
        said: cut.said.clone(),
        wave: cut.wave.clone(),
        next: cut.next,
        calls: Vec::new(),
        now: cut.now,
        tee: None,
        announced: cut.announced,
        listening: cut.listening,
    };
    run.epoch(EPOCH);
    assert_eq!(run.said.len(), cut.said.len(), "{}", cut.name);
    run
}

#[test]
fn a_run_saved_at_each_point_and_restored_says_the_same_from_there_on() {
    let steps = script();
    let mut original = Run::new(Mode::Wake);
    let mut cuts = Vec::new();
    for (i, (name, step)) in steps.iter().enumerate() {
        step(&mut original);
        if let Some(name) = name {
            cuts.push((
                i + 1,
                Cut {
                    name,
                    saved: saved(&original.pipeline),
                    said: original.said.clone(),
                    wave: original.wave.clone(),
                    next: original.next,
                    now: original.now,
                    announced: original.announced,
                    listening: original.listening,
                },
            ));
        }
    }
    // The script reaches what each cut is named for.
    let said = &original.said;
    let at = |what: &dyn Fn(&Rec) -> bool| said.iter().position(what).unwrap();
    let opened = at(&|r| matches!(r.capture(), Some(utterance_capture::Said::Opened(_))));
    let began = at(&|r| matches!(r.announcements(), Some(announcements::Said::Began { .. })));
    assert!(opened < cuts[1].1.said.len());
    assert!(began < cuts[7].1.said.len());
    // The transcript was held, and the utterance settled with it due.
    let in_hand = at(&|r| matches!(r, Rec::Requests(transcript_requests::Said::InHand(_))));
    assert!(cuts[2].1.said.len() <= in_hand && in_hand < cuts[3].1.said.len());
    let ready = at(&|r| matches!(r, Rec::Requests(transcript_requests::Said::Ready(_))));
    assert!(cuts[4].1.said.len() <= ready);
    // The room was heard, so the turn's speech resolved against a level,
    // asked at the decision.
    let level = at(&|r| r.level().is_some_and(|(_, l)| l.ambient.is_some()));
    assert!(cuts[4].1.said.len() <= level && level < cuts[5].1.said.len());
    assert!(
        said[cuts[7].1.said.len()..]
            .iter()
            .any(|r| matches!(r.announcements(), Some(announcements::Said::Ended { .. })))
    );
    // The waiting announcement's level is read after the cut that holds it
    // waiting, from the room heard before it.
    let announcement_level = at(&|r| {
        r.announcement_level()
            .is_some_and(|(id, l)| id.get() == 2 && l.ambient.is_some())
    });
    assert!(cuts[8].1.said.len() <= announcement_level);
    // The utterance is asked with the wake word's phrase after the cut
    // between the claim and the utterance, so a restore there must say the
    // same hint from the wake hints it restored.
    let lent = at(&Rec::is_transcribe);
    assert!(cuts[1].1.said.len() <= lent && lent < cuts[2].1.said.len());
    assert!(
        matches!(&said[lent], Rec::Transcribe { hint: Some((word, _)), .. } if word == JARVIS.name),
        "{:?}",
        said[lent]
    );

    for (from, cut) in &cuts {
        let mut resumed = resumed(cut, config(Mode::Wake), models());
        assert_eq!(saved(&resumed.pipeline), cut.saved, "{}", cut.name);
        for (_, step) in &steps[*from..] {
            step(&mut resumed);
        }
        let n = cut.said.len();
        assert_eq!(
            debug(&resumed.said[n..]),
            debug(&original.said[n..]),
            "after the cut {}",
            cut.name
        );
        assert_eq!(saved(&resumed.pipeline), saved(&original.pipeline));
    }
}

/// The command lent, said again after a pause, the first request forgone
/// and the longer one lent and unsettled; then settled; then its transcript
/// handed, which passes over the forgone one.
fn requests_script() -> Vec<(Option<&'static str>, Step)> {
    vec![
        (
            None,
            Box::new(|run: &mut Run| {
                run.phrase_and_command();
                run.until(Rec::is_transcribe);
                run.say(2_000, oww_test_data::command_s16());
                run.until(|r| matches!(r, Rec::Forgo(_)));
            }),
        ),
        (
            Some("with a request forgone and one unsettled"),
            Box::new(|run: &mut Run| {
                run.until(Rec::is_transcribe);
            }),
        ),
        (
            Some("with a request forgone and one settled"),
            Box::new(|run: &mut Run| {
                run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Settled(_))));
            }),
        ),
        (
            None,
            Box::new(|run: &mut Run| {
                run.now = s(1);
                run.transcript("what time is it");
                run.feed(4 * BLOCK);
            }),
        ),
    ]
}

#[test]
fn a_run_saved_with_requests_outstanding_says_the_same_after_restore() {
    let steps = requests_script();
    let mut original = Run::new(Mode::Wake);
    let mut cuts = Vec::new();
    for (i, (name, step)) in steps.iter().enumerate() {
        step(&mut original);
        if let Some(name) = name {
            cuts.push((
                i + 1,
                Cut {
                    name,
                    saved: saved(&original.pipeline),
                    said: original.said.clone(),
                    wave: original.wave.clone(),
                    next: original.next,
                    now: original.now,
                    announced: original.announced,
                    listening: original.listening,
                },
            ));
        }
    }
    assert!(
        original
            .said
            .iter()
            .any(|r| matches!(r, Rec::Requests(transcript_requests::Said::Unanswered(_))))
    );
    for (from, cut) in &cuts {
        let mut resumed = resumed(cut, config(Mode::Wake), models());
        assert_eq!(saved(&resumed.pipeline), cut.saved, "{}", cut.name);
        for (_, step) in &steps[*from..] {
            step(&mut resumed);
        }
        let n = cut.said.len();
        assert_eq!(
            debug(&resumed.said[n..]),
            debug(&original.said[n..]),
            "after the cut {}",
            cut.name
        );
    }
}

#[test]
fn a_restore_whose_request_is_off_the_beams_or_of_an_earlier_layout_is_refused() {
    let bytes = saved_mid_turn(base());
    // Behind the requests' mark: the count, then the first request's stream.
    let marks: Vec<usize> = bytes
        .windows(4)
        .enumerate()
        .filter_map(|(at, w)| (w == b"trq2").then_some(at))
        .collect();
    let [mark] = marks[..] else {
        panic!("one requests mark: {marks:?}");
    };
    let stream = mark + 4 + 8;
    assert_eq!(bytes[mark + 4..stream], 1_u64.to_le_bytes());
    assert_eq!(
        bytes[stream..stream + 4],
        turn_script::BEAMS.0.to_le_bytes()
    );
    let mut patched = bytes.clone();
    patched[stream..stream + 4].copy_from_slice(&turn_script::CAPTURED.0.to_le_bytes());
    refused_by(&patched, base(), spec(), Part::Requests);

    // A checkpoint of the build before the wake heads' windows were saved,
    // under its mark, is refused at the mark, and the pipeline is unchanged:
    // it saves what a fresh one saves and still takes this build's state.
    let saved_of = |pipeline: &Pipeline| {
        let mut out = Vec::new();
        pipeline.save(&mut out).unwrap();
        out
    };
    let fresh = saved_of(&Pipeline::new(base(), spec(), models_for(base().words)).unwrap());
    for mark in [b"tpl4", b"tpl5", b"tpl6", b"tpl7"] {
        let mut earlier = bytes.clone();
        earlier[..4].copy_from_slice(mark);
        let mut offered = Pipeline::new(base(), spec(), models_for(base().words)).unwrap();
        assert!(
            matches!(
                offered.restore(&earlier),
                Err(RestoreError::Refused {
                    part: Part::Pipeline,
                    ..
                })
            ),
            "a state of the earlier mark {mark:?}"
        );
        assert_eq!(saved_of(&offered), fresh, "unchanged by {mark:?}");
        offered.restore(&bytes).unwrap_or_else(|e| panic!("{e}"));
    }
    let mut taken = Pipeline::new(base(), spec(), models_for(base().words)).unwrap();
    taken.restore(&bytes).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn a_restore_into_a_pipeline_told_an_epoch_or_handed_anything_is_refused() {
    let mut original = Run::new(Mode::Wake);
    original.feed(4 * BLOCK);
    let bytes = saved(&original.pipeline);

    let mut told = Run::new(Mode::Wake);
    assert_eq!(told.pipeline.restore(&bytes), Err(RestoreError::NotAsBuilt));
    told.feed(4 * BLOCK);
    assert_eq!(debug(&told.said), debug(&original.said));

    let mut handed = Pipeline::new(config(Mode::Wake), spec(), models()).unwrap();
    handed
        .take(
            turn_pipeline::Input::Time,
            s(1),
            &mut |_: turn_pipeline::Said<'_>| {},
        )
        .unwrap();
    assert_eq!(handed.restore(&bytes), Err(RestoreError::NotAsBuilt));

    // Bytes left over are refused once every part is restored, which
    // leaves the pipeline unusable.
    let mut longer = bytes.clone();
    longer.push(0);
    let mut fresh = Pipeline::new(config(Mode::Wake), spec(), models()).unwrap();
    assert_eq!(
        fresh.restore(&longer),
        Err(RestoreError::LeftOver { bytes: 1 })
    );
    assert_eq!(fresh.restore(&bytes), Err(RestoreError::Unusable));
    assert!(fresh.save(&mut Vec::new()).is_err());
}

/// A second word, addressing [`SECOND`].
const ALEXA: Word<'static> = Word {
    name: "alexa",
    threshold: 0.5,
    meaning: Meaning::Address { route: SECOND },
    level_floor: None,
    phrase: "alexa",
};
const SECOND: &str = "second";
const RENAMED: &str = "other";
static JARVIS_ALEXA: [Word<'static>; 2] = [JARVIS, ALEXA];
static ALEXA_JARVIS: [Word<'static>; 2] = [ALEXA, JARVIS];
static JARVIS_ONLY: [Word<'static>; 1] = [JARVIS];
static JARVIS_RENAMED: [Word<'static>; 2] = [
    JARVIS,
    Word {
        meaning: Meaning::Address { route: RENAMED },
        ..ALEXA
    },
];
static JARVIS_ALEXA_HIGHER: [Word<'static>; 2] = [
    JARVIS,
    Word {
        threshold: 0.6,
        ..ALEXA
    },
];

/// The first route's channels, `announcements` and `contract` each present
/// where asked.
fn first_route(announcements: bool, contract: bool) -> (String, RouteChannels) {
    (
        ROUTE.to_owned(),
        RouteChannels {
            utterances: UTTERANCES.to_owned(),
            replies: REPLIES.to_owned(),
            wake: Some(WAKE.to_owned()),
            contract: contract.then(|| "brenn:pod.contract".to_owned()),
            announcements: announcements.then(|| ANNOUNCEMENTS.to_owned()),
        },
    )
}

/// The second route's channels under `name`, its replies on `replies`.
fn second_route(
    name: &str,
    replies: &str,
    announcements: bool,
    contract: bool,
) -> (String, RouteChannels) {
    (
        name.to_owned(),
        RouteChannels {
            utterances: "brenn:pod2.utterances".to_owned(),
            replies: replies.to_owned(),
            wake: None,
            contract: contract.then(|| "brenn:pod2.contract".to_owned()),
            announcements: announcements.then(|| "brenn:pod2.announcements".to_owned()),
        },
    )
}

fn routes(routes: Vec<(String, RouteChannels)>) -> Routes {
    Routes::new(routes, Vec::new()).unwrap()
}

/// The layout every saved state of these tests is of: [`JARVIS`] then
/// [`ALEXA`], the first route with an announcements channel and the second
/// with a contract.
fn two_routes() -> Routes {
    routes(vec![
        first_route(true, false),
        second_route(SECOND, "brenn:pod2.replies", false, true),
    ])
}

/// [`config`] under [`Mode::Wake`] with `words` and `routes`.
fn laid_out(words: &'static [Word<'static>], routes: Routes) -> Config<'static> {
    let mut c = config(Mode::Wake);
    c.words = words;
    c.routes = routes;
    c
}

fn models_for(words: &[Word<'_>]) -> Models {
    let heads: Vec<&str> = words.iter().map(|w| w.name).collect();
    Models {
        wake: oww_test_data::models_of(&heads).into(),
        ..models()
    }
}

fn base() -> Config<'static> {
    laid_out(&JARVIS_ALEXA, two_routes())
}

/// A run of `config` through the phrase and the command, its utterance lent:
/// what its pipeline saved there.
fn saved_mid_turn(config: Config<'static>) -> Vec<u8> {
    let words = config.words;
    let mut run = Run::built(config, models_for(words));
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    saved(&run.pipeline)
}

/// A pipeline of `config` refuses `bytes` with `refused`, and is left as
/// built: told the epoch and fed, it says what one never offered them says.
fn refused_and_as_built(bytes: &[u8], config: Config<'static>, refused: RestoreError) {
    let words = config.words;
    let mut offered = Pipeline::new(config.clone(), spec(), models_for(words)).unwrap();
    assert_eq!(offered.restore(bytes), Err(refused));
    let mut run = Run::of(offered, EPOCH, None);
    run.phrase_and_command();
    run.feed(60_000);
    let mut fresh = Run::built(config, models_for(words));
    fresh.phrase_and_command();
    fresh.feed(60_000);
    assert!(!run.said.is_empty());
    assert_eq!(debug(&run.said), debug(&fresh.said));
}

#[test]
fn a_restore_under_words_or_routes_laid_out_otherwise_is_refused_naming_them() {
    let bytes = saved_mid_turn(base());
    let cases = [
        (
            "two words exchanged",
            laid_out(&ALEXA_JARVIS, two_routes()),
            Layout::Words,
        ),
        (
            "another word count",
            laid_out(&JARVIS_ONLY, two_routes()),
            Layout::Words,
        ),
        (
            "two routes exchanged",
            laid_out(
                &JARVIS_ALEXA,
                routes(vec![
                    second_route(SECOND, "brenn:pod2.replies", false, true),
                    first_route(true, false),
                ]),
            ),
            Layout::Routes,
        ),
        (
            "a route renamed in place",
            laid_out(
                &JARVIS_RENAMED,
                routes(vec![
                    first_route(true, false),
                    second_route(RENAMED, "brenn:pod2.replies", false, true),
                ]),
            ),
            Layout::Routes,
        ),
        (
            "an announcements channel moved",
            laid_out(
                &JARVIS_ALEXA,
                routes(vec![
                    first_route(false, false),
                    second_route(SECOND, "brenn:pod2.replies", true, true),
                ]),
            ),
            Layout::Routes,
        ),
        (
            "a contract channel moved",
            laid_out(
                &JARVIS_ALEXA,
                routes(vec![
                    first_route(true, true),
                    second_route(SECOND, "brenn:pod2.replies", false, false),
                ]),
            ),
            Layout::Routes,
        ),
    ];
    for (name, config, layout) in cases {
        eprintln!("{name}");
        refused_and_as_built(&bytes, config, RestoreError::Layout(layout));
    }
}

#[test]
fn a_restore_under_another_beams_or_cancelled_stream_key_is_refused_naming_the_streams() {
    let bytes = saved_mid_turn(base());
    let mut beams = base();
    beams.front.beams = brenn_stage::StreamKey(beams.front.beams.0 + 100);
    let mut cancelled = base();
    cancelled.front.cancelled = brenn_stage::StreamKey(cancelled.front.cancelled.0 + 100);
    for (name, config) in [("beams", beams), ("cancelled", cancelled)] {
        eprintln!("{name}");
        refused_and_as_built(&bytes, config, RestoreError::Layout(Layout::Streams));
    }
}

#[test]
fn a_restore_under_another_capture_key_clock_or_microphone_is_refused_naming_it() {
    let bytes = saved_mid_turn(base());
    let mut captured = base();
    captured.front.captured = StreamKey(captured.front.captured.0 + 100);
    let mut clock = base();
    clock.front.clock = ClockSpec {
        id: ClockId(CLOCK.id.0 + 1),
        ..CLOCK
    };
    let mut mic = base();
    mic.mic = 0;
    let mut room_mic = base();
    room_mic.room_mic = 1;
    for (name, config, layout) in [
        ("capture", captured, Layout::Streams),
        ("clock", clock, Layout::Clock),
        ("mic", mic, Layout::Mic),
        ("room_mic", room_mic, Layout::RoomMic),
    ] {
        eprintln!("{name}");
        refused_and_as_built(&bytes, config, RestoreError::Layout(layout));
    }
}

/// Room in a retention for a front end of longer lags than the saved one's.
/// Its rings are restored after the stages each case changes, so the rings'
/// capacity is never what refuses.
const SLACK: usize = 4_096;

static THREE_ANGLES: [f32; 3] = [FRAC_PI_3, FRAC_PI_2, 2.0 * FRAC_PI_3];
static OTHER_ANGLES: [f32; 2] = [FRAC_PI_3, FRAC_PI_2];

/// A capture of the reference and `mics` microphones at the scripted rate
/// and format.
fn spec_of(mics: u8) -> StreamSpec<'static> {
    let roles: Vec<ChannelRole> = std::iter::once(ChannelRole::PlaybackReference)
        .chain((0..mics).map(|index| ChannelRole::Microphone { index }))
        .collect();
    StreamSpec::new(16_000, SampleFormat::S16Le, roles.leak()).unwrap()
}

/// A pipeline of `config` over `spec` refuses `bytes` part-way, naming
/// `part`, and is then unusable.
fn refused_by(bytes: &[u8], config: Config<'static>, spec: StreamSpec<'static>, part: Part) {
    let words = config.words;
    let mut offered = Pipeline::new(config, spec, models_for(words)).unwrap();
    let refused = offered.restore(bytes);
    assert!(
        matches!(refused, Err(RestoreError::Refused { part: p, .. }) if p == part),
        "{refused:?}"
    );
    assert_eq!(offered.restore(bytes), Err(RestoreError::Unusable));
}

#[test]
fn a_restore_under_another_shape_of_the_front_end_is_refused_naming_the_part() {
    let bytes = saved_mid_turn(base());
    let front = |part| Part::Front(part);
    let slack = || {
        let mut c = base();
        c.front.retain_frames += SLACK;
        c
    };

    let mut mics = slack();
    mics.front.array = LineArray::new(3, 4.0).unwrap();
    let mut partitions = slack();
    partitions.front.canceller_partitions = 2;
    let mut beams = slack();
    beams.front.beam_angles = &THREE_ANGLES;
    let mut angles = base();
    angles.front.beam_angles = &OTHER_ANGLES;
    // Two microphones 4 frames apart lag the beams 18 frames, and 1 frame
    // apart 17.
    let mut spacing = base();
    spacing.front.array = LineArray::new(2, 1.0).unwrap();
    for (name, config, spec, part) in [
        (
            "microphones",
            mics,
            spec_of(3),
            aec_beams_pipeline::Part::Canceller,
        ),
        (
            "partitions",
            partitions,
            spec(),
            aec_beams_pipeline::Part::Canceller,
        ),
        ("beams", beams, spec(), aec_beams_pipeline::Part::Beams),
        ("angles", angles, spec(), aec_beams_pipeline::Part::Beams),
        ("spacing", spacing, spec(), aec_beams_pipeline::Part::Beams),
    ] {
        eprintln!("{name}");
        refused_by(&bytes, config, spec, front(part));
    }
}

#[test]
fn a_restore_under_figures_the_saved_state_does_not_fit_is_refused_naming_the_part() {
    // Three blocks of 640 frames leave the reference's block of 256 holding
    // 128.
    let mut run = Run::built(base(), models_for(&JARVIS_ALEXA));
    run.feed(3 * BLOCK);
    let bytes = saved(&run.pipeline);

    let mut block = base();
    block.front.reference_block = 128;
    refused_by(
        &bytes,
        block,
        spec(),
        Part::Front(aec_beams_pipeline::Part::Reference),
    );

    // The saved standing volume is −3 dB.
    let mut bounds = base();
    bounds.volume.bounds.min_db = -2.0;
    bounds.volume.held_db = 0.0;
    refused_by(&bytes, bounds, spec(), Part::Volume);

    // A longer block that holds the 128, and other bounds that hold −3 dB,
    // are taken.
    let mut block = base();
    block.front.reference_block = 192;
    let mut bounds = base();
    bounds.volume.bounds.min_db = -4.0;
    bounds.volume.held_db = -4.0;
    for (name, config) in [("block", block), ("bounds", bounds)] {
        let words = config.words;
        let mut offered = Pipeline::new(config, spec(), models_for(words)).unwrap();
        offered
            .restore(&bytes)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

#[test]
fn a_restore_under_another_route_count_or_retention_is_refused_naming_the_part() {
    let bytes = saved_mid_turn(config(Mode::Wake));
    let mut more_routes = config(Mode::Wake);
    more_routes.routes = routes(vec![
        first_route(true, false),
        second_route(SECOND, "brenn:pod2.replies", false, false),
    ]);
    refused_and_as_built(&bytes, more_routes, RestoreError::Layout(Layout::Routes));

    let mut longer = config(Mode::Wake);
    longer.front.retain_frames += 1;
    refused_by(
        &bytes,
        longer,
        spec(),
        Part::Front(aec_beams_pipeline::Part::CapturedMics),
    );
}

#[test]
fn a_restore_under_the_same_layout_and_other_figures_is_taken() {
    let bytes = saved_mid_turn(base());
    let figures = laid_out(
        &JARVIS_ALEXA_HIGHER,
        routes(vec![
            first_route(true, false),
            second_route(SECOND, "brenn:pod2.answers", false, true),
        ]),
    );
    let mut offered = Pipeline::new(figures, spec(), models_for(&JARVIS_ALEXA_HIGHER)).unwrap();
    offered.restore(&bytes).unwrap_or_else(|e| panic!("{e}"));
    let mut said = Vec::new();
    offered
        .epoch_began(EPOCH, &mut |s: turn_pipeline::Said<'_>| {
            said.push(Rec::of(s))
        })
        .unwrap();
    assert!(said.is_empty());
    assert_eq!(saved(&offered), bytes);

    // Another own-playback mode, a shorter saying and another gain, over a
    // state saved in silence with no claim pending.
    // Fed on, it says something, and not what the same state restored under
    // the saved run's figures says: the new figures rule.
    let mut quiet = Run::new(Mode::Wake);
    quiet.feed(20 * BLOCK);
    let cut = Cut {
        name: "in silence under other figures",
        saved: saved(&quiet.pipeline),
        said: quiet.said.clone(),
        wave: quiet.wave.clone(),
        next: quiet.next,
        now: quiet.now,
        announced: quiet.announced,
        listening: quiet.listening,
    };
    let mut figures = config(Mode::Mute);
    figures.saying_frames /= 2;
    figures.wake_gain = 2.0;
    let mut under_new = resumed(&cut, figures, models());
    let mut under_saved = resumed(&cut, config(Mode::Wake), models());
    for run in [&mut under_new, &mut under_saved] {
        run.phrase_and_command();
        run.feed(60_000);
    }
    assert!(under_new.said.len() > cut.said.len());
    assert_ne!(debug(&under_new.said), debug(&under_saved.said));
}

/// [`config`] under [`Mode::Wake`] with a quiet of 48 000 frames, so that an
/// announcement's listen request waits across many blocks.
fn long_quiet() -> Config<'static> {
    let mut c = config(Mode::Wake);
    c.ledger.quiet_frames = 48_000;
    c
}

/// A run of [`long_quiet`] whose wake was heard and whose turn ended, then
/// an announcement that asked to listen played and four blocks fed after
/// it: the run, its listen request waiting.
fn listen_waiting() -> Run {
    let mut run = heard_and_answered(long_quiet(), "It is noon.");
    run.announced_and_played("The timer is done.<listen/>");
    run.feed(4 * BLOCK);
    run
}

/// Fed until the announcement's window opens, then four blocks more.
fn until_the_announcement_s_window(run: &mut Run) {
    run.until(|r| {
        matches!(
            r.capture(),
            Some(utterance_capture::Said::Opened(m))
                if m.body.opening == utterance_capture::Opening::Listen
        )
    });
    run.feed(4 * BLOCK);
}

#[test]
fn a_run_saved_while_an_announcement_s_listen_waits_says_the_same_after_restore() {
    let mut original = listen_waiting();
    assert!(
        !original
            .said
            .iter()
            .any(|r| matches!(r.announcements(), Some(announcements::Said::Listen { .. })))
    );
    let cut = Cut {
        name: "with an announcement's listen waiting",
        saved: saved(&original.pipeline),
        said: original.said.clone(),
        wave: original.wave.clone(),
        next: original.next,
        now: original.now,
        announced: original.announced,
        listening: original.listening,
    };
    until_the_announcement_s_window(&mut original);
    let mut resumed = resumed(&cut, long_quiet(), models());
    assert_eq!(saved(&resumed.pipeline), cut.saved);
    until_the_announcement_s_window(&mut resumed);
    let n = cut.said.len();
    assert!(
        original.said[n..]
            .iter()
            .any(|r| matches!(r.announcements(), Some(announcements::Said::Listen { .. })))
    );
    assert_eq!(debug(&resumed.said[n..]), debug(&original.said[n..]));
    assert_eq!(saved(&resumed.pipeline), saved(&original.pipeline));
}

#[test]
fn a_restore_whose_place_is_off_the_beams_is_refused_naming_the_announcements() {
    let bytes = saved(&listen_waiting().pipeline);
    // Behind the announcements' mark: the count minted, the count waiting,
    // none, then the place: its presence, its stream and its channel.
    let marks: Vec<usize> = bytes
        .windows(4)
        .enumerate()
        .filter_map(|(at, w)| (w == b"ann3").then_some(at))
        .collect();
    let [mark] = marks[..] else {
        panic!("one announcements mark: {marks:?}");
    };
    let place = mark + 4 + 8 + 8;
    assert_eq!(bytes[place], 1);
    assert_eq!(
        bytes[place + 1..place + 5],
        turn_script::BEAMS.0.to_le_bytes()
    );
    let mut channel = bytes.clone();
    channel[place + 5..place + 13].copy_from_slice(&99_u64.to_le_bytes());
    let mut stream = bytes.clone();
    stream[place + 1..place + 5].copy_from_slice(&turn_script::CAPTURED.0.to_le_bytes());
    for (name, patched) in [("channel", channel), ("stream", stream)] {
        eprintln!("{name}");
        refused_by(&patched, long_quiet(), spec(), Part::Announcements);
    }
    let mut taken = Pipeline::new(long_quiet(), spec(), models()).unwrap();
    taken.restore(&bytes).unwrap_or_else(|e| panic!("{e}"));
}

/// [`config`] under [`Mode::Wake`], every unmarked reply `off`, with the
/// least sustain capture's onset allows.
fn watched() -> Config<'static> {
    let mut c = config(Mode::Wake);
    c.speech.sustain = barge::Sustain {
        threshold: c.capture.onset,
        frames: c.capture.onset_frames,
    };
    c
}

/// What `run` holds now, as a cut named `name`.
fn cut_of(run: &Run, name: &'static str) -> Cut {
    Cut {
        name,
        saved: saved(&run.pipeline),
        said: run.said.clone(),
        wave: run.wave.clone(),
        next: run.next,
        now: run.now,
        announced: run.announced,
        listening: run.listening,
    }
}

/// Whether `r` is Barge's cut by a run of speech.
fn cut_by_speech(r: &Rec) -> bool {
    matches!(
        r,
        Rec::Barge {
            spared: None,
            speech: Some(_),
            ..
        }
    )
}

/// The command said over the reply, fed until a probability of the watch
/// counts.
fn into_a_run(run: &mut Run) {
    run.say(2_000, oww_test_data::command_s16());
    run.until(|r| matches!(r, Rec::Speech(p) if p.body.p >= 0.5));
}

/// Fed until the speech cuts the reply and the utterance that cut it is
/// lent.
fn to_the_cut(run: &mut Run) {
    run.until(cut_by_speech);
    run.until(Rec::is_transcribe);
}

/// A run of [`watched`] whose turn's reply carries `<barge speech="cut"/>`,
/// started and sounding, four blocks into its watch.
fn watching() -> Run {
    let mut run = Run::with(watched());
    run.dispatch();
    let turn = run.turn();
    run.taken(Taken::Published {
        purpose: Purpose::Utterance {
            route: ROUTE.to_owned(),
            turn: turn.clone(),
        },
        outcome: Ok(()),
    });
    run.taken(Taken::BusEvent(reply(format!(
        "<reply to=\"{turn}\"/><barge speech=\"cut\"/>It is noon."
    ))));
    run.voice(started(1));
    run.sound(60_000);
    run.feed(4 * BLOCK);
    run
}

/// What a run does after a cut.
type Rest = dyn Fn(&mut Run);

#[test]
fn a_run_saved_during_a_watch_a_mark_began_or_mid_run_says_the_same_after_restore() {
    let mut original = watching();
    assert!(original.said.iter().any(|r| matches!(r, Rec::Speech(_))));
    let in_the_watch = cut_of(&original, "during a watch a mark began");
    into_a_run(&mut original);
    assert!(!original.said.iter().any(cut_by_speech));
    let in_the_run = cut_of(&original, "with a run of speech in progress");
    to_the_cut(&mut original);

    let steps: [(&Cut, &Rest); 2] = [
        (&in_the_watch, &|run| {
            into_a_run(run);
            to_the_cut(run);
        }),
        (&in_the_run, &to_the_cut),
    ];
    for (cut, rest) in steps {
        let mut resumed = resumed(cut, watched(), models());
        assert_eq!(saved(&resumed.pipeline), cut.saved, "{}", cut.name);
        rest(&mut resumed);
        let n = cut.said.len();
        assert_eq!(
            debug(&resumed.said[n..]),
            debug(&original.said[n..]),
            "after the cut {}",
            cut.name
        );
        assert_eq!(saved(&resumed.pipeline), saved(&original.pipeline));
    }
}

#[test]
fn a_restore_whose_ear_is_off_the_beams_is_refused_naming_barge() {
    let bytes = saved(&watching().pipeline);
    // Behind the ear's mark: its stream, then its channel.
    let marks: Vec<usize> = bytes
        .windows(4)
        .enumerate()
        .filter_map(|(at, w)| (w == b"ear1").then_some(at))
        .collect();
    let [mark] = marks[..] else {
        panic!("one ear mark: {marks:?}");
    };
    let ear = mark + 4;
    assert_eq!(bytes[ear..ear + 4], turn_script::BEAMS.0.to_le_bytes());
    let mut channel = bytes.clone();
    channel[ear + 4..ear + 12].copy_from_slice(&99_u64.to_le_bytes());
    let mut stream = bytes.clone();
    stream[ear..ear + 4].copy_from_slice(&turn_script::CAPTURED.0.to_le_bytes());
    for (name, patched) in [("channel", channel), ("stream", stream)] {
        eprintln!("{name}");
        refused_by(&patched, watched(), spec(), Part::Barge);
    }
    let mut taken = Pipeline::new(watched(), spec(), models()).unwrap();
    taken.restore(&bytes).unwrap_or_else(|e| panic!("{e}"));
}

/// A saved state whose meter's position the microphones' ring does not hold
/// is restored, and the next block's showing refuses to meter it.
#[test]
fn a_meter_position_the_ring_does_not_hold_is_unmetered_at_the_next_showing() {
    let mut run = Run::new(Mode::Wake);
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    let bytes = saved(&run.pipeline);
    // The meter's position is the last eight bytes before the room stage's
    // mark.
    let marks: Vec<usize> = bytes
        .windows(4)
        .enumerate()
        .filter_map(|(at, w)| (w == b"rml1").then_some(at))
        .collect();
    let [mark] = marks[..] else {
        panic!("one room mark: {marks:?}");
    };
    let frame = u64::MAX / 2;
    let mut patched = bytes.clone();
    patched[mark - 8..mark].copy_from_slice(&frame.to_le_bytes());
    let mut pipeline = Pipeline::new(config(Mode::Wake), spec(), models()).unwrap();
    pipeline.restore(&patched).unwrap_or_else(|e| panic!("{e}"));
    let samples = vec![0_u8; BLOCK * 3 * 2];
    let block = InputBlock::new(spec(), run.next, &samples).unwrap();
    let got = pipeline.block(&block, &mut |_: turn_pipeline::Said<'_>| {});
    let Err(PipelineError::Unmetered { frame: at, held }) = got else {
        panic!("unmetered: {got:?}");
    };
    assert_eq!(at, frame);
    assert!(held.end() < frame, "{held}");
    assert_eq!(
        PipelineError::Unmetered { frame: at, held }.to_string(),
        format!(
            "the microphones' ring held {held}, not frame {frame}, which the room's meter had to \
             read"
        )
    );
}
