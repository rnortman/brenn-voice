//! `flex_assistant`: a voice assistant on a reSpeaker Flex. It owns the card
//! as `flex_capture` does, records every channel, runs the turn pipeline
//! behind the capture, serves the pipeline's requests (a transcript, a
//! subscribe, a publish, speech to be said) on threads the capture never
//! waits for, plays the replies through the card, and writes the turn's
//! record beside the recording.
//!
//! ```text
//! flex_assistant --settings <FILE>
//! ```
//!
//! `<FILE>` is a TOML statement of the run's settings, read once at start;
//! `settings.example.toml` beside the process is a whole one. Every section
//! is required, and a section or a key not read here is refused. `[card]`,
//! `[recording]` and `[relay]` are `flex_card`'s and mean what they mean to
//! `flex_capture`, `card.playback_mixer` required here; `[front_end]` is
//! `aec_beams_front_end`'s; `[wake]`, `[[word]]`, `[deciding]`,
//! `[listening]` and `[transcription]` are `wake_scoring_front_end`'s; the
//! rest are `turn_front_end`'s.
//!
//! In order: the statement is read; openWakeWord's graphs and Silero's
//! are loaded; the transcriber and the synthesiser are built, which opens
//! nothing; the pipeline is built once from the configuration and dropped,
//! so every refusal of the configuration is found before anything is
//! opened; the bus's token and certificate files are read and the bus
//! attached, waiting at most `bus.first_attach_ms`. Then the card's
//! session, as `flex_card` runs it, with the card's playback mixer set to
//! `card.playback_mixer` and read back (`playback_mixer_set`, or
//! `playback_failed` with reason `mixer`) and the card's playback device
//! opened after it at two channels and `card.rate_hz`; the mixer is not put back
//! at exit. Once the recording's series is open the
//! pipeline is built again under the run's tag, the first eight digits of
//! the recording's `record_id`; the turn record is opened in the
//! recording's directory, `<run>-<record_id>-<seq>.turn.jsonl` under
//! `turn_record.budget_bytes`; the checkpoints' series is opened beside it,
//! `<run>-<record_id>-<seq>.turn.state` under
//! `turn_record.checkpoint_budget_bytes`, deleting any temporary file an
//! earlier run left, and its writer started with a buffer of a checkpoint's
//! room; the text of the file `--settings` named, as it was read, is saved
//! beside them as the run's settings, `<run>-<record_id>-0000000000.settings.toml`,
//! through `//io/run_settings`, which deletes every earlier run's copy whose
//! run has no recording file left in the directory; the heads the run scores
//! with are saved after it, `<run>-<record_id>-0000000000.heads.json`
//! through `//io/run_heads`: for each word in order its `name`, its `model`
//! as stated, the path the head was read from made absolute against the
//! working directory, and the SHA-256 of the bytes read, the same read the
//! models are built from and `turn_pipeline_started` states; that save
//! likewise deletes every earlier run's heads file whose run has no
//! recording file left; the workers are started; and the record's header is
//! written. Neither the copy, the heads file nor a deletion of either has a
//! line: their names follow from `capture_started`'s `record_id` and `file`,
//! and each goes at the first start after the `capture_pruned` lines have
//! named every recording file of its run. A run that cannot save its copy or
//! its heads does not start. Every
//! `turn_record.checkpoint_every_frames` of the capture's clock the
//! pipeline's whole state is saved there, its `turn_checkpoint` line in the
//! record, so that a replay can start at it. The process holds its retained
//! frames twice for as long as it runs: the rings, and the buffer it saves
//! into. A directory that already holds a turn record of this
//! or a later run, and anything else refused there, is `capture_failed`,
//! reason `open`, before the capture starts. After the session every
//! deletion not yet written, those of the pipeline's finish among them, is
//! written as `turn_record_pruned`, and the attachment is closed.
//!
//! **Alerts.** Once the bus is attached, the process's troubles are raised
//! as operator alerts on the attachment, on a thread of their own, as
//! `//sansio/alert_policy` decides: a transcription or a synthesis that
//! failed, the bus lost and attached again, the front end's drops and the
//! capture's gaps, each told by the capture's thread at the end of an
//! interval, stdout found lost at a step, a reply that underran, a
//! checkpoint not written, the chip's state not read at the start, a
//! publish to the brain that failed, a subscription not held and a channel
//! the bus named that no route holds, and every ending on a failure, one alert for each failure the
//! session ended on: the bus ended for good, the pipeline's thread ended or
//! was given up, the playback stream died or the playback refused at the
//! start, `capture_failed` and `routing_refused` with their reasons, the
//! routing not put back, a thread that panicked, with its name, place and
//! message, or else the exit status. A service's kind of trouble is
//! alerted again no sooner than `alerts.repeat_after_ms` after its last
//! alert, the brain's three sharing one hold-down; the front end's drops,
//! the capture's gaps, stdout lost, an underrun, a checkpoint not written
//! and the chip's state not read once a run. The
//! origin each alert's body names is `flex_assistant, pod
//! <recording.pod_id>`. What became of each trouble is a line on stdout,
//! `alert_handed_off`, `alert_not_handed_off` or `alert_not_raised`,
//! written on the capture's thread and once more after the session, when
//! every trouble still queued has been taken and before the attachment is
//! closed. Nothing is raised before the bus is attached, so a bus that never
//! attaches and graphs that do not load are alerted to nobody: each return
//! before the session is `assistant_not_started` on stdout, with its reason
//! (`usage`, `head`, `models`, `bus` or `stopped`), the refusal's text and
//! the exit status; and an alert
//! raised after the bus has ended for good is received by nobody, which its
//! line states.
//!
//! The pipeline runs behind the capture on the relay's thread and writes
//! every message it says to the turn record; the transcriber and the
//! synthesiser each answer on a thread of their own, the bus's reader and
//! each bus call likewise. On the capture's thread, after each turn: the
//! bus's end checked, the turn record's deletions written as
//! `turn_record_pruned`, then one step of the reply player, which plays
//! each synthesised reply through the card at the gain the volume state
//! resolved for it: the standing volume, `volume.db` at start, or the
//! reply's own `<volume db>`, inside `volume.min_db` to `volume.max_db`,
//! each stated on the record's `turn_gain`. Lines on
//! stdout: the capture's, the routing's, the playback's, `front_end_dropped`,
//! `front_end_failed` and `front_end_stopped`, `turn_pipeline_started`, `turn_record_pruned`,
//! `turn_checkpoint_written`, `turn_checkpoint_pruned`,
//! `turn_checkpoint_failed`, `assistant_not_started`, `assistant_stopping`,
//! `alert_handed_off`, `alert_not_handed_off` and `alert_not_raised`; and,
//! on lines of their own, `assistant_panicked`, written by the panic's hook,
//! and `routing_restore_failed` for a routing the routing's guard could not
//! put back while a panic unwound the capture's thread. Prose on stderr: the
//! usage after a command line, a statement or a configuration not
//! understood, a state the chip would not give, and a panic's message.
//!
//! **Panics.** `main` installs `//io/panic_flag`'s hook before anything
//! else, so a panic on any thread is `assistant_panicked` on stdout, its
//! thread's name, place and message, then its message on stderr, and then
//! raises a flag that keeps the first panic. The capture's thread reads it at
//! each turn, before the bus's end: once it is raised, `assistant_stopping`
//! with reason `thread_panicked`, and the capture stops as for any halt.
//! After the session, a flag raised is the alert `stopping: a thread
//! panicked`, its body the first panic's. A run in which
//! a thread panicked never exits 0. A panic of the pipeline's thread ends
//! the run by `front_end_failed` as well, and the run reports it by
//! whichever of the two lines it finds first.
//!
//! Exit status 0 after a stop signal (SIGINT, SIGTERM, SIGHUP) with the
//! pipeline's finish clean, the routing put back and no thread panicked,
//! and after a stop signal during the wait for the bus's first attachment,
//! when nothing has been opened. 1 after
//! `capture_failed` or `playback_failed`, after the pipeline's thread
//! ended (a pipeline error, a worker's thread found ended, a turn record
//! that cannot be written: `front_end_failed`), after no block was taken
//! for the pipeline for `relay.stall_frames` frames of the capture, because
//! it was blocked or did not keep up, and it was given up, its thread left
//! to itself (`front_end_failed`, then `front_end_stopped`
//! with the end `stalled`), after the bus attachment
//! ended for good (`assistant_stopping`, reason `bus_ended`), after a
//! thread panicked (`assistant_stopping`, reason `thread_panicked`), after a
//! finish that failed, when the routing was not put back, when a word's head
//! cannot be read or is refused or the graphs would not load, and when the
//! bus would not attach in time; each of these
//! once the session has begun stops the capture and ends its recording. 2
//! for a command line or a statement it does not understand, a
//! configuration the pipeline or a client refuses, a
//! `turn_record.checkpoint_budget_bytes` below twice a checkpoint's room
//! (the pipeline's retained frames at four bytes a sample, and 16 MiB), or
//! a `turn_record.checkpoint_every_frames` whose frames are more than
//! `recording.budget_bytes` holds at the card's bytes a frame, before
//! anything is opened. 101 after a panic of the main thread, or of the
//! alerts' thread, found where it is joined at the end, after the capture
//! has stopped.
//!
//! The binary embeds openWakeWord's front, its two graphs, through
//! `//sansio/openwakeword_graphs`, which are under CC BY-NC-SA 4.0 (see
//! `//sansio/openwakeword`'s `README.md`), and scores each `[[word]]` with
//! the front and the head in the file its `model` names, read and checked
//! straight after the statement is read, before anything is opened; a head
//! that cannot be read or is refused is exit 1, naming `word[<i>].model`
//! and the path. The `turn_pipeline_started` line states each head's path
//! and the SHA-256 of its file as read, and the heads file beside the
//! recording states the same. It links ONNX
//! Runtime, so it starts only where `libonnxruntime.so.1` is found by a run
//! path into its runfiles and a C++ runtime is installed. The README's
//! "Running it unattended" states what to copy for it to start elsewhere.
//!
//! **Clocks.** The process is glue for one capture stream on one clock in
//! one epoch per start, `recording.clock_id` at `card.rate_hz`; the pipeline it runs holds
//! the table. The epoch is minted by `flex_card` directly before the PCM is
//! opened. The pipeline's `now` is this host's `CLOCK_MONOTONIC`, in the
//! boot the record's header names, from the origin the header states, read
//! through `//io/alsa_pcm`. A reply's frames are on the playback device's
//! clock, which nothing numbers; the turn hears of them only through the
//! captured reference channel, on the capture's clock. Nothing here compares
//! a reading with a frame index.

#[cfg(test)]
mod assist_tests;
mod cli;
#[cfg(test)]
mod main_tests;

use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use alert_bus::{Alerter, Outcome};
use alert_policy::{Policy, Rules, Trouble};
use alsa_pcm::{PROC, PlaybackSpec, clock_pair};
use audio_input::ClockPair;
use audio_output::FramesOut;
use brenn_stage::{ClockId, ClockSpec, EpochId, StreamKey};
use bus_attachment::{AttachFailure, Attachment};
use capture_lines::CaptureLines;
use event_lines::{Lines, note};
use flex_card::{Announce, Beside, CardArgs, Ended, Failure, Front, Halt, OnEnd, Running, Session};
use frame_log::Timebase;
use http_synthesiser::{HttpSynthesiser, Params as SynthParams};
use http_transcriber::{Budgets as HttpBudgets, HttpTranscriber, Params as TranscribeParams};
use line_series::{LineSeries, Name};
use panic_flag::{Flag, Panic};
use playback_lines::Device;
use silero_vad::SileroModel;
use state_series::StateSeries;
use synthesis::Synthesiser;
use transcript::Transcriber;
use turn_front_end::{
    CHECKPOINT_KIND, CheckpointEvent, Checkpointer, Live, Replies, Run, Services, Settings,
    Workers, checkpoint_pruned, checkpoint_room, serve,
};
use turn_lines::{NotStarted, RECORD_KIND, Started, Stopping};
use turn_pipeline::Models;
use wake_head_files::Heads;
use wake_scoring_front_end::{WordArgs, model_key, model_paths, names_and_models};
use xvf_routing::NotRestored;

use cli::Args;

const PROGRAM: &str = "flex_assistant";

/// Exit status for a command line or a statement not understood or a
/// configuration refused.
const USAGE_ERROR: u8 = 2;

/// The tag the configuration is checked under, before the run's own is
/// known: a turn token of the length the run's has.
const CHECK_TAG: &str = "00000000";

/// How many characters of the recording's `record_id` make the run's tag.
const TAG_CHARS: usize = 8;

/// The card's playback device's channels, for every reply.
const PLAYBACK_CHANNELS: u32 = 2;

/// What a stream end says after the bus attachment ended for good.
const AFTER_BUS_ENDED: &str = "the bus ended";

/// What a stream end says after the playback stream died.
const AFTER_PLAYBACK_FAILED: &str = "playback failed";

/// What a stream end says after a thread panicked.
const AFTER_PANIC: &str = "a thread panicked";

fn main() -> ExitCode {
    let panicked = panic_flag::install(panicked_line);
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    ExitCode::from(main_with(
        &args,
        std::io::stdout(),
        Path::new(PROC),
        panicked,
        stop_signal::install,
    ))
}

/// A panic, as `assistant_panicked` on stdout, on lines of its own, since
/// the panic's hook calls it on the panicking thread.
fn panicked_line(panic: &Panic) {
    turn_lines::assistant_panicked(
        &mut Lines::new(PROGRAM, std::io::stdout()),
        panic.thread.as_deref(),
        panic.location.as_deref(),
        panic.message.as_deref(),
    );
}

/// The whole process: `args` without the program name, event lines on `out`,
/// the host's boot identity read under `proc_root`, `panicked` raised once a
/// thread of the process panics, and
/// `stop` the stop flag, called once the statement is checked and before the
/// bus is attached. Every return before the session is an
/// `assistant_not_started` line. Returns the exit status.
fn main_with<W: Write>(
    args: &[OsString],
    out: W,
    proc_root: &Path,
    panicked: &Flag,
    stop: fn() -> &'static AtomicBool,
) -> u8 {
    let mut out = Lines::new(PROGRAM, out);
    let args = match cli::parse(args) {
        Ok(args) => args,
        Err(why) => return usage_error(&mut out, &why),
    };
    let heads = match read_heads(&args.settings.wake.words) {
        Ok(heads) => heads,
        Err(why) => return not_started(&mut out, NotStarted::Head, &why, flex_card::FAILED),
    };
    let checked = match models(&heads) {
        Ok(models) => models,
        Err((refused, why)) => return not_started(&mut out, refused, &why, flex_card::FAILED),
    };
    let clients = match Clients::new(&args) {
        Ok(clients) => clients,
        Err(why) => return usage_error(&mut out, &why),
    };
    if let Err(why) = check(&args, checked) {
        return usage_error(&mut out, &why);
    }
    let stop = stop();
    let attachment = match attach(&args.settings, stop) {
        Ok(attachment) => Arc::new(attachment),
        Err(Unattached::Stopped) => {
            let why = format!("stopped while attaching to {}", args.settings.bus.url);
            return not_started(&mut out, NotStarted::Stopped, &why, flex_card::STOPPED);
        }
        Err(Unattached::Failed(why)) => {
            return not_started(&mut out, NotStarted::Bus, &why, flex_card::FAILED);
        }
    };
    let (alerting, outcomes) = alerting(&attachment, &args);
    let troubles = alerting.troubles.clone();
    let (deleting, pruned) = mpsc::channel();
    let (checkpointing, checkpoints) = mpsc::channel();
    let mut lines = CaptureLines::new(out);
    let session = Session {
        args: &args.card,
        program: PROGRAM,
        proc_root,
        stop,
        playback: Some(PlaybackSpec {
            rate_hz: args.card.rate_hz,
            channels: PLAYBACK_CHANNELS,
        }),
        unrestored,
    };
    let waiting = Waiting {
        pruned: &pruned,
        outcomes: &outcomes,
        checkpoints: &checkpoints,
    };
    let after = After {
        waiting,
        attachment: &attachment,
        alerting,
        panicked,
    };
    served(&mut lines, after, |lines| {
        flex_card::session(&session, lines, |opening| {
            let playback = opening
                .playback
                .ok_or("the card's playback device was not opened")?;
            let device = Device::from(playback.opened());
            if let Some(detail) = opening.device_state.and_then(flex_card::state_not_read) {
                let _ = troubles.send(Trouble::ChipStateNotRead { detail });
            }
            let models = models(&heads).map_err(|(_, why)| why)?;
            let record = open_record(
                opening.dir,
                opening.run,
                opening.record_id,
                &args.settings,
                deleting,
            )?;
            let checkpoints = open_checkpoints(
                opening.dir,
                opening.run,
                opening.record_id,
                &args.settings,
                checkpointing,
            )?;
            save_settings(opening.dir, opening.run, opening.record_id, &args.statement)?;
            save_heads(
                opening.dir,
                opening.run,
                opening.record_id,
                &args.settings.wake.words,
                &heads,
            )?;
            let facts = Facts {
                epoch: opening.epoch,
                timebase: opening.timebase,
                record_id: opening.record_id,
            };
            assist(
                &args,
                &facts,
                models,
                heads.sha256(),
                clients,
                Arc::clone(&attachment),
                playback,
                device,
                record,
                checkpoints,
                troubles,
                waiting,
                panicked,
            )
        })
    })
}

/// Where a run's checkpoints go: the series in the recording's directory,
/// where what becomes of each is sent, and the first's name.
struct Checkpoints {
    series: StateSeries,
    events: Sender<CheckpointEvent>,
    first: state_series::Name,
}

/// The alerts' thread and the process's own sender of troubles to it.
struct Alerting {
    alerter: Alerter,
    troubles: Sender<Trouble>,
}

/// The alerts' thread over `attachment`, its policy's origin the program
/// and `recording.pod_id`, its hold-down `alerts.repeat_after_ms`, each
/// alert within [`alert_bus::BUDGET`]; and where each outcome is sent.
fn alerting(attachment: &Arc<Attachment>, args: &Args) -> (Alerting, Receiver<Outcome>) {
    let policy = Policy::new(Rules {
        origin: format!("{PROGRAM}, pod {}", args.card.record.pod_id),
        repeat_after: args.settings.alerts.repeat_after,
    })
    .expect("the origin names the program");
    let (told, outcomes) = mpsc::channel();
    let (alerter, troubles) = alert_bus::start(
        Arc::clone(attachment),
        policy,
        alert_bus::BUDGET,
        move |outcome| {
            // The process reads the channel for the last time after the
            // thread is joined, so no outcome is sent after it.
            let _ = told.send(outcome);
        },
    );
    (Alerting { alerter, troubles }, outcomes)
}

/// What the process does after the capture: the troubles of its ending
/// sent through `alerting`, what is still `waiting` written, and
/// `attachment` closed. `panicked` is raised once a thread has panicked.
struct After<'a> {
    waiting: Waiting<'a>,
    attachment: &'a Attachment,
    alerting: Alerting,
    panicked: &'a Flag,
}

/// `capture` run on `lines`, and the exit status of how it ended made
/// [`flex_card::FAILED`] where it is 0 and a thread has panicked by the
/// time it returns; then `Panicked`, the first panic, where a thread has
/// panicked by then; then one trouble sent for each failure it ended on, in
/// order ([`trouble_of`]), and `Stopped` where the exit status is not zero,
/// which the policy drops after any of them; every outcome, deletion and
/// checkpoint's event still waiting written, a checkpoint not written sent
/// as its trouble; the alerts' thread finished, raising what is queued;
/// every outcome still waiting written; then the attachment closed, and the
/// flag read once more. Returns that exit status, 0 made
/// [`flex_card::FAILED`] where a thread panicked by the end of the close; a
/// panic after the first read is not alerted. The pipeline's finish runs
/// after the capture's `Beside` has stopped, so a deletion made by a roll
/// during the finish, and a checkpoint the finish failed to write, are found
/// here alone. An alert handed off is written to the bus
/// before the close: the attachment takes its commands in order.
fn served<W: Write>(
    lines: &mut CaptureLines<W>,
    after: After<'_>,
    capture: impl FnOnce(&mut CaptureLines<W>) -> Ended,
) -> u8 {
    let ended = capture(lines);
    let After {
        waiting,
        attachment,
        alerting: Alerting { alerter, troubles },
        panicked,
    } = after;
    let status = panicked_from_zero(ended.status(), panicked);
    if let Some(panic) = panicked.first() {
        let _ = troubles.send(Trouble::Panicked {
            thread: panic.thread.clone(),
            location: panic.location.clone(),
            message: panic.message.clone(),
        });
    }
    for trouble in ended.failures.iter().filter_map(trouble_of) {
        let _ = troubles.send(trouble);
    }
    if status != 0 {
        let _ = troubles.send(Trouble::Stopped { status });
    }
    waiting.write(lines.lines(), &troubles);
    drop(troubles);
    alerter.finish();
    write_outcomes(waiting.outcomes, lines.lines());
    attachment.close();
    panicked_from_zero(status, panicked)
}

/// The trouble a failure the session ended on is, its reason's name and its
/// detail the line's. A halt is none: the party that halted sent its own.
fn trouble_of(failure: &Failure) -> Option<Trouble> {
    Some(match failure {
        Failure::Capture { reason, detail } => Trouble::CaptureFailed {
            reason: reason.name().to_owned(),
            detail: detail.clone(),
        },
        Failure::Routing { reason, detail } => Trouble::RoutingRefused {
            reason: reason.name().to_owned(),
            detail: detail.clone(),
        },
        Failure::Playback { reason, detail } => Trouble::PlaybackRefused {
            reason: reason.name().to_owned(),
            detail: detail.clone(),
        },
        Failure::FrontEnd {
            stalled: true,
            detail,
        } => Trouble::FrontEndGivenUp {
            detail: detail.clone(),
        },
        Failure::FrontEnd {
            stalled: false,
            detail,
        } => Trouble::PipelineEnded {
            detail: detail.clone(),
        },
        Failure::RoutingNotRestored { detail } => Trouble::RoutingNotRestored {
            detail: detail.clone(),
        },
        Failure::Halted { .. } => return None,
    })
}

/// `status`, made [`flex_card::FAILED`] where it is 0 and `panicked` is
/// raised.
fn panicked_from_zero(status: u8, panicked: &Flag) -> u8 {
    if status == flex_card::STOPPED && panicked.raised() {
        flex_card::FAILED
    } else {
        status
    }
}

/// `assistant_not_started` with reason `usage` and `why` on `lines`, then
/// `why` and the usage on stderr, for a person at a terminal; the exit
/// status [`USAGE_ERROR`].
fn usage_error<W: Write>(lines: &mut Lines<W>, why: &str) -> u8 {
    not_started(lines, NotStarted::Usage, why, USAGE_ERROR);
    note(PROGRAM, format_args!("{why}\n{}", cli::usage()));
    USAGE_ERROR
}

/// `assistant_not_started` on `lines` for `reason`, `why` and `status`;
/// returns `status`.
fn not_started<W: Write>(lines: &mut Lines<W>, reason: NotStarted, why: &str, status: u8) -> u8 {
    turn_lines::assistant_not_started(lines, reason, why, status);
    status
}

/// The files of `words`' heads read, head `i` the file word `i`'s `model`
/// names. `Err` names the word's key and the path.
fn read_heads(words: &[WordArgs]) -> Result<Heads, String> {
    wake_head_files::read(&model_paths(words)).map_err(|e| e.keyed(model_key))
}

/// The two scorers' models: openWakeWord's front and `heads`, loaded and
/// checked; Silero's own. `Err` is what was refused, [`NotStarted::Head`]
/// with the word's key for a head and [`NotStarted::Models`] for a graph
/// the binary embeds, and the reason.
fn models(heads: &Heads) -> Result<Models, (NotStarted, String)> {
    let wake = match heads.models() {
        Ok(wake) => wake.into(),
        Err(e) => {
            let refused = match e.index() {
                Some(_) => NotStarted::Head,
                None => NotStarted::Models,
            };
            return Err((refused, e.keyed(model_key)));
        }
    };
    Ok(Models {
        wake,
        speech: SileroModel::from_bytes(silero_vad::GRAPH).map_err(|e| {
            (
                NotStarted::Models,
                format!("loading the speech scorer's graph: {e}"),
            )
        })?,
    })
}

/// The two services' clients, built and not yet used.
struct Clients {
    transcriber: Box<dyn Transcriber + Send>,
    synthesiser: Box<dyn Synthesiser + Send>,
}

impl Clients {
    /// The transcriber and the synthesiser `args` describe, the synthesiser
    /// asking for one channel at `card.rate_hz`. Nothing is dialled. `Err` is a
    /// usage error's text.
    fn new(args: &Args) -> Result<Clients, String> {
        let settings = &args.settings;
        let transcriber = HttpTranscriber::new(TranscribeParams {
            url: settings.transcribing.url.clone(),
            model: settings.transcribing.model.clone(),
            language: settings.transcribing.language.clone(),
            phrase_as: settings.transcribing.wake_phrase,
            budgets: HttpBudgets::PORTED,
        })
        .map_err(|e| format!("the transcriber: {e}"))?;
        let synthesiser = HttpSynthesiser::new(SynthParams {
            url: settings.speech.url.clone(),
            model: settings.speech.model.clone(),
            voice: settings.speech.voice.clone(),
            rate_hz: args.card.rate_hz,
            budgets: HttpBudgets::PORTED,
        })
        .map_err(|e| format!("the synthesiser: {e}"))?;
        Ok(Clients {
            transcriber: Box::new(transcriber),
            synthesiser: Box::new(synthesiser),
        })
    }
}

/// What a run adds to the settings: the longest block, `recording.pod_id` and `tag`.
fn run<'a>(card: &'a CardArgs, tag: &'a str) -> Run<'a> {
    Run {
        longest_block: card.period_frames(),
        pod: &card.record.pod_id,
        tag,
        resume: None,
    }
}

/// The pipeline `args` configure, built under [`CHECK_TAG`] on `models` and
/// dropped, after the checkpoints' budget is checked against it and their
/// interval against the recording's budget at the card's bytes a frame.
/// `Err` is the refusal, as a usage error's text.
fn check(args: &Args, models: Models) -> Result<(), String> {
    let card = &args.card;
    let pipeline = turn_front_end::build(
        &args.settings,
        card.stream_key(),
        card.clock(),
        card.spec(),
        models,
        &run(card, CHECK_TAG),
    )?;
    turn_front_end::checkpoint_budget(&args.settings, &pipeline)?;
    turn_front_end::checkpoint_interval(
        args.settings.record.checkpoint_every_frames,
        card.spec().frame_bytes() as u64,
        card.record.limits.budget_bytes(),
    )
}

/// Why the bus was not attached.
#[derive(Debug, PartialEq, Eq)]
enum Unattached {
    /// The stop was raised during the wait.
    Stopped,
    /// Anything else: one line of prose.
    Failed(String),
}

/// The bus attached as `settings` describe, its files read first, waiting at
/// most `bus.first_attach_ms` and giving up when `stop` is raised.
fn attach(settings: &Settings, stop: &AtomicBool) -> Result<Attachment, Unattached> {
    let bus = &settings.bus;
    let params = bus
        .params()
        .map_err(|e| Unattached::Failed(format!("the bus: {e}")))?;
    Attachment::attach(params, &mut || stop.load(Ordering::Relaxed)).map_err(
        |failure| match failure {
            AttachFailure::Interrupted => Unattached::Stopped,
            other => Unattached::Failed(format!("attaching to {}: {other}", bus.url)),
        },
    )
}

/// One file of the turn record deleted to keep its budget: its name and
/// length.
type Pruned = (String, u64);

/// The turn record opened in `dir`, the first file of run `run` referring
/// to the recording `record_id`, under `settings`' limits; each file it
/// deletes, here and at each roll, sent down `deleting`. `Err` names what
/// was refused, a directory holding a turn record of this or a later run
/// among them.
fn open_record(
    dir: &Path,
    run: u32,
    record_id: &str,
    settings: &Settings,
    deleting: Sender<Pruned>,
) -> Result<LineSeries, String> {
    let first =
        Name::first(RECORD_KIND, run, record_id).map_err(|e| format!("the turn record: {e}"))?;
    LineSeries::open(dir, first, settings.record.limits, move |name, bytes| {
        // The process reads the channel for the last time after the session,
        // and drops it as it returns. Only a pipeline whose finish outlived
        // the session deletes after that read; such a deletion has no line,
        // and its send fails once the channel is dropped.
        let _ = deleting.send((name.to_string(), bytes));
    })
    .map_err(|e| format!("the turn record: {e}"))
}

/// The checkpoints' series opened in `dir` under `settings`' budget, each
/// deletion sent down `events`, and the name of run `run`'s first
/// checkpoint of the recording `record_id`. `Err` names what was refused.
fn open_checkpoints(
    dir: &Path,
    run: u32,
    record_id: &str,
    settings: &Settings,
    events: Sender<CheckpointEvent>,
) -> Result<Checkpoints, String> {
    let first = state_series::Name::first(CHECKPOINT_KIND, run, record_id)
        .map_err(|e| format!("the checkpoints: {e}"))?;
    let series = StateSeries::open(
        dir,
        CHECKPOINT_KIND,
        run,
        settings.record.checkpoint_budget_bytes,
        checkpoint_pruned(events.clone()),
    )
    .map_err(|e| format!("the checkpoints: {e}"))?;
    Ok(Checkpoints {
        series,
        events,
        first,
    })
}

/// `text`, the statement the run was given, saved in `dir` as run `run`'s
/// copy for the recording `record_id`, through `//io/run_settings`, which
/// deletes every other copy whose run has no recording file left in `dir`.
/// `Err` names what was refused, a copy of this run already there and a run
/// with no recording file in `dir` among them.
fn save_settings(dir: &Path, run: u32, record_id: &str, text: &str) -> Result<(), String> {
    run_settings::save(dir, run, record_id, text).map_err(|e| format!("the settings: {e}"))
}

/// The heads `words` were scored with, word `i` with `heads`' digest `i`,
/// saved in `dir` as run `run`'s heads file for the recording `record_id`,
/// through `//io/run_heads`, which deletes every other heads file whose run
/// has no recording file left in `dir`. `Err` names what was refused, a
/// working directory that cannot be read, a heads file of this run already
/// there and a run with no recording file in `dir` among them.
fn save_heads(
    dir: &Path,
    run: u32,
    record_id: &str,
    words: &[WordArgs],
    heads: &Heads,
) -> Result<(), String> {
    run_heads::stated(&names_and_models(words), heads.sha256())
        .and_then(|stated| run_heads::save(dir, run, record_id, &stated))
        .map_err(|e| format!("the heads: {e}"))
}

/// Every outcome waiting in `outcomes`, as `alert_handed_off`,
/// `alert_not_handed_off` or `alert_not_raised`.
fn write_outcomes<W: Write>(outcomes: &Receiver<Outcome>, lines: &mut Lines<W>) {
    for outcome in outcomes.try_iter() {
        alert_bus::line(lines, &outcome);
    }
}

/// Every deletion waiting in `pruned`, as `turn_record_pruned`.
fn write_pruned<W: Write>(pruned: &Receiver<Pruned>, lines: &mut Lines<W>) {
    for (file, bytes) in pruned.try_iter() {
        turn_lines::record_pruned(lines, &file, bytes);
    }
}

/// What the session knows of the capture that the wiring needs.
///
/// **Clocks.** `epoch` is the capture clock's, minted directly before the
/// PCM was opened; `timebase` states it with the stream's key, the clock's
/// identity, its first sighting and the host's boot.
struct Facts<'a> {
    epoch: EpochId,
    timebase: &'a Timebase,
    /// The recording's identity, 32 lowercase hex digits.
    record_id: &'a str,
}

/// What runs beside the capture and behind it: the replies through `O`, and
/// the pipeline writing its record to `F`, its inputs stamped by `N`.
type Wired<'p, O, F, N> = Running<Assisting<'p, O>, Live<F, N>, Announcement>;

/// The process's wiring, from its parsed arguments to what runs behind the
/// capture and beside it. The notices are loaded for the stream `device`
/// names first, so a failed wake's clip that cannot be read or is not
/// frames for it refuses the start. The pipeline `args` configure is built on
/// `models` under the run's tag, the first [`TAG_CHARS`] of `record_id`,
/// and [`Announcement`] states `model_sha256`, each word's head's digest;
/// the workers are served over `clients` and `attachment`; the record is
/// started on `record` with its header, then the pipeline told `epoch`,
/// by [`Live::start`]. Behind the capture: the [`Live`], the relay's queue,
/// [`Announcement`] and [`OnEnd::Stop`]. Beside it: [`Assisting`], playing
/// replies through `out`, the device `device` names, and writing the
/// alerts' outcomes and the record's deletions it reads from `waiting`. The
/// pipeline's and the replies' troubles go to `troubles`; [`Assisting`]
/// halts the capture once `panicked` is raised. `Err` is the refusal's
/// text.
///
/// **Clocks.** `now` is read through `//io/alsa_pcm`: this host's
/// `CLOCK_MONOTONIC`, from one reading taken here, which the record's header
/// states as its origin. The synthesiser's elapsed times are read on the
/// same clock. The record's stream, clock, epoch, first sighting and boot
/// are `facts`'.
#[allow(clippy::too_many_arguments)]
fn assist<'p, O: FramesOut, F: Write + Send + 'static>(
    args: &Args,
    facts: &Facts<'_>,
    models: Models,
    model_sha256: &[String],
    clients: Clients,
    attachment: Arc<Attachment>,
    out: O,
    device: Device,
    record: F,
    checkpoints: Checkpoints,
    troubles: Sender<Trouble>,
    waiting: Waiting<'p>,
    panicked: &'p Flag,
) -> Result<Wired<'p, O, F, impl FnMut() -> Duration + Send + 'static + use<O, F>>, String> {
    let settings = &args.settings;
    let card = &args.card;
    let notices = settings.speech.notices.load(device.shape())?;
    let tag = facts
        .record_id
        .get(..TAG_CHARS)
        .ok_or_else(|| format!("a record id of {:?} is too short", facts.record_id))?;
    let run = run(card, tag);
    let pipeline = turn_front_end::build(
        settings,
        card.stream_key(),
        card.clock(),
        card.spec(),
        models,
        &run,
    )?;
    let announcement = Announcement {
        settings: settings.clone(),
        model_sha256: model_sha256.to_vec(),
        captured: card.stream_key(),
        clock: card.clock(),
        pod: card.record.pod_id.clone(),
        tag: tag.to_owned(),
        longest_block: run.longest_block,
        least_retain_frames: pipeline.least_retain_frames(),
        hint_window_frames: pipeline.hint_window_frames(),
    };
    let room = usize::try_from(checkpoint_room(&pipeline))
        .map_err(|_| "a checkpoint's room does not fit this host's memory")?;
    let checkpointer = Checkpointer::start(checkpoints.series, checkpoints.events, room);
    let origin_us = clock_pair().mono_us;
    let now = move || Duration::from_micros(clock_pair().mono_us.saturating_sub(origin_us));
    let served = serve(
        Services {
            transcriber: clients.transcriber,
            synthesiser: clients.synthesiser,
            attachment,
            budgets: brain_bus::Budgets::default(),
            notices,
        },
        now,
    );
    let timebase = facts.timebase;
    let started = Started {
        record_id: facts.record_id.to_owned(),
        stream_key: StreamKey(timebase.stream_key),
        clock_id: ClockId(timebase.clock_id),
        nominal_rate_hz: card.rate_hz,
        epoch_id: facts.epoch,
        epoch_first_seen_wall_us: timebase.epoch.first_seen_wall_us,
        host_boot_id: timebase.host_boot_id.clone(),
        now_origin_mono_us: origin_us,
        turn_tag: tag.to_owned(),
        earlier_epochs: 0,
        detail: settings.record.detail,
    };
    let live = Live::start(
        pipeline,
        facts.epoch,
        Lines::new(PROGRAM, record),
        &started,
        served.inbox,
        served.asks,
        troubles.clone(),
        now,
        checkpointer,
        checkpoints.first,
        settings.record.checkpoint_every_frames,
    )?;
    let replies = Replies::new(
        out,
        device,
        &settings.speech,
        served.spoken,
        served.cuts,
        served.voices,
        troubles.clone(),
        clock_pair as fn() -> ClockPair,
    );
    Ok(Running {
        beside: Some(Assisting {
            replies,
            waiting,
            workers: served.workers,
            panicked,
            troubles,
            lines_lost: false,
        }),
        front: Some(Front {
            consumer: live,
            relay: args.relay,
            announcement,
            on_end: OnEnd::Stop,
        }),
    })
}

/// The opening line of the pipeline behind the capture:
/// `turn_pipeline_started`, stating every figure it was built from and the
/// relay's queue length.
///
/// **Clocks.** As the line states them: the frame counts are of the
/// capture's clock, `clock`; the waits are durations on the host's monotonic
/// clock.
struct Announcement {
    settings: Settings,
    /// The SHA-256 of each word's head as read, in word order.
    model_sha256: Vec<String>,
    captured: StreamKey,
    clock: ClockSpec,
    pod: String,
    tag: String,
    longest_block: u64,
    least_retain_frames: u64,
    hint_window_frames: u64,
}

impl Announce for Announcement {
    fn started<W: Write>(&self, queue_blocks: usize, lines: &mut Lines<W>) {
        turn_front_end::pipeline_started(
            lines,
            &self.settings,
            &self.model_sha256,
            self.captured,
            self.clock,
            &Run {
                longest_block: self.longest_block,
                pod: &self.pod,
                tag: &self.tag,
                resume: None,
            },
            self.least_retain_frames,
            self.hint_window_frames,
            queue_blocks,
        );
    }
}

/// What the capture's thread writes at each step: the alerts' outcomes, the
/// turn record's deletions and what became of each checkpoint, each read
/// here and by the process once more after the session.
#[derive(Clone, Copy)]
struct Waiting<'p> {
    pruned: &'p Receiver<Pruned>,
    outcomes: &'p Receiver<Outcome>,
    checkpoints: &'p Receiver<CheckpointEvent>,
}

impl Waiting<'_> {
    /// Every outcome waiting, then every deletion, then every checkpoint's
    /// event, each checkpoint not written sent to `troubles` after its line.
    fn write<W: Write>(&self, lines: &mut Lines<W>, troubles: &Sender<Trouble>) {
        write_outcomes(self.outcomes, lines);
        write_pruned(self.pruned, lines);
        write_checkpoints(self.checkpoints, lines, troubles);
    }
}

/// Every checkpoint's event waiting in `checkpoints`, as
/// `turn_checkpoint_written`, `turn_checkpoint_pruned` or
/// `turn_checkpoint_failed`; after each `turn_checkpoint_failed`,
/// [`Trouble::CheckpointFailed`] sent to `troubles`.
fn write_checkpoints<W: Write>(
    checkpoints: &Receiver<CheckpointEvent>,
    lines: &mut Lines<W>,
    troubles: &Sender<Trouble>,
) {
    for event in checkpoints.try_iter() {
        match event {
            CheckpointEvent::Written { file, bytes } => {
                turn_lines::checkpoint_written(lines, &file, bytes)
            }
            CheckpointEvent::Pruned { file, bytes } => {
                turn_lines::checkpoint_pruned(lines, &file, bytes)
            }
            CheckpointEvent::Failed { file, detail } => {
                turn_lines::checkpoint_failed(lines, &file, &detail);
                let _ = troubles.send(Trouble::CheckpointFailed { file, detail });
            }
        }
    }
}

/// What runs beside the capture: the bus's end checked, the alerts'
/// outcomes and the turn record's deletions written, the replies played,
/// and the front end's drops and the capture's gaps sent as troubles.
///
/// **Clocks.** `at_frame` and the troubles' positions are the capture's, a
/// frame index of its clock in the session's epoch; the replies are on the playback device's
/// clock, which nothing numbers, and the lines carry this host's readings,
/// through `//io/alsa_pcm`.
struct Assisting<'p, O: FramesOut> {
    replies: Replies<O, fn() -> ClockPair>,
    /// Read here at each step and at the stop.
    waiting: Waiting<'p>,
    /// Held so that the bus's reader lives as long as the capture's loop and
    /// is stopped and joined when this is dropped.
    workers: Workers,
    /// Raised once a thread of the process has panicked.
    panicked: &'p Flag,
    /// Where the capture's own troubles are sent: the front end's drops,
    /// the capture's gaps, the checkpoints not written and stdout lost.
    troubles: Sender<Trouble>,
    /// Whether stdout's loss has been sent.
    lines_lost: bool,
}

impl<O: FramesOut> Beside for Assisting<'_, O> {
    /// Stdout's loss first: the first step that finds a write to `lines`
    /// failed sends [`Trouble::LinesLost`] with its error. Then a panic: once
    /// a thread has panicked, `assistant_stopping` and a halt. Then the bus's
    /// end: once the attachment is over for good, `assistant_stopping` and a
    /// halt. Then the outcomes, the deletions and the checkpoints, then one
    /// step of the replies, whose stream dying is a halt.
    fn step<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> Result<(), Halt> {
        if let Some(trouble) = lines_lost(&mut self.lines_lost, lines) {
            let _ = self.troubles.send(trouble);
        }
        if let Some(why) = stopping(self.panicked.raised(), || self.workers.bus_ended()) {
            turn_lines::assistant_stopping(lines, why);
            return Err(halt(match why {
                Stopping::ThreadPanicked => AFTER_PANIC,
                Stopping::BusEnded => AFTER_BUS_ENDED,
            }));
        }
        self.waiting.write(lines, &self.troubles);
        self.replies
            .step(at_frame, lines)
            .map_err(|_| halt(AFTER_PLAYBACK_FAILED))
    }

    /// The outcomes, the deletions and the checkpoints, then everything the
    /// replies hold ended.
    fn stop<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> Result<(), Halt> {
        self.waiting.write(lines, &self.troubles);
        self.replies
            .stop(at_frame, lines)
            .map_err(|_| halt(AFTER_PLAYBACK_FAILED))
    }

    /// [`Trouble::FrontEndDropped`], with the figures of the
    /// `front_end_dropped` line.
    fn dropped(&mut self, dropped: &front_end_lines::Dropped) {
        let _ = self.troubles.send(front_end_dropped(dropped));
    }

    /// [`Trouble::CaptureGaps`], with the stretch and its count.
    fn gaps(&mut self, since_frame: u64, at_frame: u64, gaps: u64) {
        let _ = self.troubles.send(Trouble::CaptureGaps {
            since_frame,
            at_frame,
            gaps,
        });
    }
}

/// [`Trouble::LinesLost`] with the error of the write that failed, where a
/// write to `lines` has failed and `said` is not yet set; `said` is set
/// then.
fn lines_lost<W: Write>(said: &mut bool, lines: &Lines<W>) -> Option<Trouble> {
    if *said {
        return None;
    }
    let detail = lines.failure()?;
    *said = true;
    Some(Trouble::LinesLost {
        detail: detail.to_owned(),
    })
}

/// The trouble a `front_end_dropped` line is, its figures the line's.
///
/// **Clocks.** The positions and the frames are the line's: the capture's
/// clock, in the session's epoch.
fn front_end_dropped(dropped: &front_end_lines::Dropped) -> Trouble {
    Trouble::FrontEndDropped {
        since_frame: dropped.since_frame,
        at_frame: dropped.at_frame,
        blocks_queue_full: dropped.blocks_queue_full,
        blocks_catching_up: dropped.blocks_catching_up,
        frames: dropped.frames,
    }
}

/// Why the assistant stops at a step, if it does: a thread panicked, where
/// `panicked`; else the bus's attachment is over for good, where `bus_ended`
/// answers so, which is not asked after a panic.
fn stopping(panicked: bool, bus_ended: impl FnOnce() -> bool) -> Option<Stopping> {
    if panicked {
        Some(Stopping::ThreadPanicked)
    } else if bus_ended() {
        Some(Stopping::BusEnded)
    } else {
        None
    }
}

fn halt(after: &str) -> Halt {
    Halt {
        after: after.to_owned(),
    }
}

/// A routing the routing's guard could not put back:
/// `routing_restore_failed` on stdout, on lines of its own, since the
/// guard calls it while the capture's thread unwinds.
fn unrestored(not: &NotRestored) {
    route_lines::restore_failed(&mut Lines::new(PROGRAM, std::io::stdout()), not);
}
