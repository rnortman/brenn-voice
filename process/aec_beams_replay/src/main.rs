//! `aec_beams_replay`: replay a recording `flex_capture` made through the
//! front end `aec_beams_pipeline` runs, writing the messages it gives as the
//! live front end wrote them.
//!
//! ```text
//! aec_beams_replay --settings <FILE> [--run <N>] [--unchecked-heads] <dir | log...>
//! ```
//!
//! The statement `--settings` names holds `[front_end]` and
//! `[front_end_lines]`, `aec_beams_front_end`'s, both required, and the wake
//! scoring's sections, `wake_scoring_front_end`'s, optional; any other
//! section is refused (`settings.example.toml` beside the process is a whole
//! one). With `[wake]` and its one `[[word]]` every beam is scored for the
//! wake word and claims it, and microphone `wake.mic` of the captured
//! microphones is scored and never claims. With `[deciding]` as well the
//! beams' claims are decided by a wake policy into requests, and each
//! request is ruled on by the arbiter for source `deciding.source`. With
//! `[listening]` too each granted address opens a window on the granted
//! beam, the speech scorer reads that beam from the beams' ring, and
//! utterance capture says what was heard in it. With `[transcription]` too
//! each settled utterance's beam is read back from the beams' ring, sent to
//! the speech-to-text service at `transcription.url` for model
//! `transcription.model` through `http_transcriber`, with
//! `transcription.language` where stated, the phrase of the wake word that
//! opened the utterance as `transcription.wake_phrase` says, and its ported
//! budgets (2 s to connect, 15 s in all), and the transcript or the
//! failure is passed through the transcript gate. A URL the transcriber
//! refuses (one that does not parse, has a query or a fragment, or is not
//! `http`) or a model it refuses is a usage error, before anything is
//! replayed. Such a replay makes requests of the service it names, waits for
//! each, and is as repeatable as that service: two replays agree on the
//! transcribing lines only as far as the service answered alike. Without the
//! wake sections the replay scores nothing and loads no graph, but the
//! binary links ONNX Runtime either way, so it starts only where
//! `libonnxruntime.so.1` is found through its runfiles and a C++ runtime is
//! installed. The recording is a directory's only run, or its run `N`; one
//! file of any name; or several files of one run in any order.
//! `front_end_lines.out` is opened for appending and created if absent, as
//! `flex_capture` opens it: a comparison with a live run uses a fresh file.
//!
//! The binary embeds openWakeWord's front, its two graphs, through
//! `//sansio/openwakeword_graphs`, which are under CC BY-NC-SA 4.0 (see
//! `//sansio/openwakeword`'s `README.md`), and scores each `[[word]]` with
//! the front and the head in the file its `model` names, read and checked
//! through `//io/wake_head_files` before any recording is opened.
//!
//! **The run's heads.** With the wake sections and without
//! `--unchecked-heads`, once the recording is selected and before it is
//! walked, the heads read are checked against the run's heads file,
//! `<run>-<record_id>-0000000000.heads.json`, which `flex_capture` saves
//! beside its recording, found through `//io/run_heads` in the directory of
//! the selection's first file by the run and `record_id` the selection
//! gives: word `i`'s name and the SHA-256 of the bytes read are compared
//! with the file's entry `i`, and the paths are not, so the same head read
//! from another directory is the run's. The same in count, name and digest,
//! the replay goes on and says nothing; a file stating no word, the run
//! having scored none, the replay goes on and says so once on stderr,
//! naming the file. Any other count, name or digest, no heads file, one file
//! whose name is no series name and so states no run, and a heads file that
//! cannot be read or is malformed are refused, as **Exit status** states.
//! With `--unchecked-heads` the heads file is not opened and the replay
//! scores with the heads its statement names. Without the wake sections
//! nothing is checked and `--unchecked-heads` changes nothing.
//!
//! **Wake lines.** With the wake sections, `wake_scoring_started` follows
//! `front_end_started` on stdout, and `front_end_lines.out` carries
//! `wake_score`, `wake_claim`, `wake_crossing`, `wake_clipped` and
//! `wake_reset` among the front end's lines, in the order they were said:
//! each `front_end_discontinuity` is followed by one `wake_reset` per
//! scored stream over its span. With `[deciding]`,
//! `wake_deciding_started` follows `wake_scoring_started`, and the lines
//! file carries `wake_request`, `wake_dropped`, `wake_grant` and
//! `wake_refusal` among the rest. With `[listening]`,
//! `listening_started` follows `wake_deciding_started`, and the lines file
//! carries `speech_probability`, `speech_clipped`, `listen_opened`,
//! `speech_onset`, `listen_held`, `utterance`, `utterance_withdrawn`,
//! `utterance_settled` and `listen_closed` among the rest; the retention
//! must then reach back as far as the listening reads. With
//! `[transcription]`, `transcribing_started` follows
//! `listening_started`, and the lines file carries `utterance_unread`,
//! `transcript`, `transcript_failed` and `transcript_gate` among the rest:
//! each follows its utterance's `utterance_settled`. An utterance is read
//! back when it is settled, about 21 000 frames after its speech ended, so a
//! run that transcribes needs a `front_end.retain_frames` of the longest
//! utterance to be read plus about 21 000 frames; one the ring no longer
//! holds whole is `utterance_unread` and the replay goes on. `[deciding]` bounds
//! `front_end.retain_frames` from above, by the refusal of a retention under
//! which the wake policy could hold more claims pending than it takes: with
//! five beams and `deciding.saying_frames = 9600` that is 442 400,
//! and an utterance longer than about 26 s is then `utterance_unread`
//! whatever the retention. Where the replay reaches the recording's end, or
//! a file it cannot read further, the consumer is finished, and a settled
//! utterance still waiting is read then: every `utterance_settled` is
//! followed by exactly one of `transcript`, `transcript_failed` and
//! `utterance_unread`. Where the replay ends refused, the lines end there
//! and a settled utterance may be left without one. An `utterance` that no
//! `utterance_settled` follows was not settled when the recording ended, and
//! nothing more is said of it. `front_end_lines.detail` governs observation
//! lines only; wake lines are always written. A claim's level is read from
//! the beams' ring, so `front_end.retain_frames` must be at least the stages' lags
//! plus the wake heads' reach back (31 840 frames for heads of sixteen) plus the frames of the longest block
//! handed: a retention that takes no block is refused as a usage error, and
//! a block too long for the retention ends the replay as refused. The
//! front end's lines do not depend on the retention or on the wake sections.
//!
//! **Output.** The front end's per-frame lines go to `front_end_lines.out`:
//! `front_end_observation` (with `messages`), `front_end_depth` and
//! `front_end_discontinuity`, written by the live consumer through the same
//! functions, and nothing else but the wake lines below. Stdout carries the
//! replay's own lines: `replay_started` (the run, its files, its timebase, a
//! missing prefix), `front_end_started` (the live line without
//! `queue_blocks`), `wake_scoring_started` with `[wake]`,
//! `wake_deciding_started` with `[deciding]`, `listening_started` with
//! `[listening]`, `transcribing_started` with `[transcription]`, a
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
//!   have been handed them, and was handed one drop per block where the
//!   recording states one loss, each `dropped_by_recorder` in the replay: a
//!   `replay_limit` states where the replay differs from there on.
//! - *The recording is of capture schema 1 or 2*, which states that the live
//!   front end dropped a block and not why. Each such drop's discontinuity
//!   says `dropped_cause_not_recorded` where the live run's said its cause.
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
//!   drop after the first surviving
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
//! writes, a word's head that cannot be read or is refused (naming
//! `word[<i>].model` and the path), graphs that will not load, a heads file
//! that cannot be read or is malformed (naming its path), a working
//! directory that cannot be read where a word's `model` is relative, and a
//! replay that stopped short
//! (`refused`, a wake scoring failure among them, `series_refused`,
//! `read_failed`) or reached a corrupt record. A failed write is noted on
//! stderr as `aec_beams_replay: stdout: …` or
//! `aec_beams_replay: front_end_lines.out: …`, naming the writer whose
//! lines stop there. 2 for a command line, a statement or a
//! selection of files this does not understand, for a transcriber
//! `[transcription]` does not build, for a front end the
//! pipeline refuses over the recorded stream, for a wake configuration
//! the scoring or the policy refuses over it, and, with the wake sections
//! and without `--unchecked-heads`, for a recording with no heads file
//! (naming the run and the file), heads that differ from the ones it states
//! (naming the word, both paths and both digests) and one file whose name
//! states no run, each with the usage line. A transcription that failed is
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
use std::path::Path;
use std::process::ExitCode;

use aec_beams_front_end::replay::{ReplayEnd, replay, replay_with};
use event_lines::Lines;
use frame_log_file::Selected;
use http_transcriber::{Budgets, HttpTranscriber, Params};
use run_heads::Checked;
use wake_head_files::Heads;
use wake_scoring_front_end::{Transcribing, WordArgs, model_key, model_paths, names_and_models};
use wake_scoring_pipeline::Models;

/// The files of `words`' heads read, head `i` the file word `i`'s `model`
/// names: read only with the wake sections. `Err` names the word's key and
/// the path.
fn read_heads(words: &[WordArgs]) -> Result<Heads, String> {
    wake_head_files::read(&model_paths(words)).map_err(|e| e.keyed(model_key))
}

/// openWakeWord's front and `heads`, loaded and checked. `Err` is the
/// reason, naming the word's key and the path where a head is refused.
fn wake_models(heads: &Heads) -> Result<Models, String> {
    heads
        .models()
        .map(Models::from)
        .map_err(|e| e.keyed(model_key))
}

/// The heads file of the run `selected` is of, beside its first file,
/// checked against `words` scored by `heads`, word `i` by head `i`. `None`
/// where the replay goes on: the heads are the run's, or the run scored no
/// wake word, which is said on `err`. Else the exit status, its reason
/// written on `err`: [`EXIT_USAGE`] with the usage line for a selection
/// whose name states no run, no heads file and heads that differ from the
/// run's, [`EXIT_FAILED`] for a heads file that cannot be read or is
/// malformed and for a working directory that cannot be read.
fn checked_heads(
    selected: &Selected,
    words: &[WordArgs],
    heads: &Heads,
    err: &mut impl Write,
) -> Option<u8> {
    let flag = cli::UNCHECKED_HEADS_FLAG;
    // Nothing is left to report a failed write to `err` on.
    let first = &selected.files[0];
    let Some((run, record_id)) = selected.selection.run() else {
        let _ = writeln!(
            err,
            "{PROGRAM}: {}: the file's name states no run, so no statement of the run's heads \
             is found: give {flag} to replay with the heads the statement names\n{}",
            first.display(),
            cli::usage()
        );
        return Some(EXIT_USAGE);
    };
    let dir = match first.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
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

const PROGRAM: &str = "aec_beams_replay";
/// The names the two writers of lines give in a note of a failed write.
const OUT_LINES: &str = "aec_beams_replay: stdout";
const FRONT_LINES: &str = "aec_beams_replay: front_end_lines.out";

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
            language: transcribe.language.clone(),
            phrase_as: transcribe.wake_phrase,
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
        Some(wake) => match read_heads(&wake.scoring.words)
            .and_then(|heads| wake_models(&heads).map(|models| (heads, models)))
        {
            Ok((heads, models)) => Some((wake, heads, models)),
            Err(why) => {
                let _ = writeln!(err, "{PROGRAM}: {why}");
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
    let wake = match wake {
        None => None,
        Some((wake, heads, models)) => {
            if !args.unchecked_heads
                && let Some(code) = checked_heads(&selected, &wake.scoring.words, &heads, err)
            {
                return code;
            }
            Some((wake, models))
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
        Some((wake, models)) => replay_with(walk, &mut out, None, |recorded| {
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
