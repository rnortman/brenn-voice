//! The room's level before an utterance, or as last heard, read from level
//! readings of one unprocessed microphone, with the device's own playback and
//! the speech addressed to it set aside.
//!
//! [`Room`] keeps the last minute of [`Reading`]s, each a block's mean
//! square, and reduces them to one [`Level`] for each thing it is asked about
//! ([`Asked`]): for an utterance, the room's level before it, as the median of
//! the newest usable readings, and the speech's own level; for speech that
//! answers no utterance, the room's level as last heard. Only the device's
//! own playback and speech addressed to the device are set aside: other
//! people talking, a television, typing are the room a reply has to be heard
//! over.
//!
//! Its priors are taken from whoever states them: the playback statement,
//! `own_playback`'s [`Playing`] blocks, kept in a [`Sounding`] under the one
//! [`Rule`] every part reads; and the spans of speech addressed to the device
//! ([`Room::addressed`]). [`Level`] is the observation.
//!
//! # Readings and the statement
//!
//! A reading is the device's own playback when the device *sounds*, in
//! `own_playback`'s sense, in any frame of its span: plays there, or lies
//! within the tail after a run. That is settled once, when the statement has
//! been stated through the reading's end, and kept with the reading: no
//! later block can change it, since a block that would join a run to reach
//! the reading starts before the reading ends. A reading not yet settled is
//! not read and not counted.
//!
//! # Clocks
//!
//! Every reading, every block of the statement, every addressed span and
//! every index of an [`Asked`] are frames of one clock in one epoch: its
//! caller holds, with its table of clocks, that the microphone's stream, the
//! reference stream and the stream utterances are addressed on share it. The
//! state holds no stream key and compares none. Readings come in order, and
//! statement blocks come in order; the two are interleaved freely. The
//! figures are frames of that clock, a duration only at its nominal rate,
//! which [`Room::new`] is handed to state ages in milliseconds; it reads no
//! rate from the frames. A loss or a break is stated with
//! [`Room::discontinuity`], and indices go on: an age across a loss of known
//! length is still the time between, and across a break it is what the
//! indices say. A new epoch is stated with [`Room::forget`], and nothing is
//! measured across it. `now`, handed to [`Room::level`], is a reading of one
//! monotonic host clock from an origin the caller keeps, the same at every
//! call; it is compared only with the reading at which the carried level was
//! taken. [`Asked::Latest`] names no frame: it is read against the readings
//! of the epoch held, up to the last one handed in, and frames not yet handed
//! in as a reading count neither in the level nor in its age.
//!
//! # Saved state
//!
//! [`Room::save`] and [`Room::restore`] carry, under `brenn_stage::saved`'s
//! rules, the block length, where the last reading ended, the readings with
//! their settled answers, the addressed spans, the statement, and the carried
//! level with the host reading it was taken at. The figures, the rule and the
//! nominal rate are configuration and are handed in again; a restore into a
//! state of another block length is refused.
//!
//! # Allocation
//!
//! None after [`Room::new`]: the state is fixed arrays, a level is read with
//! scratch on the stack, and a save into a vector with room allocates
//! nothing.

use std::fmt;
use std::num::NonZeroU32;
use std::time::Duration;

use brenn_stage::{Message, Span, SpanError, saved};
use own_playback::{Playing, Rule, Sounding};

/// Readings held: 60 s of 100 ms readings.
const HELD: usize = 600;

/// The room's level is the median of the newest this-many usable readings:
/// 10 s of room.
const WINDOW: usize = 100;

/// Spans of speech addressed to the device kept for setting aside.
const ADDRESSED: usize = 8;

/// Runs of the playback statement kept.
const RUNS: usize = 16;

/// The floor of every reading, dBFS: digital silence reads this.
const FLOOR_DBFS: f32 = -100.0;

/// At or below this a reading is a dead channel rather than a quiet room,
/// dBFS: a live microphone's self-noise in the quietest room sits tens of dB
/// above it, and an unrouted slot is digital zero.
const DEAD_DBFS: f32 = -95.0;

/// The speech's level is this percentile of its readings, by nearest rank:
/// the loud-vowel level.
const SPEECH_PERCENTILE: usize = 80;

/// [`Room`]'s mark in saved bytes.
const MARK: u32 = u32::from_le_bytes(*b"rml1");

/// The figures, frames of the microphone stream's clock; a duration only at
/// its nominal rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Figures {
    /// The length of one reading: at least 1.
    pub block_frames: u64,
    /// Readings ending later than this before the speech are not room, so the
    /// speech's own onset, which an endpointer dates late, stays out.
    pub guard_frames: u64,
    /// How far back from a wake word's end its speech level is read: at
    /// least 1.
    pub wake_speech_frames: u64,
}

impl Figures {
    /// The figures of the legacy host, at a nominal 16 kHz: readings of
    /// 100 ms, a guard of 300 ms, a wake word's speech over its last second.
    pub const PORTED: Figures = Figures {
        block_frames: 1_600,
        guard_frames: 4_800,
        wake_speech_frames: 16_000,
    };
}

/// Why [`Room::new`] refused its figures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidFigures {
    /// A reading of no frames.
    Block,
    /// A wake word's speech read over no frames.
    WakeSpeech,
}

impl fmt::Display for InvalidFigures {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Block => write!(f, "a room reading of no frames"),
            Self::WakeSpeech => write!(f, "a wake word's speech read over no frames"),
        }
    }
}

impl std::error::Error for InvalidFigures {}

/// Why [`Room::reading`] or [`Room::playing`] refused. Its indices are frames
/// of the one clock the state is handed, in one epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomError {
    /// A reading's mean square is negative or not finite.
    MeanSquare,
    /// A reading's span starts before the last reading's end.
    OutOfOrder {
        /// The last reading's end.
        expected_from: u64,
        /// The refused reading's start.
        got: u64,
    },
    /// A block of the playback statement does not continue it.
    Playing(SpanError),
}

impl fmt::Display for RoomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MeanSquare => write!(f, "a level reading that is negative or not finite"),
            Self::OutOfOrder { expected_from, got } => write!(
                f,
                "a level reading from frame {got} where frame {expected_from} or later is next"
            ),
            Self::Playing(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for RoomError {}

/// One level reading: the body of a `Message` stamped with the microphone
/// stream and the block's span, frames of its clock in one epoch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    /// The mean square of the block's samples, at the samples' scale of
    /// `[-1, 1)`: finite and not negative.
    pub mean_square: f32,
}

/// What a level is asked for: one utterance, by how it was opened, or the
/// room as last heard. Plain indices, frames of the one clock the state is
/// handed, in one epoch, so a caller with any capture stage can state them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    /// An utterance a wake word opened. Its speech is read over the
    /// `wake_speech_frames` before the wake word's end, from frame 0 where it
    /// ends earlier than that; the room before the earliest of that window's
    /// start, `claim_start` and `utterance_start`.
    Wake {
        /// The frame after the wake word's last.
        wake_end: u64,
        /// The first frame of the span claimed for the wake word.
        claim_start: u64,
        /// The utterance's first frame.
        utterance_start: u64,
    },
    /// An utterance heard with no wake word. Its speech is read over its
    /// span, and the room before its start.
    Listen {
        /// The utterance's span.
        utterance: Span,
    },
    /// The room as last heard, for speech that answers no utterance. There is
    /// no speech to read and no onset to keep out: the room is read before
    /// the end of the last reading taken in the epoch, with no guard, and
    /// before frame 0 where none was taken. It names no frame; readings not
    /// yet handed to the state are not counted, in the level or its age.
    Latest,
}

/// The room's level before the frame [`Room::level`] read it before.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ambient {
    /// The median of the readings used, dBFS at the samples' scale, floored
    /// at −100.
    pub dbfs: f32,
    /// How many readings were used: at most 100.
    pub blocks: u16,
    /// Milliseconds, at the nominal rate, from the end of the newest reading
    /// used to the frame the room was read before; for a carried level, that
    /// grown by the host's clock since it was read.
    pub age_ms: u32,
    /// Whether no reading was usable and this is the last level read, carried.
    pub carried: bool,
}

/// The readings held that the room was read from, as [`Room::level`] says,
/// each counted once: those set aside under the first reason that applies,
/// and the rest. Readings not yet settled are not counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Survey {
    /// Every reading counted.
    pub held: u16,
    /// Set aside as the device's own playback.
    pub playing: u16,
    /// Set aside as speech addressed to the device.
    pub addressed: u16,
    /// Set aside as a dead channel.
    pub dead: u16,
}

/// The level [`Room::level`] says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level {
    /// The 80th percentile, by nearest rank, of the readings whose first
    /// frame lies in the speech's window, dBFS; `None` where there are none,
    /// or every one reads dead. [`Asked::Latest`]'s window is empty.
    pub speech_dbfs: Option<f32>,
    /// The room's level before the frame it was read before; `None` where no
    /// reading is usable and none was ever read.
    pub ambient: Option<Ambient>,
    /// What the readings the room was read from were.
    pub survey: Survey,
}

/// One reading held: its first frame, its level, and whether it is the
/// device's own playback, once settled.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Held {
    start: u64,
    dbfs: f32,
    playing: Option<bool>,
}

/// The last level read, and the host's reading when it was.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Carried {
    ambient: Ambient,
    at: Duration,
}

/// The room's level kept: the readings of the last minute, the speech
/// addressed to the device, the playback statement, and the last level read.
///
/// A value its caller owns, made by [`Room::new`]; a clone continues exactly
/// as the original would. Every index handed to it is of one clock in one
/// epoch (see the crate's **Clocks**).
#[derive(Clone, Debug, PartialEq)]
pub struct Room {
    figures: Figures,
    rule: Rule,
    nominal_hz: NonZeroU32,
    /// A ring of readings, oldest at `first`, `len` of them.
    held: [Held; HELD],
    first: usize,
    len: usize,
    /// The end of the last reading taken, held or not.
    last_end: Option<u64>,
    /// Addressed spans, oldest first.
    addressed: [Span; ADDRESSED],
    addressed_len: usize,
    sounding: Sounding<RUNS>,
    carried: Option<Carried>,
}

impl Room {
    /// A state with nothing held, reading as `figures` say, keeping the
    /// statement under `own`, and stating ages at `nominal_hz`, the nominal
    /// rate of the one clock it is handed. Refuses a reading of no frames and
    /// a wake word's speech read over none.
    pub fn new(
        figures: Figures,
        own: Rule,
        nominal_hz: NonZeroU32,
    ) -> Result<Room, InvalidFigures> {
        if figures.block_frames == 0 {
            return Err(InvalidFigures::Block);
        }
        if figures.wake_speech_frames == 0 {
            return Err(InvalidFigures::WakeSpeech);
        }
        Ok(Room {
            figures,
            rule: own,
            nominal_hz,
            held: [Held {
                start: 0,
                dbfs: FLOOR_DBFS,
                playing: None,
            }; HELD],
            first: 0,
            len: 0,
            last_end: None,
            addressed: [Span::from_len(0, 0).expect("an empty span"); ADDRESSED],
            addressed_len: 0,
            sounding: Sounding::new(),
            carried: None,
        })
    }

    /// Takes one reading, stamped with the microphone stream and the block's
    /// span. Its mean square becomes dBFS, `10·log10`, floored at −100. A
    /// reading whose span is not `block_frames` long is a block cut short by
    /// a discontinuity and is not held; past 600 held, the oldest goes.
    ///
    /// Refuses, changing nothing, a mean square that is negative or not
    /// finite, and a span that starts before the last reading's end. The
    /// stream key is not read; readings come in order, frames of the one
    /// clock in one epoch.
    pub fn reading(&mut self, reading: Message<Reading>) -> Result<(), RoomError> {
        let mean_square = reading.body.mean_square;
        if !mean_square.is_finite() || mean_square < 0.0 {
            return Err(RoomError::MeanSquare);
        }
        let span = reading.span;
        if let Some(last_end) = self.last_end
            && span.start() < last_end
        {
            return Err(RoomError::OutOfOrder {
                expected_from: last_end,
                got: span.start(),
            });
        }
        self.last_end = Some(span.end());
        if span.len() != self.figures.block_frames {
            return Ok(());
        }
        if self.len == HELD {
            self.first = (self.first + 1) % HELD;
            self.len -= 1;
        }
        let at = (self.first + self.len) % HELD;
        self.held[at] = Held {
            start: span.start(),
            dbfs: dbfs(mean_square),
            playing: None,
        };
        self.len += 1;
        self.settle();
        Ok(())
    }

    /// Takes one block of the playback statement, stamped with the reference
    /// stream and the block's span, into the state's [`Sounding`] under its
    /// rule, and settles the readings it now reaches the end of. A block that
    /// does not continue the statement is refused and changes nothing.
    pub fn playing(&mut self, block: Message<Playing>) -> Result<(), RoomError> {
        self.sounding
            .block(&self.rule, block)
            .map_err(RoomError::Playing)?;
        self.settle();
        Ok(())
    }

    /// A span of speech addressed to the device: frames of the one clock in
    /// one epoch. One that meets the newest span kept, overlapping or
    /// touching it, is joined to it; otherwise it is added, and past 8 the
    /// oldest goes. A span of no frames is not kept.
    pub fn addressed(&mut self, span: Span) {
        if span.is_empty() {
            return;
        }
        if let Some(newest) = self.addressed[..self.addressed_len].last_mut()
            && span.start() <= newest.end()
            && newest.start() <= span.end()
        {
            *newest = Span::new(
                newest.start().min(span.start()),
                newest.end().max(span.end()),
            )
            .expect("the join of two spans");
            return;
        }
        if self.addressed_len == ADDRESSED {
            self.addressed.copy_within(1.., 0);
            self.addressed_len -= 1;
        }
        self.addressed[self.addressed_len] = span;
        self.addressed_len += 1;
    }

    /// A loss or a break in the streams. Readings the statement had not yet
    /// reached the end of are settled as playing: nobody stated those frames.
    /// The statement is told it lost, and its next block anchors anew.
    /// Readings, addressed spans and the carried level stay: indices go on in
    /// the epoch.
    pub fn discontinuity(&mut self) {
        for i in 0..self.len {
            let held = self.at_mut(i);
            if held.playing.is_none() {
                held.playing = Some(true);
            }
        }
        self.sounding.lost();
    }

    /// A new epoch. Readings, addressed spans, where the last reading ended
    /// and the statement go; the carried level stays, since it holds no
    /// index.
    pub fn forget(&mut self) {
        self.first = 0;
        self.len = 0;
        self.last_end = None;
        self.addressed_len = 0;
        self.sounding.lost();
    }

    /// The level `asked` names, an utterance's or the room's as last heard,
    /// read at host time `now`.
    ///
    /// The frame the room is read before and the guard are `asked`'s: for an
    /// utterance, the guard is the figures'; [`Asked::Latest`] is read before
    /// the end of the last reading taken in the epoch, with no guard.
    ///
    /// The room: of the settled readings that end at or before the frame the
    /// room is read before less the guard, newest first, each is counted in
    /// the survey and set aside under the first reason that applies: the
    /// device's own playback, speech addressed to it (it overlaps a span
    /// kept), a dead channel. The newest 100 not set aside give the median
    /// (the mean of the two middle values of an even count), their count and
    /// their age; that level is kept as the carried one, with `now`. With
    /// none usable, the carried level is said with `carried: true`, its age
    /// grown by `now` less the host reading it was taken at (by nothing where
    /// `now` is earlier); with none carried either, `None`.
    ///
    /// The speech: the readings held whose first frame lies in the speech's
    /// window, settled or not; [`Asked::Latest`]'s window is empty.
    ///
    /// Clocks: the indices of `asked` are of the one clock in the epoch of
    /// the readings held, and [`Asked::Latest`] hands none; `now` is on the
    /// host clock of every other call.
    pub fn level(&mut self, asked: Asked, now: Duration) -> Level {
        let (speech, room_before, guard) = self.windows(asked);
        let limit = room_before.saturating_sub(guard);
        let block = self.figures.block_frames;
        let mut used = [0.0f32; WINDOW];
        let mut used_len = 0;
        let mut newest_end = None;
        let mut survey = Survey::default();
        let mut words = [0.0f32; HELD];
        let mut words_len = 0;
        for i in (0..self.len).rev() {
            let held = self.at(i);
            if speech.start() <= held.start && held.start < speech.end() {
                words[words_len] = held.dbfs;
                words_len += 1;
            }
            let end = held.start.saturating_add(block);
            if end > limit {
                continue;
            }
            let Some(playing) = held.playing else {
                continue;
            };
            survey.held = survey.held.saturating_add(1);
            let span = Span::new(held.start, end).expect("a reading's span");
            let count = if playing {
                &mut survey.playing
            } else if self.addressed[..self.addressed_len]
                .iter()
                .any(|a| a.start() < span.end() && span.start() < a.end())
            {
                &mut survey.addressed
            } else if held.dbfs <= DEAD_DBFS {
                &mut survey.dead
            } else {
                if used_len < WINDOW {
                    newest_end.get_or_insert(end);
                    used[used_len] = held.dbfs;
                    used_len += 1;
                }
                continue;
            };
            *count = count.saturating_add(1);
        }
        let speech_dbfs = speech_level(&mut words[..words_len]);
        let ambient = match newest_end {
            Some(newest_end) => {
                let ambient = Ambient {
                    dbfs: median(&mut used[..used_len]),
                    blocks: u16::try_from(used_len).unwrap_or(u16::MAX),
                    age_ms: self.ms(room_before.saturating_sub(newest_end)),
                    carried: false,
                };
                self.carried = Some(Carried { ambient, at: now });
                Some(ambient)
            }
            None => self.carried.map(|c| {
                let grown = now.checked_sub(c.at).unwrap_or(Duration::ZERO).as_millis();
                Ambient {
                    age_ms: saturate(u128::from(c.ambient.age_ms).saturating_add(grown)),
                    carried: true,
                    ..c.ambient
                }
            }),
        };
        Level {
            speech_dbfs,
            ambient,
            survey,
        }
    }

    /// Appends the state to `put`: its mark, the block length, where the
    /// last reading ended, the readings oldest first with their settled
    /// answers, the addressed spans oldest first, the statement, and the
    /// carried level with its host reading. It allocates nothing where
    /// `put`'s vector has room.
    ///
    /// Clocks: the frames saved are of the one clock in the epoch of the
    /// readings held; the bytes name neither. The host reading is of the
    /// host clock of [`Room::level`].
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(MARK);
        put.u64(self.figures.block_frames);
        put.option(self.last_end, |put, end| put.u64(end));
        put.usize(self.len);
        for i in 0..self.len {
            let held = self.at(i);
            put.u64(held.start);
            put.f32(held.dbfs);
            put.option(held.playing, |put, playing| put.bool(playing));
        }
        put.usize(self.addressed_len);
        for span in &self.addressed[..self.addressed_len] {
            put.span(*span);
        }
        self.sounding.save(put);
        put.option(self.carried, |put, carried| {
            put.f32(carried.ambient.dbfs);
            put.u32(u32::from(carried.ambient.blocks));
            put.u32(carried.ambient.age_ms);
            put.duration(carried.at);
        });
    }

    /// Restores a state [`Room::save`] saved into one made from the same
    /// figures, rule and rate. Refuses, changing nothing: another mark;
    /// another block length; more readings or spans than are kept; readings
    /// out of order, past where the last ended, with a level that is not
    /// finite or is below the floor, or settled after one that is not; a
    /// carried level that could not have been read; bytes that end early.
    ///
    /// Clocks: its caller answers for handing it next readings and statement
    /// blocks of the same streams, in the same epoch, from where the saved
    /// state stood, or for stating [`Room::discontinuity`] or
    /// [`Room::forget`] first; and for `now` being on the same host clock
    /// from the same origin.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let mut ahead = take.clone();
        ahead.mark(MARK)?;
        if ahead.u64()? != self.figures.block_frames {
            return Err(saved::Refused::Value {
                what: "block frames",
            });
        }
        let mut back = self.clone();
        back.last_end = ahead.option("last reading end", |t| t.u64())?;
        back.first = 0;
        back.len = ahead.usize("reading count")?;
        if back.len > HELD {
            return Err(saved::Refused::Value {
                what: "reading count",
            });
        }
        let mut from = 0;
        let mut unsettled = false;
        for i in 0..back.len {
            let start = ahead.u64()?;
            let dbfs = ahead.f32()?;
            let playing = ahead.option("reading settled", |t| t.bool("reading playing"))?;
            let end = start.checked_add(self.figures.block_frames);
            let in_order = start >= from && end.is_some_and(|end| Some(end) <= back.last_end);
            if !in_order {
                return Err(saved::Refused::Value { what: "reading" });
            }
            if !dbfs.is_finite() || dbfs < FLOOR_DBFS {
                return Err(saved::Refused::Value {
                    what: "reading level",
                });
            }
            if unsettled && playing.is_some() {
                return Err(saved::Refused::Value {
                    what: "reading settled",
                });
            }
            unsettled |= playing.is_none();
            from = end.expect("checked above");
            back.held[i] = Held {
                start,
                dbfs,
                playing,
            };
        }
        back.addressed_len = ahead.usize("addressed count")?;
        if back.addressed_len > ADDRESSED {
            return Err(saved::Refused::Value {
                what: "addressed count",
            });
        }
        for span in &mut back.addressed[..back.addressed_len] {
            *span = ahead.span()?;
        }
        back.sounding.restore(&mut ahead)?;
        back.carried = ahead.option("carried level", |t| {
            let dbfs = t.f32()?;
            let blocks = t.u32()?;
            let age_ms = t.u32()?;
            let at = t.duration("carried host reading")?;
            let blocks = u16::try_from(blocks)
                .ok()
                .filter(|&b| b > 0 && usize::from(b) <= WINDOW);
            match blocks {
                Some(blocks) if dbfs.is_finite() && dbfs >= FLOOR_DBFS => Ok(Carried {
                    ambient: Ambient {
                        dbfs,
                        blocks,
                        age_ms,
                        carried: false,
                    },
                    at,
                }),
                _ => Err(saved::Refused::Value {
                    what: "carried level",
                }),
            }
        })?;
        *take = ahead;
        *self = back;
        Ok(())
    }

    /// The speech's window, the frame the room is read before, and the guard.
    fn windows(&self, asked: Asked) -> (Span, u64, u64) {
        let guard = self.figures.guard_frames;
        match asked {
            Asked::Wake {
                wake_end,
                claim_start,
                utterance_start,
            } => {
                let from = wake_end.saturating_sub(self.figures.wake_speech_frames);
                let speech = Span::new(from, wake_end).expect("a window that ends at its end");
                (speech, from.min(claim_start).min(utterance_start), guard)
            }
            Asked::Listen { utterance } => (utterance, utterance.start(), guard),
            Asked::Latest => {
                let end = self.last_end.unwrap_or(0);
                (Span::from_len(end, 0).expect("an empty span"), end, 0)
            }
        }
    }

    /// Settles every reading the statement has been stated through the end
    /// of. The readings not settled are the newest ones.
    fn settle(&mut self) {
        let Some(through) = self.sounding.through() else {
            return;
        };
        let mut from = self.len;
        while from > 0 && self.at(from - 1).playing.is_none() {
            from -= 1;
        }
        let block = self.figures.block_frames;
        for i in from..self.len {
            let start = self.at(i).start;
            let end = start.saturating_add(block);
            if end > through {
                break;
            }
            let span = Span::new(start, end).expect("a reading's span");
            let sounds = self.sounding.sounds_in(&self.rule, span);
            self.at_mut(i).playing = Some(sounds);
        }
    }

    /// Frames at the nominal rate as milliseconds, saturating.
    fn ms(&self, frames: u64) -> u32 {
        saturate(u128::from(frames) * 1_000 / u128::from(self.nominal_hz.get()))
    }

    fn at(&self, i: usize) -> Held {
        self.held[(self.first + i) % HELD]
    }

    fn at_mut(&mut self, i: usize) -> &mut Held {
        &mut self.held[(self.first + i) % HELD]
    }
}

/// A mean square at the samples' scale as dBFS, floored.
fn dbfs(mean_square: f32) -> f32 {
    ((10.0 * f64::from(mean_square).log10()) as f32).max(FLOOR_DBFS)
}

/// The speech's level of `values`: `None` when empty or every one is dead,
/// else their 80th percentile by nearest rank. Reorders `values`.
fn speech_level(values: &mut [f32]) -> Option<f32> {
    if values.iter().all(|&v| v <= DEAD_DBFS) {
        return None;
    }
    values.sort_unstable_by(f32::total_cmp);
    let rank = (SPEECH_PERCENTILE * values.len()).div_ceil(100).max(1);
    Some(values[rank - 1])
}

/// The median of `values` (non-empty): the middle value, or the mean of the
/// two middle values of an even count. Reorders `values`.
fn median(values: &mut [f32]) -> f32 {
    values.sort_unstable_by(f32::total_cmp);
    let n = values.len();
    if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) / 2.0
    }
}

fn saturate(v: u128) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests;
