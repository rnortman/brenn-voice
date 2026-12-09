//! The turn pipeline: the front end, the wake scoring, the wake policy, the
//! arbiter, Barge, utterance capture with the speech scorer, the transcript
//! gate, the turn ledger, the announcements, the volume state and the brain
//! link, called in one fixed order.
//!
//! The reference's blocks, the playback statement, go to the ledger and the
//! announcements, then to the wake policy and capture, each built with the one own-playback rule
//! made from [`Config::own_playback`]; the pipeline reads nothing of the
//! mode. An open window is read no further than the statement reaches.
//!
//! Barge is handed every grant before the ledger and capture are; a cut it
//! says is asked of whatever plays as [`Said::Cut`] and handed to the ledger
//! as a turn's interruption, or to the announcements as an announcement's.
//! It is told each thing the ledger or the announcements ask to be said, each
//! reply the ledger says is over, and each announcement interrupted or
//! ended. A play's owner is an [`announcements::Owner`]: a turn or an
//! announcement.
//!
//! Barge also holds the speech rule. It is told, at each turn's start, where
//! a talker over the turn's reply is heard, the utterance's stream, channel,
//! direction and route ([`utterance_capture::Ear`]); each `<barge/>` mark of
//! a reply the ledger takes, before the reply's speech is asked, said as
//! [`Said::BargeMark`]; every block of the playback statement, after
//! capture; and each discontinuity. At each showing, with no window being
//! read, it is asked where speech is wanted, and while it names an ear the
//! speech scorer reads that channel of the beams for a watch, by the bounds
//! a window is read under; each probability of a watch is said as
//! [`Said::Speech`] and handed to Barge, with no prior. A cut by speech is
//! asked as [`Said::Cut`], told to the ledger as the turn's interruption,
//! and handed to capture, whose window it opens from before the run of
//! speech; the probabilities after it in the call are dropped, and the
//! window reads them again. A window of any opening takes the scorer from a
//! watch, a discontinuity ends one, and the next showing starts it again
//! where the ear still stands. A watch is not a window being read, so the
//! announcements are told no window by it.
//!
//! The announcements are handed each announcement the link reads, each
//! turn's start the ledger says, each cut of Barge's that names an
//! announcement, each fate of an announcement's play, the stream, channel
//! and direction of each grant as where a person was last heard, and each
//! reference block after the ledger and each discontinuity of it. At a
//! reading of the host's clock, after what the link and the ledger said at
//! it is routed, and at each reference block, they are handed the device as
//! the pipeline reads it off the other stages ([`announcements::Engaged`]):
//! whether a window is being read, whether a transcript is wanted and not
//! yet decided on, and whether the ledger has a turn open. The
//! pipeline decides nothing from the three. An announcement's listen request
//! is placed as a turn's is, and one that opens no window is said
//! [`Said::Unplaced`] naming the announcement.
//!
//! Each utterance capture says, withdraws and settles goes to the transcript
//! requests, `transcript_requests`, in the order capture says it, and what
//! they say is said as [`Said::Requests`] where they say it. An utterance is
//! asked for when capture says it, before it settles: it is lent there, in
//! the call of capture's that said it, before the next of that call's
//! messages is routed. A withdrawn utterance's request is forgone
//! ([`Said::Forgo`]). A transcript goes to the requests first: one that
//! comes while its utterance is unsettled is held there, and goes to no
//! stage; capture settles the utterance by its own rule, and the gate
//! decides at the next reading of the host's clock, an [`Input::Time`] or
//! an [`Input::Transcript`]. Speech resuming before the settling drops the
//! held transcript, and the longer utterance is asked for afresh. One that
//! comes for a settled utterance goes to the gate in its own call. Every
//! utterance whose decision is due is decided on in the order capture said
//! them. The gate's decision goes to the ledger, and a decline then to
//! capture, with the least frame a window can be read from at the next
//! showing; capture gives back the wait the declined utterance spent. A
//! dispatch and a notice are handed to capture as nothing.
//!
//! Every claim the wake scoring says is handed to the wake hints,
//! `wake_hint`, before the policy, whatever the policy then does with it.
//! When an utterance is asked for, the hints are asked which word's phrase,
//! if any, its audio opens with, and the answer goes with the request as
//! [`Said::Transcribe`]'s `hint`: the phrase of the one word whose saying
//! holds a grant's wake end, for an utterance of the grant's first window,
//! where no second word was claimed on that sound. The hints are built from
//! [`Config::words`]' names and phrases, [`Config::saying_frames`],
//! [`Config::capture`]'s `wake_tail_frames` and `release_frames`, and the
//! scorer's claim lag; their window is [`Pipeline::hint_window_frames`]. What
//! they hold rests on claims being handed in by their wake ends to within
//! that window, which holds where a block completes few enough chunks of
//! the wake scorer: a block of [`Config::longest_block`] frames completing
//! `n` chunks hands claims out of order by at most `n − 1` chunks, and a
//! `longest_block` under which that is more than the window breaks it. The
//! pipeline does not check it.
//!
//! The room's level is read from one channel of the captured microphones,
//! [`Config::room_mic`]: at each showing, after the one microphone is
//! scored, a meter reads that channel in blocks of [`Config::room`]'s
//! `block_frames` from where it last read to the ring's end and hands each
//! block to the room stage, `room_level`. The room stage is handed each
//! reference block after capture, each discontinuity after the ledger, each
//! grant's claim and each utterance's span as speech addressed to the
//! device, and a new epoch. For a dispatch or a notice it is asked the
//! utterance's level before the ledger is told; the level is said as
//! [`Said::Level`] and handed to the ledger, and every thing the turn asks
//! to be said resolves its gain against it. A decline asks for no level.
//! When an announcement's speech comes up, the room stage is asked the room
//! as last heard; that level is said as [`Said::AnnouncementLevel`] and the
//! announcement's gain resolves against it.
//!
//! A message's standing volume settings, its `<volume/>` mark, go to the
//! volume state where the link says it read the message, a reply, an
//! announcement or a message refused, before anything else is done with it,
//! with the message's stamp (`brain_codec::Origin::stamp_unix_ms`). So a
//! setting stands whether the message's speech is then said, dropped by the
//! ledger, held back, cut or refused, and of two messages that set one
//! attribute the later stamped stands, whichever reached the pipeline first,
//! across a route's two channels as on one. The exception is a mark the
//! volume state refuses for leaving `min` above `max`: which mark that is can
//! depend on the order the messages reached the pipeline. A message the link
//! drops as seen is not read and hands nothing. The mark's `db` stays with the
//! message's speech, resolved when the speech is asked.
//!
//! An announcement the link reads goes to the announcements with the message
//! it came in and its life: its lifetime, and a deadline that is the reading
//! the bus event was taken at plus the link's `expires_in`. One that waits
//! past its deadline is dropped at the next offer. The reading is later than
//! the delivery's `received_unix_ms` by the time the event waited in the
//! caller's inbox, milliseconds where the inbox is read every pass, so an
//! announcement may live that much past its lifetime.
//!
//! The brain is told what was not acted on, on the route the message came
//! on, with a `dropped` report (`brain_codec::Dropped`), for a message that
//! acts (`brain_codec::Reply::acts`): a message the link refused as expired;
//! one it refused as possibly replayed, but for a reply whose report is a
//! stale replay (`brain_codec::Dropped::stale_replay`), which answers a turn
//! of an earlier run; an announcement dropped as backlogged, of the age the
//! link read it at; and one that expired waiting, of the age its lifetime plus the time
//! the offer was past its deadline. Each loss the link says, a span that may
//! have lost rows or an overflow the server counted, is told with a `missed`
//! report (`brain_codec::Missed`). The link chooses each report's urgency.
//! The link is handed a `restarted` report (`brain_codec::Restarted`) of the
//! ledger's pod and room, which it publishes on every route at each
//! attachment until one publish is accepted, and the contract document it
//! publishes states the lifetimes, in whole seconds rounded up, and the three
//! reports.
//!
//! [`Pipeline`] is glue in the sense of `brenn_stage`'s documentation. It
//! holds the stages' states, calls them in a fixed order, routes what each
//! says to the next, and holds no decision: no threshold, timer or choice of
//! its own. It owns the frames it retains, in the front end's rings, and
//! answers for an utterance's audio until its reader is done: the retention
//! is checked at construction against the endpointing rule, an utterance is
//! lent to its reader inside the call of capture's that says it, at a
//! showing of the rings, and one that cannot be read whole is said
//! [`Said::Unread`].
//!
//! It is fed what a capture produces, as the front end is ([`Pipeline::block`],
//! [`Pipeline::gap`], [`Pipeline::dropped`], [`Pipeline::epoch_began`]),
//! and, through [`Pipeline::take`], the inputs from outside the stages, each
//! answering a request it made
//! or a reading of the host's clock: a transcript, a bus event or end, a
//! subscribe's answer, a publish's outcome, what became of a thing said, and
//! the time. Every outside input is said back as [`Said::Outside`] with its
//! [`Stamp`] before anything that follows from it. What it says goes through
//! the sink of the call in which it happened; requests leave as messages and
//! name no transport. It holds no thread, reads no clock and mints nothing.
//!
//! **Allocation.** It allocates: the two scorers on ONNX Runtime do on every
//! chunk, and the routing between stages, the ledger and the link do on
//! their messages. It is in no tier and has no no-allocation test.
//!
//! # Clocks
//!
//! - Every frame index it takes or says is a frame of the capture's clock in
//!   the epoch it was last told, counted by the capture; the cancelled
//!   microphones and the beams keep the capture's clock, epoch and indices,
//!   as the front end states. `longest_block`, `saying_frames`, every length
//!   in `capture` and the ledger's `quiet_frames` are frames of that clock.
//! - `now` is a reading of one monotonic clock of the host that runs the
//!   pipeline, a [`Duration`] from an origin its caller keeps, the same on
//!   every operation that takes one: the ledger's and the link's clock. No
//!   reading is compared with a frame index; a [`Stamp`] sets one beside the
//!   other. No frame operation is handed a reading: a wait that ran out is
//!   noticed at the next operation that is, and an utterance a frame
//!   operation settles with its transcript held is decided on at the next
//!   reading.
//! - It holds its own table of which clock each stream is on, with the
//!   capture's stream, which is also the reference's, and the beams', and
//!   each clock's epoch beside it. It asks the table before it hands a grant
//!   to capture, before it places a listen window, before it hands a
//!   decline to capture, which it does only
//!   while the utterance's stream's clock is in the epoch the utterance was
//!   said in, and before it hands a reference block to the wake policy and
//!   capture: the reference's stream and the beams' share a clock. It asks
//!   it too before it hands the room stage a span of the beams, a grant's
//!   claim or an utterance, beside the microphones' readings, and before it
//!   asks the room stage an utterance's level, which it does only while the
//!   utterance's stream's clock is in the utterance's epoch: an utterance of
//!   an epoch that ended carries no level. A block
//!   is handed under the epoch that clock is in; the block cut short at an
//!   epoch's end comes before the epoch's discontinuity, under the epoch
//!   that ended.
//! - The statement reaches every claim the policy decides: a claim decided
//!   at a bound ends at or before the beams' ring's end less the wake
//!   scorer's lag, the ring's end at or before the captured frames' end less
//!   the beams' lag, and the statement within `front.reference_block - 1`
//!   frames of the captured frames' end, which [`Pipeline::new`] holds. A
//!   window is read no further than the statement reaches, and nothing of it
//!   before the first block of the epoch or since a discontinuity.
//! - A discontinuity is told to every stage that holds frames' state, in the
//!   fixed order: a window, a pending saying and the ledger's count of quiet
//!   frames do not outlive one. A new epoch is a discontinuity under the old
//!   epoch, then the new epoch: the scoring is told it as an epoch and every
//!   other stage as a discontinuity, and the floor, the beams' position and
//!   the index a [`Stamp`] names start again in the new epoch. The room's
//!   meter reads from the ring's start at an epoch's first showing, from the
//!   end of a discontinuity after one, and otherwise from where it last
//!   read; the block a discontinuity cuts short is handed on and not held.
//!   The room stage keeps its readings across a discontinuity and forgets
//!   them at a new epoch, all but the last level read, which holds no index.
//! - An age the room stage says counts frames of the capture's clock at its
//!   nominal rate; a carried level's age grows by the host's clock, the
//!   `now` of the transcript that asked for the level.
//! - Barge is handed grants under the address the arbiter ruled on; the
//!   reference's blocks under the block's stream and span, of the capture's
//!   clock in the epoch it is in, and each discontinuity, a new epoch's
//!   included, as [`barge::Barge::lost`]; and a watch's probabilities under
//!   their full address, the beams' stream on the same clock, read no
//!   further than the statement reaches and nothing before the floor. A
//!   watch is read from the beams' ring's end at the showing it starts, and
//!   a discontinuity ends it. The cut's run is of the beams' clock, and the
//!   window it opens is placed by it, as a decline's is, with the least
//!   frame readable at the next showing. `speech.sustain.frames` is frames
//!   of the capture's clock. An ear and a mark are on no clock.
//! - A transcript, a bus event, a route, a turn's token, an announcement's
//!   number and a phrase are on no clock. The announcements are offered the
//!   device, and told each fate of an announcement's play, with the reading
//!   of the host's clock the pipeline is handed then. They are handed the
//!   reference's blocks under their full address, the capture's stream in
//!   the epoch its clock is in, and each discontinuity the front end says;
//!   the audible span their listen request carries is placed only where the
//!   table says its stream shares the beams' clock and its epoch is the one
//!   that clock is in. A place they are told is a stream's key, a channel
//!   and a direction, on no clock.
//! - A message's stamp, handed to the volume state with its mark, is the bus
//!   server's wall clock in milliseconds since the Unix epoch, as the link
//!   carries it; the volume state compares stamps with each other only.
//! - A lifetime and an age are durations of the wall clocks of two hosts, as
//!   the link says them; a waiting announcement's deadline is a reading of
//!   the host's monotonic clock, the clock of `now`, and does not move when
//!   the wall clock steps.
//! - A saved pipeline ([`Pipeline::save`]) is of the capture's stream in the
//!   epoch it was last told, and its indices are that clock's; the readings
//!   inside it, a turn's deadlines and a hold's retry time, are of the
//!   host's clock from the origin its caller kept. Who restores it
//!   ([`Pipeline::restore`]) hands the same stream on from the saved index
//!   and readings from the same origin.
//!
//! # Saved state
//!
//! [`Pipeline::save`] writes the whole state and [`Pipeline::restore`] puts
//! it into a pipeline as built, which then stands where the saved one stood
//! and continues exactly as it would. The restoring pipeline is built from
//! its own configuration and takes the saved state; that is how a replay
//! from a checkpoint tunes. What a restore does with a difference between
//! the configuration the state was saved under and the restoring one depends
//! on what the item is to the saved state, and this is the whole of it:
//!
//! 1. **An item that says which thing a saved value belongs to** is compared
//!    before any state is read, and a difference is refused as
//!    [`RestoreError::Layout`], naming the list, changing nothing. This is the
//!    layout [`Pipeline::save`] writes behind the pipeline's mark:
//!    - the words, each name in the order of [`Config::words`], by which a
//!      pending claim's word, each scorer's refractory marks, the policy's
//!      word count, the wake hints' sayings and a floor's phrases said are
//!      placed;
//!    - the routes in their order, each with its name, whether it has an
//!      announcements channel and whether it has a contract channel, by which
//!      the link's holds and contracts are placed, and whose names windows,
//!      utterances, the open turn and the estimate hold;
//!    - the keys of the capture's stream, the cancelled microphones' and the
//!      beams', which claims, windows, openings, utterances, the reference's
//!      activity, a play and a turn's audible span hold, and by which a ring
//!      is named;
//!    - the identity of the capture's clock, `front.clock`, by which the
//!      three tables of epochs are keyed;
//!    - the channel of the microphone scored alone, [`Config::mic`], of which
//!      that scorer's state is;
//!    - the channel the room's level is read from, [`Config::room_mic`], of
//!      which the meter's block and the room stage's readings are.
//! 2. **A length a state is shaped by** is refused by the part that holds the
//!    state, naming it, as [`RestoreError::Refused`]: the retention, each
//!    ring's capacity; the microphones', the canceller's partitions' and the
//!    beams' counts, the beams' angles, and the beams' lag, which the
//!    microphones' count and spacing fix (a spacing that leaves the lag as it
//!    was is a figure); the room's `block_frames`.
//! 3. **A figure a saved value must fit** is refused by the part that holds
//!    the state where the saved value does not fit, and otherwise taken, so
//!    that one checkpoint may take a configuration another refuses: the
//!    volume's bounds where they do not hold the saved held level; the
//!    reference's block where it is no longer than the part of a block the
//!    saved state holds; the bound on announcements waiting where more wait.
//!    A saved `<barge/>` mark of `cut` is refused by Barge where the
//!    restoring `own_playback` mode is `mute`. A saved ear whose stream is
//!    not the beams' or whose channel the beams do not have is refused,
//!    naming Barge, as a place of the announcements' is.
//! 4. **Every other item is a figure**: the restore is taken and the figure
//!    rules from the restore on, over state the saved run's figures made. The
//!    volume's held level and automatic figures are the exception: a reply's
//!    or an announcement's mark moves them, so they are state, and the saved
//!    values rule, with the stamp of the message that last set each. An open
//!    reply's `<barge/>` mark is state too, saved with the reply's floor and
//!    ended with the reply. `speech.unmarked` is a figure: a restore under
//!    another governs every unmarked reply by the new one, the reply in
//!    progress included; so is `speech.sustain`.
//!
//! A refusal of the second or third kind is made part-way and leaves the
//! pipeline unusable.
//!
//! The capture stream's spec, its rate, format and which channel is which,
//! is handed in beside the configuration and compared with nothing saved:
//! who restores answers for handing the stream the state was saved on.
//!
//! The limit of the fourth kind: state the saved run's figures made is
//! judged by the restoring configuration's from the restore on. For a stretch
//! after it, what the pipeline says is that of neither a run under the old
//! figures nor a run under the new from its start; and where the new figures
//! could not have made a state they are handed, a stage may refuse it at a
//! later call, which leaves the pipeline unusable with that stage's error.
//! Two figures can do that, each only where a claim is pending at the saved
//! point: [`Config::own_playback`]'s mode changed from `wake` to `mute`, and
//! a shorter [`Config::saying_frames`] with a longer `capture`'s
//! `wake_back_frames` or [`Config::longest_block`] at a retention near the
//! least. Both are best tuned from a run's start.

use std::time::Duration;

use aec_beams_pipeline::PipelineError as FrontError;
use announcements::{Announcements, Fate, Owner};
use audio_input::{DropCause, Gap, InputBlock, StreamSpec};
use barge::Barge;
use brain_codec::{ContractBarge, ContractLevels, ContractTerms, Restarted, lifetime_seconds};
use brain_link::{Lifetimes, Link, Purpose, Routes};
use brenn_acoustics::activity::{Activity, ActivityConfig};
use brenn_stage::{Address, ClockEpochs, EpochId, Span, StreamClocks};
use bus::{CallFailure, End, Event, Subscribed};
use openwakeword::{OWW_SAMPLE_RATE_HZ, REFRACTORY_SAMPLES};
use reply_volume::Volume;
use room_level::Room;
use silero_vad::{SILERO_CHUNK, SILERO_TIMING, SileroModel};
use transcript::{Failure, Phrase, Transcript};
use turn_ledger::{Ledger, Voice};
use wake_arbiter::{OneSource, SourceId};
use wake_claim::Direction;
use wake_hint::WakeHints;
use wake_policy::{Meaning, Pending, Policy};
use wake_scoring_pipeline::{CLAIM_LAG_FRAMES, Scoring};

mod listening;
mod said;
mod saving;
mod showing;

pub use said::{
    BuildError, Input, Laxer, Layout, Part, PipelineError, RestoreError, Said, Sink, Stamp,
    Unreadable,
};

use crate::listening::Listening;
use crate::showing::{Deciding, OwnedWord, PENDING_CLAIMS, Showing, Turn, policies};

/// A word scored on every beam and decided on.
///
/// **Clocks.** A threshold and a level floor are on no clock.
#[derive(Clone, Copy, Debug)]
pub struct Word<'a> {
    /// The word's name, as its scorer claims it.
    pub name: &'a str,
    /// The threshold its scores are armed at.
    pub threshold: f32,
    /// What it means. An address's route is one of `routes`.
    pub meaning: Meaning<'a>,
    /// The lowest level a claim of it is acted on at; `None` for none.
    pub level_floor: Option<f32>,
    /// What a person says to say it, as configured: sent with an utterance
    /// it opened, as [`Said::Transcribe`] states, and what Barge finds in a
    /// reply's texts to spare the reply a grant of it. Refused where
    /// `transcript::Phrase::new` refuses it.
    pub phrase: &'a str,
}

/// How a [`Pipeline`] is built. No field has a default.
///
/// **Clocks.** `front.clock` is the capture's clock, and every stream is put
/// on it. `longest_block` and `saying_frames` are frames of it, and so is
/// every length in `capture` and `room`, `own_playback`'s tail and the
/// ledger's `quiet_frames`. The ledger's waits are on the host's clock of `now`.
/// Gains, levels, thresholds and the mode are on no clock.
#[derive(Clone, Debug)]
pub struct Config<'a> {
    /// The front end: keys, the capture's clock, the array, the angles,
    /// `retain_frames`, the reference's block and floor.
    pub front: aec_beams_pipeline::Config<'a>,
    /// The longest block taken.
    pub longest_block: u64,
    /// The words scored and decided on.
    pub words: &'a [Word<'a>],
    /// The factor every channel is converted at for the wake scorer.
    pub wake_gain: f64,
    /// The single-microphone detector's channel of the captured
    /// microphones: scored, never claiming.
    pub mic: usize,
    /// The wake policy's window of a saying.
    pub saying_frames: u64,
    /// The source the policy's requests are from.
    pub source: SourceId,
    /// The factor a window's channel is converted at for the speech scorer,
    /// and a lent utterance for its reader.
    pub listen_gain: f64,
    /// Utterance capture's figures.
    pub capture: utterance_capture::Figures,
    /// What the device does with sound heard over its own playback: one rule
    /// made from it, handed to the wake policy and to capture.
    pub own_playback: own_playback::Figures,
    /// The transcript gate's figures.
    pub gate: transcript_gate::Figures,
    /// The turn ledger's configuration; `continuation_wait` in whole
    /// seconds.
    pub ledger: turn_ledger::Config,
    /// The volume state at start. A turn's speech resolves against the level
    /// the room stage said of its utterance, an announcement's against the
    /// room as last heard when it comes up;
    /// the contract says that every utterance carries a level.
    pub volume: reply_volume::Config,
    /// The channel of the captured microphones the room's level is read
    /// from.
    pub room_mic: usize,
    /// The room stage's figures.
    pub room: room_level::Figures,
    /// The brain link's table: its routes, and a channel for every command
    /// word of `words` and for nothing else.
    pub routes: Routes,
    /// How old a reply or an announcement may be when the link hands it on:
    /// durations compared with a difference of the bus server's and this
    /// host's wall clocks.
    pub lifetimes: Lifetimes,
    /// Barge's speech rule: what sustained speech over a reply that carries
    /// no `<barge/>` mark does, and the rule's two figures.
    pub speech: barge::Speech,
    /// How many announcements wait beyond the one in progress. The
    /// announcements end a listen request's wait by `ledger`'s
    /// `quiet_frames` and `audible_wait`, the figures a turn's reply ends
    /// under.
    pub announcements_waiting: usize,
}

/// The models the two scorers run: resources handed in at construction.
pub struct Models {
    pub wake: wake_scoring_pipeline::Models,
    pub speech: SileroModel,
}

/// The turn pipeline. The [crate documentation](crate) says what it is and
/// its clocks.
///
/// One value driven by one caller at a time. A refusal leaves it as it was
/// and usable ([`PipelineError`] names which); any other error leaves it
/// unusable, and every later call answers [`PipelineError::Unusable`].
pub struct Pipeline {
    front: aec_beams_pipeline::Pipeline,
    scoring: Scoring,
    deciding: Deciding,
    turn: Turn,
    longest_block: u64,
    least_retain_frames: u64,
    usable: bool,
    /// Told no epoch and handed nothing since it was built: a restore is
    /// taken only while this holds.
    fresh: bool,
}

const _: fn() = || {
    fn send<T: Send>() {}
    send::<Pipeline>();
};

/// The most claims the policy can hold pending when `words` words are
/// scored on each of `beams` beams, with a saying of `saying_frames`, the
/// scorer's `lag`, and a beams' ring whose end advances by at most `advance`
/// between two showings, all frames of the capture's clock.
///
/// After a bound `b`, a claim is pending only if its saying's first claim
/// ends after `b - saying_frames`; the next bound is stated once the claims
/// ending at or before the ring's next end are handed in, at most
/// `b + lag + advance`. So every claim pending at once ends in a stretch of
/// `saying_frames + lag + advance` frames, and one word's claims on one beam
/// end at least [`REFRACTORY_SAMPLES`] apart. A discontinuity decides every
/// claim pending, so none is held across one.
// TODO(bench-consumer-repeats-the-turn-pipeline): the bench consumer holds
// the same bound, the same capacity and the same reach back.
fn most_pending(words: u64, beams: u64, saying_frames: u64, lag: u64, advance: u64) -> u64 {
    let stretch = saying_frames.saturating_add(lag).saturating_add(advance);
    words
        .saturating_mul(beams)
        .saturating_mul(stretch.div_ceil(REFRACTORY_SAMPLES))
}

impl Pipeline {
    /// A pipeline over the capture stream `spec`, nothing held, no epoch
    /// stated.
    ///
    /// Refuses, before anything is held: whatever the front end, the wake
    /// scoring, the policy, capture, the gate, the ledger or the volume state
    /// refuses of its
    /// own part, the scoring's including a `mic` not below the array's
    /// microphones and a `wake_gain` whose factor is not finite and above
    /// zero; a capture clock not at the scorers' 16 kHz; a `listen_gain`
    /// whose factor is not finite and above zero; a word whose route `routes` does not hold or capture does
    /// not take; a word whose phrase `transcript::Phrase::new` refuses, or
    /// whose name the wake hints refuse; words Barge's phrases refuse, none
    /// among them; a route of `routes` with an
    /// announcements channel whose name capture does not take; a command word `routes` holds no channel for, and a command
    /// of `routes` that is no command word; a `ledger.continuation_wait` that is not whole seconds; a
    /// configuration under which more claims could pend than the policy
    /// holds; an `own_playback` the rule refuses; a `room_mic` not below the
    /// array's microphones; `room` figures the room stage refuses, or whose
    /// `block_frames` is past what this machine addresses; a `speech` Barge
    /// refuses, among them `cut` under `mute`; a `speech.sustain` whose
    /// threshold is below `capture.onset` or whose frames are below
    /// `capture.onset_frames`, naming the axis; a
    /// `front.reference_block`
    /// above the wake scorer's lag plus the beams' lag plus one, under which
    /// the statement could fall behind a claim decided, naming the most; and
    /// a `front.retain_frames` below
    /// [`Pipeline::least_retain_frames`], naming the least that would do.
    pub fn new(
        config: Config<'_>,
        spec: StreamSpec<'_>,
        models: Models,
    ) -> Result<Pipeline, BuildError> {
        let clock = config.front.clock;
        let hz = clock.nominal_hz.get();
        if hz != OWW_SAMPLE_RATE_HZ {
            return Err(BuildError::Rate {
                hz,
                scorers_hz: OWW_SAMPLE_RATE_HZ,
            });
        }
        let gain = config.listen_gain;
        if !(gain.is_finite() && gain > 0.0) {
            return Err(BuildError::ListenGain { gain });
        }
        let front =
            aec_beams_pipeline::Pipeline::new(config.front, spec).map_err(BuildError::Front)?;
        let own = own_playback::Rule::new(config.own_playback).map_err(BuildError::OwnPlayback)?;
        let phrased = config
            .words
            .iter()
            .enumerate()
            .map(|(index, w)| {
                Phrase::new(w.phrase)
                    .map(|phrase| wake_hint::Word {
                        name: w.name,
                        phrase,
                    })
                    .map_err(|error| BuildError::Phrase { index, error })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let hints = WakeHints::new(
            &phrased,
            wake_hint::Figures::new(config.saying_frames, &config.capture, CLAIM_LAG_FRAMES),
        )
        .map_err(BuildError::Hints)?;
        let phrases: Vec<barge::Phrase<'_>> = phrased
            .iter()
            .map(|w| barge::Phrase {
                word: w.name,
                phrase: w.phrase,
            })
            .collect();
        let phrases = barge::Config::new(&phrases).map_err(BuildError::Barge)?;
        let barge = Barge::new(phrases, own, config.speech).map_err(BuildError::Speech)?;
        let rule =
            utterance_capture::Rule::new(config.capture, Some(own)).map_err(BuildError::Capture)?;
        let sustain = config.speech.sustain;
        if sustain.threshold < config.capture.onset {
            return Err(BuildError::Sustain(Laxer::Threshold {
                threshold: sustain.threshold,
                onset: config.capture.onset,
            }));
        }
        if sustain.frames < config.capture.onset_frames {
            return Err(BuildError::Sustain(Laxer::Frames {
                frames: sustain.frames,
                onset_frames: config.capture.onset_frames,
            }));
        }
        let gate = transcript_gate::Rule::new(config.gate).map_err(BuildError::Gate)?;
        // The reference is the capture's stream, on the capture's clock.
        let ledger =
            Ledger::new(config.ledger.clone(), clock.nominal_hz).map_err(BuildError::Ledger)?;
        let announcements = announcements::Config::new(
            config.announcements_waiting,
            config.ledger.quiet_frames,
            config.ledger.audible_wait,
        )
        .map_err(BuildError::Announcements)?;
        let volume = Volume::new(config.volume).map_err(BuildError::Volume)?;
        let contract_volume = config
            .volume
            .contract(ContractLevels::Carried)
            .map_err(BuildError::Volume)?;
        let mics = config.front.array.mics();
        if config.room_mic >= mics {
            return Err(BuildError::RoomMic {
                mic: config.room_mic,
                mics,
            });
        }
        let room = Room::new(config.room, own, clock.nominal_hz).map_err(BuildError::Room)?;
        let block =
            usize::try_from(config.room.block_frames).map_err(|_| BuildError::RoomBlock {
                frames: config.room.block_frames,
            })?;
        let meter = Activity::new(ActivityConfig {
            channel: config.room_mic,
            block,
            floor: 0.0,
        })
        .expect("a block the room stage took, and a floor of zero");
        let words: Vec<OwnedWord> = config
            .words
            .iter()
            .map(|w| OwnedWord {
                word: w.name.to_owned(),
                route: match w.meaning {
                    Meaning::Command => None,
                    Meaning::Address { route } => Some(route.to_owned()),
                },
                level_floor: w.level_floor,
            })
            .collect();
        Policy::new(&policies(&words), config.saying_frames, Some(own))
            .map_err(BuildError::Policy)?;
        let directions: Vec<Direction> = config
            .front
            .beam_angles
            .iter()
            .map(|&angle| Direction::FixedBeam { angle })
            .collect();
        let scored: Vec<wake_scoring_pipeline::Word<'_>> = config
            .words
            .iter()
            .map(|w| wake_scoring_pipeline::Word {
                name: w.name,
                threshold: w.threshold,
            })
            .collect();
        let scoring = Scoring::new(
            wake_scoring_pipeline::Config {
                words: &scored,
                gain: config.wake_gain,
                beams: config.front.beams,
                beams_clock: clock,
                beam_directions: &directions,
                mics: config.front.captured,
                mics_clock: clock,
                mics_channels: config.front.array.mics(),
                mic: config.mic,
            },
            models.wake,
        )
        .map_err(BuildError::Scoring)?;

        for word in config.words {
            match word.meaning {
                Meaning::Address { route } => {
                    utterance_capture::Route::new(route).map_err(|error| {
                        BuildError::RouteName {
                            word: word.name.to_owned(),
                            error,
                        }
                    })?;
                    if !config.routes.iter().any(|(name, _)| name == route) {
                        return Err(BuildError::UnknownRoute {
                            word: word.name.to_owned(),
                            route: route.to_owned(),
                        });
                    }
                }
                Meaning::Command => {
                    if config.routes.command_channel(word.name).is_none() {
                        return Err(BuildError::NoCommandChannel {
                            word: word.name.to_owned(),
                        });
                    }
                }
            }
        }
        for (route, channels) in config.routes.iter() {
            if channels.announcements.is_some() {
                utterance_capture::Route::new(route).map_err(|error| {
                    BuildError::AnnouncementsRoute {
                        route: route.to_owned(),
                        error,
                    }
                })?;
            }
        }
        if let Some((word, _)) = config.routes.commands().find(|(command, _)| {
            !config
                .words
                .iter()
                .any(|w| w.name == *command && w.meaning == Meaning::Command)
        }) {
            return Err(BuildError::NotACommand {
                word: word.to_owned(),
            });
        }
        let continuation_wait = config.ledger.continuation_wait;
        if continuation_wait.subsec_nanos() != 0 {
            return Err(BuildError::ContinuationWait {
                wait: continuation_wait,
            });
        }
        let lags = front.canceller_timing().lag + front.beams_timing().lag;
        let advance = config.longest_block.saturating_add(lags);
        let most = most_pending(
            config.words.len() as u64,
            directions.len() as u64,
            config.saying_frames,
            scoring.timing().lag,
            advance,
        );
        if most > PENDING_CLAIMS as u64 {
            return Err(BuildError::Pending {
                most,
                words: config.words.len(),
                capacity: PENDING_CLAIMS,
            });
        }
        let reference_block = config.front.reference_block as u64;
        let most_block = scoring.timing().lag + front.beams_timing().lag + 1;
        if reference_block > most_block {
            return Err(BuildError::ReferenceBlock {
                frames: reference_block,
                most: most_block,
            });
        }
        let wake_reach = config
            .saying_frames
            .saturating_add(scoring.timing().lag)
            .saturating_add(scoring.heard_frames())
            .saturating_add(rule.figures().wake_back_frames)
            .saturating_add(SILERO_TIMING.context);
        let speech_reach = sustain
            .frames
            .saturating_add(SILERO_CHUNK as u64)
            .saturating_add(rule.figures().preroll_frames)
            .saturating_add(SILERO_TIMING.context);
        let reach = wake_reach.max(speech_reach);
        let least_retain_frames = lags
            .saturating_add(config.longest_block)
            .saturating_add(reach)
            .saturating_add(rule.hold_frames(SILERO_CHUNK as u64))
            .saturating_add(reference_block - 1);
        let retain_frames = config.front.retain_frames;
        if (retain_frames as u64) < least_retain_frames {
            return Err(BuildError::Retention {
                retain_frames,
                least: least_retain_frames,
            });
        }

        let mut clocks = StreamClocks::new();
        clocks
            .register(config.front.captured, clock)
            .and_then(|()| clocks.register(config.front.beams, clock))
            .expect("the front end refused equal keys, and both are on one clock");
        let link = Link::new(
            config.routes,
            config.lifetimes,
            &ContractTerms {
                poses: Vec::new(),
                motions: Vec::new(),
                continued_wait_s: continuation_wait.as_secs(),
                lifetime_s: lifetime_seconds(config.lifetimes.default()),
                most_lifetime_s: lifetime_seconds(config.lifetimes.most()),
                reports: true,
                volume: Some(contract_volume),
                barge: Some(ContractBarge {
                    speech: config.speech.unmarked,
                    deaf: own.mode() == own_playback::Mode::Mute,
                }),
            },
            Some(&Restarted {
                pod: config.ledger.pod.clone(),
                room: config.ledger.room.clone(),
            }),
        );
        Ok(Pipeline {
            front,
            scoring,
            deciding: Deciding {
                words,
                saying_frames: config.saying_frames,
                own_playback: own,
                pending: Pending::new(),
                arbiter: OneSource::new(config.source),
                source: config.source,
            },
            turn: Turn {
                listening: Listening::new(models.speech, rule, config.listen_gain),
                requests: transcript_requests::Requests::new(),
                hints,
                gate,
                pod: config.ledger.pod.clone(),
                pod_room: config.ledger.room.clone(),
                barge,
                ledger,
                announcements: Announcements::new(announcements),
                volume,
                link,
                clocks,
                epochs: ClockEpochs::new(),
                captured: config.front.captured,
                beams: config.front.beams,
                shown: None,
                advance,
                rate_hz: hz,
                room,
                meter,
                room_mic: config.room_mic,
                metered: None,
            },
            longest_block: config.longest_block,
            least_retain_frames,
            usable: true,
            fresh: true,
        })
    }

    /// The front end's pipeline: its rings and the stages' timings, between
    /// calls.
    pub fn front(&self) -> &aec_beams_pipeline::Pipeline {
        &self.front
    }

    /// The least `front.retain_frames` it was built to take, frames of the
    /// capture's clock: the front end's lags, plus `longest_block`, plus the
    /// greater reach back of a window a grant opens (`saying_frames`, the
    /// wake scorer's lag, the wake heads' reach back, `wake_back_frames` and the
    /// speech scorer's context) and of one speech that cut a reply opens
    /// (`speech.sustain.frames`, one speech chunk, `preroll_frames` and the
    /// speech scorer's context), plus `Rule::hold_frames(SILERO_CHUNK)`,
    /// plus `front.reference_block - 1`, the most a window's reading can
    /// trail the ring's end for the statement. Under it the beams' ring still
    /// holds every frame of an utterance at the showing after it settles.
    pub fn least_retain_frames(&self) -> u64 {
        self.least_retain_frames
    }

    /// The wake hints' window, frames of the capture's clock:
    /// `min(saying_frames, wake_tail_frames + release_frames − the scorer's
    /// claim lag)`, the subtraction saturating. A second word's claim
    /// within it of a grant's wake end withholds the hint.
    pub fn hint_window_frames(&self) -> u64 {
        self.turn.hints.window_frames()
    }

    /// States the epoch of the capture's clock: the front end's
    /// [`aec_beams_pipeline::Pipeline::epoch_began`], whose last showing and
    /// discontinuity of an epoch that ended are handled in the fixed order
    /// under that epoch; then the pipeline's own table; then the scoring,
    /// once for the clock its two streams are on, whose resets of an epoch
    /// that ended are passed on; and where an epoch ended, the floor, the
    /// beams' position and the capture's are forgotten. The first epoch and
    /// an identity already stated end nothing and say nothing. A refusal of
    /// the front end's leaves everything else as it was.
    pub fn epoch_began(
        &mut self,
        epoch: EpochId,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        self.check_usable()?;
        self.fresh = false;
        self.front_call(said, |front, tap| front.epoch_began(epoch, tap))?;
        let clock = self.capture_clock();
        let ended = self.turn.epochs.began(clock, epoch);
        let ended = self.fault(ended.map_err(PipelineError::Clock))?;
        let told = self
            .scoring
            .epoch_began(clock, epoch, &mut |s: wake_scoring_pipeline::Said<'_>| {
                said.emit(Said::Wake(s))
            });
        self.fault(told.map_err(PipelineError::Scoring))?;
        if ended.is_some() {
            self.turn.forget();
        }
        Ok(())
    }

    /// One block of the capture stream, as the front end's
    /// [`aec_beams_pipeline::Pipeline::block`], each showing of the rings and
    /// each thing the front end says handled in the fixed order. Refuses,
    /// before anything changes, a block longer than `longest_block`, and
    /// whatever the front end refuses before anything changes.
    pub fn block(
        &mut self,
        block: &InputBlock<'_>,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        self.check_usable()?;
        self.fresh = false;
        let frames = block.frames() as u64;
        if frames > self.longest_block {
            return Err(PipelineError::BlockTooLong {
                frames,
                longest_block: self.longest_block,
            });
        }
        self.front_call(said, |front, tap| front.block(block, tap))
    }

    /// A gap the capture reported, as the front end's
    /// [`aec_beams_pipeline::Pipeline::gap`]: the capture goes on from the
    /// end of a loss, or from a break's index.
    pub fn gap(&mut self, gap: &Gap, said: &mut impl Sink) -> Result<(), PipelineError> {
        self.check_usable()?;
        self.fresh = false;
        self.front_call(said, |front, tap| front.gap(gap, tap))
    }

    /// Frames dropped, as the front end's
    /// [`aec_beams_pipeline::Pipeline::dropped`]: `span` of the capture's
    /// clock in the epoch it is in, dropped for `cause`.
    pub fn dropped(
        &mut self,
        span: Span,
        cause: DropCause,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        self.check_usable()?;
        self.fresh = false;
        self.front_call(said, |front, tap| front.dropped(span, cause, tap))
    }

    /// One outside input, taken at the reading `now`, said back as
    /// [`Said::Outside`] with its [`Stamp`] before anything that follows from
    /// it:
    ///
    /// - [`Input::Transcript`]: what was heard of `utterance`, the address of
    ///   a [`Said::Transcribe`] not yet answered, to the transcript requests,
    ///   whose [`Said::Requests`] follow the input's [`Said::Outside`]: the
    ///   forgone requests it passes over, itself answered stale when it was
    ///   forgone, or itself held in hand while its utterance is unsettled,
    ///   to go to no stage until capture settles the utterance. Then every
    ///   request due, an answer to a settled utterance among them, is taken
    ///   oldest first and decided on at `now`: its ready said, the gate's
    ///   decision, and that decision to the ledger with the transcript's
    ///   text. Refuses, saying nothing and changing nothing, a transcript the
    ///   requests refuse ([`PipelineError::Transcript`]).
    /// - [`Input::BusEvent`]: one event read from the bus, to the link.
    /// - [`Input::BusEnded`]: the bus attachment is over for good, to the
    ///   link.
    /// - [`Input::Subscribed`]: the answer to a [`Said::Subscribe`] on
    ///   `channel`, to the link.
    /// - [`Input::Published`]: the outcome of a [`Said::Publish`] asked with
    ///   `purpose`, to the link. Refuses, saying nothing and changing
    ///   nothing, a purpose the link could not have asked with.
    /// - [`Input::Voice`]: what became of something an owner asked to be
    ///   said: a turn's to the ledger; an announcement's `Played`, `Cut` and
    ///   `Lost` to the announcements, as the fate of the same name, and its
    ///   `Started` to no stage. Refuses, saying nothing, a play's fate the
    ///   ledger or the announcements refuse.
    /// - [`Input::Time`]: the host's clock read `now`, to the link and the
    ///   ledger; once what they said is routed, every request due, an
    ///   utterance settled with its transcript held, taken oldest first and
    ///   decided on at `now` as for a transcript; then the device offered to
    ///   the announcements. Says nothing when none of the three says
    ///   anything, the ledger did not keep the reading and no request is
    ///   due.
    ///
    /// **Clocks.** `now` is a reading of the host's monotonic clock from the
    /// caller's origin, as on every operation that takes one; the input is
    /// stamped with it and with where the capture stream stands, as it is
    /// taken. An utterance's address is of the capture's clock.
    pub fn take(
        &mut self,
        input: Input<'_>,
        now: Duration,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        self.fresh = false;
        match input {
            Input::Transcript { utterance, heard } => self.transcript(utterance, heard, now, said),
            Input::BusEvent(event) => self.bus_event(event, now, said),
            Input::BusEnded(end) => self.bus_ended(end, now, said),
            Input::Subscribed { channel, answer } => {
                self.subscribed(channel, answer.clone(), now, said)
            }
            Input::Published { purpose, outcome } => {
                self.published(purpose.clone(), outcome.clone(), now, said)
            }
            Input::Voice { owner, voice } => self.voice(owner, voice, now, said),
            Input::Time => self.time(now, said),
        }
    }

    /// [`Input::Transcript`], as [`Pipeline::take`] states it.
    fn transcript(
        &mut self,
        utterance: &Address,
        heard: Result<&Transcript, &Failure>,
        now: Duration,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        self.check_usable()?;
        let mut out = Vec::new();
        self.turn
            .requests
            .answered(utterance, heard, &mut |r| out.push(r))
            .map_err(|misuse| PipelineError::Transcript {
                utterance: *utterance,
                misuse,
            })?;
        said.emit(Said::Outside {
            stamp: self.stamp(now),
            input: Input::Transcript { utterance, heard },
        });
        for r in out {
            said.emit(Said::Requests(r));
        }
        let done = self.turn.decide_due(now, said);
        self.fault(done)
    }

    /// [`Input::BusEvent`].
    fn bus_event(
        &mut self,
        event: &Event,
        now: Duration,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        self.check_usable()?;
        said.emit(Said::Outside {
            stamp: self.stamp(now),
            input: Input::BusEvent(event),
        });
        let ((), out) = self
            .turn
            .ask_link(|link, mut act, mut says| link.event(event, now, &mut act, &mut says));
        let done = self.turn.route_link(out, now, said);
        self.fault(done)
    }

    /// [`Input::BusEnded`].
    fn bus_ended(
        &mut self,
        end: &End,
        now: Duration,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        self.check_usable()?;
        said.emit(Said::Outside {
            stamp: self.stamp(now),
            input: Input::BusEnded(end),
        });
        let ((), out) = self
            .turn
            .ask_link(|link, _, mut says| link.ended(end, &mut says));
        let done = self.turn.route_link(out, now, said);
        self.fault(done)
    }

    /// [`Input::Subscribed`].
    fn subscribed(
        &mut self,
        channel: &str,
        answer: Result<Subscribed, CallFailure>,
        now: Duration,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        self.check_usable()?;
        said.emit(Said::Outside {
            stamp: self.stamp(now),
            input: Input::Subscribed {
                channel,
                answer: &answer,
            },
        });
        let ((), out) = self.turn.ask_link(|link, mut act, mut says| {
            link.subscribed(channel, answer, now, &mut act, &mut says)
        });
        let done = self.turn.route_link(out, now, said);
        self.fault(done)
    }

    /// [`Input::Published`].
    fn published(
        &mut self,
        purpose: Purpose,
        outcome: Result<(), CallFailure>,
        now: Duration,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        self.check_usable()?;
        let (taken, out) = self.turn.ask_link(|link, mut act, mut says| {
            link.published(purpose.clone(), outcome.clone(), &mut act, &mut says)
        });
        taken.map_err(PipelineError::Purpose)?;
        said.emit(Said::Outside {
            stamp: self.stamp(now),
            input: Input::Published {
                purpose: &purpose,
                outcome: &outcome,
            },
        });
        let done = self.turn.route_link(out, now, said);
        self.fault(done)
    }

    /// [`Input::Voice`].
    fn voice(
        &mut self,
        owner: &Owner,
        voice: Voice,
        now: Duration,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        self.check_usable()?;
        match owner {
            Owner::Turn(turn) => {
                let mut out = Vec::new();
                self.turn
                    .ledger
                    .voice(turn, voice, now, &mut |s| out.push(s))
                    .map_err(PipelineError::Voice)?;
                said.emit(Said::Outside {
                    stamp: self.stamp(now),
                    input: Input::Voice { owner, voice },
                });
                let done = self.turn.told(out, said);
                self.fault(done)
            }
            Owner::Announcement(announcement) => {
                let fate = match voice {
                    Voice::Started { .. } => None,
                    Voice::Played => Some(Fate::Played),
                    Voice::Cut => Some(Fate::Cut),
                    Voice::Lost => Some(Fate::Lost),
                };
                let mut out = Vec::new();
                if let Some(fate) = fate {
                    self.turn
                        .announcements
                        .voice(*announcement, fate, now, &mut |s| out.push(s))
                        .map_err(PipelineError::AnnouncementVoice)?;
                }
                said.emit(Said::Outside {
                    stamp: self.stamp(now),
                    input: Input::Voice { owner, voice },
                });
                let done = self.turn.announced(out, said);
                self.fault(done)
            }
        }
    }

    /// [`Input::Time`].
    fn time(&mut self, now: Duration, said: &mut impl Sink) -> Result<(), PipelineError> {
        self.check_usable()?;
        let ((), asked) = self
            .turn
            .ask_link(|link, mut act, _| link.time(now, &mut act));
        let mut out = Vec::new();
        let kept = self.turn.ledger.time(now, &mut |s| out.push(s));
        let quiet = asked.is_empty() && out.is_empty() && !kept && !self.turn.requests.has_due();
        if !quiet {
            said.emit(Said::Outside {
                stamp: self.stamp(now),
                input: Input::Time,
            });
            let done = self
                .turn
                .route_link(asked, now, said)
                .and_then(|()| self.turn.told(out, said))
                .and_then(|()| self.turn.decide_due(now, said));
            self.fault(done)?;
        }
        let engaged = self.turn.engaged();
        let mut offered = Vec::new();
        self.turn
            .announcements
            .offer(engaged, now, &mut |s| offered.push(s));
        if offered.is_empty() {
            return Ok(());
        }
        if quiet {
            said.emit(Said::Outside {
                stamp: self.stamp(now),
                input: Input::Time,
            });
        }
        let done = self.turn.offered(offered, now, said);
        self.fault(done)
    }

    /// Where the capture stream stands, beside `now`.
    fn stamp(&self, now: Duration) -> Stamp {
        let at = self
            .front
            .expected()
            .zip(self.turn.epoch_of(self.turn.captured))
            .map(|(at, epoch)| Address {
                stream: self.turn.captured,
                epoch,
                span: Span::new(at, at).expect("an empty span"),
            });
        Stamp { at, now }
    }

    /// One call of the front end's, `call`, with the stages behind it as its
    /// tap. A failure behind the front end, and a front end's error that left
    /// the front end unusable, leave the pipeline unusable.
    fn front_call<S: Sink>(
        &mut self,
        said: &mut S,
        call: impl FnOnce(
            &mut aec_beams_pipeline::Pipeline,
            &mut Showing<'_, S>,
        ) -> Result<(), FrontError>,
    ) -> Result<(), PipelineError> {
        let mut showing = Showing {
            scoring: &mut self.scoring,
            deciding: &mut self.deciding,
            turn: &mut self.turn,
            said,
            failed: None,
        };
        let called = call(&mut self.front, &mut showing);
        if let Some(error) = showing.failed {
            self.usable = false;
            return Err(error);
        }
        if !self.front.usable() {
            self.usable = false;
        }
        called.map_err(PipelineError::Front)
    }

    /// `result`, leaving the pipeline unusable when it is an error.
    fn fault<T>(&mut self, result: Result<T, PipelineError>) -> Result<T, PipelineError> {
        if result.is_err() {
            self.usable = false;
        }
        result
    }

    fn check_usable(&self) -> Result<(), PipelineError> {
        if self.usable {
            Ok(())
        } else {
            Err(PipelineError::Unusable)
        }
    }
}
