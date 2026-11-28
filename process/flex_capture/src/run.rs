//! The wiring: a capture stream's turns to its event lines and its levels.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

use alsa_pcm::{Capture, CaptureError, Captured, ClockPair, Opened, clock_pair};
use audio_input::{ChannelLevel, LevelMeter, StreamSpec};
use capture_lines::CaptureLines;

/// What [`run`] uses of a capture stream: [`Capture`]'s own methods.
pub trait Stream<'s> {
    fn spec(&self) -> StreamSpec<'s>;
    fn opened(&self) -> &Opened;
    fn start(&mut self) -> Result<ClockPair, CaptureError>;
    fn turn(&mut self) -> Result<Captured<'_>, CaptureError>;
    fn stop(&mut self) -> Result<(), CaptureError>;
    fn position(&self) -> u64;
    fn gaps(&self) -> u64;
}

impl<'s> Stream<'s> for Capture<'s> {
    fn spec(&self) -> StreamSpec<'s> {
        Capture::spec(self)
    }
    fn opened(&self) -> &Opened {
        Capture::opened(self)
    }
    fn start(&mut self) -> Result<ClockPair, CaptureError> {
        Capture::start(self)
    }
    fn turn(&mut self) -> Result<Captured<'_>, CaptureError> {
        Capture::turn(self)
    }
    fn stop(&mut self) -> Result<(), CaptureError> {
        Capture::stop(self)
    }
    fn position(&self) -> u64 {
        Capture::position(self)
    }
    fn gaps(&self) -> u64 {
        Capture::gaps(self)
    }
}

/// The interval each `capture_level` line covers, in seconds of delivered
/// frames.
pub const LEVEL_INTERVAL_SECONDS: u64 = 10;

/// Exit status after `capture_stopped`.
pub const STOPPED: u8 = 0;

/// Exit status after `capture_failed`.
pub const FAILED: u8 = 1;

/// The stream `opened` holds, or, when it failed to open, `capture_failed` on
/// `lines` and the exit status [`FAILED`].
pub fn opened<S, W: Write>(
    opened: Result<S, CaptureError>,
    lines: &mut CaptureLines<W>,
) -> Result<S, u8> {
    opened.map_err(|e| failed(lines, &e, None))
}

/// Starts `capture` and turns it until `stop` is set or a turn fails, writing
/// its events to `lines` and its levels every [`LEVEL_INTERVAL_SECONDS`] into
/// `levels`, one per channel of its stream. `stop` is read before each turn.
/// Returns the exit status: [`STOPPED`] after `capture_stopped`, [`FAILED`]
/// after `capture_failed`. The stream stays open for the caller.
pub fn run<'s, S: Stream<'s>, W: Write>(
    capture: &mut S,
    levels: &mut [ChannelLevel],
    stop: &AtomicBool,
    lines: &mut CaptureLines<W>,
) -> u8 {
    let spec = capture.spec();
    let interval_frames = u64::from(spec.rate_hz()) * LEVEL_INTERVAL_SECONDS;
    let mut meter =
        LevelMeter::new(levels, &spec, interval_frames).expect("one level per channel of spec");
    let started_at = match capture.start() {
        Ok(at) => at,
        Err(e) => return failed(lines, &e, None),
    };
    lines.started(capture.opened(), &spec, started_at);
    while !stop.load(Ordering::SeqCst) {
        let interval_done = match capture.turn() {
            Ok(captured) => {
                lines.captured(&captured);
                match &captured {
                    Captured::Block {
                        block,
                        backlog_frames,
                        read_at,
                        ..
                    } => meter
                        .add(block)
                        .expect("a block of the meter's own stream")
                        .then_some((*backlog_frames, *read_at)),
                    Captured::Gap { .. } | Captured::Idle => None,
                }
            }
            Err(e) => return failed(lines, &e, Some(capture.position())),
        };
        if let Some((backlog_frames, read_at)) = interval_done {
            lines.level(
                capture.position(),
                backlog_frames,
                capture.gaps(),
                spec.roles(),
                meter.levels(),
                read_at,
            );
            meter.reset();
        }
    }
    match capture.stop() {
        Ok(()) => {
            lines.stopped(capture.position(), capture.gaps(), clock_pair());
            STOPPED
        }
        Err(e) => failed(lines, &e, Some(capture.position())),
    }
}

fn failed<W: Write>(
    lines: &mut CaptureLines<W>,
    error: &CaptureError,
    at_frame: Option<u64>,
) -> u8 {
    lines.failed(error, at_frame, clock_pair());
    FAILED
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_input::{ChannelRole, Gap, InputBlock, Lateness, LossCause, SampleFormat};
    use event_lines::Lines;
    use serde_json::Value;

    const ROLES: [ChannelRole; 6] = [
        ChannelRole::Beam { index: 0 },
        ChannelRole::Beam { index: 1 },
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
        ChannelRole::Microphone { index: 2 },
        ChannelRole::Microphone { index: 3 },
    ];

    fn spec() -> StreamSpec<'static> {
        StreamSpec::new(16_000, SampleFormat::S16Le, &ROLES).unwrap()
    }

    /// Event lines that set `stop` once `levels` `capture_level` lines are
    /// written: `null` delivers without pacing, so a run on it is bounded by
    /// what it has written.
    struct StopAfterLevels<'a> {
        written: Vec<u8>,
        levels: usize,
        stop: &'a AtomicBool,
    }

    impl Write for StopAfterLevels<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            let seen = parsed(&self.written)
                .iter()
                .filter(|line| line["event"] == "capture_level")
                .count();
            if seen >= self.levels {
                self.stop.store(true, Ordering::SeqCst);
            }
            Ok(())
        }
    }

    fn parsed(written: &[u8]) -> Vec<Value> {
        std::str::from_utf8(written)
            .expect("lines are UTF-8")
            .lines()
            .map(|line| serde_json::from_str(line).expect("a line is JSON"))
            .collect()
    }

    fn events(lines: &[Value]) -> Vec<&str> {
        lines.iter().map(|l| l["event"].as_str().unwrap()).collect()
    }

    #[test]
    fn a_capture_on_null_states_its_grant_its_levels_and_its_end() {
        let stop = AtomicBool::new(false);
        let mut lines = CaptureLines::new(Lines::new(
            "flex_capture",
            StopAfterLevels {
                written: Vec::new(),
                levels: 3,
                stop: &stop,
            },
        ));
        let mut levels = [ChannelLevel::default(); 6];
        let mut capture = Capture::open_device("null", spec()).expect("null opens");
        let status = run(&mut capture, &mut levels, &stop, &mut lines);
        assert_eq!(status, 0);
        let lines = parsed(&lines.into_inner().written);

        let started = &lines[0];
        assert_eq!(started["event"], "capture_started");
        assert_eq!(started["device"], "null");
        assert_eq!(started["granted"]["rate_hz"], 16_000);
        assert_eq!(started["granted"]["format"], "s16_le");
        assert_eq!(started["granted"]["channels"], 6);
        assert_eq!(started["granted"]["period_frames"], 320);
        assert_eq!(started["granted"]["buffer_frames"], 320 * 16);
        let roles: Vec<&str> = started["roles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.as_str().unwrap())
            .collect();
        assert_eq!(roles, ["beam0", "beam1", "mic0", "mic1", "mic2", "mic3"]);

        let level_lines: Vec<&Value> = lines
            .iter()
            .filter(|l| l["event"] == "capture_level")
            .collect();
        assert_eq!(level_lines.len(), 3);
        let mut last_frames = 0;
        for level in &level_lines {
            let channels: Vec<&str> = level["channels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["role"].as_str().unwrap())
                .collect();
            assert_eq!(channels, roles);
            let frames = level["frames"].as_u64().unwrap();
            assert!(frames > last_frames, "{frames} after {last_frames}");
            assert!(frames >= 160_000, "an interval is ten seconds of frames");
            last_frames = frames;
        }

        let stopped = lines.last().unwrap();
        assert_eq!(stopped["event"], "capture_stopped");
        assert!(stopped["frames"].as_u64().unwrap() >= last_frames);
        assert_eq!(stopped["gaps"], 0);
        assert!(
            !events(&lines).contains(&"capture_gap"),
            "{:?}",
            events(&lines)
        );
    }

    #[test]
    fn a_capture_told_to_stop_before_its_loop_is_an_empty_stopped_log() {
        let stop = AtomicBool::new(true);
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let mut levels = [ChannelLevel::default(); 6];
        let mut capture = Capture::open_device("null", spec()).expect("null opens");
        let status = run(&mut capture, &mut levels, &stop, &mut lines);
        assert_eq!(status, 0);
        let lines = parsed(&lines.into_inner());
        assert_eq!(events(&lines), ["capture_started", "capture_stopped"]);
        assert_eq!(lines[1]["frames"], 0);
        assert_eq!(lines[1]["gaps"], 0);
    }

    #[test]
    fn a_device_that_will_not_open_is_one_failed_line_and_exit_1() {
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let status = opened(Capture::open_device("no_such_pcm", spec()), &mut lines).err();
        assert_eq!(status, Some(1));
        let lines = parsed(&lines.into_inner());
        assert_eq!(events(&lines), ["capture_failed"]);
        assert_eq!(lines[0]["reason"], "open");
        assert!(lines[0]["at_frame"].is_null());
        assert!(
            lines[0]["detail"].as_str().unwrap().contains("no_such_pcm"),
            "{}",
            lines[0]
        );
    }

    // ── On a scripted stream ─────────────────────────────────────────────────

    const SCRIPTED_RATE: u32 = 1000;
    const TWO_MICS: [ChannelRole; 2] = [
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
    ];

    enum Turn {
        Block { frames: usize },
        Gap,
        Fail(CaptureError),
    }

    /// A stream that turns its script in order and sets `stop` once the script
    /// is spent.
    struct Scripted<'a> {
        spec: StreamSpec<'static>,
        opened: Opened,
        start_fails: bool,
        stop_fails: bool,
        script: std::collections::VecDeque<Turn>,
        stop: &'a AtomicBool,
        buf: Vec<u8>,
        position: u64,
        gaps: u64,
    }

    fn scripted(stop: &AtomicBool, script: Vec<Turn>) -> Scripted<'_> {
        let spec = StreamSpec::new(SCRIPTED_RATE, SampleFormat::S16Le, &TWO_MICS).unwrap();
        Scripted {
            spec,
            opened: Opened {
                card: None,
                device: "scripted".to_string(),
                granted: alsa_pcm::CaptureGranted {
                    rate_hz: SCRIPTED_RATE,
                    channels: 2,
                    format: SampleFormat::S16Le,
                    period_frames: 20,
                    buffer_frames: 320,
                },
            },
            start_fails: false,
            stop_fails: false,
            script: script.into(),
            stop,
            buf: Vec::new(),
            position: 0,
            gaps: 0,
        }
    }

    fn refused(reason: &str) -> CaptureError {
        CaptureError::Stream {
            reason: format!("scripted: {reason}"),
        }
    }

    impl<'s> Stream<'s> for Scripted<'_> {
        fn spec(&self) -> StreamSpec<'s> {
            self.spec
        }
        fn opened(&self) -> &Opened {
            &self.opened
        }
        fn start(&mut self) -> Result<ClockPair, CaptureError> {
            if self.start_fails {
                return Err(refused("the stream would not start"));
            }
            Ok(clock_pair())
        }
        fn turn(&mut self) -> Result<Captured<'_>, CaptureError> {
            let Some(turn) = self.script.pop_front() else {
                self.stop.store(true, Ordering::SeqCst);
                return Ok(Captured::Idle);
            };
            match turn {
                Turn::Block { frames } => {
                    let first_frame = self.position;
                    self.position += frames as u64;
                    self.buf = vec![0x10; frames * self.spec.frame_bytes()];
                    Ok(Captured::Block {
                        block: InputBlock::new(self.spec, first_frame, &self.buf).unwrap(),
                        lateness: Lateness::OnTime,
                        backlog_frames: 0,
                        read_at: clock_pair(),
                    })
                }
                Turn::Gap => {
                    self.gaps += 1;
                    Ok(Captured::Gap {
                        gap: Gap {
                            at_frame: self.position,
                            frames: None,
                            cause: LossCause::Overrun,
                        },
                        detail: "scripted overrun".to_string(),
                        at: clock_pair(),
                    })
                }
                Turn::Fail(e) => Err(e),
            }
        }
        fn stop(&mut self) -> Result<(), CaptureError> {
            if self.stop_fails {
                return Err(refused("the stream would not stop"));
            }
            Ok(())
        }
        fn position(&self) -> u64 {
            self.position
        }
        fn gaps(&self) -> u64 {
            self.gaps
        }
    }

    /// Runs `stream`, reading `stop`, to its end; returns the exit status and
    /// the lines.
    fn run_scripted(mut stream: Scripted<'_>, stop: &AtomicBool) -> (u8, Vec<Value>) {
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let mut levels = [ChannelLevel::default(); 2];
        let status = run(&mut stream, &mut levels, stop, &mut lines);
        (status, parsed(&lines.into_inner()))
    }

    #[test]
    fn a_stream_that_will_not_start_is_one_failed_line_with_no_frame_and_exit_1() {
        let stop = AtomicBool::new(false);
        let mut stream = scripted(&stop, vec![Turn::Block { frames: 20 }]);
        stream.start_fails = true;
        let (status, lines) = run_scripted(stream, &stop);
        assert_eq!(status, 1);
        assert_eq!(events(&lines), ["capture_failed"]);
        assert_eq!(lines[0]["reason"], "stream_died");
        assert!(lines[0]["at_frame"].is_null(), "{}", lines[0]);
        assert!(
            lines[0]["detail"]
                .as_str()
                .unwrap()
                .contains("would not start"),
            "{}",
            lines[0]
        );
    }

    #[test]
    fn a_stream_that_stalls_mid_capture_fails_at_its_position_with_exit_1() {
        let stop = AtomicBool::new(false);
        let stalled = CaptureError::Stalled {
            waited_ms: 2000,
            timeouts: 20,
        };
        let stream = scripted(
            &stop,
            vec![
                Turn::Block { frames: 20 },
                Turn::Block { frames: 20 },
                Turn::Fail(stalled),
            ],
        );
        let (status, lines) = run_scripted(stream, &stop);
        assert_eq!(status, 1);
        assert_eq!(events(&lines), ["capture_started", "capture_failed"]);
        assert_eq!(lines[1]["reason"], "stream_died");
        assert_eq!(lines[1]["at_frame"], 40);
    }

    #[test]
    fn a_stream_that_will_not_stop_fails_at_its_position_with_exit_1() {
        let stop = AtomicBool::new(false);
        let mut stream = scripted(&stop, vec![Turn::Block { frames: 20 }]);
        stream.stop_fails = true;
        let (status, lines) = run_scripted(stream, &stop);
        assert_eq!(status, 1);
        assert_eq!(events(&lines), ["capture_started", "capture_failed"]);
        assert_eq!(lines[1]["at_frame"], 20);
        assert!(
            lines[1]["detail"]
                .as_str()
                .unwrap()
                .contains("would not stop"),
            "{}",
            lines[1]
        );
    }

    #[test]
    fn a_gap_is_its_own_line_and_the_level_line_counts_it() {
        let stop = AtomicBool::new(false);
        // The interval is 10 000 frames at 1 kHz: the second block reaches it.
        let stream = scripted(
            &stop,
            vec![
                Turn::Block { frames: 6000 },
                Turn::Gap,
                Turn::Block { frames: 6000 },
            ],
        );
        let (status, lines) = run_scripted(stream, &stop);
        assert_eq!(status, 0);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "capture_gap",
                "capture_level",
                "capture_stopped"
            ]
        );
        assert_eq!(lines[1]["at_frame"], 6000);
        assert_eq!(lines[2]["frames"], 12_000);
        assert_eq!(lines[2]["gaps"], 1);
        assert_eq!(lines[3]["frames"], 12_000);
        assert_eq!(lines[3]["gaps"], 1);
    }
}
