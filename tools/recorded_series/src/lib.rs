//! Recordings written in memory for tests, through the capture stream's own
//! writer and its roll: a capture of generated signal with the blocks, losses
//! and rolls a test asks for, named as a series, and a walk of such files as
//! one recording. Beside them, the event lines a replay of one writes, read
//! back and reduced to what a live run's lines are compared on
//! ([`reproducible`]).
//!
//! **Clocks.** Every capture is one stream ([`STREAM_KEY`]) on one clock
//! ([`CLOCK_ID`], [`RATE`] Hz nominal) in one epoch ([`EPOCH`]), counted from
//! index 0 at its open; blocks are written at the writer's position unless a
//! test places one elsewhere, and every roll carries the position on.

use frame_log::capture_stream::{
    Block, End, Event, FrameWriter, Gap, Granted, Recording, SampleFormat, SeriesName,
};
use frame_log::{
    BuildSource, Device, DeviceControl, Epoch, FrameLogError, FrameLogReader, HostMicros,
    Selection, SeriesWalk, Timebase, WriterBuild, WriterInfo, series_walk,
};
use serde_json::Value;
use wire_frames::wide::{LossCause, StreamEndReason};

/// The capture's `record_id`.
pub const ID: &str = "0123456789abcdef0123456789abcdef";
/// The captured stream's key.
pub const STREAM_KEY: u32 = 7;
/// The captured stream's clock.
pub const CLOCK_ID: u32 = 3;
/// The epoch's identity.
pub const EPOCH: u64 = 0x0123_4567_89ab_cdef;
/// The clock's nominal rate.
pub const RATE: u32 = 16_000;
/// Frames of one block.
pub const BLOCK: u64 = 256;
/// A layout the front end can run on: the reference and two microphones.
pub const ROLES: [&str; 3] = ["reference", "mic0", "mic1"];

/// The capture's description, its channels named by `layout`, at
/// [`SampleFormat::S16Le`], in periods of one [`BLOCK`].
pub fn recording(layout: &[&str]) -> Recording {
    Recording {
        record_id: ID.to_owned(),
        pod_id: "flex-bench".to_owned(),
        writer: WriterInfo {
            program: "flex_capture".to_owned(),
            build: WriterBuild {
                commit: "a".repeat(40),
                dirty: None,
                source: BuildSource::Caller,
            },
        },
        device: Device {
            selector: "L16K6Ch".to_owned(),
            card_index: 2,
            card_name: "L16K6Ch".to_owned(),
            card_long_name: "reSpeaker".to_owned(),
            pcm: "hw:2,0".to_owned(),
            usb_id: None,
            usb: None,
        },
        granted: Granted {
            rate_hz: RATE,
            channels: layout.len() as u32,
            sample_format: SampleFormat::S16Le,
            period_frames: BLOCK as u32,
            buffer_frames: 4 * BLOCK as u32,
        },
        layout: layout.iter().map(|&n| n.to_owned()).collect(),
        device_control: DeviceControl { performed: true },
        device_state: None,
        timebase: Timebase {
            stream_key: STREAM_KEY,
            clock_id: CLOCK_ID,
            epoch: Epoch::new(EPOCH, 1_794_000_000_000_000),
            host_boot_id: "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0".to_owned(),
        },
    }
}

/// The series name of file `seq` of run 1 of the capture.
pub fn name(seq: u32) -> String {
    SeriesName {
        run: 1,
        record_id: ID.to_owned(),
        seq,
    }
    .to_string()
}

/// A capture written through the writer, rolled where the test says.
pub struct Capture {
    rec: Recording,
    w: FrameWriter<Vec<u8>>,
    files: Vec<Vec<u8>>,
    mono: u64,
    /// Frames of each block written.
    block: u64,
}

impl Capture {
    /// A capture of [`recording`]`(layout)`, opened at index 0, in blocks of
    /// [`BLOCK`] frames.
    pub fn new(layout: &[&str]) -> Capture {
        Capture::with_block(layout, BLOCK)
    }

    /// As [`Capture::new`], in periods and blocks of `frames` frames.
    pub fn with_block(layout: &[&str], frames: u64) -> Capture {
        let mut rec = recording(layout);
        rec.granted.period_frames = u32::try_from(frames).unwrap();
        rec.granted.buffer_frames = 4 * rec.granted.period_frames;
        let w = rec.open(Vec::new(), 77, HostMicros(1234)).unwrap();
        Capture {
            rec,
            w,
            files: Vec::new(),
            mono: 77,
            block: frames,
        }
    }

    /// The writer's position: the index after the last frame written or
    /// lost.
    pub fn position(&self) -> u64 {
        self.w.position()
    }

    /// `n` blocks at the writer's position.
    pub fn blocks(&mut self, n: u64) {
        for _ in 0..n {
            self.block_at(self.w.position(), false);
        }
    }

    /// A block at the writer's position that the live front end did not
    /// take.
    pub fn lost_block(&mut self) {
        self.block_at(self.w.position(), true);
    }

    /// A block at `first`: generated signal, the first channel loud and
    /// channel `c` carrying it at `1 / (c + 1)`.
    pub fn block_at(&mut self, first: u64, front_end_lost: bool) {
        self.mono += self.block * 1_000_000 / u64::from(RATE);
        let channels = self.rec.layout.len();
        let mut pcm = Vec::with_capacity(self.block as usize * channels * 2);
        for i in first..first + self.block {
            let x = ((i * 7919 % 2000) as i16 - 1000) * 8;
            for c in 0..channels {
                pcm.extend_from_slice(&(x / (c as i16 + 1)).to_le_bytes());
            }
        }
        self.w
            .block(Block {
                mono_us: self.mono,
                wall_us: HostMicros(2000 + first),
                first_frame: first,
                backlog_frames: 0,
                pcm,
                front_end_lost,
            })
            .unwrap();
    }

    /// A loss of `cause` at the writer's position; `frames` `None` is a
    /// break.
    pub fn gap(&mut self, cause: LossCause, frames: Option<u64>) {
        let at = self.w.position();
        self.w
            .event(
                self.mono,
                Event::Gap(Gap {
                    cause,
                    at_frame: at,
                    frames,
                    wall_us: HostMicros(3000 + at),
                    detail: "lost".to_owned(),
                }),
            )
            .unwrap();
    }

    /// Roll to the next file of the series.
    pub fn roll(&mut self) {
        let from = name(self.files.len() as u32);
        let created = HostMicros(9000 + self.files.len() as u64);
        let old = self
            .rec
            .roll(
                &mut self.w,
                Vec::new(),
                77,
                HostMicros(1234),
                created,
                &from,
            )
            .unwrap();
        self.files.push(old);
    }

    /// Write the capture's end and name the files, in `seq` order.
    pub fn end(mut self) -> Vec<(String, Vec<u8>)> {
        let at = self.w.position();
        self.w
            .event(
                self.mono,
                Event::End(End {
                    reason: StreamEndReason::Stopped,
                    at_frame: at,
                    wall_us: HostMicros(4000 + at),
                    detail: String::new(),
                }),
            )
            .unwrap();
        self.files.push(self.w.get_ref().clone());
        self.files
            .into_iter()
            .enumerate()
            .map(|(i, bytes)| (name(i as u32), bytes))
            .collect()
    }
}

/// What opens a file of [`walk_of`]'s walk.
pub type Opener<'a> = Box<dyn FnMut(usize) -> Result<FrameLogReader<&'a [u8]>, FrameLogError> + 'a>;

/// A walk of `files`, named as [`Capture::end`] names them and given in any
/// order, as one recording.
pub fn walk_of(files: &[(String, Vec<u8>)]) -> SeriesWalk<&[u8], Opener<'_>> {
    let names: Vec<String> = files.iter().map(|f| f.0.clone()).collect();
    let selection = Selection::of_names(&names).unwrap();
    let ordered: Vec<&[u8]> = selection
        .names()
        .iter()
        .map(|n| &files.iter().find(|f| &f.0 == n).unwrap().1[..])
        .collect();
    let open: Opener<'_> = Box::new(move |i| FrameLogReader::new(ordered[i]));
    series_walk(selection, open).unwrap()
}

/// Each line of `written`, event lines, parsed as JSON.
pub fn parsed(written: &[u8]) -> Vec<Value> {
    std::str::from_utf8(written)
        .expect("lines are UTF-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("a line is JSON"))
        .collect()
}

/// The lines of `lines` whose `event` is `event`, in order.
pub fn of<'a>(lines: &'a [Value], event: &str) -> Vec<&'a Value> {
    lines.iter().filter(|l| l["event"] == event).collect()
}

/// `line` without its `ts_ms`.
pub fn without_ts(line: &Value) -> Value {
    let mut line = line.clone();
    line.as_object_mut()
        .expect("an event line is an object")
        .remove("ts_ms");
    line
}

/// What a live run's front-end lines and a replay's are compared on: the
/// lines of `lines` whose event is one of `events`, in order, each without
/// its `ts_ms`. A caller passes the front end's reproducible events.
pub fn reproducible(lines: &[Value], events: &[&str]) -> Vec<Value> {
    lines
        .iter()
        .filter(|l| l["event"].as_str().is_some_and(|e| events.contains(&e)))
        .map(without_ts)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use frame_log::{Closed, Step};

    #[test]
    fn reproducible_lines_keep_the_events_named_in_order_without_ts_ms() {
        let lines = parsed(
            b"{\"ts_ms\":1,\"event\":\"a\",\"n\":1}\n\
              {\"ts_ms\":2,\"event\":\"b\",\"n\":2}\n\
              {\"ts_ms\":3,\"event\":\"a\",\"n\":3}\n",
        );
        assert_eq!(of(&lines, "a").len(), 2);
        assert_eq!(
            reproducible(&lines, &["a"]),
            [
                serde_json::json!({"event": "a", "n": 1}),
                serde_json::json!({"event": "a", "n": 3}),
            ]
        );
    }

    #[test]
    fn a_rolled_capture_walks_as_one_recording_with_every_block() {
        let mut c = Capture::new(&ROLES);
        c.blocks(2);
        c.roll();
        c.lost_block();
        c.gap(LossCause::Overrun, None);
        c.blocks(1);
        let files = c.end();
        assert_eq!(
            files.iter().map(|f| f.0.clone()).collect::<Vec<_>>(),
            [name(0), name(1)]
        );
        let mut walk = walk_of(&files);
        let audio: Vec<u64> = walk
            .by_ref()
            .filter_map(|s| match s.unwrap() {
                Step::Audio(a) => Some(a.first_frame),
                _ => None,
            })
            .collect();
        assert_eq!(audio, [0, BLOCK, 2 * BLOCK, 3 * BLOCK]);
        assert_eq!(walk.files()[0].closed, Some(Closed::Rolled));
        assert_eq!(walk.tail().unwrap().name(), "ended");
        assert_eq!(walk.position(), Some(4 * BLOCK));
    }

    #[test]
    fn a_capture_s_blocks_are_of_the_length_it_was_given() {
        let mut c = Capture::with_block(&ROLES, 320);
        c.blocks(2);
        assert_eq!(c.position(), 640);
        let files = c.end();
        let audio: Vec<(u64, u64)> = walk_of(&files)
            .filter_map(|s| match s.unwrap() {
                Step::Audio(a) => Some((a.first_frame, a.frames)),
                _ => None,
            })
            .collect();
        assert_eq!(audio, [(0, 320), (320, 320)]);
    }
}
