//! `flex_capture`: capture every channel of a reSpeaker Flex until told to
//! stop, reporting the chip's routing and the stream's gaps, late runs and
//! levels as event lines, recording it as a series of frame logs under a byte
//! budget, and, when asked, playing a WAV file and a synthesised text through
//! the same card.
//!
//! ```text
//! flex_capture --settings <FILE>
//!     [--play <WAV> [--play-at <S[,S...]>]]
//!     [--say <TEXT> --say-url <URL> --say-model <MODEL> --say-voice <VOICE>
//!      [--say-at <S[,S...]>]]
//! ```
//!
//! The statement `--settings` names holds `[card]` and `[recording]`,
//! required, and `[relay]`, `flex_card`'s; `[front_end]` and
//! `[front_end_lines]`, `aec_beams_front_end`'s; and `[wake]`, `[[word]]`,
//! `[deciding]` and `[listening]`, `wake_scoring_front_end`'s. Any other
//! section is refused; `settings.example.toml` beside the process is a whole
//! one.
//!
//! With `[front_end]`, `[front_end_lines]` and `[relay]`, all or none, the
//! echo canceller and the fixed beams run behind the capture: the reference
//! and `mic0` to the array's last microphone are taken by role, the canceller
//! and the beams are configured as `[front_end]` says (angles in degrees
//! within `[0, 180]`, each ring holding `front_end.retain_frames` frames),
//! the reference's level is said over blocks of
//! `front_end.reference_block_frames` frames, active above the mean square
//! `front_end.reference_floor`, and the cancelled microphones and
//! the beams are streams of their own keys on the capture's clock. A front
//! end the pipeline refuses (a role missing, equal keys, a stage's refusal,
//! a retention not above the stages' lags) is a usage error. The file
//! `front_end_lines.out` is opened for appending, created if absent,
//! before the card; one that will not open is `capture_failed`, reason
//! `destination`. The front end runs on a thread of its own, behind a queue
//! of `relay.queue_blocks` blocks, at least 2, that the capture offers each block
//! to and never waits on; a block the queue does not take is handed to the
//! front end as a loss of its frames and recorded with a front-end loss
//! beside its audio. A front end for which no block is taken for
//! `relay.stall_frames` frames of offered blocks, above 0, because it is
//! blocked or does not keep up with the capture, is given up and its thread
//! left to itself: `front_end_failed`, the capture and its record
//! going on, `front_end_stopped` with the end `stalled`, and exit status 1.
//! `front_end_started`, `front_end_failed` and
//! `front_end_stopped` go to stdout; the front end's per-frame lines
//! (`front_end_depth`, `front_end_discontinuity`, `front_end_time`, and with
//! `messages` about 250 `front_end_observation` lines a second at 16 kHz
//! with four microphones and about 62 `front_end_reference` lines a second at
//! a reference block of 256 frames, and the wake lines below) go to the
//! file, which
//! must not be stdout, is never rotated, and is outside
//! `recording.budget_bytes`, which counts only the recording's series: with
//! the wake sections it takes 75 `wake_score` lines a second with five beams
//! and one microphone at 16 kHz, whatever `front_end_lines.detail` says.
//! `TODO(front-end-lines-file-unbounded-outside-the-recording-budget)`:
//! nothing bounds the file. A front end that fails or stalls leaves the
//! capture and its record running, and a run that otherwise stops cleanly
//! then exits 1.
//!
//! With `[wake]` and its one `[[word]]` too, only with the front end's
//! sections, every beam is scored for the wake word and claims it, and
//! microphone `wake.mic` of the captured microphones is scored and never
//! claims, on the front end's thread and inside each of its calls, through
//! `wake_scoring_front_end`. `wake_scoring_started` follows
//! `front_end_started` on stdout; `wake_score`, `wake_claim`,
//! `wake_crossing`, `wake_clipped` and `wake_reset` go to the lines file
//! among the front end's lines, at the point each was said, each
//! `front_end_discontinuity` followed by one `wake_reset` per scored stream;
//! `front_end_time` then includes the scorers, which run once per 1280-frame
//! chunk. A scorer too slow for the capture loses blocks to the front end as
//! any slow front end does. The scoring takes only a stream at 16 kHz, and
//! `front_end.retain_frames` must be at least the stages' lags plus the
//! wake heads' reach back (31 840 frames for heads of sixteen) plus one 20 ms period, the longest block a
//! capture hands; a configuration it refuses is a usage error, and a
//! block too long for the retention, or a scoring failure, fails the front
//! end.
//!
//! With `[deciding]` too, only with `[wake]`, the beams' claims are decided
//! by a wake policy for the one word scored, and each request is ruled on by
//! the arbiter for source `deciding.source`, which grants it: claims whose
//! spans end within `deciding.saying_frames` frames of the first are one
//! saying, and of a saying one claim, the highest score, is kept as a
//! `wake_request` and the rest are each a `wake_dropped`, as is a claim below
//! the word's `level_floor_db` floor. `wake_deciding_started` follows
//! `wake_scoring_started` on stdout; `wake_request`, `wake_dropped`,
//! `wake_grant` and `wake_refusal` go to the lines file among the rest. A
//! policy `[deciding]` and the word describe that the policy refuses is a
//! usage error, as is a `deciding.saying_frames` under which the beams
//! and `front_end.retain_frames` could leave more claims pending than the policy
//! holds, and a claim the policy refuses fails the front end as
//! a scoring failure does. A live run and `aec_beams_replay` over its
//! recording with the same sections write the same `wake_score`, `wake_claim`,
//! `wake_crossing`, `wake_clipped`, `wake_reset`, `wake_request`,
//! `wake_dropped`, `wake_grant`, `wake_refusal`, `front_end_observation`,
//! `front_end_depth` and `front_end_discontinuity` lines, in order, without
//! `ts_ms`, but where the replay states its limits.
//!
//! With `[listening]` too, only with `[deciding]`, each granted address
//! opens a window of utterance capture on the granted beam, and the speech
//! scorer reads that beam from the beams' ring at `listening.gain_db`.
//! `listening_started` follows `wake_deciding_started` on stdout;
//! `speech_probability`, `speech_clipped`, `listen_opened`, `speech_onset`,
//! `listen_held`, `utterance`, `utterance_withdrawn`, `utterance_settled` and
//! `listen_closed` go to the lines file among the rest. A rule `[listening]`
//! describes that capture refuses is a usage error, as is the section with a
//! word whose `meaning` is `"command"` or a `front_end.retain_frames` that
//! does not reach back as far as the listening reads, and a read that finds
//! its frames gone fails the front end.
//!
//! The binary embeds openWakeWord's front, its two graphs, through
//! `//sansio/openwakeword_graphs`, which are under CC BY-NC-SA 4.0 (see
//! `//sansio/openwakeword`'s `README.md`), and loads the front and, for each
//! `[[word]]`, the head in the file its `model` names, read and checked
//! through `//io/wake_head_files`, only with the wake sections, before the
//! directory is checked; a head that cannot be read or is refused is exit 1,
//! naming `word[<i>].model` and the path. It links ONNX Runtime either way, so it starts only
//! where `libonnxruntime.so.1` is found by a run path into its runfiles and
//! a C++ runtime is installed.
//!
//! With `--play`, the file, which must be UTF-8 in its name, 16-bit integer
//! PCM at `card.rate_hz`, and of one or two channels, is played through the
//! card's playback device, two channels at that rate: once, from the capture's start,
//! or once at each of `--play-at`'s starts, whole seconds of captured frames
//! since the capture started (frame indices of the capture clock at its
//! nominal rate, in the epoch the process minted, so a break of that clock
//! moves a start later in time), strictly increasing. With `--say` and its
//! service, `--say-url` (plain `http`), `--say-model` and `--say-voice`, all
//! four or none, the text is synthesised once, by one request to that
//! OpenAI-compatible text-to-speech service asking for one channel at
//! `card.rate_hz`, and played the same way at `--say-at`'s starts; a run with it is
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
//! directory `recording.dir`, each file's header stating the build as
//! `recording.build_commit`, vouched for by the caller. No file passes
//! `recording.file_bytes`, and the series' files in the directory, earlier
//! runs' among them, never sum to more than `recording.budget_bytes`: the
//! oldest are deleted first, when the series is opened and at each roll to a
//! new file. Both are whole byte counts; a file size too small for
//! the format's largest records, or a budget under two files, is refused as a
//! usage error. A directory that is missing (a dangling link
//! included), is not a directory, cannot be written and searched by this
//! process, or is held by another recorder is refused before the card is
//! opened, and is left as it was. Files whose names are not the series' are
//! never counted or touched. The event lines carry the recording's
//! `record_id`, `capture_rolled` and `capture_pruned` follow the series, and
//! a block the writer could not take in time is dropped into a
//! `writer_backlog` gap, announced as `capture_gap`.
//!
//! Every run saves beside its recording the heads it scores with,
//! `<run>-<record_id>-0000000000.heads.json` through `//io/run_heads`, once
//! the series is open and before the front end starts: for each `[[word]]`
//! in order its `name`, its `model` as stated, the path the head was read
//! from made absolute against the working directory, and the SHA-256 of the
//! bytes read, the bytes the run's models are built from; without the wake
//! sections an empty list, as the run scores no wake word. The save deletes
//! every earlier run's heads file whose run has no recording file left in
//! the directory; neither has a line. A run that cannot save its heads is
//! `capture_failed`, reason `open`, before the capture starts.
//!
//! Each file's header also states the captured stream's address apart from
//! its indices, as `timebase`: `recording.stream_key` and
//! `recording.clock_id`, as the stream's key and its sample clock's identity; the epoch of
//! that clock its indices count in, 64 random bits minted directly before
//! the capture's PCM is opened, so one per start of this process, with the
//! wall reading taken directly after; and the kernel's boot identity, read
//! from procfs, naming the boot every `mono_us` is in. The two keys are
//! configuration: the same statement gives the same key and identity
//! after a restart or a reboot, and keeping the clock identity distinct
//! between boards is the operator's. A boot identity that cannot be read or
//! is not of the kernel's form is `capture_failed`, reason `open`, before the
//! card is opened.
//!
//! The card must be a reSpeaker Flex XVF3800 on its six-channel USB image
//! (`2886:0022`). The roles choose the chip's routing: channels 0 and 1 may
//! each be `beam0`, the chip's conference beam, `beam1`, its
//! speech-recognition beam, or `reference`, the playback reference. As found
//! the chip gives `beam0,beam1,mic0,mic1,mic2,mic3`, the two beams then the
//! four raw microphones; `reference,beam1,mic0,mic1,mic2,mic3` has this
//! process route the reference to channel 0. The roles of channels 2 to 5 are
//! taken as given.
//!
//! The capture's PCM is opened first and held, not started, while the chip is
//! read: its routing (`AUDIO_MGR_OP_ALL`) and packing (`AUDIO_MGR_OP_PACKED`)
//! go out as `routing_read`. Packing on is `routing_refused`, and nothing is
//! written. A role on channel 0 or 1 that the chip cannot be routed to carry
//! is a statement this process does not understand, refused before anything
//! is opened.
//! Only where the chip holds another routing for channels 0 and 1 does this
//! process write to it: that one register, volatile, with the other four
//! slots as read, read back (`routing_written`), and after the capture put
//! back as it was found (`routing_restored` or `routing_restore_failed`)
//! before the PCM is closed. A process killed outright puts nothing back; a
//! power cycle returns the board to its stored routing.
//!
//! Then, with the PCM still open and not started and the routing as the roles
//! call for, the chip's state is read once: seventeen registers, through an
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
//! and at the stop after a front end that failed or was given up, no block
//! taken for it for `relay.stall_frames`; 2 for a command line or a statement it
//! does not understand, a front end or a wake configuration it refuses
//! among them; 101 after a panic of the main thread. A routing that was not
//! put back is also told on stderr, so that an operator whose reader of stdout
//! has gone still sees it. SIGINT, SIGTERM and SIGHUP stop the capture, and
//! the routing is put back; a SIGHUP ignored at start, as under `nohup`, is
//! ignored.
//!
//! **Clocks.** With the wake sections, the scoring is told the epoch this
//! process minted directly before the card is opened, of the capture's
//! clock, `recording.clock_id` at `card.rate_hz`, and no other: the beams and the captured
//! microphones are on that clock in that epoch. Every wake line carries its
//! stream, that epoch and its span; `ts_ms` is the host's wall clock.

mod cli;
mod front;
#[cfg(test)]
mod front_tests;
mod play;
#[cfg(test)]
mod recorded_tests;
#[cfg(test)]
mod run_tests;
#[cfg(test)]
mod runtimes_tests;
#[cfg(test)]
mod scripted;
#[cfg(test)]
mod wake_tests;

use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use alsa_pcm::{PROC, clock_pair};
use capture_lines::{CaptureLines, FailReason};
use event_lines::{Lines, note};
use flex_card::{Running, Session};
use http_synthesiser::{Budgets, HttpSynthesiser, Params as SynthParams};
use play::{Plays, Schedule};
use playback_lines::FailReason as PlaybackFail;
use wake_head_files::Heads;
use wake_scoring_front_end::{WordArgs, model_key, model_paths, names_and_models};
use wake_scoring_pipeline::Models;
use xvf_routing::NotRestored;

const PROGRAM: &str = "flex_capture";

/// Exit status for a command line not understood.
const USAGE_ERROR: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    ExitCode::from(main_with(&args, std::io::stdout(), Path::new(PROC)))
}

/// The whole process: `args` without the program name, event lines on `out`,
/// and the host's boot identity read under `proc_root`. Returns the exit
/// status.
fn main_with<W: Write>(args: &[OsString], out: W, proc_root: &Path) -> u8 {
    let args = match cli::parse(args) {
        Ok(args) => args,
        Err(why) => {
            note(PROGRAM, format_args!("{why}\n{}", cli::usage()));
            return USAGE_ERROR;
        }
    };
    let scored = match args.front.as_ref().and_then(|f| f.wake.as_ref()) {
        None => None,
        Some(wake) => match read_heads(&wake.scoring.words) {
            Ok(heads) => Some((wake, heads)),
            Err(why) => {
                note(PROGRAM, format_args!("{why}"));
                return flex_card::FAILED;
            }
        },
    };
    let built = match &args.front {
        None => None,
        Some(f) => {
            let wake = match &scored {
                None => None,
                Some((wake, heads)) => match wake_models(heads) {
                    Ok(models) => Some((*wake, models)),
                    Err(why) => {
                        note(PROGRAM, format_args!("{why}"));
                        return flex_card::FAILED;
                    }
                },
            };
            match front::build(&args.card, &f.args, wake) {
                Ok(built) => Some(built),
                Err(why) => {
                    note(PROGRAM, format_args!("{why}\n{}", cli::usage()));
                    return USAGE_ERROR;
                }
            }
        }
    };
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, out));
    let rate_hz = args.card.rate_hz;
    let file = match args.play.as_ref().map(|p| play::load(p, rate_hz)) {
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
                rate_hz,
                budgets: Budgets::PORTED,
            }) {
                Ok(synthesiser) => synthesiser,
                Err(why) => {
                    note(PROGRAM, format_args!("{why}\n{}", cli::usage()));
                    return USAGE_ERROR;
                }
            };
            match play::synthesise(say, rate_hz, &mut synthesiser, lines.lines()) {
                Ok(text) => Some(text),
                Err(detail) => {
                    return playback_failed(&mut lines, PlaybackFail::Synthesis, &detail);
                }
            }
        }
    };
    let schedule = Schedule::of(file, text);
    let front_lines = match &args.front {
        None => None,
        Some(front) => match front_end_lines::open_lines_out(&front.args.lines.lines_out) {
            Ok(file) => Some(file),
            Err(detail) => {
                lines.failed_as(FailReason::Destination, &detail, None, clock_pair());
                return flex_card::FAILED;
            }
        },
    };
    let session = Session {
        args: &args.card,
        program: PROGRAM,
        proc_root,
        stop: stop_signal::install(),
        playback: schedule.is_some().then(|| play::spec(rate_hz)),
        unrestored,
    };
    let relay = args.front.as_ref().map(|front| front.relay);
    flex_card::session(&session, &mut lines, |opening| {
        save_heads(
            opening.dir,
            opening.run,
            opening.record_id,
            scored
                .as_ref()
                .map(|(wake, heads)| (&wake.scoring.words[..], heads)),
        )?;
        let front = built
            .zip(front_lines)
            .zip(relay)
            .map(|((built, file), relay)| {
                front::start(built, opening.epoch, relay, Lines::new(PROGRAM, file))
            });
        let beside = schedule.zip(opening.playback).map(|(schedule, playback)| {
            let opened = playback.opened().clone();
            Plays::new(schedule, playback, opened)
        });
        Ok(Running { beside, front })
    })
}

/// The files of `words`' heads read, head `i` the file word `i`'s `model`
/// names. `Err` names the word's key and the path.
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

/// The heads the run scores with saved in `dir` as run `run`'s heads file
/// for the recording `record_id`, through `//io/run_heads`, which deletes
/// every other heads file whose run has no recording file left in `dir`:
/// with `scored`, each of its words with its head's digest, word `i` with
/// digest `i`; without, the empty list, as the run scores no wake word.
/// `Err` names what was refused, a working directory that cannot be read, a
/// heads file of this run already there and a run with no recording file in
/// `dir` among them.
fn save_heads(
    dir: &Path,
    run: u32,
    record_id: &str,
    scored: Option<(&[WordArgs], &Heads)>,
) -> Result<(), String> {
    let stated = match scored {
        None => Vec::new(),
        Some((words, heads)) => run_heads::stated(&names_and_models(words), heads.sha256())
            .map_err(|e| format!("the heads: {e}"))?,
    };
    run_heads::save(dir, run, record_id, &stated).map_err(|e| format!("the heads: {e}"))
}

/// `playback_failed` for a file or a text refused before the capture
/// started; the exit status [`flex_card::FAILED`].
fn playback_failed<W: Write>(
    lines: &mut CaptureLines<W>,
    reason: PlaybackFail,
    detail: &dyn std::fmt::Display,
) -> u8 {
    playback_lines::failed(lines.lines(), reason, detail, None, clock_pair());
    flex_card::FAILED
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
    use capture_recorder::RecordDir;
    use loopback_http::{Behavior, Server};
    use settings::quoted;
    use statement_text::{Written, added, cut, restated, without, written};

    #[test]
    fn the_example_statement_is_read_and_its_front_end_and_wake_build() {
        let args = cli::parse(&written(cli::tests::EXAMPLE).line).unwrap();
        let front = args.front.as_ref().unwrap();
        let wake = front
            .wake
            .as_ref()
            .map(|w| (w, oww_test_data::models().into()));
        assert!(front::build(&args.card, &front.args, wake).is_ok());
    }

    /// The example's card and recording on a card no name matches, roles
    /// `roles`, recording into `dir`.
    fn card_statement(dir: &Path, roles: &str) -> String {
        let roles: Vec<String> = roles.split(',').map(quoted).collect();
        let text = restated(
            &cli::tests::card_only(),
            "[card]",
            "name",
            &quoted("no card is named this"),
        );
        let text = restated(&text, "[card]", "roles", &format!("[{}]", roles.join(", ")));
        let text = restated(&text, "[recording]", "pod_id", &quoted("flex-bench"));
        restated(&text, "[recording]", "dir", &quoted(dir.to_str().unwrap()))
    }

    /// The chip's six channels as found.
    const FOUND_ROLES: &str = "beam0,beam1,mic0,mic1,mic2,mic3";

    /// The process over `args` with the pinned graphs, its event lines read
    /// back.
    fn ran(args: &[OsString], proc_root: &Path) -> (u8, Vec<serde_json::Value>) {
        let mut written = Vec::new();
        let status = main_with(args, &mut written, proc_root);
        let lines = std::str::from_utf8(&written)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        (status, lines)
    }

    #[test]
    fn a_command_line_or_a_statement_it_does_not_understand_exits_2_with_usage() {
        let dir = tempfile::tempdir().unwrap();
        let card = card_statement(dir.path(), FOUND_ROLES);
        let statements = [
            restated(&card, "[card]", "roles", "[\"mic0\", \"mic0\"]"),
            restated(
                &card,
                "[card]",
                "roles",
                "[\"mic0\", \"beam1\", \"beam0\", \"mic1\", \"mic2\", \"mic3\"]",
            ),
            added(
                &restated(
                    &card,
                    "[card]",
                    "roles",
                    "[\"reference\", \"beam1\", \"mic0\", \"mic1\", \"mic2\", \"mic3\"]",
                ),
                "[card]",
                "op_all = [12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3]",
            ),
            "not = = toml".to_owned(),
            format!("{card}\n[gate]\nno_speech_max = 0.5\n"),
            added(&card, "[recording]", "dri = \"x\""),
        ];
        let unstated: Vec<Vec<OsString>> = [
            &[][..],
            &["--card", "x"][..],
            &["--settings", "a", "--settings", "b"][..],
            &["--bogus"][..],
            &["--settings", "/nonexistent/settings.toml"][..],
        ]
        .iter()
        .map(|args| args.iter().map(OsString::from).collect())
        .collect();
        let mut stated: Vec<Written> = statements.iter().map(|text| written(text)).collect();
        stated.push(written(&card).with(["--rate", "16000"]));
        for args in unstated.iter().chain(stated.iter().map(|w| &w.line)) {
            let mut out = Vec::new();
            assert_eq!(
                main_with(args, &mut out, Path::new(PROC)),
                USAGE_ERROR,
                "{args:?}"
            );
            assert!(out.is_empty(), "{args:?}");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_recording_key_missing_or_a_size_refused_exits_2_before_the_directory_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        let earlier = dir
            .path()
            .join("0000000001-0123456789abcdef0123456789abcdef-0000000000.flog");
        std::fs::write(&earlier, b"an earlier recording").unwrap();
        let card = card_statement(dir.path(), FOUND_ROLES);
        // Without each recording key, and without the section.
        let mut statements: Vec<String> = [
            "dir",
            "budget_bytes",
            "file_bytes",
            "pod_id",
            "build_commit",
            "stream_key",
            "clock_id",
        ]
        .iter()
        .map(|key| without(&card, "[recording]", key))
        .collect();
        statements.push(cut(&card, "[recording]"));
        // A size that is not a count, and each pair the limits refuse.
        for (key, value) in [
            ("budget_bytes", "\"40M\""),
            ("file_bytes", "-1"),
            ("file_bytes", "524359"),
            ("budget_bytes", "16777215"),
        ] {
            statements.push(restated(&card, "[recording]", key, value));
        }
        for text in &statements {
            let written = written(text);
            let mut out = Vec::new();
            assert_eq!(
                main_with(&written.line, &mut out, Path::new(PROC)),
                USAGE_ERROR,
                "{text}"
            );
            assert!(out.is_empty(), "{text}");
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
        let written = written(&card_statement(dir, FOUND_ROLES));
        ran(&written.line, proc_root)
    }

    #[test]
    fn a_boot_identity_that_cannot_be_read_fails_open_before_the_card_and_records_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let proc_root = tempfile::tempdir().unwrap();
        let (status, lines) = recorded_under(dir.path(), proc_root.path());
        assert_eq!(status, flex_card::FAILED);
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

    /// One `capture_failed`, reason `destination`, naming `dir` and `why`:
    /// the card was never looked for.
    fn assert_refused_as_destination(
        status: u8,
        lines: &[serde_json::Value],
        dir: &Path,
        why: &str,
    ) {
        assert_eq!(status, flex_card::FAILED);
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
        let mut extra = vec!["--play", wav.to_str().unwrap()];
        if let Some(at) = play_at {
            extra.extend(["--play-at", at]);
        }
        let statement = card_statement(wav.parent().unwrap(), FOUND_ROLES);
        let written = written(&statement).with(extra);
        ran(&written.line, Path::new(PROC))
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
        assert_eq!(status, flex_card::FAILED);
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
            assert_eq!(status, flex_card::FAILED, "{at}");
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
        let written = written(&card_statement(dir, FOUND_ROLES)).with([
            "--say",
            "Hello there.",
            "--say-url",
            url,
            "--say-model",
            "kokoro",
            "--say-voice",
            "af_heart",
        ]);
        ran(&written.line, Path::new(PROC))
    }

    #[test]
    fn a_text_is_synthesised_once_before_the_card_is_looked_for() {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::start(wav_reply(wav_bytes(16_000, 1600)));
        let (status, lines) = said(dir.path(), server.url());
        assert_eq!(status, flex_card::FAILED);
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
        assert_eq!(status, flex_card::FAILED);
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

    /// The example's card, recording and front end on a card no name
    /// matches, roles `roles`, recording into `dir` and the lines going to
    /// `front.jsonl` in it, at the bench's figures (a retention of 16 000
    /// frames, a floor of 0, `summary` lines), `key` of `[front_end]` stating
    /// `value` where one is given.
    fn fronted(dir: &Path, roles: &str, key: &str, value: &str) -> String {
        let card = card_statement(dir, roles);
        let front = cli::tests::front_only();
        let at = front.find("\n[relay]\n").expect("[relay] in the example");
        let text = format!("{card}{}", &front[at..]);
        let text = restated(&text, "[front_end]", "retain_frames", "16000");
        let text = restated(&text, "[front_end]", "reference_floor", "0");
        let text = restated(&text, "[front_end_lines]", "detail", &quoted("summary"));
        let out = dir.join("front.jsonl");
        let text = restated(
            &text,
            "[front_end_lines]",
            "out",
            &quoted(out.to_str().unwrap()),
        );
        if key.is_empty() {
            text
        } else {
            restated(&text, "[front_end]", key, value)
        }
    }

    const REFERENCE_ROLES: &str = "reference,beam1,mic0,mic1,mic2,mic3";

    #[test]
    fn a_front_end_its_pipeline_refuses_exits_2_before_the_directory_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        for (roles, key, value, why) in [
            (
                FOUND_ROLES,
                "",
                "",
                "the front end: the stream has no playback reference",
            ),
            (
                REFERENCE_ROLES,
                "array_mics",
                "5",
                "the front end: the stream has no channel mic4",
            ),
            (
                REFERENCE_ROLES,
                "cancelled_stream_key",
                "7",
                "the front end: ",
            ),
            (
                REFERENCE_ROLES,
                "retain_frames",
                "274",
                "the front end: a retention of 274 frames is not above the stages' lags, 274 frames",
            ),
            (
                REFERENCE_ROLES,
                "array_spacing_frames",
                "0",
                "front_end.array_mics 4 front_end.array_spacing_frames 0: ",
            ),
            (
                REFERENCE_ROLES,
                "canceller_partitions",
                "0",
                "the front end: the canceller: ",
            ),
            (
                REFERENCE_ROLES,
                "beam_angles_deg",
                "[181]",
                "front_end.beam_angles_deg[0] 181 ",
            ),
        ] {
            let written = written(&fronted(dir.path(), roles, key, value));
            let mut out = Vec::new();
            assert_eq!(
                main_with(&written.line, &mut out, Path::new(PROC)),
                USAGE_ERROR,
                "{why}"
            );
            assert!(out.is_empty(), "{why}");
            let built = cli::parse(&written.line)
                .map(|a| front::build(&a.card, &a.front.as_ref().unwrap().args, None).err());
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
        let written = written(&fronted(
            dir.path(),
            REFERENCE_ROLES,
            "retain_frames",
            "275",
        ));
        let (status, lines) = ran(&written.line, Path::new(PROC));
        assert_eq!(status, flex_card::FAILED);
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

    /// `[wake]` and its word: the word, its head the pinned `hey_jarvis` as a
    /// file, threshold 0.5, 0 dB, microphone `mic`, a command on
    /// `pod.command`.
    fn wake_sections(mic: &str) -> String {
        format!(
            "\n[wake]\ngain_db = 0\nmic = {mic}\n\n[[word]]\nname = \"hey_jarvis\"\n\
             model = {}\nphrase = \"hey jarvis\"\nthreshold = 0.5\nmeaning = \"command\"\n\
             channel = \"pod.command\"\nlevel_floor_db = \"none\"\n",
            quoted(oww_test_data::head_path("hey_jarvis").to_str().unwrap())
        )
    }

    /// The stages' lags of [`fronted`] over [`REFERENCE_ROLES`] at
    /// 16 kHz, plus the reach back of the pinned heads, of a window of
    /// sixteen: frames of the capture's clock.
    const WAKE_LAGS: u64 = 274 + openwakeword::heard_frames(16);

    /// A 16 kHz period, in frames.
    const PERIOD_16K: u64 = 320;

    /// `args` exit 2 with nothing on stdout, the directory left empty and
    /// so the card unopened, and `why` the refusal [`cli::parse`] or
    /// [`front::build`] gives.
    fn assert_wake_refused(text: &str, dir: &Path, why: &str) {
        let written = written(text);
        let mut out = Vec::new();
        assert_eq!(
            main_with(&written.line, &mut out, Path::new(PROC)),
            USAGE_ERROR,
            "{why}"
        );
        assert!(out.is_empty(), "{why}");
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0, "{why}");
        let refusal = match cli::parse(&written.line) {
            Err(refusal) => refusal,
            Ok(a) => {
                let f = a.front.as_ref().unwrap();
                let wake = f.wake.as_ref().map(|w| (w, oww_test_data::models().into()));
                match front::build(&a.card, &f.args, wake) {
                    Err(refusal) => refusal,
                    Ok(_) => panic!("{why}: the front end was built"),
                }
            }
        };
        assert_eq!(refusal, why);
    }

    #[test]
    fn wake_sections_that_cannot_run_exit_2_before_anything_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        let plain = fronted(dir.path(), REFERENCE_ROLES, "", "");
        let unfronted = card_statement(dir.path(), REFERENCE_ROLES);
        let wake = wake_sections("0");

        assert_wake_refused(
            &format!("{unfronted}{wake}"),
            dir.path(),
            "[wake] is given without [front_end]",
        );
        for (header, key, path) in [
            ("[wake]", "gain_db", "wake.gain_db"),
            ("[wake]", "mic", "wake.mic"),
            ("[[word]]", "name", "word[0].name"),
            ("[[word]]", "model", "word[0].model"),
            ("[[word]]", "threshold", "word[0].threshold"),
        ] {
            let fewer = without(&format!("{plain}{wake}"), header, key);
            assert_wake_refused(&fewer, dir.path(), &format!("{path} is required"));
            let fewer = without(&format!("{unfronted}{wake}"), header, key);
            assert_wake_refused(&fewer, dir.path(), "[wake] is given without [front_end]");
        }
        assert_wake_refused(
            &format!("{plain}{}", wake_sections("4")),
            dir.path(),
            "wake.mic 4 is not below front_end.array_mics 4",
        );
        let short = (WAKE_LAGS + PERIOD_16K - 1).to_string();
        assert_wake_refused(
            &format!(
                "{}{wake}",
                fronted(dir.path(), REFERENCE_ROLES, "retain_frames", &short)
            ),
            dir.path(),
            &format!(
                "front_end.retain_frames {short} lets the wake scoring take a block of at most {} \
                 frames and a period is {PERIOD_16K}: it must be at least {}",
                PERIOD_16K - 1,
                WAKE_LAGS + PERIOD_16K
            ),
        );
    }

    #[test]
    fn a_retention_that_takes_one_period_with_the_wake_sections_opens_the_lines_file() {
        let dir = tempfile::tempdir().unwrap();
        let least = (WAKE_LAGS + PERIOD_16K).to_string();
        let text = format!(
            "{}{}",
            fronted(dir.path(), REFERENCE_ROLES, "retain_frames", &least),
            wake_sections("3")
        );
        let written = written(&text);
        let (status, lines) = ran(&written.line, Path::new(PROC));
        assert_eq!(status, flex_card::FAILED);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["event"], "capture_failed");
        assert_ne!(lines[0]["reason"], "destination");
        assert_eq!(std::fs::read(dir.path().join("front.jsonl")).unwrap(), b"");
    }

    #[test]
    fn graphs_that_will_not_load_exit_1_before_anything_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        let heads = tempfile::tempdir().unwrap();
        let head = heads.path().join("head.onnx");
        std::fs::write(&head, "not a graph").unwrap();
        let text = restated(
            &format!(
                "{}{}",
                fronted(dir.path(), REFERENCE_ROLES, "", ""),
                wake_sections("0")
            ),
            "[[word]]",
            "model",
            &quoted(head.to_str().unwrap()),
        );
        let stated = written(&text);
        let mut out = Vec::new();
        let status = main_with(&stated.line, &mut out, Path::new(PROC));
        assert_eq!(status, flex_card::FAILED);
        assert!(out.is_empty(), "{out:?}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// A second `[[word]]` named `name`, scored by the head in the file
    /// `model`: a command on `pod.command`.
    fn second_word(name: &str, model: &Path) -> String {
        format!(
            "\n[[word]]\nname = \"{name}\"\nmodel = {}\nphrase = \"alexa\"\n\
             threshold = 0.5\nmeaning = \"command\"\nchannel = \"pod.command\"\n\
             level_floor_db = \"none\"\n",
            quoted(model.to_str().unwrap())
        )
    }

    #[test]
    fn a_word_whose_head_cannot_be_read_or_is_refused_exits_1_naming_its_key_before_anything_is_touched()
     {
        let heads = tempfile::tempdir().unwrap();
        let missing = heads.path().join("no such head.onnx");
        let wrong = heads.path().join("identity.onnx");
        std::fs::write(&wrong, oww_test_graphs::IDENTITY_OVER_A_WINDOW).unwrap();
        for head in [&missing, &wrong] {
            let dir = tempfile::tempdir().unwrap();
            let text = format!(
                "{}{}{}",
                fronted(dir.path(), REFERENCE_ROLES, "", ""),
                wake_sections("0"),
                second_word("alexa", head)
            );
            let stated = written(&text);
            let mut out = Vec::new();
            assert_eq!(
                main_with(&stated.line, &mut out, Path::new(PROC)),
                flex_card::FAILED,
                "{head:?}"
            );
            assert!(out.is_empty(), "{out:?}");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

            let args = cli::parse(&stated.line).unwrap();
            let words = &args.front.unwrap().wake.unwrap().scoring.words;
            let Err(why) = read_heads(words).and_then(|heads| wake_models(&heads)) else {
                panic!("{head:?} loaded");
            };
            assert!(why.starts_with("word[1].model: "), "{why}");
            assert!(why.contains(head.to_str().unwrap()), "{why}");
        }
    }

    #[test]
    fn each_word_is_scored_by_the_head_its_model_names() {
        let dir = tempfile::tempdir().unwrap();
        let least = (WAKE_LAGS + PERIOD_16K).to_string();
        let text = format!(
            "{}{}{}",
            fronted(dir.path(), REFERENCE_ROLES, "retain_frames", &least),
            wake_sections("0"),
            second_word("alexa", &oww_test_data::head_path("alexa"))
        );
        let stated = written(&text);
        let args = cli::parse(&stated.line).unwrap();
        let front = args.front.as_ref().unwrap();
        let wake = front.wake.as_ref().unwrap();
        let models = wake_models(&read_heads(&wake.scoring.words).unwrap()).unwrap();
        assert_eq!(models.heads.heads(), 2);
        if let Err(why) = front::build(&args.card, &front.args, Some((wake, models))) {
            panic!("{why}");
        }
    }

    /// A recording's identity, 32 lowercase hex digits.
    const RECORD_ID: &str = "0123456789abcdef0123456789abcdef";

    /// The name of run `run`'s file of `kind` with `extension`.
    fn run_file(run: u32, kind: &str, extension: &str) -> String {
        format!("{run:010}-{RECORD_ID}-0000000000.{kind}{extension}")
    }

    /// A directory holding run 4's first recording file.
    fn recording_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(run_file(4, "", "flog")), b"frames").unwrap();
        dir
    }

    /// The words of [`fronted`] with [`wake_sections`], their word's head
    /// the file `model`, read, and their heads.
    fn words_scored_by(model: &Path) -> (Vec<WordArgs>, Heads) {
        let dir = tempfile::tempdir().unwrap();
        let jarvis = oww_test_data::head_path("hey_jarvis");
        let text = format!(
            "{}{}",
            fronted(dir.path(), REFERENCE_ROLES, "", ""),
            wake_sections("0").replace(
                &quoted(jarvis.to_str().unwrap()),
                &quoted(model.to_str().unwrap())
            )
        );
        let args = cli::parse(&written(&text).line).unwrap();
        let words = args.front.unwrap().wake.unwrap().scoring.words;
        let heads = read_heads(&words).unwrap();
        (words, heads)
    }

    /// [`words_scored_by`] the pinned `hey_jarvis` head.
    fn scored_words() -> (Vec<WordArgs>, Heads) {
        words_scored_by(&oww_test_data::head_path("hey_jarvis"))
    }

    /// The heads saved as the open closure saves them, with the wake
    /// sections and without, into a directory holding the run's first
    /// recording file. With them, the head's file is replaced after it was
    /// read and before the models were built: the file states the bytes that
    /// scored, not what is at the path.
    #[test]
    fn the_run_s_heads_are_saved_beside_its_recording_and_none_without_the_wake_sections() {
        let heads_dir = tempfile::tempdir().unwrap();
        let head = heads_dir.path().join("head.onnx");
        std::fs::copy(oww_test_data::head_path("hey_jarvis"), &head).unwrap();
        let (words, heads) = words_scored_by(&head);
        std::fs::copy(oww_test_data::head_path("alexa"), &head).unwrap();
        wake_models(&heads).unwrap();
        let dir = recording_dir();
        save_heads(dir.path(), 4, RECORD_ID, Some((&words, &heads))).unwrap();
        let loaded = run_heads::load(dir.path(), 4, RECORD_ID).unwrap().unwrap();
        assert_eq!(
            loaded.heads,
            [run_heads::Head {
                name: "hey_jarvis".to_owned(),
                model: head.to_str().unwrap().to_owned(),
                path: head.to_str().unwrap().to_owned(),
                // The pinned head's SHA-256, as `//sansio/openwakeword`'s
                // README states it.
                sha256: "94a13cfe60075b132f6a472e7e462e8123ee70861bc3fb58434a73712ee0d2cb"
                    .to_owned(),
            }]
        );
        assert_eq!(loaded.path, dir.path().join(run_file(4, "heads", ".json")));

        let dir = recording_dir();
        save_heads(dir.path(), 4, RECORD_ID, None).unwrap();
        let loaded = run_heads::load(dir.path(), 4, RECORD_ID).unwrap().unwrap();
        assert!(loaded.heads.is_empty(), "{loaded:?}");
        assert_eq!(
            std::fs::read_to_string(&loaded.path).unwrap(),
            "{\n  \"heads\": []\n}\n"
        );
    }

    #[test]
    fn heads_that_cannot_be_saved_are_refused_naming_them() {
        let (words, heads) = scored_words();
        for scored in [Some((&words[..], &heads)), None] {
            let dir = tempfile::tempdir().unwrap();
            let not_a_dir = dir.path().join("file");
            std::fs::write(&not_a_dir, b"").unwrap();
            let why = save_heads(&not_a_dir, 4, RECORD_ID, scored).unwrap_err();
            assert!(why.starts_with("the heads: "), "{why}");
            let why = save_heads(dir.path(), 4, "not an id", scored).unwrap_err();
            assert!(why.starts_with("the heads: "), "{why}");

            // Before the recording's first file is in the directory.
            let why = save_heads(dir.path(), 4, RECORD_ID, scored).unwrap_err();
            assert!(
                why.starts_with(&format!(
                    "the heads: {}: no recording file of run 4",
                    dir.path().display()
                )),
                "{why}"
            );
            assert_eq!(
                std::fs::read_dir(dir.path()).unwrap().count(),
                1,
                "only the file"
            );
        }
    }

    /// A save deletes the heads file of a run whose recording is gone, with
    /// the wake sections and without.
    #[test]
    fn a_save_deletes_the_heads_file_of_a_run_whose_recording_is_gone() {
        let (words, heads) = scored_words();
        for scored in [Some((&words[..], &heads)), None] {
            let dir = recording_dir();
            let gone = dir.path().join(run_file(3, "heads", ".json"));
            std::fs::write(&gone, "{\n  \"heads\": []\n}\n").unwrap();
            save_heads(dir.path(), 4, RECORD_ID, scored).unwrap();
            assert!(!gone.exists());
            let mut left: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            left.sort();
            assert_eq!(
                left,
                [run_file(4, "", "flog"), run_file(4, "heads", ".json")]
            );
        }
    }

    #[test]
    fn a_lines_file_that_will_not_open_is_a_destination_failure_before_the_card() {
        let dir = tempfile::tempdir().unwrap();
        let text = restated(
            &fronted(dir.path(), REFERENCE_ROLES, "", ""),
            "[front_end_lines]",
            "out",
            &quoted(dir.path().to_str().unwrap()),
        );
        let written = written(&text);
        let (status, lines) = ran(&written.line, Path::new(PROC));
        assert_eq!(status, flex_card::FAILED);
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
}
