//! The wake policy: what one source's wake claims mean, and which of them is
//! acted on.
//!
//! A stage under `brenn_stage`'s conventions. It takes [`WakeClaim`]s, each a
//! `Message` stamped with the stream and span the scorer fired on, and says at
//! most one [`WakeRequest`] per *saying*: the claims of one word whose spans
//! end close together, as one phrase heard on several channels is. Every claim
//! it does not act on it reports as [`Dropped`], with the [`Reason`].
//!
//! - [`Policy`] is the per-word policy as data: what each word means (a
//!   [`Meaning::Command`] complete in itself, or a [`Meaning::Address`] with a
//!   route), an optional level floor, the window of a saying, and the source's
//!   own-playback rule, or none for a source that states no playback. It is a
//!   validated, borrowed view and holds nothing that changes.
//! - [`Pending`] is the state: the claims handed in and not yet decided, in
//!   storage of a fixed capacity. [`Pending::claim`] takes one claim;
//!   [`Pending::heard_through`] is the caller's statement of how far every
//!   claim has been handed in, and decides every saying it completes;
//!   [`Pending::discontinuity`] decides every pending saying as it stands.
//!   [`Pending::playback`] takes one block of the source's playback
//!   statement, kept where the rule's mode is `Mute`.
//!
//! # A saying, and how one is decided
//!
//! Per word, over the pending claims: the saying's *anchor* is the earliest
//! span end among the word's pending claims, and its claims are those whose
//! span ends at or before `anchor + saying_frames`. It is complete when the
//! stated bound is at or past `anchor + saying_frames`. Then:
//!
//! 0. under an own-playback rule whose mode is `Mute`, each claim whose word
//!    ended where the device sounds is dropped with [`Reason::OwnPlayback`]:
//!    the frame judged is the last of the word, the one before the claim's
//!    `wake_end`;
//! 1. of the rest, each claim whose level is below the word's floor is
//!    dropped with [`Reason::Level`];
//! 2. of the rest, one is kept: the highest score; among equal scores the
//!    higher level; then the lower channel; then the one handed in first;
//! 3. each of the rest not kept is dropped with [`Reason::SameSaying`];
//! 4. the kept claim, if any, is said as one [`WakeRequest`].
//!
//! A saying whose every claim is dropped makes no request. Under `Mute`, a
//! claim is never judged on frames the statement has not reached: a bound or
//! a discontinuity that would decide a claim whose `wake_end` is past the
//! statement's end, or with no block handed, is refused with
//! [`PolicyError::PlaybackBehind`]. Under `Wake`, and with no own-playback
//! rule, no claim is dropped for playback and no block is kept.
//!
//! Sayings are decided in order of anchor, words in the policy's order among
//! equal anchors. A saying's messages are in order of span end, then channel,
//! then the order handed in, with the request last. A claim whose span ends at
//! or before the stated bound is dropped at once with [`Reason::Late`]: it is
//! an observation, never an error, so a claim scored later over past audio is
//! an input the stage accepts.
//!
//! Given the caller's statements are true, the messages do not depend on how
//! many calls stated the bounds, nor on the order claims were handed in within
//! one bound, with one exception: among claims of one word with one span end
//! and one channel, which are claims on different streams, the order handed in
//! orders their messages and, where score and level are equal too, picks the
//! kept one. The stage compares no two stream keys.
//!
//! # Clocks
//!
//! Every claim handed to one state is on a stream of one clock, in one epoch:
//! the state compares span ends across streams. That is glue's to hold, with
//! `StreamClocks::shared`; the stage does not check it and is handed no clock
//! and no epoch. `saying_frames`, the bound of [`Pending::heard_through`] and
//! [`Policy::timing`] are frames of that clock; a duration only at its nominal
//! rate, which the stage does not read. Claims of streams on another clock go
//! to another state; one saying heard on two clocks is then two requests, and
//! telling them one is the arbiter's. A new epoch, a break or a loss is a
//! discontinuity: a saying is not continued across one, and the pending claims
//! are decided as they stand. A message is stamped with the stream and span
//! of the claim it is about, so a request's envelope is the kept claim's. A
//! score, a level and a floor are on no clock.
//!
//! The playback statement handed to one state is of a stream on the clock
//! every claim is on, in its epoch: glue's to hold with
//! `StreamClocks::shared`. Its blocks are in order, none missing, and a
//! discontinuity forgets them, a running tail with them. The rule's
//! `tail_frames` is frames of that clock.
//!
//! # Known limits
//!
//! - The pick is by the score a claim carries, which for a scorer that claims
//!   at its first crossing of a threshold is that crossing's score and not its
//!   best. The kept channel is then weak evidence of where the talker is; a
//!   direction for what follows is a direction estimate's over the request's
//!   span, not this pick.
//! - A claim that ends more than `saying_frames` after its saying's first is a
//!   second saying and a second request.
//! - A level floor is in the claim's stream's scale; one floor per word holds
//!   while one stream claims.
//! - A claim's level is the mean square over its whole span, which holds the
//!   silence around a short phrase, so it falls with the playing volume and
//!   with the phrase's share of the span. A floor is a figure of one
//!   installation, set from its own recorded claims; `level_floor: None` is a
//!   complete policy.
//! - The statement keeps sixteen runs. A claim whose word ended before the
//!   oldest run kept is dropped as sounding, under `Mute`.
//! - Words are decided apart: one sound that fires two words' scorers makes
//!   two requests, one of each word, and no rule picks between them.
//!
//! # Saved state
//!
//! [`Pending::save`] and [`Pending::restore`] carry the state under
//! `brenn_stage::saved`'s rules: the claims pending, the bound, the word
//! count and the playback statement. The policy is configuration and is
//! handed in again. [`save_direction`] and [`restore_direction`] write and
//! read a claim's direction for this state and for the states built on it.
//!
//! # Allocation
//!
//! None: the state is fixed arrays, every message body is plain `Copy` data,
//! and a word in a message is the policy's own string; a save into a vector
//! with room allocates nothing. [`Pending::claim`]
//! says at most one message; [`Pending::heard_through`] and
//! [`Pending::discontinuity`] say at most `C`.

use std::fmt;

use brenn_stage::{Message, MessageSink, Span, SpanError, StreamKey, Timing, saved};
use own_playback::{Mode, Playing, Sounding};
use wake_claim::{Direction, WakeClaim};

/// Runs of the playback statement a state keeps.
const RUNS: usize = 16;

/// What a word means when it is acted on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Meaning<'p> {
    /// The word is a command complete in itself: nothing is expected to follow.
    Command,
    /// The word addresses a persona; `route` names where what follows goes.
    /// An opaque name: the policy reads nothing of it.
    Address {
        /// Where what follows the word goes.
        route: &'p str,
    },
}

/// One word's policy.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WordPolicy<'p> {
    /// The word: the name its scorer claims it by.
    pub word: &'p str,
    /// What the word means.
    pub meaning: Meaning<'p>,
    /// The lowest level, a mean square at the claim's stream's scale, at which
    /// a claim of the word is acted on; `None` for no floor. On no clock.
    pub level_floor: Option<f32>,
}

/// The policy of every word a source is scored for, the window of a saying,
/// and the source's own-playback rule. A validated, borrowed view, made by
/// [`Policy::new`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Policy<'p> {
    words: &'p [WordPolicy<'p>],
    saying_frames: u64,
    own_playback: Option<own_playback::Rule>,
}

/// Why [`Policy::new`] refused. `index` is the offending entry's in `words`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidPolicy {
    /// No word.
    NoWords,
    /// A saying of no frames.
    NoSayingFrames,
    /// A word that is the empty string.
    EmptyWord { index: usize },
    /// A word named by an earlier entry too.
    DuplicateWord { index: usize },
    /// An address whose route is the empty string.
    EmptyRoute { index: usize },
    /// A level floor that is not finite or is negative.
    LevelFloor { index: usize },
}

impl fmt::Display for InvalidPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoWords => write!(f, "a policy of no words"),
            Self::NoSayingFrames => write!(f, "a saying of no frames"),
            Self::EmptyWord { index } => write!(f, "word {index} is empty"),
            Self::DuplicateWord { index } => {
                write!(f, "word {index} is named by an earlier entry")
            }
            Self::EmptyRoute { index } => write!(f, "word {index} has an empty route"),
            Self::LevelFloor { index } => write!(
                f,
                "word {index} has a level floor that is not finite or is negative"
            ),
        }
    }
}

impl std::error::Error for InvalidPolicy {}

impl<'p> Policy<'p> {
    /// The policy of `words`, with a saying's claims ending within
    /// `saying_frames` of its first: frames of the claims' streams' clock.
    /// `own_playback` is the source's own-playback rule, whose tail is frames
    /// of that clock too; `None` for a source that states no playback.
    /// Refuses no word, a word named twice, an empty word or route, a floor
    /// that is not finite or is negative, and a window of zero.
    pub fn new(
        words: &'p [WordPolicy<'p>],
        saying_frames: u64,
        own_playback: Option<own_playback::Rule>,
    ) -> Result<Self, InvalidPolicy> {
        if words.is_empty() {
            return Err(InvalidPolicy::NoWords);
        }
        if saying_frames == 0 {
            return Err(InvalidPolicy::NoSayingFrames);
        }
        for (index, entry) in words.iter().enumerate() {
            if entry.word.is_empty() {
                return Err(InvalidPolicy::EmptyWord { index });
            }
            if words[..index].iter().any(|other| other.word == entry.word) {
                return Err(InvalidPolicy::DuplicateWord { index });
            }
            if let Meaning::Address { route } = entry.meaning
                && route.is_empty()
            {
                return Err(InvalidPolicy::EmptyRoute { index });
            }
            if let Some(floor) = entry.level_floor
                && !(floor.is_finite() && floor >= 0.0)
            {
                return Err(InvalidPolicy::LevelFloor { index });
            }
        }
        Ok(Self {
            words,
            saying_frames,
            own_playback,
        })
    }

    /// The source's own-playback rule; `None` for a source that states no
    /// playback.
    pub fn own_playback(&self) -> Option<own_playback::Rule> {
        self.own_playback
    }

    /// The own-playback rule where its mode is `Mute`.
    fn mute(&self) -> Option<own_playback::Rule> {
        self.own_playback.filter(|rule| rule.mode() == Mode::Mute)
    }

    /// Every word's policy, in the order given.
    pub fn words(&self) -> &'p [WordPolicy<'p>] {
        self.words
    }

    /// The window of a saying, in frames of the claims' streams' clock.
    pub fn saying_frames(&self) -> u64 {
        self.saying_frames
    }

    /// The stage's timing, in frames of the claims' streams' clock: once told
    /// a bound `end`, and handed a playback statement that has reached every
    /// claim it decides, it has said everything about sayings whose first
    /// claim's span ends at or before `end - saying_frames`. It needs no
    /// look-back.
    pub fn timing(&self) -> Timing {
        Timing {
            lag: self.saying_frames,
            context: 0,
        }
    }

    fn index_of(&self, word: &str) -> Option<usize> {
        self.words.iter().position(|entry| entry.word == word)
    }
}

/// A request to act on a wake: the claim kept of one saying, and what its
/// word means. Said stamped with the kept claim's stream and span.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WakeRequest<'p> {
    /// The claim kept, whole; its word is the policy's string.
    pub claim: WakeClaim<'p>,
    /// What the word means.
    pub meaning: Meaning<'p>,
    /// Claims of this saying not dropped for playback that passed the level
    /// floor, the kept one included: an observation for whoever weighs the
    /// request.
    pub claims: u32,
}

/// A claim not acted on, and why. Said stamped with the claim's stream and
/// span.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dropped<'p> {
    /// The claim, whole; its word is the policy's string.
    pub claim: WakeClaim<'p>,
    /// Why it was not acted on.
    pub reason: Reason,
}

/// Why a claim was not acted on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reason {
    /// Under `Mute`, its word ended where the device's own playback sounds:
    /// in a run of playing audio or in the tail after one.
    OwnPlayback,
    /// Its level was below its word's floor, given here.
    Level { floor: f32 },
    /// Another claim of its saying was kept.
    SameSaying,
    /// Its span ended at or before the bound already stated, so its saying
    /// had been decided or was never pending.
    Late,
}

/// What the stage says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Said<'p> {
    /// A saying's request.
    Request(Message<WakeRequest<'p>>),
    /// A claim not acted on.
    Dropped(Message<Dropped<'p>>),
}

/// Why an operation on [`Pending`] refused. A refusal changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyError {
    /// The claim's word has no entry in the policy.
    UnknownWord,
    /// The claim's score is not finite, or its level is not finite or is
    /// negative.
    InvalidClaim,
    /// The state holds as many claims as it can.
    Full { capacity: usize },
    /// A bound below the last one stated.
    BoundFellBack { last: u64, end: u64 },
    /// A policy of another word count than the one the state was used with.
    WordCount { used: usize, given: usize },
    /// A block of the playback statement that does not continue the last.
    Playback(SpanError),
    /// Under `Mute`, a claim to be decided whose `wake_end` is past the
    /// statement's end, `None` where no block has been handed.
    PlaybackBehind { through: Option<u64>, wake_end: u64 },
}

impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownWord => write!(f, "a claim of a word the policy has no entry for"),
            Self::InvalidClaim => write!(
                f,
                "a claim whose score is not finite or whose level is not finite or is negative"
            ),
            Self::Full { capacity } => {
                write!(f, "the wake policy holds {capacity} pending claims already")
            }
            Self::BoundFellBack { last, end } => {
                write!(f, "a bound of {end} is below the last stated, {last}")
            }
            Self::WordCount { used, given } => {
                write!(f, "a policy of {given} words for a state used with {used}")
            }
            Self::Playback(e) => write!(f, "a playback block refused: {e}"),
            Self::PlaybackBehind {
                through: Some(through),
                wake_end,
            } => write!(
                f,
                "a claim whose word ends at {wake_end} where the playback statement reaches {through}"
            ),
            Self::PlaybackBehind {
                through: None,
                wake_end,
            } => write!(
                f,
                "a claim whose word ends at {wake_end} where no playback has been stated"
            ),
        }
    }
}

impl std::error::Error for PolicyError {}

/// A pending claim, its word by its index in the policy.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Held {
    word: usize,
    stream: StreamKey,
    span: Span,
    channel: usize,
    score: f32,
    level: f32,
    direction: Direction,
    wake_end: u64,
}

impl Held {
    fn of(word: usize, claim: &Message<WakeClaim<'_>>) -> Self {
        Self {
            word,
            stream: claim.stream,
            span: claim.span,
            channel: claim.body.channel,
            score: claim.body.score,
            level: claim.body.level,
            direction: claim.body.direction,
            wake_end: claim.body.wake_end,
        }
    }

    fn claim<'p>(&self, policy: Policy<'p>) -> WakeClaim<'p> {
        WakeClaim {
            word: policy.words[self.word].word,
            channel: self.channel,
            score: self.score,
            level: self.level,
            direction: self.direction,
            wake_end: self.wake_end,
        }
    }

    fn dropped<'p>(&self, policy: Policy<'p>, reason: Reason) -> Said<'p> {
        Said::Dropped(Message {
            stream: self.stream,
            span: self.span,
            body: Dropped {
                claim: self.claim(policy),
                reason,
            },
        })
    }

    /// Whether `self` is to be kept over `other`, which was handed in
    /// earlier: a higher score, then a higher level, then a lower channel.
    fn beats(&self, other: &Held) -> bool {
        self.score
            .total_cmp(&other.score)
            .then(self.level.total_cmp(&other.level))
            .then(other.channel.cmp(&self.channel))
            .is_gt()
    }
}

/// The wake policy's state: the claims handed in and not yet decided, at most
/// `C`, in the order they were handed in, the bound last stated, and the
/// playback statement kept.
///
/// A value its caller owns, created fresh by [`Pending::new`]; a clone
/// continues exactly as the original would. It allocates nothing. It is to be
/// used with one policy throughout; a policy of another word count is
/// refused, and another policy of the same count is not detected.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending<const C: usize> {
    held: [Option<Held>; C],
    len: usize,
    bound: Option<u64>,
    words: Option<usize>,
    sounding: Sounding<RUNS>,
}

impl<const C: usize> Default for Pending<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const C: usize> Pending<C> {
    /// A state with nothing pending, no bound stated and no playback.
    pub fn new() -> Self {
        Self {
            held: [None; C],
            len: 0,
            bound: None,
            words: None,
            sounding: Sounding::new(),
        }
    }

    /// Takes one block of the source's playback statement, stamped with the
    /// reference stream and the block's span: frames of the clock every claim
    /// of this state is on, in its one epoch, each block starting where the
    /// last ended. Kept only where the policy's own-playback rule is `Mute`;
    /// otherwise it changes nothing. Refuses, changing nothing, a block that
    /// does not continue the last. Says nothing.
    pub fn playback(
        &mut self,
        policy: Policy<'_>,
        block: Message<Playing>,
    ) -> Result<(), PolicyError> {
        if let Some(rule) = policy.mute() {
            self.sounding
                .block(&rule, block)
                .map_err(PolicyError::Playback)?;
        }
        Ok(())
    }

    /// Takes one claim, stamped with the stream and span its scorer fired on:
    /// frames of the clock every claim of this state is on, in its one epoch.
    ///
    /// A claim whose span ends at or before the bound last stated is said at
    /// once as [`Reason::Late`] and not kept. Refuses, changing nothing, a
    /// word the policy has no entry for, a score that is not finite, a level
    /// that is not finite or is negative, a full state, and a policy of
    /// another word count than the state was used with.
    pub fn claim<'p>(
        &mut self,
        policy: Policy<'p>,
        claim: Message<WakeClaim<'_>>,
        said: &mut impl MessageSink<Said<'p>>,
    ) -> Result<(), PolicyError> {
        self.check_words(policy)?;
        let word = policy
            .index_of(claim.body.word)
            .ok_or(PolicyError::UnknownWord)?;
        let WakeClaim { score, level, .. } = claim.body;
        if !(score.is_finite() && level.is_finite() && level >= 0.0) {
            return Err(PolicyError::InvalidClaim);
        }
        let held = Held::of(word, &claim);
        if self.bound.is_some_and(|bound| claim.span.end() <= bound) {
            self.words = Some(policy.words.len());
            said.emit(held.dropped(policy, Reason::Late));
            return Ok(());
        }
        if self.len == C {
            return Err(PolicyError::Full { capacity: C });
        }
        self.held[self.len] = Some(held);
        self.len += 1;
        self.words = Some(policy.words.len());
        Ok(())
    }

    /// The caller's statement that every claim whose span ends at or before
    /// `end`, on every stream this state is handed claims of, has been handed
    /// in: a frame of those streams' clock, in their epoch. Decides every
    /// saying it completes. Refuses, changing nothing, an `end` below the one
    /// last stated since the state was made or told of a discontinuity, a
    /// policy of another word count, and under `Mute` a claim it would decide
    /// that the playback statement has not reached.
    pub fn heard_through<'p>(
        &mut self,
        policy: Policy<'p>,
        end: u64,
        said: &mut impl MessageSink<Said<'p>>,
    ) -> Result<(), PolicyError> {
        self.check_words(policy)?;
        if let Some(last) = self.bound
            && end < last
        {
            return Err(PolicyError::BoundFellBack { last, end });
        }
        self.check_statement(policy, Some(end))?;
        self.words = Some(policy.words.len());
        self.bound = Some(end);
        self.decide(policy, Some(end), said);
        Ok(())
    }

    /// The caller's statement that the claims' streams will not be scored
    /// over some frames: a loss, a break, a new epoch. Decides every pending
    /// saying with the claims it has, as if complete, then forgets the bound
    /// and the playback statement; what it says belongs to the side before.
    /// Refuses, changing nothing, a policy of another word count, and under
    /// `Mute` a claim it would decide that the playback statement has not
    /// reached.
    pub fn discontinuity<'p>(
        &mut self,
        policy: Policy<'p>,
        said: &mut impl MessageSink<Said<'p>>,
    ) -> Result<(), PolicyError> {
        self.check_words(policy)?;
        self.check_statement(policy, None)?;
        self.words = Some(policy.words.len());
        self.decide(policy, None, said);
        self.bound = None;
        self.sounding.lost();
        Ok(())
    }

    /// Under `Mute`, refuses where deciding at `bound` would judge a claim
    /// whose word ends past the playback statement's end. Where no pending
    /// claim's word ends past it, none decided can; otherwise it decides a
    /// copy and reads what the copy says.
    fn check_statement(&self, policy: Policy<'_>, bound: Option<u64>) -> Result<(), PolicyError> {
        if policy.mute().is_none() {
            return Ok(());
        }
        let through = self.sounding.through();
        if self
            .pending()
            .all(|(_, held)| through.is_some_and(|through| held.wake_end <= through))
        {
            return Ok(());
        }
        let mut behind = None;
        let mut probe = self.clone();
        probe.decide(policy, bound, &mut |said: Said<'_>| {
            let wake_end = match said {
                Said::Request(m) => m.body.claim.wake_end,
                Said::Dropped(m) => m.body.claim.wake_end,
            };
            if behind.is_none() && through.is_none_or(|through| wake_end > through) {
                behind = Some(wake_end);
            }
        });
        match behind {
            Some(wake_end) => Err(PolicyError::PlaybackBehind { through, wake_end }),
            None => Ok(()),
        }
    }

    /// Appends the state to `put`: the claims pending in the order handed in,
    /// each with its word's index in the policy, the bound last stated, the
    /// word count it was used with, and the playback statement kept. It
    /// allocates nothing where `put`'s vector has room.
    ///
    /// Clocks: the spans, `wake_end`s and bound saved are frames of the clock
    /// every claim of this state is on, in its one epoch; each claim's stream
    /// key is saved as handed in. The playback statement's frames are of the
    /// same clock and epoch.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(PENDING_MARK);
        put.usize(self.len);
        for (_, held) in self.pending() {
            put.usize(held.word);
            put.stream(held.stream);
            put.span(held.span);
            put.usize(held.channel);
            put.f32(held.score);
            put.f32(held.level);
            save_direction(put, held.direction);
            put.u64(held.wake_end);
        }
        put.option(self.bound, saved::Put::u64);
        put.option(self.words, saved::Put::usize);
        self.sounding.save(put);
    }

    /// Restores a state [`Pending::save`] saved. Refuses, changing nothing,
    /// another mark, more claims than `C`, a claim whose word index is not
    /// below the saved word count, whose score is not finite or whose level
    /// is not finite or is negative, a direction [`restore_direction`]
    /// refuses, and bytes that end early. The policy is configuration and is
    /// not read: a policy of another word count is refused at the next call,
    /// as on a state used with one. A claim's word is restored as its position
    /// in the policy's words and no word is saved, so its caller answers for
    /// the state having been saved under a policy of the same words in the
    /// same order.
    ///
    /// Clocks: its caller answers for handing it next claims, bounds and
    /// playback of the same streams in the same epoch, the bound no lower
    /// than the saved one, or for stating a discontinuity first.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let mut ahead = take.clone();
        ahead.mark(PENDING_MARK)?;
        let len = ahead.usize("claim count")?;
        if len > C {
            return Err(saved::Refused::Value {
                what: "claim count",
            });
        }
        let mut held = [None; C];
        for slot in &mut held[..len] {
            let word = ahead.usize("claim's word")?;
            let stream = ahead.stream()?;
            let span = ahead.span()?;
            let channel = ahead.usize("claim's channel")?;
            let score = ahead.f32()?;
            let level = ahead.f32()?;
            let direction = restore_direction(&mut ahead)?;
            let wake_end = ahead.u64()?;
            if !(score.is_finite() && level.is_finite() && level >= 0.0) {
                return Err(saved::Refused::Value { what: "claim" });
            }
            *slot = Some(Held {
                word,
                stream,
                span,
                channel,
                score,
                level,
                direction,
                wake_end,
            });
        }
        let bound = ahead.option("bound", saved::Take::u64)?;
        let words = ahead.option("word count", |take| take.usize("word count"))?;
        let used = words.unwrap_or(0);
        if held[..len].iter().flatten().any(|held| held.word >= used) {
            return Err(saved::Refused::Value {
                what: "claim's word",
            });
        }
        let mut sounding = Sounding::new();
        sounding.restore(&mut ahead)?;
        *take = ahead;
        *self = Self {
            held,
            len,
            bound,
            words,
            sounding,
        };
        Ok(())
    }

    fn check_words(&self, policy: Policy<'_>) -> Result<(), PolicyError> {
        let given = policy.words.len();
        match self.words {
            Some(used) if used != given => Err(PolicyError::WordCount { used, given }),
            _ => Ok(()),
        }
    }

    fn pending(&self) -> impl Iterator<Item = (usize, &Held)> {
        self.held[..self.len].iter().flatten().enumerate()
    }

    /// Decides, in order of anchor, every saying complete at `bound`, or
    /// every pending saying where `bound` is `None`.
    fn decide<'p>(
        &mut self,
        policy: Policy<'p>,
        bound: Option<u64>,
        said: &mut impl MessageSink<Said<'p>>,
    ) {
        // The least (span end, word) among pending claims is the earliest
        // anchor, and the lowest word among equal anchors.
        while let Some((anchor, word)) = self
            .pending()
            .map(|(_, held)| (held.span.end(), held.word))
            .min()
        {
            let limit = anchor.saturating_add(policy.saying_frames);
            if bound.is_some_and(|bound| bound < limit) {
                break;
            }
            self.decide_saying(policy, word, limit, said);
        }
    }

    /// Decides the saying of `word` whose claims end at or before `limit`,
    /// and forgets its claims.
    fn decide_saying<'p>(
        &mut self,
        policy: Policy<'p>,
        word: usize,
        limit: u64,
        said: &mut impl MessageSink<Said<'p>>,
    ) {
        let member = |held: &Held| held.word == word && held.span.end() <= limit;
        let floor = policy.words[word].level_floor;
        let passes = |held: &Held| floor.is_none_or(|floor| held.level >= floor);
        let sounding = &self.sounding;
        let mute = policy.mute();
        let muted = |held: &Held| {
            mute.is_some_and(|rule| sounding.sounds_at(&rule, held.wake_end.saturating_sub(1)))
        };

        let mut kept: Option<(usize, &Held)> = None;
        let mut claims = 0u32;
        for (index, held) in self.pending() {
            if !member(held) || muted(held) || !passes(held) {
                continue;
            }
            claims += 1;
            if kept.is_none_or(|(_, best)| held.beats(best)) {
                kept = Some((index, held));
            }
        }
        let kept = kept.map(|(index, held)| (index, *held));

        // The dropped claims in order of (span end, channel, order handed in).
        let mut last: Option<(u64, usize, usize)> = None;
        loop {
            let next = self
                .pending()
                .filter(|&(index, held)| member(held) && kept.is_none_or(|(kept, _)| kept != index))
                .map(|(index, held)| ((held.span.end(), held.channel, index), held))
                .filter(|(key, _)| last.is_none_or(|last| *key > last))
                .min_by_key(|(key, _)| *key);
            let Some((key, held)) = next else { break };
            let reason = match floor {
                _ if muted(held) => Reason::OwnPlayback,
                Some(floor) if !passes(held) => Reason::Level { floor },
                _ => Reason::SameSaying,
            };
            said.emit(held.dropped(policy, reason));
            last = Some(key);
        }

        if let Some((_, held)) = kept {
            said.emit(Said::Request(Message {
                stream: held.stream,
                span: held.span,
                body: WakeRequest {
                    claim: held.claim(policy),
                    meaning: policy.words[word].meaning,
                    claims,
                },
            }));
        }

        let mut write = 0;
        for read in 0..self.len {
            let held = self.held[read];
            if held.is_some_and(|held| !member(&held)) {
                self.held[write] = held;
                write += 1;
            }
        }
        self.held[write..self.len].fill(None);
        self.len = write;
    }
}

/// [`Pending`]'s mark in saved bytes.
const PENDING_MARK: u32 = u32::from_le_bytes(*b"wpp1");

/// Appends a claim's [`Direction`] to `put`: a tag byte, then its figures.
/// `wake_claim` has no dependency, so the libraries that save a direction
/// write it with this. A direction is on no clock.
pub fn save_direction(put: &mut saved::Put<'_>, direction: Direction) {
    match direction {
        Direction::FixedBeam { angle } => {
            put.u8(0);
            put.f32(angle);
        }
    }
}

/// Reads a [`Direction`] [`save_direction`] wrote. Refuses, consuming
/// nothing, a tag no direction has, an angle that is not finite, and bytes
/// that end early.
pub fn restore_direction(take: &mut saved::Take<'_>) -> Result<Direction, saved::Refused> {
    let mut ahead = take.clone();
    let direction = match ahead.u8()? {
        0 => {
            let angle = ahead.f32()?;
            if !angle.is_finite() {
                return Err(saved::Refused::Value { what: "direction" });
            }
            Direction::FixedBeam { angle }
        }
        _ => return Err(saved::Refused::Value { what: "direction" }),
    };
    *take = ahead;
    Ok(direction)
}

#[cfg(test)]
mod tests;
