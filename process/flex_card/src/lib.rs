//! The glue every process that owns a reSpeaker Flex shares: the card's and
//! its recording's command-line flags, and the flag of the relay's queue
//! between the capture and what runs behind it; the recording's header; and
//! the capture loop, [`run`], with what a process runs beside it on the
//! capture's thread ([`Beside`]) and behind it on the relay's ([`Front`]);
//! and [`session`], the whole order from the record's directory, through the
//! card's playback mixer set, to the routing put back, which hands the process what it needs to build those
//! two once the card is open.
//!
//! **Clocks.** The card's rate is the capture clock's nominal rate; the
//! captured stream's key and its clock's identity are configuration, stable
//! across starts and never minted here. The queue's length is a count of
//! blocks, on no clock. [`session`] mints one epoch of the capture's clock
//! per call, directly before the PCM is opened, and reads the boot identity
//! and every clock through `//io/alsa_pcm`. Every position the loop states or
//! hands on is a frame index of the capture's clock in the epoch its caller
//! minted; every reading on its lines is this host's, through
//! `//io/alsa_pcm`.

mod flags;
mod recording;
mod run;
mod session;

pub use flags::{
    CARD_FLAGS, CARD_USAGE_FLAGS, CardArgs, OP_ALL_FLAG, PLAYBACK_MIXER_FLAG,
    PLAYBACK_MIXER_USAGE_NOTES, QUEUE_FLAG, QUEUE_USAGE_FLAGS, QUEUE_USAGE_NOTES, RecordArgs,
    parse_card, parse_queue,
};
pub use recording::recording;
pub use run::{
    Announce, Beside, FAILED, Front, Halt, LEVEL_INTERVAL_SECONDS, OnEnd, Record, STOPPED, Stream,
    open_record, opened, run,
};
pub use session::{Opening, Running, Session, session};
