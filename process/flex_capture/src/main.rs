//! `flex_capture`: capture every channel of a reSpeaker Flex until told to
//! stop, reporting the chip's routing and the stream's gaps, late runs and
//! levels as event lines.
//!
//! ```text
//! flex_capture --card <NAME> --rate <HZ> --format <s16_le|s32_le> --roles <r0,r1,...>
//!     [--op-all <c0,s0,c1,s1,c2,s2,c3,s3,c4,s4,c5,s5>]
//! ```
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
//! `capture_stopped` with the routing as found, 1 after `capture_failed`, after
//! `routing_refused` (nothing is captured) or when the routing was not put
//! back, 2 for a command line it does not understand. A routing that was not
//! put back is also told on stderr, so that an operator whose reader of stdout
//! has gone still sees it. SIGINT, SIGTERM and SIGHUP stop the capture, and
//! the routing is put back; a SIGHUP ignored at start, as under `nohup`, is
//! ignored.

mod cli;
mod run;

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use alsa_pcm::{Capture, SYS};
use audio_input::ChannelLevel;
use capture_lines::CaptureLines;
use event_lines::{Lines, note};
use route_lines::RefuseReason;
use xvf_routing::NotRestored;
use xvf3800_usb::DEV_BUS_USB;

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
    let stop = stop_signal::install();
    let spec = args.spec();
    let mut levels = vec![ChannelLevel::default(); spec.channels()];
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, out));
    let mut capture = match run::opened(Capture::open_card(&args.card, spec), &mut lines) {
        Ok(capture) => capture,
        Err(status) => return status,
    };
    let card = capture
        .opened()
        .card
        .clone()
        .expect("a capture opened by card name records its card");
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
        return run::run(&mut capture, &mut levels, stop, &mut lines);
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
    let status = run::run(&mut capture, &mut levels, stop, &mut lines);
    if route_lines::restore(routed, unrestored, lines.lines()) {
        status
    } else {
        run::FAILED
    }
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
}
