//! The glue every process that runs the wake scoring behind the front end
//! shares: the four wake flags, the four deciding flags and the three
//! listening flags and their usage texts, and the consumer that runs
//! `aec_beams_front_end`'s front end with `wake_scoring_pipeline`'s scoring
//! over its rings, writing the scoring's lines among the front end's. With
//! the deciding flags, the beams' claims go to `wake_policy`'s policy and its
//! requests to `wake_arbiter`'s arbiter for this source, and their lines
//! among the rest. It takes no playback statement: the front end's reference
//! blocks go nowhere, and the policy has no own-playback rule. With the listening flags as well, each granted address
//! opens a window of `utterance_capture` on the granted beam, which
//! `silero_vad`'s speech scorer reads from the beams' ring, and what capture
//! says is written among the rest. With the transcribing flags and a
//! `transcript::Transcriber` its caller built from them, each settled
//! utterance is read back from the beams' ring, transcribed, and decided on
//! by `transcript_gate`, and those lines are written among the rest; an
//! utterance the ring no longer holds whole, or whose span starts before a
//! break its window opened after, is written `utterance_unread`.
//! With a transcriber, a call of the consumer, its finish included, may
//! block for as long as the transcriber's budget, so a caller behind a
//! capture gives it none. What the end of a run leaves is stated at
//! [`WakeFrontEnd`].
//!
//! The scoring reads inside each of the pipeline's calls, through
//! [`aec_beams_front_end::Follow`], wherever frames were written, so no
//! frame of the beams or the captured microphones passes it unseen: not the
//! flushed tails before a loss, nor the pieces of a long block.
//!
//! Glue as a library: it names nothing that opens a device or a file, and
//! no transcriber. The lines' writer, the scorer's models and the
//! transcriber are its callers'.
//!
//! It allocates: the scorers do on every chunk.
//!
//! **Clocks.** Both scored streams, the beams and the captured
//! microphones, are on the captured stream's clock, given by the recording
//! or the capture and minted nowhere here, in the one epoch the consumer is
//! told at construction; the listening reads the beams, and a transcriber
//! is handed an utterance's frames of the beams at that clock's nominal
//! rate. Every line about frames carries stream, epoch and span; a text, a
//! confidence and a failure are on no clock. `--retain-frames`,
//! `--wake-saying-frames`, `--listen-wake-tail-frames`,
//! `--listen-command-wait-frames` and every length in [`WakeError`] are
//! frames of that clock.

mod flags;
mod listen;
mod wake;

pub use flags::{
    DECIDE_FLAGS, DECIDE_USAGE_FLAGS, DECIDE_USAGE_NOTES, DecideArgs, FLAGS, LISTEN_FLAGS,
    LISTEN_USAGE_FLAGS, LISTEN_USAGE_NOTES, ListenArgs, MeaningArg, TRANSCRIBE_FLAGS,
    TRANSCRIBE_USAGE_FLAGS, TRANSCRIBE_USAGE_NOTES, TranscribeArgs, USAGE_FLAGS, USAGE_NOTES,
    WakeArgs, WakeConfig, gain_factor, parse, parse_deciding, parse_deciding_group, parse_gain_db,
    parse_listening, parse_listening_group, parse_threshold, parse_transcribing,
    parse_transcribing_group,
};
pub use wake::{Announcement, Built, Transcribing, WakeError, WakeFrontEnd, build, said_line};

#[cfg(test)]
mod tests;
