//! `turn_replay`: replay a recording `flex_assistant` made, with the turn
//! record beside it, through a fresh turn pipeline, writing what that
//! pipeline says as a turn record of its own.
//!
//! ```text
//! turn_replay --recording <DIR> --record-out <FILE> [--settings <FILE>] [--set <KEY>=<VALUE>]...
//!             [--run <N>] [--from-frame <INDEX>] [--unchecked-heads]
//! ```
//!
//! Every word is a flag or a flag's value, each flag but `--set` at most
//! once, in any order; `--unchecked-heads` takes no value. `--recording` names the directory that holds the recording and,
//! beside it, its turn record and its checkpoints, never a file: the record
//! and the checkpoints are found by the recording's run and `record_id`.
//! `--run` chooses the run of a directory holding several. `--from-frame`
//! asks for a start at or before a frame of the recording's clock, a decimal
//! `u64`. `--record-out` names the file the replay's record is written to,
//! created new.
//!
//! **Where it starts.** A replay starts at the run's start or at a
//! checkpoint the live run took: a `turn_checkpoint` line in the record and
//! the file of kind `turn` and extension `.state` it names, beside the
//! recording. A checkpoint is usable where its file is present with the
//! length its line states and its frame is at or after the recording's
//! first surviving index. With no `--from-frame`, the replay starts at the
//! run's start where the recording and the record both hold their first
//! files, and otherwise at the earliest usable checkpoint. With
//! `--from-frame`, it starts at the latest usable checkpoint at or before
//! that frame, and where there is none, at the run's start where both first
//! files are there. Whether the recording has a step starting at the
//! checkpoint's frame is not looked at in choosing: a checkpoint whose frame
//! lies inside a `writer_backlog` loss, or past the recording's end (a run
//! stopped with blocks still queued for the recorder), is chosen, and the
//! replay is refused at its first step, exit 1, naming the frame, after
//! `--record-out` is created. A `--from-frame` before that frame picks
//! another.
//!
//! **What it states.** Where the statement is the run's and the build's
//! state layouts are the run's, the replay's record after its header is the
//! run's record after the checkpoint's line, line for line, without `ts_ms`
//! and without the run's later `turn_checkpoint` lines; from the run's start
//! it is the run's record without those lines. The index from which that
//! holds is the checkpoint's frame, which `turn_replay_started` and
//! `replay_started` state as `from_frame`. It stops holding at a
//! `writer_backlog` loss, which `replay_limit` states.
//!
//! **The statement.** With `--settings`, the file it names. Without, the
//! selected run's own: the text of the file the run was given, which
//! `flex_assistant` saves beside its recording as
//! `<run>-<record_id>-0000000000.settings.toml`, found through
//! `//io/run_settings` by the run and `record_id` the recording's selection
//! gives. Either is a live statement as it stands, `flex_assistant`'s
//! `settings.example.toml` among them. Each `--set <KEY>=<VALUE>`, split at
//! its first `=`, gives one key a value, in the order given, so the last of
//! two for one key stands: the key is `section.key` or
//! `section[index].key`, the value one TOML value as the file would write
//! it, a string in its quotes (`--set 'own_playback.mode="wake"'`); a key
//! whose section is not stated makes it. `[card]`, `[recording]` and
//! `[relay]` are then set aside, unread whatever they hold, and a `--set` of
//! a key of theirs is refused. Every section of a live turn pipeline is
//! required, read by `turn_front_end`: `[front_end]`, `[wake]`, `[[word]]`,
//! `[deciding]`, `[listening]`, `[transcription]`, `[gate]`, `[turn]`,
//! `[own_playback]`, `[[route]]`, `[bus]`, `[speech]`, `[volume]`,
//! `[turn_record]` and `[alerts]`. Any other section is refused by name,
//! and a key a reader does not understand, a `--set`'s among them. A copy
//! saved by an earlier build that lacks a key this build requires is given
//! it with `--set`; one holding a key this build no longer understands is
//! replayed with `--settings`. What the replay uses of it is what
//! `turn_front_end::build` reads and `turn_record.detail`, the detail of the
//! record it writes. Read, checked as a live run checks it, and used by
//! nothing, since a replay asks no service and opens no device:
//! `[transcription]`'s and `[speech]`'s URLs, models and voice, and
//! `[transcription]`'s `language` and `wake_phrase`, which the started line
//! states; the notices'
//! texts, of which only whether a failed wake's notice is stated reaches the
//! pipeline; `[bus]`; `[alerts]`; `turn_record.budget_bytes` and
//! `file_bytes`. No file the statement names is opened but the words'
//! heads: not the bus's token, not a certificate, not a notice's clip.
//!
//! **In order.** The command line is read, and the statement `--settings`
//! names, where it is given, so a statement given and not understood is
//! refused before the directory is looked at. The recording is selected in
//! the directory. Its turn record is selected: the files of kind `turn` of
//! the recording's run and `record_id`, from the first present, none missing
//! between two present; a run with no turn record is refused for it whether
//! or not `--settings` was given. Where no `--settings` was given, the
//! selected run's saved copy is loaded and read. The models are loaded: openWakeWord's
//! front and, for each `[[word]]` in order, the head in the file its
//! `model` names, read and checked, and Silero's graph; a path is relative
//! to the replay's working directory, and a head elsewhere is given with
//! `--set 'word[0].model="…"'`. Without `--unchecked-heads`, the heads read
//! are checked against the run's heads file,
//! `<run>-<record_id>-0000000000.heads.json`, which the recorder saves
//! beside its recording, found through `//io/run_heads` by the run and
//! `record_id` the recording's selection gives: word `i`'s name and the
//! SHA-256 of the bytes read are compared with the file's entry `i`, and the
//! paths are not, so the same head read from another directory is the
//! run's. The same in count, name and digest, the replay goes on and says
//! nothing; a file stating no word, the run having scored none, the replay
//! goes on and says so once on stderr, naming the file. Any other count,
//! name or digest, no heads file, and a heads file that cannot be read or is
//! malformed are refused, as **Exit status** states. With
//! `--unchecked-heads` the heads file is not opened and the replay scores
//! with the heads its statement names. The check is made whichever way the
//! statement was chosen and from a checkpoint as from the run's start. The
//! recording is walked. Where the replay may
//! start elsewhere than the run's start, the recording's first surviving
//! index is read, the run's checkpoint files are listed and the record's
//! checkpoints read, the start is chosen, and a chosen checkpoint's file is
//! read. The replay then builds the pipeline over the
//! recorded stream: its key, clock, spec and epoch, the pod its hello names
//! and the period its first header grants as the longest block, all the
//! recording's, and the record's `turn_tag` as the ledger's tag; the
//! statement supplies the configuration and nothing else; from a checkpoint
//! the pipeline built is restored from its state. Only once the
//! pipeline is built is `--record-out` created, so a replay that does not
//! start leaves no file, and a file that exists is refused and left as it
//! is: a file holding two records is one a replay refuses to read.
//!
//! **Lines.** Stdout carries the replay's own lines: `replay_started`,
//! `turn_replay_started` (the record replayed, its tag and the detail, and
//! from a checkpoint its frame and the checkpoint's `seq` and file),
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
//! pipeline is not saying. A replay given no `--settings` and no `--set`
//! runs under the run's own statement; one given a statement is not checked
//! against the run's, but for its words' heads. From a checkpoint, the statement, a `--set` of a key
//! the saved state fixes among it, is held to the checkpoint's state as `turn_pipeline`'s
//! **Saved state** section states: a statement that state does not take is
//! refused before `--record-out` is created, exit 2; a statement it takes
//! is judged over state the run's figures made, so a stage may refuse such
//! a state at a later call and end the replay refused there.
//!
//! **Exit status.** 0 when the replay reached the recording's end, the last
//! file's tail is `ended`, `unterminated` or `torn`, and every line of both
//! writers was written. 2, with the usage line, for a command line or a
//! statement this does not understand (a `--set` refused, and a run's saved
//! copy this build does not take, behind the copy's path, among them), no
//! `--settings` for a run with no saved copy, as every run recorded before
//! runs saved one is (naming the run and the copy's name), no heads file of
//! the run without `--unchecked-heads`, as every run recorded before runs
//! saved one is (naming the run, the file's name and `--unchecked-heads`),
//! heads that differ from those the run's heads file states without
//! `--unchecked-heads` (naming the word's index, both heads' names, paths
//! and digests, or both counts), a pipeline the
//! statement configures that the recorded stream refuses, and one that does
//! not take the chosen checkpoint's state; 2, with the reason and no usage line,
//! for a selection of the recording not understood (several runs and no
//! `--run`, no such run), as `aec_beams_replay` answers it. 1, with the
//! reason on stderr, for a word's head that cannot be read or is refused
//! (naming `word[<i>].model` and the path), graphs that will not load, a
//! run's saved copy that cannot be read or is not UTF-8 (naming its path), a
//! heads file that cannot be read or is malformed (naming its path), a
//! working directory that cannot be read to make a relative head's path
//! absolute for the check, a directory that cannot
//! be listed, a file that will not open, a turn record that cannot be
//! selected (none of the run and recording, as for a `flex_capture`
//! recording, a file missing between two present), nothing to start at (the
//! run's start gone and no usable checkpoint at or before the frame asked,
//! naming the recording's first surviving index and the earliest usable
//! checkpoint's frame), a record line that cannot be read while its
//! checkpoints are read, a replay that does not start (a record that
//! disagrees with its recording, its rate among the rest, a record without
//! the chosen checkpoint's line), a `--record-out` that exists or cannot be
//! created, and a replay
//! that is not whole (`refused`, `series_refused`, `read_failed`, a corrupt
//! tail, a failed write).
//!
//! The binary embeds openWakeWord's front, its two graphs, through
//! `//sansio/openwakeword_graphs`, which are under CC BY-NC-SA 4.0 (see
//! `//sansio/openwakeword`'s `README.md`), and reads each word's head from
//! the file its `model` names through `//io/wake_head_files`.
//!
//! **Clocks.** One replay is one recording and one turn record: one stream
//! on one clock in one epoch, as both headers state them. Every fact of the
//! stream the pipeline is built over is the recording's, its longest block
//! frames of that clock; every reading handed to the pipeline is the
//! record's. `--from-frame` and a checkpoint's frame are indices of that
//! clock in that epoch. The process reads no clock.

mod cli;

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use aec_beams_front_end::replay::ReplayEnd;
use event_lines::Lines;
use frame_log_file::RecordingWalk;
use run_heads::Checked;
use settings::Statement;
use silero_vad::SileroModel;
use turn_front_end::{Run, Settings};
use turn_lines::Checkpoint;
use turn_pipeline::Models;
use wake_head_files::Heads;
use wake_scoring_front_end::{WordArgs, model_key, model_paths, names_and_models};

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

/// The files of `words`' heads read, head `i` the file word `i`'s `model`
/// names. `Err` names the word's key and the path.
fn read_heads(words: &[WordArgs]) -> Result<Heads, String> {
    wake_head_files::read(&model_paths(words)).map_err(|e| e.keyed(model_key))
}

/// The two scorers' models: openWakeWord's front and `heads`, loaded and
/// checked; Silero's own. `Err` is the reason, naming the word's key and the
/// path where a head is refused.
fn models(heads: &Heads) -> Result<Models, String> {
    Ok(Models {
        wake: heads.models().map_err(|e| e.keyed(model_key))?.into(),
        speech: SileroModel::from_bytes(silero_vad::GRAPH)
            .map_err(|e| format!("loading the speech scorer's graph: {e}"))?,
    })
}

/// Run `run`'s heads file in `dir`, of the recording `record_id`, checked
/// against `words` scored by `heads`, word `i` by head `i`. `None` where the
/// replay goes on: the heads are the run's, or the run scored no wake word,
/// which is said on `err`. Else the exit status, its reason written on `err`:
/// [`EXIT_USAGE`] with the usage line for no heads file and for heads that
/// differ from the run's, [`EXIT_FAILED`] for a heads file that cannot be
/// read or is malformed and for a working directory that cannot be read.
fn checked_heads(
    (dir, run, record_id): (&Path, u32, &str),
    words: &[WordArgs],
    heads: &Heads,
    err: &mut impl Write,
) -> Option<u8> {
    let flag = cli::UNCHECKED_HEADS_FLAG;
    // Nothing is left to report a failed write to `err` on.
    let scoring = match run_heads::stated(&names_and_models(words), heads.sha256()) {
        Ok(scoring) => scoring,
        Err(e) => {
            let _ = writeln!(err, "{PROGRAM}: the heads: {e}");
            return Some(EXIT_FAILED);
        }
    };
    match run_heads::check(dir, run, record_id, &scoring) {
        Ok(Checked::Same) => None,
        Ok(said @ Checked::ScoredNothing { .. }) => {
            let _ = writeln!(err, "{PROGRAM}: {said}");
            None
        }
        Err(why) if why.is_refusal() => {
            let _ = writeln!(
                err,
                "{PROGRAM}: {why}: give {flag} to replay with the heads the statement names\n{}",
                cli::usage()
            );
            Some(EXIT_USAGE)
        }
        Err(why) => {
            let _ = writeln!(err, "{PROGRAM}: {why}");
            Some(EXIT_FAILED)
        }
    }
}

/// Why the run's saved settings were not read.
enum Unsaved {
    /// The run has no copy, or this build does not take the copy or a
    /// `--set` over it: a usage error.
    Usage(String),
    /// The copy could not be read or is not UTF-8.
    Failed(String),
}

/// Run `run`'s saved settings in `dir`, of the recording `record_id`, read
/// with `sets` over them as `cli::read` reads a statement. A refusal of the
/// copy is behind the copy's path.
fn saved(dir: &Path, run: u32, record_id: &str, sets: &[cli::Set]) -> Result<Settings, Unsaved> {
    let loaded = run_settings::load(dir, run, record_id)
        .map_err(|e| Unsaved::Failed(e.to_string()))?
        .ok_or_else(|| {
            let name = run_settings::Name::first(run_settings::KIND, run, record_id)
                .expect("load refuses a record_id no name is formed of");
            Unsaved::Usage(format!(
                "run {run} of {} has no saved settings ({name} is not there): give \
                 --settings <FILE>",
                dir.display()
            ))
        })?;
    let shown = loaded.path.display();
    Statement::parse(&loaded.text)
        .and_then(|statement| cli::read(statement, sets))
        .map_err(|why| Unsaved::Usage(format!("{shown}: {why}")))
}

/// Where the replay of the recording `selected`, walked by `walk`, and its
/// turn record `record` starts: `None` at the run's start, else the
/// checkpoint chosen with its saved state, as `turn_front_end::start_of`
/// chooses for `from_frame`. `Err` is the reason there is nothing to start
/// at, or a read that failed.
///
/// **Clocks.** `from_frame`, the recording's first surviving index and every
/// checkpoint's `at_frame` are frames of the recording's clock in its one
/// epoch, which the checkpoints' record shares.
fn start(
    (dir, run, record_id): (&Path, u32, &str),
    selected: &frame_log_file::Selected,
    walk: &RecordingWalk,
    record: &line_series::Selected,
    from_frame: Option<u64>,
) -> Result<Option<(Checkpoint, Vec<u8>)>, String> {
    let run_start = walk.missing_prefix().is_none() && record.first_seq == 0;
    // `start_of` starts such a replay at the run's start whatever the
    // checkpoints, so none is listed or read.
    if run_start && from_frame.is_none() {
        return Ok(None);
    }
    let first_frame =
        frame_log_file::first_frame(selected).map_err(|e| format!("the recording: {e}"))?;
    let files = state_series::list(dir, turn_front_end::CHECKPOINT_KIND, run, record_id)
        .map_err(|e| format!("the checkpoints: {e}"))?;
    let heads = turn_front_end::checkpoints(line_series::lines(record))?;
    let Some((checkpoint, found)) =
        turn_front_end::start_of(&heads, &files, run_start, first_frame, from_frame)?
    else {
        return Ok(None);
    };
    let saved = state_series::read(&found.path).map_err(|e| format!("the checkpoint: {e}"))?;
    Ok(Some((checkpoint, saved)))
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
    let dir = args.recording.as_path();
    let selected = match frame_log_file::select(&[dir.to_path_buf()], args.run) {
        Ok(selected) => selected,
        Err(e) => {
            let _ = writeln!(err, "{PROGRAM}: {e}");
            return if e.is_io() { EXIT_FAILED } else { EXIT_USAGE };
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
    // Selected before the saved copy is looked for: a run with no turn
    // record cannot be replayed whatever its settings.
    let record = match line_series::select(dir, turn_lines::RECORD_KIND, run, record_id) {
        Ok(record) => record,
        Err(e) => {
            let _ = writeln!(err, "{PROGRAM}: the turn record: {e}");
            return EXIT_FAILED;
        }
    };
    let settings = match args.statement {
        cli::Chosen::Given(settings) => *settings,
        cli::Chosen::Saved(sets) => match saved(dir, run, record_id, &sets) {
            Ok(settings) => settings,
            Err(Unsaved::Usage(why)) => {
                let _ = writeln!(err, "{PROGRAM}: {why}\n{}", cli::usage());
                return EXIT_USAGE;
            }
            Err(Unsaved::Failed(why)) => {
                let _ = writeln!(err, "{PROGRAM}: {why}");
                return EXIT_FAILED;
            }
        },
    };
    let words = &settings.wake.words;
    let heads = match read_heads(words) {
        Ok(heads) => heads,
        Err(why) => {
            let _ = writeln!(err, "{PROGRAM}: {why}");
            return EXIT_FAILED;
        }
    };
    let models = match models(&heads) {
        Ok(models) => models,
        Err(why) => {
            let _ = writeln!(err, "{PROGRAM}: {why}");
            return EXIT_FAILED;
        }
    };
    let at = (dir, run, record_id);
    if !args.unchecked_heads
        && let Some(code) = checked_heads(at, words, &heads, err)
    {
        return code;
    }
    let walk = match frame_log_file::walk_recording(&selected) {
        Ok(walk) => walk,
        Err(e) => {
            let _ = writeln!(err, "{PROGRAM}: {e}");
            return EXIT_FAILED;
        }
    };
    let (from, resume) = match start(at, &selected, &walk, &record, args.from_frame) {
        Ok(start) => start.unzip(),
        Err(why) => {
            let _ = writeln!(err, "{PROGRAM}: {why}");
            return EXIT_FAILED;
        }
    };

    let settings = &settings;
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
        from.as_ref(),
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
                    resume: resume.as_deref(),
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
