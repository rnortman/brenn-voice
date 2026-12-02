//! The glue every process that runs the wake scoring behind the front end
//! shares: the four wake flags and the four deciding flags and their usage
//! texts, and the consumer that runs `aec_beams_front_end`'s front end with
//! `wake_scoring_pipeline`'s scoring over its rings, writing the scoring's
//! lines among the front end's. With the deciding flags, the beams' claims
//! go to `wake_policy`'s policy and its requests to `wake_arbiter`'s arbiter
//! for this source, and their lines among the rest.
//!
//! The scoring reads inside each of the pipeline's calls, through
//! [`aec_beams_front_end::Follow`], wherever frames were written, so no
//! frame of the beams or the captured microphones passes it unseen: not the
//! flushed tails before a loss, nor the pieces of a long block.
//!
//! Glue as a library: it names nothing that opens a device or a file. The
//! lines' writer and the scorer's models are its callers'.
//!
//! It allocates: the scorer does on every chunk.
//!
//! **Clocks.** Both scored streams, the beams and the captured
//! microphones, are on the captured stream's clock, given by the recording
//! or the capture and minted nowhere here, in the one epoch the consumer is
//! told at construction. Every line about frames carries stream, epoch and
//! span. `--retain-frames`, `--wake-saying-frames` and every length in
//! [`WakeError`] are frames of that clock.

mod flags;
mod wake;

pub use flags::{
    DECIDE_FLAGS, DECIDE_USAGE_FLAGS, DECIDE_USAGE_NOTES, DecideArgs, FLAGS, MeaningArg,
    USAGE_FLAGS, USAGE_NOTES, WakeArgs, WakeConfig, gain_factor, parse, parse_deciding,
    parse_deciding_group, parse_gain_db, parse_threshold,
};
pub use wake::{Announcement, Built, WakeError, WakeFrontEnd, build};

#[cfg(test)]
mod tests;
