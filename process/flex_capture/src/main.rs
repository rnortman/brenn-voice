//! `flex_capture`: capture every channel of one ALSA card until told to stop,
//! reporting the stream's gaps, late runs and levels as event lines.
//!
//! ```text
//! flex_capture --card <NAME> --rate <HZ> --format <s16_le|s32_le> --roles <r0,r1,...>
//! ```
//!
//! On a reSpeaker Flex XVF3800 in its six-channel firmware, the roles are
//! `beam0,beam1,mic0,mic1,mic2,mic3`: `beam0` is the chip's conference beam,
//! `beam1` its speech-recognition beam, then the four raw microphones.
//!
//! Event lines on stdout, prose on stderr. Exit status 0 after
//! `capture_stopped`, 1 after `capture_failed`, 2 for a command line it does
//! not understand. SIGINT and SIGTERM stop the capture.

mod cli;
mod run;

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

use alsa_pcm::Capture;
use audio_input::ChannelLevel;
use capture_lines::CaptureLines;
use event_lines::{Lines, note};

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
    run::run(
        Capture::open_card(&args.card, spec),
        &mut levels,
        stop,
        &mut lines,
    )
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
        ] {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            let mut out = Vec::new();
            assert_eq!(main_with(&args, &mut out), USAGE_ERROR, "{args:?}");
            assert!(out.is_empty(), "{args:?}");
        }
    }
}
