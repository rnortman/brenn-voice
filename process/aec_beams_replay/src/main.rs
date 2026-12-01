//! `aec_beams_replay`: replay a recording `flex_capture` made through the
//! front end `aec_beams_pipeline` runs, writing the messages it gives as the
//! live front end wrote them.
//!
//! ```text
//! aec_beams_replay --cancelled-stream-key <N> --beams-stream-key <N>
//!     --canceller-partitions <N> --canceller-drift <F>
//!     --array-mics <N> --array-spacing-frames <F> --beam-angles-deg <A[,A...]>
//!     --retain-frames <N> --front-end-lines <summary|messages>
//!     --front-end-lines-out <PATH> [--run <N>] <dir | log...>
//! ```
//!
//! The ten front-end flags are `aec_beams_front_end`'s, all required. The
//! recording is a directory's only run, or its run `N`; one file of any name;
//! or several files of one run in any order. `--front-end-lines-out` is
//! opened for appending and created if absent, as `flex_capture` opens it:
//! a comparison with a live run uses a fresh file.
//!
//! **Output.** The front end's per-frame lines go to `--front-end-lines-out`:
//! `front_end_observation` (with `messages`), `front_end_depth` and
//! `front_end_discontinuity`, written by the live consumer through the same
//! functions, and nothing else. Stdout carries the replay's own lines:
//! `replay_started` (the run, its files, its timebase, a missing prefix),
//! `front_end_started` (the live line without `queue_blocks`), a
//! `replay_limit` at each place the replay stops being the live run's, and
//! `replay_ended` (what was handed, why it stopped, how the recording's last
//! file ends). No `front_end_time` line is written: the live host's time is
//! not the replay's. A replay's wall time is the difference of
//! `replay_ended`'s and `replay_started`'s `ts_ms`, a reading of the host's
//! wall clock, which may step.
//!
//! **What a replay is not.** A live run and its replay hand the pipeline the
//! same bytes at the same indices in blocks of the same lengths, so the
//! three per-frame events are equal, line for line with `ts_ms` removed,
//! except where:
//!
//! - *The live front end failed, or the relay or the recorder stalled at the
//!   stop.* The recording holds no mark of either: a replay of such a run
//!   goes on past where the live lines end, and cannot say so.
//! - *The recorder dropped blocks* (`writer_backlog`). The live consumer may
//!   have been handed them, and was handed one `not_taken` per block where
//!   the recording states one loss: a `replay_limit` states where the replay
//!   differs from there on.
//! - *The recording's first files are absent* (a missing prefix). The replay
//!   starts at the first surviving index, says so in `replay_started` and a
//!   `replay_limit`, and differs from the live run in three ways, none of
//!   which converging removes. Every `front_end_discontinuity` line is the
//!   live run's in count, order, cause, stream, epoch, span and `frames`;
//!   its `cancelled_flushed` and `beams_flushed` spans may differ at the
//!   first discontinuity, where the stages flush what waits on their block
//!   grids, which differ unless they coincide, and at any before the
//!   replay's first audio, where its stages, having consumed nothing, flush
//!   an empty span at index 0; at every other they are the live run's. Every
//!   `front_end_observation` span differs until the first gap or
//!   `not_taken` after the first surviving
//!   index, unless the grids coincide: the canceller's grid starts at the
//!   first span it consumes after construction or after a loss. Observation
//!   figures and `front_end_depth` lines differ to the end: the canceller's
//!   learned state survives a loss, and the depth intervals are one chain
//!   from the first observation. Such a replay is compared with its live run
//!   on its discontinuity lines alone, the flushed spans left out at the
//!   first discontinuity and at any before the replay's first audio.
//!
//! A recording with files absent between two present ones is refused before
//! anything is replayed; the files before the hole and the files after it
//! are each a recording to replay.
//!
//! **Exit status.** 0 when the replay reached the recording's end, the last
//! file's tail is `ended`, `unterminated` or `torn`, and every line was
//! written. 1, with the reason on stderr, for a recording refused at start
//! (files absent between, no `timebase`, channels that are not roles), a
//! file that would not open, a lines file that will not open or stops taking
//! writes, and a replay that stopped short (`refused`, `series_refused`,
//! `read_failed`) or reached a corrupt record. A failed write is noted on
//! stderr as `aec_beams_replay: stdout: …` or
//! `aec_beams_replay: --front-end-lines-out: …`, naming the writer whose
//! lines stop there. 2 for a command line or a
//! selection of files this does not understand, and for a front end the
//! pipeline refuses over the recorded stream.
//!
//! **Clocks.** One invocation replays one recording: one stream on one clock
//! in one epoch, under the key, clock and epoch its first header's
//! `timebase` states, at the indices its records state. Nothing here mints,
//! reads or compares a clock; the pipeline's table is the only table, its
//! three streams on the recorded clock and its epoch beside it. Indices of
//! two recordings never meet.

mod cli;

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

use aec_beams_front_end::replay::{ReplayEnd, replay};
use event_lines::Lines;

const PROGRAM: &str = "aec_beams_replay";
/// The names the two writers of lines give in a note of a failed write.
const OUT_LINES: &str = "aec_beams_replay: stdout";
const FRONT_LINES: &str = "aec_beams_replay: --front-end-lines-out";

const EXIT_OK: u8 = 0;
const EXIT_FAILED: u8 = 1;
const EXIT_USAGE: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let code = main_with(&args, std::io::stdout(), &mut std::io::stderr().lock());
    ExitCode::from(code)
}

/// The whole process: `args` without the program name, the replay's lines on
/// `out`, a reason or a usage on `err`. Returns the exit status.
fn main_with<W: Write>(args: &[OsString], out: W, err: &mut impl Write) -> u8 {
    // Nothing is left to report a failed write to `err` on.
    let args = match cli::parse(args) {
        Ok(args) => args,
        Err(why) => {
            let _ = writeln!(err, "{PROGRAM}: {why}\n{}", cli::usage());
            return EXIT_USAGE;
        }
    };
    let selected = match frame_log_file::select(&args.paths, args.run) {
        Ok(selected) => selected,
        Err(e) => {
            let _ = writeln!(err, "{PROGRAM}: {e}");
            return if e.is_io() { EXIT_FAILED } else { EXIT_USAGE };
        }
    };
    let walk = match frame_log_file::walk_recording(&selected) {
        Ok(walk) => walk,
        Err(e) => {
            let _ = writeln!(err, "{PROGRAM}: {e}");
            return EXIT_FAILED;
        }
    };
    let front_lines = match front_end_lines::open_lines_out(&args.front.lines_out) {
        Ok(file) => file,
        Err(why) => {
            let _ = writeln!(err, "{PROGRAM}: {why}");
            return EXIT_FAILED;
        }
    };
    let mut out = Lines::new(OUT_LINES, out);
    match replay(
        walk,
        &args.front,
        &mut out,
        Lines::new(FRONT_LINES, front_lines),
    ) {
        ReplayEnd::NotStarted(why) => {
            let _ = writeln!(err, "{PROGRAM}: {why}");
            EXIT_FAILED
        }
        ReplayEnd::Unbuildable(why) => {
            let _ = writeln!(err, "{PROGRAM}: {why}\n{}", cli::usage());
            EXIT_USAGE
        }
        ReplayEnd::Ended(ended) => {
            let why = ended.not_whole();
            if why.is_empty() {
                return EXIT_OK;
            }
            let _ = writeln!(
                err,
                "{PROGRAM}: the replay is not whole: {}",
                why.join("; ")
            );
            EXIT_FAILED
        }
    }
}

#[cfg(test)]
mod tests;
