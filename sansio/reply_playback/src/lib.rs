//! What is waiting to play through one playback stream, in what sequence, and
//! each play's start, end and cut.
//!
//! - A [`Clip`] is frames ready for one stream: of the stream's channel count,
//!   at its rate, with a [`Gain`] applied once when it is made. Making one
//!   allocates; queueing one does not.
//! - A [`ReplyPlayback`] holds the plays waiting and the one running. It takes
//!   a clip at any moment, plays the clips first in, first out, one after
//!   another through the output seam ([`FramesOut`]), and says what happened
//!   as [`Event`]s handed to its caller's function. Each play belongs to an
//!   owner, of a type the caller chooses, and the queue compares two owners
//!   for equality and reads nothing else of one.
//! - A cut names an owner, and is carried out only when that owner's play is
//!   the one the device is playing and it may be interrupted: then that play
//!   is cut and every waiting play of the same owner is evicted, and other
//!   owners' plays stay, in order. Every other cut is refused with no effect.
//!   A stop ends everything held.
//!
//! The queue is a caller's value, turned once per turn of the caller's, that
//! waits for nothing, as [`Play`] is. Its audio comes in as whole clips handed
//! to it by value and leaves through the output seam; what it does on a turn
//! depends on what the device took. Its events are plain values naming a play
//! and its owner, with no stream key and no span. Its turns, queueing, cuts
//! and stops allocate nothing.
//!
//! # Clocks
//!
//! A clip's frames are consecutive frames at the stream's nominal rate, on no
//! clock until the device takes them; then they are frames of the playback
//! device's clock, which nothing numbers. [`Clip::for_stream`] compares two
//! nominal rates and converts nothing. Each play begins on an idle stream,
//! so each is a new epoch of the playback clock, and each underrun inside one
//! starts one more; none has an identity, as `audio_output` states. Between
//! two plays the stream is idle for a stretch the queue does not measure.
//! Frame counts, frames taken and a play's number are counts and not indices.
//! The queue reads no clock and no rate: when an event happened is its
//! caller's to record, by a position on whatever clock the caller counts and
//! the host's readings beside it, and what of a play was audible, and when,
//! is stated by whoever reads a reference stream, on that stream's clock. An
//! owner is on no clock.

mod gain;

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

use audio_output::{FramesOut, Play, PlayTurn, channels_fit, expand_mono_to_stereo};

pub use gain::Gain;

/// Plays that may wait beyond the one running, by default.
pub const PORTED_WAITING: usize = 2;

/// A stream's shape: its nominal rate and its channel count.
///
/// The rate is nominal: it names the rate frames are made for and is compared,
/// never read as a clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub rate_hz: u32,
    pub channels: u16,
}

/// Why frames could not be made into a clip for a stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipError {
    /// The frames were made for another nominal rate than the stream's.
    Rate { clip_hz: u32, stream_hz: u32 },
    /// A channel count that is neither the stream's nor one for a two-channel
    /// stream.
    Channels { clip: u16, stream: u16 },
    /// No frames.
    NoFrames,
    /// The samples are not a whole number of frames.
    PartialFrame { samples: usize, channels: u16 },
}

impl fmt::Display for ClipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rate { clip_hz, stream_hz } => write!(
                f,
                "the frames are at {clip_hz} Hz; the stream is at {stream_hz} Hz"
            ),
            Self::Channels { clip, stream } => write!(
                f,
                "the frames have {clip} channel(s); the stream has {stream}"
            ),
            Self::NoFrames => write!(f, "a clip of no frames"),
            Self::PartialFrame { samples, channels } => write!(
                f,
                "{samples} samples are not a whole number of {channels}-channel frames"
            ),
        }
    }
}

impl std::error::Error for ClipError {}

/// Frames ready for one stream: interleaved, of the stream's channel count,
/// at its nominal rate, gain applied. Cloning one shares its frames.
///
/// The frames are consecutive frames on no clock until a device takes them.
#[derive(Debug, Clone)]
pub struct Clip {
    samples: Arc<[i16]>,
    shape: Shape,
    gain: Gain,
    clipped: u32,
}

impl Clip {
    /// Frames for `stream` out of `samples`, interleaved frames of shape `of`,
    /// with `gain` applied.
    ///
    /// Refuses a rate other than the stream's (compared, never converted), a
    /// channel count that is neither the stream's nor one for a two-channel
    /// stream, no frames, and a length that is not whole frames. One channel
    /// for a two-channel stream is put on both channels of each frame. At
    /// [`Gain::UNITY`] and the stream's own channel count the clip holds
    /// `samples` itself; otherwise it allocates its frames once, here.
    pub fn for_stream(
        samples: Arc<[i16]>,
        of: Shape,
        stream: Shape,
        gain: Gain,
    ) -> Result<Clip, ClipError> {
        if of.rate_hz != stream.rate_hz {
            return Err(ClipError::Rate {
                clip_hz: of.rate_hz,
                stream_hz: stream.rate_hz,
            });
        }
        if !channels_fit(of.channels, stream.channels) {
            return Err(ClipError::Channels {
                clip: of.channels,
                stream: stream.channels,
            });
        }
        if !samples.len().is_multiple_of(usize::from(of.channels)) {
            return Err(ClipError::PartialFrame {
                samples: samples.len(),
                channels: of.channels,
            });
        }
        if samples.is_empty() {
            return Err(ClipError::NoFrames);
        }
        let spread = of.channels != stream.channels;
        if gain.is_unity() && !spread {
            return Ok(Clip {
                samples,
                shape: stream,
                gain,
                clipped: 0,
            });
        }
        let copies = if spread { 2 } else { 1 };
        let mut out: Arc<[i16]> = std::iter::repeat_n(0, samples.len() * copies).collect();
        let frames = Arc::get_mut(&mut out).expect("a clip's new frames are its own");
        if spread {
            expand_mono_to_stereo(&samples, frames);
        } else {
            frames.copy_from_slice(&samples);
        }
        let mut clipped = 0u32;
        if !gain.is_unity() {
            let factor = gain.factor_q15();
            // Each group of `copies` holds one sample of `samples`, counted once.
            for copied in frames.chunks_exact_mut(copies) {
                let (scaled, saturated) = gain::scale(copied[0], factor);
                if saturated {
                    clipped = clipped.saturating_add(1);
                }
                copied.fill(scaled);
            }
        }
        Ok(Clip {
            samples: out,
            shape: stream,
            gain,
            clipped,
        })
    }

    /// Frames in the clip: a count, not an index.
    pub fn frames(&self) -> u64 {
        (self.samples.len() / usize::from(self.shape.channels)) as u64
    }

    /// The gain applied when the clip was made.
    pub fn gain(&self) -> Gain {
        self.gain
    }

    /// Samples of the frames given that the gain saturated, each counted once
    /// whether it lands on one channel or two.
    pub fn clipped_samples(&self) -> u32 {
        self.clipped
    }
}

/// Why a play was not accepted. The clip is dropped and what was held is
/// left as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// The most plays allowed already wait beyond the one running.
    QueueFull,
    /// The stream has died.
    Dead,
    /// The clip was made for another stream's shape.
    Shape,
}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::QueueFull => "the queue is full",
            Self::Dead => "the stream has died",
            Self::Shape => "the clip was made for another stream's shape",
        })
    }
}

impl std::error::Error for Rejected {}

/// Why a cut was refused. Nothing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutRefused {
    /// Nothing is running, or the device has taken no frame of the running
    /// play. Plays of the owner named may still be held, as between two of
    /// its plays.
    NotPlaying,
    /// The running play belongs to another owner.
    WrongOwner,
    /// The running play may not be interrupted.
    NotInterruptible,
    /// The stream has died.
    Dead,
}

impl fmt::Display for CutRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotPlaying => "nothing is playing",
            Self::WrongOwner => "the play running belongs to another owner",
            Self::NotInterruptible => "the play running may not be interrupted",
            Self::Dead => "the stream has died",
        })
    }
}

impl std::error::Error for CutRefused {}

/// How a started play ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// The device played every frame and the stream is idle.
    Played,
    /// A cut for its owner.
    Cut,
    /// A stop of everything held.
    Stopped,
}

/// Why a play that never started was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eviction {
    /// A cut for its owner.
    Cut,
    /// A stop of everything held.
    Stopped,
    /// The stream died.
    Died,
}

/// The play running when the stream died: its number, its owner and the
/// frames the device had taken of it, a count over every epoch it ran in.
#[derive(Debug, PartialEq, Eq)]
pub struct During<'a, O> {
    pub play: u64,
    pub owner: &'a O,
    pub frames_taken: u64,
}

// Implemented by hand because derive would require `O: Copy`; only a borrow
// of the owner is held.
impl<O> Clone for During<'_, O> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<O> Copy for During<'_, O> {}

/// What the queue did, handed to its caller's function as it happens.
///
/// `play` is the play's number: plays are counted from 1 in the order they
/// were accepted. Every accepted play gets exactly one of [`Ended`],
/// [`Evicted`], or a [`Died`] that names it, and `Ended` always follows that
/// play's [`Started`]. Frame counts are counts, not indices: nothing numbers
/// the playback clock. When each happened is the caller's to record.
///
/// [`Started`]: Event::Started
/// [`Ended`]: Event::Ended
/// [`Evicted`]: Event::Evicted
/// [`Died`]: Event::Died
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event<'a, O> {
    /// The device has taken the play's first frames; `frames` is its length.
    /// Its first write began a new epoch of the playback clock.
    Started {
        play: u64,
        owner: &'a O,
        frames: u64,
    },
    /// The device underran and was recovered; the frames it refused are
    /// offered again, and the write that takes them begins a new epoch.
    /// `underruns` counts those of this play so far.
    Underrun {
        play: u64,
        owner: &'a O,
        frames_taken: u64,
        underruns: u64,
    },
    /// A started play is over.
    Ended {
        play: u64,
        owner: &'a O,
        how: Ending,
        frames_taken: u64,
        underruns: u64,
    },
    /// A play the device took no frame of was dropped; `frames` is its length.
    Evicted {
        play: u64,
        owner: &'a O,
        why: Eviction,
        frames: u64,
    },
    /// The stream cannot continue, for the device's `reason`. Belongs to no
    /// play; `during` names the one running, if there was one, and that play
    /// gets no other ending.
    Died {
        reason: &'a str,
        during: Option<During<'a, O>>,
    },
}

/// The play running, as [`ReplyPlayback::playing`] reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Playing<'a, O> {
    pub play: u64,
    pub owner: &'a O,
    pub interruptible: bool,
    /// Its length.
    pub frames: u64,
    /// The frames the device has taken of it: a count over every epoch of the
    /// playback clock it has run in, not an index.
    pub frames_taken: u64,
}

struct Waiting<O> {
    play: u64,
    owner: O,
    clip: Clip,
    interruptible: bool,
}

struct Running<O> {
    play: u64,
    owner: O,
    interruptible: bool,
    frames: Play<Arc<[i16]>>,
}

impl<O> Running<O> {
    fn taken(&self) -> u64 {
        self.frames.frames_taken() as u64
    }

    fn during(&self) -> During<'_, O> {
        During {
            play: self.play,
            owner: &self.owner,
            frames_taken: self.taken(),
        }
    }

    /// Its ending, `how`, with what the device took of it.
    fn ended(&self, how: Ending) -> Event<'_, O> {
        Event::Ended {
            play: self.play,
            owner: &self.owner,
            how,
            frames_taken: self.taken(),
            underruns: self.frames.underruns(),
        }
    }

    /// Its eviction, `why`, the device having taken none of it.
    fn evicted(&self, why: Eviction) -> Event<'_, O> {
        Event::Evicted {
            play: self.play,
            owner: &self.owner,
            why,
            frames: self.frames.frames() as u64,
        }
    }
}

impl<O> Waiting<O> {
    /// Its eviction, `why`.
    fn evicted(&self, why: Eviction) -> Event<'_, O> {
        Event::Evicted {
            play: self.play,
            owner: &self.owner,
            why,
            frames: self.clip.frames(),
        }
    }
}

/// The plays of one playback stream: those waiting, in the order accepted,
/// and the one running. See the crate documentation.
///
/// Its frames go to the device through the [`FramesOut`] each call is handed,
/// which must be the same stream on every call. Plays are separated by a
/// drain: each ends when the device has played every frame and the stream is
/// idle, and the next begins at the following turn, on a new epoch of the
/// playback clock.
pub struct ReplyPlayback<O> {
    stream: Shape,
    most_waiting: usize,
    waiting: VecDeque<Waiting<O>>,
    running: Option<Running<O>>,
    accepted: u64,
    dead: bool,
}

impl<O: PartialEq> ReplyPlayback<O> {
    /// A queue for a stream of shape `stream` that holds at most `most_waiting`
    /// plays beyond the one running. Refuses a bound of zero, a rate of zero
    /// and no channels. Allocates the storage of the waiting plays here.
    pub fn new(stream: Shape, most_waiting: usize) -> Option<Self> {
        if most_waiting == 0 || stream.rate_hz == 0 || stream.channels == 0 {
            return None;
        }
        Some(Self {
            stream,
            most_waiting,
            waiting: VecDeque::with_capacity(most_waiting),
            running: None,
            accepted: 0,
            dead: false,
        })
    }

    /// Accept `clip` as a play of `owner`, after every play held, and return
    /// its number. Takes a clip whether or not a play is running, and writes
    /// nothing to the device. Refused with `Dead` after the stream has died,
    /// `Shape` for a clip made for another stream's shape, and `QueueFull`
    /// when the most plays allowed already wait beyond the one running.
    pub fn enqueue(&mut self, owner: O, clip: Clip, interruptible: bool) -> Result<u64, Rejected> {
        if self.dead {
            return Err(Rejected::Dead);
        }
        if clip.shape != self.stream {
            return Err(Rejected::Shape);
        }
        if self.waiting.len() >= self.most_waiting {
            return Err(Rejected::QueueFull);
        }
        self.accepted += 1;
        self.waiting.push_back(Waiting {
            play: self.accepted,
            owner,
            clip,
            interruptible,
        });
        Ok(self.accepted)
    }

    /// At most one call to the seam. With no play running the first waiting
    /// one, if any, becomes the running play; then one turn of it: a write of
    /// what the device has not taken, or one drain once it has taken all.
    /// A turn that ends a play makes the first waiting one, if any, the
    /// running play, which the device takes no frame of before the next turn.
    /// With nothing running and nothing waiting, and after the stream has
    /// died, it calls nothing and says nothing.
    pub fn turn(&mut self, out: &mut impl FramesOut, said: &mut impl FnMut(Event<'_, O>)) {
        if self.dead {
            return;
        }
        self.run_next();
        let Some(running) = self.running.as_mut() else {
            return;
        };
        let before = running.taken();
        match running.frames.turn(out) {
            Ok(PlayTurn::Took { .. }) => {
                if before == 0 && running.taken() > 0 {
                    said(Event::Started {
                        play: running.play,
                        owner: &running.owner,
                        frames: running.frames.frames() as u64,
                    });
                }
            }
            Ok(PlayTurn::Underrun) => said(Event::Underrun {
                play: running.play,
                owner: &running.owner,
                frames_taken: running.taken(),
                underruns: running.frames.underruns(),
            }),
            Ok(PlayTurn::Draining) => {}
            Ok(PlayTurn::Ended) => {
                said(running.ended(Ending::Played));
                self.running = None;
                self.run_next();
            }
            Err(reason) => self.die(&reason, said),
        }
    }

    /// Cut `owner`'s play. Carried out only when a play is running, the device
    /// has taken frames of it, it belongs to `owner` and it is interruptible:
    /// the seam is stopped, the running play is `Ended` with `Cut`, and every
    /// waiting play of `owner` is `Evicted` with `Cut`; plays of other owners
    /// stay, in their order, and the first of them is the running play, which
    /// begins at the next turn. A play whose frames have all been taken is
    /// running until its drain finds the stream idle, so a cut then cuts the
    /// drain short. Whether a waiting play is interruptible is not read.
    ///
    /// Otherwise refused, with nothing changed: `Dead`, `NotPlaying`,
    /// `WrongOwner`, `NotInterruptible`, tested in that order. Between two
    /// plays, from the turn that ends one until the device takes a frame of
    /// the next, a cut is `NotPlaying` even when the next play is `owner`'s:
    /// that play and every other waiting play of `owner` stay, and play. A
    /// stop the device fails is the stream dying: `Died` naming the running
    /// play, the waiting plays `Evicted` with `Died`, and `Ok`, the cut having
    /// ended it.
    pub fn cut(
        &mut self,
        owner: &O,
        out: &mut impl FramesOut,
        said: &mut impl FnMut(Event<'_, O>),
    ) -> Result<(), CutRefused> {
        if self.dead {
            return Err(CutRefused::Dead);
        }
        // TODO(reply-cut-refused-between-plays-of-one-owner): a running play the
        // device has taken nothing of is refused even when it follows another
        // play of `owner`, so that owner's remaining plays play whole.
        let running = match &self.running {
            Some(running) if running.taken() > 0 => running,
            _ => return Err(CutRefused::NotPlaying),
        };
        if running.owner != *owner {
            return Err(CutRefused::WrongOwner);
        }
        if !running.interruptible {
            return Err(CutRefused::NotInterruptible);
        }
        let mut running = self.running.take().expect("a play is running");
        if let Err(reason) = running.frames.stop(out) {
            self.running = Some(running);
            self.die(&reason, said);
            return Ok(());
        }
        said(running.ended(Ending::Cut));
        self.waiting.retain(|waiting| {
            if waiting.owner != *owner {
                return true;
            }
            said(waiting.evicted(Eviction::Cut));
            false
        });
        self.run_next();
        Ok(())
    }

    /// End everything held: the running play is `Ended` with `Stopped` when
    /// the device had taken frames of it and `Evicted` with `Stopped` when it
    /// had not, the seam is stopped when a play was running, and every waiting
    /// play is `Evicted` with `Stopped`. The queue takes plays again
    /// afterwards. A stop the device fails is the stream dying. After the
    /// stream has died nothing is held and it does nothing.
    pub fn stop(&mut self, out: &mut impl FramesOut, said: &mut impl FnMut(Event<'_, O>)) {
        if self.dead {
            return;
        }
        if let Some(mut running) = self.running.take() {
            if let Err(reason) = running.frames.stop(out) {
                self.running = Some(running);
                self.die(&reason, said);
                return;
            }
            if running.taken() > 0 {
                said(running.ended(Ending::Stopped));
            } else {
                said(running.evicted(Eviction::Stopped));
            }
        }
        self.evict_all(Eviction::Stopped, said);
    }

    /// The running play, if there is one: what a caller reads to name the
    /// owner a cut is for.
    pub fn playing(&self) -> Option<Playing<'_, O>> {
        self.running.as_ref().map(|running| Playing {
            play: running.play,
            owner: &running.owner,
            interruptible: running.interruptible,
            frames: running.frames.frames() as u64,
            frames_taken: running.taken(),
        })
    }

    /// With no play running, the first waiting one, if any, becomes the
    /// running play. Calls nothing on the seam.
    fn run_next(&mut self) {
        if self.running.is_some() {
            return;
        }
        let Some(next) = self.waiting.pop_front() else {
            return;
        };
        self.running = Some(Running {
            play: next.play,
            owner: next.owner,
            interruptible: next.interruptible,
            frames: Play::new(next.clip.samples, usize::from(self.stream.channels))
                .expect("a clip is whole frames of its stream, at least one"),
        });
    }

    /// The stream died: `Died` naming the running play, if any, then every
    /// waiting play evicted. Nothing is played or accepted afterwards.
    fn die(&mut self, reason: &str, said: &mut impl FnMut(Event<'_, O>)) {
        self.dead = true;
        let running = self.running.take();
        said(Event::Died {
            reason,
            during: running.as_ref().map(Running::during),
        });
        self.evict_all(Eviction::Died, said);
    }

    fn evict_all(&mut self, why: Eviction, said: &mut impl FnMut(Event<'_, O>)) {
        for waiting in self.waiting.drain(..) {
            said(waiting.evicted(why));
        }
    }
}

#[cfg(test)]
mod tests;
