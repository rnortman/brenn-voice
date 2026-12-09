//! `frame_log_summary`: print what a frame log, or a recording of one or more
//! of them, holds.
//!
//! ```text
//! frame_log_summary <log>
//! frame_log_summary --recording [--run <N>] <dir | log...>
//! ```
//!
//! The first form prints one JSON object on stdout, the log's summary: its
//! header, hello, segments, losses and breaks, the blocks the capturing
//! process's front end dropped and why where the record states it (`cause`
//! `queue_full` or `catching_up`, null before capture schema 3), blocks, late
//! runs, wall-clock steps, end and tail. A file read alone cannot tell a roll from a cut: a file closed by
//! a roll reads `unterminated`.
//!
//! The second prints one JSON object, the summary of one recording read across
//! its files: a directory's only run, or its run `N`; one file of any name; or
//! several files of one run in any order. It states each file read and how it
//! closed (`rolled` among them), the files missing before and between, the
//! same figures over the whole recording, and where and how the walk ended.
//! The form is chosen by the flag, never by how many paths are given.
//!
//! Exit status 0 when a summary was printed, whatever its tail says; 1, with
//! the reason on stderr and nothing on stdout, when a file would not open or
//! its header is unreadable, the log or the recording's first file has no
//! hello, or a read or a write failed; 2 for a command line or a selection of
//! files this does not understand.

use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const EXIT_OK: u8 = 0;
const EXIT_FAILED: u8 = 1;
const EXIT_USAGE: u8 = 2;

const USAGE: &str = "usage: frame_log_summary <log>\n       \
                     frame_log_summary --recording [--run <N>] <dir | log...>";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let code = run(&args, &mut io::stdout().lock(), &mut io::stderr().lock());
    ExitCode::from(code)
}

/// What a command line asks for.
enum Command {
    Log(PathBuf),
    Recording {
        run: Option<u32>,
        paths: Vec<PathBuf>,
    },
}

/// The command `args` states, or `None` for one not understood.
fn parse(args: &[OsString]) -> Option<Command> {
    match args {
        [flag, rest @ ..] if flag == "--recording" => {
            let (run, paths) = match rest {
                [flag, n, paths @ ..] if flag == "--run" => (Some(parse_run(n)?), paths),
                paths => (None, paths),
            };
            if paths.is_empty() || paths.iter().any(|p| p.to_string_lossy().starts_with("--")) {
                return None;
            }
            Some(Command::Recording {
                run,
                paths: paths.iter().map(PathBuf::from).collect(),
            })
        }
        [log] => Some(Command::Log(PathBuf::from(log))),
        _ => None,
    }
}

/// A run number: decimal digits only, no sign and no suffix, that fit a
/// `u32`.
fn parse_run(n: &OsStr) -> Option<u32> {
    let n = n.to_str()?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    n.parse().ok()
}

/// Summarise what `args` names onto `out`, reporting a failure or a command
/// line not understood on `err`; returns the exit status.
fn run(args: &[OsString], out: &mut impl Write, err: &mut impl Write) -> u8 {
    let Some(command) = parse(args) else {
        // Nothing is left to report a failed write of the usage on.
        let _ = writeln!(err, "{USAGE}");
        return EXIT_USAGE;
    };
    let line = match command {
        Command::Log(log) => frame_log_file::summarize(Path::new(&log))
            .map_err(|e| e.to_string())
            .and_then(|summary| serde_json::to_string(&summary).map_err(|e| e.to_string())),
        Command::Recording { run, paths } => {
            let selected = match frame_log_file::select(&paths, run) {
                Ok(selected) => selected,
                Err(e) => {
                    let _ = writeln!(err, "frame_log_summary: {e}");
                    return if e.is_io() { EXIT_FAILED } else { EXIT_USAGE };
                }
            };
            frame_log_file::summarize_recording(&selected)
                .map_err(|e| e.to_string())
                .and_then(|summary| serde_json::to_string(&summary).map_err(|e| e.to_string()))
        }
    };
    let printed = line.and_then(|line| {
        writeln!(out, "{line}")
            .and_then(|()| out.flush())
            .map_err(|e| format!("writing stdout: {e}"))
    });
    match printed {
        Ok(()) => EXIT_OK,
        Err(e) => {
            let _ = writeln!(err, "frame_log_summary: {e}");
            EXIT_FAILED
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::path::PathBuf;

    use frame_log::capture_stream::{
        Block, End, Event, Granted, Recording, SampleFormat, SeriesName,
    };
    use frame_log::{
        BuildSource, Device, DeviceControl, Epoch, HostMicros, LogMeta, Timebase, WriterBuild,
        WriterInfo,
    };
    use frame_log_file::LogFile;
    use wire_frames::wide::{FrontEndDropCause, StreamEndReason, WideFrame, encode_wide};
    use wire_frames::wire::SegmentStart;

    const PERIOD: usize = 320;

    struct Ran {
        code: u8,
        out: Vec<u8>,
        err: String,
    }

    fn summary(args: &[&dyn AsRef<std::ffi::OsStr>]) -> Ran {
        let args: Vec<OsString> = args.iter().map(|a| a.as_ref().to_owned()).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(&args, &mut out, &mut err);
        Ran {
            code,
            out,
            err: String::from_utf8(err).unwrap(),
        }
    }

    fn json(ran: &Ran) -> serde_json::Value {
        let stdout = std::str::from_utf8(&ran.out).unwrap();
        assert_eq!(stdout.lines().count(), 1, "{stdout}");
        serde_json::from_str(stdout).unwrap()
    }

    fn recording() -> Recording {
        Recording {
            record_id: "0123456789abcdef0123456789abcdef".to_owned(),
            pod_id: "bench".to_owned(),
            writer: WriterInfo {
                program: "test".to_owned(),
                build: WriterBuild {
                    commit: "c".repeat(40),
                    dirty: None,
                    source: BuildSource::Caller,
                },
            },
            device: Device {
                selector: "null".to_owned(),
                card_index: 0,
                card_name: "null".to_owned(),
                card_long_name: "null".to_owned(),
                pcm: "null".to_owned(),
                usb_id: None,
                usb: None,
            },
            granted: Granted {
                rate_hz: 16_000,
                channels: 2,
                sample_format: SampleFormat::S16Le,
                period_frames: PERIOD as u32,
                buffer_frames: 16 * PERIOD as u32,
            },
            layout: vec!["ch0".to_owned(), "ch1".to_owned()],
            device_control: DeviceControl { performed: false },
            device_state: None,
            timebase: Timebase {
                stream_key: 7,
                clock_id: 3,
                epoch: Epoch::new(0x0123_4567_89ab_cdef, 1_794_000_000_000_000),
                host_boot_id: "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0".to_owned(),
            },
        }
    }

    /// A two-channel capture of one period, ended as stopped, in a file.
    fn capture() -> (tempfile::TempDir, PathBuf) {
        capture_with(None)
    }

    /// As [`capture`], its one block's front-end drop as given.
    fn capture_with(front_end_dropped: Option<FrontEndDropCause>) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capture.framelog");
        let mut w = recording()
            .open(
                LogFile(File::create_new(&path).unwrap()),
                1_000_000,
                HostMicros(5_000_000),
            )
            .unwrap();
        w.block(Block {
            mono_us: 1_020_000,
            wall_us: HostMicros(5_020_000),
            first_frame: 0,
            backlog_frames: 0,
            pcm: vec![0; PERIOD * 4],
            front_end_dropped,
        })
        .unwrap();
        w.event(
            1_020_100,
            Event::End(End {
                reason: StreamEndReason::Stopped,
                at_frame: PERIOD as u64,
                wall_us: HostMicros(5_020_100),
                detail: "told to stop".to_owned(),
            }),
        )
        .unwrap();
        (dir, path)
    }

    /// The second file of a series of two, one period in each, the capture
    /// still running when it was cut off: it names the first, its first
    /// index is a period in, and it has no end.
    fn later_file() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let first = "0000000001-0123456789abcdef0123456789abcdef-0000000000.flog";
        let path = dir
            .path()
            .join("0000000001-0123456789abcdef0123456789abcdef-0000000001.flog");
        let rec = recording();
        let mut w = rec
            .open(
                LogFile(File::create_new(dir.path().join(first)).unwrap()),
                1_000_000,
                HostMicros(5_000_000),
            )
            .unwrap();
        let block = |at: u64| Block {
            mono_us: 1_000_000 + at * 1_000_000 / 16_000,
            wall_us: HostMicros(5_000_000 + at * 1_000_000 / 16_000),
            first_frame: at,
            backlog_frames: 0,
            pcm: vec![0; PERIOD * 4],
            front_end_dropped: None,
        };
        w.block(block(0)).unwrap();
        rec.roll(
            &mut w,
            LogFile(File::create_new(&path).unwrap()),
            1_000_000,
            HostMicros(5_000_000),
            HostMicros(5_030_000),
            first,
        )
        .map_err(|(e, _)| e)
        .unwrap();
        w.block(block(PERIOD as u64)).unwrap();
        (dir, path)
    }

    #[test]
    fn a_later_file_of_a_series_is_read_alone_from_its_first_audio() {
        let (_dir, log) = later_file();
        let ran = summary(&[&log]);
        assert_eq!(ran.code, 0);
        assert!(ran.err.is_empty(), "{}", ran.err);
        let s = json(&ran);
        assert_eq!(
            s["header"]["rolled_from"],
            "0000000001-0123456789abcdef0123456789abcdef-0000000000.flog"
        );
        assert_eq!(s["frames_delivered"], PERIOD);
        assert_eq!(s["segments"][0]["base_frame"], PERIOD);
        assert_eq!(s["segments"][0]["not_sent_frames"], 0);
        assert!(s["segments"][0]["end"].is_null(), "{}", s["segments"]);
        assert!(s["end"].is_null(), "{}", s["end"]);
        assert_eq!(s["tail"]["verdict"], "unterminated");
        assert_eq!(s["capture"]["started"]["mono_us"], 1_000_000);
    }

    fn fails(args: &[&dyn AsRef<std::ffi::OsStr>]) -> String {
        let ran = summary(args);
        assert_eq!(ran.code, 1);
        assert!(ran.out.is_empty());
        assert!(ran.err.starts_with("frame_log_summary: "), "{}", ran.err);
        ran.err
    }

    #[test]
    fn summary_prints_one_json_object_and_exits_0() {
        let (_dir, log) = capture();
        let ran = summary(&[&log]);
        assert_eq!(ran.code, 0);
        assert!(ran.err.is_empty(), "{}", ran.err);
        let s = json(&ran);
        assert_eq!(s["tail"]["verdict"], "ended");
        assert_eq!(s["hello"]["channels"], 2);
        assert_eq!(
            s["capture"]["channel_names"],
            serde_json::json!(["ch0", "ch1"])
        );
        assert_eq!(
            s["header"]["capture"]["timebase"],
            serde_json::json!({
                "stream_key": 7, "clock_id": 3,
                "epoch": {"id": "0123456789abcdef",
                          "first_seen_wall_us": 1_794_000_000_000_000_u64},
                "host_boot_id": "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0"
            })
        );
    }

    #[test]
    fn a_front_end_drop_is_printed_with_its_cause_and_is_no_discontinuity() {
        let (_dir, log) = capture_with(Some(FrontEndDropCause::CatchingUp));
        let ran = summary(&[&log]);
        assert_eq!(ran.code, 0);
        assert!(ran.err.is_empty(), "{}", ran.err);
        let s = json(&ran);
        assert_eq!(s["tail"]["verdict"], "ended");
        assert_eq!(s["capture"]["schema"], 3);
        assert_eq!(
            s["front_end_losses"],
            serde_json::json!([{"at_frame": 0, "frames": PERIOD, "cause": "catching_up"}])
        );
        assert_eq!(s["discontinuities"], serde_json::json!([]));
        assert_eq!(s["frames_recorded"], PERIOD);
        let (_dir, log) = capture();
        assert_eq!(
            json(&summary(&[&log]))["front_end_losses"],
            serde_json::json!([])
        );
    }

    #[test]
    fn a_torn_log_still_exits_0() {
        let (_dir, log) = capture();
        let bytes = fs::read(&log).unwrap();
        fs::write(&log, &bytes[..bytes.len() - 3]).unwrap();
        let ran = summary(&[&log]);
        assert_eq!(ran.code, 0);
        assert_eq!(json(&ran)["tail"]["verdict"], "torn");
    }

    #[test]
    fn an_unreadable_log_exits_1() {
        let dir = tempfile::tempdir().unwrap();
        fails(&[&dir.path().join("missing.framelog")]);
        let garbage = dir.path().join("garbage.framelog");
        fs::write(&garbage, b"not a frame log").unwrap();
        fails(&[&garbage]);
    }

    #[test]
    fn a_log_with_no_hello_exits_1() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("no-hello.framelog");
        let mut bytes = Vec::new();
        frame_log::write_header(
            &mut bytes,
            &LogMeta {
                build_id: "b".to_owned(),
                created_epoch_us: HostMicros(0),
                conn_seq: 0,
                rolled_from: None,
                capture: None,
            },
        )
        .unwrap();
        let mut frame = vec![0; 64];
        let n = encode_wide(
            &WideFrame::SegmentStart(SegmentStart {
                segment_id: 0,
                base_sample_index: 0,
                base_device_ts_us: 0,
                preroll_samples: 0,
            }),
            &mut frame,
        )
        .unwrap();
        frame_log::write_record(&mut bytes, HostMicros(0), &frame[..n]).unwrap();
        fs::write(&log, bytes).unwrap();
        let err = fails(&[&log]);
        assert!(err.contains("no hello"), "{err}");
    }

    #[test]
    fn a_command_line_it_does_not_understand_exits_2() {
        let p = Path::new("x");
        for args in [vec![], vec![&p as &dyn AsRef<std::ffi::OsStr>, &p]] {
            let ran = summary(&args);
            assert_eq!(ran.code, 2, "{}", args.len());
            assert!(ran.out.is_empty());
            assert_eq!(ran.err, format!("{USAGE}\n"));
        }
        let flagged: [&[&dyn AsRef<std::ffi::OsStr>]; 7] = [
            &[&"--recording"],
            &[&"--recording", &"--run", &"1"],
            &[&"--recording", &"--run", &"one", &p],
            &[&"--recording", &"--run", &"+1", &p],
            &[&"--recording", &"--run", &"", &p],
            &[&"--recording", &p, &"--run", &"1"],
            &[&"--run", &"1", &p],
        ];
        for args in flagged {
            let ran = summary(args);
            assert_eq!(ran.code, 2, "{}", args.len());
            assert!(ran.out.is_empty());
            assert_eq!(ran.err, format!("{USAGE}\n"));
        }
    }

    fn series_name(run: u32, seq: u32) -> String {
        SeriesName {
            run,
            record_id: "0123456789abcdef0123456789abcdef".to_owned(),
            seq,
        }
        .to_string()
    }

    /// Run `run` in `dir`: `files` files of one period each, rolled between,
    /// the last ended.
    fn write_run(dir: &Path, run: u32, files: u32) {
        let rec = recording();
        let mut w = rec
            .open(Vec::new(), 1_000_000, HostMicros(5_000_000))
            .unwrap();
        let block = |at: u64| Block {
            mono_us: 1_000_000 + at * 1_000_000 / 16_000,
            wall_us: HostMicros(5_000_000 + at * 1_000_000 / 16_000),
            first_frame: at,
            backlog_frames: 0,
            pcm: vec![0; PERIOD * 4],
            front_end_dropped: None,
        };
        for seq in 0..files {
            if seq > 0 {
                let old = rec
                    .roll(
                        &mut w,
                        Vec::new(),
                        1_000_000,
                        HostMicros(5_000_000),
                        HostMicros(5_030_000),
                        &series_name(run, seq - 1),
                    )
                    .unwrap();
                fs::write(dir.join(series_name(run, seq - 1)), old).unwrap();
            }
            w.block(block(w.position())).unwrap();
        }
        let at = w.position();
        w.event(
            2_000_000,
            Event::End(End {
                reason: StreamEndReason::Stopped,
                at_frame: at,
                wall_us: HostMicros(6_000_000),
                detail: "told to stop".to_owned(),
            }),
        )
        .unwrap();
        fs::write(dir.join(series_name(run, files - 1)), w.get_ref()).unwrap();
    }

    fn assert_whole_run_of_three(s: &serde_json::Value) {
        assert_eq!(s["frames_recorded"], 3 * PERIOD);
        assert_eq!(s["frames_delivered"], 3 * PERIOD);
        let closed: Vec<&str> = s["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["closed"].as_str().unwrap())
            .collect();
        assert_eq!(closed, ["rolled", "rolled", "ended"]);
        assert_eq!(s["tail"]["end"], "ended");
        assert_eq!(s["missing"]["prefix"], serde_json::Value::Null);
        assert_eq!(s["end"]["reason"], "stopped");
    }

    #[test]
    fn a_recording_is_summarised_from_its_directory_or_its_files() {
        let dir = tempfile::tempdir().unwrap();
        write_run(dir.path(), 1, 3);
        let ran = summary(&[&"--recording", &dir.path()]);
        assert_eq!(ran.code, 0, "{}", ran.err);
        assert!(ran.err.is_empty(), "{}", ran.err);
        assert_whole_run_of_three(&json(&ran));

        let files: Vec<PathBuf> = [2, 0, 1]
            .iter()
            .map(|s| dir.path().join(series_name(1, *s)))
            .collect();
        let mut args: Vec<&dyn AsRef<std::ffi::OsStr>> = vec![&"--recording"];
        args.extend(files.iter().map(|f| f as &dyn AsRef<std::ffi::OsStr>));
        let ran = summary(&args);
        assert_eq!(ran.code, 0, "{}", ran.err);
        assert_whole_run_of_three(&json(&ran));

        // One file through the flag is a recording of one file.
        let ran = summary(&[&"--recording", &files[0]]);
        assert_eq!(ran.code, 0, "{}", ran.err);
        let s = json(&ran);
        assert_eq!(s["files"].as_array().unwrap().len(), 1);
        assert_eq!(s["tail"]["end"], "ended");
    }

    #[test]
    fn a_directory_of_several_runs_needs_run_and_names_them() {
        let dir = tempfile::tempdir().unwrap();
        write_run(dir.path(), 1, 3);
        write_run(dir.path(), 2, 1);
        let ran = summary(&[&"--recording", &dir.path()]);
        assert_eq!(ran.code, 2);
        assert!(ran.out.is_empty());
        assert!(ran.err.starts_with("frame_log_summary: "), "{}", ran.err);
        assert!(ran.err.contains("run 1 record "), "{}", ran.err);
        assert!(ran.err.contains("3 files, seq 0 to 2"), "{}", ran.err);
        assert!(ran.err.contains("run 2 record "), "{}", ran.err);

        let ran = summary(&[&"--recording", &"--run", &"1", &dir.path()]);
        assert_eq!(ran.code, 0, "{}", ran.err);
        assert_whole_run_of_three(&json(&ran));

        let ran = summary(&[&"--recording", &"--run", &"5", &dir.path()]);
        assert_eq!(ran.code, 2);
        assert!(ran.err.contains("no run 5"), "{}", ran.err);
    }

    #[test]
    fn a_recording_whose_file_will_not_open_exits_1() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join(series_name(1, 0));
        let ran = summary(&[&"--recording", &missing]);
        assert_eq!(ran.code, 1);
        assert!(ran.out.is_empty());
        assert!(ran.err.contains(&series_name(1, 0)), "{}", ran.err);
    }
}
