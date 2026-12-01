//! The plays of a file through the card's playback stream: the file loaded as
//! frames for the stream, its starts as capture positions, and one step per
//! capture turn that begins a play when one is due, turns the running one and
//! writes its lines.

use std::io::Write;

use alsa_pcm::{Opened, PlaybackSpec, clock_pair};
use audio_output::{FramesOut, Play, PlayTurn};
use event_lines::Lines;
use playback_lines::{At, EndReason, FailReason, InPlay};
use wav_frames::WavFrames;

use crate::cli::PlayArgs;

/// The channels the process plays: the board's playback endpoint has two.
pub const PLAYBACK_CHANNELS: u16 = 2;

/// The playback stream the process demands at `rate_hz`, the capture's rate:
/// the same card: a second clock, the playback device's, at the capture's
/// nominal rate.
pub fn spec(rate_hz: u32) -> PlaybackSpec {
    PlaybackSpec {
        rate_hz,
        channels: u32::from(PLAYBACK_CHANNELS),
    }
}

/// A file loaded for playback.
pub struct Loaded {
    /// The file, as the lines name it.
    pub path: String,
    /// Its frames for the stream.
    pub wav: WavFrames,
    /// When each play starts, in frames the capture has delivered: frame
    /// indices of the capture clock, from 0 at the capture's open, in the
    /// epoch the process minted; strictly increasing.
    pub starts: Vec<u64>,
}

/// The file `play` names, as frames for a two-channel stream at `rate_hz`,
/// with its starts as capture positions. `Err` says why the file cannot be
/// played: it cannot be read, is not frames for the stream, or two starts are
/// closer together than the file's length plus one second.
pub fn load(play: &PlayArgs, rate_hz: u32) -> Result<Loaded, String> {
    let path = &play.path;
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let wav = wav_frames::frames_for(&bytes, rate_hz, PLAYBACK_CHANNELS)
        .map_err(|e| format!("{path}: {e}"))?;
    let rate = u64::from(rate_hz);
    let spacing = wav.frames + rate;
    if let Some(pair) = play
        .at_s
        .windows(2)
        .find(|pair| u64::from(pair[1] - pair[0]) * rate < spacing)
    {
        return Err(format!(
            "--play-at starts at {} s and {} s are closer together than {path}'s \
             {} frames at {rate_hz} Hz plus one second",
            pair[0], pair[1], wav.frames
        ));
    }
    let starts = play.at_s.iter().map(|&s| u64::from(s) * rate).collect();
    Ok(Loaded {
        path: path.clone(),
        wav,
        starts,
    })
}

/// The playback stream died; `playback_failed` has been written.
#[derive(Debug, PartialEq, Eq)]
pub struct Died;

/// The plays of one loaded file through `out`, the stream `opened` describes.
pub struct Plays<'f, O> {
    loaded: &'f Loaded,
    out: O,
    opened: Opened,
    /// The index in `loaded.starts` of the next play to begin.
    next: usize,
    /// The plays begun; the running one's number.
    play: u32,
    running: Option<Play<'f>>,
    /// Whether the running play's `playback_started` is written.
    announced: bool,
}

impl<'f, O: FramesOut> Plays<'f, O> {
    pub fn new(loaded: &'f Loaded, out: O, opened: Opened) -> Self {
        Self {
            loaded,
            out,
            opened,
            next: 0,
            play: 0,
            running: None,
            announced: false,
        }
    }

    /// One playback step, with the capture at `at_frame`: begins the next play
    /// when its start is reached and none is running, and turns the running
    /// one once, writing its lines. Does not wait.
    pub fn step<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> Result<(), Died> {
        if self.running.is_none() {
            match self.loaded.starts.get(self.next) {
                Some(&start) if at_frame >= start => {
                    self.next += 1;
                    self.play += 1;
                    self.announced = false;
                    self.running = Some(
                        Play::new(&self.loaded.wav.samples, usize::from(PLAYBACK_CHANNELS))
                            .expect("a loaded file is whole frames, at least one"),
                    );
                }
                _ => return Ok(()),
            }
        }
        let play = self.running.as_mut().expect("a play is running");
        let turn = play.turn(&mut self.out);
        let taken = play.frames_taken() as u64;
        let underruns = play.underruns();
        match turn {
            Ok(PlayTurn::Took { frames }) => {
                if frames > 0 && !self.announced {
                    let clocks = clock_pair();
                    self.announced = true;
                    playback_lines::started(
                        lines,
                        self.play,
                        &self.loaded.path,
                        &self.opened,
                        self.loaded.wav.file_channels,
                        self.loaded.wav.frames,
                        At {
                            frame: at_frame,
                            clocks,
                        },
                    );
                }
            }
            Ok(PlayTurn::Underrun) => {
                playback_lines::underrun(lines, self.play, taken, underruns, at(at_frame));
            }
            Ok(PlayTurn::Draining) => {}
            Ok(PlayTurn::Ended) => {
                self.running = None;
                playback_lines::ended(
                    lines,
                    self.play,
                    EndReason::Played,
                    taken,
                    underruns,
                    at(at_frame),
                );
            }
            Err(why) => {
                self.running = None;
                playback_lines::failed(
                    lines,
                    FailReason::StreamDied,
                    &why,
                    Some(InPlay {
                        play: self.play,
                        frames: taken,
                        at_frame,
                    }),
                    clock_pair(),
                );
                return Err(Died);
            }
        }
        Ok(())
    }

    /// Stop the running play, if one is: `playback_ended` with `stopped`, or,
    /// when the stream will not stop, `playback_failed` with `stream_died`.
    pub fn stop<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> Result<(), Died> {
        let Some(mut play) = self.running.take() else {
            return Ok(());
        };
        let taken = play.frames_taken() as u64;
        match play.stop(&mut self.out) {
            Ok(()) => {
                playback_lines::ended(
                    lines,
                    self.play,
                    EndReason::Stopped,
                    taken,
                    play.underruns(),
                    at(at_frame),
                );
                Ok(())
            }
            Err(why) => {
                playback_lines::failed(
                    lines,
                    FailReason::StreamDied,
                    &why,
                    Some(InPlay {
                        play: self.play,
                        frames: taken,
                        at_frame,
                    }),
                    clock_pair(),
                );
                Err(Died)
            }
        }
    }

    /// The stream the plays go through.
    #[cfg(test)]
    pub fn out(&self) -> &O {
        &self.out
    }
}

fn at(frame: u64) -> At {
    At {
        frame,
        clocks: clock_pair(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripted::{FakeOut, OutWrite, fake_out_opened, loaded};
    use audio_output::{Drained, PlaybackFault};
    use serde_json::Value;

    fn parsed(lines: Lines<Vec<u8>>) -> Vec<Value> {
        std::str::from_utf8(&lines.into_inner())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn events(lines: &[Value]) -> Vec<&str> {
        lines.iter().map(|l| l["event"].as_str().unwrap()).collect()
    }

    fn write_wav(dir: &std::path::Path, rate: u32, channels: u16, frames: usize) -> String {
        let path = dir.join("a.wav");
        let spec = hound::WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        for i in 0..frames * usize::from(channels) {
            w.write_sample(i as i16).unwrap();
        }
        w.finalize().unwrap();
        path.to_str().unwrap().to_owned()
    }

    #[test]
    fn the_playback_spec_at_16_khz_is_two_channels() {
        let spec = spec(16_000);
        assert_eq!((spec.rate_hz, spec.channels), (16_000, 2));
    }

    #[test]
    fn a_file_loads_as_frames_with_its_starts_as_capture_positions() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_wav(dir.path(), 1000, 1, 500);
        let play = PlayArgs {
            path: path.clone(),
            at_s: vec![2, 4],
        };
        let loaded = load(&play, 1000).unwrap();
        assert_eq!(loaded.path, path);
        assert_eq!(loaded.wav.frames, 500);
        assert_eq!(loaded.wav.file_channels, 1);
        assert_eq!(loaded.wav.samples.len(), 1000);
        assert_eq!(loaded.starts, [2000, 4000]);
    }

    #[test]
    fn starts_closer_than_the_file_plus_one_second_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_wav(dir.path(), 1000, 2, 1001);
        // 1001 frames plus 1000: two seconds apart is one frame short.
        let err = load(
            &PlayArgs {
                path: path.clone(),
                at_s: vec![0, 2],
            },
            1000,
        )
        .err()
        .unwrap();
        assert!(err.starts_with("--play-at starts at 0 s and 2 s"), "{err}");
        assert!(err.contains("1001 frames at 1000 Hz"), "{err}");
        let three = PlayArgs {
            path,
            at_s: vec![0, 3, 6],
        };
        assert_eq!(load(&three, 1000).unwrap().starts, [0, 3000, 6000]);
    }

    #[test]
    fn a_missing_file_or_a_refused_one_is_named_in_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.wav");
        let err = load(
            &PlayArgs {
                path: missing.to_str().unwrap().to_owned(),
                at_s: vec![0],
            },
            1000,
        )
        .err()
        .unwrap();
        assert!(err.starts_with(missing.to_str().unwrap()), "{err}");
        let other_rate = write_wav(dir.path(), 8000, 1, 10);
        let err = load(
            &PlayArgs {
                path: other_rate.clone(),
                at_s: vec![0],
            },
            1000,
        )
        .err()
        .unwrap();
        assert!(err.starts_with(&format!("{other_rate}: ")), "{err}");
    }

    /// Steps `plays` with the capture moving `per_step` frames a step, from 0,
    /// for `steps` steps or until it dies.
    fn stepped(
        plays: &mut Plays<'_, FakeOut>,
        steps: usize,
        per_step: u64,
    ) -> (Vec<Value>, Result<(), Died>) {
        let mut lines = Lines::new("flex_capture", Vec::new());
        let mut result = Ok(());
        for i in 0..steps as u64 {
            result = plays.step(i * per_step, &mut lines);
            if result.is_err() {
                break;
            }
        }
        (parsed(lines), result)
    }

    #[test]
    fn a_play_begins_at_its_start_writes_every_frame_and_ends_played() {
        let loaded = loaded(50, vec![40]);
        let mut plays = Plays::new(&loaded, FakeOut::default(), fake_out_opened());
        plays
            .out
            .writes
            .extend([OutWrite::Take(20), OutWrite::Take(0)]);
        plays.out.drains.extend([Ok(Drained::Playing)]);
        let (lines, result) = stepped(&mut plays, 10, 20);
        assert_eq!(result, Ok(()));
        assert_eq!(events(&lines), ["playback_started", "playback_ended"]);
        assert_eq!(lines[0]["play"], 1);
        assert_eq!(lines[0]["at_frame"], 40);
        assert_eq!(lines[0]["frames"], 50);
        assert_eq!(lines[0]["file_channels"], 1);
        assert_eq!(lines[0]["path"], "scripted.wav");
        assert_eq!(lines[0]["device"], "scripted-out");
        assert_eq!(lines[1]["reason"], "played");
        assert_eq!(lines[1]["frames"], 50);
        assert_eq!(lines[1]["underruns"], 0);
        // Take 20, take 0, take 30, drain Playing, drain Idle: steps 2 to 6.
        assert_eq!(lines[1]["at_frame"], 120);
        let out = plays.out();
        assert_eq!(out.written, loaded.wav.samples);
        assert_eq!(out.write_calls, 3);
        assert_eq!(out.drain_calls, 2);
        assert_eq!(out.written_while_draining, 0);
    }

    #[test]
    fn a_start_reached_while_a_play_runs_begins_after_it_ends() {
        let loaded = loaded(10, vec![0, 20]);
        let mut plays = Plays::new(&loaded, FakeOut::default(), fake_out_opened());
        plays
            .out
            .drains
            .extend([Ok(Drained::Playing), Ok(Drained::Playing)]);
        let (lines, _) = stepped(&mut plays, 10, 20);
        assert_eq!(
            events(&lines),
            [
                "playback_started",
                "playback_ended",
                "playback_started",
                "playback_ended"
            ]
        );
        // Write at 0, drains at 20, 40 and 60; the second begins at 80.
        assert_eq!(lines[1]["at_frame"], 60);
        assert_eq!(lines[2]["play"], 2);
        assert_eq!(lines[2]["at_frame"], 80);
        assert_eq!(plays.out().written.len(), 40);
    }

    #[test]
    fn an_underrun_is_its_line_and_the_play_goes_on() {
        let loaded = loaded(30, vec![0]);
        let mut plays = Plays::new(&loaded, FakeOut::default(), fake_out_opened());
        plays
            .out
            .writes
            .extend([OutWrite::Take(10), OutWrite::Underrun, OutWrite::Underrun]);
        let (lines, _) = stepped(&mut plays, 10, 20);
        assert_eq!(
            events(&lines),
            [
                "playback_started",
                "playback_underrun",
                "playback_underrun",
                "playback_ended"
            ]
        );
        assert_eq!(lines[1]["frames_taken"], 10);
        assert_eq!(lines[1]["underruns"], 1);
        assert_eq!(lines[2]["underruns"], 2);
        assert_eq!(lines[3]["underruns"], 2);
        assert_eq!(lines[3]["frames"], 30);
        assert_eq!(plays.out().written, loaded.wav.samples);
    }

    #[test]
    fn a_dead_stream_is_one_failed_line_and_no_more_plays() {
        let loaded = loaded(30, vec![0, 100]);
        let mut plays = Plays::new(&loaded, FakeOut::default(), fake_out_opened());
        plays
            .out
            .writes
            .extend([OutWrite::Take(10), OutWrite::Fatal("the device went away")]);
        let (lines, result) = stepped(&mut plays, 10, 20);
        assert_eq!(result, Err(Died));
        assert_eq!(events(&lines), ["playback_started", "playback_failed"]);
        assert_eq!(lines[1]["reason"], "stream_died");
        assert_eq!(lines[1]["detail"], "the device went away");
        assert_eq!(lines[1]["play"], 1);
        assert_eq!(lines[1]["frames"], 10);
        assert_eq!(lines[1]["at_frame"], 20);
    }

    #[test]
    fn a_drain_that_dies_is_a_failed_line() {
        let loaded = loaded(10, vec![0]);
        let mut plays = Plays::new(&loaded, FakeOut::default(), fake_out_opened());
        plays
            .out
            .drains
            .extend([Err(PlaybackFault::Fatal("drain: gone".into()))]);
        let (lines, result) = stepped(&mut plays, 5, 20);
        assert_eq!(result, Err(Died));
        assert_eq!(events(&lines), ["playback_started", "playback_failed"]);
        assert_eq!(lines[1]["frames"], 10);
    }

    #[test]
    fn a_stop_mid_play_stops_the_stream_and_ends_the_play_stopped() {
        let loaded = loaded(100, vec![0]);
        let mut plays = Plays::new(&loaded, FakeOut::default(), fake_out_opened());
        plays
            .out
            .writes
            .extend([OutWrite::Take(20), OutWrite::Take(20)]);
        let (_, _) = stepped(&mut plays, 2, 20);
        let mut lines = Lines::new("flex_capture", Vec::new());
        assert_eq!(plays.stop(40, &mut lines), Ok(()));
        assert_eq!(plays.stop(40, &mut lines), Ok(()), "nothing is running");
        let lines = parsed(lines);
        assert_eq!(events(&lines), ["playback_ended"]);
        assert_eq!(lines[0]["reason"], "stopped");
        assert_eq!(lines[0]["frames"], 40);
        assert_eq!(lines[0]["at_frame"], 40);
        assert_eq!(plays.out().stops, 1);
    }

    #[test]
    fn a_stop_the_stream_refuses_is_a_failed_line() {
        let loaded = loaded(100, vec![0]);
        let mut plays = Plays::new(&loaded, FakeOut::default(), fake_out_opened());
        plays.out.writes.extend([OutWrite::Take(20)]);
        plays.out.stop_fails = true;
        let _ = stepped(&mut plays, 1, 20);
        let mut lines = Lines::new("flex_capture", Vec::new());
        assert_eq!(plays.stop(20, &mut lines), Err(Died));
        let lines = parsed(lines);
        assert_eq!(events(&lines), ["playback_failed"]);
        assert_eq!(lines[0]["reason"], "stream_died");
        assert_eq!(lines[0]["frames"], 20);
    }

    #[test]
    fn a_stop_before_a_start_writes_nothing_and_touches_nothing() {
        let loaded = loaded(10, vec![1000]);
        let mut plays = Plays::new(&loaded, FakeOut::default(), fake_out_opened());
        let (lines, _) = stepped(&mut plays, 5, 20);
        let mut stop_lines = Lines::new("flex_capture", Vec::new());
        assert_eq!(plays.stop(80, &mut stop_lines), Ok(()));
        assert!(lines.is_empty());
        assert!(parsed(stop_lines).is_empty());
        let out = plays.out();
        assert_eq!((out.write_calls, out.drain_calls, out.stops), (0, 0, 0));
    }
}
