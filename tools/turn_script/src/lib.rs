//! A scripted turn on the real scorers: the committed wake phrase and
//! command across two microphones, with the bus, the transcripts and the
//! plays' fates handed in by the test.
//!
//! **Clocks.** Every frame index here is of the capture's clock, [`CLOCK`],
//! in the epoch the test last stated; every reading is a [`Duration`] the
//! test keeps from zero. A [`Run`] hands its blocks consecutively from the
//! index it stands at, a gap moves that index by the frames it lost, and a
//! block dropped moves it by the block's frames.

use std::collections::VecDeque;
use std::f32::consts::FRAC_PI_3;
use std::num::NonZeroU32;
use std::time::Duration;

use aec_beams_pipeline::Said as FrontSaid;
use announcements::Owner;
use audio_input::{ChannelRole, DropCause, Gap, InputBlock, LossCause, SampleFormat, StreamSpec};
use brain_codec::{LevelAdmission, TurnRef};
use brain_link::{Purpose, RouteChannels, Routes};
use brenn_acoustics::array::LineArray;
use brenn_stage::{Address, Addressed, ClockId, ClockSpec, EpochId, Span, StreamKey};
use bus::{Body, CallFailure, Delivery, End, Event, Facts, Hold, Publish, Subscribed};
use openwakeword::heard_frames;
use openwakeword_embeddings::EMBEDDING_TIMING;
pub use own_playback::Mode;
use own_playback::PORTED_TAIL_FRAMES;
use recorded_series::Capture;
use reply_volume::Resolution;
use silero_vad::{SILERO_CHUNK, SILERO_TIMING, SileroModel};
use speech_probability::SpeechProbability;
use transcript::{Failure, FailureKind, Transcript};
use transcript_gate::Decision;
use turn_ledger::{Voice, What};
use turn_lines::{Detail, Started};
use turn_pipeline::{
    Config, Input, Models, Pipeline, PipelineError, Said, Stamp, Unreadable, Word,
};
use utterance_capture::Utterance;
use wake_arbiter::{Ruling, SourceId};
use wake_policy::Meaning;

pub const ROLES: [ChannelRole; 3] = [
    ChannelRole::PlaybackReference,
    ChannelRole::Microphone { index: 0 },
    ChannelRole::Microphone { index: 1 },
];
pub const CAPTURED: StreamKey = StreamKey(7);
pub const BEAMS: StreamKey = StreamKey(9);
pub const CLOCK: ClockSpec = ClockSpec {
    id: ClockId(3),
    nominal_hz: NonZeroU32::new(16_000).unwrap(),
};
pub const EPOCH: EpochId = EpochId(0x00ab_cdef_0123_4567);
pub const NEXT_EPOCH: EpochId = EpochId(0x0011_2233_4455_6677);

pub const ROUTE: &str = "assistant";
pub const UTTERANCES: &str = "brenn:pod.utterances";
pub const REPLIES: &str = "brenn:pod.replies";
pub const WAKE: &str = "brenn:pod.wake";
pub const ANNOUNCEMENTS: &str = "brenn:pod.announcements";

/// The frames of each block handed.
pub const BLOCK: usize = 640;
/// Frames between the two microphones' copies of a clip.
const ACROSS: usize = 2;
/// Silence before the wake phrase.
pub const BEFORE: usize = 40_000;
/// Silence between the wake phrase's end and the command.
pub const PAUSE: usize = 8_000;
/// The most frames [`Run::until`] hands before it gives up.
pub const BUDGET: usize = 400_000;

pub const RESPONSE_WAIT: Duration = Duration::from_secs(10);
pub const AUDIBLE_WAIT: Duration = Duration::from_secs(5);
/// How long an estimate of an interrupted reply waits for a decision.
pub const INTERRUPTION_WAIT: Duration = Duration::from_secs(30);
/// The length every play started by [`started`] is reported with.
pub const LENGTH: Duration = Duration::from_secs(1);

/// The start of the thing a turn asked `said`th, of [`LENGTH`].
pub fn started(said: u32) -> Voice {
    Voice::Started {
        said,
        length: LENGTH,
    }
}
const QUIET_FRAMES: u64 = 1_600;

static ANGLES: [f32; 2] = [FRAC_PI_3, 2.0 * FRAC_PI_3];
pub const JARVIS: Word<'static> = Word {
    name: "hey_jarvis",
    threshold: 0.5,
    meaning: Meaning::Address { route: ROUTE },
    level_floor: None,
    phrase: PHRASE,
};
static WORDS: [Word<'static>; 1] = [JARVIS];

pub fn spec() -> StreamSpec<'static> {
    StreamSpec::new(16_000, SampleFormat::S16Le, &ROLES).unwrap()
}

pub fn routes() -> Routes {
    Routes::new(
        vec![(
            ROUTE.to_owned(),
            RouteChannels {
                utterances: UTTERANCES.to_owned(),
                replies: REPLIES.to_owned(),
                wake: Some(WAKE.to_owned()),
                contract: None,
                announcements: Some(ANNOUNCEMENTS.to_owned()),
            },
        )],
        Vec::new(),
    )
    .unwrap()
}

/// The configuration of every run, its retention at `retain_frames`, under
/// the own-playback `mode` with the ported tail.
pub fn configured(retain_frames: usize, mode: Mode) -> Config<'static> {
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
        own_playback: own_playback::Figures {
            mode,
            tail_frames: PORTED_TAIL_FRAMES,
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
            interruption_wait: INTERRUPTION_WAIT,
        },
        volume: VOLUME,
        room_mic: 0,
        room: room_level::Figures::PORTED,
        routes: routes(),
        lifetimes: lifetimes(),
        speech: barge::Speech {
            unmarked: brain_codec::BargeSpeech::Off,
            sustain: barge::Sustain::PORTED,
        },
        announcements_waiting: announcements::PORTED_WAITING,
    }
}

/// The lifetimes every run judges messages by: 30 s, at most 300 s, as the
/// example settings state them.
pub fn lifetimes() -> brain_link::Lifetimes {
    brain_link::Lifetimes::new(Duration::from_secs(30), Duration::from_secs(300))
        .expect("valid lifetimes")
}

/// What a person says for [`JARVIS`].
pub const PHRASE: &str = "hey jarvis";

/// The volume state every run starts from: a standing volume of −3 dB
/// inside bounds of −30 to 6 dB, the automatic adjustment off.
pub const VOLUME: reply_volume::Config = reply_volume::Config {
    bounds: reply_volume::Bounds {
        min_db: -30.0,
        max_db: 6.0,
    },
    held_db: -3.0,
    auto: reply_volume::AutoPolicy {
        enabled: false,
        level_source: LevelAdmission::RawMic,
        k_ambient: 0.5,
        ambient_ref_dbfs: -50.0,
        min_db: -6.0,
        max_db: 6.0,
    },
};

/// The least retention of `config`, summed here from its parts: the front
/// end's lags, the longest block, the greater reach back of a grant's window
/// (the scoring's) and of a barge's (the speech rule's sustain, a chunk and
/// the preroll), the speech scorer's context, the endpointing rule's hold,
/// and the most a window's reading trails the ring for the playback
/// statement.
pub fn least(config: &Config<'_>) -> u64 {
    let front = aec_beams_pipeline::Pipeline::new(config.front, spec()).unwrap();
    let rule = utterance_capture::Rule::new(config.capture, None).unwrap();
    let wake = config.saying_frames
        + EMBEDDING_TIMING.lag
        + heard_frames(16)
        + config.capture.wake_back_frames;
    let barge = config.speech.sustain.frames + SILERO_CHUNK as u64 + config.capture.preroll_frames;
    front.canceller_timing().lag
        + front.beams_timing().lag
        + config.longest_block
        + wake.max(barge)
        + SILERO_TIMING.context
        + rule.hold_frames(SILERO_CHUNK as u64)
        + (config.front.reference_block as u64 - 1)
}

/// The configuration of every run under `mode`, at the least retention it
/// takes.
pub fn config(mode: Mode) -> Config<'static> {
    let least = least(&configured(1_000_000, mode));
    configured(least as usize, mode)
}

/// [`config`] under `mode` with the gate answering a failed wake with a
/// notice.
pub fn noticing(mode: Mode) -> Config<'static> {
    let mut config = config(mode);
    config.gate.notice_failed_wake = true;
    config
}

pub fn models() -> Models {
    Models {
        wake: oww_test_data::models().into(),
        speech: SileroModel::from_bytes(silero_vad::GRAPH).unwrap(),
    }
}

/// A settings statement of [`configured`] under [`Mode::Mute`], the
/// retention at `retain_frames`: every section a turn pipeline's process
/// reads, its services on the loopback address at ports nothing answers, its
/// word's head the pinned `hey_jarvis` as a file.
pub fn statement(retain_frames: usize) -> String {
    let model = settings::quoted(
        oww_test_data::head_path("hey_jarvis")
            .to_str()
            .expect("the head's path is UTF-8"),
    );
    format!(
        r#"
[front_end]
cancelled_stream_key = 8
beams_stream_key = {beams}
canceller_partitions = 1
canceller_drift = 0.99
array_mics = 2
array_spacing_frames = 4
beam_angles_deg = [60, 120]
retain_frames = {retain_frames}
reference_block_frames = 256
reference_floor = 0

[wake]
gain_db = 0
mic = 1

[[word]]
name = "hey_jarvis"
model = {model}
phrase = "hey jarvis"
threshold = 0.5
meaning = "address"
route = "{ROUTE}"
level_floor_db = "none"

[deciding]
saying_frames = 6400
source = 5

[listening]
gain_db = 0
wake_tail_frames = 8000
command_wait_frames = 128000
end_silence_frames = 19968

[transcription]
url = "http://127.0.0.1:9/"
model = "whisper"
wake_phrase = "prompt"

[gate]
no_speech_max = 0.2
avg_logprob_min = "none"

[turn]
room = "kitchen"
response_wait_ms = 10000
continuation_wait_s = 12
quiet_frames = 1600
audible_wait_ms = 5000
interruption_wait_s = 30
listen_wait_frames = 128000
lifetime_s = 30
max_lifetime_s = 300

[own_playback]
mode = "mute"
speech = "off"
speech_threshold = 0.6
speech_sustain_frames = 4096

[[route]]
name = "{ROUTE}"
utterances = "{UTTERANCES}"
replies = "{REPLIES}"
wake = "{WAKE}"

[bus]
url = "ws://127.0.0.1:9/attach"
token_file = "/run/token"
ident = "flex-1"
first_attach_ms = 5000

[speech]
url = "http://127.0.0.1:8/"
model = "kokoro"
voice = "af_heart"
notice_unsent = "Not sent."

[volume]
db = -3
min_db = -30
max_db = 6
room_mic = 0
auto = false
auto_source = "raw_mic"
k_ambient = 0.5
ambient_ref_dbfs = -50
auto_min_db = -6
auto_max_db = 6

[turn_record]
detail = "decisions"
budget_bytes = 1048576
file_bytes = 65536
checkpoint_every_frames = 9600000
checkpoint_budget_bytes = 536870912

[alerts]
repeat_after_ms = 900000
"#,
        beams = BEAMS.0,
    )
}

/// The header of a turn record of the recording `recorded_series` writes,
/// of `detail`, its ledger's tag `tag` and its readings' origin
/// `now_origin_mono_us`.
///
/// **Clocks.** The stream is [`CAPTURED`] on [`CLOCK`], in the recording's
/// epoch and boot as `recorded_series` states them; `now_origin_mono_us` is
/// a reading of [`turn_lines::NOW_CLOCK`] in that boot.
pub fn recorded_header(detail: Detail, tag: &str, now_origin_mono_us: u64) -> Started {
    let timebase = recorded_series::recording(&recorded_series::ROLES).timebase;
    Started {
        record_id: recorded_series::ID.to_owned(),
        stream_key: CAPTURED,
        clock_id: CLOCK.id,
        nominal_rate_hz: CLOCK.nominal_hz.get(),
        epoch_id: EpochId(recorded_series::EPOCH),
        epoch_first_seen_wall_us: timebase.epoch.first_seen_wall_us,
        host_boot_id: timebase.host_boot_id,
        now_origin_mono_us,
        turn_tag: tag.to_owned(),
        earlier_epochs: 0,
        detail,
    }
}

/// `calls` written into `capture` as a recording, `before` given the
/// capture before each call, by its position, and once more after the last.
///
/// **Clocks.** Each block is written where the capture stands, which must be
/// its first index; a gap is written as an overrun of the frames it lost; a
/// block dropped is written as a block of [`BLOCK`] frames the front end
/// dropped, with its cause.
pub fn recording_of(
    mut capture: Capture,
    calls: &[Call],
    mut before: impl FnMut(usize, &mut Capture),
) -> Vec<(String, Vec<u8>)> {
    for (i, call) in calls.iter().enumerate() {
        before(i, &mut capture);
        match call {
            Call::Block(first, bytes) => {
                assert_eq!(*first, capture.position());
                let samples: Vec<i16> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&b| i16::from_le_bytes(b))
                    .collect();
                capture.given(&samples);
            }
            Call::Gap(gap) => {
                assert_eq!(gap.cause, LossCause::Overrun);
                capture.gap(wire_frames::wide::LossCause::Overrun, gap.frames);
            }
            Call::Dropped(span, cause) => {
                assert_eq!(span.start(), capture.position());
                assert_eq!(span.len(), BLOCK as u64);
                capture.dropped_block(match cause {
                    DropCause::QueueFull => wire_frames::wide::FrontEndDropCause::QueueFull,
                    DropCause::CatchingUp => wire_frames::wide::FrontEndDropCause::CatchingUp,
                    other => panic!("a live front end does not drop a block {other}"),
                });
            }
        }
    }
    before(calls.len(), &mut capture);
    capture.end()
}

pub fn s(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

pub fn spoken(text: &str) -> Transcript {
    Transcript {
        text: text.to_owned(),
        confidence: None,
    }
}

/// The bus server's wall clock at the publish of every scripted delivery, in
/// milliseconds since the Unix epoch.
pub const PUBLISHED_UNIX_MS: i64 = 1_700_000_000_000;

/// The host's wall clock when every scripted delivery is read, in
/// milliseconds since the Unix epoch: 40 ms after [`PUBLISHED_UNIX_MS`].
pub const RECEIVED_UNIX_MS: i64 = PUBLISHED_UNIX_MS + 40;

/// A message id in the bus's hyphenated form, derived from what tells one
/// scripted message from another: equal parts, equal ids.
fn message_id(channel: &str, seq: u64, body: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let seq = seq.to_le_bytes();
    for byte in channel.bytes().chain([0]).chain(seq).chain(body.bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("00000000-0000-4000-8000-{:012x}", hash & 0xffff_ffff_ffff)
}

/// A text delivery of `body` on [`REPLIES`] at `seq` 1, published at
/// [`PUBLISHED_UNIX_MS`] and read at [`RECEIVED_UNIX_MS`], never parked. Its
/// id is derived from its body: two replies of one body are one message.
pub fn reply(body: String) -> Event {
    Event::Delivery(Delivery {
        channel: REPLIES.to_owned(),
        message_id: message_id(REPLIES, 1, &body),
        body: Body::Text(body),
        sender: "system:brain".to_owned(),
        published_unix_ms: PUBLISHED_UNIX_MS,
        released_unix_ms: None,
        received_unix_ms: RECEIVED_UNIX_MS,
        seq: 1,
        dropped: 0,
    })
}

/// A text delivery of `body` on [`ANNOUNCEMENTS`] at `seq` of its span,
/// published at [`PUBLISHED_UNIX_MS`] and read at [`RECEIVED_UNIX_MS`], never
/// parked. Its id is derived from `seq` and its body.
pub fn announcement(seq: u64, body: &str) -> Event {
    Event::Delivery(Delivery {
        channel: ANNOUNCEMENTS.to_owned(),
        body: Body::Text(body.to_owned()),
        message_id: message_id(ANNOUNCEMENTS, seq, body),
        sender: "system:brain".to_owned(),
        published_unix_ms: PUBLISHED_UNIX_MS,
        released_unix_ms: None,
        received_unix_ms: RECEIVED_UNIX_MS,
        seq,
        dropped: 0,
    })
}

/// The facts of every attachment a run is handed.
pub fn facts() -> Facts {
    Facts {
        session: "s-1".to_owned(),
        protocol: 6,
        max_body_bytes: 65_536,
        alert_granted: false,
    }
}

/// An outside input, owned, as [`Input`] carries it.
// TODO(reuse-replay-hand-input-copies-run-take-dispatch): `turn_lines::Input`
// is a second owned form with a conversion of its own from `Input`.
#[derive(Clone, Debug)]
pub enum Taken {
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
        owner: Owner,
        voice: Voice,
    },
    Time,
}

impl Taken {
    pub fn of(input: Input<'_>) -> Taken {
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
            Input::Voice { owner, voice } => Taken::Voice {
                owner: owner.clone(),
                voice,
            },
            Input::Time => Taken::Time,
        }
    }

    /// The [`Input`] it owns.
    fn borrowed(&self) -> Input<'_> {
        match self {
            Taken::Transcript { utterance, heard } => Input::Transcript {
                utterance,
                heard: heard.as_ref(),
            },
            Taken::BusEvent(event) => Input::BusEvent(event),
            Taken::BusEnded(end) => Input::BusEnded(end),
            Taken::Subscribed { channel, answer } => Input::Subscribed { channel, answer },
            Taken::Published { purpose, outcome } => Input::Published { purpose, outcome },
            Taken::Voice { owner, voice } => Input::Voice {
                owner,
                voice: *voice,
            },
            Taken::Time => Input::Time,
        }
    }
}

/// One thing the pipeline said, owned. A lent source is copied out: the
/// frames of the utterance's span on its channel.
#[derive(Clone, Debug)]
pub enum Rec {
    Front(FrontSaid),
    Wake {
        what: &'static str,
        address: Address,
    },
    Policy(String),
    Ruling {
        granted: bool,
    },
    /// What Barge said: under the grant's or the run of speech's address, of
    /// `owner`'s speech, `None` for a cut and the reason for a sparing;
    /// `speech` the ear for a run of speech's, `None` for a grant's.
    Barge {
        address: Address,
        owner: Owner,
        spared: Option<barge::Spared>,
        speech: Option<utterance_capture::Ear>,
    },
    BargeMark(barge::Marked<Owner>),
    Cut(Owner),
    Speech(Addressed<SpeechProbability>),
    SpeechClipped,
    Capture {
        epoch: EpochId,
        said: utterance_capture::Said,
    },
    Gate(Addressed<Decision>),
    Turn(turn_ledger::Said),
    Announcements(announcements::Said),
    Level {
        utterance: Address,
        level: brain_codec::Level,
    },
    AnnouncementLevel {
        announcement: announcements::Id,
        level: brain_codec::Level,
    },
    Volume(reply_volume::Said),
    Say {
        owner: Owner,
        said: u32,
        what: What,
        interruptible: bool,
        gain: Resolution,
    },
    Link(brain_link::Said),
    Requests(transcript_requests::Said),
    Forgo(Address),
    Transcribe {
        utterance: Addressed<Utterance>,
        frames: Vec<f32>,
        gain: f64,
        rate_hz: u32,
        /// The hint's word and phrase.
        hint: Option<(String, String)>,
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
    Unplaced(Owner),
    Outside {
        stamp: Stamp,
        input: Taken,
    },
}

impl Rec {
    pub fn of(said: Said<'_>) -> Rec {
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
            Said::Barge(Addressed { address, body }) => {
                let (owner, by, spared) = match body {
                    barge::Said::Cut { owner, by } => (owner, by, None),
                    barge::Said::Spared { owner, by, why } => (owner, by, Some(why)),
                };
                Rec::Barge {
                    address,
                    owner,
                    spared,
                    speech: match by {
                        barge::By::Wake(_) => None,
                        barge::By::Speech(ear) => Some(ear),
                    },
                }
            }
            Said::BargeMark(m) => Rec::BargeMark(m),
            Said::Cut { owner } => Rec::Cut(owner),
            Said::Speech { probability, .. } => Rec::Speech(probability),
            Said::SpeechClipped(_) => Rec::SpeechClipped,
            Said::Capture { epoch, said } => Rec::Capture { epoch, said },
            Said::Gate(d) => Rec::Gate(d),
            Said::Turn(s) => Rec::Turn(s),
            Said::Announcements(s) => Rec::Announcements(s),
            Said::Level { utterance, level } => Rec::Level { utterance, level },
            Said::AnnouncementLevel {
                announcement,
                level,
            } => Rec::AnnouncementLevel {
                announcement,
                level,
            },
            Said::Volume(s) => Rec::Volume(s),
            Said::Say {
                owner,
                said,
                what,
                interruptible,
                gain,
            } => Rec::Say {
                owner,
                said,
                what,
                interruptible,
                gain,
            },
            Said::Link(s) => Rec::Link(s),
            Said::Requests(s) => Rec::Requests(s),
            Said::Forgo { utterance } => Rec::Forgo(utterance),
            Said::Transcribe {
                utterance,
                frames,
                gain,
                rate_hz,
                hint,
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
                    hint: hint.map(|h| (h.word.to_owned(), h.phrase.as_str().to_owned())),
                }
            }
            Said::Subscribe(hold) => Rec::Subscribe(hold),
            Said::Publish { publish, purpose } => Rec::Publish { publish, purpose },
            Said::Unread { utterance, why } => Rec::Unread { utterance, why },
            Said::Unplaced { owner } => Rec::Unplaced(owner),
            Said::Outside { stamp, input } => Rec::Outside {
                stamp,
                input: Taken::of(input),
            },
        }
    }

    pub fn capture(&self) -> Option<utterance_capture::Said> {
        match self {
            Rec::Capture { said, .. } => Some(*said),
            _ => None,
        }
    }

    pub fn turn(&self) -> Option<&turn_ledger::Said> {
        match self {
            Rec::Turn(s) => Some(s),
            _ => None,
        }
    }

    pub fn announcements(&self) -> Option<&announcements::Said> {
        match self {
            Rec::Announcements(s) => Some(s),
            _ => None,
        }
    }

    /// The level said of an utterance: its address, and the level.
    pub fn level(&self) -> Option<(&Address, &brain_codec::Level)> {
        match self {
            Rec::Level { utterance, level } => Some((utterance, level)),
            _ => None,
        }
    }

    /// The room's level said when an announcement came up: its number, and
    /// the level.
    pub fn announcement_level(&self) -> Option<(announcements::Id, &brain_codec::Level)> {
        match self {
            Rec::AnnouncementLevel {
                announcement,
                level,
            } => Some((*announcement, level)),
            _ => None,
        }
    }

    pub fn volume(&self) -> Option<&reply_volume::Said> {
        match self {
            Rec::Volume(s) => Some(s),
            _ => None,
        }
    }

    /// The request to say something: what, and the gain resolved for it.
    pub fn say(&self) -> Option<(&What, &Resolution)> {
        match self {
            Rec::Say { what, gain, .. } => Some((what, gain)),
            _ => None,
        }
    }

    pub fn link(&self) -> Option<&brain_link::Said> {
        match self {
            Rec::Link(s) => Some(s),
            _ => None,
        }
    }

    pub fn is_transcribe(&self) -> bool {
        matches!(self, Rec::Transcribe { .. })
    }
}

/// One capture call a run handed in: a block, by its first frame and its
/// bytes, a gap, or the span of a block the front end dropped and why.
pub enum Call {
    Block(u64, Vec<u8>),
    Gap(Gap),
    Dropped(Span, DropCause),
}

/// `clip` laid into `wave`, frames of the three channels of [`spec`] from
/// the next frame to be handed: on microphone 1 from `after` frames on, and
/// on microphone 0 [`ACROSS`] frames later.
pub fn say(wave: &mut VecDeque<[i16; 3]>, after: usize, clip: &[i16]) {
    let end = after + ACROSS + clip.len();
    if wave.len() < end {
        wave.resize(end, [0; 3]);
    }
    for (i, &sample) in clip.iter().enumerate() {
        wave[after + i][2] = sample;
        wave[after + ACROSS + i][1] = sample;
    }
}

/// [`phrase_and_command_at`] after [`BEFORE`] frames.
pub fn phrase_and_command(wave: &mut VecDeque<[i16; 3]>) {
    phrase_and_command_at(wave, BEFORE);
}

/// The wake phrase laid into `wave` after `after` frames, as [`say`] lays
/// it, and the command [`PAUSE`] frames after it.
pub fn phrase_and_command_at(wave: &mut VecDeque<[i16; 3]>, after: usize) {
    let phrase = oww_test_data::phrase_s16();
    say(wave, after, phrase);
    say(
        wave,
        after + phrase.len() + PAUSE,
        oww_test_data::command_s16(),
    );
}

/// The reference of `wave` sounding a tone over its next `frames` frames.
pub fn sound(wave: &mut VecDeque<[i16; 3]>, frames: usize) {
    sound_at(wave, 0, frames);
}

/// The reference of `wave` sounding a tone over `frames` frames from
/// `after` frames on.
pub fn sound_at(wave: &mut VecDeque<[i16; 3]>, after: usize, frames: usize) {
    tone_at(wave, &[0], after, frames, 8_000, 0.05);
}

/// The room's sound laid into `wave`: a tone of peak `amplitude` on both
/// microphone channels and not on the reference, over `frames` frames from
/// `after` frames on. Laid before [`say`], whose clip replaces it over the
/// clip's span. Its level is [`tone_dbfs`] of `amplitude`.
pub fn room_at(wave: &mut VecDeque<[i16; 3]>, after: usize, frames: usize, amplitude: i16) {
    tone_at(wave, &[1, 2], after, frames, amplitude, 0.3);
}

/// A sine of peak `amplitude`, advancing `step` radians a frame, laid on
/// `channels` of `wave` over `frames` frames from `after` frames on,
/// lengthening `wave` with silence to reach them.
fn tone_at(
    wave: &mut VecDeque<[i16; 3]>,
    channels: &[usize],
    after: usize,
    frames: usize,
    amplitude: i16,
    step: f64,
) {
    if wave.len() < after + frames {
        wave.resize(after + frames, [0; 3]);
    }
    for (i, frame) in wave.iter_mut().skip(after).take(frames).enumerate() {
        let sample = (f64::from(amplitude) * (i as f64 * step).sin()) as i16;
        for &channel in channels {
            frame[channel] = sample;
        }
    }
}

/// The level of a tone of peak `amplitude` in 16 bits, dBFS at the samples'
/// scale of `[-1, 1)`: its mean square is half its peak's square.
pub fn tone_dbfs(amplitude: i16) -> f32 {
    let peak = f64::from(amplitude) / 32_768.0;
    (10.0 * (peak * peak / 2.0).log10()) as f32
}

/// A second sink of a [`Run`]'s: handed each thing the pipeline says, in the
/// order said, before the run keeps it.
pub type Tee = Box<dyn for<'a> FnMut(&Said<'a>)>;

/// One pipeline, what it said, and the capture it is fed: frames of the
/// three channels from `next`, silence past the end of `wave`.
pub struct Run {
    pub pipeline: Pipeline,
    pub said: Vec<Rec>,
    pub wave: VecDeque<[i16; 3]>,
    pub next: u64,
    pub calls: Vec<Call>,
    pub now: Duration,
    /// Handed each thing said through the run's own operations, when given.
    pub tee: Option<Tee>,
    /// The `seq` of the last delivery [`Run::announce`] handed in the span
    /// [`Run::attached`] opened.
    pub announced: u64,
    /// [`Run::attached`] has run: the link's holds are open.
    pub listening: bool,
}

/// The sink of one call: each thing said is handed to `tee`, when given,
/// then kept in `said`.
fn keep<'r>(tee: &'r mut Option<Tee>, said: &'r mut Vec<Rec>) -> impl FnMut(Said<'_>) + 'r {
    move |s: Said<'_>| {
        if let Some(tee) = tee {
            tee(&s);
        }
        said.push(Rec::of(s));
    }
}

impl Run {
    /// A pipeline of [`config`] under `mode` told [`EPOCH`], which says
    /// nothing.
    pub fn new(mode: Mode) -> Run {
        Run::with(config(mode))
    }

    pub fn with(config: Config<'static>) -> Run {
        Run::built(config, models())
    }

    /// A pipeline of `config` and `models` told [`EPOCH`], which says
    /// nothing.
    pub fn built(config: Config<'static>, models: Models) -> Run {
        Run::built_in(config, models, EPOCH, None)
    }

    /// A pipeline of `config` and `models` told `epoch`, which says
    /// nothing, its messages handed to `tee` where one is given.
    pub fn built_in(
        config: Config<'static>,
        models: Models,
        epoch: EpochId,
        tee: Option<Tee>,
    ) -> Run {
        let pipeline = Pipeline::new(config, spec(), models).unwrap_or_else(|e| panic!("{e}"));
        Run::of(pipeline, epoch, tee)
    }

    /// `pipeline`, built by the caller and fed nothing, told `epoch`, which
    /// says nothing, its messages handed to `tee` where one is given. The
    /// run's capture starts at frame 0 of that epoch.
    pub fn of(pipeline: Pipeline, epoch: EpochId, tee: Option<Tee>) -> Run {
        let mut run = Run {
            pipeline,
            said: Vec::new(),
            wave: VecDeque::new(),
            next: 0,
            calls: Vec::new(),
            now: Duration::ZERO,
            tee,
            announced: 0,
            listening: false,
        };
        run.epoch(epoch);
        assert!(run.said.is_empty(), "{:?}", run.said);
        run
    }

    pub fn epoch(&mut self, epoch: EpochId) {
        let Run {
            pipeline,
            said,
            tee,
            ..
        } = self;
        pipeline
            .epoch_began(epoch, &mut keep(tee, said))
            .unwrap_or_else(|e| panic!("{e}"));
    }

    /// [`say`] on the run's wave.
    pub fn say(&mut self, after: usize, clip: &[i16]) {
        say(&mut self.wave, after, clip);
    }

    /// [`phrase_and_command`] on the run's wave.
    pub fn phrase_and_command(&mut self) {
        phrase_and_command(&mut self.wave);
    }

    /// [`phrase_and_command_at`] on the run's wave.
    pub fn phrase_and_command_at(&mut self, after: usize) {
        phrase_and_command_at(&mut self.wave, after);
    }

    /// [`sound`] on the run's wave.
    pub fn sound(&mut self, frames: usize) {
        sound(&mut self.wave, frames);
    }

    /// [`sound_at`] on the run's wave.
    pub fn sound_at(&mut self, after: usize, frames: usize) {
        sound_at(&mut self.wave, after, frames);
    }

    /// [`room_at`] on the run's wave.
    pub fn room(&mut self, after: usize, frames: usize, amplitude: i16) {
        room_at(&mut self.wave, after, frames, amplitude);
    }

    /// One block of [`BLOCK`] frames from `next`.
    pub fn block(&mut self) {
        let mut bytes = Vec::with_capacity(BLOCK * ROLES.len() * 2);
        for _ in 0..BLOCK {
            let frame = self.wave.pop_front().unwrap_or([0; 3]);
            for sample in frame {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
        }
        let block = InputBlock::new(spec(), self.next, &bytes).unwrap();
        let Run {
            pipeline,
            said,
            tee,
            ..
        } = self;
        pipeline
            .block(&block, &mut keep(tee, said))
            .unwrap_or_else(|e| panic!("{e}"));
        self.calls.push(Call::Block(self.next, bytes));
        self.next += BLOCK as u64;
    }

    /// `frames` frames, in blocks.
    pub fn feed(&mut self, frames: usize) {
        for _ in 0..frames.div_ceil(BLOCK) {
            self.block();
        }
    }

    /// Blocks until something said from now on is `what`: its index.
    pub fn until(&mut self, what: impl Fn(&Rec) -> bool) -> usize {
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
    pub fn gap(&mut self, frames: Option<u64>) {
        let gap = Gap {
            at_frame: self.next,
            frames,
            cause: LossCause::Overrun,
        };
        let Run {
            pipeline,
            said,
            tee,
            ..
        } = self;
        pipeline
            .gap(&gap, &mut keep(tee, said))
            .unwrap_or_else(|e| panic!("{e}"));
        self.calls.push(Call::Gap(gap));
        self.next += frames.unwrap_or(0);
    }

    /// One block of [`BLOCK`] frames from `next` that the front end dropped
    /// for `cause`: its frames of the wave dropped, and the pipeline told.
    pub fn dropped(&mut self, cause: DropCause) {
        for _ in 0..BLOCK {
            self.wave.pop_front();
        }
        let span = Span::new(self.next, self.next + BLOCK as u64).unwrap();
        let Run {
            pipeline,
            said,
            tee,
            ..
        } = self;
        pipeline
            .dropped(span, cause, &mut keep(tee, said))
            .unwrap_or_else(|e| panic!("{e}"));
        self.calls.push(Call::Dropped(span, cause));
        self.next += BLOCK as u64;
    }

    /// A delivery on [`REPLIES`] handed to a run whose bus was never
    /// [`Run::attached`] attaches it first, so that the link takes the reply
    /// as live rather than as a row an earlier run may have acted on.
    /// An answer for [`REPLIES`] handed in by the caller counts as
    /// attached: a run that replays a recording hands its own.
    fn ready_for(&mut self, input: &Taken) {
        match input {
            Taken::Subscribed { channel, .. } if channel == REPLIES => {
                self.listening = true;
            }
            Taken::BusEvent(Event::Delivery(delivery))
                if delivery.channel == REPLIES && !self.listening =>
            {
                self.attached();
            }
            _ => {}
        }
    }

    /// One outside input handed at the reading `now` through
    /// [`Pipeline::take`]: what it returned.
    pub fn take(&mut self, input: Taken) -> Result<(), PipelineError> {
        let now = self.now;
        let Run {
            pipeline,
            said,
            tee,
            ..
        } = self;
        pipeline.take(input.borrowed(), now, &mut keep(tee, said))
    }

    /// [`Run::take`], which must not refuse: what it said.
    pub fn taken(&mut self, input: Taken) -> &[Rec] {
        self.ready_for(&input);
        let from = self.said.len();
        self.take(input).unwrap_or_else(|e| panic!("{e}"));
        &self.said[from..]
    }

    /// [`Run::take`], which must refuse and say nothing: its error.
    pub fn refused(&mut self, input: Taken) -> PipelineError {
        let from = self.said.len();
        let error = self.take(input).expect_err("refused");
        assert_eq!(self.said.len(), from, "{:?}", &self.said[from..]);
        error
    }

    /// The utterance of the last [`Said::Transcribe`].
    pub fn lent(&self) -> Addressed<Utterance> {
        match self.said.iter().rev().find(|r| r.is_transcribe()) {
            Some(Rec::Transcribe { utterance, .. }) => *utterance,
            _ => panic!("nothing lent: {:?}", self.said),
        }
    }

    /// The hint of the last [`Said::Transcribe`]: its word and phrase.
    pub fn hint(&self) -> Option<(&str, &str)> {
        match self.said.iter().rev().find(|r| r.is_transcribe()) {
            Some(Rec::Transcribe { hint, .. }) => {
                hint.as_ref().map(|(w, p)| (w.as_str(), p.as_str()))
            }
            _ => panic!("nothing lent: {:?}", self.said),
        }
    }

    pub fn transcript(&mut self, text: &str) -> &[Rec] {
        let utterance = self.lent().address;
        self.taken(Taken::Transcript {
            utterance,
            heard: Ok(spoken(text)),
        })
    }

    /// The transcriber's failure of `kind` on the utterance last lent.
    pub fn failed(&mut self, kind: FailureKind) -> &[Rec] {
        let utterance = self.lent().address;
        self.taken(Taken::Transcript {
            utterance,
            heard: Err(Failure {
                kind,
                detail: "connection refused".to_owned(),
            }),
        })
    }

    /// The turn the last `Started` began.
    pub fn turn(&self) -> TurnRef {
        self.said
            .iter()
            .rev()
            .find_map(|r| match r.turn() {
                Some(turn_ledger::Said::Started { turn, .. }) => Some(turn.clone()),
                _ => None,
            })
            .expect("a turn started")
    }

    pub fn voice(&mut self, voice: Voice) -> &[Rec] {
        let owner = Owner::Turn(self.turn());
        self.taken(Taken::Voice { owner, voice })
    }

    /// The bus attached and both of the route's holds answered open, nothing
    /// replayed: what was said. A new span of the announcements hold starts.
    pub fn attached(&mut self) -> &[Rec] {
        let from = self.said.len();
        self.taken(Taken::BusEvent(Event::Attached(facts())));
        for channel in [REPLIES, ANNOUNCEMENTS] {
            self.taken(Taken::Subscribed {
                channel: channel.to_owned(),
                answer: Ok(Subscribed::Open {
                    replay_count: 0,
                    gap: None,
                }),
            });
        }
        self.announced = 0;
        self.listening = true;
        &self.said[from..]
    }

    /// A delivery of `body` on [`ANNOUNCEMENTS`] at the next `seq` of the
    /// span [`Run::attached`] opened: what was said.
    pub fn announce(&mut self, body: &str) -> &[Rec] {
        self.announced += 1;
        let event = announcement(self.announced, body);
        self.taken(Taken::BusEvent(event))
    }

    /// The announcement the stage last took.
    pub fn announcement(&self) -> announcements::Id {
        self.said
            .iter()
            .rev()
            .find_map(|r| match r.announcements() {
                Some(announcements::Said::Taken { announcement, .. }) => Some(*announcement),
                _ => None,
            })
            .expect("an announcement taken")
    }

    /// What became of the thing `owner` asked to be said: what was said.
    pub fn voice_of(&mut self, owner: Owner, voice: Voice) -> &[Rec] {
        self.taken(Taken::Voice { owner, voice })
    }

    /// An announcement of `body` delivered, said at a reading a second on,
    /// and its play started, sounded on the reference over 3 200 frames and
    /// played whole: the announcement.
    pub fn announced_and_played(&mut self, body: &str) -> announcements::Id {
        self.announce(body);
        self.now += s(1);
        self.taken(Taken::Time);
        let id = self.announcement();
        self.voice_of(Owner::Announcement(id), started(1));
        self.sound(3_200);
        self.feed(3_200);
        self.voice_of(Owner::Announcement(id), Voice::Played);
        id
    }

    /// The phrase and the command heard, until the utterance is lent.
    pub fn hear_command(&mut self) {
        self.phrase_and_command();
        self.until(Rec::is_transcribe);
    }

    /// The utterance last lent, its answer held: blocks until capture
    /// settles it, then [`Taken::Time`] at the run's reading. What the time
    /// said, the decision on the utterance among it.
    ///
    /// # Panics
    ///
    /// Where the last thing the requests said is not
    /// [`transcript_requests::Said::InHand`] of the utterance last lent,
    /// naming what was: an utterance already settled when its answer came
    /// was decided on in the answer's call.
    pub fn decided(&mut self) -> &[Rec] {
        let lent = self.lent();
        let held = self
            .said
            .iter()
            .rposition(|r| matches!(r, Rec::Requests(_)));
        let last = held.map(|at| &self.said[at]);
        assert!(
            matches!(
                last,
                Some(Rec::Requests(transcript_requests::Said::InHand(u))) if *u == lent
            ),
            "the answer to the utterance last lent is not held: {last:?}"
        );
        let settles = |r: &Rec| {
            matches!(
                r.capture(),
                Some(utterance_capture::Said::Settled(m))
                    if m.stream == lent.address.stream && m.span == lent.address.span
            )
        };
        let held = held.expect("held");
        if !self.said[held..].iter().any(settles) {
            self.until(settles);
        }
        self.taken(Taken::Time)
    }

    /// [`Run::hear_command`], then transcribed, the utterance settled and
    /// dispatched at the reading after: the turn started.
    pub fn dispatch(&mut self) {
        self.hear_command();
        self.transcript("what time is it");
        self.decided();
    }

    /// The waiting turn's publish answered, its reply `body` taken after the
    /// reply marker and its one play started.
    pub fn answer(&mut self, body: &str) {
        let turn = self.turn();
        self.taken(Taken::Published {
            purpose: Purpose::Utterance {
                route: ROUTE.to_owned(),
                turn: turn.clone(),
            },
            outcome: Ok(()),
        });
        self.taken(Taken::BusEvent(reply(format!(
            "<reply to=\"{turn}\"/>{body}"
        ))));
        self.voice(started(1));
    }

    /// The bus attached, [`Run::dispatch`], [`Run::answer`] with `body`, the
    /// reply sounded on the reference over 3 200 frames and played whole,
    /// until the turn ended.
    pub fn heard_and_answered(&mut self, body: &str) {
        self.attached();
        self.dispatch();
        self.answer(body);
        self.sound(3_200);
        self.feed(3_200);
        self.voice(Voice::Played);
        self.until(|r| matches!(r.turn(), Some(turn_ledger::Said::Ended { .. })));
    }
}

/// A pipeline of `config`, [`Run::heard_and_answered`] with `body`.
pub fn heard_and_answered(config: Config<'static>, body: &str) -> Run {
    let mut run = Run::with(config);
    run.heard_and_answered(body);
    run
}

/// The index of the first record from `from` on that is `what`.
pub fn first(said: &[Rec], from: usize, what: impl Fn(&Rec) -> bool) -> usize {
    from + said[from..]
        .iter()
        .position(what)
        .unwrap_or_else(|| panic!("not said: {:?}", &said[from..]))
}

/// The pipeline under `mode`, [`Run::hear_command`]: the utterance lent.
pub fn lent(mode: Mode) -> Run {
    let mut run = Run::new(mode);
    run.hear_command();
    run
}

/// The pipeline under `mode`, [`Run::dispatch`]: the turn started.
pub fn dispatched(mode: Mode) -> Run {
    let mut run = Run::new(mode);
    run.dispatch();
    run
}

/// [`dispatched`], then [`Run::answer`] with `body`.
pub fn answered(mode: Mode, body: &str) -> Run {
    let mut run = dispatched(mode);
    run.answer(body);
    run
}
