//! The plays through the card's playback stream: a file loaded and a text
//! synthesised as clips for the stream, their starts as capture positions,
//! and one step per capture turn that queues each play whose start is
//! reached, turns the queue once and writes what it says.

use std::io::Write;
use std::sync::Arc;

use alsa_pcm::{Opened, PlaybackSpec, clock_pair};
use audio_output::FramesOut;
use event_lines::Lines;
use playback_lines::{
    At, EndReason, EvictReason, FailReason, InPlay, RejectReason, Source, Synthesised,
};
use reply_playback::{
    Clip, Ending, Event, Eviction, Gain, PORTED_WAITING, Rejected, ReplyPlayback, Shape,
};
use synthesis::{Synthesiser, Text};

use crate::cli::{PlayArgs, SayArgs};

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

/// The shape of that stream: `rate_hz` nominal, [`PLAYBACK_CHANNELS`].
pub fn stream(rate_hz: u32) -> Shape {
    Shape {
        rate_hz,
        channels: PLAYBACK_CHANNELS,
    }
}

/// One thing to play: what it is, its frames for the stream, and its starts.
pub struct Item {
    /// What the lines name it.
    pub source: Source,
    /// Its frames, gain applied, for the stream.
    pub clip: Clip,
    /// When each play starts, in frames the capture has delivered: frame
    /// indices of the capture clock, from 0 at the capture's open, in the
    /// epoch the process minted; strictly increasing.
    pub starts: Vec<u64>,
}

/// `at_s`, whole seconds of captured frames, as capture positions at
/// `rate_hz`, the capture clock's nominal rate.
fn starts(at_s: &[u32], rate_hz: u32) -> Vec<u64> {
    at_s.iter()
        .map(|&s| u64::from(s) * u64::from(rate_hz))
        .collect()
}

/// The file `play` names, as a clip for a two-channel stream at `rate_hz`
/// at unity gain, with its starts as capture positions. `Err` says why the
/// file cannot be played: it cannot be read, or is not frames for the
/// stream.
pub fn load(play: &PlayArgs, rate_hz: u32) -> Result<Item, String> {
    let path = &play.path;
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let wav = wav_frames::frames_for(&bytes, rate_hz, PLAYBACK_CHANNELS)
        .map_err(|e| format!("{path}: {e}"))?;
    let clip = Clip::for_stream(
        Arc::from(wav.samples),
        stream(rate_hz),
        stream(rate_hz),
        Gain::UNITY,
    )
    .map_err(|e| format!("{path}: {e}"))?;
    Ok(Item {
        source: Source::File {
            path: path.clone(),
            file_channels: wav.file_channels,
        },
        clip,
        starts: starts(&play.at_s, rate_hz),
    })
}

/// `say`'s text, made into frames by `synthesiser` and into a clip for a
/// two-channel stream at `rate_hz` at unity gain, with its starts as capture
/// positions; `speech_synthesised` is written once the clip is made. The
/// call blocks until the source has answered or failed. `Err` is the detail
/// of the `playback_failed` the caller writes: the failure's text, or why
/// the speech is not frames for the stream.
pub fn synthesise<S: Synthesiser, W: Write>(
    say: &SayArgs,
    rate_hz: u32,
    synthesiser: &mut S,
    lines: &mut Lines<W>,
) -> Result<Item, String> {
    let text = Text::new(&say.text).expect("the command line refused what `Text` refuses");
    let before = clock_pair();
    let speech = synthesiser.synthesise(text).map_err(|e| e.to_string())?;
    let after = clock_pair();
    let (rate, channels, frames) = (speech.rate_hz(), speech.channels(), speech.frames());
    let clip = Clip::for_stream(
        Arc::from(speech.into_samples()),
        Shape {
            rate_hz: rate,
            channels,
        },
        stream(rate_hz),
        Gain::UNITY,
    )
    .map_err(|e| format!("the speech is not frames for the stream: {e}"))?;
    playback_lines::synthesised(
        lines,
        Synthesised {
            text: &say.text,
            url: &say.url,
            model: &say.model,
            voice: &say.voice,
            rate_hz: rate,
            channels,
            frames,
            elapsed_us: after.mono_us.saturating_sub(before.mono_us),
        },
        clock_pair(),
    );
    Ok(Item {
        source: Source::Speech {
            text: say.text.clone(),
        },
        clip,
        starts: starts(&say.at_s, rate_hz),
    })
}

/// What the process plays: the file's item and the text's, each when given,
/// and the starts of both in order of position, the file's first where two
/// are equal.
pub struct Schedule {
    items: Vec<Item>,
    /// Each start's position and the index in `items` of what it plays.
    starts: Vec<(u64, usize)>,
}

impl Schedule {
    /// The schedule of `file` and `text`; `None` when neither is given.
    pub fn of(file: Option<Item>, text: Option<Item>) -> Option<Schedule> {
        let items: Vec<Item> = file.into_iter().chain(text).collect();
        if items.is_empty() {
            return None;
        }
        let mut starts: Vec<(u64, usize)> = items
            .iter()
            .enumerate()
            .flat_map(|(i, item)| item.starts.iter().map(move |&at| (at, i)))
            .collect();
        starts.sort_by_key(|&(at, _)| at);
        Some(Schedule { items, starts })
    }
}

/// The playback stream died; `playback_failed` has been written.
#[derive(Debug, PartialEq, Eq)]
pub struct Died;

/// The plays of a schedule through `out`, the stream `opened` describes, on
/// a queue that holds [`PORTED_WAITING`] plays beyond the one running. A
/// play's owner is the index of its item: nothing here cuts by owner.
///
/// **Clocks.** `at_frame` is a frame index of the capture clock in the epoch
/// the process minted; the plays are on the playback device's clock, which
/// nothing here numbers. The two are related only by the pairs of readings
/// the lines carry.
pub struct Plays<O> {
    schedule: Schedule,
    queue: ReplyPlayback<usize>,
    out: O,
    opened: Opened,
    /// The index in the schedule's starts of the next to be reached.
    next: usize,
}

impl<O: FramesOut> Plays<O> {
    /// The plays of `schedule` through `out`, on a queue of the shape
    /// `opened` grants. A clip made for another shape is refused when its
    /// start is reached, as `playback_rejected` with `shape`.
    pub fn new(schedule: Schedule, out: O, opened: Opened) -> Self {
        let granted = Shape {
            rate_hz: opened.granted.rate_hz,
            channels: u16::try_from(opened.granted.channels)
                .expect("a stream opened with the channels demanded of it"),
        };
        Self {
            schedule,
            queue: ReplyPlayback::new(granted, PORTED_WAITING)
                .expect("a stream opened at a rate and with channels"),
            out,
            opened,
            next: 0,
        }
    }

    /// One playback step, with the capture at `at_frame`: every start reached
    /// is queued, interruptible, a refusal written as `playback_rejected`;
    /// then one turn of the queue, each thing it says written as its line.
    /// Does not wait.
    pub fn step<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> Result<(), Died> {
        while let Some(&(start, index)) = self.schedule.starts.get(self.next) {
            if start > at_frame {
                break;
            }
            self.next += 1;
            let item = &self.schedule.items[index];
            if let Err(why) = self.queue.enqueue(index, item.clip.clone(), true) {
                let reason = match why {
                    Rejected::QueueFull => RejectReason::QueueFull,
                    Rejected::Dead => RejectReason::StreamDead,
                    Rejected::Shape => RejectReason::Shape,
                };
                playback_lines::rejected(lines, &item.source, reason, at(at_frame));
            }
        }
        let mut told = Told::new(&self.schedule, &self.opened, at_frame, lines);
        self.queue.turn(&mut self.out, &mut |event| told.say(event));
        told.result()
    }

    /// End everything held: the running play is `playback_ended` with
    /// `stopped`, or `playback_evicted` when the device took none of it, and
    /// every waiting play `playback_evicted`; when the stream will not stop,
    /// `playback_failed` with `stream_died`. A start not yet reached is not
    /// queued and nothing is written of it.
    pub fn stop<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> Result<(), Died> {
        let mut told = Told::new(&self.schedule, &self.opened, at_frame, lines);
        self.queue.stop(&mut self.out, &mut |event| told.say(event));
        told.result()
    }

    /// The stream the plays go through.
    #[cfg(test)]
    pub fn out(&self) -> &O {
        &self.out
    }
}

/// What the queue says, written as lines with the capture at `at_frame`.
// TODO(quality-event-to-line-translation-lives-in-the-process): this
// translation of the queue's events and refusals into lines, and the one in
// `Plays::step`, belong with the lines once a second process plays through
// the queue.
struct Told<'a, W: Write> {
    schedule: &'a Schedule,
    opened: &'a Opened,
    at_frame: u64,
    lines: &'a mut Lines<W>,
    died: bool,
}

impl<'a, W: Write> Told<'a, W> {
    fn new(
        schedule: &'a Schedule,
        opened: &'a Opened,
        at_frame: u64,
        lines: &'a mut Lines<W>,
    ) -> Self {
        Self {
            schedule,
            opened,
            at_frame,
            lines,
            died: false,
        }
    }

    fn say(&mut self, event: Event<'_, usize>) {
        let at_frame = self.at_frame;
        let items = &self.schedule.items;
        let source = |owner: &usize| &items[*owner].source;
        match event {
            Event::Started {
                play,
                owner,
                frames,
            } => playback_lines::started(
                self.lines,
                play,
                source(owner),
                self.opened,
                frames,
                at(at_frame),
            ),
            Event::Underrun {
                play,
                frames_taken,
                underruns,
                ..
            } => playback_lines::underrun(self.lines, play, frames_taken, underruns, at(at_frame)),
            Event::Ended {
                play,
                how,
                frames_taken,
                underruns,
                ..
            } => {
                let reason = match how {
                    Ending::Played => EndReason::Played,
                    Ending::Cut => EndReason::Cut,
                    Ending::Stopped => EndReason::Stopped,
                };
                playback_lines::ended(
                    self.lines,
                    play,
                    reason,
                    frames_taken,
                    underruns,
                    at(at_frame),
                );
            }
            Event::Evicted {
                play,
                owner,
                why,
                frames,
            } => {
                let reason = match why {
                    Eviction::Cut => EvictReason::Cut,
                    Eviction::Stopped => EvictReason::Stopped,
                    Eviction::Died => EvictReason::StreamDied,
                };
                playback_lines::evicted(
                    self.lines,
                    play,
                    source(owner),
                    reason,
                    frames,
                    at(at_frame),
                );
            }
            Event::Died { reason, during } => {
                self.died = true;
                playback_lines::failed(
                    self.lines,
                    FailReason::StreamDied,
                    &reason,
                    during.map(|d| InPlay {
                        play: d.play,
                        frames: d.frames_taken,
                        at_frame,
                    }),
                    clock_pair(),
                );
            }
        }
    }

    fn result(&self) -> Result<(), Died> {
        if self.died { Err(Died) } else { Ok(()) }
    }
}

/// The capture at `frame`, with the clocks read now.
fn at(frame: u64) -> At {
    At {
        frame,
        clocks: clock_pair(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripted::{
        FakeOut, OutWrite, RATE, file_samples, loaded, loaded_at, plays_of, spoken,
    };
    use audio_output::{Drained, PlaybackFault};
    use serde_json::Value;
    use synthesis::{Failure, FailureKind, Speech};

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

    /// The plays of a file alone, scripted by `script` before they begin.
    fn file_plays(item: Item, script: impl FnOnce(&mut FakeOut)) -> Plays<FakeOut> {
        let mut out = FakeOut::default();
        script(&mut out);
        plays_of(Some(item), None, out)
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
        let item = load(&play, 1000).unwrap();
        assert_eq!(
            item.source,
            Source::File {
                path,
                file_channels: 1
            }
        );
        assert_eq!(item.clip.frames(), 500);
        assert_eq!(item.starts, [2000, 4000]);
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

    #[test]
    fn starts_closer_than_the_file_is_long_are_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_wav(dir.path(), 1000, 2, 1001);
        let item = load(
            &PlayArgs {
                path,
                at_s: vec![0, 1],
            },
            1000,
        )
        .unwrap();
        assert_eq!(item.starts, [0, 1000]);
    }

    /// Steps `plays` with the capture moving `per_step` frames a step, from 0,
    /// for `steps` steps or until it dies.
    fn stepped(
        plays: &mut Plays<FakeOut>,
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
        let mut plays = file_plays(loaded(50, vec![40]), |out| {
            out.writes.extend([OutWrite::Take(20), OutWrite::Take(0)]);
            out.drains.extend([Ok(Drained::Playing)]);
        });
        let (lines, result) = stepped(&mut plays, 10, 20);
        assert_eq!(result, Ok(()));
        assert_eq!(events(&lines), ["playback_started", "playback_ended"]);
        assert_eq!(lines[0]["play"], 1);
        assert_eq!(lines[0]["at_frame"], 40);
        assert_eq!(lines[0]["frames"], 50);
        assert_eq!(lines[0]["source"], "file");
        assert_eq!(lines[0]["file_channels"], 1);
        assert_eq!(lines[0]["path"], "scripted.wav");
        assert_eq!(lines[0]["device"], "scripted-out");
        assert_eq!(lines[1]["reason"], "played");
        assert_eq!(lines[1]["frames"], 50);
        assert_eq!(lines[1]["underruns"], 0);
        // Take 20, take 0, take 30, drain Playing, drain Idle: steps 2 to 6.
        assert_eq!(lines[1]["at_frame"], 120);
        let out = plays.out();
        assert_eq!(out.written, file_samples(50));
        assert_eq!(out.write_calls, 3);
        assert_eq!(out.drain_calls, 2);
        assert_eq!(out.written_while_draining, 0);
    }

    #[test]
    fn a_start_reached_while_a_play_runs_begins_after_it_ends() {
        let mut plays = file_plays(loaded(10, vec![0, 20]), |out| {
            out.drains
                .extend([Ok(Drained::Playing), Ok(Drained::Playing)]);
        });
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
    fn two_starts_inside_one_play_give_two_plays_the_second_after_the_first_ended() {
        let mut plays = file_plays(loaded(100, vec![0, 20]), |out| {
            out.writes.extend([OutWrite::Take(20), OutWrite::Take(20)]);
        });
        let (lines, result) = stepped(&mut plays, 12, 20);
        assert_eq!(result, Ok(()));
        assert_eq!(
            events(&lines),
            [
                "playback_started",
                "playback_ended",
                "playback_started",
                "playback_ended"
            ]
        );
        // Takes at 0 and 20, the rest at 40, drain Idle at 60; the second at 80.
        assert_eq!(lines[1]["at_frame"], 60);
        assert_eq!(lines[1]["frames"], 100);
        assert_eq!(
            (lines[2]["play"].clone(), lines[2]["at_frame"].clone()),
            (2.into(), 80.into())
        );
        let mut twice = file_samples(100);
        twice.extend(file_samples(100));
        assert_eq!(plays.out().written, twice);
    }

    #[test]
    fn a_third_and_a_fourth_start_inside_the_first_play_wait_and_are_rejected() {
        let mut plays = file_plays(loaded(100, vec![0, 20, 40, 60]), |out| {
            out.writes.extend([OutWrite::Take(10); 8]);
        });
        let (lines, result) = stepped(&mut plays, 4, 20);
        assert_eq!(result, Ok(()));
        assert_eq!(events(&lines), ["playback_started", "playback_rejected"]);
        assert_eq!(lines[1]["reason"], "queue_full");
        assert_eq!(lines[1]["at_frame"], 60);
        assert_eq!(lines[1]["source"], "file");
        assert!(lines[1].get("play").is_none(), "{}", lines[1]);
        let mut lines = Lines::new("flex_capture", Vec::new());
        assert_eq!(plays.stop(80, &mut lines), Ok(()));
        let lines = parsed(lines);
        assert_eq!(
            events(&lines),
            ["playback_ended", "playback_evicted", "playback_evicted"]
        );
        assert_eq!(lines[0]["reason"], "stopped");
        assert_eq!(
            lines
                .iter()
                .skip(1)
                .map(|l| (l["play"].as_u64().unwrap(), l["reason"].as_str().unwrap()))
                .collect::<Vec<_>>(),
            [(2, "stopped"), (3, "stopped")]
        );
    }

    #[test]
    fn a_clip_for_another_shape_than_the_stream_granted_is_rejected_and_plays_nothing() {
        let mut plays = file_plays(loaded_at(RATE * 2, 100, vec![0]), |_| {});
        let (lines, result) = stepped(&mut plays, 2, 20);
        assert_eq!(result, Ok(()));
        assert_eq!(events(&lines), ["playback_rejected"]);
        assert_eq!(lines[0]["reason"], "shape");
        assert_eq!(lines[0]["at_frame"], 0);
        assert_eq!(plays.out().write_calls, 0);
    }

    #[test]
    fn a_stop_with_one_waiting_evicts_it() {
        let mut plays = file_plays(loaded(100, vec![0, 20]), |out| {
            out.writes.extend([OutWrite::Take(20), OutWrite::Take(20)]);
        });
        let _ = stepped(&mut plays, 2, 20);
        let mut lines = Lines::new("flex_capture", Vec::new());
        assert_eq!(plays.stop(40, &mut lines), Ok(()));
        let lines = parsed(lines);
        assert_eq!(events(&lines), ["playback_ended", "playback_evicted"]);
        assert_eq!(lines[1]["play"], 2);
        assert_eq!(lines[1]["reason"], "stopped");
        assert_eq!(lines[1]["frames"], 100);
        assert_eq!(lines[1]["path"], "scripted.wav");
        assert_eq!(lines[1]["at_frame"], 40);
    }

    #[test]
    fn an_underrun_is_its_line_and_the_play_goes_on() {
        let mut plays = file_plays(loaded(30, vec![0]), |out| {
            out.writes
                .extend([OutWrite::Take(10), OutWrite::Underrun, OutWrite::Underrun]);
        });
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
        assert_eq!(plays.out().written, file_samples(30));
    }

    #[test]
    fn a_dead_stream_is_one_failed_line_and_no_more_plays() {
        let mut plays = file_plays(loaded(30, vec![0, 100]), |out| {
            out.writes
                .extend([OutWrite::Take(10), OutWrite::Fatal("the device went away")]);
        });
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
    fn a_dead_stream_evicts_the_waiting_play_after_its_failed_line() {
        let mut plays = file_plays(loaded(30, vec![0, 20]), |out| {
            out.writes
                .extend([OutWrite::Take(10), OutWrite::Fatal("the device went away")]);
        });
        let (lines, result) = stepped(&mut plays, 10, 20);
        assert_eq!(result, Err(Died));
        assert_eq!(
            events(&lines),
            ["playback_started", "playback_failed", "playback_evicted"]
        );
        assert_eq!(lines[2]["play"], 2);
        assert_eq!(lines[2]["reason"], "stream_died");
    }

    #[test]
    fn a_drain_that_dies_is_a_failed_line() {
        let mut plays = file_plays(loaded(10, vec![0]), |out| {
            out.drains
                .extend([Err(PlaybackFault::Fatal("drain: gone".into()))]);
        });
        let (lines, result) = stepped(&mut plays, 5, 20);
        assert_eq!(result, Err(Died));
        assert_eq!(events(&lines), ["playback_started", "playback_failed"]);
        assert_eq!(lines[1]["frames"], 10);
    }

    #[test]
    fn a_stop_mid_play_stops_the_stream_and_ends_the_play_stopped() {
        let mut plays = file_plays(loaded(100, vec![0]), |out| {
            out.writes.extend([OutWrite::Take(20), OutWrite::Take(20)]);
        });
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
        let mut plays = file_plays(loaded(100, vec![0]), |out| {
            out.writes.extend([OutWrite::Take(20)]);
            out.stop_fails = true;
        });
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
        let mut plays = file_plays(loaded(10, vec![1000]), |_| {});
        let (lines, _) = stepped(&mut plays, 5, 20);
        let mut stop_lines = Lines::new("flex_capture", Vec::new());
        assert_eq!(plays.stop(80, &mut stop_lines), Ok(()));
        assert!(lines.is_empty());
        assert!(parsed(stop_lines).is_empty());
        let out = plays.out();
        assert_eq!((out.write_calls, out.drain_calls, out.stops), (0, 0, 0));
    }

    #[test]
    fn a_schedule_needs_a_file_or_a_text() {
        assert!(Schedule::of(None, None).is_none());
        assert!(Schedule::of(Some(loaded(10, vec![0])), None).is_some());
        assert!(Schedule::of(None, Some(spoken(10, vec![0]))).is_some());
        assert!(Schedule::of(Some(loaded(10, vec![0])), Some(spoken(10, vec![0]))).is_some());
    }

    #[test]
    fn a_text_alone_plays_at_its_start_every_frame_and_ends_played() {
        let mut plays = plays_of(None, Some(spoken(30, vec![40])), FakeOut::default());
        let (lines, result) = stepped(&mut plays, 10, 20);
        assert_eq!(result, Ok(()));
        assert_eq!(events(&lines), ["playback_started", "playback_ended"]);
        assert_eq!(lines[0]["source"], "speech");
        assert_eq!(lines[0]["text"], "Hello there.");
        assert!(lines[0].get("path").is_none(), "{}", lines[0]);
        assert_eq!(lines[0]["at_frame"], 40);
        assert_eq!(lines[0]["frames"], 30);
        assert_eq!(lines[1]["reason"], "played");
        assert_eq!(lines[1]["frames"], 30);
        let want: Vec<i16> = (0..30).flat_map(|i| [-1 - i as i16; 2]).collect();
        assert_eq!(plays.out().written, want);
    }

    #[test]
    fn a_file_and_a_text_play_in_the_order_of_their_starts_the_file_first_at_a_tie() {
        let mut plays = plays_of(
            Some(loaded(10, vec![0, 100])),
            Some(spoken(10, vec![0, 60])),
            FakeOut::default(),
        );
        let (lines, result) = stepped(&mut plays, 20, 20);
        assert_eq!(result, Ok(()));
        let started: Vec<(u64, &str)> = lines
            .iter()
            .filter(|l| l["event"] == "playback_started")
            .map(|l| (l["play"].as_u64().unwrap(), l["source"].as_str().unwrap()))
            .collect();
        assert_eq!(
            started,
            [(1, "file"), (2, "speech"), (3, "speech"), (4, "file")]
        );
        assert_eq!(
            lines
                .iter()
                .filter(|l| l["event"] == "playback_ended" && l["reason"] == "played")
                .count(),
            4
        );
    }

    /// A synthesiser that answers once, with `answer`, and counts its calls.
    struct Scripted {
        answer: Option<Result<Speech, Failure>>,
        asked: Vec<String>,
    }

    impl Synthesiser for Scripted {
        fn synthesise(&mut self, text: Text<'_>) -> Result<Speech, Failure> {
            self.asked.push(text.as_str().to_owned());
            self.answer.take().expect("asked once")
        }
    }

    fn say_args() -> SayArgs {
        SayArgs {
            text: " Hello there. ".to_owned(),
            at_s: vec![1, 3],
            url: "http://127.0.0.1:8000".to_owned(),
            model: "kokoro".to_owned(),
            voice: "af_heart".to_owned(),
        }
    }

    #[test]
    fn a_text_synthesised_is_one_line_and_a_clip_for_the_stream() {
        let mut source = Scripted {
            answer: Some(Ok(Speech::new(vec![7; 250], RATE, 1).unwrap())),
            asked: vec![],
        };
        let mut lines = Lines::new("flex_capture", Vec::new());
        let item = synthesise(&say_args(), RATE, &mut source, &mut lines).unwrap();
        assert_eq!(source.asked, [" Hello there. "]);
        assert_eq!(
            item.source,
            Source::Speech {
                text: " Hello there. ".to_owned()
            }
        );
        assert_eq!(item.clip.frames(), 250);
        assert_eq!(item.starts, [1000, 3000]);
        let lines = parsed(lines);
        assert_eq!(events(&lines), ["speech_synthesised"]);
        let line = &lines[0];
        assert_eq!(line["text"], " Hello there. ");
        assert_eq!(line["url"], "http://127.0.0.1:8000");
        assert_eq!(line["model"], "kokoro");
        assert_eq!(line["voice"], "af_heart");
        assert_eq!(line["rate_hz"], RATE);
        assert_eq!(line["channels"], 1);
        assert_eq!(line["frames"], 250);
        assert!(line["elapsed_us"].is_u64(), "{line}");
    }

    #[test]
    fn a_failure_or_speech_not_for_the_stream_writes_no_line_and_says_why() {
        let mut lines = Lines::new("flex_capture", Vec::new());
        let mut refused = Scripted {
            answer: Some(Err(Failure {
                kind: FailureKind::Refused,
                detail: "status 404: no such model".to_owned(),
            })),
            asked: vec![],
        };
        let err = synthesise(&say_args(), RATE, &mut refused, &mut lines)
            .err()
            .unwrap();
        assert_eq!(err, "refused: status 404: no such model");
        let mut other_rate = Scripted {
            answer: Some(Ok(Speech::new(vec![7; 250], RATE * 2, 1).unwrap())),
            asked: vec![],
        };
        let err = synthesise(&say_args(), RATE, &mut other_rate, &mut lines)
            .err()
            .unwrap();
        assert!(
            err.starts_with("the speech is not frames for the stream: "),
            "{err}"
        );
        assert!(parsed(lines).is_empty());
    }
}
