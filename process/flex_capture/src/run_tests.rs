//! The capture loop's cases that run `flex_card::run` with this process's
//! plays beside it or its front end behind it.

mod tests {
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use alsa_pcm::Capture;
    use audio_input::{ChannelLevel, StreamSpec};
    use block_relay::Consumer;
    use capture_lines::CaptureLines;
    use capture_recorder::SeriesDir;
    use flex_card::{FAILED, Record, STOPPED, run};
    use wire_frames::wide::StreamEndReason;

    use crate::front::Front;
    use crate::play::Plays;
    use crate::scripted::Wrap;
    use crate::scripted::{BEAMS_KEY, CANCELLED_KEY, FRONT_ROLES, SharedBuf};
    use crate::scripted::{file_samples, loaded, loaded_at, no_front, plays_of, spoken};
    use aec_beams_front_end::{FrontArgs, LinesArgs, PipelineArgs};
    use flex_card::{CardArgs, RecordArgs};
    use scripted_card::{
        CLOCK_ID, COMMIT, EPOCH_ID, FakeOut, MEM_DIR, MemDest, MemDir, OutWrite, POD_ID, Pace,
        Paced, RECORD_ID, STREAM_KEY, Scripted, TWO, Turn, die, dir_record, mem_record, overrun,
        recording_for, unreached,
    };
    use std::sync::mpsc;

    use audio_input::{ChannelRole, SampleFormat};
    use block_relay::Handed;
    use event_lines::Lines;
    use frame_log::capture_stream::Recording;
    use front_end_lines::Detail;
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

    /// Event lines that set `stop` once `count` lines of `event` are written:
    /// `null` delivers without pacing, so a run on it is bounded by what it
    /// has written. With `drained`, before it sets `stop` it waits until the
    /// [`Paced`] consumer counting there has been handed the `frames` the
    /// last line of `event` states, or has ended: written on the capture's
    /// thread, that line is the capture's position, every frame before it
    /// already offered.
    struct StopAfter<'a> {
        written: Vec<u8>,
        event: &'static str,
        count: usize,
        stop: &'a AtomicBool,
        drained: Option<Pace>,
    }

    impl Write for StopAfter<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            let lines = parsed(&self.written);
            let seen: Vec<&Value> = lines
                .iter()
                .filter(|line| line["event"] == self.event)
                .collect();
            if seen.len() >= self.count {
                if let Some(pace) = &self.drained {
                    let frames = seen[seen.len() - 1]["frames"]
                        .as_u64()
                        .unwrap_or_else(|| panic!("{} states its frames", self.event));
                    pace.wait_until(|s| s.frames >= frames || s.ended);
                }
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

    /// A capture recorded in memory, for a run that is not about its
    /// recording.
    fn in_memory(recording: Recording) -> Record<MemDir> {
        mem_record(&MemDest::new(), recording, capture_recorder::STOP_BOUND)
    }

    /// A capture that plays nothing.
    fn no_play() -> Option<&'static mut Plays<FakeOut>> {
        None
    }

    // ── On a scripted stream ─────────────────────────────────────────────────

    fn scripted<'a>(stop: &'a AtomicBool, script: Vec<Turn>) -> Scripted<'a> {
        scripted_card::scripted(stop, &TWO, SampleFormat::S16Le, script)
    }

    fn block(frames: usize) -> Turn {
        Turn::Period { frames, backlog: 0 }
    }

    // ── Playing ──────────────────────────────────────────────────────────────

    /// Runs `stream` to its end with `plays`, not recorded; returns the exit
    /// status and the lines.
    fn run_playing(
        mut stream: Scripted<'_>,
        stop: &AtomicBool,
        plays: &mut Plays<FakeOut>,
    ) -> (u8, Vec<Value>) {
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let mut levels = [ChannelLevel::default(); 2];
        let record = in_memory(stream.recording());
        let status = run(
            &mut stream,
            &mut levels,
            stop,
            &mut lines,
            record,
            Some(plays),
            no_front(),
        )
        .status();
        (status, parsed(&lines.into_inner()))
    }

    fn blocks(n: usize) -> Vec<Turn> {
        (0..n).map(|_| block(20)).collect()
    }

    #[test]
    fn a_play_s_lines_come_between_the_capture_s_in_order() {
        let stop = AtomicBool::new(false);
        let mut plays = plays_of(Some(loaded(30, vec![0])), None, FakeOut::default());
        let (status, lines) = run_playing(scripted(&stop, blocks(4)), &stop, &mut plays);
        assert_eq!(status, STOPPED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "playback_started",
                "playback_ended",
                "capture_stopped"
            ]
        );
        assert_eq!(
            lines[1]["at_frame"], 20,
            "the first step follows the first turn"
        );
        assert_eq!(lines[1]["frames"], 30);
        assert_eq!(lines[2]["reason"], "played");
        assert_eq!(lines[2]["frames"], 30);
        assert_eq!(lines[2]["at_frame"], 40);
        assert_eq!(plays.out().written, file_samples(30));
        assert_eq!(plays.out().stops, 0);
    }

    #[test]
    fn a_text_s_lines_come_between_the_capture_s_in_order() {
        let stop = AtomicBool::new(false);
        let mut plays = plays_of(None, Some(spoken(30, vec![0])), FakeOut::default());
        let (status, lines) = run_playing(scripted(&stop, blocks(4)), &stop, &mut plays);
        assert_eq!(status, STOPPED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "playback_started",
                "playback_ended",
                "capture_stopped"
            ]
        );
        assert_eq!(lines[1]["source"], "speech");
        assert_eq!(lines[1]["text"], "Hello there.");
        assert_eq!(lines[1]["at_frame"], 20);
        assert_eq!(lines[1]["frames"], 30);
        assert_eq!(lines[2]["reason"], "played");
        assert_eq!(lines[2]["frames"], 30);
        assert_eq!(lines[2]["at_frame"], 40);
        assert_eq!(plays.out().written.len(), 60);
    }

    #[test]
    fn a_play_starts_at_its_position_and_not_before() {
        let stop = AtomicBool::new(false);
        let mut out = FakeOut::default();
        out.drains.extend([Ok(audio_output::Drained::Playing)]);
        let mut plays = plays_of(Some(loaded(10, vec![60])), None, out);
        let (status, lines) = run_playing(scripted(&stop, blocks(6)), &stop, &mut plays);
        assert_eq!(status, STOPPED);
        let started = lines
            .iter()
            .find(|l| l["event"] == "playback_started")
            .unwrap();
        assert_eq!(started["at_frame"], 60);
    }

    #[test]
    fn two_plays_are_numbered_and_each_ends_played() {
        let stop = AtomicBool::new(false);
        let mut plays = plays_of(Some(loaded(10, vec![0, 60])), None, FakeOut::default());
        let (status, lines) = run_playing(scripted(&stop, blocks(6)), &stop, &mut plays);
        assert_eq!(status, STOPPED);
        let plays_lines: Vec<(&str, u64, u64)> = lines
            .iter()
            .filter(|l| l.get("play").is_some())
            .map(|l| {
                (
                    l["event"].as_str().unwrap(),
                    l["play"].as_u64().unwrap(),
                    l["at_frame"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            plays_lines,
            [
                ("playback_started", 1, 20),
                ("playback_ended", 1, 40),
                ("playback_started", 2, 60),
                ("playback_ended", 2, 80),
            ]
        );
        assert_eq!(plays.out().written.len(), 40);
    }

    #[test]
    fn an_underrun_is_a_line_and_counted_on_the_play_s_end() {
        let stop = AtomicBool::new(false);
        let mut out = FakeOut::default();
        out.writes.extend([OutWrite::Take(10), OutWrite::Underrun]);
        let mut plays = plays_of(Some(loaded(30, vec![0])), None, out);
        let (status, lines) = run_playing(scripted(&stop, blocks(5)), &stop, &mut plays);
        assert_eq!(status, STOPPED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "playback_started",
                "playback_underrun",
                "playback_ended",
                "capture_stopped"
            ]
        );
        assert_eq!(lines[2]["frames_taken"], 10);
        assert_eq!(lines[2]["underruns"], 1);
        assert_eq!(lines[3]["underruns"], 1);
        assert_eq!(lines[3]["reason"], "played");
        assert_eq!(plays.out().written, file_samples(30));
    }

    #[test]
    fn a_stop_mid_play_ends_the_play_stopped_before_the_capture_and_exits_0() {
        let stop = AtomicBool::new(false);
        let mut out = FakeOut::default();
        out.writes.extend([OutWrite::Take(20); 10]);
        let mut plays = plays_of(Some(loaded(1000, vec![0])), None, out);
        let (status, lines) = run_playing(scripted(&stop, blocks(3)), &stop, &mut plays);
        assert_eq!(status, STOPPED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "playback_started",
                "playback_ended",
                "capture_stopped"
            ]
        );
        assert_eq!(lines[2]["reason"], "stopped");
        // Three blocks and the turn that finds the script spent: four writes.
        assert_eq!(lines[2]["frames"], 80);
        assert_eq!(lines[2]["at_frame"], 60);
        assert_eq!(plays.out().stops, 1);
    }

    #[test]
    fn a_dead_playback_stream_stops_the_capture_and_exits_1() {
        let stop = AtomicBool::new(false);
        let mut out = FakeOut::default();
        out.writes
            .extend([OutWrite::Take(20), OutWrite::Fatal("the device went away")]);
        let mut plays = plays_of(Some(loaded(100, vec![0])), None, out);
        let mut stream = scripted(&stop, blocks(10));
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let mut levels = [ChannelLevel::default(); 2];
        let record = in_memory(stream.recording());
        let status = run(
            &mut stream,
            &mut levels,
            &stop,
            &mut lines,
            record,
            Some(&mut plays),
            no_front(),
        )
        .status();
        let lines = parsed(&lines.into_inner());
        assert_eq!(status, FAILED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "playback_started",
                "playback_failed",
                "capture_stopped"
            ]
        );
        assert_eq!(lines[2]["reason"], "stream_died");
        assert_eq!(lines[2]["detail"], "the device went away");
        assert_eq!(lines[2]["frames"], 20);
        assert_eq!(lines[2]["at_frame"], 40);
        assert_eq!(lines[3]["frames"], 40);
        assert!(stream.stopped, "the capture was stopped");
        assert!(!stop.load(Ordering::SeqCst), "the loop ended on its own");
    }

    #[test]
    fn a_capture_that_dies_mid_play_stops_the_play_then_fails() {
        let stop = AtomicBool::new(false);
        let mut out = FakeOut::default();
        out.writes.extend([OutWrite::Take(20); 10]);
        let mut plays = plays_of(Some(loaded(1000, vec![0])), None, out);
        let (status, lines) = run_playing(
            scripted(&stop, vec![block(20), block(20), die()]),
            &stop,
            &mut plays,
        );
        assert_eq!(status, FAILED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "playback_started",
                "playback_ended",
                "capture_failed"
            ]
        );
        assert_eq!(lines[2]["reason"], "stopped");
        assert_eq!(lines[2]["frames"], 40);
        assert_eq!(lines[3]["reason"], "stream_died");
        assert_eq!(plays.out().stops, 1);
    }

    #[test]
    fn a_whole_run_on_null_plays_and_records_until_told_to_stop() {
        let stop = AtomicBool::new(false);
        let mut lines = CaptureLines::new(Lines::new(
            "flex_capture",
            StopAfter {
                written: Vec::new(),
                event: "playback_ended",
                count: 1,
                stop: &stop,
                drained: None,
            },
        ));
        let mut levels = [ChannelLevel::default(); 6];
        let mut capture = Capture::open_device("null", spec()).expect("null opens for capture");
        let playback = alsa_pcm::Playback::open_device("null", crate::play::spec(16_000))
            .expect("null opens for playback");
        let opened = playback.opened().clone();
        let schedule =
            crate::play::Schedule::of(Some(loaded_at(16_000, 1600, vec![0])), None).unwrap();
        let mut plays = Plays::new(schedule, playback, opened);
        let dir = tempfile::tempdir().unwrap();
        let (record, path) = dir_record(dir.path(), recording_for(capture.opened(), &ROLES));
        let status = run(
            &mut capture,
            &mut levels,
            &stop,
            &mut lines,
            record,
            Some(&mut plays),
            no_front(),
        )
        .status();
        assert_eq!(status, STOPPED);
        let lines = parsed(&lines.into_inner().written);
        // `null` delivers without pacing, so the capture may also report
        // itself late; the play's lines and the capture's ends are what count.
        let kept: Vec<&Value> = lines
            .iter()
            .filter(|l| l["event"] != "capture_late")
            .collect();
        let kept_events: Vec<&str> = kept.iter().map(|l| l["event"].as_str().unwrap()).collect();
        assert_eq!(
            kept_events,
            [
                "capture_started",
                "playback_started",
                "playback_ended",
                "capture_stopped"
            ]
        );
        assert_eq!(kept[0]["record_id"], RECORD_ID);
        assert_eq!(kept[1]["device"], "null");
        assert_eq!(kept[1]["granted"]["channels"], 2);
        assert_eq!(kept[1]["granted"]["rate_hz"], 16_000);
        assert_eq!(kept[2]["reason"], "played");
        assert_eq!(kept[2]["frames"], 1600);
        let summary = frame_log_file::summarize(&path).unwrap();
        let end = summary.end.unwrap();
        assert_eq!(end.reason, StreamEndReason::Stopped);
        assert_eq!(end.detail, "told to stop");
        assert_eq!(summary.tail.verdict, "ended");
        assert_eq!(
            summary.frames_delivered,
            kept[3]["frames"].as_u64().unwrap()
        );
    }

    const NULL_FRONT_ROLES: [ChannelRole; 3] = [
        ChannelRole::PlaybackReference,
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
    ];

    #[test]
    fn the_front_end_runs_on_a_real_pcm_s_blocks_into_its_lines_file() {
        let dir = tempfile::tempdir().unwrap();
        let lines_out = dir.path().join("front.jsonl");
        // `null` delivers without pacing: a queue longer than the run holds
        // every block, so none is dropped.
        let relay = flex_card::RelayArgs {
            queue_blocks: 2000,
            stall_frames: crate::scripted::UNREACHED_STALL,
        };
        let front_args = FrontArgs {
            pipeline: PipelineArgs {
                cancelled_stream_key: CANCELLED_KEY,
                beams_stream_key: BEAMS_KEY,
                canceller_partitions: 1,
                canceller_drift: 0.99999,
                array_mics: 2,
                array_spacing_frames: 1.54,
                beam_angles_deg: vec![30.0, 150.0],
                retain_frames: 16_000,
                reference_block_frames: 256,
                reference_floor: 0.0,
            },
            lines: LinesArgs {
                lines: Detail::Summary,
                lines_out: lines_out.to_str().unwrap().to_owned(),
            },
        };
        let args = CardArgs {
            card: "null".to_owned(),
            rate_hz: 16_000,
            format: SampleFormat::S16Le,
            roles: NULL_FRONT_ROLES.to_vec(),
            playback_mixer: None,
            record: RecordArgs {
                dir: MEM_DIR.to_owned(),
                limits: unreached(),
                pod_id: POD_ID.to_owned(),
                build_commit: COMMIT.to_owned(),
                stream_key: STREAM_KEY,
                clock_id: CLOCK_ID,
            },
        };
        let built = crate::front::build(&args, &front_args, None).expect("the front end builds");
        let file = front_end_lines::open_lines_out(&front_args.lines.lines_out)
            .expect("the lines file opens");
        // The queue takes every block, so each reaches the consumer without a
        // later offer; the stop waits until every one has, and the stop's
        // bound has nothing left to drain.
        let pace = Pace::open();
        let front = crate::front::start(
            built,
            brenn_stage::EpochId(EPOCH_ID),
            relay,
            Lines::new("flex_capture", file),
        )
        .wrapped(|inner| Paced {
            inner,
            pace: pace.clone(),
        });
        let stop = AtomicBool::new(false);
        let mut lines = CaptureLines::new(Lines::new(
            "flex_capture",
            StopAfter {
                written: Vec::new(),
                event: "capture_level",
                count: 1,
                stop: &stop,
                drained: Some(pace),
            },
        ));
        let mut levels = [ChannelLevel::default(); NULL_FRONT_ROLES.len()];
        let mut capture = Capture::open_device("null", args.spec()).expect("null opens");
        let record = in_memory(recording_for(capture.opened(), &NULL_FRONT_ROLES));
        let status = run(
            &mut capture,
            &mut levels,
            &stop,
            &mut lines,
            record,
            no_play(),
            Some(front),
        )
        .status();
        let lines = parsed(&lines.into_inner().written);
        assert_eq!(status, STOPPED, "{lines:?}");

        let started = of(&lines, "front_end_started");
        assert_eq!(started.len(), 1, "{lines:?}");
        let started = started[0];
        assert_eq!(started["clock_id"], CLOCK_ID);
        assert_eq!(started["nominal_rate_hz"], 16_000);
        assert_eq!(started["epoch_id"], EPOCH_HEX);
        assert_eq!(
            started["streams"],
            serde_json::json!({"captured": STREAM_KEY, "cancelled": CANCELLED_KEY,
                               "beams": BEAMS_KEY})
        );
        assert_eq!(started["canceller"]["mics"], 2);
        assert_eq!(started["canceller"]["partitions"], 1);
        assert_eq!(started["canceller"]["drift"], 0.99999);
        assert_eq!(started["array"]["mics"], 2);
        assert_eq!(
            started["beams"]["angles_deg"],
            serde_json::json!([30.0, 150.0])
        );
        assert_eq!(started["retain_frames"], 16_000);
        assert_eq!(started["queue_blocks"], 2000);
        assert_eq!(started["lines_out"], lines_out.to_str().unwrap());
        assert!(of(&lines, "front_end_failed").is_empty(), "{lines:?}");
        let stopped = of(&lines, "front_end_stopped");
        assert_eq!(stopped.len(), 1, "{lines:?}");
        assert_eq!(stopped[0]["end"], "stopped");
        assert_eq!(stopped[0]["blocks_dropped_queue_full"], 0);
        assert_eq!(stopped[0]["blocks_dropped_catching_up"], 0);
        assert_eq!(stopped[0]["frames_dropped"], 0);
        let captured_frames = lines.last().unwrap()["frames"].as_u64().unwrap();
        assert!(captured_frames >= 160_000, "{captured_frames}");

        let front_lines = parsed(&std::fs::read(&lines_out).unwrap());
        let times = of(&front_lines, "front_end_time");
        assert!(!times.is_empty(), "{front_lines:?}");
        for t in &times {
            assert_eq!(t["stream_key"], STREAM_KEY);
            assert_eq!(t["epoch_id"], EPOCH_HEX);
        }
        let blocks: u64 = times.iter().map(|t| t["blocks"].as_u64().unwrap()).sum();
        let frames: u64 = times.iter().map(|t| t["frames"].as_u64().unwrap()).sum();
        assert_eq!(blocks, stopped[0]["blocks_offered"].as_u64().unwrap());
        assert_eq!(frames, captured_frames, "every frame captured reached it");
        assert!(of(&front_lines, "front_end_discontinuity").is_empty());
        let depths = of(&front_lines, "front_end_depth");
        assert!(!depths.is_empty(), "{front_lines:?}");
        for d in &depths {
            assert_eq!(d["stream_key"], STREAM_KEY);
            assert_eq!(d["epoch_id"], EPOCH_HEX);
        }
    }

    fn front_scripted<'a>(stop: &'a AtomicBool, script: Vec<Turn>) -> Scripted<'a> {
        scripted_card::scripted(stop, &FRONT_ROLES, SampleFormat::S16Le, script)
    }

    /// Runs `stream` with `front` behind it into `record`; returns the exit
    /// status and the process's lines.
    fn run_fronted<S: SeriesDir, K: Consumer>(
        stream: &mut Scripted<'_>,
        stop: &AtomicBool,
        record: Record<S>,
        front: Front<K>,
    ) -> (u8, Vec<Value>) {
        let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
        let mut levels = [ChannelLevel::default(); FRONT_ROLES.len()];
        let status = run(
            stream,
            &mut levels,
            stop,
            &mut lines,
            record,
            no_play(),
            Some(front),
        )
        .status();
        (status, parsed(&lines.into_inner()))
    }

    fn of<'a>(lines: &'a [Value], event: &str) -> Vec<&'a Value> {
        lines.iter().filter(|l| l["event"] == event).collect()
    }

    const EPOCH_HEX: &str = "0123456789abcdef";

    #[test]
    fn a_front_end_runs_behind_the_capture_and_writes_its_lines_to_its_own_writer() {
        let stop = AtomicBool::new(false);
        let mut stream = front_scripted(&stop, blocks(60));
        let record = in_memory(stream.recording());
        let out = SharedBuf::default();
        let front = crate::scripted::front(100, Detail::Messages, out.clone());
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        assert_eq!(status, STOPPED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "front_end_started",
                "front_end_stopped",
                "capture_stopped"
            ]
        );
        let started = &lines[1];
        assert_eq!(started["clock_id"], CLOCK_ID);
        assert_eq!(started["nominal_rate_hz"], 1000);
        assert_eq!(started["epoch_id"], EPOCH_HEX);
        assert_eq!(
            started["streams"],
            serde_json::json!({"captured": STREAM_KEY, "cancelled": CANCELLED_KEY,
                               "beams": BEAMS_KEY})
        );
        assert_eq!(started["canceller"]["mics"], 2);
        assert_eq!(started["canceller"]["partitions"], 1);
        assert_eq!(started["canceller"]["drift"], 0.99);
        assert_eq!(started["array"]["mics"], 2);
        assert_eq!(started["beams"]["angles_deg"], serde_json::json!([90.0]));
        assert_eq!(started["retain_frames"], 1000);
        assert_eq!(started["queue_blocks"], 100);
        assert_eq!(started["lines"], "messages");
        assert_eq!(started["lines_out"], "scripted.jsonl");
        let stopped = &lines[2];
        assert_eq!(stopped["blocks_offered"], 60);
        assert_eq!(stopped["blocks_dropped_queue_full"], 0);
        assert_eq!(stopped["blocks_dropped_catching_up"], 0);
        assert_eq!(stopped["frames_dropped"], 0);
        assert_eq!(stopped["end"], "stopped");
        assert!(stopped["detail"].is_null());

        let front_lines = parsed(&out.bytes());
        let observations = of(&front_lines, "front_end_observation");
        // 1200 frames hold four of the canceller's blocks of 256.
        assert_eq!(observations.len(), 4 * 2, "{front_lines:?}");
        for (i, o) in observations.iter().enumerate() {
            assert_eq!(o["stream_key"], STREAM_KEY);
            assert_eq!(o["epoch_id"], EPOCH_HEX);
            assert_eq!(o["mic"], i % 2);
            assert_eq!(o["start_frame"], 256 * (i / 2) as u64);
            assert_eq!(o["end_frame"], 256 * (i / 2 + 1) as u64);
        }
        let depths = of(&front_lines, "front_end_depth");
        assert_eq!(depths.len(), 2, "one interval, closed at the finish");
        for (mic, d) in depths.iter().enumerate() {
            assert_eq!(d["mic"], mic);
            assert_eq!(d["stream_key"], STREAM_KEY);
            assert_eq!(d["epoch_id"], EPOCH_HEX);
            assert_eq!(
                (d["start_frame"].as_u64(), d["end_frame"].as_u64()),
                (Some(0), Some(1024))
            );
        }
        let times = of(&front_lines, "front_end_time");
        assert_eq!(times.len(), 1, "{front_lines:?}");
        assert_eq!(times[0]["stream_key"], STREAM_KEY);
        assert_eq!(times[0]["epoch_id"], EPOCH_HEX);
        assert_eq!(times[0]["blocks"], 60);
        assert_eq!(times[0]["frames"], 1200);
        assert!(of(&front_lines, "front_end_discontinuity").is_empty());
        assert!(
            front_lines
                .iter()
                .all(|l| !l["event"].as_str().unwrap().starts_with("capture_")),
            "the capture's lines are not the front end's"
        );
    }

    #[test]
    fn summary_lines_leave_out_the_observations() {
        let stop = AtomicBool::new(false);
        let mut stream = front_scripted(&stop, blocks(60));
        let record = in_memory(stream.recording());
        let out = SharedBuf::default();
        let front = crate::scripted::front(100, Detail::Summary, out.clone());
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        assert_eq!(status, STOPPED);
        assert_eq!(of(&lines, "front_end_started")[0]["lines"], "summary");
        let front_lines = parsed(&out.bytes());
        assert!(of(&front_lines, "front_end_observation").is_empty());
        assert_eq!(of(&front_lines, "front_end_depth").len(), 2);
        assert_eq!(of(&front_lines, "front_end_time").len(), 1);
    }

    #[test]
    fn a_capture_gap_reaches_the_front_end_with_its_address_and_cause() {
        let stop = AtomicBool::new(false);
        let mut script = blocks(10);
        script.push(overrun());
        script.extend(blocks(10));
        let mut stream = front_scripted(&stop, script);
        let record = in_memory(stream.recording());
        let out = SharedBuf::default();
        let front = crate::scripted::front(100, Detail::Summary, out.clone());
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        assert_eq!(status, STOPPED);
        assert_eq!(of(&lines, "capture_gap").len(), 1);
        let front_lines = parsed(&out.bytes());
        let breaks = of(&front_lines, "front_end_discontinuity");
        assert_eq!(breaks.len(), 1, "{front_lines:?}");
        let d = breaks[0];
        assert_eq!(d["stream_key"], STREAM_KEY);
        assert_eq!(d["epoch_id"], EPOCH_HEX);
        assert_eq!(d["at_frame"], 200);
        assert!(d["frames"].is_null(), "an overrun is a break: {d}");
        assert_eq!(d["cause"], "overrun");
        assert_eq!(of(&lines, "front_end_stopped")[0]["blocks_offered"], 20);
    }

    /// A consumer that fails on the block after `blocks` blocks.
    struct FailAfter<K> {
        inner: K,
        blocks: u64,
    }

    impl<K: Consumer> Consumer for FailAfter<K> {
        type Error = String;

        fn handed(&mut self, handed: Handed<'_>) -> Result<(), String> {
            if matches!(handed, Handed::Block(_)) {
                if self.blocks == 0 {
                    return Err("scripted: the front end failed".to_owned());
                }
                self.blocks -= 1;
            }
            self.inner.handed(handed).map_err(|e| e.to_string())
        }

        fn spent(&mut self, frames: u64, spent_us: u64) {
            self.inner.spent(frames, spent_us);
        }

        fn finish(&mut self) -> Result<(), String> {
            self.inner.finish().map_err(|e| e.to_string())
        }
    }

    #[test]
    fn a_front_end_that_fails_does_not_stop_the_capture_or_its_record_and_exits_1() {
        let stop = AtomicBool::new(false);
        let mut stream = front_scripted(&stop, blocks(30));
        let dir = tempfile::tempdir().unwrap();
        let (record, path) = dir_record(dir.path(), stream.recording());
        let out = SharedBuf::default();
        let front = crate::scripted::front(100, Detail::Summary, out.clone())
            .wrapped(|inner| FailAfter { inner, blocks: 3 });
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        assert_eq!(status, FAILED);
        let kept: Vec<&str> = events(&lines)
            .into_iter()
            .filter(|e| *e != "front_end_failed")
            .collect();
        assert_eq!(
            kept,
            [
                "capture_started",
                "front_end_started",
                "front_end_stopped",
                "capture_stopped"
            ]
        );
        let failed = of(&lines, "front_end_failed");
        assert_eq!(failed.len(), 1, "{lines:?}");
        assert_eq!(failed[0]["detail"], "scripted: the front end failed");
        let at = failed[0]["at_frame"].as_u64().unwrap();
        assert!(
            (80..=600).contains(&at),
            "seen after the failing block: {at}"
        );
        let stopped = of(&lines, "front_end_stopped")[0];
        assert_eq!(stopped["end"], "failed");
        assert_eq!(stopped["detail"], "scripted: the front end failed");
        assert_eq!(stopped["blocks_offered"], 30);
        assert_eq!(lines.last().unwrap()["frames"], 600);

        let summary = frame_log_file::summarize(&path).unwrap();
        assert_eq!(summary.frames_recorded, 600);
        assert_eq!(summary.blocks, Some(30));
        assert!(
            summary.front_end_losses.is_empty(),
            "{:?}",
            summary.front_end_losses
        );
        let end = summary.end.unwrap();
        assert_eq!(end.reason, StreamEndReason::Stopped);
        assert_eq!(end.detail, "told to stop");
        assert_eq!(summary.tail.verdict, "ended");
    }

    /// Asserts that the recording at `path` holds every one of `blocks`
    /// blocks of 20 frames, no loss, and its end as told to stop.
    fn assert_recorded_whole(path: &std::path::Path, blocks: u64) {
        let summary = frame_log_file::summarize(path).unwrap();
        assert_eq!(summary.frames_recorded, 20 * blocks);
        assert_eq!(summary.blocks, Some(blocks));
        assert!(summary.discontinuities.is_empty(), "{summary:?}");
        assert!(
            summary.front_end_losses.is_empty(),
            "{:?}",
            summary.front_end_losses
        );
        let end = summary.end.unwrap();
        assert_eq!(end.reason, StreamEndReason::Stopped);
        assert_eq!(end.detail, "told to stop");
        assert_eq!(summary.tail.verdict, "ended");
    }

    #[test]
    fn a_front_end_that_will_not_start_is_said_once_and_the_capture_goes_on_and_exits_1() {
        let stop = AtomicBool::new(false);
        let mut stream = front_scripted(&stop, blocks(30));
        let dir = tempfile::tempdir().unwrap();
        let (record, path) = dir_record(dir.path(), stream.recording());
        let out = SharedBuf::default();
        // The relay refuses a queue below its least, whatever that is.
        let front = crate::scripted::front(
            block_relay::MIN_QUEUE_BLOCKS - 1,
            Detail::Summary,
            out.clone(),
        );
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        assert_eq!(status, FAILED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "front_end_started",
                "front_end_failed",
                "front_end_stopped",
                "capture_stopped"
            ]
        );
        let failed = &lines[2];
        assert_eq!(failed["at_frame"], 0);
        let detail = failed["detail"].as_str().unwrap();
        assert!(
            detail.starts_with("the front end's thread would not start: "),
            "{detail}"
        );
        let stopped = &lines[3];
        assert_eq!(stopped["end"], "failed");
        assert_eq!(stopped["detail"], detail);
        assert_eq!(stopped["blocks_offered"], 0);
        assert_eq!(stopped["blocks_dropped_queue_full"], 0);
        assert_eq!(stopped["blocks_dropped_catching_up"], 0);
        assert_eq!(stopped["frames_dropped"], 0);
        assert_eq!(lines[4]["frames"], 600);
        assert!(out.bytes().is_empty(), "no consumer ran");
        assert_recorded_whole(&path, 30);
    }

    /// A consumer that holds the block after `blocks` blocks until the sender
    /// of `release` is dropped, then fails on it when `fails`.
    struct HeldAt<K> {
        inner: K,
        blocks: u64,
        release: mpsc::Receiver<()>,
        fails: bool,
    }

    impl<K: Consumer> Consumer for HeldAt<K> {
        type Error = String;

        fn handed(&mut self, handed: Handed<'_>) -> Result<(), String> {
            if matches!(handed, Handed::Block(_)) {
                if self.blocks == 0 {
                    let _ = self.release.recv();
                    if self.fails {
                        return Err("scripted: the front end failed".to_owned());
                    }
                }
                self.blocks = self.blocks.saturating_sub(1);
            }
            self.inner.handed(handed).map_err(|e| e.to_string())
        }

        fn spent(&mut self, frames: u64, spent_us: u64) {
            self.inner.spent(frames, spent_us);
        }

        fn finish(&mut self) -> Result<(), String> {
            self.inner.finish().map_err(|e| e.to_string())
        }
    }

    #[test]
    fn a_front_end_that_never_returns_is_stopped_stalled_and_the_capture_exits_1() {
        let stop = AtomicBool::new(false);
        let mut stream = front_scripted(&stop, blocks(10));
        let dir = tempfile::tempdir().unwrap();
        let (mut record, path) = dir_record(dir.path(), stream.recording());
        record.stop_bound = Duration::from_secs(1);
        let out = SharedBuf::default();
        let (release, held) = mpsc::channel();
        let front =
            crate::scripted::front(100, Detail::Summary, out.clone()).wrapped(|inner| HeldAt {
                inner,
                blocks: 0,
                release: held,
                fails: false,
            });
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        // The consumer's thread, left to itself, ends.
        drop(release);
        assert_eq!(status, FAILED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "front_end_started",
                "front_end_failed",
                "front_end_stopped",
                "capture_stopped"
            ]
        );
        assert_eq!(
            lines[2]["detail"],
            "the front end's thread did not end within 1000 ms of the stop; it is left to itself"
        );
        assert_eq!(lines[2]["at_frame"], 200);
        let stopped = &lines[3];
        assert_eq!(stopped["end"], "stalled");
        assert!(stopped["detail"].is_null());
        assert_eq!(stopped["blocks_offered"], 10);
        assert_eq!(stopped["blocks_dropped_queue_full"], 0);
        assert_eq!(stopped["blocks_dropped_catching_up"], 0);
        assert_eq!(lines[4]["frames"], 200);
        assert_recorded_whole(&path, 10);
    }

    #[test]
    fn a_held_front_end_is_given_up_and_the_capture_and_its_record_go_on() {
        let stop = AtomicBool::new(false);
        let mut stream = front_scripted(&stop, blocks(30));
        let dir = tempfile::tempdir().unwrap();
        let (record, path) = dir_record(dir.path(), stream.recording());
        let out = SharedBuf::default();
        let (release, held) = mpsc::channel();
        // Held in its first block for the whole run, behind two places: the
        // third block dropped reaches the bound.
        let mut front =
            crate::scripted::front(2, Detail::Summary, out.clone()).wrapped(|inner| HeldAt {
                inner,
                blocks: 0,
                release: held,
                fails: false,
            });
        front.relay.stall_frames = 60;
        let before = Instant::now();
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        let took = before.elapsed();
        drop(release);
        assert_eq!(status, FAILED);
        // The relay's finish did not wait for the held thread.
        assert!(took < capture_recorder::STOP_BOUND, "{took:?}");
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "front_end_started",
                "front_end_failed",
                "front_end_dropped",
                "front_end_stopped",
                "capture_stopped"
            ]
        );
        let failed = &lines[2];
        assert_eq!(
            failed["detail"],
            "the front end did not keep up: no block was taken for it for 60 frames of the \
             capture; its thread is left to itself"
        );
        let at = failed["at_frame"].as_u64().unwrap();
        assert!((80..=120).contains(&at), "{at}");
        // No interval ended: the one line is the run's, from its start.
        let dropped = &lines[3];
        assert_eq!(dropped["since_frame"], 0);
        assert_eq!(dropped["at_frame"], 600);
        assert_eq!(
            dropped["blocks_queue_full"].as_u64().unwrap()
                + dropped["blocks_catching_up"].as_u64().unwrap(),
            3
        );
        assert_eq!(dropped["frames"], 60);
        let stopped = &lines[4];
        assert_eq!(stopped["end"], "stalled");
        assert_eq!(stopped["blocks_offered"], 30);
        assert_eq!(
            stopped["blocks_dropped_queue_full"].as_u64().unwrap()
                + stopped["blocks_dropped_catching_up"].as_u64().unwrap(),
            3
        );
        assert_eq!(stopped["frames_dropped"], 60);
        assert_eq!(lines[5]["frames"], 600);

        let summary = frame_log_file::summarize(&path).unwrap();
        assert_eq!(summary.frames_recorded, 600);
        assert_eq!(summary.blocks, Some(30));
        let end = summary.end.unwrap();
        assert_eq!(end.reason, StreamEndReason::Stopped);
        assert_eq!(end.detail, "told to stop");
    }

    #[test]
    fn a_front_end_failure_first_seen_at_the_finish_is_said_once_at_the_capture_s_end() {
        let stop = AtomicBool::new(false);
        let mut stream = front_scripted(&stop, blocks(30));
        let (release, held) = mpsc::channel();
        // The last block's failure is let go only once the capture is
        // stopped, after the last turn's look at the relay.
        stream.on_stop = Some(Box::new(move || drop(release)));
        let dir = tempfile::tempdir().unwrap();
        let (record, path) = dir_record(dir.path(), stream.recording());
        let out = SharedBuf::default();
        let front =
            crate::scripted::front(100, Detail::Summary, out.clone()).wrapped(|inner| HeldAt {
                inner,
                blocks: 29,
                release: held,
                fails: true,
            });
        let (status, lines) = run_fronted(&mut stream, &stop, record, front);
        assert_eq!(status, FAILED);
        assert_eq!(
            events(&lines),
            [
                "capture_started",
                "front_end_started",
                "front_end_failed",
                "front_end_stopped",
                "capture_stopped"
            ]
        );
        let failed = &lines[2];
        assert_eq!(failed["at_frame"], 600);
        assert_eq!(failed["detail"], "scripted: the front end failed");
        let stopped = &lines[3];
        assert_eq!(stopped["end"], "failed");
        assert_eq!(stopped["detail"], "scripted: the front end failed");
        assert_eq!(stopped["blocks_offered"], 30);
        assert_eq!(lines[4]["frames"], 600);
        assert_recorded_whole(&path, 30);
    }
}
