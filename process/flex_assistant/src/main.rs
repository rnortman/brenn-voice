//! `flex_assistant`: a voice assistant on a reSpeaker Flex. It owns the card
//! as `flex_capture` does, records every channel, runs the turn pipeline
//! behind the capture, serves the pipeline's requests (a transcript, a
//! subscribe, a publish, speech to be said) on threads the capture never
//! waits for, plays the replies through the card, and writes the turn's
//! record beside the recording.
//!
//! ```text
//! flex_assistant <the card's and its recording's flags> --front-end-queue-blocks <N>
//!     <the front end's ten> <the wake's four> <the deciding's four>
//!     <the listening's three> <the transcribing's two>
//!     <the gate's two> <the turn's five> <the route's three> [--route-wake <CHANNEL>]
//!     [--route-contract <CHANNEL>] <the bus's four> [--bus-ca-file <PATH>]
//!     <the speech's four> [--notice-unsent <TEXT>] [--notice-unanswered <TEXT>]
//!     [--notice-unfinished <TEXT>] <the turn record's three>
//! ```
//!
//! Every group is required; the usage names every flag. The card's,
//! the recording's and the queue's flags are `flex_card`'s and mean what
//! they mean to `flex_capture`; the front end's are `aec_beams_front_end`'s;
//! the wake's, the deciding's, the listening's and the transcribing's are
//! `wake_scoring_front_end`'s; the rest are `turn_front_end`'s.
//!
//! In order: the command line is read; openWakeWord's graphs and Silero's
//! are loaded; the transcriber and the synthesiser are built, which opens
//! nothing; the pipeline is built once from the configuration and dropped,
//! so every refusal of the configuration is found before anything is
//! opened; the bus's token and certificate files are read and the bus
//! attached, waiting at most `--bus-first-attach-ms`. Then the card's
//! session, as `flex_card` runs it, with the card's playback mixer set to
//! `--playback-mixer` and read back (`playback_mixer_set`, or
//! `playback_failed` with reason `mixer`) and the card's playback device
//! opened after it at two channels and `--rate`; the mixer is not put back
//! at exit. Once the recording's series is open the
//! pipeline is built again under the run's tag, the first eight digits of
//! the recording's `record_id`; the turn record is opened in the
//! recording's directory, `<run>-<record_id>-<seq>.turn.jsonl` under
//! `--turn-record-budget-bytes`; the workers are started; and the record's
//! header is written. A directory that already holds a turn record of this
//! or a later run, and anything else refused there, is `capture_failed`,
//! reason `open`, before the capture starts. After the session every
//! deletion not yet written, those of the pipeline's finish among them, is
//! written as `turn_record_pruned`, and the attachment is closed.
//!
//! The pipeline runs behind the capture on the relay's thread and writes
//! every message it says to the turn record; the transcriber and the
//! synthesiser each answer on a thread of their own, the bus's reader and
//! each bus call likewise. On the capture's thread, after each turn: the
//! bus's end checked, the turn record's deletions written as
//! `turn_record_pruned`, then one step of the reply player, which plays
//! each synthesised reply through the card at the gain the volume state
//! resolved for it: the standing volume, `--volume-db` at start, or the
//! reply's own `<volume db>`, inside `--volume-min-db` to `--volume-max-db`,
//! each stated on the record's `turn_gain`. Lines on
//! stdout: the capture's, the routing's, the playback's, `front_end_failed`
//! and `front_end_stopped`, `turn_pipeline_started`, `turn_record_pruned`
//! and `assistant_stopping`. Prose on stderr: a command line not understood,
//! a failed attach, a state the chip would not give, a routing not put back.
//!
//! Exit status 0 after a stop signal (SIGINT, SIGTERM, SIGHUP) with the
//! pipeline's finish clean and the routing put back. 1 after
//! `capture_failed` or `playback_failed`, after the pipeline's thread
//! ended (a pipeline error, a worker's thread found ended, a turn record
//! that cannot be written: `front_end_failed`), after the bus attachment
//! ended for good (`assistant_stopping`, reason `bus_ended`), after a
//! finish that failed, when the routing was not put back, when the graphs
//! would not load, and when the bus would not attach in time; each of these
//! once the session has begun stops the capture and ends its recording. 2
//! for a command line it does not understand or a configuration the
//! pipeline refuses, before anything is opened.
//!
//! The binary embeds openWakeWord's three graphs, which are under CC
//! BY-NC-SA 4.0 (see `//sansio/openwakeword`'s `README.md`), and links ONNX
//! Runtime, so it starts only where `libonnxruntime.so.1` is found through
//! its runfiles and a C++ runtime is installed.
//!
//! **Clocks.** The process is glue for one capture stream on one clock in
//! one epoch per start, `--clock-id` at `--rate`; the pipeline it runs holds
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

use alsa_pcm::{PROC, PlaybackSpec, clock_pair};
use audio_input::ClockPair;
use audio_output::FramesOut;
use brenn_stage::{ClockId, ClockSpec, EpochId, StreamKey};
use bus_attachment::Attachment;
use capture_lines::CaptureLines;
use event_lines::{Lines, note};
use flex_card::{Announce, Beside, CardArgs, Front, Halt, OnEnd, Running, Session};
use frame_log::Timebase;
use http_synthesiser::{HttpSynthesiser, Params as SynthParams};
use http_transcriber::{Budgets as HttpBudgets, HttpTranscriber, Params as TranscribeParams};
use line_series::{LineSeries, Name};
use openai_transcription::Hints;
use openwakeword::{OwwGraphs, OwwModels};
use playback_lines::Device;
use silero_vad::SileroModel;
use synthesis::Synthesiser;
use transcript::Transcriber;
use turn_front_end::{Live, Replies, Run, Services, Settings, Workers, serve};
use turn_lines::{Started, Stopping};
use turn_pipeline::Models;
use xvf_routing::NotRestored;

use cli::Args;

const PROGRAM: &str = "flex_assistant";

/// openWakeWord's three graphs, embedded.
// TODO(reuse-embedded-graphs-const-copied-into-a-second-binary): this const
// and its `compile_data`/`rustc_env` stanza are also in `flex_capture`,
// `wake_score`, `aec_beams_replay` and `oww_test_data`.
const GRAPHS: OwwGraphs<'static> = OwwGraphs {
    melspectrogram: include_bytes!(env!("OWW_MELSPECTROGRAM")),
    embedding: include_bytes!(env!("OWW_EMBEDDING_MODEL")),
    wake_head: include_bytes!(env!("OWW_HEY_JARVIS")),
};

/// Exit status for a command line not understood or a configuration
/// refused.
const USAGE_ERROR: u8 = 2;

/// The tag the configuration is checked under, before the run's own is
/// known: a turn token of the length the run's has.
const CHECK_TAG: &str = "00000000";

/// How many characters of the recording's `record_id` make the run's tag.
const TAG_CHARS: usize = 8;

/// The card's playback device's channels, for every reply.
const PLAYBACK_CHANNELS: u32 = 2;

/// The turn record's kind among the directory's series.
const RECORD_KIND: &str = "turn";

/// What a stream end says after the bus attachment ended for good.
const AFTER_BUS_ENDED: &str = "the bus ended";

/// What a stream end says after the playback stream died.
const AFTER_PLAYBACK_FAILED: &str = "playback failed";

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    ExitCode::from(main_with(
        &args,
        std::io::stdout(),
        Path::new(PROC),
        &GRAPHS,
    ))
}

/// The whole process: `args` without the program name, event lines on `out`,
/// the host's boot identity read under `proc_root`, and `graphs` the wake
/// word's. Returns the exit status.
fn main_with<W: Write>(args: &[OsString], out: W, proc_root: &Path, graphs: &OwwGraphs<'_>) -> u8 {
    let args = match cli::parse(args) {
        Ok(args) => args,
        Err(why) => return usage_error(&why),
    };
    let checked = match models(graphs) {
        Ok(models) => models,
        Err(why) => {
            note(PROGRAM, format_args!("{why}"));
            return flex_card::FAILED;
        }
    };
    let clients = match Clients::new(&args) {
        Ok(clients) => clients,
        Err(why) => return usage_error(&why),
    };
    if let Err(why) = check(&args, checked) {
        return usage_error(&why);
    }
    let stop = stop_signal::install();
    let attachment = match attach(&args.settings, stop) {
        Ok(attachment) => Arc::new(attachment),
        Err(why) => {
            note(PROGRAM, format_args!("{why}"));
            return flex_card::FAILED;
        }
    };
    let (deleting, pruned) = mpsc::channel();
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, out));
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
    served(&mut lines, &pruned, &attachment, |lines| {
        flex_card::session(&session, lines, |opening| {
            let playback = opening
                .playback
                .ok_or("the card's playback device was not opened")?;
            let device = Device::from(playback.opened());
            let models = models(graphs)?;
            let record = open_record(
                opening.dir,
                opening.run,
                opening.record_id,
                &args.settings,
                deleting,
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
                clients,
                Arc::clone(&attachment),
                playback,
                device,
                record,
                &pruned,
            )
        })
    })
}

/// `capture` run on `lines`, then every deletion still waiting in `pruned`
/// written, then `attachment` closed; `capture`'s exit status. The
/// pipeline's finish runs after the capture's `Beside` has stopped, so a
/// deletion made by a roll during the finish is found by this last read
/// alone.
fn served<W: Write>(
    lines: &mut CaptureLines<W>,
    pruned: &Receiver<Pruned>,
    attachment: &Attachment,
    capture: impl FnOnce(&mut CaptureLines<W>) -> u8,
) -> u8 {
    let status = capture(lines);
    write_pruned(pruned, lines.lines());
    attachment.close();
    status
}

/// `why` and the usage on stderr; the exit status [`USAGE_ERROR`].
fn usage_error(why: &str) -> u8 {
    note(PROGRAM, format_args!("{why}\n{}", cli::usage()));
    USAGE_ERROR
}

/// The two scorers' models: openWakeWord's from `graphs`, Silero's own.
fn models(graphs: &OwwGraphs<'_>) -> Result<Models, String> {
    Ok(Models {
        wake: OwwModels::from_bytes(graphs).map_err(|e| format!("loading the graphs: {e}"))?,
        speech: SileroModel::from_bytes(silero_vad::GRAPH)
            .map_err(|e| format!("loading the speech scorer's graph: {e}"))?,
    })
}

/// The two services' clients, built and not yet used.
struct Clients {
    transcriber: Box<dyn Transcriber + Send>,
    synthesiser: Box<dyn Synthesiser + Send>,
}

impl Clients {
    /// The transcriber and the synthesiser `args` describe, the synthesiser
    /// asking for one channel at `--rate`. Nothing is dialled. `Err` is a
    /// usage error's text.
    fn new(args: &Args) -> Result<Clients, String> {
        let settings = &args.settings;
        let transcriber = HttpTranscriber::new(TranscribeParams {
            url: settings.transcribing.url.clone(),
            model: settings.transcribing.model.clone(),
            hints: Hints::default(),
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

/// What a run adds to the settings: the longest block, `--pod-id` and `tag`.
fn run<'a>(card: &'a CardArgs, tag: &'a str) -> Run<'a> {
    Run {
        longest_block: card.period_frames(),
        pod: &card.record.pod_id,
        tag,
    }
}

/// The pipeline `args` configure, built under [`CHECK_TAG`] on `models` and
/// dropped. `Err` is the refusal, as a usage error's text.
fn check(args: &Args, models: Models) -> Result<(), String> {
    let card = &args.card;
    turn_front_end::build(
        &args.settings,
        card.stream_key(),
        card.clock(),
        card.spec(),
        models,
        &run(card, CHECK_TAG),
    )
    .map(drop)
}

/// The bus attached as `settings` describe, its files read first, waiting at
/// most `--bus-first-attach-ms` and giving up when `stop` is raised. `Err`
/// is one line of prose.
fn attach(settings: &Settings, stop: &AtomicBool) -> Result<Attachment, String> {
    let bus = &settings.bus;
    let params = bus.params().map_err(|e| format!("the bus: {e}"))?;
    Attachment::attach(params, &mut || stop.load(Ordering::Relaxed))
        .map_err(|failure| format!("attaching to {}: {failure}", bus.url))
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
/// capture and beside it. The pipeline `args` configure is built on
/// `models` under the run's tag, the first [`TAG_CHARS`] of `record_id`;
/// the workers are served over `clients` and `attachment`; the record is
/// started on `record` with its header, then the pipeline told `epoch`,
/// by [`Live::start`]. Behind the capture: the [`Live`], the relay's queue,
/// [`Announcement`] and [`OnEnd::Stop`]. Beside it: [`Assisting`], playing
/// replies through `out`, the device `device` names, and writing the
/// record's deletions it reads from `pruned`. `Err` is the refusal's text.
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
    clients: Clients,
    attachment: Arc<Attachment>,
    out: O,
    device: Device,
    record: F,
    pruned: &'p Receiver<Pruned>,
) -> Result<Wired<'p, O, F, impl FnMut() -> Duration + Send + 'static + use<O, F>>, String> {
    let settings = &args.settings;
    let card = &args.card;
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
        captured: card.stream_key(),
        clock: card.clock(),
        pod: card.record.pod_id.clone(),
        tag: tag.to_owned(),
        longest_block: run.longest_block,
        least_retain_frames: pipeline.least_retain_frames(),
    };
    let origin_us = clock_pair().mono_us;
    let now = move || Duration::from_micros(clock_pair().mono_us.saturating_sub(origin_us));
    let served = serve(
        Services {
            transcriber: clients.transcriber,
            synthesiser: clients.synthesiser,
            attachment,
            budgets: brain_bus::Budgets::default(),
            notices: settings.speech.notices.clone(),
            stream: device.shape(),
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
        now,
    )?;
    let replies = Replies::new(
        out,
        device,
        &settings.speech,
        served.spoken,
        served.cuts,
        served.voices,
        clock_pair as fn() -> ClockPair,
    );
    Ok(Running {
        beside: Some(Assisting {
            replies,
            pruned,
            workers: served.workers,
        }),
        front: Some(Front {
            consumer: live,
            queue_blocks: args.queue_blocks,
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
    captured: StreamKey,
    clock: ClockSpec,
    pod: String,
    tag: String,
    longest_block: u64,
    least_retain_frames: u64,
}

impl Announce for Announcement {
    fn started<W: Write>(&self, queue_blocks: usize, lines: &mut Lines<W>) {
        turn_front_end::pipeline_started(
            lines,
            &self.settings,
            self.captured,
            self.clock,
            &Run {
                longest_block: self.longest_block,
                pod: &self.pod,
                tag: &self.tag,
            },
            self.least_retain_frames,
            queue_blocks,
        );
    }
}

/// What runs beside the capture: the bus's end checked, the turn record's
/// deletions written, and the replies played.
///
/// **Clocks.** `at_frame` is the capture's position, a frame index of its
/// clock in the session's epoch; the replies are on the playback device's
/// clock, which nothing numbers, and the lines carry this host's readings,
/// through `//io/alsa_pcm`.
struct Assisting<'p, O: FramesOut> {
    replies: Replies<O, fn() -> ClockPair>,
    /// The record's deletions, read here at each step and at the stop, and
    /// by the process once more after the session.
    pruned: &'p Receiver<Pruned>,
    /// Held so that the bus's reader lives as long as the capture's loop and
    /// is stopped and joined when this is dropped.
    workers: Workers,
}

impl<O: FramesOut> Beside for Assisting<'_, O> {
    /// The bus's end first: once the attachment is over for good,
    /// `assistant_stopping` and a halt. Then the deletions, then one step of
    /// the replies, whose stream dying is a halt.
    fn step<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> Result<(), Halt> {
        if self.workers.bus_ended() {
            turn_lines::assistant_stopping(lines, Stopping::BusEnded);
            return Err(halt(AFTER_BUS_ENDED));
        }
        write_pruned(self.pruned, lines);
        self.replies
            .step(at_frame, lines)
            .map_err(|_| halt(AFTER_PLAYBACK_FAILED))
    }

    /// The deletions, then everything the replies hold ended.
    fn stop<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> Result<(), Halt> {
        write_pruned(self.pruned, lines);
        self.replies
            .stop(at_frame, lines)
            .map_err(|_| halt(AFTER_PLAYBACK_FAILED))
    }
}

fn halt(after: &str) -> Halt {
    Halt {
        after: after.to_owned(),
    }
}

/// A restore of the routing that failed: one line of prose on stderr.
fn unrestored(not: &NotRestored) {
    note(PROGRAM, format_args!("{not}"));
}
