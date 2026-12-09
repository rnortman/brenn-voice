//! What a capture records and how it names it, and the opening of its log.

use std::io::{self, Write};

use crate::{
    CaptureGranted, CaptureMeta, Clocks, Device, DeviceControl, DeviceState, HostMicros, LogMeta,
    Timebase, WriterInfo,
};

use super::framer::{Framer, Stamped, prelude};
use super::granted::Granted;
use super::writer::FrameWriter;

/// What a capture records and how it names it: everything its header, hello
/// and `Describe` state but the start pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recording {
    /// 32 lowercase hex digits.
    pub record_id: String,
    /// The hello's `pod_id`: 1 to 32 bytes.
    pub pod_id: String,
    pub writer: WriterInfo,
    pub device: Device,
    pub granted: Granted,
    /// One name per channel, in interleave order.
    pub layout: Vec<String>,
    pub device_control: DeviceControl,
    /// What the writer read of the device's state, stated in every file's
    /// header; `None` for a writer that reads none.
    pub device_state: Option<DeviceState>,
    /// The recorded stream's key, its clock, the epoch its indices count in
    /// and the host's boot, stated in every file's header: a series is one
    /// stream in one epoch across its files, so a rolled file repeats the
    /// first file's, `first_seen_wall_us` included.
    pub timebase: Timebase,
}

/// Why a capture's log could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// The grant or the layout is one a hello cannot state; nothing was
    /// written.
    #[error("{0}")]
    Params(String),
    /// Writing the header and the prelude failed, or the header was refused.
    #[error("{0}")]
    Write(#[source] io::Error),
}

impl Recording {
    /// The header metadata of one file of the recording: `created_wall_us` is
    /// the wall reading taken when the file was created, and `rolled_from`
    /// names the file before it in the series, `None` for the first. Every
    /// file's header states the same `timebase`.
    pub fn meta(&self, created_wall_us: HostMicros, rolled_from: Option<&str>) -> LogMeta {
        LogMeta {
            build_id: self.writer.build.commit.clone(),
            created_epoch_us: created_wall_us,
            conn_seq: 0,
            rolled_from: rolled_from.map(str::to_owned),
            capture: Some(CaptureMeta {
                record_id: self.record_id.clone(),
                writer: self.writer.clone(),
                device: self.device.clone(),
                granted: CaptureGranted {
                    period_frames: self.granted.period_frames,
                    buffer_frames: self.granted.buffer_frames,
                },
                clocks: Clocks::v1(),
                device_control: self.device_control.clone(),
                device_state: self.device_state.clone(),
                timebase: Some(self.timebase.clone()),
            }),
        }
    }

    /// Open the capture's log on `dest`, which must be empty: the header, the
    /// hello and the `Describe` carrying the start pair, in one write.
    pub fn open<D: Write>(
        &self,
        dest: D,
        start_mono_us: u64,
        start_wall_us: HostMicros,
    ) -> Result<FrameWriter<D>, OpenError> {
        let prelude = self
            .prelude(start_mono_us, start_wall_us)
            .map_err(OpenError::Params)?;
        FrameWriter::new(
            dest,
            &self.meta(start_wall_us, None),
            &prelude,
            Framer::new(&self.granted),
        )
        .map_err(OpenError::Write)
    }

    /// Carry the capture's log on in `next`, which must be empty, through
    /// [`FrameWriter::roll`]. Its header states `created_wall_us` and names
    /// `rolled_from`, the file closed; its hello and `Describe` are the first
    /// file's, carrying the stream's start pair. On success the old
    /// destination is returned; on failure `next` is handed back and the
    /// writer is unchanged.
    pub fn roll<D: Write>(
        &self,
        writer: &mut FrameWriter<D>,
        next: D,
        start_mono_us: u64,
        start_wall_us: HostMicros,
        created_wall_us: HostMicros,
        rolled_from: &str,
    ) -> Result<D, (OpenError, D)> {
        let prelude = match self.prelude(start_mono_us, start_wall_us) {
            Ok(prelude) => prelude,
            Err(detail) => return Err((OpenError::Params(detail), next)),
        };
        writer
            .roll(
                next,
                &self.meta(created_wall_us, Some(rolled_from)),
                &prelude,
            )
            .map_err(|(e, next)| (OpenError::Write(e), next))
    }

    fn prelude(
        &self,
        start_mono_us: u64,
        start_wall_us: HostMicros,
    ) -> Result<[Stamped; 2], String> {
        prelude(
            &self.pod_id,
            &self.granted,
            &self.layout,
            start_mono_us,
            start_wall_us,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture_stream::{Block, End, Event};
    use crate::{
        BuildSource, CutShortWhy, FrameLogReader, RegisterEntry, RegisterReading, Verdict,
        WriterBuild, summarize,
    };
    use audio_input::SampleFormat;
    use wire_frames::wide::{CaptureFrame, StreamEndReason, WideFrame};

    fn recording() -> Recording {
        Recording {
            record_id: "0123456789abcdef0123456789abcdef".to_owned(),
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
                usb_id: Some("2886:001a".to_owned()),
                usb: None,
            },
            granted: Granted {
                rate_hz: 16_000,
                channels: 2,
                sample_format: SampleFormat::S16Le,
                period_frames: 320,
                buffer_frames: 5120,
            },
            layout: vec!["mic0".to_owned(), "mic1".to_owned()],
            device_control: DeviceControl { performed: true },
            device_state: None,
            timebase: crate::header::tests::timebase(),
        }
    }

    #[test]
    fn the_header_states_the_recording_with_no_device_state() {
        let rec = recording();
        let meta = rec.meta(HostMicros(1234), None);
        assert_eq!(meta.build_id, "a".repeat(40));
        assert_eq!(meta.created_epoch_us, HostMicros(1234));
        assert_eq!(meta.conn_seq, 0);
        assert_eq!(meta.rolled_from, None);
        let capture = meta.capture.as_ref().unwrap();
        assert_eq!(capture.record_id, rec.record_id);
        assert_eq!(capture.writer, rec.writer);
        assert_eq!(capture.device, rec.device);
        assert_eq!(
            capture.granted,
            CaptureGranted {
                period_frames: 320,
                buffer_frames: 5120,
            }
        );
        assert_eq!(capture.clocks, Clocks::v1());
        assert_eq!(capture.device_control, DeviceControl { performed: true });
        assert_eq!(capture.device_state, None);
        assert_eq!(capture.timebase.as_ref(), Some(&rec.timebase));
        capture.validate().unwrap();
        let json = serde_json::to_value(&meta).unwrap();
        assert!(json["capture"].get("device_state").is_none(), "{json}");
        assert_eq!(
            json["capture"]["timebase"]["epoch"]["id"],
            "0123456789abcdef"
        );
        assert!(json.get("rolled_from").is_none(), "{json}");
        assert_eq!(json["capture"]["writer"]["build"]["source"], "caller");
        assert_eq!(json["conn_seq"], 0);
    }

    #[test]
    fn the_header_states_the_recording_s_device_state() {
        let state = DeviceState::CutShort {
            why: CutShortWhy::Stopped,
            at: "audio_mgr_op_l".to_owned(),
            detail: "the recorder was told to stop".to_owned(),
            kind: "xvf3800".to_owned(),
            begun_mono_us: 100,
            ended_mono_us: 102,
            wall_us: 1_794_000_000_000_100,
            registers: [(
                "version".to_owned(),
                RegisterEntry {
                    resid: 48,
                    cmd: 0,
                    reading: RegisterReading::Read {
                        bytes: "020100".to_owned(),
                        value: serde_json::json!([2, 1, 0]),
                    },
                },
            )]
            .into(),
        };
        let rec = Recording {
            device_state: Some(state.clone()),
            ..recording()
        };
        let meta = rec.meta(HostMicros(1234), None);
        let capture = meta.capture.as_ref().unwrap();
        assert_eq!(capture.device_state.as_ref(), Some(&state));
        capture.validate().unwrap();
        let json = serde_json::to_value(&meta).unwrap();
        assert_eq!(
            json["capture"]["device_state"],
            serde_json::to_value(&state).unwrap()
        );
        assert_eq!(json["capture"]["device_state"]["outcome"], "cut_short");
    }

    #[test]
    fn open_writes_the_header_and_the_prelude_with_the_start_pair() {
        let rec = recording();
        let w = rec.open(Vec::new(), 77, HostMicros(1234)).unwrap();
        assert_eq!(w.position(), 0);
        let bytes = w.get_ref().clone();
        let reader = FrameLogReader::new(&bytes[..]).unwrap();
        assert_eq!(reader.meta(), &rec.meta(HostMicros(1234), None));
        let frames: Vec<WideFrame> = reader
            .map(|item| match item.unwrap() {
                crate::LogItem::Record { host_rx, payload } => {
                    assert_eq!(host_rx, HostMicros(1234));
                    wire_frames::wide::decode_wide(&payload).unwrap()
                }
                crate::LogItem::TornTail => panic!("torn"),
            })
            .collect();
        assert_eq!(frames.len(), 2);
        let WideFrame::Hello(hello) = &frames[0] else {
            panic!("{frames:?}")
        };
        assert_eq!(hello.pod_id.as_str(), "flex-bench");
        assert_eq!((hello.sample_rate_hz, hello.channels), (16_000, 2));
        let WideFrame::Capture(CaptureFrame::Describe {
            channel_names,
            period_frames,
            mono_us,
            ..
        }) = &frames[1]
        else {
            panic!("{frames:?}")
        };
        assert_eq!(channel_names, &rec.layout);
        assert_eq!((*period_frames, *mono_us), (320, 77));
    }

    /// A block of 320 frames at `first_frame`, read when its last frame was
    /// captured.
    fn block(first_frame: u64) -> Block {
        Block {
            mono_us: 77 + (first_frame + 320) * 1_000_000 / 16_000,
            wall_us: HostMicros(2000 + first_frame),
            first_frame,
            backlog_frames: 0,
            pcm: vec![3; 320 * 4],
            front_end_dropped: None,
        }
    }

    /// Every record's stamp and payload.
    fn records(bytes: &[u8]) -> Vec<(HostMicros, Vec<u8>)> {
        FrameLogReader::new(bytes)
            .unwrap()
            .map(|item| match item.unwrap() {
                crate::LogItem::Record { host_rx, payload } => (host_rx, payload),
                crate::LogItem::TornTail => panic!("torn"),
            })
            .collect()
    }

    fn tail(bytes: &[u8]) -> crate::Tail {
        let mut walk = crate::walk(FrameLogReader::new(bytes).unwrap());
        for step in walk.by_ref() {
            step.unwrap();
        }
        walk.tail().unwrap().clone()
    }

    #[test]
    fn a_rolled_series_reads_back_file_by_file_with_its_indices_meeting() {
        let rec = recording();
        let mut w = rec.open(Vec::new(), 77, HostMicros(1234)).unwrap();
        w.block(block(0)).unwrap();
        w.block(block(320)).unwrap();
        let first = rec
            .roll(
                &mut w,
                Vec::new(),
                77,
                HostMicros(1234),
                HostMicros(9000),
                "the-first.flog",
            )
            .unwrap();
        assert_eq!(w.bytes(), w.get_ref().len() as u64);
        w.block(block(640)).unwrap();
        w.event(
            99_000,
            Event::End(End {
                reason: StreamEndReason::Stopped,
                at_frame: 960,
                wall_us: HostMicros(9500),
                detail: String::new(),
            }),
        )
        .unwrap();
        let second = w.get_ref().clone();

        // The file closed by the roll: no segment end, no capture end.
        let t = tail(&first);
        assert_eq!(t.verdict, Verdict::Unterminated);
        assert_eq!(t.open_segment, Some(0));
        assert_eq!(t.offset, first.len() as u64);
        let a = summarize(FrameLogReader::new(&first[..]).unwrap()).unwrap();
        assert_eq!(a.tail.verdict, "unterminated");
        assert_eq!(a.end, None);
        assert_eq!(a.segments.len(), 1);
        assert_eq!(a.segments[0].end, None);
        assert_eq!(a.frames_delivered, 640);
        assert_eq!(a.header["rolled_from"], serde_json::Value::Null);

        // The file after: its own header, the first file's hello and
        // `Describe`, and frames from where the first ended.
        let b = summarize(FrameLogReader::new(&second[..]).unwrap()).unwrap();
        let meta = FrameLogReader::new(&second[..]).unwrap().meta().clone();
        assert_eq!(meta, rec.meta(HostMicros(9000), Some("the-first.flog")));
        assert_eq!(
            meta.capture.as_ref().unwrap().timebase.as_ref(),
            Some(&rec.timebase)
        );
        assert_eq!(
            FrameLogReader::new(&first[..])
                .unwrap()
                .meta()
                .capture
                .as_ref()
                .unwrap()
                .timebase,
            meta.capture.as_ref().unwrap().timebase
        );
        assert_eq!(b.record_id, a.record_id);
        assert!(meta.created_epoch_us > HostMicros(1234));
        assert_eq!(records(&second)[..2], records(&first)[..2]);
        assert_eq!(
            b.capture.as_ref().unwrap().started,
            a.capture.as_ref().unwrap().started
        );
        assert_eq!(b.segments.len(), 1);
        assert_eq!(b.segments[0].segment_id, 1);
        assert_eq!(b.segments[0].base_frame, 640);
        assert_eq!(b.frames_delivered, 320);
        assert!(b.discontinuities.is_empty(), "{:?}", b.discontinuities);
        assert_eq!(b.tail.verdict, "ended");
        assert_eq!(b.end.as_ref().unwrap().at_frame, 960);
        assert_eq!(tail(&second).verdict, Verdict::Ended);
    }

    #[test]
    fn a_roll_whose_head_cannot_be_encoded_hands_the_destination_back() {
        let rec = recording();
        let mut w = rec.open(Vec::new(), 77, HostMicros(1234)).unwrap();
        w.block(block(0)).unwrap();
        let before = w.get_ref().clone();
        let mut bad = rec.clone();
        bad.record_id = "not hex".to_owned();
        let Err((OpenError::Write(e), next)) = bad.roll(
            &mut w,
            Vec::new(),
            77,
            HostMicros(1234),
            HostMicros(9000),
            "a",
        ) else {
            panic!("not refused as a write")
        };
        assert!(e.to_string().contains("record_id"), "{e}");
        assert!(next.is_empty());
        assert_eq!(w.get_ref(), &before);

        bad = rec.clone();
        bad.layout.pop();
        let Err((OpenError::Params(_), next)) = bad.roll(
            &mut w,
            Vec::new(),
            77,
            HostMicros(1234),
            HostMicros(9000),
            "a",
        ) else {
            panic!("not refused as params")
        };
        assert!(next.is_empty());
        assert_eq!(w.get_ref(), &before);
    }

    #[test]
    fn open_refuses_what_the_prelude_refuses_and_writes_nothing() {
        let mut rec = recording();
        rec.layout.pop();
        let mut dest = Vec::new();
        let Err(OpenError::Params(detail)) = rec.open(&mut dest, 0, HostMicros(0)) else {
            panic!("not refused as params")
        };
        assert_eq!(detail, "layout names 1 channels and 2 were granted");
        assert!(dest.is_empty());

        let mut rec = recording();
        rec.pod_id = "p".repeat(33);
        assert!(matches!(
            rec.open(&mut dest, 0, HostMicros(0)),
            Err(OpenError::Params(_))
        ));
        assert!(dest.is_empty());
    }

    #[test]
    fn a_header_the_format_refuses_is_a_write_error_and_writes_nothing() {
        let mut rec = recording();
        rec.record_id = "not hex".to_owned();
        let mut dest = Vec::new();
        let Err(OpenError::Write(e)) = rec.open(&mut dest, 0, HostMicros(0)) else {
            panic!("not refused as a write")
        };
        assert!(e.to_string().contains("record_id"), "{e}");
        assert!(dest.is_empty());
    }
}
