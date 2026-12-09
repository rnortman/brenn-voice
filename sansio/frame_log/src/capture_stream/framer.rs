//! The framer: the items a capture's writer receives, turned into the wire
//! frames of a capture's stream, each with its record stamp. No I/O: what it
//! returns is a complete stream that any sink could take.
//!
//! ```text
//! Hello, Capture(Describe)                         the prelude
//! block            SegmentStart if none is open; Capture(FrontEndDropped) if
//!                  the front end dropped it; Audio; Capture(Read)
//! gap, measured    Capture(Loss{writer_backlog, Some(n)})
//! gap, unmeasured  SegmentEnd{SourceLoss} if a segment is open; Capture(Loss{cause, None})
//! end              SegmentEnd{StreamEnd} if a segment is open; Capture(End)
//! ```

use crate::HostMicros;
use wire_frames::wide::{
    CAPTURE_SCHEMA_VERSION, CaptureFrame, FrontEndDropCause, LossCause, StreamEndReason, WideAudio,
    WideFrame,
};
use wire_frames::wire::{
    AUDIO_PROTOCOL_VERSION, ChannelSource, EndReason, Hello, POD_ID_MAX_BYTES, SegmentEnd,
    SegmentStart,
};

use super::granted::{Granted, hello_format};

/// The most bytes of a `detail` a `Loss` or `End` frame carries; a longer one
/// is cut at a character boundary.
pub const MAX_DETAIL_BYTES: usize = 4096;

/// Audio is missing at `at_frame`, a frame index of the capture clock in the
/// recording's epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    pub cause: LossCause,
    pub at_frame: u64,
    /// The exact length when the device delivered the frames and they were
    /// dropped (`writer_backlog`), a loss of known length after which the
    /// index still tracks time; `None` when the device lost them, a break of
    /// the capture clock.
    pub frames: Option<u64>,
    /// The recording host's wall clock.
    pub wall_us: HostMicros,
    pub detail: String,
}

/// The capture ended itself at `at_frame`, a frame index of the capture clock
/// in the recording's epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct End {
    pub reason: StreamEndReason,
    pub at_frame: u64,
    /// The recording host's wall clock.
    pub wall_us: HostMicros,
    pub detail: String,
}

/// An event the writer receives, stamped `mono_us`, the recording host's
/// monotonic clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Gap(Gap),
    End(End),
}

/// One ALSA read as the writer receives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// When the read returned, on the recording host's monotonic clock.
    pub mono_us: u64,
    /// The wall reading paired with `mono_us`.
    pub wall_us: HostMicros,
    /// A frame index of the capture clock in the recording's epoch.
    pub first_frame: u64,
    /// Frames already waiting in the device's buffer when the read returned:
    /// a count of frames of the capture clock.
    pub backlog_frames: u32,
    /// Whole interleaved frames.
    pub pcm: Vec<u8>,
    /// Why the capturing process's front end dropped this block, if it did:
    /// every one of its frames, at its own indices of the capture clock in
    /// the recording's epoch. The frames are recorded all the same.
    pub front_end_dropped: Option<FrontEndDropCause>,
}

/// A frame and the stamp its record carries, the recording host's wall
/// clock.
pub type Stamped = (HostMicros, WideFrame);

/// The stream's opening frames: the hello and the `Describe`, both stamped
/// with the start pair's wall reading. The layout names each of the granted
/// channels, with names non-empty and distinct.
pub fn prelude(
    pod_id: &str,
    granted: &Granted,
    layout: &[String],
    start_mono_us: u64,
    start_wall_us: HostMicros,
) -> Result<[Stamped; 2], String> {
    if granted.channels == 0 {
        return Err("a grant of no channels".to_owned());
    }
    if granted.rate_hz == 0 {
        return Err("a grant of a zero sample rate".to_owned());
    }
    if usize::try_from(granted.channels) != Ok(layout.len()) {
        return Err(format!(
            "layout names {} channels and {} were granted",
            layout.len(),
            granted.channels
        ));
    }
    for (i, name) in layout.iter().enumerate() {
        if name.is_empty() {
            return Err(format!("layout has an empty name at channel {i}"));
        }
        if layout[..i].contains(name) {
            return Err(format!("layout names {name:?} twice"));
        }
    }
    let pod_id = pod_id
        .try_into()
        .map_err(|_| format!("pod id {pod_id:?} is longer than {POD_ID_MAX_BYTES} bytes"))?;
    let channels = u8::try_from(granted.channels)
        .map_err(|_| format!("{} channels do not fit a hello", granted.channels))?;
    let (bits_per_sample, codec) = hello_format(granted.sample_format);
    let stamp = start_wall_us;
    Ok([
        (
            stamp,
            WideFrame::Hello(Hello {
                version: AUDIO_PROTOCOL_VERSION,
                pod_id,
                sample_rate_hz: granted.rate_hz,
                bits_per_sample,
                channels,
                codec,
                channel_source: ChannelSource::Described,
            }),
        ),
        (
            stamp,
            WideFrame::Capture(CaptureFrame::Describe {
                schema: CAPTURE_SCHEMA_VERSION,
                channel_names: layout.to_vec(),
                period_frames: granted.period_frames,
                mono_us: start_mono_us,
            }),
        ),
    ])
}

/// The segment open now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Open {
    id: u32,
    frames_sent: u32,
    samples_sent: u64,
}

/// The segment state of one stream. `Copy`, so the writer can keep the state
/// of the last item that reached the destination and drop the state of one
/// that did not.
///
/// One stream on one clock in one epoch: its positions are frames of the
/// capture clock, and it compares indices only within that stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Framer {
    rate_hz: u32,
    frame_bytes: usize,
    next_id: u32,
    open: Option<Open>,
    /// The index after the last frame accounted for: carried or in a
    /// measured loss. Unknown until the first block or event.
    position: Option<u64>,
}

/// An event the framer refuses, because the format's reader would refuse the
/// log from it on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Misplaced {
    /// A loss or end whose index is not the stream's position.
    Index { expected: u64, found: u64 },
    /// A measured loss that ends past the last index a log can state.
    Overflow { at_frame: u64, frames: u64 },
}

impl Framer {
    /// The framer of a stream whose `granted` [`prelude`] accepted.
    ///
    /// # Panics
    ///
    /// [`Framer::block`] panics if `granted` has no channels or a zero rate,
    /// both of which [`prelude`] refuses.
    pub fn new(granted: &Granted) -> Self {
        Framer {
            rate_hz: granted.rate_hz,
            frame_bytes: granted.frame_bytes(),
            next_id: 0,
            open: None,
            position: None,
        }
    }

    /// The index after the last frame accounted for; 0 before the first
    /// block or event, the index an end written then carries.
    pub fn position(&self) -> u64 {
        self.position.unwrap_or(0)
    }

    /// Forget the open segment without closing it, keeping the position and
    /// the next segment id: the next block opens a new segment.
    pub(super) fn drop_open_segment(&mut self) {
        self.open = None;
    }

    /// Bytes of one interleaved frame.
    pub(super) fn frame_bytes(&self) -> usize {
        self.frame_bytes
    }

    /// The frames for one block, at most four: a `SegmentStart` if none is
    /// open, a `FrontEndDropped` naming the block and its cause if
    /// `b.front_end_dropped` is one, the `Audio` and its `Read`. The drop
    /// moves no position.
    /// `device_ts_us` of its audio is its first
    /// frame's capture time, extrapolated at the nominal rate back from the
    /// read: `mono_us − (backlog_frames + frames) × 1 000 000 / rate`. That
    /// assumes the capture clock ran at its nominal rate against the host's
    /// monotonic clock over one backlog and block.
    /// Only the whole frames in `b.pcm` are counted;
    /// [`FrameWriter::block`](super::FrameWriter::block) refuses a block that
    /// holds part of one, and one whose end overflows.
    ///
    /// # Panics
    ///
    /// If `b.first_frame` plus the block's frames overflows `u64`.
    pub fn block(&mut self, b: Block) -> Vec<Stamped> {
        let stamp = b.wall_us;
        let frames = (b.pcm.len() / self.frame_bytes) as u64;
        let after = b
            .first_frame
            .checked_add(frames)
            .expect("a block's end overflows the stream's index");
        let behind = (u128::from(b.backlog_frames) + u128::from(frames)) * 1_000_000
            / u128::from(self.rate_hz);
        let device_ts_us = b
            .mono_us
            .saturating_sub(u64::try_from(behind).unwrap_or(u64::MAX));
        let mut out = Vec::with_capacity(4);
        let mut open = match self.open {
            Some(open) => open,
            None => {
                let id = self.next_id;
                self.next_id = self.next_id.wrapping_add(1);
                out.push((
                    stamp,
                    WideFrame::SegmentStart(SegmentStart {
                        segment_id: id,
                        base_sample_index: b.first_frame,
                        base_device_ts_us: device_ts_us,
                        preroll_samples: 0,
                    }),
                ));
                Open {
                    id,
                    frames_sent: 0,
                    samples_sent: 0,
                }
            }
        };
        // A segment of more than u32::MAX audio frames (2.7 years of 20 ms
        // reads) states the most the field holds; `samples_sent` stays exact.
        open.frames_sent = open.frames_sent.saturating_add(1);
        open.samples_sent += frames;
        self.open = Some(open);
        let segment_id = open.id;
        self.position = Some(after);
        if let Some(cause) = b.front_end_dropped {
            out.push((
                stamp,
                WideFrame::Capture(CaptureFrame::FrontEndDropped {
                    first_sample_index: b.first_frame,
                    samples: frames,
                    cause,
                }),
            ));
        }
        out.push((
            stamp,
            WideFrame::Audio(WideAudio {
                segment_id,
                first_sample_index: b.first_frame,
                device_ts_us,
                pcm: b.pcm,
            }),
        ));
        out.push((
            stamp,
            WideFrame::Capture(CaptureFrame::Read {
                first_sample_index: b.first_frame,
                mono_us: b.mono_us,
                backlog_frames: b.backlog_frames,
            }),
        ));
        out
    }

    /// The frames for one event, stamped `mono_us`. A loss or end whose
    /// index is not the stream's position, once one is known, and a measured
    /// loss whose end overflows, are [`Misplaced`] and change nothing. Before
    /// the first block or event the event's index is taken as the position.
    pub fn event(&mut self, mono_us: u64, event: Event) -> Result<Vec<Stamped>, Misplaced> {
        let at_frame = match &event {
            Event::Gap(g) => g.at_frame,
            Event::End(e) => e.at_frame,
        };
        if let Some(expected) = self.position
            && expected != at_frame
        {
            return Err(Misplaced::Index {
                expected,
                found: at_frame,
            });
        }
        let after = match &event {
            Event::Gap(Gap {
                frames: Some(frames),
                ..
            }) => at_frame.checked_add(*frames).ok_or(Misplaced::Overflow {
                at_frame,
                frames: *frames,
            })?,
            _ => at_frame,
        };
        self.position = Some(after);
        Ok(match event {
            Event::Gap(g) => {
                let stamp = g.wall_us;
                let mut out = Vec::with_capacity(2);
                if g.frames.is_none() {
                    out.extend(self.close(stamp, mono_us, EndReason::SourceLoss));
                }
                out.push((
                    stamp,
                    WideFrame::Capture(CaptureFrame::Loss {
                        cause: g.cause,
                        at_index: g.at_frame,
                        samples: g.frames,
                        mono_us,
                        detail: cut(g.detail),
                    }),
                ));
                out
            }
            Event::End(e) => {
                let stamp = e.wall_us;
                let mut out = Vec::with_capacity(2);
                out.extend(self.close(stamp, mono_us, EndReason::StreamEnd));
                out.push((
                    stamp,
                    WideFrame::Capture(CaptureFrame::End {
                        reason: e.reason,
                        at_index: e.at_frame,
                        mono_us,
                        detail: cut(e.detail),
                    }),
                ));
                out
            }
        })
    }

    /// Close the open segment, if one is.
    fn close(&mut self, stamp: HostMicros, mono_us: u64, reason: EndReason) -> Option<Stamped> {
        let open = self.open.take()?;
        Some((
            stamp,
            WideFrame::SegmentEnd(SegmentEnd {
                segment_id: open.id,
                device_ts_us: mono_us,
                frames_sent: open.frames_sent,
                samples_sent: open.samples_sent,
                reason,
            }),
        ))
    }
}

/// `detail` cut to at most [`MAX_DETAIL_BYTES`], at a character boundary.
fn cut(mut detail: String) -> String {
    if detail.len() > MAX_DETAIL_BYTES {
        let mut at = MAX_DETAIL_BYTES;
        while !detail.is_char_boundary(at) {
            at -= 1;
        }
        detail.truncate(at);
    }
    detail
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_input::SampleFormat;

    /// 1 kHz, two channels of s16_le: 4 bytes a frame.
    fn granted() -> Granted {
        Granted {
            rate_hz: 1000,
            channels: 2,
            sample_format: SampleFormat::S16Le,
            period_frames: 10,
            buffer_frames: 160,
        }
    }

    fn block(first_frame: u64, frames: usize, backlog_frames: u32) -> Block {
        Block {
            mono_us: 1_000_000,
            wall_us: HostMicros(7_000_000),
            first_frame,
            backlog_frames,
            pcm: vec![0; frames * 4],
            front_end_dropped: None,
        }
    }

    fn gap(cause: LossCause, at_frame: u64, frames: Option<u64>) -> Event {
        Event::Gap(Gap {
            cause,
            at_frame,
            frames,
            wall_us: HostMicros(8_000_000),
            detail: "d".to_owned(),
        })
    }

    fn end(at_frame: u64) -> Event {
        Event::End(End {
            reason: StreamEndReason::Stopped,
            at_frame,
            wall_us: HostMicros(9_000_000),
            detail: "told to stop".to_owned(),
        })
    }

    fn kinds(frames: &[Stamped]) -> Vec<&'static str> {
        frames
            .iter()
            .map(|(_, f)| match f {
                WideFrame::Hello(_) => "hello",
                WideFrame::SegmentStart(_) => "start",
                WideFrame::Audio(_) => "audio",
                WideFrame::SegmentEnd(s) if s.reason == EndReason::SourceLoss => "end/source_loss",
                WideFrame::SegmentEnd(s) if s.reason == EndReason::StreamEnd => "end/stream_end",
                WideFrame::Capture(CaptureFrame::Describe { .. }) => "describe",
                WideFrame::Capture(CaptureFrame::Read { .. }) => "read",
                WideFrame::Capture(CaptureFrame::Loss { .. }) => "loss",
                WideFrame::Capture(CaptureFrame::End { .. }) => "capture_end",
                WideFrame::Capture(CaptureFrame::FrontEndDropped { .. }) => "front_end_dropped",
                other => panic!("the framer made {other:?}"),
            })
            .collect()
    }

    #[test]
    fn the_prelude_is_a_described_hello_and_the_description() {
        let layout = ["l".to_owned(), "r".to_owned()];
        let [(s0, hello), (s1, describe)] =
            prelude("bench", &granted(), &layout, 11, HostMicros(22)).unwrap();
        assert_eq!((s0, s1), (HostMicros(22), HostMicros(22)));
        let WideFrame::Hello(h) = hello else {
            panic!("{hello:?}")
        };
        assert_eq!(h.version, AUDIO_PROTOCOL_VERSION);
        assert_eq!(h.pod_id.as_str(), "bench");
        assert_eq!((h.sample_rate_hz, h.channels), (1000, 2));
        assert_eq!(
            (h.bits_per_sample, h.codec),
            hello_format(SampleFormat::S16Le)
        );
        assert_eq!(h.channel_source, ChannelSource::Described);
        assert_eq!(
            describe,
            WideFrame::Capture(CaptureFrame::Describe {
                schema: CAPTURE_SCHEMA_VERSION,
                channel_names: layout.to_vec(),
                period_frames: 10,
                mono_us: 11,
            })
        );
    }

    #[test]
    fn the_prelude_refuses_what_a_hello_cannot_say() {
        let mut g = granted();
        let two = ["l".to_owned(), "r".to_owned()];
        let err = prelude(&"p".repeat(33), &g, &two, 0, HostMicros(0)).unwrap_err();
        assert!(err.starts_with("pod id"), "{err}");
        g.channels = 256;
        let many: Vec<String> = (0..256).map(|c| format!("ch{c}")).collect();
        let err = prelude("p", &g, &many, 0, HostMicros(0)).unwrap_err();
        assert_eq!(err, "256 channels do not fit a hello");
        g.channels = 0;
        let err = prelude("p", &g, &[], 0, HostMicros(0)).unwrap_err();
        assert_eq!(err, "a grant of no channels");
        let mut g = granted();
        g.rate_hz = 0;
        let err = prelude("p", &g, &two, 0, HostMicros(0)).unwrap_err();
        assert_eq!(err, "a grant of a zero sample rate");
    }

    #[test]
    fn the_prelude_refuses_an_empty_or_repeated_channel_name() {
        let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let err = prelude("p", &granted(), &names(&["a", ""]), 0, HostMicros(0)).unwrap_err();
        assert_eq!(err, "layout has an empty name at channel 1");
        let err = prelude("p", &granted(), &names(&["a", "a"]), 0, HostMicros(0)).unwrap_err();
        assert_eq!(err, "layout names \"a\" twice");
    }

    #[test]
    fn the_prelude_refuses_a_layout_that_does_not_name_every_granted_channel() {
        let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let err = prelude("p", &granted(), &names(&["a"]), 0, HostMicros(0)).unwrap_err();
        assert_eq!(err, "layout names 1 channels and 2 were granted");
        let err = prelude("p", &granted(), &[], 0, HostMicros(0)).unwrap_err();
        assert_eq!(err, "layout names 0 channels and 2 were granted");
        let err = prelude("p", &granted(), &names(&["a", "b", "c"]), 0, HostMicros(0)).unwrap_err();
        assert_eq!(err, "layout names 3 channels and 2 were granted");
    }

    #[test]
    fn the_first_block_opens_segment_0_and_the_next_does_not() {
        let mut f = Framer::new(&granted());
        let first = f.block(block(0, 10, 0));
        assert_eq!(kinds(&first), ["start", "audio", "read"]);
        assert!(first.iter().all(|(s, _)| *s == HostMicros(7_000_000)));
        let WideFrame::SegmentStart(start) = &first[0].1 else {
            panic!()
        };
        assert_eq!(start.segment_id, 0);
        assert_eq!(start.base_sample_index, 0);
        assert_eq!(start.preroll_samples, 0);
        // 10 frames at 1 kHz end at the read: the first was captured 10 ms
        // before it.
        assert_eq!(start.base_device_ts_us, 990_000);
        assert_eq!(kinds(&f.block(block(10, 10, 0))), ["audio", "read"]);
        assert_eq!(f.position(), 20);
    }

    #[test]
    fn an_audio_frame_s_time_counts_the_backlog_and_the_read_names_it() {
        let mut f = Framer::new(&granted());
        let frames = f.block(block(40, 10, 5));
        let WideFrame::Audio(a) = &frames[1].1 else {
            panic!()
        };
        assert_eq!(a.device_ts_us, 1_000_000 - 15_000);
        assert_eq!(a.first_sample_index, 40);
        assert_eq!(a.pcm.len(), 40);
        assert_eq!(
            frames[2].1,
            WideFrame::Capture(CaptureFrame::Read {
                first_sample_index: 40,
                mono_us: 1_000_000,
                backlog_frames: 5,
            })
        );
    }

    #[test]
    fn a_block_the_front_end_dropped_is_named_with_its_cause_before_its_audio_and_moves_no_position()
     {
        let mut f = Framer::new(&granted());
        let dropped = |first, frames, cause| Block {
            front_end_dropped: Some(cause),
            ..block(first, frames, 0)
        };
        let first = f.block(dropped(0, 10, FrontEndDropCause::QueueFull));
        assert_eq!(
            kinds(&first),
            ["start", "front_end_dropped", "audio", "read"]
        );
        assert!(first.iter().all(|(s, _)| *s == HostMicros(7_000_000)));
        assert_eq!(
            first[1].1,
            WideFrame::Capture(CaptureFrame::FrontEndDropped {
                first_sample_index: 0,
                samples: 10,
                cause: FrontEndDropCause::QueueFull,
            })
        );
        assert_eq!(f.position(), 10);
        let next = f.block(dropped(10, 7, FrontEndDropCause::CatchingUp));
        assert_eq!(kinds(&next), ["front_end_dropped", "audio", "read"]);
        assert_eq!(
            next[0].1,
            WideFrame::Capture(CaptureFrame::FrontEndDropped {
                first_sample_index: 10,
                samples: 7,
                cause: FrontEndDropCause::CatchingUp,
            })
        );
        assert_eq!(f.position(), 17);
        assert_eq!(kinds(&f.block(block(17, 10, 0))), ["audio", "read"]);
    }

    #[test]
    fn a_measured_gap_is_a_loss_inside_the_segment_and_advances_the_position() {
        let mut f = Framer::new(&granted());
        f.block(block(0, 10, 0));
        let frames = f
            .event(3, gap(LossCause::WriterBacklog, 10, Some(30)))
            .unwrap();
        assert_eq!(kinds(&frames), ["loss"]);
        assert_eq!(f.position(), 40);
        assert_eq!(kinds(&f.block(block(40, 10, 0))), ["audio", "read"]);
    }

    #[test]
    fn an_unmeasured_gap_closes_the_segment_and_the_next_block_opens_another() {
        let mut f = Framer::new(&granted());
        f.block(block(0, 10, 0));
        f.block(block(10, 7, 0));
        let frames = f.event(3, gap(LossCause::Overrun, 17, None)).unwrap();
        assert_eq!(kinds(&frames), ["end/source_loss", "loss"]);
        assert!(frames.iter().all(|(s, _)| *s == HostMicros(8_000_000)));
        assert_eq!(
            frames[0].1,
            WideFrame::SegmentEnd(SegmentEnd {
                segment_id: 0,
                device_ts_us: 3,
                frames_sent: 2,
                samples_sent: 17,
                reason: EndReason::SourceLoss,
            })
        );
        assert_eq!(
            frames[1].1,
            WideFrame::Capture(CaptureFrame::Loss {
                cause: LossCause::Overrun,
                at_index: 17,
                samples: None,
                mono_us: 3,
                detail: "d".to_owned(),
            })
        );
        assert_eq!(f.position(), 17);
        let next = f.block(block(17, 10, 0));
        let WideFrame::SegmentStart(start) = &next[0].1 else {
            panic!("{next:?}")
        };
        assert_eq!((start.segment_id, start.base_sample_index), (1, 17));
    }

    #[test]
    fn a_loss_with_no_segment_open_is_its_loss_alone() {
        let mut f = Framer::new(&granted());
        assert_eq!(
            kinds(&f.event(1, gap(LossCause::Suspend, 0, None)).unwrap()),
            ["loss"]
        );
        assert_eq!(
            kinds(&f.event(2, gap(LossCause::TransferError, 0, None)).unwrap()),
            ["loss"]
        );
        assert_eq!(
            kinds(
                &f.event(3, gap(LossCause::WriterBacklog, 0, Some(20)))
                    .unwrap()
            ),
            ["loss"]
        );
        let next = f.block(block(20, 10, 0));
        let WideFrame::SegmentStart(start) = &next[0].1 else {
            panic!("{next:?}")
        };
        assert_eq!((start.segment_id, start.base_sample_index), (0, 20));
    }

    #[test]
    fn an_end_closes_an_open_segment_with_stream_end() {
        let mut f = Framer::new(&granted());
        f.block(block(0, 10, 0));
        let frames = f.event(4, end(10)).unwrap();
        assert_eq!(kinds(&frames), ["end/stream_end", "capture_end"]);
        assert_eq!(
            frames[1].1,
            WideFrame::Capture(CaptureFrame::End {
                reason: StreamEndReason::Stopped,
                at_index: 10,
                mono_us: 4,
                detail: "told to stop".to_owned(),
            })
        );
        let mut idle = Framer::new(&granted());
        assert_eq!(kinds(&idle.event(4, end(0)).unwrap()), ["capture_end"]);
    }

    #[test]
    fn a_long_detail_is_cut_at_a_character_boundary() {
        let long = format!("{}é", "x".repeat(MAX_DETAIL_BYTES - 1));
        let cut = cut(long);
        assert_eq!(cut.len(), MAX_DETAIL_BYTES - 1);
        assert_eq!(super::cut("short".to_owned()), "short");
    }
}
