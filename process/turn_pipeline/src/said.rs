//! What the pipeline says, the outside inputs it takes in, and why it refuses.

use std::fmt;
use std::time::Duration;

use aec_beams_pipeline::{PipelineError as FrontError, Said as FrontSaid};
use announcements::Owner;
use brain_link::{Purpose, UnaskedPurpose};
use brenn_acoustics::activity::ActivityError;
use brenn_stage::saved::Refused;
use brenn_stage::{
    Address, Addressed, ClockError, EpochId, FrameSource, MessageSink, Span, SpanError,
};
use bus::{CallFailure, End, Event, Hold, Publish, Subscribed};
use reply_volume::Resolution;
use room_level::RoomError;
use silero_vad::SileroError;
use speech_probability::SpeechProbability;
use transcript::{Failure, PhraseError, Transcript};
use transcript_gate::Decision;
use turn_ledger::{Misuse, Voice, What};
use utterance_capture::{CaptureError, Ear, Utterance};
use wake_arbiter::Ruling;
use wake_hint::{Hint, UnknownWord};
use wake_policy::PolicyError;
use wake_scoring_pipeline::{Clipped, ScoringError};

/// Where a call of the pipeline's says what it says.
pub trait Sink: for<'a> MessageSink<Said<'a>> {}

impl<S: for<'a> MessageSink<Said<'a>>> Sink for S {}

/// One thing the pipeline says, through the sink of the call in which it
/// happened.
///
/// **Clocks.** Every message about frames carries its full address: the
/// stream, the epoch of its clock it was said in, and a span of that clock in
/// that epoch, all the capture's clock here. A message of a stage that
/// carries a stream and span and no epoch is said beside the epoch it was
/// said in ([`Said::Policy`], [`Said::Capture`]). The ledger's and the
/// link's messages carry what those stages state of clocks; a token, a route,
/// a text and a bus message are on no clock. [`Said::Outside`] sets a frame
/// index beside a reading of the host's clock, as [`Stamp`] states.
pub enum Said<'a> {
    /// What the front end said.
    Front(FrontSaid),
    /// What the wake scoring said.
    Wake(wake_scoring_pipeline::Said<'a>),
    /// What the wake policy said, of claims in `epoch`.
    Policy {
        epoch: EpochId,
        said: wake_policy::Said<'a>,
    },
    /// The arbiter's ruling on a request.
    Ruling(Ruling<'a>),
    /// What Barge said over an owner's speech in progress, a turn's reply or
    /// an announcement: of a grant, under the grant's address, said after the
    /// grant's [`Said::Ruling`] and before anything the grant leads to; or of
    /// a run of speech over a turn's reply, under the run's address, said
    /// after the [`Said::Speech`] that completed it and before anything the
    /// cut leads to.
    Barge(Addressed<barge::Said<'a, Owner, Ear>>),
    /// What Barge said of a `<barge/>` mark in a reply taken for a turn, said
    /// after the reply's [`turn_ledger::Said::Segment`] and its
    /// [`Said::Volume`], and before its speech's [`Said::Say`]. On no clock.
    BargeMark(barge::Marked<Owner>),
    /// One speech probability of `channel` of the stream listened on, scored
    /// for an open window or for a watch over a reply.
    Speech {
        channel: usize,
        probability: Addressed<SpeechProbability>,
    },
    /// Samples that saturated when a window's channel was converted for the
    /// speech scorer, over the span read in one call.
    SpeechClipped(Addressed<Clipped>),
    /// What utterance capture said, of frames in `epoch`.
    Capture {
        epoch: EpochId,
        said: utterance_capture::Said,
    },
    /// The transcript gate's decision on an utterance.
    Gate(Addressed<Decision>),
    /// What the turn ledger said, every one, for the record; the request its
    /// [`turn_ledger::Said::Say`] makes is [`Said::Say`], said after it.
    Turn(turn_ledger::Said),
    /// What the announcements stage said, every one, for the record; the
    /// request its [`announcements::Said::Say`] makes is [`Said::Say`], said
    /// after it, and its [`announcements::Said::Cut`] is [`Said::Cut`].
    Announcements(announcements::Said),
    /// The level the room stage said of `utterance`, a dispatch's or a
    /// notice's, said after its [`Said::Gate`] and before what the ledger
    /// says of the decision, which carries it.
    Level {
        utterance: Address,
        level: brain_codec::Level,
    },
    /// The room's level as last heard when `announcement` came up, said after
    /// its [`Said::Announcements`] `Say` and before its [`Said::Say`], whose
    /// gain was resolved against it. `level.speech_dbfs` is `None`: an
    /// announcement answers no speech. On no frame of its own:
    /// `ambient.age_ms` counts the capture clock's frames at its nominal rate
    /// back from the last reading the room stage took, grown by the host's
    /// clock where `carried`.
    AnnouncementLevel {
        announcement: announcements::Id,
        level: brain_codec::Level,
    },
    /// What the volume state said of a `<volume/>` mark: one in a reply taken
    /// for a turn, said after the reply's [`turn_ledger::Said::Segment`] and
    /// before its speech's [`Said::Say`]; or one in an announcement, said
    /// after its [`announcements::Said::Began`] and before its speech's
    /// [`Said::Say`].
    Volume(reply_volume::Said),
    /// A request: say `what`, owned by `owner`, at `gain`, the volume state's
    /// resolution of the gain of this one play. Answered through
    /// [`Input::Voice`] by exactly one of [`Voice::Played`], [`Voice::Cut`]
    /// and [`Voice::Lost`]. `said` is the owner's count of the things it
    /// asked, which its play's [`Voice::Started`] names: the ledger's count
    /// for a turn, and 1 for an announcement, which asks for one text.
    Say {
        owner: Owner,
        said: u32,
        what: What,
        interruptible: bool,
        gain: Resolution,
    },
    /// A request: everything held to be said of `owner` goes, whatever is
    /// playing and whatever waits. Answered by no message of its own: each
    /// thing `owner` asked is still answered through [`Input::Voice`], as its
    /// [`Said::Say`] states.
    Cut { owner: Owner },
    /// What the brain link said, every one.
    Link(brain_link::Said),
    /// What the transcript requests said, every one, for the record. On no
    /// clock beyond the addresses it carries.
    Requests(transcript_requests::Said),
    /// A request: transcribe `utterance`, an utterance capture has said and
    /// not necessarily settled. Answered by one [`Input::Transcript`], in the
    /// order asked, unless a [`Said::Forgo`] names it first, after which it is
    /// answered or not.
    ///
    /// `frames` holds the utterance's whole span on `utterance.body.channel`,
    /// consecutive, none missing, and is read before the sink returns.
    /// `gain` is the factor every frame of the span was converted at for the
    /// speech scorer, so its clipping is already said as
    /// [`Said::SpeechClipped`] and none of its samples is not finite.
    /// `rate_hz` is the nominal rate of the listened stream's clock: a reader
    /// that makes a `transcript::Audio` converts the span at `gain`, as
    /// `wake_scoring_pipeline::channel_to_s16` does, and states `rate_hz`.
    ///
    /// `hint` is the wake hints' answer when the utterance is asked for: for
    /// an utterance of a grant's first window, the word whose saying holds
    /// the grant's wake end and its phrase, where no second word was claimed
    /// within the hints' window of that sound; `None` otherwise. A reader
    /// hands `hint`'s phrase to the transcriber with the audio, as a
    /// statement that the audio holds those words. On no clock.
    Transcribe {
        utterance: Addressed<Utterance>,
        frames: &'a dyn FrameSource<f32>,
        gain: f64,
        rate_hz: u32,
        hint: Option<Hint<'a>>,
    },
    /// A request: the transcript of `utterance`, asked by an earlier
    /// [`Said::Transcribe`] and not answered, is no longer wanted: capture
    /// withdrew it. Whoever transcribes does not send to the service a request
    /// it has not begun, and gives it no answer; one it has begun it answers
    /// as any other. Nothing is told to the pipeline of a request forgone and
    /// not sent: the next answer passes over it.
    Forgo { utterance: Address },
    /// A request: subscribe. Answered by one [`Input::Subscribed`] with
    /// the hold's channel.
    Subscribe(Hold),
    /// A request: publish. Answered by one [`Input::Published`] with
    /// `purpose`.
    Publish { publish: Publish, purpose: Purpose },
    /// An utterance, said and not necessarily settled, whose frames cannot
    /// be lent whole. Nothing is asked for it.
    Unread {
        utterance: Addressed<Utterance>,
        why: Unreadable,
    },
    /// A listen request of `owner`'s, said just before, opened no window:
    /// the ledger's [`turn_ledger::Said::Listen`] of a turn or the
    /// announcements' [`announcements::Said::Listen`] of an announcement.
    /// The stream to listen on has had no frame shown in the epoch its clock
    /// is in.
    Unplaced { owner: Owner },
    /// An outside input, as it was taken in, said before anything that
    /// follows from it.
    Outside { stamp: Stamp, input: Input<'a> },
}

/// A lent source is shown by its stream, channels and the frames it holds.
impl fmt::Debug for Said<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Front(s) => f.debug_tuple("Front").field(s).finish(),
            Self::Wake(s) => f.debug_tuple("Wake").field(s).finish(),
            Self::Policy { epoch, said } => f
                .debug_struct("Policy")
                .field("epoch", epoch)
                .field("said", said)
                .finish(),
            Self::Ruling(s) => f.debug_tuple("Ruling").field(s).finish(),
            Self::Barge(s) => f.debug_tuple("Barge").field(s).finish(),
            Self::BargeMark(s) => f.debug_tuple("BargeMark").field(s).finish(),
            Self::Speech {
                channel,
                probability,
            } => f
                .debug_struct("Speech")
                .field("channel", channel)
                .field("probability", probability)
                .finish(),
            Self::SpeechClipped(s) => f.debug_tuple("SpeechClipped").field(s).finish(),
            Self::Capture { epoch, said } => f
                .debug_struct("Capture")
                .field("epoch", epoch)
                .field("said", said)
                .finish(),
            Self::Gate(s) => f.debug_tuple("Gate").field(s).finish(),
            Self::Turn(s) => f.debug_tuple("Turn").field(s).finish(),
            Self::Announcements(s) => f.debug_tuple("Announcements").field(s).finish(),
            Self::Level { utterance, level } => f
                .debug_struct("Level")
                .field("utterance", utterance)
                .field("level", level)
                .finish(),
            Self::AnnouncementLevel {
                announcement,
                level,
            } => f
                .debug_struct("AnnouncementLevel")
                .field("announcement", announcement)
                .field("level", level)
                .finish(),
            Self::Volume(s) => f.debug_tuple("Volume").field(s).finish(),
            Self::Say {
                owner,
                said,
                what,
                interruptible,
                gain,
            } => f
                .debug_struct("Say")
                .field("owner", owner)
                .field("said", said)
                .field("what", what)
                .field("interruptible", interruptible)
                .field("gain", gain)
                .finish(),
            Self::Cut { owner } => f.debug_struct("Cut").field("owner", owner).finish(),
            Self::Link(s) => f.debug_tuple("Link").field(s).finish(),
            Self::Requests(s) => f.debug_tuple("Requests").field(s).finish(),
            Self::Forgo { utterance } => f
                .debug_struct("Forgo")
                .field("utterance", utterance)
                .finish(),
            Self::Transcribe {
                utterance,
                frames,
                gain,
                rate_hz,
                hint,
            } => f
                .debug_struct("Transcribe")
                .field("utterance", utterance)
                .field(
                    "frames",
                    &(frames.stream(), frames.channels(), frames.held()),
                )
                .field("gain", gain)
                .field("rate_hz", rate_hz)
                .field("hint", hint)
                .finish(),
            Self::Subscribe(s) => f.debug_tuple("Subscribe").field(s).finish(),
            Self::Publish { publish, purpose } => f
                .debug_struct("Publish")
                .field("publish", publish)
                .field("purpose", purpose)
                .finish(),
            Self::Unread { utterance, why } => f
                .debug_struct("Unread")
                .field("utterance", utterance)
                .field("why", why)
                .finish(),
            Self::Unplaced { owner } => f.debug_struct("Unplaced").field("owner", owner).finish(),
            Self::Outside { stamp, input } => f
                .debug_struct("Outside")
                .field("stamp", stamp)
                .field("input", input)
                .finish(),
        }
    }
}

/// Why an utterance cannot be lent. It is lent in the call capture says it
/// in, so its epoch is the one its stream's clock is in.
///
/// **Clocks.** Each compares the utterance's span with what is held of its
/// stream's clock in that epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unreadable {
    /// Its span starts before the floor: frames of it lie across a break or a
    /// loss. An utterance's span reaches back before the frames read for it,
    /// to its window's start or a preroll before its speech, and neither is
    /// raised to the floor, so an utterance begun within that reach of a
    /// loss, a break or an epoch's first frame is said so.
    BeforeFloor,
    /// The ring does not hold its whole span. The retention is checked
    /// against the figures the pipeline was built with; a window restored
    /// from a state saved under other figures is outside that check.
    NotHeld,
}

/// Where an outside input was taken in.
///
/// **Clocks.** `at` is of the capture's clock in the epoch it is in; `now` is
/// a reading of the host's clock the caller handed. The one is set beside
/// the other and related no more closely than the call they were taken in.
/// A loss moves `at` to its end; a break leaves it where it was, so an input
/// taken just before a break and one taken just after it carry the same
/// `at`. Which side of the break an input was on is the order of its
/// [`Said::Outside`] against the break's [`Said::Front`] discontinuity: a
/// record that is replayed keeps the order in which gaps and inputs were
/// handed, and the stamp's index orders an input against blocks only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    /// Where the capture stream stood: its key, its clock's epoch, and the
    /// empty span at the index it goes on from. `None` before the first
    /// block, gap or loss of the epoch the clock is in.
    pub at: Option<Address>,
    /// The reading the operation was handed.
    pub now: Duration,
}

/// An outside input, by reference: what [`crate::Pipeline::take`] is handed
/// beside the reading, and what it says back, the reading in its [`Stamp`].
///
/// **Clocks.** An address is of the capture's clock; nothing else here is on
/// a frame clock.
#[derive(Clone, Copy, Debug)]
pub enum Input<'a> {
    /// What was heard of an utterance lent for transcription.
    Transcript {
        utterance: &'a Address,
        heard: Result<&'a Transcript, &'a Failure>,
    },
    /// One event read from the bus.
    BusEvent(&'a Event),
    /// The bus attachment is over for good.
    BusEnded(&'a End),
    /// The answer to a subscribe on `channel`.
    Subscribed {
        channel: &'a str,
        answer: &'a Result<Subscribed, CallFailure>,
    },
    /// The outcome of a publish asked with `purpose`.
    Published {
        purpose: &'a Purpose,
        outcome: &'a Result<(), CallFailure>,
    },
    /// What became of something `owner` asked to be said.
    Voice { owner: &'a Owner, voice: Voice },
    /// A reading of the host's clock.
    Time,
}

/// Why [`crate::Pipeline::new`] refused its configuration. Nothing is held.
///
/// **Clocks.** Frame counts are of the capture's clock; a wait is on the
/// host's clock of `now`.
#[derive(Debug)]
pub enum BuildError {
    /// The front end refused.
    Front(FrontError),
    /// The wake scoring refused.
    Scoring(ScoringError),
    /// The wake policy refused its words or `saying_frames`.
    Policy(wake_policy::InvalidPolicy),
    /// Utterance capture refused its figures.
    Capture(utterance_capture::InvalidRule),
    /// The own-playback rule refused its figures.
    OwnPlayback(own_playback::InvalidRule),
    /// Barge refused its speech rule: a figure, or `cut` under `mute`.
    Speech(barge::InvalidSpeech),
    /// The speech rule's sustain is laxer than capture's onset on one axis:
    /// a run that cut would not be one the window's endpointer begins on.
    Sustain(Laxer),
    /// The transcript gate refused its figures.
    Gate(transcript_gate::InvalidRule),
    /// The turn ledger refused its configuration.
    Ledger(turn_ledger::InvalidConfig),
    /// The volume state refused its configuration.
    Volume(reply_volume::InvalidConfig),
    /// The announcements refused their configuration: with the ledger's
    /// figures already taken, a bound of zero.
    Announcements(announcements::InvalidConfig),
    /// `room_mic` is not below the array's `mics` microphones.
    RoomMic { mic: usize, mics: usize },
    /// The room stage refused its figures.
    Room(room_level::InvalidFigures),
    /// The room's `block_frames` is past what this machine addresses.
    RoomBlock { frames: u64 },
    /// The capture's clock is not at the scorers' rate.
    Rate { hz: u32, scorers_hz: u32 },
    /// `listen_gain`'s factor is not finite and above zero.
    ListenGain { gain: f64 },
    /// A word's route that utterance capture does not take.
    RouteName {
        word: String,
        error: utterance_capture::RouteError,
    },
    /// A route with an announcements channel whose name utterance capture
    /// does not take: an announcement read on it may ask to listen on it.
    AnnouncementsRoute {
        route: String,
        error: utterance_capture::RouteError,
    },
    /// A word's route the link's routes do not hold.
    UnknownRoute { word: String, route: String },
    /// A command word the link's table holds no channel for.
    NoCommandChannel { word: String },
    /// A command in the link's table that is no command word of the words.
    NotACommand { word: String },
    /// Barge's phrases refused the words.
    Barge(barge::InvalidConfig),
    /// The phrase of the word at `index` of the words, refused.
    Phrase { index: usize, error: PhraseError },
    /// The wake hints refused the words.
    Hints(wake_hint::Invalid),
    /// `ledger.continuation_wait` is not a whole number of seconds.
    ContinuationWait { wait: Duration },
    /// More claims could pend than the policy holds: `most`, counted for
    /// each of `words` words on each beam.
    Pending {
        most: u64,
        words: usize,
        capacity: usize,
    },
    /// `front.reference_block` is `frames`, above `most`, the wake scorer's
    /// lag plus the beams' lag plus one: the statement could fall behind a
    /// claim decided.
    ReferenceBlock { frames: u64, most: u64 },
    /// `front.retain_frames` is below `least`, the least that would do.
    Retention { retain_frames: usize, least: u64 },
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Front(e) => write!(f, "the front end: {e}"),
            Self::Scoring(e) => write!(f, "the wake scoring: {e}"),
            Self::Policy(e) => write!(f, "the wake policy: {e:?}"),
            Self::Capture(e) => write!(f, "utterance capture: {e:?}"),
            Self::OwnPlayback(e) => write!(f, "the own-playback rule: {e}"),
            Self::Speech(e) => write!(f, "barge's speech rule: {e}"),
            Self::Sustain(Laxer::Threshold { threshold, onset }) => write!(
                f,
                "the speech rule's threshold {threshold} is below capture's onset {onset}"
            ),
            Self::Sustain(Laxer::Frames {
                frames,
                onset_frames,
            }) => write!(
                f,
                "the speech rule's sustain of {frames} frames is below capture's onset of \
                 {onset_frames}"
            ),
            Self::Gate(e) => write!(f, "the transcript gate: {e:?}"),
            Self::Ledger(e) => write!(f, "the turn ledger: {e}"),
            Self::Volume(e) => write!(f, "the volume state: {e}"),
            Self::Announcements(e) => write!(f, "the announcements: {e}"),
            Self::RoomMic { mic, mics } => write!(
                f,
                "room_mic {mic} is not below the array's {mics} microphones"
            ),
            Self::Room(e) => write!(f, "the room stage: {e}"),
            Self::RoomBlock { frames } => write!(
                f,
                "the room's block of {frames} frames is past what this machine addresses"
            ),
            Self::Rate { hz, scorers_hz } => write!(
                f,
                "the capture's clock is at {hz} Hz and the scorers take {scorers_hz} Hz"
            ),
            Self::ListenGain { gain } => {
                write!(f, "listen_gain {gain} is not finite and above zero")
            }
            Self::RouteName { word, error } => write!(f, "word {word:?}: {error}"),
            Self::AnnouncementsRoute { route, error } => {
                write!(f, "announcements route {route:?}: {error}")
            }
            Self::UnknownRoute { word, route } => {
                write!(
                    f,
                    "word {word:?} names route {route:?}, which routes does not hold"
                )
            }
            Self::NoCommandChannel { word } => write!(
                f,
                "command word {word:?} has no channel in the link's table"
            ),
            Self::NotACommand { word } => write!(
                f,
                "the link's table has a channel for {word:?}, which is no command word"
            ),
            Self::Barge(e) => write!(f, "barge's phrases: {e}"),
            Self::Phrase { index, error } => write!(f, "word {index}'s phrase {error}"),
            Self::Hints(e) => write!(f, "the wake hints: {e}"),
            Self::ContinuationWait { wait } => write!(
                f,
                "ledger.continuation_wait {wait:?} is not a whole number of seconds"
            ),
            Self::Pending {
                most,
                words,
                capacity,
            } => write!(
                f,
                "{most} claims of {words} word(s) could pend, more than the wake policy's \
                 {capacity}"
            ),
            Self::ReferenceBlock { frames, most } => write!(
                f,
                "front.reference_block {frames} is above the most that would do, {most}"
            ),
            Self::Retention {
                retain_frames,
                least,
            } => write!(
                f,
                "front.retain_frames {retain_frames} is below the least that would do, {least}"
            ),
        }
    }
}

impl std::error::Error for BuildError {}

/// Which axis of the speech rule's sustain is laxer than capture's onset, as
/// [`BuildError::Sustain`] names it.
///
/// **Clocks.** Frame counts are of the capture's clock; a threshold is on no
/// clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Laxer {
    /// `speech.sustain.threshold` is below `capture.onset`.
    Threshold { threshold: f32, onset: f32 },
    /// `speech.sustain.frames` is below `capture.onset_frames`.
    Frames { frames: u64, onset_frames: u64 },
}

/// Why a call of [`crate::Pipeline`]'s refused or failed.
///
/// [`PipelineError::BlockTooLong`], [`PipelineError::Transcript`],
/// [`PipelineError::Purpose`], [`PipelineError::Voice`],
/// [`PipelineError::AnnouncementVoice`] and the front end's
/// refusals before anything changes leave the pipeline as it was. Every other
/// error is a fault in the wiring or a scorer, after which every call answers
/// [`PipelineError::Unusable`].
///
/// **Clocks.** Frame indices and counts are of the capture's clock in the
/// epoch it is in.
#[derive(Debug)]
pub enum PipelineError {
    /// The front end refused or failed.
    Front(FrontError),
    /// The wake scoring failed.
    Scoring(ScoringError),
    /// The wake policy refused.
    Policy(PolicyError),
    /// The speech scorer failed.
    Speech(SileroError),
    /// Utterance capture refused.
    Capture(CaptureError),
    /// Barge refused a speech probability of a watch.
    Barge(barge::SpeechError),
    /// Barge refused a block of the playback statement.
    BargePlayback(SpanError),
    /// The turn ledger refused what another stage said.
    Ledger(Misuse),
    /// The transcript requests refused what capture said.
    Requests(transcript_requests::Misuse),
    /// The wake hints refused a claim of a word they were not built with.
    Hint(UnknownWord),
    /// The table of clocks refused.
    Clock(ClockError),
    /// The room's meter refused the microphones' ring.
    Meter(ActivityError),
    /// The room stage refused a reading or a reference block.
    Room(RoomError),
    /// The captured microphones' ring held `held`, which does not reach
    /// `frame`, the next frame the room's meter had to read.
    Unmetered { frame: u64, held: Span },
    /// A block of `frames` frames, longer than `longest_block`.
    BlockTooLong { frames: u64, longest_block: u64 },
    /// A transcript the transcript requests refused, for `utterance`: no
    /// request lent and unanswered has the address, or one ahead of it is
    /// still wanted.
    Transcript {
        utterance: Address,
        misuse: transcript_requests::Misuse,
    },
    /// A publish outcome the link refused.
    Purpose(UnaskedPurpose),
    /// A play's fate the ledger refused.
    Voice(Misuse),
    /// A play's fate the announcements stage refused.
    AnnouncementVoice(announcements::Misuse),
    /// The beams' ring no longer held `frame`, the next frame a window had to
    /// read.
    ListenUnread { frame: u64 },
    /// A beam's sample at `frame` was not finite.
    NonFinite { channel: usize, frame: u64 },
    /// An earlier call failed part-way.
    Unusable,
}

impl fmt::Display for PipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Front(e) => write!(f, "the front end: {e}"),
            Self::Scoring(e) => write!(f, "the wake scoring: {e}"),
            Self::Policy(e) => write!(f, "the wake policy: {e:?}"),
            Self::Speech(e) => write!(f, "the speech scorer: {e}"),
            Self::Capture(e) => write!(f, "utterance capture: {e}"),
            Self::Barge(e) => write!(f, "barge: {e}"),
            Self::BargePlayback(e) => write!(f, "barge's playback statement: {e}"),
            Self::Ledger(e) => write!(f, "the turn ledger: {e}"),
            Self::Requests(e) => write!(f, "the transcript requests: {e}"),
            Self::Hint(e) => write!(f, "the wake hints: {e}"),
            Self::Clock(e) => write!(f, "the table of clocks: {e}"),
            Self::Meter(e) => write!(f, "the room's meter: {e}"),
            Self::Room(e) => write!(f, "the room stage: {e}"),
            Self::Unmetered { frame, held } => write!(
                f,
                "the microphones' ring held {held}, not frame {frame}, which the room's meter \
                 had to read"
            ),
            Self::BlockTooLong {
                frames,
                longest_block,
            } => write!(
                f,
                "a block of {frames} frames is longer than longest_block {longest_block}"
            ),
            Self::Transcript { utterance, misuse } => {
                write!(f, "a transcript for {utterance:?}: {misuse}")
            }
            Self::Purpose(e) => write!(f, "the brain link: {e}"),
            Self::Voice(e) => write!(f, "the turn ledger: {e}"),
            Self::AnnouncementVoice(e) => write!(f, "the announcements: {e}"),
            Self::ListenUnread { frame } => {
                write!(
                    f,
                    "the beams' ring no longer held frame {frame}, which a window had to read"
                )
            }
            Self::NonFinite { channel, frame } => {
                write!(f, "beam {channel} at frame {frame} is not finite")
            }
            Self::Unusable => f.write_str("an earlier call failed and the pipeline is unusable"),
        }
    }
}

impl std::error::Error for PipelineError {}

/// A part of a [`crate::Pipeline`]'s saved state, as [`RestoreError`] names
/// it. No frame or clock passes through it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The pipeline's own mark and its layout's bytes.
    Pipeline,
    /// A part of the front end's.
    Front(aec_beams_pipeline::Part),
    /// The wake scoring.
    Scoring,
    /// The wake policy's claims pending.
    Policy,
    /// The speech scorer.
    SpeechScorer,
    /// Utterance capture.
    Capture,
    /// The floor and where an open window is read.
    Listening,
    /// The transcript requests.
    Requests,
    /// The wake hints: each word's latest saying.
    Hints,
    /// Barge: its floor, the ear, the reply's mark, the run of speech and the
    /// playback statement.
    Barge,
    /// The turn ledger.
    Ledger,
    /// The announcements.
    Announcements,
    /// The volume state.
    Volume,
    /// The room's meter and where it read to.
    Meter,
    /// The room stage.
    Room,
    /// The brain link.
    Link,
    /// The epochs and the beams' position.
    Clocks,
}

impl fmt::Display for Part {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pipeline => f.write_str("the pipeline's own state"),
            Self::Front(part) => write!(f, "the front end's {part}"),
            Self::Scoring => f.write_str("the wake scoring"),
            Self::Policy => f.write_str("the wake policy"),
            Self::SpeechScorer => f.write_str("the speech scorer"),
            Self::Capture => f.write_str("utterance capture"),
            Self::Listening => f.write_str("the listening"),
            Self::Requests => f.write_str("the transcript requests"),
            Self::Hints => f.write_str("the wake hints"),
            Self::Barge => f.write_str("barge"),
            Self::Ledger => f.write_str("the turn ledger"),
            Self::Announcements => f.write_str("the announcements"),
            Self::Volume => f.write_str("the volume state"),
            Self::Meter => f.write_str("the room's meter"),
            Self::Room => f.write_str("the room stage"),
            Self::Link => f.write_str("the brain link"),
            Self::Clocks => f.write_str("the epochs"),
        }
    }
}

/// A list of the layout a saved pipeline's positional state is counted in,
/// as [`RestoreError::Layout`] names it. On no clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// The words, in the order of [`crate::Config::words`].
    Words,
    /// The routes, in their order, each with whether it has an
    /// announcements channel and a contract channel.
    Routes,
    /// The keys of the streams: the capture's, the cancelled microphones'
    /// and the beams'.
    Streams,
    /// The identity of the capture's clock, by which the tables of epochs
    /// are keyed.
    Clock,
    /// The channel of the microphone scored alone.
    Mic,
    /// The channel the room's level is read from.
    RoomMic,
}

impl fmt::Display for Layout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Words => "the words",
            Self::Routes => "the routes",
            Self::Streams => "the streams' keys",
            Self::Clock => "the capture's clock",
            Self::Mic => "the microphone scored alone",
            Self::RoomMic => "the microphone the room is read from",
        })
    }
}

/// Why [`crate::Pipeline::restore`] refused. No frame or clock passes
/// through it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreError {
    /// The pipeline has been told an epoch or handed something: a restore is
    /// taken only by a pipeline as built. Nothing changed.
    NotAsBuilt,
    /// The saved layout's list differs from this pipeline's in a count, a
    /// name, the order, a flag, a key, an identity or a channel. Nothing
    /// changed.
    Layout(Layout),
    /// A part refused its saved bytes.
    Refused { part: Part, refused: Refused },
    /// Bytes are left after the whole state.
    LeftOver { bytes: usize },
    /// The pipeline is unusable, from an earlier failure or a restore
    /// refused part-way.
    Unusable,
}

impl fmt::Display for RestoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAsBuilt => f.write_str(
                "a pipeline that has been told an epoch or handed something takes no restore",
            ),
            Self::Layout(layout) => {
                write!(
                    f,
                    "the saved state is of other {layout} than the pipeline's"
                )
            }
            Self::Refused { part, refused } => write!(f, "restoring {part}: {refused}"),
            Self::LeftOver { bytes } => write!(f, "{bytes} bytes are left after the saved state"),
            Self::Unusable => f.write_str("an earlier call failed and the pipeline is unusable"),
        }
    }
}

impl std::error::Error for RestoreError {}
