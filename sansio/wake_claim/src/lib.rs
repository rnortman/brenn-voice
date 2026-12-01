//! A wake claim: one scorer's statement that a word was said, heard on one
//! channel of a stream.
//!
//! [`WakeClaim`] is the body of an addressed message, `brenn_stage`'s
//! `Addressed`: the stream, the epoch and the span the claim is about are the
//! envelope's, and the span is the audio that made the scorer fire. That is
//! the span a later direction estimate or a re-score on a steered beam reads.
//! One word per claim; nothing here says how many words a stream is scored
//! for, or picks among claims.
//!
//! Plain `Copy` data that borrows its word, so making one allocates nothing.
//! `no_std` without `alloc`, and no dependency.
//!
//! **Clocks.** [`WakeClaim::wake_end`] is the one index: a frame of the
//! envelope's stream's clock, in the envelope's epoch. The score, the level
//! and the direction are on no clock.

#![no_std]

/// A wake heard on one channel of a stream: one scorer's claim that a word
/// was said. The body of an `Addressed`: the stream, the epoch and the span
/// the claim is about are its envelope's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WakeClaim<'w> {
    /// The word claimed: a name its scorer was configured with.
    pub word: &'w str,
    /// Which channel of the claim's stream: for a stream of beams, the beam.
    pub channel: usize,
    /// The score that fired.
    pub score: f32,
    /// The mean square of that channel over the claim's span, at the
    /// stream's own scale, before any gain a scorer was given.
    pub level: f32,
    /// Where the claim's channel listens.
    pub direction: Direction,
    /// Where the scorer places the end of the word: an index of the claim's
    /// stream's clock, in the envelope's epoch, inside or at the end of the
    /// envelope's span.
    pub wake_end: u64,
}

/// Where a claim's channel listens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Direction {
    /// A fixed beam: the angle it is steered to, in radians from the
    /// array's line as `brenn-acoustics` measures a direction. A statement
    /// of where the channel listens, not an estimate of where the talker is.
    FixedBeam { angle: f32 },
}
