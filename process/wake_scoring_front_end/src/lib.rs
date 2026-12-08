//! The glue every process that runs the wake scoring behind the front end
//! shares: the wake scoring's sections of a settings statement, `[wake]`,
//! the words' tables, `[deciding]`, `[listening]` and `[transcription]`, read
//! by [`read`] and [`read_transcribing`]; and the consumer that runs
//! `aec_beams_front_end`'s front end with `wake_scoring_pipeline`'s scoring
//! over its rings, writing the scoring's lines among the front end's. With
//! `[deciding]`, the beams' claims go to `wake_policy`'s policy and its
//! requests to `wake_arbiter`'s arbiter for this source, and their lines
//! among the rest. It takes no playback statement: the front end's reference
//! blocks go nowhere, and the policy has no own-playback rule. With
//! `[listening]` as well, each granted address
//! opens a window of `utterance_capture` on the granted beam, which
//! `silero_vad`'s speech scorer reads from the beams' ring, and what capture
//! says is written among the rest. With `[transcription]` and a
//! `transcript::Transcriber` its caller built from it, each settled
//! utterance is read back from the beams' ring, transcribed with the phrase
//! of the wake word that opened it where `wake_hint` answers one, and
//! decided on by `transcript_gate`, and those lines are written among the
//! rest; an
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
//! confidence and a failure are on no clock. `front_end.retain_frames`,
//! `deciding.saying_frames`, `listening.wake_tail_frames`,
//! `listening.command_wait_frames`, `listening.end_silence_frames` and every
//! length in [`WakeError`] are frames of that clock.

mod listen;
mod settings;
mod wake;

pub use self::settings::{
    DecideArgs, ListenArgs, MeaningArg, TranscribeArgs, WakeArgs, WakeConfig, WordArgs,
    gain_factor, model_key, model_paths, parse_gain_db, parse_threshold, read, read_transcribing,
    wake_phrase_value,
};
pub use openai_transcription::PhraseAs;
pub use wake::{Announcement, Built, Transcribing, WakeError, WakeFrontEnd, build, said_line};

#[cfg(test)]
mod tests;
