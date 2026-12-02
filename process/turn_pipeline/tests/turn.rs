//! The turn pipeline on the real scorers: the committed wake phrase and
//! command across two microphones, with the bus, the transcripts and the
//! plays' fates handed in by the test.
//!
//! **Clocks.** Every frame index here is of the capture's clock, [`CLOCK`],
//! in the epoch the test last stated; every reading is a [`Duration`] the
//! test keeps from zero.

use std::collections::VecDeque;
use std::f32::consts::FRAC_PI_3;
use std::num::NonZeroU32;
use std::time::Duration;

use aec_beams_pipeline::{Cause, PipelineError as FrontError, Said as FrontSaid};
use audio_input::{ChannelRole, Gap, InputBlock, LossCause, SampleFormat, StreamSpec};
use brain_codec::TurnRef;
use brain_link::{Purpose, RouteChannels, Routes};
use brenn_acoustics::array::LineArray;
use brenn_stage::{Address, Addressed, ClockId, ClockSpec, EpochId, FrameSource, Span, StreamKey};
use bus::{Body, CallFailure, Delivery, End, Event, Facts, Hold, Publish, Subscribed};
use openwakeword::{OWW_TIMING, WAKE_HEARD_SAMPLES};
use silero_vad::{SILERO_CHUNK, SILERO_TIMING, SileroModel};
use speech_probability::SpeechProbability;
use transcript::{Failure, FailureKind, Transcript};
use transcript_gate::{Decision, Provenance, Reason, Verdict};
use turn_ledger::{Answer, Notice, Voice, What};
use turn_pipeline::{
    BuildError, Config, Input, Models, Pipeline, PipelineError, Said, Stamp, Unreadable, Word,
};
use utterance_capture::{Closing, Opening, Utterance};
use wake_arbiter::{Ruling, SourceId};
use wake_policy::Meaning;
use wake_scoring_pipeline::ScoringError;

const ROLES: [ChannelRole; 3] = [
    ChannelRole::PlaybackReference,
    ChannelRole::Microphone { index: 0 },
    ChannelRole::Microphone { index: 1 },
];
const CAPTURED: StreamKey = StreamKey(7);
const BEAMS: StreamKey = StreamKey(9);
const CLOCK: ClockSpec = ClockSpec {
    id: ClockId(3),
    nominal_hz: NonZeroU32::new(16_000).unwrap(),
};
const EPOCH: EpochId = EpochId(0x00ab_cdef_0123_4567);
const NEXT_EPOCH: EpochId = EpochId(0x0011_2233_4455_6677);

const ROUTE: &str = "assistant";
const UTTERANCES: &str = "brenn:pod.utterances";
const REPLIES: &str = "brenn:pod.replies";
const WAKE: &str = "brenn:pod.wake";

/// The frames of each block handed.
const BLOCK: usize = 640;
/// Frames between the two microphones' copies of a clip.
const ACROSS: usize = 2;
/// Silence before the wake phrase.
const BEFORE: usize = 40_000;
/// Silence between the wake phrase's end and the command.
const PAUSE: usize = 8_000;
/// The most frames [`Run::until`] hands before it gives up.
const BUDGET: usize = 400_000;

const RESPONSE_WAIT: Duration = Duration::from_secs(10);
const AUDIBLE_WAIT: Duration = Duration::from_secs(5);
const QUIET_FRAMES: u64 = 1_600;

static ANGLES: [f32; 2] = [FRAC_PI_3, 2.0 * FRAC_PI_3];
const JARVIS: Word<'static> = Word {
    name: "hey_jarvis",
    threshold: 0.5,
    meaning: Meaning::Address { route: ROUTE },
    level_floor: None,
};
static WORDS: [Word<'static>; 1] = [JARVIS];

fn spec() -> StreamSpec<'static> {
    StreamSpec::new(16_000, SampleFormat::S16Le, &ROLES).unwrap()
}

fn routes() -> Routes {
    Routes::new(vec![(
        ROUTE.to_owned(),
        RouteChannels {
            utterances: UTTERANCES.to_owned(),
            replies: REPLIES.to_owned(),
            wake: Some(WAKE.to_owned()),
            contract: None,
        },
    )])
    .unwrap()
}

/// The configuration of every run, its retention at `retain_frames`.
fn configured(retain_frames: usize) -> Config<'static> {
    Config {
        front: aec_beams_pipeline::Config {
            captured: CAPTURED,
            cancelled: StreamKey(8),
            beams: BEAMS,
            clock: CLOCK,
            canceller_partitions: 1,
            canceller_drift: 0.99,
            array: LineArray::new(2, 4.0).unwrap(),
            beam_angles: &ANGLES,
            retain_frames,
            reference_block: 256,
            reference_floor: 0.0,
        },
        longest_block: BLOCK as u64,
        words: &WORDS,
        wake_gain: 1.0,
        mic: 1,
        saying_frames: 6_400,
        source: SourceId(5),
        listen_gain: 1.0,
        capture: utterance_capture::Figures {
            max_utterance_frames: 160_000,
            ..utterance_capture::Figures::PORTED
        },
        gate: transcript_gate::Figures::PORTED,
        ledger: turn_ledger::Config {
            pod: "pod".to_owned(),
            room: "kitchen".to_owned(),
            tag: "t".to_owned(),
            response_wait: RESPONSE_WAIT,
            continuation_wait: Duration::from_secs(12),
            quiet_frames: QUIET_FRAMES,
            audible_wait: AUDIBLE_WAIT,
        },
        routes: routes(),
    }
}

/// The least retention of `config`, summed here from its parts: the front
/// end's lags, the longest block, the reach back of the scoring and an
/// opening window, and the endpointing rule's hold.
fn least(config: &Config<'_>) -> u64 {
    let front = aec_beams_pipeline::Pipeline::new(config.front, spec()).unwrap();
    let rule = utterance_capture::Rule::new(config.capture).unwrap();
    front.canceller_timing().lag
        + front.beams_timing().lag
        + config.longest_block
        + config.saying_frames
        + OWW_TIMING.lag
        + WAKE_HEARD_SAMPLES
        + config.capture.wake_back_frames
        + SILERO_TIMING.context
        + rule.hold_frames(SILERO_CHUNK as u64)
}

/// The configuration of every run at the least retention it takes.
fn config() -> Config<'static> {
    let least = least(&configured(1_000_000));
    configured(least as usize)
}

fn models() -> Models {
    Models {
        wake: oww_test_data::models(),
        speech: SileroModel::from_bytes(silero_vad::GRAPH).unwrap(),
    }
}

fn s(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

fn spoken(text: &str) -> Transcript {
    Transcript {
        text: text.to_owned(),
        confidence: None,
    }
}

fn reply(body: String) -> Event {
    Event::Delivery(Delivery {
        channel: REPLIES.to_owned(),
        body: Body::Text(body),
        message_id: "00000000-0000-0000-0000-000000000001".to_owned(),
        sender: "system:brain".to_owned(),
        published_unix_ms: 1_700_000_000_000,
        seq: 1,
        dropped: 0,
    })
}

/// An outside input, owned, as [`Input`] carries it.
#[derive(Clone, Debug)]
enum Taken {
    Transcript {
        utterance: Address,
        heard: Result<Transcript, Failure>,
    },
    BusEvent(Event),
    BusEnded(End),
    Subscribed {
        channel: String,
        answer: Result<Subscribed, CallFailure>,
    },
    Published {
        purpose: Purpose,
        outcome: Result<(), CallFailure>,
    },
    Voice {
        turn: TurnRef,
        voice: Voice,
    },
    Time,
}

impl Taken {
    fn of(input: Input<'_>) -> Taken {
        match input {
            Input::Transcript { utterance, heard } => Taken::Transcript {
                utterance: *utterance,
                heard: heard.cloned().map_err(Clone::clone),
            },
            Input::BusEvent(event) => Taken::BusEvent(event.clone()),
            Input::BusEnded(end) => Taken::BusEnded(end.clone()),
            Input::Subscribed { channel, answer } => Taken::Subscribed {
                channel: channel.to_owned(),
                answer: answer.clone(),
            },
            Input::Published { purpose, outcome } => Taken::Published {
                purpose: purpose.clone(),
                outcome: outcome.clone(),
            },
            Input::Voice { turn, voice } => Taken::Voice {
                turn: turn.clone(),
                voice,
            },
            Input::Time => Taken::Time,
        }
    }
}

/// One thing the pipeline said, owned. A lent source is copied out: the
/// frames of the utterance's span on its channel.
#[derive(Debug)]
enum Rec {
    Front(FrontSaid),
    Wake {
        what: &'static str,
        address: Address,
    },
    Policy(String),
    Ruling {
        granted: bool,
    },
    Speech(Addressed<SpeechProbability>),
    SpeechClipped,
    Capture {
        epoch: EpochId,
        said: utterance_capture::Said,
    },
    Gate(Addressed<Decision>),
    Turn(turn_ledger::Said),
    Link(brain_link::Said),
    Transcribe {
        utterance: Addressed<Utterance>,
        frames: Vec<f32>,
        gain: f64,
        rate_hz: u32,
    },
    Subscribe(Hold),
    Publish {
        publish: Publish,
        purpose: Purpose,
    },
    Unread {
        utterance: Addressed<Utterance>,
        why: Unreadable,
    },
    Unplaced(TurnRef),
    Outside {
        stamp: Stamp,
        input: Taken,
    },
}

impl Rec {
    fn of(said: Said<'_>) -> Rec {
        match said {
            Said::Front(s) => Rec::Front(s),
            Said::Wake(s) => {
                let (what, address) = match &s {
                    wake_scoring_pipeline::Said::Score(m) => ("score", m.address),
                    wake_scoring_pipeline::Said::Claim(m) => ("claim", m.address),
                    wake_scoring_pipeline::Said::Crossing(m) => ("crossing", m.address),
                    wake_scoring_pipeline::Said::Clipped(m) => ("clipped", m.address),
                    wake_scoring_pipeline::Said::Reset(m) => ("reset", m.address),
                };
                Rec::Wake { what, address }
            }
            Said::Policy { epoch, said } => Rec::Policy(format!("{epoch:?} {said:?}")),
            Said::Ruling(r) => Rec::Ruling {
                granted: matches!(r, Ruling::Granted(_)),
            },
            Said::Speech { probability, .. } => Rec::Speech(probability),
            Said::SpeechClipped(_) => Rec::SpeechClipped,
            Said::Capture { epoch, said } => Rec::Capture { epoch, said },
            Said::Gate(d) => Rec::Gate(d),
            Said::Turn(s) => Rec::Turn(s),
            Said::Link(s) => Rec::Link(s),
            Said::Transcribe {
                utterance,
                frames,
                gain,
                rate_hz,
            } => {
                let span = utterance.address.span;
                assert_eq!(frames.stream(), utterance.address.stream);
                let mut copied = Vec::new();
                let mut at = span.start();
                while at < span.end() {
                    let piece =
                        frames.chunk(utterance.body.channel, Span::new(at, span.end()).unwrap());
                    copied.extend_from_slice(piece);
                    at += piece.len() as u64;
                }
                Rec::Transcribe {
                    utterance,
                    frames: copied,
                    gain,
                    rate_hz,
                }
            }
            Said::Subscribe(hold) => Rec::Subscribe(hold),
            Said::Publish { publish, purpose } => Rec::Publish { publish, purpose },
            Said::Unread { utterance, why } => Rec::Unread { utterance, why },
            Said::Unplaced { turn } => Rec::Unplaced(turn),
            Said::Outside { stamp, input } => Rec::Outside {
                stamp,
                input: Taken::of(input),
            },
        }
    }

    fn capture(&self) -> Option<utterance_capture::Said> {
        match self {
            Rec::Capture { said, .. } => Some(*said),
            _ => None,
        }
    }

    fn turn(&self) -> Option<&turn_ledger::Said> {
        match self {
            Rec::Turn(s) => Some(s),
            _ => None,
        }
    }

    fn link(&self) -> Option<&brain_link::Said> {
        match self {
            Rec::Link(s) => Some(s),
            _ => None,
        }
    }

    fn is_transcribe(&self) -> bool {
        matches!(self, Rec::Transcribe { .. })
    }
}

/// One capture call a run handed in: a block, by its first frame and its
/// bytes, or a gap.
enum Call {
    Block(u64, Vec<u8>),
    Gap(Gap),
}

/// One pipeline, what it said, and the capture it is fed: frames of the
/// three channels from `next`, silence past the end of `wave`.
struct Run {
    pipeline: Pipeline,
    said: Vec<Rec>,
    wave: VecDeque<[i16; 3]>,
    next: u64,
    calls: Vec<Call>,
    now: Duration,
}

impl Run {
    /// A pipeline of [`config`] told [`EPOCH`], which says nothing.
    fn new() -> Run {
        Run::with(config())
    }

    fn with(config: Config<'static>) -> Run {
        Run::built(config, models())
    }

    /// A pipeline of `config` and `models` told [`EPOCH`], which says
    /// nothing.
    fn built(config: Config<'static>, models: Models) -> Run {
        let pipeline = Pipeline::new(config, spec(), models).unwrap_or_else(|e| panic!("{e}"));
        let mut run = Run {
            pipeline,
            said: Vec::new(),
            wave: VecDeque::new(),
            next: 0,
            calls: Vec::new(),
            now: Duration::ZERO,
        };
        run.epoch(EPOCH);
        assert!(run.said.is_empty(), "{:?}", run.said);
        run
    }

    fn epoch(&mut self, epoch: EpochId) {
        let Run { pipeline, said, .. } = self;
        pipeline
            .epoch_began(epoch, &mut |s: Said<'_>| said.push(Rec::of(s)))
            .unwrap_or_else(|e| panic!("{e}"));
    }

    /// `clip` on microphone 1 from `after` frames past `next`, and on
    /// microphone 0 [`ACROSS`] frames later.
    fn say(&mut self, after: usize, clip: &[i16]) {
        let end = after + ACROSS + clip.len();
        if self.wave.len() < end {
            self.wave.resize(end, [0; 3]);
        }
        for (i, &sample) in clip.iter().enumerate() {
            self.wave[after + i][2] = sample;
            self.wave[after + ACROSS + i][1] = sample;
        }
    }

    /// The wake phrase after [`BEFORE`] frames and the command [`PAUSE`]
    /// frames after it.
    fn phrase_and_command(&mut self) {
        let phrase = oww_test_data::phrase_s16();
        self.say(BEFORE, phrase);
        self.say(BEFORE + phrase.len() + PAUSE, oww_test_data::command_s16());
    }

    /// The reference sounding a tone over the next `frames` frames.
    fn sound(&mut self, frames: usize) {
        if self.wave.len() < frames {
            self.wave.resize(frames, [0; 3]);
        }
        for (i, frame) in self.wave.iter_mut().take(frames).enumerate() {
            frame[0] = (8_000.0 * (i as f64 * 0.05).sin()) as i16;
        }
    }

    /// One block of [`BLOCK`] frames from `next`.
    fn block(&mut self) {
        let mut bytes = Vec::with_capacity(BLOCK * ROLES.len() * 2);
        for _ in 0..BLOCK {
            let frame = self.wave.pop_front().unwrap_or([0; 3]);
            for sample in frame {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
        }
        let block = InputBlock::new(spec(), self.next, &bytes).unwrap();
        let Run { pipeline, said, .. } = self;
        pipeline
            .block(&block, &mut |s: Said<'_>| said.push(Rec::of(s)))
            .unwrap_or_else(|e| panic!("{e}"));
        self.calls.push(Call::Block(self.next, bytes));
        self.next += BLOCK as u64;
    }

    /// `frames` frames, in blocks.
    fn feed(&mut self, frames: usize) {
        for _ in 0..frames.div_ceil(BLOCK) {
            self.block();
        }
    }

    /// Blocks until something said from now on is `what`: its index.
    fn until(&mut self, what: impl Fn(&Rec) -> bool) -> usize {
        let from = self.said.len();
        for _ in 0..BUDGET / BLOCK {
            if let Some(at) = self.said[from..].iter().position(&what) {
                return from + at;
            }
            self.block();
        }
        panic!("not said within {BUDGET} frames: {:?}", &self.said[from..]);
    }

    /// The capture lost `frames` frames at `next`, or broke there for
    /// `None`.
    fn gap(&mut self, frames: Option<u64>) {
        let gap = Gap {
            at_frame: self.next,
            frames,
            cause: LossCause::Overrun,
        };
        let Run { pipeline, said, .. } = self;
        pipeline
            .gap(&gap, &mut |s: Said<'_>| said.push(Rec::of(s)))
            .unwrap_or_else(|e| panic!("{e}"));
        self.calls.push(Call::Gap(gap));
        self.next += frames.unwrap_or(0);
    }

    /// One outside input handed at the reading `now`, through the operation
    /// that takes it: what that operation returned.
    fn take(&mut self, input: Taken) -> Result<(), PipelineError> {
        let now = self.now;
        let Run { pipeline, said, .. } = self;
        let sink = &mut |s: Said<'_>| said.push(Rec::of(s));
        match &input {
            Taken::Transcript { utterance, heard } => {
                pipeline.transcript(utterance, heard.as_ref(), now, sink)
            }
            Taken::BusEvent(event) => pipeline.bus_event(event, now, sink),
            Taken::BusEnded(end) => pipeline.bus_ended(end, now, sink),
            Taken::Subscribed { channel, answer } => {
                pipeline.subscribed(channel, answer.clone(), now, sink)
            }
            Taken::Published { purpose, outcome } => {
                pipeline.published(purpose.clone(), outcome.clone(), now, sink)
            }
            Taken::Voice { turn, voice } => pipeline.voice(turn, *voice, now, sink),
            Taken::Time => pipeline.time(now, sink),
        }
    }

    /// [`Run::take`], which must not refuse: what it said.
    fn taken(&mut self, input: Taken) -> &[Rec] {
        let from = self.said.len();
        self.take(input).unwrap_or_else(|e| panic!("{e}"));
        &self.said[from..]
    }

    /// [`Run::take`], which must refuse and say nothing: its error.
    fn refused(&mut self, input: Taken) -> PipelineError {
        let from = self.said.len();
        let error = self.take(input).expect_err("refused");
        assert_eq!(self.said.len(), from, "{:?}", &self.said[from..]);
        error
    }

    /// The utterance of the last [`Said::Transcribe`].
    fn lent(&self) -> Addressed<Utterance> {
        match self.said.iter().rev().find(|r| r.is_transcribe()) {
            Some(Rec::Transcribe { utterance, .. }) => *utterance,
            _ => panic!("nothing lent: {:?}", self.said),
        }
    }

    fn transcript(&mut self, text: &str) -> &[Rec] {
        let utterance = self.lent().address;
        self.taken(Taken::Transcript {
            utterance,
            heard: Ok(spoken(text)),
        })
    }

    /// The turn the last `Started` began.
    fn turn(&self) -> TurnRef {
        self.said
            .iter()
            .rev()
            .find_map(|r| match r.turn() {
                Some(turn_ledger::Said::Started { turn, .. }) => Some(turn.clone()),
                _ => None,
            })
            .expect("a turn started")
    }

    fn voice(&mut self, voice: Voice) -> &[Rec] {
        let turn = self.turn();
        self.taken(Taken::Voice { turn, voice })
    }
}

/// The index of the first record from `from` on that is `what`.
fn first(said: &[Rec], from: usize, what: impl Fn(&Rec) -> bool) -> usize {
    from + said[from..]
        .iter()
        .position(what)
        .unwrap_or_else(|| panic!("not said: {:?}", &said[from..]))
}

/// The pipeline heard the phrase and the command, and lent the utterance.
fn lent() -> Run {
    let mut run = Run::new();
    run.phrase_and_command();
    run.until(Rec::is_transcribe);
    run
}

/// [`lent`], then transcribed and dispatched: the turn started.
fn dispatched() -> Run {
    let mut run = lent();
    run.transcript("what time is it");
    run
}

/// [`dispatched`], sent, answered with `body` after the reply marker, and
/// its one play started.
fn answered(body: &str) -> Run {
    let mut run = dispatched();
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
    run.voice(Voice::Started);
    run
}

#[test]
fn a_whole_turn() {
    let mut run = lent();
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
    let settled = first(
        said,
        utterance,
        is_capture(|s| matches!(s, utterance_capture::Said::Settled(_))),
    );
    let asked = first(said, settled, |r| {
        matches!(r.turn(), Some(turn_ledger::Said::Transcribe(_)))
    });
    let lent_at = first(said, asked, Rec::is_transcribe);
    let Rec::Transcribe {
        utterance,
        frames,
        gain,
        rate_hz,
    } = &said[lent_at]
    else {
        unreachable!()
    };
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

    // The transcript dispatches; the publish leaves on the route's channel.
    let after = run.transcript("what time is it").to_vec_debug();
    assert!(after[0].starts_with("Outside"), "{after:?}");
    let said = &run.said;
    let gate = first(said, 0, |r| matches!(r, Rec::Gate(_)));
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
    assert_eq!(run.voice(Voice::Started).len(), 1);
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
    let mut run = answered("Anything else?<listen/>");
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
    run.now += s(1);
    run.transcript("and the date");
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
fn an_empty_transcript_and_a_failure_are_each_declined_and_start_no_turn() {
    let failure = Failure {
        kind: FailureKind::Unreachable,
        detail: "connection refused".to_owned(),
    };
    for (heard, reason) in [
        (Ok(spoken("  ")), Reason::Empty),
        (Err(failure), Reason::Failed(FailureKind::Unreachable)),
    ] {
        let mut run = lent();
        let utterance = run.lent().address;
        let said = run.taken(Taken::Transcript { utterance, heard });
        assert!(matches!(said[0], Rec::Outside { .. }));
        let Rec::Gate(decision) = &said[1] else {
            panic!("{said:?}")
        };
        assert_eq!(decision.body.verdict, Verdict::Decline(reason));
        assert_eq!(decision.address, utterance);
        assert!(said.iter().all(|r| r.turn().is_none()), "no turn: {said:?}");
    }
}

#[test]
fn each_outside_input_is_stamped_before_what_follows() {
    let mut run = Run::new();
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

    let mut replay = Run::new();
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
    let mut run = dispatched();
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

    let mut run = dispatched();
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
/// index of the first record after the gap.
fn settled_by(frames: Option<u64>) -> (Run, usize) {
    let mut run = Run::new();
    run.phrase_and_command();
    run.until(|r| matches!(r.capture(), Some(utterance_capture::Said::Utterance(_))));
    let from = run.said.len();
    run.gap(frames);
    let said = &run.said[from..];
    assert!(said.iter().any(|r| matches!(
        r.capture(),
        Some(utterance_capture::Said::Closed(c)) if c.body.reason == Closing::Discontinuity
    )));
    assert!(
        said.iter()
            .any(|r| matches!(r.turn(), Some(turn_ledger::Said::Transcribe(_)))),
        "{said:?}"
    );
    assert!(!said.iter().any(Rec::is_transcribe));
    let after = run.said.len();
    run.block();
    (run, after)
}

#[test]
fn a_loss_closes_the_window_and_the_utterance_it_settled_is_unread() {
    let (run, after) = settled_by(Some(1_600));
    let asked = run.said[..after]
        .iter()
        .rev()
        .find_map(|r| match r.turn() {
            Some(turn_ledger::Said::Transcribe(u)) => Some(*u),
            _ => None,
        })
        .unwrap();
    let unread: Vec<(Addressed<Utterance>, Unreadable)> = run.said[after..]
        .iter()
        .filter_map(|r| match r {
            Rec::Unread { utterance, why } => Some((*utterance, *why)),
            _ => None,
        })
        .collect();
    assert_eq!(unread, [(asked, Unreadable::NotHeld)]);
    assert!(!run.said[after..].iter().any(Rec::is_transcribe));
}

#[test]
fn an_utterance_a_break_settled_is_lent_at_the_next_showing() {
    let (run, after) = settled_by(None);
    assert!(
        !run.said[after..]
            .iter()
            .any(|r| matches!(r, Rec::Unread { .. }))
    );
    let lent = first(&run.said, after, Rec::is_transcribe);
    let Rec::Transcribe {
        utterance, frames, ..
    } = &run.said[lent]
    else {
        unreachable!()
    };
    assert_eq!(frames.len() as u64, utterance.address.span.len());
    assert!(utterance.address.span.end() <= run.next);
}

#[test]
fn a_new_epoch_ends_the_old_and_listening_goes_on_in_the_new() {
    let mut run = Run::new();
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
    assert!(
        said.iter()
            .any(|r| matches!(r.turn(), Some(turn_ledger::Said::Transcribe(_))))
    );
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
    run.block();
    let unread: Vec<Unreadable> = run.said[from..]
        .iter()
        .filter_map(|r| match r {
            Rec::Unread { why, .. } => Some(*why),
            _ => None,
        })
        .collect();
    assert_eq!(unread, [Unreadable::EpochEnded]);
    run.until(Rec::is_transcribe);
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
    let mut run = answered("Anything else?<listen/>");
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
    assert!(matches!(said.last().unwrap(), Rec::Unplaced(t) if *t == turn));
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
    let mut run = Run::new();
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
    let mut unstated = Pipeline::new(config(), spec(), models()).unwrap();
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
        matches!(refused, PipelineError::NotOldest { .. }),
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
        matches!(refused, PipelineError::NotOldest { .. }),
        "{refused}"
    );
    run.transcript("what time is it");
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
        turn: turn.clone(),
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
        wake: oww_test_data::models_with_a_broken_wake_head(),
        speech: SileroModel::from_bytes(silero_vad::GRAPH).unwrap(),
    };
    let mut run = Run::built(config(), models);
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
    let not_taken = Span::new(run.next, run.next + 1).unwrap();
    let Run { pipeline, said, .. } = &mut run;
    let sink = &mut |s: Said<'_>| said.push(Rec::of(s));
    let refused = [
        pipeline.epoch_began(NEXT_EPOCH, sink),
        pipeline.block(&block, sink),
        pipeline.gap(&gap, sink),
        pipeline.not_taken(not_taken, sink),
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
            turn: turn.clone(),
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
    let at = config();
    let least = least(&at);
    let built = Pipeline::new(at, spec(), models()).unwrap();
    assert_eq!(built.least_retain_frames(), least);
    assert!(matches!(
        refusal(configured(least as usize - 1)),
        BuildError::Retention { retain_frames, least: named }
            if retain_frames as u64 == least - 1 && named == least
    ));
}

#[test]
fn each_configuration_new_refuses_names_what_it_refused() {
    let base = config;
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
    c.front.reference_block = 0;
    expect(c, |e| matches!(e, BuildError::Front(_)));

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

    let mut c = base();
    c.ledger.continuation_wait = Duration::from_millis(12_500);
    expect(c, |e| matches!(e, BuildError::ContinuationWait { .. }));

    let mut c = base();
    c.saying_frames = 2_000_000;
    let least = least(&c);
    c.front.retain_frames = least as usize;
    expect(c, |e| matches!(e, BuildError::Pending { capacity: 64, .. }));
}
