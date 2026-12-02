//! How likely a span of one channel of a stream holds speech: the body of a
//! speech scorer's message.
//!
//! [`SpeechProbability`] is the body of a `brenn_stage` `Message`: the stream
//! and the span are its envelope's. A speech scorer says one per span it
//! scores; whatever reads them (an endpointer, a barge rule) names this crate
//! and not the scorer, which may link a model runtime.
//!
//! Plain `Copy` data. `no_std` without `alloc`, and no dependency.
//!
//! **Clocks.** The body carries no index. The envelope's span is frames of
//! its stream's clock in one epoch. Which channel of the stream was read is
//! what the scorer's caller knows: a speech scorer reads a one-channel
//! source. A probability is on no clock.

#![no_std]

/// How likely a span of one channel of a stream holds speech. The body of a
/// `Message`: the stream and the span are its envelope's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpeechProbability {
    /// The probability that the span holds speech: finite, in `[0, 1]`.
    pub p: f32,
}
