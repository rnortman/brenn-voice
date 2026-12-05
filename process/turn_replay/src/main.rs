//! `turn_replay`: replay a recording `flex_assistant` made, with the turn
//! record beside it, through a fresh turn pipeline, writing what that
//! pipeline says as a turn record of its own.
//!
//! ```text
//! turn_replay --settings <FILE> --recording <DIR> --record-out <FILE> [--run <N>]
//! ```
//!
//! Every word is a flag or a flag's value, each flag at most once, in any
//! order. `--recording` names the directory that holds the recording and,
//! beside it, its turn record, never a file: the record is found by the
//! recording's run and `record_id`. `--run` chooses the run of a directory
//! holding several. `--record-out` names the file the replay's record is
//! written to, created new.
//!
//! **The statement.** The file `--settings` names holds every section of a
//! live turn pipeline, each required, read by `turn_front_end`: `[front_end]`,
//! `[wake]`, `[[word]]`, `[deciding]`, `[listening]`, `[transcription]`,
//! `[gate]`, `[turn]`, `[own_playback]`, `[[route]]`, `[bus]`, `[speech]`,
//! `[volume]`, `[turn_record]` and `[alerts]`. Any other section is refused,
//! `[card]`, `[recording]` and `[relay]` among them: a live run's statement
//! is a replay's with those three deleted. `settings.example.toml` beside the
//! process is a whole one. What the replay uses of it is what
//! `turn_front_end::build` reads and `turn_record.detail`, the detail of the
//! record it writes. Read, checked as a live run checks it, and used by
//! nothing, since a replay asks no service and opens no device:
//! `[transcription]`'s and `[speech]`'s URLs, models and voice; the notices'
//! texts, of which only whether a failed wake's notice is stated reaches the
//! pipeline; `[bus]`; `[alerts]`; `turn_record.budget_bytes` and
//! `file_bytes`. No file the statement names is opened: not the bus's token,
//! not a certificate, not a notice's clip.
//!
//! **In order.** The command line and the statement are read. The models are
//! loaded: openWakeWord's front and, for each `[[word]]` in order, the
//! pinned head its `name` names, and Silero's graph. The recording is
//! selected in the directory and walked. Its turn record is selected: the
//! files of kind `turn` of the recording's run and `record_id`, none
//! missing from the first. The replay then builds the pipeline over the
//! recorded stream: its key, clock, spec and epoch, the pod its hello names
//! and the period its first header grants as the longest block, all the
//! recording's, and the record's `turn_tag` as the ledger's tag; the
//! statement supplies the configuration and nothing else. Only once the
//! pipeline is built is `--record-out` created, so a replay that does not
//! start leaves no file, and a file that exists is refused and left as it
//! is: a file holding two records is one a replay refuses to read.
//!
//! **Lines.** Stdout carries the replay's own lines: `replay_started`,
//! `turn_replay_started` (the record replayed, its tag and the detail),
//! `replay_limit` and `replay_ended`. The file `--record-out` names carries
//! the replay's turn record: its header and every message the replayed
//! pipeline said. It has no rotation and no budget: it is one record,
//! bounded by the recording replayed. No `turn_pipeline_started` is
//! written: the statement that configured the replay is the operator's.
//! A failed write is noted on stderr as `turn_replay: stdout: …` or
//! `turn_replay: --record-out: …`.
//!
//! **A statement other than the run's** gives a different record, from where
//! the two pipelines part, as `turn_front_end::replay` states; such a replay
//! ends refused at the first recorded end of a play whose announcement its
//! pipeline is not saying. The record's header states nothing of the run's
//! configuration, so the replay cannot tell whether a statement is the
//! run's, and does not try.
//!
//! **Exit status.** 0 when the replay reached the recording's end, the last
//! file's tail is `ended`, `unterminated` or `torn`, and every line of both
//! writers was written. 2, with the usage line, for a command line or a
//! statement this does not understand, a word whose `name` is no pinned
//! head (naming `word[<i>].name`), and a pipeline the statement configures
//! that the recorded stream refuses; 2, with the reason and no usage line,
//! for a selection of the recording not understood (several runs and no
//! `--run`, no such run), as `aec_beams_replay` answers it. 1, with the
//! reason on stderr, for graphs that will not load, a directory that cannot
//! be listed, a file that will not open, a turn record that cannot be
//! selected (none of the run and recording, as for a `flex_capture`
//! recording, its first file deleted by its budget, a file missing between
//! two present), a replay that does not start (the recording's first file
//! absent, a record that disagrees with its recording, its rate among the
//! rest), a `--record-out` that exists or cannot be created, and a replay
//! that is not whole (`refused`, `series_refused`, `read_failed`, a corrupt
//! tail, a failed write).
//!
//! The binary embeds openWakeWord's five pinned graphs through
//! `//sansio/openwakeword_graphs`, which are under CC BY-NC-SA 4.0 (see
//! `//sansio/openwakeword`'s `README.md`).
//!
//! **Clocks.** One replay is one recording and one turn record: one stream
//! on one clock in one epoch, as both headers state them. Every fact of the
//! stream the pipeline is built over is the recording's, its longest block
//! frames of that clock; every reading handed to the pipeline is the
//! record's. The process reads no clock.

mod cli;

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::process::ExitCode;

use aec_beams_front_end::replay::ReplayEnd;
use event_lines::Lines;
use openwakeword_graphs::GraphsError;
use silero_vad::SileroModel;
use turn_front_end::Run;
use turn_pipeline::Models;
use wake_scoring_front_end::WordArgs;

const PROGRAM: &str = "turn_replay";
/// The names the two writers of lines give in a note of a failed write.
const OUT_LINES: &str = "turn_replay: stdout";
const RECORD_LINES: &str = "turn_replay: --record-out";

const EXIT_OK: u8 = 0;
const EXIT_FAILED: u8 = 1;
const EXIT_USAGE: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let code = main_with(&args, std::io::stdout(), &mut std::io::stderr().lock());
    ExitCode::from(code)
}

/// Why the models were not loaded.
enum Unloaded {
    /// A word names no pinned head: a usage error's text.
    Usage(String),
    /// A graph would not load.
    Failed(String),
}

/// The two scorers' models: openWakeWord's front and, for word `i` of
/// `words`, the pinned head its `name` names; Silero's own.
fn models(words: &[WordArgs]) -> Result<Models, Unloaded> {
    let names: Vec<&str> = words.iter().map(|word| word.name.as_str()).collect();
    let wake = openwakeword_graphs::models(&names).map_err(|e| match e {
        GraphsError::UnknownHead { index, .. } => {
            Unloaded::Usage(format!("word[{index}].name: {e}"))
        }
        GraphsError::Load(_) => Unloaded::Failed(e.to_string()),
    })?;
    Ok(Models {
        wake,
        speech: SileroModel::from_bytes(silero_vad::GRAPH)
            .map_err(|e| Unloaded::Failed(format!("loading the speech scorer's graph: {e}")))?,
    })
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
    let models = match models(&args.settings.wake.words) {
        Ok(models) => models,
        Err(Unloaded::Usage(why)) => {
            let _ = writeln!(err, "{PROGRAM}: {why}\n{}", cli::usage());
            return EXIT_USAGE;
        }
        Err(Unloaded::Failed(why)) => {
            let _ = writeln!(err, "{PROGRAM}: {why}");
            return EXIT_FAILED;
        }
    };
    let dir = args.recording.as_path();
    let selected = match frame_log_file::select(&[dir.to_path_buf()], args.run) {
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
    // A directory's selection is always of series names; a path that stopped
    // being a directory after the command line was read is selected as one
    // file, whose name states no run.
    let Some((run, record_id)) = selected.selection.run() else {
        let _ = writeln!(
            err,
            "{PROGRAM}: the turn record: {} is not a series file, so no run names its record",
            selected.files[0].display()
        );
        return EXIT_FAILED;
    };
    let record = match line_series::select(dir, turn_lines::RECORD_KIND, run, record_id) {
        Ok(record) => record,
        Err(e) => {
            let _ = writeln!(err, "{PROGRAM}: the turn record: {e}");
            return EXIT_FAILED;
        }
    };

    let settings = &args.settings;
    let record_out = args.record_out.as_path();
    // Set where the pipeline's build refuses the statement over the recorded
    // stream: the one refusal of `start` that is a usage error.
    // TODO(quality-side-channel-flags-classify-replay-start-errors): the
    // build's refusal of a recorded rate the scorers do not take sets it too.
    let mut build_refused = false;
    let mut out = Lines::new(OUT_LINES, out);
    let end = turn_front_end::replay(
        walk,
        line_series::lines(&record),
        &mut out,
        |recorded, header| {
            let pipeline = turn_front_end::build(
                settings,
                recorded.captured,
                recorded.clock,
                recorded.spec,
                models,
                &Run {
                    longest_block: u64::from(recorded.period_frames),
                    pod: recorded.pod,
                    tag: &header.turn_tag,
                },
            )
            .inspect_err(|_| build_refused = true)?;
            let file: File = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(record_out)
                .map_err(|e| format!("{}: {e}", record_out.display()))?;
            Ok((
                pipeline,
                Lines::new(RECORD_LINES, file),
                settings.record.detail,
            ))
        },
    );
    match end {
        ReplayEnd::NotStarted(why) => {
            let _ = writeln!(err, "{PROGRAM}: {why}");
            EXIT_FAILED
        }
        ReplayEnd::Unbuildable(why) if build_refused => {
            let _ = writeln!(err, "{PROGRAM}: {why}\n{}", cli::usage());
            EXIT_USAGE
        }
        ReplayEnd::Unbuildable(why) => {
            let _ = writeln!(err, "{PROGRAM}: {why}");
            EXIT_FAILED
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
