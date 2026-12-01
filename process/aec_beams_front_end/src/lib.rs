//! The glue every process that runs `aec_beams_pipeline` shares: the front
//! end's command-line flags, the pipeline built from them over a captured
//! stream, and the consumer that hands the pipeline blocks, gaps and losses
//! and turns what it says into interval figures and the front end's lines.
//!
//! Its [`replay`] module reads a recording back through the front end: the
//! mapping from a recording's steps to the consumer's inputs, and
//! [`replay::replay`], which is a replaying process after its command line.
//!
//! Glue as a library: it names nothing that opens a device or a file. The
//! lines' writers and the recording's readers are its callers'.
//!
//! **Clocks.** The pipeline's three streams are on the captured stream's
//! clock, given to [`build`] as configuration or as a record's statement and
//! never minted here, in the one epoch [`Built::start`] is told: minted where
//! counting started, live, or read from the record. Every line written about
//! frames carries stream, epoch and span. The two stream keys of
//! [`FrontArgs`] are configuration, stable across starts; its frame counts
//! are of the captured stream's clock at its nominal rate.

mod flags;
mod front;
pub mod replay;
#[cfg(test)]
mod replay_tests;

pub use flags::{
    COUNT, FLAGS, FrontArgs, IDENTITY, USAGE_FLAGS, USAGE_NOTES, parse, parse_decimal,
};
pub use front::{
    Announcement, Built, FIGURES_INTERVAL_SECONDS, FrontEnd, build, figures_interval_frames,
};
