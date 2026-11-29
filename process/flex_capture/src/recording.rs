//! What this process states of a capture it records: its log's header, hello
//! and description.

use alsa_pcm::{CardInfo, Opened};
use audio_input::ChannelRole;
use frame_log::capture_stream::{Granted, Recording};
use frame_log::{BuildSource, Device, DeviceControl, UsbLocation, WriterBuild, WriterInfo};
use xvf3800_usb::sysfs::UsbDevice;

use crate::cli::{Args, RecordArgs};

/// The writer's name in the header.
const WRITER: &str = "flex_capture";

/// The capture `args` asks for, of `card` opened as `opened` on the USB
/// device `usb`, recorded as `record` asks under `record_id`. The selector is
/// `--card` verbatim; the layout is the roles by name; the device control is
/// performed when a routing is written. `Err` is the detail of a card the
/// header cannot state.
pub fn recording(
    args: &Args,
    record: &RecordArgs,
    card: &CardInfo,
    opened: &Opened,
    usb: &UsbDevice,
    record_id: String,
) -> Result<Recording, String> {
    let card_index =
        u32::try_from(card.index).map_err(|_| format!("card index {} is negative", card.index))?;
    let g = &opened.granted;
    Ok(Recording {
        record_id,
        pod_id: record.pod_id.clone(),
        writer: WriterInfo {
            program: WRITER.to_owned(),
            build: WriterBuild {
                commit: record.build_commit.clone(),
                dirty: None,
                source: BuildSource::Caller,
            },
        },
        device: Device {
            selector: args.card.clone(),
            card_index,
            card_name: card.name.clone(),
            card_long_name: card.long_name.clone(),
            pcm: opened.device.clone(),
            usb_id: Some(usb.usb_id()),
            usb: Some(UsbLocation {
                port: usb.port.clone(),
                bus: usb.bus,
                address: usb.address,
                serial: usb.serial.clone(),
                bcd_device: format!("{:04x}", usb.bcd_device),
            }),
        },
        granted: Granted {
            rate_hz: g.rate_hz,
            channels: g.channels,
            sample_format: g.format,
            period_frames: g.period_frames,
            buffer_frames: g.buffer_frames,
        },
        layout: args.roles.iter().map(ChannelRole::to_string).collect(),
        device_control: DeviceControl {
            performed: args.op_all.is_some(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alsa_pcm::StreamGranted;
    use audio_input::SampleFormat;
    use std::path::PathBuf;

    const ID: &str = "0123456789abcdef0123456789abcdef";
    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    fn record() -> RecordArgs {
        RecordArgs {
            dir: "/scratch/rec".to_owned(),
            limits: frame_log::capture_stream::Limits::new(1 << 20, 1 << 21).unwrap(),
            pod_id: "flex-bench".to_owned(),
            build_commit: COMMIT.to_owned(),
        }
    }

    fn args(op_all: bool) -> Args {
        Args {
            card: "Flex".to_owned(),
            rate_hz: 16_000,
            format: SampleFormat::S32Le,
            roles: vec![
                ChannelRole::PlaybackReference,
                ChannelRole::Beam { index: 1 },
                ChannelRole::Microphone { index: 0 },
            ],
            op_all: op_all.then_some([12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3]),
            record: record(),
            play: None,
        }
    }

    fn card(index: i32) -> CardInfo {
        CardInfo {
            index,
            name: "L16K6Ch".to_owned(),
            long_name: "Seeed Studio reSpeaker Flex XVF3800 L16K6Ch at usb-x".to_owned(),
        }
    }

    fn opened() -> Opened {
        Opened {
            card: Some(card(2)),
            device: "hw:2,0".to_owned(),
            granted: StreamGranted {
                rate_hz: 16_000,
                channels: 3,
                format: SampleFormat::S32Le,
                period_frames: 320,
                buffer_frames: 5_120,
            },
        }
    }

    fn usb(serial: Option<&str>) -> UsbDevice {
        UsbDevice {
            dir: PathBuf::from("/sys/bus/usb/devices/3-2.2"),
            port: "3-2.2".to_owned(),
            bus: 3,
            address: 17,
            vendor: 0x2886,
            product: 0x0022,
            bcd_device: 0x0203,
            serial: serial.map(str::to_owned),
        }
    }

    fn of(op_all: bool) -> Recording {
        recording(
            &args(op_all),
            &record(),
            &card(2),
            &opened(),
            &usb(Some("S1")),
            ID.to_owned(),
        )
        .unwrap()
    }

    #[test]
    fn the_header_states_the_process_s_inputs() {
        let r = of(false);
        assert_eq!(r.record_id, ID);
        assert_eq!(r.pod_id, "flex-bench");
        assert_eq!(
            r.writer,
            WriterInfo {
                program: "flex_capture".to_owned(),
                build: WriterBuild {
                    commit: COMMIT.to_owned(),
                    dirty: None,
                    source: BuildSource::Caller,
                },
            }
        );
        assert_eq!(
            r.device,
            Device {
                selector: "Flex".to_owned(),
                card_index: 2,
                card_name: "L16K6Ch".to_owned(),
                card_long_name: "Seeed Studio reSpeaker Flex XVF3800 L16K6Ch at usb-x".to_owned(),
                pcm: "hw:2,0".to_owned(),
                usb_id: Some("2886:0022".to_owned()),
                usb: Some(UsbLocation {
                    port: "3-2.2".to_owned(),
                    bus: 3,
                    address: 17,
                    serial: Some("S1".to_owned()),
                    bcd_device: "0203".to_owned(),
                }),
            }
        );
        assert_eq!(
            r.granted,
            Granted {
                rate_hz: 16_000,
                channels: 3,
                sample_format: SampleFormat::S32Le,
                period_frames: 320,
                buffer_frames: 5_120,
            }
        );
        assert_eq!(r.layout, ["reference", "beam1", "mic0"]);
        assert_eq!(r.device_control, DeviceControl { performed: false });
    }

    #[test]
    fn performed_follows_op_all() {
        assert!(of(true).device_control.performed);
        assert!(!of(false).device_control.performed);
    }

    #[test]
    fn a_device_with_no_serial_states_none() {
        let r = recording(
            &args(false),
            &record(),
            &card(2),
            &opened(),
            &usb(None),
            ID.to_owned(),
        )
        .unwrap();
        assert_eq!(r.device.usb.unwrap().serial, None);
    }

    #[test]
    fn a_negative_card_index_is_refused() {
        let err = recording(
            &args(false),
            &record(),
            &card(-1),
            &opened(),
            &usb(None),
            ID.to_owned(),
        )
        .unwrap_err();
        assert_eq!(err, "card index -1 is negative");
    }
}
