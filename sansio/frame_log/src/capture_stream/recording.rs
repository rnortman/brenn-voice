//! What a capture records and how it names it, and the opening of its log.

use std::io::{self, Write};

use crate::{
    CaptureGranted, CaptureMeta, Clocks, Device, DeviceControl, HostMicros, LogMeta, WriterInfo,
};

use super::framer::{Framer, prelude};
use super::granted::Granted;
use super::writer::FrameWriter;

/// What a capture records and how it names it: everything its header, hello
/// and `Describe` state but the start pair. The header states no device
/// state.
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
    /// The header metadata, with the start pair's wall reading as its
    /// creation time.
    pub fn meta(&self, start_wall_us: HostMicros) -> LogMeta {
        LogMeta {
            build_id: self.writer.build.commit.clone(),
            created_epoch_us: start_wall_us,
            conn_seq: 0,
            rolled_from: None,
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
                device_state: None,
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
        let prelude = prelude(
            &self.pod_id,
            &self.granted,
            &self.layout,
            start_mono_us,
            start_wall_us,
        )
        .map_err(OpenError::Params)?;
        FrameWriter::new(
            dest,
            &self.meta(start_wall_us),
            &prelude,
            Framer::new(&self.granted),
        )
        .map_err(OpenError::Write)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BuildSource, FrameLogReader, WriterBuild};
    use audio_input::SampleFormat;
    use wire_frames::wide::{CaptureFrame, WideFrame};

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
        }
    }

    #[test]
    fn the_header_states_the_recording_with_no_device_state() {
        let rec = recording();
        let meta = rec.meta(HostMicros(1234));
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
        capture.validate().unwrap();
        let json = serde_json::to_value(&meta).unwrap();
        assert!(json["capture"].get("device_state").is_none(), "{json}");
        assert!(json.get("rolled_from").is_none(), "{json}");
        assert_eq!(json["capture"]["writer"]["build"]["source"], "caller");
        assert_eq!(json["conn_seq"], 0);
    }

    #[test]
    fn open_writes_the_header_and_the_prelude_with_the_start_pair() {
        let rec = recording();
        let w = rec.open(Vec::new(), 77, HostMicros(1234)).unwrap();
        assert_eq!(w.position(), 0);
        let bytes = w.get_ref().clone();
        let reader = FrameLogReader::new(&bytes[..]).unwrap();
        assert_eq!(reader.meta(), &rec.meta(HostMicros(1234)));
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
