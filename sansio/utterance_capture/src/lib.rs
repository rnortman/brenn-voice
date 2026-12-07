//! Utterance capture: where an utterance starts and ends, and when a window
//! opened to hear one closed with nothing heard.
//!
//! A stage under `brenn_stage`'s conventions. It owns the endpointing rule
//! and the listen window.
//!
//! - [`Figures`] are the rule as data and [`Rule`] its validated form; it
//!   holds nothing that changes. [`Figures::PORTED`] is a working rule, in
//!   frames at a nominal 16 kHz.
//! - [`Capture`] is the state: no window, or one window with its
//!   [`Endpointer`]. A window is opened by [`Capture::granted`], for a wake
//!   request an arbiter granted, or by [`Capture::listen`], for a request
//!   to listen after a turn's reply or an announcement, or by
//!   [`Capture::barged`], for speech that cut the source's own reply with no
//!   wake word, or by [`Capture::declined`], which gives back the wait a
//!   declined utterance spent. [`Ear`] names where a talker over a reply is
//!   listened for, for whoever decides that speech cut it. [`Capture::probability`] takes one
//!   speech probability of the stream and channel the window names, and
//!   [`Capture::discontinuity`] closes the window. [`Capture::playback`]
//!   takes one block of the source's own playback statement, kept where the
//!   rule has an own-playback rule, whether or not a window is open.
//!   [`Capture::transcribed`] settles the open window's utterance when its
//!   transcript is in hand.
//! - What it says is a [`Said`]: that a window opened, that speech began,
//!   that a wake word stood alone ([`Said::Held`]), an utterance as the
//!   address of its audio, that an utterance already said is withdrawn
//!   because speech resumed, that it is settled, that a window closed and
//!   why, and that a listen request opened none ([`Said::Unopened`]).
//!
//! # A window
//!
//! A granted address opens a window from the claim's `wake_end` less
//! `wake_back_frames` (`from`) to `wake_end` plus `command_wait_frames` (the
//! deadline); a granted command opens nothing, being complete in itself. A
//! listen request opens one from the end of its span for
//! `listen_wait_frames`. Speech that cut the source's own reply (a barge)
//! opens one from the run of speech's start less `preroll_frames`, raised to
//! the earliest frame its caller can still read, to the run's end plus
//! `command_wait_frames`: the endpointer, reading the same speech again,
//! places the run's start a preroll before its onset run. Probabilities whose span starts before `from` are
//! not listened to. Each probability the window reads goes to its
//! endpointer, and then:
//!
//! 1. speech beginning says [`Said::Onset`], from the speech's start raised
//!    to `from`; the window's first run's start is kept;
//! 2. a run ending, in a window a grant opened, within `wake_tail_frames` of
//!    the wake's end is the wake word alone: [`Said::Held`], stamped with the
//!    run from its start raised to `from`, with the deadline re-dated to the
//!    run's end plus `command_wait_frames`, and no utterance. Any other run ending says [`Said::Utterance`];
//! 3. an utterance in a grant's first window starts at the window's first
//!    run's start if that is at or before `wake_end`, and at `from`
//!    otherwise, so it holds the wake's end whether or not the speech scorer
//!    heard the wake word; one of a listen request or a barge, or in a
//!    window given back, starts at its run's start, raised to `from`. It ends where the
//!    run ended;
//! 4. speech resuming after an utterance was said says [`Said::Withdrawn`],
//!    and a longer utterance with the same start follows;
//! 5. the run becoming final after an utterance was said says
//!    [`Said::Settled`] and closes the window [`Closing::Heard`]; an
//!    utterance ended by the cap is settled and the window closed at once;
//!    and the utterance's transcript in hand ([`Capture::transcribed`])
//!    settles it as it stands and closes the window the same way;
//! 6. with nothing in flight (no speech, no onset run building, no
//!    continuation awaited) and the probability's span ending at or past the
//!    deadline, the window closes [`Closing::NothingHeard`]. The deadline
//!    bounds where speech may begin, not where it must end.
//!
//! An opening while a window is open supersedes it: a run in progress is
//! dropped unsaid, an utterance said and not settled is settled as it
//! stands, and the window closes [`Closing::Superseded`] before the new one
//! opens. A discontinuity does the same and closes it
//! [`Closing::Discontinuity`]. A listen request over a window a grant opened
//! supersedes it only where the request's deadline is after the window's;
//! otherwise the wake's wait stands and the request says
//! [`Said::Unopened`].
//!
//! # A decline
//!
//! A window closing [`Closing::Heard`] keeps the wait it spent, in place of
//! any kept before: its stream, channel, direction, route and opening, the
//! utterance's span, the end of the last probability it read, and the
//! deadline the wait comes back with. That is the window's own deadline for
//! a window a listen request or a barge opened or that was itself given back, and the
//! utterance's end plus `command_wait_frames` for a grant's first window:
//! a wake's wait is dated once, by its first command. No other closing
//! keeps one. Any window opening, and a discontinuity, forget it; a granted
//! command, which opens nothing, leaves it.
//!
//! [`Capture::declined`] of that utterance gives the wait back: a window
//! opens from where the spent one stopped reading, or the earliest frame
//! the caller can still read if later, to the deadline kept, and says
//! [`Said::Opened`] naming the utterance in `restores`. What was said while
//! the turn decided is heard whole. A window given back differs from a
//! first one only where it starts: its utterance starts at its run's start
//! raised to `from`, whatever opened it, and no run in it is the wake word
//! alone, since every run ends at or past the declined utterance's end, a
//! `wake_tail_frames` past the wake's end. Its opening is the grant's or the
//! listen request's, as before. Where the wait has run out, it opens and
//! closes [`Closing::NothingHeard`] in one call.
//!
//! # The source's own playback
//!
//! Where the rule has an own-playback rule ([`Rule::own_playback`]), the
//! stage keeps the source's playback statement, and a probability the window
//! would read, once its span is found to continue the window's, goes through
//! three steps before its endpointer:
//!
//! 1. a probability whose span ends past the statement's end, or with no
//!    block handed, is refused with [`CaptureError::PlaybackBehind`]: no
//!    probability is read over frames nobody has stated;
//! 2. in a window a listen request opened, a probability over whose span the
//!    device plays closes the window: a run in progress is dropped unsaid, an
//!    utterance said and not settled is settled as it stands, and the window
//!    closes [`Closing::Playback`], with no onset said of that probability.
//!    That holds in either mode. No other window is closed for playback: a
//!    grant's and a barge's read on while the device's sound dies away;
//! 3. under `Mute`, a probability in whose span the device sounds, playing
//!    or in the tail after, is read as zero. No speech begins there, and a run
//!    in progress when the device starts is ended by the endpointer's own
//!    rule; a run so ended resumes, as any other, on speech read within its
//!    continuation. The deadline is not moved. Under `Wake` every probability
//!    is read as it is.
//!
//! Every [`Utterance`] says whether the device played in any frame from its
//! start to the end of the probability at which it was said
//! ([`Utterance::over_playback`]); with no own-playback rule it says that it
//! was told nothing. Without an own-playback rule no statement is taken and
//! none of the steps applies.
//!
//! # Clocks
//!
//! Every probability handed to one window is of one stream, on one clock, in
//! one epoch, with spans in order and none missing; glue holds that, and
//! tells the stage of anything else with [`Capture::discontinuity`]. A
//! granted request's `wake_end` and span are read as indices of the clock of
//! the stream listened on: [`Heard::stream`] is on the request's stream's
//! clock, in its epoch. That is glue's to hold with its table of clocks; the
//! stage compares no two stream keys and is handed no clock and no epoch. A
//! request scored on another clock reaches a window only through a stage
//! that crosses clocks. Every length in [`Figures`], every deadline and
//! [`Rule::timing`] are frames of that clock; a duration only at its nominal
//! rate. A window does not outlive a discontinuity. A probability, a
//! threshold and a route are on no clock.
//!
//! Every window of one state is on streams of that clock in one epoch, so a
//! listen request's deadline and an open window's are compared as frames of
//! one clock; glue holds that. A [`Decline`]'s stream and span are the
//! utterance's as capture said it, and its `readable_from` is a frame of that
//! stream's clock in the epoch the utterance was said in: glue hands a
//! decline only while the stream's clock is in that epoch. The stage compares
//! the span for equality and `readable_from` with frames of the same stream.
//! A discontinuity forgets the wait spent, so none outlives one. A
//! [`Transcribed`]'s stream and span are likewise the utterance's as capture
//! said it, compared for equality, and glue hands one only while the
//! stream's clock is in the epoch the utterance was said in. A
//! [`Barged`]'s span is the run of speech that cut, and its `readable_from`
//! a frame, both of the clock of the stream it names in the epoch the run
//! was scored in; glue hands it only while that holds. An [`Ear`] names a
//! stream and holds no frame.
//!
//! The playback statement handed to one state is of a stream on the clock of
//! every stream it opens a window on, in one epoch: glue's to hold with its
//! table of clocks. Its blocks are in order, none missing, and are kept
//! whether or not a window is open, since a window's `from` reaches back
//! before it opened. [`Capture::discontinuity`] forgets them. The own-playback
//! rule's `tail_frames` is frames of that clock.
//!
//! # Known limits
//!
//! - The statement keeps sixteen runs. A frame before the oldest run kept is
//!   answered as played over: a listen window reading it is closed, under
//!   `Mute` it is read as zero, and an utterance over it is marked.
//! - Under `Mute`, a window's wait is not extended by the time it was deaf.
//! - Under `Mute`, an utterance whose run went on past a stretch the device
//!   sounded in, or that a grant's window said after one, names the muted
//!   frames in its span, the device's sound in them.
//! - An utterance may be withdrawn until it is settled, which is
//!   `continuation_frames` after its speech ended; the utterance's
//!   transcript in hand ends that wait early, and nothing else does. Speech
//!   after a transcript ended it belongs to no window. [`Rule::timing`] and
//!   [`Rule::hold_frames`] stay upper bounds.
//! - A wake's wait that is spent does not keep a listen request out: the
//!   stage is told of a decline and not of a dispatch, so it cannot tell a
//!   wait whose verdict is still coming from one whose utterance became a
//!   turn. A listen request opens its window and the spent wait is
//!   forgotten.
//! - A listen window a grant superseded is not opened again when the wake's
//!   wait runs out with nothing said, though its own deadline may be later.
//! - A wake word granted while a window is open leaves an utterance already
//!   said standing, and the new window may hear some of the same frames
//!   again: two utterances can overlap.
//! - A command shorter than `wake_tail_frames` spoken in one breath with the
//!   wake word is held as the wake word alone, and is lost if nothing
//!   follows.
//! - The stage names frames and reads none. Whether an utterance's span can
//!   still be read when it is said is the retention of whoever reads it.
//!
//! # Saved state
//!
//! [`Capture::save`] and [`Capture::restore`] carry the state under
//! `brenn_stage::saved`'s rules: the window open with its endpointer, the
//! wait spent and the playback statement. The rule is configuration and is
//! handed in again. [`Route`], [`Opening`], [`Utterance`] and [`Ear`], which
//! other states hold, each have a `save` and a `restore` of their own, and so does
//! the [`Endpointer`].
//!
//! # Allocation
//!
//! None: the state and every message body are plain `Copy` data, a route is
//! held inline, and a save into a vector with room allocates nothing. One
//! call says at most three messages.

use std::fmt;

use brenn_stage::{Message, MessageSink, Span, SpanError, StreamKey, Timing};
use own_playback::{Behind, Mode, Playing, Sounding};
use speech_probability::SpeechProbability;
use wake_claim::Direction;
use wake_policy::{Meaning, WakeRequest};

mod endpointer;
mod saving;

/// Runs of the playback statement a state keeps.
const RUNS: usize = 16;

pub use endpointer::{End, Endpoint, Endpointer};

/// The endpointing rule and the listen window, as data. Every length is in
/// frames of the clock of the stream listened on; a threshold is on no clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Figures {
    /// P(speech) at or above which a probability counts towards an onset,
    /// and resumes a run that ended.
    pub onset: f32,
    /// P(speech) below which a probability counts towards a release.
    pub release: f32,
    /// Consecutive frames at or above `onset` that begin speech.
    pub onset_frames: u64,
    /// Consecutive frames below `release` that end a speech run.
    pub release_frames: u64,
    /// Frames after a run's end in which speech resuming continues it.
    pub continuation_frames: u64,
    /// Frames before an onset that belong to the speech.
    pub preroll_frames: u64,
    /// The longest utterance.
    pub max_utterance_frames: u64,
    /// How far before a wake's end its window begins.
    pub wake_back_frames: u64,
    /// A run ending within this of the wake's end is the wake word alone.
    pub wake_tail_frames: u64,
    /// How long a granted address waits for speech to begin.
    pub command_wait_frames: u64,
    /// How long a listen request waits for speech to begin.
    pub listen_wait_frames: u64,
}

impl Figures {
    /// A working rule, in frames at a nominal 16 kHz: onset 0.5,
    /// release 0.35, three 512-frame chunks to onset, eight to end a run,
    /// thirty-one of continuation, a 0.5 s preroll and a 60 s cap; a window
    /// from 1.5 s before the wake's end, a wake-alone tail of 0.5 s, and
    /// waits of 8 s.
    pub const PORTED: Figures = Figures {
        onset: 0.5,
        release: 0.35,
        onset_frames: 1_536,
        release_frames: 4_096,
        continuation_frames: 15_872,
        preroll_frames: 8_000,
        max_utterance_frames: 960_000,
        wake_back_frames: 24_000,
        wake_tail_frames: 8_000,
        command_wait_frames: 128_000,
        listen_wait_frames: 128_000,
    };

    fn lengths(&self) -> [(&'static str, u64); 9] {
        [
            ("onset_frames", self.onset_frames),
            ("release_frames", self.release_frames),
            ("continuation_frames", self.continuation_frames),
            ("preroll_frames", self.preroll_frames),
            ("max_utterance_frames", self.max_utterance_frames),
            ("wake_back_frames", self.wake_back_frames),
            ("wake_tail_frames", self.wake_tail_frames),
            ("command_wait_frames", self.command_wait_frames),
            ("listen_wait_frames", self.listen_wait_frames),
        ]
    }
}

/// Why [`Rule::new`] refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidRule {
    /// `onset` is not finite or not inside (0, 1).
    Onset,
    /// `release` is not finite or not inside (0, 1).
    Release,
    /// `release` is above `onset`.
    ReleaseAboveOnset,
    /// The length named is zero.
    ZeroLength { figure: &'static str },
}

impl fmt::Display for InvalidRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Onset => write!(
                f,
                "an onset threshold that is not finite or not inside (0, 1)"
            ),
            Self::Release => write!(
                f,
                "a release threshold that is not finite or not inside (0, 1)"
            ),
            Self::ReleaseAboveOnset => write!(f, "a release threshold above the onset threshold"),
            Self::ZeroLength { figure } => write!(f, "{figure} is zero"),
        }
    }
}

impl std::error::Error for InvalidRule {}

/// The endpointing rule and the listen window, validated, and the source's
/// own-playback rule. `Copy`, and holds nothing that changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rule {
    figures: Figures,
    own_playback: Option<own_playback::Rule>,
}

impl Rule {
    /// The rule of `figures`. `own_playback` is the source's own-playback
    /// rule, whose tail is frames of the clock of the stream listened on;
    /// `None` for a source that states no playback. Refuses a threshold that
    /// is not finite or not inside (0, 1), a `release` above `onset`, and any
    /// length of zero.
    pub fn new(
        figures: Figures,
        own_playback: Option<own_playback::Rule>,
    ) -> Result<Rule, InvalidRule> {
        let inside = |t: f32| t.is_finite() && t > 0.0 && t < 1.0;
        if !inside(figures.onset) {
            return Err(InvalidRule::Onset);
        }
        if !inside(figures.release) {
            return Err(InvalidRule::Release);
        }
        if figures.release > figures.onset {
            return Err(InvalidRule::ReleaseAboveOnset);
        }
        if let Some((figure, _)) = figures.lengths().into_iter().find(|&(_, len)| len == 0) {
            return Err(InvalidRule::ZeroLength { figure });
        }
        Ok(Rule {
            figures,
            own_playback,
        })
    }

    /// The figures, as validated.
    pub fn figures(&self) -> &Figures {
        &self.figures
    }

    /// The source's own-playback rule; `None` for a source that states no
    /// playback.
    pub fn own_playback(&self) -> Option<own_playback::Rule> {
        self.own_playback
    }

    /// The stage's timing, in frames of the clock of the stream listened on:
    /// once handed probabilities through frame `b`, it has said everything
    /// about speech that ended at or before `b - lag`. It needs no look-back
    /// of its own; the speech scorer's is the scorer's.
    ///
    /// That holds for probabilities whose spans are each `p` frames long,
    /// `p` dividing both `release_frames` and `continuation_frames`. The
    /// stage sees time only at a probability's end, so each of its two waits
    /// runs on to the first probability ending at or past it: with spans of
    /// at most `p` frames otherwise, what it says of speech that ended at `e`
    /// may come as late as the probability ending at
    /// `e + lag + 2 * (p - 1)`.
    pub fn timing(&self) -> Timing {
        Timing {
            lag: self
                .figures
                .release_frames
                .saturating_add(self.figures.continuation_frames),
            context: 0,
        }
    }

    /// How long an utterance's audio must stay readable, in frames of the
    /// clock of the stream listened on: the most frames from the start of an
    /// utterance's span to the end of the probability at which the stage says
    /// it settled, when every probability's span is at most
    /// `probability_frames` long. Saturating.
    ///
    /// It is the sum of three bounds, `p` for `probability_frames`:
    ///
    /// - from a run's start to its settling, `max_utterance_frames +
    ///   continuation_frames + 2 * (p - 1)`: a run released just inside the
    ///   cap, resumed by the last probability the continuation allows and
    ///   capped by the next; or `preroll_frames + onset_frames + 1 + 2 * (p -
    ///   1)` where that is more, for a cap shorter than the onset;
    /// - from a granted utterance's start to its run's start,
    ///   `wake_back_frames + wake_tail_frames + command_wait_frames - 2 -
    ///   preroll_frames`: an utterance starting at the window's `from` whose
    ///   held wake re-dated the deadline as late as it can, and whose run's
    ///   onset began one frame before that deadline;
    /// - nothing for a listen window, whose utterance starts at its run's
    ///   start.
    ///
    /// The sum is reached by probabilities of lengths up to `p`, and no
    /// script of such probabilities exceeds it. It reads no clock and relates
    /// the stream's frames to nothing else.
    pub fn hold_frames(&self, probability_frames: u64) -> u64 {
        let f = &self.figures;
        let run = f
            .max_utterance_frames
            .saturating_add(f.continuation_frames)
            .max(
                f.preroll_frames
                    .saturating_add(f.onset_frames)
                    .saturating_add(1),
            );
        let late = probability_frames.saturating_sub(1).saturating_mul(2);
        let before_run = f
            .wake_back_frames
            .saturating_add(f.wake_tail_frames)
            .saturating_add(f.command_wait_frames)
            .saturating_sub(2)
            .saturating_sub(f.preroll_frames);
        run.saturating_add(late).saturating_add(before_run)
    }
}

/// The most bytes of a [`Route`].
pub const ROUTE_BYTES: usize = 64;

/// Where what is heard goes: a granted address's route, or a listen
/// request's. An opaque name of at most [`ROUTE_BYTES`] bytes of UTF-8,
/// held inline so a window keeps it without allocating. On no clock.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Route {
    bytes: [u8; ROUTE_BYTES],
    len: u8,
}

/// Why [`Route::new`] refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteError {
    /// The empty string.
    Empty,
    /// A name of `len` bytes, more than [`ROUTE_BYTES`].
    TooLong { len: usize },
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "an empty route"),
            Self::TooLong { len } => {
                write!(f, "a route of {len} bytes, more than {ROUTE_BYTES}")
            }
        }
    }
}

impl std::error::Error for RouteError {}

impl Route {
    /// The route named `name`. Refuses the empty string and a name of more
    /// than [`ROUTE_BYTES`] bytes.
    pub fn new(name: &str) -> Result<Route, RouteError> {
        let len = name.len();
        if len == 0 {
            return Err(RouteError::Empty);
        }
        if len > ROUTE_BYTES {
            return Err(RouteError::TooLong { len });
        }
        let mut bytes = [0; ROUTE_BYTES];
        bytes[..len].copy_from_slice(name.as_bytes());
        Ok(Route {
            bytes,
            len: len as u8,
        })
    }

    /// The name.
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.len)])
            .expect("a route holds the bytes of a str")
    }
}

impl fmt::Debug for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Route").field(&self.as_str()).finish()
    }
}

/// What to listen on for a granted request: a stream on the request's
/// stream's clock, in its epoch, one channel of it, and where that channel
/// listens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Heard {
    /// The stream listened on.
    pub stream: StreamKey,
    /// Which channel of it.
    pub channel: usize,
    /// Where that channel listens.
    pub direction: Direction,
}

/// A request to listen after a turn's reply or an announcement, without the
/// wake word: the body of a `Message` whose stream is
/// the stream to listen on and whose span is the frames the request is
/// about, as its sender states them. Listening begins at the span's end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listen<'r> {
    /// Which channel of the stream to listen on.
    pub channel: usize,
    /// Where that channel listens.
    pub direction: Direction,
    /// Where what is heard goes.
    pub route: &'r str,
}

/// What opened a window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Opening {
    /// A granted address: the granted request's envelope and where its word
    /// ended, indices of the clock of the stream listened on, so a reader can
    /// trim the word. In a window given back after a decline, `wake_end` is
    /// before the utterance's span: there is no word to trim.
    Grant {
        /// The stream the request's claim was scored on.
        stream: StreamKey,
        /// The claim's span.
        span: Span,
        /// Where the word ended.
        wake_end: u64,
    },
    /// A listen request.
    Listen,
    /// Speech that cut the source's own reply, with no wake word.
    Barge,
}

/// Where a talker is listened for without the wake word, and where what is
/// heard goes: a stream, one channel of it, where that channel listens, and
/// a route. On no clock: it names a stream and holds no frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ear {
    /// The stream listened on.
    pub stream: StreamKey,
    /// Which channel of it.
    pub channel: usize,
    /// Where that channel listens.
    pub direction: Direction,
    /// Where what is heard goes.
    pub route: Route,
}

/// Speech that cut the source's own reply: the body of a `Message` whose
/// stream is the stream to listen on and whose span is the run of speech
/// that cut, frames of that stream's clock in its epoch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Barged<'r> {
    /// Which channel of the stream to listen on.
    pub channel: usize,
    /// Where that channel listens.
    pub direction: Direction,
    /// Where what is heard goes.
    pub route: &'r str,
    /// The earliest frame of that stream the caller can still give
    /// probabilities from.
    pub readable_from: u64,
}

/// A window opened. Stamped with the stream listened on and the span from
/// `from` to the deadline: where speech may begin. Its stream, channel and
/// span's start are the frames speech probabilities are wanted from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opened {
    /// The channel listened on.
    pub channel: usize,
    /// Where it listens.
    pub direction: Direction,
    /// Where what is heard goes.
    pub route: Route,
    /// What opened the window.
    pub opening: Opening,
    /// The declined utterance whose wait this window gives back, stamped
    /// with its span on the stream listened on; `None` for every other
    /// opening.
    pub restores: Option<Span>,
}

/// A listen request that opened no window: a window a grant opened stands
/// and waits at least as long. Stamped with the request's stream and span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unopened {
    /// The standing window's deadline, a frame of the clock of the stream
    /// listened on.
    pub deadline: u64,
}

/// The turn's decline of an utterance: the body of a `Message` stamped with
/// the utterance's stream and span, as capture said it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decline {
    /// The earliest frame of that stream the caller can still give
    /// probabilities from.
    pub readable_from: u64,
}

/// Speech began. Stamped with the speech so far, from its start raised to
/// the window's `from`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Onset;

/// A run of speech that was the wake word alone: no utterance is said of it.
/// Stamped with the run, from its start raised to the window's `from`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held {
    /// Where the word ended.
    pub wake_end: u64,
    /// The deadline the window now has: the run's end plus
    /// `command_wait_frames`.
    pub deadline: u64,
}

/// An utterance: the address of its audio. Stamped with the stream listened
/// on and the utterance's span.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Utterance {
    /// The channel listened on.
    pub channel: usize,
    /// Where it listens.
    pub direction: Direction,
    /// Where it goes.
    pub route: Route,
    /// What opened the window.
    pub opening: Opening,
    /// Why its speech ended.
    pub end: End,
    /// Whether the source's own playback played in any frame from the
    /// utterance's start to the end of the probability at which it was said;
    /// `None` where the rule has no own-playback rule and the stage was told
    /// nothing.
    pub over_playback: Option<bool>,
}

/// An utterance already said is withdrawn: speech resumed, and a longer one
/// with the same start follows. Stamped with the withdrawn utterance's span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Withdrawn;

/// An utterance already said is settled: it will not be withdrawn. Stamped
/// with its span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settled;

/// The transcript of an utterance is in hand: the body of a `Message`
/// stamped with the utterance's stream and span, as capture said it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transcribed;

/// A window closed. Stamped with the span from its `from` to the end of the
/// last probability it read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Closed {
    /// Why.
    pub reason: Closing,
}

/// Why a window closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    /// Its utterance was settled.
    Heard,
    /// Its deadline passed with nothing in flight.
    NothingHeard,
    /// Another opening took its place.
    Superseded,
    /// A discontinuity.
    Discontinuity,
    /// The source's own playback played over a probability a window a listen
    /// request opened would have read.
    Playback,
}

/// What the stage says. Every message is stamped with the stream listened
/// on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Said {
    /// Span `[from, deadline)`: where speech may begin.
    Opened(Message<Opened>),
    /// Span: the speech so far.
    Onset(Message<Onset>),
    /// Span: the run that was the wake word alone, from its start raised to
    /// the window's `from`.
    Held(Message<Held>),
    /// Span: the utterance's audio.
    Utterance(Message<Utterance>),
    /// Span: the utterance withdrawn.
    Withdrawn(Message<Withdrawn>),
    /// Span: the utterance settled.
    Settled(Message<Settled>),
    /// Span: from `from` to the end of the last probability read.
    Closed(Message<Closed>),
    /// Span: the listen request's, on its stream.
    Unopened(Message<Unopened>),
}

/// Why an operation on [`Capture`] refused. A refusal changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureError {
    /// A probability whose span does not start where the window's last one
    /// ended.
    Gap(SpanError),
    /// A route [`Route`] does not take.
    Route(RouteError),
    /// A probability that is not finite or not in `[0, 1]`.
    Probability,
    /// A block of the playback statement that does not continue the last.
    Playback(SpanError),
    /// A probability a window would read whose span ends past the playback
    /// statement's end, or with no block handed.
    PlaybackBehind(Behind),
    /// A transcript of an utterance that is not the open window's utterance
    /// said and not settled: no window, none unsettled, or another stream or
    /// span.
    NotUnsettled,
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Gap(e) => write!(f, "a speech probability not continuing the window's: {e}"),
            Self::Route(e) => write!(f, "{e}"),
            Self::Probability => write!(
                f,
                "a speech probability that is not finite or not in [0, 1]"
            ),
            Self::Playback(e) => write!(f, "a playback block refused: {e}"),
            Self::PlaybackBehind(behind) => write!(f, "a speech probability that {behind}"),
            Self::NotUnsettled => write!(
                f,
                "a transcript of an utterance that is not the open window's unsettled one"
            ),
        }
    }
}

impl std::error::Error for CaptureError {}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Window {
    stream: StreamKey,
    channel: usize,
    direction: Direction,
    route: Route,
    opening: Opening,
    from: u64,
    deadline: u64,
    /// The end of the last probability read; `from` before any.
    read: u64,
    /// The start of the window's first speech run, raised to `from`.
    first_run: Option<u64>,
    /// The utterance said and not yet settled.
    unsettled: Option<Span>,
    /// The declined utterance whose wait this window gives back.
    restores: Option<Span>,
    endpointer: Endpointer,
}

impl Window {
    /// A window on `on`, opened by `opening`, listening from `from` until
    /// `deadline`, frames of `on`'s stream's clock: nothing read yet, no
    /// speech heard, a fresh endpointer.
    fn new(on: Heard, route: Route, opening: Opening, from: u64, deadline: u64) -> Self {
        Self {
            stream: on.stream,
            channel: on.channel,
            direction: on.direction,
            route,
            opening,
            from,
            deadline,
            read: from,
            first_run: None,
            unsettled: None,
            restores: None,
            endpointer: Endpointer::new(),
        }
    }

    /// What the window keeps for a decline of `utterance`, settled as it
    /// closes `Heard`: the deadline it comes back with is its own for a
    /// window a listen request opened or that was given back, and the
    /// utterance's end plus `command_wait_frames` for a grant's first.
    fn spent(&self, rule: &Rule, utterance: Span) -> Spent {
        let deadline = match (self.opening, self.restores) {
            (Opening::Grant { .. }, None) => utterance
                .end()
                .saturating_add(rule.figures().command_wait_frames),
            _ => self.deadline,
        };
        Spent {
            on: Heard {
                stream: self.stream,
                channel: self.channel,
                direction: self.direction,
            },
            route: self.route,
            opening: self.opening,
            utterance,
            read: self.read,
            deadline,
        }
    }

    fn message<B>(&self, span: Span, body: B) -> Message<B> {
        Message {
            stream: self.stream,
            span,
            body,
        }
    }

    fn span(&self, start: u64, end: u64) -> Span {
        Span::new(start, end).expect("a window's spans start before they end")
    }

    /// The span from `start` raised to `from`, no later than `end`, to `end`.
    fn raised(&self, start: u64, end: u64) -> Span {
        self.span(start.max(self.from).min(end), end)
    }

    /// Settles what is unsettled and closes, for `reason`.
    fn close(&self, reason: Closing, said: &mut impl MessageSink<Said>) {
        if let Some(utterance) = self.unsettled {
            said.emit(Said::Settled(self.message(utterance, Settled)));
        }
        let span = self.span(self.from, self.read);
        said.emit(Said::Closed(self.message(span, Closed { reason })));
    }

    /// The span of an utterance whose run is `run`.
    fn utterance(&self, run: Span) -> Span {
        let start = match (self.opening, self.restores) {
            (Opening::Grant { wake_end, .. }, None) => match self.first_run {
                Some(first) if first <= wake_end => first,
                _ => self.from,
            },
            _ => run.start(),
        };
        self.raised(start, run.end())
    }
}

/// The wait a window spent on an utterance it heard, kept for that
/// utterance's decline.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Spent {
    on: Heard,
    route: Route,
    opening: Opening,
    /// The utterance's span.
    utterance: Span,
    /// The end of the last probability the window read.
    read: u64,
    /// The deadline the wait comes back with.
    deadline: u64,
}

/// Utterance capture's state: no window, or one window with its
/// [`Endpointer`]; the wait the last window spent on an utterance it heard;
/// and the playback statement kept. A value its caller owns, plain data,
/// allocating nothing; a clone continues exactly as the original would. See
/// the crate's **Clocks**.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Capture {
    window: Option<Window>,
    spent: Option<Spent>,
    sounding: Sounding<RUNS>,
}

impl Capture {
    /// No window open, no wait spent and no playback stated.
    pub const fn new() -> Self {
        Self {
            window: None,
            spent: None,
            sounding: Sounding::new(),
        }
    }

    /// Takes one block of the source's playback statement, stamped with the
    /// reference stream and the block's span: frames of the clock of every
    /// stream a window is opened on, in its one epoch, each block starting
    /// where the last ended. Kept, whether or not a window is open, where the
    /// rule has an own-playback rule; otherwise it changes nothing. Refuses,
    /// changing nothing, a block that does not continue the last. Says
    /// nothing.
    pub fn playback(&mut self, rule: &Rule, block: Message<Playing>) -> Result<(), CaptureError> {
        if let Some(own) = rule.own_playback {
            self.sounding
                .block(&own, block)
                .map_err(CaptureError::Playback)?;
        }
        Ok(())
    }

    /// How far the playback statement reaches: the end of its last block, a
    /// frame of the reference stream's clock; `None` before any block since
    /// the state was made or told of a discontinuity, and always with no
    /// own-playback rule.
    pub fn playback_through(&self) -> Option<u64> {
        self.sounding.through()
    }

    /// A request an arbiter granted, as glue hands it: stamped with the kept
    /// claim's stream and span, and what to listen on. A command opens
    /// nothing and says nothing. An address opens a window from its claim's
    /// `wake_end` less `wake_back_frames` to `wake_end` plus
    /// `command_wait_frames`, both saturating, superseding a window open.
    /// Refuses, changing nothing, a route [`Route`] does not take.
    pub fn granted(
        &mut self,
        rule: &Rule,
        request: Message<WakeRequest<'_>>,
        on: Heard,
        said: &mut impl MessageSink<Said>,
    ) -> Result<(), CaptureError> {
        let Meaning::Address { route } = request.body.meaning else {
            return Ok(());
        };
        let route = Route::new(route).map_err(CaptureError::Route)?;
        let figures = rule.figures();
        let wake_end = request.body.claim.wake_end;
        let opening = Opening::Grant {
            stream: request.stream,
            span: request.span,
            wake_end,
        };
        self.open(
            Window::new(
                on,
                route,
                opening,
                // TODO(wake-after-loss-command-dropped): a grant is handed no earliest
                // readable frame, as a barge and a decline are, so this start can lie
                // before the frames its caller can read, and an utterance that starts
                // at it, or at a preroll that reaches before them, is then not lent.
                wake_end.saturating_sub(figures.wake_back_frames),
                wake_end.saturating_add(figures.command_wait_frames),
            ),
            said,
        );
        Ok(())
    }

    /// A request to listen, a turn's or an announcement's: a window on the
    /// envelope's stream
    /// from the end of its span for `listen_wait_frames`, saturating. Over a
    /// window a grant opened, first or given back, it opens only where its
    /// deadline is after that window's; otherwise the grant's window stands,
    /// nothing changes, and it says [`Said::Unopened`] with the standing
    /// deadline. A window it opens supersedes the one open. Refuses, changing
    /// nothing, a route [`Route`] does not take.
    pub fn listen(
        &mut self,
        rule: &Rule,
        request: Message<Listen<'_>>,
        said: &mut impl MessageSink<Said>,
    ) -> Result<(), CaptureError> {
        let route = Route::new(request.body.route).map_err(CaptureError::Route)?;
        let from = request.span.end();
        let deadline = from.saturating_add(rule.figures().listen_wait_frames);
        if let Some(standing) = &self.window
            && matches!(standing.opening, Opening::Grant { .. })
            && deadline <= standing.deadline
        {
            said.emit(Said::Unopened(Message {
                stream: request.stream,
                span: request.span,
                body: Unopened {
                    deadline: standing.deadline,
                },
            }));
            return Ok(());
        }
        let on = Heard {
            stream: request.stream,
            channel: request.body.channel,
            direction: request.body.direction,
        };
        self.open(
            Window::new(on, route, Opening::Listen, from, deadline),
            said,
        );
        Ok(())
    }

    /// Speech that cut the source's own reply, stamped with the stream to
    /// listen on and the run of speech that cut: a window on that stream from
    /// the run's start less `preroll_frames`, raised to `readable_from`, to
    /// the run's end plus `command_wait_frames` raised to that start, both
    /// saturating, superseding a window open. Its opening is
    /// [`Opening::Barge`]. Refuses, changing nothing, a route [`Route`] does
    /// not take.
    pub fn barged(
        &mut self,
        rule: &Rule,
        request: Message<Barged<'_>>,
        said: &mut impl MessageSink<Said>,
    ) -> Result<(), CaptureError> {
        let route = Route::new(request.body.route).map_err(CaptureError::Route)?;
        let figures = rule.figures();
        let from = request
            .span
            .start()
            .saturating_sub(figures.preroll_frames)
            .max(request.body.readable_from);
        let deadline = request
            .span
            .end()
            .saturating_add(figures.command_wait_frames);
        let on = Heard {
            stream: request.stream,
            channel: request.body.channel,
            direction: request.body.direction,
        };
        self.open(
            Window::new(on, route, Opening::Barge, from, deadline.max(from)),
            said,
        );
        Ok(())
    }

    /// The turn's decline of an utterance this state said, stamped with its
    /// stream and span. Where that is the utterance whose window last closed
    /// [`Closing::Heard`], and nothing has opened or broken since, the wait
    /// that window spent is given back: a window opens with its stream,
    /// channel, direction, route and opening, from the end of the last
    /// probability it read raised to `readable_from`, to the deadline kept,
    /// and says [`Said::Opened`] with `restores`. A grant's first window
    /// keeps the utterance's end plus `command_wait_frames`; any other keeps
    /// its own deadline. Where that `from` is at or past the deadline, it
    /// says the window opened and closed [`Closing::NothingHeard`] over the
    /// empty span at `from`, and none is open. Any other decline says
    /// nothing and changes nothing.
    pub fn declined(&mut self, decline: Message<Decline>, said: &mut impl MessageSink<Said>) {
        let Some(spent) = self
            .spent
            .filter(|s| s.on.stream == decline.stream && s.utterance == decline.span)
        else {
            return;
        };
        self.spent = None;
        let from = spent.read.max(decline.body.readable_from);
        let mut window = Window::new(
            spent.on,
            spent.route,
            spent.opening,
            from,
            spent.deadline.max(from),
        );
        window.restores = Some(spent.utterance);
        self.open(window, said);
        if from >= spent.deadline
            && let Some(window) = self.window.take()
        {
            window.close(Closing::NothingHeard, said);
        }
    }

    fn open(&mut self, window: Window, said: &mut impl MessageSink<Said>) {
        if let Some(old) = self.window.take() {
            old.close(Closing::Superseded, said);
        }
        self.spent = None;
        let span = window.span(window.from, window.deadline);
        said.emit(Said::Opened(window.message(
            span,
            Opened {
                channel: window.channel,
                direction: window.direction,
                route: window.route,
                opening: window.opening,
                restores: window.restores,
            },
        )));
        self.window = Some(window);
    }

    /// One speech probability of the stream and channel the open window
    /// names. In this order: a probability that is not finite or not in
    /// `[0, 1]` is refused ([`CaptureError::Probability`]), whether or not a
    /// window is open; else with no window open, or for a span that starts
    /// before the window's `from`, it says nothing and changes nothing; else
    /// a probability whose span does not start where the window's last one
    /// ended is refused ([`CaptureError::Gap`]); else, with an own-playback
    /// rule, the steps of the crate's **The source's own playback** apply: a
    /// span ending past the statement's end is refused
    /// ([`CaptureError::PlaybackBehind`]), a listen window is closed by a
    /// probability played over, and under `Mute` one over which the device
    /// sounds is read as zero; else the window reads it. The first
    /// probability a window reads anchors it. A refusal changes nothing.
    pub fn probability(
        &mut self,
        rule: &Rule,
        probability: Message<SpeechProbability>,
        said: &mut impl MessageSink<Said>,
    ) -> Result<(), CaptureError> {
        let p = probability.body.p;
        if !(0.0..=1.0).contains(&p) {
            return Err(CaptureError::Probability);
        }
        let Some(window) = self.window.as_mut() else {
            return Ok(());
        };
        let span = probability.span;
        if span.start() < window.from {
            return Ok(());
        }
        let mut endpointer = window.endpointer;
        let mut read_p = p;
        if let Some(own) = rule.own_playback {
            // The span is checked against the window's before the statement,
            // so that a gap is refused as a gap.
            endpointer.check(span).map_err(CaptureError::Gap)?;
            self.sounding
                .reaches(span.end())
                .map_err(CaptureError::PlaybackBehind)?;
            if window.opening == Opening::Listen && self.sounding.plays_in(span) {
                window.read = span.end();
                window.close(Closing::Playback, said);
                self.window = None;
                return Ok(());
            }
            if own.mode() == Mode::Mute && self.sounding.sounds_in(&own, span) {
                read_p = 0.0;
            }
        }
        let was_speaking = endpointer.speaking();
        let endpoint = endpointer
            .probability(rule, span, read_p)
            .map_err(CaptureError::Gap)?;
        window.endpointer = endpointer;
        window.read = span.end();
        let figures = rule.figures();
        let sounding = &self.sounding;
        let over_playback = |utterance: Span| {
            rule.own_playback.map(|_| {
                let said_over = Span::new(utterance.start(), span.end())
                    .expect("an utterance starts before the probability that says it ends");
                sounding.plays_in(said_over)
            })
        };

        if let (None, Some(start), None) = (was_speaking, window.endpointer.speaking(), endpoint) {
            let onset = window.raised(start, span.end());
            window.first_run.get_or_insert(onset.start());
            said.emit(Said::Onset(window.message(onset, Onset)));
        }

        // Whether the window's utterance is settled and the window closes.
        let heard = match endpoint {
            None => false,
            Some(Endpoint::Ended { run, end }) => {
                let alone = match window.opening {
                    Opening::Grant { wake_end, .. } => (run.end().saturating_sub(wake_end)
                        < figures.wake_tail_frames)
                        .then_some(wake_end),
                    Opening::Listen | Opening::Barge => None,
                };
                if let Some(wake_end) = alone {
                    window.deadline = run.end().saturating_add(figures.command_wait_frames);
                    let held = Held {
                        wake_end,
                        deadline: window.deadline,
                    };
                    let held_run = window.raised(run.start(), run.end());
                    said.emit(Said::Held(window.message(held_run, held)));
                    false
                } else {
                    let utterance = window.utterance(run);
                    let body = Utterance {
                        channel: window.channel,
                        direction: window.direction,
                        route: window.route,
                        opening: window.opening,
                        end,
                        over_playback: over_playback(utterance),
                    };
                    said.emit(Said::Utterance(window.message(utterance, body)));
                    window.unsettled = Some(utterance);
                    end == End::Capped
                }
            }
            Some(Endpoint::Resumed) => {
                if let Some(utterance) = window.unsettled.take() {
                    said.emit(Said::Withdrawn(window.message(utterance, Withdrawn)));
                }
                false
            }
            Some(Endpoint::Final) => window.unsettled.is_some(),
        };
        if heard {
            self.heard(rule, said);
            return Ok(());
        }

        // TODO(listen-window-misses-one-breath-request): windows of a request
        // that follows the wake word have closed here, the speech probability
        // never having held the onset; why is not established.
        if window.endpointer.idle() && span.end() >= window.deadline {
            window.close(Closing::NothingHeard, said);
            self.window = None;
        }
        Ok(())
    }

    /// The transcript of an utterance is in hand, stamped with the
    /// utterance's stream and span as this state said it. Where that is the
    /// open window's utterance said and not settled, the utterance is
    /// settled as it stands and the window closes as when its continuation
    /// runs out: [`Said::Settled`], then [`Said::Closed`] with
    /// [`Closing::Heard`], the wait it spent kept for a decline. Speech after
    /// it belongs to no window. Refuses anything else, with no window open,
    /// none unsettled, or another stream or span, with
    /// [`CaptureError::NotUnsettled`], changing nothing.
    pub fn transcribed(
        &mut self,
        rule: &Rule,
        transcribed: Message<Transcribed>,
        said: &mut impl MessageSink<Said>,
    ) -> Result<(), CaptureError> {
        match &self.window {
            Some(window)
                if window.stream == transcribed.stream
                    && window.unsettled == Some(transcribed.span) =>
            {
                self.heard(rule, said);
                Ok(())
            }
            _ => Err(CaptureError::NotUnsettled),
        }
    }

    /// Settles the open window's unsettled utterance, closes the window
    /// [`Closing::Heard`] and keeps the wait it spent.
    fn heard(&mut self, rule: &Rule, said: &mut impl MessageSink<Said>) {
        let window = self
            .window
            .take()
            .expect("a window is heard only while open");
        let utterance = window
            .unsettled
            .expect("a window is heard only with an utterance unsettled");
        let spent = window.spent(rule, utterance);
        window.close(Closing::Heard, said);
        self.spent = Some(spent);
    }

    /// The caller's statement that the window will not be given
    /// probabilities of some frames: a loss, a break, a new epoch. Closes the
    /// window: a run in progress is dropped unsaid, an utterance said and not
    /// settled is settled, and the window closes
    /// [`Closing::Discontinuity`]. With no window open it says nothing. What
    /// it says belongs to the side before. The playback statement and a wait
    /// spent are forgotten, and the next block anchors the statement.
    pub fn discontinuity(&mut self, said: &mut impl MessageSink<Said>) {
        if let Some(window) = self.window.take() {
            window.close(Closing::Discontinuity, said);
        }
        self.spent = None;
        self.sounding.lost();
    }
}

#[cfg(test)]
mod tests;
