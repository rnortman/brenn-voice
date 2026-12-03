//! The glue every process that runs `aec_beams_pipeline` shares: the front
//! end's command-line flags, the pipeline built from them over a captured
//! stream, and the consumer that hands the pipeline blocks, gaps and losses
//! and turns what it says into interval figures and the front end's lines.
//!
//! A [`Follow`]er runs behind the pipeline inside
//! [`FrontEnd::handed_with`]: shown the rings wherever frames were written
//! and told what the pipeline says, on the front end's lines.
//!
//! Its [`replay`] module reads a recording back through the front end: the
//! mapping from a recording's steps to the consumer's inputs, and
//! [`replay::replay`], which is a replaying process after its command line.
//! [`replay::replay_with`] drives any [`replay::Replayed`] consumer made over
//! the recorded stream the same way.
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
    FLAGS, FrontArgs, LINES_FLAGS, LINES_USAGE_FLAGS, LinesArgs, PIPELINE_FLAGS,
    PIPELINE_USAGE_FLAGS, PipelineArgs, USAGE_FLAGS, USAGE_NOTES, holds_user_information, parse,
    parse_lines, parse_pipeline, pipeline_config,
};
pub use front::{
    Announcement, Built, FIGURES_INTERVAL_SECONDS, Follow, FrontEnd, build,
    figures_interval_frames, said_line,
};
