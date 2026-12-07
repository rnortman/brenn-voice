//! Sound over the device's own playback: what a wake word or speech heard
//! while the device's own playback is audible does, and the statement of when
//! it was audible, kept for the parts that read it.
//!
//! - [`Mode`] is the one setting, and its documentation is the agreement of
//!   the parts that read it. [`Figures`] are the mode and the tail;
//!   [`Rule`] is them validated, the one value every part is handed.
//! - [`Playing`] is one block of the playback statement: the body of a
//!   `Message` stamped with the reference stream and the block's span, saying
//!   whether the reference held playing audio over it.
//! - [`Sounding`] is the statement kept: the blocks joined into runs, so that
//!   a reader can ask about frames the statement has passed.
//!
//! This library holds no decision about a claim or an utterance: the wake
//! policy drops a claim and utterance capture reads a probability, each by
//! its own rule, from the same [`Rule`] and the same statement.
//!
//! # Runs, playing and sounding
//!
//! A *run* is active blocks joined with one another across pauses of at most
//! the tail. The device *plays* in a frame inside a run, a joined pause
//! included. It *sounds* in a frame where it plays or that lies within the
//! tail after a run's end. A pause no longer than the tail sounds whether or
//! not it is joined, so joining changes no answer and keeps the history
//! short: two runs kept are more than a tail apart.
//!
//! # Clocks
//!
//! Every block handed to one [`Sounding`] is of one stream, in one epoch of
//! its clock, in order, none missing. The state holds no stream key and
//! compares none, and is handed no clock and no epoch. A frame or span asked
//! about is an index of that clock in that epoch: its caller holds that the
//! stream it decides about and the reference stream share a clock, with its
//! table of clocks. `tail_frames` is frames of that clock, a duration only at
//! its nominal rate, which this library does not read. Where blocks are
//! missing nothing is measured across them: the caller states
//! [`Sounding::lost`], and everything is forgotten. A frame the state no
//! longer holds, or never held, is answered as sounding and as played over.
//! A frame at or past [`Sounding::through`] has not been stated: the state
//! answers it from the runs it has, and every caller checks `through` first
//! and refuses. A mode is on no clock.
//!
//! # Saved state
//!
//! [`Sounding::save`] and [`Sounding::restore`] carry the statement kept
//! under `brenn_stage::saved`'s rules: the cursor, the first frame held and
//! the runs kept. The [`Rule`] is configuration and is handed in again.
//!
//! # Allocation
//!
//! None: every value here is plain `Copy` data of a fixed size, and a save
//! into a vector with room allocates nothing.

use std::fmt;
use std::str::FromStr;

use brenn_stage::{Cursor, Message, Span, SpanError, saved};

/// What the device does with sound heard over its own playback. There is no
/// default: whoever makes [`Figures`] names the mode.
///
/// The agreement of the parts that read it:
///
/// | | `Wake` | `Mute` |
/// |---|---|---|
/// | a wake claim whose word ended where the device sounds | acted on like any other | dropped, for its own playback |
/// | a speech probability over frames where the device sounds | read as it is | read as zero |
/// | a window a listen request opened, at a probability over which the device plays | closed for playback | the same |
/// | an utterance | says whether the device played over it | the same |
/// | a grant over a reply in progress | cuts it | the same; such a grant is of a word that ended while the device was silent |
/// | sustained speech over a reply in progress whose value in Barge, by its `<barge/>` mark or the configuration, is `cut` | cuts it, "over" being [`Sounding::plays_in`]'s, a pause of at most the tail included | no reply's value can be `cut` |
///
/// Under `Wake` the wake word heard over a play interrupts it; under `Mute`
/// nothing heard over the device's own sound does anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The wake word heard over the device's own playback is acted on, and a
    /// grant over a reply cuts it.
    Wake,
    /// The device is deaf to wake words and speech while its own playback
    /// sounds and for the tail after: nothing heard over its own sound
    /// interrupts it.
    ///
    /// Its cost: that holds in a window a wake word opened too. A command
    /// over which the device comes to sound is not read there or in the tail
    /// after. Where the device sounds for long, as a reply that starts after
    /// a wake word granted while the turn waited for it, the command is cut
    /// short where the reply began or is not heard, and has to be said again.
    /// Where it sounds briefly, as a segment that starts before a cut lands,
    /// and the person is still speaking after the tail, the command is heard
    /// whole.
    ///
    /// Its limit: the mute rules what is read, not which frames an utterance
    /// names, so an utterance that goes on past a stretch the device sounded
    /// in holds those frames, the device's sound in them, and says so.
    Mute,
}

impl Mode {
    /// The mode's name, as it is written and parsed: `wake` or `mute`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Wake => "wake",
            Self::Mute => "mute",
        }
    }
}

impl FromStr for Mode {
    type Err = NotAMode;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [Self::Wake, Self::Mute]
            .into_iter()
            .find(|mode| mode.name() == s)
            .ok_or(NotAMode)
    }
}

/// Why a [`Mode`] was not parsed: the text is neither `wake` nor `mute`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotAMode;

impl fmt::Display for NotAMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not wake or mute")
    }
}

impl std::error::Error for NotAMode {}

/// The tail after playback ported from the legacy host: 400 ms at a nominal
/// 16 kHz, in frames of the reference stream's clock.
pub const PORTED_TAIL_FRAMES: u64 = 6_400;

/// The mode and its one figure, as written where they are made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Figures {
    /// What sound over the device's own playback does.
    pub mode: Mode,
    /// How long the device sounds after a run of playing audio ends, and the
    /// longest pause that joins two runs: frames of the reference stream's
    /// clock, a duration only at its nominal rate.
    pub tail_frames: u64,
}

/// Why [`Rule::new`] refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidRule {
    /// A tail of no frames.
    ZeroTail,
}

impl fmt::Display for InvalidRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroTail => write!(f, "an own-playback tail of no frames"),
        }
    }
}

impl std::error::Error for InvalidRule {}

/// [`Figures`] validated: the one value every part that reads the mode is
/// handed, so that they agree. Holds nothing that changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    figures: Figures,
}

impl Rule {
    /// The rule of `figures`. Refuses a tail of zero.
    pub fn new(figures: Figures) -> Result<Rule, InvalidRule> {
        if figures.tail_frames == 0 {
            return Err(InvalidRule::ZeroTail);
        }
        Ok(Rule { figures })
    }

    /// The figures it was made from.
    pub fn figures(&self) -> Figures {
        self.figures
    }

    /// The mode.
    pub fn mode(&self) -> Mode {
        self.figures.mode
    }

    /// The tail, in frames of the reference stream's clock.
    pub fn tail_frames(&self) -> u64 {
        self.figures.tail_frames
    }
}

/// One block of the playback statement: whether the reference stream held
/// playing audio over the block. The body of a `Message` stamped with the
/// reference stream and the block's span, frames of its clock in one epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Playing {
    /// Whether the block held playing audio.
    pub active: bool,
}

/// Why [`Sounding::reaches`] refused: `end` is past the statement's end,
/// `through`, or `through` is `None` where no block has been stated. Both are
/// frames of the reference stream's clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Behind {
    pub through: Option<u64>,
    pub end: u64,
}

impl fmt::Display for Behind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.through {
            Some(through) => write!(
                f,
                "ends at {} where the playback statement reaches {through}",
                self.end
            ),
            None => write!(f, "ends at {} where no playback has been stated", self.end),
        }
    }
}

impl std::error::Error for Behind {}

/// One run: frames `start..end` played.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    start: u64,
    end: u64,
}

/// The playback statement kept: at most `N` runs, newest last, and how far it
/// has been stated.
///
/// A value its caller owns, made by [`Sounding::new`]; a copy continues
/// exactly as the original would. It is to be used with one [`Rule`]
/// throughout. Every block handed to it is of one stream in one epoch, in
/// order, none missing (see the crate's **Clocks**).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sounding<const N: usize> {
    cursor: Cursor,
    /// The first frame held, while the cursor is anchored: the anchoring
    /// block's start, or past the tail of a run forgotten.
    held_from: u64,
    runs: [Run; N],
    len: usize,
}

impl<const N: usize> Default for Sounding<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Sounding<N> {
    /// A state with nothing stated: every frame is answered as sounding.
    pub const fn new() -> Self {
        const { assert!(N > 0, "a statement keeps at least one run") };
        Self {
            cursor: Cursor::new(),
            held_from: 0,
            runs: [Run { start: 0, end: 0 }; N],
            len: 0,
        }
    }

    /// Takes one block, stamped with the reference stream and the block's
    /// span. The first block after [`Sounding::new`] or [`Sounding::lost`]
    /// anchors the statement; a later one whose span does not start where the
    /// last ended is refused with [`SpanError::NotContinuous`] and changes
    /// nothing. An active block extends the newest run when it starts at most
    /// the tail after that run's end, and otherwise begins a run; when a run
    /// begins and `N` are kept, the oldest is forgotten, and the frames before
    /// its end plus the tail are no longer held. A block of no frames plays in
    /// none.
    pub fn block(&mut self, rule: &Rule, block: Message<Playing>) -> Result<(), SpanError> {
        let span = block.span;
        self.cursor.check(span)?;
        if !self.cursor.anchored() {
            self.held_from = span.start();
            self.len = 0;
        }
        self.cursor.advance(span);
        if !block.body.active || span.is_empty() {
            return Ok(());
        }
        let tail = rule.tail_frames();
        if let Some(newest) = self.runs[..self.len].last_mut()
            && span.start().saturating_sub(newest.end) <= tail
        {
            newest.end = span.end();
            return Ok(());
        }
        if self.len == N {
            let oldest = self.runs[0];
            self.held_from = self.held_from.max(oldest.end.saturating_add(tail));
            self.runs.copy_within(1.., 0);
            self.len -= 1;
        }
        self.runs[self.len] = Run {
            start: span.start(),
            end: span.end(),
        };
        self.len += 1;
        Ok(())
    }

    /// A discontinuity in the reference stream: a loss, a break, a new epoch.
    /// Everything is forgotten, and the next block anchors.
    pub fn lost(&mut self) {
        self.cursor.lost();
        self.len = 0;
    }

    /// The end of the last block stated, a frame of the reference stream's
    /// clock; `None` before any block since [`Sounding::new`] or
    /// [`Sounding::lost`].
    pub fn through(&self) -> Option<u64> {
        self.cursor.anchored().then(|| self.cursor.end())
    }

    /// Whether the statement reaches `end`, a frame of the reference stream's
    /// clock: refuses with [`Behind`] where no block has been stated since
    /// [`Sounding::new`] or [`Sounding::lost`], or the last block stated ends
    /// before `end`.
    pub fn reaches(&self, end: u64) -> Result<(), Behind> {
        let through = self.through();
        if through.is_none_or(|through| end > through) {
            return Err(Behind { through, end });
        }
        Ok(())
    }

    /// Whether the device sounds in `frame`: plays there, or `frame` lies
    /// within the tail after a run's end. A frame not held is sounding.
    pub fn sounds_at(&self, rule: &Rule, frame: u64) -> bool {
        if self.not_held(frame) {
            return true;
        }
        let tail = rule.tail_frames();
        self.runs[..self.len]
            .iter()
            .any(|run| run.start <= frame && frame < run.end.saturating_add(tail))
    }

    /// Whether the device sounds in any frame of `span`. A span of no frames
    /// sounds in none; one that holds a frame not held sounds.
    pub fn sounds_in(&self, rule: &Rule, span: Span) -> bool {
        self.overlaps(span, rule.tail_frames())
    }

    /// Whether the device plays in any frame of `span`, the tail after a run
    /// not included. A span of no frames plays in none; one that holds a
    /// frame not held is played over. It reads no tail, so it takes no rule.
    pub fn plays_in(&self, span: Span) -> bool {
        self.overlaps(span, 0)
    }

    /// Appends the statement kept to `put`: its cursor, the first frame held,
    /// and the runs kept, oldest first, behind their count. It allocates
    /// nothing where `put`'s vector has room.
    ///
    /// Clocks: the frames saved are of the reference stream's clock in the
    /// epoch of the blocks stated; the bytes name neither.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(SOUNDING_MARK);
        self.cursor.save(put);
        put.u64(self.held_from);
        put.usize(self.len);
        for run in &self.runs[..self.len] {
            put.u64(run.start);
            put.u64(run.end);
        }
    }

    /// Restores a statement [`Sounding::save`] saved. Refuses, changing
    /// nothing, another mark, more runs than `N`, a run that ends before it
    /// starts, and bytes that end early.
    ///
    /// Clocks: its caller answers for handing it next the block of the same
    /// reference stream, in the same epoch, that starts where the saved
    /// statement was stated through, or for stating [`Sounding::lost`] first.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let mut ahead = take.clone();
        ahead.mark(SOUNDING_MARK)?;
        let mut back = Self::new();
        back.cursor.restore(&mut ahead)?;
        back.held_from = ahead.u64()?;
        back.len = ahead.usize("run count")?;
        if back.len > N {
            return Err(saved::Refused::Value { what: "run count" });
        }
        for run in &mut back.runs[..back.len] {
            let start = ahead.u64()?;
            let end = ahead.u64()?;
            if end < start {
                return Err(saved::Refused::Value { what: "run" });
            }
            *run = Run { start, end };
        }
        *take = ahead;
        *self = back;
        Ok(())
    }

    fn not_held(&self, frame: u64) -> bool {
        !self.cursor.anchored() || frame < self.held_from
    }

    /// Whether `span` holds a frame not held, or meets a run extended by
    /// `after` frames.
    fn overlaps(&self, span: Span, after: u64) -> bool {
        if span.is_empty() {
            return false;
        }
        if self.not_held(span.start()) {
            return true;
        }
        self.runs[..self.len]
            .iter()
            .any(|run| run.start < span.end() && span.start() < run.end.saturating_add(after))
    }
}

/// [`Sounding`]'s mark in saved bytes.
const SOUNDING_MARK: u32 = u32::from_le_bytes(*b"snd1");

#[cfg(test)]
mod tests;
