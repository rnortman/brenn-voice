//! When the audio of what a holder asked to be said is over on the playback
//! reference.
//!
//! One state value, [`AudibleEnd`], held by whoever asked for something to
//! be said and needs to know when its audio is over: the span of the
//! reference over which it was active, the inactive frames counted since,
//! and the reading at which everything it asked was settled. The audio is
//! over once the reference has been inactive for `quiet_frames` after
//! everything was settled, or `audible_wait` after the reading at which it
//! was.
//!
//! The holder decides which blocks are its own to hand, when everything it
//! asked is settled, and what follows the end; the state knows nothing of
//! plays, turns or announcements. The two figures are handed to
//! [`AudibleEnd::over`] and held nowhere; the rule is defined for any
//! values, and refusing any is the holder's.
//!
//! It reads no frame, no clock and no randomness, calls nothing, and its
//! operations allocate nothing.
//!
//! # Saved state
//!
//! [`AudibleEnd::save`] writes the span as an optional address, the inactive
//! count, and the reading kept as an optional duration, by
//! `brenn_stage::saved`'s rules and with no mark of its own: it is a part of
//! its holder's state, under its holder's mark.
//!
//! # Clocks
//!
//! - The blocks handed to one state are of one reference stream, in order;
//!   anything else is told with [`AudibleEnd::lost`].
//! - The span is frames of that stream's clock in one epoch, and leaves
//!   under its stream and epoch. A block of another stream or epoch begins
//!   the span anew and is not joined to the one held.
//! - `quiet_frames` and the inactive count are frames of that clock, summed
//!   across the blocks handed, with no index compared between them.
//! - `now` and the reading kept are readings of one monotonic clock of the
//!   host, a [`Duration`] from an origin the caller keeps; `audible_wait` is
//!   a duration on it, and readings are compared only with each other.
//! - Where frames are missing the caller says [`AudibleEnd::lost`], the
//!   inactive count starts again, and `audible_wait` still bounds the wait.

use std::time::Duration;

use brenn_stage::{Address, Span, saved};

#[cfg(test)]
mod tests;

/// What a holder knows of the audio of what it asked to be said: the span of
/// the reference over which it was active, the inactive frames counted since,
/// and the reading at which everything it asked was settled.
///
/// **Clocks:** the span is frames of the reference stream's clock under its
/// stream and epoch; the count is frames of that clock; the reading is of
/// the clock of `now`. See the crate's documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AudibleEnd {
    /// The reference span over which the holder's audio was active.
    span: Option<Address>,
    /// Inactive reference frames counted since the last active block or
    /// discontinuity, while settled.
    quiet: u64,
    /// The first reading at which everything the holder asked was settled.
    since: Option<Duration>,
}

impl AudibleEnd {
    /// Nothing audible, nothing counted, nothing settled.
    pub fn new() -> AudibleEnd {
        AudibleEnd::default()
    }

    /// One block of the reference that is the holder's to count, under its
    /// full address. An active block extends the span to the block's end, or
    /// begins it at the block where none is held or the one held is of
    /// another stream or epoch, and returns the inactive count to zero. An
    /// inactive block adds its length to the count when `settled`, and is
    /// nothing otherwise.
    ///
    /// **Clocks:** `at` is of the stream every block handed to this state is
    /// of, after the last block handed or after [`AudibleEnd::lost`]; its
    /// index is compared only with the span's, and only in its stream and
    /// epoch.
    pub fn block(&mut self, at: Address, active: bool, settled: bool) {
        if active {
            self.span = Some(match self.span {
                Some(held) if held.stream == at.stream && held.epoch == at.epoch => Address {
                    span: Span::new(held.span.start(), held.span.end().max(at.span.end()))
                        .expect("a span's start is at or before a later end"),
                    ..held
                },
                _ => at,
            });
            self.quiet = 0;
        } else if settled {
            self.quiet = self.quiet.saturating_add(at.span.len());
        }
    }

    /// A discontinuity of the reference: the inactive count returns to zero.
    /// The span stands.
    pub fn lost(&mut self) {
        self.quiet = 0;
    }

    /// Everything the holder asked is settled, as of `now`. The first such
    /// reading is kept and no later one replaces it. Returns whether `now`
    /// was kept.
    ///
    /// **Clocks:** `now` is a reading of the clock every reading handed to
    /// this state is of.
    pub fn settled_at(&mut self, now: Duration) -> bool {
        if self.since.is_some() {
            return false;
        }
        self.since = Some(now);
        true
    }

    /// Whether the audio is over: the inactive count has reached
    /// `quiet_frames`, or, given a reading, it is `audible_wait` or more
    /// after the one kept by [`AudibleEnd::settled_at`].
    ///
    /// **Clocks:** `quiet_frames` is frames of the reference stream's clock;
    /// `audible_wait` is a duration on the clock of `now`, and `now` is
    /// compared only with the reading kept.
    pub fn over(&self, quiet_frames: u64, audible_wait: Duration, now: Option<Duration>) -> bool {
        self.quiet >= quiet_frames
            || now
                .zip(self.since)
                .is_some_and(|(now, since)| now >= since.saturating_add(audible_wait))
    }

    /// The span over which the reference was active, under its stream and
    /// epoch; `None` where no active block was handed.
    ///
    /// **Clocks:** frames of the reference stream's clock, in the epoch the
    /// address names.
    pub fn span(&self) -> Option<Address> {
        self.span
    }

    /// Appends the state to `put`: the span as an optional address, the
    /// inactive count, and the reading kept as an optional duration. Writes
    /// no mark.
    ///
    /// **Clocks:** the span names its own stream and epoch; the count is
    /// frames of the reference stream's clock; the reading is of the clock
    /// of `now`, from the origin its caller keeps.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.option(self.span, saved::Put::address);
        put.u64(self.quiet);
        put.option(self.since, saved::Put::duration);
    }

    /// Restores a state [`AudibleEnd::save`] wrote. Refuses, consuming
    /// nothing, what `saved::Take` refuses of the three values (a span whose
    /// end is before its start, a presence byte that is neither 0 nor 1, a
    /// reading's nanoseconds of a second or more) and bytes that end early.
    ///
    /// **Clocks:** its caller answers for handing it next the reference
    /// stream's blocks continuing where the saved state stood, or
    /// [`AudibleEnd::lost`] first, and readings of the same clock from the
    /// same origin.
    pub fn restore(take: &mut saved::Take<'_>) -> Result<AudibleEnd, saved::Refused> {
        let mut ahead = take.clone();
        let span = ahead.option("audible span", saved::Take::address)?;
        let quiet = ahead.u64()?;
        let since = ahead.option("audio settled", |take| take.duration("audio settled"))?;
        *take = ahead;
        Ok(AudibleEnd { span, quiet, since })
    }
}
