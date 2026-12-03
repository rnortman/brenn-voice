//! `aec_beams_replay`: replay a recording `flex_capture` made through the
//! front end `aec_beams_pipeline` runs, writing the messages it gives as the
//! live front end wrote them.
//!
//! ```text
//! aec_beams_replay --cancelled-stream-key <N> --beams-stream-key <N>
//!     --canceller-partitions <N> --canceller-drift <F>
//!     --array-mics <N> --array-spacing-frames <F> --beam-angles-deg <A[,A...]>
//!     --retain-frames <N> --reference-block-frames <N> --reference-floor <F>
//!     --front-end-lines <summary|messages> --front-end-lines-out <PATH>
//!     [--wake-word <NAME> --wake-threshold <T> --wake-gain-db <DB>
//!      --wake-mic <N>]
//!     [--wake-meaning <command|address:ROUTE> --wake-saying-frames <N>
//!      --wake-level-floor-db <none|DB> --wake-source <N>]
//!     [--listen-gain-db <DB> --listen-wake-tail-frames <N>
//!      --listen-command-wait-frames <N>]
//!     [--transcribe-url <URL> --transcribe-model <MODEL>]
//!     [--run <N>] <dir | log...>
//! ```
//!
//! The front-end flags are `aec_beams_front_end`'s, all required. The
//! four wake flags are `wake_scoring_front_end`'s, given all or none: with
//! them every beam is scored for the wake word and claims it, and microphone
//! `--wake-mic` of the captured microphones is scored and never claims. The
//! four deciding flags are `wake_scoring_front_end`'s too, given all or none
//! and only with the wake flags: with them the beams' claims are decided by
//! a wake policy into requests, and each request is ruled on by the arbiter
//! for source `--wake-source`. The three listening flags are
//! `wake_scoring_front_end`'s too, given all or none and only with the
//! deciding flags: with them each granted address opens a window on the
//! granted beam, the speech scorer reads that beam from the beams' ring, and
//! utterance capture says what was heard in it. The two transcribing flags
//! are `wake_scoring_front_end`'s too, given all or none and only with the
//! listening flags: with them each settled utterance's beam is read back
//! from the beams' ring, sent to the speech-to-text service at
//! `--transcribe-url` for model `--transcribe-model` through
//! `http_transcriber`, with no hints and its ported budgets (2 s to connect,
//! 15 s in all), and the transcript or the failure is passed through the
//! transcript gate. A URL the transcriber refuses (one that does not parse,
//! has a query or a fragment, or is not `http`) or a model it refuses is a usage error, before anything
//! is replayed. Such a replay makes requests of the service it names, waits
//! for each, and is as repeatable as that service: two replays agree on the
//! transcribing lines only as far as the service answered alike. Without the
//! wake flags the replay scores nothing and loads no graph, but the
//! binary links ONNX Runtime either way, so it starts only where
//! `libonnxruntime.so.1` is found through its runfiles and a C++ runtime is
//! installed. The recording
//! is a directory's only run, or its run `N`; one file of any name; or
//! several files of one run in any order. `--front-end-lines-out` is opened
//! for appending and created if absent, as `flex_capture` opens it: a
//! comparison with a live run uses a fresh file.
//!
//! The binary embeds openWakeWord's three graphs, which are under CC
//! BY-NC-SA 4.0 (see `//sansio/openwakeword`'s `README.md`).
//!
//! **Wake lines.** With the wake flags, `wake_scoring_started` follows
//! `front_end_started` on stdout, and `--front-end-lines-out` carries
//! `wake_score`, `wake_claim`, `wake_crossing`, `wake_clipped` and
//! `wake_reset` among the front end's lines, in the order they were said:
//! each `front_end_discontinuity` is followed by one `wake_reset` per
//! scored stream over its span. With the deciding flags,
//! `wake_deciding_started` follows `wake_scoring_started`, and the lines
//! file carries `wake_request`, `wake_dropped`, `wake_grant` and
//! `wake_refusal` among the rest. With the listening flags,
//! `listening_started` follows `wake_deciding_started`, and the lines file
//! carries `speech_probability`, `speech_clipped`, `listen_opened`,
//! `speech_onset`, `listen_held`, `utterance`, `utterance_withdrawn`,
//! `utterance_settled` and `listen_closed` among the rest; the retention
//! must then reach back as far as the listening reads, as its usage text
//! states. With the transcribing flags, `transcribing_started` follows
//! `listening_started`, and the lines file carries `utterance_unread`,
//! `transcript`, `transcript_failed` and `transcript_gate` among the rest:
//! each follows its utterance's `utterance_settled`. An utterance is read
//! back when it is settled, about 21 000 frames after its speech ended, so a
//! run that transcribes needs a `--retain-frames` of the longest utterance
//! to be read plus about 21 000 frames; one the ring no longer holds whole,
//! or whose span starts before a break its window opened after, is
//! `utterance_unread` and the replay goes on. The deciding flags bound
//! `--retain-frames` from above, by the refusal of a retention under which
//! the wake policy could hold more claims pending than it takes: with five
//! beams and `--wake-saying-frames 9600` that is `--retain-frames 442400`,
//! and an utterance longer than about 26 s is then `utterance_unread`
//! whatever the retention. Where the replay reaches the recording's end, or
//! a file it cannot read further, the consumer is finished, and a settled
//! utterance still waiting is read then: every `utterance_settled` is
//! followed by exactly one of `transcript`, `transcript_failed` and
//! `utterance_unread`. Where the replay ends refused, the lines end there
//! and a settled utterance may be left without one. An `utterance` that no
//! `utterance_settled` follows was not settled when the recording ended, and
//! nothing more is said of it. `--front-end-lines` governs observation
//! lines only; wake lines are always written. A claim's level is read from
//! the beams' ring, so `--retain-frames` must be at least the stages' lags
//! plus `WAKE_HEARD_SAMPLES` (31 840) plus the frames of the longest block
//! handed: a retention that takes no block is refused as a usage error, and
//! a block too long for the retention ends the replay as refused. The
//! front end's lines do not depend on the retention or on the wake flags.
//!
//! **Output.** The front end's per-frame lines go to `--front-end-lines-out`:
//! `front_end_observation` (with `messages`), `front_end_depth` and
//! `front_end_discontinuity`, written by the live consumer through the same
//! functions, and nothing else but the wake lines below. Stdout carries the
//! replay's own lines: `replay_started` (the run, its files, its timebase, a
//! missing prefix), `front_end_started` (the live line without
//! `queue_blocks`), `wake_scoring_started` with the wake flags,
//! `wake_deciding_started` with the deciding flags, `listening_started` with
//! the listening flags, `transcribing_started` with the transcribing flags, a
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
//! Where a replay stops being the live run's, its wake lines stop being
//! what a live scoring would have written, for the same reasons. After a
//! missing prefix the scorers are anchored at the first surviving index.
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
//! writes, graphs that will not load, and a replay that stopped short
//! (`refused`, a wake scoring failure among them, `series_refused`,
//! `read_failed`) or reached a corrupt record. A failed write is noted on
//! stderr as `aec_beams_replay: stdout: …` or
//! `aec_beams_replay: --front-end-lines-out: …`, naming the writer whose
//! lines stop there. 2 for a command line or a
//! selection of files this does not understand, for a transcriber the
//! transcribing flags do not build, for a front end the
//! pipeline refuses over the recorded stream, and for a wake configuration
//! the scoring or the policy refuses over it. A transcription that failed is
//! a `transcript_failed` line and does not change the status.
//!
//! **Clocks.** One invocation replays one recording: one stream on one clock
//! in one epoch, under the key, clock and epoch its first header's
//! `timebase` states, at the indices its records state. Nothing here mints,
//! reads or compares a clock; the pipeline's table holds its three streams
//! on the recorded clock and its epoch beside it, and the wake scoring's its
//! two scored streams on the same clock and epoch. Indices of two
//! recordings never meet. A transcribing line is addressed as its
//! utterance is; its text, confidence or failure is on no clock, and the
//! transcriber's budgets are durations on the host's monotonic clock.

mod cli;

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

use aec_beams_front_end::replay::{ReplayEnd, replay, replay_with};
use event_lines::Lines;
use http_transcriber::{Budgets, HttpTranscriber, Params};
use openai_transcription::Hints;
use openwakeword::{OwwGraphs, OwwModels};
use wake_scoring_front_end::Transcribing;

/// openWakeWord's three graphs, embedded: loaded only with the wake flags.
// TODO(reuse-embedded-graphs-const-copied-into-a-second-binary): this const
// and its `compile_data`/`rustc_env` stanza are also in `wake_score`,
// `flex_capture`, `flex_assistant` and `oww_test_data`.
const GRAPHS: OwwGraphs<'static> = OwwGraphs {
    melspectrogram: include_bytes!(env!("OWW_MELSPECTROGRAM")),
    embedding: include_bytes!(env!("OWW_EMBEDDING_MODEL")),
    wake_head: include_bytes!(env!("OWW_HEY_JARVIS")),
};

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
    let transcribing = match args.transcribe {
        None => None,
        Some(transcribe) => match HttpTranscriber::new(Params {
            url: transcribe.url.clone(),
            model: transcribe.model.clone(),
            hints: Hints::default(),
            budgets: Budgets::PORTED,
        }) {
            Ok(transcriber) => Some(Transcribing {
                args: transcribe,
                transcriber: Box::new(transcriber),
            }),
            Err(e) => {
                let _ = writeln!(err, "{PROGRAM}: {e}\n{}", cli::usage());
                return EXIT_USAGE;
            }
        },
    };
    let wake = match args.wake {
        None => None,
        Some(wake) => match OwwModels::from_bytes(&GRAPHS) {
            Ok(models) => Some((wake, models)),
            Err(e) => {
                let _ = writeln!(err, "{PROGRAM}: loading the graphs: {e}");
                return EXIT_FAILED;
            }
        },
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
    let front_lines = match front_end_lines::open_lines_out(&args.front.lines.lines_out) {
        Ok(file) => file,
        Err(why) => {
            let _ = writeln!(err, "{PROGRAM}: {why}");
            return EXIT_FAILED;
        }
    };
    let mut out = Lines::new(OUT_LINES, out);
    let front_lines = Lines::new(FRONT_LINES, front_lines);
    let ended = match wake {
        Some((wake, models)) => replay_with(walk, &mut out, |recorded| {
            wake_scoring_front_end::build(
                &args.front,
                &wake,
                models,
                recorded.captured,
                recorded.clock,
                recorded.spec,
                transcribing,
            )
            .map(|built| built.start(recorded.epoch, front_lines))
        }),
        None => replay(walk, &args.front, &mut out, front_lines),
    };
    match ended {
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
#[cfg(test)]
mod wake_tests;
