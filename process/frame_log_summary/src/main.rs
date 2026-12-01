//! `frame_log_summary`: print what a frame log holds.
//!
//! ```text
//! frame_log_summary <log>
//! ```
//!
//! Prints one JSON object on stdout, the log's summary: its header, hello,
//! segments, losses and breaks, the blocks the capturing process's front end
//! did not take, blocks, late runs, wall-clock steps, end and tail. Exit status 0 when the summary was printed, whatever the log's tail
//! says; 1, with the reason on stderr and nothing on stdout, when the header is
//! unreadable, the log has no hello, or a read or a write failed; 2 for a
//! command line this does not understand.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

const EXIT_OK: u8 = 0;
const EXIT_FAILED: u8 = 1;
const EXIT_USAGE: u8 = 2;

const USAGE: &str = "usage: frame_log_summary <log>";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let code = run(&args, &mut io::stdout().lock(), &mut io::stderr().lock());
    ExitCode::from(code)
}

/// Summarise the log `args` names onto `out`, reporting a failure or a
/// command line not understood on `err`; returns the exit status.
fn run(args: &[OsString], out: &mut impl Write, err: &mut impl Write) -> u8 {
    let [log] = args else {
        // Nothing is left to report a failed write of the usage on.
        let _ = writeln!(err, "{USAGE}");
        return EXIT_USAGE;
    };
    let printed = frame_log_file::summarize(Path::new(log))
        .map_err(|e| e.to_string())
        .and_then(|summary| serde_json::to_string(&summary).map_err(|e| e.to_string()))
        .and_then(|line| {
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

    use frame_log::capture_stream::{Block, End, Event, Granted, Recording, SampleFormat};
    use frame_log::{
        BuildSource, Device, DeviceControl, Epoch, HostMicros, LogMeta, Timebase, WriterBuild,
        WriterInfo,
    };
    use frame_log_file::LogFile;
    use wire_frames::wide::{StreamEndReason, WideFrame, encode_wide};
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
        capture_with(false)
    }

    /// As [`capture`], its one block marked `front_end_lost` as given.
    fn capture_with(front_end_lost: bool) -> (tempfile::TempDir, PathBuf) {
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
            front_end_lost,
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
            front_end_lost: false,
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
    fn a_front_end_loss_is_printed_and_is_no_discontinuity() {
        let (_dir, log) = capture_with(true);
        let ran = summary(&[&log]);
        assert_eq!(ran.code, 0);
        assert!(ran.err.is_empty(), "{}", ran.err);
        let s = json(&ran);
        assert_eq!(s["tail"]["verdict"], "ended");
        assert_eq!(s["capture"]["schema"], 2);
        assert_eq!(
            s["front_end_losses"],
            serde_json::json!([{"at_frame": 0, "frames": PERIOD}])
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
    }
}
