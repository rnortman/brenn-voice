//! The glue every process that runs `turn_pipeline` shares: the turn's own
//! command-line flags, in seven groups that with the front end's and the wake
//! scoring's make [`Settings`], and [`build`], the pipeline they configure,
//! with [`pipeline_started`], the line that states them; [`Record`], the
//! writer of the turn's record, which writes every message the pipeline says
//! as its event line under the record's header; and [`replay`], which reads
//! a recording back with its turn record through a fresh pipeline, handing
//! each recorded outside input at the place it was taken, and writes what
//! that pipeline says as a record of its own. [`Live`] runs the pipeline
//! behind a live capture as the relay's consumer, keeping the rules below,
//! and [`serve`] starts the workers that answer its requests on threads of
//! their own, so the pipeline's thread waits for no service. [`Replies`]
//! plays what the synthesiser made through a playback stream's queue, on
//! the capture's thread, takes each cut the pipeline asks for, and tells
//! each turn what became of it.
//!
//! Glue as a library: it names nothing that opens a device. The lines'
//! writer, the recording's walk, the record's lines, the bus attachment and
//! the playback stream are its caller's; [`BusArgs::params`] reads the bus's token and
//! certificate files when its caller asks.
//!
//! TODO(turn-replay-process): no process runs [`replay`] yet.
//!
//! **Its edge to `wake_scoring_front_end`.** A front-end glue package turns
//! its pipeline's messages into lines, and the turn pipeline runs the front
//! end's and the wake scoring's pipelines behind it, so this package depends
//! on both their glue packages as `turn_pipeline` depends on both their
//! pipelines. It takes one thing from `wake_scoring_front_end`: the line of
//! one message of the scoring's, [`wake_scoring_front_end::said_line`]. The
//! edge runs this way only: a writer of the turn pipeline's messages is a
//! [`Record`] used from a process, and `wake_scoring_front_end` never depends
//! on this package.
//!
//! **What the live glue keeps.** A process that writes a record keeps these
//! rules, and a replay of the record rests on them:
//!
//! - the pipeline is told its epoch before any outside input is handed;
//! - every outside input is handed on the pipeline's thread, between capture
//!   calls;
//! - the record is started before the pipeline says anything into it, and
//!   every message is written in the order said;
//! - a record is of one epoch. The record of a new epoch is started after
//!   the `epoch_began` that begins it returns: that call's sink is the old
//!   epoch's [`Record`], so everything it says (the old epoch's flush, its
//!   `epoch_ended` discontinuity, the scoring's resets) is the old record's
//!   last lines, and the new record's header is the first line written under
//!   the new epoch. The new record states `earlier_epochs` one more than the
//!   record before it. An input taken after that call is the new record's.
//!
//! **Clocks.** A record is of one capture stream on one clock in one epoch,
//! as its header states them. Every line about frames carries the full
//! address the pipeline said it under; nothing is re-stamped. An outside
//! input's line carries the stamp it was taken in with, its index of the
//! capture's clock and its reading of the host's monotonic clock. Nothing
//! here reads a clock.

mod build;
mod flags;
mod live;
mod record;
mod replay;
mod replies;
mod serve;

pub use build::{Run, build, pipeline_started};
pub use flags::{
    BUS_FLAGS, BUS_OPTIONAL_FLAGS, BUS_USAGE_FLAGS, BusArgs, GATE_FLAGS, GATE_USAGE_FLAGS, Notices,
    RECORD_FLAGS, RECORD_USAGE_FLAGS, ROUTE_FLAGS, ROUTE_OPTIONAL_FLAGS, ROUTE_USAGE_FLAGS,
    RecordArgs, RouteArgs, SPEECH_FLAGS, SPEECH_OPTIONAL_FLAGS, SPEECH_USAGE_FLAGS, Settings,
    SpeechArgs, TURN_FLAGS, TURN_USAGE_FLAGS, TurnArgs, USAGE_NOTES, VOLUME_FLAGS,
    VOLUME_USAGE_FLAGS, parse_bus, parse_gate, parse_record, parse_route, parse_speech, parse_turn,
    parse_volume,
};
pub use live::Live;
pub use record::Record;
pub use replay::replay;
pub use replies::{Died, Replies};
pub use serve::{Asks, Served, Services, Spoken, Workers, serve};
