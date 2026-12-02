//! `flex_capture`: capture every channel of a reSpeaker Flex until told to
//! stop, reporting the chip's routing and the stream's gaps, late runs and
//! levels as event lines, recording it as a series of frame logs under a byte
//! budget, and, when asked, playing a WAV file and a synthesised text through
//! the same card.
//!
//! ```text
//! flex_capture --card <NAME> --rate <HZ> --format <s16_le|s32_le> --roles <r0,r1,...>
//!     --record-dir <DIR> --record-budget-bytes <N> --record-file-bytes <N>
//!     --pod-id <ID> --build-commit <COMMIT> --stream-key <N> --clock-id <N>
//!     [--op-all <c0,s0,c1,s1,c2,s2,c3,s3,c4,s4,c5,s5>]
//!     [--play <WAV> [--play-at <S[,S...]>]]
//!     [--say <TEXT> --say-url <URL> --say-model <MODEL> --say-voice <VOICE>
//!      [--say-at <S[,S...]>]]
//!     [--cancelled-stream-key <N> --beams-stream-key <N>
//!      --canceller-partitions <N> --canceller-drift <F>
//!      --array-mics <N> --array-spacing-frames <F> --beam-angles-deg <A[,A...]>
//!      --retain-frames <N>
//!      --reference-block-frames <N> --reference-floor <F>
//!      --front-end-lines <summary|messages> --front-end-lines-out <PATH>
//!      --front-end-queue-blocks <N>]
//!     [--wake-word <NAME> --wake-threshold <T> --wake-gain-db <DB>
//!      --wake-mic <N>]
//!     [--wake-meaning <command|address:ROUTE> --wake-saying-frames <N>
//!      --wake-level-floor-db <none|DB> --wake-source <N>]
//!     [--listen-gain-db <DB> --listen-wake-tail-frames <N>
//!      --listen-command-wait-frames <N>]
//! ```
//!
//! With the front-end flags, all or none, the echo canceller and the
//! fixed beams run behind the capture: the reference and `mic0` to the
//! array's last microphone are taken by role, the canceller and the beams are
//! configured as the flags say (angles in degrees within `[0, 180]`, each
//! ring holding `--retain-frames` frames), the reference's level is said over
//! blocks of `--reference-block-frames` frames, active above the mean square
//! `--reference-floor`, and the cancelled microphones and
//! the beams are streams of their own keys on the capture's clock. A front
//! end the pipeline refuses (a role missing, equal keys, a stage's refusal,
//! a retention not above the stages' lags) is a command-line error. The file
//! `--front-end-lines-out` is opened for appending, created if absent,
//! before the card; one that will not open is `capture_failed`, reason
//! `destination`. The front end runs on a thread of its own, behind a queue
//! of `--front-end-queue-blocks` blocks, at least 2, that the capture offers each block
//! to and never waits on; a block the queue does not take is handed to the
//! front end as a loss of its frames and recorded with a front-end loss
//! beside its audio. `front_end_started`, `front_end_failed` and
//! `front_end_stopped` go to stdout; the front end's per-frame lines
//! (`front_end_depth`, `front_end_discontinuity`, `front_end_time`, and with
//! `messages` about 250 `front_end_observation` lines a second at 16 kHz
//! with four microphones and about 62 `front_end_reference` lines a second at
//! a reference block of 256 frames, and the wake lines below) go to the
//! file, which
//! must not be stdout, is never rotated, and is outside
//! `--record-budget-bytes`, which counts only the recording's series: with
//! the wake flags it takes 75 `wake_score` lines a second with five beams and
//! one microphone at 16 kHz, whatever `--front-end-lines` says.
//! `TODO(front-end-lines-file-unbounded-outside-the-recording-budget)`:
//! nothing bounds the file. A front end that fails or stalls leaves the
//! capture and its record running, and a run that otherwise stops cleanly
//! then exits 1.
//!
//! With the four wake flags too, all or none and only with the front-end
//! flags, every beam is scored for the wake word and claims it, and
//! microphone `--wake-mic` of the captured microphones is scored and never
//! claims, on the front end's thread and inside each of its calls, through
//! `wake_scoring_front_end`. `wake_scoring_started` follows
//! `front_end_started` on stdout; `wake_score`, `wake_claim`,
//! `wake_crossing`, `wake_clipped` and `wake_reset` go to the lines file
//! among the front end's lines, at the point each was said, each
//! `front_end_discontinuity` followed by one `wake_reset` per scored stream;
//! `front_end_time` then includes the scorers, which run once per 1280-frame
//! chunk. A scorer too slow for the capture loses blocks to the front end as
//! any slow front end does. The scoring takes only a stream at 16 kHz, and
//! `--retain-frames` must be at least the stages' lags plus
//! `WAKE_HEARD_SAMPLES` (31 840) plus one 20 ms period, the longest block a
//! capture hands; a configuration it refuses is a command-line error, and a
//! block too long for the retention, or a scoring failure, fails the front
//! end.
//!
//! With the four deciding flags too, all or none and only with the wake
//! flags, the beams' claims are decided by a wake policy for the one word
//! scored, and each request is ruled on by the arbiter for source
//! `--wake-source`, which grants it: claims whose spans end within
//! `--wake-saying-frames` frames of the first are one saying, and of a
//! saying one claim, the highest score, is kept as a `wake_request` and the
//! rest are each a `wake_dropped`, as is a claim below the
//! `--wake-level-floor-db` floor. `wake_deciding_started` follows
//! `wake_scoring_started` on stdout; `wake_request`, `wake_dropped`,
//! `wake_grant` and `wake_refusal` go to the lines file among the rest. A
//! policy the deciding flags describe that the policy refuses is a
//! command-line error, as is a `--wake-saying-frames` under which the beams
//! and `--retain-frames` could leave more claims pending than the policy
//! holds, and a claim the policy refuses fails the front end as
//! a scoring failure does. A live run and `aec_beams_replay` over its
//! recording with the same flags write the same `wake_score`, `wake_claim`,
//! `wake_crossing`, `wake_clipped`, `wake_reset`, `wake_request`,
//! `wake_dropped`, `wake_grant`, `wake_refusal`, `front_end_observation`,
//! `front_end_depth` and `front_end_discontinuity` lines, in order, without
//! `ts_ms`, but where the replay states its limits.
//!
//! With the three listening flags too, all or none and only with the
//! deciding flags, each granted address opens a window of utterance capture
//! on the granted beam, and the speech scorer reads that beam from the
//! beams' ring at `--listen-gain-db`. `listening_started` follows
//! `wake_deciding_started` on stdout; `speech_probability`,
//! `speech_clipped`, `listen_opened`, `speech_onset`, `listen_held`,
//! `utterance`, `utterance_withdrawn`, `utterance_settled` and
//! `listen_closed` go to the lines file among the rest. A rule the listening
//! flags describe that capture refuses is a command-line error, as is the
//! group with `--wake-meaning command` or a `--retain-frames` that does not
//! reach back as far as the listening reads, and a read that finds its
//! frames gone fails the front end.
//!
//! The binary embeds openWakeWord's three graphs, which are under CC BY-NC-SA 4.0 (see `//sansio/openwakeword`'s
//! `README.md`), and loads them only with the wake flags, before the
//! directory is checked; it links ONNX Runtime either way, so it starts only
//! where `libonnxruntime.so.1` is found through its runfiles and a C++
//! runtime is installed.
//!
//! With `--play`, the file, which must be UTF-8 in its name, 16-bit integer
//! PCM at `--rate`, and of one or two channels, is played through the card's
//! playback device, two channels at `--rate`: once, from the capture's start,
//! or once at each of `--play-at`'s starts, whole seconds of captured frames
//! since the capture started (frame indices of the capture clock at its
//! nominal rate, in the epoch the process minted, so a break of that clock
//! moves a start later in time), strictly increasing. With `--say` and its
//! service, `--say-url` (plain `http`), `--say-model` and `--say-voice`, all
//! four or none, the text is synthesised once, by one request to that
//! OpenAI-compatible text-to-speech service asking for one channel at
//! `--rate`, and played the same way at `--say-at`'s starts; a run with it is
//! as repeatable as the service. The file is read and checked first, then
//! the text synthesised (`speech_synthesised`), before the directory is
//! checked or the card opened. With `--play` or `--say` the playback device,
//! the card's `hw:` device, is opened after the capture's PCM and before the
//! chip is read, and stays idle until the first play. Plays go through one
//! queue, in the order of their starts, the file's first where two are
//! equal: a start reached while a play runs waits its turn, and begins once
//! the device has played the one before and its stream is idle; two may
//! wait, and a start reached with two waiting is `playback_rejected`. The
//! queue runs on the capture's thread, one step that does not wait after
//! each capture turn, and each play is reported as `playback_started` (when
//! the device took its first frames, naming its `source`, `file` or
//! `speech`), `playback_underrun` and `playback_ended` (`played`, or
//! `stopped` when the capture stops first), or `playback_evicted` when it
//! never started; each line carries the capture's position as `at_frame`. A
//! file, a text or a device refused is one `playback_failed` (`file`,
//! `synthesis`, `open` or `params`) and nothing is captured; a stream that
//! dies mid-play is `playback_failed`, each waiting play `playback_evicted`,
//! and the capture is then stopped, its recording ended as stopped after
//! playback failed, and the routing put back. What plays and waits when a
//! stop comes is stopped before the capture is.
//!
//! The capture is always recorded, as a series of frame logs in the existing
//! directory `--record-dir`, which must be UTF-8, each file's header stating
//! the build as the commit given, vouched for by the caller. No file passes
//! `--record-file-bytes`, and the series' files in the directory, earlier
//! runs' among them, never sum to more than `--record-budget-bytes`: the
//! oldest are deleted first, when the series is opened and at each roll to a
//! new file. Both are plain decimal byte counts; a file size too small for
//! the format's largest records, or a budget under two files, is refused as a
//! command-line error. A directory that is missing (a dangling link
//! included), is not a directory, cannot be written and searched by this
//! process, or is held by another recorder is refused before the card is
//! opened, and is left as it was. Files whose names are not the series' are
//! never counted or touched. The event lines carry the recording's
//! `record_id`, `capture_rolled` and `capture_pruned` follow the series, and
//! a block the writer could not take in time is dropped into a
//! `writer_backlog` gap, announced as `capture_gap`.
//!
//! Each file's header also states the captured stream's address apart from
//! its indices, as `timebase`: `--stream-key` and `--clock-id`, decimal
//! `u32`s, as the stream's key and its sample clock's identity; the epoch of
//! that clock its indices count in, 64 random bits minted directly before
//! the capture's PCM is opened, so one per start of this process, with the
//! wall reading taken directly after; and the kernel's boot identity, read
//! from procfs, naming the boot every `mono_us` is in. The two flags are
//! configuration: the same command line gives the same key and identity
//! after a restart or a reboot, and keeping the clock identity distinct
//! between boards is the operator's. A boot identity that cannot be read or
//! is not of the kernel's form is `capture_failed`, reason `open`, before the
//! card is opened.
//!
//! The card must be a reSpeaker Flex XVF3800 on its six-channel USB image
//! (`2886:0022`). The roles are those of the channels as the chip routes them:
//! as found, `beam0,beam1,mic0,mic1,mic2,mic3`, where `beam0` is the chip's
//! conference beam and `beam1` its speech-recognition beam, then the four raw
//! microphones. With `--op-all 12,0,1,0,1,2,7,3,1,1,1,3` the playback reference
//! is on channel 0, and the roles are `reference,beam1,mic0,mic1,mic2,mic3`.
//!
//! The capture's PCM is opened first and held, not started, while the chip is
//! read: its routing (`AUDIO_MGR_OP_ALL`) and packing (`AUDIO_MGR_OP_PACKED`)
//! go out as `routing_read`, and the roles of channels 0 and 1 are checked
//! against the routing, the one read or the one given by `--op-all`; the roles
//! of channels 2 to 5 are taken as given. With `--op-all`, this process writes
//! to the chip: that one register, volatile, read back (`routing_written`), and
//! after the capture put back as it was found (`routing_restored` or
//! `routing_restore_failed`) before the PCM is closed. A process killed
//! outright puts nothing back; a power cycle returns the board to its stored
//! routing.
//!
//! Then, with the PCM still open and not started and the routing checked or
//! written, the chip's state is read once: seventeen registers, through an
//! opening of the node of its own that cannot write. No transfer begins once
//! the stop signal has come or two seconds have passed since the first, so
//! the read ends within 3.01 s. No outcome of it stops the capture: what was
//! read, or why it could not be, is stated in the header of every file of the
//! series and in `capture_started`, and a read that failed or was cut short
//! is also told on stderr. The chip is not read again.
//!
//! The account must be able to open the chip's usbfs node,
//! `/dev/bus/usb/<bus>/<address>`, read-write; a read needs that too.
//!
//! Event lines on stdout, prose on stderr. Exit status 0 after
//! `capture_stopped` with the routing as found and the last file ended and
//! synced; 1 after `capture_failed`, a recording's failures among
//! them, after `playback_failed`, after
//! `routing_refused` (nothing is captured) or when the routing was not put
//! back, or when the graphs would not load (told on stderr, before any line),
//! 2 for a command line it does not understand, a front end or a wake
//! configuration it refuses among them. A routing that was not
//! put back is also told on stderr, so that an operator whose reader of stdout
//! has gone still sees it. SIGINT, SIGTERM and SIGHUP stop the capture, and
//! the routing is put back; a SIGHUP ignored at start, as under `nohup`, is
//! ignored.
//!
//! **Clocks.** With the wake flags, the scoring is told the epoch this
//! process minted directly before the card is opened, of the capture's
//! clock, `--clock-id` at `--rate`, and no other: the beams and the captured
//! microphones are on that clock in that epoch. Every wake line carries its
//! stream, that epoch and its span; `ts_ms` is the host's wall clock.

mod cli;
mod front;
#[cfg(test)]
mod front_tests;
mod play;
#[cfg(test)]
mod recorded_tests;
mod recording;
mod run;
#[cfg(test)]
mod runtimes_tests;
#[cfg(test)]
mod scripted;
#[cfg(test)]
mod series_tests;
#[cfg(test)]
mod wake_tests;

use std::ffi::OsString;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use alsa_pcm::{Capture, PROC, Playback, SYS, clock_pair};
use audio_input::{ChannelLevel, ClockPair};
use brenn_stage::EpochId;
use capture_lines::{CaptureLines, FailReason};
use capture_recorder::{DestinationError, RecordDir};
use cli::{Args, RecordArgs};
use event_lines::{Lines, note};
use frame_log::{DeviceState, Epoch, Timebase};
use front::{Behind, Front};
use http_synthesiser::{Budgets, HttpSynthesiser, Params as SynthParams};
use openwakeword::{OwwGraphs, OwwModels};
use play::{Plays, Schedule};
use playback_lines::FailReason as PlaybackFail;
use route_lines::RefuseReason;
use xvf_routing::NotRestored;
use xvf3800_usb::DEV_BUS_USB;
use xvf3800_usb::sysfs::UsbDevice;

const PROGRAM: &str = "flex_capture";

/// openWakeWord's three graphs, embedded: loaded only with the wake flags.
// TODO(reuse-embedded-graphs-const-copied-into-a-second-binary): this const
// and its `compile_data`/`rustc_env` stanza are also in `wake_score`,
// `aec_beams_replay` and `oww_test_data`.
const GRAPHS: OwwGraphs<'static> = OwwGraphs {
    melspectrogram: include_bytes!(env!("OWW_MELSPECTROGRAM")),
    embedding: include_bytes!(env!("OWW_EMBEDDING_MODEL")),
    wake_head: include_bytes!(env!("OWW_HEY_JARVIS")),
};

/// Exit status for a command line not understood.
const USAGE_ERROR: u8 = 2;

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
/// the host's boot identity read under `proc_root`, and `graphs` loaded when
/// the wake flags are given. Returns the exit status.
fn main_with<W: Write>(args: &[OsString], out: W, proc_root: &Path, graphs: &OwwGraphs<'_>) -> u8 {
    let args = match cli::parse(args) {
        Ok(args) => args,
        Err(why) => {
            note(PROGRAM, format_args!("{why}\n{}", cli::usage()));
            return USAGE_ERROR;
        }
    };
    let built = match &args.front {
        None => None,
        Some(f) => {
            let wake = match &f.wake {
                None => None,
                Some(wake) => match OwwModels::from_bytes(graphs) {
                    Ok(models) => Some((wake, models)),
                    Err(e) => {
                        note(PROGRAM, format_args!("loading the graphs: {e}"));
                        return run::FAILED;
                    }
                },
            };
            match front::build(&args, &f.args, wake) {
                Ok(built) => Some(built),
                Err(why) => {
                    note(PROGRAM, format_args!("{why}\n{}", cli::usage()));
                    return USAGE_ERROR;
                }
            }
        }
    };
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, out));
    let file = match args.play.as_ref().map(|p| play::load(p, args.rate_hz)) {
        None => None,
        Some(Ok(file)) => Some(file),
        Some(Err(detail)) => {
            return playback_failed(&mut lines, PlaybackFail::File, &detail);
        }
    };
    let text = match &args.say {
        None => None,
        Some(say) => {
            let mut synthesiser = match HttpSynthesiser::new(SynthParams {
                url: say.url.clone(),
                model: say.model.clone(),
                voice: say.voice.clone(),
                rate_hz: args.rate_hz,
                budgets: Budgets::PORTED,
            }) {
                Ok(synthesiser) => synthesiser,
                Err(why) => {
                    note(PROGRAM, format_args!("{why}\n{}", cli::usage()));
                    return USAGE_ERROR;
                }
            };
            // TODO(synthesiser-request-in-flight): the request blocks until it
            // has ended, and only its end is written.
            match play::synthesise(say, args.rate_hz, &mut synthesiser, lines.lines()) {
                Ok(text) => Some(text),
                Err(detail) => {
                    return playback_failed(&mut lines, PlaybackFail::Synthesis, &detail);
                }
            }
        }
    };
    let schedule = Schedule::of(file, text);
    let record_dir = match RecordDir::open(Path::new(&args.record.dir)) {
        Ok(dir) => dir,
        Err(e) => return destination_failed(&mut lines, &e),
    };
    let front_lines = match &args.front {
        None => None,
        Some(front) => match front_end_lines::open_lines_out(&front.args.lines_out) {
            Ok(file) => Some(file),
            Err(detail) => {
                lines.failed_as(FailReason::Destination, &detail, None, clock_pair());
                return run::FAILED;
            }
        },
    };
    let stop = stop_signal::install();
    let spec = args.spec();
    let mut levels = vec![ChannelLevel::default(); spec.channels()];
    let host_boot_id = match alsa_pcm::boot_id(proc_root) {
        Ok(id) => id,
        Err(e) => {
            let detail = format!("the host's boot identity could not be read: {e}");
            lines.failed_as(FailReason::Open, &detail, None, clock_pair());
            return run::FAILED;
        }
    };
    let epoch_id = capture_recorder::epoch_id();
    let first_seen = clock_pair();
    let front = built
        .zip(front_lines)
        .zip(args.front.as_ref())
        .map(|((built, file), flags)| {
            Front::new(
                built,
                EpochId(epoch_id),
                flags.queue_blocks,
                Lines::new(PROGRAM, file),
            )
        });
    let mut capture = match run::opened(Capture::open_card(&args.card, spec), &mut lines) {
        Ok(capture) => capture,
        Err(status) => return status,
    };
    let timebase = timebase(&args.record, epoch_id, first_seen, host_boot_id);
    let card = capture
        .opened()
        .card
        .clone()
        .expect("a capture opened by card name records its card");
    let mut plays = match schedule {
        None => None,
        Some(schedule) => {
            match Playback::open_device(&card.hw_device(), play::spec(args.rate_hz)) {
                Ok(playback) => {
                    let opened = playback.opened().clone();
                    Some(Plays::new(schedule, playback, opened))
                }
                Err(e) => return playback_failed(&mut lines, PlaybackFail::of(&e), &e),
            }
        }
    };
    let device = match xvf_route::flex_device(&card, Path::new(SYS)) {
        Ok(device) => device,
        Err(why) => return refused(&mut lines, RefuseReason::NotFlex, &why),
    };
    let dev_bus_usb = Path::new(DEV_BUS_USB);
    let Some(op_all) = &args.op_all else {
        let mut reader = match xvf3800_usb::open_reader(&device, dev_bus_usb) {
            Ok(reader) => reader,
            Err(e) => return refused(&mut lines, RefuseReason::Open, &e),
        };
        let node = PathBuf::from(reader.node_path());
        if route_lines::check(&mut reader, &node, &args.roles, lines.lines()).is_none() {
            return run::FAILED;
        }
        return captured(
            &args,
            record_dir,
            &device,
            &mut capture,
            &mut levels,
            stop,
            &mut lines,
            plays.as_mut(),
            timebase,
            front,
        );
    };
    let mut writer = match xvf_route::open_writer(&device, dev_bus_usb) {
        Ok(writer) => writer,
        Err(e) => return refused(&mut lines, RefuseReason::Open, &e),
    };
    let node = PathBuf::from(writer.node_path());
    let Some(routed) = route_lines::apply(
        &mut writer,
        &node,
        op_all,
        &args.roles,
        unrestored,
        lines.lines(),
    ) else {
        return run::FAILED;
    };
    let status = captured(
        &args,
        record_dir,
        &device,
        &mut capture,
        &mut levels,
        stop,
        &mut lines,
        plays.as_mut(),
        timebase,
        front,
    );
    if route_lines::restore(routed, unrestored, lines.lines()) {
        status
    } else {
        run::FAILED
    }
}

/// The record's timebase: `record`'s stream key and clock identity, the epoch
/// `epoch_id` first seen at `first_seen`'s `CLOCK_REALTIME` reading, and the
/// boot `host_boot_id`. `first_seen`'s monotonic reading is not used.
fn timebase(
    record: &RecordArgs,
    epoch_id: u64,
    first_seen: ClockPair,
    host_boot_id: String,
) -> Timebase {
    Timebase {
        stream_key: record.stream_key,
        clock_id: record.clock_id,
        epoch: Epoch::new(epoch_id, first_seen.wall_us),
        host_boot_id,
    }
}

/// The capture, recorded in `record_dir` and playing `plays` when given: the
/// device's state read once, the recording assembled with it and with
/// `timebase` (the epoch minted directly before the capture's PCM was opened,
/// first seen at the wall reading taken directly after it was minted, and the
/// boot of this host), its series opened, each deletion that makes as
/// `capture_pruned`, then the stream run, with `front` behind it when given.
/// Returns the exit status; a recording refused is `capture_failed` and
/// [`run::FAILED`] before the stream starts.
#[allow(clippy::too_many_arguments)]
fn captured<'s, W: Write>(
    args: &Args,
    record_dir: RecordDir,
    device: &UsbDevice,
    capture: &mut Capture<'s>,
    levels: &mut [ChannelLevel],
    stop: &AtomicBool,
    lines: &mut CaptureLines<W>,
    plays: Option<&mut Plays<Playback>>,
    timebase: Timebase,
    front: Option<Front<Behind<File>>>,
) -> u8 {
    let record = &args.record;
    let card = capture
        .opened()
        .card
        .as_ref()
        .expect("a capture opened by card name records its card");
    let reading = xvf_device_state::read_device(
        card.index,
        Path::new(SYS),
        |device| xvf3800_usb::open_reader(device, Path::new(DEV_BUS_USB)),
        clock_pair,
        stop,
        xvf3800_usb::ReadError::interrupted,
    );
    note_reading(&reading.state);
    let recording = match recording::recording(
        args,
        card,
        capture.opened(),
        device,
        reading,
        capture_recorder::record_id(),
        timebase,
    ) {
        Ok(recording) => recording,
        Err(detail) => {
            lines.failed_as(FailReason::Open, &detail, None, clock_pair());
            return run::FAILED;
        }
    };
    match run::open_record(
        record_dir,
        record.limits,
        recording,
        capture_recorder::STOP_BOUND,
        lines,
    ) {
        Ok(record) => run::run(capture, levels, stop, lines, record, plays, front),
        Err(status) => status,
    }
}

/// A device state that could not be read, or whose read was cut short: one
/// line of prose on stderr. The capture goes on either way.
fn note_reading(state: &DeviceState) {
    if let Some(line) = reading_note(state) {
        note(PROGRAM, format_args!("{line}"));
    }
}

/// The line [`note_reading`] writes for `state`, or `None` when it writes none.
fn reading_note(state: &DeviceState) -> Option<String> {
    match state {
        DeviceState::Unavailable { detail, .. } => Some(format!(
            "the device's state could not be read: {detail}; the capture goes on and its record says so"
        )),
        DeviceState::CutShort { detail, .. } => Some(format!(
            "the device's state read was cut short: {detail}; the capture goes on and its record says so"
        )),
        DeviceState::NotAttempted { .. } | DeviceState::Read { .. } => None,
    }
}

/// `playback_failed` for a file, a text or a stream refused before the
/// capture started; the exit status [`run::FAILED`].
fn playback_failed<W: Write>(
    lines: &mut CaptureLines<W>,
    reason: PlaybackFail,
    detail: &dyn std::fmt::Display,
) -> u8 {
    playback_lines::failed(lines.lines(), reason, detail, None, clock_pair());
    run::FAILED
}

/// `capture_failed` for a destination refused before the stream started; the
/// exit status [`run::FAILED`].
fn destination_failed<W: Write>(lines: &mut CaptureLines<W>, error: &DestinationError) -> u8 {
    lines.failed_as(
        FailReason::from(error),
        &error.to_string(),
        None,
        clock_pair(),
    );
    run::FAILED
}

/// `routing_refused` on `lines`; the exit status of a process that does not
/// capture.
fn refused<W: Write>(
    lines: &mut CaptureLines<W>,
    reason: RefuseReason,
    detail: &dyn std::fmt::Display,
) -> u8 {
    route_lines::refused(lines.lines(), reason, detail);
    run::FAILED
}

/// A restore of the routing that failed, after a write that did not take, after
/// the capture, or by a guard dropped during a panic: one line of prose on
/// stderr.
fn unrestored(not: &NotRestored) {
    note(PROGRAM, format_args!("{not}"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use loopback_http::{Behavior, Server};

    /// The seven recording flags, recording into `dir`.
    fn record_flags(dir: &Path) -> Vec<OsString> {
        [
            "--record-dir",
            dir.to_str().unwrap(),
            "--record-budget-bytes",
            "41943040",
            "--record-file-bytes",
            "8388608",
            "--pod-id",
            "flex-bench",
            "--build-commit",
            "0123456789abcdef0123456789abcdef01234567",
            "--stream-key",
            "7",
            "--clock-id",
            "3",
        ]
        .iter()
        .map(OsString::from)
        .collect()
    }

    #[test]
    fn a_command_line_it_does_not_understand_exits_2_with_usage() {
        let dir = tempfile::tempdir().unwrap();
        let whole = |args: &[&str]| {
            let mut args: Vec<OsString> = args.iter().map(OsString::from).collect();
            args.extend(record_flags(dir.path()));
            args
        };
        let mut lines: Vec<Vec<OsString>> = [
            &[][..],
            &["--card", "x"][..],
            &["--card", "x", "--card", "y"][..],
            &["--bogus"][..],
        ]
        .iter()
        .map(|args| args.iter().map(OsString::from).collect())
        .collect();
        lines.extend([
            whole(&[
                "--card",
                "x",
                "--rate",
                "16000",
                "--format",
                "s16_le",
                "--roles",
                "mic0,mic0",
            ]),
            whole(&[
                "--card",
                "x",
                "--rate",
                "16000",
                "--format",
                "s16_le",
                "--roles",
                "reference,beam1,mic0,mic1,mic2,mic3",
                "--op-all",
                "12,0,1,0,1,2,7,3,1,1,1,9",
            ]),
        ]);
        for args in &lines {
            let mut out = Vec::new();
            assert_eq!(
                main_with(args, &mut out, Path::new(PROC), &GRAPHS),
                USAGE_ERROR,
                "{args:?}"
            );
            assert!(out.is_empty(), "{args:?}");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_recording_flag_missing_or_a_size_refused_exits_2_before_the_directory_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        let earlier = dir
            .path()
            .join("0000000001-0123456789abcdef0123456789abcdef-0000000000.flog");
        std::fs::write(&earlier, b"an earlier recording").unwrap();
        let base: Vec<OsString> = [
            "--card",
            "x",
            "--rate",
            "16000",
            "--format",
            "s16_le",
            "--roles",
            "beam0,beam1,mic0,mic1,mic2,mic3",
        ]
        .iter()
        .map(OsString::from)
        .collect();
        let flags = record_flags(dir.path());
        let mut lines: Vec<Vec<OsString>> = Vec::new();
        // Without each recording flag, and without them all.
        for missing in (0..flags.len()).step_by(2) {
            let mut args = base.clone();
            for (i, pair) in flags.chunks(2).enumerate() {
                if i * 2 != missing {
                    args.extend_from_slice(pair);
                }
            }
            lines.push(args);
        }
        lines.push(base.clone());
        // A size that is not a decimal count, and each pair the limits refuse.
        for (flag, value) in [
            ("--record-budget-bytes", "40M"),
            ("--record-file-bytes", "-1"),
            ("--record-file-bytes", "524359"),
            ("--record-budget-bytes", "16777215"),
        ] {
            let mut args = base.clone();
            for pair in flags.chunks(2) {
                if pair[0] == flag {
                    args.extend([pair[0].clone(), value.into()]);
                } else {
                    args.extend_from_slice(pair);
                }
            }
            lines.push(args);
        }
        for args in &lines {
            let mut out = Vec::new();
            assert_eq!(
                main_with(args, &mut out, Path::new(PROC), &GRAPHS),
                USAGE_ERROR,
                "{args:?}"
            );
            assert!(out.is_empty(), "{args:?}");
        }
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(left, std::slice::from_ref(&earlier));
        assert_eq!(std::fs::read(&earlier).unwrap(), b"an earlier recording");
    }

    /// The process on a card no name matches, recorded into `dir`: a check
    /// that reached the card would fail with `select` and the cards it found.
    fn recorded_to(dir: &Path) -> (u8, Vec<serde_json::Value>) {
        recorded_under(dir, Path::new(PROC))
    }

    /// [`recorded_to`] with the boot identity read under `proc_root`.
    fn recorded_under(dir: &Path, proc_root: &Path) -> (u8, Vec<serde_json::Value>) {
        let args = record_flags_on_a_card(dir);
        let mut written = Vec::new();
        let status = main_with(&args, &mut written, proc_root, &GRAPHS);
        let lines = std::str::from_utf8(&written)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        (status, lines)
    }

    #[test]
    fn a_boot_identity_that_cannot_be_read_fails_open_before_the_card_and_records_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let proc_root = tempfile::tempdir().unwrap();
        let (status, lines) = recorded_under(dir.path(), proc_root.path());
        assert_eq!(status, run::FAILED);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["event"], "capture_failed");
        assert_eq!(lines[0]["reason"], "open");
        assert!(lines[0].get("cards").is_none(), "{}", lines[0]);
        let detail = lines[0]["detail"].as_str().unwrap();
        assert!(
            detail.starts_with("the host's boot identity could not be read: "),
            "{detail}"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn the_timebase_takes_each_identity_from_its_own_flag_and_the_wall_reading() {
        let args = cli::parse(&record_flags_on_a_card(Path::new("unused"))).unwrap();
        assert_eq!(
            (args.record.stream_key, args.record.clock_id),
            (7, 3),
            "the flags this test relies on"
        );
        let first_seen = ClockPair {
            mono_us: 11,
            wall_us: 1_794_000_000_000_000,
        };
        let boot = "5f4c3887-6e7d-4daf-aa85-8b3d3ff103a7";
        let timebase = timebase(
            &args.record,
            0x0123_4567_89ab_cdef,
            first_seen,
            boot.to_owned(),
        );
        assert_eq!(
            timebase,
            Timebase {
                stream_key: 7,
                clock_id: 3,
                epoch: Epoch::new(0x0123_4567_89ab_cdef, 1_794_000_000_000_000),
                host_boot_id: boot.to_owned(),
            }
        );
    }

    /// A whole command line on a card no name matches, recording into `dir`.
    fn record_flags_on_a_card(dir: &Path) -> Vec<OsString> {
        let mut args: Vec<OsString> = [
            "--card",
            "no card is named this",
            "--rate",
            "16000",
            "--format",
            "s16_le",
            "--roles",
            "beam0,beam1,mic0,mic1,mic2,mic3",
        ]
        .iter()
        .map(OsString::from)
        .collect();
        args.extend(record_flags(dir));
        args
    }

    /// One `capture_failed`, reason `destination`, naming `dir` and `why`:
    /// the card was never looked for.
    fn assert_refused_as_destination(
        status: u8,
        lines: &[serde_json::Value],
        dir: &Path,
        why: &str,
    ) {
        assert_eq!(status, run::FAILED);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["event"], "capture_failed");
        assert_eq!(lines[0]["reason"], "destination");
        assert!(lines[0].get("cards").is_none(), "{}", lines[0]);
        let detail = lines[0]["detail"].as_str().unwrap();
        assert!(
            detail.starts_with(&format!("{} cannot take a recording: ", dir.display())),
            "{detail}"
        );
        assert!(detail.ends_with(why), "{detail}");
    }

    #[test]
    fn a_missing_directory_or_a_file_is_refused_before_the_card_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let (status, lines) = recorded_to(&missing);
        assert_refused_as_destination(status, &lines, &missing, "no directory is there");
        assert!(!missing.exists());

        let file = dir.path().join("capture.flog");
        std::fs::write(&file, b"an earlier capture").unwrap();
        let (status, lines) = recorded_to(&file);
        assert_refused_as_destination(status, &lines, &file, "it is not a directory");
        assert_eq!(std::fs::read(&file).unwrap(), b"an earlier capture");
    }

    #[test]
    fn a_directory_another_recorder_holds_is_refused_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let held = RecordDir::open(dir.path()).unwrap();
        let (status, lines) = recorded_to(dir.path());
        assert_refused_as_destination(status, &lines, dir.path(), "another recorder holds it");
        drop(held);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_directory_this_process_cannot_write_is_refused_and_left_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let ro = dir.path().join("ro");
        std::fs::create_dir(&ro).unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
        let (status, lines) = recorded_to(&ro);
        let created = std::fs::File::create_new(ro.join("probe")).map(|_| ());
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
        // An account that may write anywhere is refused nothing; the card is
        // then looked for and not found.
        if created.is_err() {
            assert_refused_as_destination(
                status,
                &lines,
                &ro,
                "it cannot be written and searched: Permission denied (os error 13)",
            );
            assert_eq!(std::fs::read_dir(&ro).unwrap().count(), 0);
        }
    }

    /// The process on a card no name matches, playing `wav` at `play_at`: a
    /// check that reached the card would fail with `capture_failed`.
    fn played(wav: &Path, play_at: Option<&str>) -> (u8, Vec<serde_json::Value>) {
        let mut args: Vec<OsString> = [
            "--card",
            "no card is named this",
            "--rate",
            "16000",
            "--format",
            "s16_le",
            "--roles",
            "beam0,beam1,mic0,mic1,mic2,mic3",
            "--play",
            wav.to_str().unwrap(),
        ]
        .iter()
        .map(OsString::from)
        .collect();
        args.extend(record_flags(wav.parent().unwrap()));
        if let Some(at) = play_at {
            args.extend(["--play-at".into(), at.into()]);
        }
        let mut written = Vec::new();
        let status = main_with(&args, &mut written, Path::new(PROC), &GRAPHS);
        let lines = std::str::from_utf8(&written)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        (status, lines)
    }

    fn wav(path: &Path, rate: u32, channels: u16, frames: usize) {
        let spec = hound::WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(path, spec).unwrap();
        for _ in 0..frames * usize::from(channels) {
            w.write_sample(0i16).unwrap();
        }
        w.finalize().unwrap();
    }

    fn assert_refused_as_file(status: u8, lines: &[serde_json::Value], wav: &Path) {
        assert_eq!(status, run::FAILED);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["event"], "playback_failed");
        assert_eq!(lines[0]["reason"], "file");
        assert!(lines[0].get("play").is_none(), "{}", lines[0]);
        let detail = lines[0]["detail"].as_str().unwrap();
        assert!(detail.contains(wav.to_str().unwrap()), "{detail}");
    }

    #[test]
    fn a_file_that_cannot_be_played_is_refused_before_the_card_is_opened() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.wav");
        let (status, lines) = played(&missing, None);
        assert_refused_as_file(status, &lines, &missing);

        let not_wav = dir.path().join("not.wav");
        std::fs::write(&not_wav, b"not a WAV file").unwrap();
        let (status, lines) = played(&not_wav, None);
        assert_refused_as_file(status, &lines, &not_wav);

        let other_rate = dir.path().join("8k.wav");
        wav(&other_rate, 8000, 1, 80);
        let (status, lines) = played(&other_rate, None);
        assert_refused_as_file(status, &lines, &other_rate);

        let three = dir.path().join("three.wav");
        wav(&three, 16_000, 3, 160);
        let (status, lines) = played(&three, None);
        assert_refused_as_file(status, &lines, &three);
    }

    #[test]
    fn starts_closer_than_the_file_is_long_reach_the_card() {
        let dir = tempfile::tempdir().unwrap();
        let two_seconds = dir.path().join("2s.wav");
        wav(&two_seconds, 16_000, 1, 32_000);
        for at in ["10,12", "10,13"] {
            let (status, lines) = played(&two_seconds, Some(at));
            assert_eq!(status, run::FAILED, "{at}");
            assert_eq!(lines.len(), 1, "{at}: {lines:?}");
            assert_eq!(lines[0]["event"], "capture_failed", "{at}");
        }
    }

    /// A one-channel 16-bit WAV of `frames` frames at `rate`, as bytes.
    fn wav_bytes(rate: u32, frames: usize) -> Vec<u8> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mut w = hound::WavWriter::new(&mut bytes, spec).unwrap();
        for i in 0..frames {
            w.write_sample(i as i16).unwrap();
        }
        w.finalize().unwrap();
        bytes.into_inner()
    }

    /// A `200 OK` answering with `wav`, sent chunked with no length, as the
    /// speech service sends one.
    fn wav_reply(wav: Vec<u8>) -> Behavior {
        Behavior::Chunked("audio/wav", wav)
    }

    /// The process on a card no name matches, recording into `dir`, saying
    /// "Hello there." through the service at `url`.
    fn said(dir: &Path, url: &str) -> (u8, Vec<serde_json::Value>) {
        let mut args = record_flags_on_a_card(dir);
        args.extend(
            [
                "--say",
                "Hello there.",
                "--say-url",
                url,
                "--say-model",
                "kokoro",
                "--say-voice",
                "af_heart",
            ]
            .map(OsString::from),
        );
        let mut written = Vec::new();
        let status = main_with(&args, &mut written, Path::new(PROC), &GRAPHS);
        let lines = std::str::from_utf8(&written)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        (status, lines)
    }

    #[test]
    fn a_text_is_synthesised_once_before_the_card_is_looked_for() {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::start(wav_reply(wav_bytes(16_000, 1600)));
        let (status, lines) = said(dir.path(), server.url());
        assert_eq!(status, run::FAILED);
        let events: Vec<&str> = lines.iter().map(|l| l["event"].as_str().unwrap()).collect();
        assert_eq!(events, ["speech_synthesised", "capture_failed"]);
        assert_eq!(lines[0]["text"], "Hello there.");
        assert_eq!(lines[0]["model"], "kokoro");
        assert_eq!(lines[0]["voice"], "af_heart");
        assert_eq!(lines[0]["rate_hz"], 16_000);
        assert_eq!(lines[0]["channels"], 1);
        assert_eq!(lines[0]["frames"], 1600);
        assert_eq!(server.requests().len(), 1);
    }

    /// One `playback_failed` with `synthesis`, its detail starting `kind`:
    /// the card was never looked for.
    fn assert_refused_as_synthesis(status: u8, lines: &[serde_json::Value], kind: &str) {
        assert_eq!(status, run::FAILED);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["event"], "playback_failed");
        assert_eq!(lines[0]["reason"], "synthesis");
        let detail = lines[0]["detail"].as_str().unwrap();
        assert!(detail.starts_with(&format!("{kind}: ")), "{detail}");
    }

    #[test]
    fn a_service_that_refuses_or_answers_at_another_rate_fails_before_the_card() {
        let dir = tempfile::tempdir().unwrap();
        let refusing = Server::start(Behavior::Status(500, "boom"));
        let (status, lines) = said(dir.path(), refusing.url());
        assert_refused_as_synthesis(status, &lines, "refused");
        assert_eq!(lines[0]["detail"], "refused: status 500: boom");

        let other_rate = Server::start(wav_reply(wav_bytes(24_000, 2400)));
        let (status, lines) = said(dir.path(), other_rate.url());
        assert_refused_as_synthesis(status, &lines, "unreadable");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn an_https_service_is_a_usage_error() {
        let dir = tempfile::tempdir().unwrap();
        let (status, lines) = said(dir.path(), "https://127.0.0.1:8000");
        assert_eq!(status, USAGE_ERROR);
        assert!(lines.is_empty(), "{lines:?}");
    }

    #[test]
    fn a_dangling_link_as_the_directory_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let link = dir.path().join("rec");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let (status, lines) = recorded_to(&link);
        assert_refused_as_destination(status, &lines, &link, "no directory is there");
        assert!(!target.exists(), "the link's target was created");
    }

    /// The bench's front-end flags, the lines going to `lines_out`.
    fn front_flags(lines_out: &Path) -> Vec<OsString> {
        [
            "--cancelled-stream-key",
            "8",
            "--beams-stream-key",
            "9",
            "--canceller-partitions",
            "16",
            "--canceller-drift",
            "0.99999",
            "--array-mics",
            "4",
            "--array-spacing-frames",
            "1.54",
            "--beam-angles-deg",
            "30,90,150",
            "--retain-frames",
            "16000",
            "--reference-block-frames",
            "256",
            "--reference-floor",
            "0",
            "--front-end-queue-blocks",
            "100",
            "--front-end-lines",
            "summary",
            "--front-end-lines-out",
            lines_out.to_str().unwrap(),
        ]
        .iter()
        .map(OsString::from)
        .collect()
    }

    /// A whole command line with the front end, on a card no name matches,
    /// roles `roles`, `flag` given `value`.
    fn fronted(dir: &Path, roles: &str, flag: &str, value: &str) -> Vec<OsString> {
        let mut args: Vec<OsString> = [
            "--card",
            "no card is named this",
            "--rate",
            "16000",
            "--format",
            "s16_le",
            "--roles",
            roles,
        ]
        .iter()
        .map(OsString::from)
        .collect();
        args.extend(record_flags(dir));
        let mut front = front_flags(&dir.join("front.jsonl"));
        if let Some(at) = front.iter().position(|w| w == flag) {
            front[at + 1] = value.into();
        }
        args.extend(front);
        args
    }

    const REFERENCE_ROLES: &str = "reference,beam1,mic0,mic1,mic2,mic3";

    #[test]
    fn a_front_end_its_pipeline_refuses_exits_2_before_the_directory_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        for (roles, flag, value, why) in [
            (
                "beam0,beam1,mic0,mic1,mic2,mic3",
                "",
                "",
                "the front end: the stream has no playback reference",
            ),
            (
                REFERENCE_ROLES,
                "--array-mics",
                "5",
                "the front end: the stream has no channel mic4",
            ),
            (
                REFERENCE_ROLES,
                "--cancelled-stream-key",
                "7",
                "the front end: ",
            ),
            (
                REFERENCE_ROLES,
                "--retain-frames",
                "274",
                "the front end: a retention of 274 frames is not above the stages' lags, 274 frames",
            ),
            (
                REFERENCE_ROLES,
                "--array-spacing-frames",
                "0",
                "--array-mics 4 --array-spacing-frames 0: ",
            ),
            (
                REFERENCE_ROLES,
                "--canceller-partitions",
                "0",
                "the front end: the canceller: ",
            ),
            (
                REFERENCE_ROLES,
                "--beam-angles-deg",
                "181",
                "--beam-angles-deg ",
            ),
        ] {
            let args = fronted(dir.path(), roles, flag, value);
            let mut out = Vec::new();
            assert_eq!(
                main_with(&args, &mut out, Path::new(PROC), &GRAPHS),
                USAGE_ERROR,
                "{why}"
            );
            assert!(out.is_empty(), "{why}");
            let built = cli::parse(&args)
                .map(|a| front::build(&a, &a.front.as_ref().unwrap().args, None).err());
            let refusal = match built {
                Ok(Some(refusal)) | Err(refusal) => refusal,
                Ok(None) => panic!("{why}: the front end was built"),
            };
            assert!(refusal.starts_with(why), "{refusal}");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_retention_one_above_the_lags_is_taken_and_the_lines_file_opened() {
        let dir = tempfile::tempdir().unwrap();
        let args = fronted(dir.path(), REFERENCE_ROLES, "--retain-frames", "275");
        let mut written = Vec::new();
        let status = main_with(&args, &mut written, Path::new(PROC), &GRAPHS);
        assert_eq!(status, run::FAILED);
        let lines: Vec<serde_json::Value> = std::str::from_utf8(&written)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["event"], "capture_failed");
        assert_ne!(lines[0]["reason"], "destination");
        let front_lines = dir.path().join("front.jsonl");
        assert_eq!(
            std::fs::read(&front_lines).unwrap(),
            b"",
            "created, nothing written"
        );
    }

    /// The wake flags: the word, threshold 0.5, 0 dB, microphone `mic`.
    fn wake_flags(mic: &str) -> Vec<OsString> {
        [
            "--wake-word",
            "hey_jarvis",
            "--wake-threshold",
            "0.5",
            "--wake-gain-db",
            "0",
            "--wake-mic",
            mic,
        ]
        .iter()
        .map(OsString::from)
        .collect()
    }

    /// The stages' lags of [`front_flags`] over [`REFERENCE_ROLES`] at
    /// 16 kHz, plus `WAKE_HEARD_SAMPLES`: frames of the capture's clock.
    const WAKE_LAGS: u64 = 274 + openwakeword::WAKE_HEARD_SAMPLES;

    /// A 16 kHz period, in frames.
    const PERIOD_16K: u64 = 320;

    /// `args` exit 2 with nothing on stdout, the directory left empty and
    /// so the card unopened, and `why` the refusal [`cli::parse`] or
    /// [`front::build`] gives.
    fn assert_wake_refused(args: &[OsString], dir: &Path, why: &str) {
        let mut out = Vec::new();
        assert_eq!(
            main_with(args, &mut out, Path::new(PROC), &GRAPHS),
            USAGE_ERROR,
            "{why}"
        );
        assert!(out.is_empty(), "{why}");
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0, "{why}");
        let refusal = match cli::parse(args) {
            Err(refusal) => refusal,
            Ok(a) => {
                let f = a.front.as_ref().unwrap();
                let wake = f.wake.as_ref().map(|w| (w, oww_test_data::models()));
                match front::build(&a, &f.args, wake) {
                    Err(refusal) => refusal,
                    Ok(_) => panic!("{why}: the front end was built"),
                }
            }
        };
        assert_eq!(refusal, why);
    }

    #[test]
    fn wake_flags_that_cannot_run_exit_2_before_anything_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        let plain = fronted(dir.path(), REFERENCE_ROLES, "", "");
        let front_len = front_flags(&dir.path().join("front.jsonl")).len();
        let unfronted = &plain[..plain.len() - front_len];
        let with = |base: &[OsString], wake: &[OsString]| [base, wake].concat();

        assert_wake_refused(
            &with(unfronted, &wake_flags("0")),
            dir.path(),
            "--wake-word is given without the front-end flags",
        );
        let wake = wake_flags("0");
        for (i, flag) in wake_scoring_front_end::FLAGS.iter().enumerate() {
            let fewer: Vec<OsString> = wake
                .chunks(2)
                .enumerate()
                .filter(|(at, _)| *at != i)
                .flat_map(|(_, pair)| pair.to_vec())
                .collect();
            let given = wake_scoring_front_end::FLAGS[if i == 0 { 1 } else { 0 }];
            for base in [&plain[..], unfronted] {
                assert_wake_refused(
                    &with(base, &fewer),
                    dir.path(),
                    &format!("{flag} is required with {given}"),
                );
            }
        }
        assert_wake_refused(
            &with(&plain, &wake_flags("4")),
            dir.path(),
            "--wake-mic 4 is not below --array-mics 4",
        );
        let short = (WAKE_LAGS + PERIOD_16K - 1).to_string();
        assert_wake_refused(
            &with(
                &fronted(dir.path(), REFERENCE_ROLES, "--retain-frames", &short),
                &wake,
            ),
            dir.path(),
            &format!(
                "--retain-frames {short} lets the wake scoring take a block of at most {} \
                 frames and a period is {PERIOD_16K}: it must be at least {}",
                PERIOD_16K - 1,
                WAKE_LAGS + PERIOD_16K
            ),
        );
    }

    #[test]
    fn a_retention_that_takes_one_period_with_the_wake_flags_opens_the_lines_file() {
        let dir = tempfile::tempdir().unwrap();
        let least = (WAKE_LAGS + PERIOD_16K).to_string();
        let args = [
            fronted(dir.path(), REFERENCE_ROLES, "--retain-frames", &least),
            wake_flags("3"),
        ]
        .concat();
        let mut written = Vec::new();
        assert_eq!(
            main_with(&args, &mut written, Path::new(PROC), &GRAPHS),
            run::FAILED
        );
        let lines: Vec<serde_json::Value> = std::str::from_utf8(&written)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["event"], "capture_failed");
        assert_ne!(lines[0]["reason"], "destination");
        assert_eq!(std::fs::read(dir.path().join("front.jsonl")).unwrap(), b"");
    }

    #[test]
    fn graphs_that_will_not_load_exit_1_before_anything_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        let args = [
            fronted(dir.path(), REFERENCE_ROLES, "", ""),
            wake_flags("0"),
        ]
        .concat();
        let broken = OwwGraphs {
            melspectrogram: b"not a graph",
            ..GRAPHS
        };
        let mut written = Vec::new();
        assert_eq!(
            main_with(&args, &mut written, Path::new(PROC), &broken),
            run::FAILED
        );
        assert!(written.is_empty(), "{written:?}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_lines_file_that_will_not_open_is_a_destination_failure_before_the_card() {
        let dir = tempfile::tempdir().unwrap();
        let args = fronted(
            dir.path(),
            REFERENCE_ROLES,
            "--front-end-lines-out",
            dir.path().to_str().unwrap(),
        );
        let mut written = Vec::new();
        let status = main_with(&args, &mut written, Path::new(PROC), &GRAPHS);
        assert_eq!(status, run::FAILED);
        let lines: Vec<serde_json::Value> = std::str::from_utf8(&written)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["event"], "capture_failed");
        assert_eq!(lines[0]["reason"], "destination");
        assert!(lines[0].get("cards").is_none(), "{}", lines[0]);
        let detail = lines[0]["detail"].as_str().unwrap();
        assert!(
            detail.starts_with(&format!(
                "{} cannot take the front end's lines: ",
                dir.path().display()
            )),
            "{detail}"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_state_unread_or_cut_short_is_noted_and_any_other_is_not() {
        let unavailable = DeviceState::Unavailable {
            why: frame_log::UnavailableWhy::Open,
            detail: "permission denied".to_owned(),
            kind: Some("xvf3800".to_owned()),
            begun_mono_us: None,
            wall_us: None,
        };
        assert_eq!(
            reading_note(&unavailable).as_deref(),
            Some(
                "the device's state could not be read: permission denied; \
                 the capture goes on and its record says so"
            )
        );
        assert_eq!(
            reading_note(&scripted::cut_short_state(frame_log::CutShortWhy::Stopped)).as_deref(),
            Some(
                "the device's state read was cut short: scripted; \
                 the capture goes on and its record says so"
            )
        );
        assert_eq!(reading_note(&scripted::read_state()), None);
        let not_attempted = DeviceState::NotAttempted {
            why: frame_log::NotAttemptedWhy::NotUsb,
            detail: "card 2's device is not on USB".to_owned(),
        };
        assert_eq!(reading_note(&not_attempted), None);
    }
}
