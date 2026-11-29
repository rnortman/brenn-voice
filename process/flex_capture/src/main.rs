//! `flex_capture`: capture every channel of a reSpeaker Flex until told to
//! stop, reporting the chip's routing and the stream's gaps, late runs and
//! levels as event lines, and, when asked, recording it as a frame log and
//! playing a WAV file through the same card.
//!
//! ```text
//! flex_capture --card <NAME> --rate <HZ> --format <s16_le|s32_le> --roles <r0,r1,...>
//!     [--op-all <c0,s0,c1,s1,c2,s2,c3,s3,c4,s4,c5,s5>]
//!     [--out <PATH> --pod-id <ID> --build-commit <COMMIT>]
//!     [--play <WAV> [--play-at <S[,S...]>]]
//! ```
//!
//! With `--play`, the file, which must be UTF-8 in its name, 16-bit integer
//! PCM at `--rate`, and of one or two channels, is played through the card's
//! playback device, two channels at `--rate`: once, from the capture's start,
//! or once at each of `--play-at`'s starts, whole seconds of captured frames
//! since the capture started, strictly increasing and each at least the
//! file's length plus one second after the one before. The file is read and
//! checked first, before the destination is checked or the card opened; the
//! playback device, the card's `hw:` device, is opened after the capture's
//! PCM and before the chip is read, and stays idle until the first play. Each
//! play runs on the capture's thread, one step that does not wait after each
//! capture turn, and is reported as `playback_started` (when the device took
//! its first frames), `playback_underrun` and `playback_ended` (`played`, or
//! `stopped` when the capture stops first); each line carries the capture's
//! position as `at_frame`. A file or a device refused is one
//! `playback_failed` and nothing is captured; a stream that dies mid-play is
//! `playback_failed`, and the capture is then stopped, its recording ended
//! as stopped after playback failed, and the routing put back. A play cut
//! short by a stop is stopped before the capture is.
//!
//! With `--out`, `--pod-id` and `--build-commit`, given together, the capture
//! is written to a new file at `--out`, which must be UTF-8: one frame log,
//! whose header states the build as the commit given, vouched for by the
//! caller. A path anything is at, a dangling link included, is refused before
//! the card is opened, and is left as it was; so is a path in a directory that
//! is missing or this process cannot write. The event lines then carry the
//! log's `record_id`, and a block the writer could not take in time is dropped
//! into a `writer_backlog` gap, announced as `capture_gap`.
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
//! The account must be able to open the chip's usbfs node,
//! `/dev/bus/usb/<bus>/<address>`, read-write; a read needs that too.
//!
//! Event lines on stdout, prose on stderr. Exit status 0 after
//! `capture_stopped` with the routing as found and, when recorded, the log
//! ended and synced; 1 after `capture_failed`, a recording's failures among
//! them, after `playback_failed`, after
//! `routing_refused` (nothing is captured) or when the routing was not put
//! back, 2 for a command line it does not understand. A routing that was not
//! put back is also told on stderr, so that an operator whose reader of stdout
//! has gone still sees it. SIGINT, SIGTERM and SIGHUP stop the capture, and
//! the routing is put back; a SIGHUP ignored at start, as under `nohup`, is
//! ignored.

mod cli;
mod play;
#[cfg(test)]
mod recorded_tests;
mod recording;
mod run;
#[cfg(test)]
mod scripted;

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use alsa_pcm::{Capture, Playback, SYS, clock_pair};
use audio_input::ChannelLevel;
use capture_lines::{CaptureLines, FailReason};
use capture_recorder::DestinationError;
use cli::Args;
use event_lines::{Lines, note};
use frame_log_file::LogFile;
use play::Plays;
use playback_lines::FailReason as PlaybackFail;
use route_lines::RefuseReason;
use xvf_routing::NotRestored;
use xvf3800_usb::DEV_BUS_USB;
use xvf3800_usb::sysfs::UsbDevice;

const PROGRAM: &str = "flex_capture";

/// Exit status for a command line not understood.
const USAGE_ERROR: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    ExitCode::from(main_with(&args, std::io::stdout()))
}

/// The whole process: `args` without the program name, event lines on `out`.
/// Returns the exit status.
fn main_with<W: Write>(args: &[OsString], out: W) -> u8 {
    let args = match cli::parse(args) {
        Ok(args) => args,
        Err(why) => {
            note(PROGRAM, format_args!("{why}\n{}", cli::USAGE));
            return USAGE_ERROR;
        }
    };
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, out));
    let loaded = match args.play.as_ref().map(|p| play::load(p, args.rate_hz)) {
        None => None,
        Some(Ok(loaded)) => Some(loaded),
        Some(Err(detail)) => {
            return playback_failed(&mut lines, PlaybackFail::File, &detail);
        }
    };
    if let Some(record) = &args.record
        && let Err(e) = capture_recorder::check_absent(Path::new(&record.out))
    {
        return destination_failed(&mut lines, &e);
    }
    let stop = stop_signal::install();
    let spec = args.spec();
    let mut levels = vec![ChannelLevel::default(); spec.channels()];
    let mut capture = match run::opened(Capture::open_card(&args.card, spec), &mut lines) {
        Ok(capture) => capture,
        Err(status) => return status,
    };
    let card = capture
        .opened()
        .card
        .clone()
        .expect("a capture opened by card name records its card");
    let mut plays = match &loaded {
        None => None,
        Some(loaded) => match Playback::open_device(&card.hw_device(), play::spec(args.rate_hz)) {
            Ok(playback) => {
                let opened = playback.opened().clone();
                Some(Plays::new(loaded, playback, opened))
            }
            Err(e) => return playback_failed(&mut lines, PlaybackFail::of(&e), &e),
        },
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
            &device,
            &mut capture,
            &mut levels,
            stop,
            &mut lines,
            plays.as_mut(),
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
        &device,
        &mut capture,
        &mut levels,
        stop,
        &mut lines,
        plays.as_mut(),
    );
    if route_lines::restore(routed, unrestored, lines.lines()) {
        status
    } else {
        run::FAILED
    }
}

/// The capture, recorded when `args` asks and playing `plays` when given: the
/// recording assembled, its file created, then the stream run. Returns the
/// exit status; a recording refused is `capture_failed` and [`run::FAILED`]
/// before the stream starts.
fn captured<'s, W: Write>(
    args: &Args,
    device: &UsbDevice,
    capture: &mut Capture<'s>,
    levels: &mut [ChannelLevel],
    stop: &AtomicBool,
    lines: &mut CaptureLines<W>,
    plays: Option<&mut Plays<'_, Playback>>,
) -> u8 {
    let Some(record) = &args.record else {
        return run::run::<_, _, LogFile, _>(capture, levels, stop, lines, None, plays);
    };
    let card = capture
        .opened()
        .card
        .as_ref()
        .expect("a capture opened by card name records its card");
    let recording = match recording::recording(
        args,
        record,
        card,
        capture.opened(),
        device,
        capture_recorder::record_id(),
    ) {
        Ok(recording) => recording,
        Err(detail) => {
            lines.failed_as(FailReason::Open, &detail, None, clock_pair());
            return run::FAILED;
        }
    };
    let dest = match capture_recorder::create(Path::new(&record.out)) {
        Ok(dest) => dest,
        Err(e) => return destination_failed(lines, &e),
    };
    let record = run::Record {
        dest,
        recording,
        path: record.out.clone(),
        stop_bound: capture_recorder::STOP_BOUND,
    };
    run::run(capture, levels, stop, lines, Some(record), plays)
}

/// `playback_failed` for a file or a stream refused before the capture
/// started; the exit status [`run::FAILED`].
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

    #[test]
    fn a_command_line_it_does_not_understand_exits_2_with_usage() {
        for args in [
            &[][..],
            &["--card", "x"][..],
            &["--card", "x", "--card", "y"][..],
            &["--bogus"][..],
            &[
                "--card",
                "x",
                "--rate",
                "16000",
                "--format",
                "s16_le",
                "--roles",
                "mic0,mic0",
            ][..],
            &[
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
            ][..],
        ] {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            let mut out = Vec::new();
            assert_eq!(main_with(&args, &mut out), USAGE_ERROR, "{args:?}");
            assert!(out.is_empty(), "{args:?}");
        }
    }

    /// The process on a card no name matches, recorded to `out`: a check that
    /// reached the card would fail with `select` and the cards it found.
    fn recorded_to(out: &Path) -> (u8, Vec<serde_json::Value>) {
        let args: Vec<OsString> = [
            "--card",
            "no card is named this",
            "--rate",
            "16000",
            "--format",
            "s16_le",
            "--roles",
            "beam0,beam1,mic0,mic1,mic2,mic3",
            "--out",
            out.to_str().unwrap(),
            "--pod-id",
            "flex-bench",
            "--build-commit",
            "0123456789abcdef0123456789abcdef01234567",
        ]
        .iter()
        .map(OsString::from)
        .collect();
        let mut written = Vec::new();
        let status = main_with(&args, &mut written);
        let lines = std::str::from_utf8(&written)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        (status, lines)
    }

    fn assert_refused_as_existing(status: u8, lines: &[serde_json::Value]) {
        assert_eq!(status, run::FAILED);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["event"], "capture_failed");
        assert_eq!(lines[0]["reason"], "destination_exists");
        assert!(lines[0].get("cards").is_none(), "{}", lines[0]);
    }

    #[test]
    fn an_existing_destination_is_refused_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("capture.flog");
        std::fs::write(&out, b"an earlier capture").unwrap();
        let (status, lines) = recorded_to(&out);
        assert_refused_as_existing(status, &lines);
        assert_eq!(std::fs::read(&out).unwrap(), b"an earlier capture");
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
        if let Some(at) = play_at {
            args.extend(["--play-at".into(), at.into()]);
        }
        let mut written = Vec::new();
        let status = main_with(&args, &mut written);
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
    fn starts_closer_than_the_file_plus_one_second_are_refused_before_the_card() {
        let dir = tempfile::tempdir().unwrap();
        let two_seconds = dir.path().join("2s.wav");
        wav(&two_seconds, 16_000, 1, 32_000);
        let (status, lines) = played(&two_seconds, Some("10,12"));
        assert_refused_as_file(status, &lines, &two_seconds);
        assert!(
            lines[0]["detail"]
                .as_str()
                .unwrap()
                .starts_with("--play-at starts at 10 s and 12 s"),
            "{}",
            lines[0]
        );
        // Three seconds apart is far enough: the card is looked for.
        let (status, lines) = played(&two_seconds, Some("10,13"));
        assert_eq!(status, run::FAILED);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["event"], "capture_failed");
    }

    #[test]
    fn a_dangling_link_at_the_destination_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.flog");
        let out = dir.path().join("capture.flog");
        std::os::unix::fs::symlink(&target, &out).unwrap();
        let (status, lines) = recorded_to(&out);
        assert_refused_as_existing(status, &lines);
        assert!(!target.exists(), "the link's target was created");
    }
}
