//! The glue every process that owns a reSpeaker Flex shares: the card's and
//! its recording's sections of a settings statement, and the section of the
//! relay between the capture and what runs behind it; the
//! recording's header; and
//! the capture loop, [`run`], with what a process runs beside it on the
//! capture's thread ([`Beside`]) and behind it on the relay's ([`Front`]);
//! and [`session`], the whole order from the record's directory, through the
//! card's playback mixer set and the chip routed to the card's roles, to the
//! routing put back, which hands the process what it needs to build those
//! two once the card is open.
//!
//! **Clocks.** The card's rate is the capture clock's nominal rate; the
//! captured stream's key and its clock's identity are configuration, stable
//! across starts and never minted here. The queue's length is a count of
//! blocks, on no clock; the relay's stall bound is a length in frames of the
//! capture's clock. [`session`] mints one epoch of the capture's clock
//! per call, directly before the PCM is opened, and reads the boot identity
//! and every clock through `//io/alsa_pcm`. Every position the loop states or
//! hands on is a frame index of the capture's clock in the epoch its caller
//! minted; every reading on its lines is this host's, through
//! `//io/alsa_pcm`.

mod ended;
mod recording;
mod run;
mod session;
mod settings;

pub use self::settings::{CardArgs, RecordArgs, RelayArgs, read_card, read_relay};
pub use ended::{Ended, FAILED, Failure, STOPPED};
pub use recording::recording;
pub use run::{
    Announce, Beside, Front, Halt, LEVEL_INTERVAL_SECONDS, OnEnd, Record, Stream, open_record,
    opened, run,
};
pub use session::{Opening, Running, Session, session, state_not_read};
